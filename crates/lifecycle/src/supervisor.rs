mod claim;
pub use claim::SessionReleaseGuard;
mod events;
#[cfg(test)]
mod i05_tests;
mod liveness;
pub(crate) mod quiesce;
#[cfg(test)]
#[path = "../tests/it/host_svc_01_support/mod.rs"]
mod release_test_support;
pub use quiesce::{
    OPEN_WORK_PENDING, WORK_DRAIN_TIMEOUT_MS, publish_service_ready,
    restore_stop_after_start_failure,
};
mod registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorReason {
    ExplicitStart,
    WorkArrival,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorAdmission {
    Admitted,
    Existing,
    Ineligible,
    Exhausted,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopIntentReason {
    AppExit,
    SessionStop,
    TaskCancel,
    UserPause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuiesceResult {
    pub flush: wefton_contracts::platform_recovery_records::RecoveryFlushResult,
    pub close: Vec<wefton_contracts::platform_tree_records::TreeCloseResult>,
}

#[derive(Clone)]
pub struct Supervisor {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _recovery: std::sync::Arc<dyn wefton_feature_ports::recovery::RecoveryService>,
    _authorization: std::sync::Arc<dyn wefton_feature_ports::isolation::LaunchAuthorization>,
    _ledger: std::sync::Arc<crate::relaunch_ledger::RelaunchLedger>,
    _claim: std::sync::Arc<claim::HeldSlot>,
    local_trees: std::sync::Arc<registry::LocalClaimTrees>,
    clocks: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, ClockState>>>,
}

pub fn supervisor(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _recovery: std::sync::Arc<dyn wefton_feature_ports::recovery::RecoveryService>,
    _authorization: std::sync::Arc<dyn wefton_feature_ports::isolation::LaunchAuthorization>,
    _ledger: std::sync::Arc<crate::relaunch_ledger::RelaunchLedger>,
) -> crate::supervisor::Supervisor {
    drop(crate::relaunch_ledger::ledger_clock(&_ledger));
    Supervisor {
        _state,
        _process,
        _backend,
        _sessions,
        _recovery,
        _authorization,
        _ledger,
        _claim: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        local_trees: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        clocks: Default::default(),
    }
}

impl wefton_feature_ports::lifecycle::LifecycleService for Supervisor {
    fn stop_intent_revision(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Ok(quiesce::read_stop_intent(self._state.as_ref(), scope)?.revision)
    }
    fn register_tree(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeRegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        registry::register_tree(
            self._state.as_ref(),
            self._process.as_ref(),
            crate::relaunch_ledger::ledger_clock(&self._ledger).as_ref(),
            &self._claim,
            &self.local_trees,
            tree,
        )
    }
    fn deregister_tree(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        registry::deregister_tree(self._state.as_ref(), &self.local_trees, tree)
    }
    fn list_registered_trees(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<
        Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        registry::list_registered_trees(self._state.as_ref(), scope)
    }
    fn current_claim_epoch(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
        resource_identity: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        claim::current_epoch(self._state.as_ref(), scope, resource_identity)
    }
    fn persist_stop_intent(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
        reason: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        quiesce::write_stop_intent(self._state.as_ref(), scope, true, reason)
    }
    fn resume_intent(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        quiesce::write_stop_intent(self._state.as_ref(), scope, false, "resume")
    }
    fn quiesce(
        &self,
        event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    ) -> Result<
        (
            wefton_contracts::platform_recovery_records::RecoveryFlushResult,
            Vec<wefton_contracts::platform_tree_records::TreeCloseResult>,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        let res = quiesce(self, event)?;
        Ok((res.flush, res.close))
    }
    fn acquire_claim(
        &self,
        request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        claim::acquire(
            request,
            &self._ledger,
            &*self._state,
            &self._claim,
            &|tree| self.prune_if_dead(request, tree),
        )
    }
    fn release_claim(
        &self,
        request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        claim::release(
            request,
            &self._ledger,
            &*self._state,
            &self._claim,
            |project, claim_ref| {
                registry::claim_has_live_trees(
                    self._state.as_ref(),
                    &self.local_trees,
                    project,
                    claim_ref,
                )
            },
        )
    }
    fn liveness(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(liveness::probe_tree_liveness(
            self._process.as_ref(),
            crate::relaunch_ledger::ledger_clock(&self._ledger).as_ref(),
            request,
        ))
    }
    fn close(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(liveness::tree_close(
            self._process.as_ref(),
            crate::relaunch_ledger::ledger_clock(&self._ledger).as_ref(),
            request,
        ))
    }
}

impl Supervisor {
    /// A registered tree left by a session that ended without deregistering
    /// it (its process was killed) is pruned once a fresh probe confirms all
    /// its processes are gone. Returns whether it was pruned; a live or
    /// unconfirmed tree stays and keeps the resource busy.
    fn prune_if_dead(
        &self,
        request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessStatus};
        let clock = crate::relaunch_ledger::ledger_clock(&self._ledger);
        let live = liveness::probe_tree_liveness(
            self._process.as_ref(),
            clock.as_ref(),
            &TreeLivenessRequest {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: tree.scope.clone(),
                reason_code: request.reason_code.clone(),
                tree: tree.clone(),
                fresh: true,
                deadline: request.deadline.clone(),
            },
        );
        if !matches!(live.status, TreeLivenessStatus::Dead) {
            return Ok(false);
        }
        registry::deregister_tree(self._state.as_ref(), &self.local_trees, tree)
    }
}

impl wefton_feature_ports::lifecycle_events::LifecycleEvents for Supervisor {
    fn dispatch_event(
        &self,
        event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    ) -> Result<
        wefton_contracts::platform_recovery_records::LifecycleEventResult,
        wefton_foundation::core_error::WeftonError,
    > {
        events::dispatch_event(self._state.as_ref(), event)
    }
    fn admit_relaunch(
        &self,
        record: &wefton_contracts::platform_recovery_records::RelaunchAttemptRecord,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RelaunchAdmissionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        events::admit_relaunch(self, record)
    }
}

#[derive(Clone)]
struct ClockState {
    clock: wefton_contracts::platform_policy_records::OperationClock,
    sample: wefton_execution_ports::clock::PairedSample,
}

fn clock_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details: Default::default(),
    }
}

impl wefton_feature_ports::lifecycle_events::LifecycleClocks for Supervisor {
    fn start_clock(
        &self,
        operation_id: &str,
        scope: &wefton_contracts::platform_records::PlatformScope,
        owner_epoch: u64,
        phase: &str,
        budget_ms: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_records::{
            ClockEvidence, interface_revision, schema_version,
        };
        use wefton_foundation::core_error::ErrorCode;
        if operation_id.is_empty() || budget_ms == 0 {
            return Err(clock_error(
                ErrorCode::InvalidInput,
                "invalid clock operation or budget",
            ));
        }
        let mut states = self
            .clocks
            .lock()
            .map_err(|_| clock_error(ErrorCode::IntegrityFailure, "clock state unavailable"))?;
        if states.contains_key(operation_id) {
            return Err(clock_error(
                ErrorCode::Conflict,
                "clock operation already exists",
            ));
        }
        let source = crate::relaunch_ledger::ledger_clock(&self._ledger);
        let boot = source.boot_identity()?;
        let sample = source.paired_sample()?;
        let boot_after = source.boot_identity()?;
        if boot.is_empty()
            || boot != boot_after
            || sample.boot_identity != boot
            || !matches!(
                sample.source.as_str(),
                "LinuxBoottimeMonotonic" | "WindowsInterruptTimes" | "MacContinuousAbsolute"
            )
            || sample.evidence != ClockEvidence::Verified
            || sample.total_ms_incl_suspend < sample.awake_ms
        {
            return Err(clock_error(ErrorCode::Unsupported, "clock_unconfirmed"));
        }
        let clock = wefton_contracts::platform_policy_records::OperationClock {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: operation_id.into(),
            scope: scope.clone(),
            reason_code: "clock".into(),
            operation_id: operation_id.into(),
            boot_identity: boot.clone(),
            owner_epoch,
            started_utc: sample.wall_utc,
            remaining_ms: budget_ms,
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            absolute_not_after_utc: None,
            phase: phase.into(),
            cancel_revision: 0,
            clock_evidence: ClockEvidence::VerifiedWithBaseline {
                boot_identity: boot,
                source: sample.source.clone(),
                sampled_utc: sample.wall_utc,
                awake_ms: sample.awake_ms,
                suspend_inclusive_ms: sample.total_ms_incl_suspend,
            },
        };
        states.insert(
            operation_id.into(),
            ClockState {
                clock: clock.clone(),
                sample,
            },
        );
        Ok(clock)
    }
    fn clock(
        &self,
        operation_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut states = self.clocks.lock().map_err(|_| {
            clock_error(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "clock state unavailable",
            )
        })?;
        let state = states.get_mut(operation_id).ok_or_else(|| {
            clock_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "unknown clock operation",
            )
        })?;
        self.update_clock(state)?;
        Ok(state.clock.clone())
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut states = self.clocks.lock().map_err(|_| {
            clock_error(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "clock state unavailable",
            )
        })?;
        let state = states.get_mut(&clock.operation_id).ok_or_else(|| {
            clock_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "unknown clock operation",
            )
        })?;
        if state.clock.boot_identity != clock.boot_identity
            || state.clock.scope != clock.scope
            || state.clock.owner_epoch != clock.owner_epoch
        {
            return Err(clock_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "clock identity mismatch",
            ));
        }
        if clock.clock_evidence != state.clock.clock_evidence {
            return Err(clock_error(
                wefton_foundation::core_error::ErrorCode::Unsupported,
                "clock_unconfirmed",
            ));
        }
        state.clock.remaining_ms = state.clock.remaining_ms.min(clock.remaining_ms);
        if let Some(deadline) = clock.absolute_not_after_utc {
            state.clock.absolute_not_after_utc = Some(
                state
                    .clock
                    .absolute_not_after_utc
                    .map_or(deadline, |old| old.min(deadline)),
            );
        }
        self.update_clock(state)
    }
}

impl Supervisor {
    fn update_clock(
        &self,
        state: &mut ClockState,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_policy_records::{
            ClockReconcileResult, ClockReconcileStatus,
        };
        use wefton_contracts::platform_records::ClockEvidence;
        let source = crate::relaunch_ledger::ledger_clock(&self._ledger);
        let boot = source.boot_identity();
        let sample = source.paired_sample();
        let boot_after = source.boot_identity();
        let mut status = ClockReconcileStatus::ClockUnconfirmed;
        if let (Ok(boot), Ok(sample), Ok(boot_after)) = (boot, sample, boot_after) {
            let baseline_valid = match &state.clock.clock_evidence {
                ClockEvidence::VerifiedWithBaseline {
                    boot_identity,
                    source,
                    sampled_utc,
                    awake_ms,
                    suspend_inclusive_ms,
                } => {
                    boot_identity == &state.clock.boot_identity
                        && boot_identity == &boot
                        && boot == boot_after
                        && sample.boot_identity == boot
                        && source == &sample.source
                        && source == &state.sample.source
                        && state.sample.boot_identity == boot
                        && matches!(
                            source.as_str(),
                            "LinuxBoottimeMonotonic"
                                | "WindowsInterruptTimes"
                                | "MacContinuousAbsolute"
                        )
                        && *sampled_utc == state.clock.started_utc
                        && suspend_inclusive_ms >= awake_ms
                        && awake_ms.checked_add(state.clock.elapsed_awake_ms)
                            == Some(state.sample.awake_ms)
                        && suspend_inclusive_ms
                            .checked_add(state.clock.elapsed_awake_ms)
                            .and_then(|v| v.checked_add(state.clock.elapsed_suspend_ms))
                            == Some(state.sample.total_ms_incl_suspend)
                }
                _ => false,
            };
            let awake = sample.awake_ms.checked_sub(state.sample.awake_ms);
            let total = sample
                .total_ms_incl_suspend
                .checked_sub(state.sample.total_ms_incl_suspend);
            if baseline_valid
                && sample.evidence == ClockEvidence::Verified
                && sample.total_ms_incl_suspend >= sample.awake_ms
                && let Some((awake, total, suspend)) = awake
                    .zip(total)
                    .and_then(|(a, t)| t.checked_sub(a).map(|s| (a, t, s)))
            {
                let elapsed_awake =
                    state
                        .clock
                        .elapsed_awake_ms
                        .checked_add(awake)
                        .ok_or_else(|| {
                            clock_error(
                                wefton_foundation::core_error::ErrorCode::Unsupported,
                                "clock_unconfirmed",
                            )
                        })?;
                let elapsed_suspend = state
                    .clock
                    .elapsed_suspend_ms
                    .checked_add(suspend)
                    .ok_or_else(|| {
                        clock_error(
                            wefton_foundation::core_error::ErrorCode::Unsupported,
                            "clock_unconfirmed",
                        )
                    })?;
                state.clock.remaining_ms = state.clock.remaining_ms.saturating_sub(total);
                if let Some(deadline) = state.clock.absolute_not_after_utc {
                    let remaining = deadline.duration_since(sample.wall_utc).unwrap_or_default();
                    state.clock.remaining_ms = state
                        .clock
                        .remaining_ms
                        .min(u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX));
                }
                state.clock.elapsed_awake_ms = elapsed_awake;
                state.clock.elapsed_suspend_ms = elapsed_suspend;
                state.sample = sample;
                status = if state.clock.remaining_ms == 0 {
                    ClockReconcileStatus::Expired
                } else {
                    ClockReconcileStatus::WithinDeadline
                };
            }
        }
        if status == ClockReconcileStatus::ClockUnconfirmed {
            state.clock.clock_evidence = ClockEvidence::Unconfirmed;
        }
        let c = &state.clock;
        Ok(ClockReconcileResult {
            interface_revision: c.interface_revision.clone(),
            schema_version: c.schema_version,
            request_id: c.request_id.clone(),
            scope: c.scope.clone(),
            reason_code: c.reason_code.clone(),
            status,
            remaining_ms: c.remaining_ms,
            elapsed_awake_ms: c.elapsed_awake_ms,
            elapsed_suspend_ms: c.elapsed_suspend_ms,
            clock_evidence: c.clock_evidence.clone(),
            evidence_ref: None,
        })
    }
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let ledger = std::sync::Arc::new(crate::relaunch_ledger::relaunch_ledger(
        _state.state.clone(),
        _execution.clock.clone(),
    ));
    let owner = supervisor(
        _state.state.clone(),
        _execution.process.clone(),
        _execution.backend.clone(),
        _services.clone(),
        _services.clone(),
        _services.clone(),
        ledger,
    );
    let owner = std::sync::Arc::new(owner);
    wefton_feature_ports::compose::bind_service_pair(
        _services,
        wefton_feature_ports::compose::BoundService::Lifecycle(owner.clone()),
        wefton_feature_ports::compose::BoundService::LifecycleClocks(owner),
    )
}

pub fn run_supervisor(
    supervisor: &crate::supervisor::Supervisor,
    data_dir: &std::path::Path,
    events: &dyn wefton_execution_ports::os_events::OsEventSource,
    owner: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    events::run_supervisor(supervisor, data_dir, events, owner)
}

pub fn request_coordinator(
    supervisor: &crate::supervisor::Supervisor,
    scope: &wefton_contracts::platform_records::PlatformScope,
    reason: crate::supervisor::CoordinatorReason,
) -> Result<crate::supervisor::CoordinatorAdmission, wefton_foundation::core_error::WeftonError> {
    events::request_coordinator(supervisor, scope, reason)
}

pub fn recover(
    supervisor: &crate::supervisor::Supervisor,
    request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
) -> Result<
    wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
    wefton_foundation::core_error::WeftonError,
> {
    events::recover(supervisor, request)
}

pub fn admit_relaunch_with_policy(
    supervisor: &crate::supervisor::Supervisor,
    policy: &crate::relaunch_ledger::RelaunchPolicy,
    record: &wefton_contracts::platform_recovery_records::RelaunchAttemptRecord,
    claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
) -> Result<
    wefton_contracts::platform_recovery_records::RelaunchAdmissionResult,
    wefton_foundation::core_error::WeftonError,
> {
    events::admit_relaunch_with_policy(supervisor, policy, record, claim)
}

pub fn quiesce(
    supervisor: &crate::supervisor::Supervisor,
    event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
) -> Result<crate::supervisor::QuiesceResult, wefton_foundation::core_error::WeftonError> {
    quiesce_excluding(supervisor, event, None)
}

pub fn quiesce_excluding(
    supervisor: &crate::supervisor::Supervisor,
    event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    exclude_tree_id: Option<&str>,
) -> Result<crate::supervisor::QuiesceResult, wefton_foundation::core_error::WeftonError> {
    quiesce::quiesce_excluding(supervisor, event, exclude_tree_id)
}

pub fn idle_exit_due(
    _state: wefton_execution_ports::platform::ResourceWorkState,
    _idle_ms: u64,
) -> bool {
    matches!(
        _state,
        wefton_execution_ports::platform::ResourceWorkState::NoActiveOrPendingWork
    ) && _idle_ms >= idle_quiesce_delay_ms()
}

#[cfg(test)]
pub(crate) fn stop_intent_revision_under_project_lock() -> u64 {
    0
}

pub fn persist_stop_intent(
    supervisor: &crate::supervisor::Supervisor,
    scope: &wefton_contracts::platform_records::PlatformScope,
    reason: crate::supervisor::StopIntentReason,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    quiesce::write_stop_intent(
        supervisor._state.as_ref(),
        scope,
        true,
        quiesce::stop_reason_str(&reason),
    )
}

pub fn resume_intent(
    supervisor: &crate::supervisor::Supervisor,
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    quiesce::write_stop_intent(supervisor._state.as_ref(), scope, false, "resume")
}

pub fn is_stop_intent_active(
    supervisor: &crate::supervisor::Supervisor,
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Ok(quiesce::read_stop_intent(supervisor._state.as_ref(), scope)?.active)
}

pub fn idle_quiesce_delay_ms() -> u64 {
    60_000
}

pub fn shutdown_ceiling_ms() -> u64 {
    5_000
}

pub fn loser_exit_bound_ms() -> u64 {
    2_000
}
