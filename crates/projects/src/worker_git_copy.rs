use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_policy_records::{EffectivePolicy, GitMetadataAuthority};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::git_identity::{GitIdentity, config_block, resolve_for_tree};
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::intake::{EffectAuthorization, EffectScope};
use wefton_feature_ports::projects::{
    WorkerGitCopy, WorkerGitCopyRelease, WorkerGitCopyReleaseRequest, WorkerGitCopyRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text, validate_id};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, ListedKind,
};

const BRANCH: &str = "wefton/worker";
const BRANCH_REF: &str = "refs/heads/wefton/worker";
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

#[derive(Clone)]
struct CopyRecord {
    authority: GitMetadataAuthority,
    scope: EffectScope,
    parent: EntryIdentity,
    worktree: EntryIdentity,
    metadata: EntryIdentity,
}

#[derive(Default)]
pub(crate) struct WorkerCopies(Mutex<BTreeMap<String, CopyRecord>>);

fn error(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
    )
}

fn cleanup_unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "git_metadata_cleanup_unavailable",
        "worker Git copy cleanup is unavailable",
    )
}

pub(crate) fn mismatch() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        "git_metadata_scope_mismatch",
        "worker Git copy scope or identity differs",
    )
}

fn copy_limit() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "copy_unavailable",
        "worker Git copy exceeds its budget",
    )
}

struct Budget<'a> {
    elapsed: Box<dyn Fn() -> Duration + Send + Sync>,
    clock: &'a dyn ClockPort,
    deadline: &'a PlatformDeadline,
    bytes: u64,
}

impl<'a> Budget<'a> {
    fn new(clock: &'a dyn ClockPort, deadline: &'a PlatformDeadline, bytes: u64) -> Self {
        Self {
            elapsed: clock.elapsed_origin(),
            clock,
            deadline,
            bytes,
        }
    }

    fn time(&self, needed: Duration) -> Result<(), WeftonError> {
        let left =
            Duration::from_millis(self.deadline.remaining_ms).saturating_sub((self.elapsed)());
        let absolute = self
            .deadline
            .absolute_not_after_utc
            .filter(|_| self.deadline.clock_evidence == ClockEvidence::Verified);
        if left <= needed
            || absolute.is_some_and(|end| {
                end.duration_since(self.clock.now()).unwrap_or_default() <= needed
            })
        {
            return Err(copy_limit());
        }
        Ok(())
    }

    fn charge(&mut self, bytes: u64) -> Result<(), WeftonError> {
        self.time(Duration::ZERO)?;
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(copy_limit)?;
        Ok(())
    }

    fn read(&mut self, fs: &dyn FilesystemBoundary, path: &Path) -> Result<Vec<u8>, WeftonError> {
        self.time(Duration::ZERO)?;
        let max = self.bytes.min(MAX_FILE_BYTES as u64) as usize;
        let bytes = fs.read_bounded(path, max + 1)?;
        if bytes.len() > max {
            return Err(copy_limit());
        }
        self.charge(bytes.len() as u64)?;
        Ok(bytes)
    }
}

fn directory(fs: &dyn FilesystemPort, path: &Path) -> Result<EntryIdentity, WeftonError> {
    let pin = fs.checked_path(path, false)?;
    pin.check()?;
    pin.identity()
        .filter(|id| id.kind == EntryKind::Directory)
        .ok_or_else(mismatch)
}

fn acquire(
    fs: &dyn FilesystemPort,
    path: &Path,
    identity: &EntryIdentity,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    fs.acquire(&AcquisitionRequest {
        registered_source: path.to_owned(),
        authorized_identity: identity.clone(),
    })
}

fn identity_ref(id: &EntryIdentity) -> String {
    let (sign, time) = match id.birth_time.duration_since(UNIX_EPOCH) {
        Ok(time) => ('+', time),
        Err(error) => ('-', error.duration()),
    };
    format!(
        "ei1:{}:{}:d:{sign}{}:{:09}",
        id.device,
        id.inode,
        time.as_secs(),
        time.subsec_nanos()
    )
}

fn absolute_local(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        && !path.to_string_lossy().starts_with("\\\\")
        && !path.to_string_lossy().starts_with("//")
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn source_head(
    source: &dyn FilesystemBoundary,
    budget: &mut Budget<'_>,
) -> Result<String, WeftonError> {
    if !matches!(source.stat(Path::new(".git"))?, Some(id) if id.kind == EntryKind::Directory) {
        return Err(unavailable());
    }
    for path in [".git/shallow", ".git/commondir"] {
        if source.stat(Path::new(path))?.is_some() {
            return Err(unavailable());
        }
    }
    let raw = budget.read(source, Path::new(".git/HEAD"))?;
    let raw = std::str::from_utf8(&raw).map_err(|_| unavailable())?.trim();
    let Some(reference) = raw.strip_prefix("ref: ") else {
        return is_hex(raw, 40)
            .then(|| raw.to_owned())
            .ok_or_else(unavailable);
    };
    let name = reference
        .strip_prefix("refs/heads/")
        .ok_or_else(unavailable)?;
    if !name.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with(".lock")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    }) {
        return Err(unavailable());
    }
    let loose = Path::new(".git").join(reference);
    let packed = Path::new(".git/packed-refs");
    let bytes = if source.stat(&loose)?.is_some() {
        budget.read(source, &loose)?
    } else {
        let bytes = budget.read(source, packed)?;
        let head = std::str::from_utf8(&bytes)
            .map_err(|_| unavailable())?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find_map(|(oid, name)| (reference == name).then_some(oid))
            .ok_or_else(unavailable)?;
        head.as_bytes().to_vec()
    };
    let head = std::str::from_utf8(&bytes)
        .map_err(|_| unavailable())?
        .trim();
    is_hex(head, 40)
        .then(|| head.to_owned())
        .ok_or_else(unavailable)
}

fn copy_objects(
    source: &dyn FilesystemBoundary,
    dest: &dyn FilesystemBoundary,
    budget: &mut Budget<'_>,
) -> Result<(), WeftonError> {
    let root = Path::new(".git/objects");
    let mut count = 0;
    dest.create_directory(root)?;
    for dir in source.list_entries(root)? {
        budget.time(Duration::ZERO)?;
        let name = dir.name.to_str().ok_or_else(unavailable)?;
        if name == "info" {
            if dir.kind != ListedKind::Directory {
                return Err(unavailable());
            }
            for item in ["alternates", "http-alternates"] {
                if source.stat(&root.join("info").join(item))?.is_some() {
                    return Err(unavailable());
                }
            }
            continue;
        }
        let pack = name == "pack";
        if dir.kind != ListedKind::Directory || (!pack && !is_hex(name, 2)) {
            return Err(unavailable());
        }
        let path = root.join(name);
        dest.create_directory(&path)?;
        for entry in source.list_entries(&path)? {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(copy_limit());
            }
            let name = entry.name.to_str().ok_or_else(unavailable)?;
            if pack && name.ends_with(".promisor") {
                return Err(unavailable());
            }
            let object = if pack {
                name.strip_prefix("pack-")
                    .and_then(|suffix| suffix.split_once('.'))
                    .is_some_and(|(hash, ext)| is_hex(hash, 40) && matches!(ext, "pack" | "idx"))
            } else {
                is_hex(name, 38)
            };
            if !object {
                continue;
            }
            if entry.kind != ListedKind::File {
                return Err(unavailable());
            }
            let file = path.join(name);
            let bytes = budget.read(source, &file)?;
            dest.create_file(&file, &bytes, 0o600)?;
        }
    }
    Ok(())
}

fn scoped<T>(
    effects: &dyn EffectAuthorization,
    policy: &EffectivePolicy,
    action: &str,
    scope: &EffectScope,
    effect: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    if policy.scope.project_id != scope.project_id
        || policy.role != "worker"
        || policy.work_access != "rw"
    {
        return Err(mismatch());
    }
    let actor = &policy.actor_ref;
    let evidence = effects.authorize_effect(actor, action, scope)?;
    let mut effect = Some(effect);
    let mut output = None;
    effects.with_effect(&evidence, actor, action, scope, &mut || {
        output = Some(effect.take().ok_or_else(mismatch)?());
        Ok(())
    })?;
    output.ok_or_else(mismatch)?
}

fn effect_scope(project: &str, parent: PathBuf, leaf: &Path, id: &EntryIdentity) -> EffectScope {
    EffectScope {
        project_id: Some(project.into()),
        task_id: None,
        workspace_root: Some(parent),
        workspace_identity: Some(identity_ref(id)),
        resource: leaf.to_str().map(str::to_owned),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    }
}

fn git(
    runner: &dyn GitRunPort,
    env: &ChildEnvironment,
    cwd: &Path,
    args: &[&str],
    budget: &Budget<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    budget.time(GIT_TIMEOUT)?;
    let args = ["--git-dir=.git", "--work-tree=."]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let result = runner
        .run_git(cwd, &args, env, None, whose)
        .map_err(|_| unavailable())?;
    budget.time(Duration::ZERO)?;
    if result.exit_code != 0 {
        return Err(unavailable());
    }
    Ok(result.stdout)
}

fn checkout(
    runner: &dyn GitRunPort,
    env: &ChildEnvironment,
    cwd: &Path,
    dest: &dyn FilesystemBoundary,
    head: &str,
    identity: &GitIdentity,
    budget: &mut Budget<'_>,
) -> Result<(), WeftonError> {
    for dir in [".git/refs", ".git/refs/heads", ".git/refs/heads/wefton"] {
        dest.create_directory(Path::new(dir))?;
    }
    // The host pins the commit identity into the fresh tree: the
    // worker's commits carry it, never one the CLI invents.
    let config = format!(
        "[core]\nrepositoryformatversion = 0\nbare = false\nprotectNTFS = true\nprotectHFS = true\n{}",
        config_block(identity)
    );
    for (path, content) in [
        (".git/HEAD", format!("ref: {BRANCH_REF}\n")),
        (".git/config", config),
        (".git/refs/heads/wefton/worker", format!("{head}\n")),
    ] {
        budget.charge(content.len() as u64)?;
        dest.create_file(Path::new(path), content.as_bytes(), 0o600)?;
    }
    let mut env = env.clone();
    env.retain(|key, _| {
        matches!(
            key.to_ascii_uppercase().as_str(),
            "PATH" | "PATHEXT" | "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP" | "TMPDIR"
        )
    });
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.insert(
        "GIT_CONFIG_GLOBAL".into(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
    );
    env.insert("GIT_ATTR_NOSYSTEM".into(), "1".into());
    env.insert("GIT_ALLOW_PROTOCOL".into(), String::new());
    dest.validate_for_launch()?;
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    if git(
        runner,
        &env,
        cwd,
        &["cat-file", "-t", "HEAD"],
        budget,
        &fresh,
    )? != b"commit\n"
    {
        return Err(unavailable());
    }
    let tree = git(
        runner,
        &env,
        cwd,
        &["ls-tree", "-rlz", "HEAD"],
        budget,
        &fresh,
    )?;
    if !tree.is_empty() && !tree.ends_with(&[0]) {
        return Err(unavailable());
    }
    let entries = tree.strip_suffix(&[0]).unwrap_or(&tree);
    for (index, entry) in entries.split(|byte| *byte == 0).enumerate() {
        if tree.is_empty() {
            break;
        }
        if index >= MAX_ENTRIES {
            return Err(copy_limit());
        }
        let (header, name) = std::str::from_utf8(entry)
            .ok()
            .and_then(|line| line.split_once('\t'))
            .ok_or_else(unavailable)?;
        if !(header.starts_with("100644 blob ") || header.starts_with("100755 blob "))
            || name
                .rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(".gitattributes"))
        {
            return Err(unavailable());
        }
        let bytes = header
            .split_ascii_whitespace()
            .last()
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(unavailable)?;
        budget.charge(bytes)?;
        budget.charge(128 + name.len() as u64)?;
    }
    dest.validate_for_launch()?;
    git(
        runner,
        &env,
        cwd,
        &["read-tree", "--reset", "-u", "HEAD"],
        budget,
        &fresh,
    )?;
    dest.validate_for_launch()
}

impl WorkerCopies {
    // gitrepo-reviewed: prepare
    pub(crate) fn prepare(
        &self,
        (clock, fs): (&dyn ClockPort, &dyn FilesystemPort),
        (runner, env, platform): (&dyn GitRunPort, &ChildEnvironment, &str),
        effects: &dyn EffectAuthorization,
        request: &WorkerGitCopyRequest,
        verify_records: impl Fn() -> Result<(), WeftonError>,
    ) -> Result<WorkerGitCopy, WeftonError> {
        let mut budget = Budget::new(clock, &request.deadline, request.max_bytes);
        let repo = Path::new(request.repo.as_deref().ok_or_else(unavailable)?);
        let target = Path::new(&request.worktree);
        if !absolute_local(repo) || !absolute_local(target) {
            return Err(unavailable());
        }
        validate_id(&request.project_id)?;
        validate_id(&request.owner_agent_id)?;
        budget.time(Duration::ZERO)?;
        let parent = fs.bound_data_root()?.join(&request.project_id);
        let leaf = Path::new(target.file_name().ok_or_else(mismatch)?);
        if target != parent.join(leaf) || target.starts_with(repo) || repo.starts_with(target) {
            return Err(mismatch());
        }
        let parent_id = directory(fs, &parent)?;
        let scope = effect_scope(&request.project_id, parent.clone(), leaf, &parent_id);
        scoped(
            effects,
            &request.policy,
            "worker_git.prepare",
            &scope,
            || {
                verify_records()?;
                let repo_id = directory(fs, repo)?;
                let source = acquire(fs, repo, &repo_id)?;
                let head = source_head(source.as_ref(), &mut budget)?;
                // The commit identity comes from the host: the user's
                // own from the source project's configuration, or a
                // wefton identity naming the owner agent.
                budget.time(GIT_TIMEOUT)?;
                budget.time(GIT_TIMEOUT)?;
                let host_env: BTreeMap<String, String> = env
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                let source_repo = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                    request.verified_git_folder.clone(),
                    repo,
                );
                let identity = resolve_for_tree(
                    runner,
                    repo,
                    &host_env,
                    &request.owner_agent_id,
                    &source_repo,
                );
                let parent = acquire(fs, &parent, &parent_id)?;
                if parent.stat(leaf)?.is_some() {
                    return Err(error(
                        ErrorCode::Conflict,
                        "worker_git_copy_exists",
                        "worker Git copy path already exists",
                    ));
                }
                budget.time(GIT_TIMEOUT)?;
                let id = new_id("gitcopy")?;
                let worktree = parent.create_directory(leaf)?.identity();
                let result = (|| {
                    let dest = acquire(fs, target, &worktree)?;
                    let metadata = if cfg!(windows) && platform == "win32" {
                        #[cfg(not(windows))]
                        unreachable!();
                        #[cfg(windows)]
                        {
                            use crate::worktree_alloc::win_allocate::{CloneScope, initialize};
                            let admin = repo.join(".git");
                            let pin = fs.checked_path(&admin, false)?;
                            let target_pin = fs.checked_path(target, false)?;
                            if target_pin.identity().as_ref() != Some(&worktree) {
                                return Err(mismatch());
                            }
                            let remaining = Duration::from_millis(request.deadline.remaining_ms)
                                .saturating_sub((budget.elapsed)());
                            initialize(
                                CloneScope {
                                    fs,
                                    parent: parent.as_ref(),
                                    source_pin: pin.as_ref(),
                                    source: &admin,
                                    target,
                                    target_pin: target_pin.as_ref(),
                                    branch: BRANCH,
                                    base: &head,
                                    identity: Some(&identity),
                                    timeout: remaining,
                                    max_bytes: budget.bytes,
                                },
                                runner,
                                env,
                                &source_repo,
                            )?;
                            dest.stat(Path::new(".git"))?.ok_or_else(mismatch)?
                        }
                    } else {
                        let metadata = dest.create_directory(Path::new(".git"))?.identity();
                        copy_objects(source.as_ref(), dest.as_ref(), &mut budget)?;
                        checkout(
                            runner,
                            env,
                            target,
                            dest.as_ref(),
                            &head,
                            &identity,
                            &mut budget,
                        )?;
                        metadata
                    };
                    if dest.stat(Path::new(".git"))? != Some(metadata.clone()) {
                        return Err(mismatch());
                    }
                    let authority = GitMetadataAuthority {
                        authority_ref: opaque_id_text(&id).to_owned(),
                        owner_agent_id: request.owner_agent_id.clone(),
                        own_branch_ref: BRANCH_REF.into(),
                        expected_head: head,
                        source_repository_identity: identity_ref(&repo_id),
                        copy_worktree_identity: identity_ref(&worktree),
                        copy_metadata_identity: identity_ref(&metadata),
                    };
                    self.0.lock().map_err(|_| unavailable())?.insert(
                        authority.authority_ref.clone(),
                        CopyRecord {
                            authority: authority.clone(),
                            scope: scope.clone(),
                            parent: parent_id,
                            worktree: worktree.clone(),
                            metadata,
                        },
                    );
                    Ok(WorkerGitCopy {
                        created: true,
                        path: request.worktree.clone(),
                        branch: Some(BRANCH.into()),
                        authority,
                    })
                })();
                if result.as_ref().is_err_and(|error| {
                    error.details.get("reason")
                        != Some(&JsonValue::String("cleanup_unconfirmed".into()))
                }) {
                    parent
                        .remove_tree_expect(leaf, &worktree)
                        .map_err(|_| cleanup_unavailable())?;
                }
                result
            },
        )
    }

    pub(crate) fn release(
        &self,
        clock: &dyn ClockPort,
        fs: &dyn FilesystemPort,
        effects: &dyn EffectAuthorization,
        request: &WorkerGitCopyReleaseRequest,
        verify_worker: impl FnOnce(&str, &str, &Path) -> Result<Vec<String>, WeftonError>,
    ) -> Result<WorkerGitCopyRelease, WeftonError> {
        let budget = Budget::new(clock, &request.deadline, 0);
        let key = &request.authority.authority_ref;
        let record = self
            .0
            .lock()
            .map_err(|_| cleanup_unavailable())?
            .get(key)
            .cloned()
            .ok_or_else(cleanup_unavailable)?;
        if request.authority != record.authority {
            return Err(mismatch());
        }
        budget.time(Duration::ZERO)?;
        scoped(
            effects,
            &request.policy,
            "worker_git.release",
            &record.scope,
            || {
                let mut records = self.0.lock().map_err(|_| cleanup_unavailable())?;
                if !records.contains_key(key) {
                    return Err(cleanup_unavailable());
                }
                let root = record
                    .scope
                    .workspace_root
                    .as_deref()
                    .ok_or_else(mismatch)?;
                let leaf = Path::new(record.scope.resource.as_deref().ok_or_else(mismatch)?);
                let project = record.scope.project_id.as_deref().ok_or_else(mismatch)?;
                let target = root.join(leaf);
                let peers = verify_worker(&record.authority.owner_agent_id, project, &target)?;
                let parent = acquire(fs, root, &record.parent)?;
                if !tree_matches(parent.as_ref(), leaf, &record.worktree, &record.metadata)? {
                    return Err(mismatch());
                }
                if !peers.is_empty() {
                    return Ok(WorkerGitCopyRelease {
                        removed: false,
                        kept_reason: Some("shared_worktree".into()),
                        shared_peers: peers,
                    });
                }
                if !request.force {
                    return Ok(WorkerGitCopyRelease {
                        removed: false,
                        kept_reason: Some("force_required".into()),
                        shared_peers: vec![],
                    });
                }
                budget.time(Duration::ZERO)?;
                if !matches!(
                    remove_verified_tree(
                        parent.as_ref(),
                        leaf,
                        &record.worktree,
                        &record.metadata
                    )?,
                    VerifiedTree::Removed
                ) {
                    return Err(mismatch());
                }
                records.remove(key);
                Ok(WorkerGitCopyRelease {
                    removed: true,
                    kept_reason: None,
                    shared_peers: vec![],
                })
            },
        )
    }
}

pub(crate) enum VerifiedTree {
    Removed,
    Absent,
}

fn tree_matches(
    parent: &dyn FilesystemBoundary,
    leaf: &Path,
    worktree: &EntryIdentity,
    metadata: &EntryIdentity,
) -> Result<bool, WeftonError> {
    let live = parent.stat(leaf)?;
    let live_meta = parent.stat(&leaf.join(".git"))?;
    if live.is_none() && live_meta.is_none() {
        return Ok(false);
    }
    if live != Some(worktree.clone()) || live_meta != Some(metadata.clone()) {
        return Err(mismatch());
    }
    Ok(true)
}

fn remove_verified_tree(
    parent: &dyn FilesystemBoundary,
    leaf: &Path,
    worktree: &EntryIdentity,
    metadata: &EntryIdentity,
) -> Result<VerifiedTree, WeftonError> {
    if !tree_matches(parent, leaf, worktree, metadata)? {
        return Ok(VerifiedTree::Absent);
    }
    if parent.remove_tree_expect(leaf, worktree)? {
        Ok(VerifiedTree::Removed)
    } else {
        Ok(VerifiedTree::Absent)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SweepCandidate {
    pub key: String,
    pub owner_agent_id: String,
    pub project_id: String,
    pub root: PathBuf,
    pub leaf: PathBuf,
    pub parent: EntryIdentity,
    pub worktree: EntryIdentity,
    pub metadata: EntryIdentity,
    pub expected_head: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SweepRemoval {
    RemovedTree,
    RecordOnly,
    AlreadyGone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SweepTree {
    Present,
    Absent,
}

impl WorkerCopies {
    pub(crate) fn sweep_candidates(&self) -> Result<Vec<SweepCandidate>, WeftonError> {
        let records = self.0.lock().map_err(|_| cleanup_unavailable())?;
        let mut out = Vec::with_capacity(records.len());
        for (key, record) in records.iter() {
            let (Some(project), Some(root), Some(resource)) = (
                record.scope.project_id.clone(),
                record.scope.workspace_root.clone(),
                record.scope.resource.clone(),
            ) else {
                continue;
            };
            out.push(SweepCandidate {
                key: key.clone(),
                owner_agent_id: record.authority.owner_agent_id.clone(),
                project_id: project,
                root,
                leaf: PathBuf::from(resource),
                parent: record.parent.clone(),
                worktree: record.worktree.clone(),
                metadata: record.metadata.clone(),
                expected_head: record.authority.expected_head.clone(),
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    pub(crate) fn sweep_inspect(
        &self,
        fs: &dyn FilesystemPort,
        candidate: &SweepCandidate,
    ) -> Result<SweepTree, WeftonError> {
        let parent = acquire(fs, &candidate.root, &candidate.parent)?;
        match parent.stat(&candidate.leaf)? {
            Some(_) => Ok(SweepTree::Present),
            None => Ok(SweepTree::Absent),
        }
    }

    pub(crate) fn sweep_remove(
        &self,
        fs: &dyn FilesystemPort,
        candidate: &SweepCandidate,
    ) -> Result<SweepRemoval, WeftonError> {
        let parent = acquire(fs, &candidate.root, &candidate.parent)?;
        let removed = remove_verified_tree(
            parent.as_ref(),
            &candidate.leaf,
            &candidate.worktree,
            &candidate.metadata,
        )?;
        let mut records = self.0.lock().map_err(|_| cleanup_unavailable())?;
        if records.remove(&candidate.key).is_none() {
            return Ok(SweepRemoval::AlreadyGone);
        }
        match removed {
            VerifiedTree::Removed => Ok(SweepRemoval::RemovedTree),
            VerifiedTree::Absent => Ok(SweepRemoval::RecordOnly),
        }
    }
}

pub(crate) fn copy_shared_peers(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    worker: &str,
    project: &str,
) -> Result<Vec<String>, WeftonError> {
    for row in agents.list_agent_rows(project, None, None, true)? {
        let JsonValue::Object(row) = row else {
            return Err(mismatch());
        };
        if row.get("id") != Some(&JsonValue::String(worker.into())) {
            continue;
        }
        let Some(JsonValue::Array(peers)) = row.get("sharedWorktreeWith") else {
            return Err(mismatch());
        };
        return peers
            .iter()
            .map(|peer| {
                let JsonValue::Object(peer) = peer else {
                    return Err(mismatch());
                };
                match peer.get("agentId") {
                    Some(JsonValue::String(id)) => Ok(id.clone()),
                    _ => Err(mismatch()),
                }
            })
            .collect();
    }
    Err(mismatch())
}

pub(crate) fn verify_copy_worker(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    worker: &str,
    project: &str,
    path: &Path,
    retiring: bool,
) -> Result<(), WeftonError> {
    let JsonValue::Object(record) = agents.get_agent(worker)? else {
        return Err(mismatch());
    };
    let field = |key| match record.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if field("id") != Some(worker)
        || field("projectId") != Some(project)
        || field("role") != Some("worker")
        || field("worktree").map(Path::new) != Some(path)
        || (retiring && field("status") != Some("RETIRED"))
    {
        return Err(mismatch());
    }
    Ok(())
}

#[cfg(test)]
#[rustfmt::skip]
#[path = "worker_git_copy_tests.rs"]
mod tests;
