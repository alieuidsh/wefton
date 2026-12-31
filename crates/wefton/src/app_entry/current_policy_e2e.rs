use super::*;
use std::time::UNIX_EPOCH;
#[cfg(target_os = "linux")]
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_policy_records::*;
#[cfg(target_os = "linux")]
use wefton_contracts::platform_records::*;
#[cfg(target_os = "linux")]
use wefton_contracts::platform_tree_records::WorkIdentity;
#[cfg(target_os = "linux")]
use wefton_feature_ports::updates::{NativeLaunchCommit, UpdateService};
#[cfg(target_os = "linux")]
use wefton_state_ports::store::AuditObligation;
use wefton_state_ports::store::{InsertRecord, StatePorts};

type Map = std::collections::BTreeMap<String, JsonValue>;
fn text(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}
fn num(v: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(v))
}
#[rustfmt::skip]
pub(super) fn lease_fields(l: &InstallationLease) -> Map {
    let scope: Map = [("os".into(), text(&l.scope.os)), ("user_identity".into(), text(&l.scope.user_identity)), ("data_dir_identity".into(), text(&l.scope.data_dir_identity)), ("project_id".into(), text(l.scope.project_id.as_deref().unwrap()))].into_iter().collect();
    let lease: Map = [("interface_revision".into(), text(&l.interface_revision)), ("schema_version".into(), num(l.schema_version.into())), ("request_id".into(), text(&l.request_id)), ("scope".into(), JsonValue::Object(scope)), ("reason_code".into(), text(&l.reason_code)), ("lease_id".into(), text(&l.lease_id)), ("runtime_id".into(), text(&l.runtime_id)), ("install_id".into(), text(&l.install_id)), ("version_identity_ref".into(), text(&l.version_identity_ref)), ("purpose".into(), text("run_use")), ("owner_identity".into(), text(&l.owner_identity)), ("owner_epoch".into(), num(l.owner_epoch)), ("fencing_revision".into(), num(l.fencing_revision)), ("expires_at_utc".into(), num(l.expires_at_utc.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64)), ("operation_id".into(), text(&l.operation_id))].into_iter().collect();
    [("record_version".into(), num(1)), ("high_water_fence".into(), num(l.fencing_revision)), ("leases".into(), JsonValue::Array(vec![JsonValue::Object(lease)]))].into_iter().collect()
}
/// Like the real grant, a fake one lands the lease in its own write before
/// the fence, and takes it back when the fence fails.
fn land_fake_grant(
    state: &std::sync::Arc<dyn StatePorts>,
    project: &str,
    group: &str,
    fields: Map,
) -> Result<(), WeftonError> {
    state.project_store(project)?.insert(
        "native-leases",
        &InsertRecord {
            id: group.into(),
            fields,
        },
    )?;
    Ok(())
}

fn ungrant_fake_grant(state: &std::sync::Arc<dyn StatePorts>, project: &str, group: &str) {
    if let Ok(store) = state.project_store(project) {
        let _ = store.delete("native-leases", group, None);
    }
}

#[cfg(target_os = "linux")]
struct Updates {
    state: std::sync::Arc<dyn StatePorts>,
}
#[cfg(target_os = "linux")]
impl UpdateService for Updates {
    fn select_version(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
        unreachable!()
    }
    fn stage(
        &self,
        _: &LaunchVersionIdentity,
    ) -> Result<wefton_feature_ports::updates::StagedVersion, WeftonError> {
        unreachable!()
    }
    fn lease(&self, _: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
        unreachable!()
    }
    fn lease_for_launch(
        &self,
        r: &LeaseRequest,
        commit: &mut dyn NativeLaunchCommit,
    ) -> Result<LeaseResult, WeftonError> {
        let group = format!("{}--{}", r.lease.runtime_id, r.lease.install_id);
        let project = r.scope.project_id.clone().unwrap_or_default();
        land_fake_grant(&self.state, &project, &group, lease_fields(&r.lease))?;
        if let Err(error) = commit.commit_run_use(&group, Some(1), &lease_fields(&r.lease)) {
            ungrant_fake_grant(&self.state, &project, &group);
            return Err(error);
        }
        Ok(LeaseResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: LeaseStatus::Granted,
            lease: Some(r.lease.clone()),
            owner_ref: None,
            operation_ref: None,
        })
    }
}
#[test]
#[cfg(target_os = "linux")]
fn real_retained_owner_resolves_policy() {
    retained_owner_resolves_policy(false);
}

#[test]
#[cfg(target_os = "linux")]
fn sr_rp_05_retained_issuance_refuses_below_current_minimum() {
    retained_owner_resolves_policy(true);
}

#[cfg(target_os = "linux")]
#[rustfmt::skip]
fn retained_owner_resolves_policy(below_minimum: bool) {
    use wefton_feature_ports::compose::{service_graph_with_profile, service_handles, ServiceGraphProfile};
    use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
    use wefton_sessions::session_command::launch_commit::{LaunchCommitInputs, request_retained_launch_lease};
    let root = tempfile::tempdir().unwrap(); let repo = root.path().join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(root.path().join("locks")).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext { data_dir: root.path().into(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: "linux".into() };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap(); let handles = Arc::new(service_handles(&graph));
    let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let project = "proj_11111111111111111111111111111111";
    let sandbox = JsonValue::Object([("network".into(), text("none"))].into_iter().collect());
    inputs.state.store().insert("projects", &InsertRecord { id: project.into(), fields: [("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect())), ("policyRevision".into(), num(1))].into_iter().collect() }).unwrap();
    let store = inputs.state.project_store(project).unwrap();
    store.insert("agents", &InsertRecord { id: "agent".into(), fields: [("projectId".into(), text(project)), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("modelId".into(), text("model")), ("effort".into(), text("high"))].into_iter().collect() }).unwrap();
    let mut scope = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap(); let host = scope.clone(); scope.project_id = Some(project.into());
    let launch = LaunchScope { project_id: project.into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Write };
    let work = WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), project_id: project.into(), agent_id: "agent".into(), run_id: "run".into(), session_id: "session".into(), turn_id: None, attempt_id: "attempt".into(), request_message_ids: vec![], task_ids: vec![], runtime_id: "openai.codex".into(), mode: "foreground".into(), context_identity_ref: "ctx".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
    let binary = root.path().join("fake-codex");
    let executable: &[u8] = if below_minimum { b"#!/bin/sh\necho 0.162.0\n" } else { b"#!/bin/sh\necho 0.163.0\n" };
    std::fs::write(&binary, executable).unwrap();
    let reviewed = wefton_transports::session_rpc::ReviewedCodexIdentity { runtime_version: if below_minimum { "0.162.0" } else { "0.163.0" }, binary_hash: if below_minimum { "4e816ca64db7832dd2201318f77882509cf9e4834c2b26800a3bee0b88c6c890" } else { "c776cb703c505ed3a404bb27368379ba5020abf5dc8851791be3eab2ac232ae7" }, ..wefton_transports::session_rpc::reviewed_codex_identity() };
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let probe = super::super::startup_probe::probe_scope(inputs.state.as_ref(), clock.as_ref(), &launch, &binary, reviewed.runtime_version, &[(&reviewed).into()]).unwrap();
    let expiry = UNIX_EPOCH + Duration::from_secs(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 600);
    let lease = InstallationLease { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), lease_id: "lease".into(), runtime_id: "openai.codex".into(), install_id: "install".into(), version_identity_ref: probe.evidence_ref, purpose: LeasePurpose::RunUse, owner_identity: "session-owner".into(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: expiry, operation_id: "op".into() };
    let deadline = PlatformDeadline { operation_id: "op".into(), phase: "launch".into(), remaining_ms: 10000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed };
    let request = LeaseRequest { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), operation: LeaseOperation::Acquire, lease, expected_fencing_revision: 0, expected_install_generation: None, work_identity_ref: Some("work".into()), tree_identity_ref: Some("tree".into()), deadline: deadline.clone() };
    let held = wefton_foundation::redact::held_value_registry(); let event = sanitize_audit_event("human:test", "lease", &JsonValue::Null, &JsonValue::Null, &JsonValue::Object([("outboxKey".into(), text("audit.obligation/6c65617365"))].into_iter().collect()), &held).unwrap();
    let obligations = vec![AuditObligation { key: "audit.obligation/6c65617365".into(), after_seq: 0, event }];
    let mut budget = AuditRelayBudget { max_clear_attempts: 3, max_rows: 10, max_steps: 20, max_elapsed: Duration::from_secs(5), rows_used: 0, steps_used: 0, cleared: 0, last_elapsed: Duration::ZERO };
    let barrier = root.path().join("locks/audit-obligations.lock"); let scope_id = format!("{project}/agent/run");
    let mut stale = work.clone(); stale.task_ids.push("stale".into());
    let error = match request_retained_launch_lease(&Updates { state: inputs.state.clone() }, &request, stale, LaunchCommitInputs { state: inputs.state.as_ref(), scope_id: &scope_id, obligations: &obligations, barrier: &barrier, project_id: project, held: &held, budget: &mut budget, elapsed: &|| Duration::ZERO }) { Ok(_) => panic!("stale work accepted"), Err(error) => error };
    assert_eq!(error.code, ErrorCode::StaleEpoch); assert!(store.get("native-leases", "openai.codex--install").unwrap().is_none());
    let owner = request_retained_launch_lease(&Updates { state: inputs.state.clone() }, &request, work, LaunchCommitInputs { state: inputs.state.as_ref(), scope_id: &scope_id, obligations: &obligations, barrier: &barrier, project_id: project, held: &held, budget: &mut budget, elapsed: &|| Duration::ZERO }).unwrap().into_owned(inputs.state.clone()).unwrap();
    assert_eq!(wefton_feature_ports::isolation::RetainedLaunchOwner::work_ref(&owner), Some("work"));
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(inputs.state.clone(), clock.clone(), vec![(&reviewed).into()]));
    let issuer = Arc::new(super::super::version_issuer::VersionIssuer::new(inputs.state.clone(), clock, reader).with_test_reviewed(reviewed.clone()));
    if below_minimum {
        let resolver = ScopedCurrentPolicy::new(inputs.state.clone(), host).with_admitted_identities(vec![(&reviewed).into()]).with_issuer(issuer);
        let error = resolver.current_retained(&scope, &launch, &owner, &deadline).unwrap_err();
        assert_eq!(error.details.get("reason"), Some(&text("runtime_version_downgrade")), "retained issuance must enforce the current minimum: {error:?}");
        assert!(error.message.contains("below the reviewed minimum 0.163.0"), "{error:?}");
        assert!(error.message.contains("低於已審核的最低版本 0.163.0"), "{error:?}");
        assert_eq!(error.details.get("field"), Some(&text("version")));
        return;
    }
    let issued = issuer.issue_retained(&scope, &launch, &owner, &deadline).unwrap();
    let resolver = ScopedCurrentPolicy::new(inputs.state.clone(), host).with_admitted_identities(vec![(&reviewed).into()]).with_issuer(issuer.clone());
    resolver.verify_retained_version(&scope, &launch, &owner, &deadline, &issued.version, &issued.lease).unwrap();
    let mut wrong_version = issued.version.clone(); wrong_version.canonical_executable_identity.push_str("-wrong");
    assert!(resolver.verify_retained_version(&scope, &launch, &owner, &deadline, &wrong_version, &issued.lease).is_err());
    let login = root.path().join("logins/codex/auth.json");
    std::fs::create_dir_all(login.parent().unwrap()).unwrap();
    std::fs::write(&login, "fake credential").unwrap();
    let document = serde_json::json!({"codexSignInFile": login});
    std::fs::write(root.path().join("context.json"), document.to_string()).unwrap();
    let policy = resolver.current_retained(&scope, &launch, &owner, &deadline).unwrap();
    assert_eq!(policy.actor_ref, "agent:agent"); assert_eq!(policy.install_identity, "install"); assert_eq!(policy.work_access, "rw");
    assert_eq!(policy.sign_in_store_access_ref, login.to_str().unwrap());
    let outside = root.path().join("outside-auth"); std::fs::write(&outside, "fake").unwrap();
    std::fs::write(root.path().join("context.json"), serde_json::json!({"codexSignInFile": outside}).to_string()).unwrap();
    let error = resolver.current_retained(&scope, &launch, &owner, &deadline).unwrap_err();
    assert_eq!(error.details.get("reason"), Some(&text("current_policy_sign_in_outside_logins")));
    std::fs::write(root.path().join("context.json"), document.to_string()).unwrap();
    assert_eq!(policy.version_evidence.as_ref().unwrap().evidence_ref, request.lease.version_identity_ref);
    issuer.revalidate(&issued, &scope, &launch, &owner, &deadline).unwrap();
    use wefton_contracts::runtime_list::{admissions::{LocalAdmission, LocalKind, VendorEvidence}, resolve::{resolve_launch, Target}};
    let local_binary = root.path().join("fake-new-codex");
    std::fs::write(&local_binary, b"#!/bin/sh\necho 0.171.0\n").unwrap();
    use sha2::Digest as _;
    let local_hash = wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(std::fs::read(&local_binary).unwrap()));
    let floor_identity = wefton_transports::session_rpc::ReviewedCodexIdentity { binary_hash: "c776cb703c505ed3a404bb27368379ba5020abf5dc8851791be3eab2ac232ae7", ..wefton_transports::session_rpc::reviewed_codex_identity() };
    let floor = super::super::runtime_test_support::floor_for(&[floor_identity]);
    let record = LocalAdmission { runtime_id: "openai.codex".into(), version: "0.171.0".into(), os: "linux".into(), arch: "x86_64".into(), admission: LocalKind::LocalVerified, executable_sha256: local_hash.clone(), helpers: vec![], protocol_id: "openai.codex.app-server.v2".into(), contract_digest: "sha256:test".into(), vendor_evidence: Some(VendorEvidence { kind: "npm-registry-signature".into(), package: "@openai/codex".into(), npm_platform_version: "0.171.0-linux-x64".into(), integrity: "sha512-test".into(), keyid: "test".into(), signature: "test".into() }), data_dir_identity: scope.data_dir_identity.clone(), machine_id: Some("test-machine".into()), actor: "human:test".into(), confirmed_warning: None, snapshot: None, admitted_at: "2026-01-01T00:00:00Z".into() };
    let target = Target { runtime_id: "openai.codex", os: "linux", arch: "x86_64" };
    let local = resolve_launch(&floor, &[record], &[], &scope.data_dir_identity, Some("test-machine"), &target, &local_hash, &|_| true).unwrap();
    let local_identity = wefton_transports::runtime_identity::identity_from_resolved(&local);
    let clock = Arc::new(wefton_process::clock::NativeClock);
    super::super::startup_probe::probe_scope(inputs.state.as_ref(), clock.as_ref(), &launch, &local_binary, "0.171.0", std::slice::from_ref(&wefton_transports::runtime_identity::RuntimeIdentity::from(&local_identity))).unwrap();
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(inputs.state.clone(), clock.clone(), vec![wefton_transports::runtime_identity::RuntimeIdentity::from(&local_identity)]));
    let local_issuer = super::super::version_issuer::VersionIssuer::new(inputs.state.clone(), clock, reader).with_admitted(local_identity);
    let local_issued = local_issuer.issue_retained(&scope, &launch, &owner, &deadline).unwrap();
    assert_eq!(local_issued.version.selected_version, "0.171.0");
    local_issuer.revalidate(&local_issued, &scope, &launch, &owner, &deadline).unwrap();
    std::fs::write(&local_binary, b"changed").unwrap();
    assert!(local_issuer.revalidate(&local_issued, &scope, &launch, &owner, &deadline).is_err());
    assert!(local_issuer.issue_retained(&scope, &launch, &owner, &deadline).is_err());
    let mut other = launch.clone(); other.session_id = "other".into(); assert!(resolver.current_retained(&scope, &other, &owner, &deadline).is_err());
}
#[test]
#[cfg(target_os = "linux")]
#[rustfmt::skip]
fn bubblewrap_policy_withholds_legacy_credential_reference() {
    use wefton_feature_ports::compose::{service_graph_with_profile, service_handles, ServiceGraphProfile};
    use wefton_sessions::session_command::launch_commit::{LaunchCommitInputs, request_retained_launch_lease};
    use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
    use wefton_state_ports::store::{AuditObligation, InsertRecord};
    let root = tempfile::tempdir().unwrap(); let repo = root.path().join("repo"); std::fs::create_dir(&repo).unwrap(); std::fs::create_dir(root.path().join("locks")).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext { data_dir: root.path().into(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: "linux".into() };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap(); let handles = Arc::new(service_handles(&graph));
    let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let project = "proj_22222222222222222222222222222222";
    let sandbox = JsonValue::Object([("network".into(), text("none")), ("runtime".into(), text("bubblewrap"))].into_iter().collect());
    inputs.state.store().insert("projects", &InsertRecord { id: project.into(), fields: [("repo".into(), text(repo.to_str().unwrap())), ("policy".into(), JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect())), ("policyRevision".into(), num(1))].into_iter().collect() }).unwrap();
    let store = inputs.state.project_store(project).unwrap();
    store.insert("agents", &InsertRecord { id: "agent".into(), fields: [("projectId".into(), text(project)), ("runtimePluginId".into(), text("openai.codex")), ("role".into(), text("worker")), ("modelId".into(), text("model")), ("effort".into(), text("high"))].into_iter().collect() }).unwrap();
    let mut scope = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap(); let host = scope.clone(); scope.project_id = Some(project.into());
    let launch = LaunchScope { project_id: project.into(), agent_id: "agent".into(), session_id: "session".into(), mode: RuntimeWriteAccess::Read };
    let work = WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), project_id: project.into(), agent_id: "agent".into(), run_id: "run".into(), session_id: "session".into(), turn_id: None, attempt_id: "attempt".into(), request_message_ids: vec![], task_ids: vec![], runtime_id: "openai.codex".into(), mode: "foreground".into(), context_identity_ref: "ctx".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
    let binary = root.path().join("fake-codex"); std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let reviewed = wefton_transports::session_rpc::ReviewedCodexIdentity { binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183", ..wefton_transports::session_rpc::reviewed_codex_identity() };
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let probe = super::super::startup_probe::probe_scope(inputs.state.as_ref(), clock.as_ref(), &launch, &binary, "0.180.0", &[(&reviewed).into()]).unwrap();
    let expiry = UNIX_EPOCH + Duration::from_secs(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 600);
    let lease = InstallationLease { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), lease_id: "lease".into(), runtime_id: "openai.codex".into(), install_id: "install".into(), version_identity_ref: probe.evidence_ref, purpose: LeasePurpose::RunUse, owner_identity: "session-owner".into(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: expiry, operation_id: "op".into() };
    let deadline = PlatformDeadline { operation_id: "op".into(), phase: "launch".into(), remaining_ms: 10000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed };
    let request = LeaseRequest { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req".into(), scope: scope.clone(), reason_code: "run".into(), operation: LeaseOperation::Acquire, lease, expected_fencing_revision: 0, expected_install_generation: None, work_identity_ref: Some("work".into()), tree_identity_ref: Some("tree".into()), deadline: deadline.clone() };
    let held = wefton_foundation::redact::held_value_registry(); let event = sanitize_audit_event("human:test", "lease", &JsonValue::Null, &JsonValue::Null, &JsonValue::Object([("outboxKey".into(), text("audit.obligation/6c65617365"))].into_iter().collect()), &held).unwrap();
    let obligations = vec![AuditObligation { key: "audit.obligation/6c65617365".into(), after_seq: 0, event }];
    let mut budget = AuditRelayBudget { max_clear_attempts: 3, max_rows: 10, max_steps: 20, max_elapsed: Duration::from_secs(5), rows_used: 0, steps_used: 0, cleared: 0, last_elapsed: Duration::ZERO };
    let owner = request_retained_launch_lease(&Updates { state: inputs.state.clone() }, &request, work, LaunchCommitInputs { state: inputs.state.as_ref(), scope_id: &format!("{project}/agent/run"), obligations: &obligations, barrier: &root.path().join("locks/audit-obligations.lock"), project_id: project, held: &held, budget: &mut budget, elapsed: &|| Duration::ZERO }).unwrap().into_owned(inputs.state.clone()).unwrap();
    let reader = Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(inputs.state.clone(), clock.clone(), vec![(&reviewed).into()]));
    let issuer = Arc::new(super::super::version_issuer::VersionIssuer::new(inputs.state.clone(), clock, reader).with_test_reviewed(reviewed.clone()));
    let resolver = ScopedCurrentPolicy::new(inputs.state.clone(), host).with_admitted_identities(vec![(&reviewed).into()]).with_issuer(issuer);
    let login = root.path().join("logins/codex/auth.json");
    std::fs::create_dir_all(login.parent().unwrap()).unwrap();
    std::fs::write(&login, "fake credential").unwrap();
    std::fs::write(root.path().join("context.json"), serde_json::json!({"codexSignInFile": login}).to_string()).unwrap();
    let policy = resolver.current_retained(&scope, &launch, &owner, &deadline).unwrap();
    assert!(policy.sign_in_store_access_ref.is_empty(), "Bubblewrap must not publish the legacy credential reference");
    let outside = root.path().join("outside-auth"); std::fs::write(&outside, "fake").unwrap();
    std::fs::write(root.path().join("context.json"), serde_json::json!({"codexSignInFile": outside}).to_string()).unwrap();
    let invalid = resolver.current_retained(&scope, &launch, &owner, &deadline).unwrap();
    assert!(invalid.sign_in_store_access_ref.is_empty(), "Bubblewrap must not publish the legacy credential reference");
}

#[derive(Clone, Copy)]
struct FrozenClock(std::time::SystemTime);

impl wefton_execution_ports::clock::ClockPort for FrozenClock {
    fn now(&self) -> std::time::SystemTime {
        self.0
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "frozen clock cannot reconcile".into(),
            details: Default::default(),
        })
    }
}

struct SameSecondLaunch {
    launch: wefton_execution_ports::transport::LaunchScope,
    work: wefton_contracts::platform_tree_records::WorkIdentity,
    owner: std::sync::Arc<dyn wefton_feature_ports::isolation::RetainedLaunchOwner>,
}

fn fixture_unsupported(what: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: format!("fixture engine cannot {what}"),
        details: Default::default(),
    }
}

/// Backend stub for the authorize path: these tests prove the current policy
/// binding, never backend behavior, so probe reports Supported and spawn is
/// unreachable (the authorize entry never starts a process).
struct AuthorizeEngine;

impl wefton_execution_ports::isolation_backend::IsolationBackend for AuthorizeEngine {
    fn engine_command(
        &self,
        _: &[String],
        _: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(fixture_unsupported("run engine commands"))
    }
    fn probe(
        &self,
        r: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(wefton_contracts::platform_records::BackendProbeResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: wefton_contracts::platform_records::BackendProbeStatus::Supported,
            backend_id: "fixture".into(),
            observed_integration: None,
            os_version: None,
            interactive_session:
                wefton_contracts::platform_records::InteractiveSessionStatus::Absent,
            capabilities: Vec::new(),
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }
    fn spawn(
        &self,
        _: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        unreachable!("authorize never starts a process")
    }
    fn network_apply(
        &self,
        _: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fixture_unsupported("apply network"))
    }
    fn exec_bounded(
        &self,
        _: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fixture_unsupported("exec bounded"))
    }
}

/// Assembles the retained spawn request exactly as the production planner
/// (`HostRetainedPlanner::plan_spawn`) does: issued version/lease plus the
/// current retained policy.
fn authorize_request(
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    lease: &wefton_contracts::platform_policy_records::InstallationLease,
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    scope: &wefton_contracts::platform_records::PlatformScope,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> wefton_contracts::platform_records::BackendSpawnRequest {
    let attempt = format!("{}/{}", work.run_id, work.attempt_id);
    wefton_contracts::platform_records::BackendSpawnRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("spawn:{attempt}:{}", lease.lease_id),
        scope: scope.clone(),
        reason_code: "session_retained_launch".into(),
        work: work.clone(),
        parent_tree: None,
        version: version.clone(),
        lease: lease.clone(),
        policy: policy.clone(),
        profile_ref: "profile-fixture".into(),
        runtime_id: work.runtime_id.clone(),
        mode: "app-server".into(),
        argv_template_ref: "argv-fixture".into(),
        transient_input_ref: format!("retained-stdio:{attempt}"),
        deadline: deadline.clone(),
        cancel_ref: "test-cancel".into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

/// The installed coordinator over the test state with the real policy
/// resolver: `authorize_launch_retained` is the production entry the
/// `session run` bind path calls.
fn authorize_coordinator(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    resolver: ScopedCurrentPolicy,
) -> wefton_isolation::launch::IsolationCoordinator {
    wefton_isolation::launch::isolation_coordinator(
        std::sync::Arc::new(AuthorizeEngine),
        state.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
    )
    .with_current_policy(std::sync::Arc::new(resolver))
}

fn insert_probe_row(
    store: &dyn wefton_state_ports::store::StorePort,
    id: &str,
    agent_id: &str,
    binary: &std::path::Path,
    binary_hash: &str,
    schema_hash: &str,
    observed_at: std::time::SystemTime,
) {
    use wefton_state_ports::store::InsertRecord;
    let nanos = |time: std::time::SystemTime| {
        time.duration_since(UNIX_EPOCH)
            .expect("probe time after epoch")
            .as_nanos()
            .to_string()
    };
    let expires_at = observed_at + std::time::Duration::from_secs(86_400);
    let binary_text = binary.to_str().expect("binary path is utf-8").to_owned();
    let fields: Map = [
        ("runtime", "openai.codex"),
        ("runtimeVersion", "0.180.0"),
        ("os", std::env::consts::OS),
        ("binaryHash", binary_hash),
        ("binaryPath", &binary_text),
        ("schemaHash", schema_hash),
        ("observedAtNanos", &nanos(observed_at)),
        ("expiresAtNanos", &nanos(expires_at)),
        ("agentId", agent_id),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), text(value)))
    .collect();
    store
        .insert(
            "runtime-probes",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("probe row inserts");
}

/// Two first launches for different agents in the same wall-clock second.
/// Regression test for the pilot collision where the second launch failed
/// with `version_binding_changed`: probe selection used the global latest
/// row, so one agent's fresh probe row invalidated the other's binding.
#[test]
fn same_second_first_launches_keep_per_agent_binding() {
    use std::time::Duration;
    use wefton_execution_ports::transport::{
        LaunchScope, RuntimeWriteAccess, ScopedRuntimeProbeInputPort,
    };
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    use wefton_state_ports::store::InsertRecord;

    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(root.path().join("locks")).unwrap();
    let context = GlobalContext {
        data_dir: root.path().into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = std::sync::Arc::new(service_handles(&graph));
    let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let project = "proj_33333333333333333333333333333333";
    inputs
        .state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("repo".into(), text(repo.to_str().unwrap())),
                    (
                        "policy".into(),
                        JsonValue::Object(
                            [(
                                "sandbox".into(),
                                JsonValue::Object(
                                    [("network".into(), text("none"))].into_iter().collect(),
                                ),
                            )]
                            .into_iter()
                            .collect(),
                        ),
                    ),
                    ("policyRevision".into(), num(1)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let store = inputs.state.project_store(project).unwrap();
    // Linux `current_retained` resolves the sign-in file for non-bubblewrap
    // sandboxes; the authorize path needs it on every launch.
    let login = root.path().join("logins/codex/auth.json");
    std::fs::create_dir_all(login.parent().unwrap()).unwrap();
    std::fs::write(&login, "fake credential").unwrap();
    std::fs::write(
        root.path().join("context.json"),
        serde_json::json!({"codexSignInFile": login}).to_string(),
    )
    .unwrap();
    for agent in ["agent-a", "agent-b"] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: agent.into(),
                    fields: [
                        ("projectId".into(), text(project)),
                        ("runtimePluginId".into(), text("openai.codex")),
                        ("role".into(), text("worker")),
                        ("modelId".into(), text("model")),
                        ("effort".into(), text("high")),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
    }
    let mut scope = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap();
    let host = scope.clone();
    scope.project_id = Some(project.into());
    let binary = root.path().join("fake-codex");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let canonical = std::fs::canonicalize(&binary).unwrap();
    let reviewed = wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    };
    // Frozen inside one wall-clock second: both first launches observe the
    // same second, 300 ms apart, and verify 500 ms later still in it.
    let wall = std::time::SystemTime::now();
    let second = UNIX_EPOCH
        + std::time::Duration::from_secs(
            wall.duration_since(UNIX_EPOCH)
                .expect("wall clock")
                .as_secs(),
        );
    let observed_a = second + std::time::Duration::from_millis(100);
    let observed_b = second + std::time::Duration::from_millis(400);
    let frozen = FrozenClock(second + std::time::Duration::from_millis(900));
    let clock = std::sync::Arc::new(frozen);
    insert_probe_row(
        store,
        "probe-first-a",
        "agent-a",
        &canonical,
        reviewed.binary_hash,
        reviewed.schema_hash,
        observed_a,
    );
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "op".into(),
        phase: "launch".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    let expiry = second + std::time::Duration::from_secs(600);
    struct CommitUpdates {
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    }
    impl wefton_feature_ports::updates::UpdateService for CommitUpdates {
        fn select_version(
            &self,
            _: &str,
        ) -> Result<
            wefton_contracts::platform_policy_records::VersionSelectionResult,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn stage(
            &self,
            _: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        ) -> Result<
            wefton_feature_ports::updates::StagedVersion,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn lease(
            &self,
            _: &wefton_contracts::platform_policy_records::LeaseRequest,
        ) -> Result<
            wefton_contracts::platform_policy_records::LeaseResult,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn lease_for_launch(
            &self,
            r: &wefton_contracts::platform_policy_records::LeaseRequest,
            commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
        ) -> Result<
            wefton_contracts::platform_policy_records::LeaseResult,
            wefton_foundation::core_error::WeftonError,
        > {
            let group = format!("{}--{}", r.lease.runtime_id, r.lease.install_id);
            let project = r.scope.project_id.clone().unwrap_or_default();
            land_fake_grant(&self.state, &project, &group, lease_fields(&r.lease))?;
            if let Err(error) = commit.commit_run_use(&group, Some(1), &lease_fields(&r.lease)) {
                ungrant_fake_grant(&self.state, &project, &group);
                return Err(error);
            }
            Ok(wefton_contracts::platform_policy_records::LeaseResult {
                interface_revision: r.interface_revision.clone(),
                schema_version: r.schema_version,
                request_id: r.request_id.clone(),
                scope: r.scope.clone(),
                reason_code: r.reason_code.clone(),
                status: wefton_contracts::platform_policy_records::LeaseStatus::Granted,
                lease: Some(r.lease.clone()),
                owner_ref: None,
                operation_ref: None,
            })
        }
    }
    use wefton_sessions::session_command::launch_commit::{
        LaunchCommitInputs, request_retained_launch_lease,
    };
    use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
    use wefton_state_ports::store::AuditObligation;
    let mut launches = Vec::new();
    for (agent, session, run) in [
        ("agent-a", "session-a", "run-a"),
        ("agent-b", "session-b", "run-b"),
    ] {
        let launch = LaunchScope {
            project_id: project.into(),
            agent_id: agent.into(),
            session_id: session.into(),
            mode: RuntimeWriteAccess::Write,
        };
        let work = wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{agent}"),
            scope: scope.clone(),
            reason_code: "run".into(),
            project_id: project.into(),
            agent_id: agent.into(),
            run_id: run.into(),
            session_id: session.into(),
            turn_id: None,
            attempt_id: format!("attempt-{agent}"),
            request_message_ids: vec![],
            task_ids: vec![],
            runtime_id: "openai.codex".into(),
            mode: "foreground".into(),
            context_identity_ref: "ctx".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        wefton_sessions::sessions::recovery_identity::claim_work(&work, store).unwrap();
        let lease = wefton_contracts::platform_policy_records::InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("lease-req:{run}/attempt-{agent}"),
            scope: scope.clone(),
            reason_code: "run".into(),
            lease_id: format!("lease-{agent}"),
            runtime_id: "openai.codex".into(),
            install_id: format!("install-{agent}"),
            version_identity_ref: format!("probe-first-{}", &agent[6..]),
            purpose: wefton_contracts::platform_policy_records::LeasePurpose::RunUse,
            owner_identity: "session-owner".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: expiry,
            operation_id: "op".into(),
        };
        let request = wefton_contracts::platform_policy_records::LeaseRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("lease-acquire:{run}/attempt-{agent}"),
            scope: scope.clone(),
            reason_code: "run".into(),
            operation: wefton_contracts::platform_policy_records::LeaseOperation::Acquire,
            lease,
            expected_fencing_revision: 0,
            expected_install_generation: None,
            work_identity_ref: Some(format!("work:{run}/attempt-{agent}")),
            tree_identity_ref: Some(format!("tree:{run}/attempt-{agent}")),
            deadline: deadline.clone(),
        };
        let held = wefton_foundation::redact::held_value_registry();
        let opaque = format!("session.lease/{project}/{session}/");
        let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
        let obligation_key = format!("audit.obligation/{encoded}");
        let event = sanitize_audit_event(
            "human:test",
            "lease",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Object(
                [("outboxKey".into(), text(&obligation_key))]
                    .into_iter()
                    .collect(),
            ),
            &held,
        )
        .unwrap();
        let obligations = vec![AuditObligation {
            key: obligation_key,
            after_seq: 0,
            event,
        }];
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 10,
            max_steps: 20,
            max_elapsed: Duration::from_secs(5),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let barrier = root.path().join("locks/audit-obligations.lock");
        let scope_id = format!("{project}/{agent}/{run}");
        let owner = request_retained_launch_lease(
            &CommitUpdates {
                state: inputs.state.clone(),
            },
            &request,
            work.clone(),
            LaunchCommitInputs {
                state: inputs.state.as_ref(),
                scope_id: &scope_id,
                obligations: &obligations,
                barrier: &barrier,
                project_id: project,
                held: &held,
                budget: &mut budget,
                elapsed: &|| Duration::ZERO,
            },
        )
        .unwrap()
        .into_owned(inputs.state.clone())
        .unwrap();
        launches.push(SameSecondLaunch {
            launch,
            work,
            owner: std::sync::Arc::new(owner),
        });
    }
    let probe_hash = reviewed.binary_hash;
    let probe_schema = reviewed.schema_hash;
    let reader = std::sync::Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(
        inputs.state.clone(),
        clock.clone(),
        vec![(&reviewed).into()],
    ));
    let issuer = std::sync::Arc::new(
        super::super::version_issuer::VersionIssuer::new(
            inputs.state.clone(),
            clock.clone(),
            reader.clone(),
        )
        .with_test_reviewed(reviewed.clone()),
    );
    let resolver = ScopedCurrentPolicy::new(inputs.state.clone(), host.clone())
        .with_admitted_identities(vec![(&reviewed).into()])
        .with_issuer(issuer.clone());
    // First launch binds while only its own probe row exists.
    let issued_a = issuer
        .issue_retained(
            &scope,
            &launches[0].launch,
            launches[0].owner.as_ref(),
            &deadline,
        )
        .unwrap();
    assert_eq!(issued_a.evidence.evidence_ref, "probe-first-a");
    // The second agent's first launch lands in the same second.
    insert_probe_row(
        store,
        "probe-first-b",
        "agent-b",
        &canonical,
        probe_hash,
        probe_schema,
        observed_b,
    );
    let issued_b = issuer
        .issue_retained(
            &scope,
            &launches[1].launch,
            launches[1].owner.as_ref(),
            &deadline,
        )
        .unwrap();
    assert_eq!(issued_b.evidence.evidence_ref, "probe-first-b");
    // The losing field on the base is the probe evidence binding: the global
    // latest row (agent-b's) must not replace agent-a's evidence_ref.
    let context_a = reader.context(&launches[0].launch, "openai.codex").unwrap();
    assert_eq!(
        context_a.evidence_ref, "probe-first-a",
        "same-second launch of another agent must not steal this launch's probe binding"
    );
    // Both first launches authorize through the production retained entry:
    // the installed `session run` bind path calls
    // `IsolationCoordinator::authorize_launch_retained`, which re-verifies
    // the issued version/lease binding through this resolver.
    let mut policies = Vec::new();
    for entry in &launches {
        policies.push(
            resolver
                .current_retained(&scope, &entry.launch, entry.owner.as_ref(), &deadline)
                .unwrap(),
        );
    }
    let coordinator = authorize_coordinator(&inputs.state, &handles, resolver);
    for ((entry, issued), policy) in launches.iter().zip([&issued_a, &issued_b]).zip(&policies) {
        let request = authorize_request(
            &entry.work,
            &issued.version,
            &issued.lease,
            policy,
            &scope,
            &deadline,
        );
        let decision =
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator,
                &request,
                entry.owner.as_ref(),
            )
            .unwrap();
        assert_eq!(
            decision.status,
            PolicyDecisionStatus::Authorized,
            "same-second first launch authorizes: {}",
            entry.launch.agent_id
        );
    }
    // Sequential launches 25 s later (the pilot workaround): the clock
    // advances past the collision second and both agents relaunch, issuing
    // and authorizing again through the production entry.
    let clock25 = std::sync::Arc::new(FrozenClock(second + Duration::from_secs(25)));
    let issuer25 = std::sync::Arc::new(
        super::super::version_issuer::VersionIssuer::new(
            inputs.state.clone(),
            clock25.clone(),
            std::sync::Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(
                inputs.state.clone(),
                clock25,
                vec![(&reviewed).into()],
            )),
        )
        .with_test_reviewed(reviewed.clone()),
    );
    let resolver25 = ScopedCurrentPolicy::new(inputs.state.clone(), host.clone())
        .with_admitted_identities(vec![(&reviewed).into()])
        .with_issuer(issuer25.clone());
    let mut relaunched = Vec::new();
    for entry in &launches {
        let issued = issuer25
            .issue_retained(&scope, &entry.launch, entry.owner.as_ref(), &deadline)
            .unwrap();
        let policy = resolver25
            .current_retained(&scope, &entry.launch, entry.owner.as_ref(), &deadline)
            .unwrap();
        relaunched.push((issued, policy));
    }
    let coordinator25 = authorize_coordinator(&inputs.state, &handles, resolver25);
    for (entry, (issued, policy)) in launches.iter().zip(&relaunched) {
        let request = authorize_request(
            &entry.work,
            &issued.version,
            &issued.lease,
            policy,
            &scope,
            &deadline,
        );
        let decision =
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator25,
                &request,
                entry.owner.as_ref(),
            )
            .unwrap();
        assert_eq!(
            decision.status,
            PolicyDecisionStatus::Authorized,
            "relaunch 25 s later authorizes: {}",
            entry.launch.agent_id
        );
    }
    // Concurrent launches for the same agent and lease: the bound session
    // authorizes while a simultaneous attempt for another session with the
    // same agent and lease stays refused (no double-bind).
    let mut other_work = launches[0].work.clone();
    other_work.session_id = "session-other".into();
    let bound = authorize_request(
        &launches[0].work,
        &issued_a.version,
        &issued_a.lease,
        &policies[0],
        &scope,
        &deadline,
    );
    let other = authorize_request(
        &other_work,
        &issued_a.version,
        &issued_a.lease,
        &policies[0],
        &scope,
        &deadline,
    );
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|thread| {
        let bound_handle = thread.spawn(|| {
            barrier.wait();
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator,
                &bound,
                launches[0].owner.as_ref(),
            )
        });
        let other_handle = thread.spawn(|| {
            barrier.wait();
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator,
                &other,
                launches[0].owner.as_ref(),
            )
        });
        let decision = bound_handle.join().unwrap().unwrap();
        assert_eq!(
            decision.status,
            PolicyDecisionStatus::Authorized,
            "the bound session authorizes under concurrency"
        );
        let error = other_handle
            .join()
            .unwrap()
            .expect_err("same agent and lease on another session must stay refused");
        assert_eq!(
            error.details.get("reason"),
            Some(&text("retained_binding_unconfirmed")),
            "concurrent double-bind stays refused: {error:?}"
        );
    });
    // The same bound session authorizing twice concurrently stays green:
    // the refusal above is the lease binding, not the concurrency.
    let pair = bound.clone();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|thread| {
        let first = thread.spawn(|| {
            barrier.wait();
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator,
                &pair,
                launches[0].owner.as_ref(),
            )
        });
        let second = thread.spawn(|| {
            barrier.wait();
            wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
                &coordinator,
                &pair,
                launches[0].owner.as_ref(),
            )
        });
        for authorized in [first.join().unwrap(), second.join().unwrap()] {
            assert_eq!(
                authorized.unwrap().status,
                PolicyDecisionStatus::Authorized,
                "concurrent authorize of the bound session stays green"
            );
        }
    });
    // A genuinely rotated binding still refuses through the entry: a newer
    // probe row for the same agent and executable invalidates the bound
    // evidence, so authorizing the pre-rotation bundle fails closed.
    insert_probe_row(
        store,
        "probe-first-a2",
        "agent-a",
        &canonical,
        reviewed.binary_hash,
        reviewed.schema_hash,
        second + Duration::from_millis(500),
    );
    let stale = authorize_request(
        &launches[0].work,
        &issued_a.version,
        &issued_a.lease,
        &policies[0],
        &scope,
        &deadline,
    );
    let error = wefton_feature_ports::isolation::IsolationService::authorize_launch_retained(
        &coordinator,
        &stale,
        launches[0].owner.as_ref(),
    )
    .expect_err("rotated evidence must refuse through the entry");
    assert!(
        binding_changed(&error),
        "rotated evidence must refuse with version_binding_changed: {error:?}"
    );
}

/// Production-path lease commit shared by the rotation fixtures: the lease
/// request travels the real `request_retained_launch_lease` handoff
/// (claim fence, audit obligations, field validation) with a merging update
/// service, so the returned owner is bound exactly as in production.
struct LeaseCommitUpdates {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

impl wefton_feature_ports::updates::UpdateService for LeaseCommitUpdates {
    fn select_version(
        &self,
        _: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn stage(
        &self,
        _: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<
        wefton_feature_ports::updates::StagedVersion,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn lease(
        &self,
        _: &wefton_contracts::platform_policy_records::LeaseRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn lease_for_launch(
        &self,
        r: &wefton_contracts::platform_policy_records::LeaseRequest,
        commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let key = format!("{}--{}", r.lease.runtime_id, r.lease.install_id);
        let project = r
            .scope
            .project_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .expect("lease scope carries the project");
        let store = self
            .state
            .project_store(project)
            .expect("project store reads");
        let (version, mut leases, mut high, generation) =
            match store.get("native-leases", &key).expect("lease group reads") {
                Some(record) => {
                    let high = match record.fields.get("high_water_fence") {
                        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
                        _ => panic!("lease group carries a high-water fence"),
                    };
                    let leases = match record.fields.get("leases") {
                        Some(JsonValue::Array(rows)) => rows.clone(),
                        _ => panic!("lease group carries leases"),
                    };
                    let generation = match record.fields.get("install_generation") {
                        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
                        None => 0,
                        _ => panic!("lease group carries an install generation"),
                    };
                    (Some(record.version), leases, high, generation)
                }
                None => (None, Vec::new(), 0, 0),
            };
        leases.retain(|row| {
            !matches!(row, JsonValue::Object(row) if row.get("lease_id") == Some(&text(&r.lease.lease_id)))
        });
        let JsonValue::Array(fresh) = lease_fields(&r.lease)
            .get("leases")
            .expect("fresh lease encodes")
            .clone()
        else {
            panic!("fresh lease encodes");
        };
        leases.extend(fresh);
        high = high.max(r.lease.fencing_revision);
        let fields: Map = [
            ("record_version".into(), num(1)),
            ("high_water_fence".into(), num(high)),
            ("install_generation".into(), num(generation)),
            ("leases".into(), JsonValue::Array(leases)),
        ]
        .into_iter()
        .collect();
        // Like the real grant, the fake lands the merged lease itself before
        // the fence.
        match version {
            None => {
                store
                    .insert(
                        "native-leases",
                        &InsertRecord {
                            id: key.clone(),
                            fields: fields.clone(),
                        },
                    )
                    .expect("lease lands");
            }
            Some(expected) => {
                store
                    .update("native-leases", &key, Some(expected), &mut |row| {
                        row.fields = fields.clone();
                        Ok(Some(row.clone()))
                    })
                    .expect("lease lands");
            }
        }
        commit
            .commit_run_use(&key, version.map(|v| v + 1), &fields)
            .expect("lease commits");
        Ok(wefton_contracts::platform_policy_records::LeaseResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: wefton_contracts::platform_policy_records::LeaseStatus::Granted,
            lease: Some(r.lease.clone()),
            owner_ref: None,
            operation_ref: None,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_lease(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    root: &std::path::Path,
    scope: &wefton_contracts::platform_records::PlatformScope,
    work: wefton_contracts::platform_tree_records::WorkIdentity,
    lease: wefton_contracts::platform_policy_records::InstallationLease,
    tag: &str,
) -> std::sync::Arc<dyn wefton_feature_ports::isolation::RetainedLaunchOwner> {
    use std::time::Duration;
    use wefton_sessions::session_command::launch_commit::{
        LaunchCommitInputs, request_retained_launch_lease,
    };
    use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
    use wefton_state_ports::store::AuditObligation;
    let project = scope
        .project_id
        .as_deref()
        .expect("scope carries the project");
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "op".into(),
        phase: "launch".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    let request = wefton_contracts::platform_policy_records::LeaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("lease-acquire:{}/{tag}", work.run_id),
        scope: scope.clone(),
        reason_code: "run".into(),
        operation: wefton_contracts::platform_policy_records::LeaseOperation::Acquire,
        lease,
        expected_fencing_revision: 0,
        expected_install_generation: None,
        work_identity_ref: Some(format!("work:{}/{tag}", work.run_id)),
        tree_identity_ref: Some(format!("tree:{}/{tag}", work.run_id)),
        deadline: deadline.clone(),
    };
    let held = wefton_foundation::redact::held_value_registry();
    let opaque = format!("session.lease/{project}/{}/{tag}", work.session_id);
    let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
    let obligation_key = format!("audit.obligation/{encoded}");
    let event = sanitize_audit_event(
        "human:test",
        "lease",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(
            [("outboxKey".into(), text(&obligation_key))]
                .into_iter()
                .collect(),
        ),
        &held,
    )
    .expect("obligation event sanitizes");
    let obligations = vec![AuditObligation {
        key: obligation_key,
        after_seq: 0,
        event,
    }];
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 10,
        max_steps: 20,
        max_elapsed: Duration::from_secs(5),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let barrier = root.join("locks/audit-obligations.lock");
    let scope_id = format!("{}/{}/{}", work.project_id, work.agent_id, work.run_id);
    std::sync::Arc::new(
        request_retained_launch_lease(
            &LeaseCommitUpdates {
                state: state.clone(),
            },
            &request,
            work,
            LaunchCommitInputs {
                state: state.as_ref(),
                scope_id: &scope_id,
                obligations: &obligations,
                barrier: &barrier,
                project_id: project,
                held: &held,
                budget: &mut budget,
                elapsed: &|| Duration::ZERO,
            },
        )
        .expect("lease commits through the production handoff")
        .into_owned(state.clone())
        .expect("owner binds to the committed lease"),
    )
}

struct RotationFixture {
    _root: tempfile::TempDir,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    host: wefton_contracts::platform_records::PlatformScope,
    scope: wefton_contracts::platform_records::PlatformScope,
    launch: wefton_execution_ports::transport::LaunchScope,
    owner: std::sync::Arc<dyn wefton_feature_ports::isolation::RetainedLaunchOwner>,
    lease: wefton_contracts::platform_policy_records::InstallationLease,
    issued: super::super::version_issuer::IssuedVersion,
    reader: std::sync::Arc<super::super::scoped_probe_inputs::ScopedReader>,
    issuer: std::sync::Arc<super::super::version_issuer::VersionIssuer>,
    deadline: wefton_contracts::platform_records::PlatformDeadline,
    binary: std::path::PathBuf,
    canonical: std::path::PathBuf,
    binary_hash: String,
    schema_hash: String,
    second: std::time::SystemTime,
}

/// One agent, one probe row, one committed lease, one issued version: the
/// control state before a rotation is applied between issue and verify.
fn rotation_fixture() -> RotationFixture {
    use std::time::Duration;
    use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    use wefton_state_ports::store::InsertRecord;
    let root = tempfile::tempdir().expect("fixture root");
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo).expect("repo dir");
    std::fs::create_dir(root.path().join("locks")).expect("locks dir");
    let context = GlobalContext {
        data_dir: root.path().into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).expect("service graph");
    let handles = std::sync::Arc::new(service_handles(&graph));
    let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).expect("state");
    let project = "proj_44444444444444444444444444444444";
    inputs
        .state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("repo".into(), text(repo.to_str().expect("repo utf-8"))),
                    (
                        "policy".into(),
                        JsonValue::Object(
                            [(
                                "sandbox".into(),
                                JsonValue::Object(
                                    [("network".into(), text("none"))].into_iter().collect(),
                                ),
                            )]
                            .into_iter()
                            .collect(),
                        ),
                    ),
                    ("policyRevision".into(), num(1)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("project inserts");
    let store = inputs.state.project_store(project).expect("project store");
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent-a".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("role".into(), text("worker")),
                    ("modelId".into(), text("model")),
                    ("effort".into(), text("high")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("agent inserts");
    let mut scope = wefton_host_state::platform_scope::platform_scope(root.path()).expect("scope");
    let host = scope.clone();
    scope.project_id = Some(project.into());
    let binary = root.path().join("fake-codex");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").expect("fake binary");
    let canonical = std::fs::canonicalize(&binary).expect("canonical binary");
    let reviewed = wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    };
    let binary_hash = reviewed.binary_hash.to_owned();
    let schema_hash = reviewed.schema_hash.to_owned();
    let wall = std::time::SystemTime::now();
    let second = UNIX_EPOCH
        + Duration::from_secs(
            wall.duration_since(UNIX_EPOCH)
                .expect("wall clock")
                .as_secs(),
        );
    let frozen = FrozenClock(second + Duration::from_millis(900));
    let clock = std::sync::Arc::new(frozen);
    insert_probe_row(
        store,
        "probe-rot-a",
        "agent-a",
        &canonical,
        &binary_hash,
        &schema_hash,
        second + Duration::from_millis(100),
    );
    let launch = LaunchScope {
        project_id: project.into(),
        agent_id: "agent-a".into(),
        session_id: "session-a".into(),
        mode: RuntimeWriteAccess::Write,
    };
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-a".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        project_id: project.into(),
        agent_id: "agent-a".into(),
        run_id: "run-a".into(),
        session_id: "session-a".into(),
        turn_id: None,
        attempt_id: "attempt-a".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "openai.codex".into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).expect("claim");
    let lease = wefton_contracts::platform_policy_records::InstallationLease {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "lease-req:run-a".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        lease_id: "lease-rot-a".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install-rot-a".into(),
        version_identity_ref: "probe-rot-a".into(),
        purpose: wefton_contracts::platform_policy_records::LeasePurpose::RunUse,
        owner_identity: "session-owner".into(),
        owner_epoch: 1,
        fencing_revision: 1,
        expires_at_utc: second + Duration::from_secs(600),
        operation_id: "op".into(),
    };
    let owner = commit_lease(
        &inputs.state,
        root.path(),
        &scope,
        work,
        lease.clone(),
        "first",
    );
    let reader = std::sync::Arc::new(super::super::scoped_probe_inputs::ScopedReader::new(
        inputs.state.clone(),
        clock.clone(),
        vec![(&reviewed).into()],
    ));
    let issuer = std::sync::Arc::new(
        super::super::version_issuer::VersionIssuer::new(
            inputs.state.clone(),
            clock.clone(),
            reader.clone(),
        )
        .with_test_reviewed(reviewed),
    );
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "op".into(),
        phase: "launch".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    let issued = issuer
        .issue_retained(&scope, &launch, owner.as_ref(), &deadline)
        .expect("fixture issues");
    assert_eq!(issued.evidence.evidence_ref, "probe-rot-a");
    RotationFixture {
        _root: root,
        state: inputs.state.clone(),
        host,
        scope,
        launch,
        owner,
        lease,
        issued,
        reader,
        issuer,
        deadline,
        binary,
        canonical,
        binary_hash,
        schema_hash,
        second,
    }
}

fn binding_changed(error: &wefton_foundation::core_error::WeftonError) -> bool {
    error.details.get("reason") == Some(&text("version_binding_changed"))
}

/// A changed executable (same bytes, new file identity, fresh probe row for
/// the same launch) must still refuse with `version_binding_changed`, keyed on
/// `version.canonical_executable_identity`.
#[test]
fn rotated_executable_still_refuses_binding_changed() {
    use std::time::Duration;
    use wefton_execution_ports::transport::ScopedRuntimeProbeInputPort;
    let fixture = rotation_fixture();
    let resolver = ScopedCurrentPolicy::new(fixture.state.clone(), fixture.host.clone())
        .with_issuer(fixture.issuer.clone());
    resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.issued.lease,
        )
        .expect("control verifies before rotation");
    let binary2 = fixture.binary.with_extension("rot2");
    std::fs::write(&binary2, b"#!/bin/sh\necho 0.180.0\n").expect("rotated binary");
    let canonical2 = std::fs::canonicalize(&binary2).expect("canonical rotated binary");
    let store = fixture
        .state
        .project_store(fixture.scope.project_id.as_deref().expect("project"))
        .expect("project store");
    insert_probe_row(
        store,
        "probe-rot-a2",
        "agent-a",
        &canonical2,
        &fixture.binary_hash,
        &fixture.schema_hash,
        fixture.second + Duration::from_millis(200),
    );
    let error = resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.issued.lease,
        )
        .expect_err("rotated executable must refuse");
    assert!(
        binding_changed(&error),
        "rotated executable must refuse with version_binding_changed: {error:?}"
    );
    let current = fixture
        .reader
        .context(&fixture.launch, "openai.codex")
        .expect("current probe resolves");
    assert_eq!(
        current.binary_path, canonical2,
        "the re-issue observes the rotated executable"
    );
    assert_eq!(
        fixture.issued.version.canonical_executable_identity,
        fixture.canonical.to_str().expect("utf-8"),
        "the bound version pins the original executable identity"
    );
}

/// A changed lease (same request, extended expiry) for the same launch must
/// still refuse with `version_binding_changed`, keyed on the lease.
#[test]
fn rotated_lease_still_refuses_binding_changed() {
    let mut fixture = rotation_fixture();
    let resolver = ScopedCurrentPolicy::new(fixture.state.clone(), fixture.host.clone())
        .with_issuer(fixture.issuer.clone());
    resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.issued.lease,
        )
        .expect("control verifies before rotation");
    let mut rotated = fixture.lease.clone();
    rotated.expires_at_utc += std::time::Duration::from_secs(1);
    assert_eq!(rotated.request_id, fixture.lease.request_id);
    assert_eq!(rotated.fencing_revision, fixture.lease.fencing_revision);
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-a".into(),
        scope: fixture.scope.clone(),
        reason_code: "run".into(),
        project_id: fixture
            .scope
            .project_id
            .as_deref()
            .expect("project")
            .to_owned(),
        agent_id: "agent-a".into(),
        run_id: "run-a".into(),
        session_id: "session-a".into(),
        turn_id: None,
        attempt_id: "attempt-a".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "openai.codex".into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let owner1 = commit_lease(
        &fixture.state,
        fixture._root.path(),
        &fixture.scope,
        work,
        rotated.clone(),
        "retry",
    );
    let reissued = fixture
        .issuer
        .issue_retained(
            &fixture.scope,
            &fixture.launch,
            owner1.as_ref(),
            &fixture.deadline,
        )
        .expect("re-issue after lease rotation");
    assert_eq!(
        reissued.version, fixture.issued.version,
        "only the lease rotated; the version binding is unchanged"
    );
    fixture.owner = owner1;
    let error = resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.lease,
        )
        .expect_err("rotated lease must refuse");
    assert!(
        binding_changed(&error),
        "rotated lease must refuse with version_binding_changed: {error:?}"
    );
}

/// A changed evidence row (new probe for the same launch and executable) must
/// still refuse with `version_binding_changed`, keyed on the evidence binding.
#[test]
fn rotated_evidence_still_refuses_binding_changed() {
    use std::time::Duration;
    use wefton_execution_ports::transport::ScopedRuntimeProbeInputPort;
    let fixture = rotation_fixture();
    let resolver = ScopedCurrentPolicy::new(fixture.state.clone(), fixture.host.clone())
        .with_issuer(fixture.issuer.clone());
    resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.issued.lease,
        )
        .expect("control verifies before rotation");
    let store = fixture
        .state
        .project_store(fixture.scope.project_id.as_deref().expect("project"))
        .expect("project store");
    insert_probe_row(
        store,
        "probe-rot-a2",
        "agent-a",
        &fixture.canonical,
        &fixture.binary_hash,
        &fixture.schema_hash,
        fixture.second + Duration::from_millis(300),
    );
    let error = resolver
        .verify_retained_version(
            &fixture.scope,
            &fixture.launch,
            fixture.owner.as_ref(),
            &fixture.deadline,
            &fixture.issued.version,
            &fixture.issued.lease,
        )
        .expect_err("rotated evidence must refuse");
    assert!(
        binding_changed(&error),
        "rotated evidence must refuse with version_binding_changed: {error:?}"
    );
    let current = fixture
        .reader
        .context(&fixture.launch, "openai.codex")
        .expect("current probe resolves");
    assert_eq!(current.evidence_ref, "probe-rot-a2");
    assert_eq!(current.binary_path, fixture.canonical);
    assert_eq!(
        fixture.issued.version.verification_record_ref, "probe-rot-a",
        "the bound version pins the original evidence"
    );
}
