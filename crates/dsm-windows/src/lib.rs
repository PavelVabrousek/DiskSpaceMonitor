//! Windows implementation of the interfaces in `dsm_core::platform`.
//!
//! All `unsafe` code of the project belongs in this crate, in small functions that state why
//! they are sound. Only `remove.rs` removes files, and only with a permit of the core. `write.rs`
//! creates new ones. `fast.rs` also runs with administrator rights, in a process that can only read.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

mod content;
mod dir;
mod fast;
mod handle;
mod places;
mod process;
mod remove;
mod shell;
pub use shell::show_error;
mod volume;
mod write;

pub use fast::{FileTables, help};
pub use places::{log_path, places};
pub use process::{cancel_on_ctrl_c, show_cloud_placeholders};

use dsm_core::cleanup::Permit;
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

impl ContentReader for Windows {
    fn open_content(&self, path: &WinPath, guard: Guard) -> Result<Box<dyn OpenContent + '_>, SysError> {
        Ok(Box::new(content::open(path, guard)?))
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

impl Remover for Windows {
    fn hold(&self, path: &WinPath, purpose: Purpose) -> Result<Box<dyn HeldItem + '_>, SysError> {
        Ok(Box::new(remove::hold(path, purpose)?))
    }
}

impl Writer for Windows {
    fn create_folder(&self, path: &WinPath) -> Result<bool, SysError> {
        write::create_folder(path)
    }

    fn create_part<'a>(&'a self, path: &WinPath) -> Result<Box<dyn NewFile<'a> + 'a>, SysError> {
        Ok(Box::new(write::create_part(path)?))
    }

    fn stamp_folder(&self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        write::stamp_folder(path, stamp)
    }

    fn append(&self, path: &WinPath, data: &[u8]) -> Result<(), SysError> {
        write::append(path, data)
    }

    fn open_direct(&self, path: &WinPath) -> Result<Box<dyn OpenContent + '_>, SysError> {
        Ok(Box::new(write::open_direct(path)?))
    }
}

impl RecycleBin for Windows {
    fn info(&self, root: &str) -> Result<BinInfo, SysError> {
        remove::bin_info(root)
    }

    fn empty(&self, root: &str, permit: &Permit) -> Result<(), SysError> {
        remove::empty_bin(root, permit)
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

    fn pick_new_file(&self, name: &str, ending: &str) -> Option<WinPath> {
        shell::pick_new_file(name, ending)
    }

    fn local_time(&self, ticks: i64) -> i64 {
        shell::local_time(ticks).unwrap_or(ticks)
    }

    fn storage_settings(&self) -> Result<(), SysError> {
        shell::open(&WinPath::from("ms-settings:storagesense"))
    }
}
