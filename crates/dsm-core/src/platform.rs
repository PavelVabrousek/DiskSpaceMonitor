//! What the core needs from the operating system.

use crate::cleanup::Permit;
use crate::path::WinPath;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Range;

pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_SPARSE: u32 = 0x200;
pub const ATTR_REPARSE: u32 = 0x400;
pub const ATTR_COMPRESSED: u32 = 0x800;
pub const ATTR_OFFLINE: u32 = 0x1000;
/// Encrypted by Windows for one user (EFS).
pub const ATTR_ENCRYPTED: u32 = 0x4000;
pub const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// A file of at least this size that claims to use no space is checked again. Contents of
/// smaller files can be stored inside the file table, where they really need no extra space.
pub const SMALLEST_HIDDEN: u64 = 4096;

/// Set in the reparse tag of items that stand for another place: junctions, symbolic links
/// and mount points. Cloud placeholders and compressed system files do not have it.
const TAG_NAME_SURROGATE: u32 = 0x2000_0000;

/// A failed system call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SysError {
    pub operation: &'static str,
    pub path: String,
    /// Windows error code. 5 means access denied.
    pub code: u32,
}

impl fmt::Display for SysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.code {
            2 | 3 => " (not found)",
            5 => " (access denied)",
            32 => " (in use by another program)",
            _ => "",
        };
        write!(f, "{}: Windows error {}{reason}: {}", self.operation, self.code, self.path)
    }
}

impl std::error::Error for SysError {}

/// One item as the file system reported it.
#[derive(Clone, Debug, Default)]
pub struct RawEntry {
    /// Position of the WTF-8 name in [`Listing::names`].
    pub name: Range<u32>,
    pub attributes: u32,
    /// Zero if unknown or not a reparse point.
    pub reparse_tag: u32,
    pub logical: u64,
    pub allocated: u64,
    /// 100-nanosecond intervals since 1601, as Windows counts.
    pub modified: i64,
    /// Zero if the file system has none.
    pub file_id: u128,
    /// The newest of all times the file system keeps, except the last access. An unpacked file
    /// can have an old modified time although it was created a minute ago.
    pub touched: i64,
}

impl RawEntry {
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTR_DIRECTORY != 0
    }

    /// True for junctions, symbolic links and mount points. An unknown tag counts as a link,
    /// because not entering a folder is safer than looping.
    pub fn is_link(&self) -> bool {
        self.attributes & ATTR_REPARSE != 0 && (self.reparse_tag == 0 || self.reparse_tag & TAG_NAME_SURROGATE != 0)
    }

    /// True if reading the item could make Windows download it.
    pub fn is_cloud_only(&self) -> bool {
        self.attributes & (ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
            || (!self.is_dir() && self.attributes & ATTR_OFFLINE != 0)
    }
}

/// The contents of one folder.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub names: Vec<u8>,
    pub entries: Vec<RawEntry>,
}

impl Listing {
    pub fn name(&self, e: &RawEntry) -> &[u8] {
        self.names.get(e.name.start as usize..e.name.end as usize).unwrap_or_default()
    }
}

/// Reads one folder without following links or triggering downloads.
pub trait DirectoryReader: Send + Sync {
    /// Adds the folder's items to `out`. On error, items already added stay there.
    /// Stops early, without an error, once `cancelled` returns true.
    fn read_dir(&self, path: &WinPath, cancelled: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError>;

    /// True if sizes from `read_dir` below this starting point are exact. Folder entries of
    /// Windows can be out of date.
    fn has_exact_sizes(&self, _: &WinPath) -> bool {
        false
    }
}

/// What other programs may do with a file while it is open here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// Everything.
    None,
    /// Only read. Fails if a program already has the file open for writing.
    Unchanged,
}

/// Facts that show whether a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentFacts {
    pub logical: u64,
    pub modified: i64,
    /// Zero if the file system has none.
    pub file_id: u128,
}

/// A file opened for reading. It stays open until this is dropped.
pub trait OpenContent {
    /// Asks the file system each time.
    fn facts(&self) -> Result<ContentFacts, SysError>;
    /// Returns 0 at the end of the file.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError>;
    /// True if the file has further data streams that a copy of its contents would lose.
    /// Marks that Windows and browsers add to downloads do not count.
    fn has_extra_data(&self) -> Result<bool, SysError>;
}

/// Reads contents. Refuses links, folders and files that are only online.
pub trait ContentReader: Send + Sync {
    fn open_content(&self, path: &WinPath, guard: Guard) -> Result<Box<dyn OpenContent + '_>, SysError>;
}

/// Facts read through an open handle. More reliable than a folder entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFacts {
    pub logical: u64,
    pub allocated: u64,
    pub links: u32,
}

/// Opens a file for its facts only, never its contents.
pub trait FileProbe: Send + Sync {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeInfo {
    /// Where the volume is mounted, such as `C:\`.
    pub root: String,
    pub label: String,
    pub file_system: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    pub serial: u64,
    /// True for hard disks, false for SSDs, `None` if Windows does not say.
    pub seek_penalty: Option<bool>,
    /// Size of the NTFS file table, if Windows tells without administrator rights.
    pub file_table: Option<u64>,
    /// Files use space in steps of this size. Zero if unknown.
    pub cluster: u64,
    /// Number of the physical disk, if the volume is on exactly one.
    pub disk: Option<u32>,
    /// Connected from outside, such as a USB drive or a memory card. Windows calls many of
    /// these "fixed".
    pub external: bool,
}

impl VolumeInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// The largest file the file system can hold, if it has a limit that matters.
    pub fn largest_file(&self) -> Option<u64> {
        let fat = ["FAT32", "FAT", "FAT16"].iter().any(|n| n.eq_ignore_ascii_case(&self.file_system));
        fat.then_some(u64::from(u32::MAX))
    }

    /// True if both are certainly on the same physical disk.
    pub fn shares_disk_with(&self, other: &Self) -> bool {
        self.root.eq_ignore_ascii_case(&other.root) || (self.disk.is_some() && self.disk == other.disk)
    }

    /// File IDs identify a file reliably only on these file systems.
    pub fn has_stable_ids(&self) -> bool {
        ["NTFS", "ReFS"].iter().any(|n| n.eq_ignore_ascii_case(&self.file_system))
    }
}

/// A scan starting point after links in it were resolved.
#[derive(Clone, Debug)]
pub struct RootInfo {
    pub path: WinPath,
    pub volume: VolumeInfo,
    pub is_volume_root: bool,
}

pub trait VolumeProvider: Send + Sync {
    fn volumes(&self) -> Vec<VolumeInfo>;
    /// Resolves a folder typed by the user. Fails if it does not exist or is not a folder.
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError>;
}

/// Everything a scan needs. It offers no way to change a file.
pub trait ScanPlatform: DirectoryReader + FileProbe + VolumeProvider {}
impl<T: DirectoryReader + FileProbe + VolumeProvider> ScanPlatform for T {}

/// What an open handle says about an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemFacts {
    /// The true location, after links and short names in the path were resolved.
    pub real_path: WinPath,
    pub attributes: u32,
    pub reparse_tag: u32,
    pub logical: u64,
    pub modified: i64,
    pub file_id: u128,
    pub links: u32,
    /// As in [`RawEntry::touched`].
    pub touched: i64,
    pub created: i64,
}

impl ItemFacts {
    pub fn stamp(&self) -> Stamp {
        Stamp { created: self.created, modified: self.modified, attributes: self.attributes & Stamp::KEPT }
    }
}

/// What a copy takes over from the original besides its contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub created: i64,
    pub modified: i64,
    pub attributes: u32,
}

impl Stamp {
    /// Read-only, hidden, system and archive.
    pub const KEPT: u32 = 0x1 | 0x2 | 0x4 | 0x20;
}

/// A new file under a temporary name. Dropping it without `finish` deletes it.
pub trait NewFile<'a> {
    fn write(&mut self, data: &[u8]) -> Result<(), SysError>;
    /// Returns once everything is on the drive, and opens the file again to check it.
    fn finish(self: Box<Self>) -> Result<Box<dyn WrittenFile + 'a>, SysError>;
}

/// A complete new file, still under its temporary name. Reading gets the data from the drive
/// and not from memory. Dropping it deletes it, unless `keep_as` succeeded.
pub trait WrittenFile: OpenContent {
    /// Gives the file its final name. Fails with [`is_taken`] if that name exists.
    fn keep_as(&mut self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError>;
}

/// True if a file could not get its name because an item with that name exists.
pub fn is_taken(e: &SysError) -> bool {
    matches!(e.code, 80 | 183)
}

/// Writes backups and restored files. Nothing here can replace or delete a file that was
/// there before, except an unfinished temporary file.
pub trait Writer: Send + Sync {
    /// Returns false if the folder exists already.
    fn create_folder(&self, path: &WinPath) -> Result<bool, SysError>;
    /// Starts a temporary file. One left there by an interrupted copy is replaced.
    fn create_part<'a>(&'a self, path: &WinPath) -> Result<Box<dyn NewFile<'a> + 'a>, SysError>;
    fn stamp_folder(&self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError>;
    /// Adds to the end of a file, creates it if needed, and returns once it is on the drive.
    fn append(&self, path: &WinPath, data: &[u8]) -> Result<(), SysError>;
    /// Opens an existing file so that reading gets the data from the drive and not from memory.
    fn open_direct(&self, path: &WinPath) -> Result<Box<dyn OpenContent + '_>, SysError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Only facts are needed. Never blocks other programs.
    Look,
    /// Other programs cannot write to the file while the item is held.
    Recycle,
    /// As above, and `delete` removes exactly the item that was opened.
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecycleError {
    /// Windows would delete the item permanently instead. Nothing was done.
    WouldDelete,
    System(SysError),
}

/// An item that stays open until this is dropped. A link is opened itself, never its target.
pub trait HeldItem {
    fn facts(&self) -> &ItemFacts;
    fn recycle(&self, permit: &Permit) -> Result<(), RecycleError>;
    /// Fails for a folder that is not empty.
    fn delete(&self, permit: &Permit) -> Result<(), SysError>;
}

/// The only way to remove something. Every removing call needs a [`Permit`], which only the
/// cleanup code of this crate can create, after all checks.
pub trait Remover: Send + Sync {
    fn hold(&self, path: &WinPath, purpose: Purpose) -> Result<Box<dyn HeldItem + '_>, SysError>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BinInfo {
    pub size: u64,
    pub items: u64,
}

/// The Recycle Bin of one drive, given as a root such as `C:\`.
pub trait RecycleBin: Send + Sync {
    fn info(&self, root: &str) -> Result<BinInfo, SysError>;
    fn empty(&self, root: &str, permit: &Permit) -> Result<(), SysError>;
}

/// Actions the user starts from a menu. They open other programs; none changes a file.
pub trait Shell: Send + Sync {
    fn open(&self, path: &WinPath) -> Result<(), SysError>;
    fn show_in_explorer(&self, path: &WinPath) -> Result<(), SysError>;
    /// Must be called from the thread that runs the window.
    fn properties(&self, path: &WinPath) -> Result<(), SysError>;
    /// Asks the user for a folder. `None` if they cancelled.
    fn pick_folder(&self) -> Option<WinPath>;
    /// Asks for the name of a new file. `ending` is an extension without the dot. The file may
    /// exist, so whoever creates it must not replace anything.
    fn pick_new_file(&self, name: &str, ending: &str) -> Option<WinPath>;
    /// The time the clock on the wall showed at a moment, in the same units.
    fn local_time(&self, ticks: i64) -> i64;
    /// Opens the page of the Windows settings that cleans up after updates.
    fn storage_settings(&self) -> Result<(), SysError>;
}
