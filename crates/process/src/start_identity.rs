//! The value that names a process on Linux, made only from what the kernel
//! keeps constant: the start ticks of `/proc/<pid>/stat` and the boot id.
//!
//! It has the type and stored form of a time so that records keep their shape,
//! but it is not one: its epoch is a far date chosen by the boot id. Earlier
//! programs wrote `btime + ticks`, and `btime` moves whenever the wall clock is
//! corrected, so those values are only compared, never produced.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// No wall-clock start time reaches this (year 2286); every identity does.
const EPOCH_BASE_SECS: u64 = 10_000_000_000;
/// How far the boot id spreads the epochs, so that the ranges of two boots
/// (each as long as that boot's uptime) do not overlap in practice.
const EPOCH_SPREAD_SECS: u64 = 1 << 37;
/// How far the clock may have moved since an old record was written for its
/// process still to be read as living.
const OLD_RECORD_ALLOWANCE_MS: u128 = 7 * 24 * 60 * 60 * 1000;

/// The identity of the process that started `ticks` after boot `boot_id`.
/// Whole milliseconds, which is what records keep.
pub fn from_ticks(boot_id: &str, ticks: u64, ticks_per_second: u64) -> Option<SystemTime> {
    let hash = boot_id
        .trim()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let epoch_ms = (EPOCH_BASE_SECS + hash % EPOCH_SPREAD_SECS).checked_mul(1000)?;
    let since_boot_ms = ticks.checked_mul(1000)?.checked_div(ticks_per_second)?;
    UNIX_EPOCH.checked_add(Duration::from_millis(epoch_ms.checked_add(since_boot_ms)?))
}

/// Whether the value is an identity of the present form (and so not a time).
pub fn is_identity(value: SystemTime) -> bool {
    value >= UNIX_EPOCH + Duration::from_secs(EPOCH_BASE_SECS)
}

/// The boot id of this kernel, or `None` where it cannot be read. A caller
/// without it has no identity to compare and must not call anything dead.
#[cfg(target_os = "linux")]
pub(crate) fn boot_id() -> Option<&'static str> {
    static BOOT_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(id) = BOOT_ID.get() {
        return Some(id);
    }
    match std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        Ok(text) if !text.trim().is_empty() => Some(BOOT_ID.get_or_init(|| text.trim().to_owned())),
        _ => {
            wefton_foundation::eprintln_clean!(
                "cannot read the boot id, so processes cannot be told apart / 讀不到開機識別碼，無法辨認處理程序"
            );
            None
        }
    }
}

/// The kernel's present idea of when it booted, which moves with the clock.
/// Read only to understand old records.
#[cfg(target_os = "linux")]
fn kernel_btime() -> Option<u64> {
    let kernel = std::fs::read_to_string("/proc/stat").ok()?;
    let btime: u64 = kernel
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    #[cfg(any(test, feature = "test-runtime"))]
    let btime = btime.checked_add_signed(simulated_clock_step())?;
    Some(btime)
}

#[cfg(not(target_os = "linux"))]
fn kernel_btime() -> Option<u64> {
    None
}

/// Tests move the clock here; no machine's clock is ever touched.
#[cfg(all(target_os = "linux", any(test, feature = "test-runtime")))]
fn simulated_clock_step() -> i64 {
    #[cfg(test)]
    let own = TEST_STEP_SECS.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    let own = 0;
    let named = std::env::var("WEFTON_TEST_CLOCK_STEP_SECS")
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .unwrap_or(0);
    own + named
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) static TEST_STEP_SECS: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(0);

/// What an earlier program would write today for this identity, in
/// milliseconds: `btime` in place of the boot id's epoch.
#[cfg(target_os = "linux")]
fn old_form_ms(identity: SystemTime) -> Option<u128> {
    let epoch = from_ticks(boot_id()?, 0, 1)?;
    let since_boot = identity.duration_since(epoch).ok()?.as_millis();
    Some(u128::from(kernel_btime()?) * 1000 + since_boot)
}

#[cfg(not(target_os = "linux"))]
fn old_form_ms(_identity: SystemTime) -> Option<u128> {
    let _ = kernel_btime();
    None
}

/// How an old record compares with a living process's identity.
pub(crate) enum OldRecord {
    /// Equal to the millisecond: the clock has not moved.
    Proven,
    /// Whole seconds apart, as a corrected clock leaves it (`btime` is in whole
    /// seconds, so the part below a second still comes from the ticks). Good
    /// enough to call the process living, not to signal it.
    Possible,
    Other,
}

/// `None` where the present `btime` cannot be read.
pub(crate) fn old_record(recorded: SystemTime, identity: SystemTime) -> Option<OldRecord> {
    let recorded = recorded.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let apart = old_form_ms(identity)?.abs_diff(recorded);
    Some(if apart == 0 {
        OldRecord::Proven
    } else if apart % 1000 == 0 && apart <= OLD_RECORD_ALLOWANCE_MS {
        OldRecord::Possible
    } else {
        OldRecord::Other
    })
}

#[cfg(all(test, target_os = "linux"))]
#[path = "start_identity_tests.rs"]
mod tests;
