use wefton_contracts::review_choice::StoredAnswer;
use wefton_dispatcher_rules::dependency::{DependencyKind, Part, assess, paths_overlap};
use wefton_dispatcher_rules::difficulty::{Tier, check_overdue, size_note};
use wefton_dispatcher_rules::route::{
    CatalogHold, CatalogModel, RouteOutcome, canonical_runtime, reviewer_for, route, row_class,
};
use wefton_dispatcher_rules::telemetry::{AttemptKind, AttemptRecord, first_pass, optimiser_table};

fn paced(
    runtime: &str,
    name: &str,
    quota: u32,
    remaining: f64,
    hours_left: f64,
    window: &str,
) -> CatalogModel {
    // Fixture allowance only (remaining/hours, reserve 0). The live
    // catalog computes this via usage-rules `window_line`; the rule here
    // only orders by the value.
    CatalogModel {
        quota_pct: Some(quota),
        pace_allowance: Some(remaining / hours_left),
        pace_hours_left: Some(hours_left),
        pace_remaining: Some(remaining),
        pace_window: Some(window.into()),
        ..model(runtime, name, 0)
    }
}

fn held(reason: &str, exhausted: bool) -> CatalogHold {
    CatalogHold {
        reason: reason.into(),
        exhausted,
    }
}

fn part(id: &str, files: &[&str], deps: &[&str]) -> Part {
    Part {
        id: id.into(),
        title: id.into(),
        files: files.iter().map(|s| s.to_string()).collect(),
        depends_on: deps.iter().map(|s| s.to_string()).collect(),
    }
}
fn model(runtime: &str, name: &str, load: u64) -> CatalogModel {
    CatalogModel {
        runtime: runtime.into(),
        model: name.into(),
        efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        is_main_model: false,
        class: None,
        available: true,
        load_count: load,
        quota_pct: Some(10),
        blocked_hours_left: None,
        effort_required: false,
        hold: None,
        cost_rank: 2,
        pace_allowance: None,
        pace_hours_left: None,
        pace_remaining: None,
        pace_window: None,
        pace_unknown_why: None,
    }
}
fn classed(runtime: &str, name: &str, class: &str) -> CatalogModel {
    CatalogModel {
        class: Some(class.into()),
        ..model(runtime, name, 0)
    }
}
fn cheap(runtime: &str, name: &str) -> CatalogModel {
    CatalogModel {
        cost_rank: 0,
        ..model(runtime, name, 0)
    }
}
fn pricey(runtime: &str, name: &str) -> CatalogModel {
    CatalogModel {
        cost_rank: 9,
        ..model(runtime, name, 0)
    }
}
fn rec(task: &str, verdict: &str) -> AttemptRecord {
    rec_kind(task, verdict, AttemptKind::Review)
}
#[test]
fn same_vendor_answer_reads_the_diversity_setting() {
    use StoredAnswer::{No, Off, Unanswered, Yes};
    // An explicitly stored `prefer` is the leader's yes (`off` keeps
    // its own meaning and counts as answered); nothing stored or
    // `auto` is unanswered.
    for (mode, want) in [
        (None, Unanswered),
        (Some("prefer"), Yes),
        (Some("auto"), Unanswered),
        (Some("off"), Off),
        (Some("runtime"), Off),
        (Some("model"), Off),
        (Some("keep"), Off),
        (Some("require"), No),
    ] {
        assert_eq!(StoredAnswer::of_diversity(mode), want, "{mode:?}");
    }
}

fn rec_kind(task: &str, verdict: &str, kind: AttemptKind) -> AttemptRecord {
    AttemptRecord {
        goal_id: "g1".into(),
        task_id: task.into(),
        attempt_id: format!("a-{task}-{verdict}"),
        kind,
        runtime: "google.agy".into(),
        model: "gemini-4-neon".into(),
        effort: Some("high".into()),
        tier: "T2".into(),
        wall_seconds: 60,
        verdict: verdict.into(),
        quota_pct: Some(1.0),
        cost_usd: None,
    }
}

#[test]
fn dependent_chain_goes_to_one_owner() {
    let d = assess(
        &[
            part("a", &["src/api.rs"], &[]),
            part("b", &["src/client.rs"], &["a"]),
        ],
        &[],
    );
    assert_eq!(d.kind, DependencyKind::SingleOwnerChain);
}

#[test]
fn independent_parts_run_in_parallel() {
    let d = assess(
        &[
            part("a", &["src/a.rs"], &[]),
            part("b", &["docs/b.md"], &[]),
        ],
        &[],
    );
    assert_eq!(d.kind, DependencyKind::ParallelIndependent);
}

#[test]
fn inflight_overlap_is_conflict_not_dependency() {
    let d = assess(&[part("a", &["src/a.rs"], &[])], &["src/a.rs".into()]);
    assert_eq!(d.kind, DependencyKind::QueuedConflict);
    assert!(d.conflicts[0].contains("conflict, not a dependency"));
}

#[test]
fn shared_file_between_parts_is_a_chain() {
    let d = assess(
        &[
            part("a", &["src/shared.rs"], &[]),
            part("b", &["src/shared.rs"], &[]),
        ],
        &[],
    );
    assert_eq!(d.kind, DependencyKind::SingleOwnerChain);
}

#[test]
fn large_change_triggers_reassessment_not_model_pick() {
    let (reassess, reasons) = size_note(Some(5000));
    assert!(reassess);
    assert!(reasons[0].contains("5000"));
    assert!(!size_note(Some(500)).0);
}

#[test]
fn routing_uses_live_catalog_and_spreads_load() {
    let catalog = vec![
        model("google.agy", "gemini-4-neon", 5),
        model("openai.codex", "gpt-6.3-astra", 0),
    ];
    match route(Tier::T3, &catalog) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt-6.3-astra"),
        other => panic!("expected routed, got {other:?}"),
    }
}

#[test]
fn unavailable_model_holds_without_silent_swap() {
    let mut catalog = vec![model("google.agy", "gemini-4-neon", 0)];
    catalog[0].available = false;
    assert!(matches!(
        route(Tier::T3, &catalog),
        RouteOutcome::Hold { .. }
    ));
    let blocked = vec![CatalogModel {
        hold: Some(held("short window blocked", false)),
        ..model("google.agy", "gemini-4-neon", 0)
    }];
    assert!(matches!(
        route(Tier::T3, &blocked),
        RouteOutcome::Hold { .. }
    ));
}

#[test]
fn reviewer_at_least_task_tier_and_cross_vendor_for_t3() {
    let catalog = vec![
        model("google.agy", "gemini-4-neon", 0),
        model("openai.codex", "gpt-6.3-astra", 0),
    ];
    match reviewer_for(
        Tier::T3,
        "google.agy",
        "gemini-4-neon",
        &catalog,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.runtime, "openai.codex"),
        other => panic!("expected cross-vendor reviewer, got {other:?}"),
    }
    // The single switch turns the cross-vendor rule off.
    match reviewer_for(
        Tier::T3,
        "google.agy",
        "gemini-4-neon",
        &catalog,
        false,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(_) => {}
        other => panic!("expected routed reviewer, got {other:?}"),
    }
}

#[test]
fn wall_clock_limits_by_tier() {
    assert_eq!(Tier::T1.wall_clock_minutes(), 45);
    assert_eq!(Tier::T2.wall_clock_minutes(), 120);
    assert_eq!(Tier::T3.wall_clock_minutes(), 240);
    assert!(check_overdue(Tier::T1, 46).is_some());
    assert!(check_overdue(Tier::T1, 10).is_none());
}

#[test]
fn first_pass_excludes_inconclusive() {
    let records = vec![
        rec("t1", "PASS"),
        rec("t2", "FAIL"),
        rec("t3", "INCONCLUSIVE"),
    ];
    let table = first_pass(&records);
    assert_eq!(table.pass, 1);
    assert_eq!(table.fail, 1);
    assert_eq!(table.inconclusive, 1);
    assert_eq!(table.rate_percent, Some(50.0));
    assert_eq!(optimiser_table(&records).len(), 1);
}

// ---- Regression tests (each fails on tip 3a4de312) ----

#[test]
fn class_comes_from_the_catalogue_label_never_the_model_name() {
    // The catalogue judges: `mini` inside `gemini` never counts, and
    // neither does any other word in the name.
    assert_eq!(
        row_class(&classed("x", "gemini-4-carbon", "working")),
        "working"
    );
    assert_eq!(
        row_class(&classed("x", "gemini-pro-orchestrator", "working")),
        "working"
    );
    assert_eq!(row_class(&classed("x", "gpt-5-mini", "light")), "light");
    assert_eq!(row_class(&classed("x", "gemini-4-neon", "top")), "top");
    // The alternate spellings read the same.
    assert_eq!(row_class(&classed("x", "m", "high")), "top");
    assert_eq!(row_class(&classed("x", "m", "mid")), "working");
    assert_eq!(row_class(&classed("x", "m", "low")), "light");
    // No label (or an unrecognized one) is the middle: routable, never stuck.
    assert_eq!(row_class(&model("x", "gemini-4-neon", 0)), "working");
    assert_eq!(row_class(&model("x", "gpt-5-mini", 0)), "working");
    assert_eq!(row_class(&classed("x", "m", "mystery")), "working");
}

#[test]
fn agy_claude_never_routes_as_worker_but_may_review() {
    let catalog = vec![
        model("google.agy", "claude-sonnet-5-5", 0),
        model("google.agy", "gemini-4-carbon", 0),
    ];
    match route(Tier::T2, &catalog) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gemini-4-carbon");
            assert_eq!(r.runtime, "google.agy");
        }
        other => panic!("expected gemini worker, got {other:?}"),
    }
    // Reviewer may be the agy Claude.
    let only_claude = vec![model("google.agy", "claude-opus-5-5", 0)];
    match reviewer_for(
        Tier::T3,
        "openai.codex",
        "gpt 6.3 astra",
        &only_claude,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "claude-opus-5-5"),
        other => panic!("agy claude must be allowed as reviewer, got {other:?}"),
    }
    // Worker with only agy Claude available holds.
    assert!(matches!(
        route(Tier::T3, &only_claude),
        RouteOutcome::Hold { .. }
    ));
}

#[test]
fn effort_unavailable_holds_instead_of_substituting() {
    let mut low_only = model("google.agy", "gemini-4-neon", 0);
    low_only.efforts = vec!["low".into()];
    assert!(matches!(
        route(Tier::T3, &[low_only]),
        RouteOutcome::Hold { .. }
    ));
    // A row with no levels at all routes with effort unset ("the
    // program decides"), announced; only a runtime that refuses an
    // unset effort still holds.
    let mut empty = model("google.agy", "gemini-4-neon", 0);
    empty.efforts = vec![];
    match route(Tier::T3, &[empty]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.effort, None);
            assert!(
                r.reason.contains("program decides") || r.reason.contains("由程式決定"),
                "unset effort not announced: {}",
                r.reason
            );
        }
        other => panic!("empty levels must route unset, got {other:?}"),
    }
    let mut codex_empty = model("openai.codex", "gpt-6", 0);
    codex_empty.efforts = vec![];
    codex_empty.effort_required = true;
    assert!(matches!(
        route(Tier::T3, &[codex_empty]),
        RouteOutcome::Hold { .. }
    ));
    let mut spark = model("meta.muse", "muse-spark-1.3", 0);
    spark.efforts = vec!["high".into()];
    // T1 wants low/medium/none; high must not be silently substituted.
    assert!(matches!(
        route(Tier::T1, &[spark.clone()]),
        RouteOutcome::Hold { .. }
    ));
    let _ = spark;
}

#[test]
fn quota_at_limit_and_unknown_quota_ordering() {
    let mut full = model("google.agy", "gemini-4-neon", 0);
    full.quota_pct = Some(100);
    full.hold = Some(CatalogHold {
        exhausted: true,
        reason: "quota exhausted".into(),
    });
    let ok = model("openai.codex", "gpt 6.3 astra", 0);
    match route(Tier::T3, &[full, ok]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt 6.3 astra"),
        other => panic!("quota-full model must be skipped, got {other:?}"),
    }
    // Unknown quota must not beat a known low quota at equal load/cost.
    let mut unknown = cheap("google.agy", "gemini-4-neon");
    unknown.quota_pct = None;
    let mut known = cheap("openai.codex", "gpt 6.3 astra");
    known.quota_pct = Some(5);
    match route(Tier::T3, &[unknown, known]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt 6.3 astra"),
        other => panic!("known low quota must win, got {other:?}"),
    }
}

#[test]
fn cheaper_adequate_reviewer_and_newer_version_preferred() {
    // T1 reviewer with one vendor: cheapest adequate (light) beats
    // top-tier, and the fallback is announced.
    let catalog = vec![
        pricey("google.agy", "gemini-4-neon"),
        cheap("google.agy", "gemini-flash-mini"),
    ];
    match reviewer_for(
        Tier::T1,
        "google.agy",
        "gemini-4-carbon",
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gemini-flash-mini");
            assert!(
                r.reason.contains("same-vendor fallback"),
                "fallback not announced: {}",
                r.reason
            );
        }
        other => panic!("T1 must not default to top reviewer, got {other:?}"),
    }
    // Unanswered, the same catalog holds only the review leg.
    assert!(
        matches!(
            reviewer_for(
                Tier::T1,
                "google.agy",
                "gemini-4-carbon",
                &catalog,
                true,
                StoredAnswer::Unanswered,
            ),
            RouteOutcome::ReviewHeld { .. }
        ),
        "T1 must wait for the answer"
    );
    // Another vendor is the default even when it costs more.
    let catalog = vec![
        pricey("google.agy", "claude-opus-5-5"),
        cheap("google.agy", "gemini-flash-mini"),
    ];
    match reviewer_for(
        Tier::T1,
        "google.agy",
        "gemini-4-carbon",
        &catalog,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "claude-opus-5-5"),
        other => panic!("cross-vendor reviewer expected, got {other:?}"),
    }
    // Same class+cost: newer version wins over lexicographically-first old.
    let versions = vec![
        cheap("codex", "gpt 6 astra"),
        cheap("codex", "gpt 6.3 astra"),
    ];
    match reviewer_for(
        Tier::T3,
        "google.agy",
        "gemini-4-neon",
        &versions,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt 6.3 astra"),
        other => panic!("newer version must win, got {other:?}"),
    }
}

#[test]
fn cross_vendor_uses_model_maker_not_runtime() {
    // Worker is Claude on agy (maker anthropic); a Gemini reviewer on
    // the same runtime is a different vendor and must be allowed.
    let catalog = vec![model("google.agy", "gemini-4-neon", 0)];
    match reviewer_for(
        Tier::T3,
        "agy",
        "claude-opus-5-5",
        &catalog,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gemini-4-neon"),
        other => panic!("maker-based vendor must allow gemini reviewer, got {other:?}"),
    }
    // Same maker on another runtime is the same vendor: it reviews
    // with the fallback announced, on T3 too.
    let same = vec![model("codex", "claude-opus-5-5", 0)];
    match reviewer_for(
        Tier::T3,
        "agy",
        "claude-sonnet-5-5",
        &same,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "claude-opus-5-5");
            assert!(
                r.reason.contains("same-vendor fallback"),
                "fallback not announced: {}",
                r.reason
            );
        }
        other => panic!("same maker must fall back, got {other:?}"),
    }
    // Unanswered, the same maker holds only the review leg.
    assert!(
        matches!(
            reviewer_for(
                Tier::T3,
                "agy",
                "claude-sonnet-5-5",
                &same,
                true,
                StoredAnswer::Unanswered,
            ),
            RouteOutcome::ReviewHeld { .. }
        ),
        "same maker must wait for the answer"
    );
}

#[test]
fn partial_conflict_queues_only_overlapping_part() {
    let d = assess(
        &[
            part("docs", &["README.md"], &[]),
            part("fix", &["src/lib.rs"], &[]),
        ],
        &["src/lib.rs".into()],
    );
    assert_eq!(d.kind, DependencyKind::QueuedConflict);
    assert_eq!(d.queued_parts, vec!["fix".to_string()]);
    assert_eq!(d.runnable_parts, vec!["docs".to_string()]);
    assert!(paths_overlap("src/", "src/lib.rs"));
    assert!(paths_overlap("./src/lib.rs", "src/lib.rs"));
}

#[test]
fn telemetry_keeps_inconclusive_attempts_and_cost_quota() {
    let mut a = rec("t1", "INCONCLUSIVE");
    a.quota_pct = Some(40.0);
    a.cost_usd = Some(1.5);
    let mut b = rec("t1", "PASS");
    b.attempt_id = "a-t1-pass2".into();
    b.quota_pct = Some(60.0);
    b.cost_usd = Some(2.5);
    let fp = first_pass(&[a.clone(), b]);
    assert_eq!(fp.pass, 1);
    assert_eq!(fp.inconclusive, 0);
    assert_eq!(fp.inconclusive_attempts, 1);
    let rows = optimiser_table(&[a]);
    assert_eq!(rows[0].avg_quota_pct, Some(40.0));
    assert_eq!(rows[0].total_cost_usd, Some(1.5));
}

#[test]
fn canonical_runtime_ids_match_telemetry() {
    // Rules receive canonical ids only; aliases resolve at the CLI
    // boundary, so canonical ids pass through unchanged.
    assert_eq!(canonical_runtime("google.agy"), "google.agy");
    assert_eq!(canonical_runtime("openai.codex"), "openai.codex");
    assert_eq!(canonical_runtime("meta.muse"), "meta.muse");
}

// ---- Regression tests ----

#[test]
fn dependent_part_is_queued_when_prerequisite_conflicts() {
    // base overlaps in-flight work; dependent needs base, so it must
    // not be runnable even though its own files are free.
    let d = assess(
        &[
            part("base", &["src/base.rs"], &[]),
            part("dependent", &["src/use.rs"], &["base"]),
        ],
        &["src/base.rs".into()],
    );
    assert_eq!(d.kind, DependencyKind::QueuedConflict);
    assert_eq!(
        d.queued_parts,
        vec!["base".to_string(), "dependent".to_string()]
    );
    assert!(
        d.runnable_parts.is_empty(),
        "dependent must not start: {:?}",
        d.runnable_parts
    );
    // Transitive: a part depending on the dependent waits too.
    let d2 = assess(
        &[
            part("base", &["src/base.rs"], &[]),
            part("mid", &["src/mid.rs"], &["base"]),
            part("leaf", &["src/leaf.rs"], &["mid"]),
            part("free", &["docs/x.md"], &[]),
        ],
        &["src/base.rs".into()],
    );
    assert_eq!(d2.runnable_parts, vec!["free".to_string()]);
    assert_eq!(d2.queued_parts.len(), 3);
}

#[test]
fn slices_follow_dependency_order_not_input_order() {
    let d = assess(
        &[
            part("b", &["src/b.rs"], &["a"]),
            part("a", &["src/a.rs"], &[]),
        ],
        &[],
    );
    assert_eq!(d.kind, DependencyKind::SingleOwnerChain);
    assert_eq!(d.slices, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn worker_pass_never_counts_as_review_verdict() {
    // Worker completes PASS, reviewer then FAILs: first-pass must be a
    // fail at 0%, not the 100% the old any-record rule reported.
    let records = vec![
        rec_kind("t1", "PASS", AttemptKind::Worker),
        rec("t1", "FAIL"),
    ];
    let fp = first_pass(&records);
    assert_eq!(fp.pass, 0);
    assert_eq!(fp.fail, 1);
    assert_eq!(fp.rate_percent, Some(0.0));
    // Optimiser pass/fail are review outcomes too.
    let rows = optimiser_table(&records);
    assert_eq!(rows[0].pass, 0);
    assert_eq!(rows[0].fail, 1);
    assert_eq!(rows[0].attempts, 2);
    // Worker PASS alone (no review yet) is not a pass either.
    let fp2 = first_pass(&[rec_kind("t9", "PASS", AttemptKind::Worker)]);
    assert_eq!(fp2.pass, 0);
    assert_eq!(fp2.rate_percent, None);
    // Worker PASS + review PASS still passes (review decides).
    let fp3 = first_pass(&[
        rec_kind("t2", "PASS", AttemptKind::Worker),
        rec("t2", "PASS"),
    ]);
    assert_eq!(fp3.pass, 1);
    assert_eq!(fp3.rate_percent, Some(100.0));
}

#[test]
fn worker_inconclusive_is_not_a_review_attempt() {
    // A worker INCONCLUSIVE row must not inflate the review
    // inconclusive counters in either summary.
    let records = vec![
        rec_kind("t1", "INCONCLUSIVE", AttemptKind::Worker),
        rec("t1", "INCONCLUSIVE"),
    ];
    let fp = first_pass(&records);
    assert_eq!(fp.inconclusive_attempts, 1);
    let rows = optimiser_table(&records);
    assert_eq!(rows[0].inconclusive, 1);
    assert_eq!(rows[0].attempts, 2);
}

#[test]
fn pmg38_pending_review() {
    for verdict in ["PASS", "FAIL", "INCONCLUSIVE"] {
        let mut attempts = vec![rec_kind("w", verdict, AttemptKind::Worker)];
        assert_eq!(optimiser_table(&attempts)[0].attempts, 1);
        for (total, open, history) in [(0, 0, 0), (1, 1, 1), (1, 0, 1)] {
            let fp = first_pass(&attempts);
            assert_eq!(
                (fp.tasks, fp.inconclusive, fp.inconclusive_attempts),
                (total, open, history)
            );
            attempts.push(rec("w", if total == 0 { "INCONCLUSIVE" } else { "PASS" }));
        }
    }
}

#[test]
fn pmg38_wall_sum() {
    let mut attempts = [rec("a", "PASS"), rec("b", "FAIL")];
    attempts[0].wall_seconds = u64::MAX;
    attempts[1].wall_seconds = 1;
    assert_eq!(
        optimiser_table(&attempts)[0].avg_wall_seconds,
        (1u64 << 63) as f64
    );
}

#[test]
fn pmg38_unready_reasons() {
    let mut unavailable = model("rt", "mini", 0);
    unavailable.available = false;
    let mut held = model("rt", "mini", 0);
    held.hold = Some(CatalogHold {
        exhausted: false,
        reason: "short window blocked".into(),
    });
    let mut spent = model("rt", "mini", 0);
    spent.quota_pct = Some(100);
    spent.hold = Some(CatalogHold {
        exhausted: true,
        reason: "quota exhausted".into(),
    });
    for (rows, ready, hold, quota) in [
        (vec![unavailable.clone()], true, false, false),
        (vec![held.clone()], false, true, false),
        (vec![spent.clone()], false, false, true),
        (vec![unavailable, held, spent], true, true, true),
    ] {
        let RouteOutcome::Hold { reason } = route(Tier::T1, &rows) else {
            panic!()
        };
        assert_eq!(
            (
                reason.contains("ready"),
                reason.contains("short window"),
                reason.contains("quota")
            ),
            (ready, hold, quota),
            "{reason}"
        );
    }
}

// ---- Route by pace to reset, not raw percent used ----

#[test]
fn pace_routing_urgent_pool_beats_low_quota_pool() {
    // 70% used (30% left) resetting in 2h needs 15%/h; 20% used (80%
    // left) resetting in 6 days needs ~0.56%/h. The urgent pool wins
    // for a normal task even though its raw quota is higher.
    let urgent = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    let idle = paced("openai.codex", "gpt-6-sol", 20, 80.0, 144.0, "weekly");
    match route(Tier::T2, &[idle, urgent]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.runtime, "google.agy", "urgent pool must win: {r:?}");
            assert_eq!(r.model, "gemini-4-carbon");
            assert!(
                r.reason.contains("pace 15.00%/h")
                    && r.reason.contains("30.0% left")
                    && r.reason.contains("resets in 2.0h")
                    && r.reason.contains("use-it-or-lose-it"),
                "reason names the pace in plain words: {}",
                r.reason
            );
        }
        other => panic!("expected urgent pool routed, got {other:?}"),
    }
}

#[test]
fn pace_routing_unknown_reset_falls_back_to_lowest_quota() {
    let mut high = model("google.agy", "gemini-4-carbon", 0);
    high.quota_pct = Some(70);
    let mut low = model("openai.codex", "gpt-6-sol", 0);
    low.quota_pct = Some(20);
    match route(Tier::T2, &[high, low]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gpt-6-sol", "lowest quota wins: {r:?}");
            assert!(
                r.reason.contains("reset unknown") && r.reason.contains("lowest-quota"),
                "reason states the fallback: {}",
                r.reason
            );
        }
        other => panic!("expected fallback route, got {other:?}"),
    }
}

#[test]
fn pace_routing_exhausted_rate_limited_and_floor_are_skipped() {
    let mut urgent_spent = paced("google.agy", "gemini-4-carbon", 100, 0.0, 2.0, "weekly");
    urgent_spent.quota_pct = Some(100);
    urgent_spent.hold = Some(CatalogHold {
        exhausted: true,
        reason: "quota exhausted".into(),
    });
    let idle = paced("openai.codex", "gpt-6-sol", 20, 80.0, 144.0, "weekly");
    match route(Tier::T2, &[urgent_spent, idle.clone()]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt-6-sol"),
        other => panic!("exhausted urgent pool must be skipped, got {other:?}"),
    }
    let mut urgent_blocked = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    urgent_blocked.hold = Some(held("short window blocked", false));
    match route(Tier::T2, &[urgent_blocked, idle.clone()]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt-6-sol"),
        other => panic!("rate-limited urgent pool must be skipped, got {other:?}"),
    }
    let mut urgent_floor = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    urgent_floor.hold = Some(held("reserve floor reached", false));
    match route(Tier::T2, &[urgent_floor, idle]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt-6-sol"),
        other => panic!("reserve-floor pool must be skipped, got {other:?}"),
    }
}

#[test]
fn pace_routing_review_never_goes_to_author_maker_even_when_urgent() {
    // Worker is Claude (maker anthropic). The urgent same-maker pool
    // must not win as T3 reviewer under cross-vendor.
    let same_urgent = paced("google.agy", "claude-opus-5-5", 70, 30.0, 2.0, "weekly");
    let other_idle = paced("openai.codex", "gpt-6-astra", 20, 80.0, 144.0, "weekly");
    match reviewer_for(
        Tier::T3,
        "google.agy",
        "claude-sonnet-5-5",
        &[same_urgent, other_idle],
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gpt-6-astra", "maker filter beats pace: {r:?}");
        }
        other => panic!("expected cross-vendor reviewer, got {other:?}"),
    }
}

#[test]
fn pace_routing_tier_floor_beats_urgent_light_pool() {
    // T3 needs top class. An urgent light pool must not beat an idle top pool.
    let mut urgent_light = paced("google.agy", "gemini-flash-mini", 70, 30.0, 2.0, "weekly");
    urgent_light.class = Some("light".into());
    let mut idle_top = paced("openai.codex", "gpt-6-astra", 20, 80.0, 144.0, "weekly");
    idle_top.class = Some("top".into());
    match route(Tier::T3, &[urgent_light, idle_top]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gpt-6-astra"),
        other => panic!("tier floor must beat pace, got {other:?}"),
    }
}

#[test]
fn pace_routing_mixed_known_unknown_ranks_known_by_pace() {
    // One pool with a known reset and one without: the known pool
    // still ranks by its pace (pace beats load), the unknown pool
    // orders after it by load/quota. The busy known pool wins over
    // the idle unknown pool because its reset is soon.
    let mut known_busy = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    known_busy.load_count = 5;
    let unknown_idle = model("openai.codex", "gpt-6-sol", 0);
    match route(Tier::T2, &[known_busy, unknown_idle]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gemini-4-carbon", "known pace must win: {r:?}");
            assert!(
                r.reason.contains("pace 15.00") && r.reason.contains("use-it-or-lose-it"),
                "reason names the winning pace: {}",
                r.reason
            );
        }
        other => panic!("expected the known pool routed, got {other:?}"),
    }
}

#[test]
fn pace_routing_unknown_reason_names_why() {
    // An unknown pool says why its reset is unknown: the boundary
    // fills the reason from the same saved readings `usage` shows.
    let mut high = model("google.agy", "gemini-4-carbon", 0);
    high.quota_pct = Some(70);
    high.pace_unknown_why = Some((
        "no usage reading saved".into(),
        "沒有已儲存的用量讀數".into(),
    ));
    let mut low = model("openai.codex", "gpt-6-sol", 0);
    low.quota_pct = Some(20);
    low.pace_unknown_why = Some((
        "latest reading names no reset".into(),
        "最新讀數沒有重設時間".into(),
    ));
    match route(Tier::T2, &[high, low]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gpt-6-sol", "lowest quota wins: {r:?}");
            assert!(
                r.reason
                    .contains("reset unknown (latest reading names no reset)")
                    && r.reason.contains("lowest-quota")
                    && r.reason.contains("重設時間未知（最新讀數沒有重設時間）"),
                "reason states the fallback and why: {}",
                r.reason
            );
        }
        other => panic!("expected fallback route, got {other:?}"),
    }
}

#[test]
fn pace_routing_known_resets_rank_despite_unknown_pool() {
    // Live 12-28 (quotalive): meta.muse 96% used resetting in ~3h lost
    // to openai.codex 98% used resetting in ~5 days ("reset unknown,
    // keeping lowest-quota order") though `usage` knew both resets: one
    // unknown pool fell the whole set back to load order, and the
    // emptier pool won. Known resets rank by pace now, whatever else
    // is unknown: the soon-reset pool goes first.
    let mut muse = paced("meta.muse", "muse-spark", 96, 4.0, 3.0, "weekly");
    muse.load_count = 1;
    let codex = paced("openai.codex", "gpt-6-sol", 98, 2.0, 120.0, "weekly");
    let unknown = model("github.copilot", "copilot-x", 0);
    match route(Tier::T2, &[codex, unknown, muse]) {
        RouteOutcome::Routed(r) => {
            assert_eq!(
                r.model, "muse-spark",
                "soon-reset pool must win despite load: {r:?}"
            );
            assert!(
                r.reason.contains("pace 1.33")
                    && r.reason.contains("4.0% left")
                    && r.reason.contains("use-it-or-lose-it"),
                "reason names the winning pace: {}",
                r.reason
            );
        }
        other => panic!("expected the soon-reset pool routed, got {other:?}"),
    }
}

#[test]
fn pace_routing_chinese_reason_localizes_duration() {
    // The Chinese half of the reason must not carry English duration
    // words: hours render as 小時, days as 天.
    let soon = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    let RouteOutcome::Routed(r) = route(Tier::T2, &[soon]) else {
        panic!("expected route")
    };
    assert!(
        r.reason.contains("小時後重設") && !r.reason.contains("h後重設"),
        "hours are localized: {}",
        r.reason
    );
    let far = paced("openai.codex", "gpt-6-sol", 20, 80.0, 144.0, "weekly");
    let RouteOutcome::Routed(r) = route(Tier::T2, &[far]) else {
        panic!("expected route")
    };
    assert!(
        r.reason.contains("天") && r.reason.contains("小時"),
        "days are localized: {}",
        r.reason
    );
}

#[test]
fn pace_routing_pace_beats_load_for_use_it_or_lose_it() {
    // Even with higher live load, the urgent pool wins to avoid waste.
    let mut urgent = paced("google.agy", "gemini-4-carbon", 70, 30.0, 2.0, "weekly");
    urgent.load_count = 5;
    let idle = paced("openai.codex", "gpt-6-sol", 20, 80.0, 144.0, "weekly");
    match route(Tier::T2, &[idle, urgent]) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "gemini-4-carbon"),
        other => panic!("pace must beat load, got {other:?}"),
    }
}

#[test]
fn last_top_seat_reserved_for_review_and_design() {
    let seat = classed("openai.codex", "gpt-astra", "top");
    let catalog = std::slice::from_ref(&seat);
    assert!(
        matches!(route(Tier::T2,catalog),RouteOutcome::Hold{reason} if reason.contains("top_seat_reserved"))
    );
    assert!(matches!(route(Tier::T3, catalog), RouteOutcome::Routed(_)));
    assert!(matches!(
        reviewer_for(
            Tier::T2,
            "google.agy",
            "gemini",
            catalog,
            true,
            StoredAnswer::Unanswered,
        ),
        RouteOutcome::Routed(_)
    ));
    let spare = classed("google.agy", "gemini-neon", "top");
    assert!(matches!(
        route(Tier::T2, &[seat.clone(), spare.clone()]),
        RouteOutcome::Routed(_)
    ));
    for unavailable in [
        seat.clone(),
        CatalogModel {
            load_count: 1,
            ..classed("google.agy", "claude-opus", "top")
        },
        CatalogModel {
            quota_pct: Some(100),
            hold: Some(held("quota exhausted", true)),
            ..spare.clone()
        },
        CatalogModel {
            hold: Some(held("short window blocked", false)),
            ..spare
        },
    ] {
        assert!(
            matches!(route(Tier::T2,&[seat.clone(),unavailable]),RouteOutcome::Hold{reason} if reason.contains("top_seat_reserved"))
        );
    }
}

#[test]
fn unknown_vendor_is_never_a_cross_vendor_reviewer() {
    // A runtime that serves many vendors' models with a model that
    // names no known maker has no vendor: it never counts as a
    // different vendor from the worker. With no other vendor at all
    // the same vendor reviews, announced, with a note naming the
    // unknown candidate. (Cursor counts here as a retired runtime
    // without a row.)
    for (runtime, name) in [
        ("github.copilot", "composer-opus-2.5"),
        ("cursor.cursor", "mystery-model-9"),
        ("pi.pi", "composer-opus-2.5"),
        ("api.route", "mystery-model-9"),
    ] {
        let unknown = vec![model(runtime, name, 0)];
        match reviewer_for(
            Tier::T3,
            "xai.grok",
            "grok-4.7",
            &unknown,
            true,
            StoredAnswer::Yes,
        ) {
            RouteOutcome::Routed(r) => {
                assert!(
                    r.reason.contains("same-vendor fallback"),
                    "{runtime} {name}: fallback not announced: {}",
                    r.reason
                );
                assert!(
                    r.reason.contains("has no known vendor"),
                    "{runtime} {name}: unknown candidate not named: {}",
                    r.reason
                );
            }
            other => panic!("{runtime} {name} must fall back, got {other:?}"),
        }
    }
    // Placeholders never route: with nothing else set up only the
    // review leg waits, for the answer or another vendor.
    for (runtime, name) in [
        ("github.copilot", "copilot-default"),
        ("google.agy", "antigravity-default"),
    ] {
        let unknown = vec![model(runtime, name, 0)];
        assert!(
            matches!(
                reviewer_for(
                    Tier::T3,
                    "xai.grok",
                    "grok-4.7",
                    &unknown,
                    true,
                    StoredAnswer::Unanswered,
                ),
                RouteOutcome::ReviewHeld { .. }
            ),
            "{runtime} {name} must wait: a placeholder cannot review"
        );
    }
    // An unverified runtime never counts, even with a known model; a
    // missing or empty runtime never counts either.
    for (runtime, name) in [
        ("unverified.demo", "gpt-6-opus"),
        ("", "gpt-6-opus"),
        ("   ", "gpt-6-opus"),
    ] {
        let unknown = vec![model(runtime, name, 0)];
        match reviewer_for(
            Tier::T3,
            "xai.grok",
            "grok-4.7",
            &unknown,
            true,
            StoredAnswer::Yes,
        ) {
            RouteOutcome::Routed(r) => {
                assert!(
                    r.reason.contains("same-vendor fallback"),
                    "{runtime:?} {name}: fallback not announced: {}",
                    r.reason
                );
            }
            other => panic!("{runtime:?} {name} must fall back, got {other:?}"),
        }
    }
    // A runtime without a row in the shipped records has no vendor of
    // its own: with an unknown model it falls back with a note, with a
    // known model the model names the maker.
    let rowless_unknown = vec![model("gateway.cli", "composer-opus-2.5", 0)];
    match reviewer_for(
        Tier::T3,
        "xai.grok",
        "grok-4.7",
        &rowless_unknown,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert!(r.reason.contains("same-vendor fallback"), "{}", r.reason);
        }
        other => panic!("row-less runtime with unknown model must fall back, got {other:?}"),
    }
    let rowless_known = vec![model("gateway.cli", "claude-opus", 0)];
    match reviewer_for(
        Tier::T3,
        "xai.grok",
        "grok-4.7",
        &rowless_known,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => assert_eq!(r.model, "claude-opus"),
        other => panic!("known model on a row-less runtime must route, got {other:?}"),
    }
}

#[test]
fn provider_prefixed_models_route_by_the_model_part() {
    // A provider prefix never decides while the model part names
    // a family, so these count as different vendors from a grok worker.
    for name in [
        "google-antigravity/claude-opus-5-5",
        "google-vertex/claude-opus",
        "azure-openai/claude-opus",
    ] {
        let catalog = vec![model("pi.pi", name, 0)];
        match reviewer_for(
            Tier::T3,
            "xai.grok",
            "grok-4.7",
            &catalog,
            true,
            StoredAnswer::Unanswered,
        ) {
            RouteOutcome::Routed(routed) => assert_eq!(routed.model, name, "{name}"),
            other => panic!("{name} must route as another vendor, got {other:?}"),
        }
    }
    // Only the prefix names anything: the fallback names the unknown
    // runtime and model and gives the command that sets a model.
    let catalog = vec![model("pi.pi", "google-vertex/mystery-opus-9", 0)];
    match reviewer_for(
        Tier::T3,
        "xai.grok",
        "grok-4.7",
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert!(r.reason.contains("same-vendor fallback"), "{}", r.reason);
            assert!(r.reason.contains("pi.pi"), "{}", r.reason);
            assert!(r.reason.contains("has no known vendor"), "{}", r.reason);
            assert!(r.reason.contains("model policy"), "{}", r.reason);
            assert!(r.reason.contains("供應商不明"), "{}", r.reason);
        }
        other => panic!("prefix-only model must fall back, got {other:?}"),
    }
    // An unknown worker is named with its runtime and model, and the
    // review still routes with the fallback announced.
    let catalog = vec![model("openai.codex", "gpt-6.1-terra", 0)];
    match reviewer_for(
        Tier::T3,
        "github.copilot",
        "auto",
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert!(r.reason.contains("same-vendor fallback"), "{}", r.reason);
            assert!(r.reason.contains("github.copilot"), "{}", r.reason);
            assert!(r.reason.contains("has no known vendor"), "{}", r.reason);
            assert!(r.reason.contains("model policy"), "{}", r.reason);
        }
        other => panic!("unknown worker must fall back, got {other:?}"),
    }
}

/// Another vendor is the default reviewer on
/// Cross-vendor review: another vendor is the default reviewer on
/// every tier, not only T3.
#[test]
fn reviewer_prefers_cross_vendor_on_t1_and_t2() {
    for tier in [Tier::T1, Tier::T2] {
        let catalog = vec![
            cheap("meta.muse", "muse-spark-1.2"),
            pricey("openai.codex", "gpt-6-luna"),
        ];
        match reviewer_for(
            tier,
            "meta.muse",
            "muse-spark-1.3",
            &catalog,
            true,
            StoredAnswer::Unanswered,
        ) {
            RouteOutcome::Routed(r) => assert_eq!(
                r.runtime, "openai.codex",
                "{tier:?}: same-vendor reviewer chosen although another vendor could"
            ),
            other => panic!("{tier:?}: expected routed reviewer, got {other:?}"),
        }
    }
}

/// Cross-vendor review: same-vendor review happens only with the
/// leader's answer and when no other vendor can, and the reason says
/// so. Unanswered or refused, only the review leg waits.
#[test]
fn reviewer_same_vendor_fallback_is_announced() {
    let catalog = vec![cheap("meta.muse", "muse-ember-1")];
    match reviewer_for(
        Tier::T1,
        "meta.muse",
        "muse-spark-1.3",
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.runtime, "meta.muse");
            assert!(
                r.reason.contains("same-vendor") || r.reason.contains("同廠商"),
                "fallback not announced: {}",
                r.reason
            );
        }
        other => panic!("expected fallback reviewer, got {other:?}"),
    }
    for answer in [StoredAnswer::Unanswered, StoredAnswer::No] {
        assert!(
            matches!(
                reviewer_for(
                    Tier::T1,
                    "meta.muse",
                    "muse-spark-1.3",
                    &catalog,
                    true,
                    answer,
                ),
                RouteOutcome::ReviewHeld { .. }
            ),
            "expected the review leg to wait for {answer:?}"
        );
    }
    // The leader's flag turns the rule off without a fallback note.
    match reviewer_for(
        Tier::T1,
        "meta.muse",
        "muse-spark-1.3",
        &catalog,
        false,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.runtime, "meta.muse");
            assert!(
                !r.reason.contains("same-vendor") && !r.reason.contains("同廠商"),
                "flag path must not claim a fallback: {}",
                r.reason
            );
        }
        other => panic!("expected routed reviewer, got {other:?}"),
    }
}

#[test]
fn reviewer_ranks_only_free_models_of_the_chosen_vendor() {
    let worker = classed("openai.codex", "gpt-6.1-terra", "working");
    let mut held_top = classed("meta.muse", "muse-wonder-1.3", "top");
    held_top.hold = Some(held("short window blocked", false));
    held_top.blocked_hours_left = Some(0.5);
    let free_working = classed("meta.muse", "muse-spark-1.3", "working");
    let catalog = [worker.clone(), held_top.clone(), free_working];
    match reviewer_for(
        Tier::T3,
        &worker.runtime,
        &worker.model,
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "muse-spark-1.3");
            assert!(
                r.reason.starts_with("no T3 reviewer can start;"),
                "{}",
                r.reason
            );
        }
        other => panic!("expected the free reviewer, got {other:?}"),
    }
    match reviewer_for(
        Tier::T3,
        &worker.runtime,
        &worker.model,
        &[held_top],
        true,
        StoredAnswer::Off,
    ) {
        RouteOutcome::Hold { reason } => assert!(reason.contains("ends in 30m"), "{reason}"),
        other => panic!("expected to wait for the held reviewer, got {other:?}"),
    }
}

// ---- ONEVENDOR2: one vendor is enough ----

fn trow(runtime: &str, name: &str, class: Option<&str>, efforts: &[&str]) -> CatalogModel {
    CatalogModel {
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        class: class.map(str::to_string),
        effort_required: matches!(runtime, "openai.codex" | "codex"),
        ..model(runtime, name, 0)
    }
}

/// One vendor's live catalog rows, as discovery lists them: top models
/// carry the catalogue's label, the rest default to working, and
/// Copilot/pi rows with no levels route with effort unset.
fn vendor_catalog(vendor: &str) -> Vec<CatalogModel> {
    match vendor {
        "openai.codex" => vec![
            trow(
                "openai.codex",
                "gpt-6.3-astra",
                Some("top"),
                &["high", "xhigh", "max"],
            ),
            trow(
                "openai.codex",
                "gpt-6.1-terra",
                Some("working"),
                &["medium", "high", "xhigh"],
            ),
        ],
        "xai.grok" => vec![
            trow("xai.grok", "grok-4.7", None, &["medium", "high"]),
            trow("xai.grok", "grok-4.6", None, &["medium", "high"]),
        ],
        "meta.muse" => vec![trow("meta.muse", "muse-spark-1.3", None, &[])],
        "github.copilot" => vec![
            trow("github.copilot", "auto", None, &[]),
            trow("github.copilot", "claude-sonnet-5.5", None, &[]),
            trow(
                "github.copilot",
                "gpt-6.1-terra",
                Some("working"),
                &["medium", "high"],
            ),
        ],
        "google.agy" => vec![
            trow("google.agy", "antigravity-default", None, &[]),
            trow(
                "google.agy",
                "gemini-4-neon",
                Some("top"),
                &["low", "medium", "high", "xhigh"],
            ),
            trow(
                "google.agy",
                "gemini-4-carbon",
                None,
                &["low", "medium", "high", "xhigh"],
            ),
            trow(
                "google.agy",
                "claude-opus-5-5",
                None,
                &["low", "medium", "high", "xhigh"],
            ),
        ],
        "pi.pi" => vec![
            trow("pi.pi", "kimi-k3.1-pro", None, &[]),
            trow(
                "pi.pi",
                "gpt-6.1-terra",
                Some("working"),
                &["low", "medium", "high"],
            ),
        ],
        _ => unreachable!("{vendor}"),
    }
}

fn routed_worker(tier: Tier, catalog: &[CatalogModel]) -> (String, String, Option<String>, String) {
    match route(tier, catalog) {
        RouteOutcome::Routed(r) => (r.runtime, r.model, r.effort, r.reason),
        other => panic!("{tier:?} worker must route, got {other:?}"),
    }
}

fn routed_reviewer(
    tier: Tier,
    worker_runtime: &str,
    worker_model: &str,
    catalog: &[CatalogModel],
    answer: StoredAnswer,
) -> (String, String, Option<String>, String) {
    match reviewer_for(tier, worker_runtime, worker_model, catalog, true, answer) {
        RouteOutcome::Routed(r) => (r.runtime, r.model, r.effort, r.reason),
        other => panic!("{tier:?} reviewer must route for {answer:?}, got {other:?}"),
    }
}

fn held_reviewer(
    tier: Tier,
    worker_runtime: &str,
    worker_model: &str,
    catalog: &[CatalogModel],
    answer: StoredAnswer,
) -> (String, String) {
    match reviewer_for(tier, worker_runtime, worker_model, catalog, true, answer) {
        RouteOutcome::ReviewHeld {
            reason_en,
            reason_zh,
            ..
        } => (reason_en, reason_zh),
        other => panic!("{tier:?} reviewer must wait for {answer:?}, got {other:?}"),
    }
}

/// Every vendor alone, each tier, each same-vendor answer: the best
/// startable model always works. Single-maker vendors fall back to
/// the same vendor, announced, only with the leader's yes (by
/// preference another model); unanswered or refused, only the review
/// leg waits. Multi-maker runtimes (Copilot, agy, pi) review across
/// makers on one runtime and need no answer.
#[test]
fn onevendor2_every_vendor_alone_routes_worker_and_reviewer() {
    // (vendor, tier, worker model, worker effort, reviewer model, reviewer effort, fallback?)
    let cells = [
        (
            "openai.codex",
            Tier::T1,
            "gpt-6.1-terra",
            Some("medium"),
            "gpt-6.1-terra",
            Some("high"),
            true,
        ),
        (
            "openai.codex",
            Tier::T2,
            "gpt-6.1-terra",
            Some("high"),
            "gpt-6.1-terra",
            Some("high"),
            true,
        ),
        (
            "openai.codex",
            Tier::T3,
            "gpt-6.3-astra",
            Some("xhigh"),
            "gpt-6.3-astra",
            Some("xhigh"),
            true,
        ),
        (
            "xai.grok",
            Tier::T1,
            "grok-4.7",
            Some("medium"),
            "grok-4.6",
            Some("high"),
            true,
        ),
        (
            "xai.grok",
            Tier::T2,
            "grok-4.7",
            Some("high"),
            "grok-4.6",
            Some("high"),
            true,
        ),
        (
            "xai.grok",
            Tier::T3,
            "grok-4.7",
            Some("high"),
            "grok-4.6",
            Some("high"),
            true,
        ),
        (
            "meta.muse",
            Tier::T1,
            "muse-spark-1.3",
            None,
            "muse-spark-1.3",
            None,
            true,
        ),
        (
            "meta.muse",
            Tier::T2,
            "muse-spark-1.3",
            None,
            "muse-spark-1.3",
            None,
            true,
        ),
        (
            "meta.muse",
            Tier::T3,
            "muse-spark-1.3",
            None,
            "muse-spark-1.3",
            None,
            true,
        ),
        (
            "github.copilot",
            Tier::T1,
            "gpt-6.1-terra",
            Some("medium"),
            "claude-sonnet-5.5",
            None,
            false,
        ),
        (
            "github.copilot",
            Tier::T2,
            "gpt-6.1-terra",
            Some("high"),
            "claude-sonnet-5.5",
            None,
            false,
        ),
        (
            "github.copilot",
            Tier::T3,
            "gpt-6.1-terra",
            Some("high"),
            "claude-sonnet-5.5",
            None,
            false,
        ),
        (
            "google.agy",
            Tier::T1,
            "gemini-4-carbon",
            Some("low"),
            "claude-opus-5-5",
            Some("high"),
            false,
        ),
        (
            "google.agy",
            Tier::T2,
            "gemini-4-carbon",
            Some("high"),
            "claude-opus-5-5",
            Some("high"),
            false,
        ),
        (
            "google.agy",
            Tier::T3,
            "gemini-4-neon",
            Some("xhigh"),
            "claude-opus-5-5",
            Some("xhigh"),
            false,
        ),
        (
            "pi.pi",
            Tier::T1,
            "gpt-6.1-terra",
            Some("low"),
            "kimi-k3.1-pro",
            None,
            false,
        ),
        (
            "pi.pi",
            Tier::T2,
            "gpt-6.1-terra",
            Some("high"),
            "kimi-k3.1-pro",
            None,
            false,
        ),
        (
            "pi.pi",
            Tier::T3,
            "gpt-6.1-terra",
            Some("high"),
            "kimi-k3.1-pro",
            None,
            false,
        ),
    ];
    for (vendor, tier, worker, worker_effort, reviewer, reviewer_effort, fallback) in cells {
        let catalog = vendor_catalog(vendor);
        let (_, w_model, w_effort, w_reason) = routed_worker(tier, &catalog);
        assert_eq!(w_model, worker, "{vendor} {tier:?} worker");
        assert_eq!(
            w_effort.as_deref(),
            worker_effort,
            "{vendor} {tier:?} worker effort"
        );
        // The worker's leg never depends on the vendor question.
        let (_, r_model, r_effort, r_reason) =
            routed_reviewer(tier, vendor, &w_model, &catalog, StoredAnswer::Yes);
        assert_eq!(r_model, reviewer, "{vendor} {tier:?} reviewer");
        assert_eq!(
            r_effort.as_deref(),
            reviewer_effort,
            "{vendor} {tier:?} reviewer effort"
        );
        assert_eq!(
            r_reason.contains("same-vendor fallback"),
            fallback,
            "{vendor} {tier:?} reviewer fallback note: {r_reason}"
        );
        // Below the tier's floor the reason says so; at or above it stays quiet.
        let worker_degraded =
            tier == Tier::T3 && worker != "gpt-6.3-astra" && worker != "gemini-4-neon";
        assert_eq!(
            w_reason.contains("does the work"),
            worker_degraded,
            "{vendor} {tier:?} worker degrade note: {w_reason}"
        );
        let reviewer_degraded = tier == Tier::T3 && reviewer != "gpt-6.3-astra";
        assert_eq!(
            r_reason.contains("reviews"),
            reviewer_degraded,
            "{vendor} {tier:?} reviewer degrade note: {r_reason}"
        );
        if fallback {
            // Unanswered or refused, only the review leg waits, naming
            // why no other vendor serves.
            for answer in [StoredAnswer::Unanswered, StoredAnswer::No] {
                let (en, zh) = held_reviewer(tier, vendor, &w_model, &catalog, answer);
                assert!(
                    en.contains("no other vendor"),
                    "{vendor} {tier:?} {answer:?}: {en}"
                );
                assert!(
                    !zh.is_empty(),
                    "{vendor} {tier:?} {answer:?} misses Chinese"
                );
            }
        } else {
            // A cross-maker review needs no answer.
            for answer in [StoredAnswer::Unanswered, StoredAnswer::No] {
                let (_, r2, _, _) = routed_reviewer(tier, vendor, &w_model, &catalog, answer);
                assert_eq!(r2, reviewer, "{vendor} {tier:?} {answer:?} reviewer");
            }
        }
    }
}

/// Every pair of vendors, each tier: the worker is the best startable
/// model of the pool and the reviewer is always of another maker.
#[test]
fn onevendor2_every_pair_reviews_across_vendors() {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    let vendors = [
        "openai.codex",
        "xai.grok",
        "meta.muse",
        "github.copilot",
        "google.agy",
        "pi.pi",
    ];
    for (i, left) in vendors.iter().enumerate() {
        for right in &vendors[i + 1..] {
            let mut catalog = vendor_catalog(left);
            catalog.extend(vendor_catalog(right));
            for tier in [Tier::T1, Tier::T2, Tier::T3] {
                let (w_runtime, w_model, _, _) = routed_worker(tier, &catalog);
                let (r_runtime, r_model, r_effort, r_reason) = routed_reviewer(
                    tier,
                    &w_runtime,
                    &w_model,
                    &catalog,
                    StoredAnswer::Unanswered,
                );
                assert!(
                    Vendor::differs(
                        &vendor_of_runtime_model(&w_runtime, &w_model),
                        &vendor_of_runtime_model(&r_runtime, &r_model),
                    ),
                    "{left}+{right} {tier:?}: reviewer {r_runtime}/{r_model} is not another vendor than {w_runtime}/{w_model}"
                );
                assert!(
                    !r_reason.contains("same-vendor fallback"),
                    "{left}+{right} {tier:?}: cross-vendor review must not claim a fallback: {r_reason}"
                );
                // Empty-level rows review with effort unset, never skipped.
                if ["claude-sonnet-5.5", "kimi-k3.1-pro", "muse-spark-1.3"]
                    .contains(&r_model.as_str())
                {
                    assert_eq!(
                        r_effort, None,
                        "{left}+{right} {tier:?}: {r_model} reviews unset"
                    );
                }
            }
        }
    }
    // Spot checks with exact picks.
    let mut catalog = vendor_catalog("openai.codex");
    catalog.extend(vendor_catalog("google.agy"));
    let (_, w_model, _, _) = routed_worker(Tier::T3, &catalog);
    assert_eq!(w_model, "gpt-6.3-astra");
    let (_, r_model, _, _) = routed_reviewer(
        Tier::T3,
        "openai.codex",
        &w_model,
        &catalog,
        StoredAnswer::Unanswered,
    );
    assert_eq!(r_model, "gemini-4-neon");
    let mut catalog = vendor_catalog("xai.grok");
    catalog.extend(vendor_catalog("meta.muse"));
    let (_, w_model, _, _) = routed_worker(Tier::T2, &catalog);
    assert_eq!(w_model, "grok-4.7");
    let (_, r_model, r_effort, _) = routed_reviewer(
        Tier::T2,
        "xai.grok",
        &w_model,
        &catalog,
        StoredAnswer::Unanswered,
    );
    assert_eq!(r_model, "muse-spark-1.3");
    assert_eq!(r_effort, None);
}

/// A hold is only for what ends by itself, and it names its end: quota
/// and blocks hold with their reset time, anything else falls back
/// with the leader's yes or waits for it.
#[test]
fn onevendor2_hold_only_for_quota_or_block_with_its_end() {
    // Worker: quota everywhere holds with the earliest reset.
    let mut spent = classed("openai.codex", "gpt-6.3-astra", "top");
    spent.quota_pct = Some(100);
    spent.pace_hours_left = Some(2.0);
    spent.hold = Some(held("quota limit reached", true));
    let mut spent2 = classed("openai.codex", "gpt-6.1-terra", "working");
    spent2.quota_pct = Some(100);
    spent2.pace_hours_left = Some(3.0);
    spent2.hold = Some(held("quota limit reached", true));
    match route(Tier::T2, &[spent, spent2]) {
        RouteOutcome::Hold { reason } => {
            assert!(reason.contains("quota"), "{reason}");
            assert!(reason.contains("ends in 2.0h"), "{reason}");
        }
        other => panic!("quota everywhere must hold, got {other:?}"),
    }
    // Worker: a block holds with its end.
    let mut blocked = trow("xai.grok", "grok-4.7", None, &["medium", "high"]);
    blocked.hold = Some(held("short window blocked", false));
    blocked.blocked_hours_left = Some(0.5);
    match route(Tier::T1, &[blocked]) {
        RouteOutcome::Hold { reason } => {
            assert!(reason.contains("short window blocked"), "{reason}");
            assert!(reason.contains("ends in 30m"), "{reason}");
        }
        other => panic!("block must hold, got {other:?}"),
    }
    // Reviewer: another vendor over quota holds with its reset, on T3 too.
    let worker = trow(
        "openai.codex",
        "gpt-6.1-terra",
        Some("working"),
        &["medium", "high", "xhigh"],
    );
    let mut other_spent = trow("xai.grok", "grok-4.7", None, &["medium", "high"]);
    other_spent.quota_pct = Some(100);
    other_spent.pace_hours_left = Some(1.0);
    other_spent.hold = Some(held("quota limit reached", true));
    let catalog = vec![worker.clone(), other_spent];
    match reviewer_for(
        Tier::T3,
        "openai.codex",
        "gpt-6.1-terra",
        &catalog,
        true,
        StoredAnswer::Unanswered,
    ) {
        RouteOutcome::Hold { reason } => {
            assert!(reason.contains("different-vendor"), "{reason}");
            assert!(reason.contains("quota"), "{reason}");
            assert!(reason.contains("ends in 1.0h"), "{reason}");
        }
        other => panic!("quota other vendor must hold, got {other:?}"),
    }
    // Reviewer: another vendor that is not ready is not waited for.
    let mut other_down = trow("xai.grok", "grok-4.7", None, &["medium", "high"]);
    other_down.available = false;
    let catalog = vec![worker, other_down];
    match reviewer_for(
        Tier::T3,
        "openai.codex",
        "gpt-6.1-terra",
        &catalog,
        true,
        StoredAnswer::Yes,
    ) {
        RouteOutcome::Routed(r) => {
            assert_eq!(r.model, "gpt-6.1-terra");
            assert!(r.reason.contains("same-vendor fallback"), "{}", r.reason);
            assert!(r.reason.contains("not ready"), "{}", r.reason);
        }
        other => panic!("unready other vendor must fall back, got {other:?}"),
    }
    // Unanswered, the same catalog holds only the review leg.
    assert!(
        matches!(
            reviewer_for(
                Tier::T3,
                "openai.codex",
                "gpt-6.1-terra",
                &catalog,
                true,
                StoredAnswer::Unanswered,
            ),
            RouteOutcome::ReviewHeld { .. }
        ),
        "unready other vendor must wait for the answer"
    );
}
