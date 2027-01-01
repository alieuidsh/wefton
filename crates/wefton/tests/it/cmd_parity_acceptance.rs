//! ACCEPTANCE: one handler serves `message`, `wait`, `result`, `resource`,
//! `maintenance`, `runtime-hold` and `project open` on Windows and Linux
//! (`skill` is Linux-only: agents on Windows get no skills folder yet). The installed binary is driven the same way on both systems:
//! the same inputs give the same exit codes, the same JSON fields (pinned in
//! `data/cmd_parity_shapes.txt`, one file for both systems) and the same
//! refusal reasons in text and in `--json`, and a refused call writes nothing.
use super::winlift_route::{ACTOR, ChildResult, Fixture, MODEL, RUNTIME, db_count};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Runs the installed binary with a clean environment and fixture trust.
fn plain(fx: &Fixture, args: &[&str]) -> ChildResult {
    plain_in(&fx.binary, &fx.data_dir, args)
}

fn clean_command(binary: &Path, data_dir: Option<&Path>) -> std::process::Command {
    let mut command = crate::harness::ext::wefton_command_from(binary);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("WEFTON_") {
            command.env_remove(&name);
        }
    }
    command.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
    // Parity shapes must not depend on the machine the test runs on: a
    // project open reports the installed home tool rows, so the child gets
    // an empty fixture home beside the data dir.
    if let Some(data_dir) = data_dir {
        let home = data_dir.parent().unwrap_or(data_dir).join("parity-home");
        std::fs::create_dir_all(&home).ok();
        command.env("HOME", &home);
        command.env("USERPROFILE", &home);
    }
    super::win_verified_endpoints::apply_fixture_trust(&mut command, data_dir);
    command
}

fn plain_in(binary: &Path, data_dir: &Path, args: &[&str]) -> ChildResult {
    let mut command = clean_command(binary, Some(data_dir));
    let started = std::time::Instant::now();
    let output = command
        .args(args)
        .arg("--data-dir")
        .arg(data_dir)
        .output()
        .expect("run the installed binary");
    println!(
        "RAN {} {} in {}ms",
        args.first().unwrap_or(&""),
        args.get(1).unwrap_or(&""),
        started.elapsed().as_millis()
    );
    ChildResult {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn json_line(what: &str, result: &ChildResult) -> Value {
    result
        .stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .unwrap_or_else(|| {
            panic!(
                "{what}: no JSON line (exit {}): stdout={} stderr={}",
                result.status, result.stdout, result.stderr
            )
        })
}

/// Every file under the data root, as sorted (relative path, bytes) pairs.
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                out.push((rel.replace('\\', "/"), bytes));
            }
        }
    }
    out.sort();
    out
}

fn changed(before: &[(String, Vec<u8>)], after: &[(String, Vec<u8>)]) -> Vec<String> {
    let left: BTreeMap<_, _> = before.iter().map(|(k, v)| (k, v)).collect();
    let right: BTreeMap<_, _> = after.iter().map(|(k, v)| (k, v)).collect();
    let mut names: Vec<String> = left
        .keys()
        .chain(right.keys())
        .filter(|name| left.get(*name) != right.get(*name))
        .map(|name| (*name).clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The JSON shape of a value: one `path: type` line per leaf, object keys
/// sorted, arrays folded to their first element. Values that differ by host
/// (paths, ids, times) keep their type only, so two systems agree exactly
/// when their handlers emit the same fields.
fn shape(value: &Value) -> Vec<String> {
    fn walk(value: &Value, path: String, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if map.is_empty() {
                    out.push(format!("{path}: {{}}"));
                }
                for (key, child) in map {
                    walk(child, format!("{path}.{key}"), out);
                }
            }
            Value::Array(items) => match items.first() {
                Some(first) => walk(first, format!("{path}[]"), out),
                None => out.push(format!("{path}: []")),
            },
            Value::Null => out.push(format!("{path}: null")),
            Value::Bool(_) => out.push(format!("{path}: bool")),
            Value::Number(_) => out.push(format!("{path}: number")),
            Value::String(_) => out.push(format!("{path}: string")),
        }
    }
    let mut out = Vec::new();
    walk(value, String::new(), &mut out);
    out
}

fn shapes_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/data/cmd_parity_shapes.txt")
}

/// The shapes one scenario produced, compared with (or, with
/// WEFTON_GOLDEN=record, written to) its block in the shared shapes file.
struct Shapes {
    scenario: &'static str,
    lines: Vec<String>,
}

impl Shapes {
    fn new(scenario: &'static str) -> Self {
        Self {
            scenario,
            lines: Vec::new(),
        }
    }

    fn add(&mut self, step: &str, exit: i32, value: &Value) {
        self.lines.push(format!("{step} exit={exit}"));
        for line in shape(value) {
            self.lines.push(format!("  {line}"));
        }
    }

    fn block(&self) -> String {
        let mut text = format!("## {}\n", self.scenario);
        for line in &self.lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    fn check(self) {
        let path = shapes_path();
        let text = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        let mut blocks = split_blocks(&text);
        let block = self.block();
        if std::env::var("WEFTON_GOLDEN").as_deref() == Ok("record") {
            blocks.insert(self.scenario.to_string(), block);
            std::fs::write(&path, blocks.into_values().collect::<String>()).unwrap();
            return;
        }
        let expected = blocks.get(self.scenario).cloned().unwrap_or_default();
        if let Some(diff) = first_difference(&block, &expected) {
            panic!(
                "{} on {} drifted from {}: {diff}\n-----ACTUAL-----\n{block}",
                self.scenario,
                std::env::consts::OS,
                path.display()
            );
        }
    }
}

fn split_blocks(text: &str) -> BTreeMap<String, String> {
    let mut blocks = BTreeMap::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("## ") {
            if let Some((key, body)) = current.take() {
                blocks.insert(key, body);
            }
            current = Some((name.to_string(), format!("{line}\n")));
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some((key, body)) = current {
        blocks.insert(key, body);
    }
    blocks
}

/// The first line where two texts differ, or None when equal.
fn first_difference(actual: &str, expected: &str) -> Option<String> {
    if actual == expected {
        return None;
    }
    let left: Vec<&str> = actual.lines().collect();
    let right: Vec<&str> = expected.lines().collect();
    let index = (0..left.len().max(right.len()))
        .find(|&i| left.get(i) != right.get(i))
        .unwrap_or(0);
    Some(format!(
        "line {}: actual {:?} expected {:?}",
        index + 1,
        left.get(index),
        right.get(index)
    ))
}

/// A refused call in text and in `--json`: both refuse with the same reason
/// token, print one bilingual error line, and write nothing.
fn refused_both_ways(fx: &Fixture, what: &str, args: &[&str], reason: &str) {
    refused_with(fx, what, args, reason, true);
}

/// [`refused_both_ways`], with the one-bilingual-line check made optional for
/// refusals whose text still differs between the systems (same reason).
fn refused_with(fx: &Fixture, what: &str, args: &[&str], reason: &str, bilingual: bool) {
    for json in [false, true] {
        let mut argv: Vec<&str> = args.to_vec();
        if json && !argv.contains(&"--json") {
            argv.push("--json");
        }
        if !json {
            argv.retain(|arg| *arg != "--json");
        }
        let before = snapshot(&fx.data_dir);
        let result = plain(fx, &argv);
        let after = snapshot(&fx.data_dir);
        println!(
            "REFUSED {what} json={json} exit={} {}{}",
            result.status,
            result.stdout.trim(),
            result.stderr.trim()
        );
        assert_ne!(result.status, 0, "{what} json={json}: refused");
        assert_eq!(
            refusal_reason(&result),
            reason,
            "{what} json={json}: stdout={} stderr={}",
            result.stdout,
            result.stderr
        );
        let line = result
            .stderr
            .lines()
            .chain(result.stdout.lines())
            .find(|line| line.contains("error"))
            .unwrap_or_default()
            .to_string();
        assert!(
            !bilingual || (line.contains(" / ") && line.chars().any(|c| (c as u32) > 0x2E7F)),
            "{what} json={json}: one bilingual line, English first: {line}"
        );
        assert!(
            changed(&before, &after).is_empty(),
            "{what} json={json}: a refused call wrote {:?}",
            changed(&before, &after)
        );
    }
}

fn open_args(fx: &Fixture) -> Vec<String> {
    [
        "project",
        "open",
        "--repo",
        &fx.repo.to_string_lossy(),
        "--name",
        "smoke",
        "--actor",
        ACTOR,
    ]
    .iter()
    .map(|word| word.to_string())
    .collect()
}

fn open(fx: &Fixture) -> Value {
    let args = open_args(fx);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = plain(fx, &args);
    assert_eq!(
        result.status, 0,
        "project open: {} {}",
        result.stdout, result.stderr
    );
    let value = json_line("project open", &result);
    // Spawns queue work, which would otherwise start a detached runner
    // that outlives the fixture and pollutes later refused-call snapshots.
    fx.quiet_runner(value["id"].as_str().expect("project id"));
    value
}

fn opened(fx: &Fixture) -> String {
    open(fx)["id"].as_str().expect("project id").to_string()
}

fn wait_for_index(fx: &Fixture, project: &str) {
    #[cfg(target_os = "linux")]
    {
        use std::time::{Duration, Instant};
        use wefton_code_index::generations::RepoIndexPaths;
        use wefton_code_index::lock_lease::{RepoLock, read_last_build_status};

        // Wait for the builder before attributing file changes to the command under test.
        let paths = RepoIndexPaths::new(&fx.data_dir, project).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            // Opening a small project waits for its index itself, and leaves an
            // index alone that already stands at the main branch.
            if read_last_build_status(&paths).is_some() && !RepoLock::is_locked(&paths) {
                return;
            }
            assert!(Instant::now() < deadline, "background index did not finish");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fx, project);
    }
}

fn spawn_args<'a>(project: &'a str, role: &'a str, name: &'a str, actor: &'a str) -> Vec<&'a str> {
    vec![
        "agent",
        "spawn",
        "--project",
        project,
        "--role",
        role,
        "--name",
        name,
        "--task-title",
        "smoke",
        "--task-text",
        "fixture",
        "--actor",
        actor,
    ]
}

/// A project with a READY runtime, a model policy (worker effort `high`)
/// and a leader, ready for worker spawns.
fn spawn_ready(fx: &Fixture) -> (String, String) {
    let project = opened(fx);
    fx.seed_choice();
    let mut args = spawn_args(&project, "leader", "leader", ACTOR);
    args.extend(["--runtime", RUNTIME, "--model", MODEL, "--effort", "high"]);
    let leader = plain(fx, &args);
    assert_eq!(
        leader.status, 0,
        "leader spawn: {} {}",
        leader.stdout, leader.stderr
    );
    assert!(
        !leader.stderr.contains("started the runner"),
        "parity fixture must keep runner auto-start disabled: {}",
        leader.stderr
    );
    let leader = json_line("leader spawn", &leader)["agentId"]
        .as_str()
        .expect("leader id")
        .to_string();
    (project, leader)
}

/// A worker spawn sent by the leader (named with `--from`, so a slow host
/// cannot outlive the leader's lease between the two spawns).
fn spawn_worker(fx: &Fixture, project: &str, leader: &str, name: &str) -> Value {
    let mut args = spawn_args(project, "worker", name, ACTOR);
    args.extend(["--runtime", RUNTIME, "--from", leader]);
    let result = plain(fx, &args);
    assert_eq!(
        result.status, 0,
        "worker spawn: {} {}",
        result.stdout, result.stderr
    );
    json_line("worker spawn", &result)
}

fn db_agent_field(data_dir: &Path, agent: &str, field: &str) -> serde_json::Value {
    let mut dbs = vec![data_dir.join("wefton.db")];
    if let Ok(projects) = std::fs::read_dir(data_dir.join("projects")) {
        for entry in projects.flatten() {
            dbs.push(entry.path().join("wefton.db"));
        }
    }
    for db in dbs.iter().filter(|db| db.is_file()) {
        let conn = rusqlite::Connection::open(db).unwrap();
        let body: Option<String> = conn
            .query_row(
                "SELECT body FROM records WHERE collection='agents' AND id=?1",
                rusqlite::params![agent],
                |row| row.get(0),
            )
            .ok();
        if let Some(body) = body {
            let value: serde_json::Value = serde_json::from_str(&body).unwrap();
            return value.get(field).cloned().unwrap_or(serde_json::Value::Null);
        }
    }
    panic!("agent {agent} not stored");
}

/// The reason token of a refused call: the `(reason=...)` suffix of the error
/// line, or the `reason` detail of a JSON error.
fn refusal_reason(result: &ChildResult) -> String {
    let text = format!(
        "{}
{}",
        result.stdout, result.stderr
    );
    for line in text.lines().map(str::trim) {
        if line.starts_with('{')
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(line)
        {
            let error = &value["error"];
            for reason in [&error["details"]["reason"], &error["reason"]] {
                if let Some(reason) = reason.as_str() {
                    return reason.to_string();
                }
            }
        }
    }
    let Some(start) = text.rfind("(reason=").map(|at| at + "(reason=".len()) else {
        return String::new();
    };
    let end = text[start..].find(')').map_or(text.len(), |at| start + at);
    text[start..end].to_string()
}

fn wait(fx: &Fixture, project: &str, since: Option<&str>) -> (ChildResult, Value) {
    wait_as(fx, project, ACTOR, None, since)
}

fn wait_as(
    fx: &Fixture,
    project: &str,
    actor: &str,
    agent: Option<&str>,
    since: Option<&str>,
) -> (ChildResult, Value) {
    let mut args = vec![
        "wait",
        "--project",
        project,
        "--actor",
        actor,
        "--for",
        "message",
        "--timeout",
        "1",
        "--json",
    ];
    if let Some(agent) = agent {
        args.extend(["--agent", agent]);
    }
    if let Some(cursor) = since {
        args.extend(["--since", cursor]);
    }
    let result = plain(fx, &args);
    let value = json_line("wait", &result);
    (result, value)
}

#[test]
fn message_wait_result_and_resource_match() {
    let fx = Fixture::new(true);
    let (project, leader) = spawn_ready(&fx);
    let mut shapes = Shapes::new("message wait result resource");

    // A quiet cursor times out with exit 3 and is not advanced.
    let (quiet, first) = wait(&fx, &project, None);
    println!("QUIET {} {}", quiet.status, quiet.stdout.trim());
    let mut cursor = first["cursor"].as_str().expect("cursor").to_string();
    if quiet.status == 0 {
        // Notices left by the leader spawn come first; read them once.
        let (again, value) = wait(&fx, &project, Some(&cursor));
        cursor = value["cursor"].as_str().unwrap().to_string();
        assert_eq!(again.status, 3, "{}", again.stdout);
    }
    let (quiet, value) = wait(&fx, &project, Some(&cursor));
    assert_eq!(quiet.status, 3, "{} {}", quiet.stdout, quiet.stderr);
    assert_eq!(value["timeout"], true);
    assert_eq!(
        value["cursor"],
        cursor.as_str(),
        "a quiet wait keeps its cursor"
    );
    shapes.add("wait quiet", quiet.status, &value);

    // The leader's own outbound task text does not wake the leader.
    let spawned = spawn_worker(&fx, &project, &leader, "worker");
    let worker = spawned["agentId"].as_str().expect("worker id").to_string();
    let worker_actor = format!("agent:{worker}");
    // Both readers start from the same cursor. Keep both real one-second
    // timeouts and join before changing the sender of the letter.
    let ((own, value), private_wait) = std::thread::scope(|scope| {
        let private =
            scope.spawn(|| wait_as(&fx, &project, &worker_actor, Some(&worker), Some(&cursor)));
        (wait(&fx, &project, Some(&cursor)), private.join().unwrap())
    });
    println!("OWN {} {}", own.status, own.stdout.trim());
    assert_eq!(own.status, 3, "{} {}", own.stdout, own.stderr);
    assert_eq!(value["timeout"], true);
    // The unstarted request changes the open-work digest, but none
    // of the three event positions may move for the leader's own send.
    use wefton_messages::wait_events::{cursor_open_hash, parse_wait_cursor};
    let positions = parse_wait_cursor(Some(&cursor)).unwrap();
    assert_eq!(
        parse_wait_cursor(value["cursor"].as_str()).unwrap(),
        positions
    );
    assert_ne!(
        cursor_open_hash(value["cursor"].as_str()),
        cursor_open_hash(Some(&cursor))
    );
    assert!(
        value["open"].as_array().unwrap().iter().any(|item| {
            item["kind"] == "request"
                && item["next"]
                    .as_str()
                    .is_some_and(|next| next.starts_with("wefton runner start "))
        }),
        "{value}"
    );
    // The sender is the office. Its letter cannot be replayed through
    // wait by the recipient. An ordinary letter to the same worker wakes it.
    let (private, value) = private_wait;
    assert_eq!(private.status, 3, "{value}");
    assert_eq!(
        parse_wait_cursor(value["cursor"].as_str()).unwrap(),
        positions
    );
    assert!(value["open"].as_array().is_none_or(Vec::is_empty));
    assert!(value["events"].as_array().is_none_or(Vec::is_empty));
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fx.data_dir.join("projects").join(&project),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let letters = store.list_page("messages", "", 128).unwrap();
    let letter = letters
        .iter()
        .find(|m| m.fields.get("to") == Some(&JsonValue::String(worker.clone())))
        .unwrap();
    store
        .update("messages", &letter.id, Some(letter.version), &mut |row| {
            row.fields
                .insert("from".into(), JsonValue::String("human:operator".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let (got, value) = wait_as(&fx, &project, &worker_actor, Some(&worker), Some(&cursor));
    println!("GOT {} {}", got.status, got.stdout.trim());
    assert_eq!(got.status, 0, "{} {}", got.stdout, got.stderr);
    assert_eq!(value["timeout"], false);
    let events = value["events"].as_array().expect("events");
    assert_eq!(
        events.iter().filter(|e| e["kind"] == "message").count(),
        1,
        "{value}"
    );
    let next = value["cursor"].as_str().unwrap().to_string();
    assert_ne!(next, cursor, "the cursor advances past the message");
    shapes.add("wait message", got.status, &value);
    let (after, value) = wait_as(&fx, &project, &worker_actor, Some(&worker), Some(&next));
    assert_eq!(after.status, 3, "{}", after.stdout);
    assert_eq!(value["cursor"], next.as_str());
    assert!(value["events"].as_array().is_none_or(Vec::is_empty));

    // Absent cases refuse bilingually and create nothing.
    refused_both_ways(
        &fx,
        "wait on an unknown project",
        &[
            "wait",
            "--project",
            "project_00000000000000000000000000000000",
            "--actor",
            ACTOR,
            "--timeout",
            "1",
        ],
        "project_not_found",
    );
    refused_both_ways(
        &fx,
        "wait on a bad cursor",
        &[
            "wait",
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--since",
            "not-a-cursor",
            "--timeout",
            "1",
        ],
        "wait_cursor_invalid",
    );
    refused_both_ways(
        &fx,
        "withdraw an unknown message",
        &[
            "message",
            "withdraw",
            "msg_00000000000000000000000000000000",
            "--actor",
            ACTOR,
        ],
        "message_not_found",
    );
    refused_both_ways(
        &fx,
        "result ack",
        &[
            "result",
            "ack",
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--result",
            "res_1",
            "--disposition",
            "reviewed",
            "--reason",
            "done",
        ],
        "feature_not_in_this_release",
    );
    // `resource` takes no data root and no `--json`: one text refusal.
    let output = clean_command(&fx.binary, Some(&fx.data_dir))
        .args(["resource", "require", "windows-build"])
        .output()
        .expect("run resource require");
    let resource = ChildResult {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    println!("RESOURCE {} {}", resource.status, resource.stderr.trim());
    assert_ne!(resource.status, 0);
    assert_eq!(refusal_reason(&resource), "feature_not_in_this_release");
    assert_eq!(db_count(&fx.data_dir, "messages"), 2);
    shapes.check();
}

/// The data root's own state ports (store plus audit log), as the CLI opens
/// them, with the audit relay the CLI runs before a hold change.
fn data_state(data_dir: &Path) -> wefton_storage::st_store::StorageStatePorts {
    use std::time::Duration;
    let path = data_dir.canonicalize().unwrap();
    wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: path.join("audit.log"),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: 5_000_000,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&path).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&path, vec![]).unwrap()),
    )
}

fn relay(
    state: &wefton_storage::st_store::StorageStatePorts,
    data_dir: &Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::time::Duration;
    let mut budget = wefton_state_ports::audit::AuditRelayBudget {
        max_clear_attempts: 10,
        max_rows: 10,
        max_steps: 100,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    wefton_state_ports::audit::relay_audit_obligations(
        state,
        &data_dir
            .canonicalize()
            .unwrap()
            .join("locks/audit-obligations.lock"),
        None,
        &wefton_foundation::redact::held_value_registry(),
        &mut budget,
        &|| Duration::ZERO,
    )
}

fn seed_hold(data_dir: &Path, pool: &str) {
    use wefton_state_ports::store::StatePorts;
    let state = data_state(data_dir);
    let hold = wefton_usage::runtime_holds::RuntimeHold {
        key: wefton_usage::runtime_holds::HoldKey::new(pool, "default").unwrap(),
        set_at: 10,
        reason: "provider limit".into(),
        kind: wefton_usage::runtime_holds::HoldKind::Quota { reset_at: None },
        notice_sent: false,
    };
    let mut flush = || relay(&state, data_dir);
    assert!(wefton_usage::runtime_holds::set(state.store(), hold, "system", &mut flush).unwrap());
    relay(&state, data_dir).unwrap();
}

fn hold_present(data_dir: &Path, pool: &str) -> bool {
    use wefton_state_ports::store::StatePorts;
    let state = data_state(data_dir);
    let key = wefton_usage::runtime_holds::HoldKey::new(pool, "default").unwrap();
    let mut flush = || relay(&state, data_dir);
    wefton_usage::runtime_holds::load(state.store(), &key, 11, &mut flush)
        .unwrap()
        .is_some()
}

#[test]
fn maintenance_and_runtime_hold_match() {
    let fx = Fixture::new(true);
    let project = opened(&fx);
    wait_for_index(&fx, &project);
    let mut shapes = Shapes::new("maintenance runtime-hold");

    // A dry run reports and changes nothing.
    let before = snapshot(&fx.data_dir);
    let dry = plain(
        &fx,
        &["maintenance", "--dry-run", "--actor", ACTOR, "--json"],
    );
    let after = snapshot(&fx.data_dir);
    println!(
        "DRY {} {} {}",
        dry.status,
        dry.stdout.trim(),
        dry.stderr.trim()
    );
    assert_eq!(dry.status, 0, "{} {}", dry.stdout, dry.stderr);
    assert!(
        changed(&before, &after).is_empty(),
        "dry run wrote {:?}",
        changed(&before, &after)
    );
    shapes.add(
        "maintenance dry-run",
        dry.status,
        &json_line("dry run", &dry),
    );

    // Two due checks at once: one pass runs, the other skips.
    let args = [
        "maintenance",
        "--if-due",
        "--project",
        &project,
        "--actor",
        ACTOR,
        "--json",
    ];
    let (binary, data) = (fx.binary.clone(), fx.data_dir.clone());
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let (binary, data) = (binary.clone(), data.clone());
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            std::thread::spawn(move || {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                plain_in(&binary, &data, &args)
            })
        })
        .collect();
    let mut outcomes = Vec::new();
    for handle in handles {
        let result = handle.join().unwrap();
        println!(
            "IFDUE {} {} {}",
            result.status,
            result.stdout.trim(),
            result.stderr.trim()
        );
        assert_eq!(result.status, 0, "{} {}", result.stdout, result.stderr);
        let first = result
            .stdout
            .lines()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .expect("if-due outcome");
        outcomes.push((
            first["outcome"].as_str().unwrap_or_default().to_string(),
            first,
        ));
    }
    outcomes.sort_by(|left, right| left.0.cmp(&right.0));
    let names: Vec<&str> = outcomes.iter().map(|(name, _)| name.as_str()).collect();
    println!("IFDUE outcomes {names:?}");
    // The second check either waits for the lock and finds the pass done
    // (`not_due`) or sees it still held (`already_running`): a skip either way.
    assert!(
        matches!(names.as_slice(), ["already_running" | "not_due", "ran"]),
        "one pass runs, the other skips: {names:?}"
    );
    shapes.add("maintenance if-due ran", 0, &outcomes[1].1);
    let skip = &outcomes[0].1;
    assert!(skip["message"].is_string() && skip["message_zh_tw"].is_string());

    // A held pool is cleared only by a human; refusals leave it held.
    seed_hold(&fx.data_dir, RUNTIME);
    let flush = plain(
        &fx,
        &[
            "runtime-hold",
            "clear",
            "--pool",
            "other.pool",
            "--actor",
            ACTOR,
        ],
    );
    assert_eq!(flush.status, 0, "{} {}", flush.stdout, flush.stderr);
    for (who, reason) in [
        ("agent:worker-1", "leader_required"),
        ("nobody", "leader_required"),
    ] {
        refused_both_ways(
            &fx,
            &format!("runtime-hold clear by {who}"),
            &["runtime-hold", "clear", "--pool", RUNTIME, "--actor", who],
            reason,
        );
        assert!(
            hold_present(&fx.data_dir, RUNTIME),
            "{who}: pool stays held"
        );
    }
    let cleared = plain(
        &fx,
        &["runtime-hold", "clear", "--pool", RUNTIME, "--actor", ACTOR],
    );
    assert_eq!(cleared.status, 0, "{} {}", cleared.stdout, cleared.stderr);
    let value = json_line("clear", &cleared);
    assert_eq!(value["cleared"], true);
    assert!(!hold_present(&fx.data_dir, RUNTIME));
    shapes.add("runtime-hold clear", cleared.status, &value);
    shapes.check();
}

#[test]
fn project_open_and_skill_route_match() {
    let fx = Fixture::new(true);
    // Compare the same network policy on both systems. Offline projects
    // also report a notice, covered by the project reuse test.
    #[cfg(target_os = "linux")]
    {
        let path = fx.data_dir.join("sandbox.json");
        let mut sandbox: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(sandbox["network"], "none");
        sandbox["network"] = "full".into();
        std::fs::write(path, serde_json::to_vec(&sandbox).unwrap()).unwrap();
    }
    let repo = fx.repo.clone();
    let mut shapes = Shapes::new("project open skill route");
    let first = open(&fx);
    let project = first["id"].as_str().unwrap().to_string();
    wait_for_index(&fx, &project);
    // Paths are shown as typed on this system (no Windows `\\?\` prefix).
    for field in ["path", "evidenceDir"] {
        let shown = first[field].as_str().unwrap_or_default();
        assert!(
            Path::new(shown).is_absolute() && !shown.starts_with(r"\\?\"),
            "{field}: {shown}"
        );
    }
    shapes.add("project open", 0, &first);
    let second = open(&fx);
    wait_for_index(&fx, &project);
    assert_eq!(second["reused"], true);
    for field in ["id", "name", "repo", "requiredChecks"] {
        assert_eq!(
            second[field], first[field],
            "second open reads back {field}"
        );
    }
    shapes.add("project open again", 0, &second);
    let json = plain(
        &fx,
        &[
            "project",
            "open",
            "--repo",
            &repo.to_string_lossy(),
            "--name",
            "smoke",
            "--actor",
            ACTOR,
            "--json",
        ],
    );
    println!(
        "OPENJSON {} {} {}",
        json.status,
        json.stdout.trim(),
        json.stderr.trim()
    );
    assert_eq!(json.status, 0, "{} {}", json.stdout, json.stderr);
    assert_eq!(shape(&json_line("open --json", &json)), shape(&second));
    wait_for_index(&fx, &project);

    // A missing data root refuses and creates nothing.
    let missing = fx.data_dir.parent().unwrap().join("missing-root");
    let repo_text = repo.to_string_lossy().into_owned();
    for flag in [None, Some("--json")] {
        let mut args = vec![
            "project", "open", "--repo", &repo_text, "--name", "smoke", "--actor", ACTOR,
        ];
        args.extend(flag);
        let result = plain_in(&fx.binary, &missing, &args);
        println!(
            "MISSING {} {} {}",
            result.status,
            result.stdout.trim(),
            result.stderr.trim()
        );
        assert_ne!(result.status, 0);
        assert_eq!(
            refusal_reason(&result),
            "data_dir_missing",
            "{}",
            result.stderr
        );
        assert!(!missing.exists(), "the missing root is still absent");
    }

    // Agents on Windows get no skills folder yet, so `skill` is not
    // registered there: both calls are an unknown command and write nothing.
    let route_args = [
        "skill",
        "route",
        "--project",
        project.as_str(),
        "--task",
        "fix a failing unit test",
    ];
    let unknown_args = [
        "skill",
        "route",
        "--project",
        "project_00000000000000000000000000000000",
        "--task",
        "fix a failing unit test",
    ];
    if cfg!(windows) {
        for args in [&route_args, &unknown_args] {
            let before = snapshot(&fx.data_dir);
            let result = plain(&fx, args);
            println!("ROUTE {} {}", result.status, result.stderr.trim());
            assert_eq!(result.status, 2, "{}", result.stderr);
            assert!(
                result.stderr.contains("unknown command"),
                "{}",
                result.stderr
            );
            assert!(changed(&before, &snapshot(&fx.data_dir)).is_empty());
        }
    } else {
        let route = plain(&fx, &route_args);
        println!(
            "ROUTE {} {} {}",
            route.status,
            route.stdout.trim(),
            route.stderr.trim()
        );
        assert_eq!(route.status, 0, "{} {}", route.stdout, route.stderr);
        refused_both_ways(
            &fx,
            "skill route on an unknown project",
            &unknown_args,
            "project_not_found",
        );
    }
    shapes.check();
}

/// The drift check itself: a handler that adds, drops or retypes one field
/// on one system no longer matches the shared shapes.
#[test]
fn a_drifted_handler_output_fails_the_shared_shapes() {
    let linux = serde_json::json!({"id": "p1", "reused": false, "checksSource": "none"});
    let mut shapes = Shapes::new("drift");
    shapes.add("open", 0, &linux);
    let expected = shapes.block();
    for drifted in [
        serde_json::json!({"id": "p1", "reused": false}),
        serde_json::json!({"id": "p1", "reused": "no", "checksSource": "none"}),
        serde_json::json!({"id": "p1", "reused": false, "checksSource": "none", "extra": 1}),
    ] {
        let mut other = Shapes::new("drift");
        other.add("open", 0, &drifted);
        assert!(
            first_difference(&other.block(), &expected).is_some(),
            "{drifted}"
        );
    }
    let mut same = Shapes::new("drift");
    same.add(
        "open",
        0,
        &serde_json::json!({"id": "C:\\x", "reused": true, "checksSource": "file"}),
    );
    assert_eq!(first_difference(&same.block(), &expected), None);
}

/// Spawn without `--effort` stores the same default effort on both systems
/// (the model policy's worker effort), and a bad effort, a bad actor and an
/// unknown runtime are refused with the same reason on both, with no new
/// agent or run and the stored effort unchanged.
#[test]
fn default_effort_and_spawn_refusals_match() {
    let fx = Fixture::new(true);
    let (project, leader) = spawn_ready(&fx);
    let mut shapes = Shapes::new("agent spawn effort");
    let spawned = spawn_worker(&fx, &project, &leader, "defaulted");
    let agent = spawned["agentId"].as_str().expect("agent id").to_string();
    assert_eq!(spawned["effort"], "high");
    assert_eq!(spawned["source"]["effort"], "policy");
    assert_eq!(db_agent_field(&fx.data_dir, &agent, "effort"), "high");
    shapes.add("agent spawn default effort", 0, &spawned);

    for (case, actor, extra, reason) in [
        (
            "bad effort",
            ACTOR,
            &["--runtime", RUNTIME, "--effort", "no-such-effort"][..],
            "effort_not_in_model",
        ),
        (
            "bad actor",
            "nobody",
            &["--runtime", RUNTIME][..],
            "sender_unresolved",
        ),
        (
            "unknown runtime",
            ACTOR,
            &["--runtime", "acme.none"][..],
            "runtime_not_ready",
        ),
    ] {
        let mut args = spawn_args(&project, "worker", "refused", actor);
        args.extend(extra);
        args.extend(["--from", &leader]);
        let (agents, runs) = (
            db_count(&fx.data_dir, "agents"),
            db_count(&fx.data_dir, "runs"),
        );
        // Windows spawn does not run the launch check yet; the other launch
        // refusal messages remain English-only there.
        refused_with(
            &fx,
            case,
            &args,
            reason,
            cfg!(not(windows)) || case == "bad actor",
        );
        assert_eq!(db_count(&fx.data_dir, "agents"), agents, "{case}: no agent");
        assert_eq!(db_count(&fx.data_dir, "runs"), runs, "{case}: no launch");
        assert_eq!(db_agent_field(&fx.data_dir, &agent, "effort"), "high");
    }
    shapes.check();
}

fn completed_passes(data_dir: &Path, project: &str) -> usize {
    use wefton_state_ports::audit::AuditPort;
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data_dir.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    log.read_since(0, &mut |_| {})
        .unwrap()
        .iter()
        .filter(|record| record.action == "maintenance.pass")
        .filter(|record| format!("{:?}", record.scope).contains(project))
        .count()
}

fn if_due_outcome(fx: &Fixture, project: &str) -> String {
    let result = plain(
        fx,
        &[
            "maintenance",
            "--if-due",
            "--project",
            project,
            "--actor",
            ACTOR,
            "--json",
        ],
    );
    assert_eq!(result.status, 0, "{} {}", result.stdout, result.stderr);
    let first = result
        .stdout
        .lines()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .expect("if-due outcome");
    first["outcome"].as_str().unwrap_or_default().to_string()
}

#[test]
fn plain_command_keeps_runner_auto_start_disabled() {
    let command = clean_command(Path::new("wefton"), None);
    assert_eq!(
        command.get_envs().find_map(|(key, value)| {
            (key == crate::harness::ext::RUNNER_AUTO_START_ENV).then(|| value.map(|v| v.to_owned()))
        }),
        Some(Some(std::ffi::OsString::from("0"))),
        "stripping ambient WEFTON_* must keep runner auto-start forced off"
    );
}

/// A due pass killed mid-run leaves its claim retryable and nothing
/// half-applied: the next due check runs the pass (or, when the kill came
/// after the pass finished, reports it done), never "already running", and
/// exactly one completed pass is recorded.
#[test]
fn a_due_pass_killed_mid_run_is_retried_once() {
    let fx = Fixture::new(true);
    let project = opened(&fx);
    let mut child = clean_command(&fx.binary, Some(&fx.data_dir))
        .args([
            "maintenance",
            "--if-due",
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--json",
            "--data-dir",
        ])
        .arg(&fx.data_dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start the due pass");
    // The pass takes the data root's maintenance lock when it starts; kill
    // the process as soon as that lock appears.
    let lock = fx.data_dir.join("maintenance.lock");
    let started = std::time::Instant::now();
    let mut lock_seen = false;
    while started.elapsed() < std::time::Duration::from_secs(60) {
        if lock.exists() {
            lock_seen = true;
            break;
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::yield_now();
    }
    let _ = child.kill();
    let status = child.wait().expect("reap the killed pass");
    println!("KILLED lock_seen={lock_seen} status={status:?}");
    let before = completed_passes(&fx.data_dir, &project);
    assert!(before <= 1, "at most the one pass completed: {before}");
    let rerun = if_due_outcome(&fx, &project);
    println!("RERUN {rerun} passes_before={before}");
    assert_ne!(rerun, "already_running", "the killed claim is retryable");
    if before == 0 {
        assert_eq!(rerun, "ran", "the rerun applies the pass");
    } else {
        assert_eq!(rerun, "not_due", "a finished pass is not applied twice");
    }
    assert_eq!(completed_passes(&fx.data_dir, &project), 1);
    assert_eq!(if_due_outcome(&fx, &project), "not_due");
    assert_eq!(completed_passes(&fx.data_dir, &project), 1);
}
