use wefton_feature_ports::{
    batch_check::{BatchCheckSource, FrozenBatchInputs},
    model_choice::BatchPlan,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_usage::batch_present::BatchCheckService;

#[test]
fn batch_evaluate_not_in_first_release() {
    let plan = BatchPlan {
        version: 1,
        plan_id: "p".into(),
        revision: 1,
        project_id: "p".into(),
        policy_revision: 1,
        registry_revision: "r".into(),
        created_at: std::time::UNIX_EPOCH,
        content_hash: "h".into(),
        tasks: vec![],
        outside_work_assumption: "".into(),
        assumptions: vec![],
    };
    let inputs = FrozenBatchInputs {
        evaluation_id: "e".into(),
        readings: vec![],
        health: vec![],
        forecasts: vec![],
        digests: vec![],
        pacing: vec![],
        unused: vec![],
        eligibility: wefton_contracts::usage_records::EligibilitySnapshot {
            project_id: "p".into(),
            evaluated_bindings: vec![],
            readiness: vec![],
            eligible_agents: None,
            eligible_queued_task_ids: None,
            eligible_queued_task_count: None,
            evaluation_id: "e".into(),
            observed_at_utc: std::time::UNIX_EPOCH,
            unknown: true,
            reasons: vec![],
        },
    };
    let error = BatchCheckService.evaluate(&plan, &inputs).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_batch_evaluate_not_in_first_release".into()
        ))
    );
}
