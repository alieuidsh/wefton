//! Setup that admits a runtime says so, even while other setup items are open.
#![cfg(all(debug_assertions, target_os = "linux"))]

use super::real_iso_runtime_list_ship_01_acceptance::{
    cli, deadline, envelope, fixture, fixture_version,
};

#[test]
fn real_iso_setup_says_the_runtime_is_admitted() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let program = root.join("runtime.exe");
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--defaults",
            "--confirm",
            "--actor",
            "human:test",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    assert!(stdout.contains(r#""ready":true"#), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(r#""admissionPassed":true"#) && stdout.contains("admissionMessageEn"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn real_iso_admitted_login_without_terminal_refuses() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let program = root.join("runtime.exe");
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--defaults",
            "--confirm",
            "--actor",
            "human:test",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    assert!(
        stdout.contains("\"admissionPassed\":true"),
        "{stdout}\n{stderr}"
    );
    let (stdout, stderr) = cli(root, &["login", "copilot"]);
    assert!(
        stderr.contains("login_needs_terminal"),
        "{stdout}\n{stderr}"
    );
    assert!(!stdout.contains("GitHub Copilot CLI 1.0.0."), "{stdout}");
}

#[test]
#[allow(unsafe_code)]
fn real_iso_admitted_login_reports_tool_failure_timeout_and_no_signin() {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let _ = fixture(root);
    let program = root.join("runtime.exe");
    // The candidate reports the fixture release the envelope trusts: a
    // hardcoded 1.0.0 sits below the packed floor's copilot minimum and
    // the probe refuses it before the login flows run.
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'GitHub Copilot CLI {}.'; exit 0; fi\ncase \"$WF_LOGIN_TEST_CASE\" in fail) exit 23;; hang) echo $$ > \"$WF_LOGIN_TEST_PIDS\"; sleep 30 & echo $! >> \"$WF_LOGIN_TEST_PIDS\"; wait;; secret) echo made-up-secret;; *) exit 0;; esac\n",
        fixture_version()
    );
    std::fs::write(&program, script.as_bytes()).unwrap();
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), script.as_bytes(), false),
    )
    .unwrap();
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--defaults",
            "--confirm",
            "--actor",
            "human:test",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    assert!(
        stdout.contains("\"admissionPassed\":true"),
        "{stdout}\n{stderr}"
    );
    for (case, expected) in [
        ("fail", "login_not_signed_in"),
        ("hang", "login_timed_out"),
        ("success", "login_not_signed_in"),
        ("secret", "login_not_signed_in"),
    ] {
        let pid_file = root.join("fixture-pids");
        let mut master = -1;
        let mut slave = -1;
        // SAFETY: both output pointers are valid and the optional parameters are null.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                )
            },
            0
        );
        // SAFETY: openpty returned fresh owned descriptors.
        let mut master = unsafe { std::fs::File::from_raw_fd(master) };
        // SAFETY: openpty returned a separate owned slave descriptor.
        let slave = unsafe { std::fs::File::from_raw_fd(slave) };
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env("WF_LOGIN_TEST_CASE", case)
            .env("WF_LOGIN_TEST_PIDS", &pid_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env(
                "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
                root.join("embedded.json"),
            )
            .env(
                "WEFTON_TEST_RUNTIME_LIST_DEFAULT",
                format!("file://{}", root.join("source.json").display()),
            )
            .env_remove("WEFTON_RUNTIME_LIST_URL")
            .env_remove("META_API_KEY")
            .args(["login", "copilot", "--timeout", "1", "--data-dir"])
            .arg(root.join("data"))
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        command.process_group(0);
        let mut child = command.spawn().unwrap();
        let group = i32::try_from(child.id()).unwrap();
        drop(command);
        drop(slave);
        let end = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= end {
                // SAFETY: this group was created for this child, not the test runner.
                unsafe { libc::kill(-group, libc::SIGKILL) };
                let _ = child.wait();
                panic!("login did not finish: {case}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut output = Vec::new();
        // SAFETY: the descriptor is open and F_SETFL changes only its status flags.
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        let _ = master.read_to_end(&mut output);
        let output = String::from_utf8_lossy(&output);
        if case == "hang" {
            let pids = std::fs::read_to_string(&pid_file).unwrap_or_else(|error| {
                // SAFETY: this group was created for this child, not the test runner.
                unsafe { libc::kill(-group, libc::SIGKILL) };
                panic!("cannot read fixture PIDs: {error}")
            });
            if pids.lines().count() != 2 {
                // SAFETY: this group was created for this child, not the test runner.
                unsafe { libc::kill(-group, libc::SIGKILL) };
                panic!("expected two fixture PIDs: {pids}");
            }
            for pid in pids.lines() {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
                let live = match stat {
                    Ok(stat) => !matches!(
                        stat.rsplit_once(") ")
                            .and_then(|(_, tail)| tail.chars().next()),
                        Some('Z')
                    ),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => {
                        // SAFETY: this group was created for this child, not the test runner.
                        unsafe { libc::kill(-group, libc::SIGKILL) };
                        panic!("cannot inspect process {pid}: {error}");
                    }
                };
                if live {
                    // SAFETY: this group was created for this child, not the test runner.
                    unsafe { libc::kill(-group, libc::SIGKILL) };
                    panic!("login left process {pid} alive");
                }
            }
        }
        assert!(!status.success(), "{case}: {output}");
        assert!(output.contains(expected), "{case}: {output}");
        if case == "secret" {
            assert_eq!(output.matches("made-up-secret").count(), 1, "{output}");
            if let Ok(audit) = std::fs::read_to_string(root.join("data/audit.log")) {
                assert!(!audit.contains("made-up-secret"));
            }
        }
    }
}

/// One-command setup called by an agent stops with the plan
/// and the command for the person, before the data folder is
/// touched. Never hangs: no question on stdin.
#[test]
fn w14_setup_agent_stops_with_plan_and_person_command() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    // An agent actor reaches the setup gate, which stops it with the
    // plan and the person's command.
    let data = root.join("data");
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(root)
        .arg("setup")
        .arg("--data-dir")
        .arg(&data)
        .arg("--runtime")
        .arg("github.copilot")
        .arg("--actor")
        .arg("agent:lead-1")
        .env_remove("WEFTON_AGENT_ID");
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("Setup plan:"), "{text}");
    assert!(
        text.contains("runtime github.copilot: fetch the newest approved copy"),
        "{text}"
    );
    assert!(text.contains("setup_person_only"), "{text}");
    // The person's command starts from the refused folder: typed
    // elsewhere it would approve another write root.
    assert!(
        text.contains("ask the person to run `cd ")
            && text.contains(" && wefton setup --runtime github.copilot --data-dir "),
        "{text}"
    );
    // The printed command names a person, never the refused agent, so
    // running it does not refuse again with the same reason.
    assert!(text.contains("--actor human:<name>"), "{text}");
    assert!(!text.contains("agent:lead-1"), "{text}");
    assert!(
        !data.exists(),
        "a refused agent setup touches nothing: {text}"
    );
    // A bound agent is stopped even earlier, at dispatch, and also
    // touches nothing.
    let bound = root.join("bound-data");
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(root)
        .arg("setup")
        .arg("--data-dir")
        .arg(&bound)
        .env("WEFTON_AGENT_ID", "lead-1");
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("sandbox_person_refused"), "{text}");
    assert!(!bound.exists(), "a refused bound setup touches nothing");
}

/// A setup refusal for a run whose folder came
/// through the environment pins it with `WEFTON_DATA_DIR`, so the
/// person approves the same folder.
#[test]
fn real_iso_personask_r3_setup_refusal_keeps_env_data_dir() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let data = root.join("data");
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(root)
        .arg("setup")
        .arg("--runtime")
        .arg("github.copilot")
        .arg("--actor")
        .arg("agent:lead-1")
        .env("WEFTON_DATA_DIR", &data)
        .env_remove("WEFTON_AGENT_ID");
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("setup_person_only"), "{text}");
    assert!(
        text.contains(&format!("WEFTON_DATA_DIR={} wefton setup", data.display())),
        "the person's command keeps the data folder: {text}"
    );
    assert!(
        !data.exists(),
        "a refused agent setup touches nothing: {text}"
    );
}

/// One-command setup shows what it will admit and change before
/// it happens, and the person's own call is the yes for exactly that:
/// no second run, no question.
#[test]
fn real_iso_w14_setup_person_plan_shown_before_admission() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let program = root.join("runtime.exe");
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--json",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    // The runtime is admitted; the overall setup cannot finish here
    // (sign-in needs the person's terminal), so the assertion is the
    // admission, like the real_iso admission tests, not overall ready.
    assert!(
        stdout.contains(r#""admissionPassed":true"#),
        "{stdout}\n{stderr}"
    );
    let plan = stderr.find("Setup plan:").expect("the plan is shown first");
    let admitted = stderr
        .find("checked and admitted")
        .expect("the admission is reported");
    assert!(
        plan < admitted,
        "the plan comes before the admission:\n{stderr}"
    );
    assert!(
        stderr.contains("runtime github.copilot: admit the given file"),
        "{stderr}"
    );
    assert!(stderr.contains("sandbox: approve"), "{stderr}");
    assert!(stderr.contains("install the login resume unit"), "{stderr}");
}

/// A refusal never prints a command that is
/// refused. Refuse an agent's one-command setup, take the printed
/// person's command, fill in a name, paste it exactly: the plan is
/// shown and the runtime is admitted, with no person-only refusal.
#[test]
fn real_iso_w14_setup_printed_person_command_proceeds() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let program = root.join("runtime.exe");
    let (_, stderr) = cli(
        root,
        &[
            "setup",
            "--json",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
            "--actor",
            "agent:lead-1",
        ],
    );
    assert!(stderr.contains("setup_person_only"), "{stderr}");
    // The person's command is the span that holds `wefton setup ...`
    // and names a person; the plan's undo spans come first and are not
    // it. It starts from the refused folder (`cd <folder> && ...`):
    // paste it from there.
    let printed = stderr
        .split('`')
        .find(|part| part.contains("wefton setup ") && part.contains("human:"))
        .expect("the refusal prints the person's command");
    assert!(!printed.contains('\n'), "{printed:?}");
    let (folder, setup) = printed
        .split_once(" && ")
        .map(|(cd, rest)| {
            (
                cd.strip_prefix("cd ")
                    .expect("the folder prefix")
                    .trim_matches('\'')
                    .to_owned(),
                rest,
            )
        })
        .expect("the command starts from its folder");
    let line = setup.replace("human:<name>", "human:test");
    // Paste it exactly: the printed words, split like a shell, run with
    // the same fixture environment cli() uses.
    fn shell_words(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word = String::new();
        let mut chars = line.chars().peekable();
        let mut in_quote = false;
        while let Some(char) = chars.next() {
            if in_quote {
                if char == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                        word.push('\'');
                    } else {
                        in_quote = false;
                    }
                } else {
                    word.push(char);
                }
            } else if char == '\'' {
                in_quote = true;
            } else if char == '\\' {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            } else if char.is_whitespace() {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            } else {
                word.push(char);
            }
        }
        if !word.is_empty() {
            words.push(word);
        }
        assert!(!in_quote, "unbalanced quotes in {line:?}");
        words
    }
    let words = shell_words(&line);
    assert_eq!(words.first().map(String::as_str), Some("wefton"));
    assert_eq!(
        std::path::Path::new(&folder),
        std::fs::canonicalize(root).unwrap(),
        "the printed folder is the refused folder"
    );
    let mut pasted = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    pasted
        .args(&words[1..])
        .current_dir(&folder)
        .env("HOME", root.join("home"))
        .env_remove("WEFTON_RUNTIME_LIST_URL")
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            root.join("embedded.json"),
        )
        .env(
            "WEFTON_TEST_RUNTIME_LIST_DEFAULT",
            format!("file://{}", root.join("source.json").display()),
        )
        .env(wefton_testkit::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only");
    let output =
        crate::harness::ext::run_command_timeout(&mut pasted, std::time::Duration::from_secs(75))
            .expect("the pasted setup command terminates");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    // The printed command is never refused: the plan is shown and the
    // runtime is admitted. The overall setup cannot finish here
    // (sign-in needs the person's terminal), so no exit-status or
    // overall-ready assertion, like the real_iso admission tests.
    assert!(
        !stderr.contains("setup_person_only") && !stderr.contains("sandbox_person_refused"),
        "pasted: {line}\n{stderr}"
    );
    assert!(stderr.contains("Setup plan:"), "pasted: {line}\n{stderr}");
    assert!(
        stderr.contains("checked and admitted"),
        "pasted: {line}\n{stderr}"
    );
    assert!(
        stdout.contains(r#""admissionPassed":true"#),
        "pasted: {line}\n{stdout}\n{stderr}"
    );
}

/// The admission flags the refusals name must parse on setup.
/// The data dir is a file, so setup fails there; before the fix it
/// failed earlier with "unknown setup option".
#[test]
fn w08_setup_accepts_the_admission_flags_its_refusals_name() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let file = root.join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    for extra in [
        vec!["--confirm-unsigned-runtime"],
        vec!["--unverified-updates", "auto"],
    ] {
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(root)
            .arg("setup")
            .arg("--data-dir")
            .arg(&file);
        for flag in &extra {
            command.arg(flag);
        }
        let output = command.output().unwrap();
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{extra:?}: {text}");
        assert!(
            !text.contains("unknown setup option") && !text.contains("unknown setup flag"),
            "{extra:?} must parse on setup: {text}"
        );
    }
}

/// `--machine` and `--answers-file` never skip the
/// person: an agent actor stops here and touches nothing.
#[test]
fn real_iso_personask_r3_setup_machine_agent_refused() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let data = root.join("data");
    let answers = root.join("answers.json");
    std::fs::write(&answers, r#"{}"#).unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    #[cfg(target_os = "linux")]
    {
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        command.env("HOME", home);
    }
    for name in ["WEFTON_AGENT", "WEFTON_AGENT_ID", "WEFTON_PRINCIPAL"] {
        command.env_remove(name);
    }
    let output = command
        .current_dir(root)
        .args([
            "setup",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
            "--actor",
            "agent:lead-1",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("setup_person_only"), "{text}");
    assert!(
        !data.join("wefton.db").exists(),
        "a refused machine setup writes nothing: {text}"
    );
}

/// With pi in the plan, the plan says whose key it
/// runs on. The run is refused (an agent), so only the plan shows.
#[test]
fn real_iso_personask_r3_setup_plan_names_pi_key() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let (stdout, stderr) = cli(
        root,
        &["setup", "--runtime", "pi.pi", "--actor", "agent:lead-1"],
    );
    let text = format!("{stdout}\n{stderr}");
    assert!(text.contains("setup_person_only"), "{text}");
    assert!(
        text.contains("your own API key, paid by use"),
        "the pi plan names the key: {text}"
    );
}

/// The plan is the steps that then run, and nothing
/// else changes: the JSON report names the same six steps in order,
/// and every file the run creates or changes stands under the data
/// directory or the person's home (the login unit).
#[test]
fn real_iso_personask_r3_setup_plan_matches_disk() {
    fn snapshot(
        root: &std::path::Path,
    ) -> std::collections::BTreeMap<String, (u64, std::time::SystemTime)> {
        fn walk(
            dir: &std::path::Path,
            root: &std::path::Path,
            out: &mut std::collections::BTreeMap<String, (u64, std::time::SystemTime)>,
        ) {
            let entries = std::fs::read_dir(dir).unwrap();
            for entry in entries.take(10_000) {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else if out.len() < 10_000 {
                    let meta = entry.metadata().unwrap();
                    let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    out.insert(
                        path.strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                        (meta.len(), modified),
                    );
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        if root.is_dir() {
            walk(root, root, &mut out);
        }
        out
    }

    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let before = snapshot(root);
    assert!(!before.is_empty(), "the fixture stands before the run");
    let program = root.join("runtime.exe");
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--json",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    // The plan names every step, in run order.
    for line in [
        "data directory:",
        "sandbox: approve",
        "runtime github.copilot: admit the given file",
        "runtime probe:",
        "models sync:",
        "project: skipped",
    ] {
        assert!(stderr.contains(line), "the plan names {line:?}:\n{stderr}");
    }
    // The run executes the same steps, in the same order.
    let report: serde_json::Value = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix('{').map(|_| line))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no JSON report:\n{stdout}"));
    let steps: Vec<String> = report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["step"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        steps,
        [
            "data_dir", "sandbox", "signin", "probe", "models", "project"
        ],
        "the report names the planned steps:\n{stdout}"
    );
    assert!(
        stdout.contains(r#""admissionPassed":true"#),
        "the run admitted the runtime:\n{stdout}\n{stderr}"
    );
    // Nothing else changes: every new or changed file stands under
    // the data directory or the home (the login unit).
    let after = snapshot(root);
    let changed: Vec<&String> = after
        .iter()
        .filter(|(path, state)| before.get(*path) != Some(state))
        .map(|(path, _)| path)
        .collect();
    assert!(!changed.is_empty(), "the run wrote");
    let outside: Vec<&&String> = changed
        .iter()
        .filter(|path| {
            let path: &str = path;
            !(path.starts_with("data/") || path.starts_with("home/"))
        })
        .collect();
    assert!(
        outside.is_empty(),
        "every change stands under data/ or home/: {outside:?}"
    );
    let deleted: Vec<&String> = before
        .keys()
        .filter(|path| !after.contains_key(*path))
        .collect();
    assert!(deleted.is_empty(), "the run deletes nothing: {deleted:?}");
}

#[test]
#[allow(unsafe_code)]
fn real_iso_rights_before_fingerprint_wide_holder_noop_keeps_recovery() {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    // Rights go right BEFORE the before-fingerprint, through the real
    // `wefton login` on a terminal: a no-op sign-in over a too-wide
    // holder counts as unchanged and keeps the recovery files. With
    // the old order (fingerprint first) the wide holder reads as none,
    // the run looks new, and this test turns red.
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let _ = fixture(root);
    let program = root.join("runtime.exe");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'GitHub Copilot CLI {}.'; exit 0; fi\nexit 0\n",
        fixture_version()
    );
    std::fs::write(&program, script.as_bytes()).unwrap();
    std::fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), script.as_bytes(), false),
    )
    .unwrap();
    let (stdout, stderr) = cli(
        root,
        &[
            "setup",
            "--defaults",
            "--confirm",
            "--actor",
            "human:test",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            program.to_str().unwrap(),
        ],
    );
    assert!(
        stdout.contains("\"admissionPassed\":true"),
        "{stdout}\n{stderr}"
    );
    // Too-wide holder plus recovery files, like a person mid-renewal.
    let data = root.join("data");
    let dir = data.join("logins/github.copilot");
    std::fs::create_dir_all(&dir).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data.join("logins"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let holder = dir.join("config.json");
        std::fs::write(&holder, br#"{"refresh_token":"rt-1"}"#).unwrap();
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let pending = dir.join("config.json.wefton-pending");
    std::fs::write(&pending, b"{}").unwrap();
    let kept = dir.join("config.json.wefton-kept-000000000001-abc");
    std::fs::write(&kept, br#"{"refresh_token":"rt-kept"}"#).unwrap();
    // The sign-in needs a terminal: run it under a fresh pty pair.
    let mut master = -1;
    let mut slave = -1;
    // SAFETY: both output pointers are valid and the optional parameters are null.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    // SAFETY: openpty returned fresh owned descriptors.
    let mut master = unsafe { std::fs::File::from_raw_fd(master) };
    // SAFETY: openpty returned a separate owned slave descriptor.
    let slave = unsafe { std::fs::File::from_raw_fd(slave) };
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            root.join("embedded.json"),
        )
        .env(
            "WEFTON_TEST_RUNTIME_LIST_DEFAULT",
            format!("file://{}", root.join("source.json").display()),
        )
        .env_remove("WEFTON_RUNTIME_LIST_URL")
        .env_remove("META_API_KEY")
        .args(["login", "copilot", "--timeout", "30", "--data-dir"])
        .arg(&data)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    command.process_group(0);
    let mut child = command.spawn().unwrap();
    let group = i32::try_from(child.id()).unwrap();
    assert!(group > 1, "the login child must have its own group");
    let end = Instant::now() + Duration::from_secs(55);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= end {
            // SAFETY: this group was created for this child, not the test runner.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            panic!("login did not finish");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut output = Vec::new();
    // SAFETY: the descriptor is open and F_SETFL changes only its status flags.
    assert_eq!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        0
    );
    let _ = master.read_to_end(&mut output);
    let output = String::from_utf8_lossy(&output);
    assert!(
        !status.success(),
        "a no-op reports nothing changed: {output}"
    );
    assert!(
        output.contains("nothing changed"),
        "a no-op over widened rights stays unchanged: {output}"
    );
    assert!(pending.exists(), "pending must stay after no-op exit 0");
    assert!(kept.exists(), "kept must stay after no-op exit 0");
}
