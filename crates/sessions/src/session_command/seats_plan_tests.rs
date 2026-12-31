use super::*;
use wefton_dispatcher_rules::route::CatalogHold;
use wefton_usage::runtime_holds::{HoldKey, HoldKind, RuntimeHold};

const NOW_MS: u64 = 1_766_758_500_000; // 2025-12-26T14:15:00Z

fn row(
    runtime: &str,
    model: &str,
    efforts: &[&str],
    available: bool,
    blocked: bool,
) -> CatalogModel {
    CatalogModel {
        runtime: runtime.to_owned(),
        model: model.to_owned(),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        is_main_model: false,
        // Every model below is top by the catalogue label (the matrix
        // comment names them); the class now rides on the row, never
        // on words in the model name.
        class: Some("top".to_owned()),
        available,
        load_count: 0,
        quota_pct: None,
        blocked_hours_left: None,
        effort_required: false,
        hold: blocked.then(|| CatalogHold {
            exhausted: false,
            reason: "held".to_owned(),
        }),
        cost_rank: 1,
        pace_allowance: None,
        pace_hours_left: None,
        pace_remaining: None,
        pace_window: None,
        pace_unknown_why: None,
    }
}

fn rate_hold(pool: &str, model: Option<&str>, end_ms: u64) -> RuntimeHold {
    RuntimeHold {
        key: HoldKey::for_model(pool, model).unwrap(),
        set_at: NOW_MS.saturating_sub(1_000),
        reason: "rate".to_owned(),
        kind: HoldKind::Rate {
            attempt: 1,
            next_eligible: end_ms,
            retry_after: Some(end_ms),
        },
        notice_sent: false,
    }
}

fn quota_hold(pool: &str, model: Option<&str>, reset_at: Option<u64>) -> RuntimeHold {
    RuntimeHold {
        key: HoldKey::for_model(pool, model).unwrap(),
        set_at: NOW_MS.saturating_sub(1_000),
        reason: "quota".to_owned(),
        kind: HoldKind::Quota { reset_at },
        notice_sent: false,
    }
}

fn snapshot(holds: Vec<RuntimeHold>) -> HoldSnapshot {
    HoldSnapshot {
        now_ms: NOW_MS,
        holds,
        windows: Vec::new(),
        accounts_by_runtime: BTreeMap::new(),
        wires: BTreeMap::new(),
    }
}

#[derive(Clone, Copy, Debug)]
enum AltState {
    Startable,
    HeldSoon,
    HeldLater,
    HeldUnknown,
    WrongEffort,
    SignedOut,
}

#[test]
fn reviewer_matrix_over_real_planner_and_router() {
    // Models verified against assets/model-families.json; all top by the catalogue label:
    // - gpt-5.6-astra (openai.codex): top, known maker "openai"
    // - muse-wonder-1.3 (meta.muse): top, known maker "meta"
    // - composer-opus-2.5 (github.copilot): top, unknown maker
    // - mystery-wonder-2.5 (github.copilot): top, unknown maker
    assert!(!vendor_of_runtime_model("openai.codex", "gpt-5.6-astra").is_unknown());
    assert!(!vendor_of_runtime_model("meta.muse", "muse-wonder-1.3").is_unknown());
    assert!(vendor_of_runtime_model("github.copilot", "composer-opus-2.5").is_unknown());
    assert!(vendor_of_runtime_model("github.copilot", "mystery-wonder-2.5").is_unknown());

    let soon_ms = NOW_MS + 5 * 60 * 1000; // 14:20:00Z
    let later_ms = NOW_MS + 30 * 60 * 1000; // 14:45:00Z
    let expected_hhmm = seat_start::format_utc_hhmm_ms(soon_ms);
    assert_eq!(expected_hhmm, "14:20Z");

    let mut checked = 0usize;
    for tier in [Tier::T1, Tier::T2, Tier::T3] {
        for (worker_known, w_rt, w_model) in [
            (true, "openai.codex", "gpt-5.6-astra"),
            (false, "github.copilot", "composer-opus-2.5"),
        ] {
            for (alt_known, a_rt, a_model) in [
                (true, "meta.muse", "muse-wonder-1.3"),
                (false, "github.copilot", "mystery-wonder-2.5"),
            ] {
                for state in [
                    AltState::Startable,
                    AltState::HeldSoon,
                    AltState::HeldLater,
                    AltState::HeldUnknown,
                    AltState::WrongEffort,
                    AltState::SignedOut,
                ] {
                    for with_same in [true, false] {
                        let case = format!(
                            "tier={tier:?} worker_known={worker_known} alt_known={alt_known} state={state:?} with_same={with_same}"
                        );
                        let mut catalog = Vec::new();
                        let mut holds = Vec::new();

                        if with_same {
                            catalog.push(row(
                                "openai.codex",
                                "gpt-5.6-astra",
                                &["high", "medium", "xhigh"],
                                true,
                                false,
                            ));
                        }
                        let (efforts, available, blocked) = match state {
                            AltState::Startable => (&["high", "medium", "xhigh"][..], true, false),
                            AltState::HeldSoon => {
                                holds.push(rate_hold(a_rt, Some(a_model), soon_ms));
                                (&["high", "medium", "xhigh"][..], true, true)
                            }
                            AltState::HeldLater => {
                                holds.push(rate_hold(a_rt, Some(a_model), later_ms));
                                (&["high", "medium", "xhigh"][..], true, true)
                            }
                            AltState::HeldUnknown => {
                                holds.push(quota_hold(a_rt, Some(a_model), None));
                                (&["high", "medium", "xhigh"][..], true, true)
                            }
                            AltState::WrongEffort => (&["low"][..], true, false),
                            AltState::SignedOut => (&["high", "medium", "xhigh"][..], false, false),
                        };
                        catalog.push(row(a_rt, a_model, efforts, available, blocked));

                        // An unknown startable candidate beside a known one: the known one comes
                        // first, whether the worker's maker is known or not.
                        let extra_unknown = alt_known && with_same;
                        if extra_unknown {
                            let mut u = row(
                                "github.copilot",
                                "mystery-wonder-2.5",
                                &["high", "medium", "xhigh"],
                                true,
                                false,
                            );
                            // Cheaper cost rank so only maker-priority prevents picking it.
                            u.cost_rank = 0;
                            catalog.push(u);
                        }

                        let snap = snapshot(holds);
                        let choice = plan_reviewer(tier, Some((w_rt, w_model)), &catalog, |wv| {
                            soon_better_reviewer_ms(&snap, wv, &catalog, tier)
                        });

                        let alt_startable = matches!(state, AltState::Startable);
                        let expect_routed = with_same || alt_startable || extra_unknown;
                        if expect_routed {
                            let RouteOutcome::Routed(routed) = choice.outcome else {
                                panic!("expected Routed, got {:?} for {case}", choice.outcome);
                            };
                            if worker_known && alt_known && alt_startable {
                                assert_eq!(routed.runtime, a_rt, "{case}");
                                assert_eq!(routed.model, a_model, "{case}");
                                assert_eq!(choice.note, None, "{case}");
                            } else if worker_known && with_same {
                                assert_eq!(routed.runtime, "openai.codex", "{case}");
                                assert_eq!(routed.model, "gpt-5.6-astra", "{case}");
                                let note = choice.note.expect(&case);
                                assert!(note.starts_with(SAME_VENDOR_NOTE), "{case}: {note}");
                                let expect_soon = alt_known && matches!(state, AltState::HeldSoon);
                                assert_eq!(
                                    note.contains(&format!(
                                        "better reviewer free at {expected_hhmm}"
                                    )),
                                    expect_soon,
                                    "{case}: {note}"
                                );
                            } else if worker_known {
                                // Only unknown startable candidate left.
                                assert_eq!(routed.runtime, a_rt, "{case}");
                                assert_eq!(routed.model, a_model, "{case}");
                                let note = choice.note.expect(&case);
                                assert!(
                                    note.starts_with(UNKNOWN_REVIEWER_MAKER_NOTE),
                                    "{case}: {note}"
                                );
                                assert!(!note.contains("same-vendor"), "{case}: {note}");
                                assert!(
                                    !note.contains("better reviewer free at"),
                                    "{case}: {note}"
                                );
                            } else {
                                // Worker maker is unknown: never same-vendor, never holds, never
                                // claims a different vendor frees soon.
                                let note = choice.note.expect(&case);
                                // A known maker always comes before an unknown one.
                                let known_can = with_same || (alt_known && alt_startable);
                                assert_eq!(
                                    !vendor_of_runtime_model(&routed.runtime, &routed.model)
                                        .is_unknown(),
                                    known_can,
                                    "{case}"
                                );
                                let expected = if known_can {
                                    UNKNOWN_WORKER_MAKER_NOTE
                                } else {
                                    UNKNOWN_BOTH_MAKERS_NOTE
                                };
                                assert_eq!(note, expected, "{case}");
                                assert!(!note.contains("same-vendor"), "{case}: {note}");
                                assert!(
                                    !note.contains("better reviewer free at"),
                                    "{case}: {note}"
                                );
                            }
                        } else {
                            assert!(
                                matches!(choice.outcome, RouteOutcome::Hold { .. }),
                                "expected Hold, got {:?} for {case}",
                                choice.outcome
                            );
                            let (ends_at, _cause) = hold_summary(&snap, &catalog, tier, true);
                            match state {
                                AltState::HeldSoon | AltState::HeldLater => {
                                    assert!(ends_at.is_some(), "HOLD without end time for {case}");
                                }
                                AltState::HeldUnknown
                                | AltState::WrongEffort
                                | AltState::SignedOut => {
                                    assert!(ends_at.is_none(), "{case}: {ends_at:?}");
                                }
                                AltState::Startable => unreachable!(),
                            }
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, 144);
}

#[test]
fn hold_summary_respects_default_floor_pool_isolation_and_soon_limit() {
    let model = row("meta.muse", "muse-wonder-1.3", &["high"], true, true);
    let other_pool = row("openai.codex", "muse-wonder-1.3", &["high"], true, true);

    // Default ends at +100s, model ends at +200s -> actual free is +200s.
    let snap = snapshot(vec![
        rate_hold("meta.muse", None, NOW_MS + 100_000),
        rate_hold("meta.muse", Some("muse-wonder-1.3"), NOW_MS + 200_000),
        rate_hold("openai.codex", Some("muse-wonder-1.3"), NOW_MS + 50_000),
    ]);
    assert_eq!(
        row_hold_info(&snap, &model).free_at_ms,
        Some(NOW_MS + 200_000)
    );
    assert_eq!(
        row_hold_info(&snap, &other_pool).free_at_ms,
        Some(NOW_MS + 50_000)
    );

    // Default longer than model hold floors model hold.
    let snap = snapshot(vec![
        rate_hold("meta.muse", None, NOW_MS + 300_000),
        rate_hold("meta.muse", Some("muse-wonder-1.3"), NOW_MS + 200_000),
    ]);
    assert_eq!(
        row_hold_info(&snap, &model).free_at_ms,
        Some(NOW_MS + 300_000)
    );

    // Unknown default hold makes the pool end time unknown even if model hold has an end time.
    let snap = snapshot(vec![
        quota_hold("meta.muse", None, None),
        rate_hold("meta.muse", Some("muse-wonder-1.3"), NOW_MS + 200_000),
    ]);
    assert_eq!(row_hold_info(&snap, &model).free_at_ms, None);

    // T1 worker hold summary excludes T1-ineligible top models unless is_main_model.
    let snap = snapshot(vec![rate_hold(
        "meta.muse",
        Some("muse-wonder-1.3"),
        NOW_MS + 60_000,
    )]);
    assert_eq!(
        hold_summary(&snap, std::slice::from_ref(&model), Tier::T1, false).0,
        None
    );

    // Exact 10-minute wait limit for "better reviewer free at".
    let worker = vendor_of_runtime_model("openai.codex", "gpt-5.6-astra");
    let snap_exact = snapshot(vec![rate_hold(
        "meta.muse",
        Some("muse-wonder-1.3"),
        NOW_MS + BETTER_REVIEWER_WAIT_MS,
    )]);
    assert_eq!(
        soon_better_reviewer_ms(&snap_exact, &worker, std::slice::from_ref(&model), Tier::T3),
        Some(NOW_MS + BETTER_REVIEWER_WAIT_MS)
    );
    let snap_over = snapshot(vec![rate_hold(
        "meta.muse",
        Some("muse-wonder-1.3"),
        NOW_MS + BETTER_REVIEWER_WAIT_MS + 1_000,
    )]);
    assert_eq!(
        soon_better_reviewer_ms(&snap_over, &worker, std::slice::from_ref(&model), Tier::T3),
        None
    );

    // Multi-account pool: both held picks earliest known; one free means unblocked.
    let mut snap_acc = snapshot(vec![
        rate_hold("meta.muse#a", Some("muse-wonder-1.3"), NOW_MS + 240_000),
        rate_hold("meta.muse#b", Some("muse-wonder-1.3"), NOW_MS + 900_000),
    ]);
    snap_acc.accounts_by_runtime.insert(
        "meta.muse".to_owned(),
        vec![
            ("meta.muse#a".to_owned(), "meta.muse#a".to_owned()),
            ("meta.muse#b".to_owned(), "meta.muse#b".to_owned()),
        ],
    );
    assert_eq!(
        row_hold_info(&snap_acc, &model).free_at_ms,
        Some(NOW_MS + 240_000)
    );
    let mut snap_one_free = snapshot(vec![rate_hold(
        "meta.muse#a",
        Some("muse-wonder-1.3"),
        NOW_MS + 240_000,
    )]);
    snap_one_free.accounts_by_runtime = snap_acc.accounts_by_runtime;
    assert_eq!(row_hold_info(&snap_one_free, &model).free_at_ms, None);
}

#[test]
fn generated_task_names_remain_distinct_and_reserved_names_are_skipped() {
    let task_a = "task_00000000000040008000000000abcdef";
    let task_b = "task_11111111111141118111111111abcdef";
    let mut used = BTreeSet::new();
    let first = next_seat_name("worker", task_a, &mut used);
    let second = next_seat_name("worker", task_b, &mut used);
    assert_eq!(first, "worker-00000000000040008000000000abcdef-1");
    assert_eq!(second, "worker-11111111111141118111111111abcdef-1");

    // Case-insensitive collision with a retired seat name skips `-1`.
    let mut used_retired = BTreeSet::from([first.to_ascii_lowercase()]);
    assert_eq!(
        next_seat_name("worker", task_a, &mut used_retired),
        "worker-00000000000040008000000000abcdef-2"
    );

    // Unspawned proposals stored on another task record also reserve their name.
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };
    struct TaskStore(Vec<StoredRecord>);
    impl StorePort for TaskStore {
        fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(None)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(if collection == "tasks" {
                self.0.iter().filter(|r| predicate(r)).cloned().collect()
            } else {
                Vec::new()
            })
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            unreachable!()
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            unreachable!()
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            unreachable!()
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            unreachable!()
        }
    }
    let store = TaskStore(vec![StoredRecord {
        id: task_a.to_owned(),
        version: 1,
        fields: BTreeMap::from([(
            "seatsNeededProposals".to_owned(),
            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                ("role".to_owned(), JsonValue::String("worker".to_owned())),
                ("name".to_owned(), JsonValue::String(second.clone())),
                (
                    "status".to_owned(),
                    JsonValue::String("proposed".to_owned()),
                ),
            ]))]),
        )]),
    }]);
    let mut used_from_store = BTreeSet::new();
    collect_proposed_seat_names(&store, task_b, &mut used_from_store);
    assert_eq!(
        next_seat_name("worker", task_b, &mut used_from_store),
        "worker-11111111111141118111111111abcdef-2"
    );
}

#[test]
fn without_a_worker_an_unknown_maker_reviews_only_when_nobody_else_can() {
    let known = row(
        "openai.codex",
        "gpt-5.6-astra",
        &["high", "xhigh"],
        true,
        false,
    );
    let mut unknown = row(
        "github.copilot",
        "mystery-wonder-2.5",
        &["high", "xhigh"],
        true,
        false,
    );
    unknown.cost_rank = 0;
    let pick =
        |catalog: &[CatalogModel]| match plan_reviewer(Tier::T2, None, catalog, |_| None).outcome {
            RouteOutcome::Routed(routed) => routed.runtime,
            other => panic!("expected Routed, got {other:?}"),
        };
    assert_eq!(pick(&[unknown.clone(), known]), "openai.codex");
    assert_eq!(pick(&[unknown]), "github.copilot");
}

#[test]
fn concurrent_tasks_with_matching_suffixes_get_distinct_names() {
    let a = "task_00000000000040008000000000abcdef";
    let b = "task_11111111111141118111111111abcdef";
    assert_ne!(
        next_seat_name("worker", a, &mut BTreeSet::new()),
        next_seat_name("worker", b, &mut BTreeSet::new())
    );
}
