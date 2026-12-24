//! State of the cleanup: the list, its review, the running job and the result.

use crate::System;
use crate::worker::SharedTree;
use dsm_core::cleanup::*;
use dsm_core::log::ActionLog;
use dsm_core::protect::Places;
use dsm_core::scan::CancelToken;
use dsm_core::tree::NodeId;
use std::collections::HashSet;
use std::sync::{Arc, PoisonError};

pub enum Stage {
    /// The list changed or was never reviewed.
    Unchecked,
    Reviewing(CancelToken),
    Ready(ReviewedPlan),
    Running {
        method: Method,
        items: usize,
        progress: Arc<CleanupProgress>,
        cancel: CancelToken,
    },
    Done(CleanupReport),
}

pub struct Cleaning {
    pub list: CleanupList,
    pub open: bool,
    pub stage: Stage,
    /// The user pressed "Delete permanently" and must confirm it.
    pub confirm_delete: bool,
    /// Folders whose contents are shown in the review.
    pub expanded: HashSet<NodeId>,
    /// Counts reviews, so the result of an outdated one is ignored.
    number: u64,
}

impl Default for Cleaning {
    fn default() -> Self {
        Self {
            list: CleanupList::default(),
            open: false,
            stage: Stage::Unchecked,
            confirm_delete: false,
            expanded: HashSet::new(),
            number: 0,
        }
    }
}

/// Work for another thread. The caller sends the result back as a message.
pub type Work<T> = Box<dyn FnOnce() -> T + Send>;

impl Cleaning {
    /// True if the item itself is in the list. Contents of listed folders are not marked.
    pub fn contains(&self, n: NodeId) -> bool {
        self.list.nodes().contains(&n)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    /// Call after every change of the list.
    pub fn changed(&mut self) {
        if let Stage::Reviewing(c) = &self.stage {
            c.cancel();
        }
        if !self.is_running() {
            self.stage = Stage::Unchecked;
            self.confirm_delete = false;
        }
    }

    pub fn start_review(&mut self, system: &System, tree: &SharedTree) -> Work<(u64, Option<ReviewedPlan>)> {
        self.number += 1;
        self.confirm_delete = false;
        let cancel = CancelToken::default();
        self.stage = Stage::Reviewing(cancel.clone());
        let (system, tree, list, number) = (system.clone(), tree.clone(), self.list.clone(), self.number);
        Box::new(move || {
            let places: &Places = &system.places;
            let draft = DraftPlan::new(&tree.read().unwrap_or_else(PoisonError::into_inner), places, &list);
            let disk = &*system.disk;
            (number, review(draft, &*system.remover, disk, disk, places, &cancel))
        })
    }

    pub fn reviewed(&mut self, number: u64, plan: Option<ReviewedPlan>) {
        if number == self.number && matches!(self.stage, Stage::Reviewing(_)) {
            self.stage = plan.map_or(Stage::Unchecked, Stage::Ready);
        }
    }

    /// Starts removing. `seen` are the figures on the screen. `None` if they do not fit or
    /// the log cannot be written; then nothing is touched.
    pub fn start_run(
        &mut self,
        method: Method,
        seen: Figures,
        system: &System,
        tree: &SharedTree,
    ) -> Result<Work<CleanupReport>, String> {
        let Some(path) = system.log.clone() else { return Err(crate::text::NO_LOG_FOLDER.into()) };
        let mut log = ActionLog::open(&path).map_err(|e| Problem::Log(e.to_string()).to_string())?;
        let Stage::Ready(plan) = std::mem::replace(&mut self.stage, Stage::Unchecked) else {
            return Err(crate::text::LIST_CHANGED.into());
        };
        let Some(plan) = plan.approve(method, seen) else { return Err(crate::text::LIST_CHANGED.into()) };
        let (progress, cancel) = (Arc::new(CleanupProgress::default()), CancelToken::default());
        self.confirm_delete = false;
        self.stage = Stage::Running { method, items: plan.len(), progress: progress.clone(), cancel: cancel.clone() };
        let (system, tree) = (system.clone(), tree.clone());
        Ok(Box::new(move || {
            let tools = Tools { platform: &*system.disk, remover: &*system.remover, places: &system.places };
            let report = run(plan, &tools, &mut log, &progress, &cancel);
            let gone: Vec<NodeId> =
                report.results.iter().filter(|r| r.outcome == Outcome::Removed).map(|r| r.node).collect();
            tree.write().unwrap_or_else(PoisonError::into_inner).remove(&gone);
            report
        }))
    }
}
