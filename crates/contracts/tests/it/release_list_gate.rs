//! ACCEPTANCE:

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair};
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow, render_document,
};
use wefton_contracts::runtime_list::refresh::{check_release_list, rehearsal_hint};
use wefton_contracts::runtime_list::verify::ListKey;
use wefton_contracts::runtime_list::{LIST_EXPIRING, LIST_REJECTED, production_floor};

const EXPIRES_AT: &str = "2027-02-01T00:00:00Z";
const KEY_ID: &str = "release-gate-test";
const SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let adjusted = i64::from(month <= 2);
    let y = year - adjusted;
    let m = i64::from(month) - 3 + 12 * adjusted;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn test_key() -> (ListKey, Ed25519KeyPair) {
    let pair = Ed25519KeyPair::from_seed_unchecked(&SEED).unwrap();
    let key = ListKey {
        key_id: KEY_ID.into(),
        public_key: pair.public_key().as_ref().to_vec(),
    };
    (key, pair)
}

fn signed_envelope(pair: &Ed25519KeyPair, expires_at: &str) -> Vec<u8> {
    let mut document = production_floor().unwrap();
    document.sequence = 2;
    document.expires_at = expires_at.into();
    let payload = render_document(&document);
    let signature = pair.sign(&payload);
    let engine = base64::engine::general_purpose::STANDARD;
    serde_json::to_vec(&serde_json::json!({
        "key_id": KEY_ID,
        "payload": engine.encode(payload),
        "signature": engine.encode(signature.as_ref()),
    }))
    .unwrap()
}

fn at_remaining(remaining_secs: i64) -> SystemTime {
    let expiry = u64::try_from(days_from_civil(2027, 2, 1) * 86_400).unwrap();
    let now = expiry.checked_add_signed(-remaining_secs).unwrap();
    UNIX_EPOCH + Duration::from_secs(now)
}

fn check(remaining_secs: i64, envelope: &[u8], keys: &[ListKey]) -> Result<(), &'static str> {
    let floor = production_floor().unwrap();
    check_release_list(&floor, keys, envelope, at_remaining(remaining_secs)).map(|_| ())
}

#[test]
fn release_gate_refuses_lists_expiring_within_fourteen_days() {
    let (key, pair) = test_key();
    let envelope = signed_envelope(&pair, EXPIRES_AT);
    let keys = [key];
    assert_eq!(check(10 * 86_400, &envelope, &keys), Err(LIST_EXPIRING));
    assert_eq!(check(14 * 86_400, &envelope, &keys), Err(LIST_EXPIRING));
    assert_eq!(check(-1, &envelope, &keys), Err(LIST_EXPIRING));
    assert_eq!(check(14 * 86_400 + 1, &envelope, &keys), Ok(()));
    assert_eq!(check(20 * 86_400, &envelope, &keys), Ok(()));
}

#[test]
fn release_gate_refuses_lists_without_a_trusted_signature() {
    let (key, pair) = test_key();
    let envelope = signed_envelope(&pair, EXPIRES_AT);
    let keys = [key];
    assert_eq!(check(20 * 86_400, &envelope, &[]), Err(LIST_REJECTED));
    assert_eq!(check(20 * 86_400, b"{}", &keys), Err(LIST_REJECTED));
    let mut tampered: serde_json::Value = serde_json::from_slice(&envelope).unwrap();
    tampered["signature"] =
        serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode([0; 64]));
    let tampered = serde_json::to_vec(&tampered).unwrap();
    assert_eq!(check(20 * 86_400, &tampered, &keys), Err(LIST_REJECTED));
}

fn stand_in_block(manifest_url: &str) -> CliBlock {
    let digest = "96f7374832c726c7ca0f98eadc4edca2457fb30f2c896582fe79994ee5985758";
    CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: "meta.muse.one-shot.v1".into(),
        min_version: "1.4.14-R7309.1".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.4.28-R10562.1".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                replaces: None,
                manifest_sha256: Some(digest.into()),
                manifest_url: Some(manifest_url.into()),
                executable: FileEntry {
                    relpath: "muse".into(),
                    sha256: digest.into(),
                },
                helpers: Vec::new(),
                egress_hosts: Vec::new(),
                fallback_models: None,
            }],
        }],
    }
}

fn envelope_with(pair: &Ed25519KeyPair, extra: Option<CliBlock>) -> Vec<u8> {
    let mut document = production_floor().unwrap();
    document.sequence = 2;
    document.expires_at = EXPIRES_AT.into();
    if let Some(block) = extra {
        document.clis.push(block);
    }
    let payload = render_document(&document);
    let signature = pair.sign(&payload);
    let engine = base64::engine::general_purpose::STANDARD;
    serde_json::to_vec(&serde_json::json!({
        "key_id": KEY_ID,
        "payload": engine.encode(payload),
        "signature": engine.encode(signature.as_ref()),
    }))
    .unwrap()
}

#[test]
fn rehearsal_hint_names_only_rehearsal_rows() {
    let (_, pair) = test_key();
    assert!(!rehearsal_hint(&envelope_with(&pair, None)));
    assert!(!rehearsal_hint(&envelope_with(
        &pair,
        Some(stand_in_block(
            "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28&file=manifest.json"
        ))
    )));
    assert!(rehearsal_hint(&envelope_with(
        &pair,
        Some(stand_in_block("rehearsal://wefton-fresh/muse-stand-in"))
    )));
    assert!(!rehearsal_hint(b"not an envelope"));
    assert!(!rehearsal_hint(b"{}"));
}
