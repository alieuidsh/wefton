use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use sha2::{Digest, Sha256, Sha512};
use wefton_contracts::runtime_list::policy::{NpmCoordinates, RuntimePolicy};

use super::runtime_evidence::{
    EvidenceOutcome, MAX_DOCUMENT, MAX_TARBALL, NPM_REGISTRY, NpmCheck, npm_evidence,
};
use super::runtime_fetch::{RuntimeFetchPort, read_list_file};

const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StagedKind {
    Npm,
    Meta,
    Archive,
    Binary,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StagedManifest {
    pub kind: Option<StagedKind>,
    pub runtime: Option<String>,
    pub package: Option<String>,
    pub platform_version: Option<String>,
    pub package_root: Option<String>,
    pub exe_relpath: Option<String>,
    pub sri: Option<String>,
    pub member: Option<String>,
    pub executable_sha256: Option<String>,
}

fn text(value: &serde_json::Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(serde_json::Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

impl StagedManifest {
    fn parse(bytes: &[u8]) -> Result<Self, ()> {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ())?;
        let kind = match text(&value, "kind").as_deref() {
            Some("npm-registry-signature") => StagedKind::Npm,
            Some("meta-manifest-sha256") => StagedKind::Meta,
            Some("https-archive-sha512") => StagedKind::Archive,
            Some("https-binary-sha512") => StagedKind::Binary,
            _ => return Err(()),
        };
        Ok(Self {
            kind: Some(kind),
            runtime: text(&value, "runtime"),
            package: text(&value, "package"),
            platform_version: text(&value, "platform_version"),
            package_root: text(&value, "package_root"),
            exe_relpath: text(&value, "exe_relpath"),
            sri: text(&value, "sri"),
            member: text(&value, "member"),
            executable_sha256: text(&value, "executable_sha256"),
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct StagedExpectation {
    pub runtime: String,
    pub kind: Option<StagedKind>,
    pub npm: Option<NpmCoordinates>,
    pub platform_version: Option<String>,
    pub package_root: Option<String>,
    pub exe_relpath: Option<String>,
    pub member: Option<String>,
}

impl StagedExpectation {
    // The display label stays suffixed for both layouts. Only the trusted
    // policy chooses what the registry signs, including on a first release.
    pub(crate) fn bind_npm(&mut self, policy: &RuntimePolicy, os: &str, arch: &str, version: &str) {
        let Some(platform) = policy.platform(os, arch) else {
            return;
        };
        let umbrella = policy.npm_package.as_deref();
        let Some(coords) = platform.npm_coordinates(umbrella, version) else {
            return;
        };
        let suffix = platform
            .npm_platform
            .as_deref()
            .or_else(|| coords.package.strip_prefix(umbrella?)?.strip_prefix('-'));
        let Some(suffix) = suffix else { return };
        let label = format!("{version}-{suffix}");
        if self.platform_version.as_ref().is_some_and(|p| p != &label) {
            return;
        }
        self.platform_version = Some(label);
        self.npm = Some(coords);
    }
}

pub(crate) fn policy_kind(runtime_id: &str) -> Option<StagedKind> {
    match runtime_id {
        "openai.codex" | "github.copilot" => Some(StagedKind::Npm),
        "meta.muse" => Some(StagedKind::Meta),
        "google.agy" | "pi.pi" => Some(StagedKind::Archive),
        "xai.grok" => Some(StagedKind::Binary),
        _ => None,
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StagedEvidence {
    registry: Option<Arc<[u8]>>,
    tarball: Option<Arc<[u8]>>,
    artifact: Option<Arc<[u8]>>,
    manifest: Option<StagedManifest>,
}

fn read_staged_file(
    dir: &Path,
    name: &str,
    max_bytes: u64,
    end: Instant,
) -> Result<Option<Vec<u8>>, ()> {
    let path = dir.join(name);
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => return Err(()),
        Ok(meta) if !meta.is_file() => return Err(()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    }
    match read_list_file(&path, max_bytes, end) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(_) => Err(()),
    }
}

impl StagedEvidence {
    pub(crate) fn load(dir: &Path, end: Instant) -> Result<Self, ()> {
        let meta = dir.symlink_metadata().map_err(|_| ())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(());
        }
        let manifest = match read_staged_file(dir, "vendor.json", MAX_MANIFEST, end)? {
            Some(bytes) => Some(StagedManifest::parse(&bytes)?),
            None => None,
        };
        let registry = read_staged_file(dir, "registry-document", MAX_DOCUMENT, end)?;
        let tarball = read_staged_file(dir, "tarball", MAX_TARBALL, end)?;
        let artifact = read_staged_file(dir, "artifact", MAX_TARBALL, end)?;
        Ok(Self {
            registry: registry.map(|bytes| Arc::from(bytes.into_boxed_slice())),
            tarball: tarball.map(|bytes| Arc::from(bytes.into_boxed_slice())),
            artifact: artifact.map(|bytes| Arc::from(bytes.into_boxed_slice())),
            manifest,
        })
    }

    pub(crate) fn verify_for_candidate(
        &self,
        expected: &StagedExpectation,
        npm_keys: &[wefton_contracts::runtime_list::verify::NpmKey],
        pinned_sha256: &str,
        end: Instant,
    ) -> Result<Option<String>, &'static str> {
        if super::host_probe::probe_now() >= end {
            return Err(wefton_contracts::runtime_list::VERSION_TIMEOUT);
        }
        let manifest = match &self.manifest {
            Some(manifest) => manifest,
            None => return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED),
        };
        if manifest.runtime.as_deref() != Some(expected.runtime.as_str())
            || manifest.kind != expected.kind
        {
            return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
        }
        match manifest.kind {
            Some(StagedKind::Npm) => {
                let (Some(package), Some(platform_version), Some(package_root), Some(exe)) = (
                    manifest.package.as_deref(),
                    manifest.platform_version.as_deref(),
                    manifest.package_root.as_deref(),
                    manifest.exe_relpath.as_deref(),
                ) else {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                };
                if !wefton_contracts::runtime_list::document::safe_relpath(exe)
                    || !wefton_contracts::runtime_list::document::safe_relpath(package_root)
                {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                let Some(coords) = &expected.npm else {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                };
                let registry = self
                    .registry
                    .as_deref()
                    .and_then(|raw| serde_json::from_slice::<serde_json::Value>(raw).ok())
                    .ok_or(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)?;
                if package != coords.package
                    || package_root != coords.package_root
                    || expected.platform_version.as_deref() != Some(platform_version)
                    || expected
                        .package_root
                        .as_deref()
                        .is_some_and(|root| root != package_root)
                    || expected
                        .exe_relpath
                        .as_deref()
                        .is_some_and(|rel| rel != exe)
                    || registry["name"].as_str() != Some(package)
                    || registry["version"].as_str() != Some(&coords.document_version)
                {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                let files = vec![(exe.to_owned(), pinned_sha256.to_owned())];
                match npm_evidence(
                    self,
                    npm_keys,
                    &NpmCheck {
                        package,
                        platform_version: &coords.document_version,
                        package_root,
                        files: &files,
                    },
                    end,
                ) {
                    EvidenceOutcome::Verified(_) => Ok(None),
                    _ => Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED),
                }
            }
            Some(StagedKind::Meta) => {
                let (Some(expected_digest), Some(artifact)) = (
                    manifest.executable_sha256.as_deref(),
                    self.artifact.as_deref(),
                ) else {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                };
                if !wefton_contracts::runtime_list::is_sha256_hex(expected_digest) {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                let actual = wefton_contracts::runtime_list::hex(&Sha256::digest(artifact));
                if actual != expected_digest || expected_digest != pinned_sha256 {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                Ok(None)
            }
            Some(StagedKind::Archive) => {
                let (Some(sri), Some(member), Some(tarball)) = (
                    manifest.sri.as_deref(),
                    manifest.member.as_deref(),
                    self.tarball.as_deref(),
                ) else {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                };
                if expected.runtime == "pi.pi" && member != "pi/pi" {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                if expected
                    .member
                    .as_deref()
                    .is_some_and(|name| name != member)
                {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                }
                verify_archive_member(tarball, sri, member, pinned_sha256, end)
            }
            Some(StagedKind::Binary) => {
                let (Some(sri), Some(artifact)) =
                    (manifest.sri.as_deref(), self.artifact.as_deref())
                else {
                    return Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED);
                };
                verify_binary_artifact(artifact, sri, pinned_sha256, end).map(|()| None)
            }
            None => Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED),
        }
    }
}

fn verify_archive_member(
    tarball: &[u8],
    sri: &str,
    member: &str,
    pinned_sha256: &str,
    end: Instant,
) -> Result<Option<String>, &'static str> {
    const FAILED: &str = wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED;
    const TIMEOUT: &str = wefton_contracts::runtime_list::VERSION_TIMEOUT;
    if super::host_probe::probe_now() >= end {
        return Err(TIMEOUT);
    }
    if !wefton_contracts::runtime_list::document::safe_relpath(member) {
        return Err(FAILED);
    }
    let digest = sri.strip_prefix("sha512-").ok_or(FAILED)?;
    let expected = base64::engine::general_purpose::STANDARD
        .decode(digest)
        .map_err(|_| FAILED)?;
    if expected.len() != 64 {
        return Err(FAILED);
    }
    if Sha512::digest(tarball).as_slice() != expected.as_slice() {
        return Err(FAILED);
    }
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let entries = archive.entries().map_err(|_| FAILED)?;
    let mut scanned: u64 = 0;
    let mut found = false;
    let mut package_version = None;
    for (index, entry) in entries.enumerate() {
        if super::host_probe::probe_now() >= end {
            return Err(TIMEOUT);
        }
        if index >= MAX_ARCHIVE_ENTRIES {
            return Err(FAILED);
        }
        let mut entry = entry.map_err(|_| FAILED)?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let path = entry.path().map_err(|_| FAILED)?.into_owned();
        let normalized = path
            .to_string_lossy()
            .strip_prefix("./")
            .unwrap_or(&path.to_string_lossy())
            .to_owned();
        // In the networkless version probe pi sees only its executable
        // and prints 0.0.0. Read the companion from these same SRI-checked
        // bytes, regardless of archive order.
        if member == "pi/pi" && normalized == "pi/package.json" {
            if package_version.is_some() || entry.size() > MAX_MANIFEST {
                return Err(FAILED);
            }
            let mut bytes = Vec::new();
            entry
                .take(MAX_MANIFEST + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| FAILED)?;
            scanned += bytes.len() as u64;
            if scanned > MAX_TARBALL || bytes.len() as u64 > MAX_MANIFEST {
                return Err(FAILED);
            }
            let doc: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
            if doc["name"] != "@earendil-works/pi-coding-agent" {
                return Err(FAILED);
            }
            let version = text(&doc, "version").ok_or(FAILED)?;
            wefton_contracts::runtime_list::resolve::parse_version(&version).map_err(|_| FAILED)?;
            package_version = Some(version);
            continue;
        }
        if normalized != member {
            let remaining = MAX_TARBALL.saturating_sub(scanned);
            let mut skip = (&mut entry).take(remaining.saturating_add(1));
            let mut buffer = [0u8; 65536];
            loop {
                if super::host_probe::probe_now() >= end {
                    return Err(TIMEOUT);
                }
                use std::io::Read as _;
                let read = skip.read(&mut buffer).map_err(|_| FAILED)?;
                if read == 0 {
                    break;
                }
                scanned = scanned.saturating_add(read as u64);
                if scanned > MAX_TARBALL {
                    return Err(FAILED);
                }
            }
            continue;
        }
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            if super::host_probe::probe_now() >= end {
                return Err(TIMEOUT);
            }
            use std::io::Read as _;
            let read = entry.read(&mut buffer).map_err(|_| FAILED)?;
            if read == 0 {
                break;
            }
            scanned = scanned.saturating_add(read as u64);
            if scanned > MAX_TARBALL {
                return Err(FAILED);
            }
            digest.update(&buffer[..read]);
        }
        if found || wefton_contracts::runtime_list::hex(&digest.finalize()) != pinned_sha256 {
            return Err(FAILED);
        }
        found = true;
    }
    if !found || (member == "pi/pi" && package_version.is_none()) {
        return Err(FAILED);
    }
    Ok(package_version)
}

fn verify_binary_artifact(
    artifact: &[u8],
    sri: &str,
    pinned_sha256: &str,
    end: Instant,
) -> Result<(), &'static str> {
    const FAILED: &str = wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED;
    const TIMEOUT: &str = wefton_contracts::runtime_list::VERSION_TIMEOUT;
    if super::host_probe::probe_now() >= end {
        return Err(TIMEOUT);
    }
    if artifact.is_empty() {
        return Err(FAILED);
    }
    let digest = sri.strip_prefix("sha512-").ok_or(FAILED)?;
    let expected = base64::engine::general_purpose::STANDARD
        .decode(digest)
        .map_err(|_| FAILED)?;
    if expected.len() != 64 {
        return Err(FAILED);
    }
    if Sha512::digest(artifact).as_slice() != expected.as_slice() {
        return Err(FAILED);
    }
    if wefton_contracts::runtime_list::hex(&Sha256::digest(artifact)) != pinned_sha256 {
        return Err(FAILED);
    }
    Ok(())
}

impl RuntimeFetchPort for StagedEvidence {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        let bytes = if url.starts_with(NPM_REGISTRY) && !url.contains("/-/") {
            self.registry.as_deref()
        } else {
            self.tarball.as_deref()
        };
        match bytes {
            Some(bytes) if bytes.len() as u64 <= max_bytes => Ok(bytes.to_vec()),
            Some(_) => Err("staged evidence exceeds the size limit".into()),
            None => Err("no staged evidence for the requested URL".into()),
        }
    }
}

pub(crate) fn candidate_fetch(
    staged: Option<&StagedEvidence>,
    default: Arc<dyn RuntimeFetchPort>,
) -> Arc<dyn RuntimeFetchPort> {
    match staged {
        Some(staged) => Arc::new(staged.clone()),
        None => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expectation(runtime: &str) -> StagedExpectation {
        StagedExpectation {
            runtime: runtime.to_owned(),
            kind: policy_kind(runtime),
            npm: None,
            platform_version: None,
            package_root: None,
            exe_relpath: None,
            member: None,
        }
    }

    #[test]
    fn supplied_staging_without_manifest_fails() {
        let empty = StagedEvidence::default();
        let end = Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(
            empty.verify_for_candidate(&expectation("github.copilot"), &[], &"a".repeat(64), end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        let expired = Instant::now() - std::time::Duration::from_secs(1);
        assert_eq!(
            empty.verify_for_candidate(
                &expectation("github.copilot"),
                &[],
                &"a".repeat(64),
                expired
            ),
            Err(wefton_contracts::runtime_list::VERSION_TIMEOUT)
        );
    }

    #[test]
    fn evidence_for_another_runtime_or_kind_never_verifies() {
        let end = Instant::now() + std::time::Duration::from_secs(60);
        let made = |runtime: &str, kind: &str| StagedEvidence {
            manifest: Some(StagedManifest {
                kind: Some(match kind {
                    "npm-registry-signature" => StagedKind::Npm,
                    "meta-manifest-sha256" => StagedKind::Meta,
                    "https-binary-sha512" => StagedKind::Binary,
                    _ => StagedKind::Archive,
                }),
                runtime: Some(runtime.to_owned()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let agy_archive = made("google.agy", "https-archive-sha512");
        assert_eq!(
            agy_archive.verify_for_candidate(
                &expectation("github.copilot"),
                &[],
                &"a".repeat(64),
                end
            ),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        let wrong_runtime = made("google.agy", "npm-registry-signature");
        assert_eq!(
            wrong_runtime.verify_for_candidate(
                &expectation("github.copilot"),
                &[],
                &"a".repeat(64),
                end
            ),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        let wrong_kind = made("xai.grok", "npm-registry-signature");
        assert_eq!(
            wrong_kind.verify_for_candidate(&expectation("xai.grok"), &[], &"a".repeat(64), end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        let binary_for_npm = made("github.copilot", "https-binary-sha512");
        assert_eq!(
            binary_for_npm.verify_for_candidate(
                &expectation("github.copilot"),
                &[],
                &"a".repeat(64),
                end
            ),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        assert_eq!(policy_kind("example.tool"), None);
        let unknown = made("example.tool", "npm-registry-signature");
        assert_eq!(
            unknown.verify_for_candidate(&expectation("example.tool"), &[], &"a".repeat(64), end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
    }

    #[test]
    fn staged_binary_artifact_verifies_sri_and_pinned_sha() {
        let bytes = b"grok-binary-bytes".to_vec();
        let sri = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&bytes))
        );
        let pinned = wefton_contracts::runtime_list::hex(&Sha256::digest(&bytes));
        let staged = StagedEvidence {
            manifest: Some(StagedManifest {
                kind: Some(StagedKind::Binary),
                runtime: Some("xai.grok".to_owned()),
                sri: Some(sri.clone()),
                ..Default::default()
            }),
            artifact: Some(Arc::from(bytes.clone().into_boxed_slice())),
            ..Default::default()
        };
        let end = Instant::now() + std::time::Duration::from_secs(60);
        assert!(
            staged
                .verify_for_candidate(&expectation("xai.grok"), &[], &pinned, end)
                .is_ok()
        );
        assert_eq!(
            staged.verify_for_candidate(&expectation("xai.grok"), &[], &"c".repeat(64), end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        let wrong_sri = StagedEvidence {
            manifest: Some(StagedManifest {
                kind: Some(StagedKind::Binary),
                runtime: Some("xai.grok".to_owned()),
                sri: Some(format!(
                    "sha512-{}",
                    base64::engine::general_purpose::STANDARD.encode(Sha512::digest(b"other"))
                )),
                ..Default::default()
            }),
            artifact: Some(Arc::from(bytes.into_boxed_slice())),
            ..Default::default()
        };
        assert_eq!(
            wrong_sri.verify_for_candidate(&expectation("xai.grok"), &[], &pinned, end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
        // A staged tarball is not binary evidence: Binary reads only the
        // artifact bytes, never the tarball.
        let swapped = StagedEvidence {
            manifest: Some(StagedManifest {
                kind: Some(StagedKind::Binary),
                runtime: Some("xai.grok".to_owned()),
                sri: Some(sri),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            swapped.verify_for_candidate(&expectation("xai.grok"), &[], &pinned, end),
            Err(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
        );
    }

    #[test]
    fn staged_binary_kind_loads_from_a_vendor_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bytes = b"grok-binary-bytes";
        let sri = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
        );
        std::fs::write(
            dir.path().join("vendor.json"),
            serde_json::json!({"kind": "https-binary-sha512", "sri": sri, "runtime": "xai.grok"})
                .to_string(),
        )
        .expect("write vendor.json");
        std::fs::write(dir.path().join("artifact"), bytes).expect("write artifact");
        let end = Instant::now() + std::time::Duration::from_secs(60);
        let staged = StagedEvidence::load(dir.path(), end).expect("loads");
        let pinned = wefton_contracts::runtime_list::hex(&Sha256::digest(bytes));
        assert!(
            staged
                .verify_for_candidate(&expectation("xai.grok"), &[], &pinned, end)
                .is_ok()
        );
    }

    #[test]
    fn policy_kind_matches_the_reviewed_pipeline_config() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let config_path = root.join("../../tools/runtime-list/clis.json");
        let raw = std::fs::read_to_string(&config_path)
            .unwrap_or_else(|_| panic!("read {}", config_path.display()));
        let config: serde_json::Value = serde_json::from_str(&raw).expect("clis.json parses");
        let clis = config["clis"].as_array().expect("clis is a list");
        assert!(!clis.is_empty());
        for cli in clis {
            let id = cli["runtime_id"].as_str().expect("runtime_id");
            let kind = cli["vendor_evidence_kind"].as_str().unwrap_or("none");
            let expected = match kind {
                "npm-registry-signature" => Some(StagedKind::Npm),
                "meta-manifest-sha256" => Some(StagedKind::Meta),
                "https-archive-sha512" => Some(StagedKind::Archive),
                "https-binary-sha512" => Some(StagedKind::Binary),
                _ => None,
            };
            assert_eq!(policy_kind(id), expected, "kind drift for {id}");
        }
        for id in [
            "openai.codex",
            "github.copilot",
            "meta.muse",
            "google.agy",
            "xai.grok",
            "pi.pi",
        ] {
            assert!(
                clis.iter().any(|cli| cli["runtime_id"] == id),
                "the table names {id}, which left clis.json"
            );
        }
    }

    #[test]
    fn grok_and_pi_have_distinct_reviewed_evidence_policies() {
        assert!(policy_kind("xai.grok").is_some());
        assert!(policy_kind("pi.pi").is_some());
        assert_ne!(policy_kind("xai.grok"), policy_kind("pi.pi"));
    }

    #[test]
    fn grok_binary_staged_evidence_checks_both_hashes() {
        let bytes = b"fixture";
        let sri = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
        );
        let value =
            format!(r#"{{"kind":"https-binary-sha512","runtime":"xai.grok","sri":"{sri}"}}"#);
        let staged = StagedEvidence {
            manifest: Some(StagedManifest::parse(value.as_bytes()).expect("binary manifest")),
            artifact: Some(Arc::from(&bytes[..])),
            ..Default::default()
        };
        let end = Instant::now() + std::time::Duration::from_secs(60);
        let sha = wefton_contracts::runtime_list::hex(&Sha256::digest(bytes));
        assert!(
            staged
                .verify_for_candidate(&expectation("xai.grok"), &[], &sha, end)
                .is_ok()
        );
        assert!(
            staged
                .verify_for_candidate(&expectation("xai.grok"), &[], &"0".repeat(64), end)
                .is_err()
        );
    }

    #[test]
    fn pi_archive_must_have_reviewed_member() {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(7);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "other", &b"fixture"[..])
            .unwrap();
        let encoder = tar.into_inner().unwrap();
        let archive = encoder.finish().unwrap();
        let sri = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&archive))
        );
        let manifest = format!(
            r#"{{"kind":"https-archive-sha512","runtime":"pi.pi","sri":"{sri}","member":"other"}}"#
        );
        let staged = StagedEvidence {
            manifest: Some(StagedManifest::parse(manifest.as_bytes()).unwrap()),
            tarball: Some(Arc::from(archive.into_boxed_slice())),
            ..Default::default()
        };
        let sha = wefton_contracts::runtime_list::hex(&Sha256::digest(b"fixture"));
        let end = Instant::now() + std::time::Duration::from_secs(60);
        assert!(
            staged
                .verify_for_candidate(&expectation("pi.pi"), &[], &sha, end)
                .is_err()
        );
    }
}
