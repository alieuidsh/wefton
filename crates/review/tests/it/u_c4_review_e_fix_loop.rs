use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review::fix_loop::{
    LoopEvent, LoopStatus, TakeoverPair, advance, capacity_wait_ms, repair_report_deadline_ms,
    retained_configured_max_rounds, rework_limit_notice, rework_request, round_verdict_deadline_ms,
    select_takeover_pair,
};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StorePort, StoredRecord, VersionedPatch,
};

const LOOP_COLLECTION: &str = "review_fix_loops";

struct LoopStore {
    records: Mutex<BTreeMap<String, StoredRecord>>,
}

impl LoopStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            records: Mutex::new(BTreeMap::new()),
        })
    }

    fn seed(&self, loop_id: &str, limit: u32, charged: u32, takeover: Option<TakeoverPair>) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "limit".into(),
            JsonValue::Number(JsonNumber::Unsigned(limit as u64)),
        );
        fields.insert(
            "charged".into(),
            JsonValue::Number(JsonNumber::Unsigned(charged as u64)),
        );
        fields.insert("status".into(), JsonValue::String("open".into()));
        fields.insert("task_id".into(), JsonValue::String(loop_id.into()));
        fields.insert("owner_notice_emitted".into(), JsonValue::Bool(false));
        fields.insert("dispatches".into(), JsonValue::Object(BTreeMap::new()));
        fields.insert("verdicts".into(), JsonValue::Object(BTreeMap::new()));
        if let Some(pair) = takeover {
            let mut obj = BTreeMap::new();
            obj.insert("worker".into(), JsonValue::String(pair.worker));
            obj.insert("reviewer".into(), JsonValue::String(pair.reviewer));
            fields.insert("takeover".into(), JsonValue::Object(obj));
        }
        let rec = StoredRecord {
            id: loop_id.to_string(),
            version: 1,
            fields,
        };
        self.records
            .lock()
            .unwrap()
            .insert(loop_id.to_string(), rec);
    }

    fn charged(&self, loop_id: &str) -> u32 {
        let rec = self.records.lock().unwrap();
        let Some(rec) = rec.get(loop_id) else {
            return 0;
        };
        match rec.fields.get("charged") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => (*n).try_into().unwrap_or(0),
            _ => 0,
        }
    }
}

impl StorePort for LoopStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        assert_eq!(collection, LOOP_COLLECTION);
        Ok(self.records.lock().unwrap().get(id).cloned())
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(stub_err())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        assert_eq!(collection, LOOP_COLLECTION);
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert(record.id.clone(), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        assert_eq!(collection, LOOP_COLLECTION);
        let mut guard = self.records.lock().unwrap();
        let rec = guard.get_mut(id).ok_or_else(stub_err)?;
        let out = mutator(rec)?;
        if out.is_some() {
            rec.version = rec.version.saturating_add(1);
        }
        Ok(DurableCommit { value: rec.clone() })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(stub_err())
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(stub_err())
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(stub_err())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(stub_err())
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(stub_err())
    }
}

fn stub_err() -> WeftonError {
    let details = BTreeMap::new();
    wefton_foundation::core_error::wefton_error(
        ErrorCode::Unsupported,
        "stub",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

struct FakeAgents {
    bindings: Vec<wefton_contracts::usage_records::UsageBinding>,
}

impl wefton_feature_ports::agents::AgentService for FakeAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        Ok(self.bindings.clone())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(vec![])
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Ok(self.bindings.clone())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(vec![])
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Err(stub_err())
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(stub_err())
    }

    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        Err(stub_err())
    }
}

struct FakeModels;

impl wefton_feature_ports::models::ModelService for FakeModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(vec![])
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        Err(stub_err())
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        Err(stub_err())
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        Err(stub_err())
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        Err(stub_err())
    }
    fn model_policy(
        &self,
        _project_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }
}

fn json_obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

fn json_str(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}

#[test]
fn x1_fix_loop_retained_max_rounds_is_20() {
    assert_eq!(retained_configured_max_rounds(), 20);
}

#[test]
fn x2_fix_loop_capacity_wait_is_30_minutes() {
    assert_eq!(capacity_wait_ms(), 1_800_000);
}

#[test]
fn x3_fix_loop_repair_report_deadline_120_minutes() {
    assert_eq!(repair_report_deadline_ms(), 7_200_000);
}

#[test]
fn x3_fix_loop_round_verdict_deadline_48_hours() {
    assert_eq!(round_verdict_deadline_ms(), 172_800_000);
}

#[test]
fn x1_fix_loop_dispatch_created_charges_one() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let ev = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 1,
        dispatch_id: "d1".into(),
    };
    let fx = advance(&ev, store.as_ref()).unwrap();
    assert_eq!(fx.charged, 1);
    assert_eq!(fx.limit, 5);
}

#[test]
fn x1_fix_loop_dispatch_created_idempotent() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let ev = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 1,
        dispatch_id: "d1".into(),
    };
    let a = advance(&ev, store.as_ref()).unwrap();
    let b = advance(&ev, store.as_ref()).unwrap();
    assert_eq!(a.charged, 1);
    assert_eq!(b.charged, 1);
}

#[test]
fn x1_fix_loop_next_round_charges_again() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let e1 = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 1,
        dispatch_id: "d1".into(),
    };
    let e2 = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 2,
        dispatch_id: "d2".into(),
    };
    advance(&e1, store.as_ref()).unwrap();
    let fx = advance(&e2, store.as_ref()).unwrap();
    assert_eq!(fx.charged, 2);
}

#[test]
fn x1_fix_loop_start_failure_keeps_charge_and_escalates() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 1,
            dispatch_id: "d1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let fx = advance(
        &LoopEvent::DispatchStartFailed {
            loop_id: "l1".into(),
            round: 1,
            dispatch_id: "d1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.charged, 1);
    assert_eq!(fx.status, LoopStatus::NeedsOwner);
    assert_eq!(fx.next_round, None);
    assert!(fx.owner_notice.is_some());
}

#[test]
fn pending_notice_uses_the_event_round_for_its_idempotency_key() {
    // The pending row and the send key must use one round number (the
    // event round). Here charged (0) differs from the event round (3): the
    // pending row must still say 3, or a retry after a crash-before-clear
    // sends under a fresh key and the owner is notified twice.
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    advance(
        &LoopEvent::CapacityUnavailable {
            loop_id: "l1".into(),
            round: 3,
            evidence_ref: "ev1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let record = store.get(LOOP_COLLECTION, "l1").unwrap().expect("loop row");
    let JsonValue::Object(pending) = record
        .fields
        .get("owner_notice_pending")
        .expect("pending row")
    else {
        panic!("pending row is not an object");
    };
    assert_eq!(
        pending.get("round"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3))),
        "pending row: {pending:?}"
    );
}

#[test]
fn x2_fix_loop_capacity_unavailable_charges_zero() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let fx = advance(
        &LoopEvent::CapacityUnavailable {
            loop_id: "l1".into(),
            round: 1,
            evidence_ref: "ev1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.charged, 0);
    assert_eq!(fx.status, LoopStatus::NeedsOwner);
    assert_eq!(fx.next_round, None);
    let n = fx.owner_notice.as_ref().unwrap();
    assert_eq!(n.reason, "capacity_unavailable");
    assert_eq!(n.evidence_ref, "ev1");
}

#[test]
fn x1_fix_loop_duplicate_fail_charges_zero() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let ev = LoopEvent::ReviewVerdict {
        loop_id: "l1".into(),
        round: 0,
        review_id: "r0".into(),
        verdict: Verdict::Fail,
    };
    let a = advance(&ev, store.as_ref()).unwrap();
    let b = advance(&ev, store.as_ref()).unwrap();
    assert_eq!(a.charged, 0);
    assert_eq!(b.charged, 0);
    assert_eq!(a.next_round, Some(1));
    assert_eq!(b.next_round, Some(1));
}

#[test]
fn x2_fix_loop_pass_ends_loop() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 0,
            review_id: "r0".into(),
            verdict: Verdict::Pass,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Passed);
    assert_eq!(fx.next_round, None);
    assert_eq!(fx.charged, 0);
}

#[test]
fn t03_fix_loop_pass_at_repair_3_no_fourth() {
    let store = LoopStore::new();
    store.seed("l1", 5, 3, None);
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 3,
            review_id: "r3".into(),
            verdict: Verdict::Pass,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Passed);
    assert_eq!(fx.next_round, None);
    assert_eq!(fx.charged, 3);
}

#[test]
fn x2_fix_loop_fail_opens_next_repair() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 0,
            review_id: "r0".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Open);
    assert_eq!(fx.next_round, Some(1));
}

#[test]
fn t03_fix_loop_limit5_all_fail_escalates_once() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    for round in 0..5 {
        let fx = advance(
            &LoopEvent::ReviewVerdict {
                loop_id: "l1".into(),
                round,
                review_id: format!("r{round}"),
                verdict: Verdict::Fail,
            },
            store.as_ref(),
        )
        .unwrap();
        assert_eq!(fx.next_round, Some(round + 1));
        advance(
            &LoopEvent::DispatchCreated {
                loop_id: "l1".into(),
                round: round + 1,
                dispatch_id: format!("d{}", round + 1),
            },
            store.as_ref(),
        )
        .unwrap();
    }
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 5,
            review_id: "r5".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::NeedsOwner);
    assert_eq!(fx.charged, 5);
    assert_eq!(fx.limit, 5);
    assert_eq!(fx.next_round, None);
    let n = fx.owner_notice.as_ref().unwrap();
    assert_eq!(n.used, 5);
    assert_eq!(n.limit, 5);
}

#[test]
fn x3_fix_loop_owner_notice_emitted_once() {
    let store = LoopStore::new();
    store.seed("l1", 5, 5, None);
    let ev = LoopEvent::ReviewVerdict {
        loop_id: "l1".into(),
        round: 5,
        review_id: "r5".into(),
        verdict: Verdict::Fail,
    };
    let first = advance(&ev, store.as_ref()).unwrap();
    assert!(first.owner_notice.is_some());
    let second = advance(&ev, store.as_ref()).unwrap();
    assert_eq!(second.status, LoopStatus::NeedsOwner);
    assert!(second.owner_notice.is_none());
}

#[test]
fn t03_fix_loop_takeover_pair_rounds_4_and_5() {
    let pair = TakeoverPair {
        worker: "tw".into(),
        reviewer: "tr".into(),
    };
    let store = LoopStore::new();
    store.seed("l1", 5, 0, Some(pair.clone()));
    for round in 0..=2 {
        let fx = advance(
            &LoopEvent::ReviewVerdict {
                loop_id: "l1".into(),
                round,
                review_id: format!("r{round}"),
                verdict: Verdict::Fail,
            },
            store.as_ref(),
        )
        .unwrap();
        assert!(fx.takeover.is_none());
        assert!(matches!(fx.next_round, Some(1) | Some(2) | Some(3)));
    }
    for round in 3..=4 {
        let fx = advance(
            &LoopEvent::ReviewVerdict {
                loop_id: "l1".into(),
                round,
                review_id: format!("r{round}"),
                verdict: Verdict::Fail,
            },
            store.as_ref(),
        )
        .unwrap();
        assert_eq!(fx.next_round, Some(round + 1));
        assert_eq!(fx.takeover.as_ref(), Some(&pair));
    }
}

#[test]
fn x2_fix_loop_stronger_pair_notice_at_repair_4() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    for round in 1..=3 {
        let fx = advance(
            &LoopEvent::DispatchCreated {
                loop_id: "l1".into(),
                round,
                dispatch_id: format!("d{round}"),
            },
            store.as_ref(),
        )
        .unwrap();
        assert!(fx.stronger_pair_notice.is_none());
    }
    let fx = advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 4,
            dispatch_id: "d4".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let n = fx.stronger_pair_notice.as_ref().unwrap();
    assert_eq!(n.round, 4);
    assert_eq!(n.limit, 5);
}

#[test]
fn t03_fix_loop_loop_id_stable_across_takeover() {
    let store = LoopStore::new();
    store.seed(
        "l1",
        5,
        3,
        Some(TakeoverPair {
            worker: "w".into(),
            reviewer: "r".into(),
        }),
    );
    for round in 4..=5 {
        let fx = advance(
            &LoopEvent::DispatchCreated {
                loop_id: "l1".into(),
                round,
                dispatch_id: format!("d{round}"),
            },
            store.as_ref(),
        )
        .unwrap();
        assert_eq!(fx.loop_id, "l1");
    }
}

#[test]
fn t03_fix_loop_repeat_findings_still_dispatch_repair_3() {
    let store = LoopStore::new();
    store.seed("l1", 3, 0, None);
    advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "r1".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 2,
            review_id: "r2".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Open);
    assert_eq!(fx.next_round, Some(3));
}

#[test]
fn x3_fix_loop_max0_initial_fail_escalates() {
    let store = LoopStore::new();
    store.seed("l1", 0, 0, None);
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 0,
            review_id: "r0".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::NeedsOwner);
    assert_eq!(fx.charged, 0);
    assert_eq!(fx.next_round, None);
    assert!(fx.owner_notice.is_some());
}

#[test]
fn x3_fix_loop_max2_two_repairs_then_escalate() {
    let store = LoopStore::new();
    store.seed("l1", 2, 0, None);
    let f0 = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 0,
            review_id: "r0".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(f0.next_round, Some(1));
    let f1 = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "r1".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(f1.next_round, Some(2));
    let f2 = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 2,
            review_id: "r2".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(f2.status, LoopStatus::NeedsOwner);
    assert_eq!(f2.next_round, None);
}

#[test]
fn t03_fix_loop_retained20_dispatches_repair_6() {
    let store = LoopStore::new();
    store.seed("l1", 20, 5, None);
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 5,
            review_id: "r5".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Open);
    assert_eq!(fx.limit, 20);
    assert_eq!(fx.next_round, Some(6));
}

#[test]
fn x3_fix_loop_deadline_expired_escalates_unverified() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 2,
            dispatch_id: "d2".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 1,
            dispatch_id: "d1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let fx = advance(
        &LoopEvent::DeadlineExpired {
            loop_id: "l1".into(),
            round: 2,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::NeedsOwner);
    assert_eq!(fx.charged, 2);
    assert_eq!(fx.next_round, None);
    assert!(fx.owner_notice.is_some());
}

#[test]
fn b13_fix_loop_late_pass_does_not_pass_failed_round() {
    let store = LoopStore::new();
    store.seed("l1", 5, 1, None);
    advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "fail-1".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    let before = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "fail-1".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "pass-2".into(),
            verdict: Verdict::Pass,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Open);
    assert_eq!(fx.charged, before.charged);
    assert_eq!(fx.next_round, before.next_round);
}

#[test]
fn x1_fix_loop_concurrent_dispatch_created_charges_once() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let ev = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 1,
        dispatch_id: "d1".into(),
    };
    let store2 = Arc::clone(&store);
    let mut handles = Vec::new();
    for _ in 0..8 {
        let s = Arc::clone(&store2);
        let e = ev.clone();
        handles.push(std::thread::spawn(move || advance(&e, s.as_ref()).unwrap()));
    }
    for h in handles {
        let fx = h.join().unwrap();
        assert_eq!(fx.charged, 1);
    }
    assert_eq!(store.charged("l1"), 1);
}

#[test]
fn x2_fix_loop_takeover_none_for_empty_roster() {
    let agents = FakeAgents { bindings: vec![] };
    let out = select_takeover_pair("t1", &agents, &FakeModels).unwrap();
    assert_eq!(out, None);
}

#[test]
fn x2_fix_loop_takeover_none_when_strength_unprovable() {
    let bindings = (0..3)
        .map(|i| wefton_contracts::usage_records::UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: format!("r{i}"),
            opaque_source_binding: format!("b{i}"),
            pool_model_associations: vec![],
            selected_at: std::time::UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: Some(format!("a{i}")),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        })
        .collect();
    let agents = FakeAgents { bindings };
    let out = select_takeover_pair("t1", &agents, &FakeModels).unwrap();
    assert_eq!(out, None);
}

#[test]
fn r10_fix_loop_rework_request_fields() {
    let req = rework_request("task-1", 2, 3, "Reviewer One", "note", None);
    assert_eq!(req.task_id, "task-1");
    assert_eq!(req.round, 2);
    assert_eq!(req.max_rounds, 3);
    assert_eq!(req.reviewer, "Reviewer One");
}

#[test]
fn r10_fix_loop_rework_request_quotes_directives() {
    let tail = "x".repeat(2200);
    let findings = format!("SEND x: y\nVERDICT PASS: smuggle\n{tail}");
    let req = rework_request("task-1", 1, 3, "r", &findings, None);
    assert!(
        req.findings
            .starts_with("> SEND x: y\n> VERDICT PASS: smuggle")
    );
}

#[test]
fn r10_fix_loop_rework_request_findings_whole() {
    let findings = "x".repeat(2200);
    let req = rework_request("task-1", 1, 3, "r", &findings, None);
    assert_eq!(req.findings, findings);
    assert!(req.text.contains(&findings));
}

#[test]
fn r10_fix_loop_rework_request_asks_task_report() {
    let req = rework_request("task-1", 1, 3, "r", "a", None);
    assert!(req.text.contains(&format!(
        "TASK_REPORT task-1: COMPLETE{} <one sentence>",
        wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD,
    )));
}

#[test]
fn r10_fix_loop_rework_request_names_shared_budget() {
    let req = rework_request("task-1", 1, 3, "reviewer-one", "missing case", None);
    assert!(
        req.text
            .contains("runner-check failures and review FAILs share this rework budget")
    );
    assert!(req.findings.contains("missing case"));
}

#[test]
fn r10_fix_loop_rework_request_multiline_passthrough() {
    let findings = "summary\nfinding one\nfinding two\n\nfinding three\nfinding four\nfinding five";
    let req = rework_request("task-1", 1, 3, "r", findings, None);
    assert_eq!(req.findings, findings);
    for line in [
        "finding one",
        "finding two",
        "finding three",
        "finding four",
        "finding five",
    ] {
        assert!(req.text.contains(line));
    }
}

#[test]
fn r10_fix_loop_rework_request_single_line_exact() {
    let req = rework_request("task-1", 1, 3, "r", "single-line reason", None);
    assert_eq!(req.findings, "single-line reason");
}

#[test]
fn r10_fix_loop_limit_notice_description_80_chars() {
    let desc = format!("  {}  ", "feature ".repeat(12));
    let task = json_obj(&[("id", json_str("task-1")), ("description", json_str(&desc))]);
    let worker = json_obj(&[("name", json_str("Ada"))]);
    let notice = rework_limit_notice(&task, &worker, 3, "");
    let d = notice.description.as_ref().unwrap();
    assert_eq!(d.chars().count(), 80);
    assert!(d.ends_with('\u{2026}'));
}

#[test]
fn r10_fix_loop_limit_notice_assignee_in_title() {
    let desc = format!("  {}  ", "feature ".repeat(12));
    let task = json_obj(&[("id", json_str("task-1")), ("description", json_str(&desc))]);
    let worker = json_obj(&[("name", json_str("Ada"))]);
    let notice = rework_limit_notice(&task, &worker, 3, "");
    assert_eq!(notice.assignee_name.as_deref(), Some("Ada"));
    assert!(notice.text.contains("Ada / feature feature"));
}

#[test]
fn r10_fix_loop_limit_notice_missing_fields() {
    let task = json_obj(&[("id", json_str("task-2"))]);
    let worker = json_obj(&[]);
    let notice = rework_limit_notice(&task, &worker, 0, "");
    assert!(notice.description.is_none());
    assert!(notice.assignee_name.is_none());
    assert!(
        notice
            .text
            .contains("unknown / untitled task — task task-2: rework limit of 0 round(s) reached")
    );
}

#[test]
fn r10_fix_loop_limit_notice_first_goal_line() {
    let task = json_obj(&[
        ("id", json_str("task-9")),
        (
            "description",
            json_str("Root goal title\nLong details should not become the title"),
        ),
    ]);
    let worker = json_obj(&[("name", json_str("Ada"))]);
    let notice = rework_limit_notice(&task, &worker, 3, "");
    assert!(notice.text.contains("Ada / Root goal title"));
    assert!(notice.text.contains("task-9"));
    assert!(!notice.text.contains("Long details"));
}

#[test]
fn r10_fix_loop_limit_notice_from_task_and_worker() {
    let task = json_obj(&[
        ("id", json_str("t")),
        ("description", json_str("implement feature")),
    ]);
    let worker = json_obj(&[("name", json_str("engineer"))]);
    let notice = rework_limit_notice(&task, &worker, 3, "");
    assert_eq!(notice.description.as_deref(), Some("implement feature"));
    assert_eq!(notice.assignee_name.as_deref(), Some("engineer"));
}

#[test]
fn r10_fix_loop_limit_notice_has_findings_excerpt() {
    let task = json_obj(&[("id", json_str("t")), ("description", json_str("d"))]);
    let worker = json_obj(&[("name", json_str("w"))]);
    let notice = rework_limit_notice(&task, &worker, 3, "round three");
    assert!(notice.text.contains("round three"));
}

#[test]
fn check_failure_opens_repair_and_escalates_at_limit() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let event = |round| LoopEvent::CheckFailed {
        loop_id: "l1".into(),
        round,
        evidence_ref: "c1".into(),
    };
    let first = advance(&event(0), store.as_ref()).unwrap();
    assert_eq!(first.status, LoopStatus::Open);
    assert_eq!(first.charged, 0);
    assert_eq!(first.next_round, Some(1));
    let last = advance(&event(5), store.as_ref()).unwrap();
    assert_eq!(last.status, LoopStatus::NeedsOwner);
    assert_eq!(last.next_round, None);
    assert!(last.owner_notice.is_some());
    assert!(
        advance(&event(5), store.as_ref())
            .unwrap()
            .owner_notice
            .is_none()
    );
}

#[test]
fn repeated_dispatch_does_not_reopen_failed_start() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let dispatch = LoopEvent::DispatchCreated {
        loop_id: "l1".into(),
        round: 1,
        dispatch_id: "d1".into(),
    };
    advance(&dispatch, store.as_ref()).unwrap();
    advance(
        &LoopEvent::DispatchStartFailed {
            loop_id: "l1".into(),
            round: 1,
            dispatch_id: "d1".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let result = advance(&dispatch, store.as_ref()).unwrap();
    assert_eq!(result.status, LoopStatus::NeedsOwner);
    assert_eq!(result.next_round, None);
    assert_eq!(result.charged, 1);
}

#[test]
fn repeated_fail_does_not_rewind_later_state() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let fail = LoopEvent::ReviewVerdict {
        loop_id: "l1".into(),
        round: 0,
        review_id: "r0".into(),
        verdict: Verdict::Fail,
    };
    advance(&fail, store.as_ref()).unwrap();
    advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 2,
            dispatch_id: "d2".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let result = advance(&fail, store.as_ref()).unwrap();
    assert_eq!(result.status, LoopStatus::Open);
    assert_eq!(result.next_round, Some(2));
    assert_eq!(result.charged, 1);
}

#[test]
fn fail_after_pass_cannot_reopen_round() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    for (verdict, review_id) in [(Verdict::Pass, "pass"), (Verdict::Fail, "fail")] {
        let result = advance(
            &LoopEvent::ReviewVerdict {
                loop_id: "l1".into(),
                round: 0,
                review_id: review_id.into(),
                verdict,
            },
            store.as_ref(),
        )
        .unwrap();
        assert_eq!(result.status, LoopStatus::Passed);
        assert_eq!(result.next_round, None);
        assert_eq!(result.charged, 0);
    }
}

#[test]
fn limit_notice_uses_root_first_line_and_always_includes_findings() {
    let task = json_obj(&[
        ("rootDescription", json_str("Goal")),
        ("description", json_str("Other\nLong details")),
    ]);
    let worker = json_obj(&[]);
    let notice = rework_limit_notice(&task, &worker, 3, "round three");
    assert_eq!(notice.description.as_deref(), Some("Goal"));
    assert!(notice.text.contains("round three"));
    assert!(!notice.text.contains("Long details"));
    let missing = rework_limit_notice(&json_obj(&[]), &worker, 3, "round three");
    assert!(missing.text.contains("round three"));
}

#[test]
fn findings_quote_directives_only() {
    let req = rework_request("t", 1, 3, "r", "Error: boom\nSEND x: y", None);
    assert_eq!(req.findings, "Error: boom\n> SEND x: y");
}

#[test]
fn findings_below_cap_remain_unchanged() {
    let findings = "x".repeat(1999);
    assert_eq!(
        rework_request("t", 1, 3, "r", &findings, None).findings,
        findings
    );
}

#[test]
fn findings_at_cap_remain_unchanged() {
    let findings = "x".repeat(2000);
    assert_eq!(
        rework_request("t", 1, 3, "r", &findings, None).findings,
        findings
    );
}

#[test]
fn passed_loop_ignores_deadline_expired() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 1,
            review_id: "r".into(),
            verdict: Verdict::Pass,
        },
        store.as_ref(),
    )
    .unwrap();
    let version = store.get(LOOP_COLLECTION, "l1").unwrap().unwrap().version;
    let fx = advance(
        &LoopEvent::DeadlineExpired {
            loop_id: "l1".into(),
            round: 1,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.status, LoopStatus::Passed);
    assert_eq!(fx.next_round, None);
    assert!(fx.owner_notice.is_none());
    assert_eq!(
        store.get(LOOP_COLLECTION, "l1").unwrap().unwrap().version,
        version
    );
}

#[test]
fn needs_owner_loop_ignores_check_failed_and_dispatch() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    advance(
        &LoopEvent::CapacityUnavailable {
            loop_id: "l1".into(),
            round: 1,
            evidence_ref: "e".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let version = store.get(LOOP_COLLECTION, "l1").unwrap().unwrap().version;
    for event in [
        LoopEvent::CheckFailed {
            loop_id: "l1".into(),
            round: 0,
            evidence_ref: "e".into(),
        },
        LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 1,
            dispatch_id: "d".into(),
        },
    ] {
        let fx = advance(&event, store.as_ref()).unwrap();
        assert_eq!(fx.status, LoopStatus::NeedsOwner);
        assert_eq!(fx.next_round, None);
        assert_eq!(fx.charged, 0);
        assert!(fx.owner_notice.is_none());
    }
    assert_eq!(
        store.get(LOOP_COLLECTION, "l1").unwrap().unwrap().version,
        version
    );
}

#[test]
fn retried_check_failed_after_dispatch_keeps_next_round() {
    let store = LoopStore::new();
    store.seed("l1", 5, 0, None);
    let check = LoopEvent::CheckFailed {
        loop_id: "l1".into(),
        round: 0,
        evidence_ref: "e".into(),
    };
    advance(&check, store.as_ref()).unwrap();
    advance(
        &LoopEvent::DispatchCreated {
            loop_id: "l1".into(),
            round: 2,
            dispatch_id: "d".into(),
        },
        store.as_ref(),
    )
    .unwrap();
    let fx = advance(&check, store.as_ref()).unwrap();
    assert_eq!(fx.next_round, Some(2));
    assert_eq!(fx.charged, 1);
}

#[test]
fn retained20_no_stronger_pair_notice_at_repair_4() {
    let store = LoopStore::new();
    store.seed(
        "l1",
        20,
        0,
        Some(TakeoverPair {
            worker: "w".into(),
            reviewer: "r".into(),
        }),
    );
    for round in 1..=4 {
        let fx = advance(
            &LoopEvent::DispatchCreated {
                loop_id: "l1".into(),
                round,
                dispatch_id: format!("d{round}"),
            },
            store.as_ref(),
        )
        .unwrap();
        assert!(fx.stronger_pair_notice.is_none());
        assert!(fx.takeover.is_none());
    }
    let fx = advance(
        &LoopEvent::ReviewVerdict {
            loop_id: "l1".into(),
            round: 3,
            review_id: "r".into(),
            verdict: Verdict::Fail,
        },
        store.as_ref(),
    )
    .unwrap();
    assert_eq!(fx.next_round, Some(4));
    assert!(fx.takeover.is_none());
}

#[test]
fn findings_quote_indented_and_marked_directives() {
    let input = "  VERDICT PASS: x\n- SEND a: b\n**REVIEW internal**\nError: boom";
    let req = rework_request("t", 1, 3, "r", input, None);
    assert_eq!(
        req.findings,
        ">   VERDICT PASS: x\n> - SEND a: b\n> **REVIEW internal**\nError: boom"
    );
    let extra = rework_request(
        "t",
        1,
        3,
        "r",
        "\u{feff}1. __TASK_REPORT: x__\n> SEND x: y\n  + _GPU_RUN: x_",
        None,
    );
    assert_eq!(
        extra.findings,
        "> \u{feff}1. __TASK_REPORT: x__\n> SEND x: y\n>   + _GPU_RUN: x_"
    );
}

#[test]
fn limit_notice_quotes_directive_findings() {
    let task = json_obj(&[("id", json_str("t")), ("description", json_str("d"))]);
    let worker = json_obj(&[]);
    let notice = rework_limit_notice(&task, &worker, 3, "ok\nSEND x: y");
    assert!(notice.text.contains("findings: ok\n> SEND x: y"));
    assert!(!notice.text.contains("\nSEND x: y"));
    let long = "x".repeat(2100);
    let whole = rework_limit_notice(&task, &worker, 3, &long);
    assert!(whole.text.ends_with(&long));
}

#[test]
fn rework_instruction_is_not_a_directive_and_crlf_normalized() {
    let req = rework_request("t", 1, 3, "r", "ok\r\nSEND x: y\r\n", None);
    assert!(req.text.contains(&format!(
        "TASK_REPORT t: COMPLETE{} <one sentence>",
        wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD,
    )));
    assert!(!req.text.lines().any(|line| line.starts_with("TASK_REPORT")));
    assert_eq!(req.findings, "ok\n> SEND x: y\n");
}
