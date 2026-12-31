use super::{BoundService, ServiceGraphState, ServiceHandles, ServiceRegistry, ServiceSlot};
use std::ops::Deref;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard, TryLockError};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

type Result<T> = std::result::Result<T, WeftonError>;

pub(super) struct ActiveCall {
    state: Arc<ServiceGraphState>,
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.state._active_calls.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct Guarded<T: ?Sized> {
    pub(super) service: Arc<T>,
    pub(super) _guard: ActiveCall,
}

impl<T: ?Sized> Deref for Guarded<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.service.as_ref()
    }
}

pub(super) fn unavailable() -> WeftonError {
    super::graph_error(
        ErrorCode::IntegrityFailure,
        "service graph registry is unavailable",
        "service_graph_registry_unavailable",
    )
}

fn closed(recovery: bool) -> WeftonError {
    if recovery {
        super::graph_error(ErrorCode::Unsupported, "", "recovery_services_unavailable")
    } else {
        super::closed_graph()
    }
}

pub(super) fn state(handles: &ServiceHandles, recovery: bool) -> Result<Arc<ServiceGraphState>> {
    handles._graph.upgrade().ok_or_else(|| closed(recovery))
}

pub(super) fn registry(
    state: &ServiceGraphState,
    recovery: bool,
) -> Result<MutexGuard<'_, ServiceRegistry>> {
    registry_after_observation(state, recovery, || {})
}

fn registry_after_observation(
    state: &ServiceGraphState,
    recovery: bool,
    after_observation: impl FnOnce(),
) -> Result<MutexGuard<'_, ServiceRegistry>> {
    if state._closing.load(Ordering::Acquire) {
        return Err(closed(recovery));
    }
    after_observation();
    let locked = state._registry.try_lock();
    if state._closing.load(Ordering::Acquire) {
        return Err(closed(recovery));
    }
    match locked {
        Ok(registry) => {
            if registry._closed {
                Err(closed(recovery))
            } else {
                Ok(registry)
            }
        }
        Err(TryLockError::WouldBlock) => Err(super::graph_error(
            ErrorCode::Conflict,
            "service graph registry is busy",
            "service_graph_busy",
        )),
        Err(TryLockError::Poisoned(_)) => Err(unavailable()),
    }
}

pub(super) fn retained(state: &ServiceGraphState) -> Result<MutexGuard<'_, ServiceRegistry>> {
    match state._registry.try_lock() {
        Ok(registry) => Ok(registry),
        Err(TryLockError::WouldBlock) => Err(super::graph_error(
            ErrorCode::Conflict,
            "service graph registry is busy",
            "service_graph_busy",
        )),
        Err(TryLockError::Poisoned(_)) => Err(unavailable()),
    }
}

pub(super) fn not_ready() -> WeftonError {
    super::graph_error(
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    )
}

pub(super) fn present<'a>(
    registry: &'a ServiceRegistry,
    slot: &ServiceSlot,
) -> Result<&'a BoundService> {
    super::compose_graph::check_profile(registry, slot)?;
    registry
        ._services
        .iter()
        .find(|service| super::service_slot(service) == *slot)
        .ok_or_else(|| super::slot_error(ErrorCode::NotFound, &format!("{slot:?}"), "is not bound"))
}

pub(super) fn admit(
    handles: &ServiceHandles,
    slot: ServiceSlot,
) -> Result<(BoundService, ActiveCall)> {
    let recovery = slot == ServiceSlot::Recovery;
    let state = state(handles, recovery)?;

    let mut attempts = 0;
    let registry = loop {
        match registry(&state, recovery) {
            Err(error)
                if error.details.get("reason")
                    == Some(&wefton_foundation::core_error::JsonValue::String(
                        "service_graph_busy".to_string(),
                    ))
                    && attempts < 10_000 =>
            {
                attempts += 1;
                std::thread::yield_now();
            }
            result => break result?,
        }
    };
    let service = present(&registry, &slot)?;
    if !registry._open_ready {
        return Err(not_ready());
    }
    let service = service.clone();
    state._active_calls.fetch_add(1, Ordering::AcqRel);
    drop(registry);
    Ok((service, ActiveCall { state }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    struct Owner;

    impl crate::model_choice::TierSource for Owner {
        fn tiers(
            &self,
            _project_id: &str,
            _actor: &str,
        ) -> Result<crate::model_choice::TierProjection> {
            panic!("construction-time lookup must not invoke the owner")
        }
    }

    fn fixture() -> (super::super::ServiceGraph, ServiceHandles) {
        let graph = match super::super::service_graph(1) {
            Ok(graph) => graph,
            Err(_) => panic!("test graph control"),
        };
        let handles = super::super::service_handles(&graph);
        let result = super::super::bind_service(&handles, BoundService::Tiers(Arc::new(Owner)));
        assert!(result.is_ok(), "test binding control");
        (graph, handles)
    }

    fn control(handles: &ServiceHandles) {
        let result = super::super::bound_service(handles, ServiceSlot::Tiers);
        assert!(
            matches!(result, Ok(BoundService::Tiers(_))),
            "accepted lookup control"
        );
    }

    fn refusal(handles: &ServiceHandles, code: ErrorCode, message: &str, reason: &str) {
        let result = super::super::bound_service(handles, ServiceSlot::Tiers);
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("test lookup must refuse"),
        };
        assert!(error.code == code, "exact registry refusal code");
        assert!(error.message == message, "exact registry refusal message");
        let details = BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]);
        assert!(error.details == details, "exact registry refusal details");
        let forwarded = <ServiceHandles as crate::model_choice::TierSource>::tiers(
            handles,
            "test-project",
            "human:test",
        );
        assert!(
            forwarded.err() == Some(error.clone()),
            "forwarding shares registry refusal"
        );
        let binding = super::super::bind_service(handles, BoundService::Tiers(Arc::new(Owner)));
        assert!(
            binding.err() == Some(error.clone()),
            "binding checks registry before duplicates"
        );
        if code != ErrorCode::Forbidden {
            let direct = super::super::with_recovery_call(handles, &mut || Ok(17));
            assert!(
                direct.err() == Some(error),
                "direct admission shares busy and poison errors"
            );
        }
    }

    #[test]
    fn g_busy() {
        let (graph, handles) = fixture();
        control(&handles);
        let lock = match graph._state._registry.try_lock() {
            Ok(lock) => lock,
            Err(_) => panic!("test registry control"),
        };
        refusal(
            &handles,
            ErrorCode::Conflict,
            "service graph registry is busy",
            "service_graph_busy",
        );
        drop(lock);
        control(&handles);
        assert!(
            graph._state._active_calls.load(Ordering::Acquire) == 0,
            "no admitted call"
        );
    }

    #[test]
    fn g_poison() {
        let (mut graph, handles) = fixture();
        control(&handles);
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let _lock = match graph._state._registry.try_lock() {
                Ok(lock) => lock,
                Err(_) => panic!("test registry control"),
            };
            panic!("controlled registry poison");
        }));
        assert!(unwind.is_err(), "controlled poison unwinds");
        refusal(
            &handles,
            ErrorCode::IntegrityFailure,
            "service graph registry is unavailable",
            "service_graph_registry_unavailable",
        );
        assert!(
            graph._state._active_calls.load(Ordering::Acquire) == 0,
            "poison admits no call"
        );
        let close = super::super::close_service_graph(&mut graph, &deadline());
        assert!(
            close.err() == Some(unavailable()),
            "retained registry poison refuses cleanup"
        );
    }
    #[test]
    fn g_guard_drop() {
        let (graph, _) = fixture();
        let state = graph._state.clone();
        assert!(
            state._active_calls.load(Ordering::Acquire) == 0,
            "empty accounting control"
        );
        state._active_calls.fetch_add(1, Ordering::AcqRel);
        let guarded = Guarded {
            service: Arc::new(17_u32),
            _guard: ActiveCall {
                state: state.clone(),
            },
        };
        assert!(
            *guarded == 17,
            "typed dereference preserves the guarded value"
        );
        assert!(
            state._active_calls.load(Ordering::Acquire) == 1,
            "guard retains accounting"
        );
        drop(guarded);
        assert!(
            state._active_calls.load(Ordering::Acquire) == 0,
            "drop releases accounting"
        );
        let result: Result<()> = {
            state._active_calls.fetch_add(1, Ordering::AcqRel);
            let _guard = ActiveCall {
                state: state.clone(),
            };
            Err(unavailable())
        };
        assert!(result.is_err(), "controlled error return");
        assert!(
            state._active_calls.load(Ordering::Acquire) == 0,
            "error releases accounting"
        );
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            state._active_calls.fetch_add(1, Ordering::AcqRel);
            let _guard = ActiveCall {
                state: state.clone(),
            };
            panic!("controlled guard unwind");
        }));
        assert!(unwind.is_err(), "controlled guard panic");
        assert!(
            state._active_calls.load(Ordering::Acquire) == 0,
            "unwind releases accounting"
        );
    }
    #[test]
    fn g_close_priority() {
        let modes = [false, true];
        assert!(modes.len() == 2, "busy and poison priority");
        for poison in modes {
            let (mut graph, handles) = fixture();
            control(&handles);
            assert!(
                super::super::close_service_graph(&mut graph, &deadline()).is_ok(),
                "real close control"
            );
            if poison {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let _lock = graph._state._registry.try_lock().expect("test lock");
                    let _gate = graph._state._effect_gate.try_lock().expect("test gate");
                    panic!("controlled registry poison after fence");
                }));
                assert!(result.is_err(), "poison installed");
            }
            let _lock = graph._state._registry.try_lock();
            refusal(
                &handles,
                ErrorCode::Forbidden,
                "service graph is closed",
                "service_graph_closed",
            );
            let mut calls = 0;
            let direct = super::super::with_recovery_call(&handles, &mut || {
                calls += 1;
                Ok(())
            });
            let e = direct.expect_err("closed recovery");
            assert!(e.code == ErrorCode::Unsupported, "recovery close priority");
            let reason = wefton_foundation::core_error::JsonValue::String(
                "recovery_services_unavailable".to_string(),
            );
            assert!(e.details.get("reason") == Some(&reason), "recovery reason");
            assert!(calls == 0, "direct closed body suppressed");
            let _gate = graph._state._effect_gate.try_lock();
            let effect = super::super::service_effect(&handles, &mut || {
                calls += 1;
                Ok(())
            });
            assert!(
                effect.err() == Some(super::super::closed_graph()),
                "effect fence beats busy"
            );
            assert!(calls == 0, "closed effect suppressed");
        }
    }
    #[test]
    fn g_closing_during_registry_acquisition() {
        let modes = [0, 1, 2];
        assert!(modes.len() == 3, "available, busy and poisoned registry");
        for mode in modes {
            let (graph, _) = fixture();
            if mode == 2 {
                let poisoned = catch_unwind(AssertUnwindSafe(|| {
                    let _lock = graph._state._registry.lock().expect("test registry");
                    panic!("controlled poison");
                }));
                assert!(poisoned.is_err(), "poison installed");
            }
            let held = if mode == 1 {
                Some(graph._state._registry.lock().expect("test registry"))
            } else {
                None
            };
            let result = registry_after_observation(&graph._state, false, || {
                graph._state._closing.store(true, Ordering::Release);
            });
            let error = match result {
                Err(error) => error,
                Ok(_) => panic!("closing fence must refuse"),
            };
            assert!(
                error == super::super::closed_graph(),
                "fence wins after first observation"
            );
            drop(held);
        }
    }
    fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
        wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test-op".to_string(),
            phase: "test".to_string(),
            remaining_ms: 17,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
        }
    }
}
