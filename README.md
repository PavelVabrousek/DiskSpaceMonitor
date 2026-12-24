# DiskSpaceMonitor

A local Windows app, written in Rust, that shows which folders and file types use the space on a disk and helps to reclaim it safely. It makes no network requests.

**Status:** milestone 1 of 7. The scanner and a read-only command line tool, `dsm`, exist. The graphical interface and everything that removes files come later.

## Use

```
dsm drives
dsm scan C:\
dsm scan C:\Users D:\ --depth 3 --exclude *.iso --exclude C:\Users\me\Games
dsm scan C:\ --json report.json --csv items.csv
```

`dsm` needs no administrator rights and never changes or deletes files. Reports are written only to new files. Ctrl+C stops a scan and shows what was found so far. `dsm scan --help` lists all options.

## How sizes are counted

- **Allocated size** is the space a file takes on the disk. It is the default.
- A file with several names (hard links) counts once, at the name whose path sorts first.
- Junctions, symbolic links and mount points are shown but not entered.
- Online-only cloud files count with the space they use locally, and are never opened.
- Every scan of a whole drive ends with a check against the used space Windows reports, so anything the scan could not see is visible as "unaccounted for".

## Structure

| Crate | Purpose |
| --- | --- |
| `crates/dsm-core` | Disk model, scanner, statistics, exports. No Windows calls, no `unsafe` |
| `crates/dsm-windows` | All Windows calls and all `unsafe` code. Read-only so far |
| `crates/dsm-cli` | The `dsm` command |
| `experiments` | Throwaway programs that tested the design; not part of the app |

## Develop

Needs Rust 1.95 or newer.

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p dsm-cli
```

The tests of `dsm-windows` run on Windows only and work inside a temporary folder they create. On other systems, `cargo test` covers the core with a simulated disk.
