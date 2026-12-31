//! ACCEPTANCE: the `next:`/`also:` audience table.
//!
//! One function decides (`next_commands::person_reads`): a person at the
//! terminal reads `next:`/`also:` lines, while a machine's stdout and stderr
//! stay as they were on main. The table below drives every command that
//! prints them through success and refusal in plain, `--json` (where the
//! command declares it) and `batch` mode, and asserts what each stderr holds:
//! a success names its next step for a person and nothing for a machine; a
//! refusal prints its error first and at most the one command that helps,
//! never anything before the error, and nothing at all for a machine.

#![cfg(target_os = "linux")]

use crate::harness::ext::{CliOutput, run_command_timeout, wefton_command};
use crate::harness::{Prod, git_repo};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_000000000000000000000000000000a1";
const LEADER: &str = "agent_000000000000000000000000000000a2";
const WORKER: &str = "agent_000000000000000000000000000000a3";
const REVIEWER: &str = "agent_000000000000000000000000000000a4";
const HUMAN: &str = "human:operator";
const WORKER_ACTOR: &str = "agent:agent_000000000000000000000000000000a3";

fn insert(store: &dyn StorePort, collection: &str, id: &str, value: Value) {
    let mut fields =
        match wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap() {
            JsonValue::Object(fields) => fields,
            _ => panic!("fixture must be an object"),
        };
    if collection == "tasks" {
        fields
            .entry("mod".into())
            .or_insert_with(|| wefton_mods::core::builtin_selection().to_json());
    }
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

struct Rig {
    prod: Prod,
    data: PathBuf,
    repo: PathBuf,
    seat: PathBuf,
    main: String,
    brief: PathBuf,
    bin: PathBuf,
    _space: tempfile::TempDir,
}

fn seed() -> Rig {
    // The seat lives at the managed worktree path: the integrate plan
    // imports a worker's checkpoint from there, and only from there.
    // The data dir carries a space, so a printed `--data-dir` value proves
    // its quoting when the literal line runs through the shell.
    let space = tempfile::tempdir().expect("spaced harness root");
    let spaced = space.path().join("lead flow");
    std::fs::create_dir(&spaced).unwrap();
    let prod = Prod::new_in(&spaced);
    let data = prod.data_dir().to_path_buf();
    assert!(
        data.to_string_lossy().contains(' '),
        "the data dir carries a space: {}",
        data.display(),
    );
    let bin = data.join("shbin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_wefton"), bin.join("wefton"))
        .expect("wefton on the shell PATH");
    let repo = data.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git_repo::git(&repo, &["init", "-q", "--initial-branch=main"]);
    std::fs::write(repo.join("file.txt"), "base\n").unwrap();
    git_repo::init_git_repo_with_commit(&repo);
    let main = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let root = prod.state_inputs().state.store();
    insert(
        root,
        "projects",
        PROJECT,
        json!({
            "repo": repo,
            "openedBy": HUMAN,
            "policy": {"review": {"mode": "t3-only", "max_rework_rounds": 5, "diversity": "off"}},
        }),
    );
    insert(
        root,
        "model-policy",
        "policy",
        json!({
            "catalog": [{"model": "gpt-5.6-terra", "cli": "openai.codex",
                         "cliId": "gpt-5.6-terra", "efforts": ["high"]}],
        }),
    );

    // The seat lives at the managed worktree path: the integrate plan
    // imports a worker's checkpoint from there.
    let seat = data.join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(seat.parent().unwrap()).unwrap();
    git_repo::git(
        &repo,
        &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
    );
    let branch = git_repo::worker_branch(PROJECT, "w1");
    git_repo::git(&seat, &["checkout", "-q", "-b", &branch]);
    std::fs::write(seat.join("file.txt"), "work\n").unwrap();
    git_repo::git(&seat, &["add", "-A"]);
    git_repo::git(
        &seat,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "w1 work",
        ],
    );

    let store = prod.state_inputs().state.project_store(PROJECT).unwrap();
    for (id, role, name, seat) in [
        (LEADER, "leader", "leader", None),
        (WORKER, "worker", "w1", Some(seat.clone())),
        (REVIEWER, "reviewer", "reviewer", None),
    ] {
        let mut agent = json!({
            "projectId": PROJECT, "role": role, "name": name, "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        });
        if let Some(seat) = seat {
            agent["worktree"] = json!(seat);
            agent["base"] = json!(main);
        }
        insert(store, "agents", id, agent);
    }
    let brief = data.join("brief.md");
    std::fs::write(
        &brief,
        "goal: table\nacceptance: done\nconstraints: local\n",
    )
    .unwrap();
    Rig {
        prod,
        data,
        repo,
        seat,
        main,
        brief,
        bin,
        _space: space,
    }
}

/// Run one CLI command, like a person (plain) or with `--json`.
fn run(rig: &Rig, args: &[&str], actor: Option<&str>) -> CliOutput {
    let mut command = wefton_command();
    command.args(args).arg("--data-dir").arg(&rig.data);
    command.env("WEFTON_PROJECT", PROJECT);
    match actor {
        Some(actor) => command.env("WEFTON_ACTOR", actor),
        None => command.env_remove("WEFTON_ACTOR"),
    };
    command.env_remove("WEFTON_AGENT_ID");
    command.env_remove("WEFTON_AGENT");
    command.env_remove("WEFTON_PRINCIPAL");
    let output =
        run_command_timeout(&mut command, Duration::from_secs(120)).unwrap_or_else(|timed| {
            panic!("wefton {args:?}: {timed:?}");
        });
    CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

fn plain(rig: &Rig, args: &[&str]) -> CliOutput {
    run(rig, args, None)
}

/// Run one batch file; `ops` are `{"cmd": [...], "expect": {"exit": n}}` rows.
fn run_batch(rig: &Rig, ops: &str, actor: Option<&str>, json: bool) -> (CliOutput, Value) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ops");
    std::fs::write(&file, ops).unwrap();
    let id = format!(
        "batch-{}",
        dir.path().file_name().unwrap().to_string_lossy()
    );
    let mut argv: Vec<String> = vec![
        "batch".into(),
        "--file".into(),
        file.to_str().unwrap().into(),
        "--request-id".into(),
        id,
        "--data-dir".into(),
        rig.data.to_str().unwrap().into(),
    ];
    if json {
        argv.push("--json".into());
    }
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let out = run(rig, &refs, actor);
    assert!(
        out.status.success(),
        "batch {ops}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
        panic!(
            "batch stdout is JSON {error}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    });
    (out, body)
}

fn show(out: &CliOutput) -> String {
    format!(
        "status={} stdout={} stderr={}",
        out.status,
        out.stdout_str(),
        out.stderr_str()
    )
}

fn next_lines(out: &CliOutput) -> Vec<String> {
    lines_with(out, "next:")
}

/// Run a printed report line literally: the line goes to `sh -c` with only
/// the marked `<commit>` (the seat tip) and the marked `<what changed>`
/// replaced. `wefton` resolves through PATH and the spaced data dir rides
/// inside the line's own quoting, so the run proves the exact emitted
/// shell line works unchanged.
fn run_literal(rig: &Rig, line: &str, what: &str) -> CliOutput {
    assert!(
        line.starts_with("next: wefton task report ")
            || line.starts_with("also: wefton task report "),
        "not a printed report line: {line}",
    );
    let command = line
        .strip_prefix("next: ")
        .or_else(|| line.strip_prefix("also: "))
        .expect("a printed next command");
    let tip = seat_head(rig);
    let command = command
        .replace("<commit>", &tip)
        .replace("<what changed>", what);
    assert!(
        !command.contains("<commit>"),
        "the printed report names its commit: {command}",
    );
    let path = format!(
        "{}:{}",
        rig.bin.display(),
        std::env::var("PATH").unwrap_or_default(),
    );
    let mut shell = std::process::Command::new("sh");
    shell
        .args(["-c", &command])
        .env("PATH", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_EDITOR", "true");
    let output = run_command_timeout(&mut shell, Duration::from_secs(120))
        .unwrap_or_else(|timed| panic!("{command}: {timed:?}"));
    eprintln!("{command} -> {}", output.status);
    CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// The seat's checked commit, for a printed re-report's marked commit.
fn seat_head(rig: &Rig) -> String {
    String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&rig.seat)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string()
}

fn also_lines(out: &CliOutput) -> Vec<String> {
    lines_with(out, "also:")
}

fn lines_with(out: &CliOutput, prefix: &str) -> Vec<String> {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(prefix))
        .map(str::to_string)
        .collect()
}

/// A success for a person names its next step on stderr.
fn assert_person_success(out: &CliOutput, contains: &str, what: &str) {
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let next = next_lines(out);
    assert!(
        !next.is_empty(),
        "{what} prints a next: line: {}",
        out.stderr_str()
    );
    assert!(
        next.iter().any(|line| line.contains(contains)),
        "{what} names {contains}: {next:?}"
    );
}

/// A machine reader gets no `next:`/`also:` line on stderr.
fn assert_machine(out: &CliOutput, what: &str) {
    assert_eq!(
        next_lines(out),
        Vec::<String>::new(),
        "{what}: {}",
        out.stderr_str()
    );
    assert_eq!(
        also_lines(out),
        Vec::<String>::new(),
        "{what}: {}",
        out.stderr_str()
    );
}

/// A refusal for a machine prints its error (or its JSON answer) with no
/// `next:`/`also:` line.
fn assert_refusal_machine(out: &CliOutput, error: &str, what: &str) {
    assert!(
        !out.status.success(),
        "{what} is refused: {}",
        out.stderr_str()
    );
    assert_machine(out, what);
    assert!(
        out.stderr_str().contains(error),
        "{what} prints its error: {}",
        out.stderr_str()
    );
}

/// A refusal prints its error first and at most the one command that helps:
/// nothing before the error, no `also:` line. `helps` names the helping
/// command when the design gives one, else no `next:` line at all.
fn assert_refusal_plain(out: &CliOutput, helps: Option<&str>, what: &str) {
    assert!(
        !out.status.success(),
        "{what} is refused: {}",
        out.stderr_str()
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let first_error = stderr
        .lines()
        .position(|line| line.trim_start().starts_with("error:"));
    let first_next = stderr.lines().position(|line| {
        matches!(
            line.trim_start().split_once(':').map(|part| part.0),
            Some("next" | "also")
        )
    });
    if let Some(at) = first_next {
        let first_error = first_error
            .unwrap_or_else(|| panic!("{what}: a next: line without an error: {stderr}"));
        assert!(
            first_error < at,
            "{what}: nothing prints before the error: {stderr}"
        );
    } else {
        assert!(
            first_error.is_some(),
            "{what}: a refusal prints its error: {stderr}"
        );
    }
    let next = next_lines(out);
    assert!(
        next.len() <= 1,
        "{what}: at most the one helping command: {next:?}"
    );
    assert_eq!(
        also_lines(out),
        Vec::<String>::new(),
        "{what}: no also: on a refusal: {stderr}"
    );
    match helps {
        Some(helps) => assert!(
            next.iter().any(|line| line.contains(helps)),
            "{what} names {helps}: {next:?} in {stderr}"
        ),
        None => assert!(
            next.is_empty(),
            "{what} names no command: {next:?} in {stderr}"
        ),
    }
}

/// A stopped promote is a refusal shaped as a hold report: the missing
/// review is named on stdout, and stderr carries exactly the one command
/// that helps, nothing before or beside it, no `also:` line. There is no
/// `error:` line: the established shape (see real_iso_leadflow_retired)
/// reports the hold on stdout. Run receipts stay in `task show`.
fn assert_stop_plain(out: &CliOutput, helps: &str, what: &str) {
    assert!(!out.status.success(), "{what} stops: {}", show(out));
    let next = next_lines(out);
    assert!(
        next.len() == 1 && next[0].contains(helps),
        "{what} names exactly the helping command: {next:?} in {}",
        out.stderr_str()
    );
    assert_eq!(
        also_lines(out),
        Vec::<String>::new(),
        "{what}: no also: on a stop: {}",
        out.stderr_str()
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let rest: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("next:"))
        .collect();
    assert!(
        rest.is_empty(),
        "{what}: nothing beside the helping command: {rest:?} in {}",
        out.stderr_str()
    );
}

fn op(cmd: Value, expect: i32) -> String {
    if expect == 0 {
        json!({"cmd": cmd}).to_string()
    } else {
        json!({"cmd": cmd, "expect": {"exit": expect}}).to_string()
    }
}

fn create_op(brief: &Path) -> Value {
    json!([
        "task",
        "create",
        "--brief-file",
        brief,
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
    ])
}

static TASK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh ASSIGNED task owned by the worker seat.
fn new_task(rig: &Rig) -> String {
    let n = TASK_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let id = format!("task_{n:032x}");
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    insert(
        store,
        "tasks",
        &id,
        json!({
            "projectId": PROJECT, "assignee": WORKER, "state": "ASSIGNED",
            "description": format!("audience table {id}"),
            "tier": "T3", "creator": format!("agent:{LEADER}"),
            "dispatchedBy": LEADER, "assignedBase": rig.main,
        }),
    );
    id
}

/// A fresh READY task, cancellable with `close --force`.
fn new_ready_task(rig: &Rig) -> String {
    let n = TASK_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let id = format!("task_{n:032x}");
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    insert(
        store,
        "tasks",
        &id,
        json!({
            "projectId": PROJECT, "state": "READY",
            "description": format!("audience table {id}"),
            "tier": "T0", "creator": format!("agent:{LEADER}"),
            "dispatchedBy": LEADER,
        }),
    );
    id
}

fn acquire(rig: &Rig) {
    let out = plain(
        rig,
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            LEADER,
            "--actor",
            HUMAN,
            "--ttl",
            "3600",
        ],
    );
    assert!(out.status.success(), "acquire: {}", out.stderr_str());
}

/// Report an ASSIGNED task from its seat; the worker's real summary.
fn report(rig: &Rig, task: &str) -> CliOutput {
    let summary = git_repo::worker_report(&rig.seat, task, "table work");
    let out = run(
        rig,
        &[
            "task",
            "report",
            task,
            "--actor",
            WORKER_ACTOR,
            "--summary",
            &summary,
        ],
        None,
    );
    assert!(out.status.success(), "report {task}: {}", out.stderr_str());
    out
}

/// Assign a REPORTED task; returns the review request id for record lines.
fn assign(rig: &Rig, task: &str) -> String {
    let actor = format!("agent:{LEADER}");
    let out = run(
        rig,
        &[
            "review",
            "assign",
            task,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            REVIEWER,
        ],
        None,
    );
    assert!(out.status.success(), "assign {task}: {}", out.stderr_str());
    assert_person_success(&out, "wefton wait", "assign");
    assert!(!out.stderr_str().contains("--verdict"));
    let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
    receipt["reviewRequestMessageId"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn record(rig: &Rig, task: &str, request: &str, verdict: &str) -> CliOutput {
    let actor = format!("agent:{REVIEWER}");
    let out = run(
        rig,
        &[
            "review",
            "record",
            task,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            REVIEWER,
            "--verdict",
            verdict,
            "--request",
            request,
        ],
        None,
    );
    assert!(
        out.status.success(),
        "record {task} {verdict}: {}",
        out.stderr_str()
    );
    out
}

fn task_cells(rig: &Rig) {
    // task create: success names `task show`; a duplicate brief is refused
    // with the owning task, and no helping command beyond it.
    let brief2 = rig.data.join("brief2.md");
    std::fs::write(
        &brief2,
        "goal: second\nacceptance: done\nconstraints: local\n",
    )
    .unwrap();
    let created = plain(
        rig,
        &[
            "task",
            "create",
            "--brief-file",
            rig.brief.to_str().unwrap(),
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert_person_success(&created, "task show", "create plain");
    let duplicate = plain(
        rig,
        &[
            "task",
            "create",
            "--brief-file",
            rig.brief.to_str().unwrap(),
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert_refusal_plain(&duplicate, None, "create duplicate");
    assert!(
        duplicate
            .stderr_str()
            .contains("already carries this brief"),
        "duplicate names the task: {}",
        duplicate.stderr_str()
    );
    let created_json = run(
        rig,
        &[
            "task",
            "create",
            "--brief-file",
            brief2.to_str().unwrap(),
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
        None,
    );
    assert!(
        created_json.status.success(),
        "create --json: {}",
        created_json.stderr_str()
    );
    assert_machine(&created_json, "create --json");
    let duplicate_json = run(
        rig,
        &[
            "task",
            "create",
            "--brief-file",
            rig.brief.to_str().unwrap(),
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
        None,
    );
    assert!(
        !duplicate_json.status.success(),
        "duplicate --json is refused"
    );
    assert_machine(&duplicate_json, "duplicate --json");
    let reason: Value = duplicate_json
        .stderr_str()
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("reason").is_some())
        .unwrap_or_else(|| {
            panic!(
                "duplicate --json carries a reason: {}",
                duplicate_json.stderr_str()
            )
        });
    assert_eq!(reason["reason"], "task_duplicate_brief");
    let create_batch = op(create_op(&brief2), 0).to_string();
    let (batch_ok, _) = run_batch(rig, &format!("{create_batch}\n"), Some(HUMAN), true);
    assert_machine(&batch_ok, "batch create --json");
    let create_usage = op(
        json!(["task", "create", "--project", PROJECT, "--actor", HUMAN]),
        2,
    )
    .to_string();
    let (batch_usage, body) = run_batch(rig, &format!("{create_usage}\n"), Some(HUMAN), true);
    assert_machine(&batch_usage, "batch create refusal");
    assert_eq!(body["results"][0]["reason"], "usage_error");

    // task report: success names `review assign`; a second report on the
    // closed task is refused with no helping command. (A bad tip is no
    // refusal: the host reads the seat HEAD and notes the claim.)
    let reported_task = new_task(rig);
    let reported = report(rig, &reported_task);
    assert_person_success(&reported, "review assign", "report plain");
    let bad = run(
        rig,
        &[
            "task",
            "report",
            &reported_task,
            "--actor",
            WORKER_ACTOR,
            "--summary",
            "done again",
        ],
        None,
    );
    assert_refusal_plain(&bad, None, "report closed task");
    assert!(
        bad.stderr_str().contains("task_report_task_closed"),
        "{}",
        bad.stderr_str()
    );
    let report_batch_task = new_task(rig);
    let summary = git_repo::worker_report(&rig.seat, &report_batch_task, "batch work");
    let report_op = json!([
        "task",
        "report",
        report_batch_task,
        "--actor",
        WORKER_ACTOR,
        "--summary",
        summary
    ]);
    let (batch_report, _) = run_batch(rig, &format!("{}\n", op(report_op, 0)), None, true);
    assert_machine(&batch_report, "batch report --json");
    let bad_batch_task = new_task(rig);
    report(rig, &bad_batch_task);
    let bad_op = json!([
        "task",
        "report",
        bad_batch_task,
        "--actor",
        WORKER_ACTOR,
        "--summary",
        "done again"
    ]);
    let (batch_bad, body) = run_batch(rig, &format!("{}\n", op(bad_op, 1)), None, true);
    assert_machine(&batch_bad, "batch report refusal");
    assert_eq!(body["results"][0]["reason"], "task_report_task_closed");
    // A bad tip is no refusal for a machine either: the report is filed with
    // the seat's own commit, and no `next:` line goes to a machine.
    let bad_json_task = new_task(rig);
    let bad_json = run(
        rig,
        &[
            "task",
            "report",
            &bad_json_task,
            "--actor",
            WORKER_ACTOR,
            "--summary",
            "done tip=0000000000000000000000000000000000000000",
            "--json",
        ],
        None,
    );
    assert!(
        bad_json.status.success(),
        "report bad tip --json: {}",
        bad_json.stderr_str()
    );
    assert_machine(&bad_json, "report bad tip --json");

    // task show: success names the next step; `--json` keeps stdout pure.
    let shown_task = new_task(rig);
    report(rig, &shown_task);
    let shown = plain(
        rig,
        &[
            "task",
            "show",
            &shown_task,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(shown.status.success(), "show plain: {}", shown.stderr_str());
    let next: Vec<_> = shown
        .stdout_str()
        .lines()
        .filter(|line| line.starts_with("next: "))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        next.len(),
        1,
        "show keeps one next step with its human report: {next:?}"
    );
    assert!(next[0].contains("review assign"), "{next:?}");
    assert!(
        next_lines(&shown).is_empty(),
        "show does not repeat the next command on stderr"
    );
    let shown_json = run(
        rig,
        &[
            "task",
            "show",
            &shown_task,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
        None,
    );
    assert!(
        shown_json.status.success(),
        "show --json: {}",
        shown_json.stderr_str()
    );
    assert_machine(&shown_json, "show --json");
    let _: Value = serde_json::from_slice(&shown_json.stdout).unwrap();
    let missing_json = run(
        rig,
        &[
            "task",
            "show",
            "task_ffffffffffffffffffffffffffffffff",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
        None,
    );
    assert!(
        !missing_json.status.success(),
        "show --json missing is refused"
    );
    assert_machine(&missing_json, "show --json missing");
    let reason: Value = missing_json
        .stderr_str()
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("reason").is_some())
        .unwrap_or_else(|| {
            panic!(
                "show --json missing carries a reason: {}",
                missing_json.stderr_str()
            )
        });
    assert_eq!(reason["reason"], "task_not_found");
    let missing = plain(
        rig,
        &[
            "task",
            "show",
            "task_ffffffffffffffffffffffffffffffff",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert_refusal_plain(&missing, None, "show missing");
    let show_op = json!([
        "task",
        "show",
        shown_task,
        "--project",
        PROJECT,
        "--actor",
        HUMAN
    ]);
    let (batch_show, _) = run_batch(rig, &format!("{}\n", op(show_op, 0)), None, true);
    assert_machine(&batch_show, "batch show --json");
    let missing_op = json!([
        "task",
        "show",
        "task_ffffffffffffffffffffffffffffffff",
        "--project",
        PROJECT,
        "--actor",
        HUMAN
    ]);
    let (batch_missing, body) = run_batch(rig, &format!("{}\n", op(missing_op, 1)), None, true);
    assert_machine(&batch_missing, "batch show refusal");
    assert_eq!(body["results"][0]["reason"], "task_not_found");
}

fn return_cells(rig: &Rig) {
    // task return: success names `task show`; returning a task that is not
    // reported names `task show` after its error.
    let leader = format!("agent:{LEADER}");
    let returned_task = new_task(rig);
    report(rig, &returned_task);
    let returned = plain(
        rig,
        &[
            "task",
            "return",
            &returned_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reason",
            "rework the edge",
        ],
    );
    assert_person_success(&returned, "task show", "return plain");
    let assigned = new_task(rig);
    let not_reported = plain(
        rig,
        &[
            "task",
            "return",
            &assigned,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reason",
            "rework the edge",
        ],
    );
    assert_refusal_plain(&not_reported, Some("task show"), "return not reported");
    assert!(
        not_reported
            .stderr_str()
            .contains("task_return_not_reported"),
        "{}",
        not_reported.stderr_str()
    );
    let assigned_json = new_task(rig);
    let not_reported_json = run(
        rig,
        &[
            "task",
            "return",
            &assigned_json,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reason",
            "rework the edge",
            "--json",
        ],
        None,
    );
    assert_refusal_plain(&not_reported_json, None, "return --json flag");
    let batch_task = new_task(rig);
    report(rig, &batch_task);
    let return_op = json!([
        "task",
        "return",
        batch_task,
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--reason",
        "rework the edge"
    ]);
    let (batch_return, _) = run_batch(rig, &format!("{}\n", op(return_op, 0)), None, true);
    assert_machine(&batch_return, "batch return --json");
    let assigned_batch = new_task(rig);
    let bad_op = json!([
        "task",
        "return",
        assigned_batch,
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--reason",
        "rework the edge"
    ]);
    let (batch_bad, body) = run_batch(rig, &format!("{}\n", op(bad_op, 1)), None, true);
    assert_machine(&batch_bad, "batch return refusal");
    assert_eq!(body["results"][0]["reason"], "task_return_not_reported");
}

fn close_cells(rig: &Rig) {
    // task close: a forced cancel ends the flow with `next: none`; closing a
    // task that is not reported names `task show` after its error.
    let leader = format!("agent:{LEADER}");
    let cancelled = plain(
        rig,
        &[
            "task",
            "close",
            &new_ready_task(rig),
            "--actor",
            &leader,
            "--force",
        ],
    );
    assert!(
        cancelled.status.success(),
        "close --force: {}",
        cancelled.stderr_str()
    );
    let next = next_lines(&cancelled);
    assert_eq!(next.len(), 1, "close names the end: {next:?}");
    assert!(
        next[0].starts_with("next: none"),
        "close names the end: {next:?}"
    );
    let assigned = new_task(rig);
    let unreported = plain(rig, &["task", "close", &assigned, "--actor", &leader]);
    assert_refusal_plain(&unreported, Some("task show"), "close not reported");
    let assigned_json = new_task(rig);
    let unreported_json = run(
        rig,
        &[
            "task",
            "close",
            &assigned_json,
            "--actor",
            &leader,
            "--json",
        ],
        None,
    );
    assert_refusal_plain(&unreported_json, None, "close --json flag");
    let batch_task = new_ready_task(rig);
    let close_op = json!(["task", "close", batch_task, "--actor", &leader, "--force"]);
    let (batch_close, _) = run_batch(rig, &format!("{}\n", op(close_op, 0)), None, true);
    assert_machine(&batch_close, "batch close --json");
    let assigned_batch = new_task(rig);
    let bad_op = json!(["task", "close", assigned_batch, "--actor", &leader]);
    let (batch_bad, body) = run_batch(rig, &format!("{}\n", op(bad_op, 1)), None, true);
    assert_machine(&batch_bad, "batch close refusal");
    assert!(body["results"][0]["reason"].is_string(), "{body}");
}

fn review_cells(rig: &Rig) {
    let leader = format!("agent:{LEADER}");
    let reviewer = format!("agent:{REVIEWER}");
    // review assign: success names the wait; an unknown reviewer is
    // refused with no helping command.
    let assigned_task = new_task(rig);
    report(rig, &assigned_task);
    let assigned_out = plain(
        rig,
        &[
            "review",
            "assign",
            &assigned_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reviewer",
            REVIEWER,
        ],
    );
    assert_person_success(
        &assigned_out,
        &format!("--agent {REVIEWER} --for run"),
        "assign plain",
    );
    let ghost_task = new_task(rig);
    report(rig, &ghost_task);
    let unknown = plain(
        rig,
        &[
            "review",
            "assign",
            &ghost_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reviewer",
            "ghost",
        ],
    );
    assert_refusal_plain(&unknown, None, "assign unknown reviewer");
    assert!(
        unknown.stderr_str().contains("reviewer_not_found"),
        "{}",
        unknown.stderr_str()
    );
    let json_task = new_task(rig);
    report(rig, &json_task);
    let assigned_json = run(
        rig,
        &[
            "review",
            "assign",
            &json_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reviewer",
            REVIEWER,
            "--json",
        ],
        None,
    );
    assert!(
        assigned_json.status.success(),
        "assign --json: {}",
        assigned_json.stderr_str()
    );
    assert_machine(&assigned_json, "assign --json");
    let ghost_json_task = new_task(rig);
    report(rig, &ghost_json_task);
    let unknown_json = run(
        rig,
        &[
            "review",
            "assign",
            &ghost_json_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--reviewer",
            "ghost",
            "--json",
        ],
        None,
    );
    assert_refusal_machine(&unknown_json, "reviewer_not_found", "assign unknown --json");
    let batch_task = new_task(rig);
    report(rig, &batch_task);
    let assign_op = json!([
        "review",
        "assign",
        batch_task,
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--reviewer",
        REVIEWER
    ]);
    let (batch_assign, _) = run_batch(rig, &format!("{}\n", op(assign_op, 0)), None, true);
    assert_machine(&batch_assign, "batch assign --json");
    let bad_op = json!([
        "review",
        "assign",
        batch_task,
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--reviewer",
        "ghost"
    ]);
    let (batch_bad, body) = run_batch(rig, &format!("{}\n", op(bad_op, 1)), None, true);
    assert_machine(&batch_bad, "batch assign refusal");
    assert_eq!(body["results"][0]["reason"], "reviewer_not_found");

    // review record: a PASS names `review verify`; a missing reviewer is a
    // usage refusal.
    let record_task = new_task(rig);
    report(rig, &record_task);
    let request = assign(rig, &record_task);
    let recorded = record(rig, &record_task, &request, "PASS");
    assert_person_success(&recorded, "review verify", "record plain");
    let no_reviewer = plain(
        rig,
        &[
            "review",
            "record",
            &record_task,
            "--project",
            PROJECT,
            "--actor",
            &reviewer,
            "--verdict",
            "PASS",
            "--request",
            &request,
        ],
    );
    assert_refusal_plain(&no_reviewer, None, "record without reviewer");
    let json_record_task = new_task(rig);
    report(rig, &json_record_task);
    let json_request = assign(rig, &json_record_task);
    let recorded_json = run(
        rig,
        &[
            "review",
            "record",
            &json_record_task,
            "--project",
            PROJECT,
            "--actor",
            &reviewer,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            &json_request,
            "--json",
        ],
        None,
    );
    assert!(
        recorded_json.status.success(),
        "record --json: {}",
        recorded_json.stderr_str()
    );
    assert_machine(&recorded_json, "record --json");
    let unreviewed_json = run(
        rig,
        &[
            "review",
            "record",
            &json_record_task,
            "--project",
            PROJECT,
            "--actor",
            &reviewer,
            "--verdict",
            "PASS",
            "--request",
            &json_request,
            "--json",
        ],
        None,
    );
    assert_refusal_machine(
        &unreviewed_json,
        "review requires --reviewer",
        "record missing reviewer --json",
    );
    let batch_record_task = new_task(rig);
    report(rig, &batch_record_task);
    let batch_request = assign(rig, &batch_record_task);
    let record_op = json!([
        "review",
        "record",
        batch_record_task,
        "--project",
        PROJECT,
        "--reviewer",
        REVIEWER,
        "--actor",
        &reviewer,
        "--verdict",
        "PASS",
        "--request",
        batch_request,
    ]);
    let (batch_record, _) = run_batch(rig, &format!("{}\n", op(record_op, 0)), None, true);
    assert_machine(&batch_record, "batch record --json");
    let bad_record_op = json!([
        "review",
        "record",
        batch_record_task,
        "--project",
        PROJECT,
        "--actor",
        &reviewer,
        "--verdict",
        "PASS",
        "--request",
        batch_request
    ]);
    let (batch_bad_record, body) =
        run_batch(rig, &format!("{}\n", op(bad_record_op, 2)), None, true);
    assert_machine(&batch_bad_record, "batch record refusal");
    assert_eq!(body["results"][0]["reason"], "usage_error");
    // review verify: fresh names `review promote`.
    let fresh_task = new_task(rig);
    report(rig, &fresh_task);
    record(rig, &fresh_task, &assign(rig, &fresh_task), "PASS");
    let fresh = plain(
        rig,
        &[
            "review",
            "verify",
            "--task",
            &fresh_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert!(
        fresh.status.success(),
        "verify fresh: {}",
        fresh.stderr_str()
    );
    assert_person_success(&fresh, "--expect-main", "verify plain");
    let json_verify_task = new_task(rig);
    report(rig, &json_verify_task);
    record(
        rig,
        &json_verify_task,
        &assign(rig, &json_verify_task),
        "PASS",
    );
    let verified_json = run(
        rig,
        &[
            "review",
            "verify",
            "--task",
            &json_verify_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--json",
        ],
        None,
    );
    assert!(
        verified_json.status.success(),
        "verify --json: {}",
        verified_json.stderr_str()
    );
    assert_machine(&verified_json, "verify --json");
    let unknown_json = run(
        rig,
        &[
            "review",
            "verify",
            "--task",
            "task_ffffffffffffffffffffffffffffffff",
            "--project",
            PROJECT,
            "--actor",
            &leader,
            "--json",
        ],
        None,
    );
    assert_refusal_machine(&unknown_json, "error:", "verify unknown --json");
    let batch_verify_task = new_task(rig);
    report(rig, &batch_verify_task);
    record(
        rig,
        &batch_verify_task,
        &assign(rig, &batch_verify_task),
        "PASS",
    );
    let verify_op = json!([
        "review",
        "verify",
        "--task",
        batch_verify_task,
        "--project",
        PROJECT,
        "--actor",
        &leader
    ]);
    let (batch_verify, _) = run_batch(rig, &format!("{}\n", op(verify_op, 0)), None, true);
    assert_machine(&batch_verify, "batch verify --json");
    let unknown_op = json!([
        "review",
        "verify",
        "--task",
        "task_ffffffffffffffffffffffffffffffff",
        "--project",
        PROJECT,
        "--actor",
        &leader
    ]);
    let (batch_unknown, _) = run_batch(rig, &format!("{}\n", op(unknown_op, 1)), None, true);
    assert_machine(&batch_unknown, "batch verify refusal");
    let unknown_verify = plain(
        rig,
        &[
            "review",
            "verify",
            "--task",
            "task_ffffffffffffffffffffffffffffffff",
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert_refusal_plain(&unknown_verify, None, "verify unknown task");

    // A moved tip reads stale and names `review assign`; a FAIL verdict
    // names the worker's re-report. The result prints first either way.
    let stale_task = new_task(rig);
    report(rig, &stale_task);
    record(rig, &stale_task, &assign(rig, &stale_task), "PASS");
    std::fs::write(rig.seat.join("file.txt"), "stale\n").unwrap();
    git_repo::git(&rig.seat, &["add", "-A"]);
    git_repo::git(
        &rig.seat,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "stale",
        ],
    );
    let stale = plain(
        rig,
        &[
            "review",
            "verify",
            "--task",
            &stale_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert_eq!(
        stale.status.code(),
        Some(3),
        "verify stale: {}",
        stale.stderr_str()
    );
    let stale_next = next_lines(&stale);
    assert_eq!(
        stale_next.len(),
        1,
        "stale names one command: {stale_next:?}"
    );
    assert!(
        stale_next[0].contains("review assign"),
        "stale names assign: {stale_next:?}"
    );
    let fail_task = new_task(rig);
    report(rig, &fail_task);
    record(rig, &fail_task, &assign(rig, &fail_task), "FAIL");
    let failed = plain(
        rig,
        &[
            "review",
            "verify",
            "--task",
            &fail_task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert_eq!(
        failed.status.code(),
        Some(1),
        "verify fail: {}",
        failed.stderr_str()
    );
    let fail_next = next_lines(&failed);
    assert_eq!(fail_next.len(), 1, "fail names one command: {fail_next:?}");
    assert!(
        fail_next[0].contains("task report"),
        "fail names the re-report: {fail_next:?}"
    );
    // The printed re-report runs literally: the line goes to `sh -c` with
    // only the marked commit and words replaced, `wefton` through PATH. The
    // repair is a new commit: the one just failed is not taken again.
    assert!(
        wefton_testkit::git::command()
            .args([
                "-c",
                "user.name=worker",
                "-c",
                "user.email=worker@wefton.invalid"
            ])
            .args(["commit", "-q", "--allow-empty", "-m", "repair"])
            .current_dir(&rig.seat)
            .status()
            .unwrap()
            .success()
    );
    let rerun = run_literal(rig, &fail_next[0], "rework after FAIL");
    assert!(
        rerun.status.success(),
        "re-report after FAIL: {}",
        rerun.stderr_str()
    );
    assert_person_success(&rerun, "review assign", "re-report plain");
}

fn head_of(rig: &Rig) -> String {
    String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&rig.repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string()
}

/// Drive a task from report to a fresh PASS, ready to promote.
fn pass_task(rig: &Rig, task: &str) {
    report(rig, task);
    let request = assign(rig, task);
    record(rig, task, &request, "PASS");
    let leader = format!("agent:{LEADER}");
    let verified = plain(
        rig,
        &[
            "review",
            "verify",
            "--task",
            task,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert!(
        verified.status.success(),
        "verify {task}: {}",
        verified.stderr_str()
    );
}

/// Adopt CLI-created brief tasks (no assignee, no base) into the worker
/// seat, so a later report of one finds the seat its summary names.
fn adopt_strays(rig: &Rig) {
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let rows = store.list("tasks", &|_| true).unwrap();
    for row in &rows {
        let state = match row.fields.get("state") {
            Some(JsonValue::String(state)) => state.clone(),
            _ => continue,
        };
        if matches!(state.as_str(), "DONE" | "CLOSED" | "CANCELLED" | "ARCHIVED") {
            continue;
        }
        if row.fields.contains_key("assignee") {
            continue;
        }
        store
            .update("tasks", &row.id, None, &mut |record| {
                record
                    .fields
                    .insert("assignee".into(), JsonValue::String(WORKER.into()));
                record
                    .fields
                    .insert("assignedBase".into(), JsonValue::String(head_of(rig)));
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
}

/// Close every task the earlier cells are done with. The integrate plan
/// scan walks all open tasks with git per task, so a promote would re-walk
/// two dozen finished tasks; closing them leaves only this cell's own.
fn close_finished_tasks(rig: &Rig) {
    let leader = format!("agent:{LEADER}");
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let mut ids: Vec<(String, String)> = store
        .list("tasks", &|_| true)
        .unwrap()
        .iter()
        .filter_map(|row| {
            let state = match row.fields.get("state") {
                Some(JsonValue::String(state)) => state.clone(),
                _ => return None,
            };
            // Explicitly discard throwaway reports from earlier cells.
            let how = match state.as_str() {
                "REPORTED" => "drop",
                "ASSIGNED" | "IN_PROGRESS" | "READY" | "PENDING" => "force",
                _ => return None,
            };
            Some((row.id.clone(), how.to_string()))
        })
        .collect();
    ids.sort();
    if ids.is_empty() {
        return;
    }
    let ops = ids
        .iter()
        .map(|(id, how)| {
            let mut cmd = vec![
                json!("task"),
                json!("close"),
                json!(id),
                json!("--actor"),
                json!(&leader),
            ];
            if how == "drop" {
                cmd.push(json!("--drop"));
                cmd.push(json!("--reason"));
                cmd.push(json!("earlier cell done"));
            } else {
                cmd.push(json!("--force"));
            }
            op(json!(cmd), 0)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (out, body) = run_batch(rig, &ops, None, true);
    assert!(
        out.status.success(),
        "close-all batch: {}",
        out.stderr_str()
    );
    for (i, (id, _)) in ids.iter().enumerate() {
        assert_eq!(body["results"][i]["exit"], 0, "close {id}: {body}");
    }
}

/// Commit one more file in the seat so the next report names a new tip.
/// Without it every promote here moves the same tip, and each re-promote
/// burns the ref-transaction prepare timeout (main is already there).
fn advance_seat(rig: &Rig, name: &str) {
    std::fs::write(rig.seat.join(name), format!("{name}\n")).unwrap();
    for args in [
        vec!["add", "-A"],
        vec![
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            name,
        ],
    ] {
        let output = std::process::Command::new("git")
            .args(&args)
            .current_dir(&rig.seat)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn promote_cells(rig: &Rig) {
    close_finished_tasks(rig);
    adopt_strays(rig);
    let leader = format!("agent:{LEADER}");
    // review promote: success names `task close`.
    let promoted = new_task(rig);
    pass_task(rig, &promoted);
    let main = head_of(rig);
    let done = plain(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &promoted,
            "--project",
            PROJECT,
            "--expect-main",
            &main,
            "--actor",
            &leader,
        ],
    );
    assert!(
        done.status.success()
            && next_lines(&done)
                .iter()
                .any(|line| line.contains("task close")),
        "promote plain: {}",
        show(&done)
    );
    // A stopped promote names the one command that helps: the review
    // assign for a task that still needs its review.
    let unreviewed = new_task(rig);
    report(rig, &unreviewed);
    let stopped = plain(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &unreviewed,
            "--project",
            PROJECT,
            "--expect-main",
            &head_of(rig),
            "--actor",
            &leader,
        ],
    );
    assert!(
        !stopped.status.success(),
        "unreviewed promote stops: {}",
        show(&stopped)
    );
    assert!(
        String::from_utf8_lossy(&stopped.stdout).contains("promote_needs_review"),
        "the stop names the missing review: {}",
        show(&stopped)
    );
    assert_stop_plain(&stopped, "review assign", "stopped promote");
    // A bare name is no usable ref: the usage error prints first, then the
    // one command that helps, keeping the reason a program reads.
    let bare_task = new_task(rig);
    report(rig, &bare_task);
    let bare = plain(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &bare_task,
            "--project",
            PROJECT,
            "--integration-ref",
            "topic",
            "--expect-main",
            &head_of(rig),
            "--actor",
            &leader,
        ],
    );
    assert!(
        !bare.status.success(),
        "bare ref is refused: {}",
        show(&bare)
    );
    assert!(
        bare.stderr_str().contains("review_ref_usage"),
        "{}",
        bare.stderr_str()
    );
    assert_refusal_plain(&bare, Some("task show"), "bare ref promote");
    // A full ref outside the worker's namespaces keeps the mismatch it is.
    let foreign = plain(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &bare_task,
            "--project",
            PROJECT,
            "--integration-ref",
            "refs/heads/topic",
            "--version",
            "0",
            "--expect-main",
            &head_of(rig),
            "--actor",
            &leader,
        ],
    );
    assert!(
        !foreign.status.success(),
        "foreign ref is refused: {}",
        show(&foreign)
    );
    assert!(
        foreign.stderr_str().contains("promote_review_mismatch"),
        "{}",
        foreign.stderr_str()
    );
    assert_refusal_plain(&foreign, None, "foreign ref promote");
    // --json only quiets the answer: a promote still succeeds, and a bare
    // ref is still refused with its reason.
    advance_seat(rig, "w2.txt");
    let json_task = new_task(rig);
    pass_task(rig, &json_task);
    let done_json = run(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &json_task,
            "--project",
            PROJECT,
            "--expect-main",
            &head_of(rig),
            "--actor",
            &leader,
            "--json",
        ],
        None,
    );
    assert!(
        done_json.status.success(),
        "promote --json: {}",
        done_json.stderr_str()
    );
    assert_machine(&done_json, "promote --json");
    let bare_json = run(
        rig,
        &[
            "review",
            "promote",
            "--task",
            &json_task,
            "--project",
            PROJECT,
            "--integration-ref",
            "topic",
            "--expect-main",
            &head_of(rig),
            "--actor",
            &leader,
            "--json",
        ],
        None,
    );
    assert_refusal_machine(&bare_json, "review_ref_usage", "bare ref promote --json");
    // A batch promote keeps its reason codes and prints nothing: the
    // single-task form runs in the batch line, gated like any batch row.
    advance_seat(rig, "w3.txt");
    let batch_task = new_task(rig);
    pass_task(rig, &batch_task);
    let promote_op = json!([
        "review",
        "promote",
        "--task",
        batch_task,
        "--project",
        PROJECT,
        "--expect-main",
        head_of(rig),
        "--actor",
        &leader,
    ]);
    let (batch_promote, _) = run_batch(rig, &format!("{}\n", op(promote_op, 0)), None, true);
    assert_machine(&batch_promote, "batch promote --json");
    let bare_op = json!([
        "review",
        "promote",
        "--task",
        batch_task,
        "--project",
        PROJECT,
        "--integration-ref",
        "topic",
        "--expect-main",
        head_of(rig),
        "--actor",
        &leader,
    ]);
    let (batch_bare, body) = run_batch(rig, &format!("{}\n", op(bare_op, 1)), None, true);
    assert_machine(&batch_bare, "batch promote refusal");
    assert_eq!(body["results"][0]["reason"], "review_ref_usage");
}

fn ask_cells(rig: &Rig) {
    // agent ask: success names `task show`.
    let asked = new_task(rig);
    let ask_args = |task: &str, extra: &[&str]| {
        let mut args = vec![
            "agent".to_string(),
            "ask".to_string(),
            "--project".into(),
            PROJECT.into(),
            "--actor".into(),
            HUMAN.into(),
            "--agent".into(),
            WORKER.into(),
            "--task".into(),
            task.into(),
            "--from".into(),
            LEADER.into(),
            "--request-id".into(),
            format!("ask-{task}"),
        ];
        args.extend(extra.iter().map(|word| word.to_string()));
        args
    };
    let argv = ask_args(&asked, &[]);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let queued = run(rig, &refs, None);
    assert!(queued.status.success(), "ask: {}", queued.stderr_str());
    assert_person_success(&queued, "task show", "ask plain");
    let mut ghost = ask_args(&new_task(rig), &[]);
    if let Some(at) = ghost.iter().position(|word| word == WORKER) {
        ghost[at] = "ghost".into();
    }
    let ghost_refs: Vec<&str> = ghost.iter().map(String::as_str).collect();
    let refused = run(rig, &ghost_refs, None);
    assert_refusal_plain(&refused, None, "ask unknown agent");
    let json_argv = ask_args(&new_task(rig), &["--json"]);
    let json_refs: Vec<&str> = json_argv.iter().map(String::as_str).collect();
    let asked_json = run(rig, &json_refs, None);
    assert!(
        asked_json.status.success(),
        "ask --json: {}",
        asked_json.stderr_str()
    );
    assert_machine(&asked_json, "ask --json");
    let mut ghost_json = ask_args(&new_task(rig), &["--json"]);
    if let Some(at) = ghost_json.iter().position(|word| word == WORKER) {
        ghost_json[at] = "ghost".into();
    }
    let ghost_json_refs: Vec<&str> = ghost_json.iter().map(String::as_str).collect();
    let refused_json = run(rig, &ghost_json_refs, None);
    assert_refusal_machine(&refused_json, "error:", "ask unknown --json");
    let run_json_argv = ask_args(&new_task(rig), &["--run", "--json"]);
    let run_json_refs: Vec<&str> = run_json_argv.iter().map(String::as_str).collect();
    let running_json = run(rig, &run_json_refs, None);
    assert!(
        !running_json.status.success(),
        "ask --run --json is refused"
    );
    assert_machine(&running_json, "ask --run --json refusal");
    // agent ask --run: a refused turn prints only its error, exactly as the
    // session run prints it: nothing before it, no helping command.
    let run_task = new_task(rig);
    let run_argv = ask_args(&run_task, &["--run"]);
    let run_refs: Vec<&str> = run_argv.iter().map(String::as_str).collect();
    let running = run(rig, &run_refs, None);
    assert!(
        !running.status.success(),
        "ask --run is refused at launch: {}",
        show(&running)
    );
    assert_refusal_plain(&running, None, "ask --run refusal");
    assert!(
        !String::from_utf8_lossy(&running.stdout).contains("runId"),
        "a refused ask --run prints only its refusal: {}",
        show(&running)
    );
    let batch_task = new_task(rig);
    let batch_argv = ask_args(&batch_task, &[]);
    let batch_cmd: Value = batch_argv.into_iter().collect();
    let (batch_ask, _) = run_batch(rig, &format!("{}\n", op(batch_cmd, 0)), Some(HUMAN), true);
    assert_machine(&batch_ask, "batch ask --json");
    let batch_run_task = new_task(rig);
    let batch_run_argv = ask_args(&batch_run_task, &["--run"]);
    let batch_run_cmd: Value = batch_run_argv.into_iter().collect();
    let (batch_run, _) = run_batch(
        rig,
        &format!("{}\n", op(batch_run_cmd, 1)),
        Some(HUMAN),
        true,
    );
    assert_machine(&batch_run, "batch ask --run refusal");
}

#[test]
fn real_iso_leadflow_next_audience() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    acquire(&rig);
    task_cells(&rig);
    return_cells(&rig);
    close_cells(&rig);
    review_cells(&rig);
    promote_cells(&rig);
    ask_cells(&rig);
}

#[test]
fn real_iso_daemon_status_line_distinguishes_round_intervals() {
    // The 3s hold-absence windows in the rehearsal/review_waits tests are
    // valid only if the daemon runs 0.5s rounds; their "same live daemon"
    // bracket compares `runner status` Daemon lines. Those lines must
    // distinguish a 10s daemon from a 0.5s one, or the bracket passes
    // while a window covers no round at all. (No turns run here, so no
    // sandbox is needed.)
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    let daemon_line = |rig: &Rig| {
        let status = plain(
            rig,
            &["runner", "status", "--project", PROJECT, "--actor", HUMAN],
        );
        assert!(
            status.status.success(),
            "runner status: {}",
            status.stderr_str()
        );
        String::from_utf8_lossy(&status.stdout)
            .lines()
            .find(|line| line.starts_with("Daemon /"))
            .unwrap_or("")
            .to_string()
    };
    let started = plain(
        &rig,
        &[
            "runner",
            "start",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--interval",
            "10",
            "--daemon",
        ],
    );
    assert!(
        started.status.success(),
        "start 10s: {}",
        started.stderr_str()
    );
    let ten = daemon_line(&rig);
    assert!(ten.contains("running"), "10s daemon up: {ten:?}");
    let stopped = plain(
        &rig,
        &["runner", "stop", "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(stopped.status.success(), "stop: {}", stopped.stderr_str());
    let started = plain(
        &rig,
        &[
            "runner",
            "start",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--interval",
            "0.5",
            "--daemon",
        ],
    );
    assert!(
        started.status.success(),
        "start 0.5s: {}",
        started.stderr_str()
    );
    let half = daemon_line(&rig);
    assert!(half.contains("running"), "0.5s daemon up: {half:?}");
    let stopped = plain(
        &rig,
        &["runner", "stop", "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(
        stopped.status.success(),
        "final stop: {}",
        stopped.stderr_str()
    );
    let strip_pid = |line: &str| -> String {
        let mut out = line.to_string();
        if let Some(at) = out.find("\"pid\":") {
            let rest = &out[at + 6..];
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            out.replace_range(at + 6..at + 6 + digits, "*");
        }
        out
    };
    assert_ne!(
        strip_pid(&ten),
        strip_pid(&half),
        "Daemon line hides the round interval (10s vs 0.5s look the same): ten={ten:?} half={half:?}"
    );
}

#[test]
fn real_iso_same_tip_repromote_does_not_burn_the_prepare_timeout() {
    // Every promote in this file used to move the same tip; now
    // advance_seat moves a new tip each time, so the re-promote of an
    // unchanged tip is no longer covered. It must not burn the 10s
    // ref-transaction prepare timeout.
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    acquire(&rig);
    let leader = format!("agent:{LEADER}");
    let promote = |rig: &Rig, task: &str| {
        plain(
            rig,
            &[
                "review",
                "promote",
                "--task",
                task,
                "--project",
                PROJECT,
                "--expect-main",
                &head_of(rig),
                "--actor",
                &leader,
            ],
        )
    };
    let first = new_task(&rig);
    pass_task(&rig, &first);
    let done = promote(&rig, &first);
    assert!(done.status.success(), "first promote: {}", show(&done));
    // No advance_seat: the second report names the same tip.
    let second = new_task(&rig);
    pass_task(&rig, &second);
    let start = std::time::Instant::now();
    let redo = promote(&rig, &second);
    let elapsed = start.elapsed();
    assert!(redo.status.success(), "re-promote: {}", show(&redo));
    assert!(
        elapsed < Duration::from_secs(60),
        "re-promote of an unchanged tip burned {elapsed:?}"
    );
    // The answer names the no-op instead of a move it did not make.
    assert!(
        show(&redo).contains("already there"),
        "re-promote answer: {}",
        show(&redo)
    );
}

#[test]
fn real_iso_many_open_tasks_promote_without_closing_first() {
    // promote_cells closes finished tasks before it promotes (so the
    // integrate plan scan does not re-walk them with git per task);
    // this keeps the many-open-tasks scan path itself covered: two
    // dozen open tasks stay open while one task promotes.
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    acquire(&rig);
    for _ in 0..24 {
        new_task(&rig);
    }
    let leader = format!("agent:{LEADER}");
    let promoted = new_task(&rig);
    pass_task(&rig, &promoted);
    let done = plain(
        &rig,
        &[
            "review",
            "promote",
            "--task",
            &promoted,
            "--project",
            PROJECT,
            "--expect-main",
            &head_of(&rig),
            "--actor",
            &leader,
        ],
    );
    assert!(done.status.success(), "promote: {}", show(&done));
    assert!(
        next_lines(&done)
            .iter()
            .any(|line| line.contains("task close")),
        "promote next names task close with two dozen tasks open: {}",
        show(&done)
    );
}
