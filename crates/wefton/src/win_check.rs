use wefton_cli::cli_output::ExitCode;
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeStatus, ClockEvidence,
    PlatformDeadline, PlatformScope,
};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

mod agent_state;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use agent_state::win_bilingual;
pub(crate) use agent_state::{
    agent_refusal, win_agent_ask, win_agent_resume, win_agent_retire, win_agent_set_model,
    win_agent_spawn,
};
pub(crate) mod first_run;
#[cfg(windows)]
pub(crate) use first_run::{RuntimeCheck, runtime_checks, runtime_json};

use wefton_feature_ports::commands::catalog::{self, GroupSpec, WindowsRoute};

pub static ALL_GROUPS: std::sync::LazyLock<Vec<&str>> =
    std::sync::LazyLock::new(|| windows_groups(|spec| spec.windows_listed));

pub static LIFTED_GROUPS: std::sync::LazyLock<Vec<&str>> =
    std::sync::LazyLock::new(|| windows_groups(|spec| spec.windows == WindowsRoute::ProbeCheck));

pub static STATE_GROUPS: std::sync::LazyLock<Vec<&str>> =
    std::sync::LazyLock::new(|| windows_groups(|spec| spec.windows == WindowsRoute::StateRoute));

pub const USAGE_GROUP: &str = "usage";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerTarget {
    Native,
    WinProbeCheck,
    WinStateRoute,
    WinTurnsRefused,
    WinReviewRefused,

    EffectFree,
    LinuxOnly,
}

pub fn handler_target(os: &str, group: &str) -> HandlerTarget {
    match catalog::group(group).map(|spec| spec.windows) {
        _ if os == "linux" => HandlerTarget::Native,
        Some(WindowsRoute::Native) => HandlerTarget::Native,
        Some(WindowsRoute::NativeOnWindows) if os == "windows" => HandlerTarget::Native,
        Some(WindowsRoute::ProbeCheck) => HandlerTarget::WinProbeCheck,
        Some(WindowsRoute::StateRoute) => HandlerTarget::WinStateRoute,
        Some(WindowsRoute::EffectFree) => HandlerTarget::EffectFree,
        _ => HandlerTarget::LinuxOnly,
    }
}

fn windows_groups(pick: impl Fn(&GroupSpec) -> bool) -> Vec<&'static str> {
    catalog::GROUPS
        .iter()
        .filter(|spec| pick(spec))
        .map(|spec| spec.group)
        .collect()
}

pub const SESSION_GROUP: &str = "session";
pub const RUNNER_GROUP: &str = "runner";
pub const REVIEW_GROUP: &str = "review";
pub const AGENT_GROUP: &str = "agent";
pub const PROJECT_GROUP: &str = "project";
pub const STATUS_GROUP: &str = "status";

pub fn is_session_run(argv: &[String]) -> bool {
    argv.get(1).map(String::as_str) == Some("run")
}

fn windows_state_route(group: &str, argv: &[String]) -> bool {
    argv.get(1)
        .and_then(|word| catalog::route(&format!("{group} {word}")))
        .is_some_and(|route| route.windows_state)
}

/// `runner run --once` and `runner status` are served on Windows.
pub(crate) fn is_runner_served(argv: &[String]) -> bool {
    windows_state_route(RUNNER_GROUP, argv)
}

pub(crate) fn is_review_form(argv: &[String]) -> bool {
    matches!(
        argv.get(1).map(String::as_str),
        Some("assign") | Some("record") | Some("verify")
    )
}

pub(crate) fn is_agent_state_route(argv: &[String]) -> bool {
    windows_state_route(AGENT_GROUP, argv)
}

pub(crate) fn is_project_state_route(argv: &[String]) -> bool {
    windows_state_route(PROJECT_GROUP, argv)
}

pub(crate) fn status_allows_full(argv: &[String]) -> bool {
    let mut rest: Vec<&str> = Vec::new();
    let mut items = argv.get(1..).unwrap_or_default().iter();
    while let Some(arg) = items.next() {
        if arg == "--data-dir" {
            items.next();
        } else if !arg.starts_with("--data-dir=") {
            rest.push(arg.as_str());
        }
    }
    use wefton_feature_ports::commands::flags::{STATUS, find};
    rest.iter().all(|word| {
        word.strip_prefix("--")
            .and_then(|name| find(STATUS, name))
            .is_some_and(|flag| flag.value.is_none())
    }) && !(rest.contains(&"--json") && rest.contains(&"--human"))
}

pub fn is_windows_manual_review(os: &str, argv: &[String]) -> bool {
    matches!(os, "windows" | "win32")
        && argv.first().is_some_and(|group| group == "review")
        && matches!(
            argv.get(1).map(String::as_str),
            Some("integrate" | "assign" | "bisect" | "promote" | "record" | "verify")
        )
}

pub fn handler_target_for_argv(os: &str, group: &str, argv: &[String]) -> HandlerTarget {
    if handler_target(os, group) == HandlerTarget::Native
        || (group == "review" && is_windows_manual_review(os, argv))
    {
        return HandlerTarget::Native;
    }
    if group == STATUS_GROUP {
        return if status_allows_full(argv) {
            HandlerTarget::WinStateRoute
        } else {
            HandlerTarget::LinuxOnly
        };
    }
    if group == PROJECT_GROUP {
        return if is_project_state_route(argv) {
            HandlerTarget::WinStateRoute
        } else {
            HandlerTarget::LinuxOnly
        };
    }
    if group == AGENT_GROUP {
        if is_agent_state_route(argv) {
            return HandlerTarget::WinStateRoute;
        }
        return HandlerTarget::LinuxOnly;
    }
    if LIFTED_GROUPS.contains(&group) && gate_allows_probe(group, argv) {
        return HandlerTarget::WinProbeCheck;
    }
    if group == SESSION_GROUP
        && matches!(os, "windows" | "win32")
        && crate::commands::session::is_recovery(argv)
    {
        return HandlerTarget::WinStateRoute;
    }
    if group == SESSION_GROUP && is_session_run(argv) {
        return HandlerTarget::WinTurnsRefused;
    }
    if group == RUNNER_GROUP && is_runner_served(argv) {
        return HandlerTarget::WinStateRoute;
    }
    if group == REVIEW_GROUP && is_review_form(argv) {
        return HandlerTarget::WinReviewRefused;
    }
    if group == USAGE_GROUP {
        return HandlerTarget::EffectFree;
    }
    HandlerTarget::LinuxOnly
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use crate::commands::session::session_windows::windows_session_options;

mod admission;
mod fetch;

/// The Linux sign-in flags of `setup`. Windows takes a Codex sign-in from `wefton login codex`
/// into its own login folder and never reads these, so setup refuses them there instead of
/// dropping them.
const LINUX_LOGIN_FLAGS: [&str; 3] = ["--login-volume", "--login-file", "--login-not-before"];

fn has_linux_login_flag(argv: &[String]) -> bool {
    argv.iter().skip(1).any(|word| {
        LINUX_LOGIN_FLAGS.iter().any(|flag| {
            word.strip_prefix(flag)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
        })
    })
}

fn login_flags_refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "on Windows, setup does not take a sign-in from --login-volume, --login-file or --login-not-before: run the same setup command without them, then sign in to Codex with `wefton login codex` / 在 Windows 上，setup 不從 --login-volume、--login-file 或 --login-not-before 取得登入：請移除這些旗標後再執行同一個 setup 指令，然後以 `wefton login codex` 登入 Codex".into(),
        details: Default::default(),
    }
}

pub fn setup_check(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if effect_operation(argv) {
        let flags = crate::n01_commands::shared::Flags::parse_declared(
            &argv[1..],
            wefton_feature_ports::commands::flags::SETUP,
        )?;
        return crate::app_entry::setup_sandbox_init::effect_operation(context, &flags, out);
    }
    if argv.get(1).map(String::as_str) == Some("fetch") {
        return fetch::run(argv, context, out);
    }
    let Some(mut args) =
        crate::app_entry::setup_one_answer::without_variant(&argv[1..], context, out)?
    else {
        return Ok(ExitCode::Success);
    };
    args.insert(0, "setup".to_owned());
    let argv = args.as_slice();
    if has_linux_login_flag(argv) {
        return Err(login_flags_refusal());
    }
    let (selected, _) = crate::app_entry::host_probe::split_runtime_filter(argv)?;
    let consent = crate::app_entry::paid_models::stored_consent(&context.data_dir);
    if selected.as_ref().is_some_and(|runtime| {
        let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
        !crate::app_entry::paid_models::runtime_allowed(&id, consent)
    }) {
        use crate::app_entry::paid_models::{PI_CONSENT_MESSAGE, PI_CONSENT_REASON};
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: PI_CONSENT_MESSAGE.into(),
            details: [("reason".into(), JsonValue::String(PI_CONSENT_REASON.into()))].into(),
        });
    }
    if argv
        .iter()
        .any(|word| word == "--runtime-binary" || word.starts_with("--runtime-binary="))
    {
        if selected.is_none() {
            return Err(win_usage("--runtime-binary requires --runtime"));
        }
        return admission::run(argv, context, out, consent);
    }
    if argv
        .iter()
        .any(|arg| arg == "--runtime" || arg.starts_with("--runtime="))
    {
        let mut request = vec!["setup".to_owned(), "fetch".to_owned()];
        request.extend(
            argv.iter()
                .skip(1)
                .filter(|arg| arg.as_str() != "--no-project")
                .map(|arg| {
                    if arg == "--machine" {
                        "--json".to_owned()
                    } else {
                        arg.clone()
                    }
                }),
        );
        return fetch::run(&request, context, out);
    }
    win_probe_command("setup", argv, context, out)
}

pub(crate) fn win_admission_state(
    root: &std::path::Path,
) -> Result<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>, WeftonError> {
    use std::sync::Arc;
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![])?;
    Ok(Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    )))
}

pub(crate) fn ready_inventory(root: &std::path::Path) -> Vec<JsonValue> {
    let Ok(state) = win_admission_state(root) else {
        return Vec::new();
    };
    let Ok(entries) = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
    else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|entry| {
            JsonValue::Object(
                [
                    ("runtime".to_string(), JsonValue::String(entry.id.clone())),
                    (
                        "state".to_string(),
                        JsonValue::String(format!("{:?}", entry.state)),
                    ),
                    (
                        "version".to_string(),
                        JsonValue::String(entry.plugin_version.clone()),
                    ),
                    (
                        "binaryHash".to_string(),
                        JsonValue::String(entry.digest.clone()),
                    ),
                ]
                .into(),
            )
        })
        .collect()
}

/// Like the Linux setup's models step: an admitted runtime gets its model catalog for spawn.
fn win_sync_models(
    context: &GlobalContext,
    actor: &str,
) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
    win_with_services(context, None, |_, handles| {
        let request = wefton_feature_ports::models::SyncRequest {
            project_id: String::new(),
            actor: actor.to_owned(),
            apply: true,
            dry_run: false,
            now: std::time::SystemTime::now(),
            mark_reminded: false,
            verbose: false,
            automatic_trigger: None,
            per_runtime_discovery: false,
        };
        win_models_of(handles)?.sync(&request)
    })
}

fn win_models_line(
    synced: Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError>,
) -> (String, bool) {
    use wefton_foundation::core_error::JsonNumber;
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let mut fields: std::collections::BTreeMap<String, JsonValue> =
        [("part".to_string(), JsonValue::String("models".into()))].into();
    let ok = match synced {
        Ok(summary) => {
            fields.insert("applied".into(), JsonValue::Bool(summary.applied));
            fields.insert("added".into(), number(summary.counts.added));
            fields.insert("updated".into(), number(summary.counts.updated));
            fields.insert("unchanged".into(), number(summary.counts.unchanged));
            fields.insert("failed".into(), number(summary.counts.failed));
            match summary.error {
                Some(error) => {
                    fields.insert("error".into(), JsonValue::String(error));
                    false
                }
                None => true,
            }
        }
        Err(error) => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(value)) => value.clone(),
                _ => "models_sync_failed".into(),
            };
            fields.insert("reason".into(), JsonValue::String(reason));
            fields.insert("error".into(), JsonValue::String(error.message));
            false
        }
    };
    let (en, zh) = if ok {
        ("model catalog synced", "模型目錄已同步")
    } else {
        (
            "model catalog sync failed; agent spawn cannot pick a model until setup runs again",
            "模型目錄同步失敗；重新執行 setup 之前，agent spawn 無法選擇模型",
        )
    };
    fields.insert("message".into(), JsonValue::String(en.into()));
    fields.insert("messageZh".into(), JsonValue::String(zh.into()));
    fields.insert("ok".into(), JsonValue::Bool(ok));
    (
        wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(fields)),
        ok,
    )
}

pub use crate::commands::status::status_windows::status_check;

pub use crate::commands::session::session_windows::session_run_check;

pub use crate::commands::runner::runner_windows::runner_route;

pub use crate::commands::review::review_windows::review_route;

pub use crate::commands::project::project_windows::project_route;

pub use crate::commands::agent::agent_windows::agent_route;

pub(crate) fn turns_unavailable(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.into(),
        details: [(
            "reason".into(),
            JsonValue::String("windows_turns_not_available".into()),
        )]
        .into(),
    }
}

fn effect_operation(argv: &[String]) -> bool {
    let is_effect = |op: &str| matches!(op, "suspend-effects" | "resume-effects");
    argv.windows(2)
        .any(|pair| pair[0] == "--operation" && is_effect(&pair[1]))
        || argv
            .iter()
            .any(|arg| arg.strip_prefix("--operation=").is_some_and(is_effect))
}

fn gate_allows_probe(group: &str, argv: &[String]) -> bool {
    let mut rest: Vec<String> = Vec::new();
    let mut items = argv.get(1..).unwrap_or_default().iter();
    while let Some(arg) = items.next() {
        if arg == "--data-dir" {
            items.next();
        } else if !arg.starts_with("--data-dir=") {
            rest.push(arg.to_string());
        }
    }
    if rest.iter().any(|word| word == "--confirm-unsigned-runtime") {
        return false;
    }
    match group {
        "status" => rest.iter().all(|word| word == "--json"),
        "setup" => {
            let mut words = rest.iter();
            while let Some(word) = words.next() {
                let (flag, inline) = match word.split_once('=') {
                    Some((flag, _)) if flag.starts_with("--") => (flag, true),
                    _ => (word.as_str(), false),
                };
                match flag {
                    "--json" | "--machine" if !inline => {}
                    "--operation" if effect_operation(argv) => {
                        if !inline {
                            words.next();
                        }
                    }
                    "--runtime-binary" | "--runtime" | "--runtime-list-file" | "--actor" => {
                        if !inline && words.next().is_none() {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            true
        }
        "session" => is_session_run(argv),
        _ => false,
    }
}

fn status_version_info() -> Result<wefton_cli::cli_version_status::VersionInfo, WeftonError> {
    crate::build_identity::version_info(&[])
}

fn status_version_json() -> Result<JsonValue, WeftonError> {
    let info = status_version_info()?;
    let mut version = vec![("version".to_string(), JsonValue::String(info.version))];
    if let Some(git) = info.git {
        version.push((
            "git".to_string(),
            JsonValue::Object(
                [
                    ("describe".to_string(), JsonValue::String(git.describe)),
                    ("commit".to_string(), JsonValue::String(git.commit)),
                ]
                .into(),
            ),
        ));
    }
    if let Some(archive) = info.source_archive {
        let mut fields = vec![
            ("commit".to_string(), JsonValue::String(archive.commit)),
            ("date".to_string(), JsonValue::String(archive.date)),
        ];
        if let Some(tag) = archive.tag {
            fields.insert(1, ("tag".to_string(), JsonValue::String(tag)));
        }
        version.push((
            "sourceArchive".to_string(),
            JsonValue::Object(fields.into_iter().collect()),
        ));
    }
    if let Some(note) = info.note {
        version.push(("note".to_string(), JsonValue::String(note)));
    }
    let (built_in, engine) = match info.browser {
        Some(engine) => (true, JsonValue::String(engine)),
        None => (false, JsonValue::Null),
    };
    version.push((
        "browser".to_string(),
        JsonValue::Object(
            [
                ("builtIn".to_string(), JsonValue::Bool(built_in)),
                ("engine".to_string(), engine),
            ]
            .into(),
        ),
    ));
    version.push((
        "listSequence".to_string(),
        info.list_sequence.map_or(JsonValue::Null, |sequence| {
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                sequence,
            ))
        }),
    ));
    Ok(JsonValue::Object(version.into_iter().collect()))
}

fn win_probe_command(
    group: &str,
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if !gate_allows_probe(group, argv) {
        return crate::n01_commands::linux_only(argv, context, out);
    }
    use wefton_isolation_backends::win_launch::WindowsMxcBackend;
    use wefton_isolation_backends::win_probe_launch::{
        BACKEND_ID, WinLaunchCapability, win_launch_probe_bound_ms,
    };
    let os = if context.platform.is_empty() {
        std::env::consts::OS.to_string()
    } else {
        context.platform.clone()
    };
    let request = BackendProbeRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: format!("w1-{group}-probe"),
        scope: PlatformScope {
            os,
            user_identity: context
                .actor
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            data_dir_identity: context.data_dir.to_string_lossy().into_owned(),
            project_id: context.project.clone(),
        },
        reason_code: "probe".to_string(),
        required_capabilities: [
            WinLaunchCapability::AppContainer,
            WinLaunchCapability::JobObjects,
            WinLaunchCapability::Junctions,
        ]
        .iter()
        .map(|capability| capability.name().to_string())
        .collect(),
        integration_identity: BackendIntegrationIdentity {
            backend_id: BACKEND_ID.to_string(),
            sdk_or_helper_version: "unknown".to_string(),
            policy_contract_version: "1.0".to_string(),
        },
        deadline: PlatformDeadline {
            operation_id: "w1-probe".to_string(),
            phase: "probe".to_string(),
            remaining_ms: win_launch_probe_bound_ms(),
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "none".to_string(),
    };
    let result = WindowsMxcBackend.probe(&request)?;
    let mut fields = vec![
        (
            "backend".to_string(),
            JsonValue::String(result.backend_id.clone()),
        ),
        (
            "status".to_string(),
            JsonValue::String(format!("{:?}", result.status)),
        ),
        (
            "capabilities".to_string(),
            JsonValue::Array(
                result
                    .capabilities
                    .iter()
                    .map(|entry| {
                        JsonValue::Object(
                            [
                                ("name".to_string(), JsonValue::String(entry.name.clone())),
                                (
                                    "level".to_string(),
                                    JsonValue::String(format!("{:?}", entry.level)),
                                ),
                                (
                                    "evidence_ref".to_string(),
                                    JsonValue::String(entry.evidence_ref.clone()),
                                ),
                            ]
                            .into(),
                        )
                    })
                    .collect(),
            ),
        ),
        (
            "fix_keys".to_string(),
            JsonValue::Array(
                result
                    .fix_keys
                    .iter()
                    .map(|key| JsonValue::String(key.clone()))
                    .collect(),
            ),
        ),
    ];
    if group == "status" {
        fields.push(("version".to_string(), status_version_json()?));
        fields.push((
            "data_dir_missing".to_string(),
            JsonValue::Bool(!context.data_dir.is_dir()),
        ));
    }
    if group == "setup" {
        let supported = result.status == BackendProbeStatus::Supported;
        let probe = (result.backend_id.as_str(), supported, &result.fix_keys[..]);
        return first_run::finish(argv, context, fields, probe, out);
    }
    let line = JsonValue::Object(fields.into_iter().collect());
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&line)
    )
    .map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(if result.status == BackendProbeStatus::Supported {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

pub(crate) fn win_failure(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(crate) fn win_usage(message: &str) -> WeftonError {
    win_failure(ErrorCode::InvalidInput, message, "usage_error")
}

fn win_io(error: std::io::Error) -> WeftonError {
    win_failure(ErrorCode::IoError, &error.to_string(), "io_error")
}

fn win_text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

pub(crate) fn win_line(
    out: &mut dyn std::io::Write,
    fields: Vec<(&str, JsonValue)>,
) -> Result<(), WeftonError> {
    let object = JsonValue::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    );
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&object)
    )
    .map_err(win_io)
}

struct WinFlags {
    words: Vec<String>,
    pairs: Vec<(String, String)>,
    switches: Vec<String>,
}

impl WinFlags {
    fn parse_with(
        args: &[String],
        takes_value: impl Fn(&str) -> Option<bool>,
    ) -> Result<Self, WeftonError> {
        let mut flags = WinFlags {
            words: Vec::new(),
            pairs: Vec::new(),
            switches: Vec::new(),
        };
        let mut items = args.iter();
        while let Some(arg) = items.next() {
            let Some(name) = arg.strip_prefix("--") else {
                flags.words.push(arg.clone());
                continue;
            };
            if name.starts_with("data-dir=") {
                continue;
            }
            if name == "json" {
                flags.switches.push(name.to_owned());
                continue;
            }
            if name == "data-dir" {
                items.next();
                continue;
            }
            let kind = takes_value(name);
            if kind == Some(false) {
                flags.switches.push(name.to_owned());
            } else if kind == Some(true) {
                match items.next() {
                    Some(value) if !value.starts_with("--") && !value.is_empty() => {
                        flags.pairs.push((name.to_owned(), value.clone()));
                    }
                    _ => return Err(win_usage(&format!("flag needs a value: --{name}"))),
                }
            } else {
                return Err(win_usage(&format!(
                    "unknown flag: --{name} / 未知旗標：--{name}"
                )));
            }
        }
        Ok(flags)
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|seen| seen == name)
    }
}

pub(crate) fn win_scoped(
    args: &[String],
    context: &GlobalContext,
) -> Result<(Option<String>, GlobalContext), WeftonError> {
    let flag = crate::context_defaults::last_flag(args, "--project");
    let project = crate::context_defaults::project_or_tie(flag, context)?;
    let mut scoped = context.clone();
    scoped.project.clone_from(&project);
    Ok((project, scoped))
}

fn win_closing_deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "installed-command".into(),
        phase: "close".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}

fn win_ensure_directory(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::{EntryKind, LeaseOptions};
    match boundary.stat(relative)? {
        Some(identity) => {
            if identity.kind != EntryKind::Directory {
                return Err(win_failure(
                    ErrorCode::Forbidden,
                    "bootstrap path is not a directory",
                    "EUNSAFE",
                ));
            }
            let pinned = boundary.lease(
                relative,
                &LeaseOptions {
                    allow_missing: false,
                    directory: true,
                },
            )?;
            pinned.check()?;
            pinned.close()
        }
        None => {
            let owned = boundary.create_directory(relative)?;
            if owned.identity().kind != EntryKind::Directory {
                return Err(win_failure(
                    ErrorCode::Forbidden,
                    "bootstrap path is not a directory",
                    "EUNSAFE",
                ));
            }
            Ok(())
        }
    }
}

include!("win_check_services.rs");
