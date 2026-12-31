/// Durable store collection holding one host-retention claim record per host
/// root (record id = hex sha256 of the host-root display string).
pub const HOST_RETENTION_CLAIM_COLLECTION: &str = "host-retention-claim";

/// Durable store collection holding one host-failure status record per host
/// retention job, next to the last-pass records: record id = host claim id.
/// The record is the only source of status. Two states: `failed` (fields
/// `job`, `failed_at_secs/nanos`, `reason`) and `cleared` (fields `job`,
/// `cleared_at_secs/nanos`, written explicitly by a later successful pass
/// — a clear is a record, never a deletion); absent (never written),
/// unreadable and unparseable rows read as unknown. Every row carries the
/// monotonic counter `tick`, and a failed row also carries `fail_tick`,
/// the allocation its failure made. The claim stores its pass start tick
/// in `pass_tick`. A pass may clear a failure only when its start tick is
/// higher than the failure's tick, checked inside the atomic update that
/// writes the finish. Audit events are evidence only, appended after the
/// status update; no audit sequence is ever compared for status. The time
/// fields stay for display only.
pub const HOST_FAILURE_COLLECTION: &str = "maintenance-host-failure";

const HOST_FAILURE_STATE_FIELD: &str = "state";
const HOST_FAILURE_STATE_FAILED: &str = "failed";
const HOST_FAILURE_STATE_CLEARED: &str = "cleared";
const HOST_FAILURE_JOB_FIELD: &str = "job";
const HOST_FAILURE_SECS_FIELD: &str = "failed_at_secs";
const HOST_FAILURE_NANOS_FIELD: &str = "failed_at_nanos";
const HOST_FAILURE_REASON_FIELD: &str = "reason";
const HOST_FAILURE_CLEARED_SECS_FIELD: &str = "cleared_at_secs";
const HOST_FAILURE_CLEARED_NANOS_FIELD: &str = "cleared_at_nanos";
/// High-water tick of the status record: every status mutation assigns
/// `tick + 1` inside one atomic store update, so concurrent ticks
/// serialize into distinct increasing ticks without any lease.
const HOST_STATUS_TICK_FIELD: &str = "tick";
/// Tick of the failure the record shows (read only when failed): the
/// allocation the failure made, preserved across later counter bumps, so
/// a pass start tick compares against the failure itself, never against
/// delivery order.
const HOST_STATUS_FAIL_TICK_FIELD: &str = "fail_tick";

/// A tick field read leniently: missing or malformed reads as zero, so
/// rows written before ticks existed are superseded by any later pass or
/// failure.
fn tick_or_zero(record: &wefton_state_ports::store::StoredRecord, field: &str) -> u64 {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match record.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(tick))) => *tick,
        _ => 0,
    }
}

/// The status record's high-water tick, leniently: rows written before
/// ticks existed read as zero and are superseded by any later mutation.
fn status_tick_of(record: &wefton_state_ports::store::StoredRecord) -> u64 {
    tick_or_zero(record, HOST_STATUS_TICK_FIELD)
}

/// Allocate a pass start tick with one atomic bump of the status counter:
/// the store update reads the current row and writes `tick + 1` in the
/// same transaction, so concurrent ticks serialize without any lease and
/// the returned tick is higher than every recorded failure. State, reason
/// and time are preserved; only the counter moves. An absent row has no
/// counter to bump and allocates start tick 1 with no write — the finish
/// or a concurrent failure creates the row — so a first pass never
/// invents an outcome. Store failure is an error, never a guessed tick.
fn allocate_pass_start_tick(
    store: &dyn wefton_state_ports::store::StorePort,
    host_root: &std::path::Path,
) -> Result<u64, ()> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    let id = host_claim_id(host_root).map_err(|_| ())?;
    let mut start = 1;
    match store.update(HOST_FAILURE_COLLECTION, &id, None, &mut |draft| {
        start = status_tick_of(draft).saturating_add(1);
        draft.fields.insert(
            HOST_STATUS_TICK_FIELD.to_string(),
            JsonValue::Number(JsonNumber::Unsigned(start)),
        );
        Ok(None)
    }) {
        Ok(_) => Ok(start),
        Err(error) if matches!(error.code, ErrorCode::NotFound) => Ok(1),
        Err(_) => Err(()),
    }
}

/// Default host-retention interval when the project policy carries no
/// `limits.maintenance.interval_hours` (same default as the per-project
/// maintenance timer).
pub const HOST_RETENTION_INTERVAL_DEFAULT_HOURS: u64 = 6;

/// Upper bound for the every-project scan inside the host worker. A host
/// holding more project rows fails closed with
/// `host_retention_projects_capped` (no pass recorded, own claim released).
pub const HOST_RETENTION_MAX_PROJECTS: usize = 1024;

/// Documented clock tolerance for host-retention claim comparisons, in
/// milliseconds. Owner liveness never depends on wall time (it uses process
/// identity), and a clock moved back never makes a finished window due again:
/// any `now` earlier than the recorded finish reads as no time passed.
/// Callers use this tolerance when comparing start identities and due edges.
pub const HOST_RETENTION_CLAIM_SKEW_MS: u64 = 2_000;

const HOST_TOKEN_FIELD: &str = "token";
const HOST_PID_FIELD: &str = "pid";
const HOST_STARTED_MS_FIELD: &str = "process_started_at_ms";
const HOST_CLAIMED_SECS_FIELD: &str = "claimed_at_secs";
const HOST_CLAIMED_NANOS_FIELD: &str = "claimed_at_nanos";
const HOST_LAST_SECS_FIELD: &str = "last_pass_secs";
const HOST_LAST_NANOS_FIELD: &str = "last_pass_nanos";

/// Every stable reason emitted by the host-retention claim path, with EN and
/// zh-TW text. English lines are ASCII-only; zh-TW lines carry CJK text and
/// never interpolate English. Returns `None` for unknown reasons.
pub fn host_retention_reason_text(reason: &str) -> Option<(&'static str, &'static str)> {
    match reason {
        "maintenance_running" => Some((
            "maintenance deferred while another maintenance run holds the lock; it will try again on the next due check",
            "維護已延後，另一個維護執行正在進行，將在下次到期檢查時重試",
        )),
        "filesystem_boundary_unavailable" => Some((
            "maintenance skipped: the data directory boundary is unavailable",
            "已略過維護：資料目錄邊界無法使用",
        )),
        "project_store_unavailable" => Some((
            "maintenance skipped: the project store is unavailable",
            "已略過維護：專案存放區無法使用",
        )),
        "host_retention_started" => Some(("host retention worker started", "主機保留工作者已啟動")),
        "host_retention_already_running" => {
            Some(("host retention already running", "主機保留已在執行中"))
        }
        "host_retention_initialized" => Some(("host retention initialized", "主機保留已初始化")),
        "host_retention_not_due" => Some(("host retention not due", "主機保留尚未到期")),
        "host_retention_worker_spawn_failed" => Some((
            "host retention worker failed to start",
            "主機保留工作者啟動失敗",
        )),
        "host_retention_worker_failed" => {
            Some(("host retention worker failed", "主機保留工作者執行失敗"))
        }
        "host_retention_claim_unreadable" => {
            Some(("host retention claim unreadable", "主機保留聲明無法讀取"))
        }
        "host_retention_claim_corrupt" => {
            Some(("host retention claim corrupt", "主機保留聲明已損毀"))
        }
        "host_retention_release_refused" => {
            Some(("host retention release refused", "主機保留釋放被拒"))
        }
        "host_retention_lease_unavailable" => {
            Some(("host retention lease unavailable", "主機保留租約無法使用"))
        }
        "host_retention_token_unavailable" => {
            Some(("host retention token unavailable", "主機保留權杖無法產生"))
        }
        "host_retention_claim_superseded" => {
            Some(("host retention claim superseded", "主機保留聲明已被取代"))
        }
        "host_retention_invalid_host_root" => {
            Some(("host retention host root invalid", "主機保留主機根目錄無效"))
        }
        "host_retention_projects_capped" => Some((
            "host retention project scan capped",
            "主機保留專案掃描已達上限",
        )),
        "host_retention_policy_invalid" => {
            Some(("host retention policy invalid", "主機保留原則無效"))
        }
        _ => None,
    }
}

#[path = "ops_host_claim.rs"]
mod claim;
use claim::*;

pub fn claim_clock_skew_ms() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Ok(HOST_RETENTION_CLAIM_SKEW_MS)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionStart {
    Started,
    AlreadyRunning,
    Initialized,
    NotDue,
    /// The run deferred to another run holding the lock: no pass recorded,
    /// the window stays due, and the next due check tries again. `retry_at`
    /// is the still-open window's due edge (last pass plus the host
    /// interval), matching the `next_due_at` convention of the already
    /// running scheduled outcome.
    Deferred {
        reason: String,
        retry_at: Option<std::time::SystemTime>,
    },
    /// The run skipped a data step permanently for this window (an
    /// unavailable boundary or project store): no pass recorded, shown with
    /// its reason.
    Skipped {
        reason: String,
    },
    StartupFailed {
        reason: String,
    },
}

impl RetentionStart {
    /// Stable reason code for the outcome (`Deferred`, `Skipped` and
    /// `StartupFailed` carry their own).
    pub fn reason(&self) -> &str {
        match self {
            RetentionStart::Started => "host_retention_started",
            RetentionStart::AlreadyRunning => "host_retention_already_running",
            RetentionStart::Initialized => "host_retention_initialized",
            RetentionStart::NotDue => "host_retention_not_due",
            RetentionStart::Deferred { reason, .. }
            | RetentionStart::Skipped { reason }
            | RetentionStart::StartupFailed { reason } => reason,
        }
    }
}

/// Human lines for a host-retention outcome: English first, then 繁體中文,
/// carrying no internal ids (no tokens, pids, paths or row ids). The
/// `maintenance --if-due` status text and the runner log share this.
pub fn host_retention_human_text(outcome: &RetentionStart) -> (String, String) {
    if let Some((en, zh)) = host_retention_reason_text(outcome.reason()) {
        return (en.to_string(), zh.to_string());
    }
    match outcome {
        RetentionStart::Deferred { .. } => (
            "maintenance deferred; it will try again on the next due check".to_string(),
            "維護已延後，將在下次到期檢查時重試".to_string(),
        ),
        RetentionStart::Skipped { .. } => {
            ("maintenance skipped".to_string(), "已略過維護".to_string())
        }
        _ => (
            "host retention failed".to_string(),
            "主機保留失敗".to_string(),
        ),
    }
}

/// One status line for a host-retention tick result: `None` for routine
/// outcomes (started, already running, initialized, not due), `Some(line)`
/// for deferred, skipped and failed outcomes and tick errors. The
/// `maintenance --if-due` status text and the runner log share this line,
/// so the command and the runner report the same outcome the same way.
pub fn host_retention_status_line(
    result: &Result<RetentionStart, wefton_foundation::core_error::WeftonError>,
) -> Option<String> {
    let epoch = |time: Option<std::time::SystemTime>| {
        time.and_then(|time| {
            time.duration_since(std::time::SystemTime::UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_secs())
        })
        .map_or("none".to_string(), |secs| secs.to_string())
    };
    match result {
        Ok(
            RetentionStart::Started
            | RetentionStart::AlreadyRunning
            | RetentionStart::Initialized
            | RetentionStart::NotDue,
        ) => None,
        Ok(outcome @ RetentionStart::Deferred { retry_at, .. }) => {
            let (en, zh) = host_retention_human_text(outcome);
            Some(format!(
                "host retention deferred: {en} / {zh} (retryAt {})",
                epoch(*retry_at)
            ))
        }
        Ok(outcome @ RetentionStart::Skipped { .. }) => {
            let (en, zh) = host_retention_human_text(outcome);
            Some(format!("host retention skipped: {en} / {zh}"))
        }
        Ok(outcome @ RetentionStart::StartupFailed { .. }) => {
            let (en, zh) = host_retention_human_text(outcome);
            Some(format!("host retention failed: {en} / {zh}"))
        }
        Err(error) => {
            let reason = failure_reason_for(error);
            let zh = match error.details.get("message_zh_tw") {
                Some(wefton_foundation::core_error::JsonValue::String(zh)) if !zh.is_empty() => {
                    zh.clone()
                }
                _ => host_retention_reason_text(&reason)
                    .map(|(_, zh)| zh.to_string())
                    .unwrap_or_else(|| "主機保留失敗".to_string()),
            };
            Some(format!("host retention error: {} / {zh}", error.message))
        }
    }
}

/// One status line for the newest recorded host-retention failure, shared by
/// `maintenance --if-due` and `runner status`: same shape as
/// [`host_retention_status_line`] (English then 繁體中文, no internal ids;
/// the reason code stays in JSON).
pub fn host_retention_last_failure_line(failure: &LastHostFailure) -> String {
    let (en, zh) = host_retention_human_text(&RetentionStart::StartupFailed {
        reason: failure.reason.clone(),
    });
    let at = failure
        .at
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().to_string())
        .unwrap_or_else(|_| "none".to_string());
    format!("host retention last failure: {en} / {zh} (at {at})")
}

/// One status line for an unreadable host-failure status record, shared by
/// `maintenance --if-due` and `runner status`: the history is incomplete so
/// the status is unknown (English then 繁體中文, no internal ids), never
/// shown as fine.
pub fn host_retention_history_unknown_line() -> String {
    "host retention history incomplete: unknown / 主機保留歷史不完整：未知".to_string()
}

#[derive(Clone, PartialEq, Eq)]
pub struct StartupClaim {
    pub token: String,
    pub pid: u32,
    pub at: u64,
}

impl std::fmt::Debug for StartupClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupClaim")
            .field("token", &format_args!("<redacted>"))
            .field("pid", &self.pid)
            .field("at", &self.at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RetentionStartRequest {
    pub data_dir: std::path::PathBuf,
    pub project: wefton_feature_ports::projects::ProjectRecord,
    pub host_root: std::path::PathBuf,
    pub engine: Option<String>,
    pub now: std::time::SystemTime,
}

/// Durable host-retention entry: when due, exactly one bounded in-process
/// worker runs per host root under one fencing claim.
///
/// * Live owner (process probe) returns `AlreadyRunning` with no second
///   worker and no write on the pre-lock path.
/// * No claim history writes the baseline and returns `Initialized` (no pass).
/// * Not due returns `NotDue` with no store write.
/// * Due takes the claim and runs exactly one worker in a bounded thread,
///   returning `Started`; a start failure releases the claim it took,
///   records the durable failed status plus a `maintenance.host_failure`
///   audit event, and returns `StartupFailed` with a stable reason. A
///   successful pass finishes in one atomic status update, writing an
///   explicit `cleared` record (audited when it supersedes a recorded
///   failure) only when its start tick is higher than the failure's tick;
///   a pass that started before the failure clears nothing, whether or
///   not its own audit event landed.
/// * A worker whose Data step deferred to another run holding
///   `maintenance.lock` releases the claim it took and returns `Deferred`
///   with the reason and the still-open window's due edge as `retry_at`
///   (no pass, no audit event: the window stays due and the next due check
///   tries again). A worker whose Data step skipped permanently (an
///   unavailable boundary or project store) returns `Skipped` with its
///   reason instead of failing.
/// * An unreadable or corrupt claim fails closed (no pass, stable reason).
/// * Every tick error (claim read, lease, token, store or worker errors)
///   records the durable failed status plus a `maintenance.host_failure`
///   audit event carrying the assigned tick, and returns the error
///   unchanged, so the command and the runner record uniformly; only
///   deferred and skipped outcomes record nothing. The audit event is
///   evidence only, appended after the status update: an audit failure
///   never changes status. Status surfaces read the record alone —
///   failed shows the failure, cleared shows clear, and an absent,
///   unreadable or unparseable record reads unknown, never clear.
///   No audit sequence is ever compared for status.
/// * A clock moved back never makes a finished window due again; a live
///   owner is never displaced. The fencing token is never logged, never on
///   argv, and never in diagnostics.
// Worker-error reason for a Data step that deferred to another run holding
// `maintenance.lock`: the claim path classifies it into `Deferred`, never a
// failure. The code is the Data step's own stable skip code.
const DATA_DEFERRED_REASON: &str = "maintenance_running";

// Worker-error reasons for a permanently skipped Data step (an unavailable
// boundary or project store): the claim path classifies them into `Skipped`,
// never a failure. Each code is the Data step's own stable skip code; no
// other worker error uses these reasons.
const DATA_SKIPPED_REASONS: &[&str] = &[
    "filesystem_boundary_unavailable",
    "project_store_unavailable",
];

/// Stable warning when a real host-retention failure could not be
/// recorded: recording stays best effort and never masks the outcome
/// itself, but the loss is never silent.
const HOST_FAILURE_NOT_RECORDED: &str =
    "host retention failure not recorded / 主機保留失敗未能記錄";

/// Stable warning when a status outcome was recorded but its audit
/// evidence event could not be appended: status stays correct (the
/// record is the only source of status), only the evidence is lost.
const HOST_AUDIT_EVIDENCE_LOST: &str = "host retention audit event lost / 主機保留稽核事件遺失";

/// Stable audit reason for a failed host-retention tick: the error's own
/// reason when it is a known host-retention reason, else the generic worker
/// failure. Shared by the worker-error classifier and the early-error
/// recording below so both record the same code.
fn failure_reason_for(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason))
            if host_retention_reason_text(reason).is_some() =>
        {
            reason.clone()
        }
        _ => "host_retention_worker_failed".to_string(),
    }
}

/// Record a real host-retention failure: first one atomic status update
/// (the record is the only source of status), then the
/// `maintenance.host_failure` audit event carrying the assigned tick as
/// evidence. No lease is needed: the update reads the row and writes
/// `tick + 1` in the same transaction, so a failing tick records even
/// while another tick holds the host lease. An audit failure never
/// changes status — the record is already correct — it only warns.
/// Best effort: recording never masks the outcome itself, and deferred or
/// skipped runs record nothing (a deferral is routine and a skip is shown
/// in the outcome, not in the audit log). When the status update itself
/// fails the tick reports the failure in its own return value and nothing
/// is cleared.
fn record_host_failure(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &crate::ops_schedule::RetentionStartRequest,
    reason: &str,
    warn: &mut dyn FnMut(&str),
) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let tick = match upsert_failed_status(state.store(), &request.host_root, reason, request.now) {
        Ok(tick) => tick,
        Err(()) => {
            warn(HOST_FAILURE_NOT_RECORDED);
            return;
        }
    };
    let scope = JsonValue::String(request.host_root.to_string_lossy().into_owned());
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:maintenance",
        "maintenance.host_failure",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("reason".into(), JsonValue::String(reason.to_string())),
                (
                    "failure_tick".into(),
                    JsonValue::Number(JsonNumber::Unsigned(tick)),
                ),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    );
    let Ok(event) = event else {
        warn(HOST_AUDIT_EVIDENCE_LOST);
        return;
    };
    if state.audit().append(&event, &mut |_| {}).is_err() {
        warn(HOST_AUDIT_EVIDENCE_LOST);
    }
}

/// Write the failed status in one atomic update: read the row, assign
/// `tick + 1`, write failed with that tick as both counter and failure
/// tick. Absent rows insert at tick 1; an insert conflict means a
/// concurrent writer won, so the update retries against the fresh row.
/// Returns the assigned tick. Every store failure is an error.
fn upsert_failed_status(
    store: &dyn wefton_state_ports::store::StorePort,
    host_root: &std::path::Path,
    reason: &str,
    at: std::time::SystemTime,
) -> Result<u64, ()> {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::store::InsertRecord;
    let id = host_claim_id(host_root).map_err(|_| ())?;
    for _ in 0..3 {
        let mut tick = 0;
        match store.update(HOST_FAILURE_COLLECTION, &id, None, &mut |draft| {
            tick = status_tick_of(draft).saturating_add(1);
            apply_failed_fields(draft, host_root, reason, at, tick);
            Ok(None)
        }) {
            Ok(_) => return Ok(tick),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {
                match store.insert(
                    HOST_FAILURE_COLLECTION,
                    &InsertRecord {
                        id: id.clone(),
                        fields: failed_record_fields(host_root, reason, at, 1),
                    },
                ) {
                    Ok(_) => return Ok(1),
                    Err(error)
                        if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {}
                    Err(_) => return Err(()),
                }
            }
            Err(_) => return Err(()),
        }
    }
    Err(())
}

/// Stamp a draft row failed: the assigned tick becomes both the counter
/// and the failure's own tick. Failure time, reason and job identify the
/// outcome; cleared-only fields are removed.
fn apply_failed_fields(
    draft: &mut wefton_state_ports::store::StoredRecord,
    host_root: &std::path::Path,
    reason: &str,
    at: std::time::SystemTime,
    tick: u64,
) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let elapsed = at
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    draft.fields.insert(
        HOST_FAILURE_STATE_FIELD.to_string(),
        JsonValue::String(HOST_FAILURE_STATE_FAILED.to_string()),
    );
    draft.fields.insert(
        HOST_FAILURE_JOB_FIELD.to_string(),
        JsonValue::String(host_root.to_string_lossy().into_owned()),
    );
    draft.fields.insert(
        HOST_FAILURE_SECS_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(elapsed.as_secs())),
    );
    draft.fields.insert(
        HOST_FAILURE_NANOS_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(elapsed.subsec_nanos()))),
    );
    draft.fields.insert(
        HOST_FAILURE_REASON_FIELD.to_string(),
        JsonValue::String(reason.to_string()),
    );
    draft.fields.insert(
        HOST_STATUS_TICK_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(tick)),
    );
    draft.fields.insert(
        HOST_STATUS_FAIL_TICK_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(tick)),
    );
    draft.fields.remove(HOST_FAILURE_CLEARED_SECS_FIELD);
    draft.fields.remove(HOST_FAILURE_CLEARED_NANOS_FIELD);
}

fn failed_record_fields(
    host_root: &std::path::Path,
    reason: &str,
    at: std::time::SystemTime,
    tick: u64,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    let mut draft = wefton_state_ports::store::StoredRecord {
        id: String::new(),
        version: 0,
        fields: std::collections::BTreeMap::new(),
    };
    apply_failed_fields(&mut draft, host_root, reason, at, tick);
    draft.fields
}

/// Stamp a draft row cleared: the assigned tick moves the counter while
/// the failure's own tick is preserved for the record (a clear is a
/// record, never a deletion). Failure-only fields are removed.
fn apply_cleared_fields(
    draft: &mut wefton_state_ports::store::StoredRecord,
    host_root: &std::path::Path,
    at: std::time::SystemTime,
    tick: u64,
) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let elapsed = at
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    draft.fields.insert(
        HOST_FAILURE_STATE_FIELD.to_string(),
        JsonValue::String(HOST_FAILURE_STATE_CLEARED.to_string()),
    );
    draft.fields.insert(
        HOST_FAILURE_JOB_FIELD.to_string(),
        JsonValue::String(host_root.to_string_lossy().into_owned()),
    );
    draft.fields.insert(
        HOST_FAILURE_CLEARED_SECS_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(elapsed.as_secs())),
    );
    draft.fields.insert(
        HOST_FAILURE_CLEARED_NANOS_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(elapsed.subsec_nanos()))),
    );
    draft.fields.insert(
        HOST_STATUS_TICK_FIELD.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(tick)),
    );
    draft.fields.remove(HOST_FAILURE_SECS_FIELD);
    draft.fields.remove(HOST_FAILURE_NANOS_FIELD);
    draft.fields.remove(HOST_FAILURE_REASON_FIELD);
}

fn cleared_record_fields(
    host_root: &std::path::Path,
    at: std::time::SystemTime,
    tick: u64,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    let mut draft = wefton_state_ports::store::StoredRecord {
        id: String::new(),
        version: 0,
        fields: std::collections::BTreeMap::new(),
    };
    apply_cleared_fields(&mut draft, host_root, at, tick);
    draft.fields
}

/// Write a pass finish with a version-checked update: read the row and clear a
/// recorded failure only when this pass's start tick is higher than the
/// failure's own tick, using the observed version to reject concurrent changes —
/// a pass that started before a failure never clears it, and recovery
/// passes the claim's original start tick, so a recovered old pass never
/// clears a later failure either. Clearing assigns `tick + 1`; any other
/// row (already clear, a newer failure, or absent handled by insert) is
/// left alone. A failed-to-cleared transition is audited as
/// `maintenance.host_failure_cleared` with the old reason, after the
/// status write; a lost evidence append only warns. Returns `Err` only
/// when the store itself failed, so the tick reports the failure and
/// nothing is cleared.
fn finish_host_pass(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &crate::ops_schedule::RetentionStartRequest,
    start_tick: u64,
    warn: &mut dyn FnMut(&str),
) -> Result<(), ()> {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::store::InsertRecord;
    let id = host_claim_id(&request.host_root).map_err(|_| ())?;
    for _ in 0..3 {
        let current = state
            .store()
            .get(HOST_FAILURE_COLLECTION, &id)
            .map_err(|_| ())?;
        let Some(current) = current else {
            match state.store().insert(
                HOST_FAILURE_COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: cleared_record_fields(&request.host_root, request.now, 1),
                },
            ) {
                Ok(_) => return Ok(()),
                Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {
                    continue;
                }
                Err(_) => return Err(()),
            }
        };
        let reason = match parse_host_failure_record(&current) {
            Some(StoredFailureState::Failed {
                failure, fail_tick, ..
            }) if start_tick > fail_tick => failure.reason,
            None if start_tick >= status_tick_of(&current) => {
                "host_retention_worker_failed".to_string()
            }
            _ => return Ok(()),
        };
        let tick = status_tick_of(&current).saturating_add(1);
        match state.store().update(
            HOST_FAILURE_COLLECTION,
            &id,
            Some(current.version),
            &mut |draft| {
                apply_cleared_fields(draft, &request.host_root, request.now, tick);
                Ok(None)
            },
        ) {
            Ok(_) => {
                audit_host_failure_cleared(state, request, &reason, tick, warn);
                return Ok(());
            }
            Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {
                continue;
            }
            Err(_) => return Err(()),
        }
    }
    Err(())
}

fn audit_host_failure_cleared(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &crate::ops_schedule::RetentionStartRequest,
    reason: &str,
    tick: u64,
    warn: &mut dyn FnMut(&str),
) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let scope = JsonValue::String(request.host_root.to_string_lossy().into_owned());
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:maintenance",
        "maintenance.host_failure_cleared",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("reason".into(), JsonValue::String(reason.to_string())),
                ("tick".into(), JsonValue::Number(JsonNumber::Unsigned(tick))),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    );
    let Ok(event) = event else {
        warn(HOST_AUDIT_EVIDENCE_LOST);
        return;
    };
    if state.audit().append(&event, &mut |_| {}).is_err() {
        warn(HOST_AUDIT_EVIDENCE_LOST);
    }
}

fn status_record_time(
    record: &wefton_state_ports::store::StoredRecord,
    secs_field: &str,
    nanos_field: &str,
) -> Option<std::time::SystemTime> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let number = |field: &str| match record.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    };
    let secs = number(secs_field)?;
    let nanos = number(nanos_field)?;
    let nanos = u32::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
}

enum StoredFailureState {
    Failed {
        failure: LastHostFailure,
        fail_tick: u64,
    },
    Cleared,
}

fn parse_host_failure_record(
    record: &wefton_state_ports::store::StoredRecord,
) -> Option<StoredFailureState> {
    use wefton_foundation::core_error::JsonValue;
    let state = match record.fields.get(HOST_FAILURE_STATE_FIELD) {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return None,
    };
    match state {
        HOST_FAILURE_STATE_FAILED => {
            let reason = match record.fields.get(HOST_FAILURE_REASON_FIELD) {
                Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
                _ => return None,
            };
            let at = status_record_time(record, HOST_FAILURE_SECS_FIELD, HOST_FAILURE_NANOS_FIELD)?;
            // A row written before ticks existed has no fail_tick at
            // all: it reads as zero, so any later pass supersedes it.
            // Rows the current writer produces always carry fail_tick.
            let fail_tick = match record.fields.get(HOST_STATUS_FAIL_TICK_FIELD) {
                Some(_) => tick_or_zero(record, HOST_STATUS_FAIL_TICK_FIELD),
                None => 0,
            };
            Some(StoredFailureState::Failed {
                failure: LastHostFailure { reason, at },
                fail_tick,
            })
        }
        HOST_FAILURE_STATE_CLEARED => {
            let _ = status_record_time(
                record,
                HOST_FAILURE_CLEARED_SECS_FIELD,
                HOST_FAILURE_CLEARED_NANOS_FIELD,
            )?;
            Some(StoredFailureState::Cleared)
        }
        _ => None,
    }
}

/// The newest recorded host-retention failure for a host root: the audit
/// reason code plus the record time. Returned by [`host_failure_status`];
/// rendered by [`host_retention_last_failure_line`] and both status
/// surfaces (`maintenance --if-due` and `runner status`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastHostFailure {
    pub reason: String,
    pub at: std::time::SystemTime,
}

/// Durable host-failure status for a host root, read by both status
/// surfaces. `Clear` means an explicit cleared record. `Failed` carries a
/// recorded failure. `Unknown` means no usable record exists (absent,
/// unreadable or unparseable); `found` is always `None` — the audit is
/// evidence only and is never consulted. The surfaces always mark the
/// unknown state explicitly, never as fine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostFailureStatus {
    Clear,
    Failed(LastHostFailure),
    Unknown { found: Option<LastHostFailure> },
}

/// The durable host-failure status for `host_root`: the status record
/// alone, read without writing and without touching the audit log. The
/// record is the only source of status: failed shows the recorded
/// failure, cleared shows clear, and an absent (never written),
/// unreadable or unparseable record is unknown — never clear, never
/// fine. Audit events are evidence only; no sequence is compared.
/// Infallible: every read problem degrades to `Unknown`.
pub fn host_failure_status(
    state: &dyn wefton_state_ports::store::StatePorts,
    host_root: &std::path::Path,
    _warn: &mut dyn FnMut(&str),
) -> HostFailureStatus {
    match read_host_failure_record(state.store(), host_root) {
        Ok(Some(StoredFailureState::Failed { failure, .. })) => HostFailureStatus::Failed(failure),
        Ok(Some(StoredFailureState::Cleared)) => HostFailureStatus::Clear,
        _ => HostFailureStatus::Unknown { found: None },
    }
}

/// Read the durable status record: `Ok(Some)` when a state is recorded,
/// `Ok(None)` when absent (never written), `Err` when unreadable or
/// unparseable. Callers report unknown. Never `Clear` on absence alone.
fn read_host_failure_record(
    store: &dyn wefton_state_ports::store::StorePort,
    host_root: &std::path::Path,
) -> Result<Option<StoredFailureState>, ()> {
    let id = host_claim_id(host_root).map_err(|_| ())?;
    let record = store.get(HOST_FAILURE_COLLECTION, &id).map_err(|_| ())?;
    let Some(record) = record else {
        return Ok(None);
    };
    Ok(Some(parse_host_failure_record(&record).ok_or(())?))
}

#[allow(clippy::too_many_arguments)]
pub fn start_host_retention_if_due(
    state: &dyn wefton_state_ports::store::StatePorts,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    lease: &dyn wefton_state_ports::store::object_lease::ObjectLeasePort,
    probe: &dyn wefton_state_ports::store::object_lease::OwnerIdentityProbe,
    request: &crate::ops_schedule::RetentionStartRequest,
    warn: &mut dyn FnMut(&str),
) -> Result<crate::ops_schedule::RetentionStart, wefton_foundation::core_error::WeftonError> {
    let outcome = start_host_retention_if_due_inner(
        state, process, engine, agents, lease, probe, request, &mut *warn,
    );
    // Early errors never bypass recording: worker failures already recorded
    // inside arrive as `StartupFailed` (no double record), while every
    // error return records here with its stable reason.
    if let Err(error) = &outcome {
        record_host_failure(state, request, &failure_reason_for(error), warn);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn start_host_retention_if_due_inner(
    state: &dyn wefton_state_ports::store::StatePorts,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    lease: &dyn wefton_state_ports::store::object_lease::ObjectLeasePort,
    probe: &dyn wefton_state_ports::store::object_lease::OwnerIdentityProbe,
    request: &crate::ops_schedule::RetentionStartRequest,
    warn: &mut dyn FnMut(&str),
) -> Result<crate::ops_schedule::RetentionStart, wefton_foundation::core_error::WeftonError> {
    use wefton_state_ports::store::object_lease::OwnerLiveness;
    let claim_id = host_claim_id(&request.host_root)?;
    let lease_id = host_lease_object_id(&request.host_root)?;
    let store = state.store();
    let existing = store
        .get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id)
        .map_err(|_| {
            host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            )
        })?;
    if existing.is_none() {
        let guard = match lease.take(&lease_id) {
            Ok(guard) => guard,
            Err(error) if is_lease_live(&error) => {
                return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
            }
            Err(_) => {
                return Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "host_retention_lease_unavailable",
                ));
            }
        };
        let reread = match store.get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id) {
            Ok(reread) => reread,
            Err(_) => {
                let _ = guard.release();
                return Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "host_retention_claim_unreadable",
                ));
            }
        };
        if let Some(record) = reread {
            let _ = guard.release();
            let claim = parse_host_claim(&record).ok_or_else(|| {
                host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                    "host_retention_claim_corrupt",
                )
            })?;
            if !claim.token.is_empty() {
                match probe.probe(claim.pid, claim.started_at) {
                    OwnerLiveness::Alive | OwnerLiveness::Unconfirmed => {
                        return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
                    }
                    OwnerLiveness::Dead | OwnerLiveness::Mismatch => {}
                }
            }
            return Ok(crate::ops_schedule::RetentionStart::NotDue);
        }
        let baseline = HostClaim {
            token: String::new(),
            pid: 0,
            started_at: None,
            claimed_at: None,
            last_pass: Some(request.now),
        };
        let inserted = store.insert(
            HOST_RETENTION_CLAIM_COLLECTION,
            &wefton_state_ports::store::InsertRecord {
                id: claim_id.clone(),
                fields: host_claim_fields(&baseline),
            },
        );
        let _ = guard.release();
        match inserted {
            Ok(_) => return Ok(crate::ops_schedule::RetentionStart::Initialized),
            Err(error) if is_store_conflict(&error) => {
                return Ok(crate::ops_schedule::RetentionStart::NotDue);
            }
            Err(_) => {
                return Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "host_retention_claim_unreadable",
                ));
            }
        }
    }
    let mut record = existing.expect("host claim reread after none-check");
    if record.fields.contains_key(PENDING) {
        let guard = match lease.take(&lease_id) {
            Ok(guard) => guard,
            Err(error) if is_lease_live(&error) => return Ok(RetentionStart::AlreadyRunning),
            Err(error) => {
                return Err(host_claim_error(error.code, &failure_reason_for(&error)));
            }
        };
        let recovered = (|| {
            let latest = store
                .get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id)
                .map_err(|error| host_claim_error(error.code, &failure_reason_for(&error)))?
                .ok_or_else(claim_unreadable)?;
            // Recovery completes the pending pass status-first inside
            // delivery, keyed by the claim's original start tick, so a
            // recovered old pass never clears a failure recorded after it
            // started. A status error fails the tick (the marker stays and
            // the next tick retries the same finish); missing evidence only
            // reports its pending condition and continues to the due check.
            let mut pending_warns = Vec::new();
            let recovered = deliver_completion(state, request, latest, true, &mut |line: &str| {
                pending_warns.push(line.to_string())
            });
            for line in &pending_warns {
                warn(line);
            }
            let (record, _) = recovered
                .map_err(|error| host_claim_error(error.code, &failure_reason_for(&error)))?;
            Ok(record)
        })();
        // The recovered pass's own error is the one the caller must see;
        // a release failure only surfaces when recovery itself succeeded.
        let release = guard.release();
        record = recovered?;
        release.map_err(|error| host_claim_error(error.code, &failure_reason_for(&error)))?;
    }
    let claim = parse_host_claim(&record).ok_or_else(|| {
        host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        )
    })?;
    if !claim.token.is_empty() {
        match probe.probe(claim.pid, claim.started_at) {
            OwnerLiveness::Alive | OwnerLiveness::Unconfirmed => {
                return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
            }
            OwnerLiveness::Dead | OwnerLiveness::Mismatch => {}
        }
    }
    let last = claim.last_pass.ok_or_else(|| {
        host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        )
    })?;
    let hours = host_interval_hours(&request.project)?;
    let interval = std::time::Duration::from_secs(hours.saturating_mul(3_600));
    if !host_due(last, request.now, interval) {
        return Ok(crate::ops_schedule::RetentionStart::NotDue);
    }
    let guard = match lease.take(&lease_id) {
        Ok(guard) => guard,
        Err(error) if is_lease_live(&error) => {
            return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
        }
        Err(_) => {
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_lease_unavailable",
            ));
        }
    };
    let reread = match store.get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id) {
        Ok(reread) => reread,
        Err(_) => {
            let _ = guard.release();
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            ));
        }
    };
    let Some(reread) = reread else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        ));
    };
    let Some(under) = parse_host_claim(&reread) else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        ));
    };
    if reread.fields.contains_key(PENDING) {
        guard.release()?;
        return Ok(RetentionStart::AlreadyRunning);
    }
    if !under.token.is_empty() {
        match probe.probe(under.pid, under.started_at) {
            OwnerLiveness::Alive | OwnerLiveness::Unconfirmed => {
                let _ = guard.release();
                return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
            }
            OwnerLiveness::Dead | OwnerLiveness::Mismatch => {}
        }
    }
    let Some(under_last) = under.last_pass else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        ));
    };
    if !host_due(under_last, request.now, interval) {
        let _ = guard.release();
        return Ok(crate::ops_schedule::RetentionStart::NotDue);
    }
    let token = match fresh_host_token() {
        Ok(token) => token,
        Err(error) => {
            let _ = guard.release();
            return Err(error);
        }
    };
    let (pid, started_at) = probe.current();
    let owned = HostClaim {
        token: token.clone(),
        pid,
        started_at,
        claimed_at: Some(request.now),
        last_pass: Some(under_last),
    };
    // The pass start tick is one atomic bump of the status counter,
    // higher than every recorded failure, so a pass that started before
    // a failure never clears it. The bump needs no lease of its own.
    let started_pass_tick = match allocate_pass_start_tick(store, &request.host_root) {
        Ok(tick) => tick,
        Err(()) => {
            let _ = guard.release();
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            ));
        }
    };
    let mut pending = host_claim_fields(&owned);
    pending.insert(
        HOST_PASS_TICK_FIELD.to_string(),
        wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(started_pass_tick),
        ),
    );
    let version = reread.version;
    let claimed = store.update(
        HOST_RETENTION_CLAIM_COLLECTION,
        &claim_id,
        Some(version),
        &mut |draft| {
            draft.fields.append(&mut pending);
            Ok(None)
        },
    );
    let _ = guard.release();
    match claimed {
        Ok(_) => {}
        Err(error) if is_store_conflict(&error) => {
            return Ok(crate::ops_schedule::RetentionStart::AlreadyRunning);
        }
        Err(_) => {
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            ));
        }
    }
    let outcome = std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("wefton-host-retention".to_string())
            .spawn_scoped(scope, || {
                let mut worker_warns = Vec::new();
                let outcome = run_host_retention_worker(
                    state,
                    process,
                    engine,
                    agents,
                    lease,
                    probe,
                    request,
                    &token,
                    &mut |line: &str| worker_warns.push(line.to_string()),
                );
                (outcome, worker_warns)
            });
        match handle {
            Ok(handle) => match handle.join() {
                Ok((outcome, worker_warns)) => {
                    for line in &worker_warns {
                        warn(line);
                    }
                    outcome
                }
                Err(_) => Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "host_retention_worker_failed",
                )),
            },
            Err(_) => Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_worker_spawn_failed",
            )),
        }
    });
    match outcome {
        // The worker completed the pass status-first (finish, evidence,
        // marker) and returned its evidence, if any; deferred and skipped
        // runs record no pass and clear nothing. A worker status error
        // arrives below, where the tick reports the failure.
        Ok(_) => Ok(crate::ops_schedule::RetentionStart::Started),
        Err(error) => {
            // The rollback can itself hit a transient store or lease failure.
            // Each retry checks the original token and the current row version.
            for _ in 0..3 {
                if release_host_retention_claim(state, lease, &request.host_root, &token).is_ok() {
                    break;
                }
                if store
                    .get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id)
                    .is_ok_and(|row| {
                        row.and_then(|row| parse_host_claim(&row))
                            .is_none_or(|owner| owner.token != token)
                    })
                {
                    break;
                }
            }
            let reason = failure_reason_for(&error);
            // A skipped Data step is its own outcome, never a failure: a
            // transient lock deferral stays due and retries on the next due
            // check, while a permanent skip is shown with its reason. Only
            // real worker failures are recorded.
            if reason == DATA_DEFERRED_REASON {
                return Ok(crate::ops_schedule::RetentionStart::Deferred {
                    reason,
                    retry_at: under_last.checked_add(interval),
                });
            }
            if DATA_SKIPPED_REASONS.contains(&reason.as_str()) {
                return Ok(crate::ops_schedule::RetentionStart::Skipped { reason });
            }
            record_host_failure(state, request, &reason, warn);
            Ok(crate::ops_schedule::RetentionStart::StartupFailed { reason })
        }
    }
}

/// Release a host-retention claim: only the exact current fencing token
/// releases. A late or foreign token is refused with
/// `host_retention_release_refused` and never releases a replacement owner.
/// An empty token never releases. The token is never logged or echoed.
pub fn release_host_retention_claim(
    state: &dyn wefton_state_ports::store::StatePorts,
    lease: &dyn wefton_state_ports::store::object_lease::ObjectLeasePort,
    host_root: &std::path::Path,
    token: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if token.is_empty() {
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_release_refused",
        ));
    }
    let claim_id = host_claim_id(host_root)?;
    let lease_id = host_lease_object_id(host_root)?;
    let guard = match lease.take(&lease_id) {
        Ok(guard) => guard,
        Err(error) if is_lease_live(&error) => {
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "host_retention_release_refused",
            ));
        }
        Err(_) => {
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_lease_unavailable",
            ));
        }
    };
    let store = state.store();
    let record = match store.get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id) {
        Ok(record) => record,
        Err(_) => {
            let _ = guard.release();
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            ));
        }
    };
    let Some(record) = record else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_release_refused",
        ));
    };
    let Some(claim) = parse_host_claim(&record) else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        ));
    };
    if claim.token.is_empty() || claim.token != token {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_release_refused",
        ));
    }
    let cleared = HostClaim {
        token: String::new(),
        pid: 0,
        started_at: None,
        claimed_at: None,
        last_pass: claim.last_pass,
    };
    let mut pending = host_claim_fields(&cleared);
    let version = record.version;
    let released = store.update(
        HOST_RETENTION_CLAIM_COLLECTION,
        &claim_id,
        Some(version),
        &mut |draft| {
            draft.fields.append(&mut pending);
            Ok(None)
        },
    );
    let _ = guard.release();
    match released {
        Ok(_) => Ok(()),
        Err(error) if is_store_conflict(&error) => Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_release_refused",
        )),
        Err(_) => Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            "host_retention_claim_unreadable",
        )),
    }
}

#[path = "ops_host_worker.rs"]
mod worker;
use worker::{PENDING, claim_unreadable, deliver_completion};
pub use worker::{PassEvidence, run_host_retention_worker};

#[cfg(test)]
mod status_line_tests {
    use super::*;

    fn epoch(time: std::time::SystemTime) -> u64 {
        time.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .expect("test time after epoch")
            .as_secs()
    }

    #[test]
    fn routine_outcomes_stay_silent() {
        for outcome in [
            RetentionStart::Started,
            RetentionStart::AlreadyRunning,
            RetentionStart::Initialized,
            RetentionStart::NotDue,
        ] {
            assert_eq!(
                host_retention_status_line(&Ok(outcome)),
                None,
                "routine outcomes log no status line"
            );
        }
    }

    #[test]
    fn deferred_line_carries_reason_words_and_retry_time() {
        let retry_at =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let line = host_retention_status_line(&Ok(RetentionStart::Deferred {
            reason: "maintenance_running".to_string(),
            retry_at: Some(retry_at),
        }))
        .expect("deferred logs a status line");
        assert!(
            line.starts_with("host retention deferred: "),
            "deferred line names its outcome: {line}"
        );
        assert!(
            line.contains("maintenance deferred while another maintenance run holds the lock"),
            "deferred line carries the English reason text: {line}"
        );
        assert!(
            line.contains("維護已延後"),
            "deferred line carries the 繁體中文 text after the English: {line}"
        );
        assert!(
            line.contains(&format!("(retryAt {})", epoch(retry_at))),
            "deferred line carries the retry time: {line}"
        );
        assert!(
            !line.contains("token") && !line.contains("pid"),
            "deferred line carries no internal ids: {line}"
        );
    }

    #[test]
    fn skipped_line_carries_its_reason() {
        let line = host_retention_status_line(&Ok(RetentionStart::Skipped {
            reason: "project_store_unavailable".to_string(),
        }))
        .expect("skipped logs a status line");
        assert!(
            line.starts_with("host retention skipped: "),
            "skipped line names its outcome: {line}"
        );
        assert!(
            line.contains("project store is unavailable") && line.contains("專案存放區無法使用"),
            "skipped line shows the reason in both languages: {line}"
        );
    }

    #[test]
    fn failed_line_says_failed() {
        let line = host_retention_status_line(&Ok(RetentionStart::StartupFailed {
            reason: "host_retention_worker_failed".to_string(),
        }))
        .expect("failure logs a status line");
        assert!(
            line.starts_with("host retention failed: "),
            "failure line names its outcome: {line}"
        );
    }

    fn epoch_time(secs: u64) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs)
    }

    #[test]
    fn last_failure_line_is_bilingual_without_reason_code() {
        let line = host_retention_last_failure_line(&LastHostFailure {
            reason: "host_retention_projects_capped".to_string(),
            at: epoch_time(1_700_000_000),
        });
        assert!(
            line.starts_with("host retention last failure: "),
            "line names the recorded failure: {line}"
        );
        assert!(
            line.contains("host retention project scan capped"),
            "line carries the English reason text: {line}"
        );
        assert!(
            line.contains("主機保留專案掃描已達上限"),
            "line carries 繁體中文 after the English: {line}"
        );
        assert!(
            line.contains("(at 1700000000)"),
            "line carries the record time: {line}"
        );
        assert!(
            !line.contains("host_retention_projects_capped"),
            "reason codes stay in JSON, not text: {line}"
        );
    }

    #[test]
    fn history_unknown_line_states_unknown_bilingually() {
        let line = host_retention_history_unknown_line();
        assert!(
            line.starts_with("host retention history incomplete: "),
            "line names the incomplete history: {line}"
        );
        assert!(
            line.contains("unknown"),
            "line states unknown in English: {line}"
        );
        assert!(
            line.contains("未知"),
            "line states unknown in 繁體中文 after the English: {line}"
        );
    }

    #[test]
    fn human_text_starts_english_then_traditional_chinese() {
        for outcome in [
            RetentionStart::Deferred {
                reason: "maintenance_running".to_string(),
                retry_at: None,
            },
            RetentionStart::Skipped {
                reason: "project_store_unavailable".to_string(),
            },
            RetentionStart::StartupFailed {
                reason: "host_retention_worker_failed".to_string(),
            },
            RetentionStart::AlreadyRunning,
        ] {
            let (en, zh) = host_retention_human_text(&outcome);
            assert!(
                !en.is_empty() && en.chars().all(|c| (c as u32) < 0x80),
                "English line is ASCII-only: {en}"
            );
            assert!(
                zh.chars().any(|c| (c as u32) > 0x7F),
                "zh-TW line carries CJK text: {zh}"
            );
            assert!(
                !zh.contains(&en),
                "zh-TW line does not repeat the English: {zh}"
            );
        }
    }
}
