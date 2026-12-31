use std::collections::BTreeMap;

use wefton_contracts::proto_vocab::PluginState;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::PluginTransition;

pub(super) fn transitions() -> Vec<PluginTransition> {
    use PluginState::*;
    [
        (Discovered, TrustReview),
        (Discovered, Quarantined),
        (Discovered, Removed),
        (TrustReview, Installed),
        (TrustReview, Discovered),
        (TrustReview, Removed),
        (TrustReview, Quarantined),
        (Installed, Unconfigured),
        (Installed, Probed),
        (Installed, Quarantined),
        (Installed, Removed),
        (Unconfigured, AuthRequired),
        (Unconfigured, Probed),
        (Unconfigured, Quarantined),
        (Unconfigured, Removed),
        (AuthRequired, Unconfigured),
        (AuthRequired, Probed),
        (AuthRequired, Quarantined),
        (AuthRequired, Removed),
        (Probed, Ready),
        (Probed, Incompatible),
        (Probed, AuthRequired),
        (Probed, Quarantined),
        (Probed, Failed),
        (Probed, Updating),
        (Probed, Removed),
        (Ready, Draining),
        (Ready, Updating),
        (Ready, Quarantined),
        (Ready, Failed),
        (Draining, Disabled),
        (Draining, Quarantined),
        (Disabled, Ready),
        (Disabled, Incompatible),
        (Disabled, Removed),
        (Disabled, Quarantined),
        (Incompatible, Updating),
        (Incompatible, Probed),
        (Incompatible, Removed),
        (Incompatible, Quarantined),
        (Quarantined, Disabled),
        (Quarantined, Removed),
        (Updating, Probed),
        (Updating, Incompatible),
        (Updating, Failed),
        (Updating, Ready),
        (Updating, Quarantined),
        (Failed, Unconfigured),
        (Failed, Removed),
        (Failed, Quarantined),
        (UnsupportedOs, Removed),
        (UnsupportedOs, Quarantined),
        (Removed, Discovered),
    ]
    .into_iter()
    .map(|(from, to)| PluginTransition { from, to })
    .collect()
}

pub(super) fn can_transition(from: PluginState, to: PluginState) -> bool {
    transitions()
        .iter()
        .any(|edge| edge.from == from && edge.to == to)
}

pub(super) fn assert_transition(from: PluginState, to: PluginState) -> Result<(), WeftonError> {
    if can_transition(from.clone(), to.clone()) {
        return Ok(());
    }
    let from = wire_name(&from);
    let to = wire_name(&to);
    let mut details = BTreeMap::new();
    details.insert("from".to_owned(), JsonValue::String(from.to_owned()));
    details.insert("to".to_owned(), JsonValue::String(to.to_owned()));
    Err(WeftonError {
        code: ErrorCode::InvalidTransition,
        message: format!("plugin lifecycle {from} -> {to} is not allowed"),
        details,
    })
}

fn wire_name(state: &PluginState) -> &'static str {
    match state {
        PluginState::Discovered => "DISCOVERED",
        PluginState::TrustReview => "TRUST_REVIEW",
        PluginState::Installed => "INSTALLED",
        PluginState::Unconfigured => "UNCONFIGURED",
        PluginState::AuthRequired => "AUTH_REQUIRED",
        PluginState::Probed => "PROBED",
        PluginState::Ready => "READY",
        PluginState::Draining => "DRAINING",
        PluginState::Disabled => "DISABLED",
        PluginState::Incompatible => "INCOMPATIBLE",
        PluginState::Quarantined => "QUARANTINED",
        PluginState::Updating => "UPDATING",
        PluginState::Failed => "FAILED",
        PluginState::UnsupportedOs => "UNSUPPORTED_OS",
        PluginState::Removed => "REMOVED",
    }
}
