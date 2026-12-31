//! ACCEPTANCE:
use std::sync::Arc;
use wefton_sessions::session_command::research_report::save_research_report;

#[test]
fn research_report_saves_under_canonicalized_temp_root() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let root = tempfile::Builder::new()
        .prefix("winfix research ")
        .tempdir_in(&base)
        .unwrap();
    let plain = tempfile::tempdir().unwrap();
    let plain_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(plain.path()).unwrap();
    assert!(
        save_research_report(
            &plain_fs,
            plain.path(),
            "researcher",
            "p1",
            "t0",
            "plain root report",
        )
        .unwrap()
        .is_some()
    );
    let fs: Arc<dyn wefton_state_ports::filesystem::FilesystemPort> =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "Findings\nTASK_REPORT t1: COMPLETE";
    let path = save_research_report(fs.as_ref(), root.path(), "researcher", "p1", "t1", reply)
        .unwrap()
        .unwrap();
    assert!(
        path.starts_with(root.path()),
        "saved report lives under the data root: {}",
        path.display()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), reply);
}
