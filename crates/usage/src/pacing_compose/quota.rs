use super::PacingCompose;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::model_ids::SeatPool;
use wefton_contracts::usage_records::{
    QuotaGroup, QuotaReading, ReadAttemptStatus, ReadingCompleteness, ReadingValidity,
    UsageBinding, UsageReadSnapshot,
};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::usage::QuotaHold;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_usage_rules::default_pools::{self, HoldReason, WindowHold};
use wefton_usage_rules::pace_line::{PaceReading, PaceStatus, PaceWindow, window_line};
use wefton_usage_rules::pacing_settings::{
    UsageSettings, reserve_percent_for, resolve_usage_settings,
};

mod live;
#[cfg(test)]
impl PacingCompose {
    pub(crate) fn hold_read(&self, source: &str) -> impl FnOnce() + '_ {
        live::hold_read(self, source)
    }
}
pub(super) use live::prepare_live_read;
pub(super) mod fallback;
pub(super) mod model_group;
use live::{record_notice_once, take_prepared, was_launcher_unavailable};

fn text<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    match map.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn launcher_unavailable(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "usage_scoped_launcher_unavailable")
}

fn hold(
    runtime: &str,
    group: &QuotaGroup,
    window: &str,
    reset: Option<SystemTime>,
    agent: &str,
    source: wefton_feature_ports::usage::QuotaHoldSource,
) -> QuotaHold {
    QuotaHold {
        limits: Vec::new(),
        runtime: runtime.into(),
        pool: group.pool.clone(),
        quota_group: group.clone(),
        window: window.into(),
        exhausted: true,
        resets_at: reset,
        hint: wefton_usage_rules::present::quota_hold_text(
            runtime,
            &group.pool,
            reset,
            agent,
            wefton_contracts::usage_check_records::Language::En,
        ),
        source,
    }
}

/// The quota group an audit event names. Events without a pool belong to
/// the `subscription` pool; events without a model scope are pool-wide.
fn event_group(data: &JsonValue) -> QuotaGroup {
    QuotaGroup {
        pool: text(data, "pool").unwrap_or("subscription").to_owned(),
        model_scope: text(data, "model_scope")
            .or_else(|| text(data, "modelScope"))
            .or_else(|| text(data, "model"))
            .map(str::to_owned),
    }
}

pub(super) fn record_hold(
    owner: &PacingCompose,
    project: &str,
    actor: &str,
    result: &QuotaHold,
    episode: Option<u64>,
) -> Result<(), WeftonError> {
    super::record_blocked_window_scope(owner._state.as_ref(), project, actor, result, episode)?;
    let unavailable = || WeftonError {
        code: ErrorCode::Unsupported,
        message: "Quota audit relay unavailable".into(),
        details: Default::default(),
    };
    let barrier = owner.audit_barrier.as_deref().ok_or_else(unavailable)?;
    let elapsed = owner
        .clock
        .as_ref()
        .ok_or_else(unavailable)?
        .elapsed_origin();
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
    wefton_state_ports::audit::relay_audit_obligations(
        owner._state.as_ref(),
        barrier,
        if episode.is_some() {
            None
        } else {
            Some(project)
        },
        &wefton_foundation::redact::held_value_registry(),
        &mut budget,
        elapsed.as_ref(),
    )
}

#[allow(dead_code)]
pub(super) enum QuotaOutcome {
    Legacy,
    Admit(crate::budget::PoolAdmissionSpec),
    Held(QuotaHold),
    OverPaceDeferred(WeftonError),
}

pub(super) fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

pub(super) fn resolve_single_binding(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    runtime: &str,
) -> Result<Option<UsageBinding>, WeftonError> {
    let result = if agent.is_none() && default_pools::has_defaults(runtime) {
        super::defaults::bindings(owner, project)
    } else {
        owner._services.bindings(project)
    };
    let bindings = match result {
        Ok(bindings) => bindings,
        Err(err) if err.code == ErrorCode::Unsupported => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut candidates = bindings.into_iter().filter(|binding| {
        binding.project_id == project
            && binding.runtime_or_route_id == runtime
            && binding.configured
            && binding
                .statuses
                .get("plugin")
                .is_none_or(|status| status != "REMOVED")
            && !binding.opaque_source_binding.is_empty()
            && agent.is_none_or(|id| binding.agent_id.as_deref() == Some(id))
    });
    let Some(binding) = candidates.next() else {
        return Ok(None);
    };
    if candidates.any(|other| {
        other.opaque_source_binding != binding.opaque_source_binding
            || other.pool_model_associations != binding.pool_model_associations
    }) {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Quota binding is ambiguous / 配額綁定存在歧義".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("quota_binding_ambiguous".into()),
            )]),
        });
    }
    Ok(Some(binding))
}

#[allow(dead_code)]
pub(super) fn authoritative_pool_key(
    binding: Option<&UsageBinding>,
    snapshot: Option<&UsageReadSnapshot>,
    seat: &SeatPool,
) -> String {
    // The group the model belongs to, where the source has several: a
    // live reading's own scope wins, then the model's row in the pool
    // table, then the binding's associations (a configured binding may
    // carry only a scope-free default).
    let pool = snapshot
        .and_then(|s| {
            s.readings
                .iter()
                .chain(&s.last_good_readings)
                .find(|r| seat.matches_quota_scope(&[], r.quota.model_scope.as_deref()))
                .map(|r| r.quota.pool.as_str())
        })
        .map(str::to_owned)
        .or_else(|| {
            seat.model()
                .and_then(|model| crate::model_pools::pool_for_model(seat.runtime(), model))
        })
        .or_else(|| {
            binding.and_then(|b| {
                b.pool_model_associations
                    .iter()
                    .find(|assoc| seat.matches_quota_scope(&[], assoc.model_scope.as_deref()))
                    .map(|assoc| assoc.pool.clone())
            })
        });
    seat.ledger_key(pool.as_deref())
}

fn active_audit_hold(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    actor: &str,
    now: SystemTime,
) -> Result<Option<QuotaHold>, WeftonError> {
    active_audit_hold_inner(owner, project, agent, pool, now, Some(actor))
}

fn active_audit_hold_inner(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    now: SystemTime,
    record_actor: Option<&str>,
) -> Result<Option<QuotaHold>, WeftonError> {
    let runtime = pool.runtime();
    let model = pool.model();
    if let Some(hold) = super::defaults::error_hold(owner, project, agent, pool, now)?
        // Admission clears per-account daily markers before picking a pool.
        // A preview leaves them alone and evaluates today's count below.
        && !(record_actor.is_none() && pool.account().is_some()
            && hold.source == wefton_feature_ports::usage::QuotaHoldSource::Counted)
    {
        return Ok(Some(hold));
    }
    let mut limited: BTreeMap<QuotaGroup, (String, Option<SystemTime>, u64)> = BTreeMap::new();
    // Only the two quota actions, through the audit action index: a project
    // with 100,000 unrelated rows must not slow every admission pass.
    for event in owner._state.audit().read_actions(
        &["runtime.quota_exhausted", "runtime.quota_cleared"],
        &mut |_| {},
    )? {
        if event.ts > now || text(&event.data, "runtime") != Some(runtime) {
            continue;
        }
        match event.action.as_str() {
            "runtime.quota_cleared" => {
                limited.remove(&event_group(&event.data));
            }
            "runtime.quota_exhausted" => {
                let reset = match &event.data {
                    JsonValue::Object(map) => match map.get("resets_at") {
                        None | Some(JsonValue::Null) => None,
                        Some(JsonValue::String(value)) => {
                            Some(crate::resources::parse_iso_time(value).ok_or_else(|| {
                                WeftonError {
                                    code: ErrorCode::IntegrityFailure,
                                    message: "Stored quota reset is invalid".into(),
                                    details: Default::default(),
                                }
                            })?)
                        }
                        Some(_) => {
                            return Err(WeftonError {
                                code: ErrorCode::IntegrityFailure,
                                message: "Stored quota reset is invalid".into(),
                                details: Default::default(),
                            });
                        }
                    },
                    _ => None,
                };
                let group = event_group(&event.data);
                let episode = limited
                    .get(&group)
                    .and_then(|(_, previous_reset, seq)| {
                        previous_reset
                            .is_none_or(|until| until > event.ts)
                            .then_some(*seq)
                    })
                    .unwrap_or(event.seq);
                let window = text(&event.data, "window").unwrap_or("unknown").to_owned();
                limited.insert(group, (window, reset, episode));
            }
            _ => {}
        }
    }
    let shown = model_group::shown_model(owner, runtime, model);
    let listed = pool.with_report(shown.as_deref());
    for (group, (window, reset, episode)) in &limited {
        // A vendor refusal can use the CLI id or the name in its catalog.
        if (listed.matches_quota_scope(&[], group.model_scope.as_deref())
            || pool.matches_quota_scope(&[], group.model_scope.as_deref()))
            && reset.is_none_or(|time| time > now)
        {
            // A recorded refusal, never a reading: the hold is `quota`.
            let result = hold(
                runtime,
                group,
                window,
                *reset,
                agent.unwrap_or("unknown"),
                wefton_feature_ports::usage::QuotaHoldSource::Refusal,
            );
            if let Some(actor) = record_actor {
                record_hold(owner, project, actor, &result, Some(*episode))?;
            }
            return Ok(Some(result));
        }
    }
    Ok(None)
}

/// A paid turn requires a person's ceiling and a current vendor cents
/// counter. Off, unknown billing modes, missing counters and failed
/// refreshes cannot give permission.
pub(crate) fn extra_plan_allowed(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    snapshot: &UsageReadSnapshot,
    settings: &UsageSettings,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    if settings
        .extra_spend_cents
        .is_none_or(|ceiling| ceiling == 0)
    {
        return Ok(false);
    }
    Ok(crate::read_state::pay_as_you_go_for_attempt(
        state,
        &snapshot.binding,
        &snapshot.health.latest_attempt.attempt_id,
    )?
    .is_some_and(|(mode, used, current)| {
        current && paid_room(snapshot, settings, now, &mode, used)
    }))
}

fn paid_room(
    snapshot: &UsageReadSnapshot,
    settings: &UsageSettings,
    now: SystemTime,
    mode: &str,
    cents: u64,
) -> bool {
    let attempt = &snapshot.health.latest_attempt;
    attempt.status == ReadAttemptStatus::Success
        && now
            .duration_since(attempt.observed_at_utc)
            .is_ok_and(|age| age <= Duration::from_secs(15))
        && matches!(mode, "on" | "capped" | "unlimited")
        && cents < u64::from(settings.extra_spend_cents.unwrap_or(0))
}

/// Explicit pay-as-you-go spending can reach the project's ceiling
/// without exhausting a plan window. This is a project admission decision,
/// never a runtime hold. Cap labels such as "unlimited" alone say nothing
/// about whether the vendor is charging for this turn.
fn extra_spend_hold(
    owner: &PacingCompose,
    snapshot: &UsageReadSnapshot,
    settings: &UsageSettings,
    pool: &SeatPool,
    agent: Option<&str>,
    now: SystemTime,
) -> Result<Option<QuotaHold>, WeftonError> {
    if pool.runtime() != "xai.grok" || pool.account().is_some() {
        return Ok(None);
    }
    let Some((mode, cents, current)) = crate::read_state::pay_as_you_go_for_attempt(
        &owner._state,
        &snapshot.binding,
        &snapshot.health.latest_attempt.attempt_id,
    )?
    else {
        return Ok(None);
    };
    if cents == 0
        || !wefton_usage_rules::answers::pay_as_you_go_is_on(&mode)
        || (current && paid_room(snapshot, settings, now, &mode, cents))
    {
        return Ok(None);
    }
    let mut result = hold(
        pool.runtime(),
        &QuotaGroup {
            pool: "subscription".into(),
            model_scope: None,
        },
        "extra_spend_cents",
        None,
        agent.unwrap_or("unknown"),
        wefton_feature_ports::usage::QuotaHoldSource::Reading,
    );
    result.exhausted = false;
    let spent = format!("${}.{:02}", cents / 100, cents % 100);
    result.hint = format!(
        "{} reports {spent} in extra use. The project spending limit does not permit another paid turn. / {} 回報額外用量已達 {spent}。專案支出上限不允許再啟動付費回合。",
        pool.runtime(),
        pool.runtime()
    );
    Ok(Some(result))
}

pub(super) fn extra_plan_headroom(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    refresh: bool,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    // The usage binding currently measures the runtime's default sign-in.
    // Its counter cannot authorize paid work on a different account.
    if pool.account().is_some() {
        return Ok(false);
    }
    let limits = owner._services.effective_project_limits(project)?;
    let settings = resolve_usage_settings(match &limits {
        JsonValue::Object(fields) => fields.get("usage"),
        _ => None,
    })?;
    if settings.extra_spend_cents.is_none_or(|cents| cents == 0) {
        return Ok(false);
    }
    let Some(binding) = resolve_single_binding(owner, project, agent, pool.runtime())? else {
        return Ok(false);
    };
    let snapshot = if refresh {
        let Some(snapshot) = fresh_binding(owner, &binding, now)? else {
            return Ok(false);
        };
        snapshot
    } else {
        owner._reads.snapshot(&binding)?
    };
    extra_plan_allowed(&owner._state, &snapshot, &settings, now)
}

pub(super) fn paid_beyond_plan_text(runtime: &str, mode: &str) -> String {
    use wefton_usage_rules::answers::{
        GROK_NO_MONTHLY_CAP_EN, GROK_NO_MONTHLY_CAP_ZH, grok_reports_no_monthly_cap,
    };
    if grok_reports_no_monthly_cap(runtime, mode) {
        return format!("{GROK_NO_MONTHLY_CAP_EN} / {GROK_NO_MONTHLY_CAP_ZH}");
    }
    if runtime == "github.copilot" && mode == "overage" {
        return "Copilot reports overage use is allowed past its plan; extra use may cost money. / Copilot 回報方案用盡後允許超額使用；額外使用可能會收費。".into();
    }
    let mode = wefton_usage_rules::answers::outside_text(mode);
    format!("{runtime} reports extra-use mode {mode}. / {runtime} 回報的額外用量模式為 {mode}。")
}

pub(crate) fn saved_window_hold(
    row: &QuotaReading,
    snapshot: &UsageReadSnapshot,
    binding: &UsageBinding,
    reserve: f64,
    automatic: bool,
    lifted: bool,
    now: SystemTime,
) -> Option<WindowHold> {
    if !saved_window_valid(row, snapshot, binding, automatic, now) {
        return None;
    }
    default_pools::window_hold(
        &row.quota,
        row.used_percent,
        row.remaining_percent,
        row.reset_at_utc,
        reserve,
        automatic && !lifted,
        now,
    )
}

fn saved_window_valid(
    row: &QuotaReading,
    snapshot: &UsageReadSnapshot,
    binding: &UsageBinding,
    automatic: bool,
    now: SystemTime,
) -> bool {
    if row.quota.project_id != binding.project_id
        || row.quota.runtime_or_route_id != binding.runtime_or_route_id
        || row.quota.opaque_source_id != binding.opaque_source_binding
        || row.completeness == ReadingCompleteness::Unknown
        || row.observed_at_utc > now
    {
        return false;
    }
    // Exhaustion can outlive the sample only in a durable hold. Never
    // recreate that hold from an old cache after a clear or failed read.
    if row.used_percent.is_some_and(|v| v >= 100.0)
        || row.remaining_percent.is_some_and(|v| v <= 0.0)
    {
        return crate::read_state::reading_validity(
            row,
            &snapshot.health,
            snapshot.effective_check_minutes,
            now,
        ) == ReadingValidity::Valid;
    }
    // A measured default window remains binding through a failed or
    // partial refresh until its reset or a better sample for that window.
    let retain = automatic
        && binding.statuses.contains_key("executable")
        && row.basis == Some(wefton_contracts::usage_records::MeasurementBasis::Measured)
        && row.reset_at_utc.is_some();
    if !retain
        && snapshot.health.latest_attempt.status != ReadAttemptStatus::Failed
        && crate::read_state::reading_validity(
            row,
            &snapshot.health,
            snapshot.effective_check_minutes,
            now,
        ) != ReadingValidity::Valid
    {
        return false;
    }
    true
}

pub(crate) fn configured_pace_hold(
    row: &QuotaReading,
    snapshot: &UsageReadSnapshot,
    settings: &UsageSettings,
    reserve: f64,
    lifted: bool,
    now: SystemTime,
) -> Option<WindowHold> {
    let quota = &row.quota;
    if !settings.pacing.enabled
        || lifted
        || default_pools::automatic_pacing(&quota.runtime_or_route_id, settings)
        || default_pools::unknown_codex_window(&quota.runtime_or_route_id, &quota.window)
        || quota.model_scope.as_deref() == Some("")
    {
        return None;
    }
    let pace_win = PaceWindow {
        window: quota.window.clone(),
        remaining_percent: row.remaining_percent?,
        reserve_percent: reserve,
        reset_at: row.reset_at_utc,
    };
    let history: Vec<_> = snapshot
        .history
        .iter()
        .filter(|h| h.quota == *quota && h.quota_episode_id == row.quota_episode_id)
        .filter_map(|h| {
            h.used_percent.map(|used| PaceReading {
                observed_at: h.observed_at_utc,
                used_percent: used,
            })
        })
        .collect();
    if window_line(&pace_win, &history, now).status != PaceStatus::OverPace {
        return None;
    }
    let probe_secs = (u64::from(settings.check_minutes) * 60).clamp(60, 1800);
    let candidate = now.checked_add(Duration::from_secs(probe_secs))?;
    let until = row
        .reset_at_utc
        .map_or(candidate, |reset| reset.min(candidate));
    Some(WindowHold {
        reason: HoldReason::OverPace,
        until: Some(until),
    })
}

fn reading_limits<'a>(
    rows: impl Iterator<Item = &'a QuotaReading>,
    seat: &SeatPool,
    now: SystemTime,
) -> Vec<wefton_contracts::vendor_fault::QuotaDeadline> {
    use wefton_contracts::vendor_fault::{QuotaWindowSample, quota_limits};
    let windows: Vec<_> = rows.map(QuotaWindowSample::from).collect();
    quota_limits(&windows, now, false, |w| {
        seat.matches_quota_scope(&[], w.model_scope.as_deref())
    })
}

#[allow(clippy::too_many_arguments)]
fn known_exhausted_hold(
    snapshot: &UsageReadSnapshot,
    project: &str,
    runtime: &str,
    binding: &UsageBinding,
    pool: &SeatPool,
    reserve_pct: f64,
    default_pacing: bool,
    line_lifted: bool,
    agent: Option<&str>,
    now: SystemTime,
) -> Option<QuotaHold> {
    // A partial response cannot revoke a different window's hold.
    // Last-good first, so an equally recent live sample wins.
    let rows = snapshot
        .last_good_readings
        .iter()
        .chain(&snapshot.readings)
        .filter(|row| saved_window_valid(row, snapshot, binding, default_pacing, now));
    let limits = reading_limits(rows.clone(), pool, now);
    let last = limits.iter().max_by_key(|limit| limit.resets_at);
    for row in rows {
        let group = row.quota.group();
        if !pool.matches_quota_scope(&[], group.model_scope.as_deref()) {
            continue;
        }
        let Some(verdict) = default_pools::window_hold(
            &row.quota,
            row.used_percent,
            row.remaining_percent,
            row.reset_at_utc,
            reserve_pct,
            default_pacing && !line_lifted,
            now,
        ) else {
            continue;
        };
        if let Some(limit) = last {
            if limit.limit_id != row.quota.pool
                || limit.window != row.quota.window
                || limit.model_scope != group.model_scope
                || limit.resets_at != row.reset_at_utc
                || verdict.reason != HoldReason::Exhausted
            {
                continue;
            }
        } else if verdict.reason == HoldReason::Exhausted {
            continue;
        }
        let mut result = hold(
            runtime,
            &group,
            &row.quota.window,
            verdict.until,
            agent.unwrap_or("unknown"),
            wefton_feature_ports::usage::QuotaHoldSource::Reading,
        );
        result.limits = limits;
        result.exhausted = verdict.reason == HoldReason::Exhausted;
        let pool = wefton_usage_rules::digest_view::escape_value(&result.pool);
        let used = row.used_percent.map_or_else(
            || "unknown / 未知".into(),
            wefton_usage_rules::present::shown_percent,
        );
        let reason = verdict.description(&result.window);
        result.hint = format!(
            "Pool {runtime}#{pool} held, {} used {used}: {reason}",
            result.window
        );
        if result.exhausted {
            result.hint.push_str(&format!(
                " {}",
                crate::quota_note::hint(project, runtime, Some(row), now)
            ));
        }
        if let HoldReason::Paced { line } = verdict.reason {
            let reset = row.reset_at_utc.map_or_else(
                || "unknown / 未知".into(),
                wefton_usage_rules::present::quota_utc_timestamp,
            );
            let clear =
                wefton_foundation::next_command::PrintedCommand::wefton(&["runtime-hold", "clear"])
                    .flag("pool", runtime)
                    .flag("project", project)
                    .flag("for", "6h")
                    .flag_raw("actor", "agent:<leader>");
            result.hint.push_str(&format!(
                " (budget line {line:.1}%). Go on now (leader or person): {clear}. Window reset {reset} / 預算線 {line:.1}%，窗口重設 {reset}"
            ));
        }
        return Some(result);
    }
    None
}

#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_for_admission(
    owner: &PacingCompose,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    actor: &str,
    limits: &JsonValue,
    ignore_quota: bool,
    now: SystemTime,
) -> Result<QuotaOutcome, WeftonError> {
    let runtime = pool.runtime();
    let quota_enabled = super::quota_from_limits(limits, ignore_quota)?;
    if !quota_enabled {
        if !wefton_usage_rules::read_parse::has_source_family(runtime) {
            return Ok(QuotaOutcome::Legacy);
        }
        let settings = resolve_usage_settings(match limits {
            JsonValue::Object(map) => map.get("usage"),
            _ => None,
        })?;
        let Some(binding) = resolve_single_binding(owner, project, agent, runtime)? else {
            return Ok(QuotaOutcome::Legacy);
        };
        let Ok(snapshot) = owner._reads.snapshot(&binding) else {
            return Ok(QuotaOutcome::Legacy);
        };
        if let Some(hold) = known_exhausted_hold(
            &snapshot,
            project,
            runtime,
            &binding,
            &model_group::reading_seat(owner, &snapshot, pool),
            0.0,
            false,
            true,
            agent,
            now,
        ) && !(pool.account().is_none()
            && extra_plan_allowed(&owner._state, &snapshot, &settings, now)?)
        {
            record_hold(owner, project, actor, &hold, None)?;
            return Ok(QuotaOutcome::Held(hold));
        }
        if let Some(hold) = extra_spend_hold(owner, &snapshot, &settings, pool, agent, now)? {
            return Ok(QuotaOutcome::Held(hold));
        }
        return Ok(QuotaOutcome::Legacy);
    }
    if let Some(result) = active_audit_hold(owner, project, agent, pool, actor, now)? {
        return Ok(QuotaOutcome::Held(result));
    }
    let usage_section = match &limits {
        JsonValue::Object(map) => map.get("usage"),
        _ => None,
    };
    let settings = resolve_usage_settings(usage_section)?;
    let fallback_limit = settings.fallback_turns_per_day;
    let reserve_pct = f64::from(reserve_percent_for(&settings.pacing, runtime));
    // A leader or a person may let one project go on for a while. It takes the
    // budget line away and changes nothing else about admission.
    let lifted = super::lift::pacing_lifted(owner._state.as_ref(), project, runtime, now)?;
    let default_pacing = default_pools::automatic_pacing(runtime, &settings);
    let has_saved = crate::read_state::has_saved_runtime(owner._state.as_ref(), project, runtime)?;
    let families = wefton_usage_rules::read_parse::source_families()?;
    let has_family = wefton_usage_rules::read_parse::select_family(&families, runtime).is_some();
    if !has_saved && fallback_limit.is_none() && !has_family {
        return Ok(QuotaOutcome::Legacy);
    }
    let binding = resolve_single_binding(owner, project, agent, runtime)?;
    let Some(binding) = binding else {
        if (lifted
            || !crate::read_state::has_saved_runtime(owner._state.as_ref(), project, runtime)?)
            && let Some(limit) = fallback_limit
        {
            let pool_key = authoritative_pool_key(None, None, pool);
            return fallback::admit_counted(
                owner,
                lock,
                project,
                agent,
                runtime,
                pool_key,
                pool.account(),
                None,
                None,
                limit,
                settings.display_zone.as_deref(),
                actor,
                now,
            );
        }
        return Ok(QuotaOutcome::Legacy);
    };

    let mut snapshot = owner._reads.snapshot(&binding)?;
    let check_now = owner.clock.as_ref().map(|c| c.now()).unwrap_or(now);
    let was_prepared = take_prepared(
        owner,
        project,
        runtime,
        &binding.opaque_source_binding,
        agent,
        check_now,
    );
    let _ = was_launcher_unavailable(owner, project, runtime);

    if !was_prepared {
        let stale_or_empty = snapshot.readings.is_empty()
            || snapshot
                .readings
                .iter()
                .chain(&snapshot.last_good_readings)
                .any(|row| {
                    crate::read_state::reading_validity(
                        row,
                        &snapshot.health,
                        snapshot.effective_check_minutes,
                        now,
                    ) == ReadingValidity::Stale
                });
        let has_known = known_exhausted_hold(
            &snapshot,
            project,
            runtime,
            &binding,
            &model_group::reading_seat(owner, &snapshot, pool),
            reserve_pct,
            default_pacing,
            lifted,
            agent,
            now,
        )
        .is_some();
        if stale_or_empty && !has_known {
            let families = wefton_usage_rules::read_parse::source_families()?;
            if let Some(family) = wefton_usage_rules::read_parse::select_family(&families, runtime)
            {
                if !fallback::retried_beside_turns(owner, &binding, &family, now) {
                    match crate::read_query::collect_binding(
                        owner._report.query(),
                        &binding,
                        &family,
                        now,
                    ) {
                        Ok(updated) => snapshot = updated,
                        Err(_) => {
                            snapshot = owner._reads.snapshot(&binding)?;
                        }
                    }
                }
            } else if fallback_limit.is_none() {
                return Ok(QuotaOutcome::Legacy);
            }
        }
    }

    if let Some(mode) = crate::read_state::paid_beyond_plan(&owner._state, &binding)? {
        let account_pool = pool.ledger_key(Some("account"));
        let message = paid_beyond_plan_text(runtime, &mode);
        record_notice_once(
            owner,
            lock,
            project,
            runtime,
            &account_pool,
            &format!("paid-beyond:{}", binding.opaque_source_binding),
            "usage_paid_beyond_plan",
            &message,
            actor,
            now,
        )?;
    }
    let reading_seat = model_group::reading_seat(owner, &snapshot, pool);
    if known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        0.0,
        false,
        true,
        agent,
        now,
    )
    .is_some()
        && pool.account().is_none()
        && extra_plan_allowed(&owner._state, &snapshot, &settings, now)?
    {
        return Ok(QuotaOutcome::Legacy);
    }
    if let Some(result) = known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        reserve_pct,
        default_pacing,
        lifted,
        agent,
        now,
    ) {
        record_hold(owner, project, actor, &result, None)?;
        return Ok(QuotaOutcome::Held(result));
    }

    if let Some(hold) = extra_spend_hold(owner, &snapshot, &settings, pool, agent, now)? {
        return Ok(QuotaOutcome::Held(hold));
    }

    let pool_key = authoritative_pool_key(Some(&binding), Some(&snapshot), &reading_seat);
    let good: Vec<&wefton_contracts::usage_records::QuotaReading> =
        crate::read_state::good_readings(&snapshot, now)
            .into_iter()
            .filter(|row| {
                row.quota.project_id == project
                    && row.quota.runtime_or_route_id == runtime
                    && row.quota.opaque_source_id == binding.opaque_source_binding
                    && reading_seat.matches_quota_scope(&[], row.quota.model_scope.as_deref())
            })
            .collect();

    if good.is_empty() {
        // Work goes on. The vendor's own refusal still holds the pool, and a
        // count of turns applies only where a person set one. An unlimited
        // account is never counted: it holds nothing.
        if !crate::read_state::unlimited_answer(&owner._state, &binding, now).unwrap_or(false) {
            if let Some(limit) = fallback_limit {
                return fallback::admit_counted(
                    owner,
                    lock,
                    project,
                    agent,
                    runtime,
                    pool_key,
                    reading_seat.account(),
                    Some(&snapshot),
                    Some(&binding.opaque_source_binding),
                    limit,
                    settings.display_zone.as_deref(),
                    actor,
                    now,
                );
            }
            if snapshot.health.latest_attempt.status == ReadAttemptStatus::Failed {
                let (day, _) = fallback::day_bounds(owner, settings.display_zone.as_deref(), now);
                record_notice_once(
                    owner,
                    lock,
                    project,
                    runtime,
                    &pool_key,
                    &format!("uncapped:{pool_key}:{day}"),
                    "usage_unreadable_uncapped",
                    &format!(
                        "The usage of pool {pool_key} cannot be read. Work continues without a daily turn cap. / 讀不到配額池 {pool_key} 的用量，工作照常進行，沒有每日回合上限。"
                    ),
                    actor,
                    now,
                )?;
            }
        }
        return Ok(QuotaOutcome::Legacy);
    }

    let over_pace = good
        .iter()
        .filter_map(|row| {
            let verdict =
                configured_pace_hold(row, &snapshot, &settings, reserve_pct, lifted, now)?;
            Some((&row.quota.window, verdict.until?))
        })
        .min_by_key(|(_, until)| *until);
    if let Some((window, next_probe)) = over_pace {
        let window = window.clone();
        let retry_iso = wefton_usage_rules::present::quota_utc_timestamp(next_probe);
        return Ok(QuotaOutcome::OverPaceDeferred(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "Pool {pool_key} window {window} is over pace; deferred until {retry_iso} / 資源池 {pool_key} 窗口 {window} 消耗過快，已延後至 {retry_iso} 再探測"
            ),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("turn_pace_deferred".into()),
                ),
                ("pool".into(), JsonValue::String(pool_key)),
                ("window".into(), JsonValue::String(window)),
                ("retryAt".into(), JsonValue::String(retry_iso)),
                (
                    "next_probe_ms".into(),
                    JsonValue::Number(JsonNumber::Unsigned(millis(next_probe))),
                ),
            ]),
        }));
    }

    let primary = good[0];
    Ok(QuotaOutcome::Admit(crate::budget::PoolAdmissionSpec {
        pool_key,
        mode: crate::budget::PoolAdmissionMode::Live,
        sample_id: Some(primary.record_id.clone()),
        sample_observed_at_ms: Some(millis(primary.observed_at_utc)),
        reset_at_ms: primary.reset_at_utc.map(millis),
        source_generation: Some(binding.opaque_source_binding.clone()),
        next_probe_ms: None,
        decision: "admit_live".into(),
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    actor: &str,
    now: SystemTime,
) -> Result<Option<QuotaHold>, WeftonError> {
    let runtime = pool.runtime();
    let limits = owner._services.effective_project_limits(project)?;
    let quota_enabled = super::quota_from_limits(&limits, false)?;
    if !quota_enabled {
        if !wefton_usage_rules::read_parse::has_source_family(runtime) {
            return Ok(None);
        }
        return peek(owner, project, agent, pool, now);
    }
    if let Some(result) = active_audit_hold(owner, project, agent, pool, actor, now)? {
        return Ok(Some(result));
    }
    let settings = resolve_usage_settings(match &limits {
        JsonValue::Object(m) => m.get("usage"),
        _ => None,
    })?;
    let reserve = f64::from(reserve_percent_for(&settings.pacing, runtime));
    let Some(binding) = resolve_single_binding(owner, project, agent, runtime)? else {
        return Ok(None);
    };
    let has_defaults = default_pools::has_defaults(runtime);
    let default_pacing = default_pools::automatic_pacing(runtime, &settings);
    let lifted = super::lift::pacing_lifted(owner._state.as_ref(), project, runtime, now)?;
    if binding.statuses.contains_key("executable") && has_defaults {
        super::defaults::refresh(owner, &binding);
    } else {
        let snapshot = owner._reads.snapshot(&binding)?;
        let stale = snapshot
            .readings
            .iter()
            .chain(&snapshot.last_good_readings)
            .any(|row| {
                crate::read_state::reading_validity(
                    row,
                    &snapshot.health,
                    snapshot.effective_check_minutes,
                    now,
                ) == ReadingValidity::Stale
            });
        if stale
            && known_exhausted_hold(
                &snapshot,
                project,
                runtime,
                &binding,
                &model_group::reading_seat(owner, &snapshot, pool),
                reserve,
                default_pacing,
                lifted,
                agent,
                now,
            )
            .is_none()
        {
            let families = wefton_usage_rules::read_parse::source_families()?;
            if let Some(family) = wefton_usage_rules::read_parse::select_family(&families, runtime)
                && !fallback::retried_beside_turns(owner, &binding, &family, now)
                && let Err(error) = crate::read_query::collect_binding(
                    owner._report.query(),
                    &binding,
                    &family,
                    now,
                )
                && launcher_unavailable(&error)
            {
                return Ok(None);
            }
        }
    }
    let now = owner
        .clock
        .as_ref()
        .map_or(now, |clock| clock.now().max(now));
    let snapshot = owner._reads.snapshot(&binding)?;
    let reading_seat = model_group::reading_seat(owner, &snapshot, pool);
    if known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        0.0,
        false,
        true,
        agent,
        now,
    )
    .is_some()
        && pool.account().is_none()
        && extra_plan_allowed(&owner._state, &snapshot, &settings, now)?
    {
        return Ok(None);
    }

    let result = known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        reserve,
        default_pacing,
        lifted,
        agent,
        now,
    );
    if let Some(hold) = &result {
        record_hold(owner, project, actor, hold, None)?;
    }
    if result.is_none()
        && let Some(hold) = extra_spend_hold(owner, &snapshot, &settings, pool, agent, now)?
    {
        return Ok(Some(hold));
    }
    // An unlimited account is never counted: it holds nothing.
    let unlimited =
        crate::read_state::unlimited_answer(&owner._state, &binding, now).unwrap_or(false);
    if result.is_none()
        && !unlimited
        && let Some(limit) = settings.fallback_turns_per_day
        && !crate::read_state::good_readings(&snapshot, now)
            .iter()
            .any(|row| reading_seat.matches_quota_scope(&[], row.quota.model_scope.as_deref()))
    {
        let pool_key = authoritative_pool_key(Some(&binding), Some(&snapshot), &reading_seat);
        let (start, end) = fallback::day_bounds(owner, settings.display_zone.as_deref(), now);
        let used = crate::budget::count_pool_turns_since(
            owner._report.budget(),
            project,
            runtime,
            &pool_key,
            start,
        )?;
        if used >= limit {
            let held = fallback::cap_hold(project, runtime, &pool_key, used, limit, end);
            // Noted as a blocked window, which holds nothing by itself: the
            // count is asked again of the present setting every time.
            record_hold(owner, project, actor, &held, None)?;
            return Ok(Some(held));
        }
    }
    Ok(result)
}

/// Read the vendor's usage anew (bypassing cached store readings) and return
/// a quota hold if any fresh window binding `pool` is at 100% used or 0%
/// remaining with a future (or unknown) reset. Returns `Ok(None)` when the
/// source is unavailable or the fresh query fails.
pub(super) fn fresh_exhausted(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    pool: &SeatPool,
    ended_turn: Option<&str>,
    now: SystemTime,
) -> Result<Option<QuotaHold>, WeftonError> {
    let runtime = pool.runtime();
    let Some(mut binding) = resolve_single_binding(owner, project, agent, runtime)? else {
        return Ok(None);
    };
    // A host keeps its seat busy until it has durably classified this
    // result. Only the exact completed turn can be taken out of the read
    // context. The backend still checks the sign-in lock itself.
    if ended_turn.is_some() && binding.current_turn.as_deref() == ended_turn {
        binding.current_turn = None;
    }
    let Some(snapshot) = fresh_binding(owner, &binding, now)? else {
        return Ok(None);
    };
    let reading_seat = model_group::reading_seat(owner, &snapshot, pool);
    // Only inspect this answer. A stale cached window cannot identify
    // the cause of a short answer or an unexplained failure.
    let limits = reading_limits(snapshot.readings.iter(), &reading_seat, now);
    let Some(last) = limits.iter().max_by_key(|limit| limit.resets_at) else {
        return Ok(None);
    };
    let mut result = hold(
        runtime,
        &QuotaGroup {
            pool: last.limit_id.clone(),
            model_scope: last.model_scope.clone(),
        },
        &last.window,
        last.resets_at,
        agent.unwrap_or("unknown"),
        wefton_feature_ports::usage::QuotaHoldSource::Reading,
    );
    let row = snapshot
        .readings
        .iter()
        .find(|r| r.quota.window == last.window && r.quota.pool == last.limit_id);
    result.hint.push_str(&format!(
        " {}",
        crate::quota_note::hint(project, runtime, row, now)
    ));
    result.limits = limits;
    Ok(Some(result))
}

fn fresh_binding(
    owner: &PacingCompose,
    binding: &UsageBinding,
    now: SystemTime,
) -> Result<Option<UsageReadSnapshot>, WeftonError> {
    let families = wefton_usage_rules::read_parse::source_families()?;
    let Some(family) =
        wefton_usage_rules::read_parse::select_family(&families, &binding.runtime_or_route_id)
    else {
        return Ok(None);
    };
    let crate::read_now::FreshRead::Fresh { snapshot, .. } = crate::read_now::read_now(
        owner._report.query(),
        binding,
        &family,
        Duration::from_secs(10),
        now,
    ) else {
        return Ok(None);
    };
    let attempt = &snapshot.health.latest_attempt;
    let current = !attempt.attempt_id.is_empty()
        && attempt.observed_at_utc >= now
        && attempt.status != ReadAttemptStatus::Failed;
    Ok(current.then_some(snapshot))
}

/// Read-only mirror of [`evaluate`]: returns the active quota hold if one
/// would refuse a turn right now, without recording holds or probing runtimes.
pub(super) fn peek(
    owner: &PacingCompose,
    project: &str,
    agent: Option<&str>,
    seat: &SeatPool,
    now: SystemTime,
) -> Result<Option<QuotaHold>, WeftonError> {
    let runtime = seat.runtime();
    let limits = owner._services.effective_project_limits(project)?;
    let quota_enabled = super::quota_from_limits(&limits, false)?;
    if quota_enabled
        && let Some(result) = active_audit_hold_inner(owner, project, agent, seat, now, None)?
    {
        return Ok(Some(result));
    }
    let settings = resolve_usage_settings(match &limits {
        JsonValue::Object(m) => m.get("usage"),
        _ => None,
    })?;
    let reserve = if quota_enabled {
        f64::from(reserve_percent_for(&settings.pacing, runtime))
    } else {
        0.0
    };
    let counted = |key: String, limit| {
        let (start, end) = fallback::day_bounds(owner, settings.display_zone.as_deref(), now);
        let used = crate::budget::count_pool_turns_since(
            owner._report.budget(),
            project,
            runtime,
            &key,
            start,
        )?;
        Ok((used >= limit).then(|| fallback::cap_hold(project, runtime, &key, used, limit, end)))
    };
    let Some(binding) = resolve_single_binding(owner, project, agent, runtime)? else {
        if quota_enabled
            && let Some(limit) = settings.fallback_turns_per_day
            && (super::lift::pacing_lifted(owner._state.as_ref(), project, runtime, now)?
                || !crate::read_state::has_saved_runtime(owner._state.as_ref(), project, runtime)?)
        {
            return counted(authoritative_pool_key(None, None, seat), limit);
        }
        return Ok(None);
    };
    let default_pacing = quota_enabled && default_pools::automatic_pacing(runtime, &settings);
    let lifted = super::lift::pacing_lifted(owner._state.as_ref(), project, runtime, now)?;
    let snapshot = owner._reads.snapshot(&binding)?;
    let reading_seat = model_group::reading_seat(owner, &snapshot, seat);
    if known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        0.0,
        false,
        true,
        agent,
        now,
    )
    .is_some()
        && seat.account().is_none()
        && extra_plan_allowed(&owner._state, &snapshot, &settings, now)?
    {
        return Ok(None);
    }
    let result = known_exhausted_hold(
        &snapshot,
        project,
        runtime,
        &binding,
        &reading_seat,
        reserve,
        default_pacing,
        lifted,
        agent,
        now,
    );
    if result.is_some() {
        return Ok(result);
    }
    if let Some(hold) = extra_spend_hold(owner, &snapshot, &settings, seat, agent, now)? {
        return Ok(Some(hold));
    }
    if !quota_enabled {
        return Ok(None);
    }
    // An unlimited account is never counted: it holds nothing.
    let unlimited =
        crate::read_state::unlimited_answer(&owner._state, &binding, now).unwrap_or(false);
    if !unlimited
        && let Some(limit) = settings.fallback_turns_per_day
        && !crate::read_state::good_readings(&snapshot, now)
            .iter()
            .any(|row| reading_seat.matches_quota_scope(&[], row.quota.model_scope.as_deref()))
    {
        let pool_key = authoritative_pool_key(Some(&binding), Some(&snapshot), &reading_seat);
        return counted(pool_key, limit);
    }
    Ok(None)
}

#[cfg(test)]
mod pool_key_tests {
    use super::authoritative_pool_key;

    #[test]
    fn configured_models_keep_their_pool_table_rows_without_a_reading() {
        // A configured binding may carry only a scope-free default: the
        // model's row in the pool table still decides, never the default.
        let binding = wefton_contracts::usage_records::UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: "google.agy".into(),
            opaque_source_binding: "source".into(),
            pool_model_associations: vec![wefton_contracts::usage_records::PoolModelAssociation {
                pool: "default".into(),
                model_scope: None,
            }],
            selected_at: std::time::UNIX_EPOCH,
            assigned_at: None,
            statuses: Default::default(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        for (model, pool) in [
            ("claude-opus-5-5", "google.agy#3p"),
            ("gemini-4-neon", "google.agy#gemini"),
        ] {
            let seat =
                wefton_contracts::model_ids::SeatPool::new("google.agy", None, Some(model), None);
            assert_eq!(
                authoritative_pool_key(Some(&binding), None, &seat),
                pool,
                "{model}"
            );
        }
    }
}

#[cfg(test)]
mod pay_as_you_go_text_tests {
    #[test]
    fn grok_unlimited_reports_a_cap_setting_only() {
        let words = super::paid_beyond_plan_text("xai.grok", "unlimited");
        assert!(words.contains("no monthly cap"));
        assert!(words.contains("balance: not reported by the program"));
    }
}
