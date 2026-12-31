#![cfg(target_os = "linux")]
#[path = "../../src/app_entry/host_resource_provider.rs"]
mod host_resource_provider;
#[test]
fn dispatcher_composition_host_resources_known() {
    let dir = tempfile::tempdir().unwrap();
    let provider = host_resource_provider::provider(dir.path().to_path_buf());
    let snapshot = provider();
    for label in ["cpu ", "load ", "ram ", "disk "] {
        assert!(snapshot.contains(label), "{snapshot}");
    }
    assert!(!snapshot.contains("unknown"), "{snapshot}");
}
