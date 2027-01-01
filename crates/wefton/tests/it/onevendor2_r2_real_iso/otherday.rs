//! ACCEPTANCE: a one-vendor installation handles simultaneous work and recovery.

mod harness;

use harness::{Day, main_oid};
use std::fs;
use std::time::Duration;

#[test]
fn real_iso_otherday_default_seats_can_start_without_setting_a_model() {
    let day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    day.ok(&[
        "agent",
        "spawn",
        "--name",
        "writer",
        "--task-title",
        "Trim label text",
    ]);
    day.ok(&[
        "agent",
        "spawn",
        "--role",
        "reviewer",
        "--runtime",
        "openai.codex",
        "--name",
        "critic",
    ]);
    let text = day.ok(&["agent", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    let seats = list["agents"].as_array().unwrap();
    for name in ["writer", "critic"] {
        let seat = seats.iter().find(|row| row["name"] == name).unwrap();
        assert_eq!(seat["canStart"], true, "{seat}");
        assert!(seat["reason"].is_null(), "{seat}");
        assert!(seat["model"].is_null() && seat["level"].is_null(), "{seat}");
    }
    let text = day.ok(&["agent", "list"]);
    assert!(
        !text.contains("model_unknown") && !text.contains(" cell "),
        "{text}"
    );
}

#[test]
fn real_iso_otherday_leader_waits_for_the_assigned_worker() {
    let day = Day::new();
    let task = day.task("label", "T2", "value.txt", None);
    let worker = day.seat("writer", "worker");
    day.ask(&worker, &task);
    let shown = day.ok(&["task", "show", &task]);
    let next = shown
        .lines()
        .find(|line| line.starts_with("next: "))
        .unwrap();
    // The queued ask cannot run until a runner is started.
    assert!(
        next.starts_with("next: wefton runner start --project "),
        "{shown}"
    );
    assert!(!next.contains(&format!("--actor agent:{worker}")), "{next}");
    assert!(!shown.contains("wefton task report "), "{shown}");
}

#[test]
fn real_iso_otherday_one_vendor_and_competing_promotions() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    let reviewer = day.seat("reviewer", "reviewer");
    let first = day.task("alpha", "T2", "value.txt", None);
    let second = day.task("bravo", "T2", "value.txt", None);
    let third = day.task("dependent", "T0", "dependent.txt", Some(&first));
    let one = day.seat("one", "worker");
    let two = day.seat("two", "worker");
    let three = day.seat("three", "worker");
    day.ask(&one, &first);
    day.ask(&two, &second);
    let held = day.ask(&three, &third);
    assert!(
        held.contains(&first),
        "dependency missing from handoff: {held}"
    );
    day.observe("three-handed-in");
    day.start();
    let original = main_oid(&day.env.repo);
    day.capture(&one, "alpha", 0, false);
    day.capture(&two, "bravo", 0, false);
    for seat in [&one, &two] {
        fs::write(day.session_dir(seat).join("let-overlap-finish"), "go\n").unwrap();
    }
    let a = day.capture(&one, "alpha", 0, true);
    let b = day.capture(&two, "bravo", 0, true);
    assert!(a["started"].as_u64() < b["ended"].as_u64());
    assert!(b["started"].as_u64() < a["ended"].as_u64());
    assert!(day.captures(&three).is_empty());
    day.state(&first, "REPORTED");
    day.state(&second, "REPORTED");
    day.capture(&reviewer, "alpha", 0, true);
    day.capture(&reviewer, "bravo", 0, true);
    day.verify(&first);
    day.verify(&second);
    day.observe("overlapping-worker-reports");
    day.ok(&[
        "review",
        "promote",
        "--task",
        &first,
        "--expect-main",
        &original,
    ]);
    let new_main = main_oid(&day.env.repo);
    assert_ne!(new_main, original);
    let stale = day.call(&[
        "review",
        "promote",
        "--task",
        &second,
        "--expect-main",
        &original,
    ]);
    assert!(!stale.0, "stale main accepted: {stale:?}");
    let current = day.call(&[
        "review",
        "promote",
        "--task",
        &second,
        "--expect-main",
        &new_main,
    ]);
    assert!(
        !current.0,
        "overlapping change accepted without resolution: {current:?}"
    );
    assert_eq!(main_oid(&day.env.repo), new_main);
    day.observe("second-promotion-refused");
    let join = day.capture(&two, "bravo", 1, true);
    let brief = join["prompt"].as_str().unwrap();
    assert!(
        brief.contains(&new_main) && brief.contains("value.txt"),
        "{join}"
    );
    assert!(
        join["reply"]
            .as_str()
            .unwrap()
            .contains("otherday-bravo join tip="),
        "{join}"
    );
    day.state(&second, "REPORTED");
    day.observe("conflict-resolved-in-seat");
    day.ok(&["task", "close", &first]);
    day.capture(&three, "dependent", 0, true);
    day.state(&third, "REPORTED");
    day.observe("dependency-released");
}

#[test]
fn real_iso_otherday_reviewer_repair_and_three_failures() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    let worker = day.seat("one", "worker");
    let loop_worker = day.seat("two", "worker");
    let reviewer = day.seat("reviewer", "reviewer");
    let task = day.task("repair", "T2", "value.txt", None);
    day.ask(&worker, &task);
    day.start();
    let repair = day.capture(&reviewer, "repair", 0, true);
    assert!(
        repair["reply"].as_str().unwrap().contains("check exit=1"),
        "{repair}"
    );
    day.observe("reviewer-repair-red");
    day.wait(
        "the host reruns the reviewer's check",
        Duration::from_secs(14),
        || {
            let (verified, text) = day.call(&["review", "verify", "--task", &task]);
            (!verified && text.contains("required_checks_failed")).then_some(())
        },
    );
    let repeat = day.task("three-fails", "T2", "three-fails.txt", None);
    day.ask(&loop_worker, &repeat);
    for round in 0..3 {
        let fail = day.capture(&reviewer, "three-fails", round, true);
        assert!(
            fail["reply"].as_str().unwrap().starts_with("VERDICT FAIL"),
            "{fail}"
        );
        let expected_round = format!("round: {}", round + 1);
        assert!(
            fail["prompt"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line == expected_round),
            "{fail}"
        );
        day.wait("stored FAIL", Duration::from_secs(18), || {
            let task = day.row("tasks", &repeat)?;
            let count: usize = harness::field(&task, "tierFailCount")?.parse().ok()?;
            (count > round).then_some(())
        });
        day.observe(&format!("review-fail-{}", round + 1));
    }
}

#[test]
fn real_iso_otherday_limits_reset_for_worker_and_reviewer() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    let worker = day.seat("one", "worker");
    let review_author = day.seat("two", "worker");
    let reviewer = day.seat("reviewer", "reviewer");
    day.start();
    for (role, seat, assignee, tier) in [
        ("worker", &worker, &worker, "T0"),
        ("reviewer", &reviewer, &review_author, "T2"),
    ] {
        let case = format!("{role}-quota");
        let task = day.task(&case, tier, &format!("{case}.txt"), None);
        day.ask(assignee, &task);
        let limited = day.capture(seat, &case, 0, false);
        assert!(limited["reset"].is_u64(), "{limited}");
        day.observe(&format!("{role}-limit"));
        let resumed = day.capture(seat, &case, 1, true);
        assert!(resumed["reset"].is_null(), "{resumed}");
        assert!(resumed["started_at"].as_u64() >= limited["reset"].as_u64());
        assert!(
            resumed["prompt"].as_str().unwrap().contains(&task),
            "{resumed}"
        );
        day.report_once(&task);
        if role == "reviewer" {
            day.verify(&task);
        }
        assert_eq!(
            day.captures(seat)
                .iter()
                .filter(|v| v["case"] == case)
                .count(),
            2
        );
        day.observe(&format!("{role}-after-reset"));
    }
}

#[test]
fn real_iso_otherday_dispatcher_retries_after_vendor_reset() {
    let mut day = Day::new();
    let worker = day.seat("dispatch-target", "worker");
    let dispatcher = day.seat("dispatch", "dispatcher");
    let task = day.task("dispatcher-quota", "T0", "dispatcher-quota.txt", None);
    day.ask(&dispatcher, &task);
    day.start();
    let limited = day.capture(&dispatcher, "dispatcher-quota", 0, false);
    assert!(limited["reset"].is_u64(), "{limited}");
    day.observe("dispatcher-limit");
    day.wait(
        "dispatcher quota hold expires",
        Duration::from_secs(20),
        || {
            let running = day.ok(&["runner", "status"]);
            running
                .contains("Quota holds / 配額保留: none")
                .then_some(())
        },
    );
    day.observe("dispatcher-after-reset");
    let resumed = day.capture(&dispatcher, "dispatcher-quota", 1, true);
    assert!(resumed["started_at"].as_u64() >= limited["reset"].as_u64());
    let reported = day.report_once(&task);
    assert_eq!(
        harness::field(&reported, "assignee").as_deref(),
        Some(worker.as_str())
    );
}

#[test]
fn real_iso_otherday_printed_quota_clear_command_runs() {
    let mut day = Day::new();
    let worker = day.seat("one", "worker");
    let task = day.task("worker-quota", "T0", "worker-quota.txt", None);
    day.ask(&worker, &task);
    day.start();
    day.capture(&worker, "worker-quota", 0, false);
    let command = day.wait(
        "printed quota-clear command",
        Duration::from_secs(7),
        || {
            let text = day.ok(&["runner", "status"]);
            text.split_once("to release now: ")
                .and_then(|(_, command)| command.split_once(" / "))
                .map(|(command, _)| command.replace("human:<name>", "human:test"))
        },
    );
    let words = crate::docs_common::tokenize(&command);
    let args: Vec<_> = words.iter().skip(1).map(String::as_str).collect();
    let (ok, output) = day.raw(&args);
    assert!(ok, "printed command {command:?} failed: {output}");
}

#[test]
fn real_iso_otherday_status_recognizes_the_live_runner() {
    let mut day = Day::new();
    let worker = day.seat("one", "worker");
    let task = day.task("interrupted", "T0", "interrupted.txt", None);
    day.ask(&worker, &task);
    let (ok, stopped) = day.raw(&["status", "--human"]);
    assert!(ok && stopped.contains("runner not running"), "{stopped}");
    day.start();
    day.capture(&worker, "interrupted", 0, false);
    let runner = day.ok(&["runner", "status"]);
    assert!(runner.contains("\"alive\":true"), "{runner}");
    let (ok, status) = day.raw(&["status", "--human"]);
    assert!(ok);
    assert!(!status.contains("runner not running"), "{status}");
}

#[test]
fn real_iso_otherday_handover_cancel_retire_and_change_mode() {
    let mut day = Day::new();
    let one = day.seat("one", "worker");
    let two = day.seat("two", "worker");
    let three = day.seat("three", "worker");
    let returned = day.task("returned", "T2", "returned.txt", None);
    day.ask(&one, &returned);
    day.ok(&["task", "hand-over", &returned, "--agent", &two]);
    day.observe("taken-from-first-seat");
    let cancelled = day.task("cancelled", "T2", "cancelled.txt", None);
    day.ask(&one, &cancelled);
    day.ok(&[
        "task",
        "close",
        &cancelled,
        "--drop",
        "--reason",
        "no longer needed",
    ]);
    day.state(&cancelled, "CANCELLED");
    day.observe("cancelled");
    let retired = day.task("retired", "T2", "retired.txt", None);
    day.ask(&three, &retired);
    // An idle seat that still holds an open task
    // is not retired; the refusal names the handover, and the retire
    // succeeds once the task is handed over.
    let refused = day.call(&["agent", "retire", &three]);
    assert!(
        !refused.0 && refused.1.contains("agent_has_open_tasks"),
        "{refused:?}"
    );
    assert!(
        refused.1.contains(&format!("task hand-over {retired}")),
        "{refused:?}"
    );
    day.ok(&["task", "hand-over", &retired, "--agent", &one]);
    let retirement = day.call(&["agent", "retire", &three]);
    assert!(
        retirement.0 && retirement.1.contains("RETIRED"),
        "{retirement:?}"
    );
    day.observe("retire-with-work");
    day.ok(&["settings", "set", "review.mode", "off"]);
    day.ask(&two, &returned);
    day.start();
    day.capture(&two, "returned", 0, true);
    day.report_once(&returned);
    let delivery = day.delivery(&returned);
    assert!(format!("{:?}", delivery.fields).contains("unreviewed (off)"));
    assert!(day.captures(&one).is_empty());
    day.observe("review-disabled");
}

#[test]
fn real_iso_otherday_handover_notice_matches_receiving_seat() {
    let mut day = Day::new();
    let one = day.seat("one", "worker");
    let two = day.seat("two", "worker");
    let task = day.task("returned", "T2", "returned.txt", None);
    day.ask(&one, &task);
    day.ok(&["task", "hand-over", &task, "--agent", &two]);
    day.ok(&["settings", "set", "review.mode", "off"]);
    day.start();
    day.wait("queued handover reminder", Duration::from_secs(8), || {
        day.ok(&["inbox"])
            .lines()
            .any(|line| line.contains(&task) && line.contains("The new seat has not started it"))
            .then_some(())
    });
    day.ask(&two, &task);
    day.capture(&two, "returned", 0, true);
    day.delivery(&task);
    let inbox = day.ok(&["inbox"]);
    assert!(
        !inbox
            .lines()
            .any(|line| line.contains(&task) && line.contains("The new seat has not started it")),
        "{inbox}"
    );
}

#[test]
fn real_iso_otherday_unreviewed_delivery_has_no_review_wait() {
    let mut day = Day::new();
    let empty = day.env.data.join("no-checks.json");
    fs::write(&empty, "{}").unwrap();
    day.ok(&[
        "project",
        "checks",
        "set",
        "--file",
        empty.to_str().unwrap(),
    ]);
    day.ok(&["settings", "set", "review.mode", "off"]);
    let worker = day.seat("one", "worker");
    let task = day.task("returned", "T2", "returned.txt", None);
    day.ask(&worker, &task);
    day.start();
    let delivery = day.delivery(&task);
    assert!(format!("{:?}", delivery.fields).contains("unreviewed (off)"));
    let body = format!("{:?}", delivery.fields);
    assert!(
        body.contains("no required project check") && body.contains("wefton project checks set"),
        "{body}"
    );
    day.ok(&["settings", "set", "review.mode", "standard"]);
    let inbox = day.ok(&["inbox"]);
    let command = inbox
        .lines()
        .skip_while(|line| {
            !line.contains(&format!(
                "task {task} delivered, not reviewed: review mode off"
            ))
        })
        .nth(1)
        .and_then(|line| line.strip_prefix("Next: `"))
        .and_then(|line| line.split_once('`').map(|(cmd, _)| cmd))
        .unwrap_or_else(|| panic!("{inbox}"));
    assert!(command.starts_with("wefton review promote "), "{command}");
    let words = crate::docs_common::tokenize(command);
    let args: Vec<_> = words.iter().skip(1).map(String::as_str).collect();
    let (ok, answer) = day.raw(&args);
    assert!(
        ok && answer.contains("not reviewed: review mode off")
            && answer.contains("wefton project checks set"),
        "{answer}"
    );
}

#[test]
fn real_iso_otherday_review_policy_matrix() {
    let rows = [
        ("policy-zero", "T0", ["T0", "t3-only", "review mode off"]),
        (
            "policy-unsampled",
            "T1",
            ["not in the T1 sample", "t3-only", "review mode off"],
        ),
        ("policy-sampled", "T1", ["", "t3-only", "review mode off"]),
        ("policy-two", "T2", ["", "t3-only", "review mode off"]),
        ("policy-three", "T3", ["", "", "review mode off"]),
    ];
    for (column, mode) in ["standard", "t3-only", "off"].into_iter().enumerate() {
        let mut day = Day::new();
        day.ok(&["settings", "set", "review.mode", mode]);
        day.ok(&["settings", "set", "review.diversity", "require"]);
        day.seat("reviewer", "reviewer");
        day.start();
        for (case, tier, reasons) in rows {
            eprintln!("OTHERDAY review policy {mode} {case}");
            if case == "policy-sampled" {
                day.next_t1_is_sampled();
            }
            let worker = day.seat(case, "worker");
            let path = format!("{case}.txt");
            let task = day.task(case, tier, &path, None);
            let main = main_oid(&day.env.repo);
            let promote = ["review", "promote", "--task", &task, "--expect-main", &main];
            day.ask(&worker, &task);
            day.report_once(&task);
            let reason = reasons[column];
            if reason.is_empty() {
                day.wait_for_reviewer_seat(&task);
                let (ok, answer) = day.call(&promote);
                assert!(!ok && answer.contains("promote_needs_review"), "{answer}");
                assert_eq!(main_oid(&day.env.repo), main);
                day.ok(&["settings", "set", "review.diversity", "prefer"]);
                day.verify(&task);
                let delivery = day.delivery(&task);
                assert!(format!("{:?}", delivery.fields).contains("PASS by "));
                day.ok(&promote);
                if tier != "T3" {
                    day.ok(&["settings", "set", "review.diversity", "require"]);
                }
            } else {
                let delivery = day.delivery(&task);
                let note = format!("not reviewed: {reason}");
                assert!(
                    format!("{:?}", delivery.fields).contains(&note),
                    "{delivery:?}"
                );
                let answer = day.ok(&promote);
                assert!(answer.contains(&note), "{answer}");
                day.assert_one_unreviewed_promotion(&task, reason);
            }
            assert_ne!(main_oid(&day.env.repo), main);
            assert!(
                day.env.repo.join(&path).is_file(),
                "{path} was not published"
            );
        }
    }
}

#[test]
fn real_iso_otherday_review_mode_releases_wait_and_preserves_delivery() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "require"]);
    day.start();
    for (mode, reason, case, tier) in [
        ("off", "review mode off", "policy-off", "T3"),
        ("t3-only", "t3-only", "policy-tiers", "T2"),
    ] {
        day.ok(&["settings", "set", "review.mode", "standard"]);
        let worker = day.seat(case, "worker");
        let task = day.task(case, tier, &format!("{case}.txt"), None);
        day.ask(&worker, &task);
        day.wait_for_reviewer_seat(&task);
        assert!(
            day.row("messages", &format!("auto-review:{task}:1:delivery"))
                .is_none()
        );

        if mode == "off" {
            let db = rusqlite::Connection::open(
                day.env
                    .data
                    .join("projects")
                    .join(&day.env.project)
                    .join("wefton.db"),
            )
            .unwrap();
            db.busy_timeout(Duration::from_secs(5)).unwrap();
            db.execute_batch(
                "CREATE TRIGGER interrupt_unreviewed BEFORE INSERT ON records
                 WHEN NEW.collection='audit-obligations'
                   AND json_extract(NEW.body,'$.event.action')='auto_review.unreviewed'
                 BEGIN SELECT RAISE(ABORT,'interrupted unreviewed audit'); END;",
            )
            .unwrap();
            let leader = day.release_leader();
            day.ok(&["settings", "set", "review.mode", mode]);
            day.acquire_leader(&leader);
            assert!(
                day.row("messages", &format!("auto-review:{task}:1:delivery"))
                    .is_none()
            );
            let row = day.row("tasks", &task).unwrap();
            assert!(row.fields.contains_key("reviewSeatWait"));
            assert!(!row.fields.contains_key("reportDeliveries"));
            db.execute_batch("DROP TRIGGER interrupt_unreviewed")
                .unwrap();
        } else {
            day.ok(&["settings", "set", "review.mode", mode]);
        }
        let delivery = day.delivery(&task);
        let note = format!("not reviewed: {reason}");
        assert!(
            format!("{:?}", delivery.fields).contains(&note),
            "{delivery:?}"
        );
        day.ok(&["settings", "set", "review.mode", "standard"]);
        let inbox = day.ok(&["inbox"]);
        assert!(
            inbox.contains(&format!(
                "task {task} delivered, {note}.\nNext: `wefton review promote "
            )),
            "{inbox}"
        );
        let main = main_oid(&day.env.repo);
        let answer = day.ok(&["review", "promote", "--task", &task, "--expect-main", &main]);
        assert!(answer.contains(&note), "{answer}");
        day.assert_one_unreviewed_report(&task, mode);
        day.assert_one_unreviewed_promotion(&task, reason);
    }
}

#[test]
fn real_iso_otherday_stricter_mode_reviews_undelivered_report() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.mode", "off"]);
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    let reviewer = day.seat("reviewer", "reviewer");
    let worker = day.seat("policy-stricter", "worker");
    let task = day.task("policy-stricter", "T2", "policy-stricter.txt", None);
    day.ask(&worker, &task);
    let leader = day.release_leader();
    day.start();
    day.report_once(&task);
    let delivery = format!("auto-review:{task}:1:delivery");
    assert!(day.row("messages", &delivery).is_none());

    day.ok(&["settings", "set", "review.mode", "standard"]);
    day.acquire_leader(&leader);
    day.capture(&reviewer, "policy-stricter", 0, true);
    day.verify(&task);
    let message = day.delivery(&task);
    assert!(format!("{:?}", message.fields).contains("PASS by "));
}

#[test]
fn real_iso_otherday_t0_report_promotes_with_automatic_checks() {
    let mut day = Day::new();
    let worker = day.seat("one", "worker");
    let base = main_oid(&day.env.repo);
    let task = day.task("dependent", "T0", "dependent.txt", None);
    day.ask(&worker, &task);
    day.start();
    let delivery = day.delivery(&task);
    assert!(format!("{:?}", delivery.fields).contains("review skipped: T0"));
    assert!(format!("{:?}", delivery.fields).contains("not reviewed: T0"));
    day.raw(&["--version"]);
    let promote = ["review", "promote", "--task", &task, "--expect-main", &base];
    let answer = day.ok(&promote);
    assert!(answer.contains("not reviewed: T0"), "{answer}");
    let landed = main_oid(&day.env.repo);
    assert_ne!(landed, base);
    let retry = day.ok(&promote);
    assert!(
        retry.contains("already_promoted") && retry.contains("not reviewed: T0"),
        "{retry}"
    );
    assert_eq!(main_oid(&day.env.repo), landed);
    day.assert_one_unreviewed_promotion(&task, "T0");
}

#[test]
fn real_iso_otherday_power_loss_with_turn_report_and_promotion() {
    let mut day = Day::new();
    day.ok(&["settings", "set", "review.diversity", "prefer"]);
    let one = day.seat("one", "worker");
    let two = day.seat("two", "worker");
    let three = day.seat("three", "worker");
    let waiting = day.task("reported", "T2", "reported.txt", None);
    let publishing = day.task("publishing", "T0", "publishing.txt", None);
    let running = day.task("interrupted", "T0", "interrupted.txt", None);
    day.ask(&two, &publishing);
    day.start_test_owned();
    day.state(&publishing, "REPORTED");
    day.delivery(&publishing);
    day.ok(&["settings", "set", "review.diversity", "require"]);
    day.ask(&one, &waiting);
    day.state(&waiting, "REPORTED");
    day.observe("waiting-report-before-power-loss");
    let base = main_oid(&day.env.repo);
    harness::git(&day.env.repo, &["checkout", "--detach", "HEAD"]);
    day.ask(&three, &running);
    day.capture(&three, "interrupted", 0, false);
    let interrupted_tip = day.interrupted_tip(&three);
    let (promotion, latch) = day.promotion_with_pause(&publishing, &base);
    day.wait(
        "promotion's Git transaction",
        Duration::from_secs(9),
        || latch.is_file().then_some(()),
    );
    let published = main_oid(&day.env.repo);
    assert_ne!(published, base);
    day.lose_runner();
    promotion.power_loss();
    day.observe("after-power-loss-before-restart");
    day.start();
    day.state(&waiting, "REPORTED");
    let retry = day.ok(&[
        "review",
        "promote",
        "--task",
        &publishing,
        "--expect-main",
        &base,
    ]);
    assert!(
        retry.contains("already_promoted") && retry.contains("not reviewed: T0"),
        "{retry}"
    );
    assert_eq!(main_oid(&day.env.repo), published);
    day.assert_one_unreviewed_promotion(&publishing, "T0");
    let commits = harness::git(
        &day.env.repo,
        &["log", "--format=%s", "main", "--", "publishing.txt"],
    );
    assert_eq!(commits, "otherday publishing");
    let recovered = day.capture(&three, "interrupted", 1, true);
    assert!(
        recovered["reply"]
            .as_str()
            .unwrap()
            .contains(&interrupted_tip),
        "{recovered}"
    );
    day.report_once(&running);
    day.observe("resumed-after-power-loss");
    assert!(day.ok(&["inbox"]).contains("runner_recovered"));
}
