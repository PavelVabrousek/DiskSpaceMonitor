//! Experiment 1: how fast is a parallel bulk folder walk without administrator rights?
//! Read-only: opens folders for listing and never opens a file.
//! Usage: scan <folder> [threads]
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    imp::main()
}

#[cfg(windows)]
mod imp {
    use dsm_experiments::{peak_mb, wide};
    use std::collections::{BTreeMap, HashSet};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::*;
    use windows::core::PCWSTR;

    /// Same fields per item as the planned disk model.
    #[allow(dead_code)]
    struct Item {
        parent: u32,
        name_at: u32,
        name_len: u32,
        attrs: u32,
        logical: u64,
        allocated: u64,
        modified: i64,
        file_id: u64,
    }

    #[derive(Default)]
    struct Local {
        items: Vec<Item>,
        names: Vec<u16>,
        errors: BTreeMap<u32, u64>,
        old_format: u64,
        dirs: u64,
        links: u64,
        cloud_dirs: u64,
    }

    struct Queue {
        state: Mutex<(Vec<(Vec<u16>, u32)>, usize)>,
        wake: Condvar,
    }

    const RECALL_OPEN: u32 = 0x0004_0000;
    const RECALL_DATA: u32 = 0x0040_0000;

    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn u64_at(b: &[u8], o: usize) -> u64 {
        u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
    }

    fn list(h: HANDLE, dir: &[u16], id: u32, buf: &mut [u64], out: &mut Local, sub: &mut Vec<Vec<u16>>) {
        let bytes = std::mem::size_of_val(buf);
        let mut extended = true;
        let mut first = true;
        loop {
            let class = match (extended, first) {
                (true, true) => FileIdExtdDirectoryRestartInfo,
                (true, false) => FileIdExtdDirectoryInfo,
                (false, true) => FileIdBothDirectoryRestartInfo,
                (false, false) => FileIdBothDirectoryInfo,
            };
            // SAFETY: `buf` is 8-byte aligned, writable, and `bytes` is its exact size.
            let r = unsafe { GetFileInformationByHandleEx(h, class, buf.as_mut_ptr().cast(), bytes as u32) };
            if let Err(e) = r {
                let code = e.code().0 as u32 & 0xffff;
                if code == 18 {
                    return; // no more files
                }
                if extended && first {
                    extended = false;
                    out.old_format += 1;
                    continue;
                }
                *out.errors.entry(code).or_default() += 1;
                return;
            }
            first = false;
            // SAFETY: same memory, viewed as bytes, and not written to while borrowed.
            let b = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
            let mut at = 0usize;
            loop {
                let e = &b[at..];
                let next = u32_at(e, 0) as usize;
                let attrs = u32_at(e, 56);
                let len = u32_at(e, 60) as usize;
                // Offsets of FileId and FileName in the two documented structures.
                let (id_at, name_at) = if extended { (72, 88) } else { (96, 104) };
                let name = &e[name_at..name_at + len];
                let units = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
                let dots = (len == 2 && name[0] == b'.' && name[1] == 0)
                    || (len == 4 && name == [b'.', 0, b'.', 0]);
                if !dots {
                    let start = out.names.len() as u32;
                    out.names.extend(units.clone());
                    out.items.push(Item {
                        parent: id,
                        name_at: start,
                        name_len: len as u32 / 2,
                        attrs,
                        modified: u64_at(e, 24) as i64,
                        logical: u64_at(e, 40),
                        allocated: u64_at(e, 48),
                        file_id: u64_at(e, id_at),
                    });
                    if attrs & 0x10 != 0 {
                        if attrs & (RECALL_OPEN | RECALL_DATA) != 0 {
                            out.cloud_dirs += 1;
                        } else if attrs & 0x400 != 0 {
                            out.links += 1;
                        } else {
                            let mut p = dir.to_vec();
                            if p.last() != Some(&92) {
                                p.push(92);
                            }
                            p.extend(units);
                            sub.push(p);
                        }
                    }
                }
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
    }

    fn worker(q: &Queue) -> Local {
        let mut out = Local::default();
        let mut buf = vec![0u64; 32 * 1024]; // 256 KB
        let mut sub = Vec::new();
        loop {
            let (dir, id) = {
                let mut s = q.state.lock().unwrap();
                loop {
                    if let Some(d) = s.0.pop() {
                        s.1 += 1;
                        break d;
                    }
                    if s.1 == 0 {
                        q.wake.notify_all();
                        return out;
                    }
                    s = q.wake.wait(s).unwrap();
                }
            };
            out.dirs += 1;
            let mut z = dir.clone();
            z.push(0);
            // SAFETY: `z` is a NUL-terminated path that outlives the call.
            let h = unsafe {
                CreateFileW(
                    PCWSTR(z.as_ptr()),
                    FILE_LIST_DIRECTORY.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    None,
                )
            };
            match h {
                Ok(h) => {
                    list(h, &dir, id, &mut buf, &mut out, &mut sub);
                    // SAFETY: `h` was opened above and is closed once.
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                }
                Err(e) => *out.errors.entry(e.code().0 as u32 & 0xffff).or_default() += 1,
            }
            let mut s = q.state.lock().unwrap();
            s.1 -= 1;
            s.0.extend(sub.drain(..).map(|p| (p, id)));
            drop(s);
            q.wake.notify_all();
        }
    }

    pub fn main() {
        let mut a = std::env::args_os().skip(1);
        let Some(root) = a.next() else {
            eprintln!("usage: scan <folder> [threads]");
            return;
        };
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let threads = a.next().and_then(|t| t.to_str()?.parse().ok()).unwrap_or(cores).max(1);
        // The \\?\ prefix allows paths longer than 260 characters.
        let full = std::path::absolute(Path::new(&root)).expect("bad path");
        let mut p: Vec<u16> = OsString::from(r"\\?\").encode_wide().collect();
        p.extend(full.as_os_str().encode_wide());
        let _ = wide(&root);

        let q = Queue { state: Mutex::new((vec![(p, 0)], 0)), wake: Condvar::new() };
        let t = Instant::now();
        let parts: Vec<Local> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..threads).map(|_| s.spawn(|| worker(&q))).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let secs = t.elapsed().as_secs_f64();
        let scan_peak = peak_mb();

        let n: usize = parts.iter().map(|p| p.items.len()).sum();
        let names: usize = parts.iter().map(|p| p.names.len()).sum();
        let sum = |f: fn(&Local) -> u64| parts.iter().map(f).sum::<u64>();
        let mut seen = HashSet::with_capacity(n);
        let (mut logical, mut alloc, mut alloc_once, mut hard, mut special) = (0u64, 0u64, 0u64, 0u64, 0u64);
        for i in parts.iter().flat_map(|p| &p.items).filter(|i| i.attrs & 0x10 == 0) {
            logical += i.logical;
            alloc += i.allocated;
            if i.file_id == 0 || seen.insert(i.file_id) {
                alloc_once += i.allocated;
            } else {
                hard += 1;
            }
            special += (i.attrs & 0xA00 != 0) as u64;
        }
        let mut errors = BTreeMap::new();
        for (k, v) in parts.iter().flat_map(|p| &p.errors) {
            *errors.entry(*k).or_insert(0u64) += v;
        }
        println!("path                {}", OsString::from_wide(&full.as_os_str().encode_wide().collect::<Vec<_>>()).display());
        println!("threads             {threads} (processors: {cores})");
        println!("time                {secs:.2} s");
        println!("items               {n} ({:.0} per second)", n as f64 / secs);
        println!("folders read        {}", sum(|p| p.dirs));
        println!("links not entered   {}", sum(|p| p.links));
        println!("cloud not entered   {}", sum(|p| p.cloud_dirs));
        println!("older format used   {} folders", sum(|p| p.old_format));
        println!("errors by code      {errors:?} (5 = access denied)");
        println!("logical size        {:.2} GB", logical as f64 / 1e9);
        println!("allocated size      {:.2} GB", alloc as f64 / 1e9);
        println!("  counted once      {:.2} GB ({hard} extra hard links)", alloc_once as f64 / 1e9);
        println!("sparse/compressed   {special} files");
        println!("average name        {:.1} UTF-16 units", names as f64 / n.max(1) as f64);
        println!("peak memory         {scan_peak:.0} MB");
        println!("60 s goal for 1M    {}", if n as f64 / secs >= 1e6 / 60.0 { "met at this rate" } else { "NOT met at this rate" });
    }
}
