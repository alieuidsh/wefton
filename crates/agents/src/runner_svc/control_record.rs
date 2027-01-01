//! The one runner record for a project: what a person last asked for,
//! a counter that grows with every change of that wish and every new
//! holder, and the holder itself. Every change is one store update with
//! a compare-and-set on the epoch, so two actors can never both win.

use super::*;
use wefton_state_ports::store::RecordReader;

const COLL_CONTROL: &str = "runner-control";

/// Environment key that hands the epoch a starter read to the child it
/// spawns. The child may become holder only for that exact epoch.
pub const CONTROL_EPOCH_ENV: &str = "WEFTON_RUNNER_CONTROL_EPOCH";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wanted {
    Run,
    Stopped,
}

/// How a holder ended, written by whoever ends it in order. `None` means
/// it did not end by itself (crash, killed, computer restarted): a new
/// runner that finds that with open work tells the leader once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderEnd {
    /// Ended by a person's stop.
    PersonStopped,
    /// Ended by itself in order (idle exit, one-shot round, service halt).
    Orderly,
}

impl HolderEnd {
    fn as_str(self) -> &'static str {
        match self {
            HolderEnd::PersonStopped => "person",
            HolderEnd::Orderly => "orderly",
        }
    }

    fn parse(value: Option<&str>) -> Option<HolderEnd> {
        match value {
            Some("person") => Some(HolderEnd::PersonStopped),
            Some("orderly") => Some(HolderEnd::Orderly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Holder {
    pub pid: u32,
    pub started_ms: Option<u64>,
    pub actor: String,
    pub started_at: String,
    pub interval_ms: u64,
    /// Rounds this holder has finished. The daemon publishes it after
    /// every round, so its status carries the count and tests wait for
    /// rounds (an event) instead of seconds.
    pub rounds_done: u64,
    /// When this holder last showed it was alive (every round). A new
    /// runner reads it as the previous holder's stopped-at time.
    pub last_alive_ms: Option<u64>,
    /// How this holder ended; `None` while it runs or when it never said.
    pub end: Option<HolderEnd>,
    /// The idle window this holder exited for, set only by an idle exit.
    /// `status` tells from it how long the runner stayed.
    pub idle_end_window_ms: Option<u64>,
}

/// The holder a transition replaced: the next runner decides from it
/// whether the gap before it needs one notice to the leader.
#[derive(Debug, Clone, PartialEq)]
struct PrevHolder {
    pid: u32,
    started_ms: Option<u64>,
    alive_ms: Option<u64>,
    end: Option<HolderEnd>,
}

impl PrevHolder {
    fn snapshot(holder: &Holder) -> PrevHolder {
        PrevHolder {
            pid: holder.pid,
            started_ms: holder.started_ms,
            alive_ms: holder.last_alive_ms,
            end: holder.end,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RunnerControl {
    pub wanted: Wanted,
    pub epoch: u64,
    pub holder: Option<Holder>,
    pub halt_epoch: Option<u64>,
    retiring: bool,
    stopped_by: Option<String>,
    prev: Option<PrevHolder>,
    pub version: Option<u64>,
}

impl Default for RunnerControl {
    fn default() -> Self {
        Self {
            wanted: Wanted::Run,
            epoch: 0,
            holder: None,
            halt_epoch: None,
            retiring: false,
            stopped_by: None,
            prev: None,
            version: None,
        }
    }
}

/// Remember the replaced holder for the next runner's gap decision. One
/// snapshot per transition: whoever clears or replaces a holder calls this
/// with what was there. A one-shot round stays transparent (no call).
fn snapshot_prev(next: &mut RunnerControl, old: &Option<Holder>) {
    if let Some(holder) = old {
        next.prev = Some(PrevHolder::snapshot(holder));
    }
}

fn parse_control(record: &StoredRecord) -> RunnerControl {
    let wanted = match field_str(record, "wanted").as_deref() {
        Some("stopped") => Wanted::Stopped,
        _ => Wanted::Run,
    };
    let retiring = field_pid(record, "retiring_pid");
    let holder = field_pid(record, "holder_pid")
        .or(retiring)
        .map(|pid| Holder {
            pid,
            started_ms: field_process_identity_ms(record, "holder_started_ms"),
            actor: field_str(record, "holder_actor").unwrap_or_default(),
            started_at: field_str(record, "holder_started_at").unwrap_or_default(),
            interval_ms: field_u64(record, "holder_interval_ms").unwrap_or(0),
            rounds_done: field_u64(record, "holder_rounds_done").unwrap_or(0),
            last_alive_ms: field_u64(record, "holder_last_alive_ms"),
            end: HolderEnd::parse(field_str(record, "holder_end").as_deref()),
            idle_end_window_ms: field_u64(record, "holder_idle_window_ms"),
        });
    let prev = field_pid(record, "prev_pid").map(|pid| PrevHolder {
        pid,
        started_ms: field_process_identity_ms(record, "prev_started_ms"),
        alive_ms: field_u64(record, "prev_alive_ms"),
        end: HolderEnd::parse(field_str(record, "prev_end").as_deref()),
    });
    RunnerControl {
        wanted,
        epoch: field_u64(record, "epoch").unwrap_or(0),
        holder,
        retiring: retiring.is_some(),
        halt_epoch: field_u64(record, "halt_epoch"),
        stopped_by: field_str(record, "stopped_by"),
        prev,
        version: Some(record.version),
    }
}

fn control_fields(control: &RunnerControl) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "wanted".into(),
        JsonValue::String(
            match control.wanted {
                Wanted::Run => "run",
                Wanted::Stopped => "stopped",
            }
            .into(),
        ),
    );
    fields.insert(
        "epoch".into(),
        JsonValue::Number(JsonNumber::Unsigned(control.epoch)),
    );
    match &control.holder {
        Some(holder) => {
            let pid = JsonValue::Number(JsonNumber::Unsigned(holder.pid as u64));
            if control.retiring {
                fields.insert("holder_pid".into(), JsonValue::Null);
                fields.insert("retiring_pid".into(), pid);
            } else {
                fields.insert("holder_pid".into(), pid);
            }
            fields.insert(
                "holder_started_ms".into(),
                holder
                    .started_ms
                    .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "holder_actor".into(),
                JsonValue::String(holder.actor.clone()),
            );
            fields.insert(
                "holder_started_at".into(),
                JsonValue::String(holder.started_at.clone()),
            );
            fields.insert(
                "holder_interval_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(holder.interval_ms)),
            );
            fields.insert(
                "holder_rounds_done".into(),
                JsonValue::Number(JsonNumber::Unsigned(holder.rounds_done)),
            );
            fields.insert(
                "holder_last_alive_ms".into(),
                holder
                    .last_alive_ms
                    .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "holder_end".into(),
                holder
                    .end
                    .map(|end| JsonValue::String(end.as_str().into()))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "holder_idle_window_ms".into(),
                holder
                    .idle_end_window_ms
                    .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
                    .unwrap_or(JsonValue::Null),
            );
        }
        None => {
            fields.insert("holder_pid".into(), JsonValue::Null);
            fields.insert("holder_started_ms".into(), JsonValue::Null);
            fields.insert("holder_actor".into(), JsonValue::Null);
            fields.insert("holder_started_at".into(), JsonValue::Null);
            fields.insert("holder_interval_ms".into(), JsonValue::Null);
            fields.insert("holder_rounds_done".into(), JsonValue::Null);
            fields.insert("holder_last_alive_ms".into(), JsonValue::Null);
            fields.insert("holder_end".into(), JsonValue::Null);
            fields.insert("holder_idle_window_ms".into(), JsonValue::Null);
        }
    }
    match &control.prev {
        Some(prev) => {
            fields.insert(
                "prev_pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(prev.pid))),
            );
            fields.insert(
                "prev_started_ms".into(),
                prev.started_ms
                    .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "prev_alive_ms".into(),
                prev.alive_ms
                    .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "prev_end".into(),
                prev.end
                    .map(|end| JsonValue::String(end.as_str().into()))
                    .unwrap_or(JsonValue::Null),
            );
        }
        None => {
            fields.insert("prev_pid".into(), JsonValue::Null);
            fields.insert("prev_started_ms".into(), JsonValue::Null);
            fields.insert("prev_alive_ms".into(), JsonValue::Null);
            fields.insert("prev_end".into(), JsonValue::Null);
        }
    }
    fields.insert(
        "halt_epoch".into(),
        control
            .halt_epoch
            .map(|value| JsonValue::Number(JsonNumber::Unsigned(value)))
            .unwrap_or(JsonValue::Null),
    );
    if let Some(actor) = &control.stopped_by {
        fields.insert("stopped_by".into(), JsonValue::String(actor.clone()));
    }
    fields
}

fn read_control(runner: &RunnerService, project_id: &str) -> Result<RunnerControl, WeftonError> {
    read_store(runner._state.store(), project_id)
}

fn read_store(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<RunnerControl, WeftonError> {
    Ok(store
        .get(COLL_CONTROL, project_id)?
        .as_ref()
        .map(parse_control)
        .unwrap_or_default())
}

pub(super) fn intentionally_stopped(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<bool, WeftonError> {
    Ok(read_store(store, project_id)?.wanted == Wanted::Stopped)
}

pub(super) fn halting(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<bool, WeftonError> {
    Ok(read_store(store, project_id)?.halt_epoch.is_some())
}

pub(super) fn is_stopped_or_halting(
    runner: &RunnerService,
    project_id: &str,
) -> Result<bool, WeftonError> {
    let current = read_control(runner, project_id)?;
    Ok(current.wanted == Wanted::Stopped || current.halt_epoch.is_some())
}

#[cfg(test)]
pub(super) type CasHook = std::sync::Arc<dyn Fn(&str, bool) + Send + Sync>;
#[cfg(test)]
std::thread_local! {
    pub(super) static CAS_HOOK: std::cell::RefCell<Option<CasHook>> = const { std::cell::RefCell::new(None) };
}

fn cas_hook(point: &str, committed: bool) {
    #[cfg(test)]
    {
        let hook = CAS_HOOK.with(|slot| slot.borrow().clone());
        if let Some(hook) = hook {
            hook(point, committed);
        }
    }
    #[cfg(not(test))]
    let _ = (point, committed);
}

type WorkGuard<'a> = dyn Fn(RecordReader<'_>) -> Result<(), WeftonError> + 'a;

/// One compare-and-set attempt: write `next` only when the stored epoch
/// still equals `current.epoch`. Returns false when another actor won.
fn write_control(
    runner: &RunnerService,
    project_id: &str,
    current: &RunnerControl,
    next: &RunnerControl,
    point: &str,
    guard: Option<&WorkGuard<'_>>,
) -> Result<bool, WeftonError> {
    let fields = control_fields(next);
    cas_hook(point, false);
    let result = match current.version {
        None => match runner._state.store().insert(
            COLL_CONTROL,
            &InsertRecord {
                id: project_id.to_string(),
                fields,
            },
        ) {
            Ok(_) => Ok(true),
            Err(error) if error.code == ErrorCode::Conflict => Ok(false),
            Err(error) => Err(error),
        },
        Some(version) => {
            let expected_epoch = current.epoch;
            let store = runner._state.store();
            let replace = |record: &mut StoredRecord| {
                if field_u64(record, "epoch") != Some(expected_epoch) {
                    return Err(changed());
                }
                record.fields = fields.clone();
                Ok(None)
            };
            let result = if let Some(guard) = guard {
                store.update_with_snapshot(
                    COLL_CONTROL,
                    project_id,
                    version,
                    &mut |record, reader| {
                        guard(reader)?;
                        replace(record)
                    },
                )
            } else {
                store.update(COLL_CONTROL, project_id, Some(version), &mut |record| {
                    replace(record)
                })
            };
            match result {
                Ok(_) => Ok(true),
                Err(error)
                    if error.code == ErrorCode::Conflict
                        && error.details.get("reason")
                            != Some(&JsonValue::String("idle_work_waiting".into())) =>
                {
                    Ok(false)
                }
                Err(error) => Err(error),
            }
        }
    };
    if matches!(result, Ok(true)) {
        cas_hook(point, true);
    }
    result
}

fn changed() -> WeftonError {
    conflict(
        "runner control changed",
        "runner_control_epoch",
        BTreeMap::new(),
    )
}

pub(super) fn already_running(pid: u32) -> WeftonError {
    conflict(
        "a runner is already running for this project, so there is nothing to start (wefton runner status shows it) / 這個專案的執行器已在執行，不需要再啟動（wefton runner status 可查看）",
        "runner_already_running",
        BTreeMap::from([(
            "pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
        )]),
    )
}

fn stopped() -> WeftonError {
    conflict(
        "runner is stopped for this project",
        "runner_stopped",
        BTreeMap::new(),
    )
}

fn identity_is_live(runner: &RunnerService, holder: &Holder) -> Result<bool, WeftonError> {
    Ok(!super::daemon::stale_holder(holder_identity(
        runner._process.as_ref(),
        holder,
        || super::daemon::process_identity_status(runner, holder.pid, holder.started_ms),
    )?))
}

fn holder_identity(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    holder: &Holder,
    inspect: impl FnOnce() -> Result<ProcessIdentity, WeftonError>,
) -> Result<ProcessIdentity, WeftonError> {
    if holder.pid == 0 || matches!(process.process_zombie(holder.pid), Ok(true)) {
        return Ok(ProcessIdentity::Dead);
    }
    inspect()
}

fn live_holder<'a>(
    runner: &RunnerService,
    control: &'a RunnerControl,
) -> Result<Option<&'a Holder>, WeftonError> {
    match &control.holder {
        Some(holder) if identity_is_live(runner, holder)? => Ok(Some(holder)),
        _ => Ok(None),
    }
}

/// The caller validates the launch before committing a person's request.
pub(super) fn request_run(runner: &RunnerService, project: &str) -> Result<u64, WeftonError> {
    for _ in 0..100 {
        let current = read_control(runner, project)?;
        let retiring =
            current.retiring && current.wanted == Wanted::Run && current.halt_epoch.is_none();
        if !retiring && let Some(holder) = live_holder(runner, &current)? {
            return Err(already_running(holder.pid));
        }
        let mut next = RunnerControl {
            wanted: Wanted::Run,
            epoch: current.epoch.checked_add(1).ok_or_else(changed)?,
            holder: if retiring {
                current.holder.clone()
            } else {
                None
            },
            retiring,
            prev: current.prev.clone(),
            ..RunnerControl::default()
        };
        if !retiring {
            // A person's start after a crash clears the dead holder; the
            // next runner still decides the gap from this snapshot.
            snapshot_prev(&mut next, &current.holder);
        }
        if write_control(runner, project, &current, &next, "start", None)? {
            #[cfg(feature = "test-runtime")]
            if let Some(hook) = &runner.test_control_checkpoint {
                hook("wish");
            }
            return Ok(next.epoch);
        }
    }
    Err(changed())
}

pub(super) enum Launch {
    Stopped,
    Running(u32),
    Epoch(u64),
}

pub(super) fn launch(
    runner: &RunnerService,
    project: &str,
    default_enabled: impl FnOnce() -> Result<bool, WeftonError>,
) -> Result<Launch, WeftonError> {
    let current = read_control(runner, project)?;
    if current.wanted == Wanted::Stopped || (current.version.is_none() && !default_enabled()?) {
        return Ok(Launch::Stopped);
    }
    Ok(match live_holder(runner, &current)? {
        Some(holder) if !current.retiring || current.halt_epoch.is_some() => {
            Launch::Running(holder.pid)
        }
        _ => Launch::Epoch(current.epoch),
    })
}

pub(super) fn launch_epoch(runner: &RunnerService, project: &str) -> Result<u64, WeftonError> {
    match launch(runner, project, || Ok(true))? {
        Launch::Epoch(epoch) => Ok(epoch),
        Launch::Running(pid) => Err(already_running(pid)),
        Launch::Stopped => Err(stopped()),
    }
}

/// The optional epoch is a fence supplied by a detached starter.
pub(super) fn claim(
    runner: &RunnerService,
    project: &str,
    given: Option<u64>,
    mut holder: Holder,
    validate: impl Fn() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    // A live retiring holder may never finish. Bound the handover wait
    // like the starter's wait for a live holder, without taking ownership.
    const ATTEMPTS: usize = 100;
    let elapsed = runner._clock.elapsed_origin();
    for attempt in 0..ATTEMPTS {
        let current = read_control(runner, project)?;
        if given.is_some_and(|epoch| epoch != current.epoch) {
            return Ok(false);
        }
        if current.wanted == Wanted::Stopped {
            return if given.is_some() {
                Ok(false)
            } else {
                Err(stopped())
            };
        }
        if let Some(other) = live_holder(runner, &current)? {
            if current.retiring && current.halt_epoch.is_none() {
                if attempt + 1 == ATTEMPTS || elapsed() >= Duration::from_secs(5) {
                    return Err(conflict(
                        "The previous runner is still retiring. Check wefton runner status and retry when it exits. / 前一個執行器仍在退出中。請用 wefton runner status 確認並在退出後重試。",
                        "runner_retirement_timeout",
                        BTreeMap::new(),
                    ));
                }
                cas_hook("retirement_wait", false);
                #[cfg(feature = "test-runtime")]
                if let Some(hook) = &runner.test_control_checkpoint {
                    hook("retirement_wait");
                }
                runner._clock.sleep(50);
                continue;
            }
            return if given.is_some() {
                Ok(false)
            } else {
                Err(already_running(other.pid))
            };
        }
        validate()?;
        if holder.last_alive_ms.is_none() {
            holder.last_alive_ms = now_ms(runner, project).ok();
        }
        holder.end = None;
        let mut next = RunnerControl {
            epoch: current.epoch.checked_add(1).ok_or_else(changed)?,
            holder: Some(holder.clone()),
            retiring: false,
            halt_epoch: None,
            ..current.clone()
        };
        snapshot_prev(&mut next, &current.holder);
        if write_control(runner, project, &current, &next, "become_holder", None)? {
            return Ok(true);
        }
        if given.is_some() {
            return Ok(false);
        }
    }
    Err(changed())
}

#[cfg(any(not(windows), test))]
pub(super) fn release_holder(
    runner: &RunnerService,
    project: &str,
    pid: u32,
    started: Option<u64>,
) -> Result<(), WeftonError> {
    release(runner, project, pid, started, false, false, None, None).map(|_| ())
}

/// Retire the holder, saying how it ended (`None` when it did not end in
/// order). Only ordered ends stay silent for the next runner.
pub(super) fn retire_holder(
    runner: &RunnerService,
    project: &str,
    pid: u32,
    started: Option<u64>,
    end: Option<HolderEnd>,
) -> Result<(), WeftonError> {
    release(runner, project, pid, started, true, false, end, None).map(|_| ())
}

pub(super) fn release_if_idle(
    runner: &RunnerService,
    project: &str,
    pid: u32,
    started: Option<u64>,
    window_ms: u64,
) -> Result<bool, WeftonError> {
    release(
        runner,
        project,
        pid,
        started,
        true,
        true,
        Some(HolderEnd::Orderly),
        Some(window_ms),
    )
}

/// SQLite holds the project writer transaction for the mutator. The work
/// probe only reads that project, so all queue commits precede the probe
/// or follow the release. A busy probe rolls back without changing the row.
#[allow(clippy::too_many_arguments)]
fn release(
    runner: &RunnerService,
    project: &str,
    pid: u32,
    started: Option<u64>,
    retire: bool,
    idle: bool,
    end: Option<HolderEnd>,
    idle_window_ms: Option<u64>,
) -> Result<bool, WeftonError> {
    let waiting = JsonValue::String("idle_work_waiting".into());
    for _ in 0..100 {
        let current = read_control(runner, project)?;
        if current.retiring
            || !current
                .holder
                .as_ref()
                .is_some_and(|holder| (holder.pid, holder.started_ms) == (pid, started))
        {
            return Ok(true);
        }
        // A stop keeps its captured identity until it has confirmed exit.
        if current.wanted == Wanted::Stopped || current.halt_epoch.is_some() {
            return Ok(true);
        }
        // Ownership ends here. Keep the exiting process identity until its
        // successor sees it gone, so a concurrent stop can still wait for it.
        let mut next = RunnerControl {
            holder: if retire { current.holder.clone() } else { None },
            retiring: retire,
            ..current.clone()
        };
        if retire {
            // The exiting holder says how it ended and when it was last
            // alive. A crash writes nothing, which is exactly the signal.
            // An idle exit also leaves its window, so `status` can say
            // how long the runner stayed.
            if let Some(holder) = next.holder.as_mut() {
                holder.end = end;
                holder.idle_end_window_ms = idle_window_ms;
                if let Ok(now) = now_ms(runner, project) {
                    holder.last_alive_ms = Some(now);
                }
            }
        }
        // A cleared (one-shot) holder leaves the earlier snapshot alone:
        // the next runner still decides the gap from before the one shot.
        let holds = if idle {
            super::idle_exit::current_holds(runner)?
        } else {
            Vec::new()
        };
        let guard = |reader: RecordReader<'_>| {
            if super::idle_exit::daemon_has_work_in(runner, reader, project, || Ok(holds.clone()))?
            {
                return Err(conflict(
                    "runner has work waiting",
                    "idle_work_waiting",
                    BTreeMap::new(),
                ));
            }
            Ok(())
        };
        let check = idle.then_some(&guard as &WorkGuard<'_>);
        let result = write_control(runner, project, &current, &next, "release_holder", check);
        match result {
            Ok(true) => {
                #[cfg(feature = "test-runtime")]
                if idle && let Some(hook) = &runner.test_control_checkpoint {
                    hook("retiring");
                }
                return Ok(true);
            }
            Ok(false) => {}
            Err(error) if error.details.get("reason") == Some(&waiting) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Err(changed())
}

/// Publish one finished round on the control record, best-effort: the
/// daemon's status carries the count, so tests wait for rounds (an
/// event) instead of seconds. Only the live holder publishes, and a
/// lost compare-and-set (a concurrent stop or claim) just skips one
/// count rather than failing the round. The same write carries the
/// holder's last-alive time, which a successor reads as stopped-at.
pub(super) fn note_round_done(
    runner: &RunnerService,
    project_id: &str,
    pid: u32,
    started: Option<u64>,
) {
    let Ok(current) = read_control(runner, project_id) else {
        return;
    };
    if current.retiring
        || current.wanted != Wanted::Run
        || current.halt_epoch.is_some()
        || !current
            .holder
            .as_ref()
            .is_some_and(|holder| (holder.pid, holder.started_ms) == (pid, started))
    {
        return;
    }
    let mut next = current.clone();
    if let Some(holder) = next.holder.as_mut() {
        holder.rounds_done = holder.rounds_done.saturating_add(1);
        if let Ok(now) = now_ms(runner, project_id) {
            holder.last_alive_ms = Some(now);
        }
    }
    let _ = write_control(runner, project_id, &current, &next, "round_done", None);
}

/// A gap the next runner must announce once: the previous holder ended
/// without saying so in order, and its process is really gone.
pub(super) struct EndedGap {
    pub pid: u32,
    pub started_ms: Option<u64>,
    pub alive_ms: Option<u64>,
}

/// The unannounced gap before the current holder, if the replaced holder
/// neither ended by a person's stop nor in order. Decided from our own
/// record, not from systemd's restart counter, so a computer restart (a
/// new unit, counter zero) announces too.
pub(super) fn unannounced_gap(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Option<EndedGap>, WeftonError> {
    let current = read_control(runner, project_id)?;
    let Some(prev) = current.prev else {
        return Ok(None);
    };
    if prev.end.is_some() {
        return Ok(None);
    }
    // The gap only counts when its process is really gone: a pid seen
    // again with another start time is a reused pid, not a death.
    let probe = Holder {
        pid: prev.pid,
        started_ms: prev.started_ms,
        actor: String::new(),
        started_at: String::new(),
        interval_ms: 0,
        rounds_done: 0,
        last_alive_ms: prev.alive_ms,
        end: None,
        idle_end_window_ms: None,
    };
    if identity_is_live(runner, &probe)? {
        return Ok(None);
    }
    Ok(Some(EndedGap {
        pid: prev.pid,
        started_ms: prev.started_ms,
        alive_ms: prev.alive_ms,
    }))
}

/// Validate the exact holder read, then fence claims and return the holder
/// from the winning CAS. A failed validation never changes the record.
pub(super) fn stop(
    runner: &RunnerService,
    project: &str,
    actor: &str,
    keep_wanted: bool,
    validate: impl Fn(&Holder) -> Result<bool, WeftonError>,
) -> Result<Option<(Holder, bool)>, WeftonError> {
    for _ in 0..100 {
        let current = read_control(runner, project)?;
        let live = current
            .holder
            .as_ref()
            .map(&validate)
            .transpose()?
            .unwrap_or(false);
        if (keep_wanted || current.wanted == Wanted::Stopped) && current.holder.is_none() {
            return Ok(None);
        }
        let epoch = current.epoch.checked_add(1).ok_or_else(changed)?;
        let mut next = RunnerControl {
            epoch,
            ..current.clone()
        };
        if keep_wanted {
            next.halt_epoch = current.holder.as_ref().map(|_| epoch);
        } else {
            next.wanted = Wanted::Stopped;
            next.stopped_by = Some(actor.to_owned());
        }
        // Every ordered stop of a live holder says so on the holder itself,
        // also one that keeps the wish to run: if it has to be killed after
        // the grace time, the next runner still announces no gap.
        if live && let Some(holder) = next.holder.as_mut() {
            holder.end = Some(HolderEnd::PersonStopped);
        }
        if !live {
            let mut old = next.holder.clone();
            if !keep_wanted && let Some(holder) = old.as_mut() {
                // The stop closes the gap deliberately even over a holder
                // that already died: the next start stays silent.
                holder.end = Some(HolderEnd::PersonStopped);
            }
            snapshot_prev(&mut next, &old);
            next.holder = None;
            next.halt_epoch = None;
            next.retiring = false;
        }
        if write_control(runner, project, &current, &next, "stop", None)? {
            return Ok(current.holder.map(|holder| (holder, live)));
        }
    }
    Err(changed())
}

pub(super) fn clear_finished_stop(
    runner: &RunnerService,
    project: &str,
    holder: &Holder,
) -> Result<(), WeftonError> {
    for _ in 0..100 {
        let current = read_control(runner, project)?;
        // Identity, not the whole record: the holder publishes its
        // round count every round, so the structs drift by design and
        // only (pid, started) says whether it is still ours.
        let same = current
            .holder
            .as_ref()
            .is_some_and(|now| (now.pid, now.started_ms) == (holder.pid, holder.started_ms));
        if !same {
            return Ok(());
        }
        let mut next = RunnerControl {
            holder: None,
            retiring: false,
            halt_epoch: None,
            ..current.clone()
        };
        snapshot_prev(&mut next, &current.holder);
        if write_control(runner, project, &current, &next, "stop_finished", None)? {
            return Ok(());
        }
    }
    Err(changed())
}

pub(super) fn stop_requested(
    runner: &RunnerService,
    project: &str,
    pid: u32,
) -> Result<bool, WeftonError> {
    let Some(row) = runner._state.store().get(COLL_CONTROL, project)? else {
        return Ok(false);
    };
    Ok(
        row.fields.get("wanted").and_then(json_str) == Some("stopped")
            || field_u64(&row, "halt_epoch").is_some()
            || field_pid(&row, "retiring_pid").is_some()
            || field_pid(&row, "holder_pid") != Some(pid),
    )
}

pub(super) fn started(
    runner: &RunnerService,
    project: &str,
    pid: u32,
) -> Result<bool, WeftonError> {
    let current = read_control(runner, project)?;
    Ok(current.wanted == Wanted::Run
        && current.halt_epoch.is_none()
        && !current.retiring
        && live_holder(runner, &current)?.is_some_and(|holder| holder.pid == pid))
}

pub(super) fn stopped_by(
    runner: &RunnerService,
    project: &str,
) -> Result<Option<(String, u64)>, WeftonError> {
    let current = read_control(runner, project)?;
    Ok(current.stopped_by.map(|actor| (actor, current.epoch)))
}

pub(super) fn daemon_status(
    runner: &RunnerService,
    project: &str,
) -> Result<Option<RunnerDaemon>, WeftonError> {
    let current = read_control(runner, project)?;
    daemon_observation(&current, |holder| {
        holder_identity(runner._process.as_ref(), holder, || {
            super::daemon::process_identity_status(runner, holder.pid, holder.started_ms)
        })
    })
    .map(|view| view.daemon)
}

/// The last ordered end of this project's runner, if the record names
/// one: a retiring holder that said how it ended, with its last-alive
/// time as the ended-at time.
pub(super) fn last_end(
    runner: &RunnerService,
    project: &str,
) -> Result<Option<super::RunnerLastEnd>, WeftonError> {
    let current = read_control(runner, project)?;
    if !current.retiring {
        return Ok(None);
    }
    let Some(holder) = current.holder.as_ref() else {
        return Ok(None);
    };
    let (Some(end), Some(ended_ms)) = (holder.end, holder.last_alive_ms) else {
        return Ok(None);
    };
    Ok(Some(super::RunnerLastEnd {
        end: end.as_str().to_string(),
        ended_ms,
        idle_window_ms: holder.idle_end_window_ms,
    }))
}

/// Read the same holder as the runner board, without constructing a runner
/// or reconciling its state. The leftover scan needs a proven identity even
/// for a retiring holder that still owns children.
pub(super) fn observe_daemon(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    probe: &dyn wefton_execution_ports::process::LocalProbePort,
    host: &dyn wefton_execution_ports::runner_host::RunnerHostPort,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<super::RunnerDaemonObservation, WeftonError> {
    let current = read_store(store, project)?;
    daemon_observation(&current, |holder| {
        holder_identity(process, holder, || {
            super::daemon::observe_identity(probe, host, holder.pid, holder.started_ms, 0)
        })
    })
}

fn daemon_observation(
    current: &RunnerControl,
    inspect: impl FnOnce(&Holder) -> Result<ProcessIdentity, WeftonError>,
) -> Result<super::RunnerDaemonObservation, WeftonError> {
    let stopped = current.wanted == Wanted::Stopped || current.halt_epoch.is_some();
    let identity = current.holder.as_ref().map(inspect).transpose();
    let child_owner = match (&current.holder, &identity) {
        (Some(holder), Ok(Some(ProcessIdentity::Match))) => Some(holder.pid),
        _ => None,
    };
    let Some(holder) = current
        .holder
        .as_ref()
        .filter(|_| !current.retiring || stopped)
    else {
        let daemon = stopped.then(|| RunnerDaemon {
            pid: 0,
            status: "stopped".into(),
            alive: false,
            started_at: UNIX_EPOCH,
            rounds_done: 0,
            interval_ms: 0,
        });
        return Ok(super::RunnerDaemonObservation {
            daemon,
            child_owner,
        });
    };
    let daemon = Some(RunnerDaemon {
        pid: holder.pid,
        status: if stopped { "stopped" } else { "running" }.into(),
        alive: !stopped && identity?.is_some_and(|identity| !super::daemon::stale_holder(identity)),
        started_at: time_from_iso(&holder.started_at).unwrap_or(UNIX_EPOCH),
        rounds_done: holder.rounds_done,
        interval_ms: holder.interval_ms,
    });
    Ok(super::RunnerDaemonObservation {
        daemon,
        child_owner,
    })
}

#[cfg(test)]
pub(super) fn inspect(runner: &RunnerService, project: &str) -> (Wanted, u64, Option<u32>) {
    let control = read_control(runner, project).unwrap();
    (
        control.wanted,
        control.epoch,
        control
            .holder
            .filter(|_| !control.retiring)
            .map(|holder| holder.pid),
    )
}
