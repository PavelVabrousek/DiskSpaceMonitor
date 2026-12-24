//! Folders of this computer that must not be removed.

use crate::handle::{Handle, verbatim};
use dsm_core::path::WinPath;
use dsm_core::protect::{Folders, Places};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;
use windows::core::GUID;

fn known(id: &GUID) -> Option<WinPath> {
    // SAFETY: `id` is valid. The returned text is copied and then freed once.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = WinPath::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Some(path)
    }
}

/// The path, and its true location if a link leads there.
fn both(path: WinPath) -> Vec<WinPath> {
    let real = Handle::open(&verbatim(&path), FILE_READ_ATTRIBUTES.0, FILE_FLAG_BACKUP_SEMANTICS)
        .and_then(|h| h.real_path())
        .ok()
        .filter(|r| *r != path);
    std::iter::once(path).chain(real).collect()
}

pub fn places() -> Places {
    let mut whole: Vec<WinPath> = [FOLDERID_Windows, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
        .iter()
        .chain([&FOLDERID_ProgramFilesX64])
        .filter_map(known)
        .collect();
    // In case Windows does not answer.
    whole.extend([r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)"].map(WinPath::from));
    if let Some(data) = known(&FOLDERID_ProgramData) {
        whole.extend([data.join(b"Microsoft"), data.join(b"Package Cache")]);
    }
    if let Some(local) = known(&FOLDERID_LocalAppData) {
        // The action log is here.
        whole.push(local.join(b"DiskSpaceMonitor"));
        whole.push(local.join(br"Microsoft\WindowsApps"));
    }
    let mut itself: Vec<WinPath> = [
        FOLDERID_ProgramData,
        FOLDERID_LocalAppData,
        FOLDERID_LocalAppDataLow,
        FOLDERID_RoamingAppData,
        FOLDERID_Desktop,
        FOLDERID_Documents,
        FOLDERID_Downloads,
        FOLDERID_Pictures,
        FOLDERID_Music,
        FOLDERID_Videos,
        FOLDERID_SkyDrive,
        FOLDERID_Public,
    ]
    .iter()
    .filter_map(known)
    .collect();
    if let Ok(me) = std::env::current_exe() {
        itself.push(WinPath::from_wide(&me.as_os_str().encode_wide().collect::<Vec<_>>()));
    }
    whole = whole.into_iter().flat_map(both).collect();
    itself = itself.into_iter().flat_map(both).collect();
    whole.sort();
    whole.dedup();
    Places {
        whole,
        itself,
        profiles: known(&FOLDERID_UserProfiles).or_else(|| Some(r"C:\Users".into())),
        app_data: known(&FOLDERID_ProgramData).into_iter().collect(),
        folders: Folders {
            profile: known(&FOLDERID_Profile),
            local: known(&FOLDERID_LocalAppData),
            roaming: known(&FOLDERID_RoamingAppData),
            downloads: known(&FOLDERID_Downloads),
            program_data: known(&FOLDERID_ProgramData),
            windows: known(&FOLDERID_Windows),
        },
    }
}

/// Where the action log is kept.
pub fn log_path() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let local = known(&FOLDERID_LocalAppData)?;
    let folder = PathBuf::from(std::ffi::OsString::from_wide(&local.to_wide()));
    Some(dsm_core::log::default_path(&folder))
}
