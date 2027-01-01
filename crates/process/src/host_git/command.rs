use super::*;

/// A prepared git command: the program to start, its arguments and its whole environment.
#[derive(Debug)]
pub struct HostGit {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: BTreeMap<String, String>,
    pub confined: bool,
    /// The sandbox's filter, open until the command has started.
    #[cfg(target_os = "linux")]
    pub(crate) filter: Option<std::sync::Arc<crate::sealed_filter::SealedFilter>>,
    /// Filter drivers neutralized via `GIT_CONFIG_COUNT` for this call.
    pub(crate) neutralized_filters: Vec<crate::git_drivers::NeutralizedFilter>,
    /// Merge drivers neutralized via `GIT_CONFIG_COUNT` for this call.
    pub(crate) neutralized_merge_drivers: Vec<String>,
    /// Clean user-facing command words for refusal messages.
    pub(crate) display_args: Vec<String>,
}

impl HostGit {
    /// Run this prepared git command in `cwd` and capture its output.
    /// If git stopped because of a neutralized filter driver, return the
    /// bilingual refusal naming the driver, path, and exact git command.
    /// If git stopped with a conflict and a merge driver was neutralized,
    /// append the one-line explanation to stderr.
    pub fn run_output(self, cwd: &Path) -> io::Result<std::process::Output> {
        let neutralized_filters = self.neutralized_filters.clone();
        let neutralized_merge_drivers = self.neutralized_merge_drivers.clone();
        let display_args = self.display_args.clone();
        let mut output = self
            .command(cwd)
            .stdin(std::process::Stdio::null())
            .output()?;
        if !output.status.success() {
            if let Some(refusal) = crate::git_drivers::detect_neutralized_filter_stop(
                &output.stderr,
                &neutralized_filters,
                &display_args,
            ) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, refusal));
            }
            crate::git_drivers::maybe_append_merge_driver_note(
                &mut output.stderr,
                &output.stdout,
                output.status.code().unwrap_or(-1),
                &neutralized_merge_drivers,
                &display_args,
            );
        }
        Ok(output)
    }

    /// A command that starts in `cwd` with exactly the prepared environment.
    pub fn command(self, cwd: &Path) -> std::process::Command {
        let mut command = self.unplaced_command();
        command.current_dir(cwd);
        command
    }

    /// The same without a start folder, for a caller that sets it when it starts.
    pub fn unplaced_command(self) -> std::process::Command {
        let mut command = std::process::Command::new(self.program);
        command.args(self.args).env_clear().envs(self.env);
        #[cfg(target_os = "linux")]
        if let Some(filter) = self.filter {
            filter.give(&mut command);
        }
        command
    }
}

// Where the line is drawn: by whether git works on a repository. A command that works
// on a repository is confined, wherever the repository lies, with one exception that has
// to be said and proven: a folder that wefton found empty and is still filling by itself
// holds nothing but what wefton put there. A command with no repository runs directly.
// 依「是否操作儲存庫」劃線：凡是操作儲存庫的指令，不論儲存庫在哪裡，一律進沙盒；唯一
// 例外是 wefton 發現為空、且仍由自己填寫中的目錄。完全不碰儲存庫的指令才直接執行。
#[cfg(target_os = "linux")]
pub(super) static FILLING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Held while wefton alone fills a folder; see [`filling`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Filling(std::path::PathBuf);

impl Drop for Filling {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Ok(mut folders) = FILLING.lock()
            && let Some(at) = folders.iter().position(|folder| *folder == self.0)
        {
            folders.swap_remove(at);
        }
    }
}

/// Say that wefton alone fills `folder`, which has to be an existing empty folder now. Until
/// the answer is dropped, git in it runs directly, with no system, user or template
/// settings and no hooks. The caller drops it before any agent can write there.
pub fn filling(folder: &Path) -> io::Result<Filling> {
    let real = folder.canonicalize()?;
    if std::fs::read_dir(&real)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            "the folder is not empty / 目錄不是空的",
        ));
    }
    #[cfg(target_os = "linux")]
    FILLING
        .lock()
        .map_err(|_| io::Error::other("folder registry unavailable / 目錄登記無法使用"))?
        .push(real.clone());
    Ok(Filling(real))
}

/// Discover repository root and admin folder(s) on non-Linux platforms so
/// `GIT_CONFIG_COUNT` neutralization runs there too.
#[cfg(not(target_os = "linux"))]
pub(super) fn non_linux_repo_admins(
    cwd: &Path,
    args: &[OsString],
    env: &BTreeMap<String, String>,
) -> (PathBuf, Vec<PathBuf>) {
    let mut effective = if cwd.as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|b| b.join(cwd))
            .unwrap_or_else(|_| cwd.to_path_buf())
    };
    let mut explicit_git_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let word = args[i].to_string_lossy();
        match word.as_ref() {
            "-C" => {
                if let Some(next) = args.get(i + 1) {
                    effective = effective.join(next);
                }
                i += 2;
            }
            "-c" | "--config" | "--work-tree" => {
                i += 2;
            }
            "--git-dir" => {
                if let Some(next) = args.get(i + 1) {
                    explicit_git_dir = Some(effective.join(next));
                }
                i += 2;
            }
            _ => {
                if let Some(val) = word.strip_prefix("--git-dir=") {
                    explicit_git_dir = Some(effective.join(val));
                    i += 1;
                } else if word.starts_with('-') {
                    i += 1;
                } else {
                    break;
                }
            }
        }
    }
    if explicit_git_dir.is_none()
        && let Some(val) = env.get("GIT_DIR")
    {
        explicit_git_dir = Some(effective.join(val));
    }
    let mut admins = Vec::new();
    if let Some(dir) = explicit_git_dir
        && dir.is_dir()
    {
        admins.push(dir);
    } else {
        for ancestor in effective.ancestors() {
            let dotgit = ancestor.join(".git");
            if dotgit.is_dir() {
                admins.push(dotgit);
                break;
            } else if dotgit.is_file() {
                if let Ok(text) = std::fs::read_to_string(&dotgit)
                    && let Some(first) = text.lines().next()
                    && let Some(rest) = first.strip_prefix("gitdir:")
                {
                    let admin = ancestor.join(rest.trim());
                    if admin.is_dir() {
                        if let Ok(common_txt) = std::fs::read_to_string(admin.join("commondir"))
                            && let Some(common_line) = common_txt.lines().next()
                        {
                            let common = admin.join(common_line.trim());
                            if common.is_dir() {
                                admins.push(common);
                            }
                        }
                        admins.push(admin);
                    }
                }
                break;
            }
        }
    }
    (effective, admins)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    fn every_repository_is_confined_from_the_first_command() {
        let usable = sandboxed();
        let data = folder("data");
        let outside = folder("outside");
        std::fs::write(data.join(DATA_STORE_FILE), b"").unwrap();
        let copy = data.join("worktrees/p/w");
        std::fs::create_dir_all(copy.join(".git")).unwrap();
        let env = BTreeMap::from([("SECRET_TOKEN".to_string(), "x".to_string())]);
        // A repository of a person who never had an agent: confined too.
        let clean = outside.join("clean");
        std::fs::create_dir_all(clean.join(".git")).unwrap();
        for prepared in [
            host_git(&clean, ["status"], &env, &GitRepo::wefton_made()).unwrap(),
            host_git(&copy, ["status"], &env, &GitRepo::wefton_made()).unwrap(),
            host_git(
                &outside,
                ["-C", copy.to_str().unwrap(), "status"],
                &env,
                &GitRepo::wefton_made(),
            )
            .unwrap(),
            host_git(
                &outside,
                [format!("--git-dir={}", copy.join(".git").display())],
                &env,
                &GitRepo::wefton_made(),
            )
            .unwrap(),
        ] {
            assert_eq!(prepared.confined, usable);
            if usable {
                assert!(!prepared.env.contains_key("SECRET_TOKEN"));
                assert!(prepared.args.iter().any(|arg| arg == "--unshare-all"));
            } else {
                assert_neutered_direct(&prepared);
            }
        }
        // A repository directly in the data folder is confined like any other.
        let direct = data.join("repo");
        std::fs::create_dir_all(direct.join(".git")).unwrap();
        let named = BTreeMap::from([("GIT_DIR".to_string(), ".git".to_string())]);
        assert_eq!(
            host_git(&direct, ["status"], &named, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // Only a folder found empty, while wefton fills it, goes the direct way.
        let fresh = data.join("worktrees/p/fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        assert_eq!(
            host_git(&fresh, ["init"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        assert!(filling(&copy).is_err());
        let guard = filling(&fresh).unwrap();
        let direct = host_git(&fresh, ["init"], &env, &GitRepo::wefton_made()).unwrap();
        assert!(!direct.confined);
        assert!(!direct.env.contains_key("SECRET_TOKEN"));
        assert_eq!(direct.env["GIT_CONFIG_GLOBAL"], "/dev/null");
        assert!(
            direct
                .args
                .iter()
                .any(|arg| arg == "core.hooksPath=/dev/null")
        );
        // Another workspace named by the same command keeps it confined.
        let other = format!("--git-dir={}", copy.join(".git").display());
        assert_eq!(
            host_git(
                &fresh,
                [other.as_str(), "log"],
                &env,
                &GitRepo::wefton_made()
            )
            .unwrap()
            .confined,
            usable
        );
        assert_eq!(
            host_git(&copy, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        drop(guard);
        assert_eq!(
            host_git(&fresh, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // A link out of the data folder is refused.
        std::os::unix::fs::symlink(&outside, data.join("worktrees/p/link")).unwrap();
        assert!(
            host_git(
                &data.join("worktrees/p/link"),
                ["status"],
                &env,
                &GitRepo::wefton_made()
            )
            .is_err()
        );
        std::fs::remove_dir_all(data).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn commands_without_a_repository_run_directly() {
        let outside = folder("norepo");
        let env = BTreeMap::from([("HOME".to_string(), "/h".to_string())]);
        // An empty folder, and the root itself: no repository, no sandbox,
        // and in particular no `--bind / /`.
        for cwd in [outside.as_path(), Path::new("/")] {
            let direct = host_git(cwd, ["status"], &env, &GitRepo::wefton_made()).unwrap();
            assert!(!direct.confined, "{}", cwd.display());
            assert_eq!(direct.env, env);
            assert!(
                !direct.args.iter().any(|arg| arg == "--bind / /")
                    && !direct
                        .args
                        .windows(2)
                        .any(|pair| pair[0] == "--bind" && pair[1] == "/"),
                "{}",
                cwd.display()
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn global_and_system_setting_reads_run_directly() {
        let usable = sandboxed();
        let outside = folder("cfgread");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::from([("HOME".to_string(), "/h".to_string())]);
        // Even inside a repository: a global or system read touches no
        // repository content, so the person's settings stay readable.
        for args in [
            vec!["config", "--global", "--get", "user.name"],
            vec!["config", "--system", "--get", "user.name"],
            vec![
                "-C",
                repo.to_str().unwrap(),
                "config",
                "--global",
                "user.name",
            ],
        ] {
            let direct = host_git(&repo, args, &env, &GitRepo::wefton_made()).unwrap();
            assert!(!direct.confined);
            assert_eq!(direct.env["HOME"], "/h");
        }
        // A repository scope stays confined.
        for args in [
            vec!["config", "--get", "user.name"],
            vec!["config", "--global", "--local", "--get", "user.name"],
            vec!["config", "--file", ".git/config", "--get", "user.name"],
        ] {
            assert_eq!(
                host_git(&repo, args, &env, &GitRepo::wefton_made())
                    .unwrap()
                    .confined,
                usable
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// Run a prepared git command to completion, bounded: a filter of
    /// the repository must never hang the caller.
    fn run_bound(prepared: &HostGit, cwd: &Path) -> std::process::Output {
        use std::process::Stdio;
        let mut command = std::process::Command::new(&prepared.program);
        command.args(&prepared.args).env_clear().envs(&prepared.env);
        #[cfg(target_os = "linux")]
        if let Some(filter) = &prepared.filter {
            filter.clone().give(&mut command);
        }
        let mut child = command
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            match child.try_wait().unwrap() {
                Some(_) => return child.wait_with_output().unwrap(),
                None => {
                    if start.elapsed() > std::time::Duration::from_secs(60) {
                        // Our own git child only, through its own handle.
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("prepared git did not finish within 60s");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }

    #[test]
    fn confined_repository_program_cannot_touch_the_callers_git_folder() {
        use std::os::unix::fs::PermissionsExt;
        if !sandboxed() {
            eprintln!("SKIP: bubblewrap unusable on this machine");
            return;
        }
        if !Path::new("/usr/bin/git").is_file() {
            eprintln!("SKIP: no /usr/bin/git on this machine");
            return;
        }
        // A shim folder with the caller's git beside another tool and a
        // made-up sign-in file; a repository whose clean filter writes to
        // the tool and reads the sign-in file through it.
        let outside = folder("outside-hostilegit");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        let git = shim.join("git");
        std::fs::write(&git, b"#!/bin/sh\nexec /usr/bin/git \"$@\"\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tool = shim.join("othertool");
        std::fs::write(&tool, b"tool-original\n").unwrap();
        let signin = shim.join("signin");
        let mark = "made-up-sign-in-hostile-3f9a\n";
        std::fs::write(&signin, mark).unwrap();
        let repo = outside.join("repo");
        std::fs::create_dir(&repo).unwrap();
        // The person's own global settings stay out of the fixture, so a
        // conversion setting on the machine cannot change the bytes.
        fn fixture_git(repo: &Path, step: &[&str]) {
            assert!(
                std::process::Command::new("git")
                    .args(step)
                    .current_dir(repo)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{step:?}"
            );
        }
        for step in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "hostile@example.invalid"],
            vec!["config", "user.name", "hostile"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            fixture_git(&repo, &step);
        }
        // Two non-allow-listed programs, each naming a file beside the
        // repository: R5 neutralizes them via GIT_CONFIG_COUNT so git itself
        // stops without running either one; neither touches the beside tool
        // nor leaks the sign-in file.
        std::fs::write(repo.join(".gitattributes"), b"a filter=x\nb filter=y\n").unwrap();
        std::fs::write(repo.join("a"), b"file-original\n").unwrap();
        std::fs::write(repo.join("b"), b"file-original\n").unwrap();
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        for (file, driver, clean) in [
            (
                "a",
                "x",
                format!("/usr/bin/cp /dev/stdin {}", tool.display()),
            ),
            ("b", "y", format!("/usr/bin/cat {}", signin.display())),
        ] {
            let key = format!("filter.{driver}.clean");
            fixture_git(&repo, &["config", &key, &clean]);
            let prepared = host_git(&repo, ["add", file], &env, &GitRepo::wefton_made()).unwrap();
            assert!(prepared.confined);
            let added = run_bound(&prepared, &repo);
            assert!(
                !added.status.success(),
                "neutralized filter {clean} must stop git add {file}"
            );
            assert_eq!(std::fs::read(&tool).unwrap(), b"tool-original\n");
            let stdout = String::from_utf8_lossy(&added.stdout);
            let stderr = String::from_utf8_lossy(&added.stderr);
            assert!(
                !stdout.contains(mark.trim()) && !stderr.contains(mark.trim()),
                "{stdout}{stderr}"
            );
            assert!(
                stderr.contains(&format!("clean filter '{driver}' failed")),
                "expected git's own filter refusal, got: {stderr}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }
}
