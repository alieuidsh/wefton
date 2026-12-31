use super::{
    AcquisitionAdapter, NativeStageRequest, ResolvedRelease, StagedArtifact, archive, refusal,
};
use base64::Engine as _;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[derive(Clone, Debug)]
struct Artifact {
    os: String,
    arch: String,
    url: String,
    sri: String,
    triple: String,
    entry: String,
    windows: bool,
    max_bytes: u64,
    kind: SourceKind,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceKind {
    NpmTarball,
    HttpsArchive,
    HttpsBinary,
    Zip,
}
#[derive(Clone, Debug)]
struct Row {
    runtime_id: String,
    channel: String,
    version: String,
    source_kind: SourceKind,
    /// The row's single declared redirect host, if any (
    /// at most one per row; the transfer follows one hop to exactly this
    /// host and refuses every other redirect).
    redirect_host: Option<String>,
    artifacts: Vec<Artifact>,
}
pub(crate) struct TableAcquisitionAdapter {
    row: Row,
    catalog: fn() -> Result<wefton_environment_rules::native_catalog::NativeCatalog, WeftonError>,
}

fn invalid() -> WeftonError {
    super::super::native_refusal(
        ErrorCode::InvalidInput,
        "invalid_release_table",
        "invalid reviewed release table",
    )
}
fn object<'a>(
    v: &'a Value,
    keys: &[&str],
) -> Result<&'a serde_json::Map<String, Value>, WeftonError> {
    let o = v.as_object().ok_or_else(invalid)?;
    if o.len() != keys.len() || !keys.iter().all(|k| o.contains_key(*k)) {
        return Err(invalid());
    }
    Ok(o)
}
fn artifact_object(v: &Value) -> Result<&serde_json::Map<String, Value>, WeftonError> {
    const BASE: [&str; 8] = [
        "os",
        "arch",
        "url",
        "sri",
        "triple",
        "windows",
        "max_bytes",
        "entry",
    ];
    let o = v.as_object().ok_or_else(invalid)?;
    let has_kind = o.contains_key("kind");
    if !BASE.iter().all(|k| o.contains_key(*k)) || o.len() != BASE.len() + usize::from(has_kind) {
        return Err(invalid());
    }
    Ok(o)
}
fn string(o: &serde_json::Map<String, Value>, key: &str) -> Result<String, WeftonError> {
    o.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(invalid)
}
fn host(url: &str) -> Option<&str> {
    if let Some(rest) = url.strip_prefix("http://") {
        // Plain http is admitted only for a loopback address literal (local
        // fixtures); the transfer port enforces the same rule again.
        let authority = rest.split(['/', '?', '#']).next()?;
        let literal = match authority.strip_prefix('[') {
            Some(v6) => v6.split(']').next()?,
            None => authority.split(':').next()?,
        };
        let loopback = literal
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        return (loopback && !authority.contains(['@', ' ', '\\'])).then_some(authority);
    }
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains(['@', ':', ' ', '\\']) {
        None
    } else {
        Some(authority)
    }
}
/// A bare DNS name or IP literal with no scheme, userinfo, port or path.
/// Fixture rows may declare a loopback literal (like `host()` admits loopback
/// http URLs); the shipped table declares public names only. Whether the
/// declared host may actually be followed is decided when a redirect arrives,
/// not here.
fn valid_redirect_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return false;
    }
    if host.contains(['@', ':', '/', '?', '#', ' ', '\\']) {
        return false;
    }
    let mut labels = 0u32;
    for label in host.split('.') {
        labels += 1;
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return false;
        }
    }
    labels > 0
}

fn parse(text: &str) -> Result<Vec<Row>, WeftonError> {
    let v: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    let mut rows = Vec::new();
    let mut keys = HashSet::new();
    for v in v.as_array().ok_or_else(invalid)? {
        let base = [
            "runtime_id",
            "channel",
            "version",
            "source_kind",
            "artifacts",
        ];
        // Exactly the base keys, plus at most the one declared redirect host;
        // any other extra key stays invalid.
        let o = v.as_object().ok_or_else(invalid)?;
        let declared = o.contains_key("redirect_host");
        if o.len() != base.len() + usize::from(declared) || !base.iter().all(|k| o.contains_key(*k))
        {
            return Err(invalid());
        }
        let redirect_host = match o.get("redirect_host") {
            None => None,
            Some(Value::String(host)) if valid_redirect_host(host) => Some(host.to_owned()),
            _ => return Err(invalid()),
        };
        let runtime_id = string(o, "runtime_id")?;
        let channel = string(o, "channel")?;
        let version = string(o, "version")?;
        let source_kind = match string(o, "source_kind")?.as_str() {
            "npm_tarball" => SourceKind::NpmTarball,
            "https_archive" => SourceKind::HttpsArchive,
            "https_binary" => SourceKind::HttpsBinary,
            _ => return Err(invalid()),
        };
        if !keys.insert((runtime_id.clone(), channel.clone(), version.clone())) {
            return Err(invalid());
        }
        let mut artifacts = Vec::new();
        let mut platforms = HashSet::new();
        for v in o["artifacts"].as_array().ok_or_else(invalid)? {
            let a = artifact_object(v)?;
            let os = string(a, "os")?;
            let arch = string(a, "arch")?;
            let url = string(a, "url")?;
            let sri = string(a, "sri")?;
            let digest = sri
                .strip_prefix("sha512-")
                .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
            if host(&url).is_none()
                || digest.as_ref().is_none_or(|d| d.len() != 64)
                || !platforms.insert((os.clone(), arch.clone()))
            {
                return Err(invalid());
            }
            let entry = string(a, "entry")?;
            if entry
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
                || entry.contains(['\\', ':'])
            {
                return Err(invalid());
            }
            let kind = match a.get("kind") {
                None => source_kind.clone(),
                Some(value) => match value.as_str() {
                    Some("npm_tarball") => SourceKind::NpmTarball,
                    Some("https_archive") => SourceKind::HttpsArchive,
                    Some("https_binary") => SourceKind::HttpsBinary,
                    Some("zip") => SourceKind::Zip,
                    _ => return Err(invalid()),
                },
            };
            if kind == SourceKind::HttpsBinary && entry.contains('/') {
                return Err(invalid());
            }
            artifacts.push(Artifact {
                os,
                arch,
                url,
                sri,
                triple: string(a, "triple")?,
                entry,
                windows: a["windows"].as_bool().ok_or_else(invalid)?,
                max_bytes: a["max_bytes"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(invalid)?,
                kind,
            });
        }
        rows.push(Row {
            runtime_id,
            channel,
            version,
            source_kind,
            redirect_host,
            artifacts,
        });
    }
    Ok(rows)
}
impl TableAcquisitionAdapter {
    pub(crate) fn from_text(text: &str, id: &str) -> Result<Self, WeftonError> {
        let row = parse(text)?
            .into_iter()
            .find(|r| r.runtime_id == id)
            .ok_or_else(refusal)?;
        Ok(Self {
            row,
            catalog: wefton_environment_rules::native_catalog::native_catalog,
        })
    }
    pub(crate) fn for_runtime(id: &str) -> Result<Self, WeftonError> {
        Self::from_text(include_str!("../../data/reviewed_releases.json"), id)
    }
    pub(super) fn production() -> Result<Self, WeftonError> {
        Self::for_runtime("openai.codex")
    }
    /// One adapter per reviewed row, in table order, for production assembly
    /// (the native update service takes these instead of an empty list). An
    /// unreadable embedded table yields no adapters, as before.
    pub(crate) fn production_adapters() -> Vec<std::sync::Arc<dyn super::AcquisitionAdapter>> {
        let rows = parse(embedded_text()).unwrap_or_default();
        rows.into_iter()
            .map(|row| {
                std::sync::Arc::new(Self {
                    row,
                    catalog: wefton_environment_rules::native_catalog::native_catalog,
                }) as std::sync::Arc<dyn super::AcquisitionAdapter>
            })
            .collect()
    }
    fn item(&self) -> Result<&Artifact, WeftonError> {
        self.row
            .artifacts
            .iter()
            .find(|a| (a.os.as_str(), a.arch.as_str()) == super::host_platform())
            .ok_or_else(refusal)
    }
}
/// What `setup fetch` needs from one reviewed row for one platform.
#[derive(Clone, Debug)]
pub struct FetchTarget {
    pub(crate) version: String,
    pub(crate) url: String,
    pub(crate) host: String,
    pub(crate) sri: String,
    pub(crate) max_bytes: u64,
    pub(crate) entry: String,
    pub(crate) kind: FetchKind,
    pub(crate) redirect_host: Option<String>,
}
impl FetchTarget {
    /// The table row version, for callers outside this crate (the walk).
    pub fn version(&self) -> &str {
        &self.version
    }
    /// The table row download address, for callers outside this crate.
    pub fn url(&self) -> &str {
        &self.url
    }
    /// The table's size figure in bytes: an upper bound the transfer
    /// enforces, so "up to N" is always true for it (the setup plan
    /// names it before anything downloads).
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchKind {
    NpmTarball,
    HttpsArchive,
    HttpsBinary,
    Zip,
}
/// None when the text is not a valid table or has no row for the runtime and platform.
pub fn fetch_target(text: &str, id: &str, os: &str, arch: &str) -> Option<FetchTarget> {
    let row = parse(text)
        .ok()?
        .into_iter()
        .find(|r| r.runtime_id == id && r.artifacts.iter().any(|a| a.os == os && a.arch == arch))?;
    let item = row
        .artifacts
        .iter()
        .find(|a| a.os == os && a.arch == arch)?;
    Some(FetchTarget {
        version: row.version.clone(),
        url: item.url.clone(),
        host: host(&item.url)?.to_owned(),
        sri: item.sri.clone(),
        max_bytes: item.max_bytes,
        entry: item.entry.clone(),
        redirect_host: row.redirect_host.clone(),
        kind: match item.kind {
            SourceKind::NpmTarball => FetchKind::NpmTarball,
            SourceKind::HttpsArchive => FetchKind::HttpsArchive,
            SourceKind::HttpsBinary => FetchKind::HttpsBinary,
            SourceKind::Zip => FetchKind::Zip,
        },
    })
}
/// The reviewed table compiled into the product.
pub(crate) fn embedded_text() -> &'static str {
    include_str!("../../data/reviewed_releases.json")
}

/// Reviewed table version per runtime_id for `(os, arch)`, parsed once.
pub(crate) fn parse_reviewed_versions(
    text: &str,
    os: &str,
    arch: &str,
) -> Result<std::collections::BTreeMap<String, String>, WeftonError> {
    let rows = parse(text)?;
    let mut versions = std::collections::BTreeMap::new();
    for row in rows {
        if row.artifacts.iter().any(|a| a.os == os && a.arch == arch) {
            versions.entry(row.runtime_id).or_insert(row.version);
        }
    }
    Ok(versions)
}

impl AcquisitionAdapter for TableAcquisitionAdapter {
    fn runtime_id(&self) -> String {
        self.row.runtime_id.clone()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<ResolvedRelease, WeftonError> {
        if request.runtime_id != self.row.runtime_id
            || request.channel != self.row.channel
            || request
                .selected_version
                .as_deref()
                .is_some_and(|v| v != self.row.version)
        {
            return Err(refusal());
        }
        let sha256 = (self.catalog)()
            .ok()
            .and_then(|catalog| {
                wefton_environment_rules::native_catalog::select_runtime(
                    &catalog,
                    &self.row.runtime_id,
                )
                .ok()
            })
            .and_then(|row| {
                let (os, arch) = super::host_platform();
                super::super::catalog_source_sha256(&row, &self.row.version, os, arch)
            });
        Ok(ResolvedRelease {
            release: self.row.version.clone(),
            source: self.item()?.url.clone(),
            sha256,
        })
    }
    fn download(
        &self,
        release: &ResolvedRelease,
        stage: &Path,
        http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<PathBuf>, WeftonError> {
        let item = self.item()?;
        if release.release != self.row.version || release.source != item.url {
            return Err(refusal());
        }
        let stage = super::canonical_stage(stage)?;
        let request = wefton_execution_ports::http::HttpTransferRequest {
            source_ref: item.url.clone(),
            staging_destination: stage.clone(),
            max_bytes: item.max_bytes,
            expected_sha512_sri: Some(item.sri.clone()),
            declared_redirect_host: self.row.redirect_host.clone(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "native-acquisition".into(),
                phase: "download".into(),
                remaining_ms: super::super::phase_bound_ms(
                    super::super::AcquisitionPhase::Download,
                ),
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        };
        let receipt = http.transfer_from_hosts(
            &request,
            &[host(&item.url).ok_or_else(invalid)?.into()],
            None,
        )?;
        if receipt.source_ref != item.url {
            return Err(refusal());
        }
        let path = super::staged_download(&stage, &receipt.staged_path)?;
        if let Err(error) = archive::verify_file(
            &path,
            &item.sri,
            item.max_bytes,
            Some(receipt.bytes_written),
        ) {
            super::remove_failed_download(&path);
            return Err(error);
        }
        Ok(vec![path])
    }
    fn extract(&self, stage: &Path, downloads: &[PathBuf]) -> Result<StagedArtifact, WeftonError> {
        let item = self.item()?;
        let stage = super::canonical_stage(stage)?;
        let [download] = downloads else {
            return Err(refusal());
        };
        let download = super::staged_download(&stage, download)?;
        let bytes = archive::verify_file(&download, &item.sri, item.max_bytes, None)?;
        match item.kind {
            SourceKind::NpmTarball => archive::extract(&stage, &bytes, &item.entry),
            SourceKind::HttpsArchive => archive::extract_archive(&stage, &bytes, &item.entry),
            SourceKind::HttpsBinary => archive::place_binary(&stage, &item.entry, &bytes),
            SourceKind::Zip => archive::extract_zip(&stage, &bytes, &item.entry),
        }
    }
}
#[cfg(test)]
#[path = "rtpin_release_tests.rs"]
mod rtpin_tests;
#[cfg(test)]
#[path = "acquire_table_tests.rs"]
mod tests;
