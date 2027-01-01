use super::*;

/// The `git` the caller would start: resolved on the host through the
/// caller's own search path, absolute folders only (a relative folder
/// is read from the start folder, which may hold an agent's writing).
/// The sandbox starts it by absolute path, with the file itself bound
/// read-only; its folder is never bound. `None` when no `git` resolves:
/// the sandbox then says `git` and the scrubbed path answers, as before.
#[cfg(target_os = "linux")]
fn caller_git(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let path = env.get("PATH")?;
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(GIT_PROGRAM);
        // A file, or a link to one; a folder never runs, and what is
        // not executable fails loudly at the start, as under a shell.
        if candidate.is_file() {
            return Some(lexical(&candidate));
        }
    }
    None
}

/// The system git a caller git that does not start inside falls back to.
#[cfg(target_os = "linux")]
pub(super) const SYSTEM_GIT: &str = "/usr/bin/git";

/// How long the inside-start probe may take: `git --version` answers in
/// milliseconds; a hung wrapper falls back instead of hanging the caller.
#[cfg(target_os = "linux")]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Whether a caller git under `dir` needs no bind: under the workspace
/// or under the system folders the sandbox covers already.
#[cfg(target_os = "linux")]
fn caller_git_covered(dir: &Path, root: &Path) -> bool {
    dir.starts_with(root)
        || ["/usr", "/bin", "/lib", "/lib64", "/etc/alternatives"]
            .iter()
            .any(|prefix| dir.starts_with(prefix))
}

/// The read-only binds a caller git outside the covered folders needs:
/// the file itself by its spelled and its real path, plus the
/// `<prefix>/libexec/git-core`, `<prefix>/lib` and `<prefix>/share/git-core`
/// folders that exist when the real path is `<prefix>/bin/git` (a
/// Homebrew, conda or nix git). Never the folder that holds the file,
/// and never a prefix at or above the person's home: a git beside the
/// person's own files gets its file only.
#[cfg(target_os = "linux")]
fn caller_git_ro_binds(spelled: &Path, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut binds = vec![spelled.to_path_buf()];
    let real = std::fs::canonicalize(spelled).unwrap_or_else(|_| spelled.to_path_buf());
    if real != *spelled {
        binds.push(real.clone());
    }
    let prefix = if real.file_name().is_some_and(|name| name == "git")
        && let Some(bin) = real.parent()
        && bin.file_name().is_some_and(|name| name == "bin")
    {
        bin.parent()
    } else {
        None
    };
    let Some(prefix) = prefix else {
        return binds;
    };
    let home = env
        .get("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| std::fs::canonicalize(&home).unwrap_or(home));
    // At or above the home the prefix stays out; below it its library
    // folders are bound read-only. Without a usable home there is no
    // prefix bind at all: the probe below then decides.
    if !home
        .as_deref()
        .is_some_and(|home| !home.starts_with(prefix))
    {
        return binds;
    }
    for dir in ["libexec/git-core", "lib", "share/git-core"] {
        let path = prefix.join(dir);
        if path.symlink_metadata().is_ok() {
            binds.push(path);
        }
    }
    binds
}

/// What the inside-start probe is remembered by: the real path plus the
/// size and time of the file, so a replaced git is looked at again.
#[cfg(target_os = "linux")]
#[derive(Hash, PartialEq, Eq)]
struct ProbeKey {
    real: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
}

#[cfg(target_os = "linux")]
static PROBE_ONCE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<ProbeKey, bool>>,
> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn probe_seen() -> &'static std::sync::Mutex<std::collections::HashMap<ProbeKey, bool>> {
    PROBE_ONCE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// The system-call filter bytes as octal escapes for the shell
/// wrapper, shared by the confined command and the probe below.
#[cfg(target_os = "linux")]
fn filter_octal() -> String {
    wefton_foundation::seccomp_filter::program()
        .iter()
        .map(|byte| format!("\\{byte:03o}"))
        .collect()
}

/// Whether that git starts inside a sandbox shaped like the git one:
/// the same mounts, the same pinned environment, the same system-call
/// filter, the same mark and the same resource limits, but no
/// workspace and no caller settings. Looked at once per process per
/// path, size and time; both answers are kept.
#[cfg(target_os = "linux")]
fn caller_git_starts_inside(spelled: &Path, binds: &[PathBuf]) -> bool {
    let real = std::fs::canonicalize(spelled).unwrap_or_else(|_| spelled.to_path_buf());
    if let Ok(meta) = std::fs::metadata(&real) {
        let key = ProbeKey {
            real,
            size: meta.len(),
            modified: meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
        };
        if let Ok(guard) = probe_seen().lock()
            && let Some(seen) = guard.get(&key)
        {
            return *seen;
        }
        let starts = probe_git_inside(bwrap_program(), spelled, binds);
        if let Ok(mut guard) = probe_seen().lock() {
            guard.insert(key, starts);
        }
        return starts;
    }
    probe_git_inside(bwrap_program(), spelled, binds)
}

/// Run `<spelled> --version` inside a sandbox shaped like the git one.
/// Any failure to start, any nonzero exit and any timeout answer
/// `false`. Launched like the confined command itself (shell wrapper,
/// filter on descriptor 9, mark, resource limits), so the wall's
/// kernel signs hold for it too. The caller-git check passes its git
/// (and falls back to the system git on `false`); the usable check
/// passes `/usr/bin/true`, which the shape binds from the system
/// folders, so the probe and the launch cannot disagree about what
/// "can sandbox" means.
/// Only options that bubblewrap 0.6.1 (Ubuntu 22.04) knows: `--size` is
/// newer, and one unknown option refuses every git call. `LIMITS` holds
/// what git may use.
#[cfg(target_os = "linux")]
fn probe_git_inside(bwrap: &str, spelled: &Path, binds: &[PathBuf]) -> bool {
    let filter = filter_octal();
    if filter.is_empty() {
        return false;
    }
    let mut args: Vec<OsString> = [
        "--new-session",
        "--unshare-all",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/usr",
        "/usr",
    ]
    .map(OsString::from)
    .into();
    for dir in [
        "/bin",
        "/lib",
        "/lib64",
        "/etc/alternatives",
        "/etc/ld.so.cache",
    ] {
        args.extend([OsString::from("--ro-bind-try"), dir.into(), dir.into()]);
    }
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(OsString::from));
    for bind in binds {
        args.extend([
            OsString::from("--ro-bind"),
            bind.as_os_str().to_owned(),
            bind.as_os_str().to_owned(),
        ]);
    }
    args.extend([OsString::from("--chdir"), OsString::from("/tmp")]);
    args.push(OsString::from("--clearenv"));
    for (key, value) in [("PATH", "/usr/local/bin:/usr/bin:/bin"), ("HOME", "/tmp")] {
        args.extend([
            OsString::from("--setenv"),
            OsString::from(key),
            OsString::from(value),
        ]);
    }
    for word in wefton_contracts::sandbox_role::sandbox_mark_argv() {
        args.push(word.into());
    }
    args.extend(["--seccomp", "9", "--", "/usr/bin/prlimit"].map(OsString::from));
    args.extend(LIMITS.map(OsString::from));
    args.extend([
        OsString::from("--"),
        spelled.as_os_str().to_owned(),
        OsString::from("--version"),
    ]);
    let mut shell: Vec<OsString> = vec![
        "-c".into(),
        WITH_FILTER.into(),
        "wefton-git".into(),
        filter.into(),
        bwrap.into(),
    ];
    shell.extend(args);
    let mut command = std::process::Command::new("/bin/sh");
    let mut child = match command
        .args(&shell)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() > PROBE_TIMEOUT {
                    // Our own probe child only, through its own handle.
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => return false,
        }
    }
}

/// The git word and its extra read-only binds: covered (workspace or
/// system) needs no bind and no probe, as before; elsewhere the file
/// and its prefix libraries are bound read-only, and a git that does
/// not start inside falls back to the system one. With no system git
/// either the command is refused, naming the file and what to do.
/// `system_git` is [`SYSTEM_GIT`] in production, injected in tests.
#[cfg(target_os = "linux")]
pub(super) fn resolve_caller_git(
    env: &BTreeMap<String, String>,
    root: &Path,
    system_git: &Path,
) -> io::Result<(Option<PathBuf>, Vec<PathBuf>)> {
    let resolved = caller_git(env);
    let Some(spelled) = resolved else {
        return Ok((None, Vec::new()));
    };
    if spelled
        .parent()
        .is_none_or(|dir| caller_git_covered(dir, root))
    {
        return Ok((Some(spelled), Vec::new()));
    }
    let binds = caller_git_ro_binds(&spelled, env);
    if caller_git_starts_inside(&spelled, &binds) {
        return Ok((Some(spelled), binds));
    }
    if system_git.is_file() {
        return Ok((Some(system_git.to_path_buf()), Vec::new()));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "cannot run {}: it does not start in the git sandbox and {} is missing; install the system git",
            spelled.display(),
            system_git.display()
        ),
    ))
}

/// A setting read that touches no repository: `git config --global ...` or
/// `git config --system ...` without a repository scope. It reads the
/// person's or the machine's settings only, so there is nothing to confine;
/// The bubblewrap program `confine` would use: the system one when
/// present, else whatever `bwrap` names on the search path. One
/// function serves the probe and the launch, so they cannot disagree.
#[cfg(target_os = "linux")]
fn bwrap_program() -> &'static str {
    ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap_or("bwrap")
}

/// Whether `program` can actually sandbox a git command: it answers
/// `--version` as bubblewrap (a silent stand-in that just exits zero
/// does not; compared by output, not by exit code alone), and it runs
/// a sandbox shaped like the confined git one to a clean exit. A bare
/// `bwrap --ro-bind / /` is not enough: a box that runs that shape but
/// refuses the namespaces, the filter or the limits the git shape
/// needs would confine every git command only to fail it, so git runs
/// directly there instead.
#[cfg(target_os = "linux")]
fn bubblewrap_usable_at(program: &str) -> bool {
    let version = std::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(version) = version else {
        return false;
    };
    if !version.status.success() || !String::from_utf8_lossy(&version.stdout).contains("bubblewrap")
    {
        return false;
    }
    probe_git_inside(program, Path::new("/usr/bin/true"), &[])
}

/// Whether bubblewrap on this machine can actually sandbox a command,
/// probed once per process. Tests pin both answers: confinement where
/// it can, the bubblewrap refusal where it cannot.
#[cfg(target_os = "linux")]
pub fn bubblewrap_usable() -> bool {
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *USABLE.get_or_init(|| bubblewrap_usable_at(bwrap_program()))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    fn caller_git_resolution() {
        let outside = folder("outside-gitres");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        std::fs::write(shim.join("git"), b"#!/bin/sh\nexit 0\n").unwrap();
        let env = |path: &str| BTreeMap::from([("PATH".to_string(), path.to_string())]);
        // First absolute match wins, in order.
        assert_eq!(
            caller_git(&env(&format!("{}:/usr/bin:/bin", shim.display()))).as_deref(),
            Some(shim.join("git").as_path())
        );
        // Relative folders never answer, even first: with nothing
        // absolute behind them there is no answer at all.
        assert_eq!(caller_git(&env("shim:/nonexistent-dir-zz")), None);
        // Missing folders are skipped.
        assert_eq!(
            caller_git(&env("/nonexistent-dir-zz:/usr/bin:/bin")).as_deref(),
            if Path::new("/usr/bin/git").is_file() {
                Some(Path::new("/usr/bin/git"))
            } else if Path::new("/bin/git").is_file() {
                Some(Path::new("/bin/git"))
            } else {
                None
            }
        );
        // A folder named `git` is not a program.
        let shadow = outside.join("shadow");
        std::fs::create_dir_all(shadow.join("git")).unwrap();
        assert_eq!(
            caller_git(&env(&format!("{}:{}", shadow.display(), shim.display()))).as_deref(),
            Some(shim.join("git").as_path())
        );
        // Nothing usable: no answer at all.
        assert_eq!(caller_git(&env("relative-only")), None);
        assert_eq!(caller_git(&env("/nonexistent-dir-zz")), None);
        assert_eq!(caller_git(&BTreeMap::new()), None);
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn confined_starts_caller_git_by_absolute_path() {
        fn git_word(prepared: &HostGit) -> &std::ffi::OsStr {
            let mut word = None;
            for pair in prepared.args.windows(2) {
                if pair[0] == "--" {
                    word = Some(pair[1].as_os_str());
                }
            }
            word.unwrap()
        }
        fn bound_as(prepared: &HostGit, flag: &str, path: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && pair[1] == path.as_os_str() && pair[2] == path.as_os_str()
            })
        }
        use std::os::unix::fs::PermissionsExt;
        fn bound_under(prepared: &HostGit, flag: &str, dir: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && Path::new(&pair[1]).starts_with(dir) && pair[1] == pair[2]
            })
        }
        // The probe runs the shim, so it must be startable.
        fn script(path: &Path, text: &[u8]) {
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let usable = sandboxed();
        let outside = folder("outside-callergit");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        script(&shim.join("git"), b"#!/bin/sh\nexit 0\n");
        // A caller wrapper first on the path: started confined by its
        // absolute path, the file itself read-only; its folder is
        // never bound, writable or otherwise.
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert_eq!(git_word(&prepared), shim.join("git").as_os_str());
            assert!(
                !bound_under(&prepared, "--bind", &shim),
                "{:?}",
                prepared.args
            );
            assert!(
                bound_as(&prepared, "--ro-bind", &shim.join("git")),
                "{:?}",
                prepared.args
            );
        }
        // A `<prefix>/bin/git` with its libraries beside it: the file
        // and the library folders that exist are bound read-only, never
        // the folder that holds the file.
        let prefix = outside.join("prefix");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        script(&prefix.join("bin/git"), b"#!/bin/sh\nexit 0\n");
        for dir in ["libexec/git-core", "lib", "share/git-core"] {
            std::fs::create_dir_all(prefix.join(dir)).unwrap();
        }
        let home = outside.join("home");
        std::fs::create_dir(&home).unwrap();
        let brewed = BTreeMap::from([
            (
                "PATH".to_string(),
                format!("{}:/usr/bin:/bin", prefix.join("bin").display()),
            ),
            ("HOME".to_string(), home.display().to_string()),
        ]);
        let prepared = host_git(&repo, ["status"], &brewed, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert_eq!(git_word(&prepared), prefix.join("bin/git").as_os_str());
            for dir in ["libexec/git-core", "lib", "share/git-core"] {
                assert!(
                    bound_as(&prepared, "--ro-bind", &prefix.join(dir)),
                    "{dir}: {:?}",
                    prepared.args
                );
            }
            assert!(
                !bound_as(&prepared, "--bind", &prefix.join("bin"))
                    && !bound_under(&prepared, "--bind", &prefix),
                "{:?}",
                prepared.args
            );
        }
        // A prefix at the home stays out: the file alone is bound.
        let athome = outside.join("athome");
        std::fs::create_dir_all(athome.join("bin")).unwrap();
        script(&athome.join("bin/git"), b"#!/bin/sh\nexit 0\n");
        std::fs::create_dir_all(athome.join("lib")).unwrap();
        let homed = BTreeMap::from([
            (
                "PATH".to_string(),
                format!("{}:/usr/bin:/bin", athome.join("bin").display()),
            ),
            ("HOME".to_string(), athome.display().to_string()),
        ]);
        let prepared = host_git(&repo, ["status"], &homed, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert!(
                bound_as(&prepared, "--ro-bind", &athome.join("bin/git")),
                "{:?}",
                prepared.args
            );
            assert!(
                !bound_as(&prepared, "--ro-bind", &athome.join("lib")),
                "{:?}",
                prepared.args
            );
        }
        // The system git: no extra bind, it is covered already.
        if Path::new("/usr/bin/git").is_file() {
            let system = BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
            let prepared = host_git(&repo, ["status"], &system, &GitRepo::wefton_made()).unwrap();
            if usable {
                assert_eq!(git_word(&prepared), "/usr/bin/git");
                assert!(
                    !bound_as(&prepared, "--bind", Path::new("/usr/bin"))
                        && !bound_as(&prepared, "--ro-bind", Path::new("/usr/bin/git")),
                    "{:?}",
                    prepared.args
                );
            }
        }
        // A git that does not start inside falls back to the system
        // one; with no system git the refusal names the file.
        let broken = outside.join("broken");
        std::fs::create_dir(&broken).unwrap();
        script(&broken.join("git"), b"#!/bin/sh\nexit 3\n");
        let stale = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", broken.display()),
        )]);
        if Path::new("/usr/bin/git").is_file() {
            let prepared = host_git(&repo, ["status"], &stale, &GitRepo::wefton_made()).unwrap();
            if usable {
                assert_eq!(git_word(&prepared), "/usr/bin/git");
                assert!(
                    !bound_under(&prepared, "--bind", &broken)
                        && !bound_under(&prepared, "--ro-bind", &broken),
                    "{:?}",
                    prepared.args
                );
            }
        } else {
            let error = host_git(&repo, ["status"], &stale, &GitRepo::wefton_made()).unwrap_err();
            let text = error.to_string();
            assert!(
                text.contains(&broken.join("git").display().to_string())
                    && text.contains("install the system git"),
                "{text}"
            );
        }
        // Nothing resolves: the word stays `git`, as before.
        let missing = BTreeMap::from([("PATH".to_string(), "/nonexistent-dir-zz".to_string())]);
        let prepared = host_git(&repo, ["status"], &missing, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert_eq!(git_word(&prepared), "git");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn caller_git_refusal_names_the_file_and_the_remedy() {
        use std::os::unix::fs::PermissionsExt;
        let outside = folder("outside-refusal");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        let git = shim.join("git");
        std::fs::write(&git, b"#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        // No system git to fall back to: one sentence naming the file
        // and saying what to do.
        let error =
            resolve_caller_git(&env, &repo, Path::new("/nonexistent-dir-zz/git")).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains(&shim.join("git").display().to_string()),
            "{text}"
        );
        assert!(text.contains("install the system git"), "{text}");
        assert!(!text.contains('\n'), "{text}");
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn bubblewrap_probe_rejects_what_cannot_sandbox() {
        use std::os::unix::fs::PermissionsExt;
        // Missing entirely.
        assert!(!bubblewrap_usable_at("/nonexistent-dir-zz/bwrap"));
        // A silent stand-in that just exits zero is not bubblewrap: the
        // probe compares the version output, not the exit code alone.
        let dir = folder("probe");
        for (name, script) in [
            ("silent.sh", "#!/bin/sh\nexit 0\n"),
            ("loud.sh", "#!/bin/sh\necho not-bwrap\nexit 0\n"),
            ("failing.sh", "#!/bin/sh\nexit 1\n"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                !bubblewrap_usable_at(path.to_str().unwrap()),
                "{name} must not count as usable"
            );
        }
        // A box that answers `--version` and runs a bare sandbox but
        // refuses the namespaces the git shape needs: the probe must
        // say unusable, or every confined git command fails there
        // (setup's evidence git went red in the gate this way, green
        // on main where git runs directly).
        let partial = dir.join("partial.sh");
        std::fs::write(
            &partial,
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo \"bubblewrap 0.11.1\"; exit 0; fi\n\
             for word in \"$@\"; do\n\
             if [ \"$word\" = \"--unshare-all\" ]; then echo \"bwrap: unshare failed: Operation not permitted\" >&2; exit 1; fi\n\
             done\n\
             exit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !bubblewrap_usable_at(partial.to_str().unwrap()),
            "partial.sh must not count as usable"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Ubuntu 22.04 ships bubblewrap 0.6.1. An option it does not know
    /// refused every git call there, so no project could be opened.
    #[test]
    fn real_iso_git_box_starts_with_the_bubblewrap_of_ubuntu_22_04() {
        use std::os::unix::fs::PermissionsExt;
        let real = wefton_test_bwrap();
        let dir = folder("oldbwrap");
        let old = dir.join("old-bwrap.sh");
        std::fs::write(
            &old,
            format!(
                "#!/bin/sh\n\
                 for word in \"$@\"; do case \"$word\" in\n\
                 --) break;;\n\
                 --size|--disable-userns|--assert-userns-disabled|--overlay*|--tmp-overlay|--ro-overlay|--argv|--level-prefix|--add-seccomp-fd)\n\
                 echo \"bwrap: Unknown option $word\" >&2; exit 1;;\n\
                 esac; done\n\
                 exec {real} \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bubblewrap_usable_at(&real), "needs a real bubblewrap");
        assert!(bubblewrap_usable_at(old.to_str().unwrap()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn wefton_test_bwrap() -> String {
        ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
            .into_iter()
            .find(|path| Path::new(path).exists())
            .expect("bubblewrap is installed where real_iso_ tests run")
            .to_owned()
    }
}
