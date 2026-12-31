//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use harness::Prod;
use serde_json::{Value, json};
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{StorePort, StoredRecord};

const PROJECT: &str = "project_50000000000000000000000000000001";
const AUTHOR: &str = "agent_50000000000000000000000000000002";
const REVIEWER: &str = "agent_50000000000000000000000000000003";
const LEADER: &str = "agent_50000000000000000000000000000004";
const TASK: &str = "task_0123456789abcdef0123456789abcdef";

struct Fixture {
    prod: Prod,
    context: GlobalContext,
    review: OutputHandler,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Review assignment stages read-only copies (`review-copies/...`
        // with `r--------` files under `r-x------` dirs). A plain
        // `remove_dir_all` cannot unlink them, so restore owner write
        // access first; otherwise a failure mid-flow leaves the whole
        // temp dir behind.
        restore_write_access(self.prod.data_dir());
    }
}

/// Best-effort bottom-up `u+w`: lets `remove_dir_all` unlink
/// read-only staged copies. Symlinks are left alone.
fn restore_write_access(root: &std::path::Path) {
    fn visit(path: &std::path::Path) {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(_) => return,
        };
        if !meta.is_dir() {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                visit(&entry.path());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() | 0o700;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    visit(root);
}

impl Fixture {
    fn new() -> Self {
        let prod = Prod::new();
        prod.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, LEADER);
        let context = GlobalContext {
            data_dir: prod.data_dir().to_path_buf(),
            data_source: "harness".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let (_, review) = wefton::n01_commands::handlers()
            .into_iter()
            .find(|(group, _)| *group == "review")
            .expect("installed review handler");
        Self {
            prod,
            context,
            review,
        }
    }

    fn store(&self) -> &dyn StorePort {
        self.prod
            .state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
    }

    fn assign(&self) -> String {
        let mut out = Vec::new();
        (self.review)(&assign_args(), &self.context, &mut out).unwrap();
        request_id(&out)
    }

    fn legacy_fail(&self) -> (Vec<String>, StoredRecord) {
        let request = self.assign();
        let args = record_args(&request, "FAIL", Some("bad before FAILREC"));
        let mut out = Vec::new();
        (self.review)(&args, &self.context, &mut out).unwrap();
        let event = decode(&out)["review_event"].clone();
        let id = event["review_id"].as_str().unwrap();
        self.store()
            .update("quality-events", id, None, &mut |row| {
                for key in [
                    "primary_class",
                    "side",
                    "evidence",
                    "rule",
                    "diagnosis",
                    "filled_by",
                ] {
                    row.fields.remove(key);
                }
                row.fields
                    .insert("fault".into(), JsonValue::String("worker".into()));
                Ok(Some(row.clone()))
            })
            .unwrap();
        (
            args,
            self.store().get("quality-events", id).unwrap().unwrap(),
        )
    }

    fn check_policy(&self, key: &str, check: Value) {
        let policy = json!({"required_checks":["lint"], (key): {"lint": check}});
        let policy = wefton_storage::st_state_files::parse_json_text(&policy.to_string()).unwrap();
        self.install_check_policy(policy);
    }

    fn install_check_policy(&self, policy: JsonValue) {
        // No background runner: keep the seed's opt-out alongside the
        // check policy, or an assign that queues work starts a detached
        // runner that outlives the test's temp dir.
        let mut policy = policy;
        if let JsonValue::Object(ref mut top) = policy {
            // The vendor question is answered yes: this test is about
            // failure records, not the wait.
            top.insert(
                "review".to_string(),
                JsonValue::Object(
                    [("diversity".to_string(), JsonValue::String("off".into()))].into(),
                ),
            );
            let limits = top
                .entry("limits".to_string())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            if let JsonValue::Object(limits) = limits {
                let runner = limits
                    .entry("runner".to_string())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(runner) = runner {
                    runner.insert("auto_start".to_string(), JsonValue::Bool(false));
                }
            }
        }
        self.prod
            .state_inputs()
            .state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert("policy".into(), policy.clone());
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    fn native_check_sandbox(&self) {
        let root = self.prod.data_dir();
        std::fs::create_dir_all(root.join("sandbox")).unwrap();
        std::fs::write(
            root.join("sandbox.json"),
            json!({
                "kind": "container", "runtime": "bubblewrap", "executable": "/usr/bin/bwrap",
                "image": "wefton/agent:1", "network": "none",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("sandbox/authority.json"),
            json!({
                "backend": "bwrap", "binary": "/usr/bin/bwrap",
            })
            .to_string(),
        )
        .unwrap();
    }

    fn run_report_checks(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let state = wefton::close_sequence::project_state(
            self.prod.state_inputs().state.clone(),
            PROJECT.into(),
        );
        let task = self.store().get("tasks", TASK).unwrap().unwrap();
        wefton::n01_commands::run_report_checks(self.prod.data_dir(), &task, 1, state)
    }
}

fn assign_args() -> Vec<String> {
    [
        "review",
        "assign",
        TASK,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--reviewer",
        REVIEWER,
        "--json",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn record_args(request: &str, verdict: &str, summary: Option<&str>) -> Vec<String> {
    let actor = format!("agent:{REVIEWER}");
    let mut args = [
        "review",
        "record",
        TASK,
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--reviewer",
        REVIEWER,
        "--verdict",
        verdict,
        "--request",
        request,
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(summary) = summary {
        args.extend(["--summary".into(), summary.into()]);
    }
    args
}

fn decode(output: &[u8]) -> Value {
    serde_json::from_slice(output).unwrap()
}

fn request_id(output: &[u8]) -> String {
    decode(output)["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn json_row(record: StoredRecord) -> Value {
    serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
        &JsonValue::Object(record.fields),
    ))
    .unwrap()
}

#[test]
fn failrec_instructions_request_one_line_in_the_same_turn() {
    let fx = Fixture::new();
    let mut out = Vec::new();
    (fx.review)(&assign_args(), &fx.context, &mut out).expect("review assignment");
    let request = fx
        .store()
        .get("messages", &request_id(&out))
        .unwrap()
        .unwrap();
    let row = json_row(request);
    let text = row["body"]["text"].as_str().unwrap();
    assert!(text.contains("VERDICT PASS: <reason>"));
    assert!(text.contains("VERDICT FAIL: <reason>"));
    assert!(!text.contains("PASS|FAIL"));
    assert!(text.contains("Immediately after the FAIL verdict, include one line FAILREC class=<c> side=<s> evidence=<ref>"));
    assert!(text.contains("file:line followed by a space and a quote of at most 200 bytes"));
}

#[test]
fn failrec_accepts_one_live_line_with_bounded_evidence() {
    let evidence = "src/lib.rs:42 missing boundary check";
    let line = format!("FAILREC class=edge-case side=worker_model evidence={evidence}");
    let prefix = "FAILREC class=other side=unknown evidence=src/lib.rs:1 ";
    let bounded = format!("src/lib.rs:1 {}", "é".repeat(100));
    for (summary, class, side, expected_evidence) in [
        (
            format!("check failed\n{line}"),
            "edge-case",
            "worker_model",
            Some(evidence),
        ),
        (format!("{line}\n{line}"), "other", "unknown", None),
        (format!("```\n{line}\n```"), "other", "unknown", None),
        (format!("> {line}"), "other", "unknown", None),
        (
            line.replace("edge-case", "new-class"),
            "other",
            "unknown",
            None,
        ),
        (
            line.replace("worker_model", "grader"),
            "other",
            "unknown",
            None,
        ),
        (line.replace(":42", ":0"), "other", "unknown", None),
        (
            format!("{prefix}{}", "é".repeat(100)),
            "other",
            "unknown",
            Some(bounded.as_str()),
        ),
        (
            format!("{prefix}{}", "é".repeat(101)),
            "other",
            "unknown",
            None,
        ),
    ] {
        let fx = Fixture::new();
        let request = fx.assign();
        let args = record_args(&request, "FAIL", Some(&summary));
        let mut out = Vec::new();
        (fx.review)(&args, &fx.context, &mut out).expect("review with advisory FAILREC");
        let event = &decode(&out)["review_event"];
        assert_eq!(event["primary_class"], class, "{summary}");
        assert_eq!(event["side"], side, "{summary}");
        assert_eq!(event["evidence"], json!(expected_evidence), "{summary}");
        assert_eq!(
            event["diagnosis"],
            if expected_evidence.is_some() {
                "reported"
            } else {
                "UNCONFIRMED"
            },
            "{summary}"
        );
    }
}

#[test]
fn failrec_ledger_keeps_one_cause() {
    for summary in [
        Some("reason\nFAILREC class=brief-gap side=brief evidence=evt_123"),
        None,
    ] {
        let fx = Fixture::new();
        let request = fx.assign();
        let args = record_args(&request, "FAIL", summary);
        let mut out = Vec::new();
        (fx.review)(&args, &fx.context, &mut out).expect("first verdict");
        let event = decode(&out)["review_event"].clone();
        let rows = fx.store().list("quality-events", &|_| true).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(json_row(rows[0].clone()), event);
        assert!(event.get("pass_receipt").is_none());
        if summary.is_some() {
            for (key, expected) in [
                ("primary_class", "brief-gap"),
                ("side", "brief"),
                ("evidence", "evt_123"),
                ("rule", "earliest-unrecovered"),
                ("diagnosis", "reported"),
                ("filled_by", "reviewer"),
            ] {
                assert_eq!(event[key], expected, "{key}");
            }
        } else {
            assert_eq!(event["primary_class"], "other");
            assert_eq!(event["side"], "unknown");
        }
        out.clear();
        (fx.review)(&args, &fx.context, &mut out).expect("replayed verdict");
        assert_eq!(decode(&out)["review_event"], event);
        assert_eq!(fx.store().list("quality-events", &|_| true).unwrap(), rows);
    }
}

#[test]
fn failrec_ledger_records_pass_receipt_with_null_unknowns() {
    let fx = Fixture::new();
    fx.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(Some(task.clone()))
        })
        .unwrap();
    fx.store()
        .update("agents", AUTHOR, None, &mut |agent| {
            agent.fields.remove("effort");
            Ok(Some(agent.clone()))
        })
        .unwrap();
    let request = fx.assign();
    let args = record_args(
        &request,
        "PASS",
        Some("reason\nFAILREC class=edge-case side=worker_model evidence=evt_123"),
    );
    let mut out = Vec::new();
    (fx.review)(&args, &fx.context, &mut out).expect("PASS verdict");
    let event = &decode(&out)["review_event"];
    let rows = fx.store().list("quality-events", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(&json_row(rows[0].clone()), event);
    assert!(event.get("primary_class").is_none());
    let receipt = event["pass_receipt"]
        .as_object()
        .expect("expected pass receipt");
    assert_eq!(receipt["task_id"], TASK);
    assert_eq!(receipt["rounds_to_pass"], 3);
    assert_eq!(receipt["rework_count"], 2);
    for key in [
        "cell",
        "tier",
        "tokens_in",
        "tokens_out",
        "wall_s",
        "detector_hits",
        "audit_result",
    ] {
        assert_eq!(receipt[key], Value::Null, "{key}");
    }
}

#[test]
fn failrec_read_defaults_old_failure_fields() {
    let fx = Fixture::new();
    let (args, _) = fx.legacy_fail();
    let mut out = Vec::new();
    (fx.review)(&args, &fx.context, &mut out).expect("read historical FAIL");
    let event = &decode(&out)["review_event"];
    assert_eq!(event["fault"], "worker");
    assert_eq!(event["primary_class"], "other");
    assert_eq!(event["side"], "unknown");
    assert_eq!(event["diagnosis"], "UNCONFIRMED");
}

#[test]
fn failrec_ledger_replays_legacy_failure_as_unknown() {
    let fx = Fixture::new();
    let (args, legacy) = fx.legacy_fail();
    let mut out = Vec::new();
    (fx.review)(&args, &fx.context, &mut out).expect("replay historical FAIL");
    let event = &decode(&out)["review_event"];
    assert_eq!(event["verdict"], "FAIL");
    assert_eq!(event["primary_class"], "other");
    let rows = fx.store().list("quality-events", &|_| true).unwrap();
    assert_eq!(rows, vec![legacy]);
    assert!(!rows[0].fields.contains_key("primary_class"));
}

#[test]
fn failrec_runner_records_deterministic_failures_without_changing_gate_result() {
    for (key, timeout, error, class) in [
        ("checks", 2, ErrorCode::Unsupported, "scope/authz"),
        (
            "sandbox_checks",
            u64::MAX,
            ErrorCode::InvalidInput,
            "process",
        ),
    ] {
        let fx = Fixture::new();
        std::fs::remove_file(fx.prod.data_dir().join("sandbox.json")).unwrap();
        fx.check_policy(
            key,
            json!({"argv":["sh", "-c", "exit 0"], "wall_s":timeout}),
        );
        let state = wefton::close_sequence::project_state(
            fx.prod.state_inputs().state.clone(),
            PROJECT.into(),
        );
        let task = fx.store().get("tasks", TASK).unwrap().unwrap();
        let result = wefton::n01_commands::run_report_checks(fx.prod.data_dir(), &task, 1, state);
        assert_eq!(result.unwrap_err().code, error);
        let row = json_row(fx.store().get("tasks", TASK).unwrap().unwrap());
        let cause = &row["runnerFailure"]["cause"];
        assert_eq!(cause["primary_class"], class);
        assert_eq!(cause["side"], "harness");
        assert_eq!(cause["diagnosis"], "confirmed");
        assert_eq!(cause["filled_by"], "code");
        assert!(row["checks"].is_null());
    }
}

#[test]
fn real_iso_failrec_runner_exit_and_timeout() {
    for (script, timed_out, class, side) in [
        ("exit 3", false, "process", "worker_model"),
        ("kill -STOP \"$$\"", true, "budget", "environment"),
    ] {
        let fx = Fixture::new();
        let root = fx.prod.data_dir();
        fx.native_check_sandbox();
        std::fs::write(root.join("worker/check.sh"), script).unwrap();
        fx.check_policy(
            "sandbox_checks",
            json!({"argv":["sh", "check.sh"], "wall_s":1}),
        );
        fx.run_report_checks()
            .expect("run signed report's sandboxed checks");
        let row = json_row(fx.store().get("tasks", TASK).unwrap().unwrap());
        assert_eq!(
            row["runnerEvidence"]["outcome"],
            if timed_out { "unfinished" } else { "failed" }
        );
        assert_eq!(row["checks"][0]["timedOut"], timed_out);
        if timed_out {
            // A wall hit is not a failure: this round records none, and
            // the limit names the check's own timeout as its raise.
            assert!(row["runnerFailure"].is_null(), "{row}");
            assert_eq!(row["checks"][0]["limit"]["kind"], "wall");
            assert_eq!(row["checks"][0]["limit"]["scope"], "check");
            assert_eq!(row["checks"][0]["limit"]["key"], "wall_s");
            continue;
        }
        assert_eq!(row["checks"][0]["exitCode"], 3);
        let cause = &row["runnerFailure"]["cause"];
        assert_eq!(cause["primary_class"], class);
        assert_eq!(cause["side"], side);
        assert_eq!(cause["diagnosis"], "confirmed");
        assert_eq!(cause["filled_by"], "code");

        let request = fx.assign();
        let args = record_args(
            &request,
            "FAIL",
            Some("reason\nFAILREC class=brief-gap side=brief evidence=evt_123"),
        );
        let mut out = Vec::new();
        (fx.review)(&args, &fx.context, &mut out).expect("verdict after failed check");
        let event = &decode(&out)["review_event"];
        for key in [
            "primary_class",
            "side",
            "diagnosis",
            "filled_by",
            "evidence",
            "rule",
        ] {
            assert_eq!(
                &event[key], &cause[key],
                "{key} should come from the earlier check"
            );
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn real_iso_d34_runner_admits_detected_cargo_after_report() {
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "p110_failrec::real_iso_d34_runner_admits_detected_cargo_after_report",
    ) {
        return;
    }
    // The detected cargo check needs the host Rust toolchain below the
    // run's home; without it the premise is absent, as with the
    // bubblewrap guard elsewhere.
    if wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed().is_none() {
        assert!(
            std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
            "WEFTON_REQUIRE_REAL_BWRAP=1 but no host Rust toolchain is installed below the run's home"
        );
        eprintln!("SKIP real_iso_d34: no host Rust toolchain below the run's home");
        return;
    }
    for locked in [false, true] {
        let fx = Fixture::new();
        fx.native_check_sandbox();
        let worktree = fx.prod.data_dir().join("worker");
        std::fs::create_dir(worktree.join("src")).unwrap();
        std::fs::write(
            worktree.join("Cargo.toml"),
            "[package]\nname = \"d34-runner-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nmemchr = \"=2.8.3\"\n",
        )
        .unwrap();
        std::fs::write(
            worktree.join("src/lib.rs"),
            "#[test] fn offline_cargo_test() { assert_eq!(memchr::memchr(1, &[1]), Some(0)); }",
        )
        .unwrap();
        if locked {
            std::fs::write(
                worktree.join("Cargo.lock"),
                r#"version = 4

[[package]]
name = "d34-runner-fixture"
version = "0.1.0"
dependencies = ["memchr"]

[[package]]
name = "memchr"
version = "2.8.3"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98"
"#,
            )
            .unwrap();
        }
        // The check runs in a 256-task scope: bound the fixture build's
        // thread fan-out so transient threads cannot exhaust it when the
        // host is slow. The detected command and assertions are unchanged.
        std::fs::create_dir(worktree.join(".cargo")).unwrap();
        std::fs::write(
            worktree.join(".cargo/config.toml"),
            "[build]\njobs = 2\nrustflags = [\"-C\", \"codegen-units=1\"]\n",
        )
        .unwrap();
        let mut policy = JsonValue::Object(Default::default());
        wefton_review::verify_checks::apply_detected_cargo_check(&mut policy, locked).unwrap();
        fx.install_check_policy(policy);

        fx.run_report_checks()
            .expect("runner must admit the detected offline Cargo command");
        let row = json_row(fx.store().get("tasks", TASK).unwrap().unwrap());
        let mut argv = vec!["cargo", "test", "--offline"];
        if locked {
            argv.push("--locked");
        }
        let checks = row["checks"].as_array().expect("runner check evidence");
        assert_eq!(checks.len(), 1);
        let check = &checks[0];
        assert_eq!(check["argv"], json!(argv));
        assert_eq!(check["isolation"], "native");
        assert_eq!(check["infraError"], false, "{check}");
        assert!(check["spawnError"].is_null(), "{check}");
        assert!(check["exitCode"].is_i64(), "{check}");
        if locked {
            assert_eq!(check["exitCode"], 0, "{check}");
            assert!(
                check["stdoutTail"]
                    .as_str()
                    .is_some_and(|stdout| stdout.contains("1 passed")),
                "{check}"
            );
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn real_iso_scratch_takes_more_than_a_ram_disk_and_leaves_nothing() {
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "p110_failrec::real_iso_scratch_takes_more_than_a_ram_disk_and_leaves_nothing",
    ) {
        return;
    }
    let fx = Fixture::new();
    fx.native_check_sandbox();
    let worktree = fx.prod.data_dir().join("worker");
    std::fs::create_dir_all(worktree.join("src")).unwrap();
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"big-scratch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(worktree.join("src/lib.rs"), "#[test] fn built() {}").unwrap();
    // 700 MiB in the temporary folder, and a read-only folder left there.
    std::fs::write(
        worktree.join("build.rs"),
        r#"use std::io::Write;
use std::os::unix::fs::PermissionsExt;
fn main() {
    let tmp = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap());
    let closed = tmp.join("closed");
    std::fs::create_dir_all(&closed).unwrap();
    let mut big = std::fs::File::create(closed.join("big")).unwrap();
    let block = vec![7u8; 1 << 20];
    for _ in 0..700 {
        big.write_all(&block).unwrap();
    }
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
}
"#,
    )
    .unwrap();
    std::fs::create_dir(worktree.join(".cargo")).unwrap();
    std::fs::write(worktree.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
    let mut policy = JsonValue::Object(Default::default());
    wefton_review::verify_checks::apply_detected_cargo_check(&mut policy, false).unwrap();
    fx.install_check_policy(policy);

    fx.run_report_checks().unwrap();
    let row = json_row(fx.store().get("tasks", TASK).unwrap().unwrap());
    let check = &row["checks"][0];
    assert_eq!(check["exitCode"], 0, "{check}");
    let left: Vec<_> = std::fs::read_dir(fx.prod.data_dir().join("scratch"))
        .map(|spaces| spaces.flatten().map(|space| space.path()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "scratch left behind: {left:?}");
}
