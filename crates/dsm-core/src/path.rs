//! Windows paths and names that survive invalid Unicode.
//!
//! Windows names are sequences of 16-bit units and may contain unpaired surrogates. They are
//! stored as WTF-8: ordinary UTF-8, plus three-byte sequences for unpaired surrogates.

use std::fmt;

/// Appends a Windows name to `out` as WTF-8.
pub fn encode_wide(units: impl IntoIterator<Item = u16>, out: &mut Vec<u8>) {
    let mut utf8 = [0u8; 4];
    for c in char::decode_utf16(units) {
        match c {
            Ok(c) => out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes()),
            Err(e) => {
                let u = e.unpaired_surrogate();
                out.extend_from_slice(&[0xE0 | (u >> 12) as u8, 0x80 | (u >> 6 & 0x3F) as u8, 0x80 | (u & 0x3F) as u8]);
            }
        }
    }
}

/// Converts WTF-8 back to the exact 16-bit units it was made from.
pub fn decode_wide(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        let (valid, bad) = match std::str::from_utf8(rest) {
            Ok(s) => (s, &rest[rest.len()..]),
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                (std::str::from_utf8(good).unwrap_or_default(), bad)
            }
        };
        out.extend(valid.encode_utf16());
        rest = match bad {
            [a @ 0xED, b, c, tail @ ..] => {
                let unit = (u16::from(a & 0x0F) << 12) | (u16::from(b & 0x3F) << 6) | u16::from(c & 0x3F);
                out.push(unit);
                tail
            }
            // Not produced by `encode_wide`; keep going rather than fail.
            [_, tail @ ..] => {
                out.push(0xFFFD);
                tail
            }
            [] => bad,
        };
    }
    out
}

/// Text for display. Unpaired surrogates become the replacement character.
pub fn display_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => String::from_utf16_lossy(&decode_wide(bytes)),
    }
}

/// A full Windows path, such as `C:\Users`, without the `\\?\` prefix.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct WinPath(Vec<u8>);

impl WinPath {
    pub fn from_wide(units: &[u16]) -> Self {
        let mut bytes = Vec::with_capacity(units.len());
        encode_wide(units.iter().copied(), &mut bytes);
        Self(bytes)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn to_wide(&self) -> Vec<u16> {
        decode_wide(&self.0)
    }

    pub fn push(&mut self, name: &[u8]) {
        if !self.0.is_empty() && self.0.last() != Some(&b'\\') {
            self.0.push(b'\\');
        }
        self.0.extend_from_slice(name);
    }

    pub fn join(&self, name: &[u8]) -> Self {
        let mut p = Self(Vec::with_capacity(self.0.len() + name.len() + 1));
        p.0.extend_from_slice(&self.0);
        p.push(name);
        p
    }

    /// The last part of the path.
    pub fn name(&self) -> &[u8] {
        self.0.rsplit(|c| *c == b'\\').next().unwrap_or_default()
    }

    /// The folder around the item. `None` for something without a separator.
    pub fn parent(&self) -> Option<Self> {
        let at = self.0.iter().rposition(|c| *c == b'\\')?;
        // `C:\` keeps its separator.
        let end = if at == 2 && self.0.get(1) == Some(&b':') { 3 } else { at };
        (end < self.0.len()).then(|| Self(self.0[..end].to_vec()))
    }

    /// True if `self` is `other` or lies inside it. Ignores letter case, as Windows does.
    pub fn is_within(&self, other: &Self) -> bool {
        let fold = |p: &Self| {
            let s = p.to_string().to_lowercase();
            s.trim_end_matches('\\').to_owned()
        };
        let (me, base) = (fold(self), fold(other));
        me.strip_prefix(&base).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
    }
}

impl From<&str> for WinPath {
    fn from(s: &str) -> Self {
        Self(s.as_bytes().to_vec())
    }
}

impl fmt::Display for WinPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&display_name(&self.0))
    }
}

impl fmt::Debug for WinPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", display_name(&self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_exactly() {
        let cases: [&[u16]; 6] = [
            &[],
            &[0x61, 0x10D, 0x20AC],
            &[0xD83D, 0xDE00],     // a valid pair
            &[0x61, 0xD800, 0x62], // unpaired high surrogate
            &[0xDC00, 0xD800],     // both unpaired, wrong order
            &[0xD800, 0xD83D, 0xDE00, 0xFFFF],
        ];
        for units in cases {
            let mut bytes = Vec::new();
            encode_wide(units.iter().copied(), &mut bytes);
            assert_eq!(decode_wide(&bytes), units);
        }
    }

    #[test]
    fn parents() {
        for (p, up) in [(r"C:\a", r"C:\"), (r"C:\a\b", r"C:\a"), (r"\\s\d\x", r"\\s\d")] {
            assert_eq!(WinPath::from(p).parent(), Some(up.into()));
        }
        assert_eq!(WinPath::from(r"C:\").parent(), None);
        assert_eq!(WinPath::from(r"C:\a\b.txt").name(), b"b.txt");
    }

    #[test]
    fn nested_paths_are_recognised() {
        let p = |s: &str| WinPath::from(s);
        assert!(p(r"C:\Users\Ann").is_within(&p(r"c:\users")));
        assert!(p(r"C:\Users").is_within(&p(r"C:\")));
        assert!(!p(r"C:\Users2").is_within(&p(r"C:\Users")));
        assert_eq!(p(r"C:\").join(b"a").to_string(), r"C:\a");
    }
}
