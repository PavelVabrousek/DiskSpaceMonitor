//! What the window remembers between two starts. None of it can weaken a safety rule.

use crate::tree::SizeMode;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Like Windows.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub size: SizeMode,
    pub theme: Theme,
    /// Size of everything in the window.
    pub zoom_percent: u32,
    /// Left out of every scan.
    pub exclusions: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { size: SizeMode::default(), theme: Theme::default(), zoom_percent: 100, exclusions: Vec::new() }
    }
}

impl Settings {
    pub const ZOOM: std::ops::RangeInclusive<u32> = 60..=250;

    /// The usual settings if there is no file yet.
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match std::fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            r => r?,
        };
        let mut s: Self = serde_json::from_slice(&text)?;
        s.zoom_percent = s.zoom_percent.clamp(*Self::ZOOM.start(), *Self::ZOOM.end());
        Ok(s)
    }

    /// Replaces the file in one step, so it is complete even after a power cut.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = path.with_extension("json.new");
        let mut f = std::fs::File::create(&new)?;
        f.write_all(&serde_json::to_vec_pretty(self)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&new, path)
    }
}
