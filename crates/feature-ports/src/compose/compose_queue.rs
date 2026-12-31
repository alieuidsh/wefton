//! The per-composition record of projects with newly queued runner work.
//!
//! One composition (one service set, one data folder) owns one recorder,
//! created with its service graph and never process-wide, so two
//! compositions in one process can never route one's signal to the other's
//! services. The message/task services note the project after a commit that
//! makes work visible for an agent (a queued message, a re-queued delivery);
//! the composition exit drains the notes and starts the runner once per
//! noted project. Recording never fails: a note is dropped only when the
//! graph is already gone, in which case no exit will drain it either.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Projects queued since the composition started (or since the last drain).
/// Shared by value (`Arc`): services hold a clone, the exit drains it.
pub struct QueueRecorder {
    projects: Mutex<BTreeSet<String>>,
}

impl Default for QueueRecorder {
    fn default() -> Self {
        Self {
            projects: Mutex::new(BTreeSet::new()),
        }
    }
}

impl QueueRecorder {
    /// Note `project` after a commit made runner-visible work for it. Only
    /// call this after the commit succeeded; refusals and failed commits
    /// note nothing, so they start nothing.
    pub fn note_queued_work(&self, project: &str) {
        if project.is_empty() {
            return;
        }
        if let Ok(mut projects) = self.projects.lock() {
            projects.insert(project.to_owned());
        }
    }

    /// Take every noted project, leaving the recorder empty. Sorted, so the
    /// exit starts runners in a stable order.
    pub fn take_queued_projects(&self) -> Vec<String> {
        self.projects
            .lock()
            .map(|mut projects| std::mem::take(&mut *projects).into_iter().collect())
            .unwrap_or_default()
    }
}

/// Fetch the composition's recorder for a service constructor. Fails only
/// when the graph is already gone, so a service is never built deaf: the
/// composition fails instead of queueing work nobody picks up.
pub fn queue_recorder(
    handles: &super::ServiceHandles,
) -> Result<Arc<QueueRecorder>, wefton_foundation::core_error::WeftonError> {
    let state = super::compose_admission::state(handles, false)?;
    Ok(state._queue.clone())
}

/// Drain the composition's recorder for the composition exit. Never fails:
/// a gone graph simply has no notes left to act on.
pub fn take_queued_projects(handles: &super::ServiceHandles) -> Vec<String> {
    handles
        ._graph
        .upgrade()
        .map(|state| state._queue.take_queued_projects())
        .unwrap_or_default()
}
