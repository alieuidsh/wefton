use super::*;
use crate::check_plan::CheckResourceLimits;

const PROJECT_CROSS_STEP_ID: &str = "my-cross-clippy";
const PROJECT_CROSS_TARGET: &str = "wasm32-unknown-unknown";

fn limits() -> CheckResourceLimits {
    CheckResourceLimits {
        timeout_ms: 60_000,
        max_output_bytes: 65_536,
        max_steps: 20,
    }
}

fn project_step() -> CheckStepPlan {
    CheckStepPlan {
        step_id: "test".into(),
        order: 1,
        kind: "test".into(),
        argv: vec!["cargo".into(), "test".into()],
        cwd: ".".into(),
        sandbox: true,
        target: "x86_64-unknown-linux-gnu".into(),
        cross: false,
        linked: true,
        toolchain_digest: None,
        image_digest: None,
        limits: limits(),
        filters: Vec::new(),
        exclusions: Vec::new(),
        evidence_requirements: Vec::new(),
        failure_mapping: "code".into(),
        allowed_executables: vec!["cargo".into()],
        unavailable_reason: None,
    }
}

fn cross_step(unavailable: Option<&str>) -> CheckStepPlan {
    CheckStepPlan {
        step_id: PROJECT_CROSS_STEP_ID.into(),
        order: 2,
        kind: "lint".into(),
        argv: vec!["cargo".into(), "clippy".into()],
        cwd: ".".into(),
        sandbox: true,
        target: PROJECT_CROSS_TARGET.into(),
        cross: true,
        linked: false,
        toolchain_digest: None,
        image_digest: None,
        limits: limits(),
        filters: Vec::new(),
        exclusions: Vec::new(),
        evidence_requirements: Vec::new(),
        failure_mapping: "lint".into(),
        allowed_executables: vec!["cargo".into()],
        unavailable_reason: unavailable.map(str::to_owned),
    }
}

fn evidence(
    name: &str,
    exit: Option<i32>,
    stdout: Option<&str>,
    stderr: Option<&str>,
) -> CheckRunEvidence {
    CheckRunEvidence {
        run_id: String::new(),
        name: name.into(),
        argv: vec!["cargo".into()],
        hidden: None,
        exit_code: exit,
        timed_out: false,
        duration_ms: 7,
        log_path: "verify/x.log".into(),
        log_sha256: "abc".into(),
        spawn_error: None,
        isolation: crate::verify_exec::CheckIsolation::Process,
        infra_error: false,
        stdout_tail: stdout.map(str::to_owned),
        stderr_tail: stderr.map(str::to_owned),
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    }
}

fn row_status(row: &JsonValue) -> String {
    as_object(row)
        .and_then(|m| m.get("status"))
        .and_then(as_str)
        .unwrap_or("?")
        .to_owned()
}

fn decided(
    steps: &[CheckStepPlan],
    rows: &[JsonValue],
    failures: Vec<(String, &'static str, String)>,
) -> (String, bool) {
    let mut passed = 0u64;
    let mut not_run = 0u64;
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut first_failure: Option<(String, &'static str, String)> = None;
    let mut failure_iter = failures.into_iter();
    for (step, row) in steps.iter().zip(rows.iter()) {
        match row_status(row).as_str() {
            "passed" => passed += 1,
            "not_run_here" => {
                not_run += 1;
                let why = as_object(row)
                    .and_then(|m| m.get("unavailableReason"))
                    .and_then(as_str)
                    .unwrap_or("not runnable here")
                    .to_owned();
                skipped.push((step.step_id.clone(), why));
            }
            _ => {
                if first_failure.is_none() {
                    first_failure = failure_iter.next();
                }
            }
        }
    }
    let (status, _, _, _) = combine_outcome(passed, not_run, &skipped, first_failure);
    let accepts = report_gate_accepts_status(&status);
    (status, accepts)
}

#[test]
fn precheck_cross_not_run_here_table() {
    // After a run only the exit code counts: a gate reason from before
    // the run is `not_run_here`, exit 0 is passed, anything else failed.
    // Output text never changes the row, so a scratch shortage after a
    // started run stays failed.
    struct Case {
        name: &'static str,
        step: CheckStepPlan,
        evidence: Option<CheckRunEvidence>,
        with_passing_project_step: bool,
        want_row: &'static str,
        want_status: &'static str,
        want_gate: bool,
    }
    let disk_full =
        "error: failed to unpack `foo-1.0.0` \nCaused by: No space left on device (os error 28)";
    let clippy_error = "error: this comparison is always true\n  --> src/lib.rs:9:5\n  = note: `#[deny(clippy::eq_op)]` on by default";
    let cases = vec![
        Case {
            name: "target missing",
            step: cross_step(Some("missing wasm32-unknown-unknown sysroot")),
            evidence: None,
            with_passing_project_step: true,
            want_row: "not_run_here",
            want_status: "passed",
            want_gate: true,
        },
        Case {
            name: "scratch room gone after a started run still fails",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(1),
                None,
                Some(disk_full),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "clippy error still fails",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(101),
                None,
                Some(clippy_error),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "clippy diagnostic quoting disk-full text still fails",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(101),
                None,
                Some(
                    "error: this comparison is always true\n  --> src/lib.rs:9:5\n   |\n 9 | if \"No space left on device (os error 28)\" == \"No space left on device (os error 28)\" {}\n   |    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^\n   |\n   = note: `#[deny(clippy::eq_op)]` on by default",
                ),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "scratch text plus real clippy finding still fails",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(101),
                None,
                Some(
                    "error: this comparison is always true\n  --> src/lib.rs:9:5\n   = note: `#[deny(clippy::eq_op)]` on by default\nerror: failed to unpack `foo-1.0.0`\nCaused by: No space left on device (os error 28)",
                ),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "exit zero with disk-full text still passed",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(0),
                None,
                Some(disk_full),
            )),
            with_passing_project_step: true,
            want_row: "passed",
            want_status: "passed",
            want_gate: true,
        },
        Case {
            name: "failed unpack after a started run is not excused",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(1),
                None,
                Some(
                    "error: failed to unpack package `foo-1.0.0`\nCaused by:\n  No space left on device (os error 28)",
                ),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "compile error plus disk full still fails",
            step: cross_step(None),
            evidence: Some(evidence(
                PROJECT_CROSS_STEP_ID,
                Some(101),
                None,
                Some(
                    "error[E0308]: mismatched types\n  --> src/main.rs:10:5\n   |\nerror: could not compile `foo` due to previous error\nerror: failed to unpack `bar-2.0.0`\nCaused by: No space left on device (os error 28)",
                ),
            )),
            with_passing_project_step: true,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "project step with os error 28 still fails",
            step: project_step(),
            evidence: Some(evidence(
                "test",
                Some(1),
                None,
                Some("cargo test failed: No space left on device (os error 28)"),
            )),
            with_passing_project_step: false,
            want_row: "failed",
            want_status: "failed",
            want_gate: false,
        },
        Case {
            name: "nothing that could run is not passed",
            step: cross_step(Some("missing wasm32-unknown-unknown sysroot")),
            evidence: None,
            with_passing_project_step: false,
            want_row: "not_run_here",
            want_status: "check_unavailable",
            want_gate: false,
        },
    ];
    for case in cases {
        let passing = evidence("test", Some(0), Some("1 passed; 0 failed;"), None);
        let mut steps = Vec::new();
        let mut rows = Vec::new();
        let mut failures = Vec::new();
        if case.with_passing_project_step && case.step.step_id != "test" {
            let project = project_step();
            rows.push(step_result_json(&project, Some(&passing)));
            steps.push(project);
        }
        let row = step_result_json(&case.step, case.evidence.as_ref());
        assert_eq!(row_status(&row), case.want_row, "row: {}", case.name);
        if case.want_row == "failed" {
            failures.push((
                case.step.step_id.clone(),
                "precheck_failed",
                "exit 1".into(),
            ));
        }
        steps.push(case.step);
        rows.push(row);
        let (status, accepts) = decided(&steps, &rows, failures);
        assert_eq!(status, case.want_status, "status: {}", case.name);
        assert_eq!(accepts, case.want_gate, "gate: {}", case.name);
    }
}

fn write_dirs() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/d/scratch"),
        PathBuf::from("/d/cargo-targets"),
    ]
}

fn gated(step: &CheckStepPlan, reason: &str) -> CheckStepPlan {
    let mut gated = step.clone();
    gated.unavailable_reason = Some(reason.to_owned());
    gated
}

#[test]
fn cross_target_unavailable_error_is_detected() {
    let missing = WeftonError {
        code: ErrorCode::Unsupported,
        message: "target missing".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("check_cargo_target_unavailable".into()),
        )]),
    };
    assert!(cargo_target_unavailable(&missing));
    let other = WeftonError {
        code: ErrorCode::Unsupported,
        message: "other".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("sandbox_down".into()))]),
    };
    assert!(!cargo_target_unavailable(&other));
}

#[test]
fn cross_gate_too_little_room_is_not_run_here() {
    let dirs = write_dirs();
    let step = cross_step(None);
    let tight = CROSS_MIN_FREE_BYTES - 1;
    let reason = cross_prerun_unavailable(&step, &|_| Some(tight), &dirs)
        .expect("a full disk must skip the step");
    assert!(reason.contains(&tight.to_string()), "{reason}");
    assert!(reason.contains("2 GiB"), "{reason}");
    assert!(reason.contains("not started"), "{reason}");
    let gated_step = gated(&step, &reason);
    let row = step_result_json(&gated_step, None);
    assert_eq!(row_status(&row), "not_run_here");
    let passing = evidence("test", Some(0), Some("1 passed; 0 failed;"), None);
    let project = project_step();
    let project_row = step_result_json(&project, Some(&passing));
    let (status, accepts) = decided(&[project, gated_step], &[project_row, row], Vec::new());
    assert_eq!(status, "passed");
    assert!(accepts);
}

#[test]
fn cross_gate_roomy_host_may_run() {
    let dirs = write_dirs();
    let step = cross_step(None);
    assert_eq!(
        cross_prerun_unavailable(&step, &|_| Some(CROSS_MIN_FREE_BYTES * 4), &dirs),
        None
    );
    // Project steps are never gated, whatever the readers say.
    assert_eq!(
        cross_prerun_unavailable(&project_step(), &|_| None, &dirs),
        None
    );
}

#[test]
fn cross_failed_compiler_error_stays_failed_when_truncated() {
    // The gate found enough room, then the compiler reported a real
    // error over long truncated output that also quotes a disk-full
    // line: only the exit code counts, so the precheck fails. A cross
    // step that runs out of room although 2 GiB were free is a failure.
    let mut long = String::from("error: this comparison is always true\n  --> src/lib.rs:9:5\n");
    for line in 0..2000 {
        long.push_str(&format!(
            "note: repeated line {line}: No space left on device (os error 28)\n"
        ));
    }
    let mut failed = evidence(PROJECT_CROSS_STEP_ID, Some(101), None, Some(&long));
    failed.output_truncated = true;
    let step = cross_step(None);
    let row = step_result_json(&step, Some(&failed));
    assert_eq!(row_status(&row), "failed");
    let passing = evidence("test", Some(0), Some("1 passed; 0 failed;"), None);
    let project = project_step();
    let project_row = step_result_json(&project, Some(&passing));
    let (status, accepts) = decided(
        &[project, step.clone()],
        &[project_row, row],
        vec![(step.step_id, "precheck_failed", "exit 101".into())],
    );
    assert_eq!(status, "failed");
    assert!(!accepts);
}

#[test]
fn cross_exit_zero_with_any_text_is_passed() {
    // Exit 0 passes whatever the output holds, truncated or not.
    let disk_full =
        "error: failed to unpack `foo-1.0.0`\nCaused by: No space left on device (os error 28)";
    let mut passed = evidence(PROJECT_CROSS_STEP_ID, Some(0), None, Some(disk_full));
    passed.output_truncated = true;
    let step = cross_step(None);
    let row = step_result_json(&step, Some(&passed));
    assert_eq!(row_status(&row), "passed");
    let passing = evidence("test", Some(0), Some("1 passed; 0 failed;"), None);
    let project = project_step();
    let project_row = step_result_json(&project, Some(&passing));
    let (status, accepts) = decided(&[project, step], &[project_row, row], Vec::new());
    assert_eq!(status, "passed");
    assert!(accepts);
}

#[test]
fn precheck_not_run_here_message_names_step_and_complete() {
    let skipped = vec![(
        PROJECT_CROSS_STEP_ID.to_owned(),
        "missing wasm32-unknown-unknown sysroot".to_owned(),
    )];
    let (status, _, failing, message) = combine_outcome(1, 1, &skipped, None);
    assert_eq!(status, "passed");
    assert!(report_gate_accepts_status(&status));
    assert_eq!(failing, None);
    assert!(message.contains(PROJECT_CROSS_STEP_ID), "{message}");
    assert!(message.contains("COMPLETE"), "{message}");
    assert!(message.contains("未在此執行"), "{message}");
    assert!(message.contains("前置檢查已完成"), "{message}");
}

#[test]
fn precheck_nothing_could_run_message_is_unavailable() {
    let skipped = vec![(
        PROJECT_CROSS_STEP_ID.to_owned(),
        "missing wasm32-unknown-unknown sysroot".to_owned(),
    )];
    let (status, reason, failing, message) = combine_outcome(0, 1, &skipped, None);
    assert_eq!(status, "check_unavailable");
    assert_eq!(reason, "check_unavailable");
    assert!(!report_gate_accepts_status(&status));
    assert_eq!(failing.as_deref(), Some(PROJECT_CROSS_STEP_ID));
    assert!(message.contains(PROJECT_CROSS_STEP_ID), "{message}");
}

#[test]
fn precheck_not_run_here_row_counts_and_reason() {
    let cross = cross_step(Some("missing wasm32-unknown-unknown sysroot"));
    let row = step_result_json(&cross, None);
    assert_eq!(row_status(&row), "not_run_here");
    let map = as_object(&row).unwrap();
    assert_eq!(map.get("reason").and_then(as_str), Some("not_run_here"));
    assert_eq!(
        map.get("unavailableReason").and_then(as_str),
        Some("missing wasm32-unknown-unknown sysroot")
    );
    let counts = map.get("counts").and_then(as_object).unwrap();
    assert_eq!(
        counts.get("notRunHere"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
}

#[test]
fn a_full_disk_stays_failed_and_says_which_folder_and_what_helps() {
    let full = evidence(
        "test",
        Some(101),
        None,
        Some("error: No space left on device (os error 28)"),
    );
    let line = full_disk_line(&full, Path::new("/data/scratch/k"), Some(3 << 29)).unwrap();
    assert_eq!(line.matches('\n').count(), 1, "{line}");
    for part in ["/data/scratch/k", "1.5 GiB", "--data-dir", "磁碟已滿"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert_eq!(
        row_status(&step_result_json(&project_step(), Some(&full))),
        "failed"
    );
    let other = evidence("test", Some(101), None, Some("error[E0308]"));
    assert_eq!(full_disk_line(&other, Path::new("/d"), None), None);
}
