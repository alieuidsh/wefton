use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use wefton_feature_ports::intake::{EffectAuthorization, EffectScope};
use wefton_foundation::core_error::{JsonNumber, JsonValue as V, WeftonError};
use wefton_service::orch_service::{
    ServiceOptions, WeftonService, activate_effect_authorization, default_lock_heartbeat_ms,
    default_lock_stale_ms, default_lock_timeout_ms, new_service,
};
use wefton_state_ports::store::{InsertRecord, LockOptions, StatePorts, StorePort};

const PROJECT: &str = "proj_11111111111111111111111111111111";

fn text(value: &str) -> V {
    V::String(value.into())
}
fn reason(error: &WeftonError) -> Option<&V> {
    error.details.get("reason")
}

fn open_state(root: &Path) -> Arc<dyn StatePorts> {
    use wefton_state_ports::filesystem::LocalFolderGuard;
    wefton_host_state::core_synced_folders::SyncedFolderGuard
        .assert_local_folder(root)
        .unwrap();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    std::fs::create_dir_all(root.join("projects").join(PROJECT).join("locks")).unwrap();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ))
}

fn open_service(root: &Path, state: &Arc<dyn StatePorts>) -> WeftonService {
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    new_service(
        state.clone(),
        Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard),
        ServiceOptions {
            data_dir: root.to_path_buf(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        process,
        Arc::new(wefton_process::clock::NativeClock),
    )
    .unwrap()
}

fn insert(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    id: &str,
    f: &[(&str, V)],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: f.iter().map(|(k, v)| ((*k).into(), v.clone())).collect(),
            },
        )
        .unwrap();
}

fn seed_project(state: &Arc<dyn StatePorts>) {
    // No background runner: CLI children that queue work must not start a
    // detached runner that outlives the test's temp dir.
    let no_runner = V::Object(
        [(
            "limits".to_string(),
            V::Object(
                [(
                    "runner".to_string(),
                    V::Object(
                        [("auto_start".to_string(), V::Bool(false))]
                            .into_iter()
                            .collect(),
                    ),
                )]
                .into_iter()
                .collect(),
            ),
        )]
        .into_iter()
        .collect(),
    );
    insert(
        state.store(),
        "projects",
        PROJECT,
        &[("name", text("ea")), ("policy", no_runner)],
    );
    let project = state.project_store(PROJECT).unwrap();
    for (id, role, runtime) in [
        ("leader", "leader", "runtime.r"),
        ("worker", "worker", "runtime.r"),
    ] {
        insert(
            project,
            "agents",
            id,
            &[
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("status", text("ACTIVE")),
                ("runtimePluginId", text(runtime)),
            ],
        );
    }
    insert(
        project,
        "leases",
        PROJECT,
        &[
            ("leaderId", text("leader")),
            ("epoch", V::Number(JsonNumber::Unsigned(1))),
            ("expiresAt", text("2099-01-01T00:00:00.000Z")),
        ],
    );
}

fn revision_of(state: &Arc<dyn StatePorts>) -> Option<u64> {
    let record = state
        .store()
        .get("effect-authorization", "current")
        .unwrap()?;
    match record.fields.get("authorizationRevision") {
        Some(V::Number(JsonNumber::Unsigned(n))) => Some(*n),
        _ => None,
    }
}

fn bump_revision(state: &Arc<dyn StatePorts>, to: u64) {
    state
        .store()
        .update("effect-authorization", "current", None, &mut |row| {
            let mut next = row.clone();
            next.fields.insert(
                "authorizationRevision".into(),
                V::Number(JsonNumber::Unsigned(to)),
            );
            Ok(Some(next))
        })
        .unwrap();
}

fn copy_scope(root: &Path) -> EffectScope {
    EffectScope {
        project_id: Some(PROJECT.into()),
        task_id: None,
        workspace_root: Some(root.join("copy-parent")),
        workspace_identity: Some("ei1:parent".into()),
        resource: Some("worker space".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    }
}

fn run_scope() -> EffectScope {
    EffectScope {
        project_id: Some(PROJECT.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("worker".into()),
        runtime_id: Some("runtime.r".into()),
        plugin_id: None,
        run_id: None,
    }
}

#[test]
fn ea_route_global_effect_authorization_real_sqlite() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    insert(
        state.store(),
        "effect-authorization",
        "current",
        &[
            ("authorizationRevision", V::Number(JsonNumber::Unsigned(1))),
            ("roleGrants", V::Object(Default::default())),
        ],
    );
    assert_eq!(revision_of(&state), Some(1));
    let project = state.project_store(PROJECT).unwrap();
    assert!(
        project
            .get("effect-authorization", "current")
            .map(|record| record.is_none())
            .unwrap_or(true)
    );
    assert!(project.get("agents", "leader").unwrap().is_some());
}

#[test]
fn ea_activation_refuses_unknown_actors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    let service = open_service(&root, &state);
    for actor in ["agent:leader", "bogus", "", "human:", "system:x"] {
        let error = activate_effect_authorization(&service, actor, Some("bubblewrap")).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Forbidden
        );
        assert_eq!(revision_of(&state), None, "refused actor {actor:?} wrote");
    }
    let error =
        activate_effect_authorization(&service, "model:atlas", Some("bubblewrap")).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    assert!(
        error.message.contains("needs the project leader"),
        "{}",
        error.message
    );
    assert!(
        error
            .message
            .contains("wefton leader acquire --agent <id> --actor human:<name>"),
        "{}",
        error.message
    );
    assert!(!error.message.is_ascii(), "{}", error.message);
    assert_eq!(revision_of(&state), None, "refused actor wrote");
    assert_eq!(
        activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap(),
        1
    );
    assert_eq!(revision_of(&state), Some(1));
    let record = state
        .store()
        .get("effect-authorization", "current")
        .unwrap()
        .unwrap();
    assert!(
        matches!(record.fields.get("roleGrants"), Some(V::Object(grants)) if grants.is_empty())
    );
    assert_eq!(
        activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap(),
        1
    );
    assert_eq!(
        state
            .store()
            .get("effect-authorization", "current")
            .unwrap()
            .unwrap()
            .version,
        record.version
    );
    assert!(activate_effect_authorization(&service, "agent:leader", Some("bubblewrap")).is_err());
    bump_revision(&state, 5);
    assert_eq!(
        activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap(),
        5
    );
    assert_eq!(revision_of(&state), Some(5));
}

#[test]
fn ea_worker_git_effect_authorized_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    let scope = copy_scope(&root);
    let error = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("authorization_unavailable")));
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    for (principal, operation) in [
        ("human:tester", "worker_git.prepare"),
        ("agent:leader", "worker_git.release"),
    ] {
        let evidence = service
            .authorize_effect(principal, operation, &scope)
            .unwrap();
        assert_eq!(evidence.authorization_revision, 1);
        let mut calls = 0;
        service
            .with_effect(&evidence, principal, operation, &scope, &mut || {
                calls += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(calls, 1);
        let error = service
            .with_effect(&evidence, principal, operation, &scope, &mut || {
                calls += 1;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(reason(&error), Some(&text("evidence_unknown")));
        assert_eq!(calls, 1);
    }
    let mut project_scope = copy_scope(&root);
    project_scope.workspace_identity = None;
    project_scope.resource = Some("worker_git_copy".into());
    let operation = "projects.worker_git_copy";
    let evidence = service
        .authorize_effect("human:tester", operation, &project_scope)
        .unwrap();
    let mut calls = 0;
    service
        .with_effect(
            &evidence,
            "human:tester",
            operation,
            &project_scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap();
    assert!(
        service
            .with_effect(
                &evidence,
                "human:tester",
                operation,
                &project_scope,
                &mut || {
                    calls += 1;
                    Ok(())
                }
            )
            .is_err()
    );
    assert_eq!(calls, 1);
    assert!(
        service
            .authorize_effect("model:atlas", operation, &project_scope)
            .is_err(),
        "a bare model claim opens no project"
    );
    let error = service
        .authorize_effect("agent:leader", operation, &project_scope)
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("grant_denied")));
    let error = service
        .authorize_effect("agent:worker", "worker_git.prepare", &scope)
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("grant_denied")));
}

#[test]
fn ea_revision_change_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    let scope = copy_scope(&root);
    let evidence = service
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .unwrap();
    bump_revision(&state, 2);
    let mut calls = 0;
    let error = service
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(
        reason(&error),
        Some(&text("authorization_revision_changed"))
    );
    assert_eq!(calls, 0);
}

fn session_service(root: &Path, state: &Arc<dyn StatePorts>) -> WeftonService {
    open_service(root, state).with_session_run_verifier(
        wefton_sessions::session_command::session_run_verifier(
            state.clone(),
            Arc::new(wefton_process::clock::NativeClock),
        ),
    )
}

#[test]
fn ea_session_run_reads_global_real_sqlite() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = session_service(&root, &state);
    let scope = run_scope();
    let error = service
        .authorize_effect("agent:leader", "session.run", &scope)
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("authorization_unavailable")));
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    let evidence = service
        .authorize_effect("agent:leader", "session.run", &scope)
        .unwrap();
    assert_eq!(evidence.authorization_revision, 1);
    let mut calls = 0;
    service
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(calls, 1);

    state
        .project_store(PROJECT)
        .unwrap()
        .delete("leases", PROJECT, None)
        .unwrap();
    // A missing lease is the verifier's own refusal reason (still Forbidden),
    // not a blanket "not implemented yet".
    let error = service
        .authorize_effect("agent:leader", "session.run", &scope)
        .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    assert_eq!(reason(&error), Some(&text("lease_unavailable")));
    assert!(
        error.message.contains("session.run"),
        "message names the operation: {}",
        error.message
    );
}

#[test]
fn ea_unknown_operation_and_session_start_still_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = session_service(&root, &state);
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    let error = service
        .authorize_effect("agent:leader", "session.start", &run_scope())
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("unknown_operation")));
    let error = service
        .authorize_effect("human:tester", "no.such.operation", &copy_scope(&root))
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("unknown_operation")));
}

#[test]
fn ea_f1_session_run_scopes_real_sqlite() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    let verifier = wefton_sessions::session_command::session_run_verifier(
        state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let scope = run_scope();
    let human = verifier.issue("human:tester", &scope).unwrap();
    assert_eq!(human.authorization_revision, 1);
    let leader = verifier.issue("agent:leader", &scope).unwrap();
    assert_eq!(leader.authorization_revision, 1);
    state
        .project_store(PROJECT)
        .unwrap()
        .update("leases", PROJECT, None, &mut |row| {
            let mut next = row.clone();
            next.fields
                .insert("expiresAt".into(), text("1970-01-01T00:00:00.000Z"));
            Ok(Some(next))
        })
        .unwrap();
    let error = verifier.issue("agent:leader", &scope).unwrap_err();
    assert_eq!(reason(&error), Some(&text("lease_expired")));
    let mut no_project = scope.clone();
    no_project.project_id = None;
    let error = verifier.issue("agent:leader", &no_project).unwrap_err();
    assert_eq!(reason(&error), Some(&text("scope_mismatch")));
    struct Misscoped(Arc<dyn StatePorts>);
    impl StatePorts for Misscoped {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            self.0.store()
        }
        fn project_store(
            &self,
            _: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(self.0.store())
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.0.audit()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            self.0.filesystem()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.0.credentials()
        }
    }
    let misscoped = wefton_sessions::session_command::session_run_verifier(
        Arc::new(Misscoped(state)),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let error = misscoped.issue("human:tester", &scope).unwrap_err();
    assert_eq!(reason(&error), Some(&text("authority_store_scope")));
}

fn activation_events(state: &Arc<dyn StatePorts>) -> Vec<(String, V)> {
    state
        .audit()
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|record| record.action == "effect_authorization.activate")
        .map(|record| (record.actor, record.data))
        .collect()
}

fn data_field<'a>(data: &'a V, key: &str) -> Option<&'a V> {
    match data {
        V::Object(map) => map.get(key),
        _ => None,
    }
}

#[test]
fn gops_sandbox_live_holder_activation_audits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    // The lease is the seat: the live holder activates with its own
    // identity; anybody else is refused and writes nothing.
    assert_eq!(
        activate_effect_authorization(&service, "agent:leader", Some("bubblewrap")).unwrap(),
        1
    );
    assert_eq!(revision_of(&state), Some(1));
    let events = activation_events(&state);
    let leader = events
        .iter()
        .find(|(actor, _)| actor == "agent:leader")
        .expect("holder activation audited");
    assert_eq!(data_field(&leader.1, "gate"), Some(&text("B13")));
    assert_eq!(data_field(&leader.1, "outcome"), Some(&text("activated")));
    for actor in ["agent:worker", "agent:ghost"] {
        let error = activate_effect_authorization(&service, actor, Some("bubblewrap")).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "{actor}"
        );
    }
    assert_eq!(revision_of(&state), Some(1), "refused actors wrote nothing");
}

#[test]
fn gops_sandbox_human_activation_audits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    let service = open_service(&root, &state);
    assert_eq!(
        activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap(),
        1
    );
    assert_eq!(revision_of(&state), Some(1));
    let events = activation_events(&state);
    let human = events
        .iter()
        .find(|(actor, _)| actor == "human:tester")
        .expect("human activation audited");
    assert_eq!(data_field(&human.1, "gate"), Some(&text("B13")));
    assert_eq!(data_field(&human.1, "backend"), Some(&text("bubblewrap")));
    assert_eq!(data_field(&human.1, "outcome"), Some(&text("activated")));
}

#[test]
fn gops_sandbox_holder_activates_every_backend() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    // The live holder activates with any backend; the first call creates,
    // the rest report the unchanged revision.
    for (backend, want) in [
        (None, 1),
        (Some("docker"), 1),
        (Some("none"), 1),
        (Some(""), 1),
    ] {
        assert_eq!(
            activate_effect_authorization(&service, "agent:leader", backend).unwrap(),
            want,
            "{backend:?}"
        );
    }
    assert_eq!(revision_of(&state), Some(1));
}

#[test]
fn gops_sandbox_worker_agent_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = open_service(&root, &state);
    for actor in ["agent:worker", "agent:ghost", "agent:", "leader"] {
        let error = activate_effect_authorization(&service, actor, Some("bubblewrap")).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "{actor}"
        );
        assert_eq!(revision_of(&state), None, "{actor}");
    }
    assert!(activation_events(&state).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn gops_sandbox_agent_refused_before_any_write() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let state = open_state(&data);
    seed_project(&state);
    drop(state);
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["bwrap", "podman"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }

    let output = crate::harness::ext::wefton_command()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .current_dir(&root)
        .args(["sandbox", "init", "--data-dir"])
        .arg(&data)
        .args(["--actor", "agent:leader"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("wefton setup"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!data.join("sandbox.json").exists());
    assert!(!data.join("sandbox").exists());
}

#[test]
fn ea_busy_authority_lock_reports_retryable_lock_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = session_service(&root, &state);
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    // Hold the authority lock on a rival thread so the real verifier's
    // acquisition times out instead of masking as unavailable. The lock
    // registry is per thread, so holding it here would report reentrant use;
    // a second thread contends like another process would. The holder
    // heartbeats so the lock never looks stale, and exits on a bounded wait
    // even if the test fails first.
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let holder_root = root.to_path_buf();
    let holder = std::thread::spawn(move || {
        let rival =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: holder_root,
                lock_timeout: Duration::from_secs(60),
                max_cache_bytes: 8 * 1024 * 1024,
            });
        let held = rival
            .acquire_file_lock(
                std::path::Path::new("locks/effect-authorization.lock"),
                &LockOptions {
                    timeout: Duration::from_secs(60),
                    stale_after: Duration::from_secs(60),
                },
            )
            .expect("rival holds the authority lock");
        let _ = ready_tx.send(());
        while matches!(
            stop_rx.recv_timeout(Duration::from_secs(1)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            if held.touch().is_err() {
                break;
            }
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("holder acquires the lock");
    let worker = Arc::new(std::sync::OnceLock::new());
    worker.set(std::thread::current().id()).unwrap();
    let (events, _observed) = std::sync::mpsc::channel();
    let observed: Arc<dyn StatePorts> = Arc::new(crate::r5_begin_ask_real::spawn_lock::Observed {
        inner: state.clone(),
        worker,
        events,
        first: std::sync::atomic::AtomicBool::new(true),
        path: "locks/effect-authorization.lock".into(),
        timer: None,
    });
    let service = session_service(&root, &observed);
    let error = service
        .authorize_effect("agent:leader", "session.run", &run_scope())
        .unwrap_err();
    let _ = stop_tx.send(());
    holder.join().expect("holder thread exits");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::IoError
    );
    assert_eq!(reason(&error), Some(&text("lock_timeout")));
    assert_eq!(
        error.details.get("lock"),
        Some(&text("effect-authorization"))
    );
    assert_eq!(error.details.get("retryable"), Some(&V::Bool(true)));
    assert_eq!(error.details.get("operation"), Some(&text("session.run")));
    assert!(
        error.message.contains("session.run"),
        "message names the operation: {}",
        error.message
    );
}

#[test]
fn ea_effect_suspension_invalidates_an_issued_run_and_only_a_person_can_resume() {
    use wefton_service::orch_service::{resume_effect_authorization, suspend_effect_authorization};
    use wefton_state_ports::effects::{self, AdmissionWindow};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = open_state(&root);
    seed_project(&state);
    let service = session_service(&root, &state);
    let scope = run_scope();
    activate_effect_authorization(&service, "human:tester", Some("bubblewrap")).unwrap();
    let issue = || service.authorize_effect("agent:leader", "session.run", &scope);
    let evidence = issue().unwrap();
    let first = suspend_effect_authorization(&service, "human:tester")
        .unwrap()
        .unwrap();
    let repeat = suspend_effect_authorization(&service, "human:second")
        .unwrap()
        .unwrap();
    assert_eq!(first.notice.since, repeat.notice.since);
    assert_eq!(repeat.notice.actor, "human:tester");
    assert_eq!(revision_of(&state), Some(2));
    let error = issue().unwrap_err();
    assert!(effects::is_suspended(&error), "{error:?}");
    assert_eq!(error.message, first.notice.message());
    let replay = || {
        service.with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &scope,
            &mut || panic!("old evidence authorized a turn"),
        )
    };
    assert!(effects::is_suspended(&replay().unwrap_err()));
    let start = || effects::with_turn_start(state.store(), || Ok(()));
    assert!(effects::is_suspended(&start().unwrap_err()));
    assert!(activate_effect_authorization(&service, "agent:leader", Some("bubblewrap")).is_err());
    assert!(resume_effect_authorization(&service, "agent:leader").is_err());
    assert_eq!(
        AdmissionWindow::read(state.store()).unwrap().deadline(1),
        u64::MAX
    );
    resume_effect_authorization(&service, "human:tester").unwrap();
    resume_effect_authorization(&service, "human:tester").unwrap();
    assert!(replay().is_err());
    assert_eq!(issue().unwrap().authorization_revision, 3);
    let renewed = AdmissionWindow::read(state.store()).unwrap().deadline(1);
    assert!(renewed > 1 && renewed < u64::MAX);
    start().unwrap();
}

// The installed command must not acquire a second way to send around the
// guarded dispatcher. Include new production modules, even in new crates.
// A new transport adapter needs an explicit review of its callers here.
//
/// Byte end of the guard call starting at `call`: the offset just past the
/// `)` matching its opening `(`. Runs on whitespace-stripped source, so
/// only string skipping applies (a stripped line comment has no end).
fn turn_start_call_end(src: &str, call: usize) -> usize {
    let bytes = src.as_bytes();
    let open = src[call..].find('(').expect("call has args") + call;
    let mut depth = 0usize;
    let mut i = open;
    let mut string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => string = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unbalanced call at {call}")
}

#[test]
fn ea_effect_suspension_every_vendor_entry_has_a_start_guard() {
    use std::io::Read;
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut pending = Vec::new();
    for (index, entry) in std::fs::read_dir(crates).unwrap().take(513).enumerate() {
        assert!(index < 512);
        let entry = entry.unwrap();
        if !entry.file_type().unwrap().is_dir()
            || matches!(
                entry.file_name().to_str(),
                Some("execution-ports" | "transports" | "testkit")
            )
        {
            continue;
        }
        let source = entry.path().join("src");
        if source.is_dir() {
            pending.push(source);
        }
    }
    let mut seen = 0;
    let mut entries = 0;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().take(16_385) {
            seen += 1;
            assert!(seen < 16_384, "production tree exceeded scan bound");
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(crates)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            if kind.is_dir() {
                if !matches!(entry.file_name().to_str(), Some("tests" | "test")) {
                    pending.push(path);
                }
                continue;
            }
            if !kind.is_file()
                || !relative.ends_with(".rs")
                || relative.ends_with("_tests.rs")
                || relative.ends_with("/tests.rs")
            {
                continue;
            }
            let mut open = std::fs::OpenOptions::new();
            open.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = open.open(&path).unwrap();
            assert!(file.metadata().unwrap().is_file());
            let mut src = String::new();
            file.take(2_097_153).read_to_string(&mut src).unwrap();
            assert!(src.len() <= 2_097_152, "{relative}");
            src.retain(|c| !c.is_ascii_whitespace());
            let names = [
                ".open_runtime(",
                ".resume_runtime(",
                ".send_turn(",
                ".send_turn_observed(",
                ".compact_runtime(",
                "backend.spawn(",
                "dispatch_supervised(",
                "dispatch_supervised_guarded(",
                "dispatch_supervised_observed(",
                "effects::with_turn_start(",
            ];
            let calls: Vec<_> = names
                .into_iter()
                .flat_map(|name| src.matches(name).map(move |_| name))
                .collect();
            if relative != "sessions/src/turn_dispatch.rs" {
                assert_eq!(
                    src.matches("dispatch_turn(").count(),
                    src.matches("write_dispatch_turn(").count(),
                    "unguarded dispatch in {relative}"
                );
            }
            for method in &names[..5] {
                assert!(
                    !src.contains(&format!("::{}", &method[1..])),
                    "direct trait call in {relative}"
                );
            }
            let gate = "effects::with_turn_start(";
            let expected: &[&str] = match relative.as_str() {
                "wefton/src/app_entry/native_runtime_router.rs" => &names[..5],
                "wefton/src/app_entry/pi_factory.rs" => &names[..4],
                "wefton/src/app_entry/tier2_runtime.rs" => &[".send_turn(", gate],
                "sessions/src/turn_dispatch.rs" => {
                    assert!(src.contains("guard.claim(") && src.contains("guard.check_retry("));
                    &[
                        ".send_turn_observed(",
                        ".send_turn_observed(",
                        "dispatch_supervised(",
                        "dispatch_supervised(",
                        "dispatch_supervised_guarded(",
                        "dispatch_supervised_guarded(",
                        "dispatch_supervised_observed(",
                        "dispatch_supervised_observed(",
                    ]
                }
                "sessions/src/session_command/host_launch.rs" => {
                    &[".open_runtime(", ".resume_runtime(", gate]
                }
                "sessions/src/session_command/host_retained.rs" => {
                    // Order, not co-occurrence: the spawn must run after the
                    // pre-check closes and before the re-check opens, inside
                    // neither guard. Counting the three strings stays green
                    // when the spawn moves out of order, so pin the shape.
                    let gates: Vec<_> = src.match_indices(gate).map(|(at, _)| at).collect();
                    let spawn = src.find("backend.spawn(").unwrap();
                    assert_eq!(
                        gates.len(),
                        2,
                        "attach keeps a pre-check and a post-spawn re-check"
                    );
                    assert!(
                        gates[0] < spawn && spawn < gates[1],
                        "spawn must sit between the two start guards in {relative}"
                    );
                    assert!(
                        turn_start_call_end(&src, gates[0]) < spawn,
                        "spawn must sit outside the pre-check, not under the lock, in {relative}"
                    );
                    &["backend.spawn(", gate, gate]
                }
                "sessions/src/session_command/host_turn.rs" => {
                    assert!(src.contains("journal.guard(") && src.contains("Some(guard),"));
                    &["dispatch_supervised_observed("]
                }
                "sessions/src/session_command/host_context.rs" => &[".compact_runtime(", gate],
                "sessions/src/session_command/restart.rs" => &[gate, gate],
                _ if calls.is_empty() => continue,
                _ => panic!("review the new vendor path in {relative} {calls:?}"),
            };
            assert_eq!(
                calls, expected,
                "review vendor start protection in {relative}"
            );
            entries += 1;
        }
    }
    assert_eq!(entries, 9);
}
