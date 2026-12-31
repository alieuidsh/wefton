#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeMode {
    Steering,
    OneShot,
    Persistent,
    Resume,
    ModelListing,
    UsageReading,
    SkillFolders,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatrixLevel {
    Native,
    Partial,
    Absent,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeContext {
    pub runtime: String,
    pub version_hash: String,
    pub manifest_revision: String,
    pub mode: String,
    pub protocol_version: Option<String>,
    pub os: String,
    pub arch: String,
    pub isolation_profile: String,
    pub auth_principal: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeRecord {
    pub mode: crate::runtime_caps::ProbeMode,
    pub sources: Vec<String>,
    pub evidence_refs: Vec<String>,
    pub reason: Option<String>,
    pub tested_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
    pub level: crate::runtime_caps::MatrixLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixRecord {
    pub context: crate::runtime_caps::ProbeContext,
    pub modes: Vec<crate::runtime_caps::ModeRecord>,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderScope {
    User,
    Project,
    Container,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRef {
    pub path: String,
    pub scope: crate::runtime_caps::FolderScope,
    pub provenance: String,
    pub exists: bool,
    pub writable: bool,
}

pub trait ModeProbe {
    fn probe_mode(
        &self,
        context: &crate::runtime_caps::ProbeContext,
        mode: crate::runtime_caps::ProbeMode,
        deadline: std::time::Duration,
    ) -> Result<crate::runtime_caps::ModeRecord, wefton_foundation::core_error::WeftonError>;
    fn folders(
        &self,
        context: &crate::runtime_caps::ProbeContext,
    ) -> Result<Vec<crate::runtime_caps::FolderRef>, wefton_foundation::core_error::WeftonError>;
}

const PROBE_SIGNAL_KEY: &str = "probe_signal";

const SIGNAL_PROTOCOL_VERSION: &str = "unsupported_protocol_version";

const SIGNAL_ONBOARDING_EXHAUSTED: &str = "onboarding_bound_exhausted";

fn probe_order() -> Vec<crate::runtime_caps::ProbeMode> {
    vec![
        crate::runtime_caps::ProbeMode::Steering,
        crate::runtime_caps::ProbeMode::OneShot,
        crate::runtime_caps::ProbeMode::Persistent,
        crate::runtime_caps::ProbeMode::Resume,
        crate::runtime_caps::ProbeMode::ModelListing,
        crate::runtime_caps::ProbeMode::UsageReading,
        crate::runtime_caps::ProbeMode::SkillFolders,
    ]
}

fn unverified_mode(
    mode: crate::runtime_caps::ProbeMode,
    reason: String,
) -> crate::runtime_caps::ModeRecord {
    let tested_at = std::time::SystemTime::UNIX_EPOCH;
    let expires_at = tested_at + std::time::Duration::from_secs(fresh_interval_days() * 86400);
    crate::runtime_caps::ModeRecord {
        mode,
        sources: Vec::new(),
        evidence_refs: Vec::new(),
        reason: Some(reason),
        tested_at,
        expires_at,
        level: crate::runtime_caps::MatrixLevel::Unverified,
    }
}

pub fn probe(
    input: &crate::runtime_caps::ProbeContext,
    adapter: &dyn crate::runtime_caps::ModeProbe,
) -> Result<crate::runtime_caps::MatrixRecord, wefton_foundation::core_error::WeftonError> {
    let deadline = std::time::Duration::from_secs(mode_probe_seconds());
    let mut modes: Vec<crate::runtime_caps::ModeRecord> = Vec::new();
    let mut stopped: Option<String> = None;
    for mode in probe_order() {
        if let Some(reason) = stopped.clone() {
            modes.push(unverified_mode(mode, reason));
            continue;
        }
        match adapter.probe_mode(input, mode.clone(), deadline) {
            Ok(mut record) => {
                record.mode = mode;
                let ceiling = record.tested_at
                    + std::time::Duration::from_secs(report_ttl_ceiling_days() * 86400);
                if record.expires_at > ceiling {
                    record.expires_at = ceiling;
                }
                modes.push(record);
            }
            Err(error) => {
                let reason = error.message.clone();
                modes.push(unverified_mode(mode, reason.clone()));
                match error.details.get(PROBE_SIGNAL_KEY) {
                    Some(wefton_foundation::core_error::JsonValue::String(signal))
                        if signal == SIGNAL_PROTOCOL_VERSION =>
                    {
                        stopped = Some(reason);
                    }
                    Some(wefton_foundation::core_error::JsonValue::String(signal))
                        if signal == SIGNAL_ONBOARDING_EXHAUSTED =>
                    {
                        stopped = Some("onboarding_bound_exhausted".to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(crate::runtime_caps::MatrixRecord {
        context: input.clone(),
        modes,
        generation: 0,
    })
}

pub fn plugin_level(
    level: crate::runtime_caps::MatrixLevel,
) -> wefton_contracts::proto_vocab::CapabilityLevel {
    match level {
        crate::runtime_caps::MatrixLevel::Native => {
            wefton_contracts::proto_vocab::CapabilityLevel::Native
        }
        crate::runtime_caps::MatrixLevel::Partial => {
            wefton_contracts::proto_vocab::CapabilityLevel::Emulated
        }
        crate::runtime_caps::MatrixLevel::Absent => {
            wefton_contracts::proto_vocab::CapabilityLevel::Unsupported
        }
        crate::runtime_caps::MatrixLevel::Unverified => {
            wefton_contracts::proto_vocab::CapabilityLevel::Unknown
        }
    }
}

pub fn mode_probe_seconds() -> u64 {
    60
}

pub fn onboarding_bound_minutes() -> u64 {
    10
}

pub fn fresh_interval_days() -> u64 {
    7
}

pub fn report_ttl_ceiling_days() -> u64 {
    30
}

pub fn is_fresh(record: &crate::runtime_caps::ModeRecord, now: std::time::SystemTime) -> bool {
    now < record.expires_at
}

pub fn invalidate_on_change(
    record: &crate::runtime_caps::MatrixRecord,
    context: &crate::runtime_caps::ProbeContext,
) -> crate::runtime_caps::MatrixRecord {
    let mut changed: Vec<&str> = Vec::new();
    if record.context.runtime != context.runtime {
        changed.push("runtime");
    }
    if record.context.version_hash != context.version_hash {
        changed.push("version_hash");
    }
    if record.context.manifest_revision != context.manifest_revision {
        changed.push("manifest_revision");
    }
    if record.context.mode != context.mode {
        changed.push("mode");
    }
    if record.context.protocol_version != context.protocol_version {
        changed.push("protocol_version");
    }
    if record.context.os != context.os {
        changed.push("os");
    }
    if record.context.arch != context.arch {
        changed.push("arch");
    }
    if record.context.isolation_profile != context.isolation_profile {
        changed.push("isolation_profile");
    }
    if record.context.auth_principal != context.auth_principal {
        changed.push("auth_principal");
    }
    if record.context.model != context.model {
        changed.push("model");
    }
    if record.context.effort != context.effort {
        changed.push("effort");
    }
    if changed.is_empty() {
        return record.clone();
    }
    let reason = format!("context_changed:{}", changed.join(","));
    crate::runtime_caps::MatrixRecord {
        context: context.clone(),
        modes: record
            .modes
            .iter()
            .map(|mode| crate::runtime_caps::ModeRecord {
                level: crate::runtime_caps::MatrixLevel::Unverified,
                reason: Some(reason.clone()),
                ..mode.clone()
            })
            .collect(),
        generation: record.generation.saturating_add(1),
    }
}

pub fn split_skills_dir_list(value: &str, platform: &str) -> Vec<String> {
    let separator =
        if platform.eq_ignore_ascii_case("windows") || platform.eq_ignore_ascii_case("win32") {
            ';'
        } else {
            ':'
        };
    value
        .split(separator)
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

pub fn discover_folders(
    adapter: &dyn crate::runtime_caps::ModeProbe,
    context: &crate::runtime_caps::ProbeContext,
    _override: Option<&str>,
) -> Result<Vec<crate::runtime_caps::FolderRef>, wefton_foundation::core_error::WeftonError> {
    let detected = adapter.folders(context)?;
    let mut folders: Vec<crate::runtime_caps::FolderRef> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    if let Some(value) = _override {
        for path in split_skills_dir_list(value, &context.os) {
            if seen.insert(path.clone()) {
                match detected.iter().find(|folder| folder.path == path).cloned() {
                    Some(folder) => folders.push(folder),
                    None => folders.push(crate::runtime_caps::FolderRef {
                        path,
                        scope: crate::runtime_caps::FolderScope::User,
                        provenance: "override:WEFTON_SKILLS_DIR".to_string(),
                        exists: false,
                        writable: false,
                    }),
                }
            }
        }
    }
    for folder in detected {
        if seen.insert(folder.path.clone()) {
            folders.push(folder);
        }
    }
    Ok(folders)
}
