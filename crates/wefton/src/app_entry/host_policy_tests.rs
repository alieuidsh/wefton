//! Admission through the reviewed runtime trust policies: each verification
//! step admits on good vendor evidence and refuses, with its own bilingual
//! reason, on each bad case. Fixture binaries and fixture registry documents
//! only; nothing here touches the network.

use super::*;
use wefton_contracts::runtime_list::policy::UpdatePolicy;
use wefton_contracts::runtime_list::{
    ACCEPTED_UNVERIFIED_UPDATE, RELEASE_EVIDENCE_PENDING, VENDOR_EVIDENCE_FAILED,
    VENDOR_EVIDENCE_UNREACHABLE,
};
use wefton_plugins::registry::n01_runtime_list_store::write_update_policy;

const EXE_174: &[u8] = b"#!/bin/sh\necho codex-cli 0.174.0\n";
const REGISTRY_174: &str = "https://registry.npmjs.org/@openai/codex/0.174.0-linux-x64";
const TARBALL_174: &str = "https://registry.npmjs.org/@openai/codex/-/codex-0.174.0-linux-x64.tgz";
const WIN_ROOT: &str = "package/vendor/x86_64-pc-windows-msvc";
const WIN_REGISTRY_174: &str = "https://registry.npmjs.org/@openai/codex/0.174.0-win32-x64";
const WIN_TARBALL_174: &str =
    "https://registry.npmjs.org/@openai/codex/-/codex-0.174.0-win32-x64.tgz";

fn version_json(version: &str) -> Vec<u8> {
    format!("{{\"name\":\"@openai/codex\",\"version\":\"{version}\"}}\n").into_bytes()
}

/// An npm install of the Linux Codex package as the vendor ships it.
fn linux_files(exe: &[u8], version: &str) -> Vec<(String, Vec<u8>)> {
    vec![
        ("bin/codex".into(), exe.to_vec()),
        ("bin/codex-code-mode-host".into(), HOST.to_vec()),
        ("codex-resources/bwrap".into(), BWRAP.to_vec()),
        ("codex-path/rg".into(), RG.to_vec()),
        ("codex-package.json".into(), version_json(version)),
    ]
}

fn windows_files(exe: &[u8], version: &str) -> Vec<(String, Vec<u8>)> {
    vec![
        ("bin/codex.exe".into(), exe.to_vec()),
        ("bin/codex-code-mode-host.exe".into(), HOST.to_vec()),
        ("codex-path/rg.exe".into(), RG.to_vec()),
        ("codex-package.json".into(), version_json(version)),
    ]
}

fn place(dir: &Path, files: &[(String, Vec<u8>)]) {
    for (relpath, bytes) in files {
        let path = dir.join(relpath);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// Serve the signed registry document and the tarball holding `files`
/// under `root`.
#[allow(clippy::too_many_arguments)]
fn serve(
    fetch: &FakeFetch,
    signer: &TestKeys,
    document_url: &str,
    tarball_url: &str,
    platform_version: &str,
    root: &str,
    files: &[(String, Vec<u8>)],
) {
    let named: Vec<(String, &[u8])> = files
        .iter()
        .map(|(relpath, bytes)| (format!("{root}/{relpath}"), bytes.as_slice()))
        .collect();
    let borrowed: Vec<(&str, &[u8])> = named.iter().map(|(p, b)| (p.as_str(), *b)).collect();
    let tgz = tarball(&borrowed);
    fetch.serve(
        document_url,
        signer.npm_document("@openai/codex", platform_version, &tgz, tarball_url),
    );
    fetch.serve(tarball_url, tgz);
}

/// The production floor with no signed Codex row: Codex is offered through
/// its reviewed trust policy alone.
fn policy_floor() -> ListDocument {
    let mut floor = other_floor();
    floor.clis[0].versions.clear();
    floor
}

fn select_codex() -> [&'static str; 2] {
    ["--runtime", "openai.codex"]
}

fn never_ran(rig: &Rig) {
    assert!(
        rig.isolated.calls().is_empty(),
        "nothing may run before the vendor evidence verifies: {:?}",
        rig.isolated.calls()
    );
}

fn bilingual(report: &HostProbeReport) {
    let result = only(report);
    let en = result.message.as_deref().unwrap_or_default();
    let zh = result.message_zh.as_deref().unwrap_or_default();
    assert!(!en.is_empty() && !zh.is_empty(), "{report:?}");
    assert!(zh.chars().any(|c| (c as u32) > 0x2E80), "{zh}");
}

#[test]
fn p1_vendor_signed_release_admits_with_no_signed_row() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &keys,
        REGISTRY_174,
        TARBALL_174,
        "0.174.0-linux-x64",
        PACKAGE_ROOT,
        &files,
    );
    let ports = ports(&rig, &keys, policy_floor());
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    let result = only(&report);
    assert!(result.probed, "{report:?}");
    assert_eq!(result.admission, Some("local_verified"));
    let records = records(&rig);
    assert_eq!(records.len(), 1);
    let evidence = records[0].vendor_evidence.as_ref().unwrap();
    assert_eq!(evidence.package, "@openai/codex");
    assert_eq!(evidence.npm_platform_version, "0.174.0-linux-x64");
    assert_eq!(records[0].version, "0.174.0");
    assert_eq!(records[0].executable_sha256, sha(EXE_174));
    // The registry was read before the runtime ran.
    let fetched = rig.fetch.calls();
    assert!(fetched.iter().any(|url| url == REGISTRY_174), "{fetched:?}");
}

#[test]
fn p2_wrong_registry_signature_refuses_and_runs_nothing() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let wrong = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &wrong,
        REGISTRY_174,
        TARBALL_174,
        "0.174.0-linux-x64",
        PACKAGE_ROOT,
        &files,
    );
    let ports = ports(&rig, &keys, policy_floor());
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(&report, VENDOR_EVIDENCE_FAILED, "vendor_evidence");
    bilingual(&report);
    never_ran(&rig);
    assert!(records(&rig).is_empty());
}

#[test]
fn p3_a_file_that_differs_from_the_signed_package_refuses_and_runs_nothing() {
    for tampered in ["bin/codex", "codex-path/rg", "codex-package.json"] {
        let rig = rig("codex-cli 0.174.0");
        let keys = TestKeys::new();
        let install = tempfile::tempdir().unwrap();
        let signed = linux_files(EXE_174, "0.174.0");
        let mut installed = signed.clone();
        for (relpath, bytes) in &mut installed {
            if relpath == tampered && relpath.ends_with(".json") {
                // Still names the release, but is not the signed file.
                *bytes = b"{\"version\":\"0.174.0\",\"changed\":true}".to_vec();
            } else if relpath == tampered {
                bytes.extend_from_slice(b"\n# changed after signing\n");
            }
        }
        place(install.path(), &installed);
        serve(
            &rig.fetch,
            &keys,
            REGISTRY_174,
            TARBALL_174,
            "0.174.0-linux-x64",
            PACKAGE_ROOT,
            &signed,
        );
        let ports = ports(&rig, &keys, policy_floor());
        let report = probe(
            &rig,
            &ports,
            &install.path().join("bin/codex"),
            &select_codex(),
        );
        refused_with(&report, VENDOR_EVIDENCE_FAILED, "vendor_evidence");
        never_ran(&rig);
        assert!(records(&rig).is_empty(), "{tampered}");
    }
}

#[test]
fn p4_offline_registry_is_unreachable_and_runs_nothing() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    place(install.path(), &linux_files(EXE_174, "0.174.0"));
    let ports = ports(&rig, &keys, policy_floor());
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(&report, VENDOR_EVIDENCE_UNREACHABLE, "vendor_evidence");
    bilingual(&report);
    assert!(
        only(&report)
            .message
            .as_deref()
            .unwrap()
            .contains("network"),
        "{report:?}"
    );
    never_ran(&rig);
}

#[test]
fn p5_the_running_version_must_be_the_verified_release() {
    let rig = rig("codex-cli 0.175.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &keys,
        REGISTRY_174,
        TARBALL_174,
        "0.174.0-linux-x64",
        PACKAGE_ROOT,
        &files,
    );
    let ports = ports(&rig, &keys, policy_floor());
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(&report, LAUNCH_UNVERIFIED, "runtime_version");
    assert!(records(&rig).is_empty());
    // Only the version probe ran, and only after the package verified.
    let kinds: Vec<String> = rig
        .isolated
        .calls()
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(kinds, vec!["version".to_owned()]);
    assert!(rig.fetch.calls().iter().any(|url| url == TARBALL_174));
}

#[test]
fn p6_a_release_below_the_policy_minimum_is_a_downgrade() {
    let rig = rig("codex-cli 0.100.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    place(install.path(), &linux_files(EXE_174, "0.100.0"));
    let ports = ports(&rig, &keys, policy_floor());
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(&report, VERSION_DOWNGRADE, "version");
    never_ran(&rig);
    assert!(
        rig.fetch.calls().is_empty(),
        "no evidence is fetched for it"
    );
}

#[test]
fn p7_checksum_only_vendor_waits_for_signed_release_evidence() {
    use wefton_contracts::runtime_list::document::{CliBlock, FileEntry, PlatformRow, VersionRow};
    let rig = rig("muse 1.4.30-R1.1");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = install.path().join("muse");
    place(
        install.path(),
        &[("muse".into(), b"#!/bin/sh\necho muse\n".to_vec())],
    );
    let mut floor = other_floor();
    floor.clis.push(CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: "meta.muse.one-shot.v1".into(),
        min_version: "1.4.14".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.4.28-R10562.1".into(),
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
                manifest_sha256: Some("b".repeat(64)),
                manifest_url: Some("https://example.invalid/manifest".into()),
                executable: FileEntry {
                    relpath: "muse".into(),
                    sha256: "a".repeat(64),
                },
                helpers: Vec::new(),

                replaces: None,
            }],
        }],
    });
    let ports = ports(&rig, &keys, floor);
    let report = probe(&rig, &ports, &binary, &["--runtime", "meta.muse"]);
    refused_with(&report, RELEASE_EVIDENCE_PENDING, "vendor_evidence");
    bilingual(&report);
    never_ran(&rig);
}

#[test]
fn p8_unverified_updates_ask_by_default_and_follow_the_auto_setting() {
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let rig = rig("codex-cli 0.171.0");
    let first = npm_install(install.path(), EXE, RG);
    let report = probe(
        &rig,
        &ports(&rig, &keys, unsigned_floor()),
        &first,
        &["--confirm-unsigned-runtime"],
    );
    assert_eq!(
        only(&report).admission,
        Some("user_confirmed"),
        "{report:?}"
    );

    // A new version of the same runtime: asked again by default.
    let newer = tempfile::tempdir().unwrap();
    let second = npm_install(newer.path(), b"#!/bin/sh\necho codex-cli 0.172.0\n", RG);
    *rig.isolated.version.lock().unwrap() = Ok("codex-cli 0.172.0".into());
    let ports = ports(&rig, &keys, unsigned_floor());
    let report = probe(&rig, &ports, &second, &[]);
    refused_with(&report, CONFIRMATION_REQUIRED, "confirm_unsigned_runtime");
    assert!(
        only(&report)
            .message
            .as_deref()
            .unwrap()
            .contains("--unverified-updates auto"),
        "{report:?}"
    );

    // The user opts into automatic acceptance for this runtime.
    write_update_policy(
        rig.state.filesystem(),
        "openai.codex",
        UpdatePolicy::AcceptAutomatically,
    )
    .unwrap();
    let report = probe(&rig, &ports, &second, &[]);
    let result = only(&report);
    assert!(result.probed, "{report:?}");
    assert_eq!(result.admission, Some("user_confirmed"));
    assert!(
        report
            .notices
            .iter()
            .any(|line| line.contains("allowed unverified updates")
                && line.contains("未驗證")
                && !line.contains(ACCEPTED_UNVERIFIED_UPDATE)),
        "the accepted update is labelled unverified, in one line: {report:?}"
    );

    // The setting never replaces the first confirmation on a new data dir.
    let fresh = self::rig("codex-cli 0.172.0");
    write_update_policy(
        fresh.state.filesystem(),
        "openai.codex",
        UpdatePolicy::AcceptAutomatically,
    )
    .unwrap();
    let report = probe(
        &fresh,
        &self::ports(&fresh, &keys, unsigned_floor()),
        &second,
        &[],
    );
    refused_with(&report, CONFIRMATION_REQUIRED, "confirm_unsigned_runtime");
}

fn windows_ports(
    rig: &Rig,
    keys: &TestKeys,
    floor: ListDocument,
) -> crate::app_entry::host_probe::AdmissionPorts {
    let mut list = list_inputs(floor, keys, rig.fetch.clone());
    list.os = "windows";
    crate::app_entry::host_probe::AdmissionPorts {
        expected_version: None,
        isolated: rig.isolated.clone(),
        list,
        registry: Vec::new(),
        manifests: None,
        data_dir_identity: rig.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: true,
    }
}

fn admit_entry(
    rig: &Rig,
    ports: &crate::app_entry::host_probe::AdmissionPorts,
    binary: &Path,
) -> Result<HostProbeReport, wefton_foundation::core_error::WeftonError> {
    let argv = vec![
        "--runtime".to_string(),
        "openai.codex".to_string(),
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    crate::app_entry::host_probe::run_admission_entry(
        &argv,
        ports,
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .map(|(report, _)| report)
}

/// End to end through the setup admission entry on Linux: the vendor-signed
/// release is admitted, marked ready, and resolves for launch.
#[test]
fn e2e_linux_setup_admits_a_vendor_signed_codex() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &keys,
        REGISTRY_174,
        TARBALL_174,
        "0.174.0-linux-x64",
        PACKAGE_ROOT,
        &files,
    );
    let mut ports = windows_ports(&rig, &keys, policy_floor());
    ports.list.os = "linux";
    ports.windows_rules = false;
    let report = admit_entry(&rig, &ports, &install.path().join("bin/codex")).unwrap();
    let result = only(&report);
    assert!(result.probed && result.ready, "{report:?}");
    let resolved = crate::app_entry::runtime_launch::resolve_admitted(
        rig.state.as_ref(),
        &ports.data_dir_identity,
        &ports.list,
        "openai.codex",
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .expect("the admitted runtime resolves for launch");
    assert_eq!(resolved.version, "0.174.0");
    assert_eq!(
        resolved.admission,
        wefton_contracts::runtime_list::resolve::AdmissionKind::LocalVerified
    );
    assert!(
        resolved.egress_hosts.is_empty(),
        "Linux egress is not relayed"
    );
}

/// End to end through the Windows setup admission entry with no list file:
/// the vendor-signed release is admitted from the compiled policy, and the
/// relay hosts of the reviewed policy reach the egress reference.
#[test]
fn e2e_windows_setup_admits_a_vendor_signed_codex_with_reviewed_relay_hosts() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = windows_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &keys,
        WIN_REGISTRY_174,
        WIN_TARBALL_174,
        "0.174.0-win32-x64",
        WIN_ROOT,
        &files,
    );
    let ports = windows_ports(&rig, &keys, policy_floor());
    let report = admit_entry(&rig, &ports, &install.path().join("bin/codex.exe")).unwrap();
    let result = only(&report);
    assert!(result.probed && result.ready, "{report:?}");
    assert_eq!(result.admission, Some("local_verified"));
    let resolved = crate::app_entry::runtime_launch::resolve_admitted(
        rig.state.as_ref(),
        &ports.data_dir_identity,
        &ports.list,
        "openai.codex",
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .expect("the admitted runtime resolves for launch");
    assert_eq!(
        resolved.egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
    assert!(
        wefton_isolation_backends::win_egress::signed_endpoint_reference(&resolved)
            .unwrap()
            .is_some()
    );
}

/// Re-running setup after pre_verify verified the real package heals an
/// unverifiable kept record: the stored record carries the verified
/// registry signature and resolves with the reviewed relay hosts again.
#[test]
fn e2e_setup_heals_an_unverifiable_kept_record_with_verified_evidence() {
    use wefton_contracts::runtime_list::admissions::{
        AdmittedHelper, LocalAdmission, LocalKind, VendorEvidence,
    };
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = windows_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        &keys,
        WIN_REGISTRY_174,
        WIN_TARBALL_174,
        "0.174.0-win32-x64",
        WIN_ROOT,
        &files,
    );
    // The kept record names the same bytes but predates stored signatures,
    // so it resolves for launch yet yields no verified endpoints.
    let kept = LocalAdmission {
        runtime_id: "openai.codex".into(),
        version: "0.174.0".into(),
        os: "windows".into(),
        arch: "x86_64".into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: sha(EXE_174),
        helpers: vec![
            AdmittedHelper {
                name: "codex-code-mode-host".into(),
                relpath: "bin/codex-code-mode-host.exe".into(),
                sha256: sha(HOST),
            },
            AdmittedHelper {
                name: "rg".into(),
                relpath: "codex-path/rg.exe".into(),
                sha256: sha(RG),
            },
        ],
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "sha256:kept".into(),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: "0.174.0-win32-x64".into(),
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: String::new(),
        }),
        data_dir_identity: rig.root.path().to_string_lossy().into_owned(),
        machine_id: Some("test-machine".into()),
        actor: "human:op".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-12-20T00:00:00Z".into(),
    };
    assert!(
        !wefton_contracts::runtime_list::resolve::vendor_evidence_verifiable(
            &kept,
            &keys.npm_keys()
        )
    );
    wefton_plugins::registry::n01_runtime_list_store::record_admission(
        rig.state.filesystem(),
        kept,
    )
    .unwrap();
    let ports = windows_ports(&rig, &keys, policy_floor());
    let report = admit_entry(&rig, &ports, &install.path().join("bin/codex.exe")).unwrap();
    let result = only(&report);
    assert!(result.probed && result.ready, "{report:?}");
    let records = records(&rig);
    assert_eq!(records.len(), 1, "the kept record is replaced: {records:?}");
    let evidence = records[0].vendor_evidence.as_ref().unwrap();
    assert_ne!(evidence.integrity, "sha512-fixture");
    assert!(
        wefton_contracts::runtime_list::resolve::vendor_evidence_verifiable(
            &records[0],
            &keys.npm_keys()
        )
    );
    let resolved = crate::app_entry::runtime_launch::resolve_admitted(
        rig.state.as_ref(),
        &ports.data_dir_identity,
        &ports.list,
        "openai.codex",
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    )
    .expect("the healed record resolves for launch");
    assert_eq!(
        resolved.egress_hosts,
        ["api.openai.com", "auth.openai.com", "chatgpt.com"]
    );
    assert!(
        wefton_isolation_backends::win_egress::signed_endpoint_reference(&resolved)
            .unwrap()
            .is_some()
    );
}

/// The same Windows entry refuses a tampered install and a checksum-only
/// runtime without evidence, and never accepts an unsigned confirmation.
#[test]
fn e2e_windows_setup_refusals_are_coded_and_bilingual() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let signed = windows_files(EXE_174, "0.174.0");
    let mut installed = signed.clone();
    installed[0].1.extend_from_slice(b"# changed\n");
    place(install.path(), &installed);
    serve(
        &rig.fetch,
        &keys,
        WIN_REGISTRY_174,
        WIN_TARBALL_174,
        "0.174.0-win32-x64",
        WIN_ROOT,
        &signed,
    );
    let ports = windows_ports(&rig, &keys, policy_floor());
    let report = admit_entry(&rig, &ports, &install.path().join("bin/codex.exe")).unwrap();
    refused_with(&report, VENDOR_EVIDENCE_FAILED, "vendor_evidence");
    bilingual(&report);
    never_ran(&rig);

    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let confirm = crate::app_entry::host_probe::run_admission_entry(
        &[
            "--runtime-binary".to_string(),
            install
                .path()
                .join("bin/codex.exe")
                .to_str()
                .unwrap()
                .into(),
            "--confirm-unsigned-runtime".to_string(),
        ],
        &ports,
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("Windows never admits on a user confirmation");
    assert_eq!(
        confirm.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "admission_confirm_unsigned_refused".into()
        ))
    );
    // One line for people, English then Chinese, no internal reason id, and
    // it says a confirmation alone gives no network on Windows.
    let (en, zh) = confirm.message.split_once(" / ").expect("bilingual");
    assert!(en.contains("network"), "{en}");
    assert!(zh.contains("網路"), "{zh}");
    assert!(
        !confirm
            .message
            .contains("admission_confirm_unsigned_refused")
    );
    assert!(!confirm.message.contains('\n'));
}

#[test]
fn p9_a_checksum_only_runtime_without_any_signed_entry_names_the_missing_evidence() {
    let rig = rig("muse 1.4.30-R1.1");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = install.path().join("muse");
    place(
        install.path(),
        &[("muse".into(), b"#!/bin/sh\necho muse\n".to_vec())],
    );
    let ports = ports(&rig, &keys, other_floor());
    let argv = vec![
        "--runtime".to_string(),
        "meta.muse".to_string(),
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let error = run_host_probe(
        &argv,
        Some(&ports),
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
    )
    .expect_err("no signed entry and no release evidence");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            RELEASE_EVIDENCE_PENDING.into()
        ))
    );
    assert!(error.message.contains("meta.muse"), "{}", error.message);
    assert!(error.message.contains("校驗碼"), "{}", error.message);
    never_ran(&rig);
}

#[test]
fn p10_the_update_setting_is_chosen_per_runtime_through_setup() {
    use wefton_plugins::registry::n01_runtime_list_store::read_update_policy;
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let mut ports = windows_ports(&rig, &keys, unsigned_floor());
    ports.list.os = "linux";
    ports.windows_rules = false;
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let argv = |extra: &[&str]| -> Vec<String> {
        let mut argv = vec![
            "--runtime".to_string(),
            "openai.codex".to_string(),
            "--runtime-binary".to_string(),
            binary.to_str().unwrap().to_string(),
        ];
        argv.extend(extra.iter().map(|word| word.to_string()));
        argv
    };
    assert_eq!(
        read_update_policy(rig.state.filesystem(), "openai.codex").unwrap(),
        UpdatePolicy::AskEachVersion,
        "asking before each new version is the default"
    );
    let (report, _) = crate::app_entry::host_probe::run_admission_entry(
        &argv(&["--confirm-unsigned-runtime", "--unverified-updates", "auto"]),
        &ports,
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    assert!(only(&report).probed, "{report:?}");
    assert_eq!(
        read_update_policy(rig.state.filesystem(), "openai.codex").unwrap(),
        UpdatePolicy::AcceptAutomatically
    );
    let error = crate::app_entry::host_probe::run_admission_entry(
        &[
            "--runtime-binary".to_string(),
            binary.to_str().unwrap().into(),
            "--unverified-updates".into(),
            "auto".into(),
        ],
        &ports,
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("the setting names one runtime");
    assert!(error.message.contains("--runtime"), "{}", error.message);
    let error = crate::app_entry::host_probe::run_admission_entry(
        &argv(&["--unverified-updates", "always"]),
        &ports,
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("only ask or auto");
    assert!(error.message.contains("ask"), "{}", error.message);
}

#[test]
fn p11_another_release_of_a_reviewed_checksum_only_runtime_names_the_missing_evidence() {
    let rig = rig("muse 1.4.30-R1.1");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = install.path().join("muse");
    place(
        install.path(),
        &[("muse".into(), b"#!/bin/sh\necho muse\n".to_vec())],
    );
    let mut ports = ports(&rig, &keys, other_floor());
    ports.registry = wefton_transports::runtime_identity::production_table()
        .entries()
        .to_vec();
    let report = probe(&rig, &ports, &binary, &["--runtime", "meta.muse"]);
    refused_with(&report, RELEASE_EVIDENCE_PENDING, "vendor_evidence");
    bilingual(&report);
    never_ran(&rig);
    // Without naming the runtime, the file is not taken for a Muse release.
    let report = probe(&rig, &ports, &binary, &[]);
    assert!(
        report
            .results
            .iter()
            .all(|result| result.reason.as_deref() != Some(RELEASE_EVIDENCE_PENDING)),
        "{report:?}"
    );
}

// ---- Verified files stay bound until they run ----

/// Serves like the fake registry; once the tarball is served (the installed
/// files are hashed by then, and nothing has run) it runs `action`. It also
/// records how many probes had run at each fetch.
struct AfterTarball {
    inner: Arc<FakeFetch>,
    isolated: Arc<ScriptedIsolated>,
    tarball: &'static str,
    action: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    probes_at_fetch: std::sync::Mutex<Vec<usize>>,
}

impl crate::app_entry::runtime_fetch::RuntimeFetchPort for AfterTarball {
    fn fetch(&self, url: &str, max: u64) -> Result<Vec<u8>, String> {
        self.probes_at_fetch
            .lock()
            .unwrap()
            .push(self.isolated.calls().len());
        let served = self.inner.fetch(url, max);
        if url == self.tarball
            && let Some(action) = self.action.lock().unwrap().take()
        {
            action();
        }
        served
    }
}

fn after_tarball(
    rig: &Rig,
    keys: &TestKeys,
    action: Option<Box<dyn FnOnce() + Send>>,
) -> (HostProbePorts, Arc<AfterTarball>) {
    let watcher = Arc::new(AfterTarball {
        inner: rig.fetch.clone(),
        isolated: rig.isolated.clone(),
        tarball: TARBALL_174,
        action: std::sync::Mutex::new(action),
        probes_at_fetch: std::sync::Mutex::new(Vec::new()),
    });
    let mut ports = ports(rig, keys, policy_floor());
    ports.list.fetch = watcher.clone();
    (ports, watcher)
}

fn served_install(rig: &Rig, keys: &TestKeys) -> tempfile::TempDir {
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    serve(
        &rig.fetch,
        keys,
        REGISTRY_174,
        TARBALL_174,
        "0.174.0-linux-x64",
        PACKAGE_ROOT,
        &files,
    );
    install
}

#[test]
fn r2_the_vendor_package_is_verified_before_any_probe_runs() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    let (ports, watcher) = after_tarball(&rig, &keys, None);
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    assert!(only(&report).probed, "{report:?}");
    let seen = watcher.probes_at_fetch.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![0, 0],
        "registry and tarball read before any probe"
    );
    assert!(
        !rig.isolated.calls().is_empty(),
        "the probes ran afterwards"
    );
}

#[test]
fn r2_a_file_changed_after_verification_is_refused_before_it_runs() {
    for target in [
        "codex-path/rg",
        "bin/codex-code-mode-host",
        "codex-resources/bwrap",
        "bin/codex",
    ] {
        let rig = rig("codex-cli 0.174.0");
        let keys = TestKeys::new();
        let install = served_install(&rig, &keys);
        let path = install.path().join(target);
        let changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = changed.clone();
        let (ports, _) = after_tarball(
            &rig,
            &keys,
            Some(Box::new(move || {
                // Windows holds the verified files open for reading only, so
                // the change itself is refused there.
                let done = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .and_then(|mut file| std::io::Write::write_all(&mut file, b"\n# swapped\n"))
                    .is_ok();
                flag.store(done, std::sync::atomic::Ordering::SeqCst);
            })),
        );
        let report = probe(
            &rig,
            &ports,
            &install.path().join("bin/codex"),
            &select_codex(),
        );
        if changed.load(std::sync::atomic::Ordering::SeqCst) {
            let result = only(&report);
            assert!(!result.probed, "{target}: {report:?}");
            let expected = if target == "bin/codex" {
                LAUNCH_UNVERIFIED
            } else {
                wefton_contracts::runtime_list::HELPER_UNVERIFIED
            };
            assert_eq!(
                result.reason.as_deref(),
                Some(expected),
                "{target}: {report:?}"
            );
            never_ran(&rig);
            assert!(records(&rig).is_empty(), "{target}");
        } else {
            assert_eq!(
                std::env::consts::OS,
                "windows",
                "{target}: only Windows refuses the change itself"
            );
        }
    }
}

#[test]
fn r2_a_file_added_after_verification_is_refused_before_it_runs() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    let planted = install.path().join("bin/planted.so");
    let (ports, _) = after_tarball(
        &rig,
        &keys,
        Some(Box::new(move || {
            std::fs::write(&planted, b"planted").unwrap()
        })),
    );
    let report = probe(
        &rig,
        &ports,
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    let result = only(&report);
    assert!(!result.probed, "{report:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some(wefton_contracts::runtime_list::HELPER_UNVERIFIED),
        "{report:?}"
    );
    never_ran(&rig);
    assert!(records(&rig).is_empty());
}

#[test]
fn r2_a_file_outside_the_signed_package_is_refused_and_runs_nothing() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    std::fs::write(install.path().join("bin/extra.dll"), b"not in the package").unwrap();
    let report = probe(
        &rig,
        &rig_ports(&rig, &keys),
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(&report, VENDOR_EVIDENCE_FAILED, "vendor_evidence");
    bilingual(&report);
    never_ran(&rig);
}

fn rig_ports(rig: &Rig, keys: &TestKeys) -> HostProbePorts {
    ports(rig, keys, policy_floor())
}

#[cfg(unix)]
#[test]
fn r2_a_link_inside_the_package_is_refused_and_runs_nothing() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    std::os::unix::fs::symlink("/bin/sh", install.path().join("bin/sh")).unwrap();
    let report = probe(
        &rig,
        &rig_ports(&rig, &keys),
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(
        &report,
        wefton_contracts::runtime_list::HELPER_UNVERIFIED,
        "bin/sh",
    );
    never_ran(&rig);
}

#[test]
fn r2_an_admitted_install_changed_later_is_refused_on_the_next_setup() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    let ports = rig_ports(&rig, &keys);
    let binary = install.path().join("bin/codex");
    let report = probe(&rig, &ports, &binary, &select_codex());
    assert_eq!(
        only(&report).admission,
        Some("local_verified"),
        "{report:?}"
    );
    assert_eq!(records(&rig).len(), 1);
    let ran = rig.isolated.calls().len();
    std::fs::write(install.path().join("codex-path/rg"), b"replaced helper").unwrap();
    let report = probe(&rig, &ports, &binary, &select_codex());
    refused_with(&report, VENDOR_EVIDENCE_FAILED, "vendor_evidence");
    assert_eq!(
        rig.isolated.calls().len(),
        ran,
        "nothing ran the second time"
    );
}

#[test]
fn r2_an_admitted_install_without_its_version_file_is_refused_before_anything_runs() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    let ports = rig_ports(&rig, &keys);
    let binary = install.path().join("bin/codex");
    let report = probe(&rig, &ports, &binary, &select_codex());
    assert_eq!(
        only(&report).admission,
        Some("local_verified"),
        "{report:?}"
    );
    let ran = rig.isolated.calls().len();
    let fetched = rig.fetch.calls().len();
    for broken in [None, Some(b"{\"name\":\"@openai/codex\"}".as_slice())] {
        let version_file = install.path().join("codex-package.json");
        match broken {
            None => std::fs::remove_file(&version_file).unwrap(),
            Some(bytes) => std::fs::write(&version_file, bytes).unwrap(),
        }
        // The admission record for this exact executable still exists.
        assert_eq!(records(&rig).len(), 1);
        let report = probe(&rig, &ports, &binary, &select_codex());
        refused_with(
            &report,
            wefton_contracts::runtime_list::VERSION_FILE_UNREADABLE,
            "codex-package.json",
        );
        bilingual(&report);
        assert!(
            only(&report)
                .message
                .as_deref()
                .unwrap()
                .contains("codex-package.json"),
            "{report:?}"
        );
        assert_eq!(rig.isolated.calls().len(), ran, "nothing ran");
        assert_eq!(rig.fetch.calls().len(), fetched, "no fallback check either");
    }
}

#[test]
fn r2_an_unbounded_vendor_archive_is_refused_and_runs_nothing() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let files = linux_files(EXE_174, "0.174.0");
    place(install.path(), &files);
    let deep = format!(
        "{PACKAGE_ROOT}/{}deep",
        "d/".repeat(crate::app_entry::runtime_evidence::MAX_PATH_DEPTH)
    );
    let mut named: Vec<(String, &[u8])> = files
        .iter()
        .map(|(relpath, bytes)| (format!("{PACKAGE_ROOT}/{relpath}"), bytes.as_slice()))
        .collect();
    named.push((deep, b"x".as_slice()));
    let borrowed: Vec<(&str, &[u8])> = named.iter().map(|(p, b)| (p.as_str(), *b)).collect();
    let tgz = tarball(&borrowed);
    rig.fetch.serve(
        REGISTRY_174,
        keys.npm_document("@openai/codex", "0.174.0-linux-x64", &tgz, TARBALL_174),
    );
    rig.fetch.serve(TARBALL_174, tgz);
    let report = probe(
        &rig,
        &rig_ports(&rig, &keys),
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    refused_with(
        &report,
        wefton_contracts::runtime_list::VENDOR_ARCHIVE_UNBOUNDED,
        "vendor_evidence",
    );
    bilingual(&report);
    never_ran(&rig);
}

// ---- Only a person turns on unverified updates ----

#[test]
fn r2_an_agent_cannot_turn_on_unverified_updates() {
    use wefton_plugins::registry::n01_runtime_list_store::read_update_policy;
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let first = npm_install(install.path(), EXE, RG);
    let mut ports = windows_ports(&rig, &keys, unsigned_floor());
    ports.list.os = "linux";
    ports.windows_rules = false;
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let run = |binary: &Path, extra: &[&str], actor: &str| {
        let mut argv = vec![
            "--runtime".to_string(),
            "openai.codex".to_string(),
            "--runtime-binary".to_string(),
            binary.to_str().unwrap().to_string(),
        ];
        argv.extend(extra.iter().map(|word| word.to_string()));
        crate::app_entry::host_probe::run_admission_entry(
            &argv,
            &ports,
            rig.state.as_ref(),
            &clock,
            Some(actor),
            None,
            None,
        )
    };
    // A person confirms the first version.
    let (report, _) = run(&first, &["--confirm-unsigned-runtime"], "human:op").unwrap();
    assert_eq!(
        only(&report).admission,
        Some("user_confirmed"),
        "{report:?}"
    );

    // An agent asks for automatic acceptance: refused, nothing written.
    // Trusting an unchecked program stays with the person, so even a
    // leader-shaped actor is refused here.
    for actor in ["agent:worker-1", "agent:leader-1"] {
        let error = run(&first, &["--unverified-updates", "auto"], actor)
            .expect_err("an agent cannot change the setting");
        assert!(
            matches!(
                error.details.get("reason"),
                Some(wefton_foundation::core_error::JsonValue::String(reason))
                    if reason == crate::app_entry::host_probe::ACTOR_REQUIRED
            ),
            "{actor}: {error:?}"
        );
        assert!(error.message.contains(" / "), "{}", error.message);
        assert!(
            error.message.chars().any(|c| (c as u32) > 0x2E80),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains("wefton setup --runtime openai.codex --runtime-binary "),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains("--unverified-updates auto --actor human:<name>"),
            "{}",
            error.message
        );
    }
    assert_eq!(
        read_update_policy(rig.state.filesystem(), "openai.codex").unwrap(),
        UpdatePolicy::AskEachVersion
    );
    assert!(
        !holds_file(rig.root.path(), "update-policies.json"),
        "no settings file was written"
    );

    // A later setup by a person still asks for the next version.
    let newer = tempfile::tempdir().unwrap();
    let second = npm_install(newer.path(), b"#!/bin/sh\necho codex-cli 0.172.0\n", RG);
    *rig.isolated.version.lock().unwrap() = Ok("codex-cli 0.172.0".into());
    let (report, _) = run(&second, &[], "human:op").unwrap();
    refused_with(&report, CONFIRMATION_REQUIRED, "confirm_unsigned_runtime");
}

fn holds_file(dir: &Path, name: &str) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                holds_file(&path, name)
            } else {
                entry.file_name() == name
            }
        })
}

// ---- The unverified label wherever the runtime is shown ----

#[test]
fn r2_a_kept_confirmation_stays_labelled_unverified() {
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let rig = rig("codex-cli 0.171.0");
    let binary = npm_install(install.path(), EXE, RG);
    let ports = ports(&rig, &keys, unsigned_floor());
    let first = probe(&rig, &ports, &binary, &["--confirm-unsigned-runtime"]);
    let again = probe(&rig, &ports, &binary, &[]);
    for report in [&first, &again] {
        let result = only(report);
        assert_eq!(result.admission, Some("user_confirmed"), "{report:?}");
        let en = result.message.as_deref().unwrap_or_default();
        assert!(en.contains("unverified"), "{report:?}");
        assert!(
            result
                .message_zh
                .as_deref()
                .unwrap_or_default()
                .contains("未驗證"),
            "{report:?}"
        );
        let row = result.json();
        assert_eq!(row["verified"], serde_json::json!(false), "{row}");
        assert_eq!(row["label"], serde_json::json!("unverified"), "{row}");
        let lines = report.stderr_lines();
        let notice = lines
            .iter()
            .find(|line| line.contains("unverified"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        assert!(
            notice.contains(" / ") && notice.contains("未驗證"),
            "{notice}"
        );
        for line in &lines {
            assert!(
                !line.contains("runtime_") && !line.contains("_unverified"),
                "no internal reason id in a line for people: {line}"
            );
        }
    }
    assert_eq!(records(&rig).len(), 1, "the kept record was reused");
}

#[test]
fn r2_a_verified_runtime_is_shown_as_verified() {
    let rig = rig("codex-cli 0.174.0");
    let keys = TestKeys::new();
    let install = served_install(&rig, &keys);
    let report = probe(
        &rig,
        &rig_ports(&rig, &keys),
        &install.path().join("bin/codex"),
        &select_codex(),
    );
    let row = only(&report).json();
    assert_eq!(
        row["admission"],
        serde_json::json!("local_verified"),
        "{row}"
    );
    assert_eq!(row["verified"], serde_json::json!(true), "{row}");
    assert_eq!(row["label"], serde_json::json!("verified"), "{row}");
    for line in report.stderr_lines() {
        assert!(!line.contains("runtime_"), "{line}");
        assert!(
            line.contains(" / "),
            "one line, English then Chinese: {line}"
        );
    }
}
