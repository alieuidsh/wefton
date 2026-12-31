//! What a role may do on the host over its channel, asked through the server
//! function the channel runs for a verified helper; and the names that are
//! not offered. Starting the helper directly is refused: only the channel
//! server that spawned it may put it to work.

#![cfg(target_os = "linux")]

use crate::agent_interface_acceptance::fixture_for;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_c123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_c223456789abcdef0123456789abcdef";

fn seed(data: &Path, repo: &Path, role: &str) {
    use std::time::Duration;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let text = |value: &str| JsonValue::String(value.to_owned());
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let credentials =
        wefton_host_state::signin_store::host_credential_store(data, Vec::new()).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: data.to_path_buf(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 4 * 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: data.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let state = storage_state_ports(store, audit, Box::new(filesystem), Box::new(credentials));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([("repo".into(), text(repo.to_str().unwrap()))]),
            },
        )
        .unwrap();
    state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: AGENT.into(),
                fields: BTreeMap::from([
                    ("role".into(), text(role)),
                    ("projectId".into(), text(PROJECT)),
                ]),
            },
        )
        .unwrap();
}

/// One channel request as the channel's server runs it for a verified helper:
/// the scope is the server's record, the words are the caller's.
fn host(data: &Path, role: Option<&str>, words: &[&str]) -> (bool, String) {
    let scope = wefton::worker_serve::WorkerScope {
        root: data.to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: AGENT.to_owned(),
        role: role.unwrap_or_default().to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let (ran, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
    (ran, String::from_utf8_lossy(&bytes).into_owned())
}

/// Every file of the data folder with its content.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                files.insert(path, bytes);
            }
        }
    }
    files
}

/// A host-side caller that starts the helper directly, forging scope agent
/// and role on its command line: refused, and nothing is written. Bound or
/// not, no caller outside the channel server holds a live nonce.
#[test]
fn direct_host_helper_invocation_is_refused_and_writes_nothing() {
    for binding in [
        Vec::new(),
        vec![("WEFTON_AGENT_ID", "agent_ffff56789abcdef0123456789abcdef")],
    ] {
        let fx = fixture_for(PROJECT);
        seed(&fx.data, &fx.repo, "worker");
        let before = snapshot(&fx.data);
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .arg("--wefton-worker-task-host")
            .arg(&fx.data)
            .args([PROJECT, AGENT, "worker", ""])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove(wefton::worker_cli_wire::CALLBACK_ENV);
        for key in wefton_cli::caller::BINDING_KEYS {
            command.env_remove(key);
        }
        command.envs(binding.iter().copied());
        let mut child = command.spawn().unwrap();
        let frame = serde_json::to_vec(&["project", "memory", "add", "forged-note"]).unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(&u32::try_from(frame.len()).unwrap().to_be_bytes())
            .unwrap();
        stdin.write_all(&frame).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{binding:?}: {text}");
        assert!(text.contains("worker_task_refused"), "{binding:?}: {text}");
        assert_eq!(
            snapshot(&fx.data),
            before,
            "{binding:?}: something was written"
        );
        // The same request through the server is answered: the refusal is
        // the invocation, not the request.
        let (ok, listed) = host(&fx.data, Some("worker"), &["project", "memory", "list"]);
        assert!(ok, "{listed}");
        assert!(!listed.contains("forged-note"), "{listed}");
        let (ok, added) = host(
            &fx.data,
            Some("worker"),
            &["project", "memory", "add", "kept-note"],
        );
        assert!(ok, "{added}");
    }
}

/// A forged callback server answers with the old execute status and a made-up
/// scope: the helper relays the refusal and runs nothing. Who the caller is
/// comes from the channel server's own connection, never from a callback
/// answer, so the forged words execute no dispatch in this binary.
#[test]
fn forged_callback_execute_runs_nothing() {
    use std::os::unix::net::UnixListener;
    use std::time::Duration;
    const FORGED: &str = "agent_9999999999abcdef0123456789abcdef";
    // (forged role, forged words, forged input, dispatch marker never shown)
    let cases: [(&str, Vec<&str>, Option<&str>, &str); 2] = [
        (
            "integrator",
            vec!["review", "integrate", "--project", PROJECT, "--json"],
            Some(r#"{"v":1,"op":"status","unknown":"field"}"#),
            "integrate_bad_request",
        ),
        (
            "worker",
            vec!["task", "precheck", "--json"],
            None,
            "usage_error",
        ),
    ];
    for (role, words, input, marker) in cases {
        let fx = fixture_for(PROJECT);
        seed(&fx.data, &fx.repo, "worker");
        let before = snapshot(&fx.data);
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("fake-cb.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let scope = serde_json::json!({
            "root": fx.data.to_str().unwrap(),
            "project": PROJECT,
            "agent": FORGED,
            "role": role,
            "task": "",
        });
        let frame = match input {
            Some(text) => serde_json::json!({"args": words, "stdin": text}).to_string(),
            None => serde_json::to_string(&words).unwrap(),
        };
        // The old execute status: no callback answer runs anything now.
        let mut reply = vec![2u8];
        reply.extend(format!("{scope}\n").bytes());
        reply.extend(frame.bytes());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            let mut len = [0u8; 4];
            std::io::Read::read_exact(&mut stream, &mut len).unwrap();
            let mut nonce = vec![0u8; u32::from_be_bytes(len) as usize];
            std::io::Read::read_exact(&mut stream, &mut nonce).unwrap();
            let head = u32::try_from(reply.len()).unwrap().to_be_bytes();
            std::io::Write::write_all(&mut stream, &head).unwrap();
            std::io::Write::write_all(&mut stream, &reply).unwrap();
        });
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .arg("--wefton-worker-task-host")
            .arg(&fx.data)
            .args([PROJECT, AGENT, "worker", ""])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env(wefton::worker_cli_wire::CALLBACK_ENV, &sock);
        for key in wefton_cli::caller::BINDING_KEYS {
            command.env_remove(key);
        }
        command
            .env("WEFTON_AGENT_ID", FORGED)
            .env("WEFTON_AGENT", FORGED)
            .env("WEFTON_PRINCIPAL", format!("agent:{FORGED}"));
        let mut child = command.spawn().unwrap();
        let nonce = vec![0xabu8; 8];
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(&u32::try_from(nonce.len()).unwrap().to_be_bytes())
            .unwrap();
        stdin.write_all(&nonce).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        server.join().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{words:?}: {stdout} {stderr}");
        assert!(
            stderr.contains("worker_task_refused"),
            "{words:?}: {stdout} {stderr}"
        );
        assert!(
            !stdout.contains(marker),
            "{words:?}: the forged frame executed: {stdout}"
        );
        assert_eq!(
            snapshot(&fx.data),
            before,
            "{words:?}: something was written"
        );
    }
}

/// A precheck request runs on the server with the recorded scope: bad input
/// is a reasoned refusal with the precheck's answer shape, not silence.
#[test]
fn precheck_with_bad_input_is_a_reasoned_refusal() {
    let fx = fixture_for(PROJECT);
    seed(&fx.data, &fx.repo, "worker");
    let scope = wefton::worker_serve::WorkerScope {
        root: fx.data.to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: AGENT.to_owned(),
        role: "worker".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = ["task", "precheck", "--project", PROJECT, "--json"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let (ran, bytes) = wefton::worker_serve::serve_admitted_request_with_stdin(
        &scope,
        &args,
        Some(b"{}".as_slice()),
    );
    assert!(!ran, "{}", String::from_utf8_lossy(&bytes));
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["reason"], "unsupported_schema_version");
}

/// A callback that presents no live nonce learns nothing and runs nothing.
#[test]
fn callback_without_a_live_nonce_is_refused() {
    use std::os::unix::fs::FileTypeExt as _;
    use std::os::unix::net::UnixStream;
    let dir = tempfile::tempdir().unwrap();
    let request = crate::role_boundary_acceptance::spawn_request_for_role(
        dir.path(),
        "worker",
        "agent_7123456789abcdef0123456789abcdef",
        Vec::new(),
    );
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let mount = wefton::app_entry::worker_cli::open_with(&request, &binary)
        .expect("production channel opens");
    let callback = mount.socket.parent().unwrap().join("cb.sock");
    assert!(
        std::fs::symlink_metadata(&callback).is_ok_and(|meta| meta.file_type().is_socket()),
        "no callback socket at {callback:?}"
    );
    let mut socket = UnixStream::connect(&callback).unwrap();
    let bogus = "0".repeat(wefton::worker_cli_wire::NONCE_BYTES * 2);
    wefton::worker_cli_wire::write_frame(&mut socket, bogus.as_bytes()).unwrap();
    let reply =
        wefton::worker_cli_wire::read_frame(&mut socket, wefton::worker_cli_wire::MAX_RESPONSE + 1)
            .unwrap();
    assert_eq!(
        reply.first().copied(),
        Some(wefton::worker_cli_wire::CALLBACK_REFUSED),
        "{reply:?}"
    );
    assert_eq!(reply.len(), 1, "a refusal carries no bytes: {reply:?}");
    drop(mount);
}

#[test]
fn read_only_roles_cannot_write_project_memory() {
    for role in [
        Some("reviewer"),
        Some("researcher"),
        Some("dispatcher"),
        Some("integrator"),
        Some("host"),
        Some("Worker"),
        Some(""),
        None,
    ] {
        let fx = fixture_for(PROJECT);
        seed(&fx.data, &fx.repo, role.unwrap_or("reviewer"));
        let (ok, out) = host(
            &fx.data,
            role,
            &["project", "memory", "add", "forbidden-note"],
        );
        assert!(!ok, "{role:?} wrote project memory: {out}");
        let (ok, list) = host(&fx.data, Some("worker"), &["project", "memory", "list"]);
        assert!(ok, "{list}");
        assert!(!list.contains("forbidden-note"), "{role:?}: {list}");
    }
    for role in ["worker", "engineer"] {
        let fx = fixture_for(PROJECT);
        seed(&fx.data, &fx.repo, role);
        let (ok, out) = host(&fx.data, Some(role), &["project", "memory", "add", "kept"]);
        assert!(ok, "{role}: {out}");
    }
}

const TASK: &str = "task_c323456789abcdef0123456789abcdef";
const OTHER_PROJECT: &str = "project_d323456789abcdef0123456789abcdef";

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// The worker's own task: owned by the seat, open for a report. The seat
/// carries the fields the roster decodes (as in task_close_cli's report
/// fixture); without them the agent is silently off the roster and the
/// report is refused as not permitted. A COMPLETE report on Linux files
/// the seat's commit, so the seat holds a real private worktree on its
/// assigned branch, as a turn leaves it.
fn seed_task(data: &Path, repo: &Path) {
    use std::time::Duration;
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let text = |value: &str| JsonValue::String(value.to_owned());
    let root = data.parent().unwrap();
    git(root, &["clone", "-q", repo.to_str().unwrap(), "wt-worker"]);
    let wt = root.join("wt-worker");
    git(
        &wt,
        &["checkout", "-q", "-b", "wefton/project_c1234567/worker1"],
    );
    let wt = wt.canonicalize().unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: data.join("projects").join(PROJECT),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .update("agents", AGENT, None, &mut |row| {
            row.fields.insert("name".into(), text("worker1"));
            row.fields.insert("runtimePluginId".into(), text("runtime"));
            row.fields.insert("status".into(), text("IDLE"));
            row.fields
                .insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
            row.fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("route")),
                        ("effort".into(), text("route")),
                    ]
                    .into(),
                ),
            );
            row.fields
                .insert("worktree".into(), text(wt.to_str().unwrap()));
            Ok(None)
        })
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("assignee".into(), text(AGENT)),
                    ("state".into(), text("ASSIGNED")),
                    (
                        "checks".into(),
                        JsonValue::Array(vec![text("prior result")]),
                    ),
                    (
                        "runnerEvidence".into(),
                        JsonValue::Object(Default::default()),
                    ),
                ]),
            },
        )
        .unwrap();
}

/// A bound worker that reports (or reads) its own task with
/// `--project` is admitted with the scope's own rights, and only for the
/// scope's own project. The report answers the ready line and files
/// nothing: only the turn's settle files the TASK_REPORT line.
#[test]
fn worker_report_and_show_with_own_project_flag_are_admitted() {
    let words = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
    };
    // The wire gate the helper applies before anything runs.
    for args in [
        words(&["task", "show", TASK, "--project", PROJECT]),
        words(&[
            "task",
            "report",
            TASK,
            "--summary",
            "COMPLETE done",
            "--project",
            PROJECT,
        ]),
    ] {
        assert!(
            wefton::worker_cli_wire::valid_channel_request(&args),
            "the own-project flag is refused: {args:?}"
        );
    }
    assert!(
        !wefton::worker_cli_wire::valid_channel_request(&words(&[
            "task",
            "report",
            TASK,
            "--summary",
            "x",
            "--project",
            "not an id!!",
        ])),
        "a malformed project value must stay refused"
    );
    // Through the production channel server for a verified helper.
    let fx = fixture_for(PROJECT);
    seed(&fx.data, &fx.repo, "worker");
    seed_task(&fx.data, &fx.repo);
    let (ok, shown) = host(
        &fx.data,
        Some("worker"),
        &["task", "show", TASK, "--project", PROJECT],
    );
    assert!(ok, "show with the own-project flag is refused: {shown}");
    assert!(shown.contains(TASK), "{shown}");
    let (ok, out) = host(
        &fx.data,
        Some("worker"),
        &[
            "task",
            "report",
            TASK,
            "--summary",
            "COMPLETE done",
            "--project",
            PROJECT,
        ],
    );
    assert!(ok, "report with the own-project flag is refused: {out}");
    assert!(out.contains("Not filed yet"), "{out}");
    assert!(
        out.contains(&format!("TASK_REPORT {TASK}: COMPLETE done")),
        "{out}"
    );
    assert!(!out.contains("wefton task report"), "{out}");
    let (ok, shown) = host(
        &fx.data,
        Some("worker"),
        &["task", "show", TASK, "--project", PROJECT],
    );
    assert!(
        ok && !shown.contains("COMPLETE done"),
        "the command must file nothing: {shown}"
    );
    // Another project is still refused: no widening.
    for args in [
        ["task", "show", TASK, "--project", OTHER_PROJECT].as_slice(),
        [
            "task",
            "report",
            TASK,
            "--summary",
            "x",
            "--project",
            OTHER_PROJECT,
        ]
        .as_slice(),
    ] {
        let (ok, out) = host(&fx.data, Some("worker"), args);
        assert!(!ok, "a foreign project was admitted: {args:?}: {out}");
    }
}

/// `task show <own> --project <own> --actor <own>` — the
/// shape the guide teaches — is admitted on the worker's wire like
/// report, and only for the bound actor. A foreign actor stays refused.
#[test]
fn worker_show_with_own_project_and_actor_is_admitted() {
    let words = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
    };
    let own = format!("agent:{AGENT}");
    for args in [
        words(&["task", "show", TASK, "--actor", &own]),
        words(&["task", "show", TASK, "--project", PROJECT, "--actor", &own]),
        words(&["task", "show", TASK, "--actor", &own, "--project", PROJECT]),
    ] {
        assert!(
            wefton::worker_cli_wire::valid_channel_request(&args),
            "the taught show shape is refused: {args:?}"
        );
    }
    let fx = fixture_for(PROJECT);
    seed(&fx.data, &fx.repo, "worker");
    seed_task(&fx.data, &fx.repo);
    let show = ["task", "show", TASK, "--project", PROJECT, "--actor", &own];
    let (ok, shown) = host(&fx.data, Some("worker"), &show);
    assert!(ok, "show with own actor is refused: {shown}");
    assert!(shown.contains(TASK), "{shown}");
    let foreign = [
        "task",
        "show",
        TASK,
        "--project",
        PROJECT,
        "--actor",
        "agent:agent_ffff56789abcdef0123456789abcdef",
    ];
    let (ok, out) = host(&fx.data, Some("worker"), &foreign);
    assert!(!ok, "a foreign actor was admitted: {out}");
}

/// The stand-in worker calls the command twice and with
/// --help, then ends with the given line elsewhere. Every call succeeds,
/// every answer carries the same ready line, and the task row never moves:
/// no revision, no hop, no notice. Only the turn's settle files the line.
#[test]
fn worker_report_twice_and_help_file_nothing_and_answer_the_line() {
    let fx = fixture_for(PROJECT);
    seed(&fx.data, &fx.repo, "worker");
    seed_task(&fx.data, &fx.repo);
    let line = format!("TASK_REPORT {TASK}: PARTIAL waiting");
    let report = [
        "task",
        "report",
        TASK,
        "--summary",
        "PARTIAL waiting",
        "--owner-epoch",
        "0",
        "--project",
        PROJECT,
    ];
    for _ in 0..2 {
        let (ok, out) = host(&fx.data, Some("worker"), &report);
        assert!(ok, "the report call is refused: {out}");
        assert!(out.contains("Not filed yet"), "{out}");
        assert!(out.contains(&line), "{out}");
        assert!(!out.contains("wefton task report"), "{out}");
    }
    for help in [
        ["task", "report", "--help"].as_slice(),
        ["task", "report", TASK, "--help"].as_slice(),
    ] {
        let (ok, out) = host(&fx.data, Some("worker"), help);
        assert!(ok, "report --help is refused: {help:?}: {out}");
        assert!(out.contains("TASK_REPORT <task-id>"), "{out}");
        assert!(!out.contains("wefton task report"), "{out}");
    }
    let (ok, shown) = host(
        &fx.data,
        Some("worker"),
        &["task", "show", TASK, "--project", PROJECT],
    );
    assert!(ok, "{shown}");
    let row: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert!(row["reportRevision"].is_null(), "{shown}");
    assert_eq!(row["state"], "ASSIGNED", "{shown}");
}

/// What cannot become the final line is refused by name: a
/// summary without a COMPLETE/PARTIAL head, and checks or artifacts, which
/// ride in the reply text and must never be silently dropped.
#[test]
fn worker_report_refuses_a_summary_that_cannot_be_the_line() {
    let fx = fixture_for(PROJECT);
    seed(&fx.data, &fx.repo, "worker");
    seed_task(&fx.data, &fx.repo);
    for report in [
        ["task", "report", TASK].as_slice(),
        ["task", "report", TASK, "--summary", "hello"].as_slice(),
        [
            "task",
            "report",
            TASK,
            "--summary",
            "PARTIAL x",
            "--check",
            "build",
        ]
        .as_slice(),
    ] {
        let (ok, out) = host(&fx.data, Some("worker"), report);
        assert!(!ok, "an unfilable report was admitted: {report:?}: {out}");
        assert!(!out.is_empty(), "{report:?}");
    }
    let (ok, shown) = host(&fx.data, Some("worker"), &["task", "show", TASK]);
    assert!(ok, "{shown}");
    let row: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert!(row["reportRevision"].is_null(), "{shown}");
}

#[test]
fn overlapping_search_names_are_not_offered() {
    let data = tempfile::tempdir().unwrap();
    let help = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("--help")
        .output()
        .unwrap();
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("mcp")
        .arg("--data-dir")
        .arg(data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
        .unwrap();
    let list = child.wait_with_output().unwrap();
    for out in [help.stdout, list.stdout] {
        let out = String::from_utf8_lossy(&out);
        assert!(
            out.contains("wefton_search") || out.contains("search"),
            "{out}"
        );
        for name in ["wefton_find", "wefton_library_status"] {
            assert!(!out.contains(name), "{name} is still offered: {out}");
        }
    }
}
