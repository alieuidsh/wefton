#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaderState {
    Live,
    Expired,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderStatus {
    pub project_id: String,
    pub holder_agent_id: Option<String>,
    pub holder_actor: Option<String>,
    pub epoch: Option<u64>,
    pub acquired_at: Option<std::time::SystemTime>,
    pub expires_at: Option<std::time::SystemTime>,
    pub remaining_seconds: u64,
    pub state: crate::leadership::LeaderState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaderSource {
    Lease,
    Policy,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentLeader {
    pub leader_id: String,
    pub epoch: Option<u64>,
    pub agent: Option<crate::agent_registry::AgentRecord>,
    pub source: crate::leadership::LeaderSource,
}

struct LeaderTreeOwnership {
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    claim: wefton_contracts::platform_tree_records::LifecycleClaim,
    tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    tree_registered: std::sync::atomic::AtomicBool,
    claim_released: std::sync::atomic::AtomicBool,
}

impl LeaderTreeOwnership {
    fn release(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use std::sync::atomic::Ordering;
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_contracts::platform_tree_records::LifecycleClaimStatus;
        use wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest;
        use wefton_foundation::core_error::ErrorCode;
        if self.claim_released.load(Ordering::SeqCst) {
            return Ok(());
        }
        if self.tree_registered.load(Ordering::SeqCst) {
            let _ = self.lifecycle.deregister_tree(&self.tree)?;
            self.tree_registered.store(false, Ordering::SeqCst);
        }
        let req = LifecycleClaimReleaseRequest {
            interface_revision: self.claim.interface_revision.clone(),
            schema_version: self.claim.schema_version,
            request_id: format!("leader-release:{}", self.claim.claim_ref),
            scope: self.claim.scope.clone(),
            reason_code: "leader_release".into(),
            operation_id: format!("leader-release:{}", self.claim.claim_ref),
            requester_identity: self.claim.owner_identity.clone(),
            deadline: PlatformDeadline {
                operation_id: format!("leader-release:{}", self.claim.claim_ref),
                phase: "leader_release".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: self.claim.data_dir_identity.clone(),
            owner_identity: self.claim.owner_identity.clone(),
            owner_epoch: self.claim.owner_epoch,
            fencing_revision: self.claim.fencing_revision,
            resource_identity: self.claim.resource_identity.clone(),
            claim_ref: self.claim.claim_ref.clone(),
        };
        let res = self.lifecycle.release_claim(&req)?;
        if res.status != LifecycleClaimStatus::Released {
            return Err(refusal(
                ErrorCode::Conflict,
                "leader lifecycle claim release unconfirmed / 領導者生命週期宣告釋放未確認",
                "lifecycle_claim_release_unconfirmed",
            ));
        }
        self.claim_released.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for LeaderTreeOwnership {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[derive(Clone)]
pub struct LeaderLifecycle {
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    runner_host: std::sync::Arc<dyn wefton_execution_ports::runner_host::RunnerHostPort>,
    scope: wefton_contracts::platform_records::PlatformScope,
    changing: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    held: std::sync::Arc<
        std::sync::Mutex<std::collections::BTreeMap<String, std::sync::Arc<LeaderTreeOwnership>>>,
    >,
}

// Do not let a clone remove another operation's staged ownership while
// the file locks are dropped. Never hold the map mutex over a wait.
struct Change<'a>(&'a LeaderLifecycle, &'a str);

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0
            .changing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(self.1);
    }
}

impl LeaderLifecycle {
    fn begin<'a>(
        &'a self,
        project: &'a str,
    ) -> Result<Change<'a>, wefton_foundation::core_error::WeftonError> {
        if !self
            .changing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(project.into())
        {
            return Err(refusal(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "leadership change in progress",
                "lifecycle_claim_busy",
            ));
        }
        Ok(Change(self, project))
    }

    pub fn new(
        lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
        clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
        runner_host: std::sync::Arc<dyn wefton_execution_ports::runner_host::RunnerHostPort>,
        scope: wefton_contracts::platform_records::PlatformScope,
    ) -> Self {
        Self {
            lifecycle,
            clock,
            runner_host,
            scope,
            changing: Default::default(),
            held: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        }
    }

    fn register_leader(
        &self,
        project_id: &str,
        agent_id: &str,
        epoch: u64,
        now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_contracts::platform_records::{
            ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
        };
        use wefton_contracts::platform_tree_records::{
            AssignmentStatus, LifecycleClaimStatus, ProcessTreeIdentity, SupervisionMechanism,
        };
        use wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest;
        use wefton_foundation::core_error::ErrorCode;

        let boot_identity = self.clock.boot_identity()?;
        if boot_identity.is_empty() {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "boot identity unavailable for leader registration / 領導者註冊無法取得開機識別",
                "leader_boot_identity_missing",
            ));
        }
        let root_pid = self.runner_host.self_pid()?;
        if root_pid == 0 {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "leader process pid is zero / 領導者處理程序 PID 為零",
                "leader_pid_invalid",
            ));
        }
        let root_start_identity = self
            .runner_host
            .owner_start_identity(root_pid)?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                refusal(
                    ErrorCode::IntegrityFailure,
                    "leader process start identity unavailable / 無法取得領導者處理程序啟動識別",
                    "leader_start_identity_missing",
                )
            })?;

        // Release any prior local leadership ownership on this project held by this handle,
        // retaining it in `held` if release fails so retry remains possible.
        let prior = self
            .held
            .lock()
            .map_err(|_| {
                refusal(
                    ErrorCode::IntegrityFailure,
                    "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                    "leader_lifecycle_poisoned",
                )
            })?
            .get(project_id)
            .cloned();
        if let Some(old) = prior {
            old.release()?;
            self.held
                .lock()
                .map_err(|_| {
                    refusal(
                        ErrorCode::IntegrityFailure,
                        "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                        "leader_lifecycle_poisoned",
                    )
                })?
                .remove(project_id);
        }

        let scope = PlatformScope {
            project_id: Some(project_id.to_owned()),
            ..self.scope.clone()
        };
        let resource_identity = format!("leader:{project_id}");
        let expected_fencing_revision = self
            .lifecycle
            .current_claim_epoch(&scope, &resource_identity)?;
        let owner_epoch = epoch.max(1);
        let op_id = format!("leader-acquire:{project_id}:{agent_id}:{owner_epoch}");
        let acquire_req = LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: op_id.clone(),
            scope: scope.clone(),
            reason_code: "leader_acquire".into(),
            operation_id: op_id.clone(),
            requester_identity: agent_id.to_owned(),
            deadline: PlatformDeadline {
                operation_id: op_id,
                phase: "leader_acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: agent_id.to_owned(),
            owner_epoch,
            expected_fencing_revision,
            resource_identity,
        };
        let claim_res = self.lifecycle.acquire_claim(&acquire_req)?;
        let claim = match (claim_res.status, claim_res.claim) {
            (LifecycleClaimStatus::Acquired, Some(claim)) => claim,
            (LifecycleClaimStatus::Busy, _) => {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "leader lifecycle claim is busy / 領導者生命週期宣告正被佔用",
                    "lifecycle_claim_busy",
                ));
            }
            (LifecycleClaimStatus::Stale, _) => {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "leader lifecycle claim epoch is stale / 領導者生命週期宣告紀元已過期",
                    "lifecycle_claim_stale",
                ));
            }
            _ => {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "leader lifecycle claim unconfirmed / 領導者生命週期宣告未確認",
                    "lifecycle_claim_unconfirmed",
                ));
            }
        };

        let supervision_ref = format!("leader:{project_id}:{boot_identity}:{root_pid}");
        let tree = ProcessTreeIdentity {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: format!("leader-tree:{project_id}:{agent_id}:{owner_epoch}"),
            scope,
            reason_code: "leader_acquire".into(),
            tree_id: format!("leader:{project_id}"),
            work_identity_ref: format!("leader:{project_id}:{agent_id}:epoch-{owner_epoch}"),
            owner_epoch,
            boot_identity,
            root_pid,
            root_start_identity,
            supervision_ref: supervision_ref.clone(),
            supervision_mechanism: SupervisionMechanism::ProcessGroup,
            assignment_status: AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: supervision_ref,
            lifecycle_claim_ref: claim.claim_ref.clone(),
            backend_invocation_id: format!("leader:{project_id}:{agent_id}"),
            launch_version_ref: "leader".into(),
            created_at: now,
            last_verified_at: now,
        };
        let ownership = std::sync::Arc::new(LeaderTreeOwnership {
            lifecycle: self.lifecycle.clone(),
            claim,
            tree: tree.clone(),
            tree_registered: std::sync::atomic::AtomicBool::new(false),
            claim_released: std::sync::atomic::AtomicBool::new(false),
        });
        match self.lifecycle.register_tree(&tree) {
            Ok(reg)
                if reg.status
                    == wefton_contracts::platform_tree_records::TreeRegistrationStatus::Registered =>
            {
                ownership
                    .tree_registered
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(_) => {
                let _ = ownership.release();
                return Err(refusal(
                    ErrorCode::Conflict,
                    "leader tree registration unconfirmed / 領導者處理程序樹註冊未確認",
                    "lifecycle_tree_registration_unconfirmed",
                ));
            }
            Err(error) => {
                let _ = ownership.release();
                return Err(error);
            }
        }
        self.held
            .lock()
            .map_err(|_| {
                refusal(
                    ErrorCode::IntegrityFailure,
                    "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                    "leader_lifecycle_poisoned",
                )
            })?
            .insert(project_id.to_owned(), ownership);
        Ok(())
    }

    fn owns(
        &self,
        project: &str,
        agent: &str,
        epoch: u64,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        use std::sync::atomic::Ordering;
        Ok(self
            .held
            .lock()
            .map_err(|_| {
                refusal(
                    wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                    "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                    "leader_lifecycle_poisoned",
                )
            })?
            .get(project)
            .is_some_and(|held| {
                held.claim.owner_identity == agent
                    && held.claim.owner_epoch == epoch
                    && held.tree_registered.load(Ordering::SeqCst)
                    && !held.claim_released.load(Ordering::SeqCst)
            }))
    }

    fn release_leader(
        &self,
        project_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::ErrorCode;
        let held = self
            .held
            .lock()
            .map_err(|_| {
                refusal(
                    ErrorCode::IntegrityFailure,
                    "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                    "leader_lifecycle_poisoned",
                )
            })?
            .get(project_id)
            .cloned();
        if let Some(ownership) = held {
            ownership.release()?;
            self.held
                .lock()
                .map_err(|_| {
                    refusal(
                        ErrorCode::IntegrityFailure,
                        "leader lifecycle state poisoned / 領導者生命週期狀態已損毀",
                        "leader_lifecycle_poisoned",
                    )
                })?
                .remove(project_id);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Leadership {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    leases: crate::lease_store::LeaseStore,
    lifecycle: Option<LeaderLifecycle>,
}

impl Leadership {
    pub fn with_lifecycle(mut self, lifecycle: LeaderLifecycle) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }
}

pub fn leadership(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    leases: crate::lease_store::LeaseStore,
) -> crate::leadership::Leadership {
    Leadership {
        state,
        leases,
        lifecycle: None,
    }
}

pub fn leader_status(
    leadership: &crate::leadership::Leadership,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<crate::leadership::LeaderStatus, wefton_foundation::core_error::WeftonError> {
    let lease = crate::lease_store::lease_status(&leadership.leases, project_id, now)?;
    Ok(match lease {
        None => LeaderStatus {
            project_id: project_id.to_string(),
            holder_agent_id: None,
            holder_actor: None,
            epoch: None,
            acquired_at: None,
            expires_at: None,
            remaining_seconds: 0,
            state: LeaderState::None,
        },
        Some(view) => LeaderStatus {
            project_id: project_id.to_string(),
            holder_agent_id: Some(view.leader_id),
            holder_actor: Some(view.actor),
            epoch: Some(view.epoch),
            acquired_at: view.acquired_at,
            expires_at: Some(view.expires_at),
            remaining_seconds: view.remaining_seconds,
            state: if view.live {
                LeaderState::Live
            } else {
                LeaderState::Expired
            },
        },
    })
}

fn refusal(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: format!("{message} (reason: {reason})"),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]
        .into(),
    }
}

pub fn acquire_leadership(
    leadership: &crate::leadership::Leadership,
    project_id: &str,
    agent_id: &str,
    actor: &str,
    ttl: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    if project_id.is_empty() || agent_id.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "project and agent are required",
            "invalid_input",
        ));
    }
    // The person arm; the agent itself bootstraps below. No live holder is
    // decided here (acquire is the holder-making act), so this answers
    // exactly the person question through may_lead.
    let human = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    });
    let own_agent = wefton_policy_rules::rbac::agent_id_of(actor).as_deref() == Some(agent_id);
    if !human && !own_agent {
        return Err(refusal(
            ErrorCode::Forbidden,
            "only a human or the agent itself may acquire leadership",
            "actor_not_allowed",
        ));
    }
    let record = leadership
        .state
        .project_store(project_id)?
        .get("agents", agent_id)?
        .ok_or_else(|| {
            refusal(
                ErrorCode::InvalidInput,
                "the agent is not in this project",
                "agent_not_found",
            )
        })?;
    let text = |key: &str| match record.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if text("projectId").is_some_and(|owner| owner != project_id) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "the agent is not in this project",
            "agent_not_found",
        ));
    }
    if text("status") == Some("RETIRED") {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "a retired agent cannot lead",
            "agent_retired",
        ));
    }
    if text("role") != Some("leader") {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "only a leader-role agent can lead",
            "not_leader_role",
        ));
    }
    let Some(lifecycle) = &leadership.lifecycle else {
        return crate::lease_store::acquire_lease(
            &leadership.leases,
            project_id,
            agent_id,
            actor,
            ttl,
            now,
        );
    };
    let _change = lifecycle.begin(project_id)?;
    // Predict the generation without holding E/P. Revalidate the snapshot
    // after the claim and tree waits and before touching a lease.
    let current = crate::lease_store::current_lease(&leadership.leases, project_id, now)?;
    let conflict = current
        .as_ref()
        .is_some_and(|lease| lease.live && lease.leader_id != agent_id);
    let epoch = match current {
        Some(ref lease) if lease.live => lease.epoch,
        Some(ref lease) => lease.epoch.checked_add(1).ok_or_else(|| {
            refusal(
                ErrorCode::IntegrityFailure,
                "leader epoch overflow / 領導者紀元溢位",
                "leader_epoch_overflow",
            )
        })?,
        None => 1,
    };
    let stage = !conflict && !lifecycle.owns(project_id, agent_id, epoch)?;
    if stage {
        lifecycle.register_leader(project_id, agent_id, epoch, now)?;
    }
    let mut written = false;
    let result = with_lease_locks(leadership, project_id, |auth| {
        unchanged(leadership, project_id, now, &current)?;
        let result = crate::lease_store::acquire_lease_with(
            &leadership.leases,
            project_id,
            agent_id,
            actor,
            ttl,
            now,
            Some(auth),
        );
        written = result.is_ok();
        result
    });
    if !written && stage {
        lifecycle.release_leader(project_id)?;
    }
    result
}

fn unchanged(
    service: &Leadership,
    project: &str,
    now: std::time::SystemTime,
    prior: &Option<crate::lease_store::LeaseCurrent>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if crate::lease_store::current_lease(&service.leases, project, now)? != *prior {
        return Err(refusal(
            wefton_foundation::core_error::ErrorCode::Conflict,
            "leadership changed during claim",
            "lifecycle_claim_stale",
        ));
    }
    Ok(())
}

type LeaseResult =
    Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError>;

fn with_lease_locks(
    service: &Leadership,
    project: &str,
    body: impl FnOnce(&crate::lease_store::AuthorityGuard) -> LeaseResult,
) -> LeaseResult {
    let auth = crate::lease_store::acquire_authority(service.state.store())?;
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
        service.state.store(),
        project,
    )?;
    let result = body(&auth);
    lock.release()?;
    auth.release()?;
    result
}

#[rustfmt::skip]
fn holder_for_actor(
    leadership: &Leadership,
    project_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Ok(judged_holder(leadership, project_id, actor, now)?.holder)
}

/// The seat generation the caller judged: holder and epoch, captured once so
/// the write releases exactly this lease, never whoever holds the seat if it
/// moved in between.
struct JudgedLease {
    holder: String,
    epoch: u64,
}

fn judged_holder(
    leadership: &Leadership,
    project_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<JudgedLease, wefton_foundation::core_error::WeftonError> {
    let lease = crate::lease_store::lease_status(&leadership.leases, project_id, now)?.ok_or_else(
        || {
            refusal(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "not lease holder",
                "not_lease_holder",
            )
        },
    )?;
    // Only the recorded holder acts as the holder. The recorded granting or
    // transferring actor grants no holder power: a human initiator loses it
    // at transfer, and humans operate on any seat through the explicit
    // operator path instead.
    if wefton_policy_rules::rbac::agent_id_of(actor).as_deref() != Some(lease.leader_id.as_str()) {
        return Err(refusal(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "not lease holder",
            "not_lease_holder",
        ));
    }
    Ok(JudgedLease {
        holder: lease.leader_id,
        epoch: lease.epoch,
    })
}

fn operator_may(
    leadership: &Leadership,
    project_id: &str,
    action: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    // Break-glass for the top authority: a person, or the agent that holds
    // the project's live lease now. The acting operator is recorded in the
    // audit record, never as the holder.
    let holder = crate::lease_store::current_lease(&leadership.leases, project_id, now)?
        .filter(|lease| lease.live)
        .map(|lease| lease.leader_id);
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: holder.as_deref(),
    }) {
        return Ok(());
    }
    Err(wefton_policy_rules::lead::leader_required(
        action,
        Some(project_id),
        holder.as_deref(),
    ))
}

#[rustfmt::skip]
pub fn renew_leadership(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _actor: &str,
    _ttl: std::time::Duration,
    _now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    renew_leadership_for(_leadership, _project_id, None, _actor, _ttl, _now)
}

/// Explicit prolong of the named seat (default: the current holder). Acting
/// already keep-alives with the default time-to-live; renew is for choosing
/// a time-to-live. Only the holder agent renews its own seat; anybody else
/// (including the recorded granting actor) is refused and told who holds it.
pub fn renew_leadership_for(
    leadership: &crate::leadership::Leadership,
    project_id: &str,
    seat: Option<&str>,
    actor: &str,
    ttl: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    leadership.state.project_store(project_id)?;
    let auth = crate::lease_store::acquire_authority(leadership.state.store())?;
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
        leadership.state.store(),
        project_id,
    )?;
    let lease = crate::lease_store::lease_status(&leadership.leases, project_id, now)?.ok_or_else(
        || {
            refusal(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "not lease holder",
                "not_lease_holder",
            )
        },
    )?;
    let seat = seat.unwrap_or(lease.leader_id.as_str());
    let holder = lease.leader_id.as_str();
    let yours =
        seat == holder && wefton_policy_rules::rbac::agent_id_of(actor).as_deref() == Some(holder);
    if !yours {
        let mut error = refusal(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            &format!(
                "not lease holder: the seat is held by {holder} for {}; renew as the holder",
                lease.actor
            ),
            "not_lease_holder",
        );
        error.details.insert(
            "holderAgentId".into(),
            wefton_foundation::core_error::JsonValue::String(holder.to_string()),
        );
        error.details.insert(
            "holderActor".into(),
            wefton_foundation::core_error::JsonValue::String(lease.actor.clone()),
        );
        lock.release()?;
        auth.release()?;
        return Err(error);
    }
    let result = crate::lease_store::renew_lease_with(
        &leadership.leases,
        project_id,
        holder,
        actor,
        ttl,
        now,
        Some(&auth),
    );
    lock.release()?;
    auth.release()?;
    result
}

// No E or P across lifecycle operations. A failed store write can leave
// the old lease live. Restore its ownership only for that generation, never
// after a committed expiry (including an audit failure) or a handoff.
fn relinquish(
    service: &Leadership,
    project: &str,
    now: std::time::SystemTime,
    validate: impl Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
    write: impl FnOnce(&crate::lease_store::AuthorityGuard) -> LeaseResult,
) -> LeaseResult {
    let Some(lc) = &service.lifecycle else {
        return with_lease_locks(service, project, |auth| {
            validate()?;
            write(auth)
        });
    };
    let _change = lc.begin(project)?;
    let prior = crate::lease_store::current_lease(&service.leases, project, now)?;
    let release = validate()?;
    if release {
        lc.release_leader(project)?;
    }
    let mut result = with_lease_locks(service, project, |auth| {
        unchanged(service, project, now, &prior)?;
        validate()?;
        write(auth)
    });
    if !release {
        return result;
    }
    if let Err(error) = &mut result
        && let Some(old) = prior
        && crate::lease_store::current_lease(&service.leases, project, now)?
            .is_some_and(|v| v.live && v.epoch == old.epoch && v.leader_id == old.leader_id)
        && let Err(repair) = lc.register_leader(project, &old.leader_id, old.epoch, now)
    {
        error.details.insert(
            "lifecycle_restore_error".into(),
            wefton_foundation::core_error::JsonValue::String(repair.message),
        );
    }
    result
}

pub fn release_leadership(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _actor: &str,
    _now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    _leadership.state.project_store(_project_id)?;
    // Judge the seat generation once; the write releases exactly it.
    let judged = judged_holder(_leadership, _project_id, _actor, _now)?;
    relinquish(
        _leadership,
        _project_id,
        _now,
        || holder_for_actor(_leadership, _project_id, _actor, _now).map(|_| true),
        |auth| {
            crate::lease_store::release_lease_with(crate::lease_store::ReleaseTerms {
                leases: &_leadership.leases,
                project_id: _project_id,
                agent_id: &judged.holder,
                actor: _actor,
                now: _now,
                held: Some(auth),
                operator: false,
                expected_epoch: Some(judged.epoch),
            })
        },
    )
}

/// Explicit operator release of any seat, by a person or the project
/// leader. The acting operator is recorded as an operator in the audit
/// record, never as the holder.
pub fn release_leadership_as_operator(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _actor: &str,
    _now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    _leadership.state.project_store(_project_id)?;
    // Judge the seat generation once; the write releases exactly it, never
    // whoever holds the seat if a transfer moved it in between.
    let judged = crate::lease_store::lease_status(&_leadership.leases, _project_id, _now)?
        .map(|lease| JudgedLease {
            holder: lease.leader_id,
            epoch: lease.epoch,
        })
        .ok_or_else(|| {
            refusal(
                ErrorCode::NotFound,
                "no leader lease. Check wefton leader status --project <id>",
                "lease_missing",
            )
        });
    // Authorize after the judged read: a seat moved before this check refuses
    // the former holder, one moved after it no longer matches the epoch.
    operator_may(
        _leadership,
        _project_id,
        "leader release --force",
        _actor,
        _now,
    )?;
    let holder = || {
        crate::lease_store::lease_status(&_leadership.leases, _project_id, _now)?
            .map(|lease| lease.leader_id)
            .ok_or_else(|| {
                refusal(
                    ErrorCode::NotFound,
                    "no leader lease. Check wefton leader status --project <id>",
                    "lease_missing",
                )
            })
    };
    relinquish(
        _leadership,
        _project_id,
        _now,
        || holder().map(|_| true),
        |auth| {
            let judged = judged?;
            crate::lease_store::release_lease_with(crate::lease_store::ReleaseTerms {
                leases: &_leadership.leases,
                project_id: _project_id,
                agent_id: &judged.holder,
                actor: _actor,
                now: _now,
                held: Some(auth),
                operator: true,
                expected_epoch: Some(judged.epoch),
            })
        },
    )
}

fn validate_transfer_target(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _target_agent_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let record = _leadership
        .state
        .project_store(_project_id)?
        .get("agents", _target_agent_id)?
        .ok_or_else(|| {
            refusal(
                ErrorCode::NotFound,
                "target agent not found",
                "agent_not_found",
            )
        })?;
    let agent = crate::agent_registry::decode_agent(&record)
        .filter(|agent| {
            agent.project_id == _project_id
                && agent.status != crate::agent_registry::AgentStatus::Retired
        })
        .ok_or_else(|| {
            refusal(
                ErrorCode::InvalidInput,
                "invalid target agent",
                "agent_invalid",
            )
        })?;
    if !matches!(
        agent.role,
        wefton_policy_rules::rbac::AgentRole::Leader | wefton_policy_rules::rbac::AgentRole::Worker
    ) || (agent.role == wefton_policy_rules::rbac::AgentRole::Worker
        && agent.worktree.as_ref().is_some_and(|p| !p.is_empty()))
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid target agent",
            "agent_invalid",
        ));
    }
    Ok(())
}

pub fn transfer_leadership(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _request: &crate::lease_store::TransferRequest,
    _now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let store = _leadership.state.project_store(_project_id)?;
    let validate = || {
        check_current_leader(
            _leadership,
            store,
            &_request.actor,
            _project_id,
            "leadership.transfer",
            _now,
        )?;
        let lease = crate::lease_store::current_lease(&_leadership.leases, _project_id, _now)?
            .ok_or_else(|| {
                refusal(
                    ErrorCode::NotFound,
                    "no leader lease. Check wefton leader status --project <id>",
                    "lease_missing",
                )
            })?;
        let holder_agent = wefton_policy_rules::rbac::agent_id_of(&_request.actor).as_deref()
            == Some(lease.leader_id.as_str());
        if !holder_agent {
            // Error branching, not a gate: a person is pointed at the
            // operator path, anybody else at the holder. No live holder is
            // decided here, so this answers exactly the person question.
            let person =
                wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                    actor: &_request.actor,
                    leader_id: None,
                });
            if person {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "only the seat holder or a human operator may transfer / 只有席位持有者或人類操作員可以移交",
                    "operator_required",
                ));
            }
            return Err(refusal(
                ErrorCode::Forbidden,
                "only the current leader or a human operator may transfer",
                "not_current_leader",
            ));
        }
        require_leader(_leadership, _project_id, _request.expected_epoch, _now)?;
        validate_transfer_target(_leadership, _project_id, &_request.target_agent_id)?;
        Ok(lease.epoch == _request.expected_epoch)
    };
    relinquish(_leadership, _project_id, _now, validate, |auth| {
        crate::lease_store::replace_leader(
            &_leadership.leases,
            _project_id,
            _request,
            _now,
            auth,
            false,
        )
    })
}

/// Explicit operator transfer of any seat to another agent, by a person or
/// the project leader (the target names the handover). The acting operator
/// is recorded as an operator in the audit record, never as the holder.
pub fn transfer_leadership_as_operator(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _actor: &str,
    _target_agent_id: &str,
    _expected_epoch: u64,
    _now: std::time::SystemTime,
) -> Result<crate::lease_store::LeaseView, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    _leadership.state.project_store(_project_id)?;
    operator_may(
        _leadership,
        _project_id,
        "leader transfer --force",
        _actor,
        _now,
    )?;
    let validate = || {
        let lease = crate::lease_store::current_lease(&_leadership.leases, _project_id, _now)?
            .ok_or_else(|| {
                refusal(
                    ErrorCode::NotFound,
                    "no leader lease. Check wefton leader status --project <id>",
                    "lease_missing",
                )
            })?;
        validate_transfer_target(_leadership, _project_id, _target_agent_id)?;
        Ok(lease.epoch == _expected_epoch)
    };
    let request = crate::lease_store::TransferRequest {
        actor: _actor.to_string(),
        target_agent_id: _target_agent_id.to_string(),
        expected_epoch: _expected_epoch,
    };
    relinquish(_leadership, _project_id, _now, validate, |auth| {
        crate::lease_store::replace_leader(
            &_leadership.leases,
            _project_id,
            &request,
            _now,
            auth,
            true,
        )
    })
}

#[rustfmt::skip]
pub fn current_leader_of(
    _leadership: &crate::leadership::Leadership,
    _project_id: &str,
    _live: bool,
    _lease_only: bool,
    _now: std::time::SystemTime,
) -> Result<Option<crate::leadership::CurrentLeader>, wefton_foundation::core_error::WeftonError> {
    let store = _leadership.state.project_store(_project_id)?;
    if let Some(lease) = crate::lease_store::current_lease(&_leadership.leases, _project_id, _now)? {
        let agent = store.get("agents", &lease.leader_id)?.and_then(|row| crate::agent_registry::decode_agent(&row)).filter(|agent| agent.project_id == _project_id);
        if !_live || agent.as_ref().is_some_and(|agent| agent.status != crate::agent_registry::AgentStatus::Retired) {
            return Ok(Some(CurrentLeader { leader_id: lease.leader_id, epoch: Some(lease.epoch), agent, source: LeaderSource::Lease }));
        }
    }
    if _lease_only { return Ok(None); }
    let policy = _leadership.state.store().get("model-policy", "policy")?;
    let policy_id = policy.as_ref().and_then(|row| match row.fields.get("leaderAgentId") {
        Some(wefton_foundation::core_error::JsonValue::String(id)) => Some(id.as_str()),
        _ => None,
    });
    if let Some(id) = policy_id
        && let Some(row) = store.get("agents", id)?
        && matches!(row.fields.get("department"), None | Some(wefton_foundation::core_error::JsonValue::Null))
        && let Some(agent) = crate::agent_registry::decode_agent(&row)
        && agent.project_id == _project_id && agent.role == wefton_policy_rules::rbac::AgentRole::Leader && agent.status != crate::agent_registry::AgentStatus::Retired {
        return Ok(Some(CurrentLeader { leader_id: id.into(), epoch: None, agent: Some(agent), source: LeaderSource::Policy }));
    }
    if !_live { return Ok(None); }
    let mut agents: Vec<_> = store.list("agents", &|_| true)?.iter()
        .filter(|row| matches!(row.fields.get("department"), None | Some(wefton_foundation::core_error::JsonValue::Null)))
        .filter_map(crate::agent_registry::decode_agent)
        .filter(|agent| agent.project_id == _project_id && agent.role == wefton_policy_rules::rbac::AgentRole::Leader && (!_live || agent.status != crate::agent_registry::AgentStatus::Retired))
        .collect();
    agents.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    Ok(agents.into_iter().next().map(|agent| CurrentLeader { leader_id: agent.id.clone(), epoch: None, agent: Some(agent), source: LeaderSource::Fallback }))
}

pub fn assert_current_leader(
    _leadership: &crate::leadership::Leadership,
    _actor: &str,
    _project_id: &str,
    _action: &str,
    _now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if _action.trim().is_empty() {
        return Err(refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "action is required",
            "invalid_input",
        ));
    }
    let store = _leadership.state.project_store(_project_id)?;
    let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
        _leadership.state.store(),
        _project_id,
    )?;
    check_current_leader(_leadership, store, _actor, _project_id, _action, _now)
}

// Transfer checks eligibility before changing lifecycle ownership, then
// repeats this check under the same project guard as the lease write.
#[rustfmt::skip]
fn check_current_leader(
    _leadership: &crate::leadership::Leadership,
    store: &dyn wefton_state_ports::store::StorePort,
    _actor: &str,
    _project_id: &str,
    _action: &str,
    _now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    let Some(actor_id) = wefton_policy_rules::rbac::agent_id_of(_actor) else { return Ok(()); };
    let Some(row) = store.get("agents", &actor_id)? else { return Ok(()); };
    if !matches!(row.fields.get("department"), None | Some(JsonValue::Null)) { return Ok(()); }
    let Some(actor) = crate::agent_registry::decode_agent(&row) else { return Ok(()); };
    if actor.project_id != _project_id || actor.role != wefton_policy_rules::rbac::AgentRole::Leader { return Ok(()); }
    let current = current_leader_of(_leadership, _project_id, false, false, _now)?;
    if current.as_ref().is_none_or(|leader| leader.leader_id == actor_id) { return Ok(()); }
    let mut error = refusal(ErrorCode::Forbidden, "not current leader", "not_current_leader");
    error.details.insert("currentLeaderId".into(), current.as_ref().map_or(JsonValue::Null, |leader| JsonValue::String(leader.leader_id.clone())));
    error.details.insert("currentEpoch".into(), current.as_ref().and_then(|leader| leader.epoch).map_or(JsonValue::Null, |epoch| JsonValue::Number(JsonNumber::Unsigned(epoch))));
    let mut data = error.details.clone();
    data.insert("action".into(), JsonValue::String(_action.into()));
    let event = wefton_state_ports::audit::sanitize_audit_event(_actor, "leadership.refused", &JsonValue::String(format!("project:{_project_id}")), &JsonValue::Null, &JsonValue::Object(data), &wefton_foundation::redact::held_value_registry())?;
    _leadership.state.audit().append(&event, &mut |_| {})?;
    Err(error)
}

pub fn require_leader(
    leadership: &crate::leadership::Leadership,
    project_id: &str,
    epoch: u64,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    crate::lease_store::assert_epoch(&leadership.leases, project_id, epoch, now)
}
