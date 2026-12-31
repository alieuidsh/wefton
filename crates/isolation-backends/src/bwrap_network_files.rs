use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Bind network configuration read-only, including targets outside the system mounts.
///
/// The turn launch already binds /etc as a system mount. A caller without an
/// /etc mount (the login probe) also needs each file bound at its own path:
/// binding at a path already covered by the /etc mount makes bubblewrap fail
/// to create the file there when the path is a symlink.
pub fn bind(command: &mut Command) -> io::Result<()> {
    bind_inner(command, false, Path::canonicalize, Path::read_link)
}

/// Like [`bind`], plus each file bound read-only at its own path.
pub fn bind_at_paths(command: &mut Command) -> io::Result<()> {
    bind_inner(command, true, Path::canonicalize, Path::read_link)
}

fn bind_inner(
    command: &mut Command,
    at_paths: bool,
    resolve: impl Fn(&Path) -> io::Result<PathBuf>,
    read_link: impl Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<()> {
    for path in ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"] {
        let target = match resolve(Path::new(path)) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if at_paths {
                    command.args(["--ro-bind-try", path, path]);
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        // /etc is mounted intact in a turn. Preserve the host's /var/run
        // hop without binding either host directory into the synthetic root.
        // A missing link or a plain file simply skips the hop, keeping the
        // previous behavior on hosts without this layout.
        if !at_paths && path == "/etc/resolv.conf" && target.starts_with("/run") {
            let via_var_run =
                read_link(Path::new(path)).is_ok_and(|link| link.starts_with("/var/run"));
            let var_run_is_run =
                resolve(Path::new("/var/run")).is_ok_and(|real| real == Path::new("/run"));
            if via_var_run && var_run_is_run {
                command.args(["--symlink", "/run", "/var/run"]);
            }
        }
        if !super::SYSTEM_BINDS
            .iter()
            .any(|root| target.starts_with(root))
        {
            if !std::fs::metadata(&target)?.is_file()
                || std::env::home_dir().is_some_and(|home| {
                    !crate::host_red_list::projection_allowed(
                        &home.to_string_lossy(),
                        None,
                        &target,
                    )
                })
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            command.arg("--ro-bind").arg(&target).arg(&target);
        }
        if at_paths {
            command.args(["--ro-bind-try", path, path]);
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn pmg40_resolver_chain_reaches_original_path() {
    const RESOLVER: &str = "/etc/resolv.conf";
    const ALIAS: &str = "/var/run/systemd/resolve/stub-resolv.conf";
    const REAL: &str = "/run/systemd/resolve/stub-resolv.conf";
    for at_paths in [true, false] {
        let mut command = Command::new("bwrap");
        if !at_paths {
            for root in ["/etc", "/run/systemd/resolve"] {
                assert!(super::SYSTEM_BINDS.contains(&root));
                command.args(["--ro-bind", root, root]);
            }
        }
        bind_inner(
            &mut command,
            at_paths,
            |path| {
                if path == Path::new(RESOLVER) {
                    Ok(REAL.into())
                } else if path == Path::new("/var/run") {
                    Ok("/run".into())
                } else {
                    Ok(path.to_path_buf())
                }
            },
            |_| Ok(ALIAS.into()),
        )
        .unwrap();
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        let has = |mount: [&str; 3]| args.windows(3).any(|w| w == mount);
        let direct = has(["--ro-bind-try", RESOLVER, RESOLVER]);
        assert_eq!(direct, at_paths);
        let endpoint = if direct {
            Path::new(REAL).to_path_buf()
        } else {
            assert!(has(["--ro-bind", "/etc", "/etc"]));
            let link = args
                .windows(3)
                .find(|w| w[0] == "--symlink" && w[2] == "/var/run")
                .expect("guest /etc/resolv.conf points into missing /var/run");
            Path::new(link[1]).join(Path::new(ALIAS).strip_prefix("/var/run").unwrap())
        };
        assert_eq!(endpoint, Path::new(REAL));
        if !direct {
            assert!(has([
                "--ro-bind",
                "/run/systemd/resolve",
                "/run/systemd/resolve"
            ]));
        }
    }
}

#[cfg(test)]
#[test]
fn pmg40_plain_resolver_needs_no_hop() {
    // A regular file (not a symlink) must not fail the turn bind and must
    // not add the alias hop.
    let mut command = Command::new("bwrap");
    bind_inner(
        &mut command,
        false,
        |_| Ok(Path::new("/run/systemd/resolve/stub-resolv.conf").to_path_buf()),
        |_| Err(io::Error::new(io::ErrorKind::InvalidInput, "not a link")),
    )
    .expect("plain resolver file binds without the hop");
    let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
    assert!(!args.contains(&"/var/run"));
}

#[cfg(test)]
#[test]
fn pmg40_network_file_layouts() {
    let dir = crate::test_scratch::Scratch::new("network-target").unwrap();
    let external = dir.as_ref().join("resolver");
    std::fs::write(&external, []).unwrap();
    for endpoint in [
        Path::new("/etc/resolv.conf"),
        Path::new("/run/systemd/resolve/resolv.conf"),
        &external,
    ] {
        for at_paths in [false, true] {
            let mut command = Command::new("bwrap");
            bind_inner(
                &mut command,
                at_paths,
                |path| {
                    if path == Path::new("/etc/resolv.conf") {
                        Ok(endpoint.into())
                    } else {
                        Ok(path.into())
                    }
                },
                |_| Ok(endpoint.into()),
            )
            .unwrap();
            let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
            assert!(!args.contains(&"/var/run"));
            let file = endpoint.to_str().unwrap();
            assert_eq!(
                args.windows(3).any(|w| w == ["--ro-bind", file, file]),
                endpoint == external
            );
            for path in ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"] {
                assert_eq!(
                    args.windows(3).any(|w| w == ["--ro-bind-try", path, path]),
                    at_paths
                );
            }
        }
    }
}
