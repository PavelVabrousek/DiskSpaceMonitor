//! A disk that exists only in memory, and the steps of a cleanup on it.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used, dead_code)]

pub mod table;
pub mod usb;
pub use usb::Usb;

use dsm_core::cleanup::*;
use dsm_core::duplicates::Duplicates;
use dsm_core::log::ActionLog;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::{Folders, Places};
use dsm_core::scan::{CancelToken, Scan, ScanOptions};
use dsm_core::tree::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Copy, Default)]
pub struct Item {
    pub size: u64,
    pub id: u128,
    pub attributes: u32,
    pub tag: u32,
    pub modified: i64,
    /// Newer than `modified` for a file that was unpacked or copied.
    pub touched: i64,
    pub links: u32,
    /// Files of one size with the same seed have the same contents...
    pub seed: u8,
    /// ...except for the byte at this position.
    pub odd: Option<u64>,
}

impl Item {
    pub fn byte(&self, at: u64) -> u8 {
        (at / 7) as u8 ^ self.seed ^ u8::from(self.odd == Some(at))
    }
}

#[derive(Default)]
pub struct State {
    pub items: BTreeMap<String, Item>,
    pub bin: Vec<String>,
    pub deleted: Vec<String>,
    /// Paths that lead somewhere else, as after a folder was replaced by a link.
    pub real: BTreeMap<String, String>,
    pub in_use: Vec<String>,
    pub no_bin: bool,
    /// Removing succeeds, but the item stays or comes back with this size.
    pub comes_back: Option<u64>,
    /// Runs when the first item was removed.
    pub after_first: Option<CancelToken>,
    /// Paths that were opened to read contents.
    pub read: Vec<String>,
    /// Files that nobody may delete because they are open.
    pub guarded: Vec<String>,
    pub no_ids: bool,
    /// Changes the file while it is being read.
    pub writer: Option<String>,
    /// Contents of files that were written. Other files follow a formula.
    pub data: BTreeMap<String, Vec<u8>>,
    pub usb: Usb,
}

#[derive(Default)]
pub struct Disk(pub Mutex<State>);

fn fail(path: &WinPath, code: u32) -> SysError {
    SysError { operation: "test", path: path.to_string(), code }
}

impl Disk {
    pub fn sample() -> Arc<Self> {
        let d = Self::default();
        for (i, (p, size)) in [
            (r"C:\Data", None),
            (r"C:\Data\big.iso", Some(8000)),
            (r"C:\Data\Old", None),
            (r"C:\Data\Old\a.txt", Some(5000)),
            (r"C:\Data\Old\Sub", None),
            (r"C:\Data\Old\Sub\b.txt", Some(100)),
            (r"C:\Windows", None),
            (r"C:\Windows\x.dll", Some(9000)),
        ]
        .into_iter()
        .enumerate()
        {
            let attributes = if size.is_none() { ATTR_DIRECTORY } else { 0 };
            d.set(
                p,
                Item {
                    size: size.unwrap_or(0),
                    id: i as u128 + 1,
                    attributes,
                    modified: 7,
                    links: 1,
                    ..Default::default()
                },
            );
        }
        Arc::new(d)
    }
    pub fn set(&self, path: &str, i: Item) {
        self.0.lock().unwrap().items.insert(path.into(), i);
    }
    pub fn change(&self, path: &str, f: impl FnOnce(&mut Item)) {
        f(self.0.lock().unwrap().items.get_mut(path).unwrap());
    }
    pub fn has(&self, path: &str) -> bool {
        self.0.lock().unwrap().items.contains_key(path)
    }
    pub fn gone(&self) -> (Vec<String>, Vec<String>) {
        let s = self.0.lock().unwrap();
        (s.bin.clone(), s.deleted.clone())
    }
}

impl DirectoryReader for Disk {
    fn read_dir(&self, path: &WinPath, _: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        let p = path.to_string();
        let s = self.0.lock().unwrap();
        s.plugged(path)?;
        if p.len() > 3 && !s.items.contains_key(&p) {
            return Err(fail(path, 3));
        }
        let base = if p.ends_with('\\') { p } else { p + "\\" };
        for (k, i) in &s.items {
            if let Some(name) = k.strip_prefix(&base).filter(|n| !n.contains('\\')) {
                let start = out.names.len() as u32;
                out.names.extend_from_slice(name.as_bytes());
                out.entries.push(RawEntry {
                    name: start..out.names.len() as u32,
                    attributes: i.attributes,
                    reparse_tag: i.tag,
                    logical: i.size,
                    allocated: i.size.next_multiple_of(4096),
                    modified: i.modified,
                    file_id: i.id,
                    touched: i.modified.max(i.touched),
                });
            }
        }
        Ok(())
    }
}

impl FileProbe for Disk {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError> {
        let s = self.0.lock().unwrap();
        let i = s.items.get(&path.to_string()).ok_or_else(|| fail(path, 2))?;
        Ok(FileFacts { logical: i.size, allocated: i.size.next_multiple_of(4096), links: i.links })
    }
}

impl VolumeProvider for Disk {
    fn volumes(&self) -> Vec<VolumeInfo> {
        Vec::new()
    }
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        let s = self.0.lock().unwrap();
        let mut r = usb::resolve(&s, path)?;
        if s.no_ids {
            r.volume.file_system = "exFAT".into();
        }
        Ok(r)
    }
}

struct Held<'a> {
    disk: &'a Disk,
    path: String,
    facts: ItemFacts,
    purpose: Purpose,
}

impl Held<'_> {
    fn take(&self) -> std::sync::MutexGuard<'_, State> {
        let mut s = self.disk.0.lock().unwrap();
        let temp = self.path.starts_with(r"C:\Windows\Temp\");
        assert!(temp || !self.path.starts_with(r"C:\Windows"), "a protected item was touched");
        let inside = format!("{}\\", self.path);
        let open = |g: &String| *g == self.path || g.starts_with(&inside);
        assert!(!s.guarded.iter().any(open), "the copy that should stay was touched");
        let old = s.items[&self.path];
        s.items.retain(|k, _| *k != self.path && !k.starts_with(&inside));
        if let Some(size) = s.comes_back {
            s.items.insert(self.path.clone(), Item { size, ..old });
        }
        if let Some(c) = &s.after_first {
            c.cancel();
        }
        s
    }
}

impl HeldItem for Held<'_> {
    fn facts(&self) -> &ItemFacts {
        &self.facts
    }
    fn recycle(&self, _: &Permit) -> Result<(), RecycleError> {
        assert_eq!(self.purpose, Purpose::Recycle);
        if self.disk.0.lock().unwrap().no_bin {
            return Err(RecycleError::WouldDelete);
        }
        self.take().bin.push(self.path.clone());
        Ok(())
    }
    fn delete(&self, _: &Permit) -> Result<(), SysError> {
        assert_eq!(self.purpose, Purpose::Delete);
        let inside = format!("{}\\", self.path);
        if self.disk.0.lock().unwrap().items.keys().any(|k| k.starts_with(&inside)) {
            return Err(fail(&self.path.as_str().into(), 145));
        }
        self.take().deleted.push(self.path.clone());
        Ok(())
    }
}

struct Open<'a> {
    disk: &'a Disk,
    path: String,
    guard: Guard,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        if self.guard == Guard::Unchanged {
            let mut s = self.disk.0.lock().unwrap();
            let i = s.guarded.iter().position(|g| *g == self.path).unwrap();
            s.guarded.remove(i);
        }
    }
}

impl OpenContent for Open<'_> {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        let s = self.disk.0.lock().unwrap();
        let i = s.items.get(&self.path).ok_or_else(|| fail(&self.path.as_str().into(), 2))?;
        Ok(ContentFacts { logical: i.size, modified: i.modified, file_id: if s.no_ids { 0 } else { i.id } })
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        let mut s = self.disk.0.lock().unwrap();
        let n = s.read(&self.path, offset, buf);
        if s.writer.as_ref() == Some(&self.path) {
            s.items.get_mut(&self.path).unwrap().modified += 1;
        }
        Ok(n)
    }
    fn has_extra_data(&self) -> Result<bool, SysError> {
        Ok(self.path.ends_with(".streams"))
    }
}

impl ContentReader for Disk {
    fn open_content(&self, path: &WinPath, guard: Guard) -> Result<Box<dyn OpenContent + '_>, SysError> {
        let p = path.to_string();
        let mut s = self.0.lock().unwrap();
        let i = *s.items.get(&p).ok_or_else(|| fail(path, 2))?;
        s.plugged(path)?;
        assert_eq!(i.attributes & !(ATTR_COMPRESSED | Stamp::KEPT), 0, "only ordinary files may be opened");
        if guard == Guard::Unchanged {
            if s.in_use.contains(&p) {
                return Err(fail(path, 32));
            }
            s.guarded.push(p.clone());
        }
        s.read.push(p.clone());
        Ok(Box::new(Open { disk: self, path: p, guard }))
    }
}

impl Remover for Disk {
    fn hold(&self, path: &WinPath, purpose: Purpose) -> Result<Box<dyn HeldItem + '_>, SysError> {
        let p = path.to_string();
        let s = self.0.lock().unwrap();
        let i = *s.items.get(&p).ok_or_else(|| fail(path, 2))?;
        if purpose != Purpose::Look && s.in_use.contains(&p) {
            return Err(fail(path, 32));
        }
        let facts = ItemFacts {
            real_path: s.real.get(&p).map_or_else(|| path.clone(), |r| r.as_str().into()),
            attributes: i.attributes,
            reparse_tag: i.tag,
            logical: i.size,
            modified: i.modified,
            file_id: i.id,
            links: i.links,
            touched: i.modified.max(i.touched),
            created: i.modified,
        };
        Ok(Box::new(Held { disk: self, path: p, facts, purpose }))
    }
}

pub fn places() -> Places {
    let at = |s: &str| Some(WinPath::from(s));
    let folders = Folders {
        profile: at(r"C:\Users\Ann"),
        local: at(r"C:\Users\Ann\AppData\Local"),
        roaming: at(r"C:\Users\Ann\AppData\Roaming"),
        downloads: at(r"C:\Users\Ann\Downloads"),
        program_data: at(r"C:\ProgramData"),
        windows: at(r"C:\Windows"),
    };
    Places {
        whole: vec![r"C:\Windows".into()],
        profiles: at(r"C:\Users"),
        app_data: vec![r"C:\ProgramData".into()],
        folders,
        ..Default::default()
    }
}

pub struct Test {
    pub disk: Arc<Disk>,
    pub tree: Arc<RwLock<Tree>>,
    pub log: std::path::PathBuf,
    pub found: Duplicates,
}

impl Test {
    pub fn new(disk: Arc<Disk>) -> Self {
        Self::scan(disk, r"C:\")
    }
    pub fn scan(disk: Arc<Disk>, folder: &str) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let log = std::env::temp_dir().join(format!("dsm-log-{}-{n}", std::process::id())).join("actions.jsonl");
        let s = Scan::start(disk.clone(), &[folder.into()], ScanOptions::default(), CancelToken::default()).unwrap();
        let tree = s.tree.clone();
        s.wait().unwrap();
        Self { disk, tree, log, found: Duplicates::default() }
    }
    pub fn node(&self, path: &str) -> NodeId {
        let t = self.tree.read().unwrap();
        t.descendants(NodeId::TOP).find(|n| t.path(*n).to_string() == path).unwrap()
    }
    pub fn plan(&self, paths: &[&str]) -> ReviewedPlan {
        let mut list = CleanupList::default();
        for p in paths {
            list.add(&self.tree.read().unwrap(), &places(), &self.found, self.node(p)).unwrap();
        }
        self.review(&list)
    }
    pub fn review(&self, list: &CleanupList) -> ReviewedPlan {
        let draft = DraftPlan::new(&self.tree.read().unwrap(), &places(), list, &self.found);
        review(draft, &self.tools(&places()), &CancelToken::default()).unwrap()
    }
    pub fn run(&self, plan: ReviewedPlan, method: Method) -> CleanupReport {
        let seen = plan.figures();
        self.carry_out(plan.approve(method, seen).unwrap(), &CancelToken::default())
    }
    pub fn tools<'a>(&'a self, places: &'a Places) -> Tools<'a> {
        Tools { platform: &*self.disk, remover: &*self.disk, contents: &*self.disk, places }
    }
    pub fn carry_out(&self, plan: ApprovedPlan, cancel: &CancelToken) -> CleanupReport {
        let places = places();
        let tools = self.tools(&places);
        let mut log = ActionLog::open(&self.log).unwrap();
        run(plan, &tools, &mut log, &CleanupProgress::default(), cancel)
    }
    pub fn events(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.log).unwrap();
        let line = |l: &str| serde_json::from_str::<serde_json::Value>(l).ok();
        text.lines()
            .filter_map(line)
            .map(|v| format!("{} {}", v["event"].as_str().unwrap(), v["path"].as_str().unwrap()))
            .collect()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.log);
        let _ = std::fs::remove_dir(self.log.parent().unwrap());
    }
}
