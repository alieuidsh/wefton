#[path = "n01_front.rs"]
pub mod n01_front;
#[cfg(test)]
#[path = "n01_front_absence_tests.rs"]
mod n01_front_absence_tests;
#[path = "n01_setup_route.rs"]
mod n01_setup_route;

use std::collections::BTreeMap;

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::bounded_run::{Elapsed, new_elapsed};
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::setup::SetupScreen;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError, canonical_body_digest};
use wefton_setup_rules::engine::{
    SetupEngineResult, SetupEvaluationInput, SetupQuestion, SetupStatus, evaluate_setup,
};
use wefton_setup_rules::front_args::SetupOperation;
use wefton_setup_rules::i18n::SetupLanguage;

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum SetupExitCode {
    Done,
    Invalid,
    MissingItems,
    RefusedTerminal,
}

pub fn setup_exit_status(code: crate::front::SetupExitCode) -> i32 {
    match code {
        crate::front::SetupExitCode::Done => 0,
        crate::front::SetupExitCode::Invalid => 2,
        crate::front::SetupExitCode::MissingItems => 3,
        crate::front::SetupExitCode::RefusedTerminal => 6,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum PackageContextStatus {
    Packaged,
    Unpackaged,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageContext {
    pub status: crate::front::PackageContextStatus,
    pub pid: u32,
}

pub const QUERY_BUDGET_MS: u64 = 15_000;
pub const QUERY_OPERATION: &str = "setup-package-context";
pub const QUERY_PHASE: &str = "package-context";
const MAX_JSON_DEPTH: usize = 32;

pub fn detect_package_context(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    os: &str,
    cwd: std::path::PathBuf,
    environment: wefton_contracts::child_env::ChildEnvironment,
) -> Result<crate::front::PackageContext, wefton_foundation::core_error::WeftonError> {
    detect_with(process, os, || query_request(cwd, environment), new_elapsed)
}

pub fn detect_package_context_with_elapsed(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    os: &str,
    cwd: std::path::PathBuf,
    environment: wefton_contracts::child_env::ChildEnvironment,
    elapsed: &wefton_execution_ports::bounded_run::Elapsed,
) -> Result<crate::front::PackageContext, wefton_foundation::core_error::WeftonError> {
    detect_with(
        process,
        os,
        || query_request(cwd, environment),
        || elapsed.clone(),
    )
}

fn detect_with(
    process: &dyn ProcessPort,
    os: &str,
    prepare: impl FnOnce() -> ProcessSpawnRequest,
    origin: impl FnOnce() -> Elapsed,
) -> Result<PackageContext, WeftonError> {
    if os != "win32" {
        return Ok(PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        });
    }
    let spawn = prepare();
    let elapsed = origin();
    Ok(query_identity(process, &spawn, &elapsed)?.unwrap_or_else(unknown_context))
}

fn unknown_context() -> PackageContext {
    PackageContext {
        status: PackageContextStatus::Unknown,
        pid: 0,
    }
}

fn query_deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: QUERY_OPERATION.to_string(),
        phase: QUERY_PHASE.to_string(),
        remaining_ms: QUERY_BUDGET_MS,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn query_request(
    cwd: std::path::PathBuf,
    environment: wefton_contracts::child_env::ChildEnvironment,
) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "powershell.exe".to_string(),
        argv: [
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            "package-context.ps1",
            "-Inspect",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect(),
        cwd,
        environment,
        deadline: query_deadline(),
    }
}

fn query_identity(
    process: &dyn ProcessPort,
    spawn: &ProcessSpawnRequest,
    elapsed: &Elapsed,
) -> Result<Option<PackageContext>, WeftonError> {
    let Some(outcome) = wefton_execution_ports::bounded_run::run_port_or_none_with_elapsed(
        process, spawn, elapsed,
    )?
    else {
        return Ok(None);
    };
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        wefton_foundation::eprintln_clean!("setup package context query cleanup unconfirmed");
        return Ok(Some(unknown_context()));
    }
    if outcome.timed_out || outcome.exit_code != Some(0) {
        return Ok(None);
    }
    Ok(identity_record(&outcome.stdout))
}

fn identity_record(bytes: &[u8]) -> Option<PackageContext> {
    let JsonValue::Object(fields) = parse_json(bytes)? else {
        return None;
    };
    let status = match fields.get("status")? {
        JsonValue::String(text) => match text.as_str() {
            "packaged" => PackageContextStatus::Packaged,
            "unpackaged" => PackageContextStatus::Unpackaged,
            "unknown" => PackageContextStatus::Unknown,
            _ => return None,
        },
        _ => return None,
    };
    let pid = match fields.get("pid") {
        Some(JsonValue::Number(number)) => {
            match number.as_u64().and_then(|n| u32::try_from(n).ok()) {
                Some(pid) => pid,
                None => return Some(unknown_context()),
            }
        }
        _ => return Some(unknown_context()),
    };
    Some(PackageContext { status, pid })
}

fn parse_json(bytes: &[u8]) -> Option<JsonValue> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = JsonReader { text, at: 0 };
    let value = reader.value(0)?;
    reader.skip_ws();
    (reader.at == text.len()).then_some(value)
}

struct JsonReader<'a> {
    text: &'a str,
    at: usize,
}

impl JsonReader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        if self.peek()? != byte {
            return None;
        }
        self.at += 1;
        Some(())
    }

    fn word(&mut self, word: &str) -> Option<()> {
        let end = self.at.checked_add(word.len())?;
        if self.text.as_bytes().get(self.at..end)? != word.as_bytes() {
            return None;
        }
        self.at = end;
        Some(())
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(JsonValue::String),
            b't' => self.word("true").map(|()| JsonValue::Bool(true)),
            b'f' => self.word("false").map(|()| JsonValue::Bool(false)),
            b'n' => self.word("null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<JsonValue> {
        self.eat(b'{')?;
        let mut fields = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Some(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            self.eat(b':')?;
            let value = self.value(depth + 1)?;
            fields.insert(key, value);
            self.skip_ws();
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(JsonValue::Object(fields));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<JsonValue> {
        self.eat(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.peek()? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let ch = self.text.get(self.at..)?.chars().next()?;
            self.at += ch.len_utf8();
            match ch {
                '"' => return Some(out),
                '\\' => out.push(self.escape()?),
                control if (control as u32) < 0x20 => return None,
                other => out.push(other),
            }
        }
    }

    fn escape(&mut self) -> Option<char> {
        let ch = self.text.get(self.at..)?.chars().next()?;
        self.at += ch.len_utf8();
        match ch {
            '"' | '\\' | '/' => Some(ch),
            'b' => Some('\u{8}'),
            'f' => Some('\u{c}'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'u' => {
                let high = self.hex4()?;
                if (0xD800..0xDC00).contains(&high) {
                    self.word("\\u")?;
                    let low = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&low) {
                        return None;
                    }
                    char::from_u32(0x1_0000 + ((high - 0xD800) << 10) + (low - 0xDC00))
                } else {
                    char::from_u32(high)
                }
            }
            _ => None,
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let end = self.at.checked_add(4)?;
        let digits = self.text.get(self.at..end)?;
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.at = end;
        u32::from_str_radix(digits, 16).ok()
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek()? {
            b'0' => self.at += 1,
            b'1'..=b'9' => {
                self.digits();
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        JsonNumber::parse_json_token(self.text.get(start..self.at)?).map(JsonValue::Number)
    }
}

#[derive(Clone)]
pub struct SetupFronts {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _operations: std::sync::Arc<crate::operations::SetupOperations>,
    _os_user: String,
    commit_writer: Option<std::sync::Arc<dyn n01_front::SetupCommitWriter>>,
    answers_reader: Option<AnswersReader>,
    installed_command: Option<std::path::PathBuf>,
}

pub type AnswersReader = std::sync::Arc<dyn Fn(&std::path::Path) -> Option<Vec<u8>> + Send + Sync>;

pub fn setup_fronts(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    operations: std::sync::Arc<crate::operations::SetupOperations>,
    os_user: String,
) -> crate::front::SetupFronts {
    SetupFronts {
        _state: state,
        _operations: operations,
        _os_user: os_user,
        commit_writer: None,
        answers_reader: None,
        installed_command: None,
    }
}

pub fn ui_front_supported(os: &str) -> bool {
    os == "win32"
}

pub fn route_setup_front(
    _fronts: &crate::front::SetupFronts,
    _args: &wefton_setup_rules::front_args::SetupFrontArgs,
    _positionals: &[String],
    _package: &crate::front::PackageContext,
    _input: &wefton_setup_rules::engine::SetupEvaluationInput,
    _prompt: &mut dyn FnMut(
        &wefton_setup_rules::engine::SetupQuestion,
    )
        -> Result<Option<String>, wefton_foundation::core_error::WeftonError>,
    _on_line: &mut dyn FnMut(&str),
) -> Result<crate::front::SetupExitCode, wefton_foundation::core_error::WeftonError> {
    use wefton_setup_rules::front_args::{SetupFront, validate_front_args};
    validate_front_args(_args, _positionals)?;
    if _package.status == PackageContextStatus::Packaged && _args.front != SetupFront::Ui {
        _on_line(r#"{"status":"blocked","reasonCode":"packagedTerminal"}"#);
        return Ok(SetupExitCode::RefusedTerminal);
    }
    if _package.status == PackageContextStatus::Unknown {
        _on_line("Warning: package context unknown");
    }
    if _args.front == SetupFront::Operation {
        let operation = _args.operation.clone().ok_or_else(owner_unavailable)?;
        let login_start = operation == SetupOperation::LoginStart;
        let result = crate::operations::run_setup_operation(
            &_fronts._operations,
            operation,
            _args,
            _input
                .defaults
                .data_dir
                .as_deref()
                .map(std::path::Path::new),
        )?;
        let exit = crate::operations::operation_exit_code(&result);
        if login_start
            && exit == SetupExitCode::Done
            && let JsonValue::Object(fields) = &result
            && let Some(JsonValue::String(id)) = fields.get("id")
            && !id.is_empty()
        {
            let start = JsonValue::Object(BTreeMap::from([(
                "id".into(),
                JsonValue::String(id.clone()),
            )]));
            emit_json(&start, _on_line)?;
            let mut output = Ok(());
            let exit =
                crate::operations::poll_login_status(&_fronts._operations, id, &mut |status| {
                    if output.is_ok() {
                        output = emit_json(status, _on_line);
                    }
                })?;
            output?;
            return Ok(exit);
        }
        emit_json(&result, _on_line)?;
        return Ok(exit);
    }
    if _args.front == SetupFront::Ui {
        if cfg!(target_os = "windows") {
            let mut error = owner_unavailable();
            error.message = "Setup UI launcher is unavailable (web.unsupported)".into();
            error.details.insert(
                "reasonCode".into(),
                JsonValue::String("web.unsupported".into()),
            );
            return Err(error);
        }
        _on_line("web.unsupported");
        _on_line("wefton setup");
        return Ok(SetupExitCode::Invalid);
    }
    let mut input = _input.clone();
    if let Some(path) = &_args.answers_file {
        input.answers = _fronts
            .answers_reader
            .as_ref()
            .and_then(|read| read(path))
            .and_then(|bytes| parse_json(&bytes))
            .unwrap_or(JsonValue::Null);
    }
    if let JsonValue::Object(ref mut answers) = input.answers {
        if _args.defaults {
            answers.insert("useDefaults".into(), JsonValue::Bool(true));
        }
        if _args.confirm {
            answers.insert("confirm".into(), JsonValue::Bool(true));
        }
        if let Some(runtime) = &_args.runtime {
            answers.insert(
                "runtime".into(),
                JsonValue::String(wefton_setup_rules::engine::runtime_answer(runtime).to_owned()),
            );
        }
        if let Some(path) = &_args.sandbox {
            answers.insert(
                "sandbox".into(),
                JsonValue::String(path.to_string_lossy().into_owned()),
            );
        }
        if let Some(mode) = &_args.review {
            answers.insert("review".into(), JsonValue::String(mode.clone()));
        }
    }
    let lang = wefton_setup_rules::i18n::language_for_locale(_args.lang.as_deref().unwrap_or("en"));
    let interactive = _args.front == SetupFront::Text
        && !_args.defaults
        && _args.answers_file.is_none()
        && !_args.json;
    let result = evaluate_wizard(&mut input, lang, interactive, _prompt)?;
    if result.status == SetupStatus::Ready {
        let installed = _fronts
            .installed_command
            .as_deref()
            .ok_or_else(owner_unavailable)?;
        commit_confirmed_setup(_fronts, &result, installed)?;
    }
    let status = match result.status {
        SetupStatus::Questions => "questions",
        SetupStatus::Invalid => "invalid",
        SetupStatus::Cancelled => "cancelled",
        SetupStatus::Blocked => "blocked",
        SetupStatus::PreparationRequired => "preparationRequired",
        SetupStatus::ConfirmationRequired => "confirmationRequired",
        SetupStatus::Confirm => "confirm",
        SetupStatus::Ready => "ready",
    };
    let errors = result
        .field_errors
        .iter()
        .map(|e| {
            JsonValue::Object(std::collections::BTreeMap::from([
                ("fieldId".into(), JsonValue::String(e.field_id.clone())),
                ("code".into(), JsonValue::String(e.code.clone())),
                (
                    "allowedValues".into(),
                    JsonValue::Array(
                        e.allowed_values
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
            ]))
        })
        .collect();
    let unfinished =
        _args.confirm && !matches!(result.status, SetupStatus::Ready | SetupStatus::Invalid);
    let mut fields = std::collections::BTreeMap::from([
        ("status".into(), JsonValue::String(status.into())),
        ("explanation".into(), JsonValue::String(result.explanation)),
        ("fieldErrors".into(), JsonValue::Array(errors)),
    ]);
    if unfinished {
        fields.insert("reasonCode".into(), JsonValue::String(status.into()));
    }
    emit_json(&JsonValue::Object(fields), _on_line)?;
    Ok(if result.status == SetupStatus::Invalid {
        SetupExitCode::Invalid
    } else if unfinished {
        SetupExitCode::MissingItems
    } else {
        SetupExitCode::Done
    })
}

fn evaluate_wizard(
    input: &mut SetupEvaluationInput,
    lang: SetupLanguage,
    interactive: bool,
    prompt: &mut dyn FnMut(&SetupQuestion) -> Result<Option<String>, WeftonError>,
) -> Result<SetupEngineResult, WeftonError> {
    let mut result = evaluate_setup(input, SetupScreen::Welcome, lang.clone())?;
    for screen in [
        SetupScreen::Agents,
        SetupScreen::Environment,
        SetupScreen::Skills,
        SetupScreen::Login,
        SetupScreen::Setting,
        SetupScreen::Review,
    ] {
        if matches!(
            result.status,
            SetupStatus::Invalid | SetupStatus::Cancelled | SetupStatus::Blocked
        ) {
            break;
        }
        result = evaluate_setup(input, screen.clone(), lang.clone())?;
        if interactive
            && screen == SetupScreen::Setting
            && let JsonValue::Object(answers) = &mut input.answers
        {
            for question in &result.questions {
                // A question with no choices is not asked (a machine
                // that cannot run the model; no CLI eligible yet):
                // its notice says why.
                if question.choices.is_empty() {
                    continue;
                }
                if !answers.contains_key(&question.id)
                    && let Some(value) = prompt(question)?
                {
                    answers.insert(question.id.clone(), JsonValue::String(value));
                }
            }
            result = evaluate_setup(input, screen, lang.clone())?;
        }
    }
    Ok(result)
}

fn emit_json(value: &JsonValue, on_line: &mut dyn FnMut(&str)) -> Result<(), WeftonError> {
    let (bytes, _) = canonical_body_digest(value)?;
    let json = String::from_utf8(bytes).map_err(|_| owner_unavailable())?;
    on_line(&json);
    Ok(())
}

pub fn route_machine_front(
    fronts: &crate::front::SetupFronts,
    args: &wefton_setup_rules::front_args::SetupFrontArgs,
    positionals: &[String],
    package: &crate::front::PackageContext,
    input: &wefton_setup_rules::engine::SetupEvaluationInput,
    on_line: &mut dyn FnMut(&str),
) -> Result<crate::front::SetupExitCode, wefton_foundation::core_error::WeftonError> {
    if args.front != wefton_setup_rules::front_args::SetupFront::Machine {
        return Err(n01_front::unavailable());
    }
    n01_setup_route::route_machine(fronts, args, positionals, package, input, on_line)
}

pub fn commit_confirmed_setup(
    fronts: &crate::front::SetupFronts,
    result: &wefton_setup_rules::engine::SetupEngineResult,
    installed_command: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
    n01_front::commit_setup(fronts.commit_writer.as_deref(), result, installed_command)
}

impl SetupFronts {
    pub fn with_commit_writer(
        mut self,
        writer: std::sync::Arc<dyn n01_front::SetupCommitWriter>,
    ) -> Self {
        self.commit_writer = Some(writer);
        self
    }

    pub fn with_answers_reader(mut self, reader: AnswersReader) -> Self {
        self.answers_reader = Some(reader);
        self
    }

    pub fn with_installed_command(mut self, command: std::path::PathBuf) -> Self {
        self.installed_command = Some(command);
        self
    }
}

fn owner_unavailable() -> wefton_foundation::core_error::WeftonError {
    n01_front::unavailable()
}

#[cfg(all(test, target_os = "linux"))]
mod procleak_tests {
    use super::*;

    #[test]
    fn unconfirmed_close_is_unknown() {
        let process = crate::backend::unconfirmed_tests::Unconfirmed;
        let dir = tempfile::tempdir().expect("unconfirmed probe scratch runs");
        let spawn = query_request(dir.path().to_path_buf(), Default::default());
        assert_eq!(
            query_identity(
                &process,
                &spawn,
                &wefton_execution_ports::bounded_run::new_elapsed()
            )
            .unwrap(),
            Some(unknown_context())
        );
    }
}

#[test]
fn pmg41_origin_after_request() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    let port = wefton_testkit::FakeProcess::new();
    let time = Arc::new(AtomicU64::new(0));
    for (os, pause) in [("win32", 1500), ("win32", 16000), ("linux", 0)] {
        let mut origin_at = None;
        let result = detect_with(
            &port,
            os,
            || {
                let req = query_request(Default::default(), Default::default());
                assert_eq!(req.deadline.remaining_ms, 15000);
                time.fetch_add(pause, Ordering::SeqCst);
                req
            },
            || {
                let start = time.load(Ordering::SeqCst);
                origin_at = Some(start);
                let clock = time.clone();
                Arc::new(move || {
                    std::time::Duration::from_millis(clock.load(Ordering::SeqCst) - start)
                })
            },
        )
        .unwrap();
        if os == "win32" {
            assert_eq!(port.take_seen(), ["ProcessPort::spawn"]);
            assert_eq!(origin_at, Some(time.load(Ordering::SeqCst)));
            assert_eq!(result, unknown_context());
        } else {
            assert!(port.take_seen().is_empty());
            assert!(origin_at.is_none());
            assert_eq!(result.status, PackageContextStatus::Unpackaged);
        }
    }
}
