//! The copy that stays when a duplicate is removed.

use super::{CleanupList, Expected, PlanItem, Problem};
use crate::duplicates::{ContentHash, Duplicates, hash_all};
use crate::path::WinPath;
use crate::platform::*;
use crate::tree::{NodeId, Tree, flag};
use std::collections::HashMap;

#[derive(Clone, Debug)]
struct KeptFile {
    path: WinPath,
    expected: Expected,
    /// `None` for an empty file.
    hash: Option<ContentHash>,
}

/// One complete copy: a file, or all files of a folder.
#[derive(Clone, Debug)]
struct Copy {
    root: WinPath,
    files: Vec<KeptFile>,
}

/// Copies that can stay for one item. One of them is enough.
#[derive(Clone, Debug)]
pub(super) struct Kept {
    copies: Vec<Copy>,
    /// The files of the item itself, to compare them once more if times and sizes are the
    /// only things the file system offers.
    own: Vec<KeptFile>,
}

impl Kept {
    /// `None` if no copy outside the list stays, or if the contents are not known any more.
    pub fn of(t: &Tree, list: &CleanupList, found: &Duplicates, n: NodeId) -> Option<Self> {
        let own = files_of(t, found, n)?;
        let stays = |c: NodeId| {
            c != n && !t.has(c, flag::REMOVED | flag::EXCLUDED) && list.covering(t, c).is_none() && {
                !t.has(c, flag::DIR) || t.descendants(c).all(|x| !list.contains(x))
            }
        };
        let mut copies = Vec::new();
        for c in found.group_of(n)?.copies().iter().filter(|c| stays(c.node)) {
            let Some(files) = files_of(t, found, c.node) else { continue };
            // Every file must have its counterpart there, whatever the search said earlier.
            let there: HashMap<&[u8], Option<ContentHash>> = files.iter().map(|(r, f)| (&r[..], f.hash)).collect();
            if own.iter().all(|(r, f)| there.get(&r[..]) == Some(&f.hash)) {
                copies.push(Copy { root: c.path.clone(), files: files.into_iter().map(|f| f.1).collect() });
            }
        }
        (!copies.is_empty()).then(|| Self { copies, own: own.into_iter().map(|f| f.1).collect() })
    }

    pub fn first(&self) -> Option<&WinPath> {
        self.copies.first().map(|c| &c.root)
    }

    /// Drops copies that changed since the search. False if none is left.
    pub fn look(&mut self, reader: &dyn ContentReader) -> bool {
        self.copies.retain(|c| {
            let same = |f: &KeptFile| {
                let open = reader.open_content(&f.path, Guard::None).ok();
                open.and_then(|o| o.facts().ok()).is_some_and(|x| f.fits(&x))
            };
            c.files.iter().all(same)
        });
        !self.copies.is_empty()
    }

    /// Opens a copy so that nobody can change or delete it, and confirms its contents.
    pub fn guard<'r>(&self, reader: &'r dyn ContentReader, goes: &WinPath) -> Option<Vec<Box<dyn OpenContent + 'r>>> {
        self.copies.iter().filter(|c| !c.root.is_within(goes)).find_map(|c| {
            let mut open = Vec::with_capacity(c.files.len());
            for f in &c.files {
                open.push(f.open(reader, Guard::Unchanged)?);
            }
            // The item itself is open already, so it does not change after this.
            self.own.iter().all(|f| f.open(reader, Guard::None).is_some()).then_some(open)
        })
    }
}

impl KeptFile {
    fn fits(&self, x: &ContentFacts) -> bool {
        self.expected.matches(false, false, x.logical, x.modified, x.file_id)
    }

    /// Opens the file if it is still the one that was compared. Without a file ID that proves
    /// this, everything is read again.
    fn open<'r>(&self, reader: &'r dyn ContentReader, guard: Guard) -> Option<Box<dyn OpenContent + 'r>> {
        let mut o = reader.open_content(&self.path, guard).ok()?;
        let x = o.facts().ok().filter(|x| self.fits(x))?;
        if (self.expected.file_id == 0 || x.file_id == 0)
            && let Some(hash) = self.hash
            && hash_all(&mut *o, x.logical, |_| true, &mut Vec::new()).ok()? != hash
        {
            return None;
        }
        Some(o)
    }
}

/// Files of one copy with their place inside it. `None` if the contents of one are not known.
fn files_of(t: &Tree, found: &Duplicates, n: NodeId) -> Option<Vec<(Vec<u8>, KeptFile)>> {
    let root = t.path(n);
    let file = |x: NodeId| {
        let path = if x == n { root.clone() } else { t.path(x) };
        let hash = if t.own_size(x) == 0 { None } else { Some(*found.content(x)?) };
        let inside = path.as_bytes().get(root.as_bytes().len()..)?.to_vec();
        Some((inside, KeptFile { path, expected: Expected::of(t, x), hash }))
    };
    if !t.has(n, flag::DIR) {
        return Some(vec![file(n)?]);
    }
    t.descendants(n).filter(|x| !t.has(*x, flag::DIR)).map(file).collect()
}

/// Makes sure that the whole plan leaves a copy of each group, even if the copies are inside
/// different folders of the list.
pub(super) fn leave_one_of_each(t: &Tree, list: &CleanupList, found: &Duplicates, items: &mut [PlanItem]) {
    let at: HashMap<NodeId, usize> = items.iter().enumerate().map(|(i, x)| (x.node, i)).collect();
    for g in found.groups() {
        let goes = |c: NodeId| list.covering(t, c).and_then(|n| at.get(&n).copied());
        let by: Option<Vec<usize>> = g.copies().iter().map(|c| goes(c.node)).collect();
        // Every copy goes, unless one of the items has a problem and stays anyway.
        if let Some(by) = by
            && by.iter().all(|i| items.get(*i).is_some_and(|x| x.problem.is_none()))
            && let Some(last) = by.last().and_then(|i| items.get_mut(*i))
        {
            last.problem = Some(Problem::AllCopies);
        }
    }
}
