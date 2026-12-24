//! Runs the real window without a screen, on a made-up disk.
//!
//! Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use dsm_core::cleanup::Permit;
use dsm_core::log::{ActionLog, Event, Kind};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::Places;
use dsm_gui::{App, System};
use eframe::egui::{Key, Modifiers, Theme, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
            });
        }
        Ok(())
    }
}

struct Held<'a>(&'a Disk, String, ItemFacts);

impl HeldItem for Held<'_> {
    fn facts(&self) -> &ItemFacts {
        &self.2
    }
    fn recycle(&self, _: &Permit) -> Result<(), RecycleError> {
        let size = self.0.take(&self.1);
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
        };
        Ok(Box::new(Held(self, p, facts)))
    }
}

impl RecycleBin for Disk {
    fn info(&self, root: &str) -> Result<BinInfo, SysError> {
        Ok(if root == r"C:\" { *self.bin.lock().unwrap() } else { BinInfo::default() })
    }
    fn empty(&self, root: &str, _: &Permit) -> Result<(), SysError> {
        assert_eq!(root, r"C:\");
        *self.bin.lock().unwrap() = BinInfo::default();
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
        };
        vec![drive(r"C:\", "System", 96, 18), drive(r"D:\", "Photos", 2000, 1240), drive(r"G:\", "Cloud", 96, 18)]
    }
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        let volume = self.volumes().into_iter().find(|v| path.to_string().starts_with(&v.root)).unwrap();
        Ok(RootInfo { path: path.clone(), is_volume_root: volume.root == path.to_string(), volume })
    }
}

/// Remembers what the window asked Windows to do.
#[derive(Default)]
struct FakeShell(Mutex<Vec<String>>);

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
            bin: disk.clone(),
            places: Arc::new(Places {
                whole: vec![r"C:\Windows".into()],
                itself: Vec::new(),
                profiles: Some(r"C:\Users".into()),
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
    assert!(t.row("180 matching files").is_some());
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
