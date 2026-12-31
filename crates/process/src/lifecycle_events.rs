#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeOsEventSource;

impl wefton_execution_ports::os_events::OsEventSource for NativeOsEventSource {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        let sample = crate::clock::read_paired_clock()?;
        Ok(observe_clock_with(_clock, &sample))
    }
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(logind_unavailable())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeOsNotice {
    WindowsSuspend,
    WindowsResumeAutomatic,
    WindowsResumeSuspend,
    WindowsQueryEndSession,
    WindowsEndSession { end_confirmed: bool, logoff: bool },
    LogindPrepareForSleep { starting: bool },
    LogindPrepareForShutdown { starting: bool },
    MacWillSleep,
    MacDidWake,
    MacSessionResignActive,
    MacSessionBecomeActive,
    MacWillPowerOff,
    MacLogoutTerminate,
}

pub fn lifecycle_event_kind(
    _notice: &crate::lifecycle_events::NativeOsNotice,
) -> Option<wefton_contracts::platform_recovery_records::LifecycleEventKind> {
    use NativeOsNotice::*;
    use wefton_contracts::platform_recovery_records::LifecycleEventKind::*;
    match _notice {
        WindowsSuspend | MacWillSleep | LogindPrepareForSleep { starting: true } => {
            Some(SuspendNotice)
        }
        WindowsResumeAutomatic
        | WindowsResumeSuspend
        | MacDidWake
        | LogindPrepareForSleep { starting: false } => Some(Resume),
        LogindPrepareForShutdown { starting: true }
        | MacWillPowerOff
        | WindowsEndSession {
            end_confirmed: true,
            logoff: false,
        } => Some(ShutdownNotice),
        WindowsEndSession {
            end_confirmed: true,
            logoff: true,
        }
        | MacLogoutTerminate => Some(SignOut),
        WindowsQueryEndSession
        | WindowsEndSession {
            end_confirmed: false,
            ..
        }
        | LogindPrepareForShutdown { starting: false }
        | MacSessionResignActive
        | MacSessionBecomeActive => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelayInhibitor {
    max_delay: std::time::Duration,
}

pub fn acquire_delay_inhibitor()
-> Result<crate::lifecycle_events::DelayInhibitor, wefton_foundation::core_error::WeftonError> {
    Err(logind_unavailable())
}

pub fn inhibit_delay_max(
    _inhibitor: &crate::lifecycle_events::DelayInhibitor,
) -> std::time::Duration {
    _inhibitor.max_delay
}

use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{LifecycleEvent, LifecycleEventKind};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedNotice {
    pub notice: NativeOsNotice,
    pub login_session_identity: String,
    pub notice_deadline_ms: Option<u64>,
}

pub trait OsNoticeSource {
    fn wait(&mut self, budget: Duration) -> Result<Option<ObservedNotice>, WeftonError>;
}

pub fn run_notices(
    source: &mut dyn OsNoticeSource,
    scope: &PlatformScope,
    deadline: &PlatformDeadline,
    boot_identity: &str,
    clock_evidence: ClockEvidence,
    next_sequence: &mut u64,
    on_event: &mut dyn FnMut(LifecycleEvent),
) -> Result<(), WeftonError> {
    let start = Instant::now();
    let mut budget = deadline.remaining_ms;
    if let Some(absolute) = deadline.absolute_not_after_utc {
        let millis = absolute
            .duration_since(crate::wall_now())
            .unwrap_or_default()
            .as_millis();
        budget = budget.min(u64::try_from(millis).unwrap_or(u64::MAX));
    }
    loop {
        let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let remaining = budget.saturating_sub(elapsed);
        if remaining == 0 {
            return Ok(());
        }
        let Some(obs) = source.wait(Duration::from_millis(remaining))? else {
            return Ok(());
        };
        // The source may answer after the budget elapsed; a late notice is
        // dropped without delivery and without consuming its sequence number.
        if start.elapsed() > Duration::from_millis(budget) {
            return Ok(());
        }
        let Some(kind) = lifecycle_event_kind(&obs.notice) else {
            continue;
        };
        let reason = match kind {
            LifecycleEventKind::SuspendNotice => "suspend_notice",
            LifecycleEventKind::Resume => "resume",
            LifecycleEventKind::ShutdownNotice => "shutdown_notice",
            LifecycleEventKind::SignOut => "sign_out",
            LifecycleEventKind::EligibleStart
            | LifecycleEventKind::AppFailure
            | LifecycleEventKind::IntentionalStop => continue,
        };
        let seq = *next_sequence;
        *next_sequence = seq.saturating_add(1);
        let event_id = format!("{boot_identity}:{seq}");
        let notice_deadline = obs.notice_deadline_ms.map(|ms| PlatformDeadline {
            operation_id: event_id.clone(),
            phase: "notice".into(),
            remaining_ms: ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        });
        on_event(LifecycleEvent {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("os-event-{seq}"),
            scope: scope.clone(),
            reason_code: reason.into(),
            event_id,
            event_sequence: seq,
            boot_identity: boot_identity.into(),
            login_session_identity: obs.login_session_identity,
            event: kind,
            observed_at: crate::wall_now(),
            notice_deadline,
            clock_evidence: if boot_identity.is_empty() {
                ClockEvidence::Unconfirmed
            } else {
                clock_evidence.clone()
            },
            stop_intent_revision: 0,
            relaunch_attempt_ledger_ref: None,
        });
    }
}

pub fn observe_clock_with(
    clock: &OperationClock,
    sample: &crate::clock::PairedClockSample,
) -> OperationClock {
    let mut result = clock.clone();
    if sample.boot_identity.is_empty()
        || sample.suspend_inclusive_ms < sample.awake_ms
        || sample.source == crate::clock::ClockSourcePair::MacContinuousAbsolute
        || (!clock.boot_identity.is_empty() && clock.boot_identity != sample.boot_identity)
    {
        result.clock_evidence = ClockEvidence::Unconfirmed;
        return result;
    }
    result.boot_identity = sample.boot_identity.clone();
    // A verified baseline survives only when it agrees with the new paired
    // sample: same boot, same source and non-regressing counters. Anything
    // else contradicts the history it vouches for.
    if let ClockEvidence::VerifiedWithBaseline {
        boot_identity,
        source,
        awake_ms,
        suspend_inclusive_ms,
        ..
    } = &result.clock_evidence
    {
        let source_matches = match source.as_str() {
            "LinuxBoottimeMonotonic" => {
                sample.source == crate::clock::ClockSourcePair::LinuxBoottimeMonotonic
            }
            "WindowsInterruptTimes" => {
                sample.source == crate::clock::ClockSourcePair::WindowsInterruptTimes
            }
            "MacContinuousAbsolute" => {
                sample.source == crate::clock::ClockSourcePair::MacContinuousAbsolute
            }
            _ => false,
        };
        if *boot_identity != sample.boot_identity
            || !source_matches
            || *awake_ms > sample.awake_ms
            || *suspend_inclusive_ms > sample.suspend_inclusive_ms
        {
            result.clock_evidence = ClockEvidence::Unconfirmed;
        }
    } else {
        result.clock_evidence = ClockEvidence::Verified;
    }
    result
}

pub trait DelayInhibitorBackend {
    fn acquire(&self) -> Result<Duration, WeftonError>;
    fn release(&self) -> Result<(), WeftonError>;
}

pub fn acquire_delay_inhibitor_with(
    backend: &dyn DelayInhibitorBackend,
) -> Result<DelayInhibitor, WeftonError> {
    Ok(DelayInhibitor {
        max_delay: backend.acquire()?,
    })
}

pub fn release_delay_inhibitor_with(
    backend: &dyn DelayInhibitorBackend,
    _inhibitor: DelayInhibitor,
) -> Result<(), WeftonError> {
    backend.release()
}

fn logind_unavailable() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("logind_transport_unavailable".into()),
    );
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "logind transport is not available in this build".into(),
        details,
    }
}
