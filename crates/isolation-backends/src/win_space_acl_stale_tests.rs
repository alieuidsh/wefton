use super::stale::{GRANT_AUDIT, NOTICES, STALE_OBSERVER};
use super::testkit::*;
use super::*;

fn audit_lines(data: &Path) -> Vec<serde_json::Value> {
    match std::fs::read_to_string(data.join(LEDGER_DIR).join(GRANT_AUDIT)) {
        Ok(text) => text
            .lines()
            .map(|line| serde_json::from_str(line).expect("audit line is JSON"))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn fresh_spec(data: &Path, folder: &str) -> SpaceSpec {
    let root = subdir(data, folder);
    let tag = unique_tag("wefton-acl-fresh");
    let sid = profile_sid(&tag).expect("sid");
    make_spec(
        &tag,
        sid,
        vec![root_at(&root, AccessClass::ReadWrite)],
        owner_live(),
        data,
    )
}

fn notices() -> Vec<String> {
    NOTICES.with(|seen| seen.borrow().clone())
}

fn clear_notices() {
    NOTICES.with(|seen| seen.borrow_mut().clear());
}

fn record_exists(data: &Path, profile: &str) -> bool {
    ledger_path_for(data, profile)
        .expect("ledger path")
        .exists()
}

fn detail(err: &WeftonError, key: &str) -> String {
    match err.details.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn current_user() -> String {
    format!(
        "{}\\{}",
        std::env::var("USERDOMAIN").expect("USERDOMAIN"),
        std::env::var("USERNAME").expect("USERNAME")
    )
}

fn icacls(path: &Path, args: &[&str]) {
    let status = std::process::Command::new("icacls")
        .arg(path)
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("icacls");
    assert!(status.success(), "icacls {args:?} failed");
}

#[test]
fn deleted_folder_record_is_removed_with_one_notice_and_one_audit_line() {
    let data = data_dir("stale-gone");
    let gone = subdir(&data, "gone");
    let tag = unique_tag("wefton-acl-stale");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(gone.clone(), AccessClass::ReadWrite)],
    );
    let name = ledger_name(&data, &tag);
    std::fs::remove_dir(&gone).expect("delete the granted folder");
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"))
        .expect("a record whose folder is gone must not block a new grant");
    assert!(!record_exists(&data, &tag), "the stale record is removed");
    let shown = notices();
    let folder = gone.display().to_string();
    assert_eq!(shown.len(), 1, "one notice: {shown:?}");
    assert!(
        shown[0].contains(&name) && shown[0].contains(&folder) && shown[0].contains("注意"),
        "{shown:?}"
    );
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 1, "one audit line: {lines:?}");
    assert_eq!(lines[0]["action"], "grant.stale_record_removal");
    assert_eq!(lines[0]["record"], name.as_str());
    assert_eq!(lines[0]["folders"][0], folder.as_str());
    wait_no_leftovers(&tag);
    drop(grants);
    unplant(&data, &tag);
}

#[test]
fn access_denied_folder_refuses_and_keeps_the_record() {
    let data = data_dir("stale-denied");
    let locked = subdir(&data, "locked");
    let tag = unique_tag("wefton-acl-denied");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(locked.clone(), AccessClass::ReadWrite)],
    );
    let name = ledger_name(&data, &tag);
    let user = current_user();
    icacls(&locked, &["/deny", &format!("{user}:(RD)")]);
    clear_notices();
    let result = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"));
    icacls(&locked, &["/remove:d", &user]);
    let err = result.expect_err("a folder that cannot be read must refuse");
    assert_eq!(reason_of(&err), "grant_record_blocked");
    assert_eq!(detail(&err, "cause"), "access_denied");
    assert_eq!(detail(&err, "record"), name);
    for part in [
        name.as_str(),
        &locked.display().to_string(),
        "access denied",
        "存取被拒",
        "wefton sandbox clear-grant",
    ] {
        assert!(err.message.contains(part), "{part}: {}", err.message);
    }
    assert!(!err.message.contains('\n'), "one line: {}", err.message);
    assert!(record_exists(&data, &tag), "the record is kept");
    assert!(audit_lines(&data).is_empty());
    assert!(notices().is_empty());
    unplant(&data, &tag);
}

#[test]
fn missing_drive_record_refuses_and_keeps_the_record() {
    let data = data_dir("stale-drive");
    let drive = ('D'..='Z')
        .rev()
        .find(|letter| std::fs::symlink_metadata(format!("{letter}:\\")).is_err())
        .expect("a drive letter that is not present");
    let folder = PathBuf::from(format!("{drive}:\\wefton-grant\\folder"));
    let tag = unique_tag("wefton-acl-drive");
    plant_raw_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(
            folder.clone(),
            ObjectIdentity {
                volume_serial: 1,
                file_id: 2,
                is_dir: true,
            },
            AccessClass::ReadWrite,
        )],
    );
    let name = ledger_name(&data, &tag);
    let err = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"))
        .expect_err("a record on a missing drive must refuse");
    assert_eq!(reason_of(&err), "grant_record_blocked");
    assert_eq!(detail(&err, "cause"), "drive_missing");
    for part in [
        name.as_str(),
        &folder.display().to_string(),
        "磁碟機不存在",
        "wefton sandbox clear-grant",
    ] {
        assert!(err.message.contains(part), "{part}: {}", err.message);
    }
    assert!(record_exists(&data, &tag), "the record is kept");
    assert!(audit_lines(&data).is_empty());
    unplant(&data, &tag);
}

#[test]
fn moved_folder_refuses_and_keeps_the_record() {
    let data = data_dir("stale-moved");
    let held = subdir(&data, "held");
    let sibling = subdir(&data, "sibling");
    let tag = unique_tag("wefton-acl-moved");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(held.clone(), AccessClass::ReadWrite)],
    );
    std::fs::rename(&held, sibling.join("held")).expect("move the granted folder");
    let err = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"))
        .expect_err("a moved folder still carries its grant");
    assert_eq!(reason_of(&err), "grant_record_blocked");
    assert_eq!(detail(&err, "cause"), "moved");
    assert!(
        record_exists(&data, &tag),
        "a record whose folder exists is kept"
    );
    assert!(audit_lines(&data).is_empty());
    unplant(&data, &tag);
}

#[test]
fn live_owner_with_deleted_folder_does_not_block_and_keeps_its_record() {
    let data = data_dir("stale-live");
    let gone = subdir(&data, "gone");
    let tag = unique_tag("wefton-acl-live");
    plant_ledger(
        &data,
        &tag,
        &[],
        owner_live(),
        &[(gone.clone(), AccessClass::ReadWrite)],
    );
    std::fs::remove_dir(&gone).expect("delete the granted folder");
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"))
        .expect("a deleted folder cannot overlap a new grant");
    assert!(
        record_exists(&data, &tag),
        "a running owner keeps its record"
    );
    assert!(notices().is_empty());
    assert!(audit_lines(&data).is_empty());
    drop(grants);
    unplant(&data, &tag);
}

#[test]
fn link_made_between_check_and_removal_is_never_followed() {
    let data = data_dir("stale-link");
    let gone = subdir(&data, "gone");
    let target = subdir(&data, "target");
    std::fs::write(target.join("kept.txt"), b"kept").expect("target content");
    let tag = unique_tag("wefton-acl-link");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(gone.clone(), AccessClass::ReadWrite)],
    );
    let sid = profile_sid(&tag).expect("sid");
    std::fs::remove_dir(&gone).expect("delete the granted folder");
    let before = platform_read_aces(&platform_open_no_follow(&target).expect("target"))
        .expect("target entries");
    let link = gone.clone();
    let link_target = target.clone();
    STALE_OBSERVER.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&link_target)
                .stdout(std::process::Stdio::null())
                .status()
                .expect("mklink");
            assert!(
                status.success(),
                "junction created between check and removal"
            );
        }));
    });
    clear_notices();
    let first = WinSpaceGrants::acquire(fresh_spec(&data, "fresh-a"))
        .expect("the recorded object is gone, so it cannot block");
    let second = WinSpaceGrants::acquire(fresh_spec(&data, "fresh-b"))
        .expect("a link at the old path does not block either");
    let after = platform_read_aces(&platform_open_no_follow(&target).expect("target"))
        .expect("target entries");
    assert_eq!(before, after, "the link target is never touched");
    assert!(after.iter().all(|ace| ace.sid != sid));
    assert!(
        std::fs::symlink_metadata(&gone).is_ok(),
        "the junction itself is left in place"
    );
    assert!(record_exists(&data, &tag), "cleanup never follows the link");
    let name = ledger_name(&data, &tag);
    let shown = notices();
    assert!(
        !shown.is_empty()
            && shown
                .iter()
                .all(|line| line.starts_with("notice: kept stale grant record")
                    && line.contains(&name)),
        "the kept record is reported, never as removed: {shown:?}"
    );
    assert!(
        audit_lines(&data).is_empty(),
        "nothing was changed, so nothing is audited"
    );
    assert_eq!(
        std::fs::read(target.join("kept.txt")).expect("kept"),
        b"kept"
    );
    drop((first, second));
    std::fs::remove_dir(&gone).expect("remove the junction only");
    unplant(&data, &tag);
}

#[test]
fn racing_grants_remove_a_stale_record_once() {
    use std::sync::mpsc::channel;
    let data = data_dir("stale-race");
    let gone = subdir(&data, "gone");
    let tag = unique_tag("wefton-acl-race");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(gone.clone(), AccessClass::ReadWrite)],
    );
    std::fs::remove_dir(&gone).expect("delete the granted folder");
    let spec_a = fresh_spec(&data, "a");
    let spec_b = fresh_spec(&data, "b");
    let (start_tx, start_rx) = channel::<()>();
    let (tried_tx, tried_rx) = channel::<()>();
    let (go_tx, go_rx) = channel::<()>();
    let other = std::thread::spawn(move || {
        start_rx.recv().expect("first grant holds the ledger");
        let during = WinSpaceGrants::acquire(spec_b.clone()).map_err(|e| reason_of(&e));
        tried_tx.send(()).expect("report");
        go_rx.recv().expect("first grant finished");
        let after = WinSpaceGrants::acquire(spec_b).map_err(|e| reason_of(&e));
        (during.map(drop), after.map(drop))
    });
    STALE_OBSERVER.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            start_tx.send(()).expect("start the second grant");
            tried_rx.recv().expect("second grant tried");
        }));
    });
    clear_notices();
    let first = WinSpaceGrants::acquire(spec_a).expect("first grant");
    go_tx.send(()).expect("release the second grant");
    let (during, after) = other.join().expect("second grant thread");
    assert_eq!(during, Err("reconcile_in_progress".to_owned()));
    assert_eq!(after, Ok(()));
    assert!(!record_exists(&data, &tag));
    assert_eq!(audit_lines(&data).len(), 1, "removed and audited once");
    assert_eq!(notices().len(), 1);
    drop(first);
    wait_no_leftovers(&tag);
    unplant(&data, &tag);
}

#[test]
fn clear_removes_a_damaged_record_and_audits_it() {
    let data = data_dir("clear-damaged");
    let worker = subdir(&data, "worker");
    let tag = unique_tag("wefton-acl-damaged");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let name = ledger_name(&data, &tag);
    std::fs::write(ledger_path_for(&data, &tag).unwrap(), b"{not json").expect("damage");
    let err = WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect_err("damaged");
    assert_eq!(detail(&err, "cause"), "record_damaged");
    let command = detail(&err, "command");
    assert!(command.starts_with(&format!("wefton sandbox clear-grant {name} --data-dir ")));
    let cleared = clear_record(&data, &name).expect("clear");
    assert_eq!(cleared.record, name);
    assert!(!record_exists(&data, &tag));
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["action"], "grant.record_clear");
    assert_eq!(lines[1]["action"], "grant.record_cleared");
    assert_eq!(lines[1]["recordDamaged"], true, "{lines:?}");
    WinSpaceGrants::acquire(fresh_spec(&data, "after")).expect("unblocked");
    unplant(&data, &tag);
}

#[test]
fn clear_refuses_a_running_owner_and_cleans_an_exited_one() {
    let data = data_dir("clear-owner");
    let busy = subdir(&data, "busy");
    let live = unique_tag("wefton-acl-clear-live");
    plant_ledger(
        &data,
        &live,
        &[],
        owner_live(),
        &[(busy, AccessClass::ReadWrite)],
    );
    let err = clear_record(&data, &ledger_name(&data, &live)).expect_err("running owner");
    assert_eq!(reason_of(&err), "grant_owner_running");
    assert!(
        record_exists(&data, &live),
        "a running owner keeps its record"
    );
    let worker = subdir(&data, "worker");
    let exited = unique_tag("wefton-acl-clear-exited");
    plant_ledger(
        &data,
        &exited,
        &[],
        dead_owner(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let sid = profile_sid(&exited).expect("sid");
    assert_ne!(platform_effective_rights(&worker, &sid).unwrap(), 0);
    let cleared = clear_record(&data, &ledger_name(&data, &exited)).expect("clear");
    assert!(cleared.removed_aces >= 1, "{cleared:?}");
    assert!(cleared.not_reached.is_empty(), "{cleared:?}");
    assert_eq!(cleared.profile_removed, Some(true));
    assert_eq!(platform_effective_rights(&worker, &sid).unwrap(), 0);
    assert!(!record_exists(&data, &exited));
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["action"], "grant.record_clear");
    assert_eq!(lines[1]["action"], "grant.record_cleared");
    wait_no_leftovers(&exited);
    crate::win_mxc_os::delete_profile(&live);
    unplant(&data, &exited);
}

#[test]
fn recreated_folder_with_the_same_name_is_not_the_recorded_one() {
    let data = data_dir("stale-recreated");
    let worker = subdir(&data, "worker");
    let tag = unique_tag("wefton-acl-recreated");
    plant_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let sid = profile_sid(&tag).expect("sid");
    std::fs::remove_dir(&worker).expect("delete the granted folder");
    std::fs::create_dir(&worker).expect("a new folder under the old name");
    let before = platform_read_aces(&platform_open_no_follow(&worker).expect("new folder"))
        .expect("entries");
    clear_notices();
    let grants =
        WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect("the recorded object is gone");
    let after = platform_read_aces(&platform_open_no_follow(&worker).expect("new folder"))
        .expect("entries");
    assert_eq!(before, after, "the new folder is never changed");
    assert!(after.iter().all(|ace| ace.sid != sid));
    assert!(!record_exists(&data, &tag));
    assert_eq!(audit_lines(&data).len(), 1);
    assert_eq!(notices().len(), 1);
    drop(grants);
    wait_no_leftovers(&tag);
    unplant(&data, &tag);
}

#[test]
fn audit_file_keeps_its_newest_lines_within_its_cap() {
    let data = data_dir("stale-audit-cap");
    let dir = pinned_ledger_dir(&data, true)
        .expect("ledger")
        .expect("dir");
    let old_line = format!("{{\"action\":\"old\",\"pad\":\"{}\"}}\n", "x".repeat(200));
    let filler = old_line.repeat(300 * 1024 / old_line.len());
    dir.replace(GRANT_AUDIT, filler.as_bytes()).expect("fill");
    super::stale::append_audit(&dir, serde_json::json!({"action": "new"})).expect("append");
    let text = std::fs::read_to_string(data.join(LEDGER_DIR).join(GRANT_AUDIT)).expect("audit");
    assert!(text.len() <= 256 * 1024, "{}", text.len());
    assert!(
        text.starts_with("{\"action\":\"old\""),
        "cut at a line boundary"
    );
    let last: serde_json::Value =
        serde_json::from_str(text.lines().last().expect("a line")).expect("json");
    assert_eq!(last["action"], "new");
    drop(dir);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn stale_record_with_parent_traverse_entries_is_fully_cleaned() {
    let data = data_dir("stale-parents");
    let project = subdir(&data, "project");
    let work = subdir(&project, "work");
    let tag = unique_tag("wefton-acl-parents");
    crate::win_mxc_os::create_profile(&tag).expect("fixture profile");
    let sid = profile_sid(&tag).expect("sid");
    let grant = |path: &Path, access: AccessClass| {
        let identity = capture_identity(path).expect("identity");
        AppliedGrant {
            path: path.to_path_buf(),
            identity,
            access,
            mask: access.mask(),
            inherit_flags: access.inherit_for(identity.is_dir),
            kind: AceKind::Allow,
        }
    };
    let applied = vec![
        grant(&work, AccessClass::ReadWrite),
        grant(&data, AccessClass::MetadataTraverse),
        grant(&project, AccessClass::MetadataTraverse),
    ];
    for entry in &applied {
        let handle = platform_open_no_follow(&entry.path).expect("fixture open");
        platform_apply_ace(&handle, entry, &sid).expect("fixture entry");
    }
    let spec = make_spec(&tag, sid.clone(), Vec::new(), dead_owner(), &data);
    let dir = pinned_ledger_dir(&data, true)
        .expect("ledger")
        .expect("dir");
    write_ledger(&dir, &ledger_name(&data, &tag), &spec, &applied, Some(7)).expect("record");
    drop(dir);
    std::fs::remove_dir_all(&project).expect("delete the project tree");
    assert_ne!(platform_effective_rights(&data, &sid).unwrap(), 0);
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect("not blocked");
    assert!(!record_exists(&data, &tag), "the stale record is removed");
    assert_eq!(
        platform_effective_rights(&data, &sid).unwrap(),
        0,
        "the traverse entry on the present data folder is removed"
    );
    assert_eq!(audit_lines(&data).len(), 1);
    assert_eq!(notices().len(), 1);
    drop(grants);
    wait_no_leftovers(&tag);
    unplant(&data, &tag);
}

/// The audit file as a folder, so no audit line can be written.
fn block_audit(data: &Path) -> PathBuf {
    let path = data.join(LEDGER_DIR).join(GRANT_AUDIT);
    std::fs::create_dir(&path).expect("block the audit file");
    path
}

/// A stale record with a traverse entry on the present data folder and a deleted work tree.
fn stale_with_traverse(data: &Path, tag: &str) -> Vec<u8> {
    let project = subdir(data, "project");
    let work = subdir(&project, "work");
    crate::win_mxc_os::create_profile(tag).expect("fixture profile");
    let sid = profile_sid(tag).expect("sid");
    let grant = |path: &Path, access: AccessClass| {
        let identity = capture_identity(path).expect("identity");
        AppliedGrant {
            path: path.to_path_buf(),
            identity,
            access,
            mask: access.mask(),
            inherit_flags: access.inherit_for(identity.is_dir),
            kind: AceKind::Allow,
        }
    };
    let applied = vec![
        grant(&work, AccessClass::ReadWrite),
        grant(data, AccessClass::MetadataTraverse),
    ];
    for entry in &applied {
        let handle = platform_open_no_follow(&entry.path).expect("fixture open");
        platform_apply_ace(&handle, entry, &sid).expect("fixture entry");
    }
    let spec = make_spec(tag, sid.clone(), Vec::new(), dead_owner(), data);
    let dir = pinned_ledger_dir(data, true).expect("ledger").expect("dir");
    write_ledger(&dir, &ledger_name(data, tag), &spec, &applied, Some(7)).expect("record");
    drop(dir);
    std::fs::remove_dir_all(&project).expect("delete the project tree");
    sid
}

fn record_owner(data: &Path, tag: &str) -> OwnerIdentity {
    let dir = pinned_ledger_dir(data, false)
        .expect("ledger")
        .expect("dir");
    let bytes = dir.read(&ledger_name(data, tag)).expect("record");
    parse_ledger(&bytes).expect("parsed").owner
}

/// A process this account cannot query: the System process, outside an elevated session.
fn unreadable_owner() -> Option<OwnerIdentity> {
    let owner = OwnerIdentity {
        pid: 4,
        creation: 1,
    };
    if owner_state(&owner) == OwnerState::Unknown {
        Some(owner)
    } else {
        println!(
            "skipped: pid 4 can be queried in this session (elevated), so no owner reads as unknown"
        );
        None
    }
}

#[test]
fn clear_refuses_an_owner_it_cannot_check() {
    let Some(owner) = unreadable_owner() else {
        return;
    };
    let data = data_dir("clear-unknown");
    let busy = subdir(&data, "busy");
    let tag = unique_tag("wefton-acl-clear-unknown");
    plant_ledger(
        &data,
        &tag,
        &[],
        owner,
        &[(busy.clone(), AccessClass::ReadWrite)],
    );
    let sid = profile_sid(&tag).expect("sid");
    let name = ledger_name(&data, &tag);
    let err = clear_record(&data, &name).expect_err("an owner that cannot be checked may run");
    assert_eq!(reason_of(&err), "grant_owner_unknown");
    for part in [name.as_str(), "pid 4", "cannot check", "無法檢查"] {
        assert!(err.message.contains(part), "{part}: {}", err.message);
    }
    assert!(!err.message.contains('\n'), "one line: {}", err.message);
    assert!(record_exists(&data, &tag), "the record is kept");
    assert_ne!(
        platform_effective_rights(&busy, &sid).unwrap(),
        0,
        "its entry is not touched"
    );
    assert!(
        audit_lines(&data).is_empty(),
        "nothing changed, nothing audited"
    );
    unplant(&data, &tag);
}

#[test]
fn clear_refuses_a_damaged_record_whose_owner_still_runs() {
    let data = data_dir("clear-damaged-live");
    let worker = subdir(&data, "worker");
    let tag = unique_tag("wefton-acl-damaged-live");
    let owner = owner_live();
    plant_ledger(&data, &tag, &[], owner, &[(worker, AccessClass::ReadWrite)]);
    let name = ledger_name(&data, &tag);
    std::fs::write(
        ledger_path_for(&data, &tag).unwrap(),
        format!(
            "{{\"owner_pid\":{},\"owner_creation\":{},\"grants\":\"cut\"}}",
            owner.pid, owner.creation
        ),
    )
    .expect("damage the record but keep its owner");
    let err = clear_record(&data, &name).expect_err("its owner still runs");
    assert_eq!(reason_of(&err), "grant_owner_running");
    assert!(record_exists(&data, &tag));
    assert!(audit_lines(&data).is_empty());
    unplant(&data, &tag);
}

#[test]
fn stale_record_with_an_owner_that_cannot_be_checked_is_kept_and_reported() {
    let Some(owner) = unreadable_owner() else {
        return;
    };
    let data = data_dir("stale-unknown");
    let gone = subdir(&data, "gone");
    let tag = unique_tag("wefton-acl-stale-unknown");
    plant_ledger(
        &data,
        &tag,
        &[],
        owner,
        &[(gone.clone(), AccessClass::ReadWrite)],
    );
    std::fs::remove_dir(&gone).expect("delete the granted folder");
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh"))
        .expect("a deleted folder cannot overlap a new grant");
    assert!(
        record_exists(&data, &tag),
        "an owner that may run keeps its record"
    );
    assert!(audit_lines(&data).is_empty());
    let shown = notices();
    assert!(
        shown.len() == 1 && shown[0].contains("owner_unknown"),
        "{shown:?}"
    );
    drop(grants);
    unplant(&data, &tag);
}

#[test]
fn stale_removal_writes_its_audit_line_before_any_change() {
    let data = data_dir("stale-audit-first");
    let tag = unique_tag("wefton-acl-audit-first");
    let sid = stale_with_traverse(&data, &tag);
    let blocked = block_audit(&data);
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect("not blocked");
    assert!(record_exists(&data, &tag), "no audit, no removal");
    assert_ne!(
        platform_effective_rights(&data, &sid).unwrap(),
        0,
        "the traverse entry is not removed unaudited"
    );
    assert!(
        !crate::win_mxc_os::no_leftovers(&tag),
        "the profile is not deleted unaudited"
    );
    let shown = notices();
    assert!(
        shown.len() == 1 && shown[0].contains("audit_write_failed"),
        "{shown:?}"
    );
    drop(grants);
    std::fs::remove_dir(&blocked).expect("unblock the audit file");
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "again")).expect("not blocked");
    assert!(!record_exists(&data, &tag));
    assert_eq!(platform_effective_rights(&data, &sid).unwrap(), 0);
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["action"], "grant.stale_record_removal");
    assert_eq!(notices().len(), 1);
    drop(grants);
    wait_no_leftovers(&tag);
    unplant(&data, &tag);
}

#[test]
fn interrupted_stale_removal_is_finished_and_audited_once() {
    let data = data_dir("stale-resume");
    let tag = unique_tag("wefton-acl-resume");
    let sid = stale_with_traverse(&data, &tag);
    let name = ledger_name(&data, &tag);
    let owner = record_owner(&data, &tag);
    // The state a crash leaves after the first line, the entry and the profile are done.
    let dir = pinned_ledger_dir(&data, false)
        .expect("ledger")
        .expect("dir");
    super::stale::append_audit(
        &dir,
        serde_json::json!({
            "action": "grant.stale_record_removal",
            "record": name,
            "profile": tag,
            "ownerPid": owner.pid,
            "ownerCreation": owner.creation,
        }),
    )
    .expect("first line of the interrupted removal");
    drop(dir);
    let handle = platform_open_no_follow(&data).expect("data folder");
    let traverse = AccessClass::MetadataTraverse;
    assert!(matches!(
        win_impl::remove_exact_handle(&handle, &sid, traverse.mask(), traverse.inherit_for(true)),
        RemoveResult::Removed(_)
    ));
    drop(handle);
    crate::win_mxc_os::delete_profile(&tag);
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect("not blocked");
    assert!(
        !record_exists(&data, &tag),
        "the retry finishes the removal"
    );
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["action"], "grant.stale_record_removal");
    assert_eq!(lines[1]["action"], "grant.stale_record_removal_resumed");
    assert_eq!(lines[1]["record"], name.as_str());
    assert_eq!(notices().len(), 1);
    drop(grants);
    unplant(&data, &tag);
}

#[test]
fn stale_removal_finishes_when_the_profile_is_already_gone() {
    let data = data_dir("stale-no-profile");
    let tag = unique_tag("wefton-acl-no-profile");
    let sid = stale_with_traverse(&data, &tag);
    crate::win_mxc_os::delete_profile(&tag);
    clear_notices();
    let grants = WinSpaceGrants::acquire(fresh_spec(&data, "fresh")).expect("not blocked");
    assert!(!record_exists(&data, &tag));
    assert_eq!(platform_effective_rights(&data, &sid).unwrap(), 0);
    assert_eq!(audit_lines(&data).len(), 1);
    assert_eq!(notices().len(), 1);
    drop(grants);
    unplant(&data, &tag);
}

#[test]
fn clear_of_an_invalid_record_reports_every_entry_it_could_not_confirm() {
    let data = data_dir("clear-invalid");
    let outside_root = data_dir("clear-invalid-outside");
    let outside = subdir(&outside_root, "elsewhere");
    let drive = ('D'..='Z')
        .rev()
        .find(|letter| std::fs::symlink_metadata(format!("{letter}:\\")).is_err())
        .expect("a drive letter that is not present");
    let missing = PathBuf::from(format!("{drive}:\\wefton-grant\\folder"));
    let tag = unique_tag("wefton-acl-clear-invalid");
    plant_raw_ledger(
        &data,
        &tag,
        &[],
        dead_owner(),
        &[
            (
                outside.clone(),
                capture_identity(&outside).expect("identity"),
                AccessClass::ReadWrite,
            ),
            (
                missing.clone(),
                ObjectIdentity {
                    volume_serial: 1,
                    file_id: 2,
                    is_dir: true,
                },
                AccessClass::ReadWrite,
            ),
        ],
    );
    let name = ledger_name(&data, &tag);
    let cleared = clear_record(&data, &name).expect("clear");
    let reasons: Vec<(PathBuf, String)> = cleared.not_reached.clone();
    assert!(
        reasons.contains(&(outside.clone(), "outside_data_folder".to_owned())),
        "{reasons:?}"
    );
    assert!(
        reasons.contains(&(missing.clone(), "drive_missing".to_owned())),
        "{reasons:?}"
    );
    assert_eq!(
        cleared.profile_removed, None,
        "an invalid record's profile is not touched"
    );
    let lines = audit_lines(&data);
    let reported = lines
        .last()
        .map(|line| line["notReached"].as_array().map_or(0, Vec::len))
        .unwrap_or(0);
    assert_eq!(reported, 2, "the audit lists both: {lines:?}");
    assert!(!record_exists(&data, &tag));
    unplant(&data, &tag);
    let _ = std::fs::remove_dir_all(&outside_root);
}

fn mirror_action(event: &wefton_state_ports::audit::SanitizedAuditEvent) -> String {
    match wefton_state_ports::audit::sanitized_audit_event_value(event) {
        JsonValue::Object(fields) => match fields.get("action") {
            Some(JsonValue::String(action)) => action.clone(),
            other => panic!("mirror action is not a string: {other:?}"),
        },
        other => panic!("mirror event is not an object: {other:?}"),
    }
}

fn mirror_record(event: &wefton_state_ports::audit::SanitizedAuditEvent) -> String {
    match wefton_state_ports::audit::sanitized_audit_event_value(event) {
        JsonValue::Object(fields) => match fields.get("data") {
            Some(JsonValue::Object(data)) => match data.get("record") {
                Some(JsonValue::String(record)) => record.clone(),
                other => panic!("mirror record is not a string: {other:?}"),
            },
            other => panic!("mirror data is not an object: {other:?}"),
        },
        other => panic!("mirror event is not an object: {other:?}"),
    }
}

#[test]
fn grant_audit_mirror_event_keeps_action_and_record() {
    let event = super::stale::grant_audit_mirror_event(&serde_json::json!({
        "action": super::stale::CLEARED,
        "record": "mirror-shape-probe.json",
    }))
    .expect("mirror event");
    assert_eq!(mirror_action(&event), "grant.record_cleared");
    assert_eq!(mirror_record(&event), "mirror-shape-probe.json");
    let fallback = super::stale::grant_audit_mirror_event(&serde_json::json!({
        "record": "mirror-shape-probe.json",
    }))
    .expect("mirror event");
    assert_eq!(mirror_action(&fallback), "grant.audit");
    assert_eq!(mirror_record(&fallback), "mirror-shape-probe.json");
}

static MIRRORED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

fn record_mirror(
    _root: &Path,
    event: &wefton_state_ports::audit::SanitizedAuditEvent,
) -> Result<(), WeftonError> {
    MIRRORED
        .lock()
        .expect("mirror lock")
        .push((mirror_action(event), mirror_record(event)));
    Ok(())
}

/// Forgets the registered mirror hook when the test ends, even on panic,
/// so the hook never leaks into another test in the same binary.
struct ClearMirrorOnDrop;

impl Drop for ClearMirrorOnDrop {
    fn drop(&mut self) {
        super::stale::clear_grant_audit_mirror();
    }
}

#[test]
fn append_audit_hands_every_line_to_the_registered_mirror() {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let probe = format!(
        "mirror-hook-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let _clear = ClearMirrorOnDrop;
    super::stale::set_grant_audit_mirror(record_mirror);
    let data = data_dir("stale-audit-mirror");
    let dir = pinned_ledger_dir(&data, true)
        .expect("ledger")
        .expect("dir");
    super::stale::append_audit(
        &dir,
        serde_json::json!({"action": super::stale::CLEARED, "record": probe}),
    )
    .expect("append");
    drop(dir);
    let seen = MIRRORED.lock().expect("mirror lock").clone();
    assert!(
        seen.iter()
            .any(|(action, record)| action == "grant.record_cleared" && record == &probe),
        "the mirror saw no line for {probe}: {seen:?}"
    );
    let _ = std::fs::remove_dir_all(&data);
}
