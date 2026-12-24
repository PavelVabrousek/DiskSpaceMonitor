//! Places that must never be removed. No setting can turn this off.

use crate::path::WinPath;

/// Folders of this computer that need protection. The operating system layer fills this in.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// Protected with everything inside, such as the Windows folder.
    pub whole: Vec<WinPath>,
    /// Protected themselves, but not their contents, such as Documents.
    pub itself: Vec<WinPath>,
    /// The folder with the user profiles. Protects itself and each profile folder.
    pub profiles: Option<WinPath>,
}

/// Names directly on any drive that belong to Windows.
const ROOT_NAMES: [&str; 14] = [
    "$recycle.bin",
    "$winreagent",
    "$sysreset",
    "system volume information",
    "recovery",
    "boot",
    "efi",
    "config.msi",
    "bootmgr",
    "bootnxt",
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "dumpstack.log.tmp",
];

impl Places {
    /// True if the item, or something inside it, must stay.
    pub fn protects(&self, path: &WinPath) -> bool {
        let text = path.to_string().replace('/', "\\").to_lowercase();
        let text = match (text.strip_prefix(r"\\?\unc\"), text.strip_prefix(r"\\?\")) {
            (Some(share), _) => format!(r"\\{share}"),
            (_, Some(plain)) => plain.to_owned(),
            _ => text,
        };
        let path = &WinPath::from(text.as_str());
        // Parts below the drive or the network share.
        let parts: Vec<&str> = if let Some(unc) = text.strip_prefix(r"\\") {
            unc.split('\\').skip(2).filter(|p| !p.is_empty()).collect()
        } else {
            match text.as_bytes() {
                [b'a'..=b'z', b':', b'\\', ..] => text[3..].split('\\').filter(|p| !p.is_empty()).collect(),
                // Anything that is not a full path is not understood, so it is not touched.
                _ => return true,
            }
        };
        if parts.iter().any(|p| *p == "." || *p == "..") {
            return true;
        }
        let Some(first) = parts.first() else { return true };
        if ROOT_NAMES.contains(first) {
            return true;
        }
        if self.whole.iter().any(|w| path.is_within(w) || w.is_within(path)) {
            return true;
        }
        if self.itself.iter().any(|w| w.is_within(path)) {
            return true;
        }
        if let Some(users) = &self.profiles {
            if users.is_within(path) {
                return true;
            }
            if path.is_within(users) {
                let depth = users.to_string().split('\\').filter(|p| !p.is_empty()).count() - 1;
                match parts.get(depth..) {
                    // A profile folder, or its settings file.
                    Some([_]) => return true,
                    Some([_, name]) if name.starts_with("ntuser") => return true,
                    _ => {}
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places {
        let v = |l: &[&str]| l.iter().map(|s| WinPath::from(*s)).collect();
        Places {
            whole: v(&[r"C:\Windows", r"C:\Program Files"]),
            itself: v(&[r"C:\Users\Ann\Documents", r"C:\Users\Ann\AppData\Local"]),
            profiles: Some(r"C:\Users".into()),
        }
    }

    #[test]
    fn system_places_stay() {
        for p in [
            r"C:\",
            "C:",
            r"D:\",
            r"\\server\share",
            r"\\server\share\",
            r"c:\windows",
            r"C:\WINDOWS\System32\x.dll",
            r"C:\Program Files\App",
            r"C:\pagefile.sys",
            r"D:\System Volume Information\x",
            r"D:\$RECYCLE.BIN",
            r"C:\Users",
            r"C:\Users\Ann",
            r"C:\Users\Bob\",
            r"C:\Users\Ann\NTUSER.DAT",
            r"C:\Users\Ann\AppData",
            r"C:\Users\Ann\Documents",
            r"C:\Temp\..\Windows",
            r"C:/Windows/x",
            r"\\?\C:\Windows\x",
            "Windows",
            r"\Windows",
            "",
        ] {
            assert!(places().protects(&p.into()), "{p}");
        }
    }

    #[test]
    fn own_files_can_go() {
        for p in [
            r"C:\Users\Ann\Documents\old.txt",
            r"C:\Users\Ann\AppData\Local\Cache",
            r"C:\Users\Ann\Videos",
            r"C:\Windows.old.zip",
            r"C:\Games",
            r"D:\Photos\Boot",
            r"\\server\share\x",
        ] {
            assert!(!places().protects(&p.into()), "{p}");
        }
    }
}
