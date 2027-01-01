//! ACCEPTANCE:
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output, Stdio},
    time::Duration,
};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000001";
const BRIEF: &str = "goal: build\nacceptance: test; inspect\nconstraints: local\n";

struct Fixture(tempfile::TempDir);

fn store(dir: std::path::PathBuf) -> impl StorePort {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

/// Opt the fixture project out of automatic runner starts: `dispatch
/// launch` queues worker tasks, which would otherwise start a detached
/// runner that outlives the fixture's temp dir and recreates the database
/// after cleanup. No test here asserts on the runner.
fn quiet_runner(dir: &std::path::Path) {
    use wefton_foundation::core_error::JsonValue;
    store(dir.to_path_buf())
        .update("projects", PROJECT, None, &mut |row| {
            let policy = row
                .fields
                .entry("policy".to_string())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            if let JsonValue::Object(policy) = policy {
                let limits = policy
                    .entry("limits".to_string())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(limits) = limits {
                    let runner = limits
                        .entry("runner".to_string())
                        .or_insert_with(|| JsonValue::Object(Default::default()));
                    if let JsonValue::Object(runner) = runner {
                        runner.insert("auto_start".to_string(), JsonValue::Bool(false));
                    }
                }
            }
            Ok(None)
        })
        .unwrap();
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        store(dir.path().into())
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        quiet_runner(dir.path());
        fs::create_dir_all(dir.path().join("projects").join(PROJECT)).unwrap();
        let fixture = Self(dir);
        fixture.write(BRIEF.as_bytes());
        fixture
    }
    fn write(&self, brief: &[u8]) {
        fs::write(self.0.path().join("任務 brief.md"), brief).unwrap();
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.arg("task")
            .args(args)
            .args([
                "--project",
                PROJECT,
                "--actor",
                "human:author",
                "--data-dir",
            ])
            .arg(self.0.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
    fn create(&self) -> Command {
        let mut cmd = self.command(&["create", "--request-id", "r1"]);
        cmd.arg("--brief-file")
            .arg(self.0.path().join("任務 brief.md"));
        cmd
    }
    fn counts(&self) -> (usize, Vec<u8>) {
        let root = self.0.path();
        (
            store(root.join("projects").join(PROJECT))
                .list("tasks", &|_| true)
                .unwrap()
                .len(),
            fs::read(root.join("audit.log")).unwrap_or_default(),
        )
    }
    fn refused(&self, reason: &str) {
        let before = self.counts();
        for json in [false, true] {
            let mut cmd = self.create();
            if json {
                cmd.arg("--json");
            }
            let result = cmd.output().unwrap();
            assert!(!result.status.success(), "{result:?}");
            let text = String::from_utf8(result.stderr).unwrap();
            assert!(text.contains(reason) && text.contains(" / "), "{text}");
            if json {
                assert_eq!(
                    serde_json::from_str::<Value>(&text).unwrap()["reason"],
                    reason
                );
            }
            assert_eq!(self.counts(), before);
        }
    }
}
fn json(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn task_cli_pins_refusal_reasons() {
    let f = Fixture::new();
    for json in [false, true] {
        let mut cmd = f.command(&["show", "task_missing"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("task_not_found"), "{stderr}");
        if json {
            assert_eq!(
                serde_json::from_str::<Value>(&stderr).unwrap()["reason"],
                "task_not_found"
            );
        }
    }
    let out = f
        .command(&["create", "--request-id", " ", "--json"])
        .arg("--brief-file")
        .arg(f.0.path().join("任務 brief.md"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "task_request_id_invalid"
    );
    f.write(&vec![
        b'a';
        wefton_task_rules::brief_cap::MAX_BRIEF_BYTES + 1
    ]);
    f.refused("brief_too_large");
}

/// The oversize refusal names where long material goes instead of
/// leaving the leader with no other way.
#[test]
fn oversize_brief_refusal_names_where_long_material_goes() {
    let f = Fixture::new();
    f.write(&vec![
        b'a';
        wefton_task_rules::brief_cap::MAX_BRIEF_BYTES + 1
    ]);
    for json in [false, true] {
        let mut cmd = f.create();
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        for expected in [
            "brief_too_large",
            "wefton project memory add",
            "wefton library add",
            "repository",
            "儲存庫",
        ] {
            assert!(
                stderr.contains(expected),
                "json={json} missing {expected:?} in {stderr}"
            );
        }
    }
}

#[test]
fn nonleader_task_create_and_plan_report_their_refusals() {
    let f = Fixture::new();
    let actor = "agent:agent_0000000000000000000000000000000b";
    let plan = dispatch_plan(&f, PROJECT, actor, "task_missing");
    if cfg!(target_os = "linux") {
        assert_eq!(dispatch_error(&plan)["reason"], "task_show_forbidden");
    } else {
        assert_dispatch_unavailable(&plan);
    }

    let create = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["task", "create", "--brief-file"])
        .arg(f.0.path().join("任務 brief.md"))
        .args(["--project", PROJECT, "--actor", actor, "--data-dir"])
        .arg(f.0.path())
        .arg("--json")
        .output()
        .unwrap();
    assert!(!create.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&create.stderr).unwrap()["reason"],
        "task_create_refused",
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );
}

fn dispatch_plan(f: &Fixture, project: &str, actor: &str, task: &str) -> Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "dispatch",
            "plan",
            "--task",
            task,
            "--actor",
            actor,
            "--project",
            project,
            "--data-dir",
        ])
        .arg(f.0.path())
        .arg("--json")
        .output()
        .unwrap()
}

fn dispatch_error(output: &Output) -> Value {
    assert!(!output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stderr).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn assert_dispatch_unavailable(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.starts_with("unknown command: dispatch / 未知指令：dispatch"),
        "{stderr}"
    );
    assert!(stderr.contains("wefton guide"), "{stderr}");
    if cfg!(windows) {
        assert!(stderr.contains("unavailable on Windows"), "{stderr}");
    }
}

#[test]
fn dispatch_plan_rejects_task_from_another_project() {
    let f = Fixture::new();
    let made = json(f.create().arg("--json").output().unwrap());
    let other = "project_00000000000000000000000000000002";
    store(f.0.path().into())
        .insert(
            "projects",
            &InsertRecord {
                id: other.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    fs::create_dir_all(f.0.path().join("projects").join(other)).unwrap();
    let task = made["taskId"].as_str().unwrap();
    let output = dispatch_plan(&f, other, "human:author", task);
    if !cfg!(target_os = "linux") {
        assert_dispatch_unavailable(&output);
        return;
    }
    let value = dispatch_error(&output);
    assert_eq!(
        value["reason"],
        "dispatch_task_not_found",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        value["message"]
            .as_str()
            .unwrap()
            .contains(&format!("wefton task show {task} --project {other}")),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn task_create_round_trip_and_missing_fields() {
    let f = Fixture::new();
    for (text, reason) in [
        ("plain", "brief_missing_goal"),
        (
            "goal: build\nconstraints: local",
            "brief_missing_acceptance",
        ),
        ("goal: build\nacceptance: test", "brief_missing_constraints"),
    ] {
        f.write(text.as_bytes());
        f.refused(reason);
    }
    f.write(BRIEF.as_bytes());
    let made = json(f.create().arg("--json").output().unwrap());
    assert_eq!(made["created"], true);
    let id = made["taskId"].as_str().unwrap();
    let row = json(f.command(&["show", id, "--json"]).output().unwrap());
    #[cfg(target_os = "linux")]
    {
        assert!(
            made["acceptance"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item.as_str().is_some_and(|line| line.starts_with(
                    "nothing will be run for this task; to set checks: wefton project checks set"
                ))),
            "{made}"
        );
        assert_eq!(
            row["checkSummary"],
            "nothing was run and nobody reviewed it"
        );
    }
    assert_eq!(row["description"], BRIEF);
    assert_eq!(
        row["briefSha256"],
        wefton_foundation::sha256_hex(BRIEF.as_bytes())
    );
    assert_eq!(row["briefSha256"], made["briefSha256"]);
    assert_eq!(row["briefOrigin"], "create");
    assert_eq!(row["createRequestId"], "r1");
    assert_eq!(
        row["acceptanceCriteria"],
        serde_json::json!(["test", "inspect"])
    );
    assert!(row["assignee"].is_null());
    let mut second = f.command(&["create", "--json", "--depends-on", id]);
    let child = json(
        second
            .arg("--brief-file")
            .arg(f.0.path().join("任務 brief.md"))
            .output()
            .unwrap(),
    );
    let row = json(
        f.command(&["show", child["taskId"].as_str().unwrap(), "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(row["dependencies"], serde_json::json!([id]));
}

#[test]
fn tierflag_create_records_the_callers_tier() {
    use wefton_foundation::core_error::JsonValue;

    let f = Fixture::new();
    let task = json(
        f.create()
            .args(["--tier", "T0", "--json"])
            .output()
            .unwrap(),
    );
    let id = task["taskId"].as_str().unwrap();
    let row = json(f.command(&["show", id, "--json"]).output().unwrap());
    assert_eq!(row["tier"], "T0");
    let rows = json(f.command(&["list", "--json"]).output().unwrap());
    assert_eq!(rows[0]["tier"], "T0");
    store(f.0.path().into())
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("name".into(), JsonValue::String("Tier proof".into()));
            row.fields.insert(
                "createdAt".into(),
                JsonValue::String("2026-01-01T00:00:00.000Z".into()),
            );
            Ok(None)
        })
        .unwrap();
    let status = json(
        wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["status", "--json", "--data-dir"])
            .arg(f.0.path())
            .output()
            .unwrap(),
    );
    assert_eq!(
        status["taskTiers"],
        serde_json::json!([{"project": PROJECT, "taskId": id, "tier": "T0"}])
    );
    let replay = json(
        f.create()
            .args(["--tier", "T0", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(replay["taskId"], id);
    assert_eq!(replay["created"], false);
}

#[test]
fn entries_missing_on_main_warn_and_list_in_json() {
    // An entries path that is not on main gets a
    // warning line (and a JSON field); present and new:-marked paths
    // stay silent.
    use crate::harness::git_repo::init_git_repo_with_commit;
    use wefton_foundation::core_error::JsonValue as V;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("here.md"), "here").unwrap();
    init_git_repo_with_commit(&repo);
    store(dir.path().into())
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("repo".into(), V::String(repo.to_str().unwrap().into()))].into(),
            },
        )
        .unwrap();
    fs::create_dir_all(dir.path().join("projects").join(PROJECT)).unwrap();
    let brief = "goal: build\nentries: here.md; gone.md; new:made.md\nacceptance: test\nconstraints: local\n";
    let brief_path = dir.path().join("brief.md");
    fs::write(&brief_path, brief).unwrap();
    let mut human = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    let out = human
        .arg("task")
        .args(["create", "--request-id", "entries1"])
        .args(["--brief-file"])
        .arg(&brief_path)
        .args([
            "--project",
            PROJECT,
            "--actor",
            "human:author",
            "--data-dir",
        ])
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(out.status.success(), "create succeeds: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.contains("warning: entries path gone.md is not on main"),
        "{text}"
    );
    assert!(text.contains("new:gone.md"), "{text}");
    assert!(!text.contains("here.md is not on main"), "{text}");
    assert!(!text.contains("made.md is not on main"), "{text}");
    let mut machine = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    let made: Value = serde_json::from_slice(
        &machine
            .arg("task")
            .args(["create", "--request-id", "entries2", "--json"])
            .args(["--brief-file"])
            .arg(&brief_path)
            .args([
                "--project",
                PROJECT,
                "--actor",
                "human:author",
                "--data-dir",
            ])
            .arg(dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(made["entriesNotOnMain"], serde_json::json!(["gone.md"]));
}

#[test]
fn brief_bytes_survive_crlf_nfd_cjk_no_final_newline() {
    for text in [
        BRIEF,
        "goal: e\u{301}工  \r\nchecks: 檢查\r\nlimits: 本機  ",
    ] {
        let f = Fixture::new();
        f.write(text.as_bytes());
        let made = json(f.create().arg("--json").output().unwrap());
        let result = f
            .command(&["show", made["taskId"].as_str().unwrap(), "--brief-raw"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, text.as_bytes());
        assert_eq!(
            made["briefSha256"],
            wefton_foundation::sha256_hex(text.as_bytes())
        );
    }
}

#[test]
fn brief_bom_refused_named() {
    let f = Fixture::new();
    f.write(format!("\u{feff}{BRIEF}").as_bytes());
    f.refused("brief_has_bom");
    f.write(b"goal: \xff");
    f.refused("brief_not_utf8");
}

#[test]
fn acceptance_command_cannot_silently_lose_a_pattern_and_filename() {
    let f = Fixture::new();
    f.write(b"goal: greet\nchecks: run: grep -F #welcome README\nlimits: local");
    f.refused("brief_acceptance_command_invalid");
    f.write(b"goal: greet\nchecks: run: grep -F '#welcome' README\nlimits: local");
    let created = json(f.create().arg("--json").output().unwrap());
    let id = created["taskId"].as_str().unwrap();
    let row = json(f.command(&["show", id, "--json"]).output().unwrap());
    assert_eq!(
        row["acceptanceCriteria"][0],
        "run: grep -F '#welcome' README"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        row["acceptanceCommands"]["acceptance.1"],
        serde_json::json!(["grep", "-F", "#welcome", "README"])
    );
}

#[test]
fn brief_masking_cannot_rewrite_an_acceptance_command() {
    let f = Fixture::new();
    f.write(b"goal: test\nacceptance: run: grep -F cookie=chocolate-chip README\nlimits: local");
    f.refused("brief_acceptance_command_invalid");
    f.write(b"Example cookie=chocolate-chip\ngoal: test\nacceptance: run: grep -F cookie README\nlimits: local");
    let made = json(f.create().arg("--json").output().unwrap());
    let id = made["taskId"].as_str().unwrap();
    let row = json(f.command(&["show", id, "--json"]).output().unwrap());
    assert_eq!(row["acceptanceCriteria"][0], "run: grep -F cookie README");
    assert!(
        !row["description"]
            .as_str()
            .unwrap()
            .contains("chocolate-chip")
    );
}

#[test]
fn brief_size_is_checked_before_masking() {
    let f = Fixture::new();
    let mut brief = format!("Example cookie=chocolate-chip\n{BRIEF}").into_bytes();
    brief.resize(wefton_task_rules::brief_cap::MAX_BRIEF_BYTES, b' ');
    brief.extend_from_slice(b"\nconstraints: preserve all original files");
    f.write(&brief);
    f.refused("brief_too_large");
}

#[test]
fn brief_utf8_is_checked_before_masking() {
    let f = Fixture::new();
    f.write(
        &[
            b"Example cookie=chocolate-chip\n",
            BRIEF.as_bytes(),
            b"\xff",
        ]
        .concat(),
    );
    f.refused("brief_not_utf8");
}

#[test]
fn set_due_cannot_overwrite_a_cancelled_tasks_deadline() {
    let f = Fixture::new();
    let made = json(
        f.create()
            .args(["--due", "+3h", "--json"])
            .output()
            .unwrap(),
    );
    let id = made["taskId"].as_str().unwrap();
    let closed = f.command(&["close", id, "--force"]).output().unwrap();
    assert!(closed.status.success(), "{closed:?}");
    let show = || json(f.command(&["show", id, "--json"]).output().unwrap());
    let before = show();
    assert_eq!(before["state"], "CANCELLED");
    let changed = f.command(&["set-due", id, "+4h"]).output().unwrap();
    assert!(!changed.status.success(), "{changed:?}");
    assert_eq!(show()["dueAt"], before["dueAt"]);
}

#[test]
fn waive_dependency_rejects_an_unknown_predecessor() {
    let f = Fixture::new();
    let made = json(f.create().arg("--json").output().unwrap());
    let id = made["taskId"].as_str().unwrap();
    let typo = f
        .command(&[
            "waive-dependency",
            id,
            "--depends-on",
            "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ])
        .output()
        .unwrap();
    assert!(!typo.status.success(), "{typo:?}");
    assert!(String::from_utf8_lossy(&typo.stderr).contains("not a predecessor"));
}

#[test]
fn dependency_receipts_follow_the_current_edges_after_a_waiver() {
    let f = Fixture::new();
    let parent = |request| {
        json(
            f.command(&["create", "--json", "--request-id", request])
                .arg("--brief-file")
                .arg(f.0.path().join("任務 brief.md"))
                .output()
                .unwrap(),
        )["taskId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = parent("a");
    let b = parent("b");
    let create = |deps: &[&str]| {
        let mut cmd = f.create();
        for dep in deps {
            cmd.args(["--depends-on", dep]);
        }
        cmd.arg("--json").output().unwrap()
    };
    let made = json(create(&[&a, &b]));
    let id = made["taskId"].as_str().unwrap();
    assert_eq!(json(create(&[&b, &a]))["taskId"], id);
    assert!(!create(&[&a]).status.success());
    let close = f.command(&["close", &a, "--force"]).output().unwrap();
    assert!(close.status.success(), "{close:?}");
    let waive = || {
        f.command(&["waive-dependency", id, "--depends-on", &a])
            .output()
            .unwrap()
    };
    let first = waive();
    assert!(first.status.success(), "{first:?}");
    let second = waive();
    assert!(second.status.success(), "{second:?}");
    assert!(String::from_utf8_lossy(&second.stdout).contains("no remaining dependency"));
    let stale = create(&[&a, &b]);
    assert!(!stale.status.success(), "{stale:?}");
    assert!(String::from_utf8_lossy(&stale.stderr).contains(id));
    assert_eq!(json(create(&[&b]))["taskId"], id);
    let row = json(f.command(&["show", id, "--json"]).output().unwrap());
    assert_eq!(row["dependencies"], serde_json::json!([b]));
}

#[test]
fn request_id_reuse_cannot_add_a_dependency_to_a_ready_task() {
    let f = Fixture::new();
    let parent = json(
        f.command(&["create", "--json", "--request-id", "parent"])
            .arg("--brief-file")
            .arg(f.0.path().join("任務 brief.md"))
            .output()
            .unwrap(),
    );
    let made = json(f.create().arg("--json").output().unwrap());
    let before = f.counts();
    let replay = f
        .create()
        .args(["--json", "--depends-on", parent["taskId"].as_str().unwrap()])
        .output()
        .unwrap();
    assert!(!replay.status.success(), "{replay:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&replay.stderr).unwrap()["reason"],
        "task_request_id_reused"
    );
    assert_eq!(f.counts(), before);
    assert_eq!(
        json(f.create().arg("--json").output().unwrap())["taskId"],
        made["taskId"]
    );
    // A later update to an unrelated field cannot establish that an
    // absent edge was once present and waived.
    let id = made["taskId"].as_str().unwrap();
    let upstream = parent["taskId"].as_str().unwrap();
    let set = f.command(&["set-due", id, "+1h"]).output().unwrap();
    assert!(set.status.success(), "{set:?}");
    let close = f.command(&["close", upstream, "--force"]).output().unwrap();
    assert!(close.status.success(), "{close:?}");
    let replay = f
        .create()
        .args(["--json", "--depends-on", upstream])
        .output()
        .unwrap();
    assert!(!replay.status.success(), "{replay:?}");
}

#[test]
fn request_id_reuse_other_brief_refused() {
    let f = Fixture::new();
    json(f.create().arg("--json").output().unwrap());
    f.write(BRIEF.trim_end().as_bytes());
    f.refused("task_request_id_reused");
}

#[test]
fn concurrent_create_same_id_one_task() {
    let f = Fixture::new();
    let start = || f.create().arg("--json").spawn().unwrap();
    let children = [start(), start()];
    let [a, b] = children.map(|child| json(child.wait_with_output().unwrap()));
    assert_eq!(a["taskId"], b["taskId"]);
    assert_ne!(a["created"], b["created"]);
    let (count, audit) = f.counts();
    assert_eq!(count, 1);
    let text = String::from_utf8(audit).unwrap();
    assert!(
        text.contains("task.create.replayed")
            && text.contains("briefSha256")
            && !text.contains("goal: build"),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
use crate::harness::git_repo;

#[cfg(target_os = "linux")]
mod delivery {
    use super::*;
    use wefton_foundation::core_error::JsonValue as V;
    const LEADER: &str = "agent_0000000000000000000000000000aa05";
    fn text(s: &str) -> V {
        V::String(s.into())
    }

    impl Fixture {
        fn invoke(&self, args: &[&str]) -> Output {
            wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
                .args(args)
                .args([
                    "--actor",
                    "human:author",
                    "--project",
                    PROJECT,
                    "--data-dir",
                ])
                .arg(self.0.path())
                .output()
                .unwrap()
        }
        fn dispatch_project() -> Self {
            let f = Fixture::new();
            let root = f.0.path();
            let repo = root.join("repo");
            fs::create_dir(&repo).unwrap();
            git_repo::init_git_repo_with_commit(&repo);
            fs::write(root.join("sandbox.json"),r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
            fs::create_dir_all(root.join("runtimes")).unwrap();
            fs::write(root.join("runtimes/registry.json"),r#"{"version":1,"runtimes":[{"id":"google.agy","state":"READY"},{"id":"openai.codex","state":"READY"}]}"#).unwrap();
            let global = store(root.into());
            global
                .update("projects", PROJECT, None, &mut |row| {
                    row.fields
                        .insert("repo".into(), text(repo.to_str().unwrap()));
                    row.fields.insert("name".into(), text("delivery"));
                    row.fields
                        .insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            let entry = |cli: &str, model: &str| {
                V::Object(
                    [
                        ("model".into(), text(model)),
                        ("cli".into(), text(cli)),
                        ("efforts".into(), V::Array(vec![text("low"), text("high")])),
                    ]
                    .into(),
                )
            };
            global
                .insert(
                    "model-policy",
                    &InsertRecord {
                        id: "policy".into(),
                        fields: [(
                            "catalog".into(),
                            V::Array(vec![
                                entry("google.agy", "gemini-4-hydrogen"),
                                entry("openai.codex", "gpt 6.2 sol"),
                            ]),
                        )]
                        .into(),
                    },
                )
                .unwrap();
            store(root.join("projects").join(PROJECT))
                .insert(
                    "agents",
                    &InsertRecord {
                        id: LEADER.into(),
                        fields: [
                            ("projectId".into(), text(PROJECT)),
                            ("role".into(), text("leader")),
                            ("name".into(), text("leader")),
                            ("status".into(), text("IDLE")),
                            ("runtimePluginId".into(), text("google.agy")),
                            ("modelId".into(), text("gemini-4-hydrogen")),
                            (
                                "modelSelection".into(),
                                V::Object(
                                    [
                                        ("model".into(), text("explicit")),
                                        ("effort".into(), text("explicit")),
                                    ]
                                    .into(),
                                ),
                            ),
                            ("effort".into(), text("low")),
                            ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                        ]
                        .into(),
                    },
                )
                .unwrap();
            let acquired = f.invoke(&["leader", "acquire", "--agent", LEADER]);
            assert!(acquired.status.success(), "{acquired:?}");
            f
        }
    }

    #[test]
    fn brief_bytes_equal_create_show_plan() {
        brief_bytes(false);
    }

    // Launching puts workers in seats, and git in a seat needs the sandbox.
    #[test]
    fn real_iso_brief_bytes_equal_create_show_plan_launch() {
        brief_bytes(true);
    }

    fn brief_bytes(launch: bool) {
        for brief in [
            BRIEF,
            "goal: e\u{301}工  \r\nchecks: 檢查\r\nlimits: 本機  ",
        ] {
            let f = Fixture::dispatch_project();
            f.write(brief.as_bytes());
            let created = json(f.create().arg("--json").output().unwrap());
            let id = created["taskId"].as_str().unwrap();
            let raw = f.command(&["show", id, "--brief-raw"]).output().unwrap();
            assert_eq!(raw.stdout, brief.as_bytes());
            let plan = json(f.invoke(&[
                "dispatch",
                "plan",
                "--task",
                id,
                "--part",
                "a|First|a.rs|",
                "--part",
                "b|Second|b.rs|",
                "--json",
            ]));
            assert_eq!(plan["brief_sha256"], created["briefSha256"]);
            assert_eq!(plan["brief_task_id"], id);
            let plan_id = plan["plan_id"].as_str().unwrap();
            if !launch {
                continue;
            }
            let launched = json(f.invoke(&["dispatch", "launch", "--plan", plan_id, "--json"]));
            let tasks = launched["tasks"].as_array().unwrap();
            assert_eq!(tasks.len(), 2);
            let scoped = store(f.0.path().join("projects").join(PROJECT));
            for task in tasks {
                let worker_task = task["task_id"].as_str().unwrap();
                let worker = json(
                    f.command(&["show", worker_task, "--json"])
                        .output()
                        .unwrap(),
                );
                assert_eq!(worker["description"], brief);
                assert_eq!(worker["briefOrigin"], "dispatch");
                assert_eq!(worker["briefSha256"], created["briefSha256"]);
                let messages = scoped
                    .list("messages", &|r| {
                        r.fields.get("task_id") == Some(&text(worker_task))
                    })
                    .unwrap();
                let body = messages
                    .iter()
                    .find_map(|r| match r.fields.get("body") {
                        Some(V::Object(fields)) if fields.contains_key("routing") => Some(fields),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(body["text"], text(brief));
                let part = task["part"].as_str().unwrap();
                assert!(
                    matches!(&body["routing"],V::String(info) if info.contains(&format!("Slice {part}")) && info.contains(&format!("{part}.rs")) && !info.contains(brief))
                );
            }
            let log = fs::read_to_string(f.0.path().join("audit.log")).unwrap();
            assert_eq!(log.matches("dispatch.brief.verified").count(), 2);
            assert!(!log.contains("goal: "));
        }
    }

    #[test]
    fn plan_checks_task_limits_and_refuses_unproved_legacy_text() {
        legacy_text(false);
    }

    #[test]
    fn real_iso_plan_checks_task_limits_and_proves_legacy_text_before_adoption() {
        legacy_text(true);
    }

    fn legacy_text(adopt: bool) {
        let f = Fixture::dispatch_project();
        let root = f.0.path();
        let path = root.join("dispatcher/plans.jsonl");
        let oversized = format!(
            "goal: build\nacceptance: {}\nconstraints: local",
            "a".repeat(2001)
        );
        f.write(oversized.as_bytes());
        f.refused("brief_acceptance_item_too_long");
        let refused = f.invoke(&["dispatch", "plan", "--goal", &oversized, "--json"]);
        assert!(!refused.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&refused.stderr).unwrap()["reason"],
            "brief_acceptance_item_too_long"
        );
        f.write(BRIEF.as_bytes());
        let created = json(f.create().arg("--json").output().unwrap());
        let id = created["taskId"].as_str().unwrap();
        let mixed = f.invoke(&["dispatch", "plan", "--task", id, "--goal", BRIEF]);
        assert!(!mixed.status.success());
        assert!(!path.exists());
        let plan = json(f.invoke(&["dispatch", "plan", "--task", id, "--json"]));
        let plan_id = plan["plan_id"].as_str().unwrap();
        let launch = ["dispatch", "launch", "--plan", plan_id, "--json"];
        let mut row: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        row.as_object_mut().unwrap().remove("brief_sha256");
        row.as_object_mut().unwrap().remove("brief_origin");
        row["goal"] = BRIEF.trim_end().into();
        fs::write(&path, format!("{row}\n")).unwrap();
        let before = f.counts();
        let bad = f.invoke(&launch);
        assert_eq!(
            serde_json::from_slice::<Value>(&bad.stderr).unwrap()["reason"],
            "brief_hash_mismatch"
        );
        assert!(before == f.counts());
        if !adopt {
            return;
        }
        row["goal"] = BRIEF.into();
        fs::write(&path, format!("{row}\n")).unwrap();
        assert_eq!(json(f.invoke(&launch))["status"], "launched");
        assert!(
            fs::read_to_string(root.join("audit.log"))
                .unwrap()
                .contains("dispatch.brief.legacy_adopted")
        );
        let saved = fs::read_to_string(path).unwrap();
        let last: Value = serde_json::from_str(saved.lines().last().unwrap()).unwrap();
        assert_eq!(last["brief_sha256"], created["briefSha256"]);
        assert_eq!(last["brief_origin"], "legacy");
    }

    #[test]
    fn changed_task_refused_at_plan_and_launch() {
        let f = Fixture::dispatch_project();
        let created = json(f.create().arg("--json").output().unwrap());
        let id = created["taskId"].as_str().unwrap();
        let args = ["dispatch", "plan", "--task", id, "--json"];
        let plan = json(f.invoke(&args));
        let root = f.0.path();
        let scoped = store(root.join("projects").join(PROJECT));
        scoped
            .update("tasks", id, None, &mut |row| {
                row.fields
                    .insert("description".into(), text(BRIEF.trim_end()));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let snapshot = || {
            (
                f.counts(),
                fs::read(root.join("dispatcher/plans.jsonl")).unwrap(),
            )
        };
        let before = snapshot();
        for cmd in [
            &args[..],
            &[
                "dispatch",
                "launch",
                "--plan",
                plan["plan_id"].as_str().unwrap(),
                "--json",
            ],
        ] {
            let result = f.invoke(cmd);
            assert!(!result.status.success());
            let refusal: Value = serde_json::from_slice(&result.stderr).unwrap();
            assert_eq!(refusal["reason"], "brief_hash_mismatch");
            assert!(before == snapshot());
            assert!(scoped.list("runs", &|_| true).unwrap().is_empty());
        }
    }
}

/// The task line of runner status counts the records `task create` writes.
#[test]
fn runner_status_counts_the_tasks_the_commands_write() {
    let f = Fixture::new();
    for request in ["r1", "r2"] {
        let mut create = f.command(&["create", "--json", "--request-id", request]);
        create
            .arg("--brief-file")
            .arg(f.0.path().join("任務 brief.md"));
        json(create.output().unwrap());
    }
    let mut status = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    status
        .args(["runner", "status", "--json", "--project", PROJECT])
        .args(["--actor", "human:author", "--data-dir"])
        .arg(f.0.path());
    let tasks = json(status.output().unwrap())["tasks"].clone();
    assert_eq!(tasks["open"], 2, "{tasks}");
    assert!(tasks["oldest_open_task_idle_minutes"].is_u64(), "{tasks}");
}

#[test]
fn livesmall_task_create_explains_the_lines_counted_as_limits() {
    let fx = Fixture::new();
    fx.write(
        b"goal: build
acceptance: test
constraints: local
one
two
three
four
five
",
    );
    let output = fx.create().output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("3, 4, 5, 6, 7, 8") && error.contains("free text before"),
        "{error}"
    );
    let example = fx.command(&["create", "--example"]).output().unwrap();
    assert!(example.status.success(), "{example:?}");
    let example = String::from_utf8(example.stdout).unwrap();
    let intro = example.split_once("goal:").unwrap().0;
    assert!(!intro.trim().is_empty(), "{example}");
    fx.write(example.as_bytes());
    assert!(fx.create().output().unwrap().status.success());
}

#[test]
fn task_create_counts_six_limits_on_line_five() {
    let fx = Fixture::new();
    fx.write(
        b"intro

goal: build
acceptance: test
constraints: local; one;two;;three;four;five;
",
    );
    let output = fx.create().output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("Counted 6 limits")
            && error.contains("at most 5")
            && error.contains("before the first field")
            && error.contains("共計 6 項"),
        "{error}"
    );
}
