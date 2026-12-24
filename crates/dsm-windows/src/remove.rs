//! Moving items to the Recycle Bin and deleting them. Every function here needs a `Permit`,
//! which only the cleanup code of the core can create after its checks.

use crate::handle::{Handle, error, verbatim};
use crate::shell::{on_shell_thread, text};
use dsm_core::cleanup::Permit;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use std::mem::size_of;
use std::sync::{Arc, Mutex, PoisonError};
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, PCWSTR, Ref, Result as WinResult, implement};

pub struct Held {
    handle: Handle,
    path: WinPath,
    facts: ItemFacts,
    /// Keeps the folder around the item from being renamed meanwhile.
    _parent: Option<Handle>,
}

pub fn hold(path: &WinPath, purpose: Purpose) -> Result<Held, SysError> {
    let fail = |e: windows::core::Error| error("open for cleanup", path, &e);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
    let readers = FILE_SHARE_READ | FILE_SHARE_DELETE;
    let (access, share) = match purpose {
        Purpose::Look => (FILE_READ_ATTRIBUTES.0, readers | FILE_SHARE_WRITE),
        // Reading data (or listing, for a folder) is what makes Windows apply the sharing rules.
        Purpose::Recycle => (FILE_READ_ATTRIBUTES.0 | FILE_READ_DATA.0, readers),
        Purpose::Delete => (FILE_READ_ATTRIBUTES.0 | DELETE.0, readers),
    };
    let handle = Handle::open_shared(&verbatim(path), access, share, flags).map_err(fail)?;
    let facts = facts(&handle, path)?;
    let parent = (purpose == Purpose::Recycle).then(|| parent(&facts.real_path)).flatten().and_then(|p| {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        // Without this the item is still protected itself, so a refusal is not an error.
        Handle::open_shared(&verbatim(&p), FILE_LIST_DIRECTORY.0, share, flags).ok()
    });
    Ok(Held { handle, path: path.clone(), facts, _parent: parent })
}

fn parent(path: &WinPath) -> Option<WinPath> {
    let b = path.as_bytes();
    let at = b.iter().rposition(|c| *c == b'\\')?;
    // `C:\` keeps its separator.
    let end = if at == 2 && b.get(1) == Some(&b':') { 3 } else { at };
    Some(WinPath::from_bytes(b[..end].to_vec()))
}

fn facts(h: &Handle, path: &WinPath) -> Result<ItemFacts, SysError> {
    let fail = |e: windows::core::Error| error("read file information", path, &e);
    // SAFETY: structure and class belong together according to the Windows documentation.
    let std: FILE_STANDARD_INFO = unsafe { h.info(FileStandardInfo) }.map_err(fail)?;
    // SAFETY: as above.
    let basic: FILE_BASIC_INFO = unsafe { h.info(FileBasicInfo) }.map_err(fail)?;
    // SAFETY: as above.
    let tag: FILE_ATTRIBUTE_TAG_INFO = unsafe { h.info(FileAttributeTagInfo) }.map_err(fail)?;
    // Not every file system has IDs. The other facts are compared in any case.
    // SAFETY: as above.
    let id: FILE_ID_INFO = unsafe { h.info(FileIdInfo) }.unwrap_or_default();
    Ok(ItemFacts {
        real_path: h.real_path().map_err(fail)?,
        attributes: basic.FileAttributes,
        reparse_tag: tag.ReparseTag,
        logical: u64::try_from(std.EndOfFile).unwrap_or(0),
        modified: basic.LastWriteTime,
        file_id: u128::from_le_bytes(id.FileId.Identifier),
        links: std.NumberOfLinks,
        touched: basic.CreationTime.max(basic.LastWriteTime).max(basic.ChangeTime),
    })
}

impl HeldItem for Held {
    fn facts(&self) -> &ItemFacts {
        &self.facts
    }

    fn recycle(&self, _: &Permit) -> Result<(), RecycleError> {
        recycle(&self.facts.real_path)
    }

    fn delete(&self, _: &Permit) -> Result<(), SysError> {
        let fail = |e: windows::core::Error| error("delete", &self.path, &e);
        let new = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0
                    | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                    | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
            ),
        };
        // SAFETY: the structure belongs to the class, and the size is its size.
        let r = unsafe {
            SetFileInformationByHandle(
                self.handle.raw(),
                FileDispositionInfoEx,
                (&raw const new).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        let Err(e) = r else { return Ok(()) };
        let e = fail(e);
        // Only NTFS on newer Windows knows the call above.
        if !matches!(e.code, 1 | 50 | 87) {
            return Err(e);
        }
        let old = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: as above.
        unsafe {
            SetFileInformationByHandle(
                self.handle.raw(),
                FileDispositionInfo,
                (&raw const old).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .map_err(fail)
    }
}

#[derive(Clone, Copy, Default)]
struct Seen {
    refused: bool,
    result: Option<HRESULT>,
}

/// Stops the operation unless Windows says it will use the Recycle Bin.
#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Mutex<Seen>>);

fn look(seen: &Mutex<Seen>, f: impl FnOnce(&mut Seen)) -> Seen {
    let mut s = seen.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut s);
    *s
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> WinResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 != 0 {
            return Ok(());
        }
        look(&self.0, |s| s.refused = true);
        Err(E_ABORT.into())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, hr: HRESULT, _: Ref<IShellItem>) -> WinResult<()> {
        look(&self.0, |s| s.result = Some(hr));
        Ok(())
    }

    // The rest is not used for deleting.
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> WinResult<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

fn recycle(path: &WinPath) -> Result<(), RecycleError> {
    const NAME: &str = "move to Recycle Bin";
    let p = text(path);
    let done = on_shell_thread(|| {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let run = || -> WinResult<()> {
            // SAFETY: COM is ready on this thread, and `p` ends with NUL and outlives the calls.
            unsafe {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                // If Windows finds out late that an item does not fit into the Recycle Bin, it
                // asks the user itself (WANTNUKEWARNING). It never deletes without a question.
                op.SetOperationFlags(
                    FOF_NOCONFIRMATION
                        | FOF_SILENT
                        | FOF_NOERRORUI
                        | FOF_WANTNUKEWARNING
                        | FOF_NO_CONNECTED_ELEMENTS
                        | FOFX_RECYCLEONDELETE
                        | FOFX_ADDUNDORECORD
                        | FOFX_EARLYFAILURE,
                )?;
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None)?;
                let sink: IFileOperationProgressSink = Sink(seen.clone()).into();
                op.DeleteItem(&item, &sink)?;
                op.PerformOperations()
            }
        };
        let r = run();
        (look(&seen, |_| ()), r)
    });
    let failed = |code| RecycleError::System(SysError { operation: NAME, path: path.to_string(), code });
    match done {
        None => Err(failed(0)),
        Some((Seen { refused: true, .. }, _)) => Err(RecycleError::WouldDelete),
        // Success codes other than zero are normal here.
        Some((Seen { result: Some(hr), .. }, Ok(()))) if hr.is_ok() => Ok(()),
        Some((Seen { result: Some(hr), .. }, _)) if hr.is_err() => {
            Err(RecycleError::System(error(NAME, path, &hr.into())))
        }
        Some((_, Err(e))) => Err(RecycleError::System(error(NAME, path, &e))),
        Some(_) => Err(failed(0)),
    }
}

/// The Recycle Bin of the current user on one drive.
pub fn bin_info(root: &str) -> Result<BinInfo, SysError> {
    let path = WinPath::from(root);
    let p = text(&path);
    let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: `p` ends with NUL, and `i` is writable and knows its size.
    unsafe { SHQueryRecycleBinW(PCWSTR(p.as_ptr()), &mut i) }.map_err(|e| error("read Recycle Bin", &path, &e))?;
    let n = |v: i64| u64::try_from(v).unwrap_or(0);
    Ok(BinInfo { size: n(i.i64Size), items: n(i.i64NumItems) })
}

pub fn empty_bin(root: &str, _: &Permit) -> Result<(), SysError> {
    let path = WinPath::from(root);
    let fail = |code| SysError { operation: "empty Recycle Bin", path: root.to_owned(), code };
    // An empty or missing root would mean the Recycle Bins of all drives.
    if !matches!(root.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\']) {
        return Err(fail(87));
    }
    let p = text(&path);
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    // SAFETY: `p` ends with NUL and outlives the call.
    on_shell_thread(|| unsafe { SHEmptyRecycleBinW(None, PCWSTR(p.as_ptr()), flags) })
        .ok_or_else(|| fail(0))?
        .map_err(|e| error("empty Recycle Bin", &path, &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents() {
        for (p, up) in [(r"C:\a", r"C:\"), (r"C:\a\b", r"C:\a"), (r"\\s\d\x", r"\\s\d")] {
            assert_eq!(parent(&p.into()), Some(up.into()));
        }
    }
}
