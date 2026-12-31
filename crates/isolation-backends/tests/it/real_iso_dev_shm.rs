//! Every sandbox that runs project code gets its own `/dev/shm`: a
//! private tmpfs (never the host's, never shared between two sandboxes),
//! mode 1777, sized at the smaller of 1 GiB and a quarter of the turn's
//! or check's memory room, mounted before `/dev` is sealed. Turns grow
//! it in `linux_exec_lifecycle`, checks in `check_launch_linux`; probes
//! and sign-in sandboxes keep none. Through real bubblewrap sandboxes.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "../../src/check_launch_linux.rs"]
mod check_launch_linux;
#[path = "../../src/check_supervision.rs"]
mod check_supervision;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use wefton_isolation_backends::{
    bwrap_launch, home_openings, home_view, host_inventory, linux_bubblewrap, linux_rust_toolchain,
};

fn require_real_bwrap() {
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    assert!(
        matches!(probe, Ok(out) if out.status.success()),
        "real_iso needs working bubblewrap namespaces on PATH"
    );
}

/// Semaphore, lock and a pool of four, through the forkserver Python 3.14
/// starts by default: it needs the `__main__` guard and a real file.
const PROBE: &str = r#"from multiprocessing import Semaphore, Lock, Pool
def sq(x):
    return x * x
def main():
    s = Semaphore(1)
    s.acquire()
    s.release()
    Lock()
    print("SEM-OK")
    print(sorted(Pool(4).map(sq, range(8))))
if __name__ == "__main__":
    main()
"#;

/// The turn's mount plan, sealed exactly like `linux_exec_lifecycle`
/// seals it: the private shm first, then the read-only `/dev`.
fn turn_plan(project: &Path, memory_bytes: u64) -> Vec<String> {
    let mut plan = bwrap_launch::scoped_mounts_with_network(
        project,
        None,
        &std::env::current_exe().unwrap(),
        true,
        &[],
        project,
        None,
        false,
    )
    .expect("turn mounts");
    bwrap_launch::mount_private_shm(&mut plan, memory_bytes);
    bwrap_launch::seal_outer_mounts(&mut plan);
    plan
}

fn run_turn(plan: &[String], cwd: &Path, argv: &[&str]) -> std::process::Output {
    Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", &cwd.to_string_lossy(), "--"])
        .args(argv)
        .output()
        .expect("run bwrap")
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The `--size` the plan gives the shm tmpfs, and that it stands before
/// the seal of `/dev`: after the seal nothing could mount it.
fn assert_shm_mount(plan: &[String], memory_bytes: u64, size_bytes: u64) {
    assert_eq!(
        bwrap_launch::shm_size_bytes(memory_bytes),
        size_bytes,
        "a quarter of the room, at most 1 GiB"
    );
    let size = size_bytes.to_string();
    let shm = plan
        .windows(4)
        .position(|window| {
            window[0] == "--size"
                && window[1] == size
                && window[2] == "--tmpfs"
                && window[3] == "/dev/shm"
        })
        .unwrap_or_else(|| panic!("no sized private /dev/shm for {size}: {plan:?}"));
    let seal = plan
        .windows(2)
        .position(|window| window == ["--remount-ro", "/dev"])
        .unwrap_or_else(|| panic!("no seal of /dev: {plan:?}"));
    assert!(
        shm < seal,
        "the shm mount must stand before the seal: {plan:?}"
    );
}

#[test]
fn real_iso_shm_turn_python_semlock_and_pool() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    std::fs::write(project.join("shm_probe.py"), PROBE).unwrap();
    // A 6 GiB turn: the shm room is capped at 1 GiB.
    let memory = 6 * 1024 * 1024 * 1024;
    let plan = turn_plan(&project, memory);
    assert_shm_mount(&plan, memory, 1024 * 1024 * 1024);

    let out = run_turn(&plan, &project, &["python3", "shm_probe.py"]);
    let body = text(&out);
    assert!(
        out.status.success() && body.contains("SEM-OK"),
        "semaphore and lock: {body}"
    );
    assert!(
        body.contains("[0, 1, 4, 9, 16, 25, 36, 49]"),
        "pool of four: {body}"
    );

    let out = run_turn(
        &plan,
        &project,
        &[
            "sh",
            "-c",
            "df -B1 --output=size /dev/shm | tail -1; stat -c %a /dev/shm; \
             grep ' /dev/shm ' /proc/mounts",
        ],
    );
    let body = text(&out);
    assert!(out.status.success(), "inspect shm: {body}");
    assert!(
        body.contains("1073741824"),
        "the cap is the mounted size: {body}"
    );
    assert!(body.contains("1777"), "mode 1777: {body}");
    assert!(
        body.contains("tmpfs /dev/shm tmpfs") && body.contains("nosuid") && body.contains("nodev"),
        "a private tmpfs, nosuid and nodev: {body}"
    );

    // The rest of /dev stays sealed: nothing is written beside shm.
    let out = run_turn(
        &plan,
        &project,
        &[
            "sh",
            "-c",
            "touch /dev/shm/ok && echo shm-writes; \
             touch /dev/nope 2>/dev/null && echo dev-writes || echo dev-sealed",
        ],
    );
    let body = text(&out);
    assert!(
        out.status.success() && body.contains("shm-writes") && body.contains("dev-sealed"),
        "shm writes, /dev refuses: {body}"
    );
}

/// A minimal check image: the one folder list and the shell with its
/// loader and libc, like `check_home_tools_real`.
fn check_image(root: &Path) -> PathBuf {
    let image = root.join("image");
    for dir in bwrap_launch::check_image_mount_dirs() {
        std::fs::create_dir_all(image.join(dir)).unwrap();
    }
    for (source, guest) in [
        ("/bin/sh", "bin/sh"),
        (
            "/lib/x86_64-linux-gnu/libc.so.6",
            "lib/x86_64-linux-gnu/libc.so.6",
        ),
        ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"),
    ] {
        std::fs::copy(source, image.join(guest)).unwrap();
    }
    image
}

fn run_check(
    copy: &Path,
    image: &Path,
    data: &Path,
    scratch: &Path,
    digest: &str,
    argv: &[&str],
) -> (Vec<OsString>, bool, String) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::isolation_backend::{CheckExecutionRequest, CheckSandboxKind};
    use wefton_foundation::core_error::JsonValue;
    let request = CheckExecutionRequest {
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: None,
        check_limits: None,
        kind: CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: copy.to_path_buf(),
        cwd: ".".into(),
        argv: argv.iter().map(|word| word.to_string()).collect(),
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: "id".into(),
            phase: "verify".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 100_000,
        cancel_slice_ms: 50,
        cleanup_timeout: Duration::from_secs(1),
    };
    // Production gives every check its room to write, Rust or not, and
    // TMPDIR names it; the pool's forkserver needs that temp dir.
    let plan = check_launch_linux::build(
        &request,
        (digest.to_owned(), image.to_path_buf()),
        linux_bubblewrap::CheckLimits::default(),
        Some(data),
        Some(scratch),
    )
    .expect("the check builds");
    let out = Command::new(&plan.argv[0])
        .args(&plan.argv[1..])
        .output()
        .unwrap();
    let ok = out.status.success();
    (plan.argv, ok, text(&out))
}

fn check_words(argv: &[OsString]) -> Vec<String> {
    argv.iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn real_iso_shm_check_python_semlock_and_pool() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let copy = root.join("copy");
    let data = root.join("data");
    let scratch = root.join("scratch");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(data.join("home-openings.json"), "[]").unwrap();
    std::fs::write(copy.join("shm_probe.py"), PROBE).unwrap();
    let image = check_image(&root);
    let digest = format!("sha256:{}", "b".repeat(64));

    // The default 2 GiB check room: shm is a quarter, 512 MiB.
    let (argv, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &["python3", "./shm_probe.py"],
    );
    assert!(
        ok && body.contains("SEM-OK") && body.contains("[0, 1, 4, 9, 16, 25, 36, 49]"),
        "semaphore, lock and pool of four in the check: {body}"
    );
    let words = check_words(&argv);
    let size = linux_bubblewrap::CheckLimits::default().memory_bytes;
    assert_eq!(bwrap_launch::shm_size_bytes(size), 512 * 1024 * 1024);
    assert!(
        words.windows(4).any(|window| window
            == [
                "--size".to_owned(),
                "536870912".to_owned(),
                "--tmpfs".to_owned(),
                "/dev/shm".to_owned()
            ]),
        "the check sizes its own shm: {words:?}"
    );

    let (_, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &[
            "python3",
            "-c",
            "import os; s = os.stat('/dev/shm'); v = os.statvfs('/dev/shm'); \
         print(oct(s.st_mode & 0o7777), v.f_bsize * v.f_blocks)",
        ],
    );
    assert!(
        ok && body.contains("0o1777") && body.contains("536870912"),
        "mode 1777 and 512 MiB inside the check: {body}"
    );
}

/// The host's shm names beside this file's own markers: sibling tests
/// plant and remove theirs while this test runs (threads, or nextest
/// processes on the same host), so only the foreign names pin "unchanged".
fn host_shm_listing() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir("/dev/shm")
        .expect("the host has /dev/shm")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with("wefton-shm-"))
        .collect();
    names.sort();
    names
}

struct HostMarker {
    path: PathBuf,
}

impl HostMarker {
    fn plant(tag: &str) -> Self {
        let path = PathBuf::from(format!("/dev/shm/wefton-shm-{tag}-{}", std::process::id()));
        std::fs::write(&path, "host-only\n").unwrap();
        Self { path }
    }

    fn name(&self) -> &str {
        self.path.file_name().unwrap().to_str().unwrap()
    }
}

impl Drop for HostMarker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Mode, size, seal and the devices a check keeps: shm writes, the
/// rest of /dev refuses, /dev/null and /dev/tty still answer.
const SHM_PROBE: &str = "stat -c %a /dev/shm; df -B1 --output=size /dev/shm | tail -1; \
 touch /dev/shm/ok && echo SHM-WRITES; \
 touch /dev/nope 2>/dev/null && echo DEV-WRITABLE || echo DEV-SEALED; \
 echo x > /dev/null && echo DEVNULL-OK; test -c /dev/tty && echo TTY-OK";

/// Exactly one `--dev /dev` and one `--proc /proc` (a second `--dev`
/// would shadow the sized shm), and the seal of both stands after it.
fn assert_single_dev_proc_and_seal(words: &[String]) {
    let dev = words
        .windows(2)
        .filter(|window| *window == ["--dev", "/dev"])
        .count();
    assert_eq!(dev, 1, "exactly one --dev /dev: {words:?}");
    let proc = words
        .windows(2)
        .filter(|window| *window == ["--proc", "/proc"])
        .count();
    assert_eq!(proc, 1, "exactly one --proc /proc: {words:?}");
    let shm = words
        .windows(2)
        .position(|window| window == ["--tmpfs", "/dev/shm"])
        .expect("the sized shm mount");
    for seal in ["/dev", "/proc"] {
        let at = words
            .windows(2)
            .position(|window| window == ["--remount-ro", seal])
            .unwrap_or_else(|| panic!("no seal of {seal}: {words:?}"));
        assert!(shm < at, "the seal of {seal} stands after the shm");
    }
}

fn assert_shm_probe(body: &str, ok: bool, size: u64) {
    assert!(ok, "the probe runs: {body}");
    assert!(
        body.lines().any(|line| line.trim() == "1777"),
        "mode 1777: {body}"
    );
    assert!(
        body.contains(&size.to_string()),
        "the cap is the mounted size: {body}"
    );
    assert!(body.contains("SHM-WRITES"), "shm writes: {body}");
    assert!(
        body.contains("DEV-SEALED") && !body.contains("DEV-WRITABLE"),
        "the rest of /dev refuses: {body}"
    );
    assert!(body.contains("DEVNULL-OK"), "/dev/null answers: {body}");
    assert!(body.contains("TTY-OK"), "/dev/tty answers: {body}");
}

/// A Rust check (Cargo.toml in the copy, so the cargo branch): its shm
/// keeps mode 1777 and the size cap, /dev stays sealed, /dev/null,
/// /dev/tty and a Python lock with a pool of four still work.
#[test]
fn real_iso_shm_cargo_check_keeps_sized_sealed_shm() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let copy = root.join("copy");
    let data = root.join("data");
    let scratch = root.join("scratch");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(data.join("home-openings.json"), "[]").unwrap();
    std::fs::write(
        copy.join("Cargo.toml"),
        "[package]\nname = \"shm-fixture\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    std::fs::write(copy.join("shm_probe.py"), PROBE).unwrap();
    let image = check_image(&root);
    let digest = format!("sha256:{}", "c".repeat(64));

    // The fixture takes the cargo branch of the builder.
    assert!(
        copy.join("Cargo.toml")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file()),
        "Cargo.toml stands in the copy"
    );
    let size = linux_bubblewrap::CheckLimits::default().memory_bytes;
    assert_eq!(bwrap_launch::shm_size_bytes(size), 512 * 1024 * 1024);

    let (argv, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &["sh", "-c", SHM_PROBE],
    );
    assert_single_dev_proc_and_seal(&check_words(&argv));
    assert_shm_probe(&body, ok, 512 * 1024 * 1024);

    let (_, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &["python3", "./shm_probe.py"],
    );
    assert!(
        ok && body.contains("SEM-OK") && body.contains("[0, 1, 4, 9, 16, 25, 36, 49]"),
        "semaphore, lock and pool of four in the cargo check: {body}"
    );
}

/// A check with home tools (a node project): its shm keeps mode 1777
/// and the size cap, /dev stays sealed, /dev/null, /dev/tty and a
/// Python lock with a pool of four still work. The fixture home needs
/// its own process, like `check_home_tools_real`.
#[test]
fn real_iso_shm_home_tool_check_keeps_sized_sealed_shm() {
    require_real_bwrap();
    let marker = "WEFTON_CHECK_SHM_HOMETOOL_FIXTURE";
    let root: PathBuf = if let Some(root) = std::env::var_os(marker) {
        PathBuf::from(root)
    } else {
        use std::os::unix::fs::PermissionsExt;
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .canonicalize()
            .unwrap()
            .join(format!("check-shm-hometool-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let root = base.canonicalize().unwrap();
        let home = root.join("home");
        let copy = root.join("copy");
        let data = root.join("data");
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(copy.join("package.json"), "{}").unwrap();
        std::fs::write(copy.join("shm_probe.py"), PROBE).unwrap();
        std::fs::write(data.join("home-openings.json"), "[]").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node-shm-1.0\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        check_image(&root);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "real_iso_dev_shm::real_iso_shm_home_tool_check_keeps_sized_sealed_shm",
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
    let copy = root.join("copy");
    let data = root.join("data");
    let scratch = root.join("scratch");
    let image = root.join("image");
    let digest = format!("sha256:{}", "d".repeat(64));
    let size = linux_bubblewrap::CheckLimits::default().memory_bytes;
    assert_eq!(bwrap_launch::shm_size_bytes(size), 512 * 1024 * 1024);

    let (argv, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &["sh", "-c", SHM_PROBE],
    );
    let words = check_words(&argv);
    assert!(
        words
            .windows(3)
            .any(|window| window[0] == "--ro-bind" && window[2] == "/opt/wefton/tools/nvm"),
        "the home-tool path is active: {words:?}"
    );
    assert_single_dev_proc_and_seal(&words);
    assert_shm_probe(&body, ok, 512 * 1024 * 1024);

    let (_, ok, body) = run_check(
        &copy,
        &image,
        &data,
        &scratch,
        &digest,
        &["python3", "./shm_probe.py"],
    );
    assert!(
        ok && body.contains("SEM-OK") && body.contains("[0, 1, 4, 9, 16, 25, 36, 49]"),
        "semaphore, lock and pool of four in the home-tool check: {body}"
    );
    std::fs::write(root.join("verified"), "").unwrap();
}

#[test]
fn real_iso_shm_host_hidden_and_private_between_sandboxes() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    let plan = turn_plan(&project, 1024 * 1024 * 1024);

    let marker = HostMarker::plant("host");
    assert!(marker.path.is_file(), "the host marker is planted");
    let before = host_shm_listing();

    // The host's file is not visible inside, and what the sandbox
    // writes is its own.
    let own = format!("sandbox-a-{}", std::process::id());
    let out = run_turn(
        &plan,
        &project,
        &[
            "sh",
            "-c",
            &format!(
                "test ! -e /dev/shm/{} || {{ echo LEAK; exit 1; }}; \
                 echo planted > /dev/shm/{own} && echo A-OK",
                marker.name()
            ),
        ],
    );
    let body = text(&out);
    assert!(
        out.status.success() && body.contains("A-OK"),
        "host hidden, own file written: {body}"
    );

    // A second sandbox sees neither the host's file nor the first
    // sandbox's: each shm dies with its sandbox.
    let out = run_turn(
        &plan,
        &project,
        &[
            "sh",
            "-c",
            &format!(
                "test ! -e /dev/shm/{own} || {{ echo SHARED; exit 1; }}; \
                 test ! -e /dev/shm/{} || {{ echo LEAK; exit 1; }}; echo B-OK",
                marker.name()
            ),
        ],
    );
    let body = text(&out);
    assert!(
        out.status.success() && body.contains("B-OK"),
        "nothing shared between sandboxes: {body}"
    );

    // The host is unchanged: its marker stands, nothing was added.
    assert_eq!(
        std::fs::read_to_string(&marker.path).unwrap(),
        "host-only\n",
        "the host marker is untouched"
    );
    assert_eq!(host_shm_listing(), before, "host /dev/shm unchanged");
}

#[test]
fn real_iso_shm_fill_stops_at_the_limit_and_hurts_nobody() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    // A 64 MiB room: shm stops at 16 MiB, reached in a moment.
    let memory = 64 * 1024 * 1024;
    let plan = turn_plan(&project, memory);
    assert_shm_mount(&plan, memory, 16 * 1024 * 1024);
    let before = host_shm_listing();

    let out = run_turn(
        &plan,
        &project,
        &[
            "sh",
            "-c",
            "dd if=/dev/zero of=/dev/shm/fill bs=65536 count=1024 2>/dev/null; \
             echo dd-rc=$?; stat -c %s /dev/shm/fill; echo alive",
        ],
    );
    let body = text(&out);
    assert!(out.status.success(), "the sandbox answers: {body}");
    assert!(body.contains("dd-rc=1"), "filling stops: {body}");
    let filled: u64 = body
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .next()
        .unwrap_or(0);
    assert!(
        filled > 15 * 1024 * 1024 && filled <= 16 * 1024 * 1024,
        "it stops at the 16 MiB limit, filled={filled}: {body}"
    );
    assert!(body.contains("alive"), "the sandbox lives on: {body}");

    // Nobody else hurts: the host is unchanged and the next sandbox
    // writes as usual.
    assert_eq!(host_shm_listing(), before, "host /dev/shm unchanged");
    let out = run_turn(
        &plan,
        &project,
        &["sh", "-c", "echo again > /dev/shm/next && echo NEXT-OK"],
    );
    let body = text(&out);
    assert!(
        out.status.success() && body.contains("NEXT-OK"),
        "the next sandbox writes: {body}"
    );
    assert_eq!(host_shm_listing(), before, "host /dev/shm still unchanged");
}
