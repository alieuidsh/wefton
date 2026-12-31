//! Agent-facing project scorecard: turns, wall-clock time and token usage
//! read from the same host run turn records that `usage status` reads.
//!
//! A turn row is written by the session host at every turn end
//! (`host-run-records`, kind `native-rpc`, action `send_turn`). Token
//! counters come from the runtime's own turn-end data only: where the
//! runtime reports none, the field is the string `"unknown"` with a reason
//! naming the gap, never `0` and never null.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

/// Turn-end rows live in this collection. This literal matches
/// `wefton_sessions::session_command::host_run_record::COLLECTION`; the two
/// crates cannot share the constant without a dependency cycle, and the
/// RU3-SCORECARD command acceptance test proves the coupling by recording
/// through the session host and reading here.
pub const TURN_COLLECTION: &str = "host-run-records";

/// No turn row exists in the requested scope.
pub const REASON_NO_TURNS: &str = "no_turns_recorded";

/// Rows exist but none carries token counters from its runtime.
pub const REASON_TOKENS_NOT_REPORTED: &str = "runtime_did_not_report_tokens";

/// The project store could not be read.
pub const REASON_TURNS_UNREADABLE: &str = "usage_turn_record_unreadable";

/// A non-leader agent asked for the scorecard.
pub const REASON_ACTOR_REFUSED: &str = "scorecard_actor_refused";

/// At least one included turn has no recorded duration, so a wall total
/// would silently drop it. The recorder writes `durationMs: null` for
/// error outcomes, never 0.
pub const REASON_WALL_UNKNOWN: &str = "turn_duration_not_known";

/// More turn rows matched than the scorecard reads in one call. The
/// caller narrows the window instead of receiving a truncated sum.
pub const REASON_TOO_MANY_TURNS: &str = "too_many_turn_records";

/// Upper bound on the turn rows aggregated in one scorecard read.
/// Retention is per session, so without this cap a long-lived project
/// would grow the read without limit; past the cap the call fails
/// closed with [`REASON_TOO_MANY_TURNS`].
pub const MAX_TURN_ROWS: usize = 5_000;

/// Upper bound on the rows scanned in one scorecard read: the turn
/// collection interleaves every project's rows, so a window scan can walk
/// past about as many foreign rows as matches, and twice the match cap
/// bounds that walk while every scorecard read stays O(cap).
pub const MAX_TURN_SCANNED: usize = 2 * MAX_TURN_ROWS;

#[derive(Debug, Clone)]
pub struct ScorecardRequest {
    pub project_id: String,
    pub since: Option<std::time::SystemTime>,
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeTurnTotals {
    pub runtime: String,
    pub turns: u64,
    pub wall_ms: u64,
    /// Every included turn carried a numeric `durationMs`. A single turn
    /// without one leaves the wall total unknown instead of adding 0.
    pub wall_reported: bool,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Every included turn carried that counter. Each side is tracked
    /// alone: one reported side never stands in for the missing side,
    /// and turns without counters never vanish silently into a partial
    /// sum once another turn reports usage.
    pub tokens_in_reported: bool,
    pub tokens_out_reported: bool,
}

fn forbidden(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(crate) fn authorize_scorecard(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    if let Some(agent) = actor.strip_prefix("agent:") {
        let leader = agents.current_leader(project_id)?;
        if agent.is_empty() || leader.as_deref() != Some(agent) {
            return Err(forbidden(
                REASON_ACTOR_REFUSED,
                format!(
                    "only the leader of the project or a human may read the scorecard (reason: {REASON_ACTOR_REFUSED}) / 只有專案領導者或人類可以讀取記分板（原因：{REASON_ACTOR_REFUSED}）"
                ),
            ));
        }
    }
    Ok(())
}

/// Parse a `--since` window (`90s`, `30m`, `24h`, `7d`) into the earliest
/// instant the scorecard includes. Anything else is a bilingual usage error.
pub fn parse_since(
    raw: &str,
    now: std::time::SystemTime,
) -> Result<std::time::SystemTime, WeftonError> {
    let (digits, factor) = match raw
        .strip_suffix(['s', 'm', 'h', 'd'])
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    {
        Some(digits) => (
            digits,
            match raw.as_bytes()[raw.len() - 1] {
                b's' => 1u64,
                b'm' => 60,
                b'h' => 3_600,
                _ => 86_400,
            },
        ),
        None => {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "scorecard --since must be a whole number of seconds, minutes, hours or days like 90m (reason: usage_error) / 記分板 --since 須為秒、分鐘、小時或天數的整數，例如 90m（原因：usage_error）"
                    .to_string(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("usage_error".into()),
                )]),
            });
        }
    };
    let amount: u64 = digits.parse().map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "scorecard --since must be a whole number of seconds, minutes, hours or days like 90m (reason: usage_error) / 記分板 --since 須為秒、分鐘、小時或天數的整數，例如 90m（原因：usage_error）"
            .to_string(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("usage_error".into()),
        )]),
    })?;
    let window = amount.saturating_mul(factor);
    Ok(now
        .checked_sub(std::time::Duration::from_secs(window))
        .unwrap_or(std::time::UNIX_EPOCH))
}

fn field_string<'a>(
    row: &'a wefton_state_ports::store::StoredRecord,
    name: &str,
) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn field_u64(row: &wefton_state_ports::store::StoredRecord, name: &str) -> Option<u64> {
    match row.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

/// Parse the `YYYY-MM-DDTHH:MM:SS.mmmZ` stamps the session host writes.
/// Mirrors the reader in `wefton-sessions` so both sides agree on the
/// window boundary without sharing code across the crate boundary.
pub fn parse_row_time(value: &str) -> Option<std::time::SystemTime> {
    let (date, time) = value.split_once('T')?;
    let time = time.strip_suffix('Z').unwrap_or(time);
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = clock.split(':');
    let hour: u64 = t.next()?.parse().ok()?;
    let min: u64 = t.next()?.parse().ok()?;
    let sec: u64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let millis: u64 = if frac.is_empty() {
        0
    } else {
        let mut padded = frac.to_string();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded.chars().take(3).collect::<String>().parse().ok()?
    };
    let days = days_from_civil(year, month, day);
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(
        (days as u64)
            .saturating_mul(86_400_000)
            .saturating_add(hour.saturating_mul(3_600_000))
            .saturating_add(min.saturating_mul(60_000))
            .saturating_add(sec.saturating_mul(1_000))
            .saturating_add(millis),
    ))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let yoe = shifted - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn is_turn_row(row: &wefton_state_ports::store::StoredRecord) -> bool {
    field_string(row, "kind") == Some("native-rpc")
        && field_string(row, "action") == Some("send_turn")
        && field_string(row, "turnId").is_some_and(|id| !id.is_empty())
}

/// Aggregate one project's recorded turns per runtime inside the window.
/// Rows whose `at` stamp does not parse are skipped: the recorder always
/// writes a valid stamp, so an unparseable one is not a turn this reader
/// can place in the window.
pub fn turn_totals(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    since: Option<std::time::SystemTime>,
    runtime: Option<&str>,
) -> Result<Vec<RuntimeTurnTotals>, WeftonError> {
    // The window filters run inside the predicate, so the rows below
    // are exactly the rows the call aggregates: the bounded scan caps
    // both matches and scanned rows, and `--since`/`--runtime` narrow
    // below it. Past either budget the store stops early and this call
    // fails closed instead of returning a truncated sum.
    let bounded = store
        .list_bounded(
            TURN_COLLECTION,
            &|row| {
                if field_string(row, "projectId") != Some(project_id) || !is_turn_row(row) {
                    return false;
                }
                if runtime.is_some_and(|want| field_string(row, "runtimeId") != Some(want)) {
                    return false;
                }
                if let Some(floor) = since {
                    let at = field_string(row, "at").and_then(parse_row_time);
                    if at.is_none_or(|seen| seen < floor) {
                        return false;
                    }
                }
                true
            },
            MAX_TURN_ROWS,
            MAX_TURN_SCANNED,
        )
        .map_err(|error| WeftonError {
            code: error.code,
            message: format!(
                "the project turn record cannot be read (reason: {REASON_TURNS_UNREADABLE}) / 專案回合紀錄無法讀取（原因：{REASON_TURNS_UNREADABLE}）"
            ),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String(REASON_TURNS_UNREADABLE.into()),
            )]),
        })?;
    let rows = match bounded {
        wefton_state_ports::store::Bounded::Complete(rows) => rows,
        wefton_state_ports::store::Bounded::Exceeded { matches_seen, .. } => {
            let value = u64::try_from(matches_seen).unwrap_or(u64::MAX);
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: format!(
                    "the project has more turn records than the scorecard reads in one call ({value} rows over the {MAX_TURN_ROWS} limit); narrow the window with --since (reason: {REASON_TOO_MANY_TURNS}) / 專案回合紀錄超過記分板單次讀取上限（{value} 筆超過 {MAX_TURN_ROWS} 筆上限）；請用 --since 縮小範圍（原因：{REASON_TOO_MANY_TURNS}）"
                ),
                details: BTreeMap::from([
                    (
                        "reason".into(),
                        JsonValue::String(REASON_TOO_MANY_TURNS.into()),
                    ),
                    (
                        "value".into(),
                        JsonValue::Number(JsonNumber::Unsigned(value)),
                    ),
                    (
                        "max".into(),
                        JsonValue::Number(JsonNumber::Unsigned(MAX_TURN_ROWS as u64)),
                    ),
                ]),
            });
        }
    };
    let mut by_runtime: BTreeMap<String, RuntimeTurnTotals> = BTreeMap::new();
    for row in &rows {
        let Some(runtime_id) = field_string(row, "runtimeId") else {
            continue;
        };
        let entry = by_runtime
            .entry(runtime_id.to_string())
            .or_insert_with(|| RuntimeTurnTotals {
                runtime: runtime_id.to_string(),
                wall_reported: true,
                tokens_in_reported: true,
                tokens_out_reported: true,
                ..RuntimeTurnTotals::default()
            });
        entry.turns = entry.turns.saturating_add(1);
        match field_u64(row, "durationMs") {
            Some(seen) => {
                entry.wall_ms = entry.wall_ms.saturating_add(seen);
            }
            None => {
                entry.wall_reported = false;
            }
        }
        match field_u64(row, "tokensIn") {
            Some(seen) => {
                entry.tokens_in = entry.tokens_in.saturating_add(seen);
            }
            None => {
                entry.tokens_in_reported = false;
            }
        }
        match field_u64(row, "tokensOut") {
            Some(seen) => {
                entry.tokens_out = entry.tokens_out.saturating_add(seen);
            }
            None => {
                entry.tokens_out_reported = false;
            }
        }
    }
    Ok(by_runtime.into_values().collect())
}

fn unknown(reason: &str, fields: &mut BTreeMap<String, JsonValue>, name: &str) {
    fields.insert(name.to_string(), JsonValue::String("unknown".into()));
    let reason_key = format!("{name}_reason");
    fields.insert(reason_key, JsonValue::String(reason.into()));
}

fn runtime_entry(totals: &RuntimeTurnTotals) -> JsonValue {
    let mut fields = BTreeMap::from([
        (
            "runtime".to_string(),
            JsonValue::String(totals.runtime.clone()),
        ),
        (
            "turns".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(totals.turns)),
        ),
    ]);
    if totals.wall_reported {
        fields.insert(
            "wall_secs".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(totals.wall_ms / 1_000)),
        );
    } else {
        unknown(REASON_WALL_UNKNOWN, &mut fields, "wall_secs");
    }
    if totals.tokens_in_reported {
        fields.insert(
            "tokens_in".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(totals.tokens_in)),
        );
    } else {
        unknown(REASON_TOKENS_NOT_REPORTED, &mut fields, "tokens_in");
    }
    if totals.tokens_out_reported {
        fields.insert(
            "tokens_out".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(totals.tokens_out)),
        );
    } else {
        unknown(REASON_TOKENS_NOT_REPORTED, &mut fields, "tokens_out");
    }
    JsonValue::Object(fields)
}

/// Exactly one JSON object for a project and window. Numeric fields hold
/// hand-countable sums; a missing field holds the string `"unknown"` with
/// a `<field>_reason`, never `0` and never null.
pub fn scorecard(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &ScorecardRequest,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<JsonValue, WeftonError> {
    if request.project_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "scorecard needs a project (--project) / 記分板需要專案（--project）".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("scorecard_error".into()),
            )]),
        });
    }
    authorize_scorecard(agents, &request.project_id, actor)?;
    let store = state.project_store(&request.project_id)?;
    let runtimes = turn_totals(
        store,
        &request.project_id,
        request.since,
        request.runtime.as_deref(),
    )?;
    let turns_total: u64 = runtimes.iter().map(|row| row.turns).sum();
    let wall_ms: u64 = runtimes.iter().map(|row| row.wall_ms).sum();
    // A total is known only when every included turn carried that field.
    // One turn without a duration or a counter leaves the total unknown
    // with the reason, never a partial sum presented as complete.
    let wall_known = turns_total > 0 && runtimes.iter().all(|row| row.wall_reported);
    let tokens_in_known = turns_total > 0 && runtimes.iter().all(|row| row.tokens_in_reported);
    let tokens_out_known = turns_total > 0 && runtimes.iter().all(|row| row.tokens_out_reported);
    let mut fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(request.project_id.clone()),
        ),
        (
            "since".to_string(),
            request.since.map_or(JsonValue::Null, |seen| {
                JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(seen))
            }),
        ),
        (
            "runtime".to_string(),
            request
                .runtime
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        (
            "checked_at".to_string(),
            JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(now)),
        ),
    ]);
    if turns_total == 0 {
        unknown(REASON_NO_TURNS, &mut fields, "turns_total");
    } else {
        fields.insert(
            "turns_total".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(turns_total)),
        );
    }
    if wall_known {
        fields.insert(
            "wall_secs_total".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(wall_ms / 1_000)),
        );
    } else {
        unknown(
            if turns_total == 0 {
                REASON_NO_TURNS
            } else {
                REASON_WALL_UNKNOWN
            },
            &mut fields,
            "wall_secs_total",
        );
    }
    if tokens_in_known {
        let tokens_in: u64 = runtimes.iter().map(|row| row.tokens_in).sum();
        fields.insert(
            "tokens_in".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(tokens_in)),
        );
    } else {
        unknown(
            if turns_total == 0 {
                REASON_NO_TURNS
            } else {
                REASON_TOKENS_NOT_REPORTED
            },
            &mut fields,
            "tokens_in",
        );
    }
    if tokens_out_known {
        let tokens_out: u64 = runtimes.iter().map(|row| row.tokens_out).sum();
        fields.insert(
            "tokens_out".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(tokens_out)),
        );
    } else {
        unknown(
            if turns_total == 0 {
                REASON_NO_TURNS
            } else {
                REASON_TOKENS_NOT_REPORTED
            },
            &mut fields,
            "tokens_out",
        );
    }
    fields.insert(
        "usage_by_runtime".to_string(),
        JsonValue::Array(runtimes.iter().map(runtime_entry).collect()),
    );
    Ok(JsonValue::Object(fields))
}

#[cfg(test)]
mod scorecard_time_tests {
    use super::parse_row_time;

    #[test]
    fn a_damaged_fraction_is_skipped_not_a_panic() {
        // Byte index 3 lands inside `€`; slicing bytes would panic.
        assert_eq!(parse_row_time("2026-01-01T00:00:00.12\u{20ac}Z"), None);
    }

    #[test]
    fn valid_fractions_keep_their_millis() {
        let base = parse_row_time("2026-01-01T00:00:00Z").unwrap();
        let at = |frac: &str| {
            parse_row_time(&format!("2026-01-01T00:00:00.{frac}Z"))
                .unwrap()
                .duration_since(base)
                .unwrap()
                .as_millis()
        };
        assert_eq!(at("1"), 100);
        assert_eq!(at("12"), 120);
        assert_eq!(at("123"), 123);
        assert_eq!(at("1234"), 123);
    }
}
