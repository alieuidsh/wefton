#[path = "n01_r1b/fakes.rs"]
mod fakes;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;

use fakes::{fronts_over, parse};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_setup::front::n01_front::SetupCommitWriter;
use wefton_setup::front::{
    PackageContext, PackageContextStatus, SetupExitCode, route_machine_front, setup_exit_status,
};
use wefton_setup_rules::engine::{SetupEngineResult, SetupEvaluationInput, setup_defaults};

#[derive(Default)]
struct CountingWriter {
    calls: Mutex<Vec<(PathBuf, String)>>,
}

impl SetupCommitWriter for CountingWriter {
    fn commit(
        &self,
        context: &Path,
        context_json: &str,
        _sandbox: Option<&Path>,
        _result: &SetupEngineResult,
    ) -> Result<(), WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((context.to_path_buf(), context_json.to_string()));
        Ok(())
    }
}

fn object(fields: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn host_path(unix: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{unix}"))
    } else {
        PathBuf::from(unix)
    }
}

fn ready_answers() -> JsonValue {
    object(&[
        ("environmentReady", JsonValue::Bool(true)),
        ("skillsTarget", JsonValue::String("skip".to_string())),
        ("loginRuntimes", JsonValue::Array(Vec::new())),
    ])
}

fn input(answers: JsonValue, signed_in: &[&str], offered: &[&str]) -> SetupEvaluationInput {
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(&host_path("/data"), None),
        signed_in_runtimes: signed_in.iter().map(|s| s.to_string()).collect(),
        offered_runtimes: offered.iter().map(|s| s.to_string()).collect(),
        meaning_machine: None,
    }
}

fn package(status: PackageContextStatus) -> PackageContext {
    PackageContext { status, pid: 0 }
}

struct Outcome {
    code: Result<SetupExitCode, WeftonError>,
    lines: Vec<String>,
    commits: Vec<(PathBuf, String)>,
}

fn run(words: &[&str], answers: JsonValue, status: PackageContextStatus) -> Outcome {
    run_offered(words, answers, status, &[])
}

fn run_offered(
    words: &[&str],
    answers: JsonValue,
    status: PackageContextStatus,
    offered: &[&str],
) -> Outcome {
    run_evaluated(words, answers, status, &[], offered)
}

fn run_evaluated(
    words: &[&str],
    answers: JsonValue,
    status: PackageContextStatus,
    signed_in: &[&str],
    offered: &[&str],
) -> Outcome {
    let (args, positionals) = parse(words).expect("flags parse");
    let writer = Arc::new(CountingWriter::default());
    let fronts = fronts_over(Arc::new(wefton_testkit::FakeStatePorts::new()))
        .with_installed_command(host_path("/opt/wefton/wefton"))
        .with_commit_writer(writer.clone());
    let mut lines = Vec::new();
    let code = route_machine_front(
        &fronts,
        &args,
        &positionals,
        &package(status),
        &input(answers, signed_in, offered),
        &mut |line| lines.push(line.to_string()),
    );
    let commits = writer.calls.lock().unwrap().clone();
    Outcome {
        code,
        lines,
        commits,
    }
}

#[test]
fn r1b_machine_front_confirm_commits() {
    let out = run_evaluated(
        &["--machine", "--defaults", "--confirm"],
        runtime_answers("codex"),
        PackageContextStatus::Unpackaged,
        &["codex"],
        &["codex"],
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::Done);
    assert_eq!(setup_exit_status(code), 0);
    assert_eq!(out.commits.len(), 1, "the writer is called exactly once");
    let context = host_path("/data").join("context.json");
    assert_eq!(out.commits[0].0, context);
    assert_eq!(out.lines.len(), 1, "one JSON line");
    assert!(out.lines[0].contains("\"outcome\":\"committed\""));
    assert!(out.lines[0].contains(&context.to_string_lossy().replace('\\', "\\\\")));
    assert!(out.lines[0].contains("\"exit\":0"));
}

#[test]
fn r1b_machine_front_without_confirm_commits_nothing() {
    let out = run_evaluated(
        &["--machine", "--defaults"],
        runtime_answers("codex"),
        PackageContextStatus::Unpackaged,
        &["codex"],
        &["codex"],
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::MissingItems);
    assert!(out.commits.is_empty(), "no commit without --confirm");
    assert_eq!(out.lines.len(), 1);
    assert!(out.lines[0].contains("\"plan\":{"), "{}", out.lines[0]);
    assert!(out.lines[0].contains("\"committed\":[]"));
    assert!(out.lines[0].contains("\"confirm\""));
}

#[test]
fn r1b_confirm_without_probed_runtime_returns_missing_without_commit() {
    let out = run(
        &["--machine", "--defaults", "--confirm"],
        ready_answers(),
        PackageContextStatus::Unpackaged,
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::MissingItems);
    assert_eq!(setup_exit_status(code), 3);
    assert!(out.commits.is_empty());
    assert_eq!(out.lines.len(), 1);
    assert!(
        out.lines[0].contains(r#""reasonCode":"no_runtime_probed""#),
        "{}",
        out.lines[0]
    );
    assert!(
        out.lines[0].contains(r#""runtime":null"#),
        "{}",
        out.lines[0]
    );
}

#[test]
fn r1b_missing_items_exit_3() {
    let out = run(
        &["--machine"],
        object(&[]),
        PackageContextStatus::Unpackaged,
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::MissingItems);
    assert_eq!(setup_exit_status(code), 3);
    assert!(out.commits.is_empty());
    assert!(out.lines[0].contains("useDefaults"), "{}", out.lines[0]);

    let unsigned = run_offered(
        &["--machine", "--defaults", "--confirm"],
        runtime_answers("codex"),
        PackageContextStatus::Unpackaged,
        &["codex"],
    );
    assert_eq!(unsigned.code.expect("routes"), SetupExitCode::MissingItems);
    assert!(unsigned.commits.is_empty());
    assert!(
        unsigned.lines[0].contains("signin:codex"),
        "{}",
        unsigned.lines[0]
    );
}

#[test]
fn r1b_missing_answers_show_their_form() {
    // A4/B3/T10: the missing line carries a paste-ready answers fragment,
    // so the keys stop being a guessing game.
    let out = run(
        &["--machine"],
        object(&[]),
        PackageContextStatus::Unpackaged,
    );
    assert!(
        out.lines[0].contains(r#""answersExample":{"useDefaults":true}"#),
        "{}",
        out.lines[0]
    );
    let out = run_offered(
        &["--machine", "--defaults"],
        object(&[]),
        PackageContextStatus::Unpackaged,
        &["meta.muse"],
    );
    // With the defaults only the sign-in is left, and no answers file can do that.
    assert!(
        out.lines[0].contains(r#""missing":["signin:meta.muse"]"#)
            && !out.lines[0].contains("answersExample"),
        "{}",
        out.lines[0]
    );
}

fn runtime_answers(runtime: &str) -> JsonValue {
    object(&[
        ("runtime", JsonValue::String(runtime.to_string())),
        ("environmentReady", JsonValue::Bool(true)),
        ("skillsTarget", JsonValue::String("skip".to_string())),
        ("loginRuntimes", JsonValue::Array(Vec::new())),
    ])
}

#[test]
fn r1b_unoffered_runtime_is_invalid_exit_2() {
    for offered in [&[][..], &["claude"][..]] {
        let out = run_offered(
            &["--machine", "--defaults", "--confirm"],
            runtime_answers("codex"),
            PackageContextStatus::Unpackaged,
            offered,
        );
        let code = out.code.expect("routes");
        assert_eq!(code, SetupExitCode::Invalid, "offered={offered:?}");
        assert_eq!(setup_exit_status(code), 2);
        assert!(out.commits.is_empty());
        assert!(
            out.lines[0].contains("\"outcome\":\"invalid\""),
            "{}",
            out.lines[0]
        );
        assert!(!out.lines[0].contains("signin:"), "{}", out.lines[0]);
    }
}

#[test]
fn r1b_packaged_terminal_exit_6() {
    let out = run(
        &["--machine", "--defaults", "--confirm"],
        ready_answers(),
        PackageContextStatus::Packaged,
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::RefusedTerminal);
    assert_eq!(setup_exit_status(code), 6);
    assert!(out.commits.is_empty());
    assert!(out.lines[0].contains("\"outcome\":\"refused\""));
}

#[test]
fn r1b_text_front_still_unsupported() {
    let out = run(
        &["--defaults"],
        ready_answers(),
        PackageContextStatus::Unpackaged,
    );
    let error = out.code.expect_err("text front is unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "setup commit requires authorized durable setup owner operations"
    );
    assert!(out.lines.is_empty());
    assert!(out.commits.is_empty());
}

#[test]
fn r1b_machine_report_carries_both_questions_for_the_person() {
    let out = run_evaluated(
        &["--machine"],
        object(&[]),
        PackageContextStatus::Unpackaged,
        &["openai.codex", "github.copilot"],
        &["openai.codex", "github.copilot"],
    );
    let code = out.code.expect("routes");
    assert_eq!(code, SetupExitCode::MissingItems);
    assert_eq!(out.lines.len(), 1);
    let line = &out.lines[0];
    assert!(line.contains("\"outcome\":\"missing\""), "{line}");
    // Both questions for the person, in one message, in order.
    let questions = line.find("\"questions\":[").expect("questions array");
    let runtime = line.find("{\"id\":\"runtime\"").expect("runtime question");
    let meaning = line
        .find("{\"id\":\"searchByMeaning\"")
        .expect("meaning question");
    assert!(questions < runtime && runtime < meaning, "{line}");
    assert!(line.contains("Which CLIs do you use?"), "{line}");
    assert!(line.contains("openai.codex"), "{line}");
    assert!(line.contains("900 MB"), "{line}");
}

#[test]
fn r1b_missing_never_asks_for_a_pi_sign_in() {
    // Pi has no vendor sign-in: it is chosen in the CLI question.
    let out = run_evaluated(
        &["--machine"],
        object(&[("useDefaults", JsonValue::Bool(true))]),
        PackageContextStatus::Unpackaged,
        &[],
        &["pi.pi"],
    );
    out.code.expect("routes");
    assert_eq!(out.lines.len(), 1);
    let line = &out.lines[0];
    assert!(line.contains("\"missing\":[]"), "{line}");
    assert!(!line.contains("signin:pi.pi"), "{line}");
    assert!(line.contains("{\"id\":\"runtime\""), "{line}");
    assert!(line.contains("pi.pi"), "{line}");
}

#[test]
fn r1b_parse_rejects_unknown_flag() {
    let error = parse(&["--machine", "--bogus"]).expect_err("unknown flag");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = parse(&["--machine", "--confirm=yes"]).expect_err("boolean flag with a value");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = parse(&["--machine", "--lang"]).expect_err("missing value");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let (args, positionals) =
        parse(&["--json", "--defaults", "--confirm", "--lang", "en"]).expect("known flags");
    assert!(args.json && args.defaults && args.confirm);
    assert!(positionals.is_empty());
    // T10: the operation front's `--confirmed` spelling is accepted here too.
    let (args, _) = parse(&["--machine", "--confirmed"]).expect("confirmed alias");
    assert!(args.confirm);
    assert!(!args.confirmed);
}

#[test]
fn break_machine_front_skips_cannot_run_question_like_text_front() {
    // "Cannot run it: not asked, one line says
    // why." The text front skips empty-choices questions (front.rs), but the
    // machine front sends every question in questions[] to the agent
    // (n01_setup_route.rs), including the unanswerable one with choices [].
    // An agent that answers it gets Invalid.
    use wefton_setup_rules::meaning_machine::MeaningMachine;
    let (args, positionals) = parse(&["--machine"]).expect("flags parse");
    let writer = Arc::new(CountingWriter::default());
    let fronts = fronts_over(Arc::new(wefton_testkit::FakeStatePorts::new()))
        .with_installed_command(host_path("/opt/wefton/wefton"))
        .with_commit_writer(writer.clone());
    let cannot = MeaningMachine {
        os: "windows".to_string(),
        arch: "x86_64".to_string(),
        cpu_features: vec!["avx2".to_string()],
        total_memory_mb: 8192,
        free_disk_mb: 100_000,
        cores: 8,
    };
    let eval_input = SetupEvaluationInput {
        answers: object(&[]),
        defaults: setup_defaults(&host_path("/data"), None),
        signed_in_runtimes: vec!["openai.codex".to_string()],
        offered_runtimes: vec!["openai.codex".to_string()],
        meaning_machine: Some(cannot),
    };
    let mut lines = Vec::new();
    let code = route_machine_front(
        &fronts,
        &args,
        &positionals,
        &package(PackageContextStatus::Unpackaged),
        &eval_input,
        &mut |line| lines.push(line.to_string()),
    )
    .expect("routes");
    assert_eq!(code, SetupExitCode::MissingItems);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    // The unanswerable question must not be sent; the one line why stays.
    assert!(
        !line.contains(r#""id":"searchByMeaning""#)
            && line.contains(r#""notices":["#)
            && line.contains("Linux"),
        "machine front must skip the cannot-run question like the text front does: {line}"
    );
}
