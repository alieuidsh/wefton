//! ACCEPTANCE: brief scope and task return
//!
//! (a) At every report wefton compares the changed files with the brief
//! entries and names the files outside in three places: the leader's
//! answer, the review request and `task show`. A line, not a refusal.
//! (b) `task return <id> --reason <text>` sends reported work back to its
//! worker without a review, counted as a leader-return round of its own;
//! the worker gets the remark like a finding and re-reports.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use crate::harness::{
    Prod,
    ext::{CliOutput, run_wefton},
    git_repo,
    review_loop::{self as fixture},
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_state_files::parse_json_text;

const PROJECT: &str = fixture::PROJECT;
const LEADER: &str = fixture::LEADER;
const WORKER: &str = fixture::AUTHOR;
const REVIEWER: &str = fixture::REVIEWER;
const T1: &str = fixture::TASK;
const T2: &str = fixture::TASK_NOPAIR;
const HUMAN: &str = "human:operator";

fn value_of(value: &Value) -> JsonValue {
    parse_json_text(&value.to_string()).unwrap()
}

fn insert(store: &dyn StorePort, collection: &str, id: &str, value: Value) {
    let JsonValue::Object(fields) = value_of(&value) else {
        panic!("expected a JSON object");
    };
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

fn git(worktree: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(worktree)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_EDITOR", "true")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        worktree.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn commit_all(worktree: &Path, message: &str) {
    git(worktree, &["add", "-A"]);
    git(
        worktree,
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
            message,
        ],
    );
}

/// Split a printed `wefton ...` command into words (the printer quotes with
/// POSIX single quotes). Drops the `--data-dir` pair: `run_wefton` adds it.
fn split_printed(line: &str) -> Vec<String> {
    let command = line
        .strip_prefix("next: wefton ")
        .or_else(|| line.strip_prefix("also: wefton "))
        .unwrap_or_else(|| panic!("not a printed next command: {line}"));
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = command.chars();
    while let Some(char) = chars.next() {
        if quoted {
            if char == '\'' {
                quoted = false;
            } else {
                current.push(char);
            }
        } else if char == '\'' {
            quoted = true;
        } else if char == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if char == ' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else {
            current.push(char);
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    let mut out = Vec::new();
    let mut skip_data_dir = false;
    for word in words.drain(..) {
        if skip_data_dir {
            skip_data_dir = false;
            continue;
        }
        if word == "--data-dir" {
            skip_data_dir = true;
            continue;
        }
        out.push(word);
    }
    out
}

fn show(output: &CliOutput) -> String {
    format!(
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

struct Rig {
    prod: Prod,
    seat: PathBuf,
    seat2: PathBuf,
}

impl Rig {
    fn run(&self, args: &[String]) -> CliOutput {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_wefton(self.prod.data_dir(), &refs)
    }

    fn run_str(&self, args: &[&str]) -> CliOutput {
        run_wefton(self.prod.data_dir(), args)
    }

    fn lines(output: &CliOutput) -> (Vec<String>, Vec<String>) {
        let stderr = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let mut next = Vec::new();
        let mut also = Vec::new();
        for line in stderr.lines() {
            let line = line.trim();
            if line.starts_with("next: wefton ") {
                next.push(line.to_string());
            } else if line.starts_with("also: wefton ") {
                also.push(line.to_string());
            }
        }
        (next, also)
    }

    fn bootstrap(&self, args: &[&str]) -> (CliOutput, Vec<String>, Vec<String>) {
        let out = self.run_str(args);
        assert!(out.status.success(), "bootstrap {args:?}: {}", show(&out));
        let (next, also) = Self::lines(&out);
        (out, next, also)
    }

    fn follow(&self, lines: &[String], index: usize) -> (CliOutput, Vec<String>, Vec<String>) {
        let words = split_printed(&lines[index]);
        let out = self.run(&words);
        assert!(out.status.success(), "chained {words:?}: {}", show(&out));
        let (next, also) = Self::lines(&out);
        (out, next, also)
    }

    fn report_with_summary(
        &self,
        lines: &[String],
        index: usize,
        summary: &str,
    ) -> (CliOutput, Vec<String>, Vec<String>) {
        let mut words = split_printed(&lines[index]);
        assert_eq!(&words[0..2], &["task".to_string(), "report".to_string()]);
        let at = words
            .iter()
            .position(|word| word == "--summary")
            .expect("the printed report line carries --summary");
        words[at + 1] = summary.to_string();
        let out = self.run(&words);
        assert!(out.status.success(), "chained {words:?}: {}", show(&out));
        let (next, also) = Self::lines(&out);
        (out, next, also)
    }

    fn task(&self, id: &str) -> wefton_state_ports::store::StoredRecord {
        self.prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("tasks", id)
            .unwrap()
            .unwrap_or_else(|| panic!("task {id} exists"))
    }

    fn task_state(&self, id: &str) -> String {
        match self.task(id).fields.get("state") {
            Some(JsonValue::String(state)) => state.clone(),
            other => panic!("task {id} has no state: {other:?}"),
        }
    }

    fn message_text(&self, id: &str) -> String {
        let row = self
            .prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("messages", id)
            .unwrap()
            .unwrap_or_else(|| panic!("message {id} exists"));
        wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(row.fields))
    }

    fn messages_with(&self, needle: &str) -> Vec<String> {
        let store = self
            .prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap();
        let rows = store.list("messages", &|_| true).unwrap();
        rows.into_iter()
            .filter(|row| {
                wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(row.fields.clone()))
                    .contains(needle)
            })
            .map(|row| row.id)
            .collect()
    }
}

fn seed() -> Rig {
    let prod = Prod::new();
    let data = prod.data_dir().to_path_buf();
    let repo = data.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    fs::create_dir(repo.join("mods")).unwrap();
    fs::create_dir_all(repo.join("scripts")).unwrap();
    fs::write(repo.join("mods/keep.rs"), "base\n").unwrap();
    fs::write(repo.join("scripts/release.sh"), "#!/bin/sh\n").unwrap();
    commit_all(&repo, "base");
    let main = git(&repo, &["rev-parse", "HEAD"]);
    let main = main.trim().to_string();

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

    let seats = data.join("worktrees").join(PROJECT);
    fs::create_dir_all(&seats).unwrap();
    let mut seat_paths = Vec::new();
    for worker in ["w1", "w2"] {
        let seat = seats.join(worker);
        git(
            &repo,
            &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
        );
        let branch = git_repo::worker_branch(PROJECT, worker);
        git(&seat, &["checkout", "-q", "-b", &branch]);
        seat_paths.push(seat);
    }

    let store = prod.state_inputs().state.project_store(PROJECT).unwrap();
    for (id, role, name, seat) in [
        (LEADER, "leader", "leader", None),
        (WORKER, "worker", "w1", Some(&seat_paths[0])),
        (fixture::FRESH, "worker", "w2", Some(&seat_paths[1])),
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
    // T1's brief names only `mods`; T2's brief covers both folders.
    for (id, worker, entries) in [(T1, WORKER, "mods"), (T2, fixture::FRESH, "mods; scripts")] {
        insert(
            store,
            "tasks",
            id,
            json!({
                "projectId": PROJECT, "assignee": worker, "state": "ASSIGNED",
                "description": format!("goal: change the code\nentries: {entries}\nchecks: build\nlimits: none"),
                "tier": "T3", "creator": format!("agent:{LEADER}"),
                "dispatchedBy": LEADER, "assignedBase": main,
                "reviewPlan": {"review": "full"},
            }),
        );
    }

    // T1's worker rewrites the release script too: outside its brief.
    fs::write(seat_paths[0].join("mods/keep.rs"), "one\n").unwrap();
    fs::write(
        seat_paths[0].join("scripts/release.sh"),
        "#!/bin/sh\necho hi\n",
    )
    .unwrap();
    commit_all(&seat_paths[0], "w1 work");
    // T2's worker stays inside its brief.
    fs::write(seat_paths[1].join("mods/keep.rs"), "two\n").unwrap();
    fs::write(
        seat_paths[1].join("scripts/release.sh"),
        "#!/bin/sh\necho two\n",
    )
    .unwrap();
    commit_all(&seat_paths[1], "w2 work");

    let seat = seat_paths[0].clone();
    let seat2 = seat_paths[1].clone();
    let rig = Rig { prod, seat, seat2 };
    rig.bootstrap(&[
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
    ]);
    rig
}

fn unsigned(fields: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> u64 {
    match fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        other => panic!("{key} is not a counter: {other:?}"),
    }
}

/// The report names the release script outside the brief in the leader's
/// answer, in `task show`, and in the review request text.
#[test]
fn real_iso_leadflow_brief_scope_names_outside_files() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    let (_, next, _) = rig.bootstrap(&["task", "show", T1, "--actor", HUMAN]);
    let at = next
        .iter()
        .position(|line| line.contains("task report"))
        .expect("show names the worker's report");
    let summary = git_repo::worker_report(&rig.seat, T1, "finished one");
    let (reported, next, _) = rig.report_with_summary(&next, at, &summary);
    let stderr = String::from_utf8_lossy(&reported.stderr).into_owned();
    assert!(
        stderr.contains("brief scope:"),
        "the report answers the scope line: {stderr}"
    );
    assert!(
        stderr.contains("scripts/release.sh"),
        "the report names the outside file: {stderr}"
    );
    assert!(
        stderr.contains("1 outside the brief"),
        "the report counts it: {stderr}"
    );
    assert!(
        next.iter().any(|line| line.contains("review assign")),
        "the report still names the review assign: {next:?}"
    );

    let (shown, _, _) = rig.bootstrap(&["task", "show", T1, "--actor", HUMAN]);
    let stderr = String::from_utf8_lossy(&shown.stderr).into_owned();
    assert!(
        stderr.contains("brief scope:") && stderr.contains("scripts/release.sh"),
        "task show names the outside file: {stderr}"
    );

    let at = next
        .iter()
        .position(|line| line.contains("review assign"))
        .expect("the report names the review assign");
    let _ = rig.follow(&next, at);
    let task = rig.task(T1);
    let request = match task.fields.get("reviewRequestMessageId") {
        Some(JsonValue::String(request)) => request.clone(),
        other => panic!("assign left a review request: {other:?}"),
    };
    let text = rig.message_text(&request);
    assert!(
        text.contains(
            "outside the brief: scripts/release.sh; judge whether each is needed, else it is a finding"
        ),
        "the review request carries the scope sentence: {text}"
    );
}

/// `task return` sends reported work back without a review: the leader's
/// round 1, then the human's round 2, each reaching the worker like a
/// finding, and the task still runs to a review assign afterwards.
#[test]
fn real_iso_leadflow_task_return_round_trip() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed();
    let worker = fixture::FRESH;
    let worker_actor = format!("agent:{worker}");
    let reviewer_actor = format!("agent:{REVIEWER}");
    let leader_actor = format!("agent:{LEADER}");

    // T2's report stays inside its brief: the line says so and the task
    // is reported.
    let (_, next, _) = rig.bootstrap(&["task", "show", T2, "--actor", HUMAN]);
    let at = next
        .iter()
        .position(|line| line.contains("task report"))
        .expect("show names the worker's report");
    let summary = git_repo::worker_report(&rig.seat2, T2, "finished two");
    let (reported, _, _) = rig.report_with_summary(&next, at, &summary);
    let stderr = String::from_utf8_lossy(&reported.stderr).into_owned();
    assert!(
        stderr.contains("all within the brief entries"),
        "the report confirms the scope: {stderr}"
    );
    assert_eq!(rig.task_state(T2), "REPORTED");

    // Only the leader or a human sends work back, and never without words.
    for actor in [&worker_actor, &reviewer_actor] {
        let out = rig.run_str(&["task", "return", T2, "--reason", "x", "--actor", actor]);
        assert!(
            !out.status.success(),
            "{actor} must not return: {}",
            show(&out)
        );
    }
    let out = rig.run_str(&["task", "return", T2, "--actor", HUMAN]);
    assert!(
        !out.status.success(),
        "a return without a reason refuses: {}",
        show(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--reason"),
        "the refusal names --reason: {}",
        show(&out)
    );

    // By the leader's seat.
    let out = rig.run_str(&[
        "task",
        "return",
        T2,
        "--reason",
        "the release script needs a test",
        "--actor",
        &leader_actor,
    ]);
    assert!(out.status.success(), "the leader returns: {}", show(&out));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("leader return round 1"),
        "the answer counts the round: {stderr}"
    );
    assert_eq!(rig.task_state(T2), "IN_PROGRESS");
    let task = rig.task(T2);
    assert_eq!(unsigned(&task.fields, "leaderReturnRound"), 1);
    assert_eq!(
        task.fields.get("leaderReturnReason"),
        Some(&JsonValue::String(
            "the release script needs a test".to_string()
        )),
        "the remark stays on the task"
    );

    // While the worker holds it, there is nothing to send back.
    let out = rig.run_str(&["task", "return", T2, "--reason", "again", "--actor", HUMAN]);
    assert!(
        !out.status.success(),
        "a second return refuses: {}",
        show(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("needs a reported task"),
        "the refusal names the state: {}",
        show(&out)
    );

    // The worker got the remark like a finding.
    let found = rig.messages_with("leader_return");
    assert_eq!(found.len(), 1, "one leader-return message: {found:?}");
    let text = rig.message_text(&found[0]);
    assert!(
        text.contains("the release script needs a test"),
        "the message carries the remark: {text}"
    );
    assert!(
        text.contains(worker),
        "the message goes to the worker: {text}"
    );
    assert!(
        text.contains(&format!("leader-return:{T2}:1:1")),
        "the message carries its own round key: {text}"
    );

    // The worker reworks and re-reports on the printed line (round 2 of
    // the report, still the same owner epoch: no new flags needed).
    fs::write(rig.seat2.join("mods/keep.rs"), "two fixed\n").unwrap();
    commit_all(&rig.seat2, "w2 rework");
    let (_, next, _) = rig.bootstrap(&["task", "show", T2, "--actor", HUMAN]);
    let at = next
        .iter()
        .position(|line| line.contains("task report"))
        .expect("show after the return names the re-report");
    let summary = git_repo::worker_report(&rig.seat2, T2, "finished two again");
    let _ = rig.report_with_summary(&next, at, &summary);
    assert_eq!(rig.task_state(T2), "REPORTED");
    assert_eq!(unsigned(&rig.task(T2).fields, "reportRevision"), 2);

    // By the human at the keyboard.
    let out = rig.run_str(&[
        "task",
        "return",
        T2,
        "--reason",
        "once more",
        "--actor",
        HUMAN,
    ]);
    assert!(out.status.success(), "the human returns: {}", show(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("leader return round 2"),
        "the answer counts the second round: {}",
        show(&out)
    );

    // And the loop still runs to a review.
    fs::write(rig.seat2.join("mods/keep.rs"), "two fixed twice\n").unwrap();
    commit_all(&rig.seat2, "w2 rework two");
    let (_, next, _) = rig.bootstrap(&["task", "show", T2, "--actor", HUMAN]);
    let at = next
        .iter()
        .position(|line| line.contains("task report"))
        .expect("show names the second re-report");
    let summary = git_repo::worker_report(&rig.seat2, T2, "finished two twice");
    let (_, next, _) = rig.report_with_summary(&next, at, &summary);
    let at = next
        .iter()
        .position(|line| line.contains("review assign"))
        .expect("the re-report names the review assign");
    let _ = rig.follow(&next, at);
    assert_eq!(rig.task_state(T2), "REPORTED");
}
