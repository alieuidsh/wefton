//! A required check or an elapsed leader lease never leaves work with no way on.

use super::*;

fn sleep_past_one_second_lease() {
    std::thread::sleep(Duration::from_millis(1200));
}

fn acquire(project: &CheckProject, agent: &str) {
    stdout(project.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        agent,
        "--actor",
        "human:operator",
        "--ttl",
        "1",
        "--json",
    ]));
}

#[test]
fn leader_needs_explicit_renew_after_the_lease_runs_out() {
    let project = red_project(true);
    let brief = project.prod.data_dir().join("brief.md");
    fs::write(
        &brief,
        "goal: build\nacceptance: test; inspect\nconstraints: local\n",
    )
    .unwrap();
    let leader = format!("agent:{LEADER}");
    let create = |request: &str| {
        project.cli(&[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            request,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ])
    };
    acquire(&project, LEADER);
    sleep_past_one_second_lease();
    refused(create("after-expiry"), "wefton leader renew");
    stdout(project.cli(&[
        "leader",
        "renew",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        &leader,
        "--json",
    ]));
    let created = create("after-expiry");
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    // A released lead is not taken back by acting.
    stdout(project.cli(&[
        "leader",
        "release",
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--json",
    ]));
    refused(create("after-release"), "not permitted");

    let successor = "agent_0000000000000000000000000000aa0b";
    project.agent(successor, "leader");
    acquire(&project, successor);
    sleep_past_one_second_lease();
    refused(create("after-takeover"), "not permitted");
}

#[test]
fn leader_reacquires_after_expiry_and_cannot_act_after_release_or_takeover() {
    let project = red_project(true);
    let brief = project.prod.data_dir().join("brief.md");
    fs::write(
        &brief,
        "goal: build\nacceptance: test; inspect\nconstraints: local\n",
    )
    .unwrap();
    let leader = format!("agent:{LEADER}");
    let create = |request: &str| {
        project.cli(&[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            request,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ])
    };
    acquire(&project, LEADER);
    sleep_past_one_second_lease();
    refused(create("after-expiry"), "wefton leader renew");
    acquire(&project, LEADER);
    let created = create("after-reacquire");
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    // A released lead is not taken back by acting.
    stdout(project.cli(&[
        "leader",
        "release",
        "--project",
        PROJECT,
        "--actor",
        &leader,
        "--json",
    ]));
    refused(create("after-release"), "not permitted");

    let successor = "agent_0000000000000000000000000000aa0b";
    project.agent(successor, "leader");
    acquire(&project, successor);
    sleep_past_one_second_lease();
    refused(create("after-takeover"), "not permitted");
}

#[test]
fn real_iso_report_over_the_worker_channel_does_not_wait_for_required_checks() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project.task(TASK, "none");
    let before = project.row(TASK);
    let summary = "COMPLETE finished";
    let scope = wefton::worker_serve::WorkerScope {
        root: project.prod.data_dir().to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: WORKER.to_owned(),
        role: "worker".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = ["task", "report", TASK, "--summary", summary]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let (ran, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
    assert!(ran, "{}", String::from_utf8_lossy(&bytes));
    assert!(String::from_utf8_lossy(&bytes).contains(&format!("TASK_REPORT {TASK}: {summary}")));
    assert_eq!(project.row(TASK), before);
    let row = project.row(TASK);
    assert!(
        row["runnerEvidence"].is_null(),
        "the report ran the checks itself: {row}"
    );

    // A runner pass cannot turn the preview into a pending check.
    project
        .run_handler(&["runner", "run", "--once", "--project", PROJECT])
        .unwrap();
    assert!(project.row(TASK)["runnerEvidence"].is_null());
    assert_eq!(
        project.report_through_services(TASK)["runnerEvidence"]["outcome"],
        "passed"
    );
}

/// One worker-channel request, hosted by a process bound as `binding` says.
fn probe_host(data: &Path, binding: &[(&str, &str)], args: &[&str]) -> std::process::Output {
    harness::channel_host::serve(&worker_scope(data), binding, args, None)
}

fn worker_scope(data: &Path) -> wefton::worker_serve::WorkerScope {
    wefton::worker_serve::WorkerScope {
        root: data.to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: WORKER.to_owned(),
        role: "worker".to_owned(),
        task: String::new(),
        turn: String::new(),
    }
}

#[test]
fn a_precheck_keeps_the_key_it_carries_in_its_json() {
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project.task(TASK, "none");
    let scope = worker_scope(project.prod.data_dir());
    // The worker checks the version after merging the command and JSON
    // keys, before starting the sandbox. Require that exact point on all
    // four paths, so an unrelated refusal cannot pass for a valid key.
    let different_version = project.store().get("tasks", TASK).unwrap().unwrap().version + 1;
    let serve = |positional: bool, key: Option<&str>| {
        let mut args = vec!["task", "precheck"];
        args.extend(positional.then_some(TASK));
        args.extend(["--json", "--project", PROJECT]);
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        let mut input = json!({"v": 1, "task": TASK, "version": different_version});
        if let Some(key) = key {
            input["key"] = json!(key);
        }
        let end = std::time::Instant::now() + Duration::from_secs(60);
        let (_, bytes) = wefton::worker_serve::serve_until(
            end,
            &scope,
            &args,
            Some(input.to_string().into_bytes()),
        );
        let answer = String::from_utf8(bytes).unwrap();
        let frame: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(
            frame["reason"], "version_conflict",
            "{positional}: {answer}"
        );
        answer
    };
    for positional in [true, false] {
        let answer = serve(positional, Some("my-own-key"));
        assert!(
            !answer.contains("key_flag_mismatch"),
            "{positional}: {answer}"
        );
        let answer = serve(positional, None);
        assert!(
            !answer.contains("key_flag_mismatch"),
            "{positional}: {answer}"
        );
    }
}

#[test]
fn the_program_has_no_entry_that_serves_a_request_for_a_named_agent() {
    let dir = tempfile::tempdir().unwrap();
    let out = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("__worker-serve-probe")
        .arg("--root")
        .arg(dir.path())
        .args(["--project", PROJECT, "--agent", LEADER, "--role", "leader"])
        .args(["--", "agent-role"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("\"role\""));
}

#[test]
fn real_iso_late_json_precheck_replays_with_original_stdin() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 30, "exit 0\n", true);
    project.task(TASK, "none");
    let scope = worker_scope(project.prod.data_dir());
    let input = json!({"v":1,"task":TASK,"key":"original-key"}).to_string();
    let serve = |end| {
        let (_, bytes) = wefton::worker_serve::serve_until(
            end,
            &scope,
            &["task", "precheck", "--json", "--project", PROJECT].map(str::to_owned),
            Some(input.as_bytes().to_vec()),
        );
        String::from_utf8(bytes).unwrap()
    };
    let late = serve(std::time::Instant::now());
    assert!(
        late.contains("same JSON on stdin") && !late.contains("original-key"),
        "{late}"
    );
    let end = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        assert!(std::time::Instant::now() < end, "precheck never finished");
        std::thread::sleep(Duration::from_millis(100));
        let answer = serve(end);
        if answer.contains("already running since") {
            assert!(answer.contains("same JSON on stdin"), "{answer}");
            continue;
        }
        let result: Value = serde_json::from_str(&answer).unwrap_or_else(|_| panic!("{answer}"));
        assert_eq!(result["replayed"], true, "{result}");
        assert_eq!(result["status"], "passed", "{result}");
        break;
    }
}

#[test]
fn real_iso_a_late_precheck_ends_starts_no_second_time_and_is_found_again() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    // The check's sandbox has no `sleep`: a counted loop takes seconds.
    let slow = "i=0\nwhile [ $i -lt 5000000 ]; do i=$((i+1)); done\n";
    let project = CheckProject::new(&["sh", "./check.sh"], 120, slow, true);
    project.task(TASK, "none");
    let scope = worker_scope(project.prod.data_dir());
    let serve = |key: Option<&str>, seconds| {
        let mut args = vec!["task", "precheck", TASK, "--project", PROJECT];
        args.extend(key.iter().flat_map(|key| ["--key", key]));
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        let end = std::time::Instant::now() + Duration::from_secs(seconds);
        let (ran, bytes) = wefton::worker_serve::serve_until(end, &scope, &args, None);
        (ran, String::from_utf8_lossy(&bytes).into_owned())
    };

    let (ran, late) = serve(None, 1);
    assert!(!ran);
    assert!(
        late.contains("not known yet: the work goes on; run `wefton task precheck"),
        "{late}"
    );
    assert!(!late.contains("nothing was changed"), "{late}");
    let key = late
        .split("--key ")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .unwrap_or_else(|| panic!("no key to copy: {late}"));
    // A positional-less request for the same task must find this run too.
    let (_, duplicate) = wefton::worker_serve::serve_until(
        std::time::Instant::now() + Duration::from_secs(1),
        &scope,
        &["task", "precheck", "--json"].map(str::to_owned),
        Some(json!({"v":1,"task":TASK}).to_string().into_bytes()),
    );
    let duplicate = String::from_utf8_lossy(&duplicate);
    assert!(
        duplicate.contains("already running since") && duplicate.contains(key),
        "{duplicate}"
    );
    let (again, second) = serve(Some(key), 1);
    assert!(
        !again && second.contains("already running since"),
        "{second}"
    );
    assert!(second.contains(key), "{second}");

    let found = (0..90)
        .find_map(|_| {
            std::thread::sleep(Duration::from_secs(1));
            let (_, answer) = serve(Some(key), 60);
            (!answer.contains("already running since")).then_some(answer)
        })
        .expect("the work never ended");
    let found: Value = serde_json::from_str(&found).unwrap_or_else(|_| panic!("{found}"));
    assert_eq!(found["replayed"], true, "{found}");
    assert_eq!(found["status"], "passed", "{found}");
}

#[test]
fn real_iso_spinhost_worker_request_with_200_tools() {
    use crate::harness::spinhost::{CpuSample, ForeignProcesses, SAMPLE_TIME};
    use std::time::Instant;
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    eprintln!(
        "spinhost worker request host: {}",
        std::env::current_exe().unwrap().display()
    );
    let script = r#"exec python3 - <<'PY'
import os
import time

children = []
for _ in range(199):
    pid = os.fork()
    if pid == 0:
        os.close(1)
        os.close(2)
        time.sleep(74)
        os._exit(0)
    children.append(pid)
print("spinhost: 200 tools", flush=True)
os.close(1)
os.close(2)
for pid in children:
    assert pid > 1
    os.waitpid(pid, 0)
PY
"#;
    let project = CheckProject::new(&["sh", "./check.sh"], 105, script, true);
    project.task(TASK, "none");
    let pressure = ForeignProcesses::start();
    let scope = worker_scope(project.prod.data_dir());
    let args = [
        "task",
        "precheck",
        TASK,
        "--project",
        PROJECT,
        "--key",
        "spinhost",
    ]
    .map(str::to_owned);
    let request = std::thread::spawn(move || {
        wefton::worker_serve::serve_until(
            Instant::now() + Duration::from_secs(130),
            &scope,
            &args,
            None,
        )
    });
    let until = Instant::now() + Duration::from_secs(60);
    let active = || {
        fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .take(128)
            .any(|thread| {
                fs::read_to_string(thread.path().join("children")).is_ok_and(|children| {
                    children.split_ascii_whitespace().take(512).any(|pid| {
                        let Ok(group) = fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
                            return false;
                        };
                        let Some(path) = group.trim_end().strip_prefix("0::/") else {
                            return false;
                        };
                        path.rsplit('/')
                            .next()
                            .is_some_and(wefton_isolation_backends::bwrap_launch::is_own_scope)
                            && fs::read_to_string(
                                Path::new("/sys/fs/cgroup").join(path).join("pids.current"),
                            )
                            .ok()
                            .and_then(|text| text.trim().parse::<u32>().ok())
                            .is_some_and(|count| count >= 200)
                    })
                })
            })
    };
    while !active() {
        if request.is_finished() {
            let (_, out) = request.join().unwrap();
            panic!(
                "200-tool check ended before measurement: {}",
                String::from_utf8_lossy(&out)
            );
        }
        assert!(
            Instant::now() < until,
            "200 tools never appeared in the verification scope"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let sample = CpuSample::start(std::process::id());
    std::thread::sleep(SAMPLE_TIME);
    assert!(active(), "the tools must span the entire sample");
    let (rate, _) = sample.finish("worker-request 200 tools");
    let (ok, out) = request.join().unwrap();
    drop(pressure);
    // 2 to 7.3 % were measured on three hosts; before the repair it was
    // 51 %.
    assert!(rate <= 20.0, "{rate:.3}% of a core with 200 tools");
    let out = String::from_utf8_lossy(&out);
    assert!(ok, "{out}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["status"],
        "passed",
        "{out}"
    );
}

/// Every file under `root` with its bytes; lock and journal files of the
/// store are bookkeeping and left out.
/// The index of the audit log is worked out from the log, like the journals of a database.
fn bytes_under(root: &Path, into: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().unwrap().is_dir() {
            if name != "locks" {
                bytes_under(&path, into);
            }
        } else if entry.file_type().unwrap().is_file()
            && name != "audit-index.db"
            && ![".lock", "-wal", "-shm", "-journal"]
                .iter()
                .any(|end| name.ends_with(end))
        {
            into.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
}

#[test]
fn every_short_command_past_its_end_leaves_the_store_and_the_repository_alone() {
    use wefton::channel_permission::{Span, TABLE};
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project.task(TASK, "none");
    let data = project.prod.data_dir();
    let words = |command: &str| -> Vec<String> {
        let retrieval = |body: &str| vec!["retrieval".to_owned(), body.to_owned()];
        let plain = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect();
        match command {
            "task show" => plain(&["task", "show", TASK]),
            "task reply" => plain(&["task", "reply", "turn-missing", "--project", PROJECT]),
            "project memory list" => plain(&["project", "memory", "list"]),
            "project memory add" => plain(&["project", "memory", "add", "--text", "a fact"]),
            "context show" => plain(&["context", "show"]),
            "context show --role" => plain(&["context", "show", "--role", "worker"]),
            "search" => retrieval(r#"{"tool":"search","query":"check"}"#),
            "relations" => retrieval(r#"{"tool":"relations","symbol":"check"}"#),
            "outline" => retrieval(r#"{"tool":"outline","path":"check.sh"}"#),
            "index-status" => retrieval(r#"{"tool":"index-status"}"#),
            "docs-query" => plain(&["docs-query", "check"]),
            "library-status" => plain(&["library-status"]),
            "agent-role" => plain(&["agent-role"]),
            "task ask" => plain(&["task", "ask", "which one?"]),
            "review verdict" => plain(&["review", "verdict", "pass", "--reason", "fine"]),
            "dispatch decide" => plain(&["dispatch", "decide", "--return", "no goal"]),
            other => panic!("a short command without a sample: {other}"),
        }
    };
    let snapshot = || {
        let mut files = std::collections::BTreeMap::new();
        bytes_under(data, &mut files);
        files
    };
    // Opening the store the first time creates it; do that before looking.
    project.row(TASK);
    let turn = wefton_sessions::turn_decision::open(String::new());
    let mut add_writes_in_time = false;
    for row in TABLE.iter().filter(|row| row.span == Span::Short) {
        let mut scope = worker_scope(data);
        scope.role = row.roles[0].to_owned();
        let args = words(row.command);
        let before = snapshot();
        let gate = wefton_foundation::request_gate::Gate::until(std::time::Instant::now());
        gate.run(|| wefton::worker_serve::serve_admitted_request(&scope, &args));
        let after = snapshot();
        let changed: Vec<_> = after
            .iter()
            .filter(|(path, bytes)| before.get(*path) != Some(*bytes))
            .map(|(path, _)| path)
            .chain(before.keys().filter(|path| !after.contains_key(*path)))
            .collect();
        assert!(changed.is_empty(), "{}: {changed:?}", row.command);
        if row.command == "project memory add" {
            let (ran, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
            assert!(ran, "{}", String::from_utf8_lossy(&bytes));
            add_writes_in_time = snapshot() != after;
        }
    }
    assert!(add_writes_in_time, "the comparison sees no write at all");
    assert_eq!(turn.close(), None, "a late decision was kept");
}

#[test]
fn bound_host_serves_worker_precheck_and_report_for_the_recorded_agent() {
    // No sandbox: the missing task refuses at lookup and the report only
    // previews a line, so this runs on every Linux host.
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project.task(TASK, "none");
    let data = project.prod.data_dir();
    let principal = format!("agent:{LEADER}");
    let bound = [
        ("WEFTON_AGENT_ID", LEADER),
        ("WEFTON_AGENT", LEADER),
        ("WEFTON_PRINCIPAL", principal.as_str()),
    ];

    // A precheck past the actor gate answers the same whatever the host
    // is bound to: the missing task is refused as missing, never as a
    // forbidden actor.
    let missing = ["task", "precheck", "task_rv1", "--project", PROJECT];
    let unbound = probe_host(data, &[], &missing);
    let hosted = probe_host(data, &bound, &missing);
    assert_eq!(unbound.status.code(), hosted.status.code());
    assert_eq!(unbound.stdout, hosted.stdout);
    assert!(!hosted.status.success());
    let value: Value = serde_json::from_slice(&hosted.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["reason"], "worker_task_refused");

    // A worker that names another agent is still refused: the recorded
    // worker is WORKER, so --actor LEADER runs nothing.
    let before = project.row(TASK);
    let summary = "COMPLETE finished";
    let forged = probe_host(
        data,
        &bound,
        &[
            "task",
            "report",
            TASK,
            "--summary",
            summary,
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    assert!(!forged.status.success());
    assert_ne!(project.row(TASK)["state"], "REPORTED");

    // The same report for the recorded worker runs under the bound host.
    let reported = probe_host(
        data,
        &bound,
        &["task", "report", TASK, "--summary", summary],
    );
    assert!(
        reported.status.success(),
        "{}",
        String::from_utf8_lossy(&reported.stdout)
    );
    assert!(
        String::from_utf8_lossy(&reported.stdout)
            .contains(&format!("TASK_REPORT {TASK}: {summary}"))
    );
    assert_eq!(project.row(TASK), before);
}

#[test]
fn real_iso_report_over_the_worker_channel_scrubs_secrets_before_the_store() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project.task(TASK, "none");
    let secret = "sk-abcdefghij123456";
    let before = project.row(TASK);
    let summary = format!("COMPLETE finished; deploy key {secret} rotated");
    let scope = wefton::worker_serve::WorkerScope {
        root: project.prod.data_dir().to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: WORKER.to_owned(),
        role: "worker".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = ["task", "report", TASK, "--summary", &summary]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let (ran, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
    assert!(ran, "{}", String::from_utf8_lossy(&bytes));
    let row = project.row(TASK);
    assert_eq!(row, before);
    assert!(String::from_utf8_lossy(&bytes).contains("COMPLETE finished"));
    assert!(
        !row.to_string().contains(secret),
        "the secret was persisted: {row}"
    );
    assert!(
        !String::from_utf8_lossy(&bytes).contains(secret),
        "the secret was answered back"
    );
}

#[test]
fn real_iso_runner_clears_stale_error_without_repeating_optional_check() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "no-such-check-tool\n", true);
    project.task(TASK, "none");
    let first = project.report_through_services(TASK);
    assert_eq!(first["runnerEvidence"]["outcome"], "unavailable", "{first}");

    // Plant the optional-only recovery state with evidence for this revision.
    project
        .store()
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend(fields(json!({
                "requiredCheckNames": [],
                "meta": {"checks": ["configured-check"]},
                "checkRecoveryError": "old failure"
            })));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fs::write(project.work.join("check.sh"), "exit 0\n").unwrap();
    project.runner();
    let again = project.row(TASK);
    assert!(again.get("checkRecoveryError").is_none(), "{again}");
    assert_eq!(again["runnerEvidence"], first["runnerEvidence"]);
}

#[test]
fn real_iso_a_check_that_could_not_run_lets_the_worker_report_again() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "no-such-check-tool\n", true);
    project.task(TASK, "none");
    let row = project.report_through_services(TASK);
    assert_eq!(row["runnerEvidence"]["outcome"], "unavailable");
    project
        .run_handler(&["runner", "run", "--once", "--project", PROJECT])
        .unwrap();
    let notices = project.messages(TASK, "required_check_unavailable");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["to"], LEADER);

    fs::write(project.work.join("check.sh"), "exit 0\n").unwrap();
    let again = project.report_through_services(TASK);
    assert_eq!(again["runnerEvidence"]["outcome"], "passed");
}

#[test]
fn real_iso_a_failed_check_with_nobody_to_send_it_does_not_block_the_next_report() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = red_project(false);
    project.task(TASK, "none");
    project.report_through_services(TASK);
    assert_eq!(project.row(TASK)["requiredCheckReturn"]["sent"], false);
    fs::write(project.work.join("check.sh"), "exit 0\n").unwrap();
    let again = project.report_through_services(TASK);
    assert_eq!(again["runnerEvidence"]["outcome"], "passed");
}

#[test]
fn real_iso_one_return_that_cannot_be_sent_does_not_stop_the_others() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = red_project(false);
    for id in [TASK, TASK_LIMIT] {
        project.task(id, "none");
        project.report_through_services(id);
        assert_eq!(project.row(id)["requiredCheckReturn"]["sent"], false);
    }
    project
        .store()
        .update("tasks", TASK, None, &mut |row| {
            let Some(JsonValue::Object(pending)) = row.fields.get_mut("requiredCheckReturn") else {
                panic!("missing persisted return");
            };
            pending.insert(
                "threadId".into(),
                fixture::text(&"not a thread id ".repeat(20)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    project.agent(LEADER, "leader");
    project
        .run_handler(&["runner", "run", "--once", "--project", PROJECT])
        .unwrap();
    assert_eq!(project.messages(TASK_LIMIT, "rework_request").len(), 1);
    assert!(
        project.row(TASK)["checkRecoveryError"].is_string(),
        "{}",
        project.row(TASK)
    );
}

#[test]
fn real_iso_the_output_of_a_failed_check_is_not_shortened_again() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let script = format!(
        "printf 'first line of the output\\n{}\\nlast line\\n' >&2\nexit 7\n",
        "x".repeat(600)
    );
    let project = CheckProject::new(&["sh", "./check.sh"], 5, &script, true);
    project.task(TASK, "none");
    project.report_through_services(TASK);
    let rework = project.messages(TASK, "rework_request");
    let body = rework[0]["body"]["text"].as_str().unwrap();
    assert!(body.contains("first line of the output"), "{body}");
}

#[test]
fn author_review_wait_from_task_report_tells_leader_once() {
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    let root = project.prod.state_inputs().state.store();
    root.update("projects", PROJECT, None, &mut |row| {
        row.fields.insert(
            "policy".into(),
            json_value(&json!({"review":{"diversity":"require"}})),
        );
        Ok(Some(row.clone()))
    })
    .unwrap();
    stdout(project.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        "human:operator",
        "--ttl",
        "600",
        "--json",
    ]));
    let former = "agent_0000000000000000000000000000abcd";
    project.agent(former, "worker");
    project
        .store()
        .update("agents", former, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), fixture::text("anthropic.claude"));
            row.fields
                .insert("modelId".into(), fixture::text("claude-opus"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    project.task(TASK, "full");
    project
        .store()
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "heldBy".into(),
                JsonValue::Array(vec![fixture::text(former)]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    project.report(TASK);
    let notices = project
        .store()
        .list("messages", &|row| {
            row.id.starts_with(&format!("review-choice:{TASK}:"))
        })
        .unwrap();
    assert_eq!(
        notices.len(),
        1,
        "task={:?}, messages={:?}",
        project.row(TASK),
        project.store().list("messages", &|_| true).unwrap()
    );
    let notice = format!("{:?}", notices[0].fields);
    for text in [
        WORKER,
        former,
        "former holder",
        "review.diversity",
        "--model",
        "--effort",
    ] {
        assert!(notice.contains(text), "missing {text}: {notice}");
    }
    project.report(TASK);
    assert_eq!(
        project
            .store()
            .list("messages", &|row| row
                .id
                .starts_with(&format!("review-choice:{TASK}:")))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn author_leader_without_reviewer_hears_review_wait_once() {
    use wefton_feature_ports::review::ReviewService;
    let project = CheckProject::new(&["sh", "./check.sh"], 5, "exit 0\n", true);
    project
        .store()
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert("role".into(), fixture::text("leader"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    project
        .prod
        .state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                json_value(&json!({"review":{"diversity":"require"}})),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    stdout(project.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        WORKER,
        "--actor",
        "human:operator",
        "--ttl",
        "600",
        "--json",
    ]));
    project.task(TASK, "full");
    project.report(TASK);
    let notices = || {
        project
            .store()
            .list("messages", &|row| {
                row.id.starts_with(&format!("review-choice:{TASK}:"))
            })
            .unwrap()
    };
    assert_eq!(notices().len(), 1);
    project.prod.handles().note_seat_wait(TASK, true).unwrap();
    assert_eq!(notices().len(), 1);
}

#[test]
fn real_iso_worker_preview_retry_after_same_owner_review_fail_changes_nothing() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let project = CheckProject::new(&["sh", "./check.sh"], 300, "exit 0\n", true);
    project.task(TASK_LIMIT, "full");
    let mut scope = worker_scope(project.prod.data_dir());
    scope.turn = format!("{PROJECT}/original");
    let args = [
        "task",
        "report",
        TASK_LIMIT,
        "--summary",
        "PARTIAL waiting",
        "--owner-epoch",
        "0",
    ]
    .map(str::to_owned);
    let preview = || {
        let before = project.row(TASK_LIMIT);
        let (ok, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
        assert!(ok, "{}", String::from_utf8_lossy(&bytes));
        assert!(
            String::from_utf8_lossy(&bytes)
                .contains(&format!("TASK_REPORT {TASK_LIMIT}: PARTIAL waiting"))
        );
        assert_eq!(project.row(TASK_LIMIT), before);
    };
    preview();
    project.report_through_services(TASK_LIMIT);
    assert_eq!(project.review(TASK_LIMIT, "FAIL")["reworkRound"], 1);
    assert_eq!(project.row(TASK_LIMIT)["state"], "IN_PROGRESS");
    preview();
}
