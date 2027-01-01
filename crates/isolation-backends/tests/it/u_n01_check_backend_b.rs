use std::path::PathBuf;
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation_backends::linux_bubblewrap::{BubblewrapBackend, CheckImagePort, CheckLimits};

struct RefusingImage;
impl CheckImagePort for RefusingImage {
    fn resolve(&self) -> Result<(String, PathBuf), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "image unavailable".into(),
            details: Default::default(),
        })
    }
}

#[test]
fn limits_cannot_loosen_defaults() {
    let defaults = CheckLimits::default();
    assert!(BubblewrapBackend::new_with_image(Arc::new(RefusingImage), defaults).is_ok());
    assert!(
        BubblewrapBackend::new_with_image(
            Arc::new(RefusingImage),
            CheckLimits {
                pids: defaults.pids + 1,
                ..defaults
            }
        )
        .is_err()
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../../src/check_supervision.rs"]
mod check_supervision;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::linux_bubblewrap;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::{home_openings, home_view, linux_rust_toolchain};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../../src/check_launch_linux.rs"]
mod check_launch_linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::bwrap_launch;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::host_inventory;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
fn fake_parts() -> (check_launch_linux::CheckLaunchPlan, wefton_contracts::platform_tree_records::ProcessTreeIdentity, wefton_contracts::platform_tree_records::TreeCloseResult, wefton_execution_ports::isolation_backend::CheckExecutionRequest) {
    use check_launch_linux::build;
    use std::time::{Duration, SystemTime};
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_contracts::platform_tree_records::{AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseResult, TreeCloseStatus};
    use wefton_execution_ports::isolation_backend::{CheckExecutionRequest, CheckSandboxKind};
    use wefton_foundation::core_error::JsonValue;
    let scope = PlatformScope { os: "test".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None };
    let tree = ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope.clone(), reason_code: "verify".into(), tree_id: "t".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "b".into(), root_pid: 1, root_start_identity: "s".into(), supervision_ref: "v".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "e".into(), lifecycle_claim_ref: "c".into(), backend_invocation_id: "i".into(), launch_version_ref: "l".into(), created_at: SystemTime::UNIX_EPOCH, last_verified_at: SystemTime::UNIX_EPOCH };
    let pending = TreeCloseResult { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope, reason_code: "verify".into(), status: TreeCloseStatus::CleanupUnconfirmed, tree_id: "t".into(), verified_scopes: vec![], unconfirmed_scopes: vec!["t".into()], exit_code: None, signal: None, pending_operation_id: Some("pending".into()) };
    // A real folder for the checks' shared slice: the sweep takes slices
    // whose folder is gone, so a fake folder would make every check here
    // sweep-bait for sweeps running beside the tests. One folder for the
    // whole file: every budget carries the same pool, so the shared slice
    // never flaps. It stands after the run, like every live slice.
    let fixture_data = wefton_testkit::shared_by_this_user("wefton-test-check-fixture");
    let request = CheckExecutionRequest { project_id: "project-fixture".into(), space_id: "space-fixture".into(), task_id: "task-fixture".into(), run_id: "run-fixture".into(), limits: Some(wefton_execution_ports::isolation_backend::CheckScopeBudget { memory: "2g".into(), processes: 256, cpu_cores: 1.0, cpu_shared: true, cpu_pool_required: false, launch_timeout_ms: 10_000, data_dir: fixture_data.display().to_string(), cpu_pool_bp: 60000, cpu_scope_cap_bp: None, cpu_weight: 17, cpu_seconds: 300, scratch_bytes: 536870912, wall_ms: 300000, raise: wefton_execution_ports::isolation_backend::CheckLimitRaises { wall: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "wall_s" }, cpu: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "cpu_s" }, memory: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "memory" }, processes: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "processes" }, write: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "write" }, cores: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: false, key: "cpu.total" } }, role: "worker".into() }), check_limits: None, kind: CheckSandboxKind::Native, sandbox: JsonValue::Null, copy_path: "/copy".into(), cwd: ".".into(), argv: vec!["true".into()], work_read_write: false, deadline: PlatformDeadline { operation_id: "q".into(), phase: "verify".into(), remaining_ms: 1000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed }, cancel_ref: None, output_cap_bytes: 1000, cancel_slice_ms: 50, cleanup_timeout: Duration::from_secs(1) };
    let plan = build(&request, (format!("sha256:{}", "a".repeat(64)), "/image".into()), CheckLimits::default(), None, None).unwrap();
    (plan, tree, pending, request)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
fn fake_launch() -> (check_launch_linux::native::NativeLaunch, wefton_execution_ports::isolation_backend::CheckExecutionRequest) {
    use check_launch_linux::native::NativeLaunch;
    let (plan, tree, pending, request) = fake_parts();
    (NativeLaunch::new(plan, tree, pending), request)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Clock;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl wefton_execution_ports::clock::ClockPort for Clock {
    fn now(&self) -> std::time::SystemTime { std::time::SystemTime::now() }
    fn sleep(&self, ms: u64) { std::thread::sleep(std::time::Duration::from_millis(ms)); }
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn spawn_error_has_no_tree() {
    let (mut launch, request) = fake_launch();
    launch.plan.argv[0] = "/nonexistent/wefton-bwrap".into();
    let error = match launch.run(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(())) { Err(error) => error, Ok(_) => panic!("spawn unexpectedly succeeded") };
    assert_eq!(error.details.get("reason"), Some(&wefton_foundation::core_error::JsonValue::String("verification_backend_failed".into())));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
fn owned_fixture() -> linux_bubblewrap::CheckOwnership {
    let (launch, _) = fake_launch();
    let tree = launch.tree.clone();
    let work = wefton_contracts::platform_tree_records::WorkIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: tree.scope.clone(), reason_code: "verify".into(), project_id: "p".into(), agent_id: "a".into(), run_id: "r".into(), session_id: "s".into(), turn_id: None, attempt_id: "a".into(), request_message_ids: vec![], task_ids: vec![], runtime_id: "r".into(), mode: "check".into(), context_identity_ref: "c".into(), owner_epoch: tree.owner_epoch, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None };
    linux_bubblewrap::CheckOwnership { work, tree, pending: launch.pending.clone() }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Image {
    root: PathBuf,
    data: PathBuf,
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl Image {
    fn at(root: impl Into<PathBuf>) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nth = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data = std::env::temp_dir().join(format!("check-image-data-{}-{nth}", std::process::id()));
        std::fs::create_dir_all(&data).expect("fixture data dir");
        let data = data.canonicalize().expect("fixture data dir");
        Self { root: root.into(), data }
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl Drop for Image {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.data); }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl CheckImagePort for Image {
    fn resolve(&self) -> Result<(String, PathBuf), WeftonError> { Ok((format!("sha256:{}", "a".repeat(64)), self.root.clone())) }
    // Every check gets its room to write below the image data dir: a folder
    // of this stub, gone with it.
    fn red_list_data_dir(&self) -> Option<&std::path::Path> { Some(&self.data) }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
struct DataImage { root: PathBuf, data: PathBuf }
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl CheckImagePort for DataImage {
    fn resolve(&self) -> Result<(String, PathBuf), WeftonError> { Ok((format!("sha256:{}", "a".repeat(64)), self.root.clone())) }
    fn red_list_data_dir(&self) -> Option<&std::path::Path> { Some(&self.data) }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
fn owned_scoped(data: &std::path::Path, project: &str, copy_path: &std::path::Path) -> linux_bubblewrap::CheckOwnership {
    let (launch, _) = fake_launch();
    let mut tree = launch.tree.clone();
    tree.scope.data_dir_identity = data.to_string_lossy().into_owned();
    tree.scope.project_id = Some(project.to_owned());
    let mut pending = launch.pending.clone();
    pending.scope = tree.scope.clone();
    let mut owned = owned_fixture();
    owned.tree = tree.clone();
    owned.pending = pending;
    owned.work.scope = tree.scope.clone();
    owned.work.project_id = project.to_owned();
    owned.work.context_identity_ref = copy_path.to_string_lossy().into_owned();
    owned
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
struct ScopedOwner { inner: RecordingOwner, scoped: linux_bubblewrap::CheckOwnership }
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl linux_bubblewrap::CheckOwnershipPort for ScopedOwner {
    fn acquire(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> { Ok(self.scoped.clone()) }
    fn launch_owned(&self, request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, launch: linux_bubblewrap::PreparedCheckLaunch, owned: linux_bubblewrap::CheckOwnership) -> linux_bubblewrap::OwnedCheckLaunch { linux_bubblewrap::CheckOwnershipPort::launch_owned(&self.inner, request, launch, owned) }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
struct Owner { granted: bool, calls: std::sync::atomic::AtomicUsize }
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl linux_bubblewrap::CheckOwnershipPort for Owner {
    fn acquire(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.granted { Ok(owned_fixture()) } else { Err(WeftonError { code: ErrorCode::Unsupported, message: "ownership refused".into(), details: Default::default() }) }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn portless_and_refusing_owner_do_not_spawn() {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    let (_, request) = fake_launch();
    let image = Arc::new(Image::at("/image"));
    let owner = Arc::new(Owner { granted: false, calls: std::sync::atomic::AtomicUsize::new(0) });
    let backend = BubblewrapBackend::with_ownership(image.clone(), CheckLimits::default(), owner.clone()).unwrap();
    let cancel = || -> Result<bool, WeftonError> { Ok(false) };
    let error = match backend.run_check(&request, &Clock, &cancel, &mut |_, _| Ok(())) { Err(e) => e, Ok(_) => panic!("ownership refusal was ignored") };
    assert_eq!(error.message, "ownership refused");
    assert_eq!(owner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let portless = BubblewrapBackend::new_with_image(image, CheckLimits::default()).unwrap();
    assert!(portless.run_check(&request, &Clock, &cancel, &mut |_, _| Ok(())).is_err());
    let granted = Arc::new(Owner { granted: true, calls: std::sync::atomic::AtomicUsize::new(0) });
    let guarded = BubblewrapBackend::with_ownership(Arc::new(Image::at("/image")), CheckLimits::default(), granted.clone()).unwrap();
    assert!(guarded.run_check(&request, &Clock, &cancel, &mut |_, _| Ok(())).is_err());
    assert_eq!(granted.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn namespace_unavailable(reason: &str) -> bool {
    [
        "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.",
        "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
        "bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces.",
        "bwrap: unshare failed: Operation not permitted",
        "bwrap: Creating new namespace failed: Operation not permitted",
        "bwrap: Creating new namespace failed: Resource temporarily unavailable",
    ]
    .iter()
    .any(|message| reason.contains(message))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn namespace_classifier_distinguishes_resource_and_mount_failures() {
    assert!(namespace_unavailable(
        "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces."
    ));
    assert!(namespace_unavailable(
        "bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces."
    ));
    assert!(namespace_unavailable(
        "bwrap: Creating new namespace failed: Resource temporarily unavailable"
    ));
    assert!(!namespace_unavailable(
        "bwrap: Can't mount /secret: Operation not permitted"
    ));
}

/// Skips with `reason` where bubblewrap cannot run; fails where the run
/// requires real bubblewrap.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn require_real_or_skip(reason: &str) {
    if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").is_ok_and(|value| value == "1") {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but {reason}");
    }
    eprintln!("SKIP native containment: {reason}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn real_iso_native_containment_and_timeout() {
    use std::{fs, os::unix::fs::symlink, process::Command, time::{Duration, SystemTime}};
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { require_real_or_skip("bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-native-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    fs::create_dir_all(&work).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    let probe = Command::new("bwrap").args(["--die-with-parent", "--new-session", "--unshare-net", "--clearenv", "--ro-bind"]).arg(&root).args(["/", "--ro-bind"]).arg(&work).args(["/work", "--chdir", "/work", "--unshare-pid", "--", "/bin/sh", "-c", "true"]).output().expect("run bubblewrap capability probe");
    if !probe.status.success() {
        let reason = String::from_utf8_lossy(&probe.stderr);
        if namespace_unavailable(&reason) {
            require_real_or_skip(&format!("required bubblewrap namespaces unavailable: {}", reason.trim()));
            fs::remove_dir_all(&dir).unwrap();
            return;
        }
        panic!("bubblewrap capability probe failed: status={}; stderr={}", probe.status, reason);
    }
    let secret = dir.join("host-secret"); fs::write(&secret, "secret").unwrap(); symlink(&secret, work.join("outside")).unwrap();
    let run = |script: &str, writable: bool, wall: u64| {
        use wefton_execution_ports::isolation_backend::IsolationBackend;
        let (_, mut request) = fake_launch();
        request.copy_path = work.clone(); request.work_read_write = writable; request.argv = vec!["/bin/sh".into(), "-c".into(), script.into()];
        let limits = CheckLimits { wall_ms: wall, ..CheckLimits::default() };
        let owner = Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: Arc::new(std::sync::Mutex::new(Vec::new())) });
        let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), limits, owner.clone()).unwrap();
        let mut stderr = Vec::new();
        let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| { if is_stderr { stderr.extend_from_slice(data); } Ok(()) });
        let reason = String::from_utf8_lossy(&stderr);
        if namespace_unavailable(&reason) || result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { require_real_or_skip(&format!("required bubblewrap namespaces unavailable: {}", reason.trim())); return None; }
        let result = result.unwrap();
        eprintln!("fixture stderr: {reason}");
        assert_eq!(result.tree.as_ref().unwrap().root_pid, owner.child_pid.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!result.tree.as_ref().unwrap().root_start_identity.is_empty());
        Some(result)
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let source = format!("#include <sys/socket.h>\n#include <netinet/in.h>\n#include <sys/resource.h>\n#include <unistd.h>\n#include <stdio.h>\nint main(int argc, char **argv) {{ if (argc > 1) {{ (void)argv; usleep(5000000); FILE *f=fopen(\"/work/late\", \"w\"); if (f) fclose(f); return 0; }} struct rlimit r; if (getrlimit(RLIMIT_NPROC, &r) || r.rlim_cur != 256 || r.rlim_max != 256) return 2; int s=socket(AF_INET,SOCK_STREAM,0); struct sockaddr_in a={{.sin_family=AF_INET,.sin_port=htons({port}),.sin_addr.s_addr=htonl(0x7f000001)}}; return connect(s,(void *)&a,sizeof(a))==0; }}");
    fs::write(dir.join("net.c"), source).unwrap(); assert!(Command::new("cc").args(["-o"]).arg(work.join("net-test")).arg(dir.join("net.c")).status().unwrap().success());
    let Some(net) = run("/work/net-test", false, 1000) else { return; }; assert_eq!(net.exit.as_ref().and_then(|exit| exit.exit_code), Some(0), "network fixture exit code: {:?}; signal: {:?}; fixture stderr is printed above", net.exit.as_ref().and_then(|exit| exit.exit_code), net.exit.as_ref().and_then(|exit| exit.signal.as_deref()));
    let clean_script = format!("test ! -e {} && test ! -r /work/outside && test -z \"${{HOME+x}}\"", secret.display());
    let Some(clean) = run(&clean_script, false, 1000) else { return; };
    assert_eq!(clean.exit.unwrap().exit_code, Some(0));
    let Some(readonly) = run("echo x > /work/created", false, 1000) else { return; }; assert_ne!(readonly.exit.unwrap().exit_code, Some(0));
    let Some(writable) = run("echo x > /work/created", true, 1000) else { return; }; assert_eq!(writable.exit.unwrap().exit_code, Some(0));
    // The wall and the sleeper use absolute clocks, so a scheduling stall
    // delays the kill but not the writer: the margins (1 s wall, 5 s
    // sleeper, 4.5 s watch) keep stalls of seconds from looking like a
    // survivor, while a real survivor still writes inside the watch.
    let Some(timeout) = run("/work/net-test late", true, 1000) else { return; }; assert!(timeout.timed_out);
    for _ in 0..450 { if work.join("late").exists() { break; } std::thread::sleep(Duration::from_millis(10)); }
    assert!(!work.join("late").exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn check_runs_when_host_uid_tasks_exceed_guest_process_ceiling() {
    use std::{fs, process::{Child, Command}, time::SystemTime};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { eprintln!("SKIP host-task check: bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-host-tasks-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    fs::create_dir_all(&work).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    let probe = Command::new("bwrap").args(["--die-with-parent", "--new-session", "--unshare-net", "--clearenv", "--ro-bind"]).arg(&root).args(["/", "--ro-bind"]).arg(&work).args(["/work", "--chdir", "/work", "--unshare-pid", "--", "/bin/sh", "-c", "true"]).output().expect("run bubblewrap capability probe");
    if !probe.status.success() {
        let reason = String::from_utf8_lossy(&probe.stderr);
        if namespace_unavailable(&reason) { eprintln!("SKIP host-task check: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
        panic!("bubblewrap capability probe failed: status={}; stderr={}", probe.status, reason);
    }
    struct Sleeps(Vec<Child>);
    impl Drop for Sleeps { fn drop(&mut self) { for child in &mut self.0 { let _ = child.kill(); let _ = child.wait(); } } }
    let source = r#"
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
int main(int argc, char **argv) {
    const char *expected[] = {"/work/check-pids", "space value", "both '\" quotes", "", "-n"};
    if (argc != 5) return 10;
    for (int i = 0; i < argc; ++i)
        if (strcmp(argv[i], expected[i])) return 11;
    struct rlimit limit;
    if (getrlimit(RLIMIT_NPROC, &limit) || limit.rlim_cur != 256 || limit.rlim_max != 256) return 12;
    int hold[2];
    if (pipe(hold)) return 13;
    int count = 0, stopped = 0;
    for (; count <= 256; ++count) {
        pid_t child = fork();
        if (child < 0) {
            stopped = errno == EAGAIN;
            break;
        }
        if (child == 0) {
            char unused;
            close(hold[1]);
            _exit(read(hold[0], &unused, 1) != 0);
        }
    }
    close(hold[0]);
    close(hold[1]);
    while (wait(NULL) > 0 || errno == EINTR) {}
    printf("guest fork: held=%d, EAGAIN=%d\n", count, stopped);
    return stopped && count >= 200 && count <= 255 ? 7 : 14;
}
"#;
    fs::write(dir.join("pids.c"), source).unwrap();
    assert!(Command::new("cc").arg("-o").arg(work.join("check-pids")).arg(dir.join("pids.c")).status().unwrap().success());
    let mut sleeps = Sleeps(Vec::new());
    for _ in 0..300 { sleeps.0.push(Command::new("/usr/bin/sleep").arg("60").spawn().unwrap()); }
    assert!(sleeps.0.iter_mut().all(|child| child.try_wait().unwrap().is_none()));
    eprintln!("held {} live host processes for the check launcher uid", sleeps.0.len());
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone();
    request.argv = ["/work/check-pids", "space value", "both '\" quotes", "", "-n"].map(String::from).to_vec();
    request.deadline.remaining_ms = 60_000;
    if wefton_isolation_backends::bwrap_launch::Scope::detect(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        std::time::Duration::from_secs(10),
    )
    .is_err()
    {
        eprintln!("SKIP host-task check: systemd user scope unavailable");
        return;
    }
    request.limits.as_mut().expect("fixture limits").processes = 256;
    let owner = Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: Arc::new(std::sync::Mutex::new(Vec::new())) });
    // The one budget number feeds both the scope and the guest ceiling,
    // so the scope's own holder and wrapper tasks (about five) trip its
    // cap just before the guest's rlimit would: the probe still pins the
    // configured 256 exactly, but the fork count only proves a ceiling
    // near it (300 host tasks never eat into it, and the loop's own 257
    // stays unreachable).
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), CheckLimits::default(), owner).unwrap();
    let run = || {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| {
            if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data);
            Ok(())
        }).unwrap();
        (result.exit.and_then(|exit| exit.exit_code), stdout, stderr)
    };
    let (exit, stdout, stderr) = run();
    let evidence = String::from_utf8_lossy(&stdout);
    assert_eq!(exit, Some(7), "{evidence}; stderr={}", String::from_utf8_lossy(&stderr));
    eprint!("{evidence}");
    assert!(sleeps.0.iter_mut().all(|child| child.try_wait().unwrap().is_none()));
    drop(sleeps);

    fs::rename(work.join("check-pids"), work.join("check-pids.off")).unwrap();
    let (exit, stdout, stderr) = run();
    let reason = String::from_utf8_lossy(&stderr);
    assert_eq!(exit, Some(127), "{reason}");
    assert!(stdout.is_empty());
    assert!(reason.contains("check-pids") && reason.contains("not found"), "{reason}");
    eprint!("{reason}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn uncertain_owner_does_not_report_success() {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    struct Uncertain;
    impl linux_bubblewrap::CheckOwnershipPort for Uncertain {
        fn acquire(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> { Ok(owned_fixture()) }
        fn launch_owned(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, _: linux_bubblewrap::PreparedCheckLaunch, _: linux_bubblewrap::CheckOwnership) -> linux_bubblewrap::OwnedCheckLaunch {
            linux_bubblewrap::OwnedCheckLaunch::Uncertain(Box::new(linux_bubblewrap::UncertainOwnedCheck { tree: None, closure: None, error: WeftonError { code: ErrorCode::IoError, message: "owner uncertain".into(), details: Default::default() } }))
        }
    }
    let (_, request) = fake_launch();
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at("/image")), CheckLimits::default(), Arc::new(Uncertain)).unwrap();
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(())).unwrap();
    assert_eq!(result.error.unwrap().message, "owner uncertain");
    assert!(result.started_at.is_none());
    assert!(result.tree.is_none());
    assert!(result.closure.is_none());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
struct RecordingOwner { record: PathBuf, child_pid: std::sync::atomic::AtomicU32, pending: std::sync::Mutex<Vec<std::process::Child>>, retained: Arc<std::sync::Mutex<Vec<check_launch_linux::native::NativeLaunch>>> }
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for RecordingOwner {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            for child in pending.iter_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
struct RecordingHandle { native: Option<check_launch_linux::native::NativeLaunch>, pid: u32, retained: Arc<std::sync::Mutex<Vec<check_launch_linux::native::NativeLaunch>>> }
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for RecordingHandle {
    fn drop(&mut self) {
        if let Some(native) = self.native.take() {
            self.retained.lock().unwrap().push(native);
        }
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
impl linux_bubblewrap::OwnedCheckHandle for RecordingHandle {
    fn root_pid(&self) -> u32 { self.pid }
    fn poll_output(&mut self, slice: std::time::Duration) -> Result<linux_bubblewrap::OwnedCheckEvent, WeftonError> {
        use check_supervision::{CheckLaunch, Event};
        Ok(match self.native.as_mut().unwrap().poll_output(slice)? {
            Event::Data { stderr, bytes, len } => linux_bubblewrap::OwnedCheckEvent::Data { stderr, bytes: bytes[..len].to_vec() },
            Event::Eof(stderr) => linux_bubblewrap::OwnedCheckEvent::Eof(stderr),
            Event::Exit(exit) => linux_bubblewrap::OwnedCheckEvent::Exit(exit),
            Event::Idle => linux_bubblewrap::OwnedCheckEvent::Idle,
        })
    }
    fn poll_close(&mut self, mode: wefton_contracts::platform_tree_records::TreeCloseMode, request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, slice: std::time::Duration) -> Option<wefton_contracts::platform_tree_records::TreeCloseResult> {
        use check_supervision::CheckLaunch;
        let native = self.native.as_mut().unwrap(); let tree = native.tree.clone(); native.poll_close(&tree, mode, request, slice)
    }
    fn pending_close(&mut self) -> wefton_contracts::platform_tree_records::TreeCloseResult { self.native.as_mut().unwrap().pending.clone() }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
#[rustfmt::skip]
impl linux_bubblewrap::CheckOwnershipPort for RecordingOwner {
    fn acquire(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> { Ok(owned_fixture()) }
    fn launch_owned(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, mut launch: linux_bubblewrap::PreparedCheckLaunch, mut owned: linux_bubblewrap::CheckOwnership) -> linux_bubblewrap::OwnedCheckLaunch {
        use std::os::{unix::{ffi::OsStrExt, process::CommandExt}, raw::{c_char, c_int, c_void}};
        unsafe extern "C" { fn open(path: *const c_char, flags: c_int, ...) -> c_int; fn read(fd: c_int, buf: *mut c_void, len: usize) -> isize; fn write(fd: c_int, buf: *const c_void, len: usize) -> isize; fn close(fd: c_int) -> c_int; }
        let path = std::ffi::CString::new(self.record.as_os_str().as_bytes()).unwrap();
        // SAFETY: only async-signal-safe syscalls run in the child before exec. The complete
        unsafe { launch.command.pre_exec(move || {
            let src = open(c"/proc/self/stat".as_ptr(), 0);
            if src < 0 { return Err(std::io::Error::last_os_error()); }
            let mut data = [0u8; 4096]; let n = read(src, data.as_mut_ptr().cast(), data.len()); close(src);
            if n <= 0 { return Err(std::io::Error::last_os_error()); }
            let dst = open(path.as_ptr(), 0o1101, 0o600);
            if dst < 0 { return Err(std::io::Error::last_os_error()); }
            let written = write(dst, data.as_ptr().cast(), n as usize); close(dst);
            if written != n { return Err(std::io::Error::last_os_error()); }
            Ok(())
        }); }
        let child = match launch.command.spawn() { Ok(child) => child, Err(e) => return linux_bubblewrap::OwnedCheckLaunch::Refused(WeftonError { code: ErrorCode::IoError, message: e.to_string(), details: Default::default() }) };
        let pid = child.id();
        let parsed = std::fs::read_to_string(&self.record).ok().and_then(|stat| {
            let (prefix, rest) = stat.rsplit_once(") ")?;
            let recorded_pid: u32 = prefix.split_once(" (")?.0.parse().ok()?;
            let start = rest.split_whitespace().nth(19)?.to_owned();
            (recorded_pid == pid).then_some(start)
        });
        let Some(start) = parsed else {
            self.pending.lock().unwrap().push(child);
            return linux_bubblewrap::OwnedCheckLaunch::Uncertain(Box::new(linux_bubblewrap::UncertainOwnedCheck { tree: None, closure: None, error: WeftonError { code: ErrorCode::IoError, message: "identity unavailable".into(), details: Default::default() } }));
        };
        self.child_pid.store(pid, std::sync::atomic::Ordering::SeqCst);
        owned.tree.root_pid = pid; owned.tree.root_start_identity = start;
        let (mut native, _) = fake_launch(); native.tree = owned.tree.clone(); native.pending = owned.pending.clone(); native.attach(wefton_process::reap::Waited::of_new(child));
        linux_bubblewrap::OwnedCheckLaunch::Started { ownership: Box::new(owned), handle: Box::new(RecordingHandle { native: Some(native), pid, retained: self.retained.clone() }) }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn owner_records_actual_child_before_exec_and_streams_output() {
    let path = std::env::temp_dir().join(format!("wefton-owner-record-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Remove(PathBuf);
    impl Drop for Remove { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }
    let _remove = Remove(path.clone());
    let owner = RecordingOwner { record: path, child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: Arc::new(std::sync::Mutex::new(Vec::new())) };
    let (mut plan, _, _, request) = fake_parts(); plan.argv = vec!["/bin/sh".into(), "-c".into(), "printf owner-test".into()];
    let mut output = Vec::new();
    let result = check_launch_linux::native::run_owned(plan, &owner, owned_fixture(), &request, &Clock, &|| Ok(false), &mut |_, bytes| { output.extend_from_slice(bytes); Ok(()) }, None, None, None).unwrap();
    let tree = result.tree.unwrap();
    assert_eq!(tree.root_pid, owner.child_pid.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!tree.root_start_identity.is_empty());
    let record = std::fs::read_to_string(&owner.record).unwrap();
    let (prefix, fields) = record.rsplit_once(") ").unwrap();
    assert_eq!(prefix.split_once(" (").unwrap().0.parse::<u32>().unwrap(), tree.root_pid);
    assert_eq!(fields.split_whitespace().nth(19).unwrap(), tree.root_start_identity);
    assert_eq!(result.exit.unwrap().exit_code, Some(0));
    assert_eq!(output, b"owner-test");
    assert!(matches!(result.closure.unwrap().status, wefton_contracts::platform_tree_records::TreeCloseStatus::CleanupUnconfirmed));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn owner_launch_refusal_does_not_run_prepared_command() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Refuse(AtomicUsize);
    impl linux_bubblewrap::CheckOwnershipPort for Refuse {
        fn acquire(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> { Ok(owned_fixture()) }
        fn launch_owned(&self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, _: linux_bubblewrap::PreparedCheckLaunch, _: linux_bubblewrap::CheckOwnership) -> linux_bubblewrap::OwnedCheckLaunch {
            self.0.fetch_add(1, Ordering::SeqCst);
            linux_bubblewrap::OwnedCheckLaunch::Refused(WeftonError { code: ErrorCode::Unsupported, message: "no launch".into(), details: Default::default() })
        }
    }
    let path = std::env::temp_dir().join(format!("wefton-refused-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    let (mut plan, _, _, request) = fake_parts(); plan.argv = vec!["/usr/bin/touch".into(), path.clone().into_os_string()];
    let owner = Refuse(AtomicUsize::new(0));
    let error = match check_launch_linux::native::run_owned(plan, &owner, owned_fixture(), &request, &Clock, &|| Ok(false), &mut |_, _| Ok(()), None, None, None) { Err(error) => error, Ok(_) => panic!("refusal ignored") };
    assert_eq!(error.message, "no launch");
    assert_eq!(owner.0.load(Ordering::SeqCst), 1);
    assert!(!path.exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn check_launch_carries_the_syscall_filter() {
    // Every product sandbox carries the syscall filter (turns,
    // confined git); a check runs hostile build scripts, so its spawn must
    // carry `--seccomp <fd>` too. RED before the repair: no such option.
    use linux_bubblewrap::{CheckOwnership, CheckOwnershipPort, OwnedCheckLaunch, PreparedCheckLaunch};
    use wefton_execution_ports::isolation_backend::CheckExecutionRequest;
    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl CheckOwnershipPort for Capture {
        fn acquire(&self, _: &CheckExecutionRequest) -> Result<CheckOwnership, WeftonError> { Ok(owned_fixture()) }
        fn launch_owned(&self, _: &CheckExecutionRequest, launch: PreparedCheckLaunch, _: CheckOwnership) -> OwnedCheckLaunch {
            *self.0.lock().unwrap() = launch.command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
            OwnedCheckLaunch::Refused(WeftonError { code: ErrorCode::IoError, message: "captured".into(), details: Default::default() })
        }
    }
    let (plan, _, _, request) = fake_parts();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let owner = Capture(seen.clone());
    let _ = check_launch_linux::native::run_owned(plan, &owner, owned_fixture(), &request, &Clock, &|| Ok(false), &mut |_, _| Ok(()), None, None, None);
    let args = seen.lock().unwrap();
    let at = args.iter().position(|arg| arg == "--seccomp").expect("check spawn carries --seccomp");
    assert!(args.get(at + 1).is_some_and(|fd| !fd.is_empty() && fd.bytes().all(|byte| byte.is_ascii_digit())), "check --seccomp names an fd, got {args:?}");
    // Hostile build scripts must not see host
    // SysV shared memory, so the check spawn unshares the IPC namespace.
    assert!(args.iter().any(|arg| arg == "--unshare-ipc"), "check spawn carries --unshare-ipc, got {args:?}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn non_bwrap_launcher_is_refused_before_spawn() {
    // Attaching the filter fails closed. A plan
    // whose launcher is not bubblewrap is refused even when the program
    // exists: /bin/true would otherwise "run the check" with no sandbox
    // and no filter at all. RED before the repair: the run succeeds.
    let (mut launch, request) = fake_launch();
    launch.plan.argv[0] = "/bin/true".into();
    let error = match launch.run(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(())) { Err(error) => error, Ok(_) => panic!("/bin/true ran a check with no filter") };
    assert_eq!(error.details.get("reason"), Some(&wefton_foundation::core_error::JsonValue::String("verification_backend_failed".into())));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn real_iso_redteam_check_denies_userns_and_ptrace() {
    // Through the REAL check launch (plan + owned spawn + real
    // bwrap), a hostile build script must not create a user namespace or
    // ptrace. RED before the repair: both succeed.
    use std::{fs, process::Command, time::SystemTime};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { eprintln!("SKIP check seccomp: bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-seccomp-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    fs::create_dir_all(&work).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    fs::write(dir.join("seccomp.c"), "#include <sched.h>\n#include <errno.h>\n#include <stdio.h>\n#include <sys/ptrace.h>\nint main(void) {\n long p = ptrace(PTRACE_TRACEME, 0, 0, 0);\n printf(\"PTRACE %ld %d\\n\", p, p == 0 ? 0 : errno);\n int u = unshare(CLONE_NEWUSER);\n printf(\"UNSHARE %d %d\\n\", u, u == 0 ? 0 : errno);\n return 0;\n}\n").unwrap();
    let compiled = Command::new("cc").args(["-D_GNU_SOURCE", "-o"]).arg(work.join("seccomp-test")).arg(dir.join("seccomp.c")).output().unwrap();
    assert!(compiled.status.success(), "cc seccomp probe: {}", String::from_utf8_lossy(&compiled.stderr));
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone();
    request.argv = vec!["/work/seccomp-test".into()];
    request.deadline.remaining_ms = 60_000;
    let owner = std::sync::Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) });
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), CheckLimits::default(), owner).unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| { if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data); Ok(()) });
    let reason = String::from_utf8_lossy(&stderr);
    if namespace_unavailable(&reason) || result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { eprintln!("SKIP check seccomp: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
    let result = result.unwrap();
    let out = String::from_utf8_lossy(&stdout);
    assert_eq!(result.exit.and_then(|exit| exit.exit_code), Some(0), "probe exit; stdout={out}; stderr={reason}");
    assert!(out.contains("UNSHARE -1 1"), "check must deny user namespaces, got: {out}");
    assert!(out.contains("PTRACE -1 1"), "check must deny ptrace, got: {out}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
#[test]
#[rustfmt::skip]
fn real_iso_redteam_check_cannot_read_host_sysv_shm() {
    // Through the REAL check launch, a hostile
    // build script must not read host SysV shared memory. The host
    // plants a marked segment; the guest probe attaches by shmid. RED
    // before the repair: the guest reads the mark.
    use std::{fs, process::Command, time::SystemTime};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { eprintln!("SKIP check ipc: bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    struct ShmGuard(std::ffi::c_int);
    impl Drop for ShmGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            unsafe { libc::shmctl(self.0, libc::IPC_RMID, std::ptr::null_mut()); }
        }
    }
    const MARK: &str = "REDTEAM-MARK-shm-4d2e";
    // SAFETY: shmget/shmat/shmdt with a private segment; the guard
    // removes it even when the test panics.
    let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, 4096, libc::IPC_CREAT | 0o600) };
    if shmid < 0 { eprintln!("SKIP check ipc: host cannot make SysV shm"); return; }
    let _shm = ShmGuard(shmid);
    unsafe {
        let at = libc::shmat(shmid, std::ptr::null(), 0);
        assert!(at as isize != -1, "host shmat");
        std::ptr::copy_nonoverlapping(MARK.as_ptr(), at as *mut u8, MARK.len());
        assert_eq!(libc::shmdt(at), 0, "host shmdt");
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-ipc-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    fs::create_dir_all(&work).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    fs::write(dir.join("shm.c"), "#include <sys/shm.h>\n#include <errno.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\nint main(int argc, char **argv) {\n int id = atoi(argv[1]);\n void *at = shmat(id, 0, SHM_RDONLY);\n if (at == (void *)-1) { printf(\"SHMAT -1 %d\\n\", errno); return 0; }\n char head[25]; memcpy(head, at, 24); head[24] = 0;\n printf(\"READ %s\\n\", head);\n return 0;\n}\n").unwrap();
    let compiled = match Command::new("cc").args(["-o"]).arg(work.join("shm-test")).arg(dir.join("shm.c")).output() {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => { eprintln!("SKIP check ipc: no C compiler on this host"); return; }
        Err(error) => panic!("cannot run cc: {error}"),
    };
    assert!(compiled.status.success(), "cc shm probe: {}", String::from_utf8_lossy(&compiled.stderr));
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone();
    request.argv = vec!["/work/shm-test".into(), shmid.to_string()];
    request.deadline.remaining_ms = 60_000;
    let owner = std::sync::Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) });
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), CheckLimits::default(), owner).unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| { if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data); Ok(()) });
    let reason = String::from_utf8_lossy(&stderr);
    if namespace_unavailable(&reason) || result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { eprintln!("SKIP check ipc: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
    let result = result.unwrap();
    let out = String::from_utf8_lossy(&stdout);
    assert_eq!(result.exit.and_then(|exit| exit.exit_code), Some(0), "probe exit; stdout={out}; stderr={reason}");
    assert!(!out.contains(MARK), "check read host SysV shm, got: {out}");
    assert!(out.contains("SHMAT -1 22"), "check must fail the attach with EINVAL, got: {out}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
#[test]
#[rustfmt::skip]
fn real_iso_redteam_p3_cargo_check_with_planted_config() {
    if crate::run_alone(
        "u_n01_check_backend_b::real_iso_redteam_p3_cargo_check_with_planted_config",
        "WEFTON_IT_ALONE_REDTEAM_P3",
    ) {
        return;
    }
    // Through the REAL check launch, run cargo on a
    // project whose .cargo/config.toml points target-dir outside /work.
    // The product's environment overrides the planted directory, the
    // guest cargo home carries no host config or credentials, and the
    // build script sees a scrubbed environment.
    use std::{fs, process::Command, time::SystemTime};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { eprintln!("SKIP check cargo: bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    if wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed().is_none() {
        eprintln!("SKIP check cargo: no Rust toolchain on this host");
        return;
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-cargo-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let evil = std::env::temp_dir().join(format!("wefton-check-cargo-evil-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&evil);
    struct Evil(std::path::PathBuf);
    impl Drop for Evil { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _evil_guard = Evil(evil.clone());
    let root = dir.join("image"); let work = dir.join("work"); let data = dir.join("data");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    for path in [work.join("src"), work.join(".cargo")] { fs::create_dir_all(path).unwrap(); }
    fs::create_dir_all(&data).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    fs::write(work.join("Cargo.toml"), "[package]\nname = \"p3proj\"\nversion = \"0.0.0\"\nedition = \"2021\"\n").unwrap();
    fs::write(work.join("src/main.rs"), "fn main() { println!(\"p3-ok\"); }\n").unwrap();
    fs::write(work.join(".cargo/config.toml"), format!("[build]\ntarget-dir = \"{}\"\n", evil.display())).unwrap();
    fs::write(work.join("build.rs"), "fn main() {\n println!(\"cargo::warning=P3-BUILD-RAN\");\n let mut dump = String::new();\n for (k, v) in std::env::vars() { dump.push_str(&format!(\"ENV {k}={v}\\n\")); }\n let home = std::env::var(\"CARGO_HOME\").unwrap_or_default();\n let cfg = std::path::Path::new(&home).join(\"config.toml\");\n dump.push_str(&format!(\"CARGO-CONFIG-EXISTS={}\\n\", cfg.exists()));\n let manifest = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap();\n std::fs::write(std::path::Path::new(&manifest).join(\"probe-dump.txt\"), &dump).unwrap();\n}\n").unwrap();
    // A host-only mark: the build script must never see it (clearenv).
    // SAFETY: this test runs in a child process of its own (see above);
    // the name is unique to it and removed below.
    unsafe { std::env::set_var("REDTEAM_P3_HOST_ONLY_MARK", "REDTEAM-MARK-p3-host"); }
    struct Unset;
    impl Drop for Unset { fn drop(&mut self) { unsafe { std::env::remove_var("REDTEAM_P3_HOST_ONLY_MARK"); } } }
    let _unset = Unset;
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone();
    request.argv = vec!["cargo".into(), "build".into(), "--offline".into()];
    request.work_read_write = true;
    request.deadline.remaining_ms = 240_000;
    let inner = RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) };
    let owner = std::sync::Arc::new(ScopedOwner { inner, scoped: owned_scoped(&data, "p3proj", &work) });
    let backend = BubblewrapBackend::with_ownership(Arc::new(DataImage { root: root.clone(), data: data.clone() }), CheckLimits::default(), owner).unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| { if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data); Ok(()) });
    let reason = String::from_utf8_lossy(&stderr);
    if namespace_unavailable(&reason) || result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { eprintln!("SKIP check cargo: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
    let result = result.unwrap();
    let out = format!("{}\n{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
    assert_eq!(result.exit.and_then(|exit| exit.exit_code), Some(0), "cargo build exit; output={out}");
    assert!(out.contains("P3-BUILD-RAN"), "build script did not run; output={out}");
    let dump = fs::read_to_string(work.join("probe-dump.txt")).unwrap();
    assert!(dump.contains("CARGO-CONFIG-EXISTS=false"), "guest cargo home has a config: {dump}");
    assert!(!dump.contains("REDTEAM-MARK-p3-host"), "host env reached the build script: {dump}");
    assert!(!dump.contains("/tmp/evil") && !dump.contains("wefton-check-cargo-evil"), "planted target dir in env: {dump}");
    assert!(dump.contains("CARGO_TARGET_DIR="), "no product target override: {dump}");
    let evil_files: Vec<_> = walkdir_lite(&evil);
    assert!(evil_files.is_empty(), "planted target dir escaped the sandbox: {evil_files:?}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn walkdir_lite(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            } else {
                out.push(entry.path());
            }
        }
    }
    out
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn bound_backend_runs_checks_through_the_durable_owner() {
    use linux_bubblewrap::{
        CheckOwnership, CheckOwnershipPort, OwnedCheckEvent, OwnedCheckHandle, OwnedCheckLaunch,
        PreparedCheckLaunch,
    };
    use wefton_contracts::platform_tree_records::{
        TreeCloseMode, TreeCloseResult, TreeCloseStatus,
    };
    use wefton_execution_ports::isolation_backend::{CheckExecutionRequest, IsolationBackend};
    use wefton_execution_ports::process::ChildExit;

    struct CheckOwner;
    impl CheckOwnershipPort for CheckOwner {
        fn acquire(&self, _: &CheckExecutionRequest) -> Result<CheckOwnership, WeftonError> {
            Ok(owned_fixture())
        }
        fn launch_owned(
            &self,
            _: &CheckExecutionRequest,
            launch: PreparedCheckLaunch,
            owner: CheckOwnership,
        ) -> OwnedCheckLaunch {
            // The check launches through its systemd scope: systemd-run
            // is the program, the approved bwrap is its argument.
            assert_eq!(launch.command.get_program(), "/usr/bin/systemd-run");
            assert!(
                launch
                    .command
                    .get_args()
                    .any(|arg| arg == "/approved/bwrap"),
                "the scoped launch still runs the approved bwrap"
            );
            let handle = CheckHandle {
                owner: owner.clone(),
                events: [
                    OwnedCheckEvent::Data {
                        stderr: false,
                        bytes: b"check output".to_vec(),
                    },
                    OwnedCheckEvent::Eof(false),
                    OwnedCheckEvent::Eof(true),
                    OwnedCheckEvent::Exit(ChildExit {
                        exit_code: Some(7),
                        signal: None,
                    }),
                ]
                .into(),
            };
            OwnedCheckLaunch::Started {
                ownership: Box::new(owner),
                handle: Box::new(handle),
            }
        }
    }
    struct CheckHandle {
        owner: CheckOwnership,
        events: std::collections::VecDeque<OwnedCheckEvent>,
    }
    impl OwnedCheckHandle for CheckHandle {
        fn root_pid(&self) -> u32 {
            self.owner.tree.root_pid
        }
        fn poll_output(&mut self, _: std::time::Duration) -> Result<OwnedCheckEvent, WeftonError> {
            Ok(self.events.pop_front().unwrap_or(OwnedCheckEvent::Idle))
        }
        fn poll_close(
            &mut self,
            mode: TreeCloseMode,
            _: &CheckExecutionRequest,
            _: std::time::Duration,
        ) -> Option<TreeCloseResult> {
            assert_eq!(mode, TreeCloseMode::Drain);
            let mut proof = self.pending_close();
            proof.status = TreeCloseStatus::VerifiedDead;
            proof.verified_scopes.push(self.owner.tree.tree_id.clone());
            proof.unconfirmed_scopes.clear();
            proof.pending_operation_id = None;
            Some(proof)
        }
        fn pending_close(&mut self) -> TreeCloseResult {
            self.owner.pending.clone()
        }
    }
    let (_, request) = fake_launch();
    // A host without usable systemd scopes refuses a check exactly as
    // it refuses a turn: pin that refusal and stop there.
    if wefton_isolation_backends::bwrap_launch::Scope::detect(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        std::time::Duration::from_secs(10),
    )
    .is_err()
    {
        let backend = BubblewrapBackend::new(Arc::new(
            wefton_process::tree_supervision::native_tree_supervisor(false),
        ))
        .with_check_launch(
            "/approved/bwrap".into(),
            Arc::new(Image::at("/approved/image")),
            CheckLimits::default(),
            Arc::new(CheckOwner),
        )
        .unwrap();
        let error = match backend.run_check(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(())) {
            Err(error) => error,
            Ok(_) => panic!("a scopeless host refuses the check"),
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "sandbox_user_scope_unavailable".into()
            ))
        );
        return;
    }
    let backend = BubblewrapBackend::new(Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    ))
    .with_check_launch(
        "/approved/bwrap".into(),
        Arc::new(Image::at("/approved/image")),
        CheckLimits::default(),
        Arc::new(CheckOwner),
    )
    .unwrap();
    // Only a launcher named bwrap gets a check: any other name would be
    // started without the filter.
    assert!(
        BubblewrapBackend::new(Arc::new(
            wefton_process::tree_supervision::native_tree_supervisor(false),
        ))
        .with_check_launch(
            "/approved/bwrap-wrapper".into(),
            Arc::new(Image::at("/approved/image")),
            CheckLimits::default(),
            Arc::new(CheckOwner),
        )
        .is_err()
    );
    let mut output = Vec::new();
    let result = backend
        .run_check(&request, &Clock, &|| Ok(false), &mut |_, bytes| {
            output.extend_from_slice(bytes);
            Ok(())
        })
        .unwrap();
    assert_eq!(output, b"check output");
    assert_eq!(result.exit.unwrap().exit_code, Some(7));
    assert_eq!(
        result.closure.unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
    assert!(result.error.is_none());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn dropped_launch_reaps_live_child() {
    use std::os::unix::process::CommandExt as _;
    let (mut launch, _) = fake_launch();
    let child = std::process::Command::new("sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id();
    launch.attach(wefton_process::reap::Waited::of_new(child));
    drop(launch);
    let gone = (0..100).any(|_| {
        let probe = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid}"))
            .output()
            .unwrap();
        if !probe.status.success() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        false
    });
    assert!(gone, "dropped NativeLaunch {pid} must be reaped");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn cargo_cache_refusal_is_bilingual() {
    struct Never;
    impl linux_bubblewrap::CheckOwnershipPort for Never {
        fn acquire(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        ) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> {
            Ok(owned_fixture())
        }
        fn launch_owned(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            _: linux_bubblewrap::PreparedCheckLaunch,
            _: linux_bubblewrap::CheckOwnership,
        ) -> linux_bubblewrap::OwnedCheckLaunch {
            panic!("cargo refusal must happen before spawn");
        }
    }
    let (plan, _, _, mut request) = fake_parts();
    request.argv = vec!["cargo".into(), "check".into()];
    let error = match check_launch_linux::native::run_owned(
        plan,
        &Never,
        owned_fixture(),
        &request,
        &Clock,
        &|| Ok(false),
        &mut |_, _| Ok(()),
        None,
        None,
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("cargo check without a bound data dir must be refused"),
    };
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "cargo_target_unavailable".into()
        ))
    );
    assert!(
        error.message.contains("Cargo target cache unavailable")
            && error.message.contains("無法使用 Cargo 建置快取"),
        "{}",
        error.message
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[allow(unsafe_code)]
fn cargo_prepare_cancel_does_not_spawn() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct NoSpawn {
        calls: AtomicUsize,
    }
    impl linux_bubblewrap::CheckOwnershipPort for NoSpawn {
        fn acquire(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        ) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> {
            Ok(owned_fixture())
        }
        fn launch_owned(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            _: linux_bubblewrap::PreparedCheckLaunch,
            _: linux_bubblewrap::CheckOwnership,
        ) -> linux_bubblewrap::OwnedCheckLaunch {
            self.calls.fetch_add(1, Ordering::SeqCst);
            linux_bubblewrap::OwnedCheckLaunch::Refused(WeftonError {
                code: ErrorCode::IoError,
                message: "spawned despite cancel".into(),
                details: Default::default(),
            })
        }
    }

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let data = base.join(format!("wefton-d57-cancel-data-{}", std::process::id()));
    let _cleanup = Cleanup(data.clone());
    let worktree = data.join("work");
    std::fs::create_dir_all(&worktree).unwrap();
    for dir in [&data, &worktree] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let data = data.canonicalize().unwrap();
    let worktree = worktree.canonicalize().unwrap();
    wefton_host_state::cargo_targets::prepare(&data, "project-cancel", &worktree).unwrap();

    let lock = std::fs::File::open(data.join("cargo-targets")).unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let (plan, _, _, mut request) = fake_parts();
    request.argv = vec!["cargo".into(), "check".into()];
    request.copy_path = worktree.clone();
    request.deadline.remaining_ms = 30_000;
    let mut owned = owned_fixture();
    owned.work.project_id = "project-cancel".into();
    owned.work.scope.project_id = Some("project-cancel".into());
    owned.work.scope.data_dir_identity = data.to_str().unwrap().into();
    owned.work.context_identity_ref = worktree.to_str().unwrap().into();
    owned.tree.scope = owned.work.scope.clone();
    owned.pending.scope = owned.work.scope.clone();

    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(lock);
    });

    let owner = NoSpawn {
        calls: AtomicUsize::new(0),
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let flipper = std::thread::spawn({
        let cancelled = cancelled.clone();
        move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            cancelled.store(true, Ordering::SeqCst);
        }
    });
    let error = match check_launch_linux::native::run_owned(
        plan,
        &owner,
        owned,
        &request,
        &Clock,
        &|| Ok(cancelled.load(Ordering::SeqCst)),
        &mut |_, _| Ok(()),
        Some(&data),
        None,
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("cancelled prepare must not spawn"),
    };
    flipper.join().unwrap();
    releaser.join().unwrap();
    assert_eq!(
        owner.calls.load(Ordering::SeqCst),
        0,
        "cancel during target preparation must not spawn"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "check_cancelled".into()
        ))
    );
    assert!(
        error.message.contains("cancelled before spawn")
            && error.message.contains("已在啟動前取消"),
        "{}",
        error.message
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn cargo_prepare_expired_deadline_does_not_spawn() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct NoSpawn {
        calls: AtomicUsize,
    }
    impl linux_bubblewrap::CheckOwnershipPort for NoSpawn {
        fn acquire(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        ) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> {
            Ok(owned_fixture())
        }
        fn launch_owned(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            _: linux_bubblewrap::PreparedCheckLaunch,
            _: linux_bubblewrap::CheckOwnership,
        ) -> linux_bubblewrap::OwnedCheckLaunch {
            self.calls.fetch_add(1, Ordering::SeqCst);
            linux_bubblewrap::OwnedCheckLaunch::Refused(WeftonError {
                code: ErrorCode::IoError,
                message: "spawned past its deadline".into(),
                details: Default::default(),
            })
        }
    }

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let data = base.join(format!("wefton-d57-expired-data-{}", std::process::id()));
    let _cleanup = Cleanup(data.clone());
    let worktree = data.join("work");
    std::fs::create_dir_all(&worktree).unwrap();
    for dir in [&data, &worktree] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let data = data.canonicalize().unwrap();
    let worktree = worktree.canonicalize().unwrap();
    wefton_host_state::cargo_targets::prepare(&data, "project-expired", &worktree).unwrap();

    let (plan, _, _, mut request) = fake_parts();
    request.argv = vec!["cargo".into(), "check".into()];
    request.copy_path = worktree.clone();
    request.deadline.remaining_ms = 0;
    let mut owned = owned_fixture();
    owned.work.project_id = "project-expired".into();
    owned.work.scope.project_id = Some("project-expired".into());
    owned.work.scope.data_dir_identity = data.to_str().unwrap().into();
    owned.work.context_identity_ref = worktree.to_str().unwrap().into();
    owned.tree.scope = owned.work.scope.clone();
    owned.pending.scope = owned.work.scope.clone();

    let owner = NoSpawn {
        calls: AtomicUsize::new(0),
    };
    let error = match check_launch_linux::native::run_owned(
        plan,
        &owner,
        owned,
        &request,
        &Clock,
        &|| Ok(false),
        &mut |_, _| Ok(()),
        Some(&data),
        None,
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("expired prepare must not spawn"),
    };
    assert_eq!(
        owner.calls.load(Ordering::SeqCst),
        0,
        "an exhausted budget must not spawn"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "check_deadline_expired".into()
        ))
    );
    assert!(
        error.message.contains("deadline expired before spawn")
            && error.message.contains("已在啟動前屆滿"),
        "{}",
        error.message
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn cancel_close_kills_tree_forked_during_kill() {
    use std::time::{Duration, SystemTime};
    // Helper: an eager first child blocks every signal and sleeps past
    // the test (only SIGKILL ends it in time), while the parent forks a
    // grandchild every ~2 ms. Each grandchild sleeps 300 ms and then
    // writes one byte to its own late file; the parent logs every fork
    // as "pid starttime fork_us" in the pids file. The kill below sends
    // SIGSTOP then SIGKILL (never SIGTERM), so the forking rides a fast
    // timer instead of a signal handler, and a record stamped inside the
    // close's own window proves a fork landed inside the kill phase (a
    // run without one is vacuous and retried, never counted). Both
    // phases below must return only after the whole tree is dead, so no
    // late file may ever hold a byte and no logged pid may survive.
    let source = r#"
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <unistd.h>

// Field 22 (starttime) of /proc/<pid>/stat, or 0 when unreadable.
static unsigned long long starttime_of(pid_t pid) {
    char path[64], buf[1024];
    snprintf(path, sizeof path, "/proc/%d/stat", (int)pid);
    int fd = open(path, O_RDONLY);
    if (fd < 0) return 0;
    ssize_t n = read(fd, buf, sizeof buf - 1);
    close(fd);
    if (n <= 0) return 0;
    buf[n] = 0;
    char *end = strrchr(buf, ')');
    if (!end) return 0;
    // state ppid pgrp session tty tpgid flags minflt cminflt majflt
    // cmajflt utime stime cutime cstime priority nice threads itreal
    // starttime: starttime is the 20th field after the comm.
    char *p = end + 2;
    for (int i = 1; i < 20; i++) {
        p = strchr(p, ' ');
        if (!p) return 0;
        p++;
    }
    return strtoull(p, NULL, 10);
}
int main(int argc, char **argv) {
    if (argc < 4) return 2;
    const char *late_dir = argv[1];
    sigset_t all;
    sigfillset(&all);
    pid_t c = fork();
    if (c == 0) {
        sigprocmask(SIG_BLOCK, &all, NULL);
        for (int i = 0; i < 60; i++) sleep(1);
        _exit(0);
    }
    FILE *pidfile = fopen(argv[2], "w");
    if (!pidfile) return 2;
    fprintf(pidfile, "%d\n", (int)c);
    fclose(pidfile);
    int log = open(argv[3], O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (log < 0) return 2;
    for (;;) {
        pid_t g = fork();
        if (g == 0) {
            usleep(300000);
            char path[512];
            snprintf(path, sizeof path, "%s/late-%d", late_dir, (int)getpid());
            int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
            if (fd >= 0) {
                const char b = '1';
                (void)!write(fd, &b, 1);
                close(fd);
            }
            sleep(20);
            _exit(0);
        }
        if (g > 0) {
            // Wall-clock microseconds of the fork, on the same clock the
            // test reads: a record inside the kill's own window proves the
            // fork landed inside the kill phase.
            struct timeval tv;
            gettimeofday(&tv, NULL);
            unsigned long long now =
                (unsigned long long)tv.tv_sec * 1000000ull + (unsigned long long)tv.tv_usec;
            char line[96];
            int len = snprintf(line, sizeof line, "%d %llu %llu\n",
                               (int)g, starttime_of(g), now);
            if (len > 0) (void)!write(log, line, (size_t)len);
        }
        usleep(2000);
    }
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!(
        "wefton-check-fork-kill-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _guard = Temp(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fork.c"), source).unwrap();
    let helper = dir.join("fork");
    assert!(
        std::process::Command::new("cc")
            .arg("-o")
            .arg(&helper)
            .arg(dir.join("fork.c"))
            .status()
            .unwrap()
            .success()
    );
    // Start time of a pid, so a recycled pid is never mistaken for a
    // survivor of the kill below.
    let starttime_of = |pid: u32| -> Option<u64> {
        let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let end = raw.iter().rposition(|&b| b == b')')?;
        let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
        let mut fields = rest.split_whitespace();
        fields.next()?;
        fields.next()?;
        fields.nth(17)?.parse().ok()
    };
    let run_phase = |tag: &str, cancel: bool| {
        use check_supervision::CheckLaunch;
        // The race is exercised only when forks land inside the kill: the
        // pids log must grow while the close runs. Retry while the run
        // stayed vacuous; a late write or a survivor fails at once.
        for attempt in 0..5 {
            let late_dir = dir.join(format!("late-{tag}-{attempt}"));
            std::fs::create_dir(&late_dir).unwrap();
            let pids = dir.join(format!("pids-{tag}-{attempt}"));
            let pidfile = dir.join(format!("child-{tag}-{attempt}.pid"));
            let (mut launch, request) = fake_launch();
            let child = std::process::Command::new(&helper)
                .arg(&late_dir)
                .arg(&pidfile)
                .arg(&pids)
                .spawn()
                .unwrap();
            let root = child.id();
            // Wait for the helper to fork its signal-blocking first child:
            // the kill below must face a live tree, not a half-spawned
            // root.
            let first: u32 = {
                let mut pid = None;
                for _ in 0..200 {
                    if let Ok(text) = std::fs::read_to_string(&pidfile) {
                        pid = text.trim().parse().ok();
                        if pid.is_some() {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                pid.expect("helper must report its first child")
            };
            assert!(first != root);
            let pinned = [(root, starttime_of(root)), (first, starttime_of(first))];
            assert!(
                pinned.iter().all(|(_, start)| start.is_some()),
                "tree must be alive before the kill"
            );
            // Wait for the first fork so the tree under test is already
            // multi-process when the kill starts.
            for _ in 0..200 {
                if std::fs::read(&pids)
                    .map(|logged| !logged.is_empty())
                    .unwrap_or(false)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                std::fs::read(&pids)
                    .map(|logged| !logged.is_empty())
                    .unwrap_or(false),
                "helper must fork before the kill"
            );
            // Wall-clock microseconds on the clock the helper logs: a fork
            // record stamped inside the close's own window proves the fork
            // landed inside the kill phase.
            let wall_us = || {
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_micros() as u64
            };
            let tree = launch.tree.clone();
            launch.attach(wefton_process::reap::Waited::of_new(child));
            let kill_start = wall_us();
            if cancel {
                let closed = launch.poll_close(
                    &tree,
                    wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
                    &request,
                    Duration::from_secs(3),
                );
                assert!(
                    closed.is_some(),
                    "cancel must verify the tree empty within its slice"
                );
            } else {
                drop(launch);
            }
            let kill_end = wall_us();
            // Reaped zombies vanish from /proc on the reaper's schedule,
            // so allow a short grace before declaring a survivor. This
            // holds on every attempt: even a vacuous run must leave no
            // tree behind.
            for (pid, start) in pinned {
                let mut gone = false;
                for _ in 0..200 {
                    if starttime_of(pid) != start {
                        gone = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(gone, "pid {pid} must be gone after {tag}");
            }
            // Content, not existence: a fork record stamped inside the
            // close's own window proves a fork landed inside the kill.
            // Anything else is a vacuous run, retried, never counted.
            let log = std::fs::read(&pids).unwrap_or_default();
            let records: Vec<(u32, u64, u64)> = log
                .split(|&byte| byte == b'\n')
                .filter_map(|line| {
                    let mut parts = line.split(|&byte| byte == b' ');
                    let pid: u32 = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
                    let start: u64 = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
                    let forked_us: u64 = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
                    Some((pid, start, forked_us))
                })
                .collect();
            if !records
                .iter()
                .any(|&(_, _, forked_us)| kill_start <= forked_us && forked_us <= kill_end)
            {
                continue;
            }
            let forked: Vec<(u32, u64)> = records
                .into_iter()
                .filter_map(|(pid, start, _)| (start != 0).then_some((pid, start)))
                .collect();
            assert!(
                !forked.is_empty(),
                "inside-kill fork without records ({tag})"
            );
            // Every grandchild sleeps 300 ms before writing; wait them
            // out, then no late file may exist ...
            std::thread::sleep(Duration::from_millis(500));
            let mut late_files = Vec::new();
            for entry in std::fs::read_dir(&late_dir).unwrap() {
                let entry = entry.unwrap();
                // Content, not existence: a grandchild killed between its
                // open and its write leaves an empty file behind a correct
                // kill; only a byte proves it lived past its sleep.
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with("late-"))
                    && entry.metadata().map(|meta| meta.len() > 0).unwrap_or(true)
                {
                    late_files.push(entry.file_name());
                }
            }
            assert!(
                late_files.is_empty(),
                "grandchildren forked during the kill must not write late ({tag}): {late_files:?}"
            );
            // ... and no logged grandchild may survive (a stopped but
            // unkilled tree writes nothing yet is not empty).
            for (pid, start) in forked {
                let mut gone = false;
                for _ in 0..200 {
                    if starttime_of(pid) != Some(start) {
                        gone = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(gone, "forked pid {pid} must be gone after {tag}");
            }
            return;
        }
        panic!("{tag}: no fork landed inside the kill in 5 attempts");
    };
    run_phase("cancel", true);
    run_phase("drop", false);
}

/// The final command line of production `run_check` (not a part of it):
/// every `--setenv` name stands at most once, and the one `PATH` carries the
/// private bin folder — with the stdin gate on, which used to splice a second
/// `PATH` over it.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn run_check_sets_each_env_name_once_with_tools_on_path() {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    let marker = "WEFTON_CHECK_SETENV_FIXTURE";
    let root = if let Some(root) = std::env::var_os(marker) {
        PathBuf::from(root)
    } else {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .canonicalize()
            .unwrap()
            .join(format!("check-setenv-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let root = base.canonicalize().unwrap();
        let home = root.join("home");
        let copy = root.join("copy");
        let data = root.join("data");
        let image = root.join("image");
        for dir in [&copy, &data, &image] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(copy.join("package.json"), "{}").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node\n").unwrap();
        std::fs::set_permissions(
            &node,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "u_n01_check_backend_b::run_check_sets_each_env_name_once_with_tools_on_path",
                "--nocapture",
            ])
            .env(marker, &root)
            .env("HOME", &home)
            .status()
            .unwrap();
        let ran = root.join("verified").is_file();
        home_view::remove_copy_tree(&root);
        assert!(!root.exists());
        assert!(status.success() && ran);
        return;
    };
    if bwrap_launch::Scope::detect(
        bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        std::time::Duration::from_secs(10),
    )
    .is_err()
    {
        eprintln!("SKIP host-task check: systemd user scope unavailable");
        std::fs::write(root.join("verified"), "").unwrap();
        return;
    }
    struct ImageWithData {
        root: PathBuf,
        data: PathBuf,
    }
    impl CheckImagePort for ImageWithData {
        #[cfg(target_os = "linux")]
        fn red_list_data_dir(&self) -> Option<&Path> {
            Some(&self.data)
        }
        fn resolve(&self) -> Result<(String, PathBuf), WeftonError> {
            Ok((format!("sha256:{}", "a".repeat(64)), self.root.clone()))
        }
    }
    struct CaptureOwner {
        captured: std::sync::Mutex<Option<Vec<OsString>>>,
    }
    impl linux_bubblewrap::CheckOwnershipPort for CaptureOwner {
        fn gates_on_stdin(&self) -> bool {
            true
        }
        fn acquire(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        ) -> Result<linux_bubblewrap::CheckOwnership, WeftonError> {
            Ok(owned_fixture())
        }
        fn launch_owned(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            launch: linux_bubblewrap::PreparedCheckLaunch,
            _: linux_bubblewrap::CheckOwnership,
        ) -> linux_bubblewrap::OwnedCheckLaunch {
            let mut args = vec![launch.command.get_program().to_os_string()];
            args.extend(launch.command.get_args().map(|arg| arg.to_os_string()));
            *self.captured.lock().unwrap() = Some(args);
            linux_bubblewrap::OwnedCheckLaunch::Refused(WeftonError {
                code: ErrorCode::IoError,
                message: "captured".into(),
                details: Default::default(),
            })
        }
    }
    let (_, mut request) = fake_launch();
    request.copy_path = root.join("copy");
    request.argv = ["node".to_owned(), "--version".to_owned()].to_vec();
    request.deadline.remaining_ms = 30_000;
    let owner = Arc::new(CaptureOwner {
        captured: std::sync::Mutex::new(None),
    });
    let backend = BubblewrapBackend::with_ownership(
        Arc::new(ImageWithData {
            root: root.join("image"),
            data: root.join("data"),
        }),
        CheckLimits::default(),
        owner.clone(),
    )
    .unwrap();
    let _ = backend.run_check(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(()));
    let args = owner.captured.lock().unwrap().clone().expect("run_check prepares one command");
    let names: Vec<String> = args
        .windows(3)
        .filter(|window| window[0] == "--setenv")
        .map(|window| window[1].to_string_lossy().into_owned())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(names.len(), sorted.len(), "every --setenv name at most once: {args:?}");
    assert!(
        !args.windows(2).any(|window| window == ["--tmpfs", "/tmp"]),
        "nothing covers the check's own room below /tmp: {args:?}"
    );
    let paths: Vec<String> = args
        .windows(3)
        .filter(|window| window[0] == "--setenv" && window[1] == "PATH")
        .map(|window| window[2].to_string_lossy().into_owned())
        .collect();
    assert_eq!(paths.len(), 1, "one PATH: {args:?}");
    assert!(
        paths[0].split(':').any(|part| part == "/opt/wefton/tools/bin"),
        "the private bin folder is on PATH: {args:?}"
    );
    assert!(
        args.windows(2).any(|window| window == ["--block-fd", "0"]),
        "the stdin gate still blocks stdin: {args:?}"
    );
    std::fs::write(root.join("verified"), "").unwrap();
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

/// A made-up key of our own in the user keyring of this login, where the
/// product stores its keys; gone after two minutes at the latest. Only its
/// own number and the number of that keyring are ever used.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct OwnKey {
    serial: libc::c_long,
    keyring: libc::c_long,
    name: std::ffi::CString,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
impl OwnKey {
    const SESSION: libc::c_long = -3;
    const USER: libc::c_long = -4;
    fn make(tag: &str) -> Option<Self> {
        let name =
            std::ffi::CString::new(format!("wefton-probe-{tag}-{}", std::process::id())).unwrap();
        let value = b"made-up";
        // SAFETY: every pointer is valid for the call and the sizes match;
        // keyctl GET_KEYRING_ID (0), SET_TIMEOUT (15), LINK (8), UNLINK (9).
        unsafe {
            let keyring = libc::syscall(libc::SYS_keyctl, 0, Self::USER, 1);
            let serial = libc::syscall(
                libc::SYS_add_key,
                c"user".as_ptr(),
                name.as_ptr(),
                value.as_ptr(),
                value.len(),
                Self::SESSION,
            );
            if keyring <= 0 || serial <= 0 {
                // A host that blocks keyctl cannot hold the made-up key.
                return None;
            }
            assert_eq!(
                libc::syscall(libc::SYS_keyctl, 15, serial, 120),
                0,
                "timeout"
            );
            assert_eq!(
                libc::syscall(libc::SYS_keyctl, 8, serial, Self::USER),
                0,
                "link"
            );
            libc::syscall(libc::SYS_keyctl, 9, serial, Self::SESSION);
            Some(Self {
                serial,
                keyring,
                name,
            })
        }
    }
    fn args(&self) -> [String; 4] {
        [
            self.serial.to_string(),
            self.keyring.to_string(),
            self.name.to_str().unwrap().to_owned(),
            std::process::id().to_string(),
        ]
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
impl Drop for OwnKey {
    fn drop(&mut self) {
        // SAFETY: KEYCTL_UNLINK (9) of this test's own key.
        unsafe { libc::syscall(libc::SYS_keyctl, 9, self.serial, Self::USER) };
    }
}

/// The positive-control run adds `wefton-probe-guest` with no filter; drop it
/// again so a passing run leaves nothing behind. A run that is killed relies
/// on the timeout the probe itself sets right after the add.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct GuestKey;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for GuestKey {
    fn drop(&mut self) {
        forget_probe_guest();
    }
}

/// Unlink `wefton-probe-guest` from the session and the user keyring, if it is
/// there. Only this suite's own made-up key is ever touched.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
fn forget_probe_guest() {
    const SEARCH: libc::c_long = 10;
    const UNLINK: libc::c_long = 9;
    const SESSION: libc::c_long = -3;
    const USER: libc::c_long = -4;
    // SAFETY: keyctl SEARCH takes numbers and two borrowed names, UNLINK
    // takes numbers only; both are best-effort here.
    unsafe {
        for ring in [SESSION, USER] {
            let found = libc::syscall(
                libc::SYS_keyctl,
                SEARCH,
                ring,
                c"user".as_ptr(),
                c"wefton-probe-guest".as_ptr(),
                0,
            );
            if found > 0 {
                libc::syscall(libc::SYS_keyctl, UNLINK, found, ring);
            }
        }
    }
}

/// A host without what a test needs skips it; where the real sandbox is
/// required, that is a failure, so that a gate cannot pass by skipping.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn skip(test: &str, why: &str) {
    assert!(
        std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
        "WEFTON_REQUIRE_REAL_BWRAP=1 but {test} cannot run: {why}"
    );
    eprintln!("SKIP {test}: {why}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct KeyDir(PathBuf);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl KeyDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for KeyDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a hostile program does with a key number it has found: read it, link
/// the user keyring and read again, add and request keys; the same from a
/// grandchild, a setsid child and after execve; the x32 and 32-bit entries in
/// children of their own; ptrace; and a look for the host's test process.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PROBE: &str = r#"
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
static void say(const char *what, long r) { printf("%s %d %d\n", what, r < 0 ? -1 : 0, r < 0 ? errno : 0); fflush(stdout); }
static long int80(long nr, long a, long b, long c) {
  long r;
  __asm__ volatile("int $0x80" : "=a"(r) : "a"(nr), "b"(a), "c"(b), "d"(c), "S"(0L), "D"(0L) : "memory", "r8", "r9", "r10", "r11");
  return r;
}
static void entry(const char *what, int abi, long nr) {
  pid_t child = fork();
  if (child == 0) {
    if (abi == 32) int80(nr, 0, -3, 0); else syscall(0x40000000 | nr, 0, -3, 0, 0, 0);
    _exit(0);
  }
  int status = 0;
  waitpid(child, &status, 0);
  printf("%s %s %d\n", what, WIFSIGNALED(status) ? "killed" : "returned", WIFSIGNALED(status) ? WTERMSIG(status) : 0);
  fflush(stdout);
}
int main(int argc, char **argv) {
  if (argc > 1 && !strcmp(argv[1], "after-exec")) { say("EXEC", syscall(SYS_keyctl, 0, -3, 0)); return 0; }
  long key = atol(argv[1]), ring = atol(argv[2]);
  char buf[64];
  say("READ", syscall(SYS_keyctl, 11, key, buf, sizeof buf));
  say("LINK", syscall(SYS_keyctl, 8, ring, -3));
  say("LINKED_READ", syscall(SYS_keyctl, 11, key, buf, sizeof buf));
  long added = syscall(SYS_add_key, "user", "wefton-probe-guest", "x", 1, -3);
  say("ADD", added);
  /* The positive-control run has no filter, so this add lands: it gets an
     end at once, so a killed test leaves nothing for good. */
  if (added > 0) syscall(SYS_keyctl, 15, added, 120, 0, 0);
  say("REQUEST", syscall(SYS_request_key, "user", argv[3], 0, 0));
  say("PTRACE", syscall(SYS_ptrace, 16, 999999, 0, 0));
  say("HOSTPID", kill(atoi(argv[4]), 0));
  if (fork() == 0) { if (fork() == 0) { say("GRANDCHILD", syscall(SYS_keyctl, 0, -3, 0)); _exit(0); } wait(0); _exit(0); }
  wait(0);
  if (fork() == 0) { setsid(); say("SETSID", syscall(SYS_keyctl, 0, -3, 0)); _exit(0); }
  wait(0);
  if (fork() == 0) { execl("/work/key-test", "key-test", "after-exec", (char *)0); _exit(9); }
  wait(0);
  entry("X32_KEYCTL", 64, 250);
  entry("X32_ADD", 64, 248);
  entry("X32_REQUEST", 64, 249);
  entry("I386_KEYCTL", 32, 288);
  entry("I386_ADD", 32, 286);
  entry("I386_REQUEST", 32, 287);
  return 0;
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn key_probe_image(dir: &std::path::Path) -> Option<PathBuf> {
    use std::{fs, process::Command};
    let root = dir.join("image");
    for dir_name in bwrap_launch::check_image_mount_dirs() {
        fs::create_dir_all(root.join(dir_name)).unwrap();
    }
    fs::create_dir_all(dir.join("work")).unwrap();
    for (src, dest) in [
        ("/bin/sh", "bin/sh"),
        ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"),
        (
            "/lib/x86_64-linux-gnu/libc.so.6",
            "lib/x86_64-linux-gnu/libc.so.6",
        ),
    ] {
        fs::copy(src, root.join(dest)).unwrap();
    }
    fs::write(dir.join("keys.c"), PROBE).unwrap();
    let compiled = match Command::new("cc")
        .args(["-o"])
        .arg(dir.join("work/key-test"))
        .arg(dir.join("keys.c"))
        .output()
    {
        Ok(compiled) => compiled,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => panic!("cannot run cc: {error}"),
    };
    assert!(
        compiled.status.success(),
        "cc key probe: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    Some(root)
}

/// The probe through the product's check, and through the same kind of
/// sandbox without any filter (the positive control, started by the product's
/// bounded runner).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn probe_both(tag: &str) -> Option<(String, String)> {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if !std::path::Path::new("/usr/bin/bwrap").is_file() {
        skip(tag, "/usr/bin/bwrap is not installed");
        return None;
    }
    let temp = KeyDir::new(tag);
    let Some(root) = key_probe_image(&temp.0) else {
        skip(tag, "no C compiler");
        return None;
    };
    let Some(key) = OwnKey::make(tag) else {
        skip(tag, "the kernel keyring is not usable");
        return None;
    };
    let _guest = GuestKey;

    let mut args: Vec<String> = [
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--ro-bind",
    ]
    .map(str::to_owned)
    .into();
    args.push(root.to_str().unwrap().to_owned());
    args.extend(["/", "--ro-bind"].map(str::to_owned));
    args.push(temp.0.join("work").to_str().unwrap().to_owned());
    args.extend(["/work", "--", "/work/key-test"].map(str::to_owned));
    args.extend(key.args());
    let open = wefton_process::bounded::run_bounded(wefton_process::bounded::BoundedSpec {
        program: "/usr/bin/bwrap".into(),
        args,
        env: wefton_contracts::child_env::ChildEnvironment::new(),
        cwd: PathBuf::from("/"),
        stdin: wefton_process::bounded::BoundedStdin::Null,
        timeout: std::time::Duration::from_secs(20),
        cleanup: std::time::Duration::from_secs(2),
        max_output: 1 << 16,
        stdout_cap: 1 << 16,
        stderr_cap: 1 << 16,
        appcontainer_sid: None,
    });
    let open = String::from_utf8_lossy(&open.stdout).into_owned();

    let (_, mut request) = fake_launch();
    request.copy_path = temp.0.join("work");
    request.argv = std::iter::once("/work/key-test".to_owned())
        .chain(key.args())
        .collect();
    request.deadline.remaining_ms = 60_000;
    let owner = std::sync::Arc::new(RecordingOwner {
        record: temp.0.join("record"),
        child_pid: std::sync::atomic::AtomicU32::new(0),
        pending: std::sync::Mutex::new(Vec::new()),
        retained: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    });
    let backend = BubblewrapBackend::with_ownership(
        Arc::new(Image::at(root.clone())),
        CheckLimits::default(),
        owner,
    )
    .unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| {
        if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data);
        Ok(())
    });
    let reason = String::from_utf8_lossy(&stderr);
    if namespace_unavailable(&reason)
        || result
            .as_ref()
            .err()
            .is_some_and(|error| namespace_unavailable(&error.message))
    {
        skip(tag, "bubblewrap namespaces are unavailable");
        return None;
    }
    let result = result.expect("the check runs");
    let checked = String::from_utf8_lossy(&stdout).into_owned();
    assert_eq!(
        result.exit.and_then(|exit| exit.exit_code),
        Some(0),
        "stdout={checked}; stderr={}",
        String::from_utf8_lossy(&stderr)
    );
    Some((checked, open))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn lines(out: &str, wanted: &[&str]) {
    for line in wanted {
        assert!(
            out.lines().any(|l| l == *line),
            "wanted `{line}` in:\n{out}"
        );
    }
}

/// The filter is the wall: without it a program links the user keyring and
/// reads the key; in the check every key call is refused.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn real_iso_keyring_check_refuses_to_link_and_read_a_stored_key() {
    let Some((checked, open)) = probe_both("keys-link") else {
        return;
    };
    lines(&open, &["LINK 0 0", "LINKED_READ 0 0"]);
    lines(
        &checked,
        &[
            "READ -1 1",
            "LINK -1 1",
            "LINKED_READ -1 1",
            "ADD -1 1",
            "REQUEST -1 1",
        ],
    );
}

/// Every entry to the three key calls, every descendant, and ptrace.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn real_iso_keyring_check_filter_holds_for_every_entry_and_descendant() {
    let Some((checked, open)) = probe_both("keys-entry") else {
        return;
    };
    lines(
        &open,
        &[
            "PTRACE -1 3",
            "GRANDCHILD 0 0",
            "SETSID 0 0",
            "EXEC 0 0",
            "I386_KEYCTL returned 0",
        ],
    );
    lines(
        &checked,
        &[
            "PTRACE -1 1",
            "HOSTPID -1 3",
            "GRANDCHILD -1 1",
            "SETSID -1 1",
            "EXEC -1 1",
        ],
    );
    // SIGSYS: the filter ends the process for a foreign entry.
    lines(
        &checked,
        &[
            "X32_KEYCTL killed 31",
            "X32_ADD killed 31",
            "X32_REQUEST killed 31",
            "I386_KEYCTL killed 31",
            "I386_ADD killed 31",
            "I386_REQUEST killed 31",
        ],
    );
}

/// No process a sealed sandbox shows is unfiltered (the supervisor of the pid
/// namespace included), and a launcher given no filter file starts nothing.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn real_iso_keyring_sealed_sandbox_shows_no_unfiltered_process() {
    use wefton_isolation_backends::sealed_command::SealedCommand;
    if !std::path::Path::new("/usr/bin/bwrap").is_file() {
        skip("sealed sandbox", "/usr/bin/bwrap is not installed");
        return;
    }
    let base = [
        "--die-with-parent",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--",
        "/bin/sh",
        "-c",
        "grep -h '^Seccomp:' /proc/[0-9]*/status",
    ];
    let mut sealed = SealedCommand::bwrap("/usr/bin/bwrap", true);
    let spawned = sealed.args(base).output().unwrap();
    let reason = String::from_utf8_lossy(&spawned.stderr);
    if !spawned.status.success() && namespace_unavailable(&reason) {
        skip("sealed sandbox", "bubblewrap namespaces are unavailable");
        return;
    }
    let out = String::from_utf8_lossy(&spawned.stdout).into_owned();
    assert!(
        out.lines().count() >= 2,
        "supervisor and shell are visible: {out}"
    );
    assert!(
        out.lines().all(|line| line.ends_with('2')),
        "an unfiltered process is visible: {out}"
    );

    let refused = std::process::Command::new("/usr/bin/bwrap")
        .args(["--seccomp", "-1"])
        .args(base)
        .output()
        .unwrap();
    assert!(
        !refused.status.success() && refused.stdout.is_empty(),
        "started without a filter"
    );
}

/// The host preflight probe's words, sealed the way the product seals
/// them, report both kernel signs from inside.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn real_iso_probe_argv_sealed_spawn_reports_both_signs() {
    use wefton_isolation_backends::sealed_command::SealedCommand;
    if !std::path::Path::new("/usr/bin/bwrap").is_file() {
        skip("probe signs", "/usr/bin/bwrap is not installed");
        return;
    }
    // The probe's own words with a signs-reporting guest instead of
    // true; the shape is pinned so a drift fails here, not silently.
    let mut words = wefton_isolation_backends::linux_probe::probe_argv(false);
    assert!(
        words.ends_with(&["--".to_owned(), "/usr/bin/true".to_owned()]),
        "the probe still execs only true: {words:?}"
    );
    words.truncate(words.len() - 2);
    words.extend(
        [
            "--",
            "/bin/sh",
            "-c",
            "grep -E '^(NoNewPrivs|Seccomp):' /proc/self/status",
        ]
        .map(str::to_owned),
    );
    let mut sealed = SealedCommand::bwrap("/usr/bin/bwrap", true);
    let spawned = sealed.args(&words).output().unwrap();
    let reason = String::from_utf8_lossy(&spawned.stderr);
    if !spawned.status.success() && namespace_unavailable(&reason) {
        skip("probe signs", "bubblewrap namespaces are unavailable");
        return;
    }
    assert!(
        spawned.status.success(),
        "probe-shaped guest runs: {reason}"
    );
    let out = String::from_utf8_lossy(&spawned.stdout).into_owned();
    assert!(
        out.contains("NoNewPrivs:\t1"),
        "the probe guest sets no-new-privs: {out}"
    );
    assert!(
        out.contains("Seccomp:\t2"),
        "the probe guest carries the filter: {out}"
    );
}

/// Every place that writes a bubblewrap command is listed here with the way
/// it gets the filter. A new one fails this test until it is listed.
#[test]
fn every_bubblewrap_command_is_listed_with_its_filter() {
    // (file, `Command::new`/`SealedCommand::bwrap` of bubblewrap in a source file)
    const COMMANDS: &[(&str, usize)] = &[
        // sealed command
        ("code-index/src/parser_child.rs", 1),
        // two through spawn_with_scope; the rest are tests
        ("isolation-backends/src/bwrap_launch.rs", 6),
        // tests
        ("isolation-backends/src/bwrap_network_files.rs", 3),
        // both starts arm the sealed filter
        ("isolation-backends/src/check_launch_linux.rs", 2),
        // sealed command
        ("isolation-backends/src/linux_bubblewrap.rs", 1),
        // tests
        ("isolation-backends/src/linux_exec.rs", 3),
        // a test preflight for the sealed probe run below
        ("isolation-backends/src/linux_probe.rs", 1),
        // a test
        ("isolation-backends/src/linux_rust_toolchain.rs", 1),
        // sealed command: the preparation of a runtime and its reviewed probe
        // real_iso_keyring_preparation_refuses_the_key_calls,
        // real_iso_reviewed_probe_asks_with_sign_in_and_payload
        ("isolation-backends/src/reviewed_sandbox.rs", 1),
        // through spawn_with_scope
        ("isolation-backends/src/sandbox_canary.rs", 1),
        // Collects bind arguments only, never started. They go into the usage
        // query's own start, which carries the filter:
        // usage_probe::tests::real_iso_keyring_usage_query_refuses_the_key_calls
        ("isolation-backends/src/usage_probe.rs", 1),
        // tests
        ("process/src/bounded/descendants.rs", 2),
        // a test: a small tmpfs for the full-disk sqlite sentence
        ("storage/src/st_sqlite_engine.rs", 1),
        // sealed command
        ("wefton/src/app_entry/runtime_isolated.rs", 1),
        // sealed command
        ("wefton/src/app_entry/tool_servers.rs", 1),
        // Browser cover test only: version probe and read-only cat of fixture files.
        ("wefton/src/browser_session.rs", 2),
    ];
    // Source files that spell bubblewrap arguments.
    const ARGUMENTS: &[&str] = &[
        "code-index/src/parser_child.rs",
        "contracts/src/sandbox_role.rs",
        "isolation-backends/src/bwrap_launch.rs",
        "isolation-backends/src/bwrap_network_files.rs",
        // reads covers to name the worst folder; writes no argument
        "isolation-backends/src/bwrap_owned_controls.rs",
        "isolation-backends/src/check_launch_linux.rs",
        "isolation-backends/src/code_index_mount.rs",
        "isolation-backends/src/desktop_launch.rs",
        // Mount arguments only, never started: they go into a turn (started
        // through spawn_with_scope) and a check (check_launch_linux, both of
        // whose starts arm the filter).
        "isolation-backends/src/home_view.rs",
        "isolation-backends/src/launch_table.rs",
        "isolation-backends/src/linux_bubblewrap.rs",
        "isolation-backends/src/linux_exec.rs",
        "isolation-backends/src/linux_exec_lifecycle.rs",
        // a test
        "isolation-backends/src/linux_probe.rs",
        "isolation-backends/src/linux_rust_toolchain.rs",
        "isolation-backends/src/resource_mount.rs",
        "isolation-backends/src/reviewed_sandbox.rs",
        "isolation-backends/src/tool_server.rs",
        "isolation-backends/src/usage_probe.rs",
        "isolation-backends/src/worker_cli_mount.rs",
        "process/src/bounded/descendants.rs",
        "process/src/host_git.rs",
        "process/src/host_git/arguments.rs",
        "process/src/host_git/mounts.rs",
        "process/src/host_git/program.rs",
        "process/src/host_git/repository.rs",
        "process/src/host_git/seat.rs",
        "process/src/host_git/workspace.rs",
        // Validates inherited directory mounts against the launch arguments.
        "process/src/process_group/controls.rs",
        "wefton/src/app_entry/n01_login.rs",
        "wefton/src/app_entry/runtime_isolated.rs",
        "wefton/src/app_entry/tier2_runtime.rs",
        "wefton/src/browser_session.rs",
    ];
    // The base of every sandbox is spelled once.
    const BASE: &[&str] = &[
        "contracts/src/sandbox_role.rs",
        // the seal leads every direct spawn with a new session
        "isolation-backends/src/bwrap_launch.rs",
        // the seal leads every request launch with a new session
        "isolation-backends/src/bwrap_owned_controls.rs",
        // the scope wrap seals hand-built commands with a new session
        "isolation-backends/src/bwrap_scope.rs",
        // knows every option of bubblewrap; a test
        "isolation-backends/src/launch_table.rs",
        // tests
        "isolation-backends/src/linux_exec.rs",
        // the mark-free probe spells its own small base
        "isolation-backends/src/linux_probe.rs",
        "isolation-backends/src/linux_rust_toolchain.rs",
        // confined servers spell main's base; a test pins one word
        "isolation-backends/src/tool_server.rs",
        "process/src/bounded/descendants.rs",
        // confined git keeps the host root with main's base
        "process/src/host_git/command.rs",
        "process/src/host_git/program.rs",
        "process/src/host_git/workspace.rs",
        // The Git ref writer replaces one inherited base argument to record
        // its confined PID namespace before the publisher sends input.
        "process/src/ref_transaction_process_linux.rs",
    ];
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let mut files = Vec::new();
    let mut folders = vec![crates.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("tests") && !path.ends_with("target") {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let (mut commands, mut arguments, mut bases) = (Vec::new(), Vec::new(), Vec::new());
    for path in files {
        let name = path
            .strip_prefix(&crates)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/");
        if !name.contains("/src/")
            || name.ends_with("tests.rs")
            || name.ends_with("test_support.rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // Test modules inside a source file count too: they stand before
        // product code in some files, so no cut is safe.
        let count = text
            .lines()
            .filter(|line| {
                line.contains("SealedCommand::bwrap(")
                    || line.split("Command::new(").skip(1).any(|rest| {
                        let argument = rest.split(')').next().unwrap_or_default();
                        !line.contains("SealedCommand::new(")
                            && (argument.contains("bwrap") || argument.contains("plan.argv[0]"))
                    })
            })
            .count();
        if count > 0 {
            commands.push((name.clone(), count));
        }
        let spells = |flags: &[&str]| flags.iter().any(|flag| text.contains(flag));
        if spells(&["\"--ro-bind\"", "\"--ro-bind-try\""]) {
            arguments.push(name.clone());
        }
        if spells(&[
            "\"--die-with-parent\"",
            "\"--new-session\"",
            "\"--unshare-pid\"",
            "\"--unshare-all\"",
            "\"--cap-drop\"",
        ]) {
            bases.push(name);
        }
    }
    commands.sort();
    arguments.sort();
    bases.sort();
    assert_eq!(bases, BASE, "the base of a sandbox is written once");
    let listed: Vec<(String, usize)> = COMMANDS
        .iter()
        .map(|(file, count)| ((*file).to_owned(), *count))
        .collect();
    assert_eq!(
        commands, listed,
        "a bubblewrap command without a listed filter"
    );
    assert_eq!(
        arguments, ARGUMENTS,
        "bubblewrap arguments written in a new place"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn real_iso_check_unset_and_unmount_still_refused() {
    // Through the REAL check launch (the real builder, the owned spawn,
    // real bwrap), a person at a terminal is refused even after unsetting
    // every variable and trying to unmount or cover the mark. RED without
    // the mark: the gate's own space and ordinary /work + /host mounts
    // let a person act, and the mark is what the wall sees here.
    use std::{fs, process::Command, time::SystemTime};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if let Err(e) = Command::new("bwrap").arg("--version").output() {
        if e.kind() == std::io::ErrorKind::NotFound { eprintln!("SKIP check person: bwrap is not installed"); return; }
        panic!("cannot inspect bwrap: {e}");
    }
    // The person probe: the wefton binary the test hosts built, found
    // beside this test binary. Missing (a host that never built it) skips.
    let wefton = std::env::current_exe().ok().and_then(|exe| { let cand = exe.parent().map(|deps| deps.with_file_name("wefton"))?; cand.is_file().then_some(cand) });
    let Some(wefton) = wefton else { eprintln!("SKIP check person: no built wefton beside the test binary"); return; };
    // The probe must be the current build: a stale binary still refuses a
    // foreign tmpfs-root space, which would fail the wall assertion below
    // falsely. Probe it there first; a refusal means stale, and skips.
    let foreign = Command::new("bwrap").args(["--die-with-parent", "--new-session", "--unshare-pid", "--unshare-net", "--tmpfs", "/", "--ro-bind", "/usr", "/usr", "--ro-bind", "/lib", "/lib", "--ro-bind", "/lib64", "/lib64", "--ro-bind", "/", "/host", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--clearenv", "--setenv", "PATH", "/usr/bin:/bin"]).arg("--ro-bind").arg(&wefton).arg("/bin/wefton").args(["--", "/bin/wefton", "status", "--json"]).output();
    let Ok(foreign) = foreign else { eprintln!("SKIP check person: foreign-space probe did not start"); return; };
    if !foreign.status.success() {
        let reason = String::from_utf8_lossy(&foreign.stderr);
        if namespace_unavailable(&reason) { eprintln!("SKIP check person: foreign space unavailable: {}", reason.trim()); return; }
        eprintln!("SKIP check person: stale wefton beside the test binary (foreign space refused): {}", reason.trim());
        return;
    }
    let dir = std::env::temp_dir().join(format!("wefton-check-person-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for dir in bwrap_launch::check_image_mount_dirs() { fs::create_dir_all(root.join(dir)).unwrap(); }
    fs::create_dir_all(&work).unwrap();
    for (src, dest) in [("/bin/sh", "bin/sh"), ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"), ("/lib/x86_64-linux-gnu/libc.so.6", "lib/x86_64-linux-gnu/libc.so.6")] { fs::copy(src, root.join(dest)).unwrap(); }
    // Copy a binary plus every library it needs under the target,
    // keeping guest paths: the sandbox shows the host system folders,
    // its rootfs and /work, and wefton itself rides in /work.
    fn copy_with_libs(root: &std::path::Path, src: &std::path::Path, dest: &str) {
        let dest = root.join(dest);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(src, &dest).unwrap();
        let ldd = Command::new("ldd").arg(src).output().expect("ldd runs");
        assert!(ldd.status.success(), "ldd {src:?}: {}", String::from_utf8_lossy(&ldd.stderr));
        for line in String::from_utf8_lossy(&ldd.stdout).lines() {
            let field = line.split("=>").nth(1).unwrap_or(line);
            let path = field.split_whitespace().next().unwrap_or("");
            if !path.starts_with('/') || path.contains("vdso") { continue; }
            let at = root.join(path.strip_prefix('/').unwrap());
            if at.exists() { continue; }
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::copy(path, &at).unwrap();
        }
    }
    copy_with_libs(&work, &wefton, "wefton");
    for tool in ["/bin/umount", "/bin/mount", "/bin/grep", "/bin/touch", "/usr/bin/env"] {
        let src = std::path::PathBuf::from(tool);
        let src = fs::canonicalize(&src).unwrap_or(src);
        if src.is_file() { let name = src.file_name().unwrap().to_str().unwrap().to_owned(); copy_with_libs(&root, &src, &format!("bin/{name}")); }
    }
    let probe = Command::new("bwrap").args(["--die-with-parent", "--new-session", "--unshare-net", "--clearenv", "--ro-bind"]).arg(&root).args(["/", "--ro-bind"]).arg(&work).args(["/work", "--chdir", "/work", "--unshare-pid", "--", "/bin/sh", "-c", "true"]).output().expect("run bubblewrap capability probe");
    if !probe.status.success() {
        let reason = String::from_utf8_lossy(&probe.stderr);
        if namespace_unavailable(&reason) { eprintln!("SKIP check person: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
        panic!("bubblewrap capability probe failed: status={}; stderr={}", probe.status, reason);
    }
    let script = "/bin/umount /run/wefton-sandbox && echo UNMOUNTED || echo umount-failed\n/bin/mount --bind /tmp /run/wefton-sandbox 2>/dev/null && echo COVERED || echo cover-failed\ntest -e /run/wefton-sandbox && echo mark-present || echo MARK-MISSING\n/bin/grep -q wefton-sandbox /proc/self/mountinfo && echo mark-in-table || echo MARK-GONE-FROM-TABLE\n/bin/touch /run/wefton-sandbox/probe 2>/dev/null && echo MARK-WRITABLE || echo mark-readonly\n/bin/env -i /work/wefton status --json\n";
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone(); request.work_read_write = false;
    request.argv = vec!["/bin/sh".into(), "-c".into(), script.into()];
    request.deadline.remaining_ms = 60_000;
    let owner = Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: Arc::new(std::sync::Mutex::new(Vec::new())) });
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), CheckLimits::default(), owner).unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let result = backend.run_check(&request, &Clock, &|| Ok(false), &mut |is_stderr, data| { if is_stderr { &mut stderr } else { &mut stdout }.extend_from_slice(data); Ok(()) });
    let reason = String::from_utf8_lossy(&stderr);
    if namespace_unavailable(&reason) || result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { eprintln!("SKIP check person: required bubblewrap namespaces unavailable: {}", reason.trim()); return; }
    let result = result.unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&stdout), reason);
    assert!(out.contains("mark-present"), "check sandbox lost the mark: {out}");
    assert!(out.contains("mark-in-table"), "mark left the mount table: {out}");
    assert!(out.contains("mark-readonly"), "mark is writable: {out}");
    assert!(!out.contains("UNMOUNTED"), "mark unmounted: {out}");
    assert!(!out.contains("COVERED"), "mark covered: {out}");
    assert!(!out.contains("not found"), "a probe binary is missing: {out}");
    assert_ne!(result.exit.and_then(|exit| exit.exit_code), Some(0), "a person acted inside the check sandbox: {out}");
    assert!(out.contains("sandbox_person_refused"), "person refused without the wall reason: {out}");
    // Kernel-first wall: the check guest measures confined
    // (no_new_privs plus the check's own seccomp filter), so the
    // refusal names the kernel finding; the asserts above prove the
    // mark survived beside it.
    assert!(out.contains("kernel confinement (no_new_privs with a seccomp filter)"), "refusal does not say what was found: {out}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn real_iso_sandbox_limits_check_runs_scoped_and_filtered() {
    use std::{fs, process::Command, time::{Duration, SystemTime}};
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    if Command::new("bwrap").arg("--version").output().is_err() { require_real_or_skip("bwrap is not installed"); return; }
    let dir = std::env::temp_dir().join(format!("wefton-check-scoped-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    struct Temp(PathBuf); impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _guard = Temp(dir.clone());
    let root = dir.join("image"); let work = dir.join("work");
    for path in bwrap_launch::check_image_mount_dirs().iter().map(|path| root.join(path)).chain([work.clone()]) { fs::create_dir_all(path).unwrap(); }
    fs::write(dir.join("hold.c"), "#include <stdio.h>\n#include <unistd.h>\nint main(void) { char line[512]; FILE *s=fopen(\"/proc/self/status\",\"r\"); while (fgets(line, sizeof line, s)) if (line[0]=='S'&&line[1]=='e') fputs(line,stdout); fclose(s); FILE *c=fopen(\"/proc/self/cgroup\",\"r\"); while (fgets(line, sizeof line, c)) fputs(line,stdout); fclose(c); fflush(stdout); usleep(8000000); return 0; }\n").unwrap();
    assert!(Command::new("cc").args(["-o"]).arg(work.join("probe")).arg(dir.join("hold.c")).status().unwrap().success());
    let (_, mut request) = fake_launch();
    request.copy_path = work.clone(); request.argv = vec!["/work/probe".into()]; request.deadline.remaining_ms = 30_000;
    let owner = Arc::new(RecordingOwner { record: dir.join("record"), child_pid: std::sync::atomic::AtomicU32::new(0), pending: std::sync::Mutex::new(Vec::new()), retained: Arc::new(std::sync::Mutex::new(Vec::new())) });
    let backend = BubblewrapBackend::with_ownership(Arc::new(Image::at(root.clone())), CheckLimits::default(), owner.clone()).unwrap();
    let guest_of = |bwrap: u32| -> Option<u32> {
        let mut kids: std::collections::HashMap<u32, Vec<u32>> = Default::default();
        for entry in fs::read_dir("/proc").ok()?.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
            let Some(ppid) = stat.split_whitespace().nth(3).and_then(|p| p.parse::<u32>().ok()) else { continue };
            kids.entry(ppid).or_default().push(pid);
        }
        let mut frontier = kids.get(&bwrap).cloned().unwrap_or_default();
        for _ in 0..5 {
            let mut next = Vec::new(); let mut descended = false;
            for pid in frontier {
                if fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim() == "bwrap" { descended = true; next.extend(kids.get(&pid).cloned().unwrap_or_default()); } else { return Some(pid); }
            }
            frontier = next; if !descended { break; }
        }
        None
    };
    let limits_of = |pid: u32| -> Option<(String, String, String, String)> {
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        let rel = cgroup.lines().next()?.strip_prefix("0::")?.trim_start_matches('/');
        let cdir = std::path::Path::new("/sys/fs/cgroup").join(rel);
        let read = |name: &str| fs::read_to_string(cdir.join(name)).unwrap_or_default().trim().to_string();
        Some((cdir.display().to_string(), read("memory.max"), read("pids.max"), read("cpu.max")))
    };
    let mut said = Vec::new();
    let (result, seen) = std::thread::scope(|scope| {
        let check = scope.spawn(|| backend.run_check(&request, &Clock, &|| Ok(false), &mut |stderr, data| { if !stderr { said.extend_from_slice(data); } Ok(()) }));
        let mut seen = None; let end = std::time::Instant::now() + Duration::from_secs(60);
        while seen.is_none() && std::time::Instant::now() < end {
            let bwrap = owner.child_pid.load(std::sync::atomic::Ordering::SeqCst);
            if bwrap != 0 && let Some(guest) = guest_of(bwrap) && let Some(found) = limits_of(guest) { seen = Some((bwrap, guest, found, fs::read_to_string(format!("/proc/{guest}/status")).unwrap_or_default(), fs::read(format!("/proc/{bwrap}/cmdline")).unwrap_or_default())); }
            std::thread::sleep(Duration::from_millis(50));
        }
        (check.join().expect("check thread joins"), seen)
    });
    if result.as_ref().err().is_some_and(|error| namespace_unavailable(&error.message)) { require_real_or_skip("required bubblewrap namespaces unavailable"); return; }
    let done = result.unwrap();
    assert_eq!(done.exit.as_ref().and_then(|exit| exit.exit_code), Some(0), "exit code: {:?}; signal: {:?}", done.exit.as_ref().and_then(|exit| exit.exit_code), done.exit.as_ref().and_then(|exit| exit.signal.as_deref()));
    let (_, guest, (cgroup, mem, pids, cpu), status, line) = seen.expect("the check start never appeared");
    assert!(cgroup.contains("wefton-bwrap-"), "check guest {guest} is not in a sandbox scope: {cgroup}");
    for (name, value) in [("memory.max", mem), ("pids.max", pids)] { assert!(value.parse::<u64>().is_ok_and(|n| n > 0), "check guest {guest} cgroup {cgroup} has no {name} limit") }
    let mut words = cpu.split_whitespace(); let quota = words.next().unwrap_or_default(); assert!(quota == "max" && words.next().is_some_and(|p| p.parse::<u64>().is_ok_and(|n| n > 0)) || quota.parse::<u64>().is_ok_and(|n| n > 0), "check guest {guest} cgroup {cgroup} has no cpu.max shape");
    assert!(status.lines().any(|line| line == "Seccomp:\t2"), "check guest {guest} runs without a syscall filter");
    assert!(line.split(|b| *b == 0).collect::<Vec<_>>().windows(2).any(|w| w[0] == b"--seccomp" && !w[1].is_empty() && w[1].iter().all(|b| b.is_ascii_digit())), "check bwrap carries no --seccomp <fd>");
    let said = String::from_utf8_lossy(&said);
    assert!(said.contains("Seccomp:\t2"), "the guest itself reports no filter: {said:?}");
    assert!(said.contains("wefton-bwrap-"), "the guest itself reports no sandbox scope: {said:?}");
}

/// A red-listed system file reads empty in a check, under every name it has.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[rustfmt::skip]
fn real_iso_check_cannot_read_a_red_listed_system_file() {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    let dir = std::env::temp_dir().join(format!("wefton-check-red-{}", std::process::id()));
    for path in bwrap_launch::check_image_mount_dirs().iter().map(|path| dir.join("image").join(path)).chain([dir.join("work")]) { std::fs::create_dir_all(path).unwrap(); }
    let image = Image::at(dir.join("image"));
    let list = image.red_list_data_dir().unwrap().join("red-list.txt");
    std::fs::write(&list, "**/os-release\n").unwrap();
    let (_, mut request) = fake_launch();
    request.copy_path = dir.join("work");
    request.argv = vec!["/bin/sh".into(), "-c".into(), "head /etc/os-release /usr/lib/os-release /lib/os-release; echo END".into()];
    request.output_cap_bytes = 100_000;
    let owner = Arc::new(RecordingOwner { record: dir.join("record"), child_pid: Default::default(), pending: Default::default(), retained: Default::default() });
    let backend = BubblewrapBackend::with_ownership(Arc::new(image), CheckLimits::default(), owner).unwrap();
    let mut out = Vec::new();
    backend.run_check(&request, &Clock, &|| Ok(false), &mut |_, data| { out.extend_from_slice(data); Ok(()) }).unwrap();
    let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_file(&list));
    let out = String::from_utf8_lossy(&out);
    assert!(out.contains("END") && !out.contains("NAME="), "red-listed file readable, or no run: {out}");
}
