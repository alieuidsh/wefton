use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn isolated(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1").env(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    );
    cmd
}

fn dispatch_under_test(program: impl AsRef<std::ffi::OsStr>) -> Command {
    // Let the tool under test inherit an ambient GIT_DIR/GIT_WORK_TREE (the
    // foreign repository the parent points at us with) instead of scrubbing
    // it in the harness. The tools must scope Git state themselves; scrubbing
    // here would make the foreign-repository assertion pass even with
    // unfixed tools.
    let mut cmd = isolated(program);
    for key in ["GIT_DIR", "GIT_WORK_TREE"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd
}

fn has_python3() -> bool {
    let candidates: &[(&str, &[&str])] = if cfg!(windows) {
        &[("py", &["-3"]), ("python", &[]), ("python3", &[])]
    } else {
        &[("python3", &[]), ("python", &[])]
    };
    candidates.iter().any(|(program, args)| {
        Command::new(program)
            .args(*args)
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && (output.stdout.starts_with(b"Python 3")
                        || output.stderr.starts_with(b"Python 3"))
            })
    })
}

#[test]
fn release_commands_dispatch_to_tools() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("xtask-release-{}-{unique}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let _cleanup = Scratch(base.clone());
    if std::env::var_os("RELEASE_FIXTURE_CHILD").is_none() {
        // Scope overrides to a child, never to other tests in this process.
        let git = |args: &[&str]| {
            let output = isolated("git")
                .current_dir(&base)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        git(&["init", "-q", "--template="]);
        fs::write(base.join("readme"), "original").unwrap();
        git(&["add", "readme"]);
        git(&[
            "-c",
            "user.name=Decoy",
            "-c",
            "user.email=decoy@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        fs::write(base.join("pending"), "pending").unwrap();
        git(&["add", "pending"]);
        let snapshot = || {
            [
                git(&["rev-parse", "HEAD"]),
                git(&["write-tree"]),
                fs::read(base.join(".git/config")).unwrap(),
                fs::read(base.join("readme")).unwrap(),
                fs::read(base.join("pending")).unwrap(),
            ]
        };
        let before = snapshot();
        let child = isolated(std::env::current_exe().unwrap())
            .args(["--exact", "release_commands_dispatch_to_tools"])
            .env("RELEASE_FIXTURE_CHILD", "1")
            .env("GIT_DIR", base.join(".git"))
            .env("GIT_WORK_TREE", &base)
            .output()
            .unwrap();
        assert_eq!(before, snapshot(), "foreign repository changed");
        assert!(child.status.success(), "{child:?}");
        return;
    }
    let source = base.join("source");
    let dest = base.join("export");
    fs::create_dir_all(&source).unwrap();
    let git = |args: &[&str]| {
        assert!(
            isolated("git")
                .arg("-C")
                .arg(&source)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q", "--template="]);
    fs::write(source.join("readme"), "public candidate\n").unwrap();
    git(&["add", "readme"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "candidate",
    ]);
    let scan = dispatch_under_test(env!("CARGO_BIN_EXE_xtask"))
        .env("PYTHONIOENCODING", "cp1252:strict")
        .arg("leak-scan")
        .arg("--root")
        .arg(&source)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let export = dispatch_under_test(env!("CARGO_BIN_EXE_xtask"))
        .env("PYTHONIOENCODING", "cp1252:strict")
        .arg("export-release")
        .arg("--root")
        .arg(&source)
        .arg(&dest)
        .output()
        .unwrap();
    let scan = scan.wait_with_output().unwrap();
    if !has_python3() {
        for output in [&scan, &export] {
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("release tools need Python 3; none was found"),
                "{output:?}"
            );
        }
        return;
    }
    assert_eq!(
        (scan.status.code(), export.status.code()),
        (Some(0), Some(0)),
        "scan: {scan:?}\nexport: {export:?}"
    );
    assert!(
        std::str::from_utf8(&scan.stdout)
            .unwrap()
            .contains("掃描完成 / Scan complete: 0 findings")
    );
    assert!(
        std::str::from_utf8(&export.stdout)
            .unwrap()
            .contains("匯出完成 / Export complete: one initial commit")
    );
    for stream in [&scan.stderr, &export.stderr] {
        assert!(!std::str::from_utf8(stream).unwrap().contains("Traceback"));
    }
    assert!(dest.join(".git").is_dir());
    assert_eq!(
        fs::read(dest.join("readme")).unwrap(),
        b"public candidate\n"
    );
}
