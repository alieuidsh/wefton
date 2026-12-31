use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{ClockReconcileResult, ClockReconcileStatus};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{
    RelaunchAccounting, RelaunchAdmissionResult, RelaunchAdmissionStatus, RelaunchAttemptRecord,
};
use wefton_contracts::platform_tree_records::LifecycleClaim;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, LockOptions, StoredRecord};

type Result<T> = std::result::Result<T, WeftonError>;

const COLLECTION: &str = "lifecycle-relaunch-ledger";
use crate::supervisor::quiesce::{read_stop_intent, with_stop_lock};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchPolicy {
    pub count: u32,
    pub window_ms: u64,
    pub spacing_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchSummary {
    pub total_attempts: usize,
    pub admitted_attempts: usize,
    pub latest_revision: u64,
    pub latest_attempt_id: Option<String>,
}

pub fn default_relaunch_policy() -> crate::relaunch_ledger::RelaunchPolicy {
    RelaunchPolicy {
        count: 3,
        window_ms: 600_000,
        spacing_ms: 10_000,
    }
}

#[derive(Clone)]
pub struct RelaunchLedger {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

pub fn relaunch_ledger(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::relaunch_ledger::RelaunchLedger {
    RelaunchLedger { _state, _clock }
}

pub(crate) fn ledger_clock(
    _ledger: &crate::relaunch_ledger::RelaunchLedger,
) -> std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort> {
    _ledger._clock.clone()
}

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn stable_hex_hash(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn lock_path(project: &str) -> PathBuf {
    PathBuf::from(format!(
        "lifecycle-relaunch-{}.lock",
        stable_hex_hash(project)
    ))
}

fn project_of(scope: &PlatformScope) -> Result<&str> {
    scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            refusal(
                ErrorCode::InvalidInput,
                "relaunch ledger scope requires a project_id",
                "重啟帳本範圍需要 project_id",
                "relaunch_scope_invalid",
            )
        })
}

fn status_to_str(status: &RelaunchAdmissionStatus) -> &'static str {
    match status {
        RelaunchAdmissionStatus::Admitted => "admitted",
        RelaunchAdmissionStatus::Exhausted => "exhausted",
        RelaunchAdmissionStatus::Ineligible => "ineligible",
        RelaunchAdmissionStatus::ClockUnconfirmed => "clock_unconfirmed",
        RelaunchAdmissionStatus::Unconfirmed => "unconfirmed",
    }
}

fn status_from_str(value: &str) -> Option<RelaunchAdmissionStatus> {
    match value {
        "admitted" => Some(RelaunchAdmissionStatus::Admitted),
        "exhausted" => Some(RelaunchAdmissionStatus::Exhausted),
        "ineligible" => Some(RelaunchAdmissionStatus::Ineligible),
        "clock_unconfirmed" => Some(RelaunchAdmissionStatus::ClockUnconfirmed),
        "unconfirmed" => Some(RelaunchAdmissionStatus::Unconfirmed),
        _ => None,
    }
}

fn time_to_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn encode_attempt(record: &RelaunchAttemptRecord) -> BTreeMap<String, JsonValue> {
    let text = |s: &str| JsonValue::String(s.into());
    let num = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
    BTreeMap::from([
        (
            "interface_revision".into(),
            text(&record.interface_revision),
        ),
        (
            "schema_version".into(),
            num(u64::from(record.schema_version)),
        ),
        ("request_id".into(), text(&record.request_id)),
        ("scope_os".into(), text(&record.scope.os)),
        (
            "scope_user_identity".into(),
            text(&record.scope.user_identity),
        ),
        (
            "scope_data_dir_identity".into(),
            text(&record.scope.data_dir_identity),
        ),
        (
            "scope_project_id".into(),
            record
                .scope
                .project_id
                .as_deref()
                .map_or(JsonValue::Null, text),
        ),
        ("reason_code".into(), text(&record.reason_code)),
        ("attempt_id".into(), text(&record.attempt_id)),
        (
            "started_at_ms".into(),
            num(time_to_ms(record.started_at_utc)),
        ),
        ("boot_identity".into(), text(&record.boot_identity)),
        ("owner_epoch".into(), num(record.owner_epoch)),
        (
            "admission_status".into(),
            text(status_to_str(&record.admission_status)),
        ),
        ("ledger_revision".into(), num(record.ledger_revision)),
    ])
}

fn decode_attempt(row: &StoredRecord) -> Result<RelaunchAttemptRecord> {
    let corrupt = || {
        refusal(
            ErrorCode::IntegrityFailure,
            "corrupt relaunch ledger record",
            "損毀的重啟帳本記錄",
            "relaunch_ledger_corrupt",
        )
    };
    let str_field = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(corrupt()),
    };
    let u64_field = |key: &str| match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => Ok(*v as u64),
        _ => Err(corrupt()),
    };
    let project_id = match row.fields.get("scope_project_id") {
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(JsonValue::Null) | None => None,
        _ => return Err(corrupt()),
    };
    let schema_version = u32::try_from(u64_field("schema_version")?).map_err(|_| corrupt())?;
    let admission_status = status_from_str(&str_field("admission_status")?).ok_or_else(corrupt)?;
    Ok(RelaunchAttemptRecord {
        interface_revision: str_field("interface_revision")?,
        schema_version,
        request_id: str_field("request_id")?,
        scope: PlatformScope {
            os: str_field("scope_os")?,
            user_identity: str_field("scope_user_identity")?,
            data_dir_identity: str_field("scope_data_dir_identity")?,
            project_id,
        },
        reason_code: str_field("reason_code")?,
        attempt_id: str_field("attempt_id")?,
        started_at_utc: UNIX_EPOCH + Duration::from_millis(u64_field("started_at_ms")?),
        boot_identity: str_field("boot_identity")?,
        owner_epoch: u64_field("owner_epoch")?,
        admission_status,
        ledger_revision: u64_field("ledger_revision")?,
    })
}

pub fn attempts(
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    scope: &PlatformScope,
) -> Result<Vec<RelaunchAttemptRecord>> {
    let project = project_of(scope)?;
    let store = ledger._state.project_store(project)?;
    let rows = store.list(COLLECTION, &|_| true)?;
    let mut out = Vec::new();
    for row in rows {
        let rec = decode_attempt(&row)?;
        if rec.scope == *scope {
            out.push(rec);
        }
    }
    out.sort_by(|a, b| {
        a.ledger_revision
            .cmp(&b.ledger_revision)
            .then_with(|| a.attempt_id.cmp(&b.attempt_id))
    });
    Ok(out)
}

pub fn summary(
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    scope: &PlatformScope,
) -> Result<RelaunchSummary> {
    Ok(summarize(&attempts(ledger, scope)?))
}

pub(crate) fn summarize(rows: &[RelaunchAttemptRecord]) -> RelaunchSummary {
    let admitted_attempts = rows
        .iter()
        .filter(|r| r.admission_status == RelaunchAdmissionStatus::Admitted)
        .count();
    let latest = rows.last();
    RelaunchSummary {
        total_attempts: rows.len(),
        admitted_attempts,
        latest_revision: latest.map_or(0, |r| r.ledger_revision),
        latest_attempt_id: latest.map(|r| r.attempt_id.clone()),
    }
}

pub fn evaluate_admission(
    policy: &crate::relaunch_ledger::RelaunchPolicy,
    history: &[RelaunchAttemptRecord],
    candidate: &RelaunchAttemptRecord,
    clock: &ClockReconcileResult,
) -> RelaunchAdmissionStatus {
    match &clock.clock_evidence {
        ClockEvidence::Unconfirmed => return RelaunchAdmissionStatus::ClockUnconfirmed,
        ClockEvidence::VerifiedWithBaseline { boot_identity, .. }
            if boot_identity != &candidate.boot_identity =>
        {
            return RelaunchAdmissionStatus::ClockUnconfirmed;
        }
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. } => {}
    }
    match clock.status {
        ClockReconcileStatus::ClockUnconfirmed => {
            return RelaunchAdmissionStatus::ClockUnconfirmed;
        }
        ClockReconcileStatus::Expired => return RelaunchAdmissionStatus::Ineligible,
        ClockReconcileStatus::WithinDeadline => {}
    }
    if candidate.attempt_id.is_empty()
        || candidate.boot_identity.is_empty()
        || candidate.owner_epoch == 0
        || candidate
            .scope
            .project_id
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return RelaunchAdmissionStatus::Unconfirmed;
    }
    if policy.count == 0 {
        return RelaunchAdmissionStatus::Exhausted;
    }
    let window = Duration::from_millis(policy.window_ms);
    let spacing = Duration::from_millis(policy.spacing_ms);
    let mut recent_count: u32 = 0;
    let mut latest_counted: Option<SystemTime> = None;

    for prior in history {
        if prior.scope != candidate.scope || prior.boot_identity != candidate.boot_identity {
            continue;
        }
        if prior.attempt_id == candidate.attempt_id {
            return RelaunchAdmissionStatus::Ineligible;
        }
        let counted = matches!(
            prior.admission_status,
            RelaunchAdmissionStatus::Admitted | RelaunchAdmissionStatus::Unconfirmed
        );
        if !counted {
            continue;
        }
        let Ok(elapsed) = candidate
            .started_at_utc
            .duration_since(prior.started_at_utc)
        else {
            return RelaunchAdmissionStatus::ClockUnconfirmed;
        };
        if elapsed <= window {
            recent_count = recent_count.saturating_add(1);
        }
        latest_counted = Some(match latest_counted {
            Some(prev) if prev >= prior.started_at_utc => prev,
            _ => prior.started_at_utc,
        });
    }

    if recent_count >= policy.count {
        return RelaunchAdmissionStatus::Exhausted;
    }
    if let Some(last) = latest_counted {
        let Ok(since_last) = candidate.started_at_utc.duration_since(last) else {
            return RelaunchAdmissionStatus::ClockUnconfirmed;
        };
        if since_last < spacing {
            return RelaunchAdmissionStatus::Ineligible;
        }
    }
    RelaunchAdmissionStatus::Admitted
}

pub(crate) fn admit_with_policy_under_commit<F>(
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    policy: &RelaunchPolicy,
    record: &RelaunchAttemptRecord,
    claim: &LifecycleClaim,
    commit_guard: F,
) -> Result<RelaunchAdmissionResult>
where
    F: FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    let project = project_of(&record.scope)?;
    if record.attempt_id.is_empty()
        || record.boot_identity.is_empty()
        || record.owner_epoch == 0
        || record.request_id.is_empty()
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid relaunch attempt record",
            "無效的重啟嘗試記錄",
            "relaunch_record_invalid",
        ));
    }
    if claim.claim_ref.is_empty()
        || claim.scope != record.scope
        || claim.owner_epoch != record.owner_epoch
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "relaunch admission requires a matching lifecycle claim",
            "重啟核准需要相符的生命週期宣告",
            "relaunch_claim_mismatch",
        ));
    }

    let options = LockOptions {
        timeout: Duration::from_millis(2_000),
        ..wefton_state_ports::store::default_lock_options()
    };
    let lock = ledger
        ._state
        .store()
        .acquire_file_lock(&lock_path(project), &options)?;
    let outcome = (|| -> Result<RelaunchAdmissionResult> {
        let reply = |status, persisted| RelaunchAdmissionResult {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: record.request_id.clone(),
            scope: record.scope.clone(),
            reason_code: record.reason_code.clone(),
            status,
            record: persisted,
        };

        let intent = read_stop_intent(ledger._state.as_ref(), &record.scope)?;
        if intent.active {
            return Ok(reply(RelaunchAdmissionStatus::Ineligible, None));
        }

        let clock_evidence = match ledger._clock.boot_identity() {
            Ok(boot) if !boot.is_empty() && boot == record.boot_identity => ClockEvidence::Verified,
            _ => {
                return Ok(reply(RelaunchAdmissionStatus::ClockUnconfirmed, None));
            }
        };
        let clock_res = ClockReconcileResult {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: record.request_id.clone(),
            scope: record.scope.clone(),
            reason_code: record.reason_code.clone(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: policy.window_ms.max(1),
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            clock_evidence,
            evidence_ref: None,
        };

        let history = attempts(ledger, &record.scope)?;
        let status = evaluate_admission(policy, &history, record, &clock_res);
        if status != RelaunchAdmissionStatus::Admitted {
            return Ok(reply(status, None));
        }

        let next_rev = history
            .iter()
            .map(|r| r.ledger_revision)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| {
                refusal(
                    ErrorCode::IntegrityFailure,
                    "relaunch ledger revision overflow",
                    "重啟帳本版本溢位",
                    "relaunch_ledger_overflow",
                )
            })?;
        let mut persisted = record.clone();
        persisted.admission_status = RelaunchAdmissionStatus::Admitted;
        persisted.ledger_revision = next_rev;
        let store = ledger._state.project_store(project)?;
        let mut insert_record = || -> Result<()> {
            store.insert(
                COLLECTION,
                &InsertRecord {
                    id: persisted.attempt_id.clone(),
                    fields: encode_attempt(&persisted),
                },
            )?;
            Ok(())
        };
        with_stop_lock(ledger._state.as_ref(), &record.scope, |current| {
            if current.active || current.revision != intent.revision {
                return Ok(reply(RelaunchAdmissionStatus::Ineligible, None));
            }
            commit_guard(&mut insert_record)?;
            Ok(reply(
                RelaunchAdmissionStatus::Admitted,
                Some(persisted.clone()),
            ))
        })
    })();
    let release_res = lock.release();
    match (outcome, release_res) {
        (Ok(res), Ok(())) => Ok(res),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err),
    }
}

pub fn admit_with_policy(
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    policy: &RelaunchPolicy,
    record: &RelaunchAttemptRecord,
    claim: &LifecycleClaim,
) -> Result<RelaunchAdmissionResult> {
    admit_with_policy_under_commit(ledger, policy, record, claim, |insert| insert())
}

pub fn admit(
    ledger: &crate::relaunch_ledger::RelaunchLedger,
    record: &RelaunchAttemptRecord,
    claim: &LifecycleClaim,
) -> Result<RelaunchAdmissionResult> {
    admit_with_policy(ledger, &default_relaunch_policy(), record, claim)
}

pub fn relaunch_accounting_for(os: &str) -> RelaunchAccounting {
    match os {
        "windows" | "linux" => RelaunchAccounting::Combined,
        _ => RelaunchAccounting::Ledger,
    }
}
