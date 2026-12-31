use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::WeftonError;

use super::{AcquisitionAdapter, NativeStageRequest, ResolvedRelease, StagedArtifact};

#[allow(dead_code)]
mod archive;
#[cfg(test)]
pub(super) mod tests;

#[allow(dead_code)]
pub(crate) struct AcquisitionProvider {
    #[cfg(test)]
    pub(super) fixture_list: Option<wefton_contracts::runtime_list::document::ListDocument>,
    pub(super) state: wefton_state_ports::compose::StateInputs,
    pub(super) execution: wefton_execution_ports::compose::ExecutionInputs,
    pub(super) services: Arc<wefton_feature_ports::compose::ServiceHandles>,
    pub(super) canonical_root: String,
    catalog: fn() -> Result<wefton_environment_rules::native_catalog::NativeCatalog, WeftonError>,
}

impl AcquisitionProvider {
    #[allow(dead_code)]
    fn preflight<'a>(
        &self,
        runtime: &str,
        architecture: &'a str,
        observations: &[String],
    ) -> Result<
        (
            wefton_environment_rules::native_catalog::RuntimeSourceRecord,
            &'a str,
        ),
        WeftonError,
    > {
        let catalog = (self.catalog)()?;
        super::preflight_native_request(&catalog, runtime, architecture, observations)
    }
}

#[allow(dead_code)]
#[path = "acquire_table.rs"]
pub(crate) mod table;

#[path = "acquire_check.rs"]
pub mod check;

#[path = "acquire_fetch.rs"]
pub mod fetch;

impl AcquisitionAdapter for AcquisitionProvider {
    fn runtime_id(&self) -> String {
        "openai.codex".into()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<ResolvedRelease, WeftonError> {
        if request.runtime_id == "openai.codex" && request.channel == "stable" {
            // Resolve for the platform named in the authorised request scope
            // (host-derived by compose via platform_scope(), whose os is the
            // host OS), not the ambient environment alone.
            let item = self.host_release(&request.scope.os, request.selected_version.as_deref())?;
            let sha256 = self.catalog_sha256(&item.version, &request.scope.os);
            if item.windows && sha256.is_none() {
                return Err(refusal());
            }
            return Ok(ResolvedRelease {
                release: item.version,
                source: item.url,
                sha256,
            });
        }
        table::TableAcquisitionAdapter::production()?.resolve(request, http)
    }
    fn download(
        &self,
        release: &ResolvedRelease,
        stage: &Path,
        http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<PathBuf>, WeftonError> {
        if let Ok(item) = self.host_release(std::env::consts::OS, Some(&release.release))
            && item.url == release.source
        {
            let stage = std::fs::canonicalize(stage).map_err(|_| refusal())?;
            let request = wefton_execution_ports::http::HttpTransferRequest {
                source_ref: item.url.clone(),
                staging_destination: stage.clone(),
                max_bytes: item.limit,
                expected_sha512_sri: Some(item.sri.clone()),
                declared_redirect_host: None,
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: "native-acquisition".into(),
                    phase: "download".into(),
                    remaining_ms: super::phase_bound_ms(super::AcquisitionPhase::Download),
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            };
            let receipt =
                http.transfer_from_hosts(&request, &["registry.npmjs.org".into()], None)?;
            if receipt.source_ref != item.url {
                return Err(refusal());
            }
            let path = staged_download(&stage, &receipt.staged_path)?;
            let result =
                archive::verify_file(&path, &item.sri, item.limit, Some(receipt.bytes_written));
            if let Err(error) = result {
                let _ = std::fs::remove_file(path);
                return Err(error);
            }
            return Ok(vec![path]);
        }
        table::TableAcquisitionAdapter::production()?.download(release, stage, http)
    }
    fn extract(&self, stage: &Path, downloads: &[PathBuf]) -> Result<StagedArtifact, WeftonError> {
        let stage = std::fs::canonicalize(stage).map_err(|_| refusal())?;
        let [download] = downloads else {
            return Err(refusal());
        };
        let download = staged_download(&stage, download)?;

        let list = self.reviewed_list();
        let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
        let versions: Vec<String> = list
            .block("openai.codex")
            .and_then(|block| block.listed_versions(os, arch).ok())
            .unwrap_or_default();
        for version in versions {
            let item = release_from_list(&list, os, arch, Some(&version))?;
            if let Ok(bytes) = archive::verify_file(&download, &item.sri, item.limit, None) {
                return archive::extract(&stage, &bytes, &item.entry);
            }
        }
        table::TableAcquisitionAdapter::production()?.extract(&stage, &[download])
    }
}

#[allow(dead_code)]
struct Release {
    version: String,
    url: String,
    sri: String,
    entry: String,
    triple: String,
    windows: bool,
    limit: u64,
}

#[allow(dead_code)]
fn refusal() -> WeftonError {
    super::native_refusal(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "unconfirmed",
        "native acquisition adapter is unconfirmed",
    )
}

const ARCHIVE_LIMIT: u64 = 268_435_456;

fn release_from_list(
    list: &wefton_contracts::runtime_list::document::ListDocument,
    os: &str,
    arch: &str,
    selected: Option<&str>,
) -> Result<Release, WeftonError> {
    use wefton_contracts::runtime_list::resolve::template_row;
    let block = list.block("openai.codex").ok_or_else(refusal)?;
    let (version, row) = match selected {
        Some(version) => block
            .row_by_version(version, os, arch)
            .ok()
            .flatten()
            .map(|row| (version, row))
            .ok_or_else(refusal)?,
        None => template_row(block, os, arch).ok_or_else(refusal)?,
    };
    let (Some(package), Some(platform_version), Some(sri), Some(root)) = (
        block.npm_package.as_deref(),
        row.npm_platform_version.as_deref(),
        row.archive_sri.as_deref(),
        row.package_root.as_deref(),
    ) else {
        return Err(refusal());
    };
    let base = package.rsplit('/').next().ok_or_else(refusal)?;
    let triple = root.rsplit('/').next().ok_or_else(refusal)?;
    Ok(Release {
        version: version.to_owned(),
        url: format!("https://registry.npmjs.org/{package}/-/{base}-{platform_version}.tgz"),
        sri: sri.to_owned(),
        entry: format!(
            "{}/{}",
            root.strip_prefix("package/").ok_or_else(refusal)?,
            row.executable.relpath
        ),
        triple: triple.to_owned(),
        windows: os == "windows",
        limit: ARCHIVE_LIMIT,
    })
}

impl AcquisitionProvider {
    fn reviewed_list(&self) -> wefton_contracts::runtime_list::document::ListDocument {
        use wefton_contracts::runtime_list::{merge::merge, production_floor, refresh, verify};
        #[cfg(test)]
        if let Some(list) = &self.fixture_list {
            return list.clone();
        }
        let Ok(floor) = production_floor() else {
            return wefton_contracts::runtime_list::document::ListDocument {
                schema: 1,
                sequence: 0,
                expires_at: String::new(),
                deny: Vec::new(),
                issued_at: String::new(),
                clis: Vec::new(),
                policies: Vec::new(),
                client: None,
                skipped: Vec::new(),
            };
        };
        let cache = Path::new(&self.canonical_root).join("runtimes/runtime-list.json");
        let previous = std::fs::read(cache).ok();
        let watermark = std::fs::read_to_string(
            Path::new(&self.canonical_root).join("runtimes/runtime-list.seq"),
        )
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
        let outcome = refresh::decide_at_durable(
            &floor,
            &verify::production_list_keys(),
            previous.as_deref(),
            refresh::Fetched::NoSource,
            std::time::UNIX_EPOCH,
            false,
            watermark,
        );
        merge(&floor, outcome.document.as_ref())
    }

    #[allow(dead_code)]
    fn host_release(&self, os: &str, selected: Option<&str>) -> Result<Release, WeftonError> {
        release_from_list(&self.reviewed_list(), os, std::env::consts::ARCH, selected)
    }

    #[allow(dead_code)]
    fn catalog_sha256(&self, version: &str, os: &str) -> Option<String> {
        let catalog = (self.catalog)().ok()?;
        let row =
            wefton_environment_rules::native_catalog::select_runtime(&catalog, "openai.codex")
                .ok()?;
        super::catalog_source_sha256(&row, version, os, std::env::consts::ARCH)
    }
}

#[allow(dead_code)]
fn host_platform() -> (&'static str, &'static str) {
    (std::env::consts::OS, std::env::consts::ARCH)
}
#[allow(dead_code)]
fn canonical_stage(stage: &Path) -> Result<PathBuf, WeftonError> {
    std::fs::canonicalize(stage).map_err(|_| refusal())
}

fn staged_download(stage: &Path, download: &Path) -> Result<PathBuf, WeftonError> {
    let parent = download.parent().ok_or_else(refusal)?;
    if parent == stage {
        return Ok(download.to_owned());
    }
    #[cfg(windows)]
    if std::fs::canonicalize(parent).is_ok_and(|canonical| canonical == stage) {
        return Ok(stage.join(download.file_name().ok_or_else(refusal)?));
    }
    Err(refusal())
}
#[allow(dead_code)]
fn remove_failed_download(path: &Path) {
    let _ = std::fs::remove_file(path);
}

pub fn write_registered_handoff(
    state: &dyn wefton_state_ports::store::StatePorts,
    candidate: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
) -> Result<String, WeftonError> {
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    let verified = matches!(
        &candidate.integrity_evidence,
        IntegrityEvidence::PublishedVerified(evidence)
            if evidence.result && evidence.algorithm == "sha256"
    );
    if !verified {
        return Err(super::native_refusal(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "integrity_failed",
            "native artifact integrity check failed",
        ));
    }
    let id = wefton_foundation::core_ids::new_id("handoff")?;
    let handoff_ref = wefton_foundation::core_ids::opaque_id_text(&id).to_string();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        "runtime_id".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.runtime_id.clone()),
    );
    fields.insert(
        "install_id".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.install_id.clone()),
    );
    fields.insert(
        "selected_version".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.selected_version.clone()),
    );
    fields.insert(
        "canonical_executable_identity".to_string(),
        wefton_foundation::core_error::JsonValue::String(
            candidate.canonical_executable_identity.clone(),
        ),
    );
    fields.insert(
        "asset_identities".to_string(),
        wefton_foundation::core_error::JsonValue::Array(
            candidate
                .asset_identities
                .iter()
                .cloned()
                .map(wefton_foundation::core_error::JsonValue::String)
                .collect(),
        ),
    );
    fields.insert(
        "verification_record_ref".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.verification_record_ref.clone()),
    );
    fields.insert(
        "capability_record_ref".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.capability_record_ref.clone()),
    );
    fields.insert(
        "provenance_ref".to_string(),
        wefton_foundation::core_error::JsonValue::String(candidate.provenance_ref.clone()),
    );
    fields.insert(
        "integrity".to_string(),
        super::integrity_to_json(&candidate.integrity_evidence),
    );
    let project = candidate
        .scope
        .project_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            super::native_refusal(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "project_missing",
                "native handoff requires a project",
            )
        })?;
    state.project_store(project)?.insert(
        "native-handoff",
        &wefton_state_ports::store::InsertRecord {
            id: handoff_ref.clone(),
            fields,
        },
    )?;
    Ok(handoff_ref)
}

#[allow(dead_code)]
pub(crate) fn assemble_acquisition(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    canonical_root: &str,
) -> Arc<AcquisitionProvider> {
    Arc::new(AcquisitionProvider {
        #[cfg(test)]
        fixture_list: None,
        state: state.clone(),
        execution: execution.clone(),
        services: Arc::clone(services),
        canonical_root: canonical_root.to_owned(),
        catalog: wefton_environment_rules::native_catalog::native_catalog,
    })
}

#[cfg(test)]
mod list_tests {
    use super::release_from_list;
    use wefton_contracts::runtime_list::production_floor;

    #[test]
    fn embedded_downloads_match_signed_platform_digests() {
        let floor = production_floor().unwrap();
        for block in &floor.clis {
            for os in ["linux", "windows"] {
                let id = &block.runtime_id;
                if os == "windows" && block.listed_versions(os, "x86_64").unwrap().is_empty() {
                    continue;
                }
                let target = super::fetch::table_fetch_target(
                    super::fetch::embedded_table_text(),
                    id,
                    os,
                    "x86_64",
                )
                .expect(id);
                let row = block.row(target.version(), os, "x86_64").expect(id);
                assert_eq!(
                    row.archive_sri.as_deref(),
                    Some(target.sri.as_str()),
                    "{id} {os}"
                );
            }
        }
    }

    #[test]
    fn release_comes_from_the_signed_list_row() {
        let floor = production_floor().unwrap();
        let release = release_from_list(&floor, "linux", "x86_64", None).unwrap();
        assert_eq!(release.version, "0.180.0");
        assert_eq!(
            release.url,
            "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-linux-x64.tgz"
        );
        assert_eq!(
            release.sri,
            "sha512-J4NDVus5omTCK+onN+a8KFUcXmP2ddc3FB/FPikrGQfIU5eJyMZ/5gu5bvp49+9pbbvx2YwO6VDMqmT+arcyQg=="
        );
        assert_eq!(release.triple, "x86_64-unknown-linux-musl");
        assert!(!release.windows);
        assert!(release_from_list(&floor, "linux", "x86_64", Some("0.171.0")).is_err());
        let windows = release_from_list(&floor, "windows", "x86_64", None).unwrap();
        assert_eq!(windows.version, "0.180.0");
        assert_eq!(
            windows.url,
            "https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-win32-x64.tgz"
        );
        assert_eq!(
            windows.sri,
            "sha512-d2lvL89PG2IqUOoF66EeGOUP9swhXcXDrjcEUqf0oEwa6jUWbGGpi6pnZWugr4UsqsHNcPgMlA5JnHINRH6g0Q=="
        );
        assert_eq!(windows.triple, "x86_64-pc-windows-msvc");
        assert!(windows.windows);
        let mut newer = floor.clone();
        let mut row = newer.clis[0].versions[0].clone();
        row.version = "0.181.0".into();
        row.platforms[0].npm_platform_version = Some("0.181.0-linux-x64".into());
        row.platforms[0].archive_sri = Some("sha512-new".into());
        newer.clis[0].versions.push(row);
        let release = release_from_list(&newer, "linux", "x86_64", None).unwrap();
        assert_eq!(release.version, "0.181.0");
        assert!(release.url.ends_with("/codex-0.181.0-linux-x64.tgz"));
        assert_eq!(release.sri, "sha512-new");
        let pinned = release_from_list(&newer, "linux", "x86_64", Some("0.163.0")).unwrap();
        assert_eq!(pinned.version, "0.163.0");
    }
}
