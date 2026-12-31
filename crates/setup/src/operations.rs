use wefton_foundation::core_error::JsonValue;
use wefton_setup_rules::front_args::{SetupFront, SetupFrontArgs, SetupOperation};

#[derive(Clone)]
pub struct SetupOperations {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _signin: std::sync::Arc<dyn wefton_feature_ports::signin::SigninService>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    host: Option<SetupHostInputs>,
    skill_source: Option<std::path::PathBuf>,
}

#[derive(Clone)]
pub struct SetupHostInputs {
    pub clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub working_directory: std::sync::Arc<dyn wefton_execution_ports::clock::WorkingDirectoryPort>,
    pub home: std::path::PathBuf,
    pub skills_dir_override: Option<String>,
    pub platform: String,
}

impl SetupOperations {
    pub fn with_host_inputs(mut self, host: SetupHostInputs) -> Self {
        self.host = Some(host);
        self
    }

    pub fn with_skill_source(mut self, source: Option<std::path::PathBuf>) -> Self {
        self.skill_source = source;
        self
    }

    fn skill_targets(&self) -> Vec<std::path::PathBuf> {
        let Some(host) = &self.host else {
            return Vec::new();
        };
        crate::setup_skills::skill_targets(
            &host.home,
            host.skills_dir_override.as_deref(),
            &host.platform,
            self._state.filesystem(),
            host.working_directory.as_ref(),
        )
        .unwrap_or_default()
    }

    fn record_unavailable(
        &self,
        data_dir: Option<&std::path::Path>,
        runtime: Option<&str>,
        stage: &str,
        reason: &str,
        detail: &str,
    ) {
        if let Some(host) = &self.host {
            let _ = crate::install::write_failure_record(
                self._state.as_ref(),
                data_dir,
                Some(stage),
                runtime,
                reason,
                "",
                detail,
                host.clock.as_ref(),
            );
        }
    }
}

pub fn setup_operations(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    signin: std::sync::Arc<dyn wefton_feature_ports::signin::SigninService>,
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> crate::operations::SetupOperations {
    SetupOperations {
        _state: state,
        _signin: signin,
        _process: process,
        host: None,
        skill_source: None,
    }
}

pub fn run_setup_operation(
    operations: &crate::operations::SetupOperations,
    operation: wefton_setup_rules::front_args::SetupOperation,
    args: &wefton_setup_rules::front_args::SetupFrontArgs,
    data_dir: Option<&std::path::Path>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    if setup_args_have_secret(args, data_dir) {
        return Ok(unavailable());
    }

    let result = match operation {
        SetupOperation::Actions => object([("actions", JsonValue::Array(Vec::new()))]),
        SetupOperation::Skills => {
            let mut choices = vec![text("skip")];
            choices.extend(
                operations
                    .skill_targets()
                    .iter()
                    .filter(|path| !setup_path_has_secret(path))
                    .map(|path| text(&path.to_string_lossy())),
            );
            // Without a terminal there is no choosing here: say how instead.
            object([
                ("choices", JsonValue::Array(choices)),
                (
                    "next",
                    text(
                        "pick one with: wefton setup --operation skills-copy --target <choice> --confirmed",
                    ),
                ),
                (
                    "nextZh",
                    text(
                        "請以下列指令選擇其一：wefton setup --operation skills-copy --target <選項> --confirmed",
                    ),
                ),
            ])
        }
        SetupOperation::SkillsCopy => {
            let targets = operations.skill_targets();
            let Some(target) = args.target.clone() else {
                return Ok(unavailable());
            };
            let target_path = std::path::Path::new(&target);
            if operations.skill_source.is_none()
                && args.confirmed
                && !targets.iter().any(|member| member == target_path)
            {
                return Ok(object([
                    ("available", JsonValue::Bool(false)),
                    ("ok", JsonValue::Bool(false)),
                    ("code", text("usage_error")),
                    ("reason", text("skill_target_not_listed")),
                    (
                        "message",
                        text(
                            "the target is not one of the listed choices; run `wefton setup --operation skills` and pick one",
                        ),
                    ),
                    (
                        "messageZh",
                        text(
                            "此目標不在列出的選項中；請執行 `wefton setup --operation skills` 再選一個",
                        ),
                    ),
                ]));
            }
            let (effective_source, version_hash): (Option<std::path::PathBuf>, Option<String>) =
                match operations.skill_source.clone() {
                    Some(source) => (Some(source), None),
                    None => {
                        if !args.confirmed
                            || target_path.as_os_str().is_empty()
                            || !targets.iter().any(|member| member == target_path)
                        {
                            (None, None)
                        } else {
                            crate::setup_skills::create_missing_target(
                                target_path,
                                operations._state.filesystem(),
                            )?;
                            let (path, hash) =
                                crate::setup_skills::embedded::ensure_embedded_source(
                                    data_dir,
                                    operations._state.filesystem(),
                                )?;
                            (Some(path), Some(hash))
                        }
                    }
                };
            let filesystem = operations._state.filesystem();
            let outcome = match (version_hash.as_ref(), effective_source.as_deref()) {
                (Some(_), Some(source)) => crate::setup_skills::run_packaged(
                    target_path,
                    args.confirmed,
                    args.overwrite,
                    &targets,
                    source,
                    filesystem,
                ),
                (_, source) => crate::setup_skills::copy_setup_skill_for_operation(
                    target_path,
                    args.confirmed,
                    args.overwrite,
                    &targets,
                    source,
                    filesystem,
                ),
            }?;
            let version_field: Vec<(&'static str, JsonValue)> = version_hash
                .map(|hash| ("version_hash", text(&hash)))
                .into_iter()
                .collect();

            match outcome {
                crate::setup_skills::SkillCopyOutcome::Unavailable => unavailable(),
                crate::setup_skills::SkillCopyOutcome::ConfirmationRequired {
                    source,
                    destination,
                } => {
                    let mut fields = vec![
                        ("available", JsonValue::Bool(true)),
                        ("confirmationRequired", JsonValue::Bool(true)),
                        ("copied", JsonValue::Bool(false)),
                        ("overwriteAvailable", JsonValue::Bool(false)),
                        (
                            "message",
                            text(
                                "Existing guides were kept. This release cannot overwrite them. Choose a target without a wefton folder.",
                            ),
                        ),
                        (
                            "messageZh",
                            text(
                                "已保留原有指南。此版本不支援覆寫。請選擇尚無 wefton 資料夾的目標。",
                            ),
                        ),
                        ("source", text(&source.to_string_lossy())),
                        ("destination", text(&destination.to_string_lossy())),
                    ];
                    fields.extend(version_field);
                    object(fields)
                }
                crate::setup_skills::SkillCopyOutcome::Copied {
                    source,
                    destination,
                } => {
                    let mut fields = vec![
                        ("available", JsonValue::Bool(true)),
                        ("copied", JsonValue::Bool(true)),
                        ("source", text(&source.to_string_lossy())),
                        ("destination", text(&destination.to_string_lossy())),
                    ];
                    fields.extend(version_field);
                    object(fields)
                }
            }
        }
        SetupOperation::ImagePrewarm => {
            operations.record_unavailable(
                data_dir,
                args.runtime.as_deref(),
                "image",
                "image",
                "Image preparation is unavailable. / 影像準備無法使用。",
            );
            unavailable()
        }
        SetupOperation::LoginPrepare | SetupOperation::LoginStart => {
            operations.record_unavailable(
                data_dir,
                args.runtime.as_deref(),
                "login",
                "starting",
                "Sign-in preparation started. / 登入準備已開始。",
            );
            operations.record_unavailable(
                data_dir,
                args.runtime.as_deref(),
                "login",
                "login_failed",
                "Sign-in preparation is unavailable. / 登入準備無法使用。",
            );
            unavailable()
        }
        SetupOperation::PrepareSettings => unavailable(),
        SetupOperation::PrepareProgress => {
            let mut fields = vec![("active", JsonValue::Bool(false))];
            if let Some(runtime) = args.runtime.as_deref() {
                fields.push(("runtime", text(runtime)));
            }
            object(fields)
        }
        SetupOperation::ActionProgress => object([("elevated", JsonValue::Bool(false))]),
        // Claiming a resume is not wired on this front; saying
        // `claimed` would be a success the code never performed.
        SetupOperation::ResumeClaim => unavailable(),
        SetupOperation::ImagePrewarmProgress => object([
            ("active", JsonValue::Bool(false)),
            ("states", JsonValue::Object(Default::default())),
        ]),
        // No recheck runs on this front; `ok` would claim one did.
        SetupOperation::LoginsRecheck => unavailable(),
        SetupOperation::LoginStatus => {
            if valid_name(args.id.as_deref()) {
                object([("present", JsonValue::Bool(false))])
            } else {
                unavailable()
            }
        }
        SetupOperation::LoginAnswer => {
            if valid_name(args.id.as_deref()) {
                object([("accepted", JsonValue::Bool(false))])
            } else {
                unavailable()
            }
        }
        SetupOperation::LoginCancel => {
            if valid_name(args.id.as_deref()) {
                object([("cancelled", JsonValue::Bool(false))])
            } else {
                unavailable()
            }
        }
        SetupOperation::Restart => {
            if args.confirmed {
                // The restart is a Windows install step (it reboots the
                // computer); anywhere else the operation only says so and
                // does nothing, so no Windows path is ever spawned there.
                #[cfg(windows)]
                {
                    let started =
                        crate::install::request_restart(true, operations._process.as_ref())?;
                    object([
                        ("available", JsonValue::Bool(true)),
                        ("started", JsonValue::Bool(started)),
                    ])
                }
                #[cfg(not(windows))]
                {
                    object([
                        ("available", JsonValue::Bool(true)),
                        ("started", JsonValue::Bool(false)),
                        (
                            "note",
                            text(
                                "This operation restarts the computer to finish installing wefton; on Linux no install step needs a restart, so it does nothing. / 這個操作會重新啟動電腦以完成 wefton 安裝；在 Linux 上沒有安裝步驟需要重新啟動，因此不執行任何動作。",
                            ),
                        ),
                    ])
                }
            } else {
                unavailable()
            }
        }

        SetupOperation::Describe
        | SetupOperation::Action
        | SetupOperation::AgentsSelect
        | SetupOperation::LoginOptions
        | SetupOperation::LoginTerminal
        | SetupOperation::Discover
        | SetupOperation::ApiOptions
        | SetupOperation::ApiTest => unavailable(),
    };
    Ok(result)
}

fn setup_args_have_secret(args: &SetupFrontArgs, data_dir: Option<&std::path::Path>) -> bool {
    let strings = [
        args.lang.as_deref(),
        args.runtime.as_deref(),
        args.name.as_deref(),
        args.id.as_deref(),
        args.target.as_deref(),
    ];
    let paths = [
        args.answers_file.as_deref(),
        args.sandbox.as_deref(),
        data_dir,
    ];
    strings.into_iter().flatten().any(setup_text_has_secret)
        || paths.into_iter().flatten().any(setup_path_has_secret)
}

pub(crate) fn setup_path_has_secret(path: &std::path::Path) -> bool {
    setup_text_has_secret(&path.to_string_lossy())
}

fn setup_text_has_secret(value: &str) -> bool {
    let held = wefton_foundation::redact::held_value_registry();
    let scrubbed = wefton_foundation::redact::scrub_secrets(value, &held);
    if scrubbed != value {
        return true;
    }
    let chars: Vec<char> = scrubbed.chars().map(|c| c.to_ascii_lowercase()).collect();
    for start in 0..chars.len() {
        let rest = &chars[start..];
        // Keep delimiters in the binary so adjacent redaction labels cannot
        // look like a single credential to the release scanner.
        for prefix in "sk- sk_ ghp_ gho_ ghu_ ghs_ ghr_ github_pat_\n".split_ascii_whitespace() {
            let prefix: Vec<char> = prefix.chars().collect();
            if rest.starts_with(&prefix)
                && rest
                    .get(prefix.len())
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return true;
            }
        }
        for key in [
            "bearer", "password", "token", "secret", "apikey", "api_key", "api-key",
        ] {
            let key: Vec<char> = key.chars().collect();
            if !rest.starts_with(&key) {
                continue;
            }
            let mut index = key.len();
            let whitespace_start = index;
            while rest.get(index).is_some_and(|c| setup_js_space(*c)) {
                index += 1;
            }
            if key == ['b', 'e', 'a', 'r', 'e', 'r'] {
                if index > whitespace_start && rest.get(index).is_some_and(|c| !setup_js_space(*c))
                {
                    return true;
                }
            } else if rest.get(index).is_some_and(|c| matches!(c, ':' | '=')) {
                index += 1;
                while rest.get(index).is_some_and(|c| setup_js_space(*c)) {
                    index += 1;
                }
                if rest.get(index).is_some_and(|c| !setup_js_space(*c)) {
                    return true;
                }
            }
        }
    }
    false
}

fn setup_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

pub fn operation_exit_code(
    result: &wefton_foundation::core_error::JsonValue,
) -> crate::front::SetupExitCode {
    match result {
        JsonValue::Object(fields) if fields.get("available") == Some(&JsonValue::Bool(false)) => {
            crate::front::SetupExitCode::Invalid
        }
        _ => crate::front::SetupExitCode::Done,
    }
}

pub fn operation_timing_logged(
    operation: wefton_setup_rules::front_args::SetupOperation,
    confirmed: bool,
    known_action: bool,
) -> bool {
    let listed = matches!(
        operation,
        SetupOperation::Discover
            | SetupOperation::Action
            | SetupOperation::LoginPrepare
            | SetupOperation::PrepareSettings
            | SetupOperation::SkillsCopy
            | SetupOperation::ApiTest
    );
    let known = !matches!(operation, SetupOperation::Action) || known_action;
    confirmed && listed && known
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiTestStatus {
    Ok,
    Rejected,
    NoCredit,
    MissingContext,
    Unavailable,
    StorageUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingLoginState {
    Running,
    Waiting,
    Checking,
}

pub fn pending_login_state(state: &str) -> Option<crate::operations::PendingLoginState> {
    match state {
        "running" => Some(PendingLoginState::Running),
        "waiting" => Some(PendingLoginState::Waiting),
        "checking" => Some(PendingLoginState::Checking),
        _ => None,
    }
}

pub fn login_status_poll_interval_ms() -> u64 {
    200
}

pub fn poll_login_status(
    operations: &crate::operations::SetupOperations,
    id: &str,
    on_status: &mut dyn FnMut(&wefton_foundation::core_error::JsonValue),
) -> Result<crate::front::SetupExitCode, wefton_foundation::core_error::WeftonError> {
    let args = login_status_args(id);
    let mut last: Option<JsonValue> = None;
    loop {
        let result = run_setup_operation(operations, SetupOperation::LoginStatus, &args, None)?;
        if last.as_ref() != Some(&result) {
            on_status(&result);
        }
        let pending =
            status_state(&result).is_some_and(|state| pending_login_state(state).is_some());
        if !pending {
            return Ok(if status_present(&result) {
                crate::front::SetupExitCode::Done
            } else {
                crate::front::SetupExitCode::Invalid
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(
            login_status_poll_interval_ms(),
        ));
        last = Some(result);
    }
}

fn object<I: IntoIterator<Item = (&'static str, JsonValue)>>(fields: I) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn unavailable() -> JsonValue {
    object([("available", JsonValue::Bool(false))])
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn valid_name(value: Option<&str>) -> bool {
    value.is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 128
            && name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
            })
    })
}

fn login_status_args(id: &str) -> SetupFrontArgs {
    SetupFrontArgs {
        front: SetupFront::Operation,
        operation: Some(SetupOperation::LoginStatus),
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: Some(id.to_string()),
        target: None,
        overwrite: false,
        confirmed: false,
    }
}

fn status_state(result: &JsonValue) -> Option<&str> {
    match result {
        JsonValue::Object(fields) => match fields.get("state") {
            Some(JsonValue::String(state)) => Some(state.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn status_present(result: &JsonValue) -> bool {
    match result {
        JsonValue::Object(fields) => fields.get("present") == Some(&JsonValue::Bool(true)),
        _ => false,
    }
}
