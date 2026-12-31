#[cfg(unix)]
use super::*;

#[cfg(unix)]
#[test]
fn pinned_tree_digest_matches_the_fetch_time_digest() {
    use std::os::unix::fs::PermissionsExt as _;
    let view = wefton_testkit::InView::new();
    let root = view.path().join("install-1.10.0-linux-x86_64");
    // Nested folders, exec and non-exec files, an empty folder (which the
    // digest cannot see), and the receipt the installed walk skips.
    for dir in ["pi", "pi/theme", "pi/native", "pi/emptydir"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("pi/pi"), b"binary-bytes").unwrap();
    std::fs::write(root.join("pi/package.json"), b"{}").unwrap();
    std::fs::write(root.join("pi/theme/dark.css"), b"dark").unwrap();
    std::fs::write(root.join("pi/native/mod.node"), b"native").unwrap();
    std::fs::write(root.join("fetch-receipt.json"), b"{}").unwrap();
    std::fs::set_permissions(root.join("pi/pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let budget = std::time::Duration::from_secs(60);
    let fetch_time =
        payload_digest(&root, std::time::Instant::now(), budget, true).expect("fetch-time digest");
    let pinned =
        wefton_host_state::release_tree::release_tree_digest(&root, budget).expect("pinned digest");
    assert_eq!(pinned, fetch_time);
}

#[cfg(unix)]
#[test]
fn release_subtree_verify_accepts_an_exact_copy_and_names_differences() {
    use std::os::unix::fs::PermissionsExt as _;
    let view = wefton_testkit::InView::new();
    let install = view.path().join("install-1.10.0-linux-x86_64");
    for dir in ["pi", "pi/theme"] {
        std::fs::create_dir_all(install.join(dir)).unwrap();
    }
    std::fs::write(install.join("pi/pi"), b"binary-bytes").unwrap();
    std::fs::write(install.join("pi/package.json"), b"{}").unwrap();
    std::fs::write(install.join("pi/theme/dark.css"), b"dark").unwrap();
    std::fs::set_permissions(
        install.join("pi/pi"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "1.10.0",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": "linux",
            "arch": "x86_64",
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    let copy = view.path().join("elsewhere");
    std::fs::create_dir_all(copy.join("theme")).unwrap();
    std::fs::write(copy.join("pi"), b"binary-bytes").unwrap();
    std::fs::write(copy.join("package.json"), b"{}").unwrap();
    std::fs::write(copy.join("theme/dark.css"), b"dark").unwrap();
    std::fs::set_permissions(copy.join("pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let receipt =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap();
    assert_eq!(receipt.executable, "pi/pi");
    // A changed file refuses with its path.
    std::fs::write(copy.join("pi"), b"other-bytes").unwrap();
    let error =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap_err();
    assert_eq!(error.reason, "pi_folder_file_changed");
    assert!(error.detail.contains("pi"), "{}", error.detail);
    std::fs::write(copy.join("pi"), b"binary-bytes").unwrap();
    // An extra file refuses: never the parent folder of a given path.
    std::fs::write(copy.join("evil.sh"), b"nope").unwrap();
    let error =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap_err();
    assert_eq!(error.reason, "pi_folder_extra_file");
    std::fs::remove_file(copy.join("evil.sh")).unwrap();
    // A missing file refuses.
    std::fs::remove_file(copy.join("theme/dark.css")).unwrap();
    let error =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap_err();
    assert_eq!(error.reason, "pi_folder_file_missing");
    // A symlink refuses instead of being followed.
    std::fs::write(copy.join("theme/dark.css"), b"dark").unwrap();
    std::os::unix::fs::symlink("pi", copy.join("link")).unwrap();
    let error =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap_err();
    assert_eq!(error.reason, "pi_folder_unreadable");
    std::fs::remove_file(copy.join("link")).unwrap();
    // A nested lock folder hides nothing: its files refuse the copy.
    std::fs::create_dir(copy.join("theme/.in-use")).unwrap();
    std::fs::write(copy.join("theme/.in-use/evil"), b"evil").unwrap();
    let error =
        wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget)
            .unwrap_err();
    assert_eq!(error.reason, "pi_folder_extra_file");
    assert!(error.detail.contains(".in-use"), "{}", error.detail);
}

#[cfg(unix)]
#[test]
fn release_subtree_verify_accepts_the_install_itself_when_the_executable_sits_at_root() {
    use std::os::unix::fs::PermissionsExt as _;
    let view = wefton_testkit::InView::new();
    let install = view.path().join("install-1.10.0-linux-x86_64");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("pi"), b"binary-bytes").unwrap();
    std::fs::write(install.join("package.json"), b"{}").unwrap();
    std::fs::set_permissions(install.join("pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "1.10.0",
            "sri": "sha512-test",
            "executable": "pi",
            "os": "linux",
            "arch": "x86_64",
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    // The receipt and the running session's empty lock at the root
    // never fail the install itself.
    std::fs::write(install.join(".in-use"), b"").unwrap();
    let receipt =
        wefton_host_state::release_tree::verify_release_subtree(&install, &install, "", budget)
            .unwrap();
    assert_eq!(receipt.executable, "pi");
}

#[cfg(unix)]
#[test]
fn install_lock_file_is_skipped_only_at_the_root_when_empty() {
    use std::os::unix::fs::PermissionsExt as _;
    let view = wefton_testkit::InView::new();
    let install = view.path().join("install-1.10.0-linux-x86_64");
    for dir in ["pi", "pi/theme"] {
        std::fs::create_dir_all(install.join(dir)).unwrap();
    }
    std::fs::write(install.join("pi/pi"), b"binary-bytes").unwrap();
    std::fs::write(install.join("pi/package.json"), b"{}").unwrap();
    std::fs::set_permissions(
        install.join("pi/pi"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "1.10.0",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": "linux",
            "arch": "x86_64",
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    let copy = view.path().join("elsewhere");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("pi"), b"binary-bytes").unwrap();
    std::fs::write(copy.join("package.json"), b"{}").unwrap();
    std::fs::set_permissions(copy.join("pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let verify =
        || wefton_host_state::release_tree::verify_release_subtree(&copy, &install, "pi", budget);
    verify().unwrap();
    // The running session's empty lock at the root changes nothing.
    std::fs::write(install.join(".in-use"), b"").unwrap();
    verify().unwrap();
    // A lock file with content changes the install.
    std::fs::write(install.join(".in-use"), b"held").unwrap();
    let error = verify().unwrap_err();
    assert_eq!(error.reason, "pi_folder_install_changed");
    // A folder with that name hides nothing: its files change the install.
    std::fs::remove_file(install.join(".in-use")).unwrap();
    std::fs::create_dir(install.join(".in-use")).unwrap();
    std::fs::write(install.join(".in-use/evil"), b"evil").unwrap();
    let error = verify().unwrap_err();
    assert_eq!(error.reason, "pi_folder_install_changed");
    // A nested lock file is release content too.
    std::fs::remove_dir_all(install.join(".in-use")).unwrap();
    std::fs::write(install.join("pi/.in-use"), b"").unwrap();
    let error = verify().unwrap_err();
    assert_eq!(error.reason, "pi_folder_install_changed");
    std::fs::remove_file(install.join("pi/.in-use")).unwrap();
    // A lock link refuses the walk instead of being followed.
    std::os::unix::fs::symlink("pi/pi", install.join(".in-use")).unwrap();
    let error = verify().unwrap_err();
    assert_eq!(error.reason, "pi_folder_install_unreadable");
    std::fs::remove_file(install.join(".in-use")).unwrap();
    verify().unwrap();
    // The candidate holds no lock: one at its root is an extra file.
    std::fs::write(copy.join(".in-use"), b"").unwrap();
    let error = verify().unwrap_err();
    assert_eq!(error.reason, "pi_folder_extra_file");
}
