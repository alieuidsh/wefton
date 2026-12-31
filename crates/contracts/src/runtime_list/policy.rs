//! Runtime trust policies.
//!
//! A policy says, per runtime and platform, which vendor evidence admits a
//! release automatically: where the executable and its helpers sit inside the
//! vendor package, which registry package the vendor signs, and which network
//! hosts a verified runtime may reach where the platform can enforce a host
//! list (today the Windows launch through its egress relay). Where the
//! platform cannot enforce one (Linux, and launch backends without the
//! relay) an admitted runtime gets the project's network policy; a Linux
//! platform names no hosts. A policy carries no per-version
//! hashes. The hashes come from the vendor's own signed package at admission
//! time, so a new vendor release needs no new signed row.
//!
//! The reviewed policy set ships compiled into wefton. A signed runtime list
//! may add a policy for a runtime that has no compiled one; it can never
//! change or drop a compiled policy.
//!
//! Evidence levels:
//! - `npm-registry-signature`: the client verifies the npm registry signature
//!   over `<package>@<version>:<integrity>`, the archive digest, and every
//!   file of the installed package against the signed package, before the
//!   runtime runs. Fully automatic. On Linux the verified package is then
//!   copied, from the handles it was verified through and hashed as written,
//!   into a private read-only folder in wefton's data folder named by the
//!   package's digest; every probe and launch rehashes that copy and runs
//!   the executable and its helpers from it, never from the vendor folder.
//!   A copy is kept while an admission record names it, and the copy in
//!   use and the previous one are kept too. Windows makes no copy: the verified files stay open with read
//!   sharing only, so they cannot be written or renamed while held.
//!
//!   Threat model of the launch binding. In scope: sandboxed agents, which
//!   never see wefton's data folder and get the copied files only through
//!   read-only binds, and package updaters, which rewrite or rename files in
//!   the vendor folder; the copy closes both. Out of scope: other processes
//!   of the same OS user on the host, which can already debug or rewrite
//!   wefton itself.
//! - `meta-manifest-sha256`, `https-archive-sha512`, `https-binary-sha512`:
//!   the vendor publishes only checksums on its own host. These need a
//!   signed release row (or, later, a delegated release statement); the
//!   client never admits them from the checksum alone.
//! - `none`: no checkable evidence. The user decides per runtime (see
//!   [`UpdatePolicy`]).

use super::client::Skipped;
use super::document::{EvidenceKind, HelperEntry, is_dns_hostname, safe_relpath};
use super::{LIST_TOO_NEW, ListError};
use serde_json::{Map, Value};

pub const POLICY_JSON: &str = include_str!("../../assets/runtime-policies.json");

/// A helper file the policy expects next to the executable. Its hash comes
/// from the vendor package at admission time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyHelper {
    pub name: String,
    pub relpath: String,
    pub gates_nested_sandbox_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyPlatform {
    pub os: String,
    pub arch: String,
    /// A package published per platform (`@github/copilot-linux-x64`). The
    /// registry signs `<package>@<version>`.
    pub npm_package: Option<String>,
    /// A platform suffix on the umbrella package (`linux-x64`). The registry
    /// signs `<umbrella>@<version>-<suffix>`.
    pub npm_platform: Option<String>,
    pub package_root: Option<String>,
    pub executable: String,
    pub helpers: Vec<PolicyHelper>,
    pub egress_hosts: Vec<String>,
    /// A JSON file inside the package root whose `version` names the
    /// release. It lets the client verify the vendor package before it
    /// runs anything; the file itself is checked against the signed package.
    pub version_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePolicy {
    pub runtime_id: String,
    pub protocol_id: String,
    pub min_version: String,
    pub evidence: EvidenceKind,
    pub npm_package: Option<String>,
    pub platforms: Vec<PolicyPlatform>,
}

/// The npm coordinates the registry signs for one platform release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpmCoordinates {
    pub package: String,
    pub document_version: String,
    pub package_root: String,
}

impl RuntimePolicy {
    pub fn platform(&self, os: &str, arch: &str) -> Option<&PolicyPlatform> {
        self.platforms
            .iter()
            .find(|platform| platform.os == os && platform.arch == arch)
    }

    /// The vendor publishes only checksums on its own host; the checksum alone
    /// never admits a release.
    pub fn checksum_only(&self) -> bool {
        matches!(
            self.evidence,
            EvidenceKind::MetaManifestSha256
                | EvidenceKind::HttpsArchiveSha512
                | EvidenceKind::HttpsBinarySha512
        )
    }

    /// The client itself can verify this evidence end to end.
    pub fn client_verifiable(&self) -> bool {
        self.evidence == EvidenceKind::NpmRegistrySignature
    }
}

impl PolicyPlatform {
    pub fn npm_coordinates(&self, umbrella: Option<&str>, version: &str) -> Option<NpmCoordinates> {
        let package_root = self.package_root.clone()?;
        match (&self.npm_package, &self.npm_platform) {
            (Some(package), None) => Some(NpmCoordinates {
                package: package.clone(),
                document_version: version.to_owned(),
                package_root,
            }),
            (None, Some(suffix)) => Some(NpmCoordinates {
                package: umbrella?.to_owned(),
                document_version: format!("{version}-{suffix}"),
                package_root,
            }),
            _ => None,
        }
    }

    /// Whether recorded npm evidence names the package this platform signs for
    /// `version`. A per-platform package must match exactly; a suffixed
    /// umbrella package keeps the record rule admission has always written
    /// (`<umbrella>` and `<version>-...`).
    pub fn npm_evidence_matches(
        &self,
        umbrella: Option<&str>,
        version: &str,
        package: &str,
        document_version: &str,
    ) -> bool {
        match (&self.npm_package, &self.npm_platform) {
            (Some(expected), None) => expected == package && document_version == version,
            (None, Some(_)) => {
                umbrella == Some(package)
                    && document_version
                        .strip_prefix(version)
                        .is_some_and(|rest| rest.starts_with('-'))
            }
            _ => false,
        }
    }

    pub fn helper_entries(&self, hashes: &[(String, String)]) -> Vec<HelperEntry> {
        self.helpers
            .iter()
            .filter_map(|helper| {
                hashes
                    .iter()
                    .find(|(name, _)| name == &helper.name)
                    .map(|(_, sha256)| HelperEntry {
                        name: helper.name.clone(),
                        relpath: helper.relpath.clone(),
                        sha256: sha256.clone(),
                        gates_nested_sandbox_off: helper.gates_nested_sandbox_off,
                    })
            })
            .collect()
    }

    /// Helper templates in the shape the closure pinning code reads. The
    /// sha256 field is empty: the vendor package supplies the hash.
    pub fn helper_templates(&self) -> Vec<HelperEntry> {
        self.helpers
            .iter()
            .map(|helper| HelperEntry {
                name: helper.name.clone(),
                relpath: helper.relpath.clone(),
                sha256: String::new(),
                gates_nested_sandbox_off: helper.gates_nested_sandbox_off,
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

pub(super) fn known_keys(
    map: &Map<String, Value>,
    keys: &[&str],
    at: &str,
) -> Result<(), ListError> {
    match map.keys().find(|key| !keys.contains(&key.as_str())) {
        Some(key) => Err(ListError::too_new(format!("{at}: unknown key `{key}`"))),
        None => Ok(()),
    }
}

fn npm_name(name: &str) -> bool {
    let body = name.strip_prefix('@').unwrap_or(name);
    !name.is_empty()
        && name.len() <= 214
        && body.split('/').count() <= 2
        && body.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._".contains(&b))
        })
        && (name.starts_with('@') == body.contains('/'))
}

fn parse_platform(
    value: &Value,
    evidence: EvidenceKind,
    at: &str,
) -> Result<PolicyPlatform, ListError> {
    let map = value
        .as_object()
        .ok_or_else(|| ListError::rejected(format!("{at}: must be an object")))?;
    known_keys(
        map,
        &[
            "os",
            "arch",
            "npm_package",
            "npm_platform",
            "package_root",
            "executable",
            "helpers",
            "egress_hosts",
            "version_file",
        ],
        at,
    )?;
    let os = text(map, "os", at)?;
    let version_file = optional_text(map, "version_file", at)?;
    if version_file
        .as_deref()
        .is_some_and(|file| !safe_relpath(file))
    {
        return Err(ListError::rejected(format!(
            "{at}: `version_file` must be a plain relative path"
        )));
    }
    let arch = text(map, "arch", at)?;
    let executable = text(map, "executable", at)?;
    if !safe_relpath(&executable) {
        return Err(ListError::rejected(format!(
            "{at}: `executable` must be a plain relative path"
        )));
    }
    let package_root = optional_text(map, "package_root", at)?;
    if package_root
        .as_deref()
        .is_some_and(|root| !safe_relpath(root))
    {
        return Err(ListError::rejected(format!(
            "{at}: `package_root` must be a plain relative path"
        )));
    }
    let npm_package = optional_text(map, "npm_package", at)?;
    if npm_package.as_deref().is_some_and(|name| !npm_name(name)) {
        return Err(ListError::rejected(format!(
            "{at}: `npm_package` is not an npm package name"
        )));
    }
    let npm_platform = optional_text(map, "npm_platform", at)?;
    if npm_platform.as_deref().is_some_and(|suffix| {
        !suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return Err(ListError::rejected(format!(
            "{at}: `npm_platform` must be a plain platform suffix"
        )));
    }
    if evidence == EvidenceKind::NpmRegistrySignature
        && (package_root.is_none() || npm_package.is_some() == npm_platform.is_some())
    {
        return Err(ListError::rejected(format!(
            "{at}: an npm policy platform needs `package_root` and exactly one of `npm_package` or `npm_platform`"
        )));
    }
    let mut helpers: Vec<PolicyHelper> = Vec::new();
    let list = match map.get("helpers") {
        Some(Value::Array(list)) => list,
        _ => {
            return Err(ListError::rejected(format!(
                "{at}: `helpers` must be an array"
            )));
        }
    };
    for (index, helper) in list.iter().enumerate() {
        let where_ = format!("{at}.helpers[{index}]");
        let helper = helper
            .as_object()
            .ok_or_else(|| ListError::rejected(format!("{where_}: must be an object")))?;
        known_keys(
            helper,
            &["name", "relpath", "gates_nested_sandbox_off"],
            &where_,
        )?;
        let relpath = text(helper, "relpath", &where_)?;
        if !safe_relpath(&relpath) {
            return Err(ListError::rejected(format!(
                "{where_}: `relpath` must be a plain relative path"
            )));
        }
        let entry = PolicyHelper {
            name: text(helper, "name", &where_)?,
            relpath,
            gates_nested_sandbox_off: match helper.get("gates_nested_sandbox_off") {
                Some(Value::Bool(value)) => *value,
                _ => {
                    return Err(ListError::rejected(format!(
                        "{where_}: `gates_nested_sandbox_off` must be a boolean"
                    )));
                }
            },
        };
        if helpers
            .iter()
            .any(|other| other.name == entry.name || other.relpath == entry.relpath)
        {
            return Err(ListError::rejected(format!("{where_}: duplicate helper")));
        }
        helpers.push(entry);
    }
    let mut egress_hosts = Vec::new();
    if let Some(value) = map.get("egress_hosts") {
        let invalid = || ListError::rejected(format!("{at}: invalid egress host set"));
        let hosts = value.as_array().ok_or_else(invalid)?;
        if os != "windows" || hosts.is_empty() || hosts.len() > 32 {
            return Err(invalid());
        }
        for host in hosts {
            let host = host.as_str().ok_or_else(invalid)?;
            if !is_dns_hostname(host) || host.bytes().any(|b| b.is_ascii_uppercase()) {
                return Err(invalid());
            }
            egress_hosts.push(host.to_owned());
        }
        egress_hosts.sort_unstable();
        if egress_hosts.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(invalid());
        }
    }
    Ok(PolicyPlatform {
        os,
        arch,
        npm_package,
        npm_platform,
        package_root,
        executable,
        helpers,
        egress_hosts,
        version_file,
    })
}

fn parse_policy(value: &Value, at: &str) -> Result<RuntimePolicy, ListError> {
    let map = value
        .as_object()
        .ok_or_else(|| ListError::rejected(format!("{at}: must be an object")))?;
    known_keys(
        map,
        &[
            "runtime_id",
            "protocol_id",
            "min_version",
            "evidence",
            "npm_package",
            "platforms",
        ],
        at,
    )?;
    let word = text(map, "evidence", at)?;
    let evidence = EvidenceKind::parse(&word)
        .ok_or_else(|| ListError::too_new(format!("{at}: unknown evidence `{word}`")))?;
    let npm_package = optional_text(map, "npm_package", at)?;
    if npm_package.as_deref().is_some_and(|name| !npm_name(name)) {
        return Err(ListError::rejected(format!(
            "{at}: `npm_package` is not an npm package name"
        )));
    }
    let min_version = text(map, "min_version", at)?;
    semver::Version::parse(&min_version).map_err(|_| {
        ListError::rejected(format!("{at}: `{min_version}` is not a semantic version"))
    })?;
    let mut platforms: Vec<PolicyPlatform> = Vec::new();
    let list = match map.get("platforms") {
        Some(Value::Array(list)) if !list.is_empty() => list,
        _ => {
            return Err(ListError::rejected(format!(
                "{at}: `platforms` must be a non-empty array"
            )));
        }
    };
    for (index, platform) in list.iter().enumerate() {
        let platform = parse_platform(platform, evidence, &format!("{at}.platforms[{index}]"))?;
        if platform.npm_platform.is_some() && npm_package.is_none() {
            return Err(ListError::rejected(format!(
                "{at}.platforms[{index}]: `npm_platform` needs the policy `npm_package`"
            )));
        }
        if platforms
            .iter()
            .any(|other| other.os == platform.os && other.arch == platform.arch)
        {
            return Err(ListError::rejected(format!(
                "{at}.platforms[{index}]: duplicate platform"
            )));
        }
        platforms.push(platform);
    }
    Ok(RuntimePolicy {
        runtime_id: text(map, "runtime_id", at)?,
        protocol_id: text(map, "protocol_id", at)?,
        min_version,
        evidence,
        npm_package,
        platforms,
    })
}

/// Read a policy set in which nothing may be unknown.
pub fn parse_policies(value: &Value, at: &str) -> Result<Vec<RuntimePolicy>, ListError> {
    let mut skipped = Vec::new();
    let policies = parse_signed_policies(value, at, &mut skipped)?;
    match skipped.pop() {
        Some(part) => Err(ListError::rejected(part.detail)),
        None => Ok(policies),
    }
}

/// Read the policies of a signed list. One that uses a later key or word is
/// dropped whole: a policy widens what is admitted, so a condition in it that
/// this wefton cannot read must not be passed over.
pub(super) fn parse_signed_policies(
    value: &Value,
    at: &str,
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<RuntimePolicy>, ListError> {
    let list = value
        .as_array()
        .ok_or_else(|| ListError::rejected(format!("{at}: must be an array")))?;
    let mut policies: Vec<RuntimePolicy> = Vec::new();
    for (index, policy) in list.iter().enumerate() {
        let policy = match parse_policy(policy, &format!("{at}[{index}]")) {
            Err(error) if error.reason == LIST_TOO_NEW => {
                let named = policy.get("runtime_id").and_then(Value::as_str);
                skipped.push(Skipped {
                    runtime_id: named.unwrap_or("policy").to_owned(),
                    version: None,
                    min_version: None,
                    detail: error.detail,
                });
                continue;
            }
            read => read?,
        };
        if policies
            .iter()
            .any(|other| other.runtime_id == policy.runtime_id)
        {
            return Err(ListError::rejected(format!(
                "{at}[{index}]: duplicate runtime_id `{}`",
                policy.runtime_id
            )));
        }
        policies.push(policy);
    }
    Ok(policies)
}

/// The reviewed policy set compiled into this wefton.
pub fn compiled_policies() -> Result<Vec<RuntimePolicy>, ListError> {
    let value: Value = serde_json::from_str(POLICY_JSON)
        .map_err(|_| ListError::rejected("the compiled policy set is not valid JSON"))?;
    let map = value
        .as_object()
        .ok_or_else(|| ListError::rejected("the compiled policy set must be an object"))?;
    if map.get("schema").and_then(Value::as_u64) != Some(1) {
        return Err(ListError::rejected(
            "the compiled policy set: `schema` must be 1",
        ));
    }
    parse_policies(
        map.get("policies").unwrap_or(&Value::Null),
        "compiled policies",
    )
}

fn platform_json(platform: &PolicyPlatform) -> Value {
    let mut map = Map::new();
    map.insert("os".into(), Value::String(platform.os.clone()));
    map.insert("arch".into(), Value::String(platform.arch.clone()));
    for (key, value) in [
        ("npm_package", &platform.npm_package),
        ("npm_platform", &platform.npm_platform),
        ("package_root", &platform.package_root),
        ("version_file", &platform.version_file),
    ] {
        if let Some(value) = value {
            map.insert(key.into(), Value::String(value.clone()));
        }
    }
    map.insert(
        "executable".into(),
        Value::String(platform.executable.clone()),
    );
    map.insert(
        "helpers".into(),
        Value::Array(
            platform
                .helpers
                .iter()
                .map(|helper| {
                    serde_json::json!({
                        "name": helper.name,
                        "relpath": helper.relpath,
                        "gates_nested_sandbox_off": helper.gates_nested_sandbox_off,
                    })
                })
                .collect(),
        ),
    );
    if !platform.egress_hosts.is_empty() {
        map.insert(
            "egress_hosts".into(),
            Value::Array(
                platform
                    .egress_hosts
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
    }
    Value::Object(map)
}

pub fn policies_json(policies: &[RuntimePolicy]) -> Value {
    Value::Array(
        policies
            .iter()
            .map(|policy| {
                let mut map = Map::new();
                map.insert(
                    "runtime_id".into(),
                    Value::String(policy.runtime_id.clone()),
                );
                map.insert(
                    "protocol_id".into(),
                    Value::String(policy.protocol_id.clone()),
                );
                map.insert(
                    "min_version".into(),
                    Value::String(policy.min_version.clone()),
                );
                map.insert(
                    "evidence".into(),
                    Value::String(policy.evidence.as_str().into()),
                );
                if let Some(package) = &policy.npm_package {
                    map.insert("npm_package".into(), Value::String(package.clone()));
                }
                map.insert(
                    "platforms".into(),
                    Value::Array(policy.platforms.iter().map(platform_json).collect()),
                );
                Value::Object(map)
            })
            .collect(),
    )
}

/// How a runtime without checkable vendor evidence takes a new version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePolicy {
    /// Every new version needs the user's confirmation (the default).
    #[default]
    AskEachVersion,
    /// The user opted in once: new versions are admitted without asking and
    /// stay labelled unverified.
    AcceptAutomatically,
}

impl UpdatePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AskEachVersion => "ask",
            Self::AcceptAutomatically => "auto",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ask" => Some(Self::AskEachVersion),
            "auto" => Some(Self::AcceptAutomatically),
            _ => None,
        }
    }
}

pub fn parse_update_policies(
    bytes: &[u8],
) -> Result<std::collections::BTreeMap<String, UpdatePolicy>, ListError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| ListError::rejected("update policies: not valid JSON"))?;
    let map = value
        .as_object()
        .ok_or_else(|| ListError::rejected("update policies: must be an object"))?;
    map.iter()
        .map(|(runtime, setting)| {
            setting
                .as_str()
                .and_then(UpdatePolicy::parse)
                .map(|setting| (runtime.clone(), setting))
                .ok_or_else(|| {
                    ListError::rejected(format!("update policies: unknown setting for `{runtime}`"))
                })
        })
        .collect()
}

pub fn render_update_policies(
    policies: &std::collections::BTreeMap<String, UpdatePolicy>,
) -> Vec<u8> {
    let map: Map<String, Value> = policies
        .iter()
        .map(|(runtime, setting)| (runtime.clone(), Value::String(setting.as_str().into())))
        .collect();
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(map)).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// The outcome for a runtime version with no vendor evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnverifiedDecision {
    /// The user confirmed this exact file now.
    ConfirmedNow,
    /// The user opted into automatic updates for this runtime earlier.
    AcceptedAutomatically,
    /// The user must confirm this version.
    NeedsConfirmation,
}

/// Decide a version of a runtime that has no checkable evidence.
/// `confirmed_before` is true when the user already confirmed some earlier
/// version of the same runtime on this data dir: automatic acceptance only
/// ever continues an explicit first opt-in.
pub fn decide_unverified(
    setting: UpdatePolicy,
    confirm_flag: bool,
    confirmed_before: bool,
) -> UnverifiedDecision {
    if confirm_flag {
        return UnverifiedDecision::ConfirmedNow;
    }
    match setting {
        UpdatePolicy::AcceptAutomatically if confirmed_before => {
            UnverifiedDecision::AcceptedAutomatically
        }
        _ => UnverifiedDecision::NeedsConfirmation,
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
