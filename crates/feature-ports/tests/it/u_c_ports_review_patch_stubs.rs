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

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use wefton_feature_ports::compose::{BoundService, bind_service, service_handles};
use wefton_feature_ports::review::{
    EvidenceRef, ReviewAssignment, ReviewPacket, ReviewService, Verdict,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type R<T> = Result<T, WeftonError>;
fn default_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "patch return unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("patch_return_unavailable".into()),
        )]),
    }
}
fn unbound_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "service slot Review is not bound".into(),
        details: BTreeMap::new(),
    }
}
struct DefaultReview;
impl ReviewService for DefaultReview {
    fn assign(&self, _target_ref: &str) -> R<ReviewAssignment> {
        Err(default_error())
    }
    fn evidence(&self, _review_id: &str) -> R<Vec<EvidenceRef>> {
        Err(default_error())
    }
    fn packet(&self, _review_id: &str) -> R<ReviewPacket> {
        Err(default_error())
    }
    fn verdict(&self, _review_id: &str) -> R<Verdict> {
        Err(default_error())
    }
    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> R<JsonValue> {
        Err(default_error())
    }
    fn record_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _verdict: &str,
        _summary: Option<&str>,
        _request_message_id: Option<&str>,
    ) -> R<JsonValue> {
        Err(default_error())
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &Path,
        _check_names: &[String],
        _worktree_path: &Path,
    ) -> R<JsonValue> {
        Err(default_error())
    }
}
#[derive(Default)]
struct Owner {
    calls: Mutex<Vec<(&'static str, bool)>>,
}
impl ReviewService for Owner {
    fn assign(&self, target_ref: &str) -> R<ReviewAssignment> {
        self.calls
            .lock()
            .unwrap()
            .push(("assign", target_ref == "target"));
        Ok(ReviewAssignment)
    }
    fn evidence(&self, review_id: &str) -> R<Vec<EvidenceRef>> {
        self.calls
            .lock()
            .unwrap()
            .push(("evidence", review_id == "review"));
        Ok(vec![EvidenceRef])
    }
    fn packet(&self, review_id: &str) -> R<ReviewPacket> {
        self.calls
            .lock()
            .unwrap()
            .push(("packet", review_id == "review"));
        Ok(ReviewPacket)
    }
    fn verdict(&self, review_id: &str) -> R<Verdict> {
        self.calls
            .lock()
            .unwrap()
            .push(("verdict", review_id == "review"));
        Ok(Verdict)
    }
    fn assign_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        focus: Option<&str>,
        override_diversity: bool,
        audit_of: Option<&str>,
    ) -> R<JsonValue> {
        self.calls.lock().unwrap().push((
            "assign_review",
            task_id == "task"
                && actor == "actor"
                && reviewer_agent_id == "reviewer"
                && focus == Some("focus")
                && override_diversity
                && audit_of == Some("audit"),
        ));
        Ok(JsonValue::String("assigned".into()))
    }
    fn record_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> R<JsonValue> {
        self.calls.lock().unwrap().push((
            "record_review",
            task_id == "task"
                && actor == "actor"
                && reviewer_agent_id == "reviewer"
                && verdict == "verdict"
                && summary == Some("summary")
                && request_message_id == Some("message"),
        ));
        Ok(JsonValue::String("recorded".into()))
    }
    fn run_task_checks(
        &self,
        task_id: &str,
        report_revision: Option<u64>,
        log_dir: &Path,
        check_names: &[String],
        worktree_path: &Path,
    ) -> R<JsonValue> {
        self.calls.lock().unwrap().push((
            "run_task_checks",
            task_id == "task"
                && report_revision == Some(42)
                && log_dir == Path::new("log")
                && check_names == ["check".to_string()]
                && worktree_path == Path::new("tree"),
        ));
        Ok(JsonValue::String("checked".into()))
    }
    fn returned_patch(&self, task_id: &str, actor: &str, artifact_ref: &str) -> R<JsonValue> {
        self.calls.lock().unwrap().push((
            "returned_patch",
            task_id == "task" && actor == "actor" && artifact_ref == "artifact",
        ));
        Ok(JsonValue::String("patch".into()))
    }
    fn decide_returned_patch(
        &self,
        task_id: &str,
        actor: &str,
        artifact_ref: &str,
        diff_sha256: &str,
        decisions: &[JsonValue],
    ) -> R<JsonValue> {
        self.calls.lock().unwrap().push((
            "decide_returned_patch",
            task_id == "task"
                && actor == "actor"
                && artifact_ref == "artifact"
                && diff_sha256 == "digest"
                && decisions == [JsonValue::Bool(true)],
        ));
        Ok(JsonValue::String("decided".into()))
    }
    fn returned_patch_for_submission(&self, task_id: &str, actor: &str) -> R<Option<String>> {
        self.calls.lock().unwrap().push((
            "returned_patch_for_submission",
            task_id == "task" && actor == "actor",
        ));
        Ok(Some("link".into()))
    }
}

#[test]
fn assign_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_1 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_1);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_1,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.assign("target") == Ok(ReviewAssignment),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("assign", true)]);
}

#[test]
fn assign_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_2 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_2);
    assert!(
        handles.assign("target") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn evidence_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_3 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_3);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_3,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.evidence("review") == Ok(vec![EvidenceRef]),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("evidence", true)]);
}

#[test]
fn evidence_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_4 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_4);
    assert!(
        handles.evidence("review") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn packet_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_5 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_5);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_5,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.packet("review") == Ok(ReviewPacket),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("packet", true)]);
}

#[test]
fn packet_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_6 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_6);
    assert!(
        handles.packet("review") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn verdict_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_7 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_7);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_7,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(handles.verdict("review") == Ok(Verdict), "forwarded result");
    assert_eq!(*owner.calls.lock().unwrap(), vec![("verdict", true)]);
}

#[test]
fn verdict_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_8 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_8);
    assert!(
        handles.verdict("review") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn assign_review_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_9 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_9);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_9,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.assign_review(
            "task",
            "actor",
            "reviewer",
            Some("focus"),
            true,
            Some("audit")
        ) == Ok(JsonValue::String("assigned".into())),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("assign_review", true)]);
}

#[test]
fn assign_review_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_10 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_10);
    assert!(
        handles.assign_review(
            "task",
            "actor",
            "reviewer",
            Some("focus"),
            true,
            Some("audit")
        ) == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn record_review_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_11 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_11);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_11,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.record_review(
            "task",
            "actor",
            "reviewer",
            "verdict",
            Some("summary"),
            Some("message")
        ) == Ok(JsonValue::String("recorded".into())),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("record_review", true)]);
}

#[test]
fn record_review_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_12 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_12);
    assert!(
        handles.record_review(
            "task",
            "actor",
            "reviewer",
            "verdict",
            Some("summary"),
            Some("message")
        ) == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn run_task_checks_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_13 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_13);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_13,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.run_task_checks(
            "task",
            Some(42),
            Path::new("log"),
            &["check".to_string()],
            Path::new("tree")
        ) == Ok(JsonValue::String("checked".into())),
        "forwarded result"
    );
    assert_eq!(
        *owner.calls.lock().unwrap(),
        vec![("run_task_checks", true)]
    );
}

#[test]
fn run_task_checks_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_14 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_14);
    assert!(
        handles.run_task_checks(
            "task",
            Some(42),
            Path::new("log"),
            &["check".to_string()],
            Path::new("tree")
        ) == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn returned_patch_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_15 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_15);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_15,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.returned_patch("task", "actor", "artifact")
            == Ok(JsonValue::String("patch".into())),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![("returned_patch", true)]);
}

#[test]
fn returned_patch_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_16 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_16);
    assert!(
        handles.returned_patch("task", "actor", "artifact") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn decide_returned_patch_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_17 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_17);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_17,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.decide_returned_patch(
            "task",
            "actor",
            "artifact",
            "digest",
            &[JsonValue::Bool(true)]
        ) == Ok(JsonValue::String("decided".into())),
        "forwarded result"
    );
    assert_eq!(
        *owner.calls.lock().unwrap(),
        vec![("decide_returned_patch", true)]
    );
}

#[test]
fn decide_returned_patch_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_18 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_18);
    assert!(
        handles.decide_returned_patch(
            "task",
            "actor",
            "artifact",
            "digest",
            &[JsonValue::Bool(true)]
        ) == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn returned_patch_for_submission_bound() {
    let owner = Arc::new(Owner::default());
    let mut graph_for_handles_19 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_19);
    assert_eq!(
        bind_service(&handles, BoundService::Review(owner.clone())),
        Ok(())
    );

    open_with_other_slots(
        &mut graph_for_handles_19,
        graph_fixtures::ServiceSlot::Review,
    );
    assert!(
        handles.returned_patch_for_submission("task", "actor") == Ok(Some("link".into())),
        "forwarded result"
    );
    assert_eq!(
        *owner.calls.lock().unwrap(),
        vec![("returned_patch_for_submission", true)]
    );
}

#[test]
fn returned_patch_for_submission_unbound() {
    let owner = Arc::new(Owner::default());
    let graph_for_handles_20 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_20);
    assert!(
        handles.returned_patch_for_submission("task", "actor") == Err(unbound_error()),
        "forwarded result"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec![]);
}

#[test]
fn returned_patch_default() {
    assert!(
        DefaultReview.returned_patch("task", "actor", "artifact") == Err(default_error()),
        "exact default refusal"
    );
}

#[test]
fn decide_returned_patch_default() {
    assert!(
        DefaultReview.decide_returned_patch(
            "task",
            "actor",
            "artifact",
            "digest",
            &[JsonValue::Bool(true)]
        ) == Err(default_error()),
        "exact default refusal"
    );
}

#[test]
fn returned_patch_for_submission_default() {
    assert!(
        DefaultReview.returned_patch_for_submission("task", "actor") == Err(default_error()),
        "exact default refusal"
    );
}

#[test]
#[should_panic(expected = "target slot must be bound")]
fn open_with_other_slots_requires_target_binding() {
    let mut graph = graph_fixtures::service_graph(1).expect("test graph");
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Agents);
}
