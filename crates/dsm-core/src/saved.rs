//! Saved scans: one file with everything a finished scan found.
//!
//! The file starts with a short readable part, so a list of saved scans can be shown without
//! reading them. The items follow compressed, folder by folder. A file may be damaged or come
//! from anywhere, so reading it checks everything and can only fail with an error.

use crate::export::format_time;
use crate::path::WinPath;
use crate::platform::{RawEntry, RootInfo, SysError, VolumeInfo};
use crate::tree::{NodeId, TooLarge, Tree, flag};
use flate2::Compression;
use flate2::bufread::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"DSMSCAN1";
const EXTENSION: &str = "dsmscan";
/// Follows the last item.
const END: u64 = 0xD5;
const LONGEST_ABOUT: u32 = 1 << 24;

/// What the start of the file says about the scan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// When the scan ended, as Windows counts time.
    pub taken: i64,
    pub milliseconds: u64,
    pub unconfirmed_sizes: u64,
    /// It came from the file table, which also shows folders the user cannot open.
    pub fast: bool,
    pub exclusions: Vec<String>,
    pub files: u64,
    pub allocated: u64,
    /// The scanned drives and folders, for display.
    pub names: Vec<String>,
    pub roots: Vec<Root>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    /// Exactly as in memory, because a path need not be valid Unicode.
    pub path: Vec<u8>,
    pub volume: VolumeInfo,
    pub is_volume_root: bool,
}

#[derive(Debug)]
pub enum SavedError {
    Io(io::Error),
    /// Another kind of file, or one from a newer version.
    NotAScan,
    Damaged,
    TooLarge,
}

impl fmt::Display for SavedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::NotAScan => f.write_str("this is not a saved scan, or a newer version of this program made it"),
            Self::Damaged => f.write_str("the saved scan is damaged"),
            Self::TooLarge => TooLarge.fmt(f),
        }
    }
}

impl std::error::Error for SavedError {}

impl From<TooLarge> for SavedError {
    fn from(_: TooLarge) -> Self {
        Self::TooLarge
    }
}

impl From<io::Error> for SavedError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => Self::Damaged,
            _ => Self::Io(e),
        }
    }
}

// ---- writing ------------------------------------------------------------------------------

/// Small numbers take one byte, and larger ones up to ten.
fn put(out: &mut impl Write, mut n: u64) -> io::Result<()> {
    let mut b = [0; 10];
    let mut len = 0;
    loop {
        b[len] = (n & 0x7F) as u8 | if n > 0x7F { 0x80 } else { 0 };
        len += 1;
        n >>= 7;
        if n == 0 {
            return out.write_all(&b[..len]);
        }
    }
}

fn put_bytes(out: &mut impl Write, b: &[u8]) -> io::Result<()> {
    put(out, b.len() as u64)?;
    out.write_all(b)
}

/// Writes a finished scan. The figures and roots in `about` are filled in here.
pub fn write(t: &Tree, about: &About, mut out: impl Write) -> io::Result<()> {
    let all = t.totals(NodeId::TOP);
    let root = |r: &RootInfo| Root {
        path: r.path.as_bytes().to_vec(),
        volume: r.volume.clone(),
        is_volume_root: r.is_volume_root,
    };
    let about = About {
        files: all.files,
        allocated: all.allocated,
        names: t.roots().map(|(_, r)| r.path.to_string()).collect(),
        roots: t.roots().map(|(_, r)| root(r)).collect(),
        ..about.clone()
    };
    let head = serde_json::to_vec(&about)?;
    out.write_all(MAGIC)?;
    out.write_all(&(head.len() as u32).to_le_bytes())?;
    out.write_all(&head)?;

    let mut z = BufWriter::with_capacity(1 << 16, ZlibEncoder::new(out, Compression::fast()));
    // Folders in the order of their new numbers, which leave out what was removed.
    let mut next = 1u32;
    let mut queue = VecDeque::new();
    let mut unread = HashMap::new();
    for (n, _) in t.roots() {
        put(&mut z, u64::from(t.flags(n)))?;
        queue.push_back((n, next));
        next += 1;
    }
    while let Some((folder, number)) = queue.pop_front() {
        if t.has(folder, flag::UNREAD) {
            unread.insert(folder, number);
        }
        let inside = || t.children(folder).filter(|c| !t.has(*c, flag::REMOVED));
        put(&mut z, inside().count() as u64)?;
        for n in inside() {
            put_bytes(&mut z, t.name_bytes(n))?;
            put(&mut z, u64::from(t.flags(n)))?;
            put(&mut z, u64::from(t.attributes(n)))?;
            put(&mut z, t.modified(n) as u64)?;
            let id = t.raw_id(n);
            put(&mut z, id as u64)?;
            put(&mut z, (id >> 64) as u64)?;
            if t.has(n, flag::DIR) {
                queue.push_back((n, next));
            } else {
                put(&mut z, t.own_size(n))?;
                put(&mut z, t.own_allocated(n))?;
            }
            next += 1;
        }
    }
    let skipped: Vec<_> = t.skipped().iter().filter_map(|(n, e)| Some((*unread.get(n)?, e))).collect();
    put(&mut z, skipped.len() as u64)?;
    for (n, e) in skipped {
        put(&mut z, u64::from(n))?;
        put(&mut z, u64::from(e.code))?;
        put_bytes(&mut z, e.operation.as_bytes())?;
        put_bytes(&mut z, e.path.as_bytes())?;
    }
    put(&mut z, END)?;
    z.into_inner().map_err(io::IntoInnerError::into_error)?.finish()?.flush()
}

// ---- reading ------------------------------------------------------------------------------

fn get(from: &mut impl Read) -> Result<u64, SavedError> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let mut b = [0];
        from.read_exact(&mut b)?;
        let part = u64::from(b[0] & 0x7F);
        if shift == 63 && part > 1 {
            break;
        }
        n |= part << shift;
        if b[0] & 0x80 == 0 {
            return Ok(n);
        }
    }
    Err(SavedError::Damaged)
}

fn get_as<T: TryFrom<u64>>(from: &mut impl Read) -> Result<T, SavedError> {
    T::try_from(get(from)?).map_err(|_| SavedError::Damaged)
}

fn get_bytes(from: &mut impl Read, out: &mut Vec<u8>) -> Result<(), SavedError> {
    // A name has at most 765 bytes, a path at most 98,301.
    let len: u32 = get_as(from)?;
    if len > 100_000 {
        return Err(SavedError::Damaged);
    }
    out.resize(len as usize, 0);
    Ok(from.read_exact(out)?)
}

fn read_about(from: &mut impl Read) -> Result<About, SavedError> {
    let mut magic = [0; 8];
    from.read_exact(&mut magic).map_err(|_| SavedError::NotAScan)?;
    if magic != *MAGIC {
        return Err(SavedError::NotAScan);
    }
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > LONGEST_ABOUT {
        return Err(SavedError::Damaged);
    }
    let mut head = Vec::new();
    from.take(u64::from(len)).read_to_end(&mut head)?;
    serde_json::from_slice(&head).map_err(|_| SavedError::Damaged)
}

/// Errors carry fixed texts, so only the ones that a scan can cause are known.
fn operation(name: &[u8]) -> &'static str {
    if name == b"open folder" { "open folder" } else { "read folder" }
}

pub fn read(from: impl Read) -> Result<(About, Tree), SavedError> {
    let mut from = BufReader::with_capacity(1 << 16, from);
    let about = read_about(&mut from)?;
    let roots: Vec<RootInfo> = about
        .roots
        .iter()
        .map(|r| RootInfo {
            path: WinPath::from_bytes(r.path.clone()),
            volume: r.volume.clone(),
            is_volume_root: r.is_volume_root,
        })
        .collect();
    if roots.is_empty() {
        return Err(SavedError::Damaged);
    }
    let count = roots.len() as u32;
    let mut t = Tree::new(roots)?;
    let mut z = BufReader::with_capacity(1 << 16, ZlibDecoder::new(from));
    let known = flag::DIR
        | flag::LINK
        | flag::CLOUD_ONLY
        | flag::EXCLUDED
        | flag::UNREAD
        | flag::HARD_LINK
        | flag::COUNTED_ELSEWHERE;
    for i in 1..=count {
        let flags: u16 = get_as(&mut z)?;
        t.restore_flags(NodeId(i), flags & flag::UNREAD);
    }
    let mut queue: VecDeque<u32> = (1..=count).collect();
    while let Some(folder) = queue.pop_front() {
        let inside: u32 = get_as(&mut z)?;
        let added = t.restore_children(NodeId(folder), inside, |name| {
            get_bytes(&mut z, name)?;
            // Such a name would lead out of its folder.
            if name.is_empty() || name == b"." || name == b".." || name.iter().any(|b| matches!(b, b'\\' | b'/' | 0)) {
                return Err(SavedError::Damaged);
            }
            let flags: u16 = get_as(&mut z)?;
            if flags & !known != 0 {
                return Err(SavedError::Damaged);
            }
            let mut e = RawEntry { attributes: get_as(&mut z)?, modified: get(&mut z)? as i64, ..Default::default() };
            e.file_id = u128::from(get(&mut z)?) | u128::from(get(&mut z)?) << 64;
            if flags & flag::DIR == 0 {
                (e.logical, e.allocated) = (get(&mut z)?, get(&mut z)?);
                // No file system has files this large. The totals must not overflow.
                if e.logical.max(e.allocated) > 1 << 60 {
                    return Err(SavedError::Damaged);
                }
            }
            Ok((e, flags))
        })?;
        queue.extend(added.filter(|n| t.has(NodeId(*n), flag::DIR)));
    }
    let mut skipped = Vec::new();
    for _ in 0..get(&mut z)? {
        let n = NodeId(get_as(&mut z)?);
        let code = get_as(&mut z)?;
        let (mut what, mut path) = (Vec::new(), Vec::new());
        get_bytes(&mut z, &mut what)?;
        get_bytes(&mut z, &mut path)?;
        if n.index() >= t.len() {
            return Err(SavedError::Damaged);
        }
        let path = String::from_utf8(path).map_err(|_| SavedError::Damaged)?;
        skipped.push((n, SysError { operation: operation(&what), path, code }));
    }
    // The end also proves that the check sum is right.
    if get(&mut z)? != END || z.read(&mut [0])? != 0 {
        return Err(SavedError::Damaged);
    }
    t.finish_restored(skipped);
    Ok((about, t))
}

// ---- files --------------------------------------------------------------------------------

/// Opens a saved scan.
pub fn open(path: &Path) -> Result<(About, Tree), SavedError> {
    read(File::open(path).map_err(SavedError::Io)?)
}

/// Writes a new file. An existing one is never replaced, and a file that could not be
/// completed does not stay.
pub fn create_new(path: &Path, content: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>) -> io::Result<()> {
    let mut out = BufWriter::new(File::create_new(path)?);
    let done = content(&mut out).and_then(|()| out.flush()).and_then(|()| out.get_ref().sync_all());
    drop(out);
    if done.is_err() {
        // This file did not exist before.
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Saves a scan in `folder` under a name made of the drives and `time`, which is the local time
/// of the scan.
pub fn save(t: &Tree, about: &About, folder: &Path, time: i64) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let name = file_name(t, time);
    for i in 1..1000 {
        let end = if i == 1 { String::new() } else { format!(" ({i})") };
        let path = folder.join(format!("{name}{end}.{EXTENSION}"));
        match create_new(&path, |out| write(t, about, out)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => return r.map(|()| path),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Such as `C 2026-12-25 11-51-00`.
pub fn file_name(t: &Tree, time: i64) -> String {
    let mut roots: Vec<String> = Vec::new();
    for (_, r) in t.roots().take(4) {
        let path = r.path.to_string();
        let last = path.trim_end_matches(['\\', ':']).rsplit('\\').next().unwrap_or_default();
        let safe = |c: char| if c.is_alphanumeric() || " ._-".contains(c) { c } else { '_' };
        roots.push(last.chars().take(40).map(safe).collect());
    }
    let time = format_time(time).replace('T', " ").replace(':', "-");
    format!("{} {}", roots.join(" "), time.trim_end_matches('Z'))
}

/// One file in the folder of saved scans.
#[derive(Clone, Debug)]
pub struct SavedScan {
    pub path: PathBuf,
    pub size: u64,
    pub about: About,
}

/// All saved scans in a folder, the newest first. Reads only the start of each file, and
/// leaves out files that are something else.
pub fn list(folder: &Path) -> io::Result<Vec<SavedScan>> {
    let files = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let look = |path: PathBuf| {
        let file = File::open(&path).ok().filter(|_| path.extension().is_some_and(|e| e == EXTENSION))?;
        let size = file.metadata().ok()?.len();
        Some(SavedScan { about: read_about(&mut BufReader::new(file)).ok()?, path, size })
    };
    let mut all: Vec<_> = files.filter_map(|f| look(f.ok()?.path())).collect();
    all.sort_by(|a, b| b.about.taken.cmp(&a.about.taken).then_with(|| a.path.cmp(&b.path)));
    Ok(all)
}
