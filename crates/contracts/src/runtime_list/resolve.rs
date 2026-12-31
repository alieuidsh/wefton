use super::admissions::{LocalAdmission, LocalKind};
use super::document::{CliBlock, EvidenceKind, HelperEntry, ListDocument, PlatformRow};
use super::policy::RuntimePolicy;
use super::verify::{NpmKey, verify_npm_signature};
use super::{
    LAUNCH_UNVERIFIED, SCHEMA_UNREVIEWED, VENDOR_EVIDENCE_FAILED, VERSION_DOWNGRADE,
    VERSION_REVOKED,
};
use std::cmp::Ordering;

pub fn parse_version(text: &str) -> Result<semver::Version, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty version".into());
    }
    semver::Version::parse(trimmed).map_err(|error| error.to_string())
}

/// Compare the version core first, then prereleases, the release and
/// finally Muse's numeric post-release build tuple. Ordinary SemVer
/// build metadata does not affect precedence.
pub fn compare_for(runtime_id: &str, a: &str, b: &str) -> Ordering {
    match (canonical_for(runtime_id, a), canonical_for(runtime_id, b)) {
        (Some(a), Some(b)) => a.0.cmp(&b.0).then_with(|| compare_pre(&a.1, &b.1)),
        _ => compare(a, b),
    }
}

/// Semver pre-release identifier order: numbers compare numerically
/// and sort below words, words compare lexically, and a shorter list
/// that is a prefix of a longer one is smaller.
fn compare_pre(a: &[String], b: &[String]) -> Ordering {
    for (left, right) in a.iter().zip(b.iter()) {
        let ordering = match (
            left.bytes().all(|byte| byte.is_ascii_digit()),
            right.bytes().all(|byte| byte.is_ascii_digit()),
        ) {
            (true, true) => left
                .trim_start_matches('0')
                .len()
                .cmp(&right.trim_start_matches('0').len())
                .then_with(|| {
                    left.trim_start_matches('0')
                        .cmp(right.trim_start_matches('0'))
                }),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => left.cmp(right),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    a.len().cmp(&b.len())
}

type VersionKey = ((u64, u64, u64, u8), Vec<String>);

fn canonical_for(runtime_id: &str, text: &str) -> Option<VersionKey> {
    let version = semver::Version::parse(text.trim()).ok()?;
    let mut pre: Vec<String> = version
        .pre
        .split('.')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    let rank = if pre.is_empty() {
        1
    } else if super::aliases::canonical_runtime_id(runtime_id) == "meta.muse" && is_build_mark(&pre)
    {
        pre[0].remove(0);
        2
    } else {
        0
    };
    Some(((version.major, version.minor, version.patch, rank), pre))
}

/// Whether a pre-release is exactly a Muse build mark: `R7309`,
/// `R7309.1`, and so on (an `R` followed by dot-separated numbers).
fn is_build_mark(pre: &[String]) -> bool {
    let Some(first) = pre.first() else {
        return false;
    };
    let Some(number) = first.strip_prefix('R') else {
        return false;
    };
    !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && pre[1..]
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

pub fn compare(a: &str, b: &str) -> Ordering {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Equality follows the same vendor order as minimums and updates.
pub fn same_version_for(runtime_id: &str, a: &str, b: &str) -> bool {
    compare_for(runtime_id, a, b) == Ordering::Equal
        && canonical_for(runtime_id, a).is_some()
        && canonical_for(runtime_id, b).is_some()
}

pub fn same_version(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionKind {
    Signed,
    LocalVerified,
    UserConfirmed,
}

impl AdmissionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signed => "signed",
            Self::LocalVerified => "local_verified",
            Self::UserConfirmed => "user_confirmed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIdentity {
    pub runtime_id: String,
    pub protocol_id: String,
    pub version: String,
    pub admission: AdmissionKind,
    pub executable_sha256: String,
    pub executable_relpath: String,
    pub helpers: Vec<HelperEntry>,
    pub egress_hosts: Vec<String>,
    /// Whether the vendor evidence behind this identity was verified:
    /// always true for a signed row; for a local record, whether setup's
    /// stored npm signature verifies against the pinned keys. Egress on
    /// every platform follows this one flag.
    pub evidence_verifiable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: &'static str,
    pub field: String,
}

impl Refusal {
    pub fn new(reason: &'static str, field: impl Into<String>) -> Self {
        Self {
            reason,
            field: field.into(),
        }
    }
}

pub fn template_row<'a>(
    block: &'a CliBlock,
    os: &str,
    arch: &str,
) -> Option<(&'a str, &'a PlatformRow)> {
    block
        .rows_for(os, arch)
        .into_iter()
        .max_by(|a, b| compare_for(&block.runtime_id, a.0, b.0))
}

pub fn npm_platform_version(
    template_version: &str,
    template: &PlatformRow,
    version: &str,
) -> Option<String> {
    let suffix = template
        .npm_platform_version
        .as_deref()?
        .strip_prefix(template_version)?
        .strip_prefix('-')?;
    Some(format!("{version}-{suffix}"))
}

fn signed_identity(block: &CliBlock, version: &str, row: &PlatformRow) -> ResolvedIdentity {
    ResolvedIdentity {
        runtime_id: block.runtime_id.clone(),
        protocol_id: block.protocol_id.clone(),
        version: version.to_owned(),
        admission: AdmissionKind::Signed,
        executable_sha256: row.executable.sha256.clone(),
        executable_relpath: row.executable.relpath.clone(),
        helpers: row.helpers.clone(),
        egress_hosts: row.egress_hosts.clone(),
        evidence_verifiable: true,
    }
}

/// Whether a local admission record still carries the evidence its runtime
/// requires. A trust policy, when present, decides the evidence kind and the
/// npm package the record must name; a checksum-only policy never accepts a
/// local record.
pub fn record_evidence_holds(
    block: &CliBlock,
    policy: Option<&RuntimePolicy>,
    record: &LocalAdmission,
) -> bool {
    let kind = policy.map_or(block.vendor_evidence_kind, |policy| policy.evidence);
    let platform = policy.and_then(|policy| policy.platform(&record.os, &record.arch));
    match (record.admission, kind) {
        (LocalKind::LocalVerified, EvidenceKind::NpmRegistrySignature) => {
            record.vendor_evidence.as_ref().is_some_and(|evidence| {
                let names_package = match (policy, platform) {
                    (Some(policy), Some(platform)) => platform.npm_evidence_matches(
                        policy.npm_package.as_deref(),
                        &record.version,
                        &evidence.package,
                        &evidence.npm_platform_version,
                    ),
                    (Some(_), None) => false,
                    (None, _) => {
                        Some(&evidence.package) == block.npm_package.as_ref()
                            && evidence
                                .npm_platform_version
                                .strip_prefix(&record.version)
                                .is_some_and(|rest| rest.starts_with('-'))
                    }
                };
                evidence.kind == EvidenceKind::NpmRegistrySignature.as_str()
                    && names_package
                    && evidence.integrity.starts_with("sha512-")
                    && !evidence.keyid.is_empty()
            })
        }
        (LocalKind::LocalVerified, EvidenceKind::MetaManifestSha256) => false,
        (
            LocalKind::LocalVerified,
            EvidenceKind::HttpsArchiveSha512 | EvidenceKind::HttpsBinarySha512,
        ) => reviewed_table_fetch_holds(block, record),
        (LocalKind::UserConfirmed, EvidenceKind::None) => {
            record.vendor_evidence.is_none() && record.confirmed_warning.is_some()
        }
        _ => false,
    }
}

/// Whether a fetched-copy record holds: the signed block names the record's
/// version but carries no platform hashes for it, and the record's evidence
/// names the reviewed-table fetch setup verified. A named row with hashes
/// keeps the old rule: no local record is accepted under it.
fn reviewed_table_fetch_holds(block: &CliBlock, record: &LocalAdmission) -> bool {
    let named = block
        .versions
        .iter()
        .any(|row| same_version_for(&block.runtime_id, &row.version, &record.version));
    let hashless = matches!(
        block.row_by_version(&record.version, &record.os, &record.arch),
        Ok(None)
    );
    named
        && hashless
        && record
            .vendor_evidence
            .as_ref()
            .is_some_and(super::admissions::is_reviewed_table_fetch)
}

/// Whether a local admission record carries vendor evidence that setup
/// verified: a local_verified record whose npm evidence names a
/// well-formed sha512 integrity for the verified artifact AND whose
/// stored registry signature verifies against the pinned vendor keys,
/// or a reviewed-table fetch record (setup verified the staged bytes
/// against the compiled table; [`record_evidence_holds`] still checks
/// the signed row names the version without hashes).
/// Launch trusts host-kept records once [`record_evidence_holds`]
/// passes, but egress on every platform additionally requires this:
/// a record with only a well-formed SRI string, or a signature that
/// does not verify, names no verified artifact, hence no verified
/// endpoints and no full network.
pub fn vendor_evidence_verifiable(record: &LocalAdmission, npm_keys: &[NpmKey]) -> bool {
    record.admission == LocalKind::LocalVerified
        && record.vendor_evidence.as_ref().is_some_and(|evidence| {
            if super::admissions::is_reviewed_table_fetch(evidence) {
                return true;
            }
            evidence.kind == EvidenceKind::NpmRegistrySignature.as_str()
                && super::document::valid_archive_sri(&evidence.integrity)
                && verify_npm_signature(
                    npm_keys,
                    &evidence.package,
                    &evidence.npm_platform_version,
                    &evidence.integrity,
                    &[(evidence.keyid.clone(), evidence.signature.clone())],
                )
                .is_some()
        })
}

fn record_identity(
    block: &CliBlock,
    policy: Option<&RuntimePolicy>,
    record: &LocalAdmission,
    npm_keys: &[NpmKey],
) -> ResolvedIdentity {
    if let Some(platform) = policy.and_then(|policy| policy.platform(&record.os, &record.arch)) {
        // Egress hosts come only from the reviewed policy, and only for a
        // release whose vendor evidence was verified: the stored registry
        // signature must verify against the pinned keys. A record without
        // that still resolves for launch, but carries no verified
        // endpoints.
        let verified = vendor_evidence_verifiable(record, npm_keys);
        return ResolvedIdentity {
            runtime_id: record.runtime_id.clone(),
            protocol_id: record.protocol_id.clone(),
            version: record.version.clone(),
            admission: match record.admission {
                LocalKind::LocalVerified => AdmissionKind::LocalVerified,
                LocalKind::UserConfirmed => AdmissionKind::UserConfirmed,
            },
            executable_sha256: record.executable_sha256.clone(),
            executable_relpath: platform.executable.clone(),
            egress_hosts: if verified {
                platform.egress_hosts.clone()
            } else {
                Vec::new()
            },
            evidence_verifiable: verified,
            helpers: record
                .helpers
                .iter()
                .map(|helper| HelperEntry {
                    name: helper.name.clone(),
                    relpath: helper.relpath.clone(),
                    sha256: helper.sha256.clone(),
                    gates_nested_sandbox_off: platform
                        .helpers
                        .iter()
                        .any(|gate| gate.name == helper.name && gate.gates_nested_sandbox_off),
                })
                .collect(),
        };
    }
    let template = template_row(block, &record.os, &record.arch).map(|(_, row)| row);
    let verified = vendor_evidence_verifiable(record, npm_keys);
    ResolvedIdentity {
        runtime_id: record.runtime_id.clone(),
        protocol_id: record.protocol_id.clone(),
        version: record.version.clone(),
        admission: match record.admission {
            LocalKind::LocalVerified => AdmissionKind::LocalVerified,
            LocalKind::UserConfirmed => AdmissionKind::UserConfirmed,
        },
        executable_sha256: record.executable_sha256.clone(),
        executable_relpath: template
            .map(|row| row.executable.relpath.clone())
            .unwrap_or_else(|| "bin/codex".into()),
        egress_hosts: Vec::new(),
        evidence_verifiable: verified,
        helpers: record
            .helpers
            .iter()
            .map(|helper| HelperEntry {
                name: helper.name.clone(),
                relpath: helper.relpath.clone(),
                sha256: helper.sha256.clone(),
                gates_nested_sandbox_off: template.is_some_and(|row| {
                    row.helpers
                        .iter()
                        .any(|gate| gate.name == helper.name && gate.gates_nested_sandbox_off)
                }),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    pub runtime_id: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
}

impl super::document::CliBlock {
    pub fn check_minimum(&self, version: &str) -> Result<(), Refusal> {
        if compare_for(&self.runtime_id, version, &self.min_version) == Ordering::Less {
            return Err(Refusal::new(VERSION_DOWNGRADE, "version"));
        }
        Ok(())
    }
}

/// Rules common to acquisition, admission and launch. Before a transfer
/// use the reviewed digest, when known. At launch use the actual pinned
/// digest, including for a superseded row in a replacement chain.
pub fn check_release(
    list: &ListDocument,
    target: &Target<'_>,
    version: &str,
    digest: &str,
) -> Result<(), Refusal> {
    let Target {
        runtime_id,
        os,
        arch,
    } = *target;
    let block = list
        .block(runtime_id)
        .ok_or_else(|| Refusal::new(LAUNCH_UNVERIFIED, "runtime_id"))?;
    if list
        .deny
        .iter()
        .any(|rule| rule.matches(runtime_id, version, digest))
    {
        return Err(Refusal::new(VERSION_REVOKED, "version"));
    }
    block.check_minimum(version)?;
    if list
        .policy(runtime_id)
        .is_some_and(|policy| compare_for(runtime_id, version, &policy.min_version).is_lt())
    {
        return Err(Refusal::new(VERSION_DOWNGRADE, "version"));
    }
    if !super::aliases::launch_supported(runtime_id, os)
        || (block.rows_for(os, arch).is_empty()
            && list.policy_platform(runtime_id, os, arch).is_none())
    {
        return Err(Refusal::new(super::PLATFORM_UNREVIEWED, "platform"));
    }
    Ok(())
}

pub fn pre_download_refusal(
    list: &ListDocument,
    target: &Target<'_>,
    version: &str,
) -> Option<Refusal> {
    let digest = list
        .block(target.runtime_id)
        .and_then(|block| block.row(version, target.os, target.arch))
        .map_or("", |row| row.executable.sha256.as_str());
    check_release(list, target, version, digest).err()
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_launch(
    list: &ListDocument,
    records: &[LocalAdmission],
    npm_keys: &[NpmKey],
    data_dir_identity: &str,
    machine_id: Option<&str>,
    target: &Target<'_>,
    sha256: &str,
    has_codec: &dyn Fn(&str) -> bool,
) -> Result<ResolvedIdentity, Refusal> {
    let (runtime_id, os, arch) = (target.runtime_id, target.os, target.arch);
    let block = list
        .block(runtime_id)
        .ok_or_else(|| Refusal::new(LAUNCH_UNVERIFIED, "runtime_id"))?;
    let policy = list.policy(runtime_id);
    if !has_codec(&block.protocol_id) {
        return Err(Refusal::new(SCHEMA_UNREVIEWED, "protocol_id"));
    }
    let signed = match block.row_by_hash(sha256, os, arch) {
        Ok(found) => found,
        Err(_) => return Err(Refusal::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence")),
    };
    if let Some((version, row)) = signed {
        check_release(list, target, version, sha256)?;
        return Ok(signed_identity(block, version, row));
    }
    let record = records
        .iter()
        .find(|record| {
            record.is_for(runtime_id, os, arch, sha256)
                && record.data_dir_identity == data_dir_identity
                && machine_id.is_some_and(|id| record.machine_id.as_deref() == Some(id))
        })
        .ok_or_else(|| Refusal::new(LAUNCH_UNVERIFIED, "binary_hash"))?;
    check_release(list, target, &record.version, sha256)?;
    match block.row_by_version(&record.version, os, arch) {
        Ok(Some(_)) => return Err(Refusal::new(LAUNCH_UNVERIFIED, "binary_hash")),
        Ok(None) => {}
        Err(_) => return Err(Refusal::new(VENDOR_EVIDENCE_FAILED, "vendor_evidence")),
    }
    if record.protocol_id != block.protocol_id {
        return Err(Refusal::new(SCHEMA_UNREVIEWED, "protocol_id"));
    }
    if !record_evidence_holds(block, policy, record) {
        return Err(Refusal::new(
            if block.vendor_evidence_kind == EvidenceKind::MetaManifestSha256 {
                VENDOR_EVIDENCE_FAILED
            } else {
                LAUNCH_UNVERIFIED
            },
            "vendor_evidence",
        ));
    }
    Ok(record_identity(block, policy, record, npm_keys))
}
