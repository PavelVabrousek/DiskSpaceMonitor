//! Reports as CSV and JSON. Names with invalid Unicode are written with replacement characters.

use crate::platform::{SysError, VolumeInfo};
use crate::scan::ScanSummary;
use crate::stats::{self, Category, CategoryStat, DriveBalance, TypeStat};
use crate::tree::{NodeId, SizeMode, Totals, Tree, flag};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Write};

/// Seconds between 1601, where Windows starts counting, and 1970.
const EPOCH_1970: i64 = 11_644_473_600;

/// `2026-12-24T15:30:00Z`, or an empty text if the file system gave no time.
pub fn format_time(ticks: i64) -> String {
    if ticks <= 0 {
        return String::new();
    }
    let secs = ticks / 10_000_000 - EPOCH_1970;
    let (days, s) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to calendar date, with years starting in March so leap days come last.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Sizes in units of 1024, as Windows Explorer shows them.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut unit = 0;
    while v >= 999.95 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    // One decimal of a terabyte would hide 50 GB.
    if unit >= 3 { format!("{v:.3} {}", UNITS[unit]) } else { format!("{v:.1} {}", UNITS[unit]) }
}

fn state(t: &Tree, n: NodeId) -> String {
    [
        (flag::LINK, "link"),
        (flag::CLOUD_ONLY, "cloud-only"),
        (flag::EXCLUDED, "excluded"),
        (flag::UNREAD, "unread"),
        (flag::HARD_LINK, "hard-link"),
        (flag::COUNTED_ELSEWHERE, "counted-elsewhere"),
    ]
    .iter()
    .filter(|(f, _)| t.has(n, *f))
    .map(|(_, s)| *s)
    .collect::<Vec<_>>()
    .join(" ")
}

/// One row per item.
pub fn write_csv(t: &Tree, out: impl Write) -> io::Result<()> {
    let mut w = csv::Writer::from_writer(out);
    w.write_record(["path", "kind", "logical_bytes", "allocated_bytes", "files", "modified_utc", "state"])?;
    for n in t.descendants(NodeId::TOP).filter(|n| !t.has(*n, flag::REMOVED)) {
        let dir = t.has(n, flag::DIR);
        w.write_record([
            t.path(n).to_string(),
            if dir { "folder" } else { "file" }.to_owned(),
            t.size(n, SizeMode::Logical).to_string(),
            t.size(n, SizeMode::Allocated).to_string(),
            if dir { t.totals(n).files.to_string() } else { String::new() },
            format_time(t.modified(n)),
            state(t, n),
        ])?;
    }
    w.flush()
}

#[derive(Serialize)]
pub struct Report<'a> {
    pub format: u32,
    pub complete: bool,
    pub seconds: f64,
    pub roots: Vec<RootReport<'a>>,
    /// Empty after a cancelled scan, because there is nothing to compare.
    pub drives: Vec<DriveBalance>,
    pub categories: BTreeMap<Category, CategoryStat>,
    pub types: Vec<TypeStat>,
    pub largest_files: Vec<FileReport>,
    pub skipped: Vec<&'a SysError>,
}

#[derive(Serialize)]
pub struct RootReport<'a> {
    pub path: String,
    pub totals: Totals,
    pub volume: &'a VolumeInfo,
}

#[derive(Serialize)]
pub struct FileReport {
    pub path: String,
    pub logical: u64,
    pub allocated: u64,
    pub modified_utc: String,
}

impl<'a> Report<'a> {
    pub fn new(t: &'a Tree, summary: &ScanSummary, mode: SizeMode, largest: usize) -> Self {
        let types = stats::file_types(t, NodeId::TOP, mode);
        Self {
            format: 1,
            complete: !summary.cancelled,
            seconds: summary.elapsed.as_secs_f64(),
            roots: t
                .roots()
                .map(|(n, r)| RootReport { path: r.path.to_string(), totals: t.totals(n), volume: &r.volume })
                .collect(),
            drives: if summary.cancelled { Vec::new() } else { stats::drive_balance(t) },
            categories: stats::categories(&types),
            types,
            largest_files: stats::largest_files(t, NodeId::TOP, mode, largest)
                .into_iter()
                .map(|n| FileReport {
                    path: t.path(n).to_string(),
                    logical: t.size(n, SizeMode::Logical),
                    allocated: t.size(n, SizeMode::Allocated),
                    modified_utc: format_time(t.modified(n)),
                })
                .collect(),
            skipped: t.skipped().iter().map(|(_, e)| e).collect(),
        }
    }

    pub fn write_json(&self, out: impl Write) -> io::Result<()> {
        serde_json::to_writer_pretty(out, self).map_err(io::Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::format_time;

    #[test]
    fn dates() {
        assert_eq!(format_time(0), "");
        let at = |unix: i64| format_time((unix + super::EPOCH_1970) * 10_000_000);
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_798_126_224), "2026-12-24T15:30:24Z");
    }
}
