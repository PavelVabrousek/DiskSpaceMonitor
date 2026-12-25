//! The DiskSpaceMonitor window.
//!
//! The interface only draws and sends requests. Scanning, sorting and layout run on other
//! threads, and the window never waits for the disk or for the tree to become free.
#![forbid(unsafe_code)]

mod app;
mod backup;
mod cleaning;
mod reclaim;
mod scans;
mod session;
mod style;
mod text;
mod views;
mod worker;

pub use app::{App, System};
pub use text::could_not_start;

/// The real operating system.
#[cfg(windows)]
pub fn windows_system() -> System {
    let os = std::sync::Arc::new(dsm_windows::Windows);
    System {
        disk: os.clone(),
        shell: os.clone(),
        remover: os.clone(),
        contents: os.clone(),
        bin: os.clone(),
        writer: os,
        fast: std::sync::Arc::new(dsm_windows::FileTables { helper: std::env::current_exe().ok() }),
        places: std::sync::Arc::new(dsm_windows::places()),
        log: dsm_windows::log_path(),
    }
}
