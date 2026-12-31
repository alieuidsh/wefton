use super::*;
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, ListedKind};

/// Whether `name` is git's own unfinished object directory directly under
/// `objects/`: `tmp_objdir-<prefix>-XXXXXX` (git's `tmp_objdir.c` formats
/// `%s/tmp_objdir-%s-XXXXXX`, e.g. `tmp_objdir-remerge-diff-BqGZ2u`). Only
/// this prefix, only at this level; nothing else is ever skipped.
fn is_git_tmp_objdir(name: &Path) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with("tmp_objdir-"))
}

/// Whether `name` is git's own unfinished pack file directly under
/// `objects/pack/`: `tmp_<kind>_XXXXXX` (git formats `pack/tmp_pack_XXXXXX`,
/// `pack/tmp_idx_XXXXXX`, `pack/tmp_rev_XXXXXX`, ...). Only this prefix,
/// only at this level.
fn is_git_pack_tmp(name: &Path) -> bool {
    name.to_str().is_some_and(|name| name.starts_with("tmp_"))
}

fn checked_objects(root: &dyn FilesystemBoundary) -> Result<(), WeftonError> {
    let mut directories = vec![PathBuf::from("objects")];
    while let Some(dir) = directories.pop() {
        for entry in root.list_entries(&dir).map_err(|_| reviewed_mismatch())? {
            // Git's own unfinished work, left when a look is stopped: left
            // out, never refused. Only git's names, only at git's levels;
            // git itself never reads objects from these names.
            if dir == Path::new("objects")
                && entry.kind == ListedKind::Directory
                && is_git_tmp_objdir(&entry.name)
            {
                continue;
            }
            if dir == Path::new("objects/pack") && is_git_pack_tmp(&entry.name) {
                continue;
            }
            let path = dir.join(&entry.name);
            match entry.kind {
                ListedKind::Directory if dir == Path::new("objects") => directories.push(path),
                ListedKind::File
                    if path != Path::new("objects/info/alternates")
                        && path != Path::new("objects/info/http-alternates") => {}
                _ => return Err(reviewed_mismatch()),
            }
        }
    }
    Ok(())
}

pub(super) struct Source {
    admin: Box<dyn FilesystemBoundary>,
    objects: PathBuf,
    pin: Box<dyn PinnedEntry>,
    repair_tip: Option<String>,
}

impl Source {
    pub(super) fn open(
        state: &dyn StatePorts,
        project: &StoredRecord,
        task: &StoredRecord,
        branch: &str,
        expected: &str,
        tip: &str,
        actor: Option<&str>,
    ) -> Result<Self, WeftonError> {
        let task_id = task.id.as_str();
        let project_id = project.id.as_str();
        let retry =
            |integration: &str| promote_retry(task_id, project_id, actor, integration, expected);
        let agent = state
            .project_store(&project.id)?
            .get(
                "agents",
                field(task, "assignee").ok_or_else(reviewed_mismatch)?,
            )?
            .filter(|row| {
                field(row, "projectId") == Some(&project.id)
                    && field(row, "role") == Some("worker")
                    && field(row, "base") == Some(expected)
            })
            .ok_or_else(|| {
                reviewed_mismatch_for(
                    task_id,
                    project_id,
                    actor,
                    branch,
                    expected,
                    "the task's worker record cannot be read",
                    "無法讀取任務的工作者紀錄",
                )
            })?;
        let name = field(&agent, "name").ok_or_else(reviewed_mismatch)?;
        // Folder and branch come from what was written down with the seat
        // when it was made; neither is derived from the other, or from the
        // seat name. A seat stored before branches were written down keeps
        // the name-derived branch, so stuck work in an old store still
        // promotes: what is promoted stays exactly the reviewed commit.
        let assigned_ref = wefton_projects::worktree_alloc::seat_branch_ref(
            field(&agent, "branch"),
            Some(name),
            &project.id,
        )
        .map_err(|_| reviewed_mismatch())?;
        if branch != assigned_ref {
            let command = retry(&assigned_ref);
            let held = wefton_foundation::redact::held_value_registry();
            let shown_branch = wefton_contracts::outside_text::OutsideText::new(branch)
                .plain_for_person(
                    &held,
                    wefton_contracts::outside_text::PersonStyle::OneLine,
                    200,
                );
            return Err(refusal(
                ErrorCode::Conflict,
                "promote_review_mismatch",
                &format!(
                    "Review does not match the integration commit ({shown_branch} is not the task's worker branch {assigned_ref}); retry: {command} / 審查與整合提交不符（{shown_branch} 不是此任務的工作分支 {assigned_ref}）；請重試：{command}"
                ),
            ));
        }
        let fs = state.filesystem();
        // The folder is the one written down with the seat, never the
        // folder the seat name would spell: project open may already hold
        // `worktrees/<project>/worker`, so a seat named `worker` can stand
        // in `worker-2` on branch `.../worker`.
        let stored = field(&agent, "worktree").ok_or_else(|| {
            reviewed_mismatch_for(
                task_id,
                project_id,
                actor,
                branch,
                expected,
                "the task's worker record names no worktree",
                "任務的工作者紀錄未寫工作工作樹",
            )
        })?;
        let stored_path = PathBuf::from(stored);
        let root = fs.bound_data_root()?.join("worktrees").join(&project.id);
        // Containment is decided on resolved paths: a stored path with
        // `..` in it, or a link inside the project that points out of it,
        // does not lie inside the project however it is spelled.
        let Some(path) = resolved_inside(&root, &stored_path) else {
            let command = retry(branch);
            return Err(refusal(
                ErrorCode::Conflict,
                "promote_review_mismatch",
                &format!(
                    "Review does not match the integration commit (the worker worktree for {name} is no longer at {}); re-seat the worker, then retry: {command} / 審查與整合提交不符（{name} 的工作工作樹已不在 {}）；請重新安置工作者後重試：{command}",
                    stored_path.display(),
                    stored_path.display(),
                ),
            ));
        };
        let dir = path.join(".git");
        let objects = dir.join("objects");
        let pin = fs
            .checked_path(&objects, false)
            .map_err(|_| reviewed_mismatch())?;
        let admin = fs.acquire(&AcquisitionRequest {
            registered_source: dir.clone(),
            authorized_identity: fs
                .checked_path(&dir, false)?
                .identity()
                .ok_or_else(reviewed_mismatch)?,
        })?;
        let source = Self {
            admin,
            objects,
            pin,
            repair_tip: wefton_feature_ports::review_freshness::repair_tip(&task.fields)
                .filter(|published| *published == tip)
                .map(str::to_owned),
        };
        if !tip.is_empty() {
            source.check_context(branch, tip, task_id, project_id, actor, expected)?;
        } else {
            source.tip(branch)?;
        }
        checked_objects(source.admin.as_ref())?;
        Ok(source)
    }

    pub(super) fn tip(&self, branch: &str) -> Result<String, WeftonError> {
        let bytes = self.admin.read_bounded(Path::new(branch), 64)?;
        let oid = std::str::from_utf8(&bytes)
            .map_err(|_| reviewed_mismatch())?
            .trim_end();
        if !is_oid(oid) {
            return Err(reviewed_mismatch());
        }
        self.check(branch, oid)?;
        Ok(oid.to_owned())
    }
    pub(super) fn check(&self, branch: &str, tip: &str) -> Result<(), WeftonError> {
        self.check_context(branch, tip, "", "", None, "")
    }
    pub(super) fn check_context(
        &self,
        branch: &str,
        tip: &str,
        task_id: &str,
        project_id: &str,
        actor: Option<&str>,
        expected: &str,
    ) -> Result<(), WeftonError> {
        self.pin.check_parents()?;
        self.pin.check()?;
        self.admin.validate_for_launch()?;
        let read = |name: &str| {
            self.admin
                .read_bounded(Path::new(name), 2048)
                .map_err(|_| reviewed_mismatch())
        };
        if self.repair_tip.as_deref() != Some(tip)
            && (read("HEAD")? != format!("ref: {branch}\n").as_bytes()
                || read(branch)? != format!("{tip}\n").as_bytes())
        {
            return Err(if task_id.is_empty() {
                reviewed_mismatch()
            } else {
                reviewed_worker_moved_for(task_id, project_id, actor, branch, expected)
            });
        }
        Ok(())
    }

    // Generate and index the pack in the trusted repository. Install only
    // verified bytes through the registered worker filesystem boundary.
    pub(super) fn deliver_target(
        &self,
        git: &Git<'_>,
        repo: &Path,
        branch: &str,
        base: &str,
        reviewed: &str,
        target: &str,
    ) -> Result<(), WeftonError> {
        self.check(branch, reviewed)?;
        let tmp = pack_folder(repo)?;
        let file = tmp.path().join("target.pack");
        git.pack(repo, &format!("{target}\n^{base}\n"), &file)?;
        let hash = git
            .stdout(
                repo,
                &[
                    "index-pack",
                    "--strict",
                    file.to_str().ok_or_else(repo_unavailable)?,
                ],
            )
            .filter(|h| is_oid(h))
            .ok_or_else(reviewed_mismatch)?;
        let install = |path: String, from: &Path| -> Result<(), WeftonError> {
            let path = Path::new(&path);
            let open = || std::fs::File::open(from).map_err(|_| repo_unavailable());
            let (length, wanted) = digest(&mut open()?)?;
            // A delivered pack is written under a temporary name and
            // renamed when it is complete; what an earlier try left is
            // replaced, not believed.
            let stage = path.with_file_name(format!(
                ".{}.{}.tmp",
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("pack"),
                std::process::id()
            ));
            if let Some(identity) = self.admin.stat(&stage)? {
                self.admin
                    .acquire_owned(&stage, &identity, "restack-pack")?
                    .remove()?;
            }
            let mut staged = self.admin.create_file_from(&stage, &mut open()?, 0o444)?.0;
            let renamed = (|| -> Result<(), WeftonError> {
                match self.admin.stat(path)? {
                    Some(identity) => {
                        let mut destination =
                            self.admin.acquire_owned(path, &identity, "restack-pack")?;
                        staged.rename(&mut *destination)
                    }
                    None => {
                        let mut destination = self.admin.new_rename_destination(path)?;
                        staged.rename(destination.as_mut())
                    }
                }
            })();
            if renamed.is_err() {
                let _ = staged.remove();
            }
            renamed?;
            if self.admin.digest_file(path, length)? != (length, wanted) {
                return Err(reviewed_mismatch());
            }
            Ok(())
        };
        install(format!("objects/pack/pack-{hash}.pack"), &file)?;
        install(
            format!("objects/pack/pack-{hash}.idx"),
            &file.with_extension("idx"),
        )?;
        for oid in [base, reviewed, target] {
            let path = format!("refs/wefton-restack-{oid}");
            let path = Path::new(&path);
            let bytes = format!("{oid}\n").into_bytes();
            if self.admin.stat(path)?.is_none() {
                self.admin.create_file(path, &bytes, 0o444)?;
            }
            if self.admin.read_bounded(path, 2048)? != bytes {
                return Err(reviewed_mismatch());
            }
        }
        let mut environment = git.environment.clone();
        environment.insert(
            "GIT_OBJECT_DIRECTORY".into(),
            self.objects.to_str().ok_or_else(reviewed_mismatch)?.into(),
        );
        let reader = Git {
            port: git.port,
            environment,
            repo: git.repo.clone(),
            verified: git.verified.clone(),
            reopen_command: git.reopen_command.clone(),
        };
        if !reader.is_commit(repo, target)
            || !reader.ok(
                repo,
                &["rev-list", "--objects", "--quiet", target, reviewed, base],
            )
        {
            return Err(reviewed_mismatch());
        }
        self.check(branch, reviewed)
    }

    pub(super) fn import(
        &self,
        git: &Git<'_>,
        path: &Path,
        tip: &str,
        base: &str,
    ) -> Result<(), WeftonError> {
        let objects = self
            .objects
            .to_str()
            .filter(|s| safe_text(s) && !s.contains([if cfg!(windows) { ';' } else { ':' }, '"']))
            .ok_or_else(reviewed_mismatch)?;
        let mut environment = git.environment.clone();
        environment.extend([
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES".into(), objects.into()),
            ("GIT_NO_LAZY_FETCH".into(), "1".into()),
            ("GIT_ALLOW_PROTOCOL".into(), String::new()),
        ]);
        let reader = Git {
            port: git.port,
            environment,
            repo: git.repo.clone(),
            verified: git.verified.clone(),
            reopen_command: git.reopen_command.clone(),
        };
        let tmp = pack_folder(path)?;
        let pack = tmp.path().join("import.pack");
        reader.pack(path, &format!("{tip}\n^{base}\n"), &pack)?;
        git.fed(path, &["index-pack", "--strict", "--stdin"], &pack)?;
        if !git.is_commit(path, tip) {
            return Err(reviewed_mismatch());
        }
        Ok(())
    }
}

/// The resolved seat folder, when it lies inside the resolved project
/// worktree root. Both sides are canonicalized first, so `..` segments
/// and links are judged by where they land, not by how they are spelled.
/// `None` for a relative, missing, escaping or root-equal path.
fn resolved_inside(root: &Path, stored: &Path) -> Option<PathBuf> {
    if !stored.is_absolute() {
        return None;
    }
    let resolved_root = root.canonicalize().ok()?;
    let resolved = stored.canonicalize().ok()?;
    (resolved != resolved_root && resolved.starts_with(&resolved_root)).then_some(resolved)
}

/// Where a pack is kept while it is checked: beside the repository, so that a large one
/// does not fill a temporary folder that lives in memory.
fn pack_folder(repository: &Path) -> Result<tempfile::TempDir, WeftonError> {
    let objects = repository.join(".git/objects");
    let bare_objects = repository.join("objects");
    if objects.is_dir() {
        tempfile::Builder::new()
            .prefix("tmp_objdir-wefton-pack-")
            .tempdir_in(objects)
    } else if bare_objects.is_dir() {
        tempfile::Builder::new()
            .prefix("tmp_objdir-wefton-pack-")
            .tempdir_in(bare_objects)
    } else {
        tempfile::tempdir()
    }
    .map_err(|_| repo_unavailable())
}

fn digest(file: &mut std::fs::File) -> Result<(u64, String), WeftonError> {
    use sha2::Digest;
    use std::io::Read;
    let mut hash = sha2::Sha256::new();
    let mut block = vec![0_u8; 128 * 1024];
    let mut length = 0_u64;
    loop {
        let count = file.read(&mut block).map_err(|_| repo_unavailable())?;
        if count == 0 {
            break;
        }
        length += count as u64;
        hash.update(&block[..count]);
    }
    let hex = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((length, hex))
}

#[cfg(test)]
mod resolved_inside_tests {
    use super::*;

    #[test]
    fn containment_is_judged_on_resolved_paths() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("worktrees/proj");
        let worker = root.join("worker");
        std::fs::create_dir_all(&worker).unwrap();
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        // A plain inside path, and one whose `..` stays inside, resolve in.
        assert_eq!(resolved_inside(&root, &worker), Some(worker.clone()));
        assert_eq!(
            resolved_inside(&root, &root.join("worker/../worker")),
            Some(worker.clone())
        );
        // A `..` that leaves the project, the root itself, and a relative
        // spelling never lie inside.
        assert_eq!(
            resolved_inside(&root, &root.join("worker/../../outside")),
            None
        );
        assert_eq!(resolved_inside(&root, &root), None);
        assert_eq!(
            resolved_inside(&root, Path::new("worktrees/proj/worker")),
            None
        );
        // A link inside the project that points out of it resolves out.
        #[cfg(unix)]
        {
            let link = root.join("link-out");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(resolved_inside(&root, &link), None);
        }
    }
}
