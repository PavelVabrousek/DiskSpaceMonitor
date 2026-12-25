//! Every text of the interface, in one place for translation.

use crate::reclaim::Kind;
use dsm_core::cleanup::backup::{After, Load, Refusal, Stop};
use dsm_core::cleanup::known::{Known, Risk};
use dsm_core::cleanup::{Figures, Method};
use dsm_core::export::format_size;
use dsm_core::restore::RestoreStop;
use dsm_core::stats::Category;

pub const APP: &str = "DiskSpaceMonitor";
pub const START_HINT: &str = "Choose what to scan. Scanning only reads and never changes your files.";
pub const LOADING_DRIVES: &str = "Looking for drives…";
pub const SCAN: &str = "Scan";
pub const SCAN_SELECTED: &str = "Scan selected drives";
pub const CHOOSE_FOLDER: &str = "Choose a folder…";
pub const REFRESH: &str = "Refresh";
pub const VIRTUAL_DRIVE: &str = "Probably a virtual drive that repeats the figures of another drive";
pub const FAST_SCAN: &str = "Fast scan…";
pub const FAST_HINT: &str = "Reads the file table of the drive directly. Needs administrator rights.";
pub const FAST_WHY: &str = "The fast scan reads the list of all files (the NTFS file table) directly from the drive. Windows allows this only to administrators, so it will ask you now.";
pub const FAST_FACTS: [&str; 4] = [
    "Only a small helper gets these rights. It only reads this list and then ends. This window never gets them.",
    "It sends names, sizes and dates to this window, never the contents of files.",
    "You will also see the names and sizes of files that belong to other users of this computer.",
    "Windows will say \"Unknown publisher\", because this program is not signed.",
];
pub const FAST_FALLBACK: &str = "If you say no, or if it does not work, the standard scan runs instead.";
pub const FAST_CONTINUE: &str = "Continue";
pub const FAST_STANDARD: &str = "Standard scan";
pub const FAST_WAITING: &str = "Waiting for administrator rights…";
pub const SCANS: &str = "Saved scans";
pub const SCANS_HINT: &str = "Save a scan now and compare it with a later one to see what grew. A saved scan holds names, sizes and dates, never contents, and stays on this computer.";
pub const SAVE_SCAN: &str = "Save this scan";
pub const SCAN_SAVED: &str = "The scan is saved.";
pub const ALREADY_SAVED: &str = "This scan was opened from a file";
pub const SCAN_FIRST: &str = "Needs a finished scan";
pub const EXPORT: &str = "Export";
pub const EXPORT_CSV: &str = "Export all items (CSV)…";
pub const EXPORT_CSV_HINT: &str = "One row for every file and folder, for a spreadsheet";
pub const EXPORT_JSON: &str = "Export summary (JSON)…";
pub const EXPORT_JSON_HINT: &str = "Totals, file types, the 1,000 largest files and what could not be read";
pub const NO_SCANS: &str = "No saved scans yet";
pub const OPEN_SAVED: &str = "Open scan";
pub const COMPARE: &str = "Compare";
pub const COMPARE_HOW: &str = "Scan a drive or open a saved scan first, then compare it with this one";
pub const SCANS_FOLDER: &str = "Open folder";
pub const SCANS_FOLDER_HINT: &str = "To delete saved scans you no longer need";
pub const SAVING: &str = "Saving the scan…";
pub const OPENING: &str = "Opening the scan…";
pub const EXPORTING: &str = "Exporting…";
pub const COMPARING: &str = "Comparing…";
pub const STOPPED_UNEXPECTEDLY: &str = "This stopped unexpectedly";
pub const NOTHING_IN_COMMON: &str = "These scans have no drive or folder in common";
pub const BEFORE: &str = "Before";
pub const AFTER: &str = "After";
pub const CHANGE: &str = "Change";
pub const GROWN_FIRST: &str = "What grew";
pub const SHRUNK_FIRST: &str = "What shrank";
pub const CHANGED_FILES: &str = "Files with the largest changes";
pub const NEW_ITEM: &str = "new";
pub const GONE_ITEM: &str = "gone";
pub const UNCERTAIN: &str = "not fully readable in both scans";
pub const OTHER_EXCLUSIONS: &str = "The scans left out different items, so some differences may not be real.";
pub const OTHER_KIND: &str = "One of these is a fast scan. It also shows folders that the standard scan cannot open, so some differences may not be real.";
pub const READ_SETTINGS: &str = "Read the settings";
pub const KEEP_SETTINGS: &str = "Save the settings";
pub const DRIVES: &str = "Drives";
pub const STOP: &str = "Stop";
pub const RESCAN: &str = "Rescan";
pub const RESCAN_HINT: &str = "Read everything again (F5 rescans only the selected folder)";
pub const ON_DISK: &str = "Size on disk";
pub const LOGICAL: &str = "File size";
pub const ON_DISK_HINT: &str = "The space files really take on the disk";
pub const LOGICAL_HINT: &str = "The length of the files, which can differ from the space they take";
pub const VIEW: &str = "View";
pub const THEME_SYSTEM: &str = "Theme: like Windows";
pub const THEME_LIGHT: &str = "Theme: light";
pub const THEME_DARK: &str = "Theme: dark";
pub const LARGER: &str = "Larger text (Ctrl +)";
pub const SMALLER: &str = "Smaller text (Ctrl -)";
pub const NORMAL: &str = "Normal text size (Ctrl 0)";

pub const SEARCH_HINT: &str = "Search names, such as holiday or *.iso (Ctrl+F)";
pub const ANY_SIZE: &str = "Any size";
pub const ANY_AGE: &str = "Any age";
pub const CLEAR_FILTERS: &str = "Clear filters";
pub const SIZES: [(&str, &str, u64); 5] = [
    ("Over 1 MB", "Under 1 MB", 1 << 20),
    ("Over 10 MB", "Under 10 MB", 10 << 20),
    ("Over 100 MB", "Under 100 MB", 100 << 20),
    ("Over 1 GB", "Under 1 GB", 1 << 30),
    ("Over 10 GB", "Under 10 GB", 10 << 30),
];
/// Days; negative means "newer than".
pub const AGES: [(&str, i64); 6] = [
    ("Changed in the last 7 days", -7),
    ("Changed in the last 30 days", -30),
    ("Not changed for 6 months", 182),
    ("Not changed for 1 year", 365),
    ("Not changed for 2 years", 730),
    ("Not changed for 5 years", 1826),
];

pub const EVERYTHING: &str = "all drives";
pub const NO_LIMIT: &str = "No upper limit";
pub const FILTER_SIZE_MIN: &str = "Smallest size";
pub const FILTER_SIZE_MAX: &str = "Largest size";
pub const FILTER_AGE: &str = "Age";
pub const NAME: &str = "Name";
pub const SIZE: &str = "Size";
pub const SHARE: &str = "Of folder";
pub const FILES: &str = "Files";
pub const CHANGED: &str = "Changed";
pub const FOLDER: &str = "Folder";
pub const LARGEST: &str = "Largest files";
pub const TYPES: &str = "File types";
pub const NO_EXTENSION: &str = "(no extension)";
pub const WORKING: &str = "Working…";
pub const NOTHING_FOUND: &str = "No files match.";
pub const EMPTY_FOLDER: &str = "Nothing here takes up space.";

pub const OPEN: &str = "Open";
pub const SHOW_IN_EXPLORER: &str = "Show in Explorer";
pub const COPY_PATH: &str = "Copy path";
pub const PROPERTIES: &str = "Properties";
pub const ZOOM_IN: &str = "Zoom in here";
pub const ZOOM_OUT: &str = "Zoom out";
pub const ZOOM_OUT_HINT: &str = "Zoom out (Backspace)";
pub const COPIED: &str = "Path copied";
pub const RESCAN_FOLDER: &str = "Rescan this folder";
pub const EXCLUDE: &str = "Exclude";
pub const EXCLUSIONS: &str = "Exclusions";
pub const EXCLUSIONS_HINT: &str = "Names such as *.iso, or paths such as C:\\Games";
pub const EXCLUSIONS_LATER: &str = "Changes here apply to the next scan, and stay until you remove them.";
pub const ADD: &str = "Add";
pub const REMOVE: &str = "Remove";
pub const SKIPPED_TITLE: &str = "Folders that could not be read";

pub const CLEANUP: &str = "Cleanup list";
pub const ADD_TO_LIST: &str = "Add to cleanup list";
pub const TAKE_OFF: &str = "Take off the cleanup list";
pub const LISTED: &str = "in cleanup list";
pub const CLEANUP_EMPTY: &str = "The list is empty. Right-click a file or folder and choose \"Add to cleanup list\", or select it and press Delete.";
pub const REVIEWING: &str = "Comparing the list with the disk\u{2026}";
pub const RECYCLE: &str = "Move to Recycle Bin";
pub const DELETE: &str = "Delete permanently\u{2026}";
pub const CLOSE: &str = "Close";
pub const CANCEL: &str = "Cancel";
pub const CLEAR_LIST: &str = "Clear list";
pub const HARD_LINKS: &str = "Some files have other names that stay, so their space is not freed.";
pub const SYNCED: &str = "Some items are in a cloud folder. Removing them also removes the online copy.";
pub const STOP_AFTER: &str = "Stop after this item";
pub const STOPPING: &str = "Stopping after this item\u{2026}";
pub const BACK_TO_LIST: &str = "Back to the list";
pub const OPEN_LOG: &str = "Open log";
pub const RECYCLE_BIN: &str = "Recycle Bin";
pub const UPDATING_SIZES: &str = "Checking the disk and updating the sizes\u{2026}";
pub const SIZES_UPDATED: &str = "Checked on the disk. The sizes are up to date without a new scan.";
pub const BIN_HINT: &str = "The space is free once the Recycle Bin is emptied. Until then you can restore everything.";
pub const EMPTY_ALL: &str = "Empty all\u{2026}";
pub const EMPTY_NOW: &str = "Empty now";
pub const NO_LOG_FOLDER: &str = "The folder for the action log was not found, so nothing was removed";
pub const LIST_CHANGED: &str = "The list has changed. Please check it again";
pub const UNFINISHED: &str = "The last cleanup was interrupted";
pub const UNFINISHED_TEXT: &str = "The app closed while it worked on these items. Please check whether they still exist. If a backup folder is \
     listed, open it under \"Backups\" to continue:";
pub const UNDERSTOOD: &str = "OK";

pub const BACK_UP: &str = "Back up";
pub const BACK_UP_BUTTON: &str = "Back up\u{2026}";
pub const BACKUPS: &str = "Backups";
pub const BACKUP_WHERE: &str = "Where should the copies go? An external drive is best.";
pub const EXTERNAL: &str = "external drive";
pub const NETWORK: &str = "network drive";
pub const SAME_DISK: &str = "same disk as the originals";
pub const OTHER_FOLDER: &str = "Another folder\u{2026}";
pub const CHECKING_PLACE: &str = "Checking the destination\u{2026}";
pub const ORIGINALS: &str = "After every copy was read back and compared:";
pub const AFTER_RECYCLE: &str = "Move the originals to the Recycle Bin";
pub const AFTER_KEEP: &str = "Keep the originals, only copy";
pub const AFTER_DELETE: &str = "Delete the originals permanently";
pub const START_BACKUP: &str = "Start backup";
pub const BACK_UP_AND_DELETE: &str = "Back up and delete the originals";
pub const SAME_DISK_WARNING: &str = "The copies would be on the same disk as the originals. If it fails, both are lost, and \
     no space becomes free on it.";
pub const COPYING: &str = "Copying and checking";
pub const RESTORING: &str = "Restoring and checking";
pub const EVERY_COPY_IS_CHECKED: &str = "Every copy is read back from the drive and compared.";
pub const STOPPING_COPY: &str = "Stopping\u{2026}";
pub const CONTINUE_LATER: &str = "Look at the rest\u{2026}";
pub const CONTINUE: &str = "Continue\u{2026}";
pub const BACKUPS_ABOUT: &str = "Open a backup to restore files from it, or to continue one that was interrupted.";
pub const LOOKING_FOR_BACKUPS: &str = "Looking for backups on your drives\u{2026}";
pub const NO_BACKUPS: &str = "No backup was found at the top of a drive. To make one, put files on the cleanup list and \
     choose \"Back up\" there.";
pub const CHOOSE_BACKUP: &str = "Choose a folder with a backup\u{2026}";
pub const RESTORE_WHAT: &str = "What to restore:";
pub const RESTORE_WHERE: &str = "Where to:";
pub const TO_ORIGINAL: &str = "The original places";
pub const TO_FOLDER: &str = "Another folder\u{2026}";
pub const RESTORE_HINT: &str = "Existing files are never replaced, and the backup stays as it is.";
pub const RESTORE: &str = "Restore";

pub fn continues(folder: &str) -> String {
    format!("Continues the backup in {folder}. Copies that are already there are checked and not made again.")
}
pub fn chosen_folder(path: &str) -> String {
    format!("Chosen folder: {path}")
}
pub fn load(l: &Load) -> String {
    format!("{} with {}, {}", items(l.items as u64), files(l.files), format_size(l.size))
}
pub fn encrypted(n: u64) -> String {
    format!("Windows keeps {} encrypted for you. The copies will not be encrypted.", files(n))
}
pub fn backup_left_out(n: usize) -> String {
    format!("{} on the list cannot be handled and will not be copied.", items(n as u64))
}
pub fn confirm_backup_delete(l: &Load) -> String {
    format!(
        "Back up {} and then permanently delete the originals? They do not go to the Recycle Bin. The backup will be \
         the only copy.",
        load(l)
    )
}
pub fn refusal(r: &Refusal) -> String {
    match r {
        Refusal::InsideSource => "This folder is inside something you want to back up. Choose another one.".into(),
        Refusal::NotSuitable => "Backups cannot be stored there.".into(),
        Refusal::NoSpace { needed, free } => {
            format!("Not enough space: {} needed, {} free.", format_size(*needed), format_size(*free))
        }
        Refusal::TooLarge(list) => {
            let first: Vec<String> = list.iter().take(3).map(ToString::to_string).collect();
            let more = if list.len() > 3 { ", \u{2026}" } else { "" };
            format!(
                "This drive uses FAT32, which cannot hold files over 4 GB: {}{more}. Take them off the list, or choose \
                 another drive.",
                first.join(", ")
            )
        }
        Refusal::NothingToDo => "Nothing on the list can be backed up.".into(),
        Refusal::System(e) => format!("This folder cannot be used: {e}"),
    }
}
pub fn copying(what: &str, done: u64, all: u64, size: &str, all_size: &str) -> String {
    format!("{what}: {} of {}, {size} of {all_size}", thousands(done), files(all))
}
pub fn backed_up(after: After, n: usize, all: u64) -> String {
    let what = format!("{} with {}", items(n as u64), files(all));
    match after {
        After::Recycle => format!("Backed up and moved to the Recycle Bin: {what}"),
        After::Delete => format!("Backed up and deleted: {what}"),
        After::Keep => format!("Backed up: {what}. The originals are still there."),
    }
}
pub fn backup_stopped(s: &Stop) -> String {
    match s {
        Stop::Cancelled => "You stopped the backup.".into(),
        Stop::Drive(e) if matches!(e.code, 39 | 112) => "The backup stopped, because the drive is full.".into(),
        Stop::Drive(e) => format!("The backup stopped, because the drive does not work or was removed: {e}"),
        Stop::Log(e) => format!("The backup stopped, because the action log could not be written. {e}"),
    }
}
pub fn not_finished(n: usize) -> String {
    format!("{} not finished. The originals are all still there, and the backup can continue.", items(n as u64))
}
pub fn backup_is_in(folder: &str) -> String {
    format!("The backup is in {folder}")
}
pub fn originals_stay(n: usize) -> String {
    format!("{} stayed, or could only be removed in part:", items(n as u64))
}
pub fn made_at(time: &str) -> String {
    format!("Started {} UTC", time.trim_end_matches('Z').replace('T', " "))
}
pub fn unfinished_backup(n: usize) -> String {
    format!("This backup is not finished: {} left.", items(n as u64))
}
pub fn to_folder(path: &str) -> String {
    format!("Another folder: {path}")
}
pub fn restored(n: u64, size: &str) -> String {
    format!("Restored: {}, {size}", files(n))
}
pub fn there(n: u64) -> String {
    format!("{} already in place and unchanged.", files(n))
}
pub fn renamed(n: usize) -> String {
    format!("{} got a new name, because another file has the old one:", files(n as u64))
}
pub fn not_restored(n: usize) -> String {
    format!("{} could not be restored:", items(n as u64))
}
pub fn restore_stopped(s: &RestoreStop) -> String {
    match s {
        RestoreStop::Cancelled => "You stopped before everything was restored.".into(),
        RestoreStop::NoSpace { drive, needed, free } => {
            format!("Not enough space on {drive}: {} needed, {} free.", format_size(*needed), format_size(*free))
        }
        RestoreStop::Drive(e) => format!("Stopped, because a drive does not work or is missing: {e}"),
        RestoreStop::Log(e) => format!("Stopped, because the action log could not be written: {e}"),
    }
}

pub const RECLAIM: &str = "Free up space";
pub const RECLAIM_HINT: &str = "Nothing is selected for you, and nothing is removed without a review.";
pub const EXPLORE: &str = "Explore";
pub const IN_THIS_SCAN: &str = "In this scan";
pub const ON_THIS_COMPUTER: &str = "On this computer";
pub const SAFE: &str = "Safe";
pub const REVIEW: &str = "Review";
pub const ADVANCED: &str = "Advanced";
pub const SHOW: &str = "Show";
pub const SEARCH: &str = "Search";
pub const SEARCH_AGAIN: &str = "Search again";
pub const NONE: &str = "Nothing found";
pub const EMPTY: &str = "Empty";
pub const CLEAN: &str = "Clean\u{2026}";
pub const MEASURING: &str = "Looking at temporary files and caches\u{2026}";
pub const DUPLICATE: &str = "duplicate";
pub const DUPLICATES: &str = "Duplicates";
pub const DUPLICATES_ABOUT: &str =
    "Files and folders with exactly the same contents. The files are read completely, which can take a while.";
pub const MIN_SIZES: [(&str, u64); 5] = [
    ("All files", 1),
    ("Over 100 KB", 100 << 10),
    ("Over 1 MB", 1 << 20),
    ("Over 10 MB", 10 << 20),
    ("Over 100 MB", 100 << 20),
];
pub const APP_DATA: &str = "Also program data";
pub const APP_DATA_HINT: &str = "AppData, and folders of development tools such as .git or node_modules. Programs often need every copy of their own files. Windows and Program Files are never searched.";
/// What counts as a large old file.
pub const LARGE: u64 = 100 << 20;
pub const BIN_ABOUT: &str = "Files you deleted. They use space until the Recycle Bin is emptied.";
pub const OPEN_BIN: &str = "Look inside\u{2026}";
pub const UPDATES: &str = "Windows updates and components";
pub const UPDATES_ABOUT: &str = "Old versions of Windows files must be removed by Windows itself. Its settings show how much \
     space they take under \"Temporary files\".";
pub const OPEN_SETTINGS: &str = "Open Windows settings";
pub const BACK: &str = "\u{2039} Back";
pub const FOLDERS_TAB: &str = "Folders";
pub const KEEP: &str = "Keep in each group:";
pub const KEEP_NEWEST: &str = "The newest";
pub const KEEP_OLDEST: &str = "The oldest";
pub const KEEP_IN: &str = "Those in a folder\u{2026}";
pub const KEEP_IN_HINT: &str =
    "Copies in the folder stay, all others are selected. Groups without a copy there do not change.";
pub const CHOOSE_NONE: &str = "Select none";
pub const ADD_ALL: &str = "Select all";
pub const PROTECT: &str = "Protect a folder\u{2026}";
pub const PROTECT_HINT: &str = "Copies in a protected folder are never selected.";
pub const UNPROTECT: &str = "Click to end the protection";
pub const FORGET: &str = "Clear results";
pub const FORGET_HINT: &str = "Forgets the groups and takes their copies off the cleanup list";
pub const LAST_COPY_HINT: &str = "One copy in each group always stays.";
pub const NO_DUPLICATES: &str = "No duplicates of this kind.";
pub const GOES: &str = "in cleanup list";
pub const STAYS: &str = "stays";
pub const IS_PROTECTED: &str = "protected";
pub const FOLDER_LISTED: &str = "folder in cleanup list";
pub const NEEDS_ADMIN: &str = "Some folders can only be read by an administrator, so they are left out.";
pub const STOPPED: &str = "Stopped before everything was done.";

pub fn risk_hint(r: Risk) -> &'static str {
    match r {
        Risk::Safe => "Programs create these files again when they need them.",
        Risk::Review => "Look at the list before you remove anything.",
        Risk::Advanced => "Only if you know what these files are for.",
    }
}
pub fn kind(k: Kind) -> (&'static str, &'static str) {
    match k {
        Kind::OldFiles => (
            "Large files you have not changed",
            "Files over 100 MB. You may still use them: Windows does not reliably record when a file was last opened.",
        ),
        Kind::Downloads => (
            "Old installers and archives",
            "Setup programs and archives in your Downloads folder that are more than 30 days old.",
        ),
        Kind::EmptyFolders => {
            ("Empty folders", "Folders without a single file. Removing them tidies up but frees no space.")
        }
    }
}
/// Name and explanation of a known place.
pub fn known(k: Known) -> (&'static str, &'static str) {
    const BROWSER: &str = "Copies of web pages and images. Cookies, passwords and history are not touched. Pages load a \
         little slower the first time.";
    match k {
        Known::UserTemp => {
            ("Your temporary files", "Files programs left behind. Anything from the last 24 hours stays.")
        }
        Known::WindowsTemp => ("Temporary files of Windows", "Files services and installers left behind."),
        Known::Thumbnails => ("Thumbnails", "Small previews for Explorer, which makes them again when needed."),
        Known::CrashDumps => {
            ("Crash dumps", "Memory contents of crashed programs. Keep them if somebody still looks into a crash.")
        }
        Known::ErrorReports => ("Error reports", "Reports Windows collected about problems with programs."),
        Known::Chrome => ("Chrome cache", BROWSER),
        Known::Edge => ("Edge cache", BROWSER),
        Known::Brave => ("Brave cache", BROWSER),
        Known::Firefox => ("Firefox cache", BROWSER),
        Known::Npm => ("npm cache", "Downloaded JavaScript packages. npm downloads them again when needed."),
        Known::Pip => ("pip cache", "Downloaded Python packages. pip downloads them again when needed."),
        Known::NuGetDownloads => ("NuGet download cache", "Answers of package servers. NuGet asks again when needed."),
        Known::CargoDownloads => {
            ("Cargo download cache", "Downloaded Rust packages. Cargo downloads them again when needed.")
        }
        Known::CargoSources => {
            ("Cargo package sources", "Unpacked Rust packages. The next build unpacks or downloads them again.")
        }
        Known::NuGetPackages => (
            "NuGet packages",
            "Packages your .NET projects use directly. Projects do not build until they are downloaded again, which \
             fails for packages that are no longer offered.",
        ),
    }
}
pub fn nothing_to_clean(names: &str) -> String {
    format!("Nothing old enough to clean: {names}")
}
pub fn folders(n: u64) -> String {
    if n == 1 { "1 folder".into() } else { format!("{} folders", thousands(n)) }
}
pub fn groups(n: usize) -> String {
    if n == 1 { "in 1 group".into() } else { format!("in {} groups", thousands(n as u64)) }
}
pub fn comparing(full: bool, done: &str, all: &str) -> String {
    let what = if full { "Reading complete files" } else { "Comparing first and last blocks" };
    format!("{what}: {done} of {all}")
}
pub fn protected_folder(path: &str) -> String {
    format!("{path} \u{d7}")
}
pub fn chosen(n: usize, size: &str) -> String {
    format!("{} selected, {size}.", if n == 1 { "1 copy".into() } else { format!("{} copies", thousands(n as u64)) })
}
pub fn not_compared(n: usize) -> String {
    format!("{} could not be compared", files(n as u64))
}
pub fn copies(n: usize, size: &str, files_inside: Option<u64>) -> String {
    let inside = files_inside.map_or(String::new(), |f| format!(" with {}", files(f)));
    format!("{n} copies, {size} each{inside}")
}
pub fn can_free(size: &str) -> String {
    format!("{size} can be freed")
}
pub fn keeps(path: &str) -> String {
    format!("This copy stays: {path}")
}
pub fn select(path: &str) -> String {
    format!("Select {path}")
}
pub fn no_copy_there(n: usize) -> String {
    format!(
        "{} without a copy in that folder did not change",
        if n == 1 { "1 group".into() } else { format!("{n} groups") }
    )
}
pub fn recent(n: u64) -> String {
    format!("{} from the last 24 hours, or next to newer ones, will stay.", files(n))
}
pub fn confirm_place(n: &str, size: &str) -> String {
    format!("Permanently delete {n} ({size})? They do not go to the Recycle Bin, and this cannot be undone.")
}
pub fn delete_files(n: &str) -> String {
    format!("Delete {n} permanently")
}
pub fn deleting(done: u64, all: u64) -> String {
    format!("Deleting permanently: {} of {}", thousands(done), files(all))
}
pub fn deleted(n: &str, size: &str) -> String {
    format!("Deleted permanently: {n}, {size}")
}
pub fn files_stayed(n: usize) -> String {
    format!("{} stayed:", items(n as u64))
}

pub const LINK: &str = "link, not entered";
pub const CLOUD_ONLY: &str = "online only";
pub const EXCLUDED: &str = "excluded";
pub const UNREAD: &str = "not readable";
pub const COUNTED_ELSEWHERE: &str = "same file as another name, counted there";

pub fn category(c: Category) -> &'static str {
    match c {
        Category::Video => "Video",
        Category::Images => "Images",
        Category::Audio => "Audio",
        Category::Documents => "Documents",
        Category::Archives => "Archives",
        Category::Code => "Code",
        Category::Applications => "Applications",
        Category::System => "System",
        Category::Other => "Other",
    }
}

pub fn free_of(free: &str, total: &str) -> String {
    format!("{free} free of {total}")
}
pub fn rest(items: u32) -> String {
    format!("{} smaller items", thousands(u64::from(items)))
}
pub fn reading(items: u64, size: &str) -> String {
    format!("Reading: {} items, {size} so far", thousands(items))
}
pub fn checking(items: u64) -> String {
    format!("Checking sizes of {} items", thousands(items))
}
pub fn done(files: u64, folders: u64, seconds: f64) -> String {
    format!("{} files in {} folders, scanned in {seconds:.1} s", thousands(files), thousands(folders))
}
pub fn stopped(files: u64) -> String {
    format!("Stopped early: only {} files were read, so all figures are incomplete", thousands(files))
}
pub fn unaccounted(drive: &str, size: &str) -> String {
    format!("{drive} {size} not visible to the scan")
}
pub fn unaccounted_hint(used: &str, found: &str, table: Option<&str>) -> String {
    let table = table.map_or(String::new(), |t| format!(", and the file table of the drive takes {t}"));
    format!(
        "Windows reports {used} in use. The scan found {found} in files{table}. The rest is in folders that need \
         administrator rights, in restore points and in other areas Windows hides."
    )
}
pub fn used(size: &str, percent: f32) -> String {
    format!("{size} used, {percent:.0} %")
}
pub fn only(kind: &str) -> String {
    format!("Only {kind} \u{d7}")
}
pub fn map_of(folder: &str) -> String {
    format!("Treemap of {folder}")
}
pub fn unread_folders(n: usize) -> String {
    if n == 1 { "1 folder not readable".into() } else { format!("{} folders not readable", thousands(n as u64)) }
}
pub fn matches(files: u64, size: &str) -> String {
    format!("{} matching files, {size}", thousands(files))
}
pub fn in_folder(title: &str, folder: &str) -> String {
    format!("{title} in {folder}")
}
pub fn first(n: usize) -> String {
    format!("showing the {} largest", thousands(n as u64))
}
pub fn could_not(what: &str, why: &str) -> String {
    format!("{what} did not work: {why}")
}
pub fn could_not_start(why: &str) -> String {
    format!("The window could not be opened: {why}")
}
pub fn files(n: u64) -> String {
    if n == 1 { "1 file".into() } else { format!("{} files", thousands(n)) }
}

pub fn items(n: u64) -> String {
    if n == 1 { "1 item".into() } else { format!("{} items", thousands(n)) }
}
pub fn cleanup_button(n: usize) -> String {
    if n == 0 { CLEANUP.into() } else { format!("{CLEANUP} ({n})") }
}
pub fn take_off(path: &str) -> String {
    format!("Take off {path}")
}
pub fn contents_of(path: &str) -> String {
    format!("Contents of {path}")
}
pub fn selected(f: &Figures) -> String {
    format!("{} with {}, {}", items(f.items as u64), files(f.files), format_size(f.allocated))
}
pub fn frees(size: &str) -> String {
    format!("The Recycle Bin keeps the space in use until it is emptied. Then {size} will be free.")
}
pub fn left_out(n: usize) -> String {
    format!("{} will not be touched, for the reason shown.", items(n as u64))
}
pub fn confirm_delete(f: &Figures) -> String {
    format!("Permanently delete {}? They do not go to the Recycle Bin, and this cannot be undone.", selected(f))
}
pub fn delete_now(n: usize) -> String {
    format!("Delete {} permanently", items(n as u64))
}
pub fn cleaning(method: Method, done: u64, all: usize) -> String {
    let what = match method {
        Method::Recycle => "Moving to the Recycle Bin",
        Method::Delete => "Deleting permanently",
    };
    format!("{what}: {} of {}", thousands(done), items(all as u64))
}
pub fn removed(method: Method, n: usize, size: &str) -> String {
    let n = n as u64;
    match method {
        Method::Recycle => format!("Moved to the Recycle Bin: {}, {size}", items(n)),
        Method::Delete => format!("Deleted permanently: {}, {size}", items(n)),
    }
}
pub fn not_started(n: usize) -> String {
    format!("Stopped before {} could be handled.", items(n as u64))
}
pub fn free_change(change: i64, size: &str) -> String {
    match change {
        0 => "Free space did not change.".into(),
        1.. => format!("Free space grew by {size}."),
        _ => format!("Free space shrank by {size}, because other programs wrote files meanwhile."),
    }
}
pub fn stayed(n: usize) -> String {
    format!("{} stayed or could only be removed in part:", items(n as u64))
}
pub fn partly(path: &str, n: usize) -> String {
    format!("{path}: removed except for {}", items(n as u64))
}
pub fn bin(n: u64, size: &str) -> String {
    if n == 0 { "empty".into() } else { format!("{}, {size}", items(n)) }
}
pub fn empty_drive(root: &str) -> String {
    format!("Empty {}\u{2026}", root.trim_end_matches('\\'))
}
pub fn confirm_empty(n: u64, size: &str) -> String {
    format!("Delete {} ({size}) from the Recycle Bin for good? This cannot be undone.", items(n))
}

/// `1234567` as `1,234,567`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn fast_scan_of(drive: &str) -> String {
    format!("Fast scan of {drive}")
}

pub fn fast_read(records: u64) -> String {
    format!("Reading the file table: {} entries", thousands(records))
}

pub fn no_fast_scan(why: &str) -> String {
    format!("This is the standard scan, because the fast scan did not work: {why}")
}

pub fn exported(path: &str) -> String {
    format!("Exported to {path}")
}

pub fn file_exists(path: &str) -> String {
    format!("{path} exists already and was not changed. Please choose another name.")
}

pub fn saved_facts(size: &str, files: u64) -> String {
    format!("{size}, {} files", thousands(files))
}

pub fn saved_from(taken: &str) -> String {
    format!("Saved scan from {taken}, only for viewing")
}

pub fn exclusions_apply(n: usize) -> String {
    if n == 1 { "1 exclusion applies to every scan".into() } else { format!("{n} exclusions apply to every scan") }
}

pub fn compared(before: &str, after: &str) -> String {
    format!("{before} compared with {after}")
}

pub fn compared_total(change: &str, before: &str, after: &str) -> String {
    format!("{change} ({before} before, {after} after)")
}

pub fn small_changes(n: u64) -> String {
    format!("{} items with smaller changes", thousands(n))
}

pub fn other_drive(drives: &str) -> String {
    format!("{drives} was another drive in the older scan.")
}

pub fn only_once(names: &str) -> String {
    format!("Only one of the scans contains {names}, so it is left out here.")
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands() {
        for (n, s) in [(0, "0"), (999, "999"), (1000, "1,000"), (1_234_567, "1,234,567")] {
            assert_eq!(super::thousands(n), s);
        }
    }
}
