//! State of a backup and of restoring one.

use crate::System;
use crate::cleaning::Work;
use dsm_core::cleanup::backup::{After, BackupPlan, BackupReport, Load, Refusal, Target, back_up, prepare};
use dsm_core::cleanup::{DraftPlan, Problem, ReviewedPlan, review};
use dsm_core::copy::CopyProgress;
use dsm_core::log::ActionLog;
use dsm_core::manifest::{self, Backup};
use dsm_core::path::WinPath;
use dsm_core::platform::VolumeInfo;
use dsm_core::restore::{RestoreReport, RestoreTo, RestoreTools, restore};
use dsm_core::scan::CancelToken;
use std::collections::BTreeSet;
use std::sync::Arc;

pub enum Check {
    NotYet,
    Working,
    Done(Result<Box<BackupPlan>, Refusal>),
}

/// A running copy in either direction.
pub struct Running {
    pub files: u64,
    pub size: u64,
    pub progress: Arc<CopyProgress>,
    pub cancel: CancelToken,
}

/// A backup the user opened.
#[derive(Clone)]
pub struct Opened {
    pub backup: Arc<Backup>,
    /// Originals that still have to be copied or removed.
    pub unfinished: Vec<WinPath>,
    pub chosen: BTreeSet<usize>,
    pub to: RestoreTo,
}

pub enum Stage {
    /// Asks where to put the copies. `place` is the folder the user chose.
    Prepare {
        plan: ReviewedPlan,
        place: Option<Target>,
        check: Check,
    },
    Copying(Running),
    Copied(BackupReport),
    /// Asks which backup to open. `None` while drives are searched.
    Find {
        found: Option<Vec<WinPath>>,
        message: Option<String>,
    },
    Opening,
    Show(Opened),
    Restoring(Running),
    Restored(RestoreReport),
}

pub struct State {
    pub open: bool,
    pub stage: Stage,
    /// `None` while they are read.
    pub drives: Option<Vec<VolumeInfo>>,
    pub after: After,
    /// The user must confirm that the originals are deleted.
    pub confirm: bool,
    /// Folders that the last restore changed.
    pub restored_into: Vec<WinPath>,
    /// Counts requests, so the answer to an outdated one is ignored.
    number: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            stage: Stage::Opening,
            drives: None,
            after: After::default(),
            confirm: false,
            restored_into: Vec::new(),
            number: 0,
        }
    }
}

/// Results of background work.
pub enum Answer {
    Drives(Vec<VolumeInfo>),
    Checked(Result<Box<BackupPlan>, Refusal>),
    Copied(BackupReport),
    Found(Vec<WinPath>),
    Opened(Result<Opened, String>),
    /// An interrupted backup can go on.
    Continue(ReviewedPlan, Target, Result<Box<BackupPlan>, Refusal>),
    Restored(RestoreReport),
}

type Job = Work<(u64, Option<Answer>)>;

impl State {
    pub fn is_running(&self) -> bool {
        matches!(self.stage, Stage::Copying(_) | Stage::Restoring(_))
    }

    /// True if nothing is going on in the background.
    pub fn is_settled(&self) -> bool {
        let waits = match &self.stage {
            Stage::Prepare { check, .. } => matches!(check, Check::Working) || self.drives.is_none(),
            Stage::Find { found, .. } => found.is_none(),
            Stage::Opening => true,
            _ => self.is_running(),
        };
        !self.open || !waits
    }

    pub fn cancel(&self) {
        if let Stage::Copying(r) | Stage::Restoring(r) = &self.stage {
            r.cancel.cancel();
        }
    }

    pub fn close(&mut self) {
        // Answers that are still on their way no longer matter.
        self.number += 1;
        self.open = false;
        self.confirm = false;
        self.stage = Stage::Opening;
    }

    /// Runs `work` for the current request. Its answer counts until the next request.
    fn job(&mut self, work: impl FnOnce() -> Option<Answer> + Send + 'static) -> Job {
        self.number += 1;
        self.confirm = false;
        let n = self.number;
        Box::new(move || (n, work()))
    }

    pub fn start(&mut self, plan: ReviewedPlan, system: &System) -> Job {
        self.open = true;
        self.after = After::default();
        self.drives = None;
        self.stage = Stage::Prepare { plan, place: None, check: Check::NotYet };
        self.load_drives(system)
    }

    pub fn load_drives(&mut self, system: &System) -> Job {
        self.drives = None;
        let disk = system.disk.clone();
        self.job(move || Some(Answer::Drives(disk.volumes())))
    }

    pub fn choose_place(&mut self, folder: WinPath, system: &System) -> Option<Job> {
        let Stage::Prepare { plan, place, check } = &mut self.stage else { return None };
        let target = Target::New(folder);
        *place = Some(target.clone());
        *check = Check::Working;
        let (plan, system) = (plan.clone(), system.clone());
        Some(self.job(move || Some(Answer::Checked(prepare(&plan, target, &system.tools()).map(Box::new)))))
    }

    /// Starts copying. `seen` are the figures on the screen.
    pub fn start_copy(&mut self, seen: Load, system: &System) -> Result<Job, String> {
        let mut log = open_log(system)?;
        let (stage, after) = (std::mem::replace(&mut self.stage, Stage::Opening), self.after);
        let approved = match stage {
            Stage::Prepare { check: Check::Done(Ok(plan)), .. } => plan.approve(after, seen),
            _ => None,
        };
        let Some(approved) = approved else {
            self.close();
            return Err(crate::text::LIST_CHANGED.into());
        };
        let (progress, cancel) = (Arc::new(CopyProgress::default()), CancelToken::default());
        self.stage = Stage::Copying(Running {
            files: seen.files,
            size: seen.size,
            progress: progress.clone(),
            cancel: cancel.clone(),
        });
        let system = system.clone();
        Ok(self.job(move || {
            let now = crate::reclaim::now();
            let r = back_up(approved, &system.tools(), &*system.writer, &mut log, &progress, &cancel, now);
            Some(Answer::Copied(r))
        }))
    }

    /// Looks for backups at the top of every drive.
    pub fn find(&mut self, system: &System, message: Option<String>) -> Job {
        self.open = true;
        self.stage = Stage::Find { found: None, message };
        let disk = system.disk.clone();
        self.job(move || {
            let mut found = Vec::new();
            for v in disk.volumes() {
                found.extend(manifest::find(&WinPath::from(v.root.as_str()), &*disk).unwrap_or_default());
            }
            Some(Answer::Found(found))
        })
    }

    /// Opens a backup, or lists the backups in a folder.
    pub fn open(&mut self, folder: WinPath, system: &System) -> Job {
        self.open = true;
        self.stage = Stage::Opening;
        let system = system.clone();
        self.job(move || {
            let folders = match manifest::find(&folder, &*system.disk) {
                Ok(f) => f,
                Err(e) => return Some(Answer::Opened(Err(e.to_string()))),
            };
            if folders.len() > 1 {
                return Some(Answer::Found(folders));
            }
            let folder = folders.into_iter().next().unwrap_or(folder);
            let opened = manifest::open(&folder, &*system.contents).map(|b| Opened {
                unfinished: b.unfinished(&*system.remover),
                chosen: (0..b.items.len()).filter(|i| b.items[*i].files > 0 || b.items[*i].done).collect(),
                to: RestoreTo::Original,
                backup: Arc::new(b),
            });
            Some(Answer::Opened(opened.map_err(|e| e.to_string())))
        })
    }

    /// Prepares the rest of an interrupted backup.
    pub fn resume(&mut self, system: &System) -> Option<Job> {
        let Stage::Show(o) = &self.stage else { return None };
        let o = o.clone();
        self.after = o.backup.originals;
        self.stage = Stage::Opening;
        let system = system.clone();
        Some(self.job(move || {
            let (tools, cancel) = (system.tools(), CancelToken::default());
            let plan = review(DraftPlan::from_disk(&o.unfinished, &tools, &cancel)?, &tools, &cancel)?;
            let target = Target::Continue((*o.backup).clone());
            let checked = prepare(&plan, target.clone(), &tools).map(Box::new);
            Some(Answer::Continue(plan, target, checked))
        }))
    }

    pub fn start_restore(&mut self, system: &System) -> Result<Job, String> {
        let mut log = open_log(system)?;
        let Stage::Show(o) = &self.stage else { return Err(crate::text::LIST_CHANGED.into()) };
        let o = o.clone();
        let items: Vec<usize> = o.chosen.iter().copied().collect();
        let chosen = || items.iter().filter_map(|i| o.backup.items.get(*i));
        self.restored_into = match &o.to {
            RestoreTo::Original => chosen().filter_map(|i| i.path.parent()).collect(),
            RestoreTo::Folder(f) => vec![f.clone()],
        };
        self.restored_into.sort();
        self.restored_into.dedup();
        let (progress, cancel) = (Arc::new(CopyProgress::default()), CancelToken::default());
        self.stage = Stage::Restoring(Running {
            files: chosen().map(|i| i.files).sum(),
            size: chosen().map(|i| i.size).sum(),
            progress: progress.clone(),
            cancel: cancel.clone(),
        });
        let system = system.clone();
        Ok(self.job(move || {
            let tools = RestoreTools {
                platform: &*system.disk,
                contents: &*system.contents,
                writer: &*system.writer,
                places: &system.places,
            };
            Some(Answer::Restored(restore(&o.backup, &items, &o.to, &tools, &mut log, &progress, &cancel)))
        }))
    }

    /// False if the answer is outdated.
    pub fn is_current(&self, number: u64) -> bool {
        self.open && number == self.number
    }

    pub fn receive(&mut self, answer: Answer) {
        match answer {
            Answer::Drives(d) => self.drives = Some(d),
            Answer::Checked(r) => {
                if let Stage::Prepare { check, .. } = &mut self.stage {
                    *check = Check::Done(r);
                }
            }
            Answer::Copied(r) => self.stage = Stage::Copied(r),
            Answer::Found(f) => self.stage = Stage::Find { found: Some(f), message: None },
            Answer::Opened(Ok(o)) => self.stage = Stage::Show(o),
            Answer::Opened(Err(e)) => self.stage = Stage::Find { found: Some(Vec::new()), message: Some(e) },
            Answer::Continue(plan, target, r) => {
                self.drives = Some(Vec::new());
                self.stage = Stage::Prepare { plan, place: Some(target), check: Check::Done(r) };
            }
            Answer::Restored(r) => self.stage = Stage::Restored(r),
        }
    }
}

fn open_log(system: &System) -> Result<ActionLog, String> {
    let path = system.log.as_ref().ok_or(crate::text::NO_LOG_FOLDER)?;
    ActionLog::open(path).map_err(|e| Problem::Log(e.to_string()).to_string())
}
