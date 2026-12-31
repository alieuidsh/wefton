use crate::{plugins_probe, registry};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(crate) fn unavailable(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.to_owned(),
        details: Default::default(),
    }
}

/// One runtime probe: who runs it, where it lands, what is probed, who
/// approved it, and the sandbox verdict the caller supplies (this crate
/// never reads the process environment).
pub struct PrepareRequest<'a> {
    pub runner: &'a dyn plugins_probe::ProbeRunner,
    pub boundary: &'a dyn wefton_state_ports::filesystem::FilesystemBoundary,
    pub destination: &'a mut dyn wefton_state_ports::filesystem::RenameDestination,
    pub stage: &'a std::path::Path,
    pub request: &'a plugins_probe::ProbeRequest,
    pub approved_by: Option<&'a str>,
    pub now: std::time::SystemTime,
    pub outside_sandbox: bool,
}

pub fn prepare_runtime(
    prep: PrepareRequest<'_>,
) -> Result<plugins_probe::CapabilityReport, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let PrepareRequest {
        runner,
        boundary,
        destination,
        stage,
        request,
        approved_by,
        now,
        outside_sandbox,
    } = prep;
    plugins_probe::validate_probe_request(request, outside_sandbox)?;
    let approval_error = || WeftonError {
        code: ErrorCode::ApprovalRequired,
        message: "explicit human runtime approval is required".into(),
        details: Default::default(),
    };
    let approver = approved_by
        .filter(|actor| {
            // A person approves at a terminal outside every sandbox; the
            // shape alone proves nothing. The caller supplies the sandbox
            // verdict: this crate never reads the process environment.
            outside_sandbox
                && actor
                    .strip_prefix("human:")
                    .is_some_and(|name| !name.trim().is_empty())
        })
        .ok_or_else(approval_error)?;
    let mut entries = registry::n01_registry_file::load(boundary)?;
    let indices: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let JsonValue::Object(fields) = entry else {
                return None;
            };
            (fields.get("id") == Some(&JsonValue::String(request.plugin_id.clone()))).then_some(i)
        })
        .collect();
    let [index] = indices.as_slice() else {
        return Err(unavailable("selected runtime missing or duplicated"));
    };
    let JsonValue::Object(fields) = &entries[*index] else {
        return Err(unavailable("invalid runtime entry"));
    };
    if fields.get("approved_by") != Some(&JsonValue::String(approver.into())) {
        return Err(approval_error());
    }
    let Some(JsonValue::String(image)) = fields.get("image") else {
        return Err(unavailable("runtime image is missing"));
    };
    let Some(JsonValue::Array(args)) = fields.get("version_argv") else {
        return Err(unavailable("runtime version command is missing"));
    };
    let args = args
        .iter()
        .map(|arg| match arg {
            JsonValue::String(value) => Ok(value.clone()),
            _ => Err(unavailable("invalid version argument")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let required = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Ok(value.clone()),
        _ => Err(unavailable("runtime manifest metadata is missing")),
    };
    if fields.get("state") != Some(&JsonValue::String("INSTALLED".into())) {
        return Err(unavailable("runtime must be installed before probing"));
    }
    let flag = |key: &str| match fields.get(key) {
        Some(JsonValue::Bool(value)) => Ok(*value),
        _ => Err(unavailable("runtime manifest metadata is missing")),
    };
    let entry = wefton_feature_ports::plugins::ManifestEntry {
        id: request.plugin_id.clone(),
        state: wefton_contracts::proto_vocab::PluginState::Installed,
        path: None,
        plugin_version: required("plugin_version")?,
        digest: required("digest")?,
        command: args.first().cloned(),
        serve: flag("serve")?,
        report_tested_at: None,
        report_status: None,
        fixture: flag("fixture")?,
        manifest: entries[*index].clone(),
    };
    let timeout = std::time::Duration::from_millis(request.timeout_ms.unwrap_or(10_000));
    let report = plugins_probe::probe(runner, image, &args, now, timeout)?;
    entries[*index] =
        registry::record_probe(&entry, &report, &request.actor, outside_sandbox)?.manifest;
    registry::n01_registry_file::save(boundary, destination, stage, &entries)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> plugins_probe::ProbeRequest {
        plugins_probe::ProbeRequest {
            plugin_id: "openai.codex".into(),
            actor: "human:operator".into(),
            documented_flags: vec![],
            timeout_ms: Some(1_000),
            project: None,
            sandbox: None,
        }
    }

    #[test]
    fn probe_input_requires_identity_and_unambiguous_limits() {
        let mut r = request();
        assert!(plugins_probe::validate_probe_request(&r, true).is_ok());
        assert!(plugins_probe::validate_probe_request(&r, false).is_err());
        r.actor = "human:".into();
        assert!(plugins_probe::validate_probe_request(&r, true).is_err());
        r.actor = "agent:worker".into();
        assert!(plugins_probe::validate_probe_request(&r, true).is_err());
        r = request();
        r.timeout_ms = Some(0);
        assert!(plugins_probe::validate_probe_request(&r, true).is_err());
        r = request();
        r.project = Some("project".into());
        r.sandbox = Some("sandbox".into());
        assert!(plugins_probe::validate_probe_request(&r, true).is_err());
        r = request();
        r.plugin_id.clear();
        assert!(plugins_probe::validate_probe_request(&r, true).is_err());
    }

    #[test]
    fn missing_owner_is_a_clear_error() {
        let error = unavailable("registry scan owner is not implemented");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(error.message.contains("not implemented"));
    }
}

#[cfg(test)]
mod report_tests {
    use crate::plugins_probe::{
        self, CapabilityReport, FeatureEntry, ReportPlatform, ReportStatus,
    };
    use std::collections::BTreeMap;
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_contracts::proto_vocab::CapabilityLevel;

    #[test]
    fn capability_and_expiry_are_fail_closed() {
        let now = UNIX_EPOCH + Duration::from_secs(100);
        let mut report = CapabilityReport {
            status: ReportStatus::Unverified,
            runtime_version: "1".into(),
            protocol_version: None,
            platform: ReportPlatform {
                os: "linux".into(),
                arch: "x86_64".into(),
            },
            auth_principal: None,
            model_id: None,
            tested_at: now,
            expires_at: now + Duration::from_secs(1),
            features: BTreeMap::new(),
            evidence: vec![],
        };
        assert!(!plugins_probe::can_use(&report, "send"));
        report.features.insert(
            "send".into(),
            FeatureEntry {
                level: CapabilityLevel::Native,
                evidence: Some("observed".into()),
                note: None,
            },
        );
        assert!(plugins_probe::can_use(&report, "send"));
        assert!(!plugins_probe::is_expired(&report, now));
        assert!(plugins_probe::is_expired(&report, report.expires_at));
    }
}
