use super::*;

/// Limits of one confined git process: address space, size of any file it writes,
/// processor seconds, no core files. The caller adds a wall-clock limit and an output cap.
#[cfg(target_os = "linux")]
pub(super) const LIMITS: [&str; 4] = [
    "--as=4294967296",
    "--fsize=4294967296",
    "--cpu=120",
    "--core=0",
];
/// Large files are treated as binary and packs are mapped in small windows, so that a
/// small repository cannot make git expand it all in memory.
#[cfg(target_os = "linux")]
pub(super) const SIZE_SETTINGS: [&str; 4] = [
    "core.bigFileThreshold=64m",
    "core.packedGitWindowSize=32m",
    "core.packedGitLimit=512m",
    "repack.updateServerInfo=false",
];
/// Hands the filter to bubblewrap on descriptor 9 through a file that is gone before it starts.
#[cfg(target_os = "linux")]
pub(super) const WITH_FILTER: &str = concat!(
    "f=$(mktemp) && printf \"$1\" >\"$f\" && exec 9<\"$f\" && rm -f \"$f\" ",
    "&& shift && exec \"$@\"; exit 126"
);
/// The environment a repository git command sees: the caller's `GIT_*`,
/// locale and language (so an ordinary call honors a repository
/// redirect), with the machine's and the person's settings pinned away
/// (so a redirecting config is ignored). One recipe serves the sandbox
/// and the direct fallback, so the two paths can never disagree.
#[cfg(target_os = "linux")]
pub(super) fn kept_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut kept: BTreeMap<String, String> = env
        .iter()
        .filter(|(key, _)| {
            key.starts_with("GIT_") || key.starts_with("LC_") || key.as_str() == "LANG"
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    for (key, value) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/tmp"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_ATTR_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ] {
        kept.insert(key.into(), value.into());
    }
    for key in [
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "GIT_EXTERNAL_DIFF",
        "GIT_PAGER",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PROXY_COMMAND",
        "GIT_EXEC_PATH",
        "GIT_CONFIG_PARAMETERS",
    ] {
        kept.remove(key);
    }
    kept
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;

    /// The door covers the exe-relative scratch (`tempfile::tempdir_in`
    /// of the binary's own folder, below `<target>/<profile>/deps`) as
    /// well as the system temp folder, and the ref writer shares that
    /// scope; anywhere else stays shut.
    #[test]
    fn door_roots_cover_exe_scratch_for_git_and_writer() {
        let exe = std::env::current_exe().unwrap();
        let deps = exe.parent().unwrap();
        assert_eq!(deps.file_name().unwrap(), "deps");
        let probe = deps.join(format!("hostgitb-door-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&probe);
        std::fs::create_dir_all(&probe).unwrap();
        assert!(below_test_temp(&probe), "exe scratch must be doored");
        assert!(
            ref_writer_may_run_direct(&probe),
            "writer shares the door scope"
        );
        std::fs::remove_dir_all(&probe).unwrap();
        let outside = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(!below_test_temp(outside), "sources stay shut");
        assert!(
            !ref_writer_may_run_direct(outside),
            "writer stays shut outside"
        );
    }

    #[test]
    fn fallback_env_keeps_caller_path_and_pins() {
        let env = BTreeMap::from([
            (
                "PATH".to_string(),
                "relative:/opt/x/bin:/usr/bin".to_string(),
            ),
            ("HOME".to_string(), "/test-home/person".to_string()),
            ("GIT_SOME".to_string(), "kept".to_string()),
        ]);
        let kept = fallback_env(&env);
        // The caller's absolute folders answer, in order; the relative
        // one, read from a folder an agent may have written, does not.
        assert_eq!(kept["PATH"], "/opt/x/bin:/usr/bin");
        assert_eq!(kept["GIT_SOME"], "kept");
        // Every other pin stays.
        assert_eq!(kept["HOME"], "/tmp");
        assert_eq!(kept["GIT_CONFIG_GLOBAL"], "/dev/null");
        assert_eq!(kept["GIT_CONFIG_NOSYSTEM"], "1");
        // Without a usable caller path the scrubbed default stands.
        let rel = fallback_env(&BTreeMap::from([(
            "PATH".to_string(),
            "relative".to_string(),
        )]));
        assert_eq!(rel["PATH"], "/usr/local/bin:/usr/bin:/bin");
        let missing = fallback_env(&BTreeMap::new());
        assert_eq!(missing["PATH"], "/usr/local/bin:/usr/bin:/bin");
    }

    /// A scratch folder beside the worktree, outside the test's temp
    /// folder: removed by the caller.
    fn outside_temp(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf();
        let dir = root.join(format!("hostgitfix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        dir.canonicalize().unwrap()
    }

    /// Without a sandbox a repository command is refused with the one
    /// sentence naming bubblewrap and the repair.
    #[test]
    fn no_sandbox_refuses_a_repository_command() {
        let outside = outside_temp("refused");
        let repo = outside.join("repo");
        let error = repo_direct_with(false, &repo, &["status"]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let refusal = error.to_string();
        for text in [
            "cannot run git in",
            "bubblewrap",
            "sudo apt update && sudo apt install bubblewrap",
            "AppArmor",
            "wefton setup",
        ] {
            assert!(refusal.contains(text), "{text}: {refusal}");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// Test builds keep the direct way below cargo's per-test-target
    /// scratch folder too, so fixtures addressed through
    /// `CARGO_TARGET_TMPDIR` run where bubblewrap cannot start.
    #[test]
    fn no_sandbox_keeps_the_test_door_below_target_tmp() {
        let Some(tmp) = option_env!("CARGO_TARGET_TMPDIR") else {
            eprintln!("SKIP: no CARGO_TARGET_TMPDIR at compile time");
            return;
        };
        let base = Path::new(tmp).join(format!("hostgitfix-doortarget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        let prepared = repo_direct_with(false, &base.join("repo"), &["status"]).unwrap();
        assert_neutered_direct(&prepared);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Test builds keep the direct way below the test's own temporary
    /// folder, so the suite runs where bubblewrap cannot start.
    #[test]
    fn no_sandbox_keeps_the_test_door_below_temp() {
        let base = folder("doortemp");
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        let repo = base.join("repo");
        let prepared = repo_direct_with(false, &repo, &["status"]).unwrap();
        assert_neutered_direct(&prepared);
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(words.contains(&"--no-pager".to_string()), "{words:?}");
        assert!(words.contains(&"diff.external=".to_string()), "{words:?}");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Commands that read no repository, and a folder only wefton has
    /// just written, stay direct without a sandbox.
    #[test]
    fn no_sandbox_keeps_repository_free_commands_direct() {
        // A global setting read: untouched, as before.
        let prepared = repo_direct_with(
            false,
            Path::new("/"),
            &["config", "--global", "--get", "user.name"],
        )
        .unwrap();
        assert!(!prepared.confined);
        assert_eq!(prepared.program, "git");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert_eq!(words, vec!["config", "--global", "--get", "user.name"]);
        // A folder only wefton fills: the neutral direct way, once
        // it holds a repository.
        let base = folder("doorfill");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let prepared = repo_direct_with(false, &fresh, &["status"]).unwrap();
        assert!(!prepared.confined);
        assert_eq!(prepared.env["GIT_CONFIG_GLOBAL"], "/dev/null");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words.contains(&"core.hooksPath=/dev/null".to_string()),
            "{words:?}"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
