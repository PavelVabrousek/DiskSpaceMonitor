//! The list of files beside every backup: one line of JSON for each, written once the file
//! was checked. A backup that was interrupted continues from it, and restoring starts from it.
//!
//! It can come from a drive that others used, so nothing in it is trusted.

use crate::duplicates::ContentHash;
use crate::export::format_time;
use crate::path::WinPath;
use crate::platform::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

pub const FILE_NAME: &str = "manifest.jsonl";
/// How the name of every backup folder starts.
pub const FOLDER_PREFIX: &str = "DiskSpaceMonitor backup ";
const VERSION: u32 = 1;
/// More than enough for millions of files.
const LARGEST: u64 = 4 << 30;

/// Text, or the exact 16-bit units of a name that is not valid Unicode.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Name {
    Text(String),
    Units(Vec<u16>),
}

impl Serialize for WinPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match std::str::from_utf8(self.as_bytes()) {
            Ok(t) => t.serialize(s),
            Err(_) => Name::Units(self.to_wide()).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for WinPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Name::deserialize(d)? {
            Name::Text(t) => WinPath::from(t.as_str()),
            Name::Units(u) => WinPath::from_wide(&u),
        })
    }
}

mod hex {
    use super::*;

    pub fn serialize<S: Serializer>(h: &ContentHash, s: S) -> Result<S::Ok, S::Error> {
        h.iter().map(|b| format!("{b:02x}")).collect::<String>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ContentHash, D::Error> {
        let text = String::deserialize(d)?;
        blake3::Hash::from_hex(&text).map(|h| *h.as_bytes()).map_err(D::Error::custom)
    }
}

/// What happens to the originals after they were copied and checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    #[default]
    Recycle,
    Delete,
    /// They stay.
    Keep,
}

/// A copied file or folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Number of the item in the backup that it belongs to.
    pub item: u32,
    pub original: WinPath,
    /// Place inside the backup folder.
    pub copy: WinPath,
    /// The modified time for people. The exact one is in `modified`.
    pub date: String,
    pub modified: i64,
    pub created: i64,
    pub attributes: u32,
}

impl Entry {
    pub fn new(item: u32, original: WinPath, copy: WinPath, stamp: &Stamp) -> Self {
        let Stamp { created, modified, attributes } = *stamp;
        Self { item, original, copy, date: format_time(modified), modified, created, attributes }
    }

    pub fn stamp(&self) -> Stamp {
        Stamp { created: self.created, modified: self.modified, attributes: self.attributes & Stamp::KEPT }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    #[serde(flatten)]
    pub entry: Entry,
    pub size: u64,
    /// BLAKE3 of the contents.
    #[serde(with = "hex")]
    pub hash: ContentHash,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Line {
    /// The first line, and again each time the backup was continued.
    Backup {
        version: u32,
        started: String,
        originals: After,
    },
    /// Something the user chose. Its files follow.
    Item {
        number: u32,
        path: WinPath,
    },
    Folder(Entry),
    File(FileEntry),
    /// Everything about this item is finished.
    Done {
        item: u32,
    },
}

/// Collects lines and writes them now and then, because waiting for the drive takes long.
pub struct ManifestWriter<'a> {
    writer: &'a dyn Writer,
    path: WinPath,
    waiting: Vec<u8>,
    last: Instant,
}

impl<'a> ManifestWriter<'a> {
    /// `again` if the file exists already. Its last line may be incomplete.
    pub fn new(writer: &'a dyn Writer, folder: &WinPath, again: bool) -> Self {
        let waiting = if again { b"\n".to_vec() } else { Vec::new() };
        Self { writer, path: folder.join(FILE_NAME.as_bytes()), waiting, last: Instant::now() }
    }

    pub fn start(&mut self, now: i64, originals: After) -> Result<(), SysError> {
        self.push(&Line::Backup { version: VERSION, started: format_time(now), originals })?;
        self.flush()
    }

    pub fn push(&mut self, line: &Line) -> Result<(), SysError> {
        let failed = |_| SysError { operation: "write manifest", path: self.path.to_string(), code: 0 };
        serde_json::to_writer(&mut self.waiting, line).map_err(failed)?;
        self.waiting.push(b'\n');
        if self.waiting.len() > 1 << 16 || self.last.elapsed() > Duration::from_secs(2) {
            self.flush()?;
        }
        Ok(())
    }

    /// Returns once all lines are on the drive.
    pub fn flush(&mut self) -> Result<(), SysError> {
        if !self.waiting.is_empty() {
            self.writer.append(&self.path, &self.waiting)?;
            self.waiting.clear();
        }
        self.last = Instant::now();
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: WinPath,
    pub done: bool,
    pub files: u64,
    pub size: u64,
}

/// A backup as its manifest describes it.
#[derive(Clone, Debug)]
pub struct Backup {
    pub folder: WinPath,
    pub started: String,
    pub originals: After,
    pub items: Vec<Item>,
    /// Folders come before their contents.
    pub(crate) folders: Vec<Entry>,
    pub(crate) files: Vec<FileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    System(SysError),
    /// Not a manifest, or one from a newer version.
    Unknown,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System(e) => e.fmt(f),
            Self::Unknown => f.write_str("this folder has no backup that this version can read"),
        }
    }
}

/// Backup folders: `folder` itself, or those directly in it.
pub fn find(folder: &WinPath, reader: &dyn DirectoryReader) -> Result<Vec<WinPath>, SysError> {
    let mut list = Listing::default();
    reader.read_dir(folder, &|| false, &mut list)?;
    if list.entries.iter().any(|e| !e.is_dir() && list.name(e) == FILE_NAME.as_bytes()) {
        return Ok(vec![folder.clone()]);
    }
    let ours = |e: &&RawEntry| e.is_dir() && !e.is_link() && list.name(e).starts_with(FOLDER_PREFIX.as_bytes());
    let mut found: Vec<_> = list.entries.iter().filter(ours).map(|e| folder.join(list.name(e))).collect();
    // The names contain the date, so the newest comes first.
    found.sort();
    found.reverse();
    Ok(found)
}

pub fn open(folder: &WinPath, contents: &dyn ContentReader) -> Result<Backup, ManifestError> {
    let mut f =
        contents.open_content(&folder.join(FILE_NAME.as_bytes()), Guard::None).map_err(ManifestError::System)?;
    let size = f.facts().map_err(ManifestError::System)?.logical;
    if size > LARGEST {
        return Err(ManifestError::Unknown);
    }
    let mut data = Vec::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read_at(data.len() as u64, &mut buf).map_err(ManifestError::System)?;
        data.extend_from_slice(buf.get(..n).unwrap_or_default());
        if n == 0 || data.len() as u64 > LARGEST {
            break;
        }
    }
    parse(folder, &data)
}

fn parse(folder: &WinPath, data: &[u8]) -> Result<Backup, ManifestError> {
    let mut b: Option<Backup> = None;
    // A file that changed between two attempts appears twice. The later copy counts.
    let mut at: HashMap<WinPath, usize> = HashMap::new();
    for line in data.split(|c| *c == b'\n').filter(|l| !l.is_empty()) {
        // An interruption can leave an incomplete line.
        let Ok(line) = serde_json::from_slice::<Line>(line) else { continue };
        let Some(b) = &mut b else {
            let Line::Backup { version: 1..=VERSION, started, originals } = line else {
                return Err(ManifestError::Unknown);
            };
            let (items, folders, files) = Default::default();
            b = Some(Backup { folder: folder.clone(), started, originals, items, folders, files });
            continue;
        };
        match line {
            Line::Backup { originals, .. } => b.originals = originals,
            Line::Item { number, path } if number as usize == b.items.len() => {
                b.items.push(Item { path, done: false, files: 0, size: 0 });
            }
            Line::Folder(e) if b.accepts(&e) => b.folders.push(e),
            Line::File(f) if b.accepts(&f.entry) => match at.get(&f.entry.original).and_then(|i| b.files.get_mut(*i)) {
                Some(old) => *old = f,
                None => {
                    at.insert(f.entry.original.clone(), b.files.len());
                    b.files.push(f);
                }
            },
            Line::Done { item } => {
                if let Some(i) = b.items.get_mut(item as usize) {
                    i.done = true;
                }
            }
            _ => {}
        }
    }
    let mut b = b.ok_or(ManifestError::Unknown)?;
    for f in &b.files {
        if let Some(i) = b.items.get_mut(f.entry.item as usize) {
            i.files += 1;
            i.size += f.size;
        }
    }
    Ok(b)
}

impl Backup {
    /// False for a line that points outside the backup or the item it claims to belong to.
    fn accepts(&self, e: &Entry) -> bool {
        self.items.get(e.item as usize).is_some_and(|i| e.original.is_within(&i.path))
            && is_plain(&e.copy)
            && place_of(&e.original).is_some()
    }

    pub fn path_of(&self, e: &Entry) -> WinPath {
        self.folder.join(e.copy.as_bytes())
    }

    /// Items that still have to be copied or removed. Their originals exist.
    pub fn unfinished(&self, remover: &dyn Remover) -> Vec<WinPath> {
        let there = |i: &&Item| !i.done && remover.hold(&i.path, Purpose::Look).is_ok();
        self.items.iter().filter(there).map(|i| i.path.clone()).collect()
    }
}

/// True for names separated by `\` that stay inside the folder they are added to.
fn is_plain(p: &WinPath) -> bool {
    let bad = |c: &u8| matches!(c, b':' | b'/' | b'"' | b'<' | b'>' | b'|' | b'?' | b'*' | 0..32);
    p.as_bytes().split(|c| *c == b'\\').all(|n| !matches!(n, b"" | b"." | b"..") && !n.iter().any(bad))
}

/// Where an original goes inside a backup: `C:\Users\a` becomes `C\Users\a`. `None` for a path
/// that is not complete, or that Windows would read differently than it looks.
pub(crate) fn place_of(original: &WinPath) -> Option<WinPath> {
    let b = original.as_bytes();
    let place = match b {
        [drive, b':', b'\\', rest @ ..] if drive.is_ascii_alphabetic() => [&[*drive, b'\\'], rest].concat(),
        [b'\\', b'\\', share @ ..] => share.to_vec(),
        _ => return None,
    };
    let place = WinPath::from_bytes(place);
    is_plain(&place).then_some(place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        let p = |s: &str| place_of(&s.into()).map(|p| p.to_string());
        assert_eq!(p(r"C:\a\b.txt").as_deref(), Some(r"C\a\b.txt"));
        assert_eq!(p(r"\\server\share\x").as_deref(), Some(r"server\share\x"));
        for bad in [r"C:\", "a", r"C:a", r"C:\a\..\b", r"C:\a:stream", r"\\?\C:\a", r"C:\a/b", r"C:\a\\b", ""] {
            assert_eq!(p(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_that_are_not_unicode_survive() {
        let odd = WinPath::from_wide(&[0x43, 0x3A, 0x5C, 0xD800, 0x61]);
        let line = Line::Item { number: 0, path: odd };
        let text = serde_json::to_string(&line).unwrap_or_default();
        assert_eq!(serde_json::from_str::<Line>(&text).ok(), Some(line));
    }

    #[test]
    fn foreign_lines_are_ignored() {
        let e = |original: &str, copy: &str| Entry::new(0, original.into(), copy.into(), &Stamp::default());
        let file = |o: &str, c: &str| Line::File(FileEntry { entry: e(o, c), size: 1, hash: [7; 32] });
        let mut lines = vec![
            Line::Backup { version: 1, started: String::new(), originals: After::Keep },
            Line::Item { number: 0, path: r"C:\a".into() },
            file(r"C:\a\ok", r"C\a\ok"),
            file(r"C:\a\ok", r"C\a\ok (2)"),
            file(r"C:\b\outside", r"C\b"),
            file(r"C:\a\..\..\Windows\x", r"C\x"),
            file(r"C:\a\x", r"..\x"),
            file(r"C:\a\x", r"C:\Windows\x"),
            Line::Item { number: 9, path: r"C:\Windows".into() },
        ];
        let text = |l: &[Line]| l.iter().filter_map(|l| serde_json::to_string(l).ok()).collect::<Vec<_>>().join("\n");
        let b = parse(&"E:".into(), (text(&lines) + "\n{\"type\":\"do").as_bytes()).ok();
        let found = b.map(|b| (b.items.len(), b.files.iter().map(|f| f.entry.copy.to_string()).collect::<Vec<_>>()));
        assert_eq!(found, Some((1, vec![r"C\a\ok (2)".to_owned()])));
        lines.remove(0);
        assert!(parse(&"E:".into(), text(&lines).as_bytes()).is_err());
    }
}
