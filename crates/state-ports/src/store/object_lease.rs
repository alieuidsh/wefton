use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::WeftonError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectLeaseConfig {
    pub ttl: Duration,
    pub lock_timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerLiveness {
    Alive,
    Dead,
    Mismatch,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectLiveness {
    Live { reason: String },
    Dead,
    Unknown { reason: String },
}

pub fn live_reason_lock_held() -> &'static str {
    "lock_held"
}

pub fn live_reason_heartbeat_unexpired() -> &'static str {
    "heartbeat_unexpired"
}

pub fn live_reason_owner_alive() -> &'static str {
    "owner_alive"
}

pub fn unknown_reason_no_lease_record() -> &'static str {
    "no_lease_record"
}

pub fn unknown_reason_lease_corrupt() -> &'static str {
    "lease_corrupt"
}

pub fn unknown_reason_lease_unreadable() -> &'static str {
    "lease_unreadable"
}

pub fn unknown_reason_lease_lock_unreadable() -> &'static str {
    "lease_lock_unreadable"
}

pub fn unknown_reason_owner_unconfirmed() -> &'static str {
    "owner_unconfirmed"
}

pub fn unknown_reason_invalid_object_id() -> &'static str {
    "invalid_object_id"
}

pub trait OwnerIdentityProbe: Send + Sync {
    fn current(&self) -> (u32, Option<SystemTime>);

    fn probe(&self, pid: u32, started_at: Option<SystemTime>) -> OwnerLiveness;
}

pub trait ObjectLeaseGuard: Send {
    fn heartbeat(&self) -> Result<(), WeftonError>;
    fn release(self: Box<Self>) -> Result<(), WeftonError>;
}

pub trait ObjectLeasePort: Send + Sync {
    fn take(&self, object_id: &str) -> Result<Box<dyn ObjectLeaseGuard>, WeftonError>;
    fn liveness(&self, object_id: &str) -> ObjectLiveness;
}
