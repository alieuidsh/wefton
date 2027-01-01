use super::admissions::{
    AdmittedHelper, LocalAdmission, LocalKind, REVIEWED_TABLE_FETCH, REVIEWED_TABLE_KEYID,
    VendorEvidence, parse_admissions, render_admissions, upsert,
};
use super::document::{ListDocument, parse_document, render_document};
use super::merge::{merge, merge_reported};
use super::refresh::{Fetched, ListSource, NO_SOURCE, decide_at_durable, load_envelope};
use super::resolve::{AdmissionKind, Target, compare, resolve_launch};
use super::verify::{
    ListKey, NpmKey, open_envelope, p256_spki_from_point, production_list_keys,
    production_npm_keys, verify_npm_signature,
};
use super::*;
use base64::Engine as _;
use ring::signature::KeyPair as _;

mod future;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

struct TestSigner {
    pair: ring::signature::Ed25519KeyPair,
    key_id: String,
}

impl TestSigner {
    fn new(key_id: &str) -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Self {
            pair: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap(),
            key_id: key_id.into(),
        }
    }
    fn key(&self) -> ListKey {
        ListKey {
            key_id: self.key_id.clone(),
            public_key: self.pair.public_key().as_ref().to_vec(),
        }
    }
    fn envelope(&self, payload: &[u8]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "key_id": self.key_id,
            "payload": b64(payload),
            "signature": b64(self.pair.sign(payload).as_ref()),
        }))
        .unwrap()
    }
}

fn floor() -> ListDocument {
    production_floor().unwrap()
}

fn list_time() -> std::time::SystemTime {
    // 2026-11-23, within the signed test lists' validity windows.
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_795_392_000)
}

fn newer_document() -> ListDocument {
    let mut document = floor();
    document.issued_at = "2026-11-22T00:00:00Z".into();
    document.expires_at = "2027-01-01T00:00:00Z".into();
    let block = &mut document.clis[0];
    let mut row = block.versions[0].clone();
    row.version = "0.171.0".into();
    row.platforms.retain(|platform| platform.os == "linux");
    let platform = &mut row.platforms[0];
    platform.npm_platform_version = Some("0.171.0-linux-x64".into());
    platform.executable.sha256 =
        "b76a027d6b210f9a8da7aaf321dd235c700f0ef7a794d4a5314b9af6c134f0f0".into();
    block.versions.push(row);
    document
}

#[test]
fn production_floor_pins_the_reviewed_0_163_0_row_and_keys() {
    let floor = floor();
    assert_eq!(floor.schema, 1);
    // Sequence 0: the follower's first real list is sequence 1, and clients
    // require strictly increasing sequences. A floor of 1 would refuse it.
    assert_eq!(floor.sequence, 0);
    // THE FIRST USE: the packed floor holds the accepted rows per
    // first-release runtime so a fresh install can set every runtime up
    // from the binary; the first-release rows stay beside today's rows.
    let ids: Vec<&str> = floor
        .clis
        .iter()
        .map(|block| block.runtime_id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "openai.codex",
            "github.copilot",
            "meta.muse",
            "google.agy",
            "xai.grok",
            "pi.pi",
        ]
    );
    let copilot = floor.block("github.copilot").unwrap();
    assert_eq!(copilot.min_version, "1.0.104");
    assert_eq!(copilot.versions.len(), 2);
    assert_eq!(copilot.versions[0].version, "1.0.104");
    assert_eq!(copilot.versions[0].admission, "signed");
    let muse = floor.block("meta.muse").unwrap();
    assert_eq!(muse.min_version, "1.4.14-R7309.1");
    assert_eq!(muse.versions.len(), 3);
    assert_eq!(muse.versions[0].version, "1.4.14-R7309.1");
    assert!(!muse.versions[0].platforms.is_empty());
    assert_eq!(muse.versions[1].version, "1.4.28-R10562.1");
    assert!(!muse.versions[1].platforms.is_empty());
    let agy = floor.block("google.agy").unwrap();
    assert_eq!(agy.min_version, "1.5.30");
    assert_eq!(agy.versions[0].version, "1.5.30");
    assert!(!agy.versions[0].platforms.is_empty());
    assert_eq!(copilot.versions[1].version, "1.0.129");
    assert_eq!(muse.versions[2].version, "1.5.5-R11585.1");
    assert_eq!(agy.versions[1].version, "1.6.7");
    for (id, version) in [("xai.grok", "2.0.31"), ("pi.pi", "1.12.0")] {
        let block = floor.block(id).unwrap();
        assert_eq!(block.versions.len(), 2);
        assert_eq!(block.min_version, block.versions[0].version);
        assert!(block.versions[0].platforms.is_empty());
        assert!(block.row(version, "linux", "x86_64").is_some());
    }
    assert_eq!(floor.block("xai.grok").unwrap().min_version, "2.0.21");
    assert_eq!(floor.block("pi.pi").unwrap().min_version, "1.10.0");
    let block = &floor.clis[0];
    assert_eq!(block.runtime_id, "openai.codex");
    assert_eq!(block.protocol_id, "openai.codex.app-server.v2");
    assert_eq!(block.min_version, "0.163.0");
    assert_eq!(
        block.vendor_evidence_kind.as_str(),
        "npm-registry-signature"
    );
    assert_eq!(block.npm_package.as_deref(), Some("@openai/codex"));
    assert_eq!(block.versions.len(), 2);
    assert_eq!(block.versions[0].version, "0.163.0");
    assert_eq!(block.versions[0].admission, "signed");
    assert_eq!(block.versions[1].version, "0.180.0");
    assert_eq!(block.versions[1].admission, "signed");
    let row = block.row("0.163.0", "linux", "x86_64").unwrap();
    assert_eq!(block.versions[0].platforms.len(), 2);
    assert_eq!(
        row.npm_platform_version.as_deref(),
        Some("0.163.0-linux-x64")
    );
    assert_eq!(
        row.archive_sri.as_deref(),
        Some(
            "sha512-uwRaOsrYogLQhcxAM/GoeWrw0QIWEMRo7c9gM8sKAviVkZQHlu9kRLJ5PkufbV+ABGjyZgIwiFdJ0LCJ0N6e8w=="
        )
    );
    assert_eq!(
        row.package_root.as_deref(),
        Some("package/vendor/x86_64-unknown-linux-musl")
    );
    assert_eq!(row.executable.relpath, "bin/codex");
    assert_eq!(
        row.executable.sha256,
        "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215"
    );
    let helpers: Vec<_> = row
        .helpers
        .iter()
        .map(|h| {
            (
                h.name.as_str(),
                h.relpath.as_str(),
                h.sha256.as_str(),
                h.gates_nested_sandbox_off,
            )
        })
        .collect();
    assert_eq!(
        helpers,
        [
            (
                "codex-code-mode-host",
                "bin/codex-code-mode-host",
                "8724d73ec190536233ab4628d24a071bfbcf27e5124f08fe35129f26fe48b916",
                true
            ),
            (
                "bwrap",
                "codex-resources/bwrap",
                "77360cb751ccedc5971391444ac86a8a33c15b04d6b4a6fe45f5d25496e62c4c",
                true
            ),
            (
                "rg",
                "codex-path/rg",
                "e62198eb19b136b88c330af83647b5a962cb99b6b1f066758568f12de1974849",
                false
            ),
        ]
    );
    let list = production_list_keys();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].key_id, "wefton-cli-list-1");
    assert_eq!(
        b64(&list[0].public_key),
        "vxvex+M8m2X00EYebHiTY+bH3pAnmsvQFAlTuQ2i2pU="
    );
    assert_eq!(list[0].public_key.len(), 32);
    assert_eq!(list[1].key_id, "wefton-cli-list-2");
    assert_eq!(
        b64(&list[1].public_key),
        "k2G8K8O7Gpo9SoEeY5EKqXx+8EI2H6wzc+gMsz/zTjs="
    );
    assert_eq!(list[1].public_key.len(), 32);
    let npm = production_npm_keys();
    assert_eq!(npm.len(), 1);
    assert_eq!(
        npm[0].key_id,
        "SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U"
    );
    assert_eq!(
        b64(&npm[0].spki_der),
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g=="
    );
}

#[test]
fn production_floor_keeps_caller_changes_out_of_the_next_read() {
    let mut local = floor();
    local.clis.clear();
    local.policies.clear();

    let mut expected = parse_document(FLOOR_JSON.as_bytes()).unwrap();
    expected.policies = policy::compiled_policies().unwrap();
    assert_eq!(floor(), expected);
}

#[test]
fn floor_renders_and_parses_back_to_the_same_document() {
    let floor = floor();
    assert_eq!(parse_document(&render_document(&floor)).unwrap(), floor);
}

#[test]
fn signed_windows_row_resolves_only_its_exact_egress_host_set() {
    use super::resolve::{Target, resolve_launch};
    let mut listed = floor();
    let block = &mut listed.clis[0];
    let runtime = block.runtime_id.clone();
    let row_index = block.versions[0]
        .platforms
        .iter()
        .position(|row| row.os == "windows" && row.arch == "x86_64")
        .expect("the production floor includes the Windows row");
    let row = &mut block.versions[0].platforms[row_index];
    row.egress_hosts = vec!["login.example.org".into(), "api.example.org".into()];
    let sha = row.executable.sha256.clone();
    let signer = TestSigner::new("test-list-key");
    let payload = render_document(&listed);
    let signed = signer.envelope(&payload);
    let opened = open_envelope(&signed, &[signer.key()]).unwrap();
    let checked = parse_document(&opened).unwrap();
    let target = Target {
        runtime_id: &runtime,
        os: "windows",
        arch: "x86_64",
    };
    let resolved = resolve_launch(&checked, &[], &[], "fixture", None, &target, &sha, &|_| {
        true
    })
    .expect("the signed Windows image resolves");
    assert_eq!(
        resolved.egress_hosts,
        ["api.example.org", "login.example.org"]
    );
    for hosts in [
        vec!["127.0.0.1"],
        vec!["*.example.org"],
        vec!["api.example.org", "api.example.org"],
    ] {
        listed.clis[0].versions[0].platforms[row_index].egress_hosts =
            hosts.into_iter().map(str::to_owned).collect();
        let signed = signer.envelope(&render_document(&listed));
        let opened = open_envelope(&signed, &[signer.key()]).unwrap();
        assert!(parse_document(&opened).is_err());
    }
}

#[test]
fn signed_fallback_models_round_trip_and_reject_tampering() {
    use super::document::FallbackModels;
    let signer = TestSigner::new("test-list-key");
    let mut document = newer_document();
    let row = &mut document.clis[0].versions[2].platforms[0];
    row.fallback_models = Some(FallbackModels {
        default: "fixture-default".into(),
        ids: vec!["fixture-default".into(), "fixture-other".into()],
    });
    let signed = signer.envelope(&render_document(&document));
    let loaded = load_envelope(&floor(), &[signer.key()], &signed).unwrap();
    assert_eq!(
        loaded.clis[0].versions[2].platforms[0].fallback_models,
        document.clis[0].versions[2].platforms[0].fallback_models
    );
    let mut envelope: serde_json::Value = serde_json::from_slice(&signed).unwrap();
    let mut altered = document.clone();
    altered.clis[0].versions[2].platforms[0]
        .fallback_models
        .as_mut()
        .unwrap()
        .default = "fixture-other".into();
    envelope["payload"] = b64(&render_document(&altered)).into();
    assert!(
        load_envelope(
            &floor(),
            &[signer.key()],
            &serde_json::to_vec(&envelope).unwrap()
        )
        .is_err()
    );
    altered.clis[0].versions[2].platforms[0]
        .fallback_models
        .as_mut()
        .unwrap()
        .default = "missing".into();
    assert!(parse_document(&render_document(&altered)).is_err());
}

#[test]
fn envelope_verifies_only_a_known_key_and_an_intact_signature() {
    let signer = TestSigner::new("test-list-key");
    let payload = render_document(&newer_document());
    let envelope = signer.envelope(&payload);
    assert_eq!(open_envelope(&envelope, &[signer.key()]).unwrap(), payload);
    let unknown = open_envelope(&envelope, &production_list_keys()).unwrap_err();
    assert_eq!(unknown.reason, LIST_REJECTED);
    assert!(unknown.detail.contains("unknown key id"), "{unknown}");
    let mut value: serde_json::Value = serde_json::from_slice(&envelope).unwrap();
    value["payload"] = serde_json::Value::String(b64(b"{}"));
    let tampered = serde_json::to_vec(&value).unwrap();
    assert_eq!(
        open_envelope(&tampered, &[signer.key()])
            .unwrap_err()
            .reason,
        LIST_REJECTED
    );
    let other = TestSigner::new("test-list-key");
    assert!(open_envelope(&envelope, &[other.key()]).is_err());
    value["payload"] = serde_json::Value::String("not base64!".into());
    assert!(open_envelope(&serde_json::to_vec(&value).unwrap(), &[signer.key()]).is_err());
}

#[test]
fn merge_can_only_raise_and_names_skipped_rows() {
    // A list is refused only for its signature, sequence, date or
    // form: nothing about the floor refuses it. The merge instead
    // keeps every floor row, clamps the minimum up, and skips signed
    // rows below the floor minimum, naming them for the log.
    let floor = floor();
    let signer = TestSigner::new("test-list-key");
    let keys = [signer.key()];
    let load = |document: &ListDocument| {
        load_envelope(&floor, &keys, &signer.envelope(&render_document(document)))
            .expect("the floor never refuses a signed list")
    };
    // A lowered minimum clamps to the floor.
    let mut lowered = newer_document();
    lowered.clis[0].min_version = "0.162.0".into();
    let merged = merge(&floor, Some(&load(&lowered)));
    assert_eq!(merged.clis[0].min_version, "0.163.0");
    // A dropped floor row stays: the merge starts from the floor.
    let mut dropped = newer_document();
    dropped.clis[0].versions.remove(0);
    let merged = merge(&floor, Some(&load(&dropped)));
    assert!(merged.clis[0].row("0.163.0", "linux", "x86_64").is_some());
    assert!(merged.clis[0].row("0.171.0", "linux", "x86_64").is_some());
    // A changed floor row hash is taken as signed; the block keeps
    // the floor identity.
    let mut changed = newer_document();
    changed.clis[0].versions[0].platforms[0].executable.sha256 = "a".repeat(64);
    let merged = merge(&floor, Some(&load(&changed)));
    assert_eq!(
        merged.clis[0]
            .row("0.163.0", "linux", "x86_64")
            .unwrap()
            .executable
            .sha256,
        "a".repeat(64)
    );
    let mut weakened = newer_document();
    weakened.clis[0].vendor_evidence_kind = document::EvidenceKind::None;
    let merged = merge(&floor, Some(&load(&weakened)));
    assert_eq!(
        merged.clis[0].vendor_evidence_kind,
        document::EvidenceKind::NpmRegistrySignature
    );
    // A row below the floor minimum is not taken, and is named.
    let mut below = newer_document();
    below.clis[0].versions[2].version = "0.160.0".into();
    let (merged, skipped) = merge_reported(&floor, Some(&load(&below)));
    assert_eq!(skipped, ["openai.codex 0.160.0"]);
    assert!(
        merged.clis[0]
            .versions
            .iter()
            .all(|row| row.version != "0.160.0")
    );
    assert!(merged.clis[0].row("0.163.0", "linux", "x86_64").is_some());
    // A block the list does not name keeps its floor rows.
    let mut no_block = newer_document();
    no_block.clis.clear();
    let (merged, skipped) = merge_reported(&floor, Some(&load(&no_block)));
    assert!(skipped.is_empty());
    for base in &floor.clis {
        let block = merged
            .block(&base.runtime_id)
            .expect("an unnamed block keeps its floor rows");
        assert_eq!(block.versions.len(), base.versions.len());
    }
    assert!(merged.clis[0].row("0.163.0", "linux", "x86_64").is_some());
    // A raised minimum and a new row merge as before.
    let mut raised = newer_document();
    raised.clis[0].min_version = "0.171.0".into();
    let (merged, skipped) = merge_reported(&floor, Some(&load(&raised)));
    assert!(skipped.is_empty());
    assert_eq!(merged.clis[0].min_version, "0.171.0");
    assert!(merged.clis[0].row("0.171.0", "linux", "x86_64").is_some());
    assert!(merged.clis[0].row("0.163.0", "linux", "x86_64").is_some());
}

#[test]
fn parser_refuses_duplicate_rows_and_bad_fields() {
    let mut duplicate = newer_document();
    let copy = duplicate.clis[0].versions[2].clone();
    duplicate.clis[0].versions.push(copy);
    let error = parse_document(&render_document(&duplicate)).unwrap_err();
    assert!(error.detail.contains("duplicate row"), "{error}");
    let text = String::from_utf8(render_document(&floor())).unwrap();
    for (from, to) in [
        ("\"schema\":1", "\"schema\":2"),
        ("\"relpath\":\"bin/codex\"", "\"relpath\":\"../bin/codex\""),
        ("\"min_version\":\"0.163.0\"", "\"min_version\":\"latest\""),
        ("399ff69c", "399FF69C"),
    ] {
        assert!(text.contains(from), "{from}");
        assert!(
            parse_document(text.replacen(from, to, 1).as_bytes()).is_err(),
            "{to}"
        );
    }
}

#[test]
fn refresh_keeps_the_previous_cache_on_every_rejection() {
    let floor = floor();
    let signer = TestSigner::new("test-list-key");
    let keys = [signer.key()];
    let good = signer.envelope(&render_document(&newer_document()));
    let first = decide_at_durable(
        &floor,
        &keys,
        None,
        Fetched::Bytes(good.clone()),
        list_time(),
        false,
        None,
    );
    assert_eq!(first.source, ListSource::Fetched);
    assert_eq!(first.write.as_deref(), Some(good.as_slice()));
    assert!(first.notice.is_none());
    let again = decide_at_durable(
        &floor,
        &keys,
        Some(&good),
        Fetched::Bytes(good.clone()),
        list_time(),
        false,
        None,
    );
    assert_eq!(again.source, ListSource::Cached);
    assert!(again.replayed);
    assert!(again.write.is_none());
    assert!(again.notice.is_none());
    let mut substituted = newer_document();
    substituted.issued_at = "2026-11-23T00:00:00Z".into();
    let substituted = decide_at_durable(
        &floor,
        &keys,
        Some(&good),
        Fetched::Bytes(signer.envelope(&render_document(&substituted))),
        list_time(),
        false,
        None,
    );
    assert_eq!(substituted.source, ListSource::Cached);
    assert!(!substituted.replayed);
    assert_eq!(substituted.notice.as_ref().unwrap().0, LIST_REJECTED);

    let mut lowered = newer_document();
    lowered.clis[0].min_version = "0.100.0".into();
    let mut dropped = newer_document();
    dropped.clis[0].versions.remove(0);
    let mut duplicate = newer_document();
    let copy = duplicate.clis[0].versions[2].clone();
    duplicate.clis[0].versions.push(copy);
    let mut bad_signature: serde_json::Value = serde_json::from_slice(&good).unwrap();
    bad_signature["signature"] = serde_json::Value::String(b64(&[0u8; 64]));
    let unknown_key = TestSigner::new("other-key").envelope(&render_document(&newer_document()));
    for bytes in [
        serde_json::to_vec(&bad_signature).unwrap(),
        unknown_key,
        signer.envelope(&render_document(&lowered)),
        signer.envelope(&render_document(&dropped)),
        signer.envelope(&render_document(&duplicate)),
    ] {
        let outcome = decide_at_durable(
            &floor,
            &keys,
            Some(&good),
            Fetched::Bytes(bytes),
            list_time(),
            false,
            None,
        );
        assert_eq!(outcome.source, ListSource::Cached);
        assert!(
            outcome.write.is_none(),
            "a refused document is never written"
        );
        assert_eq!(outcome.notice.as_ref().unwrap().0, LIST_REJECTED);
        assert_eq!(outcome.document, first.document);
    }
    let offline = decide_at_durable(
        &floor,
        &keys,
        None,
        Fetched::NoSource,
        list_time(),
        false,
        None,
    );
    assert_eq!(offline.source, ListSource::Floor);
    assert_eq!(offline.notice, Some((LIST_OFFLINE, NO_SOURCE.to_string())));
    let failed = decide_at_durable(
        &floor,
        &keys,
        Some(&good),
        Fetched::Failed("timeout".into()),
        list_time(),
        false,
        None,
    );
    assert_eq!(failed.source, ListSource::Cached);
    assert_eq!(failed.notice, Some((LIST_OFFLINE, "timeout".to_string())));
    assert!(load_envelope(&floor, &production_list_keys(), &good).is_err());
}

#[test]
fn npm_signature_verifies_the_package_message_under_the_key_set() {
    let rng = ring::rand::SystemRandom::new();
    let alg = &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
    let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let pair = ring::signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
    let keys = [NpmKey {
        key_id: "SHA256:test".into(),
        spki_der: p256_spki_from_point(pair.public_key().as_ref()),
    }];
    let integrity = "sha512-abc";
    let message = format!("@openai/codex@0.171.0-linux-x64:{integrity}");
    let signature = b64(pair.sign(&rng, message.as_bytes()).unwrap().as_ref());
    let signatures = [("SHA256:test".to_string(), signature)];
    assert_eq!(
        verify_npm_signature(
            &keys,
            "@openai/codex",
            "0.171.0-linux-x64",
            integrity,
            &signatures
        )
        .as_deref(),
        Some("SHA256:test")
    );
    assert!(
        verify_npm_signature(
            &keys,
            "@openai/codex",
            "0.171.0-linux-x64",
            "sha512-other",
            &signatures
        )
        .is_none()
    );
    assert!(
        verify_npm_signature(
            &production_npm_keys(),
            "@openai/codex",
            "0.171.0-linux-x64",
            integrity,
            &signatures
        )
        .is_none()
    );
}

fn record(sha: &str, version: &str, data_dir: &str) -> LocalAdmission {
    LocalAdmission {
        runtime_id: "openai.codex".into(),
        version: version.into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: sha.into(),
        helpers: vec![AdmittedHelper {
            name: "rg".into(),
            relpath: "codex-path/rg".into(),
            sha256: "e".repeat(64),
        }],
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "sha256:digest".into(),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: format!("{version}-linux-x64"),
            integrity: "sha512-abc".into(),
            keyid: "SHA256:test".into(),
            signature: "fixture-signature".into(),
        }),
        data_dir_identity: data_dir.into(),
        machine_id: Some("test-machine".into()),
        actor: "human:op".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-11-21T00:00:00Z".into(),
    }
}

#[test]
fn admissions_round_trip_and_upsert_replaces_the_same_file() {
    let sha = "c".repeat(64);
    let mut records = vec![record(&sha, "0.171.0", "/data")];
    let bytes = render_admissions(&records);
    assert!(bytes.ends_with(b"\n"));
    assert_eq!(parse_admissions(&bytes).unwrap(), records);
    let mut replacement = record(&sha, "0.171.0", "/data");
    replacement.actor = "human:other".into();
    upsert(&mut records, replacement.clone());
    assert_eq!(records, vec![replacement]);
    assert!(parse_admissions(b"").unwrap().is_empty());
    let mut broken = record(&sha, "0.171.0", "/data");
    broken.confirmed_warning = Some("warning".into());
    assert!(parse_admissions(&render_admissions(&[broken])).is_err());
    // A verified record names the private copy it runs from; a record
    // older than the copy reads as naming none.
    let mut copied = record(&sha, "0.171.0", "/data");
    copied.snapshot = Some("d".repeat(64));
    let bytes = render_admissions(std::slice::from_ref(&copied));
    assert_eq!(parse_admissions(&bytes).unwrap(), vec![copied.clone()]);
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value[0].as_object_mut().unwrap().remove("snapshot");
    let older = parse_admissions(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(older[0].snapshot, None);
    value[0]["snapshot"] = serde_json::Value::from("../escape");
    assert!(parse_admissions(&serde_json::to_vec(&value).unwrap()).is_err());
    let mut confirmed = copied;
    confirmed.admission = LocalKind::UserConfirmed;
    confirmed.vendor_evidence = None;
    confirmed.confirmed_warning = Some("warning".into());
    assert!(parse_admissions(&render_admissions(&[confirmed])).is_err());
}

#[test]
fn admissions_round_trip_reviewed_table_fetch_evidence() {
    // A fetched copy's record carries reviewed-table evidence, whose
    // `npm_platform_version` is empty by shape (the predicate requires
    // it): the record must read back, or the next admission in the same
    // data dir refuses while parsing it.
    let mut fetched = record(&"c".repeat(64), "2.0.21", "/data");
    fetched.runtime_id = "xai.grok".into();
    fetched.helpers = Vec::new();
    fetched.protocol_id = "xai.grok.acp.v1".into();
    fetched.vendor_evidence = Some(VendorEvidence {
        kind: REVIEWED_TABLE_FETCH.into(),
        package: "https://x.ai/cli/grok".into(),
        npm_platform_version: String::new(),
        integrity: "sha512-fixture".into(),
        keyid: REVIEWED_TABLE_KEYID.into(),
        signature: String::new(),
    });
    let bytes = render_admissions(std::slice::from_ref(&fetched));
    assert_eq!(parse_admissions(&bytes).unwrap(), vec![fetched]);
}

#[test]
fn launch_resolution_prefers_signed_rows_and_scopes_records_to_the_data_dir() {
    let codec = |protocol: &str| protocol == "openai.codex.app-server.v2";
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    let floor_list = floor();
    let floor_sha = "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215";
    let signed = resolve_launch(
        &floor_list,
        &[],
        &[],
        "/data",
        Some("test-machine"),
        &target,
        floor_sha,
        &codec,
    )
    .unwrap();
    assert_eq!(signed.admission, AdmissionKind::Signed);
    assert_eq!(signed.version, "0.163.0");
    assert_eq!(signed.helpers.len(), 3);

    let local_sha = "d".repeat(64);
    let records = [record(&local_sha, "0.171.0", "/data")];
    let local = resolve_launch(
        &floor_list,
        &records,
        &[],
        "/data",
        Some("test-machine"),
        &target,
        &local_sha,
        &codec,
    )
    .unwrap();
    assert_eq!(local.admission, AdmissionKind::LocalVerified);
    assert_eq!(local.version, "0.171.0");
    assert!(
        resolve_launch(
            &floor_list,
            &records,
            &[],
            "/data",
            Some("other-machine"),
            &target,
            &local_sha,
            &codec
        )
        .is_err()
    );
    assert!(
        resolve_launch(
            &floor_list,
            &records,
            &[],
            "/data",
            None,
            &target,
            &local_sha,
            &codec
        )
        .is_err()
    );
    assert!(!local.helpers[0].gates_nested_sandbox_off);
    let other = resolve_launch(
        &floor_list,
        &records,
        &[],
        "/other",
        Some("test-machine"),
        &target,
        &local_sha,
        &codec,
    )
    .unwrap_err();
    assert_eq!(
        (other.reason, other.field.as_str()),
        (LAUNCH_UNVERIFIED, "binary_hash")
    );
    let signed_list = merge(&floor_list, Some(&newer_document()));
    let superseded = resolve_launch(
        &signed_list,
        &records,
        &[],
        "/data",
        Some("test-machine"),
        &target,
        &local_sha,
        &codec,
    )
    .unwrap_err();
    assert_eq!(superseded.reason, LAUNCH_UNVERIFIED);
    let nuc_sha = "b76a027d6b210f9a8da7aaf321dd235c700f0ef7a794d4a5314b9af6c134f0f0";
    let same = [record(nuc_sha, "0.171.0", "/data")];
    let used = resolve_launch(
        &signed_list,
        &same,
        &[],
        "/data",
        Some("test-machine"),
        &target,
        nuc_sha,
        &codec,
    )
    .unwrap();
    assert_eq!(used.admission, AdmissionKind::Signed);
    let mut raised = floor();
    raised.clis[0].min_version = "0.172.0".into();
    let refused = resolve_launch(
        &raised,
        &records,
        &[],
        "/data",
        Some("test-machine"),
        &target,
        &local_sha,
        &codec,
    )
    .unwrap_err();
    assert_eq!(refused.reason, VERSION_DOWNGRADE);
    let mut stale = record(&local_sha, "0.171.0", "/data");
    stale.vendor_evidence.as_mut().unwrap().npm_platform_version = "0.170.0-linux-x64".into();
    assert!(
        resolve_launch(
            &floor_list,
            &[stale],
            &[],
            "/data",
            Some("test-machine"),
            &target,
            &local_sha,
            &codec
        )
        .is_err()
    );
    let none = resolve_launch(
        &floor_list,
        &[],
        &[],
        "/data",
        Some("test-machine"),
        &target,
        floor_sha,
        &|_: &str| false,
    )
    .unwrap_err();
    assert_eq!(none.reason, SCHEMA_UNREVIEWED);
}

#[test]
fn versions_compare_as_semver() {
    use std::cmp::Ordering;
    assert_eq!(compare("0.171.0", "0.163.0"), Ordering::Greater);
    assert_eq!(compare("0.99.0", "0.163.0"), Ordering::Less);
    assert_eq!(compare("1.0.0-alpha", "1.0.0"), Ordering::Less);
    assert_eq!(compare("0.163.0", "0.163.0"), Ordering::Equal);
}

#[test]
fn sequence_expiry_and_revocations_fail_closed() {
    use super::document::DenyEntry;
    use std::time::{Duration, UNIX_EPOCH};
    let base = floor();
    let signer = TestSigner::new("test-list-key");
    let keys = [signer.key()];
    let mut document = newer_document();
    document.sequence = 4;
    document.expires_at = "2026-12-01T00:00:00Z".into();
    document.deny.push(DenyEntry {
        runtime_id: "openai.codex".into(),
        version: Some("0.171.0".into()),
        executable_sha256: None,
    });
    let bytes = signer.envelope(&render_document(&document));
    let past = list_time();
    let future = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let first = decide_at_durable(
        &base,
        &keys,
        None,
        Fetched::Bytes(bytes.clone()),
        past,
        true,
        None,
    );
    assert_eq!(first.source, ListSource::Fetched);
    let replay = decide_at_durable(
        &base,
        &keys,
        Some(&bytes),
        Fetched::Bytes(bytes.clone()),
        past,
        true,
        None,
    );
    assert_eq!(replay.source, ListSource::Cached);
    assert!(replay.replayed);
    let mut substituted_doc = document.clone();
    substituted_doc.issued_at = "2026-11-23T00:00:00Z".into();
    assert_eq!(
        decide_at_durable(
            &base,
            &keys,
            Some(&bytes),
            Fetched::Bytes(signer.envelope(&render_document(&substituted_doc))),
            past,
            true,
            None
        )
        .notice
        .unwrap()
        .0,
        LIST_REJECTED
    );
    let expired = decide_at_durable(
        &base,
        &keys,
        Some(&bytes),
        Fetched::NoSource,
        future,
        true,
        None,
    );
    assert_eq!(expired.source, ListSource::Rejected);
    assert_eq!(expired.notice.unwrap().0, LIST_OFFLINE);
    assert!(expired.document.is_none());
    assert!(
        decide_at_durable(
            &base,
            &keys,
            Some(&bytes),
            Fetched::NoSource,
            future,
            false,
            None
        )
        .document
        .is_some()
    );
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    let list = merge(&base, Some(&document));
    let sha = &document.clis[0].versions[2].platforms[0].executable.sha256;
    assert_eq!(
        resolve_launch(
            &list,
            &[],
            &[],
            "/data",
            Some("test-machine"),
            &target,
            sha,
            &|_| true
        )
        .unwrap_err()
        .reason,
        VERSION_REVOKED
    );
    let local_sha = "d".repeat(64);
    assert_eq!(
        resolve_launch(
            &list,
            &[record(&local_sha, "0.171.0", "/data")],
            &[],
            "/data",
            Some("test-machine"),
            &target,
            &local_sha,
            &|_| true
        )
        .unwrap_err()
        .reason,
        VERSION_REVOKED
    );
    let mut forbidden = document.clone();
    forbidden.deny[0].version = Some("0.163.0".into());
    // A denial of a floor row loads: deny rules are list business,
    // and the merge keeps the row but revoked.
    let loaded = load_envelope(&base, &keys, &signer.envelope(&render_document(&forbidden)))
        .expect("a floor-row denial loads");
    assert_eq!(loaded.deny, forbidden.deny);
    let old = signer.envelope(&render_document(&forbidden));
    assert_eq!(
        decide_at_durable(
            &base,
            &keys,
            Some(&bytes),
            Fetched::Bytes(old),
            past,
            true,
            None
        )
        .notice
        .unwrap()
        .0,
        LIST_REJECTED
    );
    let mut next = document.clone();
    next.sequence = 5;
    let accepted = decide_at_durable(
        &base,
        &keys,
        Some(&bytes),
        Fetched::Bytes(signer.envelope(&render_document(&next))),
        past,
        true,
        None,
    );
    assert_eq!(accepted.source, ListSource::Fetched);
}

#[test]
fn expiration_requires_valid_whole_second_utc_timestamp() {
    use super::document::utc_seconds;
    let mut document = floor();
    for value in [
        "1970-01-01T00:00:00Z",
        "2024-02-29T12:34:56Z",
        "2000-02-29T00:00:00Z",
        "9999-12-31T23:59:59Z",
        "1969-12-31T23:59:59Z",
        "2016-12-31T23:59:60Z",
    ] {
        document.expires_at = value.into();
        assert!(
            parse_document(&render_document(&document)).is_ok(),
            "{value}"
        );
    }
    assert_eq!(utc_seconds("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(utc_seconds("1969-12-31T23:59:59Z"), Some(-1));
    for value in [
        "2024-02-29T12:34:56+00:00",
        "2024-02-29T12:34:56.1Z",
        "2023-02-29T12:34:56Z",
        "1900-02-29T00:00:00Z",
        "2024-13-01T12:34:56Z",
        "2024-04-31T12:34:56Z",
        "2024-01-01T24:00:00Z",
        "2024-01-01T00:00:60Z",
        "2024-06-30T23:59:60Z",
        "2024-01-01T00:00:00z",
        "2024-01-01T00:00:0!Z",
        "2024-01-01",
        "",
    ] {
        document.expires_at = value.into();
        let error = parse_document(&render_document(&document)).unwrap_err();
        assert_eq!(error.reason, LIST_REJECTED, "{value}");
    }
}

#[test]
fn expiration_boundary_uses_exact_injected_time() {
    use std::time::{Duration, UNIX_EPOCH};
    let floor = floor();
    let signer = TestSigner::new("time-test");
    let keys = [signer.key()];
    let mut document = newer_document();
    document.issued_at = "1970-01-01T00:00:00Z".into();
    document.expires_at = "1970-01-01T00:00:01Z".into();
    let bytes = signer.envelope(&render_document(&document));
    for now in [
        UNIX_EPOCH - Duration::from_nanos(1),
        UNIX_EPOCH,
        UNIX_EPOCH + Duration::from_nanos(999_999_999),
    ] {
        let loaded = decide_at_durable(
            &floor,
            &keys,
            Some(&bytes),
            Fetched::NoSource,
            now,
            true,
            None,
        );
        assert_eq!(loaded.source, ListSource::Cached);
    }
    let loaded = decide_at_durable(
        &floor,
        &keys,
        Some(&bytes),
        Fetched::NoSource,
        UNIX_EPOCH + Duration::from_secs(1),
        true,
        None,
    );
    assert_eq!(loaded.source, ListSource::Rejected);
    assert_eq!(loaded.notice.unwrap().0, LIST_OFFLINE);
}

#[test]
fn meta_evidence_failure_carries_vendor_reason() {
    use super::document::{CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow};
    let sha = "a".repeat(64);
    let make = |manifest_sha256: Option<String>, manifest_url: Option<String>| {
        let mut row = PlatformRow {
            download: None,
            fallback_models: None,
            egress_hosts: Vec::new(),
            os: "windows".into(),
            arch: "x86_64".into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            manifest_sha256,
            manifest_url,
            executable: FileEntry {
                relpath: "bin/muse.exe".into(),
                sha256: sha.clone(),
            },
            helpers: Vec::new(),

            replaces: None,
        };
        let _ = &mut row;
        ListDocument {
            schema: 1,
            sequence: 9,
            expires_at: "2030-01-01T00:00:00Z".into(),
            deny: Vec::new(),
            issued_at: "2026-12-08T00:00:00Z".into(),
            policies: Vec::new(),
            client: None,
            skipped: Vec::new(),
            clis: vec![CliBlock {
                runtime_id: "meta.muse".into(),
                protocol_id: "meta.muse.one-shot.v1".into(),
                min_version: "1.0.0".into(),
                vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
                npm_package: None,
                versions: vec![VersionRow {
                    version: "1.0.0".into(),
                    admission: "signed".into(),
                    platforms: vec![row],
                }],
            }],
        }
    };
    for document in [
        make(None, Some("https://example.invalid/manifest".into())),
        make(
            Some("b".repeat(64)),
            Some("https://example.invalid/manifest".into()),
        ),
        make(Some(sha.clone()), None),
    ] {
        let error = parse_document(&render_document(&document)).unwrap_err();
        assert_eq!(error.reason, VENDOR_EVIDENCE_FAILED, "{error}");
    }
    let good = make(
        Some(sha.clone()),
        Some("https://example.invalid/manifest".into()),
    );
    assert!(parse_document(&render_document(&good)).is_ok());
}

#[test]
fn corrupt_cache_does_not_allow_rollback() {
    let floor = floor();
    let signer = TestSigner::new("test-list-key");
    let keys = [signer.key()];
    let mut newer = newer_document();
    newer.sequence = 8;
    let good_newer = signer.envelope(&render_document(&newer));
    let mut older = newer_document();
    older.sequence = 3;
    let good_older = signer.envelope(&render_document(&older));
    let mut corrupt = good_newer.clone();
    let last = corrupt.len() - 2;
    corrupt[last] ^= 0x01;
    assert!(load_envelope(&floor, &keys, &corrupt).is_err());
    let outcome = decide_at_durable(
        &floor,
        &keys,
        Some(&corrupt),
        Fetched::Bytes(good_older.clone()),
        list_time(),
        false,
        None,
    );
    assert_ne!(outcome.source, ListSource::Fetched, "{outcome:?}");
    assert_eq!(outcome.source, ListSource::Rejected, "{outcome:?}");
    assert_eq!(outcome.notice.as_ref().unwrap().0, LIST_REJECTED);
    let garbage: &[u8] = b"not an envelope at all";
    let outcome = decide_at_durable(
        &floor,
        &keys,
        Some(garbage),
        Fetched::Bytes(good_older),
        list_time(),
        false,
        None,
    );
    assert_ne!(outcome.source, ListSource::Fetched, "{outcome:?}");
    assert_eq!(outcome.notice.as_ref().unwrap().0, LIST_REJECTED);
}

#[test]
fn durable_watermark_gates_fallback_arms_but_not_newer_fetch() {
    let floor = floor();
    let signer = TestSigner::new("test-list-key");
    let keys = [signer.key()];
    let now = list_time();
    let mut doc7 = newer_document();
    doc7.sequence = 7;
    let bytes7 = signer.envelope(&render_document(&doc7));
    let rolled = decide_at_durable(
        &floor,
        &keys,
        Some(&bytes7),
        Fetched::NoSource,
        now,
        true,
        Some(8),
    );
    assert_eq!(rolled.source, ListSource::Rejected);
    assert!(rolled.document.is_none());
    let deleted = decide_at_durable(&floor, &keys, None, Fetched::NoSource, now, true, Some(8));
    assert_eq!(deleted.source, ListSource::Rejected);
    assert!(deleted.document.is_none());
    let mut doc8 = newer_document();
    doc8.sequence = 8;
    let bytes8 = signer.envelope(&render_document(&doc8));
    let kept = decide_at_durable(
        &floor,
        &keys,
        Some(&bytes8),
        Fetched::NoSource,
        now,
        true,
        Some(8),
    );
    assert_eq!(kept.source, ListSource::Cached);
    let mut corrupt = bytes8.clone();
    let last = corrupt.len() - 2;
    corrupt[last] ^= 0x01;
    let mut doc9 = newer_document();
    doc9.sequence = 9;
    let recovered = decide_at_durable(
        &floor,
        &keys,
        Some(&corrupt),
        Fetched::Bytes(signer.envelope(&render_document(&doc9))),
        now,
        true,
        Some(8),
    );
    assert_eq!(recovered.source, ListSource::Fetched, "{recovered:?}");
    let fresh = decide_at_durable(&floor, &keys, None, Fetched::NoSource, now, true, None);
    assert_eq!(fresh.source, ListSource::Floor);
}

#[test]
fn meta_local_verified_record_never_resolves_at_launch() {
    use super::admissions::VendorEvidence;
    use super::document::{CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow};
    let sha = "a".repeat(64);
    let list = ListDocument {
        schema: 1,
        sequence: 9,
        expires_at: "2030-01-01T00:00:00Z".into(),
        deny: Vec::new(),
        issued_at: "2026-12-08T00:00:00Z".into(),
        policies: Vec::new(),
        client: None,
        skipped: Vec::new(),
        clis: vec![CliBlock {
            runtime_id: "meta.muse".into(),
            protocol_id: "meta.muse.one-shot.v1".into(),
            min_version: "1.0.0".into(),
            vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
            npm_package: None,
            versions: vec![VersionRow {
                version: "1.0.0".into(),
                admission: "signed".into(),
                platforms: vec![PlatformRow {
                    download: None,
                    fallback_models: None,
                    egress_hosts: Vec::new(),
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    npm_platform_version: None,
                    archive_sri: None,
                    package_root: None,
                    manifest_sha256: Some(sha.clone()),
                    manifest_url: Some("https://example.invalid/manifest".into()),
                    executable: FileEntry {
                        relpath: "bin/muse".into(),
                        sha256: sha.clone(),
                    },
                    helpers: Vec::new(),

                    replaces: None,
                }],
            }],
        }],
    };
    let local_sha = "d".repeat(64);
    let mut rec = record(&local_sha, "1.1.0", "/data");
    rec.runtime_id = "meta.muse".into();
    rec.protocol_id = "meta.muse.one-shot.v1".into();
    rec.vendor_evidence = Some(VendorEvidence {
        kind: "meta-manifest-sha256".into(),
        package: "muse".into(),
        npm_platform_version: "1.1.0".into(),
        integrity: "sha256-abc".into(),
        keyid: "test-key".into(),
        signature: "fixture-signature".into(),
    });
    assert!(!super::resolve::record_evidence_holds(
        &list.clis[0],
        None,
        &rec
    ));
    let refusal = resolve_launch(
        &list,
        &[rec],
        &[],
        "/data",
        Some("test-machine"),
        &Target {
            runtime_id: "meta.muse",
            os: "linux",
            arch: "x86_64",
        },
        &local_sha,
        &|_| true,
    )
    .unwrap_err();
    assert_eq!(refusal.reason, VENDOR_EVIDENCE_FAILED);
    assert_eq!(refusal.field, "vendor_evidence");
}

#[test]
fn archive_sri_requires_64_digest_bytes() {
    let doc = |sri: Option<&str>| {
        let sri_json = match sri {
            Some(value) => format!("\"archive_sri\": \"{value}\","),
            None => String::new(),
        };
        format!(
            r#"{{"schema": 1, "sequence": 1, "expires_at": "2030-01-01T00:00:00Z", "deny": [], "issued_at": "2026-12-08T00:00:00Z",
            "clis": [{{"runtime_id": "google.agy", "protocol_id": "google.agy.print.v1", "min_version": "1.0.0",
            "vendor_evidence_kind": "https-archive-sha512",
            "versions": [{{"version": "1.5.30", "admission": "signed",
            "platforms": [{{"os": "linux", "arch": "x86_64", {sri_json}
            "executable": {{"relpath": "antigravity", "sha256": "{}"}}, "helpers": []}}]}}]}}]}}"#,
            "a".repeat(64),
        )
    };
    assert!(parse_document(doc(None).as_bytes()).is_err());
    assert!(parse_document(doc(Some("sha512-invalid")).as_bytes()).is_err());
    assert!(parse_document(doc(Some("sha512-aGVsbG8=")).as_bytes()).is_err());
    let valid = format!("sha512-{}", b64(&[7u8; 64]));
    let parsed = parse_document(doc(Some(&valid)).as_bytes()).expect("valid 64-byte SRI");
    assert_eq!(
        parsed.clis[0].versions[0].platforms[0]
            .archive_sri
            .as_deref(),
        Some(valid.as_str())
    );
}

#[test]
fn signed_muse_download_is_bound_to_the_exact_release() {
    let floor = production_floor().unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&render_document(&floor)).unwrap();
    let url = "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.5.5-R11585.1&file=muse-x86-linux";
    value["clis"][2]["versions"][2]["platforms"][0]["download"] =
        serde_json::json!({"url":url, "size":562870904});
    assert!(parse_document(&serde_json::to_vec(&value).unwrap()).is_ok());
    for bad in [
        format!("{url}&extra=1"),
        url.replace("1.5.5", "1.5.6"),
        url.replace("linux", "windows.exe"),
        url.replace("facebook", "example"),
    ] {
        value["clis"][2]["versions"][2]["platforms"][0]["download"]["url"] = bad.into();
        assert!(parse_document(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}

#[test]
fn signed_download_metadata_roundtrips_and_rejects_unsafe_values() {
    let bytes = render_document(&floor());
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["clis"][0]["versions"][0]["platforms"][0]["download"] =
        serde_json::json!({"url":"https://vendor.example/cli.tar.gz", "size":12345});
    let parsed = parse_document(&serde_json::to_vec(&value).unwrap()).unwrap();
    let encoded: serde_json::Value = serde_json::from_slice(&render_document(&parsed)).unwrap();
    assert_eq!(
        encoded["clis"][0]["versions"][0]["platforms"][0]["download"],
        value["clis"][0]["versions"][0]["platforms"][0]["download"]
    );
    for bad in [
        serde_json::json!({"url":"http://vendor.example/a", "size":1}),
        serde_json::json!({"url":"https://vendor.example/a", "size":0}),
        serde_json::json!({"url":"https://user@vendor.example/a", "size":1}),
    ] {
        value["clis"][0]["versions"][0]["platforms"][0]["download"] = bad;
        assert!(parse_document(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}

#[test]
fn download_authority_rejects_tamper_and_watermark_rollback() {
    use super::refresh::verified_download_list_for_test;
    let signer = TestSigner::new("fixture");
    let doc = newer_document();
    let envelope = signer.envelope(&render_document(&doc));
    let verified = verified_download_list_for_test(
        &floor(),
        &[signer.key()],
        &envelope,
        doc.sequence,
        list_time(),
    )
    .unwrap();
    assert_eq!(verified.document().sequence, doc.sequence);
    assert!(
        verified_download_list_for_test(
            &floor(),
            &[signer.key()],
            &envelope,
            doc.sequence + 1,
            list_time()
        )
        .is_err()
    );
    let mut bad = envelope.clone();
    let i = bad.len() / 2;
    bad[i] ^= 1;
    assert!(
        verified_download_list_for_test(&floor(), &[signer.key()], &bad, 0, list_time()).is_err()
    );
}

#[test]
fn signed_download_allows_scoped_npm_archive_path() {
    let mut value: serde_json::Value = serde_json::from_slice(&render_document(&floor())).unwrap();
    value["clis"][0]["versions"][0]["platforms"][0]["download"] = serde_json::json!({"url":"https://registry.npmjs.org/@openai/codex/-/codex.tgz", "size":12345});
    assert!(parse_document(&serde_json::to_vec(&value).unwrap()).is_ok());
}

#[test]
fn signed_download_plan_refuses_downgrades_and_wrong_hosts() {
    use super::refresh::{plan_signed_download, verified_download_list_for_test};
    let signer = TestSigner::new("fixture");
    let mut doc = newer_document();
    let row = &mut doc.clis[0].versions.last_mut().unwrap().platforms[0];
    row.download = Some(super::document::DownloadLocation {
        url: "https://registry.npmjs.org/@openai/codex/-/codex.tgz".into(),
        size: 1234,
    });
    let make = |doc: &ListDocument| {
        verified_download_list_for_test(
            &floor(),
            &[signer.key()],
            &signer.envelope(&render_document(doc)),
            0,
            list_time(),
        )
        .unwrap()
    };
    let verified = make(&doc);
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    let plan = plan_signed_download(&verified, &target, "0.163.0", "0.171.0", &|_| true).unwrap();
    assert_eq!(plan.os(), "linux");
    assert_eq!(plan.arch(), "x86_64");
    assert_eq!(plan.kind(), super::refresh::DownloadKind::NpmTarball);
    assert_eq!(plan.entry(), "vendor/x86_64-unknown-linux-musl/bin/codex");
    assert_eq!(plan.redirect_host(), None);
    let spec = plan.fetch_spec().unwrap();
    assert_eq!(spec.version, "0.171.0");
    assert_eq!(spec.host, "registry.npmjs.org");
    assert_eq!(spec.max_bytes, 1234);
    assert!(plan_signed_download(&verified, &target, "0.171.0", "0.171.0", &|_| true).is_err());
    doc.clis[0].versions.last_mut().unwrap().platforms[0]
        .download
        .as_mut()
        .unwrap()
        .url = "https://evil.example/a".into();
    assert!(plan_signed_download(&make(&doc), &target, "0.163.0", "0.171.0", &|_| true).is_err());
}

#[test]
fn signed_install_plan_lists_newest_first_with_replaces_head() {
    use super::refresh::{plan_signed_install, verified_download_list_for_test};
    let signer = TestSigner::new("fixture");
    let mut doc = newer_document();
    // This test shapes its own middle row: drop the floor's second codex
    // row so the pushed 0.171.0 row is the middle one again.
    doc.clis[0].versions.remove(1);
    // The floor row stays untouched; added versions get a conforming vendor
    // download, and the middle one gets a second platform row superseded by
    // the first via `replaces`.
    let mut top = doc.clis[0].versions.last().unwrap().clone();
    top.version = "0.172.0".into();
    doc.clis[0].versions.push(top);
    for row in doc.clis[0].versions.iter_mut().skip(1) {
        let platform = &mut row.platforms[0];
        platform.download = Some(super::document::DownloadLocation {
            url: "https://registry.npmjs.org/@openai/codex/-/codex.tgz".into(),
            size: 1234,
        });
    }
    let head_sha = "c76a027d6b210f9a8da7aaf321dd235c700f0ef7a794d4a5314b9af6c134f0f0";
    let mut head = doc.clis[0].versions[1].platforms[0].clone();
    head.executable.sha256 = head_sha.into();
    head.replaces = Some(
        doc.clis[0].versions[1].platforms[0]
            .executable
            .sha256
            .clone(),
    );
    doc.clis[0].versions[1].platforms.push(head);
    let verified = verified_download_list_for_test(
        &floor(),
        &[signer.key()],
        &signer.envelope(&render_document(&doc)),
        0,
        list_time(),
    )
    .unwrap();
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    let plans = plan_signed_install(verified.document(), &target, &|_| true);
    assert_eq!(plans.len(), 3);
    assert_eq!(plans[0].0, "0.172.0");
    assert_eq!(plans[1].0, "0.171.0");
    assert_eq!(plans[2].0, "0.163.0");
    assert!(plans[2].1.is_err(), "the floor row has no download");
    // The middle version's plan fetches the head of the replaces chain.
    let plan = plans[1].1.as_ref().unwrap();
    assert_eq!(plan.identity().executable_sha256, head_sha);
}

#[test]
fn signed_replacement_of_floor_platform_is_selected_and_stays_denied_when_revoked() {
    use super::refresh::{
        plan_signed_install, plan_signed_replacement, verified_download_list_for_test,
    };
    let base = floor();
    let mut document = base.clone();
    document.issued_at = "2026-11-22T00:00:00Z".into();
    document.expires_at = "2027-01-01T00:00:00Z".into();
    document.sequence = 2;
    let platform = &mut document.clis[0].versions[0].platforms;
    let index = platform
        .iter()
        .position(|p| p.os == "linux" && p.arch == "x86_64")
        .unwrap();
    let old_sha = platform[index].executable.sha256.clone();
    let mut head = platform[index].clone();
    let new_sha = "b".repeat(64);
    head.executable.sha256.clone_from(&new_sha);
    head.replaces = Some(old_sha.clone());
    head.download = Some(super::document::DownloadLocation {
        url: "https://registry.npmjs.org/@openai/codex/-/codex.tgz".into(),
        size: 1234,
    });
    platform.push(head);
    let target = Target {
        runtime_id: "openai.codex",
        os: "linux",
        arch: "x86_64",
    };
    let version = document.clis[0].versions[0].version.clone();
    let signer = TestSigner::new("fixture");
    let verified = verified_download_list_for_test(
        &base,
        &[signer.key()],
        &signer.envelope(&render_document(&document)),
        0,
        list_time(),
    )
    .unwrap();
    let replacement =
        plan_signed_replacement(&verified, &target, &version, &old_sha, &|_| true).unwrap();
    assert_eq!(replacement.identity().executable_sha256, new_sha);
    let merged = merge(&base, Some(&document));
    let plans = plan_signed_install(&merged, &target, &|_| true);
    let replaced = plans
        .iter()
        .find(|(candidate, _)| candidate == "0.163.0")
        .unwrap();
    assert_eq!(
        replaced.1.as_ref().unwrap().identity().executable_sha256,
        new_sha
    );
    document.deny.push(super::document::DenyEntry {
        runtime_id: target.runtime_id.into(),
        version: Some(version),
        executable_sha256: Some(new_sha),
    });
    let merged = merge(&base, Some(&document));
    let denied = plan_signed_install(&merged, &target, &|_| true);
    let denied_row = denied
        .iter()
        .find(|(candidate, _)| candidate == "0.163.0")
        .unwrap();
    assert!(denied_row.1.is_err());
}

#[test]
fn download_layout_covers_each_first_release_runtime() {
    use super::document::EvidenceKind;
    use super::refresh::{DownloadKind, download_layout};
    let floor_block = floor().clis.into_iter().next().unwrap();
    let base_row = floor_block.versions[0]
        .platforms
        .iter()
        .find(|p| p.os == "linux" && p.arch == "x86_64")
        .unwrap()
        .clone();
    let block_with = |kind: EvidenceKind| super::document::CliBlock {
        vendor_evidence_kind: kind,
        ..floor_block.clone()
    };
    // npm rows join the package root with the executable path.
    let (kind, entry) = download_layout(
        "openai.codex",
        &block_with(EvidenceKind::NpmRegistrySignature),
        &base_row,
    )
    .unwrap();
    assert_eq!(
        (kind, entry.as_str()),
        (
            DownloadKind::NpmTarball,
            "vendor/x86_64-unknown-linux-musl/bin/codex"
        )
    );
    let mut copilot_row = base_row.clone();
    copilot_row.package_root = Some("package".into());
    copilot_row.executable.relpath = "copilot".into();
    let (kind, entry) = download_layout(
        "github.copilot",
        &block_with(EvidenceKind::NpmRegistrySignature),
        &copilot_row,
    )
    .unwrap();
    assert_eq!(
        (kind, entry.as_str()),
        (DownloadKind::NpmTarball, "copilot")
    );
    // Raw binaries place one bare file.
    let mut grok_row = base_row.clone();
    grok_row.npm_platform_version = None;
    grok_row.package_root = None;
    grok_row.executable.relpath = "grok".into();
    let (kind, entry) = download_layout(
        "xai.grok",
        &block_with(EvidenceKind::HttpsArchiveSha512),
        &grok_row,
    )
    .unwrap();
    assert_eq!((kind, entry.as_str()), (DownloadKind::HttpsBinary, "grok"));
    let mut muse_row = base_row.clone();
    muse_row.npm_platform_version = None;
    muse_row.package_root = None;
    muse_row.executable.relpath = "muse".into();
    let (kind, entry) = download_layout(
        "meta.muse",
        &block_with(EvidenceKind::MetaManifestSha256),
        &muse_row,
    )
    .unwrap();
    assert_eq!((kind, entry.as_str()), (DownloadKind::HttpsBinary, "muse"));
    // Archives extract one member, even nested ones.
    let mut pi_row = base_row.clone();
    pi_row.npm_platform_version = None;
    pi_row.package_root = None;
    pi_row.executable.relpath = "pi/pi".into();
    let (kind, entry) = download_layout(
        "pi.pi",
        &block_with(EvidenceKind::HttpsArchiveSha512),
        &pi_row,
    )
    .unwrap();
    assert_eq!(
        (kind, entry.as_str()),
        (DownloadKind::HttpsArchive, "pi/pi")
    );
    // Unsafe or inconsistent layouts never plan.
    let mut bad = base_row.clone();
    bad.npm_platform_version = None;
    bad.package_root = None;
    bad.executable.relpath = "../evil".into();
    assert!(
        download_layout("pi.pi", &block_with(EvidenceKind::HttpsArchiveSha512), &bad).is_none()
    );
    let mut slashed = base_row.clone();
    slashed.npm_platform_version = None;
    slashed.package_root = None;
    slashed.executable.relpath = "dir/grok".into();
    assert!(
        download_layout(
            "xai.grok",
            &block_with(EvidenceKind::HttpsArchiveSha512),
            &slashed
        )
        .is_none()
    );
    let mut noroot = base_row;
    noroot.package_root = None;
    assert!(
        download_layout(
            "openai.codex",
            &block_with(EvidenceKind::NpmRegistrySignature),
            &noroot
        )
        .is_none()
    );
}

fn replaces_document(old_sha: &str, new_sha: &str, replaces: Option<&str>) -> serde_json::Value {
    let replaces_field = replaces
        .map(|hash| format!(r#","replaces":"{hash}""#))
        .unwrap_or_default();
    serde_json::json!({
        "schema": 1,
        "sequence": 3,
        "issued_at": "2026-12-01T00:00:00Z",
        "expires_at": "2027-01-01T00:00:00Z",
        "deny": [],
        "clis": [{
            "runtime_id": "openai.codex",
            "protocol_id": "openai.codex.app-server.v1",
            "min_version": "0.1.0",
            "vendor_evidence_kind": "npm-registry-signature",
            "npm_package": "@openai/codex",
            "versions": [{
                "version": "0.200.0",
                "admission": "signed",
                "platforms": [
                    {
                        "os": "linux",
                        "arch": "x86_64",
                        "npm_platform_version": "0.200.0-linux-x64",
                        "package_root": "package",
                        "executable": {"relpath": "bin/codex", "sha256": old_sha},
                        "helpers": []
                    },
                    serde_json::from_str::<serde_json::Value>(&format!(
                        r#"{{"os":"linux","arch":"x86_64","npm_platform_version":"0.200.0-linux-x64","package_root":"package","executable":{{"relpath":"bin/codex","sha256":"{new_sha}"}},"helpers":[]{replaces_field}}}"#
                    )).unwrap(),
                ],
            }],
        }],
        "policies": [],
    })
}

#[test]
fn replaces_row_admits_either_hash_and_prefers_new_installs() {
    let old = "a".repeat(64);
    let new = "b".repeat(64);
    let value = replaces_document(&old, &new, Some(&old));
    let bytes = serde_json::to_vec(&value).unwrap();
    let document = parse_document(&bytes).expect("replaces chain parses");
    let block = document.block("openai.codex").unwrap();
    // Admission accepts either hash: the old row stays valid.
    assert_eq!(
        block
            .row_by_hash(&old, "linux", "x86_64")
            .unwrap()
            .map(|(version, _)| version),
        Some("0.200.0")
    );
    assert_eq!(
        block
            .row_by_hash(&new, "linux", "x86_64")
            .unwrap()
            .map(|(version, _)| version),
        Some("0.200.0")
    );
    // New installs fetch the head of the chain, not the stale row.
    assert_eq!(
        block
            .row_by_version("0.200.0", "linux", "x86_64")
            .unwrap()
            .map(|row| row.executable.sha256.as_str()),
        Some(new.as_str())
    );
    assert_eq!(
        document
            .block("openai.codex")
            .unwrap()
            .listed_versions("linux", "x86_64")
            .unwrap(),
        vec!["0.200.0".to_owned()],
        "two rows are one version"
    );
    // The signed bytes round-trip the replaces link.
    let rendered = render_document(&document);
    let again = parse_document(&rendered).expect("rendered replaces parses");
    assert_eq!(
        again
            .block("openai.codex")
            .unwrap()
            .row_by_version("0.200.0", "linux", "x86_64")
            .unwrap()
            .unwrap()
            .replaces,
        Some(old.clone()),
        "replaces survives render"
    );
}

#[test]
fn replaces_link_must_name_a_same_platform_row() {
    let old = "a".repeat(64);
    let new = "b".repeat(64);
    // No replaces: a lone row parses.
    let mut lone = replaces_document(&old, &old, None);
    lone["clis"][0]["versions"][0]["platforms"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    assert!(parse_document(&serde_json::to_vec(&lone).unwrap()).is_ok());
    // replaces naming nothing is refused.
    let dangling = replaces_document(&old, &new, Some(&"c".repeat(64)));
    assert!(parse_document(&serde_json::to_vec(&dangling).unwrap()).is_err());
    // replaces naming the row itself is refused.
    let selfish = replaces_document(&old, &new, Some(&new));
    assert!(parse_document(&serde_json::to_vec(&selfish).unwrap()).is_err());
    // The runtime list requires a replacement link when both hashes are present.
    // A single changed row still parses for the admission recheck.
    let mut changed = replaces_document(&old, &old, None);
    changed["clis"][0]["versions"][0]["platforms"][0]["executable"]["sha256"] =
        serde_json::Value::String(new.clone());
    let duplicate = parse_document(&serde_json::to_vec(&changed).unwrap()).unwrap_err();
    assert!(duplicate.detail.contains("duplicate row"));
    changed["clis"][0]["versions"][0]["platforms"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let parsed =
        parse_document(&serde_json::to_vec(&changed).unwrap()).expect("in-place bytes still parse");
    assert_eq!(
        parsed
            .block("openai.codex")
            .unwrap()
            .row_by_version("0.200.0", "linux", "x86_64")
            .unwrap()
            .map(|row| row.executable.sha256.clone()),
        Some(new)
    );
}

#[test]
fn binary_row_requires_64_digest_byte_sri() {
    let doc = |kind: &str, sri: Option<&str>| {
        let sri_json = match sri {
            Some(value) => format!("\"archive_sri\": \"{value}\","),
            None => String::new(),
        };
        format!(
            r#"{{"schema": 1, "sequence": 1, "expires_at": "2030-01-01T00:00:00Z", "deny": [], "issued_at": "2026-12-08T00:00:00Z",
            "clis": [{{"runtime_id": "xai.grok", "protocol_id": "xai.grok.acp.v1", "min_version": "2.0.0",
            "vendor_evidence_kind": "{kind}",
            "versions": [{{"version": "2.0.21", "admission": "signed",
            "platforms": [{{"os": "linux", "arch": "x86_64", {sri_json}
            "executable": {{"relpath": "grok", "sha256": "{}"}}, "helpers": []}}]}}]}}]}}"#,
            "b".repeat(64),
        )
    };
    assert!(parse_document(doc("https-binary-sha512", None).as_bytes()).is_err());
    assert!(parse_document(doc("https-binary-sha512", Some("sha512-invalid")).as_bytes()).is_err());
    assert!(
        parse_document(doc("https-binary-sha512", Some("sha512-aGVsbG8=")).as_bytes()).is_err()
    );
    let valid = format!("sha512-{}", b64(&[9u8; 64]));
    let parsed =
        parse_document(doc("https-binary-sha512", Some(&valid)).as_bytes()).expect("valid SRI");
    let block = &parsed.clis[0];
    assert_eq!(
        block.vendor_evidence_kind,
        document::EvidenceKind::HttpsBinarySha512
    );
    assert_eq!(
        block.versions[0].platforms[0].archive_sri.as_deref(),
        Some(valid.as_str())
    );
    let unknown = parse_document(doc("https-binary-sha511", Some(&valid)).as_bytes()).unwrap();
    assert!(unknown.clis.is_empty() && unknown.skipped.len() == 1);
}

const SIGNED_LIST_4_ENVELOPE: &[u8] =
    include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-4.json");
const SIGNED_LIST_5_ENVELOPE: &[u8] =
    include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-5.json");
const SIGNED_LIST_5_SHA256: &str =
    "f6d54c66edd5ce6ea0f74c549dbfc4e2d80c33e6713796f63f8aabd2b36eda96";

fn platform_row_count(document: &ListDocument) -> usize {
    document
        .clis
        .iter()
        .flat_map(|block| &block.versions)
        .map(|version| version.platforms.len())
        .sum()
}

fn time_at(timestamp: &str) -> std::time::SystemTime {
    let seconds = super::document::utc_seconds(timestamp).expect("valid UTC timestamp");
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(seconds).unwrap())
}

#[test]
fn signed_list_5_fixture_matches_hash_signature_and_delta_from_list_4() {
    use sha2::Digest as _;
    assert_eq!(
        hex(&sha2::Sha256::digest(SIGNED_LIST_5_ENVELOPE)),
        SIGNED_LIST_5_SHA256
    );
    let base = floor();
    let keys = production_list_keys();
    let doc4 = load_envelope(&base, &keys, SIGNED_LIST_4_ENVELOPE).expect("valid list 4");
    let doc5 = load_envelope(&base, &keys, SIGNED_LIST_5_ENVELOPE).expect("valid list 5");

    assert_eq!(doc5.schema, doc4.schema);
    assert_eq!(doc5.deny, doc4.deny);
    assert_eq!(doc4.sequence, 4);
    assert_eq!(doc5.sequence, 5);
    assert_eq!(doc5.issued_at, "2026-12-25T00:00:00Z");
    assert_eq!(doc5.expires_at, "2027-01-24T00:00:00Z");
    assert_eq!(doc5.clis.len(), doc4.clis.len() + 2);
    assert_eq!(platform_row_count(&doc5), platform_row_count(&doc4) + 2);
    assert_eq!(&doc5.clis[..doc4.clis.len()], &doc4.clis[..]);

    let grok = doc5.block("xai.grok").expect("xai.grok block");
    assert_eq!(grok.min_version, "2.0.21");
    assert_eq!(grok.vendor_evidence_kind.as_str(), "https-binary-sha512");
    assert!(grok.row("2.0.21", "linux", "x86_64").is_some());
    assert!(grok.row("2.0.21", "windows", "x86_64").is_none());
    assert!(
        grok.row("2.0.21", "linux", "x86_64")
            .unwrap()
            .helpers
            .is_empty()
    );

    let pi = doc5.block("pi.pi").expect("pi.pi block");
    assert_eq!(pi.min_version, "1.10.0");
    assert_eq!(pi.vendor_evidence_kind.as_str(), "https-archive-sha512");
    let pi_linux = pi.row("1.10.0", "linux", "x86_64").expect("pi linux row");
    assert!(pi.row("1.10.0", "windows", "x86_64").is_none());
    assert_eq!(pi_linux.executable.relpath, "pi/pi");
    assert_eq!(pi_linux.helpers.len(), 1);
    assert_eq!(pi_linux.helpers[0].name, "package.json");
    assert_eq!(pi_linux.helpers[0].relpath, "pi/package.json");
}

#[test]
fn embedded_list_5_supersedes_cached_list_4_and_yields_to_cached_list_6() {
    use super::refresh::{PreviousList, decide_with_embedded};
    let base = floor();
    let prod_keys = production_list_keys();
    let signer = TestSigner::new("test-list-6-key");
    let mut keys = prod_keys.clone();
    keys.push(signer.key());
    let now = time_at("2026-12-25T12:00:00Z");

    let upgraded = decide_with_embedded(
        &base,
        &keys,
        Fetched::NoSource,
        now,
        true,
        PreviousList {
            envelope: Some(SIGNED_LIST_4_ENVELOPE),
            sequence: Some(4),
            transactional: true,
        },
        Some(SIGNED_LIST_5_ENVELOPE),
    );
    assert_eq!(upgraded.source, ListSource::Embedded);
    assert_eq!(upgraded.document.as_ref().unwrap().sequence, 5);
    assert_eq!(
        upgraded.write.as_deref(),
        Some(SIGNED_LIST_5_ENVELOPE),
        "embedded list 5 should be persisted over cached list 4"
    );

    let mut doc6 = load_envelope(&base, &prod_keys, SIGNED_LIST_5_ENVELOPE).expect("valid list 5");
    doc6.sequence = 6;
    let list6 = signer.envelope(&render_document(&doc6));
    let kept_newer = decide_with_embedded(
        &base,
        &keys,
        Fetched::NoSource,
        now,
        true,
        PreviousList {
            envelope: Some(&list6),
            sequence: Some(6),
            transactional: true,
        },
        Some(SIGNED_LIST_5_ENVELOPE),
    );
    assert_eq!(kept_newer.source, ListSource::Cached);
    assert_eq!(kept_newer.document.as_ref().unwrap().sequence, 6);
    assert!(kept_newer.write.is_none());

    let expired = decide_with_embedded(
        &base,
        &keys,
        Fetched::NoSource,
        time_at("2027-01-25T00:00:00Z"),
        true,
        PreviousList {
            envelope: None,
            sequence: None,
            transactional: false,
        },
        Some(SIGNED_LIST_5_ENVELOPE),
    );
    assert_eq!(expired.source, ListSource::Rejected);
    assert!(expired.document.is_none());
}

#[test]
fn muse_build_mark_is_not_a_prerelease() {
    use super::resolve::{compare_for, same_version_for};
    use std::cmp::Ordering;
    // The failure of OWNER-FIRST-RUN point 2: the version setup fetch
    // chooses was refused as below the minimum, through plain semver.
    assert_eq!(
        compare_for("meta.muse", "1.4.14-R7309.1", "1.4.14"),
        Ordering::Greater
    );
    assert_eq!(
        compare_for("meta.muse", "1.4.14-R7309.1", "1.4.13"),
        Ordering::Greater
    );
    assert_eq!(
        compare_for("meta.muse", "1.4.13-R7309.1", "1.4.14"),
        Ordering::Less
    );
    assert!(!same_version_for("meta.muse", "1.4.14-R7309.1", "1.4.14"));
    // Another Muse pre-release is still a pre-release, and every
    // other vendor keeps plain semver.
    assert_eq!(
        compare_for("meta.muse", "1.4.14-beta", "1.4.14"),
        Ordering::Less
    );
    assert_eq!(
        compare_for("openai.codex", "1.0.0-alpha", "1.0.0"),
        Ordering::Less
    );
    // Admission itself, through the old entry: a block whose minimum
    // is the plain release admits the build-marked build of it.
    let mut block = floor().block("meta.muse").unwrap().clone();
    block.min_version = "1.4.14".into();
    block.check_minimum("1.4.14-R7309.1").unwrap();
}

#[test]
fn shipped_floor_versions_pass_the_pre_download_rule() {
    use super::resolve::{Target, pre_download_refusal};
    let floor = floor();
    for block in &floor.clis {
        for row in &block.versions {
            for platform in &row.platforms {
                let target = Target {
                    runtime_id: &block.runtime_id,
                    os: &platform.os,
                    arch: &platform.arch,
                };
                assert_eq!(
                    pre_download_refusal(&floor, &target, &row.version),
                    None,
                    "{} {} {}/{}",
                    block.runtime_id,
                    row.version,
                    platform.os,
                    platform.arch
                );
            }
        }
    }
}

#[test]
fn firstday_muse_builds_keep_distinct_rows_minimums_and_denials() {
    use super::resolve::{Target, compare_for, pre_download_refusal, same_version_for};
    let versions = [
        "1.4.14-beta",
        "1.4.14",
        "1.4.14-R9",
        "1.4.14-R10",
        "1.4.14-R7309.1",
        "1.4.14-R7309.10",
        "1.4.14-R8000.1",
        "1.4.15-beta",
    ];
    for (i, a) in versions.iter().enumerate() {
        for (j, b) in versions.iter().enumerate() {
            assert_eq!(compare_for("muse", a, b), i.cmp(&j), "{a} {b}");
            assert_eq!(same_version_for("meta.muse", a, b), i == j);
        }
    }
    let mut list = floor();
    let id = "meta.muse";
    let target = Target {
        runtime_id: id,
        os: "linux",
        arch: "x86_64",
    };
    let old = versions[4];
    let new = versions[6];
    let block = list.clis.iter_mut().find(|b| b.runtime_id == id).unwrap();
    let mut row = block.versions[0].clone();
    row.version = new.into();
    row.platforms[0].executable.sha256 = "a".repeat(64);
    block.versions.push(row);
    assert_ne!(
        block.row(old, "linux", "x86_64"),
        block.row(new, "linux", "x86_64")
    );
    block.min_version = new.into();
    assert_eq!(
        pre_download_refusal(&list, &target, old).unwrap().reason,
        super::VERSION_DOWNGRADE
    );
    list.deny.push(super::document::DenyEntry {
        runtime_id: id.into(),
        version: Some(old.into()),
        executable_sha256: None,
    });
    assert_eq!(
        pre_download_refusal(&list, &target, old).unwrap().reason,
        super::VERSION_REVOKED
    );
    assert_eq!(pre_download_refusal(&list, &target, new), None);
}

#[test]
fn firstday_signed_and_pre_download_checks_share_policy_platform_and_denial() {
    use super::resolve::{Target, pre_download_refusal, resolve_launch};
    let mut list = super::production_floor().unwrap();
    let target = Target {
        runtime_id: "meta.muse",
        os: "linux",
        arch: "x86_64",
    };
    let version = "1.4.14-R7309.1";
    let hash = list
        .block(target.runtime_id)
        .unwrap()
        .row(version, "linux", "x86_64")
        .unwrap()
        .executable
        .sha256
        .clone();
    let check = |list: &super::document::ListDocument, reason| {
        assert_eq!(
            pre_download_refusal(list, &target, version).unwrap().reason,
            reason
        );
        assert_eq!(
            resolve_launch(list, &[], &[], "", None, &target, &hash, &|_| true)
                .unwrap_err()
                .reason,
            reason
        );
    };
    list.policies
        .iter_mut()
        .find(|p| p.runtime_id == target.runtime_id)
        .unwrap()
        .min_version = "1.5.0".into();
    check(&list, super::VERSION_DOWNGRADE);
    list.deny.push(super::document::DenyEntry {
        runtime_id: target.runtime_id.into(),
        version: None,
        executable_sha256: Some(hash.clone()),
    });
    check(&list, super::VERSION_REVOKED);
    for (os, arch) in [("windows", "x86_64"), ("linux", "unsupported")] {
        let target = Target {
            runtime_id: "google.agy",
            os,
            arch,
        };
        assert_eq!(
            pre_download_refusal(&list, &target, "1.5.30")
                .unwrap()
                .reason,
            super::PLATFORM_UNREVIEWED
        );
    }
}
