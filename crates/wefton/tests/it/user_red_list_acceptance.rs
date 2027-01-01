//! ACCEPTANCE: user-added red-list entries.
//!
//! CLI `wefton red-list add|remove|list` (human and controlling leader on
//! host, persistence in the data dir, audit trail, refusal in
//! sandbox/worker mode). Linux bubblewrap hides a user-added red-list
//! path/glob inside the sandbox and reveals it again after removal, for
//! entries added directly and for entries added through a symbolic link
//! (the link target is stored). Precedence: a user-added red entry wins
//! over a user exception for the same path, in code/masks and in CLI help
//! text (EN + zh-TW). Launch-breaking entries (worktree/task path, wefton
//! binary, data dir, required system paths) are refused with an actionable
//! error naming the conflict.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use crate::harness;

fn wefton_cmd(data_dir: &Path) -> Command {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", data_dir.parent().unwrap_or(data_dir))
        .env("WEFTON_DATA_DIR", data_dir)
        .env("TZ", "UTC")
        .env("LANG", "C");
    cmd
}

fn run_wefton(data_dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = wefton_cmd(data_dir);
    cmd.args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(30)).expect("run wefton binary")
}

/// The spelling the red list stores for a native path: Windows paths use
/// forward slashes and an uppercase drive letter, other paths are kept.
fn stored_spelling(native: &str) -> String {
    if cfg!(windows) {
        let mut text = native.replace('\\', "/");
        text[..1].make_ascii_uppercase();
        text
    } else {
        native.to_owned()
    }
}

/// The person-facing part of an error line: without `error: ` and the
/// ` (reason=...)` details every command's error line ends with.
fn human_message(stderr: &str) -> &str {
    let line = stderr.trim_end();
    let line = line.strip_prefix("error: ").unwrap_or(line);
    line.rfind(" (reason=").map_or(line, |index| &line[..index])
}

#[cfg(target_os = "linux")]
fn bwrap_usable() -> bool {
    if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1") {
        let probe = std::process::Command::new("bwrap")
            .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
            .output();
        match probe {
            Ok(output) if output.status.success() => true,
            result => panic!("REAL-ISO bubblewrap probe failed: {result:?}"),
        }
    } else {
        std::process::Command::new("bwrap")
            .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

/// What `guest` writes in a sandbox with the host view, under the masks that
/// `plans` makes for each start.
#[cfg(target_os = "linux")]
fn sandbox_output(
    view: &wefton_testkit::InView,
    workspace: &Path,
    plans: &dyn Fn() -> Vec<wefton_contracts::isolation_plan::MountPlanEntry>,
    guest: &[&str],
) -> std::process::Output {
    use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts};
    let mut entries = plans();
    entries.push(view.shown());
    let args = scoped_mounts(
        workspace,
        Some(HostView::new(&entries, None, &view.path().join("data"))),
        Path::new(env!("CARGO_BIN_EXE_wefton")),
        true,
        &[],
        Path::new("/work"),
    )
    .expect("bwrap mounts");
    let out = Command::new("bwrap")
        .args(&args)
        .args(["/bin/sh", "-c"])
        .arg(view.script("exec \"$@\""))
        .arg("sh")
        .args(guest)
        .output()
        .expect("run bwrap");
    wefton_testkit::started(wefton_testkit::output_streams, out)
}

/// The masks of the catalogue and the user's entries, as the host is now.
#[cfg(target_os = "linux")]
fn catalogue_plans(
    home: &Path,
    data: &Path,
    project: &Path,
) -> Vec<wefton_contracts::isolation_plan::MountPlanEntry> {
    use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
    wefton_isolation_backends::host_inventory::catalogue_masks(
        &[home.to_str().unwrap().to_owned()],
        data,
        &[project.to_str().unwrap().to_owned()],
    )
    .unwrap()
    .iter()
    .map(|mask| MountPlanEntry {
        source: String::new(),
        target: format!("/host{}", mask.path.display()),
        access: if mask.directory {
            MountAccess::MaskDirectory
        } else {
            MountAccess::MaskFile
        },
        alias: None,
    })
    .collect()
}

#[test]
fn cli_add_list_remove_persists_audits_and_refuses_sandbox_worker_mode() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let proj_b = temp.path().join("project-b");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&proj_b).unwrap();
    // The entry goes in as the resolved path (on Windows its extended
    // `\\?\` spelling); `stored` is what the data dir, the list and the
    // audit trail hold for it, and removal accepts the plain spelling too.
    let entry = proj_b.canonicalize().unwrap();
    let entry_str = entry.to_str().unwrap();
    let stored = stored_spelling(entry_str.trim_start_matches(r"\\?\"));
    let stored = stored.as_str();
    #[cfg(windows)]
    assert!(
        entry_str.starts_with(r"\\?\") && !stored.contains('?'),
        "{entry_str} -> {stored}"
    );
    let plain = stored_spelling(entry_str.trim_start_matches(r"\\?\"))
        .replace('/', std::path::MAIN_SEPARATOR_STR);

    // Add entry as human actor on host.
    let add = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            entry_str,
            "--actor",
            "human:alex",
            "--json",
        ],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "add failed: stdout={} stderr={}",
        String::from_utf8_lossy(&add.stdout),
        String::from_utf8_lossy(&add.stderr)
    );
    let add_json: serde_json::Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(add_json["entry"], stored);

    // Persists in data dir across invocations and shows up in `red-list list`.
    let list = run_wefton(&data, &["red-list", "list", "--json"], &[]);
    assert_eq!(
        list.status.code(),
        Some(0),
        "list failed: stderr={}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let scoped = run_wefton(
        &data,
        &["red-list", "list", "--project", "demo", "--json"],
        &[],
    );
    assert!(scoped.status.success(), "{scoped:?}");
    assert_eq!(scoped.stdout, list.stdout);
    let entries = list_json["entries"].as_array().expect("entries array");
    assert!(
        entries.iter().any(|e| e["pattern"] == stored),
        "expected {stored} in list output: {list_json}"
    );

    // Every change is audited in <data_dir>/audit.log.
    let audit = fs::read_to_string(data.join("audit.log")).expect("audit.log must exist");
    assert!(
        audit.contains("red_list.added") && audit.contains(stored),
        "audit.log missing add event: {audit}"
    );

    // Refused in sandbox / worker mode with an actionable error.
    for (env_key, env_val) in [
        ("WEFTON_AGENT_ID", "agent_worker_1"),
        ("WEFTON_SANDBOX", "1"),
        ("WEFTON_WORKER", "1"),
    ] {
        // A bound agent may not name the user at all (identity tests);
        // here it names nobody, so the sandbox refusal is what answers.
        let mut args = vec!["red-list", "add", entry_str];
        if env_key != "WEFTON_AGENT_ID" {
            args.extend(["--actor", "human:alex"]);
        }
        let refused = run_wefton(&data, &args, &[(env_key, env_val)]);
        assert_ne!(
            refused.status.code(),
            Some(0),
            "must refuse in sandbox/worker mode when {env_key}={env_val}"
        );
        let err = String::from_utf8_lossy(&refused.stderr);
        assert!(
            err.contains("red_list_sandbox_refused")
                || err.to_ascii_lowercase().contains("sandbox")
                || err.contains("沙盒"),
            "expected actionable sandbox refusal for {env_key}, got: {err}"
        );
    }

    // Non-leader agent actor on host is refused.
    let worker_actor = run_wefton(
        &data,
        &[
            "red-list",
            "remove",
            entry_str,
            "--actor",
            "agent:worker_not_leader",
        ],
        &[],
    );
    assert_ne!(worker_actor.status.code(), Some(0));
    let err = String::from_utf8_lossy(&worker_actor.stderr);
    assert!(
        err.contains("leader") || err.contains("領導"),
        "expected leader/human actor guidance, got: {err}"
    );

    // Remove entry as human actor and confirm removal + audit record.
    let rm = run_wefton(
        &data,
        &[
            "red-list",
            "remove",
            &plain,
            "--actor",
            "human:alex",
            "--json",
        ],
        &[],
    );
    assert_eq!(
        rm.status.code(),
        Some(0),
        "remove failed: stderr={}",
        String::from_utf8_lossy(&rm.stderr)
    );
    let list_after = run_wefton(&data, &["red-list", "list", "--json"], &[]);
    let list_after_json: serde_json::Value = serde_json::from_slice(&list_after.stdout).unwrap();
    assert!(
        list_after_json["entries"].as_array().unwrap().is_empty(),
        "entry still present after remove: {list_after_json}"
    );
    let audit_after = fs::read_to_string(data.join("audit.log")).unwrap();
    assert!(
        audit_after.contains("red_list.removed"),
        "audit.log missing remove event: {audit_after}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_user_red_list_entry_hides_project_and_reveals_after_remove() {
    if !bwrap_usable() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let temp = wefton_testkit::InView::new();
    let data = temp.path().join("data");
    let home = temp.path().join("home");
    let proj_a = temp.path().join("proj-a");
    let proj_b = temp.path().join("proj-b");
    for d in [&data, &home, &proj_a, &proj_b] {
        fs::create_dir_all(d).unwrap();
    }
    let notes = proj_b.join("notes.txt");
    fs::write(&notes, b"notes from project B\n").unwrap();
    let proj_b_canon = proj_b.canonicalize().unwrap();
    let notes_canon = notes.canonicalize().unwrap();

    // Add project B via CLI.
    let add = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            proj_b_canon.to_str().unwrap(),
            "--actor",
            "human:alex",
        ],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    let masks = wefton_isolation_backends::host_inventory::catalogue_masks(
        &[home.to_str().unwrap().to_owned()],
        &data,
        &[proj_a.to_str().unwrap().to_owned()],
    )
    .expect("catalogue masks with user entry");
    assert!(
        masks.iter().any(|m| m.path == proj_b_canon && m.directory),
        "expected directory mask for {}, got: {masks:?}",
        proj_b_canon.display()
    );

    // Run real bwrap with host view and verify B's file is NOT visible inside sandbox.
    let host_notes = format!("/host{}", notes_canon.display());
    let out = sandbox_output(
        &temp,
        &proj_a,
        &|| catalogue_plans(&home, &data, &proj_a),
        &["cat", &host_notes],
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && !text.contains("notes from project B"),
        "red-listed file leaked inside bwrap: {text}"
    );

    // Remove entry and verify visible again.
    let rm = run_wefton(
        &data,
        &[
            "red-list",
            "remove",
            proj_b_canon.to_str().unwrap(),
            "--actor",
            "human:alex",
        ],
        &[],
    );
    assert_eq!(rm.status.code(), Some(0));
    let masks_after = wefton_isolation_backends::host_inventory::catalogue_masks(
        &[home.to_str().unwrap().to_owned()],
        &data,
        &[proj_a.to_str().unwrap().to_owned()],
    )
    .expect("catalogue masks after remove");
    assert!(
        !masks_after.iter().any(|m| m.path == proj_b_canon),
        "mask should be gone after remove"
    );
    let out_after = sandbox_output(
        &temp,
        &proj_a,
        &|| catalogue_plans(&home, &data, &proj_a),
        &["cat", &host_notes],
    );
    let text_after = String::from_utf8_lossy(&out_after.stdout);
    assert!(
        text_after.contains("notes from project B"),
        "file should be visible after remove, got: {text_after}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_user_red_list_entry_added_by_link_hides_target() {
    use std::os::unix::fs::symlink;

    if !bwrap_usable() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let temp = wefton_testkit::InView::new();
    let data = temp.path().join("data");
    let home = temp.path().join("home");
    let work = temp.path().join("work");
    let target = temp.path().join("target");
    for d in [&data, &home, &work, &target] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(target.join("note"), b"probe content\n").unwrap();
    let alias = temp.path().join("alias");
    symlink(&target, &alias).unwrap();
    let target_canon = target.canonicalize().unwrap();

    // Add the link spelling through the CLI: the stored entry is the target.
    let add = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            alias.to_str().unwrap(),
            "--actor",
            "human:alex",
            "--json",
        ],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_json: serde_json::Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(add_json["entry"], target_canon.to_str().unwrap());
    assert_eq!(add_json["given"], alias.to_str().unwrap());
    assert_eq!(add_json["symlinkResolved"], true);

    // The launch hides the target exactly like a directly added entry.
    let masks = wefton_isolation_backends::host_inventory::catalogue_masks(
        &[home.to_str().unwrap().to_owned()],
        &data,
        &[work.to_str().unwrap().to_owned()],
    )
    .expect("catalogue masks with link-resolved user entry");
    assert!(
        masks.iter().any(|m| m.path == target_canon && m.directory),
        "expected directory mask for the link target {}, got: {masks:?}",
        target_canon.display()
    );
    let host_note = format!("/host{}/note", target_canon.display());
    let out = sandbox_output(
        &temp,
        &work,
        &|| catalogue_plans(&home, &data, &work),
        &["cat", &host_note],
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && !text.contains("probe content"),
        "link target leaked inside bwrap: {text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn user_red_entry_wins_over_user_exception_and_documented_in_help() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let home = temp.path().join("home");
    let target_dir = temp.path().join("proj-b");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&target_dir).unwrap();
    let file = target_dir.join("notes.txt");
    fs::write(&file, b"notes from project B\n").unwrap();
    let file_canon = file.canonicalize().unwrap();

    // Put BOTH a user exception AND a user-added red entry for the exact same path.
    fs::write(
        data.join("red-list.txt"),
        format!("!{}\n{}\n", file_canon.display(), file_canon.display()),
    )
    .unwrap();

    // Must NOT fail with red_list_core_exception; user-added red entry MUST win.
    let masks = wefton_isolation_backends::host_inventory::catalogue_masks(
        &[home.to_str().unwrap().to_owned()],
        &data,
        &[],
    )
    .expect("user red entry + user exception must resolve in favor of user red entry");
    assert!(
        masks.iter().any(|m| m.path == file_canon),
        "user-added red entry must win over user exception for {}",
        file_canon.display()
    );

    // Help text must document the precedence rule in EN and zh-TW.
    let help = run_wefton(&data, &["red-list", "--help"], &[]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_text.to_ascii_lowercase().contains("precedence")
            && help_text.to_ascii_lowercase().contains("wins over")
            && help_text.contains("優先"),
        "help text must document precedence (EN + zh-TW), got:\n{help_text}"
    );
    assert!(
        help_text.contains("launches started after it is added")
            && help_text.contains("does not exist yet")
            && help_text.contains("already running when it appears can still see it")
            && help_text.contains("On Windows, launches do not apply red-list entries yet")
            && help_text.contains("新增後啟動")
            && help_text.contains("在 Windows 上"),
        "help text must document snapshot semantics and the Windows state (EN + zh-TW), got:\n{help_text}"
    );
}

#[cfg(unix)]
#[test]
fn add_missing_path_succeeds_and_names_snapshot_semantics() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let missing = temp.path().canonicalize().unwrap().join("not-yet-created");
    assert!(!missing.exists());
    let missing_str = missing.to_str().unwrap();

    let add = run_wefton(
        &data,
        &["red-list", "add", missing_str, "--actor", "human:alex"],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "add of a missing path must succeed: stderr={}",
        String::from_utf8_lossy(&add.stderr)
    );
    let text = String::from_utf8_lossy(&add.stdout);
    assert!(
        text.contains(missing_str)
            && text.contains("does not exist yet")
            && text.contains("launches started after the path exists will hide it")
            && text.contains("already running when it appears can still see it"),
        "add must name the missing path and both launch outcomes, got: {text}"
    );

    let add_json = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            missing_str,
            "--actor",
            "human:alex",
            "--json",
        ],
        &[],
    );
    assert_eq!(add_json.status.code(), Some(0));
    let value: serde_json::Value = serde_json::from_slice(&add_json.stdout).unwrap();
    assert_eq!(value["entry"], missing_str);
    assert_eq!(value["exists"], false);
}

#[test]
fn refuses_launch_breaking_entries_with_actionable_conflict() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let worktree = data.join("worktrees/proj_1/worker-a");
    fs::create_dir_all(&worktree).unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_wefton"))
        .canonicalize()
        .unwrap();

    let mut cases = vec![
        (
            "data dir",
            data.canonicalize().unwrap().to_str().unwrap().to_owned(),
        ),
        (
            "worktree inside data dir",
            worktree
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
        ),
        ("wefton binary", exe.to_str().unwrap().to_owned()),
        (
            "wefton binary parent",
            exe.parent().unwrap().to_str().unwrap().to_owned(),
        ),
    ];
    // Unix: the root and the system roots every sandbox mounts.
    #[cfg(unix)]
    cases.extend([
        ("root", "/".to_owned()),
        ("system /usr", "/usr".to_owned()),
        ("system /etc", "/etc".to_owned()),
        ("system /bin", "/bin".to_owned()),
        ("system /tmp", "/tmp".to_owned()),
        ("system glob", "/usr/**".to_owned()),
    ]);
    // Windows twins: drive roots, the Windows folder and everything below
    // it, the program and program-data folders and the user profile folder,
    // in native spellings and as variables; the data dir in both spellings.
    #[cfg(windows)]
    let host_env: Vec<(&str, String)> = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
    ]
    .into_iter()
    .filter_map(|name| std::env::var(name).ok().map(|value| (name, value)))
    .collect();
    #[cfg(windows)]
    {
        let system_root = std::env::var("SystemRoot").expect("SystemRoot is set on Windows");
        let drive = system_root[..2].to_owned();
        let program_files_x86 = std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| format!(r"{drive}\Program Files (x86)"));
        cases.extend([
            ("drive root", format!(r"{drive}\")),
            (
                "drive root, forward slash",
                format!("{}/", drive.to_lowercase()),
            ),
            ("drive-level glob", format!(r"{drive}\*")),
            ("Windows folder", "%SystemRoot%".to_owned()),
            ("System32", format!(r"{system_root}\System32")),
            (
                "below the Windows folder",
                r"%SystemRoot%\Temp\wefton-entry".to_owned(),
            ),
            ("program files", "%ProgramFiles%".to_owned()),
            ("program files (x86)", program_files_x86),
            ("program data", r"%ProgramData%\**".to_owned()),
            ("user profile", "%USERPROFILE%".to_owned()),
            ("users folder", format!(r"{drive}\Users")),
            (
                "data dir, native spelling",
                data.to_str().unwrap().to_owned(),
            ),
            (
                "data dir, forward slashes",
                data.to_str().unwrap().replace('\\', "/"),
            ),
        ]);
    }
    for (label, bad_entry) in cases {
        let mut cmd = wefton_cmd(&data);
        cmd.args(["red-list", "add", &bad_entry, "--actor", "human:alex"]);
        #[cfg(windows)]
        cmd.envs(host_env.iter().map(|(name, value)| (*name, value.as_str())));
        let out = harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(30))
            .expect("run wefton binary");
        assert_ne!(
            out.status.code(),
            Some(0),
            "expected refusal for {label} ({bad_entry}), stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&bad_entry)
                || stderr.contains("conflict")
                || stderr.contains("衝突")
                || stderr.contains("red_list_launch_conflict"),
            "error for {label} must name conflict: {stderr}"
        );
        #[cfg(windows)]
        assert!(
            stderr.contains("red_list_launch_conflict"),
            "{label} ({bad_entry}) must be refused as a launch conflict: {stderr}"
        );
        assert!(
            !human_message(&stderr).contains("red_list_"),
            "{label}: the message names no internal reason, only the details do: {stderr}"
        );
    }
    assert!(
        !data.join("red-list.txt").exists(),
        "refused entries never touch the red list"
    );
}

/// A `~/.config/...` entry is also hidden under the XDG config folder; when
/// that folder is a system folder the entry is refused, naming the folder
/// the launch would hide there.
#[test]
fn home_entry_through_xdg_config_folder_is_checked_where_it_lands() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    #[cfg(unix)]
    let (config_root, entry, lands) = ("/usr".to_owned(), "~/.config/bin".to_owned(), "/usr/bin");
    #[cfg(windows)]
    let (config_root, entry, lands) = (
        std::env::var("SystemRoot").expect("SystemRoot is set on Windows"),
        r"~\.config\System32".to_owned(),
        "/system32",
    );
    let out = run_wefton(
        &data,
        &["red-list", "add", &entry, "--actor", "human:ada", "--json"],
        &[("XDG_CONFIG_HOME", &config_root)],
    );
    assert_ne!(
        out.status.code(),
        Some(0),
        "{entry} with XDG_CONFIG_HOME={config_root} must be refused: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("red_list_launch_conflict")
            && human_message(&stderr).to_lowercase().contains(lands),
        "the refusal names where the entry lands: {stderr}"
    );
    assert!(!data.join("red-list.txt").exists());

    // Without the redirect the same entry is an ordinary home entry.
    let ok = run_wefton(
        &data,
        &["red-list", "add", &entry, "--actor", "human:ada", "--json"],
        &[],
    );
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
}

/// The data-folder copy of a `~/` entry never hides what is already in the
/// data folder, however deep.
#[test]
fn home_entry_copy_never_hides_nested_data_folder_content() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(data.join("nested")).unwrap();
    fs::write(data.join("nested").join("file"), b"keep").unwrap();
    // `~/*` is refused as the data folder itself, or earlier for another
    // home it lands in (a host account whose home is a system folder).
    for (entry, names) in [
        ("~/nested/file", Some("wefton data dir")),
        ("~/nested/*.key", Some("wefton data dir")),
        ("~/*", None),
    ] {
        let out = run_wefton(
            &data,
            &["red-list", "add", entry, "--actor", "human:ada", "--json"],
            &[],
        );
        assert_ne!(out.status.code(), Some(0), "{entry} must be refused");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("red_list_launch_conflict")
                && names.is_none_or(|names| stderr.contains(names) && stderr.contains("nested")),
            "{entry}: {stderr}"
        );
    }
    assert!(!data.join("red-list.txt").exists());
    let ok = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            "~/other/file",
            "--actor",
            "human:ada",
            "--json",
        ],
        &[],
    );
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
}

/// A literal Windows system folder is protected even when the environment
/// names none of them (the Windows folder comes from the system itself).
#[cfg(windows)]
#[test]
fn windows_system_folder_is_refused_with_a_cleared_environment() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let system_root = std::env::var("SystemRoot").expect("SystemRoot is set on Windows");
    for entry in [
        format!(r"{system_root}\System32"),
        format!(r"{}\Program Files", &system_root[..2]),
    ] {
        let out = run_wefton(
            &data,
            &["red-list", "add", &entry, "--actor", "human:alex"],
            &[],
        );
        assert_ne!(out.status.code(), Some(0), "{entry}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("red_list_launch_conflict"),
            "{entry} must be refused as a launch conflict: {stderr}"
        );
    }
}

/// Windows twin of the missing-path add: the native spelling is accepted,
/// stored with forward slashes, reported as not existing yet, and the
/// output says plainly that Windows launches do not apply entries yet.
#[cfg(windows)]
#[test]
fn windows_add_missing_path_stores_one_spelling_and_says_not_applied_yet() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let missing = temp.path().join("not-yet-created");
    let native = missing.to_str().unwrap();
    let stored = stored_spelling(native);

    let add = run_wefton(
        &data,
        &["red-list", "add", native, "--actor", "human:alex"],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let text = String::from_utf8_lossy(&add.stdout);
    assert!(
        text.contains(&stored)
            && text.contains("does not exist yet")
            && text.contains("Windows launches do not apply red-list entries yet"),
        "add must name the stored entry, the missing path and the Windows notice: {text}"
    );

    let again = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            &stored.to_lowercase(),
            "--actor",
            "human:alex",
            "--json",
        ],
        &[],
    );
    let value: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(value["entry"], stored.as_str(), "{value}");
    assert_eq!(value["changed"], false, "{value}");
    assert_eq!(value["exists"], false, "{value}");
    assert_eq!(value["enforcedOnThisPlatform"], false, "{value}");

    let list = run_wefton(&data, &["red-list", "list"], &[]);
    let text = String::from_utf8_lossy(&list.stdout);
    assert!(
        text.contains(&stored) && text.contains("do not apply red-list entries yet"),
        "list shows the stored entry and the Windows notice: {text}"
    );
    let stored_file = fs::read_to_string(data.join("red-list.txt")).unwrap();
    assert_eq!(stored_file, format!("{stored}\n"));

    let rm = run_wefton(
        &data,
        &["red-list", "remove", native, "--actor", "human:alex"],
        &[],
    );
    assert_eq!(rm.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&rm.stdout).contains("removed red-list entry"));
}

#[test]
fn controlling_leader_on_host_can_add_and_remove() {
    use std::collections::BTreeMap;
    use std::time::SystemTime;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let proj_id = "proj_leadertest0000000000000001";
    let proj_dir = data.join("projects").join(proj_id);
    let target = temp.path().join("other-project");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&target).unwrap();

    let root_store = open_file_store(FileStoreOptions {
        dir: data.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 4 * 1024 * 1024,
    });
    root_store
        .insert(
            "projects",
            &InsertRecord {
                id: proj_id.into(),
                fields: BTreeMap::from([("name".into(), JsonValue::String("demo".into()))]),
            },
        )
        .unwrap();

    let proj_store = open_file_store(FileStoreOptions {
        dir: proj_dir,
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 4 * 1024 * 1024,
    });
    let leader_id = "agent_leader_001";
    let future_expiry =
        wefton_agents::lease_store::lease_time_text(SystemTime::now() + Duration::from_secs(600));
    proj_store
        .insert(
            "leases",
            &InsertRecord {
                id: proj_id.into(),
                fields: BTreeMap::from([
                    ("leaderId".into(), JsonValue::String(leader_id.into())),
                    ("expiresAt".into(), JsonValue::String(future_expiry)),
                ]),
            },
        )
        .unwrap();

    let target_canon = target.canonicalize().unwrap();
    let target_str = target_canon.to_str().unwrap();
    let actor = format!("agent:{leader_id}");

    // Controlling leader on host succeeds.
    let add = run_wefton(
        &data,
        &[
            "red-list",
            "add",
            target_str,
            "--actor",
            &actor,
            "--project",
            proj_id,
            "--json",
        ],
        &[],
    );
    assert_eq!(
        add.status.code(),
        Some(0),
        "leader add failed: stderr={}",
        String::from_utf8_lossy(&add.stderr)
    );
    // A canonical Windows path arrives with a `\\?\` prefix; it is never stored.
    let add_json: serde_json::Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(
        add_json["entry"],
        stored_spelling(target_str.trim_start_matches(r"\\?\")).as_str()
    );

    // A different (non-leader) agent is still refused.
    let other = run_wefton(
        &data,
        &[
            "red-list",
            "remove",
            target_str,
            "--actor",
            "agent:agent_worker_999",
            "--project",
            proj_id,
        ],
        &[],
    );
    assert_ne!(other.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&other.stderr).contains("red_list_actor_forbidden"),
        "expected red_list_actor_forbidden: {}",
        String::from_utf8_lossy(&other.stderr)
    );

    // Controlling leader removes it cleanly.
    let rm = run_wefton(
        &data,
        &[
            "red-list",
            "remove",
            target_str,
            "--actor",
            &actor,
            "--project",
            proj_id,
        ],
        &[],
    );
    assert_eq!(rm.status.code(), Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_user_red_list_refused_inside_real_bubblewrap() {
    use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};

    if !bwrap_usable() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let temp = wefton_testkit::InView::new();
    let data = temp.path().join("data");
    let work = temp.path().join("work");
    let target = temp.path().join("proj-b");
    for d in [&data, &work, &target] {
        fs::create_dir_all(d).unwrap();
    }
    let wefton_bin = Path::new(env!("CARGO_BIN_EXE_wefton"));
    let dummy_mask = || MountPlanEntry {
        source: String::new(),
        target: format!("/host{}", data.join("red-list.txt").display()),
        access: MountAccess::MaskFile,
        alias: None,
    };
    fs::write(data.join("red-list.txt"), b"").unwrap();
    // Nobody inside a sandbox is a person (the entry wall), and an agent
    // there does not change the list either; the file stays empty.
    for (actor, wanted) in [
        ("human:alex", "sandbox_person_refused"),
        ("agent:agent_22222222222222222222222222222222", "refused"),
    ] {
        let out = sandbox_output(
            &temp,
            &work,
            &|| vec![dummy_mask()],
            &[
                wefton_bin.to_str().unwrap(),
                "red-list",
                "add",
                target.to_str().unwrap(),
                "--actor",
                actor,
                "--data-dir",
                data.to_str().unwrap(),
            ],
        );
        assert_ne!(
            out.status.code(),
            Some(0),
            "wefton red-list must fail inside bwrap, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(wanted),
            "{actor}: expected {wanted} inside bwrap, got: {stderr}"
        );
        assert_eq!(fs::read(data.join("red-list.txt")).unwrap(), b"");
    }
}
