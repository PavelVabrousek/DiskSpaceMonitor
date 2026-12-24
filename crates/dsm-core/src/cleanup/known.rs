//! Known places whose contents can be cleaned, such as temporary files and caches.
//!
//! The table below is the only exception from the protected folders. Each place is measured
//! with [`look`], approved with the figures the user saw, and then cleaned file by file.
//! Files that changed in the last 24 hours or are in use stay.

use super::{CleanupProgress, Expected, Figures, Permit, Problem, Tools, system};
use crate::filter::TICKS_PER_DAY;
use crate::log::{ActionLog, Event, Kind};
use crate::path::WinPath;
use crate::platform::*;
use crate::protect::Folders;
use crate::scan::CancelToken;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Known {
    UserTemp,
    WindowsTemp,
    Thumbnails,
    CrashDumps,
    ErrorReports,
    Chrome,
    Edge,
    Brave,
    Firefox,
    Npm,
    Pip,
    NuGetDownloads,
    CargoDownloads,
    CargoSources,
    NuGetPackages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    /// Programs create these files again when they need them.
    Safe,
    /// Worth a look first.
    Review,
    /// Only for people who know what the files are for.
    Advanced,
}

type Base = fn(&Folders) -> &Option<WinPath>;

/// One folder of a place.
struct Part {
    base: Base,
    /// Below the base. `*` stands for any one folder name.
    path: &'static str,
    /// Start and end of the file names, in lower case. Empty for any.
    names: (&'static str, &'static str),
    /// Also look into the folders inside.
    deep: bool,
    /// How many levels down things belong together. With 1, a folder directly inside goes
    /// completely or, if anything in it is new, not at all. With 0 every file counts alone.
    unit: usize,
}

struct Entry {
    known: Known,
    risk: Risk,
    parts: &'static [Part],
    /// A file that the owner of these files keeps open while it runs.
    lock: Option<(Base, &'static str)>,
}

const LOCAL: Base = |f| &f.local;
const ROAMING: Base = |f| &f.roaming;
const PROFILE: Base = |f| &f.profile;
const DATA: Base = |f| &f.program_data;
const WINDOWS: Base = |f| &f.windows;

const fn all(base: Base, path: &'static str, unit: usize) -> Part {
    Part { base, path, names: ("", ""), deep: true, unit }
}
const fn only(base: Base, path: &'static str, start: &'static str, end: &'static str, deep: bool) -> Part {
    Part { base, path, names: (start, end), deep, unit: 0 }
}
const fn entry(known: Known, risk: Risk, parts: &'static [Part]) -> Entry {
    Entry { known, risk, parts, lock: None }
}

// Browser entries name only cache folders. Cookies, passwords and history are in others.
const TABLE: [Entry; 15] = [
    entry(Known::UserTemp, Risk::Safe, &[all(LOCAL, "Temp", 1)]),
    entry(Known::WindowsTemp, Risk::Safe, &[all(WINDOWS, "Temp", 1)]),
    entry(
        Known::Thumbnails,
        Risk::Safe,
        &[
            only(LOCAL, r"Microsoft\Windows\Explorer", "thumbcache_", ".db", false),
            only(LOCAL, r"Microsoft\Windows\Explorer", "iconcache_", ".db", false),
        ],
    ),
    entry(
        Known::CrashDumps,
        Risk::Review,
        &[
            only(LOCAL, "CrashDumps", "", ".dmp", false),
            only(WINDOWS, "", "memory", ".dmp", false),
            only(WINDOWS, "Minidump", "", ".dmp", false),
            only(WINDOWS, "LiveKernelReports", "", ".dmp", true),
        ],
    ),
    entry(
        Known::ErrorReports,
        Risk::Safe,
        &[
            all(LOCAL, r"Microsoft\Windows\WER\ReportArchive", 1),
            all(LOCAL, r"Microsoft\Windows\WER\ReportQueue", 1),
            all(DATA, r"Microsoft\Windows\WER\ReportArchive", 1),
            all(DATA, r"Microsoft\Windows\WER\ReportQueue", 1),
        ],
    ),
    Entry {
        known: Known::Chrome,
        risk: Risk::Safe,
        parts: &[
            all(LOCAL, r"Google\Chrome\User Data\*\Cache", 0),
            all(LOCAL, r"Google\Chrome\User Data\*\Code Cache", 0),
            all(LOCAL, r"Google\Chrome\User Data\*\GPUCache", 0),
        ],
        lock: Some((LOCAL, r"Google\Chrome\User Data\lockfile")),
    },
    Entry {
        known: Known::Edge,
        risk: Risk::Safe,
        parts: &[
            all(LOCAL, r"Microsoft\Edge\User Data\*\Cache", 0),
            all(LOCAL, r"Microsoft\Edge\User Data\*\Code Cache", 0),
            all(LOCAL, r"Microsoft\Edge\User Data\*\GPUCache", 0),
        ],
        lock: Some((LOCAL, r"Microsoft\Edge\User Data\lockfile")),
    },
    Entry {
        known: Known::Brave,
        risk: Risk::Safe,
        parts: &[
            all(LOCAL, r"BraveSoftware\Brave-Browser\User Data\*\Cache", 0),
            all(LOCAL, r"BraveSoftware\Brave-Browser\User Data\*\Code Cache", 0),
            all(LOCAL, r"BraveSoftware\Brave-Browser\User Data\*\GPUCache", 0),
        ],
        lock: Some((LOCAL, r"BraveSoftware\Brave-Browser\User Data\lockfile")),
    },
    Entry {
        known: Known::Firefox,
        risk: Risk::Safe,
        parts: &[all(LOCAL, r"Mozilla\Firefox\Profiles\*\cache2", 0)],
        lock: Some((ROAMING, r"Mozilla\Firefox\Profiles\*\parent.lock")),
    },
    entry(Known::Npm, Risk::Safe, &[all(LOCAL, r"npm-cache\_cacache", 0)]),
    entry(Known::Pip, Risk::Safe, &[all(LOCAL, r"pip\cache", 0)]),
    entry(Known::NuGetDownloads, Risk::Safe, &[all(LOCAL, r"NuGet\v3-cache", 0)]),
    entry(Known::CargoDownloads, Risk::Safe, &[only(PROFILE, r".cargo\registry\cache", "", ".crate", true)]),
    // One folder per package version. Half a package would break a build, so each is one unit.
    entry(Known::CargoSources, Risk::Review, &[all(PROFILE, r".cargo\registry\src", 2)]),
    entry(Known::NuGetPackages, Risk::Advanced, &[all(PROFILE, r".nuget\packages", 2)]),
];

impl Known {
    pub fn all() -> impl Iterator<Item = Self> {
        TABLE.iter().map(|e| e.known)
    }

    fn entry(self) -> Option<&'static Entry> {
        TABLE.iter().find(|e| e.known == self)
    }

    pub fn risk(self) -> Risk {
        self.entry().map_or(Risk::Advanced, |e| e.risk)
    }
}

#[derive(Clone, Debug)]
struct Found {
    path: WinPath,
    expected: Expected,
    allocated: u64,
}

/// One existing folder of a place and what can go from it.
#[derive(Clone, Debug)]
struct Area {
    root: WinPath,
    /// Folders come before their contents.
    items: Vec<Found>,
}

/// What [`look`] found in one place. Only this module can make one.
#[derive(Clone, Debug)]
pub struct Measured {
    pub known: Known,
    areas: Vec<Area>,
    pub files: u64,
    pub allocated: u64,
    /// Files that stay because they, or something that belongs to them, are too new.
    pub recent: u64,
    /// Folders Windows did not let us read.
    pub unread: u64,
    /// At least one folder of this place exists.
    pub exists: bool,
    /// Why nothing can be cleaned at the moment.
    pub problem: Option<Problem>,
}

impl Measured {
    pub fn paths(&self) -> impl Iterator<Item = &WinPath> {
        self.areas.iter().flat_map(|a| &a.items).filter(|f| !f.expected.is_dir).map(|f| &f.path)
    }

    /// The folders that hold something to delete.
    pub fn roots(&self) -> impl Iterator<Item = &WinPath> {
        self.areas.iter().map(|a| &a.root)
    }

    pub fn figures(&self) -> Figures {
        let n = usize::from(self.files > 0);
        Figures { items: n, files: self.files, allocated: self.allocated, freed: self.allocated }
    }

    /// `seen` are the figures the user agreed to. These files are always deleted permanently.
    pub fn approve(self, seen: Figures) -> Option<ApprovedPlace> {
        (seen == self.figures() && self.files > 0 && self.problem.is_none()).then_some(ApprovedPlace(self))
    }
}

/// The user agreed to delete these files.
#[derive(Debug)]
pub struct ApprovedPlace(Measured);

impl ApprovedPlace {
    pub fn files(&self) -> u64 {
        self.0.files
    }
}

/// Never touched, not even through a mistake in the table.
const NEVER: [&str; 4] = ["winsxs", "installer", "system32", "syswow64"];

fn never(folders: &Folders, path: &WinPath) -> bool {
    let windows = folders.windows.iter().cloned().chain([WinPath::from(r"C:\Windows")]);
    windows.into_iter().any(|w| NEVER.iter().any(|n| path.is_within(&w.join(n.as_bytes()))))
}

/// All folders that fit a path in which `*` stands for any name.
fn expand(base: &WinPath, pattern: &str, reader: &dyn DirectoryReader) -> Vec<WinPath> {
    let mut found = vec![base.clone()];
    for part in pattern.split('\\').filter(|p| !p.is_empty()) {
        if part == "*" {
            let inside = |f: &WinPath| {
                let mut l = Listing::default();
                // A missing folder only means that the program is not installed.
                let _ = reader.read_dir(f, &|| false, &mut l);
                let dirs = l.entries.iter().filter(|e| e.is_dir() && !e.is_link());
                dirs.map(|e| f.join(l.name(e))).collect::<Vec<_>>()
            };
            found = found.iter().flat_map(inside).collect();
        } else {
            found = found.iter().map(|f| f.join(part.as_bytes())).collect();
        }
    }
    found
}

/// True if a program holds the lock file open.
fn is_running(e: &Entry, tools: &Tools<'_>) -> bool {
    let Some((base, path)) = e.lock else { return false };
    let Some(base) = base(&tools.places.folders) else { return false };
    let busy = |p: &WinPath| {
        // Opened only to see whether others allow it.
        matches!(tools.remover.hold(p, Purpose::Recycle), Err(e) if matches!(e.code, 32 | 33))
    };
    expand(base, path, tools.platform).iter().any(busy)
}

/// The true location of a folder in the table, if its contents may be cleaned.
fn open_root<'r>(root: &WinPath, tools: &Tools<'r>) -> Result<Box<dyn HeldItem + 'r>, Problem> {
    let held = tools.remover.hold(root, Purpose::Look).map_err(system)?;
    let f = held.facts();
    let e = RawEntry { attributes: f.attributes, reparse_tag: f.reparse_tag, ..Default::default() };
    if e.is_link() {
        return Err(Problem::Link);
    }
    let real = &f.real_path;
    let same = real.is_within(root) && root.is_within(real);
    // A folder that was moved elsewhere has no exception from the protected folders.
    if never(&tools.places.folders, real) || !e.is_dir() || !(same || !tools.places.protects(real)) {
        return Err(Problem::Protected);
    }
    Ok(held)
}

/// Finds out what can go. `now` is the current file time. `None` if cancelled.
pub fn look(known: Known, tools: &Tools<'_>, now: i64, cancel: &CancelToken) -> Option<Measured> {
    let mut m = Measured {
        known,
        areas: Vec::new(),
        files: 0,
        allocated: 0,
        recent: 0,
        unread: 0,
        exists: false,
        problem: None,
    };
    let Some(e) = known.entry() else { return Some(m) };
    let limit = now - TICKS_PER_DAY;
    for p in e.parts {
        let Some(base) = (p.base)(&tools.places.folders) else { continue };
        for root in expand(base, p.path, tools.platform) {
            match open_root(&root, tools) {
                Ok(_) => m.exists = true,
                Err(Problem::Missing) => continue,
                Err(_) => {
                    m.exists = true;
                    m.unread += 1;
                    continue;
                }
            }
            let mut walk = Walk { part: p, limit, tools, cancel, items: Vec::new(), m: &mut m };
            walk.folder(&root);
            let items = walk.items;
            m.files += items.iter().filter(|f| !f.expected.is_dir).count() as u64;
            m.allocated += items.iter().map(|f| f.allocated).sum::<u64>();
            if !items.is_empty() {
                m.areas.push(Area { root, items });
            }
        }
    }
    if m.files > 0 && is_running(e, tools) {
        m.problem = Some(Problem::Running);
    }
    if cancel.is_cancelled() { None } else { Some(m) }
}

struct Walk<'a> {
    part: &'a Part,
    limit: i64,
    tools: &'a Tools<'a>,
    cancel: &'a CancelToken,
    items: Vec<Found>,
    m: &'a mut Measured,
}

/// The state of one unit while it is read.
#[derive(Default)]
struct Unit {
    items: Vec<Found>,
    files: u64,
    stays: bool,
}

impl Walk<'_> {
    fn fits(&self, name: &[u8]) -> bool {
        let name = crate::path::display_name(name).to_lowercase();
        let (start, end) = self.part.names;
        name.starts_with(start) && name.ends_with(end)
    }

    fn is_old(&self, e: &RawEntry) -> bool {
        let t = e.touched.max(e.modified);
        t > 0 && t < self.limit
    }

    fn read(&mut self, folder: &WinPath) -> Option<Listing> {
        let mut l = Listing::default();
        let cancel = self.cancel;
        let r = self.tools.platform.read_dir(folder, &|| cancel.is_cancelled(), &mut l);
        self.m.unread += u64::from(r.is_err());
        r.is_ok().then_some(l)
    }

    /// Goes down to the level of the units, without recursion.
    fn folder(&mut self, root: &WinPath) {
        let mut stack = vec![(root.clone(), 1)];
        while let Some((folder, level)) = stack.pop() {
            if self.cancel.is_cancelled() {
                return;
            }
            let Some(l) = self.read(&folder) else { continue };
            for e in &l.entries {
                let path = folder.join(l.name(e));
                if e.is_link() || e.is_cloud_only() {
                    continue;
                }
                if !e.is_dir() {
                    match (self.fits(l.name(e)), self.is_old(e)) {
                        (true, true) => self.items.push(found(path, e)),
                        (true, false) => self.m.recent += 1,
                        (false, _) => {}
                    }
                } else if self.part.unit > 0 && level >= self.part.unit {
                    self.unit(path, e);
                } else if self.part.deep {
                    stack.push((path, level + 1));
                }
            }
        }
    }

    /// A folder that goes completely or not at all.
    fn unit(&mut self, path: WinPath, e: &RawEntry) {
        let mut u = Unit { stays: !self.is_old(e), ..Default::default() };
        let mut stack = vec![path.clone()];
        u.items.push(found(path, e));
        while let Some(folder) = stack.pop() {
            if self.cancel.is_cancelled() {
                return;
            }
            let Some(l) = self.read(&folder) else {
                u.stays = true;
                continue;
            };
            for e in &l.entries {
                let path = folder.join(l.name(e));
                u.files += u64::from(!e.is_dir());
                let foreign = e.is_link() || e.is_cloud_only();
                u.stays |= foreign || !self.is_old(e);
                if e.is_dir() && !foreign {
                    stack.push(path.clone());
                }
                u.items.push(found(path, e));
            }
        }
        if u.stays {
            self.m.recent += u.files;
        } else {
            self.items.append(&mut u.items);
        }
    }
}

fn found(path: WinPath, e: &RawEntry) -> Found {
    let expected = Expected {
        is_dir: e.is_dir(),
        is_link: false,
        // As in the scan, the size in a folder entry can be old.
        size: None,
        modified: e.modified,
        file_id: e.file_id,
    };
    Found { path, expected, allocated: if e.is_dir() { 0 } else { e.allocated } }
}

/// What happened in one place.
#[derive(Clone, Debug)]
pub struct PlaceReport {
    pub known: Known,
    pub files: u64,
    pub allocated: u64,
    /// Files that stayed, and why.
    pub stayed: Vec<(WinPath, Problem)>,
    pub stopped: bool,
}

/// Deletes the approved files one by one. Whatever is new, in use or different stays.
pub fn clean(
    plan: ApprovedPlace,
    tools: &Tools<'_>,
    log: &mut ActionLog,
    now: i64,
    progress: &CleanupProgress,
    cancel: &CancelToken,
) -> PlaceReport {
    let plan = plan.0;
    let mut r = PlaceReport { known: plan.known, files: 0, allocated: 0, stayed: Vec::new(), stopped: false };
    let running = plan.known.entry().is_none_or(|e| is_running(e, tools));
    for a in &plan.areas {
        if cancel.is_cancelled() {
            r.stopped = true;
            break;
        }
        let text = a.root.to_string();
        let size = a.items.iter().map(|f| f.allocated).sum();
        let mut line = |event, message| log.write(Kind::Delete, event, &text, size, message);
        if let Err(e) = line(Event::Start, format!("{} known files", a.items.len())) {
            r.stayed.push((a.root.clone(), Problem::Log(e.to_string())));
            break;
        }
        let (files, stayed) = (r.files, r.stayed.len());
        let root = if running { Err(Problem::Running) } else { open_root(&a.root, tools) };
        match root {
            Err(p) => r.stayed.push((a.root.clone(), p)),
            Ok(root) => clean_area(a, &root.facts().real_path, tools, now - TICKS_PER_DAY, &mut r, progress, cancel),
        }
        let stayed = r.stayed.len() - stayed;
        let event = if stayed == 0 && !cancel.is_cancelled() { Event::Done } else { Event::Partly };
        let message = format!("{} files deleted, {stayed} stayed", r.files - files);
        if let Err(e) = line(event, message) {
            r.stayed.push((a.root.clone(), Problem::Log(e.to_string())));
            break;
        }
        r.stopped |= cancel.is_cancelled();
    }
    r
}

fn clean_area(
    a: &Area,
    real: &WinPath,
    tools: &Tools<'_>,
    limit: i64,
    r: &mut PlaceReport,
    progress: &CleanupProgress,
    cancel: &CancelToken,
) {
    // From the inside out, so folders are empty when it is their turn.
    for f in a.items.iter().rev() {
        if cancel.is_cancelled() {
            return;
        }
        let one = || -> Result<(), Problem> {
            let h = tools.remover.hold(&f.path, Purpose::Delete).map_err(system)?;
            let facts = h.facts();
            // Deleting its contents has just changed the times of a folder.
            let new = !f.expected.is_dir && facts.touched.max(facts.modified) >= limit;
            if new || !facts.real_path.is_within(real) || !f.expected.fits(facts) {
                return Err(Problem::Changed);
            }
            h.delete(&Permit(())).map_err(system)
        };
        let result = one();
        if !f.expected.is_dir {
            progress.items.fetch_add(1, Relaxed);
        }
        match result {
            Ok(()) if f.expected.is_dir => {}
            Ok(()) => {
                r.files += 1;
                r.allocated += f.allocated;
                progress.bytes.fetch_add(f.allocated, Relaxed);
            }
            // Already gone is what was wanted. A folder that stays only repeats its contents.
            Err(Problem::Missing) => {}
            Err(_) if f.expected.is_dir => {}
            Err(p) => r.stayed.push((f.path.clone(), p)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_careful() {
        let f = |s: &str| Some(WinPath::from(s));
        let folders = Folders {
            profile: f(r"C:\Users\Ann"),
            local: f(r"C:\Users\Ann\AppData\Local"),
            roaming: f(r"C:\Users\Ann\AppData\Roaming"),
            downloads: f(r"C:\Users\Ann\Downloads"),
            program_data: f(r"C:\ProgramData"),
            windows: f(r"C:\Windows"),
        };
        for e in &TABLE {
            assert!(!e.parts.is_empty());
            for p in e.parts {
                let base = (p.base)(&folders).clone().unwrap_or_default();
                let path = base.join(p.path.as_bytes());
                assert!(!never(&folders, &path), "{path}");
                // Everything inside a whole system folder may only go by name or below a
                // folder that is named here.
                assert!(!p.path.is_empty() || (p.names != ("", "") && !p.deep), "{:?}", e.known);
                let text = p.path.to_lowercase();
                assert!(["cookie", "network", "history", "login", "session"].iter().all(|w| !text.contains(w)));
            }
        }
        assert!(never(&folders, &r"C:\Windows\WinSxS\x".into()));
        assert!(never(&folders, &r"c:\windows\installer".into()));
    }
}
