//! Background work for the views. Each worker keeps only the newest request, so clicking
//! quickly never builds up a queue.

use dsm_core::filter::Filter;
use dsm_core::stats::{Category, CategoryStat, TypeStat};
use dsm_core::tree::{NodeId, SizeMode, Tree, flag};
use dsm_core::treemap::{self, Cell};
use eframe::egui::Context;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

pub type SharedTree = Arc<RwLock<Tree>>;

pub const LIST_LIMIT: usize = 1000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A thread that turns requests of type `Q` into answers of type `A`.
pub struct Worker<Q, A> {
    shared: Arc<Shared<Q, A>>,
}

struct Shared<Q, A> {
    request: Mutex<Inbox<Q>>,
    wake: Condvar,
    answer: Mutex<Option<A>>,
}

struct Inbox<Q> {
    next: Option<Q>,
    closed: bool,
}

impl<Q: Send + 'static, A: Send + 'static> Worker<Q, A> {
    /// `work` gets the request and a function that tells whether a newer one is waiting. It
    /// returns `None` if it gave up for that reason.
    pub fn start(name: &str, ctx: Context, work: fn(Q, &dyn Fn() -> bool) -> Option<A>) -> Self {
        let shared = Arc::new(Shared {
            request: Mutex::new(Inbox { next: None, closed: false }),
            wake: Condvar::new(),
            answer: Mutex::new(None),
        });
        let s = shared.clone();
        // Without the thread the window still works, only its views stay empty.
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            loop {
                let q = {
                    let mut inbox = lock(&s.request);
                    loop {
                        if inbox.closed {
                            return;
                        }
                        match inbox.next.take() {
                            Some(q) => break q,
                            None => inbox = s.wake.wait(inbox).unwrap_or_else(PoisonError::into_inner),
                        }
                    }
                };
                let newer = || {
                    let inbox = lock(&s.request);
                    inbox.closed || inbox.next.is_some()
                };
                if let Some(a) = work(q, &newer) {
                    *lock(&s.answer) = Some(a);
                    ctx.request_repaint();
                }
            }
        });
        Self { shared }
    }

    pub fn ask(&self, q: Q) {
        lock(&self.shared.request).next = Some(q);
        self.shared.wake.notify_one();
    }

    pub fn answer(&self) -> Option<A> {
        lock(&self.shared.answer).take()
    }
}

impl<Q, A> Drop for Worker<Q, A> {
    fn drop(&mut self) {
        lock(&self.shared.request).closed = true;
        self.shared.wake.notify_one();
    }
}

// ---- layout: quick answers for the tree view and the treemap ----------------------------

pub struct LayoutRequest {
    pub tree: SharedTree,
    pub number: u64,
    pub mode: SizeMode,
    pub expanded: Arc<HashSet<NodeId>>,
    pub zoom: NodeId,
    pub size: (f32, f32),
    pub filter: Filter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub node: NodeId,
    pub level: u16,
    pub open: bool,
}

/// What a treemap block needs for drawing.
#[derive(Clone, Copy)]
pub struct Tile {
    pub cell: Cell,
    pub category: Category,
    /// False if a filter is active and the block does not match it.
    pub matches: bool,
}

pub struct LayoutAnswer {
    pub number: u64,
    pub rows: Arc<Vec<Row>>,
    pub tiles: Vec<Tile>,
    pub zoom: NodeId,
    pub size: (f32, f32),
    pub took: Duration,
}

pub fn layout(q: LayoutRequest, newer: &dyn Fn() -> bool) -> Option<LayoutAnswer> {
    let start = Instant::now();
    let rows = {
        let t = q.tree.read().unwrap_or_else(PoisonError::into_inner);
        rows(&t, &q.expanded, q.mode)
    };
    if newer() {
        return None;
    }
    let tiles = {
        let t = q.tree.read().unwrap_or_else(PoisonError::into_inner);
        let matcher = (!q.filter.is_empty()).then(|| q.filter.compile());
        treemap::layout(&t, q.zoom, q.mode, q.size.0, q.size.1)
            .into_iter()
            .map(|cell| Tile {
                cell,
                category: cell.example.map_or(Category::Other, |n| Category::of_extension(t.extension_name(n))),
                matches: matcher.as_ref().is_none_or(|m| cell.example.is_some_and(|n| m.matches(&t, n, q.mode))),
            })
            .collect()
    };
    Some(LayoutAnswer {
        number: q.number,
        rows: Arc::new(rows),
        tiles,
        zoom: q.zoom,
        size: q.size,
        took: start.elapsed(),
    })
}

fn rows(t: &Tree, expanded: &HashSet<NodeId>, mode: SizeMode) -> Vec<Row> {
    let children = |n: NodeId| {
        let mut v: Vec<_> = t.children(n).filter(|c| !t.has(*c, flag::REMOVED)).collect();
        // The largest item last, because the list is used as a stack.
        v.sort_by_cached_key(|c| (t.size(*c, mode), Reverse(*c)));
        v
    };
    let mut out = Vec::new();
    let mut stack: Vec<(NodeId, u16)> = children(NodeId::TOP).into_iter().map(|n| (n, 0)).collect();
    while let Some((node, level)) = stack.pop() {
        let open = t.has(node, flag::DIR) && expanded.contains(&node);
        out.push(Row { node, level, open });
        if open {
            stack.extend(children(node).into_iter().map(|c| (c, level + 1)));
        }
    }
    out
}

// ---- figures: file types and the largest files, which need a walk over all files ---------

pub struct FiguresRequest {
    pub tree: SharedTree,
    pub number: u64,
    pub mode: SizeMode,
    pub scope: NodeId,
    pub filter: Filter,
}

pub struct FiguresAnswer {
    pub number: u64,
    pub scope: NodeId,
    pub categories: Vec<(Category, CategoryStat)>,
    pub types: Vec<TypeStat>,
    pub largest: Arc<Vec<NodeId>>,
    pub matching_files: u64,
    pub matching_size: u64,
    pub took: Duration,
}

pub fn figures(q: FiguresRequest, newer: &dyn Fn() -> bool) -> Option<FiguresAnswer> {
    let start = Instant::now();
    let matcher = q.filter.compile();
    let mut by: HashMap<String, TypeStat> = HashMap::new();
    let mut heap = BinaryHeap::new();
    let (mut files, mut size) = (0u64, 0u64);
    let read = || q.tree.read().unwrap_or_else(PoisonError::into_inner);
    let mut walk = read().walk(q.scope);
    loop {
        // The lock is released after every batch, so a running scan can go on.
        let t = read();
        let more = walk.next_batch(&t, 8192, |n| {
            if t.has(n, flag::DIR | flag::LINK | flag::EXCLUDED | flag::REMOVED) {
                return;
            }
            let extra = t.has(n, flag::COUNTED_ELSEWHERE);
            let ext = t.extension_name(n);
            let stat = match by.get_mut(ext) {
                Some(s) => s,
                None => by.entry(ext.to_owned()).or_insert_with(|| TypeStat {
                    extension: ext.to_owned(),
                    category: Category::of_extension(ext),
                    files: 0,
                    logical: 0,
                    allocated: 0,
                }),
            };
            stat.files += 1;
            if !extra {
                stat.logical += t.size(n, SizeMode::Logical);
                stat.allocated += t.size(n, SizeMode::Allocated);
            }
            if matcher.matches(&t, n, q.mode) {
                files += 1;
                if !extra {
                    let s = t.size(n, q.mode);
                    size += s;
                    heap.push(Reverse((s, Reverse(n))));
                    if heap.len() > LIST_LIMIT {
                        heap.pop();
                    }
                }
            }
        });
        drop(t);
        if newer() {
            return None;
        }
        if !more {
            break;
        }
    }
    let of = |logical, allocated| if q.mode == SizeMode::Logical { logical } else { allocated };
    let mut types: Vec<TypeStat> = by.into_values().collect();
    types.sort_by(|a, b| {
        of(b.logical, b.allocated).cmp(&of(a.logical, a.allocated)).then_with(|| a.extension.cmp(&b.extension))
    });
    let categories: BTreeMap<_, _> = dsm_core::stats::categories(&types);
    let mut categories: Vec<_> = categories.into_iter().collect();
    categories.sort_by_key(|(_, c)| Reverse(of(c.logical, c.allocated)));
    Some(FiguresAnswer {
        number: q.number,
        scope: q.scope,
        categories,
        types,
        largest: Arc::new(heap.into_sorted_vec().into_iter().map(|Reverse((_, Reverse(n)))| n).collect()),
        matching_files: files,
        matching_size: size,
        took: start.elapsed(),
    })
}
