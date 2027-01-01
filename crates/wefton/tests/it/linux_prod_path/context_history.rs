//! The stored context policy, the turn count and the project selector,
//! through the installed program.
use super::*;

fn command(root: &Path, words: &[&str]) -> Output {
    let mut words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    words.push("--data-dir".into());
    words.push(root.to_string_lossy().into_owned());
    run_child(root, words, 30)
}

fn report(root: &Path, words: &[&str]) -> Value {
    let output = command(root, words);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{words:?}: {stderr}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn seeded() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    (data, root, workspace)
}

#[test]
fn context_clear_selects_between_duplicate_agent_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    let mut services = compose(&root);
    wefton::n01_commands::imp::ensure_bootstrap_directories(&services, None).unwrap();
    let state = &services.state_inputs().unwrap().state;
    let other_agent = "agent_22222222222222222222222222222222";
    for (project, agent, name) in [
        (PROJECT, AGENT, "first"),
        (D05_OTHER_PROJECT, other_agent, "second"),
    ] {
        put(
            state.store(),
            "projects",
            project,
            [
                ("name", text(name)),
                ("repo", text(workspace.to_str().unwrap())),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
        put(
            state.project_store(project).unwrap(),
            "agents",
            agent,
            [
                ("projectId", text(project)),
                ("name", text("worker")),
                ("role", text("worker")),
                ("status", text("IDLE")),
            ],
        );
    }
    close(&mut services);
    for project in [PROJECT, D05_OTHER_PROJECT] {
        report(
            &root,
            &[
                "context",
                "set",
                "--agent",
                "worker",
                "--project",
                project,
                "--context",
                "compact",
            ],
        );
    }
    let cleared = report(
        &root,
        &[
            "context",
            "clear",
            "--agent",
            "worker",
            "--project",
            PROJECT,
        ],
    );
    assert_eq!(cleared["agent"], AGENT);
    let first = report(
        &root,
        &["context", "show", "--agent", AGENT, "--project", PROJECT],
    );
    let second = report(
        &root,
        &[
            "context",
            "show",
            "--agent",
            other_agent,
            "--project",
            D05_OTHER_PROJECT,
        ],
    );
    assert_eq!(first["policy"], "continue");
    assert_eq!(second["policy"], "compact");
}

#[test]
fn real_iso_context_name_and_id_share_policy_and_count() {
    let (_data, root, _workspace) = seeded();
    report(
        &root,
        &[
            "context",
            "set",
            "--agent",
            "worker",
            "--context",
            "compact",
        ],
    );
    let shown = report(&root, &["context", "show", "--agent", AGENT]);
    assert_eq!(shown["policy"], "compact", "{shown}");
    report(&root, &["context", "clear", "--agent", AGENT]);
    let ran = command(
        &root,
        &[
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            "worker",
            "--actor",
            "human:test",
            "--context",
            "continue",
        ],
    );
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{stderr}");
    let shown = report(&root, &["context", "show", "--agent", AGENT]);
    assert_eq!(shown["priorTurnCount"], 1, "{shown}");
}

#[test]
fn real_iso_session_run_reads_an_inline_project_flag_over_a_tie() {
    let (_data, root, workspace) = seeded();
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    put(
        state.store(),
        "projects",
        D05_OTHER_PROJECT,
        [
            ("name", text("second")),
            ("repo", text(workspace.to_str().unwrap())),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    close(&mut services);
    let selector = format!("--project={D05_OTHER_PROJECT}");
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .current_dir(&workspace)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .stdin(std::process::Stdio::null())
        .args(["session", "run", "--once", "--agent", "nobody"])
        .args(["--actor", "human:test", selector.as_str(), "--data-dir"])
        .arg(&root);
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    assert!(command.get_envs().any(
        |(name, value)| name == wefton_testkit::RUNNER_AUTO_START_ENV
            && value == Some(std::ffi::OsStr::new("0"))
    ));
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(!stderr.contains("missing input: project"), "{stderr}");
}
