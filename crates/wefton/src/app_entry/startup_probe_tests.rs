use super::*;
use wefton_storage::st_store::{FileStoreOptions, open_file_store};
use wefton_transports::session_rpc::reviewed_codex_identity;

struct TestClock(AtomicU64);
impl ClockPort for TestClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unverified("clock"))
    }
}

#[test]
fn fake_binary_requires_its_injected_identity_and_persists_evidence() {
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("fake-codex");
    let version = "0.180.0";
    std::fs::write(&binary, format!("#!/bin/sh\necho {version}\n")).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root
            .path()
            .join("projects")
            .join("project_0000000000000000000000000000000a"),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent-a".into(),
                fields: [(
                    "runtimePluginId".into(),
                    JsonValue::String("openai.codex".into()),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let clock = wefton_process::clock::NativeClock;
    let mismatch = match probe(
        &store,
        &clock,
        "agent-a",
        &binary,
        version,
        &[(&reviewed_codex_identity()).into()],
    ) {
        Err(error) => error,
        Ok(_) => panic!("reviewed identity must refuse fake"),
    };
    assert_eq!(
        mismatch.details.get("field"),
        Some(&JsonValue::String("binary_hash".into()))
    );
    assert!(
        mismatch.message.contains("fake-codex"),
        "{}",
        mismatch.message
    );
    let identity = (&wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..reviewed_codex_identity()
    })
        .into();
    let evidence = probe(&store, &clock, "agent-a", &binary, version, &[identity]).unwrap();
    assert_eq!(
        evidence
            .expires_at
            .duration_since(evidence.observed_at)
            .unwrap(),
        Duration::from_secs(86400)
    );
    let record = store
        .get("runtime-probes", &evidence.evidence_ref)
        .unwrap()
        .unwrap();
    assert_eq!(
        record.fields.get("binaryHash"),
        Some(&JsonValue::String(evidence.binary_hash))
    );
    assert_eq!(
        record.fields.get("schemaHash"),
        Some(&JsonValue::String(evidence.schema_hash))
    );
}

#[test]
fn session_selects_only_its_project_store() {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::storage_state_ports;
    let root = tempfile::tempdir().unwrap();
    let base = root.path();
    let store = open_file_store(FileStoreOptions {
        dir: base.into(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: base.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 1024 * 1024,
    });
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(base).unwrap();
    let creds = wefton_host_state::signin_store::host_credential_store(base, vec![]).unwrap();
    let state = std::sync::Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(creds),
    ));
    let missing = super::super::selected_launch::SelectedLaunchOwners::session_runtime(
        state.as_ref(),
        None,
        "session-a",
    )
    .unwrap_err();
    assert_eq!(
        missing.details.get("reason"),
        Some(&JsonValue::String("session_project_missing".into()))
    );
    for project in [
        "project_0000000000000000000000000000000a",
        "project_0000000000000000000000000000000b",
    ] {
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let scoped = state.project_store(project).unwrap();
        scoped
            .insert(
                "agents",
                &InsertRecord {
                    id: "agent-a".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String(project.into())),
                        ("modelId".into(), JsonValue::String("model".into())),
                        ("effort".into(), JsonValue::String("high".into())),
                        (
                            "runtimePluginId".into(),
                            JsonValue::String(
                                if project == "project_0000000000000000000000000000000a" {
                                    "openai.codex"
                                } else {
                                    "other.runtime"
                                }
                                .into(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
    }
    state
        .project_store("project_0000000000000000000000000000000a")
        .unwrap()
        .insert(
            "runtime-sessions",
            &InsertRecord {
                id: "agent-a".into(),
                fields: [(
                    "runtimeSessionId".into(),
                    JsonValue::String("session-a".into()),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    assert_eq!(
        super::super::selected_launch::SelectedLaunchOwners::session_runtime(
            state.as_ref(),
            Some("project_0000000000000000000000000000000a"),
            "session-a"
        )
        .unwrap(),
        ("agent-a".into(), "openai.codex".into())
    );
    assert!(
        super::super::selected_launch::SelectedLaunchOwners::session_runtime(
            state.as_ref(),
            Some("project_0000000000000000000000000000000b"),
            "session-a"
        )
        .is_err()
    );
    assert!(state.store().get("agents", "agent-a").is_err());
    let binary = base.join("fake-codex");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    // The version line the fixture binary prints; Windows has no POSIX
    // shell to run it, so it is taken from the fixture there.
    #[cfg(unix)]
    let output = std::process::Command::new("sh")
        .arg(&binary)
        .output()
        .unwrap()
        .stdout;
    #[cfg(not(unix))]
    let output = b"0.180.0\n".to_vec();
    let version = std::str::from_utf8(&output).unwrap().trim();
    let registry = [(&wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..reviewed_codex_identity()
    })
        .into()];
    let scope = wefton_execution_ports::transport::LaunchScope {
        project_id: "project_0000000000000000000000000000000a".into(),
        agent_id: "agent-a".into(),
        session_id: "session-a".into(),
        mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
    };
    let mut missing_project = scope.clone();
    missing_project.project_id.clear();
    let error = scope_runtime(state.as_ref(), &missing_project)
        .err()
        .unwrap();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_project_missing".into()))
    );
    state
        .project_store(&scope.project_id)
        .unwrap()
        .delete("runtime-sessions", &scope.agent_id, None)
        .unwrap();
    let evidence = probe_scope(
        state.as_ref(),
        &wefton_process::clock::NativeClock,
        &scope,
        &binary,
        version,
        &registry,
    )
    .unwrap();
    assert_eq!(evidence.runtime, "openai.codex");

    let global_row = state
        .store()
        .get("runtime-probes", &evidence.evidence_ref)
        .unwrap()
        .unwrap();
    let project_row = state
        .project_store(&scope.project_id)
        .unwrap()
        .get("runtime-probes", &evidence.evidence_ref)
        .unwrap()
        .unwrap();
    assert_eq!(global_row.fields, project_row.fields);
    assert_eq!(
        super::super::n01_setup::offered_runtimes(
            state.as_ref(),
            None,
            std::time::SystemTime::now()
        )
        .unwrap(),
        ["openai.codex"]
    );
    use wefton_execution_ports::transport::ScopedRuntimeProbeInputPort;
    let reader = super::super::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        std::sync::Arc::new(wefton_process::clock::NativeClock),
        registry.to_vec(),
    );
    let context = reader.context(&scope, "openai.codex").unwrap();
    assert_eq!(context.scope, scope);
    assert_eq!(
        context.mode,
        wefton_execution_ports::transport::RuntimeWriteAccess::Read
    );
    assert_eq!(context.model.as_deref(), Some("model"));
    assert_eq!(context.effort.as_deref(), Some("high"));
    assert_eq!(context.evidence_ref, evidence.evidence_ref);
    let selected_reader =
        std::sync::Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(
            state.clone(),
            std::sync::Arc::new(wefton_process::clock::NativeClock),
            registry.to_vec(),
        ));
    let owners =
        super::super::selected_launch::SelectedLaunchOwners::new(selected_reader, base.into());
    let key = super::super::selected_launch::SelectedLaunchKey::new_scoped(
        base.into(),
        scope.clone(),
        "openai.codex".into(),
        1,
    );
    let selected = owners.current(&key).unwrap().unwrap();
    assert_eq!(selected.scoped().unwrap().scope.agent_id, "agent-a");
    let other_root = super::super::selected_launch::SelectedLaunchKey::new_scoped(
        base.join("other"),
        scope.clone(),
        "openai.codex".into(),
        1,
    );
    assert!(owners.current(&other_root).is_err());
    let port: &dyn wefton_execution_ports::transport::RuntimeProbeInputPort = &reader;
    assert_eq!(
        port.scoped_context(&scope, "openai.codex").unwrap(),
        context
    );
    assert!(port.context("openai.codex").is_err());
    assert!(reader.context(&scope, "other.runtime").is_err());
    let expired_clock = std::sync::Arc::new(TestClock(AtomicU64::new(
        evidence
            .expires_at
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1,
    )));
    let expired_reader = super::super::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        expired_clock,
        registry.to_vec(),
    );
    assert!(expired_reader.context(&scope, "openai.codex").is_err());
    let test_clock = std::sync::Arc::new(TestClock(AtomicU64::new(1_000_000)));
    let cache = ProbeCache::new(state.clone(), test_clock.clone(), registry.to_vec());
    let first = cache.probe_scope(&scope, &binary, version).unwrap();
    let second = cache.probe_scope(&scope, &binary, version).unwrap();
    assert_eq!(first.evidence_ref, second.evidence_ref);
    let alternate = base.join("fake-codex-copy");
    std::fs::copy(&binary, &alternate).unwrap();
    let other = cache.probe_scope(&scope, &alternate, version).unwrap();
    assert_ne!(first.evidence_ref, other.evidence_ref);
    assert_eq!(other.binary_path, alternate.canonicalize().unwrap());
    test_clock.0.fetch_add(86400, Ordering::SeqCst);
    let refreshed = cache.probe_scope(&scope, &binary, version).unwrap();
    assert_ne!(first.evidence_ref, refreshed.evidence_ref);
    std::fs::write(&binary, b"changed").unwrap();
    assert!(cache.probe_scope(&scope, &binary, version).is_err());

    assert!(
        state
            .project_store("project_0000000000000000000000000000000a")
            .unwrap()
            .get("runtime-probes", &evidence.evidence_ref)
            .unwrap()
            .is_some()
    );
}

#[test]
fn missing_agent_runtime_is_a_typed_refusal() {
    let root = tempfile::tempdir().unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root
            .path()
            .join("projects")
            .join("project_0000000000000000000000000000000a"),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent-a".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let error = selected_runtime(&store, "agent-a").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_not_selected".into()))
    );
}

#[test]
fn hprobe_core_refactor_keeps_agent_probe() {
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("fake-codex");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root
            .path()
            .join("projects")
            .join("project_0000000000000000000000000000000a"),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent-a".into(),
                fields: [(
                    "runtimePluginId".into(),
                    JsonValue::String("openai.codex".into()),
                )]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let clock = wefton_process::clock::NativeClock;
    let registry = [(&wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..reviewed_codex_identity()
    })
        .into()];
    let agent = probe(&store, &clock, "agent-a", &binary, "0.180.0", &registry).unwrap();
    let host = probe_runtime(
        &store,
        &clock,
        "openai.codex",
        None,
        &binary,
        "0.180.0",
        &registry,
    )
    .unwrap();
    let fields = |evidence: &ProbeEvidence| {
        store
            .get("runtime-probes", &evidence.evidence_ref)
            .unwrap()
            .unwrap()
            .fields
    };
    let (agent_row, host_row) = (fields(&agent), fields(&host));
    assert_eq!(
        agent_row.get("agentId"),
        Some(&JsonValue::String("agent-a".into()))
    );
    assert!(!host_row.contains_key("agentId"));
    for key in [
        "runtime",
        "runtimeVersion",
        "binaryHash",
        "schemaHash",
        "os",
    ] {
        assert_eq!(agent_row.get(key), host_row.get(key), "{key}");
    }
    let refused = probe_runtime(
        &store, &clock, "no.such", None, &binary, "0.180.0", &registry,
    );
    assert!(refused.is_err());
}

#[test]
fn one_shot_candidate_help_requires_declared_flags() {
    assert!(one_shot_candidate_help(
        "xai.grok",
        b"-p --output-format --always-approve"
    ));
    assert!(!one_shot_candidate_help(
        "xai.grok",
        b"-p --output-format --always-approve-extra"
    ));
    assert!(one_shot_candidate_help("pi.pi", b"-p --mode --provider --tools --no-context-files --extension --skill --session-dir --session-id"));
    assert!(!one_shot_candidate_help("pi.pi", b"-p --mode --provider"));
    assert!(!one_shot_candidate_help("other", b"-p --mode --provider"));
}

#[test]
fn one_shot_profiles_require_only_declared_turn_capability() {
    assert!(check_native_profile("xai.grok").is_ok());
    assert!(check_native_profile("pi.pi").is_ok());
}
