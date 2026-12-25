//! Opening other programs at the user's request.

use crate::handle::error;
use dsm_core::path::WinPath;
use dsm_core::platform::SysError;
use windows::Win32::Foundation::{FILETIME, HWND};
use windows::Win32::System::Com::*;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, ITEMIDLIST};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL};
use windows::core::{PCWSTR, w};

/// Shell functions do not accept the `\\?\` prefix, so this is the plain path with a NUL.
pub fn text(path: &WinPath) -> Vec<u16> {
    let mut v = path.to_wide();
    v.push(0);
    v
}

/// Runs `work` on a new thread that is set up for the shell. Other programs can take long to
/// answer, and the window must not wait for them.
pub fn on_shell_thread<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            // SAFETY: the first COM call on this new thread.
            let ready = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
            let result = work();
            if ready {
                // SAFETY: matches the successful call above; `work` has dropped its objects.
                unsafe { CoUninitialize() };
            }
            result
        })
        .join()
        .ok()
    })
}

fn stopped(operation: &'static str, path: &WinPath) -> SysError {
    SysError { operation, path: path.to_string(), code: 0 }
}

/// A message for problems that happen before there is a window.
pub fn show_error(message: &str) {
    let m: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // SAFETY: both texts end with NUL and outlive the call.
    unsafe { MessageBoxW(None, PCWSTR(m.as_ptr()), w!("DiskSpaceMonitor"), MB_OK | MB_ICONERROR) };
}

pub fn open(path: &WinPath) -> Result<(), SysError> {
    let p = text(path);
    let code = on_shell_thread(|| {
        // SAFETY: both texts end with NUL and outlive the call.
        unsafe { ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL) }.0 as usize
    });
    match code {
        // Values up to 32 are errors according to the documentation.
        Some(c) if c > 32 => Ok(()),
        Some(c) => Err(SysError { operation: "open", path: path.to_string(), code: c as u32 }),
        None => Err(stopped("open", path)),
    }
}

pub fn show_in_explorer(path: &WinPath) -> Result<(), SysError> {
    let p = text(path);
    on_shell_thread(|| {
        let mut item: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `p` ends with NUL. On success `item` belongs to us and is freed once.
        unsafe {
            SHParseDisplayName(PCWSTR(p.as_ptr()), None, &mut item, 0, None)?;
            let r = SHOpenFolderAndSelectItems(item, None, 0);
            CoTaskMemFree(Some(item.cast()));
            r
        }
    })
    .ok_or_else(|| stopped("show in Explorer", path))?
    .map_err(|e| error("show in Explorer", path, &e))
}

/// Must run on a thread with a message loop, because the dialog lives on that thread.
pub fn properties(path: &WinPath) -> Result<(), SysError> {
    let p = text(path);
    // SAFETY: `p` ends with NUL and outlives the call.
    let shown = unsafe { SHObjectProperties(None::<HWND>, SHOP_FILEPATH, PCWSTR(p.as_ptr()), PCWSTR::null()) };
    if shown.as_bool() { Ok(()) } else { Err(stopped("show properties", path)) }
}

pub fn pick_folder() -> Option<WinPath> {
    on_shell_thread(|| {
        // SAFETY: COM is ready on this thread. The returned text is copied before it is freed.
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST).ok()?;
            dialog.Show(None).ok()?;
            let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = WinPath::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0.cast()));
            Some(path)
        }
    })
    .flatten()
}

/// Only asks for a name. The dialog must not offer to replace a file, because this app never
/// does that.
pub fn pick_new_file(name: &str, ending: &str) -> Option<WinPath> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (name, ending, pattern) = (wide(name), wide(ending), wide(&format!("*.{ending}")));
    on_shell_thread(|| {
        // SAFETY: COM is ready on this thread. All texts end with NUL and outlive the dialog. The
        // returned text is copied before it is freed.
        unsafe {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
            dialog.SetOptions(FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOREADONLYRETURN).ok()?;
            let kind = COMDLG_FILTERSPEC { pszName: PCWSTR(pattern.as_ptr()), pszSpec: PCWSTR(pattern.as_ptr()) };
            dialog.SetFileTypes(&[kind]).ok()?;
            dialog.SetDefaultExtension(PCWSTR(ending.as_ptr())).ok()?;
            dialog.SetFileName(PCWSTR(name.as_ptr())).ok()?;
            dialog.Show(None).ok()?;
            let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = WinPath::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0.cast()));
            Some(path)
        }
    })
    .flatten()
}

/// Uses the rules for summer time of that day, not of today.
pub fn local_time(ticks: i64) -> Option<i64> {
    let t = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local, mut out) = (Default::default(), Default::default(), FILETIME::default());
    // SAFETY: all pointers lead to local values. No time zone means the current one.
    unsafe {
        FileTimeToSystemTime(&t, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut out).ok()?;
    }
    Some(i64::from(out.dwHighDateTime) << 32 | i64::from(out.dwLowDateTime))
}
