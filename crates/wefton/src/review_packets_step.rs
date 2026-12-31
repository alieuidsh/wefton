use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceStep, StepContext, StepOutcome, StepScope,
};
use wefton_maintenance::ops_reverify_delete::{
    DeleteOutcome, Eligibility, OwnerExpectation, PlanSpec, PlannedDelete, SkipReason,
    capture_plan, verify_then_delete_recording,
};
use wefton_review::review::packet::{
    packet_dir_record_id, packet_lease_object_id, staged_dir_record_id,
};
use wefton_review::review::packet_retention::{
    effective_run_log_days, packet_task_close_time, packet_task_has_pending_verdict,
    packet_task_is_terminal,
};
use wefton_state_ports::store::object_lease::{
    ObjectLeasePort, ObjectLiveness, unknown_reason_no_lease_record,
};
use wefton_state_ports::store::{StatePorts, StorePort};

#[path = "review_packets_recovery.rs"]
mod recovery;

const PACKETS: &str = "review_packets";
const TASKS: &str = "tasks";
const PROJECTS: &str = "projects";
const MAX_SCAN_ENTRIES: usize = 4096;
const MAX_RUN_LOG_DAYS: u64 = 3650;

pub struct ReviewPacketsStep {
    state: Arc<dyn StatePorts>,
    projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
    lease: Arc<dyn ObjectLeasePort>,
    dry_run: bool,
}

impl ReviewPacketsStep {
    pub fn new(
        state: Arc<dyn StatePorts>,
        projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
        lease: Arc<dyn ObjectLeasePort>,
        dry_run: bool,
    ) -> Self {
        Self {
            state,
            projects,
            lease,
            dry_run,
        }
    }
}

pub fn install_review_packets_step(
    mut steps: Vec<Box<dyn MaintenanceStep>>,
    state: Arc<dyn StatePorts>,
    projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
    lease: Arc<dyn ObjectLeasePort>,
    dry_run: bool,
) -> Vec<Box<dyn MaintenanceStep>> {
    if !steps.iter().any(|step| step.name() == "review-packets") {
        steps.push(Box::new(ReviewPacketsStep::new(
            state, projects, lease, dry_run,
        )));
    }
    steps
}

fn count(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn packet_entry(id: &str, path: &Path, reason: &str, note: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("id".into(), JsonValue::String(id.to_string())),
        (
            "path".into(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        ),
        ("reason".into(), JsonValue::String(reason.to_string())),
        ("note".into(), JsonValue::String(note.to_string())),
    ]))
}

pub fn review_packets_line(removed: usize, kept: usize, skipped: usize, failed: usize) -> String {
    let mut english = format!("review-packets: {removed} removed, {kept} kept");
    let mut chinese = format!("審查封包：{removed} 已移除，{kept} 保留");
    if skipped > 0 {
        english.push_str(&format!(", {skipped} skipped"));
        chinese.push_str(&format!("，{skipped} 已略過"));
    }
    if failed > 0 {
        english.push_str(&format!(", {failed} failed"));
        chinese.push_str(&format!("，{failed} 失敗"));
    }
    format!("{english} / {chinese}")
}

struct ProjectScopedState<'a> {
    inner: &'a dyn StatePorts,
    store: &'a dyn StorePort,
}

impl StatePorts for ProjectScopedState<'_> {
    fn store(&self) -> &dyn StorePort {
        self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

impl MaintenanceStep for ReviewPacketsStep {
    fn name(&self) -> &'static str {
        "review-packets"
    }

    fn scope(&self) -> StepScope {
        StepScope::Project
    }

    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        match sweep_packets(self, ctx) {
            Ok(outcome) => outcome,
            Err(error) => StepOutcome::failure(&error),
        }
    }
}

#[derive(Default)]
struct SweepReport {
    removed: Vec<(String, PathBuf)>,
    kept: u64,
    skipped: Vec<(String, PathBuf, String, String)>,
    failed: Vec<(String, PathBuf, String, String)>,
    kept_unowned: Vec<(String, PathBuf, String, String)>,
    planned: Vec<(String, PathBuf)>,
    scan_complete: bool,
}

struct OwnedRow<'a> {
    project_id: &'a str,
    store: &'a dyn StorePort,
    row: wefton_state_ports::store::StoredRecord,
}

struct PlannedPacket<'a> {
    plan: PlannedDelete,
    store: &'a dyn StorePort,
    name: PathBuf,
    path: PathBuf,
}

fn sweep_packets(
    step: &ReviewPacketsStep,
    ctx: &StepContext<'_>,
) -> Result<StepOutcome, WeftonError> {
    let project_id = ctx.request.project_id.clone().unwrap_or_default();
    let project = wefton_maintenance::ops_retention_data::project_with_effective_limits(
        step.projects.as_ref(),
        &project_id,
    )?;
    let limits = match &project.policy {
        JsonValue::Object(policy) => policy.get("limits").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    };
    let run_log_days = effective_run_log_days(&limits);
    let days = if (1..=MAX_RUN_LOG_DAYS).contains(&run_log_days) {
        run_log_days
    } else {
        wefton_review::review::packet_retention::DEFAULT_RUN_LOG_DAYS
    };
    let cutoff = ctx
        .request
        .now
        .checked_sub(std::time::Duration::from_secs(days * 86_400))
        .ok_or_else(|| sweep_error("retention_time_out_of_range"))?;
    let mut report = SweepReport {
        scan_complete: true,
        ..SweepReport::default()
    };
    let stores = owner_stores(step.state.as_ref(), &ctx.request.data_dir)?;
    let roots = sweep_roots(&ctx.request.data_dir, &project_id);
    for root in &roots {
        let Some(boundary) = open_root(step.state.as_ref(), root)? else {
            continue;
        };
        let mut names = match boundary.list(Path::new("")) {
            Ok(names) => names,
            Err(error) => {
                let _ = boundary.close();
                return Err(error);
            }
        };
        names.sort();
        let outcome = sweep_root(
            step,
            ctx,
            boundary.as_ref(),
            root,
            &stores,
            &names,
            cutoff,
            &mut report,
        );
        let _ = boundary.close();
        outcome?;
        if !report.scan_complete {
            break;
        }
    }
    Ok(step_outcome(step, &report))
}

fn owner_stores<'a>(
    state: &'a dyn StatePorts,
    data_dir: &Path,
) -> Result<Vec<(String, &'a dyn StorePort)>, WeftonError> {
    let mut ids: Vec<String> = state
        .store()
        .list(PROJECTS, &|_| true)?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if let Ok(entries) = std::fs::read_dir(data_dir.join("projects")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() && !ids.contains(&name) {
                ids.push(name);
            }
        }
    }
    ids.sort();
    ids.dedup();
    let mut stores = Vec::new();
    for id in &ids {
        if let Ok(store) = state.project_store(id) {
            stores.push((id.clone(), store));
        }
    }
    Ok(stores)
}

fn sweep_roots(data_dir: &Path, project_id: &str) -> Vec<PathBuf> {
    let mut roots = vec![data_dir.to_path_buf()];
    let project_root = data_dir.join("projects").join(project_id);
    if project_root.is_dir() {
        roots.push(project_root);
    }
    roots
}

#[allow(clippy::too_many_arguments)]
fn sweep_root<'a>(
    step: &ReviewPacketsStep,
    ctx: &StepContext<'_>,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    root: &Path,
    stores: &'a [(String, &'a dyn StorePort)],
    names: &[PathBuf],
    cutoff: std::time::SystemTime,
    report: &mut SweepReport,
) -> Result<(), WeftonError> {
    if !step.dry_run {
        recovery::resume(
            step,
            boundary,
            root,
            ctx.request.project_id.as_deref().unwrap_or_default(),
            stores,
            report,
        )?;
    }
    let mut scanned = 0_usize;
    let mut plans: Vec<PlannedPacket<'a>> = Vec::new();
    for name in names {
        let Some(text) = name.to_str() else {
            continue;
        };
        let Some((record_id, staged)) = classify_name(text) else {
            continue;
        };
        if scanned >= MAX_SCAN_ENTRIES {
            report.scan_complete = false;
            break;
        }
        scanned += 1;
        sweep_candidate(
            step, ctx, boundary, root, stores, name, &record_id, staged, cutoff, report, &mut plans,
        )?;
    }
    for planned in &plans {
        execute_planned_packet(step, boundary, planned, report)?;
    }
    Ok(())
}

fn classify_name(text: &str) -> Option<(String, bool)> {
    if let Some(id) = packet_dir_record_id(text) {
        return Some((id, false));
    }
    staged_dir_record_id(text).map(|id| (id, true))
}

#[allow(clippy::too_many_arguments)]
fn sweep_candidate<'a>(
    step: &ReviewPacketsStep,
    ctx: &StepContext<'_>,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    root: &Path,
    stores: &'a [(String, &'a dyn StorePort)],
    name: &Path,
    record_id: &str,
    staged: bool,
    cutoff: std::time::SystemTime,
    report: &mut SweepReport,
    plans: &mut Vec<PlannedPacket<'a>>,
) -> Result<(), WeftonError> {
    let path = root.join(name);

    if boundary.read_link(name)?.is_some() {
        skip(
            report,
            record_id,
            &path,
            SkipReason::Escape.code(),
            "replaced by a link: kept / 已被連結取代：保留",
        );
        return Ok(());
    }

    match lease_verdict(step.lease.as_ref(), record_id) {
        LeaseVerdict::Proceed => {}
        LeaseVerdict::Keep(reason, note) => {
            keep_unowned(report, record_id, &path, &reason, &note);
            return Ok(());
        }
    }

    if staged {
        keep_unowned(
            report,
            record_id,
            &path,
            "unowned_staged",
            "staged leftover without a proven owner: kept, never deleted / 無主暫存：保留，永不刪除",
        );
        return Ok(());
    }
    let owners = find_owners(stores, record_id)?;
    if owners.is_empty() {
        keep_unowned(
            report,
            record_id,
            &path,
            "unowned",
            "kept (unowned): no owning row in any project store / 保留（無主）：所有專案儲存中皆無擁有者列",
        );
        return Ok(());
    }
    if owners.len() > 1 {
        keep(report, "duplicate_owner");
        return Ok(());
    }
    let owner = &owners[0];
    if Some(owner.project_id) != ctx.request.project_id.as_deref() {
        keep(report, "other_project");
        return Ok(());
    }
    let Some(task_id) = text_field(&owner.row, "task_id") else {
        keep(report, "unknown_task");
        return Ok(());
    };
    capture_owned_packet(
        step, ctx, root, name, record_id, owner, task_id, cutoff, report, plans,
    )
}

enum LeaseVerdict {
    Proceed,
    Keep(String, String),
}

fn lease_verdict(lease: &dyn ObjectLeasePort, record_id: &str) -> LeaseVerdict {
    match lease.liveness(&packet_lease_object_id(record_id)) {
        ObjectLiveness::Live { reason } => LeaseVerdict::Keep(
            "liveness_live".to_string(),
            format!(
                "kept: packet lease is live ({}) / 保留：封包租約存活中（{}）",
                reason,
                lease_reason_zh(&reason),
            ),
        ),
        ObjectLiveness::Dead => LeaseVerdict::Proceed,
        ObjectLiveness::Unknown { reason } if reason == unknown_reason_no_lease_record() => {
            LeaseVerdict::Proceed
        }
        ObjectLiveness::Unknown { reason } => LeaseVerdict::Keep(
            "liveness_unknown".to_string(),
            format!(
                "kept: packet lease state unknown ({}) / 保留：封包租約狀態不明（{}）",
                reason,
                lease_reason_zh(&reason),
            ),
        ),
    }
}

fn lease_reason_zh(reason: &str) -> &str {
    match reason {
        "lock_held" => "租約鎖定由寫入者持有",
        "heartbeat_unexpired" => "心跳尚未逾時",
        "owner_alive" => "擁有者處理程序仍存活",
        "no_lease_record" => "無租約記錄",
        "lease_corrupt" => "租約記錄損毀",
        "lease_unreadable" => "租約記錄無法讀取",
        "lease_lock_unreadable" => "租約鎖定無法探測",
        "owner_unconfirmed" => "擁有者存活無法確認",
        "invalid_object_id" => "租約物件識別碼無效",
        _ => "未知原因",
    }
}

fn find_owners<'a>(
    stores: &'a [(String, &'a dyn StorePort)],
    record_id: &str,
) -> Result<Vec<OwnedRow<'a>>, WeftonError> {
    let mut owners = Vec::new();
    for (project_id, store) in stores {
        if let Some(row) = store.get(PACKETS, record_id)? {
            owners.push(OwnedRow {
                project_id,
                store: *store,
                row,
            });
        }
    }
    Ok(owners)
}

#[allow(clippy::too_many_arguments)]
fn capture_owned_packet<'a>(
    step: &ReviewPacketsStep,
    ctx: &StepContext<'_>,
    root: &Path,
    name: &Path,
    record_id: &str,
    owner: &OwnedRow<'a>,
    task_id: &str,
    cutoff: std::time::SystemTime,
    report: &mut SweepReport,
    plans: &mut Vec<PlannedPacket<'a>>,
) -> Result<(), WeftonError> {
    let path = root.join(name);
    let Some(task) = owner.store.get(TASKS, task_id)? else {
        keep(report, "unknown_task");
        return Ok(());
    };
    if packet_task_has_pending_verdict(&task) {
        keep(report, "pending_verdict");
        return Ok(());
    }
    if !packet_task_is_terminal(text_field(&task, "state")) {
        keep(report, "open_task");
        return Ok(());
    }
    match packet_task_close_time(&task) {
        None => {
            keep(report, "no_timestamp");
            return Ok(());
        }
        Some(at) if at >= cutoff => {
            keep(report, "within_limit");
            return Ok(());
        }
        Some(_) => {}
    }
    let scoped = ProjectScopedState {
        inner: step.state.as_ref(),
        store: owner.store,
    };
    let spec = PlanSpec {
        target_id: record_id.to_string(),
        actor: ctx.request.actor.clone(),
        root: root.to_path_buf(),
        relative: name.to_path_buf(),
        owner: OwnerExpectation::Present {
            collection: PACKETS.to_string(),
            id: record_id.to_string(),
            version: owner.row.version,
        },
        // The task version pins all three predicates, including verdicts and close time.
        eligibility: Eligibility::RecordVersion {
            collection: TASKS.into(),
            id: task_id.into(),
            version: task.version,
        },
    };
    let plan = match capture_plan(&scoped, spec) {
        Ok(plan) => plan,
        Err(error) if error.code == ErrorCode::Forbidden => {
            skip(
                report,
                record_id,
                &path,
                SkipReason::Escape.code(),
                "delete-time containment refused the plan: kept / 刪除時包容檢查拒絕此計畫：保留",
            );
            return Ok(());
        }
        Err(error) if error.code == ErrorCode::NotFound => {
            skip(
                report,
                record_id,
                &path,
                SkipReason::ChangedIdentity.code(),
                "directory vanished before the plan: kept / 目錄於計畫前消失：保留",
            );
            return Ok(());
        }
        Err(error) => {
            fail(report, record_id, &path, &error_reason(&error));
            return Ok(());
        }
    };
    plans.push(PlannedPacket {
        plan,
        store: owner.store,
        name: name.to_path_buf(),
        path,
    });
    Ok(())
}

fn execute_planned_packet(
    step: &ReviewPacketsStep,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    planned: &PlannedPacket<'_>,
    report: &mut SweepReport,
) -> Result<(), WeftonError> {
    let record_id = planned.plan.target_id.as_str();
    let path = &planned.path;

    if let LeaseVerdict::Keep(_, note) = lease_verdict(step.lease.as_ref(), record_id) {
        skip(
            report,
            record_id,
            path,
            "liveness_changed",
            &format!("lease changed at delete time: kept / 刪除時租約變化：保留 ({note})"),
        );
        return Ok(());
    }
    if step.dry_run {
        report.planned.push((record_id.to_string(), path.clone()));
        report.removed.push((record_id.to_string(), path.clone()));
        return Ok(());
    }
    let scoped = ProjectScopedState {
        inner: step.state.as_ref(),
        store: planned.store,
    };
    let mut receipt = None;
    match verify_then_delete_recording(&scoped, &planned.plan, || {
        receipt = Some(recovery::record(planned)?);
        Ok(())
    }) {
        DeleteOutcome::Deleted => {
            let receipt = receipt.ok_or_else(|| sweep_error("packet_receipt_missing"))?;
            match recovery::finish(planned.store, boundary, &receipt) {
                Ok(()) => report.removed.push((record_id.to_string(), path.clone())),
                Err(error) => fail(report, record_id, path, &error_reason(&error)),
            }
        }
        DeleteOutcome::Skipped(reason) => skip(
            report,
            record_id,
            path,
            reason.code(),
            &skip_note(reason.code()),
        ),
        DeleteOutcome::Failed(error) => fail(report, record_id, path, &error_reason(&error)),
    }
    Ok(())
}

fn skip_note(code: &str) -> String {
    let (en, zh) = match code {
        "changed_identity" => ("target changed since the plan", "目標於計畫後變更"),
        "owned" => ("gained an owning row", "出現擁有者列"),
        "owner_changed" => ("owning row changed", "擁有者列變更"),
        "escape" => ("path escapes its root", "路徑逸出根目錄"),
        _ => ("no longer eligible", "已不符資格"),
    };
    format!("skipped ({en}): kept / 已略過（{zh}）：保留")
}

fn keep(report: &mut SweepReport, _reason: &str) {
    report.kept += 1;
}

fn keep_unowned(report: &mut SweepReport, id: &str, path: &Path, reason: &str, note: &str) {
    report.kept += 1;
    report.kept_unowned.push((
        id.to_string(),
        path.to_path_buf(),
        reason.to_string(),
        note.to_string(),
    ));
}

fn skip(report: &mut SweepReport, id: &str, path: &Path, reason: &str, note: &str) {
    report.skipped.push((
        id.to_string(),
        path.to_path_buf(),
        reason.to_string(),
        note.to_string(),
    ));
}

fn fail(report: &mut SweepReport, id: &str, path: &Path, reason: &str) {
    report.failed.push((
        id.to_string(),
        path.to_path_buf(),
        reason.to_string(),
        format!("failed ({reason}): kept / 失敗（{reason}）：保留"),
    ));
}

fn error_reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => wefton_foundation::core_error::error_code_text(error.code).to_string(),
    }
}

fn text_field<'a>(
    record: &'a wefton_state_ports::store::StoredRecord,
    key: &str,
) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn sweep_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "review packet sweep cannot safely determine eligibility".to_string(),
        details: [(reason.to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

fn step_outcome(step: &ReviewPacketsStep, report: &SweepReport) -> StepOutcome {
    let removed = report.removed.len() as u64;
    let kept = report.kept;
    let skipped = report.skipped.len() as u64;
    let failed = report.failed.len() as u64;
    let entries = |rows: &[(String, PathBuf, String, String)]| {
        JsonValue::Array(
            rows.iter()
                .map(|(id, path, reason, note)| packet_entry(id, path, reason, note))
                .collect(),
        )
    };
    let mut fields = BTreeMap::from([
        ("removed".into(), count(removed)),
        ("kept".into(), count(kept)),
        ("skipped".into(), count(skipped)),
        ("failed".into(), count(failed)),
        ("dryRun".into(), JsonValue::Bool(step.dry_run)),
        ("scanComplete".into(), JsonValue::Bool(report.scan_complete)),
        ("keptUnowned".into(), entries(&report.kept_unowned)),
        ("skippedPackets".into(), entries(&report.skipped)),
        ("failedPackets".into(), entries(&report.failed)),
        (
            "summary".into(),
            JsonValue::String(review_packets_line(
                removed as usize,
                kept as usize,
                skipped as usize,
                failed as usize,
            )),
        ),
    ]);
    if step.dry_run {
        fields.insert(
            "planned".into(),
            JsonValue::Array(
                report
                    .planned
                    .iter()
                    .map(|(id, path)| {
                        packet_entry(id, path, "planned", "planned for removal / 計畫移除")
                    })
                    .collect(),
            ),
        );
    }
    StepOutcome {
        ok: report.failed.is_empty(),
        fails_run: true,
        fields,
    }
}

fn open_root(
    state: &dyn StatePorts,
    root: &Path,
) -> Result<Option<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>>, WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let pin = match state.filesystem().checked_path(root, false) {
        Ok(pin) => pin,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(identity) = pin.identity() else {
        let _ = pin.close();
        return Ok(None);
    };
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        let _ = pin.close();
        return Ok(None);
    }
    let boundary =
        state
            .filesystem()
            .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
                registered_source: root.to_path_buf(),
                authorized_identity: identity,
            })?;
    let _ = pin.close();
    Ok(Some(boundary))
}
