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
