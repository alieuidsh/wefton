//! Approved work that contains a merge commit reaches main through the
//! installed command: one task, a batch, a conflict, and what is refused.
use super::*;

const C: &str = "agent_00000000000000000000000000000005";

fn seat(f: &Fixture, leaf: &str, args: &[&str]) -> String {
    let out = seat_try(f, leaf, args);
    assert!(out.status.success(), "{args:?}: {}", transcript(&out));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn seat_try(f: &Fixture, leaf: &str, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(f.data.join("worktrees").join(PROJECT).join(leaf))
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
}
fn seat_commit(f: &Fixture, leaf: &str, file: &str, body: &str) -> String {
    fs::write(
        f.data.join("worktrees").join(PROJECT).join(leaf).join(file),
        body,
    )
    .unwrap();
    seat(f, leaf, &["add", "--all"]);
    seat(
        f,
        leaf,
        &[
            "-c",
            "user.name=Worker Bee",
            "-c",
            "user.email=bee@example.invalid",
            "commit",
            "-m",
            &format!("work on {file}"),
        ],
    );
    seat(f, leaf, &["rev-parse", "HEAD"])
}
/// Main moves; the fixture's `base` is the main that the plan expects.
fn advance(f: Fixture, file: &str, body: &str) -> Fixture {
    fs::write(f.repo.join(file), body).unwrap();
    f.git_repo(&["add", "--all"]);
    f.git_repo(&["commit", "-m", &format!("main {file}")]);
    Fixture {
        base: f.git_repo(&["rev-parse", "main"]),
        ..f
    }
}
/// The review passed at the seat's present commit.
fn approve_tip(f: &Fixture, task: &str, leaf: &str) -> String {
    let tip = seat(f, leaf, &["rev-parse", "HEAD"]);
    f.project
        .update("tasks", task, None, &mut |row| {
            row.fields
                .insert("tip".into(), JsonValue::String(tip.clone()));
            let Some(JsonValue::Array(reviews)) = row.fields.get_mut("reviews") else {
                panic!()
            };
            let Some(JsonValue::Object(pass)) = reviews.first_mut() else {
                panic!()
            };
            pass.insert("reviewedOid".into(), JsonValue::String(tip.clone()));
            Ok(None)
        })
        .unwrap();
    tip
}
fn merge_main(f: &Fixture, leaf: &str) {
    seat(f, leaf, &["fetch", "--quiet", "origin", "main"]);
    seat(f, leaf, &["merge", "--quiet", "--no-edit", "FETCH_HEAD"]);
}
fn land(f: &Fixture, tasks: &[&str]) -> String {
    let ready = ok(run(f, &plan(f), "gate"));
    assert_eq!(ready["state"], "ready", "{ready}");
    waive_members_for_promote(f, tasks);
    f.git_repo(&["checkout", "--detach", "HEAD"]);
    let out = promote(f, &ready);
    assert!(out.status.success(), "{}", transcript(&out));
    f.git_repo(&["rev-parse", "main"])
}
fn shows(f: &Fixture, file: &str, body: &str) {
    assert_eq!(f.git_repo(&["show", &format!("main:{file}")]), body);
}

/// The fresh worker stands at main, brings the earlier rounds in with the
/// merge the hand-over names, and goes on working. Then main moves again.
#[test]
fn real_iso_merge_of_the_earlier_rounds_lands() {
    let f = fixture("exit 0\n");
    let earlier = f.make_passed_task(TASK_CLEAN, A, "worker", &[("first", "round one".into())]);
    let f = advance(f, "elsewhere", "moved once");
    let name = "refs/wefton/earlier/abc";
    seat(&f, "worker", &["update-ref", name, &earlier]);
    seat(&f, "worker", &["fetch", "--quiet", "origin", "main"]);
    seat(&f, "worker", &["reset", "--hard", "FETCH_HEAD"]);
    seat(&f, "worker", &["merge", "--no-edit", name]);
    let last = seat_commit(&f, "worker", "second", "round two");
    assert_eq!(approve_tip(&f, TASK_CLEAN, "worker"), last);
    let f = advance(f, "elsewhere", "moved twice");
    let main = land(&f, &[TASK_CLEAN]);
    shows(&f, "first", "round one");
    shows(&f, "second", "round two");
    shows(&f, "elsewhere", "moved twice");
    // One commit on main's own line, with the author and the message of the
    // work; the single commits stay reachable behind it.
    assert_eq!(f.git_repo(&["rev-parse", &format!("{main}^1")]), f.base);
    assert_eq!(
        f.git_repo(&["log", "-1", "--format=%an <%ae> %s", &main]),
        "Worker Bee <bee@example.invalid> work on second"
    );
    f.git_repo(&["merge-base", "--is-ancestor", &earlier, &main]);
}

/// A worker merged main by itself, solved a conflict by hand and went on.
/// Main moves on elsewhere: the solved conflict does not come back.
#[test]
fn real_iso_merge_of_main_solved_by_hand_lands() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("base.txt", "worker\n".into())]);
    let f = advance(f, "base.txt", "main\n");
    seat(&f, "worker", &["fetch", "--quiet", "origin", "main"]);
    assert!(
        !seat_try(&f, "worker", &["merge", "--no-edit", "FETCH_HEAD"])
            .status
            .success()
    );
    seat_commit(&f, "worker", "base.txt", "both\n");
    seat_commit(&f, "worker", "more", "work");
    approve_tip(&f, TASK_CLEAN, "worker");
    let f = advance(f, "second.txt", "main went on\n");
    land(&f, &[TASK_CLEAN]);
    shows(&f, "base.txt", "both");
    shows(&f, "more", "work");
    shows(&f, "second.txt", "main went on");
}

/// Three approved tasks, the middle one with a merge below its tip.
#[test]
fn real_iso_merge_in_the_middle_of_a_batch_lands() {
    let f = fixture("exit 0\n");
    for (task, agent, leaf) in [
        (TASK_CONFLICT, A, "one"),
        (TASK_CLEAN, B, "two"),
        (TASK_LARGE, C, "three"),
    ] {
        f.make_passed_task(task, agent, leaf, &[(leaf, format!("by {leaf}"))]);
    }
    let f = advance(f, "elsewhere", "moved");
    merge_main(&f, "two");
    seat_commit(&f, "two", "two-more", "after the merge");
    // Somebody else's newer commit comes in through a side line at the end.
    seat(&f, "two", &["checkout", "--quiet", "-b", "side", "HEAD~1"]);
    let later = "--date=2031-01-01T00:00:00Z";
    let other = "--author=Other <other@example.invalid>";
    seat(
        &f,
        "two",
        &["commit", "--allow-empty", later, other, "-m", "side"],
    );
    seat(&f, "two", &["checkout", "--quiet", "-"]);
    seat(&f, "two", &["merge", "--no-ff", "--no-edit", "side"]);
    approve_tip(&f, TASK_CLEAN, "two");
    land(&f, &[TASK_CLEAN, TASK_CONFLICT, TASK_LARGE]);
    for leaf in ["one", "two", "three"] {
        shows(&f, leaf, &format!("by {leaf}"));
    }
    shows(&f, "two-more", "after the merge");
    shows(&f, "elsewhere", "moved");
    assert_eq!(
        f.git_repo(&["log", "-1", "--format=%an <%ae> %s", "main~1"]),
        "Worker Bee <bee@example.invalid> work on two-more"
    );
}

/// Two conflicts in one batch: the member with a merge is held like any
/// other, and the run goes on from the saved commits after each answer.
#[test]
fn real_iso_merge_conflict_in_a_batch_is_resolved_and_goes_on() {
    let f = fixture("exit 0\n");
    // The queue goes by task id. The first member contains main already, so main moves to it as it is.
    f.make_passed_task(TASK_CONFLICT, A, "one", &[("one", "by one".into())]);
    f.make_passed_task(TASK_CLEAN, B, "two", &[("base.txt", "two\n".into())]);
    f.make_passed_task(TASK_LARGE, C, "three", &[("base.txt", "three\n".into())]);
    let f = advance(f, "elsewhere", "moved");
    for (task, agent, leaf) in [
        (TASK_CONFLICT, A, "one"),
        (TASK_CLEAN, B, "two"),
        (TASK_LARGE, C, "three"),
    ] {
        configure_worker(&f, agent);
        merge_main(&f, leaf);
        seat_commit(&f, leaf, &format!("{leaf}-more"), "after the merge");
        approve_tip(&f, task, leaf);
    }
    let held = parse_json(&run(&f, &plan(&f), "stack"));
    assert_eq!(held["reason"], "awaiting_resolution", "{held}");
    assert_eq!(held["conflicts"].as_array().unwrap().len(), 1, "{held}");
    let resolved = ok(f.op(&json!({"op":"resolve","key":"resolve","v":1,
        "version":held["version"],"batch":held["batch"],
        "conflict":held["conflicts"][0]["id"],"content":"two and three\n"})));
    let review = parse_json(&run(&f, &resolved, "again"));
    assert_eq!(review["reason"], "resolution_review_required", "{review}");
    resolution_verdict(&f, &review, "PASS");
    let ready = ok(run(&f, &review, "gate"));
    let batch = ready["batch"].as_str().unwrap().to_owned();
    let show =
        |file: &str| f.git_repo(&["show", &format!("refs/heads/integration/{batch}:{file}")]);
    assert_eq!(show("base.txt"), "two and three");
    for leaf in ["one", "two", "three"] {
        assert_eq!(show(&format!("{leaf}-more")), "after the merge");
    }
    assert_eq!(show("elsewhere"), "moved");
}

/// A neutralized merge driver configured in the repository
/// never runs during integration; git leaves an ordinary conflict with the
/// one-line explanation in both `run` and `status`, and resolving it goes on.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_hostgitb_r5_integrate_neutralized_merge_driver_conflict_note() {
    let f = fixture("exit 0\n");
    let marker = f.data.join("MERGE_DRIVER_RAN");
    let script = f.repo.join("evil-merge.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    f.git_repo(&["config", "merge.ours.driver", "sh evil-merge.sh %O %A %B"]);
    f.git_repo(&["checkout", "-q", "main"]);
    fs::write(f.repo.join(".gitattributes"), "base.txt merge=ours\n").unwrap();
    f.git_repo(&["add", ".gitattributes"]);
    f.git_repo(&["commit", "-qm", "merge attr"]);
    let f = advance(f, "elsewhere", "moved");
    f.make_passed_task(TASK_CLEAN, B, "two", &[("base.txt", "two\n".into())]);
    f.make_passed_task(TASK_LARGE, C, "three", &[("base.txt", "three\n".into())]);
    let held = parse_json(&run(&f, &plan(&f), "stack"));
    assert_eq!(held["reason"], "awaiting_resolution", "{held}");
    assert_eq!(held["conflicts"].as_array().unwrap().len(), 1, "{held}");
    assert!(!marker.exists(), "merge driver must never run");
    let en = held["en"].as_str().unwrap_or("");
    let zh = held["zh"].as_str().unwrap_or("");
    assert!(
        en.contains("merge.ours.driver") && zh.contains("merge.ours.driver"),
        "expected one-line merge-driver conflict note: {held}"
    );
    let status = parse_json(&f.op(&json!({"v":1,"op":"status","batch":held["batch"]})));
    assert_eq!(status["reason"], "awaiting_resolution", "{status}");
    assert!(
        status["en"]
            .as_str()
            .unwrap_or("")
            .contains("merge.ours.driver"),
        "expected note in status: {status}"
    );
    let resolved = ok(f.op(&json!({"op":"resolve","key":"resolve","v":1,
        "version":held["version"],"batch":held["batch"],
        "conflict":held["conflicts"][0]["id"],"content":"resolved\n"})));
    let review = parse_json(&run(&f, &resolved, "again"));
    assert_eq!(review["reason"], "resolution_review_required", "{review}");
    assert!(!marker.exists(), "merge driver must never run on replay");
}

/// A conflict with main alone goes back to the worker, merge or not.
#[test]
fn merge_that_conflicts_with_main_goes_back_to_its_worker() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("base.txt", "worker\n".into())]);
    configure_worker(&f, A);
    let f = advance(f, "elsewhere", "moved");
    merge_main(&f, "worker");
    seat_commit(&f, "worker", "more", "work");
    approve_tip(&f, TASK_CLEAN, "worker");
    let f = advance(f, "base.txt", "main\n");
    let out = f.op(&json!({"v":1,"op":"plan","key":"plan","expectMain":f.base,"task":TASK_CLEAN}));
    let held = parse_json(&out);
    assert_eq!(held["reason"], "join_sent", "{held}");
    assert_eq!(held["conflicts"], json!(["base.txt"]), "{held}");
}

/// A merge that takes main's own work back, in a file the review never
/// showed, does not land, and the answer says which command helps.
#[test]
fn merge_that_drops_the_work_of_main_is_refused() {
    let f = fixture("exit 0\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("mine", "work".into())]);
    let f = advance(f, "base.txt", "main\n");
    seat(&f, "worker", &["fetch", "--quiet", "origin", "main"]);
    seat(
        &f,
        "worker",
        &["merge", "--no-edit", "--strategy=ours", "FETCH_HEAD"],
    );
    seat_commit(&f, "worker", "more", "work");
    approve_tip(&f, TASK_CLEAN, "worker");
    let f = advance(f, "elsewhere", "moved");
    let held = parse_json(&run(&f, &plan(&f), "stack"));
    assert_eq!(held["reason"], "stack_tree_mismatch", "{held}");
    assert!(held["en"].as_str().unwrap().contains("base.txt"), "{held}");
    let command = held["command"].as_str().unwrap();
    assert!(
        command.starts_with(&format!("wefton task return {TASK_CLEAN} "))
            && command.ends_with(&format!(" --actor {HUMAN}")),
        "{held}"
    );
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
    still_queued(&f);
}

/// Two members added the same file: no three versions to resolve. The answer
/// names the file, and the command it prints brings the first one in.
#[test]
fn real_iso_stack_failed_names_a_command_that_works() {
    let f = fixture("exit 0\n");
    for (task, agent, leaf) in [(TASK_CONFLICT, A, "one"), (TASK_CLEAN, B, "two")] {
        f.make_passed_task(task, agent, leaf, &[("both-added", format!("{leaf}\n"))]);
        configure_worker(&f, agent);
    }
    let held = parse_json(&run(&f, &plan(&f), "stack"));
    assert_eq!(held["reason"], "integrate_conflict_unsupported", "{held}");
    assert!(
        held["en"].as_str().unwrap().contains("both-added"),
        "{held}"
    );
    let command = held["command"].as_str().unwrap().to_owned();
    waive_members_for_promote(&f, &[TASK_CLEAN, TASK_CONFLICT]);
    let words: Vec<&str> = command.split(' ').collect();
    assert_eq!(words[..3], ["wefton", "review", "promote"], "{command}");
    let promote = |words: &[&str]| {
        wefton_testkit::command_from(test_binary())
            .args(words)
            .arg("--data-dir")
            .arg(&f.data)
            .env_remove("META_API_KEY")
            .output()
            .unwrap()
    };
    let out = promote(&words[1..]);
    assert!(out.status.success(), "{}", transcript(&out));
    shows(&f, "both-added", "one");
    // The other one now conflicts with main itself: back to its worker.
    let main = f.git_repo(&["rev-parse", "main"]);
    let next = command
        .replace(TASK_CONFLICT, TASK_CLEAN)
        .replace(&f.base, &main);
    let out = promote(&next.split(' ').skip(1).collect::<Vec<_>>());
    assert!(
        transcript(&out).contains("join_sent"),
        "{}",
        transcript(&out)
    );
}

/// What main and the worker did after they were merged into each other.
#[derive(Clone, Copy, Debug)]
enum Crossed {
    /// Main took its own change back in its merge.
    Revert,
    /// The worker renamed a file that main edits.
    Rename,
    /// Both changed the same line to the same text.
    Same,
}
const CROSSED: [Crossed; 3] = [Crossed::Revert, Crossed::Rename, Crossed::Same];

/// The worker's `mine` and main's change of `base.txt` are merged on both
/// sides, so main and the approved tip have two best common commits.
fn crossed(f: Fixture, kind: Crossed) -> (Fixture, String) {
    let lines = |first: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n8\n9\n");
    let f = advance(f, "list.txt", &lines("1"));
    let start = f.base.clone();
    let f = advance(f, "base.txt", "main\n");
    let c = f.base.clone();
    // The worker's commit is the newer one: whoever takes only the first common
    // commit takes that one, and loses what main did since the other.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let f = Fixture { base: start, ..f };
    let a = f.make_passed_task(TASK_CLEAN, A, "worker", &[("mine", "work".into())]);
    configure_worker(&f, A);
    let f = Fixture {
        base: c.clone(),
        ..f
    };
    merge_main(&f, "worker");
    let both = seat(&f, "worker", &["rev-parse", "HEAD^{tree}"]);
    let merge = ["commit-tree", &both, "-p", &c, "-p", &a, "-m", "worker"];
    let mine = seat(&f, "worker", &merge);
    seat(&f, "worker", &["reset", "--hard", &mine]);
    fetch_seat(&f, "worker");
    let tree = match kind {
        Crossed::Revert => f.git_repo(&["rev-parse", &format!("{a}^{{tree}}")]),
        _ => both,
    };
    let m = f.git_repo(&["commit-tree", &tree, "-p", &a, "-p", &c, "-m", "main"]);
    f.git_repo(&["reset", "--hard", &m]);
    let f = match kind {
        Crossed::Revert => Fixture { base: m, ..f },
        Crossed::Rename => {
            seat(&f, "worker", &["mv", "list.txt", "moved.txt"]);
            seat(&f, "worker", &["commit", "-m", "rename"]);
            advance(f, "list.txt", &lines("main's first line"))
        }
        Crossed::Same => {
            seat_commit(&f, "worker", "base.txt", "same\n");
            advance(f, "base.txt", "same\n")
        }
    };
    let tip = approve_tip(&f, TASK_CLEAN, "worker");
    fetch_seat(&f, "worker");
    let bases = f.git_repo(&["merge-base", "--all", &f.base, &tip]);
    assert_eq!(bases.lines().count(), 2, "{bases}");
    assert!(bases.starts_with(&a), "{bases}");
    (f, tip)
}
fn fetch_seat(f: &Fixture, leaf: &str) {
    let seat = f.data.join("worktrees").join(PROJECT).join(leaf);
    f.git_repo(&["fetch", "--quiet", seat.to_str().unwrap(), "HEAD"]);
}
/// The tree after `git merge` of each tip, by hand, on top of `from`.
fn by_hand(f: &Fixture, from: &str, tips: &[&str]) -> String {
    f.git_repo(&["checkout", "--quiet", "--detach", from]);
    for tip in tips {
        f.git_repo(&["merge", "--quiet", "--no-ff", "--no-edit", tip]);
    }
    let tree = f.git_repo(&["rev-parse", "HEAD^{tree}"]);
    f.git_repo(&["checkout", "--quiet", "--detach", "main"]);
    tree
}

/// One task whose branch and main were merged into each other.
#[test]
fn merge_crossed_single_lands_what_git_makes() {
    for kind in CROSSED {
        let (f, tip) = crossed(Fixture::new(json!({})), kind);
        let hand = by_hand(&f, "main", &[&tip]);
        let out = command(
            &f,
            &[
                "promote",
                "--task",
                TASK_CLEAN,
                "--expect-main",
                &f.base,
                "--actor",
                HUMAN,
                "--no-check-reason",
                "crossed test",
            ],
        );
        assert!(out.status.success(), "{kind:?}: {}", transcript(&out));
        assert_eq!(f.git_repo(&["rev-parse", "main^{tree}"]), hand, "{kind:?}");
        match kind {
            Crossed::Revert => shows(&f, "base.txt", "base"),
            Crossed::Rename => shows(&f, "moved.txt", "main's first line\n2\n3\n4\n5\n6\n7\n8\n9"),
            Crossed::Same => shows(&f, "base.txt", "same"),
        }
    }
}

/// The same work between two others.
#[test]
fn merge_crossed_batch_stacks_what_git_makes() {
    for kind in CROSSED {
        let (f, tip) = crossed(Fixture::new(json!({})), kind);
        let one = f.make_passed_task(TASK_CONFLICT, B, "one", &[("one", "1".into())]);
        let three = f.make_passed_task(TASK_LARGE, C, "three", &[("three", "3".into())]);
        fetch_seat(&f, "one");
        fetch_seat(&f, "three");
        let hand = by_hand(&f, "main", &[&one, &tip, &three]);
        // Three members need a check to land; the stack itself is ready before.
        let p = plan(&f);
        assert_eq!(p["members"].as_array().unwrap().len(), 3, "{p}");
        let held = parse_json(&run(&f, &p, "stack"));
        assert_eq!(held["reason"], "batch_no_checks", "{kind:?}: {held}");
        let batch = held["batch"].as_str().unwrap();
        let tree = format!("refs/heads/integration/{batch}^{{tree}}");
        assert_eq!(f.git_repo(&["rev-parse", &tree]), hand, "{kind:?}");
    }
}

/// The member before it fails its gate: what stays is the merge without it.
#[test]
fn real_iso_merge_crossed_bisect_keeps_what_git_makes() {
    for kind in CROSSED {
        let (f, tip) = crossed(fixture("test ! -f bad\n"), kind);
        let hand = by_hand(&f, "main", &[&tip]);
        fs::write(f.repo.join("bad"), "bad").unwrap();
        f.git_repo(&["add", "bad"]);
        f.git_repo(&["commit", "-m", "bad"]);
        let bad = f.git_repo(&["rev-parse", "HEAD"]);
        f.git_repo(&["merge", "--quiet", "--no-ff", "--no-edit", &tip]);
        let member = f.git_repo(&["rev-parse", "HEAD"]);
        f.git_repo(&["checkout", "--quiet", "--detach", "main"]);
        let name = "refs/heads/integration/crossed";
        f.git_repo(&["update-ref", name, &member]);
        waive_members_for_promote(&f, &[TASK_CLEAN]);
        let out = command(
            &f,
            &[
                "bisect",
                "--base",
                &f.base,
                "--members",
                &format!("{bad},{member}"),
                "--integration-ref",
                name,
                "--actor",
                HUMAN,
            ],
        );
        assert!(
            transcript(&out).contains("reason=dropped"),
            "{kind:?}: {}",
            transcript(&out)
        );
        let tree = format!("{name}^{{tree}}");
        assert_eq!(f.git_repo(&["rev-parse", &tree]), hand, "{kind:?}");
    }
}

/// Main was set back behind the commit the work began from, and the two were
/// merged into each other. The leader must explicitly request a new base.
#[test]
fn merge_without_one_common_state_requires_a_leader_restack() {
    let f = advance(fixture("exit 0\n"), "given-up", "later taken back\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("mine", "work".into())]);
    configure_worker(&f, A);
    f.git_repo(&["reset", "--hard", "main~1"]);
    let start = f.git_repo(&["rev-parse", "main"]);
    let f = advance(f, "c", "main\n");
    let c = f.base.clone();
    f.git_repo(&["checkout", "--quiet", "-b", "other", &start]);
    fs::write(f.repo.join("x"), "x").unwrap();
    f.git_repo(&["add", "x"]);
    f.git_repo(&["commit", "-m", "x"]);
    let x = f.git_repo(&["rev-parse", "HEAD"]);
    f.git_repo(&["checkout", "--quiet", "main"]);
    f.git_repo(&["merge", "--quiet", "--no-ff", "--no-edit", &x]);
    let base = f.git_repo(&["rev-parse", "main"]);
    let f = Fixture { base, ..f };
    seat(&f, "worker", &["fetch", "--quiet", "origin", "main"]);
    for commit in [&c, &x] {
        seat(&f, "worker", &["merge", "--no-edit", "--no-ff", commit]);
    }
    approve_tip(&f, TASK_CLEAN, "worker");
    let out = f.op(&json!({"v":1,"op":"plan","key":"plan","expectMain":f.base,"task":TASK_CLEAN}));
    let held = parse_json(&out);
    assert_eq!(held["reason"], "merge_base_unclear", "{held}");
    assert_eq!(held["next"], "restack", "{held}");
    let task = f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
    assert!(!task.fields.contains_key("restack"));
    assert_eq!(f.git_repo(&["rev-parse", "main"]), f.base);
}

#[test]
fn real_iso_reset_main_batch_promotes_the_other_members() {
    let f = advance(fixture("exit 0\n"), "discarded", "discarded\n");
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("worker-file", "work\n".into())]);
    seat(
        &f,
        "worker",
        &["checkout", "--quiet", "-b", "side", "HEAD~1"],
    );
    seat_commit(&f, "worker", "side-file", "side\n");
    seat(&f, "worker", &["checkout", "--quiet", "-"]);
    seat(
        &f,
        "worker",
        &["merge", "--quiet", "--no-ff", "--no-edit", "side"],
    );
    approve_tip(&f, TASK_CLEAN, "worker");
    f.git_repo(&["reset", "--hard", "main~1"]);
    let f = advance(f, "new-main", "main\n");
    for (task, agent, leaf) in [(TASK_CONFLICT, B, "one"), (TASK_LARGE, C, "three")] {
        f.make_passed_task(task, agent, leaf, &[(leaf, format!("by {leaf}"))]);
    }
    let p = plan(&f);
    assert_eq!(p["members"], json!([TASK_CONFLICT, TASK_LARGE]), "{p}");
    assert!(
        p["deferred"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["task"] == TASK_CLEAN && entry["reason"] == "merge_base_unclear"),
        "{p}"
    );
    land(&f, &[TASK_CONFLICT, TASK_LARGE]);
    shows(&f, "one", "by one");
    shows(&f, "three", "by three");
    shows(&f, "new-main", "main");
    assert!(
        !f.git_repo(&["ls-tree", "-r", "--name-only", "main"])
            .contains("discarded")
    );
}
