use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::plugins::{ManifestEntry, ProbeReport};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyRefusal {
    pub reason: String,
    pub fix: String,
}

pub fn state_name(state: &PluginState) -> &'static str {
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
        PluginState::Removed => "REMOVED",
        PluginState::Incompatible => "INCOMPATIBLE",
        PluginState::Quarantined => "QUARANTINED",
        PluginState::Updating => "UPDATING",
        PluginState::Failed => "FAILED",
        PluginState::UnsupportedOs => "UNSUPPORTED_OS",
    }
}

pub fn ready_or_refusal(entry: &ManifestEntry) -> Result<ManifestEntry, ReadyRefusal> {
    if entry.state == PluginState::Ready {
        Ok(entry.clone())
    } else {
        Err(ReadyRefusal {
            reason: "plugin_not_ready".to_owned(),
            fix: format!(
                "run `{setup}` or `{fetch}`; only admission makes a runtime READY",
                setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                    .flag("runtime", &entry.id)
                    .flag_raw("runtime-binary", "<path>")
                    .flag_raw("actor", "human:<name>"),
                fetch =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["setup", "fetch",])
                        .flag("runtime", &entry.id),
            ),
        })
    }
}

fn refusal_error(entry: &ManifestEntry, refusal: &ReadyRefusal) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: format!(
            "runtime plugin '{}' is not READY (state {}); admit it with `{setup}`",
            entry.id,
            state_name(&entry.state),
            setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("runtime", &entry.id)
                .flag_raw("runtime-binary", "<path>")
                .flag_raw("actor", "human:<name>"),
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String(refusal.reason.clone()),
            ),
            ("fix".to_owned(), JsonValue::String(refusal.fix.clone())),
        ]),
    }
}

pub fn unknown_plugin_error(plugin_id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("runtime plugin '{plugin_id}' is not registered (plugin_not_found)"),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("plugin_not_found".to_owned()),
        )]),
    }
}

fn find_entry<'a>(
    entries: &'a [ManifestEntry],
    plugin_id: &str,
) -> Result<&'a ManifestEntry, WeftonError> {
    entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .ok_or_else(|| unknown_plugin_error(plugin_id))
}

pub fn approve_entry(
    entries: &[ManifestEntry],
    plugin_id: &str,
) -> Result<ManifestEntry, WeftonError> {
    let entry = find_entry(entries, plugin_id)?;
    ready_or_refusal(entry).map_err(|refusal| refusal_error(entry, &refusal))
}

pub fn probe_local_observation(
    entries: &[ManifestEntry],
    plugin_id: &str,
) -> Result<ProbeReport, WeftonError> {
    let entry = find_entry(entries, plugin_id)?;
    Ok(ProbeReport {
        plugin_id: entry.id.clone(),
        state: entry.state.clone(),
        status: entry.report_status.clone(),
        tested_at: entry.report_tested_at.clone(),
    })
}

pub fn in_container_probe_refusal(plugin_id: &str) -> WeftonError {
    let fix =
        "use probe-local observation until the per-turn spawn and secret channel land (RT9/RT3)";
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!(
            "in-container probe for '{plugin_id}' is refused: container_required (no sandbox resolves); {fix}"
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("container_required".to_owned()),
            ),
            ("fix".to_owned(), JsonValue::String(fix.to_owned())),
        ]),
    }
}
