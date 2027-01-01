use super::*;

/// The repository the person's path names: the nearest folder at or above it that holds
/// a `.git`, by real path. `None` when the path names no repository at all.
#[cfg(target_os = "linux")]
pub fn person_repo_root(path: &Path) -> Option<PathBuf> {
    let mut current = std::fs::canonicalize(path).ok()?;
    loop {
        if current.join(".git").symlink_metadata().is_ok() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

/// The first line of a repository pointer file, read without waiting and without
/// following links: for the project-open sentence that names which folder to open
/// instead when a linked worktree's pointer does not verify. `None` when the file
/// cannot be read that way.
#[cfg(target_os = "linux")]
pub fn repo_pointer_line(path: &Path) -> Option<String> {
    read_repo_first_line(path).ok()
}

/// The common git folder of the repository the person's path names, resolved here on the
/// host side while opening, before any record exists: the person's own act, never a
/// project call's. A main checkout lends its `.git` folder, a bare repository lends
/// itself, and a linked worktree lends the common folder its pointer resolves to, after
/// the back link and the repository shape verify it; a submodule, a missing or plain
/// folder is refused with one sentence. Only pointer lines are read, with the capped
/// no-follow reader; the seat's own files are never consulted. Record calls take the
/// stored folder from their value instead and never reach this function.
#[cfg(target_os = "linux")]
pub fn known_git_folder(project: &Path) -> io::Result<KnownGitFolder> {
    use std::os::unix::fs::MetadataExt;
    let root = std::fs::canonicalize(project).map_err(|_| not_a_project_repo(project))?;
    let dotgit = root.join(".git");
    let common = if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        std::fs::canonicalize(&dotgit).map_err(|_| not_a_project_repo(project))?
    } else if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        linked_common(&root, &dotgit).map_err(|_| not_a_project_repo(project))?
    } else if is_repo_shape(&root) {
        root
    } else {
        return Err(not_a_project_repo(project));
    };
    let meta = std::fs::metadata(&common).map_err(|_| not_a_project_repo(project))?;
    Ok(KnownGitFolder {
        common,
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

/// A folder shaped like a git repository: a `HEAD` file with `objects/` and `refs/` below it.
/// Shape only; no content is read.
#[cfg(target_os = "linux")]
fn is_repo_shape(root: &Path) -> bool {
    root.join("HEAD")
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
        && root
            .join("objects")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
        && root
            .join("refs")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
}

/// A linked worktree's admin folder and common folder: its `.git` pointer
/// names an admin folder, whose back link must name this work tree back and whose
/// `commondir` must resolve to a folder of repository shape with the admin below its
/// `worktrees/`. Both directions are proved. `None` for anything but that shape.
#[cfg(target_os = "linux")]
fn linked_worktree_dirs(root: &Path, dotgit: &Path) -> Option<(PathBuf, PathBuf)> {
    let pointer = read_repo_first_line(dotgit).ok()?;
    let spelled = pointer
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|text| !text.is_empty())?;
    let admin = std::fs::canonicalize(root.join(spelled)).ok()?;
    let back = read_repo_first_line(&admin.join("gitdir")).ok()?;
    let back_target = std::fs::canonicalize(admin.join(back.trim())).ok()?;
    if back_target != *dotgit {
        return None;
    }
    let common_text = read_repo_first_line(&admin.join("commondir")).ok()?;
    let common = std::fs::canonicalize(admin.join(common_text.trim())).ok()?;
    let worktrees = common.join("worktrees");
    if admin == worktrees || !admin.starts_with(&worktrees) {
        return None;
    }
    if !is_repo_shape(&common) {
        return None;
    }
    Some((admin, common))
}

/// The common folder of a linked worktree the person is opening: both directions are
/// proved, but only shape: the folder is the person's own truth at open, stored in the
/// row then and never re-derived after. Anything but that shape refuses.
#[cfg(target_os = "linux")]
fn linked_common(root: &Path, dotgit: &Path) -> io::Result<PathBuf> {
    let fail = || io::Error::new(io::ErrorKind::InvalidInput, "not a linked worktree");
    linked_worktree_dirs(root, dotgit)
        .map(|(_, common)| common)
        .ok_or_else(fail)
}

/// The git folders a fetch source at `path` needs besides itself, so confined
/// git reads what host git would: a linked worktree's admin folder and common
/// folder (both directions proved), a submodule's named git folder when it is
/// repository-shaped, a linked `.git`'s target when it is repository-shaped.
/// A plain `.git` folder, a bare repository, a bundle or garbage needs
/// nothing. Callers bind what comes back read-only, under the same checks
/// as any bound path; a concurrent swap fails closed (the new pointer names
/// folders that are not bound).
#[cfg(target_os = "linux")]
pub(super) fn source_git_dirs(path: &Path) -> Vec<PathBuf> {
    let Ok(real) = std::fs::canonicalize(path) else {
        return Vec::new();
    };
    let dotgit = real.join(".git");
    if let Some((admin, common)) = linked_worktree_dirs(&real, &dotgit) {
        return vec![admin, common];
    }
    let target = match dotgit.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => std::fs::read_link(&dotgit)
            .ok()
            .map(|named| dotgit.parent().unwrap_or(&real).join(named)),
        Ok(meta) if meta.is_file() => read_repo_first_line(&dotgit)
            .ok()
            .and_then(|line| {
                line.strip_prefix("gitdir:")
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            })
            .map(|named| real.join(named)),
        _ => None,
    };
    let Some(target) = target else {
        return Vec::new();
    };
    let Ok(target) = std::fs::canonicalize(&target) else {
        return Vec::new();
    };
    if is_repo_shape(&target) {
        vec![target]
    } else {
        Vec::new()
    }
}

/// One sentence: `project` cannot serve as the known git folder.
#[cfg(target_os = "linux")]
fn not_a_project_repo(project: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "cannot run git for {}: it is not the project's own repository (a main checkout, a bare one or a linked worktree); open the repository that holds it / 無法為 {} 執行 git：它不是專案自己的儲存庫（主工作樹、裸儲存庫或連結的工作樹）；請開啟持有它的儲存庫",
            project.display(),
            project.display()
        ),
    )
}

/// Whether `root` is a bare repository itself, the same shape the discovery climb
/// accepts: git would work on the folder itself rather than on a `.git` below it.
#[cfg(target_os = "linux")]
pub(super) fn is_bare_root(root: &Path) -> bool {
    root.join("HEAD").is_file() && root.join("objects").is_dir() && root.join("refs").is_dir()
}

/// Git's own ceiling: absolute folders above which repository
/// discovery never climbs. Both spellings, since the climb below runs
/// on real paths while the caller spells its own.
#[cfg(target_os = "linux")]
pub(super) fn ceiling_below(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    env.get("GIT_CEILING_DIRECTORIES")
        .map(|value| {
            value
                .split(':')
                .filter(|entry| entry.starts_with('/'))
                .flat_map(|entry| {
                    let spelled = lexical(Path::new(entry));
                    let mut out = vec![spelled.clone()];
                    if let Ok(real) = std::fs::canonicalize(&spelled)
                        && real != spelled
                    {
                        out.push(real);
                    }
                    out
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The repository git would work on from `real`: the nearest folder at or
/// above it that holds a `.git`, or the folder itself when it is a bare
/// repository. The climb stops below a ceiling entry, as git's own
/// discovery does: a plain folder under a checkout (a test's temporary
/// folder, `TMPDIR` inside a repository) is no repository. `None` when
/// there is no repository: the command runs directly.
#[cfg(target_os = "linux")]
pub(super) fn repository_root(real: &Path, ceiling: &[PathBuf]) -> Option<PathBuf> {
    let mut first = true;
    for dir in real.ancestors() {
        if ceiling.iter().any(|stop| dir == stop) {
            return None;
        }
        if dir.join(".git").symlink_metadata().is_ok() {
            return Some(dir.to_path_buf());
        }
        if first {
            first = false;
            // A bare repository holds no `.git`; it is the git folder itself.
            if dir.join("HEAD").is_file()
                && dir.join("objects").is_dir()
                && dir.join("refs").is_dir()
            {
                return Some(dir.to_path_buf());
            }
        }
    }
    None
}

/// `path` without `.` and `..`, without reading the file system.
#[cfg(target_os = "linux")]
pub(super) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    fn ceiling_stops_discovery_below_a_checkout() {
        let usable = sandboxed();
        let outside = folder("outside-ceil");
        let checkout = outside.join("checkout");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        let plain = checkout.join("tmp-1").join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        // Without a ceiling the checkout above is found: confined.
        assert_eq!(
            host_git(
                &plain,
                ["status"],
                &BTreeMap::new(),
                &GitRepo::wefton_made()
            )
            .unwrap()
            .confined,
            usable
        );
        // With a ceiling between, the plain folder is no repository:
        // direct on every machine, with the caller's search path kept.
        let ceiling = checkout.join("tmp-1");
        let env = BTreeMap::from([
            (
                "GIT_CEILING_DIRECTORIES".to_string(),
                format!("relative:{}", ceiling.display()),
            ),
            ("PATH".to_string(), "/opt/x/bin:/usr/bin".to_string()),
        ]);
        let direct = host_git(&plain, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert!(!direct.confined);
        assert_eq!(direct.env["PATH"], "/opt/x/bin:/usr/bin");
        // A ceiling that hits nothing changes nothing.
        let elsewhere = BTreeMap::from([(
            "GIT_CEILING_DIRECTORIES".to_string(),
            "/nonexistent-dir-zz".to_string(),
        )]);
        assert_eq!(
            host_git(&plain, ["status"], &elsewhere, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // Whatever a repository's config or alternates name --
    // a worktree, an object store, a name with a newline -- is never bound. The sandbox sees
    // the workspace only.
    #[test]
    fn repository_files_add_no_binds() {
        let usable = sandboxed();
        let outside = folder("p023");
        let repo = outside.join("repo");
        let gitdir = repo.join(".git");
        std::fs::create_dir_all(gitdir.join("objects/info")).unwrap();
        let evil = outside.join("evil");
        std::fs::create_dir_all(&evil).unwrap();
        // `core.worktree` at another project's folder, and an alternate store there too.
        std::fs::write(
            gitdir.join("config"),
            "[core]\n\tworktree = ../evil\n\tfsmonitor = true\n",
        )
        .unwrap();
        std::fs::write(gitdir.join("objects/info/alternates"), "../evil\n").unwrap();
        // The shape: a folder with a newline in its name, holding secrets.
        let newline = outside.join("dir\nnewline");
        std::fs::create_dir_all(&newline).unwrap();
        std::fs::write(newline.join("id_ed25519"), "KEY").unwrap();
        std::fs::write(newline.join(".env"), "SECRET=leaked_via_newline").unwrap();
        std::fs::write(gitdir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        for (flag, path) in [
            ("--bind", evil.as_path()),
            ("--ro-bind", evil.as_path()),
            ("--bind", newline.as_path()),
            ("--ro-bind", newline.as_path()),
        ] {
            assert!(!has_bind(&prepared, flag, path), "{flag} {path:?}");
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            !words
                .iter()
                .any(|word| word.contains("evil") || word.contains("newline")),
            "{words:?}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A fifo where a repository pointer is read refuses at once; the read never waits.
    // Each arm runs on a thread with a timeout, so a regression turns red instead of hanging
    // the suite.
    #[test]
    fn repository_fifo_pointers_are_refused_without_waiting() {
        fn fifo(path: &Path) {
            let status = std::process::Command::new("mkfifo")
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success(), "mkfifo {}", path.display());
        }
        // gitrepo-reviewed: within
        fn within(name: &str, want: &str, run: impl FnOnce() -> String + Send + 'static) {
            let (done, waited) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = done.send(run());
            });
            let refusal = waited
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("{name} is still waiting after 30s: the read blocked"));
            assert!(refusal.contains(want), "{name}: {refusal}");
        }
        let outside = folder("p12");
        let (main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        // A fifo as `.git`, with and without the known folder.
        std::fs::remove_file(wt.join(".git")).unwrap();
        fifo(&wt.join(".git"));
        let probe = wt.clone();
        within(
            "fifo .git, no known",
            "stands outside the sandbox",
            move || {
                host_git(
                    &probe,
                    ["status"],
                    &BTreeMap::new(),
                    &GitRepo::wefton_made(),
                )
                .unwrap_err()
                .to_string()
            },
        );
        known_git_folder(&main).unwrap();
        let probe = wt.clone();
        let known_known = GitRepo::seat_record(&probe, &verified(&common));
        within(
            "fifo .git, known",
            "instead of the project's git folder",
            move || {
                host_git(&probe, ["status"], &BTreeMap::new(), &known_known)
                    .unwrap_err()
                    .to_string()
            },
        );
        // A fifo as the back link or the commondir: refused, never waited on.
        std::fs::remove_file(wt.join(".git")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        for name in ["gitdir", "commondir"] {
            std::fs::remove_file(admin.join(name)).unwrap();
            fifo(&admin.join(name));
            let probe = wt.clone();
            let owned = GitRepo::seat_record(&probe, &verified(&common));
            within(name, "instead of the project's git folder", move || {
                host_git(&probe, ["status"], &BTreeMap::new(), &owned)
                    .unwrap_err()
                    .to_string()
            });
            std::fs::remove_file(admin.join(name)).unwrap();
            let back = if name == "gitdir" {
                format!("{}\n", wt.join(".git").display())
            } else {
                "../..\n".to_owned()
            };
            std::fs::write(admin.join(name), back).unwrap();
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    // The known folder comes from a main checkout, a bare repository, or a linked
    // worktree whose pointer resolves to a repository-shaped common folder; a submodule, a
    // missing or plain folder cannot serve.
    #[test]
    fn known_git_folder_shapes() {
        let outside = folder("knownshapes");
        let main = project_fixture(&outside);
        let known = known_git_folder(&main).unwrap();
        let words = format!("{known:?}");
        assert!(words.contains(".git"), "{words}");
        let bare = outside.join("bare");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        known_git_folder(&bare).unwrap();
        // A linked worktree lends the common folder its pointer resolves to.
        let seat = outside.join("seat");
        let (_, common, wt) = seat_fixture(&seat);
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let linked = known_git_folder(&wt).unwrap();
        assert!(
            format!("{linked:?}").contains(&common.to_string_lossy().into_owned()),
            "a linked worktree lends its common folder: {linked:?}"
        );
        for project in [
            outside.join("missing"),
            outside.join("plain"),
            outside.join("seat/main/sub"),
        ] {
            if project.ends_with("plain") {
                std::fs::create_dir_all(&project).unwrap();
            }
            if project.ends_with("sub") {
                std::fs::create_dir_all(&project).unwrap();
                std::fs::write(project.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();
            }
            let refusal = known_git_folder(&project).unwrap_err().to_string();
            assert!(
                refusal.contains("not the project's own repository")
                    && refusal.contains("open the repository that holds it"),
                "{project:?}: {refusal}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A forged worktree pointer fails closed: a missing admin, a back link naming
    // another seat, and a shapeless common folder all refuse the record.
    #[test]
    fn known_git_folder_refuses_a_forged_worktree_pointer() {
        let outside = folder("knownforged");
        let (_, common, wt) = seat_fixture(&outside);
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        known_git_folder(&wt).unwrap();
        let admin = common.join("worktrees/wt");
        let back = std::fs::read(admin.join("gitdir")).unwrap();
        let check = |label: &str| {
            let refusal = known_git_folder(&wt).unwrap_err().to_string();
            assert!(
                refusal.contains("not the project's own repository")
                    && refusal.contains("open the repository that holds it"),
                "{label}: {refusal}"
            );
        };
        std::fs::write(wt.join(".git"), "gitdir: /nonexistent/admin\n").unwrap();
        check("a missing admin");
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(admin.join("gitdir"), "/elsewhere/.git\n").unwrap();
        check("a back link naming another seat");
        std::fs::write(admin.join("gitdir"), back).unwrap();
        std::fs::remove_file(common.join("HEAD")).unwrap();
        check("a shapeless common folder");
        std::fs::remove_dir_all(outside).unwrap();
    }

    // The project's own `.git` folder is compared with the record, and an
    // exchanged folder refuses before git starts, naming the person's repair.
    #[test]
    // gitrepo-reviewed: git_repo_project_folder_exchange_refuses_before_git_starts
    fn git_repo_project_folder_exchange_refuses_before_git_starts() {
        let outside = folder("r10exchange");
        let main = project_fixture(&outside);
        let env = BTreeMap::new();
        let repair = repair_command(&main, &outside);
        let repo = GitRepo::project_record(&verified(&main.join(".git")))
            .with_reopen_command(repair.clone());
        host_git(&main, ["status"], &env, &repo).unwrap();
        // Renamed away, not removed: the replacement is guaranteed another inode.
        std::fs::rename(main.join(".git"), outside.join("saved-dotgit")).unwrap();
        std::fs::create_dir(main.join(".git")).unwrap();
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("was replaced") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    // gitrepo-reviewed: git_repo_project_pointer_mismatch_names_complete_repair
    fn git_repo_project_pointer_mismatch_names_complete_repair() {
        let outside = folder("r12pointer");
        let (_main, common, worktree) = seat_fixture(&outside);
        let repair = repair_command(&worktree, &outside);
        let repo = GitRepo::project_record(&verified(&common)).with_reopen_command(repair.clone());
        let env = BTreeMap::new();
        host_git(&worktree, ["status"], &env, &repo).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: /does-not-exist\n").unwrap();
        let refusal = host_git(&worktree, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("no longer leads") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A removed `.git` refuses the project's call the same way: git would
    // leave the verified folder. Inside a data folder the work tree itself is the root,
    // so the missing folder refuses instead of climbing past it.
    #[test]
    // gitrepo-reviewed: git_repo_project_missing_dotgit_refuses_before_git_starts
    fn git_repo_project_missing_dotgit_refuses_before_git_starts() {
        let outside = folder("r10missing");
        std::fs::write(outside.join(DATA_STORE_FILE), b"").unwrap();
        let main = outside.join("worktrees/p/w");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let env = BTreeMap::new();
        let repair = repair_command(&main, &outside);
        let repo = GitRepo::project_record(&verified(&main.join(".git")))
            .with_reopen_command(repair.clone());
        host_git(&main, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(main.join(".git")).unwrap();
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("is missing") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A bare project root is its own folder and compares as one.
    #[test]
    // gitrepo-reviewed: git_repo_project_bare_exchange_refuses_before_git_starts
    fn git_repo_project_bare_exchange_refuses_before_git_starts() {
        let outside = folder("r10bare");
        let bare = outside.join("bare");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        let repair = repair_command(&bare, &outside);
        let repo = GitRepo::project_record(&verified(&bare)).with_reopen_command(repair.clone());
        host_git(&bare, ["status"], &env, &repo).unwrap();
        let saved = outside.join("saved");
        std::fs::rename(&bare, &saved).unwrap();
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let refusal = host_git(&bare, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("was replaced") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A seat's own `.git` folder is its own clone, never the project's, so
    // the project's record is not compared against it and the call goes on.
    #[test]
    // gitrepo-reviewed: git_repo_seat_own_clone_folder_is_not_compared
    fn git_repo_seat_own_clone_folder_is_not_compared() {
        let outside = folder("r10seatdir");
        let project = project_fixture(&outside);
        let seat = outside.join("seat");
        std::fs::create_dir_all(seat.join(".git")).unwrap();
        let env = BTreeMap::new();
        let repo = GitRepo::seat_record(&seat, &verified(&project.join(".git")));
        host_git(&seat, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    // An older row's plain folder goes on as before until the person opens
    // the project once; a pointer still refuses until then.
    #[test]
    // gitrepo-reviewed: git_repo_legacy_row_plain_folder_goes_on
    fn git_repo_legacy_row_plain_folder_goes_on() {
        let outside = folder("r10legacy");
        let main = project_fixture(&outside);
        let env = BTreeMap::new();
        let repo = GitRepo::project_record_or_legacy(None, &main);
        host_git(&main, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(main.join(".git")).unwrap();
        std::fs::write(main.join(".git"), "gitdir: /nonexistent-admin\n").unwrap();
        // The row is read when the call is built: a pointer finds no legacy folder.
        let repair = repair_command(&main, &outside);
        let repo =
            GitRepo::project_record_or_legacy(None, &main).with_reopen_command(repair.clone());
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("older wefton") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// A source's named git folder rides along when it is
    /// repository-shaped (a submodule's git folder, a linked `.git`'s
    /// target); a plain `.git` folder, a bare repository or garbage
    /// adds nothing.
    #[test]
    fn source_git_dirs_cover_submodule_and_link_shapes() {
        let base = folder("sourcedirs");
        let shaped = |dir: &Path| {
            std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::create_dir_all(dir.join("objects")).unwrap();
            std::fs::create_dir_all(dir.join("refs")).unwrap();
        };
        // A submodule: a `.git` file without a back link, naming a
        // repository-shaped folder.
        let gitdir = base.join("super/.git/modules/sub");
        std::fs::create_dir_all(&gitdir).unwrap();
        shaped(&gitdir);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        assert_eq!(
            source_git_dirs(&sub),
            vec![gitdir.canonicalize().unwrap()],
            "submodule git folder"
        );
        // A linked `.git`: the target when repository-shaped.
        #[cfg(unix)]
        {
            let target = base.join("elsewhere");
            std::fs::create_dir_all(&target).unwrap();
            shaped(&target);
            let linked = base.join("linked");
            std::fs::create_dir_all(&linked).unwrap();
            std::os::unix::fs::symlink(&target, linked.join(".git")).unwrap();
            assert_eq!(
                source_git_dirs(&linked),
                vec![target.canonicalize().unwrap()],
                "linked .git target"
            );
        }
        // Garbage: a pointer nowhere, a plain folder, a bare repository.
        let nowhere = base.join("nowhere");
        std::fs::create_dir_all(&nowhere).unwrap();
        std::fs::write(nowhere.join(".git"), "gitdir: /nonexistent-wefton-xyz\n").unwrap();
        assert!(source_git_dirs(&nowhere).is_empty(), "pointer nowhere");
        let plain = base.join("plain");
        std::fs::create_dir_all(plain.join(".git")).unwrap();
        assert!(source_git_dirs(&plain).is_empty(), "plain .git folder");
        let bare = base.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        shaped(&bare);
        assert!(source_git_dirs(&bare).is_empty(), "bare repository");
        let _ = std::fs::remove_dir_all(&base);
    }
}
