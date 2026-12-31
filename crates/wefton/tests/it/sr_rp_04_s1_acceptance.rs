//! ACCEPTANCE:
use base64::Engine as _;
use ring::signature::KeyPair as _;
use wefton_contracts::runtime_list::{
    LAUNCH_UNVERIFIED, SCHEMA_UNREVIEWED, VERSION_DOWNGRADE,
    document::parse_document,
    resolve::{AdmissionKind, Target, resolve_launch},
    verify::{ListKey, open_envelope},
};
use wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for;

const TEST_KEY_ID: &str = "test-sr-rp-04-s1-key";
const COPILOT_RUNTIME: &str = "github.copilot";
const COPILOT_PROTOCOL: &str = "github.copilot.acp.v1";
const COPILOT_VERSION: &str = "1.0.104";
const CODEX_PROTOCOL: &str = "openai.codex.app-server.v2";
const MUSE_PROTOCOL: &str = "meta.muse.one-shot.v1";

struct FixtureKeys {
    pair: ring::signature::Ed25519KeyPair,
    public: Vec<u8>,
}

impl FixtureKeys {
    fn fresh() -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public = pair.public_key().as_ref().to_vec();
        Self { pair, public }
    }

    fn list_keys(&self) -> Vec<ListKey> {
        vec![ListKey {
            key_id: TEST_KEY_ID.into(),
            public_key: self.public.clone(),
        }]
    }

    fn envelope(&self, payload: &[u8]) -> Vec<u8> {
        let sig = self.pair.sign(payload);
        serde_json::to_vec(&serde_json::json!({
            "key_id": TEST_KEY_ID,
            "payload": base64::engine::general_purpose::STANDARD.encode(payload),
            "signature": base64::engine::general_purpose::STANDARD.encode(sig.as_ref()),
        }))
        .unwrap()
    }
}

fn sha_hex(data: &[u8]) -> String {
    use sha2::Digest as _;
    wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(data))
}

fn signed_list_json(
    copilot_sha: &str,
    copilot_version: &str,
    copilot_protocol: &str,
    codex_sha: &str,
    muse_sha: &str,
) -> serde_json::Value {
    serde_json::json!({
        "schema": 1,
        "sequence": 7,
        "issued_at": "2026-12-08T00:00:00Z",
        "expires_at": "2030-01-01T00:00:00Z",
        "deny": [],
        "clis": [
            {
                "runtime_id": COPILOT_RUNTIME, "protocol_id": copilot_protocol,
                "min_version": COPILOT_VERSION, "vendor_evidence_kind": "none",
                "versions": [{"version": copilot_version, "admission": "signed",
                    "platforms": [{"os": "linux", "arch": "x86_64", "helpers": [],
                        "executable": {"relpath": "bin/copilot", "sha256": copilot_sha}}]}]
            },
            {
                "runtime_id": "openai.codex", "protocol_id": CODEX_PROTOCOL,
                "min_version": "0.163.0", "vendor_evidence_kind": "npm-registry-signature",
                "npm_package": "@openai/codex",
                "versions": [{"version": "0.174.0", "admission": "signed",
                    "platforms": [{"os": "linux", "arch": "x86_64", "helpers": [],
                        "npm_platform_version": "0.174.0-linux-x64", "package_root": "package/vendor",
                        "executable": {"relpath": "bin/codex", "sha256": codex_sha}}]}]
            },
            {
                "runtime_id": "meta.muse", "protocol_id": MUSE_PROTOCOL,
                "min_version": "1.4.25-R9361.1", "vendor_evidence_kind": "meta-manifest-sha256",
                "versions": [{"version": "1.4.25-R9361.1", "admission": "signed",
                    "platforms": [{"os": "linux", "arch": "x86_64", "helpers": [],
                        "manifest_sha256": muse_sha, "manifest_url": "https://example.invalid/muse-manifest.json",
                        "executable": {"relpath": "bin/muse", "sha256": muse_sha}}]}]
            }
        ]
    })
}

fn copilot_sha() -> String {
    sha_hex(b"fake-copilot-acp-1.0.104")
}
fn codex_sha() -> String {
    sha_hex(b"fake-codex-0.174.0")
}
fn muse_sha() -> String {
    sha_hex(b"fake-muse-1.4.25")
}

fn parsed(version: &str, protocol: &str) -> wefton_contracts::runtime_list::document::ListDocument {
    let payload = serde_json::to_vec(&signed_list_json(
        &copilot_sha(),
        version,
        protocol,
        &codex_sha(),
        &muse_sha(),
    ))
    .unwrap();
    parse_document(&payload).expect("document parses")
}

/// Production codec check from `runtime_launch::resolve_admitted`.
fn production_has_codec(protocol: &str) -> bool {
    protocol_contract_for(protocol).is_some()
}

fn resolve(
    document: &wefton_contracts::runtime_list::document::ListDocument,
    runtime: &str,
    sha: &str,
) -> Result<
    wefton_contracts::runtime_list::resolve::ResolvedIdentity,
    wefton_contracts::runtime_list::resolve::Refusal,
> {
    resolve_launch(
        document,
        &[],
        &[],
        "sr-rp-04-s1-data-dir",
        Some("sr-rp-04-s1-machine"),
        &Target {
            runtime_id: runtime,
            os: "linux",
            arch: "x86_64",
        },
        sha,
        &production_has_codec,
    )
}

#[test]
fn copilot_acp_signed_row_is_admitted() {
    let keys = FixtureKeys::fresh();
    let payload = serde_json::to_vec(&signed_list_json(
        &copilot_sha(),
        COPILOT_VERSION,
        COPILOT_PROTOCOL,
        &codex_sha(),
        &muse_sha(),
    ))
    .unwrap();
    let opened =
        open_envelope(&keys.envelope(&payload), &keys.list_keys()).expect("envelope verifies");
    assert_eq!(opened, payload);
    let document = parse_document(&opened).expect("signed document parses");

    let resolved = resolve(&document, COPILOT_RUNTIME, &copilot_sha())
        .expect("test-signed Copilot ACP row must be admitted");
    assert_eq!(resolved.admission, AdmissionKind::Signed);
    assert_eq!(resolved.runtime_id, COPILOT_RUNTIME);
    assert_eq!(resolved.protocol_id, COPILOT_PROTOCOL);
    assert_eq!(resolved.version, COPILOT_VERSION);
    assert_eq!(resolved.executable_sha256, copilot_sha());
    assert_eq!(resolved.executable_relpath, "bin/copilot");

    // Codex and Muse one-shot admissions are unchanged.
    let codex =
        resolve(&document, "openai.codex", &codex_sha()).expect("signed Codex row still admitted");
    assert_eq!(codex.admission, AdmissionKind::Signed);
    assert_eq!(codex.protocol_id, CODEX_PROTOCOL);
    assert_eq!(codex.version, "0.174.0");
    let muse =
        resolve(&document, "meta.muse", &muse_sha()).expect("signed Muse row still admitted");
    assert_eq!(muse.admission, AdmissionKind::Signed);
    assert_eq!(muse.protocol_id, MUSE_PROTOCOL);
    assert_eq!(muse.version, "1.4.25-R9361.1");
}

#[test]
fn copilot_acp_unsigned_below_floor_and_wrong_protocol_are_refused() {
    let sha = copilot_sha();
    let document = parsed(COPILOT_VERSION, COPILOT_PROTOCOL);
    let unsigned = resolve(&document, COPILOT_RUNTIME, &sha_hex(b"unsigned-copilot"))
        .expect_err("unsigned Copilot row must be refused");
    assert_eq!(
        (unsigned.reason, unsigned.field.as_str()),
        (LAUNCH_UNVERIFIED, "binary_hash")
    );

    let payload = serde_json::to_vec(&signed_list_json(
        &sha,
        COPILOT_VERSION,
        COPILOT_PROTOCOL,
        &codex_sha(),
        &muse_sha(),
    ))
    .unwrap();
    let envelope = FixtureKeys::fresh().envelope(&payload);
    assert!(
        open_envelope(&envelope, &FixtureKeys::fresh().list_keys()).is_err(),
        "unknown signing key must not verify"
    );

    let refused = resolve(&parsed("1.0.0", COPILOT_PROTOCOL), COPILOT_RUNTIME, &sha)
        .expect_err("below-floor Copilot version must be refused");
    assert_eq!(
        (refused.reason, refused.field.as_str()),
        (VERSION_DOWNGRADE, "version")
    );

    let refused = resolve(
        &parsed(COPILOT_VERSION, "github.copilot.acp.v99"),
        COPILOT_RUNTIME,
        &sha,
    )
    .expect_err("wrong Copilot protocol id must be refused");
    assert_eq!(
        (refused.reason, refused.field.as_str()),
        (SCHEMA_UNREVIEWED, "protocol_id")
    );
}
