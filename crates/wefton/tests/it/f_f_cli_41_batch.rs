//! ACCEPTANCE:

use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort as _};

#[test]
fn parse_batch_file_rejects_missing_in_both_modes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("batch root 空間");
    std::fs::create_dir_all(&root).unwrap();
    println!("batch root: {}", root.display());
    let adapter = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let pin = adapter.checked_path(&root, false).unwrap();
    let identity = pin.identity().unwrap();
    let boundary = adapter
        .acquire(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: identity,
        })
        .unwrap();

    let missing = std::path::Path::new("ops.json");
    let error =
        wefton_cli::cli_batch::parse_batch_file(missing, false, boundary.as_ref()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("batch_file_not_regular".into()))
    );
    let error =
        wefton_cli::cli_batch::parse_batch_file(missing, true, boundary.as_ref()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("batch_file_not_regular".into()))
    );
    assert!(!root.join("ops.json").exists());
}

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000001";
const BRIEF: &str = "goal: 私密\r\nacceptance: done\r\nconstraints: local\r\n";

struct Fixture(tempfile::TempDir);

fn store(dir: PathBuf) -> impl StorePort {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

fn bounded(cmd: &mut Command) -> Output {
    let mut child = cmd.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            assert!(child.id() > 1);
            let _ = child.kill();
            let _ = child.wait();
            panic!("batch did not finish");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        store(f.0.path().into())
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        fs::create_dir_all(f.project()).unwrap();
        fs::write(f.path("任務 brief.md"), BRIEF).unwrap();
        f
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn project(&self) -> PathBuf {
        self.path("projects").join(PROJECT)
    }
    fn journal(&self) -> PathBuf {
        self.path("batch/job.jsonl")
    }
    fn write(&self, text: impl AsRef<[u8]>) {
        fs::write(self.path("ops"), text).unwrap();
    }
    fn command(&self) -> Command {
        let mut c = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        c.current_dir(self.0.path())
            .env("WEFTON_ACTOR", "human:author")
            .env("WEFTON_PROJECT", PROJECT)
            .env(wefton_testkit::RUNNER_AUTO_START_ENV, "0")
            .env_remove("WEFTON_AGENT_ID")
            .env_remove("WEFTON_AGENT")
            .env_remove("WEFTON_PRINCIPAL")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
    fn batch(&self) -> Command {
        let mut c = self.command();
        c.args([
            "batch",
            "--file",
            "ops",
            "--request-id",
            "job",
            "--data-dir",
        ])
        .arg(self.0.path());
        c
    }
    fn create(&self) -> Value {
        json!({"cmd":["task","create","--brief-file",self.path("任務 brief.md"),"--project",PROJECT]})
    }
    fn state(&self) -> (usize, Vec<u8>, Vec<u8>) {
        (
            store(self.project())
                .list("tasks", &|_| true)
                .unwrap()
                .len(),
            fs::read(self.journal()).unwrap_or_default(),
            fs::read(self.path("audit.log")).unwrap_or_default(),
        )
    }
    fn refused(&self, reason: &str, line: Option<usize>) {
        let before = self.state();
        for json in [false, true] {
            let mut cmd = self.batch();
            if json {
                cmd.arg("--json");
            }
            let out = bounded(&mut cmd);
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            if json {
                let line: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(line["ok"], false, "{line}");
            } else {
                assert!(out.stdout.is_empty());
            }
            let text = String::from_utf8(out.stderr).unwrap();
            assert!(text.contains(reason) && text.contains(" / "), "{text}");
            if let Some(n) = line {
                assert!(text.contains(&format!("line {n}")), "{text}");
            }
            if json {
                assert_eq!(
                    serde_json::from_str::<Value>(&text).unwrap()["reason"],
                    reason
                );
            }
            assert_eq!(before, self.state());
        }
    }
    fn run(&self, flags: &[&str], exit: i32) -> Value {
        let output = bounded(self.batch().args(flags).arg("--json"));
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["exit"], exit);
        body["results"].clone()
    }
}

#[test]
fn batch_stop_vs_best_effort() {
    for best in [false, true] {
        let f = Fixture::new();
        f.write(format!(
            "\r\n{}\r\n{}\r\n{}",
            json!({"cmd":["version"]}),
            json!({"cmd":["task","create"]}),
            f.create()
        ));
        let rows = f.run(if best { &["--best-effort"] } else { &[] }, 1);
        assert_eq!(rows[0]["line"], 2);
        assert_eq!(rows[1]["exit"], 2);
        assert_eq!(rows[2]["skipped"], !best);
        assert_eq!(f.state().0, usize::from(best));
        let audit = String::from_utf8(f.state().2).unwrap();
        for event in ["batch.start", "batch.op", "batch.end"] {
            assert!(audit.contains(event));
        }
        assert!(!audit.contains("私密"));
    }
}

#[test]
fn batch_reports_usage_missing_directory_and_journal_io() {
    let f = Fixture::new();
    let out = bounded(f.command().args(["batch", "--json"]));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_usage"
    );
    f.write(f.create().to_string());
    let out = bounded(
        f.command()
            .args(["batch", "--file"])
            .arg(f.path("ops"))
            .arg("--data-dir")
            .arg(f.path("missing"))
            .args(["--request-id", "job", "--json"]),
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_data_dir_missing"
    );
    fs::create_dir_all(f.path("batch/job.lock")).unwrap();
    let out = bounded(f.batch().arg("--json"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_journal_io"
    );
}

#[test]
fn batch_generates_unique_request_ids() {
    let f = Fixture::new();
    f.write(f.create().to_string());
    let mut ids = Vec::new();
    for _ in 0..2 {
        let out = bounded(
            f.command()
                .args(["batch", "--file", "ops", "--data-dir"])
                .arg(f.0.path())
                .arg("--json"),
        );
        assert!(out.status.success(), "{out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let id = value["id"].as_str().unwrap();
        assert!(f.path("batch").join(format!("{id}.jsonl")).is_file());
        ids.push(id.to_owned());
    }
    assert_ne!(ids[0], ids[1]);
}

#[cfg(target_os = "linux")]
#[test]
fn batch_reports_output_io() {
    let f = Fixture::new();
    f.write(f.create().to_string());
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = bounded(f.batch().arg("--json").stdout(Stdio::from(full)));
    let stderr = String::from_utf8(out.stderr).unwrap();
    let (notice, error) = stderr
        .split_once('\n')
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(notice.contains("WEFTON_RUNNER_AUTO_START=0"), "{stderr}");
    assert_eq!(
        serde_json::from_str::<Value>(error).unwrap()["reason"],
        "batch_output_io"
    );
}

#[test]
fn batch_missing_subcommand_names_its_group() {
    let f = Fixture::new();
    f.write(json!({"cmd":["task"]}).to_string());
    let out = bounded(&mut f.batch());
    assert_eq!(out.status.code(), Some(2));
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("batch_unknown_command"), "{error}");
    assert!(error.contains("\"task\""), "{error}");
}

#[test]
fn batch_refuses_empty_malformed_unknown_line_named() {
    let f = Fixture::new();
    f.write(" \r\n");
    f.refused("batch_file_empty", None);
    for bad in [
        r#"{"cmd":["version"],"expect":[0]}"#,
        "{",
        "{}",
        "[]",
        r#"{"cmd":["version"],"cmd":["version"]}"#,
        r#"{"cmd":["version"],"expect":{"exit":3}}"#,
    ] {
        f.write(format!("{}\n\n{bad}", f.create()));
        f.refused("batch_line_malformed", Some(3));
    }
    for cmd in [
        json!(["unknown"]),
        json!(["task", "unknown"]),
        json!(["project", "memory", "unknown"]),
    ] {
        f.write(format!("{}\n{}", f.create(), json!({"cmd":cmd})));
        f.refused("batch_unknown_command", Some(2));
    }
    assert!(!f.journal().exists());
}

#[test]
fn nested_batch_refused_line_named_nothing_run() {
    let f = Fixture::new();
    f.write(format!(
        "{}\n{}",
        f.create(),
        json!({"cmd":["batch","--file","ops"]})
    ));
    f.refused("batch_nested", Some(2));
    for cmd in [
        json!(["mcp"]),
        json!(["runner", "run"]),
        json!(["runner", "watchdog"]),
        json!(["session", "run"]),
        json!(["login", "codex"]),
        json!(["setup", "--operation=login-start"]),
        json!(["setup", "--operation", "api-paste"]),
        #[cfg(target_os = "linux")]
        json!(["setup", "--defaults"]),
        json!(["uninstall"]),
    ] {
        f.write(format!("{}\n{}", f.create(), json!({"cmd":cmd})));
        f.refused("batch_command_not_batchable", Some(2));
    }
    f.write(json!({"cmd":["version","--data-dir=other"]}).to_string());
    f.refused("batch_op_context_mismatch", Some(1));
}

#[test]
fn batch_incomplete_brief_refused_like_single() {
    let f = Fixture::new();
    fs::write(f.path("任務 brief.md"), "goal: hello\nconstraints: local").unwrap();
    let single = bounded(
        f.command()
            .args([
                "task",
                "create",
                "--brief-file",
                "任務 brief.md",
                "--project",
                PROJECT,
                "--json",
                "--data-dir",
            ])
            .arg(f.0.path()),
    );
    let reason = serde_json::from_slice::<Value>(&single.stderr).unwrap()["reason"].clone();
    assert_eq!(reason, "brief_missing_acceptance");
    let mut op = f.create();
    op["expect"] = json!({"exit":1});
    f.write(op.to_string());
    let rows = f.run(&[], 0);
    assert_eq!(rows[0]["reason"], reason);
    assert_eq!(rows[0]["exit"], single.status.code().unwrap());
    assert_eq!(f.state().0, 0);
}

#[test]
fn batch_cannot_raise_actor() {
    let f = Fixture::new();
    let mut op = f.create();
    op["cmd"]
        .as_array_mut()
        .unwrap()
        .extend([json!("--actor"), json!("human:author")]);
    f.write(op.to_string());
    let out = bounded(f.batch().env("WEFTON_AGENT_ID", "worker").arg("--json"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_op_context_mismatch"
    );
    assert_eq!(f.state(), (0, vec![], vec![]));
}

#[test]
fn batch_file_kinds_refused_bounded() {
    let f = Fixture::new();
    let input = f.path("ops");
    fs::create_dir(&input).unwrap();
    f.refused("batch_file_not_regular", None);
    fs::remove_dir(&input).unwrap();
    #[cfg(target_os = "linux")]
    {
        std::os::unix::fs::symlink("/dev/zero", &input).unwrap();
        f.refused("batch_file_not_regular", None);
        fs::remove_file(&input).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &input,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR,
            0,
        )
        .unwrap();
        f.refused("batch_file_not_regular", None);
        fs::remove_file(&input).unwrap();
    }
    fs::File::create(&input)
        .unwrap()
        .set_len(if cfg!(windows) {
            256 * 1024 + 1
        } else {
            2 * 1024 * 1024 * 1024
        })
        .unwrap();
    f.refused("batch_too_large", None);
    for bytes in [b"\xef\xbb\xbf".as_slice(), b"\xff\xfe", b"{\0", b"\n\xff"] {
        f.write(bytes);
        f.refused("batch_file_encoding", None);
    }
    for input in [
        json!({"cmd":vec!["x";65]}).to_string(),
        json!({"cmd":["version","x".repeat(8193)]}).to_string(),
        "{\"cmd\":[\"version\"]}\n".repeat(101),
    ] {
        f.write(input);
        f.refused("batch_too_large", None);
    }
    let mut valid = json!({"cmd":["version"]}).to_string();
    valid.push_str(&" ".repeat(256 * 1024 - valid.len()));
    f.write(valid);
    f.run(&[], 0);
}

#[test]
fn batch_retry_same_id_one_task_one_start() {
    let f = Fixture::new();
    let mut op = f.create();
    op["cmd"]
        .as_array_mut()
        .unwrap()
        .extend([json!("--request-id"), json!("r1")]);
    f.write(format!(
        "{{\"cmd\":[\"version\"]}}\n{{\"cmd\":[\"version\"]}}\n{op}"
    ));
    f.run(&[], 0);
    // Interrupt after service commit, before the third finish is durable.
    let log = fs::read_to_string(f.journal()).unwrap();
    let prefix = log.lines().take(6).collect::<Vec<_>>().join("\n");
    fs::write(f.journal(), format!("{prefix}\n")).unwrap();
    let rows = f.run(&[], 0);
    assert_eq!(rows[0]["replayed"], true);
    assert_eq!(rows[2]["replayed"], false);
    assert_eq!(f.state().0, 1);
    let log = fs::read_to_string(f.journal()).unwrap();
    assert_eq!(log.matches("\"started\"").count(), 3);
    assert_eq!(f.run(&[], 0)[2]["replayed"], true);
    assert_eq!(fs::read_to_string(f.journal()).unwrap(), log);
    f.write("{}");
    f.refused("batch_line_malformed", Some(1));
    f.write(f.create().to_string());
    f.refused("batch_request_id_reused", None);
}

#[test]
fn torn_last_journal_line_recovers() {
    let f = Fixture::new();
    f.write(f.create().to_string());
    f.run(&[], 0);
    let original = f.state().1;
    fs::OpenOptions::new()
        .append(true)
        .open(f.journal())
        .unwrap()
        .write_all(b"{\"ki")
        .unwrap();
    assert_eq!(f.run(&[], 0)[0]["replayed"], true);
    let (tasks, log, audit) = f.state();
    assert_eq!(tasks, 1);
    assert_eq!(log, original);
    assert!(
        String::from_utf8(audit)
            .unwrap()
            .contains("batch.journal.torn_tail")
    );
    let mut lines = original.split_inclusive(|b| *b == b'\n');
    let header = lines.next().unwrap();
    let started = lines.next().unwrap();
    fs::write(f.journal(), [header, b"{\n", started].concat()).unwrap();
    f.refused("batch_journal_corrupt", None);
    fs::write(f.journal(), [header, started, b"{"].concat()).unwrap();
    f.refused("batch_op_outcome_unknown", Some(1));
}

#[test]
fn concurrent_same_batch_id_second_refused() {
    let f = Fixture::new();
    f.write(f.create().to_string());
    fs::create_dir(f.path("batch")).unwrap();
    let lock = fs::File::create(f.path("batch/job.lock")).unwrap();
    lock.lock().unwrap();
    f.refused("batch_in_progress", None);
    drop(lock);
    f.run(&[], 0);
}

#[cfg(target_os = "linux")]
#[test]
fn batch_two_dispatch_ops_finish_within_timeout() {
    let f = Fixture::new();
    f.write("{\"cmd\":[\"dispatch\",\"telemetry\",\"--json\"]}\n".repeat(2));
    let rows = f.run(&[], 0);
    assert_eq!(rows[1]["exit"], 0);
}

#[cfg(target_os = "linux")]
#[test]
fn interrupted_batch_releases_lock_and_holds_unknown_operation() {
    let f = Fixture::new();
    f.write(format!(
        "{}\n{{\"cmd\":[\"dispatch\",\"telemetry\"]}}",
        f.create()
    ));
    // Pause the second operation inside dispatch, after its durable start.
    let root = fs::File::open(f.0.path()).unwrap();
    root.lock().unwrap();
    let mut first = f.batch().spawn().unwrap();
    let start = Instant::now();
    let pending = loop {
        if fs::read_to_string(f.journal())
            .unwrap_or_default()
            .matches("\"started\"")
            .count()
            == 2
        {
            break true;
        }
        if first.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let second = if pending {
        Some(bounded(f.batch().arg("--json")))
    } else {
        None
    };
    assert!(first.id() > 1);
    let _ = first.kill();
    first.wait().unwrap();
    drop(root);
    let out = second.expect("second operation did not start");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_in_progress"
    );
    assert_eq!(f.state().0, 1);
    f.refused("batch_op_outcome_unknown", Some(2));
}

#[test]
fn batch_retry_cannot_change_mode_or_escape_the_journal_directory() {
    let f = Fixture::new();
    f.write(f.create().to_string());
    for bad in ["../escape", "CON", "a/b", "a\\b", "id:stream"] {
        let out = bounded(
            f.command()
                .args(["batch", "--file", "ops", "--data-dir"])
                .arg(f.0.path())
                .args(["--request-id", bad, "--json"]),
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
            "batch_request_id_invalid"
        );
        assert_eq!(f.state(), (0, vec![], vec![]));
    }
    f.run(&[], 0);
    let before = f.state();
    let out = bounded(f.batch().args(["--best-effort", "--json"]));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"],
        "batch_request_id_reused"
    );
    assert_eq!(f.state(), before);
}

impl Fixture {
    fn stdin(&self, input: &str) -> Command {
        self.write(input);
        let mut cmd = self.command();
        cmd.args(["batch", "-", "--request-id", "job", "--data-dir"])
            .arg(self.0.path())
            .stdin(fs::File::open(self.path("ops")).unwrap());
        cmd
    }
}

const FIRST: &str = "wefton task create --brief-file '任務 brief.md' --request-id first";

#[test]
fn batch_stdin_quotes_physical_lines_and_crash_replay() {
    let f = Fixture::new();
    let body = format!(" # ignore\r\n\n{FIRST} # first\n task show @3.taskId\n");
    let run = || {
        let out = bounded(f.stdin(&body).arg("--json"));
        assert!(out.status.success(), "{out:?}");
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        data["results"].clone()
    };
    let rows = run();
    assert_eq!(rows[0]["line"], 3);
    let task = rows[0]["output"]["taskId"].as_str().unwrap();
    assert!(task.starts_with("task_"));
    assert!(rows[1]["output"].to_string().contains(task), "{rows}");
    assert_eq!(f.state().0, 1);
    // The first result reached disk, then the process died writing the
    // second start. Recovery still needs the id of the first command.
    let journal = fs::read_to_string(f.journal()).unwrap();
    assert!(!journal.contains("私密"));
    let saved = journal.lines().take(3).collect::<Vec<_>>().join("\n");
    fs::write(f.journal(), format!("{saved}\n{{\"kin")).unwrap();
    let replay = run();
    assert_eq!(replay[0]["replayed"], true);
    assert_eq!(replay[0]["output"]["taskId"], task);
    assert_eq!(replay[1]["replayed"], false);
    assert_eq!(replay[1]["output"], rows[1]["output"]);
    assert_eq!(f.state().0, 1);
}

#[test]
fn batch_stdin_stop_summary_next_and_best_effort() {
    let body = format!("version\nwefton task create\n{FIRST}\n");
    let f = Fixture::new();
    let out = bounded(&mut f.stdin(&body));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("\n1 ok\n2 error exit=2"), "{text}");
    assert!(
        text.contains("wefton task create --help\n3 skipped"),
        "{text}"
    );
    assert!(!text.contains("browser not built in"));
    assert_eq!(f.state().0, 0);

    let f = Fixture::new();
    let out = bounded(f.stdin(&body).arg("--best-effort"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("\n3 ok taskId=task_") && text.contains("briefSha256"),
        "{text}"
    );
    assert_eq!(f.state().0, 1);
}

#[test]
fn batch_reuses_task_tier_and_review_as_scalar_arguments() {
    let f = Fixture::new();
    fs::write(f.path("full review"), BRIEF).unwrap();
    let body = format!(
        "{FIRST} --tier T3\ntask create --brief-file @1.review --tier @1.tier --request-id second"
    );
    let out = bounded(f.stdin(&body).arg("--json"));
    assert!(out.status.success(), "{out:?}");
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["results"][1]["output"]["tier"], "T3");
    assert_eq!(f.state().0, 2);
}

#[test]
fn batch_stdin_preflight_before_writes_and_bound_rights() {
    let f = Fixture::new();
    for bad in [
        "task show @1.typo",
        "task show @3.taskId",
        "task show @2.taskId",
        "task show @1.entriesNotOnMain",
        "task show @1.acceptance",
        "task show \"$TASK\"",
        "version | cat",
        "task 'oops",
        "version --data-dir other",
        "batch -",
        "browser batch -",
    ] {
        let out = bounded(&mut f.stdin(&format!("{FIRST}\n{bad}")));
        assert_eq!(out.status.code(), Some(2), "{bad}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("line 2"),
            "{out:?}"
        );
        assert_eq!(f.state(), (0, vec![], vec![]));
    }
    let out = bounded(
        f.stdin(&format!("{FIRST} --actor human:author"))
            .env("WEFTON_AGENT_ID", "worker"),
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("batch_op_context_mismatch"));
    assert_eq!(f.state(), (0, vec![], vec![]));
}

#[test]
fn batch_stdin_missing_dynamic_field_skips_dependent_command() {
    let f = Fixture::new();
    let out = bounded(f.stdin("task list\ntask create --brief-file '任務 brief.md' --depends-on @1.unknown\n{\"cmd\":[\"version\"]}\n").args(["--best-effort","--json"]));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["results"][1]["reason"], "batch_reference_unavailable",
        "{body}"
    );
    assert_eq!(body["results"][2]["exit"], 0);
    assert_eq!(f.state().0, 0);

    let f = Fixture::new();
    let body = format!(
        "task list\n{}\n{FIRST}",
        json!({"cmd":["task","show","@1.unknown"],"expect":{"exit":1}})
    );
    let out = bounded(f.stdin(&body).arg("--json"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["results"][2]["skipped"], true);
    assert_eq!(f.state().0, 0);
}

#[test]
fn batch_stdin_browser_cannot_renumber_controls_between_actions() {
    let f = Fixture::new();
    let out = bounded(&mut f.stdin(&format!("{FIRST}\nbrowser snap\nbrowser act e2 click")));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("wefton browser batch -"));
    assert_eq!(f.state(), (0, vec![], vec![]));
}

#[test]
fn batch_installed_help_and_task_create_teach_a_complete_pair() {
    let f = Fixture::new();
    let help = bounded(f.command().args(["batch", "--help"]));
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("wefton batch - <<'END'\nversion\nstatus\nEND"));
    assert!(text.contains("task show @1.taskId"));
    assert!(text.contains("new batch --request-id"));
    assert!(text.contains("對先前行的引用換成實際值"));
    let created = bounded(
        f.command()
            .args([
                "task",
                "create",
                "--brief-file",
                "任務 brief.md",
                "--data-dir",
            ])
            .arg(f.0.path()),
    );
    assert!(created.status.success(), "{created:?}");
    let hint = String::from_utf8(created.stderr).unwrap();
    assert!(
        hint.contains("wefton batch - <<'END'\ntask create"),
        "{hint}"
    );
    assert!(
        hint.contains("agent ask --agent worker1 --task @1.taskId\nEND"),
        "{hint}"
    );
}

#[test]
fn batch_text_replay_recovers_the_final_task_id() {
    let f = Fixture::new();
    let first = bounded(&mut f.stdin(FIRST));
    assert!(first.status.success(), "{first:?}");
    let text = String::from_utf8(first.stdout).unwrap();
    let id = text
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("1 ok taskId=")
        .unwrap();
    assert!(id.starts_with("task_"));
    let replay = bounded(&mut f.stdin(FIRST));
    assert!(replay.status.success(), "{replay:?}");
    let text = String::from_utf8(replay.stdout).unwrap();
    assert!(
        text.contains(&format!("1 ok (replayed) taskId={id}")),
        "{text}"
    );
    assert_eq!(f.state().0, 1);
}
