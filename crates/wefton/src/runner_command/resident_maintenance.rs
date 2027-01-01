use super::{failure, models_of, runner_svc};
use crate::app_entry::{
    list_look::{opportunistic_look_due, project_cli_updates_enabled, setup_cli_updates_enabled},
    runtime_fetch::{HostFetch, MaintenanceListRefresh, NoFetch, RuntimeListInputs, cached_list},
    runtime_install::FIRST_RELEASE,
};
use crate::maintenance_command::{base_coordinator, runtime_updates};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::plugins::{ManifestEntry, PluginService};
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceRunRequest, PruneStep, run_maintenance,
};
use wefton_state_ports::compose::StateInputs;
use wefton_state_ports::leader_inbox::{self, Notice};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};

const ACTOR: &str = "system:runner";
const SCHEDULE: &str = "runner-maintenance";
const HOST_SCHEDULE: &str = "runner-runtime-schedule";
const RUNTIME_PROGRESS: &str = "runner-runtime-progress";
const RETRY: Duration = Duration::from_secs(60);
/// A held pool is asked again at most every 30 minutes.
const HELD_QUOTA_PROBE_MS: u64 = 30 * 60 * 1000;
/// A pool the vendor was never asked about ("in use", "a probe is
/// running") is asked again after 5 minutes, not 30.
const HELD_QUOTA_CONTENTION_MS: u64 = 5 * 60 * 1000;

/// How long a held pool waits for its next probe after this reading: the
/// full 30 minutes when the vendor was really asked, 5 minutes when
/// contention ("in use", "a probe is running") never launched the source.
/// The truthful note when a fresh probe answer shows a little room
/// (under the release line) with the reset still ahead: the hold stays,
/// and the leader hears so. One id per runtime and reset, so the pass
/// notes once no matter how often it asks.
fn little_room_note(
    runtime: &str,
    windows: &[wefton_usage::read_now::FreshWindow],
    now: SystemTime,
) -> Option<Notice> {
    let line = wefton_usage_rules::default_pools::QUOTA_RELEASE_ROOM_PERCENT;
    let reset = windows
        .iter()
        .filter(|window| {
            window.remaining_percent.is_finite()
                && window.remaining_percent > 0.0
                && window.remaining_percent < line
                && window.resets_at > now
        })
        .min_by(|left, right| {
            left.remaining_percent
                .total_cmp(&right.remaining_percent)
                .then(left.resets_at.cmp(&right.resets_at))
        })?
        .resets_at;
    let at = wefton_usage_rules::present::quota_utc_timestamp(reset);
    Some(Notice {
        id: format!("quota-little-room:{runtime}:{}", millis(reset)),
        kind: "quota_little_room".into(),
        agent: ACTOR.into(),
        text: format!(
            "a little has come back, waiting for more; the vendor names {at} as the reset / 有一點配額回來了，仍在等待更多；供應商指定的重設時間為 {at}"
        ),
        at_ms: millis(now),
    })
}

fn enqueue_little_room_note(
    project_store: &dyn StorePort,
    project: &str,
    note: &Notice,
) -> Result<(), WeftonError> {
    leader_inbox::tell_once(project_store, project, note)
}

fn quota_probe_wait(outcome: &wefton_usage::read_now::FreshRead) -> u64 {
    match outcome {
        wefton_usage::read_now::FreshRead::Unknown { cause, .. }
            if wefton_isolation::usage_source::is_probe_contention_reason(cause) =>
        {
            HELD_QUOTA_CONTENTION_MS
        }
        _ => HELD_QUOTA_PROBE_MS,
    }
}

/// The durable claim id of one held pool: the hold pool plus its quota
/// group, length-prefixed before hashing so no two pairs collide. Two
/// pools of one vendor keep apart deadlines.
fn held_quota_claim_id(pool: &str, quota_group: &str) -> String {
    let mut bytes = Vec::with_capacity(pool.len() + quota_group.len() + 16);
    bytes.extend_from_slice(&(pool.len() as u64).to_le_bytes());
    bytes.extend_from_slice(pool.as_bytes());
    bytes.extend_from_slice(&(quota_group.len() as u64).to_le_bytes());
    bytes.extend_from_slice(quota_group.as_bytes());
    wefton_foundation::sha256_hex(&bytes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Prune,
    Host,
    Project,
}

pub struct ScheduledStep {
    name: &'static str,
    interval: Duration,
    scope: Scope,
    cli_updates: bool,
    run: fn(&Round<'_>) -> Result<(), WeftonError>,
}

impl ScheduledStep {
    pub fn name(&self) -> &'static str {
        self.name
    }

    const fn new(
        name: &'static str,
        seconds: u64,
        scope: Scope,
        run: fn(&Round<'_>) -> Result<(), WeftonError>,
    ) -> Self {
        Self {
            name,
            interval: Duration::from_secs(seconds),
            scope,
            cli_updates: false,
            run,
        }
    }

    const fn with_cli_updates(mut self) -> Self {
        self.cli_updates = true;
        self
    }
}

pub fn scheduled_steps() -> &'static [ScheduledStep] {
    use Scope::{Host, Project, Prune};
    static STEPS: &[ScheduledStep] = &[
        ScheduledStep::new("prune", 6 * 3600, Prune, |round| round.prune()),
        #[cfg(target_os = "linux")]
        ScheduledStep::new("wefton-release-check", 24 * 3600, Host, |round| {
            crate::app_entry::client_notice::check_release(round.state.state.store(), round.now)
        }),
        #[cfg(target_os = "linux")]
        ScheduledStep::new("wefton-release-notice", 60, Project, |round| {
            crate::app_entry::client_notice::tell_release(
                round.state.state.as_ref(),
                round.project,
                round.now,
            )
        }),
        ScheduledStep::new("held-quota-read", 60, Host, |round| round.read_held_quota()),
        ScheduledStep::new("runtime-list", 60, Host, |round| round.refresh_list())
            .with_cli_updates(),
        ScheduledStep::new("runtime-updates", 15 * 60, Host, |round| {
            round.install_updates()
        })
        .with_cli_updates(),
        ScheduledStep::new("runtime-models", 60, Project, |round| round.models())
            .with_cli_updates(),
    ];
    STEPS
}

pub(crate) fn scheduled_maintenance(
    context: &GlobalContext,
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    resident: bool,
    clock: Option<Arc<dyn ClockPort>>,
) -> Arc<runner_svc::RunnerMaintenance> {
    let context = context.clone();
    let state = state.clone();
    let mut execution = execution.clone();
    if let Some(clock) = clock {
        execution.clock = clock;
    }
    let handles = handles.clone();
    // Bound diagnostics across resident retries. A successful retry opens
    // a new incident. Merely waiting for retry_at does not.
    let reported = std::sync::Mutex::new(std::collections::BTreeSet::new());
    Arc::new(move |project| {
        let round = Round {
            now: execution.clock.now(),
            context: &context,
            state: &state,
            execution: &execution,
            handles: &handles,
            project,
            updates_enabled: OnceCell::new(),
        };
        let mut first = None;
        for step in scheduled_steps() {
            if !resident && step.scope != Scope::Prune {
                continue;
            }
            let result = round.run_due(step);
            let mut seen = reported.lock().unwrap_or_else(|e| e.into_inner());
            match result {
                Ok(true) => seen
                    .retain(|(p, s, _): &(String, &str, String)| p != project || *s != step.name),
                Ok(false) => {}
                Err(error) => {
                    use wefton_storage::st_must_exist::{
                        is_data_dir_gone, is_data_dir_unreachable,
                    };
                    if is_data_dir_gone(&error) || is_data_dir_unreachable(&error) {
                        return Err(error);
                    }
                    let reason = match error.details.get("reason") {
                        Some(JsonValue::String(reason)) => reason.clone(),
                        _ => wefton_foundation::core_error::error_code_text(error.code),
                    };
                    if seen.len() >= 1024 {
                        seen.pop_first();
                    }
                    if seen.insert((project.to_owned(), step.name, reason.clone())) {
                        wefton_foundation::eprintln_clean!(
                            "runner maintenance {}: {} ({})",
                            step.name,
                            error.message,
                            reason
                        );
                    }
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    })
}

#[derive(Clone, Copy)]
enum CliUpdates {
    Enabled,
    OffInSetup,
    OffForProject,
}

struct Round<'a> {
    now: SystemTime,
    context: &'a GlobalContext,
    state: &'a StateInputs,
    execution: &'a ExecutionInputs,
    handles: &'a Arc<ServiceHandles>,
    project: &'a str,
    updates_enabled: OnceCell<Result<CliUpdates, WeftonError>>,
}

impl Round<'_> {
    fn run_due(&self, step: &ScheduledStep) -> Result<bool, WeftonError> {
        #[cfg(all(debug_assertions, feature = "test-runtime"))]
        if step.name.starts_with("wefton-release-")
            && std::env::var_os("WEFTON_TEST_SIGNED_FETCH_PORT").is_none()
        {
            return Ok(false);
        }
        if step.name.starts_with("wefton-release-")
            && !crate::app_entry::list_look::project_wefton_release_check_enabled(
                &self.handles.effective_project_limits(self.project)?,
            )
        {
            return Ok(false);
        }
        let global = self.state.state.store();
        let (store, collection, key, lock_name) = match step.scope {
            Scope::Prune => (
                self.state.state.project_store(self.project)?,
                SCHEDULE,
                self.project,
                format!("runner-prune-{}.lock", self.project),
            ),
            Scope::Host => (
                global,
                HOST_SCHEDULE,
                step.name,
                "runner-host-maintenance.lock".into(),
            ),
            Scope::Project => (
                self.state.state.project_store(self.project)?,
                SCHEDULE,
                step.name,
                // The notice belongs to this project. Model discovery reads
                // the host's active installation and updates a shared catalog.
                "runner-host-maintenance.lock".into(),
            ),
        };
        let interval = step.interval;
        let retry = if step.name == "wefton-release-check" {
            interval
        } else {
            RETRY
        };
        // The installed hang and restart tests need another maintenance
        // pass while held. Keep the actual probe timeout and claim lifetime.
        #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
        let (interval, retry) = if step.name == "held-quota-read"
            && std::env::var("WEFTON_TEST_QUOTA_PASS_SECS").as_deref() == Ok("10")
        {
            (Duration::from_secs(10), Duration::from_secs(10))
        } else {
            (interval, retry)
        };
        let due = |row: Option<&StoredRecord>| {
            let number = |field: &str| match row.and_then(|r| r.fields.get(field)) {
                None => Ok(None),
                Some(JsonValue::Number(value)) if value.as_u64().is_some() => Ok(value.as_u64()),
                _ => Err(failure(
                    ErrorCode::IntegrityFailure,
                    "Invalid maintenance clock",
                    "maintenance_clock_invalid",
                )),
            };
            let now = millis(self.now);
            let retry = number("retry_at")?;
            let last = number("last_ok")?;
            Ok::<_, WeftonError>(
                retry.is_none_or(|at| now >= at)
                    && last.is_none_or(|at| now.saturating_sub(at) >= interval.as_millis() as u64),
            )
        };
        if !due(store.get(collection, key)?.as_ref())? {
            return Ok(false);
        }

        let pin = wefton_storage::st_must_exist::pin_data_dir(&self.state.data_dir)?;
        let locks = self.state.data_dir.join("locks");
        pin.create_below(&locks)?;
        let lock_path = locks.join(lock_name);
        let mut options = wefton_state_ports::store::default_lock_options();
        options.timeout = Duration::ZERO;
        let lock = match global.acquire_file_lock(&lock_path, &options) {
            Ok(lock) => lock,
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout") =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        pin.check()?;
        let row = store.get(collection, key)?;
        if !due(row.as_ref())? {
            return Ok(false);
        }
        let enabled = if step.cli_updates {
            self.updates_enabled
                .get_or_init(|| self.updates_enabled())
                .clone()
        } else {
            Ok(CliUpdates::Enabled)
        };
        // Record the retry before any effects. A killed process releases the
        // file lock and the next round can retry after this durable deadline.
        let mut fields = row
            .as_ref()
            .map_or_else(BTreeMap::new, |row| row.fields.clone());
        // A project opt-out must leave the host's due steps available to
        // runners for the other projects.
        if matches!(enabled, Ok(CliUpdates::OffForProject)) {
            return lock.release().map(|()| false);
        }
        if matches!(enabled, Ok(CliUpdates::OffInSetup)) {
            fields.remove("retry_at");
            fields.insert("last_ok".into(), number(millis(self.now)));
            store.commit_batch(&[record(collection, key, row, fields)])?;
            return lock.release().map(|()| false);
        }
        fields.insert("retry_at".into(), number(millis(self.now + retry)));
        store.commit_batch(&[record(collection, key, row, fields.clone())])?;

        let result = enabled.and_then(|_| (step.run)(self));
        pin.check()?;
        let finished = self.execution.clock.now();
        if result.is_ok() {
            fields.remove("retry_at");
            fields.insert("last_ok".into(), number(millis(finished)));
        } else {
            fields.insert("retry_at".into(), number(millis(finished + retry)));
        }
        store.commit_batch(&[record(collection, key, store.get(collection, key)?, fields)])?;
        lock.release()?;
        result.map(|()| true)
    }

    fn read_held_quota(&self) -> Result<(), WeftonError> {
        use wefton_usage::runtime_holds::{self, HoldKind};
        let store = self.state.state.store();
        let now = millis(self.now);
        let mut held: std::collections::BTreeMap<String, Vec<runtime_holds::HoldKey>> =
            std::collections::BTreeMap::new();
        for hold in runtime_holds::peek_all(store, now)? {
            if !matches!(hold.kind, HoldKind::Quota { .. }) {
                continue;
            }
            let seat = hold.key.seat_pool();
            if seat.account().is_some() {
                continue;
            }
            held.entry(seat.runtime().to_owned())
                .or_default()
                .push(hold.key.clone());
        }
        let inventory = self.handles.manifest_inventory()?;
        let families = wefton_usage_rules::read_parse::source_families()?;
        for (runtime, keys) in &held {
            let Some(manifest) = inventory.iter().find(|entry| entry.id == *runtime) else {
                continue;
            };
            let Some(family) = wefton_usage_rules::read_parse::select_family(&families, runtime)
            else {
                continue;
            };
            // A manual query may have committed just before an interruption.
            // Replay before checking the probe timer, even for turn-only sources.
            let saved = wefton_usage::report_service::signin_binding(
                self.project,
                runtime,
                manifest,
                self.now,
            );
            wefton_usage::read_state::resume_release(&self.state.state, &saved, self.now)?;
            let mut active = false;
            for key in keys {
                if runtime_holds::peek(store, key, now)?.is_some() {
                    active = true;
                    break;
                }
            }
            if !active {
                continue;
            }
            // Beside-turns readers (codex: its runs only read the sign-in)
            // may be asked on any pass; the rest only between turns. A
            // runtime the table names neither way (muse renews its sign-in
            // in place) is never asked: its holds wait for their reset, and
            // an Unknown answer never clears them early.
            let (beside, _) = wefton_usage_rules::read_parse::probe_beside_turns(runtime);
            if !beside && !wefton_usage_rules::read_parse::read_between_turns(runtime) {
                continue;
            }
            // One pool's deadline never holds back another pool (agy's two
            // groups): probe when any held pool of this runtime is due.
            let mut due = false;
            let mut claims: BTreeMap<String, Option<StoredRecord>> = BTreeMap::new();
            for key in keys {
                let id = held_quota_claim_id(key.pool(), key.quota_group());
                if claims.contains_key(&id) {
                    continue;
                }
                let prior = store.get("held-quota-read", &id)?;
                let next = prior.as_ref().and_then(|row| match row.fields.get("next") {
                    Some(JsonValue::Number(value)) => value.as_u64(),
                    _ => None,
                });
                if next.is_none_or(|next| now >= next) {
                    due = true;
                }
                claims.insert(id, prior);
            }
            if !due {
                continue;
            }
            // The host maintenance lock serializes the durable claims and
            // the read. Persist first, so a killed probe cannot be repeated
            // early: a crash between "asked" and "answered" leaves the holds
            // (and their reset wake) untouched, and the pool is asked again
            // after one interval. Every held pool of this runtime is
            // claimed: the one binding read answers them all.
            let fields = BTreeMap::from([(
                "next".into(),
                number(now.saturating_add(HELD_QUOTA_PROBE_MS)),
            )]);
            let ids: Vec<String> = claims.keys().cloned().collect();
            let batch: Vec<AuditedChange> = claims
                .into_iter()
                .map(|(id, prior)| record("held-quota-read", &id, prior, fields.clone()))
                .collect();
            store.commit_batch(&batch)?;
            let receiver = wefton_usage::report_service::command_owner::report_receiver(
                self.state,
                self.execution,
                self.handles,
                Some(crate::app_entry::n01_compose::usage_authorization(
                    self.state,
                    self.execution,
                )?),
            )?;
            // The clock is read when the vendor is asked, not at the start
            // of the round: a hold set while the earlier steps ran clears
            // on a room reading instead of missing it.
            let asked = self.execution.clock.now();
            let binding = wefton_usage::report_service::signin_binding(
                self.project,
                runtime,
                manifest,
                asked,
            );
            let outcome = wefton_usage::read_now::read_now(
                receiver.query(),
                &binding,
                &family,
                Duration::from_secs(10),
                asked,
            );
            if let wefton_usage::read_now::FreshRead::Fresh { snapshot, .. } = &outcome {
                let elapsed = self.execution.clock.elapsed_origin();
                let barrier = self.state.data_dir.join("locks/audit-obligations.lock");
                let mut budget = wefton_state_ports::audit::AuditRelayBudget {
                    max_clear_attempts: 3,
                    max_rows: 64,
                    max_steps: 512,
                    max_elapsed: Duration::from_secs(10),
                    rows_used: 0,
                    steps_used: 0,
                    cleared: 0,
                    last_elapsed: Duration::ZERO,
                };
                wefton_sessions::runtime_pool_holds::record_probe(
                    store,
                    snapshot,
                    asked,
                    &mut || {
                        wefton_state_ports::audit::relay_audit_obligations(
                            self.state.state.as_ref(),
                            &barrier,
                            None,
                            &wefton_foundation::redact::held_value_registry(),
                            &mut budget,
                            elapsed.as_ref(),
                        )
                    },
                )?;
            }
            // The 30 minutes count from the ask, and only when the vendor
            // was really asked: contention ("in use", "a probe is running")
            // never launched the source, so it is asked again in 5.
            let wait = quota_probe_wait(&outcome);
            let fields =
                BTreeMap::from([("next".into(), number(millis(asked).saturating_add(wait)))]);
            let mut batch = Vec::with_capacity(ids.len());
            for id in &ids {
                batch.push(record(
                    "held-quota-read",
                    id,
                    store.get("held-quota-read", id)?,
                    fields.clone(),
                ));
            }
            // A little room is not a reset: when the fresh answer shows
            // room under the release line with the reset still ahead and
            // a pool of this runtime is still held, the leader hears so
            // truly, once per runtime and reset.
            if let wefton_usage::read_now::FreshRead::Fresh { windows, .. } = &outcome {
                let catalog = wefton_feature_ports::launch_judge::pool_catalog(
                    wefton_state_ports::store::RecordReader::Store(store),
                );
                let mut active = Vec::new();
                for key in keys {
                    if runtime_holds::peek(store, key, millis(asked))?.is_some() {
                        active.push(key);
                    }
                }
                let held_windows: Vec<_> = windows
                    .iter()
                    .filter(|w| {
                        active.iter().any(|key| {
                            wefton_contracts::model_ids::SeatPool::reading_covers_hold(
                                runtime,
                                w.model_scope.as_deref(),
                                &catalog,
                                key.pool(),
                                key.quota_group(),
                            )
                        })
                    })
                    .cloned()
                    .collect();
                if let Some(note) = little_room_note(runtime, &held_windows, asked) {
                    let project_store = self.state.state.project_store(self.project)?;
                    enqueue_little_room_note(project_store, self.project, &note)?;
                }
            }
            store.commit_batch(&batch)?;
            // Bound each maintenance pass to one vendor. Its answer covers all
            // pools on that sign-in; later passes handle the remaining vendors.
            break;
        }
        Ok(())
    }

    fn updates_enabled(&self) -> Result<CliUpdates, WeftonError> {
        if !setup_cli_updates_enabled(self.state.state.as_ref())? {
            return Ok(CliUpdates::OffInSetup);
        }
        let limits = self.handles.effective_project_limits(self.project)?;
        if project_cli_updates_enabled(&limits) {
            Ok(CliUpdates::Enabled)
        } else {
            Ok(CliUpdates::OffForProject)
        }
    }

    fn prune(&self) -> Result<(), WeftonError> {
        #[cfg(target_os = "linux")]
        wefton_process::scope_unit::sweep_dead_units();
        let coordinator = base_coordinator(
            self.state,
            self.execution,
            self.handles,
            &self.state.data_dir,
            false,
        )?;
        let request = MaintenanceRunRequest {
            data_dir: self.state.data_dir.clone(),
            project_id: Some(self.project.into()),
            actor: ACTOR.into(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            only: Vec::new(),
            now: self.now,
        };
        let result = run_maintenance(
            &coordinator,
            Some(self.execution.backend.as_ref()),
            &request,
            &[Box::new(PruneStep)],
        )?;
        if result.ok() {
            Ok(())
        } else {
            let reason = result
                .parts
                .iter()
                .find_map(|part| match part.outcome.fields.get("reason") {
                    Some(JsonValue::String(reason)) => Some(reason.as_str()),
                    _ => None,
                })
                .unwrap_or("maintenance_failed");
            Err(failure(
                ErrorCode::IoError,
                "scheduled prune failed",
                reason,
            ))
        }
    }

    fn refresh_list(&self) -> Result<(), WeftonError> {
        let state = self.state.state.as_ref();
        if !opportunistic_look_due(state, self.now) {
            return Ok(());
        }
        let pin = wefton_storage::st_must_exist::pin_data_dir(&self.state.data_dir)?;
        let inputs = RuntimeListInputs::try_production(Arc::new(
            HostFetch::new(
                self.execution.http.clone(),
                self.state.data_dir.join("runtimes"),
            )
            .with_pin(&pin),
        ))?;
        if inputs.source.is_none() && inputs.fetch.embedded_envelope().is_none() {
            return Ok(());
        }
        let mut options = wefton_state_ports::store::default_lock_options();
        options.timeout = Duration::ZERO;
        let lock = state.store().acquire_file_lock(
            &self
                .state
                .data_dir
                .join(wefton_maintenance::ops_maintenance::maintenance_lock_name()),
            &options,
        )?;
        let refresh = MaintenanceListRefresh::new(inputs, self.state.state.clone());
        if let Some(warning) = refresh.refresh_at(self.now) {
            wefton_foundation::eprintln_clean!("{}", warning.message);
        }
        lock.release()
    }

    fn install_updates(&self) -> Result<(), WeftonError> {
        // Save the leader's starting observation before an update can
        // publish. A restart will compare it with the current READY record.
        let store = self.state.state.project_store(self.project)?;
        for entry in self.ready_runtimes()? {
            self.observe_runtime(store, &entry, false)?;
            wefton_models::models_sync_exec::runtime_models_due(self.state.state.store(), &entry)?;
        }
        let updates = runtime_updates(
            self.context,
            self.state,
            self.execution,
            &self.state.data_dir,
            "system:maintenance",
            false,
        )?;
        let rows = updates.install(self.handles.as_ref(), false)?;
        // The periodic models step may not be due on this turn.
        if rows.iter().any(|row| row.installed) {
            self.models()?;
        }
        let mut first = None;
        for row in rows {
            if matches!(
                row.reason,
                "fetch_failed"
                    | "admission_failed"
                    | "admission_error"
                    | "held_check_failed"
                    | "update_check_failed"
            ) {
                wefton_foundation::eprintln_clean!("{} / {}", row.message, row.message_zh);
                first.get_or_insert(row.reason);
            }
        }
        first.map_or(Ok(()), |reason| {
            Err(failure(
                ErrorCode::IoError,
                "runtime maintenance will retry",
                reason,
            ))
        })
    }

    fn models(&self) -> Result<(), WeftonError> {
        let store = self.state.state.project_store(self.project)?;
        let global = self.state.state.store();
        let inputs = RuntimeListInputs::try_production(Arc::new(NoFetch))?;
        let state = self.state.state.as_ref();
        if let Ok(list) = cached_list(&inputs, state, self.now) {
            crate::app_entry::client_notice::tell_leader(state, self.project, &list, self.now)?;
        }
        let mut first = None;
        for entry in self.ready_runtimes()? {
            let result = (|| {
                self.observe_runtime(store, &entry, true)?;
                if wefton_models::models_sync_exec::runtime_models_due(global, &entry)? {
                    let admitted = crate::app_entry::runtime_launch::resolve_admitted(
                        self.state.state.as_ref(),
                        &self.execution.platform_scope.data_dir_identity,
                        &inputs,
                        &entry.id,
                        self.now,
                    )
                    .map_err(crate::app_entry::runtime_launch::refusal)?;
                    if admitted.version != entry.plugin_version
                        || admitted.executable_sha256 != entry.digest
                    {
                        return Err(failure(
                            ErrorCode::Conflict,
                            "runtime changed before reading models",
                            "runtime_inventory_changed",
                        ));
                    }
                    if let Some(message) =
                        models_of(self.handles)?.sync_updated_runtime(&entry)?.error
                    {
                        return Err(failure(
                            ErrorCode::IoError,
                            &message,
                            "runtime_model_discovery_failed",
                        ));
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    fn ready_runtimes(&self) -> Result<Vec<ManifestEntry>, WeftonError> {
        let inventory = self.handles.manifest_inventory()?;
        let consent = crate::app_entry::paid_models::stored_consent(&self.context.data_dir);
        Ok(FIRST_RELEASE
            .iter()
            .filter(|runtime| crate::app_entry::paid_models::runtime_allowed(runtime, consent))
            .filter_map(|runtime| {
                inventory
                    .iter()
                    .find(|entry| {
                        entry.id == *runtime
                            && entry.state == wefton_contracts::proto_vocab::PluginState::Ready
                            && !entry.digest.is_empty()
                    })
                    .cloned()
            })
            .collect())
    }

    fn observe_runtime(
        &self,
        store: &dyn StorePort,
        entry: &ManifestEntry,
        notify: bool,
    ) -> Result<(), WeftonError> {
        let prior = store.get(RUNTIME_PROGRESS, &entry.id)?;
        let identity = JsonValue::String(format!("{}:{}", entry.plugin_version, entry.digest));
        let mut fields = prior
            .as_ref()
            .map_or_else(BTreeMap::new, |prior| prior.fields.clone());
        if prior.is_none() {
            fields.insert("observed_id".into(), identity.clone());
            store.commit_batch(&[record(RUNTIME_PROGRESS, &entry.id, None, fields)])?;
        } else if notify && fields.get("observed_id") != Some(&identity) {
            let notice = leader_inbox::enqueue(
                store,
                self.project,
                Notice {
                    id: format!(
                        "runtime-updated:{}:{}:{}",
                        entry.id, entry.plugin_version, entry.digest
                    ),
                    kind: "runtime_updated".into(),
                    agent: ACTOR.into(),
                    text: format!(
                        "{} is ready at {} / {} {} 已就緒",
                        entry.id, entry.plugin_version, entry.id, entry.plugin_version
                    ),
                    at_ms: millis(self.now),
                },
            )?;
            fields.insert("observed_id".into(), identity.clone());
            store.commit_batch(&[record(RUNTIME_PROGRESS, &entry.id, prior, fields), notice])?;
        }
        Ok(())
    }
}

fn record(
    collection: &str,
    id: &str,
    prior: Option<StoredRecord>,
    fields: BTreeMap<String, JsonValue>,
) -> AuditedChange {
    match prior {
        Some(mut row) => {
            row.fields = fields;
            AuditedChange::Replace {
                collection: collection.into(),
                record: row,
            }
        }
        None => AuditedChange::Insert {
            collection: collection.into(),
            record: InsertRecord {
                id: id.into(),
                fields,
            },
        },
    }
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(all(test, target_os = "linux"))]
mod storage_schedule_tests {
    use super::{scheduled_maintenance, scheduled_steps};
    use std::collections::BTreeMap;
    use wefton_cli::compose::{ServiceSet, compose};
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    const PROJECT: &str = "project_51000000000000000000000000000001";
    const AGENT: &str = "agent_51000000000000000000000000000001";

    struct Fixture {
        services: ServiceSet,
        context: GlobalContext,
        _root: tempfile::TempDir,
    }

    impl Fixture {
        fn new(running_turn: bool) -> Self {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().to_path_buf();
            for directory in ["locks", "budget", "projects"] {
                std::fs::create_dir(path.join(directory)).unwrap();
            }
            #[cfg(target_os = "linux")]
            std::fs::write(path.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
            let context = GlobalContext {
                data_dir: path,
                data_source: "test".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
            };
            let services = compose(&crate::n01_service_factories(), &context, None)
                .unwrap_or_else(|error| panic!("production compose failed: {:?}", error.cause));
            let inputs = services.state_inputs().unwrap();
            let state = &inputs.state;
            let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
            let policy = JsonValue::Object(BTreeMap::from([(
                "limits".into(),
                JsonValue::Object(BTreeMap::from([(
                    "retention".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("run_log_days".into(), number(2)),
                        ("reports_days".into(), number(30)),
                        ("reports_max_mb".into(), number(1)),
                    ])),
                )])),
            )]));
            state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: PROJECT.into(),
                        fields: BTreeMap::from([
                            ("name".into(), JsonValue::String(PROJECT.into())),
                            (
                                "createdAt".into(),
                                JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                            ),
                            ("policy".into(), policy),
                        ]),
                    },
                )
                .unwrap();
            let project_store = state.project_store(PROJECT).unwrap();
            project_store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: AGENT.into(),
                        fields: BTreeMap::from([
                            ("projectId".into(), JsonValue::String(PROJECT.into())),
                            ("status".into(), JsonValue::String("IDLE".into())),
                            ("role".into(), JsonValue::String("worker".into())),
                        ]),
                    },
                )
                .unwrap();
            if running_turn {
                project_store
                    .insert(
                        "runs",
                        &InsertRecord {
                            id: "storage-schedule-fixture-run".into(),
                            fields: BTreeMap::from([
                                ("projectId".into(), JsonValue::String(PROJECT.into())),
                                ("agentId".into(), JsonValue::String(AGENT.into())),
                                ("status".into(), JsonValue::String("running".into())),
                            ]),
                        },
                    )
                    .unwrap();
            }
            Self {
                services,
                context,
                _root: root,
            }
        }

        /// Whether any `maintenance.pass` audit event ran the named box.
        fn ran(&self, part: &str) -> bool {
            let inputs = self.services.state_inputs().unwrap();
            let state = &inputs.state;
            let events = state
                .audit()
                .read_actions(&["maintenance.pass"], &mut |_| {})
                .unwrap();
            events.iter().any(|event| match &event.data {
                JsonValue::Object(data) => match data.get("parts") {
                    Some(JsonValue::Array(parts)) => parts.iter().any(|part_row| {
                        matches!(part_row, JsonValue::Object(row) if row.get("part") == Some(&JsonValue::String(part.into())))
                    }),
                    _ => false,
                },
                _ => false,
            })
        }

        fn storage_row(&self) -> Option<wefton_state_ports::store::StoredRecord> {
            let inputs = self.services.state_inputs().unwrap();
            let state = &inputs.state;
            state
                .project_store(PROJECT)
                .unwrap()
                .get("runner-maintenance", "storage")
                .unwrap()
        }

        fn run_pair(&self, stem: &str, age_days: u32) {
            let data_dir = self.services.state_inputs().unwrap().data_dir.clone();
            let log = data_dir.join(format!("runs/{stem}.log"));
            std::fs::create_dir_all(log.parent().unwrap()).unwrap();
            std::fs::write(&log, b"recorded output").unwrap();
            let sidecar = serde_json::to_vec(&serde_json::json!({
                "projectId": PROJECT,
                "agentId": AGENT,
                "state": "done",
            }))
            .unwrap();
            let json = log.with_extension("json");
            std::fs::write(&json, sidecar).unwrap();
            let aged = std::time::SystemTime::now()
                - std::time::Duration::from_secs(u64::from(age_days) * 86_400);
            for path in [&log, &json] {
                std::fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(aged)
                    .unwrap();
            }
        }

        fn runs_files(&self) -> usize {
            let data_dir = self.services.state_inputs().unwrap().data_dir.clone();
            std::fs::read_dir(data_dir.join("runs")).unwrap().count()
        }
    }

    #[test]
    fn pending_quota_and_skill_notices_stay_unique_beyond_page_one() {
        use wefton_state_ports::leader_inbox::{Notice, enqueue, peek_result, plan_seen};
        let fixture = Fixture::new(false);
        let state = &fixture.services.state_inputs().unwrap().state;
        let store = state.project_store(PROJECT).unwrap();
        let root = &fixture.context.data_dir;
        let note = Notice {
            id: "quota-little-room:stub:123".into(),
            kind: "quota_little_room".into(),
            agent: "system:runner".into(),
            text: "waiting for more".into(),
            at_ms: 1,
        };
        for i in 0..64 {
            let other = Notice {
                id: format!("other-{i}"),
                kind: "stall_notice".into(),
                ..note.clone()
            };
            store
                .commit_batch(&[enqueue(store, PROJECT, other).unwrap()])
                .unwrap();
        }
        for now in [1, 2] {
            super::enqueue_little_room_note(store, PROJECT, &note).unwrap();
            wefton_skills::propose_notice(
                store,
                PROJECT,
                AGENT,
                root,
                &root.join("tools/card"),
                "used twice",
                now,
            )
            .unwrap();
        }
        let (first, more) = peek_result(store, PROJECT).unwrap();
        assert_eq!(more, 2);
        let mut writes = Vec::new();
        plan_seen(
            store,
            PROJECT,
            &first.iter().collect::<Vec<_>>(),
            more,
            &[],
            &mut writes,
        )
        .unwrap();
        store.commit_batch(&writes).unwrap();
        let (rest, more) = peek_result(store, PROJECT).unwrap();
        assert_eq!(more, 0);
        assert_eq!(rest.len(), 2);
        assert_eq!(rest[0], note);
        assert_eq!(rest[1].kind, "skill_proposed");
    }

    #[test]
    fn resident_round_never_runs_manual_cleanup() {
        for running_turn in [false, true] {
            let fixture = Fixture::new(running_turn);
            let state = fixture.services.state_inputs().unwrap();
            let execution = fixture.services.execution_inputs().unwrap();
            let handles = fixture.services.handles();
            let maintenance =
                scheduled_maintenance(&fixture.context, state, execution, &handles, true, None);
            let _ = maintenance(PROJECT);
            assert!(fixture.ran("prune"));
            assert!(fixture.storage_row().is_none());
            for name in [
                "storage",
                "worktrees",
                "integration-branches",
                "review-copies",
            ] {
                assert!(!fixture.ran(name));
                assert!(!scheduled_steps().iter().any(|step| step.name() == name));
            }
        }
    }

    #[test]
    fn growth_resident_prune_and_held_quota_retry_independently() {
        for (bad_log, bad_hold) in [(true, false), (false, true), (true, true)] {
            let fixture = Fixture::new(false);
            let state = fixture.services.state_inputs().unwrap();
            let project = state.state.project_store(PROJECT).unwrap();
            let host = state.state.store();
            // Later steps can record the setup opt-out without fetching anything.
            std::fs::write(
                state.data_dir.join("context.json"),
                r#"{"answers":{"cliUpdates":"off"}}"#,
            )
            .unwrap();
            let stem = "run_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
            fixture.run_pair(stem, 90);
            let log = state.data_dir.join(format!("runs/{stem}.log"));
            if bad_log {
                std::fs::write(log.with_extension("json"), b"{").unwrap();
            }
            if bad_hold {
                host.insert(
                    "runtime-holds",
                    &InsertRecord {
                        id: "invalid-hold".into(),
                        fields: BTreeMap::new(),
                    },
                )
                .unwrap();
            }

            let maintenance = scheduled_maintenance(
                &fixture.context,
                state,
                fixture.services.execution_inputs().unwrap(),
                &fixture.services.handles(),
                true,
                None,
            );
            let first = maintenance(PROJECT).unwrap_err();
            if bad_log {
                assert_eq!(
                    first.details.get("reason"),
                    Some(&JsonValue::String("retention_evidence_unreadable".into()))
                );
            } else {
                assert_eq!(first.code, super::ErrorCode::IntegrityFailure);
            }
            assert_eq!(log.exists(), bad_log);
            assert!(log.with_extension("json").exists());
            let prune = project.get(super::SCHEDULE, PROJECT).unwrap().unwrap();
            let quota = host
                .get(super::HOST_SCHEDULE, "held-quota-read")
                .unwrap()
                .unwrap();
            // No runtime-relook row: external copies are retired (verified
            // managed vendor programs replaced the external re-probe), so
            // no step writes it. Prune and quota still retry on their own.
            assert!(
                host.get(super::HOST_SCHEDULE, "runtime-relook")
                    .unwrap()
                    .is_none(),
                "the retired external re-probe must leave no schedule row"
            );
            // The owner's order removed the re-look at the person's own
            // programs, so its control row is gone too. `runtime-list` is
            // the same kind of control: a Host step behind the setup
            // opt-out that records `last_ok` while skipping.
            let last = host
                .get(super::HOST_SCHEDULE, "runtime-list")
                .unwrap()
                .unwrap();
            for (row, failed) in [(prune, bad_log), (quota, bad_hold), (last, false)] {
                assert_eq!(row.fields.contains_key("retry_at"), failed, "{}", row.id);
                assert_eq!(row.fields.contains_key("last_ok"), !failed, "{}", row.id);
            }
        }
    }

    #[test]
    fn resident_prune_past_the_scan_cap_converges_across_rounds() {
        let fixture = Fixture::new(false);
        for index in 0..520 {
            fixture.run_pair(&format!("run_{index:032x}"), 90);
        }
        fixture.run_pair("run_ffffffffffffffffffffffffffffffff", 0);
        assert_eq!(fixture.runs_files(), 521 * 2);
        let state = fixture.services.state_inputs().unwrap();
        let execution = fixture.services.execution_inputs().unwrap();
        let handles = fixture.services.handles();
        for _ in 0..8 {
            let round = super::Round {
                now: std::time::SystemTime::now(),
                context: &fixture.context,
                state,
                execution,
                handles: &handles,
                project: PROJECT,
                updates_enabled: std::cell::OnceCell::new(),
            };
            round.prune().unwrap();
            if fixture.runs_files() == 522 {
                break;
            }
        }
        // The 520 old logs go across rounds; their evidence sidecars stay
        // (never eligible), plus the young pair.
        assert_eq!(
            fixture.runs_files(),
            522,
            "the resident rounds converge instead of deadlocking"
        );
        let data_dir = fixture.services.state_inputs().unwrap().data_dir.clone();
        assert!(
            !data_dir
                .join("runs/run_00000000000000000000000000000000.log")
                .exists()
        );
        assert!(
            data_dir
                .join("runs/run_00000000000000000000000000000000.json")
                .exists()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_quota_claim_is_per_pool_and_thirty_minutes() {
        assert_eq!(HELD_QUOTA_PROBE_MS, 30 * 60 * 1000);
        // Agy's two groups keep apart deadlines on one runtime.
        let gemini = held_quota_claim_id("google.agy", "gemini");
        let third_party = held_quota_claim_id("google.agy", "third-party");
        assert_ne!(gemini, third_party);
        assert_ne!(
            held_quota_claim_id("openai.codex", "default"),
            held_quota_claim_id("xai.grok", "default")
        );
        // Length-prefixed: ("ab", "c") and ("a", "bc") never share an id.
        assert_ne!(
            held_quota_claim_id("ab", "c"),
            held_quota_claim_id("a", "bc")
        );
        assert_eq!(
            held_quota_claim_id("google.agy", "gemini"),
            gemini,
            "the claim id is stable across passes"
        );
    }

    #[test]
    fn little_room_note_names_the_reset_once_per_runtime() {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        use wefton_usage::read_now::FreshWindow;
        let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
        let reset = now + Duration::from_secs(600);
        let window = |room: f64, at: SystemTime| FreshWindow {
            pool: "p".into(),
            window: "w".into(),
            used_percent: 100.0 - room,
            remaining_percent: room,
            resets_at: at,
            model_scope: None,
        };
        // A little room with the reset ahead notes, naming the reset.
        let note = little_room_note("openai.codex", &[window(3.0, reset)], now).expect("note");
        assert_eq!(
            note.id,
            format!("quota-little-room:openai.codex:{}", millis(reset))
        );
        assert_eq!(note.kind, "quota_little_room");
        assert!(
            note.text
                .starts_with("a little has come back, waiting for more; the vendor names "),
            "{}",
            note.text
        );
        assert!(
            note.text
                .contains(&wefton_usage_rules::present::quota_utc_timestamp(reset))
        );
        // Nothing back, enough back, or a stale reset: no note.
        assert!(little_room_note("openai.codex", &[window(0.0, reset)], now).is_none());
        assert!(little_room_note("openai.codex", &[window(5.0, reset)], now).is_none());
        assert!(little_room_note("openai.codex", &[window(90.0, reset)], now).is_none());
        assert!(little_room_note("openai.codex", &[window(3.0, now)], now).is_none());
        assert!(little_room_note("openai.codex", &[], now).is_none());
        // The id is stable per runtime and reset: the pass notes once.
        let again = little_room_note(
            "openai.codex",
            &[window(2.0, reset), window(3.0, reset)],
            now,
        )
        .expect("note");
        assert_eq!(again.id, note.id);
        let other = little_room_note("xai.grok", &[window(3.0, reset)], now).expect("note");
        assert_ne!(other.id, note.id);
    }

    #[test]
    fn quota_probe_wait_is_five_minutes_only_when_the_vendor_was_never_asked() {
        use wefton_contracts::usage_records::{
            ReadAttempt, ReadAttemptStatus, UsageBinding, UsageBindingHealth, UsageReadSnapshot,
        };
        use wefton_usage::read_now::FreshRead;
        let now = std::time::UNIX_EPOCH;
        let snapshot = || UsageReadSnapshot {
            binding: UsageBinding {
                project_id: "p".into(),
                runtime_or_route_id: "openai.codex".into(),
                opaque_source_binding: "source".into(),
                pool_model_associations: Vec::new(),
                selected_at: now,
                assigned_at: None,
                statuses: Default::default(),
                agent_id: None,
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            },
            readings: Vec::new(),
            last_good_readings: Vec::new(),
            attempts: Vec::new(),
            health: UsageBindingHealth {
                project_id: "p".into(),
                opaque_source_binding: "source".into(),
                latest_attempt: ReadAttempt {
                    attempt_id: "a".into(),
                    observed_at_utc: now,
                    status: ReadAttemptStatus::Success,
                    reason: None,
                },
                last_success_at: Some(now),
                failure_episode_id: None,
            },
            history: Vec::new(),
            unknown_blocking_windows: Vec::new(),
            applicability_known: true,
            effective_check_minutes: 30,
            observed_at_utc: now,
        };
        let unknown = |cause: &str| FreshRead::Unknown {
            cause: cause.into(),
            snapshot: snapshot(),
        };
        for cause in [
            "usage_probe_running",
            "usage_probe_sign_in_running",
            "usage_probe_lock_unavailable",
        ] {
            assert_eq!(quota_probe_wait(&unknown(cause)), 5 * 60 * 1000, "{cause}");
        }
        // Asked and answered, asked and timed out, asked and misheard: 30.
        assert_eq!(
            quota_probe_wait(&FreshRead::Fresh {
                windows: Vec::new(),
                observed_at: now,
                snapshot: snapshot(),
            }),
            30 * 60 * 1000
        );
        for cause in [
            "usage_source_timed_out",
            "parse_failure",
            "usage_read_failed",
        ] {
            assert_eq!(quota_probe_wait(&unknown(cause)), 30 * 60 * 1000, "{cause}");
        }
    }
}
