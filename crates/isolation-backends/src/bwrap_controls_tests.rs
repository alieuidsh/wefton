use super::*;

// This binary drives real systemd scopes through the supervisor in-process,
// so it opts into the scope holder at startup: without enter() the holder
// never injects, and an OOM that empties the scope leaves no proof behind
// (its cgroup is gone before the parent reads the counter). Defined here in
// the final crate: the linker drops the same static from an rlib.
#[cfg(target_os = "linux")]
#[used]
#[allow(unsafe_code)]
#[unsafe(link_section = ".init_array")]
static SCOPE_HOLDER_TEST_ENTRY: extern "C" fn() = {
    extern "C" fn start() {
        wefton_process::scope_holder::enter();
    }
    start
};

#[test]
fn sampler_kill_prefix_matches_launcher_scope_prefix() {
    assert_eq!(
        super::scope::UNIT_PREFIX,
        wefton_process::space_observe::SCOPE_UNIT_PREFIX,
        "the sampler may only kill scopes this launcher named"
    );
}

#[test]
fn scope_detection_is_bounded_by_the_launch_timeout() {
    use std::time::Duration;
    let cap = Duration::from_secs(30);
    assert_eq!(
        super::owned_controls::launch_detect_budget(Duration::from_secs(6 * 3600), cap),
        Duration::from_secs(30)
    );
    assert_eq!(
        super::owned_controls::launch_detect_budget(Duration::from_secs(5), cap),
        Duration::from_secs(5)
    );
    assert_eq!(
        ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .detect_budget(),
        cap,
        "default cap matches the resolved launch timeout (pinned cross-layer in space_limits_acceptance)"
    );
}

#[test]
fn sealed_turn_network_controls_resolve_host_resolver_symlinks() {
    let workspace = crate::test_scratch::Scratch::new("resolver-controls").unwrap();
    let helper = Path::new("/bin/true");
    let mut mounts = scoped_mounts(
        workspace.as_ref(),
        None,
        helper,
        false,
        &[],
        workspace.as_ref(),
    )
    .unwrap();
    seal_outer_mounts(&mut mounts);
    let mut options = mounts;
    crate::linux_exec::push_controls(
        &mut options,
        &[],
        &wefton_execution_ports::linux_launch_inputs::LinuxNetworkControl::Full,
        &[],
    )
    .unwrap();
    let mut argv = options;
    argv.push("--".into());
    argv.extend(
        [
            "/bin/sh",
            "-ec",
            "test -r /etc/resolv.conf; getent hosts localhost",
        ]
        .map(str::to_owned),
    );
    let output = Command::new("/usr/bin/bwrap")
        .args(argv)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn direct_launch_passes_filter_to_bubblewrap() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf '%s\\n' \"$@\" >&2; exit 1", "bwrap"]);
    let filter = SealedFilter::create().unwrap();
    let Err(error) = spawn_with_mounts(
        &crate::launch_table::Launch::browser(),
        command,
        Vec::new(),
        &[],
        false,
        Path::new("/bin/true"),
        ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        &filter,
    ) else {
        panic!("fixture must report the bubblewrap argv");
    };
    if super::tests::scope_unavailable(&error) {
        eprintln!("SKIP direct launch: {error}");
        return;
    }
    let text = error.to_string();
    let lines: Vec<_> = text.lines().collect();
    assert!(
        lines.windows(2).any(|pair| {
            pair[0].ends_with("--seccomp") && pair[1].parse::<u32>().is_ok_and(|fd| fd >= 3)
        }),
        "bubblewrap did not receive --seccomp <fd>: {text}"
    );
}

/// The launch list still has the last word when limits are given.
#[test]
fn a_start_with_limits_is_refused_for_a_bind_off_the_list() {
    let limits = ScopeLimits::from_policy("768m", 91, 1.25).unwrap();
    let scope = Scope::with_detection(limits, "/run/user/1000".into(), |_, _| {
        Ok(scope::Probe::Ready)
    })
    .unwrap()
    .with_test_program("/bin/false".into());
    let filter = SealedFilter::create().unwrap();
    let Err(error) = spawn_with_scope(
        &crate::launch_table::Launch::browser(),
        Command::new("/usr/bin/bwrap"),
        vec![
            "--ro-bind".into(),
            "/tmp".into(),
            "/run/wefton-worker".into(),
        ],
        &[],
        false,
        Path::new("/bin/true"),
        &scope,
        &filter,
        Instant::now() + Duration::from_secs(60),
    ) else {
        panic!("a bind off the list must not start");
    };
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error}"
    );
}

#[test]
fn user_scope_wraps_only_when_limits_are_available() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = crate::test_scratch::Scratch::new("d06-scope-command").unwrap();
    let bwrap = fixture.join("bwrap");
    let systemd_run = fixture.join("systemd-run");
    for path in [&bwrap, &systemd_run] {
        std::fs::write(
            path,
            "#!/bin/sh\nprintf '%s\\n' \"$0\" \"$@\" >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let limits = ScopeLimits::from_policy("768m", 91, 1.25).unwrap();
    let detection = Scope::with_detection(limits.clone(), "/run/user/1000".into(), |dir, args| {
        assert_eq!(dir, "/run/user/1000");
        assert_eq!(args.last().unwrap(), "/bin/true");
        Ok(scope::Probe::Unavailable)
    });
    let Err(error) = detection else {
        panic!("an unavailable scope must fail closed before any launch");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    let text = error.to_string();
    assert!(text.contains("sandbox_user_scope_unavailable"), "{text}");
    assert!(
        text.contains("systemd user scope or delegated cgroup controllers unavailable"),
        "{text}"
    );
    assert!(
        text.contains("systemd 使用者範圍或委派的 cgroup 控制器無法使用"),
        "{text}"
    );
    for legacy in [false, true] {
        let scope = Scope::with_detection(limits.clone(), "/run/user/1000".into(), |dir, args| {
            assert_eq!(dir, "/run/user/1000");
            assert_eq!(args.last().unwrap(), "/bin/true");
            Ok(
                if legacy && args.iter().any(|arg| arg == "--expand-environment=no") {
                    scope::Probe::Legacy
                } else {
                    scope::Probe::Ready
                },
            )
        })
        .unwrap();
        let scope = scope.with_test_program(systemd_run.clone());
        let mut command = Command::new(&bwrap);
        command
            .arg("$literal")
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        let filter = SealedFilter::create().unwrap();
        let Err(error) = spawn_with_scope(
            &crate::launch_table::Launch::browser(),
            command,
            Vec::new(),
            &[],
            false,
            Path::new("/bin/true"),
            &scope,
            &filter,
            Instant::now() + Duration::from_secs(60),
        ) else {
            panic!("fixture must report the production launch argv");
        };
        let text = error.to_string();
        let mut lines = text.trim_start_matches("bubblewrap setup failed: ").lines();
        let program = lines.next().unwrap();
        let args: Vec<_> = lines.collect();
        assert_eq!(program, systemd_run.to_str().unwrap(), "{text}");
        let bwrap_index = args
            .iter()
            .position(|arg| *arg == bwrap.to_str().unwrap())
            .unwrap();
        let prefix = &args[..bwrap_index];
        assert!(prefix.starts_with(&["--user", "--scope"]));
        assert!(
            prefix.contains(&"--collect"),
            "finished scopes must be garbage-collected: {prefix:?}"
        );
        assert_eq!(prefix.contains(&"--expand-environment=no"), !legacy);
        for property in [
            "--property=MemoryMax=805306368",
            "--property=TasksMax=91",
            "--property=CPUQuota=125.00%",
        ] {
            assert!(prefix.contains(&property), "{prefix:?}");
        }
        assert_eq!(
            &args[bwrap_index + 1..bwrap_index + 3],
            ["$literal", "--new-session"]
        );
    }
}

#[test]
fn ancient_systemd_without_collect_still_scopes_without_collect() {
    let limits = ScopeLimits::from_policy("768m", 91, 1.25).unwrap();
    let mut attempts = Vec::new();
    let scope = Scope::with_detection(limits, "/run/user/1000".into(), |_, args| {
        let collect = args.iter().any(|arg| arg == "--collect");
        let expand = args.iter().any(|arg| arg == "--expand-environment=no");
        attempts.push((collect, expand));
        Ok(if collect {
            scope::Probe::LegacyCollect
        } else if expand {
            scope::Probe::Legacy
        } else {
            scope::Probe::Ready
        })
    })
    .unwrap();
    assert_eq!(attempts, [(true, true), (false, true), (false, false)]);
    let wrapped = scope.wrap_command(Command::new("/bin/false"));
    let argv: Vec<_> = wrapped
        .get_args()
        .map(|arg| arg.to_str().expect("scope argv is UTF-8").to_owned())
        .collect();
    assert!(
        !argv.iter().any(|arg| arg == "--collect"),
        "a systemd without --collect keeps launching uncollected: {argv:?}"
    );
    assert!(
        !argv.iter().any(|arg| arg == "--expand-environment=no"),
        "{argv:?}"
    );
    for property in [
        "--property=MemoryMax=805306368",
        "--property=TasksMax=91",
        "--property=CPUQuota=125.00%",
    ] {
        assert!(argv.iter().any(|arg| arg == property), "{argv:?}");
    }
}

#[test]
fn native_bubblewrap_denies_ptrace_and_keeps_git_shell_and_python() {
    if !Path::new("/usr/bin/bwrap").is_file() {
        eprintln!("SKIP D06 native probe: /usr/bin/bwrap missing");
        return;
    }
    let workspace = crate::test_scratch::Scratch::new("wefton-bwrap-filter-native").unwrap();
    let stage = workspace.join("probe.py");
    std::fs::write(
        &stage,
        "import ctypes, errno\nlibc = ctypes.CDLL(None, use_errno=True)\nassert libc.ptrace(0, 0, 0, 0) == -1 and ctypes.get_errno() == errno.EPERM\n",
    )
    .unwrap();
    let script = r#"cd "$1" &&
        git init -q &&
        git -c user.name=fixture -c user.email=fixture@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m fixture &&
        python3 -c 'import sys; exec(open(sys.argv[1]).read())' "$PWD/probe.py" &&
        echo filtered"#;
    let argv = [
        "/bin/sh".into(),
        "-ec".into(),
        script.into(),
        "probe".into(),
        workspace.as_ref().as_os_str().to_owned(),
    ];
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp");
    let filter = SealedFilter::create().unwrap();
    let mut child = match spawn_command(
        &crate::launch_table::Launch::browser(),
        command,
        workspace.as_ref(),
        None,
        &argv,
        &[],
        true,
        &filter,
    ) {
        Ok(child) => child,
        Err(error)
            if super::tests::namespace_unavailable(&error.to_string())
                || super::tests::scope_unavailable(&error) =>
        {
            eprintln!("SKIP D06 native probe: {error}");
            return;
        }
        Err(error) => panic!("launch native D06 probe: {error}"),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "D06 native probe timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut stdout = String::new();
    child
        .take_stdout()
        .unwrap()
        .take(4096)
        .read_to_string(&mut stdout)
        .unwrap();
    let mut stderr = String::new();
    child
        .take_stderr()
        .unwrap()
        .take(4096)
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "D06 native probe failed: {stderr}");
    assert_eq!(stdout.trim(), "filtered");
}

#[test]
fn native_bubblewrap_denies_keyctl_read_of_launcher_key() {
    use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};

    if !Path::new("/usr/bin/bwrap").is_file() {
        eprintln!("SKIP D14 native probe: /usr/bin/bwrap missing");
        return;
    }
    let workspace = crate::test_scratch::Scratch::new("d14-keyring-probe").unwrap();
    let root = workspace.as_ref();
    // Probe permission before provisioning a key, since many CI seats block keyctl.
    match api_keyring_operation(root, "test-probe", ApiKeyringOperation::Status) {
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => {
            eprintln!("SKIP D14 native probe: host keyring unavailable");
            return;
        }
        outcome => assert!(
            matches!(outcome, Ok(false)),
            "unexpected launcher keyring status"
        ),
    }

    // Exercise a service's private session even on a developer login.
    // SAFETY: KEYCTL_JOIN_SESSION_KEYRING with a null name creates an
    // anonymous session for the calling test thread. No pointers are read.
    #[allow(unsafe_code)]
    let session =
        unsafe { libc::syscall(libc::SYS_keyctl, 1usize, 0usize, 0usize, 0usize, 0usize) };
    assert!(session > 0, "could not create the fixture session");

    // Use a named key for this test so it can be unlinked with the public backend.
    let mut random = [0; 16];
    getrandom::fill(&mut random).unwrap();
    let value = wefton_foundation::sha256_hex(&random);
    assert!(
        api_keyring_operation(
            root,
            "test-probe",
            ApiKeyringOperation::Paste(value.as_bytes())
        )
        .unwrap()
    );

    struct Cleanup<'a>(&'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = api_keyring_operation(self.0, "test-probe", ApiKeyringOperation::Delete);
        }
    }
    let _cleanup = Cleanup(root);
    let identity = wefton_foundation::sha256_hex(root.as_os_str().as_encoded_bytes());
    let description = std::ffi::CString::new(format!("wefton:{identity}:test-probe")).unwrap();
    // A service session can search the user keyring without possessing it.
    // The real launcher links it to the reading thread on EACCES. Check
    // that path, then verify the exact serial handed to the sandbox below.
    let read = wefton_host_state::signin_store::read_named_api_key(root, "test-probe").unwrap();
    assert!(
        read.as_deref() == Some(value.as_bytes()),
        "fixture read failed"
    );
    let serial = read_key_serial(&description, value.as_bytes());

    let script = "import ctypes, errno, sys\nlibc = ctypes.CDLL(None, use_errno=True)\nnumber, serial = map(int, sys.argv[1:])\nassert libc.syscall(number, 11, serial, 0, 0) == -1 and ctypes.get_errno() == errno.EPERM\n";
    let argv = [
        "/usr/bin/python3".into(),
        "-c".into(),
        script.into(),
        libc::SYS_keyctl.to_string().into(),
        serial.to_string().into(),
    ];
    let mut command = Command::new("/usr/bin/bwrap");
    command.env_clear().env("PATH", "/usr/bin:/bin");
    let deadline = Instant::now() + Duration::from_secs(60);
    let filter = SealedFilter::create().unwrap();
    let mut child = match spawn_command(
        &crate::launch_table::Launch::browser(),
        command,
        root,
        None,
        &argv,
        &[],
        true,
        &filter,
    ) {
        Ok(child) => child,
        Err(error)
            if super::tests::namespace_unavailable(&error.to_string())
                || super::tests::scope_unavailable(&error) =>
        {
            eprintln!("SKIP D14 native probe: {error}");
            return;
        }
        Err(error) => panic!("D14 sandbox launch failed: {error}"),
    };
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.stop().unwrap();
            panic!("D14 sandbox keyctl probe timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "sandbox keyctl read did not return EPERM");
    assert!(!api_keyring_operation(root, "test-probe", ApiKeyringOperation::Delete).unwrap());
}

#[allow(unsafe_code)]
fn read_key_serial(description: &std::ffi::CStr, expected: &[u8]) -> libc::c_long {
    // SAFETY: The names are live C strings. SEARCH does not write memory.
    let serial = unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            10usize,
            -4isize,
            c"user".as_ptr(),
            description.as_ptr(),
            0usize,
        )
    };
    assert!(serial > 0, "launcher could not locate the fixture key");
    let mut bytes = [0u8; 64];
    // SAFETY: bytes is live and writable for the indicated length.
    let size = unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            11usize,
            serial,
            bytes.as_mut_ptr(),
            bytes.len(),
            0usize,
        )
    };
    assert_eq!(size, expected.len() as libc::c_long);
    assert!(
        bytes == expected,
        "launcher did not read back the stored fixture key"
    );
    serial
}

#[test]
fn worker_memory_six_g_survives_three_g_allocation_math() {
    let six_g = ScopeLimits::from_policy("6g", 256, 2.0).unwrap();
    let two_g = ScopeLimits::from_policy("2g", 256, 2.0).unwrap();
    assert_eq!(six_g.memory_bytes(), 6 * 1024 * 1024 * 1024);
    assert_eq!(
        ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .memory_bytes(),
        6 * 1024 * 1024 * 1024
    );
    let three_g = 3 * 1024 * 1024 * 1024u64;
    assert!(three_g < six_g.memory_bytes());
    assert!(three_g > two_g.memory_bytes());
    let args = six_g.args("wefton-bwrap-test");
    assert!(
        args.iter()
            .any(|arg| arg == "--property=MemoryMax=6442450944"),
        "{args:?}"
    );
    assert!(
        args.iter().any(|arg| arg == "--unit=wefton-bwrap-test"),
        "the scope launch must name its unit: {args:?}"
    );
}

#[test]
fn oom_kill_detected_from_memory_events() {
    assert!(super::memory_events_oom_killed(
        "low 0\nhigh 0\nmax 12\noom 0\noom_kill 3\n"
    ));
    assert!(!super::memory_events_oom_killed(
        "low 0\nhigh 0\nmax 12\noom 0\noom_kill 0\n"
    ));
}

/// The word count is taken after everything is written out —
/// the mounts, the filter words, the program, and the `--args` expansion a
/// secret channel carries. Past 8,900 words the launch is refused with its
/// own sentence, naming the folder, in both languages.
#[test]
fn prepare_counts_words_after_everything_is_written_out() {
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};

    let request = || ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        argv: ["--".to_owned(), "/bin/true".to_owned()].into(),
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let limits = || ScopeLimits::from_policy("6g", 256, 2.0).unwrap();
    let filter = SealedFilter::create().unwrap();
    let reason = |error: &wefton_foundation::core_error::WeftonError| {
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "sandbox_too_much_to_hide".into()
            )),
            "{error:?}"
        );
    };
    // Covers past the limit: the sentence names the folder, both languages.
    let mut mounts = Vec::new();
    for index in 0..4500 {
        mounts.extend(["--tmpfs".to_owned(), format!("/host/opt/big/{index}")]);
    }
    let Err(error) = crate::bwrap_launch::PreparedBwrap::prepare(
        &crate::launch_table::Launch::browser(),
        request(),
        &mounts,
        limits(),
        0,
        &filter,
    ) else {
        panic!("9,000 cover words refuse the launch");
    };
    reason(&error);
    assert!(
        error
            .message
            .starts_with("too much to hide in /opt/big: open a smaller folder / "),
        "{:?}",
        error.message
    );
    assert!(
        error.message.contains("請開放較小的資料夾"),
        "{:?}",
        error.message
    );
    // The `--args` expansion counts too: few words on the line, thousands
    // through the secret channel.
    let Err(error) = crate::bwrap_launch::PreparedBwrap::prepare(
        &crate::launch_table::Launch::browser(),
        request(),
        &[],
        limits(),
        8900,
        &filter,
    ) else {
        panic!("the secret expansion counts toward the words");
    };
    reason(&error);
    assert!(
        error.message.contains("open a smaller folder")
            && error.message.contains("請開放較小的資料夾"),
        "{:?}",
        error.message
    );
}

#[test]
fn prepare_refuses_launch_without_scope() {
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};

    let request = ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        // The mark every product launch carries, last: the launch
        // table refuses a cover over `/` with no mark to win it back.
        argv: [
            "--ro-bind".to_owned(),
            "/".to_owned(),
            "/".to_owned(),
            "--tmpfs".to_owned(),
            "/run/wefton-sandbox".to_owned(),
            "--remount-ro".to_owned(),
            "/run/wefton-sandbox".to_owned(),
        ]
        .into(),
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let filter = SealedFilter::create().unwrap();
    for (probe, cap, cause) in [
        (
            scope::Probe::Unavailable,
            None,
            "delegated cgroup controllers unavailable",
        ),
        (
            scope::Probe::CpuQuotaUnverified,
            Some(20_000),
            "explicit CPU quota could not be verified",
        ),
    ] {
        let limits = ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap()
            .with_resolved_cpu(cap, None)
            .with_test_probe(probe);
        let prepared = crate::bwrap_launch::PreparedBwrap::prepare(
            &crate::launch_table::Launch::browser(),
            request.clone(),
            &[],
            limits,
            0,
            &filter,
        );
        let Err(error) = prepared else {
            panic!("a launch whose limit cannot be applied must fail closed");
        };
        let detail = |key| match error.details.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(value)) => value.as_str(),
            _ => "",
        };
        assert_eq!(
            detail("reason"),
            "sandbox_user_scope_unavailable",
            "{error:?}"
        );
        assert!(detail("cause_message").contains(cause), "{error:?}");
        assert!(
            error
                .message
                .contains("Linux sandbox launch controls unavailable"),
            "{error:?}"
        );
        assert!(
            error.message.contains("Linux 沙盒啟動控制無法使用"),
            "{error:?}"
        );
        assert!(error.message.contains(cause), "{error:?}");
    }
}

#[test]
fn installed_scope_oom_latches_while_scope_lives() {
    use wefton_execution_ports::process::{
        ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
    };

    if !Path::new("/usr/bin/bwrap").is_file() || !Path::new("/usr/bin/python3").is_file() {
        eprintln!("SKIP installed scope OOM: bwrap or python3 missing");
        return;
    }
    let namespaces = Command::new("/usr/bin/bwrap")
        .args(["--ro-bind", "/", "/", "--", "/bin/true"])
        .output();
    if !matches!(&namespaces, Ok(output) if output.status.success()) {
        eprintln!("SKIP installed scope OOM: bubblewrap namespaces unavailable");
        return;
    }
    let hog = "import time; data = bytearray(300_000_000); time.sleep(30)";
    let request = ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        argv: vec![
            "--ro-bind".into(),
            "/".into(),
            "/".into(),
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--die-with-parent".into(),
            // The mark every product launch carries, last: the launch
            // table refuses a cover over `/` with no mark to win it
            // back. The root here is a read-only host bind, so `/run`
            // (which every host has) is a tmpfs first: the mark's
            // parent must be writable for bwrap's mkdir.
            "--tmpfs".into(),
            "/run".into(),
            "--tmpfs".into(),
            "/run/wefton-sandbox".into(),
            "--remount-ro".into(),
            "/run/wefton-sandbox".into(),
            "--".into(),
            "/usr/bin/python3".into(),
            "-c".into(),
            hog.into(),
        ],
        cwd: "/".into(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 120_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let limits = ScopeLimits::from_policy("50m", 256, 2.0).unwrap();
    let filter = SealedFilter::create().unwrap();
    let prepared = match crate::bwrap_launch::PreparedBwrap::prepare(
        &crate::launch_table::Launch::browser(),
        request,
        &[],
        limits,
        0,
        &filter,
    ) {
        Ok(prepared) => prepared,
        Err(error)
            if error.details.get("reason")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "sandbox_user_scope_unavailable".into(),
                )) =>
        {
            eprintln!("SKIP installed scope OOM: {error:?}");
            return;
        }
        Err(error) => panic!("installed scope launch failed: {error:?}"),
    };
    assert_eq!(prepared.request().command, "/usr/bin/systemd-run");
    assert!(
        prepared.request().controls.systemd_scope_oom,
        "the scope wrap must mark the request for OOM watching"
    );
    let scoped = prepared.request().clone();
    assert!(
        scoped
            .argv
            .iter()
            .any(|arg| arg.starts_with("--property=MemoryMax=")),
        "production scope argv carries MemoryMax"
    );
    for property in [
        "--property=MemorySwapMax=0",
        "--property=OOMPolicy=continue",
    ] {
        assert!(
            scoped.argv.iter().any(|arg| arg == property),
            "production scope argv carries {property}: {:?}",
            scoped.argv,
        );
    }
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    let handle = match supervisor.spawn_owned(&scoped) {
        SpawnOutcome::Started(handle) => handle,
        _ => panic!("installed scope spawn did not start"),
    };
    let deadline = |ms: u64| wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    supervisor
        .wait_exit(&handle.tree, &deadline(90_000))
        .expect("wait for the OOM death");
    let latched = Instant::now() + Duration::from_secs(60);
    while !supervisor.oom_killed(&handle.tree) {
        assert!(
            Instant::now() < latched,
            "an OOM on the installed scope path must latch, not report process_exited"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let close = wefton_contracts::platform_tree_records::TreeCloseRequest {
        interface_revision: handle.tree.interface_revision.clone(),
        schema_version: handle.tree.schema_version,
        request_id: "close-installed-scope-oom".into(),
        scope: handle.tree.scope.clone(),
        reason_code: "test-done".into(),
        tree: handle.tree.clone(),
        mode: wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
        reason: "test done".into(),
        deadline: deadline(10_000),
        cancel_ref: String::new(),
    };
    supervisor.close_tree(&close).expect("close the OOM tree");
}

fn scope_cgroup_of(pid: u32) -> Option<std::path::PathBuf> {
    let body = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    for line in body.lines() {
        if let Some(path) = line.strip_prefix("0::") {
            let full =
                std::path::PathBuf::from("/sys/fs/cgroup").join(path.trim_start_matches('/'));
            if full.join("cgroup.procs").is_file() {
                return Some(full);
            }
        }
    }
    None
}

fn sleeper_scope(
    payload: &str,
    tasks: u64,
) -> Option<(
    wefton_process::tree_supervision::NativeTreeSupervisor,
    wefton_execution_ports::process::ChildHandle,
    std::path::PathBuf,
)> {
    use wefton_execution_ports::process::{
        ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
    };
    if !Path::new("/usr/bin/bwrap").is_file() {
        eprintln!("SKIP scope leftover test: bwrap missing");
        return None;
    }
    let namespaces = Command::new("/usr/bin/bwrap")
        .args(["--ro-bind", "/", "/", "--", "/bin/true"])
        .output();
    if !matches!(&namespaces, Ok(output) if output.status.success()) {
        eprintln!("SKIP scope leftover test: bubblewrap namespaces unavailable");
        return None;
    }
    let request = ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        argv: vec![
            "--ro-bind".into(),
            "/".into(),
            "/".into(),
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--die-with-parent".into(),
            // The mark every product launch carries, last: the launch
            // table refuses a cover over `/` with no mark to win it
            // back. The root here is a read-only host bind, so `/run`
            // (which every host has) is a tmpfs first: the mark's
            // parent must be writable for bwrap's mkdir.
            "--tmpfs".into(),
            "/run".into(),
            "--tmpfs".into(),
            "/run/wefton-sandbox".into(),
            "--remount-ro".into(),
            "/run/wefton-sandbox".into(),
            "--".into(),
            "/bin/sh".into(),
            "-c".into(),
            payload.into(),
        ],
        cwd: "/".into(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 120_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let limits = ScopeLimits::from_policy("512m", tasks, 1.0).unwrap();
    let filter = SealedFilter::create().unwrap();
    let prepared = match crate::bwrap_launch::PreparedBwrap::prepare(
        &crate::launch_table::Launch::browser(),
        request,
        &[],
        limits,
        0,
        &filter,
    ) {
        Ok(prepared) => prepared,
        Err(error)
            if error.details.get("reason")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "sandbox_user_scope_unavailable".into(),
                )) =>
        {
            eprintln!("SKIP scope leftover test: {error:?}");
            return None;
        }
        Err(error) => panic!("scope leftover prepare failed: {error:?}"),
    };
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    let handle = match supervisor.spawn_owned(prepared.request()) {
        SpawnOutcome::Started(handle) => handle,
        _ => panic!("scope spawn did not start"),
    };
    let end = Instant::now() + Duration::from_secs(60);
    let cgroup = loop {
        if let Some(cgroup) = scope_cgroup_of(handle.tree.root_pid) {
            break cgroup;
        }
        assert!(Instant::now() < end, "scope cgroup never appeared");
        std::thread::sleep(Duration::from_millis(50));
    };
    Some((supervisor, handle, cgroup))
}

fn close_test_tree(
    supervisor: &wefton_process::tree_supervision::NativeTreeSupervisor,
    handle: &wefton_execution_ports::process::ChildHandle,
    name: &str,
) {
    use wefton_execution_ports::process::ProcessPort;
    let close = wefton_contracts::platform_tree_records::TreeCloseRequest {
        interface_revision: handle.tree.interface_revision.clone(),
        schema_version: handle.tree.schema_version,
        request_id: format!("close-{name}"),
        scope: handle.tree.scope.clone(),
        reason_code: "test-done".into(),
        tree: handle.tree.clone(),
        mode: wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
        reason: "test done".into(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
        cancel_ref: String::new(),
    };
    let _ = supervisor.close_tree(&close);
}

#[test]
fn fork_flood_zero_leftovers() {
    let Some((supervisor, handle, cgroup)) =
        sleeper_scope("for i in $(seq 1 30); do /bin/sleep 60 & done; wait", 64)
    else {
        return;
    };
    // Wait until the flood is really running inside the scope.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let procs = std::fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
        if procs.split_whitespace().count() >= 20 {
            break;
        }
        assert!(Instant::now() < end, "the flood never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        wefton_process::space_observe::kill_and_verify_zero(
            &cgroup,
            wefton_process::space_observe::SCOPE_UNIT_PREFIX,
            Instant::now() + Duration::from_secs(60),
        ),
        "a fork flood must leave zero processes"
    );
    close_test_tree(&supervisor, &handle, "fork-flood");
    // Revert check: killing only the root (no cgroup.kill) leaves sleepers.
}

#[test]
fn hung_launch_zero_leftovers() {
    let Some((supervisor, handle, cgroup)) = sleeper_scope(
        "for i in 1 2 3 4 5; do (setsid /bin/sleep 60 &); done; /bin/sleep 60",
        64,
    ) else {
        return;
    };
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let procs = std::fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
        if procs.split_whitespace().count() >= 5 {
            break;
        }
        assert!(Instant::now() < end, "breakaway sleepers never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Sessions and double forks do not escape the cgroup; the cleanup bound
    // is 5 s.
    let started = Instant::now();
    assert!(
        wefton_process::space_observe::kill_and_verify_zero(
            &cgroup,
            wefton_process::space_observe::SCOPE_UNIT_PREFIX,
            started + Duration::from_millis(5000),
        ),
        "a hung launch must leave zero processes"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "cleanup exceeded its bound"
    );
    close_test_tree(&supervisor, &handle, "hung-launch");
    // Revert check: process-group kill misses the setsid survivors.
}

#[test]
fn capped_and_good_space_both_run() {
    let Some((supervisor_a, handle_a, cgroup_a)) = sleeper_scope("/bin/sleep 60", 64) else {
        return;
    };
    let Some((_, handle_b, cgroup_b)) = sleeper_scope("/bin/sleep 60", 64) else {
        close_test_tree(&supervisor_a, &handle_a, "capped-good-a");
        return;
    };
    assert_ne!(cgroup_a, cgroup_b, "two launches share one scope");
    assert!(
        wefton_process::space_observe::kill_and_verify_zero(
            &cgroup_a,
            wefton_process::space_observe::SCOPE_UNIT_PREFIX,
            Instant::now() + Duration::from_secs(60),
        ),
        "the capped scope must stop"
    );
    // The good scope still runs its sleeper.
    let procs = std::fs::read_to_string(cgroup_b.join("cgroup.procs")).unwrap_or_default();
    assert!(
        !procs.split_whitespace().next().is_none(),
        "stopping one scope must not touch the other"
    );
    close_test_tree(&supervisor_a, &handle_a, "capped-good-a");
    let supervisor_b = wefton_process::tree_supervision::native_tree_supervisor(false);
    close_test_tree(&supervisor_b, &handle_b, "capped-good-b");
    // Revert check: a kill by parent pid takes both scopes' sleepers.
}

#[test]
fn dead_wrapper_with_a_held_writer_does_not_consume_the_budget() {
    use wefton_execution_ports::linux_launch_inputs::{
        LinuxAuthorizedValues, LinuxCredentialProjection,
    };
    let mut child = Command::new("/bin/false").spawn().unwrap();
    let mut probe = OuterProbe::new(Path::new("/usr/bin/bwrap")).unwrap();
    let (reader, _still_held) = UnixStream::pair().unwrap();
    probe.reader = reader;
    let values = LinuxAuthorizedValues {
        host_cwd: "/tmp".into(),
        runtime_cwd: "/work".into(),
        state_identity: String::new(),
        mounts: vec![],
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: PathBuf::new(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let started = std::time::Instant::now();
    assert!(!probe.verify(
        child.id(),
        &values,
        false,
        false,
        false,
        Duration::from_secs(2),
        None
    ));
    child.wait().unwrap();
    assert!(started.elapsed() < Duration::from_secs(60));
}

#[test]
fn verified_writable_home_requires_the_authorized_state() {
    use wefton_execution_ports::linux_launch_inputs::{
        LinuxAuthorizedValues, LinuxBind, LinuxCredentialProjection, LinuxMountAccess,
    };
    let fixture = crate::test_scratch::Scratch::new("muse-mounts").unwrap();
    let proc: &Path = fixture.as_ref();
    let work = proc.join("root/work");
    let state = proc.join("root/home/agent");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        proc.join("mountinfo"),
        "1 2 0:0 / / ro - tmpfs tmpfs rw
2 1 0:0 / /proc ro - proc proc rw
3 1 0:0 / /dev ro - tmpfs tmpfs rw
4 1 0:0 / /tmp rw - tmpfs tmpfs rw
5 1 0:0 / /work rw - ext4 disk rw
6 1 0:0 / /home/agent rw - ext4 disk rw\n",
    )
    .unwrap();
    let mut values = LinuxAuthorizedValues {
        host_cwd: work,
        runtime_cwd: "/work".into(),
        state_identity: state.display().to_string(),
        mounts: vec![LinuxBind {
            source: state,
            source_identity: String::new(),
            destination: "/home/agent".into(),
            access: LinuxMountAccess::ReadWrite,
        }],
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: PathBuf::new(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let verify = |values: &LinuxAuthorizedValues| {
        mounted_scope(proc, values, true, false, None, None, None, None, &[])
    };
    assert!(verify(&values));
    values.state_identity.clear();
    assert!(!verify(&values));
    values.mounts.clear();
    assert!(!verify(&values));
}

#[test]
fn the_host_folder_is_verified_empty_of_the_data_folder() {
    use wefton_execution_ports::linux_launch_inputs::{
        LinuxAuthorizedValues, LinuxBind, LinuxCredentialProjection, LinuxMountAccess,
    };
    let fixture = crate::test_scratch::Scratch::new("wsl-drive-verify").unwrap();
    let proc: &Path = fixture.as_ref();
    let work = proc.join("root/work");
    let state = proc.join("root/home/agent");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let table = |host: &str| {
        format!(
            "1 2 0:0 / / ro - tmpfs tmpfs rw\n2 1 0:0 / /proc ro - proc proc rw\n3 1 0:0 / /dev ro - tmpfs tmpfs rw\n4 1 0:0 / /tmp rw - tmpfs tmpfs rw\n5 1 0:0 / /work rw - ext4 disk rw\n6 1 0:0 / /home/agent rw - ext4 disk rw\n{host}\n"
        )
    };
    let values = LinuxAuthorizedValues {
        host_cwd: work,
        runtime_cwd: "/work".into(),
        state_identity: state.display().to_string(),
        mounts: vec![LinuxBind {
            source: state,
            source_identity: String::new(),
            destination: "/home/agent".into(),
            access: LinuxMountAccess::ReadWrite,
        }],
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: PathBuf::new(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let data = Path::new("/srv/data");
    let verify = |host: &str| {
        std::fs::write(proc.join("mountinfo"), table(host)).unwrap();
        mounted_scope(proc, &values, true, true, None, None, Some(data), None, &[])
    };
    let empty = "7 1 0:0 / /host ro - tmpfs tmpfs rw";
    let with = |line: &str| format!("{empty}\n8 7 0:0 / {line} - ext4 disk rw");
    assert!(verify(empty));
    assert!(verify(&with("/host/srv/lib ro")));
    // The whole disk, a writable entry, the data folder, what holds it or lies in it.
    assert!(!verify("7 1 0:0 / /host ro - ext4 disk rw"));
    assert!(!verify("7 1 0:0 / /host rw - tmpfs tmpfs rw"));
    for line in [
        "/host/srv/lib rw",
        "/host/srv ro",
        "/host/srv/data ro",
        "/host/srv/data/keys ro",
    ] {
        assert!(!verify(&with(line)), "{line}");
    }
}

#[test]
fn agy_private_state_mount_at_cli_home_is_verified() {
    use wefton_execution_ports::linux_launch_inputs::{
        LinuxAuthorizedValues, LinuxBind, LinuxCredentialProjection, LinuxMountAccess,
    };
    // Ported arrangement for 93bdb42b: agy mounts its private agent state at
    // the fixed CLI home /home/agent (not at an arbitrary account home), so
    // the existing /home/agent verification covers it. An unexpected home
    // target fails closed (stricter than the original home_dir allowance).
    let fixture = crate::test_scratch::Scratch::new("agy-mounts").unwrap();
    let proc: &Path = fixture.as_ref();
    let work = proc.join("root/work");
    let state = proc.join("root/home/agent");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        proc.join("mountinfo"),
        "1 2 0:0 / / ro - tmpfs tmpfs rw
2 1 0:0 / /proc ro - proc proc rw
3 1 0:0 / /dev ro - tmpfs tmpfs rw
4 1 0:0 / /tmp rw - tmpfs tmpfs rw
5 1 0:0 / /work rw - ext4 disk rw
6 1 0:0 / /home/agent rw - ext4 disk rw\n",
    )
    .unwrap();
    let mut values = LinuxAuthorizedValues {
        host_cwd: work,
        runtime_cwd: "/work".into(),
        state_identity: state.display().to_string(),
        mounts: vec![LinuxBind {
            source: state.clone(),
            source_identity: String::new(),
            destination: "/home/agent".into(),
            access: LinuxMountAccess::ReadWrite,
        }],
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: PathBuf::new(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let verify = |values: &LinuxAuthorizedValues| {
        mounted_scope(proc, values, true, false, None, None, None, None, &[])
    };
    assert!(verify(&values));
    values.state_identity = "/private/other".into();
    assert!(!verify(&values), "wrong state identity must not verify");
    values.state_identity = state.display().to_string();
    values.mounts[0].destination = "/elsewhere".into();
    assert!(!verify(&values), "unexpected home target must not verify");
}

#[test]
fn real_host_scope_collects_finished_scopes() {
    use std::collections::BTreeSet;
    use std::os::unix::process::ExitStatusExt;

    if !std::env::var_os("WEFTON_REQUIRE_USER_SUPERVISION").is_some_and(|value| value == "1") {
        eprintln!("SKIP real-host scope GC: set WEFTON_REQUIRE_USER_SUPERVISION=1 to run");
        return;
    }
    #[allow(unsafe_code)]
    let uid = unsafe { libc::geteuid() };
    let runtime_dir = format!("/run/user/{uid}");
    if !Path::new("/usr/bin/systemd-run").is_file() {
        panic!("WEFTON_REQUIRE_USER_SUPERVISION=1 but /usr/bin/systemd-run is missing");
    }
    if !Path::new(&runtime_dir).is_dir() {
        panic!("WEFTON_REQUIRE_USER_SUPERVISION=1 but {runtime_dir} is missing");
    }
    let scope = match Scope::detect(
        ScopeLimits::from_policy("768m", 91, 1.25).unwrap(),
        Duration::from_secs(10),
    ) {
        Ok(scope) => scope,
        Err(error) => panic!("WEFTON_REQUIRE_USER_SUPERVISION=1 but no user scope: {error}"),
    };
    let wefton_scopes = || -> BTreeSet<String> {
        let output = Command::new("systemctl")
            .args([
                "--user",
                "list-units",
                "--all",
                "--type=scope",
                "--no-legend",
                "--no-pager",
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .expect("systemctl --user runs");
        assert!(
            output.status.success(),
            "systemctl --user failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains("Wefton bubblewrap"))
            .filter_map(|line| {
                line.split_whitespace()
                    .find(|token| token.ends_with(".scope"))
                    .map(str::to_owned)
            })
            .collect()
    };
    let wait_collected = |baseline: &BTreeSet<String>| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let current = wefton_scopes();
            if current.iter().all(|unit| baseline.contains(unit)) {
                return;
            }
            if Instant::now() >= deadline {
                let extra: Vec<_> = current.difference(baseline).map(String::as_str).collect();
                panic!("finished Wefton scope was not collected: {extra:?}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let baseline = wefton_scopes();

    let mut failing = scope.wrap_command(Command::new("/bin/sh"));
    failing.args(["-c", "exit 3"]);
    let status = failing.status().expect("scoped failing command runs");
    assert_eq!(
        status.code(),
        Some(3),
        "scope collection must not hide the failure"
    );
    wait_collected(&baseline);

    // An OOM-killed scope ends without a failed unit (the manager stays
    // out of the OOM) and is collected like any finished scope; the
    // SIGKILL below is the kernel's own report.
    if !Path::new("/usr/bin/tail").is_file() {
        panic!("WEFTON_REQUIRE_USER_SUPERVISION=1 but /usr/bin/tail is missing");
    }
    let oom_scope = match Scope::detect(
        ScopeLimits::from_policy("50m", 91, 1.25).unwrap(),
        Duration::from_secs(10),
    ) {
        Ok(scope) => scope,
        Err(error) => panic!("WEFTON_REQUIRE_USER_SUPERVISION=1 but no user scope: {error}"),
    };
    let mut oom = oom_scope.wrap_command(Command::new("/usr/bin/tail"));
    // tail buffers a line from /dev/zero without end, so memory grows until the scope limit kills it.
    oom.arg("/dev/zero");
    // MemorySwapMax is not part of the scope prefix; splice it in before the
    // "--" separator the same way production OOM callers do.
    let mut oom = {
        use std::ffi::OsString;
        use std::process::Stdio;
        let program = oom.get_program().to_owned();
        let mut argv: Vec<OsString> = oom.get_args().map(|arg| arg.to_owned()).collect();
        let separator = argv
            .iter()
            .position(|arg| arg == "--")
            .expect("scope argv separator");
        argv.insert(separator, "--property=MemorySwapMax=0".into());
        let envs: Vec<(OsString, Option<OsString>)> = oom
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(|value| value.to_owned())))
            .collect();
        let cwd = oom.get_current_dir().map(|cwd| cwd.to_owned());
        let mut rebuilt = Command::new(program);
        rebuilt.args(argv).env_clear().stdin(Stdio::null());
        for (key, value) in envs {
            if let Some(value) = value {
                rebuilt.env(key, value);
            }
        }
        if let Some(cwd) = cwd {
            rebuilt.current_dir(cwd);
        }
        rebuilt
    };
    let status = oom.status().expect("scoped OOM command runs");
    assert_eq!(
        status.signal(),
        Some(libc::SIGKILL),
        "an OOM-killed scope must still report SIGKILL: {status:?}"
    );
    wait_collected(&baseline);

    let mut passing = scope.wrap_command(Command::new("/bin/true"));
    let status = passing.status().expect("scoped passing command runs");
    assert!(status.success(), "a passing scope must still succeed");
    wait_collected(&baseline);
}

#[test]
fn real_iso_oom_killed_scope_never_fails_and_resets() {
    use std::io::Write as _;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wefton_execution_ports::process::{ProcessPort, SpawnOutcome};
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    for case in ["exit", "signal", "memory"] {
        let limits = ScopeLimits::from_policy("50m", 256, 2.0).unwrap();
        let Ok(scope) = Scope::detect(limits, Duration::from_secs(10)) else {
            eprintln!("SKIP no user scope");
            return;
        };
        let mut request = seal_test_request();
        request.deadline.remaining_ms = 60_000;
        if case == "memory" {
            request.command = std::env::current_exe().unwrap().display().to_string();
            request.argv = vec!["oom_scope_hog_helper_allocates_and_sleeps".into()];
            request
                .environment
                .insert("WEFTON_TEST_OOM_HOG".into(), "1".into());
        } else {
            request.command = "/bin/sh".into();
            request.argv = vec![
                "-c".into(),
                if case == "exit" {
                    r#"read line && [ "$line" = input ] && exit 137"#.into()
                } else {
                    r#"[ "$$" -gt 1 ] && kill -PIPE "$$""#.into()
                },
            ];
        }
        scope.wrap_request(&mut request);
        let SpawnOutcome::Started(mut handle) = supervisor.spawn_owned(&request) else {
            panic!("failed to launch {case}")
        };
        let notices = Arc::new(AtomicUsize::new(0));
        let count = notices.clone();
        wefton_process::tree_supervision::watch_memory_for_tree(&handle.tree, move || {
            count.fetch_add(1, Ordering::SeqCst);
            true
        });
        let mut foreign = handle.tree.clone();
        foreign.owner_epoch += 1;
        if case == "exit" {
            handle.stdin.write_all(b"input\n").unwrap();
        }
        let status = supervisor
            .wait_exit(&handle.tree, &request.deadline)
            .unwrap()
            .expect("exit");
        let memory = case == "memory";
        assert!(!supervisor.oom_killed(&foreign));
        assert_eq!(supervisor.oom_killed(&handle.tree), memory, "{case}");
        assert_eq!(supervisor.limit_stop_reason(&handle.tree).is_some(), memory);
        assert!(supervisor.limit_stop_reason(&handle.tree).is_none());
        wefton_process::tree_supervision::report_memory_for_tree(&handle.tree);
        assert_eq!(notices.load(Ordering::SeqCst), usize::from(memory));
        if case == "exit" {
            assert_eq!(status.exit_code, Some(137));
            assert_eq!(status.signal, None);
        } else {
            assert!(status.signal.is_some(), "{case}: {:?}", status.exit_code);
        }
        let unit = format!("{}.scope", scope.unit_name());
        assert_ne!(
            wefton_process::scope_unit::settle(&unit),
            wefton_process::scope_unit::UnitEnd::MemoryKill
        );
        let close = wefton_contracts::platform_tree_records::TreeCloseRequest {
            interface_revision: handle.tree.interface_revision.clone(),
            schema_version: handle.tree.schema_version,
            request_id: "close-scope-holder".into(),
            scope: handle.tree.scope.clone(),
            reason_code: "test-done".into(),
            tree: handle.tree.clone(),
            mode: wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
            reason: "test done".into(),
            deadline: request.deadline,
            cancel_ref: String::new(),
        };
        supervisor.close_tree(&close).expect("close");
    }
}

#[test]
fn controls_join_the_options_list_which_never_searches_for_dashes() {
    // The options and the guest program travel as two lists: the pi relay
    // forwarder takes `-- <program>`, and a `--setenv` value may itself be
    // `--`, so no separator is searched; the single `--` joins the lists.
    let mut options = vec![
        "--clearenv".into(),
        "--setenv".into(),
        "GIT_NAME".into(),
        "--".into(),
    ];
    crate::linux_exec::push_controls(
        &mut options,
        &[],
        &wefton_execution_ports::linux_launch_inputs::LinuxNetworkControl::Isolated,
        &[wefton_execution_ports::process::InheritedFd {
            target: 40,
            source: wefton_execution_ports::process::ControlFdRef(1),
            purpose: wefton_execution_ports::process::ControlFdPurpose::BwrapInfo,
        }],
    )
    .unwrap();
    assert_eq!(
        options,
        [
            "--clearenv",
            "--setenv",
            "GIT_NAME",
            "--",
            "--unshare-net",
            "--info-fd",
            "40",
        ]
    );
    let mut argv = options;
    argv.push("--".into());
    argv.extend(
        [
            "/bin/sh",
            "-ec",
            "prompt=$(cat); exec \"$@\"",
            "wefton-pi",
            "/run/wefton-worker/bin/wefton",
            "--wefton-relay-forward",
            "/var/lib/wefton-state/relay.sock",
            "41351",
            "--",
            "/opt/wefton/pi/pi",
        ]
        .map(str::to_owned),
    );
    // The launch separator sits between the options and the guest; the
    // forwarder's own `--` stays inside the guest argv.
    assert_eq!(argv[7], "--");
    assert_eq!(argv[8], "/bin/sh");
    assert_eq!(argv[argv.len() - 2], "--");
    assert_eq!(argv[argv.len() - 1], "/opt/wefton/pi/pi");
}

/// Memory-hog helper for the OOM scope reset test above: re-running this
/// test binary with its filter on this test and `WEFTON_TEST_OOM_HOG=1`
/// grows past the 50 MB scope cap until the kernel stops it. A plain run
/// of this test allocates nothing and returns immediately.
/// The prepared turn scope stays listed until the supervisor reads why it
/// ended: no `--collect` on the scope prefix. Ported from the removed
/// planned-turn path, which pinned the same argv there.
#[test]
fn prepared_turn_scope_is_not_collected_until_read() {
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};

    let request = ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        // The mark every product launch carries, last: the launch
        // table refuses a cover over `/` with no mark to win it back.
        argv: [
            "--ro-bind".to_owned(),
            "/".to_owned(),
            "/".to_owned(),
            "--tmpfs".to_owned(),
            "/run/wefton-sandbox".to_owned(),
            "--remount-ro".to_owned(),
            "/run/wefton-sandbox".to_owned(),
        ]
        .into(),
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let limits = ScopeLimits::from_policy("768m", 91, 1.25)
        .unwrap()
        .with_test_probe(scope::Probe::Ready);
    let filter = SealedFilter::create().unwrap();
    let prepared = crate::bwrap_launch::PreparedBwrap::prepare(
        &crate::launch_table::Launch::browser(),
        request,
        &[],
        limits,
        0,
        &filter,
    )
    .expect("a ready scope prepares");
    let prepared = prepared.request();
    assert!(
        !prepared.argv.iter().any(|arg| arg == "--collect"),
        "a turn's scope stays listed until why it ended is read: {:?}",
        prepared.argv
    );
    assert!(
        prepared
            .argv
            .starts_with(&["--user".to_string(), "--scope".to_string()])
    );
    assert!(
        prepared
            .argv
            .iter()
            .any(|arg| arg.starts_with("--unit=wefton-bwrap-")),
        "the scope launch must name its unit: {:?}",
        prepared.argv
    );
    assert!(
        prepared
            .argv
            .iter()
            .any(|arg| arg == "--property=MemoryMax=805306368"),
        "{:?}",
        prepared.argv
    );
    assert!(prepared.controls.systemd_scope_oom);
}

#[test]
fn oom_scope_hog_helper_allocates_and_sleeps() {
    if !std::env::var_os("WEFTON_TEST_OOM_HOG").is_some_and(|value| value == "1") {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let mut held = Vec::with_capacity(200);
    for _ in 0..200 {
        held.push(vec![0xA5u8; 1 << 20]);
    }
    std::thread::sleep(Duration::from_secs(12));
    std::hint::black_box(&held);
}

fn seal_test_request() -> wefton_execution_ports::process::ProcessSpawnRequest {
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    ProcessSpawnRequest {
        command: "/usr/bin/bwrap".into(),
        argv: vec!["--ro-bind".into(), "/".into(), "/".into()],
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    }
}

/// The seal attaches the passed filter and a scope with the passed
/// limits: `--seccomp` names the lent number, the controls inherit it,
/// and the command runs under the scope launcher
#[test]
fn seal_attaches_the_passed_filter_and_a_scope() {
    let filter = SealedFilter::create().unwrap();
    let limits = ScopeLimits::from_policy("768m", 91, 1.25)
        .unwrap()
        .with_test_probe(scope::Probe::Ready);
    let prepared =
        crate::bwrap_launch::PreparedBwrap::seal(seal_test_request(), limits, &filter, 0, &[])
            .expect("a ready scope seals");
    let request = prepared.request();
    assert_eq!(request.command, "/usr/bin/systemd-run");
    let seccomp = request
        .argv
        .windows(2)
        .find(|w| w[0] == "--seccomp")
        .expect("sealed argv names --seccomp");
    let number: u32 = seccomp[1].parse().expect("a filter fd number");
    assert!(
        number >= 10,
        "the lent filter must sit above the scope fds: {number}"
    );
    let lent = request
        .controls
        .inherited_fds
        .iter()
        .find(|fd| fd.purpose == wefton_execution_ports::process::ControlFdPurpose::SeccompFilter)
        .expect("the filter is inherited");
    assert_eq!(lent.target, number);
    assert!(
        request
            .argv
            .iter()
            .any(|arg| arg.starts_with("--unit=wefton-bwrap-")),
        "the scope launch must name its unit: {:?}",
        request.argv
    );
    assert!(request.controls.systemd_scope_oom);
}

/// A seal with no time left refuses instead of starting anything.
#[test]
fn seal_refuses_a_spent_deadline() {
    let filter = SealedFilter::create().unwrap();
    let mut request = seal_test_request();
    request.deadline.remaining_ms = 0;
    let limits = ScopeLimits::probe();
    let Err(error) = crate::bwrap_launch::PreparedBwrap::seal(request, limits, &filter, 0, &[])
    else {
        panic!("a spent deadline must refuse");
    };
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "linux_launch_deadline".into()
        )),
        "{error:?}"
    );
}

/// The lent filter unregisters when its guard drops, after the spawn.
#[test]
fn inherited_filter_unregisters_on_drop() {
    use wefton_process::process_group::controls::fd_number;
    let filter = SealedFilter::create().unwrap();
    let lent = crate::bwrap_launch::InheritedFilter::create(&filter).unwrap();
    let source = lent.control().source.clone();
    assert_eq!(fd_number(&source), Some(lent.fd_number()));
    assert!(lent.fd_number() >= 10);
    drop(lent);
    assert_eq!(fd_number(&source), None);
}

#[test]
fn rootfail_turn_folder_uses_shared_memory_root() {
    assert_eq!(super::TURN_ROOT, "/run/wefton-turn");
}
