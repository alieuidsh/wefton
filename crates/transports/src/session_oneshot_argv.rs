use crate::oneshot_model_flags::{NestedOutputMap, output_descriptor};
use crate::session_oneshot::OneShotSessionOptions;
#[cfg(windows)]
use crate::session_oneshot::{check_command_length, windows_command_line_limit};
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[derive(Clone)]
pub struct OneShotLaunch {
    pub request: wefton_execution_ports::process::ProcessSpawnRequest,
    pub input: Option<String>,
}

impl std::fmt::Debug for OneShotLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneShotLaunch").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedMuseExpectation {
    pub program: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub write_access: wefton_execution_ports::transport::RuntimeWriteAccess,
    pub cwd: std::path::PathBuf,
    pub allowed_argv_template: Vec<String>,
    pub max_prompt_bytes: usize,
    pub windows_cmdline_limit: usize,
}

#[doc = "```compile_fail,E0451"]
#[doc = "use wefton_transports::AuthorizedMuseInvocation;"]
#[doc = "fn forge(invocation: AuthorizedMuseInvocation) -> AuthorizedMuseInvocation { let AuthorizedMuseInvocation { program, argv, cwd, write_access, model, effort, stdin_input, prompt_bytes } = invocation; AuthorizedMuseInvocation { program, argv, cwd, write_access, model, effort, stdin_input, prompt_bytes } }"]
#[doc = "```"]
#[doc = "```compile_fail,E0277"]
#[doc = "use wefton_transports::AuthorizedMuseInvocation;"]
#[doc = "fn forge(invocation: &AuthorizedMuseInvocation) { let _: AuthorizedMuseInvocation = <AuthorizedMuseInvocation as Clone>::clone(invocation); }"]
#[doc = "```"]
pub struct AuthorizedMuseInvocation {
    program: String,
    argv: Vec<String>,
    cwd: std::path::PathBuf,
    write_access: wefton_execution_ports::transport::RuntimeWriteAccess,
    model: Option<String>,
    effort: Option<String>,
    stdin_input: Option<String>,
    prompt_bytes: usize,
}

impl std::fmt::Debug for AuthorizedMuseInvocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthorizedMuseInvocation(<redacted>)")
    }
}

impl AuthorizedMuseInvocation {
    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    pub fn cwd(&self) -> &std::path::Path {
        &self.cwd
    }

    pub fn write_access(&self) -> wefton_execution_ports::transport::RuntimeWriteAccess {
        self.write_access.clone()
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }

    pub fn stdin_input(&self) -> Option<&str> {
        self.stdin_input.as_deref()
    }

    pub fn prompt_bytes(&self) -> usize {
        self.prompt_bytes
    }
}

fn authorized_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "authorized muse invocation refused".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut slashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
        } else {
            if c == '"' {
                quoted.push_str(&"\\".repeat(2 * slashes + 1));
            } else {
                quoted.push_str(&"\\".repeat(slashes));
            }
            quoted.push(c);
            slashes = 0;
        }
    }
    quoted.push_str(&"\\".repeat(2 * slashes));
    quoted.push('"');
    quoted
}

fn windows_command_line_len(program: &str, argv: &[String]) -> usize {
    let mut parts = Vec::with_capacity(argv.len() + 1);
    parts.push(quote_windows_arg(program));
    for arg in argv {
        parts.push(quote_windows_arg(arg));
    }
    parts.join(" ").encode_utf16().count() + 1
}

pub fn authorize_muse_invocation(
    pinned: &PinnedMuseExpectation,
    launch: &OneShotLaunch,
) -> Result<AuthorizedMuseInvocation, WeftonError> {
    let request = &launch.request;
    if request.command.is_empty() || request.command != pinned.program {
        return Err(authorized_error("authorized_invocation_mismatch"));
    }
    if !request.controls.is_none() {
        return Err(authorized_error("authorized_spawn_controls_denied"));
    }
    if request.cwd != pinned.cwd {
        return Err(authorized_error("authorized_invocation_mismatch"));
    }
    if request.argv.len() != pinned.allowed_argv_template.len() {
        return Err(authorized_error("authorized_invocation_mismatch"));
    }
    if pinned
        .allowed_argv_template
        .iter()
        .filter(|template| template.as_str() == "{prompt}")
        .count()
        != 1
    {
        return Err(authorized_error("authorized_invocation_mismatch"));
    }
    let mut prompt_bytes = 0usize;
    let mut placed = false;
    for (actual, template) in request.argv.iter().zip(&pinned.allowed_argv_template) {
        if template == "{prompt}" {
            prompt_bytes = actual.len();
            placed = true;
        } else if actual != template {
            return Err(authorized_error("authorized_invocation_mismatch"));
        }
    }
    if !placed || launch.input.is_some() {
        return Err(authorized_error("authorized_invocation_mismatch"));
    }
    let stdin_input = None;
    if prompt_bytes > pinned.max_prompt_bytes {
        return Err(authorized_error("authorized_prompt_too_large"));
    }
    for expected in [&pinned.model, &pinned.effort].into_iter().flatten() {
        if !request.argv.iter().any(|arg| arg == expected) {
            return Err(authorized_error("authorized_invocation_mismatch"));
        }
    }
    let cmdline_limit = pinned.windows_cmdline_limit.min(32_767);
    if windows_command_line_len(&request.command, &request.argv) > cmdline_limit {
        return Err(authorized_error("authorized_command_line_too_large"));
    }
    Ok(AuthorizedMuseInvocation {
        program: request.command.clone(),
        argv: request.argv.clone(),
        cwd: request.cwd.clone(),
        write_access: pinned.write_access.clone(),
        model: pinned.model.clone(),
        effort: pinned.effort.clone(),
        stdin_input,
        prompt_bytes,
    })
}

pub fn map_one_shot_launch(
    manifest: &JsonValue,
    options: &OneShotSessionOptions,
    prompt: &str,
    request: ProcessSpawnRequest,
) -> Result<OneShotLaunch, WeftonError> {
    map_launch_with_output(manifest, options, prompt, request).map(|(launch, _)| launch)
}

pub(crate) fn map_launch_with_output(
    manifest: &JsonValue,
    options: &OneShotSessionOptions,
    prompt: &str,
    mut request: ProcessSpawnRequest,
) -> Result<(OneShotLaunch, Option<NestedOutputMap>), WeftonError> {
    let invalid = |field: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("invalid {field}"),
        details: Default::default(),
    };
    let JsonValue::Object(fields) = manifest else {
        return Err(invalid("manifest"));
    };
    let Some(JsonValue::String(command)) = fields.get("executable") else {
        return Err(invalid("executable"));
    };
    if command.is_empty() {
        return Err(invalid("executable"));
    }
    let source = if options.conversation {
        match fields.get("continuity") {
            Some(JsonValue::Object(value)) => value,
            _ if matches!(fields.get("resume_flag"), Some(JsonValue::String(flag)) if !flag.is_empty()) => {
                fields
            }
            _ => return Err(invalid("continuity")),
        }
    } else {
        fields
    };
    let key = if options.write { "write_args" } else { "args" };
    let Some(JsonValue::Array(args)) = source.get(key) else {
        return Err(invalid(key));
    };
    let nested_output = output_descriptor(manifest)?;

    let effort_template = match fields.get("effort_in_model_id") {
        None => None,
        Some(JsonValue::String(template))
            if template.contains("{model}") && template.contains("{effort}") =>
        {
            Some(template)
        }
        _ => return Err(invalid("effort_in_model_id")),
    };
    if options.effort.is_some()
        && options.model.is_none()
        && (fields.get("effort_requires_model") == Some(&JsonValue::Bool(true))
            || effort_template.is_some())
    {
        return Err(invalid("effort"));
    }
    let mut options_before_prompt = Vec::new();
    let model =
        options
            .model
            .as_ref()
            .map(|model| match (effort_template, options.effort.as_ref()) {
                (Some(template), Some(effort)) => template
                    .replace("{model}", model)
                    .replace("{effort}", effort),
                _ => model.clone(),
            });
    let effort = options.effort.clone().filter(|_| effort_template.is_none());

    let adjusted = crate::session_oneshot::OneShotSessionOptions {
        model,
        effort,
        ..options.clone()
    };
    options_before_prompt.extend(crate::oneshot_model_flags::model_effort_flags(
        manifest, &adjusted,
    )?);
    let position = match fields.get("model_position") {
        None => "last",
        Some(JsonValue::String(position))
            if ["first", "before_prompt"].contains(&position.as_str()) =>
        {
            position.as_str()
        }
        _ => return Err(invalid("model_position")),
    };
    let mut argv = Vec::with_capacity(args.len() + 4);
    if position == "first" {
        argv.append(&mut options_before_prompt);
    }
    let mut placed = false;
    for arg in args {
        let JsonValue::String(template) = arg else {
            return Err(invalid(key));
        };
        if template == "{prompt}" {
            if position == "before_prompt" {
                argv.append(&mut options_before_prompt);
            }
            argv.push(prompt.to_owned());
            placed = true;
            continue;
        }
        let mut value = template.clone();
        for (name, replacement) in &options.placeholders {
            value = value.replace(name, replacement);
        }

        if crate::oneshot_model_flags::unfilled_placeholder(&value).is_some() {
            return Err(invalid(&format!("{key} placeholder")));
        }
        argv.push(value);
    }
    if position != "first" {
        argv.extend(options_before_prompt);
    }

    if let Some(resume) = &options.resume {
        match fields.get("resume_flag") {
            None => {}
            Some(JsonValue::String(flag)) if !flag.is_empty() => {
                if resume.runtime_session_id.is_empty() {
                    return Err(invalid("runtime_session_id"));
                }
                if flag.contains("{session_id}") {
                    let mut seeded = options.placeholders.clone();
                    seeded
                        .entry("{session_id}".into())
                        .or_insert_with(|| resume.runtime_session_id.clone());
                    let mut value = flag.clone();
                    for (name, replacement) in &seeded {
                        value = value.replace(name, replacement);
                    }
                    argv.push(value);
                } else {
                    argv.push(flag.clone());
                    argv.push(resume.runtime_session_id.clone());
                }
            }
            _ => return Err(invalid("resume_flag")),
        }
    }

    if let Some(JsonValue::Object(flags)) = fields.get("option_flags") {
        let defaults = match fields.get("option_defaults") {
            None => None,
            Some(JsonValue::Object(defaults)) => Some(defaults),
            Some(_) => return Err(invalid("option_defaults")),
        };
        for (name, flag) in flags {
            let JsonValue::String(flag) = flag else {
                return Err(invalid("option_flags"));
            };
            if flag.is_empty() {
                return Err(invalid("option_flags"));
            }
            let value = match options.options.get(name) {
                Some(value) => Some(value),
                None => match defaults.and_then(|defaults| defaults.get(name)) {
                    Some(JsonValue::String(value)) => Some(value),
                    Some(_) => return Err(invalid("option_defaults")),
                    None => None,
                },
            };
            if let Some(value) = value {
                argv.push(flag.clone());
                argv.push(value.clone());
            }
        }
    }
    #[cfg(windows)]
    {
        let mut command_line = Vec::with_capacity(argv.len() + 1);
        command_line.push(command.clone());
        command_line.extend(argv.iter().cloned());
        check_command_length(&command_line, windows_command_line_limit())?;
    }
    request.command = command.clone();
    request.argv = argv;
    request.cwd = options.cwd.clone();
    Ok((
        OneShotLaunch {
            request,
            input: (!placed).then(|| prompt.to_owned()),
        },
        nested_output,
    ))
}

#[cfg(test)]
mod authorized_invocation_tests {
    use super::*;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::SpawnControls;
    use wefton_execution_ports::transport::RuntimeWriteAccess;

    fn pinned() -> PinnedMuseExpectation {
        PinnedMuseExpectation {
            program: "muse".into(),
            model: Some("model-a".into()),
            effort: Some("high".into()),
            write_access: RuntimeWriteAccess::Read,
            cwd: std::path::PathBuf::from("/tmp/fixture"),
            allowed_argv_template: vec![
                "--model".into(),
                "model-a".into(),
                "--effort".into(),
                "high".into(),
                "{prompt}".into(),
            ],
            max_prompt_bytes: 16,
            windows_cmdline_limit: 32_767,
        }
    }

    fn launch(argv: Vec<String>) -> OneShotLaunch {
        OneShotLaunch {
            request: ProcessSpawnRequest {
                command: "muse".into(),
                argv,
                cwd: std::path::PathBuf::from("/tmp/fixture"),
                environment: Default::default(),
                controls: SpawnControls::none(),
                deadline: PlatformDeadline {
                    operation_id: "op".into(),
                    phase: "fixture".into(),
                    remaining_ms: 1_000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            },
            input: None,
        }
    }

    fn valid_argv() -> Vec<String> {
        vec![
            "--model".into(),
            "model-a".into(),
            "--effort".into(),
            "high".into(),
            "hello".into(),
        ]
    }

    fn reason(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn valid_pinned_invocation_is_authorized() {
        let authorized = authorize_muse_invocation(&pinned(), &launch(valid_argv())).unwrap();
        assert_eq!(authorized.program(), "muse");
        assert_eq!(authorized.prompt_bytes(), 5);
        assert_eq!(authorized.model(), Some("model-a"));
        assert_eq!(
            format!("{authorized:?}"),
            "AuthorizedMuseInvocation(<redacted>)"
        );
    }

    #[test]
    fn mismatched_program_flags_model_and_cwd_are_refused() {
        let mut wrong_program = launch(valid_argv());
        wrong_program.request.command = "cmd.exe".into();
        assert_eq!(
            reason(&authorize_muse_invocation(&pinned(), &wrong_program).unwrap_err()),
            Some("authorized_invocation_mismatch")
        );
        let mut injected = launch(valid_argv());
        injected.request.argv.push("--danger".into());
        assert!(authorize_muse_invocation(&pinned(), &injected).is_err());
        let mut wrong_model = launch(valid_argv());
        wrong_model.request.argv[1] = "model-b".into();
        assert!(authorize_muse_invocation(&pinned(), &wrong_model).is_err());
        let mut wrong_cwd = launch(valid_argv());
        wrong_cwd.request.cwd = std::path::PathBuf::from("/tmp/other");
        assert!(authorize_muse_invocation(&pinned(), &wrong_cwd).is_err());
    }

    #[test]
    fn oversized_prompt_and_command_line_are_refused_on_any_os() {
        let mut big_prompt = launch(valid_argv());
        big_prompt.request.argv[4] = "x".repeat(17);
        assert_eq!(
            reason(&authorize_muse_invocation(&pinned(), &big_prompt).unwrap_err()),
            Some("authorized_prompt_too_large")
        );
        let mut small_limit = pinned();
        small_limit.windows_cmdline_limit = 10;
        small_limit.max_prompt_bytes = 10_000;
        assert_eq!(
            reason(&authorize_muse_invocation(&small_limit, &launch(valid_argv())).unwrap_err()),
            Some("authorized_command_line_too_large")
        );
    }

    #[test]
    fn repeated_prompt_and_stdin_prompt_are_refused() {
        let mut repeated = pinned();
        repeated.allowed_argv_template = vec![
            "--model".into(),
            "model-a".into(),
            "--effort".into(),
            "high".into(),
            "{prompt}".into(),
            "{prompt}".into(),
        ];
        let mut argv = valid_argv();
        argv.push("again".into());
        assert_eq!(
            reason(&authorize_muse_invocation(&repeated, &launch(argv)).unwrap_err()),
            Some("authorized_invocation_mismatch")
        );
        let mut stdin_launch = launch(valid_argv());
        stdin_launch.input = Some("hello".into());
        assert_eq!(
            reason(&authorize_muse_invocation(&pinned(), &stdin_launch).unwrap_err()),
            Some("authorized_invocation_mismatch")
        );
    }

    #[test]
    fn windows_length_counts_slash_expansion_and_nul_at_the_boundary() {
        let mut argv = valid_argv();
        argv[4] = "a\\\"b".into();
        let mut exact = pinned();
        exact.max_prompt_bytes = 10_000;
        exact.windows_cmdline_limit = 44;
        assert!(authorize_muse_invocation(&exact, &launch(argv.clone())).is_ok());
        exact.windows_cmdline_limit = 43;
        assert_eq!(
            reason(&authorize_muse_invocation(&exact, &launch(argv)).unwrap_err()),
            Some("authorized_command_line_too_large")
        );
        let mut raised = pinned();
        raised.max_prompt_bytes = 100_000;
        raised.windows_cmdline_limit = 100_000;
        let mut big = launch(valid_argv());
        big.request.argv[4] = "x".repeat(40_000);
        assert_eq!(
            reason(&authorize_muse_invocation(&raised, &big).unwrap_err()),
            Some("authorized_command_line_too_large")
        );
    }

    #[test]
    fn spawn_controls_are_refused() {
        let mut controlled = launch(valid_argv());
        controlled.request.controls.stdio_null = true;
        assert_eq!(
            reason(&authorize_muse_invocation(&pinned(), &controlled).unwrap_err()),
            Some("authorized_spawn_controls_denied")
        );
    }
}
