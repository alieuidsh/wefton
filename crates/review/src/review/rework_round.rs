//! One way to count the rounds of a rework.
//!
//! After a task is opened again, some places counted from the start (global
//! round) and some within the cycle, so with the default of 3 rounds nobody
//! was told anything and the task stood still for ever. Every question about
//! a rework round is answered here, from the stored task and loop:
//! is the limit reached, is this the third, which pair takes over, how many
//! are left. Decisions count the number in the cycle; the global number is
//! only for naming both numbers. Request keys carry no counters at all: each
//! carries the id of the verdict that caused it, so the same verdict recorded
//! or sent twice gives one request, and a new verdict always gives a new key.

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

use super::fix_loop::u32_field;

/// What failed: a review FAIL by its review id, or a required check by its
/// report revision, check name, and the id of that check run when the run
/// has one. The revision and name are always part of a check cause, so two
/// runs with identical logs still get different keys whenever the revision
/// or the run differs. There is no empty failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure<'a> {
    Review {
        review_id: &'a str,
    },
    Check {
        report_revision: u64,
        check_name: &'a str,
        run_id: Option<&'a str>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReworkRound {
    global: u32,
    base: u32,
    cycle: u32,
    limit: u32,
    limited: bool,
    cause: String,
}

impl ReworkRound {
    fn new(global: u32, base: u32, limit: u32, limited: bool, cause: String) -> Self {
        Self {
            global,
            base,
            cycle: global.saturating_sub(base),
            limit,
            limited,
            cause,
        }
    }

    /// The round now being decided — a FAIL just recorded, a check just
    /// failed — from the stored task and loop. A failure that reopens a
    /// passed loop starts a fresh cycle at the task's round, so its first
    /// round is cycle round 1. A task whose round moved without its loop's
    /// base — a hand-over by an older program, which moved only the round —
    /// reads the same way: a new cycle starts at its round. A stale limit
    /// flag from a closed cycle does not stick to the new one; otherwise it
    /// does. An admitted round moves the global number one up; a limited
    /// round carries the stored round, so nothing is charged and nothing is
    /// dispatched for it. The round remembers the id of the verdict that
    /// caused it, so its request keys need no counters: a review FAIL keeps
    /// its review id, a failed check keeps its revision, check name, and
    /// check run id (empty when the run has no id).
    pub fn for_fail(
        store: &dyn StorePort,
        task_id: &str,
        failure: Failure<'_>,
        limit: u32,
    ) -> Result<Self, WeftonError> {
        let task = store.get("tasks", task_id)?.ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: format!("review task {task_id} was not found for the rework round"),
            details: BTreeMap::new(),
        })?;
        let task_round = u32_field(&task.fields, "reworkRound");
        let flagged = matches!(
            task.fields.get("reworkLimitReached"),
            Some(JsonValue::Bool(true))
        );
        let loop_base = super::loop_sync::cycle_base_round(store, task_id)?;
        let reopening = super::loop_sync::will_reopen(store, task_id, failure)?;
        let base = if reopening || task_round < loop_base {
            task_round
        } else {
            loop_base
        };
        let prospective = task_round.saturating_add(1);
        let prospective_cycle = prospective.saturating_sub(base);
        let limited = (flagged && !reopening) || prospective_cycle > limit;
        let global = if limited { task_round } else { prospective };
        let cause = match failure {
            Failure::Review { review_id } => review_id.to_string(),
            Failure::Check {
                report_revision,
                check_name,
                run_id,
            } => {
                let run = run_id.filter(|run| !run.is_empty()).unwrap_or("");
                format!("{report_revision}:{check_name}:{run}")
            }
        };
        Ok(Self::new(global, base, limit, limited, cause))
    }

    /// An already-stored round: loop events and post-decision checks. The
    /// recorded decision already applied the limit, so this only measures
    /// the stored number against it. It carries no cause: budget questions
    /// need none, and it must never mint a request key — use
    /// [`Self::with_cause`] with the verdict's id first.
    pub(crate) fn at_stored(global: u32, base: u32, limit: u32) -> Self {
        Self::new(
            global,
            base,
            limit,
            global.saturating_sub(base) > limit,
            String::new(),
        )
    }

    /// A round exactly as decided, with its limitedness: a limited round
    /// carries the stored round, so its limitedness cannot be measured from
    /// the numbers — the caller passes what was decided (the task flag, set
    /// with the decision). Like [`Self::at_stored`] it carries no cause.
    pub(crate) fn at_decided(global: u32, base: u32, limit: u32, limited: bool) -> Self {
        Self::new(global, base, limit, limited, String::new())
    }

    /// Attach the id of the verdict this stored round was decided for, so it
    /// can rebuild that verdict's request keys (for example, finding the
    /// dispatch an earlier send stored).
    pub(crate) fn with_cause(mut self, cause_id: &str) -> Self {
        self.cause = cause_id.to_string();
        self
    }

    /// The global number: never for decisions and never shown next to the
    /// per-cycle limit. A limited round carries the stored round.
    pub fn global(&self) -> u32 {
        self.global
    }

    /// The base of the cycle: the id of the cycle this round belongs to.
    pub fn cycle_base(&self) -> u32 {
        self.base
    }

    /// The number in the cycle: what every decision counts with.
    pub fn cycle(&self) -> u32 {
        self.cycle
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// Is the limit reached — no rework for this round, the leader is told.
    /// Limit 0 reaches on every round, also the first of a reopened cycle.
    /// Decided from the prospective round, so a limited round still reports
    /// limited while carrying the stored number.
    pub fn is_limited(&self) -> bool {
        self.limited
    }

    /// After this recorded round, does the budget remain (the loop stays open)?
    pub fn budget_remains(&self) -> bool {
        self.cycle < self.limit
    }

    /// Is this the third round of the cycle — the fresh-worker swap round?
    pub fn is_swap_round(&self) -> bool {
        !self.is_limited() && self.cycle == 3
    }

    /// Does the takeover pair take over at this round (its stored pair routes
    /// the reviews)?
    pub fn takes_over(&self) -> bool {
        !self.is_limited() && self.takeover_window()
    }

    /// Is this the round where the loop selects the takeover pair?
    pub fn selects_takeover(&self) -> bool {
        !self.is_limited() && self.limit <= 5 && self.cycle == 4
    }

    /// The takeover window regardless of budget, for mechanical filters over
    /// stored rows.
    pub fn takeover_window(&self) -> bool {
        self.limit <= 5 && matches!(self.cycle, 4 | 5)
    }

    /// Does the loop announce the stronger pair at this dispatch?
    pub fn announces_takeover(&self) -> bool {
        self.limit <= 5 && self.cycle == 4
    }

    /// At the default limit a missing fresh worker at round 3 escalates to
    /// the owner; other limits continue with the author.
    pub fn swap_gap_escalates(&self) -> bool {
        self.limit == 3
    }

    /// How many rounds are left after this one?
    pub fn remaining_after(&self) -> u32 {
        self.limit.saturating_sub(self.cycle)
    }

    /// Was the stored swap made in this cycle? The stored value is the global
    /// swap round, so rows written before cycles count the same way.
    pub fn swapped_this_cycle(&self, stored_swap_round: Option<u32>) -> bool {
        stored_swap_round == Some(self.base.saturating_add(3))
    }

    /// The rework request key. Carries the id of the verdict that caused this
    /// request and no counters: the same verdict gives the same key and one
    /// request, a new verdict always gives a new key.
    pub fn request_key(&self, task_id: &str) -> String {
        wefton_review_rules::review_directives::rework_request_key(task_id, &self.cause)
    }

    /// This decision's request key: the swap guard. A swap already sent for
    /// this verdict keeps the same key, so it is never sent twice; a new
    /// verdict guards on its own key.
    pub fn swap_round_request_key(&self, task_id: &str) -> String {
        self.request_key(task_id)
    }

    /// The leader notice key of the recording path: this failure's key,
    /// digested to fit the 128-char message id rule at full-length ids.
    pub fn limit_key(&self, task_id: &str, author_id: &str) -> String {
        wefton_review_rules::review_directives::rework_limit_key(task_id, author_id, &self.cause)
    }

    /// The leader notice key of the routing path: this failure's key.
    pub fn route_limit_key(&self, task_id: &str) -> String {
        format!("review-rework-limit:{task_id}:{}", self.cause)
    }

    /// The worker swap notice key: this failure's key.
    pub fn swap_notice_key(&self, task_id: &str) -> String {
        format!("fix-loop-worker-swap:{task_id}:{}", self.cause)
    }
}

/// What sending a rework did. Every arm names the step that carries the
/// rework on: a message that was sent, or the handover `task show` and the
/// inbox print when the worker seat is gone. A step that sends no message
/// and names no next step cannot produce one, so it is refused by the type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a rework step must name what it did: asked worker, swapped worker, told leader, or worker gone"]
pub(crate) enum ReworkDispatch {
    AskedWorker {
        message_id: String,
    },
    SwappedWorker {
        message_id: String,
        previous_worker: String,
        new_worker: String,
    },
    ToldLeader {
        message_id: String,
        reason: LeaderTellReason,
    },
    /// The verdict is recorded but no rework was sent: the worker seat is
    /// retired, and its roster entry refuses messages. The task stays
    /// REPORTED; `task show` and the leader inbox say the worker is gone
    /// and name the handover to a live worker.
    WorkerGone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaderTellReason {
    LimitReached,
    CapacityUnavailable,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::{ErrorCode, JsonNumber};

    fn number(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.to_string())
    }

    fn unsupported<T>() -> Result<T, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fake".into(),
            details: BTreeMap::new(),
        })
    }

    struct Rows {
        rows: BTreeMap<(String, String), wefton_state_ports::store::StoredRecord>,
    }

    impl Rows {
        fn with(
            task_round: u64,
            flagged: bool,
            loop_base: Option<u64>,
            loop_status: &str,
            seen: &[&str],
        ) -> Self {
            let mut task = BTreeMap::from([("reworkRound".to_string(), number(task_round))]);
            if flagged {
                task.insert("reworkLimitReached".to_string(), JsonValue::Bool(true));
            }
            let mut rows = BTreeMap::from([(
                ("tasks".to_string(), "task_1".to_string()),
                wefton_state_ports::store::StoredRecord {
                    id: "task_1".into(),
                    version: 1,
                    fields: task,
                },
            )]);
            if let Some(base) = loop_base {
                let mut verdicts = BTreeMap::new();
                for id in seen {
                    verdicts.insert(
                        (*id).to_string(),
                        JsonValue::Object(BTreeMap::from([("review_id".to_string(), text(id))])),
                    );
                }
                rows.insert(
                    ("review_fix_loops".to_string(), "task_1".to_string()),
                    wefton_state_ports::store::StoredRecord {
                        id: "task_1".into(),
                        version: 1,
                        fields: BTreeMap::from([
                            ("base_round".to_string(), number(base)),
                            ("status".to_string(), text(loop_status)),
                            (
                                "verdicts".to_string(),
                                JsonValue::Object(
                                    verdicts
                                        .into_iter()
                                        .enumerate()
                                        .map(|(index, (_, entry))| (index.to_string(), entry))
                                        .collect(),
                                ),
                            ),
                        ]),
                    },
                );
            }
            Self { rows }
        }
    }

    impl StorePort for Rows {
        fn get(
            &self,
            collection: &str,
            id: &str,
        ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .get(&(collection.to_string(), id.to_string()))
                .cloned())
        }
        fn list(
            &self,
            _collection: &str,
            _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
            unsupported()
        }
        fn insert(
            &self,
            _collection: &str,
            _record: &wefton_state_ports::store::InsertRecord,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        > {
            unsupported()
        }
        fn update(
            &self,
            _collection: &str,
            _id: &str,
            _expected_version: Option<u64>,
            _mutator: &mut dyn FnMut(
                &mut wefton_state_ports::store::StoredRecord,
            ) -> Result<
                Option<wefton_state_ports::store::StoredRecord>,
                WeftonError,
            >,
        ) -> Result<
            wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        > {
            unsupported()
        }
        fn update_many(
            &self,
            _collection: &str,
            _patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
            WeftonError,
        > {
            unsupported()
        }
        fn delete(
            &self,
            _collection: &str,
            _id: &str,
            _expected_version: Option<u64>,
        ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
            unsupported()
        }
        fn prune(
            &self,
            _collection: &str,
            _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            _dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unsupported()
        }
        fn archive_and_prune(
            &self,
            _collection: &str,
            _archive_collection: &str,
            _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
            _summarize: &mut dyn FnMut(
                &wefton_state_ports::store::StoredRecord,
            ) -> Result<
                wefton_state_ports::store::InsertRecord,
                WeftonError,
            >,
        ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
            unsupported()
        }
        fn commit_audited(
            &self,
            _changes: &[wefton_state_ports::store::AuditedChange],
            _obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
            unsupported()
        }
        fn acquire_file_lock(
            &self,
            _lock_file: &std::path::Path,
            _options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            unsupported()
        }
    }

    fn review(id: &str) -> Failure<'_> {
        Failure::Review { review_id: id }
    }

    fn check(revision: u64, name: &str) -> Failure<'_> {
        Failure::Check {
            report_revision: revision,
            check_name: name,
            run_id: None,
        }
    }

    fn check_run<'a>(revision: u64, name: &'a str, run_id: Option<&'a str>) -> Failure<'a> {
        Failure::Check {
            report_revision: revision,
            check_name: name,
            run_id,
        }
    }

    #[test]
    fn first_fail_counts_cycle_one_of_three() {
        let store = Rows::with(0, false, None, "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-a"), 3).unwrap();
        assert_eq!(
            (
                round.global(),
                round.cycle_base(),
                round.cycle(),
                round.limit()
            ),
            (1, 0, 1, 3)
        );
        assert!(!round.is_limited());
        assert!(!round.is_swap_round());
        assert_eq!(round.remaining_after(), 2);
    }

    #[test]
    fn limit_zero_is_limited_on_the_first_round() {
        let store = Rows::with(0, false, None, "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-a"), 0).unwrap();
        // Limited carries the stored round: nothing charged, nothing dispatched.
        assert_eq!((round.global(), round.cycle()), (0, 0));
        assert!(round.is_limited());
        assert!(!round.is_swap_round());
    }

    #[test]
    fn reopen_starts_a_fresh_cycle_at_the_task_round() {
        // FAIL, FAIL, PASS, then FAIL at a new commit: global 3, cycle 1.
        let store = Rows::with(2, false, Some(0), "passed", &["review-old"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-new"), 2).unwrap();
        assert_eq!(
            (round.global(), round.cycle_base(), round.cycle()),
            (3, 2, 1)
        );
        assert!(!round.is_limited());
        assert_eq!(round.remaining_after(), 1);
    }

    #[test]
    fn reopen_at_limit_zero_tells_the_leader_at_once() {
        let store = Rows::with(0, false, Some(0), "passed", &["review-old"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-new"), 0).unwrap();
        assert_eq!(
            (round.global(), round.cycle_base(), round.cycle()),
            (0, 0, 0)
        );
        assert!(round.is_limited());
    }

    #[test]
    fn stale_flag_does_not_stick_to_a_reopened_cycle() {
        let store = Rows::with(2, true, Some(0), "passed", &["review-old"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-new"), 2).unwrap();
        assert_eq!(round.cycle(), 1);
        assert!(!round.is_limited());
    }

    #[test]
    fn sticky_flag_holds_without_a_reopen() {
        let store = Rows::with(2, true, Some(0), "open", &["review-a", "review-b"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-c"), 5).unwrap();
        // Limited carries the stored round 2, not the prospective 3.
        assert_eq!((round.global(), round.cycle()), (2, 2));
        assert!(round.is_limited());
    }

    #[test]
    fn over_budget_round_is_limited() {
        let store = Rows::with(3, false, Some(0), "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-d"), 3).unwrap();
        assert_eq!((round.global(), round.cycle()), (3, 3));
        assert!(round.is_limited());
        assert!(!round.is_swap_round());
        assert!(!round.takes_over());
    }

    #[test]
    fn check_reopens_a_passed_loop_like_a_review_fail() {
        // Passed loop, task round 1, max 1, a required check fails on
        // changed work. New cycle at base 1, first rework admitted.
        let store = Rows::with(1, false, Some(0), "passed", &["review-old"]);
        let round = ReworkRound::for_fail(&store, "task_1", check(2, "lint"), 1).unwrap();
        assert_eq!(
            (round.global(), round.cycle_base(), round.cycle()),
            (2, 1, 1)
        );
        assert!(!round.is_limited());
    }

    #[test]
    fn check_on_an_open_loop_counts_in_the_same_cycle() {
        let store = Rows::with(1, false, Some(0), "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", check(2, "lint"), 2).unwrap();
        assert_eq!(
            (round.global(), round.cycle_base(), round.cycle()),
            (2, 0, 2)
        );
        assert!(!round.is_limited());
    }

    #[test]
    fn limited_check_carries_the_stored_round() {
        // First failing check at limit 1 after one repair: task stays at
        // 1, no new charge.
        let store = Rows::with(1, false, Some(0), "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", check(2, "lint"), 1).unwrap();
        assert!(round.is_limited());
        assert_eq!((round.global(), round.cycle()), (1, 1));
    }

    #[test]
    fn limited_check_stages_the_stored_charge() {
        // P2 repro: the staged loop carries charged 1 (stored), not 2.
        let store = Rows::with(1, false, Some(0), "open", &[]);
        let round = ReworkRound::for_fail(&store, "task_1", check(2, "lint"), 1).unwrap();
        assert!(round.is_limited());
        let change = super::super::loop_sync::stage_check_return(&store, "task_1", &round).unwrap();
        let wefton_state_ports::store::AuditedChange::Replace { record, .. } = change else {
            panic!("expected staged loop replacement");
        };
        assert_eq!(record.fields.get("charged"), Some(&number(1)));
    }

    #[test]
    fn reopened_rework_shows_the_cycle_round() {
        // The first repair of a reopened two-round cycle shows 1/2,
        // never 3/2.
        let store = Rows::with(2, false, Some(0), "passed", &["review-old"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-new"), 2).unwrap();
        assert_eq!((round.global(), round.cycle()), (3, 1));
        let request = super::super::fix_loop::rework_request(
            "task_1",
            round.cycle(),
            round.limit(),
            "reviewer",
            "broken",
            None,
        );
        assert!(request.text.contains("round 1/2"), "{}", request.text);
        assert!(!request.text.contains("round 3/2"), "{}", request.text);
    }

    #[test]
    fn swap_and_takeover_rounds() {
        let third = ReworkRound::at_stored(3, 0, 3);
        assert!(third.is_swap_round());
        assert!(third.swap_gap_escalates());
        assert!(!third.takes_over());
        let third_elsewhere = ReworkRound::at_stored(3, 0, 5);
        assert!(third_elsewhere.is_swap_round());
        assert!(!third_elsewhere.swap_gap_escalates());
        let fourth = ReworkRound::at_stored(4, 0, 5);
        assert!(fourth.takes_over());
        assert!(fourth.takeover_window());
        assert!(fourth.selects_takeover());
        assert!(fourth.announces_takeover());
        assert!(!fourth.is_swap_round());
        let fifth = ReworkRound::at_stored(5, 0, 5);
        assert!(fifth.takes_over());
        assert!(!fifth.selects_takeover());
        assert!(!fifth.announces_takeover());
        // A reopened cycle counts within the cycle: global 6 at base 2 is
        // cycle round 4, the takeover round.
        let reopened = ReworkRound::at_stored(6, 2, 5);
        assert_eq!(reopened.cycle(), 4);
        assert!(reopened.takes_over());
        let wide = ReworkRound::at_stored(4, 0, 6);
        assert!(!wide.takes_over());
        assert!(!wide.takeover_window());
    }

    #[test]
    fn recorded_rounds_keep_or_spend_the_budget() {
        assert!(ReworkRound::at_stored(2, 0, 3).budget_remains());
        assert!(!ReworkRound::at_stored(3, 0, 3).budget_remains());
        assert!(!ReworkRound::at_stored(1, 0, 0).budget_remains());
    }

    #[test]
    fn swap_guard_matches_this_cycle_only() {
        let round = ReworkRound::at_stored(3, 0, 3);
        assert!(round.swapped_this_cycle(Some(3)));
        assert!(!round.swapped_this_cycle(None));
        // A swap stored at global 3 belongs to the first cycle, not to the
        // reopened one starting at base 2.
        let reopened = ReworkRound::at_stored(5, 2, 3);
        assert!(!reopened.swapped_this_cycle(Some(3)));
        assert!(reopened.swapped_this_cycle(Some(5)));
    }

    #[test]
    fn keys_come_from_the_cause_not_the_counters() {
        // Two verdicts decided at the same counters still get different keys;
        // the same verdict decided twice keeps its key, so it sends once.
        let store = Rows::with(1, false, Some(0), "open", &["review-a"]);
        let second = ReworkRound::for_fail(&store, "task_1", review("review-b"), 3).unwrap();
        let other = ReworkRound::for_fail(&store, "task_1", review("review-c"), 3).unwrap();
        assert_eq!(
            (second.global(), second.cycle_base(), second.cycle()),
            (other.global(), other.cycle_base(), other.cycle()),
            "same counters for both verdicts"
        );
        assert_ne!(
            second.request_key("task_1"),
            other.request_key("task_1"),
            "a new verdict always gives a new key"
        );
        assert_ne!(
            second.limit_key("task_1", "worker"),
            other.limit_key("task_1", "worker"),
        );
        assert_ne!(
            second.route_limit_key("task_1"),
            other.route_limit_key("task_1"),
        );
        assert_ne!(
            second.swap_notice_key("task_1"),
            other.swap_notice_key("task_1"),
        );
        let replayed = ReworkRound::for_fail(&store, "task_1", review("review-b"), 3).unwrap();
        assert_eq!(
            second.request_key("task_1"),
            replayed.request_key("task_1"),
            "the same verdict recorded or sent twice shares one key"
        );
        assert_eq!(
            second.limit_key("task_1", "worker"),
            replayed.limit_key("task_1", "worker"),
        );
        assert_eq!(
            second.request_key("task_1"),
            second.swap_round_request_key("task_1")
        );
        assert_ne!(
            second.request_key("task_1"),
            second.request_key("other"),
            "sanity: different tasks still differ"
        );
    }

    #[test]
    fn route_and_swap_keys_fit_128_at_full_length_ids() {
        // Ids of real length: task 37, review 39. Both keys fit the 128-char
        // message id rule with room: 97 and 98 chars.
        let store = Rows::with(1, false, Some(0), "open", &["review-a"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-b"), 3).unwrap();
        let task = format!("task_{}", "c".repeat(32));
        let cause = format!("review_{}", "e".repeat(32));
        let keyed =
            ReworkRound::at_stored(round.global(), round.cycle_base(), 3).with_cause(&cause);
        assert_eq!(keyed.route_limit_key(&task).len(), 97);
        assert_eq!(keyed.swap_notice_key(&task).len(), 98);
    }

    #[test]
    fn check_keys_come_from_the_run_or_the_revision() {
        let store = Rows::with(1, false, Some(0), "open", &[]);
        let keyed = |failure| {
            ReworkRound::for_fail(&store, "task_1", failure, 3)
                .unwrap()
                .request_key("task_1")
        };
        let first_run = keyed(check_run(2, "lint", Some("run-first")));
        assert_eq!(first_run, keyed(check_run(2, "lint", Some("run-first"))));
        assert_ne!(first_run, keyed(check_run(2, "lint", Some("run-second"))));
        // The revision is always in the key: distinct revisions never share
        // one, even when their logs match.
        assert_ne!(first_run, keyed(check_run(3, "lint", Some("run-first"))));
        // So is the check name: two checks with identical logs differ.
        assert_ne!(first_run, keyed(check_run(2, "unit", Some("run-first"))));
        // A run with no id keys on its revision and name instead.
        let unkeyed = keyed(check(2, "lint"));
        assert_eq!(unkeyed, keyed(check_run(2, "lint", None)));
        assert_eq!(unkeyed, keyed(check_run(2, "lint", Some(""))));
        assert_ne!(unkeyed, first_run);
        assert_ne!(unkeyed, keyed(check(3, "lint")));
        assert_eq!(
            first_run,
            wefton_review_rules::review_directives::rework_request_key(
                "task_1",
                "2:lint:run-first"
            )
        );
    }

    #[test]
    fn round_reset_without_a_base_starts_a_new_cycle() {
        // An older program moved only the task round on a hand-over; the
        // loop still counts from its kept base. The decision reads that as
        // the start of a new cycle at the task's round instead of counting
        // against the kept base.
        let store = Rows::with(0, false, Some(2), "open", &["review-a", "review-b"]);
        let round = ReworkRound::for_fail(&store, "task_1", review("review-new"), 2).unwrap();
        assert_eq!(
            (round.global(), round.cycle_base(), round.cycle()),
            (1, 0, 1)
        );
        assert!(!round.is_limited());
    }
}
