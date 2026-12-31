use std::{fs, path::Path, time::Duration};

fn run_setup_actions(root: &Path, data: &Path) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root)
        .args(["setup", "--operation", "actions"]);
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton setup --operation actions: {error}"))
}

const STALE_PODMAN: &str = r#"{"kind":"container","runtime":"podman","executable":"/usr/bin/podman","image":"name:tag","network":"none"}"#;

fn check_setup_actions(case: &str, sandbox: Option<&str>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    fs::create_dir(root.join("home")).unwrap();
    if let Some(selection) = sandbox {
        fs::write(data.join("sandbox.json"), selection).unwrap();
    }
    assert!(
        !data.join("sandbox.json").exists() || sandbox.is_some(),
        "{case}: the data directory must start without a bubblewrap selection"
    );
    let output = run_setup_actions(&root, &data);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{case}: setup --operation actions failed: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn setup_actions_succeeds_on_a_fresh_data_directory_without_sandbox_json() {
    check_setup_actions("fresh", None);
}

#[test]
fn setup_actions_succeeds_with_a_stale_podman_selection() {
    check_setup_actions("stale-podman", Some(STALE_PODMAN));
}
