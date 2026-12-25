//! The compact disk model: parallel arrays indexed by a 32-bit node number.
//!
//! The children of a folder have consecutive numbers. Totals of all parent folders are
//! updated with every change, so they are correct at any moment of a scan.

use crate::path::{WinPath, display_name};
use crate::platform::{Listing, RawEntry, RootInfo, SysError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    /// The invisible node above all scanned drives and folders.
    pub const TOP: Self = Self(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

const NONE: u32 = u32::MAX;

/// State bits of a node.
pub mod flag {
    pub const DIR: u16 = 1;
    /// Junction, symbolic link or mount point. Never entered.
    pub const LINK: u16 = 1 << 1;
    /// Contents are online. Never opened.
    pub const CLOUD_ONLY: u16 = 1 << 2;
    pub const EXCLUDED: u16 = 1 << 3;
    /// The folder could not be read, or only partly.
    pub const UNREAD: u16 = 1 << 4;
    /// The file has more than one name inside the scan.
    pub const HARD_LINK: u16 = 1 << 5;
    /// Another name of the same file already counts the space.
    pub const COUNTED_ELSEWHERE: u16 = 1 << 6;
    /// Replaced by a rescan. The number is never used again.
    pub const REMOVED: u16 = 1 << 7;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeMode {
    #[default]
    Allocated,
    Logical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub logical: u64,
    pub allocated: u64,
    /// Every name counts, so a file with two names counts twice here but its space only once.
    pub files: u64,
    pub folders: u64,
    /// Folders below that could not be read completely.
    pub unread: u64,
}

impl Totals {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Allocated => self.allocated,
            SizeMode::Logical => self.logical,
        }
    }

    fn add(&mut self, o: &Self) {
        self.logical += o.logical;
        self.allocated += o.allocated;
        self.files += o.files;
        self.folders += o.folders;
        self.unread += o.unread;
    }

    fn sub(&mut self, o: &Self) {
        self.logical = self.logical.saturating_sub(o.logical);
        self.allocated = self.allocated.saturating_sub(o.allocated);
        self.files = self.files.saturating_sub(o.files);
        self.folders = self.folders.saturating_sub(o.folders);
        self.unread = self.unread.saturating_sub(o.unread);
    }
}

#[derive(Clone, Debug, Default)]
struct Folder {
    first: u32,
    count: u32,
    totals: Totals,
}

/// A file with several names inside the scan.
#[derive(Clone, Debug)]
pub struct LinkGroup {
    pub names: Vec<NodeId>,
}

#[derive(Clone, Debug, Default)]
pub struct Tree {
    parent: Vec<u32>,
    name_at: Vec<u32>,
    name_len: Vec<u16>,
    flags: Vec<u16>,
    ext: Vec<u32>,
    folder: Vec<u32>,
    attributes: Vec<u32>,
    logical: Vec<u64>,
    allocated: Vec<u64>,
    modified: Vec<i64>,
    file_id: Vec<u64>,

    names: Vec<u8>,
    folders: Vec<Folder>,
    /// Upper halves of 128-bit file IDs, which only ReFS uses.
    wide_ids: HashMap<u32, u64>,
    extensions: Vec<Box<str>>,
    extension_index: HashMap<Box<str>, u32>,
    roots: Vec<RootInfo>,
    skipped: Vec<(NodeId, SysError)>,
}

/// The scan holds more items than 32-bit numbers allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the scan holds more items than the disk model supports")
    }
}
impl std::error::Error for TooLarge {}

impl Tree {
    pub fn new(roots: Vec<RootInfo>) -> Result<Self, TooLarge> {
        let mut t = Self::default();
        t.extension("");
        let top = RawEntry {
            name: 0..0,
            attributes: crate::platform::ATTR_DIRECTORY,
            reparse_tag: 0,
            logical: 0,
            allocated: 0,
            modified: 0,
            file_id: 0,
            touched: 0,
        };
        t.push_node(NONE, b"", &top, flag::DIR)?;
        let first = t.parent.len() as u32;
        for r in &roots {
            t.push_node(0, r.path.as_bytes(), &top, flag::DIR)?;
        }
        if let Some(f) = t.folders.first_mut() {
            f.first = first;
            f.count = roots.len() as u32;
            f.totals.folders = roots.len() as u64;
        }
        t.roots = roots;
        Ok(t)
    }

    fn push_node(&mut self, parent: u32, name: &[u8], e: &RawEntry, flags: u16) -> Result<u32, TooLarge> {
        let id = u32::try_from(self.parent.len()).ok().filter(|i| *i != NONE).ok_or(TooLarge)?;
        let at = u32::try_from(self.names.len()).map_err(|_| TooLarge)?;
        let len = u16::try_from(name.len()).map_err(|_| TooLarge)?;
        let is_dir = flags & flag::DIR != 0;
        self.parent.push(parent);
        self.name_at.push(at);
        self.name_len.push(len);
        self.names.extend_from_slice(name);
        self.flags.push(flags);
        let ext = if is_dir { 0 } else { self.extension(&extension_of(name)) };
        self.ext.push(ext);
        self.folder.push(if is_dir { self.folders.len() as u32 } else { NONE });
        if is_dir {
            self.folders.push(Folder::default());
        }
        self.attributes.push(e.attributes);
        self.logical.push(e.logical);
        self.allocated.push(e.allocated);
        self.modified.push(e.modified);
        self.file_id.push(e.file_id as u64);
        let high = (e.file_id >> 64) as u64;
        if high != 0 {
            self.wide_ids.insert(id, high);
        }
        Ok(id)
    }

    fn extension(&mut self, ext: &str) -> u32 {
        if let Some(i) = self.extension_index.get(ext) {
            return *i;
        }
        let i = self.extensions.len() as u32;
        self.extensions.push(ext.into());
        self.extension_index.insert(ext.into(), i);
        i
    }

    // ---- building -------------------------------------------------------------------

    /// Adds the contents of `folder` and returns the numbers they got. `excluded` holds one
    /// value per entry.
    pub(crate) fn add_listing(
        &mut self,
        folder: NodeId,
        list: &Listing,
        excluded: &[bool],
        error: Option<SysError>,
    ) -> Result<Range<u32>, TooLarge> {
        let first = self.parent.len() as u32;
        let mut sum = Totals::default();
        for (i, e) in list.entries.iter().enumerate() {
            let mut flags = 0;
            if e.is_link() {
                flags |= flag::LINK;
            }
            if e.is_dir() {
                flags |= flag::DIR;
            }
            if e.is_cloud_only() {
                flags |= flag::CLOUD_ONLY;
            }
            if excluded.get(i).copied().unwrap_or_default() {
                flags |= flag::EXCLUDED;
            }
            let id = self.push_node(folder.0, list.name(e), e, flags)?;
            sum.add(&self.own_totals(NodeId(id)));
        }
        let end = self.parent.len() as u32;
        if let Some(f) = self.folder_mut(folder) {
            f.first = first;
            f.count = end - first;
        }
        if let Some(e) = error {
            self.set_flag(folder, flag::UNREAD);
            sum.unread += 1;
            self.skipped.push((folder, e));
        }
        self.change_totals(folder, |t| t.add(&sum));
        Ok(first..end)
    }

    /// What this node itself adds to the totals above it, without its contents.
    fn own_totals(&self, n: NodeId) -> Totals {
        let f = self.flags(n);
        let mut t = Totals::default();
        if f & (flag::EXCLUDED | flag::REMOVED | flag::LINK) != 0 {
            return t;
        }
        if f & flag::DIR != 0 {
            t.folders = 1;
        } else {
            t.files = 1;
            if f & flag::COUNTED_ELSEWHERE == 0 {
                t.logical = self.logical[n.index()];
                t.allocated = self.allocated[n.index()];
            }
        }
        t
    }

    /// Applies a change to a folder and everything above it.
    fn change_totals(&mut self, from: NodeId, mut change: impl FnMut(&mut Totals)) {
        let mut at = from.0;
        while at != NONE {
            if let Some(f) = self.folder_mut(NodeId(at)) {
                change(&mut f.totals);
            }
            at = self.parent[at as usize];
        }
    }

    /// Runs `change` on one node and corrects the totals above it.
    fn update_node(&mut self, n: NodeId, change: impl FnOnce(&mut Self)) {
        let before = self.own_totals(n);
        change(self);
        let after = self.own_totals(n);
        if before != after && self.parent[n.index()] != NONE {
            self.change_totals(NodeId(self.parent[n.index()]), |t| {
                t.add(&after);
                t.sub(&before);
            });
        }
    }

    pub(crate) fn set_sizes(&mut self, n: NodeId, logical: u64, allocated: u64) {
        self.update_node(n, |t| {
            t.logical[n.index()] = logical;
            t.allocated[n.index()] = allocated;
        });
    }

    /// Takes over what the folder now says about a file.
    pub(crate) fn update_file(&mut self, n: NodeId, e: &RawEntry) {
        self.set_sizes(n, e.logical, e.allocated);
        let i = n.index();
        (self.attributes[i], self.modified[i], self.file_id[i]) = (e.attributes, e.modified, e.file_id as u64);
        match (e.file_id >> 64) as u64 {
            0 => self.wide_ids.remove(&n.0),
            high => self.wide_ids.insert(n.0, high),
        };
    }

    fn set_flag(&mut self, n: NodeId, f: u16) {
        self.flags[n.index()] |= f;
    }

    /// Finds files with several names. The first name of each group is the one whose path
    /// sorts first. Only reads, because it takes a while on a large disk.
    pub(crate) fn find_links(&self) -> Vec<LinkGroup> {
        // (volume, file ID, node), so equal files end up next to each other.
        let mut ids: Vec<(u32, u128, u32)> = Vec::new();
        let volumes: Vec<Option<u32>> = self
            .roots
            .iter()
            .map(|r| {
                let same = |o: &RootInfo| o.volume.serial == r.volume.serial;
                let first = self.roots.iter().position(same)? as u32;
                r.volume.has_stable_ids().then_some(first)
            })
            .collect();
        // Parents always come before children, so one pass finds every node's root.
        let mut root = vec![NONE; self.len()];
        for i in 1..self.len() {
            let p = self.parent[i] as usize;
            root[i] = if p == 0 { i as u32 - 1 } else { root[p] };
            let id = self.id_of(i);
            let skip = flag::DIR | flag::LINK | flag::EXCLUDED | flag::REMOVED;
            if id == 0 || self.flags[i] & skip != 0 {
                continue;
            }
            if let Some(Some(v)) = volumes.get(root[i] as usize) {
                ids.push((*v, id, i as u32));
            }
        }
        drop(root);
        ids.sort_unstable();
        let mut groups = Vec::new();
        for g in ids.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1).filter(|g| g.len() > 1) {
            let mut names: Vec<NodeId> = g.iter().map(|x| NodeId(x.2)).collect();
            names.sort_by_cached_key(|n| self.path(*n));
            groups.push(LinkGroup { names });
        }
        groups
    }

    /// Counts the space of each group once, at its first name. Replaces earlier groups.
    pub(crate) fn apply_links(&mut self, groups: &[LinkGroup]) {
        for i in 0..self.len() {
            if self.flags[i] & flag::HARD_LINK != 0 {
                self.update_node(NodeId(i as u32), |t| {
                    t.flags[i] &= !(flag::HARD_LINK | flag::COUNTED_ELSEWHERE);
                });
            }
        }
        for g in groups {
            for (i, n) in g.names.iter().enumerate() {
                let extra = if i > 0 { flag::COUNTED_ELSEWHERE } else { 0 };
                self.update_node(*n, |t| t.set_flag(*n, flag::HARD_LINK | extra));
            }
        }
    }

    /// Stops counting an item and forgets everything inside it. Its space is then part of
    /// what the scan cannot account for.
    pub fn exclude(&mut self, n: NodeId) {
        self.take_out(&[n], flag::EXCLUDED);
    }

    /// Takes items out of the tree after they were removed from the disk.
    pub fn remove(&mut self, nodes: &[NodeId]) {
        self.take_out(nodes, flag::REMOVED);
    }

    fn take_out(&mut self, nodes: &[NodeId], mark: u16) {
        let mut linked = false;
        for &n in nodes {
            let gone = n.index() >= self.len() || self.has(n, flag::REMOVED);
            if gone || self.parent(n).is_none_or(|p| p == NodeId::TOP) {
                continue;
            }
            let inside = self.totals(n);
            linked |= self.has(n, flag::HARD_LINK);
            for c in self.descendants(n).collect::<Vec<_>>() {
                linked |= self.has(c, flag::HARD_LINK);
                self.set_flag(c, flag::REMOVED);
            }
            self.change_totals(n, |t| t.sub(&inside));
            if let Some(f) = self.folder_mut(n) {
                f.count = 0;
            }
            self.update_node(n, |t| t.set_flag(n, mark));
        }
        let mut skipped = std::mem::take(&mut self.skipped);
        skipped.retain(|(s, _)| !self.has(*s, flag::REMOVED | flag::EXCLUDED));
        self.skipped = skipped;
        if linked {
            // Another name of a hard link may have to carry its size now.
            let groups = self.find_links();
            self.apply_links(&groups);
        }
    }

    /// Threads finish in a different order every time; reports should not.
    pub(crate) fn sort_skipped(&mut self) {
        let mut list = std::mem::take(&mut self.skipped);
        list.sort_by_cached_key(|(n, _)| self.path(*n));
        self.skipped = list;
    }

    /// Replaces the contents of `folder` with those of the first root in `new`.
    pub(crate) fn replace_folder(&mut self, folder: NodeId, new: &Self) -> Result<(), TooLarge> {
        // It was removed while it was being read.
        if self.has(folder, flag::REMOVED) {
            return Ok(());
        }
        let old: Vec<NodeId> = self.descendants(folder).collect();
        for n in &old {
            self.set_flag(*n, flag::REMOVED);
        }
        let unread = self.has(folder, flag::UNREAD);
        let before = self.totals(folder);
        if unread {
            self.flags[folder.index()] &= !flag::UNREAD;
        }
        self.skipped.retain(|(n, _)| *n != folder && self.flags[n.index()] & flag::REMOVED == 0);
        let Some(source) = new.children(NodeId::TOP).next() else { return Ok(()) };

        // Copy level by level, so children stay consecutive.
        let mut queue = std::collections::VecDeque::from([(source, folder)]);
        let mut map = HashMap::from([(source, folder)]);
        while let Some((from, to)) = queue.pop_front() {
            let first = self.parent.len() as u32;
            for c in new.children(from) {
                let i = c.index();
                let e = RawEntry {
                    name: 0..0,
                    attributes: new.attributes[i],
                    reparse_tag: 0,
                    logical: new.logical[i],
                    allocated: new.allocated[i],
                    modified: new.modified[i],
                    file_id: new.id_of(i),
                    touched: 0,
                };
                let flags = new.flags[i] & !(flag::HARD_LINK | flag::COUNTED_ELSEWHERE);
                let id = NodeId(self.push_node(to.0, new.name_bytes(c), &e, flags)?);
                if flags & flag::DIR != 0 {
                    queue.push_back((c, id));
                    map.insert(c, id);
                }
            }
            let count = self.parent.len() as u32 - first;
            if let Some(f) = self.folder_mut(to) {
                *f = Folder { first, count, totals: Totals::default() };
            }
        }
        if new.has(source, flag::UNREAD) {
            self.set_flag(folder, flag::UNREAD);
        }
        for (n, e) in &new.skipped {
            if let Some(to) = map.get(n) {
                self.skipped.push((*to, e.clone()));
            }
        }
        // Totals from the bottom up; numbers of children are always higher.
        let mut fresh: Vec<NodeId> = self.descendants(folder).filter(|n| self.has(*n, flag::DIR)).collect();
        fresh.sort_unstable();
        fresh.insert(0, folder);
        for n in fresh.into_iter().rev() {
            let mut sum = Totals { unread: u64::from(self.has(n, flag::UNREAD)), ..Default::default() };
            for c in self.children(n) {
                sum.add(&self.own_totals(c));
                sum.add(&self.totals(c));
            }
            if let Some(f) = self.folder_mut(n) {
                f.totals = sum;
            }
        }
        let after = self.totals(folder);
        let up = self.parent[folder.index()];
        if up != NONE {
            self.change_totals(NodeId(up), |t| {
                t.add(&after);
                t.sub(&before);
            });
        }
        Ok(())
    }

    // ---- a tree from a file -------------------------------------------------------------

    /// Adds all children of a folder. Call it for folders in the order of their numbers, and
    /// [`finish_restored`](Self::finish_restored) after the last one.
    pub(crate) fn restore_children<E: From<TooLarge>>(
        &mut self,
        folder: NodeId,
        count: u32,
        mut next: impl FnMut(&mut Vec<u8>) -> Result<(RawEntry, u16), E>,
    ) -> Result<Range<u32>, E> {
        let first = self.parent.len() as u32;
        let mut name = Vec::new();
        for _ in 0..count {
            name.clear();
            let (e, flags) = next(&mut name)?;
            self.push_node(folder.0, &name, &e, flags)?;
        }
        let end = self.parent.len() as u32;
        if let Some(f) = self.folder_mut(folder) {
            (f.first, f.count) = (first, end - first);
        }
        Ok(first..end)
    }

    pub(crate) fn restore_flags(&mut self, n: NodeId, f: u16) {
        self.set_flag(n, f);
    }

    /// Takes over which folders could not be read, and calculates all totals.
    pub(crate) fn finish_restored(&mut self, skipped: Vec<(NodeId, SysError)>) {
        for f in &mut self.folders {
            f.totals = Totals::default();
        }
        // Numbers of children are always higher.
        for i in (1..self.len()).rev() {
            let n = NodeId(i as u32);
            if self.has(n, flag::UNREAD)
                && let Some(f) = self.folder_mut(n)
            {
                f.totals.unread += 1;
            }
            let mut sum = self.own_totals(n);
            sum.add(&self.totals(n));
            if let Some(f) = self.folder_mut(NodeId(self.parent[i])) {
                f.totals.add(&sum);
            }
        }
        self.skipped = skipped;
    }

    // ---- reading --------------------------------------------------------------------

    fn folder_mut(&mut self, n: NodeId) -> Option<&mut Folder> {
        let i = *self.folder.get(n.index())?;
        self.folders.get_mut(i as usize)
    }

    fn folder_ref(&self, n: NodeId) -> Option<&Folder> {
        self.folders.get(*self.folder.get(n.index())? as usize)
    }

    fn id_of(&self, i: usize) -> u128 {
        let high = if self.wide_ids.is_empty() { 0 } else { self.wide_ids.get(&(i as u32)).copied().unwrap_or(0) };
        u128::from(high) << 64 | u128::from(self.file_id[i])
    }

    /// The drive or folder the scan started from that contains `n`.
    pub fn root_of(&self, n: NodeId) -> Option<&RootInfo> {
        self.roots.get(self.root_index(n)?)
    }

    pub(crate) fn root_index(&self, n: NodeId) -> Option<usize> {
        let mut at = n;
        while let Some(p) = self.parent(at).filter(|p| *p != NodeId::TOP) {
            at = p;
        }
        at.index().checked_sub(1)
    }

    /// The ID as the file system gave it.
    pub(crate) fn raw_id(&self, n: NodeId) -> u128 {
        self.id_of(n.index())
    }

    /// 0 if the file system does not provide IDs that stay the same.
    pub fn file_id(&self, n: NodeId) -> u128 {
        let stable = self.root_of(n).is_some_and(|r| r.volume.has_stable_ids());
        if stable { self.id_of(n.index()) } else { 0 }
    }

    /// Logical size of a file, even if another name counts its space.
    pub(crate) fn own_size(&self, n: NodeId) -> u64 {
        self.logical[n.index()]
    }

    pub(crate) fn own_allocated(&self, n: NodeId) -> u64 {
        self.allocated[n.index()]
    }

    /// Number of slots, including the invisible top node and replaced items.
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub fn roots(&self) -> impl Iterator<Item = (NodeId, &RootInfo)> {
        self.roots.iter().enumerate().map(|(i, r)| (NodeId(i as u32 + 1), r))
    }

    pub(crate) fn refresh_volume(&mut self, root: usize, info: RootInfo) {
        if let Some(r) = self.roots.get_mut(root) {
            r.volume = info.volume;
        }
    }

    pub fn parent(&self, n: NodeId) -> Option<NodeId> {
        self.parent.get(n.index()).filter(|p| **p != NONE).map(|p| NodeId(*p))
    }

    /// Children in the order the file system gave them.
    pub fn children(&self, n: NodeId) -> impl Iterator<Item = NodeId> + use<> {
        let (first, count) = self.folder_ref(n).map_or((0, 0), |f| (f.first, f.count));
        (first..first + count).map(NodeId)
    }

    /// Everything below `n`, in no particular order.
    pub fn descendants(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![self.children(n)];
        std::iter::from_fn(move || {
            loop {
                let Some(c) = stack.last_mut()?.next() else {
                    stack.pop();
                    continue;
                };
                if self.has(c, flag::DIR) {
                    stack.push(self.children(c));
                }
                return Some(c);
            }
        })
    }

    /// Starts a walk that can give up the lock on the tree between batches.
    pub fn walk(&self, below: NodeId) -> Walk {
        Walk { stack: vec![below], range: None }
    }

    pub fn flags(&self, n: NodeId) -> u16 {
        self.flags.get(n.index()).copied().unwrap_or(flag::REMOVED)
    }

    /// True if any of the given state bits is set.
    pub fn has(&self, n: NodeId, f: u16) -> bool {
        self.flags(n) & f != 0
    }

    pub fn attributes(&self, n: NodeId) -> u32 {
        self.attributes.get(n.index()).copied().unwrap_or_default()
    }

    /// Modified time in 100-nanosecond intervals since 1601.
    pub fn modified(&self, n: NodeId) -> i64 {
        self.modified.get(n.index()).copied().unwrap_or_default()
    }

    pub fn name_bytes(&self, n: NodeId) -> &[u8] {
        let i = n.index();
        let (Some(at), Some(len)) = (self.name_at.get(i), self.name_len.get(i)) else { return &[] };
        self.names.get(*at as usize..*at as usize + usize::from(*len)).unwrap_or_default()
    }

    pub fn name(&self, n: NodeId) -> String {
        display_name(self.name_bytes(n))
    }

    /// Lower-case extension without the dot, or an empty text.
    pub fn extension_name(&self, n: NodeId) -> &str {
        self.ext.get(n.index()).and_then(|e| self.extensions.get(*e as usize)).map_or("", |e| e)
    }

    pub fn path(&self, n: NodeId) -> WinPath {
        let mut chain = Vec::new();
        let mut at = Some(n);
        while let Some(x) = at.filter(|x| *x != NodeId::TOP) {
            chain.push(x);
            at = self.parent(x);
        }
        let mut p = WinPath::default();
        for x in chain.into_iter().rev() {
            p.push(self.name_bytes(x));
        }
        p
    }

    /// Size of a file as recorded, or everything inside a folder.
    pub fn size(&self, n: NodeId, mode: SizeMode) -> u64 {
        if self.has(n, flag::DIR) {
            return self.totals(n).size(mode);
        }
        let column = match mode {
            SizeMode::Allocated => &self.allocated,
            SizeMode::Logical => &self.logical,
        };
        column.get(n.index()).copied().unwrap_or_default()
    }

    /// Everything inside a folder, without the folder itself. Zero for files.
    pub fn totals(&self, n: NodeId) -> Totals {
        self.folder_ref(n).map(|f| f.totals).unwrap_or_default()
    }

    /// Folders that could not be read completely, with the reason.
    pub fn skipped(&self) -> &[(NodeId, SysError)] {
        &self.skipped
    }
}

/// A paused walk over everything below a folder. It stays valid while a scan adds items.
#[derive(Debug)]
pub struct Walk {
    stack: Vec<NodeId>,
    range: Option<Range<u32>>,
}

impl Walk {
    /// Visits about `limit` more items. Returns false once everything was visited.
    pub fn next_batch(&mut self, t: &Tree, limit: usize, mut visit: impl FnMut(NodeId)) -> bool {
        for _ in 0..limit {
            loop {
                if let Some(i) = self.range.as_mut().and_then(Iterator::next) {
                    let n = NodeId(i);
                    if t.has(n, flag::DIR) {
                        self.stack.push(n);
                    }
                    visit(n);
                    break;
                }
                let Some(folder) = self.stack.pop() else { return false };
                self.range = t.folder_ref(folder).map(|f| f.first..f.first + f.count);
            }
        }
        true
    }
}

fn extension_of(name: &[u8]) -> String {
    match name.iter().rposition(|b| *b == b'.') {
        // A leading dot, as in `.gitignore`, does not start an extension. Very long ones are
        // not extensions but names with a dot in them.
        Some(i) if i > 0 && (1..=16).contains(&(name.len() - i - 1)) => display_name(&name[i + 1..]).to_lowercase(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::extension_of;

    #[test]
    fn extensions() {
        for (name, ext) in [
            ("a.TXT", "txt"),
            ("a.tar.gz", "gz"),
            (".gitignore", ""),
            ("a.", ""),
            ("a", ""),
            ("setup.this-is-not-an-extension", ""),
        ] {
            assert_eq!(extension_of(name.as_bytes()), ext, "{name}");
        }
    }
}
