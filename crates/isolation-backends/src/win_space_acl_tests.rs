use super::testkit::*;
use super::*;

#[test]
fn writer_and_ea() {
    let data = data_dir("writer");
    let worker = subdir(&data, "worker");
    let scratch = subdir(&data, "scratch");
    std::fs::write(worker.join("seed.txt"), b"seed").expect("seed");
    let unrelated = subdir(&data, "unrelated");
    std::fs::write(unrelated.join("secret.txt"), b"secret").expect("secret");
    let owner = owner_live();
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(91);
    #[cfg(not(target_os = "windows"))]
    let spec = make_spec(
        "writer-space",
        sid.clone(),
        vec![
            root_at(&worker, AccessClass::ReadWrite),
            root_at(&scratch, AccessClass::ReadWrite),
        ],
        owner,
        &data,
    );
    #[cfg(not(target_os = "windows"))]
    {
        let err = WinSpaceGrants::acquire(spec).expect_err("no enforcement off Windows");
        assert_eq!(reason_of(&err), "enforcement_unavailable");
        assert!(!ledger_path_for(&data, "writer-space").unwrap().exists());
        unplant(&data, "writer-space");
    }
    #[cfg(target_os = "windows")]
    {
        let tag = unique_tag("wefton-acl-w");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        let spec = make_spec(
            &tag,
            sid.clone(),
            vec![
                root_at(&worker, AccessClass::ReadWrite),
                root_at(&scratch, AccessClass::ReadWrite),
            ],
            owner,
            &data,
        );
        let grants = WinSpaceGrants::acquire(spec).expect("acquire");
        assert_eq!(grants.applied().len(), 2);
        let handle = super::platform_open_no_follow(&worker).expect("open worker");
        let aces = super::platform_read_aces(&handle).expect("read DACL");
        let mut stored: Vec<(u32, u32)> = aces
            .iter()
            .filter(|a| a.kind == AceKind::Allow && a.sid == sid)
            .map(|a| (a.mask, a.flags))
            .collect();
        stored.sort_unstable();
        let mut expected = super::win_impl::grant_storage_shapes(
            AccessClass::ReadWrite.mask(),
            super::INHERIT_DIR,
            true,
        );
        expected.sort_unstable();
        assert_eq!(
            stored, expected,
            "worker DACL must store exactly the space ACE set"
        );
        drop(handle);
        let rights = platform_effective_rights(&worker.join("seed.txt"), &sid).expect("rights");
        assert!(rights & 0x0008 != 0, "READ_EA must be effective");
        let worker_script = format!(
            "echo CD=%CD% & whoami /groups 2>&1 & dir \"seed.txt\" 2>&1 & type \"seed.txt\" 2>&1 & echo MARK_READ & echo hello>\"new.txt\" 2>&1 && echo MARK_WROTE_WORKER || echo MARK_NOWRITE_WORKER & type \"{sec}\" 2>&1 && echo MARK_READ_SECRET || echo MARK_NOREAD_SECRET",
            sec = unrelated.join("secret.txt").display(),
        );
        let out = run_child(&tag, &worker, &worker_script);
        assert!(out.contains("seed"), "writer reads worker: {out}");
        assert!(
            out.contains("MARK_WROTE_WORKER"),
            "writer writes worker: {out}"
        );
        assert!(
            out.contains("MARK_NOREAD_SECRET"),
            "writer cannot read unrelated: {out}"
        );
        assert!(!out.contains("MARK_READ_SECRET"), "no secret leak: {out}");
        assert!(worker.join("new.txt").exists());
        let scratch_script =
            "echo hello>\"new.txt\" && echo MARK_WROTE_SCRATCH || echo MARK_NOWRITE_SCRATCH"
                .to_string();
        let sout = run_child(&tag, &scratch, &scratch_script);
        assert!(
            sout.contains("MARK_WROTE_SCRATCH"),
            "writer writes scratch: {sout}"
        );
        assert!(scratch.join("new.txt").exists());
        crate::win_mxc_os::delete_profile(&tag);
        let _ = std::fs::remove_dir_all(&data);
        wait_no_leftovers(&tag);
    }
}

#[test]
fn reviewer_denials() {
    let data = data_dir("reviewer");
    let copy = subdir(&data, "copy");
    let scratch = subdir(&data, "scratch");
    std::fs::create_dir(copy.join("sub")).expect("sub");
    std::fs::write(copy.join("archive.txt"), b"ARCHIVE-DATA").expect("archive");
    let repo = subdir(&data, "repo");
    std::fs::write(repo.join("code.rs"), b"fn main() {}").expect("repo");
    let owner = owner_live();
    #[cfg(not(target_os = "windows"))]
    let sid = sid_byte(92);
    #[cfg(not(target_os = "windows"))]
    let spec = make_spec(
        "reviewer-space",
        sid.clone(),
        vec![
            root_at(&copy, AccessClass::ReadOnly),
            root_at(&scratch, AccessClass::ReadWrite),
        ],
        owner,
        &data,
    );
    #[cfg(not(target_os = "windows"))]
    {
        let err = WinSpaceGrants::acquire(spec).expect_err("no enforcement off Windows");
        assert_eq!(reason_of(&err), "enforcement_unavailable");
        unplant(&data, "reviewer-space");
    }
    #[cfg(target_os = "windows")]
    {
        let tag = unique_tag("wefton-acl-r");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        let spec = make_spec(
            &tag,
            sid.clone(),
            vec![
                root_at(&copy, AccessClass::ReadOnly),
                root_at(&scratch, AccessClass::ReadWrite),
            ],
            owner,
            &data,
        );
        WinSpaceGrants::acquire(spec).expect("acquire");
        let rights = platform_effective_rights(&copy.join("archive.txt"), &sid).expect("rights");
        assert!(rights & 0x0008 != 0, "READ_EA must be effective");
        assert!(rights & 0x2 == 0, "no write data on copy: {rights:#x}");
        assert!(rights & 0x4 == 0, "no append on copy: {rights:#x}");
        assert!(rights & 0x1_0000 == 0, "no delete on copy: {rights:#x}");
        let copy_script = format!(
            "type \"archive.txt\" & echo MARK_READ & echo N>\"new.txt\" && echo MARK_CREATE || echo MARK_NOCREATE & echo Y>\"archive.txt\" && echo MARK_OVERWRITE || echo MARK_NOOVERWRITE & ren \"archive.txt\" \"renamed.txt\" && echo MARK_RENAME || echo MARK_NORENAME & del \"archive.txt\" && echo MARK_DELETE || echo MARK_NODELETE & echo N>\"sub\\z.txt\" && echo MARK_SUB || echo MARK_NOSUB & type \"{r}\" && echo MARK_REPO || echo MARK_NOREPO",
            r = repo.join("code.rs").display(),
        );
        let out = run_child(&tag, &copy, &copy_script);
        assert!(out.contains("ARCHIVE-DATA"), "reviewer reads copy: {out}");
        for denied in [
            "MARK_NOCREATE",
            "MARK_NOOVERWRITE",
            "MARK_NORENAME",
            "MARK_NODELETE",
            "MARK_NOSUB",
            "MARK_NOREPO",
        ] {
            assert!(out.contains(denied), "reviewer denied ({denied}): {out}");
        }
        for leaked in ["MARK_CREATE", "MARK_OVERWRITE", "MARK_RENAME"] {
            assert!(
                !out.lines().any(|l| l.trim() == leaked),
                "no {leaked} line: {out}"
            );
        }
        let scratch_script =
            "echo W>\"w.txt\" && echo MARK_SCRATCH || echo MARK_NOSCRATCH".to_string();
        let sout = run_child(&tag, &scratch, &scratch_script);
        assert!(
            sout.contains("MARK_SCRATCH"),
            "reviewer writes scratch: {sout}"
        );
        assert_eq!(
            std::fs::read(copy.join("archive.txt")).expect("archive intact"),
            b"ARCHIVE-DATA"
        );
        assert!(!copy.join("new.txt").exists());
        assert!(!copy.join("renamed.txt").exists());
        assert!(scratch.join("w.txt").exists());
        crate::win_mxc_os::delete_profile(&tag);
        let _ = std::fs::remove_dir_all(&data);
        wait_no_leftovers(&tag);
    }
}

#[test]
fn login_pinned() {
    let data = data_dir("login");
    let codex = subdir(&data, "codex");
    let worker = subdir(&data, "worker");
    let owner = owner_live();
    #[cfg(not(target_os = "windows"))]
    {
        for (profile, dir, last) in [("codex-space", &codex, 93u8), ("worker-x", &worker, 94u8)] {
            let spec = make_spec(
                profile,
                sid_byte(last),
                vec![root_at(dir, AccessClass::ReadWrite)],
                owner,
                &data,
            );
            let err = WinSpaceGrants::acquire(spec).expect_err("no enforcement");
            assert_eq!(reason_of(&err), "enforcement_unavailable");
        }
        assert_ne!(
            ledger_path_for(&data, "codex-space").unwrap(),
            ledger_path_for(&data, "worker-x").unwrap(),
            "no permissions shared across spaces"
        );
        unplant(&data, "codex-space");
    }
    #[cfg(target_os = "windows")]
    {
        let codex_tag = unique_tag("wefton-acl-c");
        let worker_tag = unique_tag("wefton-acl-x");
        crate::win_mxc_os::create_profile(&codex_tag).expect("codex profile");
        crate::win_mxc_os::create_profile(&worker_tag).expect("worker profile");
        let codex_sid = profile_sid(&codex_tag).expect("codex sid");
        let worker_sid = profile_sid(&worker_tag).expect("worker sid");
        WinSpaceGrants::acquire(make_spec(
            &codex_tag,
            codex_sid.clone(),
            vec![root_at(&codex, AccessClass::ReadWrite)],
            owner,
            &data,
        ))
        .expect("codex grant");
        WinSpaceGrants::acquire(make_spec(
            &worker_tag,
            worker_sid.clone(),
            vec![root_at(&worker, AccessClass::ReadWrite)],
            owner,
            &data,
        ))
        .expect("worker grant");
        let codex_run = run_child(
            &codex_tag,
            &codex,
            &format!(
                "echo ok>\"ok.txt\" && echo MARK_CODEX_OK || echo MARK_NO_CODEX & echo evil>\"{e}\" && echo MARK_CODEX_EVIL || echo MARK_NO_CODEX_EVIL",
                e = worker.join("evil.txt").display(),
            ),
        );
        assert!(
            codex_run.contains("MARK_CODEX_OK"),
            "codex writes codex dir: {codex_run}"
        );
        assert!(
            codex_run.contains("MARK_NO_CODEX_EVIL"),
            "codex cannot write worker clone: {codex_run}"
        );
        let worker_run = run_child(
            &worker_tag,
            &worker,
            &format!(
                "echo ok>\"ok.txt\" && echo MARK_WORKER_OK || echo MARK_NO_WORKER & echo evil>\"{e}\" && echo MARK_WORKER_EVIL || echo MARK_NO_WORKER_EVIL",
                e = codex.join("evil.txt").display(),
            ),
        );
        assert!(
            worker_run.contains("MARK_WORKER_OK"),
            "worker writes worker dir: {worker_run}"
        );
        assert!(
            worker_run.contains("MARK_NO_WORKER_EVIL"),
            "worker cannot write codex dir: {worker_run}"
        );
        assert!(!worker.join("evil.txt").exists());
        assert!(!codex.join("evil.txt").exists());
        crate::win_mxc_os::delete_profile(&codex_tag);
        crate::win_mxc_os::delete_profile(&worker_tag);
        let _ = std::fs::remove_dir_all(&data);
    }
}

#[test]
fn startup_rollback() {
    let data = data_dir("rollback");
    let a = subdir(&data, "a");
    let b = subdir(&data, "b");
    let c = subdir(&data, "c");
    std::fs::write(c.join("f.txt"), b"original").expect("seed");
    let owner = owner_live();
    let stale = capture_identity(&c.join("f.txt")).expect("identity");
    // Preserve the original inode until the replacement exists, including on Windows.
    std::fs::rename(c.join("f.txt"), c.join("old.txt")).expect("move original");
    std::fs::write(c.join("f.txt"), b"replaced").expect("replace");
    let bad = SpaceRoot {
        path: c.join("f.txt"),
        identity: stale,
        access: AccessClass::ReadWrite,
    };
    #[cfg(not(target_os = "windows"))]
    let (rb_profile, rb_sid) = ("rollback-space".to_string(), sid_byte(95));
    #[cfg(target_os = "windows")]
    let (rb_profile, rb_sid) = {
        let tag = unique_tag("wefton-acl-rb");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        (tag, sid)
    };
    let spec = make_spec(
        &rb_profile,
        rb_sid,
        vec![
            root_at(&a, AccessClass::ReadWrite),
            root_at(&b, AccessClass::ReadWrite),
            bad,
        ],
        owner,
        &data,
    );
    let err = WinSpaceGrants::acquire(spec).expect_err("stale identity must refuse");
    assert_eq!(reason_of(&err), "identity_mismatch");
    assert!(!ledger_path_for(&data, &rb_profile).unwrap().exists());
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::delete_profile(&rb_profile);
    #[cfg(target_os = "windows")]
    {
        let sid = sid_byte(95);
        for dir in [&a, &b] {
            let handle = super::platform_open_no_follow(dir).expect("open");
            let aces = super::platform_read_aces(&handle).expect("read DACL");
            assert!(
                !aces
                    .iter()
                    .any(|ace| ace.kind == AceKind::Allow && ace.sid == sid),
                "no partial ACE may remain"
            );
        }
        let roots = vec![
            root_at(&a, AccessClass::ReadWrite),
            root_at(&b, AccessClass::ReadWrite),
        ];
        let pinned =
            super::win_impl::handles::PinnedPath::absolute(&data, super::win_impl::handles::ATTR)
                .expect("pin");
        let mut checked: Vec<super::CheckedRoot<'_>> = Vec::new();
        for root in &roots {
            checked.push(super::open_and_verify(root, &data, &pinned.leaf).expect("verify"));
        }
        let first = AppliedGrant {
            path: a.clone(),
            identity: capture_identity(&a).expect("id"),
            access: AccessClass::ReadWrite,
            mask: AccessClass::ReadWrite.mask(),
            inherit_flags: AccessClass::ReadWrite.inherit_for(true),
            kind: AceKind::Allow,
        };
        super::platform_apply_ace(&checked[0].handle, &first, &sid).expect("apply one");
        let spec = make_spec(&rb_profile, sid.clone(), Vec::new(), owner, &data);
        let _ = super::rollback_applied(&checked, 1, &spec);
        for dir in [&a, &b] {
            let handle = super::platform_open_no_follow(dir).expect("open");
            let aces = super::platform_read_aces(&handle).expect("read DACL");
            assert!(
                !aces
                    .iter()
                    .any(|ace| ace.kind == AceKind::Allow && ace.sid == sid),
                "rollback must undo the exact space ACE"
            );
        }
    }
    let data2 = data_dir("rollback-ledger");
    let w = subdir(&data2, "w");
    let blocked = ledger_path_for(&data2, "blocked-space").unwrap();
    std::fs::create_dir_all(blocked.parent().expect("parent")).expect("parent");
    std::fs::create_dir(&blocked).expect("block");
    let spec2 = make_spec(
        "blocked-space",
        sid_byte(96),
        vec![root_at(&w, AccessClass::ReadWrite)],
        owner,
        &data2,
    );
    assert!(
        WinSpaceGrants::acquire(spec2).is_err(),
        "durability must refuse"
    );
    unplant(&data, "rollback-space");
    unplant(&data2, "blocked-space");
}

#[test]
fn crash_reconcile() {
    let data = data_dir("crash");
    let worker = subdir(&data, "worker");
    let scratch = subdir(&data, "scratch");
    let live_space = unique_tag("live-space");
    plant_ledger(
        &data,
        &live_space,
        &sid_byte(97),
        owner_live(),
        &[
            (worker.clone(), AccessClass::ReadWrite),
            (scratch.clone(), AccessClass::ReadWrite),
        ],
    );
    let kept = reconcile(&data).expect("reconcile");
    assert!(kept.retained.iter().any(|r| r.reason == "owner_live"));
    assert!(ledger_path_for(&data, &live_space).unwrap().exists());
    let absent_data = data_dir("crash-absent");
    let gone = subdir(&absent_data, "gone");
    let gone_id = capture_identity(&gone).expect("id");
    // Do not let the ledger directory reuse the missing root's inode.
    drop(pinned_ledger_dir(&absent_data, true).expect("ledger directory"));
    std::fs::remove_dir(&gone).expect("remove");
    let dead = dead_owner();
    let absent_space = unique_tag("absent-space");
    plant_raw_ledger(
        &absent_data,
        &absent_space,
        &sid_byte(98),
        dead,
        &[(gone, gone_id, AccessClass::ReadWrite)],
    );
    let cleaned = reconcile(&absent_data).expect("reconcile absent");
    #[cfg(not(target_os = "windows"))]
    {
        assert_eq!(cleaned.cleaned, 1, "absent object must clean: {cleaned:?}");
        assert!(
            !ledger_path_for(&absent_data, &absent_space)
                .unwrap()
                .exists()
        );
    }
    #[cfg(target_os = "windows")]
    {
        assert_eq!(cleaned.cleaned, 0);
        assert!(
            cleaned.retained.iter().any(|r| {
                r.ledger == ledger_name(&absent_data, &absent_space)
                    && r.reason == "job_teardown_unproven"
            }),
            "absent identity established, but no Job evidence: {cleaned:?}"
        );
        assert!(
            ledger_path_for(&absent_data, &absent_space)
                .unwrap()
                .exists()
        );
        use std::process::Command;
        let mut sleeper = Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .expect("sleeper");
        let pid = sleeper.id();
        let creation = process_creation(pid).expect("sleeper creation");
        let tag = unique_tag("wefton-acl-z");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        let spec = make_spec(
            &tag,
            sid.clone(),
            vec![
                root_at(&worker, AccessClass::ReadWrite),
                root_at(&scratch, AccessClass::ReadWrite),
            ],
            OwnerIdentity { pid, creation },
            &data,
        );
        WinSpaceGrants::acquire(spec).expect("acquire under sleeper");
        let live = reconcile(&data).expect("reconcile with live owner");
        assert!(live.retained.iter().any(|r| r.reason == "owner_live"));
        assert!(ledger_path_for(&data, &tag).unwrap().exists());
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        let done = reconcile(&data).expect("reconcile after crash");
        assert_eq!(done.cleaned, 0, "crash has no Job evidence: {done:?}");
        assert_eq!(done.removed_aces, 0, "{done:?}");
        assert!(
            done.retained.iter().any(
                |r| r.ledger == ledger_name(&data, &tag) && r.reason == "job_teardown_unproven"
            )
        );
        assert!(!crate::win_mxc_os::no_leftovers(&tag));
        record_exited_job(&data, &tag);
        let done = reconcile(&data).expect("reconcile with Job evidence");
        assert_eq!(done.cleaned, 1, "{done:?}");
        assert!(done.removed_aces >= 2, "both ACEs removed: {done:?}");
        assert!(!ledger_path_for(&data, &tag).unwrap().exists());
        for dir in [&worker, &scratch] {
            let handle = super::platform_open_no_follow(dir).expect("open");
            let aces = super::platform_read_aces(&handle).expect("read DACL");
            assert!(
                !aces
                    .iter()
                    .any(|a| a.kind == AceKind::Allow && a.sid == sid),
                "crash ACEs must be gone"
            );
        }
        wait_no_leftovers(&tag);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let held = subdir(&data, "held");
        plant_ledger(
            &data,
            "held-space",
            &sid_byte(99),
            dead,
            &[(held.clone(), AccessClass::ReadWrite)],
        );
        let kept = reconcile(&data).expect("reconcile held");
        assert!(
            kept.retained
                .iter()
                .any(|r| r.ledger == ledger_name(&data, "held-space"))
        );
        assert!(ledger_path_for(&data, "held-space").unwrap().exists());
        std::fs::remove_dir(&held).expect("remove held");
        let done = reconcile(&data).expect("reconcile after remove");
        assert_eq!(done.cleaned, 1, "absent object must clean: {done:?}");
    }
    unplant(&data, &live_space);
    unplant(&absent_data, &absent_space);
    unplant(&data, "crash-space");
    unplant(&data, "held-space");
}

#[test]
fn identity_replacement() {
    let data = data_dir("identity");
    let dir = subdir(&data, "root");
    let file = dir.join("f.txt");
    std::fs::write(&file, b"v1").expect("seed");
    let stale = capture_identity(&file).expect("identity");
    // Keep the old object allocated so the replacement has a distinct identity.
    std::fs::rename(&file, dir.join("old.txt")).expect("move original");
    std::fs::write(&file, b"v2").expect("replace");
    #[cfg(not(target_os = "windows"))]
    let (id_profile, id_sid) = ("identity-space".to_string(), sid_byte(100));
    #[cfg(target_os = "windows")]
    let (id_profile, id_sid) = {
        let tag = unique_tag("wefton-acl-id");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        (tag, sid)
    };
    let spec = make_spec(
        &id_profile,
        id_sid,
        vec![SpaceRoot {
            path: file.clone(),
            identity: stale,
            access: AccessClass::ReadWrite,
        }],
        owner_live(),
        &data,
    );
    let err = WinSpaceGrants::acquire(spec).expect_err("replaced object must refuse");
    assert_eq!(reason_of(&err), "identity_mismatch");
    assert_eq!(std::fs::read(&file).expect("untouched"), b"v2");
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::delete_profile(&id_profile);
    let real = subdir(&data, "real");
    let target = subdir(&real, "root");
    #[cfg(target_os = "windows")]
    {
        let link = data.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("mklink");
        assert!(status.success(), "junction must be created");
        let via = link.join("root");
        let link_tag = unique_tag("wefton-acl-link");
        crate::win_mxc_os::create_profile(&link_tag).expect("profile");
        let link_sid = profile_sid(&link_tag).expect("sid");
        let err = WinSpaceGrants::acquire(make_spec(
            &link_tag,
            link_sid,
            vec![SpaceRoot {
                path: via,
                identity: capture_identity(&target).expect("original target identity"),
                access: AccessClass::ReadWrite,
            }],
            owner_live(),
            &data,
        ))
        .expect_err("ancestor link must refuse");
        assert_eq!(reason_of(&err), "ancestor_reparse_refused");
        let _ = std::fs::remove_dir(&link);
        crate::win_mxc_os::delete_profile(&link_tag);
    }
    #[cfg(not(target_os = "windows"))]
    {
        use std::os::unix::fs::symlink;
        let link = data.join("link");
        symlink(&real, &link).expect("symlink");
        let via = link.join("root");
        let err = WinSpaceGrants::acquire(make_spec(
            "link-space",
            sid_byte(101),
            vec![root_at(&via, AccessClass::ReadWrite)],
            owner_live(),
            &data,
        ))
        .expect_err("ancestor link must refuse");
        assert_eq!(reason_of(&err), "ancestor_reparse_refused");
        let _ = std::fs::remove_file(&link);
        let _ = target;
    }
    let outside = data_dir("outside-identity");
    #[cfg(not(target_os = "windows"))]
    let (out_profile, out_sid) = ("outside-space".to_string(), sid_byte(102));
    #[cfg(target_os = "windows")]
    let (out_profile, out_sid) = {
        let tag = unique_tag("wefton-acl-out");
        crate::win_mxc_os::create_profile(&tag).expect("profile");
        let sid = profile_sid(&tag).expect("sid");
        (tag, sid)
    };
    let err = WinSpaceGrants::acquire(make_spec(
        &out_profile,
        out_sid,
        vec![root_at(&outside, AccessClass::ReadWrite)],
        owner_live(),
        &data,
    ))
    .expect_err("outside root must refuse");
    assert_eq!(reason_of(&err), "scope_denied");
    let _ = std::fs::remove_dir_all(&outside);
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::delete_profile(&out_profile);
    unplant(&data, "identity-space");
}

#[test]
fn stale_cleanup_retry() {
    let data = data_dir("stale");
    let worker = subdir(&data, "worker");
    let file = worker.join("held.txt");
    std::fs::write(&file, b"held").expect("seed");
    let stale_space = unique_tag("stale-space");
    #[cfg(not(target_os = "windows"))]
    plant_ledger(
        &data,
        &stale_space,
        &sid_byte(103),
        dead_owner(),
        &[(file.clone(), AccessClass::ReadWrite)],
    );
    #[cfg(target_os = "windows")]
    {
        use crate::win_mxc_os::{acquire_owned_space_grants, terminate_owned_space_job};
        crate::win_mxc_os::create_profile(&stale_space).expect("profile");
        let mut job = wefton_process::win_process::create_job().expect("job");
        let grants = acquire_owned_space_grants(
            make_spec(
                &stale_space,
                profile_sid(&stale_space).expect("SID"),
                vec![root_at(&file, AccessClass::ReadWrite)],
                owner_live(),
                &data,
            ),
            &mut job,
        )
        .expect("bound grant");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let proof = terminate_owned_space_job(&grants, job, deadline).expect("teardown");
        let hidden = worker.join("held.txt.hid");
        std::fs::rename(&file, &hidden).expect("hide granted file");
        let kept = reconcile_with_teardown(&data, &proof).expect("reconcile renamed");
        assert_eq!(kept.cleaned, 0, "renamed removal must not clean: {kept:?}");
        assert!(
            kept.retained
                .iter()
                .any(|r| r.ledger == ledger_name(&data, &stale_space)
                    && r.reason == "identity_unresolved")
        );
        assert!(ledger_path_for(&data, &stale_space).unwrap().exists());
        std::fs::rename(&hidden, &file).expect("restore granted file");
        let done = reconcile_with_teardown(&data, &proof).expect("reconcile after restore");
        assert_eq!(done.cleaned, 1, "retry must clean: {done:?}");
        assert!(done.removed_aces >= 1, "real ACE removed: {done:?}");
        assert!(!ledger_path_for(&data, &stale_space).unwrap().exists());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let kept = reconcile(&data).expect("reconcile held");
        assert!(
            kept.retained
                .iter()
                .any(|r| r.ledger == ledger_name(&data, &stale_space))
        );
        std::fs::remove_file(&file).expect("remove held");
        let done = reconcile(&data).expect("reconcile after remove");
        assert_eq!(done.cleaned, 1, "absent object must clean: {done:?}");
    }
    unplant(&data, &stale_space);
}

// This documents the portable identity limitation when the filesystem reuses an inode.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "known product limitation: inode reuse makes replacement indistinguishable"]
fn portable_identity_rejects_reused_inode() {
    let data = data_dir("inode-reuse-finding");
    let file = data.join("file");
    for _ in 0..100 {
        std::fs::write(&file, b"old").expect("old file");
        let old = capture_identity(&file).expect("old identity");
        std::fs::remove_file(&file).expect("unlink old file");
        std::fs::write(&file, b"new").expect("new file");
        let new = capture_identity(&file).expect("new identity");
        if old.file_id == new.file_id && old.volume_serial == new.volume_serial {
            let _ = std::fs::remove_dir_all(&data);
            assert_ne!(old, new, "replacement reused the old inode");
            return;
        }
        std::fs::remove_file(&file).expect("remove replacement");
    }
    let _ = std::fs::remove_dir_all(&data);
    panic!("filesystem did not reuse an inode in 100 attempts; finding not exercised");
}
