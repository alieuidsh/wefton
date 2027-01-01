use super::*;

#[cfg(target_os = "linux")]
impl Workspace {
    pub(super) fn of(
        cwd: &Path,
        args: &[OsString],
        env: &BTreeMap<String, String>,
        known: Option<&KnownGitFolder>,
        project_case: bool,
        repair: Option<&str>,
    ) -> io::Result<Option<Self>> {
        let start = if cwd.as_os_str().is_empty() {
            std::env::current_dir()?
        } else if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir()?.join(cwd)
        };
        let mut effective = start.clone();
        let mut named = Vec::new();
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let text = arg.to_string_lossy();
            match text.as_ref() {
                "-C" => {
                    if let Some(next) = rest.next() {
                        effective = effective.join(next);
                    }
                }
                "-c" => {
                    rest.next();
                }
                "--git-dir" | "--work-tree" => named.extend(rest.next().map(PathBuf::from)),
                _ => {
                    if let Some(value) = text
                        .strip_prefix("--git-dir=")
                        .or_else(|| text.strip_prefix("--work-tree="))
                    {
                        named.push(PathBuf::from(value));
                    } else if !text.starts_with('-') {
                        break;
                    }
                }
            }
        }
        named.extend(
            ["GIT_DIR", "GIT_WORK_TREE"]
                .iter()
                .filter_map(|key| env.get(*key))
                .map(PathBuf::from),
        );
        let candidates = std::iter::once(effective.clone())
            .chain(named.into_iter().map(|path| effective.join(path)));
        for mut candidate in candidates {
            // A repository is judged by the folder that holds its `.git`.
            if candidate.file_name().is_some_and(|name| name == ".git") {
                candidate.pop();
            }
            let spelled = lexical(&candidate);
            let real = std::fs::canonicalize(&candidate).ok();
            let inside_real = real.as_deref().and_then(data_folder_above).is_some();
            if !inside_real && data_folder_above(&spelled).is_none() {
                // Outside a data folder: every repository is confined, from
                // the first command on. With no repository there is nothing
                // to confine, and the command runs directly.
                let ceiling = ceiling_below(env);
                if let Some(root) = real
                    .as_deref()
                    .and_then(|real| repository_root(real, &ceiling))
                {
                    // A `.git` file the known folder does not vouch for refuses the command
                    // here, before anything is made or bound; otherwise the known folder is
                    // kept only for the verified seat, with its admin folder.
                    let seat = seat_common_dir(&root, known, project_case, repair)?;
                    let known = seat.as_ref().and(known.cloned());
                    return Ok(Some(Self {
                        spelled: None,
                        known,
                        seat_admin: seat,
                        root,
                        data: PathBuf::new(),
                        cwd: start,
                    }));
                }
                continue;
            }
            // A link that leads out of the data folder must not pick what is shown.
            let real = real.filter(|_| inside_real).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "git workspace is not a folder inside its data folder / \
                     git 工作區不是資料夾內的目錄",
                )
            })?;
            let data = data_folder_above(&real)
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let root = real
                .ancestors()
                .take_while(|dir| data_folder_above(dir) == Some(data.as_path()))
                .filter(|dir| dir.join(".git").symlink_metadata().is_ok())
                .last()
                .unwrap_or(&real)
                .to_path_buf();
            let depth = real
                .strip_prefix(&root)
                .map_or(0, |rel| rel.components().count());
            let spelled_root = spelled.ancestors().nth(depth).map(Path::to_path_buf);
            let seat = seat_common_dir(&root, known, project_case, repair)?;
            let known = seat.as_ref().and(known.cloned());
            return Ok(Some(Self {
                spelled: spelled_root.filter(|path| *path != root),
                known,
                seat_admin: seat,
                root,
                data,
                cwd: start,
            }));
        }
        Ok(None)
    }

    /// An existing path named by an argument that git must be able to read.
    fn readable(&self, value: &str) -> Option<PathBuf> {
        let path = PathBuf::from(value);
        // The sandbox has its own devices; a setting such as
        // `core.hooksPath=/dev/null` must not put a read-only one over them.
        if !path.is_absolute() || path.starts_with("/dev") || !path.exists() {
            return None;
        }
        let real = std::fs::canonicalize(&path).ok()?;
        // Never a folder that holds the workspace or the data folder.
        (!self.root.starts_with(&real)
            && !self.data.starts_with(&real)
            && !real.starts_with(&self.root))
        .then(|| lexical(&path))
    }

    /// The caller-provided git pointers as (writable, path) pairs, for
    /// the sandbox binds: the repository redirects (`GIT_DIR`,
    /// `GIT_WORK_TREE`, `GIT_COMMON_DIR`), the index file, and the
    /// object stores. Only usable ones are named; a missing path, a
    /// link in its place, or the wrong kind is silently skipped, never
    /// bound and never an error. Git's own semantics for such values
    /// then apply (a missing index reads as empty), which pass-through
    /// callers rely on; a caller that needs a pointer checks it itself
    /// before asking.
    fn usable_git_pointers(&self, env: &BTreeMap<String, String>) -> Vec<(bool, PathBuf)> {
        let mut out = Vec::new();
        for (name, directory, writable) in [
            ("GIT_DIR", true, true),
            ("GIT_WORK_TREE", true, true),
            ("GIT_COMMON_DIR", true, true),
            ("GIT_INDEX_FILE", false, true),
            ("GIT_OBJECT_DIRECTORY", true, false),
        ] {
            if let Some(value) = env.get(name)
                && let Ok(path) = self.git_pointer(value, directory)
            {
                out.push((writable, path));
            }
        }
        if let Some(alternates) = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
            for dir in alternates.split(':') {
                if dir.is_empty() {
                    continue;
                }
                if let Ok(path) = self.git_pointer(dir, true) {
                    out.push((false, path));
                }
            }
        }
        out
    }

    /// A caller-provided git pointer (`GIT_INDEX_FILE`, object stores):
    /// absolute, present, the expected kind (git writes the index file),
    /// and no link in its place or its parent's. Anything else refuses
    /// the command, since git would read a missing path as empty and
    /// succeed with wrong results.
    fn git_pointer(&self, value: &str, directory: bool) -> io::Result<PathBuf> {
        let path = PathBuf::from(value);
        let usable = path.is_absolute()
            && path
                .symlink_metadata()
                .is_ok_and(|meta| !meta.is_symlink() && meta.is_dir() == directory)
            && path
                .parent()
                .is_some_and(|parent| parent.symlink_metadata().is_ok_and(|meta| meta.is_dir()));
        usable.then(|| lexical(&path)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("git pointer is not usable: {value}"),
            )
        })
    }

    /// The folder is one wefton is filling, and nothing else the command names could hold
    /// an agent's writing. Each word is judged whole and, for `key=value`
    /// settings, its value too: an absolute word in a data folder outside
    /// this one refuses the neutral way, whatever the spelling (`=` in
    /// the path hides nothing). Calls that read another repository as a
    /// remote never reach this question with a sandbox: the caller
    /// confines those by their subcommand alone.
    pub(super) fn only_wefton_wrote(&self, args: &[OsString]) -> bool {
        if self.known.is_some()
            || !FILLING
                .lock()
                .is_ok_and(|folders| folders.contains(&self.root))
        {
            return false;
        }
        args.iter().all(|arg| {
            let word = arg.to_string_lossy();
            [word.as_ref(), word.rsplit('=').next().unwrap_or(&word)]
                .iter()
                .all(|text| {
                    let path = Path::new(text);
                    !path.is_absolute()
                        || !in_data_folder(path)
                        || path
                            .canonicalize()
                            .is_ok_and(|real| real.starts_with(&self.root))
                })
        })
    }

    /// All git admin folders in reach (primary, existing worktrees,
    /// existing modules/**, and writable GIT_DIR / GIT_COMMON_DIR
    /// pointers), shallowest first. A breached discovery bound refuses the
    /// confined command by name instead of protecting half.
    pub(super) fn discover_admins(
        &self,
        env: &std::collections::BTreeMap<String, String>,
        subcommand_name: &str,
    ) -> io::Result<Vec<AdminTarget>> {
        let mut admin_map: std::collections::BTreeMap<PathBuf, AdminKind> =
            std::collections::BTreeMap::new();
        if let Some(known) = &self.known {
            add_admin_with_children(
                &known.common,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        if let Some(admin) = &self.seat_admin {
            add_admin_with_children(
                admin,
                AdminKind::WorktreeAdmin,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        let dotgit = self.root.join(".git");
        if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            add_admin_with_children(
                &dotgit,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        } else if is_bare_root(&self.root) {
            add_admin_with_children(
                &self.root,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        for name in ["GIT_DIR", "GIT_COMMON_DIR"] {
            if let Some(value) = env.get(name)
                && let Ok(path) = self.git_pointer(value, true)
            {
                add_admin_with_children(
                    &path,
                    AdminKind::Primary,
                    &mut admin_map,
                    &self.root,
                    subcommand_name,
                )?;
            }
        }
        let mut admins: Vec<AdminTarget> = admin_map
            .into_iter()
            .map(|(path, kind)| AdminTarget { path, kind })
            .collect();
        admins.sort_by(|a, b| {
            a.path
                .components()
                .count()
                .cmp(&b.path.components().count())
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(admins)
    }

    pub(super) fn confine(
        &self,
        git_args: Vec<OsString>,
        env: &BTreeMap<String, String>,
    ) -> io::Result<HostGit> {
        let filter = crate::sealed_filter::SealedFilter::create().map_err(|error| {
            io::Error::new(
                error.kind(),
                "no system-call filter for this computer / 這台電腦沒有系統呼叫過濾器",
            )
        })?;
        // Confined git keeps the host root: it unshares everything but
        // mounts no new root. The filter rides along from memory.
        let mut args: Vec<OsString> = ["--seccomp".to_owned(), filter.fd_number()]
            .into_iter()
            .map(OsString::from)
            .chain(
                [
                    "--new-session",
                    "--unshare-all",
                    "--cap-drop",
                    "ALL",
                    "--ro-bind",
                    "/usr",
                    "/usr",
                ]
                .map(OsString::from),
            )
            .collect();
        args.push("--die-with-parent".into());
        for dir in [
            "/bin",
            "/lib",
            "/lib64",
            "/etc/alternatives",
            "/etc/ld.so.cache",
        ] {
            args.extend(["--ro-bind-try", dir, dir].map(OsString::from));
        }
        args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(OsString::from));
        // The seat's known git folder, verified against the work tree's `.git` when the
        // workspace was found: objects and refs are shared with the repository; its
        // instructions are locked down by Wall 1 + Wall 2 after all writable binds.
        if let Some(known) = &self.known {
            let path = &known.common;
            args.extend(["--bind".into(), path.into(), path.into()]);
        }
        // The seat's own admin folder below it, kept only after its back link named this
        // seat back and its `commondir` matched the known folder: git reads the seat's
        // index and refs there and writes its locks there, so it stays writable. Nothing
        // else a repository file names is ever bound.
        if let Some(admin) = &self.seat_admin {
            args.extend(["--bind".into(), admin.into(), admin.into()]);
        }
        if let Some(target) = creation_target(&git_args, &self.cwd, &self.root) {
            // The command creates this folder outside the workspace: make
            // it on the host and bind it in, or the creation lands in the
            // sandbox's scratch and is silently lost. Whole parents, as
            // git makes them (`worktree add`, `clone` and `init` all make
            // missing parents); what cannot be made is refused with its
            // name, never silently lost. The bind also covers the spelled
            // path, whose parents may be links the sandbox does not see.
            let refused = |error: std::io::Error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create the git target folder {}: {error} / \
                         無法建立 git 目標目錄{}：{error}",
                        target.display(),
                        target.display()
                    ),
                )
            };
            std::fs::create_dir_all(&target).map_err(refused)?;
            let real = std::fs::canonicalize(&target).map_err(refused)?;
            if !real.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(refused(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "the git target {} is not a folder / git 目標{}不是目錄",
                        target.display(),
                        target.display()
                    ),
                )));
            }
            let spelled = lexical(&target);
            let same = spelled == real;
            args.extend(["--bind".into(), real.clone().into(), real.clone().into()]);
            if !same {
                args.extend(["--bind".into(), real.into(), spelled.into_os_string()]);
            }
        }
        // A review reads a worker's objects from its own repository through
        // alternates: what git is told to read must be visible inside, read
        // only. The same checks as for paths in arguments apply.
        if let Some(alternates) = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
            for dir in alternates.split(':') {
                if let Some(path) = self.readable(dir) {
                    args.extend(["--ro-bind".into(), path.clone().into(), path.into()]);
                }
            }
        }
        for arg in &git_args {
            let text = arg.to_string_lossy();
            let value = text
                .split_once('=')
                .map_or(text.as_ref(), |(_, value)| value);
            // The word whole first: a source path that holds `=` is a
            // path, not a setting, and the sandbox must see it too. The
            // `key=value` value stays for `-c` settings.
            if let Some(path) = self
                .readable(text.as_ref())
                .or_else(|| self.readable(value))
            {
                // An empty folder is where git was asked to create something.
                // A link in its place is refused; what a concurrent writer
                // swaps in after this check is as it is for any two
                // processes mounting the same path.
                let empty = path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    && path.parent().is_none_or(|parent| {
                        parent.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    })
                    && std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none());
                let bind = if empty { "--bind" } else { "--ro-bind" };
                args.extend([bind.into(), path.clone().into(), path.clone().into()]);
                // A source that names its git folder outside itself (a linked
                // worktree, a submodule, a linked `.git`): confined git reads
                // the same folders host git would, read-only, under the same
                // checks as any bound path.
                for extra in source_git_dirs(&path) {
                    if let Some(bound) = self.readable(&extra.to_string_lossy()) {
                        args.extend(["--ro-bind".into(), bound.clone().into(), bound.into()]);
                    }
                }
            }
        }
        // Caller-provided git pointers outside the workspace: the code index's
        // kept index copy (read and refreshed), and the review import's
        // quarantine object stores (read). Bound in as spelled.
        for (writable, path) in self.usable_git_pointers(env) {
            let bind = if writable { "--bind" } else { "--ro-bind" };
            args.extend([bind.into(), path.clone().into(), path.into()]);
        }
        // The caller's own git: a wrapper runs confined, with the
        // same bounds as the git it stands in for. The sandbox gets
        // nothing writable but the workspace and its own scratch, so
        // only the file itself (spelled and real path) and its prefix
        // libraries are bound, read-only; the folder that holds it is
        // never bound. Under the workspace or the system folders it is
        // covered already; unresolvable, the word stays `git`, as
        // before; unstartable inside, the system git answers, or the
        // command is refused naming the file.
        let (resolved, git_binds) = resolve_caller_git(env, &self.root, Path::new(SYSTEM_GIT))?;
        for bind in &git_binds {
            args.extend([
                "--ro-bind".into(),
                bind.as_os_str().to_owned(),
                bind.as_os_str().to_owned(),
            ]);
        }
        for dest in std::iter::once(&self.root).chain(&self.spelled) {
            args.extend([
                "--bind".into(),
                self.root.clone().into_os_string(),
                dest.clone().into_os_string(),
            ]);
        }
        // Collect all git admin folders in reach (primary, existing worktrees,
        // existing modules/**, and writable GIT_DIR / GIT_COMMON_DIR pointers),
        // read config names from every scope (no program started), neutralize
        // every non-allow-listed driver via GIT_CONFIG_COUNT, and mount
        // existing Wall 1 instruction entries read-only (never creating any
        // absent entry in a person's `.git`).
        let display_args = crate::git_drivers::user_display_args(&git_args);
        let subcommand = subcommand_kind(&git_args);
        let subcommand_name = git_args
            .get(command_at(&git_args))
            .map(|word| word.to_string_lossy().into_owned())
            .unwrap_or_else(|| "git".to_owned());
        let admins = self.discover_admins(env, &subcommand_name)?;
        let admin_paths: Vec<PathBuf> = admins.iter().map(|admin| admin.path.clone()).collect();
        let merged =
            crate::git_drivers::collect_merged_config(&admin_paths, env).map_err(|error| {
                discovery_refusal(
                    &self.root,
                    &subcommand_name,
                    &format!("cannot verify git settings: {error}")
                        .chars()
                        .take(200)
                        .collect::<String>(),
                )
            })?;
        let neutralization = crate::git_drivers::build_neutralization(
            &self.root,
            &self.data,
            &admin_paths,
            &merged,
            env,
        );
        for bind in &neutralization.extra_ro_binds {
            args.extend([
                "--ro-bind".into(),
                bind.as_os_str().to_owned(),
                bind.as_os_str().to_owned(),
            ]);
        }
        if !admins.is_empty() {
            let symlink_targets = wall1_symlink_targets(&admins);
            let instructions = crate::git_drivers::worktree_instruction_paths(
                &self.root,
                &admin_paths,
                &merged,
                env,
            );
            emit_wall1_mounts(
                &mut args,
                &self.root,
                self.spelled.as_deref(),
                &admins,
                subcommand,
                &symlink_targets,
                &instructions,
            );
        }
        // The start folder exists inside only when it is on the way to, or in, the workspace.
        let chdir = if self.cwd.starts_with(&self.root)
            || self
                .spelled
                .as_ref()
                .is_some_and(|path| self.cwd.starts_with(path))
            || self.root.starts_with(&self.cwd)
        {
            self.cwd.clone()
        } else {
            PathBuf::from("/")
        };
        args.extend(["--chdir".into(), chdir.into_os_string()]);
        // A repository include.path that names a file outside the workspace is not bound: git
        // runs without it, silently skipping the unreadable include as it does for any missing one.
        let mut kept = kept_env(env);
        crate::git_drivers::apply_config_overrides(&mut kept, &neutralization.overrides);
        args.push("--clearenv".into());
        for (key, value) in &kept {
            args.extend(["--setenv".into(), key.into(), value.into()]);
        }
        // Wefton's own mark: confined git runs programs the repository
        // names, so a person inside is refused like in a turn.
        args.extend(wefton_contracts::sandbox_role::sandbox_mark_argv().map(OsString::from));
        args.extend(["--", "/usr/bin/prlimit"].map(OsString::from));
        // Reading out or packing a whole project takes processor time with its size.
        let whole = git_args.get(command_at(&git_args)).is_some_and(|command| {
            [
                "cat-file",
                "diff",
                "diff-tree",
                "ls-tree",
                "pack-objects",
                "index-pack",
                "hash-object",
                "read-tree",
                "write-tree",
                "commit-tree",
                "update-index",
            ]
            .iter()
            .any(|name| command == name)
        });
        args.extend(LIMITS.map(|limit| match limit {
            "--cpu=120" if whole => OsString::from("--cpu=7200"),
            limit => OsString::from(limit),
        }));
        let word: OsString = resolved
            .as_deref()
            .map(|spelled| spelled.as_os_str().to_owned())
            .unwrap_or_else(|| "git".into());
        args.extend(["--".into(), word]);
        for setting in SIZE_SETTINGS {
            args.extend(["-c".into(), setting.into()]);
        }
        let hardened = harden_diff_and_pager_args(git_args, !neutralization.has_allowed_textconv);
        args.extend(hardened);
        let program = ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
            .into_iter()
            .find(|path| Path::new(path).is_file())
            .unwrap_or("bwrap");
        Ok(HostGit {
            program: program.into(),
            args,
            env: kept,
            confined: true,
            filter: Some(std::sync::Arc::new(filter)),
            neutralized_filters: neutralization.neutralized_filters,
            neutralized_merge_drivers: neutralization.neutralized_merge_drivers,
            display_args,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    #[test]
    fn git_pointers_outside_the_workspace_are_bound_in() {
        let usable = sandboxed();
        let outside = folder("gitptr");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let index = outside.join("copy.index");
        std::fs::write(&index, "index").unwrap();
        let objects = outside.join("objects");
        std::fs::create_dir(&objects).unwrap();
        let alt = outside.join("alt");
        std::fs::create_dir(&alt).unwrap();
        // A second repository the caller redirects to.
        let other = outside.join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let env = BTreeMap::from([
            (
                "GIT_INDEX_FILE".to_string(),
                index.to_string_lossy().into_owned(),
            ),
            (
                "GIT_OBJECT_DIRECTORY".to_string(),
                objects.to_string_lossy().into_owned(),
            ),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_string(),
                alt.to_string_lossy().into_owned(),
            ),
            (
                "GIT_DIR".to_string(),
                other.join(".git").to_string_lossy().into_owned(),
            ),
            (
                "GIT_WORK_TREE".to_string(),
                other.to_string_lossy().into_owned(),
            ),
        ]);
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        // Without a sandbox there is nothing to bind: direct git sees
        // the whole machine, so the pointers need no binds at all.
        if !usable {
            assert_neutered_direct(&prepared);
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        // The index copy is refreshed in place; the object stores are read.
        // (Direct git needs no binds: it already sees the whole machine.)
        if usable {
            for (flag, path) in [
                ("--bind", index.to_string_lossy().into_owned()),
                ("--ro-bind", objects.to_string_lossy().into_owned()),
                ("--ro-bind", alt.to_string_lossy().into_owned()),
                ("--bind", other.join(".git").to_string_lossy().into_owned()),
                ("--bind", other.to_string_lossy().into_owned()),
            ] {
                assert!(
                    words
                        .windows(3)
                        .any(|pair| pair[0] == flag && pair[1] == path && pair[2] == path),
                    "{flag} {path}: {words:?}"
                );
            }
        }
        // An unusable pointer is silently skipped, never bound and never
        // an error: git's own semantics apply, which pass-through
        // callers rely on. A missing path, a link in its place, and the
        // wrong kind (git writes the index file, and reads object stores
        // as folders) all prepare fine, with no bind naming them.
        let link = outside.join("link.index");
        std::os::unix::fs::symlink(&index, &link).unwrap();
        for (name, value) in [
            (
                "GIT_INDEX_FILE",
                outside.join("gone.index").to_string_lossy().into_owned(),
            ),
            ("GIT_INDEX_FILE", link.to_string_lossy().into_owned()),
            ("GIT_INDEX_FILE", objects.to_string_lossy().into_owned()),
            ("GIT_OBJECT_DIRECTORY", index.to_string_lossy().into_owned()),
        ] {
            let env = BTreeMap::from([(name.to_string(), value.clone())]);
            let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
            assert_eq!(prepared.confined, usable);
            let words: Vec<String> = prepared
                .args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            // No bind triple names it (the value itself still reaches
            // git through the environment, as git's own semantics say).
            assert!(
                !words
                    .windows(3)
                    .any(|pair| (pair[0] == "--bind" || pair[0] == "--ro-bind")
                        && pair[1] == value
                        && pair[2] == value),
                "{name} {value}: {words:?}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn bare_repository_is_confined_and_a_link_is_never_bound_writable() {
        let usable = sandboxed();
        let outside = folder("barelink");
        let bare = outside.join("bare.git");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        assert_eq!(
            host_git(&bare, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // A link where git was asked to create something is mounted
        // read-only, never writable.
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let target = outside.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = outside.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let prepared = host_git(
            &repo,
            [
                "clone",
                "--",
                repo.to_str().unwrap(),
                link.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let link = link.to_string_lossy().into_owned();
        assert!(
            words
                .windows(3)
                .any(|pair| pair[0] == "--ro-bind" && pair[1] == link && pair[2] == link),
            "{words:?}"
        );
        assert!(
            !words
                .windows(2)
                .any(|pair| pair[0] == "--bind" && pair[1] == link),
            "{words:?}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }
}
