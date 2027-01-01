//! Start with the printed brief and the installed commands, without a
//! project check that could be responsible for catching the missing line.
use super::*;

fn project() -> CheckProject {
    let mut project = CheckProject::new(&["sh", "check.sh"], 300, "exit 0\n", true);
    git_repo::git(&project.work, &["branch", "-f", "main", "HEAD"]);
    let report = git_repo::worker_report(&project.work, TASK, "base");
    project.main = report.split_once("tip=").unwrap().1.to_owned();
    project
}

fn create(project: &CheckProject, brief: &str) -> String {
    stdout(project.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        "human:operator",
    ]));
    let file = project.prod.data_dir().join("acceptance.md");
    fs::write(&file, brief).unwrap();
    let actor = format!("agent:{LEADER}");
    let made = stdout(project.cli(&[
        "task",
        "create",
        "--brief-file",
        file.to_str().unwrap(),
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--json",
    ]));
    assert_eq!(made["tier"], "T2", "{made}");
    let items = made["acceptance"].as_array().unwrap();
    assert!(
        items[0].as_str().unwrap().starts_with("will run "),
        "{made}"
    );
    assert!(items[0].as_str().unwrap().contains("將執行"), "{made}");
    if brief.contains("friendly") {
        assert_eq!(made["review"], "full review", "{made}");
    }
    if brief.contains("absent-tool") {
        assert!(
            items
                .iter()
                .any(|v| v.as_str().unwrap().contains("Could not run absent-tool")),
            "{made}"
        );
    } else {
        assert!(
            items
                .iter()
                .any(|v| v.as_str().unwrap().contains("not checked by running")),
            "{made}"
        );
    }
    let id = made["taskId"].as_str().unwrap();
    let hand = project.cli(&[
        "task",
        "hand-over",
        id,
        "--agent",
        WORKER,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    assert!(
        hand.status.success(),
        "{}",
        String::from_utf8_lossy(&hand.stderr)
    );
    project.queue(id);
    id.to_owned()
}

fn show(project: &CheckProject, task: &str) -> String {
    let shown = project.cli(&[
        "task",
        "show",
        task,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    assert!(shown.status.success());
    String::from_utf8(shown.stdout).unwrap()
}

#[test]
fn real_iso_acceptance_example_stops_promotion_and_runs_again_on_the_fix() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let mut p = project();
    p.prod
        .state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                json_value(&json!({
                    "review":{"mode":"standard","max_rework_rounds":1,"diversity":"off"}
                })),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    p.private_worker_copy();
    let printed = p.cli(&["task", "create", "--example"]);
    let task = create(&p, &String::from_utf8(printed.stdout).unwrap());
    fs::write(p.work.join("README.md"), "missing greeting\n").unwrap();
    p.report(&task);
    let red = p.row(&task);
    assert_eq!(red["state"], "IN_PROGRESS", "{red}");
    assert_eq!(red["tier"], "T2");
    assert_eq!(red["reworkRound"], 1);
    assert_eq!(red["checks"][0]["exitCode"], 1);
    let failed = show(&p, &task);
    assert!(
        failed.contains("ran grep -q hello README.md (exit 1) on"),
        "{failed}"
    );
    assert_eq!(red["runnerEvidence"]["acceptanceCommit"], red["tip"]);
    assert_eq!(p.deliveries(&task), 0);
    let returned = p.messages(&task, "rework_request");
    assert_eq!(returned.len(), 1);
    let text = returned[0]["body"]["text"].as_str().unwrap();
    assert!(
        text.contains("grep -q hello README.md") && text.contains("exit 1"),
        "{text}"
    );
    refused(
        p.cli(&[
            "review",
            "promote",
            "--task",
            &task,
            "--project",
            PROJECT,
            "--expect-main",
            &p.main,
            "--actor",
            "human:operator",
        ]),
        "required_checks_failed",
    );
    refused(
        p.cli(&["task", "close", &task, "--actor", "human:operator"]),
        "required_checks_failed",
    );
    fs::write(p.work.join("README.md"), "hello\n").unwrap();
    p.report(&task);
    let green = p.row(&task);
    assert_eq!(green["runnerEvidence"]["outcome"], "passed", "{green}");
    assert_ne!(red["tip"], green["tip"]);
    let shown = show(&p, &task);
    assert!(
        shown.contains(&format!(
            "acceptance: 1 of 1 passed on {}",
            green["tip"].as_str().unwrap()
        )),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "ran grep -q hello README.md on {}",
            green["tip"].as_str().unwrap()
        )),
        "{shown}"
    );
    assert!(shown.contains("changed by the work: README.md"), "{shown}");
    assert!(
        shown.contains("grep -q hello README.md — passed"),
        "{shown}"
    );
    assert!(shown.contains("next: wefton review assign"), "{shown}");
    assert!(!shown.contains("was green before"), "{shown}");
}

#[test]
fn real_iso_replayed_acceptance_and_review_stay_on_the_report_commit() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let mut p = project();
    let repo = p.private_worker_copy();
    let task = create(
        &p,
        "goal: greet\nacceptance: run: grep -q hello README.md; nice tone\nconstraints: local",
    );
    fs::write(p.work.join("README.md"), "hello\n").unwrap();
    let report = p.report(&task);
    let original = report["tip"].as_str().unwrap();
    assert_eq!(report["runnerEvidence"]["acceptanceCommit"], original);
    assert!(
        report["checkSummary"]
            .as_str()
            .unwrap()
            .contains("grep -q hello README.md")
    );
    assert_eq!(
        p.review(&task, "PASS")["recorded_review"]["verdict"],
        "PASS"
    );

    git_repo::git(&repo, &["switch", "main"]);
    fs::write(repo.join("other.txt"), "another task\n").unwrap();
    let main = git_repo::worker_report(&repo, TASK, "other");
    let main = main.split_once("tip=").unwrap().1;
    let promoted = p.cli(&[
        "review",
        "promote",
        "--task",
        &task,
        "--project",
        PROJECT,
        "--expect-main",
        main,
        "--actor",
        "human:operator",
    ]);
    assert!(
        promoted.status.success(),
        "{:?}",
        String::from_utf8_lossy(&promoted.stderr)
    );
    let head = git_repo::worker_report(&repo, TASK, "landed");
    let landed = head.split_once("tip=").unwrap().1;
    assert_ne!(landed, original);
    let closed = p.cli(&[
        "task",
        "close",
        &task,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    assert!(
        closed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&closed.stderr)
    );
    for text in [
        String::from_utf8(promoted.stdout).unwrap(),
        show(&p, &task),
        String::from_utf8(closed.stdout).unwrap(),
    ] {
        assert!(
            text.contains(&format!("Replayed onto {main} as {landed}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("ran project check configured-check on {landed}")),
            "{text}"
        );
        assert!(
            text.contains("no review recorded for the landed commit"),
            "{text}"
        );
        assert!(
            text.contains("grep -q hello README.md")
                && text.contains(&format!("on {original}; reviewed by {REVIEWER}")),
            "{text}"
        );
        assert!(!text.contains("nothing was run"), "{text}");
    }
}

#[test]
fn real_iso_acceptance_uses_commits_and_keeps_project_checks() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let mut p = project();
    p.private_worker_copy();
    let task = create(
        &p,
        "goal: greet\nacceptance: run: test -f check.sh; run: grep -q hello README.md; nice tone\nconstraints: local",
    );
    fs::write(p.work.join("README.md"), "hello\n").unwrap();
    p.report(&task);
    let row = p.row(&task);
    assert_eq!(row["checks"].as_array().unwrap().len(), 3, "{row}");
    let shown = show(&p, &task);
    assert!(
        shown.contains("acceptance: 2 of 2 passed on")
            && shown.contains("was green before")
            && shown.contains("變更前已通過")
            && shown.contains("此提交通過")
            && shown.contains("not checked by running")
            && shown.contains("test -f check.sh — passed")
            && shown.contains("grep -q hello README.md — passed")
            && shown.contains("next: wefton review assign"),
        "{shown}"
    );
    // Lose the check evidence before delivery and move the seat. Recovery
    // must still read the old report, not the now-red live tree.
    fs::write(p.work.join("README.md"), "no greeting\n").unwrap();
    git_repo::init_git_repo_with_commit(&p.work);
    p.store()
        .update("tasks", &task, None, &mut |row| {
            row.fields.remove("runnerEvidence");
            row.fields.remove("checks");
            Ok(Some(row.clone()))
        })
        .unwrap();
    p.runner();
    let recovered = p.row(&task);
    assert_eq!(
        recovered["runnerEvidence"]["acceptanceCommit"], row["tip"],
        "{recovered}"
    );
    assert_eq!(
        recovered["runnerEvidence"]["outcome"], "passed",
        "{recovered}"
    );
    assert!(p.messages(&task, "rework_request").is_empty());
}

#[test]
fn real_iso_acceptance_unavailable_notifies_the_leader_once_without_rework() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let mut p = project();
    p.private_worker_copy();
    let task = create(
        &p,
        "goal: greet\nacceptance: run: absent-tool README.md; run: sh offline.sh; run: true; run: sh keyless.sh\nconstraints: local",
    );
    fs::write(
        p.work.join("offline.sh"),
        "echo 'Network is unreachable' >&2\nexit 1\n",
    )
    .unwrap();
    fs::write(p.work.join("keyless.sh"), "exit 77\n").unwrap();
    p.report_through_services(&task);
    let row = p.row(&task);
    assert_eq!(row["runnerEvidence"]["outcome"], "unavailable", "{row}");
    assert_eq!(row["reworkRound"], 0);
    assert_eq!(row["checks"].as_array().unwrap().len(), 5);
    assert!(p.messages(&task, "rework_request").is_empty());
    assert_eq!(p.deliveries(&task), 0);
    let notices = p.messages(&task, "required_check_unavailable");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["to"], LEADER);
    let text = notices[0]["body"]["text"].as_str().unwrap();
    assert!(
        text.contains("absent-tool") && text.contains("offline.sh") && text.contains("keyless.sh"),
        "{text}"
    );
    refused(
        p.cli(&[
            "task",
            "waive-checks",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{LEADER}"),
            "--reason",
            "ignore",
        ]),
        "acceptance_required",
    );
    p.runner();
    assert_eq!(p.messages(&task, "required_check_unavailable").len(), 1);
}

#[test]
fn real_iso_acceptance_missing_target_is_red_on_base() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let p = project();
    fs::write(
        p.work.join("check.py"),
        "import sys
open(sys.argv[1])
",
    )
    .unwrap();
    fs::write(
        p.work.join("dns.sh"),
        "echo 'getaddrinfo ENOTFOUND example.invalid' >&2
exit 1
",
    )
    .unwrap();
    git_repo::init_git_repo_with_commit(&p.work);
    git_repo::git(&p.work, &["branch", "-f", "main", "HEAD"]);
    stdout(p.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        "human:operator",
    ]));
    let file = p.prod.data_dir().join("trial.md");
    fs::write(
        &file,
        "goal: plan
acceptance: run: python3 check.py plans/new.md; run: absent-tool; run: sh dns.sh
constraints: local",
    )
    .unwrap();
    let made = stdout(p.cli(&[
        "task",
        "create",
        "--brief-file",
        file.to_str().unwrap(),
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{LEADER}"),
        "--json",
    ]));
    for output in [
        made["acceptance"].to_string(),
        show(&p, made["taskId"].as_str().unwrap()),
    ] {
        assert!(
            output.contains("python3 check.py plans/new.md ran and failed on the base (exit 1)")
                && !output.contains("Could not run python3")
                && output.contains("Could not run absent-tool")
                && output.contains("Could not run sh dns.sh on the base (exit 1: enotfound)"),
            "{output}"
        );
    }
}

/// Every check surface shows the hidden-file notice; this test drives the
/// installed binary with the stand-in vendor script: one project with a
/// committed `.env.test` (built-in rule), one with a path on the person's
/// own list, one with `credentials.rs`. `task create`, `task show` before
/// and after a passing run, a failing run, and the worker's retried run
/// after the fix, and `review promote` each show the notice once with the
/// true remedy; the reviewer's text of the same task names the same files.
#[test]
fn real_iso_credname_notice_on_every_check_surface() {
    if harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    credname_case("builtin", ".env.test", None);
    credname_case("own", "owned-note.txt", Some("**/owned-note.txt\n"));
    credname_case("secret", "src/credentials.rs", None);
}

/// A file under a `/dev/null` cover in a real sandbox exists and reads empty:
/// what a check copy shows in place of a hidden file.
#[test]
fn real_iso_credname_covered_file_exists_and_reads_empty() {
    let scratch = tempfile::tempdir().unwrap();
    let secret = scratch.path().join("secret.txt");
    std::fs::write(&secret, "listed-secret=1\n").unwrap();
    let covered = std::process::Command::new("bwrap")
        .args(["--unshare-all", "--ro-bind", "/", "/"])
        .args(["--ro-bind", "/dev/null"])
        .arg(&secret)
        .arg("--chdir")
        .arg(scratch.path())
        .args([
            "--",
            "/bin/sh",
            "-c",
            "test -e secret.txt && test ! -s secret.txt && test -z \"$(cat secret.txt)\"",
        ])
        .output()
        .expect("masked read runs");
    assert!(
        covered.status.success(),
        "{}",
        String::from_utf8_lossy(&covered.stderr)
    );
}

fn credname_case(kind: &str, hidden: &str, red_list: Option<&str>) {
    let mut p = CheckProject::new(&["sh", "check.sh"], 300, "exit 0\n", true);
    let path = p.work.join(hidden);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "listed-secret=1\n").unwrap();
    git_repo::init_git_repo_with_commit(&p.work);
    git_repo::git(&p.work, &["branch", "-f", "main", "HEAD"]);
    if let Some(list) = red_list {
        fs::write(p.prod.data_dir().join("red-list.txt"), list).unwrap();
    }
    let repo = p.private_worker_copy();

    stdout(p.cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        "human:operator",
    ]));
    // One task that passes outright; one that fails and whose worker
    // then retries with a fix. Both tasks are handed over before the
    // first report, while the seat is still clean; a later hand-over
    // would refuse the reported work. (An execution-level flaky-pass is
    // not expressible here: checks run in an isolated view where a
    // marker neither persists across the rerun nor reaches outside the
    // worktree, so r3 covered it with a fake backend instead.)
    let pass = credname_make_task(&p, kind, hidden, "pass");
    let id = credname_make_task(&p, kind, hidden, "fail");
    credname_report_task(&p, kind, hidden, &pass, "pass", "exit 0\n", false);
    credname_report_task(&p, kind, hidden, &id, "fail", "exit 7\n", true);
    credname_report_task(&p, kind, hidden, &id, "retry", "exit 0\n", false);

    // The reviewer's text names the same files, with the true remedy.
    let assigned: Value = serde_json::from_str(&canonical_json(
        &p.prod
            .handles()
            .assign_review(&id, "human:operator", REVIEWER, None, false, None)
            .unwrap(),
    ))
    .unwrap();
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let message = p.store().get("messages", request).unwrap().unwrap();
    credname_assert_reviewer(
        kind,
        hidden,
        &serde_json::to_string(&wire(&message)).unwrap(),
    );
    p.prod
        .handles()
        .record_review(
            &id,
            &format!("agent:{REVIEWER}"),
            REVIEWER,
            "PASS",
            None,
            Some(request),
        )
        .unwrap();

    // Promote onto an advanced main: the combined text carries the sentence once.
    git_repo::git(&repo, &["switch", "main"]);
    fs::write(repo.join("other.txt"), "another task\n").unwrap();
    let main = git_repo::worker_report(&repo, TASK, "other");
    let main = main.split_once("tip=").unwrap().1;
    let promoted = p.cli(&[
        "review",
        "promote",
        "--task",
        &id,
        "--project",
        PROJECT,
        "--expect-main",
        main,
        "--actor",
        "human:operator",
    ]);
    assert!(
        promoted.status.success(),
        "{:?}",
        String::from_utf8_lossy(&promoted.stderr)
    );
    credname_assert_promote(kind, &id, &String::from_utf8(promoted.stdout).unwrap());
}

/// Creates and hands over a task, and checks its creation and pre-run
/// surfaces. Returns the task id.
fn credname_make_task(p: &CheckProject, kind: &str, hidden: &str, phase: &str) -> String {
    let file = p
        .prod
        .data_dir()
        .join(format!("credname-{kind}-{phase}.md"));
    fs::write(
        &file,
        format!(
            "goal: greet {kind} {phase}\nacceptance: run: test -f check.sh\nconstraints: local\n"
        ),
    )
    .unwrap();
    let made = stdout(p.cli(&[
        "task",
        "create",
        "--brief-file",
        file.to_str().unwrap(),
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{LEADER}"),
        "--json",
    ]));
    let id = made["taskId"].as_str().unwrap().to_owned();
    let hand = p.cli(&[
        "task",
        "hand-over",
        &id,
        "--agent",
        WORKER,
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{LEADER}"),
    ]);
    assert!(hand.status.success());
    p.queue(&id);
    credname_assert_created(kind, hidden, &made["acceptance"].to_string());
    credname_assert_trial_show(kind, hidden, &show(p, &id));
    id
}

/// Reports one run with the given check body and checks the post-run show.
fn credname_report_task(
    p: &CheckProject,
    kind: &str,
    hidden: &str,
    id: &str,
    phase: &str,
    check_body: &str,
    failed: bool,
) {
    fs::write(p.work.join("check.sh"), check_body).unwrap();
    fs::write(p.work.join(format!("work-{kind}-{phase}.txt")), "work\n").unwrap();
    let reported = p.report(id);
    if phase == "retry" {
        assert_eq!(
            reported["runnerEvidence"]["outcome"], "passed",
            "{reported}"
        );
    }
    credname_assert_run_show(kind, hidden, id, &show(p, id), failed);
}

fn credname_remedy(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "builtin" => ("hidden by built-in rules", "another name or path"),
        "own" => (
            "hidden by your red-list.txt",
            "Take them out of red-list.txt",
        ),
        _ => ("secret-shaped", "secret-shaped"),
    }
}

fn credname_assert_created(kind: &str, hidden: &str, created: &str) {
    if kind == "secret" {
        assert!(
            !created.contains("hides the content of"),
            "checks see secret names: {created}"
        );
        return;
    }
    let (rule, remedy) = credname_remedy(kind);
    assert_eq!(
        created.matches("hides the content of").count(),
        1,
        "{created}"
    );
    assert!(
        created.contains(rule) && created.contains(remedy),
        "{created}"
    );
    assert!(created.contains(hidden), "{created}");
}

fn credname_assert_trial_show(kind: &str, hidden: &str, shown: &str) {
    if kind == "secret" {
        assert!(
            !shown.contains("hides the content of") && !shown.contains("empty holders"),
            "{shown}"
        );
        return;
    }
    assert_eq!(shown.matches("hides the content of").count(), 1, "{shown}");
    assert!(!shown.contains("empty holders"), "no run yet: {shown}");
    let (rule, remedy) = credname_remedy(kind);
    assert!(shown.contains(rule) && shown.contains(remedy), "{shown}");
    assert!(shown.contains(hidden), "{shown}");
}

fn credname_assert_run_show(kind: &str, hidden: &str, id: &str, shown: &str, failed: bool) {
    if kind == "secret" {
        assert!(
            !shown.contains("hides the content of") && !shown.contains("empty holders"),
            "{shown}"
        );
        return;
    }
    assert_eq!(shown.matches("hides the content of").count(), 1, "{shown}");
    assert_eq!(shown.matches("empty holders").count(), 1, "{shown}");
    let (rule, remedy) = credname_remedy(kind);
    assert!(shown.contains(rule) && shown.contains(remedy), "{shown}");
    assert!(shown.contains(hidden), "{shown}");
    assert!(
        shown.contains(&format!("`wefton task show {id}`")),
        "{shown}"
    );
    assert_eq!(shown.contains("may come from them"), failed, "{shown}");
}

fn credname_assert_reviewer(kind: &str, hidden: &str, text: &str) {
    assert!(
        !text.contains(hidden),
        "{kind}: a reviewer hears no name: {text}"
    );
    assert!(text.contains("left out of this copy on purpose"), "{text}");
    assert!(text.contains("no finding"), "{text}");
}

fn credname_assert_promote(kind: &str, id: &str, promoted: &str) {
    assert!(promoted.contains("Replayed onto"), "{promoted}");
    if kind == "secret" {
        assert!(!promoted.contains("empty holders"), "{promoted}");
        return;
    }
    assert_eq!(promoted.matches("empty holders").count(), 1, "{promoted}");
    assert!(
        promoted.contains(&format!("`wefton task show {id}`")),
        "{promoted}"
    );
}
