//! Drives and scan starting points.

use crate::handle::{Handle, error, verbatim};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::PCWSTR;

fn until_nul(b: &[u16]) -> String {
    String::from_utf16_lossy(b.split(|u| *u == 0).next().unwrap_or_default())
}

/// All drives with a letter that are ready to use.
pub fn volumes() -> Vec<VolumeInfo> {
    // SAFETY: takes no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .filter_map(|i| volume_info(&format!("{}:\\", char::from(b'A' + i))).ok())
        .collect()
}

/// `root` must end with a backslash.
fn volume_info(root: &str) -> windows::core::Result<VolumeInfo> {
    let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let p = PCWSTR(wide.as_ptr());
    let (mut label, mut fs, mut serial) = ([0u16; 261], [0u16; 261], 0u32);
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: `p` ends with NUL, and every buffer is valid for its length during the calls.
    let kind = unsafe {
        GetVolumeInformationW(p, Some(&mut label), Some(&mut serial), None, None, Some(&mut fs))?;
        GetDiskFreeSpaceExW(p, None, Some(&mut total), Some(&mut free))?;
        GetDriveTypeW(p)
    };
    let kind = match kind {
        2 => DriveKind::Removable,
        3 => DriveKind::Fixed,
        4 => DriveKind::Network,
        5 => DriveKind::Optical,
        6 => DriveKind::RamDisk,
        _ => DriveKind::Unknown,
    };
    let (mut sectors, mut bytes) = (0, 0);
    // SAFETY: as above. If it fails, the size stays zero, which means unknown.
    let _ = unsafe { GetDiskFreeSpaceW(p, Some(&mut sectors), Some(&mut bytes), None, None) };
    let file_system = until_nul(&fs);
    let device = matches!(kind, DriveKind::Fixed | DriveKind::Removable).then(|| device_of(root)).flatten();
    Ok(VolumeInfo {
        root: root.to_owned(),
        label: until_nul(&label),
        kind,
        total,
        free,
        serial: long_serial(root).unwrap_or(u64::from(serial)),
        seek_penalty: device.as_ref().and_then(seek_penalty),
        file_table: (file_system == "NTFS").then(|| file_table(root, device.as_ref())).flatten(),
        file_system,
        cluster: u64::from(sectors) * u64::from(bytes),
        disk: device.as_ref().and_then(disk_number),
        external: kind == DriveKind::Removable || device.as_ref().is_some_and(is_external),
    })
}

/// The complete 64-bit serial number, which is less likely to repeat than the 32-bit one.
fn long_serial(root: &str) -> Option<u64> {
    let h = Handle::open(&verbatim(&root.into()), FILE_READ_ATTRIBUTES.0, FILE_FLAG_BACKUP_SEMANTICS).ok()?;
    // SAFETY: structure and class belong together according to the Windows documentation.
    let id: FILE_ID_INFO = unsafe { h.info(FileIdInfo) }.ok()?;
    Some(id.VolumeSerialNumber)
}

/// Opens the volume itself without any access to its data, which needs no special rights.
fn device_of(root: &str) -> Option<Handle> {
    let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let mut guid = [0u16; 64];
    // SAFETY: `wide` ends with NUL and `guid` is longer than the 50 units Windows needs.
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(wide.as_ptr()), &mut guid) }.ok()?;
    let mut name: Vec<u16> = guid.iter().copied().take_while(|u| *u != 0).collect();
    name.pop(); // with a final backslash it would be the root folder
    name.push(0);
    Handle::open(&name, 0, FILE_FLAGS_AND_ATTRIBUTES(0)).ok()
}

/// Sends a query that only returns data. Gives the number of bytes received.
pub fn query(h: &Handle, code: u32, input: &[u32], out: &mut [u64]) -> Option<usize> {
    let mut got = 0u32;
    // SAFETY: both buffers are valid for the lengths given, and the call is synchronous.
    unsafe {
        DeviceIoControl(
            h.raw(),
            code,
            (!input.is_empty()).then_some(input.as_ptr().cast()),
            size_of_val(input) as u32,
            Some(out.as_mut_ptr().cast()),
            size_of_val(out) as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()?;
    Some(got as usize)
}

fn seek_penalty(h: &Handle) -> Option<bool> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const SEEK_PENALTY_PROPERTY: u32 = 7;
    // Answer: version (4 bytes), size (4 bytes), yes or no (1 byte).
    let mut out = [0u64; 2];
    let got = query(h, IOCTL_STORAGE_QUERY_PROPERTY, &[SEEK_PENALTY_PROPERTY, 0, 0], &mut out)?;
    (got >= 9).then_some(out[1] & 0xFF != 0)
}

/// The number of the physical disk. Fails for a volume that spans several.
fn disk_number(h: &Handle) -> Option<u32> {
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    // Answer: device type, device number, partition number (4 bytes each).
    let mut out = [0u64; 2];
    let got = query(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out)?;
    (got >= 12).then_some((out[0] >> 32) as u32)
}

/// True for USB, FireWire and memory cards. Windows calls large USB drives "fixed".
fn is_external(h: &Handle) -> bool {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    // BusType is at byte 28 of STORAGE_DEVICE_DESCRIPTOR, and the property has number 0.
    let mut out = [0u64; 128];
    let got = query(h, IOCTL_STORAGE_QUERY_PROPERTY, &[0, 0, 0], &mut out).unwrap_or(0);
    got >= 32 && matches!(out[3] >> 32, 4 | 7 | 12 | 13)
}

fn file_table(root: &str, device: Option<&Handle>) -> Option<u64> {
    const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
    // MftValidDataLength is at byte 56 of NTFS_VOLUME_DATA_BUFFER.
    let ask = |h: &Handle| {
        let mut out = [0u64; 32];
        let got = query(h, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut out)?;
        (got >= 64).then_some(out[7])
    };
    device.and_then(ask).or_else(|| {
        let path = verbatim(&root.into());
        ask(&Handle::open(&path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_BACKUP_SEMANTICS).ok()?)
    })
}

pub fn resolve_root(path: &WinPath) -> Result<RootInfo, SysError> {
    let fail = |e: windows::core::Error| error("open folder", path, &e);
    let typed = std::ffi::OsString::from_wide(&path.to_wide());
    let full = std::path::absolute(&typed).map_err(|e| SysError {
        operation: "open folder",
        path: path.to_string(),
        code: e.raw_os_error().unwrap_or(0) as u32,
    })?;
    let full = WinPath::from_wide(&full.as_os_str().encode_wide().collect::<Vec<_>>());

    // The user chose this folder, so links in its path are followed, once and here only.
    let h = Handle::open(&verbatim(&full), FILE_READ_ATTRIBUTES.0, FILE_FLAG_BACKUP_SEMANTICS).map_err(fail)?;
    // SAFETY: structure and class belong together according to the Windows documentation.
    let basic: FILE_BASIC_INFO = unsafe { h.info(FileBasicInfo) }.map_err(fail)?;
    if basic.FileAttributes & ATTR_DIRECTORY == 0 {
        // 267: the directory name is invalid.
        return Err(SysError { operation: "open folder", path: path.to_string(), code: 267 });
    }
    let mut buf = vec![0u16; 32 * 1024];
    // SAFETY: `buf` is writable for its whole length.
    let len = unsafe { GetFinalPathNameByHandleW(h.raw(), &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) } as usize;
    let real = match buf.get(..len) {
        Some(units) if len > 0 => plain(units),
        _ => full,
    };

    let mut wide = real.to_wide();
    wide.push(0);
    let mut root = vec![0u16; 32 * 1024];
    // SAFETY: `wide` ends with NUL and `root` is writable for its whole length.
    unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root) }.map_err(fail)?;
    let mut root = until_nul(&root);
    if !root.ends_with('\\') {
        root.push('\\');
    }
    let volume = volume_info(&root).map_err(fail)?;
    let is_volume_root = real.to_string().trim_end_matches('\\').eq_ignore_ascii_case(root.trim_end_matches('\\'));
    // The final backslash matters: it opens the drive and not the folder it is mounted in.
    let path = if is_volume_root { WinPath::from(root.as_str()) } else { real };
    Ok(RootInfo { path, volume, is_volume_root })
}

/// Removes the `\\?\` prefix for display.
fn plain(units: &[u16]) -> WinPath {
    let starts = |s: &str| units.iter().copied().take(s.len()).eq(s.encode_utf16());
    if starts(r"\\?\UNC\") {
        let mut u: Vec<u16> = r"\\".encode_utf16().collect();
        u.extend_from_slice(&units[8..]);
        return WinPath::from_wide(&u);
    }
    WinPath::from_wide(if starts(r"\\?\") && units.get(5) == Some(&u16::from(b':')) { &units[4..] } else { units })
}
