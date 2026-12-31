//! Windows first run initializes the data directory. Only programs already
//! registered or downloaded into that directory belong to this setup.

use std::path::{Path, PathBuf};

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

struct DataDirStep {
    created: bool,
    reason: Option<&'static str>,
    detail: Option<String>,
    unsafe_folder: Option<UnsafeFolder>,
}

/// A data folder refused because another account can change it, or a folder above it.
struct UnsafeFolder {
    folder: String,
    sid: Option<String>,
    account: Option<String>,
    rights: Option<String>,
    /// What failed and what to do, in English and Traditional Chinese.
    message: (String, String),
    /// A folder that passes the same check, when one can be recommended.
    recommended: Option<PathBuf>,
    /// The pointer file that set the refused folder, when it did.
    set_by: Option<PathBuf>,
}

/// Names the refused folder, the account and its rights, and what to do: a recommended folder
/// only when it passes the same check (`would_refuse`), otherwise how to choose one.
fn unsafe_folder(
    context: &GlobalContext,
    refused: &wefton_host_state::data_root::RefusedFolder,
) -> UnsafeFolder {
    use wefton_host_state::data_root;
    use wefton_host_state::folder_access::{
        CHOOSE_PRIVATE_FOLDER, FolderRefusal, pointer_note, refusal_text, rights_words, sid_text,
    };
    let account = data_root::refusal_account_name(refused);
    let (what_en, what_zh) = refusal_text(&refused.folder, &refused.refusal, account.as_deref());
    let recommended = data_root::recommended_data_dir(&context.data_dir);
    let (fix_en, fix_zh) = match &recommended {
        Some(path) => {
            let setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("data-dir", path.to_string_lossy());
            (
                format!(
                    "use a data folder under your user profile that only you can change, such as {}: {setup}",
                    path.display()
                ),
                format!(
                    "請改用使用者設定檔下只有您能變更的資料夾，例如 {}：{setup}",
                    path.display()
                ),
            )
        }
        None => (
            CHOOSE_PRIVATE_FOLDER.0.to_owned(),
            CHOOSE_PRIVATE_FOLDER.1.to_owned(),
        ),
    };
    let set_by =
        (context.data_source == "pointer").then(wefton_host_state::core_locations::pointer_file);
    let (source_en, source_zh) = set_by
        .as_deref()
        .map_or((String::new(), String::new()), |file| {
            let (en, zh) = pointer_note(file);
            (format!("{en}; "), format!("{zh}；"))
        });
    let (sid, rights) = match &refused.refusal {
        FolderRefusal::Grant { sid, rights } => {
            (sid_text(sid), Some(rights_words(*rights).0.join(", ")))
        }
        FolderRefusal::Owner { sid } => (sid_text(sid), None),
        _ => (None, None),
    };
    UnsafeFolder {
        folder: refused.folder.display().to_string(),
        sid,
        account,
        rights,
        message: (
            format!("{what_en}; {source_en}{fix_en}"),
            format!("{what_zh}；{source_zh}{fix_zh}"),
        ),
        recommended,
        set_by,
    }
}

fn data_dir_step(context: &GlobalContext) -> DataDirStep {
    let path = &context.data_dir;
    let refused = |created: bool, reason: &'static str, detail: Option<String>| DataDirStep {
        created,
        reason: Some(reason),
        detail,
        unsafe_folder: None,
    };
    if !cfg!(windows) {
        return refused(false, "windows_only", None);
    }
    if path.as_os_str().is_empty() {
        return refused(false, "data_dir_missing", None);
    }
    if !path.is_absolute() {
        return refused(false, "data_dir_not_absolute", None);
    }
    let created = match wefton_host_state::data_root::create_data_root(path) {
        Ok(created) => created,
        Err(error) => return refused(false, "data_dir_create_failed", Some(error.message)),
    };
    match super::win_with_services(context, None, |_, _| Ok(())) {
        Ok(()) => DataDirStep {
            created,
            reason: None,
            detail: None,
            unsafe_folder: None,
        },
        Err(error) => match wefton_host_state::data_root::refused_folder(path) {
            Some(folder) => {
                let unsafe_folder = unsafe_folder(context, &folder);
                DataDirStep {
                    created,
                    reason: Some("data_dir_folder_unsafe"),
                    detail: Some(unsafe_folder.folder.clone()),
                    unsafe_folder: Some(unsafe_folder),
                }
            }
            None => refused(created, "data_dir_refused", Some(error.message)),
        },
    }
}

/// The project sandbox config Windows `project open` records into each project's launch policy
/// (`current_policy_sandbox_missing` refuses every session without it). Kept when present.
const WINDOWS_SANDBOX: &str =
    "{\"kind\":\"container\",\"runtime\":\"windows-mxc\",\"backend\":\"windows-mxc\",\"network\":\"full\"}
";

fn sandbox_config_step(data_dir: &Path) -> Result<&'static str, String> {
    use std::io::Write as _;
    let path = data_dir.join("sandbox.json");
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => file
            .write_all(WINDOWS_SANDBOX.as_bytes())
            .and_then(|()| file.sync_all())
            .map(|()| "created")
            .map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok("kept"),
        Err(error) => Err(error.to_string()),
    }
}

fn data_dir_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "windows_only" => (
            "this first run is for Windows",
            "此首次設定僅適用於 Windows",
        ),
        "data_dir_missing" => ("no data directory was given", "未指定資料目錄"),
        "data_dir_not_absolute" => (
            "the data directory must be an absolute path",
            "資料目錄必須是絕對路徑",
        ),
        "data_dir_create_failed" => (
            "the data directory could not be created",
            "無法建立資料目錄",
        ),
        "data_dir_folder_unsafe" => (
            "another account can delete, rename or re-permission this folder; choose a data folder under your user profile that only you can change",
            "其他帳號可以刪除、重新命名或變更此資料夾的權限；請選擇使用者設定檔下只有您能變更的資料夾",
        ),
        _ => ("the data directory was refused", "資料目錄遭拒絕"),
    }
}

/// Setup step 4 (WIN-RESTRICTED-TOKEN-SPEC 5.1): git resolved and the launch PATH written to
/// `control\launch-env.json`. Reported, not fatal here: a launch refuses `git_missing` itself.
struct LaunchEnvStep {
    git: Option<String>,
    reason: Option<String>,
    message: Option<(String, String)>,
}

fn launch_env_step(context: &GlobalContext) -> LaunchEnvStep {
    use wefton_isolation_backends::win_launch_env::{reason_text, setup_launch_env};
    match setup_launch_env(&context.data_dir, None) {
        Ok((_, record)) if record.git_cmd_dir.is_none() => {
            let (en, zh) = reason_text("git_missing");
            LaunchEnvStep {
                git: None,
                reason: Some("git_missing".into()),
                message: Some((en.into(), zh.into())),
            }
        }
        Ok((_, record)) => LaunchEnvStep {
            git: record.git_cmd_dir,
            reason: None,
            message: None,
        },
        Err(error) => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.clone(),
                _ => "launch_env_failed".into(),
            };
            let zh = match error.details.get("message_zh_tw") {
                Some(JsonValue::String(zh)) => zh.clone(),
                _ => "無法寫入啟動環境".into(),
            };
            LaunchEnvStep {
                git: None,
                reason: Some(reason),
                message: Some((error.message, zh)),
            }
        }
    }
}

fn launch_env_json(step: &LaunchEnvStep) -> JsonValue {
    object(vec![
        ("ready", JsonValue::Bool(step.reason.is_none())),
        ("gitCmdDir", optional(step.git.as_deref())),
        ("reason", optional(step.reason.as_deref())),
        (
            "message",
            optional(step.message.as_ref().map(|(en, _)| en.as_str())),
        ),
        (
            "message_zh_tw",
            optional(step.message.as_ref().map(|(_, zh)| zh.as_str())),
        ),
    ])
}

pub(crate) struct RuntimeCheck {
    pub(crate) id: &'static str,
    path: Option<PathBuf>,
    signed_in: bool,
    key_set: Option<bool>,
}

impl RuntimeCheck {
    pub(crate) fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.path.is_none() {
            missing.push("install");
        }
        match self.key_set {
            Some(false) => missing.push("META_API_KEY"),
            None if !self.signed_in => missing.push("login"),
            _ => {}
        }
        missing
    }

    #[cfg(windows)]
    pub(crate) fn missing_text(&self, item: &str) -> (&'static str, &'static str) {
        match (self.id, item) {
            (_, "install") => ("Wefton’s copy is missing.", "找不到 Wefton 的副本。"),
            (_, "login") => (
                "not signed in: run `wefton login codex` in your own terminal",
                "尚未登入：請在您自己的終端機執行 `wefton login codex`",
            ),
            _ => (
                "META_API_KEY is not set: wefton runs Muse on Windows with this key, not with the Muse CLI login",
                "未設定 META_API_KEY：wefton 在 Windows 上以此金鑰執行 Muse，而非 Muse CLI 的登入",
            ),
        }
    }

    #[cfg(windows)]
    pub(crate) fn missing_fix(&self, item: &str) -> (&'static str, &'static str) {
        match (self.id, item) {
            ("openai.codex", "install") => (
                "Run `wefton setup fetch --runtime openai.codex`.",
                "請執行 `wefton setup fetch --runtime openai.codex`。",
            ),
            (_, "install") => (
                "Run `wefton setup fetch --runtime meta.muse`.",
                "請執行 `wefton setup fetch --runtime meta.muse`。",
            ),
            (_, "login") => (
                "Sign in with `wefton login codex` in your own terminal, then rerun `wefton doctor`.",
                "請在您自己的終端機執行 `wefton login codex` 登入，再重新執行 `wefton doctor`。",
            ),
            _ => (
                "Set META_API_KEY in your user environment, then rerun `wefton doctor`.",
                "請在使用者環境中設定 META_API_KEY，再重新執行 `wefton doctor`。",
            ),
        }
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn has_login_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// No launcher or personal installation is consulted, including when a
/// registration has no source. Admission and login still verify the bytes.
fn program(data: &Path, id: &str) -> Option<PathBuf> {
    use crate::app_entry::n01_setup::{newest_fetched_program, registered_program};
    registered_program(data, id).or_else(|| newest_fetched_program(data, id).map(|(_, path)| path))
}

pub(crate) fn runtime_checks(data: &Path) -> Vec<RuntimeCheck> {
    [codex_check(data), muse_check(data)]
        .into_iter()
        .flatten()
        .collect()
}

fn codex_check(data: &Path) -> Option<RuntimeCheck> {
    let path = program(data, "openai.codex")?;
    let home =
        env_dir("CODEX_HOME").or_else(|| env_dir("USERPROFILE").map(|home| home.join(".codex")));
    Some(RuntimeCheck {
        id: "openai.codex",
        path: Some(path),
        signed_in: home.is_some_and(|home| has_login_file(&home.join("auth.json"))),
        key_set: None,
    })
}

fn muse_check(data: &Path) -> Option<RuntimeCheck> {
    let path = program(data, "meta.muse")?;
    let config = env_dir("XDG_CONFIG_HOME")
        .or_else(|| env_dir("USERPROFILE").map(|home| home.join(".config")));
    Some(RuntimeCheck {
        id: "meta.muse",
        path: Some(path),
        signed_in: config
            .is_some_and(|config| has_login_file(&config.join("muse").join("auth.json"))),
        key_set: Some(std::env::var_os("META_API_KEY").is_some_and(|key| !key.is_empty())),
    })
}

// Existing script vocabulary. The accompanying command comes from
// the same installation decision as the terminal screen.
fn step_code(data_ready: bool, admitted_all: bool, tried: bool) -> &'static str {
    if !data_ready {
        "fix_data_dir"
    } else if admitted_all {
        "none"
    } else if tried {
        "admission_refused"
    } else {
        "admit_runtimes"
    }
}

/// One runtime's admission during the first run.
pub(crate) struct AdmissionOutcome {
    id: &'static str,
    admitted: bool,
    reason: Option<String>,
    message: Option<String>,
    message_zh: Option<String>,
}

fn json_text(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_owned)
}

/// Read the admission lines `wefton setup --runtime-binary` printed for one
/// runtime.
fn admission_outcome(id: &'static str, printed: &[u8]) -> AdmissionOutcome {
    let text = String::from_utf8_lossy(printed);
    let rows: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let row = rows
        .iter()
        .find(|row| row.get("runtime").and_then(|v| v.as_str()) == Some(id))
        .or_else(|| rows.iter().find(|row| row.get("outcome").is_some()));
    let Some(row) = row else {
        return AdmissionOutcome {
            id,
            admitted: false,
            reason: Some("admission_unavailable".into()),
            message: None,
            message_zh: None,
        };
    };
    let admitted = row.get("status").and_then(|v| v.as_str()) == Some("probed");
    let message = json_text(row, "message");
    let (message, message_zh) = match json_text(row, "messageZh") {
        Some(zh) => (message, Some(zh)),
        // List refusals carry one bilingual message: "<en> / <zh>".
        None => match message.as_deref().and_then(|m| m.split_once(" / ")) {
            Some((en, zh)) => (Some(en.to_owned()), Some(zh.to_owned())),
            None => (message, None),
        },
    };
    AdmissionOutcome {
        id,
        admitted,
        reason: json_text(row, "reason"),
        message,
        message_zh,
    }
}

fn actor_of(argv: &[String], context: &GlobalContext) -> Option<String> {
    let mut found = context.actor.clone();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        if word == "--actor" {
            if let Some(value) = words.next() {
                found = Some(value.clone());
            }
        } else if let Some(value) = word.strip_prefix("--actor=") {
            found = Some(value.to_owned());
        }
    }
    found.filter(|actor| actor.starts_with("human:"))
}

/// Admit each installed runtime that is not admitted yet. Only a human actor
/// authorizes a first admission; the admission itself verifies the vendor's
/// release before anything runs.
fn admit_installed(
    context: &GlobalContext,
    actor: &str,
    runtimes: &[RuntimeCheck],
    admitted_rows: &[JsonValue],
) -> Vec<AdmissionOutcome> {
    let mut outcomes = Vec::new();
    let consent = crate::app_entry::paid_models::stored_consent(&context.data_dir);
    for check in runtimes {
        if !crate::app_entry::paid_models::runtime_allowed(check.id, consent) {
            continue;
        }
        if admitted(admitted_rows, check.id) {
            continue;
        }
        let Some(executable) = &check.path else {
            continue;
        };
        let argv = vec![
            "setup".to_owned(),
            "--runtime".to_owned(),
            check.id.to_owned(),
            "--runtime-binary".to_owned(),
            executable.display().to_string(),
            "--actor".to_owned(),
            actor.to_owned(),
        ];
        let mut printed = Vec::new();
        let _ = super::admission::run(&argv, context, &mut printed, consent);
        outcomes.push(admission_outcome(check.id, &printed));
    }
    outcomes
}

fn admission_json(outcome: &AdmissionOutcome) -> JsonValue {
    object(vec![
        ("runtime", text(outcome.id)),
        ("admitted", JsonValue::Bool(outcome.admitted)),
        ("reason", optional(outcome.reason.as_deref())),
        ("message", optional(outcome.message.as_deref())),
        ("message_zh_tw", optional(outcome.message_zh.as_deref())),
    ])
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn optional(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, text)
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

pub(crate) fn admitted(rows: &[JsonValue], id: &str) -> bool {
    rows.iter().any(|row| match row {
        JsonValue::Object(fields) => {
            fields.get("runtime") == Some(&text(id)) && fields.get("state") == Some(&text("Ready"))
        }
        _ => false,
    })
}

pub(crate) fn runtime_json(check: &RuntimeCheck) -> JsonValue {
    let path = check.path.as_ref().map(|path| path.display().to_string());
    let mut fields = vec![
        ("runtime", text(check.id)),
        ("installed", JsonValue::Bool(check.path.is_some())),
        ("path", optional(path.as_deref())),
        ("signedIn", JsonValue::Bool(check.signed_in)),
        ("executable", optional(path.as_deref())),
        ("ready", JsonValue::Bool(check.missing().is_empty())),
        (
            "missing",
            JsonValue::Array(check.missing().into_iter().map(text).collect()),
        ),
    ];
    if let Some(key_set) = check.key_set {
        fields.push(("keySet", JsonValue::Bool(key_set)));
    }
    object(fields)
}

struct Report<'a> {
    context: &'a GlobalContext,
    data: DataDirStep,
    runtimes: Vec<RuntimeCheck>,
    admissions: Vec<AdmissionOutcome>,
    admitted: Vec<JsonValue>,
    step: &'static str,
    launch_env: Option<LaunchEnvStep>,
}

fn machine(report: &Report<'_>, command: &str, mut fields: Vec<(String, JsonValue)>) -> JsonValue {
    let path = report.context.data_dir.display().to_string();
    let reason = report.data.reason;
    let unsafe_folder = report.data.unsafe_folder.as_ref();
    let (en, zh) = match (unsafe_folder, reason) {
        (Some(folder), _) => (
            Some(folder.message.0.clone()),
            Some(folder.message.1.clone()),
        ),
        (None, Some(reason)) => {
            let (en, zh) = data_dir_text(reason);
            (Some(en.to_owned()), Some(zh.to_owned()))
        }
        (None, None) => (None, None),
    };
    let shown = |value: Option<&PathBuf>| value.map(|path| path.display().to_string());
    let data = object(vec![
        ("path", text(&path)),
        ("created", JsonValue::Bool(report.data.created)),
        ("ready", JsonValue::Bool(reason.is_none())),
        ("reason", optional(reason)),
        ("detail", optional(report.data.detail.as_deref())),
        ("message", optional(en.as_deref())),
        ("message_zh_tw", optional(zh.as_deref())),
        (
            "folder",
            optional(unsafe_folder.map(|folder| folder.folder.as_str())),
        ),
        (
            "sid",
            optional(unsafe_folder.and_then(|folder| folder.sid.as_deref())),
        ),
        (
            "account",
            optional(unsafe_folder.and_then(|folder| folder.account.as_deref())),
        ),
        (
            "rights",
            optional(unsafe_folder.and_then(|folder| folder.rights.as_deref())),
        ),
        (
            "recommended",
            optional(
                shown(unsafe_folder.and_then(|folder| folder.recommended.as_ref())).as_deref(),
            ),
        ),
        (
            "setBy",
            optional(shown(unsafe_folder.and_then(|folder| folder.set_by.as_ref())).as_deref()),
        ),
    ]);
    fields.push(("dataDir".to_owned(), data));
    fields.push((
        "runtimes".to_owned(),
        JsonValue::Array(report.runtimes.iter().map(runtime_json).collect()),
    ));
    fields.push((
        "ready".to_owned(),
        JsonValue::Array(report.admitted.clone()),
    ));
    fields.push((
        "admission".to_owned(),
        JsonValue::Array(report.admissions.iter().map(admission_json).collect()),
    ));
    if let Some(step) = &report.launch_env {
        fields.push(("launchEnv".to_owned(), launch_env_json(step)));
    }
    fields.push((
        "next".to_owned(),
        object(vec![
            ("step", text(report.step)),
            ("message", text(command)),
            ("message_zh_tw", text(command)),
        ]),
    ));
    JsonValue::Object(fields.into_iter().collect())
}

/// Finishes `wefton setup` on Windows after the sandbox backend probe: runs the first-run
/// steps and prints one JSON line (`--json`/`--machine`) or bilingual text. Exits 0 when the
/// data directory is ready and the sandbox backend is supported.
pub(super) fn finish(
    argv: &[String],
    context: &GlobalContext,
    fields: Vec<(String, JsonValue)>,
    probe: (&str, bool, &[String]),
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let data = data_dir_step(context);
    let data_ready = data.reason.is_none();
    let (backend, supported, _) = probe;
    let runtimes = if data_ready {
        runtime_checks(&context.data_dir)
    } else {
        Vec::new()
    };
    let mut admitted_rows = if data_ready {
        super::ready_inventory(&context.data_dir)
    } else {
        Vec::new()
    };
    let actor = actor_of(argv, context);
    let admissions = match &actor {
        Some(actor)
            if data_ready
                && supported
                && cfg!(windows)
                && wefton_cli::cli_context::outside_sandbox() =>
        {
            admit_installed(context, actor, &runtimes, &admitted_rows)
        }
        _ => Vec::new(),
    };
    if admissions.iter().any(|outcome| outcome.admitted) {
        admitted_rows = super::ready_inventory(&context.data_dir);
    }
    let admitted_all = !runtimes.is_empty()
        && runtimes
            .iter()
            .all(|check| admitted(&admitted_rows, check.id));
    let tried = !admissions.is_empty();
    let report = Report {
        context,
        data,
        runtimes,
        admissions,
        admitted: admitted_rows,
        step: step_code(data_ready, admitted_all, tried),
        launch_env: (data_ready && cfg!(windows)).then(|| launch_env_step(context)),
    };
    let sandbox = if data_ready && supported && backend == "windows-mxc" {
        Some(sandbox_config_step(&context.data_dir))
    } else {
        None
    };
    let sandbox_ok = !matches!(sandbox, Some(Err(_)));
    let mut fields = fields;
    let sandbox_text = match &sandbox {
        Some(Ok(state)) => format!(
            "sandbox.json {state} / 已{}",
            if *state == "created" {
                "建立"
            } else {
                "保留"
            }
        ),
        Some(Err(error)) => format!("sandbox.json write failed / 寫入失敗: {error}"),
        None => String::new(),
    };
    if sandbox.is_some() {
        fields.push(("sandboxConfig".to_owned(), text(&sandbox_text)));
    }
    use crate::app_entry::readiness::{self, Need};
    let problem = report
        .data
        .reason
        .or_else(|| (!supported || !sandbox_ok).then_some("sandbox"))
        .or_else(|| report.launch_env.as_ref()?.reason.as_deref());
    let answer = readiness::assess(context, problem.map(|code| Need::Platform(code.into())));
    let rendered = if readiness::terminal(argv.iter().any(|word| word == "--json")) {
        answer.screen(&wefton_cli::ui_text::lang())
    } else {
        wefton_storage::st_audit_log::canonical_json(&machine(&report, &answer.command, fields))
    };
    writeln!(out, "{rendered}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(if data_ready && supported && sandbox_ok {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_of_refuses_a_model_claim() {
        let context = GlobalContext {
            data_dir: std::path::PathBuf::from("/tmp"),
            data_source: String::new(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        };
        let argv = ["--actor".to_string(), "model:atlas".to_string()];
        assert_eq!(actor_of(&argv, &context), None);
        let argv = ["--actor=model:atlas".to_string()];
        assert_eq!(actor_of(&argv, &context), None);
        let argv = ["--actor".to_string(), "agent:w1".to_string()];
        assert_eq!(actor_of(&argv, &context), None);
    }

    /// Command-position references only (see platform_check/faults.rs).
    fn wefton_words(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(i) = rest.find("wefton ") {
            let before = rest[..i].chars().next_back();
            let after = &rest[i + "wefton ".len()..];
            let word: String = after
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let tail = &after[word.len()..];
            let commanded = before == Some('`')
                || tail.is_empty()
                || tail.starts_with(" -")
                || tail.starts_with(" /")
                || tail
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_ascii_alphabetic() && c != ' ');
            if !word.is_empty() && commanded {
                out.push(word);
            }
            rest = after;
        }
        out
    }

    fn stub(
        _argv: &[String],
        _context: &wefton_feature_ports::commands::GlobalContext,
        _out: &mut dyn std::io::Write,
    ) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Ok(wefton_cli::cli_output::ExitCode::Success)
    }

    /// Every `human_steps` fix names a real installed command (`wefton setup`
    /// for a missing install, `wefton doctor` once the CLI exists), through
    /// the production mapping so a stale command in any arm fails this test.
    /// Windows-only like the mapping itself.
    #[cfg(windows)]
    #[test]
    fn missing_fix_is_bilingual_and_names_real_commands() {
        let valid: Vec<String> = crate::installed_command_handlers(stub, stub)
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(["version".to_owned(), "batch".to_owned()])
            .collect();
        let checks = [
            RuntimeCheck {
                id: "openai.codex",
                path: None,
                signed_in: false,
                key_set: None,
            },
            RuntimeCheck {
                id: "meta.muse",
                path: None,
                signed_in: false,
                key_set: Some(false),
            },
        ];
        for check in &checks {
            let missing = check.missing();
            assert!(!missing.is_empty(), "{}", check.id);
            for item in missing {
                let (en, zh) = check.missing_fix(item);
                assert!(!en.is_empty(), "{item}");
                assert!(
                    zh.chars().any(|c| (c as u32) > 0x7F),
                    "{item} fix zh-TW line is not Chinese: {zh}"
                );
                assert_ne!(en, zh, "{item}");
                assert!(
                    wefton_words(en)
                        .iter()
                        .all(|w| valid.iter().any(|v| v == w)),
                    "{item} fix names unknown command: {en}"
                );
            }
        }
    }

    #[test]
    fn next_step_no_longer_waits_for_a_signed_list() {
        for tried in [false, true] {
            assert_eq!(
                step_code(true, false, tried),
                if tried {
                    "admission_refused"
                } else {
                    "admit_runtimes"
                }
            );
        }
    }

    #[test]
    fn windows_uses_only_a_receipted_copy_in_the_data_folder() {
        let data = tempfile::tempdir().unwrap();
        assert!(runtime_checks(data.path()).is_empty());
        let dir = data.path().join("runtimes/fetched/meta.muse").join(format!(
            "1.2.3-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("muse.exe");
        std::fs::write(&binary, b"made-up").unwrap();
        assert!(runtime_checks(data.path()).is_empty());
        std::fs::write(
            dir.join("fetch-receipt.json"),
            r#"{"runtime_id":"meta.muse","version":"1.2.3","executable":"muse.exe"}"#,
        )
        .unwrap();
        let checks = runtime_checks(data.path());
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].path.as_ref(), Some(&binary));
    }

    #[test]
    fn admission_lines_become_bilingual_outcomes() {
        let refused = br#"{"field":"vendor_evidence","message":"openai.codex 0.174.0: no","messageZh":"openai.codex 0.174.0 zh-text","reason":"runtime_vendor_evidence_failed","runtime":"openai.codex","status":"refused"}"#;
        let outcome = admission_outcome("openai.codex", refused);
        assert!(!outcome.admitted);
        assert_eq!(
            outcome.reason.as_deref(),
            Some("runtime_vendor_evidence_failed")
        );
        assert!(outcome.message_zh.is_some());
        let probed = b"{\"runtime\":\"openai.codex\",\"status\":\"probed\"}\nmodels synced\n";
        assert!(admission_outcome("openai.codex", probed).admitted);
        let list = br#"{"message":"list expired / zh-text","outcome":"refused","reason":"runtime_list_expired"}"#;
        let outcome = admission_outcome("meta.muse", list);
        assert!(!outcome.admitted);
        assert_eq!(outcome.message.as_deref(), Some("list expired"));
        assert!(outcome.message_zh.is_some());
        assert_eq!(
            admission_outcome("meta.muse", b"").reason.as_deref(),
            Some("admission_unavailable")
        );
    }

    /// Every first-run Fix/next step names a real installed command.
    /// Harvested through the production text functions, so a stale command
    /// in any arm fails this test.
    #[test]
    fn fix_commands_name_real_commands() {
        let valid: Vec<String> = crate::installed_command_handlers(stub, stub)
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(["version".to_owned(), "batch".to_owned()])
            .collect();
        let mut texts = Vec::new();
        use crate::app_entry::readiness::{Need, decide};
        for need in [
            Need::Initial,
            Need::Missing("openai.codex".into()),
            Need::Admission("meta.muse".into()),
        ] {
            texts.push(decide(need, None).command);
        }
        for reason in [
            "windows_only",
            "data_dir_missing",
            "data_dir_not_absolute",
            "data_dir_create_failed",
            "data_dir_folder_unsafe",
            "zzz_unknown",
        ] {
            let (en, zh) = data_dir_text(reason);
            texts.push(en.to_owned());
            texts.push(zh.to_owned());
        }
        let mut words = Vec::new();
        for text in &texts {
            words.extend(wefton_words(text));
        }
        assert!(
            words.iter().any(|w| w == "setup"),
            "harvest missed the first-run fixes"
        );
        for word in &words {
            assert!(
                valid.iter().any(|v| v == word),
                "first-run Fix names unknown command `wefton {word}` (valid: {valid:?})"
            );
        }
    }
}
