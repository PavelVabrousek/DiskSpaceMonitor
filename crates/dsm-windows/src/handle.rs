//! Opening files and folders without reading their contents.

use dsm_core::path::WinPath;
use dsm_core::platform::{ATTR_COMPRESSED, ATTR_SPARSE, FileFacts, SMALLEST_HIDDEN, SysError};
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::core::PCWSTR;

pub fn error(operation: &'static str, path: &WinPath, e: &windows::core::Error) -> SysError {
    let hr = e.code().0 as u32;
    // Win32 errors are wrapped as 0x8007xxxx; show the plain number people can look up.
    let code = if hr >> 16 == 0x8007 { hr & 0xFFFF } else { hr };
    SysError { operation, path: path.to_string(), code }
}

/// The path with the `\\?\` prefix, which lifts the 260 character limit, and a final NUL.
pub fn verbatim(path: &WinPath) -> Vec<u16> {
    let wide = path.to_wide();
    let starts = |s: &str| wide.iter().copied().take(s.len()).eq(s.encode_utf16());
    let (prefix, skip) = if starts(r"\\?\") || starts(r"\\.\") {
        ("", 0)
    } else if starts(r"\\") {
        (r"\\?\UNC\", 2)
    } else {
        (r"\\?\", 0)
    };
    prefix.encode_utf16().chain(wide.into_iter().skip(skip)).chain([0]).collect()
}

/// An open handle that closes itself.
pub struct Handle(HANDLE);

// SAFETY: Windows lets any thread use a handle, and closing needs the only owner.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `Handle::open`, and nothing else closes it.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Handle {
    /// Opens an existing item while others may still read, write, rename or delete it.
    pub fn open(path: &[u16], access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> windows::core::Result<Self> {
        Self::open_shared(path, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, flags)
    }

    /// `share` says what other programs may do while the item is open.
    pub fn open_shared(
        path: &[u16],
        access: u32,
        share: FILE_SHARE_MODE,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
    ) -> windows::core::Result<Self> {
        debug_assert_eq!(path.last(), Some(&0));
        // SAFETY: `path` ends with NUL and outlives the call.
        let h = unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, share, None, OPEN_EXISTING, flags, None) }?;
        Ok(Self(h))
    }

    /// # Safety
    /// The handle must be open, and nothing else may close it.
    pub unsafe fn from_raw(h: HANDLE) -> Self {
        Self(h)
    }

    /// Writes one fixed-size information structure.
    ///
    /// # Safety
    /// `T` must be the structure Windows documents for `class`.
    pub unsafe fn set_info<T>(&self, class: FILE_INFO_BY_HANDLE_CLASS, value: &T) -> windows::core::Result<()> {
        // SAFETY: the pointer and the size describe `value`; the caller guarantees the type.
        unsafe { SetFileInformationByHandle(self.0, class, (&raw const *value).cast(), size_of::<T>() as u32) }
    }

    /// Attributes and reparse tag.
    pub fn kind(&self) -> windows::core::Result<(u32, u32)> {
        // SAFETY: structure and class belong together according to the Windows documentation.
        let r: windows::core::Result<FILE_ATTRIBUTE_TAG_INFO> = unsafe { self.info(FileAttributeTagInfo) };
        r.map(|t| (t.FileAttributes, t.ReparseTag)).or_else(|_| {
            // FAT drives refuse this question, because they have no reparse points.
            // SAFETY: as above.
            let basic: FILE_BASIC_INFO = unsafe { self.info(FileBasicInfo) }?;
            Ok((basic.FileAttributes, 0))
        })
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }

    /// The location without links and short names, and without the `\\\\?\\` prefix.
    pub fn real_path(&self) -> windows::core::Result<WinPath> {
        let mut buf = vec![0u16; 1024];
        loop {
            // SAFETY: the buffer is writable, and the call gets its length.
            let n = unsafe { GetFinalPathNameByHandleW(self.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
            if n == 0 {
                return Err(windows::core::Error::from_thread());
            }
            if n < buf.len() {
                let p = WinPath::from_wide(&buf[..n]);
                let b = p.as_bytes();
                return Ok(if let Some(share) = b.strip_prefix(br"\\?\UNC\") {
                    WinPath::from_bytes([br"\\", share].concat())
                } else {
                    WinPath::from_bytes(b.strip_prefix(br"\\?\").unwrap_or(b).to_vec())
                });
            }
            buf.resize(n + 1, 0);
        }
    }

    /// Reads one fixed-size information structure.
    ///
    /// # Safety
    /// `T` must be the structure Windows documents for `class`, and valid for any bytes.
    pub unsafe fn info<T: Default>(&self, class: FILE_INFO_BY_HANDLE_CLASS) -> windows::core::Result<T> {
        let mut value = T::default();
        // SAFETY: `value` is writable and exactly `size_of::<T>()` bytes; the caller
        // guarantees that the type fits the class.
        unsafe {
            GetFileInformationByHandleEx(self.0, class, (&raw mut value).cast(), size_of::<T>() as u32)?;
        }
        Ok(value)
    }
}

/// Reads the facts of one file. Links are not followed and nothing is downloaded.
pub fn probe(path: &WinPath) -> Result<FileFacts, SysError> {
    let fail = |e: windows::core::Error| error("read file information", path, &e);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
    let h = Handle::open(&verbatim(path), FILE_READ_ATTRIBUTES.0, flags).map_err(fail)?;
    // SAFETY: structure and class belong together according to the Windows documentation.
    let std: FILE_STANDARD_INFO = unsafe { h.info(FileStandardInfo) }.map_err(fail)?;
    // SAFETY: as above.
    let basic: FILE_BASIC_INFO = unsafe { h.info(FileBasicInfo) }.map_err(fail)?;
    let mut allocated = std.AllocationSize;
    // Files that Windows compressed for itself ("CompactOS") look normal but claim to use no
    // space at all. Tiny files are different: their contents are stored inside the file table.
    let hidden = allocated == 0 && std.EndOfFile >= SMALLEST_HIDDEN as i64;
    if hidden || basic.FileAttributes & (ATTR_SPARSE | ATTR_COMPRESSED) != 0 {
        // SAFETY: as above.
        let c: FILE_COMPRESSION_INFO = unsafe { h.info(FileCompressionInfo) }.map_err(fail)?;
        allocated = c.CompressedFileSize;
    }
    Ok(FileFacts {
        logical: u64::try_from(std.EndOfFile).unwrap_or(0),
        allocated: u64::try_from(allocated).unwrap_or(0),
        links: std.NumberOfLinks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        let v = |s: &str| String::from_utf16(&verbatim(&s.into())).unwrap();
        assert_eq!(v(r"C:\a"), "\\\\?\\C:\\a\0");
        assert_eq!(v(r"\\server\share\a"), "\\\\?\\UNC\\server\\share\\a\0");
        assert_eq!(v(r"\\?\C:\a"), "\\\\?\\C:\\a\0");
    }
}
