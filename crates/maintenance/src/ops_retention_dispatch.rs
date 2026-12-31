//! Prune `dispatch-packs/<project>/<agent>/` folders of ended turns.
//!
//! Every dispatch writes three small files (`pack.md`, `brief.md`,
//! `rules.md`) for its agent; nothing ever removed them, so a year of ten
//! tasks a day leaves ~7,300 files behind. The retention pass now deletes a
//! pack folder once its newest file is older than the run logs
//! (`run_log_days`), and only when no open task, no seat, and no busy agent
//! record still needs it. A bounded oldest-first batch goes per pass; the
//! rest waits for the next one.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use wefton_feature_ports::agents::{AgentLockRequest, AgentService};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_foundation::core_ids::validate_id;
use wefton_foundation::core_path_key::DISPATCH_PACKS_DIR_NAME;
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary, ListedKind};
use wefton_state_ports::store::{Bounded, StatePorts, StorePort};

use super::apply::Split;
use super::prune::{Tally, bump, limit_for_key};
use super::{DataRetentionRequest, unavailable};

/// Exceeding the inventory bound is an incomplete manual pass.
const DISPATCH_FOLDERS_CAP: usize = 8192;
const DISPATCH_FOLDERS_BYTES: usize = 2 * 1024 * 1024;
/// Eligible folders removed per pass, oldest first; the rest waits for
/// the next pass.
const DISPATCH_JUDGE_PER_PASS: usize = 512;
/// Files tolerated inside one pack folder; past it the folder is kept.
const DISPATCH_FILES_CAP: usize = 64;
const DISPATCH_FILES_BYTES: usize = 16 * 1024;
/// Task rows scanned for the open-task protection; past it every pack is
/// kept for the pass.
const DISPATCH_TASKS_CAP: usize = 32_768;
const DISPATCH_TASKS_SCAN: usize = DISPATCH_TASKS_CAP + 1;

/// The only files a dispatch ever writes into a pack folder. (`rules.md` is
/// `DISPATCH_RULES_FILE` in the sessions crate; anything else in the folder
/// keeps it, so a renamed writer fails closed instead of deleting blindly.)
const PACK_FILES: [&str; 3] = ["pack.md", "brief.md", "rules.md"];

pub(super) fn prune_dispatch_packs(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    agents: &dyn AgentService,
    request: &DataRetentionRequest,
    protected: bool,
) -> Result<Split, WeftonError> {
    let mut removed = Tally::new();
    let mut kept = Tally::new();
    if protected {
        return Ok(Split { removed, kept });
    }
    let project = request.project.id.as_str();
    if Path::new(project)
        .components()
        .collect::<Vec<_>>()
        .as_slice()
        != [Component::Normal(project.as_ref())]
    {
        return Err(unavailable("retention_path_invalid"));
    }
    let days = limit_for_key(request, "run_log_days")?;
    let cutoff = request
        .now
        .checked_sub(Duration::from_secs(days * 86_400))
        .ok_or_else(|| unavailable("retention_time_out_of_range"))?;
    let base = Path::new(DISPATCH_PACKS_DIR_NAME);
    let root = base.join(project);
    if boundary.stat(base)?.is_none() || boundary.stat(&root)?.is_none() {
        return Ok(Split { removed, kept });
    }
    let listed =
        boundary.list_entries_bounded(&root, DISPATCH_FOLDERS_CAP, DISPATCH_FOLDERS_BYTES)?;
    let store = state.project_store(project)?;
    let open = open_task_assignees(store, project)?;
    let mut folders = Vec::new();
    for entry in listed {
        if !matches!(
            entry.name.components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) || entry.kind != ListedKind::Directory
        {
            bump(&mut kept, "dispatch_packs", 1)?;
            continue;
        }
        let Some(name) = entry.name.to_str() else {
            bump(&mut kept, "dispatch_packs", 1)?;
            continue;
        };
        if validate_id(name).is_err() {
            bump(&mut kept, "dispatch_packs", 1)?;
            continue;
        }
        let path = root.join(&entry.name);
        let Some(identity) = boundary.stat(&path)? else {
            continue;
        };
        let stat = state
            .filesystem()
            .entry_stat(&request.data_dir.join(&path))?;
        if identity.kind != EntryKind::Directory {
            bump(&mut kept, "dispatch_packs", 1)?;
            continue;
        }
        folders.push(PackFolder {
            name: entry.name,
            path,
            identity,
            modified: stat.modified,
        });
    }
    folders.sort_by(|left, right| {
        left.modified
            .cmp(&right.modified)
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut remaining = DISPATCH_JUDGE_PER_PASS;
    let judge = Judge {
        state,
        boundary,
        agents,
        store,
        request,
        cutoff,
        open: &open,
    };
    for folder in &folders {
        if remaining == 0 {
            break;
        }
        if judge.removable(folder)? {
            remaining -= 1;
            bump(&mut removed, "dispatch_packs", 1)?;
        } else {
            bump(&mut kept, "dispatch_packs", 1)?;
        }
    }
    Ok(Split { removed, kept })
}

struct PackFolder {
    name: PathBuf,
    path: PathBuf,
    identity: EntryIdentity,
    modified: SystemTime,
}

struct Judge<'a> {
    state: &'a dyn StatePorts,
    boundary: &'a dyn FilesystemBoundary,
    agents: &'a dyn AgentService,
    store: &'a dyn StorePort,
    request: &'a DataRetentionRequest,
    cutoff: SystemTime,
    open: &'a BTreeSet<String>,
}

fn open_task_assignees(
    store: &dyn StorePort,
    project: &str,
) -> Result<BTreeSet<String>, WeftonError> {
    let Bounded::Complete(tasks) =
        store.list_bounded("tasks", &|_| true, DISPATCH_TASKS_CAP, DISPATCH_TASKS_SCAN)?
    else {
        return Err(unavailable("dispatch_task_scan_incomplete"));
    };
    let mut open = BTreeSet::new();
    for task in tasks {
        match task.fields.get("projectId") {
            Some(JsonValue::String(id)) if id != project => continue,
            Some(JsonValue::String(_)) => {}
            _ => return Err(unavailable("dispatch_task_invalid")),
        }
        if !matches!(task.fields.get("state"), Some(JsonValue::String(_))) {
            return Err(unavailable("dispatch_task_invalid"));
        }
        let terminal = matches!(
            task.fields.get("state"),
            Some(JsonValue::String(state)) if state == "DONE" || state == "FAILED" || state == "CANCELLED"
        );
        if terminal {
            continue;
        }
        match task.fields.get("assignee") {
            Some(JsonValue::String(assignee)) => {
                open.insert(assignee.clone());
            }
            None | Some(JsonValue::Null) => {}
            _ => return Err(unavailable("dispatch_task_invalid")),
        }
    }
    Ok(open)
}

impl Judge<'_> {
    fn old_pack(&self, folder: &PackFolder) -> Result<bool, WeftonError> {
        if self.boundary.stat(&folder.path)?.as_ref() != Some(&folder.identity) {
            return Ok(false);
        }
        let entries = self.boundary.list_entries_bounded(
            &folder.path,
            DISPATCH_FILES_CAP,
            DISPATCH_FILES_BYTES,
        )?;
        if entries.iter().any(|entry| {
            entry.kind != ListedKind::File
                || !entry
                    .name
                    .to_str()
                    .is_some_and(|name| PACK_FILES.contains(&name))
        }) {
            return Ok(false);
        }
        if entries.is_empty() {
            let stat = self
                .state
                .filesystem()
                .entry_stat(&self.request.data_dir.join(&folder.path))?;
            return Ok(stat.modified == folder.modified && stat.modified < self.cutoff);
        }
        for file in &entries {
            let path = self.request.data_dir.join(&folder.path).join(&file.name);
            if self.state.filesystem().entry_stat(&path)?.link_count != 1 {
                return Ok(false);
            }
        }
        let listed = self.boundary.list_file_metadata_bounded(
            &folder.path,
            DISPATCH_FILES_CAP,
            DISPATCH_FILES_BYTES,
            Duration::from_secs(1),
        )?;
        Ok(listed.complete
            && listed.files.len() == entries.len()
            && listed.files.iter().all(|file| {
                file.modified < self.cutoff && entries.iter().any(|entry| file.name == entry.name)
            }))
    }

    fn quiet(&self, agent: &str) -> Result<bool, WeftonError> {
        if let Some(row) = self.store.get("agents", agent)? {
            match row.fields.get("status") {
                Some(JsonValue::String(status)) if status == "BUSY" => return Ok(false),
                Some(JsonValue::String(status))
                    if matches!(status.as_str(), "RETIRED" | "IDLE") => {}
                _ => return Err(unavailable("dispatch_agent_invalid")),
            }
        }
        Ok(!super::retention_busy(
            self.store,
            &self.request.project.id,
            agent,
        )?)
    }

    fn removable(&self, folder: &PackFolder) -> Result<bool, WeftonError> {
        let Some(agent) = folder.name.to_str() else {
            return Ok(false);
        };
        if self.open.contains(agent) || !self.old_pack(folder)? || !self.quiet(agent)? {
            return Ok(false);
        }
        if self.request.dry_run {
            return Ok(true);
        }
        let lock = match self.agents.wait_agent_lock(
            &AgentLockRequest {
                project_id: self.request.project.id.clone(),
                agent_id: agent.into(),
                kind: "retention".into(),
                pid: 0,
                heartbeat_ms: 5_000,
                stale_ms: 120_000,
            },
            Duration::ZERO,
        ) {
            Ok(lock) => lock,
            Err(error)
                if super::is_lock_timeout(&error)
                    || error.code == wefton_foundation::core_error::ErrorCode::Conflict =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let result = (|| {
            if !lock.is_held()
                || lock.lost()
                || !self.quiet(agent)?
                || open_task_assignees(self.store, &self.request.project.id)?.contains(agent)
                || !self.old_pack(folder)?
            {
                return Ok(false);
            }
            lock.heartbeat()?;
            if !lock.is_held() || lock.lost() {
                return Ok(false);
            }
            crate::ops_retention_removal::remove_manual(
                self.store,
                self.boundary,
                &folder.path,
                &folder.identity,
            )?;
            Ok(true)
        })();
        let release = lock.release();
        let removed = result?;
        release?;
        Ok(removed)
    }
}
