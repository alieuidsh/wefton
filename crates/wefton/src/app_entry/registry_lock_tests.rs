use std::path::Path;
use std::time::Duration;

use super::tests::{FakeProbe, SCRIPT_HASH, harness, identity, registry_file, run};
use wefton_foundation::core_error::JsonValue;
use wefton_plugins::registry::n01_registry_file::{
    replace_registry, restore_entry, snapshot_entries,
};
use wefton_state_ports::store::default_lock_options;

#[test]
fn admission_writes_the_registry_only_under_its_lock() {
    let h = harness();
    replace_registry(h.state.filesystem(), &[]).unwrap();
    let held = h
        .state
        .store()
        .acquire_file_lock(Path::new("runtimes/registry.lock"), &default_lock_options())
        .unwrap();
    let before = std::fs::read(registry_file(&h)).unwrap();
    let binary = h.binary.to_str().unwrap().to_owned();
    std::thread::scope(|scope| {
        let admission = scope.spawn(|| {
            run(
                &h,
                FakeProbe::good(),
                vec![identity(SCRIPT_HASH)],
                &["--runtime-binary", &binary],
            )
        });
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(std::fs::read(registry_file(&h)).unwrap(), before);
        held.release().unwrap();
        let (_, out) = admission.join().unwrap();
        assert!(out.contains("\"ready\":true"), "{out}");
    });
    assert_ne!(std::fs::read(registry_file(&h)).unwrap(), before);
}

fn row(id: &str, state: &str) -> JsonValue {
    JsonValue::Object(
        [
            ("id".to_string(), JsonValue::String(id.into())),
            ("state".to_string(), JsonValue::String(state.into())),
        ]
        .into(),
    )
}

#[test]
fn a_rollback_takes_back_only_its_own_runtime() {
    let h = harness();
    let fs = h.state.filesystem();
    let snapshot = vec![row("one.cli", "PROBED")];
    replace_registry(fs, &[row("one.cli", "READY"), row("two.cli", "READY")]).unwrap();

    restore_entry(fs, &snapshot, "one.cli").unwrap();
    assert_eq!(
        snapshot_entries(fs).unwrap(),
        vec![row("two.cli", "READY"), row("one.cli", "PROBED")]
    );

    restore_entry(fs, &[], "one.cli").unwrap();
    assert_eq!(snapshot_entries(fs).unwrap(), vec![row("two.cli", "READY")]);
}
