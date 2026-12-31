use super::*;
use std::collections::BTreeMap;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackendFactory,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::transport::{
    LaunchScope, RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess,
};
use wefton_feature_ports::compose::{BoundService, ServiceHandles, bind_service};
use wefton_sessions::session_command::launch_commit::{
    LaunchCommitInputs, request_retained_launch_lease,
};
use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
use wefton_state_ports::compose::StateInputs;
use wefton_state_ports::store::{AuditObligation, InsertRecord};

#[test]
fn tierflag_uses_the_fallback_for_the_actual_admitted_row() {
    use wefton_contracts::runtime_list::{document::FallbackModels, resolve::*};

    let inputs = crate::app_entry::runtime_fetch::RuntimeListInputs::production(Arc::new(
        crate::app_entry::runtime_fetch::NoFetch,
    ));
    let mut list = inputs.floor;
    let block = list.clis.first_mut().unwrap();
    let version = block.versions.first_mut().unwrap();
    let row = version.platforms.first_mut().unwrap();
    let admitted = ResolvedIdentity {
        runtime_id: block.runtime_id.clone(),
        protocol_id: block.protocol_id.clone(),
        version: version.version.clone(),
        admission: AdmissionKind::Signed,
        executable_sha256: row.executable.sha256.clone(),
        executable_relpath: row.executable.relpath.clone(),
        helpers: Vec::new(),
        egress_hosts: Vec::new(),
        evidence_verifiable: true,
    };
    let (os, arch) = (row.os.clone(), row.arch.clone());
    row.fallback_models = Some(FallbackModels {
        default: "replacement".into(),
        ids: vec!["replacement".into()],
    });
    assert_eq!(
        fallback_in_list(&list, &admitted, &os, &arch, "retired"),
        Some("replacement".into()),
    );
    assert_eq!(
        fallback_in_list(&list, &admitted, &os, &arch, "replacement"),
        None,
    );
    assert_eq!(
        fallback_in_list(&list, &admitted, "other-platform", &arch, "retired"),
        None,
    );
}

use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, LinuxAuthorizationPort, LinuxExecutableValues, LinuxLaunchLease,
    LinuxProfilePort, VerifiedLinuxExecutable,
};

struct NoSignInCatalog;
impl wefton_isolation_backends::runtime_owner_common::RuntimeCatalog for NoSignInCatalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(vec![JsonValue::Object(
            [
                ("runtime_id".into(), text("openai.codex")),
                ("mode".into(), text("app-server")),
                ("sign_in_access".into(), text("none")),
            ]
            .into_iter()
            .collect(),
        )])
    }
}
struct TestExecutable(LinuxExecutableValues);
impl LinuxLaunchLease for TestExecutable {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for TestExecutable {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
}

type Map = BTreeMap<String, JsonValue>;
fn text(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}
fn num(v: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(v))
}
fn unsupported() -> WeftonError {
    refuse(ErrorCode::Unsupported, "test_engine")
}

struct Engine;
#[rustfmt::skip]
impl IsolationBackend for Engine {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unsupported()) }
    fn probe(&self, r: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Ok(BackendProbeResult { interface_revision: r.interface_revision.clone(), schema_version: r.schema_version, request_id: r.request_id.clone(), scope: r.scope.clone(), reason_code: r.reason_code.clone(), status: BackendProbeStatus::Supported, backend_id: "bubblewrap".into(), observed_integration: None, os_version: None, interactive_session: InteractiveSessionStatus::Absent, capabilities: Vec::new(), observed_at: UNIX_EPOCH, fix_keys: Vec::new() }) }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!("the bind check never starts a process") }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unsupported()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unsupported()) }
}

struct MountInfo;
#[rustfmt::skip]
impl IsolationBackend for MountInfo {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unsupported()) }
    fn probe(&self, r: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        Ok(BackendProbeResult { interface_revision: r.interface_revision.clone(), schema_version: r.schema_version, request_id: r.request_id.clone(), scope: r.scope.clone(), reason_code: r.reason_code.clone(), status: BackendProbeStatus::Supported, backend_id: "test".into(), observed_integration: None, os_version: None, interactive_session: InteractiveSessionStatus::Absent, capabilities: vec![EnforcementCapabilityEvidence { name: "host.mountinfo".into(), level: EnforcementCapabilityLevel::Native, evidence_ref: std::fs::read_to_string("/proc/self/mountinfo").unwrap(), preserved_gpu_semantics: vec![] }], observed_at: UNIX_EPOCH, fix_keys: vec![] })
    }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!() }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unsupported()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unsupported()) }
}

#[rustfmt::skip]
fn resume_accepts(binding: &RetainedRuntimeBinding, open: &RuntimeOpenRequest, reviewed_version: &str) -> bool {
    let (request, started) = (binding.request(), binding.started());
    let write = match open.write_access { RuntimeWriteAccess::Write => "rw", RuntimeWriteAccess::Read => "ro" };
    request.version.selected_version == open.plugin_version && open.plugin_version == reviewed_version && request.runtime_id == open.runtime_id && request.mode == open.mode && request.cancel_ref == open.cancellation_ref && request.policy.work_access == write && request.work.project_id == open.scope.project_id && request.work.agent_id == open.scope.agent_id && request.work.session_id == open.scope.session_id && request.work.scope == request.scope && open.scope.mode == open.write_access && started.scope == request.scope && started.tree.scope == request.scope && started.work == request.work && started.request_id == request.request_id && started.selected_version == request.version && started.effective_policy_revision == request.policy.policy_revision && started.stdio_refs.len() == 3 && started.tree.owner_epoch == request.work.owner_epoch && request.account_login_ref == open.account_login_ref && request.model == open.model && request.effort == open.effort
}

#[rustfmt::skip]
fn started_for(request: &BackendSpawnRequest) -> StartedTree {
    let tree = ProcessTreeIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: request.work.owner_epoch, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: UNIX_EPOCH, last_verified_at: UNIX_EPOCH };
    StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), work: request.work.clone(), tree, selected_version: request.version.clone(), effective_policy_revision: request.policy.policy_revision, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: UNIX_EPOCH }
}

#[rustfmt::skip]
fn reviewed() -> wefton_transports::session_rpc::ReviewedCodexIdentity { wefton_transports::session_rpc::ReviewedCodexIdentity { binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", ..wefton_transports::session_rpc::reviewed_codex_identity() } }

#[rustfmt::skip]
fn test_execution(services: &Arc<ServiceHandles>, context: &wefton_feature_ports::commands::GlobalContext, state: &StateInputs, runner: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>) -> Result<wefton_cli::compose::ExecutionFactoryOutput, WeftonError> {
    let (mut inputs, receipts) = super::super::execution_inputs::create(services, context, state, runner)?;
    inputs.backend = Arc::new(Engine);
    Ok((inputs, receipts))
}

#[rustfmt::skip]
fn test_isolation(state: &StateInputs, execution: &wefton_execution_ports::compose::ExecutionInputs, services: &Arc<ServiceHandles>) -> Result<(), WeftonError> {
    let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    let probes = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(state.state.clone(), execution.clock.clone(), vec![(&reviewed()).into()]));
    let issuer = Arc::new(super::super::version_issuer::VersionIssuer::new(state.state.clone(), execution.clock.clone(), probes).with_test_reviewed(reviewed()));
    let resolver = super::super::current_policy::ScopedCurrentPolicy::new(state.state.clone(), host).with_admitted_identities(vec![(&reviewed()).into()]).with_issuer(issuer);
    let coordinator = Arc::new(wefton_isolation::launch::isolation_coordinator(execution.backend.clone(), state.state.clone(), services.clone(), services.clone(), services.clone(), services.clone(), services.clone()).with_current_policy(Arc::new(resolver)));
    bind_service(services, BoundService::Isolation(coordinator.clone()))?;
    bind_service(services, BoundService::Authorization(coordinator))
}

#[test]
fn researcher_launch_is_read_only() {
    planner_builds_requests_the_launch_accepts();
}

#[test]
pub(crate) fn planner_builds_requests_the_launch_accepts() {
    with_planned_policies(false, |_, _| {});
}

fn init_git_repo_with_commit(worktree: &std::path::Path) {
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(worktree)
            .status()
            .expect("git command runs");
        assert!(status.success(), "git {args:?} in {}", worktree.display());
    };
    if !worktree.join(".git").exists() {
        git(&["init", "-b", "main"]);
    }
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
}

#[rustfmt::skip]
pub(crate) fn with_planned_policies(include_reviewer: bool, mut inspect: impl FnMut(&wefton_contracts::platform_policy_records::EffectivePolicy, &std::path::Path)) {
    let root = wefton_testkit::InView::new(); let base = root.path().to_owned();
    let repo = base.join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(base.join("locks")).unwrap();
    // Full network needs a vendor-verified runtime, so the fixture
    // admits the signed floor release; the mode mapping below is what
    // these tests pin.
    let signed_sha = wefton_contracts::runtime_list::production_floor().unwrap().block("openai.codex").unwrap().row_by_version("0.163.0", "linux", "x86_64").unwrap().unwrap().executable.sha256.clone();
    std::fs::create_dir_all(base.join("runtimes")).unwrap();
    std::fs::write(base.join("runtimes").join("registry.json"), serde_json::json!({"version": 1, "runtimes": [{"id": "openai.codex", "state": "READY", "plugin_version": "0.163.0", "digest": signed_sha}]}).to_string()).unwrap();
    std::fs::write(base.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let engine_path = base.join("bwrap"); std::fs::write(&engine_path, b"").unwrap();
    let context = wefton_feature_ports::commands::GlobalContext { data_dir: base.clone(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: "linux".into() };
    let mut set = match wefton_cli::compose::compose(&super::super::n01_compose::factories_with(test_execution, test_isolation), &context, None) { Ok(set) => set, Err(error) => panic!("compose: {:?}", error.cause) };
    let handles = set.handles();
    let (state, filesystem) = { let inputs = set.state_inputs().unwrap(); (inputs.state.clone(), inputs.filesystem.clone()) };
    let project = "proj_11111111111111111111111111111111";
    let sandbox: Map = [("runtime".into(), text("bubblewrap")), ("executable".into(), text(engine_path.to_str().unwrap())), ("image".into(), text("name:tag")), ("network".into(), text("none"))].into_iter().collect();
    state.store().insert("projects", &InsertRecord { id: project.into(), fields: [("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), JsonValue::Object(sandbox))].into_iter().collect())), ("policyRevision".into(), num(1))].into_iter().collect() }).unwrap();
    let store = state.project_store(project).unwrap();
    store.insert("agents", &InsertRecord { id: "agent".into(), fields: [("projectId".into(), text(project)), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("modelId".into(), text("model")), ("effort".into(), text("high"))].into_iter().collect() }).unwrap();
    let mut scope = wefton_host_state::platform_scope::platform_scope(&base).unwrap(); let host = scope.clone(); scope.project_id = Some(project.into());
    let launch = LaunchScope { project_id: project.into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
    let work = WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), project_id: project.into(), agent_id: "agent".into(), run_id: "run".into(), session_id: "session".into(), turn_id: None, attempt_id: "attempt".into(), request_message_ids: if include_reviewer { vec!["msg-review".into()] } else { vec![] }, task_ids: if include_reviewer { vec!["task-review".into()] } else { vec![] }, runtime_id: "openai.codex".into(), mode: "foreground".into(), context_identity_ref: "ctx".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
    let binary = base.join("fake-codex"); std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let reviewed = reviewed();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    super::super::startup_probe::probe_scope(state.as_ref(), clock.as_ref(), &launch, &binary, "0.180.0", &[(&reviewed).into()]).unwrap();
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(state.clone(), clock.clone(), vec![(&reviewed).into()]));
    let issuer = Arc::new(super::super::version_issuer::VersionIssuer::new(state.clone(), clock.clone(), reader.clone()).with_test_reviewed(reviewed.clone()));
    let current = |issuer: &Arc<super::super::version_issuer::VersionIssuer>| super::super::current_policy::ScopedCurrentPolicy::new(state.clone(), host.clone()).with_admitted_identities(vec![(&reviewed).into()]).with_issuer(issuer.clone()).with_review_checks(wefton_review::review_isolation::review_isolation_checks(filesystem.clone(), Arc::new(MountInfo)));
    let planner = HostRetainedPlanner::new(state.clone(), clock.clone(), reader, issuer.clone(), current(&issuer), handles.clone(), Arc::new(wefton_artifacts::http_transfer::HttpAdapter));
    let process_owner = wefton_process::tree_supervision::native_tree_supervisor(false);
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let open = RuntimeOpenRequest { account_login_ref: None, retained_backend: None, prepared_windows_muse: None, scope: launch.clone(), runtime_id: "openai.codex".into(), mode: "app-server".into(), plugin_version: "0.180.0".into(), model: None, effort: None, write_access: RuntimeWriteAccess::Write, cwd: repo.clone(), deadline: TurnDeadline { expires_at: clock.deadline_after(Duration::from_secs(10)).unwrap(), cleanup_budget: Duration::from_secs(1) }, cancellation_ref: "session.run/run".into(), session_id: None, compact: false, };
    let process = process_owner.with_launch_cancellation(&open.cancellation_ref, cancelled.clone()).unwrap();
    let deadline = PlatformDeadline { operation_id: "op".into(), phase: "launch".into(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed };
    let need = RetainedLaunchNeed { work: &work, open: &open, deadline };
    let lease_request = planner.lease_request(&need).unwrap();
    assert_eq!(lease_request.lease.install_id, format!("host-{}", planner.probes.context(&launch, "openai.codex").unwrap().binary_hash.trim_start_matches("sha256:").to_ascii_lowercase()));
    let held = wefton_foundation::redact::held_value_registry(); let event = sanitize_audit_event("human:test", "lease", &JsonValue::Null, &JsonValue::Null, &JsonValue::Object([("outboxKey".into(), text("audit.obligation/6c65617365"))].into_iter().collect()), &held).unwrap();
    let obligations = vec![AuditObligation { key: "audit.obligation/6c65617365".into(), after_seq: 0, event }];
    let mut budget = AuditRelayBudget { max_clear_attempts: 3, max_rows: 10, max_steps: 20, max_elapsed: Duration::from_secs(5), rows_used: 0, steps_used: 0, cleared: 0, last_elapsed: Duration::ZERO };
    let barrier = base.join("locks/audit-obligations.lock"); let scope_id = format!("{project}/agent/run");
    let updates = planner.updates(&work.scope);
    let lease = request_retained_launch_lease(updates.as_ref(), &lease_request, work.clone(), LaunchCommitInputs { state: state.as_ref(), scope_id: &scope_id, obligations: &obligations, barrier: &barrier, project_id: project, held: &held, budget: &mut budget, elapsed: &|| Duration::ZERO }).unwrap();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> = Arc::new(lease.into_owned(state.clone()).unwrap());
    let set_role = |role: &str| { store.update("agents", "agent", None, &mut |row| { row.fields.insert("role".into(), text(role)); Ok(None) }).unwrap(); };
    for role in ["dispatcher", "leader"] {
        set_role(role);
        let error = planner.spawn_request(&need, owner.as_ref()).unwrap_err();
        assert_eq!(error.code, ErrorCode::PluginNotReady, "{role}: {error:?}");
        assert_eq!(error.details.get("reason"), Some(&text("current_policy_role_write_unconfirmed")));
    }
    let mut network_open = open.clone(); network_open.scope.mode = RuntimeWriteAccess::Read; network_open.write_access = RuntimeWriteAccess::Read;
    let network_need = RetainedLaunchNeed { work: &work, open: &network_open, deadline: need.deadline.clone() };
    // The dispatcher works in its pack folder (created by the session host before a launch).
    let pack = wefton_foundation::core_path_key::dispatch_pack_dir(&base, project, "agent"); std::fs::create_dir_all(&pack).unwrap();
    let mut dispatch_open = network_open.clone(); dispatch_open.cwd = pack.clone();
    let dispatch_need = RetainedLaunchNeed { work: &work, open: &dispatch_open, deadline: need.deadline.clone() };
    for (network, role, expected) in [("full", "dispatcher", wefton_contracts::platform_policy_records::NetworkMode::Full), ("allowlist", "dispatcher", wefton_contracts::platform_policy_records::NetworkMode::Allowlist), ("none", "dispatcher", wefton_contracts::platform_policy_records::NetworkMode::None), ("full", "worker", wefton_contracts::platform_policy_records::NetworkMode::Full), ("allowlist", "worker", wefton_contracts::platform_policy_records::NetworkMode::Allowlist), ("none", "worker", wefton_contracts::platform_policy_records::NetworkMode::None), ("full", "researcher", wefton_contracts::platform_policy_records::NetworkMode::Full), ("allowlist", "researcher", wefton_contracts::platform_policy_records::NetworkMode::Allowlist), ("none", "researcher", wefton_contracts::platform_policy_records::NetworkMode::None)] {
        state.store().update("projects", project, None, &mut |row| { let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else { panic!("policy") }; let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else { panic!("sandbox") }; sandbox.insert("network".into(), text(network)); row.fields.insert("policyRevision".into(), num(row.version + 1)); Ok(None) }).unwrap();
        set_role(role);
        let selected_need = match role { "worker" => &need, "dispatcher" => &dispatch_need, _ => &network_need };
        let policy = planner.spawn_request(selected_need, owner.as_ref()).unwrap().policy;
        assert_eq!(policy.network.mode, expected);
        if role == "dispatcher" { assert_eq!(policy.approved_root_identities, [pack.to_str().unwrap()], "the dispatcher's only root is its pack folder"); }
        inspect(&policy, &repo);
    }
    if include_reviewer {
    init_git_repo_with_commit(&repo);
    let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(state.clone(), project.into(), clock.clone(), Arc::new(wefton_process::worktree_git::GitRunAdapter));
    let review = wefton_review::review_copy::create_review_copy(&copies, &wefton_review::review_copy::CreateCopyRequest { data_dir: base.clone(), worktree: repo.clone(), task_id: "task-review".into(), reviewer_agent_id: "agent".into(), report_revision: 3, max_bytes: 1024 * 1024 }).unwrap();
    let source = &review.isolation.source_identity;
    let attached = JsonValue::Object([("reviewerAgentId".into(), text("agent")), ("reportRevision".into(), num(3)), ("dir".into(), text(review.dir.to_str().unwrap())), ("rootDir".into(), text(review.root_dir.to_str().unwrap())), ("tmpDir".into(), text(review.tmp_dir.to_str().unwrap())), ("isolation".into(), JsonValue::Object([("source".into(), text(repo.to_str().unwrap())), ("sourceIdentity".into(), text(&format!("{}:{}", source.device, source.inode)))].into_iter().collect()))].into_iter().collect());
    store.insert("tasks", &InsertRecord { id: "task-review".into(), fields: [("projectId".into(), text(project)), ("reviewerAgentId".into(), text("agent")), ("reviewRequestMessageId".into(), text("msg-review")), ("reportRevision".into(), num(3)), ("reviewCopy".into(), attached)].into_iter().collect() }).unwrap();
    let body = JsonValue::Object([("kind".into(), text("review_request")), ("taskId".into(), text("task-review")), ("reportRevision".into(), num(3))].into_iter().collect());
    store.insert("messages", &InsertRecord { id: "msg-review".into(), fields: [("project_id".into(), text(project)), ("message_id".into(), text("msg-review")), ("to".into(), text("agent")), ("type".into(), text("QUESTION")), ("task_id".into(), text("task-review")), ("body".into(), body)].into_iter().collect() }).unwrap();
    set_role("reviewer");
    let mut review_open = open.clone(); review_open.cwd = review.dir.clone();
    let review_need = RetainedLaunchNeed { work: &work, open: &review_open, deadline: need.deadline.clone() };
    for (network, expected) in [("full", wefton_contracts::platform_policy_records::NetworkMode::Full), ("allowlist", wefton_contracts::platform_policy_records::NetworkMode::Allowlist), ("none", wefton_contracts::platform_policy_records::NetworkMode::None)] {
        state.store().update("projects", project, None, &mut |row| { let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else { panic!("policy") }; let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else { panic!("sandbox") }; sandbox.insert("network".into(), text(network)); row.fields.insert("policyRevision".into(), num(row.version + 1)); Ok(None) }).unwrap();
        let review_policy = planner.spawn_request(&review_need, owner.as_ref()).unwrap().policy;
        assert_eq!(review_policy.network.mode, expected);
        inspect(&review_policy, &repo);
    }
    drop(updates); wefton_cli::compose::close_service_set(&mut set, &PlatformDeadline { operation_id: "close".into(), phase: "close".into(), remaining_ms: 5000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed }).unwrap();
    return;
    }
    state.store().update("projects", project, None, &mut |row| { let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else { panic!("policy") }; let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else { panic!("sandbox") }; sandbox.insert("network".into(), text("none")); row.fields.insert("policyRevision".into(), num(row.version + 1)); Ok(None) }).unwrap();
    set_role("reviewer");
    let copy = base.join("review-copy"); std::fs::create_dir(&copy).unwrap();
    let mut copy_open = open.clone(); copy_open.cwd = copy;
    let copy_need = RetainedLaunchNeed { work: &work, open: &copy_open, deadline: need.deadline.clone() };
    let error = planner.spawn_request(&copy_need, owner.as_ref()).unwrap_err();
    assert!(matches!(error.code, ErrorCode::PluginNotReady | ErrorCode::Conflict));
    set_role("researcher");
    let error = planner.spawn_request(&need, owner.as_ref()).unwrap_err();
    assert_eq!(error.details.get("reason"), Some(&text("current_policy_role_write_unconfirmed")));
    let stale_tree = base.join("stale-tree"); std::fs::create_dir(&stale_tree).unwrap();
    store.update("agents", "agent", None, &mut |row| { row.fields.insert("worktree".into(), text(stale_tree.to_str().unwrap())); Ok(None) }).unwrap();
    let mut researcher_open = open.clone(); researcher_open.scope.mode = RuntimeWriteAccess::Read; researcher_open.write_access = RuntimeWriteAccess::Read;
    let researcher_need = RetainedLaunchNeed { work: &work, open: &researcher_open, deadline: need.deadline.clone() };
    let researcher = planner.spawn_request(&researcher_need, owner.as_ref()).unwrap();
    assert_eq!(researcher.policy.work_access, "ro");
    let hosts = wefton_isolation_rules::mount_plan::HostMaskInputs { user_homes: &[], data_dir: "/data-unused", login_dirs: &[], host_login_dir: None };
    let mounts = wefton_isolation_rules::mount_plan::compute_mounts(&researcher.policy, "researcher", &hosts).unwrap();
    assert!(mounts.iter().any(|mount| mount.target == "/work" && mount.source == repo.to_str().unwrap() && matches!(mount.access, wefton_contracts::isolation_plan::MountAccess::ReadOnly)));
    store.update("agents", "agent", None, &mut |row| { row.fields.remove("worktree"); Ok(None) }).unwrap();
    set_role("reviewer");
    let mut read_open = open.clone(); read_open.scope.mode = RuntimeWriteAccess::Read; read_open.write_access = RuntimeWriteAccess::Read;
    let read_need = RetainedLaunchNeed { work: &work, open: &read_open, deadline: need.deadline.clone() };
    assert!(planner.spawn_request(&read_need, owner.as_ref()).is_err());
    set_role("worker");
    let request = planner.spawn_request(&need, owner.as_ref()).unwrap();
    // The launch carries what the one start core chose: the spawn
    // request copies the open pair verbatim.
    assert_eq!(request.model, open.model);
    assert_eq!(request.effort, open.effort);
    let mut named = open.clone();
    named.model = wefton_contracts::wire_model::WireModelId::resolve("meta.muse", &[], Some("muse-ember-1.1"));
    named.effort = Some("low".into());
    let named_need = RetainedLaunchNeed {
        work: &work,
        open: &named,
        deadline: need.deadline.clone(),
    };
    let named_request = planner.spawn_request(&named_need, owner.as_ref()).unwrap();
    assert_eq!(
        named_request.model.as_deref(),
        Some("muse-ember-1.1"),
        "the chosen model reaches the outer spawn"
    );
    assert_eq!(
        named_request.effort.as_deref(),
        Some("low"),
        "the chosen effort reaches the outer spawn"
    );

    assert!(request.policy.request_id.is_empty());
    assert!(request.request_id.starts_with("spawn:"));
    let agents = Arc::new(wefton_host_state::agent_codex::AgentCodexOwner::new(state.clone(), base.clone()).unwrap());
    let authorization = wefton_isolation_backends::runtime_authorization::RuntimeAuthorizationOwner::new_retained(
        handles.clone(), owner.clone(), agents, filesystem.clone(), Arc::new(NoSignInCatalog),
        "openai.codex".into(), "app-server".into(),
    ).unwrap();
    let profile_owner = super::super::retained_plan::codex_profile(request.profile_ref.clone(), request.argv_template_ref.clone(), "native-catalog:openai.codex:app-server:settings".into()).unwrap();
    let profile = profile_owner.acquire_profile(&request).unwrap();
    let executable = TestExecutable(LinuxExecutableValues { bubblewrap_host_executable: engine_path.clone(), runtime_guest_executable: "/opt/wefton/codex".into(), runtime_executable_identity: "fixture".into(), installation_mounts: vec![] });
    let admitted = authorization.acquire_authorized_values(&request, profile.as_ref() as &dyn AdmittedLinuxProfile, &executable).expect("planner request is authorized");
    assert!(admitted.revalidate(&request).is_ok());
    drop(admitted);
    let factory = super::super::n01_process::BubblewrapFactory::new(state.clone(), filesystem.clone(), handles.clone());
    let absent_signal = factory.bind(&request, owner.clone(), Arc::new(process_owner)).err().unwrap();
    assert_eq!(absent_signal.details["reason"], text("cancellation_reference_invalid"));
    let backend = factory.bind(&request, owner.clone(), process.clone()).expect("the real planner's request is accepted by the real bind");
    let refused = |mutate: &dyn Fn(&mut BackendSpawnRequest)| { let mut changed = request.clone(); mutate(&mut changed); factory.bind(&changed, owner.clone(), process.clone()).is_err() };
    assert!(refused(&|r| r.profile_ref.push('x')), "profile_ref"); assert!(refused(&|r| r.argv_template_ref.push('x')), "argv_template_ref");
    assert!(refused(&|r| r.work.session_id.push('x')), "work"); assert!(refused(&|r| r.lease.lease_id.push('x')), "lease_id");
    assert!(refused(&|r| r.policy.policy_revision += 1), "policy_revision");
    let binding = RetainedRuntimeBinding::new_scoped(backend.clone(), request.clone(), started_for(&request), process.clone());
    assert!(Arc::ptr_eq(binding.process().unwrap(), &process));
    let mut opening = open.clone(); opening.retained_backend = Some(binding.clone());
    assert!(super::super::native_runtime_router::guest_request(&opening).is_ok());
    for role in ["dispatcher", "reviewer", "researcher", "leader"] {
        let mut forged = request.clone(); forged.policy.role = role.into();
        opening.retained_backend = Some(RetainedRuntimeBinding::new_scoped(backend.clone(), forged, started_for(&request), process.clone()));
        assert!(super::super::native_runtime_router::guest_request(&opening).is_err());
    }
    assert!(resume_accepts(&binding, &open, "0.180.0"));
    let mut other = open.clone(); other.scope.session_id.push('x'); assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut other = open.clone(); other.plugin_version = "0.0.1".into(); assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut other = open.clone(); other.write_access = RuntimeWriteAccess::Read; other.scope.mode = RuntimeWriteAccess::Read; assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut other = open.clone(); other.cancellation_ref.push('x'); assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut other = open.clone(); other.model = wefton_contracts::wire_model::WireModelId::resolve("openai.codex", &[], Some("other-model")); assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut other = open.clone(); other.effort = Some("low".into()); assert!(!resume_accepts(&binding, &other, "0.180.0"));
    let mut short = started_for(&request); short.stdio_refs.pop(); assert!(!resume_accepts(&RetainedRuntimeBinding::new(backend, request.clone(), short), &open, "0.180.0"));
    cancelled.store(true, std::sync::atomic::Ordering::Release);
    let error = factory.bind(&request, owner.clone(), process.clone()).err().unwrap();
    assert_eq!(error.details["reason"], text("retained_bind_cancelled"));
    let scoped = wefton_process::tree_supervision::native_tree_supervisor(false)
        .with_launch_cancellation(&open.cancellation_ref, Arc::new(std::sync::atomic::AtomicBool::new(false))).unwrap();
    std::fs::remove_file(&engine_path).unwrap();
    let error = factory.bind(&request, owner, scoped).err().unwrap();
    assert_eq!(error.details["reason"], text("retained_bind_executable"));
    assert!(error.message.contains(engine_path.to_str().unwrap()), "{error:?}");
    assert!(error.message.contains("os error 2"), "{error:?}");
    drop(updates); wefton_cli::compose::close_service_set(&mut set, &PlatformDeadline { operation_id: "close".into(), phase: "close".into(), remaining_ms: 5000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed }).unwrap();
}

/// A stale private copy (Muse, Grok, Copilot) is retried
/// with the holder's present bytes like way A, never held for the
/// person at once; anything else keeps `sign_in_required`.
#[test]
fn stale_private_copy_retries_fresh_like_way_a() {
    for runtime in ["openai.codex", "meta.muse", "xai.grok", "github.copilot"] {
        assert!(
            super::sign_in_retries_fresh(runtime),
            "{runtime} retries with a fresh copy"
        );
    }
    for runtime in ["google.agy", "pi.pi", "made.up"] {
        assert!(
            !super::sign_in_retries_fresh(runtime),
            "{runtime} keeps sign_in_required"
        );
    }
}

include!("retained_plan_profile_tests.rs");
