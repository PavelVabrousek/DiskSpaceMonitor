//! Experiment 2: does Windows recycle a file while we hold it open?
//! Touches only small files it creates in a new folder under the temp folder.
//! Those test files end up in the Recycle Bin.
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    if let Err(e) = imp::main() {
        println!("experiment failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod imp {
    use dsm_experiments::wide;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::*;
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::{PCWSTR, Ref, Result, implement};

    #[derive(Default, Debug)]
    struct Seen {
        will_recycle: Option<bool>,
        result: Option<i32>,
        in_bin: bool,
    }

    /// Cancels the operation unless Windows says it will recycle the item.
    #[implement(IFileOperationProgressSink)]
    struct Sink(Arc<Mutex<Seen>>);

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for Sink_Impl {
        fn StartOperations(&self) -> Result<()> { Ok(()) }
        fn FinishOperations(&self, _: windows::core::HRESULT) -> Result<()> { Ok(()) }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: windows::core::HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: windows::core::HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: windows::core::HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
            let recycle = flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 != 0;
            self.0.lock().unwrap().will_recycle = Some(recycle);
            if recycle { Ok(()) } else { Err(E_ABORT.into()) }
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, hr: windows::core::HRESULT, new: Ref<IShellItem>) -> Result<()> {
            let mut s = self.0.lock().unwrap();
            s.result = Some(hr.0);
            s.in_bin = new.is_some();
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: windows::core::HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
        fn ResetTimer(&self) -> Result<()> { Ok(()) }
        fn PauseTimer(&self) -> Result<()> { Ok(()) }
        fn ResumeTimer(&self) -> Result<()> { Ok(()) }
    }

    fn recycle(path: &Path) -> (Seen, Result<()>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let run = || -> Result<()> {
            let p = wide(path.as_os_str());
            // SAFETY: COM is initialised on this thread and `p` outlives the calls.
            unsafe {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                op.SetOperationFlags(
                    FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING
                        | FOF_NO_CONNECTED_ELEMENTS | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD
                        | FOFX_EARLYFAILURE,
                )?;
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None)?;
                let sink: IFileOperationProgressSink = Sink(seen.clone()).into();
                op.DeleteItem(&item, &sink)?;
                op.PerformOperations()
            }
        };
        let r = run();
        (std::mem::take(&mut *seen.lock().unwrap()), r)
    }

    fn open(path: &Path, access: u32, share: FILE_SHARE_MODE) -> Result<HANDLE> {
        let p = wide(path.as_os_str());
        // SAFETY: `p` is NUL-terminated and outlives the call.
        unsafe {
            CreateFileW(PCWSTR(p.as_ptr()), access, share, None, OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None)
        }
    }

    pub fn main() -> Result<()> {
        // SAFETY: called once, first, on the only thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()? };
        let base: PathBuf = std::env::temp_dir().join(format!("dsm-recycle-experiment-{}", std::process::id()));
        std::fs::create_dir(&base).expect("cannot create the test folder");
        println!("test folder: {}", base.display());
        let rd = FILE_SHARE_READ | FILE_SHARE_DELETE;
        let rw = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let read = FILE_GENERIC_READ.0;
        let list = FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0;

        for (name, hold_file, hold_parent) in [
            ("A nothing held open", false, false),
            ("B file held, writers blocked", true, false),
            ("C parent folder held", false, true),
            ("D file and parent held", true, true),
        ] {
            let dir = base.join(&name[..1]);
            std::fs::create_dir(&dir).expect("mkdir");
            let file = dir.join("dsm-experiment-safe-to-delete.txt");
            std::fs::write(&file, name).expect("write");
            let mut held = Vec::new();
            if hold_file { held.push(open(&file, read, rd)?); }
            if hold_parent { held.push(open(&dir, list, rw)?); }
            let writer_blocked = std::fs::OpenOptions::new().write(true).open(&file).is_err();
            let moved = base.join("moved");
            let parent_locked = std::fs::rename(&dir, &moved).is_err();
            if !parent_locked { std::fs::rename(&moved, &dir).expect("rename back"); }
            let (seen, r) = recycle(&file);
            for h in held {
                // SAFETY: each handle was opened above and is closed once.
                unsafe { let _ = CloseHandle(h); }
            }
            println!("\n{name}");
            println!("  other programs blocked from writing: {writer_blocked}");
            println!("  parent folder blocked from renaming: {parent_locked}");
            println!("  Windows said it would recycle:       {:?}", seen.will_recycle);
            println!("  item result code:                    {:?}", seen.result.map(|c| format!("{c:#010x}")));
            println!("  reported a Recycle Bin item:         {}", seen.in_bin);
            println!("  overall call:                        {r:?}");
            println!("  original gone:                       {}", !file.exists());
        }
        // Only removes empty folders, so anything unexpected is left in place.
        for d in ["A", "B", "C", "D"] {
            let dir = base.join(d);
            let _ = std::fs::remove_file(dir.join("dsm-experiment-safe-to-delete.txt"));
            let _ = std::fs::remove_dir(dir);
        }
        let _ = std::fs::remove_dir(&base);
        println!("\ntest folder removed: {}", !base.exists());
        Ok(())
    }
}
