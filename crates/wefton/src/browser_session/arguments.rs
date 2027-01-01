use super::*;

/// The environment the sandbox gives the browser: no display, no D-Bus
/// session, no host keyring. `spawn_bwrap` clears the environment, and this
/// list is the self-check that none of the host values can leak back in.
pub fn sandbox_env_keys() -> Vec<(String, String)> {
    vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]
}

pub fn leaks_host_session(env: &[(String, String)]) -> bool {
    env.iter().any(|(key, _)| {
        matches!(
            key.as_str(),
            "DISPLAY"
                | "WAYLAND_DISPLAY"
                | "DBUS_SESSION_BUS_ADDRESS"
                | "XDG_RUNTIME_DIR"
                | "GNOME_KEYRING_CONTROL"
                | "SSH_AUTH_SOCK"
        )
    })
}

/// Arguments of the sandboxed browser. The guest paths equal the host paths
/// because the space dir is bound at the same place inside the sandbox.
/// The program is the first word, exactly as given: no shell is involved
/// anywhere, so no character of the data directory path is ever parsed.
/// When a `libs` dir sits next to the program (hosts without the system
/// browser libraries), the in-sandbox host sets the library path on the
/// program it starts (see [`library_dir`]). Network isolation is the
/// kernel's job (the holder's network namespace), never a browser
/// setting, so no proxy flag appears here.
pub fn browser_args(binary: &Path, lay: &BrowserSpacePaths) -> Vec<String> {
    let mut args = vec![binary.to_string_lossy().into_owned()];
    args.extend([
        "--headless".into(),
        "--disable-gpu".into(),
        "--no-sandbox".into(),
        "--disable-setuid-sandbox".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--hide-scrollbars".into(),
        "--window-size=1280,800".into(),
        // The debugging channel is a pipe inherited by the browser,
        // never a listening port on any interface.
        "--remote-debugging-pipe".into(),
        format!("--user-data-dir={}", lay.profile.display()),
        "about:blank".into(),
    ]);
    args
}

/// What the in-sandbox host sets for its browser child: the folder
/// whose files the built-in engine may open, and whether it may reach
/// private networks. Only engine launches carry these; the downloaded
/// browser ignores them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InSandboxEnv {
    pub work_folder: Option<PathBuf>,
    pub allow_private_network: bool,
}

/// The guest command the holder launches: this same binary in its
/// in-sandbox host mode, which starts the browser with its debugging
/// pipe and forwards the space Unix socket to that pipe. The socket
/// sits in the space's private socket directory, and the per-session
/// token is the handshake a client must present before any debugging
/// byte is forwarded.
pub fn guest_argv(
    exe: &Path,
    lay: &BrowserSpacePaths,
    token: &str,
    browser: Vec<String>,
) -> Vec<String> {
    guest_argv_with_env(exe, lay, token, &InSandboxEnv::default(), browser)
}

/// [`guest_argv`] with the built-in engine's environment: the work
/// folder travels as `--work-folder <dir>`, private-network access as
/// `--allow-private-network`, both ahead of the `--` separator.
pub fn guest_argv_with_env(
    exe: &Path,
    lay: &BrowserSpacePaths,
    token: &str,
    env: &InSandboxEnv,
    browser: Vec<String>,
) -> Vec<String> {
    let mut argv = vec![
        exe.to_string_lossy().into_owned(),
        "--wefton-browser-in-sandbox".into(),
        lay.sock.to_string_lossy().into_owned(),
        token.to_owned(),
    ];
    if let Some(folder) = &env.work_folder {
        argv.push("--work-folder".into());
        argv.push(folder.to_string_lossy().into_owned());
    }
    if env.allow_private_network {
        argv.push("--allow-private-network".into());
    }
    argv.push("--".into());
    argv.extend(browser);
    argv
}

/// The browser words after `--` for the built-in engine: this same
/// program, re-entered once as the browser worker. The starter builds
/// them with this function; the watchdog accepts them with
/// [`browser_launch_of`]. One place decides what a launch looks like
/// for both.
pub fn engine_payload(exe: &Path) -> Vec<String> {
    vec![
        exe.to_string_lossy().into_owned(),
        crate::browser_embedded::ENGINE_FLAG.to_owned(),
    ]
}

/// Which of the two launches the starter builds the words after `--`
/// are: the built-in engine or the downloaded headless shell. Anything
/// else is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BrowserLaunch {
    Engine,
    Downloaded,
}

/// The one decision of what a browser launch looks like, for the
/// starter (which builds it, see [`engine_payload`] and
/// [`browser_args`]) and the watchdog (which accepts it): the built-in
/// engine is exactly this program re-entered once with the one engine
/// argument; the downloaded shell is the copy in this space, first
/// word. Both shapes are matched exactly, never by substring.
pub(super) fn browser_launch_of(payload: &[&str], space_root: &Path) -> Option<BrowserLaunch> {
    if payload.len() == 2
        && std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy() == payload[0])
        && payload[1] == crate::browser_embedded::ENGINE_FLAG
    {
        return Some(BrowserLaunch::Engine);
    }
    let browser_bin = space_root.join("browser-bin");
    if payload
        .first()
        .is_some_and(|first| Path::new(first).starts_with(&browser_bin))
    {
        return Some(BrowserLaunch::Downloaded);
    }
    None
}

/// Split the words after `<sock> <token>` of an in-sandbox host call
/// into its environment options and the browser words after `--`.
/// Anything but the two known options (or a `--work-folder` without
/// its folder) refuses the launch.
pub fn split_in_sandbox_args(
    args: &[std::ffi::OsString],
) -> Option<(InSandboxEnv, Vec<std::ffi::OsString>)> {
    let separator = args.iter().position(|arg| arg.as_os_str() == "--")?;
    let mut env = InSandboxEnv::default();
    let mut index = 0;
    while index < separator {
        match args[index].to_str()? {
            "--work-folder" => {
                index += 1;
                if index >= separator {
                    return None;
                }
                let folder = args[index].to_str()?;
                if folder.is_empty() {
                    return None;
                }
                env.work_folder = Some(PathBuf::from(folder));
            }
            "--allow-private-network" => {
                env.allow_private_network = true;
            }
            _ => return None,
        }
        index += 1;
    }
    Some((env, args[separator + 1..].to_vec()))
}

/// The library directory the in-sandbox host puts on the browser's
/// library path: a real `libs` directory right next to the program.
pub fn library_dir(program: &Path) -> Option<PathBuf> {
    let libs = program.parent()?.join("libs");
    std::fs::symlink_metadata(&libs)
        .is_ok_and(|meta| meta.is_dir())
        .then_some(libs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_browser_args_use_no_shell() {
        // A data directory full of shell syntax, with a libs dir next to
        // the program: the program is still the first word, verbatim,
        // and no shell appears anywhere in the browser command.
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("d$(touch pwned)`id`\"x\"\\y");
        let lay = layout(&data, "space-a", None);
        let program = lay
            .root
            .join("browser-bin/chrome-headless-shell-linux64/chrome-headless-shell");
        std::fs::create_dir_all(program.parent().unwrap().join("libs")).unwrap();
        let args = browser_args(&program, &lay);
        assert_eq!(args[0], program.to_string_lossy());
        assert!(
            !args
                .iter()
                .any(|arg| arg == "/bin/sh" || arg == "-c" || arg.contains("$@")),
            "{args:?}"
        );
        assert_eq!(
            library_dir(&program),
            Some(program.parent().unwrap().join("libs"))
        );
        assert!(!base.path().join("pwned").exists());
        // The library dir must be a real directory, never a link.
        let other = base.path().join("other/chrome-headless-shell");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(base.path(), other.parent().unwrap().join("libs")).unwrap();
        assert_eq!(library_dir(&other), None);
    }

    #[test]
    fn unit_sandbox_env_has_no_host_session() {
        // Self-check: reaching the host display or D-Bus. The sandbox
        // environment must never carry those host values.
        let env = sandbox_env_keys();
        assert!(!leaks_host_session(&env));
        assert!(leaks_host_session(&[("DISPLAY".into(), ":0".into())]));
        assert!(leaks_host_session(&[(
            "DBUS_SESSION_BUS_ADDRESS".into(),
            "unix:path=/run/user/1000/bus".into()
        )]));
    }

    #[test]
    fn unit_browser_args_use_space_profile() {
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let args = browser_args(Path::new("/space/browser-bin/chrome-headless-shell"), &lay);
        assert!(args.iter().any(|arg| arg.contains("--user-data-dir=")));
        // The debugging channel is a pipe: no listening port anywhere.
        assert!(args.iter().any(|arg| arg == "--remote-debugging-pipe"));
        assert!(
            !args.iter().any(|arg| arg.contains("remote-debugging-port")),
            "no debugging port may be opened: {args:?}"
        );
        // Isolation is the kernel's job: no proxy flag may appear.
        assert!(
            !args.iter().any(|arg| arg.contains("proxy")),
            "browser flags must not carry network enforcement: {args:?}"
        );
        assert!(!args.iter().any(|arg| arg.contains("/home/")));
    }

    #[test]
    fn unit_guest_argv_wraps_browser() {
        // The guest is this binary's in-sandbox host around the browser
        // command, with the debugging socket inside the space.
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let argv = guest_argv(
            Path::new("/opt/wefton"),
            &lay,
            "0123456789abcdef",
            vec!["/space/browser-bin/prog".into(), "--headless".into()],
        );
        assert_eq!(argv[0], "/opt/wefton");
        assert_eq!(argv[1], "--wefton-browser-in-sandbox");
        assert!(argv[2].ends_with("cdp.sock"), "{argv:?}");
        assert_eq!(argv[3], "0123456789abcdef");
        assert_eq!(argv[4], "--");
        assert_eq!(argv[5], "/space/browser-bin/prog");
    }

    #[test]
    fn unit_engine_env_round_trips_through_guest_argv() {
        // The engine's file and network rule travels ahead of the `--`
        // separator and parses back; the browser words stay untouched.
        let data = Path::new("/tmp/wefton-data");
        let lay = layout(data, "project-a", None);
        let env = InSandboxEnv {
            work_folder: Some(PathBuf::from("/space/root")),
            allow_private_network: true,
        };
        let argv = guest_argv_with_env(
            Path::new("/opt/wefton"),
            &lay,
            "token",
            &env,
            vec!["/opt/wefton".into(), "--wefton-browser-engine".into()],
        );
        assert_eq!(argv[1], "--wefton-browser-in-sandbox");
        let rest: Vec<std::ffi::OsString> =
            argv[4..].iter().map(std::ffi::OsString::from).collect();
        let (parsed, browser) = split_in_sandbox_args(&rest).expect("options parse");
        assert_eq!(parsed, env);
        assert_eq!(
            browser,
            vec![
                std::ffi::OsString::from("/opt/wefton"),
                std::ffi::OsString::from("--wefton-browser-engine"),
            ]
        );
        // The default carries no options: the old shape still parses.
        let plain = guest_argv(
            Path::new("/opt/wefton"),
            &lay,
            "token",
            vec!["/space/prog".into()],
        );
        let rest: Vec<std::ffi::OsString> =
            plain[4..].iter().map(std::ffi::OsString::from).collect();
        let (parsed, browser) = split_in_sandbox_args(&rest).expect("plain shape parses");
        assert_eq!(parsed, InSandboxEnv::default());
        assert_eq!(browser, vec![std::ffi::OsString::from("/space/prog")]);
    }

    #[test]
    fn unit_in_sandbox_args_refuse_unknown_options() {
        let words = |items: &[&str]| {
            items
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        // Unknown options, a missing folder, and a missing separator
        // all refuse the launch.
        assert!(split_in_sandbox_args(&words(&["--", "/prog"])).is_some());
        assert!(split_in_sandbox_args(&words(&["--other", "--", "/prog"])).is_none());
        assert!(split_in_sandbox_args(&words(&["--work-folder", "--", "/prog"])).is_none());
        assert!(split_in_sandbox_args(&words(&["--work-folder"])).is_none());
        assert!(split_in_sandbox_args(&words(&["/prog"])).is_none());
        assert!(split_in_sandbox_args(&[]).is_none());
        let (parsed, _) = split_in_sandbox_args(&words(&[
            "--work-folder",
            "/space/root",
            "--allow-private-network",
            "--",
            "/prog",
        ]))
        .expect("both options parse");
        assert_eq!(
            parsed.work_folder,
            Some(PathBuf::from("/space/root")),
            "work folder parses"
        );
        assert!(parsed.allow_private_network, "private network parses");
    }
}
