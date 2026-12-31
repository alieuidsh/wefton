use std::fmt::Write;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_setup_rules::engine::{SetupEngineResult, SetupEvaluationInput, SetupStatus};
use wefton_setup_rules::front_args::{SetupFront, SetupFrontArgs, SetupOperation};

use super::n01_front::prepare_setup;
use super::{
    PackageContext, SetupExitCode, SetupFronts, commit_confirmed_setup, setup_exit_status,
};

fn quoted(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn list(out: &mut String, items: &[String]) {
    out.push('[');
    for (at, item) in items.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        quoted(out, item);
    }
    out.push(']');
}

fn optional(out: &mut String, value: Option<&str>) {
    match value {
        Some(text) => quoted(out, text),
        None => out.push_str("null"),
    }
}

fn status_text(status: &SetupStatus) -> &'static str {
    match status {
        SetupStatus::Questions => "questions",
        SetupStatus::Invalid => "invalid",
        SetupStatus::Cancelled => "cancelled",
        SetupStatus::Blocked => "blocked",
        SetupStatus::PreparationRequired => "preparation-required",
        SetupStatus::ConfirmationRequired => "confirmation-required",
        SetupStatus::Confirm => "confirm",
        SetupStatus::Ready => "ready",
    }
}

struct Report<'a> {
    outcome: &'a str,
    code: SetupExitCode,
    result: Option<&'a SetupEngineResult>,
    missing: Vec<String>,
    answers_example: Option<String>,
    committed: Vec<String>,
    error: Option<&'a str>,
}

impl<'a> Report<'a> {
    fn new(outcome: &'a str, code: SetupExitCode, result: Option<&'a SetupEngineResult>) -> Self {
        Report {
            outcome,
            code,
            result,
            missing: Vec::new(),
            answers_example: None,
            committed: Vec::new(),
            error: None,
        }
    }
    fn missing(mut self, missing: Vec<String>) -> Self {
        self.missing = missing;
        self
    }
    fn answers_example(mut self, example: Option<String>) -> Self {
        self.answers_example = example;
        self
    }
}

/// A paste-ready answers-file fragment for the missing answers: naming
/// the keys was not enough, their form stayed a guess (A4/B3/T10).
/// Items no answers file can fix (a runtime to probe, a sign-in, a
/// block) contribute nothing; `None` means there is no answers fix.
fn answers_example(missing: &[String], input: &SetupEvaluationInput) -> Option<String> {
    let has = |key: &str| missing.iter().any(|item| item == key);
    let mut parts = Vec::new();
    for key in ["useDefaults", "environmentReady"] {
        if has(key) {
            parts.push(format!("\"{key}\":true"));
        }
    }
    if has("loginRuntimes") {
        let mut ids = input.offered_runtimes.clone();
        for id in &input.signed_in_runtimes {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let mut values = String::new();
        list(&mut values, &ids);
        parts.push(format!("\"loginRuntimes\":{values}"));
    }
    if has("skillsTarget") {
        parts.push("\"skillsTarget\":\"skip\"".to_string());
    }
    for key in ["skillsConfirmed", "confirm"] {
        if has(key) {
            parts.push(format!("\"{key}\":true"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{{{}}}", parts.join(",")))
}

fn render(report: &Report) -> String {
    let mut out = String::from("{\"front\":\"machine\",\"outcome\":");
    quoted(&mut out, report.outcome);
    let _ = write!(out, ",\"exit\":{}", setup_exit_status(report.code));
    if report
        .missing
        .iter()
        .any(|item| item == "no_runtime_probed")
    {
        out.push_str(",\"reasonCode\":\"no_runtime_probed\"");
    }
    let exit = setup_exit_status(report.code);
    if exit != 0 {
        let reason = report
            .missing
            .first()
            .map_or(report.outcome, String::as_str);
        out.push_str(",\"ok\":false,\"code\":");
        quoted(
            &mut out,
            match exit {
                2 => "usage_error",
                3 => "not_available",
                6 => "refused",
                _ => "failed",
            },
        );
        out.push_str(",\"reason\":");
        quoted(&mut out, reason);
        out.push_str(",\"message\":");
        let fallback = format!("setup stopped: {}", report.outcome);
        quoted(&mut out, report.error.unwrap_or(&fallback));
        out.push_str(",\"messageZh\":");
        quoted(&mut out, &format!("安裝未完成（原因代碼：{reason}）"));
    }
    out.push_str(",\"status\":");
    optional(&mut out, report.result.map(|r| status_text(&r.status)));
    out.push_str(",\"plan\":");
    match report.result {
        Some(result) => {
            out.push_str("{\"dataDir\":");
            optional(&mut out, result.resolved_data_dir.as_deref());
            out.push_str(",\"runtime\":");
            optional(&mut out, result.answers.runtime.as_deref());
            out.push_str(",\"sandbox\":");
            optional(&mut out, result.answers.sandbox.as_deref());
            out.push_str(",\"writes\":");
            let writes: Vec<String> = result
                .writes
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            list(&mut out, &writes);
            out.push('}');
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"missing\":");
    list(&mut out, &report.missing);
    // The questions an agent running setup puts to its person, those
    // of this step together in one message with a recommendation.
    out.push_str(",\"questions\":[");
    if let Some(result) = report.result {
        for (at, question) in result
            .questions
            .iter()
            .filter(|q| !q.choices.is_empty())
            .enumerate()
        {
            if at > 0 {
                out.push(',');
            }
            out.push_str("{\"id\":");
            quoted(&mut out, &question.id);
            out.push_str(",\"label\":");
            quoted(&mut out, &question.label);
            out.push_str(",\"explanation\":");
            quoted(&mut out, &question.explanation);
            out.push_str(",\"default\":");
            optional(&mut out, question.default.as_deref());
            out.push_str(",\"choices\":");
            list(&mut out, &question.choices);
            out.push_str(",\"notice\":");
            optional(&mut out, question.notice.as_deref());
            out.push('}');
        }
    }
    out.push(']');
    let notices: Vec<_> = report
        .result
        .into_iter()
        .flat_map(|r| &r.questions)
        .filter(|q| q.choices.is_empty())
        .filter_map(|q| q.notice.clone())
        .collect();
    if !notices.is_empty() {
        out.push_str(",\"notices\":");
        list(&mut out, &notices);
    }
    if let Some(example) = &report.answers_example {
        out.push_str(",\"answersExample\":");
        out.push_str(example);
    }
    out.push_str(",\"fieldErrors\":[");
    let errors = report.result.iter().flat_map(|r| r.field_errors.iter());
    for (at, error) in errors.enumerate() {
        if at > 0 {
            out.push(',');
        }
        out.push_str("{\"field\":");
        quoted(&mut out, &error.field_id);
        out.push_str(",\"allowed\":");
        list(&mut out, &error.allowed_values);
        out.push('}');
    }
    out.push_str("],\"committed\":");
    list(&mut out, &report.committed);
    out.push_str(",\"error\":");
    optional(&mut out, report.error);
    out.push('}');
    out
}

fn answer_text<'a>(input: &'a SetupEvaluationInput, key: &str) -> Option<&'a str> {
    match &input.answers {
        JsonValue::Object(map) => match map.get(key) {
            Some(JsonValue::String(text)) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

fn answered(input: &SetupEvaluationInput, key: &str) -> bool {
    matches!(&input.answers, JsonValue::Object(map) if map.contains_key(key))
}

fn missing_items(result: &SetupEngineResult, input: &SetupEvaluationInput) -> Vec<String> {
    let mut missing = Vec::new();
    match result.status {
        SetupStatus::Questions => missing.push("useDefaults".to_string()),
        SetupStatus::PreparationRequired => {
            let answers = &result.answers;
            if answers.runtime.is_none() {
                if !input.offered_runtimes.is_empty() && input.signed_in_runtimes.is_empty() {
                    for id in &input.offered_runtimes {
                        // Pi has no vendor sign-in: it is chosen in
                        // the CLI question, not signed in.
                        if id == wefton_setup_rules::engine::PI_RUNTIME {
                            continue;
                        }
                        missing.push(format!("signin:{id}"));
                    }
                } else {
                    missing.push("no_runtime_probed".to_string());
                }
            }
            let defaults_flow = answers.use_defaults == Some(true);
            if answers.environment_ready != Some(true) && !defaults_flow {
                missing.push("environmentReady".to_string());
            }
            if answers.skills_target.is_none() && !defaults_flow {
                missing.push("skillsTarget".to_string());
            }
            if !answered(input, "loginRuntimes") && !defaults_flow {
                missing.push("loginRuntimes".to_string());
            }
            if answers.skills_target.is_some()
                && answers.skills_target.as_deref() != Some("skip")
                && answers.skills_confirmed != Some(true)
            {
                missing.push("skillsConfirmed".to_string());
            }
        }
        SetupStatus::ConfirmationRequired
        | SetupStatus::Confirm
        | SetupStatus::Cancelled
        | SetupStatus::Ready => missing.push("confirm".to_string()),
        SetupStatus::Blocked => missing.push("blocked".to_string()),
        SetupStatus::Invalid => {}
    }
    missing
}

fn missing_sign_in(
    result: &SetupEngineResult,
    input: &SetupEvaluationInput,
) -> Option<Vec<String>> {
    let only_runtime = !result.field_errors.is_empty()
        && result
            .field_errors
            .iter()
            .all(|error| error.field_id == "runtime");
    let runtime = wefton_setup_rules::engine::runtime_answer(answer_text(input, "runtime")?);
    let offered = input.offered_runtimes.iter().any(|id| id == runtime);
    let unsigned = !input.signed_in_runtimes.iter().any(|id| id == runtime);
    (only_runtime && offered && unsigned).then(|| vec![format!("signin:{runtime}")])
}

fn run_skills_copy_before_commit(
    fronts: &SetupFronts,
    _args: &SetupFrontArgs,
    input: &SetupEvaluationInput,
    result: &SetupEngineResult,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), WeftonError> {
    let selected = result.answers.skills_target.clone();
    let Some(target) = selected else {
        return Ok(());
    };
    if target == "skip" || result.answers.skills_confirmed != Some(true) {
        return Ok(());
    }
    let operation_args = SetupFrontArgs {
        front: SetupFront::Operation,
        operation: Some(SetupOperation::SkillsCopy),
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
        id: None,
        target: Some(target),
        overwrite: result.answers.skills_overwrite == Some(true),
        confirmed: true,
    };
    let outcome = crate::operations::run_setup_operation(
        &fronts._operations,
        SetupOperation::SkillsCopy,
        &operation_args,
        input.defaults.data_dir.as_deref().map(std::path::Path::new),
    );
    match outcome {
        Ok(JsonValue::Object(fields)) if fields.get("copied") == Some(&JsonValue::Bool(true)) => {
            Ok(())
        }
        Err(error) => {
            let mut report = Report::new("failed", SetupExitCode::MissingItems, Some(result));
            report.error = Some(&error.message);
            on_line(&render(&report));
            Err(error)
        }
        Ok(_) => {
            let error = wefton_error(
                ErrorCode::InvalidInput,
                "Skill copy did not complete; setup is not committed. / 技能複製尚未完成；設定不會提交。",
                &Default::default(),
                &wefton_foundation::redact::held_value_registry(),
            );
            let mut report = Report::new("failed", SetupExitCode::MissingItems, Some(result));
            report.error = Some(&error.message);
            on_line(&render(&report));
            Err(error)
        }
    }
}

pub(super) fn route_machine(
    fronts: &SetupFronts,
    args: &SetupFrontArgs,
    positionals: &[String],
    package: &PackageContext,
    input: &SetupEvaluationInput,
    on_line: &mut dyn FnMut(&str),
) -> Result<SetupExitCode, WeftonError> {
    let result = match prepare_setup(args, positionals, package, input) {
        Ok(result) => result,
        Err(error) if error.code == ErrorCode::Forbidden => {
            let mut report = Report::new("refused", SetupExitCode::RefusedTerminal, None);
            report.error = Some(&error.message);
            on_line(&render(&report));
            return Ok(SetupExitCode::RefusedTerminal);
        }
        Err(error) if error.code == ErrorCode::InvalidInput => {
            let mut report = Report::new("invalid", SetupExitCode::Invalid, None);
            report.error = Some(&error.message);
            on_line(&render(&report));
            return Ok(SetupExitCode::Invalid);
        }
        Err(error) => return Err(error),
    };
    if result.status == SetupStatus::Invalid {
        let (code, report) = match missing_sign_in(&result, input) {
            Some(missing) => (
                SetupExitCode::MissingItems,
                Report::new("missing", SetupExitCode::MissingItems, Some(&result)).missing(missing),
            ),
            None => (
                SetupExitCode::Invalid,
                Report::new("invalid", SetupExitCode::Invalid, Some(&result)),
            ),
        };
        on_line(&render(&report));
        return Ok(code);
    }
    if result.status != SetupStatus::Ready || !args.confirm {
        let outcome = if result.status == SetupStatus::Ready {
            "planned"
        } else {
            "missing"
        };
        let missing = missing_items(&result, input);
        let example = answers_example(&missing, input);
        let report = Report::new(outcome, SetupExitCode::MissingItems, Some(&result))
            .missing(missing)
            .answers_example(example);
        on_line(&render(&report));
        return Ok(SetupExitCode::MissingItems);
    }
    let Some(command) = fronts.installed_command.as_deref() else {
        return Err(wefton_error(
            ErrorCode::Unsupported,
            "the installed command path is not bound to the setup front",
            &Default::default(),
            &wefton_foundation::redact::held_value_registry(),
        ));
    };
    run_skills_copy_before_commit(fronts, args, input, &result, on_line)?;
    match commit_confirmed_setup(fronts, &result, command) {
        Ok(paths) => {
            let mut report = Report::new("committed", SetupExitCode::Done, Some(&result));
            report.committed = paths.iter().map(|p| p.display().to_string()).collect();
            on_line(&render(&report));
            Ok(SetupExitCode::Done)
        }
        Err(error) => {
            let code = if error.code == ErrorCode::InvalidInput {
                SetupExitCode::Invalid
            } else {
                SetupExitCode::MissingItems
            };
            let mut report = Report::new("failed", code, Some(&result));
            report.error = Some(&error.message);
            on_line(&render(&report));
            Err(error)
        }
    }
}
