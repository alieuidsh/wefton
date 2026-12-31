use super::*;
pub(super) const REVIEWED_MS: u64 = 60_000;
const TOTAL_MS: u64 = 300_000;
const TURN_MS: u64 = 120_000;
/// Shorter than the start of the scenario `slow_start`.
const SILENCE_MS: u64 = 6_000;
/// Shorter than the start of the scenario `hung_start`.
const HUNG_TOTAL_MS: u64 = 12_000;

pub(super) fn outer(budget_ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(budget_ms) + std::time::Duration::from_secs(120)
}

pub(super) fn setup(root: &Path, repo: &Path, scenario: &str) -> u64 {
    let limits = match scenario {
        "expiry" => Some((15_000, TOTAL_MS)),
        "slow_start" => Some((SILENCE_MS, TOTAL_MS)),
        "hung_start" => Some((SILENCE_MS, HUNG_TOTAL_MS)),
        _ => None,
    };
    if let Some((silence, total)) = limits {
        seed_with_limits(
            root,
            repo,
            object([
                ("firstEventMs", number(silence)),
                ("idleMs", number(silence)),
                ("totalMs", number(total)),
            ]),
        );
        total
    } else {
        seed_project_state(root, repo, TURN_MS);
        TURN_MS
    }
}

#[test]
fn real_iso_slow_start_is_not_silence_of_the_runtime() {
    lifecycle("slow_start");
}

/// A start that never ends is ended by the total limit, under its own name.
#[test]
fn real_iso_hung_start_is_ended_and_not_called_idle() {
    lifecycle("hung_start");
}

pub(super) fn check_hung_start(call: impl FnOnce() -> std::process::Output) {
    let begun = std::time::Instant::now();
    let out = call();
    let took = begun.elapsed();
    let error = String::from_utf8_lossy(&out.stderr);
    println!("hung start took {took:?}: {error}");
    assert!(!out.status.success(), "{out:?}");
    assert!(!error.contains("timeout_idle"), "{error}");
    // Which of the two clocks of the start runs out first depends on the
    // computer; both name the start.
    assert!(
        error.contains("session/new timed out") || error.contains("acp_open_expired"),
        "{error}"
    );
}

#[test]
fn real_iso_stalled_turn_expires_and_reaps_grandchild() {
    lifecycle("expiry");
}
