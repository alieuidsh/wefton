//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use std::sync::Arc;

use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_f3611111111111111111111111111111";

struct Fixture {
    _dir: tempfile::TempDir,
    set: wefton_cli::compose::ServiceSet,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("f review 36 审查 ")
            .tempdir()
            .expect("space/CJK temp root");
        println!("F-REVIEW-36 temp root: {}", dir.path().display());
        std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = GlobalContext {
            data_dir: dir.path().to_path_buf(),
            data_source: "harness".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let factories = wefton::n01_service_factories();
        let set =
            wefton_cli::compose::compose(&factories, &context, None).unwrap_or_else(|failure| {
                panic!(
                    "production compose failed: {} ({:?})",
                    failure.cause.message, failure.cause.code
                )
            });
        wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap_or_else(
            |error| {
                panic!(
                    "data-dir layout failed: {} ({:?})",
                    error.message, error.code
                )
            },
        );
        Fixture { _dir: dir, set }
    }

    fn state(&self) -> &wefton_state_ports::compose::StateInputs {
        self.set.state_inputs().expect("production state inputs")
    }

    fn seed_project(&self) {
        use wefton_state_ports::store::InsertRecord;
        let store = self.state().state.store();
        if store.get("projects", PROJECT).expect("seed read").is_some() {
            return;
        }
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("name".into(), JsonValue::String("f-review-36".into()));
        fields.insert(
            "createdAt".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        );
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields,
                },
            )
            .expect("seed project");
    }

    fn coordinator(&self) -> wefton_review::review_assign::ReviewCoordinator {
        let handles = self.set.handles();
        let state = self.state();
        let execution = self
            .set
            .execution_inputs()
            .expect("production execution inputs");
        let agents = match bound_service(&handles, ServiceSlot::Agents).expect("agents slot") {
            BoundService::Agents(service) => service,
            _ => panic!("agents slot holds another service"),
        };
        let messages = match bound_service(&handles, ServiceSlot::Messages).expect("messages slot")
        {
            BoundService::Messages(service) => service,
            _ => panic!("messages slot holds another service"),
        };
        let models = match bound_service(&handles, ServiceSlot::Models).expect("models slot") {
            BoundService::Models(service) => service,
            _ => panic!("models slot holds another service"),
        };
        let plugins = match bound_service(&handles, ServiceSlot::Plugins).expect("plugins slot") {
            BoundService::Plugins(service) => service,
            _ => panic!("plugins slot holds another service"),
        };
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.state.clone(),
            PROJECT.to_owned(),
            execution.clock.clone(),
            execution.git_run.clone(),
        );
        wefton_review::review_assign::review_coordinator(
            state.state.clone(),
            agents,
            messages,
            Arc::new(copies),
            models,
            plugins,
            execution.clock.clone(),
            execution.git_run.clone(),
            std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
        )
    }
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

fn snapshot_projects(fx: &Fixture) -> Vec<wefton_state_ports::store::StoredRecord> {
    fx.state()
        .state
        .store()
        .list("projects", &|_| true)
        .expect("projects snapshot")
}

const MARKER_TASK: &str = "task_f3611111111111111111111111111111";

fn seed_project_task(fx: &Fixture) {
    use wefton_state_ports::store::InsertRecord;
    let state = fx.state();
    let store = state.state.project_store(PROJECT).expect("project store");
    if store
        .get("tasks", MARKER_TASK)
        .expect("seed read")
        .is_some()
    {
        return;
    }
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("projectId".into(), JsonValue::String(PROJECT.into()));
    fields.insert("state".into(), JsonValue::String("REPORTED".into()));
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: MARKER_TASK.into(),
                fields,
            },
        )
        .expect("seed project task");
}

fn snapshot_project_tasks(fx: &Fixture) -> Vec<wefton_state_ports::store::StoredRecord> {
    fx.state()
        .state
        .project_store(PROJECT)
        .expect("project store")
        .list("tasks", &|_| true)
        .expect("project tasks snapshot")
}

#[test]
fn review_generic_assign_not_in_first_release() {
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let error = owner.assign("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
}

#[test]
fn review_generic_evidence_not_in_first_release() {
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let error = owner.evidence("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
}

#[test]
fn review_generic_packet_not_in_first_release() {
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let error = owner.packet("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
}

#[test]
fn review_generic_verdict_not_in_first_release() {
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let error = owner.verdict("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
}

#[test]
fn ledger_query_serves_pages_without_mutating_store() {
    use wefton_review::review::ledger_query::{
        LedgerPurposeFilter, LedgerQuery, LedgerQueryOutcome, query,
    };
    let fx = Fixture::new();
    fx.seed_project();
    seed_project_task(&fx);
    let state = fx.state();
    let store = state.state.project_store(PROJECT).expect("project store");
    let before = snapshot_projects(&fx);
    let before_tasks = snapshot_project_tasks(&fx);
    assert_eq!(before_tasks.len(), 1);
    let now = std::time::SystemTime::now();
    let base = || LedgerQuery {
        project_id: PROJECT.into(),
        task: None,
        batch: None,
        purpose: LedgerPurposeFilter::All,
        orphan_findings: false,
        archived: false,
        cursor: None,
        limit: None,
        json: false,
        actor: None,
    };
    // Valid queries return (empty) pages instead of refusing.
    for purpose in [
        LedgerPurposeFilter::Production,
        LedgerPurposeFilter::Evaluation,
        LedgerPurposeFilter::OptimizationReview,
        LedgerPurposeFilter::Historical,
        LedgerPurposeFilter::All,
    ] {
        let mut input = base();
        input.purpose = purpose;
        let LedgerQueryOutcome::Page(page) = query(&input, now, store).expect("page") else {
            panic!("query must return a page");
        };
        assert!(page.rows.is_empty());
        assert_eq!(page.stats.reviewed_tasks, 0);
        assert!(page.next_cursor.is_none());
    }
    // Narrow validation and out-of-contract refusals stay.
    let mut invalid_limit = base();
    invalid_limit.limit = Some(0);
    let mut invalid_cursor = base();
    invalid_cursor.cursor = Some("bad-cursor".into());
    let mut archived = base();
    archived.archived = true;
    let mut orphans = base();
    orphans.orphan_findings = true;
    for (input, code, reason) in [
        (invalid_limit, ErrorCode::InvalidInput, "invalid_limit"),
        (invalid_cursor, ErrorCode::InvalidInput, "invalid_cursor"),
        (
            archived,
            ErrorCode::Unsupported,
            "ledger_archive_not_in_first_release",
        ),
        (
            orphans,
            ErrorCode::Unsupported,
            "ledger_orphans_not_in_first_release",
        ),
    ] {
        let error = query(&input, now, store).unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(reason_of(&error), Some(&JsonValue::String(reason.into())));
    }
    assert_eq!(snapshot_projects(&fx).len(), before.len());
    assert_eq!(snapshot_projects(&fx), before);
    assert_eq!(snapshot_project_tasks(&fx), before_tasks);
}

#[test]
fn patch_decision_service_unavailable() {
    let fx = Fixture::new();
    fx.seed_project();
    seed_project_task(&fx);
    let before = snapshot_projects(&fx);
    let before_tasks = snapshot_project_tasks(&fx);
    let owner = fx.coordinator();
    let error = owner
        .decide_returned_patch("task-1", "human:operator", "artifact-1", "abc", &[])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
    assert_eq!(snapshot_projects(&fx), before);
    assert_eq!(snapshot_project_tasks(&fx), before_tasks);
}

#[test]
fn patch_submission_service_unavailable() {
    let fx = Fixture::new();
    fx.seed_project();
    seed_project_task(&fx);
    let before = snapshot_projects(&fx);
    let before_tasks = snapshot_project_tasks(&fx);
    let owner = fx.coordinator();
    let error = owner
        .returned_patch_for_submission("task-1", "human:operator")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
    assert_eq!(snapshot_projects(&fx), before);
    assert_eq!(snapshot_project_tasks(&fx), before_tasks);
}

#[test]
fn patch_decision_public_unavailable() {
    use wefton_review::review_record::{PatchDecisionRequest, decide_returned_patch};
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let request = PatchDecisionRequest {
        task_id: "task-1".into(),
        actor: "human:operator".into(),
        artifact_ref: "artifact-1".into(),
        diff_sha256: "abc".into(),
        decisions: vec![],
    };
    let error = decide_returned_patch(&owner, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
}

#[test]
fn patch_submission_public_unavailable() {
    use wefton_review::review_record::returned_patch_for_submission;
    let fx = Fixture::new();
    let owner = fx.coordinator();
    let error = returned_patch_for_submission(&owner, "task-1", "human:operator").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
}

#[test]
fn review_adapter_forwards_to_bound_production_service() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, bind_service, open_service_graph, service_graph_with_profile,
        service_handles,
    };
    let fx = Fixture::new();
    let coordinator = fx.coordinator();
    let mut graph = service_graph_with_profile(1, ServiceGraphProfile::Full).expect("full graph");
    let handles = service_handles(&graph);
    bind_service(&handles, BoundService::Review(Arc::new(coordinator)))
        .expect("bind production review coordinator");

    let proxy = || Arc::new(handles.clone());
    for service in [
        BoundService::Agents(proxy()),
        BoundService::Sessions(proxy()),
        BoundService::Messages(proxy()),
        BoundService::Projects(proxy()),
        BoundService::Usage(proxy()),
        BoundService::Skills(proxy()),
        BoundService::Models(proxy()),
        BoundService::Plugins(proxy()),
        BoundService::Images(proxy()),
        BoundService::Isolation(proxy()),
        BoundService::Signin(proxy()),
        BoundService::Lifecycle(proxy()),
        BoundService::LifecycleClocks(proxy()),
        BoundService::Recovery(proxy()),
        BoundService::Setup(proxy()),
        BoundService::Maintenance(proxy()),
        BoundService::Policy(proxy()),
        BoundService::Intake(proxy()),
        BoundService::Updates(proxy()),
        BoundService::Tiers(proxy()),
        BoundService::Choices(proxy()),
        BoundService::BatchCheck(proxy()),
        BoundService::Tokens(proxy()),
        BoundService::Authorization(proxy()),
        BoundService::Encoding(proxy()),
        BoundService::Tuning(proxy()),
        BoundService::MessageRecovery(proxy()),
        BoundService::Effects(proxy()),
    ] {
        bind_service(&handles, service).expect("bind proxy slot");
    }
    open_service_graph(
        &mut graph,
        &PlatformDeadline {
            operation_id: "f-review-36-open".into(),
            phase: "open".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .expect("open full graph");

    let error = handles.assign("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
    let error = handles.evidence("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
    let error = handles.packet("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
    let error = handles.verdict("review-1").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String(
            "review_generic_not_in_first_release".into()
        ))
    );
    let error = handles
        .decide_returned_patch("task-1", "human:operator", "artifact-1", "abc", &[])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
    let error = handles
        .returned_patch_for_submission("task-1", "human:operator")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "patch return unavailable");
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("patch_return_unavailable".into()))
    );
}

#[test]
fn feedback_seal_persists_linked_rule_on_project_store() {
    use wefton_review::review::feedback::{BriefDraft, link_finding_rule, seal_brief};
    use wefton_review::review::ledger::{Diagnosis, Finding, FindingFault};

    let fx = Fixture::new();
    fx.seed_project();
    let state = fx.state();
    let store = state.state.project_store(PROJECT).unwrap();
    let finding = Finding {
        id: "finding-1".into(),
        text: "missing test".into(),
        evidence_ref: "test-log".into(),
        dimension: None,
        severity: "major".into(),
        root_cause_class: "coverage".into(),
        fault: FindingFault::Worker,
        diagnosis: Diagnosis::Reported,
        actor: "agent:reviewer".into(),
        quote: "missing assertion".into(),
        location: "src/lib.rs:1".into(),
        rule_id: String::new(),
        acceptance: false,
        provenance: Vec::new(),
    };
    let rule = link_finding_rule(&finding, PROJECT, &[], store).unwrap();
    let draft = BriefDraft {
        project_id: PROJECT.into(),
        task_id: "task-1".into(),
        request_id: "request-1".into(),
        scope_tags: Vec::new(),
        brief: b"brief\r\n".to_vec(),
        constraints: b"constraints".to_vec(),
    };
    let sealed = seal_brief(&draft, std::slice::from_ref(&rule), store).unwrap();
    assert_eq!(sealed.included_rules, vec![rule]);
    assert!(
        store
            .get("review-sealed-briefs", &sealed.artifact_id)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get("review-inclusion-receipts", &sealed.receipt_id)
            .unwrap()
            .is_some()
    );
    assert_eq!(sealed, seal_brief(&draft, &[], store).unwrap());
}
