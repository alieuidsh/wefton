use super::*;
struct FlightState {
    done: Mutex<bool>,
    cv: Condvar,
}

impl FlightState {
    fn new() -> Self {
        Self {
            done: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn wait_bounded(
        &self,
        timeout: Duration,
        clock: Option<&dyn wefton_execution_ports::clock::ClockPort>,
    ) {
        let mut guard = self.done.lock().expect("flight mutex");
        let elapsed = clock.map(|c| c.elapsed_origin());
        while !*guard {
            let so_far = elapsed.as_ref().map_or(Duration::ZERO, |measure| measure());
            if so_far >= timeout {
                break;
            }
            let (next_guard, result) = self
                .cv
                .wait_timeout(guard, timeout.saturating_sub(so_far))
                .expect("flight condvar");
            guard = next_guard;
            if result.timed_out() || elapsed.is_none() {
                break;
            }
        }
    }
}

type FlightMap = BTreeMap<(usize, String, String), Arc<FlightState>>;
type PreparedMap = BTreeMap<(usize, String, String, String, Option<String>), SystemTime>;
type LauncherUnavailableSet = BTreeSet<(usize, String, String)>;

static FLIGHTS: OnceLock<Mutex<FlightMap>> = OnceLock::new();
static PREPARED: OnceLock<Mutex<PreparedMap>> = OnceLock::new();
static LAUNCHER_UNAVAILABLE: OnceLock<Mutex<LauncherUnavailableSet>> = OnceLock::new();

fn owner_scope_key(owner: &PacingCompose) -> usize {
    Arc::as_ptr(&owner._services) as usize
}

fn join_or_start_flight(
    owner: &PacingCompose,
    pool_key: &str,
    generation: &str,
) -> (Arc<FlightState>, bool) {
    let key = (
        owner_scope_key(owner),
        pool_key.to_string(),
        generation.to_string(),
    );
    let mut map = FLIGHTS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("coalescer mutex");
    if let Some(existing) = map.get(&key) {
        return (existing.clone(), false);
    }
    let created = Arc::new(FlightState::new());
    map.insert(key, created.clone());
    (created, true)
}

/// Whether a read of this source is running now: a turn that gave up waiting
/// for it does not know yet how it ends.
pub(super) fn read_in_flight(owner: &PacingCompose, generation: &str) -> bool {
    let scope = owner_scope_key(owner);
    FLIGHTS.get().is_some_and(|map| {
        map.lock()
            .expect("coalescer mutex")
            .keys()
            .any(|(owner, _, source)| *owner == scope && source == generation)
    })
}

/// Stands for a read that another turn started and that has not ended, until
/// the returned closure is called.
#[cfg(test)]
pub(super) fn hold_read<'a>(owner: &'a PacingCompose, generation: &str) -> impl FnOnce() + 'a {
    let pool = "meta.muse#default".to_string();
    let source = generation.to_string();
    let (flight, leads) = join_or_start_flight(owner, &pool, &source);
    assert!(leads);
    move || finish_flight(owner, &pool, &source, &flight)
}

fn finish_flight(
    owner: &PacingCompose,
    pool_key: &str,
    generation: &str,
    flight: &Arc<FlightState>,
) {
    let key = (
        owner_scope_key(owner),
        pool_key.to_string(),
        generation.to_string(),
    );
    {
        let mut map = FLIGHTS
            .get_or_init(|| Mutex::new(BTreeMap::new()))
            .lock()
            .expect("coalescer mutex");
        if map.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, flight)) {
            map.remove(&key);
        }
    }
    let mut done = flight.done.lock().expect("flight mutex");
    *done = true;
    flight.cv.notify_all();
}

fn mark_prepared(
    owner: &PacingCompose,
    project: &str,
    runtime: &str,
    generation: &str,
    agent: Option<&str>,
    now: SystemTime,
) {
    let key = (
        owner_scope_key(owner),
        project.to_string(),
        runtime.to_string(),
        generation.to_string(),
        agent.map(str::to_string),
    );
    PREPARED
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("prepared mutex")
        .insert(key, now);
}

pub(super) fn take_prepared(
    owner: &PacingCompose,
    project: &str,
    runtime: &str,
    generation: &str,
    agent: Option<&str>,
    now: SystemTime,
) -> bool {
    let key = (
        owner_scope_key(owner),
        project.to_string(),
        runtime.to_string(),
        generation.to_string(),
        agent.map(str::to_string),
    );
    if let Some(at) = PREPARED
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("prepared mutex")
        .remove(&key)
    {
        return now
            .duration_since(at)
            .is_ok_and(|elapsed| elapsed <= Duration::from_secs(60));
    }
    false
}

fn mark_launcher_unavailable(owner: &PacingCompose, project: &str, runtime: &str) {
    let key = (
        owner_scope_key(owner),
        project.to_string(),
        runtime.to_string(),
    );
    LAUNCHER_UNAVAILABLE
        .get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .expect("launcher unavailable mutex")
        .insert(key);
}

pub(super) fn was_launcher_unavailable(
    owner: &PacingCompose,
    project: &str,
    runtime: &str,
) -> bool {
    let key = (
        owner_scope_key(owner),
        project.to_string(),
        runtime.to_string(),
    );
    LAUNCHER_UNAVAILABLE
        .get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .expect("launcher unavailable mutex")
        .remove(&key)
}

fn fnv_hex(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn acquire_flight_lock(
    state: &dyn wefton_state_ports::store::StatePorts,
    pool_hex: &str,
    timeout: Duration,
) -> Option<Box<dyn wefton_state_ports::store::AdvisoryLock>> {
    let rel = std::path::PathBuf::from(format!("budget/_pool/flight-{pool_hex}.lock"));
    let opts = wefton_state_ports::store::LockOptions {
        timeout: timeout.max(Duration::from_secs(1)),
        stale_after: Duration::from_secs(50),
    };
    match state.store().acquire_file_lock(&rel, &opts) {
        Ok(lock) => Some(lock),
        Err(_) => {
            let _ = crate::budget::ensure_pool_dir(state);
            state.store().acquire_file_lock(&rel, &opts).ok()
        }
    }
}

#[allow(dead_code)]
pub(crate) fn prepare_live_read(
    owner: &PacingCompose,
    project: &str,
    turn: Option<&wefton_contracts::usage_records::UsageTurn>,
    pool: &wefton_contracts::model_ids::SeatPool,
    timeout_ms: Option<u64>,
    now: SystemTime,
) -> Result<(), WeftonError> {
    let runtime = pool.runtime();
    let families = wefton_usage_rules::read_parse::source_families()?;
    let Some(family) = wefton_usage_rules::read_parse::select_family(&families, runtime) else {
        return Ok(());
    };
    let agent = turn.map(|turn| turn.agent_id.as_str());
    let limits = owner._services.effective_project_limits(project)?;
    let settings = resolve_usage_settings(match &limits {
        JsonValue::Object(fields) => fields.get("usage"),
        _ => None,
    })?;
    let checking_paid_use = settings.extra_spend_cents.is_some_and(|cents| cents > 0);
    // Even when pacing is bypassed, admission needs the vendor's plan limit.
    let Some(binding) = resolve_single_binding(owner, project, agent, runtime)? else {
        return Ok(());
    };
    let current_snap = owner._reads.snapshot(&binding).ok();
    if active_audit_hold(owner, project, agent, pool, "system", now)?.is_some() {
        return Ok(());
    }
    // Only default pools probe through a measured hold for early recovery.
    if !checking_paid_use
        && !wefton_usage_rules::default_pools::has_defaults(runtime)
        && let Some(snapshot) = &current_snap
        && let JsonValue::Object(fields) = &limits
    {
        let settings = resolve_usage_settings(fields.get("usage"))?;
        let reserve = f64::from(reserve_percent_for(&settings.pacing, runtime));
        if known_exhausted_hold(
            snapshot,
            project,
            runtime,
            &binding,
            &model_group::reading_seat(owner, snapshot, pool),
            reserve,
            false,
            false,
            agent,
            now,
        )
        .is_some()
        {
            return Ok(());
        }
    }
    let clock_now = owner.clock.as_ref().map(|c| c.now()).unwrap_or(now);
    // What a turn itself reported a moment ago needs no probe.
    let check_secs = current_snap
        .as_ref()
        .map_or(0, |snap| snap.effective_check_minutes.saturating_mul(60));
    let reported =
        crate::read_state::last_turn_report(&owner._state, &binding)?.is_some_and(|at| {
            clock_now
                .duration_since(at)
                .is_ok_and(|age| age.as_secs() < check_secs)
        });
    if !checking_paid_use
        && (reported || fallback::retried_beside_turns(owner, &binding, &family, clock_now))
    {
        mark_prepared(
            owner,
            project,
            runtime,
            &binding.opaque_source_binding,
            agent,
            clock_now,
        );
        return Ok(());
    }
    let reading_seat = current_snap.as_ref().map_or_else(
        || pool.clone(),
        |snap| model_group::reading_seat(owner, snap, pool),
    );
    let pool_key = authoritative_pool_key(Some(&binding), current_snap.as_ref(), &reading_seat);
    let source_generation = binding.opaque_source_binding.clone();
    let bounded_ms = match timeout_ms {
        Some(ms) if ms < 60_000 => (ms / 4).clamp(400, 45_000),
        Some(ms) => ms.clamp(400, 45_000),
        None => 45_000,
    };
    let timeout = Duration::from_millis(bounded_ms);
    let flight_key = (pool_key.clone(), source_generation.clone());
    let prev_attempt_id = current_snap
        .as_ref()
        .map(|snap| snap.health.latest_attempt.attempt_id.clone());
    let (flight, is_leader) = join_or_start_flight(owner, &flight_key.0, &flight_key.1);
    if !is_leader {
        flight.wait_bounded(timeout, owner.clock.as_deref());
        let done_now = owner.clock.as_ref().map(|c| c.now()).unwrap_or(clock_now);
        mark_prepared(owner, project, runtime, &source_generation, agent, done_now);
        return Ok(());
    }
    let pool_hex = fnv_hex(&format!("{pool_key}\0{source_generation}"));
    let _file_lock = acquire_flight_lock(owner._state.as_ref(), &pool_hex, timeout);
    let already_fresh = owner._reads.snapshot(&binding).ok().is_some_and(|after| {
        after.binding.opaque_source_binding == source_generation
            && !after.health.latest_attempt.attempt_id.is_empty()
            && after.health.latest_attempt.attempt_id != prev_attempt_id.as_deref().unwrap_or("")
    });
    if !already_fresh {
        let query_now = owner.clock.as_ref().map(|c| c.now()).unwrap_or(clock_now);
        let query_result = crate::read_query::collect_binding_for_turn(
            owner._report.query(),
            &binding,
            &family,
            timeout,
            query_now,
            turn,
        );
        if let Err(err) = &query_result
            && launcher_unavailable(err)
        {
            mark_launcher_unavailable(owner, &binding.project_id, &binding.runtime_or_route_id);
        }
    }
    drop(_file_lock);
    finish_flight(owner, &flight_key.0, &flight_key.1, &flight);
    let done_now = owner.clock.as_ref().map(|c| c.now()).unwrap_or(clock_now);
    mark_prepared(owner, project, runtime, &source_generation, agent, done_now);
    Ok(())
}

fn notice_ids(project: &str, episode: &str) -> (String, String) {
    let digest = fnv_hex(&format!("{project}\0{episode}"));
    let id = format!("degraded-notice-{digest}");
    (digest, id)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_notice_once(
    owner: &PacingCompose,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    project: &str,
    runtime: &str,
    pool_key: &str,
    episode_key: &str,
    reason: &str,
    msg: &str,
    actor: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    use std::fmt::Write;
    use wefton_state_ports::leader_inbox::{self, Notice};
    use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord};
    let episode_key = episode_key.to_owned();
    let msg = msg.to_owned();
    let (digest_hex, id) = notice_ids(project, &episode_key);
    let mut key_hex = String::with_capacity(digest_hex.len() * 2 + 18);
    for byte in format!("degraded:{digest_hex}").bytes() {
        let _ = write!(&mut key_hex, "{byte:02x}");
    }
    let outbox_key = format!("audit.obligation/{key_hex}");
    let store = owner._state.project_store(project)?;
    if store.get("budget_reservations", &id)?.is_some() {
        return Ok(());
    }
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String("notice".into())),
        ("projectId".into(), JsonValue::String(project.into())),
        ("runtimePluginId".into(), JsonValue::String(runtime.into())),
        ("poolKey".into(), JsonValue::String(pool_key.into())),
        ("episodeKey".into(), JsonValue::String(episode_key.clone())),
        ("reason".into(), JsonValue::String(reason.into())),
        (
            "ts".into(),
            JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(now)),
        ),
        ("message".into(), JsonValue::String(msg.clone())),
    ]);
    let held = wefton_foundation::redact::held_value_registry();
    let obligation_data = JsonValue::Object(BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(outbox_key.clone())),
        ("runtime".into(), JsonValue::String(runtime.into())),
        ("pool".into(), JsonValue::String(pool_key.into())),
        ("episode".into(), JsonValue::String(episode_key)),
        ("reason".into(), JsonValue::String(reason.into())),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "usage.degraded_fallback",
        &JsonValue::String(project.into()),
        &JsonValue::Null,
        &obligation_data,
        &held,
    )?;
    let tail = owner._state.audit().read_tail(1, &mut |_| {})?;
    let after_seq = tail.last().map_or(0, |row| row.seq);
    let in_leader_inbox = reason == "usage_unreadable_uncapped";
    for attempt in 1..=8 {
        let mut changes = vec![AuditedChange::Insert {
            collection: "budget_reservations".into(),
            record: InsertRecord {
                id: id.clone(),
                fields: fields.clone(),
            },
        }];
        if in_leader_inbox {
            changes.push(leader_inbox::enqueue(
                store,
                project,
                Notice {
                    id: id.clone(),
                    kind: reason.into(),
                    agent: actor.into(),
                    text: msg.clone(),
                    at_ms: millis(now),
                },
            )?);
        }
        match store.commit_audited(
            &changes,
            &[AuditObligation {
                key: outbox_key.clone(),
                after_seq,
                event: event.clone(),
            }],
        ) {
            Ok(_) => break,
            Err(err) if err.code == ErrorCode::Conflict => {
                if store.get("budget_reservations", &id)?.is_some() {
                    return Ok(());
                }
                if !in_leader_inbox || attempt == 8 {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        }
    }
    if let (Some(barrier), Some(clock)) = (&owner.audit_barrier, &owner.clock) {
        let elapsed = clock.elapsed_origin();
        let mut budget = wefton_state_ports::audit::AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 3,
            max_steps: 10,
            max_elapsed: Duration::from_secs(1),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let _ = wefton_state_ports::audit::relay_audit_obligations(
            owner._state.as_ref(),
            barrier,
            Some(project),
            &held,
            &mut budget,
            elapsed.as_ref(),
        );
    }
    if reason != "usage_turns_near_limit"
        && !in_leader_inbox
        && let Ok(Some(leader)) = owner._services.current_leader(project)
    {
        let body = BTreeMap::from([
            ("text".to_string(), JsonValue::String(msg)),
            ("reason".to_string(), JsonValue::String(reason.into())),
            ("pool".to_string(), JsonValue::String(pool_key.to_string())),
        ]);
        let messages = owner._messages.clone();
        let input = wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: project.to_string(),
            from: actor.to_string(),
            to: leader,
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body,
            idempotency_key: format!("degraded-msg-{digest_hex}"),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        };
        // Message delivery takes the project-local P. Admission still owns
        // the global P until its caller has persisted the turn context.
        lock.on_release(move || {
            let _ = messages.send(&input);
        });
    }
    Ok(())
}

/// Address the project leader of record, even between leases. The sender
/// must be the admitted seat (a principal string is not a roster id).
pub(super) fn deliver_limit_notice(
    owner: &PacingCompose,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    project: &str,
    agent: &str,
    episode: &str,
    warning: String,
) -> Result<(), WeftonError> {
    let store = owner._state.project_store(project)?;
    let (digest, notice) = notice_ids(project, episode);
    let Some(leader) = wefton_state_ports::leader_inbox::leader_of_record(store, project)? else {
        return Ok(());
    };
    // One warning per recipient, including after a leadership transfer.
    let id = format!("degraded-msg-{}", fnv_hex(&format!("{digest}\0{leader}")));
    if store.get("budget_reservations", &notice)?.is_none()
        || store.get("messages", &id)?.is_some()
        || store.get("messages-archive", &id)?.is_some()
    {
        return Ok(());
    }
    let input = wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: project.into(),
        from: agent.into(),
        to: leader,
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: BTreeMap::from([
            ("kind".into(), JsonValue::String("usage_alert".into())),
            (
                "reason".into(),
                JsonValue::String("usage_turns_near_limit".into()),
            ),
            ("text".into(), JsonValue::String(warning)),
        ]),
        idempotency_key: id.clone(),
        message_id: Some(id),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        context_policy: None,
    };
    let messages = owner._messages.clone();
    // The message transaction owns the project-local lock. Its stable key
    // collapses concurrent attempts even after the normal message window.
    lock.on_release(move || {
        let _ = wefton_feature_ports::notice_policy::send_addressed_user_notice(
            messages.as_ref(),
            &input,
        );
    });
    Ok(())
}
