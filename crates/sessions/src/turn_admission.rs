use wefton_contracts::model_ids::SeatPool;
use wefton_contracts::turn_contract::TurnRequest;
use wefton_feature_ports::usage as us;
use wefton_foundation::core_error::WeftonError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnAdmissionKey {
    pub project_id: String,
    pub runtime_plugin_id: String,
    pub agent_id: String,
    pub actor: String,
    pub model: Option<String>,
    pub attempt: u32,
    pub ignore_quota: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTurn {
    reservation: us::TurnReservationRequest,
    reservation_id: String,
    actor: String,
    model: Option<String>,
    pool: SeatPool,
    ignore_quota: bool,
}

impl AdmittedTurn {
    pub fn reservation(&self) -> &us::TurnReservationRequest {
        &self.reservation
    }
    #[cfg(test)]
    pub(crate) fn fixture(
        reservation: us::TurnReservationRequest,
        reservation_id: &str,
        key: &TurnAdmissionKey,
    ) -> Self {
        Self {
            reservation,
            reservation_id: reservation_id.into(),
            actor: key.actor.clone(),
            model: key.model.clone(),
            pool: SeatPool::new(&key.runtime_plugin_id, None, key.model.as_deref(), None),
            ignore_quota: key.ignore_quota,
        }
    }

    pub(crate) fn matches_policy(&self, key: &TurnAdmissionKey) -> bool {
        self.actor == key.actor && self.model == key.model && self.ignore_quota == key.ignore_quota
    }

    pub(crate) fn pool(&self) -> &SeatPool {
        &self.pool
    }

    pub fn reservation_id(&self) -> &str {
        &self.reservation_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnAdmissionOutcome {
    Admitted(AdmittedTurn),
    QuotaHeld(us::QuotaHold),
    BudgetRefused(us::TurnReservation),
}

pub trait TurnAdmission: Send + Sync {
    fn admit(
        &self,
        request: &TurnRequest,
        key: &TurnAdmissionKey,
        pool: &SeatPool,
        token: &us::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<TurnAdmissionOutcome, WeftonError>;
    fn refund_start_failure(&self, admitted: &AdmittedTurn) -> Result<bool, WeftonError>;
}

use std::sync::Arc;
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::{compose::ServiceHandles, usage::UsageService};
use wefton_foundation::core_error::ErrorCode;

pub struct UsageTurnAdmission {
    services: Arc<ServiceHandles>,
    clock: Arc<dyn ClockPort>,
}

impl UsageTurnAdmission {
    pub fn new(services: Arc<ServiceHandles>, clock: Arc<dyn ClockPort>) -> Self {
        Self { services, clock }
    }
}

impl UsageTurnAdmission {
    pub(crate) fn admit_message(
        &self,
        message_id: &str,
        key: &TurnAdmissionKey,
        pool: &SeatPool,
        token: &us::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<TurnAdmissionOutcome, WeftonError> {
        let reservation = us::TurnReservationRequest {
            project_id: key.project_id.clone(),
            runtime_plugin_id: key.runtime_plugin_id.clone(),
            agent_id: key.agent_id.clone(),
            message_id: message_id.into(),
            attempt: key.attempt,
            now: self.clock.now(),
        };
        match self.services.admit_turn(
            &reservation,
            &key.actor,
            pool,
            key.ignore_quota,
            token,
            lock,
        )? {
            us::PreTurnAdmission::QuotaHeld(hold) => Ok(TurnAdmissionOutcome::QuotaHeld(hold)),
            us::PreTurnAdmission::Budget(result) if !result.ok => {
                Ok(TurnAdmissionOutcome::BudgetRefused(result))
            }
            us::PreTurnAdmission::Budget(result) => match result.reservation_id {
                Some(reservation_id) if !reservation_id.is_empty() => {
                    Ok(TurnAdmissionOutcome::Admitted(AdmittedTurn {
                        reservation,
                        reservation_id,
                        actor: key.actor.clone(),
                        model: key.model.clone(),
                        pool: pool.clone(),
                        ignore_quota: key.ignore_quota,
                    }))
                }
                _ => Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "Turn admission returned no reservation id".into(),
                    details: Default::default(),
                }),
            },
        }
    }
}

impl TurnAdmission for UsageTurnAdmission {
    fn admit(
        &self,
        request: &TurnRequest,
        key: &TurnAdmissionKey,
        pool: &SeatPool,
        token: &us::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<TurnAdmissionOutcome, WeftonError> {
        self.admit_message(&request.message_id, key, pool, token, lock)
    }
    fn refund_start_failure(&self, admitted: &AdmittedTurn) -> Result<bool, WeftonError> {
        self.services
            .refund_start_failure(&admitted.reservation, &admitted.reservation_id)
    }
}
