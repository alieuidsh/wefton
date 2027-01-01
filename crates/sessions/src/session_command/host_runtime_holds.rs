use super::*;
use crate::runtime_pool_holds::{covering_hold, quota_rows};
use wefton_contracts::model_ids::SeatPool;
use wefton_contracts::vendor_fault::{QuotaDeadline, QuotaLimit, quota_limits, window_binds_model};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::launch_judge::SeatAccount;
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::usage::UsageService;
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
use wefton_usage::api_route;
use wefton_usage::runtime_holds::{self, HoldKey, HoldKind};

/// Read the seat and the last turn on the account through the project store.
pub(super) fn seat_pool_for(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    launch: &SeatPool,
) -> Result<SeatPool, WeftonError> {
    let store = coordinator._store.project_store(project)?;
    let row = coordinator._services.get_agent(agent)?;
    let stored = match &row {
        JsonValue::Object(fields) => match fields.get("modelId") {
            Some(JsonValue::String(model)) => Some(model.as_str()),
            _ => None,
        },
        _ => None,
    };
    wefton_feature_ports::launch_judge::seat_pool(
        store,
        agent,
        launch.runtime(),
        SeatAccount::Exact(launch.account()),
        launch.model().or(stored),
    )
}

fn now_ms(coordinator: &SessionCoordinator) -> Result<u64, WeftonError> {
    let duration = coordinator
        ._clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| {
            turn_context_error(ErrorCode::IntegrityFailure, "runtime_hold_clock_invalid")
        })?;
    Ok(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}
fn with_relay<T>(
    coordinator: &SessionCoordinator,
    f: impl FnOnce(&mut dyn FnMut() -> Result<(), WeftonError>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let barrier = coordinator._data_dir.join("locks/audit-obligations.lock");
    let elapsed = coordinator._clock.elapsed_origin();
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    f(&mut || {
        relay_audit_obligations(
            coordinator._store.as_ref(),
            &barrier,
            None,
            &coordinator._held,
            &mut budget,
            elapsed.as_ref(),
        )
    })
}
fn admit(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    pool: &SeatPool,
    refresh: bool,
) -> Result<(), WeftonError> {
    let now = now_ms(coordinator)?;
    let result = with_relay(coordinator, |relay| {
        crate::runtime_pool_holds::admit(coordinator._store.store(), pool, now, relay)
    });
    if result.as_ref().is_err_and(measured_plan_refusal)
        && coordinator._services.extra_plan_headroom(
            project,
            Some(agent),
            pool,
            refresh,
            coordinator._clock.now(),
        )?
    {
        return with_relay(coordinator, |relay| {
            crate::runtime_pool_holds::admit_for_plan(
                coordinator._store.store(),
                pool,
                now,
                true,
                relay,
            )
        });
    }
    result
}

fn measured_plan_refusal(error: &WeftonError) -> bool {
    error.details.get("quota_measured") == Some(&JsonValue::Bool(true))
}

pub(super) fn before_prompt(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    pool: &SeatPool,
) -> Result<(), WeftonError> {
    let store = coordinator._store.store();
    let now = now_ms(coordinator)?;
    // Rate waits control admission and continuation. Only quota can
    // stop an already admitted send.
    let quota = |hold: &runtime_holds::RuntimeHold| matches!(hold.kind, HoldKind::Quota { .. });
    let mut hold = covering_hold(store, pool, now, quota)?;
    if hold
        .as_ref()
        .is_some_and(|h| h.reason == runtime_holds::MEASURED_PLAN_LIMIT)
        && coordinator._services.extra_plan_headroom(
            project,
            Some(agent),
            pool,
            false,
            coordinator._clock.now(),
        )?
    {
        hold = covering_hold(store, pool, now, |h| {
            quota(h) && h.reason != runtime_holds::MEASURED_PLAN_LIMIT
        })?;
    }
    crate::runtime_pool_holds::judge_hold(hold).map_err(|mut error| {
        enrich_quota_error(&mut error);
        error
    })
}

pub(super) fn rest_trial(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    pool: &SeatPool,
) -> Result<Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>, WeftonError> {
    admit(coordinator, project, agent, pool, false)?;
    Ok(None)
}

/// The API route a turn runs on, when it runs on one.
fn api_route<'a>(pool: &str, model: Option<&'a str>) -> Option<&'a str> {
    model.filter(|name| pool == api_route::RUNTIME && !name.is_empty())
}

/// The route's one answer, written into its hold; an error while it waits.
fn refresh_route(
    coordinator: &SessionCoordinator,
    route: &str,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let store = coordinator._store.store();
    match api_route::refresh_hold(store, route, now, relay)? {
        api_route::Answer::WaitDay { until, spent } => {
            Err(api_route::wait_error(route, until, &spent))
        }
        _ => Ok(()),
    }
}

/// One agent's turn on a route ended at the turn limit: it waits for a raise.
fn stopped_turn(
    coordinator: &SessionCoordinator,
    project: Option<&str>,
    agent: &str,
    pool: &str,
    model: Option<&str>,
) -> Result<(), WeftonError> {
    let (Some(route), Some(project)) = (api_route(pool, model), project) else {
        return Ok(());
    };
    match api_route::turn_stop_of(coordinator._store.store(), project, agent, route)? {
        Some(stop) => Err(api_route::stop_error(&stop)),
        None => Ok(()),
    }
}

/// Tell the leader what is due about the route. A message that fails is due
/// again: at the next turn, and in every round of the runner.
fn notify_route_use(coordinator: &SessionCoordinator, project: &str, agent: &str, route: &str) {
    let teller = api_route::Teller {
        project: project.to_owned(),
        agent: agent.to_owned(),
    };
    let sent = now_ms(coordinator).and_then(|now| {
        crate::route_notices::tell_of_route(
            coordinator._store.as_ref(),
            &coordinator._services,
            &teller,
            route,
            now / 1_000,
        )
    });
    if let Err(error) = sent {
        wefton_foundation::eprintln_clean!("api_route_notice_not_sent: {}", error.message);
    }
}

/// The end of a turn on an API route. One that found nothing left becomes the
/// same refusal as before the turn, so its message goes back to the queue.
fn after_route_turn(
    coordinator: &SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    route: &str,
    message: &str,
    result: &Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
) -> Result<Option<WeftonError>, WeftonError> {
    use wefton_contracts::turn_contract::{
        API_ROUTE_BEGAN, API_ROUTE_DAY_LIMIT, API_ROUTE_TURN_LIMIT, RouteBusy,
    };
    notify_route_use(coordinator, &key.project_id, &key.agent_id, route);
    let who = api_route::Teller {
        project: key.project_id.clone(),
        agent: key.agent_id.clone(),
    };
    let store = coordinator._store.store();
    let reason = match result {
        Ok(turn) => turn.reason.as_deref().unwrap_or_default(),
        Err(_) => {
            if let Err(error) = api_route::clear_wait(store, &who, route) {
                wefton_foundation::eprintln_clean!("api_route_wait_not_cleared: {}", error.message);
            }
            return Ok(None);
        }
    };
    let reason = match reason.strip_prefix(API_ROUTE_BEGAN) {
        Some(reason) => {
            // Before the message goes back: its next turn goes on from here.
            super::turn_context::mark_cut_off(
                coordinator._store.project_store(&key.project_id)?,
                message,
            )?;
            reason
        }
        None => reason,
    };
    let now = now_ms(coordinator)?;
    if let Some(busy) = RouteBusy::of_reason(reason) {
        // The next turn goes on after this unfinished one: it starts with
        // the same lead as after a cut-off, true however the wait began.
        super::turn_context::mark_cut_off(
            coordinator._store.project_store(&key.project_id)?,
            message,
        )?;
        let wait = with_relay(coordinator, |relay| {
            api_route::begin_wait(store, &who, route, message, &busy, now, relay)
        })?;
        let ports = coordinator._store.as_ref();
        if let Err(error) =
            crate::route_notices::tell_of_busy(ports, &coordinator._services, &who, &wait)
        {
            // Due again when the route is asked the next time.
            wefton_foundation::eprintln_clean!("api_route_notice_not_sent: {}", error.message);
        }
        return Ok(Some(wait.error()));
    }
    with_relay(coordinator, |relay| {
        api_route::end_wait(store, &who, route, relay)
    })?;
    let error = if reason == API_ROUTE_DAY_LIMIT {
        let answered = with_relay(coordinator, |relay| {
            refresh_route(coordinator, route, now, relay)
        });
        match answered {
            Err(error) if is_held(&error) => error,
            Err(error) => return Err(error),
            // Raised in the meantime: the message goes back and starts again.
            Ok(()) => api_route::wait_error(route, now / 1_000, &[]),
        }
    } else if let Some(limit) = reason
        .strip_prefix(API_ROUTE_TURN_LIMIT)
        .and_then(|limit| limit.parse().ok())
    {
        let stop = api_route::TurnStop {
            project: key.project_id.clone(),
            agent: key.agent_id.clone(),
            route: route.to_owned(),
            limit,
            at: now / 1_000,
        };
        api_route::stop_turn(coordinator._store.store(), &stop)?;
        api_route::stop_error(&stop)
    } else {
        return Ok(None);
    };
    let _ = notify_hold(
        coordinator,
        &key.project_id,
        &key.agent_id,
        &key.runtime_plugin_id,
        &error,
    );
    Ok(Some(error))
}

fn enrich_quota_error(error: &mut WeftonError) {
    if matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "runtime_quota_held")
    {
        if let Some(at) = error.details.get("next_eligible_ms").cloned() {
            error.details.insert(QUOTA_RESET_AT_MS_DETAIL.into(), at);
        }
        describe_quota(error);
    }
}

pub(super) fn peek_admit_agent(
    coordinator: &SessionCoordinator,
    project: Option<&str>,
    agent: &str,
    pool: &str,
    model: Option<&str>,
    ignore_quota: bool,
    refresh_paid: bool,
) -> Result<(), WeftonError> {
    stopped_turn(coordinator, project, agent, pool, model)?;
    let now = now_ms(coordinator)?;
    let store = coordinator._store.store();
    let mut skip_day_hold = false;
    if let Some(route) = api_route(pool, model) {
        match api_route::answer(store, route, now / 1_000)? {
            api_route::Answer::WaitDay { until, spent } if !ignore_quota => {
                let mut err = api_route::wait_error(route, until, &spent);
                enrich_quota_error(&mut err);
                return Err(err);
            }
            _ => skip_day_hold = true,
        }
    }
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let seat = SeatPool::new(pool, None, model, None);
    // Check both the model's own group and the account group.
    let key = wefton_usage::runtime_holds::HoldKey::new(pool, &seat.model_group(&catalog))?;
    let peek = |paid_headroom| {
        crate::runtime_pool_holds::peek_for_plan(
            store,
            &key,
            now,
            ignore_quota && api_route(pool, model).is_some(),
            skip_day_hold,
            paid_headroom,
        )
    };
    let result = peek(false);
    let result = if result.as_ref().is_err_and(measured_plan_refusal)
        && let Some(project) = project
        && coordinator._services.extra_plan_headroom(
            project,
            Some(agent),
            &seat,
            refresh_paid,
            coordinator._clock.now(),
        )? {
        peek(true)
    } else {
        result
    };
    if let Err(mut error) = result {
        enrich_quota_error(&mut error);
        return Err(error);
    }
    Ok(())
}

pub(super) fn admit_agent(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    pool: &SeatPool,
    launch_model: Option<&str>,
) -> Result<(), WeftonError> {
    let runtime = pool.runtime();
    // Route budgets address the explicit route selected for the launch.
    let admitted =
        stopped_turn(coordinator, Some(project), agent, runtime, launch_model).and_then(|()| {
            match api_route(runtime, launch_model) {
                Some(route) => with_relay(coordinator, |relay| {
                    refresh_route(coordinator, route, now_ms(coordinator)?, relay)
                })
                .and_then(|()| {
                    admit(
                        coordinator,
                        project,
                        agent,
                        &SeatPool::new(runtime, None, Some(route), None),
                        false,
                    )
                }),
                None => admit(coordinator, project, agent, pool, true),
            }
        });
    if let Some(route) = api_route(runtime, launch_model) {
        notify_route_use(coordinator, project, agent, route);
    }
    let mut error = match admitted {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "runtime_quota_held")
    {
        enrich_quota_error(&mut error);
        // A measured window remains a turn-admission refusal on later
        // attempts, even when the durable row answers before the ledger.
        if measured_plan_refusal(&error) {
            error
                .details
                .insert("reason".into(), JsonValue::String("turn_quota_held".into()));
            error.details.insert(
                QUOTA_SOURCE_DETAIL.into(),
                JsonValue::String("reading".into()),
            );
        }
        // A previous host can have stopped after storing the hold but before
        // delivering it. The project message is the durable delivery record.
        if error.details.get("quota_reset_unreported") != Some(&JsonValue::Bool(true)) {
            let _ = notify_hold(coordinator, project, agent, runtime, &error);
        }
    }
    Err(error)
}

fn describe_quota(error: &mut WeftonError) {
    // A route names its own limit, command and time.
    if matches!(error.details.get("window"), Some(JsonValue::String(window)) if window == "api-route")
    {
        return;
    }
    let (Some(JsonValue::String(pool)), Some(JsonValue::String(group))) =
        (error.details.get("pool"), error.details.get("quota_group"))
    else {
        return;
    };
    let reset = quota_reset_at_ms(error)
        .and_then(|ms| std::time::UNIX_EPOCH.checked_add(Duration::from_millis(ms)));
    let provisional = error.details.get("quota_reset_unreported") == Some(&JsonValue::Bool(true));
    let shown = if group == "default" {
        match error.details.get("model") {
            Some(JsonValue::String(model)) if !model.is_empty() => model.as_str(),
            _ => group,
        }
    } else {
        group
    };
    error.message =
        wefton_usage::default_pools::exhaustion_text(pool, shown, reset.filter(|_| !provisional));
    if provisional && let Some(retry) = reset {
        let time = wefton_usage_rules::present::quota_utc_timestamp(retry);
        error
            .message
            .push_str(&format!(" Next check at {time}. / 下次查詢於 {time}。"));
    }
}

/// Deliver the exhaustion notice for one (vendor, reset) episode to the
/// leader as a durable envelope on the product message path. Sends only while
/// the episode row is unconfirmed; the envelope's idempotency key is stable
/// for the episode, so a crash between the send and its confirmation makes
/// the next exhausted turn send again and the message layer deduplicates it:
/// the leader sees the notice exactly once. A failed send (or no leader to
/// notify) leaves the row unconfirmed so a later turn retries; the exhaustion
/// error itself still reaches the caller through the admission return.
fn deliver_exhaustion_notice(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    vendor: &str,
    earliest_reset: Option<u64>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};

    if crate::runtime_account_failover::notice_confirmed(
        coordinator._store.store(),
        vendor,
        earliest_reset,
    )? {
        return Ok(());
    }
    let project_store = coordinator._store.project_store(project_id)?;
    let recorded = wefton_state_ports::leader_inbox::leader_of_record(project_store, project_id)?;
    let live = coordinator._services.current_leader(project_id)?;
    let Some(leader) = recorded.or(live) else {
        return Ok(());
    };
    coordinator._services.send(&EnvelopeInput {
        project_id: project_id.into(),
        from: agent_id.into(),
        to: leader,
        message_type: MessageType::Info,
        body: crate::runtime_account_failover::exhaustion_notice_body(vendor, earliest_reset),
        idempotency_key: crate::runtime_account_failover::exhaustion_notice_key(
            vendor,
            earliest_reset,
        ),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })?;
    let _ = crate::runtime_account_failover::confirm_notice_delivery(
        coordinator._store.store(),
        vendor,
        earliest_reset,
        relay,
    );
    Ok(())
}

/// Failover admission for a NEW turn: pick the first account of the same
/// vendor with headroom, pin it per turn, record one move-over audit naming
/// both labels, or return an exhaustion error naming the earliest reset.
/// Vendors without a pool fall back to the legacy single-pool check.
pub(super) fn admit_with_failover(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    launch: &SeatPool,
    turn_id: &str,
    actor: &str,
) -> Result<(wefton_usage::vendor_accounts::VendorAccount, SeatPool), WeftonError> {
    let now = now_ms(coordinator)?;
    let vendor = launch.runtime();
    let outcome =
        with_relay(
            coordinator,
            |relay| match crate::runtime_account_failover::admit_new_turn(
                coordinator._store.store(),
                launch,
                |label| seat_pool_for(coordinator, project_id, agent_id, &launch.on_account(label)),
                turn_id,
                actor,
                now,
                relay,
                coordinator._held.as_ref(),
            ) {
                Ok(account) => Ok(Some(account)),
                Err(crate::runtime_account_failover::FailoverError::NoPool) => Ok(None),
                Err(crate::runtime_account_failover::FailoverError::Store(error)) => Err(error),
                Err(crate::runtime_account_failover::FailoverError::Exhausted {
                    earliest_reset,
                }) => {
                    // The notice is a durable leader envelope, never stderr:
                    // a delivery failure must not mask the exhaustion outcome,
                    // and the next exhausted turn retries while unconfirmed.
                    let _ = deliver_exhaustion_notice(
                        coordinator,
                        project_id,
                        agent_id,
                        vendor,
                        earliest_reset,
                        relay,
                    );
                    Err(crate::runtime_account_failover::exhaustion_error(
                        vendor,
                        earliest_reset,
                    ))
                }
            },
        )?;
    if let Some(account) = outcome {
        return Ok(account);
    }
    Err(turn_context_error(
        ErrorCode::IntegrityFailure,
        "runtime_account_unavailable",
    ))
}
/// Detail key carrying the usage ledger's reset instant (absolute epoch
/// millis) on a `turn_quota_held` refusal. Written by admission when the
/// ledger reports quota-held, read back by the failover retry loop so the
/// per-account hold preserves the actual ledger reset.
pub(super) const QUOTA_RESET_AT_MS_DETAIL: &str = "reset_at_ms";

/// The backoff cap in minutes when the project sets no
/// `runner.rate_limit_backoff_max_minutes`.
pub const RATE_LIMIT_BACKOFF_MAX_MINUTES_DEFAULT: u64 = 1440;

/// Maximum backoff applied to a rate-limited runtime in this project.
pub fn rate_limit_backoff_minutes(limits: &JsonValue) -> u64 {
    match limits {
        JsonValue::Object(root) => match root.get("runner") {
            Some(JsonValue::Object(runner)) => {
                match runner.get("rate_limit_backoff_max_minutes") {
                    Some(JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(n),
                    )) if *n > 0 => *n,
                    Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(
                        n,
                    ))) if *n > 0 => *n as u64,
                    _ => RATE_LIMIT_BACKOFF_MAX_MINUTES_DEFAULT,
                }
            }
            _ => RATE_LIMIT_BACKOFF_MAX_MINUTES_DEFAULT,
        },
        _ => RATE_LIMIT_BACKOFF_MAX_MINUTES_DEFAULT,
    }
}

/// Convert a usage-ledger reset instant to absolute epoch millis. Returns
/// `None` for a missing instant or one that predates the epoch, in which case
/// callers fall back to their default.
pub(super) fn ledger_reset_at_ms(resets_at: Option<std::time::SystemTime>) -> Option<u64> {
    resets_at
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

/// Attach the ledger's reset instant to a `turn_quota_held` refusal so the
/// failover retry loop can preserve it instead of estimating. Refusals that
/// name no usable instant are returned unchanged.
pub(super) fn with_ledger_reset(
    mut error: WeftonError,
    resets_at: Option<std::time::SystemTime>,
) -> WeftonError {
    if let Some(at) = ledger_reset_at_ms(resets_at) {
        let number = wefton_foundation::core_error::JsonNumber::Unsigned(at);
        error
            .details
            .insert(QUOTA_RESET_AT_MS_DETAIL.into(), JsonValue::Number(number));
    }
    error
}

/// Read the ledger reset instant preserved on a `turn_quota_held` refusal.
/// Returns `None` when the refusal names none (or a non-instant value), in
/// which case the caller falls back to a short hold.
pub(super) fn quota_reset_at_ms(error: &WeftonError) -> Option<u64> {
    let number = match error.details.get(QUOTA_RESET_AT_MS_DETAIL) {
        Some(JsonValue::Number(number)) => number,
        _ => return None,
    };
    match number {
        wefton_foundation::core_error::JsonNumber::Unsigned(at) => Some(*at),
        wefton_foundation::core_error::JsonNumber::Signed(at) if *at >= 0 => Some(*at as u64),
        _ => None,
    }
}

/// Record a quota hold for one failover account after the usage ledger
/// reports at-cap for it, preserving the ledger's reset instant. The next
/// retry with the same turn id then moves to the following account with
/// headroom, and the exhaustion notice reports the actual earliest reset.
/// A reset that already passed expires immediately so the ledger re-decides
/// on the next attempt; an unknown reset falls back to a short hold.
/// The window of a hold that a person's daily turn count put on a pool.
pub(super) const DAILY_COUNT: &str = "turns_today";

/// Takes away the account holds a daily count recorded. Such a hold is only
/// there so that another account takes over; whether one is still due is asked
/// of the present setting at every turn, never of the day it was written.
pub(super) fn release_daily_count_holds(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    launch: &SeatPool,
) -> Result<(), WeftonError> {
    let now = now_ms(coordinator)?;
    let store = coordinator._store.store();
    for account in wefton_usage::vendor_accounts::ordered(store, launch.runtime())? {
        let pool = seat_pool_for(
            coordinator,
            project,
            agent,
            &launch.on_account(&account.label),
        )?;
        with_relay(coordinator, |relay| {
            wefton_usage::runtime_holds::clear_daily_count(store, &pool, DAILY_COUNT, now, relay)
        })?;
    }
    Ok(())
}

pub(super) fn record_measured_hold(
    coordinator: &SessionCoordinator,
    pool: &SeatPool,
    refusal: &WeftonError,
    reason: &str,
) -> Result<(), WeftonError> {
    let now = now_ms(coordinator)?;
    let store = coordinator._store.store();
    let mut rows = Vec::new();
    let mut add = |details: &BTreeMap<String, JsonValue>| -> Result<(), WeftonError> {
        let scope = match details.get("model_scope") {
            Some(JsonValue::String(scope)) => Some(scope.as_str()),
            _ => None,
        };
        let reset = match details.get(QUOTA_RESET_AT_MS_DETAIL) {
            Some(JsonValue::Number(n)) => n.as_u64(),
            _ => None,
        };
        let mut push = |seat: &SeatPool, width| -> Result<(), WeftonError> {
            let key = HoldKey::of_quota_seat(store, seat, width)?;
            rows.push(crate::runtime_pool_holds::quota_hold(
                key, now, reset, reason,
            ));
            Ok(())
        };
        let shared =
            wefton_contracts::runtime_start::quota_pool(pool.runtime(), pool.model()).is_some();
        if scope.is_none() {
            if reason != DAILY_COUNT && !shared {
                push(
                    &SeatPool::new(pool.runtime(), pool.account(), None, None),
                    QuotaLimit::Account,
                )?;
            } else {
                push(pool, QuotaLimit::Account)?;
            }
        } else {
            for name in wefton_contracts::model_ids::scope_models(scope) {
                push(&pool.with_report(Some(name)), QuotaLimit::Side)?;
            }
        }
        Ok(())
    };
    if let Some(JsonValue::Array(limits)) = refusal.details.get("quota_limits") {
        for limit in limits {
            if let JsonValue::Object(details) = limit {
                add(details)?;
            }
        }
    } else {
        add(&refusal.details)?;
    }
    with_relay(coordinator, |relay| {
        runtime_holds::set_batch(store, rows, "system", None, None, relay)
    })?;
    Ok(())
}

pub(super) fn is_held(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(
            error.details.get("reason"),
            Some(JsonValue::String(reason))
                if matches!(reason.as_str(), "runtime_quota_held" | "runtime_rate_held")
                    || (reason == "turn_quota_held" && measured_plan_refusal(error))
        )
}

/// Detail key carrying the ledger's source of knowledge on a
/// `turn_quota_held` refusal: `refusal` (a recorded vendor refusal),
/// `reading` (a usage reading at the plan limit) or `counted` (a
/// person's own daily turn count). Written by [`ledger_refusal`];
/// [`ledger_hold_reason`] reads it back so the recorded hold reason
/// follows the source, never a guess from the shape of the error.
pub(super) const QUOTA_SOURCE_DETAIL: &str = "quota_source";

/// The hold reason the ledger's source of knowledge calls for: a
/// recorded refusal is `quota` (it holds with paid room); only a
/// reading of usage is `measured_plan_limit`. Daily counts keep their
/// own reason through the caller's window check.
pub(super) fn ledger_hold_reason(refusal: &WeftonError) -> &str {
    match refusal.details.get(QUOTA_SOURCE_DETAIL) {
        Some(JsonValue::String(source)) if source == "reading" => {
            wefton_usage::runtime_holds::MEASURED_PLAN_LIMIT
        }
        _ => "quota",
    }
}

pub(super) fn ledger_refusal(
    error: WeftonError,
    hold: &wefton_feature_ports::usage::QuotaHold,
) -> WeftonError {
    let mut error = with_ledger_details(error, hold);
    error.message = hold.hint.clone();
    error
}

/// Preserve the same quota evidence when a caller supplies its own display text.
pub(crate) fn with_ledger_details(
    error: WeftonError,
    hold: &wefton_feature_ports::usage::QuotaHold,
) -> WeftonError {
    use wefton_feature_ports::usage::QuotaHoldSource;
    let mut error = with_ledger_reset(error, hold.resets_at);
    error
        .details
        .insert("exhausted".into(), JsonValue::Bool(hold.exhausted));
    error
        .details
        .insert("pool".into(), JsonValue::String(hold.pool.clone()));
    error
        .details
        .insert("window".into(), JsonValue::String(hold.window.clone()));
    error.details.insert(
        "quota_group".into(),
        JsonValue::String(hold.quota_group.label()),
    );
    error.details.insert(
        QUOTA_SOURCE_DETAIL.into(),
        JsonValue::String(
            match hold.source {
                QuotaHoldSource::Reading => "reading",
                QuotaHoldSource::Refusal => "refusal",
                QuotaHoldSource::Counted => "counted",
            }
            .into(),
        ),
    );
    if let Some(scope) = &hold.quota_group.model_scope {
        error
            .details
            .insert("model_scope".into(), JsonValue::String(scope.clone()));
    }
    if hold.limits.len() > 1 {
        let limits = hold
            .limits
            .iter()
            .map(|limit| {
                let mut fields = BTreeMap::new();
                if let Some(scope) = &limit.model_scope {
                    fields.insert("model_scope".into(), JsonValue::String(scope.clone()));
                }
                if let Some(at) = ledger_reset_at_ms(limit.resets_at) {
                    fields.insert(
                        QUOTA_RESET_AT_MS_DETAIL.into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at)),
                    );
                }
                JsonValue::Object(fields)
            })
            .collect();
        error
            .details
            .insert("quota_limits".into(), JsonValue::Array(limits));
    }
    error
}

// Send outside the project admission lock. The project message store enforces
// one envelope per cause, even across agents, processes and host restarts.
pub(super) fn notify_hold(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    runtime: &str,
    error: &WeftonError,
) -> Result<(), WeftonError> {
    crate::route_notices::tell_of_hold(
        coordinator._store.as_ref(),
        &coordinator._services,
        &api_route::Teller {
            project: project.to_owned(),
            agent: agent.to_owned(),
        },
        runtime,
        error,
        quota_reset_at_ms(error),
    )
    .map(|_| ())
}

pub(super) fn turn_pool(
    coordinator: &SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn_id: &str,
) -> Result<SeatPool, WeftonError> {
    let selection =
        crate::runtime_account_failover::get_selection(coordinator._store.store(), turn_id)?
            .filter(|selection| selection.vendor == key.runtime_plugin_id);
    let store = coordinator._store.project_store(&key.project_id)?;
    let seat = store.get("agents", &key.agent_id)?;
    let stored = seat
        .as_ref()
        .and_then(|row| match row.fields.get("modelId") {
            Some(JsonValue::String(model)) => Some(model.as_str()),
            _ => None,
        });
    wefton_feature_ports::launch_judge::seat_pool(
        store,
        &key.agent_id,
        &key.runtime_plugin_id,
        SeatAccount::Exact(
            selection
                .as_ref()
                .map(|selection| selection.account_label.as_str()),
        ),
        key.model.as_deref().or(stored),
    )
}

/// Publish the refusal before cleanup or a live read can block a second
/// seat. The turn checkpoint is already durable, and replay uses this id.
pub(super) fn publish_turn_quota(
    coordinator: &SessionCoordinator,
    turn_id: &str,
    pool: &SeatPool,
    turn: &wefton_contracts::turn_contract::TurnResult,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    use wefton_contracts::turn_contract::FailureClass;
    if turn.failure_class != Some(FailureClass::QuotaExhausted) || turn.ok {
        return Ok(());
    }
    let pool = pool.with_report(turn.usage.as_ref().and_then(|usage| usage.model.as_deref()));
    let limits = refusal_limits(turn, &pool, now);
    publish_limits(
        coordinator,
        &pool,
        super::stall_dispatch::epoch_ms(now),
        turn_id,
        &limits,
        None,
    )
}

fn refusal_limits(
    turn: &wefton_contracts::turn_contract::TurnResult,
    pool: &SeatPool,
    now: std::time::SystemTime,
) -> Vec<QuotaDeadline> {
    // The fresh reader has already resolved aliases and model families.
    quota_limits(&turn.quota_windows, now, true, |window| {
        turn.reason.as_deref() == Some("fresh_quota_exhausted")
            || window_binds_model(window, pool.model())
    })
}

fn publish_limits(
    coordinator: &SessionCoordinator,
    pool: &SeatPool,
    at: u64,
    turn: &str,
    limits: &[QuotaDeadline],
    provisional: Option<&HoldKey>,
) -> Result<(), WeftonError> {
    let store = coordinator._store.store();
    let rows = quota_rows(store, pool, at, limits, None)?;
    with_relay(coordinator, |relay| {
        runtime_holds::set_batch(store, rows, "system", Some(turn), provisional, relay)
    })?;
    Ok(())
}

pub(super) fn close_for_quota_read(
    result: &Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
    pool: &SeatPool,
    now: std::time::SystemTime,
) -> bool {
    use wefton_contracts::turn_contract::{FailureClass, TurnStatus};
    match result {
        Ok(turn) if turn.status == TurnStatus::Failed => match turn.failure_class {
            None | Some(FailureClass::Unknown) => true,
            Some(FailureClass::RateLimited) => turn.failure_retry_after_ms.is_none(),
            Some(FailureClass::QuotaExhausted) => {
                let pool = pool.with_report(crate::runtime_pool_holds::reported_model(result));
                refusal_limits(turn, &pool, now)
                    .iter()
                    .any(|limit| limit.resets_at.is_none())
            }
            _ => false,
        },
        Err(error) => {
            error.details.get("reason") == Some(&JsonValue::String("json_rpc_error".into()))
        }
        _ => false,
    }
}

pub(super) fn short_answer(result: &wefton_contracts::turn_contract::TurnResult) -> bool {
    use wefton_contracts::turn_contract::TurnStatus;
    result.ok
        && result.status == TurnStatus::Completed
        && result.refusals.is_empty()
        && result.duration_ms <= 12_000
        && result.reply.as_deref().is_some_and(|reply| {
            let reply = reply.trim();
            !reply.is_empty()
                && reply.chars().take(241).count() <= 240
                && reply.lines().take(3).count() <= 2
        })
}

pub(super) fn check_short_answer(
    coordinator: &SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    pool: &SeatPool,
    result: &mut wefton_contracts::turn_contract::TurnResult,
) {
    use wefton_contracts::turn_contract::{FailureClass, TurnStatus};
    let pool = pool.with_report(
        result
            .usage
            .as_ref()
            .and_then(|usage| usage.model.as_deref()),
    );
    let now = coordinator._clock.now();
    let Ok(Some(hold)) = coordinator._services.fresh_quota_exhausted(
        &key.project_id,
        Some(&key.agent_id),
        &pool,
        Some(&result.turn_id),
        now,
    ) else {
        return;
    };
    result.ok = false;
    result.status = TurnStatus::Failed;
    result.failure_class = Some(FailureClass::QuotaExhausted);
    result.reason = Some("fresh_quota_exhausted".into());
    result.reply = None;
    result.quota_windows = hold
        .limits
        .into_iter()
        .map(|limit| limit.sample(now))
        .collect();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_failure_at(
    coordinator: &SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    pool: &SeatPool,
    limits: &JsonValue,
    turn: &wefton_contracts::turn_contract::TurnRequest,
    result: &Result<wefton_contracts::turn_contract::TurnResult, WeftonError>,
    now: std::time::SystemTime,
    tell_quota: bool,
) -> Result<Option<WeftonError>, WeftonError> {
    if let Some(route) = api_route(&key.runtime_plugin_id, key.model.as_deref())
        && let Some(error) = after_route_turn(coordinator, key, route, &turn.message_id, result)?
    {
        return Ok(Some(error));
    }
    let cap = rate_limit_backoff_minutes(limits).saturating_mul(60_000);
    use wefton_contracts::turn_contract::TurnStatus;
    use wefton_contracts::vendor_fault::VendorFault;
    use wefton_session_rules::runtime_failure::{FailureClass, classify_fault};
    let failed_pool = pool.with_report(crate::runtime_pool_holds::reported_model(result));
    let class = match result {
        Ok(turn) if turn.ok && turn.status == TurnStatus::Completed => None,
        Ok(turn) => Some(classify_fault(&VendorFault::from_turn(turn)).class),
        Err(err) => Some(classify_fault(&VendorFault::from_error_record(err)).class),
    };
    let at = super::stall_dispatch::epoch_ms(now);
    let store = coordinator._store.store();
    let mut quota = class == Some(FailureClass::QuotaExhausted);
    let mut recheck = class == Some(FailureClass::Unknown)
        || (class == Some(FailureClass::RateLimited)
            && result
                .as_ref()
                .is_ok_and(|t| t.failure_retry_after_ms.is_none()));
    let mut provisional = None;
    if quota {
        let limits = match result {
            Ok(answer) => refusal_limits(answer, &failed_pool, now),
            Err(_) => quota_limits(&[], now, true, |_| true),
        };
        // Also runs on checkpoint recovery. The turn id makes replay a
        // no-op for already published, expired or manually cleared keys.
        publish_limits(coordinator, &failed_pool, at, &turn.turn_id, &limits, None)?;
        recheck = limits.iter().any(|limit| limit.resets_at.is_none())
            && !matches!(result, Ok(t) if t.reason.as_deref() == Some("fresh_quota_exhausted"));
        if recheck && limits.len() == 1 && limits[0].unqualified() {
            provisional = Some(HoldKey::of_quota_seat(
                store,
                &failed_pool,
                QuotaLimit::Account,
            )?);
        }
    }
    if recheck
        && let Ok(Some(fresh)) = coordinator._services.fresh_quota_exhausted(
            &key.project_id,
            Some(&key.agent_id),
            &failed_pool,
            Some(&turn.turn_id),
            now,
        )
        && !fresh.limits.is_empty()
    {
        publish_limits(
            coordinator,
            &failed_pool,
            at,
            &turn.turn_id,
            &fresh.limits,
            provisional.as_ref(),
        )?;
        quota = true;
    }
    // A vendor exit can inherit the seat's existing wait. Never copy
    // that wait to another key, or resurrect a cleared hold on replay.
    let exited = matches!(result, Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "process_exited" || reason == "end_reason_unreadable"));
    if (quota || exited)
        && let Some(hold) = covering_hold(store, &failed_pool, now_ms(coordinator)?, |h| {
            matches!(h.kind, HoldKind::Quota { .. })
        })?
    {
        let hold_key = hold.key;
        let HoldKind::Quota { reset_at } = hold.kind else {
            unreachable!()
        };
        let mut error = turn_context_error(ErrorCode::Conflict, "runtime_quota_held");
        let reset =
            reset_at.and_then(|ms| std::time::UNIX_EPOCH.checked_add(Duration::from_millis(ms)));
        error.details.insert(
            "quota_group".into(),
            JsonValue::String(hold_key.quota_group().into()),
        );
        error
            .details
            .insert("pool".into(), JsonValue::String(hold_key.pool().into()));
        if let Some(model) = failed_pool.model() {
            error
                .details
                .insert("model".into(), JsonValue::String(model.into()));
        }
        error = with_ledger_reset(error, reset);
        if hold.reason == "quota_provisional" {
            error
                .details
                .insert("quota_reset_unreported".into(), JsonValue::Bool(true));
        }
        describe_quota(&mut error);
        if let Ok(result) = result
            && let Some(words) = result
                .failure_detail
                .as_deref()
                .filter(|words| !words.is_empty())
        {
            let words = wefton_foundation::runtime_diag::turn_reason(words);
            error.message.push_str(&format!(" Vendor / 廠商：{words}"));
        }
        if let Ok(result) = result
            && result
                .reply
                .as_deref()
                .is_some_and(|reply| !reply.trim().is_empty())
        {
            error.message.push_str(&format!(
                " Draft kept for turn {}. / 回合 {} 的草稿已保留。",
                turn.turn_id, turn.turn_id
            ));
        }
        if tell_quota
            && notify_hold(
                coordinator,
                &key.project_id,
                &key.agent_id,
                &key.runtime_plugin_id,
                &error,
            )
            .is_ok()
        {
            with_relay(coordinator, |relay| {
                runtime_holds::claim_notice(coordinator._store.store(), &hold_key, at, relay)
            })?;
        }
        return Ok(Some(error));
    }
    if quota {
        return Ok(None);
    }
    let notice = with_relay(coordinator, |relay| {
        crate::runtime_pool_holds::record_turn(
            coordinator._store.store(),
            pool,
            now,
            &turn.turn_id,
            result,
            key.attempt,
            cap,
            relay,
        )
    })?;
    if notice {
        wefton_foundation::eprintln_clean!(
            "Runtime pool {} is held; failed message was not retried / 執行環境資源池 {} 已暫停；失敗訊息未重試",
            key.runtime_plugin_id,
            key.runtime_plugin_id
        );
    }
    Ok(None)
}

#[cfg(test)]
mod ledger_reset_tests {
    use super::*;
    use crate::runtime_pool_holds::quota_reset_at as hold_reset_at;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn short_answer_keeps_both_fresh_account_and_model_limits() {
        use wefton_contracts::turn_contract::{CleanupStatus, TurnResult, TurnStatus};
        let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let host = crate::session_command::host_turn_tests::admitted_host_full(
            &mut graph,
            "worker",
            None,
            None,
            false,
            "runtime.r",
            None,
        );
        let key = crate::turn_admission::TurnAdmissionKey {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            actor: "agent:a1".into(),
            model: None,
            attempt: 1,
            ignore_quota: false,
        };
        let mut answer = TurnResult {
            ok: true,
            status: TurnStatus::Completed,
            reply: Some("done".into()),
            turn_id: "short-two-limits".into(),
            runtime_session_id: "s1".into(),
            duration_ms: 1,
            cleanup: CleanupStatus::VerifiedStopped,
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            reason: None,
            request_message_ids: vec!["m1".into()],
            addressed_message_ids: vec![],
            quota_windows: vec![],
            exit_code: None,
            os_error_code: None,
            usage: None,
            refusals: vec![],
        };
        assert!(short_answer(&answer));
        let pool = &host.ready.pool;
        check_short_answer(&host.coordinator, &key, pool, &mut answer);
        assert_eq!(answer.status, TurnStatus::Failed);
        assert!(answer.reply.is_none());
        let limits = refusal_limits(&answer, pool, UNIX_EPOCH);
        assert_eq!(limits.len(), 2);
        assert_eq!(limits[0].model_scope, None);
        assert_eq!(
            limits[0].resets_at,
            Some(UNIX_EPOCH + Duration::from_secs(60))
        );
        assert_eq!(limits[1].model_scope.as_deref(), Some("alias"));
        assert_eq!(
            limits[1].resets_at,
            Some(UNIX_EPOCH + Duration::from_secs(120))
        );
    }

    fn refusal() -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: "refused".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("turn_quota_held".into()),
            )]),
        }
    }

    #[test]
    fn ledger_reset_round_trips_through_refusal_details() {
        let at = UNIX_EPOCH + Duration::from_millis(12 * 60 * 1000);
        let error = with_ledger_reset(refusal(), Some(at));
        assert_eq!(quota_reset_at_ms(&error), Some(12 * 60 * 1000));
        assert_eq!(reason_of(&error), "turn_quota_held");
    }

    #[test]
    fn missing_or_pre_epoch_reset_names_no_instant() {
        assert_eq!(quota_reset_at_ms(&refusal()), None);
        let error = with_ledger_reset(refusal(), None);
        assert_eq!(quota_reset_at_ms(&error), None);
        assert!(!error.details.contains_key(QUOTA_RESET_AT_MS_DETAIL));
    }

    #[test]
    fn hold_uses_future_ledger_reset_as_is() {
        assert_eq!(hold_reset_at(1_000, Some(12 * 60 * 1000)), 12 * 60 * 1000);
    }

    #[test]
    fn past_ledger_reset_expires_immediately() {
        assert_eq!(hold_reset_at(1_000, Some(999)), 1_000);
        assert_eq!(hold_reset_at(1_000, Some(1_000)), 1_000);
    }

    #[test]
    fn unknown_ledger_reset_falls_back_to_short_hold() {
        assert_eq!(hold_reset_at(1_000, None), 1_000 + 5 * 60 * 1000);
    }

    fn reason_of(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            _ => panic!("refusal names its reason"),
        }
    }
}
