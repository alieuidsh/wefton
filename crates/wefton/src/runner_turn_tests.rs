//! Turns hosted in-process record their sends in the hosting composition.
//!
//! A turn that reports COMPLETE registers the report through the task
//! lifecycle path, so the automatic review assignment commits its request
//! from inside the turn; a turn that fails sends its terminal notice to
//! the sender inbox from inside the turn. Both go through the
//! composition's own queue recorder, and the composition exit starts the
//! runner after the turn. These tests host real turns (scripted
//! transport, production services) inside `with_services` and prove the
//! start happened for the turn's project.

use std::sync::Arc;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{JsonValue, WeftonError};

const PROJECT: &str = "project_111111111111111111111111111111a1";
const SENDER: &str = "agent_111111111111111111111111111111b2";
const WORKER: &str = "agent_111111111111111111111111111111c3";
const REVIEWER: &str = "agent_111111111111111111111111111111c4";
const TASK: &str = "task_111111111111111111111111111111d5";
const REQUEST: &str = "msg_111111111111111111111111111111e6";
const ACTOR: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

/// A transport that answers every turn with one canned outcome, claiming
/// the codex runtime id so launch policy admits it.
struct Scripted {
    reply: Option<String>,
}

impl wefton_execution_ports::transport::TransportPort for Scripted {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }

    fn open_runtime(
        &self,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Ok("session-scripted".to_string())
    }

    fn send_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        use wefton_contracts::turn_contract::{CleanupStatus, TurnResult, TurnStatus};
        match &self.reply {
            Some(reply) => Ok(TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: true,
                status: TurnStatus::Completed,
                reply: Some(reply.clone()),
                reason: None,
                turn_id: request.turn_id.clone(),
                runtime_session_id: "session-scripted".to_string(),
                request_message_ids: vec![request.message_id.clone()],
                addressed_message_ids: vec![request.message_id.clone()],
                duration_ms: 1,
                exit_code: Some(0),
                os_error_code: None,
                cleanup: CleanupStatus::VerifiedStopped,
                usage: None,
            }),
            None => Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "scripted turn failure".to_string(),
                details: [(
                    "reason".to_string(),
                    JsonValue::String("scripted_turn_failed".to_string()),
                )]
                .into(),
            }),
        }
    }

    fn send_turn_with_acceptance(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        _on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        self.send_turn(request, on_event)
    }

    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scripted transport cannot steer".to_string(),
            details: Default::default(),
        })
    }

    fn interrupt(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scripted transport cannot interrupt".to_string(),
            details: Default::default(),
        })
    }

    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Ok(runtime_session_id.to_string())
    }

    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        wefton_contracts::turn_contract::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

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
        // Turns may assign reviews, which leave read-only copies behind:
        // force-remove so nothing survives in the per-run TMPDIR.
        wefton_testkit::force_remove_all(&self.path);
    }
}

fn test_root(tag: &str) -> TestRoot {
    let dir = tempfile::Builder::new()
        .prefix(&format!("wefton-runner-turn-{tag}-"))
        .tempdir()
        .unwrap();
    TestRoot { path: dir.keep() }
}

fn test_context(root: &std::path::Path) -> GlobalContext {
    GlobalContext {
        data_dir: root.to_path_buf(),
        data_source: "test".into(),
        actor: Some(ACTOR.to_string()),
        project: Some(PROJECT.to_string()),
        json_output: false,
        platform: "linux".into(),
    }
}

fn put(
    store: &wefton_storage::st_store::FileStore,
    collection: &str,
    id: &str,
    fields: Vec<(&str, JsonValue)>,
) {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            },
        )
        .unwrap();
}

fn seed_turn_project(root: &std::path::Path, review_plan_full: bool) {
    use wefton_foundation::core_error::JsonNumber;
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("work.txt"), "initial").unwrap();
    for step in [
        vec!["init", "-q"],
        vec!["config", "user.email", "fixture@example.com"],
        vec!["config", "user.name", "fixture"],
        vec!["add", "."],
        vec!["commit", "-qm", "initial"],
    ] {
        assert!(
            wefton_testkit::git::command()
                .args(&step)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let global =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    let sandbox = JsonValue::Object(
        [
            ("runtime".to_string(), text("bubblewrap")),
            (
                "executable".to_string(),
                text(root.join("engine").to_str().unwrap()),
            ),
            ("image".to_string(), text("name:tag")),
            ("network".to_string(), text("none")),
        ]
        .into(),
    );
    std::fs::write(root.join("engine"), b"").unwrap();
    put(
        &global,
        "projects",
        PROJECT,
        vec![
            ("name", text("fixture")),
            ("repo", text(repo.to_str().unwrap())),
            (
                "policy",
                JsonValue::Object(
                    [
                        ("sandbox".to_string(), sandbox),
                        (
                            "limits".to_string(),
                            JsonValue::Object(
                                [(
                                    "runner".to_string(),
                                    JsonValue::Object(
                                        [("auto_start".to_string(), JsonValue::Bool(true))].into(),
                                    ),
                                )]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                ),
            ),
            ("policyRevision", number(1)),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    // Effect authorization, exactly as first activation writes it.
    put(
        &global,
        "effect-authorization",
        "current",
        vec![
            ("authorizationRevision", number(1)),
            ("roleGrants", JsonValue::Object([].into())),
        ],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"]
        .map(|model| {
            JsonValue::Object(
                [
                    ("model".to_string(), text(model)),
                    ("cli".to_string(), text("openai.codex")),
                    ("cliId".to_string(), text(model)),
                    (
                        "efforts".to_string(),
                        JsonValue::Array([text("low"), text("high")].into()),
                    ),
                ]
                .into(),
            )
        })
        .to_vec();
    put(
        &global,
        "model-policy",
        "policy",
        vec![("catalog", JsonValue::Array(catalog))],
    );
    let registry = root.join("runtimes");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(
        registry.join("registry.json"),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY","plugin_version":"0.163.0"}]}"#,
    )
    .unwrap();
    let scoped =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    // A confirmed worker worktree: a clean clone of the project repo on
    // the worker's expected branch, so the COMPLETE report's tip
    // verifies.
    let worktree = root.join("worker-wt");
    for step in [
        vec![
            "clone",
            "-q",
            repo.to_str().unwrap(),
            worktree.to_str().unwrap(),
        ],
        vec!["config", "user.email", "fixture@example.com"],
        vec!["config", "user.name", "fixture"],
        vec!["checkout", "-qb", "wefton/project_11111111/worker"],
    ] {
        let mut command = wefton_testkit::git::command();
        if step[0] != "clone" {
            command.current_dir(&worktree);
        }
        assert!(
            command.args(&step).output().unwrap().status.success(),
            "worktree setup: {step:?}"
        );
    }
    for (id, role, vendor) in [
        (SENDER, "leader", "openai"),
        (WORKER, "worker", "openai"),
        (REVIEWER, "reviewer", "anthropic"),
    ] {
        put(
            &scoped,
            "agents",
            id,
            vec![
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("modelId", text("gpt-5.6-terra")),
                ("vendor", text(vendor)),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".to_string(), text("explicit")),
                            ("effort".to_string(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                ("effort", text("high")),
                ("worktree", text(worktree.to_str().unwrap())),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
            ],
        );
    }
    let mut task = vec![
        ("projectId", text(PROJECT)),
        ("assignee", text(WORKER)),
        ("creator", text(SENDER)),
        ("dispatchedBy", text(SENDER)),
        ("state", text("IN_PROGRESS")),
        ("description", text("do the stub thing")),
        ("summary", text("started")),
    ];
    if review_plan_full {
        task.push((
            "reviewPlan",
            JsonValue::Object([("review".to_string(), text("full"))].into()),
        ));
    }
    put(&scoped, "tasks", TASK, task);
    let body = JsonValue::Object([("text".to_string(), text("do the stub thing"))].into());
    put(
        &scoped,
        "messages",
        REQUEST,
        vec![
            ("schema_version", text("1")),
            ("message_id", text(REQUEST)),
            ("project_id", text(PROJECT)),
            ("from", text(SENDER)),
            ("to", text(WORKER)),
            ("type", text("TASK_ASSIGN")),
            ("body", body),
            ("task_id", text(TASK)),
            ("idempotency_key", text("stub-request-key")),
            ("priority", text("normal")),
            ("delivery_state", text("QUEUED")),
            ("seq", number(7)),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("response_required", JsonValue::Bool(true)),
        ],
    );
    // An idle-exited runner: the turn must restart it.
    put(
        &scoped,
        "runner-control",
        PROJECT,
        vec![
            ("wanted", text("run")),
            ("epoch", number(1)),
            ("holder_pid", JsonValue::Null),
            ("holder_started_ms", JsonValue::Null),
        ],
    );
    // The sender holds the leader seat, so the automatic review
    // assignment it triggers is authorized.
    put(
        &scoped,
        "leases",
        PROJECT,
        vec![
            ("holderId", text(SENDER)),
            ("leaderId", text(SENDER)),
            ("epoch", number(1)),
            ("expiresAt", text("2030-01-01T00:00:00.000Z")),
        ],
    );
}

/// Host one turn with the scripted reply (`None` fails the turn) and
/// return the turn outcome plus whether the composition exit spawned a
/// daemon child for this composition. The stand-in child stays alive
/// several seconds (and never claims): both spawn paths (a user unit
/// where a manager runs, a detached child where none does) must observe
/// the launch deterministically, and an instantly-exiting executable
/// races the unit's first process listing.
fn run_turn(
    root: &std::path::Path,
    reply: Option<String>,
) -> (
    Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError>,
    bool,
) {
    // The harness-transport override is a fn pointer, so the reply rides
    // in a process-scoped slot the test sets before composing.
    SCRIPTED_REPLY.with(|slot| *slot.borrow_mut() = reply);
    let started = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = started.clone();
    let context = test_context(root);
    let sleeper = root.join("stay-awake.sh");
    std::fs::write(&sleeper, "#!/bin/sh\nexec sleep 5\n").unwrap();
    std::fs::set_permissions(
        &sleeper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let outcome = crate::runner_ensure::with_test_runner_launch(
        sleeper,
        move |launched| observed.set(launched),
        || {
            crate::n01_session_command::with_services_inner(
                &context,
                Some(PROJECT),
                true,
                || {
                    Ok(crate::n01_service_factories_with_harness_transports(
                        scripted_transports_slot,
                    ))
                },
                |_set, handles| {
                    handles.run_host(&SessionHostRequest {
                        agent: WORKER.to_string(),
                        project: Some(PROJECT.to_string()),
                        write: false,
                        actor: Some(ACTOR.to_string()),
                        model: None,
                        effort: None,
                        poll_ms: None,
                        max_hops: None,
                        idle_exit_ms: None,
                        instructions: None,
                        no_instructions: true,
                        once: true,
                        fresh: false,
                        context: None,
                        ignore_quota: false,
                        operation_budget_ms: None,
                        run_id: None,
                        data_dir: None,
                    })
                },
            )
        },
    );
    (outcome, started.get())
}

thread_local! {
    static SCRIPTED_REPLY: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn scripted_transports_slot(
    _context: &GlobalContext,
) -> crate::app_entry::execution_inputs::HarnessTransports {
    let reply = SCRIPTED_REPLY.with(|slot| slot.borrow().clone());
    vec![Arc::new(Scripted { reply })]
}

fn repo_tip(root: &std::path::Path) -> String {
    let output = wefton_testkit::git::command()
        .args(["rev-parse", "HEAD"])
        .current_dir(root.join("repo"))
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn automatic_review_from_in_process_turn_restarts_runner() {
    let root = test_root("auto-review");
    seed_turn_project(&root, true);
    let tip = repo_tip(&root);
    let reply = format!("did the stub thing\nTASK_REPORT {TASK}: COMPLETE tip={tip}");
    let (outcome, started) = run_turn(&root, Some(reply));
    assert!(
        outcome.is_ok(),
        "the scripted turn completes: {:?}",
        outcome.err()
    );
    use wefton_state_ports::store::StorePort;
    let scoped =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    assert!(
        started,
        "the composition exit starts the runner after the turn's automatic review"
    );
    let task = scoped.get("tasks", TASK).unwrap().unwrap();
    assert!(
        task.fields.contains_key("reviewerAgentId"),
        "the turn's report triggered the automatic review: {:?}",
        task.fields
    );
}

#[test]
fn terminal_notice_from_in_process_turn_restarts_runner() {
    let root = test_root("terminal-notice");
    seed_turn_project(&root, false);
    let (outcome, started) = run_turn(&root, None);
    assert!(
        outcome.is_err(),
        "the scripted turn fails: {:?}",
        outcome.ok()
    );
    assert!(
        started,
        "the composition exit starts the runner after the turn's terminal notice"
    );
    use wefton_state_ports::store::StorePort;
    let scoped =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    // The notice's idempotency key is `error:{request}:{turn}`: every
    // failed turn tells its own failure.
    let notices: Vec<_> = scoped
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("idempotency_key"), Some(JsonValue::String(key)) if key.starts_with(&format!("error:{REQUEST}:")))
                && row.fields.get("to") == Some(&text(SENDER))
        })
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "the failed turn sends one terminal notice: {:?}",
        scoped
            .list("messages", &|_| true)
            .unwrap()
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    );
}
