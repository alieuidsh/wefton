//! The security review's own corners as real bubblewrap cases: every case
//! builds the REAL red-list masks over a REAL data layout, builds the REAL
//! mount plan, and reads the answer back from inside a REAL sandbox. Each
//! test prints one `[CASE ...]` line with the same words on every run.

#![cfg(target_os = "linux")]

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts_with_network};
use wefton_isolation_backends::host_inventory::{covers_below, view_without_homes};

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

fn read_inside(plan: &[String], guest_path: &str) -> String {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", "/work", "--", "/bin/cat", guest_path])
        .output()
        .unwrap_or_else(|err| panic!("spawn bwrap for {guest_path}: {err}"));
    assert!(
        output.status.success(),
        "cat {guest_path}: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A null-covered file reads empty, never its text.
fn read_covered_inside(plan: &[String], guest_path: &str) {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", "/work", "--", "/bin/cat", guest_path])
        .output()
        .unwrap_or_else(|err| panic!("spawn bwrap for {guest_path}: {err}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.is_empty(),
        "covered {guest_path} reads non-empty: {stdout:?}"
    );
}

/// A path under a top cover is gone: `cat` fails.
fn read_missing_inside(plan: &[String], guest_path: &str) {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", "/work", "--", "/bin/cat", guest_path])
        .output()
        .unwrap_or_else(|err| panic!("spawn bwrap for {guest_path}: {err}"));
    assert!(
        !output.status.success(),
        "covered {guest_path} still reads: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
}

fn start_ok(plan: &[String], chdir: &str) {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", chdir, "--", "/bin/true"])
        .output()
        .expect("spawn bwrap true");
    assert!(
        output.status.success(),
        "bwrap fails to start: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn null_covered(plan: &[String], guest_path: &str) -> bool {
    let target = Path::new(guest_path);
    plan.windows(3)
        .any(|w| w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == target)
}

fn tmpfs_covered(plan: &[String], guest_path: &str) -> bool {
    let target = Path::new(guest_path);
    plan.windows(2)
        .any(|w| w[0] == "--tmpfs" && Path::new(&w[1]) == target)
}

fn host_guest(path: &Path) -> String {
    format!("/host/{}", path.strip_prefix("/").unwrap().display())
}

fn bind(source: &Path, destination: &str, access: LinuxMountAccess) -> LinuxBind {
    LinuxBind {
        source_identity: source.to_string_lossy().into_owned(),
        source: source.to_path_buf(),
        destination: PathBuf::from(destination),
        access,
    }
}

fn scoped(
    workspace: &Path,
    view: Option<HostView<'_>>,
    binds: &[&LinuxBind],
    guest_cwd: &Path,
    runtime: Option<&str>,
) -> Vec<String> {
    scoped_mounts_with_network(
        workspace,
        view,
        &std::env::current_exe().expect("current exe"),
        false,
        binds,
        guest_cwd,
        runtime,
        false,
    )
    .expect("mounts build")
}

fn plans_of(masks: &[wefton_isolation_backends::linux_exec::HostMask]) -> Vec<MountPlanEntry> {
    masks
        .iter()
        .filter_map(|mask| {
            mask.path
                .to_str()
                .and_then(|path| mask.host_view_entry(path))
        })
        .collect()
}

/// Finding 1, the reviewer's CASE 2 shape: the own state folder below the
/// `agent-state` top is walked and masked inside exactly as before, while
/// the declared seat sign-in stays spared and innocent state stays readable.
#[test]
fn masktwo_case2_state_identity_inner_secrets_masked_declared_spared() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    let state_src = data.join("agent-state/own");
    let prep = data.join("prepared-runtimes/rt");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&state_src).unwrap();
    std::fs::create_dir_all(&prep).unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(state_src.join("session.json"), "OWN-STATE-OK\n").unwrap();
    std::fs::create_dir_all(state_src.join("nested")).unwrap();
    std::fs::write(state_src.join("nested/auth.json"), "decoy-sign-in\n").unwrap();
    std::fs::create_dir_all(state_src.join(".config/muse")).unwrap();
    std::fs::write(
        state_src.join(".config/muse/auth.json"),
        "OTHER-VENDOR-AUTH-SECRET\n",
    )
    .unwrap();
    std::fs::write(prep.join("tool"), "PREPARED-BIN\n").unwrap();
    write_private(
        &data,
        "logins/xai.grok/auth.json",
        br#"{"marker":"fixture-grok","refresh_token":"made-up-refresh"}"#,
    );
    let _seeded = wefton_isolation_backends::login_holder::seed_for_probe(
        &state_src,
        Path::new(""),
        &data,
        "xai.grok",
    )
    .expect("seed grok seat");
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state_src = state_src.canonicalize().unwrap();
    let prep = prep.canonicalize().unwrap();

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
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, Some(&data), &data);
    let state_bind = bind(
        &state_src,
        "/var/lib/wefton-state",
        LinuxMountAccess::ReadWrite,
    );
    let prep_bind = bind(&prep, "/opt/prep", LinuxMountAccess::ReadOnly);
    let binds = vec![&state_bind, &prep_bind];
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("xai.grok"),
    );

    let decoy = "/var/lib/wefton-state/nested/auth.json";
    let muse = "/var/lib/wefton-state/.config/muse/auth.json";
    let declared = "/var/lib/wefton-state/.grok/auth.json";
    assert!(
        null_covered(&plan, decoy),
        "state decoy must stay covered: {plan:?}"
    );
    assert!(
        null_covered(&plan, muse),
        "other-vendor auth must stay covered"
    );
    assert!(
        !null_covered(&plan, declared),
        "declared seat file covered: {plan:?}"
    );
    assert!(
        plan.windows(3)
            .any(|w| w[0] == "--bind" && w[2] == "/var/lib/wefton-state"),
        "state bind must stay writable: {plan:?}"
    );
    let body = read_inside(&plan, "/var/lib/wefton-state/session.json");
    assert!(
        body.contains("OWN-STATE-OK"),
        "own state unreadable: {body:?}"
    );
    let body = read_inside(&plan, declared);
    assert!(
        body.contains("fixture-grok"),
        "declared seat unreadable: {body:?}"
    );
    let body = read_inside(&plan, "/opt/prep/tool");
    assert!(
        body.contains("PREPARED-BIN"),
        "prepared program hidden: {body:?}"
    );
    read_covered_inside(&plan, decoy);
    read_covered_inside(&plan, muse);
    println!("[CASE 2a/2b] state-ok=<ok> declared=<marker> decoy=<ERR> muse=<ERR> masks=<200>");
}

/// Finding 1, reviewer shape: granted scratch below a top is walked and
/// masked inside exactly as before, like the granted state.
#[test]
fn masktwo_case2c_reviewer_scratch_inner_secret_masked() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    let state_src = data.join("agent-state/own");
    let scratch = data.join("review-copies/rev1/scratch");
    for dir in [&host_home, &work, &state_src, &scratch] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(state_src.join("session.json"), "OWN-STATE-OK\n").unwrap();
    std::fs::write(scratch.join("note.txt"), "REV-SCRATCH\n").unwrap();
    std::fs::create_dir_all(scratch.join("nested")).unwrap();
    std::fs::write(scratch.join("nested/auth.json"), "SCRATCH-AUTH-SECRET\n").unwrap();
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state_src = state_src.canonicalize().unwrap();
    let scratch = scratch.canonicalize().unwrap();

    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string()],
        &[
            state_src.display().to_string(),
            scratch.display().to_string(),
        ],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, Some(&data), &data);
    let state_bind = bind(
        &state_src,
        "/var/lib/wefton-state",
        LinuxMountAccess::ReadWrite,
    );
    let scratch_bind = bind(&scratch, "/review-scratch", LinuxMountAccess::ReadWrite);
    let binds = vec![&state_bind, &scratch_bind];
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );

    assert!(
        null_covered(&plan, "/review-scratch/nested/auth.json"),
        "granted scratch secret leaked: {plan:?}"
    );
    let body = read_inside(&plan, "/review-scratch/note.txt");
    assert!(body.contains("REV-SCRATCH"), "scratch unreadable: {body:?}");
    read_covered_inside(&plan, "/review-scratch/nested/auth.json");
    println!("[CASE 2c] scratch=<ok> scratch-secret=<ERR>");
}

/// Finding 1, second scope root: every other root below a growing top is
/// walked and masked inside, not just the first.
#[test]
fn masktwo_case2d_other_root_below_top_masked_inside() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    let reference = data.join("projects/p1");
    for dir in [&host_home, &work, &reference] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(reference.join("lib.rs"), "pub fn f() {}\n").unwrap();
    std::fs::create_dir_all(reference.join("nested")).unwrap();
    std::fs::write(reference.join("nested/auth.json"), "REF-AUTH-SECRET\n").unwrap();
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let reference = reference.canonicalize().unwrap();

    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string(), reference.display().to_string()],
        &[],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == reference.join("nested/auth.json")),
        "second root inner secret not listed: {}",
        masks.len()
    );
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, Some(&data), &data);
    let ref_bind = bind(&reference, "/mnt/ref", LinuxMountAccess::ReadOnly);
    let binds = vec![&ref_bind];
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );

    assert!(
        null_covered(&plan, "/mnt/ref/nested/auth.json"),
        "second root secret leaked: {plan:?}"
    );
    read_covered_inside(&plan, "/mnt/ref/nested/auth.json");
    println!("[CASE 2d] ref-secret=<ERR>");
}

fn shown_entry(source: &Path) -> MountPlanEntry {
    MountPlanEntry {
        source: source.display().to_string(),
        target: host_guest(source),
        access: MountAccess::ReadOnly,
        alias: None,
    }
}

/// Finding 2, reviewer's CASE 4b: an own socket under a shown worktree below
/// a covered top is not masked one by one (the null bind would miss its
/// mount point and refuse the launch); the top cover hides it, and the
/// sandbox starts.
#[test]
fn masktwo_case4b_own_socket_under_shown_top_starts_covered() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new_in(Path::new("/tmp")).unwrap();
    let data = temp.path().join("data");
    let work = data.join("worktrees/own");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    let data = data.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let _socket = UnixListener::bind(work.join("s.sock")).expect("bind own socket");

    let entries = vec![shown_entry(&work)];
    let view = HostView::new(&entries, None, &data);
    let plan = scoped(
        &work,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );

    let top_guest = host_guest(&data.join("worktrees"));
    assert!(
        tmpfs_covered(&plan, &top_guest),
        "top cover missing: {plan:?}"
    );
    let socket_guest = format!("{}/s.sock", host_guest(&work));
    assert!(
        !null_covered(&plan, &socket_guest),
        "socket masked one by one: {plan:?}"
    );
    start_ok(&plan, "/work");
    read_missing_inside(&plan, &socket_guest);
    println!("[CASE 4b] start=<ok> socket=<ERR>");
}

/// Finding 2, reviewer's CASE 4c, plus the scopeless-top scan: a workspace
/// holding the data folder covers every top at its place, a sibling socket
/// is not masked one by one, and the scan still lists whole denied tops
/// without walking their thousands of children.
#[test]
fn masktwo_case4c_workspace_holds_data_sibling_socket_starts() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new_in(Path::new("/tmp")).unwrap();
    let root = temp.path().join("x");
    let data = root.join("d");
    let work = root.join("work");
    let sibling = data.join("agent-state/sib");
    for dir in [&work, &sibling] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for top in ["worktrees", "review-copies", "projects", "reports"] {
        std::fs::create_dir_all(data.join(top)).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(sibling.join("note.txt"), "SIBLING-NOTE\n").unwrap();
    let root = root.canonicalize().unwrap();
    let data = data.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let sibling = sibling.canonicalize().unwrap();
    let _socket = UnixListener::bind(sibling.join("s.sock")).expect("bind sibling socket");
    let host_home = temp.path().join("host");
    std::fs::create_dir_all(&host_home).unwrap();
    let host_home = host_home.canonicalize().unwrap();

    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string()],
        &[],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == data.join("worktrees") && mask.directory),
        "whole worktrees cover lost: {}",
        masks.len()
    );
    assert!(
        masks.iter().all(|mask| {
            !mask.path.starts_with(&data) || mask.path == data || {
                let rel = mask.path.strip_prefix(&data).unwrap();
                rel.components().count() < 2
            }
        }),
        "sibling masks listed without scope"
    );
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, None, &data);
    let plan = scoped(
        &root,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );

    assert!(
        tmpfs_covered(&plan, "/work/d/agent-state"),
        "top cover missing at workspace: {plan:?}"
    );
    start_ok(&plan, "/work");
    println!("[CASE 4c] whole-masks=<ok> start=<ok>");
}

/// Finding 2, reviewer's CASE 4d: a shown parent of the data folder covers
/// the tops, and a sibling socket below is not masked one by one.
#[test]
fn masktwo_case4d_shown_parent_of_data_sibling_socket_starts() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new_in(Path::new("/tmp")).unwrap();
    let parent = temp.path().join("p");
    let data = parent.join("d");
    let work = data.join("worktrees/own");
    let sibling = data.join("agent-state/sib");
    for dir in [&work, &sibling] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    let parent = parent.canonicalize().unwrap();
    let data = data.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let sibling = sibling.canonicalize().unwrap();
    let _socket = UnixListener::bind(sibling.join("s.sock")).expect("bind sibling socket");

    let entries = vec![shown_entry(&parent)];
    let view = HostView::new(&entries, None, &data);
    let plan = scoped(
        &work,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );

    let top_guest = host_guest(&data.join("agent-state"));
    assert!(
        tmpfs_covered(&plan, &top_guest),
        "top cover missing: {plan:?}"
    );
    let socket_guest = format!("{}/s.sock", host_guest(&sibling));
    assert!(
        !null_covered(&plan, &socket_guest),
        "sibling socket masked one by one: {plan:?}"
    );
    start_ok(&plan, "/work");
    read_missing_inside(&plan, &socket_guest);
    println!("[CASE 4d] start=<ok> socket=<ERR>");
}

/// Finding 2, reviewer's CASE 6f: a growing top below an already masked
/// data folder gets no cover of its own, in the host view or at a workspace
/// holding the folder.
#[test]
fn masktwo_case6f_nested_data_cover_skips_top_covers() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let root = temp.path().join("x");
    let data = root.join("d");
    let work = data.join("worktrees/own");
    for dir in [&work, &data.join("agent-state/sib")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    let root = root.canonicalize().unwrap();
    let data = data.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();

    let nested = MountPlanEntry {
        source: String::new(),
        target: host_guest(&data),
        access: MountAccess::MaskDirectory,
        alias: None,
    };
    let entries = vec![shown_entry(&root), nested];
    let view = HostView::new(&entries, None, &data);
    let plan = scoped(
        &work,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );
    for top in ["worktrees", "agent-state"] {
        assert!(
            !tmpfs_covered(&plan, &host_guest(&data.join(top))),
            "nested top covered twice: {plan:?}"
        );
    }
    start_ok(&plan, "/work");

    // Same at a workspace holding the data folder.
    let outside = root.join("out");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("main.rs"), "fn main() {}\n").unwrap();
    let nested = MountPlanEntry {
        source: String::new(),
        target: host_guest(&data),
        access: MountAccess::MaskDirectory,
        alias: None,
    };
    let entries = vec![nested];
    let view = HostView::new(&entries, None, &data);
    let plan = scoped(&outside, Some(view), &[], &outside, Some("openai.codex"));
    for top in ["worktrees", "agent-state"] {
        let at = outside.join("d").join(top).display().to_string();
        assert!(
            !tmpfs_covered(&plan, &at),
            "nested top covered twice: {plan:?}"
        );
    }
    start_ok(&plan, &outside.display().to_string());
    println!("[CASE 6f] top-covers=<0> start=<ok>");
}

/// Finding 3, reviewer's CASE 6a: a missing, relative, or unusable data
/// folder refuses the launch instead of showing siblings.
#[test]
fn masktwo_case6a_bad_growing_data_refuses_launch() {
    let entries: Vec<MountPlanEntry> = Vec::new();
    for bad in [
        Path::new(""),
        Path::new("relative/d"),
        Path::new("/definitely/not/here"),
    ] {
        let view = HostView::new(&entries, None, bad);
        let err = scoped_mounts_with_network(
            Path::new("/work"),
            Some(view),
            &std::env::current_exe().expect("current exe"),
            false,
            &[],
            Path::new("/work"),
            None,
            false,
        )
        .expect_err("bad data folder must refuse");
        assert!(
            err.to_string().contains("growing_data_invalid"),
            "wrong refusal: {err}"
        );
    }
    println!("[CASE 6a] empty=<refused> relative=<refused> missing=<refused>");
}

/// Finding 3, reviewer's CASE 6b: a symlinked data folder still covers its
/// tops, whether the bind names the real parent, the symlink, or a
/// workspace holds the real folder.
#[test]
fn masktwo_case6b_symlinked_data_still_covers() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let real = temp.path().join("real");
    let link = temp.path().join("link");
    let parent = real.join("parent");
    let data = parent.join("d");
    std::fs::create_dir_all(data.join("worktrees/own")).unwrap();
    std::fs::create_dir_all(data.join("agent-state/sib")).unwrap();
    std::fs::write(data.join("agent-state/sib/note.txt"), "SIBLING-NOTE\n").unwrap();
    std::fs::create_dir_all(&link).unwrap();
    std::os::unix::fs::symlink(&data, link.join("d")).unwrap();
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    let parent = parent.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let symlinked = link.join("d");

    // Bind names the real parent holding the real data folder.
    let parent_bind = bind(&parent, "/mnt/parent", LinuxMountAccess::ReadOnly);
    let binds = vec![&parent_bind];
    let entries: Vec<MountPlanEntry> = Vec::new();
    let view = HostView::new(&entries, None, &symlinked);
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );
    assert!(
        tmpfs_covered(&plan, "/mnt/parent/d/agent-state"),
        "real-parent bind uncovered: {plan:?}"
    );

    // Bind names the data folder through the symlink.
    let sym_bind = bind(&symlinked, "/mnt/sym", LinuxMountAccess::ReadOnly);
    let binds = vec![&sym_bind];
    let entries: Vec<MountPlanEntry> = Vec::new();
    let view = HostView::new(&entries, None, &symlinked);
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );
    assert!(
        tmpfs_covered(&plan, "/mnt/sym/agent-state"),
        "symlink bind uncovered: {plan:?}"
    );
    read_missing_inside(&plan, "/mnt/sym/agent-state/sib/note.txt");

    // Workspace holds the real folder.
    let entries: Vec<MountPlanEntry> = Vec::new();
    let view = HostView::new(&entries, None, &symlinked);
    let plan = scoped(&parent, Some(view), &[], &parent, Some("openai.codex"));
    assert!(
        tmpfs_covered(&plan, &parent.join("d/agent-state").display().to_string()),
        "real workspace uncovered: {plan:?}"
    );
    start_ok(&plan, &parent.display().to_string());
    println!("[CASE 6b] bind-parent=<covers> bind-sym=<covers> ws=<covers> start=<ok>");
}

/// Finding 4, reviewer's CASE 6c: a bind whose source IS a growing top
/// covers the siblings at its destination whole.
#[test]
fn masktwo_case6c_bind_equal_to_top_covers_whole() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let work = data.join("worktrees/own");
    let sibling = data.join("agent-state/sib");
    for dir in [&work, &sibling] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(sibling.join("note.txt"), "SIBLING-NOTE\n").unwrap();
    let data = data.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();

    let wt_bind = bind(
        &data.join("worktrees"),
        "/mnt/wt",
        LinuxMountAccess::ReadOnly,
    );
    let as_bind = bind(
        &data.join("agent-state"),
        "/mnt/as",
        LinuxMountAccess::ReadOnly,
    );
    let binds = vec![&wt_bind, &as_bind];
    let entries: Vec<MountPlanEntry> = Vec::new();
    let view = HostView::new(&entries, None, &data);
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );

    assert!(
        tmpfs_covered(&plan, "/mnt/wt"),
        "top bind uncovered: {plan:?}"
    );
    assert!(
        tmpfs_covered(&plan, "/mnt/as"),
        "top bind uncovered: {plan:?}"
    );
    read_missing_inside(&plan, "/mnt/as/sib/note.txt");
    start_ok(&plan, "/work");
    println!("[CASE 6c] wt=<covered> as=<covered> start=<ok>");
}

/// Finding 5, reviewer's CASE 6e: a projection starting above growing tops
/// (a project holding its own data folder) lists every red path inside,
/// and the covers hold in a real sandbox.
#[test]
fn masktwo_case6e_nested_data_projection_lists_inner() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().join("project");
    let nested = project.join(".wefton");
    for dir in ["agent-state/sib", "projects/p1", "worktrees/sib"] {
        std::fs::create_dir_all(nested.join(dir)).unwrap();
    }
    std::fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(nested.join("agent-state/sib/auth.json"), "NESTED-AUTH-A\n").unwrap();
    std::fs::write(nested.join("projects/p1/auth.json"), "NESTED-AUTH-B\n").unwrap();
    std::fs::write(nested.join("worktrees/sib/auth.json"), "NESTED-AUTH-C\n").unwrap();
    let project = project.canonicalize().unwrap();
    let nested = nested.canonicalize().unwrap();

    let masks = covers_below(&[], &nested, &project).expect("projection masks");
    for rel in ["agent-state/sib/auth.json", "projects/p1/auth.json"] {
        assert!(
            masks.iter().any(|mask| mask.path == nested.join(rel)),
            "nested red {rel} not listed: {}",
            masks.len()
        );
    }
    // The denied container top stays covered whole, exactly as before.
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == nested.join("worktrees") && mask.directory),
        "nested worktrees whole cover lost: {}",
        masks.len()
    );
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, None, &nested);
    let plan = scoped(
        &project,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );
    for rel in ["agent-state/sib/auth.json", "projects/p1/auth.json"] {
        let guest = format!("/work/.wefton/{rel}");
        assert!(
            null_covered(&plan, &guest),
            "nested red {rel} uncovered: {plan:?}"
        );
        read_covered_inside(&plan, &guest);
    }
    assert!(
        tmpfs_covered(&plan, "/work/.wefton/worktrees"),
        "nested worktrees uncovered: {plan:?}"
    );
    read_missing_inside(&plan, "/work/.wefton/worktrees/sib/auth.json");
    println!("[CASE 6e] listed=<3> inside=<ERR,ERR,ERR>");
}

/// The scale proof, reviewer's axis 5: 5,000 siblings in each of the eight
/// growing tops; the turn-shaped scan stays below 200 masks and starts.
#[test]
fn masktwo_case7_five_thousand_siblings_per_top_turn_starts() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    let state_src = data.join("agent-state/own");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&state_src).unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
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
        for n in 0..5000 {
            std::fs::create_dir_all(data.join(top).join(format!("s{n:05}"))).unwrap();
        }
    }
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state_src = state_src.canonicalize().unwrap();

    let start = std::time::Instant::now();
    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string()],
        &[state_src.display().to_string()],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    let scan_ms = start.elapsed().as_millis();
    assert!(masks.len() < 200, "masks explode: {}", masks.len());
    let plans = plans_of(&masks);
    let view = HostView::new(&plans, Some(&data), &data);
    let state_bind = bind(
        &state_src,
        "/var/lib/wefton-state",
        LinuxMountAccess::ReadWrite,
    );
    let binds = vec![&state_bind];
    let plan = scoped(
        &work,
        Some(view),
        &binds,
        Path::new("/work"),
        Some("openai.codex"),
    );
    start_ok(&plan, "/work");
    println!(
        "[CASE 7] siblings=<40000> masks=<{}> scan_ms=<{}> start=<ok>",
        masks.len(),
        scan_ms
    );
}

/// The `F @data/projects/*/locks` rule adds `projects` to the scan roots.
/// With `thru_tops` off, the scan must skip the 5,000 sibling lock folders.
/// Both with and without a project in `other_roots`, the turn must start
/// with fewer than 200 masks and no sibling project listed.
#[test]
fn masktwo_case9_projects_locks_scale_no_rewalk() {
    require_real_bwrap();
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let work = data.join("worktrees/own");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    for n in 0..5000 {
        let locks = data
            .join("projects")
            .join(format!("project_{n:032x}"))
            .join("locks");
        std::fs::create_dir_all(&locks).unwrap();
        std::fs::write(locks.join("lock"), "LOCK\n").unwrap();
    }
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let projects = data.join("projects");
    let scoped_one = projects.join(format!("project_{:032x}", 0));

    // Unscoped: nothing below the projects top is listed at all.
    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string()],
        &[],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    assert!(masks.len() < 200, "masks explode: {}", masks.len());
    assert!(
        masks.iter().all(|mask| !mask.path.starts_with(&projects)),
        "sibling project listed without scope"
    );

    // One project in scope: its locks listed, no sibling listed.
    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[work.display().to_string(), scoped_one.display().to_string()],
        &[],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    assert!(masks.len() < 200, "masks explode: {}", masks.len());
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == scoped_one.join("locks")),
        "scoped project locks not listed: {}",
        masks.len()
    );
    assert!(
        masks
            .iter()
            .filter(|mask| mask.path.starts_with(&projects))
            .all(|mask| mask.path.starts_with(&scoped_one)),
        "sibling project listed beside scoped one"
    );

    let plans = plans_of(&masks);
    let view = HostView::new(&plans, Some(&data), &data);
    let plan = scoped(
        &work,
        Some(view),
        &[],
        Path::new("/work"),
        Some("openai.codex"),
    );
    start_ok(&plan, "/work");
    println!(
        "[CASE 9] siblings=<5000> masks=<{}> start=<ok>",
        masks.len()
    );
}
