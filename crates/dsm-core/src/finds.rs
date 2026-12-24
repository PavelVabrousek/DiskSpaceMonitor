//! Items worth a look that need no reading of contents: old installers and empty folders.
//!
//! Windows does not always update the time of the last access, so only the time of the last
//! change is used here.

use crate::filter::TICKS_PER_DAY;
use crate::path::WinPath;
use crate::platform::RootInfo;
use crate::protect::Places;
use crate::stats::Category;
use crate::tree::{NodeId, SizeMode, Tree, flag};
use std::cmp::Reverse;
use std::collections::HashSet;

/// Folders in which development tools keep their own files, such as `.git` or `node_modules`.
/// Even an empty folder in there can be needed.
fn is_tool_folder(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "site-packages" | "__pycache__")
}

/// Visits everything a user may want to clean up: not Windows, not installed programs, and
/// the data of programs only if asked for. Parents come before their contents.
pub fn own_items(t: &Tree, places: &Places, app_data: bool, mut visit: impl FnMut(NodeId)) {
    // Comparing full paths is slow, so only folders with one of these names are compared.
    let last = |p: &WinPath| p.to_string().to_lowercase().rsplit('\\').next().unwrap_or_default().to_owned();
    let names: HashSet<String> =
        places.whole.iter().chain(&places.app_data).map(last).chain(["appdata".to_owned()]).collect();
    let closed = |n: NodeId, depth: usize, app_data: bool| {
        let name = t.name(n).to_lowercase();
        if !app_data && is_tool_folder(&name) {
            return true;
        }
        if depth > 1 && !names.contains(&name) {
            return false;
        }
        let path = t.path(n);
        places.is_system(&path) || (!app_data && places.is_app_data(&path))
    };
    // Whoever scans a folder inside the data of programs wants to see what is there.
    let start = |(n, r): (NodeId, &RootInfo)| (n, 0, app_data || places.is_app_data(&r.path));
    let mut stack: Vec<_> = t.roots().filter(|(_, r)| !places.is_system(&r.path)).map(start).collect();
    while let Some((folder, depth, app_data)) = stack.pop() {
        for n in t.children(folder) {
            let f = t.flags(n);
            if f & (flag::EXCLUDED | flag::REMOVED | flag::LINK) != 0 {
                continue;
            }
            if f & flag::DIR == 0 {
                visit(n);
            } else if !closed(n, depth + 1, app_data) {
                visit(n);
                stack.push((n, depth + 1, app_data));
            }
        }
    }
}

/// Large files that nobody changed since `before`, largest first.
pub fn old_large_files(t: &Tree, places: &Places, min_size: u64, before: i64) -> Vec<NodeId> {
    let mut v = Vec::new();
    own_items(t, places, false, |n| {
        let modified = t.modified(n);
        let skip = flag::DIR | flag::CLOUD_ONLY | flag::COUNTED_ELSEWHERE;
        let old = modified > 0 && modified < before;
        if !t.has(n, skip) && old && t.size(n, SizeMode::Allocated) >= min_size && !places.protects(&t.path(n)) {
            v.push(n);
        }
    });
    largest_first(t, &mut v);
    v
}

/// Installers and archives in the Downloads folder that are at least 30 days old.
pub fn old_downloads(t: &Tree, places: &Places, now: i64) -> Vec<NodeId> {
    let Some(downloads) = &places.folders.downloads else { return Vec::new() };
    let before = now - 30 * TICKS_PER_DAY;
    let Some(folder) = find(t, downloads) else { return Vec::new() };
    let fits = |n: &NodeId| {
        let modified = t.modified(*n);
        let kind = Category::of_extension(t.extension_name(*n));
        !t.has(*n, flag::DIR | flag::LINK | flag::CLOUD_ONLY | flag::EXCLUDED | flag::REMOVED)
            && (kind == Category::Archives || matches!(t.extension_name(*n), "exe" | "msi" | "msix" | "appx"))
            && modified > 0
            && modified < before
    };
    let mut v: Vec<NodeId> = t.descendants(folder).filter(fits).collect();
    largest_first(t, &mut v);
    v
}

/// Folders without a single file, not even in a folder below. Only the topmost ones.
pub fn empty_folders(t: &Tree, places: &Places) -> Vec<NodeId> {
    let mut found = HashSet::new();
    let mut v = Vec::new();
    own_items(t, places, false, |n| {
        if !t.has(n, flag::DIR) || t.has(n, flag::CLOUD_ONLY | flag::UNREAD) {
            return;
        }
        if t.parent(n).is_some_and(|p| found.contains(&p)) {
            found.insert(n);
            return;
        }
        let sum = t.totals(n);
        if sum.files > 0 || sum.unread > 0 {
            return;
        }
        // Links and excluded items are not in the totals.
        let hidden = flag::LINK | flag::EXCLUDED | flag::CLOUD_ONLY;
        if t.descendants(n).all(|x| !t.has(x, hidden)) && !places.protects(&t.path(n)) {
            found.insert(n);
            v.push(n);
        }
    });
    v.sort_by_cached_key(|n| t.path(*n));
    v
}

fn largest_first(t: &Tree, v: &mut [NodeId]) {
    v.sort_by_cached_key(|n| (Reverse(t.size(*n, SizeMode::Allocated)), t.path(*n)));
}

/// The item with this path, if the scan contains it.
pub fn find(t: &Tree, path: &WinPath) -> Option<NodeId> {
    let (mut at, _) = t.roots().find(|(_, r)| path.is_within(&r.path))?;
    let same = |n: NodeId| path.is_within(&t.path(n));
    while !t.path(at).is_within(path) {
        at = t.children(at).find(|c| !t.has(*c, flag::REMOVED) && same(*c))?;
    }
    Some(at)
}
