use super::testkit::*;
use super::*;

#[test]
fn ledger_roundtrip_and_corrupt() {
    let data = data_dir("ledger");
    let worker = subdir(&data, "worker");
    let roundtrip_space = unique_tag("roundtrip-space");
    plant_ledger(
        &data,
        &roundtrip_space,
        &sid_byte(104),
        owner_live(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let kept = reconcile(&data).expect("reconcile live");
    assert!(kept.retained.iter().any(|r| r.reason == "owner_live"));
    let path = ledger_path_for(&data, &roundtrip_space).unwrap();
    std::fs::write(&path, b"{not json").expect("corrupt");
    let kept = reconcile(&data).expect("reconcile corrupt");
    assert!(kept.retained.iter().any(|r| r.reason == "ledger_corrupt"));
    assert!(path.exists(), "corrupt ledger must survive");
    unplant(&data, &roundtrip_space);
}

#[test]
fn reviewer_access_matrix() {
    use crate::win_paths::{GrantedAccess, LogicalAlias, map_native_paths};
    let data = data_dir("matrix");
    let copy = subdir(&data, "copy");
    let scratch = subdir(&data, "scratch");
    let copy_t = copy.to_string_lossy().into_owned();
    let scratch_t = scratch.to_string_lossy().into_owned();
    let grants = map_native_paths(&reviewer_policy(&copy_t, Some(&scratch_t), |_| {}))
        .expect("sealed reviewer shape");
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].alias, LogicalAlias::Review);
    assert_eq!(grants[0].access, GrantedAccess::ReadOnly);
    assert_eq!(
        grants[0].native_path,
        std::fs::canonicalize(&copy).expect("canon")
    );
    assert_eq!(grants[1].alias, LogicalAlias::Work);
    assert_eq!(grants[1].access, GrantedAccess::Writable);
    assert_eq!(
        grants[1].native_path,
        std::fs::canonicalize(&scratch).expect("canon")
    );
    let denied_cases: Vec<wefton_contracts::platform_policy_records::EffectivePolicy> = vec![
        reviewer_policy(&copy_t, Some(&scratch_t), |p| {
            p.git_metadata_roots = vec![copy_t.clone()];
        }),
        reviewer_policy(&copy_t, Some(&scratch_t), |p| {
            p.data_mounts = vec![scratch_t.clone()];
        }),
        reviewer_policy(&copy_t, Some(&scratch_t), |p| {
            p.reference_roots = vec![scratch_t.clone()];
        }),
        reviewer_policy(&copy_t, Some(&copy_t), |_| {}),
    ];
    for policy in &denied_cases {
        let err = map_native_paths(policy).expect_err("degenerate reviewer shape");
        assert_eq!(reason_of(&err), "policy_denied");
    }
    let mut ro_git = reviewer_policy(&copy_t, Some(&scratch_t), |_| {});
    ro_git.work_access = "ro".to_string();
    ro_git.review_roots = Vec::new();
    ro_git.git_metadata_roots = vec![copy_t.clone()];
    let err = map_native_paths(&ro_git).expect_err("reviewer ro git denied");
    assert_eq!(reason_of(&err), "policy_denied");
    let swapped = reviewer_policy(&copy_t, Some(&scratch_t), |p| {
        p.review_roots = vec![scratch_t.clone(), copy_t.clone()];
    });
    let err = map_native_paths(&swapped).expect_err("swapped roots are not sealed");
    assert_eq!(reason_of(&err), "invalid_input");
    let nested = subdir(&copy, "inner");
    let nested_t = nested.to_string_lossy().into_owned();
    let err = map_native_paths(&reviewer_policy(&copy_t, Some(&nested_t), |_| {}))
        .expect_err("nested scratch");
    assert_eq!(reason_of(&err), "policy_denied");
    let err = map_native_paths(&reviewer_policy(&copy_t, None, |_| {}))
        .expect_err("reviewer+rw without sealed roots");
    assert_eq!(reason_of(&err), "invalid_input");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn spec_validation_edges() {
    let data = data_dir("edges");
    let worker = subdir(&data, "worker");
    let other = subdir(&data, "other");
    let owner = owner_live();
    let edge_space = unique_tag("edge-space");
    #[cfg(target_os = "windows")]
    let edge_sid = profile_sid(&edge_space).expect("sid");
    #[cfg(not(target_os = "windows"))]
    let edge_sid = sid_byte(105);
    let good = || {
        make_spec(
            &edge_space,
            edge_sid.clone(),
            vec![root_at(&worker, AccessClass::ReadWrite)],
            owner,
            &data,
        )
    };
    let mut bad = good();
    bad.profile_name.clear();
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let mut bad = good();
    bad.sid = vec![1, 2, 3];
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let mut bad = good();
    bad.sid = vec![2, 1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0];
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let mut bad = good();
    bad.roots.clear();
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let mut bad = good();
    bad.owner = OwnerIdentity {
        pid: 0,
        creation: 0,
    };
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "owner_unconfirmed"
    );
    let mut bad = good();
    bad.owner = OwnerIdentity {
        pid: owner.pid,
        creation: owner.creation.wrapping_add(1),
    };
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "owner_unconfirmed"
    );
    let mut bad = good();
    bad.sid = vec![1, 2, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0];
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    for name in ["bad/name", "bad\\name", "..", "a:b", "x\0y"] {
        let mut bad = good();
        bad.profile_name = name.to_string();
        assert_eq!(
            reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
            "invalid_input"
        );
    }
    let mut bad = good();
    bad.roots[0].path = PathBuf::from("relative/path");
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let id = capture_identity(&worker).expect("id");
    let mut bad = good();
    bad.roots.push(SpaceRoot {
        path: worker.clone(),
        identity: id,
        access: AccessClass::ReadOnly,
    });
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "invalid_input"
    );
    let child = subdir(&worker, "child");
    let mut bad = good();
    bad.roots.push(root_at(&child, AccessClass::ReadOnly));
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "overlapping_grants"
    );
    plant_ledger(
        &data,
        &edge_space,
        &sid_byte(105),
        owner,
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(good()).unwrap_err()),
        "grant_already_held"
    );
    #[cfg(target_os = "windows")]
    let foreign_sid = profile_sid("foreign-space").expect("sid");
    #[cfg(not(target_os = "windows"))]
    let foreign_sid = sid_byte(106);
    let mut foreign = make_spec(
        "foreign-space",
        foreign_sid,
        vec![root_at(&other, AccessClass::ReadWrite)],
        owner,
        &data,
    );
    foreign.roots.push(SpaceRoot {
        path: worker.clone(),
        identity: id,
        access: AccessClass::ReadOnly,
    });
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(foreign).unwrap_err()),
        "overlapping_grants"
    );
    let ledger_dir = data.join("win-space-acl");
    #[cfg(target_os = "windows")]
    let ledger_sid = profile_sid("ledger-space").expect("sid");
    #[cfg(not(target_os = "windows"))]
    let ledger_sid = sid_byte(107);
    let bad = make_spec(
        "ledger-space",
        ledger_sid,
        vec![root_at(&ledger_dir, AccessClass::ReadWrite)],
        owner,
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(bad).unwrap_err()),
        "scope_denied"
    );
    unplant(&data, &edge_space);
}

struct HookGuard;

impl HookGuard {
    fn set(fail_at: usize, bypass: bool) -> Self {
        super::APPLY_FAIL_AT.with(|c| c.set(fail_at));
        super::ENFORCE_BYPASS.with(|c| c.set(bypass));
        HookGuard
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        super::APPLY_FAIL_AT.with(|c| c.set(usize::MAX));
        super::ENFORCE_BYPASS.with(|c| c.set(false));
    }
}

#[test]
fn acquire_rollback_retains_ledger() {
    let data = data_dir("rollback-acquire");
    let a = subdir(&data, "a");
    let b = subdir(&data, "b");
    let owner = owner_live();
    #[cfg(not(target_os = "windows"))]
    {
        let _guard = HookGuard::set(1, true);
        let spec = make_spec(
            "rollback-acquire-space",
            sid_byte(108),
            vec![
                root_at(&a, AccessClass::ReadWrite),
                root_at(&b, AccessClass::ReadWrite),
            ],
            owner,
            &data,
        );
        let err = WinSpaceGrants::acquire(spec).expect_err("injected failure");
        assert_eq!(reason_of(&err), "grant_failed");
        assert!(
            ledger_path_for(&data, "rollback-acquire-space")
                .unwrap()
                .exists()
        );
    }
    #[cfg(target_os = "windows")]
    {
        let tag = unique_tag("wefton-acl-rb");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        let _guard = HookGuard::set(1, false);
        let spec = make_spec(
            &tag,
            sid.clone(),
            vec![
                root_at(&a, AccessClass::ReadWrite),
                root_at(&b, AccessClass::ReadWrite),
            ],
            owner,
            &data,
        );
        let err = WinSpaceGrants::acquire(spec).expect_err("injected failure");
        assert_eq!(reason_of(&err), "grant_failed");
        assert!(!ledger_path_for(&data, &tag).unwrap().exists());
        for dir in [&a, &b] {
            let handle = super::platform_open_no_follow(dir).expect("open");
            let aces = super::platform_read_aces(&handle).expect("read");
            assert!(
                !aces
                    .iter()
                    .any(|a| a.kind == AceKind::Allow && a.sid == sid)
            );
        }
        crate::win_mxc_os::delete_profile(&tag);
    }
    unplant(&data, "rollback-acquire-space");
}

#[test]
fn ledger_lock_excludes() {
    let data = data_dir("lock-excl");
    let root = subdir(&data, "root");
    let tag = unique_tag("lock-excl");
    #[cfg(target_os = "windows")]
    let sid = profile_sid(&tag).expect("sid");
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(108);
    let spec = make_spec(
        &tag,
        sid,
        vec![root_at(&root, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    let contender = spec.clone();
    let ledger = ledger_path_for(&data, &tag).unwrap();
    super::COMMIT_OBSERVER.with(|hook| {
        hook.replace(Some(Box::new(move || {
            assert!(ledger.exists(), "commit completed before apply");
            let blocked =
                std::thread::spawn(move || WinSpaceGrants::acquire(contender).unwrap_err())
                    .join()
                    .expect("contender");
            assert_eq!(reason_of(&blocked), "reconcile_in_progress");
        })))
    });
    let _guard = HookGuard::set(0, true);
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "grant_failed"
    );
    unplant(&data, &tag);
}

#[test]
fn durability_failure_precedes_apply() {
    let data = data_dir("durability");
    let worker = subdir(&data, "worker");
    let tag = unique_tag("durability");
    #[cfg(target_os = "windows")]
    let sid = profile_sid(&tag).expect("sid");
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(108);
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&worker, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    let _guard = HookGuard::set(usize::MAX, true);
    DURABILITY_FAIL.with(|flag| flag.set(true));
    let result = WinSpaceGrants::acquire(spec);
    DURABILITY_FAIL.with(|flag| flag.set(false));
    assert_eq!(reason_of(&result.unwrap_err()), "durability_failed");
    assert!(!ledger_path_for(&data, &tag).unwrap().exists());
    let aces =
        platform_read_aces(&platform_open_no_follow(&worker).expect("worker")).expect("aces");
    assert!(!aces.iter().any(|ace| ace.sid == sid));
    unplant(&data, &tag);
}

#[test]
fn ledger_redirection_refused() {
    let data = data_dir("redir");
    let target = data_dir("redir-target");
    let link = data.join("win-space-acl");
    #[cfg(target_os = "windows")]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink");
        assert!(status.success());
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
    }
    let err = reconcile(&data).expect_err("redirected ledger");
    assert_eq!(reason_of(&err), "policy_denied");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn cross_space_ancestry_refused() {
    let data = data_dir("xancestry");
    let parent = subdir(&data, "parent");
    let child = subdir(&parent, "child");
    let owner = owner_live();
    let holder = unique_tag("holder-space");
    plant_ledger(
        &data,
        &holder,
        &sid_byte(109),
        owner,
        &[(parent.clone(), AccessClass::ReadWrite)],
    );
    #[cfg(target_os = "windows")]
    let child_sid = profile_sid("child-space").expect("sid");
    #[cfg(not(target_os = "windows"))]
    let child_sid = sid_byte(110);
    let spec = make_spec(
        "child-space",
        child_sid,
        vec![root_at(&child, AccessClass::ReadOnly)],
        owner,
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "overlapping_grants"
    );
    let sibling = subdir(&data, "sibling");
    let moved = sibling.join("parent");
    std::fs::rename(&parent, &moved).expect("move recorded parent across directories");
    let child = moved.join("child");
    #[cfg(target_os = "windows")]
    let sid = profile_sid("child-space").expect("sid");
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(110);
    let spec = make_spec(
        "child-space",
        sid,
        vec![root_at(&child, AccessClass::ReadOnly)],
        owner,
        &data,
    );
    let moved_error = WinSpaceGrants::acquire(spec.clone()).unwrap_err();
    assert_eq!(reason_of(&moved_error), "overlapping_grants");
    std::fs::create_dir(&parent).expect("replace old path with a different object");
    let replaced_error = WinSpaceGrants::acquire(spec).unwrap_err();
    assert_eq!(reason_of(&replaced_error), "overlapping_grants");
    unplant(&data, &holder);
}

#[test]
fn corrupt_blocks_acquire() {
    let data = data_dir("corrupt-block");
    let worker = subdir(&data, "worker");
    let owner = owner_live();
    let holder = unique_tag("corrupt-holder");
    plant_ledger(
        &data,
        &holder,
        &sid_byte(111),
        owner,
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let path = ledger_path_for(&data, &holder).unwrap();
    std::fs::write(&path, b"{not json").expect("corrupt");
    #[cfg(target_os = "windows")]
    let new_sid = profile_sid("new-space").expect("sid");
    #[cfg(not(target_os = "windows"))]
    let new_sid = sid_byte(112);
    let spec = make_spec(
        "new-space",
        new_sid,
        vec![root_at(&worker, AccessClass::ReadWrite)],
        owner,
        &data,
    );
    let err = WinSpaceGrants::acquire(spec).unwrap_err();
    assert_eq!(reason_of(&err), "grant_record_blocked");
    assert_eq!(
        err.details.get("cause"),
        Some(&JsonValue::String("record_damaged".into()))
    );
    let name = ledger_name(&data, &holder);
    // The way out it names must work on this platform: the clear command on Windows,
    // deleting the record file elsewhere, where the clear command is not available.
    let way_out = if cfg!(target_os = "windows") {
        "wefton sandbox clear-grant".to_owned()
    } else {
        format!("rm {}", path.display())
    };
    assert!(
        err.message.contains(&name) && err.message.contains(&way_out),
        "{way_out}: {}",
        err.message
    );
    assert!(path.exists(), "a damaged record is kept");
    unplant(&data, &holder);
}

#[test]
fn ancestors_require_data_root() {
    let data = data_dir("anc-req");
    let outside = data_dir("outside-anc-req");
    let file = outside.join("f.txt");
    std::fs::write(&file, b"x").expect("seed");
    let tag = unique_tag("outside");
    #[cfg(target_os = "windows")]
    let sid = profile_sid(&tag).expect("sid");
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(112);
    let spec = make_spec(
        &tag,
        sid,
        vec![root_at(&file, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    let err = WinSpaceGrants::acquire(spec).expect_err("outside must fail");
    assert_eq!(reason_of(&err), "scope_denied");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn ledger_file_id_hex() {
    let data = data_dir("fileid-hex");
    let worker = subdir(&data, "worker");
    let space = unique_tag("hex-space");
    plant_ledger(
        &data,
        &space,
        &sid_byte(113),
        owner_live(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let path = ledger_path_for(&data, &space).unwrap();
    let text = std::fs::read_to_string(&path).expect("read");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    let fid = v["grants"][0]["file_id"].as_str().expect("hex string");
    assert_eq!(fid.len(), 32);
    assert!(fid.chars().all(|c| c.is_ascii_hexdigit()));
    unplant(&data, &space);
}

#[test]
fn ledger_kind_persisted() {
    let data = data_dir("kind-persist");
    let worker = subdir(&data, "worker");
    let space = unique_tag("kind-space");
    plant_ledger(
        &data,
        &space,
        &sid_byte(114),
        owner_live(),
        &[(worker.clone(), AccessClass::ReadOnly)],
    );
    let path = ledger_path_for(&data, &space).unwrap();
    let text = std::fs::read_to_string(&path).expect("read");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(v["grants"][0]["kind"].as_str(), Some("allow"));
    unplant(&data, &space);
}

#[test]
fn ledger_semantic_corrupt_retained() {
    let data = data_dir("sem-corrupt");
    let worker = subdir(&data, "worker");
    let space = unique_tag("sem-space");
    plant_ledger(
        &data,
        &space,
        &sid_byte(115),
        owner_live(),
        &[(worker.clone(), AccessClass::ReadWrite)],
    );
    let path = ledger_path_for(&data, &space).unwrap();
    let text = std::fs::read_to_string(&path).expect("read");
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("json");
    v["grants"][0]["path"] = serde_json::Value::String("relative/path".to_string());
    std::fs::write(&path, serde_json::to_vec(&v).expect("json")).expect("write");
    let kept = reconcile(&data).expect("reconcile");
    assert!(kept.retained.iter().any(|r| r.reason == "ledger_corrupt"));
    assert!(path.exists());
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("json");
    v["grants"][0]["mask"] = serde_json::Value::from(1u64 << 40);
    std::fs::write(&path, serde_json::to_vec(&v).expect("json")).expect("write");
    let kept = reconcile(&data).expect("reconcile");
    assert!(kept.retained.iter().any(|r| r.reason == "ledger_corrupt"));
    unplant(&data, &space);
}

#[test]
fn pid_reuse_dead() {
    let data = data_dir("pid-reuse");
    let gone = subdir(&data, "gone");
    let gone_id = capture_identity(&gone).expect("id");
    // Allocate the ledger directory before releasing the deleted directory inode.
    drop(pinned_ledger_dir(&data, true).expect("ledger directory"));
    std::fs::remove_dir(&gone).expect("remove");
    let live = owner_live();
    let reused = OwnerIdentity {
        pid: live.pid,
        creation: live.creation.wrapping_add(1),
    };
    let space = unique_tag("reuse-space");
    plant_raw_ledger(
        &data,
        &space,
        &sid_byte(116),
        reused,
        &[(gone, gone_id, AccessClass::ReadWrite)],
    );
    let done = reconcile(&data).expect("reconcile");
    #[cfg(not(target_os = "windows"))]
    assert_eq!(done.cleaned, 1, "{done:?}");
    #[cfg(target_os = "windows")]
    {
        assert_eq!(done.cleaned, 0);
        assert!(
            done.retained.iter().any(|r| {
                r.ledger == ledger_name(&data, &space) && r.reason == "job_teardown_unproven"
            }),
            "reused PID is not the owner, but no Job evidence: {done:?}"
        );
        assert!(ledger_path_for(&data, &space).unwrap().exists());
    }
    unplant(&data, &space);
}

#[test]
fn access_class_masks() {
    assert_eq!(
        AccessClass::ReadWrite.mask(),
        0x80000000 | 0x40000000 | 0x00010000
    );
    assert_eq!(AccessClass::ReadOnly.mask(), 0x80000000);
    assert_eq!(AccessClass::ReadExecuteEa.mask(), 0x80000000 | 0x20000000);
    assert_eq!(AccessClass::ReadOnly.inherit_for(true), 0x03);
    assert_eq!(AccessClass::ReadOnly.inherit_for(false), 0);
}

#[test]
fn renamed_grant_retained() {
    let data = data_dir("renamed");
    let worker = subdir(&data, "worker");
    let file = worker.join("held.txt");
    std::fs::write(&file, b"held").expect("seed");
    let sibling = subdir(&data, "sibling");
    let space = unique_tag("renamed-space");
    plant_ledger(
        &data,
        &space,
        &sid_byte(117),
        dead_owner(),
        &[(file.clone(), AccessClass::ReadWrite)],
    );
    let name = ledger_name(&data, &space);
    #[cfg(windows)]
    record_exited_job(&data, &space);
    let moved = worker.join("moved.txt");
    std::fs::rename(&file, &moved).expect("rename");
    let assert_retained = || {
        let kept = reconcile(&data).expect("reconcile");
        assert_eq!(kept.removed_aces, 0);
        assert!(
            kept.retained
                .iter()
                .any(|r| r.ledger == name && r.reason == "identity_unresolved")
        );
        assert!(ledger_path_for(&data, &space).unwrap().exists());
    };
    assert_retained();
    std::fs::rename(&moved, sibling.join("moved.txt")).expect("move across directories");
    assert_retained();
    std::fs::write(&file, b"replacement").expect("replace old name");
    assert_retained();
    assert_eq!(std::fs::read(&file).expect("replacement"), b"replacement");
    unplant(&data, &space);
}
