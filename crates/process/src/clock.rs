#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClockSourcePair {
    WindowsInterruptTimes,
    LinuxBoottimeMonotonic,
    MacContinuousAbsolute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedClockSample {
    pub source: crate::clock::ClockSourcePair,
    pub boot_identity: String,
    pub awake_ms: u64,
    pub suspend_inclusive_ms: u64,
}

#[cfg(target_os = "linux")]
pub mod linux_sampling;

pub fn read_paired_clock()
-> Result<crate::clock::PairedClockSample, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    {
        linux_sampling::native_pair()
    }
    #[cfg(target_os = "windows")]
    {
        native_windows_pair()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Err(clock_unconfirmed_error())
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn native_windows_pair() -> Result<PairedClockSample, wefton_foundation::core_error::WeftonError> {
    #[repr(C)]
    struct BootInfo {
        id: [u8; 16],
        firmware_type: u32,
        boot_flags: u64,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            info: *mut BootInfo,
            len: u32,
            result_len: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(value: *mut u64) -> i32;
    }
    #[link(name = "mincore")]
    unsafe extern "system" {
        fn QueryInterruptTime(value: *mut u64);
    }
    let mut info = BootInfo {
        id: [0; 16],
        firmware_type: 0,
        boot_flags: 0,
    };
    let ok = unsafe {
        NtQuerySystemInformation(
            90,
            &mut info,
            std::mem::size_of::<BootInfo>() as u32,
            std::ptr::null_mut(),
        ) >= 0
    };
    if !ok || info.id == [0; 16] {
        return Err(clock_unconfirmed_error());
    }
    for _ in 0..4 {
        let (mut before, mut awake, mut after) = (0, 0, 0);
        // SAFETY: the Windows APIs only write to these live local counters.
        unsafe {
            QueryInterruptTime(&mut before);
            if QueryUnbiasedInterruptTime(&mut awake) == 0 {
                return Err(clock_unconfirmed_error());
            }
            QueryInterruptTime(&mut after);
        }
        if let Some(suspend) = before.checked_sub(awake)
            && before == after
        {
            let awake_ms = awake / 10_000;
            return Ok(PairedClockSample {
                source: ClockSourcePair::WindowsInterruptTimes,
                boot_identity: info.id.iter().map(|b| format!("{b:02x}")).collect(),
                awake_ms,
                suspend_inclusive_ms: awake_ms + suspend / 10_000,
            });
        }
    }
    Err(clock_unconfirmed_error())
}

#[cfg(all(test, target_os = "linux"))]
fn read_consistent_pair(
    mut read_boot: impl FnMut() -> Result<String, wefton_foundation::core_error::WeftonError>,
    read_pair: impl FnOnce(
        &str,
    ) -> Result<PairedClockSample, wefton_foundation::core_error::WeftonError>,
) -> Result<PairedClockSample, wefton_foundation::core_error::WeftonError> {
    let before = read_boot()?;
    if before.is_empty() {
        return Err(clock_unconfirmed_error());
    }
    let pair = read_pair(&before)?;
    let after = read_boot()?;
    if after != before || pair.boot_identity != before {
        return Err(clock_unconfirmed_error());
    }
    Ok(pair)
}

#[cfg(all(test, target_os = "linux"))]
fn read_millis_with(
    read: &mut impl FnMut(rustix::time::ClockId) -> rustix::io::Result<rustix::time::Timespec>,
    id: rustix::time::ClockId,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let time = read(id).map_err(|_| clock_unconfirmed_error())?;
    counter_millis(time.tv_sec, time.tv_nsec)
}

#[cfg(target_os = "linux")]
fn counter_millis(sec: i64, nsec: i64) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let seconds = u64::try_from(sec).map_err(|_| clock_unconfirmed_error())?;
    let nanos = u64::try_from(nsec).map_err(|_| clock_unconfirmed_error())?;
    if nanos >= 1_000_000_000 {
        return Err(clock_unconfirmed_error());
    }
    seconds
        .checked_mul(1_000)
        .and_then(|value| value.checked_add(nanos / 1_000_000))
        .ok_or_else(clock_unconfirmed_error)
}

#[cfg(all(test, target_os = "linux"))]
fn read_pair_with(
    boot: &str,
    mut read: impl FnMut(rustix::time::ClockId) -> rustix::io::Result<rustix::time::Timespec>,
) -> Result<crate::clock::PairedClockSample, wefton_foundation::core_error::WeftonError> {
    use rustix::time::ClockId;

    let awake = read_millis_with(&mut read, ClockId::Monotonic)?;
    let inclusive = read_millis_with(&mut read, ClockId::Boottime)?;
    Ok(PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: boot.to_owned(),
        awake_ms: awake,
        suspend_inclusive_ms: inclusive,
    })
}

/// Time that runs on while the computer sleeps, for the age of an answer.
pub fn since_boot() -> std::time::Duration {
    #[cfg(target_os = "linux")]
    {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        std::time::Duration::new(
            now.tv_sec.unsigned_abs(),
            u32::try_from(now.tv_nsec).unwrap_or(0),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        // The monotonic clock of Windows counts the sleep.
        static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        ORIGIN.get_or_init(std::time::Instant::now).elapsed()
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn since_boot_counts_the_sleep() {
    // The kernel's uptime is the boot clock, sleep included.
    let uptime = std::fs::read_to_string("/proc/uptime").unwrap();
    let uptime: f64 = uptime.split_whitespace().next().unwrap().parse().unwrap();
    assert!((since_boot().as_secs_f64() - uptime).abs() < 5.0);
}

fn clock_unconfirmed_error() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("clock_unconfirmed".into()),
    );
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "clock_unconfirmed".into(),
        details,
    }
}

pub fn reconcile_operation_clock(
    _clock: &wefton_contracts::platform_policy_records::OperationClock,
    _previous: &crate::clock::PairedClockSample,
    _current: &crate::clock::PairedClockSample,
) -> Result<
    wefton_contracts::platform_policy_records::ClockReconcileResult,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_policy_records::{ClockReconcileResult, ClockReconcileStatus};
    use wefton_contracts::platform_records::ClockEvidence;

    let ClockEvidence::VerifiedWithBaseline {
        boot_identity,
        source,
        sampled_utc,
        awake_ms,
        suspend_inclusive_ms,
    } = &_clock.clock_evidence
    else {
        return Err(clock_unconfirmed_error());
    };
    let expected_source = match source.as_str() {
        "LinuxBoottimeMonotonic" => ClockSourcePair::LinuxBoottimeMonotonic,
        "WindowsInterruptTimes" => ClockSourcePair::WindowsInterruptTimes,
        "MacContinuousAbsolute" => ClockSourcePair::MacContinuousAbsolute,
        _ => return Err(clock_unconfirmed_error()),
    };
    if boot_identity.is_empty()
        || boot_identity != &_clock.boot_identity
        || *sampled_utc != _clock.started_utc
        || suspend_inclusive_ms < awake_ms
        || _previous.boot_identity != *boot_identity
        || _current.boot_identity != *boot_identity
        || _previous.source != expected_source
        || _current.source != expected_source
    {
        return Err(clock_unconfirmed_error());
    }
    let expected_awake = awake_ms
        .checked_add(_clock.elapsed_awake_ms)
        .ok_or_else(clock_unconfirmed_error)?;
    let expected_inclusive = suspend_inclusive_ms
        .checked_add(_clock.elapsed_awake_ms)
        .and_then(|v| v.checked_add(_clock.elapsed_suspend_ms))
        .ok_or_else(clock_unconfirmed_error)?;
    if _previous.awake_ms != expected_awake
        || _previous.suspend_inclusive_ms != expected_inclusive
        || _current.suspend_inclusive_ms < _current.awake_ms
    {
        return Err(clock_unconfirmed_error());
    }
    let awake = _current
        .awake_ms
        .checked_sub(expected_awake)
        .ok_or_else(clock_unconfirmed_error)?;
    let total = _current
        .suspend_inclusive_ms
        .checked_sub(expected_inclusive)
        .ok_or_else(clock_unconfirmed_error)?;
    let suspend = total
        .checked_sub(awake)
        .ok_or_else(clock_unconfirmed_error)?;
    let elapsed_awake = _clock
        .elapsed_awake_ms
        .checked_add(awake)
        .ok_or_else(clock_unconfirmed_error)?;
    let elapsed_suspend = _clock
        .elapsed_suspend_ms
        .checked_add(suspend)
        .ok_or_else(clock_unconfirmed_error)?;
    let remaining = _clock.remaining_ms.saturating_sub(total);
    let status = if remaining == 0 {
        ClockReconcileStatus::Expired
    } else {
        ClockReconcileStatus::WithinDeadline
    };
    let evidence = _clock.clock_evidence.clone();
    Ok(ClockReconcileResult {
        interface_revision: _clock.interface_revision.clone(),
        schema_version: _clock.schema_version,
        request_id: _clock.request_id.clone(),
        scope: _clock.scope.clone(),
        reason_code: _clock.reason_code.clone(),
        status,
        remaining_ms: remaining,
        elapsed_awake_ms: elapsed_awake,
        elapsed_suspend_ms: elapsed_suspend,
        clock_evidence: evidence,
        evidence_ref: None,
    })
}

pub fn elapsed_for_deadline_ms(
    _clock: &wefton_contracts::platform_policy_records::OperationClock,
) -> u64 {
    _clock
        .elapsed_awake_ms
        .saturating_add(_clock.elapsed_suspend_ms)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeClock;

impl wefton_execution_ports::clock::ClockPort for NativeClock {
    fn awake_beat(&self) -> Option<(String, u64)> {
        let pair = read_paired_clock().ok()?;
        (!pair.boot_identity.is_empty()).then_some((pair.boot_identity, pair.awake_ms))
    }
    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn local_offset_secs(&self, at: std::time::SystemTime) -> i64 {
        let seconds = at
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()) as libc::time_t;
        // SAFETY: `tm` is plain data that `localtime_r` fills; both pointers
        // are valid for the whole call.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
    fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
        std::time::Instant::now().checked_add(remaining)
    }
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Ok(read_paired_clock()?.boot_identity)
    }
    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            linux_sampling::native_sample()
        }
        #[cfg(target_os = "windows")]
        {
            let pair = read_paired_clock()?;
            Ok(wefton_execution_ports::clock::PairedSample {
                source: match pair.source {
                    ClockSourcePair::LinuxBoottimeMonotonic => "LinuxBoottimeMonotonic",
                    ClockSourcePair::WindowsInterruptTimes => "WindowsInterruptTimes",
                    ClockSourcePair::MacContinuousAbsolute => "MacContinuousAbsolute",
                }
                .into(),
                boot_identity: pair.boot_identity,
                awake_ms: pair.awake_ms,
                total_ms_incl_suspend: pair.suspend_inclusive_ms,
                wall_utc: std::time::SystemTime::now(),
                evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            Ok(wefton_execution_ports::clock::PairedSample {
                source: String::new(),
                boot_identity: String::new(),
                awake_ms: 0,
                total_ms_incl_suspend: 0,
                wall_utc: std::time::SystemTime::now(),
                evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            })
        }
    }
    fn now(&self) -> std::time::SystemTime {
        crate::wall_now()
    }
    fn sleep(&self, _ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(_ms))
    }
    #[cfg(target_os = "linux")]
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_records::ClockEvidence;
        let unavailable = || wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Clock boot identity is unavailable".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "clock_boot_identity_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        };
        if operation_id.is_empty() {
            return Err(unavailable());
        }
        let pair = read_paired_clock().map_err(|_| unavailable())?;
        if pair.suspend_inclusive_ms < pair.awake_ms {
            return Err(unavailable());
        }
        let started = crate::wall_now();
        Ok((
            pair.boot_identity.clone(),
            started,
            0,
            0,
            ClockEvidence::VerifiedWithBaseline {
                boot_identity: pair.boot_identity,
                source: "LinuxBoottimeMonotonic".into(),
                sampled_utc: started,
                awake_ms: pair.awake_ms,
                suspend_inclusive_ms: pair.suspend_inclusive_ms,
            },
        ))
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline {
            boot_identity,
            source,
            awake_ms,
            suspend_inclusive_ms,
            ..
        } = &_clock.clock_evidence
        else {
            return Err(clock_unconfirmed_error());
        };
        let source = match source.as_str() {
            "LinuxBoottimeMonotonic" => ClockSourcePair::LinuxBoottimeMonotonic,
            "WindowsInterruptTimes" => ClockSourcePair::WindowsInterruptTimes,
            "MacContinuousAbsolute" => ClockSourcePair::MacContinuousAbsolute,
            _ => return Err(clock_unconfirmed_error()),
        };
        let previous = PairedClockSample {
            source,
            boot_identity: boot_identity.clone(),
            awake_ms: awake_ms
                .checked_add(_clock.elapsed_awake_ms)
                .ok_or_else(clock_unconfirmed_error)?,
            suspend_inclusive_ms: suspend_inclusive_ms
                .checked_add(_clock.elapsed_awake_ms)
                .and_then(|v| v.checked_add(_clock.elapsed_suspend_ms))
                .ok_or_else(clock_unconfirmed_error)?,
        };
        let current = read_paired_clock()?;
        let result = reconcile_operation_clock(_clock, &previous, &current)?;
        if result.status
            == wefton_contracts::platform_policy_records::ClockReconcileStatus::ClockUnconfirmed
        {
            return Err(clock_unconfirmed_error());
        }
        Ok(result)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenClock {
    at: std::time::SystemTime,
}

impl FrozenClock {
    pub fn at(at: std::time::SystemTime) -> Self {
        Self { at }
    }
}

impl wefton_execution_ports::clock::ClockPort for FrozenClock {
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        NativeClock.boot_identity()
    }
    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        NativeClock.paired_sample()
    }
    fn now(&self) -> std::time::SystemTime {
        self.at
    }
    fn sleep(&self, ms: u64) {
        NativeClock.sleep(ms)
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        NativeClock.reconcile_clock(clock)
    }
    fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
        NativeClock.deadline_after(remaining)
    }
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        NativeClock.boot_clock_evidence(operation_id)
    }
}

thread_local! {
    static PINNED_WALL_NOW: std::cell::Cell<Option<std::time::SystemTime>> =
        const { std::cell::Cell::new(None) };
}

pub struct WallNowPin {
    previous: Option<std::time::SystemTime>,
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for WallNowPin {
    fn drop(&mut self) {
        PINNED_WALL_NOW.with(|pinned| pinned.set(self.previous));
    }
}

pub fn pin_wall_now(at: std::time::SystemTime) -> WallNowPin {
    let previous = PINNED_WALL_NOW.with(|pinned| pinned.replace(Some(at)));
    WallNowPin {
        previous,
        _thread: std::marker::PhantomData,
    }
}

pub fn pinned_wall_now() -> Option<std::time::SystemTime> {
    PINNED_WALL_NOW.with(|pinned| pinned.get())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{
        ClockSourcePair, PairedClockSample, read_consistent_pair, read_millis_with, read_pair_with,
    };
    use rustix::time::{ClockId, Timespec};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    fn assert_refusal(error: WeftonError) {
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "clock_unconfirmed");
        assert_eq!(
            error.details,
            [(
                "reason".into(),
                JsonValue::String("clock_unconfirmed".into())
            )]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn paired_read_refuses_boot_change_or_mismatched_sample() {
        let pair = |boot: &str| PairedClockSample {
            source: ClockSourcePair::LinuxBoottimeMonotonic,
            boot_identity: boot.into(),
            awake_ms: 10,
            suspend_inclusive_ms: 12,
        };
        let mut identities = ["before", "after"].into_iter();
        let error = read_consistent_pair(
            || Ok(identities.next().unwrap().into()),
            |boot| Ok(pair(boot)),
        )
        .unwrap_err();
        assert_refusal(error);
        let error =
            read_consistent_pair(|| Ok("before".into()), |_| Ok(pair("other"))).unwrap_err();
        assert_refusal(error);
        let sample = read_consistent_pair(|| Ok("before".into()), |boot| Ok(pair(boot))).unwrap();
        assert_eq!(sample.boot_identity, "before");
        assert_eq!(sample.awake_ms, 10);
        assert_eq!(sample.suspend_inclusive_ms, 12);
    }

    #[test]
    fn native_read_failures_refuse_each_clock_and_pair() {
        for id in [ClockId::Monotonic, ClockId::Boottime] {
            let result = read_millis_with(&mut |_| Err(rustix::io::Errno::IO), id);
            match result {
                Err(error) => assert_refusal(error),
                Ok(value) => panic!("unexpected clock value: {value}"),
            }
        }
        for failure_index in 0..2 {
            let mut calls = 0;
            let result = read_pair_with("boot", |_| {
                let index = calls;
                calls += 1;
                if index == failure_index {
                    Err(rustix::io::Errno::IO)
                } else {
                    Ok(Timespec {
                        tv_sec: 1,
                        tv_nsec: 0,
                    })
                }
            });
            match result {
                Err(error) => assert_refusal(error),
                Ok(value) => panic!("unexpected paired sample: {value:?}"),
            }
            assert_eq!(calls, failure_index + 1);
        }
    }

    #[test]
    fn wall_now_pin_freezes_now_and_restores_on_drop() {
        use super::{FrozenClock, pin_wall_now, pinned_wall_now};
        use wefton_execution_ports::clock::ClockPort;
        let first = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let second = first + std::time::Duration::from_secs(60);
        assert_eq!(pinned_wall_now(), None);
        let outer = pin_wall_now(first);
        assert_eq!(pinned_wall_now(), Some(first));
        assert_eq!(FrozenClock::at(first).now(), first);
        assert_eq!(FrozenClock::at(second).now(), second);
        let inner = pin_wall_now(second);
        assert_eq!(pinned_wall_now(), Some(second));
        drop(inner);
        assert_eq!(pinned_wall_now(), Some(first));
        drop(outer);
        assert_eq!(pinned_wall_now(), None);
    }
}
