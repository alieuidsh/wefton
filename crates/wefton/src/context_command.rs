use crate::context_defaults::stored_agent_id;
use std::collections::BTreeMap;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{AcquisitionRequest, PinnedEntry as _};

const CONTEXT_ENV_KEYS: &[&str] = &[
    "WEFTON_ACTOR",
    "WEFTON_PROJECT",
    "WEFTON_PROJECT_ID",
    "WEFTON_AGENT_ID",
    "WEFTON_AGENT",
    "WEFTON_PRINCIPAL",
];

pub fn captured_env() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for key in CONTEXT_ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_owned(), value);
        }
    }
    env
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub(crate) fn valid_agent_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(':') && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The agent-binding triple (`WEFTON_AGENT_ID` / `WEFTON_AGENT` /
/// `WEFTON_PRINCIPAL`) read exactly once. This is the one parse behind both
/// the review/integrate authority resolver and every other `--actor`
/// decision point (A1): a blank, malformed, or mutually inconsistent triple
/// is `Invalid` (fail closed with `detail`), never silently ignored.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AgentBinding {
    /// No agent identity is claimed by this process.
    Absent,
    /// Bound to one agent id; the canonical actor is `agent:<id>`.
    Bound(String),
    /// Refuse: `detail` names the cause (`malformed ...`, `inconsistent
    /// agent identity`, or `empty agent binding`).
    Invalid(String),
}

pub(crate) fn agent_binding() -> AgentBinding {
    let env = captured_env();
    // Three-state per variable: absent, valid id, or malformed. A present
    // but empty variable is malformed (fail closed), never silently absent;
    // a non-empty variable that is not a well-formed agent id is a refusal,
    // never silently ignored.
    let mut malformed = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for name in ["WEFTON_AGENT_ID", "WEFTON_AGENT"] {
        match env.get(name).map(String::as_str) {
            None => {}
            Some("") => malformed.push(name),
            Some(raw) => {
                let id = raw.strip_prefix("agent:").unwrap_or(raw);
                if valid_agent_id(id) {
                    ids.push(id.to_string());
                } else {
                    malformed.push(name);
                }
            }
        }
    }
    match env.get("WEFTON_PRINCIPAL").map(String::as_str) {
        None => {}
        Some("") => malformed.push("WEFTON_PRINCIPAL"),
        Some(raw_principal) => {
            match raw_principal
                .strip_prefix("agent:")
                .filter(|id| valid_agent_id(id))
            {
                Some(id) => ids.push(id.to_string()),
                None => malformed.push("WEFTON_PRINCIPAL"),
            }
        }
    }
    if !malformed.is_empty() {
        return AgentBinding::Invalid(format!("malformed {}", malformed.join(", ")));
    }
    let claims_agent = wefton_cli::cli_context::has_agent_identity(&env);
    ids.sort();
    ids.dedup();
    if ids.len() > 1 {
        return AgentBinding::Invalid("inconsistent agent identity".to_string());
    }
    // An environment that claims agent-ness but binds no usable id (for
    // example `WEFTON_PRINCIPAL="agent:"`) binds nobody: fail closed instead
    // of falling through to a human actor.
    if claims_agent && ids.is_empty() {
        return AgentBinding::Invalid("empty agent binding".to_string());
    }
    match ids.into_iter().next() {
        Some(id) => AgentBinding::Bound(id),
        None => AgentBinding::Absent,
    }
}

/// Identify the MCP process independently of profile hints and request flags.
pub fn mcp_audit_caller() -> String {
    match agent_binding() {
        AgentBinding::Bound(id) => format!("agent:{id}"),
        AgentBinding::Absent => "unbound".into(),
        AgentBinding::Invalid(_) => "invalid_binding".into(),
    }
}

/// Verdict of the fail-closed `--actor` gate for commands that decide the
/// actor by hand (A1): when the process is agent-bound, only the canonical
/// `agent:<id>` actor may proceed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundActor {
    /// The actor may proceed (no binding, or the bound canonical actor).
    Allowed,
    /// Bound to a different agent: refuse as forbidden.
    Forbidden,
    /// The binding itself is blank/malformed/inconsistent: refuse with `detail`.
    InvalidBinding(String),
}

/// The one `--actor` gate: every hand-rolled actor decision maps this
/// verdict to its own coded refusal instead of re-reading the environment.
/// The binding is an argument: a CLI entry reads it once and passes it,
/// the worker channel passes the agent it recorded for the turn, never
/// this process's environment.
pub(crate) fn check_bound_actor(actor: &str, binding: &AgentBinding) -> BoundActor {
    match binding {
        AgentBinding::Absent => BoundActor::Allowed,
        AgentBinding::Bound(id) if actor == format!("agent:{id}") => BoundActor::Allowed,
        AgentBinding::Bound(_) => BoundActor::Forbidden,
        AgentBinding::Invalid(detail) => BoundActor::InvalidBinding(detail.clone()),
    }
}

fn is_diagnostic(argv: &[String]) -> bool {
    if argv
        .first()
        .is_some_and(|word| matches!(word.as_str(), "help" | "doctor" | "guide"))
    {
        return true;
    }
    if argv
        .first()
        .is_some_and(|word| word == "--version" || word == "-v" || word == "version")
    {
        return true;
    }
    argv.iter().any(|word| word == "--help" || word == "-h")
}

pub fn boundary_for(
    root: &std::path::Path,
) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
    let pin = wefton_host_state::fs_identity::checked_path(root, false)?;
    let Some(identity) = pin.identity() else {
        return Err(crate::context_defaults::missing_data_dir());
    };
    let boundary =
        wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
            registered_source: root.to_path_buf(),
            authorized_identity: identity,
        })?;
    Ok(boundary)
}

/// The fault and folder of a refused data folder, when `error` is that refusal.
pub fn unsafe_data_dir(error: &WeftonError) -> Option<(&str, &str)> {
    use wefton_foundation::core_error::JsonValue;
    let text = |name: &str| match error.details.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let fault = text("fault").filter(|fault| fault.starts_with("data_dir_"))?;
    Some((fault, text("path")?))
}

/// The data folder of `flag`, the environment or the record. A refused folder on a Windows
/// drive is told by the drive rule, which says where the folder can be instead.
pub fn resolve_named(
    flag: Option<&std::path::Path>,
) -> Result<wefton_host_state::core_locations::ResolvedLocation, WeftonError> {
    let resolved = wefton_host_state::core_locations::resolve_data_dir(flag);
    #[cfg(not(windows))]
    let resolved = resolved.map_err(|error| match unsafe_data_dir(&error) {
        Some((_, path))
            if wefton_isolation_backends::wsl::path_targets_windows_drive(
                std::path::Path::new(path),
                &wefton_isolation_backends::wsl::host_windows_drives(),
            ) =>
        {
            let mut drive = data_dir_on_windows_drive(std::path::Path::new(path));
            for name in ["fault", "path"] {
                if let Some(value) = error.details.get(name) {
                    drive.details.insert(name.to_owned(), value.clone());
                }
            }
            drive
        }
        _ => error,
    });
    resolved
}

/// Help and version say what they are whatever the data folder is like.
fn explains_only(argv: &[String]) -> bool {
    matches!(
        argv.first().map(String::as_str),
        None | Some("version" | "guide" | "help" | "--help" | "-h" | "--version")
    ) || argv.iter().any(|arg| arg == "--help" || arg == "-h")
}

pub fn resolve_installed_context(argv: &[String]) -> Result<GlobalContext, WeftonError> {
    resolve_installed_context_inner(argv)
}

fn resolve_installed_context_inner(argv: &[String]) -> Result<GlobalContext, WeftonError> {
    if argv.first().is_some_and(|word| word == "resource") {
        if argv
            .iter()
            .any(|word| word == "--data-dir" || word.starts_with("--data-dir="))
        {
            return Err(crate::context_defaults::usage_error(
                "resource does not accept --data-dir",
            ));
        }
        return Ok(GlobalContext {
            data_dir: Default::default(),
            data_source: "none".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        });
    }
    let mut context = crate::context_defaults::global_context();
    // Update needs only the install record and, for a bound agent, the
    // current lease. Do not recover pending changes in the data folder.
    if argv.first().is_some_and(|word| word == "update") {
        if let Some(project) = process_env("WEFTON_PROJECT").filter(|value| !value.is_empty()) {
            context.project = Some(project);
        }
        return Ok(context);
    }
    let flag_root = wefton_cli::cli_dispatch::scan_global_argv(argv).map_err(|error| {
        if error.message == "option --data-dir needs a value" {
            crate::context_defaults::usage_error(wefton_cli::ui_text::pick(
                "option --data-dir needs a value",
                "選項 --data-dir 需要值",
            ))
        } else {
            crate::context_defaults::usage_error(&error.message)
        }
    })?;
    if flag_root.is_none()
        && !explains_only(argv)
        && let Err(error) = resolve_named(None)
        && unsafe_data_dir(&error).is_some()
    {
        return Err(error);
    }
    if let Some(root) = flag_root {
        // A leading agent on Windows passes Windows spellings; translate
        // or refuse naming the Linux path before resolving.
        let root = crate::context_defaults::translate_cli_path(&root.to_string_lossy())
            .map(std::path::PathBuf::from)?;
        let location = resolve_named(Some(&root))?;
        context.data_dir = location.path;
        context.data_source = "flag".into();
    } else if let Some(translated) = translated_env_data_dir()? {
        // `WEFTON_DATA_DIR` with a Windows spelling translates like the
        // flag; without this it resolves as a relative path below the
        // current directory and slips past the drive check below.
        let mut location = resolve_named(Some(&translated))?;
        location.source = wefton_host_state::core_locations::LocationSource::Environment;
        context.data_dir = location.path;
        context.data_source = "env".into();
    }
    if is_diagnostic(argv) || crate::context_l2::is_standalone_role_l2_request(argv) {
        return Ok(context);
    }
    // SQLite files cannot live on a Windows drive; refuse before any
    // command opens them there. Diagnostics still run, so `doctor` can
    // report the fault itself. Native Windows has no WSL drives.
    #[cfg(not(windows))]
    let drive_data_dir = !context.data_dir.as_os_str().is_empty()
        && wefton_isolation_backends::wsl::path_targets_windows_drive(
            &context.data_dir,
            &wefton_isolation_backends::wsl::host_windows_drives(),
        );
    #[cfg(windows)]
    let drive_data_dir = false;
    if drive_data_dir {
        return Err(data_dir_on_windows_drive(&context.data_dir));
    }
    // Uninstall must not replay pending publications or open a store.
    if argv.first().is_some_and(|word| word == "uninstall") {
        let (actor, project) =
            crate::context_defaults::terminal_defaults(&captured_env(), &empty_saved())?;
        context.actor = actor;
        context.project = project;
        return Ok(context);
    }
    #[cfg(target_os = "linux")]
    if context.data_dir.is_dir() && !argv.first().is_some_and(|word| word == "setup") {
        wefton_transports::acp_manifest::publication::recover(&context.data_dir)
            .map_err(|_| persistence_unavailable("community"))?;
    }
    // Terminal defaults suppress agent identities. A batch must retain the
    // agent principal so an operation cannot replace it with a human actor.
    // This runs after the drive check, so the shortcut never skips it.
    if argv.first().is_some_and(|word| word == "batch")
        && wefton_cli::cli_context::has_agent_identity(&captured_env())
    {
        context.actor = process_env("WEFTON_AGENT_ID")
            .filter(|id| !id.is_empty())
            .or_else(|| process_env("WEFTON_AGENT").filter(|id| !id.is_empty()))
            .map(|id| format!("agent:{id}"))
            .or_else(|| process_env("WEFTON_PRINCIPAL").filter(|id| id.starts_with("agent:")));
        return Ok(context);
    }
    if context.data_dir.as_os_str().is_empty() || !context.data_dir.is_dir() {
        let env = captured_env();
        let (actor, project) = crate::context_defaults::terminal_defaults(&env, &empty_saved())?;
        context.actor = actor;
        context.project = project;
        return Ok(context);
    }
    let boundary = boundary_for(&context.data_dir)?;
    let saved = wefton_cli::cli_context::read_context(boundary.as_ref())?;
    let env = captured_env();
    let (actor, project) = crate::context_defaults::terminal_defaults(&env, &saved)?;
    context.actor = actor;
    context.project = project;
    Ok(context)
}

/// `WEFTON_DATA_DIR` with a Windows spelling, translated like
/// `--data-dir` (or refused naming the Linux path). `None` when the
/// variable is unset, blank, or already a native spelling.
pub fn translated_env_data_dir() -> Result<Option<std::path::PathBuf>, WeftonError> {
    let raw = std::env::var("WEFTON_DATA_DIR").unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() || wefton_isolation_backends::wsl::split_drive_prefix(raw).is_none() {
        return Ok(None);
    }
    crate::context_defaults::translate_cli_path(raw)
        .map(std::path::PathBuf::from)
        .map(Some)
}

pub fn data_dir_on_windows_drive(data_dir: &std::path::Path) -> WeftonError {
    let linux = wefton_host_state::core_locations::default_data_dir();
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "the data directory must stay on the Linux side: SQLite files cannot live on a Windows drive ({} is on one); pass a Linux path such as {} / 資料目錄必須留在 Linux 端：SQLite 檔案不能放在 Windows 磁碟機（{} 位於磁碟機上）；請改用 Linux 路徑，例如 {}",
            data_dir.display(),
            linux.display(),
            data_dir.display(),
            linux.display()
        ),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("data_dir_on_windows_drive".into()),
        )]),
    }
}

fn empty_saved() -> wefton_cli::cli_context::SavedContext {
    wefton_cli::cli_context::SavedContext {
        actor: None,
        project: None,
    }
}

fn persistence_unavailable(command: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: wefton_cli::ui_text::pick(
            &format!(
                "context {command} is unavailable until the filesystem owner supplies the checked replacement capability (B1)"
            ),
            &format!(
                "context {command} 尚不可用：檔案系統擁有者尚未提供經驗證的取代權限（B1）"
            ),
        )
        .to_owned(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("context_persistence_unavailable".into()),
        )]),
    }
}

fn effective_json(value: &wefton_cli::cli_context::EffectiveValue) -> serde_json::Value {
    let source = match value.source {
        wefton_cli::cli_context::ContextSource::Flag => "flag",
        wefton_cli::cli_context::ContextSource::Env => "env",
        wefton_cli::cli_context::ContextSource::File => "file",
        wefton_cli::cli_context::ContextSource::None => "none",
    };
    let held = wefton_foundation::redact::held_value_registry();
    let text = value
        .value
        .as_deref()
        .map(|text| wefton_foundation::redact::scrub_secrets(text, &held));
    serde_json::json!({
        "value": text,
        "source": source,
    })
}

fn unknown_flag(subcommand: &str) -> WeftonError {
    let (en, zh) = match subcommand {
        "set" => ("unknown flag for context set", "context set 有未知的選項"),
        "clear" => (
            "unknown flag for context clear",
            "context clear 有未知的選項",
        ),
        _ => ("unknown flag for context show", "context show 有未知的選項"),
    };
    crate::context_defaults::usage_error(wefton_cli::ui_text::pick(en, zh))
}

fn flag_needs_value() -> WeftonError {
    crate::context_defaults::usage_error(wefton_cli::ui_text::pick(
        "flag needs a value",
        "選項需要值",
    ))
}

fn valued_flag(words: &[&str], index: &mut usize, name: &str) -> Result<String, WeftonError> {
    let word = words[*index];
    if let Some(rest) = word.strip_prefix(&format!("--{name}=")) {
        if rest.is_empty() {
            return Err(flag_needs_value());
        }
        return Ok(rest.to_owned());
    }
    *index += 1;
    if *index >= words.len() {
        return Err(flag_needs_value());
    }
    let value = words[*index].to_owned();
    if value.starts_with("--") || value.is_empty() {
        return Err(flag_needs_value());
    }
    Ok(value)
}

fn skip_common(word: &str) -> bool {
    word == "--json" || word == "--data-dir" || word.starts_with("--data-dir=")
}

fn resolve_agent_id(flag: Option<&str>, env: &BTreeMap<String, String>) -> String {
    if let Some(id) = flag {
        return id.to_owned();
    }
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT"] {
        if let Some(value) = env.get(key)
            && !value.is_empty()
        {
            return value.clone();
        }
    }
    if let Some(principal) = env.get("WEFTON_PRINCIPAL")
        && let Some(id) = principal.strip_prefix("agent:")
        && !id.is_empty()
    {
        return id.to_owned();
    }
    "default".to_owned()
}

fn is_reviewer_record(record: &JsonValue) -> bool {
    match record {
        JsonValue::Object(fields) => matches!(
            fields.get("role"),
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer")
        ),
        _ => false,
    }
}

struct PolicyView {
    agent: String,
    policy: String,
    state: String,
    decided_by: String,
    reason: String,
    prior_turn_count: u64,
    prior_task_id: Option<String>,
    last_decision: Option<BTreeMap<String, String>>,
}

fn policy_json(view: &PolicyView) -> serde_json::Value {
    serde_json::json!({
        "agent": view.agent,
        "policy": view.policy,
        "state": view.state,
        "decidedBy": view.decided_by,
        "reason": view.reason,
        "priorTurnCount": view.prior_turn_count,
        "priorTaskId": view.prior_task_id,
        "lastDecision": view.last_decision,
        "hint": null,
        "hintZh": null,
    })
}

fn write_json(out: &mut dyn std::io::Write, value: &serde_json::Value) -> Result<(), WeftonError> {
    writeln!(
        out,
        "{}",
        serde_json::to_string(value).map_err(|error| WeftonError {
            code: ErrorCode::IoError,
            message: error.to_string(),
            details: BTreeMap::new(),
        })?
    )
    .map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: BTreeMap::new(),
    })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn with_policy_services<T>(
    context: &GlobalContext,
    body: impl FnOnce(
        &dyn wefton_state_ports::store::StatePorts,
        &wefton_feature_ports::compose::ServiceHandles,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    crate::n01_session_command::with_services_no_bootstrap(context, None, |set, handles| {
        let (state, _) = crate::n01_session_command::inputs_of(set)?;
        body(state.state.as_ref(), handles.as_ref())
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn with_policy_services<T>(
    context: &GlobalContext,
    body: impl FnOnce(
        &dyn wefton_state_ports::store::StatePorts,
        &wefton_feature_ports::compose::ServiceHandles,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    crate::win_check::win_with_services(context, None, |set, handles| {
        let (state, _) = crate::win_check::win_inputs_of(set)?;
        body(state.state.as_ref(), handles.as_ref())
    })
}

fn decide_for_show(
    state: Option<&dyn wefton_state_ports::store::StatePorts>,
    agent_id: &str,
    task_id: Option<String>,
    flag_policy: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    reviewer: bool,
    prior_task_id: Option<String>,
    dispatched: Option<wefton_contracts::dispatch_directives::DispatchContext>,
) -> Result<PolicyView, WeftonError> {
    use wefton_service::core_context_policy as policy;
    let (turn_count, stored) = match state {
        Some(store) => (
            policy::read_context_state(store, agent_id, &process_env)?.turn_count,
            policy::read_explicit_policy(store, agent_id, &process_env)?,
        ),
        None => (0, None),
    };
    let decision = wefton_sessions::session_command::host_context::decide(
        reviewer,
        flag_policy.or(stored),
        task_id,
        prior_task_id.clone(),
        dispatched,
    );
    Ok(PolicyView {
        agent: agent_id.to_owned(),
        policy: policy::policy_text(&decision.policy).to_owned(),
        state: wefton_sessions::session_command::host_context::state_name(&decision.policy).into(),
        decided_by: decision.decided_by().into(),
        reason: policy::decision_reason_code(&decision.reason).to_owned(),
        prior_turn_count: turn_count,
        prior_task_id,
        last_decision: None,
    })
}

fn store_usable(context: &GlobalContext) -> bool {
    !context.data_dir.as_os_str().is_empty() && context.data_dir.is_dir()
}

fn run_show(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_service::core_context_policy as policy;
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    let mut actor: Option<String> = None;
    let mut project: Option<String> = None;
    let mut agent: Option<String> = None;
    let mut task: Option<String> = None;
    let mut role: Option<String> = None;
    let mut memory_flag = false;
    let mut offset: Option<String> = None;
    let mut max_bytes: Option<String> = None;
    let mut flag_policy: Option<wefton_contracts::proto_vocab::ContextPolicy> = None;
    let mut json_flag = context.json_output;
    let mut index = 2;
    while index < words.len() {
        let word = words[index];
        if word == "--memory" {
            memory_flag = true;
            index += 1;
            continue;
        }
        if skip_common(word) {
            if word == "--json" {
                json_flag = true;
            }
            if word == "--data-dir" {
                index += 1;
            }
            index += 1;
            continue;
        }
        let name = if let Some(stripped) = word.strip_prefix("--") {
            stripped.split('=').next().unwrap_or("")
        } else {
            return Err(unknown_flag("show"));
        };
        if !wefton_feature_ports::commands::flags::find(
            wefton_feature_ports::commands::flags::CONTEXT_SHOW,
            name,
        )
        .is_some_and(|flag| flag.value.is_some())
        {
            return Err(unknown_flag("show"));
        }
        let value = valued_flag(&words, &mut index, name)?;
        match name {
            "actor" => actor = Some(value),
            "project" => project = Some(value),
            "agent" => agent = Some(value),
            "task" => task = Some(value),
            "role" => role = Some(value),
            "offset" => offset = Some(value),
            "max-bytes" => max_bytes = Some(value),
            "context" => {
                flag_policy = Some(
                    policy::parse_policy_text(&value, &process_env)
                        .map_err(|error| crate::context_defaults::usage_error(&error.message))?,
                );
            }
            _ => {}
        }
        index += 1;
    }
    if memory_flag {
        return crate::context_l2::write_memory_l2_page(
            context,
            project.as_deref(),
            offset.as_deref(),
            max_bytes.as_deref(),
            json_flag,
            out,
        );
    }
    if let Some(role) = role.as_deref() {
        if task.is_none() && agent.is_none() && project.is_none() {
            return crate::context_l2::write_role_l2_page(
                role,
                offset.as_deref(),
                max_bytes.as_deref(),
                json_flag,
                out,
            );
        }
        let texts = crate::context_l2::resolve_role_texts(
            context,
            project.as_deref(),
            agent.as_deref(),
            task.as_deref(),
        )?;
        let data_dir = context.data_dir.to_string_lossy();
        return crate::context_l2::write_role_l2_page_for(
            &texts,
            &[
                ("task", task.as_deref()),
                ("agent", agent.as_deref()),
                ("project", project.as_deref()),
                (
                    "data-dir",
                    (context.data_source == "flag").then_some(data_dir.as_ref()),
                ),
            ],
            role,
            offset.as_deref(),
            max_bytes.as_deref(),
            json_flag,
            out,
        );
    }
    if offset.is_some() || max_bytes.is_some() {
        return Err(crate::context_defaults::usage_error(
            wefton_cli::ui_text::pick(
                "--offset and --max-bytes require --role or --memory",
                "--offset 與 --max-bytes 需要搭配 --role 或 --memory",
            ),
        ));
    }
    let saved = if store_usable(context) {
        let boundary = boundary_for(&context.data_dir)?;
        wefton_cli::cli_context::read_context(boundary.as_ref())?
    } else {
        empty_saved()
    };
    let env = captured_env();
    let effective =
        wefton_cli::cli_context::context_show(actor.as_deref(), project.as_deref(), &env, &saved)?;
    let agent_ref = resolve_agent_id(agent.as_deref(), &env);
    let task_id = task;
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    let view = if store_usable(context) {
        with_policy_services(context, |store, handles| {
            let selected = crate::context_defaults::optional_project(project.as_deref(), context);
            let agent_id = stored_agent_id(handles, &agent_ref, selected.as_deref())?;
            use wefton_feature_ports::agents::AgentService as _;
            let seat = handles.get_agent(&agent_id).ok();
            let reviewer = seat.as_ref().is_some_and(is_reviewer_record);
            use wefton_sessions::session_command::host_context;
            let (prior, dispatched, last_decision) = if let Some(JsonValue::Object(fields)) = &seat
                && let Some(JsonValue::String(project)) = fields.get("projectId")
            {
                let scoped = store.project_store(project)?;
                (
                    host_context::conversation_task(scoped, project, &agent_id)?,
                    task_id
                        .as_deref()
                        .map(|task| {
                            host_context::pending_dispatch(scoped, project, &agent_id, task)
                        })
                        .transpose()?
                        .flatten(),
                    host_context::last_decision(scoped, &agent_id)?,
                )
            } else {
                (None, None, None)
            };
            let show_last = task_id.is_none() && flag_policy.is_none();
            let mut view = decide_for_show(
                Some(store),
                &agent_id,
                task_id,
                flag_policy,
                reviewer,
                prior,
                dispatched,
            )?;
            if show_last
                && let Some(last) = &last_decision
                && let (Some(state), Some(reason), Some(source)) =
                    (last.get("state"), last.get("reason"), last.get("decidedBy"))
            {
                view.state.clone_from(state);
                view.reason.clone_from(reason);
                view.decided_by.clone_from(source);
                view.policy = if state == "new" {
                    "fresh".into()
                } else {
                    state.clone()
                };
            }
            view.last_decision = last_decision;
            Ok(view)
        })?
    } else {
        decide_for_show(None, &agent_ref, task_id, flag_policy, false, None, None)?
    };
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    let view = decide_for_show(None, &agent_ref, task_id, flag_policy, false, None, None)?;
    let mut record = serde_json::json!({
        "data_dir": context.data_dir,
        "data_source": context.data_source,
        "actor": effective_json(&effective.actor),
        "project": effective_json(&effective.project),
    });
    if context.data_source == "default"
        && let Some(folder) = wefton_host_state::core_locations::ignored_data_folder()
        && let serde_json::Value::Object(ref mut map) = record
    {
        map.insert("ignored_data_folder".into(), serde_json::json!(folder));
    }
    if let serde_json::Value::Object(ref mut map) = record {
        let policy_value = policy_json(&view);
        if let serde_json::Value::Object(fields) = policy_value {
            map.extend(fields);
        }
    }
    write_json(out, &record)?;
    Ok(ExitCode::Success)
}

fn run_set(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_service::core_context_policy as policy;
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    let mut agent: Option<String> = None;
    let mut project: Option<String> = None;
    let mut flag_policy: Option<wefton_contracts::proto_vocab::ContextPolicy> = None;
    let mut index = 2;
    while index < words.len() {
        let word = words[index];
        if skip_common(word) {
            if word == "--data-dir" {
                index += 1;
            }
            index += 1;
            continue;
        }
        let name = if let Some(stripped) = word.strip_prefix("--") {
            stripped.split('=').next().unwrap_or("")
        } else {
            return Err(unknown_flag("set"));
        };
        if matches!(name, "actor" | "project") {
            let value = valued_flag(&words, &mut index, name)?;
            if name == "project" {
                project = Some(value);
            }
            index += 1;
            continue;
        }
        if !matches!(name, "agent" | "context") {
            return Err(unknown_flag("set"));
        }
        let value = valued_flag(&words, &mut index, name)?;
        match name {
            "agent" => agent = Some(value),
            "context" => {
                flag_policy = Some(
                    policy::parse_policy_text(&value, &process_env)
                        .map_err(|error| crate::context_defaults::usage_error(&error.message))?,
                );
            }
            _ => {}
        }
        index += 1;
    }
    let Some(explicit) = flag_policy else {
        return Err(crate::context_defaults::usage_error(
            wefton_cli::ui_text::pick(
                "usage: wefton context set --context <policy> [--agent <id>]",
                "用法：wefton context set --context <policy> [--agent <id>]",
            ),
        ));
    };
    if !store_usable(context) {
        return Err(persistence_unavailable("set"));
    }
    let env = captured_env();
    let agent_id = resolve_agent_id(agent.as_deref(), &env);
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    let agent_id = with_policy_services(context, |store, handles| {
        let selected = crate::context_defaults::optional_project(project.as_deref(), context);
        let id = stored_agent_id(handles, &agent_id, selected.as_deref())?;
        policy::write_explicit_policy(store, &id, Some(&explicit), &process_env)?;
        Ok(id)
    })?;
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    {
        let _ = (&agent_id, &project, &explicit);
        return Err(persistence_unavailable("set"));
    }
    write_json(
        out,
        &serde_json::json!({
            "agent": agent_id,
            "explicit": policy::policy_text(&explicit),
        }),
    )?;
    Ok(ExitCode::Success)
}

fn run_clear(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_service::core_context_policy as policy;
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    let mut agent: Option<String> = None;
    let mut project: Option<String> = None;
    let mut index = 2;
    while index < words.len() {
        let word = words[index];
        if skip_common(word) {
            if word == "--data-dir" {
                index += 1;
            }
            index += 1;
            continue;
        }
        let name = if let Some(stripped) = word.strip_prefix("--") {
            stripped.split('=').next().unwrap_or("")
        } else {
            return Err(unknown_flag("clear"));
        };
        if !matches!(name, "agent" | "project") {
            return Err(unknown_flag("clear"));
        }
        let value = valued_flag(&words, &mut index, name)?;
        if name == "project" {
            project = Some(value);
        } else {
            agent = Some(value);
        }
        index += 1;
    }
    let env = captured_env();
    let agent_id = resolve_agent_id(agent.as_deref(), &env);
    if !store_usable(context) {
        return Err(crate::context_defaults::missing_data_dir());
    }
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    let agent_id = with_policy_services(context, |store, handles| {
        let selected = crate::context_defaults::optional_project(project.as_deref(), context);
        let id = stored_agent_id(handles, &agent_id, selected.as_deref())?;
        policy::write_explicit_policy(store, &id, None, &process_env)?;
        Ok(id)
    })?;
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    {
        let _ = (&agent_id, &project);
        return Err(persistence_unavailable("clear"));
    }
    write_json(
        out,
        &serde_json::json!({
            "agent": agent_id,
            "explicit": serde_json::Value::Null,
        }),
    )?;
    Ok(ExitCode::Success)
}

pub fn run_context(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let subcommand = argv.get(1).map(String::as_str).unwrap_or("");
    if !matches!(subcommand, "set" | "show" | "clear") {
        return Err(crate::context_defaults::usage_error(
            wefton_cli::ui_text::pick("unknown or missing subcommand", "不明的子命令或缺少子命令"),
        ));
    }
    match subcommand {
        "show" => run_show(argv, context, out),
        "set" => run_set(argv, context, out),
        _ => run_clear(argv, context, out),
    }
}

/// Resolve only the seat for the context display's turn count. The host
/// chooses continuity once it has the request message and stored session.
pub(crate) fn session_context_agent(
    argv: &[String],
    project: Option<&str>,
    handles: &wefton_feature_ports::compose::ServiceHandles,
) -> Option<String> {
    if argv.first().map(String::as_str) != Some("session") {
        return None;
    }
    let wefton_sessions::session_command::ParsedSessionCommand::Run(options) =
        wefton_sessions::session_command::parse_session_command(&argv[1..]).ok()?
    else {
        return None;
    };
    let project = options.project.as_deref().or(project);
    Some(stored_agent_id(handles, &options.agent, project).unwrap_or(options.agent))
}

/// Record a planned turn after the session run was admitted. The prior
/// state is re-read here so the increment applies to the latest stored
/// value rather than the pre-collection snapshot.
pub(crate) fn record_session_context_turn(
    state: &dyn wefton_state_ports::store::StatePorts,
    agent: &str,
) -> Result<(), WeftonError> {
    use wefton_service::core_context_policy as policy;
    let prior = policy::read_context_state(state, agent, &process_env)?;
    let recorded = wefton_session_rules::context::PriorContext {
        task_id: None,
        turn_count: prior.turn_count.saturating_add(1),
        topic_closed: false,
    };
    policy::write_context_state(state, agent, &recorded, &process_env)
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn resource_dispatch(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_contracts::stall_zero::ResourceKind;
    let action = match argv.get(1..).unwrap_or_default() {
        [require, resource] if require == "require" && resource == "windows-build" => None,
        [require, resource, flag, code]
            if require == "require"
                && resource == "windows-build"
                && flag == "--action"
                && !code.is_empty()
                && !code.starts_with('-') =>
        {
            Some(code.as_str())
        }
        _ => {
            return Err(crate::context_defaults::usage_error(
                "usage: wefton resource require windows-build [--action CODE]",
            ));
        }
    };
    #[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
    if let Some(require) = crate::app_entry::resource_command::REQUIRE {
        return require(ResourceKind::WindowsBuild, action, out);
    }
    let _ = (ResourceKind::WindowsBuild, action, out);
    Err(wefton_feature_ports::stall_zero::unavailable())
}

include!("context_command_tests.rs");
