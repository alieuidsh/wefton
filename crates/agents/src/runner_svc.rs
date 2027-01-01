mod board;
#[cfg(feature = "stall-zero-c")]
mod board_impl;
mod clock_jump;
mod control;
pub mod control_record;
mod daemon;
pub mod idle_exit;
mod interrupted;
pub use interrupted::{recover_routed_messages, settle_stopped_turn};
mod ended_turns;
pub(super) mod loopguard;
pub mod maintenance_due;
mod process_record;
mod reminders;
mod round;
pub mod stall;
mod stop_turns;
pub mod timers;
mod tree_activity;
pub mod wake;
#[cfg(feature = "stall-zero-b")]
mod watchdog;
use control::run_one_round;
pub use process_record::{
    RecordedRunner, authorize_runner_read, authorize_runner_run, reap_orphan_turns,
    reconcile_runner_record, record_runner_process, recorded_running_pid,
};

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

const DEFAULT_INTERVAL_MS: u64 = 10_000;
const DEFAULT_GRACE_MS: u64 = 10_000;

/// The Windows lock-owned runner record (see `process_record`): one OS
/// lock decides who runs there, and this row only says which process it
/// is. The Linux runner's wish and holder live in `runner-control`.
const COLL_PID: &str = "runner-pid";
const COLL_RUNNING: &str = "runner-running";
/// A turn being started: written before its child exists, settled when
/// the running row is written (or the start dies). The drop reads both
/// collections, so no start escapes it; recovery clears what a dead
/// starter left behind and starts nothing again.
const COLL_STARTING: &str = "runner-starting";
const COLL_QUOTA: &str = "runner-quota";
const COLL_AUDIT: &str = "runner-audit";
const COLL_ESCALATION: &str = "runner-escalation";
const COLL_CHILD: &str = "runner-child";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessIdentity {
    /// The recorded process, proven: the only value a signal may rest on.
    Match,
    /// An earlier record after a corrected clock: alive, never signalled.
    Possible,
    Dead,
    Mismatch,
    Unconfirmed,
    PidOnlyAlive,
}

pub type RunnerMaintenance = dyn Fn(&str) -> Result<(), WeftonError> + Send + Sync;

pub type RunnerHolds = dyn Fn(SystemTime) -> Result<Vec<RunnerHold>, WeftonError> + Send + Sync;

/// Re-checks that the data folder the runner serves is still the same
/// folder: `Ok` when it is, gone when it is gone or another folder stands
/// in its place, any other error when it cannot be reached for the moment.
/// Set at composition from the pinned folder; `None` skips the check.
pub type RunnerDataDirCheck = dyn Fn() -> Result<(), WeftonError> + Send + Sync;

/// The round's run-lease tidy: remove the project store's run-use rows whose
/// install lock is free (no turn runs on that install). Returns how many rows
/// went; never fails, a failed tidy retries next round. Set at composition
/// by the app; `None` skips the tidy.
pub type RunnerLeaseTidy =
    dyn Fn(&dyn wefton_state_ports::store::StatePorts, &str) -> usize + Send + Sync;

/// The reason [`RunnerDataDirCheck`] reports for a gone folder. The string
/// is owned by `wefton_storage::st_must_exist::DATA_DIR_GONE` and matched
/// only by [`classify_store_error`]; the data-dir tests cover the agreement.
const DATA_DIR_GONE_REASON: &str = "data_dir_gone";

/// The reason [`RunnerDataDirCheck`] reports for a folder that cannot be
/// reached for the moment. The string is owned by
/// `wefton_storage::st_must_exist::DATA_DIR_UNREACHABLE` and matched only
/// by [`classify_store_error`].
const DATA_DIR_UNREACHABLE_REASON: &str = "data_dir_unreachable";

/// How one error from the store reads during a round, a sleep or a sweep:
/// the folder is gone, it cannot be reached for the moment, or anything
/// else. See [`classify_store_error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoreError {
    Gone,
    Unreachable,
    WriteRefused,
    Other,
}

/// The one place that reads what a failed look at the data folder means:
/// every round, sleep and sweep path classifies store errors through this
/// function, and nothing else compares the data-folder reason strings
/// (guarded by `only_the_classifier_compares_the_data_dir_reasons` in
/// `tests/it/runner_svc_classifier_guard.rs`).
/// A gone folder ends the runner at once by the ordered way; an
/// unreachable one counts once per round toward the shared unreadable
/// limit; anything else behaves as before.
pub(super) fn classify_store_error(error: &WeftonError) -> StoreError {
    let reason = error.details.get("reason").and_then(json_str);
    if reason == Some(DATA_DIR_GONE_REASON) {
        StoreError::Gone
    } else if reason == Some(DATA_DIR_UNREACHABLE_REASON) {
        StoreError::Unreachable
    } else if wefton_foundation::core_error::is_schema_write_refusal(error) {
        StoreError::WriteRefused
    } else {
        StoreError::Other
    }
}

/// The unreadable-state limit tripped: stop reads and data-folder checks
/// share this one limit and this one reason.
pub const STORE_UNREADABLE_REASON: &str = "runner_state_unreadable";

pub(super) fn unreadable_limit(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == STORE_UNREADABLE_REASON)
}

pub(super) fn check_data_dir(runner: &RunnerService) -> Result<(), WeftonError> {
    match &runner.data_dir_check {
        Some(check) => check(),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerHold {
    pub pool: String,
    /// Quota group within the runtime or account pool.
    pub quota_group: String,
    pub class: String,
    pub next_eligible: Option<SystemTime>,
    /// The one agent it blocks; `None` blocks every agent of the group.
    pub agent: Option<String>,
    /// What to tell a person about this hold.
    pub note: Option<String>,
}

/// Class of a hold that only says a sign-in could not be checked.
pub const SIGN_IN_UNCHECKED: &str = "sign_in_unchecked";

impl RunnerHold {
    /// Whether the hold keeps a turn from starting.
    pub fn blocks(&self) -> bool {
        self.class != SIGN_IN_UNCHECKED
    }

    /// Whether this hold keeps the agent's resolved pool from starting.
    pub fn covers_catalog(
        &self,
        agent: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        catalog: &[wefton_contracts::launch_answer::CatalogRow],
    ) -> bool {
        self.blocks()
            && pool.covers_hold(catalog, &self.pool, &self.quota_group)
            && self.agent.as_deref().is_none_or(|only| only == agent)
    }
}

/// Share the catalog only within one scan of a set of holds. A new
/// admission check (including a retry under the project lock) reads anew.
type HoldCatalog = std::cell::OnceCell<Vec<wefton_contracts::launch_answer::CatalogRow>>;

fn seat_hold<'a>(
    runner: &RunnerService,
    project: &str,
    agent: &wefton_state_ports::store::StoredRecord,
    holds: &'a [RunnerHold],
    catalog: &HoldCatalog,
) -> Result<Option<&'a RunnerHold>, WeftonError> {
    if holds.is_empty() {
        return Ok(None);
    }
    let project_store = runner._state.project_store(project)?;
    let root = runner._state.root_store();
    let pools = wefton_feature_ports::launch_judge::seat_pools(root, project_store, agent)?;
    let catalog = catalog.get_or_init(|| {
        wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(root),
        )
    });
    let find = |pool: &wefton_contracts::model_ids::SeatPool| {
        holds
            .iter()
            .filter(|hold| hold.covers_catalog(&agent.id, pool, catalog))
            .max_by_key(|hold| (hold.next_eligible.is_none(), hold.next_eligible))
    };
    if let Some(held) = find(&pools[0]) {
        return Ok(Some(held));
    }
    let mut first = None;
    for pool in &pools[1..] {
        let Some(held) = find(pool) else {
            return Ok(None);
        };
        let rank = |hold: &RunnerHold| (hold.next_eligible.is_none(), hold.next_eligible);
        if first.is_none_or(|prior| rank(held) < rank(prior)) {
            first = Some(held);
        }
    }
    Ok(first)
}

#[derive(Default)]
pub(super) struct ChildWake {
    state: std::sync::Mutex<ChildWakeState>,
    cond: std::sync::Condvar,
}

#[derive(Default)]
struct ChildWakeState {
    ready: bool,
    watchers: usize,
}

pub(super) struct WakeWatcher(std::sync::Arc<ChildWake>);

impl Drop for WakeWatcher {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.watchers -= 1;
            self.0.cond.notify_all();
        }
    }
}

impl ChildWake {
    pub(super) fn watch(self: &std::sync::Arc<Self>) -> WakeWatcher {
        self.state.lock().unwrap().watchers += 1;
        WakeWatcher(self.clone())
    }

    pub(super) fn wait_for_watchers(&self, timeout: Duration) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let (state, _) = self
            .cond
            .wait_timeout_while(state, timeout, |state| state.watchers != 0)
            .unwrap_or_else(|error| error.into_inner());
        state.watchers
    }

    pub(super) fn notify(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.ready = true;
            self.cond.notify_all();
        }
    }

    pub(super) fn take(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|mut state| std::mem::take(&mut state.ready))
    }

    pub(super) fn wait_timeout(&self, timeout: Duration) -> bool {
        let Ok(state) = self.state.lock() else {
            return false;
        };
        let Ok((mut state, _)) = self
            .cond
            .wait_timeout_while(state, timeout, |state| !state.ready)
        else {
            return false;
        };
        std::mem::take(&mut state.ready)
    }
}

/// A test looks in at a named point of the runner.
#[cfg(feature = "test-runtime")]
type TestStop = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct RunnerService {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _probe: std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    _host: std::sync::Arc<dyn wefton_execution_ports::runner_host::RunnerHostPort>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _timer: Option<std::sync::Arc<std::sync::Mutex<Box<dyn RoundTimer>>>>,
    maintenance: Option<std::sync::Arc<RunnerMaintenance>>,
    maintenance_owns_schedule: bool,
    maintenance_absent: bool,
    holds: Option<std::sync::Arc<RunnerHolds>>,
    data_dir_check: Option<std::sync::Arc<RunnerDataDirCheck>>,
    lease_tidy: Option<std::sync::Arc<RunnerLeaseTidy>>,
    maintenance_failed_at: std::sync::Arc<std::sync::Mutex<Option<SystemTime>>>,
    timers: Option<timers::TimersConfig>,
    wake: Option<wake::WakeConfig>,
    max_message_failures: u64,
    wake_limits: Option<std::sync::Arc<wake::WakeLimits>>,
    stall: Option<stall::StallConfig>,
    idle_exit: Option<idle_exit::IdleExitConfig>,
    control_epoch: Option<u64>,
    typed_liveness: bool,
    #[cfg(feature = "stall-zero-b")]
    replay_git: Option<std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>>,
    consumption_minutes: u64,
    clock_jumps: std::sync::Arc<std::sync::Mutex<clock_jump::ClockJumps>>,
    #[cfg(feature = "stall-zero-c")]
    project_owner: Option<(String, String)>,
    /// Set from the request of the round: a paused runner launches nothing.
    launches_paused: bool,
    /// Optional content-fingerprint callback for wefton's own sign-in store:
    /// `redrive_goeson` keeps a `sign_in_required` request `Held` until the
    /// holder bytes change after `wefton login <vendor>`.
    sign_in_fingerprint: Option<SignInFingerprintFn>,
    #[cfg(feature = "test-runtime")]
    test_turn_started: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Stop points of a start, in order: `starting-written`, `spawned`,
    /// `identity-recorded`, `running-written`, `task-rechecked`. Tests
    /// drop the task at each point; production sets no hook.
    #[cfg(feature = "test-runtime")]
    test_spawn_stops: Option<TestStop>,
    /// Stop points of an uncertain settlement, in order:
    /// `settle-starting-removed`. Tests stop between the two deletions;
    /// production sets no hook.
    #[cfg(feature = "test-runtime")]
    test_settle_stops: Option<TestStop>,
    #[cfg(feature = "test-runtime")]
    test_control_checkpoint: Option<TestStop>,

    /// Set once this runner stops its own children.
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Notified when any watched turn child exits, so the daemon starts its
    /// next round at once instead of waiting out the poll interval.
    child_wake: std::sync::Arc<ChildWake>,
    /// Enabled when running with a real wall clock so `wait_interval` waits on
    /// `child_wake`'s condvar instead of `clock.sleep` while a child runs.
    wake_on_child: bool,
    /// Set while this disk warning or shortage has already triggered cleaning.
    disk_clean_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Every started turn child, paired with whether its watcher has seen it
    /// exit. An exited tree no longer counts as live work for the idle exit,
    /// but it stays listed so stopping the runner still terminates leftover
    /// descendants through the same tree handle.
    wake_trees: std::sync::Arc<
        std::sync::Mutex<
            Vec<(
                wefton_contracts::platform_tree_records::ProcessTreeIdentity,
                bool,
            )>,
        >,
    >,
}

pub trait RoundTimer: Send {
    fn tick(&mut self);
    fn settle(&mut self);
}

pub fn with_round_timer(mut runner: RunnerService, timer: Box<dyn RoundTimer>) -> RunnerService {
    runner._timer = Some(std::sync::Arc::new(std::sync::Mutex::new(timer)));
    runner
}

pub type SignInFingerprintFn = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub fn with_sign_in_fingerprint(
    mut runner: RunnerService,
    fp: SignInFingerprintFn,
) -> RunnerService {
    runner.sign_in_fingerprint = Some(fp);
    runner
}

fn held() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

fn err(code: ErrorCode, message: &str, details: BTreeMap<String, JsonValue>) -> WeftonError {
    wefton_foundation::core_error::wefton_error(code, message, &details, &held())
}

fn conflict(message: &str, reason: &str, extra: BTreeMap<String, JsonValue>) -> WeftonError {
    let mut details = extra;
    details.insert("reason".into(), JsonValue::String(reason.into()));
    err(ErrorCode::Conflict, message, details)
}

fn invalid_input(message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".into(), JsonValue::String(reason.into()));
    err(ErrorCode::InvalidInput, message, details)
}

fn json_u64(v: &JsonValue) -> Option<u64> {
    match v {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn json_str(v: &JsonValue) -> Option<&str> {
    match v {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn json_bool(v: &JsonValue) -> Option<bool> {
    match v {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

fn field(record: &StoredRecord, key: &str) -> Option<JsonValue> {
    record.fields.get(key).cloned()
}

fn field_u64(record: &StoredRecord, key: &str) -> Option<u64> {
    field(record, key).and_then(|v| json_u64(&v))
}

fn field_process_identity_ms(record: &StoredRecord, key: &str) -> Option<u64> {
    match record.fields.get(key)? {
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(*value),
        JsonValue::Number(JsonNumber::Signed(value)) if *value >= 0 => Some(*value as u64),
        JsonValue::Number(JsonNumber::Float(value))
            if value.is_finite() && *value >= 0.0 && *value < 18_446_744_073_709_551_616.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn field_pid(record: &StoredRecord, key: &str) -> Option<u32> {
    field_u64(record, key).and_then(|value| u32::try_from(value).ok())
}

fn field_str(record: &StoredRecord, key: &str) -> Option<String> {
    field(record, key).and_then(|v| json_str(&v).map(str::to_string))
}

fn ms_to_system_time(ms: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_millis(ms))
        .unwrap_or(UNIX_EPOCH)
}

fn store_get(
    runner: &RunnerService,
    collection: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    runner._state.store().get(collection, id)
}

fn store_insert(
    runner: &RunnerService,
    collection: &str,
    id: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    runner._state.store().insert(
        collection,
        &InsertRecord {
            id: id.to_string(),
            fields,
        },
    )?;
    Ok(())
}

/// How long ago the wall-clock time `then` was, without the jumps of the clock
/// this runner has seen. Plain subtraction where no awake time can be read.
fn age_ms(runner: &RunnerService, then: u64, now: u64) -> u64 {
    let beat = runner._clock.awake_beat();
    match (beat, runner.clock_jumps.lock()) {
        (Some((_, awake)), Ok(mut jumps)) => jumps.age(then, now, awake),
        _ => now.saturating_sub(then),
    }
}

fn now_ms(runner: &RunnerService, _project_id: &str) -> Result<u64, WeftonError> {
    let duration = runner
        ._clock
        .now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| {
            err(
                ErrorCode::InvalidInput,
                "clock time precedes the epoch",
                BTreeMap::new(),
            )
        })?;
    u64::try_from(duration.as_millis()).map_err(|_| {
        err(
            ErrorCode::InvalidInput,
            "clock time is out of range",
            BTreeMap::new(),
        )
    })
}

pub(super) fn iso_from_time(time: SystemTime) -> Option<String> {
    let ms = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok()?,
        Err(e) => i64::try_from(e.duration().as_millis())
            .ok()?
            .checked_neg()?,
    };
    if !(-62_167_219_200_000..=253_402_300_799_999).contains(&ms) {
        return None;
    }
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);

    let format_date = || -> Option<String> {
        let z = days.checked_add(719_468)?;
        let era = z.div_euclid(146_097);
        let doe = z.checked_sub(era.checked_mul(146_097)?)?;
        let yoe = doe
            .checked_sub(doe / 1460)?
            .checked_add(doe / 36524)?
            .checked_sub(doe / 146096)?
            / 365;
        let mut year = yoe.checked_add(era.checked_mul(400)?)?;
        let doy = doe.checked_sub(
            365_i64
                .checked_mul(yoe)?
                .checked_add(yoe / 4)?
                .checked_sub(yoe / 100)?,
        )?;
        let mp = 5_i64.checked_mul(doy)?.checked_add(2)? / 153;
        let day = doy
            .checked_sub(153_i64.checked_mul(mp)?.checked_add(2)? / 5)?
            .checked_add(1)?;
        let month = mp.checked_add(if mp < 10 { 3 } else { -9 })?;
        year = year.checked_add(i64::from(month <= 2))?;
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            rem / 3_600_000,
            rem / 60_000 % 60,
            rem / 1000 % 60,
            rem % 1000
        ))
    };
    format_date()
}

pub(super) fn time_from_iso(value: &str) -> Option<SystemTime> {
    let b = value.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        b.get(range)?.iter().try_fold(0_i64, |v, c| {
            if c.is_ascii_digit() {
                v.checked_mul(10)?.checked_add(i64::from(c - b'0'))
            } else {
                None
            }
        })
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    let millis = number(20..23)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let y = year.checked_sub(i64::from(month <= 2))?;
    let era = y.div_euclid(400);
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let mp = month.checked_add(if month > 2 { -3 } else { 9 })?;
    let doy = 153_i64.checked_mul(mp)?.checked_add(2)? / 5;
    let doy = doy.checked_add(day)?.checked_sub(1)?;
    let days = era
        .checked_mul(146_097)?
        .checked_add(yoe.checked_mul(365)?)?
        .checked_add(yoe / 4)?
        .checked_sub(yoe / 100)?
        .checked_add(doy)?
        .checked_sub(719_468)?;
    let ms = days
        .checked_mul(24)?
        .checked_add(hour)?
        .checked_mul(60)?
        .checked_add(minute)?
        .checked_mul(60_000)?
        .checked_add(second.checked_mul(1000)?)?
        .checked_add(millis)?;
    let time = if ms >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_millis(ms as u64))?
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_millis(ms.unsigned_abs()))?
    };
    if iso_from_time(time).as_deref() == Some(value) {
        Some(time)
    } else {
        None
    }
}

pub fn runner_service(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _probe: std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    _host: std::sync::Arc<dyn wefton_execution_ports::runner_host::RunnerHostPort>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> crate::runner_svc::RunnerService {
    RunnerService {
        _state,
        _backend,
        _sessions,
        _clock,
        _probe,
        _host,
        _process,
        _timer: None,
        maintenance: None,
        maintenance_absent: false,
        holds: None,
        data_dir_check: None,
        maintenance_owns_schedule: false,
        lease_tidy: None,
        maintenance_failed_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        timers: None,
        wake: None,
        max_message_failures: wake::DEFAULT_MAX_MESSAGE_FAILURES,
        wake_limits: None,
        stall: None,
        idle_exit: None,
        control_epoch: None,
        typed_liveness: false,
        #[cfg(feature = "stall-zero-b")]
        replay_git: None,
        consumption_minutes: 15,
        clock_jumps: std::sync::Arc::default(),
        #[cfg(feature = "stall-zero-c")]
        project_owner: None,
        launches_paused: false,
        sign_in_fingerprint: None,
        stopping: Default::default(),
        child_wake: Default::default(),
        wake_on_child: false,
        disk_clean_started: Default::default(),
        wake_trees: Default::default(),
        #[cfg(feature = "test-runtime")]
        test_turn_started: None,
        #[cfg(feature = "test-runtime")]
        test_spawn_stops: None,
        #[cfg(feature = "test-runtime")]
        test_settle_stops: None,
        #[cfg(feature = "test-runtime")]
        test_control_checkpoint: None,
    }
}

impl RunnerService {
    #[cfg(feature = "test-runtime")]
    pub fn with_test_control_checkpoint(
        mut self,
        hook: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        self.test_control_checkpoint = Some(std::sync::Arc::new(hook));
        self
    }

    #[cfg(feature = "test-runtime")]
    pub fn with_test_turn_started(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.test_turn_started = Some(std::sync::Arc::new(hook));
        self
    }

    #[cfg(feature = "test-runtime")]
    pub fn with_test_spawn_stops(mut self, hook: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.test_spawn_stops = Some(std::sync::Arc::new(hook));
        self
    }

    #[cfg(feature = "test-runtime")]
    pub fn with_test_settle_stops(mut self, hook: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.test_settle_stops = Some(std::sync::Arc::new(hook));
        self
    }

    /// Wake the daemon loop immediately via condvar when a watched child exits.
    pub fn with_wake_on_child(mut self, enabled: bool) -> Self {
        self.wake_on_child = enabled;
        self
    }

    // Enable fenced dispatch recovery for a host with a transactional project store.
    pub fn with_dispatch_liveness(mut self) -> Self {
        self.typed_liveness = cfg!(feature = "stall-zero-b");
        self
    }

    #[cfg(feature = "stall-zero-b")]
    pub fn with_replay_git(
        mut self,
        git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ) -> Self {
        self.replay_git = Some(git);
        self
    }

    #[cfg(feature = "stall-zero-c")]
    pub fn with_project_owner(mut self, project: &str, owner: Option<String>) -> Self {
        self.project_owner = owner.map(|owner| (project.into(), owner));
        self
    }

    /// The epoch the starter read, handed to a spawned child. A child
    /// with an epoch may become holder only for that exact epoch.
    pub fn with_control_epoch(mut self, epoch: Option<u64>) -> Self {
        self.control_epoch = epoch;
        self
    }
    pub fn with_idle_exit(mut self, config: idle_exit::IdleExitConfig) -> Self {
        self.idle_exit = Some(config);
        self
    }

    pub fn with_holds(mut self, holds: std::sync::Arc<RunnerHolds>) -> Self {
        self.holds = Some(holds);
        self
    }
    pub fn with_data_dir_check(mut self, check: std::sync::Arc<RunnerDataDirCheck>) -> Self {
        self.data_dir_check = Some(check);
        self
    }
    pub fn with_lease_tidy(mut self, tidy: std::sync::Arc<RunnerLeaseTidy>) -> Self {
        self.lease_tidy = Some(tidy);
        self
    }
    pub fn with_maintenance(mut self, maintenance: std::sync::Arc<RunnerMaintenance>) -> Self {
        self.maintenance = Some(maintenance);
        self.maintenance_owns_schedule = false;
        self
    }

    /// Installed maintenance owns each step's due time and retry state.
    pub fn with_scheduled_maintenance(
        mut self,
        maintenance: std::sync::Arc<RunnerMaintenance>,
    ) -> Self {
        self.maintenance = Some(maintenance);
        self.maintenance_owns_schedule = true;
        self
    }
    /// For a host build that has no scheduled maintenance pass: rounds skip
    /// the maintenance step instead of refusing, and record no maintenance
    /// time. A host that has one uses `with_maintenance`.
    pub fn without_maintenance(mut self) -> Self {
        self.maintenance = None;
        self.maintenance_absent = true;
        self
    }
    pub fn with_consumption_minutes(mut self, minutes: u64) -> Self {
        self.consumption_minutes = minutes.clamp(1, 15);
        self
    }

    pub fn with_stall(mut self, stall: stall::StallConfig) -> Self {
        self.stall = Some(stall);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerRequest {
    pub project_id: String,
    pub actor: String,
    pub once: bool,
    pub interval: Option<std::time::Duration>,
    pub grace: Option<std::time::Duration>,
    pub paused: bool,
    pub restart: Option<bool>,
}

pub fn runner_interval_default_seconds() -> u64 {
    10
}

pub fn stop_grace_default_seconds() -> u64 {
    DEFAULT_GRACE_MS / 1000
}

pub fn run_runner_once(
    runner: &crate::runner_svc::RunnerService,
    request: &crate::runner_svc::RunnerRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !request.once {
        return Err(invalid_input("runner run requires --once", "once_required"));
    }
    if request.restart == Some(true) {
        return Err(invalid_input(
            "runner run rejects --restart with --once",
            "restart_with_once",
        ));
    }
    daemon::run_single_round_registered(runner, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonRecord {
    pub pid: u32,
    pub process_started_at: Option<std::time::SystemTime>,
    pub project_id: String,
    pub actor: String,
    pub started_at: std::time::SystemTime,
    pub interval_ms: u64,
    pub status: String,
}

pub fn run_daemon(
    runner: &crate::runner_svc::RunnerService,
    request: &crate::runner_svc::RunnerRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    daemon::run_daemon_impl(runner, request)
}

pub fn start_runner(
    runner: &crate::runner_svc::RunnerService,
    request: &crate::runner_svc::RunnerRequest,
) -> Result<crate::runner_svc::DaemonRecord, wefton_foundation::core_error::WeftonError> {
    daemon::start_runner_impl(runner, request)
}

fn note_stopped(runner: &RunnerService, project_id: &str) -> Result<(), WeftonError> {
    let Some((by, epoch)) = control_record::stopped_by(runner, project_id)? else {
        return Ok(());
    };
    let at_ms = now_ms(runner, project_id)?;
    daemon::queue_leader_notice(
        runner,
        project_id,
        "runner.held_stopped",
        "system:runner",
        "runner_stopped",
        BTreeMap::new(),
        wefton_state_ports::leader_inbox::Notice {
            id: format!("runner-stopped:{epoch}"),
            kind: "runner_stopped".to_string(),
            agent: "system:runner".to_string(),
            text: format!(
                "work is waiting, but {by} stopped the runner; it stays stopped until it is started: {start} / 有工作在等待，但 {by} 已停止執行器；啟動前維持停止：{start}",
                start =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "start",])
                        .flag("project", project_id),
            ),
            at_ms,
        },
    )
}

/// Records who caused the project's runner to be started.
pub fn record_start_cause(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    daemon::record_audit(
        runner,
        actor,
        "runner.start_caused",
        project_id,
        BTreeMap::new(),
    )
}

/// Outcome of ensuring a resident runner after a command queued work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsureRunner {
    /// A fresh runner was started through the normal start path.
    Started,
    /// A live runner already owns the project; nothing was started.
    AlreadyRunning,
    /// The start intent is off; nothing was started and nothing is owed.
    Suppressed,
}

fn start_lost() -> WeftonError {
    conflict(
        "runner did not become the project's holder / 執行器未取得專案控制權",
        "runner_start_lost",
        BTreeMap::new(),
    )
}

/// True when the start launched but no holder ever stood (every attempt
/// spawned, nothing claimed): a launch happened, so launch observers
/// count it even though nothing was started.
pub fn is_start_lost(error: &WeftonError) -> bool {
    error.details.get("reason").is_some_and(
        |reason| matches!(reason, JsonValue::String(text) if text == "runner_start_lost"),
    )
}

fn stopped_after_start_timeout(
    runner: &RunnerService,
    project: &str,
    error: WeftonError,
) -> WeftonError {
    if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runner_unit_start_timeout")
        && let Err(current) = control_record::launch_epoch(runner, project)
        && matches!(current.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runner_stopped")
    {
        return current;
    }
    error
}

/// Authorize and validate the command before changing the wanted state.
/// The whole start is one step under the data folder's start lock; a
/// second starter waits for it and then sees the holder.
pub fn start_runner_by_person(
    runner: &RunnerService,
    request: &RunnerRequest,
) -> Result<DaemonRecord, WeftonError> {
    let project = &request.project_id;
    control::authorize_runner(runner, project, &request.actor, true)?;
    let _start = runner._host.acquire_runner_start()?;
    for attempt in 0..3 {
        let launch = daemon::prepare_launch(runner, project)?;
        // The person's wish is written once. A later attempt only reads it:
        // a stop that arrived meanwhile stays a stop.
        let epoch = if attempt == 0 {
            control_record::request_run(runner, project)?
        } else {
            control_record::launch_epoch(runner, project)?
        };
        if control_record::launch_epoch(runner, project)? != epoch {
            continue;
        }
        daemon::clear_unit_crashes_impl(runner, project);
        match daemon::spawn_runner_child(runner, request, launch, epoch)
            .map_err(|error| stopped_after_start_timeout(runner, project, error))?
        {
            daemon::SpawnOutcome::UnitAlreadyRunning { pid } => {
                // No live holder was read, yet the unit runs: whatever
                // holds it meanwhile is the answer; nobody holding means
                // a stale report, so try again.
                if let Some(live) = daemon::wait_live_holder(runner, project, pid)? {
                    return Err(control_record::already_running(live));
                }
            }
            daemon::SpawnOutcome::Started { record, via_unit } => {
                if !via_unit {
                    for _ in 0..100 {
                        if control_record::started(runner, project, record.pid)? {
                            return Ok(record);
                        }
                        if !daemon::pid_alive(runner, record.pid)? {
                            break;
                        }
                        runner._clock.sleep(50);
                    }
                    return Err(start_lost());
                }
                // "Started" is said only when the daemon that lives holds
                // the project; a refused child is started again, fresh.
                match daemon::wait_live_holder(runner, project, record.pid)? {
                    Some(pid) if pid == record.pid => return Ok(record),
                    Some(pid) => return Err(control_record::already_running(pid)),
                    None => {}
                }
            }
        }
    }
    Err(start_lost())
}

/// Record a systemd unit exit from `ExecStopPost=`. Clean exits and
/// intentional stops send no notice.
pub fn record_unit_stopped(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    service_result: &str,
    exit_status: &str,
    burst: u32,
    window_secs: u64,
) -> Result<(), WeftonError> {
    daemon::record_unit_stopped_impl(
        runner,
        project_id,
        actor,
        service_result,
        exit_status,
        burst,
        window_secs,
    )
}

/// Clear tracked systemd unit crash state for a fresh start episode.
pub fn clear_unit_crashes(runner: &RunnerService, project_id: &str) {
    daemon::clear_unit_crashes_impl(runner, project_id);
}

pub fn ensure_runner_started(
    runner: &RunnerService,
    request: &RunnerRequest,
) -> Result<EnsureRunner, WeftonError> {
    ensure_runner_started_with_default(runner, request, || Ok(true))
}

/// An automatic start only reads the wanted state and passes the epoch to
/// the child. The project default applies until the first record exists.
/// The whole start is one step under the data folder's start lock: a
/// second starter waits for it, then says "already running" instead of
/// stopping a unit another start has just made.
pub fn ensure_runner_started_with_default(
    runner: &RunnerService,
    request: &RunnerRequest,
    default_enabled: impl FnOnce() -> Result<bool, WeftonError>,
) -> Result<EnsureRunner, WeftonError> {
    let project = &request.project_id;
    let _start = runner._host.acquire_runner_start()?;
    // The default is asked at most once across retries, and only when the
    // record does not exist yet (as before: `launch` asks lazily).
    let mut default_enabled = Some(default_enabled);
    let mut cached: Option<bool> = None;
    for _ in 0..3 {
        let decide = || -> Result<bool, WeftonError> {
            if let Some(value) = cached {
                return Ok(value);
            }
            let decide = default_enabled
                .take()
                .expect("the start default is decided once per start");
            let value = decide()?;
            cached = Some(value);
            Ok(value)
        };
        match control_record::launch(runner, project, decide)? {
            control_record::Launch::Stopped => {
                let _ = note_stopped(runner, project);
                return Ok(EnsureRunner::Suppressed);
            }
            control_record::Launch::Running(_) => return Ok(EnsureRunner::AlreadyRunning),
            control_record::Launch::Epoch(epoch) => {
                let launch = daemon::prepare_launch(runner, project)?;
                let spawned = match daemon::spawn_runner_child(runner, request, launch, epoch)
                    .map_err(|error| stopped_after_start_timeout(runner, project, error))
                {
                    Ok(spawned) => spawned,
                    Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runner_stopped") =>
                    {
                        let _ = note_stopped(runner, project);
                        return Ok(EnsureRunner::Suppressed);
                    }
                    Err(error) => return Err(error),
                };
                match spawned {
                    daemon::SpawnOutcome::UnitAlreadyRunning { pid } => {
                        #[cfg(feature = "test-runtime")]
                        if let Some(hook) = &runner.test_control_checkpoint {
                            hook("retirement_wait");
                        }
                        // The unit runs though no holder was read: a runner
                        // that is starting, or one that is ending after an
                        // idle exit. Only a holder counts; else wait for the
                        // end and start again.
                        if daemon::wait_live_holder(runner, project, pid)?.is_some() {
                            return Ok(EnsureRunner::AlreadyRunning);
                        }
                    }
                    daemon::SpawnOutcome::Started { record, via_unit } => {
                        if !via_unit {
                            // Without a unit nothing else serializes the
                            // start: "started" is said only when our own
                            // child holds the project, so two callers can
                            // never both say it. Else go round: the fresh
                            // look then sees a holder (already running),
                            // a stop (suppressed), or a free epoch.
                            for _ in 0..100 {
                                if control_record::started(runner, project, record.pid)? {
                                    return Ok(EnsureRunner::Started);
                                }
                                if !daemon::pid_alive(runner, record.pid)? {
                                    break;
                                }
                                runner._clock.sleep(50);
                            }
                        } else {
                            // "Started" is said only when the daemon that lives
                            // holds the project; a refused child is started
                            // again with the fresh epoch.
                            match daemon::wait_live_holder(runner, project, record.pid)? {
                                Some(pid) if pid == record.pid => {
                                    return Ok(EnsureRunner::Started);
                                }
                                Some(_) => return Ok(EnsureRunner::AlreadyRunning),
                                None => {}
                            }
                        }
                    }
                }
            }
        }
    }
    Err(start_lost())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonStopReceipt {
    pub stopped: bool,
    pub reason: Option<String>,
    pub method: String,
    pub pid: Option<u32>,
    pub children_not_stopped: Vec<String>,
}

pub fn stop_runner(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    _actor: &str,
    _grace: std::time::Duration,
) -> Result<crate::runner_svc::DaemonStopReceipt, wefton_foundation::core_error::WeftonError> {
    stop_runner_with_policy(
        runner,
        project_id,
        _actor,
        _grace,
        wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed,
    )
}

pub fn stop_runner_with_policy(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    grace: Duration,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
) -> Result<DaemonStopReceipt, WeftonError> {
    control::stop_runner_impl(runner, project_id, actor, grace, policy, false)
}

/// Stop with the runner-control record: a person's stop sets the wish to
/// `stopped` in one transaction before ending the holder it read there;
/// a service stop (`keep_wanted`) halts the holder and leaves the wish
/// as it was, so a restart or upgrade keeps the person's intent.
pub fn stop_runner_intent(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    grace: Duration,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
    keep_wanted: bool,
) -> Result<DaemonStopReceipt, WeftonError> {
    control::stop_runner_impl(runner, project_id, actor, grace, policy, keep_wanted)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningSession {
    pub agent_id: String,
    pub pid: u32,
    pub started_at: std::time::SystemTime,
    pub last_activity_at: std::time::SystemTime,
    pub idle_ms: u64,
    pub stalled: bool,
    /// Silent beyond the stall threshold while the newest sample shows work:
    /// `Some(true)` while a reported foreground tool is running.
    pub work: Option<bool>,
    pub runtime: Option<String>,
    pub container_name: Option<String>,
    pub manual: bool,
    pub shortening_context: bool,
    /// How long ago the turn last showed a sign of life; `None` when its
    /// host has not recorded one.
    pub sign_age_ms: Option<u64>,
    /// How long the newest tool the turn waits for has been running.
    pub tool_age_ms: Option<u64>,
    pub tool_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitingReason {
    RuntimeNotReady,
    SignInRequired,
    RateLimited,
    QuotaExhausted,
    CredentialEnvMissing,
    AgentPaused,
    SpawnFailed,
    BudgetExhausted,
    LimitGlobal,
    LimitRuntime,
    NextRound,
    AgentBusy,
    AgentRetired,
    /// A queued message addresses an agent absent from the project.
    AgentMissing,
    MessageFailed,
    /// Passed over by the start scan; the row says why and what ends it.
    Held,
    LeaderIdentityOnly,
    LowMemory,
    LowDisk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingAgent {
    pub until: Option<std::time::SystemTime>,
    pub agent_id: String,
    pub runtime: Option<String>,
    pub oldest_seq: u64,
    pub reason: crate::runner_svc::WaitingReason,
    pub error: Option<String>,
    pub refused_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerTaskSummary {
    pub open: u64,
    pub by_state: std::collections::BTreeMap<String, u64>,
    pub oldest_open_task_activity_at: Option<std::time::SystemTime>,
    pub oldest_open_task_idle_minutes: Option<u64>,
    pub stalled: bool,
}

/// One task that stays open while a worker BLOCKER/PARTIAL reply waits on a
/// human. `blocker_line` is the reply's BLOCKER first line, truncated to
/// `BLOCKER_LINE_CAP_CHARS` chars with a trailing `…` mark.
/// Max chars kept from a worker BLOCKER first line; longer lines are cut and
/// marked with a trailing `…`.
pub const BLOCKER_LINE_CAP_CHARS: usize = 120;

/// Leader-inbox notice kind for tasks waiting on a BLOCKER/PARTIAL reply.
pub const WAITING_ON_HUMAN_NOTICE_KIND: &str = "waiting_on_human";

/// Leader-inbox notice kind for a task past its tier's wall clock.
pub const TIER_OVERDUE_NOTICE_KIND: &str = "task_tier_overdue";

/// One running turn past its task's tier wall clock, counted from the
/// turn's own start: named in the status, never ended by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierOverdueTask {
    pub task_id: String,
    pub tier: String,
    pub elapsed_minutes: u64,
    pub limit_minutes: u64,
}

/// Stable reason when the waiting-on-human list cannot be read; the section
/// then fails closed instead of printing an empty list.
pub const WAITING_ON_HUMAN_UNAVAILABLE: &str = "waiting_on_human_unavailable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingOnHuman {
    pub task_id: String,
    pub state: String,
    pub blocked: bool,
    pub blocker_line: String,
    pub report_revision: u64,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitHold {
    pub runtime: String,
    pub until: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaExhaustedState {
    pub runtime: String,
    pub pool: String,
    pub model_scope: Option<String>,
    pub agent_id: String,
    pub agent_name: String,
    pub resets_at: Option<std::time::SystemTime>,
    pub measured_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunnerQuota {
    pub rows: Vec<wefton_contracts::usage_records::QuotaReading>,
    pub exhausted: Vec<crate::runner_svc::QuotaExhaustedState>,
    pub other: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerDaemon {
    pub pid: u32,
    pub status: String,
    pub alive: bool,
    pub started_at: std::time::SystemTime,
    /// Rounds this holder has finished; the status carries it so tests
    /// wait for rounds (an event) instead of seconds.
    pub rounds_done: u64,
    /// The holder's round interval in milliseconds.
    pub interval_ms: u64,
}

/// How the project's runner last ended, when the control record names
/// it: the end kind, the ended-at time, and the idle window for an
/// idle exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerLastEnd {
    pub end: String,
    pub ended_ms: u64,
    pub idle_window_ms: Option<u64>,
}

pub struct RunnerDaemonObservation {
    pub daemon: Option<RunnerDaemon>,
    pub child_owner: Option<u32>,
}

/// A live turn must belong to this very request. Use the runner's kernel
/// observation of the recorded process identity, even for read-only commands
/// that have no RunnerService. A stale run or another turn on the seat is
/// insufficient.
pub fn observe_request_turn(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    request: &str,
    probe: &dyn wefton_execution_ports::process::LocalProbePort,
    host: &dyn wefton_execution_ports::runner_host::RunnerHostPort,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<bool, WeftonError> {
    let Some(turn) = store.get(COLL_RUNNING, &format!("{project}:{agent}"))? else {
        return Ok(false);
    };
    if field_str(&turn, "message_id").as_deref() != Some(request)
        || field_str(&turn, "project_id").as_deref() != Some(project)
        || field_str(&turn, "agent_id").as_deref() != Some(agent)
    {
        return Ok(false);
    }
    let Some(pid) = field_pid(&turn, "pid").filter(|pid| *pid > 1) else {
        return Ok(false);
    };
    let Some(started) = field_u64(&turn, "process_started_at") else {
        return Ok(false);
    };
    Ok(!matches!(process.process_zombie(pid), Ok(true))
        && daemon::observe_identity(probe, host, pid, Some(started), 0)? == ProcessIdentity::Match)
}

pub fn observe_daemon(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    probe: &dyn wefton_execution_ports::process::LocalProbePort,
    host: &dyn wefton_execution_ports::runner_host::RunnerHostPort,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<RunnerDaemonObservation, WeftonError> {
    control_record::observe_daemon(store, project, probe, host, process)
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunnerStatus {
    pub running: Vec<crate::runner_svc::RunningSession>,
    pub waiting: Vec<crate::runner_svc::WaitingAgent>,
    pub tasks: crate::runner_svc::RunnerTaskSummary,
    pub waiting_on_human: Vec<crate::runner_svc::WaitingOnHuman>,
    pub waiting_on_human_error: Option<String>,
    /// Turns that ended without an answer, one line each.
    pub ended_turns: Vec<String>,
    pub stall_kill_by_runtime: std::collections::BTreeMap<String, u64>,
    pub rate_limit_holds: Vec<crate::runner_svc::RateLimitHold>,
    pub runtime_holds: Vec<RunnerHold>,
    pub quota_holds: Vec<RunnerHold>,
    pub quota: crate::runner_svc::RunnerQuota,
    pub daemon: Option<crate::runner_svc::RunnerDaemon>,
    pub last_end: Option<crate::runner_svc::RunnerLastEnd>,
    pub unit: Option<wefton_execution_ports::runner_host::RunnerUnitStatus>,
    /// Tasks past their tier's wall clock, oldest first.
    pub tier_overdue: Vec<crate::runner_svc::TierOverdueTask>,
}

pub fn runner_status(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    _actor: &str,
) -> Result<crate::runner_svc::RunnerStatus, wefton_foundation::core_error::WeftonError> {
    board::runner_status_impl(runner, project_id, _actor)
}

pub fn runner_board(
    runner: &RunnerService,
    project: &str,
    actor: &str,
) -> Result<
    (
        RunnerStatus,
        Option<wefton_contracts::stall_zero::BoardSnapshotV1>,
    ),
    WeftonError,
> {
    let status = runner_status(runner, project, actor)?;
    #[cfg(feature = "stall-zero-c")]
    if let Some(snapshot) = board_impl::SNAPSHOT {
        let board = snapshot(runner, project, actor, &status)?;
        return Ok((status, Some(board)));
    }
    Ok((status, None))
}

pub fn read_runner_health(
    runner: &RunnerService,
    project: &str,
) -> Result<Option<wefton_contracts::stall_zero::RunnerHealthV1>, WeftonError> {
    use wefton_state_ports::stall_zero::{RUNNER_HEALTH, read};
    read(
        runner._state.project_store(project)?,
        RUNNER_HEALTH,
        project,
    )
}

#[cfg(feature = "stall-zero-b")]
pub fn run_watchdog(runner: &RunnerService, request: &RunnerRequest) -> Result<(), WeftonError> {
    let watchdog = watchdog::WATCHDOG.ok_or_else(wefton_feature_ports::stall_zero::unavailable)?;
    watchdog(runner, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LivenessReason {
    NoLiveSessionRecord,
    SessionLost,
    SessionEnded,
    DeadPid,
    ProcessIdentityMismatch,
    TurnPredatesSession,
    SessionNotRunning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnLiveness {
    pub alive: bool,
    pub definitive: bool,
    pub reason: Option<crate::runner_svc::LivenessReason>,
}

pub fn session_turn_liveness(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    agent: &crate::agent_registry::AgentRecord,
    turn: &crate::agent_registry::CurrentTurn,
) -> Result<crate::runner_svc::TurnLiveness, wefton_foundation::core_error::WeftonError> {
    control::session_turn_liveness_impl(runner, project_id, agent, turn)
}
