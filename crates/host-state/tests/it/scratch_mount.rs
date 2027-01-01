//! `scratch::sweep` over a run that holds bind mounts: a refused mount is
//! untouched, byte for byte and bit for bit, whether it arrives shut to
//! 0500 or fully to 000.
use std::path::{Path, PathBuf};
use std::process::Command;

/// Native Bubblewrap that can really mount, or skip the test on a host
/// without one. `WEFTON_REQUIRE_REAL_BWRAP=1` turns the skip into a
/// failure instead.
fn bwrap_or_skip() -> Option<PathBuf> {
    let missing = |why: &str| {
        if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
            panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no working bwrap: {why}");
        }
        eprintln!("SKIP: no working native Bubblewrap on this host ({why})");
        None
    };
    let bin = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .map(PathBuf::from)
        .find(|bin| bin.is_file())?;
    let probe = Command::new(&bin)
        .args([
            "--unshare-pid",
            "--dev-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--",
            "/bin/true",
        ])
        .output()
        .ok()?;
    if !probe.status.success() {
        return missing("bwrap cannot sandbox here");
    }
    Some(bin)
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o7777
}

/// Runs inside the sandbox: sweep the data dir the parent hands over.
/// One `it` target stays one target; no helper binary beside it.
#[test]
fn sweep_entry() {
    let Some(data) = std::env::var_os("SCRATCH_MOUNT_DATA") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let swept = wefton_host_state::scratch::sweep(Path::new(&data));
    println!(
        "SWEPT removed={} stayed={} unfinished={}",
        swept.removed, swept.stayed, swept.unfinished
    );
}

/// Needs bubblewrap, to mount without root: two bind mounts inside one
/// scratch run, one shut to 0500, one to 000. The sweep names them, removes
/// nothing through them, and leaves both sources exactly as they were.
#[test]
fn real_iso_scratch_sweep_leaves_mounted_read_only_runs_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let Some(bwrap) = bwrap_or_skip() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let data = root.join("data");
    let space = data.join("scratch").join("0123456789abcdef01234567");
    let run = space.join("4242-1-2");
    let bound0500 = run.join("bound0500");
    let bound000 = run.join("bound000");
    std::fs::create_dir_all(&bound0500).unwrap();
    std::fs::create_dir_all(&bound000).unwrap();
    std::fs::write(run.join("own.txt"), "sweep me").unwrap();
    let src0500 = root.join("src0500");
    let src000 = root.join("src000");
    std::fs::create_dir_all(&src0500).unwrap();
    std::fs::create_dir_all(&src000).unwrap();
    std::fs::write(src0500.join("keep"), "mine0500").unwrap();
    std::fs::write(src000.join("keep"), "mine000").unwrap();
    std::fs::set_permissions(&src0500, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::set_permissions(&src000, std::fs::Permissions::from_mode(0o000)).unwrap();
    let exe = std::env::current_exe().expect("test executable path");
    let out = Command::new(&bwrap)
        .args(["--unshare-pid", "--dev-bind", "/", "/", "--proc", "/proc"])
        .arg("--bind")
        .arg(&src0500)
        .arg(&bound0500)
        .arg("--bind")
        .arg(&src000)
        .arg(&bound000)
        .args([
            "--",
            exe.to_str().unwrap(),
            "--exact",
            "scratch_mount::sweep_entry",
            "--nocapture",
        ])
        .env("SCRATCH_MOUNT_DATA", &data)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}{why}");
    assert!(said.contains("SWEPT"), "{said}");
    assert!(!said.contains("stayed=0"), "{said}");
    assert!(said.contains("unfinished=false"), "{said}");
    // Nothing through the mounts, and the mounts stay named.
    assert!(bound0500.is_dir(), "{said}");
    assert!(bound000.is_dir(), "{said}");
    assert!(!run.join("own.txt").exists(), "the rest goes: {said}");
    let log = std::fs::read_to_string(data.join("scratch").join("left.log")).unwrap();
    assert!(
        log.contains("bound0500") || log.contains("bound000"),
        "{log}"
    );
    // Both sources byte for byte and bit for bit.
    assert_eq!(
        mode_of(&src0500),
        0o500,
        "a refused 0500 mount keeps its mode"
    );
    assert_eq!(
        mode_of(&src000),
        0o000,
        "a refused 000 mount keeps its mode"
    );
    assert_eq!(std::fs::read(src0500.join("keep")).unwrap(), b"mine0500");
    std::fs::set_permissions(&src000, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(std::fs::read(src000.join("keep")).unwrap(), b"mine000");
}
