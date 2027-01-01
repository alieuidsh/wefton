#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{Flags, failure, inputs_of, io_failure, usage, with_services};
#[cfg(windows)]
use crate::n01_commands::review_support::{Flags, failure, io_failure, usage};
use crate::n01_commands::review_support::{agents_of, canonical_actor};
#[cfg(windows)]
use crate::win_check::{win_inputs_of as inputs_of, win_with_services as with_services};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv.first().map(String::as_str) != Some("usage") {
        return Err(usage(
            "usage: wefton usage [status | report | alerts] [options] / 用法：wefton usage [status | report | alerts] [選項]",
        ));
    }
    let rest = argv.get(1..).unwrap_or_default();
    let head = rest.first().map(String::as_str).unwrap_or("");
    match head {
        "status" => crate::n01_commands::usage_status::run(argv, context, out),
        "report" => run_report(argv, context, out),
        "alerts" => run_alerts(argv, context, out),
        _ if head.starts_with('-') || head.is_empty() => run_bare(argv, context, out),
        _ => Err(usage(
            "usage: wefton usage [status | report | alerts] [options] / 用法：wefton usage [status | report | alerts] [選項]",
        )),
    }
}

fn lang_of(
    value: Option<&str>,
) -> Result<wefton_contracts::usage_check_records::Language, WeftonError> {
    use wefton_contracts::usage_check_records::Language;
    match value {
        None | Some("en") => Ok(Language::En),
        Some("zh-TW") => Ok(Language::ZhTw),
        Some(_) => Err(usage(
            "usage --lang must be en or zh-TW / usage --lang 須為 en 或 zh-TW",
        )),
    }
}

/// Usage belongs to set-up runtimes, not to seats: no runtime set
/// up, or the requested one not set up, names the true cause and the
/// complete next command, in both languages. Every other error is
/// unchanged.
fn setup_hint(
    mut error: WeftonError,
    request: &wefton_usage::report_service::UsageRequest,
    context: &GlobalContext,
) -> WeftonError {
    use crate::app_entry::readiness::{self, Need};
    let Some(JsonValue::String(reason)) = error.details.get("reason") else {
        return error;
    };
    if reason == "usage_no_runtime_setup" {
        // Bare usage and --runtime all select no vendor. A binary on PATH
        // does not tell us which one the person wants to set up.
        let command = readiness::assess(context, Some(Need::NoRuntimeSetup)).command;
        error.message = format!(
            "no runtime is set up, so there is no usage to read. Run `{command}` to set up your coding tool. / 尚未設定任何執行環境，沒有可讀的使用量。請執行 `{command}` 設定您使用的程式設計工具。"
        );
        return error;
    }
    if reason != "usage_runtime_not_setup" {
        return error;
    }
    let setup: Vec<&str> = match error.details.get("setup") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let requested = request.runtime.as_deref().unwrap_or_default();
    // Keep an explicit choice even on the first run. Selecting from the
    // host here can send a Muse user to sign in to an unrelated program.
    let command = readiness::assess(context, Some(Need::Admission(requested.into()))).command;
    if setup.is_empty() {
        error.message = format!(
            "runtime '{requested}' is not set up, and no runtime is set up; run `{command}` first / 執行環境「{requested}」尚未設定，且沒有任何已設定的執行環境；請先執行 `{command}`"
        );
        return error;
    }
    error.message = format!(
        "runtime '{requested}' is not set up (set up: {}); run `{command}` to set it up / 執行環境「{requested}」尚未設定（已設定：{}）；請執行 `{command}` 進行設定",
        setup.join(", "),
        setup.join(", "),
    );
    error
}

/// One sentence why a runtime's usage cannot be read and what to
/// type, in both languages: the command retries the read, or repairs
/// the install when the program itself is missing. A recorded failure
/// names since when and why in words.
fn unreadable_sentence(
    runtime: &str,
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    retry: &str,
    repair: &str,
    api_route: &str,
) -> String {
    let reason = snapshot.health.latest_attempt.reason.as_deref();
    if reason == Some("api_route_not_configured") {
        return format!(
            "{runtime}: no API routes are configured, so there are no limits to show; store a key with `{api_route}` / {runtime}：尚未設定任何 API 路由，沒有可顯示的上限；請執行 `{api_route}` 儲存金鑰"
        );
    }
    if reason == Some("usage_capability_unconfirmed") {
        return format!(
            "{runtime}: its program is not installed or not verified, so its usage cannot be read; repair it with `{repair}` / {runtime}：其程式尚未安裝或未經驗證，無法讀取使用量；請執行 `{repair}` 修復"
        );
    }
    if let Some(state) = reason.and_then(|code| code.strip_prefix("usage_runtime_not_ready_")) {
        let state = state.replace('_', " ");
        return format!(
            "{runtime}: it is set up but not ready ({state}); finish setting it up with `{repair}` / {runtime}：已設定但尚未就緒（{state}）；請執行 `{repair}` 完成設定"
        );
    }
    // A runtime whose usage only its turns report (or that is read
    // between turns) names that way of reading, whether no read was
    // ever stored or the launcher is unavailable.
    if matches!(reason, None | Some("usage_scoped_launcher_unavailable")) {
        if wefton_usage_rules::read_parse::probe_beside_turns(runtime).0 {
            return format!(
                "{runtime}: its usage is reported by its turns, and no turn has reported yet; run a turn first, then read again with `{retry}` / {runtime}：其用量由回合回報，尚無回合回報；請先執行一個回合，再執行 `{retry}` 讀取"
            );
        }
        if wefton_usage_rules::read_parse::read_between_turns(runtime) {
            return format!(
                "{runtime}: its usage is read between its turns, and no reading is stored yet; read again with `{retry}` / {runtime}：其用量於回合之間讀取，尚無儲存的讀數；請執行 `{retry}` 再次讀取"
            );
        }
        if reason.is_none() {
            return format!(
                "{runtime}: no usage reading is stored yet; read it with `{retry}` / {runtime}：尚無使用量讀數；請執行 `{retry}` 讀取"
            );
        }
    }
    if let Some((en, zh)) = not_readable_since_halves(runtime, snapshot) {
        let evidence = wefton_usage::quota_note::evidence(runtime, None, snapshot.observed_at_utc);
        return format!(
            "{en}; try again with `{retry}` / {zh}；請執行 `{retry}` 重試。 {evidence}"
        );
    }
    format!(
        "{runtime}: the last read failed ({}); try again with `{retry}` / {runtime}：上次讀取失敗（{}）；請執行 `{retry}` 重試",
        reason.unwrap_or("usage_read_failed"),
        reason.unwrap_or("usage_read_failed"),
    )
}

/// Since when a runtime has been unreadable, and why in words, as the
/// English and the Traditional Chinese halves. `None` when the latest
/// attempt did not fail.
fn not_readable_since_halves(
    runtime: &str,
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
) -> Option<(String, String)> {
    let (since, cause) = wefton_usage::read_state::unreadable_since(snapshot)?;
    let at = wefton_usage_rules::present::quota_utc_timestamp(since);
    let code = cause.as_deref().unwrap_or("usage_read_failed");
    let (en, zh) = wefton_usage_rules::answers::failure_text(runtime, code);
    Some((
        format!("{runtime}: not readable since {at} ({en})"),
        format!("{runtime}：自 {at} 起讀不到（{zh}）"),
    ))
}

/// The pay-as-you-go line for one runtime: Grok's "unlimited" is only
/// "no monthly cap set", said as its own sentence and never a money
/// warning; anything else as the stored mode.
fn pay_as_you_go_line(runtime: &str, mode: &str, used_cents: Option<u64>) -> String {
    if wefton_usage_rules::answers::grok_reports_no_monthly_cap(runtime, mode) {
        let spent = used_cents
            .filter(|cents| *cents > 0)
            .map_or_else(String::new, |cents| {
                format!(
                    "; Grok reports ${:.2} of purchased credit used",
                    cents as f64 / 100.0
                )
            });
        let spent_zh = used_cents
            .filter(|cents| *cents > 0)
            .map_or_else(String::new, |cents| {
                format!(
                    "；Grok 回報已使用 ${:.2} 的已購買額度",
                    cents as f64 / 100.0
                )
            });
        return format!(
            "{}{spent} / {}{spent_zh}",
            wefton_usage_rules::answers::GROK_NO_MONTHLY_CAP_EN,
            wefton_usage_rules::answers::GROK_NO_MONTHLY_CAP_ZH
        );
    }
    let spent = match used_cents {
        Some(c) if c > 0 => format!(" (used ${:.2})", (c as f64) / 100.0),
        _ => String::new(),
    };
    format!("  {runtime}: pay-as-you-go: {mode}{spent} / 用多少付多少：{mode}{spent}")
}

/// The read just now failed but an older stored reading exists:
/// both are shown, the failure and why first, then the old value
/// with its age. A failure this query itself recorded names the
/// failed read ("just now"), never a "since": the record carries
/// the query's own time. Only a failure stored by an earlier query
/// (this one served from the store inside the retry pause) is told
/// as "not readable since".
fn stale_sentence(
    runtime: &str,
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    retry: &str,
    now: std::time::SystemTime,
) -> String {
    let evidence = wefton_usage::quota_note::evidence(runtime, snapshot.readings.first(), now);
    let latest = &snapshot.health.latest_attempt;
    if latest.status == wefton_contracts::usage_records::ReadAttemptStatus::Failed
        && latest.observed_at_utc == now
    {
        let why = latest.reason.as_deref().unwrap_or("usage_read_failed");
        return format!(
            "{runtime}: the read just now failed ({why}); the last stored reading is shown with its age; try again with `{retry}` / {runtime}：剛才的讀取失敗（{why}）；最後一次儲存的讀數如下並附年齡；請執行 `{retry}` 重試。 {evidence}"
        );
    }
    if let Some((en, zh)) = not_readable_since_halves(runtime, snapshot) {
        return format!(
            "{en}; the last stored reading is shown with its age; try again with `{retry}` / {zh}；最後一次儲存的讀數如下並附年齡；請執行 `{retry}` 重試。 {evidence}"
        );
    }
    let why = latest.reason.as_deref().unwrap_or("usage_read_failed");
    format!(
        "{runtime}: the read just now failed ({why}); the last stored reading is shown with its age; try again with `{retry}` / {runtime}：剛才的讀取失敗（{why}）；最後一次儲存的讀數如下並附年齡；請執行 `{retry}` 重試。 {evidence}"
    )
}

fn retry_command(
    runtime: &str,
    request: &wefton_usage::report_service::UsageRequest,
    context: &GlobalContext,
) -> String {
    let mut words = vec![
        "usage".to_string(),
        "--project".to_string(),
        request.project.clone().unwrap_or_default(),
        "--actor".to_string(),
        request.actor.clone(),
        "--runtime".to_string(),
        runtime.to_owned(),
    ];
    words.extend(wefton_foundation::next_command::data_dir_args(
        &context.data_dir,
        &context.data_source,
    ));
    wefton_foundation::next_command::command(&words)
}

fn repair_command(runtime: &str, context: &GlobalContext) -> String {
    let mut words = vec![
        "setup".to_string(),
        "--runtime".to_string(),
        runtime.to_owned(),
    ];
    words.extend(wefton_foundation::next_command::data_dir_args(
        &context.data_dir,
        &context.data_source,
    ));
    wefton_foundation::next_command::command(&words)
}

fn api_route_command(
    request: &wefton_usage::report_service::UsageRequest,
    context: &GlobalContext,
) -> String {
    let mut words = vec![
        "api-route".to_string(),
        "set".to_string(),
        "--provider".to_string(),
        "<provider-id>".to_string(),
        "--model".to_string(),
        "<model-id>".to_string(),
        "--actor".to_string(),
        request.actor.clone(),
    ];
    words.extend(wefton_foundation::next_command::data_dir_args(
        &context.data_dir,
        &context.data_source,
    ));
    wefton_foundation::next_command::command(&words)
}

fn unix_seconds(instant: std::time::SystemTime) -> Option<u64> {
    instant
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|since| since.as_secs())
}

fn age_seconds(observed: std::time::SystemTime, now: std::time::SystemTime) -> u64 {
    now.duration_since(observed)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

/// One runtime's answer as JSON: its windows with used, left, reset
/// and age, "no limit" for an unlimited account, or the one unreadable
/// sentence.
fn snapshot_json(
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    pay_as_you_go: Option<&(String, Option<u64>)>,
    unlimited: bool,
    now: std::time::SystemTime,
    request: &wefton_usage::report_service::UsageRequest,
    context: &GlobalContext,
) -> serde_json::Value {
    let runtime = snapshot.binding.runtime_or_route_id.as_str();
    let windows: Vec<serde_json::Value> = snapshot
        .readings
        .iter()
        .map(|reading| {
            serde_json::json!({
                "pool": reading.quota.pool,
                "window": reading.quota.window,
                "usedPercent": reading.used_percent,
                "remainingPercent": reading.remaining_percent,
                "resetAtUnixSeconds": reading.reset_at_utc.and_then(unix_seconds),
                "measuredAtUnixSeconds": unix_seconds(reading.observed_at_utc),
                "ageSecs": age_seconds(reading.observed_at_utc, now),
            })
        })
        .collect();
    let failed_now = matches!(
        snapshot.health.latest_attempt.status,
        wefton_contracts::usage_records::ReadAttemptStatus::Failed
    );
    let no_limit = unlimited && snapshot.readings.is_empty() && !failed_now;
    let unreadable = if no_limit {
        None
    } else if snapshot.readings.is_empty() {
        Some(unreadable_sentence(
            runtime,
            snapshot,
            &retry_command(runtime, request, context),
            &repair_command(runtime, context),
            &api_route_command(request, context),
        ))
    } else if failed_now {
        Some(stale_sentence(
            runtime,
            snapshot,
            &retry_command(runtime, request, context),
            now,
        ))
    } else {
        None
    };
    let mut value = serde_json::json!({
        "runtime": runtime,
        "windows": windows,
        "unreadable": unreadable,
    });
    if unlimited {
        value["unlimited"] = serde_json::Value::Bool(true);
    }
    if codex_near_weekly_limit(snapshot) {
        value["codexResetNotice"] = wefton_usage_rules::present::CODEX_RESET_NOTICE.into();
    }
    if let Some((mode, used_cents)) = pay_as_you_go {
        value["payAsYouGo"] = serde_json::json!({
            "mode": mode,
            "usedCents": used_cents,
        });
    }
    value
}

fn codex_near_weekly_limit(snapshot: &wefton_contracts::usage_records::UsageReadSnapshot) -> bool {
    snapshot.binding.runtime_or_route_id == "openai.codex"
        && snapshot
            .readings
            .iter()
            .any(|reading| codex_weekly_near_limit(&reading.quota.window, reading.used_percent))
}

fn codex_weekly_near_limit(window: &str, used: Option<f64>) -> bool {
    window == "weekly" && used.is_some_and(|value| value > 90.0 && value <= 100.0)
}

fn exit_of(code: i32) -> Result<ExitCode, WeftonError> {
    match code {
        0 => Ok(ExitCode::Success),
        1 => Ok(ExitCode::RuntimeFailure),
        _ => Err(failure(
            ErrorCode::IntegrityFailure,
            "usage exit is not 0 or 1 / usage 結束碼不是 0 或 1",
            "usage_exit_invalid",
        )),
    }
}

/// Project for a usage read: the flag/context hint, or the only project in
/// the store. Several projects (or none) without a hint resolve to `None`;
/// the caller turns that into [`missing_project_error`], which names the
/// projects so the caller can pick one.
pub(crate) fn default_project(
    hint: Option<String>,
    state: &wefton_state_ports::compose::StateInputs,
) -> Result<Option<String>, WeftonError> {
    if let Some(project) = hint {
        return Ok(Some(project));
    }
    let mut ids = project_ids(state)?;
    ids.sort();
    ids.dedup();
    if ids.len() == 1 {
        return Ok(Some(ids.remove(0)));
    }
    Ok(None)
}

pub(crate) fn missing_project_error(context: &GlobalContext, ids: &[String]) -> WeftonError {
    if ids.is_empty() {
        let next = crate::app_entry::readiness::assess(context, None).command;
        return failure(
            ErrorCode::InvalidInput,
            &format!(
                "usage needs a project but none exists yet; run `{next}` first / 用量需要專案但尚無專案；請先執行 `{next}`"
            ),
            "usage_project_context_unavailable",
        );
    }
    let mut shown = ids.to_vec();
    shown.sort();
    shown.dedup();
    shown.truncate(8);
    failure(
        ErrorCode::InvalidInput,
        &format!(
            "usage needs --project <id>; projects: {} / 用量需要 --project <id>；專案：{}",
            shown.join(", "),
            shown.join(", ")
        ),
        "usage_project_context_unavailable",
    )
}

pub(crate) fn project_ids(
    state: &wefton_state_ports::compose::StateInputs,
) -> Result<Vec<String>, WeftonError> {
    Ok(state
        .state
        .store()
        .list("projects", &|_| true)
        .map_err(|_| {
            failure(
                ErrorCode::IntegrityFailure,
                "usage cannot list projects / 用量無法列出專案",
                "usage_project_list_failed",
            )
        })?
        .iter()
        .map(|row| row.id.clone())
        .collect())
}

/// Without flags and without a data directory there is no store to infer
/// defaults from, so the read keeps refusing at the missing actor (the old
/// error, pinned by the commands table and the Windows lift routing).
pub(crate) fn missing_actor_without_store(
    project_hint: Option<&str>,
    actor_hint: Option<&str>,
    context: &GlobalContext,
) -> Option<WeftonError> {
    if project_hint.is_none() && actor_hint.is_none() && !context.data_dir.is_dir() {
        Some(crate::context_defaults::missing_actor())
    } else {
        None
    }
}

/// Actor for a usage read: the flag/context hint, the project leader, or the
/// local operator. Usage is a read, so the leader is only a default here,
/// never a grant: the usage services still refuse non-leader agents.
pub(crate) fn default_actor(
    hint: Option<String>,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project: Option<&str>,
) -> String {
    if let Some(actor) = hint {
        return actor;
    }
    if let Some(project) = project
        && let Ok(Some(leader)) = agents.current_leader(project)
        && !leader.is_empty()
    {
        return format!("agent:{leader}");
    }
    "human:operator".to_string()
}

type TaskResultCost = wefton_usage::report_service::TaskResultCost;

pub(crate) fn task_costs(
    state: &dyn wefton_state_ports::store::StatePorts,
    query: &wefton_usage_rules::report::ReportQuery,
) -> Result<Option<Vec<TaskResultCost>>, WeftonError> {
    if !show_task_costs(state, query)? {
        return Ok(None);
    }
    wefton_usage::report_service::task_result_costs(state, query).map(Some)
}

fn show_task_costs(
    state: &dyn wefton_state_ports::store::StatePorts,
    query: &wefton_usage_rules::report::ReportQuery,
) -> Result<bool, WeftonError> {
    use wefton_policy_rules::policy_limits::{cost_scoring_enabled, project_limits_value};
    if query.cost_basis.is_some() {
        return Ok(false);
    }
    let project = state.store().get("projects", &query.project_id)?;
    let policy = project
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    Ok(cost_scoring_enabled(project_limits_value(policy)))
}

pub(crate) fn task_result_query(project: String) -> wefton_usage_rules::report::ReportQuery {
    wefton_usage_rules::report::ReportQuery {
        project_id: project,
        from: None,
        to: None,
        group_by: wefton_usage_rules::report::GroupBy::Task,
        agent_id: None,
        task_id: None,
        run_id: None,
        runtime: None,
        model: None,
        cost_basis: None,
        offset: 0,
        limit: 100,
    }
}

fn write_task_costs(
    out: &mut dyn Write,
    scores: &Result<Option<Vec<TaskResultCost>>, WeftonError>,
) -> Result<(), WeftonError> {
    match scores {
        Ok(Some(scores)) => {
            for score in scores {
                let value = score.score_text();
                let zh = if score.score.is_some() {
                    &value
                } else {
                    "未知"
                };
                let task = wefton_usage_rules::digest_view::escape_value(&score.task);
                let turns = score.turns;
                writeln!(out, "task={task} turns={turns} result_cost={value} / 任務={task} 回合={turns} 成果成本={zh}")
                    .map_err(io_failure)?;
            }
        }
        Err(error) => writeln!(
            out,
            "Task result cost not known / 成果成本未知 ({})",
            error.message
        )
        .map_err(io_failure)?,
        Ok(None) => {}
    }
    Ok(())
}

// Share the diagnostic code with task show. Raw store errors may contain
// paths or other details that do not belong in a task view.
pub(crate) fn task_cost_reason(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason))
            if (1..=128).contains(&reason.len())
                && reason
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
        {
            reason
        }
        _ => "usage_task_cost_unavailable",
    }
}

fn add_task_cost_json(
    output: &mut serde_json::Value,
    scores: &Result<Option<Vec<TaskResultCost>>, WeftonError>,
) {
    match scores {
        Ok(Some(scores)) if !scores.is_empty() => {
            output["task_costs"] = serde_json::Value::Array(
                scores
                    .iter()
                    .map(|score| {
                        serde_json::json!({
                            "task": score.task,
                            "turns": score.turns,
                            "result_cost": score.score_text(),
                        })
                    })
                    .collect(),
            );
        }
        Err(error) => {
            output["task_costs"] = serde_json::Value::Null;
            output["task_costs_reason"] = serde_json::json!(task_cost_reason(error));
        }
        _ => {}
    }
}

fn run_bare(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::USAGE,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(
            "usage: wefton usage [--project <id>] [--actor <principal>] [--runtime <id>] [--lang en|zh-TW] [--json] / 用法：wefton usage [--project <id>] [--actor <principal>] [--runtime <id>] [--lang en|zh-TW] [--json]",
        ));
    }
    let runtime = flags.value("runtime").map(str::to_owned);
    let lang = lang_of(flags.value("lang"))?;
    let json = flags.has("json");
    let project_hint = flags.project(context);
    if let Some(error) = missing_actor_without_store(
        project_hint.as_deref(),
        flags.value("actor").or(context.actor.as_deref()),
        context,
    ) {
        return Err(error);
    }
    let (code, snapshots, payg, unlimiteds, now, request, scores, codex_held) = with_services(
        context,
        project_hint.as_deref(),
        |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let agents = agents_of(handles)?;
            let project = match default_project(flags.project(context), state)? {
                Some(project) => project,
                None => return Err(missing_project_error(context, &project_ids(state)?)),
            };
            let actor = default_actor(
                flags
                    .value("actor")
                    .map(str::to_owned)
                    .or_else(|| context.actor.clone()),
                agents.as_ref(),
                Some(&project),
            );
            // One word for one thing: the guide's `agent:<name>` names the
            // same seat as `agent:<id>` before the leader check sees it.
            let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
            let report = wefton_usage::report_service::command_owner::report_receiver(
                state,
                execution,
                handles,
                Some(crate::app_entry::n01_compose::usage_authorization(
                    state, execution,
                )?),
            )?;
            let request = wefton_usage::report_service::UsageRequest {
                runtime,
                lang,
                sandbox: None,
                project: Some(project.clone()),
                actor,
            };
            let now = execution.clock.now();
            let result = wefton_usage::report_service::query_usage(&report, &request, now);
            // These quota refusals are issued only after project and
            // caller authorization. Removed or unconfigured runtimes can
            // still have attributable turn records for the project.
            let no_quota_source = result.as_ref().err().is_some_and(|error| {
                matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                    if matches!(reason.as_str(), "usage_no_runtime_setup" | "usage_runtime_not_setup"))
            });
            let scores = if result.is_ok() || no_quota_source {
                let mut query = task_result_query(project);
                query.runtime = request.runtime.clone().filter(|id| id != "all");
                task_costs(state.state.as_ref(), &query)
            } else {
                Ok(None)
            };
            let result =
                if no_quota_source && matches!(&scores, Ok(Some(scores)) if !scores.is_empty()) {
                    Ok(Vec::new())
                } else {
                    result
                };
            let code = wefton_usage::report_service::usage_exit_code(
                result
                    .as_ref()
                    .map(|snapshots| snapshots.as_slice())
                    .map_err(|error| error as &WeftonError),
            )
            .map_err(|error| setup_hint(error, &request, context))?;
            let snapshots = result.map_err(|error| setup_hint(error, &request, context))?;
            let payg: Vec<Option<(String, Option<u64>)>> = snapshots
                .iter()
                .map(|snap| {
                    wefton_usage::read_state::pay_as_you_go_setting(&state.state, &snap.binding)
                        .ok()
                        .flatten()
                })
                .collect();
            let unlimiteds: Vec<bool> = snapshots
                .iter()
                .map(|snap| {
                    wefton_usage::read_state::unlimited_answer(&state.state, &snap.binding, now)
                        .unwrap_or(false)
                })
                .collect();
            let now_ms = u64::try_from(
                now.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
            )
            .unwrap_or(u64::MAX);
            let codex_held = request
                .runtime
                .as_deref()
                .is_none_or(|id| id == "all" || id == "openai.codex")
                && wefton_usage::runtime_holds::runtime_is_held(
                    state.state.store(),
                    "openai.codex",
                    now_ms,
                )?;
            Ok((
                code, snapshots, payg, unlimiteds, now, request, scores, codex_held,
            ))
        },
    )?;
    let zone = wefton_usage_rules::present::DisplayZone {
        name: "UTC".into(),
        source: wefton_usage_rules::present::ZoneSource::UtcFallback,
        offset_minutes: None,
    };
    if json {
        let runtimes: Vec<serde_json::Value> = snapshots
            .iter()
            .zip(payg.iter())
            .zip(unlimiteds.iter())
            .map(|((snapshot, pay), unlimited)| {
                snapshot_json(snapshot, pay.as_ref(), *unlimited, now, &request, context)
            })
            .collect();
        let mut output = serde_json::json!({"exit": code, "runtimes": runtimes});
        if codex_held && !snapshots.iter().any(codex_near_weekly_limit) {
            output["codexResetNotice"] = wefton_usage_rules::present::CODEX_RESET_NOTICE.into();
        }
        add_task_cost_json(&mut output, &scores);
        writeln!(out, "{output}").map_err(io_failure)?;
    } else {
        for ((snapshot, pay), unlimited) in snapshots.iter().zip(payg.iter()).zip(unlimiteds.iter())
        {
            let runtime = snapshot.binding.runtime_or_route_id.as_str();
            // A runtime whose read just now failed but that has an
            // older stored reading shows both: the failure and why
            // first, then the old value with its age.
            let failed_now = matches!(
                snapshot.health.latest_attempt.status,
                wefton_contracts::usage_records::ReadAttemptStatus::Failed
            );
            if *unlimited && snapshot.readings.is_empty() && !failed_now {
                writeln!(out, "{runtime}: no limit / {runtime}：沒有限制").map_err(io_failure)?;
                continue;
            }
            if snapshot.readings.is_empty() {
                writeln!(
                    out,
                    "{}",
                    unreadable_sentence(
                        runtime,
                        snapshot,
                        &retry_command(runtime, &request, context),
                        &repair_command(runtime, context),
                        &api_route_command(&request, context),
                    )
                )
                .map_err(io_failure)?;
                continue;
            }
            if failed_now {
                writeln!(
                    out,
                    "{}",
                    stale_sentence(
                        runtime,
                        snapshot,
                        &retry_command(runtime, &request, context),
                        now,
                    )
                )
                .map_err(io_failure)?;
            }
            for reading in &snapshot.readings {
                let line =
                    wefton_usage_rules::present::quota_row_line(runtime, reading, now, &zone)
                        .map_err(|error| {
                            failure(
                                ErrorCode::IntegrityFailure,
                                &format!(
                                    "usage cannot render its readings / 用量無法繪製讀數: {}",
                                    error.message
                                ),
                                "usage_render_failed",
                            )
                        })?;
                writeln!(out, "{line}").map_err(io_failure)?;
            }
            if let Some((mode, used_cents)) = pay {
                writeln!(out, "{}", pay_as_you_go_line(runtime, mode, *used_cents))
                    .map_err(io_failure)?;
            }
        }
        if codex_held || snapshots.iter().any(codex_near_weekly_limit) {
            writeln!(out, "{}", wefton_usage_rules::present::CODEX_RESET_NOTICE)
                .map_err(io_failure)?;
        }
        write_task_costs(out, &scores)?;
        let line = bare_usage_line(
            snapshots.len(),
            code,
            request.project.as_deref(),
            request.actor.as_str(),
        );
        writeln!(out, "{line}").map_err(io_failure)?;
    }
    exit_of(code)
}

fn bare_usage_line(count: usize, code: i32, project: Option<&str>, actor: &str) -> String {
    let mut line =
        format!("usage readings: {count}, exit {code} / 使用量讀數：{count}，結束碼 {code}");
    if code != 0 {
        let project_arg = project.unwrap_or("<id>");
        let status = wefton_foundation::next_command::PrintedCommand::wefton(&["usage", "status"])
            .flag("project", project_arg)
            .flag("actor", actor);
        line.push_str(&format!("; details: {status} / 詳情：{status}"));
    }
    line
}

fn parse_group_by(value: Option<&str>) -> Result<wefton_usage_rules::report::GroupBy, WeftonError> {
    use wefton_usage_rules::report::GroupBy;
    match value {
        None => Ok(GroupBy::Agent),
        Some("project") => Ok(GroupBy::Project),
        Some("agent") => Ok(GroupBy::Agent),
        Some("task") => Ok(GroupBy::Task),
        Some("run") => Ok(GroupBy::Run),
        Some("turn") => Ok(GroupBy::Turn),
        Some("runtime") => Ok(GroupBy::Runtime),
        Some("model") => Ok(GroupBy::Model),
        Some("provider") => Ok(GroupBy::Provider),
        Some("day") => Ok(GroupBy::Day),
        Some(_) => Err(usage(
            "usage report --group-by must be project|agent|task|run|turn|runtime|model|provider|day / usage report --group-by 須為 project|agent|task|run|turn|runtime|model|provider|day",
        )),
    }
}

fn parse_time(
    value: Option<&str>,
    flag: &str,
) -> Result<Option<std::time::SystemTime>, WeftonError> {
    let Some(text) = value else {
        return Ok(None);
    };
    let secs: u64 = text.parse().map_err(|_| {
        usage(&format!(
            "usage report {flag} must be seconds since the epoch / usage report {flag} 須為 epoch 秒數"
        ))
    })?;
    let Some(instant) = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs))
    else {
        return Err(usage(&format!(
            "usage report {flag} is out of the representable time range / usage report {flag} 超出可表示的時間範圍"
        )));
    };
    Ok(Some(instant))
}

fn parse_count(value: Option<&str>, flag: &str, default: u64) -> Result<u64, WeftonError> {
    let Some(text) = value else {
        return Ok(default);
    };
    text.parse().map_err(|_| {
        usage(&format!(
            "usage report {flag} must be a whole number / usage report {flag} 須為整數"
        ))
    })
}

fn report_query(
    flags: &Flags,
    project: String,
) -> Result<wefton_usage_rules::report::ReportQuery, WeftonError> {
    if flags
        .value("cost-basis")
        .is_some_and(|basis| basis != wefton_usage::report_service::COST_REPORTED)
    {
        return Err(usage(
            "usage report --cost-basis accepts only provider_reported (the amount reported by the provider) / usage report --cost-basis 只接受 provider_reported（供應商回報的費用）",
        ));
    }
    Ok(wefton_usage_rules::report::ReportQuery {
        project_id: project,
        from: parse_time(flags.value("from"), "--from")?,
        to: parse_time(flags.value("to"), "--to")?,
        group_by: parse_group_by(flags.value("group-by"))?,
        agent_id: flags.value("agent").map(str::to_owned),
        task_id: flags.value("task").map(str::to_owned),
        run_id: flags.value("run").map(str::to_owned),
        runtime: flags.value("runtime").map(str::to_owned),
        model: flags.value("model").map(str::to_owned),
        cost_basis: flags.value("cost-basis").map(str::to_owned),
        offset: parse_count(flags.value("offset"), "--offset", 0)?,
        limit: parse_count(flags.value("limit"), "--limit", 100)?,
    })
}

fn report_group_dimension(group_by: &wefton_usage_rules::report::GroupBy) -> &'static str {
    use wefton_usage_rules::report::GroupBy;
    match group_by {
        GroupBy::Project => "project",
        GroupBy::Agent => "agent",
        GroupBy::Task => "task",
        GroupBy::Run => "run",
        GroupBy::Turn => "turn",
        GroupBy::Runtime => "runtime",
        GroupBy::Model => "model",
        GroupBy::Provider => "provider",
        GroupBy::Day => "day",
    }
}

fn report_row_reason(
    report: &wefton_usage_rules::report::AccountingReport,
    group_key: &str,
) -> String {
    if let Some(reason) = report.group_token_reasons.get(group_key) {
        return reason.clone();
    }
    report
        .missing_reasons
        .iter()
        .max_by_key(|(_, count)| **count)
        .map(|(code, _)| code.clone())
        .unwrap_or_else(|| "usage_field_not_known".to_string())
}

/// The cost the providers themselves reported for a group, in their unit.
fn cost_reported(group: &wefton_usage_rules::aggregate::AggregateGroup) -> Option<f64> {
    group
        .sums
        .money
        .iter()
        .find(|sum| sum.basis == wefton_usage::report_service::COST_REPORTED)
        .and_then(|sum| sum.amount.parse::<u64>().ok())
        .map(|billionths| billionths as f64 / 1e9)
}

fn cache_read_text(count: Option<&str>, estimated: bool, missing: u64) -> (String, String) {
    match count {
        Some(value) if missing > 0 => (format!("at least {value}"), format!("至少 {value}")),
        Some(value) if estimated => (format!("{value} (estimated)"), format!("{value}（估計）")),
        Some(value) => (value.to_owned(), value.to_owned()),
        None => ("not known".into(), "不知道".into()),
    }
}

fn report_row_text(
    report: &wefton_usage_rules::report::AccountingReport,
    group: &wefton_usage_rules::aggregate::AggregateGroup,
) -> String {
    let dimension = report_group_dimension(&report.group_by);
    let key = wefton_usage_rules::digest_view::escape_value(&group.key);
    let reason = report_row_reason(report, &group.key);
    let (cost, cost_zh) = cost_reported(group).map_or_else(Default::default, |cost| {
        (
            format!(" cost_reported_by_provider={cost:.9}"),
            format!(" 供應商回報費用={cost:.9}"),
        )
    });
    let runtimes = group.runtimes.join(", ");
    // Known numbers stay shown for this group; only the missing ones say
    // why. A mixed group names every distinct reason its turns carried,
    // not just the mixed code.
    let reason_detail = report
        .group_token_reason_sets
        .get(&group.key)
        .filter(|codes| codes.len() > 1)
        .map(|codes| codes.join(", "))
        .unwrap_or_else(|| reason.clone());
    let (unknown, unknown_zh) =
        if reason == "runtime_did_not_report_tokens" && !group.runtimes.is_empty() {
            (
                format!("not reported by {runtimes} (reason: {reason})"),
                format!("{runtimes} 未回報（原因：{reason}）"),
            )
        } else if reason_detail != reason {
            (
                format!("not known (reasons: {reason_detail})"),
                format!("不知道（原因：{reason_detail}）"),
            )
        } else {
            (
                format!("not known (reason: {reason})"),
                format!("不知道（原因：{reason}）"),
            )
        };
    let show = |count: Option<&str>, estimated: bool| match count {
        Some(seen) if estimated => format!("{seen} (estimated)"),
        Some(seen) => seen.to_string(),
        None => unknown.clone(),
    };
    let show_zh = |count: Option<&str>, estimated: bool| match count {
        Some(seen) if estimated => format!("{seen}（估計）"),
        Some(seen) => seen.to_string(),
        None => unknown_zh.clone(),
    };
    let (cached, cached_zh) = cache_read_text(
        group.sums.counts.cache_read.as_deref(),
        group.sums.counts.estimated_cache_read,
        group.sums.missing_measurements.cache_read,
    );
    let complete_input = group.cache_input_total.map(|n| n.to_string());
    format!(
        "report {dimension}={key} turns={turns} input_tokens={input} output_tokens={output} reasoning_tokens={reasoning} cached_input_tokens={cached} cache_write_tokens={written} total_tokens={total} requests={requests}{cost} / 報告 {dimension}={key} 回合={turns} 輸入詞元={input_zh} 輸出詞元={output_zh} 推理詞元={reasoning_zh} 快取輸入詞元={cached_zh} 快取寫入詞元={written_zh} 總詞元={total_zh} 請求={requests_zh}{cost_zh}",
        turns = group.attempts,
        input = show(
            complete_input
                .as_deref()
                .or(group.sums.counts.input.as_deref()),
            group.sums.counts.estimated_input
        ),
        output = show(
            group.sums.counts.output.as_deref(),
            group.sums.counts.estimated_output
        ),
        reasoning = show(
            group.sums.counts.reasoning.as_deref(),
            group.sums.counts.estimated_reasoning
        ),
        written = show(
            group.sums.counts.cache_write.as_deref(),
            group.sums.counts.estimated_cache_write
        ),
        total = show(
            group.sums.counts.total.as_deref(),
            group.sums.counts.estimated_total
        ),
        requests = show(
            group.sums.counts.requests.as_deref(),
            group.sums.counts.estimated_requests
        ),
        input_zh = show_zh(
            complete_input
                .as_deref()
                .or(group.sums.counts.input.as_deref()),
            group.sums.counts.estimated_input
        ),
        output_zh = show_zh(
            group.sums.counts.output.as_deref(),
            group.sums.counts.estimated_output
        ),
        reasoning_zh = show_zh(
            group.sums.counts.reasoning.as_deref(),
            group.sums.counts.estimated_reasoning
        ),
        written_zh = show_zh(
            group.sums.counts.cache_write.as_deref(),
            group.sums.counts.estimated_cache_write
        ),
        total_zh = show_zh(
            group.sums.counts.total.as_deref(),
            group.sums.counts.estimated_total
        ),
        requests_zh = show_zh(
            group.sums.counts.requests.as_deref(),
            group.sums.counts.estimated_requests
        ),
    )
}

fn report_summary_text(code: i32, incomplete: bool) -> String {
    if incomplete {
        format!(
            "usage report incomplete, exit {code} (reason: usage_report_incomplete) / 用量報告不完整，結束碼 {code}（原因：usage_report_incomplete）"
        )
    } else {
        format!(
            "usage report complete, exit {code} (reason: usage_report_complete) / 用量報告完整，結束碼 {code}（原因：usage_report_complete）"
        )
    }
}

fn report_diagnostic_text(diagnostic: &str) -> String {
    let scrubbed = wefton_usage_rules::digest_view::escape_value(diagnostic);
    format!("usage report diagnostic: {scrubbed} / 用量報告診斷：{scrubbed}")
}

fn detail_task(receipt: &wefton_usage_rules::report::AccountingReceipt) -> Option<String> {
    use wefton_usage_rules::aggregate::{TaskAllocation, task_allocation};
    match task_allocation(receipt.task_id.as_deref(), &receipt.contributors) {
        TaskAllocation::Task(task) => Some(task),
        TaskAllocation::SharedTasks => Some("shared_tasks".to_owned()),
        TaskAllocation::Unassigned => None,
    }
}

fn detail_text(receipt: &wefton_usage_rules::report::AccountingReceipt) -> String {
    use wefton_usage_rules::digest_view::escape_value;
    let counts = wefton_usage::report_service::receipt_counts(receipt);
    let attempt = escape_value(&receipt.attempt_id);
    let agent = escape_value(&receipt.agent_id);
    let task = escape_value(detail_task(receipt).as_deref().unwrap_or("unassigned"));
    let run = escape_value(receipt.run_id.as_deref().unwrap_or("unknown"));
    let models = receipt
        .observations
        .iter()
        .filter_map(|o| o.model.as_deref())
        .map(escape_value)
        .collect::<std::collections::BTreeSet<_>>();
    let models = models.into_iter().collect::<Vec<_>>().join(", ");
    let model = if models.is_empty() {
        "unknown"
    } else {
        &models
    };
    let tokens = match (counts.total, counts.estimated_total) {
        (Some(total), true) => format!("~{total}"),
        (Some(total), false) => total,
        (None, _) => "not known / 未知".to_string(),
    };
    let status = if receipt.ended_at.is_none() {
        " (open / 尚未結束)"
    } else {
        ""
    };
    format!(
        "detail / 明細  attempt={attempt}{status} agent={agent} task={task} run={run} model={model} total_tokens={tokens}"
    )
}

fn detail_json(receipt: &wefton_usage_rules::report::AccountingReceipt) -> serde_json::Value {
    let task = detail_task(receipt);
    let counts = wefton_usage::report_service::receipt_counts(receipt);
    let number =
        |value: &Option<String>| value.as_deref().and_then(|value| value.parse::<u64>().ok());
    let models: std::collections::BTreeSet<_> = receipt
        .observations
        .iter()
        .filter_map(|obs| obs.model.as_deref())
        .collect();
    serde_json::json!({
        "attempt":receipt.attempt_id,"agent":receipt.agent_id,"runtime":receipt.runtime,
        "task":task,"run":receipt.run_id,"models":models,"open":receipt.ended_at.is_none(),
        "started_at":wefton_usage_rules::present::quota_utc_timestamp(receipt.started_at),
        "input_tokens":number(&counts.input),"output_tokens":number(&counts.output),
        "cache_read_tokens":number(&counts.cache_read),"cache_write_tokens":number(&counts.cache_write),
        "total_tokens":number(&counts.total),"requests":number(&counts.requests),
        "reasoning_tokens":number(&counts.reasoning),"reasoning_tokens_estimated":counts.estimated_reasoning,
        "estimated":counts.estimated_input || counts.estimated_output || counts.estimated_total || counts.estimated_cache_read || counts.estimated_cache_write,
    })
}

fn run_report(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::USAGE_REPORT,
    )?;
    if flags.words != ["report"] {
        return Err(usage(
            "usage: wefton usage report [--project <id>] [--actor <principal>] [--strict] [--json] [filters] / 用法：wefton usage report [--project <id>] [--actor <principal>] [--strict] [--json] [篩選]",
        ));
    }
    let strict = flags.has("strict");
    let json = flags.has("json");
    let project_hint = flags.project(context);
    if let Some(error) = missing_actor_without_store(
        project_hint.as_deref(),
        flags.value("actor").or(context.actor.as_deref()),
        context,
    ) {
        return Err(error);
    }
    let (code, report, scores) =
        with_services(context, project_hint.as_deref(), |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let agents = agents_of(handles)?;
            let project = match default_project(flags.project(context), state)? {
                Some(project) => project,
                None => return Err(missing_project_error(context, &project_ids(state)?)),
            };
            let actor = default_actor(
                flags
                    .value("actor")
                    .map(str::to_owned)
                    .or_else(|| context.actor.clone()),
                agents.as_ref(),
                Some(&project),
            );
            // One word for one thing: the guide's `agent:<name>` names the
            // same seat as `agent:<id>` before the leader check sees it.
            let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
            let query = report_query(&flags, project.clone())?;
            let receiver = wefton_usage::report_service::command_owner::report_receiver(
                state,
                execution,
                handles,
                Some(crate::app_entry::n01_compose::usage_authorization(
                    state, execution,
                )?),
            )?;
            let now = execution.clock.now();
            let selected =
                wefton_usage::report_service::selected_report(&receiver, &query, &actor, now)?;
            let report = selected.report;
            let scores = if show_task_costs(state.state.as_ref(), &query)? {
                selected.costs.map(Some)
            } else {
                Ok(None)
            };
            let code =
                wefton_usage::report_service::strict_exit_code(Ok(report.incomplete), strict)?;
            Ok((code, report, scores))
        })?;
    let incomplete = report.incomplete || !report.diagnostics.is_empty();
    let basis = flags.value("cost-basis");
    if json {
        let rows: Vec<serde_json::Value> = report
            .groups
            .iter()
            .map(|group| {
                let reason = report_row_reason(&report, &group.key);
                let field =
                    |count: Option<&str>| match count.and_then(|seen| seen.parse::<u64>().ok()) {
                        Some(seen) => serde_json::json!(seen),
                        None => serde_json::Value::Null,
                    };
                let field_reason = |count: Option<&str>| match count {
                    Some(_) => "none".to_string(),
                    None => reason.clone(),
                };
                serde_json::json!({
                    "group": group.key,
                    "group_by": report_group_dimension(&report.group_by),
                    "turns": group.attempts,
                    "input_tokens": group.cache_input_total.map_or_else(|| field(group.sums.counts.input.as_deref()), |input| serde_json::json!(input)),
                    "input_tokens_reason": field_reason(group.sums.counts.input.as_deref()),
                    "input_tokens_estimated": group.sums.counts.estimated_input,
                    "output_tokens": field(group.sums.counts.output.as_deref()),
                    "output_tokens_reason": field_reason(group.sums.counts.output.as_deref()),
                    "output_tokens_estimated": group.sums.counts.estimated_output,
                    "reasoning_tokens": field(group.sums.counts.reasoning.as_deref()),
                    "reasoning_tokens_reason": field_reason(group.sums.counts.reasoning.as_deref()),
                    "reasoning_tokens_estimated": group.sums.counts.estimated_reasoning,
                    "total_tokens": field(group.sums.counts.total.as_deref()),
                    "total_tokens_reason": field_reason(group.sums.counts.total.as_deref()),
                    "total_tokens_estimated": group.sums.counts.estimated_total,
                    "cache_read_tokens": field(group.sums.counts.cache_read.as_deref()),
                    "cache_read_tokens_reason": if group.sums.counts.cache_read.is_some() {
                        "none"
                    } else {
                        "cached_input_not_recorded"
                    },
                    "cache_read_tokens_estimated": group.sums.counts.estimated_cache_read,
                    "cache_write_tokens": field(group.sums.counts.cache_write.as_deref()),
                    "cache_write_tokens_reason": field_reason(
                        group.sums.counts.cache_write.as_deref()
                    ),
                    "cache_write_tokens_estimated": group.sums.counts.estimated_cache_write,
                    "requests": field(group.sums.counts.requests.as_deref()),
                    "requests_reason": field_reason(group.sums.counts.requests.as_deref()),
                    "requests_estimated": group.sums.counts.estimated_requests,
                    "cost_reported": cost_reported(group),
                    "token_reasons": report.group_token_reason_sets.get(&group.key).cloned().unwrap_or_default(),
                    "cost_reported_reason": if cost_reported(group).is_some() { "none" } else { "provider_cost_not_known" },
                })
            })
            .collect();
        let mut output = serde_json::json!({
            "incomplete": incomplete,
            "exit": code,
            "rows": rows,
            "cost_basis": basis,
            "details": report.details.iter().map(detail_json).collect::<Vec<_>>(),
            "next_offset": report.next_offset,
            "attempts": {
                "total": report.attempts.total,
                "open": report.attempts.open,
                "partial": report.attempts.partial,
                "observed": report.attempts.observed,
                "unknown": report.attempts.unknown,
            },
            "diagnostics": report.diagnostics,
        });
        add_task_cost_json(&mut output, &scores);
        writeln!(out, "{output}").map_err(io_failure)?;
    } else {
        for group in &report.groups {
            let missing = if basis.is_some() && cost_reported(group).is_none() {
                " cost_reported_by_provider=not known / 供應商回報費用未知"
            } else {
                ""
            };
            writeln!(out, "{}{missing}", report_row_text(&report, group)).map_err(io_failure)?;
        }
        write_task_costs(out, &scores)?;
        if let Some(basis) = basis {
            writeln!(
                out,
                "cost_basis={basis} (provider amounts only) / 費用基準={basis}（僅供應商回報費用）"
            )
            .map_err(io_failure)?;
        }
        if flags.value("limit").is_some() || flags.value("offset").is_some() {
            let total = report.attempts.total;
            let shown = report.details.len();
            let next = report
                .next_offset
                .map_or_else(|| "none".into(), |offset| offset.to_string());
            writeln!(out, "Selected attempts={total}, details on this page={shown}, next_offset={next} / 所選嘗試共 {total} 次，本頁明細 {shown} 筆，下一頁位移={next}").map_err(io_failure)?;
            for receipt in &report.details {
                writeln!(out, "{}", detail_text(receipt)).map_err(io_failure)?;
            }
        }
        for diagnostic in &report.diagnostics {
            writeln!(out, "{}", report_diagnostic_text(diagnostic)).map_err(io_failure)?;
        }
        writeln!(out, "{}", report_summary_text(code, incomplete)).map_err(io_failure)?;
    }
    exit_of(code)
}

fn run_alerts(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::USAGE_ALERTS,
    )?;
    if flags.words != ["alerts"] {
        return Err(usage(
            "usage: wefton usage alerts [--project <id>] [--actor <principal>] [--strict] [--json] / 用法：wefton usage alerts [--project <id>] [--actor <principal>] [--strict] [--json]",
        ));
    }
    let strict = flags.has("strict");
    let json = flags.has("json");
    let project_hint = flags.project(context);
    if let Some(error) = missing_actor_without_store(
        project_hint.as_deref(),
        flags.value("actor").or(context.actor.as_deref()),
        context,
    ) {
        return Err(error);
    }
    let (code, view) = with_services(context, project_hint.as_deref(), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let agents = agents_of(handles)?;
        let project = match default_project(flags.project(context), state)? {
            Some(project) => project,
            None => return Err(missing_project_error(context, &project_ids(state)?)),
        };
        let actor = default_actor(
            flags
                .value("actor")
                .map(str::to_owned)
                .or_else(|| context.actor.clone()),
            agents.as_ref(),
            Some(&project),
        );
        // One word for one thing: the guide's `agent:<name>` names the
        // same seat as `agent:<id>` before the leader check sees it.
        let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
        let report = wefton_usage::report_service::command_owner::report_receiver(
            state,
            execution,
            handles,
            Some(crate::app_entry::n01_compose::usage_authorization(
                state, execution,
            )?),
        )?;
        let outcome = wefton_usage::report_service::usage_alerts(
            &report,
            &project,
            &actor,
            std::time::SystemTime::now(),
        );
        let mapped = match &outcome {
            Ok(view) => Ok(!view.diagnostics.is_empty()),
            Err(error) => Err(error.clone()),
        };
        let code = wefton_usage::report_service::strict_exit_code(mapped, strict)?;
        match outcome {
            Ok(view) => Ok((code, view)),
            Err(error) => Err(error),
        }
    })?;
    let incomplete = !view.diagnostics.is_empty();
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "incomplete": incomplete,
                "exit": code,
                "alerts": view.diagnostics,
            })
        )
        .map_err(io_failure)?;
    } else {
        for line in &view.diagnostics {
            writeln!(out, "usage alert: {line}").map_err(io_failure)?;
        }
        if view.diagnostics.is_empty() {
            writeln!(out, "no usage alerts / 沒有用量警示").map_err(io_failure)?;
        }
        writeln!(out, "usage alerts exit {code} / 使用量提醒結束碼 {code}").map_err(io_failure)?;
    }
    exit_of(code)
}

#[cfg(test)]
mod tests {
    #[test]
    fn codex_reset_notice_threshold_is_strictly_above_ninety_percent() {
        use super::codex_weekly_near_limit as near;
        assert!(!near("weekly", Some(90.0)));
        assert!(near("weekly", Some(90.01)));
        assert!(near("weekly", Some(100.0)));
        assert!(!near("short", Some(99.0)));
        assert!(!near("weekly", None));
        assert!(!near("weekly", Some(f64::NAN)));
    }

    #[test]
    fn cache_report_distinguishes_unknown_from_zero() {
        assert_eq!(
            super::cache_read_text(None, false, 1),
            ("not known".into(), "不知道".into())
        );
        assert_eq!(
            super::cache_read_text(Some("0"), false, 0),
            ("0".into(), "0".into())
        );
        assert_eq!(
            super::cache_read_text(Some("2"), false, 1),
            ("at least 2".into(), "至少 2".into())
        );
        assert_eq!(
            super::cache_read_text(Some("2"), true, 0),
            ("2 (estimated)".into(), "2（估計）".into())
        );
    }

    use super::*;

    fn unavailable(reason: &str, setup: Vec<&str>) -> WeftonError {
        use wefton_foundation::core_error::JsonValue;
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "Usage query context is unavailable".into(),
            details: std::collections::BTreeMap::from([
                ("reason".to_string(), JsonValue::String(reason.into())),
                (
                    "setup".to_string(),
                    JsonValue::Array(
                        setup
                            .into_iter()
                            .map(|id| JsonValue::String(id.into()))
                            .collect(),
                    ),
                ),
            ]),
        }
    }

    fn request() -> wefton_usage::report_service::UsageRequest {
        wefton_usage::report_service::UsageRequest {
            runtime: Some("other.runtime".into()),
            lang: wefton_contracts::usage_check_records::Language::En,
            sandbox: None,
            project: Some("project_1".into()),
            actor: "human:review".into(),
        }
    }

    fn context() -> GlobalContext {
        GlobalContext {
            data_dir: std::path::PathBuf::from("/tmp/data"),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    #[test]
    fn r1_grok_no_cap_still_shows_spent_credit() {
        let spent = super::pay_as_you_go_line("xai.grok", "unlimited", Some(125));
        assert!(spent.contains("$1.25"), "{spent}");
        let unused = super::pay_as_you_go_line("xai.grok", "unlimited", Some(0));
        assert!(!unused.contains("$0.00"), "{unused}");
    }

    #[test]
    fn r2_unlimited_account_is_no_limit_never_unreadable() {
        use wefton_contracts::usage_records::{
            ReadAttempt, ReadAttemptStatus, UsageBinding, UsageBindingHealth, UsageReadSnapshot,
        };
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_070_400);
        let snapshot = UsageReadSnapshot {
            binding: UsageBinding {
                project_id: "p".into(),
                runtime_or_route_id: "github.copilot".into(),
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
        let request = wefton_usage::report_service::UsageRequest {
            runtime: None,
            lang: wefton_contracts::usage_check_records::Language::En,
            sandbox: None,
            project: Some("p".into()),
            actor: "human:x".into(),
        };
        let context = GlobalContext {
            data_dir: std::path::PathBuf::from("/tmp/r2-unlimited"),
            data_source: "test".to_string(),
            actor: Some("human:x".to_string()),
            project: Some("p".to_string()),
            json_output: false,
            platform: "linux".to_string(),
        };
        let value = super::snapshot_json(&snapshot, None, true, now, &request, &context);
        assert_eq!(value["unlimited"], serde_json::Value::Bool(true));
        assert!(value["unreadable"].is_null(), "{value}");
        let limited = super::snapshot_json(&snapshot, None, false, now, &request, &context);
        assert!(limited.get("unlimited").is_none(), "{limited}");
        assert!(!limited["unreadable"].is_null(), "{limited}");
    }

    #[test]
    fn usage_without_any_setup_names_setup() {
        let mut bare = request();
        bare.runtime = None;
        let error = setup_hint(
            unavailable("usage_no_runtime_setup", Vec::new()),
            &bare,
            &context(),
        );
        for needle in [
            "no runtime is set up",
            "`wefton setup --data-dir /tmp/data`",
            "尚未設定任何執行環境",
        ] {
            assert!(error.message.contains(needle), "{}", error.message);
        }
    }

    #[test]
    fn usage_for_a_runtime_not_setup_names_it_and_the_setup() {
        // The requested runtime is not set up: the cause names it and
        // the set-up ones, with the setup command for it.
        let error = setup_hint(
            unavailable("usage_runtime_not_setup", vec!["meta.muse"]),
            &request(),
            &context(),
        );
        for needle in [
            "runtime 'other.runtime' is not set up",
            "set up: meta.muse",
            "wefton setup --runtime other.runtime",
            "尚未設定",
        ] {
            assert!(error.message.contains(needle), "{}", error.message);
        }
    }

    #[test]
    fn usage_for_a_runtime_with_nothing_setup_names_setup() {
        let error = setup_hint(
            unavailable("usage_runtime_not_setup", Vec::new()),
            &request(),
            &context(),
        );
        for needle in [
            "runtime 'other.runtime' is not set up",
            "no runtime is set up",
            "wefton setup",
            #[cfg(not(windows))]
            "--runtime other.runtime",
        ] {
            assert!(error.message.contains(needle), "{}", error.message);
        }
    }

    #[test]
    fn unreadable_runtimes_name_why_and_what_to_type() {
        let retry = "wefton usage --project p --runtime meta.muse";
        let repair = "wefton setup --runtime meta.muse";
        let api_route = "wefton api-route set --provider <provider-id> --model <model-id>";
        let sentence = unreadable_sentence(
            "meta.muse",
            &failed_snapshot("meta.muse", "usage_read_failed", vec![(0, false)]),
            retry,
            repair,
            api_route,
        );
        for needle in [
            "meta.muse",
            "no usage reading is stored yet",
            retry,
            "尚無使用量讀數",
        ] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        let mut odd = failed_snapshot("meta.muse", "usage_read_failed", vec![(0, false)]);
        odd.health.latest_attempt.reason = Some("usage_read_failed".into());
        let sentence = unreadable_sentence("meta.muse", &odd, retry, repair, api_route);
        for needle in [
            "last read failed (usage_read_failed)",
            retry,
            "上次讀取失敗",
        ] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        let sentence = unreadable_sentence(
            "meta.muse",
            &failed_snapshot("meta.muse", "usage_capability_unconfirmed", vec![(0, true)]),
            retry,
            repair,
            api_route,
        );
        for needle in ["not installed or not verified", repair, "尚未安裝"] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        let sentence = unreadable_sentence(
            "openai.codex",
            &failed_snapshot("openai.codex", "usage_read_failed", vec![(0, false)]),
            retry,
            repair,
            api_route,
        );
        for needle in ["reported by its turns", retry, "回合回報"] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        let sentence = unreadable_sentence(
            "openai.codex",
            &failed_snapshot(
                "openai.codex",
                "usage_scoped_launcher_unavailable",
                vec![(0, true)],
            ),
            retry,
            repair,
            api_route,
        );
        for needle in ["reported by its turns", retry, "回合回報"] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        let sentence = unreadable_sentence(
            "xai.grok",
            &failed_snapshot("xai.grok", "usage_read_failed", vec![(0, false)]),
            retry,
            repair,
            api_route,
        );
        for needle in ["between its turns", retry, "回合之間"] {
            assert!(sentence.contains(needle), "{sentence}");
        }
        assert!(!sentence.contains("run a turn first"), "{sentence}");
        let sentence = unreadable_sentence(
            "pi.pi",
            &failed_snapshot("pi.pi", "api_route_not_configured", vec![(0, true)]),
            retry,
            repair,
            api_route,
        );
        for needle in [
            "no API routes are configured",
            api_route,
            "尚未設定任何 API 路由",
        ] {
            assert!(sentence.contains(needle), "{sentence}");
        }
    }

    #[test]
    fn other_usage_errors_are_unchanged() {
        let mut other = unavailable("usage_runtime_not_setup", vec!["meta.muse"]);
        other.details.insert(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("usage_actor_refused".into()),
        );
        let message = other.message.clone();
        assert_eq!(setup_hint(other, &request(), &context()).message, message);
    }

    fn failed_snapshot(
        runtime: &str,
        reason: &str,
        attempts: Vec<(u64, bool)>,
    ) -> wefton_contracts::usage_records::UsageReadSnapshot {
        use wefton_contracts::usage_records::{
            ReadAttempt, ReadAttemptStatus, UsageBinding, UsageBindingHealth, UsageReadSnapshot,
        };
        let at = |minutes: u64| {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + minutes * 60)
        };
        let attempts: Vec<ReadAttempt> = attempts
            .into_iter()
            .enumerate()
            .map(|(n, (minutes, failed))| ReadAttempt {
                attempt_id: format!("a{n}"),
                observed_at_utc: at(minutes),
                status: if failed {
                    ReadAttemptStatus::Failed
                } else {
                    ReadAttemptStatus::Success
                },
                reason: failed.then(|| reason.to_string()),
            })
            .collect();
        let latest = attempts.last().cloned().unwrap();
        UsageReadSnapshot {
            binding: UsageBinding {
                project_id: "p".into(),
                runtime_or_route_id: runtime.into(),
                opaque_source_binding: "source".into(),
                pool_model_associations: Vec::new(),
                selected_at: at(0),
                assigned_at: None,
                statuses: std::collections::BTreeMap::new(),
                agent_id: None,
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            },
            readings: Vec::new(),
            last_good_readings: Vec::new(),
            attempts,
            health: UsageBindingHealth {
                project_id: "p".into(),
                opaque_source_binding: "source".into(),
                latest_attempt: latest,
                last_success_at: None,
                failure_episode_id: None,
            },
            history: Vec::new(),
            unknown_blocking_windows: Vec::new(),
            applicability_known: false,
            effective_check_minutes: 0,
            observed_at_utc: at(0),
        }
    }

    #[test]
    fn unreadable_names_since_when_and_why_in_words() {
        let snapshot = failed_snapshot(
            "google.agy",
            "read_failure:usage_source_not_signed_in",
            vec![(0, true), (5, true)],
        );
        let line = super::unreadable_sentence("google.agy", &snapshot, "retry", "repair", "route");
        assert!(line.contains("not readable since"), "{line}");
        assert!(line.contains("2023-11-14"), "{line}");
        assert!(line.contains("wefton login agy"), "{line}");
        assert!(line.contains("retry"), "{line}");
    }

    #[test]
    fn stale_shows_the_failure_first_and_the_old_value_after() {
        let snapshot = failed_snapshot(
            "github.copilot",
            "read_failure:usage_source_timed_out",
            vec![(0, false), (10, true)],
        );
        // Served from the store inside the retry pause: the failure is
        // older than this query, told as "since".
        let at = |minutes: u64| {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + minutes * 60)
        };
        let line = super::stale_sentence("github.copilot", &snapshot, "retry", at(20));
        assert!(line.contains("not readable since"), "{line}");
        assert!(line.contains("did not answer in time"), "{line}");
        assert!(line.contains("last stored reading"), "{line}");
    }

    #[test]
    fn stale_failure_from_this_query_names_the_read_just_now() {
        let snapshot = failed_snapshot(
            "openai.codex",
            "usage_source_not_signed_in",
            vec![(0, false), (10, true)],
        );
        // This query's own attempt failed: the record carries the
        // query's time, told as "just now", never a "since".
        let at = |minutes: u64| {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + minutes * 60)
        };
        let line = super::stale_sentence("openai.codex", &snapshot, "retry", at(10));
        assert!(line.contains("the read just now failed"), "{line}");
        assert!(line.contains("last stored reading"), "{line}");
        assert!(!line.contains("not readable since"), "{line}");
    }

    #[test]
    fn grok_unlimited_is_its_own_sentence_never_a_warning() {
        let line = super::pay_as_you_go_line("xai.grok", "unlimited", Some(125));
        assert!(
            line.contains(wefton_usage_rules::answers::GROK_NO_MONTHLY_CAP_EN),
            "{line}"
        );
        assert!(!line.contains("pay-as-you-go"), "{line}");
        let other = super::pay_as_you_go_line("xai.grok", "on", Some(0));
        assert!(other.contains("pay-as-you-go: on"), "{other}");
    }

    #[test]
    fn bare_usage_names_the_details_command_when_reads_fail() {
        let line = bare_usage_line(2, 1, Some("proj"), "human:ann");
        assert!(
            line.contains("wefton usage status --project proj --actor human:ann"),
            "{line}"
        );
        let ok = bare_usage_line(2, 0, Some("proj"), "human:ann");
        assert!(
            !ok.contains("usage status"),
            "a healthy answer stays short: {ok}"
        );
    }
}
