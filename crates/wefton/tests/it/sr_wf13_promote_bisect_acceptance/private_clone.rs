//! Promotion when main is checked out: a commit that only the worker's private
//! clone holds, and a registered repository that is a linked worktree.

use super::*;
use wefton_state_ports::store::InsertRecord;

#[test]
fn checked_out_main_takes_a_commit_from_the_private_clone() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    let name =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &f.project_id).unwrap();
    let branch = format!("refs/heads/{name}");
    let clone = f.data.join("worktrees").join(&f.project_id).join("worker");
    fs::create_dir_all(clone.parent().unwrap()).unwrap();
    f.git(&["clone", "--no-local", ".", clone.to_str().unwrap()]);
    git_in(&clone, &["switch", "-c", &name, &base]);
    fs::write(clone.join("private.txt"), "private").unwrap();
    git_in(&clone, &["add", "private.txt"]);
    git_in(
        &clone,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--message",
            "private",
        ],
    );
    let tip = git_in(&clone, &["rev-parse", "HEAD"]);
    f.project
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .extend(fields(json!({"worktree": clone, "base": base})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.approve(TASK, Some(&tip));
    f.project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend(fields(json!({"tip": tip})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.git(&["switch", "main"]);
    let out = f
        .command(
            "promote",
            &[
                "--task",
                TASK,
                "--integration-ref",
                &branch,
                "--expect-main",
                &base,
            ],
            HUMAN,
        )
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    for result in [
        out,
        f.command("promote", &["--task", TASK, "--expect-main", &base], HUMAN)
            .output()
            .unwrap(),
    ] {
        let answer = transcript(&result);
        assert!(
            result.status.success()
                && answer.contains("no project check was run")
                && answer.contains(&format!(
                    "wefton project checks set --project {}",
                    f.project_id
                )),
            "{answer}"
        );
    }
    let inbox = f.project.list("leader-inbox", &|_| true).unwrap();
    assert_eq!(
        format!("{inbox:?}").matches("promoted_unchecked").count(),
        1
    );
    f.main_is(&tip);
    assert_eq!(
        fs::read_to_string(f.repo.join("private.txt")).unwrap(),
        "private"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn registered_linked_worktree_promotes_and_names_a_stale_ref_lock() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let link = f.repo.parent().unwrap().join("registered");
    f.git(&["worktree", "add", link.to_str().unwrap(), "main"]);
    // The row the person's open would have stored for this linked worktree.
    let common = f.repo.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    store(&f.data)
        .update("projects", &f.project_id, None, &mut |row| {
            row.fields.extend(fields(json!({"repo": link})));
            row.fields.insert(
                wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.into(),
                stored.json(),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let lock = f.repo.join(".git/refs/heads/main.lock");
    fs::write(&lock, "").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_main_moved",
        "could not be locked",
        "無法鎖定",
    );
    f.main_is(&base);
    fs::remove_file(lock).unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(git_in(&link, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn checked_out_main_takes_a_batch_of_two() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("first.txt"), "one").unwrap();
    let first = f.tip(&base, INTEGRATION, "first");
    f.approve(TASK, Some(&first));
    fs::write(f.repo.join("second.txt"), "two").unwrap();
    let second = f.tip(&first, SECOND, "second");
    f.approve(TASK_TWO, Some(&second));

    // One batch holding both, gated on the combined tip.
    let other = f
        .project
        .get("integration-batches", "second")
        .unwrap()
        .unwrap();
    let pick = |row: &wefton_state_ports::store::StoredRecord, key: &str| match row.fields.get(key)
    {
        Some(JsonValue::Array(values)) => values.clone(),
        other => panic!("{key}: {other:?}"),
    };
    let members_of =
        |row: &wefton_state_ports::store::StoredRecord| match row.fields.get("snapshot") {
            Some(JsonValue::Object(snapshot)) => match snapshot.get("members") {
                Some(JsonValue::Array(values)) => values.clone(),
                other => panic!("members: {other:?}"),
            },
            other => panic!("snapshot: {other:?}"),
        };
    f.project
        .update("integration-batches", "first", None, &mut |row| {
            for key in ["members", "reviewedOids", "memberBases"] {
                let mut values = pick(row, key);
                values.extend(pick(&other, key));
                row.fields.insert(key.into(), JsonValue::Array(values));
            }
            let mut snapshot_members = members_of(row);
            snapshot_members.extend(members_of(&other));
            if let Some(JsonValue::Object(snapshot)) = row.fields.get_mut("snapshot") {
                snapshot.insert("members".into(), JsonValue::Array(snapshot_members));
            }
            row.fields
                .insert("stackedTip".into(), JsonValue::String(second.clone()));
            if let Some(JsonValue::Array(checks)) = row.fields.get_mut("checks") {
                for check in checks {
                    if let JsonValue::Object(check) = check {
                        check.insert("tip".into(), JsonValue::String(second.clone()));
                    }
                }
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.project
        .delete("integration-batches", "second", Some(other.version))
        .unwrap();
    f.git(&["update-ref", INTEGRATION, &second]);
    f.git(&["switch", "main"]);
    let version = f
        .project
        .get("integration-batches", "first")
        .unwrap()
        .unwrap()
        .version
        .to_string();
    let out = f
        .command(
            "promote",
            &[
                "--batch",
                "first",
                "--version",
                &version,
                "--expect-main",
                &base,
                "--expect-tip",
                &second,
            ],
            HUMAN,
        )
        .output()
        .unwrap();
    expect(&out, true, "batch_promoted", "Promoted batch", "已推進批次");
    f.main_is(&second);
    assert_eq!(fs::read_to_string(f.repo.join("first.txt")).unwrap(), "one");
    assert_eq!(
        fs::read_to_string(f.repo.join("second.txt")).unwrap(),
        "two"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

/// One seat's finished work after a rework: the commits are only in its
/// private copy, main is checked out and clean.
#[test]
fn checked_out_main_takes_reworked_work_from_the_private_clone() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    let name =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &f.project_id).unwrap();
    let clone = f.data.join("worktrees").join(&f.project_id).join("worker");
    fs::create_dir_all(clone.parent().unwrap()).unwrap();
    f.git(&["clone", "--no-local", ".", clone.to_str().unwrap()]);
    git_in(&clone, &["switch", "-c", &name, &base]);
    let commit = |file: &str, text: &str| {
        fs::write(clone.join(file), text).unwrap();
        git_in(&clone, &["add", file]);
        git_in(
            &clone,
            &[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--message",
                text,
            ],
        );
        git_in(&clone, &["rev-parse", "HEAD"])
    };
    let first = commit("work.txt", "first try");
    let tip = commit("work.txt", "reworked");
    f.project
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .extend(fields(json!({"worktree": clone, "base": base})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.approve(TASK, Some(&tip));
    f.project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend(fields(json!({
                "tip": tip, "reportRevision": 2, "reworkRound": 1,
                "reviews": [
                    {"id":"review-first", "verdict":"FAIL", "reportRevision":1,
                     "reviewerAgentId":LEADER, "reviewedOid":first},
                    {"id":"review-second", "verdict":"PASS", "reportRevision":2,
                     "reviewerAgentId":LEADER, "reviewedOid":tip}
                ]
            })));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.git(&["switch", "main"]);
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &base], HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(
        fs::read_to_string(f.repo.join("work.txt")).unwrap(),
        "reworked"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

/// Two seats started from the same main; the other one's work landed first.
/// This seat's commit is only in its private copy and its base is older than
/// main.
fn seat_behind_main(file: &str) -> (Fixture, String, String) {
    seats(None, file)
}

/// `shared` is a file both seats change, far enough apart not to conflict.
fn seats(shared: Option<&str>, file: &str) -> (Fixture, String, String) {
    let f = Fixture::seeded(None);
    let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n8\n{last}\n");
    if let Some(shared) = shared {
        fs::write(f.repo.join(shared), lines("1", "9")).unwrap();
        f.git(&["switch", "main"]);
        f.git(&["add", shared]);
        f.git(&["commit", "--message", "shared file"]);
    }
    let base = match shared {
        Some(_) => f.git(&["rev-parse", "HEAD"]),
        None => f.base.clone(),
    };
    let name =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &f.project_id).unwrap();
    let clone = f.data.join("worktrees").join(&f.project_id).join("worker");
    fs::create_dir_all(clone.parent().unwrap()).unwrap();
    f.git(&["clone", "--no-local", ".", clone.to_str().unwrap()]);
    git_in(&clone, &["switch", "-c", &name, &base]);
    let second = match shared {
        Some(_) => lines("1", "second seat"),
        None => "second seat".to_owned(),
    };
    fs::write(clone.join(file), second).unwrap();
    git_in(&clone, &["add", file]);
    git_in(
        &clone,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--message",
            "second seat",
        ],
    );
    let tip = git_in(&clone, &["rev-parse", "HEAD"]);
    f.project
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .extend(fields(json!({"worktree": clone, "base": base})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.approve(TASK, Some(&tip));
    f.project
        .update("tasks", TASK, None, &mut |row| {
            row.fields
                .extend(fields(json!({"tip": tip, "assignedBase": base})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.git(&["switch", "main"]);
    let (first, content) = match shared {
        Some(shared) => (shared, lines("first seat", "9")),
        None => ("first.txt", "first seat".to_owned()),
    };
    fs::write(f.repo.join(first), content).unwrap();
    f.git(&["add", first]);
    f.git(&["commit", "--message", "first seat"]);
    let main = f.git(&["rev-parse", "HEAD"]);
    (f, main, tip)
}

#[test]
fn second_seat_behind_main_lands_on_the_current_main() {
    let (f, main, tip) = seat_behind_main("second.txt");
    f.project.update("tasks", TASK, None, &mut |row| {
        row.fields.extend(fields(json!({
            "runnerEvidence":{"reportRevision":1,"acceptanceCommit":tip,"outcome":"passed"},
            "checks":[{"name":"acceptance.1","runId":"acceptance-run","argv":["python3","check.py"],"exitCode":0}]
        })));
        Ok(None)
    }).unwrap();
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_said(&f, &out);
    let landed = f.git(&["rev-parse", "refs/heads/main"]);
    assert_ne!(landed, tip);
    let again = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    assert!(again.status.success(), "{}", transcript(&again));
    let shown = Fixture::installed()
        .args([
            "task",
            "show",
            TASK,
            "--project",
            &f.project_id,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(shown.status.success(), "{}", transcript(&shown));
    let row: Value = serde_json::from_slice(&shown.stdout).unwrap();
    let summary = row["checkSummary"].as_str().unwrap();
    assert!(
        summary.contains(&format!("Replayed onto {main} as {landed}")),
        "{summary}"
    );
    assert!(
        summary.contains(&format!(
            "ran python3 check.py on {tip}; reviewed by {LEADER}"
        )),
        "{summary}"
    );
    assert!(
        summary.contains("no review recorded for the landed commit"),
        "{summary}"
    );
    assert!(
        summary.contains("No separate acceptance rerun recorded"),
        "{summary}"
    );
    assert!(!summary.contains("nothing was run"), "{summary}");
    for result in [&out, &again] {
        assert!(
            transcript(result).contains(summary),
            "{}",
            transcript(result)
        );
    }
    assert_eq!(f.git(&["rev-parse", "refs/heads/main^"]), main);
    assert_eq!(
        fs::read_to_string(f.repo.join("first.txt")).unwrap(),
        "first seat"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("second.txt")).unwrap(),
        "second seat"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn a_retired_worker_does_not_stop_a_promotion_or_its_notice() {
    let (f, main, _) = seat_behind_main("second.txt");
    f.project
        .update("agents", WORKER, None, &mut |row| {
            row.fields.extend(fields(json!({"status": "RETIRED"})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_said(&f, &out);
}

#[test]
fn promotion_waits_beyond_a_full_notice_page_and_rejects_a_different_base() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, peek_result, plan_seen};
    let (f, main, tip) = seat_behind_main("second.txt");
    let project = &f.project_id;
    for i in 0..64 {
        let notice = Notice {
            id: format!("earlier-{i}"),
            kind: "test".into(),
            agent: String::new(),
            text: "earlier".into(),
            at_ms: i,
        };
        let change = enqueue(&f.project, project, notice).unwrap();
        f.project.commit_batch(&[change]).unwrap();
    }
    let promote = |base: &str| {
        f.command("promote", &["--task", TASK, "--expect-main", base], HUMAN)
            .output()
            .unwrap()
    };
    let out = promote(&main);
    assert!(out.status.success(), "{}", transcript(&out));
    let landed = f.git(&["rev-parse", "refs/heads/main"]);
    assert_ne!(landed, tip);
    let wrong = promote(&tip);
    assert!(
        !wrong.status.success() && !transcript(&wrong).contains("already_promoted"),
        "{}",
        transcript(&wrong)
    );
    assert_eq!(f.git(&["rev-parse", "refs/heads/main"]), landed);
    let (first, more) = peek_result(&f.project, project).unwrap();
    assert_eq!((first.len(), more), (64, 1));
    let mut changes = Vec::new();
    plan_seen(
        &f.project,
        project,
        &first.iter().collect::<Vec<_>>(),
        more,
        &[],
        &mut changes,
    )
    .unwrap();
    f.project.commit_batch(&changes).unwrap();
    let (second, more) = peek_result(&f.project, project).unwrap();
    assert_eq!((second.len(), more), (1, 0));
    assert_eq!(second[0].kind, "promoted_unchecked");
    assert!(second[0].text.contains(TASK));
}

#[test]
fn a_notice_that_cannot_be_written_is_recorded_and_main_still_moves() {
    let (f, main, _) = seat_behind_main("second.txt");
    // An inbox nobody can read: the notice cannot be added to it.
    f.project
        .insert(
            "leader-inbox",
            &InsertRecord {
                id: f.project_id.clone(),
                fields: fields(json!({"pending": "unreadable"})),
            },
        )
        .unwrap();
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_ne!(f.git(&["rev-parse", "refs/heads/main"]), main);
    let batches = f.project.list("integration-batches", &|_| true).unwrap();
    assert!(
        batches
            .iter()
            .any(|row| row.fields.contains_key("noticeNotSent")),
        "{batches:?}"
    );
}

#[test]
fn a_check_owed_for_another_platform_does_not_refuse_the_single_promote() {
    let (f, main, _) = seat_behind_main("second.txt");
    store(&f.data)
        .update("projects", &f.project_id, None, &mut |row| {
            row.fields.extend(fields(json!({"policy": {
                "required_checks": ["wintest"],
                "sandbox_checks": {"wintest": {"argv": ["sh", "./win.sh"], "wall_s": 30}},
                "integration": {"owedChecks": [{"id": "wintest", "platform": "windows"}]}
            }})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_ne!(f.git(&["rev-parse", "refs/heads/main"]), main);
}

#[test]
fn only_a_leader_with_a_live_lease_can_promote() {
    let leader = format!("agent:{LEADER}");
    for (expired, taken_over) in [(true, false), (false, true), (false, false)] {
        let (f, main, _) = seat_behind_main("second.txt");
        // A data folder in use has its audit log; a renewal is never the
        // first thing that makes the folder.
        let log = f.data.join("audit.log");
        if !log.exists() {
            fs::write(&log, "").unwrap();
        }
        f.project
            .update("leases", &f.project_id, None, &mut |row| {
                if expired {
                    row.fields
                        .extend(fields(json!({"expiresAt": "2020-01-01T00:00:00.000Z"})));
                }
                if taken_over {
                    row.fields
                        .extend(fields(json!({"leaderId": "another-leader"})));
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
        let out = f
            .command(
                "promote",
                &["--task", TASK, "--expect-main", &main],
                &leader,
            )
            .output()
            .unwrap();
        let text = transcript(&out);
        if expired {
            assert!(
                !out.status.success() && text.contains(&format!("leader renew --agent {LEADER}")),
                "{text}"
            );
            f.main_is(&main);
        } else if taken_over {
            assert!(!out.status.success());
            assert!(text.contains("promote_actor_forbidden"), "{text}");
            f.main_is(&main);
        } else {
            assert!(out.status.success(), "{text}");
            assert_ne!(f.git(&["rev-parse", "refs/heads/main"]), main);
        }
    }
}

#[test]
fn second_seat_in_conflict_goes_back_to_the_worker() {
    let (f, main, _) = seat_behind_main("first.txt");
    let out = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    let text = transcript(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("join_sent"), "{text}");
    f.main_is(&main);
    assert_eq!(
        fs::read_to_string(f.repo.join("first.txt")).unwrap(),
        "first seat"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let task = f.project.get("tasks", TASK).unwrap().unwrap();
    let messages = f.project.list("messages", &|_| true).unwrap();
    // The work goes back to its worker, with the reason.
    assert_eq!(
        task.fields.get("state"),
        Some(&JsonValue::String("IN_PROGRESS".into()))
    );
    assert!(messages.iter().any(|row| {
        row.fields.get("to") == Some(&JsonValue::String(WORKER.into()))
            && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("join_request".into())))
    }));
}

/// The answer, the task and the leader's notice all say no check was run.
fn assert_said(f: &Fixture, out: &Output) {
    let answer = transcript(out);
    for part in [
        "no project check was run after it",
        "未執行任何專案檢查",
        "wefton project checks set",
    ] {
        assert!(answer.contains(part), "{part}: {answer}");
    }
    let task = f.project.get("tasks", TASK).unwrap().unwrap();
    assert!(
        task.fields.contains_key("promotedUnchecked"),
        "{:?}",
        task.fields
    );
    let inbox = f.project.list("leader-inbox", &|_| true).unwrap();
    assert!(
        format!("{inbox:?}").contains("promoted_unchecked"),
        "{inbox:?}"
    );
}

#[test]
fn same_file_changed_on_main_needs_a_check_or_the_leaders_word() {
    let (f, main, original) = seats(Some("shared.txt"), "shared.txt");
    let held = f
        .command("promote", &["--task", TASK, "--expect-main", &main], HUMAN)
        .output()
        .unwrap();
    let text = transcript(&held);
    assert!(!held.status.success(), "{text}");
    for part in ["batch_no_checks", "--no-check-reason", "--sandbox-checks"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    f.main_is(&main);
    let out = f
        .command(
            "promote",
            &[
                "--task",
                TASK,
                "--expect-main",
                &main,
                "--no-check-reason",
                "read both changes",
            ],
            &format!("agent:{LEADER}"),
        )
        // A leader's session carries its own binding.
        .env("WEFTON_AGENT_ID", LEADER)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_said(&f, &out);
    let answer = transcript(&out);
    assert!(answer.contains("read both changes"));
    assert!(
        answer.contains(&format!("reviewed by {LEADER} on {original}")),
        "{answer}"
    );
    assert!(
        answer.contains("no review recorded for the landed commit"),
        "{answer}"
    );
    let task = f.project.get("tasks", TASK).unwrap().unwrap();
    let Some(JsonValue::Object(record)) = task.fields.get("promotedUnchecked") else {
        panic!("{:?}", task.fields)
    };
    assert_eq!(
        record.get("by"),
        Some(&JsonValue::String(format!("agent:{LEADER}")))
    );
    let landed = fs::read_to_string(f.repo.join("shared.txt")).unwrap();
    assert!(landed.contains("first seat") && landed.contains("second seat"));
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn livesmall_slow_promote_names_the_active_check_on_stderr() {
    let (f, _, _) = seat_behind_main("second.txt");
    fs::write(f.repo.join("quick-check.sh"), "exit 0\n").unwrap();
    fs::write(f.repo.join("slow-check.sh"), "exec /bin/sleep 7\n").unwrap();
    f.git(&["add", "quick-check.sh", "slow-check.sh"]);
    f.git(&["commit", "-m", "stand-in checks"]);
    let main = f.git(&["rev-parse", "refs/heads/main"]);
    store(&f.data)
        .update("projects", &f.project_id, None, &mut |row| {
            row.fields.extend(fields(json!({"policy": {
                "required_checks": ["quick", "slow"],
                "checks": {
                    "quick": {"argv": ["sh", "./quick-check.sh"], "wall_s": 20},
                    "slow": {"argv": ["sh", "./slow-check.sh"], "wall_s": 20}
                }
            }})));
            Ok(None)
        })
        .unwrap();
    f.project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend(fields(json!({
                "requiredCheckNames": [],
                "summary": "CHECK runner-e2e: not run (sandbox)"
            })));
            Ok(None)
        })
        .unwrap();
    let verified = f
        .command("verify", &["--task", TASK, "--json"], HUMAN)
        .output()
        .unwrap();
    assert!(
        serde_json::from_slice::<Value>(&verified.stdout).is_ok(),
        "{verified:?}"
    );
    let out = f
        .command(
            "promote",
            &["--task", TASK, "--expect-main", &main, "--json"],
            HUMAN,
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", transcript(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("check 2 of 2 (slow)"), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("promote_succeeded") && !stdout.contains("check 2 of 2"),
        "{stdout}"
    );
    for output in [&verified, &out] {
        let notice = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            notice.matches("not run by anyone: runner-e2e").count(),
            1,
            "{notice}"
        );
    }
}
