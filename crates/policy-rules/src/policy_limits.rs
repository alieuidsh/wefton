mod routing_limits;
mod task_budget;

use crate::rbac::AgentRole;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTurnLimits {
    pub max_turn_ms: Option<u64>,
    pub stall_ms: Option<u64>,
}

pub fn validate_limits(
    limits: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let Some(map) = obj(limits) else {
        return Err(bad(
            "policy.limits must be an object",
            "limits_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, ORDER) {
        let message = format!("unknown policy.limits key: {key}");
        return Err(bad(&message, "limits_invalid", &[("key", key)]));
    }
    let mut stored = map.clone();
    for &key in ORDER {
        let Some(value) = map.get(key) else {
            continue;
        };
        let checked = match key {
            "accounting" => accounting(value),
            "project_env" => project_env(value),
            "runtime_rpm" => runtime_rpm(value),
            "runtimes" => runtimes(value),
            "budget" => budget(value),
            "task_budget" => task_budget::validate(value),
            "audit" => audit(value),
            "retry" => retry(value),
            "timeouts" => timeouts(value),
            "session" => session_limits(value),
            "steer" => steer(value),
            "runner" => runner(value),
            "review" => review(value),
            "maintenance" => maintenance(value),
            "library" => library(value),
            "retention" => retention(value),
            "routing" | "catalog" | "probe" | "tune" | "embedding" => {
                routing_limits::validate(key, value)
            }
            "skills" => skills(value),
            "optimize" => optimize(value),
            "usage" => usage(value),
            "images" => images(value),
            "heartbeat_s" => heartbeat(value),
            "prompt_profiles" => prompt_profiles(value),
            "tokensave" => tokensave(value),
            "memory" => memory_section(value),
            "disk" => disk_section(value),
            "cpu" => cpu_section(value),
            "entries" => entries_section(value),
            "cargo_home" => cargo_home_section(value),
            _ => checks_run(value),
        }?;
        stored.insert(key.to_string(), checked);
    }
    Ok(JsonValue::Object(stored))
}

pub fn validate_session_limits(
    session: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    session_limits(session)
}

pub fn session_turn_limits_of(
    limits: &wefton_foundation::core_error::JsonValue,
    role: crate::rbac::AgentRole,
) -> crate::policy_limits::SessionTurnLimits {
    let key = match role {
        AgentRole::Leader => "leader",
        AgentRole::Worker
        | AgentRole::Researcher
        | AgentRole::Dispatcher
        | AgentRole::Integrator => "worker",
        AgentRole::Reviewer => "reviewer",
    };
    let session = get(limits, "session");
    SessionTurnLimits {
        max_turn_ms: session
            .and_then(|s| get(s, "max_turn_minutes"))
            .and_then(|m| get(m, key))
            .and_then(minutes_ms),
        stall_ms: session
            .and_then(|s| get(s, "stall_minutes"))
            .and_then(minutes_ms),
    }
}

/// Former settings kept readable in stored policy so doctor can name them.
pub const REMOVED_SETTINGS: &[&str] = &[
    "accounting.budgets",
    "accounting.enabled",
    "audit.max_segment_bytes",
    "budget.on_exceed",
    "catalog",
    "checks_run",
    "embedding",
    "images.auto_update_with_project_env",
    "images.check_hours",
    "images.lease_minutes",
    "images.update_policy",
    "images.watch",
    "maintenance.models",
    "maintenance.reprobe_hours",
    "probe",
    "project_env.max_bases",
    "retention.agent_cache_days",
    "retention.agent_cache_max_mb",
    "retention.auto",
    "retention.cache_days",
    "retention.check_hours",
    "retention.image_unused_days",
    "retention.keep_image_tags",
    "retention.keep_previous_days",
    "retention.mcp_servers_days",
    "retention.orphan_volume_days",
    "retention.sessions_days",
    "retention.skills_days",
    "retry.baseDelayMs",
    "retry.maxAttempts",
    "retry.maxDelayMs",
    "retry.max_reset_wait_minutes",
    "routing",
    "runner.maxConsecutiveFailures",
    "runner.maxConsecutiveRuntimeBusy",
    "runner.max_restarts",
    "runner.paused",
    "runner.restart_window_seconds",
    "runtime_rpm",
    "steer.burst",
    "steer.maxPerTurn",
    "steer.refillPerMinute",
    "tune",
    "usage.idle_reminder",
    "usage.reset_countdown_hours",
    "usage.runtimes",
    "usage.step_percent",
    "usage.weekly_step_percent",
];

pub fn removed_settings(limits: &JsonValue) -> impl Iterator<Item = &'static str> + '_ {
    REMOVED_SETTINGS.iter().copied().filter(move |key| {
        if *key == "routing"
            && let Some(JsonValue::Object(fields)) = get(limits, key)
        {
            return fields.keys().any(|name| name != "allow_api_key_models");
        }
        key.split('.')
            .try_fold(limits, |value, part| get(value, part))
            .is_some()
    })
}

/// Whether the leader can steer a seat through `message send`.
pub fn steering_enabled(limits: &JsonValue) -> bool {
    get(limits, "steer").and_then(|section| get(section, "enabled"))
        != Some(&JsonValue::Bool(false))
}

pub fn default_limits() -> wefton_foundation::core_error::JsonValue {
    JsonValue::Object(Map::new())
}

pub fn validate_heartbeat_limit(
    value: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    heartbeat(value)
}

pub fn maintenance_defaults() -> wefton_foundation::core_error::JsonValue {
    let entries = [
        ("interval_hours", num(6)),
        ("reprobe_hours", num(12)),
        ("models", text("dry")),
    ];
    JsonValue::Object(object(&entries))
}

/// The build cache sizes in the project's `retention` limits, in bytes,
/// plus one slot's entry cap.
pub fn cargo_cache_settings(retention: &JsonValue) -> (Option<u64>, Option<u64>, Option<u64>) {
    let bytes = |key| {
        let gib = match get(retention, key)? {
            JsonValue::Number(JsonNumber::Signed(n)) => *n as f64,
            JsonValue::Number(JsonNumber::Unsigned(n)) => *n as f64,
            JsonValue::Number(JsonNumber::Float(n)) => *n,
            _ => return None,
        };
        Some((gib * 1_073_741_824.0) as u64)
    };
    let entries = || {
        let value = get(retention, "build_cache_project_entries")?;
        match value {
            JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
            JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
            JsonValue::Number(JsonNumber::Float(n)) => {
                (n.is_finite() && *n == n.round() && *n >= 1.0).then_some(*n as u64)
            }
            _ => None,
        }
    };
    (
        bytes("build_cache_project_gb"),
        bytes("build_cache_total_gb"),
        entries(),
    )
}

pub fn retention_limits_of(limits: &JsonValue) -> Outcome {
    let map =
        obj(limits).ok_or_else(|| bad("policy.limits must be an object", "limits_invalid", &[]))?;
    let mut effective: Map = RETENTION_DEFAULTS
        .iter()
        .map(|(key, value)| ((*key).to_string(), num(*value)))
        .collect();
    effective.insert("audit_segments_days".to_string(), JsonValue::Null);
    effective.insert("audit_max_total_mb".to_string(), num(200));
    effective.insert("message_archive_hours".to_string(), num(24));
    effective.extend(
        HOST_RETENTION_DEFAULTS
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone())),
    );
    if let Some(stored) = map.get("retention") {
        retention(stored)?;
        if let JsonValue::Object(overrides) = stored {
            effective.extend(overrides.clone());
        }
    }
    Ok(JsonValue::Object(effective))
}

pub const TOKENSAVE_COST_SCORING_DEFAULT: &str = "enabled";
pub const TOKENSAVE_PREFIX_GUARD_DEFAULT: &str = "enforce";
pub const TOKENSAVE_PRUNING_DEFAULT: &str = "role-scoped";

pub fn cost_scoring_enabled(limits: &JsonValue) -> bool {
    tokensave_setting(limits, "cost_scoring", TOKENSAVE_COST_SCORING_DEFAULT) == "enabled"
}

pub fn project_limits_value(policy: &JsonValue) -> &JsonValue {
    get(policy, "limits").unwrap_or(&JsonValue::Null)
}

pub const DEFAULT_MAX_MESSAGE_FAILURES: u64 = 2;

pub fn message_failure_limit(limits: &JsonValue) -> u64 {
    let limit = get(limits, "runner")
        .and_then(|runner| get(runner, "maxMessageFailures"))
        .and_then(int)
        .and_then(|limit| u64::try_from(limit).ok());
    limit
        .filter(|limit| (1..=20).contains(limit))
        .unwrap_or(DEFAULT_MAX_MESSAGE_FAILURES)
}

pub fn prefix_guard_enabled(limits: &JsonValue) -> bool {
    tokensave_setting(limits, "prefix_guard", TOKENSAVE_PREFIX_GUARD_DEFAULT) != "off"
}

pub fn role_tool_pruning(limits: &JsonValue) -> bool {
    tokensave_setting(limits, "pruning", TOKENSAVE_PRUNING_DEFAULT) == "role-scoped"
}

fn tokensave_setting<'a>(limits: &'a JsonValue, key: &str, default: &'a str) -> &'a str {
    str_of(get(limits, "tokensave").and_then(|section| get(section, key))).unwrap_or(default)
}

/// Cost is a tie-breaker in dispatch routing. Disabling it gives each model
/// the same rank while retaining the rest of the route's ordering.
pub fn dispatch_cost_rank(limits: &JsonValue, rank: u32) -> u32 {
    let mode = str_of(get(limits, "tokensave").and_then(|section| get(section, "cost_scoring")))
        .unwrap_or(TOKENSAVE_COST_SCORING_DEFAULT);
    if mode == "disabled" { 2 } else { rank }
}

pub fn tokensave_defaults() -> wefton_foundation::core_error::JsonValue {
    let entries = [
        ("cost_scoring", text(TOKENSAVE_COST_SCORING_DEFAULT)),
        ("prefix_guard", text(TOKENSAVE_PREFIX_GUARD_DEFAULT)),
        ("pruning", text(TOKENSAVE_PRUNING_DEFAULT)),
    ];
    JsonValue::Object(object(&entries))
}

pub fn usage_defaults() -> wefton_foundation::core_error::JsonValue {
    let entries = [
        ("check_minutes", num(30)),
        ("step_percent", num(10)),
        ("weekly_step_percent", num(5)),
        ("runtimes", JsonValue::Null),
        ("block_on_exhausted", JsonValue::Bool(true)),
        ("reset_countdown_hours", num(5)),
        ("idle_reminder", idle_reminder_defaults()),
    ];
    JsonValue::Object(object(&entries))
}

pub fn idle_reminder_defaults() -> wefton_foundation::core_error::JsonValue {
    let entries = [
        ("enabled", JsonValue::Bool(false)),
        ("idle_hours", num(8)),
        ("min_remaining_percent", num(50)),
        ("repeat_hours", num(8)),
        ("runtimes", JsonValue::Null),
        ("notify", JsonValue::Array(vec![text("leader")])),
    ];
    JsonValue::Object(object(&entries))
}

type Map = BTreeMap<String, JsonValue>;
type Outcome = Result<JsonValue, WeftonError>;
type Check = Result<(), WeftonError>;

const MAX_SAFE: i64 = (1 << 53) - 1;

const ORDER: &[&str] = &[
    "library",
    "accounting",
    "project_env",
    "runtime_rpm",
    "runtimes",
    "budget",
    "task_budget",
    "audit",
    "retry",
    "timeouts",
    "session",
    "steer",
    "runner",
    "review",
    "maintenance",
    "retention",
    "routing",
    "catalog",
    "probe",
    "tune",
    "embedding",
    "optimize",
    "usage",
    "images",
    "heartbeat_s",
    "checks_run",
    "prompt_profiles",
    "skills",
    "tokensave",
    "memory",
    "disk",
    "cpu",
    "entries",
    "cargo_home",
];

fn runtimes(value: &JsonValue) -> Outcome {
    let section = Sec("runtimes", "limits_invalid");
    let map = section.dict(value)?;
    section.known(map, &["auto_update", "wefton_release_check"])?;
    section.flag(map, "auto_update")?;
    section.flag(map, "wefton_release_check")?;
    Ok(value.clone())
}

fn tokensave(value: &JsonValue) -> Outcome {
    let section = Sec("tokensave", "limits_invalid");
    let map = section.dict(value)?;
    section.known(map, &["cost_scoring", "prefix_guard", "pruning"])?;
    section.choice(map, "cost_scoring", &["enabled", "disabled"])?;
    section.choice(map, "prefix_guard", &["enforce", "warn", "off"])?;
    section.choice(map, "pruning", &["off", "role-scoped"])?;
    Ok(value.clone())
}

fn prompt_profiles(value: &JsonValue) -> Result<JsonValue, WeftonError> {
    let valid = obj(value).is_some_and(|profiles| {
        profiles.iter().all(|(key, value)| {
            !key.is_empty()
                && matches!(value, JsonValue::String(profile) if matches!(profile.as_str(), "worker" | "engineer" | "researcher" | "dispatcher"))
        })
    });
    if valid {
        Ok(value.clone())
    } else {
        Err(bad(
            "invalid prompt profiles",
            "prompt_profiles_invalid",
            &[],
        ))
    }
}

const SESSION_ROLES: [&str; 3] = ["leader", "reviewer", "worker"];

const HEARTBEAT_MAX_S: i64 = 3600;
const START_RETRY_MAX_S: i64 = 3600;
const AUDIT_SEGMENT_DEFAULT: i64 = 5_242_880;
const MAX_RUNTIME_RPM: i64 = 10_000;

const RUNNER_KEYS: [&str; 20] = [
    "memory_floor_mb",
    "maxConcurrent",
    "perRuntime",
    "maxStartsPerRound",
    "stallMs",
    "stall_kill_minutes",
    "stall_busy_kill_minutes",
    "stallKillGraceMs",
    "alert_first_minutes",
    "alert_repeat_cap_minutes",
    "idle_exit_minutes",
    "stay_resident",
    "auto_start",
    "maxConsecutiveFailures",
    "maxConsecutiveRuntimeBusy",
    "rate_limit_backoff_max_minutes",
    "maxMessageFailures",
    "max_restarts",
    "restart_window_seconds",
    "paused",
];

const RUNNER_MAXIMA: [(&str, i64); 12] = [
    ("maxConcurrent", 100),
    ("maxStartsPerRound", 100),
    ("stallMs", 86_400_000),
    ("stallKillGraceMs", 10_000),
    ("alert_first_minutes", 1440),
    ("alert_repeat_cap_minutes", 1440),
    ("maxConsecutiveFailures", 100),
    ("maxConsecutiveRuntimeBusy", 1000),
    ("rate_limit_backoff_max_minutes", 1440),
    ("maxMessageFailures", 20),
    ("max_restarts", 100),
    ("restart_window_seconds", 86_400),
];

const RETENTION_DEFAULTS: [(&str, i64); 16] = [
    ("messages_days", 7),
    ("tasks_days", 14),
    ("approvals_days", 14),
    ("sessions_days", 7),
    ("skills_days", 14),
    ("mcp_servers_days", 14),
    ("agent_cache_days", 30),
    ("agent_cache_max_mb", 512),
    ("check_hours", 24),
    ("image_unused_days", 14),
    ("keep_previous_days", 7),
    ("worktree_days", 14),
    ("reports_days", 90),
    ("reports_max_mb", 200),
    ("review_copies_retained_days", 14),
    ("review_copies_retained_max_mb", 2048),
];

const METRICS: [&str; 6] = [
    "input",
    "output",
    "cacheRead",
    "cacheWrite",
    "total",
    "money",
];

const BASES: [&str; 3] = [
    "cli_calculated_estimate",
    "reported_amount_unknown_basis",
    "provider_reported_charge",
];

struct Sec(&'static str, &'static str);

const PROJECT_ENV: Sec = Sec("project_env", "project_env_limit_invalid");
const RUNTIME_RPM: Sec = Sec("runtime_rpm", "runtime_rpm_invalid");
const AUDIT: Sec = Sec("audit", "audit_limits_invalid");
const RETRY: Sec = Sec("retry", "retry_invalid");
const TIMEOUTS: Sec = Sec("timeouts", "timeouts_invalid");
const STEER: Sec = Sec("steer", "steer_invalid");
const RUNNER: Sec = Sec("runner", "runner_invalid");
const OPTIMIZE: Sec = Sec("optimize", "optimize_invalid");
const REVIEW: Sec = Sec("review", "review_limits_invalid");
const MAINTENANCE: Sec = Sec("maintenance", "maintenance_invalid");
const RETENTION: Sec = Sec("retention", "retention_invalid");
const USAGE: Sec = Sec("usage", "usage_limits_invalid");
const IMAGES: Sec = Sec("images", "images_limits_invalid");
const HEARTBEAT: Sec = Sec("heartbeat_s", "heartbeat_invalid");
const SESSION: Sec = Sec("session", "session_limits_invalid");

impl Sec {
    fn dict<'a>(&self, value: &'a JsonValue) -> Result<&'a Map, WeftonError> {
        obj(value).ok_or_else(|| self.bare(&format!("policy.limits.{} must be an object", self.0)))
    }

    fn bare(&self, message: &str) -> WeftonError {
        bad(message, self.1, &[])
    }

    fn err(&self, key: &str, what: &str) -> WeftonError {
        bad(
            &format!("policy.limits.{}.{key} {what}", self.0),
            self.1,
            &[("key", key)],
        )
    }

    fn known(&self, map: &Map, keys: &[&str]) -> Check {
        unknown(map, keys).map_or(Ok(()), |key| Err(self.err(key, "is not a known setting")))
    }

    fn int(&self, map: &Map, key: &str, lo: i64, hi: i64) -> Check {
        let what = format!("must be a whole number from {lo} to {hi}");
        ok_if(opt_range(map.get(key), lo, hi), || self.err(key, &what))
    }

    fn flag(&self, map: &Map, key: &str) -> Check {
        let holds = map.get(key).is_none_or(|v| matches!(v, JsonValue::Bool(_)));
        ok_if(holds, || self.err(key, "must be true or false"))
    }

    fn choice(&self, map: &Map, key: &str, list: &[&str]) -> Check {
        let what = format!("must be one of {}", list.join(", "));
        ok_if(map.get(key).is_none_or(|v| one_of(v, list)), || {
            self.err(key, &what)
        })
    }
}

fn ok_if(holds: bool, refuse: impl FnOnce() -> WeftonError) -> Check {
    if holds { Ok(()) } else { Err(refuse()) }
}

fn bad(message: &str, reason: &str, extra: &[(&str, &str)]) -> WeftonError {
    let mut details = Map::new();
    details.insert("reason".to_string(), text(reason));
    for (name, value) in extra {
        details.insert((*name).to_string(), text(value));
    }
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

fn budget_bad(message: &str, runtime: Option<&str>, key: Option<&str>) -> WeftonError {
    let mut extra = Vec::new();
    if let Some(runtime) = runtime {
        extra.push(("runtime", runtime));
    }
    if let Some(key) = key {
        extra.push(("key", key));
    }
    bad(message, "budget_invalid", &extra)
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn num(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::from_i64(value))
}

fn object(entries: &[(&str, JsonValue)]) -> Map {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

fn obj(value: &JsonValue) -> Option<&Map> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    obj(value)?.get(key)
}

fn unknown<'a>(map: &'a Map, allowed: &[&str]) -> Option<&'a str> {
    map.keys()
        .map(String::as_str)
        .find(|key| !allowed.contains(key))
}

fn int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Number(number) => number
            .as_i64()
            .filter(|n| (-MAX_SAFE..=MAX_SAFE).contains(n)),
        _ => None,
    }
}

fn in_range(value: &JsonValue, lo: i64, hi: i64) -> bool {
    int(value).is_some_and(|n| (lo..=hi).contains(&n))
}

fn opt_range(value: Option<&JsonValue>, lo: i64, hi: i64) -> bool {
    value.is_none_or(|v| in_range(v, lo, hi))
}

fn one_of(value: &JsonValue, list: &[&str]) -> bool {
    str_of(Some(value)).is_some_and(|s| list.contains(&s))
}

fn str_of(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn is_plugin_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.len() <= 128
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn id_at<'a>(map: &'a Map, key: &str) -> Option<&'a str> {
    str_of(map.get(key)).filter(|s| is_plugin_id(s))
}

fn choice_at<'a>(map: &'a Map, key: &str, list: &[&str]) -> Option<&'a str> {
    str_of(map.get(key)).filter(|s| list.contains(s))
}

fn plugin_list(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Array(items) if items.len() <= 16 && items.iter().all(one_of_id))
}

fn one_of_id(value: &JsonValue) -> bool {
    str_of(Some(value)).is_some_and(is_plugin_id)
}

fn valid_minutes(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Null)
        || int(value)
            .is_some_and(|n| n > 0 && n.checked_mul(60_000).is_some_and(|ms| ms <= MAX_SAFE))
}

fn minutes_ms(value: &JsonValue) -> Option<u64> {
    u64::try_from(int(value)?).ok()?.checked_mul(60_000)
}

fn amount_ok(amount: &str) -> bool {
    let (whole, fraction) = match amount.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (amount, None),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let whole_ok = whole == "0"
        || (whole.len() <= 40
            && whole.starts_with(|c: char| ('1'..='9').contains(&c))
            && digits(whole));
    let fraction_ok = fraction.is_none_or(|f| (1..=18).contains(&f.len()) && digits(f));
    whole_ok && fraction_ok && amount.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

fn accounting(value: &JsonValue) -> Outcome {
    let fail = || {
        bad(
            "invalid accounting policy",
            "accounting_policy_invalid",
            &[],
        )
    };
    let map = obj(value)
        .filter(|m| unknown(m, &["enabled", "budgets"]).is_none())
        .ok_or_else(fail)?;
    let enabled = match map.get("enabled") {
        None => false,
        Some(JsonValue::Bool(on)) => *on,
        Some(_) => return Err(fail()),
    };
    let items: &[JsonValue] = match map.get("budgets") {
        None => &[],
        Some(JsonValue::Array(list)) => list,
        Some(_) => return Err(fail()),
    };
    let mut ids = Vec::new();
    let budgets = items
        .iter()
        .map(|item| accounting_budget(item, &mut ids))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(fail)?;
    let entries = [
        ("enabled", JsonValue::Bool(enabled)),
        ("budgets", JsonValue::Array(budgets)),
    ];
    Ok(JsonValue::Object(object(&entries)))
}

fn accounting_budget<'a>(item: &'a JsonValue, ids: &mut Vec<&'a str>) -> Option<JsonValue> {
    let keys = [
        "id",
        "version",
        "scope",
        "scopeId",
        "metric",
        "amount",
        "currency",
        "basis",
        "unit",
        "thresholds",
        "window",
    ];
    let b = obj(item).filter(|b| unknown(b, &keys).is_none())?;
    let id = id_at(b, "id").filter(|id| !ids.contains(id))?;
    ids.push(id);
    b.get("version").and_then(int).filter(|n| *n >= 1)?;
    let scope = choice_at(b, "scope", &["project", "agent", "task"])?;
    if scope != "project" {
        id_at(b, "scopeId")?;
    }
    if b.get("window").is_some_and(|w| *w != text("utc_month")) {
        return None;
    }
    let metric = choice_at(b, "metric", &METRICS)?;
    let amount = str_of(b.get("amount")).filter(|a| amount_ok(a))?;
    let money_ok = str_of(b.get("currency"))
        .is_some_and(|c| c.len() == 3 && c.bytes().all(|x| x.is_ascii_uppercase()))
        && choice_at(b, "basis", &BASES).is_some()
        && id_at(b, "unit").is_some();
    let plain = ["currency", "basis", "unit"]
        .iter()
        .all(|k| !b.contains_key(*k))
        && !amount.contains('.');
    if (metric == "money" && !money_ok) || (metric != "money" && !plain) {
        return None;
    }
    let mut thresholds: Vec<i64> = match b.get("thresholds") {
        None | Some(JsonValue::Null) => vec![80, 100],
        Some(JsonValue::Array(items)) => items.iter().map(int).collect::<Option<_>>()?,
        Some(_) => return None,
    };
    thresholds.sort_unstable();
    let list_ok = !thresholds.is_empty()
        && thresholds.iter().all(|n| (1..=100).contains(n))
        && thresholds.windows(2).all(|pair| pair[0] != pair[1]);
    if !list_ok {
        return None;
    }
    let mut stored = b.clone();
    let scope_id = if scope == "project" {
        JsonValue::Null
    } else {
        text(id_at(b, "scopeId")?)
    };
    stored.insert("scopeId".to_string(), scope_id);
    stored.insert("window".to_string(), text("utc_month"));
    stored.insert(
        "thresholds".to_string(),
        JsonValue::Array(thresholds.into_iter().map(num).collect()),
    );
    Some(JsonValue::Object(stored))
}

fn project_env(value: &JsonValue) -> Outcome {
    let map = PROJECT_ENV.dict(value)?;
    if map.keys().any(|key| key != "max_bases") || !opt_range(map.get("max_bases"), 1, 8) {
        return Err(PROJECT_ENV.err("max_bases", "must be a whole number from 1 to 8"));
    }
    Ok(value.clone())
}

fn runtime_rpm(value: &JsonValue) -> Outcome {
    for (runtime, turns) in RUNTIME_RPM.dict(value)? {
        if runtime.trim().is_empty() || !in_range(turns, 1, MAX_RUNTIME_RPM) {
            let message = format!(
                "policy.limits.runtime_rpm.{runtime} must be a whole number from 1 to {MAX_RUNTIME_RPM}"
            );
            return Err(bad(
                &message,
                RUNTIME_RPM.1,
                &[("runtime", runtime.as_str())],
            ));
        }
    }
    Ok(value.clone())
}

fn budget(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(budget_bad(
            "policy.limits.budget must be an object",
            None,
            None,
        ));
    };
    if let Some(key) = unknown(map, &["runtimes", "default", "on_exceed"]) {
        let message = format!("policy.limits.budget.{key} is not a known setting");
        return Err(budget_bad(&message, None, Some(key)));
    }
    if map.get("on_exceed").is_some_and(|v| *v != text("hold")) {
        let message = "policy.limits.budget.on_exceed must be \"hold\"";
        return Err(budget_bad(message, None, Some("on_exceed")));
    }
    if let Some(runtimes) = map.get("runtimes") {
        let Some(entries) = obj(runtimes) else {
            return Err(budget_bad(
                "policy.limits.budget.runtimes must be an object",
                None,
                None,
            ));
        };
        for (runtime, entry) in entries {
            if !runtime_name_ok(runtime) {
                let message =
                    format!("policy.limits.budget.runtimes key \"{runtime}\" is not valid");
                return Err(budget_bad(&message, Some(runtime), Some("runtime")));
            }
            budget_entry(entry, Some(runtime))?;
        }
    }
    if let Some(default) = map.get("default") {
        budget_entry(default, None)?;
    }
    Ok(value.clone())
}

fn runtime_name_ok(name: &str) -> bool {
    name.split('.').all(|segment| {
        segment
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn budget_entry(entry: &JsonValue, runtime: Option<&str>) -> Check {
    let name = runtime.unwrap_or("default");
    let Some(map) = obj(entry) else {
        let message = format!("policy.limits.budget.{name} must be an object");
        return Err(budget_bad(&message, runtime, runtime.map(|_| "entry")));
    };
    if let Some(key) = unknown(map, &["max_turns", "window_minutes", "per_agent_max_turns"]) {
        let message = format!("policy.limits.budget.{name}.{key} is not a known setting");
        return Err(budget_bad(&message, runtime, Some(key)));
    }
    let max_turns_ok = map.get("max_turns").and_then(int).is_some_and(|n| n >= 1);
    let per_agent_ok = opt_range(map.get("per_agent_max_turns"), 1, MAX_SAFE);
    let window = map.get("window_minutes");
    let window_ok = window.is_none_or(|w| matches!(w, JsonValue::Null) || in_range(w, 1, MAX_SAFE));
    for (key, ok) in [
        ("max_turns", max_turns_ok),
        ("per_agent_max_turns", per_agent_ok),
        ("window_minutes", window_ok),
    ] {
        if !ok {
            let message =
                format!("policy.limits.budget.{name}.{key} must be a positive whole number");
            return Err(budget_bad(&message, runtime, Some(key)));
        }
    }
    Ok(())
}

fn audit(value: &JsonValue) -> Outcome {
    let map = AUDIT.dict(value)?;
    AUDIT.known(map, &["max_segment_bytes"])?;
    let mut stored = map.clone();
    match map.get("max_segment_bytes") {
        None => {
            stored.insert("max_segment_bytes".to_string(), num(AUDIT_SEGMENT_DEFAULT));
        }
        Some(bytes) if int(bytes).is_some_and(|n| n >= 0) => {}
        Some(_) => {
            let what = "must be a non-negative whole number (0 disables sealing)";
            return Err(AUDIT.err("max_segment_bytes", what));
        }
    }
    Ok(JsonValue::Object(stored))
}

fn retry(value: &JsonValue) -> Outcome {
    let map = RETRY.dict(value)?;
    let maxima = [
        ("maxAttempts", 10),
        ("baseDelayMs", 60_000),
        ("maxDelayMs", 600_000),
    ];
    for (key, max) in maxima
        .into_iter()
        .chain([("max_reset_wait_minutes", 10_080)])
    {
        RETRY.int(map, key, 1, max)?;
    }
    Ok(value.clone())
}

/// Timeouts for native and ACP turns without the stricter ledger caps. Missing keys retain their own
/// defaults, even when another timeout has been explicitly configured.
pub fn turn_timeouts_of(limits: &JsonValue) -> wefton_contracts::turn_contract::TurnTimeouts {
    let mut defaults = wefton_contracts::turn_contract::default_turn_timeouts();
    for (key, timeout) in [
        ("firstEventMs", &mut defaults.first_event_ms),
        ("idleMs", &mut defaults.idle_ms),
        ("toolMaxMs", &mut defaults.tool_ms),
        ("totalMs", &mut defaults.total_ms),
    ] {
        if let Some(ms) = get(limits, "timeouts")
            .and_then(|section| get(section, key))
            .and_then(int)
            && (1_000..=86_400_000).contains(&ms)
        {
            *timeout = ms as u64;
        }
    }
    defaults
}

fn timeouts(value: &JsonValue) -> Outcome {
    const KEYS: [&str; 4] = ["idleMs", "toolMaxMs", "totalMs", "firstEventMs"];
    let map = TIMEOUTS.dict(value)?;
    TIMEOUTS.known(map, &KEYS)?;
    for key in KEYS {
        TIMEOUTS.int(map, key, 1000, 86_400_000)?;
    }
    Ok(value.clone())
}

fn session_limits(value: &JsonValue) -> Outcome {
    let map = SESSION.dict(value)?;
    if let Some(key) = unknown(map, &["max_turn_minutes", "stall_minutes"]) {
        return Err(SESSION.bare(&format!(
            "policy.limits.session.{key} is not a known setting"
        )));
    }
    if map
        .get("stall_minutes")
        .is_some_and(|value| !valid_minutes(value))
    {
        return Err(SESSION
            .bare("policy.limits.session.stall_minutes must be a positive whole number or null"));
    }
    if let Some(turns) = map.get("max_turn_minutes") {
        let per_role = obj(turns).ok_or_else(|| {
            SESSION.bare("policy.limits.session.max_turn_minutes must be an object")
        })?;
        for (role, minutes) in per_role {
            let known = SESSION_ROLES.contains(&role.as_str());
            if !known || !valid_minutes(minutes) {
                let message = format!(
                    "policy.limits.session.max_turn_minutes.{role} must name a role and be a positive whole number or null"
                );
                return Err(SESSION.bare(&message));
            }
        }
    }
    Ok(value.clone())
}

fn steer(value: &JsonValue) -> Outcome {
    let map = STEER.dict(value)?;
    if map
        .get("enabled")
        .is_some_and(|v| !matches!(v, JsonValue::Bool(_)))
    {
        return Err(STEER.bare("policy.limits.steer.enabled must be true or false"));
    }
    STEER.int(map, "burst", 1, 100)?;
    STEER.int(map, "refillPerMinute", 0, 600)?;
    STEER.int(map, "maxPerTurn", 1, 10_000)?;
    Ok(value.clone())
}

fn optimize(value: &JsonValue) -> Outcome {
    let map = OPTIMIZE.dict(value)?;
    OPTIMIZE.known(map, &["mode"])?;
    OPTIMIZE.choice(map, "mode", &["auto", "propose", "off"])?;
    Ok(value.clone())
}

fn runner(value: &JsonValue) -> Outcome {
    let map = RUNNER.dict(value)?;
    RUNNER.known(map, &RUNNER_KEYS)?;
    for (key, max) in RUNNER_MAXIMA {
        RUNNER.int(map, key, 1, max)?;
    }
    RUNNER.flag(map, "paused")?;
    RUNNER.flag(map, "stay_resident")?;
    RUNNER.flag(map, "auto_start")?;
    RUNNER.int(map, "stall_kill_minutes", 0, 1440)?;
    RUNNER.int(map, "stall_busy_kill_minutes", 0, 1440)?;
    RUNNER.int(map, "idle_exit_minutes", 1, 1440)?;
    RUNNER.int(map, "memory_floor_mb", 0, 1_048_576)?;
    if let Some(per_runtime) = map.get("perRuntime") {
        let counts = obj(per_runtime)
            .ok_or_else(|| RUNNER.bare("policy.limits.runner.perRuntime must be an object"))?;
        for (name, count) in counts {
            if name.trim().is_empty() || !in_range(count, 1, 100) {
                let message = format!(
                    "policy.limits.runner.perRuntime.{name} must be a whole number from 1 to 100"
                );
                return Err(bad(
                    &message,
                    RUNNER.1,
                    &[("key", "perRuntime"), ("runtime", name.as_str())],
                ));
            }
        }
    }
    Ok(value.clone())
}

fn review(value: &JsonValue) -> Outcome {
    let map = REVIEW.dict(value)?;
    REVIEW.known(
        map,
        &[
            "max_rework_rounds",
            "unavailable_alert_threshold",
            "diversity",
            "automatic",
            "copy_max_bytes",
            "start_retry_s",
            "consumption_reminder_minutes",
            "blocks_after_first",
            "rerun_failed_once",
            "second_look_percent",
        ],
    )?;
    REVIEW.flag(map, "automatic")?;
    REVIEW.flag(map, "rerun_failed_once")?;
    REVIEW.choice(map, "blocks_after_first", &["all", "serious"])?;
    REVIEW.choice(
        map,
        "diversity",
        &["prefer", "require", "auto", "off", "runtime", "model"],
    )?;
    let copy_ok = map
        .get("copy_max_bytes")
        .is_none_or(|v| int(v).is_some_and(|n| n > 0));
    ok_if(copy_ok, || {
        REVIEW.err("copy_max_bytes", "must be a positive safe integer")
    })?;
    let retry_ok = map
        .get("start_retry_s")
        .is_none_or(|v| start_retry_value(v).is_some());
    ok_if(retry_ok, || {
        REVIEW.err(
            "start_retry_s",
            &format!("must be a whole number from 1 to {START_RETRY_MAX_S}"),
        )
    })?;
    REVIEW.int(map, "max_rework_rounds", 0, 20)?;
    REVIEW.int(map, "second_look_percent", 0, 100)?;
    REVIEW.int(map, "unavailable_alert_threshold", 1, 20)?;
    REVIEW.int(map, "consumption_reminder_minutes", 1, 15)?;
    Ok(value.clone())
}

/// Percentage of passing reviews selected for an independent second review.
/// A missing or invalid stored value is off.
pub fn second_look_percent_of(limits: &JsonValue) -> u8 {
    get(limits, "review")
        .and_then(|review| get(review, "second_look_percent"))
        .and_then(int)
        .and_then(|value| u8::try_from(value).ok())
        .filter(|value| *value <= 100)
        .unwrap_or(0)
}

const LIBRARY: Sec = Sec("library", "library_limits_invalid");

/// `limits.library.model_turns_per_run`: the most model turns one
/// `library index` run sends by itself.
fn library(value: &JsonValue) -> Outcome {
    let map = LIBRARY.dict(value)?;
    LIBRARY.known(map, &["model_turns_per_run"])?;
    LIBRARY.int(map, "model_turns_per_run", 0, 1000)?;
    Ok(value.clone())
}

fn maintenance(value: &JsonValue) -> Outcome {
    let map = MAINTENANCE.dict(value)?;
    MAINTENANCE.known(map, &["interval_hours", "reprobe_hours", "models"])?;
    MAINTENANCE.int(map, "interval_hours", 0, 720)?;
    MAINTENANCE.int(map, "reprobe_hours", 1, 720)?;
    MAINTENANCE.choice(map, "models", &["dry", "apply"])?;
    Ok(value.clone())
}

const HOST_RETENTION_DEFAULTS: [(&str, JsonValue); 10] = [
    ("auto", JsonValue::Bool(true)),
    (
        "keep_image_tags",
        JsonValue::Number(JsonNumber::Unsigned(2)),
    ),
    (
        "orphan_volume_days",
        JsonValue::Number(JsonNumber::Unsigned(7)),
    ),
    ("run_log_days", JsonValue::Number(JsonNumber::Unsigned(14))),
    ("temp_days", JsonValue::Number(JsonNumber::Unsigned(7))),
    ("cache_days", JsonValue::Number(JsonNumber::Unsigned(7))),
    (
        "disk_warn_percent",
        JsonValue::Number(JsonNumber::Unsigned(10)),
    ),
    ("disk_warn_gb", JsonValue::Number(JsonNumber::Unsigned(20))),
    (
        "disk_floor_percent",
        JsonValue::Number(JsonNumber::Unsigned(3)),
    ),
    ("disk_floor_gb", JsonValue::Number(JsonNumber::Unsigned(5))),
];

fn retention(value: &JsonValue) -> Outcome {
    let map = RETENTION.dict(value)?;
    let mut keys: Vec<&str> = RETENTION_DEFAULTS.iter().map(|(key, _)| *key).collect();
    keys.extend(HOST_RETENTION_DEFAULTS.iter().map(|(key, _)| *key));
    keys.push("audit_segments_days");
    keys.push("audit_max_total_mb");
    keys.push("message_archive_hours");
    // No default: absent reads as the built-in build folders.
    keys.push("copy_build_folders");
    keys.extend([
        "build_cache_project_gb",
        "build_cache_total_gb",
        "build_cache_project_entries",
    ]);
    RETENTION.known(map, &keys)?;
    RETENTION.flag(map, "auto")?;
    for (key, hi) in [
        ("keep_image_tags", 100),
        ("orphan_volume_days", 3650),
        ("run_log_days", 3650),
        ("temp_days", 3650),
        ("cache_days", 3650),
    ] {
        let valid = map.get(key).is_none_or(|v| match v {
            JsonValue::Number(JsonNumber::Signed(n)) => (1..=hi).contains(n),
            JsonValue::Number(JsonNumber::Unsigned(n)) => (1..=hi as u64).contains(n),
            _ => false,
        });
        ok_if(valid, || {
            RETENTION.err(key, &format!("must be a whole number from 1 to {hi}"))
        })?;
    }
    for (key, upper) in [
        ("disk_warn_percent", Some(100.0)),
        ("disk_warn_gb", None),
        ("disk_floor_percent", Some(100.0)),
        ("disk_floor_gb", None),
        ("build_cache_project_gb", None),
        ("build_cache_total_gb", None),
    ] {
        let valid = map.get(key).is_none_or(|v| {
            let n = match v {
                JsonValue::Number(JsonNumber::Signed(n)) => *n as f64,
                JsonValue::Number(JsonNumber::Unsigned(n)) => *n as f64,
                JsonValue::Number(JsonNumber::Float(n)) => *n,
                _ => return false,
            };
            n.is_finite() && n > 0.0 && upper.is_none_or(|max| n < max)
        });
        let what = if upper.is_some() {
            "must be a finite number greater than 0 and less than 100"
        } else {
            "must be a finite number greater than 0"
        };
        ok_if(valid, || RETENTION.err(key, what))?;
    }
    for (floor, warn, floor_default, warn_default) in [
        ("disk_floor_percent", "disk_warn_percent", 3.0, 10.0),
        ("disk_floor_gb", "disk_warn_gb", 5.0, 20.0),
    ] {
        let number = |key, default| match map.get(key) {
            Some(JsonValue::Number(JsonNumber::Signed(n))) => *n as f64,
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n as f64,
            Some(JsonValue::Number(JsonNumber::Float(n))) => *n,
            _ => default,
        };
        if number(floor, floor_default) >= number(warn, warn_default) {
            return Err(bad(
                &format!("{floor} must be lower than {warn} / {floor} 必須小於 {warn}"),
                "limits_invalid",
                &[],
            ));
        }
    }
    for (key, _) in RETENTION_DEFAULTS {
        let hi = if key == "check_hours" { 720 } else { 36_500 };
        RETENTION.int(map, key, 1, hi)?;
    }
    RETENTION.int(map, "message_archive_hours", 1, 720)?;
    RETENTION.int(map, "build_cache_project_entries", 1, i64::MAX)?;
    let segments = map.get("audit_segments_days");
    let segments_ok =
        segments.is_none_or(|v| matches!(v, JsonValue::Null) || in_range(v, 1, 36_500));
    let what = "must be null or a whole number from 1 to 36500";
    ok_if(segments_ok, || RETENTION.err("audit_segments_days", what))?;
    // A project's own build folders, added to the built-in ones when the sweep
    // looks at ignored files: folder names only, never paths.
    let folders_ok = map.get("copy_build_folders").is_none_or(|v| {
        if matches!(v, JsonValue::Null) {
            return true;
        }
        let JsonValue::Array(names) = v else {
            return false;
        };
        if names.is_empty() || names.len() > 32 {
            return false;
        }
        let mut seen = std::collections::BTreeSet::new();
        names.iter().all(|name| {
            let JsonValue::String(name) = name else {
                return false;
            };
            let clean = name.trim();
            !clean.is_empty()
                && clean.len() <= 64
                && clean != "."
                && clean != ".."
                && !clean.contains(['/', '\\'])
                && seen.insert(clean.to_string())
        })
    });
    ok_if(folders_ok, || {
        RETENTION.err(
            "copy_build_folders",
            "must be null or an array of 1 to 32 distinct folder names",
        )
    })?;
    Ok(value.clone())
}

fn usage_pacing(value: &JsonValue) -> Check {
    let section = Sec("usage.pacing", USAGE.1);
    let map = section.dict(value)?;
    section.known(map, &["enabled", "reserve_percent_by_runtime"])?;
    ok_if(
        map.get("enabled")
            .is_none_or(|v| matches!(v, JsonValue::Bool(_))),
        || section.err("enabled", "must be a boolean / 必須為布林值"),
    )?;
    if let Some(reserves) = map.get("reserve_percent_by_runtime") {
        let Some(entries) = obj(reserves) else {
            return Err(section.err(
                "reserve_percent_by_runtime",
                "must be an object / 必須為物件",
            ));
        };
        for (runtime, entry) in entries {
            if !runtime_name_ok(runtime) {
                return Err(section.err(
                    "reserve_percent_by_runtime",
                    "runtime key is invalid / 執行環境鍵無效",
                ));
            }
            ok_if(in_range(entry, 0, 100), || {
                section.err(
                    "reserve_percent_by_runtime",
                    "must be a whole number from 0 to 100 / 必須為 0 至 100 的整數",
                )
            })?;
        }
    }
    Ok(())
}

fn usage(value: &JsonValue) -> Outcome {
    let map = USAGE.dict(value)?;
    let keys = [
        "check_minutes",
        "step_percent",
        "weekly_step_percent",
        "runtimes",
        "block_on_exhausted",
        "reset_countdown_hours",
        "idle_reminder",
        "fallbackTurnsPerDay",
        "fallback_turns_per_day",
        "extra_spend_cents",
        "pacing",
        "display_zone",
    ];
    USAGE.known(map, &keys)?;
    let flag_ok = map
        .get("block_on_exhausted")
        .is_none_or(|v| matches!(v, JsonValue::Bool(_)));
    ok_if(flag_ok, || {
        USAGE.err("block_on_exhausted", "must be a boolean")
    })?;
    USAGE.int(map, "check_minutes", 0, 1440)?;
    USAGE.int(map, "step_percent", 1, 50)?;
    USAGE.int(map, "weekly_step_percent", 1, 50)?;
    USAGE.int(map, "reset_countdown_hours", 0, 48)?;
    USAGE.int(map, "fallbackTurnsPerDay", 1, MAX_SAFE)?;
    USAGE.int(map, "fallback_turns_per_day", 1, MAX_SAFE)?;
    USAGE.int(map, "extra_spend_cents", 0, i64::from(u32::MAX))?;
    if let (Some(camel), Some(snake)) = (
        map.get("fallbackTurnsPerDay").and_then(int),
        map.get("fallback_turns_per_day").and_then(int),
    ) && camel != snake
    {
        return Err(USAGE.err(
            "fallbackTurnsPerDay",
            "conflicts with fallback_turns_per_day / 與 fallback_turns_per_day 衝突",
        ));
    }
    ok_if(
        map.get("display_zone")
            .is_none_or(|v| str_of(Some(v)).is_some_and(|s| !s.trim().is_empty())),
        || {
            USAGE.err(
                "display_zone",
                "must be a non-empty string / 必須為非空字串",
            )
        },
    )?;
    ok_if(map.get("runtimes").is_none_or(plugin_list), || {
        USAGE.err("runtimes", "must be a list of plugin ids")
    })?;
    if let Some(pacing) = map.get("pacing") {
        usage_pacing(pacing)?;
    }
    if let Some(reminder) = map.get("idle_reminder") {
        idle_reminder(reminder)?;
    }
    Ok(value.clone())
}

fn idle_reminder(value: &JsonValue) -> Check {
    let section = Sec("usage.idle_reminder", USAGE.1);
    let map = section.dict(value)?;
    let keys = [
        "enabled",
        "idle_hours",
        "min_remaining_percent",
        "repeat_hours",
        "runtimes",
        "notify",
    ];
    section.known(map, &keys)?;
    section.flag(map, "enabled")?;
    section.int(map, "idle_hours", 1, 8760)?;
    section.int(map, "repeat_hours", 1, 8760)?;
    section.int(map, "min_remaining_percent", 0, 100)?;
    let runtimes_ok = map
        .get("runtimes")
        .is_none_or(|v| matches!(v, JsonValue::Null) || plugin_list(v));
    ok_if(runtimes_ok, || {
        section.err("runtimes", "must be null or a list of plugin ids")
    })?;
    let notify_ok = match map.get("notify") {
        None => true,
        Some(JsonValue::Array(items)) => {
            matches!(items.as_slice(), [item] if one_of(item, &["leader"]))
        }
        Some(_) => false,
    };
    ok_if(notify_ok, || {
        section.err("notify", "must be a list containing leader")
    })
}

fn images(value: &JsonValue) -> Outcome {
    let map = IMAGES.dict(value)?;
    let keys = [
        "check_hours",
        "lease_minutes",
        "watch",
        "auto_update_with_project_env",
        "update_policy",
    ];
    IMAGES.known(map, &keys)?;
    IMAGES.choice(map, "update_policy", &["auto", "manual", "notify"])?;
    IMAGES.flag(map, "auto_update_with_project_env")?;
    IMAGES.int(map, "check_hours", 0, 720)?;
    IMAGES.int(map, "lease_minutes", 5, 720)?;
    if let Some(watch) = map.get("watch") {
        let window = obj(watch).ok_or_else(|| IMAGES.err("watch", "must be an object"))?;
        IMAGES.known(window, &["hours", "sessions", "failures"])?;
        IMAGES.int(window, "hours", 1, 720)?;
        IMAGES.int(window, "sessions", 1, 100)?;
        IMAGES.int(window, "failures", 1, 100)?;
    }
    Ok(value.clone())
}

/// A whole number of seconds inside the bounds: signed, unsigned and whole
/// floats read; anything else, or outside the bounds, is refused.
fn whole_seconds(value: &JsonValue, lo: i64, hi: i64) -> Option<u64> {
    let whole = int(value)?;
    if (lo..=hi).contains(&whole) {
        Some(whole as u64)
    } else {
        None
    }
}

/// The one reader of the `heartbeat_s` setting, shared by validation
/// and dispatch: whatever this takes validates, and whatever it
/// refuses is rejected, so a stored value is always honored. Signed,
/// unsigned and whole floats read (0 turns the heartbeat off);
/// anything else, or outside 0–3600, is refused.
pub fn heartbeat_interval_value(value: &JsonValue) -> Option<u64> {
    whole_seconds(value, 0, HEARTBEAT_MAX_S)
}

/// The one reader of the `review.start_retry_s` setting, shared by
/// validation and the failed-start retry: whatever this takes validates,
/// and whatever it refuses is rejected, so a stored value is always
/// honored. Signed, unsigned and whole floats read; anything else, or
/// outside 1–3600, is refused.
pub fn start_retry_value(value: &JsonValue) -> Option<u64> {
    whole_seconds(value, 1, START_RETRY_MAX_S)
}

fn heartbeat(value: &JsonValue) -> Outcome {
    if heartbeat_interval_value(value).is_some() {
        return Ok(value.clone());
    }
    let message = format!(
        "policy.limits.heartbeat_s must be a whole number from 0 to {HEARTBEAT_MAX_S} (0 turns the heartbeat off)"
    );
    Err(HEARTBEAT.bare(&message))
}

const MEMORY: Sec = Sec("memory", "memory_invalid");
pub const MEMORY_FLOOR_BYTES: u64 = 256 * 1024 * 1024;
pub const MEMORY_CEILING_BYTES: u64 = 32 * 1024 * 1024 * 1024;
pub const MEMORY_DEFAULT_WORKER: &str = "6g";
pub const MEMORY_DEFAULT_REVIEWER: &str = "2g";

pub fn parse_memory_bytes(raw: &str) -> Option<u64> {
    let (digits, unit) = match raw.as_bytes().last() {
        Some(b'b' | b'B') => (&raw[..raw.len() - 1], 1u64),
        Some(b'k' | b'K') => (&raw[..raw.len() - 1], 1024u64),
        Some(b'm' | b'M') => (&raw[..raw.len() - 1], 1024u64.pow(2)),
        Some(b'g' | b'G') => (&raw[..raw.len() - 1], 1024u64.pow(3)),
        _ => (raw, 1u64),
    };
    if digits.is_empty() || digits.len() > 5 || digits.starts_with('0') {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

fn memory_key_error(key: &str) -> WeftonError {
    MEMORY.err(
        key,
        "must look like 512m or 6g (256m to 32g) / 必須是如 512m 或 6g 的格式（256m 至 32g）",
    )
}

fn memory_section(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.memory must be an object with worker and reviewer memory like 6g (256m to 32g) / policy.limits.memory 必須是包含 worker 與 reviewer 記憶體的物件，如 6g（256m 至 32g）",
            "memory_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["worker", "reviewer"]) {
        return Err(bad(
            &format!(
                "policy.limits.memory.{key} is not a known setting (worker, reviewer) / policy.limits.memory.{key} 不是已知設定（worker、reviewer）"
            ),
            "memory_invalid",
            &[("key", key)],
        ));
    }
    for key in ["worker", "reviewer"] {
        let Some(entry) = map.get(key) else {
            continue;
        };
        let text = str_of(Some(entry)).ok_or_else(|| memory_key_error(key))?;
        let bytes = parse_memory_bytes(text).ok_or_else(|| memory_key_error(key))?;
        if !(MEMORY_FLOOR_BYTES..=MEMORY_CEILING_BYTES).contains(&bytes) {
            return Err(memory_key_error(key));
        }
    }
    Ok(value.clone())
}

pub fn memory_defaults() -> JsonValue {
    JsonValue::Object(object(&[
        ("worker", text(MEMORY_DEFAULT_WORKER)),
        ("reviewer", text(MEMORY_DEFAULT_REVIEWER)),
    ]))
}

fn memory_role_key(role: &str) -> Option<&'static str> {
    match role {
        "worker" | "engineer" | "researcher" => Some("worker"),
        "reviewer" | "dispatcher" | "integrator" => Some("reviewer"),
        _ => None,
    }
}

pub fn memory_of(limits: &JsonValue, role: &str) -> Option<String> {
    let key = memory_role_key(role)?;
    let stored = get(limits, "memory")
        .and_then(obj)
        .and_then(|map| map.get(key))
        .and_then(|value| str_of(Some(value)))
        .map(str::to_owned);
    Some(stored.unwrap_or_else(|| {
        if key == "worker" {
            MEMORY_DEFAULT_WORKER.to_owned()
        } else {
            MEMORY_DEFAULT_REVIEWER.to_owned()
        }
    }))
}

/// The effective memory section: stored values over the role defaults, so
/// `limits show` prints what the next launch enforces. A review that may
/// build runs with the worker's budget, so with `review_builds` the shown
/// reviewer default is the worker's, exactly as the next launch resolves.
pub fn memory_effective(stored: Option<&JsonValue>, review_builds: bool) -> JsonValue {
    let mut merged = match memory_defaults() {
        JsonValue::Object(map) => map,
        _ => object(&[]),
    };
    if review_builds {
        merged.insert(
            "reviewer".to_string(),
            JsonValue::String(MEMORY_DEFAULT_WORKER.to_owned()),
        );
    }
    if let Some(JsonValue::Object(map)) = stored {
        for key in ["worker", "reviewer"] {
            if let Some(value) = map.get(key) {
                merged.insert(key.to_string(), value.clone());
            }
        }
    }
    JsonValue::Object(merged)
}

/// True when the project configures checks (review or sandbox checks): a
/// review in such a project may build, so a reviewer resolves the worker's
/// memory default instead of the small review one. Mirrors the launch-time
/// read in the inventory; stored values always win either way.
pub fn policy_configures_checks(policy: &JsonValue) -> bool {
    fn non_empty(value: &JsonValue) -> bool {
        match value {
            JsonValue::Array(items) => !items.is_empty(),
            JsonValue::Object(map) => !map.is_empty(),
            _ => false,
        }
    }
    let JsonValue::Object(map) = policy else {
        return false;
    };
    map.get("required_checks").is_some_and(non_empty)
        || map.get("sandbox_checks").is_some_and(non_empty)
}

const DISK: Sec = Sec("disk", "disk_invalid");
pub const DISK_FLOOR_BYTES: u64 = 1024 * 1024 * 1024;
pub const DISK_CEILING_BYTES: u64 = 1024 * 1024 * 1024 * 1024;
pub const DISK_DEFAULT_WORKER: &str = "8g";
pub const DISK_DEFAULT_REVIEWER: &str = "8g";

fn disk_key_error(key: &str) -> WeftonError {
    DISK.err(
        key,
        "must look like 8g (1g to 1024g) / 必須是如 8g 的格式（1g 至 1024g）",
    )
}

fn disk_section(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.disk must be an object with worker and reviewer budgets like 8g (1g to 1024g) / policy.limits.disk 必須是包含 worker 與 reviewer 預算的物件，如 8g（1g 至 1024g）",
            "disk_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["worker", "reviewer"]) {
        return Err(bad(
            &format!(
                "policy.limits.disk.{key} is not a known setting (worker, reviewer) / policy.limits.disk.{key} 不是已知設定（worker、reviewer）"
            ),
            "disk_invalid",
            &[("key", key)],
        ));
    }
    for key in ["worker", "reviewer"] {
        let Some(entry) = map.get(key) else {
            continue;
        };
        let text = str_of(Some(entry)).ok_or_else(|| disk_key_error(key))?;
        let bytes = parse_memory_bytes(text).ok_or_else(|| disk_key_error(key))?;
        if !(DISK_FLOOR_BYTES..=DISK_CEILING_BYTES).contains(&bytes) {
            return Err(disk_key_error(key));
        }
    }
    Ok(value.clone())
}

pub fn disk_defaults() -> JsonValue {
    JsonValue::Object(object(&[
        ("worker", text(DISK_DEFAULT_WORKER)),
        ("reviewer", text(DISK_DEFAULT_REVIEWER)),
    ]))
}

pub fn disk_of(limits: &JsonValue, role: &str) -> Option<String> {
    let key = memory_role_key(role)?;
    let stored = get(limits, "disk")
        .and_then(obj)
        .and_then(|map| map.get(key))
        .and_then(|value| str_of(Some(value)))
        .map(str::to_owned);
    Some(stored.unwrap_or_else(|| {
        if key == "worker" {
            DISK_DEFAULT_WORKER.to_owned()
        } else {
            DISK_DEFAULT_REVIEWER.to_owned()
        }
    }))
}

pub fn disk_effective(stored: Option<&JsonValue>) -> JsonValue {
    let mut merged = match disk_defaults() {
        JsonValue::Object(map) => map,
        _ => object(&[]),
    };
    if let Some(JsonValue::Object(map)) = stored {
        for key in ["worker", "reviewer"] {
            if let Some(value) = map.get(key) {
                merged.insert(key.to_string(), value.clone());
            }
        }
    }
    JsonValue::Object(merged)
}

const CPU: Sec = Sec("cpu", "cpu_invalid");
pub const CPU_FLOOR_CORES: f64 = 0.5;
pub const CPU_CEILING_CORES: f64 = 64.0;
pub use wefton_contracts::platform_policy_records::{
    CPU_DEFAULT_MAX_CONCURRENT, cpu_default_cores, cpu_machine_pool_cores, cpu_max_concurrent_of,
};

pub use wefton_foundation::fs_probe::host_logical_cpus as cpu_threads;

fn cpu_key_error(key: &str) -> WeftonError {
    CPU.err(
        key,
        "must be cores from 0.5 to 64 in halves, like 6 or 6.5 / 必須是 0.5 至 64 的核心數，以 0.5 為單位，如 6 或 6.5",
    )
}

/// The pool key: every agent of one run shares these cores. A whole number
/// of threads at most: 1 to the thread count of this machine.
fn cpu_total_error(threads: u32) -> WeftonError {
    CPU.err(
        "total",
        &format!(
            "must be cores from 1 to {threads} in halves, like {threads} / 必須是 1 至 {threads} 的核心數，以 0.5 為單位"
        ),
    )
}

/// A stored CPU value: a number, or a string holding one. `set` stores what
/// the user typed; the resolver reads both shapes.
pub fn cpu_number_of(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n as f64),
        JsonValue::Number(JsonNumber::Float(n)) => Some(*n),
        JsonValue::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn cpu_section(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.cpu must be an object with worker, reviewer and check cores like 6 (0.5 to 64, in halves) and the shared pool total like 6 (1 to the threads) / policy.limits.cpu 必須是包含 worker、reviewer 與 check 核心數的物件，如 6（0.5 至 64，以 0.5 為單位），以及共用資源池 total，如 6（1 至執行緒數）",
            "cpu_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["worker", "reviewer", "check", "total"]) {
        return Err(bad(
            &format!(
                "policy.limits.cpu.{key} is not a known setting (worker, reviewer, check, total) / policy.limits.cpu.{key} 不是已知設定（worker、reviewer、check、total）"
            ),
            "cpu_invalid",
            &[("key", key)],
        ));
    }
    for key in ["worker", "reviewer", "check"] {
        let Some(entry) = map.get(key) else {
            continue;
        };
        let cores = cpu_number_of(entry).ok_or_else(|| cpu_key_error(key))?;
        if !(CPU_FLOOR_CORES..=CPU_CEILING_CORES).contains(&cores)
            || (cores * 2.0 - (cores * 2.0).round()).abs() > f64::EPSILON
        {
            return Err(cpu_key_error(key));
        }
    }
    if let Some(entry) = map.get("total") {
        let threads = cpu_threads();
        let cores = cpu_number_of(entry).ok_or_else(|| cpu_total_error(threads))?;
        if !(1.0..=f64::from(threads)).contains(&cores)
            || (cores * 2.0 - (cores * 2.0).round()).abs() > f64::EPSILON
        {
            return Err(cpu_total_error(threads));
        }
    }
    Ok(value.clone())
}

/// Encode a core count the way the JSON parser would: whole counts as
/// unsigned, anything else as a float.
pub fn cores_json(cores: f64) -> JsonValue {
    if cores == cores.round() && cores >= 0.0 && cores <= u64::MAX as f64 {
        JsonValue::Number(JsonNumber::Unsigned(cores as u64))
    } else {
        JsonValue::Number(JsonNumber::Float(cores))
    }
}

/// The effective CPU section: stored values over the machine defaults, so
/// `limits show` prints what the next launch enforces. The pool `total`
/// rides along: the stored value, else the computed pool.
pub fn cpu_effective(stored: Option<&JsonValue>, threads: u32, max_concurrent: u32) -> JsonValue {
    let mut merged = object(&[
        (
            "worker",
            cores_json(cpu_default_cores(threads, max_concurrent, "worker")),
        ),
        (
            "reviewer",
            cores_json(cpu_default_cores(threads, max_concurrent, "reviewer")),
        ),
        (
            "check",
            cores_json(cpu_default_cores(threads, max_concurrent, "check")),
        ),
        ("total", cores_json(cpu_machine_pool_cores(threads))),
    ]);
    if let Some(JsonValue::Object(map)) = stored {
        // A check without a value of its own takes the worker's.
        if let Some(value) = map.get("worker") {
            merged.insert("check".to_string(), value.clone());
        }
        for key in ["worker", "reviewer", "check", "total"] {
            if let Some(value) = map.get(key) {
                merged.insert(key.to_string(), value.clone());
            }
        }
    }
    JsonValue::Object(merged)
}

const ENTRIES: Sec = Sec("entries", "entries_invalid");
pub const ENTRIES_FLOOR: u64 = 1_000;
pub const ENTRIES_CEILING: u64 = 100_000_000;
pub const ENTRIES_DEFAULT_WORKER: u64 = 2_000_000;
pub const ENTRIES_DEFAULT_REVIEWER: u64 = 2_000_000;

fn entries_key_error(key: &str) -> WeftonError {
    ENTRIES.err(
        key,
        "must be a whole count from 1000 to 100000000, like 2000000 / 必須是 1000 至 100000000 的整數，如 2000000",
    )
}

/// A stored entry count: a number, or a string holding one.
pub fn entries_number_of(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Float(n)) => {
            (n.is_finite() && *n == n.round() && *n >= 0.0).then_some(*n as u64)
        }
        JsonValue::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn entries_section(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.entries must be an object with worker and reviewer counts like 2000000 (1000 to 100000000) / policy.limits.entries 必須是包含 worker 與 reviewer 數量的物件，如 2000000（1000 至 100000000）",
            "entries_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["worker", "reviewer"]) {
        return Err(bad(
            &format!(
                "policy.limits.entries.{key} is not a known setting (worker, reviewer) / policy.limits.entries.{key} 不是已知設定（worker、reviewer）"
            ),
            "entries_invalid",
            &[("key", key)],
        ));
    }
    for key in ["worker", "reviewer"] {
        let Some(entry) = map.get(key) else {
            continue;
        };
        let count = entries_number_of(entry).ok_or_else(|| entries_key_error(key))?;
        if !(ENTRIES_FLOOR..=ENTRIES_CEILING).contains(&count) {
            return Err(entries_key_error(key));
        }
    }
    Ok(value.clone())
}

pub fn entries_defaults() -> JsonValue {
    JsonValue::Object(object(&[
        (
            "worker",
            JsonValue::Number(JsonNumber::Unsigned(ENTRIES_DEFAULT_WORKER)),
        ),
        (
            "reviewer",
            JsonValue::Number(JsonNumber::Unsigned(ENTRIES_DEFAULT_REVIEWER)),
        ),
    ]))
}

pub fn entries_effective(stored: Option<&JsonValue>) -> JsonValue {
    let mut merged = match entries_defaults() {
        JsonValue::Object(map) => map,
        _ => object(&[]),
    };
    if let Some(JsonValue::Object(map)) = stored {
        for key in ["worker", "reviewer"] {
            if let Some(value) = map.get(key) {
                merged.insert(key.to_string(), value.clone());
            }
        }
    }
    JsonValue::Object(merged)
}

const CARGO_HOME: Sec = Sec("cargo_home", "cargo_home_invalid");
pub const CARGO_HOME_FLOOR_BYTES: u64 = 256 * 1024 * 1024;
pub const CARGO_HOME_CEILING_BYTES: u64 = 32 * 1024 * 1024 * 1024;

fn cargo_home_key_error(key: &str) -> WeftonError {
    CARGO_HOME.err(
        key,
        "must look like 512m or 2g (256m to 32g) / 必須是如 512m 或 2g 的格式（256m 至 32g）",
    )
}

fn cargo_home_section(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.cargo_home must be an object with worker and reviewer scratch like 2g (256m to 32g) / policy.limits.cargo_home 必須是包含 worker 與 reviewer 暫存空間的物件，如 2g（256m 至 32g）",
            "cargo_home_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["worker", "reviewer"]) {
        return Err(bad(
            &format!(
                "policy.limits.cargo_home.{key} is not a known setting (worker, reviewer) / policy.limits.cargo_home.{key} 不是已知設定（worker、reviewer）"
            ),
            "cargo_home_invalid",
            &[("key", key)],
        ));
    }
    for key in ["worker", "reviewer"] {
        let Some(entry) = map.get(key) else {
            continue;
        };
        let text = str_of(Some(entry)).ok_or_else(|| cargo_home_key_error(key))?;
        let bytes = parse_memory_bytes(text).ok_or_else(|| cargo_home_key_error(key))?;
        if !(CARGO_HOME_FLOOR_BYTES..=CARGO_HOME_CEILING_BYTES).contains(&bytes) {
            return Err(cargo_home_key_error(key));
        }
    }
    Ok(value.clone())
}

pub fn skills_link_top_k_default() -> usize {
    6
}

pub fn skills_link_top_k_of(limits: &JsonValue) -> usize {
    get(limits, "skills")
        .and_then(|skills| get(skills, "link_top_k"))
        .and_then(int)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (1..=10).contains(n))
        .unwrap_or_else(skills_link_top_k_default)
        .min(wefton_contracts::seat_skills::MAX)
}

fn skills(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.skills must be an object",
            "skills_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &["link_top_k"]) {
        let message = format!("unknown policy.limits.skills key: {key}");
        return Err(bad(&message, "skills_invalid", &[("key", key)]));
    }
    if let Some(top) = map.get("link_top_k")
        && !in_range(top, 1, 10)
    {
        return Err(bad(
            "policy.limits.skills.link_top_k must be a whole number from 1 to 10",
            "skills_invalid",
            &[("key", "link_top_k")],
        ));
    }
    Ok(value.clone())
}

fn checks_run(value: &JsonValue) -> Outcome {
    if one_of(value, &["runner", "claimed", "off"]) {
        return Ok(value.clone());
    }
    Err(bad(
        "policy.limits.checks_run must be \"runner\", \"claimed\" or \"off\"",
        "checks_run_invalid",
        &[],
    ))
}

#[cfg(test)]
mod n01_retention_tests {
    use super::*;

    #[test]
    fn defaults_and_stored_overrides_share_the_retention_resolver() {
        let defaults = retention_limits_of(&JsonValue::Object(Map::new())).unwrap();
        let limits = JsonValue::Object(Map::from([(
            "retention".into(),
            JsonValue::Object(Map::from([("run_log_days".into(), num(21))])),
        )]));
        let effective = retention_limits_of(&limits).unwrap();
        assert_eq!(get(&defaults, "run_log_days"), Some(&num(14)));
        assert_eq!(get(&effective, "run_log_days"), Some(&num(21)));
        assert_eq!(get(&effective, "temp_days"), Some(&num(7)));
        assert_eq!(
            get(&effective, "audit_segments_days"),
            Some(&JsonValue::Null)
        );
    }

    #[test]
    fn invalid_stored_override_is_not_reported_as_a_default() {
        let limits = JsonValue::Object(Map::from([(
            "retention".into(),
            JsonValue::Object(Map::from([("temp_days".into(), num(0))])),
        )]));
        assert!(retention_limits_of(&limits).is_err());
    }

    #[test]
    fn build_cache_entry_cap_validates_and_resolves() {
        let retention = |value: JsonValue| {
            retention_limits_of(&JsonValue::Object(Map::from([(
                "retention".into(),
                JsonValue::Object(Map::from([("build_cache_project_entries".into(), value)])),
            )])))
        };
        let good = retention(num(250)).unwrap();
        assert_eq!(cargo_cache_settings(&good).2, Some(250));
        assert!(retention(num(0)).is_err());
        assert!(retention(num(-1)).is_err());
        let empty = retention_limits_of(&JsonValue::Object(Map::new())).unwrap();
        assert_eq!(cargo_cache_settings(&empty).2, None);
    }
}

const STALL_ZERO_LIMITS: [(&str, &str, i64, i64, i64); 6] = [
    ("timeouts", "firstEventMs", 1000, 300_000, 120_000),
    ("timeouts", "idleMs", 1000, 1_800_000, 600_000),
    ("timeouts", "toolMaxMs", 1000, 1_800_000, 1_200_000),
    ("timeouts", "totalMs", 1000, 21_600_000, 21_600_000),
    ("session", "stall_minutes", 1, 30, 30),
    ("review", "consumption_reminder_minutes", 1, 15, 15),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StallZeroPolicy {
    pub first_event_ms: u64,
    pub idle_ms: u64,
    pub tool_ms: u64,
    pub total_ms: u64,
    pub stall_minutes: u64,
    pub consumption_reminder_minutes: u64,
    pub warnings: Vec<String>,
}

pub fn validate_stall_zero_limits(limits: &JsonValue) -> Check {
    validate_limits(limits)?;
    for (section, key, minimum, cap, _) in STALL_ZERO_LIMITS {
        let value = get(limits, section).and_then(|section| get(section, key));
        let within = value.is_none_or(|value| {
            (key == "stall_minutes" && value == &JsonValue::Null) || in_range(value, minimum, cap)
        });
        if !within {
            return Err(bad(
                &format!("policy.limits.{section}.{key} must be between {minimum} and {cap}"),
                "limits_invalid",
                &[("key", key)],
            ));
        }
    }
    Ok(())
}

pub fn stall_zero_policy(limits: &JsonValue) -> StallZeroPolicy {
    let mut warnings = Vec::new();
    let [
        first_event_ms,
        idle_ms,
        tool_ms,
        total_ms,
        stall_minutes,
        consumption_reminder_minutes,
    ] = STALL_ZERO_LIMITS.map(|(section, key, minimum, cap, default)| {
        let stored = get(limits, section).and_then(|section| get(section, key));
        (match stored {
            None | Some(JsonValue::Null) if stored.is_none() || key == "stall_minutes" => default,
            _ => {
                let resolved = stored.and_then(int);
                let effective = resolved.unwrap_or(default).clamp(minimum, cap);
                if resolved != Some(effective) {
                    warnings.push(format!(
                        "policy.limits.{section}.{key} adjusted to {effective}"
                    ));
                }
                effective
            }
        }) as u64
    });
    StallZeroPolicy {
        first_event_ms,
        idle_ms,
        tool_ms,
        total_ms,
        stall_minutes,
        consumption_reminder_minutes,
        warnings,
    }
}
