//! What happens around a reading that cannot be had: when it is tried again,
//! what a person's own daily turn count does, and what is said about it.
use super::*;
use wefton_usage_rules::pacing_settings::MAX_FALLBACK_TURNS_PER_DAY;
use wefton_usage_rules::read_parse::SourceFamily;

/// The window a hold names when a person's daily turn count is used up.
pub(crate) const DAILY_WINDOW: &str = "turns_today";

/// Minutes between tries after one, two, three ... failures in a row.
const RETRY_MINUTES: [u64; 5] = [1, 2, 5, 10, 15];

pub(crate) fn retry_delay(failures: u32) -> Duration {
    let at = (failures.max(1) as usize - 1).min(RETRY_MINUTES.len() - 1);
    Duration::from_secs(RETRY_MINUTES[at] * 60)
}

/// Whether a read of this binding is due: never failed, or its growing
/// pause is over. Callers that must not wait (`usage`, `usage status`)
/// skip the launch while the pause runs and show the stored answer.
pub fn read_due(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    binding: &UsageBinding,
    now: SystemTime,
) -> bool {
    let Ok((failures, last)) = crate::read_state::failed_streak(state, binding) else {
        return true;
    };
    let Some(last) = last else {
        return true;
    };
    if failures == 0 {
        return true;
    }
    last.checked_add(retry_delay(failures))
        .is_none_or(|at| at <= now)
}

/// The start and end of the local day around `now`, in epoch milliseconds.
/// `usage.display_zone` decides where a person set it, the host otherwise.
pub(crate) fn day_bounds(owner: &PacingCompose, zone: Option<&str>, now: SystemTime) -> (u64, u64) {
    let offset = zone
        .and_then(|zone| {
            wefton_usage_rules::present::resolve_display_zone(None, Some(zone), None).ok()
        })
        .map_or_else(
            || {
                owner
                    .clock
                    .as_ref()
                    .map_or(0, |clock| clock.local_offset_secs(now))
            },
            |zone| i64::from(zone.offset_minutes.unwrap_or(0)) * 60,
        );
    let shift = offset.saturating_mul(1000);
    let local = (millis(now) as i64).saturating_add(shift);
    let start = local - local.rem_euclid(86_400_000) - shift;
    let start = start.max(0) as u64;
    (start, start.saturating_add(86_400_000))
}

fn utc(ms: u64) -> String {
    wefton_usage_rules::present::quota_utc_timestamp(UNIX_EPOCH + Duration::from_millis(ms))
}

/// The hold a person's own daily turn count puts on a pool.
pub(crate) fn cap_hold(
    project: &str,
    runtime: &str,
    pool_key: &str,
    used: u64,
    limit: u64,
    until_ms: u64,
) -> QuotaHold {
    let until = utc(until_ms);
    // A person may have lowered the count below today's earlier starts.
    let raised = limit
        .saturating_mul(2)
        .max(used.saturating_add(1))
        .min(MAX_FALLBACK_TURNS_PER_DAY);
    let (go, go_zh) = if raised > used {
        let command =
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "limits", "set"])
                .arg(format!("usage.fallback_turns_per_day={raised}"))
                .flag("project", project)
                .flag_raw("actor", "human:<name>");
        (
            format!(" To go on now: {command}"),
            format!("現在就繼續：{command}"),
        )
    } else {
        (String::new(), String::new())
    };
    let pool = pool_key
        .split_once('#')
        .map_or_else(|| runtime.to_owned(), |(_, pool)| pool.to_owned());
    QuotaHold {
        limits: Vec::new(),
        runtime: runtime.into(),
        pool: pool.clone(),
        quota_group: QuotaGroup {
            pool,
            model_scope: None,
        },
        window: DAILY_WINDOW.into(),
        exhausted: false,
        source: wefton_feature_ports::usage::QuotaHoldSource::Counted,
        resets_at: Some(UNIX_EPOCH + Duration::from_millis(until_ms)),
        hint: format!(
            "Pool {pool_key} held: its usage cannot be read and {used} of the {limit} turns a day set in usage.fallback_turns_per_day are used. It goes on by itself at {until} (local midnight), or as soon as the usage can be read.{go} / 配額池 {pool_key} 暫停：讀不到用量，且 usage.fallback_turns_per_day 設定的每日 {limit} 回合已用 {used}。{until}（本地午夜）會自動繼續，讀得到用量時也會繼續。{go_zh}"
        ),
    }
}

type Running = BTreeSet<(usize, String, String)>;
static RUNNING: OnceLock<Mutex<Running>> = OnceLock::new();
static IDLE: Condvar = Condvar::new();

fn running() -> std::sync::MutexGuard<'static, Running> {
    RUNNING
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Returns when no background read is running.
pub fn wait_for_background_reads() {
    let mut set = running();
    while !set.is_empty() {
        set = IDLE
            .wait(set)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

struct Finished((usize, String, String));

impl Drop for Finished {
    fn drop(&mut self) {
        running().remove(&self.0);
        IDLE.notify_all();
    }
}

/// True when the last read of this source failed. A turn never waits for such a
/// source: it is read again beside the turn, once its growing pause is over.
pub(crate) fn retried_beside_turns(
    owner: &PacingCompose,
    binding: &UsageBinding,
    family: &SourceFamily,
    now: SystemTime,
) -> bool {
    let Ok((failures, Some(last))) = crate::read_state::failed_streak(&owner._state, binding)
    else {
        return false;
    };
    if failures == 0 {
        return false;
    }
    let due = last
        .checked_add(retry_delay(failures))
        .is_none_or(|at| at <= now);
    let key = (
        Arc::as_ptr(&owner._services) as usize,
        binding.project_id.clone(),
        binding.opaque_source_binding.clone(),
    );
    if due && running().insert(key.clone()) {
        let finished = Finished(key);
        let query = owner._report.query().clone();
        let binding = binding.clone();
        let family = family.clone();
        // A thread that cannot be started drops `finished`; the next turn asks
        // again.
        let _ = std::thread::Builder::new()
            .name("usage-read".into())
            .spawn(move || {
                let _finished = finished;
                let _ = crate::read_query::collect_binding(&query, &binding, &family, now);
            });
    }
    true
}

/// A turn without a good reading in a project whose person set a daily count.
#[allow(clippy::too_many_arguments)]
pub(super) fn admit_counted(
    owner: &PacingCompose,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    project: &str,
    agent: Option<&str>,
    runtime: &str,
    pool_key: String,
    account: Option<&str>,
    snapshot: Option<&UsageReadSnapshot>,
    source: Option<&str>,
    limit: u64,
    zone: Option<&str>,
    actor: &str,
    now: SystemTime,
) -> Result<QuotaOutcome, WeftonError> {
    let (day_start, day_end) = day_bounds(owner, zone, now);
    let used = crate::budget::count_pool_turns_since(
        owner._report.budget(),
        project,
        runtime,
        &pool_key,
        day_start,
    )?;
    // A turn that gave up on a read another turn started does not know how it
    // ends, and says nothing: the turn that reads says it, with the true cause.
    // Asked first and read again after, so that a read ending in between is
    // seen.
    let running = snapshot
        .is_some_and(|s| super::live::read_in_flight(owner, &s.binding.opaque_source_binding));
    let fresh = snapshot
        .map(|s| owner._reads.snapshot(&s.binding))
        .transpose()?;
    let later = snapshot.zip(fresh.as_ref()).is_some_and(|(old, new)| {
        let now = &new.health.latest_attempt;
        let failed = now.status == ReadAttemptStatus::Failed && !now.attempt_id.is_empty();
        let answered = now.status == ReadAttemptStatus::Success
            && now.attempt_id != old.health.latest_attempt.attempt_id;
        !failed && (running || answered)
    });
    let snapshot = fresh.as_ref();
    let cause = snapshot
        .and_then(|s| s.health.latest_attempt.reason.clone())
        .unwrap_or_else(|| "no_data".into());
    let next_try = snapshot
        .filter(|s| s.health.latest_attempt.status == ReadAttemptStatus::Failed)
        .and_then(|s| {
            let binding = &s.binding;
            let (failures, last) = crate::read_state::failed_streak(&owner._state, binding).ok()?;
            last?.checked_add(retry_delay(failures))
        })
        .map(millis);
    let last_ok = snapshot.and_then(|s| s.health.last_success_at).map(millis);
    let source_name = source.unwrap_or("none");
    let again = next_try.map_or_else(String::new, |at| {
        format!(
            " It is read again from {}. / {} 起會再讀。",
            utc(at),
            utc(at)
        )
    });
    let message = format!(
        "The usage of pool {pool_key} cannot be read ({cause}). Work goes on, limited to the {limit} turns a day set in usage.fallback_turns_per_day ({used} used today).{again} / 讀不到配額池 {pool_key} 的用量（{cause}）。工作照常進行，但受 usage.fallback_turns_per_day 的每日 {limit} 回合限制（今天已用 {used}）。"
    );
    if !later {
        record_notice_once(
            owner,
            lock,
            project,
            runtime,
            &pool_key,
            &format!(
                "degraded:{pool_key}:{source_name}:{cause}:{}",
                last_ok.map_or_else(|| "none".into(), |ms| ms.to_string())
            ),
            "usage_unreadable",
            &message,
            actor,
            now,
        )?;
    }
    // Eight tenths, rounded up, counting the turn asked for.
    let near_limit = used.saturating_add(1) >= limit.saturating_mul(4).div_ceil(5);
    let episode = format!("fallback80:{pool_key}:{day_start}:{limit}");
    if near_limit {
        let held = wefton_foundation::redact::held_value_registry();
        let account = account.map(|name| {
            wefton_contracts::outside_text::OutsideText::new(name).plain_for_person(
                &held,
                wefton_contracts::outside_text::PersonStyle::OneLine,
                80,
            )
        });
        let account_en = account.as_deref().unwrap_or("not specified");
        let account_zh = account.as_deref().unwrap_or("未指定");
        let raise =
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "limits", "set"])
                .arg(format!(
                    "usage.fallback_turns_per_day={}",
                    limit.saturating_mul(2).min(MAX_FALLBACK_TURNS_PER_DAY)
                ))
                .flag("project", project)
                .flag_raw("actor", "human:<name>");
        let message = format!(
            "Pool {pool_key}, account {account_en}, day beginning {} UTC: {used} of {limit} turns used; usage cannot be read. At {limit} it waits until {}. To raise it: {raise} / 配額池 {pool_key}，帳戶 {account_zh}，當日開始 {} UTC：已用 {used}/{limit} 回合且讀不到用量；到 {limit} 會等到 {}。調高：上面的指令。",
            utc(day_start),
            utc(day_end),
            utc(day_start),
            utc(day_end),
        );
        record_notice_once(
            owner,
            lock,
            project,
            runtime,
            &pool_key,
            &episode,
            "usage_turns_near_limit",
            &message,
            actor,
            now,
        )?;
        // Even an already held admission can finish an interrupted send,
        // or be the first to see a limit lowered below today's use.
        if let Some(agent) = agent {
            let start = utc(day_start);
            let end = utc(day_end);
            let warning = format!(
                "usage_turns_near_limit: {pool_key}, account {account_en}, day beginning {start} UTC. Usage unreadable. At {limit} turns, work waits until {end} UTC. / 配額池 {pool_key}，帳戶 {account_zh}，當日開始 {start} UTC。讀不到用量，滿 {limit} 回合後會等到 {end} UTC。"
            );
            super::live::deliver_limit_notice(owner, lock, project, agent, &episode, warning)?;
        }
    }
    if used >= limit {
        let held = cap_hold(project, runtime, &pool_key, used, limit, day_end);
        record_hold(owner, project, actor, &held, None)?;
        return Ok(QuotaOutcome::Held(held));
    }
    Ok(QuotaOutcome::Admit(crate::budget::PoolAdmissionSpec {
        pool_key,
        mode: crate::budget::PoolAdmissionMode::Fallback { daily_limit: limit },
        sample_id: None,
        sample_observed_at_ms: snapshot.map(|s| millis(s.observed_at_utc)),
        reset_at_ms: Some(day_end),
        source_generation: source.map(str::to_owned),
        next_probe_ms: Some(next_try.unwrap_or(day_end).min(day_end)),
        decision: "admit_fallback".into(),
    }))
}
