use std::sync::Arc;
use wefton_contracts::platform_policy_records::LeaseRequest;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::transport::RuntimeOpenRequest;
use wefton_feature_ports::isolation::RetainedLaunchOwner;
use wefton_feature_ports::updates::UpdateService;
use wefton_foundation::core_error::WeftonError;

pub struct RetainedLaunchNeed<'a> {
    pub work: &'a WorkIdentity,
    pub open: &'a RuntimeOpenRequest,
    pub deadline: PlatformDeadline,
}

/// Recomputed from the launch configuration for this turn only.
#[derive(Default)]
pub struct SeatTools {
    pub page: bool,
    pub desktop: bool,
    pub library: bool,
    pub find: bool,
    pub batch: bool,
}

/// Outcome of a single forced sign-in renewal attempt at turn start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRenewal {
    Renewed,
    /// Vendor answered valid without rotating the token: go on with the
    /// existing token and give back the forced attempt.
    ValidUnchanged,
    SignInRequired,
    CouldNotAsk,
}

pub trait RetainedLaunchPlanner: Send + Sync {
    fn worker_repair(
        &self,
        _project: &str,
        _worker: &str,
        _task: &str,
        _review: &str,
    ) -> Option<String> {
        None
    }

    fn review_round_preview(&self, _work: &WorkIdentity) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }

    fn require_review_policy(
        &self,
        _task: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    ) -> Result<(), WeftonError> {
        Ok(())
    }

    fn seat_tools(
        &self,
        _root: &std::path::Path,
        _project: &str,
        _role: &str,
        _write: bool,
        _network: &str,
    ) -> SeatTools {
        SeatTools::default()
    }

    fn prepare_review_copy(&self, _work: &WorkIdentity) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }

    fn finish_review_copy(&self, _work: &WorkIdentity) -> Result<(), WeftonError> {
        Ok(())
    }

    /// A named follower in the seat runtime's admitted settings.
    fn retired_model_fallback(&self, _runtime: &str, _model: &str) -> Option<String> {
        None
    }

    /// Admission evidence for turn records. In-memory planners need no installation.
    fn runtime_labels(
        &self,
        _runtime: &str,
    ) -> Result<
        std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
        WeftonError,
    > {
        Ok(Default::default())
    }

    fn check_login(&self, _runtime: &str, _account: Option<&str>) -> Result<(), WeftonError> {
        Ok(())
    }
    /// Whether this runtime's mid-turn `AuthFailed` is retried with a
    /// fresh copy instead of waiting for the person at once, asked of
    /// the ONE vendor table by the host planner (round 7, F3). Way A
    /// (stripped copies, renewed outside) and private copies (Muse,
    /// Grok, Copilot: the renewal lands in the holder through another
    /// seat's take-back) retry; every other vendor keeps
    /// `sign_in_required`. Default: not retried.
    fn sign_in_one_way(&self, _runtime: &str) -> bool {
        false
    }
    /// The holder's present fingerprint (a content hash, never a
    /// token) for any built-in runtime: recorded at a turn's start and
    /// checked before unholding a `sign_in_required` request once the
    /// person runs `wefton login <vendor>`. `None` without a holder or
    /// host planner.
    fn sign_in_fingerprint(&self, _runtime: &str) -> Option<String> {
        None
    }
    /// The ONE forced renewal, at the START of a turn whose last
    /// attempt ended `AuthFailed` (round 9, B2): under the holder's
    /// lock, a holder that already moved since the attempt goes on
    /// without a vendor call; the same holder spends one forced
    /// renewal (way A), or waits for another seat's take-back
    /// (private copies: no vendor is ever asked here).
    /// `Some(StartRenewal::Renewed)` goes on,
    /// `Some(StartRenewal::ValidUnchanged)` goes on without spending the forced
    /// renewal, `Some(StartRenewal::SignInRequired)` waits for a sign-in
    /// (held until the holder's fingerprint moves, by a take-back or by
    /// the person),
    /// `Some(StartRenewal::CouldNotAsk)` retries later without spending the
    /// forced renewal or holding `sign_in_required`, and `None` (no host
    /// planner) renews nothing. Never called from a sweep or a reading path.
    fn renew_sign_in_at_start(
        &self,
        _runtime: &str,
        _attempt_fingerprint: Option<&str>,
    ) -> Option<StartRenewal> {
        None
    }
    /// Live routing catalog for `SEATS_NEEDED` planning (same inputs as
    /// `wefton dispatch plan`, plus sign-in status). `None` when no host
    /// planner is attached.
    fn live_routing_catalog(
        &self,
        _services: &wefton_feature_ports::compose::ServiceHandles,
        _project_id: &str,
        _role: &str,
    ) -> Result<Option<Vec<wefton_dispatcher_rules::route::CatalogModel>>, WeftonError> {
        Ok(None)
    }
    fn updates(&self, scope: &PlatformScope) -> Arc<dyn UpdateService>;
    /// Read-only launch conditions the host owns (policy, login, scope) for O02:
    /// `session run` folds them into one refusal before routing. Planners
    /// without host state report none.
    fn launch_conditions(
        &self,
        _project: &str,
        _runtime: &str,
    ) -> Vec<(
        wefton_session_rules::launch_conditions::Condition,
        Result<(), WeftonError>,
    )> {
        Vec::new()
    }
    fn lease_request(&self, need: &RetainedLaunchNeed<'_>) -> Result<LeaseRequest, WeftonError>;
    fn prepared_lease_request(
        &self,
        _: &RetainedLaunchNeed<'_>,
    ) -> Result<LeaseRequest, WeftonError> {
        Err(prepared_unavailable())
    }
    fn prepare_muse(
        &self,
        _: &RetainedLaunchNeed<'_>,
        _: Arc<dyn RetainedLaunchOwner>,
        _: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<
        (
            BackendSpawnRequest,
            wefton_execution_ports::isolation_backend::OpaquePreparedBinder,
        ),
        WeftonError,
    > {
        Err(prepared_unavailable())
    }
    fn spawn_request(
        &self,
        need: &RetainedLaunchNeed<'_>,
        owner: &dyn RetainedLaunchOwner,
    ) -> Result<BackendSpawnRequest, WeftonError>;
}

fn prepared_unavailable() -> WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    WeftonError {
        code: ErrorCode::Unsupported,
        message:
            "Windows Muse needs a verified prepared launch / Windows Muse 需要已驗證的預先啟動綁定"
                .into(),
        details: [(
            "reason".into(),
            JsonValue::String("muse_prepared_required".into()),
        )]
        .into(),
    }
}
