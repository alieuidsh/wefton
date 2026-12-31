//! The review-trust folder arrives owner-only.

#![cfg(target_os = "linux")]

#[test]
fn review_trust_folder_is_owner_only() {
    let root = std::env::temp_dir().join(format!(
        "wefton-diskfull-trust-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let worker = root.join("worker");
    std::fs::create_dir_all(&worker).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "-qm",
            "init",
            "--allow-empty",
        ],
    ] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&worker)
            .args(&args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
    }
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).expect("host fs");
    let _repo =
        wefton_review::review_repo::ScopedReviewRepo::create(&fs, &data, &worker).expect("trust");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::symlink_metadata(data.join("review-trust"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "review-trust/");
    }
    drop(_repo);
    let _ = std::fs::remove_dir_all(&root);
}
