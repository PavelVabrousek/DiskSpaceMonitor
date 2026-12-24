# DiskSpaceMonitor

A local Windows app, written in Rust, that shows which folders and file types use the space on a disk and helps to reclaim it safely. It makes no network requests.

**Status:** milestone 2 of 7. The window with folder tree, treemap, file types and largest files works, and so does the read-only command line tool, `dsm`. Everything that removes files comes later; so far nothing here can change a file.

## Use the window

Start `DiskSpaceMonitor.exe`, then scan a drive, several drives or a folder. The views fill while the scan runs.

- Click a folder, and file types and largest files describe that folder.
- Click a file type to highlight it in the treemap and to limit the list to it. Search, size and age filters can be combined with it.
- Double-click in the treemap or press Enter in the tree to zoom in. Backspace zooms out.
- Right-click an item to open it, show it in Explorer, copy its path, see its properties, rescan it or exclude it.
- Keys: arrows in every list, F5 rescans the selected folder, Ctrl+F searches, Ctrl+C copies the path, Ctrl + and Ctrl - change the text size.

## Use the command line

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
| `crates/dsm-gui` | The window. It only draws; all work runs on other threads |
| `crates/dsm-cli` | The `dsm` command |
| `experiments` | Throwaway programs that tested the design; not part of the app |

## Develop

Needs Rust 1.95 or newer.

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p dsm-cli -p dsm-gui
```

The tests of `dsm-windows` run on Windows only and work inside a temporary folder they create. On other systems, `cargo test` covers the core and the window with a simulated disk. Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window from the tests.
