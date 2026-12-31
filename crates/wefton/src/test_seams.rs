/// Only compiled with test-runtime (like the call site in
/// `n01_session_command.rs`) so the installed command file never names a
/// test env var.
#[cfg(feature = "test-runtime")]
pub fn count_composition() {
    let Ok(path) = std::env::var("WEFTON_TEST_COMPOSITION_COUNT") else {
        return;
    };
    if path.is_empty() {
        return;
    }
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "composed");
    }
}

/// Only compiled with test-runtime (like the call site in
/// `n01_commands_review.rs`) so the installed command file never names a
/// test env var.
#[cfg(feature = "test-runtime")]
pub fn pause_between_record_and_close() {
    let Ok(dir) = std::env::var("WEFTON_TEST_REVIEW_LOCK_PAUSE") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    if std::fs::write(dir.join("paused"), "recorded\n").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if dir.join("release").exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Pause inside a dispatch review assignment after its rows (including the
/// seal's staged chain entry) are staged but before the command publishes.
/// When WEFTON_TEST_DISPATCH_STAGE_PAUSE names a directory, writes `staged`
/// there and waits up to 30s for `release`, so a test can commit a rival
/// chain write in between and prove the assignment runs again on the lost
/// number. Only compiled with test-runtime on Linux, like the call site in
/// `dispatch_command/launch.rs`, so the installed command file never names
/// a test env var. A retry finds `release` already present and continues.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub fn pause_after_dispatch_stage() {
    let Ok(dir) = std::env::var("WEFTON_TEST_DISPATCH_STAGE_PAUSE") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    if std::fs::write(dir.join("staged"), "staged\n").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && !dir.join("release").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Pause after a forced cancel commits, before its scan withdraws and
/// ends turns. When WEFTON_TEST_CLOSE_SCAN_PAUSE names a directory,
/// writes `paused` there and waits up to 30s for `release`, so a test
/// can read the committed task and start a turn in between, proving the
/// commit lands first and the scan after it finds the rest. Only
/// compiled with test-runtime on Linux, like the call site in
/// `close_sequence.rs`, so the installed command file never names a
/// test env var.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub fn pause_between_close_commit_and_scan() {
    let Ok(dir) = std::env::var("WEFTON_TEST_CLOSE_SCAN_PAUSE") else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    if std::fs::write(dir.join("paused"), "committed\n").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && !dir.join("release").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub fn pause_after_task_close() {
    let Ok(dir) = std::env::var("WEFTON_TEST_TASK_CLOSE_PAUSE") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    if std::fs::write(dir.join("paused"), "closed\n").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && !dir.join("release").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Open a relay route from explicit entries for the live-provider trial
/// in `tests/it/provider_live_trial.rs`. Test builds only; the keys come
/// from the trial's own environment and are never stored anywhere. Each
/// entry is `(provider, base_url, key, model)`. The socket folder is made
/// inside `session_dir`, as in `open_relay`. Behind the test feature:
/// the module itself is always compiled, but a trial route must never
/// exist in a release build.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
pub fn open_trial_route(
    name: &str,
    entries: &[(&str, &str, &str, &str)],
    turn_tokens: u64,
    day: std::sync::Arc<crate::app_entry::turn_relay::StoredDay>,
    health: crate::app_entry::turn_relay::StoredHealth,
    session_dir: &std::path::Path,
) -> Result<crate::app_entry::turn_relay::TurnRelay, wefton_foundation::core_error::WeftonError> {
    use crate::app_entry::turn_relay::{Entry, Place, StoredBooks, serve};
    let parts: Vec<Entry<'_>> = entries
        .iter()
        .map(|(provider, base_url, key, model)| Entry {
            provider,
            base_url,
            key,
            model,
        })
        .collect();
    let api = parts.first().map_or(String::new(), |first| {
        wefton_usage::api_route::client_api(first.provider)
    });
    serve(
        name,
        &api,
        &parts,
        StoredBooks::fixed(&day, turn_tokens),
        crate::app_entry::turn_relay::RelaySource::Explicit(Some(health)),
        Place::folder(session_dir)?,
    )
}

/// Promotion lock probe for the promotion tests. In debug builds only, when
/// WEFTON_TEST_PROMOTE_LOCK_PROBE names a directory, `start` writes `waiting`
/// there right before the promotion asks for the project lock, and `acquired`
/// writes `acquired` with the milliseconds the promotion then waited.
pub struct PromoteLockProbe(Option<(std::path::PathBuf, std::time::Instant)>);

impl PromoteLockProbe {
    pub fn start() -> Self {
        #[cfg(debug_assertions)]
        if let Some(dir) = std::env::var_os("WEFTON_TEST_PROMOTE_LOCK_PROBE")
            .filter(|dir| !dir.is_empty())
            .map(std::path::PathBuf::from)
            && std::fs::write(dir.join("waiting"), "waiting\n").is_ok()
        {
            return Self(Some((dir, std::time::Instant::now())));
        }
        Self(None)
    }

    pub fn acquired(self) {
        if let Some((dir, started)) = self.0 {
            let waited = started.elapsed().as_millis();
            let _ = std::fs::write(dir.join("acquired"), format!("{waited}\n"));
        }
    }
}

/// Fault point for part assigns. Reads WEFTON_TEST_REVIEW_PART_FAIL
/// (`after_assign` or `after_queue`); only compiled with test-runtime so the
/// installed command file never names a test env var.
#[cfg(feature = "test-runtime")]
pub fn review_part_fault_point() -> Option<String> {
    let fail = std::env::var("WEFTON_TEST_REVIEW_PART_FAIL").unwrap_or_default();
    (!fail.is_empty()).then_some(fail)
}

#[cfg(feature = "test-runtime")]
pub fn auto_part_fault_point() -> Option<String> {
    std::env::var("WEFTON_TEST_AUTO_PART_FAIL")
        .ok()
        .filter(|point| !point.is_empty())
}

#[cfg(feature = "test-runtime")]
pub fn loop_sync_hooks_from_env() -> wefton_review::review::loop_sync_hooks::LoopSyncTestHooks {
    let pause = std::env::var("WEFTON_TEST_LOOP_SYNC_PAUSE")
        .ok()
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            let dir = std::path::PathBuf::from(dir);
            std::sync::Arc::new(move || {
                if std::fs::write(dir.join("paused"), "syncing\n").is_err() {
                    return;
                }
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while std::time::Instant::now() < deadline {
                    if dir.join("release").exists() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }) as std::sync::Arc<dyn Fn() + Send + Sync>
        });
    let fails =
        std::env::var("WEFTON_TEST_LOOP_SYNC_FAIL").is_ok_and(|value| value == "after_verdict");
    let failures = if fails { u32::MAX } else { 0 };
    wefton_review::review::loop_sync_hooks::LoopSyncTestHooks {
        pause_before_loop: pause,
        failures: std::sync::Arc::new(failures.into()),
        fault_after_part_verdict: std::env::var_os("WEFTON_TEST_PART_AGGREGATE_FAULT").is_some(),
    }
}

/// Only compiled with test-runtime (like the call site in
/// `task_close.rs`) so the installed command file never names a
/// test env var.
#[cfg(feature = "test-runtime")]
pub fn task_create_ensure_fault() -> Option<wefton_foundation::core_error::WeftonError> {
    if std::env::var("WEFTON_TEST_TASK_CREATE_ENSURE_FAIL").is_err() {
        return None;
    }
    Some(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "test runner ensure failure".into(),
        details: Default::default(),
    })
}

#[doc(hidden)]
pub use crate::n01_commands::review_commands::review_refs::integrate::{CALLERS, Caller};

#[doc(hidden)]
pub fn integration_operations() -> impl Iterator<Item = (&'static str, &'static [Caller])> {
    use crate::n01_commands::review_commands::review_refs::integrate::OPERATIONS;
    OPERATIONS.iter().map(|row| (row.name, row.callers))
}
