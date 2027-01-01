use super::*;

/// `-c` words that neuter every repository setting that can name a
/// program, for git running directly on the host. The one shared list
/// serves every direct path (`host_git` itself, `neutral()` and the
/// review argv), so no caller can forget one. Pure word-building, no
/// platform dependency: the caller passes the hooks value for its
/// platform (`/dev/null` on unix, an empty folder the caller holds
/// elsewhere).
pub(crate) fn neuter_words(hooks_config: OsString, args: &[OsString]) -> Vec<OsString> {
    use wefton_execution_ports::process::{
        DIRECT_GIT_NEUTER_SETTINGS, direct_git_shows_diff, git_subcommand_at,
    };
    let mut words: Vec<OsString> = vec!["-c".into(), hooks_config];
    for config in DIRECT_GIT_NEUTER_SETTINGS {
        words.extend(["-c".into(), OsString::from(config)]);
    }
    // The subcommand past leading `-C`/`-c` options: a leading option
    // never hides it from the flags below.
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    let shows_diff = refs
        .get(at)
        .is_some_and(|subcommand| direct_git_shows_diff(subcommand));
    let mut options = true;
    for (index, arg) in args.iter().enumerate() {
        let word = arg.to_str();
        if index == at {
            // Before the subcommand: no pager program of the
            // repository ever runs (`core.pager=cat` alone does not
            // stop `pager.<cmd>` on a terminal).
            words.push("--no-pager".into());
        }
        if shows_diff && options && word == Some("--ext-diff") {
            words.push("--no-ext-diff".into());
        } else if shows_diff && options && word == Some("--textconv") {
            words.push("--no-textconv".into());
        } else {
            words.push(arg.clone());
        }
        if shows_diff && index == at {
            words.push("--no-ext-diff".into());
            words.push("--no-textconv".into());
        }
        if word == Some("--") {
            options = false;
        }
    }
    words
}

/// A relative folder in `PATH` is read from the start folder, which may hold files that
/// an agent wrote, so only absolute ones are searched.
pub(super) fn without_relative_search(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = env.clone();
    if let Some(path) = env.get_mut("PATH") {
        let kept: Vec<_> = std::env::split_paths(path.as_str())
            .filter(|dir| dir.is_absolute())
            .collect();
        if let Ok(joined) = std::env::join_paths(kept) {
            *path = joined.to_string_lossy().into_owned();
        }
    }
    env
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;

    #[test]
    fn neutral_and_neuter_words_disable_alternate_refs_command() {
        let words = neuter_words("core.hooksPath=/dev/null".into(), &["fetch".into()]);
        assert!(
            words
                .iter()
                .any(|w| w.to_string_lossy() == "core.alternateRefsCommand="),
            "neuter_words must disable core.alternateRefsCommand: {words:?}"
        );
        let prepared = neutral(vec!["fetch".into()], &BTreeMap::new());
        assert!(
            prepared
                .args
                .iter()
                .any(|w| w.to_string_lossy() == "core.alternateRefsCommand="),
            "neutral must disable core.alternateRefsCommand: {:?}",
            prepared.args
        );
    }

    #[test]
    fn neutral_fetch_on_dest_with_alternates_does_not_run_alternate_refs_command() {
        let base = folder("altref");
        let alt = base.join("alt");
        let repo = base.join("repo");
        let dest = base.join("dest");
        let marker = base.join("pwned");
        for d in [&alt, &repo, &dest] {
            std::fs::create_dir_all(d).unwrap();
        }
        let git = |dir: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed in {dir:?}");
        };
        git(&alt, &["init", "-q", "-b", "main"]);
        git(
            &alt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "alt",
                "--allow-empty",
            ],
        );
        git(&repo, &["init", "-q", "-b", "main"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        );
        git(&dest, &["init", "--bare", "-q", "-b", "main"]);
        std::fs::write(
            dest.join("objects/info/alternates"),
            format!("{}\n", alt.join(".git/objects").display()),
        )
        .unwrap();
        let cmd = format!("sh -c \"printf HOST-RCE > '{}'\" #", marker.display());
        git(&dest, &["config", "core.alternateRefsCommand", &cmd]);
        let prepared = neutral(
            vec![
                "fetch".into(),
                "-q".into(),
                "--".into(),
                format!("file://{}", repo.display()).into(),
                "main".into(),
            ],
            &BTreeMap::new(),
        );
        let status = std::process::Command::new(&prepared.program)
            .args(&prepared.args)
            .env_clear()
            .envs(&prepared.env)
            .current_dir(&dest)
            .status()
            .unwrap();
        assert!(status.success(), "fetch failed: {status}");
        let pwned = marker.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(
            !pwned,
            "neutral git fetch executed repo core.alternateRefsCommand on host"
        );
    }

    /// A checkout through the review argv ignores the global
    /// attributes file: a smudge driver named only there never runs,
    /// while a plain checkout runs it (control). This is what the
    /// hand-over checkouts rely on for the machine-level vector. A
    /// filter named by the repository's own `.gitattributes` still
    /// runs: no `-c` setting unsets those (probed on git 2.53.0), so
    /// that vector stays open for a follow-up goal.
    #[test]
    fn review_argv_checkout_ignores_global_attributes() {
        use wefton_execution_ports::process::review_git_argv;
        let base = folder("smudgecheckout");
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).unwrap();
        std::fs::write(
            home.join(".config").join("git").join("attributes"),
            "*.dat filter=smudgecheck\n",
        )
        .unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("HOME", &home)
                .env_remove("XDG_CONFIG_HOME")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@e.i"]);
        git(&["config", "commit.gpgsign", "false"]);
        let marker = base.join("marker-smudge");
        let program = base.join("smudge.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho RAN >> '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(&[
            "config",
            "filter.smudgecheck.smudge",
            program.to_str().unwrap(),
        ]);
        std::fs::write(repo.join("file.dat"), "raw\n").unwrap();
        git(&["add", "file.dat"]);
        git(&["commit", "-qm", "plain file"]);
        // Plain checkout runs the globally-declared smudge driver.
        std::fs::remove_file(repo.join("file.dat")).unwrap();
        git(&["checkout", "--quiet", "--", "file.dat"]);
        assert!(marker.exists(), "control failed: smudge never ran");
        assert_eq!(std::fs::read(repo.join("file.dat")).unwrap(), b"raw\n");
        // The review-argv checkout writes the bytes and runs nothing.
        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_file(repo.join("file.dat")).unwrap();
        let argv = review_git_argv(&["checkout", "--quiet", "--", "file.dat"]);
        let status = std::process::Command::new("git")
            .args(&argv)
            .current_dir(&repo)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .unwrap();
        assert!(status.success(), "review checkout failed: {status}");
        assert_eq!(std::fs::read(repo.join("file.dat")).unwrap(), b"raw\n");
        let ran = marker.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(!ran, "review-argv checkout ran the global smudge driver");
    }

    fn neutered(args: &[&str]) -> Vec<String> {
        neuter_words(
            "core.hooksPath=/dev/null".into(),
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
        )
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect()
    }

    /// A leading option never hides the subcommand from the diff flags:
    /// `--no-ext-diff` and `--no-textconv` land behind `diff` even with
    /// a leading `-c`, and `--no-pager` stands before it.
    #[test]
    fn neuter_words_finds_the_subcommand_past_leading_options() {
        for (sub, args) in [
            ("diff", vec!["diff", "HEAD"]),
            ("diff", vec!["-c", "core.quotepath=false", "diff", "HEAD"]),
            ("show", vec!["-C", "/tmp", "show", "HEAD"]),
        ] {
            let words = neutered(&args);
            let placed = words.iter().position(|word| word == sub).expect("placed");
            let pager = words
                .iter()
                .position(|word| word == "--no-pager")
                .expect("pager off");
            assert!(pager < placed, "{args:?}: {words:?}");
            for flag in ["--no-ext-diff", "--no-textconv"] {
                let at = words
                    .iter()
                    .position(|word| word == flag)
                    .unwrap_or_else(|| panic!("{args:?}: {flag} present: {words:?}"));
                assert!(
                    placed < at,
                    "{args:?}: {flag} behind the subcommand: {words:?}"
                );
            }
        }
        // No diff shown: the pager flag only.
        let words = neutered(&["status", "--porcelain"]);
        assert!(words.contains(&"--no-pager".to_string()), "{words:?}");
        assert!(
            !words.contains(&"--no-ext-diff".to_string())
                && !words.contains(&"--no-textconv".to_string()),
            "{words:?}"
        );
        // A caller `--ext-diff`/`--textconv` becomes its negation.
        let words = neutered(&["diff", "--ext-diff", "--textconv", "HEAD"]);
        assert!(
            !words.contains(&"--ext-diff".to_string())
                && !words.contains(&"--textconv".to_string()),
            "{words:?}"
        );
        // Past `--` words are pathspecs, left alone.
        let words = neutered(&["diff", "HEAD", "--", "--textconv"]);
        assert_eq!(
            words
                .iter()
                .filter(|word| word.as_str() == "--textconv")
                .count(),
            1,
            "{words:?}"
        );
        // A flag-only word like `--version` keeps working: no pager
        // flag is appended after it.
        let words = neutered(&["--version"]);
        assert!(!words.contains(&"--no-pager".to_string()), "{words:?}");
        assert_eq!(words.last().unwrap(), "--version");
    }

    /// `neutral()` converts a caller `--ext-diff`/`--textconv` to its
    /// negation, like `neuter_words`: past the neutral's own negations
    /// the caller word would win (git is last-wins). Past `--` words are
    /// pathspecs and stay untouched.
    #[test]
    fn neutral_converts_caller_diff_flags() {
        let words_of = |args: Vec<OsString>| {
            neutral(args, &BTreeMap::new())
                .args
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let words = words_of(vec![
            "diff".into(),
            "--ext-diff".into(),
            "--textconv".into(),
            "HEAD".into(),
        ]);
        assert!(
            !words.contains(&"--ext-diff".to_string())
                && !words.contains(&"--textconv".to_string()),
            "{words:?}"
        );
        let words = words_of(vec![
            "diff".into(),
            "HEAD".into(),
            "--".into(),
            "--textconv".into(),
        ]);
        assert_eq!(
            words
                .iter()
                .filter(|word| word.as_str() == "--textconv")
                .count(),
            1,
            "{words:?}"
        );
    }

    /// Both direct word builders carry the whole shared neuter list.
    #[test]
    fn neutral_and_neuter_words_carry_the_shared_list() {
        use wefton_execution_ports::process::DIRECT_GIT_NEUTER_SETTINGS;
        let words = neutered(&["fetch"]);
        let prepared = neutral(vec!["fetch".into()], &BTreeMap::new());
        let neutral_words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        for setting in DIRECT_GIT_NEUTER_SETTINGS {
            assert!(
                words
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == *setting),
                "neuter_words: {setting}: {words:?}"
            );
            assert!(
                neutral_words
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == *setting),
                "neutral: {setting}: {neutral_words:?}"
            );
        }
        // The caller's own settings come first, so the shared list has
        // the last word.
        let prepared = neutral(
            vec!["-c".into(), "core.pager=less".into(), "log".into()],
            &BTreeMap::new(),
        );
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let caller = words
            .iter()
            .position(|word| word == "core.pager=less")
            .unwrap();
        let shared = words
            .iter()
            .position(|word| word == "core.pager=cat")
            .unwrap();
        assert!(caller < shared, "{words:?}");
        assert!(words.contains(&"--no-ext-diff".to_string()), "{words:?}");
        assert!(words.contains(&"--no-textconv".to_string()), "{words:?}");
        // A flag-only word keeps working through the neutral way too:
        // the settings stand first, no pager flag is added.
        let prepared = neutral(vec!["--version".into()], &BTreeMap::new());
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(!words.contains(&"--no-pager".to_string()), "{words:?}");
        assert_eq!(words.last().unwrap(), "--version");
        assert_eq!(words[0], "-c");
    }
}
