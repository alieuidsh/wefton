use super::*;
use std::cell::RefCell;
use std::collections::BTreeSet;

fn data_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\wefton\data")
    } else {
        PathBuf::from("/wefton/data")
    }
}

struct Disk {
    dirs: BTreeSet<String>,
    files: BTreeSet<String>,
    red: BTreeSet<String>,
    unreadable: BTreeSet<String>,
}

impl PathAdmission for Disk {
    fn is_dir(&self, path: &Path) -> bool {
        self.dirs.contains(&path.to_string_lossy().to_string())
    }
    fn is_file(&self, path: &Path) -> bool {
        self.files.contains(&path.to_string_lossy().to_string())
    }
    fn red_listed(&self, path: &Path) -> bool {
        self.red.contains(&path.to_string_lossy().to_string())
    }
    fn agent_readable(&self, path: &Path) -> bool {
        !self
            .unreadable
            .contains(&path.to_string_lossy().to_string())
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn derive_names_every_folder_once_under_spaces() {
    let layout = SpaceLayout::derive(&data_root(), "agent_1").unwrap();
    let root = data_root().join("spaces").join("agent_1");
    assert_eq!(layout.root, root);
    assert_eq!(layout.work, root.join("work"));
    assert_eq!(layout.home, root.join("home"));
    assert_eq!(layout.tmp, root.join("tmp"));
    assert_eq!(layout.appdata_local, root.join("appdata").join("Local"));
    assert_eq!(layout.appdata_roaming, root.join("appdata").join("Roaming"));
    assert_eq!(layout.out, root.join("out"));
    let unique: BTreeSet<_> = layout.folders().iter().map(|p| p.to_path_buf()).collect();
    assert_eq!(unique.len(), 6);
}

#[test]
fn derive_refuses_traversal_and_control_bytes_in_agent_ids() {
    for bad in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "a\0b",
        "a\nb",
        "x.",
        &"a".repeat(65),
    ] {
        let error = SpaceLayout::derive(&data_root(), bad).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("agent_id_invalid".into())
        );
        assert!(error.message.contains(" / "), "{}", error.message);
    }
    let relative = SpaceLayout::derive(Path::new("data"), "a").unwrap_err();
    assert_eq!(
        relative.details["reason"],
        JsonValue::String("data_dir_not_absolute".into())
    );
}

#[test]
fn verbatim_prefix_is_removed_from_the_cwd() {
    assert_eq!(
        plain_path(Path::new(r"\\?\C:\d\w")),
        PathBuf::from(r"C:\d\w")
    );
    assert_eq!(
        plain_path(Path::new(r"\\?\UNC\s\h\w")),
        PathBuf::from(r"\\s\h\w")
    );
    let layout = SpaceLayout::derive(Path::new(r"\\?\C:\d"), "a").unwrap();
    assert!(!layout.launch_cwd().to_string_lossy().starts_with(r"\\?\"));
}

fn sources<'a>(machine: &'a [String], user: &'a [String], pf: &'a [PathBuf]) -> PathSources<'a> {
    PathSources {
        system_root: Path::new(r"C:\Windows"),
        machine_path: machine,
        user_path: user,
        git_override: None,
        program_files: pf,
    }
}

#[test]
fn path_order_is_git_runtime_system_then_admitted_entries() {
    let machine = vec![
        r"C:\Windows\system32".to_string(),
        r"C:\Program Files\Git\cmd".to_string(),
        r"C:\Program Files\Git\usr\bin".to_string(),
        r"C:\Tools".to_string(),
        r"C:\Gone".to_string(),
        r"C:\Secret".to_string(),
        "relative".to_string(),
    ];
    let user = vec![
        r"C:\Users\o\.cargo\bin".to_string(),
        r"C:\Closed".to_string(),
    ];
    let disk = Disk {
        dirs: set(&[
            r"C:\Tools",
            r"C:\Secret",
            r"C:\Users\o\.cargo\bin",
            r"C:\Closed",
        ]),
        files: set(&[r"C:\Program Files\Git\cmd\git.exe"]),
        red: set(&[r"C:\Secret"]),
        unreadable: set(&[r"C:\Closed"]),
    };
    let record = compute_launch_env(&sources(&machine, &user, &[]), &disk);
    assert_eq!(
        record.git_cmd_dir.as_deref(),
        Some(r"C:\Program Files\Git\cmd")
    );
    assert_eq!(record.extra, vec![r"C:\Tools", r"C:\Users\o\.cargo\bin"]);
    let reasons: Vec<&str> = record.dropped.iter().map(|(_, r)| r.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "git_internal",
            "missing",
            "red_listed",
            "not_absolute",
            "not_agent_readable"
        ]
    );
    let path = record
        .compose_path(Some(Path::new(r"C:\data\runtimes\codex\bin")))
        .unwrap();
    assert_eq!(
        path,
        [
            r"C:\Program Files\Git\cmd",
            r"C:\data\runtimes\codex\bin",
            r"C:\Windows\System32",
            r"C:\Windows",
            r"C:\Windows\System32\WindowsPowerShell\v1.0",
            r"C:\Tools",
            r"C:\Users\o\.cargo\bin",
        ]
        .join(";")
    );
}

#[test]
fn git_found_in_bin_maps_to_cmd_and_missing_git_is_git_missing() {
    let machine = vec![r"C:\Git\mingw64\bin".to_string()];
    let disk = Disk {
        dirs: set(&[]),
        files: set(&[r"C:\Git\mingw64\bin\git.exe", r"C:\Git\cmd\git.exe"]),
        red: set(&[]),
        unreadable: set(&[]),
    };
    let found = resolve_git_cmd_dir(&sources(&machine, &[], &[]), &disk);
    assert_eq!(found.as_deref(), Some(r"C:\Git\cmd"));
    let empty = Disk {
        dirs: set(&[]),
        files: set(&[]),
        red: set(&[]),
        unreadable: set(&[]),
    };
    let record = compute_launch_env(&sources(&[], &[], &[PathBuf::from(r"C:\PF")]), &empty);
    assert_eq!(record.git_cmd_dir, None);
    let error = record.compose_path(None).unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("git_missing".into())
    );
    assert!(error.message.contains("Git for Windows") && error.message.contains("找不到 git.exe"));
}

#[test]
fn record_round_trips_and_rejects_other_formats() {
    let record = LaunchEnvRecord {
        git_cmd_dir: Some(r"C:\Git\cmd".into()),
        system: vec![r"C:\Windows\System32".into()],
        extra: vec![r"C:\Tools".into()],
        dropped: vec![(r"C:\Gone".into(), "missing".into())],
    };
    assert_eq!(
        LaunchEnvRecord::from_json(&record.to_json()).unwrap(),
        record
    );
    let error = LaunchEnvRecord::from_json("{\"format\":\"other\"}").unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("launch_env_unreadable".into())
    );
}

fn record() -> LaunchEnvRecord {
    LaunchEnvRecord {
        git_cmd_dir: Some(r"C:\Git\cmd".into()),
        system: vec![r"C:\Windows\System32".into(), r"C:\Windows".into()],
        extra: vec![],
        dropped: vec![],
    }
}

#[test]
fn env_block_is_the_allowlist_only_and_derived_values_win() {
    let layout = SpaceLayout::derive(&data_root(), "a1").unwrap();
    let record = record();
    let host: Vec<(String, String)> = [
        ("SYSTEMROOT", r"C:\Windows"),
        ("Path", r"C:\host\path"),
        ("TEMP", r"C:\host\temp"),
        ("USERPROFILE", r"C:\Users\o"),
        ("OPENAI_API_KEY", "sk-live-secret"),
        ("GITHUB_TOKEN", "ghp_secret"),
        ("LANG", "C.UTF-8"),
        ("MY_SECRET_REF", "value"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let allow = vec![
        "LANG".to_string(),
        "TEMP".to_string(),
        "MY_SECRET_REF".to_string(),
    ];
    let secrets = vec!["MY_SECRET_REF".to_string()];
    let login = LoginLocator {
        variable: "CODEX_HOME".into(),
        folder: data_root().join("logins").join("codex"),
    };
    let plan = prepare_launch_env(&LaunchEnvInputs {
        layout: &layout,
        launch_env: &record,
        runtime_bin: None,
        host_env: &host,
        policy_allowlist: &allow,
        secret_ref_names: &secrets,
        login: Some(&login),
        home: HomeMode::Real,
    })
    .unwrap();
    let env: BTreeMap<_, _> = plan.env.iter().cloned().collect();
    let names: BTreeSet<&str> = env.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "APPDATA",
            "CODEX_HOME",
            "HOME",
            "LANG",
            "LOCALAPPDATA",
            "PATH",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
        ])
    );
    let tmp = layout.tmp.to_string_lossy().into_owned();
    assert_eq!(env["TEMP"], tmp);
    assert_eq!(env["TMP"], tmp);
    assert_eq!(env["USERPROFILE"], r"C:\Users\o");
    assert_eq!(env["PATH"], plan.path);
    assert!(plan.path.starts_with(r"C:\Git\cmd;"));
    assert_eq!(plan.cwd, layout.work);
}

#[test]
fn redirected_home_points_userprofile_at_the_space_home() {
    let layout = SpaceLayout::derive(Path::new(r"C:\d"), "a1").unwrap();
    let plan = prepare_launch_env(&LaunchEnvInputs {
        layout: &layout,
        launch_env: &record(),
        runtime_bin: None,
        host_env: &[("USERPROFILE".into(), r"C:\Users\o".into())],
        policy_allowlist: &[],
        secret_ref_names: &[],
        login: None,
        home: HomeMode::Redirected,
    })
    .unwrap();
    let env: BTreeMap<_, _> = plan.env.into_iter().collect();
    let home = layout.home.to_string_lossy().into_owned();
    assert_eq!(env["USERPROFILE"], home);
    if cfg!(windows) {
        assert_eq!(env["HOMEDRIVE"], "C:");
        assert_eq!(format!("{}{}", env["HOMEDRIVE"], env["HOMEPATH"]), home);
    }
}

#[test]
fn control_bytes_in_a_passed_value_are_refused() {
    let layout = SpaceLayout::derive(&data_root(), "a1").unwrap();
    let error = prepare_launch_env(&LaunchEnvInputs {
        layout: &layout,
        launch_env: &record(),
        runtime_bin: None,
        host_env: &[("ComSpec".into(), "cmd\u{7}.exe".into())],
        policy_allowlist: &[],
        secret_ref_names: &[],
        login: None,
        home: HomeMode::Real,
    })
    .unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("env_value_invalid".into())
    );
}

struct Probe {
    deny: PathBuf,
    asked: RefCell<Vec<PathBuf>>,
}

impl AccessProbe for Probe {
    fn check(&self, path: &Path, access: Access) -> Result<AccessDecision, WeftonError> {
        assert_eq!(access, Access::ReadAttributes);
        self.asked.borrow_mut().push(path.to_path_buf());
        Ok(AccessDecision {
            allowed: path != self.deny,
            rule: if path == self.deny {
                "restricting_check_denied"
            } else {
                "granted_by_environment_sid"
            },
        })
    }
}

#[test]
fn preflight_names_the_first_refusing_ancestor_and_spawns_nothing() {
    let layout = SpaceLayout::derive(&data_root(), "a1").unwrap();
    let spaces = data_root().join("spaces");
    let probe = Probe {
        deny: spaces.clone(),
        asked: RefCell::new(Vec::new()),
    };
    let record = record();
    let inputs = LaunchEnvInputs {
        layout: &layout,
        launch_env: &record,
        runtime_bin: None,
        host_env: &[],
        policy_allowlist: &[],
        secret_ref_names: &[],
        login: None,
        home: HomeMode::Real,
    };
    let mut spawned = false;
    let error = launch_with(&inputs, &probe, |_| {
        spawned = true;
        Ok(())
    })
    .unwrap_err();
    assert!(!spawned);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("ancestor_not_listable".into())
    );
    assert_eq!(
        error.details["ancestor"],
        JsonValue::String(spaces.to_string_lossy().into_owned())
    );
    let asked = probe.asked.borrow();
    assert_eq!(asked.first().map(|p| p.parent().is_none()), Some(true));
    assert_eq!(asked.last(), Some(&spaces));
}
