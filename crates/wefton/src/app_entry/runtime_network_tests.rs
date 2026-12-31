#[cfg(target_os = "linux")]
use super::*;

#[cfg(target_os = "linux")]
fn network_binds(args: &[String]) -> Vec<Vec<String>> {
    let paths = ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"];
    args.windows(3)
        .filter(|w| w[0].starts_with("--ro-bind") && paths.contains(&w[1].as_str()) && w[1] == w[2])
        .map(|w| w.to_vec())
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn network_probe_matches_turn_network_file_binds() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    // The stand-in takes the place of the user scope systemd would
    // confirm: the sealed shape is asserted without needing one.
    let unsealed = launch
        .probe_command_unsealed(
            "/runtime",
            None,
            None,
            &["login", "--status"],
            Some(Path::new("/fixture/login")),
            true,
        )
        .expect("a probe command builds without a scope");
    let probe =
        BubblewrapRuntimeLaunch::seal_probe_command_in(unsealed, &super::probe_stand_in()).unwrap();
    let probe_args: Vec<_> = probe
        .as_scoped_command()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let turn_args = wefton_isolation_backends::bwrap_launch::scoped_mounts(
        Path::new("/work"),
        None,
        Path::new("/helper"),
        true,
        &[],
        Path::new("/work"),
    )
    .unwrap();
    let expected: Vec<Vec<String>> = ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"]
        .iter()
        .map(|path| vec!["--ro-bind-try".into(), (*path).into(), (*path).into()])
        .collect();
    // The turn has both files through the entries of its /etc plus any
    // canonical target outside it; the probe has no /etc, so it carries each
    // file at its own path itself.
    for path in ["/etc/resolv.conf", "/etc/ssl/certs"] {
        assert!(turn_args.iter().any(|arg| arg == path), "{path}");
    }
    assert_eq!(network_binds(&probe_args), expected);
    for path in ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"] {
        if let Ok(target) = Path::new(path).canonicalize() {
            let target = target.to_string_lossy();
            let bind = ["--ro-bind", target.as_ref(), target.as_ref()];
            assert_eq!(
                probe_args.windows(3).any(|w| w == bind),
                turn_args.windows(3).any(|w| w == bind)
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn offline_probe_has_no_network_file_binds() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    let unsealed = launch
        .probe_command_unsealed("/runtime", None, None, &["--version"], None, false)
        .expect("a probe command builds without a scope");
    let probe =
        BubblewrapRuntimeLaunch::seal_probe_command_in(unsealed, &super::probe_stand_in()).unwrap();
    let args: Vec<_> = probe
        .as_scoped_command()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(network_binds(&args).is_empty());
    for path in ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"] {
        if let Ok(target) = Path::new(path).canonicalize() {
            let target = target.to_string_lossy();
            assert!(
                !args
                    .windows(3)
                    .any(|w| w == ["--ro-bind", target.as_ref(), target.as_ref()])
            );
        }
    }
    assert!(args.iter().any(|arg| arg == "--unshare-net"));
}

// Bubblewrap and its procfs bind are Linux-only.
#[cfg(target_os = "linux")]
#[test]
fn sandbox_command_has_isolation_and_pinned_bind() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    // The stand-in takes the place of the user scope systemd would
    // confirm: the sealed shape is asserted without needing one.
    let command = {
        let unsealed = launch
            .probe_command_unsealed(
                "/proc/123/fd/9",
                None,
                Some(Path::new("/tmp/out")),
                &["--version"],
                None,
                false,
            )
            .expect("a probe command builds without a scope");
        BubblewrapRuntimeLaunch::seal_probe_command_in(unsealed, &super::probe_stand_in())
            .expect("the sandbox command seals on this host")
    };
    let args: Vec<_> = command
        .as_scoped_command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    for flag in ["--unshare-net", "--unshare-pid", "--clearenv"] {
        assert!(args.iter().any(|arg| arg == flag));
    }
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", "/proc/123/fd/9", GUEST])
    );
    assert!(args.windows(3).any(|w| w == ["--bind", "/tmp/out", "/out"]));
    // The scope wrap adds the user bus address on Linux only.
    if cfg!(target_os = "linux") {
        let envs: Vec<_> = command.as_scoped_command().get_envs().collect();
        assert_eq!(envs.len(), 1, "{envs:?}");
        assert_eq!(envs[0].0, std::ffi::OsStr::new("XDG_RUNTIME_DIR"));
    } else {
        assert!(command.as_scoped_command().get_envs().next().is_none());
    }
}
