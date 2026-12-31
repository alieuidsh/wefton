use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_feature_ports::signin::{
    CredentialReference, LoginPlan, LoginStatus, LoginStoreRecord, SigninService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) struct Fixture {
    pub plan: Result<LoginPlan, WeftonError>,
    pub status: Result<LoginStatus, WeftonError>,
    pub plan_calls: AtomicUsize,
    pub status_calls: AtomicUsize,
    pub effects: AtomicUsize,
}
impl Fixture {
    pub fn ready() -> Self {
        Self {
            plan: Ok(LoginPlan {
                status_command: "ignored".into(),
                status_args: vec![],
                login_dir: Some("/fake/login".into()),
            }),
            status: Ok(LoginStatus {
                signed_in: true,
                detail: "ignored".into(),
            }),
            plan_calls: AtomicUsize::new(0),
            status_calls: AtomicUsize::new(0),
            effects: AtomicUsize::new(0),
        }
    }
    pub fn counts(&self, plan: usize, status: usize) -> bool {
        self.plan_calls.load(Ordering::SeqCst) == plan
            && self.status_calls.load(Ordering::SeqCst) == status
            && self.effects.load(Ordering::SeqCst) == 0
    }
}
pub(super) fn private_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "secret-detail".into(),
        details: [("reason".into(), JsonValue::String("private".into()))]
            .into_iter()
            .collect(),
    }
}
pub(super) fn expected_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "service dependency unavailable".into(),
        details: Default::default(),
    }
}
impl SigninService for Fixture {
    fn plan_login(&self, _: &str) -> Result<LoginPlan, WeftonError> {
        self.plan_calls.fetch_add(1, Ordering::SeqCst);
        self.plan.clone()
    }
    fn login_status(&self, _: &str) -> Result<LoginStatus, WeftonError> {
        self.status_calls.fetch_add(1, Ordering::SeqCst);
        self.status.clone()
    }
    fn credential_reference(&self, _: &str) -> Result<CredentialReference, WeftonError> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        Err(private_error())
    }
    fn earlier_login_store(&self, _: &str) -> Result<Option<LoginStoreRecord>, WeftonError> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        Err(private_error())
    }
}
