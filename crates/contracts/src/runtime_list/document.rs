use super::client::{ClientBlock, Skipped, parse_client};
use super::{ListError, is_sha256_hex};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceKind {
    NpmRegistrySignature,
    MetaManifestSha256,
    HttpsArchiveSha512,
    HttpsBinarySha512,
    None,
}

impl EvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NpmRegistrySignature => "npm-registry-signature",
            Self::MetaManifestSha256 => "meta-manifest-sha256",
            Self::HttpsArchiveSha512 => "https-archive-sha512",
            Self::HttpsBinarySha512 => "https-binary-sha512",
            Self::None => "none",
        }
    }

    /// `None`: a word of a later list format.
    pub(super) fn parse(word: &str) -> Option<Self> {
        [
            Self::NpmRegistrySignature,
            Self::MetaManifestSha256,
            Self::HttpsArchiveSha512,
            Self::HttpsBinarySha512,
            Self::None,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == word)
    }
}

/// Manifest-URL prefix of a rehearsal stand-in row: the row's bytes
/// come from the fresh-install rehearsal, never from the vendor. The
/// release check refuses any envelope that names such a row unless it
/// runs with a test key (see `super::refresh::rehearsal_hint`); no
/// vendor release ever uses this scheme.
pub const REHEARSAL_MANIFEST_PREFIX: &str = "rehearsal://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub relpath: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperEntry {
    pub name: String,
    pub relpath: String,
    pub sha256: String,
    pub gates_nested_sandbox_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackModels {
    pub default: String,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadLocation {
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformRow {
    pub download: Option<DownloadLocation>,
    pub os: String,
    pub arch: String,
    pub npm_platform_version: Option<String>,
    pub archive_sri: Option<String>,
    pub package_root: Option<String>,
    pub manifest_sha256: Option<String>,
    pub manifest_url: Option<String>,
    pub executable: FileEntry,
    pub helpers: Vec<HelperEntry>,
    pub egress_hosts: Vec<String>,
    pub fallback_models: Option<FallbackModels>,
    /// The executable hash this row supersedes for the same version and
    /// platform. The old row stays valid, so admission accepts either
    /// hash; history is never rewritten.
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRow {
    pub version: String,
    pub admission: String,
    pub platforms: Vec<PlatformRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliBlock {
    pub runtime_id: String,
    pub protocol_id: String,
    pub min_version: String,
    pub vendor_evidence_kind: EvidenceKind,
    pub npm_package: Option<String>,
    pub versions: Vec<VersionRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyEntry {
    pub runtime_id: String,
    pub version: Option<String>,
    pub executable_sha256: Option<String>,
}
impl DenyEntry {
    pub fn matches(&self, runtime: &str, version: &str, hash: &str) -> bool {
        self.runtime_id == runtime
            && self
                .version
                .as_deref()
                .is_none_or(|v| super::resolve::same_version_for(runtime, v, version))
            && self.executable_sha256.as_deref().is_none_or(|h| h == hash)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListDocument {
    pub schema: u64,
    pub sequence: u64,
    pub expires_at: String,
    pub deny: Vec<DenyEntry>,
    pub issued_at: String,
    pub clis: Vec<CliBlock>,
    /// Runtime trust policies (see [`super::policy`]). The compiled floor
    /// carries the reviewed set; a signed list may add policies for runtimes
    /// without one.
    pub policies: Vec<super::policy::RuntimePolicy>,
    pub client: Option<ClientBlock>,
    /// The parts this wefton is too old to read (see [`super::client`]).
    /// [`render_document`] cannot write them.
    pub skipped: Vec<Skipped>,
}

impl ListDocument {
    /// The minimum version of every named runtime, also of those whose block
    /// was dropped.
    pub fn minimums(&self) -> impl Iterator<Item = (&str, &str)> {
        let blocks = self
            .clis
            .iter()
            .map(|block| (block.runtime_id.as_str(), block.min_version.as_str()));
        blocks.chain(self.dropped_minimums())
    }

    pub(super) fn dropped_minimums(&self) -> impl Iterator<Item = (&str, &str)> {
        self.skipped
            .iter()
            .filter_map(|part| Some((part.runtime_id.as_str(), part.min_version.as_deref()?)))
    }

    pub fn block(&self, runtime_id: &str) -> Option<&CliBlock> {
        self.clis
            .iter()
            .find(|block| block.runtime_id == runtime_id)
    }

    pub fn policy(&self, runtime_id: &str) -> Option<&super::policy::RuntimePolicy> {
        self.policies
            .iter()
            .find(|policy| policy.runtime_id == runtime_id)
    }

    pub fn policy_platform(
        &self,
        runtime_id: &str,
        os: &str,
        arch: &str,
    ) -> Option<&super::policy::PolicyPlatform> {
        self.policy(runtime_id)?.platform(os, arch)
    }
}

impl CliBlock {
    fn meta_gate(&self, row: &PlatformRow) -> Result<(), ListError> {
        if self.vendor_evidence_kind == EvidenceKind::MetaManifestSha256
            && row
                .manifest_sha256
                .as_deref()
                .is_none_or(|sha| sha != row.executable.sha256)
        {
            return Err(ListError::vendor(
                "a meta-manifest row needs `manifest_sha256` matching the executable sha256",
            ));
        }
        Ok(())
    }

    /// Unique versions listed for `(os, arch)`, bounded to keep diagnostics short.
    pub fn known_versions(&self, os: &str, arch: &str) -> Vec<&str> {
        let mut versions: Vec<&str> = Vec::new();
        for (version, _) in self.rows_for(os, arch) {
            if !versions.contains(&version) {
                versions.push(version);
            }
            if versions.len() >= 8 {
                break;
            }
        }
        versions
    }

    pub fn row_by_hash(
        &self,
        hash: &str,
        os: &str,
        arch: &str,
    ) -> Result<Option<(&str, &PlatformRow)>, ListError> {
        let found = self
            .rows_for(os, arch)
            .into_iter()
            .find(|(_, row)| row.executable.sha256 == hash);
        match found {
            Some((version, row)) => {
                self.meta_gate(row)?;
                Ok(Some((version, row)))
            }
            None => Ok(None),
        }
    }

    pub fn row_by_version(
        &self,
        version: &str,
        os: &str,
        arch: &str,
    ) -> Result<Option<&PlatformRow>, ListError> {
        match self.row(version, os, arch) {
            Some(row) => {
                self.meta_gate(row)?;
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    pub fn listed_versions(&self, os: &str, arch: &str) -> Result<Vec<String>, ListError> {
        let mut versions = Vec::new();
        for (version, row) in self.rows_for(os, arch) {
            self.meta_gate(row)?;
            if !versions.iter().any(|v| v == version) {
                versions.push(version.to_owned());
            }
        }
        Ok(versions)
    }

    /// The current row for this version and platform, including replacements.
    pub fn row(&self, version: &str, os: &str, arch: &str) -> Option<&PlatformRow> {
        let matches: Vec<&PlatformRow> = self
            .versions
            .iter()
            .filter(|row| super::resolve::same_version_for(&self.runtime_id, &row.version, version))
            .flat_map(|row| row.platforms.iter())
            .filter(|platform| platform.os == os && platform.arch == arch)
            .collect();
        // The head of a replaces chain (no row supersedes it) wins, so new
        // installs fetch current bytes while the old row still admits.
        matches
            .iter()
            .find(|row| {
                !matches
                    .iter()
                    .any(|other| other.replaces.as_deref() == Some(row.executable.sha256.as_str()))
            })
            .copied()
            .or(matches.into_iter().next())
    }

    pub(crate) fn rows_for(&self, os: &str, arch: &str) -> Vec<(&str, &PlatformRow)> {
        self.versions
            .iter()
            .flat_map(|row| {
                row.platforms
                    .iter()
                    .filter(move |platform| platform.os == os && platform.arch == arch)
                    .map(move |platform| (row.version.as_str(), platform))
            })
            .collect()
    }
}

fn text(map: &Map<String, Value>, key: &str, at: &str) -> Result<String, ListError> {
    match map.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        _ => Err(ListError::rejected(format!(
            "{at}: `{key}` must be a non-empty string"
        ))),
    }
}

fn optional_text(
    map: &Map<String, Value>,
    key: &str,
    at: &str,
) -> Result<Option<String>, ListError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        _ => Err(ListError::rejected(format!(
            "{at}: `{key}` must be a non-empty string"
        ))),
    }
}

fn object<'a>(value: &'a Value, at: &str) -> Result<&'a Map<String, Value>, ListError> {
    value
        .as_object()
        .ok_or_else(|| ListError::rejected(format!("{at}: must be an object")))
}

fn array<'a>(map: &'a Map<String, Value>, key: &str, at: &str) -> Result<&'a [Value], ListError> {
    match map.get(key) {
        Some(Value::Array(values)) => Ok(values),
        _ => Err(ListError::rejected(format!(
            "{at}: `{key}` must be an array"
        ))),
    }
}

fn version(value: String, at: &str) -> Result<String, ListError> {
    semver::Version::parse(&value)
        .map_err(|_| ListError::rejected(format!("{at}: `{value}` is not a semantic version")))?;
    Ok(value)
}

pub fn safe_relpath(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub(crate) fn valid_archive_sri(sri: &str) -> bool {
    use base64::Engine as _;
    let Some(encoded) = sri.strip_prefix("sha512-") else {
        return false;
    };
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .is_ok_and(|digest| digest.len() == 64)
}

fn digest(map: &Map<String, Value>, at: &str) -> Result<String, ListError> {
    let value = text(map, "sha256", at)?;
    if !is_sha256_hex(&value) {
        return Err(ListError::rejected(format!(
            "{at}: `sha256` must be 64 lowercase hex characters"
        )));
    }
    Ok(value)
}

fn relpath(map: &Map<String, Value>, at: &str) -> Result<String, ListError> {
    let value = text(map, "relpath", at)?;
    if !safe_relpath(&value) {
        return Err(ListError::rejected(format!(
            "{at}: `relpath` must be a plain relative path"
        )));
    }
    Ok(value)
}

pub fn is_dns_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.parse::<core::net::IpAddr>().is_ok() {
        return false;
    }
    if host.contains('*') || host.contains('/') || host.contains('@') {
        return false;
    }
    if host.ends_with('.') || host.starts_with('.') || host.contains("..") {
        return false;
    }
    if !host.contains('.') {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    for suffix in [
        ".local",
        ".localhost",
        ".internal",
        ".invalid",
        ".example",
        ".test",
        ".onion",
    ] {
        if lower == suffix[1..] || lower.ends_with(suffix) {
            return false;
        }
    }
    if lower == "localhost" {
        return false;
    }
    for label in lower.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return false;
        }
    }
    true
}

fn parse_egress_hosts(
    map: &Map<String, Value>,
    os: &str,
    at: &str,
) -> Result<Vec<String>, ListError> {
    let Some(list) = map.get("egress_hosts") else {
        return Ok(Vec::new());
    };
    let invalid = || ListError::rejected(format!("{at}: invalid signed egress host set"));
    let hosts = list.as_array().ok_or_else(invalid)?;
    if os != "windows" || hosts.is_empty() || hosts.len() > 32 {
        return Err(invalid());
    }
    let mut result = Vec::with_capacity(hosts.len());
    for host in hosts {
        let host = host.as_str().ok_or_else(invalid)?;
        if !is_dns_hostname(host) || host.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(invalid());
        }
        result.push(host.to_owned());
    }
    result.sort_unstable();
    if result.windows(2).any(|hosts| hosts[0] == hosts[1]) {
        return Err(invalid());
    }
    Ok(result)
}

fn parse_fallback_models(
    map: &Map<String, Value>,
    at: &str,
) -> Result<Option<FallbackModels>, ListError> {
    let Some(value) = map.get("fallback_models") else {
        return Ok(None);
    };
    let invalid = || ListError::rejected(format!("{at}: invalid fallback model list"));
    let entry = value.as_object().ok_or_else(invalid)?;
    let default = entry
        .get("default")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let list = entry
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if list.is_empty() || list.len() > 256 {
        return Err(invalid());
    }
    let mut ids = Vec::with_capacity(list.len());
    for value in list {
        let id = value.as_str().ok_or_else(invalid)?;
        if id.is_empty()
            || id.len() > 200
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
            || ids.iter().any(|existing| existing == id)
        {
            return Err(invalid());
        }
        ids.push(id.to_owned());
    }
    if !ids.iter().any(|id| id == default) {
        return Err(invalid());
    }
    Ok(Some(FallbackModels {
        default: default.to_owned(),
        ids,
    }))
}

// This is metadata only: callers must also apply the compiled per-vendor
// host policy, deny list and digest verification before downloading.
fn parse_download(
    muse_version: Option<&str>,
    map: &Map<String, Value>,
    at: &str,
) -> Result<Option<DownloadLocation>, ListError> {
    let Some(value) = map.get("download") else {
        return Ok(None);
    };
    let invalid = || ListError::rejected(format!("{at}: invalid download location"));
    let obj = value.as_object().ok_or_else(invalid)?;
    let url = obj.get("url").and_then(Value::as_str).ok_or_else(invalid)?;
    let size = obj
        .get("size")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0 && *n <= 1024 * 1024 * 1024)
        .ok_or_else(invalid)?;
    // Only Muse uses a query. Match the complete vendor URL, including
    // the channel, version and platform. No additional query is allowed.
    if url.contains('?') {
        let version = muse_version.ok_or_else(invalid)?;
        let file = match (map["os"].as_str(), map.get("arch").and_then(Value::as_str)) {
            (Some("linux"), Some("x86_64")) => "muse-x86-linux",
            (Some("windows"), Some("x86_64")) => "muse-x86-windows.exe",
            _ => return Err(invalid()),
        };
        if url.len() > 2048
            || url
                != format!(
                    "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file={file}"
                )
        {
            return Err(invalid());
        }
        return Ok(Some(DownloadLocation {
            url: url.to_owned(),
            size,
        }));
    }
    let rest = url.strip_prefix("https://").ok_or_else(invalid)?;
    let (host, path) = rest.split_once('/').ok_or_else(invalid)?;
    if url.len() > 2048
        || host.is_empty()
        || path.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-~%@".contains(&b))
    {
        return Err(invalid());
    }
    Ok(Some(DownloadLocation {
        url: url.to_owned(),
        size,
    }))
}

fn parse_platform(
    value: &Value,
    at: &str,
    npm: bool,
    meta: bool,
    archive: bool,
    binary: bool,
    muse_version: Option<&str>,
) -> Result<PlatformRow, ListError> {
    let map = object(value, at)?;
    let executable = object(
        map.get("executable").unwrap_or(&Value::Null),
        &format!("{at}.executable"),
    )?;
    let executable = FileEntry {
        relpath: relpath(executable, &format!("{at}.executable"))?,
        sha256: digest(executable, &format!("{at}.executable"))?,
    };
    let mut helpers = Vec::new();
    for (index, helper) in array(map, "helpers", at)?.iter().enumerate() {
        let where_ = format!("{at}.helpers[{index}]");
        let helper = object(helper, &where_)?;
        let gates = match helper.get("gates_nested_sandbox_off") {
            Some(Value::Bool(value)) => *value,
            _ => {
                return Err(ListError::rejected(format!(
                    "{where_}: `gates_nested_sandbox_off` must be a boolean"
                )));
            }
        };
        let entry = HelperEntry {
            name: text(helper, "name", &where_)?,
            relpath: relpath(helper, &where_)?,
            sha256: digest(helper, &where_)?,
            gates_nested_sandbox_off: gates,
        };
        if helpers
            .iter()
            .any(|other: &HelperEntry| other.name == entry.name || other.relpath == entry.relpath)
        {
            return Err(ListError::rejected(format!("{where_}: duplicate helper")));
        }
        helpers.push(entry);
    }
    let manifest_sha256 = optional_text(map, "manifest_sha256", at)?;
    if let Some(sha) = &manifest_sha256
        && !is_sha256_hex(sha)
    {
        let detail = format!("{at}: `manifest_sha256` must be 64 lowercase hex characters");
        return Err(if meta {
            ListError::vendor(detail)
        } else {
            ListError::rejected(detail)
        });
    }
    let manifest_url = optional_text(map, "manifest_url", at)?;
    if meta && (manifest_sha256.is_none() || manifest_url.is_none()) {
        return Err(ListError::vendor(format!(
            "{at}: a meta-manifest row needs `manifest_sha256` and `manifest_url`"
        )));
    }
    if meta
        && let Some(sha) = &manifest_sha256
        && sha != &executable.sha256
    {
        return Err(ListError::vendor(format!(
            "{at}: `manifest_sha256` must match the executable sha256"
        )));
    }
    let os = text(map, "os", at)?;
    let egress_hosts = parse_egress_hosts(map, &os, at)?;
    let replaces = optional_text(map, "replaces", at)?;
    if let Some(hash) = &replaces {
        if !is_sha256_hex(hash) {
            return Err(ListError::rejected(format!(
                "{at}: `replaces` must be 64 lowercase hex characters"
            )));
        }
        if hash == &executable.sha256 {
            return Err(ListError::rejected(format!(
                "{at}: `replaces` must name a different hash than the row's own"
            )));
        }
    }
    let row = PlatformRow {
        download: parse_download(muse_version, map, at)?,
        os,
        arch: text(map, "arch", at)?,
        npm_platform_version: optional_text(map, "npm_platform_version", at)?,
        archive_sri: optional_text(map, "archive_sri", at)?,
        package_root: optional_text(map, "package_root", at)?,
        manifest_sha256,
        manifest_url,
        executable,
        helpers,
        egress_hosts,
        fallback_models: parse_fallback_models(map, at)?,
        replaces,
    };
    if npm && (row.npm_platform_version.is_none() || row.package_root.is_none()) {
        return Err(ListError::rejected(format!(
            "{at}: an npm block row needs `npm_platform_version` and `package_root`"
        )));
    }
    if archive && !row.archive_sri.as_deref().is_some_and(valid_archive_sri) {
        return Err(ListError::rejected(format!(
            "{at}: an archive block row needs a `sha512-` `archive_sri` with 64 digest bytes"
        )));
    }
    if binary && !row.archive_sri.as_deref().is_some_and(valid_archive_sri) {
        return Err(ListError::rejected(format!(
            "{at}: a binary block row needs a `sha512-` `archive_sri` with 64 digest bytes"
        )));
    }
    if row
        .package_root
        .as_deref()
        .is_some_and(|root| !safe_relpath(root))
    {
        return Err(ListError::rejected(format!(
            "{at}: `package_root` must be a plain relative path"
        )));
    }
    Ok(row)
}

/// Every key of a platform row that this wefton reads.
const PLATFORM_KEYS: [&str; 13] = [
    "os",
    "arch",
    "npm_platform_version",
    "archive_sri",
    "package_root",
    "manifest_sha256",
    "manifest_url",
    "executable",
    "helpers",
    "egress_hosts",
    "fallback_models",
    "download",
    "replaces",
];

/// `None`: the block is dropped, because its evidence kind is unknown. Every
/// block, also one of a later format, must name its runtime and its minimum.
fn parse_block(
    value: &Value,
    at: &str,
    skipped: &mut Vec<Skipped>,
) -> Result<Option<CliBlock>, ListError> {
    let map = object(value, at)?;
    let runtime_id = text(map, "runtime_id", at)?;
    let min_version = version(text(map, "min_version", at)?, at)?;
    let word = text(map, "vendor_evidence_kind", at)?;
    let Some(kind) = EvidenceKind::parse(&word) else {
        skipped.push(Skipped {
            runtime_id,
            version: None,
            min_version: Some(min_version),
            detail: format!("{at}: unknown vendor_evidence_kind `{word}`"),
        });
        return Ok(None);
    };
    let skip_row = |version: &str, detail: String| Skipped {
        runtime_id: runtime_id.clone(),
        version: Some(version.to_owned()),
        min_version: None,
        detail,
    };
    let npm = kind == EvidenceKind::NpmRegistrySignature;
    let meta = kind == EvidenceKind::MetaManifestSha256;
    let archive = kind == EvidenceKind::HttpsArchiveSha512;
    let binary = kind == EvidenceKind::HttpsBinarySha512;
    let npm_package = optional_text(map, "npm_package", at)?;
    if npm && npm_package.is_none() {
        return Err(ListError::rejected(format!(
            "{at}: an npm block needs `npm_package`"
        )));
    }
    let mut versions: Vec<VersionRow> = Vec::new();
    let mut has_new_key = Vec::new();
    for (index, row) in array(map, "versions", at)?.iter().enumerate() {
        let where_ = format!("{at}.versions[{index}]");
        let row_map = object(row, &where_)?;
        let admission = text(row_map, "admission", &where_)?;
        if admission != "signed" {
            let version = row_map.get("version").and_then(Value::as_str);
            skipped.push(skip_row(
                version.unwrap_or("?"),
                format!("{where_}: unknown admission `{admission}`"),
            ));
            continue;
        }
        let version = version(text(row_map, "version", &where_)?, &where_)?;
        let muse_version = (meta && runtime_id == "meta.muse").then_some(version.as_str());
        let mut platforms = Vec::new();
        for (p, platform) in array(row_map, "platforms", &where_)?.iter().enumerate() {
            has_new_key.push(
                platform.as_object().is_some_and(|row| {
                    row.keys().any(|key| !PLATFORM_KEYS.contains(&key.as_str()))
                }),
            );
            platforms.push(parse_platform(
                platform,
                &format!("{where_}.platforms[{p}]"),
                npm,
                meta,
                archive,
                binary,
                muse_version,
            )?);
        }
        versions.push(VersionRow {
            version,
            admission,
            platforms,
        });
    }
    // A second row for one version and platform needs a key that explains it.
    // Where this wefton does not know that key, the row it does know stays.
    let mut rows = BTreeMap::new();
    for row in &versions {
        let canonical = semver::Version::parse(&row.version).map_err(|_| {
            ListError::rejected(format!("{at}: `{}` is not a semantic version", row.version))
        })?;
        for platform in &row.platforms {
            let key = (
                canonical.clone(),
                platform.os.clone(),
                platform.arch.clone(),
            );
            *rows.entry(key).or_insert(0_usize) += 1;
        }
    }
    let mut new_key = has_new_key.iter();
    for row in &mut versions {
        let canonical = semver::Version::parse(&row.version).ok();
        row.platforms.retain(|platform| {
            let key = canonical
                .clone()
                .map(|version| (version, platform.os.clone(), platform.arch.clone()));
            let collides = key
                .and_then(|key| rows.get(&key))
                .is_some_and(|count| *count > 1);
            let drop = new_key.next() == Some(&true) && collides;
            if drop {
                skipped.push(skip_row(
                    &row.version,
                    format!(
                        "{at}: a second row for {} {} has an unknown key",
                        platform.os, platform.arch
                    ),
                ));
            }
            !drop
        });
    }
    let mut hashes = std::collections::BTreeSet::new();
    let mut roots = std::collections::BTreeSet::new();
    for row in &versions {
        let canonical = semver::Version::parse(&row.version).map_err(|_| {
            ListError::rejected(format!("{at}: `{}` is not a semantic version", row.version))
        })?;
        for platform in &row.platforms {
            if !hashes.insert((
                canonical.clone(),
                &platform.os,
                &platform.arch,
                &platform.executable.sha256,
            )) || (platform.replaces.is_none()
                && !roots.insert((canonical.clone(), &platform.os, &platform.arch)))
            {
                return Err(ListError::rejected(format!(
                    "{at}: duplicate row {} {} {}",
                    row.version, platform.os, platform.arch
                )));
            }
            if let Some(old) = &platform.replaces
                && !row.platforms.iter().any(|other| {
                    other.os == platform.os
                        && other.arch == platform.arch
                        && other.executable.sha256 == *old
                })
            {
                return Err(ListError::rejected(format!(
                    "{at}: `replaces` must name a same-platform row's hash for {} {}",
                    row.version, platform.os
                )));
            }
        }
    }
    Ok(Some(CliBlock {
        runtime_id,
        protocol_id: text(map, "protocol_id", at)?,
        min_version,
        vendor_evidence_kind: kind,
        npm_package,
        versions,
    }))
}

pub(super) fn utc_seconds(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let number = |start: usize, end: usize| -> Option<i64> {
        bytes[start..end].iter().try_fold(0i64, |value, digit| {
            if digit.is_ascii_digit() {
                Some(value * 10 + i64::from(digit - b'0'))
            } else {
                None
            }
        })
    };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    if second == 60 {
        let known = matches!(
            (year, month, day),
            (
                1972 | 1981 | 1982 | 1983 | 1985 | 1992 | 1993 | 1994 | 1997 | 2012 | 2015,
                6,
                30
            ) | (
                1972 | 1973
                    | 1974
                    | 1975
                    | 1976
                    | 1977
                    | 1978
                    | 1979
                    | 1987
                    | 1989
                    | 1990
                    | 1995
                    | 1998
                    | 2005
                    | 2008
                    | 2016,
                12,
                31
            )
        );
        if hour != 23 || minute != 59 || !known {
            return None;
        }
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * adjusted_month + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

pub fn parse_document(bytes: &[u8]) -> Result<ListDocument, ListError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| ListError::rejected("the document is not valid JSON"))?;
    let map = object(&value, "document")?;
    match map.get("schema") {
        Some(Value::Number(number)) if number.as_u64() == Some(1) => {}
        _ => return Err(ListError::rejected("document: `schema` must be 1")),
    }
    let sequence = map
        .get("sequence")
        .and_then(Value::as_u64)
        .ok_or_else(|| ListError::rejected("document: `sequence` must be a u64"))?;
    let expires_at = text(map, "expires_at", "document")?;
    utc_seconds(&expires_at)
        .ok_or_else(|| ListError::rejected("document: invalid `expires_at`"))?;
    let mut deny = Vec::new();
    for (index, value) in array(map, "deny", "document")?.iter().enumerate() {
        let at = format!("deny[{index}]");
        let entry = object(value, &at)?;
        // A ban that cannot be read whole is never skipped or guessed.
        super::policy::known_keys(entry, &["runtime_id", "version", "executable_sha256"], &at)
            .map_err(|error| ListError::rejected(error.detail))?;
        let runtime_id = text(entry, "runtime_id", &at)?;
        let version = optional_text(entry, "version", &at)?
            .map(|v| version(v, &at))
            .transpose()?;
        let executable_sha256 = optional_text(entry, "executable_sha256", &at)?;
        if version.is_none() && executable_sha256.is_none() {
            return Err(ListError::rejected(format!(
                "{at}: version or executable_sha256 required"
            )));
        }
        if executable_sha256
            .as_deref()
            .is_some_and(|hash| !is_sha256_hex(hash))
        {
            return Err(ListError::rejected(format!(
                "{at}: invalid executable_sha256"
            )));
        }
        let rule = DenyEntry {
            runtime_id,
            version,
            executable_sha256,
        };
        if deny.contains(&rule) {
            return Err(ListError::rejected(format!("{at}: duplicate deny")));
        }
        deny.push(rule);
    }
    let issued_at = text(map, "issued_at", "document")?;
    let mut skipped = Vec::new();
    let mut clis: Vec<CliBlock> = Vec::new();
    let mut named = std::collections::BTreeSet::new();
    for (index, block) in array(map, "clis", "document")?.iter().enumerate() {
        let at = format!("clis[{index}]");
        let runtime_id = text(object(block, &at)?, "runtime_id", &at)?;
        if !named.insert(runtime_id.clone()) {
            return Err(ListError::rejected(format!(
                "{at}: duplicate runtime_id `{runtime_id}`"
            )));
        }
        clis.extend(parse_block(block, &at, &mut skipped)?);
    }
    let policies = match map.get("policies") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => super::policy::parse_signed_policies(value, "policies", &mut skipped)?,
    };
    let client = match map.get("client") {
        None | Some(Value::Null) => None,
        Some(value) => parse_client(value, &mut skipped),
    };
    Ok(ListDocument {
        schema: 1,
        sequence,
        expires_at,
        deny,
        issued_at,
        clis,
        policies,
        client,
        skipped,
    })
}

fn platform_json(row: &PlatformRow) -> Value {
    let mut map = Map::new();
    if let Some(models) = &row.fallback_models {
        map.insert(
            "fallback_models".into(),
            serde_json::json!({"default": models.default, "ids": models.ids}),
        );
    }
    if !row.egress_hosts.is_empty() {
        map.insert(
            "egress_hosts".into(),
            Value::Array(
                row.egress_hosts
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
    }
    if let Some(download) = &row.download {
        map.insert(
            "download".into(),
            serde_json::json!({"url": download.url, "size": download.size}),
        );
    }
    map.insert("os".into(), Value::String(row.os.clone()));
    map.insert("arch".into(), Value::String(row.arch.clone()));
    for (key, value) in [
        ("npm_platform_version", &row.npm_platform_version),
        ("archive_sri", &row.archive_sri),
        ("package_root", &row.package_root),
        ("manifest_sha256", &row.manifest_sha256),
        ("manifest_url", &row.manifest_url),
        ("replaces", &row.replaces),
    ] {
        if let Some(value) = value {
            map.insert(key.into(), Value::String(value.clone()));
        }
    }
    map.insert(
        "executable".into(),
        serde_json::json!({"relpath": row.executable.relpath, "sha256": row.executable.sha256}),
    );
    map.insert(
        "helpers".into(),
        Value::Array(
            row.helpers
                .iter()
                .map(|helper| {
                    serde_json::json!({
                        "name": helper.name,
                        "relpath": helper.relpath,
                        "sha256": helper.sha256,
                        "gates_nested_sandbox_off": helper.gates_nested_sandbox_off,
                    })
                })
                .collect(),
        ),
    );
    Value::Object(map)
}

pub fn render_document(document: &ListDocument) -> Vec<u8> {
    let clis: Vec<Value> = document
        .clis
        .iter()
        .map(|block| {
            let mut map = Map::new();
            map.insert("runtime_id".into(), Value::String(block.runtime_id.clone()));
            map.insert(
                "protocol_id".into(),
                Value::String(block.protocol_id.clone()),
            );
            map.insert(
                "min_version".into(),
                Value::String(block.min_version.clone()),
            );
            map.insert(
                "vendor_evidence_kind".into(),
                Value::String(block.vendor_evidence_kind.as_str().into()),
            );
            if let Some(package) = &block.npm_package {
                map.insert("npm_package".into(), Value::String(package.clone()));
            }
            map.insert(
                "versions".into(),
                Value::Array(
                    block
                        .versions
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "version": row.version,
                                "admission": row.admission,
                                "platforms": row.platforms.iter().map(platform_json).collect::<Vec<_>>(),
                            })
                        })
                        .collect(),
                ),
            );
            Value::Object(map)
        })
        .collect();
    let mut value = serde_json::json!({
        "schema": document.schema,
        "sequence": document.sequence,
        "expires_at": document.expires_at,
        "deny": document.deny.iter().map(|rule| serde_json::json!({"runtime_id": rule.runtime_id, "version": rule.version, "executable_sha256": rule.executable_sha256})).collect::<Vec<_>>(),
        "issued_at": document.issued_at,
        "clis": clis,
    });
    if !document.policies.is_empty() {
        value["policies"] = super::policy::policies_json(&document.policies);
    }
    if let Some(client) = &document.client {
        let notes = client.notes.iter().map(|note| {
            serde_json::json!({"runtime_id": note.runtime_id, "since": note.since, "en": note.en, "zh": note.zh})
        });
        value["client"] = serde_json::json!({
            "latest": client.latest,
            "min": client.min,
            "notes": notes.collect::<Vec<_>>(),
        });
    }
    serde_json::to_vec(&value).unwrap_or_default()
}
