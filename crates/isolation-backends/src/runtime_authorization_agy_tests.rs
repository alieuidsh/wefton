/// Profile values mirroring the shipped `google.agy` one-shot catalog row:
/// the Antigravity print wrapper, its pinned operands and the agent state
/// destination. The older tests below injected the Codex command instead, so
/// the recorder proved a Codex launch while asserting agy mounts.
fn agy_profile_values() -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: "native-catalog:google.agy:one-shot".into(),
        executable_ref: "install:antigravity".into(),
        argv_template: wefton_contracts::runtime_start::linux_argv("google.agy"),
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/home/agent".into(),
        state_home_env: "HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/home/agent/.gemini/antigravity-cli".into(),
            link_target: "/auth/.gemini/antigravity-cli".into(),
            refresh_access: LinuxMountAccess::ReadWrite,
        },
        extra_read_refs: vec![],
        extra_write_refs: vec![],
        extra_enumeration_refs: vec![],
        env_fixes: Default::default(),
        additional_env_fixes: Default::default(),
        transport_settings_ref: "settings".into(),
        guest_path: "/usr/bin:/bin".into(),
    }
}

fn agy_executable_values() -> LinuxExecutableValues {
    LinuxExecutableValues {
        bubblewrap_host_executable: "/bin/bwrap".into(),
        runtime_guest_executable: "/opt/wefton/antigravity".into(),
        runtime_executable_identity: "exe".into(),
        installation_mounts: vec![],
    }
}

#[test]
fn agy_host_login_keeps_session_writes_in_agent_state() {
    let fixture = setup_with_plugin("agy-session-state", "google.agy", "one-shot", "google.agy");
    let home = fixture.root.join("host");
    let source = fixture.root.join("logins/google.agy");
    std::fs::create_dir_all(&source).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            fixture.root.join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in [
            "antigravity-oauth-token-unified",
            "antigravity-oauth-token-unified-session",
        ] {
            let p = source.join(name);
            std::fs::write(&p, b"fixture").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_agy_row()])),
        "google.agy".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(agy_profile_values()),
            &FixtureExecutable(agy_executable_values()),
        )
        .unwrap();
    let env = &granted.values().runtime_environment;
    assert_ne!(
        env["HOME"],
        home.to_string_lossy(),
        "agy CLI home must be the private agent state, not the host login home"
    );
    assert_eq!(env["XDG_CACHE_HOME"], format!("{}/.cache", env["HOME"]));
    assert_eq!(
        env["XDG_STATE_HOME"],
        format!("{}/.local/state", env["HOME"])
    );
    assert_eq!(env["XDG_CONFIG_HOME"], format!("{}/.config", env["HOME"]));
    assert!(granted.values().mounts.iter().any(|bind| bind.destination
        == std::path::Path::new(&env["HOME"])
        && matches!(bind.access, LinuxMountAccess::ReadWrite)));
    let login_path = std::path::Path::new(&env["HOME"]).join(".gemini/antigravity-cli");
    assert_eq!(env["GEMINI_HOME"], login_path.to_string_lossy());
    let login_binds: Vec<_> = granted
        .values()
        .mounts
        .iter()
        .filter(|bind| bind.source.starts_with(&source))
        .collect();
    assert_eq!(login_binds.len(), 2);
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        assert!(
            login_binds
                .iter()
                .any(|bind| bind.source == source.join(name)
                    && bind.destination == login_path.join(name)
                    && matches!(bind.access, LinuxMountAccess::ReadOnly))
        );
    }
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

fn record_agy_turn(
    dir: &str,
    profile: LinuxProfileValues,
    skills: bool,
    resumed: bool,
) -> (Vec<String>, Fixture) {
    record_agy_turn_with_model(dir, profile, skills, resumed, None)
}

fn record_agy_turn_with_model(
    dir: &str,
    profile: LinuxProfileValues,
    skills: bool,
    resumed: bool,
    model: Option<&str>,
) -> (Vec<String>, Fixture) {
    use wefton_process::process_group::controls::register;
    let mut fixture = setup_with_plugin(dir, "google.agy", "one-shot", "google.agy");
    fixture.request.model =
        wefton_contracts::wire_model::WireModelId::resolve("google.agy", &[], model);
    if resumed {
        fixture.request.work.checkpoint_ref = Some("checkpoint-fixture".into());
    }
    let seat = fixture
        .root
        .join("seat-skills")
        .join(&fixture.request.work.agent_id);
    std::fs::create_dir_all(&seat).unwrap();
    if skills {
        let skill = seat.join("example");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "example").unwrap();
    }
    let host = fixture.root.join("host");
    let source = fixture.root.join("logins/google.agy");
    std::fs::create_dir_all(&source).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            fixture.root.join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in [
            "antigravity-oauth-token-unified",
            "antigravity-oauth-token-unified-session",
        ] {
            let p = source.join(name);
            std::fs::write(&p, b"fixture").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    std::fs::write(source.join("unrelated"), b"fixture").unwrap();
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_agy_row()])),
        "google.agy".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(host);
    let fd = register(std::fs::File::open("/dev/null").unwrap().into()).unwrap();
    let mut controls = admissions(&fixture.request);
    controls.resource.as_mut().unwrap().control.cgroup = fixture.root.clone();
    std::fs::write(fixture.root.join("cgroup.procs"), b"").unwrap();
    controls
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds = vec![LinuxControlFd {
        source: fd,
        purpose: ControlFdPurpose::BwrapInfo,
    }];
    let process = Arc::new(Process {
        spawns: AtomicUsize::new(0),
        command: Mutex::new(None),
    });
    let inputs = LinuxLaunchInputs {
        admissions: controls,
        profiles: Arc::new(ProfilePort(Arc::new(profile))),
        executables: Arc::new(ExecutablePort(Arc::new(agy_executable_values()))),
        authorization: Arc::new(owner),
        stdio: Arc::new(Stdio),
    };
    let backend = crate::linux_bubblewrap::with_launch_inputs(process.clone(), inputs, None)
        .with_scope_limits(crate::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap())
        .with_work_ref("w");
    let result = backend.spawn(&fixture.request);
    assert!(
        matches!(result, BackendLaunchResult::Started(_)),
        "launch refused"
    );
    let recorded = process
        .command
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .argv
        .clone();
    (recorded, fixture)
}

#[test]
fn agy_turn_argv_uses_guest_home_for_read_only_login() {
    let (argv, fixture) = record_agy_turn("agy-turn-argv", agy_profile_values(), false, false);
    let source = fixture.root.join("logins/google.agy");
    // The shipped Antigravity turn records its print wrapper, not the
    // injected Codex app-server command. The unnamed fixture serves no
    // `--model` and no `--effort` flag (the program's own defaults).
    let expected_tail: Vec<String> = std::iter::once("/opt/wefton/antigravity".to_string())
        .chain(wefton_transports::antigravity::argv_for(None, None))
        .collect();
    assert_eq!(
        &argv[argv.len() - expected_tail.len()..],
        expected_tail.as_slice(),
        "agy turn records the print wrapper",
    );
    let home = argv
        .windows(3)
        .find(|a| a[0] == "--setenv" && a[1] == "HOME")
        .unwrap()[2]
        .clone();
    let destination = std::path::Path::new(&home).join(".gemini/antigravity-cli");
    assert!(argv.windows(3).any(|a| a[0] == "--setenv"
        && a[1] == "GEMINI_HOME"
        && std::path::Path::new(&a[2]) == destination));
    let login_binds: Vec<_> = argv
        .windows(3)
        .filter(|a| {
            (a[0] == "--bind" || a[0] == "--ro-bind")
                && std::path::Path::new(&a[1]).starts_with(&source)
        })
        .collect();
    assert_eq!(login_binds.len(), 2);
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        assert!(login_binds.iter().any(|a| a[0] == "--ro-bind"
            && std::path::Path::new(&a[1]) == source.join(name)
            && std::path::Path::new(&a[2]) == destination.join(name)));
    }
    // The catalog pins the guest home to the agent state destination, and the
    // writable state bind must be the stored agent's own `agy` leaf.
    assert_eq!(home, "/home/agent");
    let state_binds: Vec<_> = argv
        .windows(3)
        .filter(|a| a[0] == "--bind" && std::path::Path::new(&a[2]) == std::path::Path::new(&home))
        .collect();
    assert_eq!(state_binds.len(), 1);
    let state_source = std::path::Path::new(&state_binds[0][1]);
    assert_eq!(state_source, fixture.agent_path.as_path());
    let leaf = std::path::Path::new("agent-state")
        .join(&fixture.request.work.agent_id)
        .join("agy");
    assert!(state_source.ends_with(leaf));
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn agy_launch_plan_adds_only_the_skill_workspace() {
    let (argv, fixture) = record_agy_turn("agy-skill-plan", agy_profile_values(), true, false);
    let workspace = wefton_contracts::seat_skills::AGY_WORKSPACE;
    let source = fixture
        .root
        .join("seat-skills")
        .join(&fixture.request.work.agent_id);
    assert_eq!(
        argv.windows(2)
            .filter(|a| a[0] == "--add-dir" && a[1] == workspace)
            .count(),
        1
    );
    assert!(argv.windows(3).any(|a| a[0] == "--ro-bind"
        && a[1] == source.to_str().unwrap()
        && a[2] == format!("{workspace}/.agents/skills")));
    assert!(
        argv.windows(2)
            .any(|a| a[0] == "--remount-ro" && a[1] == workspace)
    );
    assert!(argv.iter().any(|a| a == "--disable-slash-commands"));
    // The shell wrapper appends the brief as the last word: it must stay
    // the value of `--print`.
    assert_eq!(argv.last().map(String::as_str), Some("--print"));
    std::fs::remove_dir_all(&fixture.root).unwrap();
    let (argv, fixture) = record_agy_turn("agy-no-skill-plan", agy_profile_values(), false, false);
    assert!(!argv.iter().any(|a| a == "--add-dir"));
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn agy_skill_turn_delivers_complete_argv_and_brief() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio as ProcessStdio};

    let (argv, fixture) = record_agy_turn_with_model(
        "agy-skill-argv",
        agy_profile_values(),
        true,
        false,
        Some("gemini-4-neon"),
    );
    let wrapper = argv
        .windows(2)
        .position(|a| a[0] == "/bin/sh" && a[1] == "-ec")
        .unwrap();
    let program = argv
        .iter()
        .position(|a| a == "/opt/wefton/antigravity")
        .unwrap();
    let recorder = fixture.root.join("record-argv");
    std::fs::write(&recorder, "#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(&argv[wrapper])
        .args(&argv[wrapper + 1..program])
        .arg(&recorder)
        .args(&argv[program + 1..])
        .stdin(ProcessStdio::piped())
        .stdout(ProcessStdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"the skill brief with spaces")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let received: Vec<_> = output
        .stdout
        .strip_suffix(&[0])
        .unwrap()
        .split(|b| *b == 0)
        .map(|s| std::str::from_utf8(s).unwrap())
        .collect();
    assert_eq!(
        received,
        [
            "--mode",
            "auto",
            "--model",
            "gemini-4-neon",
            "--disable-slash-commands",
            "--dangerously-skip-permissions",
            "--output-format",
            "json",
            "--add-dir",
            "/opt/wefton/agy-skills",
            "--print",
            "the skill brief with spaces",
        ]
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn real_iso_agy_script_sees_skills_on_resume() {
    let workspace = wefton_contracts::seat_skills::AGY_WORKSPACE;
    for (name, resumed) in [("agy-first-skill", false), ("agy-resume-skill", true)] {
        let (argv, fixture) = record_agy_turn(name, agy_profile_values(), true, resumed);
        let start = argv
            .windows(2)
            .position(|a| a[0] == "--tmpfs" && a[1] == workspace)
            .unwrap();
        let end = argv
            .windows(2)
            .position(|a| a[0] == "--remount-ro" && a[1] == workspace)
            .unwrap()
            + 2;
        let program = argv
            .iter()
            .position(|arg| arg == "/opt/wefton/antigravity")
            .unwrap();
        let script = r#"while [ "$#" -gt 0 ]; do if [ "$1" = --add-dir ]; then shift; dir=$1; fi; shift; done
test "$dir" = /opt/wefton/agy-skills && test "$(cat "$dir/.agents/skills/example/SKILL.md")" = example && ! touch "$dir/forbidden" 2>/dev/null"#;
        let run = |args: &[String]| {
            std::process::Command::new("/usr/bin/bwrap")
                .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin"])
                .args([
                    "--symlink",
                    "usr/lib",
                    "/lib",
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                ])
                .args(&argv[start..end])
                .args(["--", "/bin/sh", "-c", script, "fake-agy"])
                .args(args)
                .output()
                .unwrap()
        };
        let args = &argv[program + 1..];
        let done = run(args);
        assert!(
            done.status.success(),
            "resumed={resumed}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        let without_workspace: Vec<String> = args
            .iter()
            .filter(|a| a.as_str() != "--add-dir" && a.as_str() != workspace)
            .cloned()
            .collect();
        assert!(
            !run(&without_workspace).status.success(),
            "missing --add-dir must be detected"
        );
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
}

fn admit_agy(dir: &str) -> (Fixture, Box<dyn AuthorizedLinuxValues>) {
    let fixture = setup_with_plugin(dir, "google.agy", "one-shot", "google.agy");
    let host = fixture.root.join("host");
    let source = fixture.root.join("logins/google.agy");
    std::fs::create_dir_all(&source).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            fixture.root.join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in [
            "antigravity-oauth-token-unified",
            "antigravity-oauth-token-unified-session",
        ] {
            let p = source.join(name);
            std::fs::write(&p, b"fixture").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_agy_row()])),
        "google.agy".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(host);
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(agy_profile_values()),
            &FixtureExecutable(agy_executable_values()),
        )
        .unwrap();
    (fixture, granted)
}

#[test]
fn real_iso_pmg40_agy_guest_writes_cache_and_log() {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    match std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output()
    {
        Ok(output) if output.status.success() => {}
        other if !required => {
            eprintln!("SKIP REAL-ISO: bwrap probe failed: {other:?}");
            return;
        }
        other => panic!("REAL-ISO bubblewrap probe failed: {other:?}"),
    }
    let (fixture, granted) = admit_agy("agy-guest-writes");
    let values = granted.values();
    let home = values.runtime_environment["HOME"].clone();
    let gemini_home = values.runtime_environment["GEMINI_HOME"].clone();
    assert_eq!(home, "/home/agent");
    // The executed mounts are the authorized ones: one writable state bind at
    // the guest home and exactly the two read-only login files.
    let state: Vec<_> = values
        .mounts
        .iter()
        .filter(|bind| bind.destination == std::path::Path::new(&home))
        .collect();
    assert_eq!(state.len(), 1);
    assert!(matches!(state[0].access, LinuxMountAccess::ReadWrite));
    assert_eq!(state[0].source, fixture.agent_path.as_path());
    let logins: Vec<_> = values
        .mounts
        .iter()
        .filter(|bind| matches!(bind.access, LinuxMountAccess::ReadOnly))
        .collect();
    assert_eq!(logins.len(), 2);
    // Seed the guest parents that the file binds land on.
    std::fs::create_dir_all(fixture.agent_path.join(".gemini/antigravity-cli")).unwrap();
    let binds: Vec<&LinuxBind> = values.mounts.iter().collect();
    let mut plan = crate::bwrap_launch::scoped_mounts(
        &fixture.root.join("work"),
        None,
        std::path::Path::new("/bin/sh"),
        false,
        &binds,
        std::path::Path::new("/work"),
    )
    .unwrap();
    crate::bwrap_launch::seal_outer_mounts(&mut plan);
    plan.extend(
        [
            "--setenv",
            "HOME",
            &home,
            "--setenv",
            "GEMINI_HOME",
            &gemini_home,
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--",
            "/bin/sh",
            "-ec",
            "test -r \"$1/antigravity-oauth-token-unified\" && test -r \"$1/antigravity-oauth-token-unified-session\" && mkdir -p \"$1/cache\" \"$1/log\" && printf fixture-project > \"$1/cache/default_project_id.txt\" && printf fixture-log > \"$1/log/cli-fixture.log\" && if printf tamper > \"$1/antigravity-oauth-token-unified\" 2>/dev/null; then exit 7; fi",
            "sh",
        ]
        .map(str::to_owned),
    );
    plan.push(gemini_home.clone());
    let outcome = wefton_process::bounded::run_bounded(wefton_process::bounded::BoundedSpec {
        program: "/usr/bin/bwrap".into(),
        args: plan,
        env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        cwd: fixture.root.join("work"),
        stdin: wefton_process::bounded::BoundedStdin::Null,
        timeout: std::time::Duration::from_secs(10),
        cleanup: std::time::Duration::from_secs(5),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(outcome.exit_code(), Some(0), "{outcome:?}");
    assert_eq!(
        outcome.cleanup,
        wefton_process::bounded::BoundedCleanup::VerifiedDead
    );
    // The guest writes land in the stored agent's own `agy` leaf and the
    // login files stay untouched.
    let guest = fixture.agent_path.join(".gemini/antigravity-cli");
    assert_eq!(
        std::fs::read_to_string(guest.join("cache/default_project_id.txt")).unwrap(),
        "fixture-project"
    );
    assert_eq!(
        std::fs::read_to_string(guest.join("log/cli-fixture.log")).unwrap(),
        "fixture-log"
    );
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        assert_eq!(
            std::fs::read(fixture.root.join("logins/google.agy").join(name)).unwrap(),
            b"fixture"
        );
    }
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn pmg40_agy_alternate_home() {
    let mut profile = agy_profile_values();
    profile.state_destination = "/home/agent-alt".into();
    profile.sign_in.state_link = "/home/agent-alt/.gemini/antigravity-cli".into();
    let (argv, fixture) = record_agy_turn("agy-turn-alt-home", profile, false, false);
    let source = fixture.root.join("logins/google.agy");
    let home = argv
        .windows(3)
        .find(|a| a[0] == "--setenv" && a[1] == "HOME")
        .unwrap()[2]
        .clone();
    // The guest home follows the admitted state destination; nothing may
    // hard-code the default `/home/agent`.
    assert_eq!(home, "/home/agent-alt");
    let destination = std::path::Path::new(&home).join(".gemini/antigravity-cli");
    assert!(argv.windows(3).any(|a| a[0] == "--setenv"
        && a[1] == "GEMINI_HOME"
        && std::path::Path::new(&a[2]) == destination));
    let login_binds: Vec<_> = argv
        .windows(3)
        .filter(|a| {
            (a[0] == "--bind" || a[0] == "--ro-bind")
                && std::path::Path::new(&a[1]).starts_with(&source)
        })
        .collect();
    assert_eq!(login_binds.len(), 2);
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        assert!(login_binds.iter().any(|a| a[0] == "--ro-bind"
            && std::path::Path::new(&a[1]) == source.join(name)
            && std::path::Path::new(&a[2]) == destination.join(name)));
    }
    let state_binds: Vec<_> = argv
        .windows(3)
        .filter(|a| a[0] == "--bind" && std::path::Path::new(&a[2]) == std::path::Path::new(&home))
        .collect();
    assert_eq!(state_binds.len(), 1);
    // The host side still resolves to the stored agent's own `agy` leaf.
    assert_eq!(
        std::path::Path::new(&state_binds[0][1]),
        fixture.agent_path.as_path()
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

/// A turn of agy runs the vendor program with the
/// seat's home, never the person's. The guest always writes below
/// `$HOME/.gemini` like the real 1.5.30 (which knows no folder
/// variable); the person's fixture home stays byte-identical and the
/// own-store token files stay untouched.
#[test]
fn real_iso_ownjoin_agy_turn_home_is_not_the_persons() {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    match std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output()
    {
        Ok(output) if output.status.success() => {}
        other if !required => {
            eprintln!("SKIP REAL-ISO: bwrap probe failed: {other:?}");
            return;
        }
        other => panic!("REAL-ISO bubblewrap probe failed: {other:?}"),
    }
    let (fixture, granted) = admit_agy("agy-turn-person-home");
    // The person's home with their own agy folder and token, snapshotted.
    let person = fixture.root.join("person-home");
    let person_gemini = person.join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&person_gemini).unwrap();
    std::fs::write(
        person_gemini.join("antigravity-oauth-token-unified"),
        "PERSON-AGY-DO-NOT-TOUCH",
    )
    .unwrap();
    fn snapshot(home: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        let mut stack = vec![home.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    stack.push(path);
                } else {
                    let rel = path
                        .strip_prefix(home)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    out.insert(rel, std::fs::read(&path).unwrap());
                }
            }
        }
        out
    }
    let before = snapshot(&person);
    let values = granted.values();
    let home = values.runtime_environment["HOME"].clone();
    let gemini_home = values.runtime_environment["GEMINI_HOME"].clone();
    assert_eq!(home, "/home/agent");
    assert!(
        !home.starts_with(fixture.root.to_string_lossy().as_ref()),
        "turn HOME is a guest path, not a host path: {home}"
    );
    std::fs::create_dir_all(fixture.agent_path.join(".gemini/antigravity-cli")).unwrap();
    let binds: Vec<&LinuxBind> = values.mounts.iter().collect();
    let mut plan = crate::bwrap_launch::scoped_mounts(
        &fixture.root.join("work"),
        None,
        std::path::Path::new("/bin/sh"),
        false,
        &binds,
        std::path::Path::new("/work"),
    )
    .unwrap();
    crate::bwrap_launch::seal_outer_mounts(&mut plan);
    plan.extend(
        [
            "--setenv",
            "HOME",
            &home,
            "--setenv",
            "GEMINI_HOME",
            &gemini_home,
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--",
            "/bin/sh",
            "-ec",
            "d=\"$HOME/.gemini/antigravity-cli\"; test -r \"$d/antigravity-oauth-token-unified\" && mkdir -p \"$d/cache\" \"$d/log\" && printf standin-marker > \"$d/standin-marker\" && printf marker-cache > \"$d/cache/onboarding.json\" && printf marker-log > \"$d/log/cli-standin.log\"",
        ]
        .map(str::to_owned),
    );
    let outcome = wefton_process::bounded::run_bounded(wefton_process::bounded::BoundedSpec {
        program: "/usr/bin/bwrap".into(),
        args: plan,
        env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        cwd: fixture.root.join("work"),
        stdin: wefton_process::bounded::BoundedStdin::Null,
        timeout: std::time::Duration::from_secs(10),
        cleanup: std::time::Duration::from_secs(5),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(outcome.exit_code(), Some(0), "{outcome:?}");
    assert_eq!(
        outcome.cleanup,
        wefton_process::bounded::BoundedCleanup::VerifiedDead
    );
    // The guest's writes land in the agent state, through `$HOME` only.
    let guest = fixture.agent_path.join(".gemini/antigravity-cli");
    assert_eq!(
        std::fs::read_to_string(guest.join("standin-marker")).unwrap(),
        "standin-marker"
    );
    assert_eq!(
        std::fs::read_to_string(guest.join("cache/onboarding.json")).unwrap(),
        "marker-cache"
    );
    // The own-store token files stay untouched (read-only binds) and the
    // person's home holds not one new or changed byte.
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        assert_eq!(
            std::fs::read(fixture.root.join("logins/google.agy").join(name)).unwrap(),
            b"fixture"
        );
    }
    assert_eq!(snapshot(&person), before);
    std::fs::remove_dir_all(&fixture.root).unwrap();
}
