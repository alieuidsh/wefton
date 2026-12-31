use crate::compose_c5;
use compose_c5::{assert_named, err_of};
use wefton_contracts::{platform_records as pf, platform_recovery_records as prr};
use wefton_feature_ports::compose::{ServiceSlot, bound_service, service_handles};
use wefton_feature_ports::messages::MessageRecovery as _;
use wefton_feature_ports::sessions::SessionService as _;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

macro_rules! per_variant {
    ($($i:literal $v:ident),* $(,)?) => {
        const NAMES: [&str; 28] = [ $( stringify!($v), )* ];
        fn slot_at(i: usize) -> ServiceSlot {
            match i { $( $i => ServiceSlot::$v, )* _ => panic!("no slot {i}") }
        }
    };
}
per_variant! {
    0 Agents, 1 Sessions, 2 Messages, 3 Review, 4 Projects, 5 Usage, 6 Skills, 7 Models, 8 Plugins,
    9 Images, 10 Isolation, 11 Signin, 12 Lifecycle, 13 Recovery, 14 Setup,
    15 Maintenance, 16 Policy, 17 Intake, 18 Updates, 19 Tiers, 20 Choices, 21 BatchCheck,
    22 Tokens, 23 Authorization, 24 Encoding, 25 Tuning, 26 MessageRecovery, 27 Effects,
}

fn scope() -> pf::PlatformScope {
    pf::PlatformScope {
        os: "linux".to_string(),
        user_identity: "u-1".to_string(),
        data_dir_identity: "d-1".to_string(),
        project_id: Some("p-1".to_string()),
    }
}

fn deadline() -> pf::PlatformDeadline {
    pf::PlatformDeadline {
        operation_id: "op-1".to_string(),
        phase: "run".to_string(),
        remaining_ms: 1000,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Verified,
    }
}

fn flush_req() -> prr::RecoveryFlushRequest {
    prr::RecoveryFlushRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-3".to_string(),
        scope: scope(),
        reason_code: "suspend".to_string(),
        event_id: "ev-1".to_string(),
        owner_epoch: 1,
        work_ids: vec!["w-1".to_string()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "c-1".to_string(),
    }
}

fn reconcile_req() -> prr::RecoveryReconcileRequest {
    prr::RecoveryReconcileRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-4".to_string(),
        scope: scope(),
        reason_code: "resume".to_string(),
        recovery_id: "rec-1".to_string(),
        event_id: "ev-2".to_string(),
        owner_epoch: 1,
        work_ids: vec!["w-1".to_string()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: deadline(),
        cancel_ref: "c-2".to_string(),
    }
}

#[test]
fn m1_compose_new_handles_all_slots_unbound() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    let errs: Vec<WeftonError> = (0..NAMES.len())
        .map(|i| err_of(bound_service(&h, slot_at(i))))
        .collect();
    assert_eq!(errs.len(), 28);
    for (e, name) in errs.iter().zip(NAMES) {
        assert_named(e, ErrorCode::NotFound, name);
    }
}

#[test]
fn message_recovery_unbound_slot_is_not_found() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    assert_named(
        &err_of(h.flush_journal(&flush_req())),
        ErrorCode::NotFound,
        "MessageRecovery",
    );
    assert_named(
        &err_of(h.settle_message("task-1")),
        ErrorCode::NotFound,
        "MessageRecovery",
    );
    assert_named(
        &err_of(h.reconcile_work(&reconcile_req())),
        ErrorCode::NotFound,
        "MessageRecovery",
    );
}

#[test]
fn reconcile_runs_unbound_sessions_is_not_found() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    assert_named(
        &err_of(h.reconcile_runs(&reconcile_req())),
        ErrorCode::NotFound,
        "Sessions",
    );
}

#[test]
fn e25_tuning_mutation_result_settings_changed() {
    let r = wefton_feature_ports::model_tuning::TuningMutationResult {
        settings: wefton_feature_ports::model_tuning::TuningSettings {
            project_id: "p-1".to_string(),
            revision: 3,
            pins: Vec::new(),
            caps: Vec::new(),
        },
        changed: false,
    };
    assert_eq!(r.settings.project_id, "p-1");
    assert_eq!(r.settings.revision, 3);
    assert!(r.settings.pins.is_empty() && r.settings.caps.is_empty());
    assert!(!r.changed);
}
