//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::Path;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::plugins::PluginService;
use wefton_foundation::core_error::JsonValue;
use wefton_plugins::registry::{self, n01_registry_file};

fn setup() -> (tempfile::TempDir, wefton_cli::compose::ServiceSet) {
    let dir = tempfile::Builder::new()
        .prefix("plugin 測試 ")
        .tempdir()
        .unwrap();
    println!("data directory: {}", dir.path().display());
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|e| panic!("compose: {}", e.cause.message));
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap();
    (dir, set)
}
fn seed(set: &wefton_cli::compose::ServiceSet, entries: &[JsonValue]) {
    let fs = set.state_inputs().unwrap().state.filesystem();
    let root = fs.bound_data_root().unwrap();
    let pin = fs.checked_path(&root, false).unwrap();
    let boundary = fs
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: root,
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    boundary.create_directory(Path::new("runtimes")).unwrap();
    let boundary = n01_registry_file::open_data_registry(fs).unwrap();
    let mut dest = boundary
        .new_child_destination(Path::new("registry.json"))
        .unwrap();
    n01_registry_file::save(
        boundary.as_ref(),
        dest.as_mut(),
        Path::new("stage"),
        entries,
    )
    .unwrap();
}
fn entry(id: &str) -> JsonValue {
    JsonValue::Object(std::collections::BTreeMap::from([
        ("id".into(), JsonValue::String(id.into())),
        ("state".into(), JsonValue::String("READY".into())),
    ]))
}
#[test]
fn todo_plugins_a_scan_depth() {
    assert_eq!(registry::max_scan_depth(), 4);
}
#[test]
fn todo_plugins_a_tree_files() {
    assert_eq!(registry::max_tree_files(), 500);
}
#[test]
fn todo_plugins_a_tree_bytes() {
    assert_eq!(registry::max_tree_bytes(), 5242880);
}
#[test]
fn todo_plugins_a_get_list() {
    let (dir, set) = setup();
    seed(&set, &[entry("one"), entry("two")]);
    let bytes = std::fs::read(dir.path().join("runtimes/registry.json")).unwrap();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let list = registry.manifest_inventory().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].manifest, entry("one"));
    assert_eq!(list[1].manifest, entry("two"));
    assert_eq!(registry.approve("two").unwrap(), list[1].clone());
    let unknown = registry.approve("unknown").unwrap_err();
    assert_eq!(
        unknown.code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    assert_eq!(
        unknown.details.get("reason"),
        Some(&JsonValue::String("plugin_not_found".into()))
    );
    assert_eq!(
        bytes,
        std::fs::read(dir.path().join("runtimes/registry.json")).unwrap()
    );
}
#[test]
fn todo_plugins_a_empty_registry() {
    let (_dir, set) = setup();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    assert!(registry.manifest_inventory().unwrap().is_empty());
    assert_eq!(
        registry.approve("unknown").unwrap_err().code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    let (_dir2, set2) = setup();
    let fs = set2.state_inputs().unwrap().state.filesystem();
    let root = fs.bound_data_root().unwrap();
    let pin = fs.checked_path(&root, false).unwrap();
    let boundary = fs
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: root,
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    boundary.create_directory(Path::new("runtimes")).unwrap();
    let registry2 = registry::plugin_registry(set2.state_inputs().unwrap().state.clone());
    assert!(registry2.manifest_inventory().unwrap().is_empty());
    assert_eq!(
        registry2.approve("unknown").unwrap_err().code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
}
#[test]
fn todo_plugins_a_corrupt_registry() {
    let (dir, set) = setup();
    seed(&set, &[JsonValue::Null]);
    let bytes = std::fs::read(dir.path().join("runtimes/registry.json")).unwrap();
    let fs = set.state_inputs().unwrap().state.filesystem();
    let expected = n01_registry_file::inventory(fs).unwrap_err();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let a = registry.manifest_inventory().unwrap_err();
    let b = registry.approve("x").unwrap_err();
    assert_eq!(
        (a.code, a.message, a.details),
        (
            expected.code,
            expected.message.clone(),
            expected.details.clone()
        )
    );
    assert_eq!(
        (b.code, b.message, b.details),
        (expected.code, expected.message, expected.details)
    );
    assert_eq!(
        bytes,
        std::fs::read(dir.path().join("runtimes/registry.json")).unwrap()
    );
}
#[test]
fn todo_plugins_a_state_dir() {
    let (dir, set) = setup();
    seed(&set, &[entry("one")]);
    let bytes = std::fs::read(dir.path().join("runtimes/registry.json")).unwrap();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let path = registry::state_dir(&registry, "one").unwrap();
    assert_eq!(path, dir.path().join("plugin-state/one"));
    assert!(path.is_dir());
    assert_eq!(
        bytes,
        std::fs::read(dir.path().join("runtimes/registry.json")).unwrap()
    );
}
#[test]
fn todo_plugins_a_state_dir_unknown() {
    let (dir, set) = setup();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let error = registry::state_dir(&registry, "unknown").unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("plugin_not_found".into()))
    );
    assert!(!dir.path().join("plugin-state").exists());
}
#[test]
fn todo_plugins_a_state_dir_read_failed() {
    let (dir, set) = setup();
    seed(&set, &[JsonValue::Null]);
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let expected =
        n01_registry_file::inventory(set.state_inputs().unwrap().state.filesystem()).unwrap_err();
    let error = registry::state_dir(&registry, "one").unwrap_err();
    assert_eq!(
        (error.code, error.message, error.details),
        (expected.code, expected.message, expected.details)
    );
    assert!(!dir.path().join("plugin-state").exists());
}
#[test]
fn todo_plugins_a_state_dir_unknown_holder() {
    use std::os::unix::fs::symlink;
    let (dir, set) = setup();
    seed(&set, &[entry("one")]);
    std::fs::create_dir(dir.path().join("plugin-state")).unwrap();
    let target = dir.path().join("sentinel");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("kept"), b"sentinel").unwrap();
    let bytes = std::fs::read(dir.path().join("runtimes/registry.json")).unwrap();
    symlink(&target, dir.path().join("plugin-state/one")).unwrap();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    assert!(registry::state_dir(&registry, "one").is_err());
    assert!(dir.path().join("plugin-state/one").is_symlink());
    assert!(target.is_dir());
    assert_eq!(std::fs::read(target.join("kept")).unwrap(), b"sentinel");
    assert_eq!(
        bytes,
        std::fs::read(dir.path().join("runtimes/registry.json")).unwrap()
    );
}
#[test]
fn todo_plugins_a_state_dir_existing() {
    let (dir, set) = setup();
    seed(&set, &[entry("one")]);
    let fs = set.state_inputs().unwrap().state.filesystem();
    let root = fs.bound_data_root().unwrap();
    let pin = fs.checked_path(&root, false).unwrap();
    let boundary = fs
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: root,
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    boundary
        .create_directory(Path::new("plugin-state"))
        .unwrap();
    boundary
        .create_directory(Path::new("plugin-state/one"))
        .unwrap();
    boundary
        .create_file(Path::new("plugin-state/one/sentinel"), b"kept", 0o600)
        .unwrap();
    let registry = registry::plugin_registry(set.state_inputs().unwrap().state.clone());
    let one = registry::state_dir(&registry, "one").unwrap();
    let two = registry::state_dir(&registry, "one").unwrap();
    assert_eq!(one, two);
    assert_eq!(
        std::fs::read(dir.path().join("plugin-state/one/sentinel")).unwrap(),
        b"kept"
    );
}
#[test]
fn todo_plugins_a_effective_readiness() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_contracts::proto_vocab::PluginState as S;
    use wefton_plugins::plugins_probe::{self, CapabilityReport, ReportPlatform, ReportStatus};
    let now = UNIX_EPOCH + Duration::from_secs(100);
    let mut report = CapabilityReport {
        status: ReportStatus::Ready,
        runtime_version: "x".into(),
        protocol_version: None,
        platform: ReportPlatform {
            os: "linux".into(),
            arch: "x".into(),
        },
        auth_principal: None,
        model_id: None,
        tested_at: now,
        expires_at: now + Duration::from_secs(1),
        features: Default::default(),
        evidence: vec![],
    };
    for status in [
        ReportStatus::Ready,
        ReportStatus::Incompatible,
        ReportStatus::Unverified,
    ] {
        report.status = status;
        let result = plugins_probe::effective_readiness(Some(S::Ready), Some(&report), now);
        assert!(result.effective_ready);
        assert_eq!(result.expiry_reason, None);
        assert_eq!(result.checked_at, Some(now));
        assert_eq!(result.expires_at, Some(report.expires_at));
    }
    for state in [
        S::Discovered,
        S::TrustReview,
        S::Installed,
        S::Unconfigured,
        S::AuthRequired,
        S::Probed,
        S::Draining,
        S::Disabled,
        S::Removed,
        S::Incompatible,
        S::Quarantined,
        S::Updating,
        S::Failed,
        S::UnsupportedOs,
    ] {
        let result = plugins_probe::effective_readiness(Some(state.clone()), Some(&report), now);
        assert!(!result.effective_ready);
        assert_eq!(
            result.expiry_reason,
            Some(format!(
                "installed state is {}",
                wefton_plugins::n01_ready_gate::state_name(&state)
            ))
        );
        assert_eq!(result.checked_at, Some(now));
        assert_eq!(result.expires_at, Some(report.expires_at));
    }
    let missing = plugins_probe::effective_readiness(None, Some(&report), now);
    assert_eq!(
        missing.expiry_reason.as_deref(),
        Some("installed state is missing")
    );
    assert_eq!(missing.checked_at, Some(now));
    assert_eq!(missing.expires_at, Some(report.expires_at));
    assert_eq!(
        plugins_probe::effective_readiness(None, None, now)
            .expiry_reason
            .as_deref(),
        Some("installed state is missing")
    );
    assert_eq!(
        plugins_probe::effective_readiness(Some(S::Failed), None, now)
            .expiry_reason
            .as_deref(),
        Some("installed state is FAILED")
    );
    assert_eq!(
        plugins_probe::effective_readiness(Some(S::Ready), None, now)
            .expiry_reason
            .as_deref(),
        Some("no capability report")
    );
    for expiry in [now - Duration::from_secs(1), now] {
        report.expires_at = expiry;
        let result = plugins_probe::effective_readiness(Some(S::Ready), Some(&report), now);
        assert!(!result.effective_ready);
        assert_eq!(
            result.expiry_reason.as_deref(),
            Some("capability report expired")
        );
    }
}
