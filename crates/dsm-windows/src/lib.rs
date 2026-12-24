//! Windows implementation of the interfaces in `dsm_core::platform`.
//!
//! All `unsafe` code of the project belongs in this crate, in small functions that state why
//! they are sound. So far nothing here changes a file.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

mod dir;
mod handle;
mod process;
mod shell;
pub use shell::show_error;
mod volume;

pub use process::{cancel_on_ctrl_c, show_cloud_placeholders};

use dsm_core::path::WinPath;
use dsm_core::platform::*;

/// The real operating system.
#[derive(Clone, Copy, Debug, Default)]
pub struct Windows;

impl DirectoryReader for Windows {
    fn read_dir(&self, path: &WinPath, cancelled: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        dir::read_dir(path, cancelled, out)
    }
}

impl FileProbe for Windows {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError> {
        handle::probe(path)
    }
}

impl VolumeProvider for Windows {
    fn volumes(&self) -> Vec<VolumeInfo> {
        volume::volumes()
    }

    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        volume::resolve_root(path)
    }
}

impl Shell for Windows {
    fn open(&self, path: &WinPath) -> Result<(), SysError> {
        shell::open(path)
    }

    fn show_in_explorer(&self, path: &WinPath) -> Result<(), SysError> {
        shell::show_in_explorer(path)
    }

    fn properties(&self, path: &WinPath) -> Result<(), SysError> {
        shell::properties(path)
    }

    fn pick_folder(&self) -> Option<WinPath> {
        shell::pick_folder()
    }
}
