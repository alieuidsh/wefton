use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

#[path = "task_create.rs"]
mod task_create;

fn keep_strict_review_wait(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task: &str,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::review::ReviewService;
    use wefton_state_ports::store::Bounded;
    let candidates = store.list_bounded(
        "agents",
        &|row| {
            field(row, "projectId") == Some(project)
                && field(row, "role") == Some("reviewer")
                && field(row, "status").is_some_and(|status| status != "RETIRED")
        },
        4096,
        50_000,
    )?;
    let Bounded::Complete(candidates) = candidates else {
        return Err(error("reviewer list exceeds its limit"));
    };
    for candidate in candidates {
        if handles.cross_vendor(task, &candidate.id)? {
            return Ok(());
        }
    }
    handles.note_seat_wait(task, true)?;
    Ok(())
}

// The report committed before we tried to notify the leader. A failed
// notification must not invite a second report or replace the JSON receipt.
fn write_saved_report(
    row: wefton_state_ports::store::StoredRecord,
    wait: Result<(), WeftonError>,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    if let Err(error) = wait {
        use wefton_contracts::outside_text::{Outside, Screen};
        let detail = Screen::inline(Outside::read(error.message), 1024);
        let id = Screen::label(Outside::read(&row.id));
        wefton_foundation::eprintln_clean!(
            "Report saved for {id}. Could not confirm whether the task is waiting for a reviewer. Check review status before proceeding. / 任務 {id} 的報告已儲存，無法確認是否正在等待審查者，請先檢查審查進度。 {detail}"
        );
    }
    write_task(row, false, out)
}

pub type CheckEnvFactory = Arc<
    dyn Fn(
            &std::path::Path,
            Arc<dyn StatePorts>,
        ) -> Arc<dyn wefton_review::check_plan::CheckEnvironmentPort>
        + Send
        + Sync,
>;

pub fn dispatch(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    dispatch_inner(args, context, None, None, None, out).map_err(|mut e| {
        // The CLI renders usage errors directly, without the detail suffix.
        if matches!(args.get(1).map(String::as_str), Some("create" | "show"))
            && matches!(e.details.get("reason"), Some(JsonValue::String(reason)) if reason == "usage_error")
        {
            e.message.push_str(" (reason=usage_error)");
        }
        e
    })
}

pub fn dispatch_with_env(
    args: &[String],
    context: &GlobalContext,
    check_env_factory: Option<CheckEnvFactory>,
    stdin_override: Option<&[u8]>,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    dispatch_inner(args, context, None, check_env_factory, stdin_override, out)
}

/// The one worker-entry gate for Linux and Windows: the same request
/// check and the same `--actor` scan. The scan walks every adjacent pair,
/// so a lone flag such as `--json` can never shift it past a spoofed
/// `--actor`, and a positional-less `task precheck --json` is accepted.
fn worker_request_allowed(args: &[String], context: &GlobalContext) -> bool {
    crate::worker_cli_wire::valid_request_with_optional_positional(args)
        && !args
            .windows(2)
            .any(|pair| pair[0] == "--actor" && Some(pair[1].as_str()) != context.actor.as_deref())
}

#[cfg(target_os = "linux")]
pub fn dispatch_worker(
    args: &[String],
    context: &GlobalContext,
    agent: &str,
    out: &mut dyn std::io::Write,
    permit: &crate::channel_permission::Permit,
) -> Result<ExitCode, WeftonError> {
    dispatch_worker_with_stdin(args, context, agent, None, out, permit)
}

// The stdin-override worker path is Linux-only; on Windows the worker entry
// runs the same shared gate and continues without a stdin override.
#[cfg(windows)]
pub fn dispatch_worker(
    args: &[String],
    context: &GlobalContext,
    agent: &str,
    out: &mut dyn std::io::Write,
    _permit: &crate::channel_permission::Permit,
) -> Result<ExitCode, WeftonError> {
    if !worker_request_allowed(args, context) {
        return Err(worker_refusal());
    }
    dispatch_inner(args, context, Some((agent, None)), None, None, out)
}

#[cfg(target_os = "linux")]
pub fn dispatch_worker_with_stdin(
    args: &[String],
    context: &GlobalContext,
    agent: &str,
    stdin_override: Option<&[u8]>,
    out: &mut dyn std::io::Write,
    _permit: &crate::channel_permission::Permit,
) -> Result<ExitCode, WeftonError> {
    if !worker_request_allowed(args, context) {
        return Err(worker_refusal());
    }
    dispatch_inner(
        args,
        context,
        Some((agent, None)),
        None,
        stdin_override,
        out,
    )
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn dispatch_worker_in_turn(
    args: &[String],
    context: &GlobalContext,
    scope: &crate::worker_serve::WorkerScope,
    stdin: Option<&[u8]>,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if !worker_request_allowed(args, context) {
        return Err(worker_refusal());
    }
    let run = scope
        .turn
        .split_once('/')
        .filter(|(project, run)| *project == scope.project && !run.is_empty())
        .map(|(_, run)| run);
    dispatch_inner(args, context, Some((&scope.agent, run)), None, stdin, out)
}

#[path = "task_precheck_input.rs"]
mod precheck_input;
use precheck_input::parse_precheck_json;

/// Read from the catalog so new words appear in refusals too.
fn valid_task_words() -> Vec<&'static str> {
    let mut words: Vec<&'static str> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .find(|group| group.group == "task")
        .map(|group| group.words.to_vec())
        .unwrap_or_default();
    words.sort();
    words.dedup();
    words
}
fn invalid_reason(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [
            ("reason".into(), JsonValue::String(reason.into())),
            ("failingStep".into(), JsonValue::Null),
        ]
        .into_iter()
        .collect(),
    }
}

/// Whether a worker's `--summary` can become the final line: the same
/// COMPLETE/PARTIAL head the turn's settle files, on one line.
fn worker_report_head_ok(summary: &str) -> bool {
    if summary.contains(['\r', '\n']) {
        return false;
    }
    let rest_ok = |rest: &str| {
        rest.is_empty() || rest.starts_with(' ') || rest.starts_with(':') || rest.starts_with(';')
    };
    ["PARTIAL BLOCKED", "PARTIAL STOPPED", "PARTIAL"]
        .into_iter()
        .any(|head| summary.strip_prefix(head).is_some_and(rest_ok))
        || summary.strip_prefix("COMPLETE").is_some_and(rest_ok)
}

/// A bound worker's `task report --help`: only the final line is taught,
/// never a filing command.
fn worker_report_help(out: &mut dyn std::io::Write) -> Result<ExitCode, WeftonError> {
    writeln!(
        out,
        "task report files nothing in a turn. End your turn with exactly this line:\nTASK_REPORT <task-id>: <status> <summary>\nOrdered work is not too big: commit each finished step and continue. A PARTIAL with commits and named remaining work starts the next turn. Ask `wefton task ask` once only if parts need different people, conflict, or the brief’s limit cannot hold; do not repeat after an answer. Use COMPLETE for finished work. / 回合內的 task report 不登記任何內容：請以 TASK_REPORT 行作結。有先後順序的工作不算太大：每完成一步就提交並繼續。PARTIAL 列出已提交與剩餘工作後，下一回合會開始。只有各部分需要不同的人、互相矛盾或無法遵守簡報限制時，才用 `wefton task ask` 提問一次；得到答案後不要再問。完成工作用 COMPLETE。"
    )
    .map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    out.flush().map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    Ok(ExitCode::Success)
}

/// A bound worker's `task report`: file nothing, change nothing. The
/// turn's settle is the one place that files a worker's report, from the
/// TASK_REPORT line. The scope checks above already pinned the own task
/// and project, so only the text's form is left to check here.
fn worker_report_preview(
    id: &str,
    summary: Option<String>,
    artifacts: Vec<JsonValue>,
    checks: Vec<JsonValue>,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if !artifacts.is_empty() || !checks.is_empty() {
        return Err(error(
            "task report in a turn files nothing: write checks in your reply as CHECK lines and end it with the TASK_REPORT line / 回合內的 task report 不登記任何內容：請把檢查寫在回覆的 CHECK 行，並以 TASK_REPORT 行結尾",
        ));
    }
    let summary = summary
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    if summary.is_empty() || !worker_report_head_ok(&summary) {
        return Err(error(
            "task report needs --summary starting with COMPLETE or PARTIAL on one line / task report 的 --summary 須為一行，以 COMPLETE 或 PARTIAL 開頭",
        ));
    }
    let final_line = format!("TASK_REPORT {id}: {summary}");
    if json {
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(
                [
                    ("ok".into(), JsonValue::Bool(true)),
                    ("finalLine".into(), JsonValue::String(final_line)),
                ]
                .into()
            ))
        )
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
    } else {
        writeln!(
            out,
            "Not filed yet. End your turn with exactly this line:\n{final_line}"
        )
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
    }
    out.flush().map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    Ok(ExitCode::Success)
}

fn dispatch_inner(
    args: &[String],
    context: &GlobalContext,
    worker: Option<(&str, Option<&str>)>,
    check_env_factory: Option<CheckEnvFactory>,
    stdin_override: Option<&[u8]>,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let scoped_agent = worker.map(|(agent, _)| agent);
    let subcommand = args.get(1).map(String::as_str);
    if matches!(subcommand, Some("split-accept" | "split-reject")) {
        return Err(error(
            "Ask once with `wefton task ask` and answer the worker’s question in the leader inbox / 用 `wefton task ask` 提問一次，由負責人在收件匣回答。",
        ));
    }
    if subcommand == Some("report")
        && scoped_agent.is_some()
        && args.iter().any(|arg| arg == "--help")
    {
        return worker_report_help(out);
    }
    if subcommand == Some("reply") {
        crate::task_reply_file::print_saved_reply(&args[2..], context, scoped_agent, out)?;
        return Ok(ExitCode::Success);
    }
    let show = subcommand == Some("show");
    let set_due = subcommand == Some("set-due") && scoped_agent.is_none();
    let waive_checks = subcommand == Some("waive-checks") && scoped_agent.is_none();
    let create = subcommand == Some("create") && scoped_agent.is_none();
    let list = subcommand == Some("list") && scoped_agent.is_none();
    if create && args.iter().any(|arg| arg == "--example") {
        let example = wefton_task_rules::brief_cap::BRIEF_EXAMPLE;
        let example = if args.iter().any(|arg| arg == "--json") {
            format!("{}\n", serde_json::json!({"ok": true, "example": example}))
        } else {
            format!(
                "{example}{}",
                wefton_task_rules::brief_cap::BRIEF_EXAMPLE_NOTE
            )
        };
        out.write_all(example.as_bytes())
            .map_err(|_| error("cannot write the example / 無法寫出範例"))?;
        return Ok(ExitCode::Success);
    }
    let argument_error = |en: &str, zh: &str| {
        if create || show || set_due {
            error(&format!("{en} / {zh}"))
        } else {
            error(en)
        }
    };
    let mut options = task_create::Create::default();
    let mut raw = false;
    if !show
        && !set_due
        && !create
        && !waive_checks
        && !list
        && !matches!(
            subcommand,
            Some("close" | "precheck" | "report" | "return" | "hand-over" | "waive-dependency")
        )
    {
        return Err(error(&format!(
            "unknown or missing task subcommand: {}; valid subcommands: {}",
            subcommand.unwrap_or("(none)"),
            valid_task_words().join(", ")
        )));
    }
    let mut id: Option<String> = None;
    let mut actor: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut return_to = None;
    let mut return_base = None;
    let mut force = false;
    let mut drop_task = false;
    let mut without_work = false;
    let mut answered = false;
    let mut waive: Option<String> = None;
    let mut summary = None;
    let mut epoch = None;
    let mut artifacts = Vec::new();
    let mut checks = Vec::new();
    let mut cli_project: Option<String> = None;
    let mut cli_agent: Option<String> = None;
    let mut waived_dependency = None;
    let mut cli_tip: Option<String> = None;
    let mut cli_version: Option<u64> = None;
    let mut cli_key: Option<String> = None;
    let mut project_arg: Option<&str> = None;
    let mut has_json_flag = false;
    let mut i = 2;
    while i < args.len() {
        let arg = &args[i];
        let option = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
        if subcommand == Some("close") && matches!(option, "--summary" | "--artifact" | "--check") {
            let report =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "report"]);
            return Err(error(&format!(
                "Use {report} for {option} before task close / 請先用 {report} 提交 {option}，再關閉工作"
            )));
        }
        if subcommand == Some("report")
            && matches!(option, "--force" | "--reason" | "--waive-review")
        {
            return Err(error(&format!(
                "{option} is only for task close / {option} 僅適用於 task close"
            )));
        }
        if matches!(subcommand, Some("show" | "report")) && arg == "--json" {
            i += 1;
            continue;
        }
        use wefton_feature_ports::commands::flags::{
            TASK, TASK_CREATE, TASK_HANDOVER, TASK_LIST, TASK_PRECHECK, TASK_RETURN, TASK_SET_DUE,
            TASK_SHOW, TASK_WAIVE_CHECKS, find,
        };
        let allowed_flags = if subcommand == Some("precheck") {
            TASK_PRECHECK
        } else if create {
            TASK_CREATE
        } else if set_due {
            TASK_SET_DUE
        } else if show {
            TASK_SHOW
        } else if list {
            TASK_LIST
        } else if waive_checks {
            TASK_WAIVE_CHECKS
        } else if subcommand == Some("report") {
            wefton_feature_ports::commands::flags::TASK_REPORT
        } else if subcommand == Some("return") {
            TASK_RETURN
        } else if subcommand == Some("waive-dependency") {
            wefton_feature_ports::commands::flags::TASK_WAIVE_DEPENDENCY
        } else if subcommand == Some("hand-over") {
            TASK_HANDOVER
        } else {
            TASK
        };
        match arg
            .strip_prefix("--")
            .and_then(|name| find(allowed_flags, name))
        {
            Some(flag) if flag.value.is_some() => {
                i += 1;
                let value = args
                    .get(i)
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                    .ok_or_else(|| argument_error("option needs a value", "選項需要值"))?;
                match flag.name {
                    "project" if create => project_arg = Some(value.as_str()),
                    "brief-file" if options.file.is_none() => options.file = Some(value),
                    "request-id" if options.request_id.is_none() => {
                        options.request_id = Some(value)
                    }
                    "tier" if options.tier.is_none() => options.tier = Some(value),
                    "brief-file" | "request-id" | "tier" => {
                        return Err(error("Repeated create flag / 建立旗標重複"));
                    }
                    "due" if options.due.is_none() => options.due = Some(value),
                    "due" => return Err(error("Use one --due option / --due 只能指定一次")),
                    "depends-on" if create => options.dependencies.push(value.clone()),
                    "depends-on" if waived_dependency.is_none() => {
                        waived_dependency = Some(value.clone())
                    }
                    "depends-on" => return Err(error("pass --depends-on once")),
                    "actor" => actor = Some(value.clone()),
                    "reason" => reason = Some(value.clone()),
                    "to" if return_to.is_none() => return_to = Some(value.as_str()),
                    "base"
                        if return_base.is_none()
                            && matches!(value.as_str(), "repaired" | "before-repair") =>
                    {
                        return_base = Some(value.as_str())
                    }
                    "to" | "base" => {
                        return Err(error(
                            "Use one --to and one --base (repaired or before-repair) / --to 和 --base 只能各指定一次，基準須為 repaired 或 before-repair",
                        ));
                    }
                    "waive-review" => waive = Some(value.clone()),
                    "owner-epoch" => {
                        let parsed = value.parse::<u64>().ok().filter(|_| epoch.is_none()).ok_or_else(||WeftonError {
                            code: ErrorCode::InvalidInput,
                            message: "task_epoch_invalid: Supply one unsigned assignment epoch. / 請提供一個非負整數的指派世代。".into(),
                            details: [("reason".into(),JsonValue::String("task_epoch_invalid".into()))].into(),
                        })?;
                        epoch = Some(parsed);
                    }
                    "summary" => summary = Some(value.clone()),
                    "artifact" => artifacts.push(JsonValue::Object(
                        [("value".into(), JsonValue::String(value.clone()))].into(),
                    )),
                    "check" => checks.push(JsonValue::Object(
                        [("value".into(), JsonValue::String(value.clone()))].into(),
                    )),
                    "project" => cli_project = Some(value.clone()),
                    "agent" => cli_agent = Some(value.clone()),
                    "tip" => cli_tip = Some(value.clone()),
                    "version" => {
                        let parsed = value.parse::<u64>().map_err(|_| {
                            invalid_reason(
                                "invalid_version",
                                "--version must be a positive integer / --version 必須為正整數",
                            )
                        })?;
                        if parsed == 0 {
                            return Err(invalid_reason(
                                "invalid_version",
                                "--version must be a positive integer / --version 必須為正整數",
                            ));
                        }
                        cli_version = Some(parsed);
                    }
                    "key" => cli_key = Some(value.clone()),
                    _ => {}
                }
            }
            Some(flag) => match flag.name {
                "force" => force = true,
                "drop" => drop_task = true,
                "answered" => answered = true,
                "json" => {
                    has_json_flag = true;
                    options.json = true;
                }
                "brief-raw" if scoped_agent.is_none() => raw = true,
                "without-work" if subcommand == Some("hand-over") => without_work = true,
                _ => {}
            },
            _ if show && !create && arg == "--project" => {
                i += 1;
                cli_project = Some(
                    args.get(i)
                        .filter(|value| !value.is_empty() && !value.starts_with("--"))
                        .ok_or_else(|| error("--project needs a value / --project 需要值"))?
                        .clone(),
                );
            }
            _ if create && arg.starts_with("--project=") => {
                project_arg = arg
                    .strip_prefix("--project=")
                    .filter(|value| !value.is_empty());
                if project_arg.is_none() {
                    return Err(error("--project needs a value / --project 需要值"));
                }
            }
            _ if show && !create && arg.starts_with("--project=") => {
                cli_project = arg
                    .strip_prefix("--project=")
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
                if cli_project.is_none() {
                    return Err(error("--project needs a value / --project 需要值"));
                }
            }
            _ if arg.starts_with("--data-dir=") => {}
            _ if list && !arg.starts_with('-') => {
                return Err(error(
                    "task list takes no task id / task list 不接受任務編號",
                ));
            }
            _ if !create && !arg.starts_with('-') && id.is_none() => id = Some(arg.clone()),
            _ if set_due && !arg.starts_with('-') && options.due.is_none() => {
                options.due = Some(arg)
            }
            _ => {
                if create || show || set_due {
                    return Err(error("Invalid task arguments / 任務參數無效"));
                }
                if arg.starts_with("--artifact=") || arg.starts_with("--check=") {
                    return Err(error(
                        "invalid task arguments; --artifact and --check take plain text",
                    ));
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    let flag = arg.split('=').next().unwrap_or(arg.as_str());
                    let subcommand = subcommand.unwrap_or_default();
                    let declared;
                    let usage_list = if subcommand == "report" {
                        declared = allowed_flags
                            .iter()
                            .map(|flag| format!("--{}", flag.name))
                            .collect::<Vec<_>>()
                            .join(" ");
                        declared.as_str()
                    } else if subcommand == "precheck" {
                        "--project --actor --tip --version --key --json --data-dir"
                    } else if subcommand == "return" || subcommand == "waive-checks" {
                        "--project --actor --reason --data-dir"
                    } else if subcommand == "waive-dependency" {
                        "--project --actor --depends-on --data-dir"
                    } else if subcommand == "hand-over" {
                        "--project --actor --agent --data-dir --without-work"
                    } else if subcommand == "list" {
                        "--project --actor --data-dir --json"
                    } else if subcommand == "close" {
                        "--force --drop --answered --actor --project --reason --waive-review --data-dir"
                    } else {
                        "--force --actor --reason --waive-review --summary --artifact --check --data-dir"
                    };
                    return Err(error(&format!(
                        "unknown flag {flag} / 未知旗標 {flag}; task {subcommand} accepts: {usage_list} (see task {subcommand} --help)"
                    )));
                }
                return Err(error(
                    "invalid task arguments; --artifact and --check take plain text",
                ));
            }
        }
        i += 1;
    }

    if list {
        let actor = actor
            .as_deref()
            .or(context.actor.as_deref())
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| error("task list requires --actor / task list 需要 --actor"))?;
        let project = cli_project
            .as_deref()
            .or(context.project.as_deref())
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| error("task list requires --project / task list 需要 --project"))?
            .to_string();
        if !context.data_dir.is_dir() {
            return Err(crate::context_defaults::missing_data_dir());
        }
        let root = &context.data_dir;
        let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
        let store = wefton_storage::st_store::open_pinned_file_store(
            &pin,
            wefton_storage::st_store::FileStoreOptions {
                dir: root.clone(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 8 * 1024 * 1024,
            },
        );
        let state = Arc::new(wefton_storage::st_store::storage_state_ports(
            store,
            wefton_storage::st_audit_log::open_audit_log(
                wefton_storage::st_audit_log::AuditLogOptions {
                    file: root.join("audit.log"),
                    lock_timeout: Duration::from_secs(10),
                    max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
                },
            ),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
                root,
            )?),
            Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials),
        ));
        if state.store().get("projects", &project)?.is_none() {
            return Err(error("project not found / 找不到專案"));
        }
        let store = state.project_store(&project)?;
        let authorized = match wefton_policy_rules::rbac::parse_principal(actor) {
            wefton_policy_rules::rbac::Principal::Human(_) => true,
            wefton_policy_rules::rbac::Principal::Agent(agent) => {
                // One word for one thing: the guide's seat name counts as the
                // actor; unresolved falls back to the id lookup it replaced.
                let seats: Arc<dyn StatePorts> = state.clone();
                let seats = wefton_agents::agent_registry::agent_registry(
                    seats,
                    Arc::new(wefton_process::clock::NativeClock),
                );
                let agent = seats
                    .resolve_agent_id(&agent, Some(&project))
                    .unwrap_or(agent);
                store.get("agents", &agent)?.is_some_and(|row| {
                    field(&row, "projectId") == Some(&project)
                        && field(&row, "role") == Some("leader")
                        && matches!(field(&row, "status"), Some("IDLE" | "BUSY"))
                        && matches!(
                            row.fields.get("revoked"),
                            None | Some(JsonValue::Bool(false))
                        )
                })
            }
            wefton_policy_rules::rbac::Principal::Invalid => false,
        };
        if !authorized {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "Only a human or project leader may list these tasks / 僅人員或專案領導者可列出任務".into(),
                details: [("reason".into(), JsonValue::String("task_list_forbidden".into()))].into(),
            });
        }
        let mut rows = store.list("tasks", &|row| {
            field(row, "projectId") == Some(project.as_str())
        })?;
        rows.sort_by(|left, right| left.id.cmp(&right.id));
        if has_json_flag {
            let items: Vec<JsonValue> = rows
                .iter()
                .map(|row| {
                    let mut fields: std::collections::BTreeMap<String, JsonValue> = [
                        ("id".to_string(), JsonValue::String(row.id.clone())),
                        (
                            "state".to_string(),
                            JsonValue::String(field(row, "state").unwrap_or("-").to_string()),
                        ),
                        (
                            "tier".to_string(),
                            JsonValue::String(
                                field(row, "tier")
                                    .unwrap_or(
                                        wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER,
                                    )
                                    .to_owned(),
                            ),
                        ),
                        (
                            "assignee".to_string(),
                            field(row, "assignee")
                                .map(str::to_string)
                                .map(JsonValue::String)
                                .unwrap_or(JsonValue::Null),
                        ),
                        (
                            "blocked".to_string(),
                            JsonValue::Bool(matches!(
                                row.fields.get("blocked"),
                                Some(JsonValue::Bool(true))
                            )),
                        ),
                    ]
                    .into_iter()
                    .collect();
                    if matches!(
                        row.fields.get("answerNoChange"),
                        Some(JsonValue::Bool(true))
                    ) {
                        fields.insert("answerNoChange".to_string(), JsonValue::Bool(true));
                    }
                    if let Some(value) = row.fields.get("second_look_of") {
                        fields.insert("second_look_of".to_string(), value.clone());
                    }
                    JsonValue::Object(fields)
                })
                .collect();
            writeln!(
                out,
                "{}",
                wefton_storage::st_audit_log::canonical_json(&JsonValue::Array(items))
            )
            .map_err(|_| error("cannot write the task list / 無法寫出任務清單"))?;
            return Ok(ExitCode::Success);
        }
        if rows.is_empty() {
            writeln!(out, "no tasks / 沒有任務")
                .map_err(|_| error("cannot write the task list / 無法寫出任務清單"))?;
            return Ok(ExitCode::Success);
        }
        for row in &rows {
            let no_change = if matches!(
                row.fields.get("answerNoChange"),
                Some(JsonValue::Bool(true))
            ) {
                " (answer, no change)"
            } else {
                ""
            };
            let advisory = if row.fields.contains_key("second_look_of") {
                " (second look)"
            } else {
                ""
            };
            writeln!(
                out,
                "task {} {} tier={} assignee={} blocked={}{}{}",
                row.id,
                field(row, "state").unwrap_or("-"),
                field(row, "tier")
                    .unwrap_or(wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER),
                field(row, "assignee").unwrap_or("-"),
                matches!(row.fields.get("blocked"), Some(JsonValue::Bool(true))),
                no_change,
                advisory,
            )
            .map_err(|_| error("cannot write the task list / 無法寫出任務清單"))?;
        }
        return Ok(ExitCode::Success);
    }

    let mut payload_digest: Option<String> = None;
    if subcommand == Some("precheck") && (has_json_flag || stdin_override.is_some()) {
        let owned_stdin;
        let stdin_slice = if let Some(override_bytes) = stdin_override {
            override_bytes
        } else {
            let mut buf = Vec::new();
            std::io::stdin()
                .lock()
                .take(65_537)
                .read_to_end(&mut buf)
                .map_err(|e| WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                })?;
            if buf.len() > 65_536 {
                return Err(invalid_reason(
                    "precheck_payload_too_large",
                    "precheck JSON stdin exceeds 64 KiB limit / 前置檢查 JSON 輸入超過 64 KiB 上限",
                ));
            }
            owned_stdin = buf;
            &owned_stdin
        };
        if !stdin_slice.trim_ascii().is_empty() {
            let parsed = parse_precheck_json(stdin_slice)?;
            if let Some(pos_id) = &id
                && pos_id != &parsed.task
            {
                return Err(invalid_reason(
                    "task_id_mismatch",
                    "positional task id conflicts with JSON `task` / 位置參數任務識別碼與 JSON `task` 不符",
                ));
            }
            id = Some(parsed.task);
            if let Some(p) = parsed.project {
                if let Some(cli_p) = &cli_project
                    && cli_p != &p
                {
                    return Err(invalid_reason(
                        "project_mismatch",
                        "--project conflicts with JSON `project` / --project 與 JSON `project` 不符",
                    ));
                }
                cli_project = Some(p);
            }
            if let Some(a) = parsed.actor {
                if scoped_agent.is_some() && context.actor.as_deref() != Some(a.as_str()) {
                    return Err(worker_refusal());
                }
                if let Some(cli_a) = &actor
                    && cli_a != &a
                {
                    return Err(invalid_reason(
                        "actor_mismatch",
                        "--actor conflicts with JSON `actor` / --actor 與 JSON `actor` 不符",
                    ));
                }
                actor = Some(a);
            }
            if let Some(t) = parsed.tip {
                if let Some(cli_t) = &cli_tip
                    && cli_t != &t
                {
                    return Err(invalid_reason(
                        "tip_flag_mismatch",
                        "--tip conflicts with JSON `tip` / --tip 與 JSON `tip` 不符",
                    ));
                }
                cli_tip = Some(t);
            }
            if let Some(v) = parsed.version {
                if let Some(cli_v) = cli_version
                    && cli_v != v
                {
                    return Err(invalid_reason(
                        "version_flag_mismatch",
                        "--version conflicts with JSON `version` / --version 與 JSON `version` 不符",
                    ));
                }
                cli_version = Some(v);
            }
            if let Some(k) = parsed.key {
                if let Some(cli_k) = &cli_key
                    && cli_k != &k
                {
                    return Err(invalid_reason(
                        "key_flag_mismatch",
                        "--key conflicts with JSON `key` / --key 與 JSON `key` 不符",
                    ));
                }
                cli_key = Some(k);
            }
            payload_digest = Some(parsed.payload_digest);
        } else if id.is_none() {
            return Err(error(
                "task precheck --json requires a JSON payload or task id",
            ));
        }
    }

    let id = id
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .or(create.then_some(""))
        .ok_or_else(|| argument_error("task requires a task id", "請提供任務編號"))?;
    let actor = actor
        .as_deref()
        .or(context.actor.as_deref())
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| argument_error("task requires --actor", "請提供 --actor"))?;
    // A1: the effective actor is also bound by the agent binding. An
    // agent-bound caller cannot act under another actor's name (close
    // attribution and precheck's agent gate both rest on this string), and
    // a malformed binding is refused. With no binding nothing changes. The
    // worker channel binds the agent it recorded for the turn, never this
    // process's environment.
    let binding = match scoped_agent {
        Some(agent) => crate::context_command::AgentBinding::Bound(agent.to_owned()),
        None => crate::context_command::agent_binding(),
    };
    match crate::context_command::check_bound_actor(actor, &binding) {
        crate::context_command::BoundActor::Allowed => {}
        crate::context_command::BoundActor::Forbidden => {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "task actor is forbidden for this agent-bound caller / 此代理繫結呼叫者不得使用該任務操作者"
                    .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("task_actor_forbidden".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
        crate::context_command::BoundActor::InvalidBinding(detail) => {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: format!("task agent binding is refused: {detail} / 任務代理繫結無效"),
                details: [(
                    "reason".into(),
                    JsonValue::String("task_agent_binding_invalid".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
    }

    if subcommand == Some("precheck")
        && !matches!(
            wefton_policy_rules::rbac::parse_principal(actor),
            wefton_policy_rules::rbac::Principal::Agent(_)
        )
    {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "task precheck is an agent-only command / task precheck 僅限代理執行".into(),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("precheck_actor_forbidden".into()),
                ),
                ("failingStep".into(), JsonValue::Null),
            ]
            .into_iter()
            .collect(),
        });
    }

    if subcommand == Some("close")
        && matches!(
            wefton_policy_rules::rbac::parse_principal(actor),
            wefton_policy_rules::rbac::Principal::Invalid
        )
    {
        // The gate takes any valid principal, agent actors included:
        // the error names the leader too.
        let (who, _) = wefton_contracts::actor_hint::who_may(
            wefton_contracts::actor_hint::CommandActors::LeaderAndPerson,
        );
        return Err(error(&format!("task close requires --actor {who}")));
    }
    if subcommand != Some("close") && waive.is_some() {
        return Err(error(
            "--waive-review is only for task close / --waive-review 僅適用於 task close",
        ));
    }
    if drop_task && subcommand != Some("close") {
        return Err(error(
            "--drop is only for task close / --drop 僅適用於 task close",
        ));
    }
    if answered && (subcommand != Some("close") || force || drop_task || waive.is_some()) {
        return Err(error(
            "--answered is only for task close and cannot be combined with --force, --drop or --waive-review / --answered 僅適用於 task close，且不能與 --force、--drop 或 --waive-review 併用",
        ));
    }
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    let root = &context.data_dir;
    use wefton_state_ports::filesystem::LocalFolderGuard;
    wefton_host_state::core_synced_folders::SyncedFolderGuard.assert_local_folder(root)?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
    let credentials: Box<dyn wefton_state_ports::credentials::CredentialPort> =
        if show || create || set_due {
            Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials)
        } else {
            Box::new(wefton_host_state::signin_store::host_credential_store(
                root,
                vec![],
            )?)
        };
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        credentials,
    ));
    let mut new_task_mod = None;
    let project = if create {
        let project = crate::context_defaults::required_project(project_arg, context)?;
        if state.store().get("projects", &project)?.is_none() {
            return Err(error("Project not found / 找不到專案"));
        }
        state.project_store(&project)?;
        new_task_mod = Some(task_create::resolve_new_task_mod(
            root,
            state.as_ref(),
            &project,
        )?);
        project
    } else if let Some(agent) = scoped_agent {
        let project = context.project.as_deref().ok_or_else(worker_refusal)?;
        if let Some(requested_project) = &cli_project
            && requested_project != project
        {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "Cross-project task access is forbidden / 禁止跨專案存取任務".into(),
                details: [
                    (
                        "reason".into(),
                        JsonValue::String("cross_project_task_rejected".into()),
                    ),
                    ("failingStep".into(), JsonValue::Null),
                ]
                .into_iter()
                .collect(),
            });
        }
        let row = state
            .project_store(project)?
            .get("tasks", id)
            .map_err(|e| wefton_messages::reader::read_error("tasks", e))?;
        row.filter(|row| worker_task_owned(row, project, agent))
            .ok_or_else(worker_refusal)?;
        project.to_owned()
    } else if let Some(requested_project) = &cli_project {
        if state.store().get("projects", requested_project)?.is_none() {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "project not found / 找不到專案".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("project_not_found".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
        if state
            .project_store(requested_project)?
            .get("tasks", id)
            .map_err(|e| wefton_messages::reader::read_error("tasks", e))?
            .is_none()
        {
            for record in wefton_messages::reader::rows(state.store(), "projects", &|_| true)? {
                if record.id != *requested_project
                    && state
                        .project_store(&record.id)?
                        .get("tasks", id)
                        .map_err(|e| wefton_messages::reader::read_error("tasks", e))?
                        .is_some()
                {
                    return Err(WeftonError {
                        code: ErrorCode::Forbidden,
                        message: "Cross-project task access is forbidden / 禁止跨專案存取任務"
                            .into(),
                        details: [
                            (
                                "reason".into(),
                                JsonValue::String("cross_project_task_rejected".into()),
                            ),
                            ("failingStep".into(), JsonValue::Null),
                        ]
                        .into_iter()
                        .collect(),
                    });
                }
            }
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: if show {
                    "task not found / 找不到任務"
                } else {
                    "task not found"
                }
                .into(),
                details: if show {
                    [("reason".into(), JsonValue::String("task_not_found".into()))].into()
                } else {
                    Default::default()
                },
            });
        }
        requested_project.clone()
    } else {
        let mut project = None;
        for record in wefton_messages::reader::rows(state.store(), "projects", &|_| true)? {
            if state
                .project_store(&record.id)?
                .get("tasks", id)
                .map_err(|e| wefton_messages::reader::read_error("tasks", e))?
                .is_some()
            {
                if project.is_some() {
                    return Err(argument_error("task id is ambiguous", "任務編號不唯一"));
                }
                project = Some(record.id);
            }
        }
        project.ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: if show {
                "task not found / 找不到任務"
            } else {
                "task not found"
            }
            .into(),
            details: if show {
                [("reason".into(), JsonValue::String("task_not_found".into()))].into()
            } else {
                Default::default()
            },
        })?
    };
    if !show
        && state
            .project_store(&project)?
            .get("tasks", id)?
            .is_some_and(|row| !wefton_feature_ports::task_wait::delivery_task(&row))
    {
        return Err(error(
            "The runner manages independent reviews / 獨立審查由執行器管理",
        ));
    }
    if show {
        if cli_project
            .as_deref()
            .or(context.project.as_deref())
            .is_some_and(|scope| scope != project)
        {
            return Err(error("task belongs to another project / 任務屬於其他專案"));
        }
        let store = state.project_store(&project)?;
        let authorized = match wefton_policy_rules::rbac::parse_principal(actor) {
            wefton_policy_rules::rbac::Principal::Human(_) => true,
            wefton_policy_rules::rbac::Principal::Agent(agent) => {
                // One word for one thing: the guide's seat name counts as the
                // actor; unresolved falls back to the id lookup it replaced.
                let seats: Arc<dyn StatePorts> = state.clone();
                let seats = wefton_agents::agent_registry::agent_registry(
                    seats,
                    Arc::new(wefton_process::clock::NativeClock),
                );
                let agent = seats
                    .resolve_agent_id(&agent, Some(&project))
                    .unwrap_or(agent);
                store.get("agents", &agent)?.is_some_and(|row| {
                    field(&row, "projectId") == Some(&project)
                        && field(&row, "role") == Some("leader")
                        && matches!(field(&row, "status"), Some("IDLE" | "BUSY"))
                        && matches!(
                            row.fields.get("revoked"),
                            None | Some(JsonValue::Bool(false))
                        )
                })
            }
            wefton_policy_rules::rbac::Principal::Invalid => false,
        };
        if scoped_agent.is_none() && !authorized {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "Only a human or project leader may show this task / 僅人員或專案領導者可檢視此任務".into(),
                details: [("reason".into(), JsonValue::String("task_show_forbidden".into()))].into(),
            });
        }
        let mut row = store
            .get("tasks", id)
            .map_err(|e| wefton_messages::reader::read_error("tasks", e))?
            .filter(|row| field(row, "projectId") == Some(project.as_str()))
            .ok_or_else(|| error("task not found / 找不到任務"))?;
        task_create::show(&mut row, raw, out)?;
        if raw {
            return Ok(ExitCode::Success);
        }
        let reads = (
            state.store().hold_read_connection(),
            store.hold_read_connection(),
        );
        if scoped_agent.is_none() {
            crate::task_reply_file::show_legacy_replies(store, &mut row, &project)?;
            // A paused assignment has no turn outcome yet. Show its empty
            // reply history without writing an outcome to the task.
            if field(&row, "assignee").is_some()
                && !row.fields.contains_key("workerTurnReplies")
                && wefton_state_ports::effects::current(state.root_store())?.is_some()
            {
                row.fields
                    .insert("workerTurnReplies".into(), JsonValue::Array(Vec::new()));
            }
        }
        if scoped_agent.is_some_and(|agent| !worker_task_owned(&row, &project, agent)) {
            return Err(worker_refusal());
        }
        if scoped_agent.is_none()
            && (row.fields.contains_key("reviewPartVerdicts") || row.fields.contains_key("reviews"))
        {
            let notes = wefton_messages::message_service::review_part_notes(store, id)?;
            if !notes.is_empty() {
                row.fields
                    .insert("reviewPartNotes".into(), JsonValue::Array(notes));
            }
        }
        crate::task_reply_file::show_whole_question(store, &project, &mut row)?;
        if let Some(JsonValue::String(agent)) = row.fields.get("assignee") {
            let snapshot = assignee_evidence(store, agent, id)?;
            if let Some(snapshot) = snapshot {
                for key in [
                    "runtime_tier",
                    "runtime_admission",
                    "warning_en",
                    "warning_zh_tw",
                ] {
                    if let Some(value) = snapshot.fields.get(key) {
                        row.fields.insert(key.into(), value.clone());
                    }
                }
            }
        }
        task_create::enrich_mod_fields(state.as_ref(), &project, &mut row)?;
        task_create::show_deadline(&mut row);
        let summary = crate::check_summary::task_view(store, &row);
        row.fields
            .insert("checkSummary".into(), JsonValue::String(summary));
        #[cfg(target_os = "linux")]
        task_create::show_acceptance(state.as_ref(), &project, &mut row)?;
        let whole_replies =
            crate::task_reply_file::name_whole_replies(store, &project, &mut row, actor, context)?;
        // A task the old program moved after its report: name it in the
        // row itself (the next line carries the command that gives it back).
        if let Some(reporter) = wefton_messages::task_lifecycle::moved_after_report(&row.fields) {
            let assignee = field(&row, "assignee").unwrap_or("?").to_string();
            let id = row.id.clone();
            row.fields.insert(
                "warning_en".into(),
                JsonValue::String(format!(
                    "task {id} was moved after its report: assignee {assignee} never reported, the stored report belongs to {reporter}"
                )),
            );
            row.fields.insert(
                "warning_zh_tw".into(),
                JsonValue::String(format!(
                    "任務 {id} 在回報後被移走：負責人 {assignee} 未曾回報，儲存的報告屬於 {reporter}"
                )),
            );
        }
        // A task may still name a retired seat: name it in the row
        // itself (the next line carries the command that hands it
        // over). A reported task whose worker is gone stays silent
        // until its review says FAIL — only then must the leader give
        // the rework to a new worker.
        if !row.fields.contains_key("warning_en") {
            let shown_state = field(&row, "state").unwrap_or("");
            let open = matches!(
                shown_state,
                "READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED"
            );
            if open
                && let Some(assignee) = crate::next_commands::retired_assignee(store, &row)
                && (!matches!(shown_state, "REPORTED")
                    || crate::next_commands::restack_pending(&row))
            {
                let id = row.id.clone();
                row.fields.insert(
                    "warning_en".into(),
                    JsonValue::String(format!(
                        "task {id} waits for a new worker: its assignee {assignee} is retired"
                    )),
                );
                row.fields.insert(
                    "warning_zh_tw".into(),
                    JsonValue::String(format!(
                        "任務 {id} 等待新的工人：其負責人 {assignee} 已退役"
                    )),
                );
            } else if matches!(shown_state, "REPORTED")
                && let Some((gone, reviewer)) =
                    crate::next_commands::fail_with_worker_gone(store, &row)
            {
                let id = row.id.clone();
                row.fields.insert(
                    "warning_en".into(),
                    JsonValue::String(format!(
                        "task {id} REPORTED, review FAIL by {reviewer}: the worker {gone} is gone, give it to a new worker"
                    )),
                );
                row.fields.insert(
                    "warning_zh_tw".into(),
                    JsonValue::String(format!(
                        "任務 {id} 已回報，審查者 {reviewer} 未通過：其工人 {gone} 已退役，請交給新的工人"
                    )),
                );
            } else if matches!(shown_state, "REPORTED")
                && let Some(reviewer) = crate::next_commands::retired_reviewer_awaited(store, &row)
            {
                let id = row.id.clone();
                row.fields.insert(
                    "warning_en".into(),
                    JsonValue::String(format!(
                        "task {id} waits for a new reviewer: its reviewer {reviewer} is retired"
                    )),
                );
                row.fields.insert(
                    "warning_zh_tw".into(),
                    JsonValue::String(format!(
                        "任務 {id} 等待新的審查者：其審查者 {reviewer} 已退役"
                    )),
                );
            }
        }
        let next_lines = task_settlement::show_next_lines(
            state.store(),
            store,
            &project,
            &row,
            actor,
            &context.data_dir,
            &context.data_source,
        );
        let scope_note = wefton_messages::task_lifecycle::read_note(&row);
        // A spent round budget: the same way on the owner notice and the
        // assign refusal name, next to the next commands below.
        let round_step = match wefton_review::review::loop_sync::spent_round_budget(store, id)? {
            Some((used, limit)) => {
                let leader = crate::next_commands::leader_actor(store, &project, actor);
                Some(wefton_review::review::loop_sync::leader_round_step(
                    store,
                    id,
                    &project,
                    &leader,
                    field(&row, "reviewerAgentId"),
                    used,
                    limit,
                )?)
            }
            None => None,
        };
        // The unheard words ride the shown row itself, in full: every
        // seat's list comes from the one per-seat function, each labeled
        // for a human or leader caller; a bound seat reads only its own.
        // Nothing is added when there is nothing unheard, so every other
        // show is byte for byte what it was.
        let unheard = match scoped_agent {
            Some(seat) => {
                wefton_messages::task_message::unheard_words_for(store, &project, id, seat)?
            }
            None => wefton_messages::task_message::unheard_words_all(store, &project, id)?,
        };
        if !unheard.is_empty() {
            row.fields.insert(
                "unheardLeaderWords".into(),
                JsonValue::Array(unheard.into_iter().map(JsonValue::String).collect()),
            );
        }
        let mut query = crate::usage_command::task_result_query(project.clone());
        query.task_id = Some(id.to_owned());
        match crate::usage_command::task_costs(state.as_ref(), &query) {
            Ok(Some(costs)) => {
                let score = costs.first();
                row.fields.insert(
                    "result_cost".into(),
                    JsonValue::String(
                        score.map_or_else(|| "not known".into(), |score| score.score_text()),
                    ),
                );
                row.fields.insert(
                    "turns".into(),
                    JsonValue::Number(JsonNumber::Unsigned(score.map_or(0, |score| score.turns))),
                );
            }
            Err(error) => {
                row.fields
                    .insert("result_cost".into(), JsonValue::String("not known".into()));
                row.fields.insert("turns".into(), JsonValue::Null);
                row.fields.insert(
                    "result_cost_reason".into(),
                    JsonValue::String(crate::usage_command::task_cost_reason(&error).into()),
                );
            }
            Ok(None) => {}
        }
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.clone(),
            project.clone(),
            Arc::new(wefton_process::clock::NativeClock),
            Arc::new(wefton_process::worktree_git::GitRunAdapter),
        );
        wefton_review::review_copy::project_task_view(&copies, &mut row);
        drop(reads);
        if crate::next_commands::person_reads(
            crate::next_commands::json_flag(context, args),
            scoped_agent.is_some(),
        ) {
            task_settlement::write_task_text(&row, &whole_replies, out)?;
            crate::guide_hint::printed();
            writeln!(out, "Next / 下一步:").map_err(crate::n01_session_command::io_failure)?;
            for line in &next_lines {
                let mut screen = wefton_contracts::outside_text::Screen::default();
                screen.ours(line);
                writeln!(out, "{}", screen.render())
                    .map_err(crate::n01_session_command::io_failure)?;
            }
        } else {
            if scoped_agent.is_none() && !next_lines.is_empty() {
                row.fields.insert(
                    "nextLines".into(),
                    JsonValue::Array(next_lines.into_iter().map(JsonValue::String).collect()),
                );
            }
            task_settlement::write_task_view(row, true, out)?;
        }
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        if let Some(note) = scope_note
            && crate::next_commands::person_reads(
                crate::next_commands::json_flag(context, args),
                scoped_agent.is_some(),
            )
        {
            use wefton_contracts::outside_text::{Outside, Screen};
            let note = Screen::words(Outside::read(note), None, usize::MAX);
            wefton_foundation::eprintln_clean!("{note}");
        }
        if let Some(step) = round_step
            && crate::next_commands::person_reads(
                crate::next_commands::json_flag(context, args),
                scoped_agent.is_some(),
            )
        {
            wefton_foundation::eprintln_clean!("{step}");
        }
        return Ok(ExitCode::Success);
    }
    pin.create_below(&root.join("projects").join(&project).join("locks"))
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.message.clone(),
            details: Default::default(),
        })?;
    pin.create_below(&root.join("locks"))
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.message.clone(),
            details: Default::default(),
        })?;
    state.project_store(&project)?;
    let root_state: Arc<dyn StatePorts> = state;
    let state = crate::close_sequence::project_state(root_state.clone(), project.clone());
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    ));
    // One word for one thing: the guide's seat name counts as the actor.
    let owned_actor = crate::n01_commands::review_support::canonical_actor(
        agents.as_ref(),
        actor,
        Some(&project),
    );
    let actor = owned_actor.as_str();
    if waive_checks {
        #[cfg(target_os = "linux")]
        {
            // Borrowed: this branch keeps `reason` an owned String (used below
            // in CloseRequest), so only a borrow moves into the waive call.
            let reason = reason
                .as_deref()
                .ok_or_else(|| error("task waive-checks requires --reason / task waive-checks 需要以 --reason 說明豁免原因"))?;
            let row =
                crate::n01_commands::waive_report_checks(root_state, &project, id, actor, reason)?;
            write_task(row, true, out)?;
            return Ok(ExitCode::Success);
        }
        #[cfg(not(target_os = "linux"))]
        return Err(error(
            "task waive-checks requires the Linux check runner / task waive-checks 需要 Linux 檢查執行程式",
        ));
    }
    let graph = wefton_feature_ports::compose::service_graph_with_profile(
        1,
        wefton_feature_ports::compose::ServiceGraphProfile::N01,
    )?;
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let git: Arc<dyn wefton_execution_ports::process::GitRunPort> =
        Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let check_env = match check_env_factory {
        Some(factory) => factory(root, root_state.clone()),
        None => crate::app_entry::n01_check_profile::host_check_environment_for_cli(
            root,
            root_state.clone(),
        ),
    };
    let copies = wefton_review::review_copy::review_copies(
        root_state.clone(),
        project.clone(),
        clock.clone(),
    )
    .with_git(git.clone());
    let review = Arc::new(
        wefton_review::review_assign::review_coordinator(
            root_state.clone(),
            agents.clone(),
            handles.clone(),
            Arc::new(copies),
            handles.clone(),
            handles.clone(),
            clock.clone(),
            git,
            crate::app_entry::n01_login::SignInState::native(root_state.clone(), root),
        )
        .with_check_env(check_env),
    );
    let _ = wefton_feature_ports::compose::bind_service(
        &handles,
        wefton_feature_ports::compose::BoundService::Review(review.clone()),
    );
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        review.clone(),
        clock.clone(),
    )
    .with_report_root(root_state.clone())
    .with_stall_results();
    #[cfg(not(windows))]
    let tasks = tasks.with_git(Arc::new(wefton_process::worktree_git::GitRunAdapter));
    if set_due {
        let when = options
            .due
            .ok_or_else(|| error("task set-due requires a due time / task set-due 需要到期時間"))?;
        let mut row = wefton_messages::task_lifecycle::set_due(&tasks, &project, actor, id, when)?;
        task_create::show_deadline(&mut row);
        write_task(row, true, out)?;
        return Ok(ExitCode::Success);
    }
    if subcommand == Some("precheck") {
        use wefton_feature_ports::review::{ReviewService, WorkerPrecheckInput};
        let input = WorkerPrecheckInput {
            project_id: project.clone(),
            task_id: id.to_owned(),
            actor: actor.to_owned(),
            expected_version: cli_version,
            tip: cli_tip,
            idempotency_key: cli_key,
            payload_digest,
        };
        match review.run_worker_precheck(&input) {
            Ok(result) => {
                writeln!(
                    out,
                    "{}",
                    wefton_storage::st_audit_log::canonical_json(&result)
                )
                .map_err(|e| WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                })?;
                out.flush().map_err(|e| WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                })?;
                return Ok(ExitCode::Success);
            }
            Err(err) => {
                if let Some(result) = err.details.get("precheckResult") {
                    writeln!(
                        out,
                        "{}",
                        wefton_storage::st_audit_log::canonical_json(result)
                    )
                    .map_err(|e| WeftonError {
                        code: ErrorCode::IoError,
                        message: e.to_string(),
                        details: Default::default(),
                    })?;
                    out.flush().map_err(|e| WeftonError {
                        code: ErrorCode::IoError,
                        message: e.to_string(),
                        details: Default::default(),
                    })?;
                    return Ok(ExitCode::RuntimeFailure);
                }
                return Err(err);
            }
        }
    }
    if create {
        let snapshot = new_task_mod.unwrap_or(JsonValue::Null);
        // The entries check needs the project row (repo + mainRef).
        let project_row = root_state.store().get("projects", &project)?;
        let (code, id) = task_create::run(
            options,
            root_state.clone(),
            &tasks,
            &project,
            actor,
            snapshot,
            project_row.as_ref(),
            &context.data_dir,
            out,
        )?;
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        crate::next_commands::emit_for(
            context,
            args,
            scoped_agent.is_some(),
            &[wefton_foundation::next_command::next_line(
                &crate::next_commands::show_words(
                    &id,
                    &project,
                    actor,
                    &context.data_dir,
                    &context.data_source,
                ),
            )],
        );
        // A new task is work for the runner, but this dispatch writes
        // through its own handles, so the commit hook cannot see it:
        // ensure the runner here, after the create succeeded. The task
        // is created and flushed above, so an ensure that cannot even
        // open its services warns instead of failing the creation.
        #[cfg(target_os = "linux")]
        {
            #[cfg(feature = "test-runtime")]
            let forced = crate::test_seams::task_create_ensure_fault();
            #[cfg(not(feature = "test-runtime"))]
            let forced: Option<WeftonError> = None;
            let ensured = match forced {
                Some(error) => Err(error),
                None => crate::n01_session_command::with_services_no_bootstrap(
                    context,
                    Some(&project),
                    |set, handles| {
                        crate::runner_ensure::ensure_runner_after_queue(
                            set, handles, context, &project, actor,
                        );
                        Ok::<(), WeftonError>(())
                    },
                ),
            };
            if let Err(error) = ensured {
                wefton_foundation::eprintln_clean!(
                    "task {id} created, but the runner could not be ensured: {} / 任務 {id} 已建立，但無法確保執行器啟動：{}",
                    error.message,
                    error.message
                );
            }
        }
        return Ok(code);
    }
    if subcommand == Some("report") {
        if scoped_agent.is_some() {
            // ONE road for a worker's report: the command files nothing
            // and changes nothing; the turn's settle files the TASK_REPORT
            // line. The scope checks above already pinned the own task and
            // project, so only the text's form is left to check.
            let json = args.iter().any(|arg| arg == "--json");
            return worker_report_preview(id, summary, artifacts, checks, json, out);
        }
        let reported = match wefton_messages::task_lifecycle::report_task_at_epoch_from(
            &tasks,
            id,
            &wefton_messages::task_lifecycle::TaskReportRequest {
                actor: actor.into(),
                summary,
                artifacts,
                checks,
                written_label: None,
            },
            epoch.unwrap_or(0),
            worker
                .and_then(|(_, run)| run)
                .map(wefton_feature_ports::launch_judge::ReportRun::LiveRun),
        ) {
            Ok(reported) => reported,
            Err(error) => {
                // A refused join is a worker-actionable failure, not a
                // crash: the answer names the reason and the redo command,
                // and the worker continues from it.
                if let Some(JsonValue::String(reason)) = error.details.get("reason")
                    && matches!(
                        reason.as_str(),
                        "join_foreign_merge" | "join_wrong_parent" | "join_octopus"
                    )
                {
                    writeln!(out, "error: {} (reason={reason})", error.message).map_err(|e| {
                        WeftonError {
                            code: ErrorCode::IoError,
                            message: e.to_string(),
                            details: Default::default(),
                        }
                    })?;
                    out.flush().map_err(|e| WeftonError {
                        code: ErrorCode::IoError,
                        message: e.to_string(),
                        details: Default::default(),
                    })?;
                    return Ok(ExitCode::RuntimeFailure);
                }
                let mut error = error;
                if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "task_owner_fenced")
                {
                    error.message = "Check the task assignee and pass ownerEpoch from the assignment with --owner-epoch. This report was not recorded. / 請確認任務負責席位，並以 --owner-epoch 提供該次指派的 ownerEpoch。此報告未被記錄。".into();
                }
                return Err(error);
            }
        };
        let load = || {
            let row = state
                .store()
                .get("tasks", &reported.id)?
                .ok_or_else(|| error("reported task disappeared"))?;
            if scoped_agent.is_some_and(|agent| !worker_task_owned(&row, &project, agent)) {
                return Err(worker_refusal());
            }
            Ok(row)
        };
        // From inside a turn, answer at once: the runner runs the checks.
        #[cfg(target_os = "linux")]
        let check_result = if scoped_agent.is_some() {
            Ok(())
        } else {
            crate::n01_commands::process_report_checks(
                context,
                &project,
                &reported.id,
                reported.report_revision,
            )
        };
        let review_wait = || -> Result<(), WeftonError> {
            if !actor.starts_with("agent:") {
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            if check_result.is_err() {
                return Ok(());
            }
            let row = load()?;
            let plan_full = matches!(row.fields.get("reviewPlan"), Some(JsonValue::Object(plan)) if matches!(plan.get("review"), Some(JsonValue::String(mode)) if mode == "full"));
            if !plan_full || field(&row, "state") != Some("REPORTED") {
                return Ok(());
            }
            let policy = root_state.store().get("projects", &project)?;
            if !policy.as_ref().is_some_and(|row| {
                wefton_feature_ports::launch_judge::diversity(row.fields.get("policy"))
                    == Some("require")
            }) {
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            crate::n01_session_command::with_services_no_bootstrap(
                context,
                Some(&project),
                |_, handles| {
                    keep_strict_review_wait(handles, state.store(), &project, &reported.id)
                },
            )?;
            #[cfg(windows)]
            crate::win_check::win_with_services_inner(
                context,
                Some(&project),
                false,
                || Ok(crate::app_entry::n01_compose::windows_factories()),
                |_, handles| {
                    keep_strict_review_wait(handles, state.store(), &project, &reported.id)
                },
            )?;
            Ok(())
        };
        let wait = review_wait();
        let mut row = load()?;
        let summary = crate::check_summary::task_view(state.store(), &row);
        row.fields
            .insert("checkSummary".into(), JsonValue::String(summary));
        write_saved_report(row, wait, out)?;
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        {
            // The brief-scope line: the lifecycle service wrote it with the
            // report; the CLI only prints it. When there is nothing to
            // compare, the service cleared it, so say nothing.
            if let Ok(row) = load()
                && let Some(note) = wefton_messages::task_lifecycle::read_note(&row)
                && crate::next_commands::person_reads(
                    crate::next_commands::json_flag(context, args),
                    scoped_agent.is_some(),
                )
            {
                wefton_foundation::eprintln_clean!("{note}");
            }
        }
        if crate::next_commands::person_reads(
            crate::next_commands::json_flag(context, args),
            scoped_agent.is_some(),
        ) {
            let leader = root_state
                .project_store(&project)
                .ok()
                .map(|store| crate::next_commands::leader_actor(store, &project, actor))
                .unwrap_or_else(|| actor.to_string());
            let advice =
                crate::leader_queue::Advice::new(&project, &context.data_dir, Some(&leader));
            let line = advice
                .before_assignment(&reported.id, &context.data_source)
                .map_or_else(
                    || {
                        let words = crate::next_commands::assign_words(
                            &reported.id,
                            &project,
                            &leader,
                            &context.data_dir,
                            &context.data_source,
                        );
                        wefton_foundation::next_command::next_line(&words)
                    },
                    |cmd| format!("next: {cmd}"),
                );
            crate::next_commands::emit_for(context, args, scoped_agent.is_some(), &[line]);
        }
        #[cfg(target_os = "linux")]
        check_result.map_err(|mut error| {
            error.message = format!("report checks failed: {}", error.message);
            error
        })?;
        crate::code_index_triggers::on_task_reported(
            &context.data_dir,
            &project,
            root_state.as_ref(),
            &load()?,
        );
        return Ok(ExitCode::Success);
    }
    if subcommand == Some("return") {
        if scoped_agent.is_some() {
            return Err(worker_refusal());
        }
        let reason = reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
            .ok_or_else(|| error("task return requires --reason / task return 需要 --reason"))?;
        // The leader's return opens one more round past a spent round
        // budget, before the return itself commits: a refused extension
        // changes nothing, and a refused return after an opened round
        // leaves the opened round (audited) for the retry.
        let task = state.store().get("tasks", id)?;
        let reported = task
            .as_ref()
            .is_some_and(|row| field(row, "state") == Some("REPORTED"));
        let pending_repair = task.as_ref().is_some_and(|row| {
            wefton_feature_ports::review_freshness::repair_confirmation_pending(&row.fields)
        });
        let repair = pending_repair || return_to.is_some() || return_base.is_some();
        let leader_opens =
            !repair && crate::next_commands::leader_round_actor(agents.as_ref(), &project, actor)?;
        let opened = if reported && leader_opens {
            wefton_review::review::loop_sync::open_leader_round(state.store(), &project, id, actor)?
        } else {
            None
        };
        if opened.is_none() && reported && leader_opens {
            // Past the leader's extra rounds the return is refused: what
            // is left is dropping the task or making a new task from it.
            if let Some((used, limit)) =
                wefton_review::review::loop_sync::spent_round_budget(state.store(), id)?
                && wefton_review::review::loop_sync::leader_round_extras_exhausted(
                    state.store(),
                    id,
                    limit,
                )?
            {
                let step = wefton_review::review::loop_sync::leader_round_step(
                    state.store(),
                    id,
                    &project,
                    actor,
                    None,
                    used,
                    limit,
                )?;
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: format!("task return refused: {step}"),
                    details: [(
                        "reason".into(),
                        JsonValue::String("task_return_rounds_exhausted".into()),
                    )]
                    .into_iter()
                    .collect(),
                });
            }
        }
        let returned = if repair {
            use wefton_messages::task_lifecycle::{RepairReturn, leader_return_repair};
            leader_return_repair(
                &tasks,
                id,
                actor,
                reason,
                &RepairReturn {
                    seat: return_to,
                    before_repair: return_base == Some("before-repair"),
                    prepare: &|seat, tip| {
                        #[cfg(any(target_os = "linux", windows))]
                        {
                            crate::app_entry::seat_refresh::stand_for_repair_return(
                                state.store(),
                                &root_state,
                                &clock,
                                &project,
                                seat,
                                id,
                                tip,
                            )
                        }
                        #[cfg(not(any(target_os = "linux", windows)))]
                        Err(error(&format!(
                            "Cannot prepare seat {seat} at {tip} on this platform"
                        )))
                    },
                },
            )
        } else {
            wefton_messages::task_lifecycle::leader_return_task(&tasks, id, actor, reason)
        }
        .map_err(|error| {
            // A refused return still names the way forward: watch the
            // task first, then return it.
            let unreported = matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "task_return_not_reported"
            );
            if matches!(error.details.get("reason"), Some(JsonValue::String(code)) if code == "repair_return_unavailable")
                && !pending_repair
            {
                let mut words = vec!["task".into(), "return".into(), id.into(), "--project".into(), project.clone(), "--actor".into(), actor.into(), "--reason".into(), reason.into()];
                words.extend(wefton_foundation::next_command::data_dir_args(&context.data_dir, &context.data_source));
                let mut error = error;
                error.message = "Return to the original worker / 退回原負責人".into();
                crate::next_commands::refusal_next(error, &words)
            } else if unreported {
                crate::next_commands::refusal_next(
                    error,
                    &crate::next_commands::show_words(
                        id,
                        &project,
                        actor,
                        &context.data_dir,
                        &context.data_source,
                    ),
                )
            } else {
                error
            }
        })?;
        let row = state
            .store()
            .get("tasks", &returned.id)?
            .ok_or_else(|| error("returned task disappeared"))?;
        // One step in the lifecycle service: the state change and the
        // message to the worker committed together, or neither did. The
        // worker gets the remark like a finding, under its own round key.
        let worker = field(&row, "assignee").unwrap_or("").to_owned();
        if worker.is_empty() {
            return Err(error("returned task has no worker"));
        }
        let round = match row.fields.get("leaderReturnRound") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
            _ => 0,
        };
        if let Some(opened) = &opened {
            wefton_foundation::eprintln_clean!(
                "opened round {} of {} by the leader / 已由領導者加開一輪（{} 輪中的第 {} 輪）",
                opened.round,
                opened.base_limit,
                opened.base_limit,
                opened.round,
            );
        }
        let batch_return = row.fields.contains_key("returnBatch");
        write_task(row, true, out)?;
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        wefton_foundation::eprintln_clean!(
            "returned to {worker} (leader return round {round}) / 已退回給 {worker}（領導者退回第 {round} 輪）"
        );
        if batch_return {
            use crate::n01_commands::review_commands::review_refs::integrate::leader;
            if let Some(main) = crate::next_commands::main_oid(root_state.store(), &project) {
                let command =
                    leader::remaining(context, &project, actor, &main).unwrap_or_else(|_| {
                        crate::next_commands::command_at_data_dir(
                            leader::plan(&project, Some(actor), &main),
                            &context.data_dir,
                            &context.data_source,
                        )
                    });
                crate::next_commands::emit_for(context, args, false, &[format!("next: {command}")]);
                return Ok(ExitCode::Success);
            }
        }
        crate::next_commands::emit_for(
            context,
            args,
            scoped_agent.is_some(),
            &[wefton_foundation::next_command::next_line(
                &crate::next_commands::show_words(
                    id,
                    &project,
                    actor,
                    &context.data_dir,
                    &context.data_source,
                ),
            )],
        );
        return Ok(ExitCode::Success);
    }
    if subcommand == Some("close") && drop_task {
        if scoped_agent.is_some() {
            return Err(worker_refusal());
        }
        let reason = reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
            .ok_or_else(|| {
                error("task close --drop requires --reason / task close --drop 需要 --reason")
            })?;
        wefton_messages::task_lifecycle::authorize_close(&tasks, id, actor)?;
        let _review = state.store().acquire_file_lock(
            &crate::close_sequence::review_lock_path(&project),
            &wefton_state_ports::store::default_lock_options(),
        )?;
        let outcome = wefton_messages::task_lifecycle::drop_task(&tasks, id, actor, reason, || {
            wefton_review::review::run_ledger::prepare_completion(
                state.project_store(&project)?,
                &project,
                id,
                std::time::SystemTime::now(),
            )
            .map(|prepared| prepared.changes)
            .map_err(|error| error_bilingual_close(error, id, &project))
        })
        .map_err(|error| {
            // Promoted work is refused, never cancelled: the error
            // names the batch, and the one command that helps closes
            // the task as done. A member of a batch in state
            // `publishing` is refused while its work is being taken
            // in: the next command finishes a stale promotion.
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.as_str(),
                _ => "",
            };
            match reason {
                "task_drop_refused_promoted" => crate::next_commands::refusal_next(
                    error,
                    &crate::next_commands::close_words(
                        id,
                        &project,
                        actor,
                        &context.data_dir,
                        &context.data_source,
                    ),
                ),
                "task_drop_refused_publishing" => {
                    let mut error = error;
                    error.details.insert(
                        "next".into(),
                        JsonValue::String(crate::next_commands::integrate_status_command(
                            &project,
                            actor,
                            &context.data_dir,
                            &context.data_source,
                        )),
                    );
                    error
                }
                _ => error,
            }
        })?;
        if matches!(
            outcome.record.state,
            wefton_contracts::proto_vocab::TaskState::Done
        ) {
            writeln!(
                out,
                "{id} DONE merged=true, already landed on main / 已合併至主分支，任務已完成"
            )
            .map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            return Ok(ExitCode::Success);
        }
        // Even when the worker has exited, the draft stays in its seat.
        // Resolve the recorded seat on each drop, including a replay.
        let worker_copy = |stopped: &[crate::task_drop_stop::StoppedTurn]| {
            let seat = outcome.record.assignee.as_deref()?;
            let path = crate::next_commands::seat_worktree(state.store(), seat)?;
            if stopped
                .iter()
                .any(|turn| turn.worktree.as_ref() == Some(&path))
            {
                return None;
            }
            Some(format!(
                "worker edits stay in {path} / 工作者的修改保留在 {path}"
            ))
        };
        if outcome.already_closed {
            let state_text = state
                .store()
                .get("tasks", id)?
                .and_then(|row| field(&row, "state").map(str::to_string))
                .unwrap_or_else(|| "CLOSED".to_string());
            writeln!(out, "{} {state_text} already closed", outcome.record.id).map_err(|e| {
                WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                }
            })?;
            writeln!(
                out,
                "already closed; nothing changed / 已關閉；未變更任何狀態"
            )
            .map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            // A drop that died between its commit and its stops leaves a
            // live turn behind; the second run finishes it. Silent when
            // nothing runs, so the repeated answer keeps its shape.
            let stopped = crate::task_drop_stop::withdraw_and_end_turns(
                &root_state,
                &project,
                id,
                "task_dropped",
            )
            .map_err(|error| WeftonError {
                code: error.code,
                message: format!(
                    "task {id} is already closed, but its running turns could not be checked: {} / 任務 {id} 已關閉，但無法檢查其執行中的回合：{}",
                    error.message, error.message
                ),
                details: error.details,
            })?;
            if state_text == "CANCELLED"
                && let Some(line) = worker_copy(&stopped)
            {
                writeln!(out, "{line}").map_err(|e| WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                })?;
            }
            for turn in &stopped {
                writeln!(out, "{}", crate::task_drop_stop::format_stopped_turn(turn)).map_err(
                    |e| WeftonError {
                        code: ErrorCode::IoError,
                        message: e.to_string(),
                        details: Default::default(),
                    },
                )?;
            }
            // The drop removes no copy; it only names those that hold
            // changes. Silent when none does.
            let named = crate::task_drop_stop::changed_drop_copies(&root_state, &project, id)
                .map_err(|error| WeftonError {
                    code: error.code,
                    message: format!(
                        "task {id} is already closed, but its review copies could not be read: {} / 任務 {id} 已關閉，但無法讀取其審查複本：{}",
                        error.message, error.message
                    ),
                    details: error.details,
                })?;
            for copy in &named {
                let path = copy.dir.to_string_lossy();
                match &copy.part {
                    Some(part) => writeln!(
                        out,
                        "kept review part {part} copy with half work in {path} / 審查分區 {part} 的複本有未完成的工作，保留在 {path}"
                    ),
                    None => writeln!(
                        out,
                        "kept review copy with half work in {path} / 審查複本有未完成的工作，保留在 {path}"
                    ),
                }
                .map_err(|e| WeftonError {
                    code: ErrorCode::IoError,
                    message: e.to_string(),
                    details: Default::default(),
                })?;
            }
            out.flush().map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            crate::next_commands::emit_for(
                context,
                args,
                scoped_agent.is_some(),
                &[wefton_foundation::next_command::next_none(
                    "task is already closed",
                    "任務已關閉",
                )],
            );
            return Ok(ExitCode::Success);
        }
        let dropped = &outcome.record;
        let commit = state
            .store()
            .get("tasks", id)?
            .and_then(|row| field(&row, "droppedCommit").map(str::to_string));
        // The drop committed; its running turns end now, the documented
        // way (their own processes only), worker and reviewer turns
        // alike. Queued or held turns never start: their messages went
        // with the drop, and only queued messages start turns.
        let stopped = crate::task_drop_stop::withdraw_and_end_turns(
            &root_state,
            &project,
            id,
            "task_dropped",
        )
        .map_err(|error| WeftonError {
            code: error.code,
            message: format!(
                "task {id} is dropped, but its running turns could not be checked: {} / 任務 {id} 已捨棄，但無法檢查其執行中的回合：{}",
                error.message, error.message
            ),
            details: error.details,
        })?;
        // The drop removes no review copy; it only names those (each
        // part of a divided review too) that hold changes.
        let named = crate::task_drop_stop::changed_drop_copies(&root_state, &project, id).map_err(
            |error| WeftonError {
                code: error.code,
                message: format!(
                    "task {id} is dropped, but its review copies could not be read: {} / 任務 {id} 已捨棄，但無法讀取其審查複本：{}",
                    error.message, error.message
                ),
                details: error.details,
            },
        )?;
        writeln!(
            out,
            "{} CANCELLED dropped commit={}",
            dropped.id,
            commit.as_deref().unwrap_or("none")
        )
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        let kept = match commit.as_deref() {
            Some(tip) => format!("its commit {tip} is kept / 提交 {tip} 已保留"),
            None => "no commit was made / 沒有提交".to_string(),
        };
        let mut line = match commit.as_deref() {
            Some(tip) => format!(
                "closed WITHOUT merging: {}, the work stays at {tip}",
                reason.trim()
            ),
            None => format!("dropped; nothing was merged, {kept}"),
        };
        if let Some(location) = worker_copy(&stopped) {
            line.push_str("; ");
            line.push_str(&location);
        }
        for turn in &stopped {
            line.push_str("; ");
            line.push_str(&crate::task_drop_stop::format_stopped_turn(turn));
        }
        for copy in &named {
            let path = copy.dir.to_string_lossy();
            match &copy.part {
                Some(part) => line.push_str(&format!(
                    "; kept review part {part} copy with half work in {path} / 審查分區 {part} 的複本有未完成的工作，保留在 {path}"
                )),
                None => line.push_str(&format!(
                    "; kept review copy with half work in {path} / 審查複本有未完成的工作，保留在 {path}"
                )),
            }
        }
        writeln!(out, "{line}").map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        crate::next_commands::emit_for(
            context,
            args,
            scoped_agent.is_some(),
            &[wefton_foundation::next_command::next_none(
                "task is dropped",
                "任務已捨棄",
            )],
        );
        return Ok(ExitCode::Success);
    }
    if subcommand == Some("waive-dependency") && scoped_agent.is_none() {
        let upstream = waived_dependency
            .as_deref()
            .ok_or_else(|| error("--depends-on is required"))?;
        if wefton_messages::task_lifecycle::waive_dependency(&tasks, id, upstream, actor)? {
            writeln!(
                out,
                "{id}: waived closed predecessor {upstream} / 已豁免關閉的前置任務"
            )
        } else {
            writeln!(
                out,
                "{id}: no remaining dependency on {upstream} / 已無此相依任務"
            )
        }
        .map_err(|e| error(&e.to_string()))?;
        return Ok(ExitCode::Success);
    }
    if subcommand == Some("hand-over") {
        if scoped_agent.is_some() {
            return Err(worker_refusal());
        }
        let seat_ref = cli_agent
            .as_deref()
            .filter(|seat| !seat.trim().is_empty())
            .ok_or_else(|| {
                error("task hand-over requires --agent / task hand-over 需要 --agent")
            })?;
        let seat = wefton_feature_ports::agents::AgentService::resolve_agent_id(
            agents.as_ref(),
            seat_ref,
            Some(&project),
        )?;
        // The hand-over takes the half work along: authorized first,
        // then the carried commit is built and the new seat's branch
        // set to it, and only then the assignee changes.
        let carry = crate::task_handover_carry::CarryPlan {
            store: state.store(),
            root_store: root_state.store(),
            project: &project,
            task_id: id,
            seat: &seat,
            without_work,
        };
        // The task lock is held until the result has been read and
        // printed: `row` is what THIS hand-over did, never a later
        // reading after a rival moved the task. A competing hand-over
        // gets the busy answer until this command ends, including the
        // next-command choice below.
        let (row, _handover_lock) =
            crate::task_handover_carry::handover_with_carry(&carry, &tasks, actor)?;
        crate::task_handover_carry::handover_report_stop();
        write_task(row, true, out)?;
        out.flush().map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        wefton_foundation::eprintln_clean!("handed over to {seat} / 已移交給 {seat}");
        // A hand-over moves the assignment; it queues no turn. When the
        // seat has no running turn, say plainly that `agent ask` starts
        // one, with the exact command; otherwise the move looks done
        // while nothing runs.
        let seat_has_turn = state
            .store()
            .get("agents", &seat)
            .ok()
            .flatten()
            .is_some_and(|row| {
                !matches!(row.fields.get("currentTurn"), None | Some(JsonValue::Null))
            });
        if !seat_has_turn {
            let ask = wefton_foundation::next_command::command(&crate::next_commands::ask_words(
                &seat,
                &project,
                actor,
                id,
                None,
                None,
                None,
                None,
                None,
                &context.data_dir,
                &context.data_source,
            ));
            wefton_foundation::eprintln_clean!(
                "no turn queued; run `{ask}` to start it / 未排入回合；請執行 `{ask}` 啟動"
            );
        }
        let show_words = crate::next_commands::show_words(
            id,
            &project,
            actor,
            &context.data_dir,
            &context.data_source,
        );
        if seat_has_turn {
            let show = wefton_foundation::next_command::next_line(&show_words);
            crate::next_commands::emit_for(context, args, scoped_agent.is_some(), &[show]);
        } else {
            let ask = wefton_foundation::next_command::next_line(&crate::next_commands::ask_words(
                &seat,
                &project,
                actor,
                id,
                None,
                None,
                None,
                None,
                None,
                &context.data_dir,
                &context.data_source,
            ));
            let show = wefton_foundation::next_command::also_line(&show_words);
            crate::next_commands::emit_for(context, args, scoped_agent.is_some(), &[ask, show]);
        }
        return Ok(ExitCode::Success);
    }
    // The worker's turn holds this seat's kernel lock through settlement.
    // Other seats, including the leader, may keep running.
    let answer_seat = if answered {
        wefton_messages::task_lifecycle::authorize_close(&tasks, id, actor)?;
        let row = state
            .store()
            .get("tasks", id)?
            .ok_or_else(|| error("task not found"))?;
        Some(
            field(&row, "assignee")
                .filter(|seat| !seat.is_empty())
                .ok_or_else(|| error("task has no assigned worker"))?
                .to_owned(),
        )
    } else {
        None
    };
    let _answer_lease = if let Some(seat) = answer_seat.as_deref() {
        let options = wefton_state_ports::store::LockOptions {
            timeout: std::time::Duration::from_secs(2),
            ..wefton_state_ports::store::default_lock_options()
        };
        Some(state.store().acquire_file_lock(
            &wefton_state_ports::store::seat_turn_lock_path(&project, seat),
            &options,
        )?)
    } else {
        None
    };
    // A retained sandbox can outlive its host turn when cleanup is pending;
    // its independent kernel lease remains held until the tree is closed.
    #[cfg(target_os = "linux")]
    let _answer_tree_lease = if let Some(seat) = answer_seat.as_deref() {
        use wefton_host_state::run_locks::{TakeError, seat_key, take_exclusive_waiting};
        Some(
            match take_exclusive_waiting(
                root,
                &seat_key(&project, seat),
                std::time::Duration::from_secs(2),
            ) {
                Ok(lease) => lease,
                Err(TakeError::Busy) => {
                    return Err(wefton_host_state::run_locks::data_busy_sentence(
                        "wefton task close --answered",
                    ));
                }
                Err(TakeError::Unsupported) => {
                    return Err(wefton_host_state::run_locks::lock_unsupported_sentence(
                        "wefton task close --answered",
                    ));
                }
                Err(TakeError::Io(_)) => {
                    return Err(error(
                        "Cannot confirm that the worker tree has stopped; task not closed / 無法確認工作者程序樹已停止；任務未關閉",
                    ));
                }
            },
        )
    } else {
        None
    };
    // Preserve an explicit waiver in the confirmation command.
    let retry_waiver = waive.clone();
    // Verify the whole ledger chain before committing anything: a failed
    // verification refuses the close (audited inside prepare) and commits
    // nothing; the completion anchor commits in the close's transaction,
    // prepared again while a rival chain move takes its number.
    let closed = crate::close_sequence::close_sequence_with_anchor(
        &tasks,
        &state,
        &root_state,
        &crate::close_sequence::CloseRequest {
            project: project.clone(),
            task_id: id.to_owned(),
            actor: actor.to_owned(),
            reason,
            force,
            answer_seat,
            waive_reason: waive,
        },
        &mut || {
            let store = state.project_store(&project)?;
            wefton_review::review::run_ledger::prepare_completion(
                store,
                &project,
                id,
                std::time::SystemTime::now(),
            )
            .map(|prepared| prepared.changes)
            .map_err(|error| error_bilingual_close(error, id, &project))
        },
    )
    .map_err(|error| {
        // A refused close still names the way forward: the error prints
        // first, then the one command that helps. Nothing prints before it.
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.as_str(),
            _ => "",
        };
        let leader = root_state
            .project_store(&project)
            .ok()
            .map(|store| crate::next_commands::leader_actor(store, &project, actor))
            .unwrap_or_else(|| actor.to_string());
        // Promoted work is refused, never cancelled: the one command
        // that helps closes the task as done. A member of a batch in
        // state `publishing` is refused while its work is being taken
        // in: the next command finishes a stale promotion.
        if reason == "task_close_refused_publishing" {
            let mut error = error;
            error.details.insert(
                "next".into(),
                JsonValue::String(crate::next_commands::integrate_status_command(
                    &project,
                    actor,
                    &context.data_dir,
                    &context.data_source,
                )),
            );
            return error;
        }
        let pending_review = reason == "task_close_review_pending"
            || error.details.get("pendingReview") == Some(&JsonValue::Bool(true));
        let words = if pending_review {
            let mut words = crate::next_commands::cancel_words(
                id,
                &project,
                &leader,
                &context.data_dir,
                &context.data_source,
            );
            if let Some(waiver) = retry_waiver
                .as_deref()
                .or_else(|| (reason == "task_close_review_required").then_some("abandoned"))
            {
                words.extend(["--waive-review".into(), waiver.into()]);
            }
            Some(words)
        } else {
            match reason {
                "task_close_review_required" => {
                    let advice = crate::leader_queue::Advice::new(
                        &project,
                        &context.data_dir,
                        Some(&leader),
                    );
                    if let Some(cmd) = advice.before_assignment(id, &context.data_source) {
                        let mut error = error;
                        error.details.insert("next".into(), JsonValue::String(cmd));
                        return error;
                    }
                    Some(crate::next_commands::assign_words(
                        id,
                        &project,
                        &leader,
                        &context.data_dir,
                        &context.data_source,
                    ))
                }
                "task_close_not_reported" => Some(crate::next_commands::show_words(
                    id,
                    &project,
                    actor,
                    &context.data_dir,
                    &context.data_source,
                )),
                "task_close_refused_promoted" => Some(crate::next_commands::close_words(
                    id,
                    &project,
                    actor,
                    &context.data_dir,
                    &context.data_source,
                )),
                _ => None,
            }
        };
        match words {
            Some(words) => crate::next_commands::refusal_next(error, &words),
            None => error,
        }
    })?;
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    crate::test_seams::pause_after_task_close();
    crate::code_index_triggers::on_branch_promoted(
        &context.data_dir,
        &project,
        root_state.as_ref(),
    );
    let awaiting_promotion = matches!(
        closed.state,
        wefton_contracts::proto_vocab::TaskState::Reported
    );
    let (merged, resolved_main, lookup_error, answer_only) = if awaiting_promotion
        || matches!(closed.state, wefton_contracts::proto_vocab::TaskState::Done)
    {
        match close_merged_to_main(&root_state, &project, &closed.id) {
            Ok(CloseMerge::Answer) => (Some(false), None, None, true),
            Ok(CloseMerge::Work(merged, main)) => (Some(merged), main, None, false),
            Err(error) => (None, None, Some(error), false),
        }
    } else {
        (Some(false), None, None, false)
    };
    let branch = resolved_main
        .as_ref()
        .map_or("main", |resolved| resolved.branch.as_str());
    let zh_branch = if branch == "main" {
        "main".to_owned()
    } else {
        branch.to_owned()
    };
    let mut note = if let Some(error) = &lookup_error {
        let held = wefton_foundation::redact::held_value_registry();
        let detail = wefton_contracts::outside_text::OutsideText::new(&error.message)
            .plain_for_person(
                &held,
                wefton_contracts::outside_text::PersonStyle::MultiLine,
                1024,
            );
        if awaiting_promotion {
            format!(
                "REPORTED, review waived. Merge status is unknown / 已豁免審查，合併狀態未知\n{detail}"
            )
        } else {
            format!("closed; merge status is unknown / 已關閉；合併狀態未知\n{detail}")
        }
    } else if awaiting_promotion {
        "REPORTED, review waived. Promote the report, then close it / 已豁免審查，請先推進再結案"
            .to_owned()
    } else if !matches!(closed.state, wefton_contracts::proto_vocab::TaskState::Done) {
        "closed as cancelled; nothing to merge / 已取消關閉；無需合併".to_owned()
    } else if answer_only {
        "answer saved; nothing to merge / 已儲存回答；無需合併".to_owned()
    } else if merged == Some(true) {
        format!("closed; work has reached {branch} / 已關閉；工作已合併至 {zh_branch}")
    } else {
        merge_pending_note(
            &root_state,
            &project,
            &closed.id,
            actor,
            resolved_main.as_ref(),
        )
    };
    // A waiver for the present report: the close answer says so, like
    // the later promotion does.
    if (awaiting_promotion
        || matches!(closed.state, wefton_contracts::proto_vocab::TaskState::Done))
        && let Ok(store) = root_state.project_store(&project)
        && let Ok(Some(row)) = store.get("tasks", &closed.id)
    {
        if field(&row, "tip").is_some() && !answer_only {
            note.push('\n');
            note.push_str(&crate::check_summary::task_view(store, &row));
        }
        if let Some((by, reason)) =
            wefton_feature_ports::messages::review_waiver_for_current(&row.fields)
        {
            note.push_str(&format!(
                "\n{} not reviewed: waived by {by}: {reason}",
                closed.id
            ));
        }
    }
    let merged_text = merged.map_or("unknown", |value| if value { "true" } else { "false" });
    writeln!(out, "{} {:?} merged={merged_text}", closed.id, closed.state).map_err(|e| {
        WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        }
    })?;
    writeln!(out, "{note}").map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    out.flush().map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    {
        use wefton_foundation::next_command::{next_line, next_none};
        let line = if awaiting_promotion && let Some(resolved) = &resolved_main {
            next_line(&crate::next_commands::promote_words(
                id,
                &project,
                actor,
                &resolved.oid,
                &context.data_dir,
                &context.data_source,
            ))
        } else if matches!(
            closed.state,
            wefton_contracts::proto_vocab::TaskState::Cancelled
        ) {
            next_none("task is cancelled", "任務已取消")
        } else if answer_only {
            next_none("answer saved", "已儲存回答")
        } else if merged == Some(true) {
            let zh = if branch == "main" {
                "工作已在主分支".to_owned()
            } else {
                format!("工作已在主分支 {branch}")
            };
            next_none(&format!("work is on {branch}"), &zh)
        } else {
            let leader = root_state
                .project_store(&project)
                .ok()
                .map(|store| crate::next_commands::leader_actor(store, &project, actor))
                .unwrap_or_else(|| actor.to_string());
            if lookup_error.is_some() {
                next_line(&crate::next_commands::show_words(
                    &closed.id,
                    &project,
                    &leader,
                    &context.data_dir,
                    &context.data_source,
                ))
            } else {
                match &resolved_main {
                    Some(resolved) => next_line(&crate::next_commands::promote_words(
                        &closed.id,
                        &project,
                        &leader,
                        &resolved.oid,
                        &context.data_dir,
                        &context.data_source,
                    )),
                    None => next_none("task is done", "任務已完成"),
                }
            }
        };
        crate::next_commands::emit_for(context, args, scoped_agent.is_some(), &[line]);
    }
    Ok(ExitCode::Success)
}

/// The close names the exact promote command with the task's real worker
/// branch and the current main: the leader runs it, nothing is left to
/// guess. When the branch cannot be derived (no assignee or repo on
/// record), the note says so and names the inspection command instead.
fn merge_pending_note(
    root: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    actor: &str,
    resolved_main: Option<&wefton_feature_ports::main_ref::ResolvedMain>,
) -> String {
    let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
        .arg(task_id)
        .flag("project", project);
    let branch = resolved_main.map_or("main", |resolved| resolved.branch.as_str());
    match promote_command_for(root, project, task_id, actor, resolved_main) {
        Some(command) => format!(
            "work has not reached {branch} yet; run: {command} / 工作尚未合併至 {branch}；請執行：{command}"
        ),
        None => format!(
            "work has not reached {branch} yet; the worker branch is unknown: inspect with `{show}` / 工作尚未合併至 {branch}；未知工作分支：請以 `{show}` 檢查"
        ),
    }
}

fn promote_command_for(
    root: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    actor: &str,
    resolved_main: Option<&wefton_feature_ports::main_ref::ResolvedMain>,
) -> Option<String> {
    let resolved = resolved_main?;
    let store = root.project_store(project).ok()?;
    let task = store.get("tasks", task_id).ok()??;
    let assignee = field(&task, "assignee")?;
    let agent = store.get("agents", assignee).ok()??;
    let name = field(&agent, "name")?;
    if name.is_empty() || name.contains('/') || matches!(name, "." | "..") {
        return None;
    }
    let branch = wefton_projects::worktree_alloc::seat_branch_ref(
        field(&agent, "branch"),
        Some(name),
        project,
    )
    .ok()?;
    let mut words = wefton_feature_ports::task_wait::promote_words(
        task_id,
        project,
        Some(actor),
        &resolved.oid,
    );
    words.extend(["--integration-ref".into(), branch]);
    Some(wefton_foundation::next_command::command(&words))
}

fn error_bilingual_close(error: WeftonError, task: &str, project: &str) -> WeftonError {
    let inspect =
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "ledger", "query"])
            .flag("task", task)
            .flag("project", project);
    // No internal row names in text (the row stays under
    // `unlinkedRow` for machines); the line names the inspection command.
    WeftonError {
        code: error.code,
        message: format!(
            "Run verification failed before close: a run record is not linked in the run's chain; nothing was closed. Inspect: {inspect}; the chain needs manual repair. / 執行記錄驗證失敗：某筆執行記錄未連結在此執行的鏈中，關閉前已拒絕，未提交任何變更。請檢查：{inspect}；鏈結需手動修復。"
        ),
        details: error.details,
    }
}

#[cfg(test)]
mod close_mapping_tests {
    use super::*;

    #[test]
    fn failed_reviewer_wait_still_returns_the_saved_report() {
        let row = wefton_state_ports::store::StoredRecord {
            id: "task_saved".into(),
            version: 7,
            fields: [("state".into(), JsonValue::String("REPORTED".into()))].into(),
        };
        let mut output = Vec::new();
        write_saved_report(
            row,
            Err(error("reviewer list exceeds its limit")),
            &mut output,
        )
        .unwrap();
        let receipt: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(receipt["id"], "task_saved");
        assert_eq!(receipt["state"], "REPORTED");
        assert_eq!(receipt["version"], 7);
    }

    #[test]
    fn close_mapping_quotes_recovery_command_values() {
        let error = WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: String::new(),
            details: Default::default(),
        };
        let mapped = error_bilingual_close(error, "a;b", "project name");
        assert!(
            mapped
                .message
                .contains("--task 'a;b' --project 'project name'"),
            "{}",
            mapped.message
        );
    }

    #[test]
    fn close_refusal_mappings_preserve_details_and_match() {
        for row in [None, Some("row-17")] {
            let mut error = WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "original".into(),
                details: Default::default(),
            };
            if let Some(row) = row {
                error
                    .details
                    .insert("unlinkedRow".into(), JsonValue::String(row.into()));
            }
            let mapped = error_bilingual_close(error, "task_1", "project_1");
            assert_eq!(
                mapped.message,
                "Run verification failed before close: a run record is not linked in the run's chain; nothing was closed. Inspect: wefton review ledger query --task task_1 --project project_1; the chain needs manual repair. / 執行記錄驗證失敗：某筆執行記錄未連結在此執行的鏈中，關閉前已拒絕，未提交任何變更。請檢查：wefton review ledger query --task task_1 --project project_1；鏈結需手動修復。"
            );
            assert!(!mapped.message.contains('\n'));
            assert_eq!(mapped.code, ErrorCode::IntegrityFailure);
            assert_eq!(
                mapped.details.get("unlinkedRow"),
                row.map(|r| JsonValue::String(r.into())).as_ref()
            );
        }
    }
}
fn field<'a>(row: &'a wefton_state_ports::store::StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

/// A task-specific attempt takes precedence over the assignment. A
/// worker's attempts can also lack task IDs, so retain that history
/// when no assignment snapshot is available.
fn assignee_evidence(
    store: &dyn wefton_state_ports::store::StorePort,
    agent: &str,
    task: &str,
) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
    let attempts = wefton_messages::reader::rows(store, "host-run-records", &|row| {
        field(row, "agentId") == Some(agent)
            && field(row, "runtime_admission").is_some_and(|s| !s.is_empty())
    })?;
    let task_id = JsonValue::String(task.to_owned());
    let linked = |row: &wefton_state_ports::store::StoredRecord| matches!(row.fields.get("taskIds"), Some(JsonValue::Array(ids)) if ids.contains(&task_id));
    let newest = attempts.into_iter().max_by(|left, right| {
        linked(left)
            .cmp(&linked(right))
            .then_with(|| field(left, "at").cmp(&field(right, "at")))
    });
    if newest.as_ref().is_some_and(linked) {
        return Ok(newest);
    }
    Ok(store.get("agent-admissions", agent)?.or(newest))
}

#[path = "task_settlement.rs"]
pub(crate) mod task_settlement;
use task_settlement::*;

// The one-argument close mapper (which printed the inner row name) is
// superseded by the three-argument mapper above: row names stay under
// `unlinkedRow` for machines, the text names the command.
#[cfg(test)]
#[path = "winlift_report.rs"]
mod winlift_report;

#[cfg(test)]
mod worker_gate_tests {
    use super::*;

    #[test]
    fn report_help_explains_ordered_work_in_both_languages() {
        let mut output = Vec::new();
        worker_report_help(&mut output).unwrap();
        let text = String::from_utf8(output).unwrap();
        for phrase in [
            "Ordered work is not too big",
            "commit each finished step",
            "do not repeat after an answer",
            "有先後順序的工作不算太大",
            "每完成一步就提交",
            "得到答案後不要再問",
        ] {
            assert!(text.contains(phrase), "missing {phrase}");
        }
    }

    fn context(actor: &str) -> GlobalContext {
        GlobalContext {
            // Never opened: the gate refuses before any store access, and the
            // accept-path tests below fail earlier on the missing payload.
            data_dir: std::path::PathBuf::from("/nonexistent-intwin-worker-gate"),
            data_source: "test".into(),
            actor: Some(actor.into()),
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn worker_gate_refuses_spoofed_actor_after_a_lone_json_flag() {
        // The reviewer's case: a lone `--json` must not shift the `--actor`
        // scan, on either system (both entries share this one gate).
        let argv = args(&[
            "task",
            "precheck",
            "task-1",
            "--json",
            "--actor",
            "agent:other",
        ]);
        assert!(!worker_request_allowed(&argv, &context("agent:me")));
    }

    #[test]
    fn worker_gate_accepts_precheck_without_a_positional() {
        let argv = args(&["task", "precheck", "--json", "--actor", "agent:me"]);
        assert!(worker_request_allowed(&argv, &context("agent:me")));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn worker_entry_refuses_the_spoofed_case_before_opening_the_store() {
        let argv = args(&[
            "task",
            "precheck",
            "task-1",
            "--json",
            "--actor",
            "agent:other",
        ]);
        let mut out = Vec::new();
        let error = dispatch_worker_with_stdin(
            &argv,
            &context("agent:me"),
            "me",
            None,
            &mut out,
            &crate::channel_permission::permit("worker", "task precheck", "me", &[]).unwrap(),
        )
        .expect_err("a spoofed --actor must be refused");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("worker_task_refused".into()))
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn worker_entry_passes_positional_less_precheck_into_dispatch() {
        // The gate passes, so dispatch runs and fails later on the empty
        // JSON payload instead of refusing at the gate.
        let argv = args(&["task", "precheck", "--json", "--actor", "agent:me"]);
        let mut out = Vec::new();
        let error = dispatch_worker_with_stdin(
            &argv,
            &context("agent:me"),
            "me",
            Some(b""),
            &mut out,
            &crate::channel_permission::permit("worker", "task precheck", "me", &[]).unwrap(),
        )
        .expect_err("an empty payload must fail inside dispatch");
        assert_eq!(
            error.message,
            "task precheck --json requires a JSON payload or task id"
        );
    }
}
