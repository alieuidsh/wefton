//! ACCEPTANCE:
//!
//! Every test enters through the production session entry
//! (`SessionService::run_host`, the same entry `session run --once` drives)
//! with a stub vendor-account pool, except where noted. The stub transport
//! records each `RuntimeOpenRequest`, so the tests assert the login reference
//! actually handed to dispatch — not only the audit row.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::model_ids::SeatPool;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, StorePort, StoredRecord,
};

const VENDOR: &str = "openai.codex";

#[derive(Default)]
struct TestStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
}

impl TestStore {
    fn apply_insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<StoredRecord, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "duplicate".into(),
                details: BTreeMap::new(),
            });
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, row.clone());
        Ok(row)
    }

    fn apply_replace(
        &self,
        collection: &str,
        record: &StoredRecord,
    ) -> Result<StoredRecord, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        let prior = rows.get(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if prior.version != record.version {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "stale".into(),
                details: BTreeMap::new(),
            });
        }
        let mut next = record.clone();
        next.version += 1;
        rows.insert(key, next.clone());
        Ok(next)
    }

    fn apply_changes(&self, changes: &[AuditedChange]) -> Result<(), WeftonError> {
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.apply_insert(collection, record)?;
                }
                AuditedChange::Replace { collection, record } => {
                    self.apply_replace(collection, record)?;
                }
                _ => {
                    return Err(WeftonError {
                        code: ErrorCode::Unsupported,
                        message: "unsupported change".into(),
                        details: BTreeMap::new(),
                    });
                }
            }
        }
        Ok(())
    }
}

impl StorePort for TestStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), _)| name == collection)
            .map(|(_, row)| row.clone())
            .filter(|row| predicate(row))
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Ok(DurableCommit {
            value: self.apply_insert(collection, record)?,
        })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let mut rows = self.rows.lock().unwrap();
        let prior = rows.get(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if expected_version != Some(prior.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "stale".into(),
                details: BTreeMap::new(),
            });
        }
        let mut next = prior.clone();
        if let Some(replacement) = mutator(&mut next)? {
            next = replacement;
        }
        next.version = prior.version + 1;
        rows.insert(key, next.clone());
        Ok(DurableCommit { value: next })
    }

    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        unimplemented!()
    }

    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        unimplemented!()
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        unimplemented!()
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        unimplemented!()
    }

    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.apply_changes(changes)?;
        Ok(DurableCommit { value: () })
    }

    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.apply_changes(changes)?;
        Ok(DurableCommit { value: () })
    }

    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.apply_changes(changes)?;
        Ok(DurableCommit { value: () })
    }

    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        unimplemented!()
    }
}

fn relay() -> impl FnMut() -> Result<(), WeftonError> {
    || Ok(())
}

fn held_registry() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

fn register_account(store: &TestStore, vendor: &str, label: &str, login: &str, order: u64) {
    let account = wefton_usage::vendor_accounts::VendorAccount {
        vendor: vendor.into(),
        label: label.into(),
        login_ref: login.into(),
        order,
    };
    let mut relay = relay();
    wefton_usage::vendor_accounts::register(store, &account, &mut relay).expect("register account");
}

fn hold_account(store: &TestStore, vendor: &str, label: &str, now: u64, reset_at: Option<u64>) {
    hold_account_model(store, vendor, label, None, now, reset_at);
}

fn hold_account_model(
    store: &TestStore,
    vendor: &str,
    label: &str,
    model: Option<&str>,
    now: u64,
    reset_at: Option<u64>,
) {
    let key = wefton_usage::runtime_holds::HoldKey::of_seat(
        store,
        &SeatPool::new(vendor, Some(label), model, None),
    )
    .expect("pool key");
    let mut relay = relay();
    wefton_usage::runtime_holds::set(
        store,
        wefton_usage::runtime_holds::RuntimeHold {
            key,
            set_at: now,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota { reset_at },
            notice_sent: false,
        },
        "system",
        &mut relay,
    )
    .expect("set hold");
}

/// Codex draws every model from one account pot: a hold on `default`
/// of a Codex account means its account limit is used up, so every
/// model of it is refused and the next account takes the turn.
#[test]
fn failover_codex_default_hold_moves_named_model_to_next_account() {
    use wefton_sessions::runtime_account_failover::{FailoverError, admit_new_turn};

    let store = TestStore::default();
    let model = Some("named-model");
    register_account(&store, VENDOR, "primary", "login-primary", 0);
    register_account(&store, VENDOR, "secondary", "login-secondary", 1);
    hold_account(&store, VENDOR, "primary", 0, Some(8_000));
    hold_account_model(&store, VENDOR, "secondary", Some("other-model"), 0, None);
    let admit = |turn, now| {
        admit_new_turn(
            &store,
            &SeatPool::new(VENDOR, None, model, None),
            |label| Ok(SeatPool::new(VENDOR, Some(label), model, None)),
            turn,
            "human:test",
            now,
            &mut relay(),
            &held_registry(),
        )
    };
    // Primary's account hold refuses the named model too: secondary starts.
    assert_eq!(admit("turn-1", 1_000).unwrap().0.label, "secondary");

    hold_account_model(&store, VENDOR, "primary", model, 0, Some(5_000));
    hold_account_model(&store, VENDOR, "secondary", model, 0, Some(10_000));
    // Both models held, and primary's account hold outlasts its model
    // hold, so the earliest reset is the account's, not the model's.
    assert_eq!(
        admit("turn-2", 1_000).unwrap_err(),
        FailoverError::Exhausted {
            earliest_reset: Some(8_000)
        }
    );
    assert_eq!(
        admit("turn-3", 5_001).unwrap_err(),
        FailoverError::Exhausted {
            earliest_reset: Some(8_000)
        }
    );
    assert_eq!(admit("turn-4", 8_001).unwrap().0.label, "primary");
}

/// With several published pools (google.agy), a hold on one pool
/// leaves the other pool free, and an unscoped refusal pauses only
/// work whose model is unknown.
#[test]
fn failover_agy_pool_hold_leaves_other_pool_free() {
    use wefton_sessions::runtime_account_failover::{FailoverError, admit_new_turn};

    const AGY: &str = "google.agy";
    const GEMINI: &str = "gemini-4-neon";
    const CLAUDE: &str = "claude-opus-5-5";
    let store = TestStore::default();
    register_account(&store, AGY, "primary", "login-primary", 0);
    register_account(&store, AGY, "secondary", "login-secondary", 1);
    hold_account_model(&store, AGY, "primary", Some(GEMINI), 0, Some(8_000));
    hold_account_model(&store, AGY, "secondary", Some(CLAUDE), 0, None);
    let admit = |turn: &str, model: Option<&str>, now: u64| {
        admit_new_turn(
            &store,
            &SeatPool::new(AGY, None, model, None),
            |label| Ok(SeatPool::new(AGY, Some(label), model, None)),
            turn,
            "human:test",
            now,
            &mut relay(),
            &held_registry(),
        )
    };
    // Each account's other pool stays free: Gemini work starts on
    // secondary, Claude work on primary.
    assert_eq!(
        admit("turn-1", Some(GEMINI), 1_000).unwrap().0.label,
        "secondary"
    );
    assert_eq!(
        admit("turn-2", Some(CLAUDE), 1_000).unwrap().0.label,
        "primary"
    );

    // Both Gemini pools held: Gemini work waits for the earlier reset,
    // then starts on the freed account.
    hold_account_model(&store, AGY, "secondary", Some(GEMINI), 0, Some(5_000));
    assert_eq!(
        admit("turn-3", Some(GEMINI), 1_000).unwrap_err(),
        FailoverError::Exhausted {
            earliest_reset: Some(5_000)
        }
    );
    assert_eq!(
        admit("turn-4", Some(GEMINI), 5_001).unwrap().0.label,
        "secondary"
    );

    // An unscoped refusal pauses only work whose model is unknown.
    let store = TestStore::default();
    register_account(&store, AGY, "primary", "login-primary", 0);
    register_account(&store, AGY, "secondary", "login-secondary", 1);
    hold_account(&store, AGY, "primary", 0, Some(8_000));
    let admit = |turn: &str, model: Option<&str>, now: u64| {
        admit_new_turn(
            &store,
            &SeatPool::new(AGY, None, model, None),
            |label| Ok(SeatPool::new(AGY, Some(label), model, None)),
            turn,
            "human:test",
            now,
            &mut relay(),
            &held_registry(),
        )
    };
    assert_eq!(
        admit("turn-5", Some(GEMINI), 1_000).unwrap().0.label,
        "primary"
    );
    assert_eq!(admit("turn-6", None, 1_000).unwrap().0.label, "secondary");
}

fn admit(
    store: &TestStore,
    vendor: &str,
    turn: &str,
    now: u64,
) -> Result<
    wefton_usage::vendor_accounts::VendorAccount,
    wefton_sessions::runtime_account_failover::FailoverError,
> {
    let mut relay = relay();
    wefton_sessions::runtime_account_failover::admit_new_turn(
        store,
        &SeatPool::new(vendor, None, None, None),
        |label| Ok(SeatPool::new(vendor, Some(label), None, None)),
        turn,
        "human:test",
        now,
        &mut relay,
        &held_registry(),
    )
    .map(|(account, _)| account)
}

fn rig_register(rig: &crate::r8_run_host::Rig, vendor: &str, label: &str, login: &str, order: u64) {
    let account = wefton_usage::vendor_accounts::VendorAccount {
        vendor: vendor.into(),
        label: label.into(),
        login_ref: login.into(),
        order,
    };
    wefton_usage::vendor_accounts::register(&rig.state.global, &account, &mut || Ok(()))
        .expect("register account");
}

fn rig_hold(rig: &crate::r8_run_host::Rig, vendor: &str, label: &str, reset_at: Option<u64>) {
    let key = wefton_usage::runtime_holds::HoldKey::of_seat(
        &rig.state.global,
        &SeatPool::new(vendor, Some(label), None, None),
    )
    .expect("pool key");
    wefton_usage::runtime_holds::set(
        &rig.state.global,
        wefton_usage::runtime_holds::RuntimeHold {
            key,
            set_at: 0,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota { reset_at },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .expect("set hold");
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

fn assert_failover_write_prevents_launch(collection: &str) {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));
    rig.state.global.fail_insert_once(collection);

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(rig.opened_requests().is_empty(), "{outcome:?}");
    assert_eq!(outcome.unwrap_err().code, ErrorCode::IoError);
    for name in [
        wefton_sessions::runtime_account_failover::SELECTION_COLLECTION,
        wefton_sessions::runtime_account_failover::AUDIT_COLLECTION,
    ] {
        assert!(rig.state.global.list(name, &|_| true).unwrap().is_empty());
    }

    let retry = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(retry.is_ok(), "{retry:?}");
    assert_eq!(
        rig.opened_requests()[0].account_login_ref.as_deref(),
        Some("login-ref-2")
    );
    assert_eq!(
        rig.state
            .global
            .list(
                wefton_sessions::runtime_account_failover::AUDIT_COLLECTION,
                &|_| true
            )
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn failover_selection_write_failure_prevents_launch() {
    assert_failover_write_prevents_launch(
        wefton_sessions::runtime_account_failover::SELECTION_COLLECTION,
    );
}

#[test]
fn failover_audit_write_failure_prevents_launch() {
    assert_failover_write_prevents_launch(
        wefton_sessions::runtime_account_failover::AUDIT_COLLECTION,
    );
}

/// Acceptance 1: with account 1 at cap, the next turn runs on account 2
/// through the production entry, the audit record names both accounts, and
/// the login handed to dispatch is account 2's own login.
#[test]
fn sr_wf_failover_production_entry_moves_to_next_account_with_audit() {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");

    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(
        opened[0].account_login_ref.as_deref(),
        Some("login-ref-2"),
        "dispatch must use the selected account's own login"
    );

    let rows = rig
        .state
        .global
        .list(
            wefton_sessions::runtime_account_failover::AUDIT_COLLECTION,
            &|_| true,
        )
        .expect("list audit");
    assert_eq!(rows.len(), 1, "one audit record per move-over");
    let text = format!("{:?}", rows[0].fields);
    assert!(text.contains("acct-1"), "audit names from account");
    assert!(text.contains("acct-2"), "audit names to account");
    assert!(!text.contains("login-ref-1"), "no credentials in audit");
    assert!(!text.contains("login-ref-2"), "no credentials in audit");
}

/// Acceptance 2: with every account at cap, no turn starts and exactly one
/// durable leader notice names the earliest reset; the durable notice row
/// confirms delivery.
#[test]
fn sr_wf_failover_production_entry_all_at_cap_names_earliest_reset_once() {
    let rig = crate::r8_run_host::rig();
    rig.set_leader(Some("leader-1".into()));
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));
    rig_hold(&rig, VENDOR, "acct-2", Some(7_000));

    let error = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("an exhausted pool must start nothing");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("runtime_accounts_exhausted"));
    assert_eq!(
        error.details.get("earliest_reset_ms"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(7_000)
        )),
        "notice names the earliest reset"
    );
    let message =
        wefton_sessions::runtime_account_failover::exhaustion_message(VENDOR, Some(7_000));
    assert!(message.contains("7000"), "notice names earliest reset");
    assert!(message.contains("最早"), "notice has zh-TW text");
    assert!(
        message.contains("runtime_accounts_exhausted"),
        "stable reason code"
    );
    assert!(!message.contains("login-ref"), "no credentials in notice");
    assert!(
        rig.opened_requests().is_empty(),
        "no runtime launch when all accounts are at cap"
    );

    let notices = rig
        .state
        .global
        .list(
            wefton_sessions::runtime_account_failover::NOTICES_COLLECTION,
            &|_| true,
        )
        .expect("list notices");
    assert_eq!(notices.len(), 1, "exactly one notice row");
    assert_eq!(
        notices[0].fields.get("notice_sent"),
        Some(&JsonValue::Bool(true)),
        "production entry confirms the durable delivery"
    );

    // The notice is a durable leader envelope on the product message path.
    let envelopes = rig.sent_envelopes();
    assert_eq!(envelopes.len(), 1, "exactly one leader notice");
    let notice = &envelopes[0];
    assert_eq!(notice.to, "leader-1", "notice goes to the leader");
    assert_eq!(
        notice.idempotency_key,
        wefton_sessions::runtime_account_failover::exhaustion_notice_key(VENDOR, Some(7_000)),
        "episode-stable idempotency key"
    );
    assert_eq!(
        notice.body.get("kind"),
        Some(&JsonValue::String("accounts_exhausted".into())),
        "notice kind"
    );
    assert_eq!(
        notice.body.get("earliest_reset_ms"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(7_000))),
        "notice names the earliest reset"
    );
    let text = match notice.body.get("text") {
        Some(JsonValue::String(text)) => text,
        _ => panic!("notice carries its bilingual text"),
    };
    assert!(text.contains("7000"), "notice names earliest reset");
    assert!(text.contains("最早"), "notice has zh-TW text");
    assert!(
        text.contains("runtime_accounts_exhausted"),
        "stable reason code"
    );
    assert!(!text.contains("login-ref"), "no credentials in notice");

    // A second exhausted turn redelivers nothing: the row still exists once
    // and the leader still holds exactly one notice.
    let second = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("still exhausted");
    assert_eq!(reason(&second), Some("runtime_accounts_exhausted"));
    let notices = rig
        .state
        .global
        .list(
            wefton_sessions::runtime_account_failover::NOTICES_COLLECTION,
            &|_| true,
        )
        .expect("list notices");
    assert_eq!(notices.len(), 1, "exactly one notice row after retry");
    assert_eq!(
        rig.sent_envelopes().len(),
        1,
        "exactly one leader notice after retry"
    );
}

/// Acceptance 3: after account 1 resets, the next new turn uses it again.
#[test]
fn sr_wf_failover_production_entry_reuses_first_account_after_reset() {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(5_000));

    let first = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(first.is_ok(), "first turn refused: {first:?}");
    assert_eq!(rig.opened_requests().len(), 1);
    assert_eq!(
        rig.opened_requests()[0].account_login_ref.as_deref(),
        Some("login-ref-2"),
        "held account 1 is skipped"
    );

    rig.requeue_fixture_message();
    rig.advance_clock_ms(6_000);
    let second = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(second.is_ok(), "second turn refused: {second:?}");
    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 2, "a reset account takes a second turn");
    assert_eq!(
        opened[1].account_login_ref.as_deref(),
        Some("login-ref-1"),
        "first account reused after its reset"
    );
}

/// Acceptance 4: a running turn keeps its account when that account hits cap
/// mid-turn, and moves never cross vendors.
#[test]
fn sr_wf_failover_production_entry_running_turn_never_moved_and_same_vendor_only() {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_register(&rig, "vendor-b", "other-1", "login-ref-b1", 0);

    let running = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(running.is_ok(), "running turn refused: {running:?}");
    assert_eq!(
        rig.opened_requests()[0].account_login_ref.as_deref(),
        Some("login-ref-1"),
        "login used in place"
    );

    // Account 1 hits cap mid-turn; the running turn keeps its pinned account.
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));
    rig.requeue_fixture_message();
    let next = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(next.is_ok(), "next turn refused: {next:?}");
    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 2);
    assert_eq!(
        opened[1].account_login_ref.as_deref(),
        Some("login-ref-2"),
        "only the new turn moves, to the next same-vendor account"
    );

    let selections = rig
        .state
        .global
        .list(
            wefton_sessions::runtime_account_failover::SELECTION_COLLECTION,
            &|_| true,
        )
        .expect("list selections");
    assert_eq!(selections.len(), 2, "one pinned selection per turn");
    let mut labels: Vec<String> = selections
        .iter()
        .map(|row| match row.fields.get("account_label") {
            Some(JsonValue::String(label)) => label.clone(),
            _ => panic!("selection names its account label"),
        })
        .collect();
    labels.sort();
    assert_eq!(
        labels,
        vec!["acct-1".to_string(), "acct-2".to_string()],
        "the running turn kept acct-1 while the new turn took acct-2; vendor-b never picked"
    );
}

/// Holds never cross account or vendor boundaries, even when `#` in
/// names would collide under a raw `vendor#label` join: a hold on vendor
/// `openai.codex#x` account `y` (raw pool `openai.codex#x#y`) must not block
/// vendor `openai.codex` account `x#y` (same raw pool, distinct escaped pool).
#[test]
fn sr_wf_failover_production_entry_hash_names_do_not_share_holds() {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "x#y", "login-ref-xy", 0);
    rig_register(&rig, "openai.codex#x", "y", "login-ref-other", 0);
    rig_hold(&rig, "openai.codex#x", "y", Some(9_000));

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");
    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(
        opened[0].account_login_ref.as_deref(),
        Some("login-ref-xy"),
        "the other vendor's hold must not block this account"
    );
}

/// A hold row written before pool escaping (raw `vendor#label` pool) is
/// still honored after the fix, and is migrated forward under the escaped key.
#[test]
fn sr_wf_failover_production_entry_legacy_hold_migrated_forward() {
    let rig = crate::r8_run_host::rig();
    rig_register(&rig, VENDOR, "ac#1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    // Raw pre-escape pool, written exactly as the old code wrote it.
    let legacy = wefton_usage::runtime_holds::HoldKey::new("openai.codex#ac#1", "default")
        .expect("legacy pool key");
    wefton_usage::runtime_holds::set(
        &rig.state.global,
        wefton_usage::runtime_holds::RuntimeHold {
            key: legacy,
            set_at: 0,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota {
                reset_at: Some(9_000),
            },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .expect("set legacy hold");

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");
    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(
        opened[0].account_login_ref.as_deref(),
        Some("login-ref-2"),
        "the legacy hold must still move the turn over"
    );

    // The hold was migrated forward under the escaped key.
    let migrated = wefton_usage::runtime_holds::HoldKey::new("openai.codex#ac%231", "default")
        .expect("escaped pool key");
    let hold = wefton_usage::runtime_holds::load(&rig.state.global, &migrated, 0, &mut || Ok(()))
        .expect("load migrated hold");
    assert!(
        hold.is_some(),
        "legacy hold must be migrated under the escaped key"
    );
}

/// Fail-closed: a pool that cannot be read (here, over the 16-account cap)
/// fails the turn instead of falling through to legacy admission.
#[test]
fn sr_wf_failover_production_entry_over_limit_pool_fails_closed() {
    let rig = crate::r8_run_host::rig();
    for index in 0..17 {
        rig_register(
            &rig,
            VENDOR,
            &format!("acct-{index:02}"),
            &format!("login-ref-{index:02}"),
            index as u64,
        );
    }

    let error = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("an over-limit pool must fail the turn");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason(&error), Some("vendor_account_pool_over_cap"));
    assert!(
        rig.opened_requests().is_empty(),
        "no legacy launch on an unreadable pool"
    );
}

/// The exhaustion notice protocol: the episode row is claimed exactly once
/// however many exhausted turns claim it, and the delivery confirmation is
/// won exactly once. Delivery itself is a durable envelope whose episode key
/// deduplicates a resend after a crash (see the production-entry crash test
/// below).
#[test]
fn sr_wf_failover_exhaustion_notice_claimed_once_per_episode() {
    use wefton_sessions::runtime_account_failover::{
        FailoverError, NOTICES_COLLECTION, confirm_notice_delivery,
    };
    let store = TestStore::default();
    register_account(&store, "vendor-a", "acct-1", "login-ref-1", 0);
    register_account(&store, "vendor-a", "acct-2", "login-ref-2", 1);
    hold_account(&store, "vendor-a", "acct-1", 2_000, Some(9_000));
    hold_account(&store, "vendor-a", "acct-2", 2_000, Some(7_000));

    let first = admit(&store, "vendor-a", "turn-1", 2_000).expect_err("must exhaust");
    match first {
        FailoverError::Exhausted { earliest_reset } => {
            assert_eq!(earliest_reset, Some(7_000))
        }
        other => panic!("unexpected {other:?}"),
    }
    let rows = store
        .list(NOTICES_COLLECTION, &|_| true)
        .expect("list notices");
    assert_eq!(rows.len(), 1, "exactly one notice row");

    let second = admit(&store, "vendor-a", "turn-2", 2_000).expect_err("must exhaust");
    match second {
        FailoverError::Exhausted { earliest_reset } => {
            assert_eq!(earliest_reset, Some(7_000), "same episode")
        }
        other => panic!("unexpected {other:?}"),
    }

    let mut relay = relay();
    assert!(
        confirm_notice_delivery(&store, "vendor-a", Some(7_000), &mut relay).expect("confirm"),
        "confirmation wins once"
    );
    assert!(
        !confirm_notice_delivery(&store, "vendor-a", Some(7_000), &mut relay).expect("confirm"),
        "a second confirmation loses the race"
    );
    let rows = store
        .list(NOTICES_COLLECTION, &|_| true)
        .expect("list notices");
    assert_eq!(rows.len(), 1, "exactly one notice row after retry");
}

/// A crash after the first send but before its confirmation (the durable
/// row exists, unconfirmed) still delivers exactly once through the
/// production entry: the next exhausted turn resends with the same
/// idempotency key, the message layer deduplicates it, and the confirmation
/// completes. Still one row, still exhausted, still one leader notice.
#[test]
fn sr_wf_failover_production_entry_exhaustion_notice_sent_once_across_crash_before_confirm() {
    use wefton_sessions::runtime_account_failover::NOTICES_COLLECTION;
    let rig = crate::r8_run_host::rig();
    rig.set_leader(Some("leader-1".into()));
    rig_register(&rig, VENDOR, "acct-1", "login-ref-1", 0);
    rig_register(&rig, VENDOR, "acct-2", "login-ref-2", 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));
    rig_hold(&rig, VENDOR, "acct-2", Some(7_000));

    let first = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("an exhausted pool must start nothing");
    assert_eq!(reason(&first), Some("runtime_accounts_exhausted"));
    assert_eq!(
        rig.sent_envelopes().len(),
        1,
        "first exhausted turn sends the notice"
    );

    // Model the crash: the first turn sent the notice, then crashed before
    // confirming, leaving the durable row unconfirmed.
    let rows = rig
        .state
        .global
        .list(NOTICES_COLLECTION, &|_| true)
        .expect("list notices");
    assert_eq!(rows.len(), 1, "exactly one notice row");
    rig.state
        .global
        .update(
            NOTICES_COLLECTION,
            &rows[0].id,
            Some(rows[0].version),
            &mut |row| {
                row.fields
                    .insert("notice_sent".into(), JsonValue::Bool(false));
                Ok(None)
            },
        )
        .expect("model crash before confirmation");

    let second = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("still exhausted");
    assert_eq!(reason(&second), Some("runtime_accounts_exhausted"));
    let envelopes = rig.sent_envelopes();
    assert_eq!(
        envelopes.len(),
        1,
        "the crash resend deduplicates to one leader notice"
    );
    assert_eq!(
        envelopes[0].idempotency_key,
        wefton_sessions::runtime_account_failover::exhaustion_notice_key(VENDOR, Some(7_000)),
        "resend reuses the episode key"
    );
    let rows = rig
        .state
        .global
        .list(NOTICES_COLLECTION, &|_| true)
        .expect("list notices");
    assert_eq!(rows.len(), 1, "exactly one notice row after retry");
    assert_eq!(
        rows[0].fields.get("notice_sent"),
        Some(&JsonValue::Bool(true)),
        "the retry completes the confirmation"
    );
    assert!(
        rig.opened_requests().is_empty(),
        "no runtime launch while exhausted"
    );
}

// --- The selected account login reaches a genuine production spawn ---
//
// The rig below seats a production one-shot transport behind the recording
// facade, so `run_host` drives the genuine open/stash/spawn path. The only
// fixture left is the process boundary itself: `RecordingSpawn` captures the
// exact environment the OS would receive and replays canned turn output, the
// same boundary the transports crate's own tests use. No process is spawned,
// so this runs natively on Linux and Windows.

use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};

struct RecordingSpawn {
    stdout: String,
    stderr: String,
    exit: i32,
    envs: Mutex<Vec<BTreeMap<String, String>>>,
}

fn unused_process() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused process operation".into(),
        details: BTreeMap::new(),
    }
}

/// Supervision evidence the production one-shot accept gate confirms: a
/// verified Windows Job tree for the rig project, emulated here so the
/// guarded production send path completes on any host.
fn accepted_tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: "req-1".into(),
        scope: PlatformScope {
            os: "windows".into(),
            user_identity: "fixture".into(),
            data_dir_identity: "fixture".into(),
            project_id: Some("p1".into()),
        },
        reason_code: String::new(),
        tree_id: "tree-1".into(),
        work_identity_ref: String::new(),
        owner_epoch: 1,
        boot_identity: String::new(),
        root_pid: 4242,
        root_start_identity: "start-1".into(),
        supervision_ref: String::new(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

impl ProcessPort for RecordingSpawn {
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.envs.lock().unwrap().push(request.environment.clone());
        Ok(ChildHandle {
            tree: accepted_tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(self.stdout.clone())),
            stderr: Box::new(std::io::Cursor::new(self.stderr.clone())),
        })
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused_process())
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unused_process())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unused_process())
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(self.exit),
            signal: None,
        }))
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(self.exit),
            signal: None,
            pending_operation_id: None,
        })
    }
}

fn spawn_manifest() -> JsonValue {
    let strings = |values: &[&str]| {
        JsonValue::Array(
            values
                .iter()
                .map(|value| JsonValue::String((*value).into()))
                .collect(),
        )
    };
    let args = [
        "-p",
        "--mode",
        "json",
        "--provider",
        "__API_PROVIDER__",
        "--tools",
        "tools",
        "--no-session",
        "--no-context-files",
        "--extension",
        "/opt/mesh-core/mesh-extension/index.ts",
        "--skill",
        "/opt/mesh-core/mesh-skills/mesh-reviewer",
        "--skill",
        "/opt/mesh-core/mesh-skills/mesh-teammate",
        "{prompt}",
    ];
    let mut continuity = args.to_vec();
    continuity.retain(|arg| *arg != "--no-session" && *arg != "{prompt}");
    continuity.extend([
        "--session-dir",
        "{state_dir}",
        "--session-id",
        "{session_id}",
        "{prompt}",
    ]);
    JsonValue::Object(BTreeMap::from([
        ("driver".into(), JsonValue::String("structured-cli".into())),
        ("executable".into(), JsonValue::String("pi".into())),
        ("args".into(), strings(&args)),
        (
            "continuity".into(),
            JsonValue::Object(BTreeMap::from([("args".into(), strings(&continuity))])),
        ),
        (
            "output".into(),
            JsonValue::Object(BTreeMap::from([(
                "format".into(),
                JsonValue::String("events".into()),
            )])),
        ),
        ("model_flag".into(), JsonValue::String("--model".into())),
        ("effort_flag".into(), JsonValue::String("--thinking".into())),
    ]))
}

fn spawn_options() -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: Some("m1".into()),
        effort: Some("high".into()),
        options: BTreeMap::new(),
        placeholders: BTreeMap::from([
            ("__API_PROVIDER__".into(), "openrouter".into()),
            ("{state_dir}".into(), "/state".into()),
            ("{session_id}".into(), "session-1".into()),
        ]),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn spawn_output() -> String {
    "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":12,\"output\":5},\"content\":[{\"type\":\"text\",\"text\":\"answer\"}]}}\n{\"type\":\"agent_settled\"}\n".into()
}

#[test]
fn rootfail_vendor_sign_in_fixtures_reach_run_host() {
    use crate::r8_run_host::{rig_with_oneshot, run_rows, step_request, text_field};
    use wefton_transports::session_oneshot::manifest_transport;
    let fixtures = [
        (
            spawn_manifest(),
            include_str!("../../../transports/tests/it/fixtures/rt20/no-api-key.txt"),
            "",
        ),
        (
            manifest_transport("xai.grok").unwrap(),
            include_str!("../../../transports/tests/it/fixtures/rt22/not_logged_in.jsonl"),
            "",
        ),
        (
            manifest_transport("meta.muse").unwrap(),
            "",
            include_str!("../../../transports/tests/it/fixtures/rt24/muse_exec_no_login.txt"),
        ),
    ];
    for (manifest, stdout, stderr) in fixtures {
        let port = Arc::new(RecordingSpawn {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit: 1,
            envs: Mutex::new(Vec::new()),
        });
        let adapter = open_one_shot_transport(port, Default::default(), manifest, spawn_options())
            .unwrap()
            .with_verified_windows_argv();
        let rig = rig_with_oneshot(Arc::new(adapter));
        rig.set_sender("human:test");
        let result = rig.session.run_host(&step_request("human:test"));
        assert!(result.is_err(), "{result:?}");
        if stderr.contains("/synth/config/muse/") {
            let notices = rig.sent_envelopes();
            let Some(JsonValue::String(notices)) = notices[0].body.get("text") else {
                panic!("the leader's notice must have text");
            };
            assert!(notices.contains("muse login"), "{notices}");
            assert!(!notices.contains("/synth/config/muse/"), "{notices}");
        }
        assert_eq!(
            text_field(&run_rows(&rig)["native-rpc"], "failure_class"),
            "auth_failed"
        );
        assert!(
            wefton_usage::runtime_holds::peek_all(&rig.state.global, 0)
                .unwrap()
                .is_empty()
        );
    }
}

fn login_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("fixture login dir");
    dir
}

/// Account 1 is held and account 2 is selected, so the move-over launches
/// through a production one-shot transport: the genuine per-turn spawn runs
/// with account 2's own login home, overriding the ambient login.
#[test]
fn sr_wf_failover_production_entry_selected_login_reaches_real_spawn() {
    let dir1 = login_dir("srwf-p4-acct1");
    let dir2 = login_dir("srwf-p4-acct2");
    let port = Arc::new(RecordingSpawn {
        stdout: spawn_output(),
        stderr: String::new(),
        exit: 0,
        envs: Mutex::new(Vec::new()),
    });
    let parent = BTreeMap::from([("HOME".to_string(), "C:\\ambient-login".to_string())]);
    let transport =
        open_one_shot_transport(port.clone(), parent, spawn_manifest(), spawn_options())
            .expect("one-shot transport")
            .with_verified_windows_argv();
    let rig = crate::r8_run_host::rig_with_oneshot(Arc::new(transport));
    rig_register(&rig, VENDOR, "acct-1", &dir1.to_string_lossy(), 0);
    rig_register(&rig, VENDOR, "acct-2", &dir2.to_string_lossy(), 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");

    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    let want = dir2.to_string_lossy().into_owned();
    assert_eq!(
        opened[0].account_login_ref.as_deref(),
        Some(want.as_str()),
        "dispatch hands over the selected account login"
    );

    let envs = port.envs.lock().unwrap();
    assert_eq!(envs.len(), 1, "one genuine spawn per turn");
    assert_eq!(
        envs[0].get("HOME"),
        Some(&want),
        "spawn runs with the selected login home"
    );
    assert_eq!(
        envs[0].get("CODEX_HOME"),
        Some(&dir2.join(".codex").to_string_lossy().into_owned()),
        "spawn runs with the selected codex login"
    );
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

/// An unknown selected-account login refuses the move-over turn through
/// the production entry with a stable reason instead of launching on the
/// ambient login.
#[test]
fn sr_wf_failover_production_entry_unknown_selected_login_refuses_turn() {
    let dir1 = login_dir("srwf-p4-known");
    let missing = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-srwf-p4-missing",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&missing);
    let port = Arc::new(RecordingSpawn {
        stdout: spawn_output(),
        stderr: String::new(),
        exit: 0,
        envs: Mutex::new(Vec::new()),
    });
    let transport = open_one_shot_transport(
        port.clone(),
        BTreeMap::new(),
        spawn_manifest(),
        spawn_options(),
    )
    .expect("one-shot transport")
    .with_verified_windows_argv();
    let rig = crate::r8_run_host::rig_with_oneshot(Arc::new(transport));
    rig_register(&rig, VENDOR, "acct-1", &dir1.to_string_lossy(), 0);
    rig_register(&rig, VENDOR, "acct-2", &missing.to_string_lossy(), 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));

    let error = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("an unknown selected login must refuse the turn");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        reason(&error),
        Some("runtime_account_login_unknown"),
        "stable refusal reason"
    );
    assert!(
        port.envs.lock().unwrap().is_empty(),
        "refused before any spawn"
    );
    std::fs::remove_dir_all(&dir1).unwrap();
}

/// The retained launch path used by `wefton session run --once` runs the
/// move-over turn with the selected account's own login. Account 1 is held
/// and account 2 is selected, so the retained binding must carry account 2's
/// login reference and the genuine per-turn spawn must run with account 2's
/// login home (HOME and CODEX_HOME), never account 1's.
#[test]
fn sr_wf_failover_production_entry_retained_login_reaches_real_spawn() {
    let dir1 = login_dir("srwf-r5-acct1");
    let dir2 = login_dir("srwf-r5-acct2");
    let port = Arc::new(RecordingSpawn {
        stdout: spawn_output(),
        stderr: String::new(),
        exit: 0,
        envs: Mutex::new(Vec::new()),
    });
    let parent = BTreeMap::from([("HOME".to_string(), "C:\\ambient-login".to_string())]);
    let transport =
        open_one_shot_transport(port.clone(), parent, spawn_manifest(), spawn_options())
            .expect("one-shot transport")
            .with_verified_windows_argv();
    let rig = crate::r8_run_host::rig_with_retained_oneshot(Arc::new(transport));
    rig_register(&rig, VENDOR, "acct-1", &dir1.to_string_lossy(), 0);
    rig_register(&rig, VENDOR, "acct-2", &dir2.to_string_lossy(), 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));

    let outcome = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");

    let opened = rig.opened_requests();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    let want = dir2.to_string_lossy().into_owned();
    let held = dir1.to_string_lossy().into_owned();
    assert_eq!(
        opened[0].account_login_ref.as_deref(),
        Some(want.as_str()),
        "dispatch hands over the selected account login"
    );
    assert!(
        opened[0].retained_backend.is_some(),
        "the once entry takes the retained launch path"
    );

    let binds = rig.retained_binds();
    assert_eq!(binds.len(), 1, "one retained bind per turn");
    assert_eq!(
        binds[0].account_login_ref.as_deref(),
        Some(want.as_str()),
        "the retained binding carries the selected account login"
    );
    let spawns = rig.retained_spawns();
    assert_eq!(spawns.len(), 1, "one retained spawn per turn");
    assert_eq!(
        spawns[0].account_login_ref.as_deref(),
        Some(want.as_str()),
        "the retained container launches for the selected account login"
    );

    let envs = port.envs.lock().unwrap();
    assert_eq!(envs.len(), 1, "one genuine spawn per turn");
    assert_eq!(
        envs[0].get("HOME"),
        Some(&want),
        "spawn runs with the selected login home"
    );
    assert_eq!(
        envs[0].get("CODEX_HOME"),
        Some(&dir2.join(".codex").to_string_lossy().into_owned()),
        "spawn runs with the selected codex login"
    );
    assert_ne!(
        envs[0].get("HOME"),
        Some(&held),
        "spawn must not see the held account login"
    );
    assert_ne!(
        envs[0].get("CODEX_HOME"),
        Some(&dir1.join(".codex").to_string_lossy().into_owned()),
        "spawn must not see the held codex login"
    );
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

/// An unknown selected-account login refuses the retained move-over turn
/// through the production entry with a stable reason before any retained
/// bind or spawn and before any CLI spawn.
#[test]
fn sr_wf_failover_production_entry_retained_unknown_login_refused_before_spawn() {
    let dir1 = login_dir("srwf-r5-known");
    let missing = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-srwf-r5-missing",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&missing);
    let port = Arc::new(RecordingSpawn {
        stdout: spawn_output(),
        stderr: String::new(),
        exit: 0,
        envs: Mutex::new(Vec::new()),
    });
    let transport = open_one_shot_transport(
        port.clone(),
        BTreeMap::new(),
        spawn_manifest(),
        spawn_options(),
    )
    .expect("one-shot transport")
    .with_verified_windows_argv();
    let rig = crate::r8_run_host::rig_with_retained_oneshot(Arc::new(transport));
    rig_register(&rig, VENDOR, "acct-1", &dir1.to_string_lossy(), 0);
    rig_register(&rig, VENDOR, "acct-2", &missing.to_string_lossy(), 1);
    rig_hold(&rig, VENDOR, "acct-1", Some(9_000));

    let error = rig
        .session
        .run_host(&crate::r8_run_host::step_request("human:test"))
        .expect_err("an unknown selected login must refuse the turn");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        reason(&error),
        Some("runtime_account_login_unknown"),
        "stable refusal reason"
    );
    assert!(
        rig.retained_binds().is_empty(),
        "refused before any retained bind"
    );
    assert!(
        rig.retained_spawns().is_empty(),
        "refused before any retained spawn"
    );
    assert!(
        port.envs.lock().unwrap().is_empty(),
        "refused before any CLI spawn"
    );
    std::fs::remove_dir_all(&dir1).unwrap();
}
