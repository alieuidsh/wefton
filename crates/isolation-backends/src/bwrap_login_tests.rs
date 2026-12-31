use super::*;
use std::os::unix::fs::PermissionsExt;

/// The folder of a test, and what keeps it.
struct LoginFixture(PathBuf, wefton_testkit::InView);

impl LoginFixture {
    fn new() -> Self {
        let view = wefton_testkit::InView::new();
        Self(view.path().to_owned(), view)
    }
}

#[test]
fn login_candidates_derive_volume_and_file_from_login_paths() {
    let data = Path::new("/data/wefton");
    assert_eq!(
        login::login_candidates("openai.codex", data),
        vec![(data.join("logins/openai.codex"), "auth.json".to_string())]
    );
    assert_eq!(
        login::login_candidates("meta.muse", data),
        vec![(data.join("logins/meta.muse/muse"), "auth.json".to_string())]
    );
    assert_eq!(
        login::login_candidates("xai.grok", data),
        vec![(data.join("logins/xai.grok"), "auth.json".to_string())]
    );
    assert_eq!(
        login::login_candidates("github.copilot", data),
        vec![
            (
                data.join("logins/github.copilot"),
                "config.json".to_string()
            ),
            (data.join("logins/github.copilot"), "hosts.json".to_string()),
            (data.join("logins/github.copilot"), "apps.json".to_string()),
        ]
    );
    assert_eq!(
        login::login_candidates("google.agy", data),
        vec![
            (
                data.join("logins/google.agy"),
                "antigravity-oauth-token-unified".to_string()
            ),
            (
                data.join("logins/google.agy"),
                "antigravity-oauth-token-unified-session".to_string()
            ),
        ]
    );
    for alias in ["agy", "community.agy"] {
        assert_eq!(
            login::login_candidates(alias, data),
            login::login_candidates("google.agy", data),
            "{alias}"
        );
    }
    assert!(login::login_candidates("pi.pi", data).is_empty());
}

#[test]
fn rt07_runtime_login_mounts_are_exact() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let workspace = fixture.0.join("work");
    std::fs::create_dir(&workspace).unwrap();
    // No runtime binds anything of any home folder (the seats
    // carry private copies); the masks below still stand.
    let cases: [(&str, &[(&str, &str)]); 3] =
        [("openai.codex", &[]), ("meta.muse", &[]), ("pi.pi", &[])];
    // The person's own Muse folder holds a sign-in, and stays masked:
    // no seat binds it.
    std::fs::create_dir_all(home.join(".config/muse")).unwrap();
    std::fs::write(home.join(".config/muse/auth.json"), "fixture").unwrap();
    std::fs::create_dir_all(home.join(".local/share/wefton/sign-ins/meta.muse/muse")).unwrap();
    std::fs::write(
        home.join(".local/share/wefton/sign-ins/meta.muse/muse/auth.json"),
        "fixture",
    )
    .unwrap();
    for directory in [
        ".codex",
        ".local/share/muse/model-catalog",
        ".gemini/antigravity-cli",
    ] {
        std::fs::create_dir_all(home.join(directory)).unwrap();
    }
    let masks: Vec<_> = cases
        .iter()
        .flat_map(|(_, paths)| paths.iter())
        .map(|(relative, _)| {
            let relative: &str = relative;
            MountPlan {
                source: String::new(),
                target: format!("/host{}", home.join(relative).display()),
                access: if relative.ends_with("auth.json") {
                    MountAccess::MaskFile
                } else {
                    MountAccess::MaskDirectory
                },
                alias: None,
            }
        })
        .collect();
    for (runtime, expected) in cases {
        let binds = login::binds(runtime, &home, login::uid(), &login::PersonVars::none()).unwrap();
        let binds: Vec<_> = binds.iter().collect();
        let plan = scoped_mounts(
            &workspace,
            Some(HostView::new(&masks, None, &std::env::temp_dir())),
            Path::new("/bin/true"),
            false,
            &binds,
            Path::new("/work"),
        )
        .unwrap();
        let actual: Vec<_> = plan
            .windows(3)
            .filter(|window| {
                (window[0] == "--bind" || window[0] == "--ro-bind")
                    && Path::new(&window[1]).starts_with(&home)
            })
            .map(|window| {
                assert_eq!(window[1], window[2], "{runtime}");
                (
                    Path::new(&window[1])
                        .strip_prefix(&home)
                        .unwrap()
                        .to_str()
                        .unwrap(),
                    window[0].as_str(),
                )
            })
            .collect();
        assert_eq!(actual, expected, "{runtime}");
        let paths: Vec<&str> = expected.iter().map(|(path, _)| *path).collect();
        for mask in &masks {
            let target = mask.target.strip_prefix("/host").unwrap();
            let relative = Path::new(target)
                .strip_prefix(&home)
                .unwrap()
                .to_str()
                .unwrap();
            // Nothing of the home is there but the sign-in's own binds.
            let there = plan.iter().any(|word| word == target);
            assert_eq!(there, paths.contains(&relative), "{runtime}");
            assert!(!plan.contains(&mask.target), "{runtime}");
        }
        assert!(plan.windows(2).any(|window| window == ["--tmpfs", "/tmp"]));
    }
}

#[test]
fn login_masks_cover_the_whole_folder() {
    // Mounts carry only the sign-in file, but masks cover the whole
    // login folder: nothing beside the file is ever visible, and a
    // home opening can never put the folder back.
    let home = Path::new("/home/u");
    let none = login::PersonVars::none();
    for (runtime, dir) in [
        ("openai.codex", ".codex"),
        ("xai.grok", ".grok"),
        ("github.copilot", ".copilot"),
        ("google.agy", ".gemini/antigravity-cli"),
        ("cursor.cursor", ".config/cursor"),
    ] {
        assert_eq!(
            login::mask_paths_for(runtime, home, &none),
            vec![home.join(dir)],
            "{runtime}"
        );
    }
    assert_eq!(
        login::mask_paths_for("meta.muse", home, &none),
        vec![home.join(".config/muse"), home.join(".local/share/muse"),],
    );
    let inventory = crate::host_inventory::HostInventory {
        user_homes: vec!["/home/u".into()],
        login_dirs: Vec::new(),
        account_fingerprint: String::new(),
        registry_revision: String::new(),
    };
    let masks = inventory.bwrap_login_masks_for(home, &none);
    for dir in [
        ".grok",
        ".copilot",
        ".config/muse",
        ".local/share/muse",
        ".config/cursor",
    ] {
        assert!(
            masks
                .iter()
                .any(|mask| { mask.path == Path::new("/home/u").join(dir) && mask.directory }),
            "{dir}"
        );
    }
}

#[test]
fn grok_and_copilot_mount_only_the_sign_in_file() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let workspace = fixture.0.join("work");
    std::fs::create_dir(&workspace).unwrap();
    // A lived-in home: conversations, settings, hooks and plugins beside
    // the sign-in file. None of it may reach the sandbox.
    for path in [
        ".grok/auth.json",
        ".grok/config.toml",
        ".grok/sessions/s1.json",
        ".grok/hooks/stop.sh",
        ".grok/rules/extra.md",
        ".grok/plugins/p/index.js",
        ".copilot/config.json",
        ".copilot/settings.json",
        ".copilot/mcp-config.json",
        ".copilot/hooks/pre.sh",
        ".copilot/logs/agent.log",
    ] {
        let file = home.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "fixture").unwrap();
    }
    // Neither runtime mounts anything of the home: the launch gets a copy.
    for runtime in ["xai.grok", "github.copilot"] {
        let binds = login::binds(runtime, &home, login::uid(), &login::PersonVars::none()).unwrap();
        assert!(binds.is_empty(), "{runtime}");
    }
}

#[test]
fn agy_aliases_bind_the_same_login_path() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let data = fixture.0.join("data");
    let logins = data.join("logins");
    let agy_dir = logins.join("google.agy");
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&agy_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    for name in login::AGY_TOKENS {
        let p = agy_dir.join(name);
        std::fs::write(&p, b"fixture").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let canonical = login::binds_for_manifest(
        "google.agy",
        &home,
        login::uid(),
        None,
        Some(&data),
        &login::PersonVars::none(),
    )
    .unwrap();
    assert_eq!(canonical.len(), 2);
    let sources: Vec<_> = canonical.iter().map(|bind| &bind.source).collect();
    for id in ["google.agy", "agy", "community.agy"] {
        let binds = login::binds_for_manifest(
            id,
            &home,
            login::uid(),
            None,
            Some(&data),
            &login::PersonVars::none(),
        )
        .unwrap();
        let alias_sources: Vec<_> = binds.iter().map(|bind| &bind.source).collect();
        assert_eq!(alias_sources, sources, "{id}");
        assert_eq!(
            login::login_candidates(id, &data),
            login::login_candidates("google.agy", &data),
            "{id}"
        );
    }
}

#[test]
fn agy_missing_tokens_and_unsafe_tokens_are_handled() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let data = fixture.0.join("data");
    let logins = data.join("logins");
    let agy_data = logins.join("google.agy");
    std::fs::create_dir_all(&agy_data).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&agy_data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(login::antigravity_dir(&data).unwrap(), agy_data);
    assert!(
        login::binds_for_manifest(
            "google.agy",
            &home,
            login::uid(),
            None,
            Some(&data),
            &login::PersonVars::none()
        )
        .unwrap()
        .is_empty()
    );
    let token0 = agy_data.join(login::AGY_TOKENS[0]);
    std::fs::write(&token0, b"fixture").unwrap();
    std::fs::set_permissions(&token0, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut binds = login::binds_for_manifest(
        "google.agy",
        &home,
        login::uid(),
        None,
        Some(&data),
        &login::PersonVars::none(),
    )
    .unwrap();
    assert_eq!(binds.len(), 1);
    let mut bad = binds.remove(0);
    assert!(login::is_bind(&bad));
    bad.destination = agy_data.join(login::AGY_TOKENS[1]);
    assert!(!login::is_bind(&bad));
    bad.destination = bad.source.clone();
    bad.access = wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite;
    assert!(!login::is_bind(&bad));
    std::os::unix::fs::symlink(&token0, agy_data.join(login::AGY_TOKENS[1])).unwrap();
    assert!(matches!(
        login::binds_for_manifest(
            "google.agy",
            &home,
            login::uid(),
            None,
            Some(&data),
            &login::PersonVars::none()
        ),
        Err("linux_login_symlink")
    ));
}

#[test]
fn rt07_missing_login_and_child_are_never_created() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    assert!(
        login::binds("meta.muse", &home, login::uid(), &login::PersonVars::none())
            .unwrap()
            .is_empty()
    );
    assert!(!home.exists());
    // A bare folder without the sign-in file mounts nothing, and with the
    // file nothing is mounted either.
    std::fs::create_dir_all(home.join(".grok")).unwrap();
    std::fs::write(home.join(".grok/auth.json"), "fixture").unwrap();
    assert!(
        login::binds("xai.grok", &home, login::uid(), &login::PersonVars::none())
            .unwrap()
            .is_empty()
    );
    assert!(!home.join(".grok/sessions").exists());
}

#[test]
fn rt07_links_and_ownership_are_refused() {
    let fixture = LoginFixture::new();
    let home = &fixture.0;
    std::fs::create_dir(home.join("target")).unwrap();
    std::os::unix::fs::symlink(home.join("target"), home.join(".codex")).unwrap();
    std::os::unix::fs::symlink(home.join("target"), home.join(".config")).unwrap();
    // wefton's own Muse folder lives below `.local`.
    std::os::unix::fs::symlink(home.join("target"), home.join(".local")).unwrap();
    // Binds nothing, but the seed still refuses a holder
    // behind a link, and reads nothing through it.
    for runtime in ["openai.codex", "meta.muse"] {
        assert!(
            login::binds(runtime, home, login::uid(), &login::PersonVars::none())
                .unwrap()
                .is_empty(),
            "{runtime}"
        );
    }
    let data = home.join("data");
    let logins = data.join("logins");
    std::fs::create_dir_all(&logins).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    let state = home.join("state");
    std::fs::create_dir(&state).unwrap();
    for runtime in ["openai.codex", "meta.muse"] {
        // Linked folders on the way: the seed refuses, never reads.
        std::os::unix::fs::symlink(home.join("target"), logins.join(runtime)).unwrap();
        let refused = crate::login_holder::seed_for_turn(
            home,
            std::path::Path::new("state"),
            &data,
            runtime,
            "test-agent",
        );
        assert!(refused.is_err(), "{runtime}: {refused:?}");
    }
    std::fs::remove_file(logins.join("meta.muse")).unwrap();
    std::fs::create_dir_all(logins.join("xai.grok")).unwrap();
    std::fs::set_permissions(
        logins.join("xai.grok"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::os::unix::fs::symlink(home.join("target"), home.join(".grok-auth-link")).unwrap();
    std::os::unix::fs::symlink(
        home.join(".grok-auth-link"),
        logins.join("xai.grok/auth.json"),
    )
    .unwrap();
    // The seed refuses a linked sign-in file with BAD_RIGHTS.
    assert!(matches!(
        crate::login_holder::seed_for_turn(
            home,
            std::path::Path::new("state"),
            &data,
            "xai.grok",
            "test-agent",
        ),
        Err(reason) if reason.starts_with(crate::login_holder::BAD_RIGHTS)
    ));
}

#[test]
fn rt07_real_iso_seat_refresh_never_reaches_the_host() {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => {}
        Ok(output)
            if super::tests::namespace_unavailable(&String::from_utf8_lossy(&output.stderr))
                && !required =>
        {
            eprintln!("SKIP REAL-ISO: bwrap namespaces unavailable");
            return;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && !required => {
            eprintln!("SKIP REAL-ISO: bwrap unavailable");
            return;
        }
        result => panic!("REAL-ISO bubblewrap probe failed: {result:?}"),
    }
    // The seat holds only a private copy; a refresh inside
    // (by replace, as the programs do) stays in the seat, and the
    // holder's folder is not even visible.
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let codex = home.join(".codex");
    let grok = home.join(".grok");
    let state = fixture.0.join("state");
    let workspace = fixture.0.join("work");
    for directory in [&codex, &grok, &state, &workspace] {
        std::fs::create_dir_all(directory).unwrap();
    }
    let data = fixture.0.join("data");
    let logins = data.join("logins");
    let codex_holder = logins.join("openai.codex");
    std::fs::create_dir_all(&codex_holder).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&codex_holder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let holder_auth = codex_holder.join("auth.json");
    std::fs::write(&holder_auth, "{\"tokens\":{\"refresh_token\":\"rt-1\"}}").unwrap();
    std::fs::set_permissions(&holder_auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    let auth = codex.join("auth.json");
    std::fs::write(&auth, "{\"tokens\":{\"refresh_token\":\"person-1\"}}").unwrap();
    std::fs::write(grok.join("auth.json"), "other").unwrap();
    let login = crate::login_holder::seed_for_turn(
        &fixture.0,
        Path::new("state"),
        &data,
        "openai.codex",
        "seat-1",
    )
    .unwrap()
    .unwrap();
    let mut masks = Vec::from([&codex, &grok].map(|path| MountPlan {
        source: String::new(),
        target: format!("/host{}", path.display()),
        access: MountAccess::MaskDirectory,
        alias: None,
    }));
    masks.push(fixture.1.shown());
    let state_bind = wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: state.to_string_lossy().into_owned(),
        source: state.clone(),
        destination: state.clone(),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
    };
    let start = || {
        let mut plan = scoped_mounts(
            &workspace,
            Some(HostView::new(&masks, None, &std::env::temp_dir())),
            Path::new("/bin/true"),
            false,
            &[&state_bind],
            Path::new("/work"),
        )
        .unwrap();
        seal_outer_mounts(&mut plan);
        Command::new("bwrap")
            .args(plan)
            .args([
                "--clearenv", "--setenv", "PATH", "/usr/bin:/bin", "--",
                "/bin/sh", "-eu", "-c",
                &fixture.1.script("test ! -e \"$1/.codex/auth.json\"; test ! -e \"/host$1/.codex/auth.json\"; printf refreshed > \"$2/new\"; mv \"$2/new\" \"$2/auth.json\""),
                "sh",
            ])
            .arg(&home)
            .arg(&state)
            .output()
            .unwrap()
    };
    let output = wefton_testkit::started(wefton_testkit::output_streams, start());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&holder_auth).unwrap(),
        "{\"tokens\":{\"refresh_token\":\"rt-1\"}}",
        "the holder is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(&auth).unwrap(),
        "{\"tokens\":{\"refresh_token\":\"person-1\"}}",
        "the person file is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(state.join("auth.json")).unwrap(),
        "refreshed",
        "the seat's refresh stays in the seat"
    );
    let _ = login.collect();
    assert_eq!(std::fs::read_dir(workspace).unwrap().count(), 0);
}

#[test]
fn d04_r1_agy_login_mount_survives_catalogue_parent() {
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};

    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let workspace = fixture.0.join("work");
    let data = fixture.0.join("data");
    let login = data.join("logins/google.agy");
    for path in [&workspace, &data, &login] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::set_permissions(data.join("logins"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&login, std::fs::Permissions::from_mode(0o700)).unwrap();
    let token0 = login.join(login::AGY_TOKENS[0]);
    std::fs::write(&token0, b"fixture").unwrap();
    std::fs::set_permissions(&token0, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    std::fs::write(home.join(".gemini/other"), b"fixture").unwrap();
    let binds = login::declared_binds_for_data("google.agy", &data, &home, login::uid()).unwrap();
    let binds = binds.iter().collect::<Vec<_>>();
    let start = || {
        let masks =
            crate::host_inventory::catalogue_masks(&[home.to_str().unwrap().into()], &data, &[])
                .unwrap()
                .into_iter()
                .map(|mask| MountPlan {
                    source: String::new(),
                    target: format!("/host{}", mask.path.display()),
                    access: if mask.directory {
                        MountAccess::MaskDirectory
                    } else {
                        MountAccess::MaskFile
                    },
                    alias: None,
                })
                .chain([fixture.1.shown()])
                .collect::<Vec<_>>();
        let mut argv = scoped_mounts(
            &workspace,
            Some(HostView::new(&masks, None, &std::env::temp_dir())),
            Path::new("/usr/bin/true"),
            false,
            &binds,
            Path::new("/work"),
        )
        .unwrap();
        argv.extend([
            "--",
            "/bin/sh",
            "-ec",
            &fixture.1.script("test -r \"$1/antigravity-cli/antigravity-oauth-token-unified\" && test ! -e \"$1/other\" && test ! -e \"/host$1/antigravity-cli/antigravity-oauth-token-unified\""),
            "sh",
            home.join(".gemini").to_str().unwrap(),
        ].map(str::to_owned));
        run_bounded(BoundedSpec {
            program: "/usr/bin/bwrap".into(),
            args: argv,
            env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
            cwd: workspace.clone(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(10),
            cleanup: Duration::from_secs(5),
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        })
    };
    let outcome = wefton_testkit::started(
        |out: &wefton_process::bounded::BoundedOutcome| (&out.stdout, &out.stderr),
        start(),
    );
    assert_eq!(outcome.exit_code(), Some(0), "{outcome:?}");
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
}

#[test]
fn community_login_binds_only_the_private_store() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let data = fixture.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let text = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo-login","env":{}},"windows":{"mode":"in_place","dir":"~/.demo-login","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
    let manifest = wefton_transports::acp_manifest::parse_manifest(
        text,
        wefton_transports::acp_manifest::ManifestSource::DataDir,
    )
    .unwrap();
    // Without the manifest the static table knows nothing of this runtime.
    assert!(
        login::binds(
            "unverified.demo",
            &home,
            login::uid(),
            &login::PersonVars::none()
        )
        .unwrap()
        .is_empty()
    );
    for rel in [
        ".local/bin",
        ".config/autostart",
        ".config/systemd/user",
        ".claude",
    ] {
        std::fs::create_dir_all(home.join(rel)).unwrap();
        let mut m = manifest.clone();
        m.login.linux_dir = Some(format!("~/{rel}"));
        assert!(
            login::binds_for_manifest(
                &m.id,
                &home,
                login::uid(),
                Some(&m),
                None,
                &login::PersonVars::none()
            )
            .is_err()
        );
        let store = wefton_host_state::community_store::ensure(&data, &m.id).unwrap();
        let binds = login::binds_for_manifest(
            &m.id,
            &home,
            login::uid(),
            Some(&m),
            Some(&data),
            &login::PersonVars::none(),
        )
        .unwrap();
        assert_eq!(binds.len(), 2);
        assert!(
            binds
                .iter()
                .all(|bind| bind.source == store && login::is_bind(bind))
        );
        assert_eq!(binds[0].destination, Path::new("/auth"));
        assert_eq!(
            binds[1].destination,
            Path::new("/var/lib/wefton-state").join(rel)
        );
    }
}

#[test]
fn agy_seat_copies_survive_the_host_login_mask() {
    // Replaces the read-only guest login bind with copies in
    // agent state: the holder folder is masked, and the copies (under
    // the state bind, off the home) are readable all the same.
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let workspace = fixture.0.join("work");
    let source = home.join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(source.join(login::AGY_TOKENS[0]), b"fixture").unwrap();
    let mask = MountPlan {
        source: String::new(),
        target: format!("/host{}", source.display()),
        access: MountAccess::MaskDirectory,
        alias: None,
    };
    // As in production, the masked folder sits below a shown host entry.
    let shown = MountPlan {
        source: home.to_string_lossy().into_owned(),
        target: format!("/host{}", home.display()),
        access: MountAccess::ReadOnly,
        alias: None,
    };
    let state = fixture.0.join("state");
    let state_bind = wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: state.to_string_lossy().into_owned(),
        source: state.clone(),
        destination: state.clone(),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
    };
    let argv = scoped_mounts(
        &workspace,
        Some(HostView::new(&[shown, mask], None, &std::env::temp_dir())),
        Path::new("/bin/true"),
        false,
        &[&state_bind],
        Path::new("/work"),
    )
    .unwrap();
    // The mask covers the holder folder in the host view, the state
    // bind stands beside it, and no tmpfs covers the copies' folder.
    let host_target = format!("/host{}", source.display());
    assert!(
        argv.windows(2)
            .any(|args| args[0] == "--tmpfs" && args[1] == host_target),
        "{argv:?}"
    );
    for copy in login::copy_guest_paths("google.agy") {
        assert!(
            !argv
                .windows(2)
                .any(|args| args[0] == "--tmpfs" && Path::new(&args[1]) == state.join(&copy)),
            "{copy:?}: {argv:?}"
        );
    }
}

#[test]
fn real_iso_prepared_payload_shared_read_only() {
    use crate::runtime_prepared::{PrepareOutcome, ensure_prepared};

    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => {}
        Ok(output)
            if super::tests::namespace_unavailable(&String::from_utf8_lossy(&output.stderr))
                && !required =>
        {
            eprintln!("SKIP REAL-ISO: bwrap namespaces unavailable");
            return;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !required => {
            eprintln!("SKIP REAL-ISO: bwrap unavailable");
            return;
        }
        result => panic!("REAL-ISO bubblewrap probe failed: {result:?}"),
    }
    // The preparation runs its trigger in a user scope: without one
    // there is no sandbox to unpack in.
    if crate::bwrap_launch::Scope::detect(
        crate::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(5),
    )
    .is_err()
    {
        if required {
            panic!("REAL-ISO user scope unavailable");
        }
        eprintln!("SKIP REAL-ISO: no systemd user scope for the prepare sandbox");
        return;
    }
    let fixture = LoginFixture::new();
    let data = fixture.0.join("data");
    let binary = fixture.0.join("fake-copilot");
    std::fs::write(
        &binary,
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then\n\
         mkdir -p \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9\"\n\
         echo complete > \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9/.extraction-complete\"\n\
         head -c 65536 /dev/zero > \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9/blob.bin\"\n\
         echo \"GitHub Copilot CLI 9.9.9.\"\n\
         fi\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Three agents prepare the same version: one payload on disk.
    let mut sources = Vec::new();
    for _ in 0..3 {
        match ensure_prepared(
            &data,
            "github.copilot",
            "9.9.9",
            "exe-1",
            &binary,
            std::path::Path::new("/usr/bin/bwrap"),
        )
        .unwrap()
        {
            PrepareOutcome::Ready(prepared) => sources.push(prepared.source),
            other => panic!("expected Ready, got {other:?}"),
        }
    }
    assert_eq!(sources[0], sources[1]);
    assert_eq!(sources[0], sources[2]);
    let payload = &sources[0];
    let mut blobs = 0u32;
    let mut stack = vec![payload.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.is_symlink() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some("blob.bin") {
                blobs += 1;
            }
        }
    }
    assert_eq!(blobs, 1, "one copy of the payload on disk");
    // The guest sees the payload read-only over its own cache path: a
    // write fails and nothing leaks back into the store.
    let state = fixture.0.join("state");
    std::fs::create_dir_all(state.join(".cache/copilot/pkg")).unwrap();
    let mut command = Command::new("bwrap");
    command
        .arg("--unshare-all")
        .arg("--die-with-parent")
        .arg("--tmpfs")
        .arg("/");
    for dir in ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/etc"] {
        match std::fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                command
                    .arg("--symlink")
                    .arg(std::fs::read_link(dir).unwrap())
                    .arg(dir);
            }
            Ok(_) => {
                command.arg("--ro-bind").arg(dir).arg(dir);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("sandbox system bind: {error}"),
        }
    }
    let output = command
        .arg("--proc")
        .arg("/proc")
        .arg("--dev")
        .arg("/dev")
        .arg("--tmpfs")
        .arg("/tmp")
        .arg("--bind")
        .arg(&state)
        .arg("/state")
        .arg("--ro-bind")
        .arg(payload)
        .arg("/state/.cache/copilot/pkg")
        .arg("--chdir")
        .arg("/state")
        .arg("--setenv")
        .arg("HOME")
        .arg("/state")
        .arg("--setenv")
        .arg("PATH")
        .arg("/usr/bin:/bin")
        .arg("--")
        .arg("/bin/sh")
        .arg("-eu")
        .arg("-c")
        .arg("test \"$(cat \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9/.extraction-complete\")\" = complete; if printf evil >> \"$HOME/.cache/copilot/pkg/evil\" 2>/dev/null; then exit 7; fi; test ! -e \"$HOME/.cache/copilot/pkg/evil\"")
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!payload.join("evil").exists());
}

#[test]
fn only_the_declared_bind_of_a_runtime_is_admitted() {
    let home = Path::new("/home/user");
    let state = Path::new("/var/lib/wefton-state");
    let bind = |source: &str, destination: &str, access| {
        wefton_execution_ports::linux_launch_inputs::LinuxBind {
            source_identity: source.into(),
            source: source.into(),
            destination: destination.into(),
            access,
        }
    };
    let read_only = || wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly;
    // Declares no live login bind for any of the five: every
    // such bind is refused, read-only or not, whatever its shape.
    for runtime in [
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "github.copilot",
        "google.agy",
    ] {
        for (source, destination) in [
            (
                "/home/user/.codex/auth.json",
                "/var/lib/wefton-state/auth.json",
            ),
            (
                "/home/user/.local/share/wefton/sign-ins/meta.muse/muse",
                "/home/user/.local/share/wefton/sign-ins/meta.muse/muse",
            ),
            ("/home/user/.grok/auth.json", "/home/user/.grok/auth.json"),
        ] {
            let refused = bind(source, destination, read_only());
            assert!(
                !login::is_declared_for_data(&refused, runtime, home, state),
                "{runtime} {source}"
            );
        }
    }
}

/// wefton's own Meta sign-in resolves below the person's XDG data
/// folder, not the home-joined default; nothing is ever bound.
#[test]
fn xdg_muse_binds_follow_config_and_data_home() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let config = fixture.0.join("config");
    let data = fixture.0.join("share");
    std::fs::create_dir_all(home.join(".config")).unwrap();
    std::fs::create_dir_all(config.join("muse")).unwrap();
    std::fs::write(config.join("muse/auth.json"), "fixture").unwrap();
    std::fs::create_dir_all(data.join("wefton/sign-ins/meta.muse/muse")).unwrap();
    std::fs::write(
        data.join("wefton/sign-ins/meta.muse/muse/auth.json"),
        "fixture",
    )
    .unwrap();
    std::fs::create_dir_all(data.join("muse/model-catalog")).unwrap();
    let _vars = person_vars([
        ("XDG_CONFIG_HOME", config.as_path()),
        ("XDG_DATA_HOME", data.as_path()),
    ]);
    // Nothing is bound from an empty store.
    let wefton_data = fixture.0.join("wefton-data");
    let binds = login::declared_binds_for_data(
        "meta.muse",
        &wefton_data,
        Path::new("/var/lib/wefton-state"),
        login::uid(),
    )
    .unwrap();
    assert!(binds.is_empty());
    // Person's config folder is never used as wefton's store.
    assert!(
        wefton_execution_ports::person_login::wefton_login_dir("meta.muse", &wefton_data)
            .unwrap()
            .starts_with(wefton_data.join("logins/meta.muse"))
    );
}

/// Exactly one place is right: where the XDG folders are set, the
/// home-joined defaults do not bind, even when they hold a sign-in.
#[test]
fn muse_binds_come_from_exactly_one_place() {
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let wefton_data = fixture.0.join("wefton-data");
    std::fs::create_dir_all(home.join(".config/muse")).unwrap();
    std::fs::write(home.join(".config/muse/auth.json"), "fixture").unwrap();
    let binds = login::declared_binds_for_data(
        "meta.muse",
        &wefton_data,
        Path::new("/var/lib/wefton-state"),
        login::uid(),
    )
    .unwrap();
    assert!(
        binds.is_empty(),
        "the home default must not bind: {} binds",
        binds.len()
    );
}

/// The guest never names a host folder: the seat reads its own home.
#[test]
fn xdg_muse_environment_names_the_host_folders() {
    let home = Path::new("/home/tester");
    let vars = person_vars([
        ("XDG_CONFIG_HOME", Path::new("/xdg/config")),
        ("XDG_DATA_HOME", Path::new("/xdg/share")),
    ]);
    // No override (the runner points the seat at its own
    // home); wefton's own folder is never named to a seat.
    let env = login::environment_with_xdg("meta.muse", home, &vars);
    assert_eq!(env, login::environment("meta.muse", home));
    assert!(
        !env.values().any(|value| value.contains("wefton/sign-ins")),
        "the holder is never named: {env:?}"
    );
    // Runtimes without XDG logins keep their historical overlay.
    assert_eq!(
        login::environment_with_xdg("openai.codex", home, &vars),
        login::environment("openai.codex", home)
    );
}

/// Unset folders behave exactly as before.
#[test]
fn xdg_unset_behaves_as_before() {
    let home = Path::new("/home/tester");
    let none = login::PersonVars::none();
    // No override; the seat reads its own home.
    let env = login::environment_with_xdg("meta.muse", home, &none);
    assert_eq!(env, login::environment("meta.muse", home));
    let wefton_data = Path::new("/data/wefton");
    assert_eq!(
        login::login_targets("meta.muse", home, &none, wefton_data),
        vec![
            home.join(".config/muse"),
            home.join(".config/muse/auth.json"),
            home.join(".local/share/muse"),
            home.join(".local/share/muse/model-catalog"),
            wefton_data.join("logins/meta.muse"),
            wefton_data.join("logins/meta.muse/muse/auth.json"),
            wefton_data.join("logins/meta.muse/muse/model-catalog"),
        ]
    );
    // With no variables nothing is bound either (copies).
    let fixture = LoginFixture::new();
    let home = fixture.0.join("home");
    let fixture_data = fixture.0.join("wefton-data");
    std::fs::create_dir_all(home.join(".config/muse")).unwrap();
    std::fs::write(home.join(".config/muse/auth.json"), "fixture").unwrap();
    std::fs::create_dir_all(home.join(".local/share/muse/model-catalog")).unwrap();
    let state = Path::new("/var/lib/wefton-state");
    let binds =
        login::declared_binds_for_data("meta.muse", &fixture_data, state, login::uid()).unwrap();
    assert!(binds.is_empty());
}

/// Relative or empty folder names are ignored, not joined.
#[test]
fn xdg_relative_values_are_ignored() {
    let vars = login::PersonVars::from_map(
        &[
            ("XDG_CONFIG_HOME".to_string(), "relative/config".to_string()),
            ("XDG_DATA_HOME".to_string(), String::new()),
        ]
        .into_iter()
        .collect(),
    );
    assert!(vars.config_home.is_none() && vars.data_home.is_none());
    let home = Path::new("/home/tester");
    // Ignored names fall back to the home defaults (round 4: the
    // seat's own home, never the holder).
    let env = login::environment_with_xdg("meta.muse", home, &vars);
    assert_eq!(env, login::environment("meta.muse", home));
}

/// The work-overlap check sees exactly the one login place: the XDG
/// folders when set, else the home-joined defaults.
#[test]
fn xdg_login_targets_cover_config_and_data() {
    let home = Path::new("/home/tester");
    let vars = person_vars([
        ("XDG_CONFIG_HOME", Path::new("/xdg/config")),
        ("XDG_DATA_HOME", Path::new("/xdg/share")),
    ]);
    let wefton_data = Path::new("/data/wefton");
    let targets = login::login_targets("meta.muse", home, &vars, wefton_data);
    assert!(
        targets.contains(&PathBuf::from("/xdg/config/muse/auth.json")),
        "{targets:?}"
    );
    assert!(
        targets.contains(&PathBuf::from("/xdg/share/muse/model-catalog")),
        "{targets:?}"
    );
    assert!(
        targets.contains(&wefton_data.join("logins/meta.muse")),
        "{targets:?}"
    );
    assert!(
        !targets.iter().any(|target| target.starts_with(home)),
        "{targets:?}"
    );
    let targets = login::login_targets("meta.muse", home, &login::PersonVars::none(), wefton_data);
    assert!(
        targets.contains(&home.join(".config/muse/auth.json")),
        "{targets:?}"
    );
    assert!(
        targets.contains(&wefton_data.join("logins/meta.muse/muse/auth.json")),
        "{targets:?}"
    );
}

/// A holder-shaped bind is admitted under no folders at all.
#[test]
fn xdg_declared_bind_needs_the_same_xdg() {
    let fixture = LoginFixture::new();
    let wefton_data = fixture.0.join("wefton-data");
    let state = Path::new("/var/lib/wefton-state");
    let folder = fixture.0.join("share/wefton/sign-ins/meta.muse/muse");
    let bind = wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: folder.to_string_lossy().into_owned(),
        source: folder.clone(),
        destination: folder,
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
    };
    assert!(!login::is_declared_for_data(
        &bind,
        "meta.muse",
        &wefton_data,
        state
    ));
}

fn person_vars<const N: usize>(pairs: [(&str, &Path); N]) -> login::PersonVars {
    login::PersonVars::from_map(
        &pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string_lossy().into_owned()))
            .collect(),
    )
}

/// Every login consumer in this crate asks the one sign-in function: for
/// each runtime and each environment, the declaration, the targets, the
/// guest overlay, the candidates and the masks resolve exactly what it
/// says, with made-up homes. A consumer with its own table turns red.
/// The one exception is Meta's sign-in folder itself: the holder and
/// the presence use wefton's own folder, never the person's.
#[test]
fn every_consumer_asks_the_one_sign_in_function() {
    use wefton_execution_ports::person_login::person_sign_ins;
    let home = Path::new("/made/up/home");
    let envs: Vec<(&str, login::PersonVars)> = vec![
        ("defaults", login::PersonVars::none()),
        (
            "xdg",
            person_vars([
                ("XDG_CONFIG_HOME", Path::new("/made/up/cfg")),
                ("XDG_DATA_HOME", Path::new("/made/up/data")),
            ]),
        ),
        (
            "vendor",
            person_vars([
                ("CODEX_HOME", Path::new("/made/up/codex")),
                ("GROK_HOME", Path::new("/made/up/grok")),
                ("COPILOT_HOME", Path::new("/made/up/copilot")),
                ("GEMINI_HOME", Path::new("/made/up/agy")),
                ("CURSOR_CONFIG_DIR", Path::new("/made/up/cursor")),
            ]),
        ),
    ];
    let runtimes = login::RUNTIMES
        .iter()
        .copied()
        .chain(std::iter::once("cursor.cursor"));
    for runtime in runtimes {
        for (env_name, vars) in &envs {
            let places = person_sign_ins(runtime, home, vars);
            let files: Vec<PathBuf> = places
                .iter()
                .flat_map(|place| place.files.iter().map(|file| file.path.clone()))
                .collect();
            let folders: Vec<PathBuf> = places.iter().map(|place| place.folder.clone()).collect();
            let tag = format!("{runtime} {env_name}");
            // The declaration names no live bind for the
            // seat-copy vendors (Codex, Muse); Grok, agy and Copilot
            // declare exactly the person's files, as on main.
            let declared = login::declared_for_data(runtime, home);
            let sources: Vec<PathBuf> = declared
                .iter()
                .map(|entry| home.join(&entry.relative))
                .collect();
            if crate::login_holder::uses_seat_copies(runtime) {
                assert!(sources.is_empty(), "{tag}: {sources:?}");
            } else if runtime == "google.agy" {
                assert_eq!(sources.len(), 2, "{tag}: {sources:?}");
            }
            // The targets name folders and files alike.
            let targets = login::login_targets(runtime, home, vars, home);
            for folder in &folders {
                assert!(targets.contains(folder), "{tag}: {targets:?}");
            }
            for file in &files {
                assert!(targets.contains(file), "{tag}: {targets:?}");
            }
            // The guest overlay names no host folder at all: the seat
            // reads its own home.
            {
                let env = login::environment_with_xdg(runtime, home, vars);
                assert_eq!(env, login::environment(runtime, home), "{tag}");
            }
            // The candidates name wefton's own files under `<data>/logins/<vendor>/`.
            let candidates = login::login_candidates(runtime, home);
            let candidate_paths: Vec<PathBuf> = candidates
                .iter()
                .map(|(dir, name)| dir.join(name))
                .collect();
            assert_eq!(
                candidate_paths,
                wefton_execution_ports::person_login::wefton_login_files(runtime, home),
                "{tag}"
            );
            // The masks cover the person's folders (wefton's `<data>/logins/`
            // is already in the host red list).
            assert_eq!(login::mask_paths_for(runtime, home, vars), folders, "{tag}");
            // A crafted bind from nowhere is never a login bind.
            let _ = &declared;
            let crafted = wefton_execution_ports::linux_launch_inputs::LinuxBind {
                source_identity: "/evil/muse/auth.json".into(),
                source: "/evil/muse/auth.json".into(),
                destination: "/evil/muse/auth.json".into(),
                access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
            };
            assert!(!login::is_bind(&crafted), "{tag}");
        }
    }
}

#[test]
fn runtimes_without_a_login_take_no_host_login() {
    assert!(!login::runtime_takes_host_login("pi.pi"));
    for runtime in [
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "github.copilot",
        "google.agy",
        "unverified.demo",
    ] {
        assert!(login::runtime_takes_host_login(runtime), "{runtime}");
    }
}
