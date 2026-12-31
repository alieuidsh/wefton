use wefton_contracts::model_ids::SeatPool;
mod construct;
mod defaults;
mod status;
pub use construct::bind as construct_with_authorization;
mod lift;
pub use lift::lift_pacing;
pub(crate) use lift::pacing_lifted;
mod quota;
pub(crate) use quota::extra_plan_allowed;
pub(crate) use quota::fallback::read_due;
pub use quota::fallback::wait_for_background_reads;
pub(crate) use quota::{configured_pace_hold, saved_window_hold};

#[derive(Debug, Clone, PartialEq)]
pub struct ReminderKindEntry {
    pub kind: String,
    pub thresholds: std::collections::BTreeMap<String, f64>,
}

pub fn reminder_kinds() -> Vec<crate::pacing_compose::ReminderKindEntry> {
    let slow = std::collections::BTreeMap::from([
        (
            "near_reset_hours".to_owned(),
            wefton_usage_rules::pacing_slow::near_reset_hours() as f64,
        ),
        (
            "slow_min_remaining_percent".to_owned(),
            wefton_usage_rules::pacing_slow::slow_min_remaining_percent(),
        ),
        (
            "presentation_lead_minutes".to_owned(),
            wefton_usage_rules::pacing_keys::presentation_lead_minutes() as f64,
        ),
    ]);
    let unused = std::collections::BTreeMap::from([
        (
            "near_reset_hours".to_owned(),
            wefton_usage_rules::pacing_slow::near_reset_hours() as f64,
        ),
        (
            "unused_age_hours".to_owned(),
            wefton_usage_rules::unused::unused_age_hours() as f64,
        ),
        (
            "presentation_lead_minutes".to_owned(),
            wefton_usage_rules::pacing_keys::presentation_lead_minutes() as f64,
        ),
    ]);
    vec![
        crate::pacing_compose::ReminderKindEntry {
            kind: "fast".to_owned(),
            thresholds: std::collections::BTreeMap::new(),
        },
        crate::pacing_compose::ReminderKindEntry {
            kind: "slow".to_owned(),
            thresholds: slow,
        },
        crate::pacing_compose::ReminderKindEntry {
            kind: "unused".to_owned(),
            thresholds: unused,
        },
    ]
}

#[derive(Clone)]
pub struct PacingCompose {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    _reads: std::sync::Arc<dyn wefton_feature_ports::usage_reading::UsageRead>,
    _forecasts: std::sync::Arc<dyn wefton_feature_ports::usage_notice::ForecastSource>,
    _report: std::sync::Arc<crate::report_service::ReportService>,
    clock: Option<std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>>,
    audit_barrier: Option<std::path::PathBuf>,
}

pub fn pacing_compose(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    _reads: std::sync::Arc<dyn wefton_feature_ports::usage_reading::UsageRead>,
    _forecasts: std::sync::Arc<dyn wefton_feature_ports::usage_notice::ForecastSource>,
    _report: std::sync::Arc<crate::report_service::ReportService>,
) -> crate::pacing_compose::PacingCompose {
    PacingCompose {
        _state,
        _messages,
        _sessions,
        _services,
        _reads,
        _forecasts,
        _report,
        clock: None,
        audit_barrier: None,
    }
}

impl wefton_feature_ports::usage_notice::PacingSource for PacingCompose {
    fn candidates(
        &self,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::PacingCandidate>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_candidates_not_in_first_release".into(),
                ),
            )]),
        })
    }
}

impl wefton_feature_ports::usage_notice::UnusedSource for PacingCompose {
    fn annotations(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_annotations_not_in_first_release".into(),
                ),
            )]),
        })
    }
}

impl wefton_feature_ports::usage::UsageService for PacingCompose {
    fn notice_body(
        &self,
        candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_feature_ports::usage::NoticeBody, wefton_foundation::core_error::WeftonError>
    {
        if let Some(body) = render_pace_body(candidate) {
            return Ok(body);
        }
        wefton_usage_rules::present::usage_notice_line(&candidate.body)
    }
    fn check(
        &self,
        request: &wefton_contracts::usage_check_records::CheckRequest,
        now: std::time::SystemTime,
    ) -> Result<
        wefton_contracts::usage_check_records::UsageCheckResult,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::report_service::usage_check(&self._report, request, now)
    }
    fn collect_for_verification(
        &self,
        _runtimes: &[String],
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        wefton_feature_ports::usage::VerificationUsageResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_verification_not_in_first_release".into(),
                ),
            )]),
        })
    }
    fn quota_before_turn(
        &self,
        project_id: &str,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        now: std::time::SystemTime,
    ) -> Result<
        Option<wefton_feature_ports::usage::QuotaHold>,
        wefton_foundation::core_error::WeftonError,
    > {
        if ignore_quota {
            return Ok(None);
        }
        quota::evaluate(
            self,
            project_id,
            actor.strip_prefix("agent:"),
            pool,
            actor,
            now,
        )
    }
    fn quota_peek(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        runtime: &str,
        model: Option<&str>,
        now: std::time::SystemTime,
    ) -> Result<
        Option<wefton_feature_ports::usage::QuotaHold>,
        wefton_foundation::core_error::WeftonError,
    > {
        quota::peek(self, project_id, agent_id, runtime, model, now)
    }

    fn fresh_quota_exhausted(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        pool: &SeatPool,
        ended_turn: Option<&str>,
        now: std::time::SystemTime,
    ) -> Result<
        Option<wefton_feature_ports::usage::QuotaHold>,
        wefton_foundation::core_error::WeftonError,
    > {
        quota::fresh_exhausted(self, project_id, agent_id, pool, ended_turn, now)
    }
    fn extra_plan_headroom(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        pool: &SeatPool,
        refresh: bool,
        now: std::time::SystemTime,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        quota::extra_plan_headroom(self, project_id, agent_id, pool, refresh, now)
    }
    fn budget_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_budget_status_not_in_first_release".into(),
                ),
            )]),
        })
    }
    fn usage_status(
        &self,
        project_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.status(project_id, actor)
    }
    fn admit_turn(
        &self,
        request: &wefton_feature_ports::usage::TurnReservationRequest,
        actor: &str,
        pool: &SeatPool,
        ignore_quota: bool,
        token: &wefton_feature_ports::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<
        wefton_feature_ports::usage::PreTurnAdmission,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_feature_ports::projects::ProjectService;
        use wefton_feature_ports::usage::PreTurnAdmission;
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        if !token.matches(&request.project_id, actor) || pool.runtime() != request.runtime_plugin_id
        {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "Turn admission token mismatch".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("turn_admission_token_mismatch".into()),
                )]),
            });
        }
        let project_store = self._state.project_store(&request.project_id)?;
        let admitted = crate::budget::AttemptKey {
            project: request.project_id.clone(),
            runtime: request.runtime_plugin_id.clone(),
            agent: request.agent_id.clone(),
            message: request.message_id.clone(),
            attempt: request.attempt,
        };
        let recovery = crate::budget::attempt_reconcile::require_complete_held(
            lock,
            project_store,
            &request.project_id,
            &request.runtime_plugin_id,
            token.work().owner_epoch,
            &admitted,
        )?;
        let limits = self
            ._services
            .effective_project_limits(&request.project_id)?;
        if !matches!(limits, JsonValue::Object(_)) {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "Project budget policy is unreadable".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("budget_policy_unreadable".into()),
                )]),
            });
        }
        let validated_limits = crate::budget::checked_budget_limits(&limits)?;
        let budget_request = crate::budget::TurnReservationRequest {
            project_id: request.project_id.clone(),
            runtime_plugin_id: request.runtime_plugin_id.clone(),
            agent_id: request.agent_id.clone(),
            message_id: request.message_id.clone(),
            attempt: request.attempt,
            now: request.now,
        };
        let mut pool_spec: Option<crate::budget::PoolAdmissionSpec> = None;
        let already_reserved = crate::budget::recover_binding_with_held_lock(
            lock,
            project_store,
            &crate::budget::AttemptKey {
                project: request.project_id.clone(),
                runtime: request.runtime_plugin_id.clone(),
                agent: request.agent_id.clone(),
                message: request.message_id.clone(),
                attempt: request.attempt,
            },
        )?
        .is_some_and(|entry| entry.state == crate::budget::AttemptState::New && !entry.reconciled);
        if !already_reserved {
            match quota::evaluate_for_admission(
                self,
                lock,
                &request.project_id,
                Some(&request.agent_id),
                pool,
                actor,
                &limits,
                ignore_quota,
                request.now,
            )? {
                quota::QuotaOutcome::Held(hold) => {
                    return Ok(PreTurnAdmission::QuotaHeld(hold));
                }
                quota::QuotaOutcome::OverPaceDeferred(error) => {
                    return Err(error);
                }
                quota::QuotaOutcome::Admit(spec) => {
                    pool_spec = Some(spec);
                }
                quota::QuotaOutcome::Legacy => {}
            }
        }
        bind_admission(self, request, actor, token, lock)?;
        let unavailable = || WeftonError {
            code: ErrorCode::Unsupported,
            message: "Budget audit relay unavailable".into(),
            details: Default::default(),
        };
        let barrier = self.audit_barrier.clone().ok_or_else(unavailable)?;
        let elapsed = self
            .clock
            .as_ref()
            .ok_or_else(unavailable)?
            .elapsed_origin();
        let audit = crate::budget::admission::AuditInputs {
            barrier,
            elapsed,
            budget: wefton_state_ports::audit::AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 3,
                max_steps: 10,
                max_elapsed: std::time::Duration::from_secs(1),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: std::time::Duration::ZERO,
            },
        };
        let result = match crate::budget::admission::admit_with_held_lock_and_pool(
            self._report.budget(),
            &budget_request,
            &validated_limits,
            actor,
            lock,
            &recovery,
            audit,
            pool_spec.as_ref(),
        ) {
            Ok(result) => result,
            Err(error) => {
                let key = crate::budget::AttemptKey {
                    project: request.project_id.clone(),
                    runtime: request.runtime_plugin_id.clone(),
                    agent: request.agent_id.clone(),
                    message: request.message_id.clone(),
                    attempt: request.attempt,
                };
                if !error.details.contains_key("settlement_error") {
                    let _ = crate::budget::settle_not_sent_held(
                        lock,
                        project_store,
                        &key,
                        token.work(),
                    );
                }
                return Err(error);
            }
        };
        if !result.ok {
            let key = crate::budget::AttemptKey {
                project: request.project_id.clone(),
                runtime: request.runtime_plugin_id.clone(),
                agent: request.agent_id.clone(),
                message: request.message_id.clone(),
                attempt: request.attempt,
            };
            let _ = crate::budget::settle_not_sent_held(lock, project_store, &key, token.work());
        }
        // A person's daily count is a hold like any other: another entry of the
        // route takes over, the leader hears of it once, and it ends by itself.
        if !result.ok
            && let Some(spec) = &pool_spec
            && let crate::budget::PoolAdmissionMode::Fallback { daily_limit } = spec.mode
            && let Some(until) = spec.reset_at_ms
            && result.max == Some(daily_limit)
            && result.used >= daily_limit
            && result
                .window_ends
                .is_some_and(|end| quota::millis(end) == until)
        {
            let held = quota::fallback::cap_hold(
                &request.project_id,
                &request.runtime_plugin_id,
                &spec.pool_key,
                result.used,
                daily_limit,
                until,
            );
            quota::record_hold(self, &request.project_id, actor, &held, None)?;
            return Ok(PreTurnAdmission::QuotaHeld(held));
        }
        Ok(PreTurnAdmission::Budget(
            wefton_feature_ports::usage::TurnReservation {
                ok: result.ok,
                reservation_id: result.reservation_id,
                used: result.used,
                max: result.max,
                window_start: result.window_start,
                window_ends: result.window_ends,
                scope: result.scope.map(|scope| match scope {
                    crate::budget::BudgetScope::Runtime => {
                        wefton_feature_ports::usage::BudgetScope::Runtime
                    }
                    crate::budget::BudgetScope::Agent => {
                        wefton_feature_ports::usage::BudgetScope::Agent
                    }
                }),
            },
        ))
    }

    fn refund_start_failure(
        &self,
        request: &wefton_feature_ports::usage::TurnReservationRequest,
        reservation_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let request = crate::budget::TurnReservationRequest {
            project_id: request.project_id.clone(),
            runtime_plugin_id: request.runtime_plugin_id.clone(),
            agent_id: request.agent_id.clone(),
            message_id: request.message_id.clone(),
            attempt: request.attempt,
            now: request.now,
        };
        let key = crate::budget::AttemptKey {
            project: request.project_id.clone(),
            runtime: request.runtime_plugin_id.clone(),
            agent: request.agent_id.clone(),
            message: request.message_id.clone(),
            attempt: request.attempt,
        };
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            self._state.store(),
            &request.project_id,
        )?;
        let store = self._state.project_store(&request.project_id)?;
        let existing = crate::budget::recover_binding_with_held_lock(&lock, store, &key)?;
        if let Some(entry) = &existing
            && (!matches!(
                entry.state,
                crate::budget::AttemptState::New | crate::budget::AttemptState::NotSent
            ) || (entry.state == crate::budget::AttemptState::NotSent && !entry.reconciled))
        {
            let _ = lock.release();
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "Budget attempt already settled or delivered; it cannot be settled as not sent (reason: budget_attempt_evidence_changed); rerun the same session run, or withdraw the message and ask again / 預算嘗試已結清或已送達，無法結清為未送出（原因：budget_attempt_evidence_changed）；請重新執行同一則 session run，或 withdraw 該訊息後重新詢問".into(),
                details: std::collections::BTreeMap::from([
                    ("reason".into(), JsonValue::String("budget_attempt_evidence_changed".into())),
                    ("message_zh_tw".into(), JsonValue::String("預算嘗試已結清或已送達，無法結清為未送出；請重新執行同一則 session run，或 withdraw 該訊息後重新詢問".into())),
                ]),
            });
        }
        let applied =
            crate::budget::refund_start_failure(self._report.budget(), &request, reservation_id);
        let applied = match applied {
            Ok(value) => value,
            Err(error) => {
                let _ = lock.release();
                return Err(error);
            }
        };
        if let Some(entry) = &existing
            && entry.state == crate::budget::AttemptState::New
            && !entry.reconciled
        {
            if !applied
                && let Err(error) =
                    crate::budget::refund_by_attempt_key(self._report.budget(), &request)
            {
                let _ = lock.release();
                return Err(error);
            }
            crate::budget::settle_not_sent_held(&lock, store, &key, &entry.work)?;
            return lock.release().map(|()| applied);
        }
        lock.release().map(|()| applied)
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_turn_usage(
        &self,
        project_id: &str,
        turn: Option<&wefton_contracts::usage_records::UsageTurn>,
        pool: &SeatPool,
        _ignore_quota: bool,
        timeout_ms: Option<u64>,
        now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        quota::prepare_live_read(self, project_id, turn, pool, timeout_ms, now)
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct::bind(state, execution, services, None)
}

mod reminders;
use reminders::render_pace_body;
pub use reminders::{
    escalate_deadline, evaluate_pacing, recheck_applicability, submit_candidate, submit_composite,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacingOverflow {
    PacingInputOverflow,
    PacingStateFull,
}

pub fn max_quota_rows_per_evaluation() -> u64 {
    1024
}

pub fn max_bindings_per_evaluation() -> u64 {
    1024
}

pub fn max_body_bytes() -> u64 {
    4096
}

pub fn max_rendered_candidates() -> u64 {
    64
}

pub fn pacing_state_cap() -> u64 {
    4096
}

pub fn record_blocked_window(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    actor: &str,
    hold: &wefton_feature_ports::usage::QuotaHold,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    record_blocked_window_scope(state, project, actor, hold, None)
}

fn record_blocked_window_scope(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    actor: &str,
    hold: &wefton_feature_ports::usage::QuotaHold,
    episode: Option<u64>,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use std::fmt::Write;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord};
    if project.is_empty()
        || actor.is_empty()
        || hold.runtime.is_empty()
        || hold.pool.is_empty()
        || hold.window.is_empty()
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid blocked usage window".into(),
            details: BTreeMap::new(),
        });
    }
    let reset = hold
        .resets_at
        .map(|t| match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => format!("+{}.{:09}", d.as_secs(), d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                format!("-{}.{:09}", d.as_secs(), d.subsec_nanos())
            }
        })
        .unwrap_or_else(|| "unknown".into());
    let mut identity = String::new();
    let scope = episode
        .map(|seq| format!("runtime-episode-{seq}"))
        .unwrap_or_else(|| project.to_owned());
    // The blocked-window identity always includes the quota group, so
    // two groups exhausted in one episode never share a record.
    let group_label = hold.quota_group.label();
    let parts = vec![&scope, &hold.runtime, &group_label, &hold.window, &reset];
    for part in parts {
        write!(&mut identity, "{}:{}", part.len(), part).expect("writing to String cannot fail");
    }
    let mut hex = String::new();
    for byte in identity.bytes() {
        write!(&mut hex, "{byte:02x}").expect("writing to String cannot fail");
    }
    let id = format!("blocked-{hex}");
    let key = format!("audit.obligation/{hex}");
    let fields = BTreeMap::from([
        ("runtime".into(), JsonValue::String(hold.runtime.clone())),
        ("pool".into(), JsonValue::String(hold.pool.clone())),
        (
            "quota_group".into(),
            JsonValue::String(hold.quota_group.label()),
        ),
        (
            "model_scope".into(),
            hold.quota_group
                .model_scope
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        ("window".into(), JsonValue::String(hold.window.clone())),
        ("resets_at".into(), JsonValue::String(reset)),
    ]);
    let store = if episode.is_some() {
        state.store()
    } else {
        state.project_store(project)?
    };
    let verify = |record: &wefton_state_ports::store::StoredRecord| -> Result<(), WeftonError> {
        if record.fields == fields
            || (episode.is_some() && record.fields.get("runtime") == fields.get("runtime"))
        {
            Ok(())
        } else {
            Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "Blocked window record mismatch".into(),
                details: BTreeMap::new(),
            })
        }
    };
    if let Some(existing) = store.get("usage-blocked", &id)? {
        verify(&existing)?;
        return Ok(false);
    }
    let mut data = fields.clone();
    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "usage.blocked",
        &if episode.is_some() {
            JsonValue::Null
        } else {
            JsonValue::String(project.into())
        },
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let tail = state.audit().read_tail(1, &mut |_| {})?;
    let after_seq = tail.last().map_or(0, |row| row.seq);
    let result = store.commit_audited(
        &[AuditedChange::Insert {
            collection: "usage-blocked".into(),
            record: InsertRecord {
                id: id.clone(),
                fields: fields.clone(),
            },
        }],
        &[AuditObligation {
            key,
            after_seq,
            event,
        }],
    );
    match result {
        Ok(_) => Ok(true),
        Err(err) if err.code == ErrorCode::Conflict => {
            if let Some(existing) = store.get("usage-blocked", &id)? {
                verify(&existing)?;
                Ok(false)
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    }
}

fn quota_from_limits(
    limits: &wefton_foundation::core_error::JsonValue,
    ignore_quota: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let JsonValue::Object(limits) = limits else {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Project usage policy is unreadable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("usage_policy_unreadable".into()),
            )]
            .into_iter()
            .collect(),
        });
    };
    let settings =
        wefton_usage_rules::pacing_settings::resolve_usage_settings(limits.get("usage"))?;
    Ok(!ignore_quota && settings.block_on_exhausted)
}

#[rustfmt::skip]
fn bind_admission(owner: &PacingCompose, request: &wefton_feature_ports::usage::TurnReservationRequest, actor: &str, token: &wefton_feature_ports::usage::AdmissionToken, lock: &wefton_state_ports::store::project_lock::ProjectLock) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use crate::budget::{AttemptEntry, AttemptKey, AttemptState, FullNotice, OwnerEvidence, recover_binding_with_held_lock, write_binding_with_held_lock};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let state = owner._state.as_ref();
    let work = token.work();
    if work.project_id != request.project_id || work.scope.project_id.as_deref() != Some(&request.project_id) || work.agent_id != request.agent_id || work.runtime_id != request.runtime_plugin_id || !work.request_message_ids.contains(&request.message_id) || work.attempt_id.is_empty() {
        return Err(WeftonError { code: ErrorCode::Forbidden, message: "Turn work identity mismatch".into(), details: [("reason".into(), JsonValue::String("turn_work_identity_mismatch".into()))].into_iter().collect() });
    }
    let key = AttemptKey { project: request.project_id.clone(), runtime: request.runtime_plugin_id.clone(), agent: request.agent_id.clone(), message: request.message_id.clone(), attempt: request.attempt };
    let store = state.project_store(&request.project_id)?;
    crate::budget::settle_stale_attempts_held(owner._report.budget(), lock, store, &crate::budget::TurnReservationRequest { project_id: request.project_id.clone(), runtime_plugin_id: request.runtime_plugin_id.clone(), agent_id: request.agent_id.clone(), message_id: request.message_id.clone(), attempt: request.attempt, now: request.now }, work)?;
    if let Some(existing) = recover_binding_with_held_lock(lock, store, &key)? {
        if existing.work != *work || existing.epoch != work.owner_epoch || existing.reconciled { return Err(WeftonError { code: ErrorCode::Conflict, message: "Turn work identity changed or is settled (reason: budget_attempt_evidence_changed); if the turn was never sent, rerun the same session run for this message, or withdraw the message and ask again / 該輪工作身分已變更或已結清（原因：budget_attempt_evidence_changed）；若該輪從未送出，請重新執行同一則訊息的 session run，或 withdraw 該訊息後重新詢問".into(), details: [("reason".into(), JsonValue::String("budget_attempt_evidence_changed".into())), ("message_zh_tw".into(), JsonValue::String("該輪工作身分已變更或已結清；若該輪從未送出，請重新執行同一則訊息的 session run，或 withdraw 該訊息後重新詢問".into()))].into_iter().collect() }); }
        return Ok(());
    }
    let after_seq = state.audit().read_tail(1, &mut |_| {})?.last().map_or(0, |row| row.seq);
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay = || {
        let unavailable = || WeftonError { code: ErrorCode::Unsupported, message: "Budget audit relay unavailable".into(), details: Default::default() };
        let barrier = owner.audit_barrier.as_deref().ok_or_else(unavailable)?;
        let elapsed = owner.clock.as_ref().ok_or_else(unavailable)?.elapsed_origin();
        let mut budget = wefton_state_ports::audit::AuditRelayBudget { max_clear_attempts: 3, max_rows: 3, max_steps: 10, max_elapsed: std::time::Duration::from_secs(1), rows_used: 0, steps_used: 0, cleared: 0, last_elapsed: std::time::Duration::ZERO };
        wefton_state_ports::audit::relay_audit_obligations(state, barrier, Some(&request.project_id), &held, &mut budget, elapsed.as_ref())
    };
    let mut notice = FullNotice { actor, after_seq, held: &held, relay: &mut relay };
    let proof = OwnerEvidence { entry: AttemptEntry { key, work: work.clone(), state: AttemptState::New, reconciled: false, epoch: work.owner_epoch, window_end: None }, reconciliation: false };
    write_binding_with_held_lock(lock, store, &proof, &mut notice)?;
    Ok(())
}

#[cfg(test)]
#[rustfmt::skip]
pub(crate) fn test_audit_owner(owner: &mut PacingCompose, clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>, barrier: std::path::PathBuf) { owner.clock = Some(clock); owner.audit_barrier = Some(barrier); }
