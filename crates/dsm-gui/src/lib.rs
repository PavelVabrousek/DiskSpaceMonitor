//! The DiskSpaceMonitor window.
//!
//! The interface only draws and sends requests. Scanning, sorting and layout run on other
//! threads, and the window never waits for the disk or for the tree to become free.
#![forbid(unsafe_code)]

mod app;
mod session;
mod style;
mod text;
mod views;
mod worker;

pub use app::App;
pub use text::could_not_start;
