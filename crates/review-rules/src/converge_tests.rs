use super::*;

fn context() -> Context {
    Context {
        earlier: ["R1-1".to_string()].into(),
        changes: Some(Changes::from_diff(
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -70,9 +70,18 @@ fn x()\n",
        )),
        task_changes: Some(Changes::from_diff(
            "diff --git a/src/b.rs b/src/b.rs\n@@ -1 +1 @@",
        )),
        required_checks: ["unit".to_string()].into(),
    }
}

fn row(location: &str, severity: &str, rest: &str) -> String {
    format!("Finding: {location} | {severity} | {rest}")
}

const PROVEN: &str = "IMPACT: wrong-result | what: w | REPRO: run it | RESULT: it failed";

#[test]
fn a_finding_blocks_only_with_must_impact_proof_and_a_reason() {
    let c = context();
    assert_eq!(
        decide(&row("src/a.rs:80", "must", PROVEN), &c),
        Decision::Blocks
    );
    for (line, why) in [
        (row("src/a.rs:80", "should", PROVEN), "not marked must"),
        (
            row("src/c.rs:1", "must", "what: w"),
            "existing code outside the task",
        ),
        (
            row("src/a.rs:230", "must", PROVEN),
            "in code unchanged since the last review",
        ),
        (
            row("src/b.rs:1", "must", &format!("{PROVEN} | REPEAT: R9-9")),
            "in code unchanged since the last review",
        ),
    ] {
        assert_eq!(
            decide(&line, &c),
            Decision::FollowUps(vec![(line.clone(), why)]),
            "{line}"
        );
    }
    // A must row about the change that lacks a word never makes a PASS.
    for line in [
        row("src/a.rs:80", "must", "what: w | REPRO: r | RESULT: x"),
        row("src/a.rs:80", "must", "IMPACT: ugly | REPRO: r | RESULT: x"),
        row("src/a.rs:80", "must", "IMPACT: crash | REPRO: r"),
        row("src/a.rs:80", "must", "what | why | case | fix | METHOD"),
        row("src/b.rs:1", "must", "what: w | REPRO: r | RESULT: x"),
    ] {
        assert_eq!(decide(&line, &c), Decision::Unreadable, "{line}");
        let with_nice = format!("{line}\n{}", row("src/a.rs:80", "nice", PROVEN));
        assert_eq!(decide(&with_nice, &c), Decision::Unreadable, "{line}");
        assert!(!missing_words(&line).is_empty(), "{line}");
        assert!(finding_rows_request("t", &line).contains("(src/"), "{line}");
    }
    // Unchanged code still blocks for an open earlier finding and for the two
    // impacts that may not wait.
    for line in [
        row("src/b.rs:1", "must", &format!("{PROVEN} | REPEAT: R1-1")),
        row(
            "src/b.rs:1",
            "must",
            "IMPACT: data-loss | REPRO: r | RESULT: x",
        ),
        row(
            "src/b.rs:1",
            "must",
            "IMPACT: security | REPRO: r | RESULT: x",
        ),
    ] {
        assert_eq!(decide(&line, &c), Decision::Blocks, "{line}");
    }
}

#[test]
fn a_red_required_check_is_proof_and_another_red_probe_is_not() {
    let c = context();
    let line = row("src/a.rs:80", "must", "IMPACT: crash | CHECK: unit");
    assert_eq!(
        decide(&format!("{line}\nCHECK unit: exit 101"), &c),
        Decision::Blocks
    );
    assert_eq!(
        decide(&format!("{line}\nCHECK unit: exit 0"), &c),
        Decision::Unreadable
    );
    let probe = row("src/a.rs:80", "must", "IMPACT: crash | CHECK: probe");
    assert_eq!(
        decide(&format!("{probe}\nCHECK probe: exit 1"), &c),
        Decision::Unreadable
    );
}

#[test]
fn one_blocking_row_blocks_and_unreadable_rows_are_asked_for() {
    let c = context();
    let both = format!(
        "{}\n- {}",
        row("src/a.rs:80", "nice", PROVEN),
        row("src/a.rs:81", "must", PROVEN)
    );
    assert_eq!(decide(&both, &c), Decision::Blocks);
    assert_eq!(decide("the test is weak", &c), Decision::Unreadable);
    assert_eq!(
        decide("Finding: the test is weak, must fix", &c),
        Decision::Unreadable
    );
    let half = format!("{}\nFinding: broken", row("src/a.rs:80", "nice", PROVEN));
    assert_eq!(decide(&half, &c), Decision::Unreadable);
}

#[test]
fn without_knowledge_of_the_changes_every_location_counts_as_changed() {
    let mut c = context();
    c.changes = None;
    assert_eq!(
        decide(&row("src/b.rs:1", "must", PROVEN), &c),
        Decision::Blocks
    );
}

#[test]
fn named_user_impacts_block_when_proven() {
    for impact in [
        "wait-without-end",
        "refused-right-input",
        "broken-required-check",
    ] {
        let finding = row(
            "src/a.rs:80",
            "must",
            &format!("IMPACT: {impact} | REPRO: r | RESULT: x"),
        );
        assert_eq!(decide(&finding, &context()), Decision::Blocks, "{impact}");
    }
}

#[test]
fn security_in_task_change_blocks_but_existing_is_followup_and_unknown_blocks() {
    let mut c = context();
    let finding = row(
        "src/b.rs:1",
        "must",
        "IMPACT: security | REPRO: r | RESULT: x",
    );
    assert_eq!(decide(&finding, &c), Decision::Blocks);
    c.task_changes = Some(Changes::default());
    assert_eq!(
        decide(&finding, &c),
        Decision::FollowUps(vec![(finding.clone(), "existing code outside the task")])
    );
    c.task_changes = None;
    assert_eq!(decide(&finding, &c), Decision::Blocks);
}

#[test]
fn a_row_in_the_one_shape_blocks() {
    let filled = ROW_SHAPE
        .replace("<file:line>", "src/a.rs:80")
        .replace("must|should|nice", "must")
        .replace(&format!("<{}>", IMPACTS.join("|")), "crash")
        .replace("<..>", "x");
    assert!(!filled.contains('<'), "{filled}");
    assert_eq!(decide(&filled, &context()), Decision::Blocks, "{filled}");
    assert!(missing_words(&filled).is_empty());
}

#[test]
fn a_list_of_checks_only_blocks_when_a_required_one_is_red() {
    let c = context();
    let finding = "Finding: src/a.rs:80 | severity: must fix | IMPACT: crash | CHECK: lint, unit";
    assert_eq!(
        decide(&format!("{finding}\nCHECK unit: exit 1"), &c),
        Decision::Blocks
    );
    assert_eq!(
        decide(&format!("{finding}\nCHECK lint: exit 1"), &c),
        Decision::Unreadable
    );
    assert_eq!(
        decide(&format!("{finding}\nCHECK unit: exit 0"), &c),
        Decision::Unreadable
    );
}
