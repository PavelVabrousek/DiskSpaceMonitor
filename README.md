# DiskSpaceMonitor

A local Windows app, written in Rust, that shows which folders and file types use the space on a disk and helps to reclaim it safely. It makes no network requests.

**Status:** milestone 4 of 7. The window shows what uses the space, finds duplicates and other things that can go, and removes what you choose after a review. Backing up to another drive comes later.

## Use the window

Start `DiskSpaceMonitor.exe`, then scan a drive, several drives or a folder. The views fill while the scan runs.

- Click a folder, and file types and largest files describe that folder.
- Click a file type to highlight it in the treemap and to limit the list to it. Search, size and age filters can be combined with it.
- Double-click in the treemap or press Enter in the tree to zoom in. Backspace zooms out.
- Right-click an item to open it, show it in Explorer, copy its path, see its properties, rescan it or exclude it.
- Keys: arrows in every list, F5 rescans the selected folder, Ctrl+F searches, Ctrl+C copies the path, Ctrl + and Ctrl - change the text size.

## Clean up

Nothing is removed until you collect items, review them and confirm.

1. Right-click an item and choose "Add to cleanup list", or select it and press Delete.
2. Open the cleanup list. The app compares every item with the disk and shows what it will not touch, and why.
3. Move the rest to the Recycle Bin. Permanent deletion is separate and asks again.

What the app guarantees:

- The Windows folder, program folders, drive roots, user profile folders and system files are never removed, except for the known places below. No setting changes that. The check uses the true location, after links and short names are resolved.
- Right before each item is touched, its size, time and ID are compared with the scan once more. A folder is skipped if anything in it is new, missing or different.
- Junctions and symbolic links are never followed. Folders with online-only files are not removed, because that would also remove the online copy.
- An item that Windows cannot recycle stays where it is.
- Every step is written to `%LOCALAPPDATA%\DiskSpaceMonitor\actions.jsonl` before and after it happens.

## Free up space

The page "Free up space" shows cards with a risk label. Nothing is selected in advance.

- **Duplicates** are files or folders whose complete contents were read and are the same. Same names, sizes or dates are never enough. The data of programs and folders of development tools, such as `.git`, are left out unless you include them. Choose copies yourself, or keep the newest, the oldest or those in one folder. Copies in a folder you protect are never selected.
- **One copy always stays.** The app refuses to select the last one. While a duplicate is removed, the copy that stays is checked again and held open, so nothing can change or delete it.
- **Known places** are temporary files, thumbnails, crash dumps, browser caches and the caches of npm, pip, Cargo and NuGet. These files are deleted permanently, after a confirmation. Files that are in use or changed in the last 24 hours stay, and a browser must be closed first. These places are the only exception inside the Windows folder: `Temp` and crash dumps.
- **Also shown:** large files you have not changed for a long time, old installers and archives in Downloads, and empty folders.
- For old Windows updates, the app opens the Windows settings, because only Windows can remove them safely.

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
| `crates/dsm-core` | Disk model, scanner, statistics, exports, cleanup rules. No Windows calls, no `unsafe` |
| `crates/dsm-windows` | All Windows calls and all `unsafe` code |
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

The tests of `dsm-windows` run on Windows only and work inside a temporary folder they create. The cleanup tests leave a few small files in the Recycle Bin. On other systems, `cargo test` covers the core and the window with a simulated disk. Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window from the tests.
