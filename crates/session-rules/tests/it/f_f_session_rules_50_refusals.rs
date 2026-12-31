//! ACCEPTANCE:
use std::time::{Duration, UNIX_EPOCH};

use wefton_contracts::{
    platform_policy_records::{ClockReconcileStatus, OperationClock},
    platform_records::{ClockEvidence, PlatformScope, interface_revision, schema_version},
    platform_recovery_records::EffectEvidence,
    platform_tree_records::{TreeCloseStatus, TreeLivenessStatus},
};
use wefton_session_rules::recovery_decision::*;

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "alice".into(),
        data_dir_identity: "data-1".into(),
        project_id: Some("s15-project".into()),
    }
}

fn base_compatibility() -> CompatibilityEvidence {
    CompatibilityEvidence {
        runtime_identity: "runtime-1".into(),
        plugin_version: "plugin-1".into(),
        model: "model-1".into(),
        effort: "effort-1".into(),
        write_access: true,
        cwd: "cwd-1".into(),
        mode: "mode-1".into(),
        selected_runtime_version: "v1".into(),
        probe_date: "2026-11-01".into(),
        evidence_ref: "evidence-1".into(),
        status: wefton_session_rules::recovery_decision::CapabilityStatus::Native,
    }
}

fn base_clock(evidence: ClockEvidence, remaining_ms: u64) -> OperationClock {
    OperationClock {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "req-clock-1".into(),
        scope: scope(),
        reason_code: "clock_reconcile".into(),
        operation_id: "op-clock-1".into(),
        boot_identity: "boot-1".into(),
        owner_epoch: 7,
        started_utc: UNIX_EPOCH,
        remaining_ms,
        elapsed_awake_ms: 800,
        elapsed_suspend_ms: 200,
        absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
        phase: "run".into(),
        cancel_revision: 0,
        clock_evidence: evidence,
    }
}

fn sample(ms: u64) -> ClockEvidence {
    ClockEvidence::VerifiedWithBaseline {
        boot_identity: "boot-1".into(),
        source: "paired".into(),
        sampled_utc: UNIX_EPOCH + Duration::from_millis(ms),
        awake_ms: ms,
        suspend_inclusive_ms: ms + 200,
    }
}

fn evidence() -> RecoveryEvidence {
    let launch = RecoveryEnvironment {
        scope: scope(),
        boot: "boot-1".into(),
        login: "login-1".into(),
        compatibility: base_compatibility(),
    };
    let mut operation = base_clock(sample(0), 6000);
    operation.elapsed_suspend_ms = 0;
    RecoveryEvidence {
        request_epoch: 7,
        stored_epoch: Some(7),
        claim_held: true,
        observation: Some(RecoveryObservation {
            launch: launch.clone(),
            current: launch,
            operation,
            last_wall: UNIX_EPOCH + Duration::from_millis(800),
            sample: sample(1000),
            liveness: TreeLivenessStatus::Dead,
            closure: TreeCloseStatus::VerifiedDead,
            replay_safe: true,
        }),
        journal_format: Some(2),
        send_state: SendState::Intent,
        effect: EffectEvidence::NotSent,
        exercised_idempotency: None,
        staged: vec![],
        receipt: false,
    }
}

#[test]
fn rec03_evidence_holds() {
    type Case = (&'static str, fn(&mut RecoveryEvidence));
    let cases: &[Case] = &[
        ("recovery_owner_stale", |e| e.stored_epoch = Some(8)),
        ("recovery_owner_stale", |e| e.claim_held = false),
        ("recovery_owner_missing", |e| e.stored_epoch = None),
        ("recovery_identity_foreign", |e| {
            e.observation
                .as_mut()
                .unwrap()
                .current
                .scope
                .data_dir_identity
                .push('2')
        }),
        ("recovery_identity_foreign", |e| {
            e.observation.as_mut().unwrap().current.boot.push('2')
        }),
        ("recovery_identity_foreign", |e| {
            e.observation.as_mut().unwrap().current.login.push('2')
        }),
        ("recovery_compat_changed", |e| {
            e.observation
                .as_mut()
                .unwrap()
                .current
                .compatibility
                .model
                .push('2')
        }),
        ("recovery_compat_changed", |e| {
            e.observation.as_mut().unwrap().current.compatibility.status = CapabilityStatus::Absent
        }),
        ("recovery_clock_unconfirmed", |e| {
            e.observation.as_mut().unwrap().last_wall = UNIX_EPOCH + Duration::from_secs(2)
        }),
        ("recovery_tree_live", |e| {
            e.observation.as_mut().unwrap().liveness = TreeLivenessStatus::AliveMatch
        }),
        ("recovery_tree_unconfirmed", |e| {
            e.observation.as_mut().unwrap().liveness = TreeLivenessStatus::IdentityMismatch
        }),
        ("recovery_tree_unconfirmed", |e| {
            e.observation.as_mut().unwrap().liveness = TreeLivenessStatus::Unconfirmed
        }),
        ("recovery_tree_close_failed", |e| {
            e.observation.as_mut().unwrap().closure = TreeCloseStatus::CleanupUnconfirmed
        }),
        ("recovery_journal_format_unknown", |e| {
            e.journal_format = Some(3)
        }),
        ("recovery_evidence_missing", |e| e.journal_format = None),
    ];
    for (reason, change) in cases {
        let mut e = evidence();
        change(&mut e);
        assert_eq!(
            decide_recovery(&e),
            RecoveryAction::Hold {
                reason,
                human_action: "recovery.human.reconcile"
            }
        );
    }
}

#[test]
fn self_absence_not_authority() {
    let mut e = evidence();
    assert_eq!(
        decide_recovery(&e),
        RecoveryAction::RestartOnce { next_attempt: 8 }
    );
    e.observation.as_mut().unwrap().replay_safe = false;
    assert!(matches!(decide_recovery(&e), RecoveryAction::Hold { .. }));
    e.observation.as_mut().unwrap().replay_safe = true;
    for state in [SendState::Sending, SendState::Unknown, SendState::Accepted] {
        e.send_state = state;
        assert!(matches!(
            decide_recovery(&e),
            RecoveryAction::Hold {
                reason: "recovery_effect_uncertain",
                ..
            }
        ));
    }
    e.effect = EffectEvidence::Accepted;
    e.exercised_idempotency = Some("remote-receipt".into());
    assert_eq!(decide_recovery(&e), RecoveryAction::Resume);
}

#[test]
fn rec03_evidence_clock() {
    let o = evidence().observation.unwrap();
    let check = |s| reconcile_clock(&o.operation, o.last_wall, &s);
    assert_eq!(check(o.sample).remaining_ms, 5800);
    assert_eq!(check(sample(6800)).status, ClockReconcileStatus::Expired);
    for s in [
        ClockEvidence::Unconfirmed,
        ClockEvidence::Verified,
        sample(799),
    ] {
        assert_eq!(check(s).status, ClockReconcileStatus::ClockUnconfirmed);
    }
    let mut rollback = sample(1100);
    if let ClockEvidence::VerifiedWithBaseline { sampled_utc, .. } = &mut rollback {
        *sampled_utc = UNIX_EPOCH;
    }
    assert_eq!(
        check(rollback).status,
        ClockReconcileStatus::ClockUnconfirmed
    );
}
