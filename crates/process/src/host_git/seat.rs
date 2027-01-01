use super::*;

/// Git is refused in one sentence: the work tree's git folder stands outside what the sandbox
/// sees. Names the missing folder and the way out: open the repository that holds it.
#[cfg(target_os = "linux")]
fn outside_refusal(root: &Path, missing: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its git folder {} stands outside the sandbox; open the repository that holds it / 無法在 {} 執行 git：它的 git 目錄 {} 在沙盒之外；請開啟持有它的儲存庫",
            root.display(),
            missing.display(),
            root.display(),
            missing.display()
        ),
    )
}

/// Git is refused in one sentence: the seat's `.git` does not lead back to the project's known
/// git folder (moved, edited, or forged). Names the folder it names instead, and
/// `wefton project open` with the repository that holds the known folder as the repair.
#[cfg(target_os = "linux")]
fn seat_mismatch_refusal(root: &Path, named: &Path, known: &KnownGitFolder) -> io::Error {
    // The repository to open again: the checkout above a `.git` folder, else the folder
    // itself, the same suggestion the open gate gives from a common folder.
    let project = match known.common.file_name() {
        Some(name) if name == ".git" => known
            .common
            .parent()
            .unwrap_or(known.common.as_path())
            .to_path_buf(),
        _ => known.common.clone(),
    };
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git leads to {} instead of the project's git folder {}; a moved or edited seat is not followed; run `{verify}` to verify the project again / 無法在 {} 執行 git：它的 .git 指向 {} 而非專案的 git 目錄 {}；移動或修改過的席位不會被跟隨；請執行 `{verify}` 重新驗證專案",
            root.display(),
            named.display(),
            known.common.display(),
            root.display(),
            named.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", project.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's own `.git` no longer leads to
/// the stored git folder (other path, other inode, missing, or a link). Names what it
/// names instead, and `wefton project open` as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_mismatch_refusal(root: &Path, named: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git no longer leads to the project's git folder {} (it names {}); run `{verify}` to verify it again / 無法在 {} 執行 git：它的 .git 不再指向專案的 git 目錄 {}（它指向 {}）；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            named.display(),
            root.display(),
            known.common.display(),
            named.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's own git folder (its `.git`,
/// or the root itself for a bare repository) no longer matches the stored git folder
/// (same path, other identity: restored, moved, or exchanged for another repository).
/// Names `wefton project open` with the project's real path as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_folder_refusal(root: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its git folder was replaced and no longer matches the project's verified git folder {}; run `{verify}` to verify it again / 無法在 {} 執行 git：它的 git 目錄已被替換，不再符合專案驗證過的 git 目錄 {}；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            root.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's `.git` is gone, so git would
/// leave the project's verified git folder. Names `wefton project open` with the
/// project's real path as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_missing_refusal(root: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git is missing, so git would leave the project's verified git folder {}; run `{verify}` to verify it again / 無法在 {} 執行 git：它的 .git 已遺失，git 會離開專案驗證過的 git 目錄 {}；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            root.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's `.git` is a worktree pointer
/// but the project row names no verified git folder (stored by an older wefton).
/// Names `wefton project open` as the repair. Never followed.
#[cfg(target_os = "linux")]
fn legacy_project_refusal(root: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git is a worktree pointer but the project was stored by an older wefton without a verified git folder; run `{verify}` to verify it / 無法在 {} 執行 git：它的 .git 是工作樹指標，但專案由未記錄驗證 git 目錄的舊版 wefton 儲存；請執行 `{verify}` 進行驗證",
            root.display(),
            root.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// The common folder to bind for the work tree at `root`, when its `.git` is a file: what the
/// file names must be the seat's own admin folder strictly below the known folder's
/// `worktrees/`, its back link must name this work tree back (so one seat cannot claim
/// another's), and its `commondir` must be the known folder itself, compared by the one
/// function (canonical path, device, inode, on the opened handle). Anything else refuses
/// git with one sentence naming the folder. On success the verified admin folder itself:
/// the one folder a repository file names that is ever bound, and only after these three
/// checks. For the project's own call a `.git` folder is compared the same way: the folder
/// git is about to use must be the record's folder, and a bare `root` counts as its own
/// folder; a missing `.git` refuses, since git would leave the verified folder. A seat's
/// own `.git` folder is its own clone, never the project's, so it is not compared. `None`
/// when nothing else is shown. Every refusal names `wefton project open` as the repair; a
/// project row without a known folder at all is an older row, whose plain folder goes on
/// as before until it is opened once, while a pointer still refuses until then.
#[cfg(target_os = "linux")]
pub(super) fn seat_common_dir(
    root: &Path,
    known: Option<&KnownGitFolder>,
    project_case: bool,
    repair: Option<&str>,
) -> io::Result<Option<PathBuf>> {
    seat_common_dir_inner(root, known, project_case).map_err(|error| {
        let Some(repair) = repair else {
            return error;
        };
        let suggested = if project_case {
            root
        } else if let Some(known) = known {
            if known.common.file_name().is_some_and(|name| name == ".git") {
                known.common.parent().unwrap_or(&known.common)
            } else {
                &known.common
            }
        } else {
            return error;
        };
        let old = format!(
            "`{}`",
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", suggested.to_string_lossy())
        );
        let message = error.to_string().replace(&old, &format!("`{repair}`"));
        io::Error::new(error.kind(), message)
    })
}

#[cfg(target_os = "linux")]
fn seat_common_dir_inner(
    root: &Path,
    known: Option<&KnownGitFolder>,
    project_case: bool,
) -> io::Result<Option<PathBuf>> {
    let dotgit = root.join(".git");
    let meta = match dotgit.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if project_case && let Some(known) = known {
                // A bare root is its own folder and compares as one; anything else lost
                // the folder git is about to use, so git starts nowhere.
                if is_bare_root(root) {
                    if !used_folder_is_known(known, root) {
                        return Err(project_folder_refusal(root, known));
                    }
                } else {
                    return Err(project_missing_refusal(root, known));
                }
            }
            return Ok(None);
        }
        Err(_) => return Err(outside_refusal(root, &dotgit)),
    };
    if meta.is_dir() {
        // The project's own folder is compared with the record; a seat's own folder is
        // its own clone and goes on, as does an older row's until it is opened once.
        if project_case
            && let Some(known) = known
            && !used_folder_is_known(known, &dotgit)
        {
            return Err(project_folder_refusal(root, known));
        }
        return Ok(None);
    }
    let pointer = read_repo_first_line(&dotgit).unwrap_or_default();
    let spelled = pointer
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let Some(known) = known else {
        if project_case {
            return Err(legacy_project_refusal(root));
        }
        // Named for the sentence only; never bound, never followed.
        let named = spelled.map_or(dotgit.clone(), |text| root.join(text));
        return Err(outside_refusal(root, &named));
    };
    let mismatch = |named: &Path| {
        if project_case {
            project_mismatch_refusal(root, named, known)
        } else {
            seat_mismatch_refusal(root, named, known)
        }
    };
    let Some(spelled) = spelled else {
        return Err(mismatch(&dotgit));
    };
    let admin =
        std::fs::canonicalize(root.join(spelled)).map_err(|_| mismatch(&root.join(spelled)))?;
    let worktrees = known.common.join("worktrees");
    if admin == worktrees || !admin.starts_with(&worktrees) {
        return Err(mismatch(&admin));
    }
    let back = read_repo_first_line(&admin.join("gitdir")).map_err(|_| mismatch(&admin))?;
    // A relative back link (git 2.48+ relative worktrees) resolves against the admin folder,
    // as git resolves it; an absolute one stands on its own.
    let back_target =
        std::fs::canonicalize(admin.join(back.trim())).map_err(|_| mismatch(&admin))?;
    if back_target != dotgit {
        return Err(mismatch(&admin));
    }
    let common_text =
        read_repo_first_line(&admin.join("commondir")).map_err(|_| mismatch(&admin))?;
    let common_real = std::fs::canonicalize(admin.join(common_text.trim()))
        .map_err(|_| mismatch(&admin.join(common_text.trim())))?;
    // The one comparison: the folder git is about to use must be the record's folder,
    // canonical path, device and inode, read from the opened handle.
    if !used_folder_is_known(known, &common_real) {
        return Err(mismatch(&common_real));
    }
    Ok(Some(admin))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    // gitrepo-reviewed: seat_worktree_confines_with_the_known_git_folder
    fn seat_worktree_confines_with_the_known_git_folder() {
        let usable = sandboxed();
        let outside = folder("seat");
        let (_main, common, wt) = seat_fixture(&outside);
        let env = BTreeMap::new();
        // Without the project's known folder the `.git` file refuses the command, naming
        // the folder it names; nothing it names is bound.
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made()).unwrap_err();
        let refusal = refusal.to_string();
        assert!(
            refusal.contains("stands outside the sandbox")
                && refusal.contains("open the repository that holds it"),
            "{refusal}"
        );
        assert!(
            refusal.contains("worktrees/wt"),
            "the sentence names the folder: {refusal}"
        );
        // With it the seat confines, and the known folder is bound in: read-write for
        // objects and refs, with its settings covered by read-only mounts.
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let prepared = host_git(&wt, ["status"], &env, &repo).unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        assert!(has_bind(&prepared, "--bind", &common), "the known folder");
        for name in ["config", "config.worktree", "hooks", "info"] {
            let sub = common.join(name);
            if sub.exists() {
                assert!(has_bind(&prepared, "--ro-bind", &sub), "{name}");
            }
        }
        // The verified seat admin below it is bound writable: git reads the seat's index
        // there and writes its locks there.
        let admin = common.join("worktrees/wt");
        assert!(has_bind(&prepared, "--bind", &admin), "the seat admin");
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A `.git` file naming a red-listed folder is refused and never bound, with or
    // without the project's known folder.
    #[test]
    // gitrepo-reviewed: seat_gitdir_at_a_red_folder_is_refused
    fn seat_gitdir_at_a_red_folder_is_refused() {
        let outside = folder("p01a");
        let red = outside.join("redstore");
        std::fs::create_dir_all(&red).unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", red.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox")
                && refusal.contains("redstore")
                && refusal.contains("open the repository that holds it"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        let refusal = host_git(
            &wt,
            ["status"],
            &env,
            &GitRepo::seat_record(&wt, &verified(&project.join(".git"))),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("instead of the project's git folder") && refusal.contains("redstore"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A `.git` file naming a regular file (a private key) is refused, never bound.
    #[test]
    // gitrepo-reviewed: seat_gitdir_at_a_regular_file_is_refused
    fn seat_gitdir_at_a_regular_file_is_refused() {
        let outside = folder("p01b");
        let key = outside.join("secret.key");
        std::fs::write(&key, "PRIVATE").unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", key.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox") && refusal.contains("secret.key"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        let refusal = host_git(
            &wt,
            ["status"],
            &env,
            &GitRepo::seat_record(&wt, &verified(&project.join(".git"))),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("instead of the project's git folder")
                && refusal.contains("secret.key"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A linked worktree whose `commondir` names another folder is refused: the
    // back link alone no longer vouches for anything.
    #[test]
    // gitrepo-reviewed: seat_commondir_elsewhere_is_refused
    fn seat_commondir_elsewhere_is_refused() {
        let outside = folder("p01c");
        let (_main, common, wt) = seat_fixture(&outside);
        let red = outside.join("redstore");
        std::fs::create_dir_all(&red).unwrap();
        std::fs::write(
            common.join("worktrees/wt/commondir"),
            format!("{}\n", red.display()),
        )
        .unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("stands outside the sandbox"), "{refusal}");
        let repair = repair_command(common.parent().unwrap(), &outside);
        let repo =
            GitRepo::seat_record(&wt, &verified(&common)).with_reopen_command(repair.clone());
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder")
                && refusal.contains("redstore")
                && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A `.git` file naming a folder outside the repository (a home folder) is refused.
    #[test]
    // gitrepo-reviewed: seat_gitdir_outside_the_home_is_refused
    fn seat_gitdir_outside_the_home_is_refused() {
        let outside = folder("p01d");
        let home = outside.join("fakehome");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", home.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox") && refusal.contains("fakehome"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        assert!(
            host_git(
                &wt,
                ["status"],
                &env,
                &GitRepo::seat_record(&wt, &verified(&project.join(".git")))
            )
            .unwrap_err()
            .to_string()
            .contains("instead of the project's git folder")
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A symlinked `.git` is refused, never followed, even at a valid admin folder.
    #[test]
    // gitrepo-reviewed: seat_dotgit_symlink_is_refused
    fn seat_dotgit_symlink_is_refused() {
        let outside = folder("p01link");
        let (_main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        std::fs::remove_file(wt.join(".git")).unwrap();
        std::os::unix::fs::symlink(&admin, wt.join(".git")).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("stands outside the sandbox"), "{refusal}");
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // One seat cannot claim another seat's admin folder: the back link must name this tree.
    #[test]
    // gitrepo-reviewed: seat_claiming_another_seat_is_refused
    fn seat_claiming_another_seat_is_refused() {
        let outside = folder("p01xseat");
        let (_main, common, wt) = seat_fixture(&outside);
        let wt2 = outside.join("wt2");
        std::fs::create_dir_all(&wt2).unwrap();
        let admin2 = common.join("worktrees/wt2");
        std::fs::create_dir_all(&admin2).unwrap();
        std::fs::write(wt2.join(".git"), format!("gitdir: {}\n", admin2.display())).unwrap();
        std::fs::write(
            admin2.join("gitdir"),
            format!("{}\n", wt2.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin2.join("commondir"), "../..\n").unwrap();
        // The first seat now names the second seat's admin folder.
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin2.display())).unwrap();
        let env = BTreeMap::new();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder") && refusal.contains("wt2"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A relative back link resolves against the admin folder, never the process folder.
    #[test]
    // gitrepo-reviewed: seat_relative_back_link_resolves_against_the_admin_folder
    fn seat_relative_back_link_resolves_against_the_admin_folder() {
        let usable = sandboxed();
        let outside = folder("seatrel");
        let (_main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        // From the admin folder to the worktree's `.git`, as git 2.48+ writes it.
        let relative = pathdiff(&admin, &wt.join(".git"));
        std::fs::write(admin.join("gitdir"), format!("{relative}\n")).unwrap();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let prepared = host_git(&wt, ["status"], &BTreeMap::new(), &repo).unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert!(has_bind(&prepared, "--bind", &common), "the known folder");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// `target` spelled relative to `base`, for fixtures only.
    fn pathdiff(base: &Path, target: &Path) -> String {
        let mut base = base.components().peekable();
        let mut target = target.components().peekable();
        while base.peek() == target.peek() {
            base.next();
            target.next();
        }
        let mut out = PathBuf::new();
        for _ in base {
            out.push("..");
        }
        for part in target {
            out.push(part);
        }
        out.to_string_lossy().into_owned()
    }
}
