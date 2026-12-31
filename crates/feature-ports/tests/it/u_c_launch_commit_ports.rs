#[allow(dead_code)]
#[path = "u_n01_graph_owner_support/mod.rs"]
mod graph_fixtures;

fn open_with_other_slots(
    graph: &mut graph_fixtures::ServiceGraph,
    slot: graph_fixtures::ServiceSlot,
) {
    let handles = graph_fixtures::service_handles(graph);
    assert!(
        wefton_feature_ports::compose::bound_service(&handles, slot.clone()).is_ok(),
        "target slot must be bound"
    );
    let owner = graph_fixtures::owner();
    for (candidate, service) in graph_fixtures::bindings(&owner) {
        if candidate != slot {
            graph_fixtures::bind_service(&handles, service).unwrap();
        }
    }
    graph_fixtures::open_service_graph(graph, &graph_fixtures::deadline()).unwrap();
}

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records as policy;
use wefton_contracts::platform_records as platform;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_feature_ports::compose::{BoundService, bind_service, service_graph, service_handles};
use wefton_feature_ports::updates::{NativeLaunchCommit, StagedVersion, UpdateService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type ResultOf<T> = Result<T, WeftonError>;

fn scope() -> platform::PlatformScope {
    platform::PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: Some("project".into()),
    }
}
fn identity() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "r".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "launch".into(),
        project_id: "project".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "runtime".into(),
        mode: "run".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}
fn request() -> policy::LeaseRequest {
    policy::LeaseRequest {
        interface_revision: "r".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "launch".into(),
        operation: policy::LeaseOperation::Acquire,
        lease: policy::InstallationLease {
            interface_revision: "r".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "launch".into(),
            lease_id: "lease".into(),
            runtime_id: "runtime".into(),
            install_id: "install".into(),
            version_identity_ref: "version".into(),
            purpose: policy::LeasePurpose::RunUse,
            owner_identity: "owner".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::UNIX_EPOCH,
            operation_id: "operation".into(),
        },
        expected_fencing_revision: 1,
        expected_install_generation: None,
        work_identity_ref: Some("work".into()),
        tree_identity_ref: None,
        deadline: platform::PlatformDeadline {
            operation_id: "operation".into(),
            phase: "launch".into(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: platform::ClockEvidence::Verified,
        },
    }
}
fn refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "recorded refusal".into(),
        details: BTreeMap::new(),
    }
}
struct Capability {
    identity: WorkIdentity,
    identity_calls: Cell<usize>,
    commits: usize,
}
impl NativeLaunchCommit for Capability {
    fn identity(&self) -> &WorkIdentity {
        self.identity_calls
            .set(self.identity_calls.get().checked_add(1).unwrap());
        &self.identity
    }
    fn commit_run_use(
        &mut self,
        _group_id: &str,
        _expected_version: Option<u64>,
        _fields: &BTreeMap<String, JsonValue>,
    ) -> ResultOf<()> {
        self.commits = self.commits.checked_add(1).unwrap();
        Ok(())
    }
}
fn capability() -> Capability {
    Capability {
        identity: identity(),
        identity_calls: Cell::new(0),
        commits: 0,
    }
}
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<(usize, usize, usize)>>,
}
impl UpdateService for Recorder {
    fn select_version(&self, _runtime_id: &str) -> ResultOf<policy::VersionSelectionResult> {
        Err(refusal())
    }
    fn stage(&self, _version: &policy::LaunchVersionIdentity) -> ResultOf<StagedVersion> {
        Err(refusal())
    }
    fn lease(&self, _request: &policy::LeaseRequest) -> ResultOf<policy::LeaseResult> {
        Err(refusal())
    }
    fn lease_for_launch(
        &self,
        request: &policy::LeaseRequest,
        commit: &mut dyn NativeLaunchCommit,
    ) -> ResultOf<policy::LeaseResult> {
        self.seen.lock().unwrap().push((
            request as *const _ as usize,
            commit as *const dyn NativeLaunchCommit as *const () as usize,
            commit.identity() as *const _ as usize,
        ));
        Err(refusal())
    }
}
#[test]
fn lc_forward_passes_same_capability() {
    let mut graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    let recorder = Arc::new(Recorder::default());
    bind_service(&handles, BoundService::Updates(recorder.clone())).unwrap();
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Updates);
    let request = request();
    let mut capability = capability();
    let request_address = &request as *const _ as usize;
    let capability_address = &capability as *const _ as usize;
    let identity_address = &capability.identity as *const _ as usize;
    let error = handles
        .lease_for_launch(&request, &mut capability)
        .unwrap_err();
    let seen = recorder.seen.lock().unwrap();
    assert_eq!(
        seen.as_slice(),
        &[(request_address, capability_address, identity_address)]
    );
    assert_eq!(capability.identity_calls.get(), 1);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "recorded refusal");
    assert!(error.details.is_empty());
}
#[test]
fn lc_unbound_slot_refuses() {
    let graph = service_graph(1).unwrap();
    let handles = service_handles(&graph);
    let mut capability = capability();
    let request = request();
    let error = handles
        .lease_for_launch(&request, &mut capability)
        .unwrap_err();
    let control = handles.lease(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "service slot Updates is not bound");
    assert_eq!(error.code, control.code);
    assert!(error.message == control.message);
    assert!(error.details.is_empty());
    assert_eq!(capability.identity_calls.get(), 0);
    assert_eq!(capability.commits, 0);
}
#[test]
fn lc_capability_is_object_safe() {
    let mut capability = capability();
    let object: &mut dyn NativeLaunchCommit = &mut capability;
    assert_eq!(object.identity().attempt_id, "attempt");
    assert_eq!(
        object.commit_run_use("group", None, &BTreeMap::new()),
        Ok(())
    );
    assert_eq!(capability.identity_calls.get(), 1);
    assert_eq!(capability.commits, 1);
}

#[test]
#[should_panic(expected = "target slot must be bound")]
fn open_with_other_slots_requires_target_binding() {
    let mut graph = graph_fixtures::service_graph(1).expect("test graph");
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Agents);
}
