//! Create/verify/restore roundtrips, target handling, and tamper detection.
use super::*;

#[test]
fn int_f_storage_39_cli_verify_roundtrip() {
    let (_root, base) = fixture_base("roundtrip");
    let data = base.join("data");
    let backup = base.join("backup");
    let restored = base.join("restored");
    let key = base.join("backup.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "roundtrip-kept");
    register_project(&data);
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    assert_eq!(created.unwrap(), ExitCode::Success);
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_ok(),
        "verify must succeed: {:?}",
        verified.as_ref().err()
    );
    assert_eq!(verified.unwrap(), ExitCode::Success);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], true);
    assert_eq!(verdict["problems"].as_array().unwrap().len(), 0);
    // Verify names what the backup left out, in create's own
    // words. Here that is the store's pre-upgrade copy beside the live
    // database (the stamp in its name is a time and a pid, so only the
    // shape is pinned).
    let warnings = verdict["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    let warning = warnings[0].as_str().unwrap();
    assert!(
        warning.starts_with("not in this backup: wefton.db.pre-upgrade-")
            && warning.ends_with(".sqlite (left out)"),
        "unexpected left-out warning: {warning}"
    );
    std::fs::create_dir(&restored).unwrap();
    let (_, restored_result) = run_restore(&context, &backup, &restored, &key);
    assert!(
        restored_result.is_ok(),
        "restore must succeed: {:?}",
        restored_result.as_ref().err()
    );
    let db = rusqlite::Connection::open(restored.join("wefton.db")).unwrap();
    let value: String = db
        .query_row("SELECT value FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "roundtrip-kept");
    let project_db =
        rusqlite::Connection::open(restored.join("projects").join(PROJECT_ID).join("wefton.db"))
            .unwrap();
    let project_value: String = project_db
        .query_row("SELECT value FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(project_value, "project-kept");
}

/// A first backup, or a restore onto a new machine, names folders that do not exist yet.
/// They are created (private to the user, like a new data directory) instead of the
/// command failing on a path it cannot open; a failed backup leaves no folder behind.
#[test]
fn backup_create_and_restore_create_missing_folders() {
    let (_root, base) = fixture_base("new folders");
    let data = base.join("data");
    let backup = base.join("backups").join("first");
    let restored = base.join("new machine").join("data");
    let key = base.join("backup.key");
    std::fs::create_dir(&data).unwrap();
    // Only the final folder is created; its parent must already exist.
    std::fs::create_dir(base.join("backups")).unwrap();
    std::fs::create_dir(base.join("new machine")).unwrap();
    write_key(&key);
    seed_root_db(&data, "new-folders-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert_eq!(
        created.as_ref().ok(),
        Some(&ExitCode::Success),
        "create into a new folder: {:?}",
        created.as_ref().err()
    );
    assert!(backup.join("manifest.json").is_file());
    let (_, restored_result) = run_restore(&context, &backup, &restored, &key);
    assert_eq!(
        restored_result.as_ref().ok(),
        Some(&ExitCode::Success),
        "restore into a new data directory: {:?}",
        restored_result.as_ref().err()
    );
    let db = rusqlite::Connection::open(restored.join("wefton.db")).unwrap();
    let value: String = db
        .query_row("SELECT value FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "new-folders-kept");

    let missing = base.join("no data here");
    let never = base.join("never written");
    let (_, failed) = run_create(&context_for(missing.clone()), &missing, &never, &key);
    assert_eq!(refusal_reason(&failed), "data_dir_missing");
    assert!(
        !never.exists(),
        "a backup of a missing data directory is refused before its folder is created"
    );
    let (_, failed) = run_restore(&context, &base.join("no backup here"), &never, &key);
    assert_eq!(refusal_reason(&failed), "backup_not_found");
    let (_, failed) = run_restore(&context, &backup, &never, &base.join("no key here"));
    assert!(failed.is_err(), "a restore with a missing key file fails");
    assert!(
        !never.exists(),
        "a restore with a wrong backup or key is refused before its folder is created"
    );
}

/// Plants a link at `link` that points to the folder `to` (a junction on Windows).
fn plant_link(link: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "junction fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn refusal_reason(result: &Result<ExitCode, wefton_foundation::core_error::WeftonError>) -> String {
    let error = result.as_ref().expect_err("the command must be refused");
    match &error.details["reason"] {
        wefton_foundation::core_error::JsonValue::String(reason) => reason.clone(),
        other => panic!("reason is not text: {other:?} in {error:?}"),
    }
}

/// A backup output or restore target that is a link is refused before anything is written,
/// and so is one whose parent folder does not exist; nothing is created.
#[test]
fn backup_targets_refuse_links_and_missing_parents() {
    let (_root, base) = fixture_base("targets");
    let data = base.join("data");
    let key = base.join("backup.key");
    let outside = base.join("outside");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&outside).unwrap();
    write_key(&key);
    seed_root_db(&data, "targets");
    let context = context_for(data.clone());
    let (_, good) = run_create(&context, &data, &base.join("good"), &key);
    assert!(good.is_ok(), "{:?}", good.err());

    let link = base.join("link");
    plant_link(&link, &outside);
    let (_, created) = run_create(&context, &data, &link, &key);
    assert_eq!(refusal_reason(&created), "target_is_link");
    let (_, restored) = run_restore(&context, &base.join("good"), &link, &key);
    assert_eq!(refusal_reason(&restored), "target_is_link");
    assert!(tree(&outside).is_empty(), "a link target was written");

    let missing = base.join("missing parent");
    let (_, created) = run_create(&context, &data, &missing.join("backup"), &key);
    assert_eq!(refusal_reason(&created), "target_parent_missing");
    let (_, restored) = run_restore(&context, &base.join("good"), &missing.join("data"), &key);
    assert_eq!(refusal_reason(&restored), "target_parent_missing");
    assert!(!missing.exists(), "a missing parent was created");
}

/// A restore into a new folder writes only below that folder.
#[test]
fn restore_into_a_new_folder_writes_nothing_outside_it() {
    let (_root, base) = fixture_base("inside");
    let data = base.join("data");
    let key = base.join("backup.key");
    let backup = base.join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(base.join("outside")).unwrap();
    std::fs::write(base.join("outside").join("sentinel"), b"keep").unwrap();
    write_key(&key);
    seed_root_db(&data, "inside");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(created.is_ok(), "{:?}", created.err());
    let before = tree(&base);
    let target = base.join("restored");
    let (_, restored) = run_restore(&context, &backup, &target, &key);
    assert!(restored.is_ok(), "{:?}", restored.err());
    let added: Vec<PathBuf> = tree(&base)
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    assert!(!added.is_empty());
    for path in &added {
        assert!(
            path.starts_with("restored"),
            "the restore wrote outside its folder: {}",
            path.display()
        );
    }
    assert_eq!(
        std::fs::read(base.join("outside").join("sentinel")).unwrap(),
        b"keep"
    );
}

/// The manifest is published last, so a backup folder without it is a backup that did not
/// finish: verify and restore both refuse it as incomplete, and the restore writes nothing.
#[test]
fn backup_without_its_manifest_is_refused_as_incomplete() {
    let (_root, base) = fixture_base("incomplete");
    let data = base.join("data");
    let key = base.join("backup.key");
    let backup = base.join("backup");
    std::fs::create_dir(&data).unwrap();
    write_key(&key);
    seed_root_db(&data, "incomplete");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(created.is_ok(), "{:?}", created.err());
    std::fs::remove_file(backup.join("manifest.json")).unwrap();
    assert!(
        backup.join("state.sqlite").is_file(),
        "payload files remain"
    );
    let shown = backup.display().to_string();
    let expected = format!(
        "incomplete backup: {shown} has no manifest.json, so the backup did not finish; make a new backup / 備份不完整：{shown} 沒有 manifest.json，表示備份未完成；請重新建立備份"
    );

    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert_eq!(refusal_reason(&verified), "backup_incomplete");
    let error = verified.unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(error.message.starts_with(&expected), "{}", error.message);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert_eq!(
        verdict["problems"],
        serde_json::json!([
            "incomplete backup: no manifest.json, so the backup did not finish; make a new backup / 備份不完整：沒有 manifest.json，表示備份未完成；請重新建立備份"
        ])
    );

    let target = base.join("restored");
    std::fs::create_dir(&target).unwrap();
    let (_, restored) = run_restore(&context, &backup, &target, &key);
    assert_eq!(refusal_reason(&restored), "backup_incomplete");
    let error = restored.unwrap_err();
    assert!(error.message.starts_with(&expected), "{}", error.message);
    assert!(tree(&target).is_empty(), "the refused restore wrote files");
}

#[test]
fn int_f_storage_39_cli_verify_changed_payload() {
    let (_root, base) = fixture_base("changed");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "changed-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let state = std::fs::read(backup.join("state.sqlite")).unwrap();
    let mut tampered = state.clone();
    tampered[8] ^= 0x01;
    std::fs::write(backup.join("state.sqlite"), &tampered).unwrap();
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "verification of a changed payload must fail with INTEGRITY_FAILURE"
    );
    let error = verified.unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .contains(&serde_json::Value::String(
                "changed: state.sqlite / 已變更：state.sqlite".to_string()
            ))
    );
}

#[test]
fn int_f_storage_39_cli_verify_hmac_mismatch() {
    let (_root, base) = fixture_base("hmac");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "hmac-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let forged = b"forged-payload".to_vec();
    std::fs::write(backup.join("state.sqlite"), &forged).unwrap();
    let manifest_bytes = std::fs::read(backup.join("manifest.json")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
    for entry in manifest["files"].as_array_mut().unwrap() {
        if entry["name"] == "state.sqlite" {
            entry["sha256"] = serde_json::Value::String(hex(&Sha256::digest(&forged)));
            entry["bytes"] = serde_json::Value::Number(serde_json::Number::from(forged.len()));
        }
    }
    std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "a stale HMAC must fail verification with INTEGRITY_FAILURE"
    );
    let error = verified.unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .contains(&serde_json::Value::String(
                "manifest hmac mismatch / 清單驗證碼不符".to_string()
            ))
    );
}
