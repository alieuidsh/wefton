use std::process::Output;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn run(dir: &std::path::Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn bound_routes_never_exit_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let routes: [&[&str]; 9] = [
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--name",
            "w",
            "--task-title",
            "t",
        ],
        &[
            "agent",
            "retire",
            "worker-1",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
        &[
            "maintenance",
            "--only",
            "prune",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
        &[
            "maintenance",
            "pass",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
        &["maintenance", "--only", "cleanup", "--actor", "human:test"],
        &["backup", "restore", "missing"],
        &["status"],
        &["agent", "bogus"],
        &[
            "session",
            "run",
            "--agent",
            "worker-1",
            "--once",
            "--write",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
    ];
    for route in routes {
        let output = run(dir.path(), route);
        assert_ne!(
            output.status.code(),
            Some(3),
            "{route:?}: {}",
            stderr(&output)
        );
        assert!(
            !stderr(&output).contains("not built"),
            "{route:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn json_flag_is_accepted_on_project_agent_and_leader_routes() {
    let dir = tempfile::tempdir().unwrap();
    let routes: [&[&str]; 3] = [
        &["project", "open", "--actor", "human:test", "--json"],
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--name",
            "worker",
            "--task-title",
            "probe",
            "--json",
        ],
        &[
            "leader",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--json",
        ],
    ];
    for route in routes {
        let output = run(dir.path(), route);
        let stderr = stderr(&output);
        assert!(
            !stderr.contains("unknown flag: --json"),
            "route {route:?}: {stderr}"
        );
    }
}

fn registered_command_paths() -> Vec<Vec<String>> {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};
    let context = GlobalContext {
        data_dir: PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let unused: wefton_cli::command_registry::OutputHandler =
        |_, _, _| unreachable!("only enumerate the registry here");
    let handlers = wefton::installed_command_handlers(unused, unused);
    let registry = wefton_cli::compose::installed_command_registry(context, unused, &handlers)
        .expect("build the installed registry");
    let mut paths = BTreeSet::new();
    for spec in registry.commands() {
        paths.insert(vec![spec.group.clone()]);
        for sub in spec.subcommands {
            let mut path = vec![spec.group.clone()];
            path.extend(sub.split_whitespace().map(str::to_owned));
            for usage in &spec.usage {
                let words = usage
                    .split_whitespace()
                    .take_while(|word| {
                        word.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                            && word
                                .bytes()
                                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
                    })
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                if words.starts_with(&path) {
                    paths.insert(words);
                }
            }
            paths.insert(path);
        }
    }
    assert!(!paths.is_empty());
    paths.into_iter().collect()
}

#[test]
fn every_registered_command_accepts_json_flag() {
    let mut rejected: Vec<String> = Vec::new();
    for path in registered_command_paths() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let mut command = crate::harness::ext::wefton_command();
        command
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path().join("home"))
            .env("WEFTON_DATA_DIR", &data)
            .env("TZ", "UTC")
            .env("LANG", "C")
            .current_dir(dir.path())
            .args(&path)
            .arg("--json")
            .arg("--data-dir")
            .arg(&data);
        // Exercise the flag parsers without a live sandbox and network canary.
        #[cfg(target_os = "linux")]
        if path == ["doctor"] {
            command.arg("--no-canary");
        } else if path == ["setup"] {
            // Setup has no --no-canary. Hide bwrap and mark sandbox setup
            // complete so the sign-in front still receives --json.
            command.env("PATH", dir.path().join("empty-bin"));
            let sandbox = data.join("sandbox");
            std::fs::create_dir(&sandbox).unwrap();
            std::fs::write(data.join("sandbox.json"), "{}").unwrap();
            std::fs::write(sandbox.join("approved-roots.json"), "[]").unwrap();
            std::fs::write(sandbox.join("git-metadata.json"), r#"{"git":false}"#).unwrap();
            crate::harness::cli::seed_settled_sandbox_authorization(&data);
        }
        // Only stderr can carry these parser errors. Avoid two pipe
        // readers per route while retaining a fresh CLI and a deadline.
        wefton_testkit::test_lang::pin_child_lang(&mut command);
        let errors = tempfile::tempfile_in(dir.path()).unwrap();
        let child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(errors.try_clone().unwrap())
            .spawn()
            .unwrap();
        let (_, timed_out) =
            crate::harness::ext::wait_for_command(child, std::time::Duration::from_secs(35));
        assert!(!timed_out, "execute wefton {path:?} --json timed out");
        let bytes = crate::harness::ext::command_output(errors, 1024 * 1024);
        let stderr = String::from_utf8_lossy(&bytes);
        if stderr.contains("unknown flag: --json")
            || stderr.contains("unknown option for") && stderr.contains("--json")
            || stderr.contains("unknown option --json")
            || stderr.contains("unknown option: --json")
        {
            rejected.push(format!("{path:?}: {stderr}"));
        }
    }
    assert!(
        rejected.is_empty(),
        "routes rejecting --json:\n{}",
        rejected.join("\n")
    );
}

#[test]
fn doctor_accepts_json_and_keeps_its_json_output() {
    // Doctor is registered on Linux and Windows alike (see its command-table
    // entry), so `--json` is accepted and prints JSON on both.
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["doctor", "--no-canary", "--json"]);
    assert_ne!(output.status.code(), Some(2), "{}", stderr(&output));
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("doctor --json continues to print JSON");
    assert!(value.get("ok").is_some(), "{value}");
}

#[cfg(unix)]
#[test]
fn prune_refuses_project_symlink_without_creating_outside_data_dir() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), data.path().join("projects")).unwrap();

    let output = run(
        data.path(),
        &[
            "maintenance",
            "--only",
            "prune",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );

    assert!(
        !output.status.success(),
        "maintenance prune unexpectedly succeeded: {}",
        stderr(&output)
    );
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        0,
        "prune created content through the projects symlink"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn review_routes_validate_required_arguments() {
    let dir = tempfile::tempdir().unwrap();
    for operation in ["assign", "record"] {
        let output = run(dir.path(), &["review", operation]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{operation}: {}",
            stderr(&output)
        );
        assert!(stderr(&output).contains("one task id"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn status_composes_on_an_empty_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["status"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        !stderr(&output).contains("runtime_unsupported"),
        "{}",
        stderr(&output)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn status_reports_a_missing_data_dir_without_creating_it() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent");
    let output = run(&missing, &["status"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["data_dir_missing"], true);
    assert!(report["version"]["version"].is_string());
    assert!(!missing.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn setup_reaches_the_machine_front_on_an_empty_data_dir() {
    let dir = wefton_testkit::snapshot_tempdir();
    let answers = dir.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();

    let cwd = dir.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let home = tempfile::tempdir().unwrap();
    let bin = dir.path().join("empty-bin");
    std::fs::create_dir(&bin).unwrap();
    let output = crate::harness::ext::wefton_command()
        .env("HOME", home.path())
        .env("PATH", &bin)
        .env("GIT_CEILING_DIRECTORIES", dir.path())
        .current_dir(&cwd)
        .args([
            "setup",
            "--no-project",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
            "--data-dir",
        ])
        .arg(dir.path())
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stderr(&output).contains("not built"),
        "{}",
        stderr(&output)
    );
    assert!(
        !report.contains("different store scope") && !stderr(&output).contains("store scope"),
        "stdout: {report} stderr: {}",
        stderr(&output)
    );
    let summary_line = report
        .lines()
        .last()
        .unwrap_or_else(|| panic!("missing setup summary; stderr: {}", stderr(&output)));
    let summary: serde_json::Value = serde_json::from_str(summary_line).unwrap();
    let steps = summary["steps"].as_array().expect("setup steps");
    let names: Vec<_> = steps
        .iter()
        .map(|step| step["step"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "data_dir", "sandbox", "signin", "probe", "models", "project"
        ]
    );
    for step in steps {
        assert!(step["elapsed_ms"].is_number(), "{step}");
    }
    if steps[1]["ok"] == true {
        assert!(
            report
                .lines()
                .any(|line| serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|value| value["front"] == "machine")),
            "stdout: {report} stderr: {}",
            stderr(&output)
        );
    } else {
        assert_eq!(steps[1]["ok"], false, "{report}");
        assert_eq!(steps[2]["ok"], false, "{report}");
        assert_eq!(steps[2]["detail"], "not_run", "{report}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn session_run_gets_past_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(
        dir.path(),
        &[
            "session",
            "run",
            "--agent",
            "worker-1",
            "--once",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
    );
    assert_ne!(output.status.code(), Some(3), "{}", stderr(&output));
    assert!(
        !stderr(&output).contains("not built"),
        "{}",
        stderr(&output)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn maint_removed_groups_hint() {
    let dir = tempfile::tempdir().unwrap();
    for route in [&["prune"][..], &["cleanup", "retry"][..]] {
        let output = run(dir.path(), route);
        assert_eq!(output.status.code(), Some(2), "{route:?}");
        let text = stderr(&output);
        assert!(text.contains("unknown command"), "{route:?}: {text}");
        assert!(
            text.contains("use: wefton maintenance / 請改用：wefton maintenance"),
            "{route:?}: {text}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn status_human_and_conflicting_flags() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let output = run(dir.path(), &["status", "--human"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = String::from_utf8(output.stdout).unwrap();
    for item in [
        "Data directory / 資料目錄:",
        "Projects / 專案:",
        "Plugins / 外掛:",
        "Resources / 資源: cpu ",
        "Quota / 配額: unknown",
    ] {
        assert!(text.contains(item), "{text}");
    }
    // Raw fields stay in --json only: a person reads sentences here.
    for raw in [
        "Retention / 保留:",
        "Mods / 模組:",
        "Project settings / 專案設定:",
    ] {
        assert!(!text.contains(raw), "{text}");
    }
    let output = run(dir.path(), &["status", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let machine = String::from_utf8(output.stdout).unwrap();
    // (`projectSettings` only exists while a project runs off-default
    // settings; there are no projects here.)
    for key in ["\"retention\"", "\"mods\""] {
        assert!(machine.contains(key), "{machine}");
    }
    let output = run(dir.path(), &["status", "--json", "--human"]);
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(target_os = "linux")]
#[test]
fn app_host_resources_are_known() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let output = run(dir.path(), &["status", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let resources = json["resources"].as_str().unwrap();
    assert!(!resources.contains("unknown"), "{resources}");
    for label in ["cpu ", "load ", "ram ", "disk "] {
        assert!(resources.contains(label));
    }
}
