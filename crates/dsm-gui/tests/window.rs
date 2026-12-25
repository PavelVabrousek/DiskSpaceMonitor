//! Runs the real window without a screen, on a made-up disk.
//!
//! Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use dsm_core::cleanup::Permit;
use dsm_core::fast::{FastError, FastSource};
use dsm_core::log::{ActionLog, Event, Kind};
use dsm_core::ntfs::{ROOT, Table};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::{Folders, Places};
use dsm_core::scan::CancelToken;
use dsm_core::settings::{self, Settings};
use dsm_core::tree::SizeMode;
use dsm_gui::{App, System};
use eframe::egui::{Key, Modifiers, Theme, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../../dsm-core/tests/common/table.rs"]
#[allow(dead_code)]
mod table;
use table::{Entry, Image};

const MB: u64 = 1 << 20;

type Item = (String, Option<u64>, i64);

#[derive(Default)]
struct Disk {
    /// Folder path to its items: name, size (`None` for a folder) and age in days.
    folders: Mutex<BTreeMap<String, Vec<Item>>>,
    /// While true, reading waits. This keeps a scan running for as long as a test needs.
    hold: Mutex<bool>,
    /// File time at the start of the test.
    now: i64,
    bin: Mutex<BinInfo>,
    /// Deleting this item fails, as if a program used it.
    in_use: Mutex<Option<String>>,
    /// Contents depend on this text, which is the path unless given here.
    contents: Mutex<BTreeMap<String, String>>,
    /// Files that the window wrote.
    written: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Writing stops after this many bytes, as if the drive was full.
    room: Mutex<Option<usize>>,
    /// The user says no to administrator rights.
    declined: Mutex<bool>,
    /// How often the file table was read.
    tables: AtomicU32,
}

impl Disk {
    fn file(&self, path: &str, size: u64, days: i64) {
        let mut folders = self.folders.lock().unwrap();
        let mut at = path;
        let mut entry = Some(size);
        while let Some((parent, name)) = at.rsplit_once('\\') {
            let parent = if parent.ends_with(':') { &at[..parent.len() + 1] } else { parent };
            let items = folders.entry(parent.to_owned()).or_default();
            if !name.is_empty() && !items.iter().any(|i| i.0 == name) {
                items.push((name.to_owned(), entry, days));
            }
            if parent.ends_with('\\') {
                break;
            }
            (at, entry) = (parent, None);
        }
    }

    /// Files with the same contents.
    fn twins(&self, size: u64, files: &[(&str, i64)]) {
        for (path, days) in files {
            self.file(path, size, *days);
            self.contents.lock().unwrap().insert((*path).into(), files[0].0.into());
        }
    }

    fn time(&self, days: i64) -> i64 {
        (self.now - days * 86400) * 10_000_000
    }

    fn find(&self, path: &str) -> Option<Item> {
        let (parent, name) = path.rsplit_once('\\')?;
        let parent = if parent.ends_with(':') { &path[..parent.len() + 1] } else { parent };
        self.folders.lock().unwrap().get(parent)?.iter().find(|i| i.0 == name).cloned()
    }

    fn take(&self, path: &str) -> u64 {
        let mut folders = self.folders.lock().unwrap();
        let mut size = 0;
        for (folder, items) in folders.iter_mut() {
            items.retain(|(name, s, _)| {
                let full = format!("{}\\{name}", folder.trim_end_matches('\\'));
                let gone = full == path || full.starts_with(&format!("{path}\\"));
                size += if gone { s.unwrap_or(0) } else { 0 };
                !gone
            });
        }
        size
    }

    /// A small but realistic disk with many types of files.
    fn sample() -> Self {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64 + 11_644_473_600;
        let d = Self { now, ..Default::default() };
        for (folder, name, ext, count, mb) in [
            (r"C:\Users\Sam\Videos\Holiday 2023", "Beach", "mp4", 9, 900),
            (r"C:\Users\Sam\Videos\Drone", "Flight", "mov", 6, 1400),
            (r"C:\Users\Sam\Pictures\2024", "IMG", "jpg", 180, 9),
            (r"C:\Users\Sam\Pictures\Raw", "DSC", "nef", 90, 48),
            (r"C:\Users\Sam\Music", "Track", "flac", 120, 28),
            (r"C:\Users\Sam\Documents", "Report", "pdf", 60, 6),
            (r"C:\Users\Sam\Documents\Old", "Notes", "docx", 80, 2),
            (r"C:\Users\Sam\Downloads", "Setup", "exe", 14, 160),
            (r"C:\Users\Sam\Downloads", "Archive", "zip", 12, 700),
            (r"C:\Users\Sam\source\app\target", "module", "rs", 300, 1),
            (r"C:\Users\Sam\AppData\Local\Cache", "data", "bin", 400, 5),
            (r"C:\Program Files\Editor", "plugin", "dll", 90, 24),
            (r"C:\Program Files\Game", "level", "pak", 7, 1900),
            (r"C:\Windows\System32", "component", "dll", 700, 4),
            (r"C:\Windows\Logs", "log", "etl", 60, 12),
        ] {
            for i in 1..=count {
                // Sizes and ages vary, but always in the same way.
                let size = mb * MB * (40 + (i * i * 37) % 100) / 100 + 1;
                d.file(&format!(r"{folder}\{name} {i:03}.{ext}"), size, (i as i64 * 97) % 2400);
            }
        }
        let sam = |p: &str| format!(r"C:\Users\Sam\{p}");
        for (size, files) in [
            (5 * MB, [("Documents\\Thesis.pdf", 40), ("Desktop\\Thesis (1).pdf", 12), ("Downloads\\Thesis.pdf", 90)]),
            (
                3 * MB,
                [("Music\\Song.flac", 700), ("Desktop\\New folder\\Song.flac", 20), ("Music\\Copy of Song.flac", 3)],
            ),
        ] {
            let paths = files.map(|(p, days)| (sam(p), days));
            d.twins(size, &paths.each_ref().map(|(p, days)| (p.as_str(), *days)));
        }
        for (name, mb) in [("Gate.jpg", 4), ("Bridge.jpg", 2), ("Notes.txt", 1)] {
            let (a, b) = (sam(&format!("Pictures\\Prague\\{name}")), sam(&format!("Desktop\\Prague backup\\{name}")));
            d.twins(mb * MB + 7, &[(&a, 400), (&b, 380)]);
        }
        for (n, days) in [(1, 9), (2, 9), (3, 0)] {
            d.file(&sam(&format!(r"AppData\Local\Temp\setup{n}.tmp")), 30 * MB, days);
        }
        d.file(&sam(r"AppData\Local\Google\Chrome\User Data\Default\Cache\Cache_Data\f_0001"), 210 * MB, 5);
        d.file(&sam(r"AppData\Local\Google\Chrome\User Data\Default\Network\Cookies"), MB, 5);
        d.file(&sam(r"AppData\Local\CrashDumps\editor.dmp"), 85 * MB, 50);
        d.file(&sam(r"Old project\empty\x"), 0, 5);
        d.take(&sam(r"Old project\empty\x"));
        d.file(r"C:\hiberfil.sys", 6500 * MB, 1);
        d.file(r"C:\pagefile.sys", 4200 * MB, 1);
        d
    }
}

impl DirectoryReader for Disk {
    fn read_dir(&self, path: &WinPath, cancelled: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        while path.to_string().contains("Windows") && *self.hold.lock().unwrap() {
            if cancelled() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        for (name, size, days) in self.folders.lock().unwrap().get(&path.to_string()).into_iter().flatten() {
            let start = out.names.len() as u32;
            out.names.extend_from_slice(name.as_bytes());
            out.entries.push(RawEntry {
                name: start..out.names.len() as u32,
                attributes: if size.is_none() { ATTR_DIRECTORY } else { 0 },
                reparse_tag: 0,
                logical: size.unwrap_or(0),
                allocated: size.unwrap_or(0).next_multiple_of(4096),
                modified: self.time(*days),
                file_id: 0,
                touched: self.time(*days),
            });
        }
        Ok(())
    }
}

impl FastSource for Disk {
    fn read_table(&self, drive: &VolumeInfo, done: &AtomicU64, cancel: &CancelToken) -> Result<Table, FastError> {
        self.tables.fetch_add(1, Ordering::Relaxed);
        while *self.hold.lock().unwrap() && !cancel.is_cancelled() {
            done.store(1_234_567, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(2));
        }
        if cancel.is_cancelled() || *self.declined.lock().unwrap() {
            return Err(if cancel.is_cancelled() { FastError::Cancelled } else { FastError::Declined });
        }
        let (mut image, mut numbers) = (Image::new(), BTreeMap::from([(r"C:".to_owned(), ROOT)]));
        for (folder, items) in self.folders.lock().unwrap().iter() {
            let folder = folder.trim_end_matches('\\');
            for (name, size, days) in items {
                let e = Entry {
                    is_dir: size.is_none(),
                    size: size.unwrap_or(0),
                    allocated: size.unwrap_or(0).next_multiple_of(4096),
                    modified: self.time(*days),
                    ..Default::default()
                };
                let n = image.add(numbers[folder], name, e);
                numbers.insert(format!(r"{folder}\{name}"), n);
            }
        }
        image.table(drive)
    }
}

struct Held<'a>(&'a Disk, String, ItemFacts);

impl HeldItem for Held<'_> {
    fn facts(&self) -> &ItemFacts {
        &self.2
    }
    fn recycle(&self, _: &Permit) -> Result<(), RecycleError> {
        let size = self.0.take(&self.1);
        if self.0.find(r"C:\$Recycle.Bin").is_some() {
            self.0.file(r"C:\$Recycle.Bin\S-1\$R1", size, 0);
        }
        let mut bin = self.0.bin.lock().unwrap();
        *bin = BinInfo { size: bin.size + size, items: bin.items + 1 };
        Ok(())
    }
    fn delete(&self, _: &Permit) -> Result<(), SysError> {
        let fail = |code| SysError { operation: "delete", path: self.1.clone(), code };
        if self.0.folders.lock().unwrap().get(&self.1).is_some_and(|f| !f.is_empty()) {
            return Err(fail(145));
        }
        if self.0.in_use.lock().unwrap().as_ref() == Some(&self.1) {
            return Err(fail(32));
        }
        self.0.take(&self.1);
        Ok(())
    }
}

impl Remover for Disk {
    fn hold(&self, path: &WinPath, _: Purpose) -> Result<Box<dyn HeldItem + '_>, SysError> {
        let p = path.to_string();
        let missing = SysError { operation: "open", path: p.clone(), code: 2 };
        let (_, size, days) = self.find(&p).ok_or(missing)?;
        let facts = ItemFacts {
            real_path: path.clone(),
            attributes: if size.is_none() { ATTR_DIRECTORY } else { 0 },
            reparse_tag: 0,
            logical: size.unwrap_or(0),
            modified: self.time(days),
            file_id: 0,
            links: 1,
            touched: self.time(days),
            created: self.time(days),
        };
        Ok(Box::new(Held(self, p, facts)))
    }
}

struct Open<'a>(&'a Disk, String, u8);

impl OpenContent for Open<'_> {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        let missing = SysError { operation: "read", path: self.1.clone(), code: 2 };
        let (_, size, days) = self.0.find(&self.1).ok_or(missing)?;
        Ok(ContentFacts { logical: size.unwrap(), modified: self.0.time(days), file_id: 0 })
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        let n = (self.facts()?.logical.saturating_sub(offset)).min(buf.len() as u64) as usize;
        if let Some(d) = self.0.written.lock().unwrap().get(&self.1) {
            buf[..n].copy_from_slice(&d[offset as usize..offset as usize + n]);
            return Ok(n);
        }
        buf[..n].fill(self.2);
        // The path is part of the contents, so other files differ.
        let id = self.0.contents.lock().unwrap().get(&self.1).cloned().unwrap_or_else(|| self.1.clone());
        if offset == 0 {
            buf[..id.len()].copy_from_slice(id.as_bytes());
        }
        Ok(n)
    }
    fn has_extra_data(&self) -> Result<bool, SysError> {
        Ok(false)
    }
}

impl ContentReader for Disk {
    fn open_content(&self, path: &WinPath, _: Guard) -> Result<Box<dyn OpenContent + '_>, SysError> {
        let o = Open(self, path.to_string(), 7);
        o.facts()?;
        Ok(Box::new(o))
    }
}

/// A file that is being written, and then checked.
struct Part<'a>(Open<'a>, bool);

impl Drop for Part<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.0.take(&self.0.1);
            self.0.0.written.lock().unwrap().remove(&self.0.1);
        }
    }
}

impl Disk {
    fn put(&self, path: &str, data: &[u8], days: i64) {
        self.take(path);
        self.file(path, data.len() as u64, days);
        self.written.lock().unwrap().insert(path.into(), data.into());
    }
}

impl<'a> NewFile<'a> for Part<'a> {
    fn write(&mut self, data: &[u8]) -> Result<(), SysError> {
        if let Some(room) = &mut *self.0.0.room.lock().unwrap() {
            let full = SysError { operation: "write file", path: self.0.1.clone(), code: 112 };
            *room = room.checked_sub(data.len()).ok_or(full)?;
        }
        self.0.0.written.lock().unwrap().get_mut(&self.0.1).unwrap().extend_from_slice(data);
        Ok(())
    }
    fn finish(self: Box<Self>) -> Result<Box<dyn WrittenFile + 'a>, SysError> {
        let data = self.0.0.written.lock().unwrap()[&self.0.1].clone();
        self.0.0.put(&self.0.1, &data, 0);
        Ok(self)
    }
}

impl OpenContent for Part<'_> {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        self.0.facts()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        self.0.read_at(offset, buf)
    }
    fn has_extra_data(&self) -> Result<bool, SysError> {
        Ok(false)
    }
}

impl WrittenFile for Part<'_> {
    fn keep_as(&mut self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        let (disk, to) = (self.0.0, path.to_string());
        if disk.find(&to).is_some() {
            return Err(SysError { operation: "name file", path: to, code: 183 });
        }
        disk.take(&self.0.1);
        let data = disk.written.lock().unwrap().remove(&self.0.1).unwrap();
        disk.put(&to, &data, (disk.now - stamp.modified / 10_000_000) / 86400);
        self.1 = true;
        Ok(())
    }
}

impl Writer for Disk {
    fn create_folder(&self, path: &WinPath) -> Result<bool, SysError> {
        let p = path.to_string();
        if self.find(&p).is_some() || p.len() <= 3 {
            return Ok(false);
        }
        self.file(&format!(r"{p}\x"), 0, 0);
        self.take(&format!(r"{p}\x"));
        Ok(true)
    }
    fn create_part<'a>(&'a self, path: &WinPath) -> Result<Box<dyn NewFile<'a> + 'a>, SysError> {
        self.put(&path.to_string(), &[], 0);
        Ok(Box::new(Part(Open(self, path.to_string(), 0), false)))
    }
    fn stamp_folder(&self, _: &WinPath, _: &Stamp) -> Result<(), SysError> {
        Ok(())
    }
    fn append(&self, path: &WinPath, data: &[u8]) -> Result<(), SysError> {
        let p = path.to_string();
        let old = self.written.lock().unwrap().get(&p).cloned().unwrap_or_default();
        self.put(&p, &[&old, data].concat(), 0);
        Ok(())
    }
    fn open_direct(&self, path: &WinPath) -> Result<Box<dyn OpenContent + '_>, SysError> {
        self.open_content(path, Guard::None)
    }
}

impl RecycleBin for Disk {
    fn info(&self, root: &str) -> Result<BinInfo, SysError> {
        Ok(if root == r"C:\" { *self.bin.lock().unwrap() } else { BinInfo::default() })
    }
    fn empty(&self, root: &str, _: &Permit) -> Result<(), SysError> {
        assert_eq!(root, r"C:\");
        *self.bin.lock().unwrap() = BinInfo::default();
        self.take(r"C:\$Recycle.Bin\S-1\$R1");
        Ok(())
    }
}

impl FileProbe for Disk {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError> {
        Err(SysError { operation: "open file", path: path.to_string(), code: 5 })
    }
}

impl VolumeProvider for Disk {
    fn volumes(&self) -> Vec<VolumeInfo> {
        let drive = |root: &str, label: &str, total_gb: u64, free_gb: u64| VolumeInfo {
            root: root.into(),
            label: label.into(),
            file_system: "NTFS".into(),
            kind: DriveKind::Fixed,
            total: total_gb << 30,
            free: free_gb << 30,
            serial: total_gb,
            seek_penalty: Some(false),
            file_table: Some(400 * MB),
            cluster: 4096,
            disk: Some(total_gb as u32),
            external: root == r"E:\",
        };
        vec![
            drive(r"C:\", "System", 96, 18),
            drive(r"D:\", "Photos", 2000, 1240),
            drive(r"E:\", "Backup stick", 128, 90),
            drive(r"G:\", "Cloud", 96, 18),
        ]
    }
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        let volume = self.volumes().into_iter().find(|v| path.to_string().starts_with(&v.root)).unwrap();
        Ok(RootInfo { path: path.clone(), is_volume_root: volume.root == path.to_string(), volume })
    }
}

/// Remembers what the window asked Windows to do.
#[derive(Default)]
struct FakeShell(Mutex<Vec<String>>, Mutex<Option<String>>);

impl FakeShell {
    fn note(&self, what: &str, path: &WinPath) -> Result<(), SysError> {
        self.0.lock().unwrap().push(format!("{what} {path}"));
        Ok(())
    }
}

impl Shell for FakeShell {
    fn open(&self, path: &WinPath) -> Result<(), SysError> {
        self.note("open", path)
    }
    fn show_in_explorer(&self, path: &WinPath) -> Result<(), SysError> {
        self.note("explorer", path)
    }
    fn properties(&self, path: &WinPath) -> Result<(), SysError> {
        self.note("properties", path)
    }
    fn storage_settings(&self) -> Result<(), SysError> {
        self.note("settings", &WinPath::default())
    }
    fn pick_new_file(&self, name: &str, ending: &str) -> Option<WinPath> {
        self.note(&format!("name {ending}"), &name.into()).unwrap();
        self.1.lock().unwrap().clone().map(|f| f.as_str().into())
    }
    fn local_time(&self, ticks: i64) -> i64 {
        ticks + 36_000_000_000
    }
    fn pick_folder(&self) -> Option<WinPath> {
        Some(WinPath::from(r"C:\Users\Sam\Videos"))
    }
}

struct Test {
    h: Harness<'static, App>,
    disk: Arc<Disk>,
    shell: Arc<FakeShell>,
    log: PathBuf,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.log.parent().unwrap());
    }
}

impl Test {
    fn new(theme: Theme) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("dsm-gui-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        Self::with_log(theme, std::env::temp_dir().join(name).join("actions.jsonl"))
    }

    fn with_log(theme: Theme, log: PathBuf) -> Self {
        let (disk, shell) = (Arc::new(Disk::sample()), Arc::new(FakeShell::default()));
        let system = System {
            disk: disk.clone(),
            shell: shell.clone(),
            remover: disk.clone(),
            contents: disk.clone(),
            bin: disk.clone(),
            writer: disk.clone(),
            fast: disk.clone(),
            places: Arc::new(Places {
                whole: vec![r"C:\Windows".into()],
                profiles: Some(r"C:\Users".into()),
                folders: Folders {
                    local: Some(r"C:\Users\Sam\AppData\Local".into()),
                    downloads: Some(r"C:\Users\Sam\Downloads".into()),
                    ..Default::default()
                },
                ..Default::default()
            }),
            log: Some(log.clone()),
        };
        let h = Harness::builder()
            .with_size(vec2(1360.0, 860.0))
            .with_theme(theme)
            .build_eframe(move |cc| App::new(&cc.egui_ctx, system));
        let mut t = Self { h, disk, shell, log };
        t.settle();
        t
    }

    fn scanned(theme: Theme) -> Self {
        let mut t = Self::new(theme);
        t.h.state_mut().scan(vec![WinPath::from(r"C:\")]);
        t.settle();
        t
    }

    /// Draws until background work is done and shown.
    fn settle(&mut self) {
        self.until("work to finish", |t| t.h.state().is_settled());
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        let mut stable = 0;
        while stable < 4 {
            assert!(start.elapsed() < Duration::from_secs(20), "waited too long for {what}");
            self.h.step();
            stable = if done(self) { stable + 1 } else { 0 };
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.step();
        self.settle();
    }

    fn row(&self, start: &str) -> Option<String> {
        self.h
            .query_all_by_label_contains(start)
            .next()
            .and_then(|n| n.accesskit_node().label().or(n.accesskit_node().value()))
    }

    fn picture(&mut self, name: &str) {
        if let Some(folder) = std::env::var_os("DSM_SCREENSHOTS") {
            let folder = std::path::PathBuf::from(folder);
            std::fs::create_dir_all(&folder).unwrap();
            self.h.render().unwrap().save(folder.join(format!("{name}.png"))).unwrap();
        }
    }
}

#[test]
fn start_screen_lists_drives_and_scans_one() {
    let mut t = Test::new(Theme::Light);
    assert!(t.h.query_by_label_contains("C:  System").is_some());
    assert!(t.h.query_by_label_contains("virtual drive").is_some(), "G: repeats the figures of C:");
    t.picture("start-light");
    let first = t.h.query_all_by_label("Scan").next().unwrap();
    first.click();
    t.until("the scan", |t| t.row("files in").is_some());
    t.settle();
    assert!(t.row("Users, ").is_some());
}

#[test]
fn both_themes_draw() {
    for (theme, name) in [(Theme::Light, "main-light"), (Theme::Dark, "main-dark")] {
        let mut t = Test::scanned(theme);
        t.click(&t.row("Users, ").unwrap());
        t.picture(name);
    }
}

#[test]
fn views_follow_the_selected_folder() {
    let mut t = Test::scanned(Theme::Light);
    assert!(t.h.query_by_label("File types in C:\\").is_some());
    t.click(&t.row("Windows, ").unwrap());
    assert!(t.h.query_by_label("File types in Windows").is_some());
    assert!(t.h.query_by_label("Largest files in Windows").is_some());
    assert!(t.row(".mp4, ").is_none());

    // Clicking a large file opens its folders in the tree, but keeps the lists.
    t.click(&t.row("Program Files, ").unwrap());
    let file = t.row(r"C:\Program Files\Game\level").unwrap();
    t.click(&file);
    assert!(t.h.query_by_label("Largest files in Program Files").is_some());
    let name = file.rsplit('\\').next().unwrap();
    assert!(t.h.query_by_label(name).is_some(), "{name} is not visible in the tree");
}

#[test]
fn type_and_search_filter_the_lists() {
    let mut t = Test::scanned(Theme::Dark);
    t.click(&t.row(".jpg, ").unwrap());
    assert!(t.row("184 matching files").is_some());
    t.picture("type-dark");
    t.click("Only .jpg \u{d7}");
    assert!(t.row("matching files").is_none());

    t.h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    t.h.step();
    t.h.input_mut().events.push(eframe::egui::Event::Text("*.zip".into()));
    t.settle();
    assert!(t.row("12 matching files").is_some());
    t.click("Clear filters");
    assert!(t.row("matching files").is_none());
}

#[test]
fn keyboard_moves_and_zooms() {
    let mut t = Test::scanned(Theme::Light);
    // The tree has the keyboard after a scan, with the drive selected.
    for key in [Key::ArrowDown, Key::ArrowRight, Key::ArrowDown] {
        t.h.key_press(key);
        t.h.step();
        t.settle();
    }
    assert!(t.h.query_by_label("File types in Sam").is_some());
    t.h.key_press(Key::Enter);
    t.h.step();
    t.settle();
    assert!(t.h.query_by_label(r"Treemap of C:\Users\Sam").is_some());
    t.h.key_press(Key::Backspace);
    t.h.step();
    t.settle();
    assert!(t.h.query_by_label(r"Treemap of C:\Users").is_some());
}

#[test]
fn menu_asks_windows_and_excludes() {
    let mut t = Test::scanned(Theme::Light);
    let open_menu = |t: &mut Test| {
        t.h.get_by_label(&t.row("Program Files, ").unwrap()).click_secondary();
        t.h.step();
        t.settle();
    };
    open_menu(&mut t);
    t.picture("menu-light");
    t.click("Properties");
    open_menu(&mut t);
    t.click("Show in Explorer");
    t.until("Explorer", |t| t.shell.0.lock().unwrap().len() == 2);
    let calls = t.shell.0.lock().unwrap().clone();
    assert_eq!(calls, [r"properties C:\Program Files", r"explorer C:\Program Files"]);

    open_menu(&mut t);
    t.click("Exclude");
    assert!(t.h.query_by_label("Program Files, 0 B").is_some(), "{:?}", t.row("Program Files, "));
    assert!(t.row(".pak, ").is_none());
}

#[test]
fn window_works_during_a_scan_and_stops_it() {
    let mut t = Test::new(Theme::Light);
    *t.disk.hold.lock().unwrap() = true;
    t.h.state_mut().scan(vec![WinPath::from(r"C:\")]);
    t.until("first results", |t| t.row("Users, ").is_some_and(|r| !r.ends_with(" 0 B")));
    t.h.get_by_label(&t.row("Users, ").unwrap()).click();
    t.until("types of the folder", |t| t.h.query_by_label("File types in Users").is_some());
    assert!(t.row("Reading: ").is_some());
    t.picture("scanning-light");
    t.h.get_by_label("Stop").click();
    t.until("the stop", |t| t.row("Stopped early").is_some());
    t.settle();
}

#[test]
fn rescan_of_a_folder_shows_changes() {
    let mut t = Test::scanned(Theme::Light);
    t.click(&t.row("Program Files, ").unwrap());
    t.disk.file(r"C:\Program Files\Game\new.iso", 90_000 * MB, 0);
    t.h.key_press(Key::F5);
    t.h.step();
    t.settle();
    assert!(t.row(".iso, ").is_some());
}

#[test]
fn chosen_folder_is_scanned() {
    let mut t = Test::new(Theme::Light);
    t.h.get_by_label("Choose a folder\u{2026}").click();
    t.until("the scan", |t| t.row(".mp4, ").is_some());
    t.settle();
    assert!(t.row(".dll, ").is_none());
}

impl Test {
    fn press(&mut self, key: Key) {
        self.h.key_press(key);
        self.h.step();
        self.settle();
    }

    /// Puts folders from the top level of the tree on the list and opens it.
    fn collect(&mut self, rows: &[&str]) {
        for r in rows {
            let row = self.row(r).unwrap();
            self.click(&row);
            self.press(Key::Delete);
        }
        self.click(&format!("Cleanup list ({})", rows.len()));
        self.until("the review", |t| t.row("Move to Recycle Bin").is_some());
    }
}

#[test]
fn cleanup_recycles_after_a_review() {
    for (theme, name) in [(Theme::Light, "cleanup-light"), (Theme::Dark, "cleanup-dark")] {
        let mut t = Test::scanned(theme);
        // A second item changes on the disk after the scan, so it must not be touched.
        t.disk.take(r"C:\hiberfil.sys");
        t.disk.file(r"C:\Temp\old.log", 5 * MB, 3);
        t.click(&t.row("Program Files, ").unwrap());
        t.press(Key::ArrowRight);
        t.collect(&["Game, ", "Editor, "]);
        t.disk.file(r"C:\Program Files\Editor\new.txt", 1, 0);
        assert!(t.row("2 items with 97 files").is_some());
        t.click("Contents of C:\\Program Files\\Game");
        t.picture(name);
        t.click("Move to Recycle Bin");
        t.until("the result", |t| t.row("Moved to the Recycle Bin: 1 item").is_some());
        t.settle();
        assert!(t.row(r"C:\Program Files\Editor: changed since the scan").is_some());
        t.picture(&format!("{name}-result"));
        t.click("Close");
        assert!(t.row("Game, ").is_none(), "the tree still shows the removed folder");
        assert!(t.row("Editor, ").is_some());
        assert_eq!(t.disk.bin.lock().unwrap().items, 1);
        let log = std::fs::read_to_string(&t.log).unwrap();
        assert_eq!(log.lines().filter(|l| l.contains("Game")).count(), 2, "{log}");
    }
}

#[test]
fn sizes_follow_a_cleanup_without_a_new_scan() {
    let mut t = Test::new(Theme::Light);
    t.disk.file(r"C:\$Recycle.Bin\S-1\desktop.ini", 129, 0);
    t.h.state_mut().scan(vec![WinPath::from(r"C:\")]);
    t.settle();
    let drive = t.row("not visible to the scan").unwrap();
    let small = t.row("$Recycle.Bin, ").unwrap();
    t.click(&t.row("Program Files, ").unwrap());
    t.press(Key::ArrowRight);
    t.collect(&["Game, ", "Editor, "]);
    // Somebody else deletes this one before the cleanup gets to it.
    t.disk.take(r"C:\Program Files\Editor");
    t.click("Move to Recycle Bin");
    t.until("the check", |t| t.row("Checked on the disk").is_some());
    assert!(t.row(r"C:\Program Files\Editor: changed since the scan").is_some());
    t.picture("sizes-light");
    t.click("Close");
    assert!(t.row("Game, ").is_none() && t.row("Editor, ").is_none());
    let full = t.row("$Recycle.Bin, ").unwrap();
    assert_ne!(full, small, "the Recycle Bin holds the folder now");
    // Less was found by the size of the other folder, so the figure is there again and differs.
    assert_ne!(t.row("not visible to the scan").unwrap(), drive);

    t.click("Recycle Bin");
    t.click("Empty C:\u{2026}");
    t.click("Empty now");
    t.until("the smaller bin", |t| t.row("$Recycle.Bin, ") == Some(small.clone()));
}

#[test]
fn permanent_delete_needs_a_second_confirmation() {
    let mut t = Test::scanned(Theme::Light);
    t.click(&t.row("Program Files, ").unwrap());
    *t.disk.in_use.lock().unwrap() = Some(r"C:\Program Files\Game\level 003.pak".into());
    t.press(Key::ArrowRight);
    t.collect(&["Game, "]);
    t.click("Delete permanently\u{2026}");
    assert!(t.disk.find(r"C:\Program Files\Game\level 001.pak").is_some());
    t.picture("delete-light");
    t.click("Cancel");
    t.click("Delete permanently\u{2026}");
    t.click("Delete 1 item permanently");
    t.until("the result", |t| t.row("Deleted permanently: 0 items").is_some());
    t.settle();
    assert!(t.row("removed except for 1 item").is_some());
    t.click("Close");
    // The folder was read again and now holds only the file in use.
    t.click(&t.row("Game, ").unwrap());
    assert!(t.row("Largest files in Game").is_some() && t.row("1 file, ").is_some());
    assert_eq!(*t.disk.bin.lock().unwrap(), BinInfo::default());
}

#[test]
fn protected_items_cannot_be_listed() {
    let mut t = Test::scanned(Theme::Light);
    for r in ["Windows, ", "Users, ", "pagefile.sys, "] {
        t.click(&t.row(r).unwrap());
        t.press(Key::Delete);
        assert!(t.row("protected system or program location").is_some(), "{r}");
        assert!(t.h.query_by_label("Cleanup list").is_some());
    }
}

#[test]
fn recycle_bin_is_shown_and_emptied_after_confirmation() {
    let mut t = Test::new(Theme::Light);
    *t.disk.bin.lock().unwrap() = BinInfo { size: 3000 * MB, items: 42 };
    t.click("Recycle Bin");
    assert!(t.row("42 items, 2.9 GB").is_some());
    t.click("Empty C:\u{2026}");
    assert_eq!(t.disk.bin.lock().unwrap().items, 42);
    t.picture("bin-light");
    t.click("Empty now");
    t.until("the empty bin", |t| t.row("42 items").is_none() && t.disk.bin.lock().unwrap().items == 0);
}

#[test]
fn interrupted_cleanup_is_reported_once() {
    let folder = std::env::temp_dir().join(format!("dsm-gui-test-{}-interrupted", std::process::id()));
    let path = folder.join("actions.jsonl");
    ActionLog::open(&path).unwrap().write(Kind::Delete, Event::Start, r"C:\half", 1, String::new()).unwrap();
    let mut t = Test::with_log(Theme::Light, path.clone());
    t.until("the notice", |t| t.row("The last cleanup was interrupted").is_some());
    assert!(t.row(r"C:\half").is_some());
    t.click("OK");
    assert!(dsm_core::log::unfinished(&path).unwrap().is_empty());
}

#[test]
fn duplicates_keep_one_copy() {
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut t = Test::scanned(theme);
        t.click("Free up space");
        t.picture(&format!("reclaim-{name}"));
        t.click("Search");
        t.until("the result", |t| t.row("Thesis (1).pdf: 3 copies, 5.0 MB each").is_some());
        t.click("The newest");
        t.picture(&format!("duplicates-{name}"));
        // The copies that go: two of each three, and one of each picture.
        assert!(t.row("7 copies selected").is_some(), "{:?}", t.row("selected"));

        // Selecting the copy that stays is refused.
        t.click(r"Select C:\Users\Sam\Desktop\Thesis (1).pdf");
        assert!(t.row("no other copy would stay").is_some());
        assert!(t.row("7 copies selected").is_some());

        t.click("Folders (1)");
        assert!(t.row("Prague backup: 2 copies, 7.0 MB each with 3 files").is_some());
        t.picture(&format!("duplicate-folders-{name}"));
        t.click("Files (5)");
        t.click("Cleanup list (7)");
        t.until("the review", |t| t.row("Move to Recycle Bin").is_some());
        t.picture(&format!("duplicates-review-{name}"));
        t.click("Move to Recycle Bin");
        t.until("the result", |t| t.row("Moved to the Recycle Bin: 7 items").is_some());
        t.settle();
        for (path, stays) in [
            (r"Desktop\Thesis (1).pdf", true),
            (r"Documents\Thesis.pdf", false),
            (r"Downloads\Thesis.pdf", false),
            (r"Music\Copy of Song.flac", true),
            (r"Music\Song.flac", false),
            (r"Desktop\Prague backup\Gate.jpg", true),
            (r"Pictures\Prague\Gate.jpg", false),
        ] {
            assert_eq!(t.disk.find(&format!(r"C:\Users\Sam\{path}")).is_some(), stays, "{path}");
        }
        t.click("Close");
        assert!(t.h.query_by_label("No duplicates of this kind.").is_some());
    }
}

#[test]
fn protected_folder_and_folder_rule() {
    let mut t = Test::scanned(Theme::Light);
    // The fake folder dialog always answers with this folder.
    t.disk.twins(2 * MB, &[(r"C:\Users\Sam\Videos\clip.mp4", 5), (r"C:\Users\Sam\Desktop\clip.mp4", 6)]);
    t.press(Key::F5);
    t.click("Free up space");
    t.click("Search");
    t.until("the result", |t| t.row("clip.mp4: 2 copies").is_some());
    t.click("Those in a folder\u{2026}");
    t.until("the choice", |t| t.row("1 copy selected").is_some());
    assert!(t.row("5 groups without a copy in that folder").is_some());
    t.click("Select none");
    t.click("Protect a folder\u{2026}");
    t.until("the protection", |t| t.row("C:\\Users\\Sam\\Videos \u{d7}").is_some());
    t.click(r"Select C:\Users\Sam\Videos\clip.mp4");
    assert!(t.row("in a folder whose copies you protected").is_some());
    assert!(t.row("0 copies selected").is_some());
}

#[test]
fn known_place_is_cleaned_after_confirmation() {
    let mut t = Test::scanned(Theme::Light);
    t.click("Free up space");
    // Temporary files come first.
    t.h.query_all_by_label("Clean\u{2026}").next().unwrap().click();
    t.h.step();
    t.settle();
    assert!(t.row("2 files, 60.0 MB").is_some());
    assert!(t.row("1 file from the last 24 hours").is_some());
    t.click("Delete permanently\u{2026}");
    t.picture("place-light");
    let temp = r"C:\Users\Sam\AppData\Local\Temp";
    assert!(t.disk.find(&format!(r"{temp}\setup1.tmp")).is_some());
    t.click("Delete 2 files permanently");
    t.until("the result", |t| t.row("Deleted permanently: 2 files, 60.0 MB").is_some());
    t.settle();
    t.click("Close");
    assert!(t.disk.find(&format!(r"{temp}\setup1.tmp")).is_none());
    assert!(t.disk.find(&format!(r"{temp}\setup3.tmp")).is_some());
    assert!(t.row("Nothing old enough to clean: Your temporary files").is_some());
}

#[test]
fn other_finds_go_to_the_cleanup_list() {
    let mut t = Test::scanned(Theme::Light);
    t.click("Free up space");
    // Cards: duplicates has no result yet, so the first "Show" is for old files.
    t.h.query_all_by_label("Show").nth(1).unwrap().click();
    t.h.step();
    t.settle();
    assert!(t.h.query_by_label("Old installers and archives").is_some());
    t.click("Select all");
    t.picture("downloads-light");
    assert!(t.row("Cleanup list (").is_some());
    t.click("Select none");
    assert!(t.h.query_by_label("Cleanup list").is_some());
    t.click("\u{2039} Back");
    t.h.query_all_by_label("Show").nth(2).unwrap().click();
    t.h.step();
    t.settle();
    assert!(t.row(r"C:\Users\Sam\Old project").is_some());
}

/// Puts the duplicates and one folder on the list, and opens the backup dialog.
fn ready_to_back_up(theme: Theme) -> Test {
    let mut t = Test::scanned(theme);
    for r in ["Users, ", "Sam, ", "Desktop, "] {
        t.click(&t.row(r).unwrap());
        t.press(Key::ArrowRight);
    }
    t.collect(&["Prague backup, ", "New folder, "]);
    t.click("Back up\u{2026}");
    t
}

const BACKED_UP: &str = r"C\Users\Sam\Desktop\Prague backup\Gate.jpg";
const GATE: &str = r"C:\Users\Sam\Desktop\Prague backup\Gate.jpg";

fn backup_folder(t: &Test) -> String {
    let folders = t.disk.folders.lock().unwrap();
    let name = folders[r"E:\"].iter().find(|i| i.0.starts_with("DiskSpaceMonitor backup ")).unwrap();
    format!(r"E:\{}", name.0)
}

#[test]
fn backup_moves_the_originals_and_restores_them() {
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut t = ready_to_back_up(theme);
        t.picture(&format!("backup-drives-{name}"));
        assert!(t.row("external drive").is_some() && t.row("same disk as the originals").is_some());
        t.click("E:  Backup stick");
        assert!(t.row("2 items with 4 files, 10.0 MB").is_some());
        t.picture(&format!("backup-ready-{name}"));
        t.click("Start backup");
        t.until("the backup", |t| t.row("Backed up and moved to the Recycle Bin: 2 items with 4 files").is_some());
        t.picture(&format!("backup-done-{name}"));
        let folder = backup_folder(&t);
        assert!(t.disk.find(GATE).is_none());
        assert!(t.disk.find(&format!(r"{folder}\{BACKED_UP}")).is_some());
        t.click("Close");
        assert!(t.row("Prague backup, ").is_none(), "the tree still shows the folder");
        assert!(t.h.query_by_label("Cleanup list").is_some(), "the list still has the items");

        t.click("Backups");
        t.picture(&format!("backups-{name}"));
        t.click(&folder);
        assert!(t.row("This backup is not finished").is_none());
        t.click(r"C:\Users\Sam\Desktop\New folder");
        t.picture(&format!("restore-{name}"));
        t.click("Restore");
        t.until("the files", |t| t.row("Restored: 3 files, 7.0 MB").is_some());
        t.settle();
        t.picture(&format!("restored-{name}"));
        t.click("Close");
        assert!(t.disk.find(GATE).is_some());
        assert!(t.row("Prague backup, ").is_some(), "the tree does not show the restored folder");
        assert!(t.row("New folder, ").is_none());
    }
}

#[test]
fn copy_only_and_delete_after_confirmation() {
    let mut t = ready_to_back_up(Theme::Light);
    t.click("E:  Backup stick");
    t.click("Delete the originals permanently");
    t.click("Start backup");
    assert!(t.disk.folders.lock().unwrap().get(r"E:\").is_none(), "nothing may start before the confirmation");
    t.picture("backup-delete-light");
    t.click("Cancel");
    t.click("Keep the originals, only copy");
    t.click("Start backup");
    t.until("the backup", |t| t.row("Backed up: 2 items with 4 files. The originals are still there").is_some());
    assert!(t.disk.find(GATE).is_some());
}

#[test]
fn full_drive_stops_and_the_backup_continues() {
    let mut t = ready_to_back_up(Theme::Light);
    t.click("E:  Backup stick");
    // Fills up in the second item.
    *t.disk.room.lock().unwrap() = Some(8 * MB as usize);
    t.click("Start backup");
    t.until("the stop", |t| t.row("because the drive is full").is_some());
    t.settle();
    assert!(t.row("1 item not finished").is_some());
    t.picture("backup-stopped-light");
    assert!(t.disk.find(GATE).is_none(), "the first item was complete");
    assert!(t.disk.find(r"C:\Users\Sam\Desktop\New folder\Song.flac").is_some());
    *t.disk.room.lock().unwrap() = None;
    t.click("Look at the rest\u{2026}");
    assert!(t.row("This backup is not finished: 1 item left").is_some());
    t.picture("backup-unfinished-light");
    t.click("Continue\u{2026}");
    assert!(t.row("Continues the backup in").is_some());
    t.click("Start backup");
    t.until("the backup", |t| t.row("Backed up and moved to the Recycle Bin: 1 item with 1 file").is_some());
    t.settle();
    assert!(t.disk.find(r"C:\Users\Sam\Desktop\New folder\Song.flac").is_none());
    t.click("Close");
    assert!(t.row("New folder, ").is_none());
}

#[test]
fn unusable_places_are_explained() {
    let mut t = Test::scanned(Theme::Light);
    for r in ["Users, ", "Sam, "] {
        t.click(&t.row(r).unwrap());
        t.press(Key::ArrowRight);
    }
    t.collect(&["Videos, "]);
    t.click("Back up\u{2026}");
    // The fake folder dialog answers with the folder that is to be backed up.
    t.click("Another folder\u{2026}");
    t.until("the check", |t| t.row("This folder is inside something you want to back up").is_some());
    t.click("C:  System");
    assert!(t.row("The copies would be on the same disk").is_some());
    t.picture("backup-same-disk-light");
    t.click("Close");
    t.click("Backups");
    assert!(t.row("No backup was found").is_some());
    t.click("Choose a folder with a backup\u{2026}");
    t.until("the answer", |t| t.row("no backup that this version can read").is_some() || t.row("not found").is_some());
}

#[test]
fn fast_scan_asks_first_and_shows_the_same() {
    let mut t = Test::scanned(Theme::Light);
    let standard = t.row("Users, ").unwrap();
    t.click("Drives");
    let ask = |t: &mut Test| t.h.query_all_by_label("Fast scan…").next().unwrap().click();
    // Neither the cloud drive nor any other mirror offers it.
    assert_eq!(t.h.query_all_by_label("Fast scan…").count(), 3);
    ask(&mut t);
    t.settle();
    assert!(t.row("Only a small helper").is_some());
    assert_eq!(t.disk.tables.load(Ordering::Relaxed), 0, "nothing happens before the user agrees");
    t.picture("fast-ask");
    t.click("Cancel");
    assert!(t.row("Only a small helper").is_none());

    ask(&mut t);
    t.settle();
    *t.disk.hold.lock().unwrap() = true;
    t.h.get_by_label("Continue").click();
    t.until("the progress", |t| t.row("Reading the file table: 1,234,567").is_some());
    t.picture("fast-reading");
    t.h.get_by_label("Cancel").click();
    t.until("the drives", |t| t.row("Reading the file table").is_none());
    t.settle();
    assert!(t.h.query_by_label("Scan selected drives").is_some());

    *t.disk.hold.lock().unwrap() = false;
    ask(&mut t);
    t.settle();
    t.click("Continue");
    assert_eq!(t.row("Users, "), Some(standard));
    assert!(t.row("standard scan").is_none());
    t.click("Rescan");
    assert_eq!(t.disk.tables.load(Ordering::Relaxed), 3, "a rescan is of the same kind");
}

#[test]
fn without_rights_the_standard_scan_runs() {
    let mut t = Test::new(Theme::Dark);
    *t.disk.declined.lock().unwrap() = true;
    t.h.query_all_by_label("Fast scan…").next().unwrap().click();
    t.settle();
    t.click("Continue");
    assert!(t.row("Users, ").is_some());
    assert!(t.row("administrator rights were not granted").is_some());
    t.picture("fast-declined");
}

#[test]
fn a_scan_is_saved_opened_and_compared() {
    let mut t = Test::scanned(Theme::Light);
    t.click("Saved scans");
    assert!(t.h.query_by_label("No saved scans yet").is_some());
    t.click("Save this scan");
    assert!(t.h.query_by_label("The scan is saved.").is_some());
    assert_eq!(t.h.query_all_by_label("Open scan").count(), 1);
    t.picture("scans");
    t.click("Close");

    // A film is new, one folder is gone, and one file grew.
    t.disk.file(r"C:\Users\Sam\Videos\Holiday 2026\Lake.mp4", 9000 * MB, 0);
    t.disk.take(r"C:\Users\Sam\Music");
    t.disk.take(r"C:\pagefile.sys");
    t.disk.file(r"C:\pagefile.sys", 4300 * MB, 0);
    t.click("Rescan");
    t.click("Saved scans");
    t.click("Compare");
    assert!(t.row("compared with").is_some());
    assert!(t.row("Users, +").is_some());
    let film = t.row(r"C:\Users\Sam\Videos\Holiday 2026\Lake.mp4, +8.8 GB");
    assert!(film.is_some(), "the list of files");
    for name in ["Users, +", "Sam, +", "Videos, +"] {
        t.h.get_by_label(&t.row(name).unwrap()).click();
        t.h.step();
        t.h.key_press(Key::ArrowRight);
        t.h.step();
    }
    assert!(t.row("Holiday 2026, +8.8 GB").is_some());
    t.picture("compare-light");
    t.click("What shrank");
    assert!(t.row("Music, \u{2212}").is_some());
    t.click("File size");
    assert!(t.row("compared with").is_some(), "the other size is compared too");
    t.click("\u{2039} Back");
    assert!(t.row("compared with").is_none());

    // An opened scan shows the old state and can only be looked at.
    t.click("Saved scans");
    t.click("Open scan");
    assert!(t.row("Saved scan from 20").is_some());
    for name in ["Users, ", "Sam, "] {
        t.click(&t.row(name).unwrap());
        t.h.key_press(Key::ArrowRight);
        t.h.step();
        t.settle();
    }
    assert!(t.row("Music, ").is_some());
    let list = t.row("Cleanup list").unwrap();
    t.click(&list);
    t.h.key_press(Key::Delete);
    t.h.step();
    t.settle();
    assert_eq!(t.row("Cleanup list").unwrap(), list);
    assert!(t.disk.find(r"C:\Users\Sam").is_some());
    t.picture("saved-scan");
    t.click("Rescan");
    assert!(t.row("Saved scan from").is_none());
}

#[test]
fn exports_never_replace_a_file() {
    let mut t = Test::scanned(Theme::Light);
    let folder = t.log.parent().unwrap().to_owned();
    std::fs::create_dir_all(&folder).unwrap();
    let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
    t.click("Saved scans");
    for (button, name) in [("Export all items (CSV)…", "all.csv"), ("Export summary (JSON)…", "sum.json")] {
        t.click(button);
        assert!(t.row("Exported to").is_none(), "nothing is written without a name");
        *t.shell.1.lock().unwrap() = Some(path(name));
        t.click(button);
        assert!(t.row("Exported to").is_some());
        let text = std::fs::read_to_string(path(name)).unwrap();
        assert!(text.contains("hiberfil.sys"));
        t.click(button);
        assert!(t.row("exists already and was not changed").is_some());
        assert_eq!(std::fs::read_to_string(path(name)).unwrap(), text);
        *t.shell.1.lock().unwrap() = None;
        t.click(button);
    }
    let asked = t.shell.0.lock().unwrap().clone();
    assert!(asked[0].starts_with("name csv C 20") && asked[0].ends_with(".csv"), "{asked:?}");
}

#[test]
fn settings_stay_until_the_next_start() {
    let log = {
        let mut t = Test::new(Theme::Light);
        t.click("File size");
        t.click("View");
        t.click("Theme: dark");
        t.click("View");
        t.click("Larger text (Ctrl +)");
        t.until("the settings", |t| t.log.with_file_name("settings.json").exists());
        let kept = std::env::temp_dir().join(format!("dsm-gui-settings-{}", std::process::id())).join("actions.jsonl");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let from = t.log.with_file_name("settings.json");
        let mut text = std::fs::read_to_string(from).unwrap();
        text = text.replace("\"exclusions\": []", "\"exclusions\": [\"*.iso\"]");
        std::fs::write(kept.with_file_name("settings.json"), text).unwrap();
        kept
    };
    let mut t = Test::with_log(Theme::Light, log);
    let ctx = t.h.ctx.clone();
    assert!((ctx.zoom_factor() - 1.1).abs() < 0.01);
    assert!(t.h.query_by_label("1 exclusion applies to every scan").is_some());
    t.picture("settings");
    // The test sets its own theme, so only the file shows that this one was kept.
    let path = t.log.with_file_name("settings.json");
    let now = Settings::load(&path).unwrap();
    assert_eq!((now.theme, now.size, now.exclusions.len()), (settings::Theme::Dark, SizeMode::Logical, 1));
    t.click("Size on disk");
    t.until("the settings", |_| {
        Settings::load(&path).is_ok_and(|s| s == Settings { size: SizeMode::Allocated, ..now.clone() })
    });

    // A damaged file is reported and not replaced without need.
    std::fs::write(&path, "{").unwrap();
    let again = Test::with_log(Theme::Light, t.log.clone());
    assert!(again.row("Read the settings did not work").is_some());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
}
