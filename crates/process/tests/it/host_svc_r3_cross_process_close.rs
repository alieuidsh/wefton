//! ACCEPTANCE:
//! Tests for cross-process Linux process-group
//! liveness verification and close without calling-process OWNED table entry.
#![cfg(target_os = "linux")]

use std::io::BufRead;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_process::tree_supervision::native_tree_supervisor;

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap()
        .trim()
        .to_string()
}

fn start_ticks(pid: u32) -> String {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    text.rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap()
        .to_string()
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "1000".into(),
        data_dir_identity: "/tmp/hsvc-r3".into(),
        project_id: Some("proj-r3".into()),
    }
}

fn deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-r3-close".into(),
        phase: "close".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

fn build_group_tree(pid: u32, start: &str, boot: &str) -> ProcessTreeIdentity {
    let tree_id = format!("process-group:{boot}:{pid}:{start}");
    ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: format!("req-{pid}"),
        scope: scope(),
        reason_code: "session_run".into(),
        tree_id: tree_id.clone(),
        work_identity_ref: "work:run-r3/att-1".into(),
        owner_epoch: 1,
        boot_identity: boot.into(),
        root_pid: pid,
        root_start_identity: start.into(),
        supervision_ref: tree_id.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: tree_id,
        lifecycle_claim_ref: "i04-deadbeef-1".into(),
        backend_invocation_id: "inv-r3".into(),
        launch_version_ref: "v1".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

fn liveness_req(tree: &ProcessTreeIdentity, ms: u64) -> TreeLivenessRequest {
    TreeLivenessRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: "lv-r3".into(),
        scope: tree.scope.clone(),
        reason_code: "session_stop".into(),
        tree: tree.clone(),
        fresh: true,
        deadline: deadline(ms),
    }
}

fn close_req(tree: &ProcessTreeIdentity, mode: TreeCloseMode, ms: u64) -> TreeCloseRequest {
    TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: "cl-r3".into(),
        scope: tree.scope.clone(),
        reason_code: "session_stop".into(),
        tree: tree.clone(),
        mode,
        reason: "session_stop".into(),
        deadline: deadline(ms),
        cancel_ref: String::new(),
    }
}

struct GroupGuard {
    pgid: i32,
    child: Option<std::process::Child>,
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if self.pgid > 1
            && let Some(pid) = rustix::process::Pid::from_raw(self.pgid)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn overall_p1_4_cross_process_liveness_and_close_terminates_live_group_and_confirms_reaped() {
    let sup = native_tree_supervisor(false);
    let boot = boot_id();

    // 1) Live process group (root + sleep descendant) NOT in NativeTreeSupervisor::OWNED.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 300 & echo $!; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn().expect("spawn external process group");
    let pid = child.id();
    let mut guard = GroupGuard {
        pgid: pid as i32,
        child: None,
    };
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let desc_pid: u32 = line.trim().parse().expect("descendant pid");
    let ticks = start_ticks(pid);
    guard.child = Some(child);

    let tree = build_group_tree(pid, &ticks, &boot);

    let live = sup
        .check_fresh_identity(&liveness_req(&tree, 2_000))
        .unwrap();
    assert_eq!(
        live.status,
        TreeLivenessStatus::AliveMatch,
        "external verified process group must probe AliveMatch"
    );
    assert!(
        live.evidence
            .iter()
            .any(|e| e.owned_scope == tree.supervision_ref
                && e.evidence_ref == tree.mechanism_evidence_ref),
        "external liveness must supply matching owned-scope evidence"
    );

    let closed = sup
        .close_tree(&close_req(&tree, TreeCloseMode::Cancel, 3_000))
        .unwrap();
    assert_eq!(
        closed.status,
        TreeCloseStatus::VerifiedDead,
        "cross-process close must terminate verified group and confirm VerifiedDead (got {closed:?})"
    );
    assert_eq!(closed.verified_scopes, vec![tree.supervision_ref.clone()]);
    assert!(closed.unconfirmed_scopes.is_empty());

    // Wait for our test handle to reap root and confirm descendant is also gone.
    if let Some(mut c) = guard.child.take() {
        let _ = c.wait();
    }
    let end = Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{desc_pid}")).exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{desc_pid}")).exists(),
        "descendant in external process group must be gone after close_tree"
    );

    // 2) Already-terminated-and-reaped process group -> liveness Dead, close AlreadyGone!
    let live_dead = sup
        .check_fresh_identity(&liveness_req(&tree, 2_000))
        .unwrap();
    assert_eq!(
        live_dead.status,
        TreeLivenessStatus::Dead,
        "reaped external process group with zero remaining members must probe Dead"
    );
    assert!(!live_dead.evidence.is_empty());

    let already_gone = sup
        .close_tree(&close_req(&tree, TreeCloseMode::Drain, 2_000))
        .unwrap();
    assert_eq!(
        already_gone.status,
        TreeCloseStatus::AlreadyGone,
        "reaped external process group must close as AlreadyGone (got {already_gone:?})"
    );
    assert_eq!(
        already_gone.verified_scopes,
        vec![tree.supervision_ref.clone()]
    );
    assert!(already_gone.unconfirmed_scopes.is_empty());
}

#[test]
fn overall_p1_4_cross_process_refuses_dead_root_with_live_descendant_and_recycled_identity() {
    let sup = native_tree_supervisor(false);
    let boot = boot_id();

    // Subcase A: root exits and is reaped while a descendant remains alive in pgid == root_pid!
    // Dead root alone MUST NOT report Dead or AlreadyGone while descendants survive.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 300 </dev/null >/dev/null 2>&1 & echo $!"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn().expect("spawn short-lived root with survivor");
    let pid = child.id();
    let ticks = start_ticks(pid);
    let _guard = GroupGuard {
        pgid: pid as i32,
        child: None,
    };
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let desc_pid: u32 = line.trim().parse().expect("survivor descendant pid");
    let _ = child.wait(); // Reap root immediately!

    // Confirm root is gone while descendant is still alive in pgid == pid.
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(std::path::Path::new(&format!("/proc/{desc_pid}")).exists());

    let orphan_tree = build_group_tree(pid, &ticks, &boot);
    let live = sup
        .check_fresh_identity(&liveness_req(&orphan_tree, 2_000))
        .unwrap();
    assert_eq!(
        live.status,
        TreeLivenessStatus::Unconfirmed,
        "dead root with live descendant in pgid must stay Unconfirmed, never Dead"
    );
    let close = sup
        .close_tree(&close_req(&orphan_tree, TreeCloseMode::Drain, 1_000))
        .unwrap();
    assert_eq!(
        close.status,
        TreeCloseStatus::CleanupUnconfirmed,
        "dead root with live descendant must refuse cleanup as CleanupUnconfirmed"
    );
    drop(_guard);

    // Subcase B: live process whose start ticks mismatch (recycled PID) -> IdentityMismatch / Refused
    // and the process MUST NOT be signalled!
    let mut cmd2 = Command::new("/bin/sleep");
    cmd2.arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let child2 = cmd2.spawn().expect("spawn bystander");
    let pid2 = child2.id();
    let wrong_ticks = format!("{}", start_ticks(pid2).parse::<u64>().unwrap() + 1);
    let mut guard2 = GroupGuard {
        pgid: pid2 as i32,
        child: Some(child2),
    };
    let mismatched_tree = build_group_tree(pid2, &wrong_ticks, &boot);
    let live2 = sup
        .check_fresh_identity(&liveness_req(&mismatched_tree, 2_000))
        .unwrap();
    assert_eq!(live2.status, TreeLivenessStatus::IdentityMismatch);
    let close2 = sup
        .close_tree(&close_req(&mismatched_tree, TreeCloseMode::Cancel, 1_000))
        .unwrap();
    assert_eq!(close2.status, TreeCloseStatus::Refused);
    assert!(
        guard2.child.as_mut().unwrap().try_wait().unwrap().is_none(),
        "mismatched/recycled PID must never be signalled"
    );
    let _ = SystemTime::now();
}

#[test]
fn crprocess_04_invalid_boot() {
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let child = cmd.spawn().expect("spawn live external bystander");
    let pid = child.id();
    let ticks = start_ticks(pid);
    let mut guard = GroupGuard {
        pgid: pid as i32,
        child: Some(child),
    };
    let sup = native_tree_supervisor(false);

    for bad_boot in [
        "------------------------------------",
        "012345678-9abc-def0-1234-56789abcdef",
        "01234567-89ab-cdef-0123-456789abcde-",
        "zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz",
    ] {
        let tree = build_group_tree(pid, &ticks, bad_boot);
        let live = sup
            .check_fresh_identity(&liveness_req(&tree, 2_000))
            .unwrap();
        assert_eq!(
            live.status,
            TreeLivenessStatus::Unconfirmed,
            "malformed boot {bad_boot:?} must stay Unconfirmed"
        );
        assert!(
            live.evidence.is_empty(),
            "malformed boot {bad_boot:?} must yield no evidence"
        );
        let close = sup
            .close_tree(&close_req(&tree, TreeCloseMode::Cancel, 2_000))
            .unwrap();
        assert!(
            matches!(
                close.status,
                TreeCloseStatus::CleanupUnconfirmed | TreeCloseStatus::Refused
            ),
            "malformed boot {bad_boot:?} must not claim death: {:?}",
            close.status
        );
        assert!(
            guard.child.as_mut().unwrap().try_wait().unwrap().is_none(),
            "bystander must survive malformed boot {bad_boot:?}"
        );
    }

    let real_boot = boot_id();
    let prev_boot = if real_boot == "00000000-0000-0000-0000-000000000001" {
        "00000000-0000-0000-0000-000000000002"
    } else {
        "00000000-0000-0000-0000-000000000001"
    };
    let prev_tree = build_group_tree(pid, &ticks, prev_boot);
    let live_prev = sup
        .check_fresh_identity(&liveness_req(&prev_tree, 2_000))
        .unwrap();
    assert_eq!(live_prev.status, TreeLivenessStatus::Dead);
    assert!(!live_prev.evidence.is_empty());
    let close_prev = sup
        .close_tree(&close_req(&prev_tree, TreeCloseMode::Cancel, 2_000))
        .unwrap();
    assert_eq!(close_prev.status, TreeCloseStatus::AlreadyGone);
    assert!(
        guard.child.as_mut().unwrap().try_wait().unwrap().is_none(),
        "valid previous-boot shortcut must not signal current-boot bystander"
    );
}

#[test]
fn pmg17_group_boot() {
    let sup = native_tree_supervisor(false);
    let child = Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id();
    let ticks = start_ticks(pid);
    let mut guard = GroupGuard {
        pgid: pid as i32,
        child: Some(child),
    };
    for boot in [
        "------------------------------------",
        "0123456789abcdef0123456789abcdef0123",
        "z1234567-89ab-cdef-0123-456789abcdef",
        "short",
    ] {
        let tree = build_group_tree(pid, &ticks, boot);
        assert_eq!(
            sup.check_fresh_identity(&liveness_req(&tree, 1000))
                .unwrap()
                .status,
            TreeLivenessStatus::Unconfirmed
        );
        assert_eq!(
            sup.close_tree(&close_req(&tree, TreeCloseMode::Cancel, 1000))
                .unwrap()
                .status,
            TreeCloseStatus::CleanupUnconfirmed
        );
    }
    let tree = build_group_tree(pid, &ticks, &boot_id().to_ascii_uppercase());
    assert_eq!(
        sup.check_fresh_identity(&liveness_req(&tree, 1000))
            .unwrap()
            .status,
        TreeLivenessStatus::AliveMatch
    );
    let tree = build_group_tree(pid, &ticks, "abc12345-6789-4abc-8123-456789abcdef");
    assert_eq!(
        sup.check_fresh_identity(&liveness_req(&tree, 1000))
            .unwrap()
            .status,
        TreeLivenessStatus::Dead
    );
    assert_eq!(
        sup.close_tree(&close_req(&tree, TreeCloseMode::Cancel, 1000))
            .unwrap()
            .status,
        TreeCloseStatus::AlreadyGone
    );
    assert!(guard.child.as_mut().unwrap().try_wait().unwrap().is_none());
}

#[test]
fn recorded_tree_without_scope_kills_reparented_group_member() {
    // The root `( sleep 20 & echo $! ); exec sleep 8`
    // leads its own group, but the background sleep's middle parent (the
    // subshell) exits at once, so the sleep is reparented away from the
    // root while staying in the root's group. Parent links from the root
    // never reach it; only the group walk does. Closing the recorded
    // tree must still end it, and only then report VerifiedDead.
    let sup = native_tree_supervisor(false);
    let boot = boot_id();
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "( sleep 20 & echo $! ); exec sleep 8"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn().expect("spawn reparenting root");
    let pid = child.id();
    let mut guard = GroupGuard {
        pgid: pid as i32,
        child: None,
    };
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let stray_pid: u32 = line.trim().parse().expect("stray pid");
    let ticks = start_ticks(pid);
    guard.child = Some(child);

    let tree = build_group_tree(pid, &ticks, &boot);
    let closed = sup
        .close_tree(&close_req(&tree, TreeCloseMode::Cancel, 15_000))
        .unwrap();
    assert_eq!(
        closed.status,
        TreeCloseStatus::VerifiedDead,
        "reparented group member must be ended before VerifiedDead (got {closed:?})"
    );
    assert_eq!(closed.verified_scopes, vec![tree.supervision_ref.clone()]);
    assert!(closed.unconfirmed_scopes.is_empty());

    // The stray must really be gone, not just unlisted.
    let end = Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{stray_pid}")).exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{stray_pid}")).exists(),
        "reparented group member {stray_pid} must be gone after close_tree"
    );
}

#[test]
fn recorded_tree_root_gone_names_live_member_and_ends_nothing() {
    // The root is already reaped when the close arrives: its group number
    // may belong to somebody else, so the member is listed and NAMED
    // (`pid:N`), never ended, and the answer is CleanupUnconfirmed.
    let sup = native_tree_supervisor(false);
    let boot = boot_id();
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 60 </dev/null >/dev/null 2>&1 & echo $!"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn().expect("spawn short-lived root with survivor");
    let pid = child.id();
    let ticks = start_ticks(pid);
    let _guard = GroupGuard {
        pgid: pid as i32,
        child: None,
    };
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let survivor: u32 = line.trim().parse().expect("survivor pid");
    let _ = child.wait();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(std::path::Path::new(&format!("/proc/{survivor}")).exists());

    let tree = build_group_tree(pid, &ticks, &boot);
    let closed = sup
        .close_tree(&close_req(&tree, TreeCloseMode::Cancel, 5_000))
        .unwrap();
    assert_eq!(
        closed.status,
        TreeCloseStatus::CleanupUnconfirmed,
        "dead root with a live group member must stay CleanupUnconfirmed (got {closed:?})"
    );
    assert!(
        closed
            .unconfirmed_scopes
            .contains(&format!("pid:{survivor}")),
        "the live member must be named, not just unconfirmed (got {:?})",
        closed.unconfirmed_scopes
    );
    assert!(
        std::path::Path::new(&format!("/proc/{survivor}")).exists(),
        "the named member {survivor} must still live: a gone root ends nothing"
    );
}

#[test]
fn recorded_tree_drain_asks_then_ends_what_is_left() {
    // Three members: a child of the root, one reparented, and one that
    // ignores TERM. Drain asks each, waits, and ends what is left: the
    // answer is VerifiedDead with all of them gone.
    let sup = native_tree_supervisor(false);
    let boot = boot_id();
    for (script, signal) in [
        (
            "sleep 30 & echo $!; ( sleep 30 & echo $! ) & exec sleep 30",
            "SIGTERM",
        ),
        (
            "sleep 30 & echo $!; (trap '' TERM; sleep 30 & echo $!) & exec sleep 30",
            "SIGKILL",
        ),
    ] {
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn root with members");
        let pid = child.id();
        let mut guard = GroupGuard {
            pgid: pid as i32,
            child: None,
        };
        let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
        let members: Vec<u32> = (0..2)
            .map(|_| {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                line.trim().parse().expect("member pid")
            })
            .collect();
        let ticks = start_ticks(pid);
        guard.child = Some(child);

        let tree = build_group_tree(pid, &ticks, &boot);
        let closed = sup
            .close_tree(&close_req(&tree, TreeCloseMode::Drain, 12_000))
            .unwrap();
        assert_eq!(closed.status, TreeCloseStatus::VerifiedDead, "{closed:?}");
        assert_eq!(closed.signal.as_deref(), Some(signal), "{closed:?}");
        for member in members {
            let end = Instant::now() + Duration::from_secs(60);
            let gone = || {
                std::fs::read_to_string(format!("/proc/{member}/stat"))
                    .map_or(true, |stat| stat.contains(") Z ") || stat.contains(") X "))
            };
            while !gone() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(gone(), "member {member} survived");
        }
    }
}
