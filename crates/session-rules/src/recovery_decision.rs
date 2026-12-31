#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityStatus {
    Native,
    Partial,
    Absent,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryCompatibility;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibilityEvidence {
    pub runtime_identity: String,
    pub plugin_version: String,
    pub model: String,
    pub effort: String,
    pub write_access: bool,
    pub cwd: String,
    pub mode: String,
    pub selected_runtime_version: String,
    pub probe_date: String,
    pub evidence_ref: String,
    pub status: crate::recovery_decision::CapabilityStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryDecision {
    pub result: wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    pub compatibility: crate::recovery_decision::RecoveryCompatibility,
}

use std::time::SystemTime;
use wefton_contracts::{
    platform_policy_records::{ClockReconcileResult, ClockReconcileStatus, OperationClock},
    platform_records::{ClockEvidence, PlatformScope},
    platform_recovery_records::EffectEvidence,
    platform_tree_records::{TreeCloseStatus, TreeLivenessStatus},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryEnvironment {
    pub scope: PlatformScope,
    pub boot: String,
    pub login: String,
    pub compatibility: CompatibilityEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryObservation {
    pub launch: RecoveryEnvironment,
    pub current: RecoveryEnvironment,
    pub operation: OperationClock,
    pub last_wall: SystemTime,
    pub sample: ClockEvidence,
    pub liveness: TreeLivenessStatus,
    pub closure: TreeCloseStatus,
    pub replay_safe: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendState {
    Intent,
    Sending,
    Accepted,
    Settled,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct RecoveryEvidence {
    pub stored_epoch: Option<u64>,
    pub request_epoch: u64,
    pub claim_held: bool,
    pub observation: Option<RecoveryObservation>,
    pub journal_format: Option<u64>,
    pub send_state: SendState,
    pub effect: EffectEvidence,
    pub exercised_idempotency: Option<String>,
    pub staged: Vec<String>,
    pub receipt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    Resume,
    Settle {
        request_ids: Vec<String>,
    },
    RestartOnce {
        next_attempt: u64,
    },
    Hold {
        reason: &'static str,
        human_action: &'static str,
    },
}

fn hold(reason: &'static str) -> RecoveryAction {
    RecoveryAction::Hold {
        reason,
        human_action: "recovery.human.reconcile",
    }
}

pub fn decide_recovery(e: &RecoveryEvidence) -> RecoveryAction {
    let Some(epoch) = e.stored_epoch.filter(|v| *v != 0) else {
        return hold("recovery_owner_missing");
    };
    if epoch != e.request_epoch || !e.claim_held {
        return hold("recovery_owner_stale");
    }
    let Some(o) = &e.observation else {
        return hold("recovery_evidence_missing");
    };
    let launch = &o.launch;
    if launch.scope != o.current.scope
        || launch.scope != o.operation.scope
        || launch.boot != o.current.boot
        || launch.boot != o.operation.boot_identity
        || launch.login != o.current.login
    {
        return hold("recovery_identity_foreign");
    }
    if launch.boot.is_empty()
        || launch.login.is_empty()
        || launch.scope.data_dir_identity.is_empty()
        || launch.scope.user_identity.is_empty()
        || launch.scope.project_id.as_deref().is_none_or(str::is_empty)
    {
        return hold("recovery_evidence_missing");
    }
    let c = &launch.compatibility;
    if c != &o.current.compatibility
        || matches!(
            c.status,
            CapabilityStatus::Absent | CapabilityStatus::Unverified
        )
        || [
            &c.runtime_identity,
            &c.plugin_version,
            &c.model,
            &c.effort,
            &c.cwd,
            &c.mode,
            &c.selected_runtime_version,
            &c.probe_date,
            &c.evidence_ref,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
    {
        return hold("recovery_compat_changed");
    }
    if o.operation.owner_epoch != epoch
        || reconcile_clock(&o.operation, o.last_wall, &o.sample).status
            != ClockReconcileStatus::WithinDeadline
    {
        return hold("recovery_clock_unconfirmed");
    }
    match o.liveness {
        TreeLivenessStatus::AliveMatch => return hold("recovery_tree_live"),
        TreeLivenessStatus::IdentityMismatch | TreeLivenessStatus::Unconfirmed => {
            return hold("recovery_tree_unconfirmed");
        }
        TreeLivenessStatus::Dead => {}
    }
    if !matches!(
        o.closure,
        TreeCloseStatus::AlreadyGone | TreeCloseStatus::VerifiedDead
    ) {
        return hold("recovery_tree_close_failed");
    }
    match e.journal_format {
        None => return hold("recovery_evidence_missing"),
        Some(1 | 2) => {}
        Some(_) => return hold("recovery_journal_format_unknown"),
    }
    if e.receipt {
        return RecoveryAction::Resume;
    }
    if !e.staged.is_empty() && e.staged.iter().all(|id| !id.is_empty()) {
        return RecoveryAction::Settle {
            request_ids: e.staged.clone(),
        };
    }
    if !e.staged.is_empty() || e.journal_format == Some(1) && e.effect == EffectEvidence::NotSent {
        return hold("recovery_evidence_missing");
    }
    if e.journal_format == Some(2)
        && e.send_state == SendState::Intent
        && fallback_allowed(
            e.effect.clone(),
            o.liveness == TreeLivenessStatus::Dead,
            o.replay_safe,
        )
        && let Some(next_attempt) = epoch.checked_add(1)
    {
        return RecoveryAction::RestartOnce { next_attempt };
    }
    if e.send_state == SendState::Accepted
        && e.effect == EffectEvidence::Accepted
        && e.exercised_idempotency
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
    {
        return RecoveryAction::Resume;
    }
    hold("recovery_effect_uncertain")
}

pub fn reconcile_clock(
    clock: &OperationClock,
    last_wall: SystemTime,
    sample: &ClockEvidence,
) -> ClockReconcileResult {
    let mut result = ClockReconcileResult {
        interface_revision: clock.interface_revision.clone(),
        schema_version: clock.schema_version,
        request_id: clock.request_id.clone(),
        scope: clock.scope.clone(),
        reason_code: "recovery_clock_unconfirmed".into(),
        status: ClockReconcileStatus::ClockUnconfirmed,
        remaining_ms: 0,
        elapsed_awake_ms: clock.elapsed_awake_ms,
        elapsed_suspend_ms: clock.elapsed_suspend_ms,
        clock_evidence: ClockEvidence::Unconfirmed,
        evidence_ref: None,
    };
    let (
        ClockEvidence::VerifiedWithBaseline {
            boot_identity,
            source,
            sampled_utc,
            awake_ms,
            suspend_inclusive_ms,
        },
        ClockEvidence::VerifiedWithBaseline {
            boot_identity: boot_now,
            source: current_source,
            sampled_utc: now,
            awake_ms: awake_now,
            suspend_inclusive_ms: total_now,
        },
    ) = (&clock.clock_evidence, sample)
    else {
        return result;
    };
    if boot_identity.is_empty()
        || boot_identity != boot_now
        || *boot_identity != clock.boot_identity
        || source.is_empty()
        || source != current_source
        || *sampled_utc != clock.started_utc
        || *sampled_utc > last_wall
        || *now < last_wall
        || suspend_inclusive_ms < awake_ms
    {
        return result;
    }
    let Some(awake) = awake_now.checked_sub(*awake_ms) else {
        return result;
    };
    let Some(suspend) = total_now
        .checked_sub(*suspend_inclusive_ms)
        .and_then(|v| v.checked_sub(awake))
    else {
        return result;
    };
    if awake < clock.elapsed_awake_ms || suspend < clock.elapsed_suspend_ms {
        return result;
    }
    let elapsed = (awake - clock.elapsed_awake_ms) + (suspend - clock.elapsed_suspend_ms);
    let mut remaining = clock.remaining_ms.saturating_sub(elapsed);
    if let Some(end) = clock.absolute_not_after_utc {
        let wall = end.duration_since(*now).unwrap_or_default().as_millis();
        remaining = remaining.min(u64::try_from(wall).unwrap_or(u64::MAX));
    }
    result.status = if remaining == 0 {
        ClockReconcileStatus::Expired
    } else {
        ClockReconcileStatus::WithinDeadline
    };
    result.remaining_ms = remaining;
    result.elapsed_awake_ms = awake;
    result.elapsed_suspend_ms = suspend;
    result.clock_evidence = clock.clock_evidence.clone();
    result.reason_code = clock.reason_code.clone();
    result
}

pub fn fallback_allowed(
    _effect_evidence: wefton_contracts::platform_recovery_records::EffectEvidence,
    _tree_confirmed_dead: bool,
    _replay_safe: bool,
) -> bool {
    matches!(
        _effect_evidence,
        wefton_contracts::platform_recovery_records::EffectEvidence::NotSent
    ) && _tree_confirmed_dead
        && _replay_safe
}
