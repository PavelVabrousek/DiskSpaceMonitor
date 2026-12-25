//! Reads records of the NTFS file table (MFT) and turns them into folders.
//!
//! Only names, sizes, dates and attributes are taken over. The contents of small files are
//! stored in the same records, and nothing here ever passes them on.
//!
//! Everything comes from a disk that may be damaged, or from another process. So every
//! position is checked, and a folder can never contain itself.

use crate::fast::FastError;
use crate::path::encode_wide;
use crate::platform::*;
use crate::scan::CancelToken;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// The number of the root folder in every NTFS file table.
pub const ROOT: u32 = 5;
/// Records below this number belong to the file system itself. Windows does not list them.
const FIRST_USER_RECORD: u32 = 24;
/// Number part of a file reference. The upper 16 bits count how often the record was reused.
const NUMBER: u64 = 0xFFFF_FFFF_FFFF;

const TAG_WOF: u32 = 0x8000_0017;
/// Cloud placeholders. The third digit from the right varies.
fn is_cloud_tag(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}
fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    bytes(b, at).map(u16::from_le_bytes)
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    bytes(b, at).map(u32::from_le_bytes)
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    bytes(b, at).map(u64::from_le_bytes)
}

/// Undoes the protection against half-written records: the last two bytes of every sector
/// are kept elsewhere and replaced by a counter. `None` if the record is damaged.
fn repair(r: &mut [u8]) -> Option<()> {
    if r.get(..4)? != b"FILE" {
        return None;
    }
    let (at, count) = (usize::from(u16_at(r, 4)?), usize::from(u16_at(r, 6)?));
    let sectors = count.checked_sub(1).filter(|n| *n > 0)?;
    let step = r.len() / sectors;
    if step < 256 || step * sectors != r.len() {
        return None;
    }
    let check: [u8; 2] = bytes(r, at)?;
    for i in 0..sectors {
        let real: [u8; 2] = bytes(r, at + 2 + i * 2)?;
        let end = r.get_mut((i + 1) * step - 2..(i + 1) * step)?;
        if end != check {
            return None;
        }
        end.copy_from_slice(&real);
    }
    Some(())
}

/// One attribute of a record.
struct Attribute<'a> {
    kind: u32,
    /// All bytes, starting with the header.
    raw: &'a [u8],
}

impl<'a> Attribute<'a> {
    fn is_resident(&self) -> bool {
        self.raw.get(8) == Some(&0)
    }
    fn value(&self) -> Option<&'a [u8]> {
        let (len, at) = (u32_at(self.raw, 16)? as usize, usize::from(u16_at(self.raw, 20)?));
        self.raw.get(at..at.checked_add(len)?).filter(|_| self.is_resident())
    }
    fn name(&self) -> Option<&'a [u8]> {
        let (len, at) = (usize::from(*self.raw.get(9)?) * 2, usize::from(u16_at(self.raw, 10)?));
        self.raw.get(at..at + len)
    }
    /// Logical size and space on the disk. `None` for the later parts of a split attribute.
    fn sizes(&self) -> Option<(u64, u64)> {
        if self.is_resident() {
            let len = self.value()?.len() as u64;
            // Windows reports such small contents in steps of eight bytes.
            return Some((len, len.next_multiple_of(8)));
        }
        if u64_at(self.raw, 16)? != 0 {
            return None;
        }
        // Compressed and sparse contents have a field of their own for the space in use.
        let special = u16_at(self.raw, 12)? & 0x80FF != 0;
        Some((u64_at(self.raw, 48)?, u64_at(self.raw, if special { 64 } else { 40 })?))
    }
}

fn attributes(r: &[u8]) -> impl Iterator<Item = Attribute<'_>> {
    let mut at = u16_at(r, 20).map_or(usize::MAX, usize::from);
    std::iter::from_fn(move || {
        let kind = u32_at(r, at).filter(|k| *k != u32::MAX)?;
        let len = u32_at(r, at + 4)? as usize;
        let raw = r.get(at..at.checked_add(len)?).filter(|_| len >= 16)?;
        at += len;
        Some(Attribute { kind, raw })
    })
}

/// A stretch of clusters: where it is in the attribute, where on the disk, and how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    at: u64,
    cluster: u64,
    count: u64,
}

/// Decodes the list of clusters of one attribute. Gaps are left out.
fn runs(a: &Attribute<'_>) -> Option<Vec<Run>> {
    let mut at = u64_at(a.raw, 16)?;
    let mut list = a.raw.get(usize::from(u16_at(a.raw, 32)?)..)?;
    let mut cluster = 0i64;
    let mut out = Vec::new();
    while let Some((&head, rest)) = list.split_first().filter(|(h, _)| **h != 0) {
        let (count_len, move_len) = (usize::from(head & 15), usize::from(head >> 4));
        if count_len == 0 || count_len > 8 || move_len > 8 {
            return None;
        }
        let number = |b: &[u8], signed: bool| {
            let fill = if signed && b.last().is_some_and(|x| x & 0x80 != 0) { 0xFF } else { 0 };
            let mut n = [fill; 8];
            n[..b.len()].copy_from_slice(b);
            i64::from_le_bytes(n)
        };
        let count = u64::try_from(number(rest.get(..count_len)?, false)).ok()?;
        let step = rest.get(count_len..count_len + move_len)?;
        if move_len > 0 {
            cluster = cluster.checked_add(number(step, true))?;
            out.push(Run { at, cluster: u64::try_from(cluster).ok()?, count });
        }
        at = at.checked_add(count)?;
        list = &rest[count_len + move_len..];
    }
    Some(out)
}

/// Where the file table itself is on the disk. A table in many pieces describes them in
/// further records.
#[derive(Debug, Default)]
struct Layout {
    runs: Vec<Run>,
    /// Records that describe further pieces.
    more: Vec<u32>,
    /// Clusters of the list of further records, and its length in bytes, if it is that long.
    list: Option<(Vec<Run>, u64)>,
}

/// Reads record 0, or one of the further records it names.
fn layout(record: &[u8]) -> Option<Layout> {
    let mut l = Layout::default();
    for a in attributes(record) {
        match a.kind {
            0x20 if a.is_resident() => l.more = further_records(a.value()?)?,
            0x20 => l.list = Some((runs(&a)?, u64_at(a.raw, 48)?)),
            0x80 if a.name()?.is_empty() => l.runs.extend(runs(&a).filter(|_| !a.is_resident())?),
            _ => {}
        }
    }
    Some(l)
}

/// The records, apart from the first, that hold parts of the contents.
fn further_records(list: &[u8]) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < list.len() {
        let len = usize::from(u16_at(list, at + 4)?);
        if len < 24 {
            return None;
        }
        let n = u32::try_from(u64_at(list, at + 16)? & NUMBER).ok()?;
        if u32_at(list, at)? == 0x80 && list.get(at + 6) == Some(&0) && n != 0 && !out.contains(&n) {
            out.push(n);
        }
        at += len;
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    /// Reference of the folder that holds it.
    folder: u64,
    text: Vec<u8>,
}

/// What one record says. A file with many names or pieces has several records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    number: u32,
    /// How often this record was used.
    uses: u16,
    /// Reference of the first record of the file, or 0 if this is it.
    base: u64,
    is_dir: bool,
    /// Attributes, modified, and the newest of the times.
    facts: Option<(u32, i64, i64)>,
    tag: u32,
    /// Logical size and space on the disk.
    sizes: Option<(u64, u64)>,
    /// Space of the contents that Windows compressed for itself.
    packed: Option<u64>,
    names: Vec<Name>,
}

/// The result of looking at one record.
#[derive(Debug, PartialEq, Eq)]
enum Record {
    /// Not in use, or nothing in it matters.
    Empty,
    Damaged,
    Part(Part),
}

/// Reads one record. `repaired` if it does not come straight from the disk.
fn read_record(number: u32, r: &mut [u8], repaired: bool) -> Record {
    // Never used, and never written.
    if r.iter().take(4).all(|b| *b == 0) {
        return Record::Empty;
    }
    if !repaired && repair(r).is_none() {
        return Record::Damaged;
    }
    parse(number, r).map_or(Record::Damaged, |p| p.map_or(Record::Empty, Record::Part))
}

fn parse(number: u32, r: &[u8]) -> Option<Option<Part>> {
    let state = u16_at(r, 22)?;
    if r.get(..4)? != b"FILE" || state & 1 == 0 {
        return Some(None);
    }
    let mut p =
        Part { number, uses: u16_at(r, 16)?, base: u64_at(r, 32)?, is_dir: state & 2 != 0, ..Default::default() };
    for a in attributes(r) {
        match a.kind {
            0x10 => {
                let v = a.value()?;
                let time = |at| u64_at(v, at).map(|t| t as i64);
                // Created, modified, changed. The last access is not reliable.
                let (created, modified, changed) = (time(0)?, time(8)?, time(16)?);
                p.facts = Some((u32_at(v, 32)?, modified, created.max(modified).max(changed)));
            }
            0x30 => {
                let v = a.value()?;
                let (len, kind) = (usize::from(*v.get(64)?) * 2, *v.get(65)?);
                // 2: only the short name for old programs.
                if kind != 2 {
                    let mut text = Vec::with_capacity(len / 2);
                    let units = v.get(66..66 + len)?.as_chunks().0;
                    encode_wide(units.iter().map(|u| u16::from_le_bytes(*u)), &mut text);
                    p.names.push(Name { folder: u64_at(v, 0)?, text });
                }
            }
            0x80 => {
                let packed: Vec<u8> = "WofCompressedData".encode_utf16().flat_map(u16::to_le_bytes).collect();
                match a.name()? {
                    [] => p.sizes = p.sizes.or(a.sizes()),
                    n if n == packed => p.packed = p.packed.or(a.sizes().map(|s| s.1)),
                    _ => {}
                }
            }
            0xC0 => p.tag = a.value().and_then(|v| u32_at(v, 0)).unwrap_or(0),
            _ => {}
        }
    }
    Some(Some(p))
}

// ---- reading the table --------------------------------------------------------------------

/// Read access to a whole volume.
pub trait Volume: Sync {
    /// `offset` and the length of `buf` are multiples of the cluster or record size.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), SysError>;
    /// One record in its current state, already repaired. `None` if it is not in use.
    fn record(&self, number: u32) -> Option<Vec<u8>>;
}

/// Where the file table starts and how it is divided.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub cluster_size: u32,
    pub record_size: u32,
    pub first_cluster: u64,
    /// Length of the part of the table that was ever used, in bytes.
    pub table_size: u64,
}

impl Geometry {
    fn is_valid(&self) -> bool {
        let size = |n: u32, max: u32| n.is_power_of_two() && (512..=max).contains(&n);
        size(self.cluster_size, 2 << 20) && size(self.record_size, 1 << 16)
    }

    /// Number of records. `None` if there are more than this program can count.
    pub fn records(&self) -> Option<u32> {
        let n = self.is_valid().then(|| self.table_size / u64::from(self.record_size))?;
        u32::try_from(n).ok().filter(|n| *n < u32::MAX / 2)
    }
}

/// Reads part of an attribute that consists of `runs`.
fn read_runs(v: &dyn Volume, cluster: u64, runs: &[Run], mut at: u64, mut buf: &mut [u8]) -> Result<(), FastError> {
    let gap = FastError::Malformed("a part of it is missing");
    while !buf.is_empty() {
        let in_run = |r: &&Run| (r.at * cluster..(r.at + r.count) * cluster).contains(&at);
        let r = runs.iter().find(in_run).ok_or_else(|| gap.clone())?;
        let inside = at - r.at * cluster;
        let len = usize::try_from(r.count * cluster - inside).map_or(buf.len(), |n| n.min(buf.len()));
        let (now, later) = buf.split_at_mut(len);
        v.read_at(r.cluster * cluster + inside, now).map_err(FastError::System)?;
        at += len as u64;
        buf = later;
    }
    Ok(())
}

/// Finds all pieces of the table.
fn table_runs(v: &dyn Volume, g: &Geometry) -> Result<Vec<Run>, FastError> {
    let bad = |what| FastError::Malformed(what);
    let cluster = u64::from(g.cluster_size);
    let mut first = vec![0; g.record_size.max(g.cluster_size) as usize];
    let start = g.first_cluster.checked_mul(cluster).ok_or(bad("its start"))?;
    v.read_at(start, &mut first).map_err(FastError::System)?;
    first.truncate(g.record_size as usize);
    repair(&mut first).ok_or(bad("its first record"))?;
    let mut l = layout(&first).ok_or(bad("its first record"))?;
    if let Some((runs, len)) = l.list.take() {
        let len = usize::try_from(len).ok().filter(|n| *n <= 1 << 20).ok_or(bad("the list of its parts"))?;
        let mut list = vec![0; len.next_multiple_of(cluster as usize)];
        read_runs(v, cluster, &runs, 0, &mut list)?;
        l.more = further_records(&list[..len]).ok_or(bad("the list of its parts"))?;
    }
    for n in l.more {
        let r = v.record(n).and_then(|r| layout(&r)).ok_or(bad("one of its parts"))?;
        l.runs.extend(r.runs);
    }
    // Later calculations with these numbers must not overflow.
    let end = u64::MAX / cluster / 4;
    if l.runs.iter().any(|r| r.at > end || r.cluster > end || r.count > end) {
        return Err(bad("the position of its parts"));
    }
    Ok(l.runs)
}

/// Reads the whole table with several threads. `send` gets encoded [`Part`]s, and how many
/// records were read for them.
pub fn read_table(
    v: &dyn Volume,
    g: &Geometry,
    threads: usize,
    cancel: &CancelToken,
    send: impl Fn(&[u8], u64) -> Result<(), FastError> + Sync,
) -> Result<(), FastError> {
    const RECORDS_AT_ONCE: u32 = 2048;
    let all = g.records().ok_or(FastError::Malformed("its size"))?;
    let runs = table_runs(v, g)?;
    let size = g.record_size as usize;
    let cluster = u64::from(g.cluster_size);
    let next = AtomicU32::new(0);
    let stop = AtomicBool::new(false);
    let failed = Mutex::new(None);
    let work = || -> Result<(), FastError> {
        let mut buf = vec![0; RECORDS_AT_ONCE as usize * size];
        let mut out = Vec::new();
        while !stop.load(Relaxed) {
            if cancel.is_cancelled() {
                return Err(FastError::Cancelled);
            }
            let first = next.fetch_add(RECORDS_AT_ONCE, Relaxed);
            let count = all.saturating_sub(first).min(RECORDS_AT_ONCE);
            if count == 0 {
                return Ok(());
            }
            let part = &mut buf[..count as usize * size];
            read_runs(v, cluster, &runs, u64::from(first) * size as u64, part)?;
            out.clear();
            for (n, r) in (first..).zip(part.chunks_exact_mut(size)) {
                let mut r = read_record(n, r, false);
                if r == Record::Damaged {
                    // Most likely Windows was writing it just now.
                    r = v.record(n).map_or(Record::Empty, |mut r| read_record(n, &mut r, true));
                }
                if let Record::Part(p) = r {
                    p.encode(&mut out);
                }
            }
            send(&out, u64::from(count))?;
        }
        Ok(())
    };
    let guarded = || {
        if let Err(e) = work() {
            stop.store(true, Relaxed);
            failed.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(e);
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads.max(1) {
            // Without further threads, this one does all the work.
            let _ = std::thread::Builder::new().name("file table".into()).spawn_scoped(s, guarded);
        }
        guarded();
    });
    failed.into_inner().unwrap_or_else(PoisonError::into_inner).map_or(Ok(()), Err)
}

// ---- between two processes ----------------------------------------------------------------

impl Part {
    pub fn encode(&self, out: &mut Vec<u8>) {
        let has = |b: bool, bit: u8| if b { bit } else { 0 };
        out.push(
            has(self.is_dir, 1)
                | has(self.facts.is_some(), 2)
                | has(self.sizes.is_some(), 4)
                | has(self.packed.is_some(), 8),
        );
        out.extend(self.number.to_le_bytes());
        out.extend(self.uses.to_le_bytes());
        out.extend(self.base.to_le_bytes());
        out.extend(self.tag.to_le_bytes());
        if let Some((attributes, modified, touched)) = self.facts {
            out.extend(attributes.to_le_bytes());
            out.extend(modified.to_le_bytes());
            out.extend(touched.to_le_bytes());
        }
        for n in self.sizes.iter().flat_map(|s| [s.0, s.1]).chain(self.packed) {
            out.extend(n.to_le_bytes());
        }
        // A record holds far fewer names, and a name has at most 765 bytes.
        out.extend((self.names.len() as u16).to_le_bytes());
        for n in &self.names {
            out.extend(n.folder.to_le_bytes());
            out.extend((n.text.len() as u16).to_le_bytes());
            out.extend(&n.text);
        }
    }

    /// Takes one part from the start of `b`. `None` if it is cut off.
    pub fn decode(b: &mut &[u8]) -> Option<Self> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        let has = take(b, 1)?[0];
        let head = take(b, 18)?;
        let mut p = Self {
            number: u32_at(head, 0)?,
            uses: u16_at(head, 4)?,
            base: u64_at(head, 6)?,
            tag: u32_at(head, 14)?,
            is_dir: has & 1 != 0,
            ..Default::default()
        };
        if has & 2 != 0 {
            let f = take(b, 20)?;
            p.facts = Some((u32_at(f, 0)?, u64_at(f, 4)? as i64, u64_at(f, 12)? as i64));
        }
        if has & 4 != 0 {
            let s = take(b, 16)?;
            p.sizes = Some((u64_at(s, 0)?, u64_at(s, 8)?));
        }
        if has & 8 != 0 {
            p.packed = u64_at(take(b, 8)?, 0);
        }
        for _ in 0..u16_at(take(b, 2)?, 0)? {
            let n = take(b, 10)?;
            p.names.push(Name { folder: u64_at(n, 0)?, text: take(b, usize::from(u16_at(n, 8)?))?.to_vec() });
        }
        Some(p)
    }
}

// ---- the folders --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct File {
    uses: u16,
    is_used: bool,
    is_dir: bool,
    attributes: u32,
    tag: u32,
    logical: u64,
    allocated: u64,
    modified: i64,
    touched: i64,
}

#[derive(Clone, Copy, Debug)]
struct Link {
    folder: u32,
    file: u32,
    name: u32,
    len: u16,
}

/// Collects the parts, which may arrive in any order.
#[derive(Debug)]
pub struct Builder {
    files: Vec<File>,
    /// Number of records the table can have.
    limit: u32,
    /// Belong to a file whose first record is somewhere else.
    further: Vec<Part>,
    links: Vec<(Link, u16)>,
    names: Vec<u8>,
}

/// The parts do not fit together, or are more than this program can count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

impl Builder {
    pub fn new(limit: u32) -> Self {
        Self { files: Vec::new(), limit, further: Vec::new(), links: Vec::new(), names: Vec::new() }
    }

    pub fn add(&mut self, p: Part) -> Result<(), Malformed> {
        if p.number >= self.limit {
            return Err(Malformed);
        }
        if p.base & NUMBER != 0 {
            self.further.push(p);
            return Ok(());
        }
        let i = p.number as usize;
        if self.files.len() <= i {
            self.files.resize(i + 1, File::default());
        }
        let f = &mut self.files[i];
        if f.is_used {
            return Err(Malformed);
        }
        (f.is_used, f.is_dir, f.uses) = (true, p.is_dir, p.uses);
        self.take_over(p.number, p)
    }

    /// Adds what `p` says to the file `number`.
    fn take_over(&mut self, number: u32, p: Part) -> Result<(), Malformed> {
        let Some(f) = self.files.get_mut(number as usize) else { return Ok(()) };
        if let Some((attributes, modified, touched)) = p.facts {
            (f.attributes, f.modified, f.touched) = (attributes, modified, touched);
        }
        if let Some((logical, allocated)) = p.sizes {
            f.logical = logical;
            // Contents compressed by Windows itself leave a gap in the usual place.
            f.allocated = f.allocated.saturating_add(allocated);
        }
        f.allocated = f.allocated.saturating_add(p.packed.unwrap_or(0));
        f.tag |= p.tag;
        if number < FIRST_USER_RECORD {
            return Ok(());
        }
        for n in p.names {
            let Ok(folder) = u32::try_from(n.folder & NUMBER) else { return Err(Malformed) };
            let name = u32::try_from(self.names.len()).map_err(|_| Malformed)?;
            let len = u16::try_from(n.text.len()).map_err(|_| Malformed)?;
            // Such a name would lead out of its folder.
            if n.text.is_empty() || n.text == b"." || n.text == b".." || n.text.iter().any(|b| matches!(b, b'\\' | 0)) {
                return Err(Malformed);
            }
            self.names.extend(n.text);
            self.links.push((Link { folder, file: number, name, len }, (n.folder >> 48) as u16));
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Table, Malformed> {
        for p in std::mem::take(&mut self.further) {
            let Ok(number) = u32::try_from(p.base & NUMBER) else { return Err(Malformed) };
            // The file was deleted and its record reused while the table was read.
            let fits = |f: &&File| f.is_used && f.uses == (p.base >> 48) as u16;
            if self.files.get(number as usize).filter(fits).is_some() {
                self.take_over(number, p)?;
            }
        }
        if !self.files.get(ROOT as usize).is_some_and(|r| r.is_used && r.is_dir) {
            return Err(Malformed);
        }
        let files = self.files;
        let fits = |(l, uses): &(Link, u16)| {
            files.get(l.folder as usize).is_some_and(|f| f.is_used && f.is_dir && f.uses == *uses)
        };
        let mut links: Vec<Link> = self.links.into_iter().filter(fits).map(|x| x.0).collect();
        // A folder has one name. This also means that folders below the root form no loops.
        let mut placed = vec![false; files.len()];
        links.retain(|l| {
            let i = l.file as usize;
            !files[i].is_dir || !std::mem::replace(&mut placed[i], true)
        });
        links.sort_unstable_by_key(|l| (l.folder, l.name));
        Ok(Table { files, links, names: self.names })
    }
}

/// All files of one drive.
#[derive(Debug)]
pub struct Table {
    files: Vec<File>,
    /// Sorted by folder.
    links: Vec<Link>,
    names: Vec<u8>,
}

impl Table {
    fn inside(&self, folder: u32) -> &[Link] {
        let start = self.links.partition_point(|l| l.folder < folder);
        let len = self.links[start..].partition_point(|l| l.folder == folder);
        &self.links[start..start + len]
    }

    fn name(&self, l: &Link) -> &[u8] {
        let at = l.name as usize;
        self.names.get(at..at + usize::from(l.len)).unwrap_or_default()
    }

    /// The folder with this name inside `folder`.
    pub fn folder(&self, folder: u32, name: &[u8]) -> Option<u32> {
        let list = self.inside(folder);
        let is_dir = |l: &&Link| self.files[l.file as usize].is_dir;
        let same = |l: &&Link| self.name(l) == name;
        let lower = |b: &[u8]| String::from_utf8_lossy(b).to_lowercase();
        let alike = |l: &&Link| lower(self.name(l)) == lower(name);
        list.iter().filter(is_dir).find(same).or_else(|| list.iter().filter(is_dir).find(alike)).map(|l| l.file)
    }

    /// True if the folder or something directly in it belongs to a cloud drive. What is only
    /// online is best answered by Windows itself.
    pub fn needs_windows(&self, folder: u32) -> bool {
        let cloud = |n: u32| self.files.get(n as usize).is_some_and(|f| is_cloud_tag(f.tag));
        cloud(folder) || self.inside(folder).iter().any(|l| cloud(l.file))
    }

    /// Adds the contents of a folder to `out`, and the numbers of the folders inside to `sub`.
    pub fn list(&self, folder: u32, out: &mut Listing, sub: &mut Vec<(Vec<u8>, u32)>) {
        for l in self.inside(folder) {
            let f = &self.files[l.file as usize];
            let name = self.name(l);
            let start = out.names.len() as u32;
            out.names.extend_from_slice(name);
            let mut attributes = f.attributes & !ATTR_DIRECTORY;
            if f.is_dir {
                attributes |= ATTR_DIRECTORY;
                sub.push((name.to_vec(), l.file));
            }
            if f.tag == TAG_WOF {
                // Windows hides that it compressed the file.
                attributes &= !(ATTR_REPARSE | ATTR_SPARSE);
            }
            out.entries.push(RawEntry {
                name: start..out.names.len() as u32,
                attributes,
                reparse_tag: if attributes & ATTR_REPARSE != 0 { f.tag } else { 0 },
                logical: if f.is_dir { 0 } else { f.logical },
                allocated: if f.is_dir { 0 } else { f.allocated },
                modified: f.modified,
                file_id: u128::from(f.uses) << 48 | u128::from(l.file),
                touched: f.touched,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_lists() {
        // Two pieces with a gap between them, and the second one before the first on the disk.
        let mut raw = vec![0; 64];
        raw[8] = 1;
        raw[32] = 64;
        raw.extend([0x21, 0x10, 0x00, 0x01, 0x01, 0x05, 0x11, 0x08, 0xF0, 0x00]);
        let r = |raw: &[u8]| runs(&Attribute { kind: 0x80, raw });
        assert_eq!(r(&raw), Some(vec![Run { at: 0, cluster: 256, count: 16 }, Run { at: 21, cluster: 240, count: 8 }]));
        assert_eq!(r(&raw[..69]), None, "cut off");
        raw[66..68].copy_from_slice(&[0, 0xFF]);
        assert_eq!(r(&raw), None, "before the start of the disk");
    }

    #[test]
    fn damaged_records_are_refused() {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        (r[4], r[6], r[22]) = (48, 3, 1);
        (r[48], r[510], r[1022]) = (7, 7, 7);
        r[50..54].copy_from_slice(&[1, 2, 3, 4]);
        let mut good = r.clone();
        assert_eq!(repair(&mut good), Some(()));
        assert_eq!((&good[510..512], &good[1022..]), (&[1u8, 2][..], &[3u8, 4][..]));
        r[1022] = 6;
        assert_eq!(read_record(1, &mut r, false), Record::Damaged, "only half of it was written");
        // Whatever the bytes are, reading them must end without a crash.
        let mut x = 1u32;
        for _ in 0..200_000 {
            let mut b = good.clone();
            for _ in 0..12 {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                b[8 + (x >> 8) as usize % 200] = (x >> 24) as u8;
            }
            let _ = read_record(1, &mut b, true);
            let _ = layout(&b);
            let _ = further_records(&b[56..]);
            let _ = Part::decode(&mut &b[8..]);
        }
    }

    #[test]
    fn parts_survive_the_way_between_processes() {
        let p = Part {
            number: 77,
            uses: 3,
            base: 5 << 48 | 9,
            is_dir: true,
            facts: Some((0x20, -5, 9)),
            tag: TAG_WOF,
            sizes: Some((10, 16)),
            packed: Some(4096),
            names: vec![Name { folder: 5 << 48 | 5, text: b"a".to_vec() }, Name { folder: 30, text: b"bc".to_vec() }],
        };
        let mut b = Vec::new();
        p.encode(&mut b);
        Part::default().encode(&mut b);
        let mut rest = &b[..];
        assert_eq!((Part::decode(&mut rest), Part::decode(&mut rest)), (Some(p), Some(Part::default())));
        assert!(rest.is_empty());
        assert!((0..60).all(|n| Part::decode(&mut &b[..n]).is_none()));
    }

    fn part(number: u32, folder: u32, name: &str, is_dir: bool) -> Part {
        let names = vec![Name { folder: 1 << 48 | u64::from(folder), text: name.into() }];
        Part { number, uses: 1, is_dir, names, sizes: Some((10, 4096)), ..Default::default() }
    }

    #[test]
    fn folders_never_contain_themselves() {
        let build = |parts: Vec<Part>| {
            let mut b = Builder::new(100);
            parts.into_iter().try_for_each(|p| b.add(p))?;
            b.finish()
        };
        let root = || part(ROOT, ROOT, ".", true);
        // 30 and 31 contain each other, and 32 claims to be in two places.
        let mut twice = part(32, ROOT, "once", true);
        twice.names.push(Name { folder: 1 << 48 | 32, text: b"again".to_vec() });
        let t =
            build(vec![part(30, 31, "a", true), root(), part(31, 30, "b", true), twice, part(33, 99, "lost", false)]);
        let t = t.unwrap();
        let (mut l, mut sub) = (Listing::default(), Vec::new());
        t.list(ROOT, &mut l, &mut sub);
        assert_eq!(sub, [(b"once".to_vec(), 32)]);
        assert!(t.inside(32).is_empty());

        let bad = |p: Vec<Part>| build(p).err() == Some(Malformed);
        assert!(bad(vec![part(30, ROOT, "a", true)]), "no root folder");
        assert!(bad(vec![root(), part(100, ROOT, "a", true)]), "more records than announced");
        assert!(bad(vec![root(), part(30, ROOT, r"a\..\b", false)]), "a name that leads elsewhere");
        assert!(bad(vec![root(), part(30, ROOT, "a", false), part(30, ROOT, "b", false)]), "one record twice");
    }

    #[test]
    fn further_records_belong_to_their_file() {
        let mut b = Builder::new(100);
        let further = |number, uses: u64, name: &str| Part {
            base: uses << 48 | 40,
            sizes: None,
            packed: Some(8192),
            ..part(number, ROOT, name, false)
        };
        for p in [further(41, 1, "other name"), further(42, 9, "of a deleted file"), part(ROOT, ROOT, ".", true)] {
            b.add(p).unwrap();
        }
        b.add(Part {
            tag: TAG_WOF,
            facts: Some((ATTR_REPARSE | ATTR_SPARSE | 32, 7, 8)),
            ..part(40, ROOT, "name", false)
        })
        .unwrap();
        let mut l = Listing::default();
        b.finish().unwrap().list(ROOT, &mut l, &mut Vec::new());
        let got: Vec<_> =
            l.entries.iter().map(|e| (l.name(e), e.attributes, e.logical, e.allocated, e.modified)).collect();
        // The order is that of arrival; further records are added last.
        assert_eq!(got, [(&b"name"[..], 32, 10, 4096 + 8192, 7), (&b"other name"[..], 32, 10, 4096 + 8192, 7)]);
        assert_eq!(l.entries[0].file_id, l.entries[1].file_id);
    }
}
