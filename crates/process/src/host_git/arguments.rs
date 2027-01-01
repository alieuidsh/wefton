use super::*;

/// Where the git command starts among its arguments: past `-C`, `-c` and other options.
#[cfg(target_os = "linux")]
pub(super) fn command_at(args: &[OsString]) -> usize {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "-C" || word == "-c" {
            at += 2;
        } else if word.to_string_lossy().starts_with('-') {
            at += 1;
        } else {
            break;
        }
    }
    at.min(args.len())
}

/// The short list of commands proven to start no program a repository names: removing a
/// worktree by force, which only deletes. Everything else is confined.
#[cfg(target_os = "linux")]
pub(super) fn runs_nothing(args: &[OsString]) -> bool {
    let rest = &args[command_at(args)..];
    rest.len() > 2 && rest[0] == "worktree" && rest[1] == "remove" && rest[2] == "--force"
}

/// Whether the call reads another repository as a remote: `fetch`, `clone`,
/// `pull` and `ls-remote` name a source repository besides the one they run
/// in. Decided by the subcommand alone, past leading options, never by
/// where any word points. The caller confines such a call whenever a
/// sandbox starts, so a fill `fetch` takes the sandbox whatever its
/// source path is spelled like.
#[cfg(target_os = "linux")]
pub(super) fn reads_another_repository(args: &[OsString]) -> bool {
    use wefton_execution_ports::process::git_subcommand_at;
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    refs.get(at).is_some_and(|subcommand| {
        matches!(subcommand, &"fetch" | &"clone" | &"pull" | &"ls-remote")
    })
}

/// Flags of the creating commands that take a value: the value is
/// never the created folder, even when it is an absolute path that is
/// not there (`--template /elsewhere`, `-c include.path=/file`).
#[cfg(target_os = "linux")]
const CREATION_VALUE_FLAGS: &[&str] = &[
    "-C",
    "-c",
    "--config",
    "--git-dir",
    "--work-tree",
    "--template",
    "--separate-git-dir",
    "--reference",
    "--reference-if-able",
    "--bundle-uri",
    "-b",
    "-B",
    "--branch",
    "-o",
    "--origin",
    "--depth",
    "--shared",
    "--object-format",
    "-j",
    "--jobs",
    "--filter",
    "--upload-pack",
];

/// The folder a creating command names outside the workspace, if it
/// names one: `clone <src> <dir>`, `worktree add <dir>`, `init <dir>`.
/// Binding the workspace manufactures its parent chain inside the
/// sandbox, so without a bind the creation would land in the
/// sandbox's scratch and vanish on exit: success with no effect. The
/// answer is made on the host and bound in, so the creation lands
/// where it was asked. `None` when the target is inside the workspace
/// (already bound writable), already there (the argument binds cover
/// it), or not named (a lone source, a detached revision, a flag value).
#[cfg(target_os = "linux")]
pub(super) fn creation_target(args: &[OsString], cwd: &Path, root: &Path) -> Option<PathBuf> {
    let rest = args.get(command_at(args)..)?;
    let command = rest.first()?.to_string_lossy();
    let (words, wants_last) = match command.as_ref() {
        "clone" => (rest.get(1..)?, true),
        "worktree" if rest.get(1).is_some_and(|word| word == "add") => (rest.get(2..)?, false),
        "init" => (rest.get(1..)?, false),
        _ => return None,
    };
    let mut positionals: Vec<&OsString> = Vec::new();
    let mut detached = false;
    let mut skip_value = false;
    let mut only_positional = false;
    for word in words {
        if skip_value {
            skip_value = false;
            continue;
        }
        if only_positional {
            positionals.push(word);
            continue;
        }
        let text = word.to_string_lossy();
        if text == "--" {
            only_positional = true;
        } else if text == "--detach" {
            detached = true;
        } else if text.starts_with('-') && text.len() > 1 {
            if CREATION_VALUE_FLAGS.contains(&text.as_ref()) {
                skip_value = true;
            } else if !text.starts_with("--")
                && let Some(bundle) = text.strip_prefix('-')
            {
                // A short bundle (`-qb branch`): only a value-taking
                // flag takes the next word, and only when last, since
                // anything after it is its attached value (`-qbmain`).
                for (at, flag) in bundle.char_indices() {
                    if ['b', 'B', 'o', 'j', 'c', 'C'].contains(&flag) {
                        skip_value = bundle[at + flag.len_utf8()..].is_empty();
                        break;
                    }
                }
            }
        } else {
            positionals.push(word);
        }
    }
    if wants_last && positionals.len() < 2 {
        // `clone <src>`: the folder defaults into the start folder.
        return None;
    }
    if detached && positionals.len() < 2 {
        // `worktree add --detach <rev>`: the only word is a revision.
        return None;
    }
    let spelled = if wants_last {
        positionals.last()?
    } else {
        positionals.first()?
    };
    let path = PathBuf::from(spelled);
    let absolute = lexical(&if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    });
    if absolute.starts_with(root) || absolute.exists() {
        return None;
    }
    Some(absolute)
}

/// in particular the person's identity stays readable without confining `/`.
/// Anything with a repository scope (`--local`, `--worktree`, `--file`)
/// stays confined.
#[cfg(target_os = "linux")]
pub(super) fn reads_no_repository(args: &[OsString]) -> bool {
    let rest = &args[command_at(args)..];
    if rest.first().is_none_or(|command| command != "config") {
        return false;
    }
    let has = |flag: &str| rest.iter().any(|arg| arg == flag);
    let has_repo_scope = has("--local")
        || has("--worktree")
        || has("--file")
        || rest.iter().any(|arg| {
            let text = arg.to_string_lossy();
            text.starts_with("--file=") || text == "-f"
        });
    (has("--global") || has("--system")) && !has_repo_scope
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    fn creation_outside_the_workspace_is_made_and_bound() {
        fn bound(prepared: &HostGit, flag: &str, path: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && pair[1] == path.as_os_str() && pair[2] == path.as_os_str()
            })
        }
        let usable = sandboxed();
        let outside = folder("outside-create");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::new();
        // `worktree add` into a sibling: made on the host, bound in.
        // The bundled `-qb` is the form the maintenance fixtures use.
        let sibling = outside.join("wt-new");
        let prepared = host_git(
            &repo,
            ["worktree", "add", "-qb", "x", sibling.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert!(sibling.is_dir(), "the target is made on the host");
            assert!(bound(&prepared, "--bind", &sibling), "{:?}", prepared.args);
        } else {
            assert!(!sibling.exists(), "no sandbox, no pre-creation");
        }
        // An attached bundle value takes nothing after it.
        let sibling2 = outside.join("wt-attached");
        host_git(
            &repo,
            ["worktree", "add", "-qbx", sibling2.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(sibling2.is_dir());
        }
        // A long flag ending in a short value letter takes nothing.
        let sibling3 = outside.join("wt-long");
        let src3 = outside.join("src3");
        std::fs::create_dir_all(src3.join(".git")).unwrap();
        host_git(
            &repo,
            [
                "clone",
                "--filter=b",
                src3.to_str().unwrap(),
                sibling3.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(sibling3.is_dir());
        }
        // `clone <src>` alone names no target: the source is never made.
        let missing = outside.join("missing-src");
        host_git(
            &repo,
            ["clone", missing.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!missing.exists());
        // `clone <src> <dir>` binds the target.
        let src = outside.join("src");
        std::fs::create_dir_all(src.join(".git")).unwrap();
        let cloned = outside.join("cloned");
        let prepared = host_git(
            &repo,
            ["clone", src.to_str().unwrap(), cloned.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(cloned.is_dir());
            assert!(bound(&prepared, "--bind", &cloned), "{:?}", prepared.args);
        }
        // A `-c` value is never a target, even absolute and missing.
        let flag = outside.join("flag-value");
        let target = outside.join("target");
        host_git(
            &repo,
            [
                "-c",
                &format!("include.path={}", flag.display()),
                "worktree",
                "add",
                target.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!flag.exists());
        if usable {
            assert!(target.is_dir());
        }
        // A `--template` value is never made either.
        let template = outside.join("template");
        let target2 = outside.join("target2");
        host_git(
            &repo,
            [
                "clone",
                "--template",
                template.to_str().unwrap(),
                src.to_str().unwrap(),
                target2.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!template.exists());
        if usable {
            assert!(target2.is_dir());
        }
        // A detached revision is not a target.
        let rev = outside.join("v1-abs");
        host_git(
            &repo,
            ["worktree", "add", "--detach", rev.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!rev.exists());
        // Inside the workspace git creates it itself: nothing to make.
        let inside = repo.join("sub");
        host_git(
            &repo,
            ["worktree", "add", inside.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!inside.exists());
        // Missing parents are made whole, as git makes them.
        let deep = outside.join("worktrees/p/wt-deep");
        let prepared = host_git(
            &repo,
            ["worktree", "add", "-qb", "d", deep.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(deep.is_dir());
            assert!(bound(&prepared, "--bind", &deep), "{:?}", prepared.args);
        } else {
            assert!(!deep.exists());
        }
        // A link in the parents is covered under both spellings.
        let pointed = outside.join("pointed");
        std::fs::create_dir(&pointed).unwrap();
        std::os::unix::fs::symlink(&pointed, outside.join("link")).unwrap();
        let through = outside.join("link/wt-link");
        let prepared = host_git(
            &repo,
            ["worktree", "add", through.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(pointed.join("wt-link").is_dir());
            assert!(
                bound(&prepared, "--bind", &pointed.join("wt-link")),
                "{:?}",
                prepared.args
            );
            assert!(
                prepared.args.windows(3).any(|pair| {
                    pair[0] == "--bind"
                        && pair[1] == pointed.join("wt-link").as_os_str()
                        && pair[2] == through.as_os_str()
                }),
                "{:?}",
                prepared.args
            );
        }
        // What is already there is left to git, which refuses loudly.
        let file = outside.join("blocked");
        std::fs::write(&file, b"x").unwrap();
        host_git(
            &repo,
            ["worktree", "add", file.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        // What cannot be made is refused with its name, never silently lost.
        use std::os::unix::fs::PermissionsExt;
        let locked = outside.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        if usable {
            assert!(
                host_git(
                    &repo,
                    ["worktree", "add", locked.join("wt").to_str().unwrap()],
                    &env,
                    &GitRepo::wefton_made()
                )
                .is_err()
            );
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// The way is chosen by what the call is: `fetch`, `clone`, `pull`
    /// and `ls-remote` read another repository, past any leading
    /// option. Anything that only touches the folder it runs in is not
    /// one of them.
    #[test]
    fn remote_reading_calls_are_named_by_their_subcommand() {
        let of = |args: &[&str]| {
            reads_another_repository(&args.iter().map(OsString::from).collect::<Vec<_>>())
        };
        for args in [
            vec!["fetch", "--quiet", "--", "/src", "HEAD"],
            vec!["-c", "a=b", "fetch", "/src"],
            vec!["-C", "/tmp", "clone", "--", "/src", "."],
            vec!["pull", "--ff-only", "/src"],
            vec!["ls-remote", "/src", "HEAD"],
        ] {
            assert!(of(&args), "{args:?}");
        }
        for args in [
            vec!["init"],
            vec!["status"],
            vec!["diff", "HEAD"],
            vec!["checkout", "-B", "main", "HEAD"],
            vec!["--version"],
            vec!["config", "--local", "a.b", "c"],
        ] {
            assert!(!of(&args), "{args:?}");
        }
    }

    /// Whether the prepared command took the neutral filling way:
    /// `GIT_TEMPLATE_DIR` is set only there (neither the sandbox nor the
    /// test door sets it, and these tests pass no caller environment).
    fn took_neutral(prepared: &HostGit) -> bool {
        prepared.env.contains_key("GIT_TEMPLATE_DIR")
    }

    /// A fill `fetch` from a data folder never takes the neutral way,
    /// whatever its source path is spelled like: with a sandbox it is
    /// confined by its subcommand alone, without one the word scan
    /// refuses it and the test door answers below the test's temp
    /// folder, carrying the shared transport pins (classes 1 and 2
    /// together).
    #[test]
    fn fill_fetch_with_equals_source_stays_off_neutral() {
        let base = folder("fillfetch");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&tricky).unwrap();
        let head = "0".repeat(40);
        let source = tricky.to_str().unwrap().to_owned();
        let args = ["fetch", "--quiet", "--no-tags", "--", &source, &head];
        // Without a sandbox, below the test's temp folder: the neutered
        // test door, never the neutral way, with the fetch transport
        // pins on it.
        let prepared = repo_direct_with(false, &fresh, &args).unwrap();
        assert!(!prepared.confined, "door answers below temp");
        assert!(
            !took_neutral(&prepared),
            "fetch is not neutral: {:?}",
            prepared.args
        );
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words.contains(&"protocol.git.allow=never".to_string()),
            "transport pins on the direct arm: {words:?}"
        );
        // With a sandbox: confined, and the `=` source is bound in, so
        // the confined fetch can read it.
        let prepared = repo_direct_with(true, &fresh, &args).unwrap();
        assert!(prepared.confined, "fetch is confined: {:?}", prepared.args);
        assert!(!took_neutral(&prepared), "fetch is not neutral");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words
                .windows(3)
                .any(|trio| (trio[0] == "--ro-bind" || trio[0] == "--bind")
                    && Path::new(&trio[1]) == lexical(&tricky)
                    && trio[1] == trio[2]),
            "`=` source bound: {words:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Behind the remote-reading family, the word scan still refuses the
    /// neutral way for an absolute data-folder path outside the filling
    /// folder, judged whole: a `=` in the path hides nothing.
    #[test]
    fn word_scan_judges_absolute_paths_whole() {
        let base = folder("wordscan");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&tricky).unwrap();
        let source = tricky.to_str().unwrap().to_owned();
        // Not a remote-reading call: the word scan decides, and the `=`
        // spelling must not pass it.
        let prepared = repo_direct_with(false, &fresh, &["upload-pack", &source]).unwrap();
        assert!(!prepared.confined, "door answers below temp");
        assert!(
            !took_neutral(&prepared),
            "`=` path is not neutral: {:?}",
            prepared.args
        );
        let plain = data.join("seats").join("a");
        let source = plain.to_str().unwrap().to_owned();
        let prepared = repo_direct_with(false, &fresh, &["upload-pack", &source]).unwrap();
        assert!(
            !took_neutral(&prepared),
            "plain path is not neutral: {:?}",
            prepared.args
        );
        // A relative word is no path out: the neutral way stays.
        let prepared = repo_direct_with(false, &fresh, &["status"]).unwrap();
        assert!(
            took_neutral(&prepared),
            "status stays neutral: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Class 1 at its call site: a fill `fetch` from a `file://` source
    /// is confined by its subcommand alone. No word scan can catch that
    /// spelling (it is not an absolute path), so without the subcommand
    /// rule the fetch takes the neutral filling way instead.
    #[test]
    fn fill_fetch_file_url_source_confined_by_subcommand() {
        let base = folder("fileurl");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("seats").join("a");
        let source = format!("file://{}", tricky.display());
        let head = "0".repeat(40);
        let args = ["fetch", "--quiet", "--no-tags", "--", &source, &head];
        let prepared = repo_direct_with(true, &fresh, &args).unwrap();
        assert!(
            prepared.confined,
            "file:// fetch is confined: {:?}",
            prepared.args
        );
        assert!(
            !took_neutral(&prepared),
            "file:// fetch never takes neutral: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A confined fetch from a linked worktree binds the worktree's admin
    /// folder and common folder read-only, so confined git reads what
    /// host git would.
    #[test]
    fn confined_fetch_binds_a_linked_sources_admin_and_common() {
        let base = folder("linkedbind");
        let (_main, common, wt) = seat_fixture(&base);
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let source = wt.to_str().unwrap().to_owned();
        let head = "0".repeat(40);
        let prepared =
            repo_direct_with(true, &fresh, &["fetch", "--quiet", "--", &source, &head]).unwrap();
        assert!(prepared.confined, "fetch is confined");
        let admin = common.join("worktrees").join("wt");
        for (flag, path) in [
            ("--ro-bind", wt.as_path()),
            ("--ro-bind", admin.as_path()),
            ("--ro-bind", common.as_path()),
        ] {
            assert!(
                has_bind(&prepared, flag, path),
                "{flag} {}: {:?}",
                path.display(),
                prepared.args
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// End to end with a real sandbox: a fill `fetch` from a source
    /// path that holds `=` runs confined and reads its source there.
    /// Skipped where no sandbox starts.
    #[test]
    fn fill_fetch_with_equals_source_runs_confined() {
        if !sandboxed() {
            eprintln!("SKIP: bubblewrap unusable on this machine");
            return;
        }
        if !Path::new("/usr/bin/git").is_file() {
            eprintln!("SKIP: no /usr/bin/git on this machine");
            return;
        }
        let base = folder("fillfetchrun");
        let data = base.join("data");
        let src = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let fixture = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?} failed");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        fixture(&src, &["init", "-q", "-b", "main"]);
        fixture(&src, &["config", "user.name", "t"]);
        fixture(&src, &["config", "user.email", "t@e.i"]);
        fixture(&src, &["config", "commit.gpgsign", "false"]);
        std::fs::write(src.join("file.txt"), "fetch me\n").unwrap();
        fixture(&src, &["add", "file.txt"]);
        fixture(&src, &["commit", "-qm", "src"]);
        let sha = fixture(&src, &["rev-parse", "HEAD"]);
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        let repo = GitRepo::wefton_made();
        // Bound run of a prepared command: only this child is ended.
        let run = |prepared: HostGit| {
            let mut child = prepared
                .command(&fresh)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let start = std::time::Instant::now();
            loop {
                match child.try_wait().unwrap() {
                    Some(_) => return child.wait_with_output().unwrap(),
                    None => {
                        if start.elapsed() > std::time::Duration::from_secs(60) {
                            let _ = child.kill();
                            let _ = child.wait();
                            panic!("prepared git did not finish within 60s");
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        };
        let output = run(host_git(
            &fresh,
            ["init", "--quiet", "--template="],
            &BTreeMap::new(),
            &repo,
        )
        .unwrap());
        assert!(output.status.success(), "init failed");
        let fetch = host_git(
            &fresh,
            [
                "fetch",
                "--quiet",
                "--no-tags",
                "--",
                src.to_str().unwrap(),
                &sha,
            ],
            &BTreeMap::new(),
            &repo,
        )
        .unwrap();
        assert!(fetch.confined, "fetch is confined: {:?}", fetch.args);
        let output = run(fetch);
        assert!(
            output.status.success(),
            "confined fetch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output =
            run(host_git(&fresh, ["rev-parse", "FETCH_HEAD"], &BTreeMap::new(), &repo).unwrap());
        let _ = std::fs::remove_dir_all(&base);
        assert!(output.status.success(), "rev-parse failed");
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), sha);
    }

    /// The remote-reading family takes the sandbox whenever one
    /// starts, decided by the subcommand alone — even for a source
    /// outside every data folder. Without a sandbox the word scan
    /// still governs, so a fill from outside the data folders keeps
    /// the neutral way there.
    #[test]
    fn remote_reading_family_is_confined_with_a_sandbox() {
        let base = folder("remotefamily");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let source = src.to_str().unwrap().to_owned();
        let head = "0".repeat(40);
        for args in [
            vec!["fetch", "--quiet", "--", source.as_str(), head.as_str()],
            vec!["clone", "--no-checkout", "--", source.as_str(), "."],
            vec!["pull", "--ff-only", source.as_str()],
            vec!["ls-remote", source.as_str(), "HEAD"],
        ] {
            let prepared = repo_direct_with(true, &fresh, &args).unwrap();
            assert!(
                prepared.confined,
                "{args:?} is confined: {:?}",
                prepared.args
            );
            let prepared = repo_direct_with(false, &fresh, &args).unwrap();
            assert!(
                took_neutral(&prepared),
                "{args:?} stays neutral without a sandbox: {:?}",
                prepared.args
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
