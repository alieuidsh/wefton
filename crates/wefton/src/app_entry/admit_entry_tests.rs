#[allow(clippy::duplicate_mod)]
#[path = "../../../setup/tests/it/n01_r1b/fakes.rs"]
mod fakes;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use fakes::FrozenClock;

#[cfg(target_os = "linux")]
use super::tests::run_with_floor;
use super::tests::{
    FakeProbe, Harness, SCRIPT_HASH, harness, identity, now, registry_file, rows, run,
    run_with_registry, run_with_registry_keys,
};
use crate::app_entry::n01_setup::offered_runtimes;
use crate::app_entry::runtime_test_support::{
    FakeFetch, TEST_LIST_KEY, TestKeys, ViaProbe, floor_for, list_inputs, probe_time, tarball,
};
use wefton_contracts::proto_vocab::PluginState;
use wefton_execution_ports::process::LocalProbeStatus;
use wefton_foundation::core_error::JsonValue;
use wefton_plugins::registry::n01_runtime_list_store::read_admissions;
use wefton_state_ports::store::InsertRecord;
use wefton_transports::runtime_identity::RuntimeIdentity;
#[cfg(target_os = "linux")]
use wefton_transports::runtime_identity::{intern, production_table, unresolved_identity};
use wefton_transports::xport_native_rpc::codex_contract::{
    AGY_PROTOCOL_ID, COPILOT_ACP_PROTOCOL_ID, MUSE_PROTOCOL_ID,
};

#[test]
fn mark_ready_failure_deletes_probe_row_and_offers_nothing() {
    let h = harness();
    std::fs::create_dir_all(h.root.path().join("runtimes")).unwrap();
    std::fs::write(
        registry_file(&h),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"DISCOVERED","kind":"AgentRuntimePlugin","metadata":{"id":"openai.codex"}}]}"#,
    )
    .unwrap();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (status, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("runtime_ready_failed"), "{out}");
    assert!(
        rows(&h).is_empty(),
        "mark failure must delete the probe row: {:?}",
        rows(&h)
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty(),
        "mark failure must offer nothing"
    );
    assert!(
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
            .unwrap()
            .iter()
            .all(|entry| entry.state != wefton_contracts::proto_vocab::PluginState::Ready),
        "mark failure must leave no Ready"
    );
}

#[test]
fn muse_measured_incompatible_surface_refused_through_entry() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow,
    };
    struct BadSurface {
        inner: Arc<crate::app_entry::runtime_test_support::ScriptedIsolated>,
    }
    impl super::super::runtime_isolated::IsolatedRuntimePort for BadSurface {
        fn version_line(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            timeout: Duration,
        ) -> Result<String, &'static str> {
            self.inner.version_line(candidate, timeout)
        }
        fn schema_files(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            files: &[&str],
            timeout: Duration,
        ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
            self.inner.schema_files(candidate, files, timeout)
        }
        fn help_surface(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<Vec<u8>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(b"muse --json --model".to_vec())
        }
    }
    let h = harness();
    let keys = TestKeys::new();
    let mut doc = floor_for(&[identity(SCRIPT_HASH)]);
    doc.clis = vec![CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: wefton_transports::xport_native_rpc::codex_contract::MUSE_PROTOCOL_ID.into(),
        min_version: "1.4.14-R7309.1".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.4.14-R7309.1".into(),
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
                manifest_sha256: Some(SCRIPT_HASH.into()),
                manifest_url: Some("https://example.invalid/muse-manifest.json".into()),
                executable: FileEntry {
                    relpath: "bin/muse".into(),
                    sha256: SCRIPT_HASH.into(),
                },
                helpers: vec![],

                replaces: None,
            }],
        }],
    }];
    let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
        r#"{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{"id":"meta.muse"},"spec":{"transport":{"driver":"one-shot"}}}"#,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    let isolated = crate::app_entry::runtime_test_support::ScriptedIsolated::new(
        "muse 1.4.14-R7309.1",
        Some(crate::app_entry::runtime_test_support::dump_0_171()),
    );
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(BadSurface { inner: isolated }),
        list: list_inputs(doc, &keys, Arc::new(FakeFetch::default())),
        registry: vec![],
        manifests: Some(vec![manifest]),
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let (report, _) = super::run_admission_entry(
        &["--runtime-binary".to_string(), binary],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let result = report
        .results
        .iter()
        .find(|row| row.runtime == "meta.muse")
        .expect("muse result");
    assert!(!result.probed, "{report:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some("runtime_compat_probe_unavailable"),
        "{report:?}"
    );
    assert!(rows(&h).is_empty(), "incompatible muse writes no probe row");
    assert!(
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
            .unwrap()
            .iter()
            .all(|entry| entry.state != wefton_contracts::proto_vocab::PluginState::Ready),
        "incompatible muse leaves no Ready"
    );
}

fn copilot_reviewed(hash: &str, protocol: Option<&str>) -> RuntimeIdentity {
    RuntimeIdentity {
        runtime_id: "github.copilot".into(),
        runtime_version: "1.0.104".into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        binary_hash: hash.into(),
        schema_hash: None,
        protocol_id: protocol.map(str::to_owned),
    }
}

fn copilot_version_probe() -> Arc<FakeProbe> {
    FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("GitHub Copilot CLI 1.0.104."),
    )
}

fn stage_npm_evidence(
    h: &Harness,
    keys: &TestKeys,
    runtime: &str,
    package: &str,
    platform_version: &str,
    exe_relpath: &str,
) -> String {
    let script = std::fs::read(&h.binary).unwrap();
    let member = format!("package/{exe_relpath}");
    let npm_tarball = tarball(&[(member.as_str(), script.as_slice())]);
    let staged = h
        .root
        .path()
        .join(format!("staged-npm-{}", runtime.replace('.', "-")));
    std::fs::create_dir_all(&staged).unwrap();
    std::fs::write(
        staged.join("vendor.json"),
        format!(
            "{{\"kind\":\"npm-registry-signature\",\"runtime\":\"{runtime}\",\"package\":\"{package}\",\"platform_version\":\"{platform_version}\",\"package_root\":\"package\",\"exe_relpath\":\"{exe_relpath}\"}}"
        ),
    )
    .unwrap();
    std::fs::write(
        staged.join("registry-document"),
        keys.npm_document(
            package,
            platform_version.strip_suffix("-linux-x64").unwrap(),
            &npm_tarball,
            "https://registry.npmjs.org/staged-fixture/-/fixture.tgz",
        ),
    )
    .unwrap();
    std::fs::write(staged.join("tarball"), &npm_tarball).unwrap();
    staged.to_str().unwrap().to_owned()
}

fn stage_meta_evidence(h: &Harness, runtime: &str, sha256: &str) -> String {
    let script = std::fs::read(&h.binary).unwrap();
    let staged = h
        .root
        .path()
        .join(format!("staged-meta-{}", runtime.replace('.', "-")));
    std::fs::create_dir_all(&staged).unwrap();
    std::fs::write(
        staged.join("vendor.json"),
        format!(
            "{{\"kind\":\"meta-manifest-sha256\",\"runtime\":\"{runtime}\",\"executable_sha256\":\"{sha256}\"}}"
        ),
    )
    .unwrap();
    std::fs::write(staged.join("artifact"), &script).unwrap();
    staged.to_str().unwrap().to_owned()
}

fn candidate_row(out: &str) -> serde_json::Value {
    assert_eq!(
        out.lines().count(),
        1,
        "candidate stdout is one JSON document: {out}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(out.trim()).expect("candidate stdout parses");
    assert_eq!(parsed["front"], "machine", "{out}");
    assert_eq!(parsed["outcome"], "candidate", "{out}");
    assert_eq!(parsed["exit"], 0, "{out}");
    parsed["hostProbe"][0].clone()
}

#[test]
fn d49b_candidate_probe_passes_without_a_signed_entry_and_admits_nothing() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let registry = vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))];
    let keys = TestKeys::new();
    let staged_path = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let extra = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        &binary,
        "--vendor-evidence",
        &staged_path,
    ];
    let (status, out) = run_with_registry_keys(
        &h,
        probe.clone(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &extra,
        Some("human:op"),
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["runtime"], "github.copilot", "{out}");
    assert_eq!(row["status"], "candidate", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert!(row.get("reason").is_none(), "{out}");
    assert!(row.get("admission").is_none(), "{out}");
    assert_eq!(row["protocolCompatible"], true, "{out}");
    assert_eq!(row["protocolId"], COPILOT_ACP_PROTOCOL_ID, "{out}");
    assert_eq!(row["version"], "1.0.104", "{out}");
    assert!(row.get("binaryHash").is_none(), "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty(), "candidate probe writes no probe row");
    assert!(
        read_admissions(h.state.filesystem()).unwrap().is_empty(),
        "and no admission record"
    );
    assert!(
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
            .unwrap()
            .iter()
            .all(|entry| entry.state != PluginState::Ready),
        "and marks nothing ready"
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty()
    );
    let (status, out) = run_with_registry_keys(
        &h,
        copilot_version_probe(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &extra,
        None,
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    assert_eq!(candidate_row(&out)["candidate"], true, "{out}");
    assert!(rows(&h).is_empty(), "still nothing written");
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        registry,
        floor_for(&[identity(SCRIPT_HASH)]),
        &["--runtime", "github.copilot", "--runtime-binary", &binary],
        Some("human:op"),
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("runtime_signed_entry_missing"), "{out}");
    assert!(rows(&h).is_empty(), "the follow-up setup writes nothing");
}

#[test]
fn d49b_candidate_probe_refuses_a_tampered_binary_without_running_it() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(
            &"b".repeat(64),
            Some(COPILOT_ACP_PROTOCOL_ID),
        )],
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(row["reason"], "selected_launch_unverified", "{out}");
    assert_eq!(row["field"], "binary_hash", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert_eq!(probe.calls(), 0, "a tampered binary never runs");
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_without_a_reviewed_protocol_is_schema_unreviewed() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let keys = TestKeys::new();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let (status, out) = run_with_registry_keys(
        &h,
        copilot_version_probe(),
        vec![copilot_reviewed(SCRIPT_HASH, None)],
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged,
        ],
        Some("human:op"),
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["reason"], "runtime_schema_unreviewed", "{out}");
    assert_eq!(row["field"], "protocol_id", "{out}");
    assert_eq!(row["protocolCompatible"], false, "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert!(
        row["message"]
            .as_str()
            .is_some_and(|en| en.contains("1.0.104")),
        "{out}"
    );
    assert!(
        row["messageZh"]
            .as_str()
            .is_some_and(|zh| zh.contains("1.0.104") && !zh.is_ascii()),
        "{out}"
    );
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_needs_runtime_and_binary_in_both_languages() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let registry = vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))];
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &["--candidate-probe", "--runtime-binary", &binary],
        Some("human:op"),
    );
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("candidate_argument_invalid"), "{out}");
    assert!(
        out.contains("The candidate probe arguments are invalid."),
        "{out}"
    );
    assert!(out.contains("候選探查的參數無效"), "{out}");
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        registry,
        floor_for(&[identity(SCRIPT_HASH)]),
        &["--candidate-probe", "--runtime", "github.copilot"],
        Some("human:op"),
    );
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("candidate_argument_invalid"), "{out}");
    assert!(
        out.contains("The candidate probe arguments are invalid."),
        "{out}"
    );
    assert!(out.contains("候選探查的參數無效"), "{out}");
}

#[test]
fn d49b_candidate_probe_redacts_an_unoffered_runtime_in_both_languages() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let secret = "\x73k-D49B-redact-me-9f2c";
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            secret,
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("runtime_not_offered"), "{out}");
    assert!(
        out.contains("The requested runtime is not offered in this release."),
        "{out}"
    );
    assert!(out.contains("此版本未提供所要求的執行階段"), "{out}");
    assert!(
        !out.contains(secret),
        "the supplied value is redacted: {out}"
    );
    assert!(rows(&h).is_empty());
}

fn copilot_signed_block(
    min_version: &str,
    helper_sha256: String,
) -> wefton_contracts::runtime_list::document::CliBlock {
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    CliBlock {
        runtime_id: "github.copilot".into(),
        protocol_id: COPILOT_ACP_PROTOCOL_ID.into(),
        min_version: min_version.into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@github/copilot".into()),
        versions: vec![VersionRow {
            version: "1.0.104".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: Some("1.0.104-linux-x64".into()),
                archive_sri: None,
                package_root: Some("package".into()),
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/copilot".into(),
                    sha256: SCRIPT_HASH.into(),
                },
                helpers: vec![HelperEntry {
                    name: "helper".into(),
                    relpath: "bin/helper".into(),
                    sha256: helper_sha256,
                    gates_nested_sandbox_off: false,
                }],
                egress_hosts: Vec::new(),
                fallback_models: None,

                replaces: None,
            }],
        }],
    }
}

#[test]
fn d49b_candidate_probe_refuses_mismatched_signed_helpers_without_running_it() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.104", "c".repeat(64)));
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(row["reason"], "runtime_helper_unverified", "{out}");
    assert_eq!(row["field"], "helper", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert_eq!(probe.calls(), 0, "a mismatched closure never runs");
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_refuses_a_signed_row_missing_a_catalog_companion() {
    let h = harness();
    let probe = FakeProbe::good();
    let binary = h.binary.to_str().unwrap().to_owned();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    let linux = floor.clis[0].versions[0]
        .platforms
        .iter_mut()
        .find(|platform| platform.os == "linux" && platform.arch == "x86_64")
        .expect("floor carries a linux row");
    linux.helpers.retain(|helper| helper.name != "rg");
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![(&identity(SCRIPT_HASH)).into()],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "openai.codex",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(row["reason"], "runtime_helper_unverified", "{out}");
    assert_eq!(row["field"], "catalog", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert_eq!(probe.calls(), 0, "a catalog mismatch never runs");
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_passes_a_signed_row_with_matching_helpers() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.104", SCRIPT_HASH.into()));
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "candidate", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert!(row.get("reason").is_none(), "{out}");
    assert_eq!(row["protocolCompatible"], true, "{out}");
    assert_eq!(row["protocolId"], COPILOT_ACP_PROTOCOL_ID, "{out}");
    assert_eq!(row["version"], "1.0.104", "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty(), "candidate probe writes no probe row");
    assert!(
        read_admissions(h.state.filesystem()).unwrap().is_empty(),
        "and no admission record"
    );
}

#[test]
fn d49b_candidate_probe_refuses_a_signed_row_below_the_minimum() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.200", SCRIPT_HASH.into()));
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(row["reason"], "runtime_version_downgrade", "{out}");
    assert!(
        row.get("version").is_none(),
        "the signed minimum refuses before the version is measured, exactly as normal setup: {out}"
    );
    assert_eq!(row["candidate"], true, "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert_eq!(
        probe.calls(),
        0,
        "the signed minimum refuses before the version read"
    );
    assert!(rows(&h).is_empty());
}

#[test]
fn r94_candidate_mismatch_refusal_names_signed_version_not_child_token() {
    let h = harness();
    // The stand-in speaks a line the strict pattern accepts: this
    // test means the LATER step (the parsed version against the
    // signed one), not the line rule itself.
    let marker = "9.9.999";
    let hostile = format!("GitHub Copilot CLI {marker}.");
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some(&hostile));
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.104", SCRIPT_HASH.into()));
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(row["reason"], "selected_launch_unverified", "{out}");
    assert_eq!(row["field"], "runtime_version", "{out}");
    assert!(!out.contains(marker), "{out}");
    assert!(
        out.contains("1.0.104"),
        "the refusal names the signed version: {out}"
    );
    if let Some(version) = row.get("version") {
        assert_eq!(version, "1.0.104", "{out}");
    }
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty());
}

#[test]
fn r94_candidate_unmatched_line_refuses_with_no_child_words() {
    // The strict pattern reads candidates too. A line that
    // fits no strict rule refuses here with
    // runtime_version_line_unmatched, carrying no words of the
    // child (the old code fell back to the legacy last-word token).
    let h = harness();
    let marker = "MARKER-printable-123";
    let hostile = format!("copilot {marker}");
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some(&hostile));
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.104", SCRIPT_HASH.into()));
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "refused", "{out}");
    assert_eq!(
        row["reason"],
        wefton_contracts::runtime_list::VERSION_LINE_UNMATCHED,
        "{out}"
    );
    assert_eq!(row["field"], "version", "{out}");
    assert!(!out.contains(marker), "{out}");
    assert!(!out.contains(&hostile), "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty());
}

#[test]
fn r94_candidate_signed_row_with_matching_staging_passes() {
    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let keys = TestKeys::new();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.104", SCRIPT_HASH.into()));
    let (status, out) = run_with_registry_keys(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged,
        ],
        Some("human:op"),
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "candidate", "{out}");
    assert_eq!(row["admitted"], false, "{out}");
    assert!(row.get("reason").is_none(), "{out}");
    assert_eq!(row["version"], "1.0.104", "{out}");
    assert_eq!(row["artifactSha256"], SCRIPT_HASH, "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_refuses_when_the_trusted_list_is_unreadable() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    h.state
        .store()
        .insert(
            "runtime-lists",
            &InsertRecord {
                id: "current".into(),
                fields: BTreeMap::from([("sequence".into(), JsonValue::String("1".into()))]),
            },
        )
        .unwrap();
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("runtime_list_rejected"), "{out}");
    assert!(
        out.contains("A verified runtime list is unavailable."),
        "{out}"
    );
    assert!(out.contains("沒有可用且已驗證的執行階段清單"), "{out}");
    assert!(rows(&h).is_empty());
}

#[test]
fn d49b_candidate_probe_with_a_fresh_fetched_list_writes_no_state() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut newer = floor.clone();
    let mut row = newer.clis[0].versions[0].clone();
    row.version = "0.171.0".into();
    newer.clis[0].versions.push(row);
    let url = "https://example.invalid/runtime-list.json";
    let fetch = Arc::new(FakeFetch::default());
    fetch.serve(url, keys.envelope(&newer));
    let mut inputs = list_inputs(floor, &keys, fetch.clone());
    inputs.source = Some(url.into());
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: inputs.clone(),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let cache = || h.state.store().get("runtime-lists", "current").unwrap();
    assert!(cache().is_none(), "precondition: no cached list");
    let audit_before = std::fs::read(h.root.path().join("audit.log")).unwrap_or_default();
    let (report, _) = super::run_admission_entry(
        &[
            "--candidate-probe".to_string(),
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            binary.clone(),
            "--vendor-evidence".to_string(),
            staged,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.results.len(), 1, "{report:?}");
    let result = &report.results[0];
    assert!(
        result.candidate && result.reason.is_none(),
        "the candidate passes on the fetched list: {report:?}"
    );
    assert_eq!(result.list_source, Some("fetched"));
    assert_eq!(fetch.calls(), vec![url.to_string()]);
    assert!(
        cache().is_none(),
        "the candidate probe publishes no list cache row"
    );
    let audit_after = std::fs::read(h.root.path().join("audit.log")).unwrap_or_default();
    assert_eq!(
        audit_before, audit_after,
        "the candidate probe writes no audit state"
    );
    assert!(rows(&h).is_empty(), "and no probe row");
    let (report, _) = super::run_admission_entry(
        &[
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            binary,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert!(
        report
            .results
            .iter()
            .any(|row| row.runtime == "github.copilot"),
        "{report:?}"
    );
    assert!(
        cache().is_some(),
        "control: normal setup publishes the fetched list"
    );
}

struct BudgetEater {
    version_calls: AtomicUsize,
    help_calls: AtomicUsize,
}

impl super::super::runtime_isolated::IsolatedRuntimePort for BudgetEater {
    fn version_line(
        &self,
        candidate: &super::super::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<String, &'static str> {
        super::super::runtime_isolated::checked_launch(candidate)?;
        self.version_calls.fetch_add(1, Ordering::SeqCst);
        probe_time::advance(Duration::from_millis(300));
        Ok("muse 1.4.28".to_owned())
    }

    fn schema_files(
        &self,
        candidate: &super::super::host_admission::AdmittedCandidate,
        _: &[&str],
        _: Duration,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
        super::super::runtime_isolated::checked_launch(candidate)?;
        Ok(std::collections::BTreeMap::new())
    }

    fn help_surface(
        &self,
        candidate: &super::super::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        super::super::runtime_isolated::checked_launch(candidate)?;
        self.help_calls.fetch_add(1, Ordering::SeqCst);
        Ok(b"muse --help".to_vec())
    }
}

#[test]
fn d49b_candidate_probe_stops_at_the_deadline_across_stages() {
    let h = harness();
    let _time = probe_time::freeze(Duration::ZERO);
    let eater = Arc::new(BudgetEater {
        version_calls: AtomicUsize::new(0),
        help_calls: AtomicUsize::new(0),
    });
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: eater.clone(),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![RuntimeIdentity {
            runtime_id: "meta.muse".into(),
            runtime_version: "1.4.28".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: SCRIPT_HASH.into(),
            schema_hash: None,
            protocol_id: Some(MUSE_PROTOCOL_ID.into()),
        }],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_millis(50),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_meta_evidence(&h, "meta.muse", SCRIPT_HASH);
    let (report, _) = super::run_admission_entry(
        &[
            "--candidate-probe".to_string(),
            "--runtime".to_string(),
            "meta.muse".to_string(),
            "--runtime-binary".to_string(),
            binary,
            "--vendor-evidence".to_string(),
            staged,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.results.len(), 1, "{report:?}");
    let result = &report.results[0];
    assert_eq!(
        result.reason.as_deref(),
        Some("runtime_version_timeout"),
        "{report:?}"
    );
    assert_eq!(result.field.as_deref(), Some("schema_dump"), "{report:?}");
    assert!(result.candidate, "{report:?}");
    assert_eq!(eater.version_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        eater.help_calls.load(Ordering::SeqCst),
        0,
        "the exhausted stage never starts"
    );
    assert!(rows(&h).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn lnx_d09_host_probe_omits_retired_cursor() {
    let production = production_table().entries().to_vec();
    assert!(
        !production.iter().any(|e| e.runtime_id == "cursor.cursor"),
        "retired Cursor must not be in the shipped registry"
    );
    let runtimes_in_setup_output = |out: &str| {
        let line = out
            .lines()
            .find(|line| line.contains("\"hostProbe\""))
            .unwrap_or_else(|| panic!("no hostProbe line in setup output: {out}"));
        let parsed: serde_json::Value = serde_json::from_str(line).unwrap();
        parsed
            .get("hostProbe")
            .and_then(|value| value.as_array())
            .unwrap_or_else(|| panic!("no hostProbe array: {line}"))
            .iter()
            .map(|entry| {
                entry
                    .get("runtime")
                    .and_then(|value| value.as_str())
                    .unwrap_or_else(|| panic!("hostProbe entry has no runtime: {entry}"))
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    // The shipped registry as it is, hashes included: an unresolved
    // (empty-hash) pi.pi row is an inventory placeholder, never an
    // offered installation.
    let registry = production
        .iter()
        .map(|entry| {
            let mut resolved = unresolved_identity(&entry.runtime_id);
            resolved.runtime_version = intern(&entry.runtime_version);
            resolved.binary_hash = intern(&entry.binary_hash);
            resolved
        })
        .collect::<Vec<_>>();
    let h = harness();
    let (status, out) = run_with_floor(
        &h,
        FakeProbe::good(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &[],
        Some("human:op"),
    );
    assert_eq!(status, 3, "{out}");
    assert!(
        runtimes_in_setup_output(&out).is_empty(),
        "setup hostProbe reports only chosen programs: {out}"
    );
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut cursor_block = floor.clis[0].clone();
    cursor_block.runtime_id = "cursor.cursor".into();
    floor.clis.push(cursor_block);
    let h = harness();
    let (status, out) = run_with_floor(
        &h,
        FakeProbe::good(),
        registry,
        floor,
        &[],
        Some("human:op"),
    );
    assert_eq!(status, 3, "{out}");
    assert!(
        runtimes_in_setup_output(&out).is_empty(),
        "a list row alone never chooses a program: {out}"
    );
}

fn snapshot_data_dir(root: &std::path::Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn walk(
        dir: &std::path::Path,
        root: &std::path::Path,
        map: &mut BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        let entries = std::fs::read_dir(dir).unwrap();
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let file_type = entry.file_type().unwrap();
            if file_type.is_dir() {
                walk(&path, root, map);
            } else if file_type.is_file() {
                if rel == std::path::Path::new("wefton.db-shm") {
                    continue;
                }
                // The install lock file is a kernel sidecar, not state: a
                // passing probe holds the shared lock, so the file exists
                // after it. Compare state, not the lock.
                if rel.starts_with(std::path::Path::new("locks")) {
                    continue;
                }
                let bytes = std::fs::read(&path).unwrap();
                if rel == std::path::Path::new("wefton.db-wal") && bytes.is_empty() {
                    continue;
                }
                map.insert(rel, bytes);
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

#[test]
fn d49b_candidate_probe_leaves_the_state_dir_byte_identical() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut newer = floor.clone();
    newer.sequence = 1;
    let mut row = newer.clis[0].versions[0].clone();
    row.version = "0.171.0".into();
    newer.clis[0].versions.push(row);
    let url = "https://example.invalid/runtime-list.json";
    let fetch = Arc::new(FakeFetch::default());
    fetch.serve(url, keys.envelope(&newer));
    let mut inputs = list_inputs(floor, &keys, fetch.clone());
    inputs.source = Some(url.into());
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: inputs.clone(),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let before = snapshot_data_dir(h.root.path());
    let (report, _) = super::run_admission_entry(
        &[
            "--candidate-probe".to_string(),
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            binary.clone(),
            "--vendor-evidence".to_string(),
            staged,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.results.len(), 1, "{report:?}");
    let result = &report.results[0];
    assert!(
        result.candidate && result.reason.is_none(),
        "the candidate passes on the fetched list: {report:?}"
    );
    assert_eq!(result.list_source, Some("fetched"));
    assert_eq!(probe.calls(), 1, "the version check ran once");
    let after = snapshot_data_dir(h.root.path());
    assert_eq!(
        before, after,
        "the candidate probe writes no runtime-list state"
    );
    let (report, _) = super::run_admission_entry(
        &[
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            binary,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert!(
        report
            .results
            .iter()
            .any(|row| row.runtime == "github.copilot"),
        "{report:?}"
    );
    let published = snapshot_data_dir(h.root.path());
    assert_ne!(
        before, published,
        "control: normal setup publishes the fetched list"
    );
}

fn seed_trusted_envelope(h: &super::tests::Harness, envelope: Vec<u8>, sequence: u64) {
    h.state
        .store()
        .insert(
            "runtime-lists",
            &InsertRecord {
                id: "current".into(),
                fields: BTreeMap::from([
                    (
                        "envelope".into(),
                        JsonValue::String(String::from_utf8(envelope).unwrap()),
                    ),
                    ("sequence".into(), JsonValue::String(sequence.to_string())),
                ]),
            },
        )
        .unwrap();
}

fn run_candidate_with_trusted(
    h: &super::tests::Harness,
    probe: &Arc<FakeProbe>,
    keys: &TestKeys,
    floor: &wefton_contracts::runtime_list::document::ListDocument,
) -> Result<super::HostProbeReport, wefton_foundation::core_error::WeftonError> {
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor.clone(), keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    super::run_admission_entry(
        &[
            "--candidate-probe".to_string(),
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            binary,
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .map(|(report, _)| report)
}

fn assert_trusted_rejection_closed(
    h: &super::tests::Harness,
    probe: &Arc<FakeProbe>,
    error: &wefton_foundation::core_error::WeftonError,
    expected_reason: &str,
) {
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(expected_reason.into())),
        "{error:?}"
    );
    assert!(
        error
            .message
            .contains("A verified runtime list is unavailable."),
        "bilingual EN: {error:?}"
    );
    assert!(
        error.message.contains("沒有可用且已驗證的執行階段清單"),
        "bilingual ZH: {error:?}"
    );
    assert_eq!(
        probe.calls(),
        0,
        "a rejected trusted list never launches the candidate"
    );
    assert!(rows(h).is_empty(), "and writes no probe row");
    assert!(
        read_admissions(h.state.filesystem()).unwrap().is_empty(),
        "and no admission record"
    );
}

#[test]
fn d49b_candidate_probe_refuses_when_the_trusted_list_has_a_bad_signature() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut doc = floor.clone();
    doc.sequence = 1;
    let other = TestKeys::new();
    let envelope = other.envelope_bytes(
        &wefton_contracts::runtime_list::document::render_document(&doc),
        TEST_LIST_KEY,
    );
    seed_trusted_envelope(&h, envelope, doc.sequence);
    let probe = copilot_version_probe();
    let error = run_candidate_with_trusted(&h, &probe, &keys, &floor).unwrap_err();
    assert_trusted_rejection_closed(&h, &probe, &error, "runtime_list_rejected");
}

#[test]
fn d49b_candidate_probe_refuses_when_the_trusted_list_has_the_wrong_key() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut doc = floor.clone();
    doc.sequence = 1;
    let envelope = keys.envelope_bytes(
        &wefton_contracts::runtime_list::document::render_document(&doc),
        "unknown-list-key",
    );
    seed_trusted_envelope(&h, envelope, doc.sequence);
    let probe = copilot_version_probe();
    let error = run_candidate_with_trusted(&h, &probe, &keys, &floor).unwrap_err();
    assert_trusted_rejection_closed(&h, &probe, &error, "runtime_list_rejected");
}

#[test]
fn d49b_candidate_probe_refuses_when_the_trusted_list_is_expired() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut doc = floor.clone();
    doc.sequence = 1;
    doc.issued_at = "1969-12-31T00:00:00Z".into();
    doc.expires_at = "1970-01-01T00:00:00Z".into();
    let envelope = keys.envelope(&doc);
    seed_trusted_envelope(&h, envelope, doc.sequence);
    let probe = copilot_version_probe();
    let error = run_candidate_with_trusted(&h, &probe, &keys, &floor).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_list_expired".into())),
        "{error:?}"
    );
    assert!(
        error.message.contains("The runtime list expired at"),
        "bilingual EN: {error:?}"
    );
    assert!(
        error.message.contains("執行階段清單已於"),
        "bilingual ZH: {error:?}"
    );
    assert_eq!(
        probe.calls(),
        0,
        "an expired trusted list never launches the candidate"
    );
    assert!(rows(&h).is_empty(), "and writes no probe row");
    assert!(
        read_admissions(h.state.filesystem()).unwrap().is_empty(),
        "and no admission record"
    );
}

#[test]
fn d49b_candidate_probe_deadline_covers_binary_pinning() {
    let h = harness();
    let probe = copilot_version_probe();
    let sparse = h.root.path().join("sparse-bin");
    let file = std::fs::File::create(&sparse).unwrap();
    // Reach the first deadline check inside the hash loop.
    file.set_len(1024 * 1024).unwrap();
    drop(file);
    let timeout = Duration::from_millis(200);
    let _time = probe_time::freeze(timeout);
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout,
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let (report, _) = super::run_admission_entry(
        &[
            "--candidate-probe".to_string(),
            "--runtime".to_string(),
            "github.copilot".to_string(),
            "--runtime-binary".to_string(),
            sparse.to_string_lossy().into_owned(),
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.results.len(), 1, "{report:?}");
    let result = &report.results[0];
    assert_eq!(
        result.reason.as_deref(),
        Some("runtime_version_timeout"),
        "{report:?}"
    );
    assert_eq!(result.field.as_deref(), Some("binary"), "{report:?}");
    assert!(result.candidate, "{report:?}");
    assert_eq!(probe.calls(), 0, "a pin that timed out never runs");
    assert!(rows(&h).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn d49b_candidate_probe_follows_a_symlinked_binary() {
    let h = harness();
    let probe = copilot_version_probe();
    let link = h.root.path().join("linked-bin");
    std::os::unix::fs::symlink(&h.binary, &link).unwrap();
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            link.to_str().unwrap(),
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_ne!(
        row["reason"], "runtime_binary_symlink",
        "the program follows the link instead of refusing it: {out}"
    );
    assert_eq!(row["candidate"], true, "{out}");
    assert!(
        row["message"]
            .as_str()
            .is_some_and(|en| !en.is_empty() && en.is_ascii()),
        "{out}"
    );
    assert!(
        row["messageZh"].as_str().is_some_and(|zh| !zh.is_ascii()),
        "{out}"
    );
    assert!(rows(&h).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn d49b_candidate_probe_symlink_resolves_and_probes_the_target() {
    // A5: a linked program resolves first; the candidate probe judges
    // the real file, so a link to a good binary probes like it.
    let h = harness();
    let probe = copilot_version_probe();
    let link = h.root.path().join("linked-bin");
    std::os::unix::fs::symlink(&h.binary, &link).unwrap();
    let binary = link.to_str().unwrap().to_owned();
    let registry = vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))];
    let keys = TestKeys::new();
    let staged_path = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let extra = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        &binary,
        "--vendor-evidence",
        &staged_path,
    ];
    let (status, out) = run_with_registry_keys(
        &h,
        probe.clone(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &extra,
        Some("human:op"),
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["runtime"], "github.copilot", "{out}");
    assert_eq!(row["status"], "candidate", "{out}");
    assert_eq!(row["candidate"], true, "{out}");
    assert!(row.get("reason").is_none(), "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty(), "candidate probe writes no probe row");
}

#[test]
fn d49b_candidate_probe_refuses_when_the_trusted_list_is_unparseable() {
    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    seed_trusted_envelope(&h, b"not a signed list".to_vec(), 1);
    let probe = copilot_version_probe();
    let error = run_candidate_with_trusted(&h, &probe, &keys, &floor).unwrap_err();
    assert_trusted_rejection_closed(&h, &probe, &error, "runtime_list_rejected");
}

#[cfg(target_os = "linux")]
fn seed_legacy_database(dir: &std::path::Path, envelope: Vec<u8>, sequence: u64) {
    use wefton_state_ports::store::StorePort as _;
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.to_path_buf(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "runtime-lists",
            &InsertRecord {
                id: "current".into(),
                fields: BTreeMap::from([
                    (
                        "envelope".into(),
                        JsonValue::String(String::from_utf8(envelope).unwrap()),
                    ),
                    ("sequence".into(), JsonValue::String(sequence.to_string())),
                ]),
            },
        )
        .unwrap();
    drop(store);
    let db = dir.join("wefton.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
        .unwrap();
    drop(connection);
    for sidecar in ["wefton.db-wal", "wefton.db-shm", "wefton.db-journal"] {
        let path = dir.join(sidecar);
        if path.exists() {
            std::fs::remove_file(&path).unwrap();
        }
    }
    let header = std::fs::read(&db).unwrap();
    assert_eq!(
        (header[18], header[19]),
        (1, 1),
        "the fixture is a rollback-journal database"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn d49b_candidate_preserves_sqlite_and_explicit_list_state() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    {
        use wefton_state_ports::store::StorePort as _;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.clone(),
                lock_timeout: Duration::from_secs(1),
                max_cache_bytes: 1024 * 1024,
            });
        store
            .insert(
                "runtime-lists",
                &InsertRecord {
                    id: "current".into(),
                    fields: BTreeMap::from([
                        (
                            "envelope".into(),
                            JsonValue::String("not a signed list".into()),
                        ),
                        ("sequence".into(), JsonValue::String("1".into())),
                    ]),
                },
            )
            .unwrap();
    }
    let binary = root.path().join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    let argv = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        binary.to_str().unwrap(),
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let before = snapshot_data_dir(&data);
    let error = super::run_candidate_probe_installed(&argv, &data, "linux", None).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_list_rejected".into())),
        "{error:?}"
    );
    assert_eq!(
        snapshot_data_dir(&data),
        before,
        "a WAL database is byte-identical after an installed refusal"
    );

    let legacy = root.path().join("legacy");
    std::fs::create_dir_all(&legacy).unwrap();
    seed_legacy_database(&legacy, b"not a signed list".to_vec(), 1);
    let before = snapshot_data_dir(&legacy);
    let error = super::run_candidate_probe_installed(&argv, &legacy, "linux", None).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_list_rejected".into())),
        "{error:?}"
    );
    assert_eq!(
        snapshot_data_dir(&legacy),
        before,
        "a legacy database is byte-identical after an installed refusal"
    );

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    seed_legacy_database(h.root.path(), keys.envelope(&floor), floor.sequence);
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let args = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        &binary,
        "--vendor-evidence",
        &staged,
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let before = snapshot_data_dir(h.root.path());
    let (report, _) =
        super::run_admission_entry(&args, &ports, h.state.as_ref(), &clock, None, None, None)
            .expect("the candidate passes on cached policy");
    assert_eq!(report.results.len(), 1, "{report:?}");
    assert!(
        report.results[0].candidate && report.results[0].reason.is_none(),
        "{report:?}"
    );
    assert_eq!(report.results[0].list_source, Some("cached"));
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert_eq!(
        snapshot_data_dir(h.root.path()),
        before,
        "a legacy database is byte-identical after a passing probe"
    );
    assert!(rows(&h).is_empty(), "and no probe row is published");

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    seed_legacy_database(h.root.path(), keys.envelope(&floor), floor.sequence);
    let mut newer = floor.clone();
    newer.sequence = floor.sequence + 1;
    let explicit = h.root.path().join("explicit-list.json");
    std::fs::write(&explicit, keys.envelope(&newer)).unwrap();
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let args = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        &binary,
        "--runtime-list-file",
        explicit.to_str().unwrap(),
        "--vendor-evidence",
        &staged,
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let before = snapshot_data_dir(h.root.path());
    let (report, _) =
        super::run_admission_entry(&args, &ports, h.state.as_ref(), &clock, None, None, None)
            .expect("the candidate passes on the explicit list");
    assert_eq!(report.results.len(), 1, "{report:?}");
    assert!(
        report.results[0].candidate && report.results[0].reason.is_none(),
        "{report:?}"
    );
    assert_eq!(report.results[0].list_source, Some("fetched"));
    assert_eq!(
        snapshot_data_dir(h.root.path()),
        before,
        "an explicit-list run publishes nothing"
    );
    assert!(rows(&h).is_empty(), "and no probe row is published");
}

#[cfg(target_os = "linux")]
#[test]
fn d49b_candidate_rejects_unusable_installed_policy() {
    fn installed_case(name: &str, setup: impl FnOnce(&std::path::Path), expected: &str) {
        let root = wefton_testkit::ForceTempDir::new().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        setup(&data);
        let missing = root.path().join("no-such-binary");
        let argv = [
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            missing.to_str().unwrap(),
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let error = super::run_candidate_probe_installed(&argv, &data, "linux", None).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(expected.to_owned())),
            "{name}: {error:?}"
        );
    }

    installed_case("missing", |_| {}, "runtime_list_offline");
    installed_case(
        "rejected",
        |data| seed_legacy_database(data, b"not a signed list".to_vec(), 1),
        "runtime_list_rejected",
    );
    installed_case(
        "orphaned-watermark",
        |data| {
            let runtimes = data.join("runtimes");
            std::fs::create_dir_all(&runtimes).unwrap();
            std::fs::write(runtimes.join("runtime-list.seq"), b"3\n").unwrap();
        },
        "runtime_list_rejected",
    );
    installed_case(
        "unreadable",
        |data| {
            let runtimes = data.join("runtimes");
            std::fs::create_dir_all(runtimes.join("runtime-list.json")).unwrap();
        },
        "runtime_list_rejected",
    );

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut doc = floor.clone();
    doc.sequence = 1;
    doc.issued_at = "1969-12-31T00:00:00Z".into();
    doc.expires_at = "1970-01-01T00:00:00Z".into();
    seed_trusted_envelope(&h, keys.envelope(&doc), doc.sequence);
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let missing = h.root.path().join("no-such-binary");
    let args = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        missing.to_str().unwrap(),
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let error =
        super::run_admission_entry(&args, &ports, h.state.as_ref(), &clock, None, None, None)
            .expect_err("an expired policy refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_list_expired".into())),
        "{error:?}"
    );
    assert!(
        error.message.contains("The runtime list expired at"),
        "bilingual EN: {error:?}"
    );
    assert!(
        error.message.contains("執行階段清單已於"),
        "bilingual ZH: {error:?}"
    );
    assert_eq!(probe.calls(), 0, "an expired policy never runs the binary");

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut cached = floor.clone();
    cached.sequence = 2;
    seed_trusted_envelope(&h, keys.envelope(&cached), cached.sequence);
    let mut older = floor.clone();
    older.sequence = 1;
    let explicit = h.root.path().join("explicit-list.json");
    std::fs::write(&explicit, keys.envelope(&older)).unwrap();
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let missing = h.root.path().join("no-such-binary");
    let args = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        missing.to_str().unwrap(),
        "--runtime-list-file",
        explicit.to_str().unwrap(),
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let error =
        super::run_admission_entry(&args, &ports, h.state.as_ref(), &clock, None, None, None)
            .expect_err("a rollback refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_list_rejected".into())),
        "{error:?}"
    );
    assert_eq!(probe.calls(), 0, "a rollback never runs the binary");
}

#[test]
fn d49b_candidate_enforces_signed_version_and_vendor_parity() {
    fn run_both(
        h: &super::tests::Harness,
        ports: &super::AdmissionPorts,
        clock: &FrozenClock,
        runtime: &str,
        binary: &str,
    ) -> (super::HostProbeResult, super::HostProbeResult) {
        let candidate_args = [
            "--candidate-probe",
            "--runtime",
            runtime,
            "--runtime-binary",
            binary,
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (candidate_report, _) = super::run_admission_entry(
            &candidate_args,
            ports,
            h.state.as_ref(),
            clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("the candidate returns a row");
        assert_eq!(candidate_report.results.len(), 1);
        let normal_args = ["--runtime", runtime, "--runtime-binary", binary]
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>();
        let (normal_report, _) = super::run_admission_entry(
            &normal_args,
            ports,
            h.state.as_ref(),
            clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("normal setup returns a report");
        let normal = normal_report
            .results
            .iter()
            .find(|row| row.runtime == runtime)
            .expect("normal setup probes the runtime")
            .clone();
        (candidate_report.results.into_iter().next().unwrap(), normal)
    }

    let h = harness();
    let keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut conflict = copilot_signed_block("1.0.0", SCRIPT_HASH.into());
    conflict.versions[0].platforms[0].executable.sha256 = "b".repeat(64);
    floor.clis.push(conflict);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let (candidate, normal) = run_both(&h, &ports, &clock, "github.copilot", &binary);
    assert_eq!(
        candidate.reason.as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(candidate.field.as_deref(), Some("binary_hash"));
    assert_eq!(
        (normal.reason.as_deref(), normal.field.as_deref()),
        (candidate.reason.as_deref(), candidate.field.as_deref()),
        "candidate and normal setup agree on a conflicting signed version"
    );

    let h = harness();
    let keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.0", SCRIPT_HASH.into()));
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let probe = copilot_version_probe();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let binary = h.binary.to_str().unwrap().to_owned();
    let (candidate, normal) = run_both(&h, &ports, &clock, "github.copilot", &binary);
    assert_eq!(
        candidate.reason.as_deref(),
        Some("runtime_helper_unverified")
    );
    assert_eq!(candidate.field.as_deref(), Some("helper"));
    assert_eq!(
        (normal.reason.as_deref(), normal.field.as_deref()),
        (candidate.reason.as_deref(), candidate.field.as_deref()),
        "candidate and normal setup agree on missing helpers"
    );

    let h = harness();
    let keys = TestKeys::new();
    let wrong_keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.0", SCRIPT_HASH.into()));
    super::tests::seed_verified_floor(&h, &keys, &floor);
    use sha2::Digest as _;
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), &bytes).unwrap();
    let mut fresh = bytes.clone();
    fresh.extend_from_slice(b"# candidate build\n");
    // Laid out as the vendor's per-platform package names its release, so
    // normal setup checks the vendor signature before anything runs.
    let package = h.root.path().join("candidate");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.json"),
        br#"{"name":"@github/copilot-linux-x64","version":"1.0.105"}"#,
    )
    .unwrap();
    std::fs::write(package.join("helper"), &bytes).unwrap();
    let fresh_path = package.join("copilot");
    std::fs::write(&fresh_path, &fresh).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = std::fs::metadata(&fresh_path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fresh_path, permissions).unwrap();
    }
    let fresh_hash: String = sha2::Sha256::digest(&fresh)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_ne!(fresh_hash, SCRIPT_HASH);
    let fetch = Arc::new(FakeFetch::default());
    fetch.serve(
        "https://registry.npmjs.org/@github/copilot/1.0.105-linux-x64",
        wrong_keys.npm_document(
            "@github/copilot",
            "1.0.105-linux-x64",
            b"tarball bytes",
            "https://example.invalid/copilot.tgz",
        ),
    );
    // Normal setup verifies Copilot through its reviewed trust policy, which
    // names the per-platform package; it carries the same wrong signature.
    fetch.serve(
        "https://registry.npmjs.org/@github/copilot-linux-x64/1.0.105",
        wrong_keys.npm_document(
            "@github/copilot-linux-x64",
            "1.0.105",
            b"tarball bytes",
            "https://example.invalid/copilot.tgz",
        ),
    );
    let probe = FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("GitHub Copilot CLI 1.0.105."),
    );
    let mut reviewed = copilot_reviewed(&fresh_hash, Some(COPILOT_ACP_PROTOCOL_ID));
    reviewed.runtime_version = "1.0.105".into();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, fetch),
        registry: vec![reviewed],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let binary = fresh_path.to_str().unwrap().to_owned();
    let (candidate, normal) = run_both(&h, &ports, &clock, "github.copilot", &binary);
    assert_eq!(
        candidate.reason.as_deref(),
        Some("runtime_vendor_evidence_failed"),
        "{candidate:?}"
    );
    assert_eq!(candidate.field.as_deref(), Some("vendor_evidence"));
    assert_eq!(
        (normal.reason.as_deref(), normal.field.as_deref()),
        (candidate.reason.as_deref(), candidate.field.as_deref()),
        "candidate and normal setup agree on invalid template evidence"
    );

    let h = harness();
    let keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor
        .clis
        .push(copilot_signed_block("1.0.0", SCRIPT_HASH.into()));
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let bytes = std::fs::read(&h.binary).unwrap();
    std::fs::write(h.root.path().join("helper"), bytes).unwrap();
    let probe = FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("GitHub Copilot CLI 1.0.105."),
    );
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let binary = h.binary.to_str().unwrap().to_owned();
    let (candidate, normal) = run_both(&h, &ports, &clock, "github.copilot", &binary);
    assert_eq!(
        candidate.reason.as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(candidate.field.as_deref(), Some("runtime_version"));
    assert_eq!(
        (normal.reason.as_deref(), normal.field.as_deref()),
        (candidate.reason.as_deref(), candidate.field.as_deref()),
        "candidate and normal setup agree on a mislabeled listed binary"
    );

    let h = harness();
    let keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor.clis[0].versions[0]
        .platforms
        .iter_mut()
        .find(|platform| platform.os == "linux" && platform.arch == "x86_64")
        .expect("floor carries a linux row")
        .helpers
        .retain(|helper| helper.name != "rg");
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let probe = FakeProbe::good();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let binary = h.binary.to_str().unwrap().to_owned();
    let (candidate, normal) = run_both(&h, &ports, &clock, "openai.codex", &binary);
    assert_eq!(
        candidate.reason.as_deref(),
        Some("runtime_helper_unverified")
    );
    assert_eq!(candidate.field.as_deref(), Some("catalog"));
    assert_eq!(
        (normal.reason.as_deref(), normal.field.as_deref()),
        (candidate.reason.as_deref(), candidate.field.as_deref()),
        "candidate and normal setup agree on catalog mismatch"
    );
}

#[test]
fn d49b_candidate_verifies_staged_vendor_evidence_in_rust() {
    use base64::Engine as _;
    use sha2::Digest as _;

    /// One staged fake for five runtimes: grok answers the one-shot
    /// help-surface check with its own shipped flags, the rest answer
    /// through the shared fake.
    struct StagedIsolated {
        via: ViaProbe,
        grok: bool,
    }
    impl super::super::runtime_isolated::IsolatedRuntimePort for StagedIsolated {
        fn version_line(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            timeout: Duration,
        ) -> Result<String, &'static str> {
            self.via.version_line(candidate, timeout)
        }
        fn schema_files(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            files: &[&str],
            timeout: Duration,
        ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
            self.via.schema_files(candidate, files, timeout)
        }
        fn help_surface(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            timeout: Duration,
        ) -> Result<Vec<u8>, &'static str> {
            if !self.grok {
                return self.via.help_surface(candidate, timeout);
            }
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(b"grok -p --output-format --always-approve".to_vec())
        }
    }

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let script = std::fs::read(&h.binary).unwrap();
    let binary = h.binary.to_str().unwrap().to_owned();
    let clock = FrozenClock(now());

    let run_staged = |runtime: &str,
                      reviewed: RuntimeIdentity,
                      probe: &Arc<FakeProbe>,
                      dir: &std::path::Path|
     -> super::HostProbeResult {
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(StagedIsolated {
                via: ViaProbe(probe.clone()),
                grok: runtime == "xai.grok",
            }),
            list: list_inputs(floor.clone(), &keys, Arc::new(FakeFetch::default())),
            registry: vec![reviewed],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        };
        let args = [
            "--candidate-probe",
            "--runtime",
            runtime,
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            dir.to_str().unwrap(),
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (report, _) = super::run_admission_entry(
            &args,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("the candidate returns a row");
        assert_eq!(report.results.len(), 1);
        report.results.into_iter().next().unwrap()
    };

    let npm_dir = h.root.path().join("staged-npm");
    std::fs::create_dir_all(&npm_dir).unwrap();
    let npm_tarball = tarball(&[("package/bin/copilot", &script)]);
    std::fs::write(
        npm_dir.join("vendor.json"),
        r#"{"kind":"npm-registry-signature","runtime":"github.copilot","package":"@github/copilot-linux-x64","platform_version":"1.0.104-linux-x64","package_root":"package","exe_relpath":"bin/copilot"}"#,
    )
    .unwrap();
    std::fs::write(
        npm_dir.join("registry-document"),
        keys.npm_document(
            "@github/copilot-linux-x64",
            "1.0.104",
            &npm_tarball,
            "https://registry.npmjs.org/@github/copilot/-/copilot-1.0.104.tgz",
        ),
    )
    .unwrap();
    std::fs::write(npm_dir.join("tarball"), &npm_tarball).unwrap();
    let probe = copilot_version_probe();
    let row = run_staged(
        "github.copilot",
        copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID)),
        &probe,
        &npm_dir,
    );
    assert!(row.reason.is_none(), "{row:?}");
    assert_eq!(row.version.as_deref(), Some("1.0.104"));
    assert_eq!(probe.calls(), 1, "valid staging runs the version check");

    for (package, version) in [
        ("@github/copilot-win32-x64", "1.0.104"),
        ("@github/copilot-linux-x64", "1.0.104-linux-x64"),
        ("@github/copilot-linux-x64", "1.0.105"),
    ] {
        // A valid registry signature for the wrong coordinates must fail.
        std::fs::write(
            npm_dir.join("registry-document"),
            keys.npm_document(package, version, &npm_tarball,
                "https://registry.npmjs.org/@github/copilot-linux-x64/-/copilot-linux-x64-1.0.104.tgz"),
        ).unwrap();
        let row = run_staged(
            "github.copilot",
            copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID)),
            &probe,
            &npm_dir,
        );
        assert_eq!(
            row.reason.as_deref(),
            Some("runtime_vendor_evidence_failed"),
            "{row:?}"
        );
        assert_eq!(probe.calls(), 1);
    }

    let meta_dir = h.root.path().join("staged-meta");
    std::fs::create_dir_all(&meta_dir).unwrap();
    std::fs::write(
        meta_dir.join("vendor.json"),
        format!("{{\"kind\":\"meta-manifest-sha256\",\"runtime\":\"meta.muse\",\"executable_sha256\":\"{SCRIPT_HASH}\"}}"),
    )
    .unwrap();
    std::fs::write(meta_dir.join("artifact"), &script).unwrap();
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("muse 1.4.28"));
    let row = run_staged(
        "meta.muse",
        RuntimeIdentity {
            runtime_id: "meta.muse".into(),
            runtime_version: "1.4.28".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: SCRIPT_HASH.into(),
            schema_hash: None,
            protocol_id: Some(MUSE_PROTOCOL_ID.into()),
        },
        &probe,
        &meta_dir,
    );
    assert!(row.reason.is_none(), "{row:?}");
    assert_eq!(row.version.as_deref(), Some("1.4.28"));
    assert_eq!(probe.calls(), 1, "valid staging runs the version check");

    let archive_dir = h.root.path().join("staged-archive");
    std::fs::create_dir_all(&archive_dir).unwrap();
    let archive_tarball = tarball(&[("agy", &script)]);
    let sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&archive_tarball))
    );
    std::fs::write(
        archive_dir.join("vendor.json"),
        format!("{{\"kind\":\"https-archive-sha512\",\"runtime\":\"google.agy\",\"sri\":\"{sri}\",\"member\":\"agy\"}}"),
    )
    .unwrap();
    std::fs::write(archive_dir.join("tarball"), &archive_tarball).unwrap();
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("agy 1.5.30"));
    let row = run_staged(
        "google.agy",
        RuntimeIdentity {
            runtime_id: "google.agy".into(),
            runtime_version: "1.5.30".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: SCRIPT_HASH.into(),
            schema_hash: None,
            protocol_id: Some(AGY_PROTOCOL_ID.into()),
        },
        &probe,
        &archive_dir,
    );
    assert!(row.reason.is_none(), "{row:?}");
    assert_eq!(row.version.as_deref(), Some("1.5.30"));
    assert_eq!(probe.calls(), 1, "valid staging runs the version check");

    let binary_dir = h.root.path().join("staged-binary");
    std::fs::create_dir_all(&binary_dir).unwrap();
    let binary_sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&script))
    );
    std::fs::write(
        binary_dir.join("vendor.json"),
        format!(
            "{{\"kind\":\"https-binary-sha512\",\"runtime\":\"xai.grok\",\"sri\":\"{binary_sri}\"}}"
        ),
    )
    .unwrap();
    std::fs::write(binary_dir.join("artifact"), &script).unwrap();
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("grok 2.0.21"));
    let row = run_staged(
        "xai.grok",
        RuntimeIdentity {
            runtime_id: "xai.grok".into(),
            runtime_version: "2.0.21".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: SCRIPT_HASH.into(),
            schema_hash: None,
            protocol_id: Some(
                wefton_transports::xport_native_rpc::codex_contract::GROK_ACP_PROTOCOL_ID.into(),
            ),
        },
        &probe,
        &binary_dir,
    );
    assert!(row.reason.is_none(), "{row:?}");
    assert_eq!(row.version.as_deref(), Some("2.0.21"));
    assert_eq!(probe.calls(), 1, "valid staging runs the version check");

    let bad_dir = h.root.path().join("staged-bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    let wrong_keys = TestKeys::new();
    std::fs::write(
        bad_dir.join("vendor.json"),
        r#"{"kind":"npm-registry-signature","runtime":"github.copilot","package":"@github/copilot-linux-x64","platform_version":"1.0.104-linux-x64","package_root":"package","exe_relpath":"bin/copilot"}"#,
    )
    .unwrap();
    std::fs::write(
        bad_dir.join("registry-document"),
        wrong_keys.npm_document(
            "@github/copilot-linux-x64",
            "1.0.104",
            &npm_tarball,
            "https://registry.npmjs.org/@github/copilot/-/copilot-1.0.104.tgz",
        ),
    )
    .unwrap();
    std::fs::write(bad_dir.join("tarball"), &npm_tarball).unwrap();
    let probe = copilot_version_probe();
    let row = run_staged(
        "github.copilot",
        copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID)),
        &probe,
        &bad_dir,
    );
    assert_eq!(
        row.reason.as_deref(),
        Some("runtime_vendor_evidence_failed")
    );
    assert_eq!(row.field.as_deref(), Some("vendor_evidence"));
    assert_eq!(probe.calls(), 0, "tampered staging never runs the binary");
}

#[test]
fn r94_candidate_refuses_staging_for_another_runtime() {
    use base64::Engine as _;
    use sha2::Digest as _;

    let h = harness();
    let probe = copilot_version_probe();
    let binary = h.binary.to_str().unwrap().to_owned();
    let script = std::fs::read(&h.binary).unwrap();
    let archive_dir = h.root.path().join("staged-agy-archive");
    std::fs::create_dir_all(&archive_dir).unwrap();
    let archive_tarball = tarball(&[("agy", &script)]);
    let sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&archive_tarball))
    );
    std::fs::write(
        archive_dir.join("vendor.json"),
        format!("{{\"kind\":\"https-archive-sha512\",\"runtime\":\"google.agy\",\"sri\":\"{sri}\",\"member\":\"agy\"}}"),
    )
    .unwrap();
    std::fs::write(archive_dir.join("tarball"), &archive_tarball).unwrap();
    let staged_path = archive_dir.to_str().unwrap().to_owned();
    for argv in [
        vec![
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            binary.as_str(),
            "--vendor-evidence",
            staged_path.as_str(),
        ],
        vec![
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            binary.as_str(),
        ],
    ] {
        let (status, out) = run_with_registry(
            &h,
            probe.clone(),
            vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
            floor_for(&[identity(SCRIPT_HASH)]),
            &argv,
            Some("human:op"),
        );
        assert_eq!(status, 0, "{out}");
        let row = candidate_row(&out);
        assert_eq!(row["status"], "refused", "{out}");
        assert_eq!(row["reason"], "runtime_vendor_evidence_failed", "{out}");
        assert_eq!(row["field"], "vendor_evidence", "{out}");
        assert!(rows(&h).is_empty());
    }
    assert_eq!(probe.calls(), 0, "foreign staging never runs the binary");
}

#[test]
fn d49b_candidate_signed_muse_and_unlisted_copilot() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow,
    };

    let h = harness();
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("muse 1.4.28"));
    let binary = h.binary.to_str().unwrap().to_owned();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    floor.clis.push(CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: MUSE_PROTOCOL_ID.into(),
        min_version: "1.4.0".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.4.28".into(),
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
                manifest_sha256: Some(SCRIPT_HASH.into()),
                manifest_url: Some("https://example.invalid/muse-manifest.json".into()),
                executable: FileEntry {
                    relpath: "bin/muse".into(),
                    sha256: SCRIPT_HASH.into(),
                },
                helpers: vec![],

                replaces: None,
            }],
        }],
    });
    let stale = RuntimeIdentity {
        runtime_id: "meta.muse".into(),
        runtime_version: "1.4.27".into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        binary_hash: "d".repeat(64),
        schema_hash: None,
        protocol_id: Some(MUSE_PROTOCOL_ID.into()),
    };
    let (status, out) = run_with_registry(
        &h,
        probe.clone(),
        vec![stale],
        floor,
        &[
            "--candidate-probe",
            "--runtime",
            "meta.muse",
            "--runtime-binary",
            &binary,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let row = candidate_row(&out);
    assert_eq!(row["status"], "candidate", "{out}");
    assert_eq!(row["version"], "1.4.28", "{out}");
    assert!(row.get("reason").is_none(), "{out}");
    use sha2::Digest as _;
    let measured: String = std::fs::read(&h.binary)
        .map(|bytes| sha2::Sha256::digest(&bytes))
        .map(|digest| {
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        })
        .unwrap();
    assert_eq!(row["artifactSha256"], measured.as_str(), "{out}");
    assert!(row.get("binaryHash").is_none(), "{out}");
    assert_eq!(probe.calls(), 1, "the version check ran once");
    assert!(rows(&h).is_empty(), "candidate probe writes no probe row");
    assert!(
        read_admissions(h.state.filesystem()).unwrap().is_empty(),
        "and no admission record"
    );

    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let registry = vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))];
    let keys = TestKeys::new();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let (status, out) = run_with_registry_keys(
        &h,
        copilot_version_probe(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged,
        ],
        Some("human:op"),
        &keys,
    );
    assert_eq!(status, 0, "{out}");
    assert_eq!(candidate_row(&out)["status"], "candidate", "{out}");
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        registry,
        floor_for(&[identity(SCRIPT_HASH)]),
        &["--runtime", "github.copilot", "--runtime-binary", &binary],
        Some("human:op"),
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("runtime_signed_entry_missing"), "{out}");
    assert!(rows(&h).is_empty(), "the follow-up setup writes nothing");
}

#[test]
fn d49b_candidate_deadline_includes_policy_and_cleanup() {
    #[cfg(target_os = "linux")]
    {
        let dir = wefton_testkit::ForceTempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("runtimes")).unwrap();
        let fifo = dir.path().join("runtimes/runtime-list.json");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap_or_else(|error| panic!("UNVERIFIED: FIFO fixture: {error}"));
        assert!(status.success(), "UNVERIFIED: FIFO fixture failed");
        let argv = [
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            dir.path().join("bin").to_str().unwrap(),
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (tx, rx) = std::sync::mpsc::channel();
        let data_dir = dir.path().to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(super::run_candidate_probe_installed(
                &argv, &data_dir, "linux", None,
            ));
        });
        let outcome = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("a cache FIFO refuses instead of blocking");
        let error = outcome.expect_err("a cache FIFO refuses");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("runtime_list_rejected".into())),
            "{error:?}"
        );
    }

    #[cfg(target_os = "linux")]
    {
        let h = harness();
        let fifo = h.root.path().join("helper");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap_or_else(|error| panic!("UNVERIFIED: FIFO fixture: {error}"));
        assert!(status.success(), "UNVERIFIED: FIFO fixture failed");
        let keys = TestKeys::new();
        let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
        floor
            .clis
            .push(copilot_signed_block("1.0.0", SCRIPT_HASH.into()));
        super::tests::seed_verified_floor(&h, &keys, &floor);
        let probe = copilot_version_probe();
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(ViaProbe(probe.clone())),
            list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
            registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        };
        let binary = h.binary.to_str().unwrap().to_owned();
        let args = [
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (tx, rx) = std::sync::mpsc::channel();
        let state = h.state.clone();
        let clock = FrozenClock(now());
        std::thread::spawn(move || {
            let _ = tx.send(super::run_admission_entry(
                &args,
                &ports,
                state.as_ref(),
                &clock,
                Some("human:op"),
                None,
                None,
            ));
        });
        let (report, _) = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("a helper FIFO refuses instead of blocking")
            .expect("the candidate returns a row");
        assert_eq!(report.results.len(), 1);
        let row = report.results.into_iter().next().unwrap();
        assert_eq!(row.reason.as_deref(), Some("runtime_helper_unverified"));
        assert_eq!(row.field.as_deref(), Some("helper"));
        assert_eq!(probe.calls(), 0, "an unreadable helper never runs");
    }

    {
        let h = harness();
        let _time = probe_time::freeze(Duration::ZERO);
        let eater = Arc::new(BudgetEater {
            version_calls: AtomicUsize::new(0),
            help_calls: AtomicUsize::new(0),
        });
        let keys = TestKeys::new();
        let floor = floor_for(&[identity(SCRIPT_HASH)]);
        super::tests::seed_verified_floor(&h, &keys, &floor);
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: eater.clone(),
            list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
            registry: vec![RuntimeIdentity {
                runtime_id: "meta.muse".into(),
                runtime_version: "1.4.28".into(),
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                binary_hash: SCRIPT_HASH.into(),
                schema_hash: None,
                protocol_id: Some(MUSE_PROTOCOL_ID.into()),
            }],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_millis(50),
            windows_rules: false,
        };
        let clock = FrozenClock(now());
        let binary = h.binary.to_str().unwrap().to_owned();
        let staged = stage_meta_evidence(&h, "meta.muse", SCRIPT_HASH);
        let args = [
            "--candidate-probe",
            "--runtime",
            "meta.muse",
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged,
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (report, _) = super::run_admission_entry(
            &args,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("the candidate returns a row");
        let row = report.results.into_iter().next().unwrap();
        assert_eq!(row.reason.as_deref(), Some("runtime_version_timeout"));
        assert_eq!(eater.version_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            eater.help_calls.load(Ordering::SeqCst),
            0,
            "no descendant stage starts past the deadline"
        );
    }

    {
        struct Unconfirmed;
        impl super::super::runtime_isolated::IsolatedRuntimePort for Unconfirmed {
            fn version_line(
                &self,
                candidate: &super::super::host_admission::AdmittedCandidate,
                _: Duration,
            ) -> Result<String, &'static str> {
                super::super::runtime_isolated::checked_launch(candidate)?;
                Err("runtime_cleanup_unconfirmed")
            }
            fn schema_files(
                &self,
                candidate: &super::super::host_admission::AdmittedCandidate,
                _: &[&str],
                _: Duration,
            ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
                super::super::runtime_isolated::checked_launch(candidate)?;
                Ok(std::collections::BTreeMap::new())
            }
            fn help_surface(
                &self,
                candidate: &super::super::host_admission::AdmittedCandidate,
                _: Duration,
            ) -> Result<Vec<u8>, &'static str> {
                super::super::runtime_isolated::checked_launch(candidate)?;
                Ok(Vec::new())
            }
        }
        let h = harness();
        let keys = TestKeys::new();
        let floor = floor_for(&[identity(SCRIPT_HASH)]);
        super::tests::seed_verified_floor(&h, &keys, &floor);
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(Unconfirmed),
            list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
            registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        };
        let clock = FrozenClock(now());
        let binary = h.binary.to_str().unwrap().to_owned();
        let staged = stage_npm_evidence(
            &h,
            &keys,
            "github.copilot",
            "@github/copilot-linux-x64",
            "1.0.104-linux-x64",
            "bin/copilot",
        );
        let args = [
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged,
        ]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
        let (report, _) = super::run_admission_entry(
            &args,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("the candidate returns a row");
        let row = report.results.into_iter().next().unwrap();
        assert_eq!(row.reason.as_deref(), Some("runtime_cleanup_unconfirmed"));
        assert_eq!(
            row.message.as_deref(),
            Some("github.copilot: the probe processes could not be confirmed stopped.")
        );
        assert_eq!(
            row.message_zh.as_deref(),
            Some("github.copilot：無法確認探查程序已停止。")
        );
        assert!(!row.probed);
    }
}

#[test]
fn d49b_candidate_all_refusals_are_coded_and_bilingual() {
    #[cfg(target_os = "linux")]
    {
        use wefton_feature_ports::commands::GlobalContext;
        let root = wefton_testkit::ForceTempDir::new().unwrap();
        let data = root.path().join("data");
        let argv: Vec<String> = [
            "setup",
            "--candidate-probe",
            "--runtime",
            "MARKER-FIRST-aa9f",
            "--runtime",
            "MARKER-SECOND-bb14",
            "--runtime-binary",
            root.path().join("bin").to_str().unwrap(),
            "--machine",
        ]
        .iter()
        .map(|word| (*word).to_owned())
        .collect();
        let context = GlobalContext {
            data_dir: data.clone(),
            data_source: "flag".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let mut out = Vec::new();
        let code = crate::n01_commands::setup_real::run(&argv, &context, &mut out).unwrap();
        assert_eq!(format!("{code:?}"), "UsageError");
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("candidate_argument_invalid"), "{text}");
        assert!(
            text.contains("The candidate probe arguments are invalid."),
            "{text}"
        );
        assert!(text.contains("候選探查的參數無效"), "{text}");
        assert!(!text.contains("MARKER-FIRST-aa9f"), "{text}");
        assert!(!text.contains("MARKER-SECOND-bb14"), "{text}");
        assert!(!data.exists(), "an argument refusal creates nothing");
    }
    let h = harness();
    let registry = vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))];

    let missing = h
        .root
        .path()
        .join("MARKER-PATH-c71d-missing-binary")
        .to_str()
        .unwrap()
        .to_owned();
    let (status, out) = run_with_registry(
        &h,
        copilot_version_probe(),
        registry.clone(),
        floor_for(&[identity(SCRIPT_HASH)]),
        &[
            "--candidate-probe",
            "--runtime",
            "github.copilot",
            "--runtime-binary",
            &missing,
        ],
        Some("human:op"),
    );
    assert_eq!(status, 0, "{out}");
    let parsed: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(parsed["outcome"], "candidate", "{out}");
    let row = &parsed["hostProbe"][0];
    assert_eq!(row["status"], "refused", "{out}");
    assert!(row.get("reason").is_some(), "{out}");
    let message = row["message"].as_str().unwrap_or("");
    let message_zh = row["messageZh"].as_str().unwrap_or("");
    assert!(!message.is_empty() && !message_zh.is_empty(), "{out}");
    assert!(!out.contains("MARKER-PATH-c71d"), "{out}");

    let h = harness();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let probe = FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("GitHub Copilot CLI 1.0.104\x07."),
    );
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![copilot_reviewed(SCRIPT_HASH, Some(COPILOT_ACP_PROTOCOL_ID))],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    let staged = stage_npm_evidence(
        &h,
        &keys,
        "github.copilot",
        "@github/copilot-linux-x64",
        "1.0.104-linux-x64",
        "bin/copilot",
    );
    let args = [
        "--candidate-probe",
        "--runtime",
        "github.copilot",
        "--runtime-binary",
        &binary,
        "--vendor-evidence",
        &staged,
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let (report, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect("the candidate returns a row");
    let row = report.results.into_iter().next().unwrap();
    assert_eq!(
        row.reason.as_deref(),
        Some("runtime_version_line_unmatched")
    );
    for text in [row.message.as_deref(), row.message_zh.as_deref()] {
        let text = text.unwrap_or("");
        assert!(!text.is_empty());
        assert!(
            text.chars().all(|ch| !ch.is_control() && ch != '\u{7f}'),
            "no control bytes leak: {text:?}"
        );
    }
}

#[test]
#[cfg(target_os = "linux")]
fn candidate_probe_can_check_unrecorded_grok_without_admission() {
    use base64::Engine as _;
    use sha2::Digest as _;
    struct GrokStub(bool);
    impl super::super::runtime_isolated::IsolatedRuntimePort for GrokStub {
        fn version_line(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<String, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok("grok 2.0.25".into())
        }
        fn schema_files(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: &[&str],
            _: Duration,
        ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(BTreeMap::new())
        }
        fn help_surface(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<Vec<u8>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(if self.0 {
                b"-p --output-format --always-approve".to_vec()
            } else {
                b"-p --output-format".to_vec()
            })
        }
    }
    let h = harness();
    let bytes = std::fs::read(&h.binary).unwrap();
    let sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&bytes))
    );
    let staged = h.root.path().join("grok-stage");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(staged.join("artifact"), bytes).unwrap();
    std::fs::write(
        staged.join("vendor.json"),
        format!(r#"{{"kind":"https-binary-sha512","runtime":"xai.grok","sri":"{sri}"}}"#),
    )
    .unwrap();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let mut ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(GrokStub(true)),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![RuntimeIdentity {
            runtime_id: "xai.grok".into(),
            runtime_version: "2.0.21".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: String::new(),
            schema_hash: None,
            protocol_id: None,
        }],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let args = [
        "--candidate-probe".to_string(),
        "--runtime".into(),
        "xai.grok".into(),
        "--runtime-binary".into(),
        h.binary.to_string_lossy().into_owned(),
        "--vendor-evidence".into(),
        staged.to_string_lossy().into_owned(),
    ];
    let (report, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        None,
        None,
        super::test_consent(),
    )
    .unwrap();
    let result = report
        .results
        .iter()
        .find(|row| row.runtime == "xai.grok")
        .unwrap();
    assert!(result.candidate, "{report:?}");
    assert_eq!(result.protocol_compatible, Some(true), "{report:?}");
    assert_eq!(result.protocol_id.as_deref(), Some("xai.grok.acp.v1"));
    assert!(rows(&h).is_empty());
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
    // A later unsigned candidate must still be probed after the first signed
    // Grok row exists; the probe itself must never record an admission.
    let mut previous = ports.list.floor.clis[0].clone();
    previous.runtime_id = "xai.grok".into();
    previous.protocol_id = "xai.grok.acp.v1".into();
    previous.min_version = "2.0.21".into();
    previous.vendor_evidence_kind =
        wefton_contracts::runtime_list::document::EvidenceKind::HttpsBinarySha512;
    previous.npm_package = None;
    previous.versions[0].version = "2.0.21".into();
    previous.versions[0].platforms.truncate(1);
    let row = &mut previous.versions[0].platforms[0];
    row.os = "linux".into();
    row.arch = "x86_64".into();
    row.npm_platform_version = None;
    row.package_root = None;
    row.archive_sri = Some(sri.clone());
    row.executable.relpath = "grok".into();
    row.executable.sha256 = "b".repeat(64);
    row.helpers.clear();
    ports.list.floor.clis.push(previous);
    super::tests::seed_verified_floor(&h, &keys, &ports.list.floor);
    let (next, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        None,
        None,
        None,
    )
    .unwrap();
    let next = next
        .results
        .iter()
        .find(|row| row.runtime == "xai.grok")
        .unwrap();
    assert_eq!(next.protocol_compatible, Some(true), "{next:?}");
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
    ports.list.floor.clis.pop();
    super::tests::seed_verified_floor(&h, &keys, &ports.list.floor);
    ports.isolated = Arc::new(GrokStub(false));
    let (bad_help, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        None,
        None,
        None,
    )
    .unwrap();
    let bad = bad_help
        .results
        .iter()
        .find(|row| row.runtime == "xai.grok")
        .unwrap();
    assert_eq!(bad.reason.as_deref(), Some("runtime_schema_unreviewed"));
    assert_eq!(bad.protocol_compatible, Some(false));
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
    ports.isolated = Arc::new(GrokStub(true));
    std::fs::write(staged.join("artifact"), b"tampered").unwrap();
    let (refused, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        None,
        None,
        None,
    )
    .unwrap();
    let result = refused
        .results
        .iter()
        .find(|row| row.runtime == "xai.grok")
        .unwrap();
    assert_eq!(
        result.reason.as_deref(),
        Some(wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED)
    );
    assert!(rows(&h).is_empty());
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn candidate_probe_can_check_unrecorded_pi_without_admission() {
    use base64::Engine as _;
    use sha2::Digest as _;
    struct PiStub;
    impl super::super::runtime_isolated::IsolatedRuntimePort for PiStub {
        fn version_line(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<String, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok("0.0.0".into())
        }
        fn schema_files(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: &[&str],
            _: Duration,
        ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(BTreeMap::new())
        }
        fn help_surface(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<Vec<u8>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(b"-p --mode --provider --tools --no-context-files --extension --skill --session-dir --session-id".to_vec())
        }
    }
    let h = harness();
    let bytes = std::fs::read(&h.binary).unwrap();
    let archive = tarball(&[
        ("pi/pi", &bytes),
        (
            "pi/package.json",
            br#"{"name":"@earendil-works/pi-coding-agent","version":"1.10.0"}"#,
        ),
    ]);
    let sri = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&archive))
    );
    let staged = h.root.path().join("pi-stage");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(staged.join("tarball"), archive).unwrap();
    std::fs::write(
        staged.join("vendor.json"),
        format!(
            r#"{{"kind":"https-archive-sha512","runtime":"pi.pi","sri":"{sri}","member":"pi/pi"}}"#
        ),
    )
    .unwrap();
    let keys = TestKeys::new();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    super::tests::seed_verified_floor(&h, &keys, &floor);
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(PiStub),
        list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
        registry: vec![RuntimeIdentity {
            runtime_id: "pi.pi".into(),
            runtime_version: "1.10.0".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: String::new(),
            schema_hash: None,
            protocol_id: None,
        }],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let args = [
        "--candidate-probe".to_string(),
        "--runtime".into(),
        "pi.pi".into(),
        "--runtime-binary".into(),
        h.binary.to_string_lossy().into_owned(),
        "--vendor-evidence".into(),
        staged.to_string_lossy().into_owned(),
    ];
    let (report, _) = super::run_admission_entry(
        &args,
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        None,
        None,
        super::test_consent(),
    )
    .unwrap();
    let result = report
        .results
        .iter()
        .find(|row| row.runtime == "pi.pi")
        .unwrap();
    assert!(result.candidate, "{report:?}");
    assert_eq!(result.protocol_compatible, Some(true), "{report:?}");
    assert_eq!(result.version.as_deref(), Some("1.10.0"));
    assert_eq!(result.protocol_id.as_deref(), Some("pi.pi.one-shot.v1"));
    assert!(rows(&h).is_empty());
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn held_candidate_probe_survives_path_replacement_without_admission() {
    struct Stub;
    impl super::super::runtime_isolated::IsolatedRuntimePort for Stub {
        fn version_line(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<String, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok("grok 2.0.25".into())
        }
        fn schema_files(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: &[&str],
            _: Duration,
        ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(BTreeMap::new())
        }
        fn help_surface(
            &self,
            candidate: &super::super::host_admission::AdmittedCandidate,
            _: Duration,
        ) -> Result<Vec<u8>, &'static str> {
            super::super::runtime_isolated::checked_launch(candidate)?;
            Ok(b"-p --output-format --always-approve".to_vec())
        }
    }
    let h = harness();
    let keys = TestKeys::new();
    let mut floor = floor_for(&[identity(SCRIPT_HASH)]);
    let mut block = floor.clis[0].clone();
    block.runtime_id = "xai.grok".into();
    block.protocol_id = "xai.grok.acp.v1".into();
    block.min_version = "2.0.21".into();
    block.vendor_evidence_kind =
        wefton_contracts::runtime_list::document::EvidenceKind::HttpsBinarySha512;
    block.npm_package = None;
    block.versions[0].version = "2.0.25".into();
    block.versions[0].platforms.truncate(1);
    let row = &mut block.versions[0].platforms[0];
    row.os = "linux".into();
    row.arch = "x86_64".into();
    row.npm_platform_version = None;
    row.package_root = None;
    row.executable.relpath = "grok".into();
    row.executable.sha256 = SCRIPT_HASH.into();
    row.helpers.clear();
    floor.clis.push(block);
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(Stub),
        list: list_inputs(floor.clone(), &keys, Arc::new(FakeFetch::default())),
        registry: vec![],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let list = super::super::runtime_fetch::LoadedList {
        merged: floor,
        source: wefton_contracts::runtime_list::refresh::ListSource::Cached,
        notice: None,
    };
    let file = std::fs::File::open(&h.binary).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(60);
    let pin = super::super::host_pin::pin_held_file(file, SCRIPT_HASH, end).unwrap();
    let moved = h.root.path().join("original-binary");
    std::fs::rename(&h.binary, &moved).unwrap();
    std::fs::write(&h.binary, b"changed").unwrap();
    let result = super::probe_held_candidate(
        &ports,
        &FrozenClock(now()),
        &list,
        pin,
        "xai.grok",
        end,
        None,
    )
    .unwrap();
    assert!(result.candidate, "{result:?}");
    assert_eq!(result.protocol_compatible, Some(true), "{result:?}");
    assert_eq!(result.artifact_sha256.as_deref(), Some(SCRIPT_HASH));
    assert_eq!(result.version.as_deref(), Some("2.0.25"));
    assert!(read_admissions(h.state.filesystem()).unwrap().is_empty());
    assert!(rows(&h).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn publisher_rows_from_committed_config_admit_at_setup_and_candidate_probe() {
    // For every runtime setup offers on this platform: the row the
    // publisher makes from the committed clis.json block (every declared
    // helper measured over staged bytes) must pass the program's real
    // setup admission and the real candidate probe. A row the program
    // would refuse fails here naming the runtime and the site. (Launch
    // reads signed-list rows only for pi.pi; that leg lives with the
    // launch tests.)
    use base64::Engine as _;
    use sha2::Digest as _;
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };

    fn sha256_hex(bytes: &[u8]) -> String {
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn offered_ids() -> Vec<String> {
        let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry()
            .expect("shipped runtime registry");
        let mut ids = Vec::new();
        for runtime in &registry.runtimes {
            let JsonValue::Object(fields) = runtime else {
                continue;
            };
            let id = fields.get("metadata").and_then(|meta| match meta {
                JsonValue::Object(meta) => match meta.get("id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            });
            let here = fields.get("spec").and_then(|spec| match spec {
                JsonValue::Object(spec) => match spec.get("platforms") {
                    Some(JsonValue::Object(platforms)) => {
                        let os_ok = match platforms.get("os") {
                            Some(JsonValue::Array(list)) => list
                                .iter()
                                .any(|item| matches!(item, JsonValue::String(os) if os == "linux")),
                            _ => false,
                        };
                        let arch_ok = match platforms.get("architecture") {
                            Some(JsonValue::Array(list)) => list.iter().any(
                                |item| matches!(item, JsonValue::String(arch) if arch == "x86_64"),
                            ),
                            _ => false,
                        };
                        Some(os_ok && arch_ok)
                    }
                    _ => None,
                },
                _ => None,
            });
            if here == Some(true)
                && let Some(id) = id
            {
                ids.push(id);
            }
        }
        ids.sort();
        ids
    }

    fn committed_block(id: &str) -> serde_json::Value {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let clis: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("../../tools/runtime-list/clis.json"))
                .expect("read clis.json"),
        )
        .expect("clis.json parses");
        clis["clis"]
            .as_array()
            .expect("clis array")
            .iter()
            .find(|block| block["runtime_id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("committed clis.json block for {id}"))
            .clone()
    }

    // The isolated probe answers one version line per runtime; pi answers
    // the sandbox's 0.0.0 and the helper carries the real version.
    fn probe_line(id: &str, version: &str) -> String {
        match id {
            "openai.codex" => format!("codex-cli {version}"),
            "github.copilot" => format!("GitHub Copilot CLI {version}."),
            "meta.muse" => format!("muse {version}"),
            "google.agy" => format!("agy {version}"),
            "pi.pi" => "0.0.0".to_owned(),
            "xai.grok" => format!("grok {version}"),
            other => panic!("no probe line for {other}"),
        }
    }

    let offered = offered_ids();
    assert!(
        !offered.is_empty(),
        "the shipped registry offers nothing here"
    );
    for id in &offered {
        let block = committed_block(id);
        let kind = block["vendor_evidence_kind"]
            .as_str()
            .unwrap_or_else(|| panic!("{id} has no evidence kind"));
        assert_ne!(kind, "none", "{id} must be signable");
        let evidence = match kind {
            "npm-registry-signature" => EvidenceKind::NpmRegistrySignature,
            "meta-manifest-sha256" => EvidenceKind::MetaManifestSha256,
            "https-archive-sha512" => EvidenceKind::HttpsArchiveSha512,
            "https-binary-sha512" => EvidenceKind::HttpsBinarySha512,
            other => panic!("{id} has an unknown evidence kind {other}"),
        };
        let platform = block["platforms"]
            .as_array()
            .expect("platforms")
            .iter()
            .find(|platform| platform["os"] == "linux" && platform["arch"] == "x86_64")
            .unwrap_or_else(|| panic!("{id} has no linux x86_64 platform"))
            .clone();
        let version = block["min_version"]
            .as_str()
            .expect("min_version")
            .to_owned();
        let exe_rel = platform["executable"]["relpath"]
            .as_str()
            .expect("exe relpath")
            .to_owned();
        let declared: Vec<(String, String, bool)> = platform["helpers"]
            .as_array()
            .expect("helpers")
            .iter()
            .map(|helper| {
                (
                    helper["name"].as_str().expect("helper name").to_owned(),
                    helper["relpath"]
                        .as_str()
                        .expect("helper relpath")
                        .to_owned(),
                    helper["gates_nested_sandbox_off"]
                        .as_bool()
                        .expect("helper gate flag"),
                )
            })
            .collect();

        // One install layout per runtime: the executable plus every
        // declared helper, each with distinct bytes, exactly where the
        // row's relpaths say.
        let h = harness();
        let keys = TestKeys::new();
        let root = h
            .root
            .path()
            .join(format!("install-{}", id.replace('.', "-")));
        let exe_path = root.join(&exe_rel);
        std::fs::create_dir_all(exe_path.parent().unwrap()).unwrap();
        let exe_bytes = std::fs::read(&h.binary).unwrap();
        std::fs::write(&exe_path, &exe_bytes).unwrap();
        let exe_hash = sha256_hex(&exe_bytes);
        let mut helpers = Vec::new();
        for (name, relpath, gates) in &declared {
            let helper_bytes = if id == "pi.pi" && name == "package.json" {
                format!(r#"{{"name":"@earendil-works/pi-coding-agent","version":"{version}"}}"#)
                    .into_bytes()
            } else {
                format!("{id}-{name}-bytes").into_bytes()
            };
            let helper_path = root.join(relpath);
            std::fs::create_dir_all(helper_path.parent().unwrap()).unwrap();
            std::fs::write(&helper_path, &helper_bytes).unwrap();
            helpers.push(HelperEntry {
                name: name.clone(),
                relpath: relpath.clone(),
                sha256: sha256_hex(&helper_bytes),
                gates_nested_sandbox_off: *gates,
            });
        }

        // The staged vendor evidence the publisher's probe would see.
        let staged = h
            .root
            .path()
            .join(format!("staged-{}", id.replace('.', "-")));
        std::fs::create_dir_all(&staged).unwrap();
        let npm_platform_version;
        let package_root;
        let archive_sri;
        let manifest_sha256;
        let manifest_url;
        match evidence {
            EvidenceKind::NpmRegistrySignature => {
                let package_root_text = platform["package_root"]
                    .as_str()
                    .expect("npm package root")
                    .to_owned();
                let mut members: Vec<(String, Vec<u8>)> = Vec::new();
                members.push((format!("{package_root_text}/{exe_rel}"), exe_bytes.clone()));
                for helper in &helpers {
                    members.push((
                        format!("{package_root_text}/{}", helper.relpath),
                        std::fs::read(root.join(&helper.relpath)).unwrap(),
                    ));
                }
                let member_refs: Vec<(&str, &[u8])> = members
                    .iter()
                    .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
                    .collect();
                let npm_tarball = tarball(&member_refs);
                npm_platform_version = Some(format!("{version}-linux-x64"));
                package_root = Some(package_root_text);
                let override_name = platform["npm_package"].as_str();
                let package = override_name
                    .unwrap_or_else(|| block["npm_package"].as_str().expect("npm package"));
                let signed_version = if override_name.is_some() {
                    version.as_str()
                } else {
                    npm_platform_version.as_deref().unwrap()
                };
                std::fs::write(
                    staged.join("vendor.json"),
                    format!(
                        "{{\"kind\":\"npm-registry-signature\",\"runtime\":\"{id}\",\"package\":\"{package}\",\"platform_version\":\"{}\",\"package_root\":\"{}\",\"exe_relpath\":\"{exe_rel}\"}}",
                        npm_platform_version.as_deref().unwrap(),
                        package_root.as_deref().unwrap(),
                    ),
                )
                .unwrap();
                std::fs::write(
                    staged.join("registry-document"),
                    keys.npm_document(
                        package,
                        signed_version,
                        &npm_tarball,
                        &format!("https://registry.npmjs.org/{package}/-/test.tgz"),
                    ),
                )
                .unwrap();
                std::fs::write(staged.join("tarball"), &npm_tarball).unwrap();
                archive_sri = Some(format!(
                    "sha512-{}",
                    base64::engine::general_purpose::STANDARD
                        .encode(sha2::Sha512::digest(&npm_tarball))
                ));
                manifest_sha256 = None;
                manifest_url = None;
            }
            EvidenceKind::MetaManifestSha256 => {
                npm_platform_version = None;
                package_root = None;
                archive_sri = None;
                manifest_sha256 = Some(exe_hash.clone());
                manifest_url = Some("https://example.invalid/muse-manifest.json".to_owned());
                std::fs::write(
                    staged.join("vendor.json"),
                    format!(
                        "{{\"kind\":\"meta-manifest-sha256\",\"runtime\":\"{id}\",\"executable_sha256\":\"{exe_hash}\"}}"
                    ),
                )
                .unwrap();
                std::fs::write(staged.join("artifact"), &exe_bytes).unwrap();
            }
            EvidenceKind::HttpsArchiveSha512 => {
                npm_platform_version = None;
                package_root = None;
                manifest_sha256 = None;
                manifest_url = None;
                let member_bytes = exe_bytes.clone();
                let mut members: Vec<(String, Vec<u8>)> = vec![(exe_rel.clone(), member_bytes)];
                for helper in &helpers {
                    members.push((
                        helper.relpath.clone(),
                        std::fs::read(root.join(&helper.relpath)).unwrap(),
                    ));
                }
                let member_refs: Vec<(&str, &[u8])> = members
                    .iter()
                    .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
                    .collect();
                let archive = tarball(&member_refs);
                let sri = format!(
                    "sha512-{}",
                    base64::engine::general_purpose::STANDARD
                        .encode(sha2::Sha512::digest(&archive))
                );
                std::fs::write(
                    staged.join("vendor.json"),
                    format!(
                        "{{\"kind\":\"https-archive-sha512\",\"runtime\":\"{id}\",\"sri\":\"{sri}\",\"member\":\"{exe_rel}\"}}"
                    ),
                )
                .unwrap();
                std::fs::write(staged.join("tarball"), &archive).unwrap();
                archive_sri = Some(sri);
            }
            EvidenceKind::HttpsBinarySha512 => {
                npm_platform_version = None;
                package_root = None;
                manifest_sha256 = None;
                manifest_url = None;
                let sri = format!(
                    "sha512-{}",
                    base64::engine::general_purpose::STANDARD
                        .encode(sha2::Sha512::digest(&exe_bytes))
                );
                std::fs::write(
                    staged.join("vendor.json"),
                    format!("{{\"kind\":\"https-binary-sha512\",\"runtime\":\"{id}\",\"sri\":\"{sri}\"}}"),
                )
                .unwrap();
                std::fs::write(staged.join("artifact"), &exe_bytes).unwrap();
                archive_sri = Some(sri);
            }
            EvidenceKind::None => unreachable!("{id} must be signable"),
        }

        // The row exactly as the publisher makes it from the committed
        // block: the measured executable plus every declared helper.
        let row = PlatformRow {
            download: None,
            fallback_models: None,
            egress_hosts: Vec::new(),
            os: "linux".into(),
            arch: "x86_64".into(),
            npm_platform_version,
            archive_sri,
            package_root,
            manifest_sha256,
            manifest_url,
            executable: FileEntry {
                relpath: exe_rel.clone(),
                sha256: exe_hash.clone(),
            },
            helpers: helpers.clone(),
            replaces: None,
        };
        let full = CliBlock {
            runtime_id: id.clone(),
            protocol_id: block["protocol_id"].as_str().expect("protocol").into(),
            min_version: version.clone(),
            vendor_evidence_kind: evidence,
            npm_package: block["npm_package"].as_str().map(str::to_owned),
            versions: vec![VersionRow {
                version: version.clone(),
                admission: "signed".into(),
                platforms: vec![row],
            }],
        };
        let mut doc = floor_for(&[identity(SCRIPT_HASH)]);
        doc.clis.retain(|block| block.runtime_id != *id);
        doc.clis.push(full.clone());
        super::tests::seed_verified_floor(&h, &keys, &doc);

        let binary = exe_path.to_str().unwrap().to_owned();
        let staged_path = staged.to_str().unwrap().to_owned();
        let probe = FakeProbe::new(
            LocalProbeStatus::PresentUnverified,
            Some(&probe_line(id, &version)),
        );
        let reviewed = RuntimeIdentity {
            runtime_id: id.clone(),
            runtime_version: version.clone(),
            os: "linux".into(),
            arch: "x86_64".into(),
            binary_hash: exe_hash.clone(),
            schema_hash: None,
            protocol_id: Some(block["protocol_id"].as_str().expect("protocol").into()),
        };
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(ViaProbe(probe.clone())),
            list: list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
            registry: vec![reviewed],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        };
        let clock = FrozenClock(now());
        let run_entry = |argv: &[&str]| {
            let argv: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
            let (report, _) = super::run_admission_entry(
                &argv,
                &ports,
                h.state.as_ref(),
                &clock,
                Some("human:op"),
                None,
                super::test_consent(),
            )
            .unwrap_or_else(|error| panic!("{id} setup entry failed: {error:?}"));
            assert_eq!(report.results.len(), 1, "{id}: {report:?}");
            report.results.into_iter().next().unwrap()
        };

        // Setup: the real entry admits the publisher row. Agy's row
        // passes every row gate and stops only at the login check,
        // which needs a real home.
        let setup = run_entry(&["--runtime-binary", &binary, "--runtime", id]);
        if id == "google.agy" {
            assert_eq!(
                setup.reason.as_deref(),
                Some("human_login_required"),
                "{id} setup must pass every row gate: {setup:?}"
            );
            // One sentence holds both languages; each names the command.
            let said = setup.message.as_deref().unwrap_or_default();
            assert_eq!(said.matches("`wefton login agy`").count(), 2, "{setup:?}");
        } else {
            assert!(
                setup.reason.is_none(),
                "{id} setup refused the publisher row: {setup:?}"
            );
            assert!(setup.probed, "{id} setup did not probe: {setup:?}");
        }

        // Candidate probe: the real entry with the staged vendor
        // evidence reports the row's version with no refusal.
        let candidate = run_entry(&[
            "--candidate-probe",
            "--runtime",
            id,
            "--runtime-binary",
            &binary,
            "--vendor-evidence",
            &staged_path,
        ]);
        assert!(
            candidate.reason.is_none(),
            "{id} candidate probe refused the publisher row: {candidate:?}"
        );
        assert_eq!(
            candidate.version.as_deref(),
            Some(version.as_str()),
            "{id} candidate probe version: {candidate:?}"
        );

        // Without what admission requires, both sites refuse: pi
        // without its helper is unverified at setup and at probe.
        if id == "pi.pi" {
            let mut bare = full.clone();
            bare.versions[0].platforms[0].helpers.clear();
            let mut bare_doc = floor_for(&[identity(SCRIPT_HASH)]);
            bare_doc.clis.retain(|block| block.runtime_id != *id);
            bare_doc.clis.push(bare);
            let bare_h = harness();
            let bare_keys = TestKeys::new();
            super::tests::seed_verified_floor(&bare_h, &bare_keys, &bare_doc);
            let bare_ports = super::AdmissionPorts {
                expected_version: None,
                isolated: Arc::new(ViaProbe(probe.clone())),
                list: list_inputs(bare_doc, &bare_keys, Arc::new(FakeFetch::default())),
                registry: vec![RuntimeIdentity {
                    runtime_id: id.clone(),
                    runtime_version: version.clone(),
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    binary_hash: exe_hash.clone(),
                    schema_hash: None,
                    protocol_id: Some(block["protocol_id"].as_str().expect("protocol").into()),
                }],
                manifests: None,
                data_dir_identity: bare_h.root.path().to_string_lossy().into_owned(),
                timeout: Duration::from_secs(3),
                windows_rules: false,
            };
            let bare_clock = FrozenClock(now());
            for argv in [
                vec![
                    "--runtime-binary",
                    binary.as_str(),
                    "--runtime",
                    id.as_str(),
                ],
                vec![
                    "--candidate-probe",
                    "--runtime",
                    id.as_str(),
                    "--runtime-binary",
                    binary.as_str(),
                    "--vendor-evidence",
                    staged_path.as_str(),
                ],
            ] {
                let argv: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
                let (report, _) = super::run_admission_entry(
                    &argv,
                    &bare_ports,
                    bare_h.state.as_ref(),
                    &bare_clock,
                    Some("human:op"),
                    None,
                    super::test_consent(),
                )
                .unwrap_or_else(|error| panic!("{id} bare entry failed: {error:?}"));
                assert_eq!(report.results.len(), 1, "{id} bare: {report:?}");
                let row = report.results.into_iter().next().unwrap();
                assert_eq!(
                    row.reason.as_deref(),
                    Some(wefton_contracts::runtime_list::HELPER_UNVERIFIED),
                    "{id} without its helper must be refused: {row:?}"
                );
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn list_5_utc_time(year: i64, month: u32, day: u32, hour: u64) -> std::time::SystemTime {
    let adjusted = i64::from(month <= 2);
    let y = year - adjusted;
    let m = i64::from(month) - 3 + 12 * adjusted;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    std::time::UNIX_EPOCH + Duration::from_secs(u64::try_from(days).unwrap() * 86_400 + hour * 3600)
}

#[cfg(target_os = "linux")]
#[test]
fn list_5_new_rows_through_admission_entry() {
    use sha2::Digest as _;
    use wefton_contracts::runtime_list::refresh::load_envelope;
    use wefton_contracts::runtime_list::verify::production_list_keys;
    use wefton_contracts::runtime_list::{
        HELPER_UNVERIFIED, LAUNCH_UNVERIFIED, PLATFORM_UNREVIEWED, production_floor,
    };

    const LIST_5: &[u8] =
        include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-5.json");
    const LIST_5_SHA256: &str = "f6d54c66edd5ce6ea0f74c549dbfc4e2d80c33e6713796f63f8aabd2b36eda96";

    struct EmbeddedFetch(&'static [u8]);
    impl crate::app_entry::runtime_fetch::RuntimeFetchPort for EmbeddedFetch {
        fn fetch(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
            Err("offline".into())
        }
        fn embedded_envelope(&self) -> Option<&[u8]> {
            Some(self.0)
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        wefton_contracts::runtime_list::hex(sha2::Sha256::digest(bytes).as_ref())
    }

    assert_eq!(sha256_hex(LIST_5), LIST_5_SHA256);
    let floor = production_floor().expect("production floor");
    let prod_keys = production_list_keys();
    let real_list_5 = load_envelope(&floor, &prod_keys, LIST_5).expect("real list 5 verifies");
    let at_issue = list_5_utc_time(2026, 12, 25, 12);

    let run_with = |os: &'static str,
                    arch: &'static str,
                    list_inputs: crate::app_entry::runtime_fetch::RuntimeListInputs,
                    registry: Vec<RuntimeIdentity>,
                    probe: Arc<FakeProbe>,
                    binary: &std::path::Path,
                    id: &str| {
        let h = harness();
        let mut list = list_inputs;
        list.os = os;
        list.arch = arch;
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(ViaProbe(probe)),
            list,
            registry,
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: os == "windows",
        };
        let clock = FrozenClock(at_issue);
        let argv = vec![
            "--runtime-binary".to_owned(),
            binary.to_string_lossy().into_owned(),
            "--runtime".to_owned(),
            id.to_owned(),
        ];
        let (report, _) = super::run_admission_entry(
            &argv,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            super::test_consent(),
        )
        .unwrap_or_else(|error| panic!("{id} entry failed: {error:?}"));
        assert_eq!(report.results.len(), 1, "{id}: {report:?}");
        report.results.into_iter().next().unwrap()
    };

    let real_inputs = || crate::app_entry::runtime_fetch::RuntimeListInputs {
        floor: floor.clone(),
        list_keys: prod_keys.clone(),
        npm_keys: Vec::new(),
        source: None,
        fetch: Arc::new(EmbeddedFetch(LIST_5)),
        machine_id: None,
        os: "linux",
        arch: "x86_64",
    };

    // 1. xai.grok 2.0.21
    {
        let h = harness();
        let dir = h.root.path().join("grok-install");
        std::fs::create_dir_all(&dir).unwrap();
        let exe_bytes = std::fs::read(&h.binary).unwrap();
        let exe_hash = sha256_hex(&exe_bytes);
        let exe = dir.join("grok");
        std::fs::write(&exe, &exe_bytes).unwrap();
        let protocol = real_list_5.block("xai.grok").unwrap().protocol_id.clone();

        // Against the real unmodified list 5: wrong hash refused, Windows unreviewed.
        let wrong = run_with(
            "linux",
            "x86_64",
            real_inputs(),
            production_table().entries().to_vec(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("grok 2.0.21")),
            &exe,
            "xai.grok",
        );
        assert_eq!(
            wrong.reason.as_deref(),
            Some(LAUNCH_UNVERIFIED),
            "{wrong:?}"
        );
        assert_eq!(wrong.field.as_deref(), Some("binary_hash"), "{wrong:?}");

        let win_registry: Vec<RuntimeIdentity> = production_table()
            .entries()
            .iter()
            .filter(|entry| entry.os == "windows" && entry.arch == "x86_64")
            .cloned()
            .collect();
        assert!(
            win_registry
                .iter()
                .all(|entry| entry.runtime_id != "xai.grok")
        );
        let win = run_with(
            "windows",
            "x86_64",
            real_inputs(),
            win_registry,
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("grok 2.0.21")),
            &exe,
            "xai.grok",
        );
        assert_eq!(win.reason.as_deref(), Some(PLATFORM_UNREVIEWED), "{win:?}");
        assert_eq!(win.field.as_deref(), Some("platform"), "{win:?}");
        assert!(
            win.message
                .as_deref()
                .is_some_and(|m| m.contains("no reviewed executable for this platform")),
            "{win:?}"
        );
        assert!(
            win.message_zh
                .as_deref()
                .is_some_and(|m| m.contains("在此平台沒有已審核的執行檔")),
            "{win:?}"
        );

        // Change only the target of the reviewed row. With no registry
        // entry to short-circuit admission, the same wrong bytes must now
        // fail the hash check, not the missing-platform check.
        let mut windows = real_list_5.clone();
        windows.policies = floor.policies.clone();
        let row = &mut windows
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == "xai.grok")
            .unwrap()
            .versions[0]
            .platforms[0];
        row.os = "windows".into();
        row.arch = "x86_64".into();
        assert_ne!(row.executable.sha256, exe_hash);
        let mismatch = run_with(
            "windows",
            "x86_64",
            list_inputs(windows, &TestKeys::new(), Arc::new(FakeFetch::default())),
            Vec::new(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("grok 2.0.21")),
            &exe,
            "xai.grok",
        );
        assert_eq!(
            mismatch.reason.as_deref(),
            Some(LAUNCH_UNVERIFIED),
            "{mismatch:?}"
        );
        assert_eq!(
            mismatch.field.as_deref(),
            Some("binary_hash"),
            "{mismatch:?}"
        );
        assert!(!mismatch.probed);

        // Clone the real list-5 block verbatim, substituting only the stand-in hash.
        let mut doc = real_list_5.clone();
        doc.policies = floor.policies.clone();
        doc.clis
            .iter_mut()
            .find(|block| block.runtime_id == "xai.grok")
            .unwrap()
            .versions[0]
            .platforms[0]
            .executable
            .sha256 = exe_hash.clone();
        let keys = TestKeys::new();
        let reviewed = vec![RuntimeIdentity {
            runtime_id: "xai.grok".into(),
            runtime_version: "2.0.21".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            binary_hash: exe_hash,
            schema_hash: None,
            protocol_id: Some(protocol),
        }];
        let ok = run_with(
            "linux",
            "x86_64",
            list_inputs(doc, &keys, Arc::new(FakeFetch::default())),
            reviewed,
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("grok 2.0.21")),
            &exe,
            "xai.grok",
        );
        assert!(ok.reason.is_none(), "grok right hash refused: {ok:?}");
        assert!(ok.probed, "{ok:?}");
    }

    // 2. pi.pi 1.10.0 (executable + package.json)
    {
        let h = harness();
        let dir = h.root.path().join("pi-install/pi");
        std::fs::create_dir_all(&dir).unwrap();
        let exe_bytes = std::fs::read(&h.binary).unwrap();
        let exe_hash = sha256_hex(&exe_bytes);
        let exe = dir.join("pi");
        std::fs::write(&exe, &exe_bytes).unwrap();
        let pkg_bytes = br#"{"name":"@earendil-works/pi-coding-agent","version":"1.10.0"}"#;
        let pkg_hash = sha256_hex(pkg_bytes);
        let pkg = dir.join("package.json");
        std::fs::write(&pkg, pkg_bytes).unwrap();
        let protocol = real_list_5.block("pi.pi").unwrap().protocol_id.clone();

        // Against the real unmodified list 5: wrong hash refused, Windows unreviewed.
        let wrong_exe = run_with(
            "linux",
            "x86_64",
            real_inputs(),
            production_table().entries().to_vec(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &exe,
            "pi.pi",
        );
        assert_eq!(
            wrong_exe.reason.as_deref(),
            Some(LAUNCH_UNVERIFIED),
            "{wrong_exe:?}"
        );
        assert_eq!(
            wrong_exe.field.as_deref(),
            Some("binary_hash"),
            "{wrong_exe:?}"
        );

        let win_registry: Vec<RuntimeIdentity> = production_table()
            .entries()
            .iter()
            .filter(|entry| entry.os == "windows" && entry.arch == "x86_64")
            .cloned()
            .collect();
        assert!(win_registry.iter().all(|entry| entry.runtime_id != "pi.pi"));
        let win = run_with(
            "windows",
            "x86_64",
            real_inputs(),
            win_registry,
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &exe,
            "pi.pi",
        );
        assert_eq!(win.reason.as_deref(), Some(PLATFORM_UNREVIEWED), "{win:?}");
        assert_eq!(win.field.as_deref(), Some("platform"), "{win:?}");
        assert!(
            win.message
                .as_deref()
                .is_some_and(|m| m.contains("no reviewed executable for this platform")),
            "{win:?}"
        );
        assert!(
            win.message_zh
                .as_deref()
                .is_some_and(|m| m.contains("在此平台沒有已審核的執行檔")),
            "{win:?}"
        );

        // Clone the real list-5 block verbatim, substituting both stand-in hashes.
        let mut doc = real_list_5.clone();
        doc.policies = floor.policies.clone();
        let pi_row = &mut doc
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == "pi.pi")
            .unwrap()
            .versions[0]
            .platforms[0];
        pi_row.executable.sha256 = exe_hash.clone();
        pi_row.helpers[0].sha256 = pkg_hash;
        let keys = TestKeys::new();
        let reviewed = vec![RuntimeIdentity {
            runtime_id: "pi.pi".into(),
            runtime_version: "1.10.0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            binary_hash: exe_hash,
            schema_hash: None,
            protocol_id: Some(protocol),
        }];
        let ok = run_with(
            "linux",
            "x86_64",
            list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
            reviewed.clone(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &exe,
            "pi.pi",
        );
        assert!(ok.reason.is_none(), "pi right hashes refused: {ok:?}");
        assert!(ok.probed, "{ok:?}");

        // Right package.json hash, wrong executable hash -> refused with binary_hash.
        let mut wrong_pi_exe_bytes = exe_bytes.clone();
        wrong_pi_exe_bytes.push(b'\n');
        let wrong_pi_exe = dir.join("pi-wrong");
        std::fs::write(&wrong_pi_exe, &wrong_pi_exe_bytes).unwrap();
        let wrong_exe_right_pkg = run_with(
            "linux",
            "x86_64",
            list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
            reviewed.clone(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &wrong_pi_exe,
            "pi.pi",
        );
        assert_eq!(
            wrong_exe_right_pkg.reason.as_deref(),
            Some(LAUNCH_UNVERIFIED),
            "pi wrong exe with right package.json must be refused: {wrong_exe_right_pkg:?}"
        );
        assert_eq!(
            wrong_exe_right_pkg.field.as_deref(),
            Some("binary_hash"),
            "{wrong_exe_right_pkg:?}"
        );

        // Right executable hash, wrong package.json hash -> refused with helper reason.
        std::fs::write(
            &pkg,
            br#"{"name":"@earendil-works/pi-coding-agent","version":"1.10.1"}"#,
        )
        .unwrap();
        let wrong_pkg = run_with(
            "linux",
            "x86_64",
            list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
            reviewed.clone(),
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &exe,
            "pi.pi",
        );
        assert_eq!(
            wrong_pkg.reason.as_deref(),
            Some(HELPER_UNVERIFIED),
            "pi wrong package.json must be refused: {wrong_pkg:?}"
        );

        // Right executable hash, missing package.json -> refused with helper reason.
        std::fs::remove_file(&pkg).unwrap();
        let missing_pkg = run_with(
            "linux",
            "x86_64",
            list_inputs(doc, &keys, Arc::new(FakeFetch::default())),
            reviewed,
            FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("0.0.0")),
            &exe,
            "pi.pi",
        );
        assert_eq!(
            missing_pkg.reason.as_deref(),
            Some(HELPER_UNVERIFIED),
            "pi missing package.json must be refused: {missing_pkg:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn list_5_expiry_notice_30_days_before_and_after() {
    use crate::app_entry::runtime_fetch::{LoadedList, RuntimeFetchPort, RuntimeListInputs};
    use wefton_contracts::runtime_list::refresh::{ListSource, load_envelope};
    use wefton_contracts::runtime_list::verify::production_list_keys;
    use wefton_contracts::runtime_list::{LIST_EXPIRED, LIST_EXPIRING, production_floor};

    const LIST_5: &[u8] =
        include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-5.json");
    struct EmbeddedFetch(&'static [u8]);
    impl RuntimeFetchPort for EmbeddedFetch {
        fn fetch(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
            Err("offline".into())
        }
        fn embedded_envelope(&self) -> Option<&[u8]> {
            Some(self.0)
        }
    }
    let floor = production_floor().expect("production floor");
    let prod_keys = production_list_keys();
    let doc5 = load_envelope(&floor, &prod_keys, LIST_5).expect("real list 5 verifies");
    let loaded = LoadedList {
        merged: doc5,
        source: ListSource::Embedded,
        notice: None,
    };

    // 30 days before expiry: no warning.
    assert!(loaded.expiry(list_5_utc_time(2026, 12, 25, 0)).is_none());
    let line = loaded.human_line("setup");
    assert!(line.contains("sequence 5"), "{line}");
    assert!(line.contains("2027-01-24T00:00:00Z"), "{line}");

    // 14 days before expiry: expiring warning in both languages, with
    // how to get the new list.
    let warning = loaded
        .expiry(list_5_utc_time(2027, 1, 10, 0))
        .expect("expiring notice at 14 days");
    assert_eq!(warning.reason, LIST_EXPIRING);
    let (en, zh) = warning.messages();
    assert!(
        en.contains("2027-01-24T00:00:00Z") && en.contains("14 days"),
        "{en}"
    );
    assert!(
        zh.contains("2027-01-24T00:00:00Z") && zh.contains("14 天"),
        "{zh}"
    );
    for expected in [
        "Update wefton",
        "run setup with network access",
        "--runtime-list-file",
    ] {
        assert!(
            en.contains(expected),
            "expiring EN missing {expected:?} in {en}"
        );
    }
    for expected in [
        "請更新 wefton",
        "在可連線時執行 setup",
        "--runtime-list-file",
    ] {
        assert!(
            zh.contains(expected),
            "expiring ZH missing {expected:?} in {zh}"
        );
    }

    // At and after expiry: expired notice in both languages, and new
    // admissions are refused; already admitted programs still launch.
    for (ts, day) in [("2027-01-24T00:00:00Z", 24), ("2027-01-25T00:00:00Z", 25)] {
        let expired = loaded
            .expiry(list_5_utc_time(2027, 1, day, 0))
            .expect("expired notice");
        assert_eq!(expired.reason, LIST_EXPIRED);
        let (en, zh) = expired.messages();
        for expected in [
            "2027-01-24T00:00:00Z",
            "Update wefton",
            "run setup with network access",
            "--runtime-list-file",
        ] {
            assert!(en.contains(expected), "{ts} missing {expected:?} in {en}");
        }
        for expected in [
            "2027-01-24T00:00:00Z",
            "請更新 wefton",
            "在可連線時執行 setup",
            "--runtime-list-file",
        ] {
            assert!(zh.contains(expected), "{ts} missing {expected:?} in {zh}");
        }
    }

    let h = harness();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(FakeProbe::good())),
        list: RuntimeListInputs {
            floor,
            list_keys: prod_keys,
            npm_keys: Vec::new(),
            source: None,
            fetch: Arc::new(EmbeddedFetch(LIST_5)),
            machine_id: None,
            os: "linux",
            arch: "x86_64",
        },
        registry: production_table().entries().to_vec(),
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(list_5_utc_time(2027, 1, 25, 0));
    let argv = vec![
        "--runtime-binary".to_owned(),
        h.binary.to_string_lossy().into_owned(),
        "--runtime".to_owned(),
        "xai.grok".to_owned(),
    ];
    let err = super::run_admission_entry(
        &argv,
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("expired list 5 must refuse admission");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(LIST_EXPIRED.into())),
        "{err:?}"
    );
    assert!(err.message.contains("2027-01-24T00:00:00Z"), "{err:?}");
    assert!(err.message.contains("請更新 wefton"), "{err:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn lists_4_and_5_offer_list_versions_with_floor_fallback_through_admission_entry() {
    use wefton_contracts::runtime_list::production_floor;
    use wefton_contracts::runtime_list::refresh::{ListSource, load_envelope};
    use wefton_contracts::runtime_list::resolve::compare;
    use wefton_contracts::runtime_list::verify::production_list_keys;

    const LIST_4: &[u8] =
        include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-4.json");
    const LIST_5: &[u8] =
        include_bytes!("../../../../tools/runtime-list/tests/fixtures/ed25519-list-5.json");

    struct EmbeddedFetch(&'static [u8]);
    impl crate::app_entry::runtime_fetch::RuntimeFetchPort for EmbeddedFetch {
        fn fetch(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
            Err("offline".into())
        }
        fn embedded_envelope(&self) -> Option<&[u8]> {
            Some(self.0)
        }
    }

    let floor = production_floor().expect("production floor");
    let prod_keys = production_list_keys();
    let at_issue = list_5_utc_time(2026, 12, 25, 12);
    for (envelope, sequence) in [(LIST_4, 4u64), (LIST_5, 5u64)] {
        let document = load_envelope(&floor, &prod_keys, envelope).expect("the real list verifies");
        assert_eq!(document.sequence, sequence);
        let h = harness();
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(ViaProbe(FakeProbe::good())),
            list: crate::app_entry::runtime_fetch::RuntimeListInputs {
                floor: floor.clone(),
                list_keys: prod_keys.clone(),
                npm_keys: Vec::new(),
                source: None,
                fetch: Arc::new(EmbeddedFetch(envelope)),
                machine_id: None,
                os: "linux",
                arch: "x86_64",
            },
            registry: production_table().entries().to_vec(),
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        };
        let clock = FrozenClock(at_issue);
        let argv = vec![
            "--runtime-binary".to_owned(),
            h.binary.to_string_lossy().into_owned(),
            "--runtime".to_owned(),
            "openai.codex".to_owned(),
        ];
        let mut candidate = argv.clone();
        candidate.push("--candidate-probe".into());
        let (probe, _) = super::run_admission_entry(
            &candidate,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .expect("an embedded signed list reaches the binary checks");
        assert!(probe.results[0].candidate);
        assert_eq!(probe.results[0].list_source, Some("embedded"));
        let (report, _) = super::run_admission_entry(
            &argv,
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("list {sequence} entry failed: {error:?}"));
        let loaded = report.list.expect("the entry loads a list");
        assert_eq!(loaded.source, ListSource::Embedded, "list {sequence}");
        assert!(
            loaded.notice.is_none(),
            "list {sequence}: {:?}",
            loaded.notice
        );
        assert_eq!(loaded.merged.sequence, sequence);
        // The entry merged exactly the fixture over the floor.
        assert_eq!(
            loaded.merged,
            wefton_contracts::runtime_list::merge::merge(&floor, Some(&document)),
            "list {sequence} merges over the floor"
        );
        for block in &document.clis {
            let merged = loaded
                .merged
                .block(&block.runtime_id)
                .unwrap_or_else(|| panic!("list {sequence} names {}", block.runtime_id));
            let newest = block
                .versions
                .iter()
                .map(|row| row.version.as_str())
                .max_by(|one, other| compare(one, other))
                .expect("a named block names a version");
            assert!(
                merged.row(newest, "linux", "x86_64").is_some(),
                "list {sequence} offers {} in its version {newest}",
                block.runtime_id
            );
        }
        for base in &floor.clis {
            if document.block(&base.runtime_id).is_some() {
                continue;
            }
            let merged = loaded
                .merged
                .block(&base.runtime_id)
                .unwrap_or_else(|| panic!("list {sequence} keeps {}", base.runtime_id));
            let versions: Vec<&str> = merged
                .versions
                .iter()
                .map(|row| row.version.as_str())
                .collect();
            let floor_versions: Vec<&str> = base
                .versions
                .iter()
                .map(|row| row.version.as_str())
                .collect();
            assert_eq!(
                versions, floor_versions,
                "list {sequence} offers {} in the floor's versions",
                base.runtime_id
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn below_floor_rows_are_skipped_and_named_in_the_log() {
    use wefton_contracts::runtime_list::refresh::ListSource;
    use wefton_contracts::runtime_list::{LIST_BELOW_FLOOR, production_floor};

    struct OwnedFetch(Vec<u8>);
    impl crate::app_entry::runtime_fetch::RuntimeFetchPort for OwnedFetch {
        fn fetch(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
            Err("offline".into())
        }
        fn embedded_envelope(&self) -> Option<&[u8]> {
            Some(&self.0)
        }
    }

    let floor = production_floor().expect("production floor");
    let keys = TestKeys::new();
    let mut document = floor.clone();
    document.sequence = 1;
    document.issued_at = "2026-12-25T00:00:00Z".into();
    document.expires_at = "2027-01-24T00:00:00Z".into();
    let mut low = document.clis[0].versions[0].clone();
    low.version = "0.160.0".into();
    document.clis[0].versions.push(low);
    let envelope = keys.envelope(&document);

    let h = harness();
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(FakeProbe::good())),
        list: crate::app_entry::runtime_fetch::RuntimeListInputs {
            floor: floor.clone(),
            list_keys: keys.list_keys(),
            npm_keys: Vec::new(),
            source: None,
            fetch: Arc::new(OwnedFetch(envelope)),
            machine_id: None,
            os: "linux",
            arch: "x86_64",
        },
        registry: production_table().entries().to_vec(),
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let clock = FrozenClock(list_5_utc_time(2026, 12, 25, 12));
    let argv = vec![
        "--runtime-binary".to_owned(),
        h.binary.to_string_lossy().into_owned(),
        "--runtime".to_owned(),
        "openai.codex".to_owned(),
    ];
    let (report, _) = super::run_admission_entry(
        &argv,
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect("the entry runs");
    let loaded = report.list.expect("the entry loads a list");
    assert_eq!(loaded.source, ListSource::Embedded);
    let (reason, detail) = loaded.notice.as_ref().expect("a skip is logged");
    assert_eq!(*reason, LIST_BELOW_FLOOR);
    assert!(
        detail.contains("openai.codex 0.160.0"),
        "the log names the skipped row: {detail}"
    );
    let merged = loaded.merged.block("openai.codex").expect("codex merges");
    assert!(
        merged.versions.iter().all(|row| row.version != "0.160.0"),
        "the below-floor row is not taken"
    );
    assert!(merged.row("0.163.0", "linux", "x86_64").is_some());
    let line = loaded.line("setup");
    assert!(
        line.contains("openai.codex 0.160.0"),
        "the log line names the skipped row: {line}"
    );
}
