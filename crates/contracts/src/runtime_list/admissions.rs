use super::document::safe_relpath;
use super::{ListError, is_sha256_hex};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    LocalVerified,
    UserConfirmed,
}

impl LocalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalVerified => "local_verified",
            Self::UserConfirmed => "user_confirmed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedHelper {
    pub name: String,
    pub relpath: String,
    pub sha256: String,
}

/// Vendor evidence for a copy wefton fetched itself: setup verified the
/// staged bytes against the compiled reviewed release table before the copy
/// was admitted, and every launch re-measures the binary against the record.
/// Only a signed row that names the version without platform hashes accepts
/// it; a named row with hashes always wins.
pub const REVIEWED_TABLE_FETCH: &str = "reviewed-table-fetch";
/// The `keyid` of reviewed-table fetch evidence: the compiled table's name.
pub const REVIEWED_TABLE_KEYID: &str = "reviewed-releases";

/// Whether the evidence names a reviewed-table fetch: the fetch kind, the
/// table keyid, a well-formed archive SRI, and the https artifact URL the
/// copy was fetched from. Both admission and egress use this one shape.
pub fn is_reviewed_table_fetch(evidence: &VendorEvidence) -> bool {
    evidence.kind == REVIEWED_TABLE_FETCH
        && evidence.keyid == REVIEWED_TABLE_KEYID
        && evidence.npm_platform_version.is_empty()
        && evidence.signature.is_empty()
        && super::document::valid_archive_sri(&evidence.integrity)
        && evidence.package.starts_with("https://")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorEvidence {
    pub kind: String,
    pub package: String,
    pub npm_platform_version: String,
    pub integrity: String,
    pub keyid: String,
    /// The registry signature setup verified against the pinned vendor key,
    /// standard base64. Launch re-checks it before granting endpoints; a
    /// record without one names no verified artifact. Empty on records
    /// written before setup persisted it.
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAdmission {
    pub runtime_id: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub admission: LocalKind,
    pub executable_sha256: String,
    pub helpers: Vec<AdmittedHelper>,
    pub protocol_id: String,
    pub contract_digest: String,
    pub vendor_evidence: Option<VendorEvidence>,
    pub data_dir_identity: String,
    pub machine_id: Option<String>,
    pub actor: String,
    pub confirmed_warning: Option<String>,
    /// On Linux, the closure digest of the private, read-only copy of the
    /// verified package that this admission runs from; the copy is kept
    /// while a record names it. `None` where no copy is made.
    pub snapshot: Option<String>,
    pub admitted_at: String,
}

impl LocalAdmission {
    pub fn is_for(&self, runtime_id: &str, os: &str, arch: &str, sha256: &str) -> bool {
        self.runtime_id == runtime_id
            && self.os == os
            && self.arch == arch
            && self.executable_sha256 == sha256
    }
}

fn text(map: &Map<String, Value>, key: &str) -> Result<String, ListError> {
    match map.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        _ => Err(ListError::rejected(format!(
            "local admission: `{key}` must be a non-empty string"
        ))),
    }
}

fn parse_one(value: &Value) -> Result<LocalAdmission, ListError> {
    let map = value
        .as_object()
        .ok_or_else(|| ListError::rejected("local admission: must be an object"))?;
    let admission = match text(map, "admission")?.as_str() {
        "local_verified" => LocalKind::LocalVerified,
        "user_confirmed" => LocalKind::UserConfirmed,
        other => {
            return Err(ListError::rejected(format!(
                "local admission: unknown admission `{other}`"
            )));
        }
    };
    let executable_sha256 = text(map, "executable_sha256")?;
    if !is_sha256_hex(&executable_sha256) {
        return Err(ListError::rejected(
            "local admission: `executable_sha256` is not a sha256",
        ));
    }
    let mut helpers = Vec::new();
    for helper in map
        .get("helpers")
        .and_then(Value::as_array)
        .ok_or_else(|| ListError::rejected("local admission: `helpers` must be an array"))?
    {
        let helper = helper
            .as_object()
            .ok_or_else(|| ListError::rejected("local admission: helper must be an object"))?;
        let entry = AdmittedHelper {
            name: text(helper, "name")?,
            relpath: text(helper, "relpath")?,
            sha256: text(helper, "sha256")?,
        };
        if !safe_relpath(&entry.relpath) || !is_sha256_hex(&entry.sha256) {
            return Err(ListError::rejected("local admission: bad helper entry"));
        }
        helpers.push(entry);
    }
    let vendor_evidence = match map.get("vendor_evidence") {
        None | Some(Value::Null) => None,
        Some(Value::Object(evidence)) => Some(VendorEvidence {
            kind: text(evidence, "kind")?,
            package: text(evidence, "package")?,
            // Reviewed-table fetch evidence names no npm platform
            // version (the predicate requires the empty shape), so the
            // key must be present but may be empty. Anything else must
            // be a string.
            npm_platform_version: match evidence.get("npm_platform_version") {
                Some(Value::String(value)) => value.clone(),
                _ => {
                    return Err(ListError::rejected(
                        "local admission: `npm_platform_version` must be a string",
                    ));
                }
            },
            integrity: text(evidence, "integrity")?,
            keyid: text(evidence, "keyid")?,
            // Records written before setup persisted the registry
            // signature read as carrying none; they still resolve for
            // launch, but never yield verified endpoints.
            signature: match evidence.get("signature") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(signature)) => signature.clone(),
                Some(_) => {
                    return Err(ListError::rejected(
                        "local admission: `vendor_evidence.signature` must be a string",
                    ));
                }
            },
        }),
        Some(_) => {
            return Err(ListError::rejected(
                "local admission: `vendor_evidence` must be an object or null",
            ));
        }
    };
    let confirmed_warning = match map.get("confirmed_warning") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(ListError::rejected(
                "local admission: `confirmed_warning` must be a string or null",
            ));
        }
    };
    let snapshot = match map.get("snapshot") {
        None | Some(Value::Null) => None,
        Some(Value::String(digest)) if is_sha256_hex(digest) => Some(digest.clone()),
        Some(_) => {
            return Err(ListError::rejected(
                "local admission: `snapshot` must be a sha256 or null",
            ));
        }
    };
    let record = LocalAdmission {
        runtime_id: text(map, "runtime_id")?,
        version: text(map, "version")?,
        os: text(map, "os")?,
        arch: text(map, "arch")?,
        admission,
        executable_sha256,
        helpers,
        protocol_id: text(map, "protocol_id")?,
        contract_digest: text(map, "contract_digest")?,
        vendor_evidence,
        data_dir_identity: text(map, "data_dir_identity")?,
        machine_id: match map.get("machine_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
            _ => return Err(ListError::rejected("local admission: invalid machine_id")),
        },
        actor: text(map, "actor")?,
        confirmed_warning,
        snapshot,
        admitted_at: text(map, "admitted_at")?,
    };
    semver::Version::parse(&record.version)
        .map_err(|_| ListError::rejected("local admission: `version` is not a semantic version"))?;

    let consistent = match record.admission {
        LocalKind::LocalVerified => {
            record.vendor_evidence.is_some() && record.confirmed_warning.is_none()
        }
        LocalKind::UserConfirmed => {
            record.vendor_evidence.is_none()
                && record.confirmed_warning.is_some()
                && record.snapshot.is_none()
        }
    };
    if !consistent {
        return Err(ListError::rejected(
            "local admission: evidence and warning do not match the admission",
        ));
    }
    Ok(record)
}

pub fn parse_admissions(bytes: &[u8]) -> Result<Vec<LocalAdmission>, ListError> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| ListError::rejected("local admissions: not valid JSON"))?;
    value
        .as_array()
        .ok_or_else(|| ListError::rejected("local admissions: must be an array"))?
        .iter()
        .map(parse_one)
        .collect()
}

fn record_json(record: &LocalAdmission) -> Value {
    serde_json::json!({
        "runtime_id": record.runtime_id,
        "version": record.version,
        "os": record.os,
        "arch": record.arch,
        "admission": record.admission.as_str(),
        "executable_sha256": record.executable_sha256,
        "helpers": record.helpers.iter().map(|helper| serde_json::json!({
            "name": helper.name,
            "relpath": helper.relpath,
            "sha256": helper.sha256,
        })).collect::<Vec<_>>(),
        "protocol_id": record.protocol_id,
        "contract_digest": record.contract_digest,
        "vendor_evidence": record.vendor_evidence.as_ref().map(|evidence| serde_json::json!({
            "kind": evidence.kind,
            "package": evidence.package,
            "npm_platform_version": evidence.npm_platform_version,
            "integrity": evidence.integrity,
            "keyid": evidence.keyid,
            "signature": evidence.signature,
        })),
        "data_dir_identity": record.data_dir_identity,
        "machine_id": record.machine_id,
        "actor": record.actor,
        "confirmed_warning": record.confirmed_warning,
        "snapshot": record.snapshot,
        "admitted_at": record.admitted_at,
    })
}

pub fn render_admissions(records: &[LocalAdmission]) -> Vec<u8> {
    let mut bytes =
        serde_json::to_vec_pretty(&Value::Array(records.iter().map(record_json).collect()))
            .unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

pub fn upsert(records: &mut Vec<LocalAdmission>, record: LocalAdmission) {
    records.retain(|existing| {
        !(existing.is_for(
            &record.runtime_id,
            &record.os,
            &record.arch,
            &record.executable_sha256,
        ) && existing.version == record.version)
    });
    records.push(record);
}
