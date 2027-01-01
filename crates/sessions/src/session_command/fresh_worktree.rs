use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_contracts::{child_env::ChildEnvironment, proto_vocab::ContextPolicy};
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::core_path_key::fresh_worktree_leaf;
use wefton_foundation::git_repo::GitRepo;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemPort};
use wefton_state_ports::store::{AuditObligation, AuditedChange, StorePort, StoredRecord};

const MOVE_PLANS: &str = "fresh-moves";
const AUDIT_ACTION: &str = "worktree.reset";

pub struct FreshResetInputs<'a> {
    pub projects: &'a dyn ProjectService,
    pub git: &'a dyn GitRunPort,
    pub env: &'a ChildEnvironment,
    pub filesystem: &'a dyn FilesystemPort,
    pub clock: &'a dyn wefton_execution_ports::clock::ClockPort,
    pub project_store: &'a dyn StorePort,
    pub held: &'a wefton_foundation::redact::HeldValueRegistry,
    pub fence: &'a dyn Fn() -> Result<(), WeftonError>,
    pub reopen_command: Option<&'a str>,
}

pub struct FreshResetRequest<'a> {
    pub agent_id: &'a str,
    pub project_id: &'a str,
    pub actor: &'a str,
    pub session_id: &'a str,
    pub fresh: bool,
    pub context: Option<ContextPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshResetOutcome {
    pub reset: bool,
    pub old_branch: Option<String>,
    /// Where the work remains. Keep the existing audit field name.
    pub moved_to: Option<String>,
    /// The command that shows the preserved tree's state.
    pub show_command: Option<String>,
    pub new_branch: Option<String>,
}

impl FreshResetOutcome {
    pub fn skipped() -> Self {
        Self {
            reset: false,
            old_branch: None,
            moved_to: None,
            show_command: None,
            new_branch: None,
        }
    }
}

pub fn wants_reset(fresh: bool, context: Option<&ContextPolicy>) -> bool {
    fresh || matches!(context, Some(ContextPolicy::Fresh))
}

fn show_command_for(moved: &str) -> String {
    format!(
        "git -C {} status --short",
        wefton_foundation::next_command::quote_posix(moved, false)
    )
}

fn integrity(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message,
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    }
}

fn outside_line(value: &str) -> String {
    wefton_contracts::outside_text::OutsideText::new(value).plain_for_person(
        &wefton_foundation::redact::held_value_registry(),
        wefton_contracts::outside_text::PersonStyle::OneLine,
        4096,
    )
}

fn git_failed(command: &str, stderr: &[u8]) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "git {command} failed: {}",
            outside_line(String::from_utf8_lossy(stderr).trim())
        ),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("fresh_reset_git_failed".to_owned()),
        )]),
    }
}

fn owner_error(mut error: WeftonError, reason: &str) -> WeftonError {
    if !matches!(error.details.get("reason"), Some(JsonValue::String(value)) if !value.is_empty()) {
        error
            .details
            .insert("reason".into(), JsonValue::String(reason.into()));
    }
    error
}

struct Git<'a> {
    git: &'a dyn GitRunPort,
    env: &'a ChildEnvironment,
    repo_path: PathBuf,
    repo_whose: GitRepo,
    tree_whose: GitRepo,
    recover: Option<&'a dyn Fn() -> Result<PathBuf, WeftonError>>,
}

struct GitOutput {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Git<'_> {
    fn run(&self, cwd: &Path, args: &[&str]) -> Result<GitOutput, WeftonError> {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        // Every caller passes either the project record folder or the seat
        // tree; the value names which one the call runs for.
        let whose = if cwd == self.repo_path.as_path() {
            &self.repo_whose
        } else {
            &self.tree_whose
        };
        let output = self
            .git
            .run_git(cwd, &owned, self.env, None, whose)
            .map_err(|error| owner_error(error, "fresh_reset_git_unavailable"))?;
        Ok(GitOutput {
            exit_code: output.exit_code,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

// gitrepo-reviewed: make_git
fn make_git<'a>(
    git_run: &'a dyn GitRunPort,
    env: &'a ChildEnvironment,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    reopen_command: Option<&str>,
    repo_path: PathBuf,
    tree_path: PathBuf,
) -> Git<'a> {
    let mut repo_whose = GitRepo::project_record_or_legacy(verified.clone(), &repo_path);
    let mut tree_whose = GitRepo::seat_record_or_legacy(&tree_path, verified, &repo_path);
    if let Some(command) = reopen_command {
        repo_whose = repo_whose.with_reopen_command(command.to_owned());
        tree_whose = tree_whose.with_reopen_command(command.to_owned());
    }
    Git {
        git: git_run,
        env,
        repo_path,
        repo_whose,
        tree_whose,
        recover: None,
    }
}

fn text(bytes: &[u8]) -> Result<String, WeftonError> {
    std::str::from_utf8(bytes)
        .map(|value| value.trim().to_owned())
        .map_err(|_| {
            integrity(
                "fresh_reset_git_output_invalid",
                "git output is not text".into(),
            )
        })
}

fn canonical(filesystem: &dyn FilesystemPort, path: &str) -> Result<String, WeftonError> {
    let real = filesystem
        .real_path(Path::new(path))
        .map_err(|error| owner_error(error, "fresh_reset_path_unresolvable"))?;
    real.to_str()
        .map(str::to_owned)
        .ok_or_else(|| integrity("fresh_reset_path_invalid", "path is not text".into()))
}

fn main_tip(
    git: &Git,
    repo: &Path,
    project_id: &str,
    stored_main_ref: Option<&str>,
) -> Result<wefton_feature_ports::main_ref::ResolvedMain, WeftonError> {
    wefton_feature_ports::main_ref::resolve_project_main(project_id, stored_main_ref, |reference| {
        let sym = git.run(repo, &["symbolic-ref", "--quiet", reference])?;
        if sym.exit_code != 1 {
            return Ok(None);
        }
        let rev = format!("{reference}^{{commit}}");
        let direct = git.run(repo, &["rev-parse", "--verify", "--quiet", &rev])?;
        if direct.exit_code == 0 {
            return Ok(Some(text(&direct.stdout)?));
        }
        if direct.exit_code != 1 {
            return Err(git_failed("rev-parse", &direct.stderr));
        }
        Ok(None)
    })
}

fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn unconfirmed() -> WeftonError {
    integrity(
        "fresh_reset_not_owned_worktree",
        "Cannot confirm the seat's Git worktree / 無法確認席位的 Git 工作樹".into(),
    )
}

impl Git<'_> {
    fn checked(&self, cwd: &Path, args: &[&str]) -> Result<Vec<u8>, WeftonError> {
        let mut out = self.run(cwd, args)?;
        if out.exit_code != 0 {
            let error = git_failed(args[0], &out.stderr);
            if let Some(recover) = self.recover
                && wefton_feature_ports::worktree_recovery::failed_registration(&error).is_some()
            {
                let common = recover()?;
                out = self.run(cwd, args)?;
                if out.exit_code != 0 {
                    return Err(wefton_feature_ports::worktree_recovery::retry_error(
                        git_failed(args[0], &out.stderr),
                        &common,
                    ));
                }
            }
            if out.exit_code != 0 {
                return Err(git_failed(args[0], &out.stderr));
            }
        }
        Ok(out.stdout)
    }

    fn registered(&self, tree: &Path) -> Result<bool, WeftonError> {
        let list = self.checked(&self.repo_path, &["worktree", "list", "--porcelain", "-z"])?;
        let expected = format!("worktree {}", tree.display());
        Ok(list
            .split(|b| *b == 0)
            .any(|row| row == expected.as_bytes()))
    }

    fn check_root(&self, tree: &Path, private: bool) -> Result<(), WeftonError> {
        let info = self.checked(
            tree,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
            ],
        )?;
        let mut lines = std::str::from_utf8(&info)
            .map_err(|_| unconfirmed())?
            .lines();
        if lines.next() != tree.to_str()
            || (if private {
                lines.next().map(Path::new) != Some(tree.join(".git").as_path())
            } else {
                !self.registered(tree)?
            })
        {
            return Err(unconfirmed());
        }
        Ok(())
    }
}

struct Previous {
    path: String,
    branch: String,
    private: bool,
}

// 0.1.0 could stop before or after renaming, even with a half-built
// replacement at oldPath. The plan is only a location hint. Never run
// Git in its destination, repair a link, or change either folder.
fn previous(
    inputs: &FreshResetInputs<'_>,
    git: &Git<'_>,
    tree: &Path,
    plan: Option<&StoredRecord>,
) -> Result<Previous, WeftonError> {
    if let Some(plan) = plan {
        let invalid = || {
            integrity(
                "fresh_reset_plan_invalid",
                "Invalid fresh move plan / 全新工作樹移動紀錄無效".into(),
            )
        };
        let old = Path::new(field(plan, "oldPath").ok_or_else(invalid)?);
        let moved = Path::new(field(plan, "newPath").ok_or_else(invalid)?);
        let base = old
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(invalid)?;
        // The old row can spell a symlink whose target was renamed.
        // Only use the plan to name the preserved folder. Allocation
        // always uses the seat row's own parent, never a plan path.
        if !old.is_absolute()
            || moved.parent() != old.parent()
            || !moved
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&format!("{base}.fresh-moved.")))
        {
            return Err(invalid());
        }
        let path = match inputs.filesystem.probe_path(moved)? {
            Some((actual, true)) if actual == moved => moved,
            None => old,
            _ => return Err(invalid()),
        };
        return Ok(Previous {
            path: path.to_str().ok_or_else(invalid)?.to_owned(),
            branch: field(plan, "task").ok_or_else(invalid)?.to_owned(),
            private: false,
        });
    }
    let pin = inputs.filesystem.checked_path(&tree.join(".git"), false)?;
    let private = pin.identity().ok_or_else(unconfirmed)?.kind == EntryKind::Directory;
    git.check_root(tree, private)?;
    let current = git.run(tree, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let branch = match current.exit_code {
        0 => text(&current.stdout)?,
        1 => {
            let tip = text(&git.checked(tree, &["rev-parse", "--verify", "HEAD"])?)?;
            format!("detached@{:.12}", tip)
        }
        _ => return Err(git_failed("symbolic-ref", &current.stderr)),
    };
    pin.check()?;
    Ok(Previous {
        path: tree.to_str().ok_or_else(unconfirmed)?.into(),
        branch,
        private,
    })
}

fn publish(
    inputs: &FreshResetInputs<'_>,
    request: &FreshResetRequest<'_>,
    mut agent: StoredRecord,
    plan: Option<StoredRecord>,
    previous: &Previous,
    next: (&str, &str, &str),
    id: &str,
) -> Result<FreshResetOutcome, WeftonError> {
    let (path, branch, base) = next;
    let show = show_command_for(&previous.path);
    let key = format!(
        "audit.obligation/{}",
        id.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let data = JsonValue::Object(BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        ("agentId".into(), JsonValue::String(request.agent_id.into())),
        (
            "oldBranch".into(),
            JsonValue::String(previous.branch.clone()),
        ),
        ("movedTo".into(), JsonValue::String(previous.path.clone())),
        ("showCommand".into(), JsonValue::String(show.clone())),
        (
            "returnCommand".into(),
            JsonValue::String(return_command(&previous.path)),
        ),
        ("newBranch".into(), JsonValue::String(branch.into())),
        ("worktree".into(), JsonValue::String(path.into())),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        request.actor,
        AUDIT_ACTION,
        &JsonValue::String(request.project_id.into()),
        &JsonValue::String(request.session_id.into()),
        &data,
        inputs.held,
    )?;
    agent.fields.remove("worktreePath");
    for (key, value) in [("worktree", path), ("branch", branch), ("base", base)] {
        agent
            .fields
            .insert(key.into(), JsonValue::String(value.into()));
    }
    let mut changes = vec![AuditedChange::Replace {
        collection: "agents".into(),
        record: agent,
    }];
    if let Some(plan) = plan {
        changes.push(AuditedChange::Delete {
            collection: MOVE_PLANS.into(),
            id: plan.id,
            version: plan.version,
        });
    }
    (inputs.fence)()?;
    inputs.project_store.commit_audited(
        &changes,
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(FreshResetOutcome {
        reset: true,
        old_branch: Some(previous.branch.clone()),
        moved_to: Some(previous.path.clone()),
        show_command: Some(show),
        new_branch: Some(branch.into()),
    })
}

fn return_command(path: &str) -> String {
    format!(
        "cd -- {}",
        wefton_foundation::next_command::quote_posix(path, false)
    )
}

pub fn reset_agent_worktree_for_fresh(
    inputs: &FreshResetInputs<'_>,
    request: &FreshResetRequest<'_>,
) -> Result<FreshResetOutcome, WeftonError> {
    if !wants_reset(request.fresh, request.context.as_ref()) {
        return Ok(FreshResetOutcome::skipped());
    }
    (inputs.fence)()?;
    let agent = inputs
        .project_store
        .get("agents", request.agent_id)?
        .ok_or_else(unconfirmed)?;
    if field(&agent, "projectId") != Some(request.project_id) {
        return Err(unconfirmed());
    }
    if ["worktree", "worktreePath", "worktreeOf"]
        .iter()
        .any(|name| {
            !matches!(
                agent.fields.get(*name),
                None | Some(JsonValue::Null | JsonValue::String(_))
            )
        })
    {
        return Err(unconfirmed());
    }
    let Some(tree) = field(&agent, "worktree").or_else(|| field(&agent, "worktreePath")) else {
        return Ok(FreshResetOutcome::skipped());
    };
    if field(&agent, "worktreeOf").is_some() {
        return Ok(FreshResetOutcome::skipped());
    }
    let project = inputs.projects.get_project(request.project_id)?;
    if project.id != request.project_id {
        return Err(unconfirmed());
    }
    let Some(repo) = project.repo.filter(|r| !r.is_empty()) else {
        return Ok(FreshResetOutcome::skipped());
    };
    let plan = inputs.project_store.get(MOVE_PLANS, request.agent_id)?;
    let repo = PathBuf::from(canonical(inputs.filesystem, &repo)?);
    let tree = if plan.is_some() {
        PathBuf::from(tree)
    } else {
        inputs
            .filesystem
            .real_path(Path::new(tree))
            .map_err(|error| integrity("fresh_reset_worktree_unresolvable", error.message))?
    };
    if tree == repo {
        return Err(integrity(
            "fresh_reset_tree_is_repo",
            "The project repository cannot be reset / 不可重設專案儲存庫".into(),
        ));
    }
    let verified = inputs.projects.verified_git_folder(request.project_id);
    let recover = || {
        let git = make_git(
            inputs.git,
            inputs.env,
            verified.clone(),
            inputs.reopen_command,
            repo.clone(),
            tree.clone(),
        );
        let common = text(&git.checked(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?)?;
        let parent = tree.parent().ok_or_else(unconfirmed)?;
        wefton_feature_ports::worktree_recovery::recover(
            inputs.filesystem,
            Path::new(&common),
            parent,
            &|path| inputs.projects.lock_worker_worktree(path),
            inputs.clock.elapsed_origin().as_ref(),
            &|ms| inputs.clock.sleep(ms),
        )?;
        Ok(PathBuf::from(common))
    };
    let git_for = |tree: &Path| Git {
        recover: Some(&recover),
        ..make_git(
            inputs.git,
            inputs.env,
            verified.clone(),
            inputs.reopen_command,
            repo.clone(),
            tree.to_path_buf(),
        )
    };
    let git = git_for(&tree);
    let previous = previous(inputs, &git, &tree, plan.as_ref())?;
    let stored = inputs.projects.project_main_ref(request.project_id)?;
    let main = main_tip(&git, &repo, request.project_id, stored.as_deref())?.oid;
    let attempt = new_id("fresh")?;
    let id = opaque_id_text(&attempt);
    let leaf = fresh_worktree_leaf(request.agent_id, &main, id);
    let parent = tree
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or_else(unconfirmed)?;
    // A managed Linux worker must be able to use Git inside /work
    // and pass the private-metadata report guard, even when its old
    // seat was linked or came from a legacy move.
    let private = previous.private
        || (cfg!(target_os = "linux")
            && matches!(field(&agent, "role"), Some("worker" | "engineer"))
            && inputs.filesystem.bound_data_root().is_ok_and(|root| {
                use wefton_foundation::core_path_key::{
                    legacy_writer_worktree_root, writer_worktree_root,
                };
                parent == writer_worktree_root(&root, request.project_id)
                    || parent == legacy_writer_worktree_root(&root, request.project_id)
            }));
    let target = parent.join(&leaf);
    let path = target.to_str().ok_or_else(unconfirmed)?;
    let _lock = inputs.projects.lock_worker_worktree(path)?;
    let pin = inputs.filesystem.checked_path(parent, false)?;
    let dir = inputs.filesystem.acquire(&AcquisitionRequest {
        registered_source: parent.to_owned(),
        authorized_identity: pin.identity().ok_or_else(unconfirmed)?,
    })?;
    let leaf = Path::new(&leaf);
    if dir.stat(leaf)?.is_some() {
        return Err(unconfirmed());
    }
    let prepare = || {
        (inputs.fence)()?;
        let (branch, identity) = if private {
            // Linux workers need their own metadata for writes and report checks.
            let copy =
                inputs
                    .projects
                    .allocate_worker_worktree(request.project_id, path, Some(id))?;
            if !copy.created || copy.path != path || copy.base() != Some(&main) {
                return Err(unconfirmed());
            }
            let identity = dir.stat(leaf)?.ok_or_else(unconfirmed)?;
            (copy.branch.ok_or_else(unconfirmed)?, identity)
        } else {
            let branch = format!("wefton/fresh/{id}");
            let owned = dir.create_directory(leaf)?;
            (inputs.fence)()?;
            git.checked(
                &repo,
                &["worktree", "add", "-b", &branch, "--", path, &main],
            )?;
            (branch, owned.identity())
        };
        let next = git_for(&target);
        next.check_root(&target, private)?;
        if text(&next.checked(&target, &["symbolic-ref", "HEAD"])?)?
            != format!("refs/heads/{branch}")
            || text(&next.checked(&target, &["rev-parse", "--verify", "HEAD"])?)? != main
            || !next
                .checked(
                    &target,
                    &["status", "--porcelain=v1", "-z", "--ignored", "-uall"],
                )?
                .is_empty()
        {
            return Err(unconfirmed());
        }
        pin.check()?;
        if dir.stat(leaf)?.as_ref() != Some(&identity) {
            return Err(unconfirmed());
        }
        publish(
            inputs,
            request,
            agent,
            plan,
            &previous,
            (path, &branch, &main),
            id,
        )
    };
    prepare().map_err(|mut error| {
        error
            .details
            .insert("movedTo".into(), JsonValue::String(previous.path.clone()));
        error.details.insert(
            "showCommand".into(),
            JsonValue::String(show_command_for(&previous.path)),
        );
        let old = outside_line(&previous.path);
        error.message.push_str(&format!(
            ". Previous work remains at {old} / 原工作保留於 {old}"
        ));
        error
    })
}

pub(super) fn reset_for_fresh_turn(
    coordinator: &super::SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &super::host_resolution::HostIdentity,
    actor: &str,
    session_id: &str,
    fence: &super::host_agent_lock::LockFence,
) -> Result<FreshResetOutcome, WeftonError> {
    if !wants_reset(request.fresh, request.context.as_ref()) {
        return Ok(FreshResetOutcome::skipped());
    }
    let fence_check = || fence.check();
    let reopen_command = if request.fresh {
        coordinator
            ._store
            .store()
            .get("projects", &identity.project_id)
            .ok()
            .flatten()
            .and_then(|row| {
                let JsonValue::String(repo) = row.fields.get("repo")? else {
                    return None;
                };
                let whose = wefton_messages::task_lifecycle::with_project_repair(
                    GitRepo::wefton_made(),
                    coordinator._store.store(),
                    &row,
                    Path::new(repo),
                );
                whose.reopen_command().map(str::to_owned)
            })
    } else {
        None
    };
    let inputs = FreshResetInputs {
        projects: coordinator._services.as_ref(),
        git: coordinator._git_run.as_ref(),
        env: &coordinator._child_env,
        filesystem: coordinator._store.filesystem(),
        clock: coordinator._clock.as_ref(),
        project_store: coordinator._store.project_store(&identity.project_id)?,
        held: coordinator._held.as_ref(),
        fence: &fence_check,
        reopen_command: reopen_command.as_deref(),
    };
    let turn = FreshResetRequest {
        agent_id: &identity.agent_id,
        project_id: &identity.project_id,
        actor,
        session_id,
        fresh: request.fresh,
        context: request.context.clone(),
    };
    let result = reset_agent_worktree_for_fresh(&inputs, &turn)?;
    if let (Some(path), Some(show)) = (&result.moved_to, &result.show_command) {
        use std::io::Write;
        let back = outside_line(&return_command(path));
        let show = outside_line(show);
        let path = outside_line(path);
        let _ = writeln!(
            wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
            "Previous work remains at {path}. Inspect with `{show}`, return with `{back}`. / 原工作保留於 {path}，可用 `{show}` 查看，用 `{back}` 返回。"
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_flag_or_policy_asks_for_reset() {
        assert!(wants_reset(true, None));
        assert!(wants_reset(true, Some(&ContextPolicy::Continue)));
        assert!(wants_reset(false, Some(&ContextPolicy::Fresh)));
        assert!(!wants_reset(false, None));
        assert!(!wants_reset(false, Some(&ContextPolicy::Continue)));
        assert!(!wants_reset(false, Some(&ContextPolicy::Compact)));
    }
}
