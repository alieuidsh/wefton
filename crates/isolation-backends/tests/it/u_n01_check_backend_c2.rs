#[path = "../../src/check_supervision.rs"]
mod check_supervision;
#[path = "../../src/check_tree_close_linux.rs"]
mod check_tree_close_linux;

#[path = "../../src/check_cleanup_linux.rs"]
mod check_cleanup_linux;
use check_cleanup_linux::CheckCleanup;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::WeftonError;

#[rustfmt::skip]
fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: PlatformScope { os: "linux".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None }, reason_code: "verify".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH }
}
fn deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "close".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
struct Fake {
    stale: bool,
    closes: AtomicUsize,
}
#[rustfmt::skip]
impl ProcessPort for Fake {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        assert!(request.fresh);
        Ok(TreeLivenessResult { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), status: if self.stale { TreeLivenessStatus::IdentityMismatch } else { TreeLivenessStatus::AliveMatch }, evidence: vec![OwnedScopeEvidence { owned_scope: "scope".into(), evidence_ref: "proof".into(), observed_at: std::time::UNIX_EPOCH }], cause: None })
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Ok(TreeCloseResult { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), status: TreeCloseStatus::VerifiedDead, tree_id: request.tree.tree_id.clone(), verified_scopes: vec![request.tree.supervision_ref.clone()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: None })
    }
}
#[test]
fn held_mount_never_confirms_cleanup_and_retry_does_not_duplicate() {
    let owner = CheckCleanup::default();
    let fake = Fake {
        stale: false,
        closes: AtomicUsize::new(0),
    };
    let identity = tree();
    assert!(owner.reserve("close-a", &identity));
    for _ in 0..2 {
        let result = owner
            .reconcile_owned_check(&fake, "close-a", &identity, &deadline(1000))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        assert_eq!(result.pending_operation_id.as_deref(), Some("close-a"));
        assert!(owner.reserve("close-a", &identity));
        assert!(!owner.reserve("different", &identity));
    }
    assert_eq!(fake.closes.load(Ordering::SeqCst), 2);
    let mut wrong = identity.clone();
    wrong.backend_invocation_id = "other".into();
    assert!(
        owner
            .reconcile_owned_check(&fake, "close-a", &wrong, &deadline(1000))
            .is_none()
    );
    assert!(owner.reserve("close-a", &identity));
}

#[test]
fn reconciliation_stale_identity_retains_operation() {
    let owner = CheckCleanup::default();
    let fake = Fake {
        stale: true,
        closes: AtomicUsize::new(0),
    };
    let identity = tree();
    assert!(owner.reserve("close-a", &identity));
    let result = owner
        .reconcile_owned_check(&fake, "close-a", &identity, &deadline(1000))
        .unwrap();
    assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
    assert!(owner.reserve("close-a", &identity));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 0);
}

#[cfg(target_os = "linux")]
fn real_bwrap_required() -> bool {
    std::env::var("WEFTON_REQUIRE_REAL_BWRAP").is_ok_and(|value| value == "1")
}

/// Skips with `reason` where bubblewrap cannot run; fails where the run
/// requires real bubblewrap.
#[cfg(target_os = "linux")]
fn require_real_or_skip(reason: &str) {
    skip_or_fail(reason, real_bwrap_required());
}

#[cfg(target_os = "linux")]
fn skip_or_fail(reason: &str, required: bool) {
    if required {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but {reason}");
    }
    eprintln!("SKIP: {reason}");
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_native_tree_gone_with_mount_namespace_held_is_unconfirmed() {
    tree_gone_case("bwrap", "/bin/sleep", real_bwrap_required());
}

/// A mount namespace that cannot be established fails where real bubblewrap
/// is required instead of skipping silently.
#[cfg(target_os = "linux")]
#[test]
#[should_panic(expected = "before its mount namespace appeared")]
fn namespace_failure_is_loud_when_real_bwrap_is_required() {
    // `/bin/true` exits at once and mounts nothing, so the watch below
    // never sees a namespace: the failure branch runs deterministically,
    // naming the exit instead of a generic setup failure.
    tree_gone_case("/bin/true", "/bin/sleep", true);
}

/// The sandbox copy goes away on every path out of the case, including
/// the loud failure above: a panic must not litter `/tmp`.
#[cfg(target_os = "linux")]
struct RemoveCopyOnDrop(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Drop for RemoveCopyOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Pids below `root` in the process tree, by scanning `/proc`: bubblewrap
/// keeps its outer watcher outside the new namespaces, so the bind only
/// shows in a descendant's mount table (the innermost sleeper's, at least).
#[cfg(target_os = "linux")]
fn descendants(root: u32) -> Vec<u32> {
    use std::collections::BTreeMap;
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The command name may hold spaces and parens; the parent pid is
        // the second field after the last `)`.
        let Some(rest) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = rest.1.split_whitespace();
        fields.next();
        let Ok(ppid) = fields.next().unwrap_or_default().parse::<u32>() else {
            continue;
        };
        children.entry(ppid).or_default().push(pid);
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.remove(&pid) {
            stack.extend_from_slice(&kids);
            out.extend(kids);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn tree_gone_case(bwrap: &str, sleep: &str, namespace_required: bool) {
    use std::{
        fs,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    if Command::new(bwrap).arg("--version").output().is_err() {
        require_real_or_skip("bubblewrap is absent");
        return;
    }
    // One folder per case: the cases run in parallel threads of one
    // process, so the pid alone would share a folder between them.
    static COPY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let copy = std::env::temp_dir().join(format!(
        "wefton-c2-{}-{}",
        std::process::id(),
        COPY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _cleanup = RemoveCopyOnDrop(copy.clone());
    let _ = fs::remove_dir_all(&copy);
    fs::create_dir(&copy).unwrap();
    // The mount table spells resolved paths; a symlinked `$TMPDIR` would
    // never match the spelled one.
    let copy = fs::canonicalize(&copy).unwrap();
    let mut cmd = Command::new(bwrap);
    // The copy binds onto itself: that path exists on every host, while a
    // fixed path such as `/work` may not, and the read-only root bind
    // would refuse to create it.
    cmd.args([
        "--die-with-parent",
        "--unshare-user",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--bind",
    ])
    .arg(&copy)
    .arg(&copy)
    .args(["--", sleep, "30"])
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let mount_point = format!(" {} ", copy.display());
    let limit = Instant::now() + Duration::from_secs(60);
    let mut exited: Option<std::process::ExitStatus> = None;
    let namespace = loop {
        // The watcher itself plus every descendant: one of them runs
        // inside the new mount namespace and shows the bind.
        let mut held = None;
        let mut pids = vec![child.id()];
        pids.extend(descendants(child.id()));
        for pid in pids {
            let proc_dir = format!("/proc/{pid}");
            let info = fs::read_to_string(format!("{proc_dir}/mountinfo")).unwrap_or_default();
            if info.lines().any(|line| line.contains(&mount_point))
                && let Ok(ns) = fs::File::open(format!("{proc_dir}/ns/mnt"))
            {
                held = Some(ns);
                break;
            }
        }
        if held.is_some() {
            break held;
        }
        if let Some(status) = child.try_wait().unwrap() {
            exited = Some(status);
            break None;
        }
        if Instant::now() >= limit {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = child.kill();
    let _ = child.wait();
    if let Some(namespace) = namespace {
        let owner = CheckCleanup::default();
        let identity = tree();
        let fake = Fake {
            stale: false,
            closes: AtomicUsize::new(0),
        };
        assert!(owner.reserve("native-close", &identity));
        let result = owner
            .reconcile_owned_check(&fake, "native-close", &identity, &deadline(1000))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        assert!(namespace.metadata().is_ok());
    } else {
        // Name the real reason: a worker that exited before its namespace
        // appeared is a different failure than a namespace that never
        // came up while the worker ran.
        let reason = match exited {
            Some(status) => {
                format!("the worker exited ({status}) before its mount namespace appeared")
            }
            None => "bubblewrap mount namespace could not be established on this host".to_owned(),
        };
        skip_or_fail(&reason, namespace_required);
    }
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}
