#![allow(dead_code)]

#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
#[path = "../../../sessions/tests/it/run_host_launch_support/dispatch_test_owners.rs"]
mod dispatch_owners;
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "../../../sessions/tests/it/run_host_launch_support/owners.rs"]
mod owners;
#[path = "../../../sessions/tests/it/run_host_launch_support/role_pack_retained.rs"]
mod retained;
#[path = "role_workflow_support/mod.rs"]
pub(super) mod role_workflow_support;
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use role_workflow_support::{
    E2eRig, dispatch_fixture, e2e_dispatch_graph, e2e_request, e2e_resources, e2e_rig, e2e_rig_on,
    e2e_rig_on_with_transport, e2e_shared_state, s, u,
};
use run_host_launch_support::FixedClock;
#[path = "onevendor_flow.rs"]
mod onevendor_flow;
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess};
use wefton_feature_ports::compose::compose_dispatch::{
    DispatchOutcome, apply_dispatch_reply,
    compose_auto_review::{AutoReviewOutcome, after_report},
};
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    role_workflow_support::failure(code, reason)
}

fn review_request_id(fx: &dispatch_fixture::Fx, id: &str) -> String {
    match dispatch_fixture::stored_field(fx, id, "reviewRequestMessageId") {
        JsonValue::String(request) => request,
        _ => panic!("no review request"),
    }
}

fn copy_dir(fx: &dispatch_fixture::Fx, id: &str) -> std::path::PathBuf {
    match dispatch_fixture::stored_field(fx, id, "reviewCopy") {
        JsonValue::Object(mut fields) => match fields.remove("dir") {
            Some(JsonValue::String(dir)) => std::path::PathBuf::from(dir),
            _ => panic!("copy has no dir"),
        },
        _ => panic!("no review copy"),
    }
}

pub(super) fn report_for_initial_review(
    _fixture: &dispatch_fixture::Fx,
    id: &str,
    h: &wefton_feature_ports::compose::ServiceHandles,
    temp: &role_workflow_support::TempWork,
) {
    use dispatch_fixture::{PROJECT, WORKER, WORKER_ID};
    #[cfg(windows)]
    {
        _fixture
            .state
            .store()
            .update("agents", WORKER_ID, None, &mut |row| {
                row.fields
                    .insert("testCollectorReply".into(), JsonValue::String("e5".into()));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let dispatch = format!(
        "Brief: restore the backup\nDISPATCH {id}: seat worker-1; tier T2; review full; reviewer any"
    );
    assert_eq!(
        apply_dispatch_reply(
            h,
            PROJECT,
            "d1",
            id,
            "m1",
            Some(&crate::said_final(&dispatch))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    std::fs::write(temp.work.join("revision.txt"), b"first report").unwrap();
    let summary = crate::harness::git_repo::worker_report(&temp.work, id, "finished");
    h.report_task(id, WORKER, &[], &[], Some(&summary)).unwrap();
}

#[test]
fn e5_auto_review_rework_then_pass() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER, WORKER_ID};
    let (f, id, _graph, h, temp) = e2e_dispatch_graph(LEAD);
    report_for_initial_review(&f, &id, &h, &temp);
    assert!(
        matches!(dispatch_fixture::stored_field(&f, &id, "diffText"),JsonValue::String(diff) if diff.contains("revision.txt") && diff.contains("+first report"))
    );
    assert_eq!(
        dispatch_fixture::stored_field(&f, &id, "reviewerAgentId"),
        s("r2")
    );
    let first_request = review_request_id(&f, &id);
    let first_dir = copy_dir(&f, &id);
    assert!(first_dir.starts_with(&temp.data));
    assert!(first_dir.is_dir());
    assert_eq!(std::fs::read(first_dir.join("a.txt")).unwrap(), b"x");
    assert_eq!(
        after_report(&h, PROJECT, &id, WORKER).unwrap(),
        AutoReviewOutcome::ReviewAssigned {
            reviewer: "r2".into()
        }
    );
    let (task, revision) = wefton_sessions::session_command::review_turn::assigned_request(
        f.state.store(),
        PROJECT,
        "r2",
        &first_request,
    )
    .unwrap();
    assert_eq!((task, revision), (id.clone(), 1));

    h.record_review(&id, "agent:r2", "r2", "FAIL", Some("repair"), None)
        .unwrap();
    assert_eq!(
        dispatch_fixture::stored_field(&f, &id, "state"),
        s("IN_PROGRESS")
    );
    assert_eq!(
        dispatch_fixture::stored_field(&f, &id, "assignee"),
        s(WORKER_ID)
    );
    assert_eq!(dispatch_fixture::stored_field(&f, &id, "reworkRound"), u(1));
    assert!(!first_dir.exists());
    let rows = f.state.store().list("messages", &|_| true).unwrap();
    assert!(
        rows.iter()
            .any(|row| row.fields.get("to") == Some(&s(WORKER_ID))
                && match row.fields.get("body") {
                    Some(JsonValue::Object(body)) => body.get("kind") == Some(&s("rework_request")),
                    _ => false,
                })
    );
    assert!(
        rows.iter()
            .all(|row| row.fields.get("to") != Some(&s(dispatch_fixture::LEAD_ID))),
        "{:?}",
        rows.iter()
            .filter(|row| row.fields.get("to") == Some(&s(dispatch_fixture::LEAD_ID)))
            .map(|row| row.fields.get("body"))
            .collect::<Vec<_>>()
    );
    crate::harness::git_repo::init_git_repo_with_commit(&temp.work);
    let summary = crate::harness::git_repo::worker_report(&temp.work, &id, "repaired");
    h.report_task(&id, WORKER, &[], &[], Some(&summary))
        .unwrap();
    let second_request = review_request_id(&f, &id);
    let second_dir = copy_dir(&f, &id);
    assert_ne!(first_request, second_request);
    assert_ne!(first_dir, second_dir);
    assert!(second_dir.is_dir());
    assert_eq!(std::fs::read(second_dir.join("a.txt")).unwrap(), b"x");
    assert_eq!(
        std::fs::read(second_dir.join("revision.txt")).unwrap(),
        b"first report"
    );
    let (task, revision) = wefton_sessions::session_command::review_turn::assigned_request(
        f.state.store(),
        PROJECT,
        "r2",
        &second_request,
    )
    .unwrap();
    assert_eq!((task, revision), (id.clone(), 2));
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    let deliveries: Vec<_> = f
        .state
        .store()
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| row.id.starts_with("auto-review:"))
        .collect();
    assert_eq!(deliveries.len(), 1);
    let text = format!("{:?}", deliveries[0].fields);
    assert!(
        text.contains("PASS by r2") && text.contains("repaired"),
        "{text}"
    );
    assert!(text.contains(dispatch_fixture::LEAD_ID), "{text}");
}

/// A task that came through the dispatcher is past assignment 0. Its rework,
/// answered without a report line, is asked again and the asking is delivered.
#[test]
fn e5b_dispatched_rework_without_a_report_line_reaches_pass() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER, WORKER_ID};
    use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
    use wefton_sessions::session_command::take_next_message;
    let (f, id, _graph, h, temp) = e2e_dispatch_graph(LEAD);
    // As the dispatcher's own assignment leaves it: handed on once already.
    f.state
        .store()
        .update("tasks", &id, None, &mut |row| {
            row.fields.insert("ownerEpoch".into(), u(1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let dispatch = format!(
        "Brief: restore the backup\nDISPATCH {id}: seat worker-1; tier T2; review full; reviewer any"
    );
    apply_dispatch_reply(
        &h,
        PROJECT,
        "d1",
        &id,
        "m1",
        Some(&crate::said_final(&dispatch)),
    )
    .unwrap();
    let report = |line: &str| {
        crate::harness::git_repo::init_git_repo_with_commit(&temp.work);
        let summary = crate::harness::git_repo::worker_report(&temp.work, &id, line);
        let epoch = match dispatch_fixture::stored_field(&f, &id, "ownerEpoch") {
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n)) => n,
            other => panic!("no epoch: {other:?}"),
        };
        h.report_task_at_epoch(&id, WORKER, &[], &[], Some(&summary), epoch)
            .unwrap();
    };
    std::fs::write(temp.work.join("revision.txt"), b"first report").unwrap();
    report("finished");
    let epoch = dispatch_fixture::stored_field(&f, &id, "ownerEpoch");
    assert_ne!(epoch, u(0), "a dispatched task has changed hands");
    after_report(&h, PROJECT, &id, WORKER).unwrap();
    h.record_review(&id, "agent:r2", "r2", "FAIL", Some("repair"), None)
        .unwrap();
    let store = f.state.store();
    let queued = |kind: &str| {
        store
            .list("messages", &|row| {
                matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if body.get("kind") == Some(&s(kind)))
            })
            .unwrap()
            .pop()
            .unwrap_or_else(|| panic!("no {kind}"))
    };
    let next = || take_next_message(store, &h, WORKER_ID, WORKER, std::time::SystemTime::now());
    let rework = queued("rework_request");
    assert_eq!(rework.fields.get("ownerEpoch"), Some(&epoch));
    // The assignment and the rework, as the started turns take them.
    let mut taken = next().unwrap();
    for _ in 0..3 {
        if taken == rework.id {
            break;
        }
        taken = next().unwrap();
    }
    assert_eq!(taken, rework.id);
    // The turn ended without a report line: the host asks again.
    let Some(JsonValue::String(from)) = rework.fields.get("from") else {
        panic!("rework has no sender");
    };
    h.send(&EnvelopeInput {
        project_id: PROJECT.into(),
        from: from.clone(),
        to: WORKER_ID.into(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), s("worker_completion")),
            ("text".into(), s("write the report line")),
        ]
        .into(),
        idempotency_key: "completion".into(),
        task_id: Some(id.clone()),
        thread_id: None,
        correlation_id: Some(rework.id.clone()),
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    })
    .unwrap();
    let asked = queued("worker_completion");
    assert_eq!(asked.fields.get("ownerEpoch"), Some(&epoch));
    assert_eq!(next().unwrap(), asked.id, "the asking was never delivered");
    report("repaired");
    h.record_review(&id, "agent:r2", "r2", "PASS", None, None)
        .unwrap();
    assert_ne!(
        dispatch_fixture::stored_field(&f, &id, "state"),
        s("IN_PROGRESS")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn e6_reviewer_copy_writable_roots() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER, WORKER_ID};
    use std::collections::BTreeSet;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Arc;
    use wefton_contracts::platform_policy_records::{
        EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
        NetworkMode, NetworkPolicy, PolicyDecisionResult, PolicyDecisionStatus,
    };
    use wefton_contracts::platform_records::{
        BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformError, PlatformScope,
    };
    use wefton_contracts::platform_tree_records::WorkIdentity;
    use wefton_execution_ports::linux_launch_inputs::{
        AdmittedLinuxProfile, LinuxAuthorizationPort, LinuxExecutableValues, LinuxLaunchLease,
        LinuxMountAccess, LinuxProfileValues, LinuxSignInSpec, VerifiedLinuxExecutable,
    };
    use wefton_execution_ports::transport::LaunchScope;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, LockOptions, StoredRecord,
        VersionedPatch,
    };
    type R<T> = Result<T, WeftonError>;
    struct Store(StoredRecord, StoredRecord);
    impl StorePort for Store {
        fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
            let row = if collection == "projects" {
                &self.1
            } else {
                &self.0
            };
            Ok((id == row.id).then(|| row.clone()))
        }
        fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
            unreachable!()
        }
        fn insert(&self, _: &str, _: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
            unreachable!()
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
        ) -> R<DurableCommit<StoredRecord>> {
            unreachable!()
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> R<DurableCommit<Vec<StoredRecord>>> {
            unreachable!()
        }
        fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
            unreachable!()
        }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
        ) -> R<DurableCommit<Vec<String>>> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> R<DurableCommit<()>> {
            unreachable!()
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &LockOptions,
        ) -> R<Box<dyn AdvisoryLock>> {
            unreachable!()
        }
    }
    struct State {
        store: Store,
        fs: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    }
    impl StatePorts for State {
        fn store(&self) -> &dyn StorePort {
            &self.store
        }
        fn project_store(&self, _: &str) -> R<&dyn StorePort> {
            Ok(&self.store)
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.fs
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
    }
    struct Gate;
    impl wefton_feature_ports::isolation::IsolationService for Gate {
        fn authorize_launch(&self, _: &BackendSpawnRequest) -> R<PolicyDecisionResult> {
            unreachable!()
        }
        fn authorize_launch_retained(
            &self,
            r: &BackendSpawnRequest,
            owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        ) -> R<PolicyDecisionResult> {
            assert_eq!(owner.work(), &r.work);
            Ok(PolicyDecisionResult {
                interface_revision: r.policy.interface_revision.clone(),
                schema_version: r.policy.schema_version,
                request_id: r.policy.request_id.clone(),
                scope: r.policy.scope.clone(),
                reason_code: r.policy.reason_code.clone(),
                status: PolicyDecisionStatus::Authorized,
                effective_policy_revision: r.policy.policy_revision,
            })
        }
        fn prepare_mount(
            &self,
            _: &wefton_feature_ports::isolation::MountPlan,
        ) -> R<wefton_feature_ports::isolation::MountPlan> {
            unreachable!()
        }
        fn credential_context(
            &self,
            _: &str,
        ) -> R<wefton_contracts::usage_records::UsageLaunchContext> {
            unreachable!()
        }
        fn egress_plan(&self, _: &str) -> R<wefton_feature_ports::isolation::EgressPlan> {
            unreachable!()
        }
        fn launch_context(
            &self,
            _: &str,
        ) -> R<wefton_contracts::usage_records::UsageLaunchContext> {
            unreachable!()
        }
    }
    struct Owner(WorkIdentity);
    impl wefton_feature_ports::isolation::RetainedLaunchOwner for Owner {
        fn work(&self) -> &WorkIdentity {
            &self.0
        }
        fn lease_id(&self) -> &str {
            "lease"
        }
        fn verify(&self, _: &PlatformScope, _: &LaunchScope, _: &InstallationLease) -> R<()> {
            Ok(())
        }
    }
    struct Profile(LinuxProfileValues);
    impl LinuxLaunchLease for Profile {
        fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
            Ok(())
        }
    }
    impl AdmittedLinuxProfile for Profile {
        fn values(&self) -> &LinuxProfileValues {
            &self.0
        }
    }
    struct Executable(LinuxExecutableValues);
    impl LinuxLaunchLease for Executable {
        fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
            Ok(())
        }
    }
    impl VerifiedLinuxExecutable for Executable {
        fn values(&self) -> &LinuxExecutableValues {
            &self.0
        }
    }
    let (f, id, _graph, h, temp) = e2e_dispatch_graph(LEAD);
    let dispatch = format!(
        "Brief: restore the backup\nDISPATCH {id}: seat worker-1; tier T2; review full; reviewer any"
    );
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m1",
            Some(&crate::said_final(&dispatch))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    let summary = crate::harness::git_repo::worker_report(&temp.work, &id, "finished");
    h.report_task(&id, WORKER, &[], &[], Some(&summary))
        .unwrap();

    assert_eq!(dispatch_fixture::stored_field(&f, &id, "diffText"), s(""));
    let copy_value = dispatch_fixture::stored_field(&f, &id, "reviewCopy");
    let copy = match copy_value {
        JsonValue::Object(fields) => fields,
        other => panic!("no review copy record: {other:?}"),
    };
    let field = |name: &str| match copy.get(name) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("reviewCopy.{name} is not a string: {other:?}"),
    };
    let dir = field("dir");
    let tmp = field("tmpDir");
    assert_ne!(dir, tmp, "copy dir and scratch dir differ");

    for path in [&dir, &tmp] {
        let path = std::path::Path::new(path);
        assert!(path.is_absolute(), "{path:?}");
        assert!(path.is_dir(), "{path:?}");
        assert!(
            path.starts_with(&temp.data),
            "{path:?} under {:?}",
            temp.data
        );
    }
    assert_eq!(
        std::fs::read(std::path::Path::new(&dir).join("a.txt")).unwrap(),
        b"x"
    );

    let data = temp.data.canonicalize().unwrap();
    let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap());
    let agent_row = StoredRecord {
        id: "reviewer1".into(),
        version: 1,
        fields: [
            ("projectId".into(), s("reviewer-e6")),
            ("runtimePluginId".into(), s("openai.codex")),
        ]
        .into_iter()
        .collect(),
    };
    let project_row = StoredRecord {
        id: "reviewer-e6".into(),
        version: 1,
        fields: Default::default(),
    };
    let state = Arc::new(State {
        store: Store(agent_row, project_row),
        fs: (*fs).clone(),
    });
    let agents = Arc::new(
        wefton_host_state::agent_codex::AgentCodexOwner::new(state.clone(), data.clone()).unwrap(),
    );
    let launch_scope = LaunchScope {
        project_id: "reviewer-e6".into(),
        agent_id: "reviewer1".into(),
        session_id: "session-e6".into(),
        mode: RuntimeWriteAccess::Write,
    };
    let agent = agents.acquire(&launch_scope).unwrap();
    let agent_state = agent.path().to_str().unwrap().to_string();

    let logins = data.join("logins");
    std::fs::create_dir(&logins).unwrap();
    let credential = logins.join("auth.json");
    std::fs::write(&credential, "reviewer credential fixture").unwrap();
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: format!("uid:{}", std::fs::metadata(&data).unwrap().uid()),
        data_dir_identity: data.to_str().unwrap().into(),
        project_id: None,
    };
    let request = BackendSpawnRequest {
        interface_revision: "e6".into(),
        schema_version: 1,
        request_id: "req-e6-reviewer".into(),
        scope: scope.clone(),
        reason_code: "e6".into(),
        work: WorkIdentity {
            interface_revision: "e6".into(),
            schema_version: 1,
            request_id: "req-e6-reviewer".into(),
            scope: scope.clone(),
            reason_code: "e6".into(),
            project_id: "reviewer-e6".into(),
            agent_id: "reviewer1".into(),
            run_id: "run-e6".into(),
            session_id: "session-e6".into(),
            turn_id: None,
            attempt_id: "attempt-e6".into(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "openai.codex".into(),
            mode: "app-server".into(),
            context_identity_ref: "context-e6".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "e6".into(),
            schema_version: 1,
            request_id: "req-e6-reviewer".into(),
            scope: scope.clone(),
            reason_code: "e6".into(),
            runtime_id: "openai.codex".into(),
            mode: "app-server".into(),
            install_id: "install-e6".into(),
            selected_version: "0.0.0-e6".into(),
            artifact_identity: "artifact-e6".into(),
            canonical_executable_identity: "executable-e6".into(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-e6".into(),
            capability_record_ref: "capability-e6".into(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-e6".into(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "e6".into(),
            schema_version: 1,
            request_id: "req-e6-reviewer".into(),
            scope: scope.clone(),
            reason_code: "e6".into(),
            lease_id: "lease-e6".into(),
            runtime_id: "openai.codex".into(),
            install_id: "install-e6".into(),
            version_identity_ref: "version-e6".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-e6".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-e6".into(),
        },
        policy: EffectivePolicy {
            interface_revision: "e6".into(),
            schema_version: 1,
            request_id: "req-e6-reviewer".into(),
            scope: scope.clone(),
            reason_code: "e6".into(),
            actor_ref: "agent:reviewer1".into(),
            authorization_revision: 1,
            policy_revision: 1,
            role: "reviewer".into(),
            work_access: "rw".into(),
            approved_root_identities: vec![dir.clone()],
            reference_roots: Vec::new(),
            review_roots: vec![dir.clone(), tmp.clone()],
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: agent_state.clone(),
            version_evidence: None,
            sign_in_store_access_ref: credential.to_str().unwrap().into(),
            install_identity: "install-e6".into(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::Full,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: std::collections::BTreeMap::new(),
            stop_intent_revision: 0,
        },
        profile_ref: "profile-e6".into(),
        runtime_id: "openai.codex".into(),
        mode: "app-server".into(),
        argv_template_ref: "argv-e6".into(),
        transient_input_ref: "input-e6".into(),
        deadline: PlatformDeadline {
            operation_id: "op-e6".into(),
            phase: "e6".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-e6".into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    };
    struct ShippedCatalog;
    impl wefton_isolation_backends::runtime_owner_common::RuntimeCatalog for ShippedCatalog {
        fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
            fn convert(value: serde_json::Value) -> JsonValue {
                match value {
                    serde_json::Value::String(text) => JsonValue::String(text),
                    serde_json::Value::Array(items) => {
                        JsonValue::Array(items.into_iter().map(convert).collect())
                    }
                    serde_json::Value::Object(map) => JsonValue::Object(
                        map.into_iter()
                            .map(|(key, value)| (key, convert(value)))
                            .collect(),
                    ),
                    serde_json::Value::Number(number) => JsonValue::String(number.to_string()),
                    serde_json::Value::Bool(flag) => JsonValue::String(flag.to_string()),
                    serde_json::Value::Null => JsonValue::String("null".into()),
                }
            }
            let data: serde_json::Value = serde_json::from_str(include_str!(
                "../../../../assets/runtimes/runtime_records.json"
            ))
            .expect("shipped runtime records parse");
            Ok(data["profiles"]
                .as_array()
                .expect("shipped profiles array")
                .iter()
                .cloned()
                .map(convert)
                .collect())
        }
    }
    let authorization = Arc::new(
        wefton_isolation_backends::runtime_authorization::RuntimeAuthorizationOwner::new_retained(
            Arc::new(Gate),
            Arc::new(Owner(request.work.clone())),
            agents,
            fs,
            Arc::new(ShippedCatalog),
            "openai.codex".into(),
            "app-server".into(),
        )
        .expect("shipped Codex row selects one catalog row"),
    );
    let profile = Profile(LinuxProfileValues {
        profile_revision_ref: "e6".into(),
        executable_ref: "install:codex".into(),
        argv_template: vec![
            "-c".into(),
            "cli_auth_credentials_store=file".into(),
            "app-server".into(),
        ],
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/var/lib/wefton-state".into(),
        state_home_env: "CODEX_HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/var/lib/wefton-state/auth.json".into(),
            link_target: "/auth/auth.json".into(),
            refresh_access: LinuxMountAccess::ReadWrite,
        },
        extra_read_refs: Vec::new(),
        extra_write_refs: Vec::new(),
        extra_enumeration_refs: Vec::new(),
        env_fixes: Default::default(),
        additional_env_fixes: Default::default(),
        guest_path: "/opt/wefton/codex-path:/usr/bin:/bin".into(),
        transport_settings_ref: "settings".into(),
    });
    let executable = Executable(LinuxExecutableValues {
        bubblewrap_host_executable: Default::default(),
        runtime_guest_executable: "/opt/wefton/codex".into(),
        runtime_executable_identity: "executable-e6".into(),
        installation_mounts: Vec::new(),
    });
    let granted = authorization
        .acquire_authorized_values(&request, &profile, &executable)
        .unwrap_or_else(|error| panic!("reviewer launch not authorized: {error:?}"));
    granted.revalidate(&request).unwrap();

    let mounts = &granted.values().mounts;
    assert_eq!(mounts.len(), 3);
    assert_eq!(mounts[0].source, agent.path());
    assert!(matches!(mounts[0].access, LinuxMountAccess::ReadWrite));
    assert_eq!(
        mounts[0].destination,
        std::path::Path::new("/var/lib/wefton-state")
    );
    assert_eq!(mounts[1].source, std::path::PathBuf::from(&tmp));
    assert!(matches!(mounts[1].access, LinuxMountAccess::ReadWrite));
    assert_eq!(mounts[1].destination, std::path::Path::new("/tmp"));
    assert_eq!(mounts[2].source, credential);
    assert!(matches!(mounts[2].access, LinuxMountAccess::ReadOnly));

    let workspace = granted.values().host_cwd.clone();
    let writable = request.policy.work_access == "rw";
    assert!(writable, "reviewer launch opens writable");
    let binds: Vec<_> = mounts.iter().collect();
    let argv = wefton_isolation_backends::bwrap_launch::scoped_mounts(
        &workspace,
        None,
        &std::env::current_exe().unwrap(),
        writable,
        &binds,
        std::path::Path::new("/work"),
    )
    .unwrap();
    let mut emitted: BTreeSet<(String, String)> = BTreeSet::new();
    let mut index = 0;
    while index < argv.len() {
        if argv[index] == "--bind" {
            emitted.insert((argv[index + 1].clone(), argv[index + 2].clone()));
            index += 3;
        } else {
            index += 1;
        }
    }

    let expected: BTreeSet<(String, String)> = [
        (dir.clone(), dir.clone()),
        (agent_state.clone(), "/var/lib/wefton-state".to_string()),
        (tmp.clone(), "/tmp".to_string()),
        (dir.clone(), "/work".to_string()),
    ]
    .into_iter()
    .collect();
    assert_eq!(emitted, expected, "emitted read-write binds");
}

#[test]
fn e6_role_rights_table() {
    use wefton_session_rules::role_context::rights_of;
    let dispatcher = rights_of("dispatcher");
    assert_eq!(dispatcher.fs, "own dispatch pack read-only");
    assert_eq!(dispatcher.workspace, "none");
    assert_eq!(dispatcher.network, "on");
    let researcher = rights_of("researcher");
    assert_eq!(researcher.fs, "host read-only");
    assert_eq!(researcher.workspace, "none");
    assert_eq!(researcher.network, "on");
    let reviewer = rights_of("reviewer");
    assert_eq!(reviewer.fs, "host read-only");
    assert_eq!(
        reviewer.workspace,
        "one disposable copy wiped after verdict"
    );
    assert_eq!(reviewer.network, "on");
    for role in ["worker", "engineer"] {
        let worker = rights_of(role);
        assert_eq!(worker.fs, "host read-only");
        assert_eq!(worker.workspace, "own writable worktree");
        assert_eq!(worker.network, "on");
    }
}

#[test]
fn e6_role_limits_table() {
    use wefton_isolation_rules::iso_policy::{WorkAccess, role_limits};
    for role in ["worker", "engineer"] {
        assert!(matches!(
            role_limits(None, role, 1 << 33, 1).unwrap().work_access,
            WorkAccess::ReadWrite
        ));
    }
    for role in ["researcher", "dispatcher", "reviewer"] {
        assert!(matches!(
            role_limits(None, role, 1 << 33, 1).unwrap().work_access,
            WorkAccess::ReadOnly
        ));
    }
}

fn e2e_launch_pins(role: &str, run: &str, write: bool) -> RuntimeOpenRequest {
    let rig = e2e_rig(false, e2e_resources());
    *rig.agents.role.lock().unwrap() = role.into();
    let result = rig.session.run_host(&e2e_request(run, write));
    assert!(result.is_ok(), "{result:?}");
    rig.transport.opened.lock().unwrap().last().unwrap().clone()
}

#[test]
fn e6_dispatcher_launch_pins() {
    let opened = e2e_launch_pins("dispatcher", "run1", false);
    // Its own pack folder under the data folder, never the project repository.
    assert!(
        opened
            .cwd
            .ends_with(std::path::Path::new("dispatch-packs").join("p1").join("a1")),
        "{:?}",
        opened.cwd
    );
    assert_eq!(opened.write_access, RuntimeWriteAccess::Read);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Read);
}

#[test]
fn e6_researcher_launch_pins() {
    let opened = e2e_launch_pins("researcher", "run1", false);
    assert_eq!(opened.cwd, std::path::PathBuf::from("/repo"));
    assert_eq!(opened.write_access, RuntimeWriteAccess::Read);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Read);
}

#[test]
fn e6_leader_launch_pins() {
    // Spawn creates a worktree only for workers, so the leader row has none;
    // an empty worktree selects the same missing-tree path as spawn's Null.
    let rig = e2e_rig(false, e2e_resources());
    *rig.agents.role.lock().unwrap() = "leader".into();
    rig.agents.set_agent_worktree("");
    let result = rig.session.run_host(&e2e_request("run1", false));
    assert!(result.is_ok(), "{result:?}");
    let opened = rig.transport.opened.lock().unwrap().last().unwrap().clone();
    assert_eq!(opened.cwd, std::path::PathBuf::from("/repo"));
    assert_eq!(opened.write_access, RuntimeWriteAccess::Read);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Read);
}

#[test]
fn e6_worker_launch_pins() {
    let opened = e2e_launch_pins("worker", "run1", true);
    assert_eq!(opened.cwd, std::path::PathBuf::from("/fixture/work"));
    assert_eq!(opened.write_access, RuntimeWriteAccess::Write);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Write);
}

#[test]
fn worker_turn_names_required_check_commands() {
    let rig = e2e_rig(false, e2e_resources());
    let policy = wefton_storage::st_state_files::parse_json_text(
        r#"{"required_checks":["build","test"],"checks":{
            "lint":{"argv":["sh","lint.sh"]}
        },"sandbox_checks":{
            "build":{"argv":["sh","build.sh"]},
            "format":{"argv":["sh","format.sh"]},
            "test":{"argv":["sh","test.sh","--quick"]}
        }}"#,
    )
    .unwrap();
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("policy".into(), policy)].into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.insert("task_id".into(), s("t1"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    rig.session.run_host(&e2e_request("run1", true)).unwrap();
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let prompt = &sent[0].text;
    for expected in [
        r#"build: ["sh","build.sh"]"#,
        r#"format: ["sh","format.sh"]"#,
        r#"lint: ["sh","lint.sh"]"#,
        r#"test: ["sh","test.sh","--quick"]"#,
    ] {
        assert!(prompt.contains(expected), "{prompt}");
    }
}

fn e2e_review_copy_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("wefton-e2e-review-copy")
}

fn e2e_review_setup(rig: &E2eRig, run: &str) {
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.extend([
                ("message_id".into(), s("m1")),
                ("to".into(), s("a1")),
                ("type".into(), s("REVIEW_REQUEST")),
                ("task_id".into(), s("t1")),
                (
                    "body".into(),
                    JsonValue::Object(
                        [
                            ("text".into(), s("assembled prompt")),
                            ("kind".into(), s("review_request")),
                            ("taskId".into(), s("t1")),
                            ("reportRevision".into(), u(1)),
                            ("assigneeAgentId".into(), s("engineer1")),
                            ("worktree".into(), s("/worker/tree")),
                            ("reportSummary".into(), s("TASK_REPORT t1: complete")),
                        ]
                        .into(),
                    ),
                ),
            ]);
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), s("p1")),
                    ("reviewerAgentId".into(), s("a1")),
                    ("assignee".into(), s("engineer1")),
                    ("summary".into(), s("TASK_REPORT t1: complete")),
                    ("base".into(), s("base-sha")),
                    ("tip".into(), s("tip-sha")),
                    ("tier".into(), s("T2")),
                    ("reworkRound".into(), u(1)),
                    ("reportRevision".into(), u(1)),
                    ("reviewRequestMessageId".into(), s("m1")),
                    (
                        "reviewCopy".into(),
                        JsonValue::Object(
                            [
                                ("reviewerAgentId".into(), s("a1")),
                                ("reportRevision".into(), u(1)),
                                ("dir".into(), s(&e2e_review_copy_dir().to_string_lossy())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: run.into(),
                fields: [
                    ("runId".into(), s(run)),
                    ("projectId".into(), s("p1")),
                    ("agentId".into(), s("a1")),
                    ("status".into(), s("queued")),
                    ("requestMessageId".into(), s("m1")),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn e6_reviewer_launch_pins_and_fresh_conversation() {
    let shared = e2e_shared_state();
    let state = &shared.state;
    let seed = e2e_rig_on(&shared, false, e2e_resources());
    let first = seed.session.run_host(&e2e_request("run1", true));
    assert!(first.is_ok(), "{first:?}");
    assert!(
        state
            .project
            .get(
                &wefton_sessions::continuity::runtime_sessions_collection(),
                "a1"
            )
            .unwrap()
            .is_some(),
        "worker turn banks continuity"
    );
    let rig = e2e_rig_on_with_transport(&shared, true, e2e_resources(), seed.transport.clone());
    e2e_review_setup(&rig, "run2");
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let second = rig.session.run_host(&e2e_request("run2", false));
    assert!(second.is_ok(), "{second:?}");

    assert!(rig.transport.resumed.lock().unwrap().is_empty());
    let opened = rig.transport.opened.lock().unwrap();
    assert_eq!(opened.len(), 2);
    assert_eq!(opened[1].cwd, e2e_review_copy_dir());
    assert_eq!(opened[1].write_access, RuntimeWriteAccess::Write);
    assert_eq!(opened[1].scope.mode, RuntimeWriteAccess::Write);
    assert_eq!(
        *rig.transport.launched.lock().unwrap(),
        vec![
            "fixture-runtime-session".to_string(),
            "fixture-runtime-session-1".to_string()
        ]
    );
}

#[test]
fn e6_mount_planner_workspace() {
    use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
    use wefton_contracts::platform_records::PlatformScope;
    use wefton_isolation_rules::iso_policy::{WorkAccess, normalize_sandbox, role_limits};
    use wefton_isolation_rules::mount_plan::{
        HostMaskInputs, MountAccess, MountPlan, compute_mounts,
    };
    fn doc(network: &str) -> JsonValue {
        JsonValue::Object(
            [
                ("kind".into(), s("container")),
                ("runtime".into(), s("bubblewrap")),
                ("executable".into(), s("/usr/bin/bwrap")),
                ("image".into(), s("name:tag")),
                ("network".into(), s(network)),
            ]
            .into_iter()
            .collect(),
        )
    }
    fn sandbox(network: &str) -> wefton_isolation_rules::iso_policy::SandboxPolicy {
        normalize_sandbox(&doc(network))
            .unwrap()
            .expect("sandbox parses")
    }
    fn access(role: &str) -> &'static str {
        match role_limits(None, role, 1 << 33, 1).unwrap().work_access {
            WorkAccess::ReadWrite => "rw",
            WorkAccess::ReadOnly => "ro",
        }
    }
    fn policy(
        role: &str,
        work_access: &str,
        roots: &[&str],
        sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy,
    ) -> EffectivePolicy {
        EffectivePolicy {
            interface_revision: String::new(),
            schema_version: 1,
            request_id: String::new(),
            scope: PlatformScope {
                os: String::new(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            reason_code: String::new(),
            actor_ref: String::new(),
            authorization_revision: 0,
            policy_revision: 0,
            role: role.to_string(),
            work_access: work_access.to_string(),
            approved_root_identities: roots.iter().map(|s| s.to_string()).collect(),
            reference_roots: vec![],
            review_roots: vec![],
            data_mounts: vec![],
            git_metadata_roots: vec![],
            git_metadata_authority: None,
            state_identity: "state-1".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: String::new(),
            install_identity: String::new(),
            env_name_allowlist: vec![],
            secret_ref_names: vec![],
            network: NetworkPolicy {
                mode: sandbox.network.clone(),
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: std::collections::BTreeMap::new(),
            stop_intent_revision: 0,
        }
    }
    fn writable(mounts: &[MountPlan]) -> Vec<(String, String)> {
        let mut roots: Vec<_> = mounts
            .iter()
            .filter(|m| m.access == MountAccess::ReadWrite)
            .map(|m| (m.target.clone(), m.source.clone()))
            .collect();
        roots.sort();
        roots
    }
    let hosts = HostMaskInputs {
        user_homes: &[],
        data_dir: "/data/wefton",
        login_dirs: &[],
        host_login_dir: None,
    };

    let full = sandbox("full");
    let worker = policy("worker", access("worker"), &["/fixture/work"], &full);
    let mounts = compute_mounts(&worker, "worker", &hosts).unwrap();
    assert_eq!(
        writable(&mounts),
        vec![("/work".to_string(), "/fixture/work".to_string())]
    );

    let researcher = policy("researcher", access("researcher"), &["/repo"], &full);
    let mounts = compute_mounts(&researcher, "researcher", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());

    let reviewer = policy("reviewer", access("reviewer"), &["/review/copy"], &full);
    let mounts = compute_mounts(&reviewer, "reviewer", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());
    assert!(
        compute_mounts(
            &policy("reviewer", "rw", &["/review/copy"], &full),
            "reviewer",
            &hosts
        )
        .is_err()
    );

    // The dispatcher's network follows the project policy like every other role, and its whole
    // file view is its pack folder: no host view.
    let pack = "/data/dispatch-packs/proj/d1";
    let dispatcher = policy("dispatcher", access("dispatcher"), &[pack], &full);
    assert_eq!(dispatcher.network.mode, NetworkMode::Full);
    let mounts = compute_mounts(&dispatcher, "dispatcher", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());
    assert_eq!(
        mounts
            .iter()
            .map(|m| (m.source.as_str(), m.target.as_str()))
            .collect::<Vec<_>>(),
        [(pack, "/work")]
    );
    assert!(
        compute_mounts(
            &policy("dispatcher", "rw", &[pack], &full),
            "dispatcher",
            &hosts
        )
        .is_err()
    );
    for (role, sandbox, root) in [
        ("worker", &full, "/fixture/work"),
        ("reviewer", &full, "/review/copy"),
        ("researcher", &full, "/repo"),
    ] {
        let policy = policy(role, access(role), &[root], sandbox);
        let mounts = compute_mounts(&policy, role, &hosts).unwrap();
        let host: Vec<_> = mounts.iter().filter(|m| m.target == "/host").collect();
        assert_eq!(host.len(), 1, "{role}");
        assert_eq!(host[0].source, "");
        assert_eq!(host[0].access, MountAccess::ReadOnly);
    }
}

#[test]
fn e7_dispatcher_audit_actor() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER_ID, audit_events};
    let (f, _first, _graph, h, _temp) = e2e_dispatch_graph(LEAD);
    let task = || {
        let mut request = dispatch_fixture::req(LEAD);
        request.assignee_agent_id = Some("d1".into());
        dispatch_fixture::must_create(&f, &request).id
    };
    let id = task();
    let dispatch = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m1",
            Some(&crate::said_final(&dispatch))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    let id = task();
    let text = format!("RETURN {id}: needs detail");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m2",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Returned { notified: true }
    );
    let id = task();
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let mut seen = std::collections::BTreeSet::new();
    for event in audit_events(&f) {
        let JsonValue::Object(fields) = &event else {
            continue;
        };
        let action = match fields.get("action") {
            Some(JsonValue::String(action)) => action.clone(),
            _ => continue,
        };
        let actor = match fields.get("actor") {
            Some(JsonValue::String(actor)) => actor.clone(),
            _ => continue,
        };
        if action.starts_with("dispatch.")
            || matches!(
                action.as_str(),
                "task.dispatched" | "task.returned" | "task.seats_needed"
            )
        {
            assert_eq!(actor, "agent:d1", "{action}");
            seen.insert(action);
        } else if actor.contains("lead") {
            assert_eq!(action, "task.create", "{actor}");
        }
    }
    for action in ["task.dispatched", "task.returned", "task.seats_needed"] {
        assert!(seen.contains(action), "missing {action}");
    }
}

#[path = "role_launch.rs"]
mod role_launch;

#[test]
fn livesmall_refused_review_repair_reaches_the_leader() {
    use dispatch_fixture::{LEAD, PROJECT};
    let (f, id, _graph, h, temp) = e2e_dispatch_graph(LEAD);
    report_for_initial_review(&f, &id, &h, &temp);
    let copy = copy_dir(&f, &id);
    let root = copy.parent().unwrap().parent().unwrap();
    std::fs::remove_file(root.join("base-manifest.json")).unwrap();
    let summary = "I tried a repair.\nCHECK repair-inspection: exit 0";
    h.record_review(&id, "agent:r2", "r2", "PASS", Some(summary), None)
        .unwrap();
    let store = f.state.project_store(PROJECT).unwrap();
    let task = store.get("tasks", &id).unwrap().unwrap();
    let pass = wefton_feature_ports::review_freshness::selected_pass(&task.fields).unwrap();
    assert_eq!(
        pass.get("outcome"),
        Some(&s("pass_repair_refused")),
        "{pass:?}"
    );
    let notice = store
        .get("messages", &format!("auto-review:{id}:1:delivery"))
        .unwrap()
        .unwrap();
    let Some(JsonValue::Object(body)) = notice.fields.get("body") else {
        panic!("{notice:?}");
    };
    let text = format!("{:?}", body.get("text"));
    assert!(text.contains("repair refused (incomplete)"), "{text}");
    assert!(
        text.contains(&format!("wefton task show {id} --project {PROJECT}")),
        "{text}"
    );
    assert_eq!(pass.get("summary"), Some(&s(summary)), "{pass:?}");
    assert_eq!(pass.get("reviewedOid"), task.fields.get("tip"));
    assert!(!pass.contains_key("repair"));
    assert!(!wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields));
}
