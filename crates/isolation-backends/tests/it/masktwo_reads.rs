//! The before/after readability list: one fixed vocabulary (`[READ]
//! path=READABLE|HIDDEN`) over what a worker-shaped sandbox can read, by
//! the normal path and by /host. The same file runs on the base tree (with
//! the two-argument `HostView::new`) and on this tree; the script joins
//! the two runs line by line. HIDDEN covers both mechanisms (an empty
//! null cover and a missing path under a top cover read the same word).

#![cfg(target_os = "linux")]

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts_with_network};
use wefton_isolation_backends::host_inventory::view_without_homes;

fn require_real_bwrap() {
    let probe = Command::new("/usr/bin/bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    assert!(
        matches!(probe, Ok(out) if out.status.success()),
        "real_iso needs working bubblewrap namespaces"
    );
}

fn write_private(data: &Path, rel: &str, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    let path = data.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut cur = path.parent().unwrap().to_path_buf();
    while cur != data {
        std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(cur.pop(), "holder path escapes the data dir");
    }
}

fn read_status(plan: &[String], guest_path: &str) -> &'static str {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", "/work", "--", "/bin/cat", guest_path])
        .output()
        .unwrap_or_else(|err| panic!("spawn bwrap for {guest_path}: {err}"));
    if output.status.success() && !output.stdout.is_empty() {
        "READABLE"
    } else {
        "HIDDEN"
    }
}

fn host_guest(path: &Path) -> String {
    format!("/host/{}", path.strip_prefix("/").unwrap().display())
}

/// The worker readability list: 5,000 siblings per growing top, real
/// sockets in siblings, the data parent shown under /host.
#[test]
fn masktwo_case8_worker_readability_list() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new_in(Path::new("/tmp")).unwrap();
    let parent = temp.path().join("p");
    let data = parent.join("d");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    let state_src = data.join("agent-state/own");
    let sib = data.join("agent-state/sib");
    for dir in [&parent, &host_home, &work, &state_src, &sib] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(data.join("projects/q")).unwrap();
    std::fs::write(parent.join("marker.txt"), "PARENT-MARKER\n").unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(state_src.join("session.json"), "OWN-STATE-OK\n").unwrap();
    std::fs::create_dir_all(state_src.join("nested")).unwrap();
    std::fs::write(state_src.join("nested/auth.json"), "decoy-sign-in\n").unwrap();
    std::fs::write(sib.join("note.txt"), "SIBLING-NOTE\n").unwrap();
    std::fs::create_dir_all(sib.join("nested")).unwrap();
    std::fs::write(sib.join("nested/auth.json"), "SIBLING-AUTH-SECRET\n").unwrap();
    std::fs::write(data.join("projects/q/note.txt"), "SIBLING-Q-NOTE\n").unwrap();
    write_private(
        &data,
        "logins/xai.grok/auth.json",
        br#"{"marker":"fixture-grok","refresh_token":"made-up-refresh"}"#,
    );
    // One hundred siblings per top: enough to exercise the skip, few
    // enough that the base tree (which lists every worktrees sibling as a
    // mask) still completes its scan. The 5,000-sibling proof is case7.
    for top in [
        "agent-state",
        "projects",
        "reports",
        "review-copies",
        "review-copies-retained",
        "review-trust",
        "runs",
        "worktrees",
    ] {
        for n in 0..100 {
            std::fs::create_dir_all(data.join(top).join(format!("s{n:05}"))).unwrap();
        }
    }
    let _seeded = wefton_isolation_backends::login_holder::seed_for_probe(
        &state_src,
        Path::new(""),
        &data,
        "xai.grok",
    )
    .expect("seed grok seat");
    let parent = parent.canonicalize().unwrap();
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state_src = state_src.canonicalize().unwrap();
    let sib = sib.canonicalize().unwrap();
    let _socket = UnixListener::bind(sib.join("s.sock")).expect("bind sibling socket");

    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string()],
        &[state_src.display().to_string()],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    assert!(masks.len() < 200, "masks explode: {}", masks.len());
    let mut plans: Vec<MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| {
            mask.path
                .to_str()
                .and_then(|path| mask.host_view_entry(path))
        })
        .collect();
    plans.push(MountPlanEntry {
        source: parent.display().to_string(),
        target: host_guest(&parent),
        access: MountAccess::ReadOnly,
        alias: None,
    });
    let view = HostView::new(&plans, Some(&data), &data);
    let state_bind = LinuxBind {
        source_identity: state_src.to_string_lossy().into_owned(),
        source: state_src.clone(),
        destination: PathBuf::from("/var/lib/wefton-state"),
        access: LinuxMountAccess::ReadWrite,
    };
    let binds = vec![&state_bind];
    let plan = scoped_mounts_with_network(
        &work,
        Some(view),
        &std::env::current_exe().expect("current exe"),
        false,
        &binds,
        Path::new("/work"),
        Some("xai.grok"),
        false,
    )
    .expect("mounts build");

    let paths = [
        "/work/main.rs",
        "/var/lib/wefton-state/session.json",
        "/var/lib/wefton-state/nested/auth.json",
        "/var/lib/wefton-state/.grok/auth.json",
    ];
    let host_paths = [
        host_guest(&parent.join("marker.txt")),
        host_guest(&data.join("worktrees/own/main.rs")),
        host_guest(&sib.join("note.txt")),
        host_guest(&sib.join("s.sock")),
        host_guest(&sib.join("nested/auth.json")),
        host_guest(&data.join("projects/q/note.txt")),
    ];
    // The tip contract: own reads work, secrets hide, siblings hide under
    // /host behind their top covers.
    let expected = [
        "READABLE", "READABLE", "HIDDEN", "READABLE", "READABLE", "HIDDEN", "HIDDEN", "HIDDEN",
        "HIDDEN", "HIDDEN",
    ];
    // Stable tags across runs: the host tempdir becomes HOST, so the
    // before/after script joins lines from different runs. Every line
    // prints before any assert fails, so the base run yields all ten.
    let stem = format!("/host{}", temp.path().canonicalize().unwrap().display());
    let mut wrong = Vec::new();
    for (path, want) in paths
        .iter()
        .map(|s| s.to_string())
        .chain(host_paths.iter().cloned())
        .zip(expected)
    {
        let got = read_status(&plan, &path);
        let tag = path
            .strip_prefix(&stem)
            .map(|rel| format!("HOST{rel}"))
            .unwrap_or_else(|| path.clone());
        println!("[READ] {tag}={got}");
        if got != want {
            wrong.push(tag);
        }
    }
    assert!(wrong.is_empty(), "readability changed: {wrong:?}");
}
