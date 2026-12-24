//! Treemap layout: nested rectangles whose areas are proportional to sizes.
//!
//! Uses the squarified method (Bruls, Huizing, van Wijk), which keeps blocks close to
//! square, so they are easy to compare and to hit.

use crate::tree::{NodeId, SizeMode, Tree, flag};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Block {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Block {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    File,
    /// A folder whose contents follow as their own cells.
    Folder {
        /// True if there is room for its name above the contents.
        header: bool,
    },
    /// A folder too small to show what is inside.
    SmallFolder,
    /// The smallest items of a folder, drawn as one block.
    Rest {
        items: u32,
        size: u64,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    /// The item, or for `Rest` the folder it belongs to.
    pub node: NodeId,
    pub block: Block,
    pub kind: CellKind,
    /// The file that decides the color, usually the largest one inside.
    pub example: Option<NodeId>,
}

pub const HEADER: f32 = 18.0;
/// Blocks smaller than this many square points are merged into `Rest`.
const MIN_AREA: f32 = 24.0;
/// Folders narrower or lower than this are not opened.
const MIN_OPEN: f32 = 12.0;

/// Lays out the contents of `root`. A folder always comes before its contents, so the last
/// cell that contains a point is the one to show for it.
pub fn layout(t: &Tree, root: NodeId, mode: SizeMode, width: f32, height: f32) -> Vec<Cell> {
    let mut out = Vec::new();
    let mut work = vec![(root, Block { x: 0.0, y: 0.0, w: width, h: height })];
    while let Some((folder, area)) = work.pop() {
        fill(t, folder, mode, area, &mut out, &mut work);
    }
    out
}

fn fill(t: &Tree, folder: NodeId, mode: SizeMode, area: Block, out: &mut Vec<Cell>, work: &mut Vec<(NodeId, Block)>) {
    let mut items = sorted_children(t, folder, mode);
    let total: f64 = items.iter().map(|(_, s)| *s as f64).sum();
    if total <= 0.0 || area.w < 1.0 || area.h < 1.0 {
        return;
    }
    let scale = f64::from(area.w) * f64::from(area.h) / total;
    let cut = items.partition_point(|(_, s)| *s as f64 * scale >= f64::from(MIN_AREA));
    let mut rest = None;
    if items.len() - cut > 1 {
        let tail = items.split_off(cut);
        let size: u64 = tail.iter().map(|(_, s)| *s).sum();
        let place = items.partition_point(|(_, s)| *s >= size);
        items.insert(place, (folder, size));
        rest = Some((place, tail.len() as u32, tail.first().map(|x| x.0)));
    }
    let sizes: Vec<f64> = items.iter().map(|(_, s)| *s as f64 * scale).collect();
    for (i, ((node, size), block)) in items.iter().copied().zip(squarify(&sizes, area)).enumerate() {
        let (kind, example) = match rest {
            Some((place, count, first)) if place == i => {
                (CellKind::Rest { items: count, size }, first.and_then(|n| largest_inside(t, n, mode)))
            }
            _ if !t.has(node, flag::DIR) => (CellKind::File, Some(node)),
            _ if block.w < MIN_OPEN || block.h < MIN_OPEN => (CellKind::SmallFolder, largest_inside(t, node, mode)),
            _ => {
                let header = block.w >= 48.0 && block.h >= HEADER * 2.0;
                let y0 = if header { HEADER } else { 1.0 };
                let inner = Block { x: block.x + 1.0, y: block.y + y0, w: block.w - 2.0, h: block.h - y0 - 1.0 };
                work.push((node, inner));
                (CellKind::Folder { header }, None)
            }
        };
        out.push(Cell { node, block, kind, example });
    }
}

/// Children that take space, largest first.
pub fn sorted_children(t: &Tree, folder: NodeId, mode: SizeMode) -> Vec<(NodeId, u64)> {
    let hidden = flag::LINK | flag::EXCLUDED | flag::REMOVED | flag::COUNTED_ELSEWHERE;
    let mut v: Vec<_> =
        t.children(folder).filter(|n| !t.has(*n, hidden)).map(|n| (n, t.size(n, mode))).filter(|x| x.1 > 0).collect();
    v.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

fn largest_inside(t: &Tree, start: NodeId, mode: SizeMode) -> Option<NodeId> {
    let hidden = flag::LINK | flag::EXCLUDED | flag::REMOVED | flag::COUNTED_ELSEWHERE;
    let mut n = start;
    while t.has(n, flag::DIR) {
        // A sample is enough to choose a color in a folder with very many items.
        n = t.children(n).take(2000).filter(|c| !t.has(*c, hidden)).max_by_key(|c| t.size(*c, mode))?;
    }
    Some(n)
}

/// Splits `area` into blocks of the given areas, which must be in descending order.
fn squarify(sizes: &[f64], area: Block) -> Vec<Block> {
    let (mut x, mut y) = (f64::from(area.x), f64::from(area.y));
    let (mut w, mut h) = (f64::from(area.w), f64::from(area.h));
    let mut out = Vec::with_capacity(sizes.len());
    let mut start = 0;
    while start < sizes.len() {
        let side = w.min(h).max(f64::MIN_POSITIVE);
        // Worst ratio of width to height if items `start..end` share one row.
        let worst = |sum: f64, max: f64, min: f64| {
            let s2 = sum * sum;
            (side * side * max / s2).max(s2 / (side * side * min))
        };
        let mut end = start + 1;
        let mut sum = sizes[start];
        while end < sizes.len() {
            let next = sum + sizes[end];
            if worst(next, sizes[start], sizes[end]) > worst(sum, sizes[start], sizes[end - 1]) {
                break;
            }
            sum = next;
            end += 1;
        }
        let thick = (sum / side).min(w.max(h));
        let mut at = 0.0;
        for s in &sizes[start..end] {
            let long = side * s / sum;
            let (bx, by, bw, bh) = if w >= h { (x, y + at, thick, long) } else { (x + at, y, long, thick) };
            out.push(Block { x: bx as f32, y: by as f32, w: bw as f32, h: bh as f32 });
            at += long;
        }
        if w >= h {
            x += thick;
            w -= thick;
        } else {
            y += thick;
            h -= thick;
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_are_exact_and_blocks_do_not_overlap() {
        let mut sizes: Vec<f64> = (1..=60).rev().map(|i| f64::from(i * i)).collect();
        let total: f64 = sizes.iter().sum();
        let area = Block { x: 10.0, y: 20.0, w: 640.0, h: 400.0 };
        sizes.iter_mut().for_each(|s| *s *= 640.0 * 400.0 / total);
        let blocks = squarify(&sizes, area);
        for (b, s) in blocks.iter().zip(&sizes) {
            assert!((f64::from(b.w * b.h) - s).abs() < 0.5, "{b:?} should have area {s}");
            assert!(b.x >= 9.99 && b.y >= 19.99 && b.x + b.w <= 650.1 && b.y + b.h <= 420.1, "{b:?}");
        }
        for (i, a) in blocks.iter().enumerate() {
            for b in &blocks[i + 1..] {
                let overlap_w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                let overlap_h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                assert!(overlap_w < 0.01 || overlap_h < 0.01, "{a:?} and {b:?}");
            }
        }
        // Large blocks are close to square.
        assert!(blocks.iter().take(20).all(|b| (b.w / b.h).max(b.h / b.w) < 3.0));
    }
}
