//! ACCEPTANCE:
//!
//! Windows restricted-token launch environment (WIN-RESTRICTED-TOKEN-SPEC 2.5 and 3.5): one
//! derive function for the space folders, the allowlisted environment block, PATH from setup,
//! the plain cwd, the ancestor preflight and `wefton sandbox explain`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wefton_isolation_backends::win_launch_env::{
    HomeMode, LaunchEnvInputs, LaunchEnvRecord, PASS_THROUGH, SpaceLayout, prepare_launch_env,
};

const DERIVED: [&str; 6] = ["PATH", "TEMP", "TMP", "APPDATA", "LOCALAPPDATA", "HOME"];

fn data_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\wefton-wrt03\data")
    } else {
        PathBuf::from("/wefton-wrt03/data")
    }
}

fn allowed_names(extra: &[&str]) -> BTreeSet<String> {
    PASS_THROUGH
        .iter()
        .chain(DERIVED.iter())
        .chain(extra.iter())
        .map(|name| name.to_ascii_uppercase())
        .collect()
}

/// (6) The six space folders come from one derive function under `<data>\spaces\<agent>`.
#[test]
fn a6_space_folders_come_from_one_derive_function() {
    let layout = SpaceLayout::derive(&data_root(), "agent_0123").unwrap();
    let root = data_root().join("spaces").join("agent_0123");
    assert_eq!(layout.root, root);
    let expected = [
        root.join("work"),
        root.join("home"),
        root.join("tmp"),
        root.join("appdata").join("Local"),
        root.join("appdata").join("Roaming"),
        root.join("out"),
    ];
    let folders: Vec<PathBuf> = layout.folders().iter().map(|p| p.to_path_buf()).collect();
    assert_eq!(folders, expected);
    assert_eq!(layout.launch_cwd(), root.join("work"));
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !path.to_string_lossy().ends_with("_tests.rs")
        {
            out.push(path);
        }
    }
}

/// (6) No second derivation: outside `win_launch_env.rs` no product source of the backend or the
/// installed command joins the space-only folder names or builds a `SpaceLayout` by hand.
#[test]
fn a6_no_second_derivation_in_the_backend_or_the_command() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    source_files(&crates.join("isolation-backends").join("src"), &mut files);
    source_files(&crates.join("wefton").join("src"), &mut files);
    assert!(files.len() > 50, "source walk found too few files");
    let needles = [
        "join(\"appdata\")",
        "join(\"Roaming\")",
        "join(\"Local\")",
        "SpaceLayout {",
        "appdata_roaming:",
    ];
    let mut owners = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for needle in needles {
            if text.contains(needle) {
                owners.insert(file.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    assert_eq!(
        owners,
        BTreeSet::from(["win_launch_env.rs".to_string()]),
        "space folders are derived outside the one derive function"
    );
}

/// (5) The block holds only allowlisted names even when the host carries secret-looking ones.
#[test]
fn a5_env_block_drops_host_variables_outside_the_allowlist() {
    let layout = SpaceLayout::derive(&data_root(), "agent_0123").unwrap();
    let record = LaunchEnvRecord {
        git_cmd_dir: Some(r"C:\Program Files\Git\cmd".into()),
        system: vec![r"C:\Windows\System32".into(), r"C:\Windows".into()],
        extra: vec![],
        dropped: vec![],
    };
    let mut host: Vec<(String, String)> = std::env::vars().collect();
    host.extend([
        (
            "WRT03_PROBE_API_KEY".to_string(),
            "sk\x2dwrt03-not-a-real-key".to_string(),
        ),
        ("GITHUB_TOKEN".to_string(), "ghp_wrt03notreal".to_string()),
        ("SystemRoot".to_string(), r"C:\Windows".to_string()),
        ("TEMP".to_string(), r"C:\host\temp".to_string()),
    ]);
    let allow = vec!["LANG".to_string()];
    let plan = prepare_launch_env(&LaunchEnvInputs {
        layout: &layout,
        launch_env: &record,
        runtime_bin: None,
        host_env: &host,
        policy_allowlist: &allow,
        secret_ref_names: &[],
        login: None,
        home: HomeMode::Real,
    })
    .unwrap();
    let allowed = allowed_names(&["LANG"]);
    for (name, value) in &plan.env {
        assert!(
            allowed.contains(&name.to_ascii_uppercase()),
            "{name} leaked into the block"
        );
        assert!(!value.contains("sk-wrt03") && !value.contains("ghp_wrt03"));
    }
    let temp = plan.env.iter().find(|(name, _)| name == "TEMP").unwrap();
    assert_eq!(
        Path::new(&temp.1),
        layout.tmp,
        "TEMP must be the space tmp, not the host's"
    );
    assert!(plan.env.iter().any(|(name, _)| name == "SystemRoot"));
}

/// How a link is made for the no-follow tests; `None` when this account cannot make one.
#[derive(Clone, Copy, Debug)]
enum LinkKind {
    Symlink,
    #[cfg(windows)]
    Junction,
}

fn link_kinds() -> Vec<LinkKind> {
    #[cfg(windows)]
    {
        vec![LinkKind::Symlink, LinkKind::Junction]
    }
    #[cfg(not(windows))]
    {
        vec![LinkKind::Symlink]
    }
}

/// Makes `link` point at the directory `target`; false when the OS refuses this account a
/// symlink (Windows without the create-symlink right). Junctions need no right.
fn make_link(kind: LinkKind, link: &Path, target: &Path) -> bool {
    match kind {
        #[cfg(unix)]
        LinkKind::Symlink => {
            std::os::unix::fs::symlink(target, link).unwrap();
            true
        }
        #[cfg(windows)]
        LinkKind::Symlink => match std::os::windows::fs::symlink_dir(target, link) {
            Ok(()) => true,
            // ERROR_PRIVILEGE_NOT_HELD: this account may not create symlinks; any other error fails.
            Err(error) if error.raw_os_error() == Some(1314) => {
                eprintln!("directory symlink not creatable by this account: {error}");
                false
            }
            Err(error) => panic!("symlink_dir failed: {error}"),
        },
        #[cfg(windows)]
        LinkKind::Junction => {
            let output = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(output.status.success(), "mklink /J failed: {output:?}");
            true
        }
    }
}

fn assert_not_plain(error: wefton_foundation::core_error::WeftonError) {
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "space_folder_not_plain".into()
        )),
        "{error:?}"
    );
    assert!(error.message.contains(" / "), "{}", error.message);
}

fn empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().next().is_none()
}

/// (the failure review) Space creation never writes through a link: `spaces`, an intermediate folder of
/// the space and a leaf folder replaced by a link are refused before anything is created
/// beneath them, and the link target stays empty.
#[test]
fn a7_space_creation_never_writes_through_a_link() {
    for kind in link_kinds() {
        for replaced in ["spaces", "spaces/agent_l1/appdata", "spaces/agent_l1/tmp"] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            let outside = root.path().join("outside");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let link = replaced
                .split('/')
                .fold(data.clone(), |path, part| path.join(part));
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            if !make_link(kind, &link, &outside) {
                continue;
            }
            let layout = SpaceLayout::derive(&data, "agent_l1").unwrap();
            assert_not_plain(layout.create_all().unwrap_err());
            assert!(
                empty(&outside),
                "{kind:?} {replaced}: wrote through the link"
            );
        }
    }
}

/// (the failure review) The launch-env record is never written or read through a linked `control`.
#[test]
fn a7_launch_env_is_not_written_through_a_linked_control_folder() {
    use wefton_isolation_backends::win_launch_env::{read_launch_env, write_launch_env};
    for kind in link_kinds() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        if !make_link(kind, &data.join("control"), &outside) {
            continue;
        }
        let record = LaunchEnvRecord {
            git_cmd_dir: None,
            system: vec![],
            extra: vec![],
            dropped: vec![],
        };
        assert_not_plain(write_launch_env(&data, &record).unwrap_err());
        assert!(
            empty(&outside),
            "{kind:?}: launch-env written through the link"
        );
        assert_not_plain(read_launch_env(&data).unwrap_err());
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use wefton_foundation::core_error::JsonValue;
    use wefton_isolation_backends::win_agent_token::AgentTokenProbe;
    use wefton_isolation_backends::win_launch_env::{
        LaunchEnvPlan, launch_with, read_launch_env, setup_launch_env,
    };

    const CHILD_MARKER: &str = "wrt03-child-marker";
    const CHILD_TEST: &str = "wrt03_launch_env_acceptance::native::child_checks_temp_and_sqlite";

    fn run(command: &mut Command) -> std::process::Output {
        crate::harness::ext::run_command_timeout(command, Duration::from_secs(120))
            .expect("command runs")
    }

    /// [`run`] without any harness pin: the TEMP/SQLite child must
    /// arrive with exactly the derived environment, so its own start-up pin
    /// can record what it added itself.
    fn run_without_pins(command: &mut Command) -> std::process::Output {
        crate::harness::ext::run_command_timeout_without_pins(command, Duration::from_secs(120))
            .expect("command runs")
    }

    /// Writes the DACL (and optionally the label) of `sddl` on `path`. The SIDs are minted
    /// test SIDs that no account lookup can resolve, so `icacls` cannot name them.
    #[allow(unsafe_code)]
    fn set_sddl(path: &Path, sddl: &str, protected: bool, label: bool) {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT,
            SetNamedSecurityInfoW,
        };
        use windows::Win32::Security::{
            ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl,
            LABEL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            UNPROTECTED_DACL_SECURITY_INFORMATION,
        };
        use windows::core::{BOOL, PCWSTR};
        let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        // SAFETY: the strings are NUL-terminated; the descriptor is freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                1,
                &mut sd,
                None,
            )
            .unwrap_or_else(|error| panic!("bad SDDL {sddl}: {error}"));
            let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
            let mut dacl: *mut ACL = std::ptr::null_mut();
            GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted).unwrap();
            let mut sacl: *mut ACL = std::ptr::null_mut();
            let mut info = DACL_SECURITY_INFORMATION
                | if protected {
                    PROTECTED_DACL_SECURITY_INFORMATION
                } else {
                    UNPROTECTED_DACL_SECURITY_INFORMATION
                };
            if label {
                let (mut sacl_present, mut sacl_defaulted) = (BOOL(0), BOOL(0));
                GetSecurityDescriptorSacl(sd, &mut sacl_present, &mut sacl, &mut sacl_defaulted)
                    .unwrap();
                info |= LABEL_SECURITY_INFORMATION;
            }
            let status = SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                info,
                None,
                None,
                Some(dacl.cast_const()),
                label.then_some(sacl.cast_const()),
            );
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            assert_eq!(
                status, ERROR_SUCCESS,
                "SetNamedSecurityInfoW {path:?} {sddl}"
            );
        }
    }

    fn owner_sid() -> String {
        let output = run(Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]));
        let text = String::from_utf8_lossy(&output.stdout);
        let sid = text
            .trim()
            .rsplit(',')
            .next()
            .unwrap_or("")
            .trim_matches('"');
        assert!(sid.starts_with("S-1-5-"), "whoami gave no SID: {text}");
        sid.to_string()
    }

    struct Tree {
        root: PathBuf,
        data: PathBuf,
        env_sid: String,
        agent_sid: String,
        other: SpaceLayout,
        layout: SpaceLayout,
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = run(Command::new("icacls")
                .arg(&self.root)
                .args(["/reset", "/T", "/C", "/Q"]));
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// `<data>` protected (owner + SYSTEM) with E list-only, `spaces` E list-only, each space
    /// A full and labelled Low: the ACLs that agent creation and setup write (WRT-02 rows).
    fn tree(tag: &str) -> Tree {
        use std::hash::BuildHasher;
        let seed = std::collections::hash_map::RandomState::new().hash_one(tag);
        let triple = format!(
            "S-1-5-21-{}-{}-{}",
            (seed & 0x3fff_ffff) + 1,
            ((seed >> 30) & 0x3fff_ffff) + 1,
            std::process::id()
        );
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("wrt03-{tag}-{}-{seed:x}", std::process::id()));
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let owner = owner_sid();
        let env_sid = format!("{triple}-1000");
        let agent_sid = format!("{triple}-100001");
        let other_sid = format!("{triple}-100002");
        let layout = SpaceLayout::derive(&data, "agent_a1").unwrap();
        let other = SpaceLayout::derive(&data, "agent_a2").unwrap();
        layout.create_all().unwrap();
        other.create_all().unwrap();
        let list = format!("(A;;0x1000a1;;;{env_sid})");
        set_sddl(
            &data,
            &format!("D:P(A;OICI;FA;;;{owner})(A;OICI;FA;;;SY){list}"),
            true,
            false,
        );
        set_sddl(&data.join("spaces"), &format!("D:{list}"), false, false);
        for (space, sid) in [(&layout, &agent_sid), (&other, &other_sid)] {
            set_sddl(
                &space.root,
                &format!("D:(A;OICI;FA;;;{sid})S:(ML;OICI;NW;;;LW)"),
                false,
                true,
            );
        }
        Tree {
            root,
            data,
            env_sid,
            agent_sid,
            other,
            layout,
        }
    }

    fn host_env() -> Vec<(String, String)> {
        let mut host: Vec<(String, String)> = std::env::vars().collect();
        host.push((
            "WRT03_PROBE_API_KEY".to_string(),
            "sk\x2dwrt03-not-a-real-key".to_string(),
        ));
        host
    }

    fn inputs<'a>(
        tree: &'a Tree,
        record: &'a LaunchEnvRecord,
        host: &'a [(String, String)],
    ) -> LaunchEnvInputs<'a> {
        LaunchEnvInputs {
            layout: &tree.layout,
            launch_env: record,
            runtime_bin: None,
            host_env: host,
            policy_allowlist: &[],
            secret_ref_names: &[],
            login: None,
            home: HomeMode::Real,
        }
    }

    fn probe(tree: &Tree) -> AgentTokenProbe {
        AgentTokenProbe::for_agent(&tree.agent_sid, &tree.env_sid, None).unwrap()
    }

    fn setup_record(tree: &Tree) -> LaunchEnvRecord {
        let (path, written) = setup_launch_env(&tree.data, None).unwrap();
        assert_eq!(path, tree.data.join("control").join("launch-env.json"));
        let read = read_launch_env(&tree.data).unwrap();
        assert_eq!(read, written);
        read
    }

    /// (1) A child started through the launch sequence with the derived env finds TEMP, writes
    /// there and opens a SQLite file whose journal lands in TEMP.
    #[test]
    fn a1_child_with_derived_env_uses_space_temp_and_sqlite_journal() {
        let tree = tree("a1");
        let record = setup_record(&tree);
        let host = host_env();
        let output = launch_with(&inputs(&tree, &record, &host), &probe(&tree), |plan| {
            Ok(child(plan))
        })
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("WRT03-CHILD-OK"),
            "child failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(tree.layout.tmp.join("wrt03-child.db").is_file());
    }

    fn child(plan: &LaunchEnvPlan) -> std::process::Output {
        child_with_extra_env(plan, &[])
    }

    /// The (1) child with extra variables added on top of the derived
    /// environment, as if the launch sequence had passed them. Never pinned:
    /// the child must arrive with exactly these names.
    fn child_with_extra_env(plan: &LaunchEnvPlan, extra: &[(&str, &str)]) -> std::process::Output {
        assert!(!plan.cwd.to_string_lossy().starts_with(r"\\?\"));
        let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                CHILD_TEST,
                CHILD_MARKER,
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .envs(plan.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(extra.iter().copied())
            .current_dir(&plan.cwd);
        run_without_pins(&mut command)
    }

    /// (1b) The child check still fails when the launch sequence passes
    /// WEFTON_LANG on purpose: only names this process's own start-up added
    /// are ignored. The value is English on purpose, so the check cannot
    /// pass by comparing values.
    #[test]
    fn a1_child_with_launch_passed_lang_still_fails() {
        use wefton_testkit::test_lang::{ENGLISH, LANG_VAR};
        let tree = tree("a1-lang");
        let record = setup_record(&tree);
        let host = host_env();
        let output = launch_with(&inputs(&tree, &record, &host), &probe(&tree), |plan| {
            Ok(child_with_extra_env(plan, &[(LANG_VAR, ENGLISH)]))
        })
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "child passed with a launch-passed WEFTON_LANG: {stdout}\n{stderr}"
        );
        assert!(
            stdout.contains("WEFTON_LANG reached the child")
                || stderr.contains("WEFTON_LANG reached the child"),
            "child failed without the env check: {stdout}\n{stderr}"
        );
    }

    /// Child half of (1); it acts only when started by `a1_...` with the marker filter.
    #[test]
    fn child_checks_temp_and_sqlite() {
        if !std::env::args().any(|arg| arg == CHILD_MARKER) {
            return;
        }
        // Start-up first: record whether the language variable arrived with
        // the child or is added here, before anything else runs.
        wefton_testkit::test_lang::pin_process_lang();
        let temp = PathBuf::from(std::env::var("TEMP").expect("TEMP is set"));
        assert_eq!(std::env::var("TMP").unwrap(), temp.to_string_lossy());
        assert!(temp.is_dir(), "TEMP does not exist: {temp:?}");
        assert!(temp.ends_with("tmp"), "TEMP is not the space tmp: {temp:?}");
        assert_eq!(
            std::env::temp_dir().canonicalize().unwrap(),
            temp.canonicalize().unwrap()
        );
        let cwd = std::env::current_dir().unwrap();
        assert!(cwd.ends_with("work"), "cwd is not work: {cwd:?}");
        let mut allowed = allowed_names(&[]);
        // Only names this process's own start-up added are ignored: a name
        // the launch sequence passed (or any other extra name) still fails.
        for name in wefton_testkit::test_lang::startup_added_names() {
            allowed.insert(name.to_ascii_uppercase());
        }
        // The test harness spawner adds its own leak-tracking marker to every child it starts.
        let harness = wefton_process::test_guard::MARKER_ENV;
        for (name, _) in std::env::vars().filter(|(name, _)| name != harness) {
            assert!(
                allowed.contains(&name.to_ascii_uppercase()),
                "{name} reached the child"
            );
        }
        std::fs::write(temp.join("wrt03-write.txt"), b"ok").unwrap();
        let db = temp.join("wrt03-child.db");
        let mut connection = rusqlite::Connection::open(&db).unwrap();
        let mode: String = connection
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "delete");
        connection
            .execute_batch("CREATE TABLE IF NOT EXISTS t(v TEXT); PRAGMA temp_store=FILE;")
            .unwrap();
        let transaction = connection.transaction().unwrap();
        transaction
            .execute("INSERT INTO t(v) VALUES ('x')", [])
            .unwrap();
        assert!(
            temp.join("wrt03-child.db-journal").is_file(),
            "the rollback journal is not in TEMP"
        );
        transaction.commit().unwrap();
        println!("WRT03-CHILD-OK");
    }

    /// (2) `git --version` resolves from the derived PATH, whose first entry is Git's `cmd`.
    #[test]
    fn a2_git_version_runs_from_the_derived_path() {
        let tree = tree("a2");
        let record = setup_record(&tree);
        let git_cmd = record.git_cmd_dir.clone().expect("setup found git");
        assert!(git_cmd.to_ascii_lowercase().ends_with(r"\cmd"), "{git_cmd}");
        let host = host_env();
        let output = launch_with(&inputs(&tree, &record, &host), &probe(&tree), |plan| {
            assert!(plan.path.starts_with(&format!("{git_cmd};")));
            assert!(!plan.path.to_ascii_lowercase().contains(r"\usr\bin"));
            let git = plan
                .path
                .split(';')
                .map(|dir| Path::new(dir).join("git.exe"))
                .find(|candidate| candidate.is_file())
                .expect("git.exe on the derived PATH");
            assert_eq!(git.parent().unwrap(), Path::new(&git_cmd));
            let mut command = wefton_testkit::command_from(git);
            command
                .arg("--version")
                .env_clear()
                .envs(plan.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .current_dir(&plan.cwd);
            Ok(run(&mut command))
        })
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("git version"));
    }

    /// (3) Without the E entry on one ancestor the preflight names that ancestor and nothing is
    /// started.
    #[test]
    fn a3_missing_e_entry_on_an_ancestor_is_ancestor_not_listable_before_any_process() {
        let tree = tree("a3");
        let record = setup_record(&tree);
        let host = host_env();
        let mut started = 0;
        launch_with(&inputs(&tree, &record, &host), &probe(&tree), |_| {
            started += 1;
            Ok(())
        })
        .expect("the full ancestor chain is listable");
        assert_eq!(started, 1);
        let spaces = tree.data.join("spaces");
        set_sddl(&spaces, "D:", false, false);
        let error = launch_with(&inputs(&tree, &record, &host), &probe(&tree), |_| {
            started += 1;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(started, 1, "a process step ran after a refused preflight");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("ancestor_not_listable".into()))
        );
        assert_eq!(
            error.details.get("ancestor"),
            Some(&JsonValue::String(spaces.to_string_lossy().into_owned()))
        );
        assert!(
            error.message.contains("read-attributes"),
            "{}",
            error.message
        );
        assert!(error.message.contains("上層資料夾"), "{}", error.message);
    }

    fn explain_json(tree: &Tree, path: &Path) -> serde_json::Value {
        use wefton_contracts::child_env::ChildEnvironment;
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
        use wefton_process::win_process::{
            JobLimits, create_job_with_limits, spawn_in_job_checked, terminate_job,
            wait_process_bounded,
        };
        let mut environment = ChildEnvironment::new();
        for name in [
            "SystemRoot",
            "ComSpec",
            "PATH",
            "PATHEXT",
            "windir",
            "TEMP",
            "TMP",
        ] {
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.to_string(), value);
            }
        }
        let argv = [
            "sandbox",
            "explain",
            "--agent",
            "agent_a1",
            "--agent-sid",
            &tree.agent_sid,
            "--env-sid",
            &tree.env_sid,
            "--path",
            &path.to_string_lossy(),
            "--json",
            "--data-dir",
            &tree.data.to_string_lossy(),
        ]
        .map(str::to_string)
        .to_vec();
        let request = ProcessSpawnRequest {
            command: env!("CARGO_BIN_EXE_wefton").to_string(),
            argv,
            cwd: tree.root.clone(),
            environment,
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "wrt03-explain".to_string(),
                phase: "spawn".to_string(),
                remaining_ms: 60_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let job = create_job_with_limits(&JobLimits {
            max_active_processes: 1,
            ..JobLimits::retained_defaults()
        })
        .unwrap();
        let handle = spawn_in_job_checked(&job, &request, None).unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        use std::io::Read as _;
        handle
            .take_stdout()
            .unwrap()
            .read_to_end(&mut stdout)
            .unwrap();
        handle
            .take_stderr()
            .unwrap()
            .read_to_end(&mut stderr)
            .unwrap();
        let code = wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60)).unwrap();
        let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
        assert_eq!(
            code,
            0,
            "explain failed inside a one-process job: {}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        serde_json::from_slice(&stdout).unwrap()
    }

    fn last_two(value: &serde_json::Value) -> Vec<(String, String, String)> {
        let checks = value["checks"].as_array().unwrap();
        checks[checks.len() - 2..]
            .iter()
            .map(|c| {
                (
                    c["access"].as_str().unwrap().to_string(),
                    c["verdict"].as_str().unwrap().to_string(),
                    c["rule"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// (4) `wefton sandbox explain` prints allowed for `work\` and denied for another agent's
    /// space with the deciding rule, inside a job that admits one process (it starts none).
    #[test]
    fn a4_sandbox_explain_allows_own_work_and_denies_another_space_without_a_process() {
        let tree = tree("a4");
        let own = explain_json(&tree, &tree.layout.work);
        assert_eq!(own["processStarted"], false);
        assert_eq!(
            last_two(&own),
            [
                (
                    "read".into(),
                    "allowed".into(),
                    "granted_by_agent_sid".into()
                ),
                (
                    "write".into(),
                    "allowed".into(),
                    "granted_by_agent_sid".into()
                ),
            ]
        );
        let ancestors = &own["checks"].as_array().unwrap();
        assert!(
            ancestors[..ancestors.len() - 2]
                .iter()
                .all(|c| c["verdict"] == "allowed" && c["access"] == "read-attributes"),
            "{own}"
        );
        let other = explain_json(&tree, &tree.other.work);
        let denied = last_two(&other);
        assert_eq!(denied[0].0, "read");
        assert_eq!(denied[0].1, "denied");
        assert_eq!(denied[0].2, "restricting_check_denied");
        assert_eq!(denied[1].1, "denied");
        let check = &other["checks"].as_array().unwrap().last().unwrap().clone();
        assert!(
            check["message"]
                .as_str()
                .unwrap()
                .contains("restricting list")
        );
        assert!(
            check["message_zh_tw"]
                .as_str()
                .unwrap()
                .contains("限制清單")
        );
    }
}
