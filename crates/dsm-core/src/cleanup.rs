//! Removing files, step by step.
//!
//! [`CleanupList`] collects items, [`review`] checks them on the disk, [`ReviewedPlan::approve`]
//! needs the figures the user saw, and [`run`] checks every item once more right before it is
//! removed. Each step has its own type that only this module can create, so code that skips a
//! step does not compile.

use crate::duplicates::Duplicates;
use crate::log::{ActionLog, Event, Kind};
use crate::path::WinPath;
use crate::platform::*;
use crate::protect::Places;
use crate::scan::CancelToken;
use crate::tree::{NodeId, SizeMode, Tree, flag};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub mod backup;
mod kept;
pub mod known;

/// Proof that all checks were done. Removing calls ask for it; only this module can make one.
#[derive(Debug)]
pub struct Permit(());

/// Why an item cannot be removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Belongs to Windows, to installed programs or to the structure of a user profile.
    Protected,
    /// A junction or symbolic link. It uses no space.
    Link,
    /// Online only, or contains such files. Removing it would remove the online copy.
    CloudOnly,
    /// The scan did not see everything inside the folder.
    NotFullyScanned,
    /// Not the same as when it was scanned.
    Changed,
    Missing,
    /// Windows would delete it permanently instead of moving it to the Recycle Bin.
    CannotRecycle,
    /// No other copy of the duplicate would stay, or it cannot be confirmed any more.
    LastCopy,
    /// The list contains every copy of a file or folder from the duplicate search.
    AllCopies,
    /// In a folder in which the user wants to keep all copies.
    Shielded,
    /// The program that owns these files is running.
    Running,
    /// Has data streams that a copy does not include.
    ExtraData,
    /// A link inside a folder. Backups do not include links.
    LinkNotCopied,
    /// Read back from the drive, the copy was not the same as the original.
    BadCopy,
    /// The copy in the backup is gone or was changed.
    CopyMissing,
    /// Windows reported success, but the item is still in its place, or nobody can tell.
    NotGone,
    /// The action log could not be written, so nothing was touched.
    Log(String),
    System(SysError),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Protected => "protected system or program location",
            Self::Link => "a link, which uses no space",
            Self::CloudOnly => "online-only files, which would also disappear from the cloud",
            Self::NotFullyScanned => "contains items the scan could not read or that are excluded",
            Self::Changed => "changed since the scan",
            Self::Missing => "no longer there",
            Self::CannotRecycle => "Windows cannot move it to the Recycle Bin",
            Self::LastCopy => "no other copy would stay, or it changed since the duplicate search",
            Self::AllCopies => "every copy of a duplicate file would go; clear the duplicate search to allow this",
            Self::Shielded => "in a folder whose copies you protected",
            Self::Running => "the program is running; close it first",
            Self::ExtraData => "has additional data streams that a backup does not include",
            Self::LinkNotCopied => "a link, which a backup does not include",
            Self::BadCopy => "the copy was not the same when it was read back from the drive",
            Self::CopyMissing => "its copy in the backup is missing or was changed",
            Self::NotGone => "Windows reported it as removed, but it is not gone; a program may still use it",
            Self::Log(e) => return write!(f, "the action log could not be written: {e}"),
            // 32: open in another program. 33: a part is locked.
            Self::System(e) if matches!(e.code, 32 | 33) => "in use by another program",
            Self::System(e) if e.code == 5 => "Windows denied access",
            Self::System(e) => return e.fmt(f),
        })
    }
}

impl From<SysError> for Problem {
    fn from(e: SysError) -> Self {
        if matches!(e.code, 2 | 3) { Self::Missing } else { Self::System(e) }
    }
}

fn system(e: SysError) -> Problem {
    e.into()
}

// ---- the list -----------------------------------------------------------------------------

/// Items the user collected. Never contains an item together with a folder that holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupList {
    nodes: Vec<NodeId>,
    set: HashSet<NodeId>,
    /// Items that were in a duplicate group when they were added. They can go only while
    /// another copy stays, even if the group is not known any more.
    copies: HashSet<NodeId>,
}

impl CleanupList {
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }

    /// The item itself, or the folder in the list that contains it.
    pub fn covering(&self, t: &Tree, n: NodeId) -> Option<NodeId> {
        let mut at = Some(n);
        while let Some(x) = at {
            if self.set.contains(&x) {
                return Some(x);
            }
            at = t.parent(x);
        }
        None
    }

    pub fn contains(&self, n: NodeId) -> bool {
        self.set.contains(&n)
    }

    /// Adds an item. Items inside it leave the list, because it includes them. A copy from
    /// `found` is refused if no other copy would stay.
    pub fn add(&mut self, t: &Tree, places: &Places, found: &Duplicates, n: NodeId) -> Result<(), Problem> {
        if let Some(p) = first_look(t, places, n) {
            return Err(p);
        }
        if self.covering(t, n).is_none() {
            if let Some(g) = found.group_of(n) {
                if found.is_shielded(&t.path(n)) {
                    return Err(Problem::Shielded);
                }
                if !g.copies().iter().any(|c| c.node != n && self.covering(t, c.node).is_none()) {
                    return Err(Problem::LastCopy);
                }
                self.copies.insert(n);
            }
            let within = |x: NodeId| {
                let mut at = t.parent(x);
                while let Some(p) = at {
                    if p == n {
                        return true;
                    }
                    at = t.parent(p);
                }
                false
            };
            if t.has(n, flag::DIR) {
                self.retain(|x| !within(x));
            }
            self.nodes.push(n);
            self.set.insert(n);
        }
        Ok(())
    }

    fn retain(&mut self, stays: impl Fn(NodeId) -> bool) {
        self.nodes.retain(|x| stays(*x));
        self.set.retain(|x| stays(*x));
        self.copies.retain(|x| stays(*x));
    }

    pub fn take_off(&mut self, n: NodeId) {
        self.retain(|x| x != n);
    }

    pub fn take_off_all(&mut self, gone: &HashSet<NodeId>) {
        self.retain(|x| !gone.contains(&x));
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drops items that a rescan replaced. Returns how many.
    pub fn drop_outdated(&mut self, t: &Tree) -> usize {
        let before = self.nodes.len();
        self.retain(|n| !t.has(n, flag::REMOVED | flag::EXCLUDED));
        before - self.nodes.len()
    }
}

/// Checks that need no disk access.
fn first_look(t: &Tree, places: &Places, n: NodeId) -> Option<Problem> {
    if n == NodeId::TOP || t.parent(n) == Some(NodeId::TOP) || places.protects(&t.path(n)) {
        Some(Problem::Protected)
    } else if t.has(n, flag::REMOVED) {
        Some(Problem::Missing)
    } else if t.has(n, flag::LINK) {
        Some(Problem::Link)
    } else if t.has(n, flag::CLOUD_ONLY) {
        Some(Problem::CloudOnly)
    } else if t.has(n, flag::EXCLUDED | flag::UNREAD) || t.totals(n).unread > 0 {
        Some(Problem::NotFullyScanned)
    } else {
        None
    }
}

// ---- the plan -----------------------------------------------------------------------------

/// What the scan knew about an item.
#[derive(Clone, Debug)]
struct Expected {
    is_dir: bool,
    is_link: bool,
    /// The size in a folder entry can be old for a file with several names.
    size: Option<u64>,
    modified: i64,
    file_id: u128,
}

impl Expected {
    fn of(t: &Tree, n: NodeId) -> Self {
        Self {
            is_dir: t.has(n, flag::DIR),
            is_link: t.has(n, flag::LINK),
            size: (!t.has(n, flag::HARD_LINK)).then(|| t.own_size(n)),
            modified: t.modified(n),
            file_id: t.file_id(n),
        }
    }

    fn matches(&self, is_dir: bool, is_link: bool, size: u64, modified: i64, file_id: u128) -> bool {
        self.is_dir == is_dir
            && self.is_link == is_link
            && (self.file_id == 0 || file_id == 0 || self.file_id == file_id)
            // A folder's own time changes with its contents, which are compared one by one.
            && (is_dir || is_link || (self.modified == modified && self.size.is_none_or(|s| s == size)))
    }

    fn fits(&self, f: &ItemFacts) -> bool {
        let e = RawEntry { attributes: f.attributes, reparse_tag: f.reparse_tag, ..Default::default() };
        self.matches(e.is_dir(), e.is_link(), f.logical, f.modified, f.file_id)
    }
}

/// A file that has, or may have, other names.
#[derive(Clone, Debug)]
struct Linked {
    path: WinPath,
    file_id: u128,
    allocated: u64,
    /// The part of `allocated` that is in the size of the plan item.
    counted: u64,
}

/// Something inside a folder of the plan.
#[derive(Clone, Debug)]
struct Inside {
    path: WinPath,
    expected: Expected,
    /// Length of the contents, also where `expected` does not rely on it.
    size: u64,
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub node: NodeId,
    pub path: WinPath,
    pub is_dir: bool,
    /// Files, not counting folders.
    pub files: u64,
    pub allocated: u64,
    pub logical: u64,
    /// Space that is free again once the item is really gone. Smaller than `allocated` if
    /// a file has other names that stay.
    pub freed: u64,
    /// The item belongs to a cloud folder, so removing it also removes the online copy.
    pub synced: bool,
    /// Files that Windows stores encrypted for this user. Copies would not be encrypted.
    pub encrypted: u64,
    pub problem: Option<Problem>,
    expected: Expected,
    /// Folders come before their contents.
    inside: Vec<Inside>,
    volume: String,
    linked: Vec<Linked>,
    /// Set for a duplicate.
    kept: Option<kept::Kept>,
}

impl PlanItem {
    /// For a duplicate, the copy that stays.
    pub fn keeper(&self) -> Option<&WinPath> {
        self.kept.as_ref()?.first()
    }

    /// Paths of everything inside a folder.
    pub fn contents(&self) -> impl ExactSizeIterator<Item = &WinPath> {
        self.inside.iter().map(|i| &i.path)
    }
}

/// A plan that has not been compared with the disk yet.
#[derive(Clone, Debug)]
pub struct DraftPlan {
    items: Vec<PlanItem>,
}

impl DraftPlan {
    pub fn new(t: &Tree, places: &Places, list: &CleanupList, found: &Duplicates) -> Self {
        let mut items: Vec<PlanItem> = list.nodes.iter().map(|&n| Self::item(t, places, n)).collect();
        for i in &mut items {
            if list.copies.contains(&i.node) || found.group_of(i.node).is_some() {
                let kept = kept::Kept::of(t, list, found, i.node);
                if found.is_shielded(&i.path) {
                    i.problem.get_or_insert(Problem::Shielded);
                } else if kept.is_none() {
                    i.problem.get_or_insert(Problem::LastCopy);
                }
                i.kept = kept;
            }
        }
        kept::leave_one_of_each(t, list, found, &mut items);
        Self { items }
    }

    /// A plan for items that no scan covers, such as those of an interrupted backup. Items
    /// that are gone are left out. `None` if cancelled.
    pub fn from_disk(paths: &[WinPath], tools: &Tools<'_>, cancel: &CancelToken) -> Option<Self> {
        let mut items = Vec::new();
        for p in paths {
            if let Ok(held) = tools.remover.hold(p, Purpose::Look) {
                items.push(Self::read(p, held.facts(), tools, cancel));
            }
            if cancel.is_cancelled() {
                return None;
            }
        }
        Some(Self { items })
    }

    fn read(path: &WinPath, facts: &ItemFacts, tools: &Tools<'_>, cancel: &CancelToken) -> PlanItem {
        let raw = |attributes, reparse_tag| RawEntry { attributes, reparse_tag, ..Default::default() };
        let top = raw(facts.attributes, facts.reparse_tag);
        let mut item = PlanItem {
            node: NodeId::TOP,
            path: path.clone(),
            is_dir: top.is_dir(),
            files: 0,
            allocated: 0,
            logical: 0,
            freed: 0,
            synced: false,
            encrypted: 0,
            problem: None,
            expected: Expected {
                is_dir: top.is_dir(),
                is_link: top.is_link(),
                size: Some(facts.logical),
                modified: facts.modified,
                file_id: facts.file_id,
            },
            inside: Vec::new(),
            volume: String::from_utf8_lossy(path.as_bytes().get(..3).unwrap_or_default()).into_owned(),
            linked: Vec::new(),
            kept: None,
        };
        let count = |item: &mut PlanItem, e: &RawEntry, p: &WinPath| {
            if e.is_cloud_only() {
                item.problem.get_or_insert(Problem::CloudOnly);
            }
            item.synced |= !e.is_link() && e.attributes & ATTR_REPARSE != 0;
            if !e.is_dir() && !e.is_link() {
                item.files += 1;
                item.encrypted += u64::from(e.attributes & ATTR_ENCRYPTED != 0);
                item.logical += e.logical;
                item.allocated += e.allocated;
                let (file_id, allocated) = (e.file_id, e.allocated);
                item.linked.push(Linked { path: p.clone(), file_id, allocated, counted: allocated });
            }
        };
        let allocated = tools.platform.probe(path).map_or(0, |f| f.allocated);
        count(&mut item, &RawEntry { logical: facts.logical, allocated, file_id: facts.file_id, ..top.clone() }, path);
        if tools.places.protects(&facts.real_path) || tools.places.protects(path) {
            item.problem = Some(Problem::Protected);
        } else if top.is_link() {
            item.problem = Some(Problem::Link);
        }
        let mut folders = if top.is_dir() && item.problem.is_none() { vec![path.clone()] } else { Vec::new() };
        while let Some(folder) = folders.pop() {
            let mut list = Listing::default();
            if tools.platform.read_dir(&folder, &|| cancel.is_cancelled(), &mut list).is_err() {
                item.problem.get_or_insert(Problem::NotFullyScanned);
            }
            for e in &list.entries {
                let p = folder.join(list.name(e));
                count(&mut item, e, &p);
                if e.is_dir() && !e.is_link() && !e.is_cloud_only() {
                    folders.push(p.clone());
                }
                let expected = Expected {
                    is_dir: e.is_dir(),
                    is_link: e.is_link(),
                    size: Some(e.logical),
                    modified: e.modified,
                    file_id: e.file_id,
                };
                item.inside.push(Inside { path: p, expected, size: e.logical });
            }
        }
        item.freed = item.allocated;
        item
    }

    fn item(t: &Tree, places: &Places, n: NodeId) -> PlanItem {
        let mut problem = first_look(t, places, n);
        let mut inside = Vec::new();
        let mut linked = Vec::new();
        let mut synced = false;
        let (mut files, mut encrypted) = (0, 0);
        let whole_volume = t.root_of(n).is_some_and(|r| r.is_volume_root);
        let mut look = |x: NodeId, path: &WinPath| {
            let f = t.flags(x);
            if f & flag::CLOUD_ONLY != 0 {
                problem.get_or_insert(Problem::CloudOnly);
            } else if f & (flag::EXCLUDED | flag::UNREAD) != 0 {
                problem.get_or_insert(Problem::NotFullyScanned);
            }
            // The scan reports ordinary links as links. What is left with this attribute is
            // a file or folder managed by a cloud service.
            synced |= f & flag::LINK == 0 && t.attributes(x) & ATTR_REPARSE != 0;
            if f & (flag::DIR | flag::LINK) == 0 {
                files += 1;
                encrypted += u64::from(t.attributes(x) & ATTR_ENCRYPTED != 0);
                // A scan of a single folder cannot know whether a file has names elsewhere.
                if f & flag::HARD_LINK != 0 || !whole_volume {
                    let allocated = t.own_allocated(x);
                    // An item always shows its own size. Only folder totals leave out further names.
                    let counted = if x == n || f & flag::COUNTED_ELSEWHERE == 0 { allocated } else { 0 };
                    linked.push(Linked { path: path.clone(), file_id: t.file_id(x), allocated, counted });
                }
            }
        };
        let path = t.path(n);
        look(n, &path);
        // Parents come before children, so each path is one step longer than a known one.
        let mut paths: HashMap<NodeId, WinPath> = HashMap::from([(n, path.clone())]);
        for x in t.descendants(n) {
            let Some(p) = t.parent(x).and_then(|p| paths.get(&p)).map(|p| p.join(t.name_bytes(x))) else { continue };
            look(x, &p);
            if t.has(x, flag::DIR) {
                paths.insert(x, p.clone());
            }
            inside.push(Inside { path: p, expected: Expected::of(t, x), size: t.own_size(x) });
        }
        let allocated = t.size(n, SizeMode::Allocated);
        PlanItem {
            node: n,
            is_dir: t.has(n, flag::DIR),
            files,
            allocated,
            logical: t.size(n, SizeMode::Logical),
            freed: allocated,
            synced,
            encrypted,
            problem,
            expected: Expected::of(t, n),
            inside,
            volume: t.root_of(n).map(|r| r.volume.root.clone()).unwrap_or_default(),
            linked,
            kept: None,
            path,
        }
    }
}

/// Figures shown to the user. An approval must repeat them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Figures {
    pub items: usize,
    pub files: u64,
    pub allocated: u64,
    /// Space that is free again once everything is really gone.
    pub freed: u64,
}

/// Every item was compared with the disk.
#[derive(Clone, Debug)]
pub struct ReviewedPlan {
    items: Vec<PlanItem>,
}

/// Compares the plan with the disk. `None` if cancelled.
pub fn review(mut draft: DraftPlan, tools: &Tools<'_>, cancel: &CancelToken) -> Option<ReviewedPlan> {
    let Tools { platform, remover, contents, places } = *tools;
    // How many names of each file the plan removes, and how many the file has.
    let mut names: HashMap<u128, (u32, u32)> = HashMap::new();
    let links = |l: &Linked| platform.probe(&l.path).map_or(u32::MAX, |f| f.links);
    for i in &mut draft.items {
        if i.problem.is_none() {
            i.problem = check(i, remover, Purpose::Look, places).err();
        }
        if i.problem.is_none() && i.is_dir {
            i.problem = compare_folder(i, platform, cancel).err();
        }
        if i.problem.is_none()
            && let Some(k) = &mut i.kept
            && !k.look(contents)
        {
            i.problem = Some(Problem::LastCopy);
        }
        if i.problem.is_some() {
            continue;
        }
        for l in &i.linked {
            if cancel.is_cancelled() {
                return None;
            }
            let all = links(l);
            if l.file_id != 0 {
                names.entry(l.file_id).or_insert((0, all)).0 += 1;
            } else if all > 1 {
                // Other names cannot be found without an ID, so assume that they stay.
                i.freed -= l.counted.min(i.freed);
            }
        }
    }
    if cancel.is_cancelled() {
        return None;
    }
    // A file with several names frees space only if all of them go. Count it once.
    let mut done = HashSet::new();
    for i in draft.items.iter_mut().filter(|i| i.problem.is_none()) {
        for l in i.linked.iter().filter(|l| l.file_id != 0) {
            i.freed -= l.counted.min(i.freed);
            let (planned, all) = names.get(&l.file_id).copied().unwrap_or((0, u32::MAX));
            if planned >= all && done.insert(l.file_id) {
                i.freed += l.allocated;
            }
        }
    }
    Some(ReviewedPlan { items: draft.items })
}

impl ReviewedPlan {
    pub fn items(&self) -> &[PlanItem] {
        &self.items
    }

    /// Sums of all items without a problem.
    pub fn figures(&self) -> Figures {
        let mut f = Figures::default();
        for i in self.items.iter().filter(|i| i.problem.is_none()) {
            f.items += 1;
            f.files += i.files;
            f.allocated += i.allocated;
            f.freed += i.freed;
        }
        f
    }

    /// `seen` are the figures the user agreed to. Items with a problem are left out.
    pub fn approve(self, method: Method, seen: Figures) -> Option<ApprovedPlan> {
        if seen != self.figures() || seen.items == 0 {
            return None;
        }
        Some(ApprovedPlan { items: self.items.into_iter().filter(|i| i.problem.is_none()).collect(), method })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Recycle,
    Delete,
}

/// The user agreed to remove these items this way.
#[derive(Debug)]
pub struct ApprovedPlan {
    items: Vec<PlanItem>,
    method: Method,
}

impl ApprovedPlan {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn method(&self) -> Method {
        self.method
    }
}

// ---- checks -------------------------------------------------------------------------------

/// Opens the item and compares it with the scan. The item stays open as long as the result.
fn check<'r>(
    i: &PlanItem,
    remover: &'r dyn Remover,
    purpose: Purpose,
    places: &Places,
) -> Result<Box<dyn HeldItem + 'r>, Problem> {
    let held = remover.hold(&i.path, purpose).map_err(system)?;
    if places.protects(&held.facts().real_path) {
        return Err(Problem::Protected);
    }
    if !i.expected.fits(held.facts()) {
        return Err(Problem::Changed);
    }
    Ok(held)
}

/// Reads a folder again and fails if anything inside is new, missing or different.
fn compare_folder(i: &PlanItem, reader: &dyn DirectoryReader, cancel: &CancelToken) -> Result<(), Problem> {
    let mut known: HashMap<&WinPath, &Expected> = i.inside.iter().map(|x| (&x.path, &x.expected)).collect();
    let mut list = Listing::default();
    let folders = i.inside.iter().filter(|x| x.expected.is_dir && !x.expected.is_link).map(|x| &x.path);
    for folder in std::iter::once(&i.path).chain(folders) {
        list.names.clear();
        list.entries.clear();
        reader.read_dir(folder, &|| cancel.is_cancelled(), &mut list).map_err(system)?;
        if cancel.is_cancelled() {
            return Err(Problem::Changed);
        }
        for e in &list.entries {
            let Some(x) = known.remove(&folder.join(list.name(e))) else { return Err(Problem::Changed) };
            if !x.matches(e.is_dir(), e.is_link(), e.logical, e.modified, e.file_id) {
                return Err(Problem::Changed);
            }
        }
    }
    if known.is_empty() { Ok(()) } else { Err(Problem::Changed) }
}

// ---- carrying it out ----------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct CleanupProgress {
    pub items: AtomicU64,
    pub bytes: AtomicU64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    /// Some contents are gone; these could not be removed.
    Partly(Vec<(WinPath, Problem)>),
    /// Nothing was touched.
    Skipped(Problem),
}

#[derive(Clone, Debug)]
pub struct ItemResult {
    pub node: NodeId,
    pub path: WinPath,
    pub allocated: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Debug)]
pub struct CleanupReport {
    pub method: Method,
    pub results: Vec<ItemResult>,
    /// Items that were not started because the user stopped or the log failed.
    pub not_started: usize,
    /// Change in free space that the drives report. Other programs influence it too.
    pub free_change: i64,
}

/// What a cleanup needs from outside.
pub struct Tools<'a> {
    pub platform: &'a dyn ScanPlatform,
    pub remover: &'a dyn Remover,
    pub contents: &'a dyn ContentReader,
    pub places: &'a Places,
}

/// Removes the approved items one by one. Stops between items if cancelled.
pub fn run(
    plan: ApprovedPlan,
    tools: &Tools<'_>,
    log: &mut ActionLog,
    progress: &CleanupProgress,
    cancel: &CancelToken,
) -> CleanupReport {
    let free = || free_on(&plan.items, tools);
    let before = free();
    let mut results = Vec::new();
    for i in &plan.items {
        if cancel.is_cancelled() {
            break;
        }
        let (outcome, stop) = remove_and_log(i, plan.method, tools, log);
        if outcome == Outcome::Removed {
            progress.bytes.fetch_add(i.allocated, Relaxed);
        }
        progress.items.fetch_add(1, Relaxed);
        results.push(ItemResult { node: i.node, path: i.path.clone(), allocated: i.allocated, outcome });
        if stop {
            break;
        }
    }
    CleanupReport {
        method: plan.method,
        not_started: plan.items.len() - results.len(),
        results,
        free_change: free() - before,
    }
}

/// Free space on all drives that hold the items.
fn free_on(items: &[PlanItem], tools: &Tools<'_>) -> i64 {
    let mut volumes: Vec<&str> = items.iter().map(|i| i.volume.as_str()).collect();
    volumes.sort_unstable();
    volumes.dedup();
    let one = |v: &str| tools.platform.resolve_root(&WinPath::from(v)).map_or(0, |r| r.volume.free as i64);
    volumes.into_iter().map(one).sum()
}

/// Removes one item. The second value is true if the log failed, so nothing else may go.
fn remove_and_log(i: &PlanItem, method: Method, tools: &Tools<'_>, log: &mut ActionLog) -> (Outcome, bool) {
    let kind = match method {
        Method::Recycle => Kind::Recycle,
        Method::Delete => Kind::Delete,
    };
    let text = i.path.to_string();
    if let Err(e) = log.write(kind, Event::Start, &text, i.allocated, String::new()) {
        return (Outcome::Skipped(Problem::Log(e.to_string())), true);
    }
    let outcome = remove(i, method, tools);
    let (event, message) = match &outcome {
        Outcome::Removed => (Event::Done, String::new()),
        Outcome::Partly(left) => (Event::Partly, describe(left)),
        Outcome::Skipped(p) => (Event::Skipped, p.to_string()),
    };
    // Without a log, going on would leave no trace of what was removed.
    let stop = log.write(kind, event, &text, i.allocated, message).is_err();
    (outcome, stop)
}

fn describe(left: &[(WinPath, Problem)]) -> String {
    let first: Vec<String> = left.iter().take(20).map(|(p, e)| format!("{p}: {e}")).collect();
    format!("{} items stayed. {}", left.len(), first.join("; "))
}

fn remove(i: &PlanItem, method: Method, tools: &Tools<'_>) -> Outcome {
    let purpose = match method {
        Method::Recycle => Purpose::Recycle,
        Method::Delete => Purpose::Delete,
    };
    // The review did the same, but time has passed since.
    let checked = || {
        if i.is_dir {
            // Not cancellable, so a cancel can never look like a change.
            compare_folder(i, tools.platform, &CancelToken::default())?;
        }
        check(i, tools.remover, purpose, tools.places)
    };
    let held = match checked() {
        Ok(h) => h,
        Err(p) => return Outcome::Skipped(p),
    };
    // Nobody can change or delete the copy that stays until this one is gone.
    let _guard = match &i.kept {
        None => None,
        Some(k) => match k.guard(tools.contents, &held.facts().real_path) {
            Some(g) => Some(g),
            None => return Outcome::Skipped(Problem::LastCopy),
        },
    };
    let permit = Permit(());
    let outcome = match method {
        Method::Recycle => match held.recycle(&permit) {
            Ok(()) => Outcome::Removed,
            Err(RecycleError::WouldDelete) => Outcome::Skipped(Problem::CannotRecycle),
            Err(RecycleError::System(e)) => Outcome::Skipped(system(e)),
        },
        Method::Delete => delete(i, &*held, tools, &permit),
    };
    // A deleted item can stay visible until the last handle to it is closed.
    drop(held);
    if outcome == Outcome::Removed && !is_gone(i, tools.remover) { Outcome::Skipped(Problem::NotGone) } else { outcome }
}

/// Looks at the disk again. A program may have created something new in the same place.
fn is_gone(i: &PlanItem, remover: &dyn Remover) -> bool {
    match remover.hold(&i.path, Purpose::Look) {
        Ok(h) => !i.expected.fits(h.facts()),
        Err(e) => system(e) == Problem::Missing,
    }
}

fn delete(i: &PlanItem, held: &dyn HeldItem, tools: &Tools<'_>, permit: &Permit) -> Outcome {
    let real = held.facts().real_path.clone();
    let mut left = Vec::new();
    // From the inside out. A folder that still contains something cannot be deleted.
    for x in i.inside.iter().rev() {
        let one = || -> Result<(), Problem> {
            let h = tools.remover.hold(&x.path, Purpose::Delete).map_err(system)?;
            // Still inside the approved folder, even if a folder in between was replaced by a link.
            if !h.facts().real_path.is_within(&real) || !x.expected.fits(h.facts()) {
                return Err(Problem::Changed);
            }
            h.delete(permit).map_err(system)
        };
        if let Err(p) = one() {
            // 145: not empty, which only repeats what is reported for its contents.
            if !(x.expected.is_dir && matches!(&p, Problem::System(e) if e.code == 145)) {
                left.push((x.path.clone(), p));
            }
        }
    }
    match held.delete(permit) {
        Ok(()) => Outcome::Removed,
        Err(e) if i.inside.is_empty() || left.len() == i.inside.len() => Outcome::Skipped(system(e)),
        Err(e) => {
            if left.is_empty() {
                left.push((i.path.clone(), system(e)));
            }
            Outcome::Partly(left)
        }
    }
}

// ---- the Recycle Bin ----------------------------------------------------------------------

/// Empties the Recycle Bin of one drive if it still holds what the user agreed to.
pub fn empty_bin(bin: &dyn RecycleBin, root: &str, seen: BinInfo, log: &mut ActionLog) -> Result<(), Problem> {
    if bin.info(root).map_err(system)? != seen {
        return Err(Problem::Changed);
    }
    let line = |log: &mut ActionLog, event, message| log.write(Kind::EmptyRecycleBin, event, root, seen.size, message);
    line(log, Event::Start, String::new()).map_err(|e| Problem::Log(e.to_string()))?;
    let result = bin.empty(root, &Permit(())).map_err(system);
    let (event, message) = match &result {
        Ok(()) => (Event::Done, String::new()),
        Err(p) => (Event::Failed, p.to_string()),
    };
    line(log, event, message).map_err(|e| Problem::Log(e.to_string()))?;
    result
}
