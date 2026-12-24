//! Measures the search for duplicates and known places on a real disk. It only reads, and
//! prints figures but no names.
//!
//! `cargo run --release -p dsm-windows --example find -- C:\Users 1000000`

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows::run()
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod windows {
    use dsm_core::cleanup::Tools;
    use dsm_core::cleanup::known::{Known, look};
    use dsm_core::duplicates::{Options, Search, SearchProgress};
    use dsm_core::export::format_size;
    use dsm_core::filter::TICKS_PER_DAY;
    use dsm_core::finds;
    use dsm_core::path::WinPath;
    use dsm_core::scan::{CancelToken, Scan, ScanOptions};
    use dsm_core::tree::{NodeId, SizeMode};
    use dsm_windows::Windows;
    use std::collections::BTreeMap;
    use std::sync::{Arc, PoisonError};
    use std::time::Instant;

    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        dsm_windows::show_cloud_placeholders();
        let mut args = std::env::args().skip(1);
        let folder = args.next().unwrap_or_else(|| r"C:\".into());
        let min_size = args.next().map_or(Ok(1 << 20), |a| a.parse())?;
        let places = dsm_windows::places();
        let cancel = CancelToken::default();

        let start = Instant::now();
        let folders = [WinPath::from(folder.as_str())];
        let scan = Scan::start(Arc::new(Windows), &folders, ScanOptions::default(), cancel.clone())?;
        let tree = scan.tree.clone();
        scan.wait()?;
        println!("scan: {:.1} s", start.elapsed().as_secs_f64());
        let t = tree.read().unwrap_or_else(PoisonError::into_inner);

        let start = Instant::now();
        let search = Search::new(&t, &places, &Options { min_size, app_data: false }, Vec::new());
        println!("prepare: {:.1} s, {} files have the size of another", start.elapsed().as_secs_f64(), search.files());
        let start = Instant::now();
        let progress = SearchProgress::default();
        if let Some(d) = search.run(&Windows, &progress, &cancel) {
            let read = progress.all_bytes.load(std::sync::atomic::Ordering::Relaxed);
            println!("compare: {:.1} s, last step read {}", start.elapsed().as_secs_f64(), format_size(read));
            for folders in [false, true] {
                let g = d.groups().iter().filter(|g| g.is_folder() == folders);
                let (n, copies) = g.fold((0, 0), |a, g| (a.0 + 1, a.1 + g.copies().len()));
                println!("groups of {}: {n} with {copies} copies", if folders { "folders" } else { "files" });
            }
            println!("can be freed: {}", format_size(d.wasted()));
            let mut why = BTreeMap::new();
            for (_, p) in &d.skipped {
                *why.entry(p.to_string().split(": ").next().unwrap_or_default().to_owned()).or_insert(0) += 1;
            }
            println!("not compared: {} {why:?}", d.skipped.len());
        }

        let start = Instant::now();
        let unix = std::time::UNIX_EPOCH.elapsed()?.as_secs() as i64;
        let now = (unix + 11_644_473_600) * 10_000_000;
        let show = |name: &str, v: Vec<NodeId>| {
            let size = v.iter().map(|n| t.size(*n, SizeMode::Allocated)).sum();
            println!("{name}: {}, {}", v.len(), format_size(size));
        };
        show(
            "large files older than a year",
            finds::old_large_files(&t, &places, 100 << 20, now - 365 * TICKS_PER_DAY),
        );
        show("old downloads", finds::old_downloads(&t, &places, now));
        show("empty folders", finds::empty_folders(&t, &places));
        println!("other finds: {:.1} s", start.elapsed().as_secs_f64());

        let start = Instant::now();
        let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
        for k in Known::all() {
            if let Some(m) = look(k, &tools, now, &cancel).filter(|m| m.exists) {
                let size = format_size(m.allocated);
                let state = m.problem.map_or(String::new(), |p| format!(", {p}"));
                println!("{k:?}: {} files, {size}, {} too new, {} not readable{state}", m.files, m.recent, m.unread);
            }
        }
        println!("known places: {:.1} s", start.elapsed().as_secs_f64());
        Ok(())
    }
}
