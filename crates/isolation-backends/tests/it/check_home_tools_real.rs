//! Checks see the same home tools as the turns of their project, at the same
//! guest place of wefton, and run them by name.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../../src/check_supervision.rs"]
mod check_supervision;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::{home_openings, home_view, linux_bubblewrap, linux_rust_toolchain};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../../src/check_launch_linux.rs"]
mod check_launch_linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::bwrap_launch;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use wefton_isolation_backends::host_inventory;

/// A check runs its project's tools by name at the guest place, sees folders
/// the leader opened, and sees no credential anywhere the tools stand.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn real_iso_a_check_runs_the_project_tools_by_name() {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    let marker = "WEFTON_CHECK_HOME_TOOLS_FIXTURE";
    let root = if let Some(root) = std::env::var_os(marker) {
        PathBuf::from(root)
    } else {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .canonicalize()
            .unwrap()
            .join(format!("check-hometools-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let root = base.canonicalize().unwrap();
        let home = root.join("home");
        let copy = root.join("copy");
        let data = root.join("data");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(copy.join("package.json"), "{}").unwrap();
        std::fs::write(copy.join("run.sh"), "#!/bin/sh\nnode --version\n").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node-check-1.0\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let helper = home.join(".aws/secret-helper");
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "#!/bin/sh\necho helper-1.0\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::os::unix::fs::symlink(&helper, home.join("bin/helper")).unwrap();
        let zig = home.join("opt/zig/zig");
        std::fs::create_dir_all(zig.parent().unwrap()).unwrap();
        std::fs::write(&zig, "#!/bin/sh\necho zig-check-1.0\n").unwrap();
        std::fs::set_permissions(&zig, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(home.join(".npmrc"), "registry-token hunter2-check\n").unwrap();
        let openings = serde_json::to_vec(&[home_openings::Opening {
            project: "project-fixture".to_owned(),
            task: None,
            path: home.join("opt/zig"),
            by: "leader".to_owned(),
            at: String::new(),
        }])
        .unwrap();
        std::fs::write(data.join("home-openings.json"), openings).unwrap();
        // A minimal check image: the one folder list (home tools
        // included) and the shell with its loader and libc.
        let image = root.join("image");
        for dir in bwrap_launch::check_image_mount_dirs() {
            std::fs::create_dir_all(image.join(dir)).unwrap();
        }
        for dir in home_view::guest_dir_names() {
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
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "check_home_tools_real::real_iso_a_check_runs_the_project_tools_by_name",
                "--nocapture",
            ])
            .env(marker, &root)
            .env("HOME", &home)
            .status()
            .unwrap();
        let ran = root.join("verified").is_file();
        // Judged copies are read-only; the write bit first, then the tree.
        home_view::remove_copy_tree(&root);
        assert!(!root.exists());
        assert!(status.success() && ran);
        return;
    };
    let copy = root.join("copy");
    let data = root.join("data");
    let image = root.join("image");
    let digest = format!("sha256:{}", "a".repeat(64));
    let check = |argv: &[&str]| -> (Vec<OsString>, bool, String) {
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
            copy_path: copy.clone(),
            cwd: ".".into(),
            argv: argv.iter().map(|word| word.to_string()).collect(),
            work_read_write: false,
            deadline: PlatformDeadline {
                operation_id: "id".into(),
                phase: "verify".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: None,
            output_cap_bytes: 100_000,
            cancel_slice_ms: 50,
            cleanup_timeout: Duration::from_secs(1),
        };
        let plan = check_launch_linux::build(
            &request,
            (digest.clone(), image.clone()),
            linux_bubblewrap::CheckLimits::default(),
            Some(&data),
            None,
        )
        .expect("the check builds");
        let out = std::process::Command::new(&plan.argv[0])
            .args(&plan.argv[1..])
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (plan.argv, out.status.success(), text)
    };
    // The project's node, by name; nothing under /host, no directory created
    // on the read-only root.
    let (argv, ok, text) = check(&["node", "--version"]);
    assert!(ok && text.contains("node-check-1.0"), "node: {text}");
    assert!(
        !argv
            .iter()
            .any(|arg| arg.to_string_lossy().starts_with("/host/")),
        "no tool under /host: {argv:?}"
    );
    assert!(
        !argv.iter().any(|arg| arg == "--dir"),
        "no directory created on the read-only root: {argv:?}"
    );
    assert!(
        argv.windows(3).any(|window| window[0] == "--ro-bind"
            && window[2] == "/opt/wefton/tools/nvm"
            && window[1]
                .to_string_lossy()
                .starts_with(data.join("home-tools").join("nvm").to_str().unwrap())),
        "the row's copy mounts at its guest place: {argv:?}"
    );
    assert!(
        argv.windows(3).any(|window| window[0] == "--setenv"
            && window[1] == "PATH"
            && window[2]
                .to_string_lossy()
                .starts_with("/opt/wefton/tools/bin:")),
        "the private bin folder is on PATH: {argv:?}"
    );
    // A check that is not cargo gets a writable temporary folder of
    // its own and /etc/alternatives, as cargo checks do.
    assert!(
        argv.windows(2).any(|window| window == ["--tmpfs", "/tmp"]),
        "a writable /tmp of its own: {argv:?}"
    );
    assert!(
        argv.windows(3)
            .any(|window| window == ["--setenv", "TMPDIR", "/tmp"]),
        "TMPDIR points at it: {argv:?}"
    );
    if std::path::Path::new("/etc/alternatives").is_dir() {
        assert!(
            // The look inside below is the proof.
            argv.windows(3)
                .any(|window| window[0] == "--ro-bind-try" && window[1] == "/etc/alternatives"),
            "cc and friends resolve through the alternatives: {argv:?}"
        );
        let (_, ok, text) = check(&["sh", "-c", "test -d /etc/alternatives && echo alt-ok"]);
        assert!(ok && text.contains("alt-ok"), "alternatives: {text}");
    }
    let (_, ok, text) = check(&[
        "sh",
        "-c",
        "test -w /tmp && test \"$TMPDIR\" = /tmp && echo tmp-ok",
    ]);
    assert!(ok && text.contains("tmp-ok"), "tmp: {text}");
    // The copy's record stands beside the copy, never where the
    // sandbox mounts it.
    let (_, ok, text) = check(&[
        "sh",
        "-c",
        "test ! -e /opt/wefton/tools/nvm/copy.json && echo no-record",
    ]);
    assert!(ok && text.contains("no-record"), "record: {text}");
    // A folder the leader opened comes in at the guest place, by name: below
    // a fresh tmpfs, read-only when the check runs (its mount point cannot be
    // pre-created on the read-only root).
    let (argv, ok, text) = check(&["zig", "--version"]);
    assert!(ok && text.contains("zig-check-1.0"), "zig: {text}");
    assert!(
        argv.windows(3)
            .any(|window| window[0] == "--ro-bind" && window[2] == "/opt/wefton/tools/opened/0"),
        "the opened folder mounts at the guest place: {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|window| window == ["--tmpfs", "/opt/wefton/tools/opened"]),
        "opened folders stage below a fresh tmpfs: {argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|window| window == ["--remount-ro", "/opt/wefton/tools/opened"]),
        "the opened place is read-only when the check runs: {argv:?}"
    );
    // A link into a refused folder brings nothing in.
    let (_, ok, text) = check(&["sh", "-c", "command -v helper || echo missing-helper"]);
    assert!(ok && text.contains("missing-helper"), "helper: {text}");
    // No credential anywhere the tools stand (grep comes from /usr).
    let (_, ok, text) = check(&[
        "sh",
        "-c",
        "grep -r hunter2-check /opt/wefton/tools 2>/dev/null; echo grep-done",
    ]);
    assert!(ok, "grep runs: {text}");
    assert!(
        text.contains("grep-done") && !text.contains("hunter2-check"),
        "no credential at the guest places: {text}"
    );
    // A listening host socket in the opened folder answers nothing: the
    // check has no network, and the socket is covered at launch. Without the
    // cover the check below prints HOST-ANSWERED.
    let (_, py_ok, py_text) = check(&["python3", "-c", "print('py-ok')"]);
    if py_ok && py_text.contains("py-ok") {
        let socket = root.join("home/opt/zig/s");
        if socket.as_os_str().len() > 100 {
            eprintln!(
                "SKIP a socket path has at most 107 bytes: {}",
                socket.display()
            );
        } else {
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            let answer = std::thread::spawn(move || {
                use std::io::Write;
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.write_all(b"HOST-ANSWERED\n");
                }
            });
            let (argv, _, text) = check(&[
                "python3",
                "-c",
                "import socket; s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect('/opt/wefton/tools/opened/0/s'); print(s.recv(64).decode())",
            ]);
            assert!(
                !text.contains("HOST-ANSWERED"),
                "the opened socket answers the check: {text}"
            );
            assert!(
                argv.windows(3).any(|window| window[0] == "--ro-bind"
                    && window[1] == "/dev/null"
                    && window[2] == "/opt/wefton/tools/opened/0/s"),
                "the opened socket is covered: {argv:?}"
            );
            let (_, ok, text) = check(&["zig", "--version"]);
            assert!(ok && text.contains("zig-check-1.0"), "zig runs: {text}");
            let _ = std::os::unix::net::UnixStream::connect(&socket);
            let _ = answer.join();
        }
        // A socket bound by a relative path is covered too: the cover
        // is made from what is really in the folder, not from the kernel's
        // names. The listener runs in a child with the opened folder as its
        // working directory.
        let opened = root.join("home/opt/zig");
        let relative = opened.join("r.s");
        let _ = std::fs::remove_file(&relative);
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg("import socket; s = socket.socket(socket.AF_UNIX); s.bind('r.s'); s.listen(1); s.settimeout(25); c, _ = s.accept(); c.sendall(b'HOST-ANSWERED\\n')")
            .current_dir(&opened)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if relative.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            relative.exists(),
            "the child bound r.s by its relative name"
        );
        let (argv, _, text) = check(&[
            "python3",
            "-c",
            "import socket; s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect('/opt/wefton/tools/opened/0/r.s'); print(s.recv(64).decode())",
        ]);
        assert!(
            !text.contains("HOST-ANSWERED"),
            "the relative-bound socket answers the check: {text}"
        );
        assert!(
            argv.windows(3).any(|window| window[0] == "--ro-bind"
                && window[1] == "/dev/null"
                && window[2] == "/opt/wefton/tools/opened/0/r.s"),
            "the relative-bound socket is covered: {argv:?}"
        );
        let _ = child.kill();
        let _ = child.wait();
    } else {
        eprintln!("SKIP the check image has no python3");
    }
    std::fs::write(root.join("verified"), "").unwrap();
}
