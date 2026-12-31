use super::compose_admission::{not_ready, present, registry, retained, state};
use super::*;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, TryLockError};
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const N01_SLOTS: &[ServiceSlot] = &[
    ServiceSlot::Agents,
    ServiceSlot::Sessions,
    ServiceSlot::Messages,
    ServiceSlot::Review,
    ServiceSlot::Projects,
    ServiceSlot::Usage,
    ServiceSlot::Models,
    ServiceSlot::Plugins,
    ServiceSlot::Lifecycle,
    ServiceSlot::LifecycleClocks,
    ServiceSlot::Isolation,
    ServiceSlot::Recovery,
    ServiceSlot::Policy,
    ServiceSlot::Intake,
    ServiceSlot::BatchCheck,
    ServiceSlot::Authorization,
    ServiceSlot::MessageRecovery,
    ServiceSlot::Effects,
    ServiceSlot::Maintenance,
];

pub(super) fn check_profile(
    registry: &ServiceRegistry,
    slot: &ServiceSlot,
) -> Result<(), WeftonError> {
    if registry._profile == ServiceGraphProfile::N01 && !N01_SLOTS.contains(slot) {
        let mut error = graph_error(
            ErrorCode::Unsupported,
            "service slot absent in profile",
            "slot_absent_in_profile",
        );
        error.details.insert(
            "slot".into(),
            wefton_foundation::core_error::JsonValue::String(format!("{slot:?}")),
        );
        return Err(error);
    }
    Ok(())
}

pub(super) fn bind(handles: &ServiceHandles, service: BoundService) -> Result<(), WeftonError> {
    let state = state(handles, false)?;
    let mut registry = registry(&state, false)?;
    let slot = super::service_slot(&service);
    check_profile(&registry, &slot)?;
    if registry
        ._services
        .iter()
        .any(|bound| super::service_slot(bound) == slot)
    {
        return Err(super::slot_error(
            ErrorCode::Conflict,
            &format!("{slot:?}"),
            "is already bound",
        ));
    }
    registry._services.push(service);
    Ok(())
}

pub(super) fn bind_pair(
    handles: &ServiceHandles,
    first: BoundService,
    second: BoundService,
) -> Result<(), WeftonError> {
    let state = state(handles, false)?;
    let mut registry = registry(&state, false)?;
    let first_slot = super::service_slot(&first);
    let second_slot = super::service_slot(&second);
    for slot in [&first_slot, &second_slot] {
        check_profile(&registry, slot)?;
        if registry
            ._services
            .iter()
            .any(|bound| super::service_slot(bound) == *slot)
        {
            return Err(super::slot_error(
                ErrorCode::Conflict,
                &format!("{slot:?}"),
                "is already bound",
            ));
        }
    }
    if first_slot == second_slot {
        return Err(super::slot_error(
            ErrorCode::Conflict,
            &format!("{second_slot:?}"),
            "is already bound",
        ));
    }
    registry._services.extend([first, second]);
    Ok(())
}

pub(super) fn bound(
    handles: &ServiceHandles,
    slot: ServiceSlot,
) -> Result<BoundService, WeftonError> {
    let state = state(handles, false)?;
    let registry = registry(&state, false)?;
    present(&registry, &slot)?;
    drop(registry);
    let proxy = Arc::new(handles.clone());
    Ok(match slot {
        ServiceSlot::Agents => BoundService::Agents(proxy),
        ServiceSlot::Sessions => BoundService::Sessions(proxy),
        ServiceSlot::Messages => BoundService::Messages(proxy),
        ServiceSlot::Review => BoundService::Review(proxy),
        ServiceSlot::Projects => BoundService::Projects(proxy),
        ServiceSlot::Usage => BoundService::Usage(proxy),
        ServiceSlot::Skills => BoundService::Skills(proxy),
        ServiceSlot::Models => BoundService::Models(proxy),
        ServiceSlot::Plugins => BoundService::Plugins(proxy),
        ServiceSlot::Images => BoundService::Images(proxy),
        ServiceSlot::Isolation => BoundService::Isolation(proxy),
        ServiceSlot::Signin => BoundService::Signin(proxy),
        ServiceSlot::Lifecycle => BoundService::Lifecycle(proxy),
        ServiceSlot::LifecycleClocks => BoundService::LifecycleClocks(proxy),
        ServiceSlot::Recovery => BoundService::Recovery(proxy),
        ServiceSlot::Setup => BoundService::Setup(proxy),
        ServiceSlot::Maintenance => BoundService::Maintenance(proxy),
        ServiceSlot::Policy => BoundService::Policy(proxy),
        ServiceSlot::Intake => BoundService::Intake(proxy),
        ServiceSlot::Updates => BoundService::Updates(proxy),
        ServiceSlot::Tiers => BoundService::Tiers(proxy),
        ServiceSlot::Choices => BoundService::Choices(proxy),
        ServiceSlot::BatchCheck => BoundService::BatchCheck(proxy),
        ServiceSlot::Tokens => BoundService::Tokens(proxy),
        ServiceSlot::Authorization => BoundService::Authorization(proxy),
        ServiceSlot::Encoding => BoundService::Encoding(proxy),
        ServiceSlot::Tuning => BoundService::Tuning(proxy),
        ServiceSlot::MessageRecovery => BoundService::MessageRecovery(proxy),
        ServiceSlot::Effects => BoundService::Effects(proxy),
    })
}

fn calls_in_flight() -> WeftonError {
    graph_error(
        ErrorCode::Conflict,
        "service graph has active calls",
        "service_graph_calls_in_flight",
    )
}

fn cleanup_in_flight() -> WeftonError {
    graph_error(
        ErrorCode::Conflict,
        "service graph cleanup is in flight",
        "service_graph_cleanup_in_flight",
    )
}

pub(super) fn effect<T>(
    handles: &ServiceHandles,
    start: &mut dyn FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let state = state(handles, false)?;
    let gate = state._effect_gate.try_lock();
    if state._closing.load(Ordering::Acquire) {
        return Err(closed_graph());
    }
    let _gate = match gate {
        Ok(gate) => gate,
        Err(TryLockError::WouldBlock) => {
            return Err(graph_error(
                ErrorCode::Conflict,
                "service graph effect boundary is busy",
                "service_graph_effect_busy",
            ));
        }
        Err(TryLockError::Poisoned(_)) => {
            return Err(graph_error(
                ErrorCode::IntegrityFailure,
                "service graph effect boundary is unavailable",
                "service_graph_effect_unavailable",
            ));
        }
    };
    start()
}

fn phase(phase: &ServiceCleanupPhase) -> u8 {
    match phase {
        ServiceCleanupPhase::Quiesce => 0,
        ServiceCleanupPhase::Trees => 1,
        ServiceCleanupPhase::Watchers => 2,
        ServiceCleanupPhase::Stores => 3,
    }
}

fn record(cleanup: &ServiceCleanup) -> ServiceCleanupRecord {
    ServiceCleanupRecord {
        _cleanup: ServiceCleanup {
            phase: match cleanup.phase {
                ServiceCleanupPhase::Quiesce => ServiceCleanupPhase::Quiesce,
                ServiceCleanupPhase::Trees => ServiceCleanupPhase::Trees,
                ServiceCleanupPhase::Watchers => ServiceCleanupPhase::Watchers,
                ServiceCleanupPhase::Stores => ServiceCleanupPhase::Stores,
            },
            close: cleanup.close.clone(),
        },
        _token: Arc::new(()),
        _status: ServiceCleanupStatus::Registered,
        _completion: Arc::new(OnceLock::new()),
    }
}

fn reap(records: &mut Vec<ServiceCleanupRecord>, released: &mut Vec<ServiceCleanupRecord>) {
    let mut pending = Vec::new();
    for mut record in records.drain(..) {
        match record._completion.get() {
            Some(Ok(())) => released.push(record),
            Some(Err(error)) => {
                record._status = ServiceCleanupStatus::Failed(error.clone());
                pending.push(record);
            }
            None => pending.push(record),
        }
    }
    *records = pending;
}

fn capacity(
    registry: &mut ServiceRegistry,
    released: &mut Vec<ServiceCleanupRecord>,
) -> Result<(), WeftonError> {
    reap(&mut registry._cleanups, released);
    reap(&mut registry._open_recovery, released);
    if registry._cleanups.len() + registry._open_recovery.len() >= registry._cleanup_capacity {
        return Err(graph_error(
            ErrorCode::LimitExceeded,
            "service graph cleanup registry is full",
            "service_graph_cleanup_limit",
        ));
    }
    Ok(())
}

pub(super) fn register(
    handles: &ServiceHandles,
    cleanup: &ServiceCleanup,
) -> Result<ServiceCleanupRegistration, WeftonError> {
    let state = state(handles, false)?;
    let mut released = Vec::new();
    let mut registry = registry(&state, false)?;
    capacity(&mut registry, &mut released)?;
    let record = record(cleanup);
    let receipt = ServiceCleanupRegistration {
        _graph: handles._graph.clone(),
        _token: Arc::downgrade(&record._token),
    };
    registry._cleanups.push(record);
    drop(registry);
    Ok(receipt)
}

pub(super) fn register_open(
    handles: &ServiceHandles,
    action: &ServiceOpenRecoveryAction,
) -> Result<(), WeftonError> {
    let state = state(handles, false)?;
    let mut released = Vec::new();
    let mut registry = registry(&state, false)?;
    capacity(&mut registry, &mut released)?;
    let cleanup = ServiceCleanup {
        phase: ServiceCleanupPhase::Stores,
        close: action.clone(),
    };
    registry._open_recovery.push(record(&cleanup));
    registry._open_ready = false;
    drop(registry);
    drop(cleanup);
    Ok(())
}

type Completion = Arc<OnceLock<Result<(), WeftonError>>>;

fn claim(
    record: &mut ServiceCleanupRecord,
    retry: bool,
) -> Result<(ServiceCleanupAction, Completion), WeftonError> {
    match &record._status {
        ServiceCleanupStatus::Running => return Err(cleanup_in_flight()),
        ServiceCleanupStatus::Failed(error) if !retry => return Err(error.clone()),
        ServiceCleanupStatus::Registered | ServiceCleanupStatus::Failed(_) => {}
    }
    record._status = ServiceCleanupStatus::Running;
    record._completion = Arc::new(OnceLock::new());
    Ok((record._cleanup.close.clone(), record._completion.clone()))
}

fn run(
    state: &ServiceGraphState,
    token: &Arc<()>,
    deadline: &PlatformDeadline,
    retry: bool,
    opening: bool,
) -> Result<(), WeftonError> {
    let mut released = Vec::new();
    let mut registry = retained(state)?;
    let records = if opening {
        &mut registry._open_recovery
    } else {
        &mut registry._cleanups
    };
    reap(records, &mut released);
    let Some(record) = records
        .iter_mut()
        .find(|record| Arc::ptr_eq(&record._token, token))
    else {
        return Ok(());
    };
    let (action, completion) = claim(record, retry)?;
    drop(registry);
    drop(released);
    let result = action(deadline);
    let _ = completion.set(result.clone());
    drop(action);
    let mut released = Vec::new();
    let collected = retained(state).map(|mut registry| {
        let records = if opening {
            &mut registry._open_recovery
        } else {
            &mut registry._cleanups
        };
        reap(records, &mut released);
    });
    result?;
    collected
}

pub(super) fn release(
    registration: &ServiceCleanupRegistration,
    deadline: &PlatformDeadline,
) -> Result<(), WeftonError> {
    let Some(state) = registration._graph.upgrade() else {
        return Ok(());
    };
    let Some(token) = registration._token.upgrade() else {
        return Ok(());
    };
    run(&state, &token, deadline, true, false)
}

pub(super) fn open(
    graph: &mut ServiceGraph,
    deadline: &PlatformDeadline,
) -> Result<(), WeftonError> {
    let state = &graph._state;
    let mut released = Vec::new();
    let mut registry = registry(state, false)?;
    let required = [
        ServiceSlot::Agents,
        ServiceSlot::Sessions,
        ServiceSlot::Messages,
        ServiceSlot::Review,
        ServiceSlot::Projects,
        ServiceSlot::Usage,
        ServiceSlot::Skills,
        ServiceSlot::Models,
        ServiceSlot::Plugins,
        ServiceSlot::Images,
        ServiceSlot::Isolation,
        ServiceSlot::Signin,
        ServiceSlot::Lifecycle,
        ServiceSlot::Recovery,
        ServiceSlot::Setup,
        ServiceSlot::Maintenance,
        ServiceSlot::Policy,
        ServiceSlot::Intake,
        ServiceSlot::Updates,
        ServiceSlot::Tiers,
        ServiceSlot::Choices,
        ServiceSlot::BatchCheck,
        ServiceSlot::Tokens,
        ServiceSlot::Authorization,
        ServiceSlot::Encoding,
        ServiceSlot::Tuning,
        ServiceSlot::MessageRecovery,
        ServiceSlot::Effects,
    ];
    for slot in required {
        if registry._profile == ServiceGraphProfile::Full || N01_SLOTS.contains(&slot) {
            present(&registry, &slot)?;
        }
    }
    reap(&mut registry._open_recovery, &mut released);
    let hooks: Vec<_> = registry
        ._open_recovery
        .iter()
        .map(|r| r._token.clone())
        .collect();
    drop(registry);
    drop(released);
    for token in hooks {
        run(state, &token, deadline, true, true)?;
    }
    let mut registry = super::compose_admission::registry(state, false)?;
    if !registry._open_recovery.is_empty() {
        return Err(not_ready());
    }
    registry._open_ready = true;
    Ok(())
}

pub(super) fn close(
    graph: &mut ServiceGraph,
    deadline: &PlatformDeadline,
) -> Result<(), WeftonError> {
    let state = &graph._state;
    let gate = state
        ._effect_gate
        .try_lock()
        .map_err(|_| calls_in_flight())?;
    let first = !state._closing.swap(true, Ordering::AcqRel);
    drop(gate);
    for phase_number in 0..4 {
        let mut released = Vec::new();
        let mut registry = retained(state)?;
        if registry._closed {
            return Ok(());
        }
        if phase_number == 2 && state._active_calls.load(Ordering::Acquire) != 0 {
            return Err(calls_in_flight());
        }
        reap(&mut registry._cleanups, &mut released);
        let tokens: Vec<_> = registry
            ._cleanups
            .iter()
            .rev()
            .filter(|r| phase(&r._cleanup.phase) == phase_number)
            .map(|r| r._token.clone())
            .collect();
        drop(registry);
        drop(released);
        let mut failure = None;
        for token in tokens {
            if let Err(error) = run(state, &token, deadline, !first, false)
                && failure.is_none()
            {
                failure = Some(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
    }
    let mut registry = retained(state)?;
    if state._active_calls.load(Ordering::Acquire) != 0 {
        return Err(calls_in_flight());
    }
    let mut services = std::mem::take(&mut registry._services);
    let hooks = std::mem::take(&mut registry._open_recovery);
    registry._closed = true;
    drop(registry);
    drop(hooks);
    while let Some(service) = services.pop() {
        drop(service);
    }
    Ok(())
}
