use super::*;

/// A linked worktree, built by hand: the worktree's `.git` file names the admin
/// folder, which links back and names the common folder. Returns the project, the common
/// folder, and the worktree.
pub(super) fn seat_fixture(outside: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let main = outside.join("main");
    let common = main.join(".git");
    let admin = common.join("worktrees/wt");
    let wt = outside.join("wt");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    std::fs::write(
        admin.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(admin.join("commondir"), "../..\n").unwrap();
    (main, common, wt)
}

/// The verified folder a project row would hold for `common`: canonical with
/// its device and inode, as the person's open stored it.
pub(super) fn verified(common: &Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let common = common.canonicalize().unwrap();
    let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
    VerifiedGitFolder::new(common, dev, ino)
}

/// Whether `prepared` binds `path` with `flag` (`--bind` or `--ro-bind`).
pub(super) fn has_bind(prepared: &HostGit, flag: &str, path: &Path) -> bool {
    let words: Vec<String> = prepared
        .args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let path = path.to_string_lossy().into_owned();
    words
        .windows(3)
        .any(|pair| pair[0] == flag && pair[1] == path && pair[2] == path)
}

/// A main checkout that serves as the project: returns it.
pub(super) fn project_fixture(outside: &Path) -> PathBuf {
    let main = outside.join("main");
    std::fs::create_dir_all(main.join(".git")).unwrap();
    main
}

pub(super) fn repair_command(repo: &Path, data: &Path) -> String {
    wefton_foundation::next_command::command(&[
        "project".into(),
        "open".into(),
        "--actor".into(),
        "human:test".into(),
        "--repo".into(),
        repo.display().to_string(),
        "--data-dir".into(),
        data.display().to_string(),
    ])
}

pub(super) fn repo_direct_with(usable: bool, cwd: &Path, args: &[&str]) -> io::Result<HostGit> {
    confined_or_direct_with(
        cwd,
        args.iter().map(OsString::from).collect(),
        &BTreeMap::new(),
        None,
        false,
        None,
        usable,
    )
}
