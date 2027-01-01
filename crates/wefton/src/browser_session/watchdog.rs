use super::*;

/// Validate the launch state the watchdog was handed. The control file
/// lives outside the sandbox, and the watchdog still refuses state whose
/// space, program or profile points outside the one space before it
/// starts anything.
pub fn watchdog_state_ok(session_path: &Path, session: &serde_json::Value) -> bool {
    watchdog_state_refusal(session_path, session).is_none()
}

/// Why the watchdog refuses the launch state it was handed, `None` when
/// it accepts it. Every refusal is recorded in the session's
/// `start_error`, so the waiting open names it at once instead of after
/// the 30 s readiness wait.
pub fn watchdog_state_refusal(
    session_path: &Path,
    session: &serde_json::Value,
) -> Option<&'static str> {
    let Some(space) = session.get("space").and_then(|value| value.as_str()) else {
        return Some("the launch state names no space");
    };
    let Some(root_text) = session.get("space_root").and_then(|value| value.as_str()) else {
        return Some("the launch state names no space folder");
    };
    let space_root = PathBuf::from(root_text);
    // The control file must be the sibling control dir of this space:
    // <data>/browser-control/<space>/session.json for <data>/browser/<space>.
    let Some(data_dir) = space_root.parent().and_then(|p| p.parent()) else {
        return Some("the space folder is not under a data folder");
    };
    if space_root
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        != Some("browser".into())
        || session_path != control_dir(data_dir, space).join("session.json")
    {
        return Some("the control file is not this space's session file");
    }
    let Some(argv) = session.get("argv").and_then(|value| value.as_array()) else {
        return Some("the launch state carries no command");
    };
    let texts: Vec<&str> = argv.iter().filter_map(|value| value.as_str()).collect();
    // The guest must be this binary's in-sandbox host mode, with its
    // socket inside the space and the browser command after `--`.
    let Some(separator) = texts.iter().position(|word| *word == "--") else {
        return Some("the guest command has no `--` separator");
    };
    let exe_ok = texts.first().is_some_and(|first| {
        std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy() == *first)
    }) && texts.get(1).copied() == Some("--wefton-browser-in-sandbox");
    if !exe_ok {
        return Some("the guest is not this program's in-sandbox host mode");
    }
    let expected_sock = sock_path_for(data_dir, space);
    let sock_ok = texts.get(2).copied() == Some(expected_sock.to_string_lossy().as_ref())
        && session.get("cdp_sock").and_then(|value| value.as_str())
            == Some(expected_sock.to_string_lossy().as_ref());
    if !sock_ok {
        return Some("the debugging socket is not this space's");
    }
    if !texts.get(3).is_some_and(|token| token.len() >= 16) {
        return Some("the session token is missing or too short");
    }
    let payload = &texts[separator + 1..];
    let launch = browser_launch_of(payload, &space_root);
    let Some(launch) = launch else {
        return Some(
            "the browser command is neither this program re-entered once nor the space's copy",
        );
    };
    // The downloaded shell confines itself to a profile under the space;
    // the built-in engine confines file loads to the work folder the
    // starter names: the project's own view for a project page, the
    // whole space otherwise. The same `engine_work_folder` the starter
    // used, read from the session's `file_root`, decides here too, so
    // a project launch is accepted and a mismatched folder refuses.
    let profile_ok = match launch {
        BrowserLaunch::Engine => {
            let expected = engine_work_folder(
                &space_root,
                session
                    .get("file_root")
                    .and_then(|value| value.as_str())
                    .map(Path::new),
            );
            texts
                .iter()
                .position(|word| *word == "--work-folder")
                .and_then(|at| texts.get(at + 1))
                .is_some_and(|dir| Path::new(dir) == expected)
        }
        BrowserLaunch::Downloaded => texts.iter().any(|arg| {
            arg.strip_prefix("--user-data-dir=")
                .is_some_and(|dir| Path::new(dir).starts_with(&space_root))
        }),
    };
    if !profile_ok {
        return Some("the browser profile or work folder is not this space's");
    }
    if !matches!(
        session.get("network").and_then(|value| value.as_str()),
        Some("none") | Some("full")
    ) {
        return Some("the network posture is neither none nor full");
    }
    if !space_root.is_dir() {
        return Some("the space folder is gone");
    }
    None
}

fn owner_alive(pid: u64, start: Option<u64>) -> bool {
    if pid <= 1 {
        return false;
    }
    let pid = pid as u32;
    if !pid_alive(pid) {
        return false;
    }
    match start {
        Some(start) => proc_start_time(pid) == Some(start),
        None => true,
    }
}

/// Build the watchdog's sandbox binds and guest argv for one browser launch.
/// On a scoping kernel, a Full-network browser runs behind the Landlock
/// helper like a shared-network turn, or returns the refusal reason.
pub fn prepare_watchdog_launch(
    sock_dir: &Path,
    argv: Vec<std::ffi::OsString>,
    isolated: bool,
) -> Result<
    (
        Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>,
        Vec<std::ffi::OsString>,
    ),
    String,
> {
    prepare_watchdog_launch_with_helper(
        sock_dir,
        argv,
        isolated,
        wefton_isolation_backends::desktop_launch::landlock_scoping_available(),
        wefton_isolation_backends::self_executable::self_executable,
    )
}

fn prepare_watchdog_launch_with_helper(
    sock_dir: &Path,
    mut argv: Vec<std::ffi::OsString>,
    isolated: bool,
    scoping_available: bool,
    resolve_helper: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<
    (
        Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>,
        Vec<std::ffi::OsString>,
    ),
    String,
> {
    let mut binds = browser_binds(sock_dir);
    // A Full-network browser shares the host namespace: on a scoping
    // kernel it runs behind the Landlock helper like a
    // shared-network turn, or it does not start at all.
    if !isolated && scoping_available {
        let helper =
            resolve_helper().map_err(|error| format!("shared_network_helper_unusable: {error}"))?;
        binds.push(wefton_execution_ports::linux_launch_inputs::LinuxBind {
            source_identity: "landlock-helper".into(),
            source: helper,
            destination: PathBuf::from(
                wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST,
            ),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        });
        let guest: Vec<String> = argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let wrapped = wefton_isolation_backends::desktop_launch::wrap_shared_network_runtime(
            Path::new(wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST),
            guest,
            false,
        )
        .map_err(str::to_owned)?;
        argv = wrapped.into_iter().map(std::ffi::OsString::from).collect();
    }
    Ok((binds, argv))
}

/// Detached holder entry point (`--wefton-browser-watchdog <session-file>`).
/// It owns the bubblewrap child and the debugging bridge, records their
/// state, and ends the tree when the control file goes away, the browser
/// exits, the owning agent process ends, or the idle limit passes. The
/// network posture is enforced by the kernel: policy `none` launches
/// the sandbox in its own empty network namespace; `full` shares the
/// host namespace exactly as the space's agent does.
/// Record why the launch ended before the browser started, so the
/// waiting open names it at once instead of after the 30 s readiness
/// wait. A watchdog that refuses says why, never silently.
fn refuse_start(session_path: &Path, reason: &str) -> i32 {
    if let Some(mut current) = read_session(session_path) {
        current["start_error"] = serde_json::json!(reason);
        let _ = write_session(session_path, &current);
    }
    1
}

pub fn run_watchdog(session_path: &Path) -> i32 {
    let Some(session) = read_session(session_path) else {
        return 1;
    };
    if let Some(reason) = watchdog_state_refusal(session_path, &session) {
        return refuse_start(session_path, reason);
    }
    let space_root = PathBuf::from(
        session
            .get("space_root")
            .and_then(|value| value.as_str())
            .unwrap_or_default(),
    );
    let argv: Vec<std::ffi::OsString> = session
        .get("argv")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(std::ffi::OsString::from))
                .collect()
        })
        .unwrap_or_default();
    if argv.is_empty() {
        return refuse_start(session_path, "the launch state carries no command");
    }
    let isolated = session.get("network").and_then(|value| value.as_str()) == Some("none");
    let sock = sock_path_for(
        space_root
            .parent()
            .and_then(|p| p.parent())
            .unwrap_or(Path::new("")),
        session
            .get("space")
            .and_then(|value| value.as_str())
            .unwrap_or_default(),
    );
    if prepare_sock_dir(&sock).is_err() {
        return refuse_start(session_path, "the socket directory cannot be prepared");
    }
    let Some(sock_dir) = sock.parent().map(Path::to_path_buf) else {
        return refuse_start(session_path, "the debugging socket has no directory");
    };
    let (mut binds, argv) = match prepare_watchdog_launch(&sock_dir, argv, isolated) {
        Ok(parts) => parts,
        Err(reason) => {
            wefton_foundation::eprintln_clean!(
                "browser sandbox scoping refused: {reason} / 瀏覽器沙盒隔離遭拒：{reason}"
            );
            return refuse_start(session_path, &reason);
        }
    };
    // The person's project folder, read-only at the space's project
    // view, when the open resolved one, with one cover over each
    // protected path below it. Pages checked against the folder load
    // through this bind; the covers hide the rest from the page.
    if session
        .get("file_root")
        .and_then(|value| value.as_str())
        .is_some()
    {
        let Some(control) = session_path.parent() else {
            return refuse_start(session_path, "the project covers cannot be prepared");
        };
        let data_dir = space_root.parent().and_then(|parent| parent.parent());
        let inventory =
            wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot();
        let (Some(data_dir), Ok(inventory)) = (data_dir, inventory) else {
            return refuse_start(session_path, "the project covers cannot be prepared");
        };
        // The empty cover dir is made through the data-dir pin, like
        // every steady-state create below the data folder.
        let empty = control.join("empty");
        if wefton_storage::st_must_exist::pin_data_dir(data_dir)
            .and_then(|pin| pin.create_below(&empty))
            .is_err()
        {
            return refuse_start(session_path, "the project covers cannot be prepared");
        }
        match project_binds(
            &space_root,
            session.get("file_root").and_then(|value| value.as_str()),
            &empty,
            &inventory.user_homes,
            data_dir,
        ) {
            Ok(covers) => binds.extend(covers),
            Err(refusal) => return refuse_start(session_path, &refusal),
        }
    }
    // No host view: the browser sees its space, the system directories
    // and its own socket directory, nothing else of the host. The browser
    // is a tool sandbox, not an agent space, so it keeps an explicit tool
    // budget instead of a resolved role budget.
    let Ok(tool_limits) = wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy(
        "6g", 256, 2.0,
    )
    .map(|limits| {
        limits.with_detect_budget_ms(wefton_isolation_rules::space_budget::LAUNCH_TIMEOUT_MS)
    }) else {
        return refuse_start(session_path, "the browser tool budget is invalid");
    };
    let Ok(filter) = wefton_isolation_backends::bwrap_launch::SealedFilter::create() else {
        return refuse_start(session_path, "the seccomp filter cannot be sealed");
    };
    let Ok(mut child) = wefton_isolation_backends::bwrap_launch::spawn_bwrap_with_binds(
        &wefton_isolation_backends::launch_table::Launch::browser(),
        &space_root,
        None,
        &argv,
        isolated,
        &binds,
        tool_limits,
        &filter,
    ) else {
        return refuse_start(session_path, "the browser sandbox cannot start");
    };
    if let Some(mut current) = read_session(session_path) {
        current["pid"] = serde_json::json!(child.id());
        current["pid_start"] = serde_json::json!(proc_start_time(child.id()));
        current["holder_pid"] = serde_json::json!(std::process::id());
        current["holder_pid_start"] = serde_json::json!(proc_start_time(std::process::id()));
        current["boot_id"] = serde_json::json!(boot_id());
        let _ = write_session(session_path, &current);
    }
    let owner_pid = session
        .get("owner_pid")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let owner_start = session.get("owner_start").and_then(|value| value.as_u64());
    // The last activity seen and how long this holder has seen it unchanged:
    // a step of the wall clock alone must not close a browser in use.
    let mut unchanged = (0, std::time::Instant::now());
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        let Some(current) = read_session(session_path) else {
            break;
        };
        if owner_pid > 1 && !owner_alive(owner_pid, owner_start) {
            break;
        }
        let last = current
            .get("last_activity")
            .and_then(|value| value.as_u64())
            .unwrap_or_default();
        if unchanged.0 != last {
            unchanged = (last, std::time::Instant::now());
        }
        let idle = now_secs().saturating_sub(last);
        if idle.min(unchanged.1.elapsed().as_secs()) > IDLE_LIMIT_SECS {
            break;
        }
        if current
            .get("close_requested")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let _ = child.stop();
    // A newer session of this space (another token) owns the session
    // file and the socket from here on; only this session's are removed.
    let token = session.get("cdp_token");
    if read_session(session_path).is_none_or(|current| current.get("cdp_token") == token) {
        let _ = std::fs::remove_file(session_path);
        release_sock_dir(&sock);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_watchdog_state_validation() {
        let base =
            std::env::temp_dir().join(format!("wefton-browser-watchdog-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let exe = std::env::current_exe().unwrap();
        let argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                lay.root
                    .join("browser-bin/prog")
                    .to_string_lossy()
                    .into_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        let good = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "none",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        assert!(watchdog_state_ok(&lay.session_file, &good));
        // A payload outside the space copy is refused.
        let mut bad_argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                "/tmp/evil".to_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        bad_argv.retain(|word| !word.contains("browser-bin"));
        let bad_program = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "full",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": bad_argv,
        });
        assert!(!watchdog_state_ok(&lay.session_file, &bad_program));
        // A control file inside the sandbox root is refused.
        assert!(!watchdog_state_ok(&lay.root.join("session.json"), &good));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_state_accepts_the_built_in_engine() {
        // The embedded launch the starter builds: this program
        // re-entered once, with the space as its work folder. The
        // watchdog accepts exactly the shapes the starter builds, and
        // nothing else: a substring elsewhere never counts.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-engine-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let exe = std::env::current_exe().unwrap();
        let env = InSandboxEnv {
            work_folder: Some(lay.root.clone()),
            allow_private_network: false,
        };
        let argv = guest_argv_with_env(&exe, &lay, "0123456789abcdef", &env, engine_payload(&exe));
        let session = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "none",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        assert_eq!(watchdog_state_refusal(&lay.session_file, &session), None);
        assert!(watchdog_state_ok(&lay.session_file, &session));
        // One place decides for the starter and the watchdog: the
        // starter's two shapes are the check's two shapes.
        let engine_owned = engine_payload(&exe);
        let engine: Vec<&str> = engine_owned.iter().map(String::as_str).collect();
        assert_eq!(
            browser_launch_of(&engine, &lay.root),
            Some(BrowserLaunch::Engine)
        );
        let shell = browser_args(&lay.root.join("browser-bin/prog"), &lay);
        let words: Vec<&str> = shell.iter().map(String::as_str).collect();
        assert_eq!(
            browser_launch_of(&words, &lay.root),
            Some(BrowserLaunch::Downloaded)
        );
        // Near-misses refuse: another program, an extra word, a renamed
        // flag, a binary outside the space copy.
        for payload in [
            vec!["/tmp/evil", "--wefton-browser-engine"],
            vec![engine[0], "--wefton-browser-engine", "--extra"],
            vec![engine[0], "--wefton-browser-engin"],
            vec!["/tmp/browser-bin/prog", "--headless"],
        ] {
            assert_eq!(browser_launch_of(&payload, &lay.root), None, "{payload:?}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_state_accepts_the_project_work_folder() {
        // The starter narrows the engine to the project's own view
        // for a project page; the watchdog accepts exactly that
        // folder when the session names a project, and the whole
        // space otherwise. A mismatch refuses either way.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-project-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let exe = std::env::current_exe().unwrap();
        let session_for = |work: PathBuf, file_root: Option<String>| {
            let env = InSandboxEnv {
                work_folder: Some(work),
                allow_private_network: false,
            };
            let argv =
                guest_argv_with_env(&exe, &lay, "0123456789abcdef", &env, engine_payload(&exe));
            let mut session = serde_json::json!({
                "space": "space-a",
                "space_root": lay.root.to_string_lossy(),
                "network": "full",
                "cdp_sock": lay.sock.to_string_lossy(),
                "argv": argv,
            });
            if let Some(root) = file_root {
                session["file_root"] = serde_json::json!(root);
            }
            session
        };
        // The project launch the starter builds is accepted.
        let project = session_for(
            engine_work_folder(&lay.root, Some(repo.as_path())),
            Some(repo.to_string_lossy().into_owned()),
        );
        assert_eq!(watchdog_state_refusal(&lay.session_file, &project), None);
        // A wide folder with a project, or a narrowed folder without
        // one, refuses: neither is what the starter would build.
        for session in [
            session_for(lay.root.clone(), Some(repo.to_string_lossy().into_owned())),
            session_for(engine_work_folder(&lay.root, Some(repo.as_path())), None),
        ] {
            assert_eq!(
                watchdog_state_refusal(&lay.session_file, &session),
                Some("the browser profile or work folder is not this space's")
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_watchdog_refusal_is_recorded_at_once() {
        // A watchdog that refuses says why: the reason lands in the
        // session's `start_error`, which the waiting open reads
        // instead of timing out after 30 s.
        let base =
            std::env::temp_dir().join(format!("wefton-browser-refuse-{}", std::process::id()));
        let data = base.join("data");
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.root).unwrap();
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let argv = guest_argv(
            &exe,
            &lay,
            "0123456789abcdef",
            vec![
                "/tmp/evil".to_owned(),
                format!("--user-data-dir={}", lay.profile.display()),
            ],
        );
        let session = serde_json::json!({
            "space": "space-a",
            "space_root": lay.root.to_string_lossy(),
            "network": "full",
            "cdp_sock": lay.sock.to_string_lossy(),
            "argv": argv,
        });
        write_session(&lay.session_file, &session).unwrap();
        assert_eq!(run_watchdog(&lay.session_file), 1);
        let recorded = read_session(&lay.session_file).unwrap();
        let reason = recorded
            .get("start_error")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        assert!(
            reason.contains("neither this program re-entered once nor the space's copy"),
            "the refusal names the cause: {reason}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_owner_death_is_detected() {
        // The watchdog ends the browser when the owning agent process
        // ends: a dead owner (or a reused PID with a new start tick)
        // must read as gone.
        let mut owner = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let start = proc_start_time(owner.id());
        assert!(owner_alive(owner.id() as u64, start));
        assert!(!owner_alive(owner.id() as u64, Some(1)));
        let _ = owner.kill();
        let _ = owner.wait();
        assert!(!owner_alive(owner.id() as u64, start));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unit_prepare_watchdog_launch_keeps_helper_unusable_reason() {
        let sock_dir = Path::new("/tmp/wefton-browser-helper-test");
        let result = prepare_watchdog_launch_with_helper(
            sock_dir,
            vec!["/bin/true".into()],
            false,
            true,
            || {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "missing helper",
                ))
            },
        );
        let reason = result
            .err()
            .expect("missing helper must refuse full-network browser");
        assert_eq!(reason, "shared_network_helper_unusable: missing helper");
    }
}
