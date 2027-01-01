use super::*;
use crate::app_entry::readiness::Need;

#[path = "setup_real_repair_tests.rs"]
mod repair;

#[test]
fn trial_summary_keeps_skipped_siblings_beside_pending_checks() {
    let hint = "Found pnpm-lock.yaml. The host does not provide pnpm.";
    let answer = serde_json::json!({
        "checksHint": hint,
        "checksTrial": [{"name":"test", "outcome":"not_tried"}]
    });
    let summary = trial_summary(answer.to_string().as_bytes());
    assert!(
        summary.contains("test not tried yet, required on delivery"),
        "{summary}"
    );
    assert!(summary.contains(hint), "{summary}");
}

#[test]
fn trial_summary_keeps_each_printed_require_command() {
    let first = "wefton project checks require --project p --check 'test one' --actor human:a --data-dir 'my data'";
    let second = "wefton project checks require --project p --check lint --actor human:a --data-dir 'my data'";
    let answer = serde_json::json!({"id":"p", "checksTrial":[
        {"name":"test one", "outcome":"failed", "require":first},
        {"name":"build", "outcome":"passed", "require":null},
        {"name":"lint", "outcome":"unavailable", "require":second}
    ]});
    let summary = trial_summary(answer.to_string().as_bytes());
    assert_eq!(
        summary,
        format!(
            "; check trial: test one failed, build passed, lint unavailable; not required until: {first}; not required until: {second}"
        )
    );
}

fn signin_failure_detail(status: i32, captured: &[u8], expected: SetupFault) -> String {
    match signin_failure(status, captured) {
        StepState::Failed(fault, detail) => {
            assert_eq!(fault, expected);
            detail
        }
        other => panic!("a failed sign-in: {other:?}"),
    }
}

#[test]
fn signin_headline_names_the_head_reason() {
    // T1/T10, join r9: the sign-in headline carries the front's head cause
    // instead of burying it in the JSON, using the same wording ("sign-in needs
    // input (missing: …)"), which the exact next command builds on.
    let render = br#"{"front":"machine","outcome":"missing","exit":3,"reason":"environmentReady","missing":["environmentReady"]}"#;
    assert_eq!(
        signin_failure_detail(3, render, SetupFault::Answers),
        "sign-in needs input (missing: environmentReady)"
    );
    // The T1 settle shape: the missing probe verdict plus the refused row.
    let settle = br#"{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"refused","reason":"runtime_signed_entry_missing"}],"outcome":"missing_items","exit":3,"reasonCode":"runtime_probe_refused"}"#;
    assert_eq!(
        signin_failure_detail(
            3,
            settle,
            SetupFault::Refused {
                runtime: "meta.muse".into()
            }
        ),
        "sign-in needs input (missing: runtime_probe_refused); meta.muse refused: runtime_signed_entry_missing"
    );
    // The missing verdict still leads when a row lacks its binary.
    let unprobed = br#"{"front":"machine","hostProbe":[{"runtime":"openai.codex","status":"refused","reason":"runtime binary not supplied"}],"outcome":"missing_items","exit":3,"reasonCode":"no_runtime_probed"}"#;
    assert_eq!(
        signin_failure_detail(3, unprobed, SetupFault::NoRuntimeProbed),
        "sign-in needs input (missing: no_runtime_probed); openai.codex refused: runtime binary not supplied"
    );
    // Free text alone never becomes a headline.
    let noisy = br#"{"front":"machine","reason":"a b"}"#;
    assert_eq!(
        signin_failure_detail(3, noisy, SetupFault::Other),
        "sign-in front status 3"
    );
    assert_eq!(
        signin_failure_detail(3, b"not json", SetupFault::Other),
        "sign-in front status 3"
    );
    assert_eq!(
        signin_failure_detail(1, render, SetupFault::Other),
        "sign-in front status 1"
    );
    // A `signin:<id>` missing item stays readable.
    let signin =
        br#"{"front":"machine","outcome":"missing","exit":3,"missing":["signin:meta.muse"]}"#;
    assert_eq!(
        signin_failure_detail(
            3,
            signin,
            SetupFault::SignIn {
                runtime: "meta.muse".into()
            }
        ),
        "sign-in needs input (missing: signin:meta.muse)"
    );
}

fn context(data: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "flag".into(),
        actor: Some("human:test".into()),
        project: None,
        json_output: true,
        platform: "linux".into(),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn setup_candidate_probe_fresh_data_dir_is_single_json_and_creates_nothing() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let argv: Vec<String> = [
        "setup",
        "--candidate-probe",
        "--runtime",
        "fixture.unreviewed",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--machine",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let mut out = Vec::new();
    let code = run(&argv, &context(&data), &mut out).unwrap();
    assert_eq!(
        format!("{code:?}"),
        "UsageError",
        "{}",
        String::from_utf8_lossy(&out)
    );
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "candidate stdout is one JSON document: {text}"
    );
    let parsed: serde_json::Value = serde_json::from_str(text.trim()).expect("one JSON document");
    assert_eq!(parsed["front"], "machine", "{text}");
    assert_eq!(parsed["reason"], "runtime_list_offline", "{text}");
    assert!(
        text.contains("A verified runtime list is unavailable."),
        "{text}"
    );
    assert!(text.contains("沒有可用且已驗證的執行階段清單"), "{text}");
    assert!(!data.exists(), "candidate probe creates no data directory");
    assert!(
        !root.path().join("sandbox.json").exists(),
        "candidate probe creates no sandbox state"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_candidate_probe_existing_empty_data_dir_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let argv: Vec<String> = [
        "setup",
        "--candidate-probe",
        "--runtime",
        "fixture.unreviewed",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--machine",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let mut out = Vec::new();
    let code = run(&argv, &context(&data), &mut out).unwrap();
    assert_eq!(
        format!("{code:?}"),
        "UsageError",
        "{}",
        String::from_utf8_lossy(&out)
    );
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "candidate stdout is one JSON document: {text}"
    );
    assert!(
        std::fs::read_dir(&data).unwrap().next().is_none(),
        "candidate probe writes nothing into the data directory: {:?}",
        std::fs::read_dir(&data).unwrap().collect::<Vec<_>>()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_candidate_probe_refuses_on_watermark_without_verified_list() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/runtime-list.seq"), "8\n").unwrap();
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let argv: Vec<String> = [
        "setup",
        "--candidate-probe",
        "--runtime",
        "fixture.unreviewed",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--machine",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let mut out = Vec::new();
    let code = run(&argv, &context(&data), &mut out).unwrap();
    assert_eq!(
        format!("{code:?}"),
        "UsageError",
        "{}",
        String::from_utf8_lossy(&out)
    );
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "candidate stdout is one JSON document: {text}"
    );
    let parsed: serde_json::Value = serde_json::from_str(text.trim()).expect("one JSON document");
    assert_eq!(parsed["reason"], "runtime_list_rejected", "{text}");
    assert!(
        text.contains("A verified runtime list is unavailable."),
        "{text}"
    );
    assert!(text.contains("沒有可用且已驗證的執行階段清單"), "{text}");
    assert_eq!(
        std::fs::read_to_string(data.join("runtimes/runtime-list.seq")).unwrap(),
        "8\n",
        "the watermark is left untouched"
    );
    assert!(!data.join("sandbox.json").exists(), "{text}");
    assert!(!data.join("wefton.db").exists(), "{text}");
}

#[cfg(target_os = "linux")]
#[path = "../../tests/it/harness/sandbox_skip.rs"]
mod sandbox_skip;
#[cfg(target_os = "linux")]
use sandbox_skip::skip_unmapped_root;

#[cfg(target_os = "linux")]
fn opened_without_tests(data: &Path) -> String {
    let mut roots = std::fs::read_dir(data.join("worktrees")).unwrap();
    let id = roots.next().unwrap().unwrap().file_name();
    assert!(roots.next().is_none());
    format!(
        "opened repo. {} Describe your checks in checks.json (see docs/checks.md), then run wefton project checks set --project {} --file checks.json --actor human:test --data-dir {}",
        crate::app_entry::check_detect::no_checks_configured(),
        id.to_str().unwrap(),
        wefton_foundation::next_command::quote(&data.to_string_lossy())
    )
}

#[cfg(target_os = "linux")]
#[test]
fn setup_real_fresh_support_run() {
    let Some(data) = std::env::var_os("WEFTON_TEST_SETUP_FRESH_DATA") else {
        assert!(std::env::var_os("WEFTON_TEST_SETUP_FRESH_DATA").is_none());
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let answers = std::env::var_os("WEFTON_TEST_SETUP_FRESH_ANSWERS")
        .expect("WEFTON_TEST_SETUP_FRESH_ANSWERS");
    let report =
        std::env::var_os("WEFTON_TEST_SETUP_FRESH_REPORT").expect("WEFTON_TEST_SETUP_FRESH_REPORT");
    let data = std::path::PathBuf::from(data);
    let answers = std::path::PathBuf::from(answers);
    std::fs::create_dir_all(&data).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    // No `--defaults`: the answers file already answers useDefaults, and
    // the front refuses the combination (setup-rules f2). The flow used to
    // swallow `--defaults`, which hid that here.
    let argv: Vec<String> = [
        "setup",
        "--no-project",
        "--machine",
        "--answers-file",
        answers.to_str().expect("answers path is UTF-8"),
        "--confirm",
    ]
    .iter()
    .map(|w| (*w).to_owned())
    .collect();
    let mut out = Vec::new();
    let code = run(&argv, &context(&data), &mut out).unwrap();
    let initial_git_metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("sandbox/git-metadata.json")).unwrap())
            .unwrap();
    assert_eq!(initial_git_metadata["git"], false);

    let repo = std::env::current_dir().unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = wefton_testkit::git::command()
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "--allow-empty",
        "-qm",
        "initial",
    ]);
    std::env::set_current_dir(&repo).unwrap();
    let mut refreshed_out = Vec::new();
    let refreshed_code = run(&argv, &context(&data), &mut refreshed_out).unwrap();
    assert_eq!(refreshed_code, code);
    assert_eq!(
        open_first_project(&context(&data), &repo).unwrap(),
        opened_without_tests(&data)
    );
    std::fs::write(report, &refreshed_out).unwrap();
    eprintln!(
        "fresh-setup support exits: {code:?}, {refreshed_code:?}: {}",
        String::from_utf8_lossy(&refreshed_out)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_setup_real_fresh_runs_sandbox_on_fake_backend() {
    if skip_unmapped_root() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["bwrap", "podman"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let cwd = root.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let answers = root.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    let report_path = root.path().join("report.json");
    let module = module_path!();
    let relative = module
        .split_once("::")
        .map(|(_, rest)| rest)
        .unwrap_or(module);
    let filter = format!("{relative}::setup_real_fresh_support_run");
    let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", root.path())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", root.path())
        .current_dir(&cwd)
        .args(["--exact", &filter, "--nocapture"])
        .env("WEFTON_TEST_SETUP_FRESH_DATA", &data)
        .env("WEFTON_TEST_SETUP_FRESH_ANSWERS", &answers)
        .env("WEFTON_TEST_SETUP_FRESH_REPORT", &report_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fresh-setup child failed: stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let report_text = std::fs::read(&report_path).expect("the child writes the setup summary");
    let report_text = String::from_utf8_lossy(&report_text);
    eprintln!("fresh-setup child report:\n{report_text}");
    let summary = report_text.lines().last().unwrap_or_default();
    let json: serde_json::Value = serde_json::from_str(summary).expect("the summary is JSON");
    let names: Vec<&str> = json["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "data_dir", "sandbox", "signin", "probe", "models", "project"
        ]
    );
    assert!(data.is_dir(), "setup creates the data dir");
    assert_eq!(
        json["steps"][1]["ok"], true,
        "sandbox succeeds on the fake backend: {json}"
    );
    let detail = json["steps"][1]["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("approved folder:"), "{detail}");
    assert!(detail.contains("wefton project open --repo"), "{detail}");
    assert!(detail.contains("已核准的資料夾"), "{detail}");
    assert!(data.join("sandbox.json").is_file(), "{json}");
    let git_metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("sandbox/git-metadata.json")).unwrap())
            .unwrap();
    assert_eq!(
        git_metadata["git"], true,
        "setup re-run refreshes git evidence"
    );

    assert_eq!(
        json["steps"][2]["detail"], "failed: sign-in needs input (missing: no_runtime_probed)",
        "{json}"
    );
    let next = if json["platform_faults"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty())
    {
        "wefton setup --data-dir "
    } else {
        "wefton setup fetch --runtime openai.codex --data-dir "
    };
    assert!(json["next"].as_str().unwrap().starts_with(next), "{json}");
    assert_eq!(
        json["steps"][3]["detail"], "failed: sign-in front did not finish",
        "{json}"
    );
    assert_eq!(json["steps"][4]["detail"], "not_run", "{json}");
    assert_eq!(json["steps"][5]["detail"], "skipped: no_project", "{json}");
    eprintln!("setup summary on the fake backend: {json}");
}

#[test]
fn setup_models_seeds_default_policy_on_fresh_dir() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("wefton-data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = context(&data);
    let mut output = Vec::new();
    let mut steps = RealSteps {
        context: context.clone(),
        actor_context: context.clone(),
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut output,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    assert!(matches!(steps.models(), StepState::Failed(..)));
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let row = state
            .state
            .store()
            .get("model-policy", "policy")?
            .expect("fresh setup seeds the default model policy row");
        let decoded = wefton_model_rules::model_policy::decode_model_policy(
            &wefton_foundation::core_error::JsonValue::Object(row.fields),
        )?;
        let mut expected = wefton_model_rules::model_policy::default_model_policy();
        expected.revision = 1;
        assert_eq!(decoded, expected);
        Ok(())
    })
    .unwrap();
}

#[test]
fn setup_real_project_name_follows_repo_dir() {
    assert_eq!(project_name_of(Path::new("/w/My Repo_2")), "my-repo-2");
    assert_eq!(project_name_of(Path::new("/")), "project");
    assert_eq!(
        project_name_of(Path::new("/w/我的 專案 one")),
        "我的-專案-one"
    );
}

#[test]
fn setup_seed_policy_is_idempotent_and_preserves_existing_row() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let ctx = context(home.path());
    with_services(&ctx, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let owner = state.state.as_ref();
        wefton_models::policy_seed::seed_default_policy_if_absent(owner)?;
        let first = owner.store().get("model-policy", "policy")?.unwrap();
        let decoded = wefton_model_rules::model_policy::decode_model_policy(
            &wefton_foundation::core_error::JsonValue::Object(first.fields.clone()),
        )?;
        let mut expected = wefton_model_rules::model_policy::default_model_policy();
        expected.revision = 1;
        assert_eq!(decoded, expected);
        wefton_models::policy_seed::seed_default_policy_if_absent(owner)?;
        let second = owner.store().get("model-policy", "policy")?.unwrap();
        assert_eq!(second.version, first.version);
        assert_eq!(second.fields, first.fields);
        Ok(())
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn setup_models_discovers_catalog_and_creates_policy() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    std::fs::create_dir(data.join("runtimes")).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let binary = data.join("discovery");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"fixture-model\",\"display_name\":\"Fixture Model\"}]}'\n",
        0o755,
    )
    .unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"example.tool","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            binary.display()
        ),
    )
    .unwrap();
    let context = context(&data);
    let mut output = Vec::new();
    let mut steps = RealSteps {
        context: context.clone(),
        actor_context: context.clone(),
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut output,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    assert!(matches!(steps.models(), StepState::Done(_)));
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let row = state.state.store().get("model-policy", "policy")?.unwrap();
        let policy = wefton_model_rules::model_policy::decode_model_policy(
            &wefton_foundation::core_error::JsonValue::Object(row.fields),
        )?;
        assert!(
            policy
                .catalog
                .iter()
                .any(|entry| entry.model == "fixture model"
                    && entry.cli_id.as_deref() == Some("fixture-model")),
            "catalog: {:?}",
            policy.catalog
        );
        Ok(())
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
fn plant_two_runtime_registry(data: &Path, one_body: &[u8], two_body: &[u8]) {
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    for (name, body) in [("discover-one", one_body), ("discover-two", two_body)] {
        wefton_testkit::exec_fixture::write_executable(&data.join(name), body, 0o755).unwrap();
    }
    std::fs::write(
        data.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"one.cli","state":"READY","path":"{one}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}},{{"id":"two.cli","state":"READY","path":"{two}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            one = data.join("discover-one").display(),
            two = data.join("discover-two").display(),
        ),
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
fn models_steps_for<'o>(
    data: &Path,
    setup_args: Vec<String>,
    out: &'o mut Vec<u8>,
) -> RealSteps<'o> {
    let context = context(data);
    RealSteps {
        context: context.clone(),
        actor_context: context,
        plan: None,
        selected_ids: crate::app_entry::platform_check::selected_runtime_ids_now(&setup_args),
        setup_args,
        out,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    }
}

#[cfg(target_os = "linux")]
fn models_data_dir(root: &tempfile::TempDir) -> PathBuf {
    let data = root.path().canonicalize().unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    data
}

#[cfg(target_os = "linux")]
fn catalog_cli_ids(data: &Path) -> Vec<String> {
    let context = context(data);
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let row = state
            .state
            .store()
            .get("model-policy", "policy")?
            .expect("models step writes the policy row");
        let policy = wefton_model_rules::model_policy::decode_model_policy(
            &wefton_foundation::core_error::JsonValue::Object(row.fields),
        )?;
        Ok(policy
            .catalog
            .iter()
            .filter_map(|entry| entry.cli_id.clone())
            .collect())
    })
    .unwrap()
}

const GOOD_ONE: &[u8] =
    b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"first\",\"display_name\":\"First\"}]}'\n";
const GOOD_TWO: &[u8] =
    b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"second\",\"display_name\":\"Second\"}]}'\n";
const EXIT_THREE: &[u8] = b"#!/bin/sh\necho boom >&2\nexit 3\n";
const RUBBISH: &[u8] = b"#!/bin/sh\necho 'NOT JSON{{{{'\n";

/// `wefton setup
/// --runtime one.cli` succeeds when one.cli is READY even though
/// two.cli exits 3, and one's models are in the catalog after.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_named_good_with_other_broken_is_ok_with_note() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, EXIT_THREE);
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "one.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    let state = steps.models();
    assert!(matches!(state, StepState::Done(_)), "{state:?}");
    let notes = steps.model_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("two.cli"), "{notes:?}");
    assert!(
        notes[0].contains("wefton setup fetch --runtime two.cli"),
        "{notes:?}"
    );
    assert!(
        catalog_cli_ids(&data).contains(&"first".to_owned()),
        "the good program's rows are written"
    );
}

/// Rubbish output is the same per-program fault as a bad exit.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_named_good_with_other_rubbish_is_ok_with_note() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, RUBBISH);
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "one.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    let state = steps.models();
    assert!(matches!(state, StepState::Done(_)), "{state:?}");
    let notes = steps.model_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("two.cli"), "{notes:?}");
    assert!(notes[0].contains("parse_failed"), "{notes:?}");
    assert!(
        catalog_cli_ids(&data).contains(&"first".to_owned()),
        "the good program's rows are written"
    );
}

/// The named broken program is an error that names it.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_named_broken_is_an_error_naming_it() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, EXIT_THREE);
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "two.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    match steps.models() {
        StepState::Failed(_, detail) => assert!(detail.contains("two.cli"), "{detail}"),
        other => panic!("named broken program fails: {other:?}"),
    }
}

/// No name, one good and one broken: ok, and the broken one told.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_unnamed_mixed_is_ok_with_note() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, EXIT_THREE);
    let mut output = Vec::new();
    let mut steps = models_steps_for(&data, vec!["setup".to_owned()], &mut output);
    let state = steps.models();
    assert!(matches!(state, StepState::Done(_)), "{state:?}");
    let notes = steps.model_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("two.cli"), "{notes:?}");
}

/// The unchanged second run repeats the verdict and the note.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_second_run_repeats_the_note() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, EXIT_THREE);
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "one.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    assert!(matches!(steps.models(), StepState::Done(_)));
    let state = steps.models();
    assert!(matches!(state, StepState::Done(_)), "{state:?}");
    let notes = steps.model_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("two.cli"), "{notes:?}");
}

/// The follow-up: nothing changed and the named program skipped,
/// so AlreadyDone, but the other's line survives as a note.
#[cfg(target_os = "linux")]
#[test]
fn setup_models_already_done_keeps_the_note() {
    let home = tempfile::tempdir().unwrap();
    let data = models_data_dir(&home);
    plant_two_runtime_registry(&data, GOOD_ONE, GOOD_TWO);
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "one.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    assert!(matches!(steps.models(), StepState::Done(_)));
    drop(steps);
    // The good program drops its discovery command (a skipped READY
    // row) while the other one starts failing: nothing to write.
    std::fs::write(
        data.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"one.cli","state":"READY","path":"{one}","spec":{{"model":{{}}}}}},{{"id":"two.cli","state":"READY","path":"{two}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            one = data.join("discover-one").display(),
            two = data.join("discover-two").display(),
        ),
    )
    .unwrap();
    wefton_testkit::exec_fixture::write_executable(&data.join("discover-two"), EXIT_THREE, 0o755)
        .unwrap();
    let mut output = Vec::new();
    let mut steps = models_steps_for(
        &data,
        ["setup", "--runtime", "one.cli"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        &mut output,
    );
    let state = steps.models();
    assert!(matches!(state, StepState::AlreadyDone), "{state:?}");
    let notes = steps.model_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("two.cli"), "{notes:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn setup_default_actor_support_run() {
    let Some(data) = std::env::var_os("WEFTON_TEST_SETUP_ACTOR_DATA") else {
        assert!(std::env::var_os("WEFTON_TEST_SETUP_ACTOR_DATA").is_none());
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let answers = std::env::var_os("WEFTON_TEST_SETUP_ACTOR_ANSWERS")
        .expect("WEFTON_TEST_SETUP_ACTOR_ANSWERS");
    let report =
        std::env::var_os("WEFTON_TEST_SETUP_ACTOR_REPORT").expect("WEFTON_TEST_SETUP_ACTOR_REPORT");
    let data = std::path::PathBuf::from(data);
    let answers = std::path::PathBuf::from(answers);
    std::fs::create_dir_all(&data).unwrap();
    // No `--defaults`: the answers file already answers useDefaults, and
    // the front refuses the combination (setup-rules f2). The flow used to
    // swallow `--defaults`, which hid that here.
    let argv: Vec<String> = [
        "setup",
        "--no-project",
        "--machine",
        "--answers-file",
        answers.to_str().expect("answers path is UTF-8"),
        "--confirm",
    ]
    .iter()
    .map(|w| (*w).to_owned())
    .collect();
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    let mut out = Vec::new();
    let code = run(&argv, &context, &mut out).unwrap();
    std::fs::write(report, &out).unwrap();
    eprintln!(
        "default-actor support exit: {code:?}: {}",
        String::from_utf8_lossy(&out)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_setup_answers_never_use_os_user_as_actor() {
    if skip_unmapped_root() {
        return;
    }
    let expected_user = "setup-probe-user";
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["bwrap", "podman"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let cwd = root.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let answers = root.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    let report_path = root.path().join("report.json");
    let module = module_path!();
    let relative = module
        .split_once("::")
        .map(|(_, rest)| rest)
        .unwrap_or(module);
    let filter = format!("{relative}::setup_default_actor_support_run");
    let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", root.path())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", root.path())
        .env("USER", expected_user)
        .current_dir(&cwd)
        .args(["--exact", &filter, "--nocapture"])
        .env("WEFTON_TEST_SETUP_ACTOR_DATA", &data)
        .env("WEFTON_TEST_SETUP_ACTOR_ANSWERS", &answers)
        .env("WEFTON_TEST_SETUP_ACTOR_REPORT", &report_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "default-actor child failed: stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = format!("human:{expected_user}");
    let child_report = std::fs::read(&report_path).expect("the child writes the setup summary");
    eprintln!(
        "default-actor child summary: {}",
        String::from_utf8_lossy(&child_report)
            .lines()
            .last()
            .unwrap_or_default()
    );
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let actors: Vec<String> = state
            .state
            .audit()
            .read_since(0, &mut |_| {})?
            .into_iter()
            .filter(|record| record.action == "effect_authorization.activate")
            .map(|record| record.actor)
            .collect();
        eprintln!("default-actor audit actors: {actors:?}");
        assert!(
            actors.is_empty(),
            "answers without an actor must not activate effects as {expected}: {actors:?}"
        );
        Ok(())
    })
    .unwrap();
}

// The whole setup report (flow,
// platform faults, human steps, exit status) on a healthy fake host. No bwrap,
// no network, no host login files: every host runs these, none can skip.
mod d42_selected_steps {
    use super::*;
    use crate::app_entry::platform_check::{self, Host};
    use crate::app_entry::setup_flow::FlowReport;
    use std::os::unix::fs::PermissionsExt;

    struct HealthyHost;
    impl SetupSteps for HealthyHost {
        fn data_dir(&mut self) -> StepState {
            StepState::AlreadyDone
        }
        fn signin(&mut self) -> StepState {
            StepState::Done("signed in".into())
        }
        fn sandbox(&mut self) -> StepState {
            StepState::AlreadyDone
        }
        fn probe(&mut self) -> StepState {
            StepState::Done("probed".into())
        }
        fn models(&mut self) -> StepState {
            StepState::Done("synced".into())
        }
        fn project(&mut self) -> StepState {
            StepState::Done("opened".into())
        }
    }

    struct NoRed;
    impl platform_check::canary::RedList for NoRed {
        fn red_paths(
            &self,
            _: &Path,
        ) -> Result<Vec<wefton_isolation_backends::linux_exec::HostMask>, WeftonError> {
            Ok(Vec::new())
        }
    }

    struct Rig {
        root: tempfile::TempDir,
        data: PathBuf,
    }

    /// A private data dir with fetched copies of the selected programs, so
    /// the only thing left that can add a human step is a missing sign-in.
    fn rig() -> Rig {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        for id in ["openai.codex", "github.copilot"] {
            let dir = data.join("runtimes/fetched").join(id).join(format!(
                "1.0.0-{}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cli"), "fixture").unwrap();
            let receipt = serde_json::json!({"runtime_id":id,"version":"1.0.0","executable":"cli"});
            std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
        }
        Rig { root, data }
    }

    fn answers(rig: &Rig, body: &str) -> Vec<String> {
        let path = rig.root.path().join("answers.json");
        std::fs::write(&path, body).unwrap();
        vec![
            "--answers-file".to_owned(),
            path.to_str().unwrap().to_owned(),
            "--confirm".to_owned(),
        ]
    }

    fn setup_on(rig: &Rig, args: &[String], signed_in: &[&str]) -> (ExitCode, serde_json::Value) {
        let plan: Vec<PlannedStep> = STEP_ORDER
            .iter()
            .map(|id| PlannedStep {
                id,
                en: id.to_string(),
                zh: id.to_string(),
            })
            .collect();
        let person =
            wefton_cli::person::admit_person(Some("human:test"), false).expect("a test person");
        let report = run_flow(
            &mut HealthyHost,
            &FlowOptions::default(),
            wefton_cli::ui_text::lang(),
            &mut Vec::new(),
            &plan,
            &person,
        );
        let signed = |runtime: &str| signed_in.contains(&runtime);
        let platform = platform_check::for_setup_on(&rig.data, &report, args, &host(&signed));
        let mut out = Vec::new();
        let code = conclude(
            &report,
            &platform,
            0,
            &[],
            &[],
            &readiness::decide(Need::Ready, None),
            &context(&rig.data),
            false,
            &wefton_cli::cli_output::Language::En,
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        (
            code,
            serde_json::from_str(text.lines().last().unwrap()).unwrap(),
        )
    }

    fn host(signed: &dyn Fn(&str) -> bool) -> Host<'_> {
        Host {
            red: &NoRed,
            canary: None,
            signed_in: signed,
            wsl: platform_check::WslStatus::plain_linux(),
            apparmor: platform_check::AppArmorStatus::unrestricted(),
        }
    }

    fn step_details(report: &serde_json::Value) -> Vec<String> {
        report["human_steps"]
            .as_array()
            .expect("human_steps is a list")
            .iter()
            .map(|step| step["detail"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn firstday_platform_failure_overrules_a_finished_flow() {
        let rig = rig();
        let plan: Vec<PlannedStep> = STEP_ORDER
            .iter()
            .map(|id| PlannedStep {
                id,
                en: id.to_string(),
                zh: id.to_string(),
            })
            .collect();
        let person =
            wefton_cli::person::admit_person(Some("human:test"), false).expect("a test person");
        let report = run_flow(
            &mut HealthyHost,
            &FlowOptions::default(),
            wefton_cli::ui_text::lang(),
            &mut Vec::new(),
            &plan,
            &person,
        );
        assert!(report.ok());
        let mut platform = platform_check::for_setup_on(&rig.data, &report, &[], &host(&|_| true));
        platform.faults.insert(
            0,
            platform_check::faults::Item::new("bwrap_missing", "fixture"),
        );
        let context = context(&rig.data);
        let answer = readiness::checked(&context, &platform, Some(Need::Ready));
        for terminal in [true, false] {
            let mut out = Vec::new();
            let code = conclude(
                &report,
                &platform,
                0,
                &[],
                &[],
                &answer,
                &context,
                terminal,
                &wefton_cli::cli_output::Language::En,
                &mut out,
            )
            .unwrap();
            assert_eq!(code, ExitCode::RuntimeFailure);
            let text = String::from_utf8(out).unwrap();
            if terminal {
                assert!(
                    text.starts_with("Not ready yet:")
                        && text.contains("Next: sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core")
                        && text.matches("sudo apt install").count() == 1
                        && text.matches("sudo apt update").count() == 1
                        && text.contains("Then: wefton setup --data-dir ")
                        && !text.contains("Ready."),
                    "{text}"
                );
            } else {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(value["ready"], false);
                assert_eq!(value["next"], answer.command);
                assert!(value.get("guide").is_none());
            }
        }
    }

    #[test]
    fn failed_setup_summary_has_refusal_fields() {
        let rig = rig();
        let report = FlowReport {
            elapsed_ms: vec![0],
            steps: vec![("probe", StepState::failed("fixture"))],
        };
        let signed = |_: &str| false;
        let platform = platform_check::for_setup_on(&rig.data, &report, &[], &host(&signed));
        let mut out = Vec::new();
        assert_eq!(
            conclude(
                &report,
                &platform,
                0,
                &[],
                &[],
                &readiness::decide(Need::Sandbox, None),
                &context(&rig.data),
                false,
                &wefton_cli::cli_output::Language::En,
                &mut out,
            )
            .unwrap(),
            ExitCode::RuntimeFailure
        );
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["code"], "failed");
        assert_eq!(value["reason"], "setup_failed");
        assert!(value["message"].is_string());
        assert!(value["messageZh"].is_string());
    }

    #[test]
    fn selected_signed_in_codex_succeeds_with_no_human_steps() {
        let rig = rig();
        let args = answers(
            &rig,
            r#"{"runtime":"openai.codex","loginRuntimes":["openai.codex"]}"#,
        );
        let (code, report) = setup_on(&rig, &args, &["openai.codex"]);
        assert_eq!(code, ExitCode::Success, "{report}");
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["platform_faults"], serde_json::json!([]), "{report}");
        assert_eq!(report["human_steps"], serde_json::json!([]), "{report}");
    }

    #[test]
    fn unselected_runtimes_add_no_step_whether_or_not_they_are_signed_in() {
        let rig = rig();
        // Only codex is selected; copilot, grok, muse, pi and the retired
        // cursor are all unsigned and must stay silent.
        for args in [
            answers(&rig, r#"{"runtime":"openai.codex"}"#),
            vec!["--runtime=openai.codex".to_owned()],
            vec!["--runtime".to_owned(), "openai.codex".to_owned()],
        ] {
            let (code, report) = setup_on(&rig, &args, &["openai.codex"]);
            assert_eq!(code, ExitCode::Success, "{args:?}: {report}");
            assert_eq!(step_details(&report), Vec::<String>::new(), "{report}");
        }
    }

    #[test]
    fn selected_but_unsigned_copilot_is_the_only_human_step() {
        let rig = rig();
        let args = answers(
            &rig,
            r#"{"runtime":"openai.codex","loginRuntimes":["openai.codex","github.copilot"]}"#,
        );
        let (code, report) = setup_on(&rig, &args, &["openai.codex"]);
        let details = step_details(&report);
        assert_eq!(details.len(), 1, "only copilot is missing: {report}");
        assert!(details[0].starts_with("github.copilot:"), "{report}");
        assert_eq!(report["human_steps"][0]["code"], "vendor_sign_in");
        assert_eq!(
            code,
            ExitCode::Success,
            "a human step is not a fault: {report}"
        );
    }

    #[test]
    fn retired_cursor_is_never_probed_even_when_selected() {
        let rig = rig();
        let args = answers(&rig, r#"{"runtime":"cursor.cursor"}"#);
        let (_, report) = setup_on(&rig, &args, &[]);
        assert_eq!(step_details(&report), Vec::<String>::new(), "{report}");
        let both = answers(
            &rig,
            r#"{"runtime":"openai.codex","loginRuntimes":["cursor.cursor"]}"#,
        );
        let (_, report) = setup_on(&rig, &both, &[]);
        let details = step_details(&report);
        assert_eq!(details.len(), 1, "{report}");
        assert!(details[0].starts_with("openai.codex:"), "{report}");
    }

    #[test]
    fn setup_ignores_committed_context_that_doctor_reads() {
        // Committed context names Codex (signed) and Copilot
        // (unsigned). Doctor, which takes no runtime flags, lists
        // Copilot's missing sign-in. Setup with no runtime chosen
        // now lists nothing from it: a previous setup never chooses
        // for the current one. Setup with the same runtimes chosen
        // now lists the same steps as doctor.
        let rig = rig();
        std::fs::write(
            rig.data.join("context.json"),
            r#"{"answers":{"runtime":"openai.codex","loginRuntimes":["openai.codex","github.copilot"]}}"#,
        )
        .unwrap();
        let signed = |runtime: &str| runtime == "openai.codex";
        let doctor = platform_check::for_doctor_on(&rig.data, &host(&signed));
        let flow = FlowReport {
            steps: Vec::new(),
            elapsed_ms: Vec::new(),
        };
        let fields = |report: &platform_check::PlatformReport| {
            report
                .json_fields()
                .into_iter()
                .find(|(key, _)| *key == "human_steps")
                .unwrap()
                .1
        };
        assert_eq!(fields(&doctor).as_array().unwrap().len(), 1);
        let setup = platform_check::for_setup_on(&rig.data, &flow, &[], &host(&signed));
        assert_eq!(
            fields(&setup).as_array().unwrap().len(),
            0,
            "setup with nothing chosen now ignores committed context: {:?}",
            fields(&setup),
        );
        let args = vec![
            "--runtime=openai.codex".to_string(),
            "--runtime=github.copilot".to_string(),
        ];
        let setup = platform_check::for_setup_on(&rig.data, &flow, &args, &host(&signed));
        assert_eq!(fields(&setup), fields(&doctor));
    }
}

#[cfg(target_os = "linux")]
fn first_project_git(dir: &Path, args: &[&str]) -> String {
    let env: std::collections::BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.to_ascii_uppercase().starts_with("GIT_"))
        .collect();
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let out = wefton_process::worktree_git::run_git_output(dir, &argv, &env, None, &fresh).unwrap();
    assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[cfg(target_os = "linux")]
fn first_project_repo(root: &Path) -> PathBuf {
    let root = root.canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    first_project_git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("file.txt"), "content").unwrap();
    first_project_git(&repo, &["add", "file.txt"]);
    first_project_git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "init",
        ],
    );
    repo
}

#[cfg(target_os = "linux")]
fn first_project_fixture(root: &Path, approved_root: &Path) -> (PathBuf, PathBuf) {
    let root = root.canonicalize().unwrap();
    let repo = first_project_repo(&root);
    let head = first_project_git(&repo, &["rev-parse", "HEAD"]);
    let branch = first_project_git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let common = first_project_git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let top = repo.to_str().unwrap();
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
    let data = root.join("data");
    let sandbox = data.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
    let roots = serde_json::json!({"write": [approved_root.to_str().unwrap()]});
    std::fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
    (data, repo)
}

#[cfg(target_os = "linux")]
fn first_project_activate(data: &Path) {
    let context = context(data);
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "authorizationRevision".to_string(),
            wefton_foundation::core_error::JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(1),
            ),
        );
        fields.insert(
            "roleGrants".to_string(),
            wefton_foundation::core_error::JsonValue::Object(Default::default()),
        );
        state.state.store().insert(
            "effect-authorization",
            &wefton_state_ports::store::InsertRecord {
                id: "current".into(),
                fields,
            },
        )?;
        Ok(())
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
fn first_project_steps(data: &Path, repo: &Path) -> StepState {
    let context = context(data);
    let mut output = Vec::new();
    let mut steps = RealSteps {
        context: context.clone(),
        actor_context: context,
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut output,
        cwd: Some(repo.to_path_buf()),
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    steps.project()
}

#[cfg(target_os = "linux")]
fn first_project_rows(data: &Path) -> Vec<Option<String>> {
    let context = context(data);
    let mut rows = Vec::new();
    with_services(&context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        for row in state.state.store().list("projects", &|_| true)? {
            rows.push(match row.fields.get("repo") {
                Some(JsonValue::String(repo)) => Some(repo.clone()),
                _ => None,
            });
        }
        Ok(())
    })
    .unwrap();
    rows
}

#[cfg(target_os = "linux")]
#[test]
fn setup_first_project_opens_project_in_fresh_data_dir() {
    let root = tempfile::tempdir().unwrap();
    let approved = root.path().canonicalize().unwrap();
    let (data, repo) = first_project_fixture(root.path(), &approved);
    first_project_activate(&data);
    match first_project_steps(&data, &repo) {
        StepState::Done(detail) => {
            assert_eq!(detail, opened_without_tests(&data), "first-project step")
        }
        other => panic!("expected done, got {other:?}"),
    }
    let roots = data.join("worktrees");
    let ids: Vec<_> = std::fs::read_dir(&roots)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(ids.len(), 1, "one project worktree root: {ids:?}");
    let worktree = roots.join(&ids[0]).join("worker");
    assert!(worktree.is_dir(), "worker copy at {worktree:?}");
    let rows = first_project_rows(&data);
    assert_eq!(rows.len(), 1, "one project row: {rows:?}");
    assert_eq!(rows[0].as_deref(), Some(repo.to_str().unwrap()));
}

#[cfg(target_os = "linux")]
#[test]
fn setup_first_project_failure_leaves_no_project_or_copy() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let approved = elsewhere.path().canonicalize().unwrap();
    let (data, repo) = first_project_fixture(root.path(), &approved);
    let state = first_project_steps(&data, &repo);
    match &state {
        StepState::Failed(_, detail) => assert!(
            detail.contains("outside approved roots"),
            "failure detail: {detail}"
        ),
        other => panic!("expected failure, got {other:?}"),
    }
    assert!(first_project_rows(&data).is_empty(), "no project row");
    let leftovers = std::fs::read_dir(data.join("worktrees"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0, "no worker copy");
}

#[cfg(target_os = "linux")]
#[test]
fn setup_candidate_probe_rejected_policy_settles_with_fifo_sandbox_config() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(data.join("sandbox.json"))
            .status()
            .unwrap()
            .success()
    );
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let argv: Vec<String> = [
        "setup",
        "--candidate-probe",
        "--runtime",
        "fixture.unreviewed",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--machine",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let result = run(&argv, &context(&data), &mut out);
        let text = String::from_utf8_lossy(&out).into_owned();
        let _ = done_tx.send((result.is_ok(), text));
    });
    let (ok, text) = done_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("rejected-policy probe must settle despite FIFO sandbox config");
    assert!(ok, "{text}");
    assert!(text.contains("runtime_list"), "{text}");
}

#[test]
fn setup_candidate_probe_installed_reaches_explicit_list_check() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let bad_list = root.path().join("bad-list.json");
    std::fs::write(&bad_list, b"not json at all").unwrap();
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let staged = root.path().join("staged");
    std::fs::create_dir(&staged).unwrap();
    let argv: Vec<String> = [
        "setup",
        "--candidate-probe",
        "--runtime",
        "fixture.unreviewed",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--runtime-list-file",
        bad_list.to_str().unwrap(),
        "--vendor-evidence",
        staged.to_str().unwrap(),
        "--machine",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let mut out = Vec::new();
    let result = run(&argv, &context(&data), &mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(result.is_ok(), "{text}");
    assert!(text.contains("runtime_list"), "{text}");
}

#[test]
fn use_defaults_rerun_only_for_the_admitted_flag_case() {
    // LIVE-GROK 12-25 G-7: the Copilot shape (admitted, only
    // useDefaults missing) reruns with the flag; the Grok shape (a
    // refusal), other missing items, and no admission keep the old
    // verification fault.
    let args = vec![
        "--runtime".to_string(),
        "github.copilot".to_string(),
        "--actor".to_string(),
        "human:test".to_string(),
    ];
    let admitted = serde_json::json!({
        "missing": ["useDefaults"],
        "reasonCode": null,
        "runtimeAdmission": [{"runtime": "github.copilot", "ready": true}],
    });
    let rerun = use_defaults_rerun(&admitted, &args).expect("the defaults case reruns");
    for needle in [
        "wefton setup",
        "--runtime github.copilot",
        "--actor human:test",
        "--defaults",
        "--confirm",
    ] {
        assert!(rerun.contains(needle), "{rerun}");
    }
    assert_eq!(rerun.matches("--defaults").count(), 1);
    assert!(!rerun.contains("--use-defaults"), "{rerun}");
    let refused = serde_json::json!({
        "missing": ["useDefaults"],
        "reasonCode": "runtime_probe_refused",
        "runtimeAdmission": [],
    });
    assert!(use_defaults_rerun(&refused, &args).is_none());
    let more = serde_json::json!({
        "missing": ["useDefaults", "skillsConfirmed"],
        "reasonCode": null,
        "runtimeAdmission": [{"runtime": "github.copilot", "ready": true}],
    });
    assert!(use_defaults_rerun(&more, &args).is_none());
    let unadmitted = serde_json::json!({
        "missing": ["useDefaults"],
        "reasonCode": null,
        "runtimeAdmission": [],
    });
    assert!(use_defaults_rerun(&unadmitted, &args).is_none());
}

#[test]
fn the_printed_defaults_rerun_is_a_command_setup_accepts() {
    // The printed line itself goes through the readers `wefton setup`
    // uses, for every shipped runtime: a flag they do not know fails here.
    let ids = wefton_contracts::runtime_roles::RuntimeRoleTable::shipped().runtime_ids();
    assert!(!ids.is_empty(), "the shipped table names runtimes");
    for id in ids {
        let id = id.to_string();
        let report = serde_json::json!({
            "missing": ["useDefaults"],
            "reasonCode": null,
            "runtimeAdmission": [{"runtime": id, "ready": true}],
        });
        let line = use_defaults_rerun(&report, &["--runtime".to_string(), id.clone()]).unwrap();
        let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        assert_eq!(words[..2], ["wefton", "setup"], "{line}");
        validate_flow_flags(&words[2..]).unwrap_or_else(|error| panic!("{line}: {error}"));
        let (_, rest) = flow_and_signin_args(&words[2..]);
        let (args, positionals) = wefton_setup::n01_setup_args::parse_setup_args(&rest)
            .unwrap_or_else(|error| panic!("{line}: {}", error.message));
        assert!(args.defaults && args.confirm, "{line}");
        assert_eq!(args.runtime.as_deref(), Some(id.as_str()), "{line}");
        assert!(positionals.is_empty(), "{line}");
    }
}

#[test]
fn signin_exit_3_names_the_missing_items() {
    let captured = br#"{"front":"machine","outcome":"missing","exit":3,"missing":["useDefaults"],"status":"questions"}"#.as_slice();
    assert_eq!(
        signin_failure(3, captured),
        StepState::Failed(
            SetupFault::Answers,
            "sign-in needs input (missing: useDefaults)".into()
        )
    );
}

#[test]
fn signin_exit_3_names_the_refused_runtime() {
    let captured = br#"{"front":"machine","outcome":"missing","exit":3,"missing":["confirm"],"runtimeAdmission":[{"runtime":"openai.codex","status":"refused","reason":"selected_launch_unverified","field":"binary"}]}"#.as_slice();
    assert_eq!(
        signin_failure(3, captured),
        StepState::Failed(SetupFault::Refused { runtime: "openai.codex".into() }, "sign-in needs input (missing: confirm); openai.codex refused: selected_launch_unverified field=binary".into())
    );
}

#[test]
fn signin_probe_settle_names_its_reason_code() {
    let captured = br#"{"front":"machine","hostProbe":[{"runtime":"openai.codex","status":"not_probed","reason":"runtime binary not supplied"}],"outcome":"missing_items","exit":3,"reasonCode":"no_runtime_probed"}"#.as_slice();
    assert_eq!(
        signin_failure(3, captured),
        StepState::Failed(
            SetupFault::NoRuntimeProbed,
            "sign-in needs input (missing: no_runtime_probed)".into()
        )
    );
}

#[test]
fn signin_probe_refusal_names_the_row() {
    let captured = br#"{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"refused","reason":"selected_launch_unverified","field":"binary_hash"}],"outcome":"missing_items","exit":3,"reasonCode":"runtime_probe_refused"}"#.as_slice();
    assert_eq!(
        signin_failure(3, captured),
        StepState::Failed(SetupFault::Refused { runtime: "meta.muse".into() }, "sign-in needs input (missing: runtime_probe_refused); meta.muse refused: selected_launch_unverified field=binary_hash".into())
    );
}

/// The value decides, whatever the sentence says and whatever stands in an
/// id: a missing sign-in and a blocked setup are read from their own items.
#[test]
fn signin_faults_are_read_from_the_fields() {
    let fault = |missing: &str| {
        let line = serde_json::json!({"front": "machine", "exit": 3, "missing": [missing]});
        match signin_failure(3, line.to_string().as_bytes()) {
            StepState::Failed(fault, _) => fault,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        fault("signin:vendor+new/runtime"),
        SetupFault::SignIn {
            runtime: "vendor+new/runtime".into()
        }
    );
    assert_eq!(fault("blocked"), SetupFault::Blocked);
    // Words that only look like one of them are answers.
    assert_eq!(fault("blocked by a signin: rule"), SetupFault::Answers);
}

#[test]
fn signin_other_failures_keep_the_bare_status() {
    assert_eq!(
        signin_failure(2, b""),
        StepState::failed("sign-in front status 2")
    );
    assert_eq!(
        signin_failure(3, b"not json"),
        StepState::failed("sign-in front status 3")
    );
}

#[test]
fn paid_opt_in_peek_only_fires_on_no_to_yes() {
    use wefton_feature_ports::commands::GlobalContext;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let on = data.join("on.json");
    let off = data.join("off.json");
    std::fs::write(&on, br#"{"allowApiKeyModels":"on"}"#).unwrap();
    std::fs::write(&off, br#"{"allowApiKeyModels":"off"}"#).unwrap();
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".to_owned(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".to_owned(),
    };
    let args_for = |file: &std::path::Path| {
        vec![
            "--answers-file".to_owned(),
            file.to_str().unwrap().to_owned(),
            "--confirm".to_owned(),
        ]
    };
    let resolve = |args: &[String]| {
        crate::app_entry::paid_models::resolve_setup_paid(
            &wefton_setup::n01_setup_args::parse_setup_args(args)?.0,
            &data,
            None,
            &context,
        )
    };
    // Fresh (no saved record) + on = needs a person.
    assert!(resolve(&args_for(&on)).is_err());
    // Off never needs one, and leaves no consent.
    let paid = resolve(&args_for(&off)).unwrap();
    assert!(paid.consent.is_none());
    // No answers file never needs one.
    assert!(
        resolve(&["--confirm".to_owned()])
            .unwrap()
            .consent
            .is_none()
    );
    // Already on + on = not a new spend: the stored Yes admits.
    std::fs::write(
        data.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    assert!(resolve(&args_for(&on)).unwrap().consent.is_some());
    // Already on + off = free revocation, and no consent in hand.
    assert!(resolve(&args_for(&off)).unwrap().consent.is_none());
}

#[test]
fn setup_stop_notice_is_one_fixed_line() {
    assert_eq!(
        SETUP_STOP_LINE,
        "stopped, run wefton setup again to go on\n"
    );
}

#[test]
#[allow(unsafe_code)]
fn setup_stop_notice_restores_the_previous_handler() {
    let before = unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
    {
        let _notice = SetupStopNotice::arm();
    }
    let after = unsafe { libc::signal(libc::SIGINT, before) };
    assert_eq!(after, libc::SIG_DFL);
}
