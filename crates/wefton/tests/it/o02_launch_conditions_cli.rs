#![cfg(target_os = "linux")]
//! O02: a refused `agent spawn` names every failing condition at once and
//! leaves the data directory without an agent, task or message row.
use crate::harness::Prod;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

/// Byte-for-byte snapshot of every file under the data dir (the whole
/// store, all tables and project stores), as sorted (relative path,
/// contents) pairs. Any addition, removal or content change shows up.
fn store_snapshot(prod: &Prod) -> Vec<(String, Vec<u8>)> {
    crate::harness::snapshot_dir::snapshot_dir(prod.data_dir())
}

#[test]
fn spawn_refusal_lists_all_blockers_and_changes_nothing() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    let before = store_snapshot(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "agent:ghost",
        "--name",
        "worker",
        "--task-title",
        "work",
        "--runtime",
        "no.such.runtime",
        "--model",
        "no-such-model",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("launch_blocked"), "{stderr}");
    for condition in ["runtime_admitted", "policy_present", "sender_resolved"] {
        assert!(stderr.contains(&format!("[{condition}]")), "{stderr}");
    }
    assert!(stderr.contains("Fix:"), "{stderr}");
    // EndpointsVerified is Windows-only signed egress: on Linux it must be
    // listed explicitly as not applicable, never omitted and never a blocker.
    assert!(
        stderr.contains("[endpoints_verified] not_applicable"),
        "{stderr}"
    );
    assert!(stderr.contains("不適用"), "{stderr}");
    // The whole store (every file under the data dir) is byte-identical
    // before and after the refusal: no table anywhere may change.
    let after = store_snapshot(&prod);
    assert!(
        before == after,
        "store changed across refusal: removed/changed {:?}, added/changed {:?}",
        before
            .iter()
            .filter(|entry| !after.contains(entry))
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>(),
        after
            .iter()
            .filter(|entry| !before.contains(entry))
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>(),
    );
}

/// Guards the preflight side only: a reviewer without `--task-title` is still
/// probed, so an unavailable runtime is refused as `launch_blocked` and
/// nothing changes. Reaching the parser is covered by
/// `reviewer_spawn_without_task_title_passes_preflight_and_reaches_the_parser`.
#[test]
fn reviewer_spawn_without_task_title_is_still_preflight_checked() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    let before = store_snapshot(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:alex",
        "--name",
        "rv",
        "--role",
        "reviewer",
        "--runtime",
        "meta.muse",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("launch_blocked"), "{stderr}");
    assert!(stderr.contains("[runtime_admitted]"), "{stderr}");
    let after = store_snapshot(&prod);
    assert!(before == after, "store changed across reviewer refusal");
}

/// A READY runtime is registered, so the refusal below can only come from the
/// model check; disabling that check drops `[model_and_effort]` from the list.
fn ready_runtime_with_catalog(prod: &Prod) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let dir = prod.data_dir();
    let binary = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"openai.codex","state":"READY","path":"{}","plugin_version":"0.163.0"}}]}}"#,
            binary.display()
        ),
    )
    .unwrap();
    let text = |s: &str| JsonValue::String(s.into());
    let entry = JsonValue::Object(
        [
            ("model".into(), text("gpt-5.6-terra")),
            ("cli".into(), text("openai.codex")),
            ("cliId".into(), text("gpt-5.6-terra")),
            (
                "efforts".into(),
                JsonValue::Array([text("low"), text("high")].into()),
            ),
        ]
        .into(),
    );
    prod.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [("catalog".into(), JsonValue::Array([entry].into()))].into(),
            },
        )
        .unwrap();
}

fn spawn_with(prod: &Prod, model: &str, effort: &str) -> String {
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "worker",
        "--task-title",
        "work",
        "--runtime",
        "openai.codex",
        "--model",
        model,
        "--effort",
        effort,
    ]);
    assert!(!out.status.success(), "{}", out.stderr_str());
    out.stderr_str()
}

#[test]
fn spawn_with_ready_runtime_forwards_an_unknown_model_and_refuses_an_unknown_effort() {
    // Without a list the written model is taken as written (not
    // checked), so it is not a model blocker; the missing launch
    // policy below blocks instead. An unknown effort for a catalog
    // model still refuses at the model gate.
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_without_models(&prod);
    let unknown_model = spawn_with(&prod, "no-such-model", "high");
    assert!(
        !unknown_model.contains("[model_and_effort]"),
        "{unknown_model}"
    );
    assert!(
        unknown_model.contains("[policy_present]"),
        "{unknown_model}"
    );
    // With a list, an unknown effort for a catalog model refuses.
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_with_catalog(&prod);
    let unknown_effort = spawn_with(&prod, "gpt-5.6-terra", "no-such-effort");
    assert!(
        unknown_effort.contains("[model_and_effort]"),
        "{unknown_effort}"
    );
    assert!(
        !unknown_effort.contains("[runtime_admitted]"),
        "{unknown_effort}"
    );
    // Control: a catalog model with an offered effort is not a model blocker.
    let valid = spawn_with(&prod, "gpt-5.6-terra", "high");
    assert!(!valid.contains("[model_and_effort]"), "{valid}");
}

#[test]
fn spawn_with_ready_runtime_refuses_an_unknown_model_or_effort() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_with_catalog(&prod);
    let unknown_model = spawn_with(&prod, "no-such-model", "high");
    assert!(
        unknown_model.contains("[model_and_effort]"),
        "{unknown_model}"
    );
    assert!(
        !unknown_model.contains("[runtime_admitted]"),
        "{unknown_model}"
    );
    let unknown_effort = spawn_with(&prod, "gpt-5.6-terra", "no-such-effort");
    assert!(
        unknown_effort.contains("[model_and_effort]"),
        "{unknown_effort}"
    );
    // Control: a catalog model with an offered effort is not a model blocker.
    let valid = spawn_with(&prod, "gpt-5.6-terra", "high");
    assert!(!valid.contains("[model_and_effort]"), "{valid}");
}

/// Registers a READY `meta.muse` runtime with one catalog model and a project
/// row carrying a current launch policy, so every launch condition passes.
fn launch_ready_project(prod: &Prod) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;
    let text = |s: &str| JsonValue::String(s.into());
    let dir = prod.data_dir();
    let binary = dir.join("stub-muse");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh
if [ \"$1\" = \"--version\" ]; then echo 1.0.0; fi
",
        0o755,
    )
    .unwrap();
    // A leader needs a runtime whose role file has a leader part.
    let codex = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &codex,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"meta.muse","state":"READY","path":"{}","plugin_version":"1.0.0"}},{{"id":"openai.codex","state":"READY","path":"{}","plugin_version":"0.163.0"}}]}}"#,
            binary.display(),
            codex.display()
        ),
    )
    .unwrap();
    // One function: the rigs spawn the model the installed CLI
    // launches, because the pin is launch truth.
    let entry = JsonValue::Object(
        [
            ("model".into(), text("muse-spark-1.3")),
            ("cli".into(), text("meta.muse")),
            ("cliId".into(), text("muse-spark-1.3")),
            ("efforts".into(), JsonValue::Array([text("high")].into())),
        ]
        .into(),
    );
    let lead_entry = JsonValue::Object(
        [
            ("model".into(), text("gpt 6.2 sol")),
            ("cli".into(), text("openai.codex")),
            ("cliId".into(), text("gpt-6.2-sol")),
            ("efforts".into(), JsonValue::Array([text("high")].into())),
        ]
        .into(),
    );
    let store = prod.state_inputs().state.store();
    store
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [(
                    "catalog".into(),
                    JsonValue::Array([entry, lead_entry].into()),
                )]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), text("reviewer-title")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("policy".into(), JsonValue::Object(Default::default())),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// Reviewer spawn through the production CLI with no `--task-title`.
fn spawn_reviewer(prod: &Prod) -> (bool, String, String) {
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "rv",
        "--role",
        "reviewer",
        "--runtime",
        "meta.muse",
        "--model",
        "muse-spark-1.3",
        "--effort",
        "high",
    ]);
    (
        out.status.success(),
        out.stderr_str(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Every launch condition passes (READY runtime, catalog model, current
/// policy, human actor) and a leader is elected first (a leader spawn is its
/// own sender), so the reviewer spawn leaves preflight, passes the sender
/// check and reaches the parser. It then succeeds and creates the agent and
/// its task. Restoring the title requirement in `parse_inputs` alone turns
/// the call into `missing input: task title (--task-title)`.
#[test]
fn reviewer_spawn_without_task_title_passes_preflight_and_reaches_the_parser() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let lead = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        "leader",
        "--task-title",
        "lead the project",
        "--runtime",
        "openai.codex",
        "--model",
        "gpt 6.2 sol",
        "--effort",
        "high",
    ]);
    assert!(lead.status.success(), "{}", lead.stderr_str());
    let (ok, stderr, stdout) = spawn_reviewer(&prod);
    assert!(ok, "{stderr}");
    assert!(!stderr.contains("missing input"), "{stderr}");
    assert!(!stderr.contains("launch_blocked"), "{stderr}");
    assert!(stdout.contains("\"agentId\":\"agent_"), "{stdout}");
    // A reviewer gets work from a review request: no task, no turn.
    assert!(stdout.contains("\"seat\":true"), "{stdout}");
    assert!(!stdout.contains("\"taskId\""), "{stdout}");
}

#[test]
fn an_effort_the_runtime_cannot_launch_is_refused_at_spawn() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        // muse takes no leader seat; ask a role it takes.
        "reviewer",
        "--task-title",
        "lead the project",
        "--runtime",
        "meta.muse",
        "--model",
        "muse-spark-1.3",
        "--effort",
        "medium",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("valid efforts: high"), "{stderr}");
}

fn spawn_leader(prod: &Prod, extra: &[&str]) -> (bool, String) {
    let mut args = vec![
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        "leader",
        "--task-title",
        "lead the project",
    ];
    args.extend_from_slice(extra);
    let out = prod.run_cli(&args);
    (out.status.success(), out.stderr_str())
}

#[test]
fn leader_spawn_on_a_runtime_without_a_leader_part_succeeds() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let (ok, stderr) = spawn_leader(
        &prod,
        &[
            "--runtime",
            "meta.muse",
            "--model",
            "muse-spark-1.3",
            "--effort",
            "high",
        ],
    );
    assert!(ok, "leader seat needs no runtime leader role: {stderr}");
}

#[test]
fn leader_spawn_without_a_runtime_succeeds_with_muse_only() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let dir = prod.data_dir();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"meta.muse","state":"READY","path":"{}","plugin_version":"1.0.0"}}]}}"#,
            dir.join("stub-muse").display()
        ),
    )
    .unwrap();
    let (ok, stderr) = spawn_leader(&prod, &[]);
    assert!(ok, "leader seat needs no runtime: {stderr}");
}

/// Control on the same ready project: a worker without a title is still
/// refused by the parser with the unchanged message.
#[test]
fn worker_spawn_without_task_title_is_still_refused_by_the_parser() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "w",
        "--runtime",
        "meta.muse",
        "--model",
        "muse-spark-1.3",
        "--effort",
        "high",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("missing input: task title (--task-title)"),
        "{stderr}"
    );
}

/// A READY runtime whose catalog holds no model, through the
/// real `agent spawn` path. Nobody naming a model starts on the
/// vendor's own default; the Fix of a refusal must name a real
/// command, never the removed `wefton models` group.
fn ready_runtime_without_models(prod: &Prod) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let dir = prod.data_dir();
    let binary = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"openai.codex","state":"READY","path":"{}","plugin_version":"0.163.0"}}]}}"#,
            binary.display()
        ),
    )
    .unwrap();
    prod.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [("catalog".into(), JsonValue::Array([].into()))].into(),
            },
        )
        .unwrap();
}

/// Registers READY runtimes with an empty catalog and a project row
/// carrying a current launch policy, so an unnamed spawn passes every
/// launch condition.
fn launch_ready_project_without_models(prod: &Prod) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;
    let text = |s: &str| JsonValue::String(s.into());
    let dir = prod.data_dir();
    let binary = dir.join("stub-muse");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 1.0.0; fi\n",
        0o755,
    )
    .unwrap();
    let codex = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &codex,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"meta.muse","state":"READY","path":"{}","plugin_version":"1.0.0"}},{{"id":"openai.codex","state":"READY","path":"{}","plugin_version":"0.163.0"}}]}}"#,
            binary.display(),
            codex.display()
        ),
    )
    .unwrap();
    let store = prod.state_inputs().state.store();
    store
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [("catalog".into(), JsonValue::Array([].into()))].into(),
            },
        )
        .unwrap();
    store
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), text("reviewer-title")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("policy".into(), JsonValue::Object(Default::default())),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn spawn_without_model_empty_catalog_starts_on_the_vendor_default() {
    let prod = Prod::new();
    launch_ready_project_without_models(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        "leader",
        "--task-title",
        "work",
        "--runtime",
        "openai.codex",
        // Nothing written: an empty catalog does not block the
        // vendor's own default, and the spawn does not invent a name.
        // The first leader spawn takes the lead itself, so no
        // prior sender is needed.
    ]);
    let stderr = out.stderr_str();
    assert!(out.status.success(), "{stderr}");
    assert!(
        !stderr.contains("wefton models"),
        "names the removed models command: {stderr}"
    );
    let stdout = out.stdout_str();
    assert!(
        stdout.contains("\"model\":\"vendor default (not told)\""),
        "{stdout}"
    );
}

/// A written model the catalog does not hold refuses through
/// the real `agent spawn` path; the Fix must name a real command,
/// never the removed `wefton models` group.
#[test]
fn spawn_with_unknown_model_fix_names_a_real_command() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_with_catalog(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "worker",
        "--task-title",
        "work",
        "--runtime",
        "openai.codex",
        "--model",
        "no-such-model",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("launch_blocked"), "{stderr}");
    assert!(stderr.contains("[model_and_effort]"), "{stderr}");
    assert!(stderr.contains("Fix:"), "{stderr}");
    assert!(
        !stderr.contains("wefton models"),
        "Fix names the removed models command: {stderr}"
    );
    // No seat exists yet, so the Fix syncs the catalog first: a real
    // command, never the removed `wefton models` group.
    assert!(
        stderr.contains("wefton maintenance"),
        "Fix names no real command: {stderr}"
    );
    // Both languages travel in the refusal line.
    assert!(stderr.contains("修正"), "{stderr}");
}

/// An explicitly requested runtime that is not READY fails admission
/// first: blaming the model catalog (with a maintenance hint) misleads,
/// because maintenance cannot sync models for a runtime setup never admitted.
#[test]
fn spawn_with_unadmitted_runtime_names_admission_not_the_catalog() {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_without_models(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "worker",
        "--task-title",
        "work",
        "--runtime",
        "github.copilot",
    ]);
    let stderr = out.stderr_str();
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("launch_blocked"), "{stderr}");
    assert!(
        stderr.contains("[runtime_admitted] runtime_not_ready"),
        "{stderr}"
    );
    assert!(stderr.contains("run `wefton setup`"), "{stderr}");
    assert!(stderr.contains("請執行 `wefton setup`"), "{stderr}");
    assert!(
        !stderr.contains("[model_and_effort]"),
        "admission fault misfiled as model fault: {stderr}"
    );
    assert!(
        !stderr.contains("maintenance"),
        "unactionable maintenance hint for an unadmitted runtime: {stderr}"
    );
}

/// Every user-visible Fix hint may only name commands that exist.
/// Harvested through production code only: the real CLI refusal and hint
/// lines, the setup data-dir refusal, the real `blocker` catalog for every
/// condition/reason arm, and the real model-policy validation errors.
/// (The platform-fault catalog and the Windows first-run/status texts live
/// behind `pub(crate)` and are scanned by unit tests next to their catalogs.)
#[test]
fn all_fix_hints_name_only_real_commands() {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_model_rules::model_policy::{
        CatalogEntry, ModelAssignments, ModelPolicy, RoleAssignments, validate_model_policy,
    };
    use wefton_session_rules::launch_conditions::{Condition, blocker};

    // The true installed set: what the real binary registers (backup, task,
    // wait, message, resource, result plus the n01 groups), version and batch.
    let mut valid: Vec<String> = wefton::installed_command_handlers(stub_handler, stub_handler)
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    valid.extend(["version", "batch"].iter().map(|s| s.to_string()));

    let mut fix_texts: Vec<String> = Vec::new();
    for line in no_catalog_refusal_stderr().lines() {
        if line.contains("Fix:") {
            fix_texts.push(line.to_owned());
        }
    }
    for line in unknown_model_refusal_stderr().lines() {
        if line.contains("Fix:") {
            fix_texts.push(line.to_owned());
        }
    }
    // Removed-group and removed-sandbox hints name their replacements.
    for args in [&["models"][..], &["sandbox", "init"][..]] {
        let out = Prod::new().run_cli(args);
        for line in out.stderr_str().lines() {
            if line.contains("use:") {
                fix_texts.push(line.to_owned());
            }
        }
    }
    // Setup data-dir refusal (pure-string trigger, no filesystem use).
    match wefton_setup::data_dir_check::check_data_dir(std::path::Path::new(
        r"C:\Users\a\AppData\Local\Packages\Vendor.App_abc\LocalCache\Local\wefton",
    )) {
        Err(refusal) => {
            fix_texts.push(refusal.fix_en.to_owned());
            fix_texts.push(refusal.fix_zh_tw.to_owned());
        }
        Ok(()) => panic!("redirected profile path must be refused"),
    }

    fn probe_error(reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::InvalidInput,
            message: "probe".into(),
            details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        }
    }
    let arms: &[(Condition, &[&str])] = &[
        (
            Condition::RuntimeAdmitted,
            &[
                "runtime_transport_missing",
                "dispatch_no_runtime",
                "runtime_not_ready",
                "runtime_pool_held",
                "zzz_other",
            ],
        ),
        (
            Condition::ModelAndEffort,
            &[
                "model_unknown",
                "dispatch_no_model",
                "model_not_in_catalog",
                "model_ambiguous",
                "effort_unknown",
                "effort_not_in_model",
                "model_unresolved",
                "zzz_other",
            ],
        ),
        (
            Condition::PolicyPresent,
            &["current_policy_document_missing", "zzz_other"],
        ),
        (
            Condition::LoginApproved,
            &["current_policy_sign_in_outside_logins", "zzz_other"],
        ),
        (Condition::EndpointsVerified, &["zzz_other"]),
        (Condition::SenderResolved, &["zzz_other"]),
        (Condition::ScopeInDataRoot, &["zzz_other"]),
    ];
    for (condition, reasons) in arms {
        for reason in *reasons {
            let b = blocker(*condition, &probe_error(reason));
            fix_texts.push(b.fix_en.to_owned());
            fix_texts.push(b.fix_zh.to_owned());
        }
    }

    fn policy_with(
        catalog: Vec<CatalogEntry>,
        runtimes: Vec<(String, RoleAssignments)>,
    ) -> ModelPolicy {
        ModelPolicy {
            catalog,
            assignments: ModelAssignments {
                leader: None,
                runtimes: runtimes.into_iter().collect(),
            },
            leader_agent_id: None,
            agent_overrides: BTreeMap::new(),
            task_tier_map: None,
            revision: 1,
            allowed_models: Vec::new(),
            denied_models: Vec::new(),
        }
    }
    fn entry() -> CatalogEntry {
        CatalogEntry {
            cli: "rt".into(),
            model: "m".into(),
            efforts: vec!["low".into()],
            cli_id: None,
            price: None,
            effort_multipliers: None,
            tier_evidence: None,
            tier_override: None,
            available: None,
            discovery_source: None,
            raw_ids: Vec::new(),
            tier_provenance: None,
            price_provenance: None,
            usage_provenance: None,
            research_state: None,
            alias_for: None,
            probed_at: None,
            probed_binary_hash: None,
            probed_sign_in: None,
        }
    }
    fn roles(worker: Option<wefton_model_rules::model_policy::ModelAssignment>) -> RoleAssignments {
        RoleAssignments {
            leader: None,
            worker,
            reviewer: None,
        }
    }
    // assignment_cli_unknown arm.
    let error = validate_model_policy(&policy_with(
        vec![entry()],
        vec![("other".into(), roles(None))],
    ))
    .expect_err("unknown runtime must fail validation");
    fix_texts.push(error.message.clone());
    // model_not_in_catalog arm.
    let error = validate_model_policy(&policy_with(
        vec![entry()],
        vec![(
            "rt".into(),
            roles(Some(wefton_model_rules::model_policy::ModelAssignment {
                model: "nope".into(),
                effort: None,
            })),
        )],
    ))
    .expect_err("unknown model must fail validation");
    fix_texts.push(error.message.clone());

    /// Command-position references only (see platform_check/faults.rs).
    fn wefton_words(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for marker in ["wefton ", "wefton.cmd "] {
            let mut rest = text;
            while let Some(i) = rest.find(marker) {
                let before = rest[..i].chars().next_back();
                let after = &rest[i + marker.len()..];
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
        }
        out
    }

    // Every hint also as the product renders it on Windows (the installed output path with
    // the Windows platform): the installed command is `wefton` there too, so the rendering
    // must name exactly the commands of the hint, never a `wefton.cmd` that is not installed.
    let windows = {
        use wefton_feature_ports::commands::GlobalContext;
        let handlers = wefton::installed_command_handlers(stub_handler, stub_handler);
        wefton_cli::compose::installed_command_registry(
            GlobalContext {
                data_dir: std::env::temp_dir().join("o02-windows-rendering"),
                data_source: "test".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: "win32".into(),
            },
            stub_handler,
            &handlers,
        )
        .expect("installed registry")
    };
    let mut words: Vec<String> = Vec::new();
    for text in &fix_texts {
        use wefton_feature_ports::commands::CommandRegistry;
        words.extend(wefton_words(text));
        let rendered = windows.sanitized_output(text).text;
        assert!(
            !rendered.contains("wefton.cmd"),
            "Windows rendering names a command that is not installed: {rendered}"
        );
        assert_eq!(
            wefton_words(&rendered),
            wefton_words(text),
            "Windows rendering changed the commands of the hint: {text} -> {rendered}"
        );
        words.extend(wefton_words(&rendered));
    }
    for word in &words {
        assert!(
            valid.iter().any(|v| v == word),
            "Fix hint names unknown command `wefton {word}` (valid: {valid:?})"
        );
    }
    assert!(
        words.iter().any(|w| w == "maintenance"),
        "harvest missed the maintenance fix: {fix_texts:?}"
    );
}

fn no_catalog_refusal_stderr() -> String {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_without_models(&prod);
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "worker",
        "--task-title",
        "work",
        "--runtime",
        "openai.codex",
        "--model",
        "gpt-5.6-terra",
        "--effort",
        "low",
    ]);
    assert!(!out.status.success(), "{}", out.stderr_str());
    out.stderr_str()
}

fn unknown_model_refusal_stderr() -> String {
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    ready_runtime_with_catalog(&prod);
    spawn_with(&prod, "no-such-model", "high")
}

fn stub_handler(
    _argv: &[String],
    _context: &wefton_feature_ports::commands::GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

#[test]
fn a_seat_spawn_works_on_the_installed_command_line() {
    let prod = Prod::new();
    launch_ready_project(&prod);
    let spawn = |name: &str, role: &str| {
        prod.run_cli(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:tester",
            "--name",
            name,
            "--role",
            role,
            "--seat",
            "--runtime",
            if role == "leader" {
                "openai.codex"
            } else {
                "meta.muse"
            },
            "--model",
            if role == "leader" {
                "gpt 6.2 sol"
            } else {
                "muse-spark-1.3"
            },
            "--effort",
            "high",
        ])
    };
    // Not a worker: its worktree needs a repo folder, which this project lacks.
    // A seat must still be able to take a turn later, and the role
    // file gives muse no researcher, so the second seat reviews.
    for (name, role) in [("lead", "leader"), ("r", "reviewer")] {
        let out = spawn(name, role);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{role}: {}", out.stderr_str());
        assert!(stdout.contains("\"seat\":true"), "{stdout}");
        assert!(!stdout.contains("\"taskId\""), "{stdout}");
    }
}

#[test]
fn models_list_shows_only_launchable_efforts_and_marks_the_rest() {
    // T9: no runtime is fixed to one model or effort: spark shows the
    // whole catalog range it offers (none..high), wonder reads
    // available with its high, and a row the sync marked down still
    // reads unavailable.
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    let text = |s: &str| JsonValue::String(s.into());
    let entry = |model: &str, cli: &str, efforts: &[&str], available: bool| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text(cli)),
                ("cliId".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array(efforts.iter().map(|e| text(e)).collect()),
                ),
                ("available".into(), JsonValue::Bool(available)),
            ]
            .into(),
        )
    };
    prod.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [
                    (
                        "catalog".into(),
                        JsonValue::Array(
                            [
                                entry(
                                    "muse-spark-1.3",
                                    "meta.muse",
                                    &["none", "minimal", "low", "medium", "high"],
                                    true,
                                ),
                                entry("muse-wonder-1.0", "meta.muse", &["high"], true),
                                entry("ghost-1", "no.such", &["high"], false),
                            ]
                            .into(),
                        ),
                    ),
                    (
                        "assignments".into(),
                        JsonValue::Object([("leader".into(), JsonValue::Null)].into()),
                    ),
                    (
                        "revision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let out = prod.run_cli(&["models", "list", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let models = list["models"].as_array().unwrap();
    assert_eq!(models.len(), 3, "{list}");
    let spark = models
        .iter()
        .find(|row| row["model"] == "muse-spark-1.3")
        .unwrap();
    assert_eq!(spark["available"], true, "{list}");
    assert_eq!(
        spark["efforts"],
        serde_json::json!(["none", "minimal", "low", "medium", "high"]),
        "{list}"
    );
    let wonder = models
        .iter()
        .find(|row| row["model"] == "muse-wonder-1.0")
        .unwrap();
    assert_eq!(wonder["available"], true, "{list}");
    assert_eq!(wonder["efforts"], serde_json::json!(["high"]), "{list}");
    let ghost = models.iter().find(|row| row["model"] == "ghost-1").unwrap();
    assert_eq!(ghost["available"], false, "{list}");
}

#[test]
fn models_list_shows_the_persons_pi_routes_as_models() {
    // A stored pi route is a model name for spawn and dispatch, so the
    // printed list shows it beside the probed catalog, once even when
    // the catalog already holds the same name.
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;
    let text = |s: &str| JsonValue::String(s.into());
    let seed = |prod: &crate::harness::Prod, catalog: Vec<JsonValue>| {
        prod.state_inputs()
            .state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [
                        ("catalog".into(), JsonValue::Array(catalog)),
                        (
                            "assignments".into(),
                            JsonValue::Object([("leader".into(), JsonValue::Null)].into()),
                        ),
                        (
                            "revision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        prod.state_inputs()
            .state
            .store()
            .insert(
                "api-routes",
                &InsertRecord {
                    id: "my-route".into(),
                    fields: [("model".into(), text("some-model"))].into(),
                },
            )
            .unwrap();
    };
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    seed(
        &prod,
        vec![JsonValue::Object(
            [
                ("model".into(), text("opus")),
                // As sync writes it: the short cli, one name with the
                // route rows, so both stand in the list together.
                ("cli".into(), text("pi")),
                ("cliId".into(), text("opus")),
                ("efforts".into(), JsonValue::Array(vec![text("high")])),
            ]
            .into(),
        )],
    );
    let out = prod.run_cli(&["models", "list", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let models = list["models"].as_array().unwrap();
    let route = models
        .iter()
        .find(|row| row["model"] == "my-route")
        .unwrap_or_else(|| panic!("the route stands in the list: {list}"));
    assert_eq!(route["runtime"], "pi.pi", "{list}");
    assert_eq!(route["available"], true, "{list}");
    assert!(
        models.iter().any(|row| row["model"] == "opus"),
        "the catalog row stays: {list}"
    );
    // The same name in the catalog and in the routes prints once.
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    seed(
        &prod,
        vec![JsonValue::Object(
            [
                ("model".into(), text("my-route")),
                ("cli".into(), text("pi.pi")),
                ("cliId".into(), text("my-route")),
                ("efforts".into(), JsonValue::Array(vec![text("high")])),
            ]
            .into(),
        )],
    );
    let out = prod.run_cli(&["models", "list", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let models = list["models"].as_array().unwrap();
    assert_eq!(
        models
            .iter()
            .filter(|row| row["model"] == "my-route")
            .count(),
        1,
        "{list}"
    );
    // A probed row stores the short cli (`pi`), one name with the
    // route rows: the same name still prints once.
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    seed(
        &prod,
        vec![JsonValue::Object(
            [
                ("model".into(), text("my-route")),
                ("cli".into(), text("pi")),
                ("cliId".into(), text("my-route")),
                ("efforts".into(), JsonValue::Array(vec![text("high")])),
            ]
            .into(),
        )],
    );
    let out = prod.run_cli(&["models", "list", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let models = list["models"].as_array().unwrap();
    assert_eq!(
        models
            .iter()
            .filter(|row| row["model"] == "my-route")
            .count(),
        1,
        "short cli dedups against the route row: {list}"
    );
    // A stale probed row sharing the route's name is dropped first,
    // so it never hides the live route.
    let prod = Prod::new();
    prod.seed_project(PROJECT);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(prod.data_dir()).unwrap();
    let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
        r#"{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{"id":"pi.pi"},"spec":{"transport":{"driver":"native-rpc"}}}"#,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    wefton_plugins::registry::n01_runtime_ready::mark_ready(
        &fs,
        &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: "pi.pi",
            plugin_version: "1.10.0",
            binary_path: "/opt/pi/pi",
            digest: "new-digest",
            manifest: &manifest,
            actor: "human:test",
            tested_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
    seed(
        &prod,
        vec![JsonValue::Object(
            [
                ("model".into(), text("my-route")),
                ("cli".into(), text("pi.pi")),
                ("cliId".into(), text("my-route")),
                ("efforts".into(), JsonValue::Array(vec![text("high")])),
                ("binary_hash".into(), text("old-digest")),
            ]
            .into(),
        )],
    );
    let out = prod.run_cli(&["models", "list", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let models = list["models"].as_array().unwrap();
    let survivors: Vec<_> = models
        .iter()
        .filter(|row| row["model"] == "my-route")
        .collect();
    assert_eq!(
        survivors.len(),
        1,
        "a stale row never hides the live route: {list}"
    );
    assert_eq!(
        survivors[0]["efforts"],
        serde_json::json!([]),
        "the survivor is the live route, not the stale catalog row: {list}"
    );
    // Text output and --runtime filtering see the route too.
    let out = prod.run_cli(&["models", "list"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    assert!(
        out.stdout_str().contains("my-route"),
        "text lists the route: {}",
        out.stdout_str()
    );
    let out = prod.run_cli(&["models", "list", "--json", "--runtime", "pi.pi"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    assert!(
        list["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["model"] == "my-route"),
        "--runtime pi.pi keeps the route: {list}"
    );
    let out = prod.run_cli(&["models", "list", "--json", "--runtime", "openai.codex"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let list: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    assert!(
        !list["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["model"] == "my-route"),
        "--runtime openai.codex hides the route: {list}"
    );
}
