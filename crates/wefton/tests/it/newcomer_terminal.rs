//! `status`, `doctor` and `login status` at a terminal before a sign-in:
//! each says its own thing first, then the one next step.
use std::path::Path;
use std::time::Duration;

/// Run one shell line on a pty, so the program sees a terminal.
fn paste(home: &Path, line: &str) -> String {
    let mut command = wefton_testkit::command_from("/usr/bin/script");
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("WEFTON_RUNNER_AUTO_START", "0");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command.args(["-qefc", line, "/dev/null"]);
    let result =
        crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120)).unwrap();
    String::from_utf8_lossy(&result.stdout).replace('\r', "")
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    (tmp, home, data)
}

fn next_count(text: &str) -> usize {
    text.matches("Next: ").count()
}

#[test]
fn terminal_status_shows_projects_then_one_next_step() {
    let (_tmp, home, data) = fixture();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(
        &home,
        &format!("'{wefton}' status --data-dir '{}'", data.display()),
    );
    assert!(text.contains("Projects / "), "{text}");
    assert!(text.contains("Not ready yet:"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
}

#[test]
fn terminal_doctor_shows_checks_then_one_next_step() {
    let (_tmp, home, data) = fixture();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(
        &home,
        &format!("'{wefton}' doctor --data-dir '{}'", data.display()),
    );
    assert!(text.contains("Host checks"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
}

#[test]
fn terminal_login_status_shows_vendors_then_one_next_step() {
    let (_tmp, home, data) = fixture();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(
        &home,
        &format!("'{wefton}' login status --data-dir '{}'", data.display()),
    );
    assert!(text.contains("\"signed in\" means"), "{text}");
    // Vendor rows before any fetch or sign-in: each names its fetch.
    assert!(text.contains("codex"), "{text}");
    assert!(text.contains("not installed"), "{text}");
    assert!(text.contains("wefton setup fetch --runtime"), "{text}");
    assert!(text.contains("Not ready yet:"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
}

/// Before setup, with a named folder: the true folder, then the one next
/// step (carrying --data-dir), never a second "Next step" line.
#[test]
fn terminal_status_before_setup_with_flag_names_dir_and_one_next_step() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(
        &home,
        &format!("'{wefton}' status --data-dir '{}'", data.display()),
    );
    assert!(
        text.contains(&format!("{} (missing / 不存在)", data.display())),
        "{text}"
    );
    assert!(!text.contains("Next step / 下一步"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
    assert!(
        text.contains(&format!("Next: wefton setup --data-dir {}", data.display())),
        "{text}"
    );
}

/// Before setup, with no flag: the resolved default folder (never blank),
/// then the one next step.
#[test]
fn terminal_status_before_setup_default_dir_names_true_path() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(&home, &format!("'{wefton}' status"));
    let want = home.join(".local").join("share").join("wefton");
    assert!(
        text.contains(&format!("{} (missing / 不存在)", want.display())),
        "{text}"
    );
    assert!(!text.contains(":  (missing"), "{text}");
    assert!(!text.contains("Next step / 下一步"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
}

/// Bare `wefton` before setup answers like `status`: a true path, one step.
#[test]
fn terminal_bare_before_setup_names_true_path_and_one_next_step() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(&home, &format!("'{wefton}'"));
    let want = home.join(".local").join("share").join("wefton");
    assert!(
        text.contains(&format!("{} (missing / 不存在)", want.display())),
        "{text}"
    );
    assert!(!text.contains(":  (missing"), "{text}");
    assert!(!text.contains("Next step / 下一步"), "{text}");
    assert_eq!(next_count(&text), 1, "{text}");
}
/// `project open` typed as printed in the repository: no --actor at a
/// terminal takes the person's own name, and the answer is short.
#[test]
fn real_iso_terminal_project_open_bare_takes_own_name_and_answers_short() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ],
    ] {
        let output = wefton_testkit::git::command()
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
    }
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    let data = root.join("data");
    std::fs::create_dir_all(data.join("sandbox")).unwrap();
    // An activated sandbox, as project-open tests do: effects authorize.
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        wefton_testkit::exec_fixture::write_executable(
            &bin.join(name),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "n01_project_open_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    std::fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();
    std::fs::write(
        data.join("sandbox/approved-roots.json"),
        serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
    )
    .unwrap();

    let wefton = env!("CARGO_BIN_EXE_wefton");
    let open = |dir: &Path| {
        let mut command = wefton_testkit::command_from("/usr/bin/script");
        command
            .current_dir(dir)
            .env_clear()
            .env("HOME", &root)
            .env("USER", "tester")
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "en_US.UTF-8")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        command.args([
            "-qefc",
            &format!("'{wefton}' project open --data-dir '{}'", data.display()),
            "/dev/null",
        ]);
        let result = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(120),
        )
        .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8_lossy(&result.stdout).replace('\r', "")
    };
    let text = open(&repo);
    assert!(
        text.contains(&format!("Opened project repo in {}.", repo.display())),
        "{text}"
    );
    assert!(!text.contains("\"ownerAgent\""), "{text}");
    // And it really opened: opening again says so, and status counts it.
    let again = open(&repo);
    assert!(again.contains("already open"), "{again}");
    let status = paste(
        &repo,
        &format!("'{wefton}' status --data-dir '{}'", data.display()),
    );
    assert!(status.contains("Projects / "), "{status}");
    assert!(status.contains("Projects / 專案: 1"), "{status}");
}

/// `status` at a terminal with a missing data folder: the next step stays
/// one, and it names the folder the command was given.
#[test]
fn terminal_status_missing_data_dir_keeps_one_next_step_with_the_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let missing = tmp.path().join("no-such-data");
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let text = paste(
        &home,
        &format!("'{wefton}' status --data-dir '{}'", missing.display()),
    );
    assert!(text.contains("missing"), "{text}");
    let nexts = text
        .lines()
        .filter(|line| line.contains("Next") || line.contains("下一步"))
        .count();
    assert_eq!(nexts, 1, "{text}");
    for line in text.lines().filter(|line| line.contains("wefton setup")) {
        assert!(
            line.contains("no-such-data"),
            "every printed setup names the given folder: {text}"
        );
    }
}

/// Ctrl+C during setup: one line on stderr, exit 130, never silent. The
/// test holds the data folder the way a running setup does, so its own
/// setup child waits on the setup lock inside the run — with the stop
/// notice armed — instead of racing past it.
#[test]
#[allow(unsafe_code)]
fn terminal_setup_ctrl_c_prints_one_stop_line() {
    use std::io::Read;
    use std::process::Stdio;
    let (_tmp, home, data) = fixture();
    let folder = std::fs::File::open(&data).unwrap();
    folder.lock().unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let mut command = wefton_testkit::command_from(wefton);
    command
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .args(["setup", "--data-dir"])
        .arg(&data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    let mut child = command.spawn().unwrap();
    let child_stderr = child.stderr.take().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let writer = seen.clone();
    let reader = std::thread::spawn(move || {
        let mut err = child_stderr;
        let mut buf = [0u8; 4096];
        loop {
            match err.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => writer.lock().unwrap().extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
    });
    // Our own child, a checked positive id: the only process this ends.
    let pid = child.id();
    assert!(pid > 1 && pid < i32::MAX as u32, "no child to stop");
    // The child idles only on the setup lock: nothing before it sleeps,
    // and it cannot pass the lock while this test holds it. Thirty
    // sleeping samples (about 3 s) prove it waits there, armed.
    let start = std::time::Instant::now();
    let mut sleeping = 0u32;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            drop(folder);
            let _ = reader.join();
            let err = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
            panic!("setup ended ({status}) while the folder was held: {err}");
        }
        if setup_child_is_sleeping(pid) {
            sleeping += 1;
        }
        if sleeping >= 30 {
            break;
        }
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().ok();
            drop(folder);
            panic!("setup never idled on the held folder");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let sent = unsafe { libc::kill(pid as i32, libc::SIGINT) };
    assert_eq!(sent, 0, "SIGINT to our own setup child");
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(90) {
            child.kill().ok();
            drop(folder);
            panic!(
                "setup did not stop after SIGINT: {}",
                String::from_utf8_lossy(&seen.lock().unwrap())
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    drop(folder);
    let _ = reader.join();
    let err = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
    assert_eq!(status.code(), Some(130), "{err}");
    assert!(
        !err.contains("[setup]"),
        "interrupted before the first step line: {err}"
    );
    assert_eq!(
        err.matches("stopped, run wefton setup again to go on")
            .count(),
        1,
        "{err}"
    );
}

/// The setup child sleeps (S) in `/proc`: on the setup lock's retry nap.
fn setup_child_is_sleeping(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(')')
        .is_some_and(|(_, after)| after.trim_start().starts_with('S'))
}
