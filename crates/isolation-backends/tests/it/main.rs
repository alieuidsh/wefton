#![allow(missing_docs)]
#![allow(
    clippy::duplicate_mod,
    reason = "Repeated modules retain their test registrations and fixture scopes"
)]

// No test sees the home of the account that runs it.
wefton_testkit::made_up_home!();

// A turn on the host's network starts its runtime through the running program
// itself, which scopes itself first. The installed program answers that flag in
// `main`; here this test binary answers it, before the test harness reads the
// arguments and before the made-up home is set.
#[cfg(target_os = "linux")]
mod scoped_runtime_entry {
    use std::ffi::{OsStr, OsString};
    use wefton_isolation_backends::desktop_launch::{LANDLOCK_EXEC_FLAG, exec_landlocked};

    // SAFETY: a plain function pointer in the platform init array runs before
    // main, single-threaded. `.00100` comes after the entry in which the
    // standard library takes the arguments (`.00099`).
    #[allow(unsafe_code)]
    #[used]
    #[unsafe(link_section = ".init_array.00100")]
    static ENTRY: unsafe extern "C" fn() = enter;

    #[allow(unsafe_code)]
    unsafe extern "C" fn enter() {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(OsStr::new(LANDLOCK_EXEC_FLAG)) {
            let rest: Vec<OsString> = args.collect();
            exec_landlocked(&rest);
        }
    }
}

// A turn starts its agent through the helper in the running program
// itself, below the turn supervisor. The installed program answers that
// flag in `main`; here this test binary answers it, before the test
// harness reads the arguments and before the made-up home is set. A test
// binary owns no supervisor dispatch, so it execs the agent directly
// (no supervisor, no browser door); a test that must run below the real
// supervisor re-execs itself with the helper override instead (see
// `run_with_real_helper`). Tests that assert socket silence depend on
// the direct entry: with the override set they would see the door.
#[cfg(target_os = "linux")]
mod direct_exec_entry {
    use std::ffi::OsStr;
    use wefton_isolation_backends::bwrap_launch::{BWRAP_EXEC_FLAG, exec_helper_direct};

    // SAFETY: a plain function pointer in the platform init array runs before
    // main, single-threaded. `.00101` comes after the Landlock entry above.
    #[allow(unsafe_code)]
    #[used]
    #[unsafe(link_section = ".init_array.00101")]
    static ENTRY: unsafe extern "C" fn() = enter;

    #[allow(unsafe_code)]
    unsafe extern "C" fn enter() {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(OsStr::new(BWRAP_EXEC_FLAG)) {
            exec_helper_direct(args);
        }
    }
}

#[cfg(target_os = "linux")]
#[path = "../../src/test_scratch.rs"]
mod test_scratch;

#[cfg(target_os = "linux")]
fn run_in_isolated_process(name: &str) -> bool {
    const ISOLATED: &str = "WEFTON_RT3_FD_TEST";
    if std::env::var_os(ISOLATED).as_deref() == Some(std::ffi::OsStr::new(name)) {
        return false;
    }
    let scratch = test_scratch::Scratch::new("rt3-isolated").expect("isolated scratch");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(ISOLATED, name)
        .env("TMPDIR", scratch.as_ref())
        .output()
        .expect("run the descriptor check in an isolated test process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Re-run `name` in a child test process with the helper override pointing
/// at the freshly built `wefton` binary, so a really launched guest runs
/// below the real turn supervisor: every agent starts below it, and only
/// the real binary serves as the helper. Setting env in-process is
/// forbidden in this suite, so the child carries it. Returns true in the
/// parent (the test is done there); the child returns false and runs the
/// body. Without `test-runtime` (the override is compiled out then), or
/// without a built `wefton` binary next to the test binary, the parent
/// skips with the reason instead of failing.
#[cfg(target_os = "linux")]
fn run_with_real_helper(name: &str, marker: &str) -> bool {
    const TEST_SELF_EXECUTABLE_ENV: &str = "WEFTON_TEST_SELF_EXECUTABLE";
    if std::env::var_os(marker).is_some() {
        return false;
    }
    if !cfg!(feature = "test-runtime") {
        eprintln!(
            "SKIP {name}: rerun with --features test-runtime (the helper override is compiled out otherwise)"
        );
        return true;
    }
    let mut dir = std::env::current_exe().expect("test executable path");
    dir.pop();
    if dir.file_name().is_some_and(|name| name == "deps") {
        dir.pop();
    }
    let binary = dir.join("wefton");
    if !binary.is_file() {
        eprintln!(
            "SKIP {name}: no wefton binary next to the test binary (build the workspace first)"
        );
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--include-ignored"])
        .env(marker, "1")
        .env(TEST_SELF_EXECUTABLE_ENV, &binary)
        .output()
        .expect("run the supervised test in a child process");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "{name} in the supervised child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "{name} did not run exactly one test: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    true
}

/// Setting env in-process is forbidden in this suite: a test that must
/// change variables runs in a child process of its own. True in the
/// parent once that one passed (the test is done there); false in the
/// child, which runs the body. The child carries its own marker so
/// same-named tests never collide.
#[cfg(target_os = "linux")]
fn run_alone(name: &str, marker: &str) -> bool {
    if std::env::var_os(marker).is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--include-ignored"])
        .env(marker, "1")
        .output()
        .expect("run the test in a child process");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "{name} in the child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "{name} did not run exactly one test: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    true
}

// Source files some tests include name the launch table from the crate root.
#[cfg(target_os = "linux")]
use wefton_isolation_backends::launch_table;

pub mod backend_conformance;
mod check_home_tools_real;
pub mod common;
pub mod desktop_sandbox_acceptance;
pub mod f_f_isolation_backends_252_bounds;
pub mod f_f_isolation_backends_252_measure;
pub mod f_f_isolation_backends_29_refusals;
mod home_view_real;
pub mod lnx_d57_cargo_target_acceptance;
mod masktwo_cases;
mod masktwo_reads;
mod real_iso_dev_shm;
mod real_iso_grok_prepare;
pub mod real_iso_held_open;
mod real_iso_scratch;
mod real_iso_seat_sign_in;
mod real_iso_tty;
pub mod replaced_program;
pub mod rt3_secret_env;
pub mod rt3_secret_ff;
mod start_lines;
pub mod u_c5_isolation_backends_a_linux_bubblewrap;
pub mod u_c5_isolation_backends_a_linux_compare;
pub mod u_c5_isolation_backends_a_linux_probe;
pub mod u_c5_isolation_backends_b_win_paths;
pub mod u_c5_isolation_backends_b_win_probe_launch;
pub mod u_c5_isolation_backends_c_win_probe_platform;
pub mod u_c_backends_check_stubs;
pub mod u_n01_check_backend_a;
pub mod u_n01_check_backend_b;
pub mod u_n01_check_backend_c1;
pub mod u_n01_check_backend_c2;
pub mod u_n01_linux_exec;
pub mod u_n01_linux_exec_assembly;
pub mod u_n01_linux_exec_lifecycle;
pub mod u_n01_r7_retained;
pub mod u_r_egress_allowlist;
mod vanish_real;
pub mod win_mxc_retained_acceptance;
pub mod win_probe_load;
pub mod win_probe_policy;
pub mod win_red_list_acceptance;
pub mod win_rt_acl_ledger;
pub mod winsw_retain_acceptance;
pub mod wrt_05a_acceptance;
pub mod wrt_05b_acceptance;
pub mod wrt_06_acceptance;
pub mod wrt_07_acceptance;
pub mod wrt_08_acceptance;
pub mod wrt_10_acceptance;
