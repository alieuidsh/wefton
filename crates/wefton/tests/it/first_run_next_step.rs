//! A newcomer's first run through the installed program: each refusal says what to do next.
use std::path::Path;
use std::process::Output;

fn run(cwd: &Path, home: &Path, args: &[&str]) -> Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .current_dir(cwd)
        .env_clear()
        .env(
            "PATH",
            if args
                .first()
                .is_some_and(|arg| matches!(*arg, "status" | "doctor"))
            {
                home.as_os_str().to_owned()
            } else {
                std::env::var_os("PATH").unwrap_or_default()
            },
        )
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("LANG", "en_US.UTF-8");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command.args(args).output().unwrap()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "not one JSON object: {} / {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn refused_json_calls_are_one_object_on_stdout() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        &["nosuch", "--json"][..],
        &["usage", "status", "--bogus", "--json"],
        &["wait", "--bogus", "--json"],
    ] {
        let out = run(tmp.path(), tmp.path(), args);
        assert!(!out.status.success(), "{args:?}");
        let value = json(&out);
        for key in ["code", "reason", "message", "messageZh"] {
            assert!(value[key].is_string(), "{args:?} lacks {key}: {value}");
        }
        assert_eq!(value["ok"], false, "{args:?}");
    }
}

#[test]
fn status_and_doctor_without_setup_say_not_ready_and_the_next_command() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("absent");
    let data = data.to_str().unwrap();
    for args in [
        &["status", "--json", "--data-dir", data][..],
        &["doctor", "--no-canary", "--data-dir", data],
    ] {
        let value = json(&run(tmp.path(), tmp.path(), args));
        assert_eq!(value["ready"], false, "{args:?}: {value}");
        assert_eq!(
            value["next"],
            format!(
                "wefton setup --data-dir {}",
                wefton_foundation::next_command::quote(data)
            ),
            "{args:?}"
        );
    }
}

#[test]
fn the_brief_example_is_accepted_and_a_wrong_brief_names_it() {
    let tmp = tempfile::tempdir().unwrap();
    let out = run(tmp.path(), tmp.path(), &["task", "create", "--example"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    wefton_task_rules::brief_cap::parse_brief(&text).unwrap();
    let refused = wefton_task_rules::brief_cap::parse_brief("fix it").unwrap_err();
    assert!(refused.message.contains("task create --example"));
    assert!(refused.message.contains("goal, acceptance, constraints"));
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_setup_in_a_repository_without_commits_then_copies_the_skill() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir(&repo).unwrap();
    assert!(
        std::process::Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let data = tmp.path().join("data");
    let data = data.to_str().unwrap();
    let out = run(
        &repo,
        &home,
        &["setup", "--defaults", "--no-project", "--data-dir", data],
    );
    let progress = String::from_utf8_lossy(&out.stderr);
    assert!(progress.contains("sandbox: done"), "{progress}");
    let skills = home.join(".claude/skills");
    let copied = run(
        &repo,
        &home,
        &[
            "setup",
            "--operation",
            "skills-copy",
            "--target",
            skills.to_str().unwrap(),
            "--confirmed",
            "--data-dir",
            data,
            "--json",
        ],
    );
    assert_eq!(json(&copied)["copied"], true);
    assert!(skills.join("wefton/SKILL.md").is_file());
}

/// Until a release is built with the signed runtime list, the program says it uses the version
/// floor only: no expiry, sequence 0.
#[test]
fn a_build_without_the_signed_runtime_list_reports_the_version_floor() {
    let asset =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/runtime-list.envelope.json");
    if asset.exists() {
        eprintln!("SKIP: checkout contains the signed runtime list");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("absent");
    let value = json(&run(
        tmp.path(),
        tmp.path(),
        &["status", "--json", "--data-dir", data.to_str().unwrap()],
    ));
    assert_eq!(value["runtime_list"]["source"], "floor", "{value}");
    assert_eq!(value["runtime_list"]["sequence"], 0, "{value}");
}

fn assert_refusal(args: &[&str], out: &Output) -> serde_json::Value {
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim_end();
    assert!(
        !line.contains('\n'),
        "{args:?} printed more than one line: {line}"
    );
    let value = json(out);
    assert_eq!(value["ok"], false, "{args:?}: {value}");
    for key in ["code", "reason", "message", "messageZh"] {
        assert!(value[key].is_string(), "{args:?} lacks {key}: {value}");
    }
    value
}

/// The list is the command table itself, so a new command group is covered the day it exists.
#[test]
fn a_wrong_call_of_every_command_group_is_one_refusal_object() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let data = data.to_str().unwrap();
    let mut wrong = Vec::new();
    for spec in wefton_feature_ports::commands::catalog::GROUPS {
        // A bare `setup` runs its whole flow; its refusing front is `setup fetch`.
        let word = if spec.group == "setup" {
            "fetch"
        } else {
            "status"
        };
        let args = [
            spec.group,
            word,
            "--definitely-bogus",
            "--json",
            "--data-dir",
            data,
        ];
        let out = run(tmp.path(), tmp.path(), &args);
        let text = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str::<serde_json::Value>(text.trim_end());
        let shaped = value.as_ref().is_ok_and(|value| {
            value["ok"] == false
                && ["code", "reason", "message", "messageZh"]
                    .iter()
                    .all(|key| value[*key].is_string())
        });
        if out.status.success() || !shaped || text.trim_end().contains('\n') {
            wrong.push(format!("{}: {:?} {text}", spec.group, out.status.code()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn refusals_of_batch_and_of_a_skill_target_off_the_list_have_the_same_shape() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        &["batch", "--file", "no-such-file", "--json"][..],
        &["library", "status", "--bogus", "--json"],
        &["runner", "status", "--bogus", "--json"],
        &[
            "setup",
            "--operation",
            "skills-copy",
            "--target",
            "/not/listed",
            "--confirmed",
            "--json",
        ],
    ] {
        let out = run(tmp.path(), tmp.path(), args);
        assert!(!out.status.success(), "{args:?}");
        assert_refusal(args, &out);
    }
}

#[test]
fn status_and_doctor_name_the_next_step_on_an_existing_folder_too() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir(&data).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let dir = data.to_str().unwrap().to_owned();
    let expect = |next: &str| {
        for args in [
            &["status", "--json", "--data-dir", &dir][..],
            &["doctor", "--no-canary", "--data-dir", &dir],
        ] {
            let value = json(&run(tmp.path(), tmp.path(), args));
            assert_eq!(value["ready"], false, "{args:?}: {value}");
            assert_eq!(
                value["next"],
                format!(
                    "{next} --data-dir {}",
                    wefton_foundation::next_command::quote(&dir)
                ),
                "{args:?}: {value}"
            );
        }
    };
    expect("wefton setup");
    // The sandbox is set up; no runtime yet.
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    #[cfg(target_os = "linux")]
    expect("wefton setup fetch --runtime openai.codex");
    #[cfg(not(target_os = "linux"))]
    expect("wefton setup");
    let human = run(
        tmp.path(),
        tmp.path(),
        &["status", "--human", "--data-dir", &dir],
    );
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(human.contains("wefton setup"), "{human}");
    assert!(!human.contains('<') && !human.contains('>'), "{human}");
}

#[cfg(target_os = "linux")]
#[test]
fn task_create_with_a_wrong_brief_names_the_example() {
    let rig = crate::harness::Prod::new();
    rig.seed_project("project_1123456789abcdef0123456789abcdef");
    let brief = rig.data_dir().join("brief.md");
    std::fs::write(&brief, "fix it").unwrap();
    let out = rig.run_cli(&[
        "task",
        "create",
        "--brief-file",
        brief.to_str().unwrap(),
        "--project",
        "project_1123456789abcdef0123456789abcdef",
        "--actor",
        "human:me",
        "--json",
    ]);
    assert!(!out.status.success());
    let said = format!("{}{}", out.stdout_str(), out.stderr_str());
    assert!(said.contains("task create --example"), "{said}");
}
