use super::{SessionCoordinator, stall_dispatch::epoch_ms, turn_context_error};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wefton_contracts::stall_zero::{
    BlockedNeedV1, DispatchClaimV1, DispatchPhase, EndClass, TurnEndEvidenceV1, TurnEndV1,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::resource_grant::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::stall_zero::DispatchLedger;
use wefton_state_ports::store::StatePorts;

pub(super) const UNAVAILABLE: &str = "windows_grant_unavailable";
const DENIED: &str = "windows_grant_denied";
const TIMEOUT: &str = "windows_grant_timeout";
const NEXT: &str = "windows_grant_next_action: Obtain an authorized Windows build grant or use an approved Linux path. / 請取得授權的 Windows 建置許可，或使用已核准的 Linux 途徑。";

pub struct ResourceTurn {
    session: BrokerSession,
    permit: Arc<Permit>,
}

impl ResourceTurn {
    pub fn session(&self) -> &BrokerSession {
        &self.session
    }
}

impl Drop for ResourceTurn {
    fn drop(&mut self) {
        self.session.revoke();
        self.permit.release_unused();
    }
}

struct Permit {
    adapter: Arc<dyn GrantAdapter>,
    clock: Arc<dyn ClockPort>,
    scope: GrantScopeV1,
    status: Mutex<PermitStatus>,
    expires_at: SystemTime,
    actions: Vec<String>,
}

struct PermitStatus {
    unused: Option<GrantLeaseToken>,
    started: Option<(String, String)>,
}

impl Permit {
    fn release(&self, lease: GrantLeaseToken) {
        let now = self.clock.now();
        let deadline = now.checked_add(Duration::from_secs(2)).unwrap_or(now);
        let _ = self.adapter.release(
            GrantReleaseV1 {
                scope: self.scope.clone(),
                lease,
                release_id: format!(
                    "release:{}:{}",
                    self.scope.dispatch_id, self.scope.generation
                ),
            },
            deadline,
        );
    }

    fn release_unused(&self) {
        let token = self
            .status
            .lock()
            .ok()
            .and_then(|mut status| status.unused.take());
        if let Some(lease) = token {
            self.release(lease);
        }
    }

    fn handle(&self, call: &BrokerCallV1) -> Result<BrokerOutcomeV1, &'static str> {
        if call.resource != self.scope.resource {
            return Err(DENIED);
        }
        let now = self.clock.now();
        if now >= self.expires_at {
            return Err(TIMEOUT);
        }
        if call.operation == BrokerOperation::Require {
            return if call.action.is_none()
                && self
                    .status
                    .lock()
                    .is_ok_and(|status| status.unused.is_some() || status.started.is_some())
            {
                Ok(BrokerOutcomeV1::Available)
            } else {
                Err(UNAVAILABLE)
            };
        }
        let action = call
            .action
            .as_ref()
            .filter(|value| self.actions.contains(value))
            .ok_or(DENIED)?;
        let lease = {
            let mut status = self.status.lock().map_err(|_| UNAVAILABLE)?;
            if let Some((prior_action, job)) = &status.started {
                return if prior_action == action {
                    Ok(BrokerOutcomeV1::Started {
                        job_ref: job.clone(),
                    })
                } else {
                    Err(DENIED)
                };
            }
            status.unused.take().ok_or(UNAVAILABLE)?
        };
        let deadline = self
            .expires_at
            .min(now.checked_add(Duration::from_secs(20)).unwrap_or(now));
        match self.adapter.consume(
            GrantUseV1 {
                scope: self.scope.clone(),
                lease: lease.clone(),
                use_id: format!("use:{}:{}", self.scope.dispatch_id, self.scope.generation),
                action: action.clone(),
            },
            deadline,
        ) {
            GrantUseOutcomeV1::Started { job_ref } => {
                self.status.lock().map_err(|_| UNAVAILABLE)?.started =
                    Some((action.clone(), job_ref.clone()));
                Ok(BrokerOutcomeV1::Started { job_ref })
            }
            GrantUseOutcomeV1::Refused(_) => {
                self.release(lease);
                Err(DENIED)
            }
            // An uncertain submission may already have started the job. Do
            // not release it or submit again. The controller owns reconciliation.
            GrantUseOutcomeV1::Unavailable { code, .. } if code == TIMEOUT => Err(TIMEOUT),
            GrantUseOutcomeV1::Unavailable { .. } => Err(UNAVAILABLE),
        }
    }
}

pub type PersistGrantEnd =
    dyn Fn(&DispatchClaimV1, TurnEndEvidenceV1) -> Result<TurnEndV1, WeftonError> + Send + Sync;

pub(super) fn open(
    coordinator: &SessionCoordinator,
    claim: &DispatchClaimV1,
) -> Result<ResourceTurn, WeftonError> {
    let services = coordinator._services.clone();
    open_bound_resource(
        coordinator._store.clone(),
        coordinator._clock.clone(),
        Arc::new(move |claim, evidence| services.finish_dispatch_failure(claim, evidence)),
        &coordinator.resource_ports,
        claim,
    )
}

// Open the broker for an already authorized, admitted dispatch. The callback
// must commit through the canonical dispatch finalizer.
pub fn open_bound_resource(
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
    persist: Arc<PersistGrantEnd>,
    ports: &ResourcePorts,
    claim: &DispatchClaimV1,
) -> Result<ResourceTurn, WeftonError> {
    let now = clock.now();
    if !dispatch_active(state.as_ref(), claim, epoch_ms(now)) {
        return Err(turn_context_error(
            ErrorCode::StaleEpoch,
            "dispatch_claim_stale",
        ));
    }
    let blocked = |scope, reason| persist_blocked(&*persist, claim, scope, reason, clock.now());
    let budget = claim
        .dispatch
        .admit_by
        .saturating_sub(epoch_ms(now))
        .min(20_000);
    let Some((adapter, scope)) = ports.preflight(&claim.dispatch) else {
        return Err(blocked(None, UNAVAILABLE)?);
    };
    if budget == 0 {
        return Err(blocked(Some(&scope), TIMEOUT)?);
    }
    let deadline = now
        .checked_add(Duration::from_millis(budget))
        .unwrap_or(now);
    let decision = adapter.request(
        GrantRequestV1 {
            call_id: format!("preflight:{}:{}", scope.dispatch_id, scope.generation),
            scope: scope.clone(),
        },
        deadline,
    );
    let (lease, expires_at) = match decision {
        GrantDecisionV1::Denied(_) => {
            return Err(blocked(Some(&scope), DENIED)?);
        }
        GrantDecisionV1::Unavailable { code, .. } => {
            return Err(blocked(
                Some(&scope),
                if code == TIMEOUT {
                    TIMEOUT
                } else {
                    UNAVAILABLE
                },
            )?);
        }
        GrantDecisionV1::Granted { lease, expires_at } => (lease, expires_at),
    };
    let Some(runtime) = ports.runtime_grant() else {
        let _ = adapter.release(
            GrantReleaseV1 {
                scope: scope.clone(),
                lease,
                release_id: format!("release:{}:{}", scope.dispatch_id, scope.generation),
            },
            deadline,
        );
        return Err(blocked(Some(&scope), UNAVAILABLE)?);
    };
    let permit = Arc::new(Permit {
        adapter: runtime.adapter,
        clock: clock.clone(),
        scope: scope.clone(),
        status: Mutex::new(PermitStatus {
            unused: Some(lease),
            started: None,
        }),
        expires_at,
        actions: runtime.actions,
    });
    let use_permit = permit.clone();
    let claim_for_peer = claim.clone();
    let reply_persist = persist.clone();
    let reply_clock = clock.clone();
    let handler: Arc<BrokerHandler> = Arc::new(move |call| {
        let active = dispatch_active(state.as_ref(), &claim_for_peer, epoch_ms(reply_clock.now()));
        let outcome = if active {
            use_permit.handle(&call)
        } else {
            Err(UNAVAILABLE)
        };
        let outcome = outcome.unwrap_or_else(|reason| {
            let saved = active.then(|| {
                reply_persist(
                    &claim_for_peer,
                    evidence(
                        &claim_for_peer,
                        Some(&use_permit.scope),
                        reason,
                        reply_clock.now(),
                    ),
                )
            });
            let code = if saved.is_some_and(|saved| {
                saved.is_ok_and(|end| {
                    end.evidence.class == EndClass::Blocked && end.evidence.reason == reason
                })
            }) {
                reason
            } else {
                UNAVAILABLE
            };
            BrokerOutcomeV1::Refused(GrantRefusalV1 {
                code: code.into(),
                authority: use_permit.scope.authority.clone(),
                action: NEXT.into(),
            })
        });
        BrokerReplyV1 {
            nonce: call.nonce,
            outcome,
        }
    });
    // The endpoint stays available for the dispatch to receive a typed
    // expired-lease refusal. The permit's own deadline never moves.
    let broker_deadline = now
        .checked_add(Duration::from_secs(6 * 60 * 60))
        .unwrap_or(now);
    match runtime.broker.open(
        BrokerBindingV1 {
            scope: scope.clone(),
        },
        handler,
        broker_deadline,
    ) {
        Ok(session) => Ok(ResourceTurn { session, permit }),
        Err(_) => {
            permit.release_unused();
            Err(blocked(Some(&scope), UNAVAILABLE)?)
        }
    }
}

fn dispatch_active(state: &dyn StatePorts, claim: &DispatchClaimV1, now: u64) -> bool {
    let dispatch = &claim.dispatch;
    state
        .project_store(&dispatch.project)
        .and_then(|store| {
            DispatchLedger::new(store, &dispatch.project)
                .read_liveness_snapshot(&dispatch.dispatch_id)
        })
        .is_ok_and(|snapshot| {
            snapshot.is_some_and(|row| {
                row.dispatch == *dispatch
                    && row.source.as_ref() == Some(&claim.source)
                    && row.dispatch.phase == DispatchPhase::Running
                    && row.staged_timeout.is_none()
                    && row.lease_until.is_some_and(|at| at > now)
            })
        })
}

fn evidence(
    claim: &DispatchClaimV1,
    scope: Option<&GrantScopeV1>,
    reason: &str,
    at: SystemTime,
) -> TurnEndEvidenceV1 {
    let at = epoch_ms(at);
    TurnEndEvidenceV1 {
        agent: None,
        turn_id: None,
        ended_at: at,
        observed_at: at,
        class: EndClass::Blocked,
        reason: reason.into(),
        need: Some(BlockedNeedV1 {
            resource_or_decision: "windows-build".into(),
            scope: scope.map_or_else(
                || claim.dispatch.project.clone(),
                |s| format!("{}:{}:{}", s.project, s.seat, s.build_class),
            ),
            authority: scope.map_or_else(
                || "host build grant controller".into(),
                |s| s.authority.clone(),
            ),
            next_action: NEXT.into(),
            next_eligible_at: None,
        }),
        cleanup: None,
        reply_ref: None,
        result_ref: None,
        turn_outcome: Some(wefton_contracts::stall_zero::TurnOutcomeV1::Blocked),
    }
}

pub(super) fn blocked(
    coordinator: &SessionCoordinator,
    claim: &DispatchClaimV1,
    scope: Option<&GrantScopeV1>,
    reason: &str,
) -> Result<WeftonError, WeftonError> {
    let persist = |claim: &DispatchClaimV1, evidence| {
        coordinator
            ._services
            .finish_dispatch_failure(claim, evidence)
    };
    persist_blocked(&persist, claim, scope, reason, coordinator._clock.now())
}

fn persist_blocked(
    persist: &dyn Fn(&DispatchClaimV1, TurnEndEvidenceV1) -> Result<TurnEndV1, WeftonError>,
    claim: &DispatchClaimV1,
    scope: Option<&GrantScopeV1>,
    reason: &str,
    at: SystemTime,
) -> Result<WeftonError, WeftonError> {
    persist(claim, evidence(claim, scope, reason, at))?;
    let mut error = turn_context_error(ErrorCode::Unsupported, reason);
    error.details.insert(
        "dispatchId".into(),
        JsonValue::String(claim.dispatch.dispatch_id.clone()),
    );
    Ok(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_contracts::stall_zero::ResourceKind;

    struct FixedClock;

    impl ClockPort for FixedClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH + Duration::from_secs(100)
        }

        fn sleep(&self, _: u64) {
            unreachable!()
        }

        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct Controller {
        consumes: AtomicUsize,
        releases: AtomicUsize,
        uncertain: bool,
    }

    impl GrantAdapter for Controller {
        fn request(&self, _: GrantRequestV1, _: SystemTime) -> GrantDecisionV1 {
            unreachable!("a permit already contains its approved lease")
        }

        fn consume(&self, call: GrantUseV1, _: SystemTime) -> GrantUseOutcomeV1 {
            self.consumes.fetch_add(1, Ordering::SeqCst);
            assert_eq!(call.use_id, "use:d:1");
            assert_eq!(call.action, "approved");
            assert_eq!(call.lease.for_controller(), "fixture-token");
            if self.uncertain {
                return GrantUseOutcomeV1::Unavailable {
                    code: TIMEOUT.into(),
                    action: NEXT.into(),
                };
            }
            GrantUseOutcomeV1::Started {
                job_ref: "job-1".into(),
            }
        }

        fn release(&self, call: GrantReleaseV1, _: SystemTime) -> ReleaseOutcomeV1 {
            self.releases.fetch_add(1, Ordering::SeqCst);
            assert_eq!(call.release_id, "release:d:1");
            ReleaseOutcomeV1::Released
        }
    }

    fn permit(controller: Arc<Controller>) -> Permit {
        Permit {
            adapter: controller,
            clock: Arc::new(FixedClock),
            scope: GrantScopeV1 {
                project: "project".into(),
                dispatch_id: "d".into(),
                generation: 1,
                resource: ResourceKind::WindowsBuild,
                seat: "seat".into(),
                build_class: "test".into(),
                authority: "controller".into(),
            },
            status: Mutex::new(PermitStatus {
                unused: Some(GrantLeaseToken::from_controller("fixture-token".into())),
                started: None,
            }),
            expires_at: FixedClock.now() + Duration::from_secs(60),
            actions: vec!["approved".into()],
        }
    }

    fn call(nonce: &str, action: &str) -> BrokerCallV1 {
        BrokerCallV1 {
            nonce: nonce.into(),
            operation: BrokerOperation::Consume,
            resource: ResourceKind::WindowsBuild,
            action: Some(action.into()),
        }
    }

    #[test]
    fn stall_zero_grant_replays_the_one_approved_job_without_releasing_it() {
        let controller = Arc::new(Controller::default());
        let approved = permit(controller.clone());
        assert_eq!(approved.handle(&call("1", "outside-policy")), Err(DENIED));
        for nonce in ["first", "replay"] {
            assert_eq!(
                approved.handle(&call(nonce, "approved")),
                Ok(BrokerOutcomeV1::Started {
                    job_ref: "job-1".into()
                })
            );
        }
        approved.release_unused();
        assert_eq!(controller.consumes.load(Ordering::SeqCst), 1);
        assert_eq!(controller.releases.load(Ordering::SeqCst), 0);
        let unused = permit(controller.clone());
        unused.release_unused();
        unused.release_unused();
        assert_eq!(controller.releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stall_zero_grant_never_releases_or_reuses_an_uncertain_consume() {
        let controller = Arc::new(Controller {
            uncertain: true,
            ..Controller::default()
        });
        let permit = permit(controller.clone());
        assert_eq!(permit.handle(&call("1", "approved")), Err(TIMEOUT));
        assert_eq!(permit.handle(&call("2", "approved")), Err(UNAVAILABLE));
        permit.release_unused();
        assert_eq!(controller.consumes.load(Ordering::SeqCst), 1);
        assert_eq!(controller.releases.load(Ordering::SeqCst), 0);
    }
}
