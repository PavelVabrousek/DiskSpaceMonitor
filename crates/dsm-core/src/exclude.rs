//! User-defined exclusions.

use crate::path::WinPath;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

/// Patterns ignore letter case. A pattern without a separator, such as `*.iso`, is compared
/// with names; one with a separator, such as `C:\Games\*`, with full paths.
#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    names: GlobSet,
    paths: GlobSet,
}

impl Exclusions {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Result<Self, globset::Error> {
        let (mut names, mut paths) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        for p in patterns {
            let p = p.as_ref().replace('\\', "/");
            let p = p.trim_end_matches('/');
            let glob =
                GlobBuilder::new(p).case_insensitive(true).literal_separator(true).backslash_escape(false).build()?;
            if p.contains('/') {
                paths.add(glob);
            } else {
                names.add(glob);
            }
        }
        Ok(Self { names: names.build()?, paths: paths.build()? })
    }

    pub fn is_excluded(&self, folder: &WinPath, name: &[u8]) -> bool {
        (!self.names.is_empty() && self.names.is_match(crate::path::display_name(name)))
            || (!self.paths.is_empty() && self.paths.is_match(folder.join(name).to_string().replace('\\', "/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_paths() {
        let e = Exclusions::new(&["*.ISO", r"C:\Games\", r"D:\a\**\tmp"]).unwrap();
        let hit = |dir: &str, name: &str| e.is_excluded(&dir.into(), name.as_bytes());
        assert!(hit(r"C:\x", "win.iso"));
        assert!(hit(r"C:\", "games"));
        assert!(!hit(r"D:\", "games"));
        assert!(hit(r"D:\a\b\c", "tmp"));
        assert!(!hit(r"D:\b", "tmp"));
    }
}
