//! A test that sleeps for seconds holds its place in the run and does
//! nothing. A fixed sleep of five seconds or more in a test file needs a
//! listed reason, and the list may only shrink. Run by check-test-lang,
//! which already reads every test file.

use std::collections::BTreeMap;

const LIMIT_SECS: u64 = 5;

/// The file, how many such sleeps it has, and why each has to be there.
/// Never add a row or raise a count: wait for the event, or move the clock or
/// the stored time the code under test reads.
#[rustfmt::skip]
const LISTED: &[(&str, usize, &str)] = &[
    ("crates/isolation-backends/src/bwrap_controls_tests.rs", 1, "a child holds its memory while the parent measures it"),
    ("crates/isolation-backends/tests/it/win_mxc_retained_acceptance.rs", 2, "a fixture program stays until the test ends it"),
    ("crates/process/tests/it/win_rt_spawn_owned_acceptance.rs", 1, "a child stays until its job closes"),
    ("crates/process/tests/it/wrt01_restricted_launch_acceptance.rs", 2, "children stay until their job closes"),
    ("crates/transports/tests/it/u_windows_login.rs", 1, "a descendant outlives the login program, to be found and ended"),
    ("crates/wefton/tests/it/ask_transfer.rs", 1, "both asks must reach the held lock, and nothing says when they have"),
    ("crates/wefton/tests/it/fixtures/win_prod_path_runtime.rs", 3, "a fixture program hangs until the test ends it"),
    ("crates/wefton/tests/it/host_svc_01_wiring/rec03_restart.rs", 1, "a child stays until it is killed in the middle of a delivery"),
    ("crates/wefton/tests/it/linux_prod_path/soak.rs", 2, "a hanging turn and a lost limit stand for a while, then nothing may have run"),
    ("crates/wefton/tests/it/linux_prod_path/soak_kill.rs", 1, "pauses between looks at a real run, under a deadline"),
    ("crates/wefton/tests/it/mcphook_01_session_entry_acceptance.rs", 1, "a task outlives its deadline; the test does not wait for it"),
    ("crates/wefton/tests/it/pi_real_turn.rs", 4, "a stand-in holds an answer, or time passes in which nobody may be asked"),
    ("crates/wefton/tests/it/real_iso_redteam.rs", 1, "a detached process gets time to write after its sandbox ended"),
    ("crates/wefton/tests/it/runner_command_real.rs", 1, "the daemon must still be there after its own waits"),
    ("crates/wefton/tests/it/win_rt_acl_acceptance.rs", 1, "a helper process waits to be ended"),
    ("crates/wefton/tests/it/winlift_retained/windows_tests/tests/cancel_close_owner.rs", 3, "helper processes wait to be ended"),
];

/// The number in `Duration::from_secs(61)` and its relatives, in seconds.
fn fixed_seconds(argument: &str) -> Option<u64> {
    let mut rest = argument.trim_start();
    for prefix in ["std::", "core::", "tokio::", "time::"] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    let rest = rest.strip_prefix("Duration::from_")?;
    let (unit, rest) = rest.split_once('(')?;
    let literal = rest.split_once(')')?.0.trim().trim_end_matches(',').trim();
    let literal = literal.replace('_', "");
    if matches!(unit, "secs_f32" | "secs_f64") {
        return match unit {
            "secs_f32" => std::time::Duration::try_from_secs_f32(
                literal.trim_end_matches("f32").parse().ok()?,
            ),
            _ => std::time::Duration::try_from_secs_f64(
                literal.trim_end_matches("f64").parse().ok()?,
            ),
        }
        .ok()
        .map(|duration| duration.as_secs());
    }
    let number: u64 = literal.trim_end_matches("u64").parse().ok()?;
    match unit {
        "secs" => Some(number),
        "millis" => Some(number / 1000),
        "micros" => Some(number / 1_000_000),
        "nanos" => Some(number / 1_000_000_000),
        "mins" => Some(number.saturating_mul(60)),
        _ => None,
    }
}

/// The lines of a file with a fixed sleep at or over the limit.
fn long_sleeps(text: &str) -> Vec<usize> {
    const CALL: &str = "sleep(";
    text.match_indices(CALL)
        .filter(|(at, _)| fixed_seconds(&text[at + CALL.len()..]).is_some_and(|s| s >= LIMIT_SECS))
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect()
}

fn judge(name: &str, lines: &[usize], listed: usize) -> Vec<String> {
    if lines.len() > listed {
        lines
            .iter()
            .map(|line| {
                format!("{name}:{line}: a fixed sleep of {LIMIT_SECS} s or more; wait for the event or move the clock")
            })
            .collect()
    } else if lines.len() < listed {
        vec![format!(
            "{name}: {} long sleeps left and {listed} listed; lower its row in xtask/src/test_sleep.rs",
            lines.len()
        )]
    } else {
        Vec::new()
    }
}

/// What is wrong in the given test files (path from the root, text).
pub fn check<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let listed: BTreeMap<&str, usize> = LISTED.iter().map(|(f, n, _)| (*f, *n)).collect();
    files
        .into_iter()
        .flat_map(|(name, text)| judge(name, &long_sleeps(text), *listed.get(name).unwrap_or(&0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{LISTED, check, long_sleeps};
    use std::path::Path;

    #[test]
    fn a_long_fixed_sleep_is_found_however_it_is_written() {
        let text = "sleep(Duration::from_secs(61));\n\
                    thread::sleep(\n    std::time::Duration::from_millis(5_000),\n);\n\
                    sleep(tokio::time::Duration::from_mins(1));\n\
                    sleep(Duration::from_secs(4));\nsleep(Duration::from_millis(20));\n\
                    sleep(pause);\n";
        assert_eq!(long_sleeps(text), [1, 2, 5]);
    }

    #[test]
    fn fractional_and_subsecond_units_use_the_same_five_second_limit() {
        let text = "sleep(Duration::from_secs_f32(5.0_f32));\n\
                    sleep(Duration::from_secs_f64(5e0));\n\
                    sleep(Duration::from_micros(5_000_000));\n\
                    sleep(Duration::from_nanos(5_000_000_000));\n\
                    sleep(Duration::from_secs_f64(50e-2));\n\
                    sleep(Duration::from_secs_f32(4.99));\n\
                    sleep(Duration::from_micros(4_999_999));\n\
                    sleep(Duration::from_nanos(4_999_999_999));\n\
                    sleep(Duration::from_micros(5_000_000 / rate));";
        assert_eq!(long_sleeps(text), [1, 2, 3, 4]);
    }

    #[test]
    fn an_unlisted_sleep_and_a_stale_row_are_both_red() {
        let sleep = "sleep(Duration::from_secs(61));\n";
        let found = check([("crates/a/tests/it/new.rs", sleep)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("new.rs:1:"), "{found:?}");
        let (file, count, _) = LISTED[0];
        assert!(check([(file, sleep.repeat(count).as_str())]).is_empty());
        assert_eq!(
            check([(file, sleep.repeat(count + 1).as_str())]).len(),
            count + 1
        );
        let stale = check([(file, "")]);
        assert!(stale[0].contains("lower its row"), "{stale:?}");
    }

    #[test]
    fn the_list_only_shrinks_and_names_files_that_exist() {
        let total: usize = LISTED.iter().map(|(_, count, _)| count).sum();
        assert!(
            total <= 32,
            "{total}: take a sleep out instead of listing it"
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (file, _, why) in LISTED {
            assert!(root.join(file).is_file(), "{file} is gone: remove its row");
            assert!(!why.is_empty(), "{file}");
        }
    }
}
