//! Runs the real window without a screen, on a made-up disk.
//!
//! Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_gui::App;
use eframe::egui::{Key, Modifiers, Theme, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::collections::BTreeMap;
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

    /// A small but realistic disk with many types of files.
    fn sample() -> Self {
        let d = Self::default();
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
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64 + 11_644_473_600;
        for (name, size, days) in self.folders.lock().unwrap().get(&path.to_string()).into_iter().flatten() {
            let start = out.names.len() as u32;
            out.names.extend_from_slice(name.as_bytes());
            out.entries.push(RawEntry {
                name: start..out.names.len() as u32,
                attributes: if size.is_none() { ATTR_DIRECTORY } else { 0 },
                reparse_tag: 0,
                logical: size.unwrap_or(0),
                allocated: size.unwrap_or(0).next_multiple_of(4096),
                modified: (now - days * 86400) * 10_000_000,
                file_id: 0,
            });
        }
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
}

impl Test {
    fn new(theme: Theme) -> Self {
        let (disk, shell) = (Arc::new(Disk::sample()), Arc::new(FakeShell::default()));
        let (d, s) = (disk.clone(), shell.clone());
        let h = Harness::builder()
            .with_size(vec2(1360.0, 860.0))
            .with_theme(theme)
            .build_eframe(move |cc| App::new(&cc.egui_ctx, d, s));
        let mut t = Self { h, disk, shell };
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
