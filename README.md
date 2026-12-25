# DiskSpaceMonitor

A local Windows app, written in Rust, that shows which folders and file types use the space on a disk and helps to reclaim it safely. It makes no network requests.

**Status:** all 7 planned milestones are built. The window shows what uses the space, finds duplicates and other things that can go, and removes what you choose after a review, on request with a checked backup on another drive. Scans can be saved and compared to show what grew.

## Use the window

Start `DiskSpaceMonitor.exe`, then scan a drive, several drives or a folder. The views fill while the scan runs.

- Click a folder, and file types and largest files describe that folder.
- Click a file type to highlight it in the treemap and to limit the list to it. Search, size and age filters can be combined with it.
- Double-click in the treemap or press Enter in the tree to zoom in. Backspace zooms out.
- Right-click an item to open it, show it in Explorer, copy its path, see its properties, rescan it or exclude it.
- Keys: arrows in every list, F5 rescans the selected folder, Ctrl+F searches, Ctrl+C copies the path, Ctrl + and Ctrl - change the text size.

## Fast scan

NTFS drives have a second button, "Fast scan…". It reads the file table of the drive directly instead of asking Windows for every folder. Windows allows this only to administrators, so the app explains it first and then Windows asks. The standard scan needs no special rights and shows the same sizes.

- The window never gets administrator rights. It starts itself a second time as a helper that opens the drive for reading, sends the list of files and ends. As a helper it does nothing else, and it never writes to a drive.
- The helper sends names, sizes, dates and attributes. The contents of files never leave it.
- Both sides check that they talk to the right process, and the window checks everything it receives.
- If you say no, or if anything goes wrong, the standard scan runs instead and the app tells why.
- The list includes files of other users and folders that the standard scan cannot open.
- Changes of the last few seconds can be missing, because Windows writes them to the drive with a delay. Rescans of single folders and all checks before a removal always ask Windows.

## Clean up

Nothing is removed until you collect items, review them and confirm.

1. Right-click an item and choose "Add to cleanup list", or select it and press Delete.
2. Open the cleanup list. The app compares every item with the disk and shows what it will not touch, and why.
3. Move the rest to the Recycle Bin, or back it up to another drive first. Permanent deletion is separate and asks again.

What the app guarantees:

- The Windows folder, program folders, drive roots, user profile folders and system files are never removed, except for the known places below. No setting changes that. The check uses the true location, after links and short names are resolved.
- Right before each item is touched, its size, time and ID are compared with the scan once more. A folder is skipped if anything in it is new, missing or different.
- Junctions and symbolic links are never followed. Folders with online-only files are not removed, because that would also remove the online copy.
- An item that Windows cannot recycle stays where it is.
- An item counts as removed only after the app looked again and it is gone from its place.
- Every step is written to `%LOCALAPPDATA%\DiskSpaceMonitor\actions.jsonl` before and after it happens.

After every removal the sizes correct themselves, without a new scan. The app reads again only what it touched, the Recycle Bin and the free space of the drive. Changes that other programs make show up after a rescan (F5 for the selected folder).

## Free up space

The page "Free up space" shows cards with a risk label. Nothing is selected in advance.

- **Duplicates** are files or folders whose complete contents were read and are the same. Same names, sizes or dates are never enough. The data of programs and folders of development tools, such as `.git`, are left out unless you include them. Choose copies yourself, or keep the newest, the oldest or those in one folder. Copies in a folder you protect are never selected.
- **One copy always stays.** The app refuses to select the last one. While a duplicate is removed, the copy that stays is checked again and held open, so nothing can change or delete it.
- **Known places** are temporary files, thumbnails, crash dumps, browser caches and the caches of npm, pip, Cargo and NuGet. These files are deleted permanently, after a confirmation. Files that are in use or changed in the last 24 hours stay, and a browser must be closed first. These places are the only exception inside the Windows folder: `Temp` and crash dumps.
- **Also shown:** large files you have not changed for a long time, old installers and archives in Downloads, and empty folders.
- For old Windows updates, the app opens the Windows settings, because only Windows can remove them safely.

## Back up, then remove

Choose "Back up…" in the cleanup list, and pick a drive or a folder. External drives come first.

- Before it starts, the app checks the free space and the 4 GB limit of FAT32. It refuses a folder inside the originals, and warns if the copies would be on the same disk.
- Every file is copied to a temporary name, read back from the drive without the cache, and compared with the original through a BLAKE3 hash. It gets its real name only if both are the same.
- An original is removed only after every file of its item passed this check. It goes to the Recycle Bin, unless you choose to keep it or to delete it permanently.
- Copies go into a new folder such as `DiskSpaceMonitor backup 2026-12-24`, with the folder structure, dates and the attributes read-only and hidden. They are ordinary files that you can open without this app. Existing files are never replaced; a second file of the same name gets a number.
- `manifest.jsonl` in that folder lists the original path, size, date and hash of every file.
- If you stop, or the drive is full or unplugged, everything that was not checked stays where it is. Open the backup under "Backups" to continue. Copies from before the interruption are read and compared again.
- "Backups" also restores all or some items, to their original places or into a folder. Every restored file is checked against the manifest and read back too.

A backup does not include access rights, links, or additional data streams of a file. Items with links or such streams are copied, but their originals stay. Files that Windows encrypts for you (EFS) are stored without that encryption, and the app says so before it starts.

## See what grew

Open "Saved scans" and choose "Save this scan". Later, scan the same drive again and choose "Compare" beside the saved one.

- The comparison shows folders with their size before, after and the change, and the files with the largest changes. Switch between what grew and what shrank.
- It says so when the two scans cannot be compared fully: other exclusions, a fast and a standard scan, folders that one of them could not read, or another drive under the same letter.
- "Open scan" shows a saved scan again. It is only for viewing: nothing can be removed from it, because the disk may have changed since.
- Saved scans hold names, sizes and dates, never contents. They stay in `%LOCALAPPDATA%\DiskSpaceMonitor\scans` until you delete them; "Open folder" takes you there. A damaged file is refused.
- The same dialog exports all items as CSV or a summary as JSON. An existing file is never replaced.

## Settings

The app remembers the size it shows, the theme, the text size and the exclusions in `%LOCALAPPDATA%\DiskSpaceMonitor\settings.json`. The start page says when exclusions apply. Delete the file to start with the defaults.

## Use the command line

```
dsm drives
dsm scan C:\
dsm scan C:\Users D:\ --depth 3 --exclude *.iso --exclude C:\Users\me\Games
dsm scan C:\ --fast
dsm scan C:\ --json report.json --csv items.csv
dsm scan C:\ --save monday.dsmscan
dsm compare monday.dsmscan friday.dsmscan
```

`dsm` never changes or deletes files. Reports are written only to new files. Ctrl+C stops a scan and shows what was found so far. Only `--fast` needs a terminal with administrator rights; without them, the standard scan runs. `dsm scan --help` lists all options.

## How sizes are counted

- **Allocated size** is the space a file takes on the disk. It is the default.
- A file with several names (hard links) counts once, at the name whose path sorts first.
- Junctions, symbolic links and mount points are shown but not entered.
- Online-only cloud files count with the space they use locally, and are never opened.
- Every scan of a whole drive ends with a check against the used space Windows reports, so anything the scan could not see is visible as "unaccounted for".

## Structure

| Crate | Purpose |
| --- | --- |
| `crates/dsm-core` | Disk model, scanner, statistics, exports, saved scans, comparison, cleanup rules. No Windows calls, no `unsafe` |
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

The tests of `dsm-windows` run on Windows only and work inside a temporary folder they create. They remove, back up and restore real files there, and on GitHub also on a small virtual FAT32 drive. The cleanup tests leave a few small files in the Recycle Bin. The tests of the fast scan read the file table of the drive and are skipped without administrator rights. On other systems, `cargo test` covers the core and the window with a simulated disk. Set `DSM_SCREENSHOTS` to a folder to keep pictures of the window from the tests.
