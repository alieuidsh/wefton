#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceTimerEvent {
    Skipped,
    Done,
    Failed,
    TickFailed,
}

pub trait MaintenanceTimer {
    fn tick(&mut self) -> Result<bool, wefton_foundation::core_error::WeftonError>;
    fn settle(
        &mut self,
        _timeout: std::time::Duration,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub fn settle_default_ms() -> u64 {
    5_000
}

pub const DEFAULT_INTERVAL_HOURS: u64 = 6;

/// Audit window for the due-check when the store already holds a last-pass time:
/// every completed pass of any kind (scheduled, timer, human) writes the
/// store record, so this scan is only a backstop for passes recorded before
/// the store record existed; the store time itself is never buried.
pub const LAST_PASS_SCAN_LIMIT: usize = 1024;

/// Audit window for the due-check when the store holds no last-pass time (a
/// pass recorded before the store record existed). One bounded tail read,
/// never a full-log walk; a pass older than this window with no store record
/// reads as unknown (fail-closed toward not running, never toward running).
/// The next pass that writes the store index ends the unknown state.
///
/// The window stays small on purpose: reaching `Unknown` in a test means
/// burying this many integrity-checked audit events through the real audit
/// log, where every append re-verifies the whole hash chain (quadratic). At
/// 16,384 that bury alone exceeded the 240 s gate timeout; at 1,536 the
/// entry test finishes in about half a minute. The floor is the deepest
/// covered backstop: one audit-only pass under `LAST_PASS_SCAN_LIMIT` noise
/// (1,025 records) must still read as a complete history, pinned by
/// `unknown_window_stays_buriable_within_test_timeout` below.
pub const LAST_PASS_SCAN_MAX: usize = 1536;

/// The newest `maintenance.pass` time recorded for the project, or the
/// completeness of that search. `Found` carries the newest time from the
/// durable store record merged with the newest matching audit event (never
/// from memory). `NoneInCompleteHistory` means the bounded tail read saw the
/// whole history and found no pass. `Unknown` means the store holds no time
/// and the bounded tail read was truncated, so an older pass may exist
/// outside the window; callers treat it as not due (fail closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastPass {
    Found(std::time::SystemTime),
    NoneInCompleteHistory,
    Unknown,
}

impl LastPass {
    /// The newest pass time when found, for status reporting.
    pub fn as_option(&self) -> Option<std::time::SystemTime> {
        match self {
            LastPass::Found(time) => Some(*time),
            LastPass::NoneInCompleteHistory | LastPass::Unknown => None,
        }
    }
}

/// Store collection holding the newest completed pass time per project
/// (one record per project id). Written by `record_completed_pass` after
/// every completed pass of any kind (scheduled, timer, human), so the
/// due-check never depends on how deep a pass sits in the audit log.
pub const LAST_PASS_COLLECTION: &str = "maintenance-last-pass";

const LAST_PASS_SECS_FIELD: &str = "pass_at_secs";
const LAST_PASS_NANOS_FIELD: &str = "pass_at_nanos";

/// The newest `maintenance.pass` time recorded for the project: the newest of
/// the durable store record and the newest matching audit event (never from
/// memory). A read failure or an unparseable store record fails closed.
/// With no store record the audit tail is probed one record
/// past the window to tell a complete history (`NoneInCompleteHistory`) from
/// a truncated one (`Unknown`); only the newest window is searched for passes
/// so a pass older than the tail reads as `Unknown`, never as due.
pub fn last_completed_pass_at(
    store: &dyn wefton_state_ports::store::StorePort,
    audit: &dyn wefton_state_ports::audit::AuditPort,
    project_id: &str,
) -> Result<LastPass, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let stored = read_stored_last_pass(store, project_id)?;
    if stored.is_some() {
        let tail = audit.read_tail(LAST_PASS_SCAN_LIMIT, &mut |_| {})?;
        let mut latest = stored;
        // Indexed passes carry the gate. Their audit append can be much later.
        for record in tail.iter().rev() {
            if record.action != "maintenance.pass"
                || matches!(&record.data, JsonValue::Object(fields) if fields.get("ok") == Some(&JsonValue::Bool(false)))
            {
                continue;
            }
            if !matches!(&record.scope, JsonValue::String(scope) if scope == project_id) {
                continue;
            }
            if matches!(&record.data, JsonValue::Object(d) if d.contains_key("gate")) {
                break;
            }
            latest = Some(match latest {
                Some(seen) => seen.max(record.ts),
                None => record.ts,
            });
            break;
        }
        return Ok(latest.map_or(LastPass::NoneInCompleteHistory, LastPass::Found));
    }
    let probe_limit = LAST_PASS_SCAN_MAX.saturating_add(1);
    let tail = audit.read_tail(probe_limit, &mut |_| {})?;
    let truncated = tail.len() == probe_limit;
    let window = if truncated {
        &tail[tail.len() - LAST_PASS_SCAN_MAX..]
    } else {
        &tail[..]
    };
    let mut latest: Option<std::time::SystemTime> = None;
    for record in window {
        if record.action != "maintenance.pass"
            || matches!(&record.data, JsonValue::Object(fields) if fields.get("ok") == Some(&JsonValue::Bool(false)))
        {
            continue;
        }
        if !matches!(&record.scope, JsonValue::String(scope) if scope == project_id) {
            continue;
        }
        latest = Some(match latest {
            Some(seen) => seen.max(record.ts),
            None => record.ts,
        });
    }
    if let Some(time) = latest {
        return Ok(LastPass::Found(time));
    }
    if truncated {
        return Ok(LastPass::Unknown);
    }
    Ok(LastPass::NoneInCompleteHistory)
}

fn stored_time(record: &wefton_state_ports::store::StoredRecord) -> Option<std::time::SystemTime> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let number = |field: &str| match record.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    };
    let secs = number(LAST_PASS_SECS_FIELD)?;
    let nanos = number(LAST_PASS_NANOS_FIELD)?;
    let nanos = u32::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
}

fn read_stored_last_pass(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
    match store.get(LAST_PASS_COLLECTION, project_id)? {
        Some(record) => stored_time(&record)
            .map(Some)
            .ok_or_else(|| crate::ops_retention_data::unavailable("maintenance_clock_invalid")),
        None => Ok(None),
    }
}

/// Persist `now` as the project's newest completed pass time, keeping the
/// newest time seen (a concurrent older pass never moves the record back).
/// A stored time past the pass completion is replaced (the clock was set
/// back); an unreadable stored time is repaired and reported as
/// `maintenance_clock_invalid`, so it never wedges future passes.
/// Version conflicts from concurrent recorders are retried; every other
/// store failure is returned.
pub(crate) fn record_completed_pass(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    record_pass_at_completion(store, project_id, now, None)
}

pub(crate) fn record_pass_at_completion(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    now: std::time::SystemTime,
    completed: Option<std::time::SystemTime>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;
    let elapsed = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let fields = || {
        std::collections::BTreeMap::from([
            (
                LAST_PASS_SECS_FIELD.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(elapsed.as_secs())),
            ),
            (
                LAST_PASS_NANOS_FIELD.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(elapsed.subsec_nanos()))),
            ),
        ])
    };
    let mut last_error = None;
    for _ in 0..3 {
        match store.get(LAST_PASS_COLLECTION, project_id)? {
            Some(record) => {
                let seen = stored_time(&record);
                if seen.is_some_and(|seen| seen >= now && completed.is_none_or(|end| seen <= end)) {
                    return Ok(());
                }
                // An unreadable stored time is repaired by the write below
                // so it never wedges future passes, but it is still
                // reported: this call answers `maintenance_clock_invalid`
                // while the next pass already reads a valid time.
                let unreadable = seen.is_none();
                let version = record.version;
                let mut pending = fields();
                match store.update(
                    LAST_PASS_COLLECTION,
                    project_id,
                    Some(version),
                    &mut |draft| {
                        draft.fields.append(&mut pending);
                        Ok(None)
                    },
                ) {
                    Ok(_) => {
                        if unreadable {
                            return Err(crate::ops_retention_data::unavailable(
                                "maintenance_clock_invalid",
                            ));
                        }
                        return Ok(());
                    }
                    Err(error) => {
                        if !matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) {
                            return Err(error);
                        }
                        last_error = Some(error);
                    }
                }
            }
            None => match store.insert(
                LAST_PASS_COLLECTION,
                &InsertRecord {
                    id: project_id.to_string(),
                    fields: fields(),
                },
            ) {
                Ok(_) => return Ok(()),
                Err(error) => {
                    if !matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) {
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            },
        }
    }
    Err(last_error.expect("record_completed_pass retried a conflict"))
}

pub type MaintenancePassRun = Box<
    dyn FnMut() -> Result<
            crate::ops_maintenance::MaintenancePassResult,
            wefton_foundation::core_error::WeftonError,
        > + Send,
>;
type Say = std::sync::Arc<std::sync::Mutex<Box<dyn FnMut(&str) + Send>>>;
type Flight = std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

struct PassTimer {
    projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    project_id: String,
    run: std::sync::Arc<std::sync::Mutex<MaintenancePassRun>>,
    now: Box<dyn Fn() -> std::time::SystemTime + Send>,
    say: Say,
    last_pass: Box<dyn Fn() -> Result<LastPass, wefton_foundation::core_error::WeftonError> + Send>,
    in_flight: Flight,
}

fn say_line(say: &Say, event: &MaintenanceTimerEvent, detail: &str) {
    let name = match event {
        MaintenanceTimerEvent::Skipped => "maintenance.skipped",
        MaintenanceTimerEvent::Done => "maintenance.done",
        MaintenanceTimerEvent::Failed => "maintenance.failed",
        MaintenanceTimerEvent::TickFailed => "maintenance.tick_failed",
    };
    let key = if matches!(event, MaintenanceTimerEvent::Done) {
        "durationMs"
    } else {
        "reason"
    };
    let mut fields = serde_json::Map::new();
    fields.insert("event".into(), name.into());
    fields.insert(key.into(), detail.into());
    let line = serde_json::Value::Object(fields).to_string();
    let mut sink = say.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (*sink)(&line)));
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
        _ => format!("{:?}", error.code),
    }
}

// Match the policy validator for all JSON number representations.
fn whole_hours(value: &wefton_foundation::core_error::JsonValue) -> Option<u64> {
    let wefton_foundation::core_error::JsonValue::Number(number) = value else {
        return None;
    };
    number.as_u64().filter(|hours| *hours <= 720)
}

pub fn interval_hours(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    project_id: &str,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let limits = projects.effective_project_limits(project_id)?;
    let value = match &limits {
        JsonValue::Object(map) => match map.get("maintenance") {
            Some(JsonValue::Object(section)) => section.get("interval_hours").cloned(),
            _ => None,
        },
        _ => None,
    };
    match value {
        None => Ok(DEFAULT_INTERVAL_HOURS),
        Some(value) => whole_hours(&value).ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "policy.limits.maintenance.interval_hours is not a whole number".into(),
            details: [(
                "reason".to_string(),
                JsonValue::String("maintenance_invalid".into()),
            )]
            .into(),
        }),
    }
}

fn set_running(flight: &Flight, value: bool) {
    let (running, ended) = &**flight;
    *running
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    ended.notify_all();
}

fn run_pass(run: &std::sync::Mutex<MaintenancePassRun>, say: &Say, flight: &Flight) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut pass = run.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (*pass)()
    }));
    match outcome {
        Ok(Ok(result)) => {
            for warning in &result.warnings {
                if warning.reason.as_deref() == Some("leader_required") {
                    let mut sink = say.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        (*sink)(&warning.message)
                    }));
                }
            }
            match result.skipped {
                Some(skip) => say_line(say, &MaintenanceTimerEvent::Skipped, &format!("{skip:?}")),
                None => say_line(
                    say,
                    &MaintenanceTimerEvent::Done,
                    &result.duration_ms.to_string(),
                ),
            }
        }
        Ok(Err(error)) => say_line(say, &MaintenanceTimerEvent::Failed, &reason_of(&error)),
        Err(_) => say_line(say, &MaintenanceTimerEvent::Failed, "pass_panicked"),
    }
    set_running(flight, false);
}

// The audit clock may be slightly ahead of a concurrent caller's sample.
pub(crate) fn clock_jumped(skew: std::time::SystemTimeError) -> bool {
    skew.duration().as_millis() > u128::from(HOST_RETENTION_CLAIM_SKEW_MS)
}

impl MaintenanceTimer for PassTimer {
    fn tick(&mut self) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        let hours = match interval_hours(self.projects.as_ref(), &self.project_id) {
            Ok(hours) => hours,
            Err(error) => {
                say_line(
                    &self.say,
                    &MaintenanceTimerEvent::TickFailed,
                    &reason_of(&error),
                );
                return Ok(false);
            }
        };
        if hours == 0 {
            return Ok(false);
        }
        let now = (self.now)();
        let last = match (self.last_pass)() {
            Ok(last) => last,
            Err(error) => {
                say_line(
                    &self.say,
                    &MaintenanceTimerEvent::TickFailed,
                    &reason_of(&error),
                );
                return Ok(false);
            }
        };
        let interval = std::time::Duration::from_secs(hours.saturating_mul(3_600));
        // An unknown (truncated) history is never due: fail closed. A complete
        // history with no pass is due; a found pass is due only when its
        // interval expired.
        let due = match last {
            LastPass::Unknown => false,
            LastPass::NoneInCompleteHistory => true,
            // A backward wall-clock jump reads as due: otherwise maintenance
            // wedges until wall time catches up with the recorded pass.
            LastPass::Found(passed) => match now.duration_since(passed) {
                Ok(elapsed) => elapsed >= interval,
                Err(skew) => clock_jumped(skew),
            },
        };
        if !due {
            return Ok(false);
        }
        {
            let mut running = self
                .in_flight
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *running {
                drop(running);
                say_line(&self.say, &MaintenanceTimerEvent::Skipped, "pass_in_flight");
                return Ok(false);
            }
            *running = true;
        }
        let (run, say, flight) = (self.run.clone(), self.say.clone(), self.in_flight.clone());
        let spawned = std::thread::Builder::new()
            .name("wefton-maintenance".into())
            .spawn(move || run_pass(&run, &say, &flight));
        if let Err(error) = spawned {
            set_running(&self.in_flight, false);
            say_line(
                &self.say,
                &MaintenanceTimerEvent::Failed,
                &error.to_string(),
            );
            return Ok(false);
        }
        Ok(true)
    }

    fn settle(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let (running, ended) = &*self.in_flight;
        let guard = running
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = ended
            .wait_timeout_while(guard, timeout, |running| *running)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(())
    }
}

pub fn create_maintenance_timer(
    projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    project_id: &str,
    run: MaintenancePassRun,
    now: Box<dyn Fn() -> std::time::SystemTime + Send>,
    say: Box<dyn FnMut(&str) + Send>,
    last_pass: Box<dyn Fn() -> Result<LastPass, wefton_foundation::core_error::WeftonError> + Send>,
) -> Box<dyn crate::ops_schedule::MaintenanceTimer + Send> {
    Box::new(PassTimer {
        projects,
        project_id: project_id.to_string(),
        run: std::sync::Arc::new(std::sync::Mutex::new(run)),
        now,
        say: std::sync::Arc::new(std::sync::Mutex::new(say)),
        last_pass,
        in_flight: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
    })
}

#[path = "ops_host_schedule.rs"]
mod host;
pub use host::*;
#[cfg(test)]
#[path = "ops_schedule_tests.rs"]
mod last_pass_tests;
