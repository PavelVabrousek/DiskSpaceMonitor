//! Writes an NTFS file table into memory, byte by byte as it is on a disk.

use dsm_core::fast::{FastError, receive_table, send_table};
use dsm_core::ntfs::{Geometry, ROOT, Table, Volume};
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;
use std::sync::atomic::AtomicU64;

const RECORD: usize = 1024;
/// Not at the start, and in two pieces.
const PIECES: [(usize, usize); 2] = [(3, 4), (40, 2000)];
const CLUSTER: usize = 4096;

pub struct Image {
    records: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Default)]
pub struct Entry {
    pub is_dir: bool,
    pub attributes: u32,
    pub tag: u32,
    pub size: u64,
    pub allocated: u64,
    pub modified: i64,
}

fn attribute(kind: u32, fixed: bool, body: &[u8]) -> Vec<u8> {
    let mut a = vec![0; 24];
    a[8] = u8::from(!fixed);
    if fixed {
        a[16..20].copy_from_slice(&(body.len() as u32).to_le_bytes());
        a[20] = 24;
        a.extend(body);
    } else {
        a.truncate(16);
        a.extend(body);
    }
    a.resize(a.len().next_multiple_of(8), 0);
    a[..4].copy_from_slice(&kind.to_le_bytes());
    let len = a.len() as u32;
    a[4..8].copy_from_slice(&len.to_le_bytes());
    a
}

/// Contents that are stored in clusters.
fn stored(size: u64, allocated: u64, runs: &[u8]) -> Vec<u8> {
    let mut b = vec![0; 16];
    b.extend([64, 0, 0, 0, 0, 0, 0, 0]);
    b.extend(allocated.to_le_bytes());
    b.extend(size.to_le_bytes());
    b.extend(size.to_le_bytes());
    b.extend(runs);
    b.push(0);
    attribute(0x80, false, &b)
}

fn record(attributes: &[Vec<u8>], is_dir: bool) -> Vec<u8> {
    let mut r = vec![0; 56];
    r[..4].copy_from_slice(b"FILE");
    (r[4], r[6], r[16], r[20], r[22]) = (48, 3, 1, 56, 1 | u8::from(is_dir) << 1);
    r.extend(attributes.concat());
    r.extend(u32::MAX.to_le_bytes());
    assert!(r.len() < RECORD);
    r.resize(RECORD, 0);
    // The ends of both sectors are kept in front and replaced by a counter.
    (r[48], r[49]) = (9, 9);
    for (i, end) in [510, 1022].into_iter().enumerate() {
        (r[50 + i * 2], r[51 + i * 2]) = (r[end], r[end + 1]);
        (r[end], r[end + 1]) = (9, 9);
    }
    r
}

impl Image {
    pub fn new() -> Self {
        let runs: Vec<u8> = PIECES
            .iter()
            .scan(0, |at, (cluster, count)| {
                let step = cluster - std::mem::replace(at, *cluster);
                Some([0x12, *count as u8, (count >> 8) as u8, step as u8])
            })
            .flatten()
            .collect();
        let mut i = Self { records: vec![vec![0; RECORD]; 24] };
        i.records[0] = record(&[stored(0, 0, &runs)], false);
        i.records[ROOT as usize] = record(&[], true);
        i
    }

    /// Gives the number of the new file.
    pub fn add(&mut self, folder: u32, name: &str, e: Entry) -> u32 {
        let times = [e.modified; 4].map(i64::to_le_bytes).concat();
        let facts = [&times[..], &e.attributes.to_le_bytes(), &[0; 12]].concat();
        let mut n = vec![0; 66];
        n[..8].copy_from_slice(&(1u64 << 48 | u64::from(folder)).to_le_bytes());
        let text: Vec<u16> = name.encode_utf16().collect();
        (n[64], n[65]) = (text.len() as u8, 1);
        n.extend(text.iter().flat_map(|u| u.to_le_bytes()));
        let mut all = vec![attribute(0x10, true, &facts), attribute(0x30, true, &n)];
        if !e.is_dir {
            all.push(stored(e.size, e.allocated, &[]));
        }
        if e.tag != 0 {
            all.push(attribute(0xC0, true, &[&e.tag.to_le_bytes()[..], &[0; 4]].concat()));
        }
        self.records.push(record(&all, e.is_dir));
        self.records.len() as u32 - 1
    }

    /// Writes something else in the middle of a record, as if it was half written.
    pub fn damage(&mut self, number: u32) {
        self.records[number as usize][511] ^= 1;
    }

    pub fn geometry(&self) -> Geometry {
        assert!(self.records.len() * RECORD <= PIECES.iter().map(|p| p.1 * CLUSTER).sum());
        Geometry {
            cluster_size: CLUSTER as u32,
            record_size: RECORD as u32,
            first_cluster: PIECES[0].0 as u64,
            table_size: (self.records.len() * RECORD) as u64,
        }
    }

    /// What the helper sends to the program.
    pub fn sent(&self) -> Vec<u8> {
        let mut out = Vec::new();
        send_table(self, &self.geometry(), 3, &mut out).unwrap();
        out
    }

    pub fn table(&self, drive: &VolumeInfo) -> Result<Table, FastError> {
        receive_table(&self.sent()[..], drive, &AtomicU64::new(0), &CancelToken::default())
    }
}

impl Volume for Image {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), SysError> {
        let all = self.records.concat();
        let mut before = 0;
        for (cluster, count) in PIECES {
            let (start, len) = (cluster * CLUSTER, count * CLUSTER);
            if let Some(at) = (offset as usize).checked_sub(start).filter(|at| *at < len) {
                assert!(at + buf.len() <= len, "reads beyond the piece");
                let from = all.get(before + at..).unwrap_or_default();
                let n = from.len().min(buf.len());
                buf[..n].copy_from_slice(&from[..n]);
                return Ok(());
            }
            before += len;
        }
        Err(SysError { operation: "read file table", path: String::new(), code: 38 })
    }

    fn record(&self, _: u32) -> Option<Vec<u8>> {
        None
    }
}
