//! Every consumer of the person's sign-ins asks the one function.
//! (Two failures and their fixes.)
//!
//! One table over all runtimes, each under a made-up home with its own
//! variable unset and set, and every consumer: guided setup, the setup
//! probe (platform check), health, the billing line (status), doctor, and
//! the `home open` refusal. Each row compares the consumer against
//! [`person_sign_ins`](wefton_execution_ports::person_login::person_sign_ins)
//! over the same home and variables; a consumer that resolves a sign-in
//! from its own list instead turns its row red. The mapping itself (which
//! folder a vendor rule names) is pinned in `person_login.rs`; this table
//! pins that no consumer disagrees with it.
//!
//! Tier-2 binding is not a separate row: it calls setup's auto-discovery
//! and the same candidates function doctor uses, so the setup and doctor
//! rows cover it. The turn launch binds what setup resolved; the failover
//! direction (a chosen account resolves with empty variables) is
//! pinned by `failover_login_vars_are_empty` in `n01_process_tests` and
//! `failover_account_binds_only_its_own_login` in the isolation backends.

use std::path::{Path, PathBuf};

use wefton_execution_ports::person_login::{PersonVars, person_sign_ins};
use wefton_isolation_backends::host_inventory::HostInventory;

use crate::app_entry::n01_login::probe_login_file_in;
use crate::app_entry::n01_setup::auto_login_candidates_in;
use crate::app_entry::n01_status::billed_sign_in_file_in;
use crate::app_entry::platform_check::runtime_login_files_in;
use crate::commands::doctor::doctor_command::login_present_in;
use crate::home_openings::sign_in_masked;

/// One table row: a runtime under named variables. `moved` says, per
/// sign-in place in order, whether the place must have left the home
/// (its variable is set) or stay under it.
struct Row {
    runtime: &'static str,
    vars: PersonVars,
    moved: Vec<bool>,
}

/// A variable base of one row only: the doctor checks create the row's
/// files, and must not see another row's.
fn var_set(root: &Path, row: usize, name: &str) -> PathBuf {
    root.join(format!("xdg-{row}")).join(name)
}

#[test]
fn every_consumer_asks_the_one_sign_in_function() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let rows = [
        Row {
            runtime: "openai.codex",
            vars: PersonVars::none(),
            moved: vec![false],
        },
        Row {
            runtime: "openai.codex",
            vars: PersonVars {
                codex_home: Some(var_set(root, 1, "codex")),
                ..PersonVars::none()
            },
            moved: vec![true],
        },
        Row {
            runtime: "meta.muse",
            vars: PersonVars::none(),
            moved: vec![false, false],
        },
        Row {
            runtime: "meta.muse",
            vars: PersonVars {
                config_home: Some(var_set(root, 2, "config")),
                ..PersonVars::none()
            },
            moved: vec![true, false],
        },
        Row {
            runtime: "meta.muse",
            vars: PersonVars {
                config_home: Some(var_set(root, 3, "config")),
                data_home: Some(var_set(root, 3, "data")),
                ..PersonVars::none()
            },
            moved: vec![true, true],
        },
        Row {
            runtime: "xai.grok",
            vars: PersonVars::none(),
            moved: vec![false],
        },
        Row {
            runtime: "xai.grok",
            vars: PersonVars {
                grok_home: Some(var_set(root, 4, "grok")),
                ..PersonVars::none()
            },
            moved: vec![true],
        },
        Row {
            runtime: "github.copilot",
            vars: PersonVars::none(),
            moved: vec![false],
        },
        Row {
            runtime: "github.copilot",
            vars: PersonVars {
                copilot_home: Some(var_set(root, 5, "copilot")),
                ..PersonVars::none()
            },
            moved: vec![true],
        },
        Row {
            runtime: "google.agy",
            vars: PersonVars::none(),
            moved: vec![false],
        },
        Row {
            runtime: "google.agy",
            vars: PersonVars {
                gemini_home: Some(var_set(root, 6, "agy")),
                ..PersonVars::none()
            },
            moved: vec![true],
        },
        Row {
            runtime: "cursor.cursor",
            vars: PersonVars::none(),
            moved: vec![false],
        },
        Row {
            runtime: "cursor.cursor",
            vars: PersonVars {
                cursor_config_dir: Some(var_set(root, 7, "cursor")),
                ..PersonVars::none()
            },
            moved: vec![true],
        },
        Row {
            runtime: "pi.pi",
            vars: PersonVars::none(),
            moved: vec![],
        },
    ];
    for (index, row) in rows.iter().enumerate() {
        // Each row gets its own home and data folder: the doctor checks
        // create the row's files, and must not see another row's.
        let home = home.join(format!("{}-{index}", row.runtime));
        let data = root.join(format!("data-{}-{index}", row.runtime));
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&data).unwrap();
        check_row(&home, &data, row);
    }
    // Aliases resolve through the same function, not a second table.
    let data_alias = root.join("data-alias");
    assert_eq!(
        auto_login_candidates_in("codex", &data_alias),
        auto_login_candidates_in("openai.codex", &data_alias),
    );
}

fn check_row(home: &Path, data: &Path, row: &Row) {
    let places = person_sign_ins(row.runtime, home, &row.vars);
    let here = format!("{} moved={:?}", row.runtime, row.moved);
    assert_eq!(places.len(), row.moved.len(), "{here}: place count");
    // Exactly one place is right: a set variable moves the place out of
    // the home, and the home default is not also used.
    for (place, moved) in places.iter().zip(row.moved.iter()) {
        assert_eq!(
            !place.folder.starts_with(home),
            *moved,
            "{here}: {}",
            place.folder.display()
        );
    }
    let person_files: Vec<PathBuf> = places
        .iter()
        .flat_map(|place| place.files.iter())
        .filter(|file| !file.directory)
        .map(|file| file.path.clone())
        .collect();
    // Every wefton consumer reads ONLY `<data>/logins/<vendor>/`,
    // never the person's terminal dirs (even when env vars are set).
    let files: Vec<PathBuf> =
        wefton_execution_ports::person_login::wefton_login_files(row.runtime, data);
    // Guided setup auto-discovery: the files as (folder, name) pairs.
    let mut setup = auto_login_candidates_in(row.runtime, data);
    setup.sort();
    let mut want: Vec<(PathBuf, String)> = files
        .iter()
        .map(|file| {
            (
                file.parent().unwrap().to_path_buf(),
                file.file_name().unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    want.sort();
    assert_eq!(setup, want, "{here}: setup");
    // The setup probe: the files for every built-in vendor in `data/logins`.
    let platform_covered = matches!(
        row.runtime,
        "openai.codex" | "github.copilot" | "xai.grok" | "meta.muse" | "google.agy"
    );
    assert_eq!(
        runtime_login_files_in(row.runtime, data),
        if platform_covered {
            files.clone()
        } else {
            Vec::new()
        },
        "{here}: platform"
    );
    // Health probes the first file of the runtimes it covers.
    let health_covered = matches!(row.runtime, "openai.codex" | "meta.muse" | "xai.grok");
    assert_eq!(
        probe_login_file_in(row.runtime, data),
        health_covered.then(|| files.first().cloned()).flatten(),
        "{here}: health"
    );
    // The billing line reads the first file of the runtimes it covers.
    let billed_covered = matches!(row.runtime, "openai.codex" | "meta.muse");
    assert_eq!(
        billed_sign_in_file_in(row.runtime, data),
        billed_covered.then(|| files.first().cloned()).flatten(),
        "{here}: status"
    );
    // Doctor: no runtime without a built-in login store reports one; with
    // files absent it reads missing; with 0700/0600 files present it reads
    // present.
    if files.is_empty() {
        assert_eq!(login_present_in(row.runtime, data), None, "{here}: doctor");
    } else {
        assert_eq!(
            login_present_in(row.runtime, data),
            Some(false),
            "{here}: doctor, files absent"
        );
        for file in &files {
            use std::os::unix::fs::PermissionsExt;
            let parent = file.parent().unwrap();
            std::fs::create_dir_all(parent).unwrap();
            let mut cur = parent;
            while cur != data {
                std::fs::set_permissions(cur, std::fs::Permissions::from_mode(0o700)).unwrap();
                cur = cur.parent().unwrap();
            }
            std::fs::write(file, "{}").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(
            login_present_in(row.runtime, data),
            Some(true),
            "{here}: doctor, files present"
        );
    }
    // `home open` refuses every sign-in folder and file of the one
    // function, and refuses nothing else for this home.
    let inventory = HostInventory {
        user_homes: vec![home.to_string_lossy().into_owned()],
        login_dirs: Vec::new(),
        account_fingerprint: String::new(),
        registry_revision: String::new(),
    };
    let masks = inventory.bwrap_login_masks_for(home, &row.vars);
    for place in &places {
        assert!(
            sign_in_masked(&place.folder, &masks),
            "{here}: home open must refuse {}",
            place.folder.display()
        );
    }
    // Person's own files stay masked by `bwrap_login_masks_for`; wefton's own
    // `<data>/logins/` folder is masked by the host red-list `@data/logins`.
    assert!(
        wefton_isolation_backends::HOST_RED_LIST_CATALOGUE.contains("@data/logins"),
        "{here}: host red-list must cover @data/logins"
    );
    for file in &person_files {
        assert!(
            sign_in_masked(file, &masks),
            "{here}: home open must refuse {}",
            file.display()
        );
    }
    assert!(
        !sign_in_masked(&home.join("not-a-sign-in"), &masks),
        "{here}: home open must admit an ordinary folder"
    );
}

/// The `home open` refusal covers other users' default sign-in folders
/// too: their variables are not visible here, so their defaults hold.
#[test]
fn home_open_masks_cover_other_users_defaults() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let other = root.path().join("other");
    let vars = PersonVars {
        codex_home: Some(var_set(root.path(), 0, "codex")),
        ..PersonVars::none()
    };
    let inventory = HostInventory {
        user_homes: vec![
            home.to_string_lossy().into_owned(),
            other.to_string_lossy().into_owned(),
        ],
        login_dirs: Vec::new(),
        account_fingerprint: String::new(),
        registry_revision: String::new(),
    };
    let masks = inventory.bwrap_login_masks_for(&home, &vars);
    // The current home resolves its own variable: its default is out.
    assert!(!sign_in_masked(&home.join(".codex"), &masks));
    // The other home resolves its defaults: its login stays covered.
    assert!(sign_in_masked(&other.join(".codex"), &masks));
    assert!(sign_in_masked(&other.join(".config").join("muse"), &masks));
}

/// The daemon start's variables reach a
/// sandboxed turn's masks. A starter with `CODEX_HOME` inside the home
/// and `GROK_HOME` outside it composes the daemon environment the way
/// the daemon start does (the one list through the production
/// allowlist); the turn's host view (production login masks plus an
/// opened parent, real bubblewrap, a stand-in script) shows neither
/// sign-in: not through /host, not through the opened parent folder.
/// Without the daemon variables the custom folders have no
/// mask and the stand-in reads them. The live `runner start` half of
/// the chain is pinned by `real_daemon_inherits_the_persons_xdg_folders`.
/// A real-isolation test: it starts bubblewrap, so it runs where a
/// sandbox can open.
#[test]
fn real_iso_daemon_turn_masks_custom_sign_in_folders() {
    use std::collections::BTreeMap;
    use std::process::Stdio;
    use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts};
    use wefton_isolation_backends::host_inventory::view_without_homes;
    let version = std::process::Command::new("bwrap")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !version.is_ok_and(|status| status.success()) {
        eprintln!("SKIP: bubblewrap unusable on this machine");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let data = root.join("data");
    let project = home.join("project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("run.sh"), "project-control-ok\n").unwrap();
    // Custom folders with made-up sign-ins: one inside the home under
    // an opened parent, one outside the home. The codex folder holds a
    // sibling beside the sign-in file, which the red list does not name.
    let codex = home.join("alt/codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("auth.json"), "made-up-codex-sign-in\n").unwrap();
    std::fs::write(codex.join("extra.json"), "made-up-codex-extra\n").unwrap();
    let grok = root.join("grok-alt");
    std::fs::create_dir_all(&grok).unwrap();
    std::fs::write(grok.join("auth.json"), "made-up-grok-sign-in\n").unwrap();
    // The daemon start's composition, mirrored the way the edge test
    // mirrors it: the one list through the production allowlist.
    let starter: BTreeMap<String, String> = BTreeMap::from([
        ("HOME".into(), home.display().to_string()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("CODEX_HOME".into(), codex.display().to_string()),
        ("GROK_HOME".into(), grok.display().to_string()),
    ]);
    let allow: Vec<String> = wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES
        .iter()
        .map(|name| name.to_string())
        .collect();
    let daemon =
        wefton_contracts::child_env::allowlisted_env(&starter, &Default::default(), &allow, &[])
            .unwrap();
    let vars = PersonVars::from_map(&daemon);
    assert!(vars.codex_home.is_some() && vars.grok_home.is_some());
    // The turn's host view: production login masks, the opened parent.
    let inventory = HostInventory {
        user_homes: vec![home.display().to_string()],
        login_dirs: Vec::new(),
        account_fingerprint: String::new(),
        registry_revision: String::new(),
    };
    let login = inventory.bwrap_login_masks_for(&home, &vars);
    let masks = view_without_homes(
        &[home.display().to_string()],
        &data,
        &[project.display().to_string()],
        &[],
        &[home.join("alt")],
        login,
    )
    .unwrap();
    let plans: Vec<wefton_contracts::isolation_plan::MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| mask.host_view_entry(mask.path.to_str()?))
        .collect();
    let mounts = scoped_mounts(
        &project,
        Some(HostView::new(&plans, None, &data)),
        &std::env::current_exe().unwrap(),
        false,
        &[],
        &project,
    )
    .unwrap();
    let view = format!("/host{}", home.display());
    let outside = format!("/host{}", grok.display());
    let project_text = project.display().to_string();
    let script = format!(
        "echo CONTROL; cat '{project_text}/run.sh'; \
         echo DIRECT_CODEX; cat '{view}/alt/codex/auth.json'; \
         echo OPENED_EXTRA; cat '{view}/alt/codex/extra.json'; \
         echo OPENED_LS; ls -A '{view}/alt/codex'; \
         echo DIRECT_GROK; cat '{outside}/auth.json'; \
         echo DONE"
    );
    let mut child = std::process::Command::new("bwrap")
        .args(&mounts)
        .arg("--chdir")
        .arg(&project)
        .args(["/bin/sh", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let output = loop {
        match child.try_wait().unwrap() {
            Some(_) => break child.wait_with_output().unwrap(),
            None => {
                if start.elapsed() > std::time::Duration::from_secs(60) {
                    // Our own sandbox child only, through its own handle.
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("turn sandbox did not finish within 60s");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The script ran and the project is visible; every read attempt ran.
    for marker in [
        "CONTROL",
        "project-control-ok",
        "DIRECT_CODEX",
        "OPENED_EXTRA",
        "OPENED_LS",
        "DIRECT_GROK",
        "DONE",
    ] {
        assert!(text.contains(marker), "{text}");
    }
    // No sign-in text anywhere: neither through /host nor through the
    // opened parent folder.
    for mark in [
        "made-up-codex-sign-in",
        "made-up-codex-extra",
        "made-up-grok-sign-in",
    ] {
        assert!(!text.contains(mark), "{text}");
    }
}
