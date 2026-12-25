//! What changed between two scans.

use crate::finds::find;
use crate::tree::{NodeId, SizeMode, Tree, flag};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// Items with a smaller change are put together once a folder has more than this.
const MOST_INSIDE: usize = 500;
const MOST_FILES: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Changed,
    New,
    Gone,
    /// Stands for several items with small changes.
    Rest(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The full path for a drive or folder the comparison starts from.
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub kind: Kind,
    pub before: u64,
    pub after: u64,
    /// Something in it could be read in only one of the scans, so the change may not be real.
    pub uncertain: bool,
    /// Positions of the changes inside, the largest growth first.
    pub inside: Vec<u32>,
}

impl Change {
    /// Positive if it grew.
    pub fn difference(&self) -> i64 {
        self.after as i64 - self.before as i64
    }
}

#[derive(Clone, Debug, Default)]
pub struct Comparison {
    /// All changed items. Items without any change are not listed.
    pub changes: Vec<Change>,
    /// Where the lists start.
    pub roots: Vec<u32>,
    /// Files with the largest changes, whether they grew or shrank.
    pub files: Vec<Change>,
    /// Drives and folders that only one of the scans contains.
    pub only_once: Vec<String>,
    /// A drive with the same letter is another one.
    pub other_drives: Vec<String>,
}

/// One item in both scans. At least one side exists.
#[derive(Clone, Copy)]
struct Pair {
    old: Option<NodeId>,
    new: Option<NodeId>,
}

struct Both<'a> {
    old: &'a Tree,
    new: &'a Tree,
    mode: SizeMode,
}

/// What an item adds to the folder around it.
fn counted(t: &Tree, n: Option<NodeId>, mode: SizeMode) -> u64 {
    let nothing = flag::LINK | flag::EXCLUDED | flag::REMOVED | flag::COUNTED_ELSEWHERE;
    n.filter(|n| !t.has(*n, nothing)).map_or(0, |n| t.size(n, mode))
}

impl Both<'_> {
    fn sizes(&self, p: Pair) -> (u64, u64) {
        (counted(self.old, p.old, self.mode), counted(self.new, p.new, self.mode))
    }

    fn is_dir(&self, p: Pair) -> bool {
        p.new.map(|n| self.new.has(n, flag::DIR)).or(p.old.map(|n| self.old.has(n, flag::DIR))).unwrap_or(false)
    }

    fn name(&self, p: Pair) -> String {
        p.new.map(|n| self.new.name(n)).or(p.old.map(|n| self.old.name(n))).unwrap_or_default()
    }

    /// True if a folder contains the same as before, as far as its totals tell.
    fn is_same(&self, p: Pair) -> bool {
        matches!(p, Pair { old: Some(a), new: Some(b) } if self.old.totals(a) == self.new.totals(b))
    }

    fn change(&self, p: Pair) -> Change {
        let (before, after) = self.sizes(p);
        let unread = |t: &Tree, n: Option<NodeId>| {
            n.map_or(0, |n| t.totals(n).unread + u64::from(t.has(n, flag::EXCLUDED | flag::UNREAD)))
        };
        let path = p.new.map(|n| self.new.path(n)).or(p.old.map(|n| self.old.path(n))).unwrap_or_default();
        Change {
            name: self.name(p),
            path: path.to_string(),
            is_dir: self.is_dir(p),
            kind: match p {
                Pair { old: None, .. } => Kind::New,
                Pair { new: None, .. } => Kind::Gone,
                _ => Kind::Changed,
            },
            before,
            after,
            uncertain: p.old.is_some() && p.new.is_some() && unread(self.old, p.old) != unread(self.new, p.new),
            inside: Vec::new(),
        }
    }

    /// Everything inside a folder, matched by name.
    fn inside(&self, p: Pair) -> Vec<Pair> {
        fn list(t: &Tree, n: Option<NodeId>) -> Vec<NodeId> {
            let all = n.into_iter().flat_map(|n| t.children(n));
            all.filter(|c| !t.has(*c, flag::REMOVED)).collect()
        }
        let (old, new) = (list(self.old, p.old), list(self.new, p.new));
        let mut before: HashMap<&[u8], NodeId> = old.iter().map(|n| (self.old.name_bytes(*n), *n)).collect();
        // A file and a folder of the same name have nothing in common.
        let alike = |a: NodeId, b: NodeId| self.old.has(a, flag::DIR) == self.new.has(b, flag::DIR);
        let mut out = Vec::with_capacity(new.len());
        let mut fresh = Vec::new();
        for n in new {
            let name = self.new.name_bytes(n);
            match before.get(name).copied().filter(|o| alike(*o, n)) {
                Some(o) => {
                    before.remove(name);
                    out.push(Pair { old: Some(o), new: Some(n) });
                }
                None => fresh.push(n),
            }
        }
        // Only the letter case may have changed.
        let mut lower: HashMap<String, NodeId> = HashMap::new();
        if !fresh.is_empty() {
            lower = before.values().map(|n| (self.old.name(*n).to_lowercase(), *n)).collect();
        }
        for n in fresh {
            let name = self.new.name(n).to_lowercase();
            let o = lower.get(&name).copied().filter(|o| alike(*o, n));
            if let Some(o) = o {
                lower.remove(&name);
                before.remove(self.old.name_bytes(o));
            }
            out.push(Pair { old: o, new: Some(n) });
        }
        out.extend(before.into_values().map(|n| Pair { old: Some(n), new: None }));
        out
    }

    /// Starting points that both scans contain. One scan may cover only a part of the other.
    fn starts(&self, c: &mut Comparison) -> Vec<Pair> {
        let mut out: Vec<Pair> = Vec::new();
        let serial = |t: &Tree, n| t.root_of(n).map(|r| r.volume.serial);
        for (n, r) in self.new.roots() {
            match find(self.old, &r.path) {
                Some(o) => out.push(Pair { old: Some(o), new: Some(n) }),
                None if !self.old.roots().any(|(_, o)| o.path.is_within(&r.path)) => {
                    c.only_once.push(r.path.to_string())
                }
                None => {}
            }
        }
        for (o, r) in self.old.roots() {
            if out.iter().any(|p| p.old == Some(o)) {
                continue;
            }
            match find(self.new, &r.path) {
                Some(n) => out.push(Pair { old: Some(o), new: Some(n) }),
                None if !self.new.roots().any(|(_, n)| n.path.is_within(&r.path)) => {
                    c.only_once.push(r.path.to_string())
                }
                None => {}
            }
        }
        for p in &out {
            if let Pair { old: Some(o), new: Some(n) } = *p
                && serial(self.old, o) != serial(self.new, n)
            {
                c.other_drives.push(self.new.path(n).to_string());
            }
        }
        out
    }
}

/// Compares two scans. `None` if they have no drive or folder in common.
pub fn compare(old: &Tree, new: &Tree, mode: SizeMode) -> Option<Comparison> {
    let b = Both { old, new, mode };
    let mut c = Comparison::default();
    let starts = b.starts(&mut c);
    if starts.is_empty() {
        return None;
    }
    // Largest change first; the oldest number wins between equals, so the result is always the same.
    let mut files = BinaryHeap::new();
    let mut stack = Vec::new();
    for p in starts {
        let mut change = b.change(p);
        change.name.clone_from(&change.path);
        c.roots.push(c.changes.len() as u32);
        stack.push((p, Some(c.changes.len())));
        c.changes.push(change);
    }
    let weight = |s: (u64, u64)| s.0.abs_diff(s.1);
    while let Some((folder, at)) = stack.pop() {
        if b.is_same(folder) {
            continue;
        }
        let mut changed = Vec::new();
        for p in b.inside(folder) {
            let sizes = b.sizes(p);
            let is_dir = b.is_dir(p);
            if !is_dir && weight(sizes) > 0 {
                let order = (p.new.map_or(u32::MAX, |n| n.0), p.old.map_or(u32::MAX, |n| n.0));
                files.push(Reverse((weight(sizes), Reverse(order))));
                if files.len() > MOST_FILES {
                    files.pop();
                }
            }
            if weight(sizes) > 0 && at.is_some() {
                changed.push((p, sizes));
            } else if is_dir {
                // The sizes are the same, but large files may have come and gone inside.
                stack.push((p, None));
            }
        }
        let Some(at) = at else { continue };
        changed.sort_by_cached_key(|(p, s)| (Reverse(weight(*s)), b.name(*p)));
        let rest = changed.split_off(changed.len().min(MOST_INSIDE));
        let mut inside = Vec::new();
        for (p, _) in changed {
            let i = c.changes.len();
            c.changes.push(b.change(p));
            inside.push(i as u32);
            if b.is_dir(p) {
                stack.push((p, Some(i)));
            }
        }
        if !rest.is_empty() {
            let (before, after) = rest.iter().fold((0, 0), |a, (_, s)| (a.0 + s.0, a.1 + s.1));
            inside.push(c.changes.len() as u32);
            c.changes.push(Change {
                name: String::new(),
                path: c.changes[at].path.clone(),
                is_dir: false,
                kind: Kind::Rest(rest.len() as u64),
                before,
                after,
                uncertain: false,
                inside: Vec::new(),
            });
            stack.extend(rest.iter().filter(|(p, _)| b.is_dir(*p)).map(|(p, _)| (*p, None)));
        }
        inside.sort_by_key(|i| Reverse(c.changes[*i as usize].difference()));
        c.changes[at].inside = inside;
    }
    let pair = |n: u32| (n != u32::MAX).then_some(NodeId(n));
    c.files = files
        .into_sorted_vec()
        .into_iter()
        .map(|Reverse((_, Reverse((new, old))))| b.change(Pair { old: pair(old), new: pair(new) }))
        .collect();
    Some(c)
}
