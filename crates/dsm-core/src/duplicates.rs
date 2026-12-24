//! Files and folders with the same contents.
//!
//! Files of the same size are compared by the hash of their first and last blocks, and those
//! that still agree by the hash of everything. Only the last step creates a
//! [`DuplicateGroup`]. A name, a size or a date never does.

use crate::cleanup::Problem;
use crate::finds::own_items;
use crate::path::WinPath;
use crate::platform::*;
use crate::protect::Places;
use crate::scan::CancelToken;
use crate::tree::{NodeId, SizeMode, Tree, flag};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// Length of the first and of the last block.
const EDGE: u64 = 64 << 10;
const BUFFER: usize = 1 << 20;

/// BLAKE3 of all contents.
pub type ContentHash = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Smaller files are compared only as a part of identical folders.
    pub min_size: u64,
    /// Also look at the data of installed programs.
    pub app_data: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub node: NodeId,
    pub path: WinPath,
    /// For a folder, the newest time of a file inside.
    pub modified: i64,
    pub allocated: u64,
}

/// Items whose complete contents were read and are the same. Has at least two copies.
#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    is_folder: bool,
    size: u64,
    files: u64,
    copies: Vec<Copy>,
}

impl DuplicateGroup {
    pub fn is_folder(&self) -> bool {
        self.is_folder
    }
    /// Length of one copy.
    pub fn size(&self) -> u64 {
        self.size
    }
    /// Files in one copy.
    pub fn files(&self) -> u64 {
        self.files
    }
    pub fn copies(&self) -> &[Copy] {
        &self.copies
    }
    /// Space that is free once only one copy is left.
    pub fn wasted(&self) -> u64 {
        let all = self.copies.iter().map(|c| c.allocated);
        all.clone().sum::<u64>() - all.max().unwrap_or(0)
    }

    /// The copies that can go. Always leaves at least one, and never contains a copy in a
    /// protected folder. `None` if the rule says nothing about this group.
    pub fn choose(&self, keep: &Keep, shielded: &[WinPath]) -> Option<Vec<NodeId>> {
        let stays: Vec<NodeId> = match keep {
            Keep::Newest => self.copies.iter().max_by_key(|c| (c.modified, Reverse(&c.path))).map(|c| c.node),
            Keep::Oldest => self.copies.iter().min_by_key(|c| (c.modified, &c.path)).map(|c| c.node),
            Keep::InFolder(f) => {
                let inside: Vec<_> = self.copies.iter().filter(|c| c.path.is_within(f)).map(|c| c.node).collect();
                return (!inside.is_empty()).then(|| self.others(&inside, shielded));
            }
        }
        .into_iter()
        .collect();
        (!stays.is_empty()).then(|| self.others(&stays, shielded))
    }

    fn others(&self, stays: &[NodeId], shielded: &[WinPath]) -> Vec<NodeId> {
        let goes = |c: &&Copy| !stays.contains(&c.node) && !is_shielded(&c.path, shielded);
        self.copies.iter().filter(goes).map(|c| c.node).collect()
    }
}

/// True if the item is in a protected folder or contains one.
fn is_shielded(path: &WinPath, shielded: &[WinPath]) -> bool {
    shielded.iter().any(|s| path.is_within(s) || s.is_within(path))
}

/// Which copy of each group stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Keep {
    Newest,
    Oldest,
    /// All copies in this folder stay. Groups without a copy there are left alone.
    InFolder(WinPath),
}

/// The result of a search.
#[derive(Clone, Debug, Default)]
pub struct Duplicates {
    groups: Vec<DuplicateGroup>,
    /// Group number of each copy.
    index: HashMap<NodeId, usize>,
    /// Contents of all files that are in a group or in an identical folder.
    contents: HashMap<NodeId, ContentHash>,
    /// Folders in which the user wants to keep all copies.
    pub shielded: Vec<WinPath>,
    /// Files that could not be compared.
    pub skipped: Vec<(WinPath, Problem)>,
}

impl Duplicates {
    /// Most wasted space first. A file inside an identical folder is also in a group itself.
    pub fn groups(&self) -> &[DuplicateGroup] {
        &self.groups
    }

    pub fn group_of(&self, n: NodeId) -> Option<&DuplicateGroup> {
        self.groups.get(*self.index.get(&n)?)
    }

    pub(crate) fn content(&self, n: NodeId) -> Option<&ContentHash> {
        self.contents.get(&n)
    }

    pub fn is_shielded(&self, path: &WinPath) -> bool {
        is_shielded(path, &self.shielded)
    }

    /// Space that is free once only one copy of each file is left.
    pub fn wasted(&self) -> u64 {
        self.groups.iter().filter(|g| !g.is_folder).map(DuplicateGroup::wasted).sum()
    }

    /// An empty result with the same protected folders.
    pub fn forget(&self) -> Self {
        Self { shielded: self.shielded.clone(), ..Default::default() }
    }

    /// Drops copies that were removed or replaced by a rescan, and groups with one copy left.
    pub fn drop_outdated(&mut self, t: &Tree) {
        let gone = |n: NodeId| t.has(n, flag::REMOVED | flag::EXCLUDED);
        self.contents.retain(|n, _| !gone(*n));
        for g in &mut self.groups {
            g.copies.retain(|c| {
                // A rescan keeps the folder but replaces what is inside.
                let known = |x: NodeId| t.has(x, flag::DIR) || t.own_size(x) == 0 || self.contents.contains_key(&x);
                !gone(c.node) && (!g.is_folder || t.descendants(c.node).all(known))
            });
        }
        self.groups.retain(|g| g.copies.len() > 1);
        self.sort();
    }

    fn sort(&mut self) {
        self.groups.sort_by_cached_key(|g| (Reverse(g.wasted()), g.copies.first().map(|c| c.path.clone())));
        let of = |(i, g): (usize, &DuplicateGroup)| g.copies.iter().map(move |c| (c.node, i)).collect::<Vec<_>>();
        self.index = self.groups.iter().enumerate().flat_map(of).collect();
    }
}

// ---- preparing ----------------------------------------------------------------------------

#[derive(Debug)]
struct Candidate {
    node: NodeId,
    path: WinPath,
    size: u64,
    allocated: u64,
    modified: i64,
    file_id: u128,
    /// Position in `Search::disks`.
    disk: usize,
    /// Shown on its own, not only as a part of a folder.
    own: bool,
}

#[derive(Clone, Copy, Debug)]
enum Child {
    File { node: NodeId, size: u64, modified: i64 },
    Folder(NodeId),
}

/// A folder that has the same names and sizes inside as another one.
#[derive(Debug)]
struct Folder {
    path: WinPath,
    parent: Option<NodeId>,
    allocated: u64,
    children: Vec<(Vec<u8>, Child)>,
}

/// The files that need to be read. Holds everything itself, so the tree can change meanwhile.
#[derive(Debug, Default)]
pub struct Search {
    files: Vec<Candidate>,
    /// In the order of their numbers, so contents always come after the folder around them.
    folders: BTreeMap<NodeId, Folder>,
    alike: Vec<Vec<NodeId>>,
    /// Serial number, and how many files to read at the same time.
    disks: Vec<(u64, usize)>,
    shielded: Vec<WinPath>,
}

impl Search {
    pub fn new(t: &Tree, places: &Places, o: &Options, shielded: Vec<WinPath>) -> Self {
        let mut s = Self { shielded, ..Self::default() };
        let mut files = Vec::new();
        let mut folders = Vec::new();
        own_items(t, places, o.app_data, |n| {
            if t.has(n, flag::DIR) {
                folders.push(n);
            } else if !t.has(n, flag::CLOUD_ONLY | flag::COUNTED_ELSEWHERE) && t.own_size(n) > 0 {
                files.push(n);
            }
        });
        let min = o.min_size.max(1);
        s.find_folders(t, places, &folders, min);
        let inside: HashSet<NodeId> = s.folders.values().flat_map(|f| &f.children).filter_map(file_of).collect();
        files.retain(|n| t.own_size(*n) >= min);
        let own: HashSet<NodeId> = files.iter().copied().collect();
        // Identical folders need all their files compared, even small ones and those of tools.
        files.extend(inside.into_iter().filter(|n| !own.contains(n) && t.own_size(*n) > 0));

        let mut count: HashMap<u64, u32> = HashMap::new();
        for n in &files {
            *count.entry(t.own_size(*n)).or_default() += 1;
        }
        files.retain(|n| count.get(&t.own_size(*n)).is_some_and(|c| *c > 1));
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        for n in files {
            let path = t.path(n);
            let Some(root) = t.root_of(n).filter(|_| !places.protects(&path)) else { continue };
            let serial = root.volume.serial;
            let disk = s.disks.iter().position(|d| d.0 == serial).unwrap_or_else(|| {
                // Jumping between files makes a hard disk much slower.
                let readers = if root.volume.seek_penalty == Some(false) { cpus.clamp(1, 4) } else { 1 };
                s.disks.push((serial, readers));
                s.disks.len() - 1
            });
            s.files.push(Candidate {
                node: n,
                path,
                size: t.own_size(n),
                allocated: t.own_allocated(n),
                modified: t.modified(n),
                file_id: t.file_id(n),
                disk,
                own: own.contains(&n),
            });
        }
        s
    }

    pub fn files(&self) -> usize {
        self.files.len()
    }

    /// Finds folders with the same names and sizes inside, without reading any file.
    fn find_folders(&mut self, t: &Tree, places: &Places, all: &[NodeId], min: u64) {
        let key = |n: NodeId| {
            let s = t.totals(n);
            (s.logical, s.files, s.folders)
        };
        let mut same: HashMap<_, Vec<NodeId>> = HashMap::new();
        for n in all.iter().filter(|n| t.totals(**n).logical >= min) {
            same.entry(key(*n)).or_default().push(*n);
        }
        same.retain(|_, v| v.len() > 1);
        // Folders and everything inside, contents first.
        let mut order: Vec<NodeId> = Vec::new();
        for n in same.values().flatten() {
            order.push(*n);
            order.extend(t.descendants(*n).filter(|x| t.has(*x, flag::DIR)));
        }
        order.sort_unstable_by_key(|n| Reverse(*n));
        order.dedup();
        let mut shapes: HashMap<NodeId, Option<ContentHash>> = HashMap::with_capacity(order.len());
        let mut folders = HashMap::new();
        for &n in &order {
            let unclear = |x| t.has(x, flag::LINK | flag::CLOUD_ONLY | flag::EXCLUDED | flag::UNREAD | flag::HARD_LINK);
            let mut children = Vec::new();
            let mut clear = !unclear(n);
            for c in t.children(n) {
                clear &= !unclear(c);
                let child = if t.has(c, flag::DIR) {
                    Child::Folder(c)
                } else {
                    Child::File { node: c, size: t.own_size(c), modified: t.modified(c) }
                };
                children.push((t.name_bytes(c).to_vec(), child));
            }
            children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            let shape = if clear {
                digest(&children, |c| match c {
                    Child::File { size, .. } => Some(*blake3::hash(&size.to_le_bytes()).as_bytes()),
                    Child::Folder(f) => shapes.get(f).copied().flatten(),
                })
            } else {
                None
            };
            shapes.insert(n, shape);
            if shape.is_some() {
                let allocated = t.size(n, SizeMode::Allocated);
                folders.insert(n, Folder { path: t.path(n), parent: t.parent(n), allocated, children });
            }
        }
        for v in same.into_values() {
            let mut by_shape: HashMap<ContentHash, Vec<NodeId>> = HashMap::new();
            for n in v {
                if let Some(Some(s)) = shapes.get(&n)
                    && !places.protects(&t.path(n))
                {
                    by_shape.entry(*s).or_default().push(n);
                }
            }
            self.alike.extend(by_shape.into_values().filter(|v| v.len() > 1));
        }
        // Keep only the folders that are alike and what is inside them.
        let mut wanted: Vec<NodeId> = self.alike.iter().flatten().copied().collect();
        while let Some(n) = wanted.pop() {
            if let Some(f) = folders.remove(&n) {
                wanted.extend(
                    f.children.iter().filter_map(|(_, c)| if let Child::Folder(x) = c { Some(*x) } else { None }),
                );
                self.folders.insert(n, f);
            }
        }
    }
}

fn file_of((_, c): &(Vec<u8>, Child)) -> Option<NodeId> {
    if let Child::File { node, .. } = c { Some(*node) } else { None }
}

/// Combines sorted names and what `of` says about each child. `None` if one is unknown.
fn digest(children: &[(Vec<u8>, Child)], of: impl Fn(&Child) -> Option<ContentHash>) -> Option<ContentHash> {
    let mut h = blake3::Hasher::new();
    for (name, c) in children {
        h.update(&(name.len() as u64).to_le_bytes());
        h.update(name);
        h.update(&[u8::from(matches!(c, Child::Folder(_)))]);
        h.update(&of(c)?);
    }
    Some(*h.finalize().as_bytes())
}

// ---- reading ------------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct SearchProgress {
    /// Complete contents are being read, no longer only first and last blocks.
    pub full: AtomicBool,
    pub bytes: AtomicU64,
    pub all_bytes: AtomicU64,
}

/// Reads one opened file from start to end.
pub(crate) fn hash_all(
    f: &mut dyn OpenContent,
    size: u64,
    mut tick: impl FnMut(u64) -> bool,
    buf: &mut Vec<u8>,
) -> Result<ContentHash, Problem> {
    let mut h = blake3::Hasher::new();
    read_part(f, 0, size, &mut h, &mut tick, buf)?;
    Ok(*h.finalize().as_bytes())
}

fn read_part(
    f: &mut dyn OpenContent,
    mut at: u64,
    end: u64,
    h: &mut blake3::Hasher,
    tick: &mut dyn FnMut(u64) -> bool,
    buf: &mut Vec<u8>,
) -> Result<(), Problem> {
    buf.resize(BUFFER, 0);
    while at < end {
        let want = usize::try_from(end - at).unwrap_or(BUFFER).min(BUFFER);
        let n = f.read_at(at, &mut buf[..want]).map_err(Problem::from)?;
        // Shorter than its size: somebody is changing it.
        let Some(part) = buf.get(..n).filter(|p| !p.is_empty()) else { return Err(Problem::Changed) };
        h.update(part);
        at += n as u64;
        if !tick(n as u64) {
            return Err(Problem::Changed);
        }
    }
    Ok(())
}

impl Search {
    /// Reads the files. `None` if cancelled.
    pub fn run(
        self,
        reader: &dyn ContentReader,
        progress: &SearchProgress,
        cancel: &CancelToken,
    ) -> Option<Duplicates> {
        let skipped = Mutex::new(Vec::new());
        // Small files are read completely in the first step already.
        let is_small = |c: &Candidate| c.size <= 2 * EDGE;
        let all: Vec<usize> = (0..self.files.len()).collect();
        let first = self.read(&all, false, reader, progress, cancel, &skipped)?;
        let mut same: HashMap<(u64, ContentHash), Vec<usize>> = HashMap::new();
        for (i, h) in first {
            same.entry((self.files[i].size, h)).or_default().push(i);
        }
        same.retain(|_, v| v.len() > 1);
        let (small, large): (Vec<_>, Vec<_>) =
            same.into_iter().partition(|(_, v)| v.first().is_some_and(|i| is_small(&self.files[*i])));
        progress.full.store(true, Relaxed);
        let mut rest: Vec<usize> = large.into_iter().flat_map(|(_, v)| v).collect();
        rest.sort_unstable();
        let mut equal: HashMap<(u64, ContentHash), Vec<usize>> = small.into_iter().collect();
        for (i, h) in self.read(&rest, true, reader, progress, cancel, &skipped)? {
            equal.entry((self.files[i].size, h)).or_default().push(i);
        }
        equal.retain(|_, v| v.len() > 1);

        let mut d = Duplicates {
            shielded: self.shielded.clone(),
            skipped: skipped.into_inner().unwrap_or_else(PoisonError::into_inner),
            ..Default::default()
        };
        for ((size, hash), v) in equal {
            d.contents.extend(v.iter().map(|i| (self.files[*i].node, hash)));
            let mut copies: Vec<Copy> = v.iter().map(|i| &self.files[*i]).filter(|c| c.own).map(copy_of).collect();
            copies.sort_by(|a, b| a.path.cmp(&b.path));
            if copies.len() > 1 {
                d.groups.push(DuplicateGroup { is_folder: false, size, files: 1, copies });
            }
        }
        self.same_folders(&mut d);
        d.sort();
        Some(d)
    }

    fn read(
        &self,
        which: &[usize],
        full: bool,
        reader: &dyn ContentReader,
        progress: &SearchProgress,
        cancel: &CancelToken,
        skipped: &Mutex<Vec<(WinPath, Problem)>>,
    ) -> Option<Vec<(usize, ContentHash)>> {
        let length = |c: &Candidate| if full { c.size } else { c.size.min(2 * EDGE) };
        progress.bytes.store(0, Relaxed);
        progress.all_bytes.store(which.iter().map(|i| length(&self.files[*i])).sum(), Relaxed);
        let done = Mutex::new(Vec::with_capacity(which.len()));
        let put = |i: usize, r: Result<ContentHash, Problem>| match r {
            Ok(h) => done.lock().unwrap_or_else(PoisonError::into_inner).push((i, h)),
            Err(p) => {
                skipped.lock().unwrap_or_else(PoisonError::into_inner).push((self.files[i].path.clone(), p));
            }
        };
        std::thread::scope(|s| {
            for (disk, (_, readers)) in self.disks.iter().enumerate() {
                let queue: Vec<usize> = which.iter().copied().filter(|i| self.files[*i].disk == disk).collect();
                let queue = std::sync::Arc::new((queue, AtomicUsize::new(0)));
                for _ in 0..*readers {
                    let (queue, put) = (queue.clone(), &put);
                    s.spawn(move || {
                        let mut buf = Vec::new();
                        while let Some(&i) = queue.0.get(queue.1.fetch_add(1, Relaxed)) {
                            if cancel.is_cancelled() {
                                return;
                            }
                            let c = &self.files[i];
                            let mut read = 0;
                            let r = compare_one(c, full, reader, &mut buf, |n| {
                                read += n;
                                progress.bytes.fetch_add(n, Relaxed);
                                !cancel.is_cancelled()
                            });
                            progress.bytes.fetch_add(length(c).saturating_sub(read), Relaxed);
                            put(i, r);
                        }
                    });
                }
            }
        });
        if cancel.is_cancelled() { None } else { Some(done.into_inner().unwrap_or_else(PoisonError::into_inner)) }
    }

    /// Finds folders that are identical because everything inside is.
    fn same_folders(&self, d: &mut Duplicates) {
        let nothing = *blake3::hash(b"").as_bytes();
        // Per folder: hash of names and contents, newest time, length and number of files.
        let mut known: HashMap<NodeId, (ContentHash, i64, u64, u64)> = HashMap::new();
        for (n, f) in self.folders.iter().rev() {
            let hash = digest(&f.children, |c| match c {
                Child::File { size: 0, .. } => Some(nothing),
                Child::File { node, .. } => d.contents.get(node).copied(),
                Child::Folder(x) => known.get(x).map(|k| k.0),
            });
            let Some(hash) = hash else { continue };
            let (mut newest, mut size, mut files) = (0, 0, 0);
            for (_, c) in &f.children {
                let (m, s, k) = match c {
                    Child::File { size, modified, .. } => (*modified, *size, 1),
                    Child::Folder(x) => known.get(x).map_or((0, 0, 0), |k| (k.1, k.2, k.3)),
                };
                newest = newest.max(m);
                size += s;
                files += k;
            }
            known.insert(*n, (hash, newest, size, files));
        }
        let mut groups: Vec<Vec<NodeId>> = Vec::new();
        for v in &self.alike {
            let mut by_hash: HashMap<ContentHash, Vec<NodeId>> = HashMap::new();
            for n in v {
                if let Some(k) = known.get(n) {
                    by_hash.entry(k.0).or_default().push(*n);
                }
            }
            groups.extend(by_hash.into_values().filter(|v| v.len() > 1));
        }
        let of: HashMap<NodeId, usize> =
            groups.iter().enumerate().flat_map(|(i, v)| v.iter().map(move |n| (*n, i))).collect();
        for v in &groups {
            // If the folders around them are identical too, only those are shown.
            let above: Vec<Option<NodeId>> = v.iter().map(|n| self.folders.get(n).and_then(|f| f.parent)).collect();
            let up: HashSet<Option<usize>> = above.iter().map(|p| p.and_then(|p| of.get(&p).copied())).collect();
            let different: HashSet<_> = above.iter().collect();
            if up.len() == 1 && !up.contains(&None) && different.len() == v.len() {
                continue;
            }
            let copy = |n: &NodeId| {
                let f = self.folders.get(n)?;
                Some(Copy { node: *n, path: f.path.clone(), modified: known.get(n)?.1, allocated: f.allocated })
            };
            let mut copies: Vec<Copy> = v.iter().filter_map(copy).collect();
            copies.sort_by(|a, b| a.path.cmp(&b.path));
            let Some(k) = v.first().and_then(|n| known.get(n)) else { continue };
            // With a single file inside, the group of that file says the same.
            if copies.len() > 1 && k.3 > 1 {
                d.groups.push(DuplicateGroup { is_folder: true, size: k.2, files: k.3, copies });
            }
        }
    }
}

fn copy_of(c: &Candidate) -> Copy {
    Copy { node: c.node, path: c.path.clone(), modified: c.modified, allocated: c.allocated }
}

fn compare_one(
    c: &Candidate,
    full: bool,
    reader: &dyn ContentReader,
    buf: &mut Vec<u8>,
    mut tick: impl FnMut(u64) -> bool,
) -> Result<ContentHash, Problem> {
    let mut f = reader.open_content(&c.path, Guard::None).map_err(Problem::from)?;
    let before = f.facts().map_err(Problem::from)?;
    let same_id = c.file_id == 0 || before.file_id == 0 || c.file_id == before.file_id;
    if before.logical != c.size || before.modified != c.modified || !same_id {
        return Err(Problem::Changed);
    }
    let hash = if full || c.size <= 2 * EDGE {
        hash_all(&mut *f, c.size, tick, buf)?
    } else {
        let mut h = blake3::Hasher::new();
        read_part(&mut *f, 0, EDGE, &mut h, &mut tick, buf)?;
        read_part(&mut *f, c.size - EDGE, c.size, &mut h, &mut tick, buf)?;
        *h.finalize().as_bytes()
    };
    // Somebody may have written to it meanwhile. Then the hash describes no real state.
    if f.facts().map_err(Problem::from)? != before {
        return Err(Problem::Changed);
    }
    Ok(hash)
}
