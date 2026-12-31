//! ACCEPTANCE:
use wefton::win_check::status_check;
use wefton_feature_ports::commands::GlobalContext;

fn context(data_dir: std::path::PathBuf) -> GlobalContext {
    GlobalContext {
        data_dir,
        data_source: "acceptance".to_string(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.to_string(),
    }
}

fn report(data_dir: std::path::PathBuf) -> serde_json::Value {
    let mut out = Vec::new();
    status_check(&["status".to_string()], &context(data_dir), &mut out)
        .expect("status probe reports");
    serde_json::from_slice(&out).expect("status probe output is JSON")
}

#[test]
fn winfix_misc_status_reports_version_and_data_dir_state() {
    let scratch = tempfile::tempdir().unwrap();
    let missing = scratch.path().join("missing");
    assert!(!missing.is_dir());
    let absent = report(missing);
    assert_eq!(absent["version"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(absent["data_dir_missing"], true);
    assert!(absent.get("backend").is_none());

    let present = report(scratch.path().to_path_buf());
    assert_eq!(present["version"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(present.get("data_dir_missing").is_none());
    assert!(present["projects"].is_number());
    assert!(present["retention"].is_object());
    assert!(present.get("backend").is_none());
}
