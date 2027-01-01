use super::*;
use wefton_state_ports::mod_store::{PackEntry, PackEntryKind};

const FILES: [&str; 3] = ["mod.toml", "roles/worker.md", "details/shared.md"];

fn file_list() -> Vec<String> {
    FILES.iter().map(|name| name.to_string()).collect()
}

fn sample_files() -> Vec<(String, Vec<u8>)> {
    FILES
        .iter()
        .map(|name| (name.to_string(), format!("style for {name}\n").into_bytes()))
        .collect()
}

fn digest_of(files: &[(String, Vec<u8>)]) -> String {
    pack_digest(
        files
            .iter()
            .map(|(rel, bytes)| (rel.as_str(), bytes.as_slice())),
    )
}

fn write_source(dir: &Path) {
    for (rel, bytes) in sample_files() {
        let path = dir.join(&rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("no reason: {other:?} {}", error.message),
    }
}

fn now() -> std::time::SystemTime {
    std::time::SystemTime::now()
}

#[cfg(target_os = "linux")]
#[test]
fn sweep_without_a_cutoff_keeps_files_and_whole_folders() {
    let temp = tempfile::tempdir().unwrap();
    let branch = temp.path().join("tmp");
    std::fs::create_dir_all(branch.join("run")).unwrap();
    std::fs::write(branch.join("file"), b"a").unwrap();
    std::fs::write(branch.join("run/child"), b"b").unwrap();
    let root = wefton_foundation::retention_dir::RetentionDir::open(temp.path()).unwrap();
    let rules = SweepRules {
        allow: &|_, _| true,
        older_than: None,
        live: &|_| false,
    };
    for dry_run in [true, false] {
        let counts = sweep_pinned(&root, &["tmp"], &rules, dry_run);
        assert_eq!((counts.removed, counts.kept, counts.failed), (0, 2, 0));
        assert!(branch.join("file").is_file());
        assert!(branch.join("run/child").is_file());
    }
}

#[test]
fn read_pack_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(pack.files.len(), FILES.len());
    for (rel, bytes) in sample_files() {
        assert_eq!(
            pack.files.get(&rel),
            Some(&PackEntry::regular(bytes)),
            "{rel}"
        );
    }
}

#[test]
fn read_pack_missing_folder_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let error = FileModStore
        .read_pack(&temp.path().join("nope"), &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_folder_missing");
    assert!(error.message.contains(" / "), "{}", error.message);
}

#[test]
fn read_pack_folder_link_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    write_source(&real);
    let link = temp.path().join("link");
    crate::link_fixture::security_redirect(&real, &link).unwrap();
    let error = FileModStore
        .read_pack(&link, &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_folder_is_link");
}

#[test]
fn read_pack_folder_file_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let error = FileModStore
        .read_pack(&file, &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_folder_not_dir");
}

#[test]
fn read_pack_missing_entry_has_missing_kind() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    std::fs::remove_file(source.join("roles/worker.md")).unwrap();
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(
        pack.files.get("roles/worker.md").map(|entry| entry.kind),
        Some(PackEntryKind::Missing)
    );
    assert_eq!(
        pack.files.get("mod.toml").map(|entry| entry.kind),
        Some(PackEntryKind::Regular)
    );
}

#[test]
fn read_pack_link_entry_has_symlink_kind() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let target = source.join("roles/worker.md");
    std::fs::remove_file(&target).unwrap();
    #[cfg(unix)]
    let original = source.join("roles/worker.md");
    #[cfg(windows)]
    let original = source.join("mod.toml");
    let linked = crate::link_fixture::fixture_link(
        original,
        &target,
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .map(drop);
    // Without the privilege for file links, Windows has nothing to read here.
    if !crate::link_fixture::file_link_created(linked, &target) {
        return;
    }
    // Point the link at missing content on unix so following it would fail:
    // the kind must still be Symlink from the pre-check, never an error.
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    let entry = &pack.files["roles/worker.md"];
    assert_eq!(entry.kind, PackEntryKind::Symlink);
    assert!(entry.bytes.is_empty());
}

#[test]
fn read_pack_directory_entry_has_other_kind() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let path = source.join("roles/worker.md");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(
        pack.files.get("roles/worker.md").map(|entry| entry.kind),
        Some(PackEntryKind::Other)
    );
}

#[cfg(unix)]
#[test]
fn read_pack_socket_entry_has_other_kind_without_blocking() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let path = source.join("roles/worker.md");
    std::fs::remove_file(&path).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(
        pack.files.get("roles/worker.md").map(|entry| entry.kind),
        Some(PackEntryKind::Other)
    );
}

#[test]
fn read_pack_oversized_entry_has_too_large_kind() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    std::fs::write(source.join("roles/worker.md"), vec![b'x'; 100]).unwrap();
    let pack = FileModStore.read_pack(&source, &file_list(), 64).unwrap();
    assert_eq!(
        pack.files.get("roles/worker.md").map(|entry| entry.kind),
        Some(PackEntryKind::TooLarge { size: 100 })
    );
    assert_eq!(
        pack.files.get("mod.toml").map(|entry| entry.kind),
        Some(PackEntryKind::Regular),
        "a bounded file still reads fully"
    );
}

#[test]
fn read_pack_unreadable_entry_has_unreadable_kind() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let path = source.join("roles/worker.md");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0)).unwrap();
        if std::fs::File::open(&path).is_ok() {
            // A privileged runner still opens permission-less files; nothing to prove here.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            eprintln!("SKIP: privileged user bypasses file permissions");
            return;
        }
    }
    // Read-only files still open on Windows, so the Unreadable kind is
    // unreachable here and there is nothing to prove on that platform.
    #[cfg(windows)]
    let _ = path;
    #[cfg(unix)]
    {
        let pack = FileModStore
            .read_pack(&source, &file_list(), 64 * 1024)
            .unwrap();
        assert_eq!(
            pack.files.get("roles/worker.md").map(|entry| entry.kind),
            Some(PackEntryKind::Unreadable)
        );
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn put_then_get_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert!(target.is_dir());
    let pack = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    for (rel, bytes) in &files {
        assert_eq!(
            pack.files.get(rel),
            Some(&PackEntry::regular(bytes.clone())),
            "{rel}"
        );
    }
}

#[test]
fn put_is_noop_when_matching() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let first = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    let marker = first.join("roles/worker.md");
    let before = std::fs::metadata(&marker).unwrap().modified().unwrap();
    let second = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        std::fs::metadata(&marker).unwrap().modified().unwrap(),
        before,
        "a matching copy is left alone"
    );
}

#[test]
fn put_replaces_a_mismatching_target() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    std::fs::write(target.join("roles/worker.md"), "tampered\n").unwrap();
    let again = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert_eq!(target, again);
    let pack = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(
        pack.files
            .get("roles/worker.md")
            .map(|entry| entry.bytes.clone()),
        files
            .iter()
            .find(|(rel, _)| rel == "roles/worker.md")
            .map(|(_, bytes)| bytes.clone())
    );
}

#[test]
fn source_may_vanish_after_install() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    let files: Vec<(String, Vec<u8>)> = file_list()
        .into_iter()
        .map(|rel| {
            let bytes = pack.files.get(&rel).unwrap().bytes.clone();
            (rel, bytes)
        })
        .collect();
    let digest = digest_of(&files);
    FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    std::fs::remove_dir_all(source).unwrap();
    let back = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(back.files.len(), FILES.len());
}

#[test]
fn get_missing_copy_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let error = FileModStore
        .installed_get(temp.path(), &"0".repeat(64), &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_copy_missing");
}

#[test]
fn malformed_digest_is_refused_before_any_path() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    for digest in ["..", "../x", &"g".repeat(64), &"A".repeat(64), "short"] {
        let error = FileModStore
            .installed_put(temp.path(), digest, &files, now(), std::process::id())
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_digest_invalid", "{digest}");
        let error = FileModStore
            .installed_get(temp.path(), digest, &file_list(), 64 * 1024)
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_digest_invalid", "{digest}");
        let error = FileModStore
            .installed_remove(temp.path(), digest)
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_digest_invalid", "{digest}");
    }
    assert!(
        !temp.path().join("mods").exists(),
        "no store path is touched for a malformed digest"
    );
}

#[test]
fn list_skips_staging_and_junk() {
    let temp = tempfile::tempdir().unwrap();
    assert!(FileModStore.installed_list(temp.path()).unwrap().is_empty());
    let files = sample_files();
    let digest = digest_of(&files);
    FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    let root = mods_dir(temp.path());
    std::fs::create_dir(root.join(".tmp-1-abc")).unwrap();
    std::fs::create_dir(root.join("junk")).unwrap();
    std::fs::write(root.join("notes.txt"), "x").unwrap();
    assert_eq!(
        FileModStore.installed_list(temp.path()).unwrap(),
        vec![digest]
    );
}

#[test]
fn get_returns_tampered_bytes_faithfully() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    std::fs::write(target.join("roles/worker.md"), "tampered\n").unwrap();
    // The port reports what is there; the digest mismatch is the domain's call.
    let pack = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(
        pack.files.get("roles/worker.md").map(|entry| entry.kind),
        Some(PackEntryKind::Regular)
    );
    assert_eq!(pack.files["roles/worker.md"].bytes, b"tampered\n".to_vec());
}

#[cfg(unix)]
#[test]
fn installed_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    for (rel, _) in &files {
        let mode = std::fs::metadata(target.join(rel))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{rel}");
    }
}

#[test]
fn interrupted_publish_leaves_a_complete_new_copy() {
    let temp = tempfile::tempdir().unwrap();
    // A leftover staging directory from an interrupted publish: readers must
    // ignore it and the next publish must succeed over it.
    let root = mods_dir(temp.path());
    std::fs::create_dir_all(&root).unwrap();
    let leftover = root.join(".tmp-9999-deadbeefdeadbeef");
    std::fs::create_dir_all(leftover.join("roles")).unwrap();
    std::fs::write(leftover.join("mod.toml"), "half written").unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    let pack = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(pack.files.len(), FILES.len());
    assert!(
        pack.files
            .values()
            .all(|entry| entry.kind == PackEntryKind::Regular),
        "readers see the complete new copy, never the leftover"
    );
    assert_eq!(
        FileModStore.installed_list(temp.path()).unwrap(),
        vec![digest]
    );
    let _ = target;
}

#[test]
fn stale_staging_is_swept_by_now() {
    let temp = tempfile::tempdir().unwrap();
    let root = mods_dir(temp.path());
    std::fs::create_dir_all(&root).unwrap();
    let leftover = root.join(".tmp-9999-deadbeefdeadbeef");
    std::fs::create_dir(&leftover).unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert!(
        leftover.exists(),
        "fresh staging survives a publish with the current time"
    );
    // Force the second publish past the matching-copy fast path so it sweeps.
    let target = mods_dir(temp.path()).join(&digest);
    std::fs::write(target.join("mod.toml"), "tampered\n").unwrap();
    let future = now() + std::time::Duration::from_secs(7200);
    FileModStore
        .installed_put(temp.path(), &digest, &files, future, std::process::id())
        .unwrap();
    assert!(
        !leftover.exists(),
        "staging older than an hour by `now` is swept"
    );
}

#[test]
fn remove_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    assert!(!FileModStore.installed_remove(temp.path(), &digest).unwrap());
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert!(target.is_dir());
    assert!(FileModStore.installed_remove(temp.path(), &digest).unwrap());
    assert!(!target.exists());
    let error = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_copy_missing");
}

#[test]
fn put_refuses_escaping_paths() {
    let temp = tempfile::tempdir().unwrap();
    let digest = "0".repeat(64);
    for rel in [
        "../escape.md",
        "roles/../../escape.md",
        "/abs.md",
        "a\\b.md",
        "",
    ] {
        let files = vec![(rel.to_string(), b"x".to_vec())];
        let error = FileModStore
            .installed_put(temp.path(), &digest, &files, now(), std::process::id())
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_path_invalid", "{rel}");
    }
    assert!(
        !temp.path().join("escape.md").exists(),
        "no pack path escapes the staging directory"
    );
    let error = FileModStore
        .installed_put(temp.path(), &digest, &[], now(), std::process::id())
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_path_invalid");
}

#[test]
fn get_on_a_linked_digest_dir_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    let moved = temp.path().join("real-copy");
    std::fs::rename(&target, &moved).unwrap();
    crate::link_fixture::security_redirect(&moved, &target).unwrap();
    let error = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_folder_is_link");
}

#[test]
fn get_on_a_file_digest_path_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let digest = "0".repeat(64);
    let root = mods_dir(temp.path());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(&digest), "not a dir").unwrap();
    let error = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap_err();
    assert_eq!(reason_of(&error), "mod_copy_missing");
}

#[test]
fn a_linked_folder_inside_a_pack_is_not_followed() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    write_source(&source);
    let outside = temp.path().join("outside-roles");
    std::fs::rename(source.join("roles"), &outside).unwrap();
    crate::link_fixture::security_redirect(&outside, &source.join("roles")).unwrap();
    let pack = FileModStore
        .read_pack(&source, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(pack.files["roles/worker.md"].kind, PackEntryKind::Symlink);
    assert!(pack.files["roles/worker.md"].bytes.is_empty());
}

#[test]
fn a_linked_folder_inside_a_stored_copy_is_not_followed() {
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    let outside = temp.path().join("outside-roles");
    std::fs::rename(target.join("roles"), &outside).unwrap();
    crate::link_fixture::security_redirect(&outside, &target.join("roles")).unwrap();
    let pack = FileModStore
        .installed_get(temp.path(), &digest, &file_list(), 64 * 1024)
        .unwrap();
    assert_eq!(pack.files["roles/worker.md"].kind, PackEntryKind::Symlink);
    // Publishing again replaces the copy and leaves the linked folder alone.
    FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    assert!(!target.join("roles").is_symlink());
    assert!(outside.join("worker.md").is_file());
}

#[test]
fn reads_outside_the_folder_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("src");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(temp.path().join("outside.md"), "outside").unwrap();
    let absolute = temp.path().join("outside.md").display().to_string();
    for rel in [
        "../outside.md",
        "roles/../../outside.md",
        &absolute,
        "C:/outside.md",
        "C:outside.md",
    ] {
        let error = FileModStore
            .read_pack(&source, &[rel.to_owned()], 64 * 1024)
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_path_invalid", "{rel}");
    }
}

#[test]
fn drive_prefixed_paths_are_never_written() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    // On Windows this is an absolute path with a drive letter.
    let outside = format!(
        "{}/escaped.md",
        temp.path().display().to_string().replace('\\', "/")
    );
    for rel in [outside.as_str(), "C:/outside/file", "C:relative"] {
        let files = vec![(rel.to_owned(), b"x".to_vec())];
        let digest = digest_of(&files);
        let error = FileModStore
            .installed_put(&data, &digest, &files, now(), std::process::id())
            .unwrap_err();
        assert_eq!(reason_of(&error), "mod_path_invalid", "{rel}");
    }
    assert!(!temp.path().join("escaped.md").exists());
}

#[cfg(unix)]
#[test]
fn stored_folders_are_private_from_the_start() {
    use std::os::unix::fs::PermissionsExt;
    // The usual open umask, set in a child so no other test is affected.
    if std::env::var_os("WEFTON_MOD_UMASK_CHILD").is_none() {
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "umask 022; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mod_store::tests::stored_folders_are_private_from_the_start",
            ])
            .env("WEFTON_MOD_UMASK_CHILD", "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&status.stdout);
        assert!(status.status.success() && out.contains("1 passed"), "{out}");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let files = sample_files();
    let digest = digest_of(&files);
    let target = FileModStore
        .installed_put(temp.path(), &digest, &files, now(), std::process::id())
        .unwrap();
    for folder in [mods_dir(temp.path()), target.clone(), target.join("roles")] {
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
    }
}
