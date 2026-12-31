//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::Duration;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn help_text() -> String {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", root.join("data"))
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root)
        .args(["--help"]);
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton --help: {error}"));
    assert_eq!(
        output.status.code(),
        Some(0),
        "wefton --help failed: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn install_docs_acceptance_commands_match_registry() {
    let root = workspace_root();
    let text = std::fs::read_to_string(root.join("INSTALL_FOR_AGENTS.md"))
        .expect("read INSTALL_FOR_AGENTS.md");
    let help = help_text();
    for probe in ["setup", "status", "project limits show"] {
        assert!(
            help.contains(probe),
            "wefton --help names no {probe} command:\n{help}"
        );
    }
    assert!(
        !text.contains("coming in this release"),
        "INSTALL_FOR_AGENTS.md still promises commands as 'coming in this release'"
    );
    let en = std::fs::read_to_string(root.join("docs/windows.md")).expect("read docs/windows.md");
    assert!(
        !en.contains("AppContainer on Windows builds without MXC"),
        "docs/windows.md still calls AppContainer the no-MXC fallback"
    );
    assert!(
        en.contains("restricted token") && en.contains("MXC ProcessContainer is optional"),
        "docs/windows.md must name the restricted-token base with MXC optional"
    );
    let zh = std::fs::read_to_string(root.join("docs/windows.zh-TW.md"))
        .expect("read docs/windows.zh-TW.md");
    assert!(
        !zh.contains("沒有 MXC 的 Windows 版本改用 AppContainer"),
        "docs/windows.zh-TW.md still calls AppContainer the no-MXC fallback"
    );
}
