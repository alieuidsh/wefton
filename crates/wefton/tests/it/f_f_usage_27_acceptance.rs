//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use crate::harness::snapshot_dir::*;
use std::sync::Arc;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::usage::UsageService;
use wefton_feature_ports::usage_notice::{PacingSource, UnusedSource};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

struct Setup {
    _dir: tempfile::TempDir,
    set: wefton_cli::compose::ServiceSet,
    before: Vec<(String, Vec<u8>)>,
}

struct Owners {
    pacing: Arc<wefton_usage::pacing_compose::PacingCompose>,
    report: Arc<wefton_usage::report_service::ReportService>,
}

fn service_setup(tag: &str) -> Setup {
    let dir = tempfile::Builder::new()
        .prefix("F usage 測試 ")
        .tempdir()
        .expect("acceptance temp dir");
    println!("F-USAGE-27 {tag} data_dir={}", dir.path().display());
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "f-usage-27".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None).unwrap_or_else(|failure| {
        panic!(
            "production compose failed: {} ({:?})",
            failure.cause.message, failure.cause.code
        )
    });
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap_or_else(|error| {
        panic!(
            "production data-dir layout failed: {} ({:?})",
            error.message, error.code
        )
    });
    let before = snapshot_dir(dir.path());
    Setup {
        _dir: dir,
        set,
        before,
    }
}

fn real_owners(setup: &Setup) -> Owners {
    let state = setup
        .set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let handles = setup.set.handles();
    let execution = setup
        .set
        .execution_inputs()
        .expect("production execution inputs");
    let reads = Arc::new(wefton_usage::read_state::read_state(state.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        state.clone(),
        handles.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        handles.clone(),
        execution.backend.clone(),
        reads.clone(),
        health,
    ));
    let ledger = Arc::new(wefton_usage::budget::budget_ledger(
        state.clone(),
        handles.clone(),
        handles.clone(),
    ));
    let receipts = Arc::new(wefton_usage::accounting::receipt_store(state.clone()));
    let report = Arc::new(wefton_usage::report_service::report_service(
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        receipts.clone(),
        ledger,
        query,
    ));
    let pacing = Arc::new(wefton_usage::pacing_compose::pacing_compose(
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        reads.clone(),
        reads.clone(),
        report.clone(),
    ));
    Owners { pacing, report }
}

fn expect_refusal<T: std::fmt::Debug>(result: Result<T, WeftonError>, expected: &str) {
    let error = result.expect_err("deferred entry must refuse");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(expected.into()))
    );
}

impl Setup {
    fn assert_unchanged(&self) {
        assert!(
            !self.before.is_empty(),
            "real data directory must hold production files to compare"
        );
        assert_eq!(
            snapshot_dir(self._dir.path()),
            self.before,
            "refused entry must leave the real data directory unchanged"
        );
    }
}

fn candidate() -> wefton_contracts::usage_outcome_records::UsageNoticeCandidate {
    use wefton_contracts::usage_outcome_records::*;
    UsageNoticeCandidate {
        key: UsageNoticeKey::Legacy {
            identity: "unseen".into(),
        },
        kind: UsageNoticeKind::LegacyIdle,
        body: "body English text / 正文中文說明".into(),
        evidence_snapshot: CandidateEvidence {
            evaluation_id: "eval".into(),
            observed_at_utc: std::time::UNIX_EPOCH,
            readings: vec![],
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: vec![],
        },
        created_at_utc: std::time::UNIX_EPOCH,
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: false,
        reset_at: None,
        latest_presentation_at: None,
    }
}

fn composite() -> wefton_contracts::usage_outcome_records::CompositeUsageCandidate {
    use wefton_contracts::usage_outcome_records::*;
    CompositeUsageCandidate {
        candidate: candidate(),
        covered_keys: vec![],
        initial_wake_request: false,
        latest_presentation_at: None,
    }
}

fn legacy_key() -> wefton_contracts::usage_outcome_records::UsageNoticeKey {
    wefton_contracts::usage_outcome_records::UsageNoticeKey::Legacy {
        identity: "unseen".into(),
    }
}

fn launch_context() -> wefton_contracts::usage_records::UsageLaunchContext {
    wefton_contracts::usage_records::UsageLaunchContext {
        effective_os_identity: "os".into(),
        launch_context_ref: "launch".into(),
        credential_reference: None,
        access_requirements: vec![],
    }
}

const REPORT_PROJECT: &str = "project_eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn report_query() -> wefton_usage_rules::report::ReportQuery {
    wefton_usage_rules::report::ReportQuery {
        project_id: REPORT_PROJECT.into(),
        from: None,
        to: None,
        group_by: wefton_usage_rules::report::GroupBy::Agent,
        agent_id: None,
        task_id: None,
        run_id: None,
        runtime: None,
        model: None,
        cost_basis: None,
        offset: 0,
        limit: 100,
    }
}

#[test]
fn f_usage_27_candidates_refused() {
    let setup = service_setup("candidates");
    let pacing = real_owners(&setup).pacing;
    let expected = "usage_candidates_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(pacing.candidates(), expected);
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_annotations_refused() {
    let setup = service_setup("annotations");
    let pacing = real_owners(&setup).pacing;
    let expected = "usage_annotations_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(pacing.annotations("p"), expected);
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_notice_body_refused() {
    // Notice_body is implemented; a candidate body passes through
    // scrubbed (both languages preserved).
    let setup = service_setup("notice-body");
    for _ in 0..2 {
        let body = setup
            .set
            .handles()
            .notice_body(&candidate())
            .expect("notice body must render");
        assert_eq!(body, "body English text / 正文中文說明");
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_verification_refused() {
    let setup = service_setup("verification");
    let expected = "usage_verification_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            setup
                .set
                .handles()
                .collect_for_verification(&["meta.muse".to_owned()], &launch_context()),
            expected,
        );
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_budget_status_refused() {
    let setup = service_setup("budget-status");
    let expected = "usage_budget_status_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            setup.set.handles().budget_status("p", "human:review"),
            expected,
        );
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_evaluate_refused() {
    // Evaluate_pacing is implemented; project "p" has no project
    // record, so the production bindings lookup refuses with NotFound and
    // the data directory stays unchanged.
    let setup = service_setup("evaluate");
    let pacing = real_owners(&setup).pacing;
    for _ in 0..2 {
        let error = wefton_usage::pacing_compose::evaluate_pacing(
            &pacing,
            "p",
            "eval",
            std::time::UNIX_EPOCH,
        )
        .expect_err("unknown project must refuse at bindings lookup");
        assert_eq!(error.code, ErrorCode::NotFound);
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_submit_refused() {
    // Submit_candidate is implemented; a Legacy-key candidate
    // carries no project, so submission refuses before any delivery.
    let setup = service_setup("submit");
    let pacing = real_owners(&setup).pacing;
    for _ in 0..2 {
        let error = wefton_usage::pacing_compose::submit_candidate(&pacing, &candidate())
            .expect_err("project-less candidate must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("usage_notice_project_unknown".into()))
        );
    }
    setup.assert_unchanged();
}

#[test]
fn submit_composite_not_in_first_release() {
    let setup = service_setup("composite");
    let pacing = real_owners(&setup).pacing;
    let expected = "usage_composite_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            wefton_usage::pacing_compose::submit_composite(&pacing, &composite()),
            expected,
        );
    }
    setup.assert_unchanged();
}

#[test]
fn recheck_applicability_not_in_first_release() {
    let setup = service_setup("recheck");
    let pacing = real_owners(&setup).pacing;
    let expected = "usage_applicability_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            wefton_usage::pacing_compose::recheck_applicability(
                &pacing,
                &legacy_key(),
                std::time::UNIX_EPOCH,
            ),
            expected,
        );
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_escalate_refused() {
    let setup = service_setup("escalate");
    let pacing = real_owners(&setup).pacing;
    let expected = "usage_pacing_escalation_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            wefton_usage::pacing_compose::escalate_deadline(
                &pacing,
                &legacy_key(),
                std::time::UNIX_EPOCH,
                std::time::UNIX_EPOCH,
            ),
            expected,
        );
    }
    setup.assert_unchanged();
}

#[test]
fn f_usage_27_report_turns_and_token_reasons() {
    // USAGE-01: `usage report` prints per-group turns with the N08 token
    // reasons instead of refusing. Two real ledger reservations on the
    // production budget path give one agent group with turns=2; tokens stay
    // null with the per-field reason, so the report is incomplete.
    use wefton_state_ports::store::InsertRecord;
    let setup = service_setup("report");
    let report = real_owners(&setup).report;
    let state = setup
        .set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let handles = setup.set.handles();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: REPORT_PROJECT.into(),
                fields: std::collections::BTreeMap::from([
                    ("name".into(), JsonValue::String("report-test".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]),
            },
        )
        .expect("seed report project");
    let mut selection = std::collections::BTreeMap::new();
    selection.insert("model".to_string(), JsonValue::String("route".into()));
    selection.insert("effort".to_string(), JsonValue::String("route".into()));
    state
        .project_store(REPORT_PROJECT)
        .expect("project store")
        .insert(
            "agents",
            &InsertRecord {
                id: "codex-1".into(),
                fields: std::collections::BTreeMap::from([
                    ("projectId".into(), JsonValue::String(REPORT_PROJECT.into())),
                    ("name".into(), JsonValue::String("codex-1".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                    (
                        "runtimePluginId".into(),
                        JsonValue::String("openai.codex".into()),
                    ),
                    ("modelSelection".into(), JsonValue::Object(selection)),
                    ("status".into(), JsonValue::String("IDLE".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]),
            },
        )
        .expect("seed agent");
    let ledger =
        wefton_usage::budget::budget_ledger(state.clone(), handles.clone(), handles.clone());
    let limits = wefton_usage::budget::budget_limits(&JsonValue::Object(Default::default()));
    for message in ["report-m1", "report-m2"] {
        let request = wefton_usage::budget::TurnReservationRequest {
            project_id: REPORT_PROJECT.into(),
            runtime_plugin_id: "openai.codex".into(),
            agent_id: "codex-1".into(),
            message_id: message.into(),
            attempt: 1,
            now: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600),
        };
        let reservation =
            wefton_usage::budget::reserve_turn(&ledger, &request, &limits).expect("record turn");
        assert!(reservation.ok, "the ledger must admit the turn");
    }
    assert_eq!(
        wefton_usage::budget::turn_counts(&ledger, REPORT_PROJECT).expect("count turns"),
        std::collections::BTreeMap::from([("openai.codex".to_string(), 2)]),
        "turn_details and turn_counts share the same refund match",
    );
    let before = snapshot_dir(setup._dir.path());
    let first = wefton_usage::report_service::usage_report(
        &report,
        &report_query(),
        "human:review",
        std::time::UNIX_EPOCH,
    )
    .expect("the report path succeeds");
    let second = wefton_usage::report_service::usage_report(
        &report,
        &report_query(),
        "human:review",
        std::time::UNIX_EPOCH,
    )
    .expect("a repeated report succeeds");
    assert_eq!(
        snapshot_dir(setup._dir.path()),
        before,
        "the report path is read-only: no ledger write, no quota side effect",
    );
    assert_eq!(first.groups.len(), 1, "one agent group: {first:?}");
    assert_eq!(first.groups[0].key, "codex-1");
    assert_eq!(first.groups[0].attempts, 2, "two recorded turns");
    assert_eq!(
        first.attempts,
        wefton_usage_rules::report::AttemptCounts {
            total: 2,
            observed: 0,
            partial: 0,
            unknown: 2,
            open: 0,
        }
    );
    assert!(
        first.totals.counts.input.is_none()
            && first.totals.counts.output.is_none()
            && first.totals.counts.total.is_none(),
        "option A: no token numbers are captured: {:?}",
        first.totals.counts,
    );
    assert_eq!(
        first
            .missing_reasons
            .get("wefton_does_not_capture_tokens_yet"),
        Some(&2),
        "the N08 per-field reason names what is missing: {:?}",
        first.missing_reasons,
    );
    assert_eq!(
        first.group_token_reasons.get("codex-1").map(String::as_str),
        Some("wefton_does_not_capture_tokens_yet"),
        "the renderer reads the per-group reason off the complete group: {:?}",
        first.group_token_reasons,
    );
    assert!(
        first
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic == "usage_read_failed runtime=openai.codex"),
        "the failed read with no data is diagnosed: {:?}",
        first.diagnostics,
    );
    assert!(
        first.incomplete,
        "unknown tokens make the report incomplete"
    );
    assert_eq!(
        wefton_usage::report_service::strict_exit_code(Ok(first.incomplete), true),
        Ok(1),
        "strict exits non-zero on an incomplete report",
    );
    assert_eq!(
        wefton_usage::report_service::strict_exit_code(Ok(first.incomplete), false),
        Ok(0),
    );
    assert_eq!(second.groups, first.groups);
}

#[test]
fn f_usage_27_alerts_lists_holds() {
    let setup = service_setup("alerts");
    let state = setup
        .set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let now_ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis(),
    )
    .expect("millis fit");
    let key =
        wefton_usage::runtime_holds::HoldKey::new("meta.muse", "default").expect("hold key builds");
    let hold = wefton_usage::runtime_holds::RuntimeHold {
        key,
        set_at: now_ms,
        reason: "quota_exhausted".to_string(),
        kind: wefton_usage::runtime_holds::HoldKind::Quota {
            reset_at: Some(now_ms + 3_600_000),
        },
        notice_sent: false,
    };
    assert!(
        wefton_usage::runtime_holds::set(state.store(), hold, "human:review", &mut || Ok(()))
            .expect("seeded hold writes"),
        "the first hold write lands"
    );
    let report = real_owners(&setup).report;
    let after_seed = snapshot_dir(setup._dir.path());
    for _ in 0..2 {
        let view = wefton_usage::report_service::usage_alerts(
            &report,
            "p",
            "human:review",
            std::time::SystemTime::now(),
        )
        .expect("alerts answer");
        assert!(view.notices.is_empty());
        assert_eq!(view.diagnostics.len(), 1, "{view:?}");
        assert!(
            view.diagnostics[0].contains("pool=meta.muse"),
            "the hold line names the pool: {}",
            view.diagnostics[0]
        );
        assert!(
            view.diagnostics[0].contains("reason=quota_exhausted"),
            "the hold line names the reason: {}",
            view.diagnostics[0]
        );
    }
    assert_eq!(
        snapshot_dir(setup._dir.path()),
        after_seed,
        "reading alerts leaves the real data directory unchanged"
    );
}

#[test]
fn f_usage_27_budget_report_refused() {
    let setup = service_setup("budget-report");
    let report = real_owners(&setup).report;
    let expected = "usage_budget_report_not_in_first_release";
    for _ in 0..2 {
        expect_refusal(
            wefton_usage::report_service::budget_status(
                &report,
                "p",
                "human:review",
                std::time::UNIX_EPOCH,
            ),
            expected,
        );
    }
    setup.assert_unchanged();
}
