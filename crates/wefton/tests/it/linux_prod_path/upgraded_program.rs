//! A turn runner that stays alive while the installed program is replaced.

use std::fs;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use wefton_foundation::core_error::JsonValue;

use super::{AGENT, MESSAGE, PROJECT, close, compose, number, object, put, seed, text};

const NEXT_MESSAGE: &str = "msg_22222222222222222222222222222222";

struct Running(Option<Child>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn real_iso_turn_after_an_upgrade_asks_for_a_restart() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);

    // The same filesystem as the built program, so the first copy is a link;
    // the built program itself is never written to.
    let install = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let program = install.path().join("wefton");
    fs::hard_link(env!("CARGO_BIN_EXE_wefton"), &program).unwrap();

    let mut command = wefton_testkit::command_from(&program);
    command
        .args(["session", "run", "--write", "--project", PROJECT])
        .args(["--agent", AGENT, "--actor", "human:test"])
        .args(["--poll-ms", "5000", "--max-hops", "2", "--data-dir"])
        .arg(&root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    assert!(command.get_envs().any(
        |(name, value)| name == wefton_testkit::RUNNER_AUTO_START_ENV
            && value == Some(std::ffi::OsStr::new("0"))
    ));
    let child = command.spawn().unwrap();
    let mut running = Running(Some(child));

    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    wait_until("the first turn", || {
        project
            .list("reply-settlements", &|_| true)
            .is_ok_and(|rows| rows.len() == 1)
    });
    // Let the first turn's session close, so the next turn launches again.
    std::thread::sleep(Duration::from_millis(1_000));

    // As the installer does: remove the old file and write a new one.
    fs::remove_file(&program).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_wefton"), &program).unwrap();

    assert_ne!(NEXT_MESSAGE, MESSAGE);
    put(
        project,
        "messages",
        NEXT_MESSAGE,
        [
            ("schema_version", text("1")),
            ("message_id", text(NEXT_MESSAGE)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(AGENT)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request-next")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(2)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    close(&mut services);

    wait_until("the runner to exit", || {
        running
            .0
            .as_mut()
            .is_some_and(|child| child.try_wait().unwrap().is_some())
    });
    let output = running.0.take().unwrap().wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("wefton_upgraded_restart_required"),
        "{stderr}"
    );
}
