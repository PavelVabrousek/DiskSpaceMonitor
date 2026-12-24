//! Every text of the interface, in one place for translation.

use dsm_core::stats::Category;

pub const APP: &str = "DiskSpaceMonitor";
pub const START_HINT: &str = "Choose what to scan. Scanning only reads and never changes your files.";
pub const LOADING_DRIVES: &str = "Looking for drives…";
pub const SCAN: &str = "Scan";
pub const SCAN_SELECTED: &str = "Scan selected drives";
pub const CHOOSE_FOLDER: &str = "Choose a folder…";
pub const REFRESH: &str = "Refresh";
pub const VIRTUAL_DRIVE: &str = "Probably a virtual drive that repeats the figures of another drive";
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
pub const EXCLUSIONS_LATER: &str = "Changes here apply to the next scan.";
pub const ADD: &str = "Add";
pub const REMOVE: &str = "Remove";
pub const SKIPPED_TITLE: &str = "Folders that could not be read";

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

#[cfg(test)]
mod tests {
    #[test]
    fn thousands() {
        for (n, s) in [(0, "0"), (999, "999"), (1000, "1,000"), (1_234_567, "1,234,567")] {
            assert_eq!(super::thousands(n), s);
        }
    }
}
