use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformErrorClass};

pub const NETWORK_ALLOWLIST_UNSUPPORTED: &str = "network_allowlist_unsupported";

pub const ALLOWLIST_MESSAGE_EN: &str = "network allowlist is not enforced: sandbox.network 'allowlist' cannot launch yet; set sandbox.network to 'none' (isolated) or 'full'";

pub const ALLOWLIST_MESSAGE_ZH: &str = "不支援網路 allowlist：sandbox.network 的 'allowlist' 尚無法啟動；請將 sandbox.network 設為 'none'（隔離）或 'full'";

pub fn bilingual_message() -> String {
    format!("{ALLOWLIST_MESSAGE_EN} / {ALLOWLIST_MESSAGE_ZH}")
}

pub fn refusal_reason(mode: &NetworkMode) -> Option<&'static str> {
    if matches!(mode, NetworkMode::Allowlist) {
        Some(NETWORK_ALLOWLIST_UNSUPPORTED)
    } else {
        None
    }
}

pub fn refusal_error(request: &BackendSpawnRequest, phase: &str) -> Option<PlatformError> {
    refusal_reason(&request.policy.network.mode).map(|reason| PlatformError {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        class: PlatformErrorClass::Unsupported,
        reason_code: reason.into(),
        retryable: false,
        phase: phase.into(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: bilingual_message(),
        message_args: Default::default(),
        remedy_key: String::new(),
    })
}
