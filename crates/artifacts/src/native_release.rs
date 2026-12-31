#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquisitionPhase {
    Metadata,
    Download,
    Extraction,
}

const NATIVE_RUNTIMES_COLLECTION: &str = "native-runtimes";
const OWNED_ROOT_RECORD_ID: &str = "owned_root";
const PROVENANCE_COLLECTION: &str = "native-provenance";

pub fn phase_bound_ms(phase: crate::native_release::AcquisitionPhase) -> u64 {
    match phase {
        AcquisitionPhase::Metadata => 60_000,
        AcquisitionPhase::Download => 900_000,
        AcquisitionPhase::Extraction => 1_200_000,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeStageRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub runtime_id: String,
    pub mode: String,
    pub channel: String,
    pub selected_version: Option<String>,
    pub actor: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRelease {
    pub release: String,
    pub source: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedArtifact {
    pub launcher: std::path::PathBuf,
    pub executable: std::path::PathBuf,
    pub dependencies: Vec<std::path::PathBuf>,
}

pub trait AcquisitionAdapter: Send + Sync {
    fn runtime_id(&self) -> String;
    fn resolve(
        &self,
        request: &crate::native_release::NativeStageRequest,
        http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<crate::native_release::ResolvedRelease, wefton_foundation::core_error::WeftonError>;
    fn download(
        &self,
        release: &crate::native_release::ResolvedRelease,
        stage: &std::path::Path,
        http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>;
    fn extract(
        &self,
        stage: &std::path::Path,
        downloads: &[std::path::PathBuf],
    ) -> Result<crate::native_release::StagedArtifact, wefton_foundation::core_error::WeftonError>;
}

pub fn table_adapter_from_text(
    text: &str,
    runtime_id: &str,
) -> Result<
    std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>,
    wefton_foundation::core_error::WeftonError,
> {
    acquire::table::TableAcquisitionAdapter::from_text(text, runtime_id).map(|adapter| {
        std::sync::Arc::new(adapter)
            as std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>
    })
}

pub fn adapter_for(
    adapters: &[std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>],
    runtime_id: &str,
) -> Result<
    std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>,
    wefton_foundation::core_error::WeftonError,
> {
    for adapter in adapters {
        if adapter.runtime_id() == runtime_id {
            return Ok(std::sync::Arc::clone(adapter));
        }
    }
    Err(native_refusal(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "unconfirmed",
        "native acquisition adapter is unconfirmed",
    ))
}

pub struct StagedCandidate {
    payload: Option<install::Payload>,
    runtime_id: String,
    operation_id: String,
    stage_path: std::path::PathBuf,
    root: std::path::PathBuf,
    _owned_entry: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    _boundary: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    _acquisition: Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
}

impl std::fmt::Debug for StagedCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagedCandidate").finish_non_exhaustive()
    }
}

pub fn create_staging(
    state: &dyn wefton_state_ports::store::StatePorts,
    runtime_id: &str,
    operation_id: &str,
) -> Result<crate::native_release::StagedCandidate, wefton_foundation::core_error::WeftonError> {
    if !valid_staging_segment(runtime_id) || !valid_staging_segment(operation_id) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let owned = owned_runtimes_root(state)?;
    let root = &owned.path;
    let staging = root
        .join("runtimes")
        .join(runtime_id)
        .join("staging")
        .join(operation_id);
    if !path_within_root(&staging, root) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let fs = state.filesystem();
    let pinned = fs.checked_path(root, false)?;
    pinned.check()?;
    let live_identity = pinned.identity().ok_or_else(|| {
        native_refusal(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "native_stage_root_missing",
            "owned runtimes root is missing",
        )
    })?;
    if live_identity != owned.identity {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_root_identity_mismatch",
            "owned runtimes root identity does not match its registration record",
        ));
    }
    let request = wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: owned.identity,
    };
    let boundary = fs.acquire(&request)?;
    let relative = std::path::Path::new("runtimes")
        .join(runtime_id)
        .join("staging")
        .join(operation_id);

    let mut prefix = std::path::PathBuf::new();
    let mut levels = relative.components().peekable();
    let mut owned_entry = None;
    while let Some(component) = levels.next() {
        prefix.push(component);
        let entry = ensure_staging_directory(boundary.as_ref(), &prefix)?;
        if levels.peek().is_none() {
            owned_entry = Some(entry);
        }
    }
    let Some(owned_entry) = owned_entry else {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    };
    Ok(StagedCandidate {
        payload: None,
        runtime_id: runtime_id.to_string(),
        operation_id: operation_id.to_string(),
        stage_path: staging,
        root: root.clone(),
        _owned_entry: owned_entry,
        _boundary: boundary,
        _acquisition: pinned,
    })
}

const STAGING_OWNERSHIP_REF: &str = "native-stage";

fn ensure_staging_directory(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<
    Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    wefton_foundation::core_error::WeftonError,
> {
    if let Some(identity) = boundary.stat(relative)? {
        return reacquire_staging_directory(boundary, relative, &identity);
    }
    match boundary.create_directory(relative) {
        Ok(entry) => Ok(entry),
        Err(error) => match boundary.stat(relative)? {
            Some(identity) => reacquire_staging_directory(boundary, relative, &identity),
            None => Err(error),
        },
    }
}

fn reacquire_staging_directory(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
    identity: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<
    Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    wefton_foundation::core_error::WeftonError,
> {
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    boundary.acquire_owned(relative, identity, STAGING_OWNERSHIP_REF)
}

const INSTALL_OWNERSHIP_REF: &str = "native-install";

fn relative_under_root(
    absolute: &std::path::Path,
    root: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    absolute
        .strip_prefix(root)
        .map(std::path::Path::to_path_buf)
        .map_err(|_| {
            native_refusal(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "native_stage_path_invalid",
                "staging path must stay under the owned root",
            )
        })
}

fn remove_file_via_boundary(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(identity) = boundary.stat(relative)? else {
        return Ok(());
    };
    if identity.kind != wefton_state_ports::filesystem::EntryKind::File {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staged dependency escapes the staging folder",
        ));
    }
    let owned = boundary.acquire_owned(relative, &identity, INSTALL_OWNERSHIP_REF)?;
    owned.remove()?;
    Ok(())
}

fn ensure_dir_all_via_boundary(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut prefix = std::path::PathBuf::new();
    for component in relative.components() {
        prefix.push(component);
        match boundary.stat(&prefix)? {
            Some(identity) => {
                if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
                    return Err(native_refusal(
                        wefton_foundation::core_error::ErrorCode::InvalidInput,
                        "native_stage_path_invalid",
                        "staging path must stay under the owned root",
                    ));
                }
            }
            None => {
                boundary.create_directory(&prefix)?;
            }
        }
    }
    Ok(())
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeProvenance {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub runtime_id: String,
    pub install_id: String,
    pub executable_identity: String,
    pub executable_digest: String,
    pub asset_identities: Vec<String>,
    pub source_url: String,
    pub publisher_version: String,
    pub acquired_at: std::time::SystemTime,
    pub channel: String,
    pub integrity: wefton_contracts::platform_policy_records::IntegrityEvidence,
    pub verification_record_ref: String,
    pub capability_record_ref: String,
}

pub fn stage_candidate(
    adapter: &dyn crate::native_release::AcquisitionAdapter,
    _state: &dyn wefton_state_ports::store::StatePorts,
    http: &dyn wefton_execution_ports::http::HttpPort,
    verifiers: &[std::sync::Arc<dyn crate::native_verify::IntegrityVerifier>],
    request: &crate::native_release::NativeStageRequest,
    staged: &mut crate::native_release::StagedCandidate,
) -> Result<
    wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    wefton_foundation::core_error::WeftonError,
> {
    if request.runtime_id != staged.runtime_id || request.operation_id != staged.operation_id {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    staged.payload = None;
    let stage = staged.stage_path.clone();
    let root = staged.root.clone();
    let release = adapter.resolve(request, http)?;
    let missing_digest = || {
        native_refusal(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "integrity_not_found",
            "native artifact digest is missing",
        )
    };
    let digest = release.sha256.as_deref().ok_or_else(missing_digest)?;
    let downloads = adapter.download(&release, &stage, http)?;
    let artifact_path = downloads.first().ok_or_else(|| {
        native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_download_missing",
            "download produced no artifact",
        )
    })?;
    if !path_within_root(artifact_path, &stage) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_stage_path_invalid",
            "staging path must stay under the owned root",
        ));
    }
    let artifact_relative = relative_under_root(artifact_path, &root)?;
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    let integrity = match crate::native_verify::staged_integrity_evidence(
        verifiers,
        staged._boundary.as_ref(),
        &artifact_relative,
        Some(digest),
    ) {
        Ok(IntegrityEvidence::PublishedVerified(evidence)) => {
            IntegrityEvidence::PublishedVerified(evidence)
        }
        Ok(
            IntegrityEvidence::NotFound
            | IntegrityEvidence::NotPublished
            | IntegrityEvidence::LocalWindowsVerified { .. },
        ) => {
            let _ = remove_file_via_boundary(staged._boundary.as_ref(), &artifact_relative);
            return Err(missing_digest());
        }
        Err(error) => {
            let _ = remove_file_via_boundary(staged._boundary.as_ref(), &artifact_relative);
            return Err(error);
        }
    };
    let staged_artifact = adapter.extract(&stage, &downloads)?;
    if !path_within_root(&staged_artifact.executable, &stage) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "unconfirmed",
            "staged executable is outside the staging folder",
        ));
    }
    if !path_within_root(&staged_artifact.launcher, &stage) {
        return Err(native_refusal(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "unconfirmed",
            "staged launcher is outside the staging folder",
        ));
    }
    for dependency in &staged_artifact.dependencies {
        if !path_within_root(dependency, &stage) {
            return Err(native_refusal(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "native_stage_path_invalid",
                "staged dependency escapes the staging folder",
            ));
        }
    }
    let candidate = candidate_identity(request, &release, &staged_artifact, integrity);
    staged.payload = Some(install::Payload::capture(staged, &candidate)?);
    Ok(candidate)
}
pub fn record_provenance(
    state: &dyn wefton_state_ports::store::StatePorts,
    provenance: &crate::native_release::NativeProvenance,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let id = wefton_foundation::core_ids::new_id("provenance")?;
    let provenance_ref = wefton_foundation::core_ids::opaque_id_text(&id).to_string();
    let mut fields = std::collections::BTreeMap::new();
    let mut scope = std::collections::BTreeMap::new();
    scope.insert(
        "os".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.scope.os.clone()),
    );
    scope.insert(
        "user_identity".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.scope.user_identity.clone()),
    );
    scope.insert(
        "data_dir_identity".into(),
        wefton_foundation::core_error::JsonValue::String(
            provenance.scope.data_dir_identity.clone(),
        ),
    );
    scope.insert(
        "project_id".into(),
        match &provenance.scope.project_id {
            Some(project_id) => {
                wefton_foundation::core_error::JsonValue::String(project_id.clone())
            }
            None => wefton_foundation::core_error::JsonValue::Null,
        },
    );
    fields.insert(
        "scope".into(),
        wefton_foundation::core_error::JsonValue::Object(scope),
    );
    fields.insert(
        "install_id".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.install_id.clone()),
    );
    fields.insert(
        "executable_identity".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.executable_identity.clone()),
    );
    fields.insert(
        "executable_digest".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.executable_digest.clone()),
    );
    fields.insert(
        "asset_identities".into(),
        wefton_foundation::core_error::JsonValue::Array(
            provenance
                .asset_identities
                .iter()
                .cloned()
                .map(wefton_foundation::core_error::JsonValue::String)
                .collect(),
        ),
    );
    fields.insert(
        "source_url".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.source_url.clone()),
    );
    fields.insert(
        "publisher_version".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.publisher_version.clone()),
    );
    let millis = match provenance.acquired_at.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => wefton_foundation::core_error::JsonNumber::Unsigned(
            u64::try_from(duration.as_millis()).map_err(|_| {
                native_refusal(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "native_acquired_at_invalid",
                    "acquisition time is outside the supported range",
                )
            })?,
        ),
        Err(error) => {
            let millis = i64::try_from(error.duration().as_millis()).map_err(|_| {
                native_refusal(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "native_acquired_at_invalid",
                    "acquisition time is outside the supported range",
                )
            })?;
            wefton_foundation::core_error::JsonNumber::from_i64(-millis)
        }
    };
    fields.insert(
        "acquired_at".into(),
        wefton_foundation::core_error::JsonValue::Number(millis),
    );
    fields.insert(
        "channel".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.channel.clone()),
    );
    fields.insert("integrity".into(), integrity_to_json(&provenance.integrity));
    fields.insert(
        "verification_record_ref".into(),
        wefton_foundation::core_error::JsonValue::String(
            provenance.verification_record_ref.clone(),
        ),
    );
    fields.insert(
        "capability_record_ref".into(),
        wefton_foundation::core_error::JsonValue::String(provenance.capability_record_ref.clone()),
    );
    let record = wefton_state_ports::store::InsertRecord {
        id: provenance_ref.clone(),
        fields,
    };
    state.store().insert(PROVENANCE_COLLECTION, &record)?;
    Ok(provenance_ref)
}

mod install;
pub use install::{install_verified, move_verified_candidate};

fn native_held() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

fn native_refusal(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        wefton_foundation::core_error::JsonValue::String(reason.into()),
    );
    wefton_foundation::core_error::wefton_error(code, message, &details, &native_held())
}

mod owned_root;
use owned_root::owned_runtimes_root;
pub use owned_root::register_native_owned_root;

fn valid_staging_segment(segment: &str) -> bool {
    !segment.trim().is_empty()
        && !segment.contains("..")
        && !segment.contains('/')
        && !segment.contains('\\')
}

fn path_within_root(path: &std::path::Path, root: &std::path::Path) -> bool {
    resolve_path(path).starts_with(resolve_path(root))
}

fn resolve_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::CurDir => {}
            std::path::Component::Normal(text) => parts.push(text.to_os_string()),
            std::path::Component::Prefix(prefix) => {
                parts.push(prefix.as_os_str().to_os_string());
            }
            std::path::Component::RootDir => parts.push(std::ffi::OsStr::new("/").to_os_string()),
        }
    }
    let mut resolved = std::path::PathBuf::new();
    for part in parts {
        resolved.push(part);
    }
    resolved
}

fn candidate_identity(
    request: &NativeStageRequest,
    release: &ResolvedRelease,
    staged: &StagedArtifact,
    integrity: wefton_contracts::platform_policy_records::IntegrityEvidence,
) -> wefton_contracts::platform_policy_records::LaunchVersionIdentity {
    wefton_contracts::platform_policy_records::LaunchVersionIdentity {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        runtime_id: request.runtime_id.clone(),
        mode: request.mode.clone(),
        install_id: release.release.clone(),
        selected_version: release.release.clone(),
        artifact_identity: staged.executable.to_string_lossy().into_owned(),
        canonical_executable_identity: staged.executable.to_string_lossy().into_owned(),
        asset_identities: staged
            .dependencies
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        verification_record_ref: String::new(),
        capability_record_ref: String::new(),
        active_generation: 0,
        known_good_ref: None,
        provenance_ref: String::new(),
        integrity_evidence: integrity,
    }
}

pub(crate) fn catalog_source_sha256(
    row: &RuntimeSourceRecord,
    version: &str,
    os: &str,
    architecture: &str,
) -> Option<String> {
    use wefton_foundation::core_error::JsonValue;
    for source in &row.sources {
        let JsonValue::Object(map) = source else {
            continue;
        };
        let text = |key: &str| match map.get(key) {
            Some(JsonValue::String(text)) => Some(text.as_str()),
            _ => None,
        };
        if text("version") == Some(version)
            && text("os") == Some(os)
            && text("architecture") == Some(architecture)
        {
            let digest = text("sha256")?;
            if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(digest.to_string());
            }
            return None;
        }
    }
    None
}

pub(crate) fn integrity_to_json(
    integrity: &wefton_contracts::platform_policy_records::IntegrityEvidence,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    match integrity {
        IntegrityEvidence::PublishedVerified(evidence) => {
            let mut obj = std::collections::BTreeMap::new();
            obj.insert(
                "kind".into(),
                wefton_foundation::core_error::JsonValue::String("published_verified".into()),
            );
            obj.insert(
                "algorithm".into(),
                wefton_foundation::core_error::JsonValue::String(evidence.algorithm.clone()),
            );
            obj.insert(
                "evidence_ref".into(),
                wefton_foundation::core_error::JsonValue::String(evidence.evidence_ref.clone()),
            );
            obj.insert(
                "result".into(),
                wefton_foundation::core_error::JsonValue::Bool(evidence.result),
            );
            wefton_foundation::core_error::JsonValue::Object(obj)
        }
        IntegrityEvidence::NotPublished | IntegrityEvidence::LocalWindowsVerified { .. } => {
            // Scoped launch admission is not independent release-publication evidence.
            wefton_foundation::core_error::JsonValue::String("not_published".into())
        }
        IntegrityEvidence::NotFound => {
            wefton_foundation::core_error::JsonValue::String("not_found".into())
        }
    }
}
pub mod acquire;
pub mod staging_sweep;
use wefton_environment_rules::native_catalog::{self, NativeCatalog, RuntimeSourceRecord};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
#[cfg(test)]
mod acceptance;
#[allow(dead_code)]
fn preflight_native_request<'a>(
    catalog: &NativeCatalog,
    runtime: &str,
    architecture: &'a str,
    observations: &[String],
) -> Result<(RuntimeSourceRecord, &'a str), WeftonError> {
    let row = native_catalog::select_runtime(catalog, runtime)?;
    native_catalog::validate_prerequisites(&row, observations)?;
    Ok((row, architecture))
}
#[allow(dead_code)]
fn check_extraction_admission(format: bool, helper: bool) -> Result<(), WeftonError> {
    if format && helper {
        Ok(())
    } else {
        let message = "native acquisition adapter is unconfirmed";
        let code = ErrorCode::Unsupported;
        Err(native_refusal(code, "unconfirmed", message))
    }
}
#[cfg(test)]
mod preflight_tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;
    #[test]
    fn preflight_and_admission_controls() {
        let c = NativeCatalog::from_json_text(r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"a.b","adapter":"a","sources":[],"prerequisites":[{"id":"tool-a","remediation":"Provide tool-a."}]}]}"#).unwrap();
        let e = preflight_native_request(&c, "x.y", "x86_64", &[]).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.message, "Runtime has no native source record.");
        let e = preflight_native_request(&c, "a.b", "x86_64", &[]).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert_eq!(e.message, "Required runtime prerequisites are missing.");
        let row = preflight_native_request(&c, "a.b", "x86_64", &["tool-a".into()]).unwrap();
        assert_eq!(row, (c.native_sources[0].clone(), "x86_64"));
        for (format, helper) in [(false, true), (true, false)] {
            let e = check_extraction_admission(format, helper).unwrap_err();
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert_eq!(e.message, "native acquisition adapter is unconfirmed");
            assert_eq!(e.details["reason"], JsonValue::String("unconfirmed".into()));
        }
        assert_eq!(check_extraction_admission(true, true), Ok(()));
    }
}
