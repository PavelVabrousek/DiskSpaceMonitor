//! Writing backups and restored files. New files get a temporary name first. No function here
//! replaces or deletes anything else.

use crate::content::Content;
use crate::handle::{Handle, error, verbatim};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use std::mem::{offset_of, size_of};
use windows::Win32::Foundation::ERROR_DISK_FULL;
use windows::Win32::Storage::FileSystem::*;
use windows::core::PCWSTR;

const FOLDER: FILE_FLAGS_AND_ATTRIBUTES =
    FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0);

pub fn create_folder(path: &WinPath) -> Result<bool, SysError> {
    let p = verbatim(path);
    // SAFETY: `p` ends with NUL and outlives the call.
    match unsafe { CreateDirectoryW(PCWSTR(p.as_ptr()), None) } {
        Ok(()) => Ok(true),
        Err(e) => {
            let e = error("create folder", path, &e);
            // Drives answer "access denied" when asked to create their root folder.
            let is_dir = matches!(e.code, 5 | 183) && attributes(path).is_some_and(|a| a & ATTR_DIRECTORY != 0);
            if is_dir { Ok(false) } else { Err(e) }
        }
    }
}

fn attributes(path: &WinPath) -> Option<u32> {
    // Follows links, because a folder may well be reached through one.
    let h = Handle::open(&verbatim(path), FILE_READ_ATTRIBUTES.0, FILE_FLAG_BACKUP_SEMANTICS).ok()?;
    // SAFETY: structure and class belong together according to the Windows documentation.
    let basic: FILE_BASIC_INFO = unsafe { h.info(FileBasicInfo) }.ok()?;
    Some(basic.FileAttributes)
}

/// A temporary file that is being written.
pub struct Part {
    /// `None` after `finish`.
    handle: Option<Handle>,
    path: WinPath,
}

pub fn create_part(path: &WinPath) -> Result<Part, SysError> {
    let p = verbatim(path);
    let access = FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0;
    let create = || {
        let flags = FILE_FLAG_SEQUENTIAL_SCAN | FILE_FLAG_OPEN_REPARSE_POINT;
        Handle::create(&p, access, FILE_SHARE_MODE(0), CREATE_ALWAYS, flags)
    };
    let handle = create().or_else(|e| {
        // An interruption can leave a temporary file that is already marked read-only.
        // SAFETY: `p` ends with NUL and outlives the call.
        unsafe { SetFileAttributesW(PCWSTR(p.as_ptr()), FILE_ATTRIBUTE_NORMAL) }.map_err(|_| e)?;
        create()
    });
    let handle = handle.map_err(|e| error("create file", path, &e))?;
    Ok(Part { handle: Some(handle), path: path.clone() })
}

impl Drop for Part {
    fn drop(&mut self) {
        if let Some(h) = &self.handle {
            // If this fails, the next backup into the folder replaces the file.
            let _ = h.delete_on_close();
        }
    }
}

impl<'a> NewFile<'a> for Part {
    fn write(&mut self, data: &[u8]) -> Result<(), SysError> {
        let Some(h) = &self.handle else { return Ok(()) };
        h.write_all(data).map_err(|e| error("write file", &self.path, &e))
    }

    fn finish(mut self: Box<Self>) -> Result<Box<dyn WrittenFile + 'a>, SysError> {
        if let Some(h) = &self.handle {
            h.flush().map_err(|e| error("write file", &self.path, &e))?;
        }
        // Closed before it is opened again, so Windows forgets what it kept in memory.
        drop(self.handle.take());
        let access = FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0 | DELETE.0;
        Ok(Box::new(Written { file: Direct::open(&self.path, access, FILE_SHARE_READ)?, kept: false }))
    }
}

/// A file whose contents are read from the drive.
pub struct Direct {
    content: Content,
    /// Windows wants memory at a multiple of `STEP` for this.
    memory: Vec<u8>,
}

/// At least the sector size of every drive.
const STEP: usize = 4096;
const BLOCK: usize = 1 << 20;

impl Direct {
    fn open(path: &WinPath, access: u32, share: FILE_SHARE_MODE) -> Result<Self, SysError> {
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
        let p = verbatim(path);
        let handle = Handle::open_shared(&p, access, share, flags | FILE_FLAG_NO_BUFFERING)
            // 87: some network drives do not know this.
            .or_else(|e| match error("", path, &e).code {
                87 => Handle::open_shared(&p, access, share, flags),
                _ => Err(e),
            });
        let handle = handle.map_err(|e| error("open to check", path, &e))?;
        Ok(Self { content: Content::new(handle, path)?, memory: vec![0; BLOCK + 2 * STEP] })
    }
}

pub fn open_direct(path: &WinPath) -> Result<Direct, SysError> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    Direct::open(path, FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0, share)
}

impl OpenContent for Direct {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        self.content.facts()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        // Offset and length must be multiples of the sector size as well.
        let skip = (offset % STEP as u64) as usize;
        let want = buf.len().min(BLOCK);
        let start = self.memory.as_ptr().align_offset(STEP);
        let end = start + (skip + want).next_multiple_of(STEP);
        // The memory is large enough for both roundings.
        let Some(block) = self.memory.get_mut(start..end) else { return Ok(0) };
        let got = self.content.read_at(offset - skip as u64, block)?;
        let data = block.get(skip..got.min(skip + want)).unwrap_or_default();
        buf[..data.len()].copy_from_slice(data);
        Ok(data.len())
    }

    fn has_extra_data(&self) -> Result<bool, SysError> {
        self.content.has_extra_data()
    }
}

struct Written {
    file: Direct,
    kept: bool,
}

impl Drop for Written {
    fn drop(&mut self) {
        if !self.kept {
            // Read-only files cannot be deleted. Errors do no more harm than for `Part`.
            let _ = set_stamp(self.file.content.handle(), &Stamp::default());
            let _ = self.file.content.handle().delete_on_close();
        }
    }
}

impl OpenContent for Written {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        self.file.facts()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        self.file.read_at(offset, buf)
    }
    fn has_extra_data(&self) -> Result<bool, SysError> {
        self.file.has_extra_data()
    }
}

impl WrittenFile for Written {
    fn keep_as(&mut self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        let h = self.file.content.handle();
        set_stamp(h, stamp).map_err(|e| error("set date of file", path, &e))?;
        h.rename(path).map_err(|e| error("name file", path, &e))?;
        self.kept = true;
        Ok(())
    }
}

fn set_stamp(h: &Handle, s: &Stamp) -> windows::core::Result<()> {
    // Zero would leave the attributes as they are, so "normal" is written instead.
    let kept = s.attributes & Stamp::KEPT;
    let info = FILE_BASIC_INFO {
        CreationTime: s.created.max(0),
        LastWriteTime: s.modified.max(0),
        FileAttributes: if kept == 0 { FILE_ATTRIBUTE_NORMAL.0 } else { kept },
        ..Default::default()
    };
    // SAFETY: structure and class belong together according to the Windows documentation.
    unsafe { h.set_info(FileBasicInfo, &info) }
}

pub fn stamp_folder(path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
    let fail = |e: windows::core::Error| error("set date of folder", path, &e);
    let h = Handle::open(&verbatim(path), FILE_WRITE_ATTRIBUTES.0, FOLDER).map_err(fail)?;
    set_stamp(&h, stamp).map_err(fail)
}

pub fn append(path: &WinPath, data: &[u8]) -> Result<(), SysError> {
    let fail = |e: windows::core::Error| error("write file", path, &e);
    let access = FILE_APPEND_DATA.0 | SYNCHRONIZE.0;
    let flags = FILE_FLAG_OPEN_REPARSE_POINT;
    let h = Handle::create(&verbatim(path), access, FILE_SHARE_READ, OPEN_ALWAYS, flags).map_err(fail)?;
    h.write_all(data).and_then(|()| h.flush()).map_err(fail)
}

impl Handle {
    fn create(
        path: &[u16],
        access: u32,
        share: FILE_SHARE_MODE,
        how: FILE_CREATION_DISPOSITION,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
    ) -> windows::core::Result<Self> {
        debug_assert_eq!(path.last(), Some(&0));
        // SAFETY: `path` ends with NUL and outlives the call.
        let h = unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, share, None, how, flags, None) }?;
        // SAFETY: the handle is new, and only this value owns it.
        Ok(unsafe { Self::from_raw(h) })
    }

    fn write_all(&self, mut data: &[u8]) -> windows::core::Result<()> {
        while !data.is_empty() {
            let mut n = 0;
            let part = &data[..data.len().min(BLOCK)];
            // SAFETY: the handle is synchronous, so `part` and `n` are used only during the call.
            unsafe { WriteFile(self.raw(), Some(part), Some(&mut n), None) }?;
            if n == 0 {
                return Err(ERROR_DISK_FULL.to_hresult().into());
            }
            data = &data[(n as usize).min(data.len())..];
        }
        Ok(())
    }

    fn flush(&self) -> windows::core::Result<()> {
        // SAFETY: the handle is open.
        unsafe { FlushFileBuffers(self.raw()) }
    }

    fn delete_on_close(&self) -> windows::core::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: structure and class belong together according to the Windows documentation.
        unsafe { self.set_info(FileDispositionInfo, &info) }
    }

    /// Fails if the name exists.
    fn rename(&self, to: &WinPath) -> windows::core::Result<()> {
        let name = verbatim(to);
        let start = offset_of!(FILE_RENAME_INFO, FileName);
        let bytes = start + size_of::<u16>() * name.len();
        // `u64` gives the alignment the structure needs. Zeros mean: do not replace, no folder
        // handle.
        let mut memory = vec![0u64; bytes.max(size_of::<FILE_RENAME_INFO>()).div_ceil(8)];
        let info = memory.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: the memory is large enough for the structure with the whole name at its end,
        // aligned for it, and used by nobody else.
        unsafe {
            // The length does not count the final NUL.
            (*info).FileNameLength = (size_of::<u16>() * (name.len() - 1)) as u32;
            let at = (&raw mut (*info).FileName).cast::<u16>();
            std::ptr::copy_nonoverlapping(name.as_ptr(), at, name.len());
            SetFileInformationByHandle(self.raw(), FileRenameInfo, info.cast(), bytes as u32)
        }
    }
}
