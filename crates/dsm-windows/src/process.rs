//! Settings of this process.

use dsm_core::scan::CancelToken;
use std::sync::OnceLock;
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{BOOL, s, w};

/// Asks Windows to show online-only files as what they are. Some programs see them as
/// normal files otherwise. Call once at start. Returns false if Windows refused.
pub fn show_cloud_placeholders() -> bool {
    const EXPOSE_PLACEHOLDERS: i8 = 2;
    // SAFETY: the names are valid; ntdll is loaded in every process and never unloaded.
    let f = unsafe {
        GetModuleHandleW(w!("ntdll.dll"))
            .ok()
            .and_then(|m| GetProcAddress(m, s!("RtlSetProcessPlaceholderCompatibilityMode")))
    };
    let Some(f) = f else { return false };
    // SAFETY: the documented signature is `CHAR NTAPI f(CHAR Mode)`.
    let f: unsafe extern "system" fn(i8) -> i8 = unsafe { std::mem::transmute(f) };
    // SAFETY: any mode value is accepted; a negative result reports an error.
    unsafe { f(EXPOSE_PLACEHOLDERS) >= 0 }
}

static ON_CTRL_C: OnceLock<CancelToken> = OnceLock::new();

/// Makes Ctrl+C cancel the job instead of ending the program. A second Ctrl+C ends it.
pub fn cancel_on_ctrl_c(token: CancelToken) {
    unsafe extern "system" fn handler(_: u32) -> BOOL {
        match ON_CTRL_C.get() {
            Some(t) if !t.is_cancelled() => {
                t.cancel();
                true.into()
            }
            _ => false.into(),
        }
    }
    if ON_CTRL_C.set(token).is_ok() {
        // SAFETY: `handler` lives as long as the program and only touches an atomic value.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(handler), true);
        }
    }
}
