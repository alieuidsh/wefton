use super::*;

pub(super) fn attempt<'a>(project: &'a str, id: &'a str, verdict: &'a str) -> Vec<&'a str> {
    vec![
        "record",
        "--project",
        project,
        "--goal-id",
        "g",
        "--task-id",
        "same",
        "--attempt-id",
        id,
        "--runtime",
        "rt",
        "--model",
        "m",
        "--tier",
        "T1",
        "--wall-seconds",
        "1",
        "--verdict",
        verdict,
        "--kind",
        "review",
        "--cost-usd",
        "1.25",
        "--json",
    ]
}

#[test]
fn pmg38_journal_restart() {
    let root = test_root("journal");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let paths = [
        super::super::plans_path(&ctx),
        super::super::telemetry_path(&ctx),
    ];
    let mut ids = vec![];
    for tag in ["one", "two", "three"] {
        ids.push(plan_id(&ctx, &["--file", tag]));
        call(&ctx, &attempt("A", tag, "PASS"));
        if tag == "two" {
            for path in &paths {
                let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
                file.set_len(file.metadata().unwrap().len() - 1).unwrap();
            }
        }
    }
    for id in &ids {
        assert_eq!(show_plan(&ctx, id)["plan_id"], *id);
    }
    assert_eq!(
        call(&ctx, &["telemetry", "--json"])["attempts"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    for path in &paths {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(b"{\"partial\":\n")
            .unwrap();
    }
    let before = paths.each_ref().map(|path| std::fs::read(path).unwrap());
    assert!(run_dispatch(&ctx, &attempt("A", "four", "FAIL")).is_err());
    assert!(
        run_dispatch(
            &ctx,
            &[
                "plan",
                "--actor",
                "human:test",
                "--project",
                TEST_PROJECT,
                "--goal",
                "goal: fix\nacceptance: test\nconstraints: local"
            ]
        )
        .is_err()
    );
    assert_eq!(
        paths.each_ref().map(|path| std::fs::read(path).unwrap()),
        before
    );
}

#[test]
fn torn_last_journal_line_recovers() {
    use std::io::Write;
    let root = test_root("torn");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let first = plan_id(&ctx, &[]);
    let path = super::super::plans_path(&ctx);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"plan_id\":\"partial")
        .unwrap();
    assert_eq!(show_plan(&ctx, &first)["plan_id"], first);
    let second = plan_id(&ctx, &[]);
    for id in [first, second] {
        assert_eq!(show_plan(&ctx, &id)["plan_id"], id);
    }
    assert_eq!(std::fs::read_to_string(path).unwrap().lines().count(), 2);
    assert!(
        std::fs::read_to_string(root.join("audit.log"))
            .unwrap()
            .contains("dispatch.journal.torn_tail")
    );
}

#[test]
fn mid_file_corruption_still_refused() {
    let root = test_root("corrupt");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let id = plan_id(&ctx, &[]);
    let path = super::super::plans_path(&ctx);
    let valid = std::fs::read_to_string(&path).unwrap();
    let broken = format!("{valid}{{broken\n{valid}");
    std::fs::write(&path, &broken).unwrap();
    let err = run_dispatch(&ctx, &["show", "--plan", &id]).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("plans_corrupt".into())
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
}

#[test]
fn soak_prune_keeps_unjudgeable_lines_and_dry_run_writes_nothing() {
    use super::super::retention::{JournalCutoffs, prune_dispatcher_journals};
    use std::collections::BTreeMap;
    let root = test_root("soak-prune");
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    // One old row, one corrupt line, one torn tail without a newline.
    let telemetry = dir.join("telemetry.jsonl");
    std::fs::write(
        &telemetry,
        "{\"attempt_id\":\"old\",\"recorded_at_ms\":1}\n{broken\n{\"attempt_id\":\"torn\",\"recorded_at_ms\":2}",
    )
    .unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let before = std::fs::read(&telemetry).unwrap();
    let dry = prune_dispatcher_journals(&root, &cutoffs, true).unwrap();
    assert_eq!((dry.telemetry_pruned, dry.telemetry_kept), (2, 1));
    assert_eq!(std::fs::read(&telemetry).unwrap(), before);
    let real = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    assert_eq!((real.telemetry_pruned, real.telemetry_kept), (2, 1));
    // The corrupt line stays byte-identical; the fold-generation marker is
    // bookkeeping the readers skip, not a kept row.
    let left = std::fs::read(&telemetry).unwrap();
    assert!(left.starts_with(b"{broken\n"), "{left:?}");
    assert!(
        left.windows(22).any(|w| w == b"wefton-fold-generation"),
        "{left:?}"
    );
    // Missing journals are not an error.
    let empty = test_root("soak-prune-empty");
    let report = prune_dispatcher_journals(&empty, &cutoffs, false).unwrap();
    assert_eq!(report.pruned(), 0);
}

#[test]
fn soak_prune_folds_dropped_rows_into_lifetime_totals() {
    // Statistics are summed up before their rows go. An old review
    // PASS folds into the summary; the retained rows still show a
    // first-pass over retained rows only, labeled as such.
    use super::super::retention::{JournalCutoffs, prune_dispatcher_journals};
    use std::collections::BTreeMap;
    let root = test_root("soak-fold");
    let ctx = test_context(&root);
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis() as u64)
        .unwrap_or(0);
    let old_ms = now_ms.saturating_sub(30 * 86_400_000);
    let row = |attempt: &str, kind: &str, verdict: &str, at: u64| {
        format!(
            "{{\"attempt_id\":\"{attempt}\",\"goal_id\":\"g\",\"task_id\":\"t-{attempt}\",\"kind\":\"{kind}\",\"project_id\":\"p\",\"plan_id\":\"plan\",\"runtime\":\"rt\",\"model\":\"m\",\"effort\":\"high\",\"tier\":\"T1\",\"wall_seconds\":10,\"verdict\":\"{verdict}\",\"quota_pct\":50.0,\"cost_usd\":1.0,\"recorded_at_ms\":{at}}}\n"
        )
    };
    std::fs::write(
        dir.join("telemetry.jsonl"),
        row("old-pass", "review", "PASS", old_ms)
            + &row("fresh-fail", "review", "FAIL", now_ms)
            + &row("fresh-work", "worker", "PASS", now_ms),
    )
    .unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: now_ms.saturating_sub(14 * 86_400_000),
        by_project: BTreeMap::new(),
    };
    let report = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    assert_eq!((report.telemetry_pruned, report.telemetry_kept), (1, 2));
    let out = run_dispatch(&ctx, &["telemetry", "--json"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    // The first pass is over the retained rows only, and says so.
    assert_eq!(value["first_pass"]["window"], "retained");
    assert_eq!(value["first_pass"]["fail"], 1);
    assert_eq!(value["first_pass"]["pass"], 0);
    // The optimiser table and the lifetime totals still count the folded row.
    let table = value["optimiser_table"].as_array().unwrap();
    assert_eq!(table.len(), 1);
    assert_eq!(table[0]["attempts"], 3);
    assert_eq!(table[0]["pass"], 1);
    assert_eq!(table[0]["fail"], 1);
    assert_eq!(table[0]["avg_quota_pct"], 50.0);
    assert_eq!(value["lifetime"]["attempts"], 3);
    assert_eq!(value["lifetime"]["pass"], 1);
    assert_eq!(value["lifetime"]["fail"], 1);
}

#[test]
fn soak_journals_prune_by_age_only_never_by_size() {
    // Versions collapse to the newest row per plan id with no size
    // cap at all: five large versions go however big the file is.
    use super::super::retention::{JournalCutoffs, prune_dispatcher_journals, prune_plans};
    use std::collections::BTreeMap;
    let root = test_root("soak-age");
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let plans = dir.join("plans.jsonl");
    let mut body = String::new();
    for version in 1..=5 {
        body.push_str(&format!(
            "{{\"plan_id\":\"plan-a\",\"status\":\"v{version}\",\"updated_at_ms\":{}}}\n",
            u64::MAX
        ));
    }
    body.push_str("{\"plan_id\":\"plan-b\",\"status\":\"only\"}\n");
    std::fs::write(&plans, &body).unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let (pruned, kept) = prune_plans(&plans, &cutoffs, false).unwrap();
    assert_eq!((pruned, kept), (4, 2));
    let left = std::fs::read_to_string(&plans).unwrap();
    assert!(left.contains("\"v5\""), "the newest row survives: {left:?}");
    assert!(left.contains("plan-b"), "the other plan survives: {left:?}");
    assert!(left.len() > 100, "no size cap shrinks it: {left:?}");
    // Telemetry: six fresh rows are far over the old tiny cap and all stay;
    // one old row goes and folds. Size never removes anything.
    let telemetry = dir.join("telemetry.jsonl");
    let mut rows = String::new();
    for index in 0..6 {
        rows.push_str(&format!(
            "{{\"attempt_id\":\"a-{index}\",\"goal_id\":\"g\",\"task_id\":\"t\",\"kind\":\"worker\",\"project_id\":\"p\",\"plan_id\":\"plan\",\"runtime\":\"rt\",\"model\":\"m\",\"tier\":\"T1\",\"wall_seconds\":1,\"verdict\":\"PASS\",\"recorded_at_ms\":{}}}\n",
            u64::MAX
        ));
    }
    rows.push_str("{\"attempt_id\":\"old\",\"goal_id\":\"g\",\"task_id\":\"t\",\"kind\":\"worker\",\"project_id\":\"p\",\"plan_id\":\"plan\",\"runtime\":\"rt\",\"model\":\"m\",\"tier\":\"T1\",\"wall_seconds\":1,\"verdict\":\"PASS\",\"recorded_at_ms\":1}\n");
    std::fs::write(&telemetry, &rows).unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let report = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    assert_eq!((report.telemetry_pruned, report.telemetry_kept), (1, 6));
    let left = std::fs::read_to_string(&telemetry).unwrap();
    assert!(left.contains("a-5"), "fresh rows survive: {left:?}");
    assert!(!left.contains("\"old\""), "the old row goes: {left:?}");
    let fold =
        super::super::retention::SummaryFold::load(&dir.join("telemetry-summary.json")).unwrap();
    assert_eq!(fold.attempts, 1, "the dropped row folds");
}

#[test]
fn soak_prune_keeps_active_plans_whatever_their_age() {
    // Versions collapse to the newest row per plan id, but a
    // plan that is launching, launched or reviewing is never pruned,
    // whatever its age; a finished plan's newest row stays for the window.
    use super::super::retention::{JournalCutoffs, prune_plans};
    use std::collections::BTreeMap;
    let root = test_root("soak-plans");
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let plans = dir.join("plans.jsonl");
    let row = |id: &str, status: &str, at: Option<u64>| {
        let at = at.map_or("null".into(), |ms| ms.to_string());
        format!(
            "{{\"plan_id\":\"{id}\",\"project_id\":\"p\",\"status\":\"{status}\",\"updated_at_ms\":{at}}}\n"
        )
    };
    // Active plan with three ancient versions: only the dedup bites.
    // Finished plans: old newest goes, fresh newest stays, unstamped stays.
    std::fs::write(
        &plans,
        row("active", "launching", Some(1))
            + &row("active", "launched", Some(2))
            + &row("old-done", "done", Some(1))
            + &row("fresh-done", "done", Some(u64::MAX))
            + &row("no-stamp", "done", None)
            + "{broken\n",
    )
    .unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let (pruned, kept) = prune_plans(&plans, &cutoffs, false).unwrap();
    assert_eq!((pruned, kept), (2, 4));
    let left = std::fs::read_to_string(&plans).unwrap();
    assert!(
        left.contains("\"launched\""),
        "the active plan survives: {left:?}"
    );
    assert!(
        !left.contains("\"launching\""),
        "its old version collapses: {left:?}"
    );
    assert!(
        !left.contains("old-done"),
        "the old finished newest goes: {left:?}"
    );
    assert!(
        left.contains("fresh-done"),
        "the fresh finished newest stays: {left:?}"
    );
    assert!(
        left.contains("no-stamp"),
        "the unstamped newest stays: {left:?}"
    );
    assert!(left.contains("{broken"), "the corrupt line stays: {left:?}");
}

#[test]
fn soak_prune_fold_is_idempotent_across_a_crash() {
    // A crash between the summary write and the journal rewrite must count
    // each row once: the recovery pass skips the rows the summary's
    // generation and keys already cover.
    use super::super::retention::{JournalCutoffs, SummaryFold, prune_dispatcher_journals};
    use std::collections::BTreeMap;
    let root = test_root("soak-crash");
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let telemetry = dir.join("telemetry.jsonl");
    let summary = dir.join("telemetry-summary.json");
    let row = "{\"attempt_id\":\"old\",\"goal_id\":\"g\",\"task_id\":\"t\",\"kind\":\"review\",\"project_id\":\"p\",\"plan_id\":\"plan\",\"runtime\":\"rt\",\"model\":\"m\",\"effort\":\"high\",\"tier\":\"T1\",\"wall_seconds\":7,\"verdict\":\"PASS\",\"quota_pct\":50.0,\"cost_usd\":1.0,\"recorded_at_ms\":1}\n";
    std::fs::write(&telemetry, row).unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let first = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    assert_eq!((first.telemetry_pruned, first.telemetry_kept), (1, 0));
    // The crash: the journal rewrite never happens; the rows are still there.
    std::fs::write(&telemetry, row).unwrap();
    let before_recovery = call(&test_context(&root), &["telemetry", "--json"]);
    assert_eq!(before_recovery["lifetime"]["attempts"], 1);
    assert_eq!(before_recovery["optimiser_table"][0]["attempts"], 1);
    // A widened window keeps the already-folded row, while another row
    // remains old enough to prune. The pending generation must not move.
    let other = row
        .replace("\"attempt_id\":\"old\"", "\"attempt_id\":\"older\"")
        .replace("\"recorded_at_ms\":1", "\"recorded_at_ms\":0");
    let interrupted = format!("{row}{other}");
    std::fs::write(&telemetry, &interrupted).unwrap();
    let widened = JournalCutoffs {
        widest_ms: 1,
        by_project: BTreeMap::new(),
    };
    prune_dispatcher_journals(&root, &widened, false).unwrap();
    assert_eq!(std::fs::read_to_string(&telemetry).unwrap(), interrupted);
    assert_eq!(
        call(&test_context(&root), &["telemetry", "--json"])["lifetime"]["attempts"],
        2
    );
    std::fs::write(&telemetry, row).unwrap();
    let second = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    // The row still leaves the journal, but folds nothing twice.
    assert_eq!((second.telemetry_pruned, second.telemetry_kept), (1, 0));
    let fold = SummaryFold::load(&summary).unwrap();
    assert_eq!(fold.attempts, 1, "the row folds once, not twice");
    assert_eq!(fold.pass, 1);
    assert_eq!(fold.wall_seconds, 7);
}

#[test]
fn soak_prune_summary_answers_one_project_only() {
    // FOLLOW-UP: a project-filtered answer never counts another project's
    // folded rows. Prune one B attempt away, then ask for A.
    use super::super::retention::{JournalCutoffs, prune_dispatcher_journals};
    use std::collections::BTreeMap;
    let root = test_root("soak-scope");
    let ctx = test_context(&root);
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    let row = |project: &str| {
        format!(
            "{{\"attempt_id\":\"a-{project}\",\"goal_id\":\"g\",\"task_id\":\"t-{project}\",\"kind\":\"review\",\"project_id\":\"{project}\",\"plan_id\":\"plan\",\"runtime\":\"rt\",\"model\":\"m\",\"effort\":\"high\",\"tier\":\"T1\",\"wall_seconds\":1,\"verdict\":\"PASS\",\"quota_pct\":50.0,\"cost_usd\":1.0,\"recorded_at_ms\":1}}\n"
        )
    };
    std::fs::write(dir.join("telemetry.jsonl"), row("a") + &row("b")).unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let report = prune_dispatcher_journals(&root, &cutoffs, false).unwrap();
    assert_eq!((report.telemetry_pruned, report.telemetry_kept), (2, 0));
    let out = run_dispatch(&ctx, &["telemetry", "--json", "--project", "a"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        value["lifetime"]["attempts"], 1,
        "B's folded row is not A's: {value:?}"
    );
    assert_eq!(value["lifetime"]["pass"], 1);
}

#[test]
fn soak_prune_corrupt_summary_is_an_error_never_zeros() {
    // FOLLOW-UP: a summary that cannot be read is an error that says so.
    use super::super::retention::{JournalCutoffs, prune_dispatcher_journals};
    use std::collections::BTreeMap;
    let root = test_root("soak-badsum");
    let ctx = test_context(&root);
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("telemetry-summary.json"), "{broken").unwrap();
    let cutoffs = JournalCutoffs {
        widest_ms: 100,
        by_project: BTreeMap::new(),
    };
    let err = prune_dispatcher_journals(&root, &cutoffs, false).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("dispatch_summary_corrupt".into())
    );
    let err = run_dispatch(&ctx, &["telemetry", "--json"]).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("dispatch_summary_corrupt".into())
    );
}

#[test]
fn record_never_recreates_a_removed_root() {
    let root = test_root("gone");
    let ctx = test_context(&root);
    seed_catalog(&ctx);
    let data_dir = ctx.data_dir.clone();
    std::fs::remove_dir_all(&data_dir).unwrap();
    assert!(run_dispatch(&ctx, &attempt("A", "gone-1", "PASS")).is_err());
    assert!(
        !data_dir.exists(),
        "dispatch record must not recreate a removed root"
    );
}

#[test]
fn soak_telemetry_keeps_legacy_summary_buckets_under_unknown_project() {
    let root = test_root("soak-legacy-summary");
    let ctx = test_context(&root);
    let dir = root.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("telemetry-summary.json"),
        serde_json::json!({
            "attempts": 2,
            "buckets": {"T1\0rt\0model\0high": {"attempts": 2, "pass": 1}},
        })
        .to_string(),
    )
    .unwrap();
    let report = call(
        &ctx,
        &["telemetry", "--json", "--project", "unknown project"],
    );
    assert_eq!(report["lifetime"]["attempts"], 2);
    let bucket = &report["optimiser_table"][0];
    assert_eq!(bucket["tier"], "T1");
    assert_eq!(bucket["runtime"], "rt");
    assert_eq!(bucket["model"], "model");
    assert_eq!(bucket["effort"], "high");
}
