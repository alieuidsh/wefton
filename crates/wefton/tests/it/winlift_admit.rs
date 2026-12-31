use base64::Engine as _;
use ring::signature::KeyPair as _;
use wefton_contracts::runtime_list::{
    document::parse_document,
    refresh::load_envelope,
    resolve::{Target, resolve_launch},
    verify::{ListKey, open_envelope},
};

const TEST_KEY_ID: &str = "test-admit-key";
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

fn signed_list_json(codex_exe_sha: &str, muse_exe_sha: &str) -> serde_json::Value {
    let list = crate::harness::time_fmt::list_for_signing();
    serde_json::json!({
        "schema": 1,
        "sequence": 7,
        "issued_at": list.issued_at,
        "expires_at": list.expires_at,
        "deny": [],
        "clis": [
            {
                "runtime_id": "openai.codex",
                "protocol_id": CODEX_PROTOCOL,
                "min_version": "0.172.0",
                "vendor_evidence_kind": "npm-registry-signature",
                "npm_package": "@openai/codex",
                "versions": [{
                    "version": "0.174.0",
                    "admission": "signed",
                    "platforms": [{
                        "os": "windows",
                        "arch": "x86_64",
                        "npm_platform_version": "0.174.0-win32-x64",
                        "archive_sri": "sha512-test",
                        "package_root": "package/vendor",
                        "executable": {"relpath": "bin/codex.exe", "sha256": codex_exe_sha},
                        "helpers": []
                    }]
                }]
            },
            {
                "runtime_id": "meta.muse",
                "protocol_id": MUSE_PROTOCOL,
                "min_version": "1.4.25-R9361.1",
                "vendor_evidence_kind": "meta-manifest-sha256",
                "versions": [{
                    "version": "1.4.25-R9361.1",
                    "admission": "signed",
                    "platforms": [{
                        "os": "windows",
                        "arch": "x86_64",
                        "executable": {"relpath": "bin/muse.exe", "sha256": muse_exe_sha},
                        "manifest_sha256": muse_exe_sha,
                        "manifest_url": "https://api.meta.ai/muse-code/channels/muse-stable",
                        "helpers": []
                    }]
                }]
            }
        ]
    })
}

fn has_codec(protocol: &str) -> bool {
    protocol == CODEX_PROTOCOL || protocol == MUSE_PROTOCOL
}

#[test]
fn signed_owned_inputs() {
    let keys = FixtureKeys::fresh();
    let codex_sha = sha_hex(b"fake-codex-windows-0.174.0");
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let payload = serde_json::to_vec(&signed_list_json(&codex_sha, &muse_sha)).unwrap();
    let envelope = keys.envelope(&payload);
    let opened = open_envelope(&envelope, &keys.list_keys()).expect("fixture envelope verifies");
    assert_eq!(opened, payload);
    let document = parse_document(&opened).expect("signed document parses");
    let codex_block = document.block("openai.codex").expect("codex block present");
    let muse_block = document.block("meta.muse").expect("muse block present");
    assert_eq!(
        codex_block.vendor_evidence_kind.as_str(),
        "npm-registry-signature"
    );
    assert_eq!(
        muse_block.vendor_evidence_kind.as_str(),
        "meta-manifest-sha256"
    );
    let codex_row = codex_block
        .row_by_version("0.174.0", "windows", "x86_64")
        .unwrap()
        .expect("codex windows row present");
    assert_eq!(codex_row.executable.sha256, codex_sha);
    let muse_row = muse_block
        .row_by_version("1.4.25-R9361.1", "windows", "x86_64")
        .unwrap()
        .expect("muse windows row present");
    assert_eq!(muse_row.executable.sha256, muse_sha);
    let resolved = resolve_launch(
        &document,
        &[],
        &[],
        "owned-data-dir",
        Some("owned-machine"),
        &Target {
            runtime_id: "openai.codex",
            os: "windows",
            arch: "x86_64",
        },
        &codex_sha,
        &has_codec,
    )
    .expect("signed codex windows resolves");
    assert_eq!(resolved.executable_sha256, codex_sha);
    assert_eq!(resolved.protocol_id, CODEX_PROTOCOL);
    let resolved_muse = resolve_launch(
        &document,
        &[],
        &[],
        "owned-data-dir",
        Some("owned-machine"),
        &Target {
            runtime_id: "meta.muse",
            os: "windows",
            arch: "x86_64",
        },
        &muse_sha,
        &has_codec,
    )
    .expect("signed muse windows resolves");
    assert_eq!(resolved_muse.executable_sha256, muse_sha);
    assert_eq!(resolved_muse.protocol_id, MUSE_PROTOCOL);
}

#[test]
fn tampered_or_unsigned() {
    let keys = FixtureKeys::fresh();
    let codex_sha = sha_hex(b"fake-codex-windows-0.174.0");
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let payload = serde_json::to_vec(&signed_list_json(&codex_sha, &muse_sha)).unwrap();
    let envelope = keys.envelope(&payload);
    let mut tampered = envelope.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert!(
        open_envelope(&tampered, &keys.list_keys()).is_err(),
        "tampered envelope must not verify"
    );
    let other = FixtureKeys::fresh();
    assert!(
        open_envelope(&envelope, &other.list_keys()).is_err(),
        "unknown key must not verify"
    );
    let document = parse_document(&payload).expect("document parses");
    let wrong_sha = sha_hex(b"different-binary");
    assert!(
        resolve_launch(
            &document,
            &[],
            &[],
            "owned-data-dir",
            Some("owned-machine"),
            &Target {
                runtime_id: "openai.codex",
                os: "windows",
                arch: "x86_64",
            },
            &wrong_sha,
            &has_codec
        )
        .is_err(),
        "unsigned hash must not resolve and must not write Ready"
    );
}

#[test]
fn mismatched_closure() {
    let keys = FixtureKeys::fresh();
    let codex_sha = sha_hex(b"fake-codex-windows-0.174.0");
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let mut doc = signed_list_json(&codex_sha, &muse_sha);
    doc["clis"][0]["versions"][0]["platforms"][0]["helpers"] = serde_json::json!([
        {"name": "rg", "relpath": "codex-path/rg.exe", "sha256": sha_hex(b"expected-rg"), "gates_nested_sandbox_off": false}
    ]);
    let payload = serde_json::to_vec(&doc).unwrap();
    let envelope = keys.envelope(&payload);
    let opened = open_envelope(&envelope, &keys.list_keys()).expect("envelope verifies");
    let document = parse_document(&opened).expect("document parses");
    let row = document
        .block("openai.codex")
        .unwrap()
        .row_by_version("0.174.0", "windows", "x86_64")
        .unwrap()
        .unwrap();
    assert_eq!(row.helpers.len(), 1);
    let local_rg = sha_hex(b"different-rg-bytes");
    assert_ne!(
        row.helpers[0].sha256, local_rg,
        "companion mismatch must be detected before probe"
    );
    assert!(
        resolve_launch(
            &document,
            &[],
            &[],
            "owned-data-dir",
            Some("owned-machine"),
            &Target {
                runtime_id: "openai.codex",
                os: "windows",
                arch: "x86_64",
            },
            &sha_hex(b"tampered-exe"),
            &has_codec
        )
        .is_err(),
        "mismatched binary must not resolve"
    );
}

#[test]
fn wrong_scope_no_write() {
    let signed_sha = sha_hex(b"signed-0.174.0-binary");
    let codex_sha = sha_hex(b"unlisted-0.173.0-binary");
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let payload = serde_json::to_vec(&signed_list_json(&signed_sha, &muse_sha)).unwrap();
    let document = parse_document(&payload).expect("document parses");
    let record_value = serde_json::json!({
        "runtime_id": "openai.codex",
        "version": "0.173.0",
        "os": "windows",
        "arch": "x86_64",
        "admission": "local_verified",
        "executable_sha256": codex_sha,
        "helpers": [],
        "protocol_id": CODEX_PROTOCOL,
        "contract_digest": "test-digest",
        "vendor_evidence": {
            "kind": "npm-registry-signature",
            "package": "@openai/codex",
            "npm_platform_version": "0.173.0-win32-x64",
            "integrity": "sha512-test",
            "keyid": "test-key"
        },
        "data_dir_identity": "correct-data-dir",
        "machine_id": "correct-machine",
        "actor": "human:owner",
        "confirmed_warning": null,
        "admitted_at": "2026-12-08T00:00:00Z"
    });
    let record_bytes = serde_json::to_vec(&serde_json::json!([record_value])).unwrap();
    let records = wefton_contracts::runtime_list::admissions::parse_admissions(&record_bytes)
        .expect("record parses");
    assert!(
        resolve_launch(
            &document,
            &records,
            &[],
            "wrong-data-dir",
            Some("correct-machine"),
            &Target {
                runtime_id: "openai.codex",
                os: "windows",
                arch: "x86_64",
            },
            &codex_sha,
            &has_codec
        )
        .is_err(),
        "wrong scope must refuse without writing Ready"
    );
    assert!(
        resolve_launch(
            &document,
            &records,
            &[],
            "correct-data-dir",
            Some("wrong-machine"),
            &Target {
                runtime_id: "openai.codex",
                os: "windows",
                arch: "x86_64",
            },
            &codex_sha,
            &has_codec
        )
        .is_err(),
        "wrong machine must refuse without writing Ready"
    );
    let ok = resolve_launch(
        &document,
        &records,
        &[],
        "correct-data-dir",
        Some("correct-machine"),
        &Target {
            runtime_id: "openai.codex",
            os: "windows",
            arch: "x86_64",
        },
        &codex_sha,
        &has_codec,
    )
    .expect("correct scope resolves");
    assert_eq!(ok.executable_sha256, codex_sha);
}

#[test]
fn no_policy_raise() {
    let record_value = serde_json::json!({
        "runtime_id": "openai.codex",
        "version": "0.174.0",
        "os": "windows",
        "arch": "x86_64",
        "admission": "local_verified",
        "executable_sha256": sha_hex(b"fake-codex-windows-0.174.0"),
        "helpers": [],
        "protocol_id": CODEX_PROTOCOL,
        "contract_digest": "test-digest",
        "vendor_evidence": {
            "kind": "npm-registry-signature",
            "package": "@openai/codex",
            "npm_platform_version": "0.174.0-win32-x64",
            "integrity": "sha512-test",
            "keyid": "test-key"
        },
        "data_dir_identity": "owned-data-dir",
        "machine_id": "owned-machine",
        "actor": "human:owner",
        "confirmed_warning": null,
        "admitted_at": "2026-12-08T00:00:00Z"
    });
    let parsed = wefton_contracts::runtime_list::admissions::parse_admissions(
        &serde_json::to_vec(&serde_json::json!([record_value.clone()])).unwrap(),
    )
    .expect("record parses");
    assert_eq!(parsed.len(), 1);
    let rendered = wefton_contracts::runtime_list::admissions::render_admissions(&parsed);
    let back = serde_json::from_slice::<serde_json::Value>(&rendered).unwrap();
    let keys: Vec<String> = back[0].as_object().unwrap().keys().cloned().collect();
    for forbidden in ["sandbox", "policy", "policy_revision", "sandbox_mode"] {
        assert!(
            !keys.iter().any(|k| k == forbidden),
            "admission must never raise policy field {forbidden}"
        );
    }
    let rendered_text = String::from_utf8(rendered).unwrap();
    assert!(
        !rendered_text.contains("sandbox"),
        "admission record must not alter project sandbox mode"
    );
}

#[test]
fn existing_probe_parity() {
    let floor = wefton_contracts::runtime_list::production_floor().expect("floor parses");
    let block = floor.block("openai.codex").expect("linux floor has codex");
    let row = block
        .row_by_version("0.163.0", "linux", "x86_64")
        .unwrap()
        .expect("linux row present");
    assert_eq!(
        row.executable.sha256,
        "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215"
    );
    let resolved = resolve_launch(
        &floor,
        &[],
        &[],
        "linux-data-dir",
        None,
        &Target {
            runtime_id: "openai.codex",
            os: "linux",
            arch: "x86_64",
        },
        "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215",
        &|protocol| protocol == CODEX_PROTOCOL,
    )
    .expect("existing linux probe parity holds");
    assert_eq!(resolved.version, "0.163.0");
    let keys = FixtureKeys::fresh();
    let codex_sha = sha_hex(b"fake-codex-windows-0.174.0");
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let payload = serde_json::to_vec(&signed_list_json(&codex_sha, &muse_sha)).unwrap();
    let envelope = keys.envelope(&payload);
    let floor_doc = wefton_contracts::runtime_list::production_floor().expect("floor");
    // A list is refused only for its signature, sequence, date or
    // form, so what keeps a fixture out of production is its key.
    load_envelope(
        &floor_doc,
        &wefton_contracts::runtime_list::verify::production_list_keys(),
        &envelope,
    )
    .expect_err("fixture envelope must not verify against production keys");
}

#[test]
fn meta_manifest_mismatch_rejected() {
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let mut doc = signed_list_json(&sha_hex(b"fake-codex"), &muse_sha);
    doc["clis"][1]["versions"][0]["platforms"][0]["manifest_sha256"] =
        serde_json::json!(sha_hex(b"different-manifest"));
    let payload = serde_json::to_vec(&doc).unwrap();
    let error = parse_document(&payload).expect_err("manifest SHA mismatch must reject");
    assert_eq!(
        error.reason,
        wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
        "{error}"
    );
    let mut doc2 = signed_list_json(&sha_hex(b"fake-codex"), &muse_sha);
    doc2["clis"][1]["versions"][0]["platforms"][0]
        .as_object_mut()
        .unwrap()
        .remove("manifest_sha256");
    let error = parse_document(&serde_json::to_vec(&doc2).unwrap())
        .expect_err("missing manifest SHA must reject");
    assert_eq!(
        error.reason,
        wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
        "{error}"
    );
}

#[test]
fn meta_manifest_roundtrip() {
    let muse_sha = sha_hex(b"fake-muse-windows-1.4.25");
    let payload = serde_json::to_vec(&signed_list_json(&sha_hex(b"c"), &muse_sha)).unwrap();
    let doc = parse_document(&payload).expect("parses");
    let row = doc
        .block("meta.muse")
        .unwrap()
        .row_by_version("1.4.25-R9361.1", "windows", "x86_64")
        .unwrap()
        .unwrap();
    assert_eq!(row.manifest_sha256.as_deref(), Some(muse_sha.as_str()));
    let rendered = wefton_contracts::runtime_list::document::render_document(&doc);
    let back = parse_document(&rendered).expect("roundtrip");
    assert_eq!(
        back.block("meta.muse")
            .unwrap()
            .row_by_version("1.4.25-R9361.1", "windows", "x86_64")
            .unwrap()
            .unwrap()
            .manifest_sha256
            .as_deref(),
        Some(muse_sha.as_str())
    );
}
