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
    Content::new(handle, path)
}

impl Content {
    /// Fails for everything but an ordinary file.
    pub fn new(handle: Handle, path: &WinPath) -> Result<Self, SysError> {
        let fail = |e: windows::core::Error| error("open to compare", path, &e);
        // SAFETY: structure and class belong together according to the Windows documentation.
        let tag: FILE_ATTRIBUTE_TAG_INFO = unsafe { handle.info(FileAttributeTagInfo) }.map_err(fail)?;
        let e = RawEntry { attributes: tag.FileAttributes, reparse_tag: tag.ReparseTag, ..Default::default() };
        if e.is_dir() || e.is_link() || e.is_cloud_only() {
            // 50: not supported. It may have been an ordinary file when it was scanned.
            return Err(SysError { operation: "open to compare", path: path.to_string(), code: 50 });
        }
        Ok(Self { handle, path: path.clone() })
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }
}

/// Data streams that Windows, browsers and Dropbox add as marks. Losing them does no harm.
fn is_mark(name: &str) -> bool {
    // The first one is the ordinary contents.
    ["", "zone.identifier", "smartscreen"].contains(&name) || name.starts_with("com.dropbox.")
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

    fn has_extra_data(&self) -> Result<bool, SysError> {
        let mut memory = vec![0u64; 512];
        loop {
            let size = size_of_val(&memory[..]);
            // SAFETY: the memory is writable for `size` bytes and aligned for the structure.
            let r = unsafe {
                let at = memory.as_mut_ptr().cast();
                GetFileInformationByHandleEx(self.handle.raw(), FileStreamInfo, at, size as u32)
            };
            match r.map_err(|e| error("read data streams", &self.path, &e)) {
                Ok(()) => break,
                // 234: more data.
                Err(e) if matches!(e.code, 234 | 122 | 24) && size < 1 << 20 => memory.resize(memory.len() * 4, 0),
                // The file system has no streams.
                Err(e) if matches!(e.code, 1 | 38 | 50 | 87) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        let bytes: Vec<u8> = memory.iter().flat_map(|x| x.to_ne_bytes()).collect();
        Ok(stream_names(&bytes).iter().any(|n| !is_mark(n)))
    }
}

/// Names from a list of `FILE_STREAM_INFO`, without colons and type, in small letters.
fn stream_names(list: &[u8]) -> Vec<String> {
    let number =
        |at: usize| list.get(at..at + 4).and_then(|b| b.try_into().ok()).map_or(0, |b| u32::from_le_bytes(b) as usize);
    let mut names = Vec::new();
    let mut at = 0;
    loop {
        // Next entry, length of the name, two sizes of 8 bytes, name such as ":x:$DATA".
        let (next, length) = (number(at), number(at + 4));
        let name = list.get(at + 24..at + 24 + length).unwrap_or_default();
        let units: Vec<u16> = name.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let name = String::from_utf16_lossy(&units).to_lowercase();
        names.push(name.split(':').nth(1).unwrap_or_default().to_owned());
        if next == 0 {
            return names;
        }
        at += next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams() {
        let entry = |name: &str, last: bool| {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let size = (24 + name.len()).next_multiple_of(8);
            let mut b = (if last { 0 } else { size as u32 }).to_le_bytes().to_vec();
            b.extend((name.len() as u32).to_le_bytes());
            b.extend([0; 16]);
            b.extend(name);
            b.resize(size, 0);
            b
        };
        let list = [entry("::$DATA", false), entry(":Zone.Identifier:$DATA", false), entry(":mine:$DATA", true)];
        assert_eq!(stream_names(&list.concat()), ["", "zone.identifier", "mine"]);
        assert_eq!(stream_names(&[]), [""]);
        assert!(is_mark("") && is_mark("zone.identifier") && !is_mark("mine"));
    }
}
