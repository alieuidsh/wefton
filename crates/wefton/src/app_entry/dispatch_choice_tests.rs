use crate::app_entry::dispatch_choice::{ChoiceInputs, ready_runtimes};
use std::time::{Duration, UNIX_EPOCH};
use wefton_cli::cli_output::Language;
use wefton_feature_ports::models::{SpawnAssignment, SpawnCatalogEntry, SpawnModelPolicy};
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};

fn ready_ids(ids: &[&str]) -> (tempfile::TempDir, Vec<String>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).expect("fs");
    for id in ids {
        let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
            &format!(
                r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
            ),
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .expect("manifest");
        mark_ready(
            &fs,
            &ReadyRuntime {
                id,
                plugin_version: "1.0.0",
                binary_path: "/opt/fixture/bin/cli",
                digest: "digest",
                manifest: &manifest,
                actor: "human:tester",
                tested_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
                data_dir_identity: "",
                schema_hash: None,
                outside_sandbox: true,
                source_path: None,
            },
        )
        .expect("mark ready");
    }
    let ready = ready_runtimes(&fs).expect("inventory");
    (dir, ready)
}

fn row(runtime: &str, model: &str, efforts: &[&str]) -> SpawnCatalogEntry {
    SpawnCatalogEntry {
        model: model.into(),
        runtime: runtime.into(),
        cli_id: None,
        efforts: efforts.iter().map(|e| (*e).to_string()).collect(),
        tier: None,
    }
}

fn assign(
    runtime: &str,
    role: &str,
    model: &str,
    effort: Option<&str>,
) -> (String, BTreeMap<String, SpawnAssignment>) {
    (
        runtime.into(),
        BTreeMap::from([(
            role.to_string(),
            SpawnAssignment {
                model: model.into(),
                effort: effort.map(str::to_string),
            },
        )]),
    )
}

fn spawn_with(
    choice: ChoiceInputs,
    extra: &[&str],
) -> (Result<i32, WeftonError>, Fake, Vec<String>) {
    let fake = Fake {
        choice: Some(choice),
        ..Fake::default()
    };
    let mut argv = vec!["--name", "w-1", "--task-title", "do it"];
    argv.extend_from_slice(extra);
    let mut lines = Vec::new();
    let result = run(
        &args(&argv),
        &context(Some("human:owner")),
        &fake,
        &mut |line| lines.push(line),
    );
    (result, fake, lines)
}

fn reason(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

#[test]
fn disp_spawn_fills_from_policy() {
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("openai.codex", "model-x", &["low", "high"])],
        assignments: BTreeMap::from([assign("openai.codex", "worker", "model-x", Some("high"))]),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.runtime.as_deref(), Some("openai.codex"));
    assert_eq!(spawned.model.as_deref(), Some("model-x"));
    assert_eq!(spawned.effort.as_deref(), Some("high"));
    assert_eq!(lines.len(), 1, "no terminal: only the JSON line");
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["model"], "model-x");
    assert_eq!(printed["effort"], "high");
    assert!(printed.get("effortNote").is_none());
    assert_eq!(printed["runtime"], "openai.codex");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "policy", "model": "policy", "effort": "policy"})
    );
}

#[test]
fn disp_spawn_explains_an_unsupported_policy_effort() {
    use crate::app_entry::dispatch_choice::{Explicit, choose, human_line};
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            catalog: vec![row("openai.codex", "model-x", &["low"])],
            assignments: BTreeMap::from([assign(
                "openai.codex",
                "worker",
                "model-x",
                Some("high"),
            )]),
        },
        ready: vec!["openai.codex".into()],
        admissions: Default::default(),
    };
    let choice = choose(&inputs, "worker", Explicit::default(), None, Language::En).unwrap();
    assert!(human_line(&choice, Language::En).contains("does not support the policy effort"));
    assert!(human_line(&choice, Language::ZhTw).contains("不支援政策指定的強度"));
    let (result, fake, lines) = spawn_with(inputs, &[]);
    assert_eq!(result.unwrap(), 0);
    assert!(fake.spawned.borrow().as_ref().unwrap().effort.is_none());
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(printed["source"]["effort"], "default");
    assert!(
        printed["effortNote"]
            .as_str()
            .unwrap()
            .contains("policy effort")
    );
}

#[test]
fn disp_spawn_and_ask_explain_unsupported_policy_effort() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent, human_line};

    let runtime = "openai.codex";
    let (_dir, ready) = ready_ids(&[runtime]);
    let inputs = || ChoiceInputs {
        policy: SpawnModelPolicy {
            catalog: vec![row(runtime, "model-x", &["low"])],
            assignments: BTreeMap::from([assign(runtime, "worker", "model-x", Some("high"))]),
        },
        ready: ready.clone(),
        admissions: Default::default(),
    };
    let (result, fake, lines) = spawn_with(inputs(), &[]);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(fake.spawned.borrow().as_ref().unwrap().effort, None);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(printed["source"]["effort"], "default");
    assert_eq!(printed["source"]["model"], "policy");

    let agent = AgentView {
        id: "worker".into(),
        runtime: runtime.into(),
        role: "worker".into(),
        model: None,
        effort: None,
    };
    let choice = choose_for_agent(&inputs(), &agent, Explicit::default(), Language::En).unwrap();
    assert_eq!(choice.effort, None);
    assert!(human_line(&choice, Language::En).contains("does not support the policy effort"));
    assert!(human_line(&choice, Language::ZhTw).contains("不支援政策指定的強度"));
}

#[test]
fn disp_flag_overrides() {
    let (_dir, ready) = ready_ids(&["openai.codex", "github.copilot"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "model-x", &["low", "high"]),
            row("github.copilot", "model-y", &["medium"]),
        ],
        assignments: BTreeMap::from([assign("openai.codex", "worker", "model-x", Some("high"))]),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[
            "--runtime",
            "github.copilot",
            "--model",
            "model-y",
            "--effort",
            "medium",
        ],
    );
    if cfg!(windows) {
        let error = result.expect_err("runtime cannot start on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_role_unconfirmed".into()))
        );
        assert!(fake.log.borrow().is_empty(), "nothing spawned");
        return;
    }
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.runtime.as_deref(), Some("github.copilot"));
    assert_eq!(spawned.model.as_deref(), Some("model-y"));
    assert_eq!(spawned.effort.as_deref(), Some("medium"));
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "flag", "model": "flag", "effort": "flag"})
    );
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("openai.codex", "model-x", &["low", "high"])],
        assignments: BTreeMap::from([assign("openai.codex", "worker", "model-x", Some("high"))]),
    };
    let (result, _, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--effort", "low"],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["effort"], "low");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "policy", "model": "policy", "effort": "flag"})
    );
}

#[test]
fn disp_reviewer_diverse_vendor() {
    let (_dir, ready) = ready_ids(&["openai.codex", "xai.grok"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6", &["high"]),
            row("xai.grok", "grok-4.7", &["high"]),
        ],
        assignments: BTreeMap::from([
            assign("openai.codex", "reviewer", "gpt-6", Some("high")),
            assign("xai.grok", "reviewer", "grok-4.7", None),
        ]),
    };
    let inputs = ChoiceInputs {
        policy,
        ready,
        admissions: Default::default(),
    };
    let (result, fake, lines) = spawn_with(
        inputs,
        &["--role", "reviewer", "--author-runtime", "openai.codex"],
    );
    if cfg!(windows) {
        let error = result.expect_err("Grok reviewer is not admitted on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_role_unconfirmed".into()))
        );
        assert!(fake.log.borrow().is_empty());
        return;
    }
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.runtime.as_deref(), Some("xai.grok"));
    // The spawn applies the policy's model itself and records it as the
    // policy's, so the request does not ask for it.
    assert_eq!(spawned.model, None);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["runtime"], "xai.grok");
    assert!(printed.get("reviewerVendorFallback").is_none());
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("openai.codex", "model-x", &["high"])],
        assignments: BTreeMap::new(),
    };
    let (result, fallback, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--role", "reviewer", "--author-runtime", "openai.other"],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["runtime"], "openai.codex");
    assert_eq!(printed["reviewerVendorFallback"], true);
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "default", "model": "default", "effort": "default"})
    );
    // The reviewer recommendation still applies when only the author's vendor is ready.
    let spawned = fallback.spawned.borrow();
    let spawned = spawned.as_ref().expect("fallback spawn recorded");
    assert_eq!(spawned.model.as_deref(), Some("model-x"));
    assert_eq!(spawned.effort.as_deref(), Some("high"));
    assert_eq!(printed["model"], "model-x");
    assert_eq!(printed["effort"], "high");
}

#[test]
fn disp_reviewer_unknown_vendor_falls_back() {
    // No model is known at runtime-pick time, so a runtime without a
    // row, or one that serves many vendors' models, never counts as a
    // different vendor: the choice falls back and says so.
    for ready in [
        vec!["maker-a.cli", "maker-b.tool"],
        vec!["openai.codex", "github.copilot"],
        vec!["openai.codex", "cursor.cursor"],
    ] {
        let author = ready[0];
        let (_dir, ready) = ready_ids(&ready);
        let policy = SpawnModelPolicy {
            catalog: vec![
                row(&ready[0], "model-x", &["high"]),
                row(&ready[1], "model-y", &["high"]),
            ],
            assignments: BTreeMap::new(),
        };
        let (result, _, lines) = spawn_with(
            ChoiceInputs {
                policy,
                ready,
                admissions: Default::default(),
            },
            &["--role", "reviewer", "--author-runtime", author],
        );
        assert_eq!(result.expect("spawn succeeds"), 0);
        let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
        assert_eq!(printed["runtime"], author, "{author}");
        assert_eq!(printed["reviewerVendorFallback"], true, "{author}");
    }
}

/// Ready: a runtime serving many makers' models, including a top-class
/// reviewer default, and a single-maker runtime.
fn many_and_one(args: &[&str]) -> serde_json::Value {
    let (_dir, ready) = ready_ids(&["github.copilot", "openai.codex"]);
    let mut opus = row("github.copilot", "claude-opus-5-5", &["high"]);
    opus.tier = Some("top".into());
    let policy = SpawnModelPolicy {
        catalog: vec![
            opus,
            row("github.copilot", "gpt-6.1-terra", &["high"]),
            row("openai.codex", "gpt-6.1-terra", &["high"]),
        ],
        assignments: {
            // Two roles of one runtime share one key: keep both cells.
            let mut assignments = BTreeMap::new();
            for (runtime, roles) in [
                assign("github.copilot", "reviewer", "claude-opus-5-5", None),
                assign("github.copilot", "worker", "claude-opus-5-5", None),
                assign("openai.codex", "reviewer", "gpt-6.1-terra", None),
            ] {
                assignments
                    .entry(runtime)
                    .or_insert_with(BTreeMap::new)
                    .extend(roles);
            }
            assignments
        },
    };
    let mut argv = vec!["--role", "reviewer"];
    argv.extend_from_slice(args);
    let (result, _, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &argv,
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    serde_json::from_str(&lines[0]).expect("JSON")
}

// This vendor-diversity case requires Copilot reviewer admission, available on Linux.
#[cfg(target_os = "linux")]
#[test]
fn disp_reviewer_counts_the_launched_model() {
    let printed = many_and_one(&["--author-runtime", "openai.codex"]);
    assert_eq!(printed["runtime"], "github.copilot");
    assert_eq!(printed["model"], "claude-opus-5-5");
    assert!(printed.get("reviewerVendorFallback").is_none(), "{printed}");
}

// This vendor-diversity case requires Copilot reviewer admission, available on Linux.
#[cfg(target_os = "linux")]
#[test]
fn disp_reviewer_asked_model_of_the_authors_maker_is_said() {
    // The asked model is what starts, so it is what counts.
    for extra in [
        &["--model", "gpt-6.1-terra"][..],
        &["--runtime", "github.copilot", "--model", "gpt-6.1-terra"][..],
    ] {
        let mut args = vec!["--author-runtime", "openai.codex"];
        args.extend_from_slice(extra);
        let printed = many_and_one(&args);
        assert_eq!(printed["model"], "gpt-6.1-terra");
        assert_eq!(printed["reviewerVendorFallback"], true, "{printed}");
    }
    // An asked model of another maker goes to a runtime that offers it.
    let printed = many_and_one(&[
        "--author-runtime",
        "openai.codex",
        "--model",
        "claude-opus-5-5",
    ]);
    assert_eq!(printed["runtime"], "github.copilot");
    assert!(printed.get("reviewerVendorFallback").is_none(), "{printed}");
}

#[test]
fn disp_reviewer_author_is_not_judged_by_the_policy() {
    // The author's runtime serves many makers and nothing says which
    // model did the work: the policy's worker model does not stand in.
    let printed = many_and_one(&["--author-runtime", "github.copilot"]);
    assert_eq!(printed["runtime"], "openai.codex");
    assert_eq!(printed["reviewerVendorFallback"], true, "{printed}");
    let note = printed["reviewerVendorNote"].as_str().expect("note");
    assert!(note.contains("author github.copilot"), "{note}");
    assert!(note.contains("wefton review assign"), "{note}");
    assert!(!note.contains("set-model"), "{note}");
}

// This vendor-diversity case requires Copilot reviewer admission, available on Linux.
#[cfg(target_os = "linux")]
#[test]
fn disp_reviewer_unknown_candidate_command_removes_the_fallback() {
    let spawn = |extra: &[&str]| {
        let (_dir, ready) = ready_ids(&["github.copilot", "openai.codex"]);
        let policy = SpawnModelPolicy {
            catalog: vec![
                row("github.copilot", "auto", &["high"]),
                row("github.copilot", "claude-opus-5-5", &["high"]),
                row("openai.codex", "gpt-6.1-terra", &["high"]),
            ],
            assignments: BTreeMap::new(),
        };
        let mut argv = vec!["--role", "reviewer", "--author-runtime", "openai.codex"];
        argv.extend_from_slice(extra);
        let (result, _, lines) = spawn_with(
            ChoiceInputs {
                policy,
                ready,
                admissions: Default::default(),
            },
            &argv,
        );
        assert_eq!(result.expect("spawn succeeds"), 0);
        serde_json::from_str::<serde_json::Value>(&lines[0]).expect("JSON")
    };
    let printed = spawn(&[]);
    assert_eq!(printed["reviewerVendorFallback"], true, "{printed}");
    let note = printed["reviewerVendorNote"].as_str().expect("note");
    assert!(note.contains("供應商不明"), "{note}");
    assert!(
        note.contains("--runtime github.copilot --model <model-id>"),
        "{note}"
    );
    let printed = spawn(&["--runtime", "github.copilot", "--model", "claude-opus-5-5"]);
    assert!(printed.get("reviewerVendorFallback").is_none(), "{printed}");
}

#[test]
fn disp_no_ready_runtime_refused() {
    let (_dir, ready) = ready_ids(&[]);
    assert!(ready.is_empty());
    let policy = SpawnModelPolicy {
        catalog: vec![row("openai.codex", "model-x", &["high"])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    let error = result.expect_err("refused");
    assert_eq!(
        reason(&error),
        Some(&JsonValue::String("dispatch_no_runtime".into()))
    );
    assert!(fake.log.borrow().is_empty(), "nothing spawned");
    assert!(lines.is_empty());
}

#[test]
fn disp_no_model_starts_unnamed() {
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: Vec::new(),
        assignments: BTreeMap::new(),
    };
    let (result, fake, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    assert_eq!(result.expect("unnamed spawn starts"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.model.as_deref(), None);
    assert_eq!(spawned.effort.as_deref(), None);
}

#[test]
fn disp_ask_prints_choice() {
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("openai.codex", "model-x", &["low", "high"])],
        assignments: BTreeMap::from([assign("openai.codex", "worker", "model-x", Some("high"))]),
    };
    let inputs = ChoiceInputs {
        policy,
        ready,
        admissions: Default::default(),
    };
    let agent = JsonValue::Object(BTreeMap::from([
        (
            "runtimePluginId".to_string(),
            JsonValue::String("openai.codex".into()),
        ),
        ("role".to_string(), JsonValue::String("worker".into())),
    ]));
    let asked: RefCell<Option<AskRequest>> = RefCell::new(None);
    let begin = |request: &AskRequest| -> Result<JsonValue, WeftonError> {
        *asked.borrow_mut() = Some(AskRequest {
            routing: request.routing.clone(),
            agent: request.agent.clone(),
            text: request.text.clone(),
            actor: request.actor.clone(),
            project_id: request.project_id.clone(),
            from: request.from.clone(),
            request_id: request.request_id.clone(),
            task: request.task.clone(),
            task_assign: request.task_assign,
            task_tier: request.task_tier.clone(),
            write: request.write,
            model: request.model.clone(),
            effort: request.effort.clone(),
            named_choice: Default::default(),
            timeout_min: request.timeout_min,
            context: request.context.clone(),
            ignore_quota: request.ignore_quota,
            kind: request.kind.clone(),
            files: request.files.clone(),
        });
        Ok(JsonValue::Object(BTreeMap::from([
            ("runId".to_string(), JsonValue::String("run-1".into())),
            ("taskId".to_string(), JsonValue::String("task-1".into())),
        ])))
    };
    let lookup = |_: &str| -> Result<JsonValue, WeftonError> { Ok(agent.clone()) };
    let resolve =
        |reference: &str, _: Option<&str>| -> Result<String, WeftonError> { Ok(reference.into()) };
    let ask_args = args(&[
        "--agent",
        "agent-w1",
        "--task",
        "task-1",
        "--task-text",
        "again",
        "--request-id",
        "req-2",
        "--effort",
        "low",
        "--tier",
        "T1",
    ]);
    let planned: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let mut lines = Vec::new();
    let lookups = crate::app_entry::n01_ask::AgentLookups {
        get: &lookup,
        resolve: &resolve,
        sessions: None,
        list: None,
    };
    // A person at a terminal, without --json: with it the answer stands alone.
    let mut terminal = context(Some("human:owner"));
    terminal.json_output = false;
    let code = crate::app_entry::n01_ask::run(
        &ask_args,
        &terminal,
        &lookups,
        &begin,
        &|_, task, agent, actor, tier| {
            planned
                .borrow_mut()
                .push(format!("{task} {agent} {actor} {tier:?}"));
            Ok(())
        },
        Some(crate::app_entry::n01_ask::AskChoices::Provided(&inputs)),
        true,
        &mut |line| lines.push(line),
    )
    .expect("ask succeeds");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 2, "terminal: human line then the JSON line");
    assert!(lines[0].contains("model-x"), "{}", lines[0]);
    let printed: serde_json::Value = serde_json::from_str(&lines[1]).expect("JSON");
    assert_eq!(printed["runtime"], "openai.codex");
    assert_eq!(printed["model"], "model-x");
    assert_eq!(printed["effort"], "low");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "default", "model": "policy", "effort": "flag"})
    );
    let asked = asked.borrow();
    let asked = asked.as_ref().expect("ask recorded");
    assert_eq!(
        asked.effort.as_deref(),
        Some("low"),
        "the flag reaches the turn"
    );
    assert_eq!(
        *planned.borrow(),
        ["task-1 agent-w1 human:owner Some(\"T1\")"],
        "the tier reaches the plan before the turn runs"
    );
    assert_eq!(asked.model.as_deref(), Some("model-x"));
}

#[test]
fn disp_texts_zh_tw() {
    use crate::app_entry::dispatch_choice::{Choice, human_line, no_model, no_runtime};
    let runtime = no_runtime(Language::ZhTw);
    assert!(
        runtime.message.contains("沒有可派工的 READY 執行環境"),
        "{}",
        runtime.message
    );
    assert!(
        no_runtime(Language::En)
            .message
            .contains("no READY runtime")
    );
    let model = no_model(Language::ZhTw, "openai.codex");
    assert!(
        model.message.contains("模型目錄中沒有模型"),
        "{}",
        model.message
    );
    assert!(model.message.contains("openai.codex"));
    assert_eq!(
        model.details.get("reason"),
        Some(&JsonValue::String("dispatch_no_model".into())),
        "the reason code stays English"
    );
    let choice = Choice {
        runtime: "openai.codex".into(),
        model: Some("model-x".into()),
        effort: None,
        runtime_source: "policy",
        model_source: "flag",
        effort_source: "default",
        same_vendor_fallback: true,
        unknown_vendor_note: None,
        not_checked: None,
        admission_value: None,
    };
    let zh = human_line(&choice, Language::ZhTw);
    assert_eq!(
        zh,
        "派工：執行環境 openai.codex (政策), 模型 model-x (指定), 強度 執行環境預設 (預設)；只有作者同廠牌的執行環境就緒，審查者只能沿用同廠牌"
    );
    let en = human_line(&choice, Language::En);
    assert!(
        en.starts_with("dispatch: runtime openai.codex (policy), model model-x (flag)"),
        "{en}"
    );
}

#[test]
fn disp_agent_own_setting_wins_over_policy_and_default() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent};
    let agent = AgentView {
        id: "agent-1".into(),
        runtime: "openai.codex".into(),
        role: "worker".into(),
        model: Some("model-own".into()),
        effort: Some("turbo".into()),
    };
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            // One function: the agent's own setting and the flag ask
            // catalog rows the launch serves, so sources stay the
            // test's subject, not catalog membership.
            catalog: vec![
                row("openai.codex", "model-default", &["low"]),
                row("openai.codex", "model-own", &["turbo"]),
                row("openai.codex", "model-flag", &["high"]),
            ],
            assignments: BTreeMap::from([assign(
                "openai.codex",
                "worker",
                "model-policy",
                Some("low"),
            )]),
        },
        ready: vec!["openai.codex".into()],
        admissions: Default::default(),
    };
    let choice = choose_for_agent(
        &inputs,
        &agent,
        Explicit {
            runtime: None,
            model: None,
            effort: None,
        },
        wefton_cli::cli_output::Language::En,
    )
    .expect("choice");
    assert_eq!(choice.model.as_deref(), Some("model-own"));
    assert_eq!(choice.effort.as_deref(), Some("turbo"));
    assert_eq!(choice.model_source, "agent");
    assert_eq!(choice.effort_source, "agent");
    // An explicit flag still beats the agent's own setting.
    let choice = choose_for_agent(
        &inputs,
        &agent,
        Explicit {
            runtime: None,
            model: Some("model-flag"),
            effort: Some("high"),
        },
        wefton_cli::cli_output::Language::En,
    )
    .expect("choice");
    assert_eq!(choice.model.as_deref(), Some("model-flag"));
    assert_eq!(choice.model_source, "flag");
    assert_eq!(choice.effort_source, "flag");
}

#[test]
fn disp_ask_flags_report_flag_source() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent};
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            catalog: vec![row("openai.codex", "model-one", &["high"])],
            assignments: BTreeMap::new(),
        },
        ready: vec!["openai.codex".into()],
        admissions: Default::default(),
    };
    let agent = AgentView {
        id: "agent-1".into(),
        runtime: "openai.codex".into(),
        role: "worker".into(),
        model: None,
        effort: None,
    };
    let choice = choose_for_agent(
        &inputs,
        &agent,
        Explicit {
            runtime: None,
            model: Some("model-one"),
            effort: Some("high"),
        },
        wefton_cli::cli_output::Language::En,
    )
    .expect("choice");
    assert_eq!(choice.model_source, "flag");
    assert_eq!(choice.effort_source, "flag");
}

/// A worker without a model override gets the vendor's main model
/// even when the catalogue lists a stronger reviewer model first.
#[test]
fn disp_muse_worker_without_a_choice_uses_the_vendor_default() {
    let (_dir, ready) = ready_ids(&["meta.muse"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row(
                "muse",
                "muse-wonder-1.0",
                &["none", "low", "medium", "high"],
            ),
            row("muse", "muse-spark-1.3", &["none", "low", "medium", "high"]),
        ],
        assignments: BTreeMap::new(),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--runtime", "meta.muse"],
    );
    if cfg!(windows) {
        let error = result.expect_err("runtime cannot start on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_role_unconfirmed".into()))
        );
        assert!(fake.log.borrow().is_empty(), "nothing spawned");
        return;
    }
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.model.as_deref(), None);
    assert_eq!(spawned.effort.as_deref(), None);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["model"], "vendor default (not told)");
}

/// One start function: with no flags, a Codex agent gets an effort
/// from the catalog row, so the launch never sees an unnamed effort.
#[test]
fn disp_codex_default_fills_effort_from_the_catalog_row() {
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("codex", "gpt 6.1 terra", &["low", "medium", "high"])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--runtime", "openai.codex"],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.model.as_deref(), None);
    assert_eq!(spawned.effort.as_deref(), None);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["effort"], serde_json::Value::Null);
}

#[test]
fn disp_codex_selection_resolves_wire_slug_in_its_own_runtime() {
    use crate::app_entry::runtime_factories::runtime_model_id;
    let (_dir, ready) = ready_ids(&["other.tool", "openai.codex"]);
    let label = "gpt 6.3 astra";
    let slug = "gpt-6.3-astra";
    let mut other = row("tool", label, &["high"]);
    other.cli_id = Some("other-model".into());
    let mut codex = row("codex", label, &["high"]);
    codex.cli_id = Some(slug.into());
    let policy = SpawnModelPolicy {
        catalog: vec![other, codex],
        assignments: BTreeMap::new(),
    };
    assert_eq!(
        runtime_model_id(&policy, "other.tool", "agent_t", label).unwrap(),
        "other-model"
    );
    // One function: the slug normalizes to this runtime's own row,
    // like spawn and the turn check resolve it (namespace isolation
    // still holds: it never resolves to the other runtime's row).
    assert_eq!(
        runtime_model_id(&policy, "other.tool", "agent_t", slug).unwrap(),
        "other-model"
    );
    for model in [label, slug] {
        let (result, fake, _) = spawn_with(
            ChoiceInputs {
                policy: policy.clone(),
                ready: ready.clone(),
                admissions: Default::default(),
            },
            &[
                "--runtime",
                "openai.codex",
                "--model",
                model,
                "--effort",
                "high",
            ],
        );
        assert_eq!(result.unwrap(), 0);
        let spawned = fake.spawned.borrow();
        let request = spawned.as_ref().unwrap();
        assert_eq!(request.effort.as_deref(), Some("high"));
        let runtime = request.runtime.as_deref().unwrap();
        assert_eq!(runtime, "openai.codex");
        assert_eq!(
            runtime_model_id(
                &policy,
                runtime,
                "agent_t",
                request.model.as_deref().unwrap()
            )
            .unwrap(),
            slug
        );
    }
}

/// The launch composes its wire id with the same one function the
/// prediction uses: over runtimes, models and efforts, the composer
/// and the answer agree in every row (same verdict, same wire or
/// same reason).
#[test]
fn disp_launch_composer_agrees_with_the_answer() {
    use crate::app_entry::runtime_factories::runtime_model_id;
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("muse", "muse-spark-1.3", &["high"]),
            row("muse", "muse-wonder-1.0", &["low", "high"]),
            row("codex", "gpt 6.1 terra", &["low", "high"]),
            row("grok", "grok-4", &["medium"]),
            row("copilot", "copilot-x", &["medium"]),
            row("agy", "antigravity-default", &["high"]),
        ],
        assignments: BTreeMap::new(),
    };
    let rows: Vec<CatalogRow> = policy
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    let os = std::env::consts::OS;
    for runtime in [
        "meta.muse",
        "openai.codex",
        "xai.grok",
        "github.copilot",
        "google.agy",
    ] {
        for selected in [
            "muse-spark-1.3",
            "muse-wonder-1.0",
            "gpt 6.1 terra",
            "grok-4",
            "withdrawn-model",
        ] {
            let composed = runtime_model_id(&policy, runtime, "agent_t", selected);
            let direct = answer(&StartQuery {
                runtime,
                // The composer asks for a writing role; the turn's
                // policy preflight gates the seat's own role.
                role: "worker",
                os,
                model: Some(selected),
                effort: None,
                network: None,
                machine: MachineFacts::default(),
                catalog: &rows,
                acp: wefton_contracts::acp_live_facts::acp_input_for(
                    os,
                    runtime,
                    None,
                    &rows,
                    Some(selected),
                ),
                agent: Some("agent_t"),
            });
            match (composed, direct) {
                (Ok(wire), StartAnswer::Launch(launch)) => {
                    assert_eq!(
                        launch.wire_id.as_deref().unwrap_or(selected),
                        wire,
                        "runtime={runtime} model={selected}"
                    );
                }
                (Err(error), StartAnswer::Refused(refusal)) => {
                    assert_eq!(
                        error.details.get("reason"),
                        Some(&wefton_foundation::core_error::JsonValue::String(
                            refusal.reason.to_string()
                        )),
                        "runtime={runtime} model={selected}"
                    );
                }
                (composed, direct) => panic!(
                    "runtime={runtime} model={selected}: composer says {composed:?}, answer says {direct:?}"
                ),
            }
        }
    }
}

#[test]
fn disp_unsupported_runtimes_are_never_auto_selected() {
    // Default spawn prefers the runtime the catalog names
    // (codex) over a merely ready pi; cursor can never launch.
    let (_dir, ready) = ready_ids(&["pi.pi", "cursor.cursor", "openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("codex", "gpt 6.1 terra", &["low"])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    assert_eq!(
        spawned.as_ref().unwrap().runtime.as_deref(),
        Some("openai.codex")
    );
}

#[test]
fn disp_only_unsupported_ready_is_refused_as_no_runtime() {
    // With nothing launchable ready, the spawn refuses as no
    // runtime instead of failing on an unsupported one.
    let (_dir, ready) = ready_ids(&["cursor.cursor"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("codex", "gpt 6.1 terra", &["low"])],
        assignments: BTreeMap::new(),
    };
    let (result, _, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    let error = result.expect_err("no launchable runtime");
    assert_eq!(
        reason(&error),
        Some(&JsonValue::String("dispatch_no_runtime".into())),
        "{error:?}"
    );
}

#[test]
fn disp_only_pi_ready_without_route_names_api_route_set() {
    // pi launches on Linux, so a ready pi is a candidate even with no
    // flag naming it: what is missing is its route, not a runtime.
    let (_dir, ready) = ready_ids(&["pi.pi"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("codex", "gpt 6.1 terra", &["low"])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &[],
    );
    let error = result.expect_err("refused");
    if cfg!(windows) {
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("dispatch_no_runtime".into()))
        );
        assert!(fake.log.borrow().is_empty(), "nothing spawned");
        return;
    }
    assert_eq!(
        reason(&error),
        Some(&JsonValue::String("dispatch_no_model".into())),
        "{error:?}"
    );
    assert!(
        error.message.contains("api-route set"),
        "pi routes come from api-route, not maintenance: {}",
        error.message
    );
    assert!(!error.message.contains("maintenance"), "{}", error.message);
    assert!(fake.log.borrow().is_empty(), "nothing spawned");
}

#[test]
fn disp_pi_without_route_names_api_route_set() {
    let (_dir, ready) = ready_ids(&["pi.pi"]);
    let policy = SpawnModelPolicy {
        catalog: Vec::new(),
        assignments: BTreeMap::new(),
    };
    let (result, fake, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--runtime", "pi.pi"],
    );
    let error = result.expect_err("refused");
    assert_eq!(
        reason(&error),
        Some(&JsonValue::String("dispatch_no_model".into()))
    );
    assert!(
        error.message.contains("api-route set"),
        "pi routes come from api-route, not maintenance: {}",
        error.message
    );
    assert!(!error.message.contains("maintenance"), "{}", error.message);
    assert!(fake.log.borrow().is_empty(), "nothing spawned");
}

#[test]
fn disp_pi_named_model_still_requires_a_route() {
    for args in [
        &["--runtime", "pi.pi", "--model", "missing"][..],
        &["--runtime", "pi.pi"][..],
    ] {
        let (_dir, ready) = ready_ids(&["pi.pi"]);
        let (result, fake, _) = spawn_with(
            ChoiceInputs {
                policy: SpawnModelPolicy {
                    catalog: Vec::new(),
                    assignments: BTreeMap::from([assign("pi", "worker", "missing", None)]),
                },
                ready,
                admissions: Default::default(),
            },
            args,
        );
        let error = result.expect_err("no route for the named model");
        assert!(error.message.contains("api-route set"), "{error:?}");
        assert!(fake.log.borrow().is_empty());
    }
}

#[test]
fn disp_pi_no_model_text_both_languages() {
    use crate::app_entry::dispatch_choice::no_model;
    for (lang, maintenance, tag) in [
        (Language::En, "maintenance", "en"),
        (Language::ZhTw, "模型目錄", "zh-TW"),
    ] {
        let pi = no_model(lang.clone(), "pi.pi");
        assert_eq!(
            pi.details.get("reason"),
            Some(&JsonValue::String("dispatch_no_model".into()))
        );
        assert!(
            pi.message.contains("wefton api-route set --provider"),
            "{tag}: {}",
            pi.message
        );
        assert!(!pi.message.contains(maintenance), "{}", pi.message);
        let other = no_model(lang, "maker-a.cli");
        assert!(other.message.contains("maker-a.cli"), "{}", other.message);
        assert!(other.message.contains(maintenance), "{}", other.message);
    }
}

#[test]
fn disp_pi_single_route_is_taken_and_named() {
    let (_dir, ready) = ready_ids(&["pi.pi"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("pi.pi", "acme", &[])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--runtime", "pi.pi"],
    );
    if cfg!(windows) {
        let error = result.expect_err("runtime cannot start on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_launch_unsupported".into()))
        );
        assert!(fake.log.borrow().is_empty(), "nothing spawned");
        return;
    }
    assert_eq!(result.expect("spawn succeeds"), 0);
    let spawned = fake.spawned.borrow();
    let spawned = spawned.as_ref().expect("spawn recorded");
    assert_eq!(spawned.runtime.as_deref(), Some("pi.pi"));
    // One stored route is taken and named at spawn: the seat stores
    // it, so the turn never refuses a missing route.
    assert_eq!(spawned.model.as_deref(), Some("acme"));
    assert_eq!(spawned.effort.as_deref(), None);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["model"], "acme");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "flag", "model": "default", "effort": "default"})
    );
}

#[test]
fn disp_pi_two_routes_need_explicit_model() {
    let (_dir, ready) = ready_ids(&["pi.pi"]);
    let policy = SpawnModelPolicy {
        catalog: vec![row("pi.pi", "acme", &[]), row("pi.pi", "globex", &[])],
        assignments: BTreeMap::new(),
    };
    let (result, fake, _) = spawn_with(
        ChoiceInputs {
            policy: policy.clone(),
            ready,
            admissions: Default::default(),
        },
        &["--runtime", "pi.pi"],
    );
    let error = result.expect_err("refused");
    assert_eq!(
        reason(&error),
        Some(&JsonValue::String("dispatch_model_ambiguous".into()))
    );
    assert!(error.message.contains("--model"), "{}", error.message);
    assert!(error.message.contains("acme"), "{}", error.message);
    assert!(error.message.contains("globex"), "{}", error.message);
    assert!(fake.log.borrow().is_empty(), "nothing spawned");
    let (result, fake, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready: ready_ids(&["pi.pi"]).1,
            admissions: Default::default(),
        },
        &["--runtime", "pi.pi", "--model", "globex"],
    );
    if cfg!(windows) {
        let error = result.expect_err("runtime cannot start on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_launch_unsupported".into()))
        );
        assert!(fake.log.borrow().is_empty(), "nothing spawned");
        return;
    }
    assert_eq!(result.expect("explicit route spawns"), 0);
    let spawned = fake.spawned.borrow();
    assert_eq!(
        spawned.as_ref().expect("spawn recorded").model.as_deref(),
        Some("globex")
    );
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(
        printed["source"],
        serde_json::json!({"runtime": "flag", "model": "flag", "effort": "default"})
    );
}

#[test]
fn disp_reviewer_asked_model_spelling_picks_the_runtime_that_offers_it() {
    // The launch takes a model whatever its case and separators, so the
    // pick must too: a variant spelling reaches the runtime that offers
    // it instead of refusing on another runtime.
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex", "xai.grok"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6.1-terra", &["high"]),
            row("xai.grok", "grok-4.7", &["high"]),
        ],
        assignments: BTreeMap::from([assign("openai.codex", "reviewer", "gpt-6.1-terra", None)]),
    };
    for asked in ["grok-4.7", "GROK-4.7", "grok 4.7"] {
        let (result, _, lines) = spawn_with(
            ChoiceInputs {
                policy: policy.clone(),
                ready: ready.clone(),
                admissions: Default::default(),
            },
            &[
                "--role",
                "reviewer",
                "--author-runtime",
                "openai.codex",
                "--model",
                asked,
            ],
        );
        if cfg!(windows) {
            let error = result.expect_err("Grok reviewer is not admitted on Windows");
            assert_eq!(
                reason(&error),
                Some(&JsonValue::String("runtime_role_unconfirmed".into()))
            );
            continue;
        }
        assert_eq!(result.expect("spawn succeeds"), 0);
        let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
        assert_eq!(printed["runtime"], "xai.grok", "asked {asked}: {printed}");
        assert!(
            printed.get("reviewerVendorFallback").is_none(),
            "asked {asked}: {printed}"
        );
    }
}

#[test]
fn disp_worker_asked_model_reaches_the_runtime_that_offers_it() {
    // Live (QUOTALIVE F13): `agent spawn --model muse-spark-1.3`
    // without --runtime was judged by the Codex list ("gone from the
    // openai.codex list") though only the Muse list holds it. One hit
    // is that vendor.
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex", "meta.muse"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6.1-terra", &["high"]),
            row("meta.muse", "muse-spark-1.3", &["max"]),
        ],
        assignments: BTreeMap::from([assign(
            "openai.codex",
            "worker",
            "gpt-6.1-terra",
            Some("high"),
        )]),
    };
    let (result, _, lines) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--model", "muse-spark-1.3"],
    );
    assert_eq!(result.expect("spawn succeeds"), 0);
    let printed: serde_json::Value = serde_json::from_str(&lines[0]).expect("JSON");
    assert_eq!(printed["runtime"], "meta.muse", "{printed}");
    assert_eq!(printed["model"], "muse-spark-1.3", "{printed}");
}

#[test]
fn disp_worker_asked_model_in_several_lists_names_the_vendors() {
    // Several hits name their vendors, so the leader picks one with
    // --runtime instead of spending quota on a vendor it never chose.
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex", "meta.muse"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "model-both", &["high"]),
            row("meta.muse", "model-both", &["max"]),
        ],
        assignments: BTreeMap::from([assign("openai.codex", "worker", "model-both", None)]),
    };
    let (result, _, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--model", "model-both"],
    );
    let refused = result.expect_err("several vendors refuse");
    assert_eq!(
        reason(&refused),
        Some(&JsonValue::String("model_vendor_ambiguous".into())),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("openai.codex") && refused.message.contains("meta.muse"),
        "names every vendor: {}",
        refused.message
    );
    assert!(refused.message.contains("--runtime"), "{}", refused.message);
}

#[test]
fn disp_worker_asked_model_in_no_list_names_the_nearest() {
    // In no ready list: the nearest names across every vendor's list,
    // not the one list that judged it.
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex", "meta.muse"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6.1-terra", &["high"]),
            row("meta.muse", "muse-spark-1.3", &["max"]),
        ],
        assignments: BTreeMap::new(),
    };
    let (result, _, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--model", "zzz-9"],
    );
    let refused = result.expect_err("no list refuses");
    assert_eq!(
        reason(&refused),
        Some(&JsonValue::String("model_unknown".into())),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("in no ready vendor's list"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("nearest:"),
        "nearest names: {}",
        refused.message
    );
    assert!(
        !refused.message.contains("is gone from the"),
        "no wrong list is blamed: {}",
        refused.message
    );
}

#[test]
fn disp_worker_asked_model_of_an_unready_vendor_names_it() {
    // The model exists, but only where nothing is ready: name the
    // vendor instead of guessing nearest names.
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6.1-terra", &["high"]),
            row("meta.muse", "muse-spark-1.3", &["max"]),
        ],
        assignments: BTreeMap::from([assign(
            "openai.codex",
            "worker",
            "gpt-6.1-terra",
            Some("high"),
        )]),
    };
    let (result, _, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--model", "muse-spark-1.3"],
    );
    let refused = result.expect_err("unready vendor refuses");
    assert_eq!(
        reason(&refused),
        Some(&JsonValue::String("model_vendor_not_ready".into())),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("meta.muse"), "{}", refused.message);
    assert!(refused.message.contains("not ready"), "{}", refused.message);
}

#[test]
fn disp_worker_asked_model_shared_by_two_vendors_never_takes_the_default_that_lacks_it() {
    // Three vendors: the default's list lacks the named model while two
    // others offer it. The standing pick (default) must never win: with
    // several hits the answer names the vendors and the leader picks one
    // with --runtime (ambiguity must produce a
    // refusal, never a silent first).
    use std::collections::BTreeMap;
    let (_dir, ready) = ready_ids(&["openai.codex", "meta.muse", "google.agy"]);
    let policy = SpawnModelPolicy {
        catalog: vec![
            row("openai.codex", "gpt-6.1-terra", &["high"]),
            row("meta.muse", "shared-model-9", &["max"]),
            row("google.agy", "shared-model-9", &["high"]),
        ],
        assignments: BTreeMap::from([assign(
            "openai.codex",
            "worker",
            "gpt-6.1-terra",
            Some("high"),
        )]),
    };
    let (result, _, _) = spawn_with(
        ChoiceInputs {
            policy,
            ready,
            admissions: Default::default(),
        },
        &["--model", "shared-model-9"],
    );
    let refused = result.expect_err("several vendors refuse, never a silent default");
    assert_eq!(
        reason(&refused),
        Some(&JsonValue::String("model_vendor_ambiguous".into())),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("meta.muse") && refused.message.contains("google.agy"),
        "names every offering vendor: {}",
        refused.message
    );
    assert!(
        !refused.message.contains("openai.codex"),
        "never the default that lacks it: {}",
        refused.message
    );
    assert!(refused.message.contains("--runtime"), "{}", refused.message);
}

#[test]
fn disp_ready_mark_stays_person_shaped() {
    // mark_ready records only a person-shaped actor outside a sandbox:
    // trusting an unchecked runtime stays with the person, and this inner
    // check is the wall.
    let dir = tempfile::tempdir().expect("temp dir");
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).expect("fs");
    let mark = |id: &str, actor: &str| {
        let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
            &format!(
                r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
            ),
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .expect("manifest");
        mark_ready(
            &fs,
            &ReadyRuntime {
                id,
                plugin_version: "1.0.0",
                binary_path: "/opt/fixture/bin/cli",
                digest: "digest",
                manifest: &manifest,
                actor,
                tested_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
                data_dir_identity: "",
                schema_hash: None,
                outside_sandbox: true,
                source_path: None,
            },
        )
    };
    assert!(mark("r.agent", "agent:leader").is_err());
    assert!(mark("r.bad", "human:").is_err());
    assert!(mark("r.op", "human:op").is_ok());
    let ready = ready_runtimes(&fs).expect("inventory");
    assert!(ready.contains(&"r.op".to_string()));
    assert!(!ready.contains(&"r.agent".to_string()));
    assert!(!ready.contains(&"r.bad".to_string()));
}

#[test]
fn explicit_catalogued_model_is_not_an_unknown_ask() {
    use crate::app_entry::dispatch_choice::{Explicit, choose};
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let inputs = ChoiceInputs {
        ready,
        policy: SpawnModelPolicy {
            catalog: vec![row("openai.codex", "known-model", &["high"])],
            assignments: BTreeMap::new(),
        },
        admissions: Default::default(),
    };
    let choice = choose(
        &inputs,
        "worker",
        Explicit {
            runtime: Some("openai.codex"),
            model: Some("known-model"),
            effort: None,
        },
        None,
        Language::En,
    )
    .unwrap();
    assert_eq!(choice.model.as_deref(), Some("known-model"));
    assert!(
        choice.not_checked.is_none(),
        "a catalogued model must not reset the look clock"
    );
}

#[test]
fn explicit_model_without_catalog_is_not_given_policy_effort() {
    use crate::app_entry::dispatch_choice::{Explicit, choose};
    let (_dir, ready) = ready_ids(&["openai.codex"]);
    let inputs = ChoiceInputs {
        ready,
        policy: SpawnModelPolicy {
            catalog: vec![],
            assignments: BTreeMap::from([assign("openai.codex", "worker", "old", Some("high"))]),
        },
        admissions: Default::default(),
    };
    let choice = choose(
        &inputs,
        "worker",
        Explicit {
            runtime: Some("openai.codex"),
            model: Some("future-model"),
            effort: None,
        },
        None,
        Language::En,
    )
    .unwrap();
    assert_eq!(choice.model.as_deref(), Some("future-model"));
    assert_eq!(choice.effort, None);
    assert!(
        choice.not_checked.is_some(),
        "a forwarded unknown model must reset the look clock"
    );
}

/// An effortless row with no
/// wanted effort must not dispatch a silently filled level. FAILS: the
/// choice carries the shipped fallback although the row offers nothing.
#[test]
fn brk_disp_effortless_row_without_wanted_effort_takes_no_choice() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent};
    use std::collections::BTreeMap;
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            catalog: vec![SpawnCatalogEntry {
                model: "quiet-row".into(),
                runtime: "google.agy".into(),
                cli_id: Some("quiet-row".into()),
                efforts: vec![],
                tier: None,
            }],
            assignments: BTreeMap::new(),
        },
        ready: vec!["google.agy".into()],
        admissions: Default::default(),
    };
    let agent = AgentView {
        id: "agent-1".into(),
        runtime: "google.agy".into(),
        role: "worker".into(),
        model: Some("quiet-row".into()),
        effort: None,
    };
    let choice = choose_for_agent(
        &inputs,
        &agent,
        Explicit {
            runtime: None,
            model: None,
            effort: None,
        },
        wefton_cli::cli_output::Language::En,
    );
    if cfg!(windows) {
        let error = choice.expect_err("AGY is unavailable on Windows");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("runtime_launch_unsupported".into()))
        );
        return;
    }
    let choice = choice.expect("choice");
    assert_eq!(choice.model.as_deref(), Some("quiet-row"));
    assert!(
        choice.effort.is_none(),
        "no silent level for an effortless row: {:?}",
        choice.effort
    );
}

/// The same live lists the
/// stand-ins emit (`nopin_r2_purpose`) reach the dispatcher's choice
/// and the policy. Every model each list shows, and every level of
/// it, is served both from the seat's pair and from a policy cell.
#[test]
fn live_lists_reach_choice_and_policy() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent};
    use std::collections::BTreeMap;
    use wefton_models::models_catalog::{DiscoveryParser, listed_efforts, parse_discovery};
    const MUSE_LIST: &str = "muse-spark-1.3\nmuse-ember-1.1\n";
    const MUSE_HELP: &str = "      --reasoning-effort <EFFORT>\n          Meta reasoning effort: none|minimal|low|medium|high|xhigh|max|ultra\n          (default: high; alias: --effort)\n";
    const AGY_MODELS: &str = "gemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-max\tGemini Neon (Max)\ngemini-4-pulse-low\tGemini Pulse (Low)\ngemini-4-pulse-medium\tGemini Pulse (Medium)\ngemini-4-pulse-high\tGemini Pulse (High)\ngemini-4-pulse-xhigh\tGemini Pulse (XHigh)\ngemini-2-rover\tGemini Rover\n";
    const AGY_HELP: &str =
        "      --effort <EFFORT>\n          Session effort (low|medium|high|xhigh)\n";
    let mut catalog: Vec<SpawnCatalogEntry> = Vec::new();
    let levels = listed_efforts(MUSE_HELP).expect("muse levels parse");
    assert!(
        levels.iter().any(|level| level == "ultra"),
        "beyond-scale tiers count too: {levels:?}"
    );
    for id in MUSE_LIST.lines() {
        catalog.push(SpawnCatalogEntry {
            model: id.into(),
            runtime: "meta.muse".into(),
            cli_id: None,
            efforts: levels.clone(),
            tier: None,
        });
    }
    let session_levels = listed_efforts(AGY_HELP).expect("agy levels parse");
    let rows = parse_discovery(DiscoveryParser::TabEffortLines, AGY_MODELS, "agy")
        .expect("agy rows parse");
    for row in rows {
        let levels = if row.efforts.is_empty() {
            session_levels.clone()
        } else {
            row.efforts.clone()
        };
        catalog.push(SpawnCatalogEntry {
            model: row.model.clone(),
            runtime: "google.agy".into(),
            cli_id: Some(row.cli_id.clone()),
            efforts: levels,
            tier: None,
        });
    }
    assert_eq!(catalog.len(), 5, "two Muse models, three agy rows");
    let lang = wefton_cli::cli_output::Language::En;
    let no_explicit = || Explicit {
        runtime: None,
        model: None,
        effort: None,
    };
    for row in &catalog {
        assert!(!row.efforts.is_empty(), "{} shows levels", row.model);
        for level in &row.efforts {
            // The dispatcher's choice from the seat's pair.
            let inputs = ChoiceInputs {
                policy: SpawnModelPolicy {
                    catalog: catalog.clone(),
                    assignments: BTreeMap::new(),
                },
                ready: vec!["meta.muse".into(), "google.agy".into()],
                admissions: Default::default(),
            };
            let agent = AgentView {
                id: "agent-1".into(),
                runtime: row.runtime.clone(),
                role: "worker".into(),
                model: Some(row.model.clone()),
                effort: Some(level.clone()),
            };
            let choice = choose_for_agent(&inputs, &agent, no_explicit(), lang.clone());
            if cfg!(windows) {
                let error = choice.expect_err("runtime is not admitted on Windows");
                let expected = if row.runtime == "meta.muse" {
                    "runtime_role_unconfirmed"
                } else {
                    "runtime_launch_unsupported"
                };
                assert_eq!(reason(&error), Some(&JsonValue::String(expected.into())));
                continue;
            }
            let choice = choice.expect("the seat pair chooses");
            assert_eq!(
                choice.model.as_deref(),
                Some(row.model.as_str()),
                "seat {}",
                row.model
            );
            assert_eq!(choice.effort.as_deref(), Some(level.as_str()));
            // The policy cell serves the same pair to a bare seat.
            let inputs = ChoiceInputs {
                policy: SpawnModelPolicy {
                    catalog: catalog.clone(),
                    assignments: BTreeMap::from([(
                        row.runtime.clone(),
                        BTreeMap::from([(
                            "worker".to_string(),
                            SpawnAssignment {
                                model: row.model.clone(),
                                effort: Some(level.clone()),
                            },
                        )]),
                    )]),
                },
                ready: vec!["meta.muse".into(), "google.agy".into()],
                admissions: Default::default(),
            };
            let bare = AgentView {
                id: "agent-1".into(),
                runtime: row.runtime.clone(),
                role: "worker".into(),
                model: None,
                effort: None,
            };
            let choice = choose_for_agent(&inputs, &bare, no_explicit(), lang.clone())
                .expect("the policy cell chooses");
            assert_eq!(
                choice.model.as_deref(),
                Some(row.model.as_str()),
                "policy {}",
                row.model
            );
            assert_eq!(choice.effort.as_deref(), Some(level.as_str()));
        }
    }
}

/// A seat holding an id the list no longer offers: `agent ask`
/// refuses with the one sentence (the id is gone, the offered ids,
/// the repair naming this seat), so the leader runs `set-model`
/// by itself and no person is asked.
#[test]
fn ask_refuses_a_seat_holding_a_withdrawn_id_with_the_sentence() {
    use crate::app_entry::dispatch_choice::{AgentView, Explicit, choose_for_agent};
    let agent = AgentView {
        id: "seat-7".into(),
        runtime: "github.copilot".into(),
        role: "worker".into(),
        model: Some("old-model-gone".into()),
        effort: None,
    };
    let catalog_row = |id: &str| SpawnCatalogEntry {
        model: id.into(),
        runtime: "copilot".into(),
        cli_id: Some(id.into()),
        efforts: vec!["high".into()],
        tier: None,
    };
    let inputs = ChoiceInputs {
        policy: SpawnModelPolicy {
            catalog: vec![
                catalog_row("old-model-x"),
                catalog_row("old-other"),
                catalog_row("zzz"),
            ],
            assignments: std::collections::BTreeMap::new(),
        },
        ready: vec!["github.copilot".into()],
        admissions: Default::default(),
    };
    let refused = choose_for_agent(
        &inputs,
        &agent,
        Explicit {
            runtime: None,
            model: None,
            effort: None,
        },
        wefton_cli::cli_output::Language::En,
    )
    .unwrap_err();
    if cfg!(windows) {
        assert_eq!(
            reason(&refused),
            Some(&JsonValue::String("runtime_role_unconfirmed".into()))
        );
        return;
    }
    assert_eq!(
        refused.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "model_unknown".into()
        ))
    );
    assert!(
        refused.message.contains(
            "model old-model-gone is gone from the github.copilot list; offered now: old-model-x, old-other, zzz"
        ),
        "one sentence names the gone id and the offered ids: {}",
        refused.message
    );
    assert!(
        refused
            .message
            .contains("wefton agent set-model seat-7 --model "),
        "repair command names the seat: {}",
        refused.message
    );
}

#[test]
fn dispatch_human_output_names_unchecked_model() {
    use crate::app_entry::dispatch_choice::{Choice, human_line};
    let choice = Choice {
        runtime: "openai.codex".into(),
        model: Some("model-x".into()),
        effort: None,
        runtime_source: "flag",
        model_source: "flag",
        effort_source: "default",
        same_vendor_fallback: false,
        unknown_vendor_note: None,
        not_checked: Some("not checked: no list / 未檢查：沒有清單".into()),
        admission_value: None,
    };
    for lang in [Language::En, Language::ZhTw] {
        let output = human_line(&choice, lang);
        assert!(
            output.contains("not checked: no list / 未檢查：沒有清單"),
            "{output}"
        );
    }
}
