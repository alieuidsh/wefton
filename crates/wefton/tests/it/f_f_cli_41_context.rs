//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn wefton(root: &Path, home: &Path) -> Command {
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(root)
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("WEFTON_LANG", "en")
        .env("LANG", "C.UTF-8")
        .env_remove("WEFTON_ACTOR")
        .env_remove("WEFTON_PROJECT")
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_AGENT")
        .env_remove("WEFTON_PRINCIPAL")
        .env_remove("WEFTON_DATA_DIR")
        .env_remove("WEFTON_PROJECT_ID")
        .stdin(std::process::Stdio::null());
    command
}

fn roots() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("ctx 根目錄");
    std::fs::create_dir_all(&root).unwrap();
    println!("context root: {}", root.display());
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    (temp, root, home)
}

fn show(root: &Path, home: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut command = wefton(root, home);
    let mut full: Vec<&str> = vec!["context", "show"];
    full.extend(args.iter().copied());
    command.args(&full);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn run(root: &Path, home: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut command = wefton(root, home);
    command.args(args);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn seed(root: &Path, actor: &str, project: &str) {
    let body = format!("{{\"actor\":{actor:?},\"project\":{project:?}}}",);
    std::fs::write(root.join("context.json"), body).unwrap();
}

#[test]
fn context_read_missing_is_empty() {
    let (_temp, root, home) = roots();
    assert!(!root.join("context.json").exists());
    let output = show(&root, &home, &["--data-dir", root.to_str().unwrap()], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], serde_json::Value::Null);
    assert_eq!(report["actor"]["source"], "none");
    assert_eq!(report["project"]["value"], serde_json::Value::Null);
    assert_eq!(report["project"]["source"], "none");
    assert!(!root.join("context.json").exists());
}

#[test]
fn context_read_saved_selected_root() {
    let (_temp, root, home) = roots();
    let first = root.join("first");
    let second = root.join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    seed(&first, "human:first", "first-project");
    seed(&second, "human:second", "second-project");
    let first = first.to_str().unwrap().to_owned();
    let second = second.to_str().unwrap().to_owned();
    for (args, actor, project) in [
        (
            vec!["--data-dir", first.as_str()],
            "human:first",
            "first-project",
        ),
        (
            vec!["--data-dir", second.as_str()],
            "human:second",
            "second-project",
        ),
    ] {
        let output = show(&root, &home, &args, &[]);
        assert!(output.status.success(), "{}", stderr(&output));
        let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
        assert_eq!(report["actor"]["value"], actor);
        assert_eq!(report["actor"]["source"], "file");
        assert_eq!(report["project"]["value"], project);
        assert_eq!(report["project"]["source"], "file");
    }
    let output = show(
        &root,
        &home,
        &["--data-dir", first.as_str(), "--data-dir", second.as_str()],
        &[],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], "human:second");
    let output = show(
        &root,
        &home,
        &["--data-dir", second.as_str(), "--data-dir", first.as_str()],
        &[],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], "human:first");
    let output = show(&root, &home, &[&format!("--data-dir={second}")], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], "human:second");
}

#[test]
fn context_read_invalid_json_is_usage() {
    let (_temp, root, home) = roots();
    std::fs::write(root.join("context.json"), "{oops").unwrap();
    let output = show(&root, &home, &["--data-dir", root.to_str().unwrap()], &[]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    let error = stderr(&output);
    assert!(error.contains("cannot read context file:"), "{error}");
    assert!(stdout(&output).is_empty(), "no output on usage failure");
    assert_eq!(std::fs::read(root.join("context.json")).unwrap(), b"{oops");
}

#[test]
fn context_read_failed_is_usage() {
    let (_temp, root, home) = roots();
    std::fs::create_dir(root.join("context.json")).unwrap();
    let output = show(&root, &home, &["--data-dir", root.to_str().unwrap()], &[]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    let error = stderr(&output);
    assert!(error.contains("cannot read context file:"), "{error}");
    assert!(root.join("context.json").is_dir());
}

#[test]
fn context_diagnostics_skip_context() {
    let (_temp, root, home) = roots();
    std::fs::write(root.join("context.json"), "{oops").unwrap();
    let flag = format!("--data-dir={}", root.to_str().unwrap());
    for args in [
        vec!["--help", flag.as_str()],
        vec!["-h", flag.as_str()],
        vec!["help", flag.as_str()],
    ] {
        let output = run(&root, &home, &args, &[]);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        assert!(
            !stderr(&output).contains("cannot read context file"),
            "{args:?}: {}",
            stderr(&output)
        );
    }

    let malformed = ("WEFTON_DATA_DIR", root.to_str().unwrap());
    for args in [vec!["--version"], vec!["-v"], vec!["version"]] {
        let output = run(&root, &home, &args, &[malformed]);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        assert!(
            !stdout(&output).is_empty() || !stderr(&output).contains("cannot read context file"),
            "{args:?}"
        );
        assert!(
            !stderr(&output).contains("cannot read context file"),
            "{args:?}: {}",
            stderr(&output)
        );
    }

    // `doctor` is a real command on Linux and Windows (see its command-table
    // entry): it reports platform faults with exit 1 and succeeds with 0,
    // never the usage exit 2. Only where the table registers no handler does
    // it stay the usage exit 2.
    let output = run(&root, &home, &["doctor", flag.as_str()], &[]);
    if cfg!(target_os = "linux") || cfg!(windows) {
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{}",
            stderr(&output)
        );
    } else {
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    }
    assert!(
        !stderr(&output).contains("cannot read context file"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn context_show_unknown_flag_is_bilingual() {
    let (_temp, root, home) = roots();
    let flag = format!("--data-dir={}", root.to_str().unwrap());
    for (args, en, zh) in [
        (
            vec!["context", "show", "--bogus", "value", flag.as_str()],
            "unknown flag for context show",
            "context show 有未知的選項",
        ),
        (
            vec!["context", "show", "bogus", flag.as_str()],
            "unknown flag for context show",
            "context show 有未知的選項",
        ),
        (
            vec!["context", "show", "--actor", flag.as_str()],
            "flag needs a value",
            "選項需要值",
        ),
        (
            vec!["context", "show", "--actor"],
            "flag needs a value",
            "選項需要值",
        ),
        (
            vec!["context", flag.as_str()],
            "unknown or missing subcommand",
            "不明的子命令或缺少子命令",
        ),
        (
            vec!["context", "show", "--data-dir"],
            "option --data-dir needs a value",
            "選項 --data-dir 需要值",
        ),
    ] {
        let output = run(&root, &home, &args, &[]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(en),
            "{args:?}: {}",
            stderr(&output)
        );
        let output = run(&root, &home, &args, &[("WEFTON_LANG", "zh-TW")]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(zh),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            !stderr(&output).contains(en),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn terminal_invalid_env_actor_is_usage_even_with_flag() {
    let (_temp, root, home) = roots();

    let output = show(
        &root,
        &home,
        &["--actor", "human:ok", "--data-dir", root.to_str().unwrap()],
        &[("WEFTON_ACTOR", "bogus")],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    let error = stderr(&output);
    assert!(
        error.contains("WEFTON_ACTOR must be human:<name>"),
        "{error}"
    );
}

#[test]
fn terminal_empty_env_project_falls_back_for_active_defaults() {
    let mut env = BTreeMap::new();
    env.insert("WEFTON_PROJECT".to_owned(), String::new());
    let saved = wefton_cli::cli_context::SavedContext {
        actor: None,
        project: Some("file-project".into()),
    };
    let (actor, project) = wefton::context_defaults::terminal_defaults(&env, &saved).unwrap();
    assert_eq!(actor, None);
    assert_eq!(project.as_deref(), Some("file-project"));

    let mut env = BTreeMap::new();
    env.insert("WEFTON_PROJECT_ID".into(), "env-id-project".into());
    let (_, project) = wefton::context_defaults::terminal_defaults(&env, &saved).unwrap();
    assert_eq!(project.as_deref(), Some("env-id-project"));
    env.insert("WEFTON_PROJECT".into(), "env-project".into());
    let (_, project) = wefton::context_defaults::terminal_defaults(&env, &saved).unwrap();
    assert_eq!(project.as_deref(), Some("env-project"));

    let (_temp, root, home) = roots();
    seed(&root, "human:file", "file-project");
    let output = show(
        &root,
        &home,
        &["--data-dir", root.to_str().unwrap()],
        &[("WEFTON_PROJECT", "")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["project"]["value"], "");
    assert_eq!(report["project"]["source"], "env");
}

#[test]
fn terminal_agent_identity_preserves_authorization() {
    let mut env = BTreeMap::new();
    env.insert("WEFTON_AGENT_ID".into(), "worker-1".into());
    let saved = wefton_cli::cli_context::SavedContext {
        actor: Some("human:saved".into()),
        project: Some("file-project".into()),
    };
    let (actor, project) = wefton::context_defaults::terminal_defaults(&env, &saved).unwrap();
    assert_eq!(actor, None);
    assert_eq!(project.as_deref(), Some("file-project"));
    let (_temp, root, home) = roots();
    seed(&root, "human:saved", "file-project");
    let output = show(
        &root,
        &home,
        &["--data-dir", root.to_str().unwrap()],
        &[("WEFTON_AGENT_ID", "worker-1")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], serde_json::Value::Null);
    assert_eq!(report["actor"]["source"], "none");
    assert_eq!(report["project"]["value"], "file-project");
    assert_eq!(report["project"]["source"], "file");
}

#[test]
fn context_show_actor_ecma_whitespace_through_installed_entry() {
    let (_temp, root, home) = roots();
    let dir = root.to_str().unwrap();
    // Person names can contain spaces, but never controls or a BOM.
    for actor in [
        "human:\u{FEFF}",
        "human:alice\u{FEFF}",
        "human:alice\u{0085}",
    ] {
        for output in [
            show(&root, &home, &["--actor", actor, "--data-dir", dir], &[]),
            show(
                &root,
                &home,
                &["--data-dir", dir],
                &[("WEFTON_ACTOR", actor)],
            ),
        ] {
            assert_eq!(
                output.status.code(),
                Some(2),
                "{actor:?}: {}",
                stderr(&output)
            );
            assert!(
                stderr(&output).contains("WEFTON_ACTOR must be human"),
                "{actor:?}: {}",
                stderr(&output)
            );
        }
    }
    let actor = "human:alice bob";
    let output = show(&root, &home, &["--actor", actor, "--data-dir", dir], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], actor);
    assert_eq!(report["actor"]["source"], "flag");

    let output = show(
        &root,
        &home,
        &["--data-dir", dir],
        &[("WEFTON_ACTOR", actor)],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["actor"]["value"], actor);
    assert_eq!(report["actor"]["source"], "env");
}

fn show_policy(root: &Path, home: &Path, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["--data-dir", root.to_str().unwrap()];
    args.extend(extra.iter().copied());
    let output = show(root, home, &args, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    serde_json::from_str(&stdout(&output)).unwrap()
}

#[test]
fn context_policy_set_show_clear_round_trip() {
    let (_temp, root, home) = roots();
    let dir = root.to_str().unwrap().to_owned();
    let set = run(
        &root,
        &home,
        &[
            "context",
            "set",
            "--context",
            "compact",
            "--agent",
            "ctx-a",
            "--data-dir",
            dir.as_str(),
        ],
        &[],
    );
    assert!(set.status.success(), "{}", stderr(&set));
    let stored: serde_json::Value = serde_json::from_str(&stdout(&set)).unwrap();
    assert_eq!(stored["agent"], "ctx-a");
    assert_eq!(stored["explicit"], "compact");

    let report = show_policy(&root, &home, &["--agent", "ctx-a"]);
    assert_eq!(report["agent"], "ctx-a");
    assert_eq!(report["policy"], "compact");
    assert_eq!(report["reason"], "explicit");
    assert_eq!(report["priorTurnCount"], 0);
    assert_eq!(report["hint"], serde_json::Value::Null);

    let other = show_policy(&root, &home, &["--agent", "ctx-b"]);
    assert_eq!(other["policy"], "continue");
    assert_eq!(other["reason"], "default-continue");

    let clear = run(
        &root,
        &home,
        &[
            "context",
            "clear",
            "--agent",
            "ctx-a",
            "--data-dir",
            dir.as_str(),
        ],
        &[],
    );
    assert!(clear.status.success(), "{}", stderr(&clear));
    let fallen = show_policy(&root, &home, &["--agent", "ctx-a"]);
    assert_eq!(fallen["policy"], "continue");
    assert_eq!(fallen["reason"], "default-continue");
}

#[test]
fn context_policy_invalid_value_is_bilingual() {
    let (_temp, root, home) = roots();
    let dir = root.to_str().unwrap().to_owned();
    let args = [
        "context",
        "set",
        "--context",
        "rebase",
        "--agent",
        "ctx-x",
        "--data-dir",
        dir.as_str(),
    ];
    let output = run(&root, &home, &args, &[]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("--context must be one of continue, compact, fresh"),
        "{}",
        stderr(&output)
    );
    let output = run(&root, &home, &args, &[("WEFTON_LANG", "zh-TW")]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("--context 必須是"),
        "{}",
        stderr(&output)
    );
    assert!(
        !stderr(&output).contains("must be one of"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn context_policy_failed_session_runs_record_no_turns() {
    let (_temp, root, home) = roots();
    let dir = root.to_str().unwrap().to_owned();
    let before = show_policy(&root, &home, &["--agent", "ctx-run-a", "--task", "task-1"]);
    assert_eq!(before["policy"], "fresh");
    assert_eq!(before["state"], "new");
    assert_eq!(before["reason"], "new-task");
    assert_eq!(before["priorTurnCount"], 0);

    for task in ["task-1", "task-2"] {
        let output = run(
            &root,
            &home,
            &[
                "session",
                "run",
                "--agent",
                "ctx-run-a",
                "--run-id",
                task,
                "--once",
                "--data-dir",
                dir.as_str(),
            ],
            &[],
        );
        assert!(!output.status.success(), "failed run must not succeed");
        assert!(
            stderr(&output).contains("agent not found"),
            "{}",
            stderr(&output)
        );
    }

    for task in ["task-1", "task-2"] {
        let report = show_policy(&root, &home, &["--agent", "ctx-run-a", "--task", task]);
        assert_eq!(report["priorTurnCount"], 0);
        assert_eq!(report["policy"], "fresh");
        assert_eq!(report["state"], "new");
        assert_eq!(report["reason"], "new-task");
    }
}
