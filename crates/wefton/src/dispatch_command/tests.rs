use super::{canon_runtime, hold_blocks};
use wefton_dispatcher_rules::route::CatalogModel;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[test]
fn boundary_canonicalizes_alias_and_short_cli_names() {
    let ready = vec!["google.agy".to_string(), "openai.codex".to_string()];
    // Alias spelling resolves through the contracts alias table.
    let alias = wefton_contracts::runtime_list::aliases::AGY_ALIASES[1];
    assert_eq!(canon_runtime(alias, &ready), "google.agy");
    // Short CLI names resolve against the ready inventory.
    assert_eq!(canon_runtime("codex", &ready), "openai.codex");
    // Canonical ids pass through.
    assert_eq!(canon_runtime("google.agy", &ready), "google.agy");
}

#[test]
fn boundary_ready_runtime_wins_over_alias() {
    // A ready runtime a person admitted keeps its name even when an
    // alias spells the same last segment.
    let ready = vec!["community.claude".to_string()];
    assert_eq!(canon_runtime("claude", &ready), "community.claude");
    // Without an admitted runtime, the alias table decides.
    let empty: Vec<String> = Vec::new();
    assert_eq!(canon_runtime("claude", &empty), "anthropic.claude");
    // Dotted spellings still canonicalize through the alias table.
    assert_eq!(canon_runtime("community.agy", &empty), "google.agy");
}

const TEST_PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

/// Owned per-test scratch root under the process TMPDIR.
///
/// The directory is removed when the guard drops, so cleanup runs on
/// success and on panic alike. On permission failure restore owner write access.
/// reviewer assignment stages read-only copies (`review-copies/...`
/// with `r--------` files under `r-x------` dirs) that a plain
/// `remove_dir_all` cannot unlink, which used to leave the whole root
/// behind in the per-run TMPDIR.
struct TestRoot {
    path: std::path::PathBuf,
}

impl std::ops::Deref for TestRoot {
    type Target = std::path::Path;

    fn deref(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.path).is_err() {
            restore_write_access(&self.path);
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Best-effort bottom-up `u+w`: lets `remove_dir_all` unlink
/// read-only staged copies. Symlinks are left alone.
fn restore_write_access(root: &std::path::Path) {
    fn visit(path: &std::path::Path) {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(_) => return,
        };
        if !meta.is_dir() {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                visit(&entry.path());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() | 0o700;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    visit(root);
}

fn test_root(tag: &str) -> TestRoot {
    let dir = tempfile::Builder::new()
        .prefix(&format!("wefton-dispatch-{tag}-"))
        .tempdir()
        .unwrap();
    init_test_root(dir, |_| {})
}

fn init_test_root(dir: tempfile::TempDir, before_write: impl FnOnce(&std::path::Path)) -> TestRoot {
    let root = TestRoot { path: dir.keep() };
    before_write(&root);
    std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    root
}

fn test_context(root: &std::path::Path) -> GlobalContext {
    GlobalContext {
        data_dir: root.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

/// Seed a routed live catalog: two ready runtimes, three models.
fn seed_catalog(context: &GlobalContext) {
    seed_catalog_repo(context, None);
}

fn seed_catalog_repo(context: &GlobalContext, repo: Option<&std::path::Path>) {
    use wefton_state_ports::store::InsertRecord;
    let root = &context.data_dir;
    std::fs::create_dir_all(root.join("runtimes")).unwrap();
    std::fs::write(
        root.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"github.copilot","state":"READY"},{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let entry = |cli: &str, model: &str, efforts: &[&str], tier: &str| {
        JsonValue::Object(std::collections::BTreeMap::from([
            ("cli".into(), text(cli)),
            ("model".into(), text(model)),
            (
                "efforts".into(),
                JsonValue::Array(efforts.iter().map(|e| text(e)).collect()),
            ),
            (
                "tier_override".into(),
                JsonValue::Object(std::collections::BTreeMap::from([
                    ("tier".into(), text(tier)),
                    ("actor".into(), text("human:test")),
                    ("changed_at".into(), text("2026-12-26T00:00:00.000Z")),
                    ("reason".into(), text("seed")),
                    (
                        "policy_revision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    ("event_id".into(), text("seed-1")),
                ])),
            ),
        ]))
    };
    crate::n01_commands::imp::with_services(context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.store();
        let mut project_fields = std::collections::BTreeMap::from([
            ("name".into(), text("dispatch-test")),
            ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
        ]);
        if let Some(repo) = repo {
            project_fields.insert(
                "repo".into(),
                JsonValue::String(repo.to_string_lossy().into_owned()),
            );
        }
        store.insert(
            "projects",
            &InsertRecord {
                id: TEST_PROJECT.into(),
                fields: project_fields,
            },
        )?;
        store.insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: std::collections::BTreeMap::from([(
                    "catalog".into(),
                    JsonValue::Array(vec![
                        // One function: the rig asks what the launch
                        // serves (the agy one-shot serves only its pin).
                        // Classes come from the catalogue's labels.
                        entry(
                            "github.copilot",
                            "gemini-4-hydrogen",
                            &["low", "high"],
                            "light",
                        ),
                        entry(
                            "github.copilot",
                            "claude-opus-5-5",
                            &["high", "xhigh"],
                            "top",
                        ),
                        entry(
                            "openai.codex",
                            "gpt 6.2 sol",
                            &["low", "high", "xhigh"],
                            "working",
                        ),
                    ]),
                )]),
            },
        )?;
        Ok(())
    })
    .unwrap();
}

std::thread_local! {
    // These in-process catalog fixtures specify admission and models.
    // Their machine sign-in is unknown. Installed CLI tests probe it.
    pub(super) static FIXTURE_CATALOG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn run_dispatch(context: &GlobalContext, args: &[&str]) -> Result<String, WeftonError> {
    let argv: Vec<String> = std::iter::once("dispatch".to_string())
        .chain(args.iter().map(|arg| arg.to_string()))
        .collect();
    let mut out: Vec<u8> = Vec::new();
    let prev = FIXTURE_CATALOG.replace(true);
    let result = super::dispatch(&argv, context, &mut out);
    FIXTURE_CATALOG.set(prev);
    result?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn plan_json_output(context: &GlobalContext, extra: &[&str]) -> serde_json::Value {
    let mut args = vec![
        "plan",
        "--project",
        TEST_PROJECT,
        "--actor",
        "human:test",
        "--goal",
        "goal: fix the add helper so it handles overflow\nacceptance: test\nconstraints: local\n",
        "--json",
    ];
    args.extend_from_slice(extra);
    let out = run_dispatch(context, &args).expect("plan succeeds");
    serde_json::from_str(&out).expect("plan prints JSON")
}

fn setup_repo(root: &std::path::Path) -> std::path::PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub fn add(a: u32, b: u32) -> u32 { a + b }\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let output = wefton_testkit::git::command()
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-qm",
        "init",
    ]);
    repo
}

fn elect_leader(context: &GlobalContext) {
    crate::n01_commands::imp::with_services(context, None, |set, handles| {
        let agents = crate::n01_commands::imp::agents_of(handles)?;
        let spawned = agents.spawn_agent(&wefton_feature_ports::agents::SpawnRequest {
            project_id: TEST_PROJECT.into(),
            role: "leader".into(),
            actor: "human:test".into(),
            runtime: Some("github.copilot".into()),
            parent: None,
            model: Some("gemini-4-hydrogen".into()),
            effort: Some("low".into()),
            worktree: None,
            worktree_of: None,
            refs: Vec::new(),
            options: Vec::new(),
            no_create_worktree: true,
            purpose: None,
            name: Some("dispatch-test-leader".into()),
            task_class: None,
        })?;
        let leader_id = ["agent_id", "agentId", "id", "agent"]
            .iter()
            .find_map(|key| super::json_text(&spawned, key))
            .expect("leader spawn returns an id");
        let (leadership, _clock) = crate::n01_commands::imp::leadership_of(set)?;
        wefton_agents::leadership::acquire_leadership(
            &leadership,
            TEST_PROJECT,
            &leader_id,
            "human:test",
            std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
            std::time::SystemTime::now(),
        )?;
        Ok(())
    })
    .unwrap();
}

fn set_task_field(context: &GlobalContext, task_id: &str, key: &str, value: &str) {
    crate::n01_commands::imp::with_services(context, None, |set, _handles| {
        let (state, _execution) = crate::n01_commands::imp::inputs_of(set)?;
        let store = state.state.project_store(TEST_PROJECT)?;
        let existing = store
            .get("tasks", task_id)?
            .expect("dispatched task exists");
        let mut fields = existing.fields.clone();
        fields.insert(key.into(), JsonValue::String(value.into()));
        store.update("tasks", task_id, Some(existing.version), &mut |_| {
            Ok(Some(wefton_state_ports::store::StoredRecord {
                id: task_id.into(),
                version: existing.version,
                fields: fields.clone(),
            }))
        })?;
        Ok(())
    })
    .unwrap();
}

fn launch_worker(context: &GlobalContext, plan_id: &str) -> (String, String) {
    let out = run_dispatch(
        context,
        &[
            "launch",
            "--project",
            TEST_PROJECT,
            "--actor",
            "human:test",
            "--plan",
            plan_id,
            "--role",
            "worker",
            "--json",
        ],
    )
    .expect("worker launch dispatches");
    let launched: serde_json::Value = serde_json::from_str(&out).unwrap();
    (
        launched["task_id"].as_str().unwrap().to_string(),
        launched["worker_agent_id"].as_str().unwrap().to_string(),
    )
}

use crate::n01_commands::imp::{inputs_of, with_services};
use serde_json::{Value, json};
use wefton_state_ports::store::StoredRecord;

fn project(tag: &str) -> (TestRoot, GlobalContext) {
    let root = test_root(tag);
    let context = test_context(&root);
    seed_catalog_repo(&context, Some(&setup_repo(&root)));
    elect_leader(&context);
    (root, context)
}

/// Launch legs run native in rigs: only codex is ready, so generic
/// runtimes (which need a confirmed admission) never launch here.
fn codex_only_registry(context: &GlobalContext) {
    std::fs::write(
        context.data_dir.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
}

/// Answer the vendor question the way `wefton settings set
/// review.diversity <value>` stores it: under the project's limits.
fn set_diversity(ctx: &GlobalContext, value: &str) {
    with_services(ctx, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let store = state.state.store();
        let project = store
            .get("projects", TEST_PROJECT)?
            .expect("project exists");
        let mut fields = project.fields.clone();
        fields.insert(
            "policy".into(),
            JsonValue::Object(std::collections::BTreeMap::from([(
                "limits".into(),
                JsonValue::Object(std::collections::BTreeMap::from([(
                    "review".into(),
                    JsonValue::Object(std::collections::BTreeMap::from([(
                        "diversity".into(),
                        JsonValue::String(value.into()),
                    )])),
                )])),
            )])),
        );
        let version = project.version;
        store.update("projects", TEST_PROJECT, Some(version), &mut |_| {
            Ok(Some(StoredRecord {
                id: TEST_PROJECT.into(),
                version,
                fields: fields.clone(),
            }))
        })?;
        Ok(())
    })
    .unwrap();
}

/// Seed one ready vendor with plain working-class models of one
/// maker: the vendor question always decides the reviewer.
fn seed_lone_vendor(ctx: &GlobalContext, runtime: &str, models: &[(&str, &[&str])]) {
    std::fs::write(
        ctx.data_dir.join("runtimes/registry.json"),
        format!(r#"{{"version":1,"runtimes":[{{"id":"{runtime}","state":"READY"}}]}}"#),
    )
    .unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let rows: Vec<JsonValue> = models
        .iter()
        .map(|(model, efforts)| {
            JsonValue::Object(std::collections::BTreeMap::from([
                ("cli".into(), text(runtime)),
                ("model".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array(efforts.iter().map(|e| text(e)).collect()),
                ),
            ]))
        })
        .collect();
    with_services(ctx, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        let store = state.state.store();
        let policy = store.get("model-policy", "policy")?.expect("policy exists");
        let mut fields = policy.fields.clone();
        fields.insert("catalog".into(), JsonValue::Array(rows));
        let version = policy.version;
        store.update("model-policy", "policy", Some(version), &mut |_| {
            Ok(Some(StoredRecord {
                id: "policy".into(),
                version,
                fields: fields.clone(),
            }))
        })?;
        Ok(())
    })
    .unwrap();
}

/// Answer the vendor question through the real command, as the leader
/// would: `wefton settings set review.diversity <value>`.
fn answer_diversity(ctx: &GlobalContext, value: &str) -> String {
    let argv = [
        "settings",
        "set",
        "review.diversity",
        value,
        "--project",
        TEST_PROJECT,
        "--actor",
        "human:test",
    ]
    .map(str::to_owned);
    let entry = crate::commands::table()
        .into_iter()
        .find(|entry| entry.group == "settings")
        .expect("settings group exists");
    let run = entry.linux.expect("settings runs here");
    let mut out: Vec<u8> = Vec::new();
    run(&argv, ctx, &mut out).expect("settings set succeeds");
    String::from_utf8_lossy(&out).into_owned()
}

fn rows(ctx: &GlobalContext, collection: &str) -> Vec<StoredRecord> {
    with_services(ctx, Some(TEST_PROJECT), |set, _| {
        inputs_of(set)?
            .0
            .state
            .project_store(TEST_PROJECT)?
            .list(collection, &|_| true)
    })
    .unwrap()
}

fn call(ctx: &GlobalContext, args: &[&str]) -> Value {
    serde_json::from_str(&run_dispatch(ctx, args).unwrap()).unwrap()
}

fn show_plan(ctx: &GlobalContext, id: &str) -> Value {
    call(ctx, &["show", "--plan", id, "--json"])
}

fn launch_named(
    ctx: &GlobalContext,
    id: &str,
    role: &str,
    name: &str,
) -> Result<Value, WeftonError> {
    run_dispatch(
        ctx,
        &[
            "launch",
            "--actor",
            "human:test",
            "--project",
            TEST_PROJECT,
            "--plan",
            id,
            "--role",
            role,
            "--name",
            name,
            "--json",
        ],
    )
    .map(|s| serde_json::from_str(&s).unwrap())
}

fn plan_id(ctx: &GlobalContext, args: &[&str]) -> String {
    plan_json_output(ctx, args)["plan_id"]
        .as_str()
        .unwrap()
        .into()
}
#[path = "tests/capacity.rs"]
mod capacity;
#[path = "tests/journal.rs"]
mod journal;
#[path = "tests/original_launch.rs"]
mod original_launch;
#[path = "tests/original_plans.rs"]
mod original_plans;
#[path = "tests/outcomes.rs"]
mod outcomes;
#[path = "tests/pace_routing.rs"]
mod pace_routing;
#[path = "tests/phase.rs"]
mod phase;
#[path = "tests/planning.rs"]
mod planning;
#[path = "tests/reviews.rs"]
mod reviews;

fn assert_launch_refused(ctx: &GlobalContext, id: &str, reason: &str, cause: Option<&str>) {
    let snapshot = || {
        (
            rows(ctx, "agents").len(),
            rows(ctx, "tasks").len(),
            rows(ctx, "runs").len(),
            std::fs::read(super::plans_path(ctx)).unwrap(),
            std::fs::read(ctx.data_dir.join("audit.log")).unwrap_or_default(),
        )
    };
    let before = snapshot();
    assert_eq!(before.2, 0);
    let mut args = vec![
        "launch",
        "--actor",
        "human:test",
        "--project",
        TEST_PROJECT,
        "--plan",
        id,
    ];
    for _ in 0..2 {
        let result = run_dispatch(ctx, &args);
        let after = snapshot();
        assert_eq!(after.2, 0, "{reason}: {result:?}");
        assert!(before == after, "{reason} changed persistent state");
        let error = result.unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.into())),
            "{error:?}"
        );
        assert!(error.message.contains(" / "), "{error:?}");
        if let Some(cause) = cause {
            assert_eq!(
                error.details.get("cause"),
                Some(&JsonValue::String(cause.into())),
                "{error:?}"
            );
        }
        args.push("--json");
    }
}

#[test]
fn leaderless_dispatch_names_the_exact_command() {
    let reseat = super::workers::elect_leader_message("project_demo", "human:op", Some("a9"));
    assert!(
        reseat.contains("wefton leader acquire --agent a9 --project project_demo --actor human:op"),
        "{reseat}"
    );
    assert!(!reseat.is_ascii(), "{reseat}");
    let bootstrap = super::workers::elect_leader_message("project_demo", "human:op", None);
    assert!(
        bootstrap
            .contains("wefton agent spawn --role leader --project project_demo --actor human:op"),
        "{bootstrap}"
    );
    assert!(!bootstrap.is_ascii(), "{bootstrap}");
}

fn assignment_body(
    ctx: &GlobalContext,
    task: &str,
) -> std::collections::BTreeMap<String, JsonValue> {
    rows(ctx, "messages")
        .into_iter()
        .find_map(|row| {
            if row.fields.get("task_id") != Some(&JsonValue::String(task.into())) {
                return None;
            }
            if let Some(JsonValue::Object(body)) = row.fields.get("body")
                && body.contains_key("routing")
            {
                Some(body.clone())
            } else {
                None
            }
        })
        .expect("assignment message with routing")
}
