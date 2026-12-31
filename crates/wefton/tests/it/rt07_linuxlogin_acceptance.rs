//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::path::Path;
use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
use wefton_isolation_backends::bwrap_launch::scoped_mounts;

#[test]
fn rt07_selected_login_replaces_only_its_original_path_mask() {
    let production = harness::Prod::new();
    let home = production.data_dir().join("home");
    let work = production.data_dir().join("repo");
    let codex = home.join(".codex");
    let grok = home.join(".grok");
    for path in [&work, &codex, &grok] {
        std::fs::create_dir_all(path).unwrap();
    }
    let mask = |path: &Path| MountPlanEntry {
        source: String::new(),
        target: format!("/host{}", path.display()),
        access: MountAccess::MaskDirectory,
        alias: None,
    };
    let mounts = scoped_mounts(
        &work,
        Some(wefton_isolation_backends::bwrap_launch::HostView::new(
            &[mask(&codex), mask(&grok)],
            None,
            production.data_dir(),
        )),
        Path::new("/bin/true"),
        false,
        &[&LinuxBind {
            source_identity: codex.display().to_string(),
            source: codex.clone(),
            destination: codex.clone(),
            access: LinuxMountAccess::ReadWrite,
        }],
        Path::new("/work"),
    )
    .unwrap();

    let selected = codex.to_str().unwrap();
    let other = grok.to_str().unwrap();
    assert!(
        mounts
            .windows(3)
            .any(|args| args == ["--bind", selected, selected])
    );
    assert!(
        !mounts.windows(2).any(|args| args == ["--tmpfs", selected]),
        "the selected login must replace its original-path mask"
    );
    // Nothing else of the home is there, so nothing needs a cover.
    assert!(!mounts.iter().any(|arg| arg.contains(other)), "{mounts:?}");
    assert!(mounts.windows(2).any(|args| args == ["--tmpfs", "/tmp"]));
}
