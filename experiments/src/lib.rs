//! Shared helpers for the throwaway experiments. Windows only.
#![cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use windows::Win32::System::{
    ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
    Threading::GetCurrentProcess,
};

pub fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Peak working set of this process in megabytes.
pub fn peak_mb() -> f64 {
    let mut c = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of_val(&c) as u32;
    // SAFETY: `c` is a valid, correctly sized structure for the whole call.
    unsafe {
        let _ = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size);
    }
    c.PeakWorkingSetSize as f64 / 1048576.0
}
