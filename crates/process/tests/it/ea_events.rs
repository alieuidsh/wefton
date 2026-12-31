use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{LifecycleEvent, LifecycleEventKind as K};
use wefton_execution_ports::os_events::OsEventSource;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::clock::{ClockSourcePair, PairedClockSample};
use wefton_process::lifecycle_events::*;

fn error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "denied".into(),
        details: [("reason".into(), JsonValue::String("denied".into()))]
            .into_iter()
            .collect(),
    }
}
fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "data".into(),
        project_id: Some("project".into()),
    }
}
fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "phase".into(),
        remaining_ms: 60_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}
fn obs(notice: NativeOsNotice, ms: Option<u64>) -> ObservedNotice {
    ObservedNotice {
        notice,
        login_session_identity: "session".into(),
        notice_deadline_ms: ms,
    }
}
struct Source {
    items: VecDeque<Result<Option<ObservedNotice>, WeftonError>>,
    calls: usize,
}
impl OsNoticeSource for Source {
    fn wait(&mut self, _: Duration) -> Result<Option<ObservedNotice>, WeftonError> {
        self.calls += 1;
        self.items.pop_front().unwrap_or(Ok(None))
    }
}
fn source(items: Vec<ObservedNotice>) -> Source {
    Source {
        items: items.into_iter().map(|v| Ok(Some(v))).collect(),
        calls: 0,
    }
}
fn run(
    src: &mut Source,
    d: &PlatformDeadline,
    boot: &str,
    seq: &mut u64,
    events: &mut Vec<LifecycleEvent>,
) -> Result<(), WeftonError> {
    run_notices(
        src,
        &scope(),
        d,
        boot,
        ClockEvidence::Verified,
        seq,
        &mut |e| events.push(e),
    )
}
#[test]
fn all_notice_mappings() {
    use NativeOsNotice::*;
    let cases = [
        (WindowsSuspend, Some(K::SuspendNotice)),
        (WindowsResumeAutomatic, Some(K::Resume)),
        (WindowsResumeSuspend, Some(K::Resume)),
        (WindowsQueryEndSession, None),
        (
            WindowsEndSession {
                end_confirmed: false,
                logoff: false,
            },
            None,
        ),
        (
            WindowsEndSession {
                end_confirmed: false,
                logoff: true,
            },
            None,
        ),
        (
            WindowsEndSession {
                end_confirmed: true,
                logoff: false,
            },
            Some(K::ShutdownNotice),
        ),
        (
            WindowsEndSession {
                end_confirmed: true,
                logoff: true,
            },
            Some(K::SignOut),
        ),
        (
            LogindPrepareForSleep { starting: true },
            Some(K::SuspendNotice),
        ),
        (LogindPrepareForSleep { starting: false }, Some(K::Resume)),
        (
            LogindPrepareForShutdown { starting: true },
            Some(K::ShutdownNotice),
        ),
        (LogindPrepareForShutdown { starting: false }, None),
        (MacWillSleep, Some(K::SuspendNotice)),
        (MacDidWake, Some(K::Resume)),
        (MacSessionResignActive, None),
        (MacSessionBecomeActive, None),
        (MacWillPowerOff, Some(K::ShutdownNotice)),
        (MacLogoutTerminate, Some(K::SignOut)),
    ];
    for (notice, expected) in cases {
        assert_eq!(lifecycle_event_kind(&notice), expected);
    }
}
#[test]
fn events_skip_noncommitting_notices_and_preserve_fields() {
    use NativeOsNotice::*;
    let mut src = source(vec![
        obs(WindowsSuspend, Some(80)),
        obs(WindowsQueryEndSession, None),
        obs(LogindPrepareForShutdown { starting: false }, None),
        obs(MacSessionResignActive, None),
        obs(MacSessionBecomeActive, None),
        obs(MacDidWake, None),
        obs(MacWillPowerOff, Some(20)),
    ]);
    let mut events = vec![];
    let mut seq = 1;
    run(&mut src, &deadline(), "boot", &mut seq, &mut events).unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(seq, 4);
    for (i, (kind, reason, budget)) in [
        (K::SuspendNotice, "suspend_notice", Some(80)),
        (K::Resume, "resume", None),
        (K::ShutdownNotice, "shutdown_notice", Some(20)),
    ]
    .into_iter()
    .enumerate()
    {
        let e = &events[i];
        let n = i + 1;
        assert_eq!(e.interface_revision, "S15-IF-2");
        assert_eq!(e.schema_version, 1);
        assert_eq!(e.request_id, format!("os-event-{n}"));
        assert_eq!(e.scope, scope());
        assert_eq!(e.reason_code, reason);
        assert_eq!(e.event_id, format!("boot:{n}"));
        assert_eq!(e.event_sequence, n as u64);
        assert_eq!(e.boot_identity, "boot");
        assert_eq!(e.login_session_identity, "session");
        assert_eq!(e.event, kind);
        assert!(e.observed_at >= SystemTime::UNIX_EPOCH);
        assert_eq!(
            e.notice_deadline,
            budget.map(|ms| PlatformDeadline {
                operation_id: format!("boot:{n}"),
                phase: "notice".into(),
                remaining_ms: ms,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed
            })
        );
        assert_eq!(e.clock_evidence, ClockEvidence::Verified);
        assert_eq!(e.stop_intent_revision, 0);
        assert_eq!(e.relaunch_attempt_ledger_ref, None);
    }
}
#[test]
fn deadlines_sequences_empty_boot_and_missed_callback() {
    let mut src = source(vec![obs(NativeOsNotice::WindowsSuspend, None)]);
    let mut events = vec![];
    let mut seq = 1;
    let mut d = deadline();
    d.remaining_ms = 0;
    run(&mut src, &d, "boot", &mut seq, &mut events).unwrap();
    assert_eq!(src.calls, 0);
    d.remaining_ms = 1000;
    d.absolute_not_after_utc = Some(SystemTime::UNIX_EPOCH);
    run(&mut src, &d, "boot", &mut seq, &mut events).unwrap();
    assert_eq!(src.calls, 0);
    d.absolute_not_after_utc = None;
    run(&mut src, &d, "boot", &mut seq, &mut events).unwrap();
    let mut src = source(vec![obs(NativeOsNotice::MacDidWake, None)]);
    run(&mut src, &d, "boot", &mut seq, &mut events).unwrap();
    assert_eq!(events[0].event_id, "boot:1", "first event identity");
    assert_eq!(events[0].event_sequence, 1, "first event sequence");
    assert_eq!(events[1].event_id, "boot:2", "second event identity");
    assert_eq!(events[1].event_sequence, 2, "second event sequence");
    let mut src = source(vec![obs(NativeOsNotice::MacDidWake, None)]);
    run(&mut src, &d, "", &mut seq, &mut events).unwrap();
    assert_eq!(events[2].boot_identity, "", "empty boot identity");
    assert_eq!(events[2].event_sequence, 3, "third event sequence");
    assert_eq!(
        events[2].clock_evidence,
        ClockEvidence::Unconfirmed,
        "unverified clock"
    );
    let mut src = source(vec![]);
    let mut missed_events = vec![];
    run(&mut src, &d, "boot", &mut seq, &mut missed_events).unwrap();
    let delivered: Vec<_> = missed_events
        .iter()
        .map(|e| (e.event_id.as_str(), &e.event, e.reason_code.as_str()))
        .collect();
    assert_eq!(delivered, [], "missed callback delivers no events");
}
struct DelayedSource {
    notice: Option<ObservedNotice>,
    overrun: Duration,
}

impl OsNoticeSource for DelayedSource {
    fn wait(&mut self, budget: Duration) -> Result<Option<ObservedNotice>, WeftonError> {
        // Simulate a late wakeup: the source answers only after the budget
        // given to it has passed.
        std::thread::sleep(budget + self.overrun);
        Ok(self.notice.take())
    }
}

#[test]
fn crprocess_11_late_notice() {
    let mut short = deadline();
    short.remaining_ms = 100;
    let mut late = DelayedSource {
        notice: Some(obs(NativeOsNotice::MacWillSleep, None)),
        overrun: Duration::from_millis(100),
    };
    let mut events = vec![];
    let mut seq = 41u64;
    run_notices(
        &mut late,
        &scope(),
        &short,
        "boot",
        ClockEvidence::Verified,
        &mut seq,
        &mut |event: LifecycleEvent| events.push(event),
    )
    .unwrap();
    assert!(
        events.is_empty(),
        "a notice returned after the deadline must not be delivered"
    );
    assert_eq!(
        seq, 41,
        "a late notice must not consume its sequence number"
    );
    // An on-time control delivers exactly once.
    let mut prompt = source(vec![obs(NativeOsNotice::MacWillSleep, None)]);
    run(&mut prompt, &deadline(), "boot", &mut seq, &mut events).unwrap();
    assert_eq!(events.len(), 1, "on-time notice delivers exactly once");
    assert_eq!(seq, 42, "on-time notice consumes one sequence number");
}

fn paired(
    source: ClockSourcePair,
    boot: &str,
    awake_ms: u64,
    suspend_inclusive_ms: u64,
) -> PairedClockSample {
    PairedClockSample {
        source,
        boot_identity: boot.into(),
        awake_ms,
        suspend_inclusive_ms,
    }
}

fn baseline_clock() -> OperationClock {
    let mut clock = clock();
    clock.boot_identity = "boot-b".into();
    clock.clock_evidence = ClockEvidence::VerifiedWithBaseline {
        boot_identity: "boot-a".into(),
        source: "LinuxBoottimeMonotonic".into(),
        sampled_utc: SystemTime::UNIX_EPOCH,
        awake_ms: 1000,
        suspend_inclusive_ms: 1500,
    };
    clock
}

#[test]
fn crprocess_11_clock_baseline() {
    // A baseline from a different boot than the new paired sample is a
    // contradiction even when the outer boot matches the sample.
    let contradicted = observe_clock_with(
        &baseline_clock(),
        &paired(
            ClockSourcePair::LinuxBoottimeMonotonic,
            "boot-b",
            1200,
            1700,
        ),
    );
    assert_eq!(
        contradicted.clock_evidence,
        ClockEvidence::Unconfirmed,
        "a baseline from another boot must not stay verified"
    );
    // A different source contradicts the baseline too.
    let mut resourced = baseline_clock();
    resourced.clock_evidence = ClockEvidence::VerifiedWithBaseline {
        boot_identity: "boot-b".into(),
        source: "LinuxBoottimeMonotonic".into(),
        sampled_utc: SystemTime::UNIX_EPOCH,
        awake_ms: 1000,
        suspend_inclusive_ms: 1500,
    };
    let contradicted = observe_clock_with(
        &resourced,
        &paired(ClockSourcePair::WindowsInterruptTimes, "boot-b", 1200, 1700),
    );
    assert_eq!(
        contradicted.clock_evidence,
        ClockEvidence::Unconfirmed,
        "a baseline from another source must not stay verified"
    );
    // Regressing counters contradict the baseline as well.
    let contradicted = observe_clock_with(
        &resourced,
        &paired(ClockSourcePair::LinuxBoottimeMonotonic, "boot-b", 500, 1700),
    );
    assert_eq!(
        contradicted.clock_evidence,
        ClockEvidence::Unconfirmed,
        "regressing counters must not stay verified"
    );
    // A valid advancing pair preserves the baseline byte-for-byte.
    let valid = observe_clock_with(
        &resourced,
        &paired(
            ClockSourcePair::LinuxBoottimeMonotonic,
            "boot-b",
            1200,
            1700,
        ),
    );
    assert_eq!(
        valid.clock_evidence, resourced.clock_evidence,
        "a consistent advancing sample preserves the baseline"
    );
    assert_eq!(
        valid.boot_identity, "boot-b",
        "a consistent sample still records the boot"
    );
}

#[test]
fn source_error_preserves_delivered_events() {
    let mut src = source(vec![obs(NativeOsNotice::MacWillSleep, None)]);
    src.items.push_back(Err(error()));
    let mut events = vec![];
    let err = run(&mut src, &deadline(), "boot", &mut 1, &mut events).unwrap_err();
    assert_eq!(err, error());
    let delivered: Vec<_> = events
        .iter()
        .map(|e| (e.event_id.as_str(), &e.event, e.reason_code.as_str()))
        .collect();
    assert_eq!(
        delivered,
        [("boot:1", &K::SuspendNotice, "suspend_notice")],
        "the event delivered before the error remains available",
    );
}
fn clock() -> OperationClock {
    OperationClock {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "r".into(),
        scope: scope(),
        reason_code: "r".into(),
        operation_id: "o".into(),
        boot_identity: "boot".into(),
        owner_epoch: 1,
        started_utc: SystemTime::UNIX_EPOCH,
        remaining_ms: 100,
        elapsed_awake_ms: 4,
        elapsed_suspend_ms: 2,
        absolute_not_after_utc: None,
        phase: "p".into(),
        cancel_revision: 0,
        clock_evidence: ClockEvidence::Verified,
    }
}
#[test]
fn clock_evidence_requires_matching_unambiguous_pair() {
    let c = clock();
    let mut sample = PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: "boot".into(),
        awake_ms: 10,
        suspend_inclusive_ms: 11,
    };
    assert_eq!(
        observe_clock_with(&c, &sample).clock_evidence,
        ClockEvidence::Verified
    );
    let mut empty = c.clone();
    empty.boot_identity.clear();
    assert_eq!(observe_clock_with(&empty, &sample).boot_identity, "boot");
    sample.boot_identity.clear();
    assert_eq!(
        observe_clock_with(&c, &sample).clock_evidence,
        ClockEvidence::Unconfirmed
    );
    sample.boot_identity = "boot".into();
    sample.suspend_inclusive_ms = 9;
    assert_eq!(
        observe_clock_with(&c, &sample).clock_evidence,
        ClockEvidence::Unconfirmed
    );
    sample.suspend_inclusive_ms = 11;
    sample.source = ClockSourcePair::MacContinuousAbsolute;
    assert_eq!(
        observe_clock_with(&c, &sample).clock_evidence,
        ClockEvidence::Unconfirmed
    );
    sample.source = ClockSourcePair::LinuxBoottimeMonotonic;
    sample.boot_identity = "other".into();
    let mut expected = c.clone();
    expected.clock_evidence = ClockEvidence::Unconfirmed;
    assert_eq!(observe_clock_with(&c, &sample), expected);
}
struct Backend {
    releases: Cell<u32>,
    denied: bool,
}
impl DelayInhibitorBackend for Backend {
    fn acquire(&self) -> Result<Duration, WeftonError> {
        if self.denied {
            Err(error())
        } else {
            Ok(Duration::from_millis(42))
        }
    }
    fn release(&self) -> Result<(), WeftonError> {
        self.releases.set(self.releases.get() + 1);
        Ok(())
    }
}
#[test]
fn inhibitor_cycles_and_denial() {
    let b = Backend {
        releases: Cell::new(0),
        denied: false,
    };
    for n in 1..=2 {
        let i = acquire_delay_inhibitor_with(&b).unwrap();
        assert_eq!(inhibit_delay_max(&i), Duration::from_millis(42));
        release_delay_inhibitor_with(&b, i).unwrap();
        assert_eq!(b.releases.get(), n);
    }
    let denied = Backend {
        releases: Cell::new(0),
        denied: true,
    };
    assert_eq!(acquire_delay_inhibitor_with(&denied).unwrap_err(), error());
    assert_eq!(denied.releases.get(), 0);
}
#[test]
fn real_constructors_refuse_without_emitting() {
    let expected = WeftonError {
        code: ErrorCode::Unsupported,
        message: "logind transport is not available in this build".into(),
        details: [(
            "reason".into(),
            JsonValue::String("logind_transport_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    };
    let mut called = false;
    assert_eq!(
        NativeOsEventSource
            .run(&scope(), &deadline(), &mut |_| called = true)
            .unwrap_err(),
        expected
    );
    assert!(!called);
    assert_eq!(acquire_delay_inhibitor().unwrap_err(), expected);
}
