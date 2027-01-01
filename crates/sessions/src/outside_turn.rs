//! The gate for a model turn that is not part of an agent session (today: the
//! second reading of scanned pages during `library index`). It asks what a
//! session turn asks, in the same order: which account, is it paused, does the
//! project's budget and quota allow it. Every send is counted, and a quota or
//! rate-limit answer records the same pause a session turn would record.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wefton_contracts::model_ids::SeatPool;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_contracts::turn_contract::{TurnResult, TurnStatus};
use wefton_contracts::vendor_fault::VendorFault;
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::launch_judge::{
    OUTSIDE_TURN_REPORTS, outside_report_id, outside_seat_pool,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::runtime_failure::{FailureClass, turn_failure};
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
use wefton_state_ports::store::project_lock::ProjectLock;
use wefton_state_ports::store::{InsertRecord, StatePorts};

use crate::session_command::admit_without_session;
use crate::turn_admission::{
    AdmittedTurn, TurnAdmission as _, TurnAdmissionKey, TurnAdmissionOutcome, UsageTurnAdmission,
};

/// Agent name under which such turns are counted.
pub const OUTSIDE_AGENT: &str = "library-index";

/// Who sends, and for which project. Without a project there is no budget to
/// count against; the pause check and the audit record still apply.
pub struct OutsideGate {
    pub services: Arc<ServiceHandles>,
    pub state: Arc<dyn StatePorts>,
    pub clock: Arc<dyn ClockPort>,
    pub data_dir: PathBuf,
    pub scope: PlatformScope,
    pub project: Option<String>,
    pub actor: String,
}

/// One admitted send. Give it back to [`OutsideGate::settle`].
#[derive(Debug)]
pub struct Permit {
    /// Sign-in folder of the chosen account, when the runtime has a pool.
    pub login_dir: Option<PathBuf>,
    pool: SeatPool,
    turn: String,
    charge: Option<(AdmittedTurn, WorkIdentity)>,
}

fn refusal(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

fn new_id(kind: &str) -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id(kind)?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_string())
}

impl OutsideGate {
    fn now_ms(&self) -> u64 {
        self.clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn with_relay<T>(
        &self,
        f: impl FnOnce(&mut dyn FnMut() -> Result<(), WeftonError>) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let barrier = self.data_dir.join("locks/audit-obligations.lock");
        let elapsed = self.clock.elapsed_origin();
        let held = wefton_foundation::redact::held_value_registry();
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 64,
            max_steps: 512,
            max_elapsed: Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        f(&mut || {
            relay_audit_obligations(
                self.state.as_ref(),
                &barrier,
                None,
                &held,
                &mut budget,
                elapsed.as_ref(),
            )
        })
    }

    /// Pick an account that can send using that account's last turn report.
    fn account(
        &self,
        seat: &SeatPool,
        turn: &str,
    ) -> Result<(SeatPool, Option<PathBuf>), WeftonError> {
        use crate::runtime_account_failover::{FailoverError, admit_new_turn, exhaustion_error};
        let now = self.now_ms();
        let held = wefton_foundation::redact::held_value_registry();
        let store = self.state.store();
        let runtime = seat.runtime();
        self.with_relay(|relay| {
            match admit_new_turn(
                self.state.store(),
                seat,
                |label| outside_seat_pool(store, runtime, Some(label)),
                turn,
                &self.actor,
                now,
                relay,
                &held,
            ) {
                Ok((account, pool)) => {
                    let dir = wefton_execution_ports::account_login::resolve_account_login_dir(
                        &Some(account.login_ref),
                    )?;
                    Ok((pool, dir))
                }
                Err(FailoverError::NoPool) => {
                    crate::runtime_pool_holds::admit(self.state.store(), seat, now, relay)?;
                    Ok((seat.clone(), None))
                }
                Err(FailoverError::Exhausted { earliest_reset }) => {
                    Err(exhaustion_error(runtime, earliest_reset))
                }
                Err(FailoverError::Store(error)) => Err(error),
            }
        })
    }

    /// Reserve one turn in the project's budget, through the same admission a
    /// session turn uses.
    fn charge(
        &self,
        project: &str,
        pool: &SeatPool,
        turn: &str,
    ) -> Result<(AdmittedTurn, WorkIdentity), WeftonError> {
        let vendor = pool.runtime();
        let mut scope = self.scope.clone();
        scope.project_id = Some(project.into());
        let message = new_id("msg")?;
        let mut work = WorkIdentity {
            interface_revision: wefton_contracts::platform_records::interface_revision(),
            schema_version: wefton_contracts::platform_records::schema_version(),
            request_id: new_id("request")?,
            scope,
            reason_code: "library_reading".into(),
            project_id: project.into(),
            agent_id: OUTSIDE_AGENT.into(),
            run_id: turn.into(),
            session_id: turn.into(),
            turn_id: Some(turn.into()),
            attempt_id: new_id("attempt")?,
            request_message_ids: vec![message.clone()],
            task_ids: vec![],
            runtime_id: vendor.into(),
            mode: "one_shot".into(),
            context_identity_ref: "none".into(),
            owner_epoch: 0,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let store = self.state.project_store(project)?;
        work.owner_epoch = crate::sessions::recovery_identity::current_epoch(store, &work)?;
        let key = TurnAdmissionKey {
            project_id: project.into(),
            runtime_plugin_id: vendor.into(),
            agent_id: OUTSIDE_AGENT.into(),
            actor: self.actor.clone(),
            model: None,
            attempt: 1,
            ignore_quota: false,
        };
        let lock = ProjectLock::acquire(self.state.store(), project)?;
        let admitted = admit_without_session(&self.admission(), &key, pool, &work, &lock);
        lock.release()?;
        match admitted? {
            TurnAdmissionOutcome::Admitted(admitted) => Ok((admitted, work)),
            TurnAdmissionOutcome::QuotaHeld(hold) => {
                Err(crate::session_command::with_ledger_details(
                    refusal(
                        "turn_quota_held",
                        &format!("the quota of {vendor} is paused: {}", hold.hint),
                        &format!("{vendor} 的額度已暫停：{}", hold.hint),
                    ),
                    &hold,
                ))
            }
            TurnAdmissionOutcome::BudgetRefused(_) => Err(refusal(
                "turn_budget_exhausted",
                &format!("the project's turn budget for {vendor} is used up"),
                &format!("專案給 {vendor} 的輪次預算已用完"),
            )),
        }
    }

    fn admission(&self) -> UsageTurnAdmission {
        UsageTurnAdmission::new(self.services.clone(), self.clock.clone())
    }

    /// Ask before one send. An error means: do not send.
    pub fn admit(&self, vendor: &str) -> Result<Permit, WeftonError> {
        if let Some(pause) = wefton_state_ports::effects::current(self.state.root_store())? {
            return Err(pause.refusal());
        }
        let turn = new_id("turn")?;
        let seat = outside_seat_pool(self.state.store(), vendor, None)?;
        let (pool, login_dir) = self.account(&seat, &turn)?;
        let charge = match self.project.as_deref() {
            Some(project) => Some(self.charge(project, &pool, &turn)?),
            None => None,
        };
        Ok(Permit {
            login_dir,
            pool,
            turn,
            charge,
        })
    }

    fn resolve_attempt(&self, work: &WorkIdentity, not_sent: bool) -> Result<(), WeftonError> {
        let lock = ProjectLock::acquire(self.state.store(), &work.project_id)?;
        let store = self.state.project_store(&work.project_id)?;
        let written =
            wefton_usage::budget::prepare_attempt_resolution(&lock, store, work, not_sent)
                .and_then(|changes| {
                    if changes.is_empty() {
                        Ok(())
                    } else {
                        store.commit_batch(&changes).map(|_| ())
                    }
                });
        lock.release()?;
        written
    }

    /// The turn was admitted but never reached the runtime: give it back.
    pub fn not_sent(&self, permit: Permit) -> Result<(), WeftonError> {
        if let Some((admitted, work)) = permit.charge {
            self.admission().refund_start_failure(&admitted)?;
            self.resolve_attempt(&work, true)?;
        }
        Ok(())
    }

    /// Record what came back. `Ok(true)`: the answer says the quota or rate
    /// limit is reached, so the caller must stop sending.
    pub fn settle(
        &self,
        permit: Permit,
        result: &Result<TurnResult, WeftonError>,
    ) -> Result<bool, WeftonError> {
        let now = self.clock.now();
        let limited = match result {
            Ok(turn) if turn.ok && turn.status == TurnStatus::Completed => false,
            Ok(turn) => matches!(
                turn_failure(
                    &VendorFault::from_turn(turn),
                    &turn.quota_windows,
                    None,
                    turn.failure_retry_after_ms,
                    now,
                )
                .class,
                FailureClass::QuotaExhausted | FailureClass::RateLimited
            ),
            Err(error) => matches!(
                turn_failure(&VendorFault::from_error_record(error), &[], None, None, now).class,
                FailureClass::QuotaExhausted | FailureClass::RateLimited
            ),
        };
        let store = self.state.store();
        // The last report and its hold are published together. A retry of
        // the store command can stage the same observations again safely.
        let scope = self
            .data_dir
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| {
                refusal(
                    "outside_turn_scope_invalid",
                    "Outside turn scope is invalid",
                    "外部輪次範圍無效",
                )
            })?;
        self.with_relay(|relay| {
            relay()?;
            store.run_project_command(scope, false, None, &mut || {
                crate::runtime_pool_holds::record_turn(
                    store,
                    &permit.pool,
                    now,
                    &permit.turn,
                    result,
                    1,
                    60_000,
                    &mut || Ok(()),
                )?;
                self.record_report(&permit, result, now)
            })?;
            relay()
        })?;
        if let Some((_, work)) = &permit.charge {
            self.resolve_attempt(work, false)?;
        }
        self.audit(&permit.pool.hold_pool(), &permit.turn, limited)?;
        Ok(limited)
    }

    fn record_report(
        &self,
        permit: &Permit,
        result: &Result<TurnResult, WeftonError>,
        now: std::time::SystemTime,
    ) -> Result<(), WeftonError> {
        let store = self.state.store();
        let id = outside_report_id(&permit.pool);
        let at = crate::session_command::updated_at(now)?;
        let report = crate::runtime_pool_holds::reported_model(result)
            .map_or(JsonValue::Null, |model| JsonValue::String(model.into()));
        let fields = std::collections::BTreeMap::from([
            ("turnId".into(), JsonValue::String(permit.turn.clone())),
            ("at".into(), JsonValue::String(at.clone())),
            ("tokensModel".into(), report),
        ]);
        if let Some(previous) = store.get(OUTSIDE_TURN_REPORTS, &id)? {
            if matches!(previous.fields.get("at"), Some(JsonValue::String(prior)) if prior > &at) {
                return Ok(());
            }
            store.update(
                OUTSIDE_TURN_REPORTS,
                &id,
                Some(previous.version),
                &mut |row| {
                    row.fields = fields.clone();
                    Ok(None)
                },
            )?;
        } else {
            store.insert(OUTSIDE_TURN_REPORTS, &InsertRecord { id, fields })?;
        }
        Ok(())
    }

    fn audit(&self, pool: &str, turn: &str, limited: bool) -> Result<(), WeftonError> {
        let object = |pairs: &[(&str, &str)]| {
            JsonValue::Object(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), JsonValue::String((*v).to_owned())))
                    .collect(),
            )
        };
        let project = self.project.as_deref().unwrap_or("");
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &self.actor,
            "library.model_turn",
            &object(&[("projectId", project), ("turnId", turn)]),
            &JsonValue::Null,
            &object(&[
                ("pool", pool),
                ("limited", if limited { "yes" } else { "no" }),
            ]),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        self.state.audit().append(&event, &mut |_| {})?;
        Ok(())
    }
}
