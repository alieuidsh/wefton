use super::{ClockSourcePair, PairedClockSample, clock_unconfirmed_error, counter_millis};
use std::time::{Duration, Instant, SystemTime};
use wefton_execution_ports::clock::PairedSample;
use wefton_foundation::core_error::WeftonError;

pub fn sample_with(
    mut boot: impl FnMut() -> Result<String, ()>,
    mut awake: impl FnMut() -> Result<(i64, i64), ()>,
    mut inclusive: impl FnMut() -> Result<(i64, i64), ()>,
    mut elapsed: impl FnMut() -> Duration,
    mut utc: impl FnMut() -> SystemTime,
) -> Result<PairedSample, WeftonError> {
    let before = boot().map_err(|()| clock_unconfirmed_error())?;
    if before.is_empty() {
        return Err(clock_unconfirmed_error());
    }
    let bound = Duration::from_millis(wefton_execution_ports::clock::clock_reconcile_bound_ms());
    if elapsed() >= bound {
        return Err(clock_unconfirmed_error());
    }
    let mut previous = None;
    let (awake_ms, total_ms_incl_suspend) = loop {
        let read = |(sec, nsec)| counter_millis(sec, nsec);
        let leading = read(awake().map_err(|()| clock_unconfirmed_error())?)?;
        let total = read(inclusive().map_err(|()| clock_unconfirmed_error())?)?;
        let trailing = read(awake().map_err(|()| clock_unconfirmed_error())?)?;
        if trailing < leading
            || total < leading
            || previous
                .is_some_and(|(last_awake, last_total)| leading < last_awake || total < last_total)
        {
            return Err(clock_unconfirmed_error());
        }
        if leading == trailing {
            break (leading, total);
        }
        if previous.is_some() || elapsed() >= bound {
            return Err(clock_unconfirmed_error());
        }
        previous = Some((trailing, total));
    };
    let after = boot().map_err(|()| clock_unconfirmed_error())?;
    let wall_utc = utc();
    if before != after || elapsed() >= bound {
        return Err(clock_unconfirmed_error());
    }
    Ok(PairedSample {
        source: "LinuxBoottimeMonotonic".into(),
        boot_identity: before,
        awake_ms,
        total_ms_incl_suspend,
        wall_utc,
        evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
    })
}

pub(super) fn native_sample() -> Result<PairedSample, WeftonError> {
    use rustix::time::{ClockId, DynamicClockId, clock_gettime_dynamic};
    use std::os::unix::fs::FileExt as _;
    static BOOT_ID: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();
    let read = |id| {
        clock_gettime_dynamic(DynamicClockId::Known(id))
            .map(|time| (time.tv_sec, time.tv_nsec))
            .map_err(|_| ())
    };
    let origin = Instant::now();
    // Keep the kernel file open. Both reads still take a fresh sample
    // through that descriptor, including after a host suspend.
    if BOOT_ID.get().is_none() {
        let boot = std::fs::File::open("/proc/sys/kernel/random/boot_id")
            .map_err(|_| clock_unconfirmed_error())?;
        let _ = BOOT_ID.set(boot);
    }
    let boot = BOOT_ID.get().ok_or_else(clock_unconfirmed_error)?;
    sample_with(
        || {
            let mut bytes = [0; 128];
            let len = boot.read_at(&mut bytes, 0).map_err(|_| ())?;
            if len == bytes.len() {
                return Err(());
            }
            let value = std::str::from_utf8(&bytes[..len]).map_err(|_| ())?;
            Ok(value.trim_end_matches('\n').to_owned())
        },
        || read(ClockId::Monotonic),
        || read(ClockId::Boottime),
        || origin.elapsed(),
        SystemTime::now,
    )
}

pub(super) fn native_pair() -> Result<PairedClockSample, WeftonError> {
    let sample = native_sample()?;
    Ok(PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: sample.boot_identity,
        awake_ms: sample.awake_ms,
        suspend_inclusive_ms: sample.total_ms_incl_suspend,
    })
}
