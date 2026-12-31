#![cfg(target_os = "linux")]

#[test]
fn published_timeout_bounds() {
    assert_eq!(
        wefton_process::process_group::drain_grace(),
        std::time::Duration::from_millis(5000)
    );
    assert_eq!(
        wefton_process::kill_tree::taskkill_timeout(),
        std::time::Duration::from_secs(30)
    );
}

#[test]
fn spawn_leads_group_with_exact_environment() {
    use std::io::Read;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::ProcessSpawnRequest;
    struct Guard(wefton_process::reap::Waited);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "/bin/sh".into(),
        argv: vec![
            "-c".into(),
            "printf '%s' \"$TEST_VALUE\"; exec /bin/sleep 30".into(),
        ],
        cwd: std::env::temp_dir(),
        environment: [("TEST_VALUE".into(), "expected".into())]
            .into_iter()
            .collect(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let mut child = Guard(wefton_process::process_group::spawn_group_leader(&request).unwrap());
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.0.id_for_words())).unwrap();
    let fields: Vec<_> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    assert_eq!(fields[2].parse::<u32>().unwrap(), child.0.id_for_words());
    let mut output = [0_u8; 8];
    child
        .0
        .stdout_mut()
        .unwrap()
        .read_exact(&mut output)
        .unwrap();
    assert_eq!(&output, b"expected");
    assert_eq!(
        wefton_process::kill_tree::kill_tree(Some(&mut child.0), false),
        Some(wefton_process::kill_tree::KillScope::Child)
    );
    assert_eq!(wefton_process::kill_tree::kill_tree(None, true), None);
}

use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode,
};
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_process::{kill_tree::KillScope, process_group};

struct GroupGuard {
    child: wefton_process::reap::Waited,
    _dir: tempfile::TempDir,
    descendant: Option<u32>,
    descendant_fd: Option<std::os::fd::OwnedFd>,
}
impl Drop for GroupGuard {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, waitid};
        if let Some(fd) = &self.descendant_fd {
            let _ = rustix::process::pidfd_send_signal(fd, Signal::KILL);
        } else if let Some(id) = i32::try_from(self.child.id_for_words())
            .ok()
            .and_then(Pid::from_raw)
            && waitid(
                WaitId::Pid(id),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            )
            .is_ok()
        {
            let _ = rustix::process::kill_process_group(id, Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for test barrier"
        );
        std::thread::yield_now();
    }
}
fn fixture(script: &str) -> (GroupGuard, ProcessTreeIdentity) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let file = dir.join("grandchild");
    let req = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "/bin/sh".into(),
        argv: vec![
            "-c".into(),
            script.into(),
            "test".into(),
            file.to_str().unwrap().into(),
        ],
        cwd: dir.to_path_buf(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 5000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = process_group::spawn_group_leader(&req).unwrap();
    let mut guard = GroupGuard {
        child,
        _dir: temp,
        descendant: None,
        descendant_fd: None,
    };
    let root = guard.child.id_for_words();
    // The child may already have rewritten its comm to non-UTF-8 (that is the
    // point of crprocess_04), so parse the byte record and only decode the
    // ASCII tail past the last ')'.
    let raw = std::fs::read(format!("/proc/{root}/stat")).unwrap();
    let idx = raw.iter().rposition(|&b| b == b')').unwrap();
    let start = std::str::from_utf8(&raw[idx + 1..])
        .unwrap()
        .split_whitespace()
        .nth(19)
        .unwrap()
        .to_string();
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap()
        .trim()
        .to_string();
    let now = std::time::UNIX_EPOCH + Duration::from_secs(1);
    let identity = ProcessTreeIdentity {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "test".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: None,
        },
        reason_code: "test".into(),
        tree_id: "test".into(),
        work_identity_ref: "test".into(),
        owner_epoch: 1,
        boot_identity: boot,
        root_pid: root,
        root_start_identity: start,
        supervision_ref: "test".into(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "test".into(),
        lifecycle_claim_ref: "test".into(),
        backend_invocation_id: "test".into(),
        launch_version_ref: "test".into(),
        created_at: now,
        last_verified_at: now,
    };
    if script.contains("grandchild") {
        until(|| {
            let pid = std::fs::read_to_string(&file)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            let descriptor = pid
                .and_then(|p| i32::try_from(p).ok())
                .and_then(rustix::process::Pid::from_raw)
                .and_then(|p| {
                    rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty()).ok()
                });
            if descriptor.is_some() {
                guard.descendant = pid;
                guard.descendant_fd = descriptor;
                true
            } else {
                false
            }
        });
    }
    (guard, identity)
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}
fn wait_zombie(pid: u32) {
    until(|| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| {
                s.rsplit_once(')')
                    .map(|(_, tail)| tail.trim_start().starts_with('Z'))
            })
            .unwrap_or(false)
    });
}
const LIVE: &str = "/bin/sleep 3600 & echo $! > \"$1\"; # grandchild\nwait";
const EXIT: &str = "/bin/sleep 3600 & echo $! > \"$1\"; # grandchild\nexit 0";

#[test]
fn cancel_kills_group_and_reports_signal() {
    let (mut guard, tree) = fixture(LIVE);
    let report =
        process_group::close_group(&mut guard.child, TreeCloseMode::Cancel, deadline()).unwrap();
    assert_eq!(report.scope, Some(KillScope::Group));
    assert_eq!(report.exit_code, None);
    assert_eq!(report.signal.as_deref(), Some("SIGKILL"));
    assert!(process_group::live_descendants(&tree).unwrap().is_empty());
    let pid = guard.descendant.unwrap();
    until(|| !std::path::Path::new(&format!("/proc/{pid}")).exists());
}
#[test]
fn exited_unreaped_root_still_cleans_descendant() {
    let (mut guard, tree) = fixture(EXIT);
    wait_zombie(guard.child.id_for_words());
    let report =
        process_group::close_group(&mut guard.child, TreeCloseMode::Drain, deadline()).unwrap();
    assert_eq!(report.scope, Some(KillScope::Group));
    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.signal, None);
    assert!(process_group::live_descendants(&tree).unwrap().is_empty());
}
#[test]
fn closed_group_zombie_member_reads_empty() {
    // A killed descendant that nobody reaped yet is gone, not an error:
    // the group answers only a zombie, so the membership read is empty.
    // (This used to report "group identity unavailable" whenever the
    // reaper had not collected the zombie before the read.)
    use std::os::unix::process::CommandExt;
    let (mut guard, tree) = fixture("exec /bin/sleep 30");
    let root = guard.child.id_for_words();
    // Our own direct child, born into the group's number while its leader
    // still lives (a number without a group cannot be joined).
    let mut sleep = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(root as i32)
        .spawn()
        .unwrap();
    let member = sleep.id();
    assert!(member > 1 && member != root);
    // Kill the member and leave it unreaped: its parent (this test) stays
    // alive, so the zombie is still there for the read below.
    sleep.kill().unwrap();
    wait_zombie(member);
    // Reap the root like a finished close does: the record goes away with
    // the proven-empty group, the zombie member stays.
    guard.child.kill().unwrap();
    guard.child.wait().unwrap();
    assert!(process_group::live_descendants(&tree).unwrap().is_empty());
    sleep.wait().unwrap();
}
#[test]
fn reaped_root_refuses_to_signal_descendant() {
    let (mut guard, _) = fixture(EXIT);
    assert!(guard.child.wait().unwrap().success());
    let failure = process_group::close_group(&mut guard.child, TreeCloseMode::Cancel, deadline())
        .unwrap_err();
    assert_eq!(
        failure.code,
        wefton_foundation::core_error::ErrorCode::IoError
    );
    assert_eq!(
        failure.message,
        "cleanup could not be confirmed because the root was reaped before close"
    );
    assert!(std::path::Path::new(&format!("/proc/{}", guard.descendant.unwrap())).exists());
}
#[test]
fn voluntary_exit_and_deadline() {
    let (mut guard, tree) = fixture("exit 17");
    let report =
        process_group::close_group(&mut guard.child, TreeCloseMode::Drain, deadline()).unwrap();
    assert_eq!(
        (report.scope, report.exit_code, report.signal),
        (None, Some(17), None)
    );
    assert!(process_group::live_descendants(&tree).unwrap().is_empty());
    let (mut guard, _) = fixture("exec /bin/sleep 30");
    let error = process_group::close_group(&mut guard.child, TreeCloseMode::Drain, Instant::now())
        .unwrap_err();
    assert_eq!(error.message, "group cleanup deadline exceeded");
}
#[test]
fn missing_identity_is_an_error() {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    let (mut guard, mut tree) = fixture(LIVE);
    tree.root_start_identity.clear();
    let error = process_group::live_descendants(&tree).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "group identity unavailable");
    assert_eq!(error.details.len(), 2);
    assert_eq!(
        error.details.get("group_id"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(u64::from(
            tree.root_pid
        ))))
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("cleanup_unconfirmed".to_string()))
    );
    process_group::close_group(&mut guard.child, TreeCloseMode::Cancel, deadline()).unwrap();
}
#[test]
fn child_only_leaves_grandchild_alive() {
    let (mut guard, _) = fixture(LIVE);
    assert_eq!(
        wefton_process::kill_tree::kill_tree(Some(&mut guard.child), false),
        Some(KillScope::Child)
    );
    guard.child.wait().unwrap();
    assert!(std::path::Path::new(&format!("/proc/{}", guard.descendant.unwrap())).exists());
}
#[test]
fn kill_tree_group_signal_reaches_descendant() {
    let (mut guard, _) = fixture(LIVE);
    assert_eq!(
        wefton_process::kill_tree::kill_tree(Some(&mut guard.child), true),
        Some(KillScope::Group)
    );
    let pid = guard.descendant.unwrap();
    until(|| !std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn expired_group_spawn_refuses_before_creating_child() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    struct Guard(wefton_process::reap::Waited);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "/bin/sleep".into(),
        argv: vec!["30".into()],
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    match process_group::spawn_group_leader(&request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.message, "process spawn deadline exceeded");
            assert_eq!(error.details.len(), 1);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("deadline".into()))
            );
        }
        Ok(child) => {
            let _guard = Guard(child);
            panic!("expired spawn unexpectedly started");
        }
    }
}

#[test]
fn crprocess_04_opaque_comm() {
    use std::io::{BufRead, Write};
    use std::os::unix::process::CommandExt;
    use wefton_contracts::platform_records::PlatformScope;
    use wefton_contracts::platform_tree_records::{
        ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseStatus,
    };
    use wefton_execution_ports::process::ProcessPort;

    // 1. Unrelated bystander with non-UTF-8 comm containing ')' and 0xff.
    let mut bystander = wefton_process::test_guard::ChildGuard::spawn(
        std::process::Command::new("sh")
            .args([
                "-c",
                r"read ready; printf 'b)\377' > /proc/self/comm; echo ready; read done",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped()),
    )
    .unwrap();
    bystander.stdin_mut().unwrap().write_all(b"go\n").unwrap();
    assert_eq!(
        std::io::BufReader::new(bystander.take_stdout().unwrap())
            .lines()
            .next()
            .unwrap()
            .unwrap(),
        "ready"
    );
    assert!(
        std::fs::read(format!("/proc/{}/stat", bystander.id()))
            .unwrap()
            .contains(&0xff)
    );

    // 2. Local owned group whose root keeps a non-UTF-8 comm containing ')' and 0xff.
    // (No exec: exec would reset comm to the new basename and drop the invalid byte.)
    let (mut guard, tree) = fixture(r"printf 'm)\377' > /proc/self/comm; sleep 30");
    let wait_end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !std::fs::read(format!("/proc/{}/stat", guard.child.id_for_words()))
        .unwrap()
        .contains(&0xff)
    {
        assert!(std::time::Instant::now() < wait_end);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let members = process_group::live_descendants(&tree).unwrap();
    assert!(members.contains(&guard.child.id_for_words()));
    let closed = process_group::close_group(&mut guard.child, TreeCloseMode::Cancel, deadline())
        .expect("local close must succeed despite non-UTF-8 comm");
    assert_eq!(closed.signal.as_deref(), Some("SIGKILL"));
    assert!(process_group::live_descendants(&tree).unwrap().is_empty());
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "unrelated bystander must survive local close"
    );

    // 3. External cross-process group with non-UTF-8 comm while bystander is still alive.
    let mut ext = std::process::Command::new("sh");
    ext.args([
        "-c",
        // No exec: exec would reset comm to the new basename and drop the invalid byte.
        r"printf 'e)\377' > /proc/self/comm; echo ready; sleep 30",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .process_group(0);
    let mut ext_child = ext.spawn().unwrap();
    let ext_pid = ext_child.id();
    assert_eq!(
        std::io::BufReader::new(ext_child.stdout.take().unwrap())
            .lines()
            .next()
            .unwrap()
            .unwrap(),
        "ready"
    );
    let raw_stat = std::fs::read(format!("/proc/{ext_pid}/stat")).unwrap();
    let idx = raw_stat.iter().rposition(|&b| b == b')').unwrap();
    let ticks = std::str::from_utf8(&raw_stat[idx + 1..])
        .unwrap()
        .split_whitespace()
        .nth(19)
        .unwrap()
        .to_string();
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap()
        .trim()
        .to_string();
    let sup = wefton_process::tree_supervision::native_tree_supervisor(false);
    let scope = PlatformScope {
        project_id: Some("crprocess-04".into()),
        user_identity: "test".into(),
        data_dir_identity: "test".into(),
        os: "linux".into(),
    };
    let ref_id = format!("process-group:{boot}:{ext_pid}:{ticks}");
    let ext_tree = ProcessTreeIdentity {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "ext-req".into(),
        tree_id: format!("ext-{ext_pid}"),
        scope: scope.clone(),
        reason_code: "test".into(),
        owner_epoch: 1,
        root_pid: ext_pid,
        root_start_identity: ticks.clone(),
        boot_identity: boot.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        supervision_ref: ref_id.clone(),
        assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::NotApplicable,
        work_identity_ref: "work".into(),
        mechanism_evidence_ref: ref_id,
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "inv".into(),
        launch_version_ref: "v1".into(),
        created_at: std::time::SystemTime::now(),
        last_verified_at: std::time::SystemTime::now(),
    };
    let close_req = TreeCloseRequest {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "ext-close".into(),
        scope,
        reason_code: "cancel".into(),
        tree: ext_tree,
        mode: TreeCloseMode::Cancel,
        reason: "test".into(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "close".into(),
            remaining_ms: 3_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: String::new(),
    };
    let ext_res = sup.close_tree(&close_req).unwrap();
    let _ = ext_child.wait();
    assert_eq!(ext_res.status, TreeCloseStatus::VerifiedDead);
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "unrelated bystander must survive external close"
    );
    drop(bystander);
}

#[test]
fn crprocess_04_rt_exit() {
    use wefton_contracts::platform_tree_records::{TreeCloseRequest, TreeCloseStatus};
    use wefton_execution_ports::process::ProcessPort;

    let sup = wefton_process::tree_supervision::native_tree_supervisor(false);
    let rtmin = libc::SIGRTMIN();
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "/bin/sh".into(),
        argv: vec![
            "-c".into(),
            format!("[ \"$$\" -gt 1 ] && kill -{rtmin} \"$$\""),
        ],
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "rt-spawn".into(),
            phase: "spawn".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let tree = sup.spawn_detached(&request).unwrap();
    let wait_deadline = PlatformDeadline {
        operation_id: "rt-wait".into(),
        phase: "wait".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    };
    let exit = sup
        .wait_exit(&tree, &wait_deadline)
        .expect("wait_exit must represent real-time signal exit")
        .expect("child exited on SIGRTMIN");
    assert_eq!(exit.exit_code, None);
    assert!(
        exit.signal
            .as_deref()
            .is_some_and(|s| s.starts_with("SIGRTMIN")),
        "expected distinct RT signal name, got {:?}",
        exit.signal
    );

    let close_req = TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: "rt-close".into(),
        scope: tree.scope.clone(),
        reason_code: "drain".into(),
        tree: tree.clone(),
        mode: TreeCloseMode::Drain,
        reason: "test".into(),
        deadline: wait_deadline,
        cancel_ref: String::new(),
    };
    let closed = sup.close_tree(&close_req).unwrap();
    assert_eq!(closed.status, TreeCloseStatus::VerifiedDead);
    assert_eq!(closed.exit_code, None);
    assert_eq!(closed.signal, exit.signal);

    let repeat = sup.close_tree(&close_req).unwrap();
    assert_eq!(
        repeat.status,
        TreeCloseStatus::AlreadyGone,
        "repeat close after RT exit must show retired registry (AlreadyGone), got {:?}",
        repeat.status
    );
}
