mod admission_binding;
mod bootstrap;
mod host;
pub(super) use host::{HostAdmissionInput, HostAdmitted, admit_host};
pub(super) mod clock_validation;
use clock_validation::validate_clock;
mod invocation;
mod prompt;
pub(super) use prompt::{assemble_prompt, mark_cut_off};
pub(super) mod issuance;
fn decode_work_identity(value: Option<&V>) -> Result<WorkIdentity, WeftonError> {
    wefton_usage::budget::work_identity_store::decode(
        value,
        "turn_context_work_identity_unavailable",
        "turn_context_work_identity_invalid",
        "Turn context work identity unavailable",
    )
}

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

const COLLECTION: &str = "turn-contexts";
type Fields = BTreeMap<String, V>;

#[derive(Clone)]
struct CreationInput {
    project_id: Option<String>,
    session_id: Option<String>,
    turn_id: Option<String>,
    agent_id: Option<String>,
    runtime: Option<String>,
    message_id: Option<String>,
    work: Option<WorkIdentity>,
    pinned_model: Option<Option<String>>,
    ignore_quota: Option<bool>,
    operation_clock: Option<OperationClock>,
    cancel_revision: Option<u64>,
    prompt_message_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnContextRecord {
    project_id: String,
    session_id: String,
    turn_id: String,
    agent_id: String,
    runtime: String,
    message_id: String,
    work_attempt_id: String,
    attempt: u32,
    pinned_model: Option<String>,
    ignore_quota: bool,
    operation_clock: OperationClock,
    cancel_revision: u64,
    prompt_message_ids: Vec<String>,
    record_revision: u64,
}

enum ContextAccess {
    ProvenNew,
    ReplayOnly,
}
struct RepairPermit {
    predecessor: WorkIdentity,
    successor: WorkIdentity,
}

fn err(code: ErrorCode, field: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Turn context is unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            V::String(format!("turn_context_{field}_unavailable")),
        )]),
    }
}
fn conflict(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "Turn context cannot advance".into(),
        details: BTreeMap::from([("reason".into(), V::String(reason.into()))]),
    }
}
fn required<T>(value: Option<T>, field: &str) -> Result<T, WeftonError> {
    value.ok_or_else(|| err(ErrorCode::Unsupported, field))
}
fn nonempty(value: String, field: &str) -> Result<String, WeftonError> {
    if value.is_empty() {
        Err(err(ErrorCode::IntegrityFailure, field))
    } else {
        Ok(value)
    }
}
fn key(project: &str, session: &str, turn: &str) -> String {
    format!(
        "{}:{}{}:{}{}:{}",
        project.len(),
        project,
        session.len(),
        session,
        turn.len(),
        turn
    )
}
fn identity_matches(work: &WorkIdentity, context: &TurnContextRecord) -> bool {
    work.project_id == context.project_id
        && work.scope.project_id.as_deref() == Some(&context.project_id)
        && work.agent_id == context.agent_id
        && work.session_id == context.session_id
        && work.turn_id.as_deref() == Some(&context.turn_id)
        && work.runtime_id == context.runtime
        && !work.attempt_id.is_empty()
        && work.request_message_ids.contains(&context.message_id)
}
#[rustfmt::skip]
fn validate(input: CreationInput) -> Result<TurnContextRecord, WeftonError> {
    let project_id = nonempty(required(input.project_id, "project_id")?, "project_id")?;
    let session_id = nonempty(required(input.session_id, "session_id")?, "session_id")?;
    let turn_id = nonempty(required(input.turn_id, "turn_id")?, "turn_id")?;
    let agent_id = nonempty(required(input.agent_id, "agent_id")?, "agent_id")?;
    let runtime = nonempty(required(input.runtime, "runtime")?, "runtime")?;
    let message_id = nonempty(required(input.message_id, "message_id")?, "message_id")?;
    let work = required(input.work, "work_attempt_id")?;
    let pinned_model = required(input.pinned_model, "pinned_model")?;
    if pinned_model.as_ref().is_some_and(String::is_empty) { return Err(err(ErrorCode::IntegrityFailure, "pinned_model")); }
    let ignore_quota = required(input.ignore_quota, "ignore_quota")?;
    let operation_clock = required(input.operation_clock, "operation_clock")?;
    validate_clock(&operation_clock, &project_id)?;
    let cancel_revision = required(input.cancel_revision, "cancel_revision")?;
    let prompt_message_ids = required(input.prompt_message_ids, "prompt_message_ids")?;
    if prompt_message_ids.iter().any(String::is_empty) || !prompt_message_ids.contains(&message_id) {
        return Err(err(ErrorCode::IntegrityFailure, "prompt_message_ids"));
    }
    let record = TurnContextRecord { project_id, session_id, turn_id, agent_id, runtime, message_id,
        work_attempt_id: work.attempt_id.clone(), attempt: 1, pinned_model, ignore_quota,
        operation_clock, cancel_revision, prompt_message_ids, record_revision: 0 };
    for (valid, field) in [
        (work.project_id == record.project_id && work.scope.project_id.as_deref() == Some(&record.project_id), "project_id"),
        (work.agent_id == record.agent_id, "agent_id"), (work.session_id == record.session_id, "session_id"),
        (work.turn_id.as_deref() == Some(&record.turn_id), "turn_id"), (work.runtime_id == record.runtime, "runtime"),
        (!work.attempt_id.is_empty(), "work_attempt_id"), (work.request_message_ids.contains(&record.message_id), "message_id"),
    ] { if !valid { return Err(err(ErrorCode::IntegrityFailure, field)); } }
    Ok(record)
}

fn s(v: &str) -> V {
    V::String(v.into())
}
fn n(v: u64) -> V {
    V::Number(JsonNumber::Unsigned(v))
}
fn text<'a>(map: &'a Fields, name: &str, field: &str) -> Result<&'a str, WeftonError> {
    match map.get(name) {
        Some(V::String(v)) if !v.is_empty() => Ok(v),
        _ => Err(err(ErrorCode::IntegrityFailure, field)),
    }
}
fn number(map: &Fields, name: &str, field: &str) -> Result<u64, WeftonError> {
    match map.get(name) {
        Some(V::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        _ => Err(err(ErrorCode::IntegrityFailure, field)),
    }
}
fn time_encode(t: SystemTime) -> String {
    let (sign, duration) = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => ('+', d),
        Err(e) => ('-', e.duration()),
    };
    format!(
        "{sign}{}:{:09}",
        duration.as_secs(),
        duration.subsec_nanos()
    )
}
fn time_decode(value: &str) -> Option<SystemTime> {
    let (sign, body) = value.split_at_checked(1)?;
    let (secs, nanos) = body.split_once(':')?;
    let seconds = secs.parse().ok()?;
    let nanos: u32 = nanos.parse().ok()?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    let duration = Duration::new(seconds, nanos);
    match sign {
        "+" => UNIX_EPOCH.checked_add(duration),
        "-" => UNIX_EPOCH.checked_sub(duration),
        _ => None,
    }
}
#[rustfmt::skip]
pub(super) fn clock_fields(clock: &OperationClock) -> Fields {
    BTreeMap::from([
        ("interface_revision".into(), s(&clock.interface_revision)), ("schema_version".into(), n(clock.schema_version.into())),
        ("request_id".into(), s(&clock.request_id)), ("scope_os".into(), s(&clock.scope.os)),
        ("scope_user".into(), s(&clock.scope.user_identity)), ("scope_data".into(), s(&clock.scope.data_dir_identity)),
        ("scope_project".into(), clock.scope.project_id.as_deref().map(s).unwrap_or(V::Null)),
        ("reason_code".into(), s(&clock.reason_code)), ("operation_id".into(), s(&clock.operation_id)),
        ("boot_identity".into(), s(&clock.boot_identity)), ("owner_epoch".into(), n(clock.owner_epoch)),
        ("started_utc".into(), s(&time_encode(clock.started_utc))), ("remaining_ms".into(), n(clock.remaining_ms)),
        ("elapsed_awake_ms".into(), n(clock.elapsed_awake_ms)), ("elapsed_suspend_ms".into(), n(clock.elapsed_suspend_ms)),
        ("absolute_not_after_utc".into(), clock.absolute_not_after_utc.map(|t| s(&time_encode(t))).unwrap_or(V::Null)),
        ("phase".into(), s(&clock.phase)), ("cancel_revision".into(), n(clock.cancel_revision)),
        ("clock_evidence".into(), match &clock.clock_evidence {
            ClockEvidence::Verified => s("verified"), ClockEvidence::Unconfirmed => s("unconfirmed"),
            ClockEvidence::VerifiedWithBaseline { boot_identity, source, sampled_utc, awake_ms, suspend_inclusive_ms } => V::Object(BTreeMap::from([
                ("boot_identity".into(), s(boot_identity)), ("source".into(), s(source)),
                ("sampled_utc".into(), s(&time_encode(*sampled_utc))), ("awake_ms".into(), n(*awake_ms)),
                ("suspend_inclusive_ms".into(), n(*suspend_inclusive_ms)),
            ])),
        }),
    ])
}
#[rustfmt::skip]
pub(super) fn clock_read(value: &V) -> Result<OperationClock, WeftonError> {
    let V::Object(map) = value else { return Err(err(ErrorCode::IntegrityFailure, "operation_clock")); };
    let t = |name| text(map, name, "operation_clock");
    let num = |name| number(map, name, "operation_clock");
    let parse_time = |value: &str| time_decode(value).ok_or_else(|| err(ErrorCode::IntegrityFailure, "operation_clock"));
    let optional_time = match map.get("absolute_not_after_utc") { Some(V::Null) => None, Some(V::String(v)) => Some(parse_time(v)?), _ => return Err(err(ErrorCode::IntegrityFailure, "operation_clock")) };
    let scope_project = match map.get("scope_project") { Some(V::Null) => None, Some(V::String(v)) if !v.is_empty() => Some(v.clone()), _ => return Err(err(ErrorCode::IntegrityFailure, "operation_clock")) };
    let evidence = match map.get("clock_evidence") {
        Some(V::String(v)) if v == "verified" => ClockEvidence::Verified,
        Some(V::String(v)) if v == "unconfirmed" => ClockEvidence::Unconfirmed,
        Some(V::Object(fields)) => ClockEvidence::VerifiedWithBaseline {
            boot_identity: text(fields, "boot_identity", "operation_clock")?.into(),
            source: text(fields, "source", "operation_clock")?.into(),
            sampled_utc: parse_time(text(fields, "sampled_utc", "operation_clock")?)?,
            awake_ms: number(fields, "awake_ms", "operation_clock")?,
            suspend_inclusive_ms: number(fields, "suspend_inclusive_ms", "operation_clock")?,
        },
        _ => return Err(err(ErrorCode::IntegrityFailure, "operation_clock")),
    };
    Ok(OperationClock { interface_revision: t("interface_revision")?.into(), schema_version: u32::try_from(num("schema_version")?).map_err(|_| err(ErrorCode::IntegrityFailure, "operation_clock"))?,
        request_id: t("request_id")?.into(), scope: PlatformScope { os: t("scope_os")?.into(), user_identity: t("scope_user")?.into(), data_dir_identity: t("scope_data")?.into(), project_id: scope_project },
        reason_code: match map.get("reason_code") { Some(V::String(value)) => value.clone(), _ => return Err(err(ErrorCode::IntegrityFailure, "operation_clock")) }, operation_id: t("operation_id")?.into(), boot_identity: t("boot_identity")?.into(), owner_epoch: num("owner_epoch")?,
        started_utc: parse_time(t("started_utc")?)?, remaining_ms: num("remaining_ms")?, elapsed_awake_ms: num("elapsed_awake_ms")?, elapsed_suspend_ms: num("elapsed_suspend_ms")?,
        absolute_not_after_utc: optional_time, phase: t("phase")?.into(), cancel_revision: num("cancel_revision")?, clock_evidence: evidence })
}
#[rustfmt::skip]
fn fields(record: &TurnContextRecord) -> Fields {
    BTreeMap::from([
        ("project_id".into(), s(&record.project_id)), ("session_id".into(), s(&record.session_id)), ("turn_id".into(), s(&record.turn_id)),
        ("agent_id".into(), s(&record.agent_id)), ("runtime".into(), s(&record.runtime)), ("message_id".into(), s(&record.message_id)),
        ("work_attempt_id".into(), s(&record.work_attempt_id)), ("attempt".into(), n(record.attempt.into())),
        ("pinned_model".into(), record.pinned_model.as_deref().map(s).unwrap_or(V::Null)), ("ignore_quota".into(), V::Bool(record.ignore_quota)),
        ("operation_clock".into(), V::Object(clock_fields(&record.operation_clock))), ("cancel_revision".into(), n(record.cancel_revision)),
        ("prompt_message_ids".into(), V::Array(record.prompt_message_ids.iter().map(|id| s(id)).collect())),
    ])
}
#[rustfmt::skip]
fn decode(row: &StoredRecord) -> Result<TurnContextRecord, WeftonError> {
    let f = &row.fields;
    let field = |name| text(f, name, name).map(str::to_owned);
    let pinned_model = match f.get("pinned_model") { Some(V::Null) => None, Some(V::String(v)) if !v.is_empty() => Some(v.clone()), _ => return Err(err(ErrorCode::IntegrityFailure, "pinned_model")) };
    let ignore_quota = match f.get("ignore_quota") { Some(V::Bool(v)) => *v, _ => return Err(err(ErrorCode::IntegrityFailure, "ignore_quota")) };
    let prompt_message_ids = match f.get("prompt_message_ids") { Some(V::Array(items)) => items.iter().map(|v| match v { V::String(s) if !s.is_empty() => Ok(s.clone()), _ => Err(err(ErrorCode::IntegrityFailure, "prompt_message_ids")) }).collect::<Result<Vec<_>,_>>()?, _ => return Err(err(ErrorCode::IntegrityFailure, "prompt_message_ids")) };
    let attempt = u32::try_from(number(f, "attempt", "attempt")?).map_err(|_| err(ErrorCode::IntegrityFailure, "attempt"))?;
    let result = TurnContextRecord { project_id: field("project_id")?, session_id: field("session_id")?, turn_id: field("turn_id")?, agent_id: field("agent_id")?, runtime: field("runtime")?, message_id: field("message_id")?, work_attempt_id: field("work_attempt_id")?, attempt,
        pinned_model, ignore_quota, operation_clock: clock_read(f.get("operation_clock").ok_or_else(|| err(ErrorCode::IntegrityFailure, "operation_clock"))?)?, cancel_revision: number(f, "cancel_revision", "cancel_revision")?, prompt_message_ids, record_revision: row.version };
    if row.version == 0 || attempt == 0 || row.id != key(&result.project_id, &result.session_id, &result.turn_id) { return Err(err(ErrorCode::IntegrityFailure, "attempt")); }
    if !result.prompt_message_ids.contains(&result.message_id) { return Err(err(ErrorCode::IntegrityFailure, "prompt_message_ids")); }
    validate_clock(&result.operation_clock, &result.project_id)?;
    Ok(result)
}

pub(super) fn load_attempt(
    store: &dyn StorePort,
    project: &str,
    session: &str,
    turn: &str,
    message: &str,
    agent: &str,
    runtime: &str,
) -> Result<u32, WeftonError> {
    let row = store
        .get(COLLECTION, &key(project, session, turn))?
        .ok_or_else(|| err(ErrorCode::Unsupported, "attempt"))?;
    let context = decode(&row)?;
    if context.project_id != project
        || context.session_id != session
        || context.turn_id != turn
        || context.message_id != message
        || context.agent_id != agent
        || context.runtime != runtime
    {
        return Err(err(ErrorCode::IntegrityFailure, "attempt"));
    }
    Ok(context.attempt)
}

#[rustfmt::skip]
fn create_or_replay(
    lock_store: &dyn StorePort,
    store: &dyn StorePort,
    input: CreationInput,
    permit: &bootstrap::BootstrapPermit<'_>,
    access: &ContextAccess,
    originate: &mut dyn FnMut() -> Result<OperationClock, WeftonError>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<TurnContextRecord, WeftonError> {
    bootstrap::create_first(lock_store, store, input, permit, matches!(access, ContextAccess::ProvenNew), originate, relay)
}
#[rustfmt::skip]
fn load_existing(store: &dyn StorePort, project: &str, session: &str, turn: &str, message: &str, prompt: &[String]) -> Result<Option<TurnContextRecord>, WeftonError> {
    for (value, field) in [(project, "project_id"), (session, "session_id"), (turn, "turn_id"), (message, "message_id")] {
        if value.is_empty() { return Err(err(ErrorCode::IntegrityFailure, field)); }
    }
    let Some(row) = store.get(COLLECTION, &key(project, session, turn))? else { return Ok(None); };
    let record = decode(&row)?;
    if record.message_id != message { return Err(err(ErrorCode::IntegrityFailure, "message_id")); }
    if record.prompt_message_ids != prompt { return Err(err(ErrorCode::IntegrityFailure, "prompt_message_ids")); }
    Ok(Some(record))
}
#[rustfmt::skip]
fn replay(row: &StoredRecord, candidate: &TurnContextRecord) -> Result<TurnContextRecord, WeftonError> {
    let existing = decode(row)?;
    for (valid, field) in [
        (existing.project_id == candidate.project_id, "project_id"), (existing.session_id == candidate.session_id, "session_id"),
        (existing.turn_id == candidate.turn_id, "turn_id"), (existing.agent_id == candidate.agent_id, "agent_id"),
        (existing.runtime == candidate.runtime, "runtime"), (existing.message_id == candidate.message_id, "message_id"),
        (existing.work_attempt_id == candidate.work_attempt_id, "work_attempt_id"), (existing.pinned_model == candidate.pinned_model, "pinned_model"),
        (existing.ignore_quota == candidate.ignore_quota, "ignore_quota"), (existing.operation_clock == candidate.operation_clock, "operation_clock"),
        (existing.prompt_message_ids == candidate.prompt_message_ids, "prompt_message_ids"),
    ] { if !valid { return Err(err(ErrorCode::IntegrityFailure, field)); } }
    Ok(existing)
}
#[rustfmt::skip]
fn repair(store: &dyn StorePort, previous: &TurnContextRecord, permit: &RepairPermit) -> Result<TurnContextRecord, WeftonError> {
    let id = key(&previous.project_id, &previous.session_id, &previous.turn_id);
    let current = store.get(COLLECTION, &id)?.ok_or_else(|| err(ErrorCode::Unsupported, "attempt"))?;
    if current.version != previous.record_revision { return Err(conflict("turn_context_revision_changed")); }
    let actual = decode(&current)?;
    if &actual != previous || !identity_matches(&permit.predecessor, previous) || permit.predecessor.attempt_id != previous.work_attempt_id
        || !identity_matches(&permit.successor, previous) || permit.successor.attempt_id == previous.work_attempt_id
        || permit.successor.predecessor_attempt_id.as_deref() != Some(&previous.work_attempt_id)
    { return Err(err(ErrorCode::IntegrityFailure, "work_attempt_id")); }
    let next = previous.attempt.checked_add(1).ok_or_else(|| conflict("turn_context_attempt_overflow"))?;
    let mut change = |row: &mut StoredRecord| {
        let seen = decode(row)?;
        if &seen != previous { return Err(conflict("turn_context_revision_changed")); }
        row.fields.insert("attempt".into(), n(next.into()));
        row.fields.insert("work_attempt_id".into(), s(&permit.successor.attempt_id));
        if row.fields.contains_key("work_identity") {
            row.fields.insert(
                "work_identity".into(),
                wefton_usage::budget::work_identity_store::encode(&permit.successor),
            );
        }
        Ok(None)
    };
    match store.update(COLLECTION, &id, Some(previous.record_revision), &mut change) {
        Ok(commit) => decode(&commit.value),
        Err(error) if error.code == ErrorCode::Conflict => Err(conflict("turn_context_revision_changed")),
        Err(error) => Err(error),
    }
}

pub(super) fn cancel_registered(
    state: &dyn wefton_state_ports::store::StatePorts,
    host: &super::running_host::RunningHost,
    expected_agent: &str,
    expected_runtime: &str,
    revision: u64,
) -> Result<(), WeftonError> {
    let lock = crate::continuity::acquire_project_lock(state.store(), Some(&host.project))?;
    let outcome = (|| {
        let store = state.project_store(&host.project)?;
        let id = key(&host.project, &host.session, &host.turn);
        let row = store
            .get(COLLECTION, &id)?
            .ok_or_else(|| err(ErrorCode::Unsupported, "cancel_revision"))?;
        let snapshot = decode(&row)?;
        if snapshot.work_attempt_id != host.attempt {
            return Err(conflict("turn_work_identity_changed"));
        }
        if snapshot.agent_id != expected_agent || snapshot.runtime != expected_runtime {
            return Err(err(ErrorCode::IntegrityFailure, "actor"));
        }
        let result = snapshot
            .cancel_revision
            .checked_add(1)
            .ok_or_else(|| conflict("turn_cancel_revision_overflow"))?;
        if revision != result {
            return Err(conflict("turn_context_revision_changed"));
        }
        let permit = cancel::CancelPermit {
            prior_revision: snapshot.cancel_revision,
            result_revision: revision,
            replay: false,
        };
        cancel::cancel_revision(store, &snapshot, &permit)?;
        Ok(())
    })();
    let released = lock.release();
    match outcome {
        Ok(()) => released.map_err(|mut error| {
            error
                .details
                .insert("cancel_revision_committed".into(), V::Bool(true));
            error
        }),
        Err(error) => Err(error),
    }
}

#[path = "turn_context_cancel.rs"]
mod cancel;
#[cfg(test)]
use cancel::*;

#[cfg(test)]
#[path = "../../tests/it/support/turn_context_cancel_tests.rs"]
mod cancel_tests;

#[cfg(test)]
pub(super) mod tests {
    use super::bootstrap::tests::create_or_replay;
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use wefton_state_ports::store::{AdvisoryLock, DurableCommit, LockOptions, VersionedPatch};

    #[derive(Clone, Default)]
    pub(in crate::session_command) struct FakeStore(
        pub(in crate::session_command) Arc<Mutex<BTreeMap<(String, String), StoredRecord>>>,
        pub(super) Arc<(Mutex<bool>, Condvar)>,
        pub(super) Arc<AtomicBool>,
        pub(super) Arc<AtomicBool>,
        Arc<(Mutex<bool>, Condvar)>,
        pub(super) Arc<std::sync::atomic::AtomicUsize>,
    );
    #[test]
    fn persisted_attempt_is_loaded_and_missing_or_mismatched_records_refuse() {
        let store = FakeStore::default();
        let lookup = || load_attempt(&store, "p1", "s1", "t1", "m1", "a1", "runtime.r");
        assert_eq!(lookup().unwrap_err().code, ErrorCode::Unsupported);
        let record = validate(input()).unwrap();
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: key("p1", "s1", "t1"),
                    fields: fields(&record),
                },
            )
            .unwrap();
        assert_eq!(lookup().unwrap(), 1);
        assert_eq!(
            load_attempt(&store, "p1", "s1", "t1", "m1", "other", "runtime.r")
                .unwrap_err()
                .code,
            ErrorCode::IntegrityFailure
        );
    }
    struct FakeLock(Arc<(Mutex<bool>, Condvar)>, Arc<AtomicBool>);
    impl Drop for FakeLock {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap() = false;
            self.0.1.notify_one();
        }
    }
    impl AdvisoryLock for FakeLock {
        fn touch(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            if self.1.load(Ordering::SeqCst) {
                return Err(conflict("injected_lock_release_failure"));
            }
            Ok(())
        }
    }
    #[rustfmt::skip]
    impl StorePort for FakeStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { if collection == "recovery_work_scope" { assert!(*self.1.0.lock().unwrap()); } Ok(self.0.lock().unwrap().get(&(collection.into(), id.into())).cloned()) }
        fn list(&self, collection: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { Ok(self.0.lock().unwrap().iter().filter(|((name, _), row)| name == collection && predicate(row)).map(|(_, row)| row.clone()).collect()) }
        fn insert(&self, collection: &str, record: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.0.lock().unwrap();
            if rows.contains_key(&(collection.into(), record.id.clone())) { return Err(conflict("duplicate")); }
            let row = StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() };
            rows.insert((collection.into(), row.id.clone()), row.clone()); Ok(DurableCommit { value: row })
        }
        fn update(&self, collection: &str, id: &str, version: Option<u64>, mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.0.lock().unwrap(); let target = (collection.into(), id.into()); let old = rows.get(&target).ok_or_else(|| conflict("missing"))?;
            if version.is_some_and(|v| v != old.version) { return Err(conflict("stale")); }
            let mut next = old.clone();
            if let Some(replacement) = mutator(&mut next)? { next = replacement; }
            next.version = old.version + 1; rows.insert(target, next.clone()); Ok(DurableCommit { value: next })
        }
        fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { panic!("unexpected update_many") }
        fn delete(&self, collection: &str, id: &str, version: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { let mut rows = self.0.lock().unwrap(); let target = (collection.into(), id.into()); let Some(old) = rows.get(&target) else { return Ok(DurableCommit { value: false }) }; if version.is_some_and(|v| v != old.version) { return Err(conflict("stale")); } rows.remove(&target); Ok(DurableCommit { value: true }) }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { panic!("unexpected prune") }
        fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { panic!("unexpected archive") }
        fn commit_batch(&self, changes: &[wefton_state_ports::store::AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
            use wefton_state_ports::store::AuditedChange::{Insert, Replace};
            let mut rows = self.0.lock().unwrap(); let mut next = rows.clone();
            for change in changes {
                match change {
                    Insert { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        if next.contains_key(&key) { return Err(conflict("duplicate")); }
                        next.insert(key, StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() });
                    }
                    Replace { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        let previous = next.get(&key).ok_or_else(|| conflict("missing"))?;
                        if previous.version != record.version { return Err(conflict("stale")); }
                        let mut updated = record.clone(); updated.version += 1; next.insert(key, updated);
                    }
                    _ => return Err(conflict("unsupported_batch")),
                }
            }
            *rows = next; Ok(DurableCommit { value: () })
        }
        fn commit_audited(&self, changes: &[wefton_state_ports::store::AuditedChange], _: &[wefton_state_ports::store::AuditObligation]) -> Result<DurableCommit<()>, WeftonError> {
            if self.5.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err(conflict("ledger_chain_contended"));
            }
            let mut rows = self.0.lock().unwrap(); let mut next = rows.clone(); for change in changes { let wefton_state_ports::store::AuditedChange::Insert { collection, record } = change else { panic!("unexpected batch") };
                if self.2.load(Ordering::SeqCst) && collection == "runtime-sessions" { return Err(conflict("injected_continuity_failure")); }
                if next.contains_key(&(collection.clone(), record.id.clone())) { return Err(conflict("duplicate")); } next.insert((collection.clone(), record.id.clone()), StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() }); }
            *rows = next; Ok(DurableCommit { value: () })
        }
        fn acquire_file_lock(&self, path: &std::path::Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            assert!(path == std::path::Path::new("locks/project-p1.lock") || path == std::path::Path::new("locks/effect-authorization.lock"));
            let slot = if path.ends_with("effect-authorization.lock") { &self.4 } else { &self.1 };
            let held = slot.0.lock().unwrap();
            let mut held = slot.1.wait_while(held, |held| *held).unwrap();
            *held = true; drop(held);
            Ok(Box::new(FakeLock(slot.clone(), self.3.clone())))
        }
    }
    #[rustfmt::skip]
    pub(super) fn work(attempt: &str, predecessor: Option<&str>) -> WorkIdentity {
        WorkIdentity { interface_revision: "v1".into(), schema_version: 1, request_id: "r1".into(), scope: scope(), reason_code: "work".into(), project_id: "p1".into(), agent_id: "a1".into(), run_id: "run".into(), session_id: "s1".into(), turn_id: Some("t1".into()), attempt_id: attempt.into(), request_message_ids: vec!["m1".into()], task_ids: vec![], runtime_id: "runtime.r".into(), mode: "agent".into(), context_identity_ref: "ctx".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 2, predecessor_attempt_id: predecessor.map(str::to_owned) }
    }
    #[rustfmt::skip]
    fn scope() -> PlatformScope { PlatformScope { os: "linux".into(), user_identity: "user".into(), data_dir_identity: "data".into(), project_id: Some("p1".into()) } }
    #[rustfmt::skip]
    pub(in crate::session_command) fn clock() -> OperationClock {
        OperationClock { interface_revision: "v1".into(), schema_version: 1, request_id: "r1".into(), scope: scope(), reason_code: "start".into(), operation_id: "op".into(), boot_identity: "boot".into(), owner_epoch: 1, started_utc: UNIX_EPOCH + Duration::from_secs(1_794_873_600), remaining_ms: 10000, elapsed_awake_ms: 10, elapsed_suspend_ms: 0, absolute_not_after_utc: None, phase: "turn".into(), cancel_revision: 3, clock_evidence: ClockEvidence::VerifiedWithBaseline { boot_identity: "boot".into(), source: "LinuxBoottimeMonotonic".into(), sampled_utc: UNIX_EPOCH + Duration::from_secs(1_794_873_600), awake_ms: 10000, suspend_inclusive_ms: 12000 } }
    }
    #[rustfmt::skip]
    pub(super) fn input() -> CreationInput {
        CreationInput { project_id: Some("p1".into()), session_id: Some("s1".into()), turn_id: Some("t1".into()), agent_id: Some("a1".into()), runtime: Some("runtime.r".into()), message_id: Some("m1".into()), work: Some(work("w1", None)), pinned_model: Some(None), ignore_quota: Some(false), operation_clock: Some(clock()), cancel_revision: Some(7), prompt_message_ids: Some(vec!["m1".into(), "m2".into()]) }
    }
    pub(super) fn reason(error: &WeftonError) -> Option<&V> {
        error.details.get("reason")
    }

    #[test]
    #[rustfmt::skip]
    fn cancellation_cas_replay_stale_and_overflow() {
        let store = FakeStore::default();
        let first = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
        let new = CancelPermit { prior_revision: 7, result_revision: 8, replay: false };
        let lock = store.acquire_file_lock(std::path::Path::new("locks/project-p1.lock"), &wefton_state_ports::store::default_lock_options()).unwrap();
        let second = cancel_revision(&store, &first, &new).unwrap();
        assert_eq!((second.cancel_revision, second.record_revision, second.attempt), (8, 2, 1));
        let replay = CancelPermit { replay: true, ..new };
        assert_eq!(cancel_revision(&store, &first, &replay).unwrap(), second);
        assert_eq!(reason(&cancel_revision(&store, &first, &new).unwrap_err()), Some(&s("turn_context_revision_changed")));
        drop(lock);
        let mut max = second.clone(); max.cancel_revision = u64::MAX;
        store.0.lock().unwrap().get_mut(&(COLLECTION.into(), key("p1", "s1", "t1"))).unwrap().fields.insert("cancel_revision".into(), n(u64::MAX));
        let overflow = CancelPermit { prior_revision: u64::MAX, result_revision: 0, replay: false };
        assert_eq!(reason(&cancel_revision(&store, &max, &overflow).unwrap_err()), Some(&s("turn_cancel_revision_overflow")));
        assert_eq!(decode(&store.get(COLLECTION, &key("p1", "s1", "t1")).unwrap().unwrap()).unwrap(), max);
    }

    #[test]
    #[rustfmt::skip]
    fn unavailable_and_invalid_inputs_never_write() {
        let store = FakeStore::default();
        let missing = vec![
            (CreationInput { project_id: None, ..input() }, "project_id"), (CreationInput { session_id: None, ..input() }, "session_id"),
            (CreationInput { turn_id: None, ..input() }, "turn_id"), (CreationInput { agent_id: None, ..input() }, "agent_id"),
            (CreationInput { runtime: None, ..input() }, "runtime"), (CreationInput { message_id: None, ..input() }, "message_id"),
            (CreationInput { work: None, ..input() }, "work_attempt_id"), (CreationInput { cancel_revision: None, ..input() }, "cancel_revision"),
            (CreationInput { prompt_message_ids: None, ..input() }, "prompt_message_ids"),
        ];
        for (candidate, field) in missing {
            let error = create_or_replay(&store, candidate, &ContextAccess::ProvenNew).unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported); assert_eq!(reason(&error), Some(&s(&format!("turn_context_{field}_unavailable"))));
        }
        let no_clock = CreationInput { operation_clock: None, ..input() };
        let error = create_or_replay(&store, no_clock, &ContextAccess::ProvenNew).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported); assert_eq!(reason(&error), Some(&s("turn_context_operation_clock_unavailable")));
        let no_model = CreationInput { pinned_model: None, ..input() };
        let error = create_or_replay(&store, no_model, &ContextAccess::ProvenNew).unwrap_err();
        assert_eq!(reason(&error), Some(&s("turn_context_pinned_model_unavailable")));
        let no_override = CreationInput { ignore_quota: None, ..input() };
        let error = create_or_replay(&store, no_override, &ContextAccess::ProvenNew).unwrap_err();
        assert_eq!(reason(&error), Some(&s("turn_context_ignore_quota_unavailable")));
        let bad_membership = CreationInput { prompt_message_ids: Some(vec!["other".into()]), ..input() };
        let error = create_or_replay(&store, bad_membership, &ContextAccess::ProvenNew).unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityFailure); assert_eq!(reason(&error), Some(&s("turn_context_prompt_message_ids_unavailable")));
        let error = create_or_replay(&store, input(), &ContextAccess::ReplayOnly).unwrap_err();
        assert_eq!(reason(&error), Some(&s("turn_context_attempt_unavailable"))); assert!(store.0.lock().unwrap().is_empty());
    }
    #[test]
    #[rustfmt::skip]
    fn committed_reopen_replay_repair_and_stale_loser() {
        let store = FakeStore::default();
        let first = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
        assert_eq!(first.attempt, 1); assert_eq!(first.record_revision, 1); assert_eq!(first.pinned_model, None); assert!(!first.ignore_quota);
        let reopened = store.clone();
        let again = create_or_replay(&reopened, input(), &ContextAccess::ReplayOnly).unwrap();
        assert_eq!(again, first); assert_eq!(reopened.0.lock().unwrap().keys().filter(|(collection, _)| collection == COLLECTION).count(), 1); assert_eq!(reopened.0.lock().unwrap().len(), 4);
        let ClockEvidence::VerifiedWithBaseline { boot_identity, source, sampled_utc, awake_ms, suspend_inclusive_ms } = &again.operation_clock.clock_evidence else { panic!("missing baseline") };
        assert_eq!(boot_identity, "boot"); assert_eq!(source, "LinuxBoottimeMonotonic");
        assert_eq!(*sampled_utc, UNIX_EPOCH + Duration::from_secs(1_794_873_600));
        assert_eq!(*awake_ms, 10000); assert_eq!(*suspend_inclusive_ms, 12000);
        assert_eq!(load_existing(&reopened, "p1", "s1", "t1", "m1", &["m1".into(), "m2".into()]).unwrap(), Some(first.clone()));
        assert_eq!(reason(&load_existing(&reopened, "p1", "s1", "t1", "m1", &["m2".into(), "m1".into()]).unwrap_err()), Some(&s("turn_context_prompt_message_ids_unavailable")));
        let permit = RepairPermit { predecessor: work("w1", None), successor: work("w2", Some("w1")) };
        let second = repair(&reopened, &first, &permit).unwrap();
        assert_eq!(second.attempt, 2); assert_eq!(second.work_attempt_id, "w2"); assert_eq!(second.record_revision, 2);
        let error = repair(&reopened, &first, &permit).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict); assert_eq!(reason(&error), Some(&s("turn_context_revision_changed")));
        let mut successor = input(); successor.work = Some(work("w2", Some("w1")));
        assert_eq!(create_or_replay(&reopened, successor, &ContextAccess::ReplayOnly).unwrap(), second);
        let mut wrong = input(); wrong.message_id = Some("other".into());
        assert_eq!(create_or_replay(&reopened, wrong, &ContextAccess::ReplayOnly).unwrap_err().code, ErrorCode::IntegrityFailure);
        assert_eq!(reopened.0.lock().unwrap().keys().filter(|(collection, _)| collection == COLLECTION).count(), 1); assert_eq!(reopened.0.lock().unwrap().len(), 4);
    }
    #[test]
    #[rustfmt::skip]
    fn overflow_and_malformed_reopen_fail_without_writes() {
        let store = FakeStore::default();
        let first = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
        let id = key("p1", "s1", "t1");
        { let mut rows = store.0.lock().unwrap(); rows.get_mut(&(COLLECTION.into(), id.clone())).unwrap().fields.insert("attempt".into(), n(u32::MAX.into())); }
        let max = decode(&store.get(COLLECTION, &id).unwrap().unwrap()).unwrap();
        let permit = RepairPermit { predecessor: work("w1", None), successor: work("w2", Some("w1")) };
        let error = repair(&store, &max, &permit).unwrap_err(); assert_eq!(reason(&error), Some(&s("turn_context_attempt_overflow")));
        assert_eq!(store.get(COLLECTION, &id).unwrap().unwrap().version, first.record_revision);
        { let mut rows = store.0.lock().unwrap(); rows.get_mut(&(COLLECTION.into(), id.clone())).unwrap().fields.insert("attempt".into(), V::Number(JsonNumber::Signed(1))); }
        let signed = create_or_replay(&store, input(), &ContextAccess::ReplayOnly).unwrap_err();
        assert_eq!(signed.code, ErrorCode::IntegrityFailure); assert_eq!(reason(&signed), Some(&s("turn_context_attempt_unavailable")));
        { let mut rows = store.0.lock().unwrap(); rows.get_mut(&(COLLECTION.into(), id.clone())).unwrap().fields.remove("ignore_quota"); }
        let error = create_or_replay(&store, input(), &ContextAccess::ReplayOnly).unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityFailure); assert_eq!(reason(&error), Some(&s("turn_context_ignore_quota_unavailable")));
    }
}
