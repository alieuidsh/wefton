#![cfg(target_os = "linux")]

use crate::harness;

#[test]
fn harness_process_defaults_runner_auto_start_off() {
    // The init hook forces the override off before any test runs, so
    // in-process command entries can never auto-start a daemon in this
    // binary (CLI children set it per command on top of this default).
    assert_eq!(
        std::env::var("WEFTON_RUNNER_AUTO_START").as_deref(),
        Ok("0"),
        "the test process must default the auto-start override to off"
    );
    let command = harness::ext::wefton_command();
    assert_eq!(
        command.get_envs().find_map(|(key, value)| {
            (key == "WEFTON_RUNNER_AUTO_START").then(|| value.map(|v| v.to_owned()))
        }),
        Some(Some(std::ffi::OsString::from("0"))),
        "the shared spawner forces the override off"
    );
}

#[test]
fn harness_children_never_start_a_runner_unless_the_test_chose_it() {
    let seen = |prepare: fn(&mut std::process::Command)| {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "echo \"${WEFTON_RUNNER_AUTO_START-unset}\""]);
        prepare(&mut command);
        let limit = std::time::Duration::from_secs(60);
        let output = harness::ext::run_command_timeout(&mut command, limit).unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    // An empty environment drops the process default; the runner puts it back.
    assert_eq!(seen(|command| _ = command.env_clear()), "0");
    assert_eq!(seen(|_| {}), "0");
    const NAME: &str = harness::ext::RUNNER_AUTO_START_ENV;
    assert_eq!(seen(|command| _ = command.env_clear().env(NAME, "1")), "1");
    assert_eq!(seen(|command| _ = command.env_remove(NAME)), "unset");
}

#[test]
fn harness_timeout_kills_whole_process_tree() {
    let start = std::time::Instant::now();
    let error = harness::ext::run_command_timeout(
        std::process::Command::new("sh").args(["-c", "sleep 3600 & sleep 3600"]),
        std::time::Duration::from_millis(200),
    )
    .expect_err("child with a grandchild holding stdout must hit the deadline");
    let elapsed = start.elapsed();
    eprintln!("harness process-tree timeout returned in {elapsed:?}: {error}");
    assert!(
        error.to_string().contains("timed out"),
        "clear timeout message: {error}"
    );
    assert!(
        error.to_string().contains("`sh`"),
        "program named only: {error}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(60),
        "deadline plus grace bounds the return, measured {elapsed:?}"
    );
}

#[test]
fn harness_timeout_error_redacts_secret_argument() {
    const SECRET: &str = "harness-secret-argument-9f27";
    let error = harness::ext::run_command_timeout(
        std::process::Command::new("sh").args(["-c", "sleep 3600", SECRET]),
        std::time::Duration::from_millis(200),
    )
    .expect_err("sleeping child must hit the deadline");
    assert!(
        !error.to_string().contains(SECRET),
        "timeout error redacts arguments: {error}"
    );
    assert!(
        !error.command.contains(SECRET),
        "timeout field redacts arguments"
    );
}

#[test]
fn harness_spawn_error_redacts_secret_argument() {
    const SECRET: &str = "harness-secret-argument-9f27";
    let error = harness::ext::run_command_timeout(
        std::process::Command::new("wefton-harness-missing-binary-9f27").arg(SECRET),
        std::time::Duration::from_millis(200),
    )
    .expect_err("missing binary must fail to spawn");
    assert!(
        !error.to_string().contains(SECRET),
        "spawn error redacts arguments: {error}"
    );
}

// /proc/PID/stat fields 3 and 22, after the parenthesized command.
fn process_state(stat: &str) -> (&str, u64) {
    let mut fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
    let state = fields.next().unwrap();
    let start = fields.nth(18).unwrap().parse().unwrap();
    (state, start)
}

#[test]
fn harness_timeout_escalates_past_sigterm_ignoring_grandchild() {
    let dir = tempfile::tempdir().expect("harness marker dir");
    let marker = dir.path().join("grandchild-survived");
    // A separate shell gives the grandchild its own $$ (a subshell would
    // report its parent). Only that shell can write the survival marker.
    let ready = dir.path().join("ready");
    let script = r#"
        trap '' TERM
        read -r stat < "/proc/$$/stat" || exit 1
        printf '%s\n' "$stat" > "$1" || exit 1
        sleep 3600
        exec touch "$2"
    "#;
    let start = std::time::Instant::now();
    let error = harness::ext::run_command_timeout(
        std::process::Command::new("sh")
            .args([
                "-c",
                r#"sh -c "$1" grandchild "$2" "$3" & sleep 3600"#,
                "parent",
                script,
            ])
            .arg(&ready)
            .arg(&marker),
        // A two-second deadline escalates the same way a minute does: the
        // grandchild ignores SIGTERM for the whole wait either way.
        std::time::Duration::from_secs(2),
    )
    .expect_err("child whose grandchild ignores SIGTERM must hit the deadline");
    let elapsed = start.elapsed();
    eprintln!("harness SIGTERM-ignoring process-tree timeout returned in {elapsed:?}: {error}");
    assert!(
        error.to_string().contains("timed out"),
        "clear timeout message: {error}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "timeout plus the fixed grace bounds the return even when SIGTERM is ignored, measured {elapsed:?}"
    );

    let stat = std::fs::read_to_string(ready).expect("grandchild installed its TERM trap");
    assert!(stat.ends_with('\n'), "incomplete readiness record");
    let pid: u32 = stat.split_whitespace().next().unwrap().parse().unwrap();
    let (_, started) = process_state(&stat);
    let dead = || match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(current) => {
            let (state, current_start) = process_state(&current);
            current_start != started || matches!(state, "Z" | "X")
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    // Keep the full marker horizon if death cannot be established yet.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !dead() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(dead(), "TERM-ignoring grandchild still alive");
    assert!(
        !marker.exists(),
        "SIGKILL reached the SIGTERM-ignoring grandchild (no survival marker)"
    );
}

#[test]
fn harness_termination_never_spawns_kill_helper() {
    if std::env::var_os("WEFTON_HARNESS_KILL_CHILD").is_none() {
        let dir = tempfile::tempdir().expect("harness fake bin dir");
        let fake = dir.path().join("kill");
        wefton_testkit::exec_fixture::write_executable(&fake, b"#!/bin/sh\nsleep 3600\n", 0o700)
            .expect("fake kill writes");
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![dir.path().to_path_buf()];
        paths.extend(std::env::split_paths(&old_path));
        let new_path = std::env::join_paths(paths).expect("harness PATH joins");
        let status = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "harness_selftest::harness_termination_never_spawns_kill_helper",
                "--nocapture",
            ])
            .env("PATH", new_path)
            .env("WEFTON_HARNESS_KILL_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let start = std::time::Instant::now();
    let result = harness::ext::run_command_timeout(
        std::process::Command::new("sh").args(["-c", "sleep 3600 & sleep 3600"]),
        std::time::Duration::from_millis(200),
    );
    let elapsed = start.elapsed();
    result.expect_err("sleeping child must hit the deadline");
    eprintln!("harness termination with a slow kill helper on PATH returned in {elapsed:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(60),
        "termination spawns no kill helper and stays bounded, measured {elapsed:?}"
    );
}

#[test]
fn harness_transports_override_is_per_instance() {
    use std::sync::Barrier;
    let barrier = Barrier::new(2);
    let (scripted, plain) = std::thread::scope(|scope| {
        let barrier_ref = &barrier;
        let scripted = scope.spawn(move || {
            barrier_ref.wait();
            let h = harness::Prod::new_with_scripted_runtime();
            (
                h.has_scripted_runtime(),
                h.execution_inputs().retained_backend.is_none(),
                h.runtime_transports().len(),
                h.routed_runtime_id("openai.codex").is_ok(),
            )
        });
        let plain = scope.spawn(move || {
            barrier_ref.wait();
            let h = harness::Prod::new();
            (
                h.has_scripted_runtime(),
                h.execution_inputs().retained_backend.is_none(),
                h.runtime_transports().len(),
                h.routed_runtime_id("openai.codex").is_ok(),
            )
        });
        (
            scripted.join().expect("scripted harness thread"),
            plain.join().expect("plain harness thread"),
        )
    });
    assert_eq!(
        scripted,
        (true, true, 1, true),
        "scripted instance sees only its own transports and no retained backend"
    );
    // Under test-runtime the production list also carries the test stub router.
    assert_eq!(
        plain,
        (
            false,
            false,
            if cfg!(feature = "test-runtime") { 6 } else { 5 },
            true
        ),
        "plain instance keeps the production transports (Codex, Muse, Grok, pi, Copilot) and the retained backend / 一般實例保留正式執行環境路由與後端"
    );
    let after = harness::Prod::new();
    assert!(
        !after.has_scripted_runtime(),
        "no scripted override survives the instance"
    );
    assert!(
        after.execution_inputs().retained_backend.is_some(),
        "plain harness after a scripted one keeps the retained backend"
    );
}

#[test]
fn harness_data_dir_matches_production_initialisation() {
    fn directory_set(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("data dir readable") {
                let path = entry.expect("data dir entry").path();
                if path.is_dir() {
                    out.push(
                        path.strip_prefix(root)
                            .expect("entry under root")
                            .to_path_buf(),
                    );
                    walk(root, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }
    let fresh = tempfile::tempdir().expect("production layout temp dir");
    std::fs::write(fresh.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: fresh.path().to_path_buf(),
        data_source: "harness".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("production compose failed: {}", failure.cause.message));
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None)
        .expect("production data-dir initialisation runs");
    let expected = directory_set(fresh.path());
    assert!(
        expected.contains(&std::path::PathBuf::from("budget")),
        "production initialisation creates budget/: {expected:?}"
    );
    assert!(
        expected.contains(&std::path::PathBuf::from("locks")),
        "production initialisation creates locks/: {expected:?}"
    );
    let h = harness::Prod::new();
    assert_eq!(
        directory_set(h.data_dir()),
        expected,
        "harness data dir has exactly the production directory set"
    );
}

#[test]
fn harness_output_bounded_when_grandchild_holds_pipe() {
    let start = std::time::Instant::now();
    let output = harness::ext::run_command_timeout(
        std::process::Command::new("sh").args(["-c", "sleep 3600 & printf harness-ok"]),
        std::time::Duration::from_secs(60),
    )
    .expect("exited child returns its output");
    let elapsed = start.elapsed();
    eprintln!("harness bounded output returned in {elapsed:?}");
    assert!(
        output.status.success(),
        "child succeeded: {:?}",
        output.status
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "harness-ok");
    assert!(
        elapsed < std::time::Duration::from_secs(60),
        "pipe drain is bounded even with a live grandchild, measured {elapsed:?}"
    );
}
