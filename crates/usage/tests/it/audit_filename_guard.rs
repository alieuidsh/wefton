#[test]
fn production_audit_paths_do_not_hardcode_legacy_filename() {
    let sources = [
        include_str!("../../src/pool_sources.rs"),
        include_str!("../../../storage/src/st_backup.rs"),
        include_str!("../../../storage/src/st_audit_log.rs"),
        include_str!("../../../storage/src/st_audit_history.rs"),
        include_str!("../../../isolation-rules/src/launch_plan.rs"),
        include_str!("../../../isolation-rules/src/mount_plan.rs"),
        include_str!("../../../storage/src/st_backup/create_snapshot.rs"),
        include_str!("../../../wefton/src/app_entry/state_inputs.rs"),
        include_str!("../../../wefton/src/app_entry/n01_checks.rs"),
        include_str!("../../../wefton/src/app_entry/startup_probe.rs"),
    ];
    for source in sources {
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(!production.contains("\"audit.jsonl\""));
    }
}
