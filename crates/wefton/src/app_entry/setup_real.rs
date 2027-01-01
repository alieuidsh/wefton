use crate::app_entry::readiness;
use std::io::Write;
use std::path::{Path, PathBuf};

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::imp::{inputs_of, models_of, project, setup_exit, with_services, without_data_dir};
use crate::app_entry::setup_flow::{
    FlowOptions, PlannedStep, STEP_ORDER, SetupFault, SetupSteps, StepState, git_root,
    project_decision, run_flow, split_flow_flags,
};

/// Ctrl+C during setup prints this one line on stderr, then stops with
/// 130, so the run never dies silently. Fixed English on purpose: the
/// handler can only write bytes, and the line must read the same in
/// every locale.
const SETUP_STOP_LINE: &str = "stopped, run wefton setup again to go on\n";

#[allow(unsafe_code)]
extern "C" fn setup_stop_notice(_signal: libc::c_int) {
    // SAFETY: plain write, then _exit like the default death; locks are
    // kernel-held, so the next `wefton setup` run goes on.
    unsafe {
        libc::write(
            libc::STDERR_FILENO,
            SETUP_STOP_LINE.as_ptr() as *const libc::c_void,
            SETUP_STOP_LINE.len(),
        );
        libc::_exit(130);
    }
}

/// While this lives, Ctrl+C prints the stop line instead of killing the
/// run silently. The previous handler is restored on drop, so in-process
/// callers keep their own; a run that ignored SIGINT keeps ignoring it.
struct SetupStopNotice {
    previous: libc::sighandler_t,
}

impl SetupStopNotice {
    #[allow(unsafe_code)]
    fn arm() -> Self {
        // SAFETY: the handler only writes and exits, which is
        // async-signal-safe.
        let handler = setup_stop_notice as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let previous = unsafe { libc::signal(libc::SIGINT, handler) };
        if previous == libc::SIG_IGN || previous == libc::SIG_ERR {
            // Not ours to change, or nothing changed: put it back.
            unsafe {
                libc::signal(libc::SIGINT, previous);
            }
        }
        Self { previous }
    }
}

impl Drop for SetupStopNotice {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: puts back exactly what was there.
        unsafe {
            libc::signal(libc::SIGINT, self.previous);
        }
    }
}

/// A failed step on this data folder, a full or read-only disk said in plain words.
fn failed_on(mut error: WeftonError, data: &std::path::Path) -> StepState {
    #[cfg(target_os = "linux")]
    crate::storage_words::explain(&mut error, data);
    let _ = data;
    failed(error)
}

fn failed(error: WeftonError) -> StepState {
    let suffix = wefton_cli::cli_output::deadline_suffix(&error, wefton_cli::ui_text::lang());
    StepState::failed(format!("{}{suffix}", error.message))
}

struct RealSteps<'a> {
    context: GlobalContext,
    actor_context: GlobalContext,
    plan: Option<crate::app_entry::n01_setup::SetupPlan>,
    selected_ids: Vec<String>,
    setup_args: Vec<String>,
    out: &'a mut dyn Write,
    cwd: Option<PathBuf>,
    signin_status: i32,
    admitted_runtime: bool,
    activated_effects: bool,
    model_notes: Vec<String>,
}

/// The last JSON object the sign-in front printed, if any.
fn front_report(bytes: &[u8]) -> Option<serde_json::Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
}

fn selected_runtime(args: &[String]) -> Option<&str> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--runtime" {
            return rest.next().map(String::as_str);
        }
        if let Some(id) = arg.strip_prefix("--runtime=") {
            return Some(id);
        }
    }
    None
}

/// One-command setup: no `--machine` and no `--answers-file`, so the
/// flow injects `--defaults` and `--confirm` on the caller's behalf.
/// Shared with [`flow_and_signin_args`] and the preview gate.
fn one_command_setup(args: &[String]) -> bool {
    !args.iter().any(|arg| {
        arg == "--machine" || arg == "--answers-file" || arg.starts_with("--answers-file=")
    })
}

/// The flow's own options, and what the sign-in front gets.
///
/// The flow is non-interactive, but the sign-in front still needs the
/// answer: `--defaults` goes down so that it sets useDefaults. An answers
/// file already carries useDefaults, and the front refuses the
/// combination: with one given, it wins.
fn flow_and_signin_args(args: &[String]) -> (FlowOptions, Vec<String>) {
    let (options, mut signin_args) = split_flow_flags(args);
    let has_answers = signin_args
        .iter()
        .any(|arg| arg == "--answers-file" || arg.starts_with("--answers-file="));
    let one_command = one_command_setup(args);
    if (options.defaults || one_command)
        && !has_answers
        && !signin_args.iter().any(|arg| arg == "--defaults")
    {
        signin_args.push("--defaults".to_string());
    }
    if one_command
        && !signin_args
            .iter()
            .any(|arg| arg == "--confirm" || arg == "--confirmed")
    {
        signin_args.push("--confirm".to_string());
    }
    (options, signin_args)
}

/// The rerun when the front admitted the runtime but stopped only on a
/// missing `--defaults`: the same setup command with the flags added.
fn use_defaults_rerun(report: &serde_json::Value, setup_args: &[String]) -> Option<String> {
    let missing = report.get("missing")?.as_array()?;
    if missing.len() != 1 || missing[0].as_str() != Some("useDefaults") {
        return None;
    }
    // A refusal (the Grok probe) keeps the verification fault: only a
    // missing flag without any refusal is the defaults case.
    if report.get("reasonCode").is_some_and(|code| !code.is_null()) {
        return None;
    }
    // The fault claims the runtime was admitted: require the evidence.
    let admitted = report
        .get("runtimeAdmission")
        .and_then(|admission| admission.as_array())
        .is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.get("ready").and_then(|ready| ready.as_bool()) == Some(true))
        });
    if !admitted {
        return None;
    }
    let mut words = vec!["setup".to_string()];
    words.extend(setup_args.iter().cloned());
    if !words.iter().any(|word| word == "--defaults") {
        words.push("--defaults".to_string());
    }
    if !words.iter().any(|word| word == "--confirm") {
        words.push("--confirm".to_string());
    }
    Some(wefton_foundation::next_command::command(&words))
}

impl RealSteps<'_> {
    /// An interrupted setup can leave the sandbox files without the effect
    /// authorization, which only the top authority can activate.
    fn authorization_settled(&self) -> bool {
        let top = crate::red_list_command::authorize_leader(
            &self.context.data_dir,
            self.actor_context.actor.clone(),
            None,
            self.context.data_source == "worker-cli",
        )
        .is_ok();
        !top || with_services(&self.context, None, |set, _| {
            let (state, _) = inputs_of(set)?;
            Ok(state
                .state
                .store()
                .get("effect-authorization", "current")?
                .is_some_and(|row| row.fields.get("suspended") != Some(&JsonValue::Bool(true))))
        })
        .unwrap_or(false)
    }
}

impl SetupSteps for RealSteps<'_> {
    fn model_notes(&self) -> Vec<String> {
        self.model_notes.clone()
    }

    fn data_dir(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_data_dir");
        let dir = &self.context.data_dir;
        if dir.as_os_str().is_empty() {
            return StepState::failed("no data directory (--data-dir)");
        }
        if dir.is_dir() {
            return StepState::AlreadyDone;
        }
        // The directory holds logins and audit data; it is born private.
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            Ok(()) => StepState::Done(dir.display().to_string()),
            Err(error) => StepState::failed(error.to_string()),
        }
    }

    fn sandbox(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_sandbox");
        let data = &self.context.data_dir;
        if data.join("sandbox.json").is_file()
            && data.join("sandbox").join("approved-roots.json").is_file()
            && data.join("sandbox").join("git-metadata.json").is_file()
        {
            let stale_git = crate::context_command::boundary_for(data)
                .and_then(|root| {
                    root.read_bounded(
                        std::path::Path::new("sandbox/git-metadata.json"),
                        1024 * 1024,
                    )
                })
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|metadata| {
                    metadata.get("git").and_then(|git| git.as_bool()) == Some(false)
                });
            let in_repo = std::env::current_dir()
                .ok()
                .and_then(|cwd| git_root(&cwd))
                .is_some();
            if (!stale_git || !in_repo) && data.join("sandbox").join("authority.json").is_file() {
                // authority.json is written just before the activation: with it and
                // no activation record, an earlier setup stopped in between.
                if self.authorization_settled() {
                    return StepState::AlreadyDone;
                }
                // Only the step an interrupted setup did not reach.
                let actor = self.actor_context.actor.as_deref().unwrap_or_default();
                return match crate::app_entry::setup_sandbox_init::activate(&self.context, actor) {
                    Ok(()) => {
                        self.activated_effects = true;
                        StepState::Done("effect authorization activated".to_owned())
                    }
                    Err(error) => failed_on(error, data),
                };
            }
        }
        #[cfg(target_os = "linux")]
        if wefton_isolation_backends::sandbox_canary::find_bwrap(std::env::var_os("PATH")).is_none()
        {
            // Without bubblewrap setup names it as doctor does, instead
            // of failing the sandbox write opaquely below.
            return StepState::Failed(
                crate::app_entry::setup_flow::SetupFault::BwrapMissing,
                "PATH has no bwrap".to_owned(),
            );
        }
        let mut sink = Vec::new();
        let actor = self.actor_context.actor.as_deref();
        let already_active = self.authorization_settled();
        match crate::app_entry::setup_sandbox_init::initialize(&self.context, actor, &mut sink) {
            Ok(ExitCode::Success) => {
                self.activated_effects = !already_active && actor.is_some();
                let folder = std::env::current_dir()
                    .and_then(|path| path.canonicalize())
                    .map_or_else(|_| "unknown".to_owned(), |path| path.display().to_string());
                let command = wefton_foundation::next_command::command(&[
                    "project".into(),
                    "open".into(),
                    "--repo".into(),
                    "REPOSITORY_PATH".into(),
                    "--actor".into(),
                    "human:op".into(),
                    "--data-dir".into(),
                    data.to_string_lossy().into_owned(),
                ]);
                StepState::Done(format!(
                    "{}; approved folder: {}; to add another repository, for example: {command} / 已核准的資料夾：{}；要加入其他儲存庫，例如：{command}",
                    String::from_utf8_lossy(&sink).trim(),
                    folder,
                    folder
                ))
            }
            Ok(code) => {
                StepState::failed(format!("exit {}", wefton_cli::cli_output::exit_code(code)))
            }
            Err(error) => failed_on(error, data),
        }
    }

    fn signin(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_signin");
        let existed = self.context.data_dir.join("context.json").is_file();
        let Some(plan) = self.plan.take() else {
            return StepState::failed("setup plan already consumed");
        };
        let context = &self.actor_context;
        let mut captured = Vec::new();
        let status = with_services(context, None, |set, handles| {
            let (state, execution) = inputs_of(set)?;
            crate::app_entry::n01_setup_ports::run_setup(
                plan,
                context,
                state,
                execution,
                handles,
                &mut captured,
            )
        });
        self.admitted_runtime = front_report(&captured)
            .as_ref()
            .and_then(|report| report["runtimeAdmission"].as_array())
            .is_some_and(|rows| rows.iter().any(|row| row["ready"] == true));
        let _ = self.out.write_all(&captured);
        match status {
            Ok(0) if existed => StepState::AlreadyDone,
            Ok(0) => StepState::Done("sign-in file found".into()),
            Ok(status) => {
                self.signin_status = status;
                // LIVE-GROK 12-25 G-7: only a missing --defaults
                // names its rerun; every other failure names what the
                // front printed.
                if status == 3
                    && let Some(report) = front_report(&captured)
                    && let Some(rerun) = use_defaults_rerun(&report, &self.setup_args)
                {
                    let detail = format!("missing: useDefaults; rerun: {rerun}");
                    return StepState::Failed(SetupFault::UseDefaults { rerun }, detail);
                }
                signin_failure(status, &captured)
            }
            Err(error) => {
                self.signin_status = 1;
                failed(error)
            }
        }
    }

    fn probe(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_probe");
        if self.signin_status == 0 {
            StepState::Done("host probe ran in the sign-in front".into())
        } else {
            StepState::failed("sign-in front did not finish")
        }
    }

    fn has_admitted_runtime(&self) -> bool {
        self.admitted_runtime
    }

    fn models(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_models");
        let before = policy_revision(&self.context).ok().flatten();
        let targets = &self.selected_ids;
        let target_clis: Vec<String> = targets
            .iter()
            .map(|id| id.rsplit('.').next().unwrap_or(id).to_owned())
            .collect();
        let has_all_targets = |context: &GlobalContext| -> bool {
            if target_clis.is_empty() {
                return true;
            }
            with_services(context, None, |set, _| {
                let (state, _) = inputs_of(set)?;
                let Some(row) = state.state.store().get("model-policy", "policy")? else {
                    return Ok(false);
                };
                let Ok(policy) = wefton_model_rules::model_policy::decode_model_policy(
                    &wefton_foundation::core_error::JsonValue::Object(row.fields),
                ) else {
                    return Ok(false);
                };
                let current = crate::app_entry::live_efforts::retain_current_entries(
                    policy.catalog,
                    state.state.as_ref(),
                );
                Ok(target_clis
                    .iter()
                    .all(|cli| current.iter().any(|entry| entry.cli == *cli)))
            })
            .unwrap_or(false)
        };
        let had_all_targets = has_all_targets(&self.context);
        // Revocation needs no actor. Leave an already complete catalog
        // alone when there is no principal to refresh it.
        if self.actor_context.actor.is_none() && before.is_some() && had_all_targets {
            return StepState::AlreadyDone;
        }
        let mut probed_target = false;
        let mut other_lines: Vec<String> = Vec::new();
        let result = with_services(&self.context, None, |set, handles| {
            let (state, _) = inputs_of(set)?;
            let sync = (|| {
                let actor = self
                    .actor_context
                    .actor
                    .clone()
                    .ok_or_else(|| WeftonError {
                        code: ErrorCode::InvalidInput,
                        message: wefton_cli::ui_text::pick("actor required", "必須指定操作者")
                            .into(),
                        details: Default::default(),
                    })?;
                let request = wefton_feature_ports::models::SyncRequest {
                    project_id: String::new(),
                    actor,
                    apply: true,
                    dry_run: false,
                    now: std::time::SystemTime::now(),
                    mark_reminded: false,
                    verbose: false,
                    automatic_trigger: None,
                    // Setup judges the named programs by
                    // their own discovery rows; another program's exit,
                    // timeout or bad output is that program's failed
                    // row, never this run's error.
                    per_runtime_discovery: true,
                };
                let mut result = models_of(handles)?.sync(&request)?;
                // Pi gets models from the person's routes. First setup can finish
                // before a route exists, so it can offer the route command next.
                if result.error.as_deref().is_none_or(|message| {
                    !crate::app_entry::runtime_settle::is_global_fault(message, "")
                }) {
                    let before = result.runtimes.len();
                    result.runtimes.retain(|row| {
                        !(row.runtime == "pi.pi"
                            && row.status == "failed"
                            && matches!(
                                row.reason.as_deref(),
                                Some("parse_failed" | "pi_no_models")
                            ))
                    });
                    if result.runtimes.len() < before
                        && !result.runtimes.iter().any(|row| row.status == "failed")
                    {
                        result.error = None;
                    }
                }
                // One rule for every sibling (see runtime_settle):
                // a named setup fails only on its named programs, an
                // unnamed one when none is ready. The sync's joined error
                // string is never the verdict; the rows are.
                probed_target = result.runtimes.iter().any(|row| {
                    row.status == "probed"
                        && (targets.is_empty() || targets.iter().any(|t| t == &row.runtime))
                });
                other_lines =
                    crate::app_entry::runtime_settle::settle_models_sync(targets, &result)?;
                Ok(())
            })();
            let seed =
                wefton_models::policy_seed::seed_default_policy_if_absent(state.state.as_ref());
            sync.and(seed)
        });
        // The other programs' lines are progress lines of their own
        // (see SetupSteps::model_notes), on the unchanged second run
        // too: an AlreadyDone below must not throw them away.
        self.model_notes = other_lines.clone();
        match result {
            Ok(()) => match policy_revision(&self.context) {
                Ok(after)
                    if after.is_some() && after == before && had_all_targets && !probed_target =>
                {
                    StepState::AlreadyDone
                }
                Ok(after) => {
                    let mut detail = format!("revision {}", after.unwrap_or(0));
                    // What is wrong with the other programs, one line
                    // each, in both languages, with the helping command.
                    for line in other_lines.iter().take(8) {
                        detail.push_str("; ");
                        detail.push_str(line);
                    }
                    StepState::Done(detail)
                }
                Err(error) => failed(error),
            },
            Err(error) => failed(error),
        }
    }

    fn project(&mut self) -> StepState {
        let _phase = wefton_foundation::setup_timing::phase("flow_project");
        let root = self.cwd.as_deref().and_then(git_root);
        let existing = match &root {
            Some(root) => match project_for_repo(&self.context, root) {
                Ok(found) => found,
                Err(error) => return failed(error),
            },
            None => false,
        };
        let root = match project_decision(root.as_deref(), existing) {
            Ok(root) => root,
            Err(state) => return state,
        };
        match open_first_project(&self.actor_context, &root) {
            Ok(detail) => StepState::Done(detail),
            Err(error) => failed(error),
        }
    }
}

fn policy_revision(context: &GlobalContext) -> Result<Option<u64>, WeftonError> {
    with_services(context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok(state
            .state
            .store()
            .get("model-policy", "policy")?
            .map(|row| row.version))
    })
}

fn project_for_repo(context: &GlobalContext, repo: &Path) -> Result<bool, WeftonError> {
    let repo = repo.to_string_lossy().into_owned();
    with_services(context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        use wefton_state_ports::store::Bounded;
        let rows = state.state.store().list_bounded(
            "projects",
            &|row| {
                matches!(row.fields.get("repo"), Some(JsonValue::String(seen)) if *seen == repo)
                    && row.fields.get("openCopyPending") != Some(&JsonValue::Bool(true))
            },
            64,
            4096,
        )?;
        match rows {
            Bounded::Complete(rows) => Ok(!rows.is_empty()),
            Bounded::Exceeded { .. } => Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "project lookup limit reached; inspect projects with wefton status / 已達專案查找上限；請以 wefton status 查看專案".into(),
                details: Default::default(),
            }),
        }
    })
}

pub(crate) fn project_name_of(repo: &Path) -> String {
    let raw = repo
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let name: String = raw
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-').to_owned();
    if name.is_empty() {
        "project".into()
    } else {
        name
    }
}

fn open_first_project(context: &GlobalContext, repo: &Path) -> Result<String, WeftonError> {
    let name = project_name_of(repo);
    let argv: Vec<String> = [
        "project",
        "open",
        "--name",
        &name,
        "--repo",
        &repo.to_string_lossy(),
        "--owner-agent",
        "worker",
        "--json",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let mut sink = Vec::new();
    project(&argv, context, &mut sink)?;
    Ok(format!("opened {name}{}", trial_summary(&sink)))
}

/// The first-open trial in one line for the setup answer, so a run
/// without a person carries the same outcome as the open answer.
fn trial_summary(sink: &[u8]) -> String {
    let Ok(answer) = serde_json::from_slice::<serde_json::Value>(sink) else {
        return String::new();
    };
    let mut summary = String::new();
    if let Some(warnings) = answer["warnings"].as_array() {
        for warning in warnings.iter().filter_map(serde_json::Value::as_str) {
            summary.push_str(". ");
            summary.push_str(warning);
        }
    }
    let Some(rows) = answer["checksTrial"].as_array() else {
        return summary;
    };
    if rows.is_empty() {
        if let Some(hint) = answer["checksHint"].as_str() {
            summary.push_str(". ");
            summary.push_str(hint);
        }
        return summary;
    }
    let mut parts = Vec::new();
    for row in rows {
        let name = row
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or("?");
        let outcome = row
            .get("outcome")
            .and_then(|outcome| outcome.as_str())
            .unwrap_or("?");
        let outcome = if outcome == "not_tried" {
            "not tried yet, required on delivery"
        } else {
            outcome
        };
        parts.push(format!("{name} {outcome}"));
    }
    summary.push_str("; check trial: ");
    summary.push_str(&parts.join(", "));
    // Keep each command scoped and quoted exactly as project open printed it.
    for require in rows.iter().filter_map(|row| row.get("require")?.as_str()) {
        summary.push_str(&format!("; not required until: {require}"));
    }
    // Trial rows only cover runnable checks. Keep the first-open explanation
    // for the rest, including any missing tools and the scoped set command.
    if let Some(hint) = answer.get("checksHint").and_then(|h| h.as_str()) {
        summary.push_str(&format!(". {hint}"));
    }
    summary
}

#[test]
fn setup_keeps_open_warnings_and_each_trial_command() {
    let answer = serde_json::json!({
        "warnings": ["check earlier folders"],
        "checksTrial": [
            {"name":"test","outcome":"failed","require":"first full command"},
            {"name":"lint","outcome":"failed","require":"second full command"}
        ]
    });
    let summary = trial_summary(&serde_json::to_vec(&answer).unwrap());
    assert!(summary.contains("check earlier folders"));
    assert!(summary.contains("first full command") && summary.contains("second full command"));
    assert!(!summary.contains("<name>"));
}

fn is_operation_request(args: &[String]) -> bool {
    args.iter()
        .any(|word| word == "--operation" || word.starts_with("--operation="))
}

/// A refusal before the flow created anything: the paid answer, an
/// unreadable answers file, or a repeated `--answers-file`. Nothing on
/// disk was touched, so the message may say so.
fn refuse_before_flow(
    args: &[String],
    error: WeftonError,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let reason = error
        .details
        .get("reason")
        .and_then(|value| match value {
            JsonValue::String(reason) => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "usage_error".to_owned());
    if args.iter().any(|arg| arg == "--json" || arg == "--machine") {
        let body = crate::refusal_shape::refusal(2, &reason, &error.message, serde_json::json!({}));
        writeln!(out, "{body}").map_err(|error| WeftonError {
            code: ErrorCode::IoError,
            message: error.to_string(),
            details: Default::default(),
        })?;
    } else {
        wefton_foundation::eprintln_clean!("{}", error.message);
    }
    Ok(ExitCode::UsageError)
}

/// The setup operations that change files or restart work: only a
/// person runs them. Reads (actions, describe, progress, status)
/// stay open to every caller.
fn operation_is_person_only(args: &[String]) -> bool {
    let mut names = args.iter().enumerate().filter_map(|(at, arg)| {
        if arg == "--operation" {
            args.get(at + 1).map(String::as_str)
        } else {
            arg.strip_prefix("--operation=")
        }
    });
    names.any(|name| matches!(name, "skills-copy" | "restart"))
}

/// Refusal for a setup operation no person admitted.
fn operation_person_only() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "only a person on the host can run this setup operation / 只有主機上的人員可以執行此設定作業"
            .to_owned(),
        details: [(
            "reason".to_owned(),
            JsonValue::String("setup_person_only".into()),
        )]
        .into(),
    }
}

fn validate_flow_flags(args: &[String]) -> Result<(), String> {
    let flags = wefton_feature_ports::commands::catalog::route("setup")
        .expect("setup route exists")
        .flags;
    for arg in args {
        if let Some(name) = arg.strip_prefix("--") {
            let name = name.split('=').next().unwrap_or("");
            if wefton_feature_ports::commands::flags::find(flags, name).is_none() {
                let scrubbed = wefton_foundation::redact::scrub_secrets(
                    name,
                    &wefton_foundation::redact::held_value_registry(),
                );
                let bounded: String = scrubbed.chars().take(64).collect();
                return Err(format!(
                    "unknown setup option: --{bounded} / 未知的 setup 選項：--{bounded}"
                ));
            }
        }
    }
    Ok(())
}

/// Refuse before fetching when the caller cannot act as a person.
fn fetch_person_only() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "only a person on the host can fetch a runtime / 只有主機上的人員可以下載執行環境"
            .to_owned(),
        details: [(
            "reason".to_owned(),
            JsonValue::String("setup_person_only".into()),
        )]
        .into(),
    }
}

/// Installed `setup fetch` on Linux: argument errors are refused before the
/// data dir is created, then the shared handler runs with production ports.
fn run_fetch_command(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use crate::app_entry::setup_fetch::{
        SetupFetchInputs, emit_fetch_refusal, installed_fetch_table_text, run_setup_fetch_in,
        validate_fetch_request,
    };
    let validated = match validate_fetch_request(args, &context.data_dir) {
        Ok(validated) => validated,
        Err(error) => {
            emit_fetch_refusal(out, &error)?;
            return Ok(setup_exit(2));
        }
    };
    // Before any write: a misconfigured debug-only table override refuses
    // without creating the data dir.
    let table_text = installed_fetch_table_text()?;
    if validated.check {
        let status = crate::app_entry::setup_fetch_ports::run_read_only_fetch_check(
            validated,
            args,
            &context.data_dir,
            &table_text,
            false,
            out,
        )?;
        return Ok(setup_exit(status));
    }
    // Fetching stages bytes and records admission state: the one person
    // question, before the data folder is touched. Without a claimed
    // actor the host user answers, as for every setup route. The
    // read-only --check above stays open.
    let actor = {
        let named = args
            .iter()
            .enumerate()
            .find_map(|(at, arg)| match arg.as_str() {
                "--actor" => args.get(at + 1).map(String::as_str),
                _ => arg.strip_prefix("--actor="),
            });
        let claim = named
            .map(str::to_owned)
            .or_else(|| context.actor.clone())
            .or_else(|| {
                wefton_cli::cli_context::outside_sandbox()
                    .then(crate::app_entry::setup_flow::human_actor)
            });
        match wefton_cli::person::admit_person(
            claim.as_deref(),
            context.data_source == "worker-cli",
        ) {
            Ok(person) => Some(person.actor().to_owned()),
            Err(_) => return Err(fetch_person_only()),
        }
    };
    // Without the lock folder: a refused setup leaves the folder as found.
    wefton_host_state::data_root::create_data_dir_only(&context.data_dir).map_err(|error| {
        WeftonError {
            code: ErrorCode::IoError,
            message: format!(
                "cannot prepare data dir {}: {}",
                context.data_dir.display(),
                error.message
            ),
            details: Default::default(),
        }
    })?;
    #[cfg(target_os = "linux")]
    let _held = one_at_a_time(&context.data_dir)?;
    // The setup runs: the lock folder is made now, before any sandbox plan.
    wefton_host_state::run_locks::ensure_lock_dir(&context.data_dir).map_err(|error| {
        WeftonError {
            code: ErrorCode::IoError,
            message: format!(
                "cannot prepare data dir {}: {}",
                context.data_dir.display(),
                error
            ),
            details: Default::default(),
        }
    })?;
    // Fresh data dirs have no recorded sandbox backend yet; without this the
    // port below is built unprobed and every fetch admission fails
    // version_unreadable before any check runs. The setup flow records the
    // same file in its sandbox step; recording here covers fetch-first flows.
    // A host without a backend simply keeps the unprobed port, as before.
    let _ = crate::app_entry::setup_sandbox_init::record_if_missing(&context.data_dir);
    let (status, outcomes) = with_services(context, None, |set, _handles| {
        let (state, execution) = inputs_of(set)?;
        let http = execution.http.clone();
        #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
        let fixture_http = crate::app_entry::setup_fetch::SignedFetchFixture(http.as_ref());
        run_setup_fetch_in(
            SetupFetchInputs {
                argv: args,
                data_dir: &context.data_dir,
                table_text: &table_text,
                actor: actor.as_deref(),
                ensure_sandbox: std::sync::Arc::new(
                    crate::app_entry::setup_sandbox_init::record_if_missing,
                ),
                state: state.state.as_ref(),
                clock: execution.clock.as_ref(),
                #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
                http: &fixture_http,
                #[cfg(not(all(target_os = "linux", debug_assertions, feature = "test-runtime")))]
                http: http.as_ref(),
                isolated: crate::app_entry::n01_setup_ports::isolated_launch(context)?,
                list: crate::app_entry::runtime_fetch::RuntimeListInputs::production(
                    std::sync::Arc::new(
                        crate::app_entry::runtime_fetch::HostFetch::new(
                            http.clone(),
                            context.data_dir.join("runtimes"),
                        )
                        .for_setup(),
                    ),
                ),
                registry: wefton_transports::runtime_identity::production_table()
                    .entries()
                    .to_vec(),
                data_dir_identity: execution.platform_scope.data_dir_identity.clone(),
                timeout: std::time::Duration::from_secs(60),
                windows_rules: false,
                out,
            },
            Some(context),
            validated,
        )
    })?;
    for outcome in outcomes.iter().filter(|row| row.ready) {
        refresh_models(context, &outcome.runtime, false);
    }
    Ok(setup_exit(status))
}

/// Discovery is retryable independently of a successful install or login.
/// Never run a path just because it appears in the registry.
pub(crate) fn refresh_models(context: &GlobalContext, id: &str, signed_in: bool) {
    use crate::app_entry::{
        runtime_fetch::{NoFetch, RuntimeListInputs},
        runtime_launch,
    };
    use wefton_feature_ports::plugins::PluginService;
    let result = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let inventory = handles.manifest_inventory()?;
        let Some(entry) = crate::app_entry::setup_fetch_ports::admitted_entries(&inventory)
            .into_iter()
            .find(|entry| entry.id == id)
        else {
            return Ok(true);
        };
        if !signed_in
            && wefton_models::models_sync_exec::runtime_models_current(state.state.store(), entry)?
                == Some(true)
        {
            return Ok(true);
        }
        let inputs = RuntimeListInputs::try_production(std::sync::Arc::new(NoFetch))?;
        let admitted = runtime_launch::resolve_admitted(
            state.state.as_ref(),
            &execution.platform_scope.data_dir_identity,
            &inputs,
            id,
            execution.clock.now(),
        )
        .map_err(runtime_launch::refusal)?;
        if admitted.version != entry.plugin_version || admitted.executable_sha256 != entry.digest {
            return Ok(false);
        }
        Ok(models_of(handles)?
            .sync_updated_runtime(entry)?
            .error
            .is_none())
    });
    if !matches!(result, Ok(true)) {
        wefton_foundation::eprintln_clean!(
            "Could not refresh models for {id}. Retry with wefton maintenance --force. / 無法更新 {id} 的模型清單，請執行 wefton maintenance --force 重試。"
        );
    }
}

pub(crate) fn run_candidate_entry(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let status = match crate::app_entry::host_probe::run_candidate_probe_installed(
        args,
        &context.data_dir,
        &context.platform,
        crate::app_entry::paid_models::stored_consent(&context.data_dir),
    ) {
        Ok(report) => {
            for line in report.stderr_lines() {
                wefton_foundation::eprintln_clean!(
                    "{}",
                    wefton_cli::text_table::localize("", &line)
                );
            }
            let mut emit = |line: &str| {
                let _ = writeln!(out, "{line}");
            };
            report.settle(&mut emit).unwrap_or(3)
        }
        Err(error) => {
            writeln!(
                out,
                "{}",
                crate::app_entry::host_probe::candidate_refusal_line(&error)
            )
            .map_err(|io| WeftonError {
                code: ErrorCode::IoError,
                message: io.to_string(),
                details: Default::default(),
            })?;
            2
        }
    };
    Ok(setup_exit(status))
}

/// One setup at a time on a data folder: a second one waits, then finds the work done. What
/// an interrupted one left broken is set aside first.
#[cfg(target_os = "linux")]
fn one_at_a_time(data: &std::path::Path) -> Result<std::fs::File, WeftonError> {
    wefton_host_state::data_root::create_data_dir_only(data)?;
    let held = crate::app_entry::setup_files::hold(data)?;
    crate::app_entry::setup_files::set_aside_cut(data)?;
    Ok(held)
}

fn undo_setup(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Option<Result<ExitCode, WeftonError>> {
    use crate::n01_commands::shared::{Flags, usage};
    let operation = argv.iter().enumerate().find_map(|(index, arg)| {
        arg.strip_prefix("--operation=").or_else(|| {
            (arg == "--operation")
                .then(|| argv.get(index + 1))
                .flatten()
                .map(String::as_str)
        })
    })?;
    if !matches!(
        operation,
        "suspend-effects" | "resume-effects" | "unadmit-runtime"
    ) {
        return None;
    }
    Some((|| {
        let flags = Flags::parse_declared(argv, wefton_feature_ports::commands::flags::SETUP)?;
        if operation != "unadmit-runtime" {
            return crate::app_entry::setup_sandbox_init::effect_operation(context, &flags, out);
        }
        if !wefton_cli::cli_context::outside_sandbox()
            || !matches!(
                wefton_cli::caller::binding(),
                wefton_cli::caller::Binding::Absent
            )
        {
            return Err(usage(
                "Run this setup operation as a person outside the sandbox. / 請本人從沙盒外執行此設定作業。",
            ));
        }
        if !flags.words.is_empty() {
            return Err(usage(
                "unexpected setup operation argument / 設定作業含有多餘的引數",
            ));
        }
        let actor = flags
            .value("actor")
            .map(str::to_owned)
            .or_else(|| context.actor.clone())
            .unwrap_or_else(crate::app_entry::setup_flow::human_actor);
        // Undoing setup is a person's act: the one person question, so
        // a made-up human claim over MCP, a channel, a binding or a
        // sandbox undoes nothing.
        if wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli")
            .is_err()
        {
            return Err(usage(
                "setup operation needs a human actor / 設定作業需要人類操作者",
            ));
        }
        // Do not create a data directory solely to undo setup.
        if !context.data_dir.is_dir() {
            return Ok(ExitCode::Success);
        }
        let _held = crate::app_entry::setup_files::hold(&context.data_dir)?;
        {
            let runtime = flags.value("runtime").ok_or_else(|| {
                usage("unadmit-runtime requires --runtime / 取消執行環境核准時必須指定 --runtime")
            })?;
            let runtime = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
            with_services(context, None, |set, _| {
                use wefton_plugins::registry::{n01_registry_file, n01_runtime_ready};
                let (state, _) = inputs_of(set)?;
                let _registry = n01_runtime_ready::lock_registry(state.state.as_ref())?;
                n01_registry_file::restore_entry(state.filesystem.as_ref(), &[], &runtime)
            })?;
        }
        Ok(ExitCode::Success)
    })())
}

/// The working folder setup approves as a write root, canonicalized
/// for the plan and the person's command.
fn current_folder() -> String {
    std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_or_else(|_| "unknown".to_owned(), |path| path.display().to_string())
}

/// A download cap in short words: exact bytes below 10 KB, else MB.
fn short_size(bytes: u64) -> (String, String) {
    if bytes < 10 * 1024 {
        (format!("{bytes} bytes"), format!("{bytes} 位元組"))
    } else {
        let mb = bytes as f64 / 1_000_000.0;
        (format!("about {mb:.1} MB"), format!("約 {mb:.1} MB"))
    }
}

/// The fetch cap the reviewed table allows for `runtime` on this
/// machine, if it names a row for it. Read-only: the embedded table
/// (or the test override), no network.
fn table_fetch_cap(runtime: &str) -> Option<u64> {
    let table = crate::app_entry::setup_fetch::installed_fetch_table_text().ok()?;
    // The table keys canonical ids; the flag takes aliases too
    // (`codex`, `pi`), which the fetch canonicalizes before it
    // downloads. Look the alias up the same way, or the plan drops
    // the size it will actually fetch.
    let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    let target = wefton_artifacts::native_release::acquire::fetch::table_fetch_target(
        &table,
        &id,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    (target.max_bytes() > 0).then_some(target.max_bytes())
}

/// Vendor programs this data directory already knows: registered
/// (admitted) or fetched copies, per reviewed table id for this
/// platform. Read-only: a snapshot for the plan, labeled as one.
fn known_programs(data: &std::path::Path) -> Vec<String> {
    let mut ids: Vec<String> = wefton_transports::runtime_identity::production_table()
        .entries()
        .iter()
        .filter(|entry| entry.os == std::env::consts::OS && entry.arch == std::env::consts::ARCH)
        .map(|entry| entry.runtime_id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids.into_iter()
        .filter(|id| {
            crate::app_entry::n01_setup::registered_program(data, id).is_some()
                || crate::app_entry::n01_setup::newest_present_fetched(data, id).is_some()
        })
        .collect()
}

fn step(id: &'static str, en: String, zh: String) -> PlannedStep {
    PlannedStep { id, en, zh }
}

/// What one-command setup will do, as the steps it will run. This same
/// list is shown by [`show_setup_plan`] and then run by `run_flow`, so
/// the plan cannot leave a step out or promise one that never runs:
/// which programs are admitted, the model sync, opening the repository
/// as a project, downloads with sizes, the login start. Read-only: no
/// folder is created, nothing is fetched or admitted here.
fn plan_one_command_setup(args: &[String], context: &GlobalContext) -> Vec<PlannedStep> {
    let data = &context.data_dir;
    let runtime = selected_runtime(args);
    let binary = args
        .iter()
        .enumerate()
        .find_map(|(at, arg)| match arg.as_str() {
            "--runtime-binary" => args.get(at + 1).map(String::as_str),
            _ => arg.strip_prefix("--runtime-binary="),
        });
    let folder = current_folder();
    let mut plan: Vec<PlannedStep> = Vec::new();
    let dir_state_en = if data.is_dir() {
        "exists"
    } else {
        "will be created"
    };
    let dir_state_zh = if data.is_dir() {
        "已存在"
    } else {
        "將建立"
    };
    plan.push(step(
        "data_dir",
        format!("data directory: {} ({dir_state_en})", data.display()),
        format!("資料目錄：{}（{dir_state_zh}）", data.display()),
    ));
    plan.push(step(
        "sandbox",
        format!(
            "sandbox: approve {folder} as a write root and activate agent effects (steps already done are skipped)"
        ),
        format!("沙盒：核准 {folder} 為寫入根目錄並啟用代理操作（已完成的步驟會略過）"),
    ));
    match (runtime, binary) {
        (Some(id), Some(path)) => {
            // An explicit pi program runs on the person's own API key
            // like a fetched one: the paid-key notice is not skipped
            // for --runtime-binary.
            let mut en = format!("runtime {id}: admit the given file {path} without fetching");
            let mut zh = format!("執行環境 {id}：核准指定的檔案 {path}，不下載");
            if wefton_contracts::runtime_list::aliases::canonical_runtime_id(id) == "pi.pi" {
                en.push_str("; pi runs on your own API key, paid by use");
                zh.push_str("；pi 使用你自己的 API 金鑰，按使用量付費");
            }
            plan.push(step("signin", en, zh));
        }
        (Some(id), None) => {
            let size = table_fetch_cap(id).map(|cap| {
                let (en, zh) = short_size(cap);
                (format!(" (up to {en})"), format!("（最多{zh}）"))
            });
            let (size_en, size_zh) = size.unwrap_or_default();
            let mut en = format!(
                "runtime {id}: fetch the newest approved copy{size_en} into {} and admit it",
                data.join("runtimes").display()
            );
            let mut zh = format!(
                "執行環境 {id}：將最新核准版本{size_zh}取入 {} 並核准",
                data.join("runtimes").display()
            );
            if wefton_contracts::runtime_list::aliases::canonical_runtime_id(id) == "pi.pi" {
                en.push_str("; pi runs on your own API key, paid by use");
                zh.push_str("；pi 使用你自己的 API 金鑰，按使用量付費");
            }
            plan.push(step("signin", en, zh));
        }
        (None, _) => {
            let found = known_programs(data);
            let list_en = if found.is_empty() {
                "none".to_owned()
            } else {
                found
                    .iter()
                    .map(|id| match table_fetch_cap(id) {
                        Some(cap) => {
                            let (size, _) = short_size(cap);
                            format!("{id} (fetch up to {size})")
                        }
                        None => id.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let list_zh = if found.is_empty() {
                "無".to_owned()
            } else {
                found
                    .iter()
                    .map(|id| match table_fetch_cap(id) {
                        Some(cap) => {
                            let (_, size) = short_size(cap);
                            format!("{id}（下載最多{size}）")
                        }
                        None => id.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join("、")
            };
            // A known pi program runs on the person's own API key when
            // it is admitted without --runtime: say so here too.
            let mut en = format!(
                "no --runtime given: every vendor program found is checked and admitted when signed in and verified (registered or fetched now: {list_en}); add --runtime with a vendor id to choose one"
            );
            let mut zh = format!(
                "未指定 --runtime：會檢查找到的每個廠商程式，已登入且驗證通過者會核准（目前已註冊或已下載：{list_zh}）；請加 --runtime 並指定廠商編號以選擇"
            );
            if found.iter().any(|id| {
                wefton_contracts::runtime_list::aliases::canonical_runtime_id(id) == "pi.pi"
            }) {
                en.push_str("; pi runs on your own API key, paid by use");
                zh.push_str("；pi 使用你自己的 API 金鑰，按使用量付費");
            }
            plan.push(step("signin", en, zh));
        }
    }
    plan.push(step(
        "probe",
        "runtime probe: confirm the sign-in step checked the programs (changes nothing itself)"
            .to_owned(),
        "執行環境偵測：確認登入步驟已檢查各程式（本身不變更任何項目）".to_owned(),
    ));
    plan.push(step(
        "models",
        "models sync: fetch the model list of each admitted program and store it".to_owned(),
        "模型同步：取得每個已核准程式的模型清單並儲存".to_owned(),
    ));
    let no_project = args.iter().any(|arg| arg == "--no-project");
    if no_project {
        plan.push(step(
            "project",
            "project: skipped (--no-project)".to_owned(),
            "專案：略過（--no-project）".to_owned(),
        ));
    } else {
        match std::env::current_dir().ok().as_deref().and_then(git_root) {
            Some(repo) => plan.push(step(
                "project",
                format!(
                    "open {} as a project (skipped if it is already open)",
                    repo.display()
                ),
                format!("將 {} 開啟為專案（若已開啟則略過）", repo.display()),
            )),
            None => plan.push(step(
                "project",
                "project: skipped (this folder is not a git repository)".to_owned(),
                "專案：略過（此資料夾不是 git 儲存庫）".to_owned(),
            )),
        }
    }
    debug_assert_eq!(
        plan.iter().map(|step| step.id).collect::<Vec<_>>(),
        STEP_ORDER.to_vec(),
        "the plan is every step, in run order"
    );
    plan
}

/// What the plan carries beside the steps: the undo commands and the
/// login start. Shown with the plan, not run as steps.
fn plan_annotations(context: &GlobalContext, runtime: Option<&str>) -> Vec<(String, String)> {
    let mut notes = Vec::new();
    let mut undo = format!("`{}`", setup_undo_command(context, "suspend-effects", None));
    // The undo names the same programs the sign-in step lists: one
    // real, pasteable unadmit command each, never a placeholder. With
    // no program the run admits nothing, so suspend-effects is the
    // whole undo.
    let ids: Vec<String> = match runtime {
        Some(id) => vec![id.to_owned()],
        None => known_programs(&context.data_dir),
    };
    for id in &ids {
        undo.push_str(&format!(
            " and `{}`",
            setup_undo_command(context, "unadmit-runtime", Some(id))
        ));
    }
    notes.push((format!("undo: {undo}"), format!("撤銷：{undo}")));
    if wefton_process::runner_unit::start_at_login_enabled(&context.data_dir) {
        notes.push((
            "login: on success, install the login resume unit (disable with `wefton settings set runner.start_at_login false`)"
                .to_owned(),
            "登入：成功後安裝登入恢復單元（可用 `wefton settings set runner.start_at_login false` 停用）"
                .to_owned(),
        ));
    }
    notes
}

/// What one-command setup will admit and change, shown before
/// it happens: the same list `run_flow` then runs, plus the undo and
/// login notes. Read-only: no folder is created, nothing is fetched
/// or admitted here. Nothing is asked on stdin, so a run without a
/// terminal never hangs.
fn show_setup_plan(
    plan: &[PlannedStep],
    annotations: &[(String, String)],
    lang: wefton_cli::cli_output::Language,
) {
    wefton_foundation::eprintln_clean!(
        "{}",
        wefton_cli::ui_text::pick_lang(
            lang.clone(),
            "Setup plan: this run confirms exactly the following.",
            "設定計畫：這次執行只確認以下項目。",
        )
    );
    for step in plan {
        wefton_foundation::eprintln_clean!(
            "  {}",
            wefton_cli::ui_text::pick_lang(lang.clone(), &step.en, &step.zh)
        );
    }
    for (en, zh) in annotations {
        wefton_foundation::eprintln_clean!(
            "  {}",
            wefton_cli::ui_text::pick_lang(lang.clone(), en, zh)
        );
    }
    wefton_foundation::eprintln_clean!(
        "{}",
        wefton_cli::ui_text::pick_lang(
            lang.clone(),
            "Running this command as a person confirms exactly the above; nothing else is admitted or changed.",
            "以人員身分執行此命令，即確認以上項目；不會核准或變更其他項目。",
        )
    );
}

/// The person's own call is the yes for exactly the shown plan.
/// The one [`wefton_cli::person::admit_person`] decides; a call over
/// MCP, a channel, a binding or a sandbox, or an agent actor, stops
/// here with the plan and the command for the person. `--machine`
/// and `--answers-file` runs ask here too: they show no plan, but
/// they never skip the person.
fn setup_person(
    args: &[String],
    context: &GlobalContext,
    runtime: Option<&str>,
    folder: &str,
) -> Result<wefton_cli::person::Person, WeftonError> {
    let data = &context.data_dir;
    let named = args
        .iter()
        .enumerate()
        .find_map(|(at, arg)| match arg.as_str() {
            "--actor" => args.get(at + 1).map(String::as_str),
            _ => arg.strip_prefix("--actor="),
        });
    let actor = named
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .or_else(|| {
            wefton_cli::cli_context::outside_sandbox()
                .then(crate::app_entry::setup_flow::human_actor)
        });
    if let Ok(person) =
        wefton_cli::person::admit_person(actor.as_deref(), context.data_source == "worker-cli")
    {
        return Ok(person);
    }
    // Pi without a stored Yes: name the one line the person types.
    use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
    if runtime.is_some_and(|id| canonical_runtime_id(id) == "pi.pi")
        && crate::app_entry::paid_models::stored_consent(data).is_none()
    {
        let mut error = crate::app_entry::paid_models::pi_consent_error(data);
        error.code = ErrorCode::Forbidden;
        let reason = JsonValue::String("setup_person_only".into());
        error.details.insert("reason".to_owned(), reason);
        return Err(error);
    }
    // The person's command drops any agent actor the refused run
    // carried and names a person instead: the printed command must
    // work, never refuse again with the same reason. The actor
    // placeholder stays bare like every other refusal's. It starts
    // from the refused folder: typed elsewhere it would approve
    // another write root.
    let mut printed = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"]);
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg == "--actor" {
            skip_next = true;
            continue;
        }
        if arg.starts_with("--actor=") {
            continue;
        }
        printed = printed.arg(arg);
    }
    for arg in
        wefton_foundation::next_command::data_dir_args(&context.data_dir, &context.data_source)
    {
        printed = printed.arg(arg);
    }
    let setup = printed.flag_raw("actor", "human:<name>").to_string();
    // A folder chosen through the environment is pinned with
    // WEFTON_DATA_DIR, like update's refusal: pasted as printed the
    // person approves the same folder the refused run saw.
    let setup = if context.data_source == "env" {
        match context.data_dir.to_str() {
            Some(dir) => format!(
                "WEFTON_DATA_DIR={} {setup}",
                wefton_foundation::next_command::quote(dir)
            ),
            None => setup,
        }
    } else {
        setup
    };
    let command = format!(
        "cd {} && {setup}",
        wefton_foundation::next_command::quote(folder)
    );
    let en = format!(
        "only a person on the host can run one-command setup (data dir {}, runtime {}, sandbox write root {folder}, agent effects, login unit): ask the person to run `{command}`",
        data.display(),
        runtime.unwrap_or("none selected"),
    );
    let zh = format!(
        "只有主機上的人員可以執行一鍵設定（資料目錄 {}、執行環境 {}、沙盒寫入根目錄 {folder}、代理操作、登入單元）：請該人員執行 `{command}`",
        data.display(),
        runtime.unwrap_or("未指定"),
    );
    Err(WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: [(
            "reason".to_owned(),
            JsonValue::String("setup_person_only".into()),
        )]
        .into(),
    })
}

fn setup_undo_command(context: &GlobalContext, operation: &str, runtime: Option<&str>) -> String {
    let mut words = vec!["setup".into(), "--operation".into(), operation.into()];
    if let Some(runtime) = runtime {
        words.extend(["--runtime".into(), runtime.into()]);
    }
    words.extend(wefton_foundation::next_command::data_dir_args(
        &context.data_dir,
        &context.data_source,
    ));
    wefton_foundation::next_command::command(&words)
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Ctrl+C anywhere below prints one line and stops, never silently.
    let _stop_notice = SetupStopNotice::arm();
    let args = crate::app_entry::n01_setup::translate_setup_paths(&without_data_dir(
        argv.get(1..).unwrap_or_default(),
    ))?;
    if let Some(result) = undo_setup(&args, context, out) {
        return result;
    }
    if args.iter().any(|word| word == "--candidate-probe") {
        if args
            .iter()
            .any(|word| word == "--answers-file" || word.starts_with("--answers-file="))
        {
            return refuse_before_flow(
                &args,
                crate::context_defaults::usage_error("--candidate-probe cannot use --answers-file"),
                out,
            );
        }
        return run_candidate_entry(&args, context, out);
    }
    // API key operations use only the kernel keyring. Composing services here
    // would bootstrap the data directory even when the keyring refuses access.
    if let Some(status) = crate::app_entry::setup_api_key::handle(
        &args,
        &context.data_dir,
        out,
        context.data_source == "worker-cli",
    ) {
        return Ok(setup_exit(status));
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    if let Some((en, zh)) =
        crate::data_mark::refused_for_new(&context.data_dir, std::path::Path::new(&home))
    {
        let shown = context.data_dir.display();
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "{shown} cannot be the data folder: {en}; choose a folder of its own / {shown} 不能作為資料目錄：{zh}；請選擇專用的資料夾"
            ),
            details: [(
                "reason".to_owned(),
                wefton_foundation::core_error::JsonValue::String("setup_data_dir_unsafe".into()),
            )]
            .into(),
        });
    }
    if args.first().map(String::as_str) == Some("fetch") {
        return run_fetch_command(&args, context, out);
    }
    let Some(args) = crate::app_entry::setup_one_answer::without_variant(&args, context, out)?
    else {
        return Ok(ExitCode::Success);
    };
    if is_operation_request(&args) {
        let plan = crate::app_entry::n01_setup::prepare_setup(&args, context, None)?;
        // Copying skills and restarting the setup are a person's acts:
        // the one person question, before the lock and the services,
        // so an MCP call copies nothing and restarts nothing. The
        // read-only operations (actions, describe, progress) stay open.
        if operation_is_person_only(&args) {
            let named = args
                .iter()
                .enumerate()
                .find_map(|(at, arg)| match arg.as_str() {
                    "--actor" => args.get(at + 1).map(String::as_str),
                    _ => arg.strip_prefix("--actor="),
                });
            let claim = named
                .map(str::to_owned)
                .or_else(|| context.actor.clone())
                .or_else(|| {
                    wefton_cli::cli_context::outside_sandbox()
                        .then(crate::app_entry::setup_flow::human_actor)
                });
            if wefton_cli::person::admit_person(
                claim.as_deref(),
                context.data_source == "worker-cli",
            )
            .is_err()
            {
                return Err(operation_person_only());
            }
        }
        // Asked to write, or there is something to write into: a plan alone makes no folder.
        #[cfg(target_os = "linux")]
        let _held = (!args.iter().any(|word| word == "--check")
            && (context.data_dir.is_dir() || args.iter().any(|word| word == "--confirm")))
        .then(|| one_at_a_time(&context.data_dir))
        .transpose()?;
        let status = with_services(context, None, |set, handles| {
            let (state, execution) = inputs_of(set)?;
            crate::app_entry::n01_setup_ports::run_setup(
                plan, context, state, execution, handles, out,
            )
        })?;
        return Ok(setup_exit(status));
    }
    if let Err(message) = validate_flow_flags(&args) {
        if args.iter().any(|arg| arg == "--json") {
            let body =
                crate::refusal_shape::refusal(2, "usage_error", &message, serde_json::json!({}));
            writeln!(out, "{body}").map_err(|error| WeftonError {
                code: ErrorCode::IoError,
                message: error.to_string(),
                details: Default::default(),
            })?;
        } else {
            wefton_foundation::eprintln_clean!("{message}");
        }
        return Ok(ExitCode::UsageError);
    }
    let _phase = wefton_foundation::setup_timing::phase("args");
    let (options, signin_args) = flow_and_signin_args(&args);
    // A one-command caller sees the plan even when paid admission
    // will be refused. Answers files still pass the single parsed preflight.
    let steps_plan = plan_one_command_setup(&args, context);
    let runtime = selected_runtime(&args);
    let planned_person = if one_command_setup(&args) {
        let lang = args
            .iter()
            .enumerate()
            .find_map(|(i, word)| {
                if word == "--lang" {
                    args.get(i + 1).and_then(|s| requested_lang(s))
                } else {
                    word.strip_prefix("--lang=").and_then(requested_lang)
                }
            })
            .unwrap_or_else(wefton_cli::ui_text::lang);
        show_setup_plan(&steps_plan, &plan_annotations(context, runtime), lang);
        Some(setup_person(&args, context, runtime, &current_folder())?)
    } else {
        None
    };
    let plan = match crate::app_entry::n01_setup::prepare_setup(
        &signin_args,
        context,
        Some(crate::app_entry::setup_flow::human_actor),
    ) {
        Ok(plan) => plan,
        Err(error) => return refuse_before_flow(&args, error, out),
    };
    let flow = plan.flow.as_ref().expect("operations handled above");
    if plan.args.runtime.is_none() && flow.needs_runtime() {
        use crate::app_entry::paid_models::{PREVIEW_EN, PREVIEW_ZH};
        let (en, zh) = if flow.paid.preview() {
            (PREVIEW_EN, PREVIEW_ZH)
        } else {
            ("Nothing was changed.", "未變更任何設定。")
        };
        return refuse_before_flow(
            &args,
            crate::context_defaults::usage_error(&format!(
                "--runtime-binary requires --runtime. {en} / --runtime-binary 需要 --runtime。{zh}"
            )),
            out,
        );
    }
    if flow.paid.preview() {
        writeln!(out, "{}", crate::app_entry::paid_models::preview_line()).map_err(|error| {
            WeftonError {
                code: ErrorCode::IoError,
                message: error.to_string(),
                details: Default::default(),
            }
        })?;
        return Ok(ExitCode::Success);
    }
    let mut actor_context = context.clone();
    actor_context.actor.clone_from(&plan.login.actor);
    drop(_phase);
    let mut selected_ids = Vec::new();
    use crate::app_entry::platform_check::push_selected_id;
    if let Some(id) = &plan.args.runtime {
        push_selected_id(&mut selected_ids, id);
    }
    if let JsonValue::Object(map) = &flow.paid.answers {
        if let Some(JsonValue::String(id)) = map.get("runtime") {
            push_selected_id(&mut selected_ids, id);
        }
        if let Some(JsonValue::Array(ids)) = map.get("loginRuntimes") {
            for id in ids {
                if let JsonValue::String(id) = id {
                    push_selected_id(&mut selected_ids, id);
                }
            }
        }
    }
    let lang = plan
        .args
        .lang
        .as_deref()
        .and_then(requested_lang)
        .unwrap_or_else(wefton_cli::ui_text::lang);
    let person = match planned_person {
        Some(person) => person,
        None => setup_person(&args, context, runtime, &current_folder())?,
    };
    #[cfg(target_os = "linux")]
    let _held = one_at_a_time(&context.data_dir)?;
    let json = plan.args.json;
    let terminal = readiness::terminal(json);
    #[cfg(target_os = "linux")]
    if let Some(line) = leader_human_line(
        json || terminal,
        crate::app_entry::n01_setup::wsl_leader_json().as_deref(),
    ) {
        writeln!(out, "{line}").map_err(|error| WeftonError {
            code: ErrorCode::IoError,
            message: error.to_string(),
            details: Default::default(),
        })?;
    }
    let selected_runtime = plan.args.runtime.clone();
    // Always capture what the sign-in front prints so vendor_statuses reads the
    // real discovery/admission rows on plain `wefton setup` as well as `--json`.
    let mut front = Vec::new();
    let mut steps = RealSteps {
        context: context.clone(),
        actor_context,
        plan: Some(plan),
        selected_ids,
        setup_args: args.to_vec(),
        out: &mut front,
        cwd: std::env::current_dir().ok(),
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    let mut progress = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    let mut quiet = std::io::sink();
    let report = run_flow(
        &mut steps,
        &options,
        lang.clone(),
        if terminal { &mut quiet } else { &mut progress },
        &steps_plan,
        &person,
    );
    let actor_context = steps.actor_context.clone();
    let signin_status = steps.signin_status;
    let activated_effects = steps.activated_effects;
    let selected_ids = std::mem::take(&mut steps.selected_ids);
    drop(steps);
    if !terminal && !json && !front.is_empty() {
        use wefton_foundation::redact::scrub_bytes;
        out.write_all(&scrub_bytes(&front))
            .map_err(|error| WeftonError {
                code: ErrorCode::IoError,
                message: error.to_string(),
                details: Default::default(),
            })?;
    }
    let front_value = front_report(&front);
    let agy_last_good =
        crate::app_entry::platform_check::last_good_turn_time(&context.data_dir, "google.agy");
    let presence = |runtime: &str| {
        if readiness::present(&context.data_dir, runtime) {
            crate::login_command::observe(&context.data_dir, runtime).need
        } else {
            readiness::Need::Missing(runtime.into())
        }
    };
    let login_present = |runtime: &str| {
        crate::app_entry::platform_check::runtime_login_present(&context.data_dir, runtime)
    };
    let mut vendors = crate::app_entry::setup_flow::vendor_statuses_with_presence(
        front_value.as_ref(),
        &login_present,
        agy_last_good.as_deref(),
        Some(&presence),
        crate::app_entry::readiness::command_dir(context),
    );
    vendors.retain(|vendor| {
        vendor.status != "not_installed" || selected_ids.iter().any(|id| id == vendor.runtime)
    });
    // Piped runs keep the vendor lines and the printed guide on stderr; the
    // terminal screen owns its own first line and line count.
    if !terminal {
        let mut progress = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
        for vendor in vendors
            .iter()
            .filter(|v| (!report.ok() && v.status != "ready") || v.explanation.is_some())
        {
            let _ = writeln!(progress, "{}", vendor.line(&lang));
        }
        let machine_output = json || args.iter().any(|arg| arg == "--machine");
        if let Some(guide) =
            crate::app_entry::setup_flow::success_guide(report.ok(), machine_output, &lang)
        {
            let _ = writeln!(progress, "\n{guide}");
        }
    }
    if !terminal && activated_effects {
        let command = setup_undo_command(context, "suspend-effects", None);
        wefton_foundation::eprintln_clean!(
            "{} {command}",
            wefton_cli::ui_text::pick_lang(
                lang.clone(),
                "Enabled agent effects. Undo with",
                "已啟用代理操作。撤銷請執行"
            )
        );
    }
    // Keep the undo receipt on the machine channel. The terminal
    // summary has only one action, after the platform check.
    if !terminal
        && let Some(rows) = front_value
            .as_ref()
            .and_then(|value| value["runtimeAdmission"].as_array())
    {
        for row in rows.iter().filter(|row| row["ready"] == true).take(5) {
            if let Some(runtime) = row["runtime"].as_str() {
                let undo = setup_undo_command(context, "unadmit-runtime", Some(runtime));
                wefton_foundation::eprintln_clean!(
                    "{runtime}: {} {undo}",
                    wefton_cli::ui_text::pick_lang(
                        lang.clone(),
                        "checked and admitted. Undo with",
                        "已檢查並核准。撤銷請執行"
                    )
                );
            }
        }
    }
    if !terminal {
        let probe_line =
            crate::app_entry::setup_flow::sandbox_probe_line(&lang, "[setup]", "[設定]");
        wefton_foundation::eprintln_clean!("{probe_line}");
    }
    let platform = {
        let _phase = wefton_foundation::setup_timing::phase("platform_check");
        crate::app_entry::platform_check::for_setup(
            &context.data_dir,
            &report,
            &args,
            &selected_ids,
        )
    };
    let need = readiness::flow_need(&report, selected_runtime.as_deref(), &vendors);
    let answer = readiness::checked(&actor_context, &platform, Some(need));
    // Project setup and the guide apply to every completed vendor.
    for vendor in vendors.iter_mut().filter(|vendor| vendor.status == "ready") {
        vendor.command = Some(answer.command.clone());
    }
    {
        let _phase = wefton_foundation::setup_timing::phase("write_results");
        conclude(
            &report,
            &platform,
            signin_status,
            if json { &front[..] } else { &[] },
            &vendors,
            &answer,
            &actor_context,
            terminal,
            &lang,
            out,
        )
    }
}

/// The sign-in step's failure, read from the fields of the front's machine
/// line: exit 3 only needs answers, so the sentence names the missing items
/// (and the first refused runtime, when the probe refused one) instead of a
/// bare status, and the fault names the one that decides the next command.
pub(crate) fn signin_failure(status: i32, captured: &[u8]) -> StepState {
    if status == 3
        && let Some(line) = last_machine_line(captured)
    {
        let missing = line
            .get("missing")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str);
        // The probe can settle before the wizard runs, with only a reason code.
        let reason = line["reasonCode"]
            .as_str()
            .filter(|_| missing.clone().next().is_none());
        let missing = missing.chain(reason);
        let shown: Vec<_> = missing.clone().take(4).collect();
        if !shown.is_empty() {
            let refused = first_refused_runtime(&line);
            let mut detail = format!("sign-in needs input (missing: {})", shown.join(", "));
            if let Some((_, said)) = &refused {
                detail.push_str(&format!("; {said}"));
            }
            let sign_in = missing
                .clone()
                .find_map(|item| item.strip_prefix("signin:"));
            let fault = match (refused, sign_in) {
                (Some((fault @ SetupFault::RuntimeList { .. }, _)), _) => fault,
                (_, Some(id)) => SetupFault::SignIn {
                    runtime: id.to_owned(),
                },
                _ if missing.clone().any(|item| item == "no_runtime_probed") => {
                    SetupFault::NoRuntimeProbed
                }
                (Some((fault, _)), _) => fault,
                _ if missing.clone().any(|item| item == "blocked") => SetupFault::Blocked,
                _ => SetupFault::Answers,
            };
            return StepState::Failed(fault, detail);
        }
    }
    StepState::failed(format!("sign-in front status {status}"))
}

fn last_machine_line(captured: &[u8]) -> Option<serde_json::Value> {
    String::from_utf8_lossy(captured)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|value| value.get("front").and_then(|front| front.as_str()) == Some("machine"))
}

/// The first runtime the probe refused, and the words that say so. `None`
/// when nothing was refused.
fn first_refused_runtime(line: &serde_json::Value) -> Option<(SetupFault, String)> {
    // The wizard line splices the rows as `runtimeAdmission`; the probe's
    // own settle line calls them `hostProbe`.
    let rows = line
        .get("runtimeAdmission")
        .or_else(|| line.get("hostProbe"))?
        .as_array()?;
    for row in rows {
        let refused = row.get("status").and_then(|status| status.as_str()) == Some("refused");
        if !refused {
            continue;
        }
        let runtime = row.get("runtime").and_then(|id| id.as_str())?;
        let reason = row.get("reason").and_then(|reason| reason.as_str())?;
        let field = row
            .get("field")
            .and_then(|field| field.as_str())
            .map_or(String::new(), |field| format!(" field={field}"));
        let offline_muse = crate::app_entry::setup_flow::offline_muse_needs_list(row);
        let rerun = if offline_muse {
            "; rerun: wefton setup --runtime meta.muse"
        } else {
            ""
        };
        let detail = format!("{runtime} refused: {reason}{field}{rerun}");
        let runtime = runtime.to_owned();
        let fault = if reason == "human_login_required" {
            SetupFault::SignIn { runtime }
        } else if offline_muse || reason == wefton_contracts::runtime_list::LIST_EXPIRED {
            SetupFault::RuntimeList { runtime }
        } else {
            SetupFault::Refused { runtime }
        };
        return Some((fault, detail));
    }
    None
}

#[cfg(target_os = "linux")]
fn leader_human_line(json: bool, leader: Option<&str>) -> Option<String> {
    if json {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(leader?).ok()?;
    let command = value["commandLine"].as_str()?;
    Some(format!(
        "Windows leader (PowerShell): {command} / Windows 端領導工具（PowerShell）：{command}"
    ))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn human_leader_line_only_for_wsl_text_front() {
    let leader = r#"{"commandLine":"wsl.exe -d 'My distro' -- '/home/me/.local/bin/wefton' mcp"}"#;
    let line = leader_human_line(false, Some(leader)).expect("human leader line");
    assert!(line.contains("My distro") && line.contains("Windows 端領導工具"));
    assert!(leader_human_line(true, Some(leader)).is_none());
    assert!(leader_human_line(false, None).is_none());
}

/// The language named with `--lang`, when it is one of the two.
fn requested_lang(value: &str) -> Option<wefton_cli::cli_output::Language> {
    match value.trim() {
        "en" => Some(wefton_cli::cli_output::Language::En),
        "zh-TW" => Some(wefton_cli::cli_output::Language::ZhTw),
        _ => None,
    }
}

/// The summary line and the exit status of a finished setup flow.
#[allow(clippy::too_many_arguments)]
fn conclude(
    report: &crate::app_entry::setup_flow::FlowReport,
    platform: &crate::app_entry::platform_check::PlatformReport,
    signin_status: i32,
    front: &[u8],
    vendors: &[crate::app_entry::setup_flow::VendorStatus],
    answer: &readiness::Readiness,
    context: &GlobalContext,
    terminal: bool,
    lang: &wefton_cli::cli_output::Language,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut summary = report.to_json();
    if let Some(value) = front_report(front)
        && let Some(object) = summary.as_object_mut()
    {
        object.insert("signin".into(), value);
    }
    let all_ok = report.ok() && platform.ok();
    if let Some(object) = summary.as_object_mut() {
        object.insert("ok".into(), all_ok.into());
        object.insert("ready".into(), answer.ready().into());
        object.insert("next".into(), answer.command.as_str().into());
        if all_ok {
            object.insert("guide".into(), "wefton guide".into());
        }
        if answer.ready() {
            object.insert(
                "nextHint".into(),
                crate::app_entry::setup_flow::FIRST_TASK_HINT.into(),
            );
        }
        object.insert(
            "vendors".into(),
            serde_json::Value::Array(vendors.iter().map(|v| v.to_json(lang)).collect()),
        );
        object.extend(
            platform
                .json_fields_for(&answer.command, context, |id| {
                    let vendor = vendors.iter().find(|v| v.runtime == id)?;
                    Some((vendor.status, vendor.command.as_deref()?))
                })
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        );
    }
    let status = if signin_status != 0 {
        setup_exit(signin_status)
    } else if all_ok {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    };
    if status != ExitCode::Success {
        summary = crate::refusal_shape::refusal(
            wefton_cli::cli_output::exit_code(status.clone()) as u8,
            "setup_failed",
            "setup did not complete / 設定未完成",
            summary,
        );
    }
    let rendered = crate::app_entry::platform_check::render_with_packages(
        summary,
        terminal.then(|| answer.screen_with_detail(&platform.faults, lang)),
        &wefton_desktop::packages::missing_packages(),
    );
    writeln!(out, "{rendered}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(status)
}

#[cfg(test)]
#[path = "setup_real_tests.rs"]
mod tests;
