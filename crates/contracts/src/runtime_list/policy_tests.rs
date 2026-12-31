use super::*;
use crate::runtime_list::admissions::{LocalAdmission, LocalKind, VendorEvidence};
use crate::runtime_list::document::{ListDocument, parse_document, render_document};
use crate::runtime_list::merge::merge;
use crate::runtime_list::resolve::{
    AdmissionKind, Target, record_evidence_holds, resolve_launch, vendor_evidence_verifiable,
};
use crate::runtime_list::verify::{NpmKey, p256_spki_from_point};
use crate::runtime_list::{LAUNCH_UNVERIFIED, production_floor};
use base64::Engine as _;
use ring::signature::KeyPair as _;

fn test_sri() -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode([7u8; 64])
    )
}

/// An ephemeral registry signer standing in for the pinned vendor key: the
/// key setup would verify against, plus the private half setup used.
fn test_signer() -> (NpmKey, ring::signature::EcdsaKeyPair) {
    let rng = ring::rand::SystemRandom::new();
    let alg = &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
    let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let pair = ring::signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
    let key = NpmKey {
        key_id: "SHA256:test".into(),
        spki_der: p256_spki_from_point(pair.public_key().as_ref()),
    };
    (key, pair)
}

fn sign(
    pair: &ring::signature::EcdsaKeyPair,
    package: &str,
    platform_version: &str,
    integrity: &str,
) -> String {
    let rng = ring::rand::SystemRandom::new();
    let message = format!("{package}@{platform_version}:{integrity}");
    base64::engine::general_purpose::STANDARD
        .encode(pair.sign(&rng, message.as_bytes()).unwrap().as_ref())
}

fn policy_value(platform: serde_json::Value) -> serde_json::Value {
    serde_json::json!([{
        "runtime_id": "example.tool",
        "protocol_id": "openai.codex.app-server.v2",
        "min_version": "1.0.0",
        "evidence": "npm-registry-signature",
        "npm_package": "@example/tool",
        "platforms": [platform],
    }])
}

fn npm_platform() -> serde_json::Value {
    serde_json::json!({
        "os": "linux", "arch": "x86_64", "npm_platform": "linux-x64",
        "package_root": "package", "executable": "bin/tool", "helpers": [],
    })
}

fn refused(value: serde_json::Value) -> String {
    parse_policies(&value, "policies").unwrap_err().detail
}

#[test]
fn compiled_policies_cover_first_wave_runtimes_on_linux_and_windows() {
    let policies = compiled_policies().unwrap();
    let ids: Vec<&str> = policies.iter().map(|p| p.runtime_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "openai.codex",
            "github.copilot",
            "meta.muse",
            "google.agy",
            "xai.grok",
            "pi.pi"
        ]
    );
    for runtime in ["openai.codex", "github.copilot", "meta.muse"] {
        let policy = policies.iter().find(|p| p.runtime_id == runtime).unwrap();
        for os in ["linux", "windows"] {
            assert!(
                policy.platform(os, "x86_64").is_some(),
                "{runtime} needs a {os} policy"
            );
        }
    }
    let agy = policies
        .iter()
        .find(|p| p.runtime_id == "google.agy")
        .unwrap();
    assert!(agy.platform("windows", "x86_64").is_none());
    let codex = &policies[0];
    assert!(codex.client_verifiable() && !codex.checksum_only());
    let windows = codex.platform("windows", "x86_64").unwrap();
    assert_eq!(windows.executable, "bin/codex.exe");
    assert_eq!(
        windows.egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
    let muse = policies
        .iter()
        .find(|p| p.runtime_id == "meta.muse")
        .unwrap();
    assert!(muse.checksum_only() && !muse.client_verifiable());
    assert!(agy.checksum_only());
    assert_eq!(production_floor().unwrap().policies, policies);
}

#[test]
fn npm_coordinates_cover_suffixed_and_per_platform_packages() {
    let policies = compiled_policies().unwrap();
    let codex = &policies[0];
    let coordinates = codex
        .platform("windows", "x86_64")
        .unwrap()
        .npm_coordinates(codex.npm_package.as_deref(), "0.174.0")
        .unwrap();
    assert_eq!(coordinates.package, "@openai/codex");
    assert_eq!(coordinates.document_version, "0.174.0-win32-x64");
    assert_eq!(
        coordinates.package_root,
        "package/vendor/x86_64-pc-windows-msvc"
    );
    let copilot = &policies[1];
    let platform = copilot.platform("linux", "x86_64").unwrap();
    let coordinates = platform
        .npm_coordinates(copilot.npm_package.as_deref(), "1.0.110")
        .unwrap();
    assert_eq!(coordinates.package, "@github/copilot-linux-x64");
    assert_eq!(coordinates.document_version, "1.0.110");
    assert!(platform.npm_evidence_matches(
        copilot.npm_package.as_deref(),
        "1.0.110",
        "@github/copilot-linux-x64",
        "1.0.110"
    ));
    assert!(!platform.npm_evidence_matches(
        copilot.npm_package.as_deref(),
        "1.0.110",
        "@github/copilot",
        "1.0.110-linux-x64"
    ));
    assert!(!platform.npm_evidence_matches(
        copilot.npm_package.as_deref(),
        "1.0.111",
        "@github/copilot-linux-x64",
        "1.0.110"
    ));
    let codex_linux = codex.platform("linux", "x86_64").unwrap();
    assert!(codex_linux.npm_evidence_matches(
        codex.npm_package.as_deref(),
        "0.174.0",
        "@openai/codex",
        "0.174.0-linux-x64"
    ));
    assert!(!codex_linux.npm_evidence_matches(
        codex.npm_package.as_deref(),
        "0.174.0",
        "@openai/codex-evil",
        "0.174.0-linux-x64"
    ));
    assert!(!codex_linux.npm_evidence_matches(
        codex.npm_package.as_deref(),
        "0.174.0",
        "@openai/codex",
        "0.175.0-linux-x64"
    ));
}

#[test]
fn malformed_policies_are_refused_with_the_field() {
    assert!(parse_policies(&policy_value(npm_platform()), "policies").is_ok());
    let mut both = npm_platform();
    both["npm_package"] = "@example/tool-linux-x64".into();
    assert!(refused(policy_value(both)).contains("exactly one of"));
    let mut neither = npm_platform();
    neither.as_object_mut().unwrap().remove("npm_platform");
    assert!(refused(policy_value(neither)).contains("exactly one of"));
    let mut escape = npm_platform();
    escape["executable"] = "../tool".into();
    assert!(refused(policy_value(escape)).contains("`executable`"));
    let mut unknown = npm_platform();
    unknown["sha256"] = "a".into();
    assert!(refused(policy_value(unknown)).contains("unknown key `sha256`"));
    let mut linux_egress = npm_platform();
    linux_egress["egress_hosts"] = serde_json::json!(["api.example.com"]);
    assert!(refused(policy_value(linux_egress)).contains("egress"));
    let mut bad_package = npm_platform();
    bad_package.as_object_mut().unwrap().remove("npm_platform");
    bad_package["npm_package"] = "Not A Package".into();
    assert!(refused(policy_value(bad_package)).contains("npm package name"));
    let twice = serde_json::json!([
        policy_value(npm_platform())[0].clone(),
        policy_value(npm_platform())[0].clone(),
    ]);
    assert!(refused(twice).contains("duplicate runtime_id"));
    let mut doubled = policy_value(npm_platform());
    doubled[0]["platforms"] = serde_json::json!([npm_platform(), npm_platform()]);
    assert!(refused(doubled).contains("duplicate platform"));
    let mut unknown_evidence = policy_value(npm_platform());
    unknown_evidence[0]["evidence"] = "checksum".into();
    assert!(refused(unknown_evidence).contains("unknown evidence"));
}

fn signed_document_with(policies: serde_json::Value) -> ListDocument {
    let mut value: serde_json::Value =
        serde_json::from_slice(&render_document(&production_floor().unwrap())).unwrap();
    value["policies"] = policies;
    parse_document(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn a_signed_list_may_add_a_policy_but_never_change_a_compiled_one() {
    let floor = production_floor().unwrap();
    let round_trip = parse_document(&render_document(&floor)).unwrap();
    assert_eq!(round_trip.policies, floor.policies);

    let added = signed_document_with({
        let mut all = policies_json(&floor.policies);
        all.as_array_mut()
            .unwrap()
            .push(policy_value(npm_platform())[0].clone());
        all
    });
    let merged = merge(&floor, Some(&added));
    let block = merged
        .block("example.tool")
        .expect("policy runtime gets a block");
    assert!(block.versions.is_empty());
    assert_eq!(block.npm_package.as_deref(), Some("@example/tool"));
    assert!(merged.policy("example.tool").is_some());

    // A changed compiled policy refuses nothing: the merge keeps the
    // floor's policy, since a list can only raise.
    let mut weakened = policies_json(&floor.policies);
    weakened[2]["evidence"] = "none".into();
    let changed = signed_document_with(weakened);
    let merged = merge(&floor, Some(&changed));
    assert_eq!(merged.policy("meta.muse"), floor.policy("meta.muse"));
}

#[test]
fn merge_adds_blocks_only_for_client_verifiable_policies() {
    let floor = production_floor().unwrap();
    let merged = merge(&floor, None);
    // The packed floor holds the accepted rows per first-release runtime;
    // the merge keeps every block with its versions.
    for original in &floor.clis {
        let runtime_id = &original.runtime_id;
        let block = merged.block(runtime_id).expect(runtime_id);
        assert_eq!(block.versions, original.versions, "{runtime_id}");
        assert!(!crate::runtime_list::merge::is_policy_only(&merged, block));
    }
    // Blocks are still added only for client-verifiable policies when the
    // floor does not carry them.
    let mut stripped = floor.clone();
    stripped
        .clis
        .retain(|block| block.runtime_id == "openai.codex");
    let added = merge(&stripped, None);
    let codex = added.block("openai.codex").unwrap();
    assert_eq!(
        codex.versions,
        floor.block("openai.codex").unwrap().versions
    );
    assert!(!crate::runtime_list::merge::is_policy_only(&added, codex));
    let copilot = added.block("github.copilot").expect("npm policy block");
    assert!(copilot.versions.is_empty());
    assert_eq!(copilot.min_version, "1.0.104");
    assert!(crate::runtime_list::merge::is_policy_only(&added, copilot));
    for checksum_only in ["meta.muse", "google.agy"] {
        assert!(added.block(checksum_only).is_none(), "{checksum_only}");
        assert!(added.policy(checksum_only).is_some(), "{checksum_only}");
    }
    let mut raised = floor.clone();
    raised.policies[0].min_version = "0.200.0".into();
    assert_eq!(
        merge(&raised, None)
            .block("openai.codex")
            .unwrap()
            .min_version,
        "0.163.0",
        "a signed block keeps its own minimum"
    );
}

fn windows_record(admission: LocalKind) -> LocalAdmission {
    LocalAdmission {
        runtime_id: "openai.codex".into(),
        version: "0.174.0".into(),
        os: "windows".into(),
        arch: "x86_64".into(),
        admission,
        executable_sha256: "c".repeat(64),
        helpers: Vec::new(),
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "sha256:digest".into(),
        vendor_evidence: (admission == LocalKind::LocalVerified).then(|| VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: "0.174.0-win32-x64".into(),
            integrity: test_sri(),
            keyid: "SHA256:test".into(),
            // Not a registry signature: this record resolves for launch
            // but never yields verified endpoints.
            signature: "fixture-signature".into(),
        }),
        data_dir_identity: "/data".into(),
        machine_id: Some("machine".into()),
        actor: "human:op".into(),
        confirmed_warning: (admission == LocalKind::UserConfirmed).then(|| "warning".into()),
        snapshot: None,
        admitted_at: "2026-12-20T00:00:00Z".into(),
    }
}

/// The fixture record with the registry signature setup would have
/// verified: same shape a genuine setup writes.
fn verified_record(pair: &ring::signature::EcdsaKeyPair, key: &NpmKey) -> LocalAdmission {
    let mut record = windows_record(LocalKind::LocalVerified);
    let evidence = record.vendor_evidence.as_mut().unwrap();
    evidence.keyid.clone_from(&key.key_id);
    evidence.signature = sign(
        pair,
        &evidence.package,
        &evidence.npm_platform_version,
        &evidence.integrity,
    );
    record
}

#[test]
fn policy_verified_windows_record_resolves_with_policy_egress_hosts() {
    let merged = merge(&production_floor().unwrap(), None);
    let (key, pair) = test_signer();
    let keys = [key];
    let record = verified_record(&pair, &keys[0]);
    assert!(vendor_evidence_verifiable(&record, &keys));
    let target = Target {
        runtime_id: "openai.codex",
        os: "windows",
        arch: "x86_64",
    };
    let identity = resolve_launch(
        &merged,
        std::slice::from_ref(&record),
        &keys,
        "/data",
        Some("machine"),
        &target,
        &record.executable_sha256,
        &|_| true,
    )
    .unwrap();
    assert_eq!(identity.admission, AdmissionKind::LocalVerified);
    assert!(identity.evidence_verifiable);
    assert_eq!(identity.executable_relpath, "bin/codex.exe");
    assert_eq!(
        identity.egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
    // The same record under keys that do not verify its signature still
    // resolves for launch, but carries no verified endpoints.
    let without_hosts = resolve_launch(
        &merged,
        std::slice::from_ref(&record),
        &[],
        "/data",
        Some("machine"),
        &target,
        &record.executable_sha256,
        &|_| true,
    )
    .unwrap();
    assert_eq!(without_hosts.admission, AdmissionKind::LocalVerified);
    assert!(!without_hosts.evidence_verifiable);
    assert!(without_hosts.egress_hosts.is_empty());
    let mut wrong_package = record.clone();
    wrong_package.vendor_evidence.as_mut().unwrap().package = "@evil/codex".into();
    let refusal = resolve_launch(
        &merged,
        &[wrong_package],
        &keys,
        "/data",
        Some("machine"),
        &target,
        &record.executable_sha256,
        &|_| true,
    )
    .unwrap_err();
    assert_eq!(refusal.reason, LAUNCH_UNVERIFIED);
}

#[test]
fn local_verified_record_without_verifiable_evidence_resolves_without_hosts() {
    let merged = merge(&production_floor().unwrap(), None);
    let (key, pair) = test_signer();
    let keys = [key];
    let target = Target {
        runtime_id: "openai.codex",
        os: "windows",
        arch: "x86_64",
    };
    let resolve = |record: &LocalAdmission| {
        resolve_launch(
            &merged,
            std::slice::from_ref(record),
            &keys,
            "/data",
            Some("machine"),
            &target,
            &record.executable_sha256,
            &|_| true,
        )
    };
    let verified = verified_record(&pair, &keys[0]);
    assert!(vendor_evidence_verifiable(&verified, &keys));
    assert_eq!(
        resolve(&verified).unwrap().admission,
        AdmissionKind::LocalVerified
    );
    assert_eq!(
        resolve(&verified).unwrap().egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
    // A record whose integrity cannot name the verified artifact still
    // resolves for launch, but carries no verified endpoints.
    let mut unverifiable = verified.clone();
    unverifiable.vendor_evidence.as_mut().unwrap().integrity = "sha512-fixture".into();
    assert!(!vendor_evidence_verifiable(&unverifiable, &keys));
    let identity = resolve(&unverifiable).unwrap();
    assert_eq!(identity.admission, AdmissionKind::LocalVerified);
    assert!(
        identity.egress_hosts.is_empty(),
        "no verified artifact, no verified endpoints: {identity:?}"
    );
    // A well-formed SRI string alone grants nothing either: 64 hand-written
    // bytes with a signature that does not verify still resolve for launch
    // with no verified endpoints.
    let mut synthetic = verified.clone();
    let evidence = synthetic.vendor_evidence.as_mut().unwrap();
    evidence.integrity = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode([0u8; 64])
    );
    evidence.signature =
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
            .into();
    assert!(!vendor_evidence_verifiable(&synthetic, &keys));
    let identity = resolve(&synthetic).unwrap();
    assert_eq!(identity.admission, AdmissionKind::LocalVerified);
    assert!(!identity.evidence_verifiable);
    assert!(
        identity.egress_hosts.is_empty(),
        "a well-formed SRI without a verifying signature grants no endpoints: {identity:?}"
    );
}

#[test]
fn user_confirmed_record_for_npm_runtime_does_not_resolve() {
    let merged = merge(&production_floor().unwrap(), None);
    let record = windows_record(LocalKind::UserConfirmed);
    assert!(!vendor_evidence_verifiable(&record, &[]));
    let refusal = resolve_launch(
        &merged,
        std::slice::from_ref(&record),
        &[],
        "/data",
        Some("machine"),
        &Target {
            runtime_id: "openai.codex",
            os: "windows",
            arch: "x86_64",
        },
        &record.executable_sha256,
        &|_| true,
    )
    .unwrap_err();
    assert_eq!(refusal.reason, LAUNCH_UNVERIFIED);
    assert_eq!(refusal.field, "vendor_evidence");
}

#[test]
fn linux_record_resolves_without_relay_hosts_whatever_the_evidence_shape() {
    let merged = merge(&production_floor().unwrap(), None);
    let mut record = windows_record(LocalKind::LocalVerified);
    record.os = "linux".into();
    record
        .vendor_evidence
        .as_mut()
        .unwrap()
        .npm_platform_version = "0.174.0-linux-x64".into();
    record.vendor_evidence.as_mut().unwrap().integrity = "sha512-fixture".into();
    let identity = resolve_launch(
        &merged,
        std::slice::from_ref(&record),
        &[],
        "/data",
        Some("machine"),
        &Target {
            runtime_id: "openai.codex",
            os: "linux",
            arch: "x86_64",
        },
        &record.executable_sha256,
        &|_| true,
    )
    .unwrap();
    assert_eq!(identity.admission, AdmissionKind::LocalVerified);
    assert!(
        identity.egress_hosts.is_empty(),
        "Linux names no relay hosts: {identity:?}"
    );
}

#[test]
fn checksum_only_policy_never_accepts_a_local_record() {
    let merged = merge(&production_floor().unwrap(), None);
    let mut record = windows_record(LocalKind::LocalVerified);
    record.runtime_id = "meta.muse".into();
    record.protocol_id = "meta.muse.one-shot.v1".into();
    // Even a signed block that claims npm evidence for the runtime cannot
    // override the checksum-only policy.
    let block = crate::runtime_list::document::CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: "meta.muse.one-shot.v1".into(),
        min_version: "1.4.14".into(),
        vendor_evidence_kind: crate::runtime_list::document::EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: Vec::new(),
    };
    assert!(record_evidence_holds(&block, None, &{
        let mut npm = record.clone();
        npm.vendor_evidence.as_mut().unwrap().npm_platform_version = "0.174.0-win32-x64".into();
        npm.version = "0.174.0".into();
        npm
    }));
    assert!(!record_evidence_holds(
        &block,
        merged.policy("meta.muse"),
        &record
    ));
    let codex = merged.block("openai.codex").unwrap();
    let confirmed = windows_record(LocalKind::UserConfirmed);
    assert!(!record_evidence_holds(
        codex,
        merged.policy("openai.codex"),
        &confirmed
    ));
}

#[test]
fn unverified_updates_ask_by_default_and_auto_only_continues_an_opt_in() {
    use UnverifiedDecision::*;
    use UpdatePolicy::*;
    assert_eq!(UpdatePolicy::default(), AskEachVersion);
    assert_eq!(decide_unverified(AskEachVersion, true, false), ConfirmedNow);
    assert_eq!(
        decide_unverified(AskEachVersion, false, true),
        NeedsConfirmation
    );
    assert_eq!(
        decide_unverified(AskEachVersion, false, false),
        NeedsConfirmation
    );
    assert_eq!(
        decide_unverified(AcceptAutomatically, false, true),
        AcceptedAutomatically
    );
    assert_eq!(
        decide_unverified(AcceptAutomatically, false, false),
        NeedsConfirmation
    );
    assert_eq!(
        decide_unverified(AcceptAutomatically, true, false),
        ConfirmedNow
    );
    let mut settings = std::collections::BTreeMap::new();
    settings.insert("example.tool".to_owned(), AcceptAutomatically);
    let bytes = render_update_policies(&settings);
    assert_eq!(parse_update_policies(&bytes).unwrap(), settings);
    assert!(parse_update_policies(br#"{"example.tool":"always"}"#).is_err());
    assert!(parse_update_policies(b"[]").is_err());
}

#[test]
fn grok_and_pi_have_fixed_linux_download_policies() {
    let policies = compiled_policies().unwrap();
    for (id, expected) in [("xai.grok", "grok"), ("pi.pi", "pi/pi")] {
        let policy = policies
            .iter()
            .find(|p| p.runtime_id == id)
            .expect("policy exists");
        assert_eq!(
            policy.platform("linux", "x86_64").unwrap().executable,
            expected
        );
        assert!(policy.platform("windows", "x86_64").is_none());
        assert!(policy.checksum_only());
    }
}

fn fetched_evidence() -> VendorEvidence {
    VendorEvidence {
        kind: "reviewed-table-fetch".into(),
        package: "https://x.ai/cli/unified/agent-host-2.0.21-linux-x86_64".into(),
        npm_platform_version: String::new(),
        integrity: test_sri(),
        keyid: "reviewed-releases".into(),
        signature: String::new(),
    }
}

fn fetched_record() -> LocalAdmission {
    let mut record = windows_record(LocalKind::LocalVerified);
    record.runtime_id = "xai.grok".into();
    record.version = "2.0.21".into();
    record.os = "linux".into();
    record.protocol_id = "xai.grok.acp.v1".into();
    record.vendor_evidence = Some(fetched_evidence());
    record
}

#[test]
fn hashless_signed_row_accepts_a_reviewed_table_fetch_record() {
    let merged = merge(&production_floor().unwrap(), None);
    let block = merged.block("xai.grok").unwrap();
    let policy = merged.policy("xai.grok");
    assert!(policy.is_some_and(|policy| policy.checksum_only()));
    assert!(record_evidence_holds(block, policy, &fetched_record()));
    // A version the signed row does not name is not covered.
    let mut newer = fetched_record();
    newer.version = "2.0.22".into();
    assert!(!record_evidence_holds(block, policy, &newer));
    // Neither is a record whose evidence does not name a verified fetch.
    let mut kind = fetched_record();
    kind.vendor_evidence.as_mut().unwrap().kind = "npm-registry-signature".into();
    assert!(!record_evidence_holds(block, policy, &kind));
    let mut integrity = fetched_record();
    integrity.vendor_evidence.as_mut().unwrap().integrity = "sha512-fixture".into();
    assert!(!record_evidence_holds(block, policy, &integrity));
    let mut keyid = fetched_record();
    keyid.vendor_evidence.as_mut().unwrap().keyid = "someone-else".into();
    assert!(!record_evidence_holds(block, policy, &keyid));
    // A row the signed list names with hashes keeps the old rule: no local
    // record is accepted under it.
    let mut hashed = block.clone();
    hashed.versions[0]
        .platforms
        .push(crate::runtime_list::document::PlatformRow {
            download: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            npm_platform_version: None,
            archive_sri: Some(test_sri()),
            package_root: None,
            manifest_sha256: None,
            manifest_url: None,
            executable: crate::runtime_list::document::FileEntry {
                relpath: "grok".into(),
                sha256: "e".repeat(64),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,

            replaces: None,
        });
    assert!(!record_evidence_holds(&hashed, policy, &fetched_record()));
    // And a meta-manifest policy still never accepts a local record.
    let muse = merged.block("meta.muse").unwrap();
    let mut muse_record = fetched_record();
    muse_record.runtime_id = "meta.muse".into();
    muse_record.version = "1.4.14-R7309.1".into();
    muse_record.protocol_id = "meta.muse.one-shot.v1".into();
    assert!(!record_evidence_holds(
        muse,
        merged.policy("meta.muse"),
        &muse_record
    ));
}

#[test]
fn reviewed_table_fetch_is_verifiable_evidence() {
    assert!(vendor_evidence_verifiable(&fetched_record(), &[]));
    let mut tampered = fetched_record();
    tampered.vendor_evidence.as_mut().unwrap().integrity = "sha512-fixture".into();
    assert!(!vendor_evidence_verifiable(&tampered, &[]));
}

#[test]
fn https_binary_policy_parses_as_checksum_only_and_never_client_verifiable() {
    let value = serde_json::json!([{
        "runtime_id": "xai.grok",
        "protocol_id": "xai.grok.acp.v1",
        "min_version": "2.0.21",
        "evidence": "https-binary-sha512",
        "platforms": [{
            "os": "linux", "arch": "x86_64",
            "executable": "grok", "helpers": [],
        }],
    }]);
    let policies = parse_policies(&value, "policies").unwrap();
    assert_eq!(policies.len(), 1);
    let grok = &policies[0];
    assert!(grok.checksum_only());
    assert!(!grok.client_verifiable());
    assert!(grok.platform("linux", "x86_64").is_some());
}
