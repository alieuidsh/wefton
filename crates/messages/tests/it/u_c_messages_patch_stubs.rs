use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::proto_vocab::TaskState;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::JsonValue;
use wefton_messages::task_lifecycle::{get_task, report_task};
use wefton_state_ports::store::{InsertRecord, StatePorts};

use crate::task_lifecycle_fakes;
pub use task_lifecycle_fakes::*;

#[test]
fn legacy_task_without_reference_decodes() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    assert!(!stored_has_field(&fixture, &task.id, "returnedPatchRef"));
    let decoded = get_task(&fixture.tasks, &task.id).unwrap();
    assert_eq!(decoded.returned_patch_ref, None);
}

#[test]
fn stored_reference_decodes() {
    let fixture = fx();
    let fields = std::collections::BTreeMap::from([
        (
            "projectId".to_string(),
            JsonValue::String(PROJECT.to_string()),
        ),
        ("creator".to_string(), JsonValue::String(LEAD.to_string())),
        (
            "assignee".to_string(),
            JsonValue::String(WORKER_ID.to_string()),
        ),
        (
            "state".to_string(),
            JsonValue::String("ASSIGNED".to_string()),
        ),
        ("closeNote".to_string(), JsonValue::Null),
        (
            "returnedPatchRef".to_string(),
            JsonValue::String("returned-fixed".to_string()),
        ),
    ]);
    insert_task_fields(&fixture, "task-fixed", fields);
    let decoded = get_task(&fixture.tasks, "task-fixed").unwrap();
    assert_eq!(
        decoded.returned_patch_ref,
        Some("returned-fixed".to_string())
    );

    fixture
        .state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.to_string(),
                fields: std::collections::BTreeMap::new(),
            },
        )
        .unwrap();
    let graph_for_query = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let query = || {
        wefton_messages::msg_query::message_query(
            fixture.state.clone(),
            fixture.agents.clone(),
            Arc::new(wefton_feature_ports::compose::service_handles(
                &graph_for_query,
            )),
        )
    };
    let sender = wefton_messages::msg_send::message_sender(
        fixture.state.clone(),
        fixture.agents.clone(),
        fixture.tasks.clone(),
        fixture.clock.clone(),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        fixture.state.clone(),
        fixture.agents.clone(),
        query(),
        fixture.clock.clone(),
    );
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        fixture.state.clone(),
        fixture.clock.clone(),
    );
    let facade = wefton_messages::message_service::message_service_facade(
        sender,
        query(),
        fixture.tasks.clone(),
        waiter,
        settlement,
        fixture.agents.clone(),
    );
    let view = facade
        .report_task("task-fixed", WORKER, &[], &[], Some("done"))
        .unwrap();
    let JsonValue::Object(fields) = view else {
        panic!("expected task object")
    };
    assert_eq!(
        fields.get("returnedPatchRef"),
        Some(&JsonValue::String("returned-fixed".to_string()))
    );
}

#[test]
fn unbound_review_preserves_assignee_report() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let review = Arc::new(CountingReview(AtomicUsize::new(0)));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        fixture.state.clone(),
        fixture.agents.clone(),
        review.clone(),
        fixture.clock.clone(),
    );
    assert_eq!(review.0.load(Ordering::SeqCst), 0);
    let reported = report_task(&tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert_eq!(review.0.load(Ordering::SeqCst), 0);
    assert_eq!(reported.state, TaskState::Reported);
    assert_eq!(reported.summary, Some("done".to_string()));
    assert_eq!(reported.returned_patch_ref, None);
}

struct CountingReview(AtomicUsize);
impl CountingReview {
    fn called<T>(&self) -> T {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected review call")
    }
}
impl wefton_feature_ports::review::ReviewService for CountingReview {
    fn assign(
        &self,
        _: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewAssignment,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn evidence(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_feature_ports::review::EvidenceRef>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn packet(
        &self,
        _: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewPacket,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn verdict(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn assign_review(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn record_review(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn run_task_checks(
        &self,
        _: &str,
        _: Option<u64>,
        _: &std::path::Path,
        _: &[String],
        _: &std::path::Path,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn returned_patch(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn decide_returned_patch(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[JsonValue],
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn returned_patch_for_submission(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
}
