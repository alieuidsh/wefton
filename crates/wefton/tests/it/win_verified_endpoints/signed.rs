//! Signed local admission shared by the installed and retained Windows launch tests.
use std::sync::OnceLock;

use base64::Engine as _;
use ring::signature::KeyPair as _;
use std::path::{Path, PathBuf};
use wefton_contracts::runtime_list::admissions::{
    LocalAdmission, LocalKind, VendorEvidence, render_admissions,
};

pub(crate) const RUNTIME: &str = "openai.codex";
/// Above the compiled minimum (0.163.0) with no signed row, so resolve takes
/// the admission-record path instead of matching the host-less floor row.
pub(crate) const VERSION: &str = "0.171.0";
const PROTOCOL: &str = "openai.codex.app-server.v2";
const PACKAGE: &str = "@openai/codex";
/// The key id `local_npm_fixture` trusts for the fixture directory.
pub(crate) const FIXTURE_KEY_ID: &str = "wefton-test-npm-fixture";
/// The debug seam that carries the fixture trust to spawned children: it
/// names the directory holding `key.spki`. Named once here so the seeder and
/// every child-spawn helper agree.
pub(crate) const FIXTURE_ENV: &str = "WEFTON_TEST_NPM_FIXTURE";
/// Where a seeded data root keeps its fixture key.
pub(crate) const FIXTURE_DIR: &str = "npm-fixture";

/// The fixture-key directory of a seeded data root, or `None` when the data
/// root was not seeded (an opted-out fixture or no fixture at all).
pub(crate) fn fixture_trust(data_dir: &Path) -> Option<PathBuf> {
    let dir = data_dir.join(FIXTURE_DIR);
    dir.join("key.spki").is_file().then_some(dir)
}

/// The shared fixture signing key, one per test process: plain bytes only,
/// so the static holds no temp dir (statics are never dropped, so a
/// process-lifetime `TempDir` would leak into the per-run TMPDIR).
fn signing_key() -> &'static [u8] {
    static KEY: OnceLock<Vec<u8>> = OnceLock::new();
    KEY.get_or_init(|| {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            &rng,
        )
        .expect("verified-endpoints fixture key");
        pkcs8.as_ref().to_vec()
    })
}

fn keypair() -> ring::signature::EcdsaKeyPair {
    let rng = ring::rand::SystemRandom::new();
    ring::signature::EcdsaKeyPair::from_pkcs8(
        &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING,
        signing_key(),
        &rng,
    )
    .expect("verified-endpoints fixture key")
}

pub(crate) fn key_spki() -> Vec<u8> {
    wefton_contracts::runtime_list::verify::p256_spki_from_point(keypair().public_key().as_ref())
}

fn sign(package: &str, platform_version: &str, integrity: &str) -> String {
    let pair = keypair();
    let rng = ring::rand::SystemRandom::new();
    let message = format!("{package}@{platform_version}:{integrity}");
    let signature = pair
        .sign(&rng, message.as_bytes())
        .expect("fixture signature");
    base64::engine::general_purpose::STANDARD.encode(signature.as_ref())
}

pub(crate) fn digest_hex(label: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(label.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn seed(data_dir: &Path, binary: Option<&Path>, digest: String) {
    let fixture_dir = data_dir.join(FIXTURE_DIR);
    std::fs::create_dir_all(&fixture_dir).expect("verified-endpoints fixture dir");
    std::fs::write(fixture_dir.join("key.spki"), key_spki()).expect("fixture key.spki");
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let npm_suffix = if cfg!(windows) {
        "win32-x64"
    } else {
        "linux-x64"
    };
    let npm_platform_version = format!("{VERSION}-{npm_suffix}");
    let integrity = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode([11u8; 64])
    );
    let signature = sign(PACKAGE, &npm_platform_version, &integrity);
    let contract = digest_hex(PROTOCOL);
    let machine = wefton::app_entry::runtime_fetch::machine_id()
        .expect("machine identity is required for a verifiable admission fixture");
    let identity = std::fs::canonicalize(data_dir)
        .expect("fixture data dir exists")
        .to_str()
        .expect("fixture data dir is representable")
        .to_owned();
    let runtimes = data_dir.join("runtimes");
    std::fs::create_dir_all(&runtimes).expect("fixture runtimes dir");
    let mut registry = serde_json::json!({
        "version": 1,
        "runtimes": [{
            "id": RUNTIME,
            "state": "READY",
            "plugin_version": VERSION,
            "digest": digest,
        }]
    });
    if let Some(path) = binary {
        registry["runtimes"][0]["path"] = serde_json::json!(path);
    }
    std::fs::write(runtimes.join("registry.json"), registry.to_string())
        .expect("fixture registry.json");
    let record = LocalAdmission {
        runtime_id: RUNTIME.into(),
        version: VERSION.into(),
        os: os.into(),
        arch: arch.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: digest,
        helpers: Vec::new(),
        protocol_id: PROTOCOL.into(),
        contract_digest: contract,
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: PACKAGE.into(),
            npm_platform_version,
            integrity,
            keyid: FIXTURE_KEY_ID.into(),
            signature,
        }),
        data_dir_identity: identity,
        machine_id: Some(machine),
        actor: "human:test".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    };
    std::fs::write(
        runtimes.join("local-admissions.json"),
        render_admissions(std::slice::from_ref(&record)),
    )
    .expect("fixture local-admissions.json");
}
