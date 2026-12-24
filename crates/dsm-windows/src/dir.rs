//! Reading folders in bulk.

use crate::handle::{Handle, error, verbatim};
use dsm_core::path::{WinPath, encode_wide};
use dsm_core::platform::{ATTR_REPARSE, Listing, RawEntry, SysError};
use std::cell::RefCell;
use windows::Win32::Storage::FileSystem::*;

/// The documented record formats, from most to least informative. All share the first
/// 68 bytes; they differ in where the file ID and the name are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    /// `FILE_ID_EXTD_DIR_INFO`: 128-bit file ID and a separate reparse tag.
    Extended,
    /// `FILE_ID_BOTH_DIR_INFO`: 64-bit file ID.
    Both,
    /// `FILE_FULL_DIR_INFO`: no file ID.
    Full,
}

impl Format {
    fn class(self, restart: bool) -> FILE_INFO_BY_HANDLE_CLASS {
        match (self, restart) {
            (Self::Extended, true) => FileIdExtdDirectoryRestartInfo,
            (Self::Extended, false) => FileIdExtdDirectoryInfo,
            (Self::Both, true) => FileIdBothDirectoryRestartInfo,
            (Self::Both, false) => FileIdBothDirectoryInfo,
            (Self::Full, true) => FileFullDirectoryRestartInfo,
            (Self::Full, false) => FileFullDirectoryInfo,
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Extended => Some(Self::Both),
            Self::Both => Some(Self::Full),
            Self::Full => None,
        }
    }
}

const BUFFER_WORDS: usize = 32 * 1024; // 256 KB, in 8-byte units for alignment

thread_local! {
    static BUFFER: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

pub fn read_dir(path: &WinPath, cancelled: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let h = Handle::open(&verbatim(path), FILE_LIST_DIRECTORY.0, flags).map_err(|e| error("open folder", path, &e))?;
    BUFFER.with_borrow_mut(|buf| {
        buf.resize(BUFFER_WORDS, 0);
        read_all(&h, path, cancelled, buf, out)
    })
}

fn read_all(
    h: &Handle,
    path: &WinPath,
    cancelled: &dyn Fn() -> bool,
    buf: &mut [u64],
    out: &mut Listing,
) -> Result<(), SysError> {
    let bytes = size_of_val(buf);
    let mut format = Format::Extended;
    let mut first = true;
    while !cancelled() {
        // SAFETY: `buf` is writable, 8-byte aligned as the records require, and `bytes` long.
        let r = unsafe {
            GetFileInformationByHandleEx(h.raw(), format.class(first), buf.as_mut_ptr().cast(), bytes as u32)
        };
        if let Err(e) = r {
            let e = error("read folder", path, &e);
            const NOT_SUPPORTED: [u32; 4] = [1, 50, 87, 124];
            match (e.code, format.next()) {
                (18, _) => return Ok(()),         // no more items
                (2, _) if first => return Ok(()), // an empty drive has no items at all
                (c, Some(older)) if first && NOT_SUPPORTED.contains(&c) => {
                    format = older;
                    continue;
                }
                _ => return Err(e),
            }
        }
        first = false;
        // SAFETY: the same memory viewed as bytes. All bytes are initialised, any value is
        // valid for `u8`, and `buf` is not written while this view exists.
        let view = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
        if parse(view, format, out).is_none() {
            // The file system returned a malformed record. Report it rather than guess.
            return Err(SysError { operation: "read folder", path: path.to_string(), code: 13 });
        }
    }
    Ok(())
}

/// Adds all records in `buf` to `out`. `None` if a record points outside the buffer.
fn parse(buf: &[u8], format: Format, out: &mut Listing) -> Option<()> {
    let u32_at = |b: &[u8], o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
    let u64_at = |b: &[u8], o: usize| Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?));
    let mut at = 0usize;
    loop {
        let r = buf.get(at..)?;
        let next = u32_at(r, 0)? as usize;
        let attributes = u32_at(r, 56)?;
        let name_len = u32_at(r, 60)? as usize;
        // Without a tag field of its own, a record holds the tag where the size of extended
        // attributes would be (MS-FSCC 2.4.17 and 2.4.18).
        let (tag_at, name_at) = match format {
            Format::Extended => (68, 88),
            Format::Both => (64, 104),
            Format::Full => (64, 68),
        };
        let file_id = match format {
            Format::Extended => u128::from(u64_at(r, 72)?) | u128::from(u64_at(r, 80)?) << 64,
            Format::Both => u128::from(u64_at(r, 96)?),
            Format::Full => 0,
        };
        let name = r.get(name_at..name_at + name_len)?;
        if name != b".\0" && name != b".\0.\0" {
            let start = out.names.len() as u32;
            encode_wide(name.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)), &mut out.names);
            out.entries.push(RawEntry {
                name: start..out.names.len() as u32,
                attributes,
                reparse_tag: if attributes & ATTR_REPARSE != 0 { u32_at(r, tag_at)? } else { 0 },
                logical: u64_at(r, 40)?,
                allocated: u64_at(r, 48)?,
                modified: u64_at(r, 24)? as i64,
                // All ones means "no ID" according to MS-FSCC.
                file_id: if file_id == u128::MAX || file_id == u128::from(u64::MAX) { 0 } else { file_id },
                // Created, written and changed. The last access, at 16, is not reliable.
                touched: (u64_at(r, 8)? as i64).max(u64_at(r, 24)? as i64).max(u64_at(r, 32)? as i64),
            });
        }
        if next == 0 {
            return Some(());
        }
        at = at.checked_add(next)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_records_are_refused() {
        let mut b = vec![0u8; 256];
        b[60..64].copy_from_slice(&1000u32.to_le_bytes()); // a name longer than the buffer
        assert!(parse(&b, Format::Extended, &mut Listing::default()).is_none());
        b[60..64].copy_from_slice(&0u32.to_le_bytes());
        b[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&b, Format::Extended, &mut Listing::default()).is_none());
    }

    #[test]
    fn all_formats_agree() {
        let dir = WinPath::from(std::env::var("SystemRoot").unwrap().as_str());
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let read = |format: Format| {
            let h = Handle::open(&verbatim(&dir), FILE_LIST_DIRECTORY.0, flags).unwrap();
            let mut buf = vec![0u64; BUFFER_WORDS];
            // SAFETY: as in `read_all`.
            unsafe {
                GetFileInformationByHandleEx(
                    h.raw(),
                    format.class(true),
                    buf.as_mut_ptr().cast(),
                    size_of_val(&buf[..]) as u32,
                )
            }
            .unwrap();
            // SAFETY: as in `read_all`.
            let view = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size_of_val(&buf[..])) };
            let mut l = Listing::default();
            parse(view, format, &mut l).unwrap();
            l
        };
        let (a, b, c) = (read(Format::Extended), read(Format::Both), read(Format::Full));
        assert!(a.entries.len() > 5);
        for ((x, y), z) in a.entries.iter().zip(&b.entries).zip(&c.entries) {
            assert_eq!(a.name(x), b.name(y));
            assert_eq!(a.name(x), c.name(z));
            assert_eq!((x.file_id, x.reparse_tag, x.attributes), (y.file_id, y.reparse_tag, y.attributes));
            assert_eq!((x.logical, x.reparse_tag, z.file_id), (z.logical, z.reparse_tag, 0));
        }
    }
}
