//! Writing to the disk in memory, and the drive `E:\` that can fail in many ways.

use super::{Disk, Item, State, fail};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;

/// How the drive `E:\` behaves.
pub struct Usb {
    pub file_system: &'static str,
    pub free: u64,
    /// Everything fails after this many bytes, as if the drive was unplugged.
    pub unplug_after: Option<u64>,
    /// Files of this size come back from the drive with a wrong byte.
    pub damage_size: Option<u64>,
    /// Cancels the job after this many bytes.
    pub cancel_after: Option<(u64, CancelToken)>,
    pub written: u64,
    pub disk: u32,
}

impl Default for Usb {
    fn default() -> Self {
        Self {
            file_system: "NTFS",
            free: 1 << 40,
            unplug_after: None,
            damage_size: None,
            cancel_after: None,
            written: 0,
            disk: 1,
        }
    }
}

pub fn resolve(s: &State, path: &WinPath) -> Result<RootInfo, SysError> {
    s.plugged(path)?;
    let p = path.to_string();
    if p.len() > 3 && !s.items.contains_key(&p) {
        return Err(fail(path, 3));
    }
    let usb = p.starts_with("E:");
    let root = if usb { r"E:\" } else { r"C:\" };
    let volume = VolumeInfo {
        root: root.into(),
        label: String::new(),
        file_system: if usb { s.usb.file_system } else { "NTFS" }.into(),
        kind: DriveKind::Fixed,
        total: 1 << 40,
        free: if usb { s.usb.free } else { 100_000_000 + s.deleted.len() as u64 },
        serial: 1,
        seek_penalty: None,
        file_table: None,
        cluster: 4096,
        disk: Some(if usb { s.usb.disk } else { 0 }),
        external: usb,
    };
    Ok(RootInfo { path: path.clone(), is_volume_root: p == root, volume })
}

impl State {
    pub fn plugged(&self, path: &WinPath) -> Result<(), SysError> {
        let gone = self.usb.unplug_after.is_some_and(|n| self.usb.written >= n);
        if gone && path.to_string().starts_with("E:") { Err(fail(path, 1167)) } else { Ok(()) }
    }

    fn create(&mut self, path: &WinPath, i: Item) -> Result<(), SysError> {
        self.plugged(path)?;
        let up = path.parent().unwrap().to_string();
        if up.len() > 3 && !self.items.contains_key(&up) {
            return Err(fail(path, 3));
        }
        self.items.insert(path.to_string(), i);
        Ok(())
    }

    pub fn read(&self, path: &str, offset: u64, buf: &mut [u8]) -> usize {
        let i = self.items[path];
        let n = (i.size.saturating_sub(offset)).min(buf.len() as u64) as usize;
        let data = self.data.get(path);
        for (k, b) in buf[..n].iter_mut().enumerate() {
            let at = offset + k as u64;
            *b = data.map_or_else(|| i.byte(at), |d| d[at as usize]);
        }
        n
    }
}

/// Used for both states of a temporary file.
struct Part<'a> {
    disk: &'a Disk,
    path: WinPath,
    keep: bool,
}

impl Drop for Part<'_> {
    fn drop(&mut self) {
        let mut s = self.disk.0.lock().unwrap();
        if !self.keep && s.plugged(&self.path).is_ok() {
            s.items.remove(&self.path.to_string());
            s.data.remove(&self.path.to_string());
        }
    }
}

impl<'a> NewFile<'a> for Part<'a> {
    fn write(&mut self, data: &[u8]) -> Result<(), SysError> {
        let mut s = self.disk.0.lock().unwrap();
        s.plugged(&self.path)?;
        let p = self.path.to_string();
        if p.starts_with("E:") {
            if s.usb.free < data.len() as u64 {
                return Err(fail(&self.path, 112));
            }
            s.usb.free -= data.len() as u64;
            s.usb.written += data.len() as u64;
        }
        if let Some((n, c)) = &s.usb.cancel_after
            && s.usb.written >= *n
        {
            c.cancel();
        }
        s.data.get_mut(&p).unwrap().extend_from_slice(data);
        s.items.get_mut(&p).unwrap().size += data.len() as u64;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<Box<dyn WrittenFile + 'a>, SysError> {
        let mut s = self.disk.0.lock().unwrap();
        s.plugged(&self.path)?;
        let p = self.path.to_string();
        if p.starts_with("E:") && s.usb.damage_size == Some(s.items[&p].size) {
            s.data.get_mut(&p).unwrap()[0] ^= 1;
        }
        drop(s);
        Ok(self)
    }
}

impl OpenContent for Part<'_> {
    fn facts(&self) -> Result<ContentFacts, SysError> {
        let s = self.disk.0.lock().unwrap();
        s.plugged(&self.path)?;
        let i = s.items[&self.path.to_string()];
        Ok(ContentFacts { logical: i.size, modified: i.modified, file_id: i.id })
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, SysError> {
        let s = self.disk.0.lock().unwrap();
        s.plugged(&self.path)?;
        Ok(s.read(&self.path.to_string(), offset, buf))
    }
    fn has_extra_data(&self) -> Result<bool, SysError> {
        Ok(false)
    }
}

impl WrittenFile for Part<'_> {
    fn keep_as(&mut self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        let mut s = self.disk.0.lock().unwrap();
        s.plugged(path)?;
        // Windows ignores letter case.
        if s.items.keys().any(|k| k.eq_ignore_ascii_case(&path.to_string())) {
            return Err(fail(path, 183));
        }
        let old = self.path.to_string();
        let mut i = s.items.remove(&old).unwrap();
        (i.modified, i.attributes) = (stamp.modified, stamp.attributes);
        let data = s.data.remove(&old).unwrap();
        s.data.insert(path.to_string(), data);
        s.create(path, i)?;
        self.keep = true;
        Ok(())
    }
}

impl Writer for Disk {
    fn create_folder(&self, path: &WinPath) -> Result<bool, SysError> {
        let mut s = self.0.lock().unwrap();
        s.plugged(path)?;
        let p = path.to_string();
        if let Some(i) = s.items.get(&p) {
            return if i.attributes & ATTR_DIRECTORY != 0 { Ok(false) } else { Err(fail(path, 183)) };
        }
        if p.len() <= 3 {
            return Ok(false);
        }
        s.create(path, Item { attributes: ATTR_DIRECTORY, ..Default::default() })?;
        Ok(true)
    }

    fn create_part<'a>(&'a self, path: &WinPath) -> Result<Box<dyn NewFile<'a> + 'a>, SysError> {
        let mut s = self.0.lock().unwrap();
        s.create(path, Item { links: 1, ..Default::default() })?;
        s.data.insert(path.to_string(), Vec::new());
        Ok(Box::new(Part { disk: self, path: path.clone(), keep: false }))
    }

    fn stamp_folder(&self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        self.change(&path.to_string(), |i| i.modified = stamp.modified);
        Ok(())
    }

    fn append(&self, path: &WinPath, data: &[u8]) -> Result<(), SysError> {
        let mut s = self.0.lock().unwrap();
        s.plugged(path)?;
        let p = path.to_string();
        if !s.items.contains_key(&p) {
            s.create(path, Item { links: 1, ..Default::default() })?;
        }
        s.data.entry(p.clone()).or_default().extend_from_slice(data);
        s.items.get_mut(&p).unwrap().size += data.len() as u64;
        Ok(())
    }

    fn open_direct(&self, path: &WinPath) -> Result<Box<dyn OpenContent + '_>, SysError> {
        self.open_content(path, Guard::None)
    }
}
