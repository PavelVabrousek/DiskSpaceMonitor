//! The fast scan: reads the NTFS file table directly from the volume.
//!
//! Windows allows this only to administrators. The window never has these rights. After the
//! user agrees, it starts the program a second time as a helper with one task: read the file
//! table of one drive and send names, sizes, dates and attributes through a pipe. The helper
//! opens the volume for reading only, and no code here writes to a disk.

use crate::handle::{Handle, error, verbatim};
use crate::shell::on_shell_thread;
use crate::volume::query;
use dsm_core::fast::*;
use dsm_core::ntfs::{Geometry, Table, Volume};
use dsm_core::path::WinPath;
use dsm_core::platform::{SysError, VolumeInfo};
use dsm_core::scan::CancelToken;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE};
use windows::core::{PCWSTR, w};

/// First argument of the helper.
const TASK: &str = "--read-file-table";
const PIPE: &str = r"\\.\pipe\DiskSpaceMonitor-";
const ACCESS_DENIED: u32 = 5;

// ---- the volume ---------------------------------------------------------------------------

struct Disk {
    letter: char,
    /// Handles that no thread uses right now. One handle reads only one thing at a time.
    free: Mutex<Vec<Handle>>,
}

impl Disk {
    /// `letter` must be a drive letter.
    fn open(letter: char) -> Result<(Self, Geometry), FastError> {
        let d = Self { letter, free: Mutex::default() };
        let h = d.handle().map_err(FastError::System)?;
        const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
        let mut out = [0u64; 16];
        // Sizes of cluster and record are at 44 and 48, length and start of the table at 56 and 64.
        let got = query(&h, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut out).filter(|n| *n >= 72);
        got.ok_or(FastError::NotSupported)?;
        let g = Geometry {
            cluster_size: (out[5] >> 32) as u32,
            record_size: out[6] as u32,
            table_size: out[7],
            first_cluster: out[8],
        };
        d.give_back(h);
        Ok((d, g))
    }

    fn handle(&self) -> Result<Handle, SysError> {
        let free = self.free.lock().unwrap_or_else(PoisonError::into_inner).pop();
        free.map_or_else(
            || {
                let name = WinPath::from(format!(r"\\.\{}:", self.letter).as_str());
                let open = Handle::open(&verbatim(&name), GENERIC_READ.0, FILE_FLAG_SEQUENTIAL_SCAN);
                open.map_err(|e| error("open drive", &name, &e))
            },
            Ok,
        )
    }

    fn give_back(&self, h: Handle) {
        self.free.lock().unwrap_or_else(PoisonError::into_inner).push(h);
    }
}

impl Volume for Disk {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), SysError> {
        let h = self.handle()?;
        let mut at = OVERLAPPED::default();
        at.Anonymous.Anonymous.Offset = offset as u32;
        at.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let mut got = 0;
        // SAFETY: the buffer is writable for its length. The handle is not asynchronous, so the
        // call ends only after everything was read, and `at` only gives the position.
        let r = unsafe { ReadFile(h.raw(), Some(&mut *buf), Some(&mut got), Some(&mut at)) };
        let path = WinPath::from(format!("{}:", self.letter).as_str());
        r.map_err(|e| error("read file table", &path, &e))?;
        self.give_back(h);
        // 38: reached the end.
        let short = SysError { operation: "read file table", path: path.to_string(), code: 38 };
        if got as usize == buf.len() { Ok(()) } else { Err(short) }
    }

    fn record(&self, number: u32) -> Option<Vec<u8>> {
        const FSCTL_GET_NTFS_FILE_RECORD: u32 = 0x0009_0068;
        let h = self.handle().ok()?;
        let mut out = vec![0u64; 1026];
        let got = query(&h, FSCTL_GET_NTFS_FILE_RECORD, &[number, 0], &mut out);
        self.give_back(h);
        // Answer: file reference (8 bytes), length (4 bytes), then the record. For a record
        // that is not in use, Windows returns the one before it.
        let same = out[0] & 0xFFFF_FFFF_FFFF == u64::from(number);
        let bytes: Vec<u8> = out.iter().flat_map(|n| n.to_le_bytes()).collect();
        let len = out[1] as u32 as usize;
        (same && got? >= 12 + len).then(|| bytes.get(12..12 + len).map(<[u8]>::to_vec))?
    }
}

fn threads() -> usize {
    // More do not help, because the drive itself is the limit then.
    std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 6))
}

// ---- the program --------------------------------------------------------------------------

/// Reads file tables, with the help of a second process if this one lacks the rights.
pub struct FileTables {
    /// The program to start as the helper. It must call [`help`] first of all.
    pub helper: Option<PathBuf>,
}

impl FastSource for FileTables {
    fn read_table(&self, drive: &VolumeInfo, done: &AtomicU64, cancel: &CancelToken) -> Result<Table, FastError> {
        let letter = drive.root.chars().next().filter(|_| is_supported(drive)).ok_or(FastError::NotSupported)?;
        match Disk::open(letter) {
            Ok((d, g)) => {
                // The same way as with a helper, so there is only one way to get wrong.
                let (reader, writer) = std::io::pipe().map_err(|_| FastError::NotSupported)?;
                std::thread::scope(|s| {
                    s.spawn(|| send_table(&d, &g, threads(), writer));
                    receive_table(reader, drive, done, cancel)
                })
            }
            Err(FastError::System(e)) if e.code == ACCESS_DENIED => self.ask_helper(drive, done, cancel),
            Err(e) => Err(e),
        }
    }
}

impl FileTables {
    /// Always uses the helper, even if this process has the rights itself.
    pub fn ask_helper(&self, drive: &VolumeInfo, done: &AtomicU64, cancel: &CancelToken) -> Result<Table, FastError> {
        let letter = drive.root.chars().next().filter(|_| is_supported(drive)).ok_or(FastError::NotSupported)?;
        let program = self.helper.as_ref().ok_or(FastError::Declined)?;
        with_helper(program, letter, drive, done, cancel)
    }
}

fn failed(operation: &'static str) -> impl Fn(windows::core::Error) -> FastError {
    move |e| FastError::System(error(operation, &WinPath::default(), &e))
}

fn wide(s: impl Into<OsString>) -> Vec<u16> {
    s.into().encode_wide().chain([0]).collect()
}

fn with_helper(
    program: &std::path::Path,
    letter: char,
    drive: &VolumeInfo,
    done: &AtomicU64,
    cancel: &CancelToken,
) -> Result<Table, FastError> {
    let id = {
        // SAFETY: only returns a value.
        let g = unsafe { CoCreateGuid() }.map_err(failed("start helper"))?;
        format!("{:032x}", g.to_u128())
    };
    let pipe = create_pipe(&id).map_err(failed("start helper"))?;
    let args = format!("{TASK} {id} {letter} {}", std::process::id());
    let process = start_as_administrator(program, &args)?;
    let mut from = Incoming { pipe, cancel, process: &process };
    from.connect()?;
    let mut client = 0;
    // SAFETY: the pipe is open and `client` is writable.
    unsafe { GetNamedPipeClientProcessId(from.pipe.raw(), &mut client) }.map_err(failed("start helper"))?;
    // SAFETY: the handle is open.
    if client == 0 || client != unsafe { GetProcessId(process.raw()) } {
        return Err(FastError::Malformed("it came from another program"));
    }
    let r = receive_table(std::io::BufReader::with_capacity(1 << 20, &mut from), drive, done, cancel);
    if cancel.is_cancelled() { Err(FastError::Cancelled) } else { r }
}

/// A pipe that only this user and administrators on this computer can open, once.
fn create_pipe(id: &str) -> windows::core::Result<Handle> {
    let name = wide(format!("{PIPE}{id}"));
    let mut rights = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the text ends with NUL. Windows allocates the result, which is freed below.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            // Owner and administrators, and nobody else.
            w!("D:P(A;;GA;;;OW)(A;;GA;;;BA)"),
            SDDL_REVISION_1,
            &mut rights,
            None,
        )?;
    }
    let a = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: name and attributes are valid during the call. The handle belongs to us alone.
    unsafe {
        let h = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            1 << 20,
            0,
            Some(&a),
        );
        let problem = h.is_invalid().then(windows::core::Error::from_thread);
        LocalFree(Some(HLOCAL(rights.0)));
        problem.map_or_else(|| Ok(Handle::from_raw(h)), Err)
    }
}

/// The window in front, if it is ours. Without it, the question of Windows can stay hidden
/// behind other windows.
fn our_window() -> *mut std::ffi::c_void {
    let mut process = 0;
    // SAFETY: `process` is writable. Windows checks the window handle.
    unsafe {
        let h = GetForegroundWindow();
        GetWindowThreadProcessId(h, Some(&mut process));
        if process == std::process::id() { h.0 } else { std::ptr::null_mut() }
    }
}

/// Windows asks the user first.
fn start_as_administrator(program: &std::path::Path, args: &str) -> Result<Handle, FastError> {
    let (program, args) = (wide(program), wide(args));
    let window = our_window() as isize;
    let done = on_shell_thread(|| {
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            hwnd: HWND(window as *mut _),
            lpVerb: w!("runas"),
            lpFile: PCWSTR(program.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: all texts end with NUL and outlive the call. The process handle is ours.
        unsafe {
            ShellExecuteExW(&mut i)?;
            Ok(Handle::from_raw(i.hProcess))
        }
    });
    // 1223: the user said no.
    let no = |e: windows::core::Error| match error("start helper", &WinPath::default(), &e) {
        e if e.code == 1223 => FastError::Declined,
        e => FastError::System(e),
    };
    done.ok_or(FastError::NotSupported)?.map_err(no)
}

/// The receiving end of the pipe. Waits only as long as the helper runs and nobody cancels.
struct Incoming<'a> {
    pipe: Handle,
    cancel: &'a CancelToken,
    process: &'a Handle,
}

impl Incoming<'_> {
    /// Starts something and waits for it. Gives the number of bytes.
    fn wait(&self, start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>) -> windows::core::Result<u32> {
        // SAFETY: creates an event without a name. The handle is ours.
        let event = unsafe { Handle::from_raw(CreateEventW(None, true, false, None)?) };
        let mut state = OVERLAPPED { hEvent: event.raw(), ..Default::default() };
        let state = &raw mut state;
        let code = |e: WIN32_ERROR| windows::core::Error::from(e);
        match start(state) {
            Err(e) if e.code() == code(ERROR_IO_PENDING).code() => {}
            // The other side was faster.
            Err(e) if e.code() == code(ERROR_PIPE_CONNECTED).code() => return Ok(0),
            Err(e) => return Err(e),
            Ok(()) => {}
        }
        let mut ended = false;
        // SAFETY: the event is open.
        while unsafe { WaitForSingleObject(event.raw(), 50) } == WAIT_TIMEOUT {
            // What the helper sent before it ended can still arrive in this round.
            if self.cancel.is_cancelled() || std::mem::replace(&mut ended, self.has_ended()) {
                // SAFETY: only stops what was started on this handle with `state`.
                let _ = unsafe { CancelIoEx(self.pipe.raw(), Some(state)) };
                break;
            }
        }
        let mut got = 0;
        // SAFETY: waits until Windows no longer uses `state` and the buffer, whatever happened.
        unsafe { GetOverlappedResult(self.pipe.raw(), state, &mut got, true) }?;
        Ok(got)
    }

    fn has_ended(&self) -> bool {
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.process.raw(), 0) == WAIT_OBJECT_0 }
    }

    fn connect(&self) -> Result<(), FastError> {
        // SAFETY: `wait` keeps the state alive until the call has ended.
        let r = self.wait(|state| unsafe { ConnectNamedPipe(self.pipe.raw(), Some(state)) });
        match r {
            _ if self.cancel.is_cancelled() => Err(FastError::Cancelled),
            Ok(_) => Ok(()),
            Err(_) if self.has_ended() => Err(FastError::Malformed("the helper ended")),
            Err(e) => Err(failed("start helper")(e)),
        }
    }
}

impl Read for Incoming<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // SAFETY: `wait` returns only after Windows no longer uses the buffer and the state.
        let r = self.wait(|state| unsafe { ReadFile(self.pipe.raw(), Some(buf), None, Some(state)) });
        match r {
            Ok(n) => Ok(n as usize),
            // The other side has closed the pipe.
            Err(e) if e.code() == windows::core::Error::from(ERROR_BROKEN_PIPE).code() => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
}

// ---- the helper ---------------------------------------------------------------------------

/// Does the work of the helper if this process was started for that. Must run before anything
/// else in the program. Returns the exit code, or `None` in a normal start.
pub fn help() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != TASK {
        return None;
    }
    let args: Option<Vec<String>> = args.map(|a| a.into_string().ok()).collect();
    Some(match args.and_then(|a| send(&a)) {
        Some(()) => 0,
        None => 1,
    })
}

/// `None` if anything is not as expected. The program that waits sees the closed pipe.
fn send(args: &[String]) -> Option<()> {
    let [id, letter, program] = args else { return None };
    let letter = letter.parse::<char>().ok().filter(char::is_ascii_alphabetic)?;
    let id_is_right = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit());
    let name = wide(format!("{PIPE}{}", id_is_right.then_some(id)?));
    // The other side learns who we are, but cannot act with our rights.
    let flags = SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
    let pipe = Handle::open_shared(&name, FILE_WRITE_DATA.0, FILE_SHARE_NONE, flags).ok()?;
    let mut server = 0;
    // SAFETY: the pipe is open and `server` is writable.
    unsafe { GetNamedPipeServerProcessId(pipe.raw(), &mut server) }.ok()?;
    if program.parse() != Ok(server) {
        return None;
    }
    let mut out = Outgoing(pipe);
    match Disk::open(letter) {
        Ok((d, g)) => send_table(&d, &g, threads(), out),
        Err(e) => finish(&mut out, Some(&e)),
    }
    .ok()
}

struct Outgoing(Handle);

impl Write for Outgoing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut n = 0;
        // SAFETY: the buffer is valid for its length, and the handle is not asynchronous.
        unsafe { WriteFile(self.0.raw(), Some(buf), Some(&mut n), None) }?;
        Ok(n as usize)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
