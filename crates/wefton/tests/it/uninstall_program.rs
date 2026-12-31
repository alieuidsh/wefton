//! `wefton uninstall` through the installed program: install.sh from a test archive, then
//! the plan, a changed plan, the removal, and what stays.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(program: &Path, home: &Path, args: &[&str]) -> Output {
    let mut command = wefton_testkit::command_from(program);
    command
        .current_dir(home)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("LANG", "en_US.UTF-8");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command.args(args);
    crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(90))
        .unwrap()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Through the program: a person's files under wefton's folder names survive, whatever the data
/// folder is said to be.
#[test]
fn a_home_or_an_unproven_folder_given_as_data_folder_keeps_every_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    for name in [
        "downloads/holiday.jpg",
        "runtimes/fetched/mine.txt",
        "skill-source/x",
        "plain/downloads/a",
    ] {
        let path = home.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "mine").unwrap();
    }
    let wefton = |args: &[&str]| {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .current_dir(tmp.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "en_US.UTF-8");
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        command.args(args);
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(30))
            .unwrap()
    };
    for data in [home.clone(), home.join("plain"), tmp.path().to_path_buf()] {
        let data = data.to_str().unwrap();
        let plan = wefton(&["uninstall", "--json", "--data-dir", data]);
        assert!(plan.status.success(), "{plan:?}");
        let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        let id = plan["planId"].as_str().unwrap();
        assert!(
            wefton(&["uninstall", "--yes", "--plan", id, "--data-dir", data])
                .status
                .success()
        );
        for name in [
            "downloads/holiday.jpg",
            "runtimes/fetched/mine.txt",
            "skill-source/x",
            "plain/downloads/a",
        ] {
            assert_eq!(
                std::fs::read(home.join(name)).ok().as_deref(),
                Some(&b"mine"[..]),
                "{data}: {name}"
            );
        }
    }
}

/// A data folder wefton can prove it made, with one of its own files and one of a person's.
fn proven(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let data = home.join("data");
    std::fs::create_dir_all(&data).unwrap();
    put(&data.join("wefton.db"), "db");
    put(&data.join("mine.txt"), "mine");
    put(
        &data.join(".wefton-made"),
        &format!("wefton-data 1\n{}\n", data.display()),
    );
    (home, data)
}

fn uninstaller(home: &Path, args: &[&str]) -> Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command.args(args);
    crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(30))
        .unwrap()
}

#[cfg(unix)]
#[test]
fn uninstall_keeps_preexisting_systemd_parent_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    let name = wefton_process::runner_unit::resume_unit_name(&data);
    let unit = home.join(".config/systemd/user").join(&name);
    let link = home
        .join(".config/systemd/user/default.target.wants")
        .join(name);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let content = wefton_process::runner_unit::resume_unit_content(
        Path::new(env!("CARGO_BIN_EXE_wefton")),
        &data,
    )
    .unwrap();
    std::fs::write(&unit, content).unwrap();
    std::os::unix::fs::symlink(&unit, &link).unwrap();
    let dir = data.to_str().unwrap();
    let planned = uninstaller(&home, &["uninstall", "--json", "--data-dir", dir]);
    let id = json(&planned)["planId"].as_str().unwrap().to_owned();
    let out = uninstaller(
        &home,
        &[
            "uninstall",
            "--json",
            "--yes",
            "--plan",
            &id,
            "--data-dir",
            dir,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!unit.exists() && !link.is_symlink());
    assert!(unit.parent().unwrap().is_dir());
    assert!(link.parent().unwrap().is_dir());
}

/// Through the installed program: while 300 short commands of a second wefton with
/// another home start and end beside it, 20 uninstalls of 20 go through. A
/// wefton that is just starting or ending can look untellable for a moment;
/// only one that stays so may refuse.
#[test]
fn uninstall_beside_short_commands_of_a_second_wefton_goes_through() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    let dir = data.to_str().unwrap().to_owned();
    let other_home = root.join("other-home");
    std::fs::create_dir(&other_home).unwrap();
    let wefton = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    std::thread::scope(|scope| {
        let churn = scope.spawn(|| {
            // A storm, not one by one: many short weftons alive and ending at
            // once is what a starting-or-ending wefton looks like beside the
            // uninstall. Every started child is waited for below.
            let mut children = Vec::new();
            for _ in 0..300 {
                let mut command = wefton_testkit::command_from(&wefton);
                command
                    .current_dir(&other_home)
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &other_home)
                    .env("LANG", "en_US.UTF-8")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
                // A churn command that fails to start changes nothing about
                // the uninstall.
                if let Ok(child) = command.arg("version").spawn() {
                    children.push(child);
                }
            }
            for mut child in children {
                let _ = child.wait();
            }
        });
        for round in 0..20 {
            let planned = uninstaller(&home, &["uninstall", "--json", "--data-dir", dir.as_str()]);
            let id = json(&planned)["planId"].as_str().unwrap().to_owned();
            let out = uninstaller(
                &home,
                &[
                    "uninstall",
                    "--json",
                    "--yes",
                    "--plan",
                    id.as_str(),
                    "--data-dir",
                    dir.as_str(),
                ],
            );
            let done = json(&out);
            assert_eq!(
                done["ok"],
                true,
                "round {round}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        churn.join().unwrap();
    });
    assert!(data.join("wefton.db").is_file());
}

/// Needs bubblewrap, to mount without root.
#[test]
fn real_iso_uninstall_removes_nothing_through_a_mount() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    put(&home.join("elsewhere/keep"), "mine");
    put(&data.join("downloads/own"), "wefton");
    std::fs::create_dir_all(data.join("downloads/bound")).unwrap();
    std::fs::create_dir_all(data.join("downloads/other-device")).unwrap();
    let dir = data.to_str().unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let script = format!(
        "set -e
         echo mine > '{dir}/downloads/other-device/keep'
         id=$('{wefton}' uninstall --json --data-dir '{dir}' | sed 's/.*\"planId\":\"\\([0-9a-f]*\\)\".*/\\1/')
         code=0
         '{wefton}' uninstall --json --yes --plan \"$id\" --data-dir '{dir}' || code=$?
         echo \"exit=$code\"
         cat '{dir}/downloads/other-device/keep' '{dir}/downloads/bound/keep'"
    );
    let out = Command::new("bwrap")
        .args(["--unshare-pid", "--dev-bind", "/", "/", "--proc", "/proc"])
        .arg("--bind")
        .arg(home.join("elsewhere"))
        .arg(data.join("downloads/bound"))
        .arg("--tmpfs")
        .arg(data.join("downloads/other-device"))
        .args(["--", "sh", "-c", &script])
        .env("HOME", &home)
        .env_remove("WEFTON_SKILLS_DIR")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}{why}");
    assert!(said.contains("exit=0"), "{said}{why}");
    assert!(said.ends_with("mine\nmine"), "{said}");
    assert_eq!(std::fs::read(home.join("elsewhere/keep")).unwrap(), b"mine");
    assert!(data.join("downloads/own").exists());
}

/// Needs bubblewrap, to mount without root: two bind mounts below
/// `downloads/`, one shut to 0500, one to 000. The removal leaves both sources alone.
#[test]
fn real_iso_uninstall_leaves_mounted_read_only_folders_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    put(&data.join("downloads/own"), "wefton");
    std::fs::create_dir_all(data.join("downloads/bound0500")).unwrap();
    std::fs::create_dir_all(data.join("downloads/bound000")).unwrap();
    let src0500 = root.join("src0500");
    let src000 = root.join("src000");
    std::fs::create_dir_all(&src0500).unwrap();
    std::fs::create_dir_all(&src000).unwrap();
    std::fs::write(src0500.join("keep"), "mine0500").unwrap();
    std::fs::write(src000.join("keep"), "mine000").unwrap();
    std::fs::set_permissions(&src0500, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::set_permissions(&src000, std::fs::Permissions::from_mode(0o000)).unwrap();
    let mode = |path: &Path| {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    };
    let dir = data.to_str().unwrap();
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let script = format!(
        "set -e
         id=$('{wefton}' uninstall --json --data-dir '{dir}' | sed 's/.*\"planId\":\"\\([0-9a-f]*\\)\".*/\\1/')
         code=0
         '{wefton}' uninstall --json --yes --plan \"$id\" --data-dir '{dir}' || code=$?
         echo \"exit=$code\""
    );
    let out = Command::new("bwrap")
        .args(["--unshare-pid", "--dev-bind", "/", "/", "--proc", "/proc"])
        .arg("--bind")
        .arg(&src0500)
        .arg(data.join("downloads/bound0500"))
        .arg("--bind")
        .arg(&src000)
        .arg(data.join("downloads/bound000"))
        .args(["--", "sh", "-c", &script])
        .env("HOME", &home)
        .env_remove("WEFTON_SKILLS_DIR")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}{why}");
    assert!(said.contains("exit=0"), "{said}{why}");
    assert!(data.join("downloads/own").exists());
    assert!(data.join("downloads/bound0500").is_dir());
    assert!(data.join("downloads/bound000").is_dir());
    assert_eq!(mode(&src0500), 0o500, "a refused 0500 mount keeps its mode");
    assert_eq!(mode(&src000), 0o000, "a refused 000 mount keeps its mode");
    assert_eq!(std::fs::read(src0500.join("keep")).unwrap(), b"mine0500");
    std::fs::set_permissions(&src000, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(std::fs::read(src000.join("keep")).unwrap(), b"mine000");
}

/// The (pid, starttime) of bwrap's child whose command names `project`:
/// the sandboxed guest's own identity. `None` when it cannot be told.
#[cfg(target_os = "linux")]
fn guest_of(bwrap: u32, project: &str) -> Option<(u32, u64)> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten().take(65_536) {
        let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
        if pid <= 1 {
            continue;
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let words: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        if words.len() < 20 {
            continue;
        }
        let ppid: u32 = words[1].parse().ok()?;
        if ppid != bwrap {
            continue;
        }
        let starttime: u64 = words[19].parse().ok()?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        if cmdline
            .split(|b| *b == 0)
            .any(|arg| arg == project.as_bytes())
        {
            return Some((pid, starttime));
        }
    }
    None
}

/// Ends the sandboxed guest the test started: the guest's identity is
/// read again right before the kill, and only a process that is still
/// that guest (same pid, same start, still bwrap's child, still naming
/// the project) is ended. Returns after bwrap is reaped.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn end_guest(bwrap_child: &mut std::process::Child, bwrap: u32, project: &str) {
    if let Some((pid, starttime)) = guest_of(bwrap, project) {
        let same = guest_of(bwrap, project) == Some((pid, starttime)) && pid > 1;
        if same {
            // SAFETY: kill(2) with a signal number and a positive pid
            // this test started and re-verified above; no memory effects.
            // SIGKILL, like `Child::kill` elsewhere in this file.
            let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
    if bwrap > 1 {
        let _ = bwrap_child.kill();
    }
    let _ = bwrap_child.wait();
}

/// A guest holds what ends it: bwrap and the sandboxed wefton it runs.
/// Dropped (killed and waited) when the test ends, however it ends, so
/// a failure never leaks a minute-long wait into beside tests.
#[cfg(target_os = "linux")]
struct Guest {
    bwrap: Option<std::process::Child>,
    bwrap_pid: u32,
    project: String,
}

#[cfg(target_os = "linux")]
impl Drop for Guest {
    fn drop(&mut self) {
        if let Some(child) = self.bwrap.as_mut() {
            end_guest(child, self.bwrap_pid, &self.project);
        }
    }
}

/// A real seat-started guest beside a real uninstall: a sandboxed
/// `wefton wait` of another data folder, with a stripped environment
/// carrying the seat variable (untellable, like the failure that
/// refused two uninstall tests at once). The uninstall goes through,
/// and the guest is still waiting afterwards.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_uninstall_beside_a_sandboxed_wait_of_another_data_folder_goes_through() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    put(&data.join("downloads/own"), "wefton");

    // Another installation's data folder, with a project row in it, so
    // the guest waits on something real. `wait` only reads the store on
    // its path; the project store checks the row is registered.
    let other_home = root.join("other-home");
    let other_data = other_home.join(".local/share/wefton");
    std::fs::create_dir_all(&other_data).unwrap();
    let project = "proj_0123456789abcdef0123456789abcdef".to_owned();
    {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::StorePort;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: other_data.clone(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            });
        store
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: project.clone(),
                    fields: BTreeMap::from([("name".into(), JsonValue::String("seat".into()))]),
                },
            )
            .unwrap();
    }

    // The seat's sandbox: the machine bound in, a passwd mapping this
    // user to the other home, and nsswitch pinned to files. The guest
    // resolves its data folder through this mapping (no HOME, no flag
    // of its own tells it), so its writes stay inside the test's own
    // folders: nothing of the real home is touched.
    let number = |program: &str| {
        let out = Command::new("id").arg(program).output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    put(
        &root.join("passwd"),
        &format!(
            "root:x:0:0::/root:/bin/sh\nseat:x:{}:{}::{}:/bin/sh\n",
            number("-u"),
            number("-g"),
            other_home.display()
        ),
    );
    put(&root.join("nsswitch.conf"), "passwd: files\ngroup: files\n");
    let mut sandbox = vec![
        "--die-with-parent".to_owned(),
        "--dev-bind".to_owned(),
        "/".to_owned(),
        "/".to_owned(),
        "--bind".to_owned(),
        root.join("passwd").to_str().unwrap().to_owned(),
        "/etc/passwd".to_owned(),
        "--bind".to_owned(),
        root.join("nsswitch.conf").to_str().unwrap().to_owned(),
        "/etc/nsswitch.conf".to_owned(),
    ];
    // The mapping must be in effect before the guest starts: a guest
    // that resolved the real home would touch it. `getent passwd`
    // answers through the same lookup the guest uses.
    let query = format!("getent passwd {}", number("-u"));
    let mut probe = wefton_testkit::command_from("bwrap");
    probe
        .args(&sandbox)
        .args([
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--chdir",
            root.to_str().unwrap(),
            "--",
            "sh",
            "-c",
            query.as_str(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut probe);
    let probe = probe.output().unwrap();
    let entry = String::from_utf8_lossy(&probe.stdout).into_owned();
    assert!(
        probe.status.success(),
        "sandbox probe `{query}`: {entry}{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    assert_eq!(
        entry.trim().split(':').nth(5),
        Some(other_home.to_str().unwrap()),
        "the sandbox does not resolve the passwd bind to the other home; refusing to start a guest that would touch the real home: {entry}"
    );

    // The guest itself: the real program, waiting on the other folder
    // with a stripped environment that carries the seat variable, like a
    // seat-started wait.
    let wefton = env!("CARGO_BIN_EXE_wefton");
    sandbox.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "LANG",
            "en_US.UTF-8",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            "worker",
            "--chdir",
            root.to_str().unwrap(),
            "--",
            wefton,
            "wait",
            "--project",
            project.as_str(),
            "--actor",
            "human:you",
            "--timeout",
            "120",
        ]
        .map(str::to_owned),
    );
    let mut spawned = wefton_testkit::command_from("bwrap");
    spawned
        .args(&sandbox)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut spawned);
    let child = spawned.spawn().unwrap();
    let bwrap_pid = child.id();
    assert!(bwrap_pid > 1, "bwrap id {bwrap_pid}");
    let mut guest = Guest {
        bwrap: Some(child),
        bwrap_pid,
        project: project.clone(),
    };
    // Let the guest reach its wait (a folder it cannot use ends it at
    // once); from here on it must live through the whole uninstall.
    std::thread::sleep(std::time::Duration::from_secs(2));
    if guest.bwrap.as_mut().unwrap().try_wait().unwrap().is_some() {
        let child = guest.bwrap.take().unwrap();
        let out = child.wait_with_output().unwrap();
        panic!(
            "the sandboxed guest exited {} before the uninstall: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // The whole uninstall beside it. A refusal that names our guest is
    // the regression; any other refusal is a foreign process beside us
    // on a shared host: plan again and retry.
    let dir = data.to_str().unwrap();
    let mut went_through = false;
    for _ in 0..10 {
        let plan = json(&uninstaller(
            &home,
            &["uninstall", "--json", "--data-dir", dir],
        ));
        let id = plan["planId"].as_str().unwrap().to_owned();
        let done = uninstaller(
            &home,
            &[
                "uninstall",
                "--json",
                "--yes",
                "--plan",
                &id,
                "--data-dir",
                dir,
            ],
        );
        let said = String::from_utf8_lossy(&done.stdout).into_owned();
        let why = String::from_utf8_lossy(&done.stderr).into_owned();
        if done.status.success() {
            let value: serde_json::Value = serde_json::from_str(&said).unwrap();
            assert_eq!(value["ok"], true, "{said}{why}");
            went_through = true;
            break;
        }
        assert!(
            !said.contains(&project) && !why.contains(&project),
            "our guest refused the uninstall: {said}{why}"
        );
    }
    assert!(
        went_through,
        "the uninstall never went through beside foreign load"
    );
    assert!(data.join("downloads/own").exists());
    assert!(data.join("wefton.db").is_file());
    assert!(data.join("mine.txt").is_file());

    // That command still lives; then end what this test started.
    let child = guest.bwrap.as_mut().unwrap();
    assert!(
        child.try_wait().unwrap().is_none(),
        "the guest ended during the uninstall"
    );
    let mut child = guest.bwrap.take().unwrap();
    end_guest(&mut child, bwrap_pid, &project);
}

#[cfg(target_os = "linux")]
#[test]
fn wsl_install_does_not_require_admin_or_system_path() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = std::fs::read_to_string(repo.join("install.sh")).unwrap();
    assert!(
        !script.contains("/usr/local/bin"),
        "installer must not touch system bin"
    );
    assert!(
        !script.contains("sudo"),
        "installer must not require administrator access"
    );
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    put(&root.join("stage/archive/bin/wefton"), "#!/bin/sh\n");
    put(
        &root.join("mock/uname"),
        "#!/bin/sh\ncase $1 in -m) echo x86_64 ;; *) echo microsoft-standard-WSL2 ;; esac\n",
    );
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        root.join("mock/uname"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(
        Command::new("tar")
            .current_dir(root)
            .args(["-czf", "archive.tar.gz", "-C", "stage", "archive"])
            .status()
            .unwrap()
            .success()
    );
    let sums = Command::new("sha256sum")
        .current_dir(root)
        .arg("archive.tar.gz")
        .output()
        .unwrap();
    std::fs::write(root.join("SHA256SUMS"), sums.stdout).unwrap();
    for prefix in ["first prefix", "second prefix"] {
        let output = Command::new("sh")
            .arg(repo.join("install.sh"))
            .current_dir(root)
            .env("HOME", root)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("mock").display()),
            )
            .args([
                "--archive",
                "archive.tar.gz",
                "--sums",
                "SHA256SUMS",
                "--prefix",
            ])
            .arg(root.join(prefix))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(root.join(prefix).join("bin/wefton").is_file());
        assert!(root.join(prefix).join("share/wefton/installed").is_file());
    }
}

#[test]
fn uninstall_accepts_the_standing_program_after_every_install_step() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bin = Path::new(env!("CARGO_BIN_EXE_wefton"));
    // The standing executable must run `wefton uninstall` from its installed
    // path. Strip the staged copy so debug symbols do not dominate the four
    // archive extractions and executable checks.
    let make_archive = |name: &str, src: &Path, strip_symbols: bool| {
        let stage = root.join(format!("stage-{name}/{name}/bin"));
        std::fs::create_dir_all(&stage).unwrap();
        let executable = stage.join("wefton");
        std::fs::copy(src, &executable).unwrap();
        if strip_symbols {
            let status = Command::new("strip").arg(&executable).status().unwrap();
            assert!(status.success(), "could not strip {executable:?}: {status}");
        }
        let tar = root.join(format!("{name}.tar.gz"));
        let sums = root.join(format!("{name}.sums"));
        let sh = format!(
            "set -e; cd '{0}'; tar -I 'gzip -1' -cf '{1}' -C 'stage-{name}' '{name}'; sha256sum '{name}.tar.gz' > '{2}'",
            root.display(),
            tar.display(),
            sums.display()
        );
        let st = Command::new("sh").arg("-c").arg(sh).status().unwrap();
        assert!(st.success());
        (tar, sums)
    };
    let other_bin = root.join("other-wefton");
    std::fs::write(&other_bin, "#!/bin/sh\necho other\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&other_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (real_tar, real_sums) = make_archive("real", bin, true);
    let (other_tar, other_sums) = make_archive("other", &other_bin, false);

    let tools = root.join("stop-tools");
    std::fs::create_dir(&tools).unwrap();
    std::fs::write(
        tools.join("flock"),
        "#!/bin/sh\nif [ \"${STOP_AT-}\" = a ]; then exit 91; fi\nexec /usr/bin/flock \"$@\"\n",
    )
    .unwrap();
    std::fs::write(
        tools.join("mv"),
        "#!/bin/sh\n\
         case \"$*\" in\n\
             */share/wefton/installed)\n\
                 n=0; [ -f \"$STOP_COUNT\" ] && n=$(cat \"$STOP_COUNT\")\n\
                 n=$((n + 1)); echo \"$n\" > \"$STOP_COUNT\"\n\
                 /bin/mv \"$@\" || exit $?\n\
                 if [ \"$n\" = 1 ] && [ \"${STOP_AT-}\" = c ]; then exit 93; fi\n\
                 if [ \"$n\" = 2 ] && [ \"${STOP_AT-}\" = e ]; then exit 95; fi\n\
                 exit 0 ;;\n\
             */bin/wefton)\n\
                 /bin/mv \"$@\" || exit $?\n\
                 if [ \"${STOP_AT-}\" = d ]; then exit 94; fi\n\
                 exit 0 ;;\n\
             *) exec /bin/mv \"$@\" ;;\n\
         esac\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["flock", "mv"] {
            std::fs::set_permissions(tools.join(f), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
    }
    let path_env = format!("{}:/usr/bin:/bin", tools.display());

    // (a) and (c) leave the old real executable standing. At (d) and
    // (e) the newly installed executable must accept its own record.
    // Each interruption starts with a clean install in a separate home.
    let check = |step: &str| {
        let home = root.join(format!("home-{step}"));
        std::fs::create_dir(&home).unwrap();
        let data = home.join(".local/share/wefton");
        let program = home.join(".local/bin/wefton");
        let real = (&real_tar, &real_sums);
        let other = (&other_tar, &other_sums);
        let (first, upgrade) = match step {
            "a" | "c" => (real, other),
            "d" | "e" => (other, real),
            _ => unreachable!(),
        };
        let install = |(tar, sums): (&PathBuf, &PathBuf), interrupt: bool| {
            let mut command = Command::new("sh");
            command
                .arg(repo.join("install.sh"))
                .env("HOME", &home)
                .arg("--archive")
                .arg(tar)
                .arg("--sums")
                .arg(sums);
            if interrupt {
                command
                    .env("PATH", &path_env)
                    .env("STOP_AT", step)
                    .env("STOP_COUNT", root.join(format!("cnt-{step}")));
            }
            let (status, timed_out) = crate::harness::ext::wait_for_command(
                command.spawn().unwrap(),
                std::time::Duration::from_secs(240),
            );
            assert!(!timed_out, "install timed out at {step}");
            status
        };
        assert!(install(first, false).success());
        let st = install(upgrade, true);
        assert_eq!(st.code(), Some(1), "{step}: {st:?}");
        let output = run(
            &program,
            &home,
            &["uninstall", "--json", "--data-dir", data.to_str().unwrap()],
        );
        assert!(
            output.status.success(),
            "uninstall failed at {step}: {output:?}"
        );
        let plan = json(&output);
        assert!(
            plan["remove"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["kind"] == "program"),
            "step {step} rejected standing program: {plan}"
        );
    };
    for (old, new) in [("a", "d"), ("c", "e")] {
        std::thread::scope(|scope| {
            scope.spawn(|| check(old));
            check(new);
        });
    }
}

#[test]
fn uninstall_preview_keeps_the_selected_data_folder_on_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, data) = proven(tmp.path());
    let other = home.join(".local/share/wefton");
    std::fs::rename(&data, home.join("old")).unwrap();
    put(&other.join("wefton.db"), "another installation");
    put(
        &other.join(".wefton-made"),
        &format!("wefton-data 1\n{}\n", other.display()),
    );
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("WEFTON_DATA_DIR", &data);
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    let out = command.args(["uninstall", "--json"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let plan = json(&out);
    assert_eq!(plan["kept"], serde_json::json!([data]));
}

#[test]
fn uninstall_printed_confirmation_reaches_the_named_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, before) = proven(tmp.path());
    let data = home.join("space 'quote' $name\ncopy\n");
    std::fs::rename(&before, &data).unwrap();
    put(
        &data.join(".wefton-made"),
        &format!("wefton-data 1\n{}\n", data.display()),
    );
    let shown = uninstaller(
        &home,
        &["uninstall", "--data-dir", data.to_str().unwrap(), "--json"],
    );
    let plan = json(&shown);
    let next = plan["next"]
        .as_str()
        .unwrap()
        .strip_prefix("wefton ")
        .unwrap();
    assert!(!next.contains('\n'), "{next}");
    // Let the shell read the very words the person copies. The selected folder survives.
    let out = run(
        Path::new("/bin/sh"),
        &home,
        &[
            "-c",
            &format!("exec \"$1\" {next}"),
            "sh",
            env!("CARGO_BIN_EXE_wefton"),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains(data.to_str().unwrap()));
    assert!(data.join("wefton.db").exists());
    let help = uninstaller(&home, &["uninstall", "--help"]);
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("wefton uninstall --yes --plan <id>"),
        "{help:?}"
    );
}

/// Keep a bounded inventory of the private fixture, including empty folders.
/// Changing a mode and changing it back still changes ctime.
fn inventory(data: &Path) -> std::collections::BTreeMap<PathBuf, [i128; 7]> {
    use std::os::unix::fs::MetadataExt;
    let mut files = std::collections::BTreeMap::new();
    let mut pending = vec![data.to_owned()];
    while let Some(path) = pending.pop() {
        let m = path.symlink_metadata().unwrap();
        if m.is_dir() {
            for child in path.read_dir().unwrap() {
                assert!(files.len() + pending.len() < 128);
                pending.push(child.unwrap().path());
            }
        }
        files.insert(
            path,
            [
                m.ino().into(),
                m.mode().into(),
                m.len().into(),
                m.mtime().into(),
                m.mtime_nsec().into(),
                m.ctime().into(),
                m.ctime_nsec().into(),
            ],
        );
    }
    files
}

#[test]
fn uninstall_installed_program_preserves_data_across_refusal_interruption_and_retry() {
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
    let installed = run(
        Path::new("/bin/sh"),
        &home,
        &[
            "-ec",
            r#"
        mkdir -p test/bin
        strip -o test/bin/wefton "$1"
        tar -I 'gzip -1' -cf test.tar.gz test
        sha256sum test.tar.gz > sums
        sh "$2" --archive test.tar.gz --sums sums
        sh "$2" --archive test.tar.gz --sums sums --prefix "$HOME/second copy"
    "#,
            "sh",
            env!("CARGO_BIN_EXE_wefton"),
            script.to_str().unwrap(),
        ],
    );
    assert!(installed.status.success(), "{installed:?}");
    let exe = home.join(".local/bin/wefton");
    let other = home.join("second copy/bin/wefton");
    let data = home.join(".local/share/wefton");
    let second = home.join("second copy/share/wefton");
    put(
        &data.join(".wefton-made"),
        &format!("wefton-data 1\n{}\n", data.display()),
    );
    put(
        &data.join(".community-undo.json"),
        r#"["unverified.demo",[null,null,null,null,null]]"#,
    );
    for name in [
        "runtimes/registry.json",
        "wefton.db",
        "downloads/user/.git/HEAD",
        "skill-source/a/wefton/note",
        "runtimes/fetched/keep",
        "locks/sentinel",
    ] {
        put(&data.join(name), "mine");
    }
    let skill = home.join(".unrelated/skills/wefton/note");
    put(&skill, "mine");
    std::fs::File::create(data.join("audit.log"))
        .unwrap()
        .set_len(2_123_456)
        .unwrap();
    let before = inventory(&data);
    let other_before = inventory(&second);
    let name = wefton_process::runner_unit::resume_unit_name(&data);
    let unit = home.join(".config/systemd/user").join(&name);
    let link = home
        .join(".config/systemd/user/default.target.wants")
        .join(name);
    let content = wefton_process::runner_unit::resume_unit_content(&exe, &data).unwrap();
    put(&unit, &content);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&unit, &link).unwrap();

    let preview = |program: &Path| {
        let out = run(program, &home, &["uninstall", "--json"]);
        assert!(out.status.success(), "{out:?}");
        json(&out)
    };
    let confirm = |program: &Path, plan: &serde_json::Value| {
        run(
            program,
            &home,
            &[
                "uninstall",
                "--yes",
                "--plan",
                plan["planId"].as_str().unwrap(),
            ],
        )
    };
    let initial = preview(&exe);
    assert_eq!(
        inventory(&data),
        before,
        "preview must not replay a pending publication"
    );
    assert_eq!(
        initial["remove"],
        serde_json::json!([
            {"kind":"resume_unit_link","path":link},{"kind":"resume_unit","path":unit},{"kind":"program","path":exe}
        ])
    );
    let different = preview(&other);
    assert_eq!(
        different["remove"],
        serde_json::json!([{"kind":"program","path":other}])
    );
    assert!(!confirm(&other, &initial).status.success());
    // A changed, still runnable file is no longer the recorded program.
    let original = other.metadata().unwrap().len();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&other)
        .unwrap()
        .write_all(b"changed")
        .unwrap();
    let edited = preview(&other);
    assert_eq!(edited["remove"], serde_json::json!([]));
    assert!(
        edited["leftOver"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == other.to_str().unwrap())
    );
    assert!(confirm(&other, &edited).status.success());
    assert_eq!(other.metadata().unwrap().len(), original + 7);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&other)
        .unwrap()
        .set_len(original)
        .unwrap();

    put(&unit, &format!("{content}# personal\n"));
    assert!(!confirm(&exe, &initial).status.success());
    let changed = preview(&exe);
    assert_eq!(changed["remove"].as_array().unwrap().len(), 1);
    assert!(
        changed["leftOver"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == unit.to_str().unwrap())
    );
    put(&unit, &content);
    std::fs::remove_file(&link).unwrap();
    symlink(&skill, &link).unwrap();
    assert_eq!(preview(&exe)["remove"].as_array().unwrap().len(), 1);
    std::fs::remove_file(&link).unwrap();
    symlink(&unit, &link).unwrap();
    let plan = preview(&exe);
    let bin = exe.parent().unwrap();
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o500)).unwrap();
    let refused = confirm(&exe, &plan);
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    assert!(link.is_symlink() && unit.is_file() && exe.is_file());
    assert_eq!(inventory(&data), before);

    // Reporting the first unlink hits ENOSPC. No second unlink may run.
    let stopped = run(
        Path::new("/bin/sh"),
        &home,
        &[
            "-c",
            r#"exec "$1" uninstall --yes --plan "$2" > /dev/full"#,
            "sh",
            exe.to_str().unwrap(),
            plan["planId"].as_str().unwrap(),
        ],
    );
    assert!(!stopped.status.success(), "{stopped:?}");
    assert!(
        !link.is_symlink() && unit.is_file() && exe.is_file(),
        "{stopped:?}"
    );
    assert_eq!(inventory(&data), before);
    let done = confirm(&exe, &preview(&exe));
    assert!(done.status.success(), "{done:?}");
    let quoted = wefton_foundation::next_command::quote_posix(&data.to_string_lossy(), false);
    assert!(String::from_utf8_lossy(&done.stdout).contains(&format!(
        "Your data stays in {}:\n  Downloaded programs and models: 0 MB\n  Projects' records and sign-ins: 0 MB\nTo delete the folder yourself, run:\n  chmod -R u+w -- {quoted} && rm -rf -- {quoted}\n",
        data.display()
    )));
    assert!(!unit.exists() && !exe.exists() && link.parent().unwrap().is_dir() && bin.is_dir());
    assert_eq!(inventory(&data), before);
    assert_eq!(inventory(&second), other_before);
    assert_eq!(std::fs::read(&skill).unwrap(), b"mine");

    // Another file occupies the old recorded path. Even the same program
    // installed elsewhere must not consult that record or remove the file.
    put(&exe, "foreign");
    let done = confirm(&other, &preview(&other));
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"foreign");
    assert!(!other.exists());
    assert_eq!(inventory(&data), before);
    assert_eq!(inventory(&second), other_before);
}

#[test]
fn uninstall_uses_a_live_leader_lease_without_creating_sqlite_sidecars() {
    use std::os::unix::fs::PermissionsExt;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort as _};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let data = home.join(".local/share/wefton");
    let project = "demo";
    let expiry = wefton_agents::lease_store::lease_time_text(
        std::time::SystemTime::now() + std::time::Duration::from_secs(90),
    );
    for (dir, collection, fields) in [
        (data.clone(), "projects", Default::default()),
        (
            data.join("projects/demo"),
            "leases",
            [
                ("holderId".into(), JsonValue::String("lead".into())),
                ("expiresAt".into(), JsonValue::String(expiry)),
            ]
            .into(),
        ),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir,
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        });
        store
            .insert(
                collection,
                &InsertRecord {
                    id: project.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let before = inventory(&data);
    let plan = json(&uninstaller(home, &["uninstall", "--json"]));
    let id = plan["planId"].as_str().unwrap();
    for (identity, allowed) in [
        (&["WEFTON_AGENT_ID=other"][..], false),
        (&["WEFTON_AGENT_ID=lead", "WEFTON_WORKER_MODE=1"], false),
        (&["WEFTON_AGENT_ID=lead", "WEFTON_PROJECT=other"], false),
        (&["WEFTON_AGENT_ID=lead", "WEFTON_PROJECT=demo"], true),
        (&["WEFTON_AGENT_ID=lead"], true),
    ] {
        let args = [
            env!("CARGO_BIN_EXE_wefton"),
            "uninstall",
            "--yes",
            "--plan",
            id,
        ];
        let out = run(Path::new("/usr/bin/env"), home, &[identity, &args].concat());
        assert_eq!(out.status.success(), allowed, "{out:?}");
        assert_eq!(inventory(&data), before);
    }
}

/// Through the installed program: the two size lines count what is really
/// on disk, the printed delete command works typed as printed (read-only
/// snapshots included), and data is never removed unasked.
#[cfg(target_os = "linux")]
#[test]
fn uninstall_tells_true_sizes_and_a_working_delete_command() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, data) = proven(&root);
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/blob"), vec![7u8; 3_000_000]).unwrap();
    std::fs::create_dir_all(data.join("models")).unwrap();
    std::fs::write(data.join("models/m.bin"), vec![8u8; 1_000_000]).unwrap();
    // The walk's read-only copies under runtimes/snapshots.
    let snap = data.join("runtimes/snapshots/x");
    std::fs::create_dir_all(snap.join("codex-resources")).unwrap();
    for name in [
        "bin-codex",
        ".in-use",
        ".wefton-mark",
        "codex-resources/bwrap",
    ] {
        put(&snap.join(name), "blob");
        std::fs::set_permissions(snap.join(name), std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    for dir in [&snap, &snap.join("codex-resources")] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    let dir = data.to_str().unwrap();

    let preview = uninstaller(&home, &["uninstall", "--data-dir", dir]);
    assert!(preview.status.success(), "{preview:?}");
    let said = String::from_utf8_lossy(&preview.stdout);
    assert!(
        said.contains("Downloaded programs and models: 4 MB"),
        "{said}"
    );
    assert!(
        said.contains("Projects' records and sign-ins: 0 MB"),
        "{said}"
    );

    let planned = uninstaller(&home, &["uninstall", "--json", "--data-dir", dir]);
    let id = json(&planned)["planId"].as_str().unwrap().to_owned();
    let done = uninstaller(
        &home,
        &[
            "uninstall",
            "--json",
            "--yes",
            "--plan",
            &id,
            "--data-dir",
            dir,
        ],
    );
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let body = json(&done);
    assert_eq!(body["dataSizes"]["downloadsMB"], 4, "{body}");
    assert_eq!(body["dataSizes"]["recordsMB"], 0, "{body}");
    assert_eq!(body["dataSizes"]["status"], "complete", "{body}");
    assert!(
        body["deleteCommand"]
            .as_str()
            .unwrap()
            .contains("chmod -R u+w"),
        "{body}"
    );
    // Never removed unasked: everything is still there.
    assert!(data.join("runtimes/blob").is_file());
    assert!(data.join("wefton.db").is_file());

    let planned = uninstaller(&home, &["uninstall", "--json", "--data-dir", dir]);
    let id = json(&planned)["planId"].as_str().unwrap().to_owned();
    let done = uninstaller(
        &home,
        &["uninstall", "--yes", "--plan", &id, "--data-dir", dir],
    );
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(
        said.contains("Downloaded programs and models: 4 MB"),
        "{said}"
    );
    assert!(
        said.contains("To delete the folder yourself, run:"),
        "{said}"
    );
    let command = said
        .lines()
        .find(|line| line.trim_start().starts_with("chmod -R u+w -- "))
        .unwrap()
        .to_owned();
    // Typed as printed, verbatim: the folder with its read-only copies goes.
    let run = std::process::Command::new("sh")
        .arg("-c")
        .arg(&command)
        .output()
        .unwrap();
    assert!(run.status.success(), "{command}: {run:?}");
    assert!(!data.exists(), "the data folder is gone");
}

/// The uninstall note names seats' never-joined commits and the
/// `refs/wefton/*` that stay, with the commands to look at them, in
/// the preview, its JSON, and the applied run.
#[test]
fn w65_uninstall_note_names_unjoined_commits_and_staying_refs() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, data) = proven(tmp.path());
    let dir = data.to_str().unwrap();
    let preview = uninstaller(&home, &["uninstall", "--data-dir", dir]);
    assert!(preview.status.success(), "{preview:?}");
    let text = String::from_utf8_lossy(&preview.stdout).into_owned();
    for needle in [
        "commits that were never joined to main",
        "git -C <copy> status",
        "refs/wefton/*",
        "refs/wefton/kept/*",
        "git -C <repo> for-each-ref 'refs/wefton/*'",
    ] {
        assert!(text.contains(needle), "{needle} in:\n{text}");
    }
    let shown = uninstaller(&home, &["uninstall", "--json", "--data-dir", dir]);
    assert!(shown.status.success(), "{shown:?}");
    let plan = json(&shown);
    let notes = plan["notes"].as_array().cloned().unwrap_or_default();
    assert!(!notes.is_empty(), "{plan}");
    let notes = serde_json::to_string(&notes).unwrap();
    assert!(
        notes.contains("never joined to main") && notes.contains("refs/wefton/*"),
        "{notes}"
    );
    let id = plan["planId"].as_str().unwrap().to_owned();
    let applied = uninstaller(
        &home,
        &[
            "uninstall",
            "--yes",
            "--plan",
            id.as_str(),
            "--data-dir",
            dir,
        ],
    );
    assert!(applied.status.success(), "{applied:?}");
    let text = String::from_utf8_lossy(&applied.stdout).into_owned();
    assert!(
        text.contains("never joined to main") && text.contains("refs/wefton/*"),
        "{text}"
    );
}
