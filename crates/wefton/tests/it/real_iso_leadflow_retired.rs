//! ACCEPTANCE: retired leader
//!
//! A retired leader is nobody's leader: promote, task create, task cancel
//! and leader renew all refuse it, exactly like a worker or a reviewer.
//! Retiring the holder releases its lease even when the lease already ran
//! out, and acting as the retired agent never revives it.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use crate::harness::{
    Prod,
    ext::{CliOutput, run_wefton},
    review_loop::{self as fixture},
};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_state_files::parse_json_text;

const PROJECT: &str = fixture::PROJECT;
const LEADER: &str = fixture::LEADER;
const WORKER: &str = fixture::AUTHOR;
const REVIEWER: &str = fixture::REVIEWER;
const T1: &str = fixture::TASK;
const T2: &str = fixture::TASK_NOPAIR;
const T4: &str = fixture::TASK_LIMIT;
const SPARE: &str = "agent-spare-worker";
const HUMAN: &str = "human:operator";

fn show(output: &CliOutput) -> String {
    format!(
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn run(prod: &Prod, args: &[&str]) -> CliOutput {
    run_wefton(prod.data_dir(), args)
}

fn reason_of(output: &CliOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for text in [stderr.as_ref(), stdout.as_ref()] {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('{')
                && let Ok(value) = serde_json::from_str::<Value>(line)
                && let Some(reason) = value.get("reason").and_then(Value::as_str)
            {
                return reason.to_string();
            }
        }
    }
    format!("no reason in: {stderr} / {stdout}")
}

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

fn git(repo: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct Rig {
    prod: Prod,
    main: String,
}

fn seed(expired_lease: bool) -> Rig {
    let prod = Prod::new();
    let data = prod.data_dir().to_path_buf();
    let repo = data.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    git(
        &repo,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let main = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    let root = prod.state_inputs().state.store();
    insert(
        root,
        "projects",
        PROJECT,
        json!({
            "repo": repo,
            "openedBy": HUMAN,
            "policy": {"review": {"mode": "t3-only", "max_rework_rounds": 5}},
        }),
    );
    // The worker's seat at the base: the plan's in-flight scan finds the
    // branch tip and moves on (a seatless worker reads as an unknown tip).
    let seats = data.join("worktrees").join(PROJECT);
    fs::create_dir_all(&seats).unwrap();
    let seat = seats.join("worker");
    git(
        &repo,
        &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
    );
    let branch = format!("wefton/{}/worker", &PROJECT[..16]);
    git(&seat, &["checkout", "-q", "-b", &branch]);
    let store = prod.state_inputs().state.project_store(PROJECT).unwrap();
    for (id, role) in [
        (LEADER, "leader"),
        (WORKER, "worker"),
        (REVIEWER, "reviewer"),
    ] {
        let mut agent = json!({
            "projectId": PROJECT, "role": role, "name": role, "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        });
        if id == WORKER {
            agent["worktree"] = json!(seat);
            agent["base"] = json!(main);
        }
        insert(store, "agents", id, agent);
    }
    insert(
        store,
        "tasks",
        T1,
        json!({
            "projectId": PROJECT, "assignee": WORKER, "state": "ASSIGNED",
            "description": "retired-flow task one",
            "tier": "T3", "creator": format!("agent:{LEADER}"),
            "dispatchedBy": LEADER, "assignedBase": main,
        }),
    );
    insert(
        store,
        "tasks",
        T2,
        json!({
            "projectId": PROJECT, "state": "READY",
            "description": "retired-flow spare",
            "tier": "T0", "creator": format!("agent:{LEADER}"),
            "dispatchedBy": LEADER,
        }),
    );
    insert(
        store,
        "tasks",
        T4,
        json!({
            "projectId": PROJECT, "state": "READY",
            "description": "retired-flow live-cancel control",
            "tier": "T0", "creator": format!("agent:{LEADER}"),
            "dispatchedBy": LEADER,
        }),
    );
    // The seat the leader holds: live, or already expired before the retire.
    let expires = if expired_lease {
        "2025-01-01T00:01:00.000Z"
    } else {
        "2035-01-01T00:00:00.000Z"
    };
    insert(
        store,
        "leases",
        PROJECT,
        json!({
            "leaderId": LEADER, "holderId": LEADER, "actor": HUMAN,
            "epoch": 1,
            "acquiredAt": "2025-01-01T00:00:00.000Z",
            "expiresAt": expires,
        }),
    );
    Rig { prod, main }
}

impl Rig {
    fn lease(&self) -> wefton_state_ports::store::StoredRecord {
        self.prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("leases", PROJECT)
            .unwrap()
            .expect("lease row survives")
    }

    fn agent_status(&self, id: &str) -> String {
        let row = self
            .prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("agents", id)
            .unwrap()
            .unwrap();
        match row.fields.get("status") {
            Some(JsonValue::String(status)) => status.clone(),
            other => panic!("agent {id} has no status: {other:?}"),
        }
    }

    fn brief(&self) -> PathBuf {
        let path = self.prod.data_dir().join("brief.md");
        fs::write(&path, "goal: build\nacceptance: test\nconstraints: local\n").unwrap();
        path
    }
}

/// Every leader command refuses the retired leader, the worker and the
/// reviewer; the human control still passes the authority check.
#[test]
fn real_iso_leadflow_retired_leader_refused_on_leader_commands() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);

    // While the lead is live, the leader passes the promote authority
    // check (it stops later, for want of a review, not for want of rank).
    let live = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    let live_err = String::from_utf8_lossy(&live.stderr).into_owned();
    assert!(
        !live_err.contains("current project leader"),
        "the live leader passes promote authority: {live_err}"
    );

    // The holder itself renews (point 3): only strangers are refused.
    let renew = run(
        &rig.prod,
        &[
            "leader",
            "renew",
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    assert!(
        renew.status.success(),
        "the holder renews: {}",
        String::from_utf8_lossy(&renew.stderr)
    );

    // The live leader cancels an unstarted task (point 8 control).
    let cancel = run(
        &rig.prod,
        &[
            "task",
            "close",
            T4,
            "--force",
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    assert!(
        cancel.status.success(),
        "the live leader cancels: {}",
        String::from_utf8_lossy(&cancel.stderr)
    );

    let retired = run(&rig.prod, &["agent", "retire", LEADER, "--actor", HUMAN]);
    assert!(
        retired.status.success(),
        "retire: {}",
        String::from_utf8_lossy(&retired.stderr)
    );
    assert_eq!(rig.agent_status(LEADER), "RETIRED");
    assert_eq!(
        rig.lease().fields.get("released"),
        Some(&JsonValue::Bool(true)),
        "retiring the holder releases the seat"
    );

    let brief = rig.brief();
    let brief = brief.to_str().unwrap();
    for actor in [LEADER, WORKER, REVIEWER] {
        let actor = format!("agent:{actor}");
        let promote = run(
            &rig.prod,
            &[
                "review",
                "promote",
                "--task",
                T1,
                "--project",
                PROJECT,
                "--expect-main",
                &rig.main,
                "--actor",
                &actor,
            ],
        );
        assert!(
            !promote.status.success(),
            "{actor} promotes: {}",
            show(&promote)
        );
        let promote_err = String::from_utf8_lossy(&promote.stderr).into_owned();
        assert!(
            promote_err.contains("current project leader"),
            "{actor} is refused as a non-leader: {promote_err}"
        );

        let create = run(
            &rig.prod,
            &[
                "task",
                "create",
                "--brief-file",
                brief,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--json",
            ],
        );
        assert!(
            !create.status.success(),
            "{actor} creates: {}",
            show(&create)
        );
        assert_eq!(reason_of(&create), "task_create_refused", "{actor}");

        let cancel = run(
            &rig.prod,
            &["task", "close", T2, "--force", "--actor", &actor],
        );
        assert!(
            !cancel.status.success(),
            "{actor} cancels: {}",
            show(&cancel)
        );
        let cancel_err = String::from_utf8_lossy(&cancel.stderr).into_owned();
        assert!(
            cancel_err.contains("human or authorized leader"),
            "{actor} cancel: {cancel_err}"
        );

        let renew = run(
            &rig.prod,
            &["leader", "renew", "--project", PROJECT, "--actor", &actor],
        );
        assert!(!renew.status.success(), "{actor} renews: {}", show(&renew));
        let renew_err = String::from_utf8_lossy(&renew.stderr).into_owned();
        assert!(
            renew_err.contains("not lease holder"),
            "{actor} renew: {renew_err}"
        );
    }

    // The human control: creating a task still works, and the human's
    // promote passes authority (it stops for want of a review).
    let create = run(
        &rig.prod,
        &[
            "task",
            "create",
            "--brief-file",
            brief,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
    );
    assert!(
        create.status.success(),
        "human creates: {}",
        String::from_utf8_lossy(&create.stderr)
    );
    // T18: the same brief twice makes no twin; the refusal names the task.
    let twin = run(
        &rig.prod,
        &[
            "task",
            "create",
            "--brief-file",
            brief,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
        ],
    );
    assert!(!twin.status.success(), "twin creates: {}", show(&twin));
    assert_eq!(reason_of(&twin), "task_duplicate_brief");
    assert!(
        String::from_utf8_lossy(&twin.stderr).contains("already carries this brief"),
        "{}",
        String::from_utf8_lossy(&twin.stderr)
    );
    let promote = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            HUMAN,
        ],
    );
    let promote_err = String::from_utf8_lossy(&promote.stderr).into_owned();
    assert!(
        !promote_err.contains("current project leader"),
        "the human passes promote authority: {promote_err}"
    );
}

/// The review's repro: a leader retired after its lease already expired
/// released nothing, then renewed its own lease by acting and promoted.
/// Now the retire releases the seat and acting revives nothing.
#[test]
fn real_iso_leadflow_retired_expired_lease_stays_released() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(true);
    let before = rig.lease();
    assert_eq!(
        before.fields.get("released"),
        None,
        "the expired lease starts unreleased"
    );

    let retired = run(&rig.prod, &["agent", "retire", LEADER, "--actor", HUMAN]);
    assert!(
        retired.status.success(),
        "retire: {}",
        String::from_utf8_lossy(&retired.stderr)
    );
    let released = rig.lease();
    assert_eq!(
        released.fields.get("released"),
        Some(&JsonValue::Bool(true)),
        "retiring an expired holder releases the seat"
    );

    // Any command as the retired agent runs the acting renew first; the
    // released seat must not come back.
    let status = run(
        &rig.prod,
        &[
            "leader",
            "status",
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    assert!(status.status.success(), "status: {}", show(&status));
    let after = rig.lease();
    assert_eq!(
        after.fields.get("released"),
        Some(&JsonValue::Bool(true)),
        "acting as the retired holder revives nothing"
    );
    assert_eq!(
        after.fields.get("expiresAt"),
        released.fields.get("expiresAt"),
        "the expiry is untouched"
    );

    let promote = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            &format!("agent:{LEADER}"),
        ],
    );
    assert!(
        !promote.status.success(),
        "retired promotes: {}",
        show(&promote)
    );
    let promote_err = String::from_utf8_lossy(&promote.stderr).into_owned();
    assert!(
        promote_err.contains("current project leader"),
        "the retired leader is refused as a non-leader: {promote_err}"
    );
    assert_eq!(
        rig.lease().fields.get("released"),
        Some(&JsonValue::Bool(true)),
        "the refused promote changes no lease"
    );
}

/// T13: `review promote` of a reported-but-never-reviewed task says the
/// task needs a review (and prints the assign), not "no ready rows".
#[test]
fn real_iso_leadflow_promote_names_review_first() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let row = store.get("tasks", T1).unwrap().unwrap();
    store
        .update("tasks", T1, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields
                .insert("tip".into(), JsonValue::String(rig.main.clone()));
            // Small task: the large-task checkpoint machinery stays out.
            row.fields
                .insert("tier".into(), JsonValue::String("T0".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let promote = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !promote.status.success(),
        "unreviewed promotes: {}",
        show(&promote)
    );
    let stdout = String::from_utf8_lossy(&promote.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&promote.stderr).into_owned();
    assert!(
        stdout.contains("promote_needs_review"),
        "the stop names the missing review: out={stdout} err={stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("next:") && line.contains("review assign")),
        "the stopped promote prints the assign: {stderr}"
    );
}

/// A waiver written in the audit with a reason
/// counts for the promotion of exactly the revision it was given for.
/// The waived close promotes, and the promotion says
/// `not reviewed: waived by <who>: <reason>`.
#[test]
fn real_iso_forceclose_waived_close_promotes_that_revision() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    // A real commit on the worker's seat branch.
    let seat = rig
        .prod
        .data_dir()
        .join("worktrees")
        .join(PROJECT)
        .join("worker");
    fs::write(seat.join("work.txt"), "waived work\n").unwrap();
    git(&seat, &["add", "work.txt"]);
    git(
        &seat,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "waived work",
        ],
    );
    let tip = git(&seat, &["rev-parse", "HEAD"]).trim().to_string();
    let row = store.get("tasks", T1).unwrap().unwrap();
    store
        .update("tasks", T1, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields
                .insert("tip".into(), JsonValue::String(tip.clone()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let closed = run(
        &rig.prod,
        &[
            "task",
            "close",
            T1,
            "--force",
            "--waive-review",
            "ship it",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(closed.status.success(), "{}", show(&closed));
    assert!(
        show(&closed).contains("review promote"),
        "{}",
        show(&closed)
    );
    let row = store.get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["state"], value_of(&json!("REPORTED")));
    assert_eq!(
        wefton_feature_ports::messages::review_waiver_for_current(&row.fields),
        Some((HUMAN, "ship it"))
    );
    let printed = String::from_utf8_lossy(&closed.stderr);
    let command = printed
        .lines()
        .find_map(|line| line.strip_prefix("next: "))
        .expect("printed promotion");
    let promote = run_printed(command);
    assert!(
        promote.status.success(),
        "waived revision must promote: {}",
        show(&promote)
    );
    let stdout = String::from_utf8_lossy(&promote.stdout).into_owned();
    assert!(
        stdout.contains("not reviewed: waived by human:operator: ship it"),
        "the promotion names the waiver: {stdout}"
    );
    let closed = run(
        &rig.prod,
        &["task", "close", T1, "--actor", HUMAN, "--project", PROJECT],
    );
    assert!(
        closed.status.success() && show(&closed).contains("merged=true"),
        "{}",
        show(&closed)
    );
    assert_eq!(
        rig.store().get("tasks", T1).unwrap().unwrap().fields["state"],
        value_of(&json!("DONE"))
    );
}

/// New work after a waiver needs a review or a
/// new waiver — a waiver stored for revision 1 does not promote
/// revision 2.
#[test]
fn real_iso_forceclose_stale_waiver_does_not_promote() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    let tip = rig.commit();
    rig.edit(
        "tasks",
        T1,
        json!({"state":"REPORTED","tip":tip,"reportRevision":1}),
    );
    let args = [
        "task",
        "close",
        T1,
        "--actor",
        HUMAN,
        "--project",
        PROJECT,
        "--waive-review",
        "ship it",
        "--force",
    ];
    let waived = run(&rig.prod, &args);
    assert!(waived.status.success(), "{}", show(&waived));
    let first = rig.store().get("tasks", T1).unwrap().unwrap();
    let retry = run(&rig.prod, &args);
    assert!(retry.status.success(), "{}", show(&retry));
    let same = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(first.fields["reviewWaiver"], same.fields["reviewWaiver"]);
    rig.edit("tasks", T1, json!({"reportRevision":2}));
    let promote = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !promote.status.success(),
        "a stale waiver must not promote: {}",
        show(&promote)
    );
    let stdout = String::from_utf8_lossy(&promote.stdout).into_owned();
    assert!(
        stdout.contains("promote_needs_review"),
        "the stop names the missing review: {stdout}"
    );
    // The stale waiver's text says to waive again, with
    // the command that does it.
    assert!(
        stdout.contains("waive again"),
        "the text says to waive again: {stdout}"
    );
    let stderr = String::from_utf8_lossy(&promote.stderr).into_owned();
    assert!(
        stderr.contains(&format!("task close {T1} --force --waive-review")),
        "the next line is the waive-again command: {stderr}"
    );
}

#[test]
fn real_iso_forceclose_missing_commit_does_not_offer_another_waiver() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    rig.edit(
        "tasks",
        T1,
        json!({
            "state":"DONE","reportRevision":1,"tip":null,
            "reviewWaiver":{"by":HUMAN,"reason":"ship it","reportRevision":1,"tip":null}
        }),
    );
    let out = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!out.status.success(), "{}", show(&out));
    let text = show(&out);
    assert!(
        text.contains("no valid commit") && text.contains("沒有可推進的有效提交"),
        "{text}"
    );
    assert!(
        out.stderr_str().contains(&format!("task show {T1}")),
        "{text}"
    );
    assert!(
        !text.contains("--waive-review") && !text.contains("waive again"),
        "{text}"
    );
}

/// Retiring an idle seat that still holds open
/// tasks (as worker or as reviewer) is refused, with the list and for
/// each the command that hands it over.
#[test]
fn real_iso_forceclose_retire_refuses_seat_holding_open_tasks() {
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    // T2 reported with WORKER still on it and REVIEWER on the review.
    let row = store.get("tasks", T2).unwrap().unwrap();
    store
        .update("tasks", T2, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields
                .insert("assignee".into(), JsonValue::String(WORKER.into()));
            row.fields
                .insert("assignedBase".into(), JsonValue::String(rig.main.clone()));
            row.fields
                .insert("reviewerAgentId".into(), JsonValue::String(REVIEWER.into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // Both the assignment and the report block retirement. With no free worker the line uses
    // words, never a placeholder.
    let refused = run(&rig.prod, &["agent", "retire", WORKER, "--actor", HUMAN]);
    assert!(
        !refused.status.success(),
        "retire with work in progress must be refused: {}",
        show(&refused)
    );
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        text.contains("agent_has_open_tasks"),
        "the refusal names its reason: {text}"
    );
    assert!(
        text.contains("no other idle worker is free"),
        "without a free worker the line uses words: {text}"
    );
    assert!(
        !text.contains("<other-seat>") && text.contains(T2),
        "never a placeholder, and the REPORTED task blocks: {text}"
    );
    // IDLE seats with other open work cannot take either handover.
    let busy = "agent-busy-worker";
    let reviewing = "agent-busy-reviewer";
    rig.spare(busy, "worker");
    rig.spare(reviewing, "reviewer");
    rig.edit(
        "tasks",
        T4,
        json!({"state":"REPORTED","assignee":busy,"reviewerAgentId":reviewing}),
    );
    // A free worker takes the handover T1 needs: the refusal then
    // names the handover with that seat.
    insert(
        store,
        "agents",
        SPARE,
        json!({
            "projectId": PROJECT, "role": "worker", "name": "spare", "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    let refused = run(&rig.prod, &["agent", "retire", WORKER, "--actor", HUMAN]);
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        text.contains(&format!("task hand-over {T1} --agent {SPARE}")),
        "the held task names its handover with the free worker: {text}"
    );
    // REVIEWER holds T2 as reviewer with no verdict: the review blocks,
    // and with no other reviewer free the line uses words, never a
    // placeholder.
    let refused = run(&rig.prod, &["agent", "retire", REVIEWER, "--actor", HUMAN]);
    assert!(
        !refused.status.success(),
        "retire with a held review must be refused: {}",
        show(&refused)
    );
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        text.contains("agent_has_open_tasks"),
        "the refusal names its reason: {text}"
    );
    assert!(
        text.contains("no other reviewer is free")
            && text.contains("wait for the review to finish"),
        "without a free reviewer the line uses words: {text}"
    );
    assert!(
        !text.contains("<other-seat>"),
        "never a placeholder in a command: {text}"
    );
    // Hand T1 over, retire WORKER: T2's report stays exactly as it is.
    let moved = run(
        &rig.prod,
        &[
            "task",
            "hand-over",
            T1,
            "--agent",
            SPARE,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(moved.status.success(), "hand over {T1}: {}", show(&moved));
    let retired = run(&rig.prod, &["agent", "retire", WORKER, "--actor", HUMAN]);
    assert!(
        !retired.status.success(),
        "the report still needs its worker: {}",
        show(&retired)
    );
    let row = store.get("tasks", T2).unwrap().unwrap();
    assert_eq!(
        row.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(
        row.fields.get("assignee"),
        Some(&JsonValue::String(WORKER.into())),
        "the report, the commit and the running review stay as they are"
    );
    // REVIEWER never retired.
    assert_eq!(rig.agent_status(REVIEWER), "IDLE");
}

/// Promotion reads the waiver as
/// it was written — an older waiver by a leader who led at that time
/// stays good after the release, and the promotion names it.
#[test]
fn real_iso_forceclose_old_waiver_by_past_leader_still_promotes() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let seat = rig
        .prod
        .data_dir()
        .join("worktrees")
        .join(PROJECT)
        .join("worker");
    fs::write(seat.join("work.txt"), "waived work\n").unwrap();
    git(&seat, &["add", "work.txt"]);
    git(
        &seat,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "waived work",
        ],
    );
    let tip = git(&seat, &["rev-parse", "HEAD"]).trim().to_string();
    let row = store.get("tasks", T1).unwrap().unwrap();
    store
        .update("tasks", T1, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields
                .insert("tip".into(), JsonValue::String(tip.clone()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // The live leader waives; then the lease is released.
    let leader = format!("agent:{LEADER}");
    let closed = run(
        &rig.prod,
        &[
            "task",
            "close",
            T1,
            "--force",
            "--waive-review",
            "ship it",
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert!(closed.status.success(), "{}", show(&closed));
    assert!(
        show(&closed).contains("review promote"),
        "{}",
        show(&closed)
    );
    let row = store.get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["state"], value_of(&json!("REPORTED")));
    assert_eq!(
        wefton_feature_ports::messages::review_waiver_for_current(&row.fields),
        Some((leader.as_str(), "ship it"))
    );
    let released = run(
        &rig.prod,
        &[
            "leader",
            "release",
            "--force",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(released.status.success(), "release: {}", show(&released));
    let promote = run(
        &rig.prod,
        &[
            "review",
            "promote",
            "--task",
            T1,
            "--project",
            PROJECT,
            "--expect-main",
            &rig.main,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        promote.status.success(),
        "the old waiver still promotes after the release: {}",
        show(&promote)
    );
    let stdout = String::from_utf8_lossy(&promote.stdout).into_owned();
    assert!(
        stdout.contains(&format!("not reviewed: waived by agent:{LEADER}: ship it")),
        "the promotion names the past leader's waiver: {stdout}"
    );
}

/// A worker
/// that reported retires freely, and only when the review says FAIL
/// does the leader get "the worker is gone: give it to ..." — with a
/// handover that runs as printed.
#[test]
fn real_iso_forceclose_fail_after_retire_names_new_worker() {
    const BUSY: &str = "agent_0000000000000000000000000000aa08";
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    insert(
        store,
        "agents",
        SPARE,
        json!({
            "projectId": PROJECT, "role": "worker", "name": "spare", "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    insert(
        store,
        "agents",
        BUSY,
        json!({
            "projectId": PROJECT, "role": "worker", "name": "busy", "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    // T1 occupies BUSY, leaving SPARE free for T2 after FAIL.
    let moved = run(
        &rig.prod,
        &[
            "task",
            "hand-over",
            T1,
            "--agent",
            BUSY,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(moved.status.success(), "hand over {T1}: {}", show(&moved));
    // The spare's work in the worker seat, so the review has a tip.
    let seat = rig
        .prod
        .data_dir()
        .join("worktrees")
        .join(PROJECT)
        .join("worker");
    fs::write(seat.join("spare.txt"), "spare work\n").unwrap();
    git(&seat, &["add", "spare.txt"]);
    git(
        &seat,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "spare work",
        ],
    );
    let tip = git(&seat, &["rev-parse", "HEAD"]).trim().to_string();
    // T2 reported by WORKER (setup); the review itself runs for real.
    let row = store.get("tasks", T2).unwrap().unwrap();
    store
        .update("tasks", T2, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields
                .insert("assignee".into(), JsonValue::String(WORKER.into()));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields
                .insert("tier".into(), JsonValue::String("T3".into()));
            row.fields
                .insert("base".into(), JsonValue::String(rig.main.clone()));
            row.fields
                .insert("assignedBase".into(), JsonValue::String(rig.main.clone()));
            row.fields
                .insert("tip".into(), JsonValue::String(tip.clone()));
            row.fields
                .insert("summary".into(), JsonValue::String("spare report".into()));
            // The record validates the task's mod; a reported task
            // carries the built-in one.
            row.fields.insert(
                "mod".into(),
                wefton_mods::core::builtin_selection().to_json(),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let assigned = run(
        &rig.prod,
        &[
            "review",
            "assign",
            T2,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--override-diversity",
            "--json",
        ],
    );
    assert!(assigned.status.success(), "assign: {}", show(&assigned));
    let assign_out = String::from_utf8_lossy(&assigned.stdout).into_owned();
    let request_id = serde_json::from_str::<Value>(&assign_out).expect("assign prints JSON")
        ["review_request"]["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned();
    let retired = run(&rig.prod, &["agent", "retire", WORKER, "--actor", HUMAN]);
    assert!(
        !retired.status.success() && show(&retired).contains(T2),
        "{}",
        show(&retired)
    );
    // Simulate a seat which disappeared before the verdict could commit.
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("status".into(), value_of(&json!("RETIRED")));
            Ok(None)
        })
        .unwrap();
    // The FAIL records although the worker seat is gone; the report,
    // the commit and the running review stay as they are.
    let reviewer_actor = format!("agent:{REVIEWER}");
    let recorded = run(
        &rig.prod,
        &[
            "review",
            "record",
            T2,
            "--project",
            PROJECT,
            "--actor",
            reviewer_actor.as_str(),
            "--reviewer",
            REVIEWER,
            "--verdict",
            "FAIL",
            "--request",
            request_id.as_str(),
        ],
    );
    assert!(
        recorded.status.success(),
        "a FAIL records although the worker is gone: {}",
        show(&recorded)
    );
    let answer = String::from_utf8_lossy(&recorded.stderr).into_owned();
    assert!(
        answer.contains(&format!("task hand-over {T2} --agent {SPARE}")),
        "the record answer names the handover: {answer}"
    );
    let row = store.get("tasks", T2).unwrap().unwrap();
    assert_eq!(
        row.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into())),
        "the task stays REPORTED"
    );
    assert_eq!(
        row.fields.get("tip"),
        Some(&JsonValue::String(tip)),
        "the commit stays as it is"
    );
    assert_eq!(
        row.fields.get("summary"),
        Some(&JsonValue::String("spare report".into())),
        "the report stays as it is"
    );
    assert_eq!(
        row.fields.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "the report revision stays as it is"
    );
    assert_eq!(
        row.fields.get("assignee"),
        Some(&JsonValue::String(WORKER.into())),
        "the gone seat still holds the task until the handover"
    );
    // The inbox tells the leader the worker is gone and where the
    // rework goes.
    let inbox = run(
        &rig.prod,
        &["inbox", "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(inbox.status.success(), "inbox: {}", show(&inbox));
    let stdout = String::from_utf8_lossy(&inbox.stdout).into_owned();
    assert!(
        stdout.contains(&format!("the worker {WORKER} is gone: give it to {SPARE}")),
        "the leader gets the worker-is-gone sentence: {stdout}"
    );
    assert!(
        stdout.contains(&format!("task hand-over {T2} --agent {SPARE}")),
        "the handover names the free worker: {stdout}"
    );
    // `task show` warns the same, and the printed handover runs.
    let shown = run(
        &rig.prod,
        &["task", "show", T2, "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(shown.status.success(), "show: {}", show(&shown));
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&shown.stdout),
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        combined.contains(&format!(
            "the worker {WORKER} is gone, give it to a new worker"
        )),
        "task show warns the worker is gone: {combined}"
    );
    assert!(
        combined.contains(&format!("task hand-over {T2} --agent {SPARE}")),
        "task show names the handover: {combined}"
    );
    let moved = run(
        &rig.prod,
        &[
            "task",
            "hand-over",
            T2,
            "--agent",
            SPARE,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        moved.status.success(),
        "the printed handover runs: {}",
        show(&moved)
    );
}

/// An old store with orphaned tasks — `task
/// show` and `inbox` name the handover instead of asking the gone seat.
#[test]
fn real_iso_forceclose_orphaned_task_names_its_handover() {
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    rig.spare("agent-busy-worker", "worker");
    rig.edit(
        "tasks",
        T4,
        json!({"state":"IN_PROGRESS","assignee":"agent-busy-worker"}),
    );
    // A free worker takes the orphaned handover.
    insert(
        store,
        "agents",
        SPARE,
        json!({
            "projectId": PROJECT, "role": "worker", "name": "spare", "status": "IDLE",
            "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
            "effort": "high",
            "modelSelection": {"model": "explicit", "effort": "explicit"},
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    // An old store: both seats retired while still named on tasks.
    for seat in [WORKER, REVIEWER] {
        let row = store.get("agents", seat).unwrap().unwrap();
        store
            .update("agents", seat, Some(row.version), &mut |row| {
                row.fields
                    .insert("status".into(), JsonValue::String("RETIRED".into()));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let row = store.get("tasks", T2).unwrap().unwrap();
    store
        .update("tasks", T2, Some(row.version), &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            row.fields
                .insert("reviewerAgentId".into(), JsonValue::String(REVIEWER.into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // T1 (ASSIGNED to retired WORKER) waits for a new worker.
    let shown = run(
        &rig.prod,
        &["task", "show", T1, "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(shown.status.success(), "show: {}", show(&shown));
    let stdout = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(
        stdout.contains("waits for a new worker") && stdout.contains(WORKER),
        "task show names the gone worker: {stdout}"
    );
    assert!(
        stdout.contains(&format!("task hand-over {T1} --agent {SPARE}")),
        "task show names the handover: {stdout}"
    );
    // T2 (REPORTED, retired REVIEWER, no verdict) waits for a reviewer.
    let shown = run(
        &rig.prod,
        &["task", "show", T2, "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(shown.status.success(), "show: {}", show(&shown));
    let stdout = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(
        stdout.contains("waits for a new reviewer") && stdout.contains(REVIEWER),
        "task show names the gone reviewer: {stdout}"
    );
    assert!(
        stdout.contains(&format!("review assign {T2}")),
        "task show names the reassignment: {stdout}"
    );
    // The inbox names both handovers.
    let inbox = run(
        &rig.prod,
        &["inbox", "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(inbox.status.success(), "inbox: {}", show(&inbox));
    let stdout = String::from_utf8_lossy(&inbox.stdout).into_owned();
    assert!(
        stdout.contains(&format!("task hand-over {T1} --agent {SPARE}")),
        "the inbox hands the orphaned worker task over: {stdout}"
    );
    assert!(
        stdout.contains(&format!("review assign {T2}")),
        "the inbox hands the orphaned review over: {stdout}"
    );
}

impl Rig {
    fn store(&self) -> &dyn StorePort {
        self.prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
    }

    fn edit(&self, collection: &str, id: &str, patch: Value) {
        let JsonValue::Object(fields) = value_of(&patch) else {
            panic!()
        };
        self.store()
            .update(collection, id, None, &mut |row| {
                row.fields.extend(fields.clone());
                if collection == "tasks" {
                    row.fields.insert(
                        "mod".into(),
                        wefton_mods::core::builtin_selection().to_json(),
                    );
                }
                Ok(None)
            })
            .unwrap();
    }

    fn spare(&self, id: &str, role: &str) {
        insert(
            self.store(),
            "agents",
            id,
            json!({
                "projectId": PROJECT, "role": role, "name": id, "status":"IDLE",
                "runtimePluginId":"openai.codex", "modelId":"gpt-5.6-terra","effort":"high",
                "modelSelection":{"model":"explicit","effort":"explicit"},"createdAt":"2025-01-01T00:00:00.000Z"
            }),
        );
    }

    fn commit(&self) -> String {
        self.commit_in("worker", "new.txt")
    }

    fn commit_in(&self, name: &str, file: &str) -> String {
        let seat = self
            .prod
            .data_dir()
            .join("worktrees")
            .join(PROJECT)
            .join(name);
        fs::write(seat.join(file), "new\n").unwrap();
        git(&seat, &["add", file]);
        git(
            &seat,
            &[
                "-c",
                "user.email=t@t.invalid",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "work",
            ],
        );
        let branch = git(&seat, &["branch", "--show-current"]);
        git(&seat, &["push", "-q", "origin", branch.trim()]);
        git(&seat, &["rev-parse", "HEAD"]).trim().into()
    }

    fn assign(&self, reviewer: &str, extra: &[&str]) -> String {
        let mut args = vec![
            "review",
            "assign",
            T1,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            reviewer,
            "--override-diversity",
            "--json",
        ];
        args.extend(extra);
        let out = run(&self.prod, &args);
        assert!(out.status.success(), "{}", show(&out));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["review_request"]["message_id"]
            .as_str()
            .unwrap()
            .into()
    }

    fn record(&self, request: &str, verdict: &str) {
        let out = run(
            &self.prod,
            &[
                "review",
                "record",
                T1,
                "--reviewer",
                REVIEWER,
                "--verdict",
                verdict,
                "--summary",
                "reviewed",
                "--request",
                request,
                "--actor",
                &format!("agent:{REVIEWER}"),
                "--project",
                PROJECT,
            ],
        );
        assert!(out.status.success(), "{}", show(&out));
    }
}

#[test]
fn real_iso_forceclose_r4_renew_rechecks_answer_after_review_changes_tip() {
    for base in [false, true] {
        let rig = seed(false);
        rig.edit(
            "tasks",
            T1,
            json!({
                "state":"REPORTED", "reportRevision":1, "answerNoChange":true,
                "reviewPlan":{"review":"full"}, "tip":base.then_some(&rig.main), "summary":"answer"
            }),
        );
        let tip = rig.commit();
        let request = rig.assign(REVIEWER, &[]);
        rig.record(&request, "PASS");
        for _ in 0..2 {
            let renewed = run(
                &rig.prod,
                &[
                    "leader",
                    "renew",
                    "--agent",
                    LEADER,
                    "--actor",
                    &format!("agent:{LEADER}"),
                    "--project",
                    PROJECT,
                ],
            );
            assert!(renewed.status.success(), "{}", show(&renewed));
            let row = rig.store().get("tasks", T1).unwrap().unwrap();
            assert!(
                row.fields.contains_key("reportDeliveries"),
                "{} {:?}",
                show(&renewed),
                row.fields
            );
            assert_eq!(row.fields["tip"], value_of(&json!(tip)));
            assert_eq!(row.fields["state"], value_of(&json!("REPORTED")));
            assert_ne!(
                row.fields.get("answerNoChange"),
                Some(&JsonValue::Bool(true))
            );
        }
        let delivery = rig
            .store()
            .get("messages", &format!("auto-review:{T1}:1:delivery"))
            .unwrap()
            .unwrap();
        assert!(!format!("{:?}", delivery.fields["body"]).contains("answer, no change"));
    }
}

#[test]
fn real_iso_hhand_replacements_skip_paused_workers_and_reviewers() {
    let rig = seed(false);
    let worker = "agent_000000000000000000000000000000a2";
    let reviewer = "agent_000000000000000000000000000000b2";
    for (paused, ready, role) in [
        ("agent_000000000000000000000000000000a1", worker, "worker"),
        (
            "agent_000000000000000000000000000000b1",
            reviewer,
            "reviewer",
        ),
    ] {
        rig.spare(paused, role);
        rig.edit("agents", paused, json!({"paused":true}));
        rig.spare(ready, role);
    }
    rig.edit(
        "tasks",
        T2,
        json!({"state":"REPORTED","reviewerAgentId":REVIEWER}),
    );
    for (task, current, ready) in [(T1, WORKER, worker), (T2, REVIEWER, reviewer)] {
        let refusal = run(&rig.prod, &["agent", "retire", current, "--actor", HUMAN]);
        assert!(!refusal.status.success(), "{}", show(&refusal));
        assert!(show(&refusal).contains(ready), "{}", show(&refusal));
        rig.edit("agents", current, json!({"status":"RETIRED"}));
        let out = run(
            &rig.prod,
            &["task", "show", task, "--project", PROJECT, "--actor", HUMAN],
        );
        assert!(
            out.status.success() && show(&out).contains(ready),
            "{}",
            show(&out)
        );
    }
    let out = run(
        &rig.prod,
        &["inbox", "--project", PROJECT, "--actor", HUMAN],
    );
    let text = show(&out);
    assert!(
        out.status.success() && text.contains(worker) && text.contains(reviewer),
        "{text}"
    );
}

#[test]
fn real_iso_hhand_successor_can_finish_the_move_from_the_inbox() {
    let rig = seed(false);
    let successor = "agent_000000000000000000000000000000a1";
    rig.spare(successor, "leader");
    rig.spare(SPARE, "worker");
    // No queued turn: the only evidence is the marker left before
    // changing the assignee. The target has no folder in this fixture.
    rig.edit(
        "tasks",
        T1,
        json!({"carriedWork":{
            "state":"pending", "from":WORKER, "to":SPARE, "step":"valid", "kind":"none",
            "word":"the new seat names no folder; the work stays in the old folder"
        }}),
    );
    let transfer = run(
        &rig.prod,
        &[
            "leader",
            "transfer",
            "--to",
            successor,
            "--force",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(transfer.status.success(), "{}", show(&transfer));
    let actor = format!("agent:{successor}");
    let expected = format!("wefton task hand-over {T1} --agent {SPARE}");
    let shown = run(
        &rig.prod,
        &["task", "show", T1, "--project", PROJECT, "--actor", &actor],
    );
    assert!(
        shown.status.success() && show(&shown).contains(&expected),
        "{}",
        show(&shown)
    );
    let inbox = || {
        run(
            &rig.prod,
            &["inbox", "--project", PROJECT, "--actor", &actor, "--json"],
        )
    };
    let out = inbox();
    assert!(out.status.success(), "{}", show(&out));
    let items: Value = serde_json::from_slice(&out.stdout).unwrap();
    let command = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["task"] == T1)
        .and_then(|item| item["next"].as_str())
        .unwrap();
    assert!(
        command.starts_with(&expected) && command.contains(&actor),
        "{command}"
    );
    let rerun = run_printed(command);
    assert!(rerun.status.success(), "{}", show(&rerun));
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["assignee"], value_of(&json!(SPARE)));
    assert!(!show(&inbox()).contains(&expected));
}

#[test]
fn real_iso_forceclose_r4_retire_names_every_open_review_part() {
    let rig = seed(false);
    let tip = rig.commit();
    rig.edit(
        "tasks",
        T1,
        json!({"state":"REPORTED","reportRevision":1,"tip":tip,"summary":"work"}),
    );
    let second = "agent_000000000000000000000000000000f2";
    let replacement = "agent_000000000000000000000000000000f3";
    rig.spare(second, "reviewer");
    rig.spare(replacement, "reviewer");
    rig.assign(REVIEWER, &["--part", "p1", "--area", "a"]);
    rig.assign(second, &["--part", "p2", "--area", "b"]);
    let mut reassign = None;
    for (seat, part, area) in [(REVIEWER, "p1", "a"), (second, "p2", "b")] {
        let out = run(
            &rig.prod,
            &[
                "agent",
                "retire",
                seat,
                "--project",
                PROJECT,
                "--actor",
                HUMAN,
            ],
        );
        let text = show(&out);
        assert!(
            !out.status.success()
                && text.contains(&format!("--part {part} --area {area}"))
                && text.contains(replacement),
            "{text}"
        );
        if seat == REVIEWER {
            reassign = text
                .split('`')
                .find(|line| line.starts_with("wefton review assign "))
                .map(str::to_string);
        }
    }
    let assigned = run_printed(&reassign.expect("runnable assignment"));
    assert!(assigned.status.success(), "{}", show(&assigned));
    let out = run(
        &rig.prod,
        &[
            "agent",
            "retire",
            REVIEWER,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(out.status.success(), "{}", show(&out));
}

#[test]
fn real_iso_forceclose_r4_fail_swap_reopens_and_counts_once() {
    let rig = seed(false);
    rig.spare(SPARE, "worker");
    let data = rig.prod.data_dir();
    let seat = data.join("worktrees").join(PROJECT).join("spare");
    git(
        &data.join("repo"),
        &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
    );
    git(
        &seat,
        &[
            "checkout",
            "-q",
            "-b",
            &format!("wefton/{}/spare", &PROJECT[..16]),
        ],
    );
    rig.edit(
        "agents",
        SPARE,
        json!({"name":"spare","worktree":seat,"base":rig.main}),
    );
    let tip = rig.commit();
    rig.edit(
        "tasks",
        T1,
        json!({
            "state":"REPORTED", "reportRevision":2, "ownerEpoch":1, "reworkRound":2,
            "maxReworkRounds":3, "tip":tip, "summary":"revision two"
        }),
    );
    let request = rig.assign(REVIEWER, &[]);
    rig.edit("agents", WORKER, json!({"status":"RETIRED"}));
    rig.record(&request, "FAIL");
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["assignee"], value_of(&json!(SPARE)));
    assert_eq!(row.fields["state"], value_of(&json!("IN_PROGRESS")));
    assert_eq!(row.fields["ownerEpoch"], value_of(&json!(2)));
    assert_eq!(row.fields["reworkRound"], value_of(&json!(3)));
    let revised = rig.commit_in("spare", "fixed.txt");
    let out = run(
        &rig.prod,
        &[
            "task",
            "report",
            T1,
            "--owner-epoch",
            "2",
            "--summary",
            "done",
            "--actor",
            &format!("agent:{SPARE}"),
            "--project",
            PROJECT,
        ],
    );
    assert!(out.status.success(), "{}", show(&out));
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["tip"], value_of(&json!(revised)));
    assert_eq!(row.fields["reportRevision"], value_of(&json!(3)));
    assert_eq!(row.fields["reworkRound"], value_of(&json!(3)));
}

fn run_printed(line: &str) -> CliOutput {
    let args = shlex::split(line).expect("command");
    assert_eq!(args[0], "wefton");
    assert!(args.iter().any(|arg| arg == "--data-dir"));
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.args(&args[1..]);
    let out =
        crate::harness::ext::run_command_timeout(&mut cmd, std::time::Duration::from_secs(90))
            .unwrap();
    CliOutput {
        status: out.status,
        stdout: out.stdout,
        stderr: out.stderr,
    }
}

#[test]
fn real_iso_forceclose_r4_clean_answer_closes_and_delivers_once() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    let mut receipt = None;
    for _ in 0..2 {
        let renewed = run(
            &rig.prod,
            &[
                "leader",
                "renew",
                "--agent",
                LEADER,
                "--actor",
                &format!("agent:{LEADER}"),
                "--project",
                PROJECT,
            ],
        );
        assert!(renewed.status.success(), "{}", show(&renewed));
        let row = rig.store().get("tasks", T1).unwrap().unwrap();
        assert_eq!(
            row.fields["state"],
            value_of(&json!("DONE")),
            "{:?}",
            row.fields
        );
        let msg = rig
            .store()
            .get("messages", &format!("auto-review:{T1}:1:delivery"))
            .unwrap()
            .unwrap();
        assert!(format!("{:?}", msg.fields["body"]).contains("No change: yes"));
        if let Some(old) = receipt.replace(row.fields["reportDeliveries"].clone()) {
            assert_eq!(old, row.fields["reportDeliveries"]);
        }
    }
}

// Stop at the report commit, before the callback that tries delivery. The
// installed program must recover that exact revision on leader renew.
impl Rig {
    fn file_answer(&self, seat: &str, epoch: u64, answer: &str) {
        use wefton_feature_ports::messages::MessageService;
        let reply = format!("{answer}\nNothing to commit\nTASK_REPORT {T1}: COMPLETE");
        let path = self.prod.data_dir().join(format!("answer-{epoch}.txt"));
        fs::write(&path, &reply).unwrap();
        self.prod
            .handles()
            .file_task_at_epoch(
                T1,
                &format!("agent:{seat}"),
                &[value_of(&json!({"kind":"answer_no_change","path":path}))],
                &[],
                Some(&reply),
                epoch,
            )
            .unwrap();
        let row = self.store().get("tasks", T1).unwrap().unwrap();
        assert_eq!(row.fields["reportedBy"], value_of(&json!(seat)));
        assert_eq!(row.fields["answerNoChange"], JsonValue::Bool(true));
        assert!(!row.fields.contains_key("reportDeliveries"));
    }

    fn hand_answer_to_spare(&self) {
        self.spare(SPARE, "worker");
        let data = self.prod.data_dir();
        let seat = data.join("worktrees").join(PROJECT).join("spare");
        git(
            &data.join("repo"),
            &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
        );
        git(
            &seat,
            &[
                "checkout",
                "-q",
                "-b",
                &format!("wefton/{}/spare", &PROJECT[..16]),
            ],
        );
        self.edit(
            "agents",
            SPARE,
            json!({"name":"spare","worktree":seat,"base":self.main}),
        );
        let out = run(
            &self.prod,
            &[
                "task",
                "hand-over",
                T1,
                "--agent",
                SPARE,
                "--actor",
                HUMAN,
                "--project",
                PROJECT,
            ],
        );
        assert!(out.status.success(), "{}", show(&out));
        let row = self.store().get("tasks", T1).unwrap().unwrap();
        assert_eq!(row.fields["state"], value_of(&json!("ASSIGNED")));
        assert_eq!(row.fields["assignee"], value_of(&json!(SPARE)));
        assert_eq!(row.fields["ownerEpoch"], value_of(&json!(1)));
    }

    fn renew_answer(&self) {
        let out = run(
            &self.prod,
            &[
                "leader",
                "renew",
                "--agent",
                LEADER,
                "--actor",
                &format!("agent:{LEADER}"),
                "--project",
                PROJECT,
            ],
        );
        assert!(out.status.success(), "{}", show(&out));
    }

    fn assert_answer_once(&self, rev: u64, reporter: &str, holder: &str, answer: &str) {
        let mut first = None;
        for _ in 0..2 {
            self.renew_answer();
            let row = self.store().get("tasks", T1).unwrap().unwrap();
            assert_eq!(
                row.fields["state"],
                value_of(&json!("DONE")),
                "{:?}",
                row.fields
            );
            assert_eq!(row.fields["assignee"], value_of(&json!(holder)));
            assert_eq!(row.fields["reportedBy"], value_of(&json!(reporter)));
            assert_eq!(row.fields["reportRevision"], value_of(&json!(rev)));
            assert_eq!(row.fields["tip"], JsonValue::Null);
            let JsonValue::Object(receipts) = &row.fields["reportDeliveries"] else {
                panic!()
            };
            assert_eq!(receipts.len(), 1);
            let msg = self
                .store()
                .get("messages", &format!("auto-review:{T1}:{rev}:delivery"))
                .unwrap()
                .unwrap();
            assert_eq!(msg.fields["to"], value_of(&json!(LEADER)));
            let body = format!("{:?}", msg.fields["body"]);
            assert!(
                body.contains(answer) && body.contains("No change: yes"),
                "{body}"
            );
            if let Some(old) = first.replace((receipts.clone(), msg.version)) {
                assert_eq!(old, (receipts.clone(), msg.version));
            }
        }
    }
}

#[test]
fn real_iso_forceclose_r5_answer_survives_handover_before_delivery() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    rig.hand_answer_to_spare();
    rig.commit();
    rig.commit_in("spare", "unrelated.txt");
    rig.assert_answer_once(1, WORKER, SPARE, "The width is seven.");
}

#[test]
fn real_iso_forceclose_r5_new_holder_answers_before_delivery() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    rig.hand_answer_to_spare();
    rig.file_answer(SPARE, 1, "The width is eleven.");
    rig.commit_in("spare", "unrelated.txt");
    rig.assert_answer_once(2, SPARE, SPARE, "The width is eleven.");
    assert!(
        rig.store()
            .get("messages", &format!("auto-review:{T1}:1:delivery"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn real_iso_forceclose_r5_reused_seat_keeps_the_filed_answer() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    rig.commit();
    rig.assert_answer_once(1, WORKER, WORKER, "The width is seven.");
}

#[test]
fn real_iso_forceclose_r5_handover_keeps_review_policy_and_fences_late_report() {
    let rig = seed(false);
    rig.edit(
        "tasks",
        T1,
        json!({"tier":"T2","reviewPlan":{"review":"full"}}),
    );
    rig.file_answer(WORKER, 0, "The width is seven.");
    rig.hand_answer_to_spare();
    let late = run(
        &rig.prod,
        &[
            "task",
            "report",
            T1,
            "--actor",
            &format!("agent:{WORKER}"),
            "--project",
            PROJECT,
            "--owner-epoch",
            "0",
            "--summary",
            "done",
            "--json",
        ],
    );
    assert!(!late.status.success(), "{}", show(&late));
    assert!(show(&late).contains("task_owner_fenced"), "{}", show(&late));
    rig.assert_answer_once(1, WORKER, SPARE, "The width is seven.");
    let msg = rig
        .store()
        .get("messages", &format!("auto-review:{T1}:1:delivery"))
        .unwrap()
        .unwrap();
    assert!(format!("{:?}", msg.fields["body"]).contains("unreviewed (t3-only)"));
}

#[test]
fn real_iso_forceclose_r5_partial_from_new_holder_supersedes_answer() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    rig.hand_answer_to_spare();
    let partial = run(
        &rig.prod,
        &[
            "task",
            "report",
            T1,
            "--actor",
            &format!("agent:{SPARE}"),
            "--project",
            PROJECT,
            "--owner-epoch",
            "1",
            "--summary",
            "PARTIAL checking the width",
        ],
    );
    assert!(partial.status.success(), "{}", show(&partial));
    rig.renew_answer();
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["reportedBy"], value_of(&json!(SPARE)));
    assert_eq!(row.fields["reportRevision"], value_of(&json!(2)));
    assert_ne!(
        row.fields.get("answerNoChange"),
        Some(&JsonValue::Bool(true))
    );
    assert_ne!(row.fields["state"], value_of(&json!("DONE")));
    assert!(!row.fields.contains_key("reportDeliveries"));
}

#[test]
fn real_iso_forceclose_r5_unconfirmed_answer_stays_open_with_one_working_command() {
    for moved in [false, true] {
        let rig = seed(false);
        rig.file_answer(WORKER, 0, "The width is seven.");
        let expected = if moved {
            rig.hand_answer_to_spare();
            rig.edit("tasks", T1, json!({"reportedBy":REVIEWER}));
            format!("wefton message send {SPARE}")
        } else {
            let tip = rig.commit();
            rig.edit("tasks", T1, json!({"tip":tip}));
            format!("wefton task return {T1} --reason")
        };
        rig.renew_answer();
        let row = rig.store().get("tasks", T1).unwrap().unwrap();
        let state = if moved { "ASSIGNED" } else { "REPORTED" };
        assert_eq!(row.fields["state"], value_of(&json!(state)));
        assert_ne!(
            row.fields.get("answerNoChange"),
            Some(&JsonValue::Bool(true))
        );
        let msg = rig
            .store()
            .get("messages", &format!("auto-review:{T1}:1:delivery"))
            .unwrap()
            .unwrap();
        let body = format!("{:?}", msg.fields["body"]);
        assert!(
            body.contains("The width is seven.") && body.contains(&expected),
            "{body}"
        );
        assert!(!body.contains("No change: yes"));
        rig.renew_answer();
        assert_eq!(
            row.version,
            rig.store().get("tasks", T1).unwrap().unwrap().version
        );
        let inbox = run(
            &rig.prod,
            &["inbox", "--project", PROJECT, "--actor", HUMAN],
        );
        assert!(
            inbox.status.success() && show(&inbox).contains(&expected),
            "{}",
            show(&inbox)
        );
        let shown = run(
            &rig.prod,
            &["task", "show", T1, "--project", PROJECT, "--actor", HUMAN],
        );
        assert!(shown.status.success(), "{}", show(&shown));
        let view = String::from_utf8(shown.stdout).unwrap();
        let commands: Vec<_> = view
            .lines()
            .filter_map(|line| line.strip_prefix("next: "))
            .collect();
        assert_eq!(commands.len(), 1, "{view}");
        assert!(commands[0].starts_with(&expected), "{view}");
        let settled = run_printed(commands[0]);
        assert!(settled.status.success(), "{}", show(&settled));
        assert_eq!(
            rig.store().get("tasks", T1).unwrap().unwrap().fields["state"],
            value_of(&json!(if moved { "ASSIGNED" } else { "IN_PROGRESS" }))
        );
    }
}

#[test]
fn real_iso_forceclose_r5_reviewed_answer_uses_the_reviewed_base_after_handover() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    let request = rig.assign(REVIEWER, &[]);
    rig.record(&request, "PASS");
    rig.hand_answer_to_spare();
    let other = rig.commit_in("spare", "unrelated.txt");
    rig.renew_answer();
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(
        row.fields["state"],
        value_of(&json!("DONE")),
        "{:?}",
        row.fields
    );
    assert_ne!(row.fields["tip"], value_of(&json!(other)));
    let msg = rig
        .store()
        .get("messages", &format!("auto-review:{T1}:1:delivery"))
        .unwrap()
        .unwrap();
    let body = format!("{:?}", msg.fields["body"]);
    assert!(
        body.contains("No change: yes") && body.contains("PASS by"),
        "{body}"
    );
}

#[test]
fn real_iso_leadflow_answer_promote_and_verify_point_to_close() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let rig = seed(false);
    let store = rig
        .prod
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", T1, None, &mut |row| {
            row.fields
                .insert("state".into(), value_of(&json!("REPORTED")));
            row.fields.insert("tier".into(), value_of(&json!("T0")));
            row.fields
                .insert("answerNoChange".into(), JsonValue::Bool(true));
            row.fields.insert("tip".into(), JsonValue::Null);
            row.fields
                .insert("reportRevision".into(), value_of(&json!(1)));
            row.fields.insert(
                "reviews".into(),
                value_of(&json!([{
                    "id": "review-answer", "reportRevision": 1, "verdict": "PASS",
                    "reviewerAgentId": REVIEWER, "reviewedOid": rig.main
                }])),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let args = ["--task", T1, "--project", PROJECT, "--actor", HUMAN];
    let promote = run(
        &rig.prod,
        &[
            &["review", "promote", "--expect-main", &rig.main][..],
            &args,
        ]
        .concat(),
    );
    assert!(!promote.status.success(), "{}", show(&promote));
    assert!(
        show(&promote).contains("answer_no_change"),
        "{}",
        show(&promote)
    );
    // Verification sees a fresh PASS on the live, unchanged base. That
    // base is not a new commit to promote.
    let verify = run(&rig.prod, &[&["review", "verify"][..], &args].concat());
    assert!(verify.status.success(), "{}", show(&verify));
    for out in [&promote, &verify] {
        let shown = show(out);
        assert!(
            shown.contains(&format!("next: wefton task close {T1}"))
                && !shown.contains("review assign")
                && !shown.contains("next: wefton review promote"),
            "{shown}"
        );
    }
}

#[test]
fn real_iso_reviewed_answer_closes_after_the_worker_moves() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    let request = rig.assign(REVIEWER, &[]);
    rig.record(&request, "PASS");
    rig.commit();
    let closed = run(
        &rig.prod,
        &["task", "close", T1, "--actor", HUMAN, "--project", PROJECT],
    );
    assert!(closed.status.success(), "{}", show(&closed));
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["state"], value_of(&json!("DONE")));
    assert_eq!(row.fields["answerNoChange"], JsonValue::Bool(true));
    let verify = run(
        &rig.prod,
        &[
            "review",
            "verify",
            "--task",
            T1,
            "--actor",
            HUMAN,
            "--project",
            PROJECT,
        ],
    );
    assert!(
        verify.status.success() && show(&verify).contains("answer saved"),
        "{}",
        show(&verify)
    );
    let after = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(after.fields["tip"], row.fields["tip"]);
    assert_eq!(after.fields["answerNoChange"], JsonValue::Bool(true));
}

#[test]
fn real_iso_verify_keeps_the_reviewed_answer_after_reuse() {
    let rig = seed(false);
    rig.file_answer(WORKER, 0, "The width is seven.");
    let request = rig.assign(REVIEWER, &[]);
    rig.record(&request, "PASS");
    let before = rig.store().get("tasks", T1).unwrap().unwrap();
    rig.commit();
    let verify = run(
        &rig.prod,
        &[
            "review",
            "verify",
            "--task",
            T1,
            "--actor",
            HUMAN,
            "--project",
            PROJECT,
        ],
    );
    assert!(
        verify.status.success() && show(&verify).contains(&format!("next: wefton task close {T1}")),
        "{}",
        show(&verify)
    );
    let after = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(after.fields["tip"], before.fields["tip"]);
    assert!(!after.fields.contains_key("reviewInvalidations"));
}

#[test]
fn real_iso_acceptance_answer_alone_stays_assigned_until_a_commit() {
    use wefton_feature_ports::messages::MessageService;
    let rig = seed(false);
    rig.edit(
        "tasks",
        T1,
        json!({"acceptanceCommands":{"acceptance.1":["true"]}}),
    );
    let reply = format!("Seven.\nNothing to commit\nTASK_REPORT {T1}: COMPLETE");
    let path = rig.prod.data_dir().join("answer.txt");
    fs::write(&path, &reply).unwrap();
    let err = rig
        .prod
        .handles()
        .file_task_at_epoch(
            T1,
            &format!("agent:{WORKER}"),
            &[value_of(&json!({"kind":"answer_no_change","path":path}))],
            &[],
            Some(&reply),
            0,
        )
        .unwrap_err();
    assert!(
        err.message.contains("Commit the work") && err.message.contains("驗收"),
        "{err:?}"
    );
    let row = rig.store().get("tasks", T1).unwrap().unwrap();
    assert_eq!(row.fields["state"], value_of(&json!("ASSIGNED")));
    assert!(!row.fields.contains_key("reportRevision"));
}
