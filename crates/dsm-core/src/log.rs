//! The action log: one line of JSON for every step, written before and after each item.

use crate::export::format_time;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// About to touch the item.
    Start,
    Done,
    /// Some contents of a folder could not be removed.
    Partly,
    Skipped,
    Failed,
    /// The user was told about a start without an end.
    Noticed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Recycle,
    Delete,
    EmptyRecycleBin,
    /// The path is the folder of the backup.
    Backup,
    Restore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// UTC.
    pub time: String,
    pub action: Kind,
    pub event: Event,
    pub path: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

pub struct ActionLog {
    file: File,
}

impl ActionLog {
    /// Adds to the file, and creates it and its folder if needed.
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new().append(true).create(true).open(path)?;
        // After a power cut the last line can be incomplete. A new line keeps the rest readable.
        if file.metadata()?.len() > 0 {
            file.write_all(b"\n")?;
        }
        Ok(Self { file })
    }

    /// Returns only after the line is on the disk.
    pub fn write(&mut self, action: Kind, event: Event, path: &str, bytes: u64, message: String) -> io::Result<()> {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let time = format_time((unix + 11_644_473_600) * 10_000_000);
        let line = Line { time, action, event, path: path.to_owned(), bytes, message };
        let mut text = serde_json::to_vec(&line)?;
        text.push(b'\n');
        self.file.write_all(&text)?;
        self.file.sync_data()
    }
}

/// Items that were started but have no result, because the app or the computer stopped.
pub fn unfinished(path: &Path) -> io::Result<Vec<Line>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut open: Vec<Line> = Vec::new();
    for l in BufReader::new(file).split(b'\n') {
        let Ok(line) = serde_json::from_slice::<Line>(&l?) else { continue };
        open.retain(|o| o.path != line.path);
        if line.event == Event::Start {
            open.push(line);
        }
    }
    Ok(open)
}

/// The other files of the app are next to the action log.
pub fn settings_path(log: &Path) -> PathBuf {
    log.with_file_name("settings.json")
}

pub fn scans_folder(log: &Path) -> PathBuf {
    log.with_file_name("scans")
}

/// `%LOCALAPPDATA%\DiskSpaceMonitor\actions.jsonl`
pub fn default_path(local_app_data: &Path) -> PathBuf {
    local_app_data.join("DiskSpaceMonitor").join("actions.jsonl")
}
