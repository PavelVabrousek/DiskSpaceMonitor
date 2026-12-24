//! File types, largest files and the part of a drive a scan could not explain.

use crate::tree::{NodeId, SizeMode, Tree, flag};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Video,
    Images,
    Audio,
    Documents,
    Archives,
    Code,
    Applications,
    System,
    Other,
}

impl Category {
    pub fn of_extension(ext: &str) -> Self {
        match ext {
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg" | "mts" | "m2ts" | "flv"
            | "3gp" | "vob" => Self::Video,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif" | "avif" | "svg"
            | "ico" | "psd" | "raw" | "cr2" | "cr3" | "fit" | "fits" | "fts" | "xisf" | "nef" | "arw" | "dng"
            | "orf" | "rw2" => Self::Images,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "opus" | "m4a" | "wma" | "aiff" | "mid" => Self::Audio,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "xlsm" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "txt"
            | "rtf" | "md" | "epub" | "csv" | "one" | "pst" | "ost" | "msg" | "eml" => Self::Documents,
            "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "cab" | "iso" | "img" | "wim"
            | "esd" | "vhd" | "vhdx" | "vmdk" | "vdi" => Self::Archives,
            "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "py" | "js" | "ts" | "tsx" | "jsx"
            | "go" | "rb" | "php" | "swift" | "html" | "css" | "json" | "xml" | "yaml" | "yml" | "toml" | "sql"
            | "sh" | "ps1" | "bat" | "cmd" | "ipynb" | "rlib" | "rmeta" | "pdb" | "obj" | "o" | "lib" | "a" | "pyc" => {
                Self::Code
            }
            "exe" | "msi" | "msix" | "msixbundle" | "appx" | "appxbundle" | "apk" | "jar" | "dll" | "ocx" => {
                Self::Applications
            }
            "sys" | "drv" | "cat" | "mui" | "inf" | "pnf" | "dat" | "log" | "etl" | "evtx" | "dmp" | "mum"
            | "manifest" | "tmp" | "msp" | "ttf" | "otf" | "fon" => Self::System,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TypeStat {
    /// Without the dot. Empty for files without an extension.
    pub extension: String,
    pub category: Category,
    pub files: u64,
    pub logical: u64,
    pub allocated: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CategoryStat {
    pub files: u64,
    pub logical: u64,
    pub allocated: u64,
}

fn counted_files(t: &Tree, below: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    t.descendants(below).filter(|n| !t.has(*n, flag::DIR | flag::LINK | flag::EXCLUDED | flag::REMOVED))
}

/// Totals per extension below a folder, largest first.
pub fn file_types(t: &Tree, below: NodeId, mode: SizeMode) -> Vec<TypeStat> {
    let mut by: HashMap<&str, TypeStat> = HashMap::new();
    for n in counted_files(t, below) {
        let ext = t.extension_name(n);
        let s = by.entry(ext).or_insert_with(|| TypeStat {
            extension: ext.to_owned(),
            category: Category::of_extension(ext),
            files: 0,
            logical: 0,
            allocated: 0,
        });
        s.files += 1;
        if !t.has(n, flag::COUNTED_ELSEWHERE) {
            s.logical += t.size(n, SizeMode::Logical);
            s.allocated += t.size(n, SizeMode::Allocated);
        }
    }
    let mut v: Vec<_> = by.into_values().collect();
    let size = |s: &TypeStat| if mode == SizeMode::Logical { s.logical } else { s.allocated };
    v.sort_by(|a, b| size(b).cmp(&size(a)).then_with(|| a.extension.cmp(&b.extension)));
    v
}

pub fn categories(types: &[TypeStat]) -> BTreeMap<Category, CategoryStat> {
    let mut by: BTreeMap<_, CategoryStat> = BTreeMap::new();
    for t in types {
        let c = by.entry(t.category).or_default();
        c.files += t.files;
        c.logical += t.logical;
        c.allocated += t.allocated;
    }
    by
}

/// The largest files below a folder, largest first. A file with several names appears once.
pub fn largest_files(t: &Tree, below: NodeId, mode: SizeMode, limit: usize) -> Vec<NodeId> {
    let mut heap = BinaryHeap::new();
    for n in counted_files(t, below).filter(|n| !t.has(*n, flag::COUNTED_ELSEWHERE)) {
        heap.push(Reverse((t.size(n, mode), Reverse(n))));
        if heap.len() > limit {
            heap.pop();
        }
    }
    heap.into_sorted_vec().into_iter().map(|Reverse((_, Reverse(n)))| n).collect()
}

/// What Windows reports as used on a drive, compared with what the scan found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DriveBalance {
    pub drive: String,
    pub used: u64,
    pub found: u64,
    /// NTFS file table, if known. It is used space that belongs to no file.
    pub file_table: Option<u64>,
    /// Used space that is still unexplained. Negative if more was found than Windows reports,
    /// for example because files changed during the scan.
    pub unaccounted: i64,
    pub unread_folders: u64,
}

/// One entry per scanned drive. Folders inside a drive cannot be compared.
pub fn drive_balance(t: &Tree) -> Vec<DriveBalance> {
    t.roots()
        .filter(|(_, r)| r.is_volume_root)
        .map(|(n, r)| {
            let (used, totals) = (r.volume.used(), t.totals(n));
            let known = totals.allocated + r.volume.file_table.unwrap_or(0);
            DriveBalance {
                drive: r.volume.root.clone(),
                used,
                found: totals.allocated,
                file_table: r.volume.file_table,
                unaccounted: used as i64 - known as i64,
                unread_folders: totals.unread,
            }
        })
        .collect()
}
