//! ACCEPTANCE: Ledger integrity.
use super::*;

#[test]
fn setup_and_agent_create_ledger_equals_disk_both_directions() {
    let rig = Rig::new("eq");
    std::fs::create_dir_all(rig.data.join("logins").join("codex")).expect("login folder");
    let controls_before = rig.controls();
    let probe_sid = InstallPrefix::new([1, 2, 3])
        .expect("probe")
        .sid_bytes(1000);
    assert_eq!(
        run_restricted_child(&[probe_sid], ("ACL_TEST_CHILD_READ_KEY", &rig.key)),
        0
    );
    rig.setup();
    let created = rig.create("worker-1");
    assert!(
        created["message"]
            .as_str()
            .is_some_and(|m| m.contains("created") && m.contains("已建立")),
        "{created}"
    );
    let rows = rig.ledger();
    let live: Vec<&LedgerRow> = rows
        .iter()
        .filter(|(_, s)| *s == RowState::Done)
        .map(|(r, _)| r)
        .collect();
    assert_eq!(live.len(), rows.len(), "every row is done: {rows:?}");
    let prefix = rig.prefix();
    let e = prefix.sid_text(1000);
    let has = |target: &AclTarget, kind: AclRowKind, sid: Option<&str>, mask: u32, inherit: u8| {
        live.iter().any(|r| {
            wefton_isolation_backends::win_rt_acl::same_target(&r.target, target)
                && r.kind == kind
                && r.sid.as_deref() == sid
                && r.mask == mask
                && r.inherit == inherit
        })
    };
    let file = |p: PathBuf| AclTarget::File(p.to_string_lossy().to_string());
    let space = rig.space("worker-1");
    let a = created["agentSid"].as_str().expect("agent sid").to_string();
    assert_eq!(prefix.rid_of_text(&a), Some(100_000));
    assert!(has(
        &file(space.clone()),
        AclRowKind::Allow,
        Some(&a),
        0x001f_01ff,
        3
    ));
    assert!(has(&file(space.clone()), AclRowKind::Label, None, 1, 3));
    assert!(has(
        &file(rig.data.clone()),
        AclRowKind::Allow,
        Some(&e),
        0x0010_00a1,
        0
    ));
    assert!(has(
        &file(rig.data.join("spaces")),
        AclRowKind::Allow,
        Some(&e),
        0x0010_00a1,
        0
    ));
    assert!(has(
        &file(rig.data.join("runtimes")),
        AclRowKind::Allow,
        Some(&e),
        0x0012_00a9,
        3
    ));
    assert!(has(
        &file(rig.root.clone()),
        AclRowKind::Allow,
        Some(&e),
        0x0010_00a0,
        0
    ));
    let l = prefix.sid_text(2000);
    assert!(has(
        &file(rig.data.join("logins").join("codex")),
        AclRowKind::Allow,
        Some(&l),
        0x0013_01bf,
        3
    ));
    let key = AclTarget::RegistryKey(rig.key.clone());
    assert!(
        has(&key, AclRowKind::Deny, Some(&e), 0x000f_003f, 2),
        "deny-regkey row"
    );
    assert!(rig.ledger_bytes().windows(11).any(|w| w == b"deny-regkey"));
    assert_ledger_equals_disk(&rig);
    let stores = StoreCatalogue::new(default_store_roots(&|n| std::env::var(n).ok()));
    for row in rows
        .iter()
        .map(|(r, _)| r)
        .filter(|r| r.kind == AclRowKind::Allow)
    {
        if let AclTarget::File(p) = &row.target {
            assert!(
                !stores.on_or_under(p) && (row.inherit == 0 || !stores.any_under(p)),
                "{p}"
            );
        }
    }
    for entry in std::fs::read_dir(rig.data.join("control")).expect("control") {
        let path = entry.expect("entry").path();
        let target = AclTarget::File(path.to_string_lossy().to_string());
        assert!(prefix_aces(&prefix, &target).is_empty(), "{path:?}");
    }
    assert!(prefix_aces(&prefix, &file(rig.data.join("control"))).is_empty());
    assert_eq!(rig.controls(), controls_before);
    assert_eq!(
        run_restricted_child(&[rig.sid(1000)], ("ACL_TEST_CHILD_READ_KEY", &rig.key)),
        5
    );
    let before = rig.ledger_bytes();
    let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
    assert_eq!((code, json["rowsWritten"].as_u64()), (0, Some(0)), "{json}");
    assert_eq!(rig.ledger_bytes(), before);
}

fn crash_then_recover_with_setup(tag: &str, phase: &str) {
    let rig = Rig::new(tag);
    rig.setup();
    let mark = rig.root.join("phase.mark");
    let mut child = wefton_testkit::command_from(std::env::current_exe().expect("exe"))
        .args(["--exact", CRASH_TEST, "--nocapture", "--test-threads=1"])
        .env("ACL_TEST_CRASH_DATA", &rig.data)
        .env("ACL_TEST_CRASH_MARK", &mark)
        .env("ACL_TEST_CRASH_PHASE", phase)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("crash child");
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::fs::read_to_string(&mark).ok().as_deref() != Some(phase) {
        assert!(Instant::now() < deadline, "child never reached {phase}");
        assert!(
            child.try_wait().expect("poll").is_none(),
            "child exited early"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().expect("kill the child at the crash point");
    let _ = child.wait();
    let prefix = rig.prefix();
    let space = AclTarget::File(rig.space("crash-1").to_string_lossy().to_string());
    let owner = wefton_contracts::win_acl_records::RowOwner::Agent("crash-1".into());
    let pending: Vec<(LedgerRow, RowState)> = rig
        .ledger()
        .into_iter()
        .filter(|(r, _)| r.owner == owner)
        .collect();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].1, RowState::Intent, "row written, no done mark");
    let a = pending[0].0.sid.clone().expect("sid");
    let stamped = |prefix: &InstallPrefix| {
        prefix_aces(prefix, &space)
            .iter()
            .any(|(ace, inherited)| !inherited && ace.sid == a && ace.mask == 0x001f_01ff)
    };
    assert_eq!(stamped(&prefix), phase == "ace", "crash state on disk");
    let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["reconcile"]["completed"].as_u64(), Some(1), "{json}");
    assert_eq!(json["rowsWritten"].as_u64(), Some(1), "{json}");
    assert!(
        stamped(&prefix),
        "the recorded ACE is on disk after recovery"
    );
    assert!(
        rig.ledger()
            .iter()
            .filter(|(r, _)| r.owner == owner)
            .all(|(_, s)| *s == RowState::Done)
    );
    let settled = rig.ledger_bytes();
    let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(
        (
            json["reconcile"]["completed"].as_u64(),
            json["reconcile"]["reapplied"].as_u64(),
            json["reconcile"]["retired"].as_u64(),
            json["rowsWritten"].as_u64()
        ),
        (Some(0), Some(0), Some(0), Some(0)),
        "{json}"
    );
    assert_eq!(
        rig.ledger_bytes(),
        settled,
        "a second recovery changes nothing"
    );
    assert_ledger_equals_disk(&rig);
}

#[test]
fn crash_after_intent_before_ace_recovered_by_setup() {
    crash_then_recover_with_setup("crash-intent", "intent");
}

#[test]
fn crash_after_ace_before_done_recovered_by_setup() {
    crash_then_recover_with_setup("crash-ace", "ace");
}

#[test]
fn revoke_all_sweeps_to_zero_and_restores_labels() {
    let rig = Rig::new("revoke");
    std::fs::create_dir_all(rig.data.join("logins").join("codex")).expect("login folder");
    let controls_before = rig.controls();
    rig.setup();
    rig.create("worker-1");
    rig.create("worker-2");
    let labels: Vec<(PathBuf, Option<String>)> = rig
        .ledger()
        .iter()
        .filter(|(r, _)| r.kind == AclRowKind::Label)
        .map(|(r, _)| match &r.target {
            AclTarget::File(p) => (PathBuf::from(p), r.prior.clone()),
            AclTarget::RegistryKey(_) => unreachable!("labels are on folders"),
        })
        .collect();
    assert_eq!(labels.len(), 3, "two spaces and one login folder");
    assert_eq!(
        run_restricted_child(&[rig.sid(1000)], ("ACL_TEST_CHILD_READ_KEY", &rig.key)),
        5
    );
    let (code, json) = rig.wefton(&["sandbox", "revoke", "--all", "--registry-key", &rig.key]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(
        json["remaining"].as_array().map(Vec::len),
        Some(0),
        "{json}"
    );
    assert!(
        json["message"]
            .as_str()
            .is_some_and(|m| m.contains("removed") && m.contains("已移除"))
    );
    let mut targets: Vec<AclTarget> = rig.ledger().into_iter().map(|(r, _)| r.target).collect();
    targets.push(AclTarget::RegistryKey(rig.key.clone()));
    targets.extend(
        rig.ancestors()
            .into_iter()
            .map(|p| AclTarget::File(p.to_string_lossy().to_string())),
    );
    let prefix = rig.prefix();
    for target in &targets {
        let left = prefix_aces(&prefix, target);
        assert!(left.is_empty(), "{target:?}: {left:?}");
    }
    let key = AclTarget::RegistryKey(rig.key.clone());
    assert!(
        rig.ledger()
            .iter()
            .any(|(r, s)| r.target == key && r.kind == AclRowKind::Deny && *s == RowState::Removed)
    );
    assert!(prefix_aces(&prefix, &key).is_empty());
    assert!(rig.ledger().iter().all(|(_, s)| *s == RowState::Removed));
    for (path, prior) in &labels {
        assert_eq!(Some(label_text(path)), prior.clone(), "{path:?}");
    }
    assert_eq!(
        run_restricted_child(&[rig.sid(1000)], ("ACL_TEST_CHILD_READ_KEY", &rig.key)),
        0
    );
    assert_eq!(rig.controls(), controls_before);
}

#[test]
fn launch_boundary_identity_read_leaves_the_ledger_byte_identical() {
    let rig = Rig::new("launch");
    rig.setup();
    rig.create("worker-1");
    let ledger_before = rig.ledger_bytes();
    let record = rig.data.join("control").join("acl-install.json");
    let record_before = std::fs::read(&record).expect("record");
    let ids = ops::launch_identities(&rig.data, "worker-1", None).expect("identities");
    assert_eq!(ids.environment, rig.sid(1000));
    assert_eq!(rig.prefix().rid_of(&ids.agent), Some(100_000));
    let target = ids.space.join("work.txt");
    let code = run_restricted_child(
        &[ids.agent.clone(), ids.environment.clone()],
        ("ACL_TEST_CHILD_WRITE_FILE", &target.to_string_lossy()),
    );
    assert_eq!(code, 0, "the agent token writes in its own space");
    assert!(target.exists());
    let after = rig.ledger_bytes();
    assert_eq!(
        wefton_foundation::sha256_hex(&after),
        wefton_foundation::sha256_hex(&ledger_before),
        "the launch view leaves the ledger byte-identical"
    );
    assert_eq!(std::fs::read(&record).expect("record"), record_before);
    assert!(ops::launch_identities(&rig.data, "nobody", None).is_err());
}

/// Explicit entries with the install SID prefix on `target`.
pub(super) fn explicit_count(rig: &Rig, target: &AclTarget) -> usize {
    prefix_aces(&rig.prefix(), target)
        .into_iter()
        .filter(|(_, inherited)| !inherited)
        .count()
}

/// Writes the DACL of `sddl` on `path`. The install SIDs are minted SIDs that no account lookup
/// resolves, so `icacls` cannot name them.
pub(super) fn set_sddl(path: &Path, sddl: &str, protected: bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows::core::{BOOL, PCWSTR};
    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the strings are NUL-terminated; the descriptor is freed below.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(text.as_ptr()),
            1,
            &mut sd,
            None,
        )
        .unwrap_or_else(|error| panic!("bad SDDL {sddl}: {error}"));
        let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
        let mut dacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted).unwrap();
        let info = DACL_SECURITY_INFORMATION
            | if protected {
                PROTECTED_DACL_SECURITY_INFORMATION
            } else {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            };
        let status = SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            info,
            None,
            None,
            Some(dacl.cast_const()),
            None,
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        assert_eq!(
            status, ERROR_SUCCESS,
            "SetNamedSecurityInfoW {path:?} {sddl}"
        );
    }
}

/// Rewrites the DACL of `path` byte for byte: `edit` gets the raw entries (header, mask, SID)
/// and the result is stored as given, with no merging or canonical ordering by the OS.
fn rewrite_dacl_raw(path: &Path, edit: impl FnOnce(&mut Vec<Vec<u8>>)) {
    let name = wide(&path.to_string_lossy());
    let mut dacl: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut aces = Vec::new();
    // SAFETY: NUL-terminated name, valid out-pointers; the ACL is read within its size and the
    // descriptor is freed once.
    unsafe {
        let status = ffi::GetNamedSecurityInfoW(
            name.as_ptr(),
            1,
            0x4,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        );
        assert_eq!(status, 0, "read {path:?}");
        let head = std::slice::from_raw_parts(dacl.cast::<u8>(), 8);
        let size = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let count = usize::from(u16::from_le_bytes([head[4], head[5]]));
        let bytes = std::slice::from_raw_parts(dacl.cast::<u8>(), size);
        let mut at = 8;
        for _ in 0..count {
            let len = usize::from(u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]));
            aces.push(bytes[at..at + len].to_vec());
            at += len;
        }
        ffi::LocalFree(sd);
    }
    edit(&mut aces);
    let size = 8 + aces.iter().map(Vec::len).sum::<usize>();
    let mut acl = vec![2u8, 0];
    acl.extend_from_slice(&u16::try_from(size).expect("ACL size").to_le_bytes());
    acl.extend_from_slice(&u16::try_from(aces.len()).expect("ACE count").to_le_bytes());
    acl.extend_from_slice(&[0, 0]);
    for ace in &aces {
        acl.extend_from_slice(ace);
    }
    let mut descriptor = [0u64; 8];
    // SAFETY: the descriptor buffer outlives the call and points at the live ACL buffer.
    unsafe {
        let sd = descriptor.as_mut_ptr().cast::<std::ffi::c_void>();
        assert_ne!(ffi::InitializeSecurityDescriptor(sd, 1), 0);
        assert_ne!(
            ffi::SetSecurityDescriptorDacl(sd, 1, acl.as_ptr().cast(), 0),
            0
        );
        assert_ne!(
            ffi::SetFileSecurityW(name.as_ptr(), 0x4, sd),
            0,
            "write {path:?}: error {}",
            ffi::GetLastError()
        );
    }
}

/// The raw explicit entries of `aces` that carry `sid`.
fn raw_entries_of(aces: &[Vec<u8>], sid: &[u8]) -> Vec<usize> {
    (0..aces.len())
        .filter(|&i| aces[i][1] & 0x10 == 0 && aces[i][8..] == *sid)
        .collect()
}

pub(super) struct Quiet;

impl AclProgress for Quiet {
    fn intent_durable(&mut self, _row: &LedgerRow) {}
}

#[test]
fn unrecorded_entry_is_reported_by_doctor_and_never_removed() {
    // An entry with the install SID prefix that no ledger row records is not proven to be
    // this install's own: doctor reports it, and `--fix` leaves it in place.
    let rig = Rig::new("unrecorded");
    rig.setup();
    let ledger_path = rig.data.join("control").join("acl-ledger");
    let without_space = rig.ledger_bytes();
    rig.create("worker-1");
    std::fs::write(&ledger_path, &without_space).expect("roll ledger back");
    let space = AclTarget::File(rig.space("worker-1").to_string_lossy().to_string());
    assert_eq!(explicit_count(&rig, &space), 1);
    for fix in [false, true] {
        let mut args = vec!["doctor", "--registry-key", &rig.key];
        if fix {
            args.push("--fix");
        }
        let (code, json) = rig.wefton(&args);
        assert_ne!(code, 0, "{json}");
        let unrecorded = json["aclLedger"]["unrecorded"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(unrecorded.len(), 1, "{json}");
        assert_eq!(unrecorded[0]["reason"], "acl_unrecorded_ace");
        assert!(
            unrecorded[0]["target"]
                .as_str()
                .is_some_and(|t| t.ends_with("worker-1"))
        );
        assert_eq!(
            json["aclLedger"]["orphans"],
            serde_json::json!([]),
            "{json}"
        );
        assert_eq!(json["aclLedger"]["orphansRemoved"], 0, "{json}");
        assert!(
            json["message"]
                .as_str()
                .is_some_and(|m| m.contains("by hand") && m.contains("帳本")),
            "{json}"
        );
        assert_eq!(
            explicit_count(&rig, &space),
            1,
            "the entry stays (fix={fix})"
        );
    }
}

#[test]
fn closed_row_entry_is_removed_with_fix_one_entry_per_row() {
    // The space's allow row is closed in the ledger while its entry is still on disk, next to a
    // copy that differs only in one more flag bit (the OS merges exact duplicates) and that no
    // row records. `--fix` removes exactly the one entry the closed row identifies; the copy is
    // reported and stays.
    let rig = Rig::new("closed");
    rig.setup();
    rig.create("worker-1");
    let space_dir = rig.space("worker-1");
    let space = AclTarget::File(space_dir.to_string_lossy().to_string());
    let agent = rig.prefix().sid_text(100_000);
    let (row, _) = rig
        .ledger()
        .into_iter()
        .find(|(r, s)| {
            *s == RowState::Done
                && r.kind == AclRowKind::Allow
                && r.sid.as_deref() == Some(agent.as_str())
        })
        .expect("space allow row");
    assert_eq!((row.mask, row.inherit), (0x001f_01ff, 0x03));
    let agent_bytes = rig.sid(100_000);
    rewrite_dacl_raw(&space_dir, |aces| {
        let at = raw_entries_of(aces, &agent_bytes);
        assert_eq!(at.len(), 1);
        let mut copy = aces[at[0]].clone();
        copy[1] |= 0x40;
        aces.insert(at[0] + 1, copy);
    });
    assert_eq!(explicit_count(&rig, &space), 2, "the entry and its copy");
    let mut ledger = std::fs::OpenOptions::new()
        .append(true)
        .open(rig.data.join("control").join("acl-ledger"))
        .expect("ledger");
    std::io::Write::write_all(
        &mut ledger,
        wefton_isolation_backends::win_rt_acl::encode_mark(row.seq, RowState::Removed).as_bytes(),
    )
    .expect("close the row");
    drop(ledger);
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_ne!(code, 0, "{json}");
    assert_eq!(
        json["aclLedger"]["orphans"].as_array().map(Vec::len),
        Some(1),
        "{json}"
    );
    assert_eq!(json["aclLedger"]["orphans"][0]["reason"], "acl_orphan_ace");
    assert_eq!(
        json["aclLedger"]["unrecorded"].as_array().map(Vec::len),
        Some(1),
        "{json}"
    );
    assert_eq!(
        explicit_count(&rig, &space),
        2,
        "doctor without --fix changes nothing"
    );
    let (code, json) = rig.wefton(&["doctor", "--fix", "--registry-key", &rig.key]);
    assert_ne!(
        code, 0,
        "the unrecorded duplicate is still reported: {json}"
    );
    assert_eq!(json["aclLedger"]["orphansRemoved"], 1, "{json}");
    assert_eq!(json["aclLedger"]["readBack"], true, "{json}");
    assert_eq!(
        json["aclLedger"]["orphans"],
        serde_json::json!([]),
        "read back after the repair: {json}"
    );
    let left: Vec<u8> = prefix_aces(&rig.prefix(), &space)
        .into_iter()
        .filter(|(_, inherited)| !inherited)
        .map(|(a, _)| a.flags)
        .collect();
    assert_eq!(left, [0x43], "exactly the recorded entry was removed");
}

#[test]
fn entry_differing_in_a_high_flag_bit_is_not_the_recorded_entry() {
    // Equal SID, mask and inheritance bits, plus one more flag bit: not the recorded entry, so
    // the row is missing on disk and the entry is unrecorded.
    let rig = Rig::new("flagbit");
    rig.setup();
    rig.create("worker-1");
    let space_dir = rig.space("worker-1");
    let space = AclTarget::File(space_dir.to_string_lossy().to_string());
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!((code, json["ok"].as_bool()), (0, Some(true)), "{json}");
    let agent_bytes = rig.sid(100_000);
    rewrite_dacl_raw(&space_dir, |aces| {
        let at = raw_entries_of(aces, &agent_bytes);
        assert_eq!(at.len(), 1);
        aces[at[0]][1] |= 0x40;
    });
    let flags: Vec<u8> = prefix_aces(&rig.prefix(), &space)
        .into_iter()
        .filter(|(_, inherited)| !inherited)
        .map(|(a, _)| a.flags)
        .collect();
    assert_eq!(flags, [0x43], "the entry keeps the extra bit on disk");
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_ne!(code, 0, "{json}");
    assert_eq!(
        json["aclLedger"]["missing"].as_array().map(Vec::len),
        Some(1),
        "{json}"
    );
    assert_eq!(
        json["aclLedger"]["unrecorded"].as_array().map(Vec::len),
        Some(1),
        "{json}"
    );
}
