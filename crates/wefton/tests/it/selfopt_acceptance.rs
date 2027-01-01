//! ACCEPTANCE: SELFOPT
#![cfg(target_os = "linux")]
use crate::harness;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const TASK: &str = "task_5123456789abcdef0123456789abcdef";
const AUTHOR: &str = "agent_5123456789abcdef0123456789abcdef";
const REVIEWER: &str = "agent_6123456789abcdef0123456789abcdef";
const SIGNER: &str = "agent:agent_6123456789abcdef0123456789abcdef";
const DISPATCHER: &str = "agent_7123456789abcdef0123456789abcdef";

mod stats;

struct Fixture {
    h: harness::Prod,
    task: String,
    request: String,
    tip: String,
    path: String,
}
impl Fixture {
    fn new() -> Self {
        let h = harness::Prod::new();
        h.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, DISPATCHER);
        Self::assign(h, TASK)
    }
    fn assign(h: harness::Prod, task: &str) -> Self {
        let result = h.run_cli(&[
            "review",
            "assign",
            task,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--json",
        ]);
        assert!(result.status.success(), "{}", result.stderr_str());
        let value: Value = serde_json::from_slice(&result.stdout).unwrap();
        let request = value["review_request"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let tip = value["tip"].as_str().unwrap().to_owned();
        let path = h
            .data_dir()
            .join("findings.json")
            .to_string_lossy()
            .into_owned();
        Self {
            h,
            task: task.into(),
            request,
            tip,
            path,
        }
    }
    fn write(&self, bytes: &str) {
        std::fs::write(&self.path, bytes).unwrap();
    }
    fn record(&self, verdict: &str, file: bool) -> harness::ext::CliOutput {
        self.h.run_cli(&self.record_args(verdict, file))
    }
    fn record_args<'a>(&'a self, verdict: &'a str, file: bool) -> Vec<&'a str> {
        let mut args = vec![
            "review",
            "record",
            &self.task,
            "--project",
            PROJECT,
            "--actor",
            SIGNER,
            "--reviewer",
            REVIEWER,
            "--verdict",
            verdict,
            "--request",
            &self.request,
        ];
        if file {
            args.extend(["--findings-file", &self.path]);
        }
        args
    }
    fn rows(&self, collection: &str) -> Vec<Value> {
        let state = self.h.state_inputs().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        store
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .map(|row| {
                serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
                    &JsonValue::Object(row.fields),
                ))
                .unwrap()
            })
            .collect()
    }
    fn task(&self) -> Value {
        let state = self.h.state_inputs().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        let row = store.get("tasks", TASK).unwrap().unwrap();
        serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
            &JsonValue::Object(row.fields),
        ))
        .unwrap()
    }
}
impl Fixture {
    /// `n` tasks reviewed before this run, stored as a review leaves them.
    /// Needs one recorded verdict as the pattern.
    fn earlier(&self, name: &str, n: usize, verdict: &str, class: &str) {
        let state = self.h.state_inputs().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        let event = store
            .list("quality-events", &|row| {
                row.fields.get("task_id") == Some(&JsonValue::String(TASK.into()))
            })
            .unwrap()
            .remove(0);
        let mut task = store.get("tasks", TASK).unwrap().unwrap();
        task.fields
            .insert("state".into(), JsonValue::String("DONE".into()));
        store.delete("optimizer-stats", PROJECT, None).unwrap();
        let mut changes = Vec::new();
        for i in 0..n {
            let id = format!("task_{name}{i}");
            let mut fields = event.fields.clone();
            fields.remove("optimizerCounted");
            let secs = 1_700_000_000
                + if matches!(name, "good" | "edge") {
                    10_000
                } else {
                    0
                }
                + i as u64;
            fields.insert(
                "date".into(),
                JsonValue::Object(
                    [
                        (
                            "secs".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                secs,
                            )),
                        ),
                        (
                            "nanos".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                0,
                            )),
                        ),
                    ]
                    .into(),
                ),
            );
            let event_id = format!("{}-{name}{i}", event.id);
            fields.insert("task_id".into(), JsonValue::String(id.clone()));
            fields.insert("event_id".into(), JsonValue::String(event_id.clone()));
            fields.insert("verdict".into(), JsonValue::String(verdict.into()));
            if let Some(JsonValue::Array(findings)) = fields.get_mut("findings") {
                if verdict == "PASS" {
                    findings.clear();
                }
                for finding in findings {
                    if let JsonValue::Object(finding) = finding {
                        finding.insert("root_cause_class".into(), JsonValue::String(class.into()));
                        finding.insert("quote".into(), JsonValue::String("output".into()));
                    }
                }
            }
            let mut insert = |collection: &str, id: String, fields| {
                changes.push(wefton_state_ports::store::AuditedChange::Insert {
                    collection: collection.into(),
                    record: InsertRecord { id, fields },
                });
            };
            insert("quality-events", event_id, fields);
            insert("tasks", id, task.fields.clone());
        }
        store.commit_batch(&changes).unwrap();
    }

    fn round(&self) {
        assert_success(&self.h.run_cli(&[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ]));
    }

    fn index_history(&self) {
        let state = self.h.state_inputs().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        for _ in 0..128 {
            if wefton_review::review::optimizer_stats::rebuild(
                store,
                PROJECT,
                self.h.execution_inputs().clock.as_ref(),
            )
            .unwrap()
            .ready()
            {
                return;
            }
        }
        panic!("verdict backfill did not finish");
    }
    fn status(&self) -> String {
        let out = self
            .h
            .run_cli(&["optimize", "status", "--project", PROJECT]);
        assert_success(&out);
        String::from_utf8(out.stdout).unwrap()
    }
}
fn digests(f: &Fixture) -> usize {
    f.rows("messages")
        .into_iter()
        .filter(|row| row.to_string().contains("Self-optimization"))
        .count()
}
fn sample(tip: &str) -> String {
    json!([
    {"class":"test-weak", "severity":"blocking", "fault":"engineer", "text":"missing case", "evidence":"test output", "cites":" acceptance item ", "provenance":[{"file":"src/lib.rs", "lines":"3-5", "sha":tip}]},
    {"class":"edge-case", "severity":"non-blocking", "fault":"brief", "text":"detail", "evidence":"report"}
]).to_string()
}
fn assert_success(out: &harness::ext::CliOutput) {
    assert!(out.status.success(), "{}", out.stderr_str());
}

#[test]
fn signed_review_findings_recorded() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    let events = f.rows("quality-events");
    assert_eq!(events.len(), 1);
    let key = format!("{PROJECT}\n{TASK}\n{}\n0\nproduction", f.request);
    let digest = Sha256::digest(key.as_bytes());
    let id = format!(
        "evt_{}",
        digest[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    assert_eq!(events[0]["event_id"], id);
    let findings = events[0]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["root_cause_class"], "test-weak");
    assert_eq!(findings[0]["severity"], "blocking");
    assert_eq!(findings[0]["fault"], "worker");
    assert_eq!(findings[0]["quote"], "test output");
    assert_eq!(findings[0]["acceptance"], true);
    assert_eq!(
        findings[0]["provenance"],
        json!([{"file":"src/lib.rs", "lines":"3-5", "sha":f.tip}])
    );
    assert_eq!(findings[1]["acceptance"], false);
    assert_eq!(findings[1]["provenance"], json!([]));
    assert_eq!(f.task()["state"], "IN_PROGRESS");
    assert_eq!(f.task()["reworkRound"], 1);
}
#[test]
fn signed_review_findings_replay() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    let first_output = f.record("FAIL", true);
    assert_success(&first_output);
    let first = f.rows("quality-events");
    let replay = f.record("FAIL", true);
    assert_success(&replay);
    let first_json: Value = serde_json::from_slice(&first_output.stdout).unwrap();
    let replay_json: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(first_json["review_event"], first[0]);
    assert_eq!(replay_json["review_event"], first[0]);
    assert_eq!(
        replay_json["recorded_review"],
        first_json["recorded_review"]
    );
    assert_eq!(f.rows("quality-events"), first);
    assert_eq!(first.len(), 1);
}
#[test]
fn signed_review_findings_identity_collision() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    let before = f.rows("quality-events");
    let task = f.task();
    f.write("[]");
    let result = f.record("FAIL", true);
    assert!(!result.status.success());
    assert!(
        result.stderr_str().contains("review_findings_conflict"),
        "{}",
        result.stderr_str()
    );
    assert_eq!(f.rows("quality-events"), before);
    assert_eq!(f.task(), task);
    assert_eq!(before.len(), 1);
}
#[test]
fn signed_review_findings_crash_restart() {
    let f = Fixture::new();
    let initial = f.task();
    assert_eq!(initial["state"], "REPORTED");
    f.write("{");
    assert!(!f.record("FAIL", true).status.success());
    assert!(f.rows("quality-events").is_empty());
    assert_eq!(f.task(), initial);
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    let task = f.task();
    let events = f.rows("quality-events");
    let messages = f.rows("messages");
    assert_eq!(task["state"], "IN_PROGRESS");
    assert_eq!(task["reworkRound"], 1);
    assert_eq!(events.len(), 1);
    assert_success(&f.record("FAIL", true));
    assert_eq!(f.task(), task);
    assert_eq!(f.rows("quality-events"), events);
    assert_eq!(f.rows("messages"), messages);
}
#[test]
fn signed_review_findings_empty_pass() {
    let f = Fixture::new();
    assert_success(&f.record("PASS", false));
    let events = f.rows("quality-events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["findings"], json!([]));
    assert_eq!(events[0]["fault"], "none");
    assert_eq!(f.task()["state"], "REPORTED");
    f.write("[]");
    assert_success(&f.record("PASS", true));
    assert_eq!(f.rows("quality-events"), events);
}
#[test]
fn signed_review_findings_unknown_class() {
    let f = Fixture::new();
    let initial = f.task();
    std::fs::write(&f.path, [0xff]).unwrap();
    assert!(!f.record("FAIL", true).status.success());
    assert_eq!(f.task(), initial);
    assert!(f.rows("quality-events").is_empty());
    f.write("[");
    assert!(!f.record("FAIL", true).status.success());
    assert_eq!(f.task(), initial);
    assert!(f.rows("quality-events").is_empty());
    for invalid in [
        json!({}),
        json!([{"class":"x", "severity":"major", "fault":"none", "text":"t", "evidence":"e"}]),
        json!([{"class":"x", "severity":"blocking", "fault":"bad", "text":"t", "evidence":"e"}]),
        json!([{"class":"x", "severity":"blocking", "fault":"none", "text":"t", "evidence":"e", "provenance":[{"file":"f", "lines":"2-1", "sha":f.tip}]}]),
    ] {
        f.write(&invalid.to_string());
        assert!(!f.record("FAIL", true).status.success());
        assert_eq!(f.task(), initial);
        assert!(f.rows("quality-events").is_empty());
    }
    let mut item: Value = serde_json::from_str(&sample(&f.tip)).unwrap();
    item[0]["provenance"][0]["sha"] = json!("1234567");
    f.write(&item.to_string());
    assert!(!f.record("FAIL", true).status.success());
    assert_eq!(f.task(), initial);
    assert!(f.rows("quality-events").is_empty());
    item[0]["provenance"][0]["sha"] = json!(&f.tip[..7]);
    item[1]["cites"] = json!("  ");
    item[0]["class"] = json!("unlisted");
    f.write(&item.to_string());
    assert_success(&f.record("FAIL", true));
    let events = f.rows("quality-events");
    assert_eq!(events[0]["findings"][0]["root_cause_class"], "other");
    assert_eq!(
        events[0]["findings"][0]["provenance"][0]["sha"],
        &f.tip[..7]
    );
    assert_eq!(events[0]["findings"][1]["acceptance"], false);
    assert!(
        events[0]["findings"][0]["quote"]
            .as_str()
            .unwrap()
            .contains("unlisted")
    );
    let no_tip = Fixture::new();
    let state = no_tip.h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("tip");
            Ok(Some(row.clone()))
        })
        .unwrap();
    item[0]["provenance"][0]["sha"] = json!("unverified");
    no_tip.write(&item.to_string());
    assert_success(&no_tip.record("FAIL", true));
    assert_eq!(
        no_tip.rows("quality-events")[0]["findings"][0]["provenance"][0]["sha"],
        "unverified"
    );
}

#[test]
fn a_new_project_optimizes_without_a_file() {
    let f = Fixture::new();
    let status = |f: &Fixture| {
        let out = f.h.run_cli(&["optimize", "status", "--project", PROJECT]);
        assert_success(&out);
        String::from_utf8(out.stdout).unwrap()
    };
    let new = status(&f);
    assert!(new.starts_with("Optimization is on."), "{new}");
    assert!(new.contains("8 more first reviews are needed"), "{new}");
    assert!(new.contains("Paired tests are not active yet"), "{new}");

    assert!(new.contains("only analyzes reviews"));
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    let one = status(&f);
    assert!(one.contains("0 of 1;"), "{one}");
    assert!(one.contains("7 more first reviews are needed"), "{one}");

    let set = |value: &str| {
        f.h.run_cli(&[
            "settings",
            "set",
            "optimize.mode",
            value,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ])
    };
    assert!(!set("sometimes").status.success());
    assert_success(&set("off"));
    let off = status(&f);
    assert!(off.starts_with("Optimization is off"), "{off}");
    assert!(off.contains("只分析審查結果"));
    assert_success(&set("propose"));
    let json =
        f.h.run_cli(&["optimize", "status", "--project", PROJECT, "--json"]);
    assert_success(&json);
    let value: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["mode"], "propose", "{value}");
    assert!(
        value["mode_notice"]
            .as_str()
            .unwrap()
            .contains("only analyzes reviews")
    );
    assert_eq!(value["paired_tests_active"], false, "{value}");
    assert_eq!(value["reviews_needed"], 7, "{value}");
}

#[test]
fn configured_off_status_shows_the_same_switch_as_a_new_project() {
    let f = Fixture::new();
    assert_success(&f.h.run_cli(&[
        "settings",
        "set",
        "optimize.mode",
        "off",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]));
    let switch = || {
        let out = f.h.run_cli(&["optimize", "status", "--project", PROJECT]);
        assert_success(&out);
        let text = String::from_utf8(out.stdout).unwrap();
        let cmd = text
            .split('`')
            .find(|part| part.starts_with("wefton settings set "))
            .expect(&text);
        assert!(
            cmd.contains(&format!("optimize.mode auto --project {PROJECT}")),
            "{cmd}"
        );
        cmd.to_owned()
    };
    let before = switch();
    let catalog: Vec<_> = ["base", "review"].into_iter().map(|model| json!({
        "model":model,"runtime":"local","vendor":"test","pool":"fixture","tier":1,"efforts":["low"]
    })).collect();
    f.write(
        &json!({"baseline":{"model":"base","effort":"low"},"catalog":catalog,
        "reviewer":"review","researcher":"base","dispatcher":"base","stronger":"base",
        "rubric":"fixed","limits":{"fixture":1000},"max_tokens":20})
        .to_string(),
    );
    assert_success(&f.h.run_cli(&[
        "optimize",
        "configure",
        "--file",
        &f.path,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]));
    let after = switch();
    assert_eq!(after, before);
    let mut words = shlex::split(&after).unwrap();
    let option = |flag: &str| words.iter().position(|w| w == flag).unwrap() + 1;
    assert_eq!(words[option("--actor")], "human:<name>");
    assert_eq!(
        std::path::Path::new(&words[option("--data-dir")]),
        f.h.data_dir()
    );
    let actor = option("--actor");
    words[actor] = "human:operator".into();
    let output = crate::harness::ext::run_command_timeout(
        crate::harness::ext::wefton_command().args(&words[1..]),
        std::time::Duration::from_secs(30),
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    let status =
        f.h.run_cli(&["optimize", "status", "--project", PROJECT, "--json"]);
    assert_success(&status);
    let value: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["configured"], true);
    assert_eq!(value["mode"], "auto");
}

#[test]
fn the_leader_hears_a_common_cause_once() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    assert_eq!(digests(&f), 0, "one review says nothing");

    // Seven more tasks with the same first review, as stand-in history.
    f.earlier("old", 7, "FAIL", "test-weak");
    f.index_history();
    assert_success(&f.record("FAIL", true));
    assert_eq!(digests(&f), 1);
    let notice = f
        .rows("messages")
        .into_iter()
        .find(|row| row.to_string().contains("Self-optimization"))
        .unwrap()
        .to_string();
    assert!(
        notice.contains("自主優化") && notice.contains("首次審查"),
        "{notice}"
    );
    assert_success(&f.record("FAIL", true));
    assert_eq!(digests(&f), 1);
    // The same cause, with a changed failure count, replays the same body.
    f.earlier("extra", 1, "FAIL", "test-weak");
    f.index_history();
    let replay = f.record("FAIL", true);
    assert_success(&replay);
    assert!(!replay.stderr_str().contains("idempotency"));
    assert_eq!(digests(&f), 1);
    let out = f.h.run_cli(&["optimize", "status", "--project", PROJECT]);
    assert_success(&out);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("test-weak"), "{text}");
}

#[test]
fn spec_advice_points_to_spec_status() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    f.earlier("spec", 8, "FAIL", "test-weak");
    let state = f.h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    for i in 0..8 {
        store
            .update("tasks", &format!("task_spec{i}"), None, &mut |row| {
                row.fields
                    .insert("unitType".into(), JsonValue::String("spec".into()));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    f.index_history();
    assert_success(&f.record("FAIL", true));
    let text = serde_json::to_string(&f.rows("messages")).unwrap();
    assert!(text.contains("--unit spec"), "{text}");
    assert!(text.contains("自主優化"), "{text}");
}

/// Verdicts that no `review record` command brought: the runner reads them.
#[test]
fn the_runner_reports_reviews_nobody_typed() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    f.earlier("old", 7, "FAIL", "test-weak");
    assert_eq!(digests(&f), 0);
    f.round();
    f.round();
    assert_eq!(digests(&f), 1);
}

#[test]
fn automated_check_notice_is_bilingual() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    f.earlier("old", 8, "FAIL", "test");
    f.index_history();
    f.round();
    f.round();
    let notice = f
        .rows("messages")
        .into_iter()
        .find(|row| row.to_string().contains("automated check"))
        .expect("the leader gets the check advice")
        .to_string();
    assert!(
        notice.contains("自主優化") && notice.contains("自動檢查"),
        "{notice}"
    );
}

#[test]
fn failures_without_a_named_class_are_no_common_cause() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    f.earlier("other", 9, "FAIL", "other");
    f.index_history();
    let text = f.status();
    assert!(text.contains("have no common cause"), "{text}");
    f.earlier("edge", 5, "FAIL", "edge-case");
    f.index_history();
    let text = f.status();
    assert!(text.contains("failures: edge-case."), "{text}");
    assert_success(&f.record("FAIL", true));
    assert_eq!(digests(&f), 1);
    assert!(
        !f.rows("messages")
            .iter()
            .any(|row| row.to_string().contains("first reviews: other")),
    );
}

/// A project that was reviewed before anything optimized it is judged from
/// its newest reviews only.
#[test]
fn old_reviews_give_way_to_newer_ones() {
    let f = Fixture::new();
    f.write(&sample(&f.tip));
    assert_success(&f.record("FAIL", true));
    f.earlier("bad", 11, "FAIL", "spec-gap");
    f.index_history();
    let text = f.status();
    assert!(text.contains("failures: spec-gap."), "{text}");
    f.earlier("good", 40, "PASS", "");
    f.index_history();
    let text = f.status();
    assert!(text.contains("of the last 40 passed"), "{text}");
}
