use super::ledger::{
    active_state, field_str, field_u64, list_ledger, millis, ts_text, validate_reservations,
    with_ledger_lock,
};
use super::{BudgetLedger, BudgetLimits, BudgetScope, ExhaustionRequest, budget_config_for};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::HeldValueRegistry;
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations, sanitize_audit_event};
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord, StorePort};

const COLLECTION: &str = "budget_reservations";

pub(super) struct ExhaustionPermit<'a> {
    pub(super) request: &'a ExhaustionRequest,
    pub(super) limits: &'a BudgetLimits,
    pub(super) epoch: u64,
    pub(super) window_key: &'a str,
    pub(super) completeness: &'a dyn super::attempt_proof::Completeness,
}

pub(super) struct RelayContext<'a> {
    pub(super) barrier: &'a Path,
    pub(super) held: &'a HeldValueRegistry,
    pub(super) budget: &'a mut AuditRelayBudget,
    pub(super) elapsed: &'a dyn Fn() -> Duration,
}

struct Plan {
    claim: InsertRecord,
    obligation: AuditObligation,
}

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Budget exhaustion claim is unavailable".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn prepare(
    permit: &ExhaustionPermit<'_>,
    after_seq: u64,
    held: &HeldValueRegistry,
) -> Result<Plan, WeftonError> {
    let request = permit.request;
    if request.project_id.is_empty()
        || request.runtime_plugin_id.is_empty()
        || request.agent_id.is_empty()
        || request.message_id.is_empty()
        || permit.window_key.is_empty()
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "budget_claim_identity_invalid",
        ));
    }
    let (Some(used), Some(max)) = (request.used, request.max) else {
        return Err(error(
            ErrorCode::InvalidInput,
            "budget_claim_counts_invalid",
        ));
    };
    if max == 0 || used < max {
        return Err(error(
            ErrorCode::InvalidInput,
            "budget_claim_counts_invalid",
        ));
    }
    let mut identity = String::new();
    for part in [
        &request.project_id,
        &request.runtime_plugin_id,
        &permit.epoch.to_string(),
        permit.window_key,
    ] {
        write!(&mut identity, "{}:{}", part.len(), part).expect("String write");
    }
    let mut hex = String::new();
    for byte in identity.bytes() {
        write!(&mut hex, "{byte:02x}").expect("String write");
    }
    let id = format!("budget-notice-{hex}");
    let key = format!("audit.obligation/{hex}");
    let fields = BTreeMap::from([
        ("kind".into(), JsonValue::String("notice".into())),
        (
            "projectId".into(),
            JsonValue::String(request.project_id.clone()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String(request.runtime_plugin_id.clone()),
        ),
        (
            "epoch".into(),
            JsonValue::Number(JsonNumber::Unsigned(permit.epoch)),
        ),
        (
            "windowKey".into(),
            JsonValue::String(permit.window_key.into()),
        ),
        ("noticeId".into(), JsonValue::String(id.clone())),
        (
            "ts".into(),
            JsonValue::String(ts_text(millis(request.now))?),
        ),
    ]);
    let actor = if request.actor.is_empty() {
        format!("agent:{}", request.agent_id)
    } else {
        request.actor.clone()
    };
    let data = JsonValue::Object(BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        (
            "projectId".into(),
            JsonValue::String(request.project_id.clone()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String(request.runtime_plugin_id.clone()),
        ),
        (
            "agentId".into(),
            JsonValue::String(request.agent_id.clone()),
        ),
        (
            "messageId".into(),
            JsonValue::String(request.message_id.clone()),
        ),
        (
            "scope".into(),
            JsonValue::String(
                match request.scope {
                    BudgetScope::Runtime => "runtime",
                    BudgetScope::Agent => "agent",
                }
                .into(),
            ),
        ),
        ("used".into(), JsonValue::Number(JsonNumber::Unsigned(used))),
        ("max".into(), JsonValue::Number(JsonNumber::Unsigned(max))),
    ]));
    let event = sanitize_audit_event(
        &actor,
        "budget.exhausted",
        &JsonValue::String(request.project_id.clone()),
        &JsonValue::Null,
        &data,
        held,
    )?;
    Ok(Plan {
        claim: InsertRecord { id, fields },
        obligation: AuditObligation {
            key,
            after_seq,
            event,
        },
    })
}

fn persist_with_attempt_store(
    store: &dyn StorePort,
    attempt_store: &dyn StorePort,
    permit: &ExhaustionPermit<'_>,
    plan: &Plan,
) -> Result<bool, WeftonError> {
    let rows = list_ledger(store, &permit.request.project_id)?;
    validate_reservations(&rows)?;
    super::attempt_proof::verify(
        attempt_store,
        &permit.request.project_id,
        &permit.request.runtime_plugin_id,
        &rows,
        permit.completeness,
    )?;
    let config = budget_config_for(permit.limits, &permit.request.runtime_plugin_id)
        .ok_or_else(|| error(ErrorCode::Conflict, "budget_claim_policy_changed"))?;
    let state = active_state(
        &rows,
        &permit.request.runtime_plugin_id,
        &config,
        millis(permit.request.now),
    );
    let runtime_used = state.items.len() as u64;
    let (used, max) = match permit.request.scope {
        BudgetScope::Runtime => (runtime_used, config.max_turns),
        BudgetScope::Agent if runtime_used < config.max_turns => {
            let max = config
                .per_agent_max_turns
                .ok_or_else(|| error(ErrorCode::Conflict, "budget_claim_policy_changed"))?;
            let used = state
                .items
                .iter()
                .filter(|row| {
                    field_str(row, "agentId").as_deref() == Some(permit.request.agent_id.as_str())
                })
                .count() as u64;
            (used, max)
        }
        BudgetScope::Agent => {
            return Err(error(ErrorCode::Conflict, "budget_claim_policy_changed"));
        }
    };
    let window = match (config.window_minutes, state.oldest_ts) {
        (None, _) => format!("epoch:{}", state.epoch),
        (Some(_), Some(ts)) => ts_text(ts)?,
        (Some(_), None) => return Err(error(ErrorCode::Conflict, "budget_claim_policy_changed")),
    };
    if state.epoch != permit.epoch
        || window != permit.window_key
        || used < max
        || permit.request.used != Some(used)
        || permit.request.max != Some(max)
    {
        return Err(error(ErrorCode::Conflict, "budget_claim_policy_changed"));
    }

    if rows.iter().any(|row| {
        field_str(row, "kind").as_deref() == Some("notice")
            && field_str(row, "runtimePluginId").as_deref()
                == Some(permit.request.runtime_plugin_id.as_str())
            && field_u64(row, "epoch") == Some(permit.epoch)
            && field_str(row, "windowKey").as_deref() == Some(permit.window_key)
    }) {
        return Ok(false);
    }
    let changes = [AuditedChange::Insert {
        collection: COLLECTION.into(),
        record: plan.claim.clone(),
    }];
    let obligations = std::slice::from_ref(&plan.obligation);
    wefton_state_ports::store::validate_audited_batch(&changes, obligations)?;
    store.commit_audited(&changes, obligations)?;
    Ok(true)
}

fn pending(key: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Budget exhaustion audit is pending".into(),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String("audit_pending".into())),
            ("committed".into(), JsonValue::Bool(true)),
            (
                "keys".into(),
                JsonValue::Array(vec![JsonValue::String(key.into())]),
            ),
        ]),
    }
}

pub(super) fn commit_and_relay(
    ledger: &BudgetLedger,
    permit: &ExhaustionPermit<'_>,
    context: &mut RelayContext<'_>,
) -> Result<(), WeftonError> {
    super::ledger::validate_project_id(&permit.request.project_id)?;
    let _ = prepare(permit, 0, context.held)?;
    relay_audit_obligations(
        ledger._state.as_ref(),
        context.barrier,
        None,
        context.held,
        context.budget,
        context.elapsed,
    )?;
    let tail = ledger._state.audit().read_tail(1, &mut |_| {})?;
    let plan = prepare(permit, tail.last().map_or(0, |item| item.seq), context.held)?;
    let committed =
        super::attempt_store::with_lock(ledger._state.store(), &permit.request.project_id, || {
            with_ledger_lock(ledger, &permit.request.project_id, |store| {
                persist_with_attempt_store(store, store, permit, &plan)
            })
        })?;
    finish(committed, &plan.obligation.key, || {
        relay_audit_obligations(
            ledger._state.as_ref(),
            context.barrier,
            None,
            context.held,
            context.budget,
            context.elapsed,
        )
    })
}

#[allow(dead_code)]
#[rustfmt::skip]
pub(super) fn commit_and_relay_with_held_lock(ledger: &BudgetLedger, lock: &wefton_state_ports::store::project_lock::ProjectLock, permit: &ExhaustionPermit<'_>, context: &mut RelayContext<'_>) -> Result<(), WeftonError> {
    super::attempt_store::check_lock(lock, &permit.request.project_id)?;
    let _ = prepare(permit, 0, context.held)?;
    relay_audit_obligations(ledger._state.as_ref(), context.barrier, Some(&permit.request.project_id), context.held, context.budget, context.elapsed)?;
    let tail = ledger._state.audit().read_tail(1, &mut |_| {})?;
    let plan = prepare(permit, tail.last().map_or(0, |item| item.seq), context.held)?;
    let attempt_store = ledger._state.project_store(&permit.request.project_id)?;
    let committed = with_ledger_lock(ledger, &permit.request.project_id, |store| persist_with_attempt_store(store, attempt_store, permit, &plan))?;
    finish(committed, &plan.obligation.key, || relay_audit_obligations(ledger._state.as_ref(), context.barrier, Some(&permit.request.project_id), context.held, context.budget, context.elapsed))
}

#[cfg(test)]
fn persist(
    store: &dyn StorePort,
    permit: &ExhaustionPermit<'_>,
    plan: &Plan,
) -> Result<bool, WeftonError> {
    persist_with_attempt_store(store, store, permit, plan)
}

fn finish(
    committed: bool,
    key: &str,
    relay: impl FnOnce() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    if committed {
        relay().map_err(|_| pending(key))?;
    }
    Err(error(
        ErrorCode::Unsupported,
        "budget_notice_delivery_pending",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::UNIX_EPOCH;
    use wefton_foundation::redact::held_value_registry;
    use wefton_state_ports::store::{
        AdvisoryLock, DurableCommit, LockOptions, StoredRecord, VersionedPatch,
    };

    struct Complete;
    impl super::super::attempt_proof::Completeness for Complete {
        fn complete(&self, _: &str, _: &str) -> Result<bool, WeftonError> {
            Ok(true)
        }
    }
    #[derive(Default)]
    struct Fake {
        rows: Mutex<Vec<StoredRecord>>,
        obligations: AtomicUsize,
        fail: AtomicBool,
        missing_map: AtomicBool,
    }
    #[rustfmt::skip]
    impl StorePort for Fake {
        fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> { unreachable!() }
        fn list(&self, collection: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == "budget-attempt-map" {
                if self.missing_map.load(Ordering::SeqCst) { return Ok(vec![]); }
                return Ok(self.rows.lock().unwrap().iter().filter(|row| field_str(row, "kind").as_deref() == Some("reservation")).map(|row| {
                    let key = super::super::attempt_map::AttemptKey { project: field_str(row, "projectId").unwrap(), runtime: field_str(row, "runtimePluginId").unwrap(), agent: field_str(row, "agentId").unwrap(), message: field_str(row, "messageId").unwrap(), attempt: 1 };
                    let work = super::super::attempt_map::test_work(&key.project, &key.runtime, &key.agent, &key.message, "owner-work");
                    let entry = super::super::attempt_map::AttemptEntry { key, work, state: super::super::attempt_map::AttemptState::Unknown, reconciled: false, epoch: 0, window_end: None };
                    StoredRecord { id: super::super::attempt_store::id(&entry.key).unwrap(), version: 1, fields: super::super::attempt_store::encode(&entry).unwrap() }
                }).filter(|row| predicate(row)).collect());
            }
            Ok(self.rows.lock().unwrap().iter().filter(|row| predicate(row)).cloned().collect())
        }
        fn insert(&self, _: &str, _: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { panic!("non-atomic insert") }
        fn update(&self, _: &str, _: &str, _: Option<u64>, _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { unreachable!() }
        fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { unreachable!() }
        fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { unreachable!() }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { unreachable!() }
        fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { unreachable!() }
        fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { unreachable!() }
        fn commit_audited(&self, changes: &[AuditedChange], obligations: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> {
            assert_eq!(changes.len(), 1); assert_eq!(obligations.len(), 1);
            if self.fail.load(Ordering::SeqCst) { return Err(error(ErrorCode::IoError, "injected")); }
            let AuditedChange::Insert { collection, record } = &changes[0] else { panic!("expected insert") };
            assert_eq!(collection, COLLECTION);
            self.rows.lock().unwrap().push(StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() });
            self.obligations.fetch_add(1, Ordering::SeqCst); Ok(DurableCommit { value: () })
        }
    }
    #[rustfmt::skip]
    fn request() -> ExhaustionRequest {
        ExhaustionRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a".into(), message_id: "m".into(), actor: "agent:a".into(), scope: BudgetScope::Runtime, used: Some(3), max: Some(3), now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) }
    }
    #[rustfmt::skip]
    fn limits() -> BudgetLimits {
        BudgetLimits { runtimes: BTreeMap::from([("runtime.r".into(), super::super::BudgetConfig { max_turns: 3, per_agent_max_turns: None, window_minutes: None })]), default: None, on_exceed: super::super::BudgetOnExceed::Hold }
    }
    #[rustfmt::skip]
    fn charged() -> Vec<StoredRecord> {
        (0..3).map(|i| StoredRecord { id: format!("row-{i}"), version: 1, fields: BTreeMap::from([
            ("kind".into(), JsonValue::String("reservation".into())), ("id".into(), JsonValue::String(format!("r-{i}"))),
            ("projectId".into(), JsonValue::String("p".into())), ("runtimePluginId".into(), JsonValue::String("runtime.r".into())),
            ("agentId".into(), JsonValue::String("a".into())), ("messageId".into(), JsonValue::String(format!("m-{i}"))),
            ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(1))), ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
            ("ts".into(), JsonValue::String("2026-11-17T00:00:00.000Z".into())),
        ]) }).collect()
    }
    #[test]
    fn commit_is_one_atomic_batch_and_replay_writes_nothing() {
        let request = request();
        let limits = limits();
        let permit = ExhaustionPermit {
            request: &request,
            limits: &limits,
            epoch: 0,
            window_key: "epoch:0",
            completeness: &Complete,
        };
        let plan = prepare(&permit, 4, &held_value_registry()).unwrap();
        let same = prepare(&permit, 4, &held_value_registry()).unwrap();
        assert_eq!(plan.claim, same.claim);
        assert_eq!(plan.obligation.key, same.obligation.key);
        assert_eq!(plan.obligation.after_seq, 4);
        let fake = Fake::default();
        *fake.rows.lock().unwrap() = charged();
        fake.rows.lock().unwrap().pop();
        assert_eq!(
            persist(&fake, &permit, &plan).unwrap_err().code,
            ErrorCode::Conflict
        );
        *fake.rows.lock().unwrap() = charged();
        fake.fail.store(true, Ordering::SeqCst);
        assert_eq!(
            persist(&fake, &permit, &plan).unwrap_err().code,
            ErrorCode::IoError
        );
        assert_eq!(fake.rows.lock().unwrap().len(), 3);
        assert_eq!(fake.obligations.load(Ordering::SeqCst), 0);
        fake.fail.store(false, Ordering::SeqCst);
        assert!(persist(&fake, &permit, &plan).unwrap());
        assert!(!persist(&fake, &permit, &plan).unwrap());
        assert_eq!(fake.rows.lock().unwrap().len(), 4);
        assert_eq!(fake.obligations.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn claim_refuses_incomplete_history_and_missing_map_binding() {
        let request = request();
        let limits = limits();
        let fake = Fake::default();
        *fake.rows.lock().unwrap() = charged();
        let missing = super::super::attempt_proof::Unavailable;
        let permit = ExhaustionPermit {
            request: &request,
            limits: &limits,
            epoch: 0,
            window_key: "epoch:0",
            completeness: &missing,
        };
        let plan = prepare(&permit, 0, &held_value_registry()).unwrap();
        assert_eq!(
            persist(&fake, &permit, &plan)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String(
                "budget_charge_completeness_unavailable".into()
            ))
        );
        let permit = ExhaustionPermit {
            completeness: &Complete,
            ..permit
        };
        fake.missing_map.store(true, Ordering::SeqCst);
        assert_eq!(
            persist(&fake, &permit, &plan)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String(
                "budget_charge_binding_unavailable".into()
            ))
        );
        assert_eq!(fake.obligations.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn audited_claim_reads_bindings_from_the_project_store() {
        let request = request();
        let limits = limits();
        let permit = ExhaustionPermit {
            request: &request,
            limits: &limits,
            epoch: 0,
            window_key: "epoch:0",
            completeness: &Complete,
        };
        let plan = prepare(&permit, 0, &held_value_registry()).unwrap();
        let ledger = Fake::default();
        let attempts = Fake::default();
        *ledger.rows.lock().unwrap() = charged();
        *attempts.rows.lock().unwrap() = charged();
        ledger.missing_map.store(true, Ordering::SeqCst);
        assert!(persist_with_attempt_store(&ledger, &attempts, &permit, &plan).unwrap());
        assert_eq!(ledger.obligations.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn rejects_unproven_or_invalid_claim_inputs() {
        let mut request = request();
        request.used = Some(2);
        let limits = limits();
        let permit = ExhaustionPermit {
            request: &request,
            limits: &limits,
            epoch: 0,
            window_key: "epoch:0",
            completeness: &Complete,
        };
        assert_eq!(
            prepare(&permit, 0, &held_value_registry())
                .err()
                .unwrap()
                .code,
            ErrorCode::InvalidInput
        );
        let error = finish(true, "audit.obligation/70", || {
            Err(error(ErrorCode::IoError, "relay_error"))
        })
        .unwrap_err();
        assert_eq!(error.details.get("committed"), Some(&JsonValue::Bool(true)));
        let calls = AtomicUsize::new(0);
        let held = finish(true, "audit.obligation/70", || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(held.code, ErrorCode::Unsupported);
        let held = finish(false, "audit.obligation/70", || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(held.code, ErrorCode::Unsupported);
    }
}
