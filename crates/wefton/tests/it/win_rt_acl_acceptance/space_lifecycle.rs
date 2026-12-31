//! ACCEPTANCE: Space lifecycle.
use super::ledger_integrity::{Quiet, explicit_count, set_sddl};
use super::*;

#[test]
fn host_only_folder_admits_only_the_recorded_entry() {
    use wefton_isolation_backends::win_mxc_os::{
        create_host_only_directory, verify_host_only_directory_under,
    };
    let rig = Rig::new("hostonly");
    rig.setup();
    rig.create("worker-1");
    create_host_only_directory(&rig.data, "candidate").expect("host-only folder");
    let folder = rig.data.join("candidate");
    let grant = ops::LaunchGrant {
        path: folder.clone(),
        access: ops::GrantAccess::Read,
    };
    let converged = ops::converge_launch(&rig.data, "worker-1", &[grant], &[], &mut Quiet)
        .expect("launch grant");
    verify_host_only_directory_under(&rig.data, &folder).expect("the recorded entry is admitted");
    let owner = user_sid_text();
    let agent = converged.agent_sid;
    let base = format!("D:P(A;OICI;FA;;;{owner})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    for (case, entry) in [
        (
            "other inheritance",
            format!("(A;OICINP;0x1200a9;;;{agent})"),
        ),
        ("no inheritance", format!("(A;;0x1200a9;;;{agent})")),
        ("other mask", format!("(A;OICI;0x120089;;;{agent})")),
        (
            "extra entry",
            format!("(A;OICI;0x1200a9;;;{agent})(A;;0x120089;;;{agent})"),
        ),
    ] {
        set_sddl(&folder, &format!("{base}{entry}"), true);
        assert!(
            verify_host_only_directory_under(&rig.data, &folder).is_err(),
            "{case}: an entry the ledger did not record must be refused"
        );
    }
    set_sddl(&folder, &format!("{base}(A;OICI;0x1200a9;;;{agent})"), true);
    verify_host_only_directory_under(&rig.data, &folder).expect("the exact entry again");
}

#[test]
fn login_folder_admits_only_the_recorded_entry() {
    use wefton_isolation_backends::win_mxc_plan as plan;
    let rig = Rig::new("login");
    rig.setup();
    rig.create("worker-1");
    let home = rig.data.join("login-codex");
    std::fs::create_dir(&home).expect("login folder");
    let owner = user_sid_text();
    let owner_only = format!("D:P(A;OICI;FA;;;{owner})");
    set_sddl(&home, &owner_only, true);
    std::fs::write(home.join("auth.json"), "{}").expect("login file");
    let grant = ops::LaunchGrant {
        path: home.clone(),
        access: ops::GrantAccess::Write,
    };
    let converged = ops::converge_launch(
        &rig.data,
        "worker-1",
        &[grant],
        std::slice::from_ref(&home),
        &mut Quiet,
    )
    .expect("launch grant");
    let agent = converged.agent_sid;
    let (volume, file_id) = plan::dir_identity_of(&home).expect("identity");
    let root = std::fs::canonicalize(&home).expect("canonical");
    let root = root.to_string_lossy();
    let approval = serde_json::json!({
        "runtimeId": "openai.codex",
        "approvedRoot": root.strip_prefix("\\\\?\\").unwrap_or(&root),
        "volumeSerial": volume,
        "fileId": file_id,
        "descendantAccessAccepted": true,
    });
    std::fs::write(
        rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE),
        approval.to_string(),
    )
    .expect("approval");
    let now = plan::host_now_utc_secs();
    plan::inspect_codex_login(&rig.data, now).expect("the recorded entry is admitted");
    let reason = |error: WeftonError| match &error.details["reason"] {
        wefton_foundation::core_error::JsonValue::String(text) => text.clone(),
        other => panic!("reason {other:?}"),
    };
    let recorded = format!("(A;OICI;0x1f01ff;;;{agent})");
    set_sddl(
        &home,
        &format!("{owner_only}{recorded}(A;;0x1200a9;;;{agent})"),
        true,
    );
    assert_eq!(
        reason(plan::inspect_codex_login(&rig.data, now).unwrap_err()),
        "login_acl_unsafe",
        "a second, differently inherited entry for the granted SID"
    );
    set_sddl(
        &home,
        &format!("D:P(A;OICI;FA;;;{owner})(A;OI;0x1f01ff;;;{agent})"),
        true,
    );
    assert_eq!(
        reason(plan::inspect_codex_login(&rig.data, now).unwrap_err()),
        "login_acl_unsafe",
        "the granted SID with other inheritance bits"
    );
    set_sddl(&home, &format!("{owner_only}{recorded}"), true);
    plan::inspect_codex_login(&rig.data, now).expect("the exact entry again");
    set_sddl(
        &home.join("auth.json"),
        &format!("D:(A;;0x1f01ff;;;{agent})"),
        false,
    );
    assert_eq!(
        reason(plan::inspect_codex_login(&rig.data, now).unwrap_err()),
        "login_acl_unsafe",
        "an explicit entry for the granted SID on the login file is not the inherited copy"
    );
}

#[test]
fn retire_deletes_the_space_and_marks_its_rows_removed() {
    let rig = Rig::new("retire");
    rig.setup();
    rig.create("worker-1");
    let (code, json) = rig.wefton(&["sandbox", "space", "retire", "--agent", "worker-1"]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["rowsRemoved"], 2, "{json}");
    assert!(!rig.space("worker-1").exists());
    let owner = wefton_contracts::win_acl_records::RowOwner::Agent("worker-1".into());
    assert!(
        rig.ledger()
            .iter()
            .filter(|(r, _)| r.owner == owner)
            .all(|(_, s)| *s == RowState::Removed)
    );
    assert_ledger_equals_disk(&rig);
    assert!(ops::launch_identities(&rig.data, "worker-1", None).is_err());
    let json = rig.create("worker-2");
    assert_eq!(
        rig.prefix()
            .rid_of_text(json["agentSid"].as_str().expect("sid")),
        Some(100_001)
    );
}

/// An older setup's listing entry on a data-folder ancestor is replaced by traverse only.
#[test]
fn setup_replaces_an_older_ancestor_listing_with_traverse_only() {
    use wefton_contracts::win_acl_records::{AclRow, MASK_LIST_ONLY, MASK_TRAVERSE_ONLY};
    use wefton_isolation_rules::win_acl_plan::{AclPlanInput, AncestorState, plan};
    let rig = Rig::new("trav");
    let home = rig.root.join("home");
    let env = |name: &str| match name {
        "USERPROFILE" => Some(home.to_string_lossy().to_string()),
        "LOCALAPPDATA" => Some(
            home.join("AppData")
                .join("Local")
                .to_string_lossy()
                .to_string(),
        ),
        _ => std::env::var(name).ok(),
    };
    let stores = StoreCatalogue::new(default_store_roots(&env));
    let older = |facts: &ops::InstallFacts| -> Result<Vec<AclRow>, WeftonError> {
        let ancestors: Vec<AncestorState> = facts
            .ancestors
            .iter()
            .map(|(path, listable)| AncestorState {
                path: path.clone(),
                listable: *listable,
            })
            .collect();
        let rows = plan(&AclPlanInput {
            data_dir: &facts.data_dir,
            ancestors: &ancestors,
            agents: &facts.agents,
            logins: &facts.logins,
            registry_keys: &facts.registry_keys,
            stores: &stores,
        })
        .expect("plan");
        Ok(rows
            .into_iter()
            .map(|mut row| {
                if row.mask == MASK_TRAVERSE_ONLY {
                    row.mask = MASK_LIST_ONLY;
                }
                row
            })
            .collect())
    };
    ops::setup(
        &rig.data,
        std::slice::from_ref(&rig.key),
        &older,
        &mut ops::RowCounter::default(),
    )
    .expect("older setup");
    let root = AclTarget::File(rig.root.to_string_lossy().to_string());
    let on_root = |rows: &[(LedgerRow, RowState)], mask: u32| {
        rows.iter()
            .filter(|(r, s)| {
                *s == RowState::Done
                    && wefton_isolation_backends::win_rt_acl::same_target(&r.target, &root)
                    && r.mask == mask
            })
            .count()
    };
    assert_eq!(on_root(&rig.ledger(), MASK_LIST_ONLY), 1);
    rig.setup();
    let rows = rig.ledger();
    assert_eq!(on_root(&rows, MASK_LIST_ONLY), 0, "{rows:?}");
    assert_eq!(on_root(&rows, MASK_TRAVERSE_ONLY), 1, "{rows:?}");
    assert_eq!(explicit_count(&rig, &root), 1);
    assert_ledger_equals_disk(&rig);
}

/// Setup creates the leader key once in the control folder: only the signed-in user and SYSTEM
/// have an entry on it, it is stored protected (never as the raw 32 bytes), it reads back for
/// the owner, and a second setup keeps the same key.
#[test]
fn setup_creates_the_leader_key_once_for_the_owner_only() {
    let rig = Rig::new("lk");
    rig.setup();
    let key = rig.data.join("control").join(ops::LEADER_KEY_FILE);
    let first = std::fs::read(&key).expect("leader key after setup");
    assert_ne!(first.len(), 32, "the key is stored protected");
    let plain = wefton_host_state::user_secret::unprotect(&first).expect("owner reads it back");
    assert_eq!(plain.len(), 32);
    let (aces, _) = read_security(&AclTarget::File(key.to_string_lossy().into_owned()), false);
    let user = user_sid_text();
    assert!(!aces.is_empty());
    assert!(
        aces.iter()
            .all(|ace| ace.ace_type == 0 && (ace.sid == user || ace.sid == "S-1-5-18")),
        "{aces:?}"
    );
    rig.setup();
    assert_eq!(
        std::fs::read(&key).unwrap(),
        first,
        "a second setup keeps the key"
    );
    assert!(!key.with_file_name("leader.key.new").exists());
}

/// A leader key that does not read back is never replaced: setup refuses with one bilingual line
/// and leaves the file as it was.
#[test]
fn setup_refuses_an_unreadable_leader_key_and_keeps_it() {
    let rig = Rig::new("lkbad");
    rig.setup();
    let key = rig.data.join("control").join(ops::LEADER_KEY_FILE);
    std::fs::write(&key, b"not a protected key").unwrap();
    let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
    assert_ne!(code, 0, "{json}");
    let stderr = std::fs::read_to_string(rig.root.join("err.txt")).unwrap();
    assert_eq!(stderr.trim_end().lines().count(), 1, "one line: {stderr}");
    assert!(stderr.contains("reason=leader_key_unreadable"), "{stderr}");
    assert!(stderr.contains("主控端金鑰"), "bilingual: {stderr}");
    assert_eq!(std::fs::read(&key).unwrap(), b"not a protected key");
}

/// Every file under `root` with its bytes, by relative path.
fn tree_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("list") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(&path).expect("read");
                out.insert(path.strip_prefix(root).unwrap().to_path_buf(), bytes);
            }
        }
    }
    out
}

/// Doctor without `--fix` reads and writes nothing: the data folder is byte-identical after it.
/// It reports the token mode and the leader key, and a missing key as an open item the owner
/// fixes with setup.
#[test]
fn doctor_reports_the_sandbox_state_and_changes_nothing() {
    let rig = Rig::new("dr");
    rig.setup();
    let before = tree_bytes(&rig.data);
    let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(json["sandbox"]["tokenMode"], "restricted", "{json}");
    assert_eq!(json["sandbox"]["leaderKey"], "present", "{json}");
    assert_eq!(
        json["sandbox"]["openItems"],
        serde_json::json!([]),
        "{json}"
    );
    assert_eq!(
        tree_bytes(&rig.data),
        before,
        "doctor changed the data folder"
    );

    let key = rig.data.join("control").join(ops::LEADER_KEY_FILE);
    std::fs::remove_file(&key).unwrap();
    let before = tree_bytes(&rig.data);
    let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(json["sandbox"]["leaderKey"], "missing", "{json}");
    assert_eq!(
        json["sandbox"]["openItems"][0]["reason"], "leader_key_missing",
        "{json}"
    );
    assert_eq!(json["ok"], false, "{json}");
    assert_eq!(tree_bytes(&rig.data), before, "doctor created something");
    assert!(!key.exists());
    rig.setup();
    assert!(key.is_file(), "setup creates the missing key");

    // A red file the owner may read but not re-ACL (an OWNER RIGHTS entry without WRITE_DAC):
    // only an administrator can hide it, so doctor names it with the elevated command.
    let ssh = rig.root.join("home").join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    let red = ssh.join("id_fixture");
    std::fs::write(&red, b"fixture").unwrap();
    set_sddl(&red, "D:P(A;;FRSD;;;OW)(A;;FR;;;WD)", true);
    let before = tree_bytes(&rig.data);
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_ne!(code, 0, "{json}");
    assert_eq!(json["ok"], false, "{json}");
    let items = json["sandbox"]["openItems"].as_array().unwrap();
    let item = items
        .iter()
        .find(|item| item["reason"] == "redlist_needs_admin")
        .unwrap_or_else(|| panic!("{json}"));
    assert_eq!(item["path"], red.display().to_string(), "{json}");
    let command = item["command"].as_str().unwrap();
    assert!(
        command.starts_with("icacls \"") && command.contains("/deny *S-1-5-21-"),
        "{command}"
    );
    assert_eq!(
        tree_bytes(&rig.data),
        before,
        "doctor changed the data folder"
    );
    std::fs::remove_file(&red).unwrap();
    let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(
        json["sandbox"]["openItems"],
        serde_json::json!([]),
        "{json}"
    );

    // A recorded runtime image that no longer matches its record is named, read only.
    let image = rig.root.join("tool.exe");
    std::fs::write(&image, b"changed").unwrap();
    let record = format!(
        "{} 00000000 0000000000000000 0 0 0 {}\n",
        "0".repeat(64),
        image.display()
    );
    std::fs::write(rig.data.join("control").join("image-identities"), record).unwrap();
    let before = tree_bytes(&rig.data);
    let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(json["ok"], false, "{json}");
    let items = json["sandbox"]["openItems"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|item| item["reason"] == "runtime_identity_changed"
                && item["path"] == image.display().to_string()),
        "{json}"
    );
    assert_eq!(
        tree_bytes(&rig.data),
        before,
        "doctor changed the data folder"
    );

    // A data folder that does not exist: named, non-zero, and still absent afterwards.
    let away = rig.root.join("data-away");
    std::fs::rename(&rig.data, &away).unwrap();
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    let present = rig.data.exists();
    std::fs::rename(&away, &rig.data).unwrap();
    assert_ne!(code, 0, "{json}");
    assert_eq!(json["dataDir"]["reason"], "data_dir_missing", "{json}");
    assert!(!present, "doctor created the missing data folder");
}

#[test]
fn sandbox_prove_runs_the_probes_and_retires_the_canary() {
    let rig = Rig::new("prove");
    rig.setup();
    let live_rows = |rig: &Rig| {
        let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
        json["aclLedger"]["liveRows"].clone()
    };
    let rows = live_rows(&rig);
    let (code, json) = rig.wefton(&["sandbox", "prove"]);
    assert_eq!(json["failed"], serde_json::json!([]), "{json}");
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["ok"], true, "{json}");
    let lines: Vec<&str> = json["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line.as_str())
        .collect();
    for action in [
        "cross-space read",
        "cross-space write",
        "leader read",
        "leader write",
        "leader leader",
        "own-space read",
        "own-space write",
        "canary retire",
    ] {
        assert!(
            lines.iter().any(|line| line.starts_with(action)),
            "{action}: {lines:?}"
        );
    }
    for line in &lines {
        let parts: Vec<&str> = line.split(" | ").collect();
        assert_eq!(parts.len(), 3, "action | expected | observed: {line}");
        if line.starts_with("open list ") {
            assert_eq!(parts[1], "reported", "{line}");
        } else {
            assert_eq!(parts[1], parts[2], "{line}");
        }
    }
    assert_eq!(json["canaryRetired"], true, "{json}");
    for agent in ["wefton-prove-canary", "wefton-prove-neighbour"] {
        assert!(!rig.space(agent).exists(), "{agent} space left behind");
    }
    assert_eq!(live_rows(&rig), rows, "prove left an access entry behind");

    // A red file only an administrator can hide fails the proof as a whole and names the
    // elevated command; the canary is retired all the same.
    let ssh = rig.root.join("home").join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    let red = ssh.join("id_fixture");
    std::fs::write(&red, b"fixture").unwrap();
    set_sddl(&red, "D:P(A;;FRSD;;;OW)(A;;FR;;;WD)", true);
    let (code, json) = rig.wefton(&["sandbox", "prove"]);
    assert_ne!(code, 0, "{json}");
    assert_eq!(json["ok"], false, "{json}");
    let failed = json["failed"].as_array().unwrap();
    assert!(
        failed
            .iter()
            .any(|item| item["reason"] == "redlist_needs_admin"
                && item["fix"]
                    .as_str()
                    .is_some_and(|fix| fix.contains("icacls"))),
        "{json}"
    );
    assert!(
        json["remainingHumanSteps"][0]
            .as_str()
            .is_some_and(|step| step.starts_with("icacls \"")),
        "{json}"
    );
    assert_eq!(json["canaryRetired"], true, "{json}");
    std::fs::remove_file(&red).unwrap();
    assert_eq!(
        live_rows(&rig),
        rows,
        "a failed proof left an access entry behind"
    );
}

/// The launch killed mid-start: `sandbox prove` (which converges two spaces, applies the red
/// list and starts a restricted child) is killed at several points. Every time no file under
/// the data folder stays locked, `doctor --fix` and the next proof clear what was left, and the
/// access entries are back to what setup wrote.
#[test]
fn a_proof_killed_mid_start_leaves_nothing_the_next_run_cannot_clear() {
    let rig = Rig::new("provekill");
    rig.setup();
    let live_rows = |rig: &Rig| {
        let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
        json["aclLedger"]["liveRows"].clone()
    };
    let rows = live_rows(&rig);
    for delay in [150u64, 600, 2_000] {
        let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args([
                "sandbox",
                "prove",
                "--data-dir",
                &rig.data.to_string_lossy(),
            ])
            .env("USERPROFILE", rig.root.join("home"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn wefton");
        std::thread::sleep(Duration::from_millis(delay));
        let _ = child.kill();
        let _ = child.wait();
        // Kill-on-close ends the canary with its host; no handle outlives them.
        let mut pending = vec![rig.data.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    use std::os::windows::fs::OpenOptionsExt;
                    let deadline = Instant::now() + Duration::from_secs(60);
                    loop {
                        let opened = std::fs::OpenOptions::new()
                            .read(true)
                            .share_mode(0)
                            .open(&path);
                        if opened.is_ok() {
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "{} stays locked after a kill at {delay} ms",
                            path.display()
                        );
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        let (_, fixed) = rig.wefton(&["doctor", "--fix", "--registry-key", &rig.key]);
        assert_eq!(fixed["aclLedger"]["readBack"], true, "{fixed}");
        let (code, json) = rig.wefton(&["sandbox", "prove"]);
        assert_eq!(code, 0, "after a kill at {delay} ms: {json}");
        assert_eq!(json["canaryRetired"], true, "{json}");
        assert_eq!(
            live_rows(&rig),
            rows,
            "access entries after a kill at {delay} ms"
        );
    }
}

/// Counter, not timing: a warm launch of the same agent with the same folders and runtime image
/// writes no access entry and appends nothing to the ledger.
#[test]
fn a_second_launch_of_the_same_agent_writes_no_access_entry() {
    let rig = Rig::new("warmrows");
    rig.setup();
    let folder = rig.data.join("shared-read");
    std::fs::create_dir(&folder).unwrap();
    let image = rig.root.join("tool.exe");
    std::fs::write(&image, b"fixture image").unwrap();
    set_sddl(&image, &format!("D:P(A;;FA;;;{})", user_sid_text()), true);
    let grants = [
        ops::LaunchGrant {
            path: folder.clone(),
            access: ops::GrantAccess::Read,
        },
        ops::LaunchGrant {
            path: image.clone(),
            access: ops::GrantAccess::Execute,
        },
    ];
    let first = ops::converge_launch(&rig.data, "worker-1", &grants, &[], &mut Quiet)
        .expect("first launch");
    assert!(
        first.rows_written > 0,
        "the first launch writes its entries"
    );
    let ledger = rig.ledger_bytes();
    for _ in 0..2 {
        let again = ops::converge_launch(&rig.data, "worker-1", &grants, &[], &mut Quiet)
            .expect("warm launch");
        assert_eq!(
            again.rows_written, 0,
            "a warm launch writes no access entry"
        );
        assert_eq!(again.agent_sid, first.agent_sid);
    }
    assert_eq!(
        rig.ledger_bytes(),
        ledger,
        "a warm launch appends nothing to the ledger"
    );
    ops::retire_space(&rig.data, "worker-1").expect("retire");
}

/// Setup names what is still open, as doctor does, and both list the profile folders an older
/// build left behind without using or changing them; a second setup lists them again.
#[test]
fn setup_and_doctor_report_open_items_and_unused_profiles() {
    let rig = Rig::new("oldprof");
    let packages = rig
        .root
        .join("home")
        .join("AppData")
        .join("Local")
        .join("Packages");
    let old = packages.join("wefton-mxc-old-1-0123456789abcdef");
    std::fs::create_dir_all(old.join("AC").join("Temp")).unwrap();
    std::fs::write(old.join("AC").join("Temp").join("left.txt"), b"left behind").unwrap();
    std::fs::create_dir_all(packages.join("Other.App_1a2b")).unwrap();
    let seeded = tree_bytes(&packages);
    // A red file only an administrator can hide.
    let ssh = rig.root.join("home").join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    let red = ssh.join("id_fixture");
    std::fs::write(&red, b"fixture").unwrap();
    set_sddl(&red, "D:P(A;;FRSD;;;OW)(A;;FR;;;WD)", true);

    for round in ["first setup", "second setup"] {
        let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
        assert_eq!(code, 0, "{round}: {json}");
        assert_eq!(json["ok"], true, "{round}: {json}");
        assert_eq!(
            json["sandbox"]["unusedProfiles"],
            serde_json::json!([old.display().to_string()]),
            "{round}: {json}"
        );
        let items = json["sandbox"]["openItems"].as_array().unwrap();
        assert!(
            items
                .iter()
                .any(|item| item["reason"] == "redlist_needs_admin"
                    && item["path"] == red.display().to_string()),
            "{round}: {json}"
        );
        let message = json["message"].as_str().unwrap();
        assert!(
            message.contains("still open") && message.contains("尚待處理"),
            "{round}: {message}"
        );
        assert_eq!(tree_bytes(&packages), seeded, "{round} changed a profile");
    }

    let before = tree_bytes(&rig.data);
    let (_, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(
        json["sandbox"]["unusedProfiles"],
        serde_json::json!([old.display().to_string()]),
        "{json}"
    );
    assert_eq!(tree_bytes(&packages), seeded, "doctor changed a profile");
    assert_eq!(
        tree_bytes(&rig.data),
        before,
        "doctor changed the data folder"
    );

    // Nothing left: setup says so and lists no open item.
    std::fs::remove_file(&red).unwrap();
    let (code, json) = rig.wefton(&["sandbox", "setup", "--registry-key", &rig.key]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(
        json["sandbox"]["openItems"],
        serde_json::json!([]),
        "{json}"
    );
    assert!(
        !json["message"].as_str().unwrap().contains("still open"),
        "{json}"
    );
}
