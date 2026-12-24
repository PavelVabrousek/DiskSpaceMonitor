//! Reading the contents of files. Nothing here can change a file.

use crate::handle::{Handle, error, verbatim};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};

pub struct Content {
    handle: Handle,
    path: WinPath,
}

pub fn open(path: &WinPath, guard: Guard) -> Result<Content, SysError> {
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_SEQUENTIAL_SCAN;
    let share = match guard {
        Guard::None => FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        Guard::Unchanged => FILE_SHARE_READ,
    };
    let fail = |e: windows::core::Error| error("open to compare", path, &e);
    let access = FILE_READ_ATTRIBUTES.0 | FILE_READ_DATA.0;
    let handle = Handle::open_shared(&verbatim(path), access, share, flags).map_err(fail)?;
    // SAFETY: structure and class belong together according to the Windows documentation.
    let tag: FILE_ATTRIBUTE_TAG_INFO = unsafe { handle.info(FileAttributeTagInfo) }.map_err(fail)?;
    let e = RawEntry { attributes: tag.FileAttributes, reparse_tag: tag.ReparseTag, ..Default::default() };
    if e.is_dir() || e.is_link() || e.is_cloud_only() {
        // 50: not supported. It may have been an ordinary file when it was scanned.
        return Err(SysError { operation: "open to compare", path: path.to_string(), code: 50 });
    }
    Ok(Content { handle, path: path.clone() })
}

impl OpenContent for Content {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        let fail = |e: windows::core::Error| error("read file information", &self.path, &e);
        // SAFETY: structure and class belong together according to the Windows documentation.
        let std: FILE_STANDARD_INFO = unsafe { self.handle.info(FileStandardInfo) }.map_err(fail)?;
        // SAFETY: as above.
        let basic: FILE_BASIC_INFO = unsafe { self.handle.info(FileBasicInfo) }.map_err(fail)?;
        // SAFETY: as above. Not every file system has IDs.
        let id: FILE_ID_INFO = unsafe { self.handle.info(FileIdInfo) }.unwrap_or_default();
        Ok(ContentFacts {
            logical: u64::try_from(std.EndOfFile).unwrap_or(0),
            modified: basic.LastWriteTime,
            file_id: u128::from_le_bytes(id.FileId.Identifier),
        })
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        let mut at = OVERLAPPED {
            Anonymous: OVERLAPPED_0 {
                Anonymous: OVERLAPPED_0_0 { Offset: offset as u32, OffsetHigh: (offset >> 32) as u32 },
            },
            ..Default::default()
        };
        let mut n = 0;
        // SAFETY: the handle is synchronous, so `buf`, `n` and `at` are used only during the call.
        let r = unsafe { ReadFile(self.handle.raw(), Some(buf), Some(&mut n), Some(&mut at)) };
        match r.map_err(|e| error("read file", &self.path, &e)) {
            Ok(()) => Ok(n as usize),
            // 38: the end of the file.
            Err(e) if e.code == 38 => Ok(0),
            Err(e) => Err(e),
        }
    }
}
