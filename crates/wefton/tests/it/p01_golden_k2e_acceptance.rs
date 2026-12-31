//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use wefton_feature_ports::commands::CommandRegistry;

const VERSION_WAIT: std::time::Duration = std::time::Duration::from_secs(35);

#[test]
fn installed_registry_registers_seam_owned_groups() {
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: std::path::PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers =
        wefton::installed_command_handlers(wefton::wait_command::run, wefton::message_command::run);
    let registry = wefton_cli::compose::installed_command_registry(
        context,
        wefton::wait_command::run,
        &handlers,
    )
    .unwrap();
    let mut groups: Vec<String> = registry
        .commands()
        .iter()
        .map(|spec| {
            spec.group
                .split_whitespace()
                .next()
                .unwrap_or(spec.group.as_str())
                .to_owned()
        })
        .collect();
    groups.sort();
    for expected in ["version", "backup", "task"] {
        assert!(
            groups.contains(&expected.to_owned()),
            "installed registry keeps seam-owned group {expected:?}: {groups:?}"
        );
    }
}

#[test]
fn installed_binary_serves_version_through_registry() {
    let temp = tempfile::Builder::new()
        .prefix("wefton p01 golden k2e ")
        .tempdir()
        .expect("acceptance temp dir");
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    let mut command = harness::mcp_cmd::isolated_command(&root, &data);
    command.args(["version", "--json"]);
    let output =
        harness::ext::run_command_timeout(&mut command, VERSION_WAIT).unwrap_or_else(|timed_out| {
            panic!("installed version --json did not finish within {VERSION_WAIT:?}: {timed_out}")
        });
    assert!(
        output.status.success(),
        "installed version group succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("installed CLI output is UTF-8");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("version prints JSON");
    assert!(
        value.get("version").is_some(),
        "installed registry version group carries version: {value}"
    );
}
