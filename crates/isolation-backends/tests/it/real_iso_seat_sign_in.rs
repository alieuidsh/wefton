//! Every vendor's own seat sign-in stays readable through the real sandbox
//! mounts (the red-list rule `F **/auth.json`
//! once laid `/dev/null` over the seat's own seeded file because the skip
//! list was empty for `meta.muse`).
//!
//! For each of the five built-in vendors this test seeds a seat exactly like
//! a turn does (`login_holder::seed_for_probe` from `<data>/logins/<vendor>/`,
//! plus the real read-only data binds for `google.agy`), computes the REAL
//! red-list masks over the layout (`view_without_homes`, which runs the same
//! `masks_in_view` scan as a launch), builds the REAL mount plan
//! (`scoped_mounts_with_network`), and then reads the seeded file INSIDE a
//! real bubblewrap sandbox. A decoy `nested/auth.json` in the same seat must
//! stay covered, proving the masks were active and only the declared seat
//! file was spared.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_contracts::isolation_plan::MountPlanEntry;
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts_with_network};
use wefton_isolation_backends::host_inventory::view_without_homes;

const STATE_CODEX: &str = "/var/lib/wefton-state";
const STATE_HOME: &str = "/home/agent";

struct Vendor {
    runtime: &'static str,
    /// `(relative path under data/logins/<runtime>/, content)` holder files.
    holders: &'static [(&'static str, &'static str)],
    /// Guest state destination (where the seat bind lands).
    state_guest: &'static str,
    /// Guest path of the seeded sign-in file (read inside).
    seat_guest: &'static str,
    /// Marker that must be readable inside (survives Codex stripping).
    marker: &'static str,
}

const VENDORS: &[Vendor] = &[
    Vendor {
        runtime: "openai.codex",
        holders: &[(
            "auth.json",
            r#"{"marker":"fixture-codex","tokens":{"refresh_token":"made-up-refresh"}}"#,
        )],
        state_guest: STATE_CODEX,
        seat_guest: "/var/lib/wefton-state/auth.json",
        marker: "fixture-codex",
    },
    Vendor {
        runtime: "meta.muse",
        holders: &[(
            "muse/auth.json",
            r#"{"providers":{"meta":{"api_key":"fixture-muse"}}}"#,
        )],
        state_guest: STATE_HOME,
        seat_guest: "/home/agent/.config/muse/auth.json",
        marker: "fixture-muse",
    },
    Vendor {
        runtime: "xai.grok",
        holders: &[(
            "auth.json",
            r#"{"marker":"fixture-grok","refresh_token":"made-up-refresh"}"#,
        )],
        state_guest: STATE_CODEX,
        seat_guest: "/var/lib/wefton-state/.grok/auth.json",
        marker: "fixture-grok",
    },
    Vendor {
        runtime: "github.copilot",
        holders: &[("config.json", r#"{"marker":"fixture-copilot"}"#)],
        state_guest: STATE_HOME,
        seat_guest: "/home/agent/.copilot/config.json",
        marker: "fixture-copilot",
    },
    Vendor {
        runtime: "google.agy",
        holders: &[(
            "antigravity-oauth-token-unified",
            r#"{"marker":"fixture-agy","refresh_token":"made-up-refresh"}"#,
        )],
        state_guest: STATE_HOME,
        seat_guest: "/home/agent/.gemini/antigravity-cli/antigravity-oauth-token-unified",
        marker: "fixture-agy",
    },
];

fn require_real_bwrap() {
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    assert!(
        matches!(probe, Ok(out) if out.status.success()),
        "real_iso needs working bubblewrap namespaces on PATH"
    );
}

fn write_private(data: &Path, rel: &str, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    let path = data.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    // Every folder from the file up to (not including) `data` is `0700`,
    // whatever the umask is.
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

/// A covered file discloses nothing: the null cover reads as denied (or
/// empty), never the decoy text. The plan assertion above already proves
/// the cover mount is present, so this cannot pass vacuously.
fn read_covered_inside(plan: &[String], guest_path: &str) {
    let output = Command::new("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", "/work", "--", "/bin/cat", guest_path])
        .output()
        .unwrap_or_else(|err| panic!("spawn bwrap for {guest_path}: {err}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("decoy-sign-in"),
        "covered {guest_path} discloses its text: {stdout:?}"
    );
    assert!(
        stdout.is_empty(),
        "covered {guest_path} reads non-empty: {stdout:?}"
    );
}

fn null_covered(plan: &[String], guest_path: &str) -> bool {
    let target = Path::new(guest_path);
    plan.windows(3)
        .any(|w| w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == target)
}

#[test]
fn real_iso_every_vendor_seat_sign_in_readable_through_real_mounts() {
    require_real_bwrap();
    for vendor in VENDORS {
        one_vendor(vendor);
    }
}

fn one_vendor(vendor: &Vendor) {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let host_home = temp.path().join("host");
    let project = temp.path().join("project");
    // The seat state lives under the data dir like a real turn
    // (`<data>/agents/<id>/...`), so the real red-list scan sees it.
    let state_src = data.join("agents/seat");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&state_src).unwrap();

    for (rel, content) in vendor.holders {
        write_private(
            &data,
            &format!("logins/{}/{}", vendor.runtime, rel),
            content.as_bytes(),
        );
    }
    // A decoy sign-in-looking file in the same seat: covered, never spared.
    std::fs::create_dir_all(state_src.join("nested")).unwrap();
    std::fs::write(state_src.join("nested/auth.json"), "decoy-sign-in\n").unwrap();
    // agy binds its token files from the data dir; the seat needs the
    // destination folders (a real launch prepares them the same way).
    if vendor.runtime == "google.agy" {
        std::fs::create_dir_all(state_src.join(".gemini/antigravity-cli")).unwrap();
    }

    // Seed exactly like a turn: seat copies (or the exclusive loan) from
    // the holder; agy binds read-only from the data dir instead.
    let _seeded = wefton_isolation_backends::login_holder::seed_for_probe(
        &state_src,
        Path::new(""),
        &data,
        vendor.runtime,
    )
    .unwrap_or_else(|err| panic!("{}: seed: {err}", vendor.runtime));
    let data = data.canonicalize().unwrap();
    let host_home = host_home.canonicalize().unwrap();
    let project = project.canonicalize().unwrap();
    let state_src = state_src.canonicalize().unwrap();

    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        &[project.display().to_string()],
        &[],
        &[],
        Vec::new(),
    )
    .expect("real host masks");
    let plans: Vec<MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| {
            mask.path
                .to_str()
                .and_then(|path| mask.host_view_entry(path))
        })
        .collect();
    let view = HostView::new(&plans, Some(&data), &data);
    let state_bind = LinuxBind {
        source_identity: state_src.to_string_lossy().into_owned(),
        source: state_src.clone(),
        destination: PathBuf::from(vendor.state_guest),
        access: LinuxMountAccess::ReadWrite,
    };
    // agy (`SharedReadOnly`): the real read-only binds of its token files
    // from `<data>/logins/google.agy/`, as `declared_binds_for_data` makes.
    let mut binds: Vec<&LinuxBind> = vec![&state_bind];
    let agy_binds: Vec<LinuxBind> = if vendor.runtime == "google.agy" {
        wefton_execution_ports::person_login::wefton_login_files(vendor.runtime, &data)
            .into_iter()
            .filter(|path| path.is_file())
            .map(|path| LinuxBind {
                source_identity: path.to_string_lossy().into_owned(),
                source: path.clone(),
                destination: PathBuf::from(vendor.state_guest)
                    .join(".gemini/antigravity-cli")
                    .join(path.file_name().unwrap()),
                access: LinuxMountAccess::ReadOnly,
            })
            .collect()
    } else {
        Vec::new()
    };
    binds.extend(agy_binds.iter());
    let plan = scoped_mounts_with_network(
        &project,
        Some(view),
        &std::env::current_exe().expect("current exe"),
        false,
        &binds,
        Path::new("/work"),
        Some(vendor.runtime),
        false,
    )
    .unwrap_or_else(|err| panic!("{}: mounts: {err}", vendor.runtime));

    // The plan itself: the seat file spared, the decoy covered.
    assert!(
        !null_covered(&plan, vendor.seat_guest),
        "{}: red-list covers the seat sign-in: {plan:?}",
        vendor.runtime
    );
    let decoy_guest = format!("{}/nested/auth.json", vendor.state_guest);
    assert!(
        null_covered(&plan, &decoy_guest),
        "{}: decoy auth.json must stay covered (masks inactive?): {plan:?}",
        vendor.runtime
    );

    // Inside the real sandbox: the seat file reads, the decoy is covered.
    let body = read_inside(&plan, vendor.seat_guest);
    assert!(
        body.contains(vendor.marker),
        "{}: seat file unreadable inside: {body:?}",
        vendor.runtime
    );
    read_covered_inside(&plan, &decoy_guest);
}
