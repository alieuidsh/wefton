use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

use super::testkit::data_dir;

fn unique_tag(prefix: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    super::testkit::track_profile(format!("{prefix}-{}-{n}", std::process::id()))
}

fn reason_of(err: &WeftonError) -> String {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn owner_live() -> OwnerIdentity {
    current_owner_identity().expect("owner identity must be available")
}

fn subdir(parent: &Path, name: &str) -> PathBuf {
    let d = parent.join(name);
    std::fs::create_dir_all(&d).expect("subdir");
    d
}

fn root_at(path: &Path, access: AccessClass) -> SpaceRoot {
    SpaceRoot {
        path: path.to_path_buf(),
        identity: capture_identity(path).expect("identity"),
        access,
    }
}

fn make_spec(
    profile: &str,
    sid: Vec<u8>,
    roots: Vec<SpaceRoot>,
    owner: OwnerIdentity,
    data_root: &Path,
) -> SpaceSpec {
    SpaceSpec {
        profile_name: profile.to_string(),
        sid,
        roots,
        owner,
        space_id: format!("{profile}-space"),
        run_id: format!("{profile}-run"),
        attempt_id: format!("{profile}-attempt"),
        data_root: data_root.to_path_buf(),
    }
}

#[test]
#[cfg(target_os = "windows")]
fn preexisting_ace_refused() {
    let data = data_dir("preexist");
    let worker = subdir(&data, "worker");
    let owner = owner_live();
    let tag = unique_tag("wefton-acl-pre");
    crate::win_mxc_os::create_profile(&tag).expect("profile");
    let sid = profile_sid(&tag).expect("sid");
    let handle = super::platform_open_no_follow(&worker).expect("open");
    let id = handle.identity();
    let grant = AppliedGrant {
        path: worker.clone(),
        identity: id,
        access: AccessClass::ReadWrite,
        mask: AccessClass::ReadWrite.mask(),
        inherit_flags: AccessClass::ReadWrite.inherit_for(true),
        kind: AceKind::Allow,
    };
    super::platform_apply_ace(&handle, &grant, &sid).expect("pre-apply");
    drop(handle);
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&worker, AccessClass::ReadWrite)],
        owner,
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "ambiguous_sid_grant"
    );
    let before =
        platform_read_aces(&platform_open_no_follow(&worker).expect("open")).expect("before");
    let ledger = ledger_path_for(&data, &tag).unwrap();
    let recorded = AppliedGrant {
        access: AccessClass::ReadOnly,
        mask: AccessClass::ReadOnly.mask(),
        ..grant
    };
    let dir = pinned_ledger_dir(&data, true)
        .expect("ledger")
        .expect("dir");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![],
        super::testkit::dead_owner(),
        &data,
    );
    write_ledger(
        &dir,
        ledger.file_name().unwrap().to_str().unwrap(),
        &spec,
        &[recorded],
        None,
    )
    .expect("record differs from foreign ACE");
    drop(dir);
    super::testkit::record_exited_job(&data, &tag);
    for _ in 0..2 {
        let outcome = reconcile(&data).expect("reconcile foreign ACE");
        assert_eq!(outcome.removed_aces, 0);
        assert!(
            outcome
                .retained
                .iter()
                .any(|entry| entry.reason == "unexpected_sid_ace")
        );
        assert!(
            ledger.exists(),
            "unknown same-SID ACE retains recovery evidence"
        );
        let after =
            platform_read_aces(&platform_open_no_follow(&worker).expect("open")).expect("after");
        assert_eq!(after, before, "reconcile preserves the unowned ACL");
    }
    let expected = capture_identity(&worker).expect("id");
    let _ = super::platform_remove_exact(
        &data,
        &worker,
        &expected,
        &sid,
        AccessClass::ReadWrite.mask(),
        AccessClass::ReadWrite.inherit_for(true),
    );
    crate::win_mxc_os::delete_profile(&tag);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
#[cfg(target_os = "windows")]
fn inherited_write_refused() {
    let data = data_dir("inh-write");
    let parent = subdir(&data, "parent");
    let child = subdir(&parent, "child");
    let owner = owner_live();
    let tag = unique_tag("wefton-acl-inh");
    crate::win_mxc_os::create_profile(&tag).expect("profile");
    let sid = profile_sid(&tag).expect("sid");
    let handle = super::platform_open_no_follow(&parent).expect("open");
    let id = handle.identity();
    let grant = AppliedGrant {
        path: parent.clone(),
        identity: id,
        access: AccessClass::ReadWrite,
        mask: AccessClass::ReadWrite.mask(),
        inherit_flags: AccessClass::ReadWrite.inherit_for(true),
        kind: AceKind::Allow,
    };
    super::platform_apply_ace(&handle, &grant, &sid).expect("pre-apply");
    drop(handle);
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&child, AccessClass::ReadOnly)],
        owner,
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "ambiguous_sid_grant"
    );
    let expected = capture_identity(&parent).expect("id");
    let _ = super::platform_remove_exact(
        &data,
        &parent,
        &expected,
        &sid,
        AccessClass::ReadWrite.mask(),
        AccessClass::ReadWrite.inherit_for(true),
    );
    crate::win_mxc_os::delete_profile(&tag);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn profile_children_block_cleanup() {
    use crate::win_mxc_os::{acquire_owned_space_grants, no_leftovers, terminate_owned_space_job};
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_process::win_process::{JobVerification, create_job, verify_job};
    let data = data_dir("children");
    let worker = subdir(&data, "worker");
    let tag = unique_tag("wefton-acl-kid");
    crate::win_mxc_os::create_profile(&tag).expect("profile");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&worker, AccessClass::ReadWrite)],
        owner_live(),
        &data,
    );
    let mut job = create_job().expect("job");
    let grants = acquire_owned_space_grants(spec, &mut job).expect("bind fresh job");
    assert!(job.bind_for_teardown().is_err(), "one binding per Job");
    let ledger = grants.ledger_path();
    let comspec = std::env::var("ComSpec").expect("ComSpec");
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: comspec,
        argv: vec![
            "/C".to_string(),
            "for /l %i in (1,1,2147483647) do set /a x=1 >nul".to_string(),
        ],
        cwd: std::env::temp_dir(),
        environment: wefton_contracts::child_env::ChildEnvironment::new(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "acl-children".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = wefton_process::win_process::spawn_in_job_with_appcontainer(&job, &request, &sid)
        .expect("spawn in profile");
    assert!(
        wefton_process::win_process::is_process_in_job(&job, &child).expect("child membership")
    );
    assert!(
        matches!(verify_job(&job).expect("query"), JobVerification::ActiveProcesses(n) if n > 0)
    );
    let kept = reconcile(&data).expect("reconcile");
    assert_eq!(kept.cleaned, 0);
    assert!(ledger.exists(), "live child must keep the ledger");
    assert!(!no_leftovers(&tag), "profile must still exist");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut unrelated = create_job().expect("unrelated job");
    unrelated.bind_for_teardown().expect("unrelated binding");
    assert!(terminate_owned_space_job(&grants, unrelated, deadline).is_err());
    drop(child);
    let proof = terminate_owned_space_job(&grants, job, deadline).expect("observed empty");
    let done = reconcile_with_teardown(&data, &proof).expect("reconcile after child exit");
    assert_eq!(done.cleaned, 1, "cleanup must converge: {done:?}");
    assert_eq!(done.profiles_cleared, 1);
    assert!(!ledger.exists());
    assert!(no_leftovers(&tag), "profile was removed");
    let handle = super::platform_open_no_follow(&worker).expect("open worker");
    assert!(
        !super::platform_read_aces(&handle)
            .unwrap()
            .iter()
            .any(|a| a.sid == sid)
    );
    drop(handle);
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn expired_job_evidence_keeps_profile_ledger() {
    use crate::win_mxc_os::{
        acquire_owned_space_grants, no_leftovers, terminate_owned_space_job, with_throwaway_profile,
    };
    use std::time::{Duration, Instant};
    let data = data_dir("expired-proof");
    let root = subdir(&data, "root");
    let tag = unique_tag("wefton-acl-expired");
    with_throwaway_profile(&tag, || {
        let spec = make_spec(
            &tag,
            profile_sid(&tag)?,
            vec![root_at(&root, AccessClass::ReadOnly)],
            owner_live(),
            &data,
        );
        let mut job = wefton_process::win_process::create_job()?;
        let grants = acquire_owned_space_grants(spec, &mut job)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let proof = terminate_owned_space_job(&grants, job, deadline)?;
        std::thread::sleep(
            deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
        );
        let kept = reconcile_with_teardown(&data, &proof)?;
        assert_eq!(kept.cleaned, 0);
        assert!(
            grants.ledger_path().exists(),
            "expired proof keeps the ledger"
        );
        assert!(!no_leftovers(&tag), "expired proof keeps the profile");
        Ok(())
    })
    .expect("expired evidence fixture");
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn grant_walk_needs_no_ancestor_write_dac() {
    use win_impl::handles::{ACL_WRITE, ATTR, PinnedPath};
    let outer = data_dir("ancestor-read-only");
    let data = subdir(&outer, "owned");
    let copy = subdir(&data, "copy");
    let scratch = subdir(&data, "scratch");
    drop(PinnedPath::absolute(&outer, ACL_WRITE).expect("initial ancestor WRITE_DAC"));
    let denied = std::process::Command::new("icacls.exe")
        .arg(&outer)
        .args(["/deny", "*S-1-3-4:(WDAC)", "*S-1-1-0:(WDAC)"])
        .output()
        .expect("set ancestor DACL");
    assert!(denied.status.success(), "{denied:?}");
    drop(PinnedPath::absolute(&outer, ATTR).expect("ancestor attribute access"));
    assert!(
        PinnedPath::absolute(&outer, ACL_WRITE).is_err(),
        "ancestor must deny WRITE_DAC"
    );
    let tag = unique_tag("wefton-acl-ancestor");
    crate::win_mxc_os::with_throwaway_profile(&tag, || {
        let spec = make_spec(
            &tag,
            profile_sid(&tag)?,
            vec![
                root_at(&copy, AccessClass::ReadOnly),
                root_at(&scratch, AccessClass::ReadWrite),
            ],
            owner_live(),
            &data,
        );
        let mut job = wefton_process::win_process::create_job()?;
        let grants = crate::win_mxc_os::acquire_owned_space_grants(spec, &mut job)?;
        let proof = crate::win_mxc_os::terminate_owned_space_job(
            &grants,
            job,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )?;
        assert_eq!(reconcile_with_teardown(&data, &proof)?.cleaned, 1);
        Ok(())
    })
    .expect("handle-relative grant under a restricted ancestor");
    std::fs::remove_dir_all(&outer).expect("fixture cleanup");
}

#[test]
#[cfg(target_os = "windows")]
fn rx_ea_effective() {
    let data = data_dir("rxea");
    let runtime = subdir(&data, "runtime");
    std::fs::write(runtime.join("lib.dll"), b"dll").expect("seed");
    let owner = owner_live();
    let tag = unique_tag("wefton-acl-rx");
    crate::win_mxc_os::create_profile(&tag).expect("profile");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&runtime, AccessClass::ReadExecuteEa)],
        owner,
        &data,
    );
    WinSpaceGrants::acquire(spec).expect("acquire");
    let rights = platform_effective_rights(&runtime.join("lib.dll"), &sid).expect("rights");
    assert!(rights & 0x0008 != 0);
    assert!(rights & 0x20 != 0);
    assert!(rights & 0x2 == 0);
    let expected = capture_identity(&runtime).expect("id");
    let _ = super::platform_remove_exact(
        &data,
        &runtime,
        &expected,
        &sid,
        AccessClass::ReadExecuteEa.mask(),
        AccessClass::ReadExecuteEa.inherit_for(true),
    );
    let _ = std::fs::remove_file(ledger_path_for(&data, &tag).expect("ledger"));
    crate::win_mxc_os::delete_profile(&tag);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn acquire_retains_unexpected_ace_after_write() {
    let data = data_dir("unexpected");
    let a = subdir(&data, "a");
    let b = subdir(&data, "b");
    let tag = unique_tag("wefton-acl-unexpected");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![
            root_at(&a, AccessClass::ReadWrite),
            root_at(&b, AccessClass::ReadWrite),
        ],
        owner_live(),
        &data,
    );
    APPLY_DIFFERENT_AT.with(|hook| hook.set(1));
    let result = WinSpaceGrants::acquire(spec);
    APPLY_DIFFERENT_AT.with(|hook| hook.set(usize::MAX));
    assert_eq!(reason_of(&result.unwrap_err()), "grant_failed");
    let aces = |path: &Path| {
        platform_read_aces(&platform_open_no_follow(path).expect("open")).expect("aces")
    };
    assert!(!aces(&a).iter().any(|ace| ace.sid == sid));
    assert!(
        aces(&b).iter().any(|ace| ace.sid == sid),
        "failing DACL was written"
    );
    assert!(
        ledger_path_for(&data, &tag).unwrap().exists(),
        "unexpected ACE requires recovery evidence"
    );
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn exited_process_handle_does_not_authorize_mutation() {
    let data = data_dir("exited-owner");
    let root = subdir(&data, "root");
    let tag = unique_tag("wefton-acl-exited-owner");
    let sid = profile_sid(&tag).expect("sid");
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "exit 259"])
        .spawn()
        .expect("child");
    let pid = child.id();
    child.wait().expect("exit");
    let creation = process_creation(pid).expect("child process handle remains open");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&root, AccessClass::ReadOnly)],
        OwnerIdentity { pid, creation },
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "owner_unconfirmed"
    );
    assert!(!ledger_path_for(&data, &tag).unwrap().exists());
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn pinned_containment_survives_commit_boundary() {
    use std::os::windows::fs::OpenOptionsExt;
    let open_for_delete = |path: &Path| {
        std::fs::OpenOptions::new()
            .access_mode(0x0001_0000)
            .share_mode(7)
            .open(path)
    };
    let data = data_dir("pinned");
    let parent = subdir(&data, "parent");
    let root = parent.join("root.txt");
    std::fs::write(&root, b"fixture").expect("file");
    assert!(
        open_for_delete(&root).is_ok(),
        "host normally has delete access"
    );
    let destination = data_dir("outside-pinned").join("destination");
    let tag = unique_tag("wefton-acl-pinned");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid,
        vec![root_at(&root, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    COMMIT_OBSERVER.with(|hook| {
        hook.replace(Some(Box::new(move || {
            let denied = open_for_delete(&root).expect_err("deny DELETE while pinned");
            assert_eq!(
                denied.raw_os_error(),
                Some(32),
                "pin excludes delete sharing"
            );
            assert!(
                std::fs::rename(&parent, &destination).is_err(),
                "cannot move a DACL target's ancestor"
            );
        })))
    });
    WinSpaceGrants::acquire(spec).expect("pinned acquire");
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn ledger_directory_with_untrusted_ace_refused() {
    let data = data_dir("untrusted-ledger");
    let dir = pinned_ledger_dir(&data, true)
        .expect("create")
        .expect("directory");
    drop(dir);
    let ledger = data.join(LEDGER_DIR);
    let handle = platform_open_no_follow(&ledger).expect("open");
    let sid = profile_sid(&unique_tag("wefton-acl-untrusted")).expect("sid");
    let grant = AppliedGrant {
        path: ledger,
        identity: handle.identity(),
        access: AccessClass::ReadOnly,
        mask: AccessClass::ReadOnly.mask(),
        inherit_flags: 0,
        kind: AceKind::Allow,
    };
    platform_apply_ace(&handle, &grant, &sid).expect("fixture ACE");
    drop(handle);
    assert_eq!(reason_of(&reconcile(&data).unwrap_err()), "policy_denied");
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn wrong_descendant_rights_fail_acquisition_after_write() {
    let data = data_dir("wrong-descendant");
    let root = subdir(&data, "root");
    let file = root.join("child");
    std::fs::write(&file, b"fixture").expect("child");
    let tag = unique_tag("wefton-acl-descendant");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&root, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    win_impl::DESCENDANT_OBSERVER.with(|hook| {
        hook.replace(Some(Box::new(move || {
            let handle = platform_open_no_follow(&file).expect("open");
            let grant = AppliedGrant {
                path: file,
                identity: handle.identity(),
                access: AccessClass::ReadWrite,
                mask: AccessClass::ReadWrite.mask(),
                inherit_flags: 0,
                kind: AceKind::Allow,
            };
            let _ = platform_apply_ace(&handle, &grant, &sid);
            assert!(
                platform_read_aces(&handle)
                    .expect("read")
                    .iter()
                    .any(|a| a.sid == sid && a.mask & 2 != 0)
            );
        })))
    });
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "grant_failed"
    );
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn missing_job_evidence_preserves_profile_ledger() {
    let data = data_dir("unknown-child");
    let root = subdir(&data, "root");
    let tag = unique_tag("wefton-acl-unknown");
    let sid = profile_sid(&tag).expect("sid");
    crate::win_mxc_os::create_profile(&tag).expect("profile");
    let grant = AppliedGrant {
        path: root,
        identity: capture_identity(&data.join("root")).expect("id"),
        access: AccessClass::ReadOnly,
        mask: AccessClass::ReadOnly.mask(),
        inherit_flags: 3,
        kind: AceKind::Allow,
    };
    let spec = make_spec(&tag, sid, vec![], super::testkit::dead_owner(), &data);
    let ledger = ledger_path_for(&data, &tag).expect("ledger");
    let dir = pinned_ledger_dir(&data, true)
        .expect("ledger")
        .expect("dir");
    write_ledger(
        &dir,
        ledger.file_name().unwrap().to_str().unwrap(),
        &spec,
        &[grant],
        None,
    )
    .expect("commit");
    drop(dir);
    let kept = reconcile(&data);
    assert!(
        kept.expect("reconcile")
            .retained
            .iter()
            .any(|r| r.reason == "job_teardown_unproven")
    );
    assert!(ledger.exists(), "missing proof keeps the ledger");
    assert!(
        !crate::win_mxc_os::no_leftovers(&tag),
        "missing proof keeps the profile"
    );
    assert!(crate::win_mxc_os::delete_profile(&tag));
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn foreign_job_evidence_preserves_profile_ledger() {
    use crate::win_mxc_os::{acquire_owned_space_grants, terminate_owned_space_job};
    let data = data_dir("wrong-proof");
    let other = subdir(&data, "other");
    let held = subdir(&data, "held");
    let legitimate = unique_tag("wefton-acl-own");
    let foreign = unique_tag("wefton-acl-foreign");
    crate::win_mxc_os::with_throwaway_profile(&legitimate, || {
        crate::win_mxc_os::with_throwaway_profile(&foreign, || {
            let mut job = wefton_process::win_process::create_job()?;
            let own_grants = acquire_owned_space_grants(
                make_spec(
                    &legitimate,
                    profile_sid(&legitimate)?,
                    vec![root_at(&held, AccessClass::ReadOnly)],
                    owner_live(),
                    &data,
                ),
                &mut job,
            )?;
            let id = job.teardown_id().expect("binding");
            let proof = terminate_owned_space_job(
                &own_grants,
                job,
                std::time::Instant::now() + std::time::Duration::from_secs(60),
            )?;
            let dir = pinned_ledger_dir(&data, true)?.expect("ledger directory");
            let name = super::testkit::ledger_name(&data, &foreign);
            let foreign_spec = make_spec(
                &foreign,
                profile_sid(&foreign)?,
                vec![],
                super::testkit::dead_owner(),
                &data,
            );
            let foreign_grant = AppliedGrant {
                identity: capture_identity(&other)?,
                path: other.clone(),
                access: AccessClass::ReadOnly,
                mask: AccessClass::ReadOnly.mask(),
                inherit_flags: INHERIT_DIR,
                kind: AceKind::Allow,
            };
            let foreign_handle = platform_open_no_follow(&other)?;
            platform_apply_ace(&foreign_handle, &foreign_grant, &foreign_spec.sid)?;
            write_ledger(&dir, &name, &foreign_spec, &[foreign_grant], Some(id))?;
            drop(dir);
            let outcome = reconcile_with_teardown(&data, &proof)?;
            assert!(
                platform_read_aces(&foreign_handle)?
                    .iter()
                    .any(|ace| ace.sid == foreign_spec.sid),
                "owned close must leave the unrelated profile's actual ACL intact"
            );
            assert_eq!(outcome.scanned, 1, "close reads only the bound ledger");
            assert_eq!(
                outcome.cleaned, 1,
                "proof clears only its own grant: {outcome:?}"
            );
            assert_eq!(outcome.profiles_cleared, 1);
            assert!(!own_grants.ledger_path().exists());
            assert!(ledger_path_for(&data, &foreign)?.exists());
            assert!(!crate::win_mxc_os::no_leftovers(&foreign));
            Ok(())
        })
    })
    .expect("borrowed ID is not a proof");
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn reconcile_removes_only_ace_for_bound_profile() {
    let data = data_dir("foreign-ace");
    let file = data.join("fixture.txt");
    std::fs::write(&file, b"fixture").expect("fixture file");
    let tag = unique_tag("wefton-acl-owned");
    let sid = profile_sid(&tag).expect("sid");
    let foreign = profile_sid(&unique_tag("wefton-acl-foreign")).expect("sid");
    super::testkit::plant_ledger(
        &data,
        &tag,
        &sid,
        super::testkit::dead_owner(),
        &[(file.clone(), AccessClass::ReadOnly)],
    );
    let handle = platform_open_no_follow(&file).expect("file");
    let grant = AppliedGrant {
        path: file.clone(),
        identity: handle.identity(),
        access: AccessClass::ReadOnly,
        mask: AccessClass::ReadOnly.mask(),
        inherit_flags: 0,
        kind: AceKind::Allow,
    };
    platform_apply_ace(&handle, &grant, &foreign).expect("foreign allow of the same shape");
    drop(handle);
    super::testkit::record_exited_job(&data, &tag);
    for expected in [1, 0] {
        let outcome = reconcile(&data).expect("reconcile");
        assert_eq!(outcome.removed_aces, expected);
        let aces =
            platform_read_aces(&platform_open_no_follow(&file).expect("open")).expect("DACL");
        assert!(!aces.iter().any(|a| a.sid == sid));
        assert!(aces.iter().any(|a| a.sid == foreign));
    }
    super::testkit::unplant(&data, &tag);
}

#[test]
fn invalid_ledger_never_mutates_first_grant() {
    let data = data_dir("invalid-ledger");
    let file = data.join("owned.txt");
    let other = data.join("other.txt");
    for entry in [&file, &other] {
        std::fs::write(entry, b"fixture").expect("fixture");
    }
    let tag = unique_tag("wefton-acl-binding");
    let sid = profile_sid(&tag).expect("sid");
    let foreign_tag = unique_tag("wefton-acl-foreign-binding");
    let owner = super::testkit::dead_owner();
    super::testkit::plant_ledger(
        &data,
        &tag,
        &sid,
        owner,
        &[
            (file.clone(), AccessClass::ReadOnly),
            (other, AccessClass::ReadOnly),
        ],
    );
    let path = ledger_path_for(&data, &tag).unwrap();
    let valid: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("ledger")).expect("json");
    let cases = [
        (
            "sid_hex",
            serde_json::json!(hex_sid(&profile_sid(&foreign_tag).unwrap())),
        ),
        ("kind", serde_json::json!("deny")),
        ("mask", serde_json::json!(0x4000_0000u32)),
        ("inherit_flags", serde_json::json!(3)),
        ("path", serde_json::json!(data.join(LEDGER_DIR))),
    ];
    let checked =
        || platform_read_aces(&platform_open_no_follow(&file).expect("file")).expect("aces");
    let before = checked();
    for (field, value) in cases {
        let mut invalid = valid.clone();
        if field == "sid_hex" {
            invalid[field] = value;
        } else {
            invalid["grants"][1][field] = value;
        }
        std::fs::write(&path, serde_json::to_vec(&invalid).expect("json")).expect("tamper fixture");
        let outcome = reconcile(&data).expect("retain malformed record");
        assert_eq!(outcome.removed_aces, 0, "{field}");
        assert!(
            outcome
                .retained
                .iter()
                .any(|r| r.reason == "ledger_corrupt"),
            "{field}"
        );
        assert_eq!(checked(), before, "{field} must block the first DACL write");
    }
    super::testkit::unplant(&data, &tag);
}

fn hex_sid(sid: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for byte in sid {
        write!(&mut text, "{byte:02x}").expect("write to String");
    }
    text
}

#[test]
fn ntfs_lookup_distinguishes_moved_and_deleted_ids() {
    use win_impl::handles::{ATTR, IdLookup, PinnedPath, lookup_id};
    let data = data_dir("ntfs-id");
    let sibling = subdir(&data, "sibling");
    let pinned = PinnedPath::absolute(&data, ATTR).expect("local data root");
    let volume = pinned.parents.first().unwrap_or(&pinned.leaf);
    for (name, directory) in [("file", false), ("directory", true)] {
        let source = data.join(name);
        if directory {
            std::fs::create_dir(&source).expect("fixture directory");
        } else {
            std::fs::write(&source, b"fixture").expect("fixture file");
        }
        let id = capture_identity(&source)
            .expect("original identity")
            .file_id;
        let original = lookup_id(volume, id);
        let moved = sibling.join(name);
        std::fs::rename(&source, &moved).expect("move");
        let renamed = lookup_id(volume, id);
        if directory {
            std::fs::remove_dir(moved).expect("delete fixture directory");
            std::fs::create_dir(&source).expect("create replacement");
        } else {
            std::fs::remove_file(moved).expect("delete fixture file");
            std::fs::write(&source, b"replacement").expect("create replacement");
        }
        let deleted = lookup_id(volume, id);
        assert_eq!(
            (original, renamed, deleted),
            (IdLookup::Present, IdLookup::Present, IdLookup::Absent),
            "{name}"
        );
    }
    drop(pinned);
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

/// Give `path` the owner-only ACL the product writes for private files and folders: a protected
/// DACL with one full-access entry for the current user, who also owns it.
#[allow(unsafe_code)]
fn make_owner_only(path: &Path, is_dir: bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SetEntriesInAclW,
        SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACE_FLAGS, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID,
    };
    use windows::core::{PCWSTR, PWSTR};
    let mut user = super::store::current_user_sid().expect("current user");
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the SID, path and ACL buffers stay live for the calls; the ACL is freed once.
    unsafe {
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: if is_dir { 0x001F_01FF } else { 0x1000_0000 },
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: ACE_FLAGS(if is_dir { 0x03 } else { 0 }),
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: PWSTR(user.as_mut_ptr().cast()),
            },
        };
        let mut acl: *mut ACL = std::ptr::null_mut();
        assert_eq!(
            SetEntriesInAclW(Some(std::slice::from_ref(&entry)), None, &mut acl),
            ERROR_SUCCESS
        );
        let status = SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            Some(PSID(user.as_mut_ptr().cast())),
            None,
            Some(acl as *const ACL),
            None,
        );
        let _ = LocalFree(Some(HLOCAL(acl.cast())));
        assert_eq!(status, ERROR_SUCCESS, "owner-only ACL on {path:?}");
    }
}

fn space_aces(path: &Path, sid: &[u8]) -> usize {
    let handle = platform_open_no_follow(path).expect("open");
    platform_read_aces(&handle)
        .expect("read")
        .iter()
        .filter(|a| a.sid == sid)
        .count()
}

#[test]
fn owner_only_entries_inside_a_granted_folder_stay_private() {
    let data = data_dir("owner-only-inside");
    let root = subdir(&data, "root");
    let shared = root.join("shared.txt");
    std::fs::write(&shared, b"shared").expect("shared file");
    let private_file = root.join("private.txt");
    std::fs::write(&private_file, b"private").expect("private file");
    make_owner_only(&private_file, false);
    let private_dir = subdir(&root, "private-dir");
    let nested = private_dir.join("nested.txt");
    std::fs::write(&nested, b"nested").expect("nested file");
    make_owner_only(&private_dir, true);
    let tag = unique_tag("wefton-acl-owner-only");
    let sid = profile_sid(&tag).expect("sid");
    let probe = sid.clone();
    crate::win_mxc_os::with_throwaway_profile(&tag, || {
        let spec = make_spec(
            &tag,
            probe.clone(),
            vec![root_at(&root, AccessClass::ReadWrite)],
            owner_live(),
            &data,
        );
        let mut job = wefton_process::win_process::create_job()?;
        let grants = crate::win_mxc_os::acquire_owned_space_grants(spec, &mut job)?;
        assert!(space_aces(&shared, &probe) > 0, "ordinary content inherits");
        assert_eq!(space_aces(&private_file, &probe), 0, "owner-only file");
        assert_eq!(space_aces(&private_dir, &probe), 0, "owner-only folder");
        assert_eq!(space_aces(&nested, &probe), 0, "content of it");
        let proof = crate::win_mxc_os::terminate_owned_space_job(
            &grants,
            job,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )?;
        assert_eq!(reconcile_with_teardown(&data, &proof)?.cleaned, 1);
        Ok(())
    })
    .expect("a grant over owner-only content");
    for path in [&root, &shared, &private_file, &private_dir, &nested] {
        assert_eq!(space_aces(path, &sid), 0, "revoked from {path:?}");
    }
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn protected_entry_shared_with_others_still_fails_the_grant() {
    let data = data_dir("protected-shared");
    let root = subdir(&data, "root");
    let file = root.join("child");
    std::fs::write(&file, b"fixture").expect("child");
    make_owner_only(&file, false);
    let granted = std::process::Command::new("icacls.exe")
        .arg(&file)
        .args(["/grant", "*S-1-5-32-545:(R)"])
        .output()
        .expect("share the protected file");
    assert!(granted.status.success(), "{granted:?}");
    let tag = unique_tag("wefton-acl-protected-shared");
    let spec = make_spec(
        &tag,
        profile_sid(&tag).expect("sid"),
        vec![root_at(&root, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "grant_failed"
    );
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn space_entry_on_an_owner_only_file_fails_the_grant() {
    let data = data_dir("owner-only-planted");
    let root = subdir(&data, "root");
    let file = root.join("secret");
    std::fs::write(&file, b"fixture").expect("child");
    make_owner_only(&file, false);
    let tag = unique_tag("wefton-acl-owner-only-planted");
    let sid = profile_sid(&tag).expect("sid");
    let spec = make_spec(
        &tag,
        sid.clone(),
        vec![root_at(&root, AccessClass::ReadOnly)],
        owner_live(),
        &data,
    );
    win_impl::DESCENDANT_OBSERVER.with(|hook| {
        hook.replace(Some(Box::new(move || {
            let handle = platform_open_no_follow(&file).expect("open");
            let grant = AppliedGrant {
                path: file,
                identity: handle.identity(),
                access: AccessClass::ReadOnly,
                mask: AccessClass::ReadOnly.mask(),
                inherit_flags: 0,
                kind: AceKind::Allow,
            };
            platform_apply_ace(&handle, &grant, &sid).expect("plant a space entry");
        })))
    });
    assert_eq!(
        reason_of(&WinSpaceGrants::acquire(spec).unwrap_err()),
        "grant_failed"
    );
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}

#[test]
fn uncalibrated_volume_identity_is_unknown_not_absent() {
    use win_impl::handles::{ACL_READ, IdLookup};
    // Positive control: the scratch volume calibrates, so a live object
    // reads Present through the same calls.
    let data = data_dir("calibrated");
    let file = data.join("f.txt");
    std::fs::write(&file, b"v1").expect("seed");
    let expected = capture_identity(&file).expect("identity");
    let home = win_impl::open_no_follow_with(&data, ACL_READ | 3).expect("volume handle");
    assert_eq!(
        win_impl::handles::lookup_id(&home, expected.file_id),
        IdLookup::Present
    );
    assert_eq!(
        win_impl::identity_state(&home, &expected),
        IdLookup::Present
    );
    // A volume whose filesystem cannot open files by ID fails the
    // object-ID calibration: identity there reads Unknown (fail closed),
    // never Absent. Only drives that prove the failure take part.
    for index in 0..26u32 {
        let root = PathBuf::from(format!("{}:\\", (b'A' + index as u8) as char));
        if std::fs::symlink_metadata(&root).is_err() {
            continue;
        }
        let volume = match win_impl::open_no_follow_with(&root, ACL_READ | 3) {
            Ok(volume) => volume,
            Err(_) => continue,
        };
        if win_impl::handles::lookup_id(&volume, u128::MAX) != IdLookup::Unknown {
            continue;
        }
        let expected = capture_identity(&root).expect("identity");
        assert_eq!(
            win_impl::identity_state(&volume, &expected),
            IdLookup::Unknown
        );
        std::fs::remove_dir_all(&data).expect("fixture cleanup");
        return;
    }
    println!("note: every visible drive calibrates; calibration-failure path untested");
    std::fs::remove_dir_all(&data).expect("fixture cleanup");
}
