use std::collections::BTreeSet;
use std::sync::Mutex;

use wefton_contracts::runtime_list::resolve::ResolvedIdentity;
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};

use crate::session_rpc::{CODEC_SCHEMA_HASH, ReviewedCodexIdentity, reviewed_codex_identity};

pub const CODE_MODE_HOST: &str = "codex-code-mode-host";
pub const BWRAP: &str = "bwrap";
pub const RG: &str = "rg";

static INTERNED: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

pub fn intern(value: &str) -> &'static str {
    let mut set = INTERNED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = set.get(value) {
        return found;
    }
    let leaked: &'static str = Box::leak(value.to_owned().into_boxed_str());
    set.insert(leaked);
    leaked
}

pub fn identity_from_resolved(resolved: &ResolvedIdentity) -> ReviewedCodexIdentity {
    identity_from_resolved_with_digest(resolved, None)
}

pub fn identity_from_resolved_with_digest(
    resolved: &ResolvedIdentity,
    contract_digest: Option<&str>,
) -> ReviewedCodexIdentity {
    let helper = |name: &str| {
        resolved
            .helpers
            .iter()
            .find(|helper| helper.name == name)
            .map_or("", |helper| intern(&helper.sha256))
    };
    ReviewedCodexIdentity {
        runtime_id: intern(&resolved.runtime_id),
        runtime_version: intern(&resolved.version),
        binary_hash: intern(&resolved.executable_sha256),
        linux_code_mode_host_hash: helper(CODE_MODE_HOST),
        linux_bwrap_hash: helper(BWRAP),
        linux_rg_hash: helper(RG),
        nested_gate_helpers: resolved
            .helpers
            .iter()
            .filter(|h| h.gates_nested_sandbox_off)
            .map(|h| intern(&h.name))
            .collect(),
        schema_hash: intern(contract_digest.unwrap_or(CODEC_SCHEMA_HASH)),
    }
}

pub fn unresolved_identity(runtime_id: &str) -> ReviewedCodexIdentity {
    ReviewedCodexIdentity {
        runtime_id: intern(runtime_id),
        runtime_version: "",
        binary_hash: "",
        linux_code_mode_host_hash: "",
        linux_bwrap_hash: "",
        linux_rg_hash: "",
        nested_gate_helpers: Vec::new(),
        schema_hash: CODEC_SCHEMA_HASH,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_rpc::reviewed_codex_identity;
    use wefton_contracts::runtime_list::document::HelperEntry;
    use wefton_contracts::runtime_list::resolve::AdmissionKind;

    #[test]
    fn floor_row_converts_to_the_reviewed_identity_and_strings_are_shared() {
        let floor = wefton_contracts::runtime_list::production_floor().unwrap();
        let block = floor.block("openai.codex").unwrap();
        let row = block
            .row_by_version("0.180.0", "linux", "x86_64")
            .unwrap()
            .unwrap();
        let resolved = ResolvedIdentity {
            runtime_id: block.runtime_id.clone(),
            protocol_id: block.protocol_id.clone(),
            version: "0.180.0".into(),
            admission: AdmissionKind::Signed,
            executable_sha256: row.executable.sha256.clone(),
            executable_relpath: row.executable.relpath.clone(),
            helpers: row.helpers.clone(),
            egress_hosts: row.egress_hosts.clone(),
            evidence_verifiable: true,
        };
        assert_eq!(identity_from_resolved(&resolved), reviewed_codex_identity());
        let a = intern("0.171.0");
        assert!(std::ptr::eq(a, intern(&String::from("0.171.0"))));
        let bare = ResolvedIdentity {
            helpers: vec![HelperEntry {
                name: RG.into(),
                relpath: "codex-path/rg".into(),
                sha256: "ab".into(),
                gates_nested_sandbox_off: false,
            }],
            ..resolved
        };
        let identity = identity_from_resolved(&bare);
        assert_eq!(
            (identity.linux_rg_hash, identity.linux_bwrap_hash),
            ("ab", "")
        );
        assert_eq!(unresolved_identity("openai.codex").binary_hash, "");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeIdentity {
    pub runtime_id: String,
    pub runtime_version: String,
    pub os: String,
    pub arch: String,
    pub binary_hash: String,
    pub schema_hash: Option<String>,
    pub protocol_id: Option<String>,
}

impl From<&ReviewedCodexIdentity> for RuntimeIdentity {
    fn from(value: &ReviewedCodexIdentity) -> Self {
        Self {
            runtime_id: value.runtime_id.into(),
            runtime_version: value.runtime_version.into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: value.binary_hash.into(),
            schema_hash: Some(value.schema_hash.into()),
            protocol_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeIdentityTable {
    entries: Vec<RuntimeIdentity>,
}

fn invalid(field: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("invalid {field}"),
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

impl RuntimeIdentityTable {
    pub fn from_json(json: &str) -> Result<Self, WeftonError> {
        let rows: serde_json::Value = serde_json::from_str(json).map_err(|_| invalid("json"))?;
        let rows = rows.as_array().ok_or_else(|| invalid("json"))?;
        let mut entries = vec![RuntimeIdentity::from(&reviewed_codex_identity())];
        for row in rows {
            let get = |field: &str| {
                row.get(field)
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| invalid(field))
            };
            let runtime_id = get("runtime_id")?;
            if runtime_id.is_empty() {
                return Err(invalid("runtime_id"));
            }
            let runtime_version = get("runtime_version")?;
            if runtime_version.is_empty() {
                return Err(invalid("runtime_version"));
            }
            let os = get("os")?;
            if os.is_empty() {
                return Err(invalid("os"));
            }
            let arch = get("arch")?;
            if arch.is_empty() {
                return Err(invalid("arch"));
            }
            if entries
                .iter()
                .any(|entry| entry.runtime_id == runtime_id && entry.os == os && entry.arch == arch)
            {
                return Err(invalid("runtime_id"));
            }
            let binary_hash = get("binary_hash")?;
            // An empty hash is allowed only for a runtime this release
            // cannot launch on the row's platform (LIVE-GROK 12-25 G-1:
            // the recorded Grok hash must be required, as for every
            // runtime setup offers). Unknown ids fail closed: admission,
            // not this table, judges ids the release never shipped.
            let unlaunchable =
                !wefton_contracts::runtime_list::aliases::launch_supported(runtime_id, os);
            if !(unlaunchable && binary_hash.is_empty())
                && (binary_hash.len() != 64
                    || !binary_hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
            {
                return Err(invalid("binary_hash"));
            }
            let schema_hash = match row.get("schema_hash") {
                None => None,
                Some(value) => Some(
                    value
                        .as_str()
                        .ok_or_else(|| invalid("schema_hash"))?
                        .to_owned(),
                ),
            };
            let protocol_id = match row.get("protocol_id") {
                None => None,
                Some(value) => {
                    let protocol = value.as_str().ok_or_else(|| invalid("protocol_id"))?;
                    if protocol.is_empty() {
                        return Err(invalid("protocol_id"));
                    }
                    Some(protocol.to_owned())
                }
            };
            entries.push(RuntimeIdentity {
                runtime_id: runtime_id.into(),
                runtime_version: runtime_version.into(),
                os: os.into(),
                arch: arch.into(),
                binary_hash: binary_hash.into(),
                schema_hash,
                protocol_id,
            });
        }
        Ok(Self { entries })
    }
    pub fn lookup(&self, runtime_id: &str) -> Option<&RuntimeIdentity> {
        self.entries
            .iter()
            .find(|entry| entry.runtime_id == runtime_id)
    }
    pub fn lookup_platform(
        &self,
        runtime_id: &str,
        os: &str,
        arch: &str,
    ) -> Option<&RuntimeIdentity> {
        self.entries
            .iter()
            .find(|entry| entry.runtime_id == runtime_id && entry.os == os && entry.arch == arch)
    }
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.runtime_id.as_str())
    }
    pub fn entries(&self) -> &[RuntimeIdentity] {
        &self.entries
    }
}

impl RuntimeIdentityTable {
    pub fn from_reviewed_json(identities: &str, releases: &str) -> Result<Self, WeftonError> {
        let rows: serde_json::Value =
            serde_json::from_str(identities).map_err(|_| invalid("identities"))?;
        let releases: serde_json::Value =
            serde_json::from_str(releases).map_err(|_| invalid("releases"))?;
        let releases = releases.as_array().ok_or_else(|| invalid("releases"))?;
        for row in rows.as_array().ok_or_else(|| invalid("identities"))? {
            let id = row["runtime_id"]
                .as_str()
                .ok_or_else(|| invalid("runtime_id"))?;
            let version = row["runtime_version"]
                .as_str()
                .ok_or_else(|| invalid("runtime_version"))?;
            let mut matches = releases
                .iter()
                .filter(|release| release["runtime_id"] == id);
            let release = matches.next().ok_or_else(|| invalid("release missing"))?;
            if matches.next().is_some() || release["version"].as_str() != Some(version) {
                return Err(invalid("reviewed identity version mismatch"));
            }
        }
        Self::from_json(identities)
    }
}

pub fn production_table() -> RuntimeIdentityTable {
    RuntimeIdentityTable::from_reviewed_json(
        include_str!("../data/reviewed_runtimes.json"),
        include_str!("../../artifacts/data/reviewed_releases.json"),
    )
    .expect("embedded reviewed runtime versions must match releases")
}
