use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary};

use super::{DataRetentionRequest, PruneScope, unavailable};

use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const EVIDENCE_BYTES: usize = 16 * 1024;
const CURSORS: &str = "retention-cursors";
// Bound the cheap directory walk independently of proofs and removals.
// No directory can spend the other's time or removal allowance.
const NAMES_PER_SOURCE: usize = 65_536;
const REMOVE_PER_SOURCE: usize = 128;
const SOURCE_TIME: Duration = Duration::from_secs(3);

pub(super) const CATEGORY_RULES: [(&str, &str); 3] = [
    ("runs", "run_log_days"),
    ("replies", "run_log_days"),
    ("temp", "temp_days"),
];

pub(super) struct Inventory {
    scope: PruneScope,
    positions: Vec<(&'static str, Option<u64>, u64)>,
    fault: Option<WeftonError>,
}

impl Inventory {
    pub(super) fn new(scope: PruneScope) -> Self {
        Self {
            scope,
            positions: Vec::new(),
            fault: None,
        }
    }

    pub(super) fn take_fault(&mut self) -> Option<WeftonError> {
        self.fault.take()
    }

    // Publish only after all the selected names have confirmed outcomes.
    // A stop before this point just repeats cheap discovery. A scan which
    // kept every file still has a position.
    pub(super) fn checkpoint(&self, store: &dyn StorePort) -> Result<(), WeftonError> {
        for &(source, version, next) in &self.positions {
            let after = JsonValue::Number(JsonNumber::Unsigned(next));
            if let Some(v) = version {
                store.update(CURSORS, source, Some(v), &mut |row| {
                    row.fields.insert("after".into(), after.clone());
                    Ok(None)
                })?;
            } else {
                store.insert(
                    CURSORS,
                    &InsertRecord {
                        id: source.into(),
                        fields: [("after".into(), after)].into(),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn scheduled(
        &mut self,
        state: &dyn StatePorts,
        boundary: &dyn FilesystemBoundary,
        request: &DataRetentionRequest,
        source: &'static str,
        selected: &mut Vec<Candidate>,
        kept: &mut Tally,
    ) -> Result<(), WeftonError> {
        let root = Path::new(source);
        let store = state.project_store(&request.project.id)?;
        let previous = store.get(CURSORS, source)?;
        let after = match previous.as_ref().map(|row| row.fields.get("after")) {
            None => 0,
            Some(Some(JsonValue::Number(n))) => n
                .as_u64()
                .filter(|n| *n <= i64::MAX as u64)
                .ok_or_else(|| unavailable("retention_cursor_invalid"))?,
            _ => return Err(unavailable("retention_cursor_invalid")),
        };
        let start = selected.len();
        let elapsed = wefton_execution_ports::bounded_run::new_elapsed();
        let mut fault: Option<WeftonError> = None;
        let next = boundary.visit_names(root, after, NAMES_PER_SOURCE, &mut |name| {
            // One unverifiable file stays and is reported after the page;
            // it must not strand every certain file behind it.
            if name
                .to_str()
                .is_some_and(|name| scheduled_name(source, name))
            {
                match candidate_at(
                    state,
                    boundary,
                    request,
                    &root.join(name),
                    PruneScope::Scheduled,
                ) {
                    Ok(Some(item)) => selected.push(item),
                    Ok(None) => bump(kept, source, 1)?,
                    Err(error) => {
                        if fault.is_none() {
                            fault = Some(error);
                        }
                        bump(kept, source, 1)?;
                    }
                }
            } else {
                bump(kept, source, 1)?;
            }
            Ok(selected.len() - start < REMOVE_PER_SOURCE && elapsed() < SOURCE_TIME)
        })?;
        if self.fault.is_none() {
            self.fault = fault;
        }
        if next != after {
            self.positions
                .push((source, previous.map(|row| row.version), next));
        }
        Ok(())
    }
}

fn scheduled_error(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn evidence_error() -> WeftonError {
    scheduled_error(
        ErrorCode::IoError,
        "retention_evidence_unreadable",
        "Scheduled retention could not verify eligibility / 排程保留無法驗證清理資格",
    )
}

pub(super) type Tally = BTreeMap<String, u64>;

pub(super) fn bump(tally: &mut Tally, category: &str, count: u64) -> Result<(), WeftonError> {
    let slot = tally.entry(category.to_string()).or_insert(0);
    *slot = slot
        .checked_add(count)
        .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
    Ok(())
}

pub(super) fn category_of(path: &Path) -> String {
    path.components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .unwrap_or_default()
        .to_string()
}

pub(super) fn tally_candidates(items: &[Candidate]) -> Result<Tally, WeftonError> {
    let mut tally = Tally::new();
    for item in items {
        bump(&mut tally, &category_of(&item.path), 1)?;
    }
    Ok(tally)
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub path: PathBuf,
    pub identity: EntryIdentity,
    pub modified: SystemTime,
    pub agent_id: String,
}

pub(super) fn limit_range(
    request: &DataRetentionRequest,
    key: &str,
    max: u64,
) -> Result<u64, WeftonError> {
    let JsonValue::Object(policy) = &request.project.policy else {
        return Err(unavailable("retention_policy_invalid"));
    };
    let mut value = policy.get("limits");
    if let Some(JsonValue::Object(limits)) = value {
        value = limits.get("retention");
    }
    match value {
        None => Err(unavailable("retention_policy_invalid")),
        Some(JsonValue::Object(retention)) => match retention.get(key) {
            None => Err(unavailable("retention_policy_invalid")),
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) if (1..=max).contains(value) => {
                Ok(*value)
            }
            Some(JsonValue::Number(JsonNumber::Signed(value)))
                if (1..=max as i64).contains(value) =>
            {
                u64::try_from(*value).map_err(|_| unavailable("retention_policy_invalid"))
            }
            _ => Err(unavailable("retention_policy_invalid")),
        },
        _ => Err(unavailable("retention_policy_invalid")),
    }
}

#[path = "ops_retention_reports.rs"]
mod reports;
pub(super) use reports::{REPORT_CLASS_RULES, ReportFile, report_candidates, report_unchanged};

pub(super) fn limit_for_key(request: &DataRetentionRequest, key: &str) -> Result<u64, WeftonError> {
    let report = REPORT_CLASS_RULES
        .iter()
        .any(|(_, days, max_mb)| key == *days || key == *max_mb);
    limit_range(request, key, if report { 36_500 } else { 3650 })
}

fn eligible_name(directory: &str, name: &str) -> bool {
    !name.to_ascii_lowercase().contains("gate")
        && (directory != "runs" || name.ends_with(".log"))
        && (directory != "replies" || name.ends_with(".reply"))
        && !name.ends_with(".json")
}

// Require the exact opaque identifier grammar even with a plausible
// sidecar. Never treat an arbitrary .log, .tmp or .reply as owned.
pub(super) fn scheduled_name(source: &str, name: &str) -> bool {
    let stem = match source {
        "runs" => name.strip_suffix(".log"),
        "temp" => name.strip_suffix(".tmp"),
        _ => None,
    };
    stem.is_some_and(|id| {
        (id.starts_with("run_")
            || id.starts_with("turn_")
            || source == "temp" && id.starts_with("tmp_"))
            && wefton_foundation::core_ids::validate_id(id).is_ok()
    })
}

pub(super) fn candidate_at(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    path: &Path,
    scope: PruneScope,
) -> Result<Option<Candidate>, WeftonError> {
    let (directory, name, rule) = match split_category(path) {
        Some(found) => found,
        None => return Ok(None),
    };
    if !eligible_name(directory, name)
        || scope == PruneScope::Scheduled && !scheduled_name(directory, name)
    {
        return Ok(None);
    }
    let metadata = path.with_extension("json");
    prove_removable(state, boundary, request, path, &metadata, rule, scope)
}

fn split_category(path: &Path) -> Option<(&str, &str, &str)> {
    let mut parts = path.components();
    let (Some(Component::Normal(directory)), Some(Component::Normal(name)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let (directory, name) = (directory.to_str()?, name.to_str()?);
    let (_, rule) = CATEGORY_RULES.iter().find(|(root, _)| *root == directory)?;
    Some((directory, name, rule))
}

fn prove_removable(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    path: &Path,
    metadata: &Path,
    rule: &str,
    scope: PruneScope,
) -> Result<Option<Candidate>, WeftonError> {
    let Some(identity) = boundary.stat(path).map_err(|_| evidence_error())? else {
        return Ok(None);
    };
    if identity.kind != EntryKind::File {
        return Ok(None);
    }
    let stat = state
        .filesystem()
        .entry_stat(&request.data_dir.join(path))
        .map_err(|_| evidence_error())?;
    let days = limit_for_key(request, rule)?;
    let cutoff = request
        .now
        .checked_sub(Duration::from_secs(days * 86_400))
        .ok_or_else(|| unavailable("retention_time_out_of_range"))?;
    if stat.link_count != 1 || stat.modified >= cutoff {
        return Ok(None);
    }
    let Some(metadata_id) = boundary.stat(metadata).map_err(|_| evidence_error())? else {
        return Ok(None);
    };
    let bytes = boundary
        .read_bounded(metadata, EVIDENCE_BYTES + 1)
        .map_err(|_| evidence_error())?;
    if bytes.len() > EVIDENCE_BYTES
        || boundary.stat(metadata).map_err(|_| evidence_error())? != Some(metadata_id)
    {
        return Err(evidence_error());
    }
    let evidence: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| evidence_error())?;
    if scope == PruneScope::Scheduled {
        for field in ["agentId", "projectId", "state"] {
            if evidence
                .get(field)
                .and_then(|value| value.as_str())
                .is_none_or(str::is_empty)
            {
                return Err(evidence_error());
            }
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let field = if stem.starts_with("turn_") {
                "turnId"
            } else {
                "runId"
            };
            if !stem.starts_with("tmp_")
                && evidence
                    .get(field)
                    .is_some_and(|v| v.as_str() != Some(stem))
            {
                return Ok(None);
            }
        }
    }
    let Some(agent_id) = terminal_owner(&evidence, &request.project.id) else {
        return Ok(None);
    };
    wefton_foundation::core_ids::validate_id(agent_id).map_err(|_| evidence_error())?;
    let store = state
        .project_store(&request.project.id)
        .map_err(|_| evidence_error())?;
    let agent = store
        .get("agents", agent_id)
        .map_err(|_| evidence_error())?;
    let Some(agent) = agent else {
        return Ok(None);
    };
    if agent.fields.get("projectId") != Some(&JsonValue::String(request.project.id.clone())) {
        return Err(evidence_error());
    }
    if !matches!(agent.fields.get("status"), Some(JsonValue::String(status)) if matches!(status.as_str(), "IDLE" | "BUSY" | "RETIRED"))
    {
        return Err(evidence_error());
    }
    if matches!(agent.fields.get("status"), Some(JsonValue::String(status)) if status == "BUSY") {
        return Ok(None);
    }
    if scope == PruneScope::Scheduled {
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or_else(evidence_error)?;
        if let Some(run) = store.get("runs", stem)? {
            if run.fields.get("projectId") != Some(&JsonValue::String(request.project.id.clone()))
                || run.fields.get("agentId") != Some(&JsonValue::String(agent_id.into()))
            {
                return Err(evidence_error());
            }
            match run.fields.get("status") {
                Some(JsonValue::String(status))
                    if matches!(status.as_str(), "done" | "failed" | "stopped") => {}
                Some(JsonValue::String(_)) => return Ok(None),
                _ => return Err(evidence_error()),
            }
        }
        if store.get("turn-intents", stem)?.is_some() {
            return Ok(None);
        }
    }
    if super::retention_busy(store, &request.project.id, agent_id)? {
        return Ok(None);
    }
    if boundary.stat(path).map_err(|_| evidence_error())? != Some(identity.clone()) {
        return Ok(None);
    }
    Ok(Some(Candidate {
        path: path.into(),
        identity,
        modified: stat.modified,
        agent_id: agent_id.into(),
    }))
}

fn terminal_owner<'a>(data: &'a serde_json::Value, project_id: &str) -> Option<&'a str> {
    let owner = data.get("agentId")?.as_str()?;
    (data.get("projectId")?.as_str()? == project_id
        && !owner.is_empty()
        && ["done", "failed", "stopped"].iter().any(|state| {
            data.get("state")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(state))
        })
        && [
            "pending_audit",
            "pendingAudit",
            "decisionAudit",
            "decision_audit",
            "gateEvidence",
            "gate_evidence",
        ]
        .iter()
        .all(|key| {
            data.get(*key)
                .is_none_or(|value| value.is_null() || value == false)
        }))
    .then_some(owner)
}

// Manual size decisions require a complete inventory. Bound each list
// and refuse the pass if it cannot be returned in full.
fn manual_names(
    boundary: &dyn FilesystemBoundary,
    root: &Path,
) -> Result<Vec<PathBuf>, WeftonError> {
    Ok(boundary
        .list_entries_bounded(root, 131_072, 32 * 1024 * 1024)?
        .into_iter()
        .map(|entry| entry.name)
        .collect())
}

pub(super) fn candidates(
    state: &dyn wefton_state_ports::store::StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    inventory: &mut Inventory,
) -> Result<(Vec<Candidate>, Tally), WeftonError> {
    let mut busy = None;
    let mut selected = Vec::new();
    let mut kept = Tally::new();
    for (directory, rule) in CATEGORY_RULES {
        if inventory.scope == PruneScope::Scheduled && directory == "replies" {
            continue;
        }
        let days = limit_for_key(request, rule)?;
        let root = Path::new(directory);
        if boundary.stat(root)?.is_none() {
            continue;
        }
        if inventory.scope == PruneScope::Scheduled {
            inventory.scheduled(
                state,
                boundary,
                request,
                directory,
                &mut selected,
                &mut kept,
            )?;
            continue;
        }
        let cutoff = request
            .now
            .checked_sub(Duration::from_secs(days * 86_400))
            .ok_or_else(|| unavailable("retention_time_out_of_range"))?;
        for name in manual_names(boundary, root)? {
            if !matches!(
                name.components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            ) {
                return Err(unavailable("retention_path_invalid"));
            }
            let path = root.join(&name);
            let Some(identity) = boundary.stat(&path)? else {
                continue;
            };
            if identity.kind != EntryKind::File {
                bump(&mut kept, directory, 1)?;
                continue;
            }
            let Some(name) = name.to_str() else {
                bump(&mut kept, directory, 1)?;
                continue;
            };
            if !eligible_name(directory, name) {
                bump(&mut kept, directory, 1)?;
                continue;
            }
            let metadata = path.with_extension("json");
            let parsed = boundary
                .read_bounded(&metadata, EVIDENCE_BYTES + 1)
                .ok()
                .filter(|bytes| bytes.len() <= EVIDENCE_BYTES)
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            let agent_id = parsed
                .as_ref()
                .and_then(|data| terminal_owner(data, &request.project.id));
            let stat = state.filesystem().entry_stat(&request.data_dir.join(&path));
            if let (Some(agent_id), Ok(stat)) = (agent_id, stat)
                && wefton_foundation::core_ids::validate_id(agent_id).is_ok()
                && stat.link_count == 1
                && stat.modified < cutoff
                && boundary.stat(&path)? == Some(identity.clone())
            {
                if busy.is_none() {
                    busy = Some(super::busy_agent_ids(state, &request.project.id)?);
                }
                if busy.as_ref().is_some_and(|busy| busy.contains(agent_id)) {
                    bump(&mut kept, directory, 1)?;
                    continue;
                }
                selected.push(Candidate {
                    path,
                    identity,
                    modified: stat.modified,
                    agent_id: agent_id.into(),
                });
            } else {
                bump(&mut kept, directory, 1)?;
            }
        }
    }
    // Use a stable tie-breaker for equal mtimes within each page.
    selected.sort_by(|left, right| {
        left.modified
            .cmp(&right.modified)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok((selected, kept))
}

#[cfg(test)]
mod tests {
    use super::reports::single_component;

    #[test]
    fn single_component_accepts_one_normal_part() {
        assert!(single_component("p"));
        assert!(single_component("reports"));
    }

    #[test]
    fn single_component_rejects_separators_and_specials() {
        for bad in [
            "", ".", "..", "/", "p/", "./p", "a/b", "a\\b", "a:b", "a\0b", "../p",
        ] {
            assert!(!single_component(bad), "{bad:?}");
        }
    }
}
