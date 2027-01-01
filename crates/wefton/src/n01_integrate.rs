//! `review integrate --json` bridge.
//!
//! Thin composition over owner state: `review` owns queue and batch
//! records, `review-rules` owns selection and restack scope decisions,
//! `messages` owns task transitions. This module binds the call to the
//! host-verified actor, validates one bounded JSON request from stdin,
//! and renders one JSON result. Git work lives in the plan/run/promote
//! submodules.

#[path = "n01_integrate_authority.rs"]
pub(super) mod authority;
#[path = "n01_integrate_leader.rs"]
pub(crate) mod leader;
#[path = "n01_integrate_owed.rs"]
mod owed;
#[path = "n01_integrate_plan.rs"]
mod plan;
pub(super) use plan::replay;
#[path = "n01_integrate_promote.rs"]
pub(super) mod promote;
#[path = "n01_integrate_receipt.rs"]
mod receipt;
pub(super) use receipt::owed_elsewhere;
#[path = "n01_integrate_resolve.rs"]
mod resolve;
#[path = "n01_integrate_run.rs"]
mod run;
pub(super) use run::SlowPhase;
#[path = "n01_integrate_stack.rs"]
mod stack;
#[path = "n01_integrate_unchecked.rs"]
pub(super) mod unchecked;

use std::collections::BTreeMap;
use std::io::{Read, Write};

use wefton_cli::cli_output::ExitCode;
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::{Flags, Git, Repo, field, repo_unavailable};
use super::{inputs_of, with_services};
#[path = "n01_integrate_state.rs"]
mod machine;
use crate::n01_commands::review_support::agents_of;
pub(super) use machine::promote_lock as promote_guard;
pub use machine::{RUN_OUTCOMES, RunOutcome};

const JSON_STDIN_MAX: usize = 64 * 1024;
const IDEMPOTENCY: &str = "integration-idempotency";
const ZERO_OID: &str = "0000000000000000000000000000000000000000";

pub(super) fn refusal(reason: &str, en: &str, zh: &str) -> WeftonError {
    let mut error = super::refusal(ErrorCode::Conflict, reason, &format!("{en} / {zh}"));
    error
        .details
        .insert("en".into(), JsonValue::String(en.to_string()));
    error
        .details
        .insert("zh".into(), JsonValue::String(zh.to_string()));
    error
}

pub(super) fn text_field<'a>(record: &'a StoredRecord, name: &str) -> Option<&'a str> {
    field(record, name)
}

pub(super) fn u64_field(record: &StoredRecord, name: &str) -> Option<u64> {
    match record.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

/// A runnable resolve step for a held conflict, values filled: only the
/// resolved file text stays a placeholder, since it is the resolution
/// itself. The key is fresh, so the command runs as printed.
pub(super) fn resolve_command(
    project: &str,
    batch: &str,
    conflict: &str,
    version: u64,
    actor: &str,
) -> String {
    let key = wefton_foundation::core_ids::new_id("resolve")
        .map(|id| wefton_foundation::core_ids::opaque_id_text(&id).to_string())
        .unwrap_or_else(|_| format!("resolve-{batch}-{version}"));
    let payload = format!(
        "{{\"v\":1,\"op\":\"resolve\",\"batch\":{},\"conflict\":{},\"content\":\"<resolved file text>\",\"version\":{version},\"key\":{}}}",
        serde_json::to_string(batch).expect("string JSON"),
        serde_json::to_string(conflict).expect("string JSON"),
        serde_json::to_string(&key).expect("string JSON"),
    );
    let left =
        wefton_foundation::next_command::PrintedCommand::new("printf", &["%s"]).arg(&payload);
    let right = wefton_foundation::next_command::PrintedCommand::wefton(&["review", "integrate"])
        .arg("--json")
        .flag("project", project)
        .opt_flag(
            "actor",
            if actor.trim().is_empty() {
                None
            } else {
                Some(actor)
            },
        );
    wefton_foundation::next_command::PrintedCommand::pipeline(&[&left, &right])
}

pub(super) fn strings_field(record: &StoredRecord, name: &str) -> Vec<String> {
    match record.fields.get(name) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// One validated JSON request.
pub(super) struct Request {
    op: Operation,
    pub key: String,
    pub progress_started: Option<std::time::Instant>,
    pub raw: BTreeMap<String, JsonValue>,
}

impl Request {
    pub(super) fn text(&self, name: &str) -> Option<&str> {
        match self.raw.get(name) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        }
    }
    pub(super) fn u64(&self, name: &str) -> Option<u64> {
        match self.raw.get(name) {
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
            Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
            _ => None,
        }
    }
    pub(super) fn bool(&self, name: &str) -> Option<bool> {
        match self.raw.get(name) {
            Some(JsonValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }
}

fn parse_request(bytes: &[u8]) -> Result<Request, WeftonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        refusal(
            "integrate_bad_request",
            "Integrate request must be UTF-8 JSON.",
            "整合請求必須是 UTF-8 JSON。",
        )
    })?;
    let value: JsonValue = wefton_storage::st_state_files::parse_json_text(text).map_err(|_| {
        refusal(
            "integrate_bad_request",
            "Integrate request must be one JSON object.",
            "整合請求必須是單一 JSON 物件。",
        )
    })?;
    let JsonValue::Object(raw) = value else {
        return Err(refusal(
            "integrate_bad_request",
            "Integrate request must be one JSON object.",
            "整合請求必須是單一 JSON 物件。",
        ));
    };
    if raw.get("v") != Some(&JsonValue::Number(JsonNumber::Unsigned(1))) {
        return Err(refusal(
            "integrate_bad_request",
            "Integrate request version must be 1.",
            "整合請求版本必須是 1。",
        ));
    }
    let op = match raw.get("op") {
        Some(JsonValue::String(op)) => op.clone(),
        _ => {
            return Err(refusal(
                "integrate_bad_request",
                "Integrate request needs an op.",
                "整合請求需要 op。",
            ));
        }
    };
    if op == "review" {
        return Err(refusal(
            "integrate_unknown_op",
            "Review is a task action. Send op=status with v=1 and the batch ID. If a resolution needs review, follow the review assign command in the reply.",
            "審查是任務操作。請傳送 v=1、op=status 和批次編號。若解法需要審查，請依回覆中的 review assign 指令操作。",
        ));
    }
    let spec = OPERATIONS
        .iter()
        .find(|spec| spec.name == op)
        .ok_or_else(|| {
            refusal(
                "integrate_unknown_op",
                "Unknown integrate op.",
                "未知的整合操作。",
            )
        })?;
    if raw.keys().any(|key| {
        !spec.fields.contains(&key.as_str())
            && !matches!(key.as_str(), "assignmentId" | "turnId" | "generation")
    }) {
        return Err(refusal(
            "integrate_bad_request",
            "Integrate request has unknown fields.",
            "整合請求包含未知欄位。",
        ));
    }
    let key = match raw.get("key") {
        Some(JsonValue::String(key)) if !key.is_empty() && key.len() <= 128 => key.clone(),
        _ if op == "status" => String::new(),
        _ => {
            return Err(refusal(
                "integrate_bad_request",
                "Integrate request needs an idempotency key.",
                "整合請求需要冪等鍵。",
            ));
        }
    };
    Ok(Request {
        op: spec.op,
        key,
        progress_started: None,
        raw,
    })
}

fn read_stdin_bounded() -> Result<Vec<u8>, WeftonError> {
    // Fail fast inside a `wefton mcp` stdio session, where stdin is owned by
    // the MCP loop across a tools/call: `review integrate --json` there is
    // refused with a coded reason instead of waiting out the 2 s input
    // timeout on a mutex that will never be released to us.
    if wefton_cli::mcp_stdio::in_mcp_stdio() {
        return Err(refusal(
            "integrate_input_timeout",
            "Input deadline exceeded",
            "輸入逾時",
        ));
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = sender.send(read_request());
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| {
            refusal(
                "integrate_input_timeout",
                "Input deadline exceeded",
                "輸入逾時",
            )
        })?
}
fn read_request() -> Result<Vec<u8>, WeftonError> {
    let mut stdin = std::io::stdin().lock();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = stdin.read(&mut chunk).map_err(|_| {
            refusal(
                "integrate_bad_request",
                "Could not read the integrate request.",
                "無法讀取整合請求。",
            )
        })?;
        if read == 0 {
            break;
        }
        if bytes.len() + read > JSON_STDIN_MAX {
            return Err(refusal(
                "integrate_bad_request",
                "Integrate request is too large.",
                "整合請求過大。",
            ));
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(bytes)
}

fn payload_hash(request: &Request) -> String {
    let canonical =
        wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(request.raw.clone()));
    wefton_foundation::sha256_hex(canonical.as_bytes())
}

/// Host-verified caller class for the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Human,
    Leader,
    Integrator,
}
const OWNERS: &[Caller] = &[Caller::Human, Caller::Leader];
pub const CALLERS: &[Caller] = &[Caller::Human, Caller::Leader, Caller::Integrator];

pub(crate) struct OperationSpec {
    pub(crate) name: &'static str,
    op: Operation,
    pub(crate) callers: &'static [Caller],
    fields: &'static [&'static str],
}

// The parser and authorization check use the same row. Adding a row also
// adds an enum variant, forcing an exhaustive handler in execute_operation.
macro_rules! operations {
    ($($op:ident $name:literal $callers:ident [$($field:literal),*];)*) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Operation { $($op,)* }
        pub(crate) const OPERATIONS: &[OperationSpec] = &[$(OperationSpec {
            name: $name, op: Operation::$op, callers: $callers, fields: &["v", "op", $($field),*],
        },)*];
    };
}
operations! {
    Priority "priority" OWNERS ["task", "priority", "version", "key"];
    Promote "promote" OWNERS ["batch", "expectMain", "expectTip", "version", "key"];
    Restack "restack" OWNERS ["task", "expectMain", "expectBase", "expectTip", "key"];
    RunOwed "run_owed" OWNERS ["owed", "batch", "key"];
    Plan "plan" CALLERS ["task", "expectMain", "key"];
    Run "run" CALLERS ["batch", "noCheckReason", "version", "key"];
    Resolve "resolve" CALLERS ["batch", "conflict", "content", "version", "key"];
    Status "status" CALLERS ["batch"];
}

pub(super) use authority::OwnerCap;

/// What a resolver is shown of a held conflict: its opaque id and the blob
/// ids of the common base, the side already stacked and the incoming side.
/// Blob ids name content only, never a path; a resolver reads one with
/// `git cat-file -p <id>` in the read-only repository.
fn conflict_view(entry: &JsonValue) -> Option<JsonValue> {
    let JsonValue::Object(fields) = entry else {
        return None;
    };
    let mut view = BTreeMap::from([("id".to_string(), fields.get("id")?.clone())]);
    for (stage, name) in [
        ("stage1", "base"),
        ("stage2", "current"),
        ("stage3", "incoming"),
    ] {
        if let Some(JsonValue::String(value)) = fields.get(stage)
            && let Some((_, blob)) = value.split_once(' ')
        {
            view.insert(name.to_string(), JsonValue::String(blob.to_string()));
        }
    }
    Some(JsonValue::Object(view))
}

fn result_body(project: &str, fields: BTreeMap<String, JsonValue>) -> String {
    let mut out = fields;
    out.entry("v".into())
        .or_insert(JsonValue::Number(JsonNumber::Unsigned(1)));
    out.entry("project".into())
        .or_insert(JsonValue::String(project.to_string()));
    wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(out))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hold_body(
    project: &str,
    batch: Option<&str>,
    version: Option<u64>,
    state: &str,
    reason: &str,
    en: &str,
    zh: &str,
    next: &str,
    retryable: bool,
    extra: BTreeMap<String, JsonValue>,
) -> String {
    result_body(
        project,
        hold_fields(
            batch, version, state, reason, en, zh, next, retryable, extra,
        ),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hold_error(
    batch: Option<&str>,
    version: Option<u64>,
    state: &str,
    reason: &str,
    en: &str,
    zh: &str,
    next: &str,
    retryable: bool,
    extra: BTreeMap<String, JsonValue>,
) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("{en} / {zh}"),
        details: hold_fields(
            batch, version, state, reason, en, zh, next, retryable, extra,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn hold_fields(
    batch: Option<&str>,
    version: Option<u64>,
    state: &str,
    reason: &str,
    en: &str,
    zh: &str,
    next: &str,
    retryable: bool,
    extra: BTreeMap<String, JsonValue>,
) -> BTreeMap<String, JsonValue> {
    let mut fields = extra;
    if let Some(batch) = batch {
        fields.insert("batch".into(), JsonValue::String(batch.to_string()));
    }
    if let Some(version) = version {
        fields.insert(
            "version".into(),
            JsonValue::Number(JsonNumber::Unsigned(version)),
        );
    }
    fields.insert("state".into(), JsonValue::String(state.to_string()));
    fields.insert("reason".into(), JsonValue::String(reason.to_string()));
    fields.insert("en".into(), JsonValue::String(en.to_string()));
    fields.insert("zh".into(), JsonValue::String(zh.to_string()));
    fields.insert("next".into(), JsonValue::String(next.to_string()));
    fields.insert("retryable".into(), JsonValue::Bool(retryable));
    fields
}

pub(super) fn run_json(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    run_json_with_stdin(flags, context, None, out, port)
}

pub(super) fn run_json_with_stdin(
    flags: &Flags,
    context: &GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    run_json_inner(flags, context, stdin_override, out, port, None, None)
}

pub(super) fn run_promotion_step(
    flags: &Flags,
    context: &GlobalContext,
    input: &[u8],
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
    started: std::time::Instant,
) -> Result<ExitCode, WeftonError> {
    run_json_inner(flags, context, Some(input), out, port, None, Some(started))
}

/// The worker channel's integrate entry: the caller is `agent` (the one the
/// channel server recorded for the turn), never the spawn environment.
#[cfg(target_os = "linux")]
pub(super) fn run_json_with_binding(
    flags: &Flags,
    context: &GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    agent: &str,
) -> Result<ExitCode, WeftonError> {
    let binding = wefton_cli::caller::Binding::Agent(agent.to_owned());
    run_json_inner(
        flags,
        context,
        stdin_override,
        out,
        None,
        Some(&binding),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_json_inner(
    flags: &Flags,
    context: &GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
    binding: Option<&wefton_cli::caller::Binding>,
    progress_started: Option<std::time::Instant>,
) -> Result<ExitCode, WeftonError> {
    let project = flags
        .value("project")
        .or(context.project.as_deref())
        .filter(|id| wefton_projects::project_store::is_project_id(id))
        .ok_or_else(super::invalid_options)?
        .to_string();
    let actor = flags
        .value("actor")
        .map(str::to_string)
        .or_else(|| context.actor.clone());
    // The one binding read of this entry: a CLI call reads this process's
    // environment, a channel call carries the recorded agent instead. The
    // pre-lock parse and the under-lock re-resolve share it, so neither
    // reads the environment again.
    let owned;
    let binding = match binding {
        Some(explicit) => explicit,
        None => {
            owned = wefton_cli::caller::binding();
            &owned
        }
    };
    let result = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set).map_err(|_| repo_unavailable())?;
        // Identity is parsed once here, before stdin is read. Authority is
        // NOT resolved here: execute() re-resolves the role and mints
        // OwnerCap while the project lock is held, so a demotion (or
        // retirement) while stdin is open or while waiting for the lock
        // is refused. The canonical actor string is fixed here and reused
        // by every later step, which never reads the binding again.
        // The pre-lock parse keeps binding refusals coded; any other
        // refusal (a malformed actor with no binding involved) is reported
        // as integrate_actor_forbidden, as the old pre-lock authorize did.
        let identity = super::caller_identity_for(actor.as_deref(), binding).map_err(|error| {
            let binding = error.details.get("reason")
                == Some(&JsonValue::String("integrate_agent_binding_invalid".into()));
            if binding {
                error
            } else {
                refusal(
                    "integrate_actor_forbidden",
                    "Only the project leader, its bound integrator, or the user may integrate.",
                    "只有專案領導者、其綁定的整合者或使用者可以整合。",
                )
            }
        })?;
        let actor = super::caller_actor(&identity);
        let agents = agents_of(handles).map_err(|_| {
            refusal(
                "integrate_actor_forbidden",
                "Only the project leader, its bound integrator, or the user may integrate.",
                "只有專案領導者、其綁定的整合者或使用者可以整合。",
            )
        })?;
        let project_row = state
            .state
            .store()
            .get("projects", &project)
            .map_err(|_| repo_unavailable())?
            .ok_or_else(repo_unavailable)?;
        let bytes = match stdin_override {
            Some(bytes) => {
                if bytes.len() > JSON_STDIN_MAX {
                    return Err(refusal(
                        "integrate_bad_request",
                        "Integrate request is too large.",
                        "整合請求過大。",
                    ));
                }
                bytes.to_vec()
            }
            None => read_stdin_bounded()?,
        };
        let mut request = parse_request(&bytes)?;
        request.progress_started = progress_started;
        let caller = || {
            super::resolve_role(agents.as_ref(), &project, &identity).map_err(|_| {
                if let Some(error) =
                    super::renewal_hint(state.state.as_ref(), &project, &actor, "review integrate")
                {
                    return error;
                }
                refusal(
                    "integrate_actor_forbidden",
                    "Only the project leader, its bound integrator, or the user may integrate.",
                    "只有專案領導者、其綁定的整合者或使用者可以整合。",
                )
            })
        };
        let bound_git = |project_row: &StoredRecord| {
            // Host git children receive base names only.
            let mut environment = wefton_contracts::child_env::allowlisted_env(
                &execution.child_environment,
                &Default::default(),
                &[],
                &[],
            )
            .map_err(|_| repo_unavailable())?;
            environment.retain(|key, value| !key.is_empty() && !value.contains('\n'));
            environment.extend([
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                (
                    "GIT_CONFIG_GLOBAL".into(),
                    if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
                ),
                ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
            ]);
            let repo = Repo::pin(state.state.as_ref(), project_row)?;
            let git = Git {
                port: port.unwrap_or(execution.git_run.as_ref()),
                environment,
                repo: repo.path.clone(),
                verified: wefton_foundation::git_repo::VerifiedGitFolder::from_row(
                    &project_row.fields,
                ),
                reopen_command: Some(crate::project_main::project_reopen_command(
                    project_row,
                    &repo.path,
                    &context.data_dir,
                )),
            };
            let at_root = git
                .stdout(&repo.path, &["rev-parse", "--show-prefix"])
                .as_deref()
                == Some("");
            if !at_root {
                return Err(repo_unavailable());
            }
            Ok((repo, git))
        };
        // An active publisher holds the project lock. Serve status with
        // read authority while the repository publication lock is held.
        if request.op == Operation::Status
            && wefton_review::integration_queue::active_batches(state.state.as_ref(), &project)?
                .iter()
                .any(|batch| field(batch, "state") == Some("publishing"))
        {
            authority::check(caller()?, &request)?;
            let (repo, git) = bound_git(&project_row)?;
            if super::checkout::promotion_lock_held(&git, &repo)? {
                return plan::op_status(
                    &state.state,
                    &project_row,
                    &repo,
                    &git,
                    &request,
                    &actor,
                    None,
                    true,
                );
            }
        }
        // Commands with no external gate or Git publication stage reserve their
        // replay key and commit their result in the same transaction as the work.
        let atomic = !matches!(request.op, Operation::Run | Operation::Promote);
        let execute = || {
            let guard = Some(machine::lock(state.state.as_ref(), &project)?);
            // Authority is resolved HERE, under the project lock, from the
            // identity parsed before stdin: a leader demoted (or integrator
            // retired) while stdin was open or while waiting for the lock is
            // refused, and OwnerCap is minted only from the fresh role.
            let caller = caller()?;
            // The table check also mints the ownership capability: owner
            // operations and human/leader callers receive `Some`, an integrator
            // on a shared operation receives `None`.
            let owner = match authority::dispatch(caller, &request) {
                Ok(owner) => owner,
                Err(error) => {
                    return Ok((
                        ExitCode::RuntimeFailure,
                        result_body(&project, error.details),
                    ));
                }
            };
            if caller == Caller::Integrator && request.op != Operation::Status {
                machine::assignment(state.state.as_ref(), &project, &actor, &request)?;
            }
            let project_row = state
                .state
                .store()
                .get("projects", &project)?
                .ok_or_else(repo_unavailable)?;
            let (repo, git) = bound_git(&project_row)?;
            if request.op == Operation::Promote
                && let Some(row) = state
                    .state
                    .project_store(&project)?
                    .get(IDEMPOTENCY, &request.key)?
                && field(&row, "actor") == Some(actor.as_str())
                && field(&row, "payloadHash") == Some(&payload_hash(&request))
                && !row.fields.contains_key("response")
            {
                let owner = owner.as_ref().ok_or_else(|| {
                    refusal(
                        "integrate_actor_forbidden",
                        "This caller may not perform this integration operation.",
                        "此呼叫者無權執行這項整合操作。",
                    )
                })?;
                promote::reconcile_project_promotions(
                    state.state.as_ref(),
                    &project,
                    &repo,
                    &git,
                    *owner,
                )?;
            }
            // Service handles resolve before the lease is taken: a failure here
            // must not leak a reservation.
            let models = crate::n01_commands::review_support::models_of(handles)?;
            if let Some(saved) = machine::reserve(state.state.as_ref(), &project, &actor, &request)?
            {
                return Ok(saved);
            }
            // The reservation is an obligation: the guard releases this key's
            // lease on every exit that did not commit a response (or a durable
            // batch checkpoint), so a replay never meets a lease held by a
            // process no longer working on it. "Busy" is reserved for a key
            // another live process runs. An Err from the work never disarms.
            let mut lease =
                machine::LeaseGuard::armed(state.state.clone(), &project, &request.key, guard);
            let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
                state.state.clone(),
                project.clone(),
                execution.clock.clone(),
                execution.git_run.clone(),
            );
            let review = std::sync::Arc::new(wefton_review::review_assign::review_coordinator(
                state.state.clone(),
                handles.clone(),
                handles.clone(),
                std::sync::Arc::new(copies),
                models,
                handles.clone(),
                execution.clock.clone(),
                execution.git_run.clone(),
                crate::app_entry::n01_login::SignInState::of(state, execution),
            ));
            let tasks = wefton_messages::task_lifecycle::task_lifecycle(
                crate::close_sequence::project_state(state.state.clone(), project.clone()),
                agents.clone(),
                review,
                execution.clock.clone(),
            );
            let outcome: Result<(ExitCode, String), WeftonError> = (|| {
                let result = execute_operation(
                    lease.lock_mut(),
                    &state.state.clone(),
                    &tasks,
                    handles,
                    &project_row,
                    &repo,
                    &git,
                    &actor,
                    &request,
                    owner,
                    binding,
                );
                // Only an Ok result committed a response: a converted Err
                // body must never disarm the guard, or the lease leaks and
                // wedges the next process with integrate_request_busy.
                let committed = result.is_ok();
                let (code, body) = match result {
                    Ok(v) => v,
                    Err(e) if atomic => return Err(e),
                    Err(e) => {
                        let mut details = e.details;
                        details
                            .entry("message".to_string())
                            .or_insert(JsonValue::String(e.message));
                        (ExitCode::RuntimeFailure, result_body(&project, details))
                    }
                };
                // Run owns its final commit, which always stores the response.
                // A failed commit leaves only the durable Git/gate checkpoint,
                // never a cached infrastructure error.
                if request.op == Operation::Run {
                    if committed {
                        lease.disarm();
                    }
                    return Ok((code, body));
                }
                machine::finish(
                    state.state.as_ref(),
                    &project,
                    &request,
                    code.clone(),
                    &body,
                )?;
                lease.disarm();
                Ok((code, body))
            })();
            outcome
        };
        if atomic {
            // Bare: the machine stages batch and task rows only, no chain row.
            wefton_state_ports::store::project_command_once_no_retry(
                state.state.project_store(&project)?,
                &project,
                false,
                &["tasks", "integration-batches"],
                execute,
            )
            .or_else(|e| {
                let mut details = e.details;
                details
                    .entry("message".to_string())
                    .or_insert(JsonValue::String(e.message));
                Ok((ExitCode::RuntimeFailure, result_body(&project, details)))
            })
        } else {
            execute()
        }
    })?;
    writeln!(out, "{}", result.1).map_err(|_| repo_unavailable())?;
    Ok(result.0)
}

#[allow(clippy::too_many_arguments)]
fn execute_operation(
    guard: &mut Option<machine::Lock>,
    state: &std::sync::Arc<dyn StatePorts>,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    actor: &str,
    request: &Request,
    owner: Option<OwnerCap>,
    binding: &wefton_cli::caller::Binding,
) -> Result<(ExitCode, String), WeftonError> {
    let project = project_row.id.clone();
    // Owner-only arms re-bind the capability: `dispatch()` guarantees an
    // owner operation is reachable only by a human/leader, so `None` here
    // is unreachable; the binding keeps the privilege explicit at each
    // owner-only effect below.
    let owner_op = |op: &str| {
        owner.ok_or_else(|| {
            refusal(
                "integrate_actor_forbidden",
                &format!("This caller may not perform {op}."),
                "此呼叫者無權執行這項操作。",
            )
        })
    };
    match request.op {
        Operation::Priority => {
            let _owner = owner_op("priority")?;
            let task = request
                .text("task")
                .filter(|id| wefton_foundation::core_ids::is_task_id(id))
                .ok_or_else(|| {
                    refusal(
                        "integrate_bad_request",
                        "Priority needs a task id.",
                        "優先順序需要任務編號。",
                    )
                })?;
            let priority = request.bool("priority").ok_or_else(|| {
                refusal(
                    "integrate_bad_request",
                    "Priority needs a boolean value.",
                    "優先順序需要布林值。",
                )
            })?;
            let meta = wefton_review::integration_queue::queue_meta(state.as_ref(), &project)?;
            if request.u64("version") != Some(meta.generation) {
                return Err(refusal(
                    "queue_generation_mismatch",
                    "Queue generation changed",
                    "佇列版本已變更",
                ));
            }
            // Reconcile a missed enqueue before refusing an unknown row.
            plan::reconcile_queue(state.as_ref(), &project)?;
            let rows = wefton_review::integration_queue::queue_rows(state.as_ref(), &project)?;
            if !rows.iter().any(|row| row.task == task) {
                return Err(refusal(
                    "integrate_task_not_queued",
                    "Task is not in the merge queue.",
                    "任務不在合併佇列中。",
                ));
            }
            let generation = meta
                .generation
                .checked_add(1)
                .ok_or_else(repo_unavailable)?;
            let mut fields = BTreeMap::new();
            fields.insert("task".into(), JsonValue::String(task.to_string()));
            fields.insert("priority".into(), JsonValue::Bool(priority));
            fields.insert(
                "generation".into(),
                JsonValue::Number(JsonNumber::Unsigned(generation)),
            );
            fields.insert("state".into(), JsonValue::String("priority_updated".into()));
            fields.insert(
                "reason".into(),
                JsonValue::String("priority_updated".into()),
            );
            fields.insert(
                "en".into(),
                JsonValue::String("Merge priority updated.".into()),
            );
            fields.insert(
                "zh".into(),
                JsonValue::String("已更新合併優先順序。".into()),
            );
            fields.insert("next".into(), JsonValue::String("plan".into()));
            fields.insert("retryable".into(), JsonValue::Bool(false));
            let body = result_body(&project, fields);
            let change =
                machine::completion(state.as_ref(), &project, request, &ExitCode::Success, &body)?;
            wefton_review::integration_queue::set_priority(
                state.as_ref(),
                &project,
                task,
                priority,
                change,
            )?;
            Ok((ExitCode::Success, body))
        }
        Operation::Promote => {
            let batch = request.text("batch").ok_or_else(super::reviewed_mismatch)?;
            let base = request
                .text("expectMain")
                .filter(|oid| super::is_oid(oid))
                .ok_or_else(super::reviewed_mismatch)?;
            let version = request
                .u64("version")
                .ok_or_else(super::reviewed_mismatch)?;
            let (tip, worktree_notice) = promote::promote_batch(
                state.as_ref(),
                project_row,
                repo,
                git,
                batch,
                base,
                request.text("expectTip"),
                version,
                None,
                Some((request, actor)),
                owner_op("promote")?,
            )?;
            // The answer is the committed one: `promote_batch` persisted it
            // under this key, and a replay returns the same bytes. A step
            // that is done is never reported as failed because a rebuilt
            // answer differs from the record.
            let persisted = state
                .project_store(&project)
                .ok()
                .and_then(|store| store.get(IDEMPOTENCY, &request.key).ok().flatten())
                .and_then(|row| field(&row, "response").map(str::to_owned));
            let body = persisted.unwrap_or_else(|| {
                let note = unchecked::note_for(state.as_ref(), &project, batch)
                    .ok()
                    .flatten();
                let changed = promote::instruction_notes_for(state.as_ref(), &project, batch)
                    .ok()
                    .flatten();
                let unreviewed = promote::unreviewed_note_for(state.as_ref(), &project, batch)
                    .ok()
                    .flatten();
                let changed = [changed, unreviewed]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                let changed = (!changed.is_empty()).then(|| changed.join("\n"));
                let note = promote::full_note(
                    worktree_notice.as_deref(),
                    changed.as_deref(),
                    note.as_deref(),
                );
                let summary = state.project_store(&project).map_or_else(
                    |_| "check evidence unavailable".to_owned(),
                    |store| crate::check_summary::promotion(store, batch, &tip),
                );
                promote::response(&project, batch, &tip, base, note.as_deref(), &summary)
            });
            Ok((ExitCode::Success, body))
        }
        Operation::Plan | Operation::Restack => {
            plan::op_plan(state, tasks, project_row, repo, git, actor, request, owner)
        }
        Operation::Run => run::op_run(
            guard,
            state,
            handles,
            project_row,
            repo,
            git,
            actor,
            request,
            binding,
        )
        .map(machine::RunResult::into_response),
        Operation::Resolve => resolve::op_resolve(state, project_row, repo, git, actor, request),
        Operation::RunOwed => owed::op_run_owed(
            state,
            handles,
            project_row,
            repo,
            git,
            actor,
            request,
            owner_op("run_owed")?,
        ),
        Operation::Status => {
            plan::op_status(state, project_row, repo, git, request, actor, owner, false)
        }
    }
}
