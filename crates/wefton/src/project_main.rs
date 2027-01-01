//! Host-side helpers that resolve a project's main branch through the one
//! `wefton_feature_ports::main_ref` contract.

use std::path::{Path, PathBuf};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_feature_ports::agents::{
    AgentLockHandle, AgentService, seat_activity, try_session_lock,
};
use wefton_feature_ports::main_ref::{
    ResolvedMain, WorkOnMain, classify_task_landing, is_commit_oid, normalize_main_ref,
    resolve_project_row_main, short_branch_name,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::worktree_git;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

/// Run Git in `repo` with the minimal non-interactive environment and return `(exit_code, stdout)`.
fn git_output(
    repo: &Path,
    args: &[&str],
    env: &ChildEnvironment,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(i32, String), WeftonError> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let out = worktree_git::run_git_output(repo, &argv, env, None, whose)?;
    let stdout = String::from_utf8(out.stdout).map_err(|_| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "git output is not UTF-8 / git 輸出不是 UTF-8".to_owned(),
        details: Default::default(),
    })?;
    Ok((
        out.exit_code,
        stdout.trim_end_matches(['\r', '\n']).to_owned(),
    ))
}

fn clean_git_env(base: &ChildEnvironment) -> ChildEnvironment {
    let mut env = base.clone();
    env.retain(|key, _| !key.to_ascii_uppercase().starts_with("GIT_"));
    env.insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
    env.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.to_owned(),
    );
    env.insert("GIT_NO_REPLACE_OBJECTS".to_owned(), "1".to_owned());
    env.insert("GIT_NO_LAZY_FETCH".to_owned(), "1".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    env
}

/// Resolve a direct (non-symbolic) branch ref to its commit OID, or `Ok(None)` when absent.
pub(crate) fn resolve_direct_commit_git(
    repo: &Path,
    reference: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    resolve_direct_commit_env(repo, reference, &git_environment(), whose)
}

fn git_environment() -> ChildEnvironment {
    clean_git_env(
        &["PATH", "PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
            .collect(),
    )
}

/// Resolve a direct (non-symbolic) branch ref using an explicit `ChildEnvironment`.
pub(crate) fn resolve_direct_commit_env(
    repo: &Path,
    reference: &str,
    env: &ChildEnvironment,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    let clean = clean_git_env(env);
    let (sym_code, _) = git_output(repo, &["symbolic-ref", "--quiet", reference], &clean, whose)?;
    if sym_code != 1 {
        return Ok(None);
    }
    let rev_arg = format!("{reference}^{{commit}}");
    let (code, oid) = git_output(
        repo,
        &["rev-parse", "--verify", "--quiet", &rev_arg],
        &clean,
        whose,
    )?;
    if code != 0 || !is_commit_oid(&oid) {
        return Ok(None);
    }
    Ok(Some(oid))
}

/// Resolve a project row's main branch inside `repo`. Missing branch returns THE ONE refusal.
pub(crate) fn resolve_in_repo(
    project: &StoredRecord,
    repo: &Path,
) -> Result<ResolvedMain, WeftonError> {
    resolve_in_repo_with_repair(project, repo, None)
}

fn last_human_actor(project: &StoredRecord) -> String {
    match project.fields.get("lastHumanOpenedBy") {
        Some(JsonValue::String(actor))
            if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor,
                leader_id: None,
            }) =>
        {
            actor.clone()
        }
        _ => format!(
            "human:{}",
            std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_else(|_| "op".into())
        ),
    }
}

pub(crate) fn project_reopen_command(project: &StoredRecord, repo: &Path, data: &Path) -> String {
    let actor = last_human_actor(project);
    wefton_foundation::next_command::command(&[
        "project".into(),
        "open".into(),
        "--actor".into(),
        actor,
        "--repo".into(),
        repo.to_string_lossy().into_owned(),
        "--data-dir".into(),
        data.to_string_lossy().into_owned(),
    ])
}

/// The repair when the stored repository is not at its place: link
/// its new path to the project again. The new path stays a
/// placeholder: only the person knows where the repository went.
pub(crate) fn project_move_command(
    project: &StoredRecord,
    project_id: &str,
    data: &Path,
) -> String {
    let actor = last_human_actor(project);
    wefton_foundation::next_command::command(&[
        "project".into(),
        "move".into(),
        "--project".into(),
        project_id.to_owned(),
        "--repo".into(),
        "<new-path>".into(),
        "--actor".into(),
        actor,
        "--data-dir".into(),
        data.to_string_lossy().into_owned(),
    ])
}

// gitrepo-reviewed: resolve_in_repo_with_repair
pub(crate) fn resolve_in_repo_with_repair(
    project: &StoredRecord,
    repo: &Path,
    data: Option<&Path>,
) -> Result<ResolvedMain, WeftonError> {
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields);
    let mut whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, repo);
    if let Some(data) = data {
        whose = whose.with_reopen_command(project_reopen_command(project, repo, data));
    }
    resolve_project_row_main(project, |reference| {
        resolve_direct_commit_git(repo, reference, &whose)
    })
}

/// A commit absent from the project repository cannot be an ancestor.
pub(crate) fn commit_is_ancestor(
    repo: &Path,
    ancestor: &str,
    head: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    let (code, _) = git_output(
        repo,
        &["merge-base", "--is-ancestor", ancestor, head],
        &git_environment(),
        whose,
    )?;
    Ok(code == 0)
}

fn older_branch_holding(
    repo: &Path,
    tip: &str,
    current_branch: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    let (code, refs) = git_output(
        repo,
        &[
            "for-each-ref",
            "--count=256",
            "--contains",
            tip,
            "--format=%(symref)%09%(refname:strip=2)",
            "refs/heads",
        ],
        &git_environment(),
        whose,
    )?;
    if code != 0 {
        return Ok(None);
    }
    Ok(refs
        .lines()
        .filter_map(|line| line.strip_prefix('\t'))
        .find(|branch| {
            *branch != current_branch
                && !matches!(*branch, "integration" | "wefton")
                && !branch.starts_with("integration/")
                && !branch.starts_with("wefton/")
        })
        .map(str::to_owned))
}

pub(crate) fn classify_task_on_main(
    repo: &Path,
    resolved: &ResolvedMain,
    task: &StoredRecord,
    store: &dyn StorePort,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<WorkOnMain, WeftonError> {
    let landing = classify_task_landing(
        task,
        &resolved.oid,
        |id| store.get("integration-batches", id),
        |a, b| commit_is_ancestor(repo, a, b, whose),
        |tip| older_branch_holding(repo, tip, &resolved.branch, whose),
    )?;
    if landing != WorkOnMain::Current
        && let Some(tip) = field_str(task, "tip")
        && matching_changes(repo, tip, &resolved.oid, whose)? == Some(true)
    {
        return Ok(WorkOnMain::Current);
    }
    Ok(landing)
}

/// Whether `tip`'s content is already on `main` under another commit:
/// compare the actual changed paths, including modes and deletions.
/// Patch IDs ignore whitespace and can survive a later revert on main.
/// Some(true) means identical changes, Some(false) an empty change.
/// None means a difference or no proof.
pub(crate) fn matching_changes(
    repo: &Path,
    tip: &str,
    main_oid: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<bool>, WeftonError> {
    if !is_commit_oid(tip) || !is_commit_oid(main_oid) {
        return Ok(None);
    }
    let (code, base) = git_output(
        repo,
        &["merge-base", main_oid, tip],
        &git_environment(),
        whose,
    )?;
    if code != 0 || !is_commit_oid(base.trim()) {
        return Ok(None);
    }
    // Compare Git's quoted names directly. They are not pathspecs.
    let changed = |from: &str| {
        let mut args = vec!["-c", "core.quotePath=true", "diff", "--name-only"];
        args.extend(["--no-renames", "--ignore-submodules=none", from, tip, "--"]);
        git_output(repo, &args, &git_environment(), whose)
    };
    let (code, files) = changed(base.trim())?;
    if code != 0 || files.is_empty() {
        return Ok((code == 0).then_some(false));
    }
    let touched: std::collections::BTreeSet<_> = files.lines().collect();
    let (code, different) = changed(main_oid)?;
    Ok((code == 0 && !different.lines().any(|path| touched.contains(path))).then_some(true))
}

pub(crate) fn task_on_current_main(
    repo: &Path,
    resolved: &ResolvedMain,
    task: &StoredRecord,
    store: &dyn StorePort,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    Ok(classify_task_landing(
        task,
        &resolved.oid,
        |id| store.get("integration-batches", id),
        |a, b| commit_is_ancestor(repo, a, b, whose),
        |_| Ok(None),
    )? == WorkOnMain::Current)
}

/// Resolve a project's main branch from the global `projects` collection.
/// Returns `Ok(None)` when the project has no absolute repo path.
/// The returned value runs git as the project record, for the follow-up
/// reads the caller makes in the same repository.
// gitrepo-reviewed: resolve_for_project
pub(crate) fn resolve_for_project(
    root_store: &dyn StorePort,
    project_id: &str,
) -> Result<Option<(PathBuf, ResolvedMain, wefton_foundation::git_repo::GitRepo)>, WeftonError> {
    let Some(project) = root_store.get("projects", project_id)? else {
        return Ok(None);
    };
    let Some(JsonValue::String(repo)) = project.fields.get("repo") else {
        return Ok(None);
    };
    let repo = PathBuf::from(repo);
    if !repo.is_absolute() {
        return Ok(None);
    }
    let data = root_store.data_root();
    let resolved = resolve_in_repo_with_repair(&project, &repo, data)?;
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields);
    let mut whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &repo);
    if let Some(data) = data {
        whose = whose.with_reopen_command(project_reopen_command(&project, &repo, data));
    }
    Ok(Some((repo, resolved, whose)))
}

fn field_str<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

/// Automatic worker locations share the same seat lifecycle.
pub(crate) fn managed_seat_path(folder: &Path, project: &str, name: &str, agent: &str) -> bool {
    if !wefton_foundation::core_path_key::is_single_normal_component(project)
        || !wefton_foundation::core_path_key::is_single_normal_component(name)
    {
        return false;
    }
    let parent = Path::new("worktrees").join(project);
    folder.ends_with(parent.join(name))
        || folder.ends_with(parent.join(format!("{name}-2")))
        || (folder.parent().is_some_and(|dir| dir.ends_with(&parent))
            && folder
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|leaf| {
                    wefton_foundation::core_path_key::fresh_worktree_for(leaf, agent)
                }))
}

/// Check a managed seat against the filesystem adapter's pinned canonical root.
pub(crate) fn seat_data_root(
    state: &dyn StatePorts,
    project: &str,
    seat: &Path,
) -> Result<PathBuf, WeftonError> {
    use std::path::Component;
    let data = state.filesystem().bound_data_root()?;
    let outside = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "seat is outside the data root / 席位不在資料目錄中".into(),
        details: Default::default(),
    };
    let relative = seat.strip_prefix(&data).map_err(|_| outside())?;
    let mut parts = relative.components();
    if parts.next() != Some(Component::Normal(std::ffi::OsStr::new("worktrees")))
        || parts.next() != Some(Component::Normal(std::ffi::OsStr::new(project)))
        || !matches!(parts.next(), Some(Component::Normal(_)))
        || parts.next().is_some()
    {
        return Err(outside());
    }
    Ok(data)
}

pub(crate) enum SeatState {
    Missing,
    CleanAtMain,
    HoldsWork { head: String, dirty: bool },
    Unknown(String),
}

pub(crate) fn read_seat(
    seat: &Path,
    main: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> SeatState {
    match seat.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(parent) = seat.parent() else {
                return SeatState::Unknown("seat has no parent directory".into());
            };
            return match parent.symlink_metadata() {
                Ok(_) => match std::fs::read_dir(parent) {
                    Ok(_) => SeatState::Missing,
                    Err(error) => SeatState::Unknown(error.to_string()),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // An absent worktrees/<project> under an existing, real, readable
                    // worktrees/ folder counts as Missing so create_below can recreate
                    // it. Any other missing parent or unreadable ancestor stays Unknown.
                    let worktrees = parent
                        .parent()
                        .filter(|dir| dir.file_name() == Some(std::ffi::OsStr::new("worktrees")));
                    let readable_worktrees = worktrees.is_some_and(|dir| {
                        dir.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                            && std::fs::read_dir(dir).is_ok()
                    });
                    if readable_worktrees {
                        SeatState::Missing
                    } else {
                        SeatState::Unknown(error.to_string())
                    }
                }
                Err(error) => SeatState::Unknown(error.to_string()),
            };
        }
        Err(error) => return SeatState::Unknown(error.to_string()),
        Ok(entry) if !entry.is_dir() => {
            return SeatState::Unknown("not a directory / 不是資料夾".into());
        }
        Ok(_) => {}
    }
    let mut env = git_environment();
    if cfg!(target_os = "linux") {
        env.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
    }
    env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
    let read = |args: &[&str]| {
        let mut words = vec!["--git-dir=.git".into(), "--work-tree=.".into()];
        words.extend(args.iter().copied().map(str::to_owned));
        let out = worktree_git::run_git_output_with_timeout(
            seat,
            &words,
            &env,
            None,
            worktree_git::git_status_probe_timeout(),
            whose,
        )
        .map_err(|error| error.message)?;
        if out.exit_code != 0 {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let cause = stderr
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("no message");
            let cause: String = cause.chars().take(256).collect();
            return Err(format!("git {} exited {}: {cause}", args[0], out.exit_code));
        }
        Ok(out.stdout)
    };
    let inspect = || {
        let status = read(&["status", "--porcelain", "-z", "--untracked-files=all"])?;
        let output = read(&["rev-parse", "--verify", "HEAD"])?;
        let head = String::from_utf8_lossy(&output).trim().to_owned();
        if !wefton_feature_ports::main_ref::is_commit_oid(&head) {
            return Err("git did not return a commit for HEAD / git 未傳回 HEAD 提交".into());
        }
        let stash = read(&["stash", "list", "-n", "1"])?;
        let dirty = !status.is_empty() || !stash.is_empty();
        Ok(if head == main && !dirty {
            SeatState::CleanAtMain
        } else {
            SeatState::HoldsWork { head, dirty }
        })
    };
    inspect().unwrap_or_else(SeatState::Unknown)
}

#[cfg(target_os = "linux")]
fn seat_has_process(folder: &Path) -> std::io::Result<bool> {
    use rustix::fs::{Mode, OFlags, open};
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    const MAX_ENTRIES: usize = 65_536;
    const MAX_DEPTH: usize = 128;

    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let seat = match open(folder, flags | OFlags::NOFOLLOW, Mode::empty()) {
        Ok(seat) => std::fs::File::from(seat),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let identity = seat.metadata()?;
    let same =
        |entry: &std::fs::Metadata| entry.dev() == identity.dev() && entry.ino() == identity.ino();
    let descriptor =
        |file: &std::fs::File| PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let folder = descriptor(&seat).read_link()?;
    for (index, entry) in std::fs::read_dir("/proc")?.enumerate() {
        if index == MAX_ENTRIES {
            return Err(std::io::Error::other("process scan limit reached"));
        }
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        // The kernel closes this directory reference when the process exits or
        // changes its working directory. Pin the observed directory before
        // comparing it, including when it is a descendant of the seat.
        let Ok(cwd) = open(entry.path().join("cwd"), flags, Mode::empty()) else {
            continue;
        };
        let cwd = std::fs::File::from(cwd);
        if same(&cwd.metadata()?) {
            return Ok(true);
        }
        let handle = descriptor(&cwd);
        let Ok(path) = handle.read_link() else {
            continue;
        };
        let Ok(relative) = path.strip_prefix(&folder) else {
            continue;
        };
        let depth = relative.components().count();
        if depth > MAX_DEPTH {
            return Err(std::io::Error::other(
                "process working directory is too deep",
            ));
        }
        let ancestor = handle.join(std::iter::repeat_n("..", depth).collect::<PathBuf>());
        if same(&ancestor.metadata()?) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn seat_activity_cause(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    folder: Option<&Path>,
) -> Result<Option<String>, WeftonError> {
    if let Some(cause) = seat_activity(store, project, agent)? {
        return Ok(Some(cause.into()));
    }
    seat_folder_activity_cause(folder)
}

pub(crate) fn seat_folder_activity_cause(
    folder: Option<&Path>,
) -> Result<Option<String>, WeftonError> {
    #[cfg(target_os = "linux")]
    if let Some(folder) = folder {
        return Ok(match seat_has_process(folder) {
            Ok(false) => None,
            Ok(true) => Some("a process is using the folder; close any shell or editor using it / 有程序正在使用資料夾；請關閉使用該資料夾的終端機或編輯器".into()),
            Err(error) => Some(format!("cannot verify processes using the folder: {error}")),
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = folder;
    Ok(None)
}

fn seat_tip_landed(
    store: &dyn StorePort,
    project: &str,
    repo: &Path,
    head: &str,
    branch: &ResolvedMain,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;

    if commit_is_ancestor(repo, head, &branch.oid, whose)? {
        return Ok(true);
    }
    let Bounded::Complete(reports) = store.list_bounded(
        "tasks",
        &|task| {
            field_str(task, "projectId") == Some(project)
                && field_str(task, "tip") == Some(head)
                && field_str(task, "integratedBatch").is_some()
        },
        1024,
        100_000,
    )?
    else {
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "Cannot check promotion receipts for {head} before `wefton project set-main-branch`; task scan exceeded its limit / 無法檢查 {head} 的提升紀錄；任務掃描超出上限"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("main_branch_scan_incomplete".into()),
            )]
            .into(),
        });
    };
    for report in reports {
        if task_on_current_main(repo, branch, &report, store, whose)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The caller holds the project lock shared by task, review and integration writes.
// gitrepo-reviewed: refuse_main_branch_change
pub(crate) fn refuse_main_branch_change(
    state: &dyn StatePorts,
    agents: &dyn AgentService,
    project: &str,
    repo: &Path,
    target: &ResolvedMain,
    actor: &str,
) -> Result<Vec<Box<dyn AgentLockHandle>>, WeftonError> {
    // Every command below is complete: it runs as printed.
    let printed = |words: &[&str]| {
        let words: Vec<String> = words
            .iter()
            .copied()
            .chain(["--project", project, "--actor", actor])
            .map(str::to_owned)
            .collect();
        wefton_foundation::next_command::command(&words)
    };
    use wefton_state_ports::store::Bounded;

    let store = state.project_store(project)?;
    let scan_incomplete = || {
        WeftonError {
        code: ErrorCode::Conflict,
        message: "Cannot verify that the project is quiet; task or seat scan exceeded its limit / 無法確認專案閒置；任務或席位掃描超出上限".into(),
        details: [("reason".into(), JsonValue::String("main_branch_scan_incomplete".into()))].into(),
    }
    };
    let Bounded::Complete(tasks) = store.list_bounded(
        "tasks",
        &|task| {
            field_str(task, "projectId") == Some(project)
                && !matches!(
                    field_str(task, "state"),
                    Some("DONE" | "FAILED" | "CANCELLED")
                )
        },
        1024,
        1_048_576,
    )?
    else {
        return Err(scan_incomplete());
    };
    let Bounded::Complete(seats) = store.list_bounded(
        "agents",
        &|agent| {
            field_str(agent, "projectId") == Some(project)
                && field_str(agent, "status") != Some("RETIRED")
        },
        1024,
        1_048_576,
    )?
    else {
        return Err(scan_incomplete());
    };
    let mut blockers = Vec::new();
    for batch in wefton_review::integration_queue::active_batches(state, project)? {
        let status = field_str(&batch, "state").unwrap_or("unknown");
        blockers.push(format!(
            "batch {} ({status}) / 批次 {}（{status}）",
            batch.id, batch.id
        ));
    }
    for task in tasks {
        let status = field_str(&task, "state").unwrap_or("unknown");
        let mut description = format!("task {} ({status}) / 任務 {}（{status}）", task.id, task.id);
        if let Some(agent) = field_str(&task, "assignee") {
            description.push_str(&format!(
                ", assigned to seat {agent} / 已指派給席位 {agent}"
            ));
        }
        if let Some(reviewer) = field_str(&task, "reviewerAgentId") {
            description.push_str(&format!(", review seat {reviewer} / 審查席位 {reviewer}"));
        }
        if let Some(JsonValue::Object(restack)) = task.fields.get("restack")
            && matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join")
            && matches!(restack.get("state"), Some(JsonValue::String(state)) if matches!(state.as_str(), "pending" | "reported"))
        {
            description.push_str(", join open / 合併尚未完成");
        }
        blockers.push(description);
    }
    let row = state.store().get("projects", project)?;
    let current = row.as_ref().and_then(|row| resolve_in_repo(row, repo).ok());
    let verified = row
        .as_ref()
        .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
    let repair = row
        .as_ref()
        .zip(state.store().data_root())
        .map(|(row, data)| project_reopen_command(row, repo, data));
    let with_repair = |whose: wefton_foundation::git_repo::GitRepo| match &repair {
        Some(command) => whose.with_reopen_command(command.clone()),
        None => whose,
    };
    let mut guards = Vec::new();
    for seat in seats {
        let name = field_str(&seat, "name").unwrap_or(&seat.id);
        let seat_label = format!("{name} ({})", seat.id);
        let folder = field_str(&seat, "worktree").map(Path::new);
        let managed = folder.filter(|folder| {
            matches!(field_str(&seat, "role"), Some("worker" | "engineer"))
                && managed_seat_path(folder, project, name, &seat.id)
        });
        let lock = match try_session_lock(project, &seat.id, std::process::id(), |request| {
            agents.wait_agent_lock(request, std::time::Duration::ZERO)
        }) {
            Ok(lock) => lock,
            Err(error) => {
                blockers.push(format!("seat {seat_label}: cannot take its lifecycle lock ({}) / 無法取得席位 {seat_label} 的生命週期鎖", error.message));
                continue;
            }
        };
        if let Some(cause) = seat_activity_cause(store, project, &seat.id, managed)? {
            blockers.push(format!("seat {seat_label} is active ({cause}); wait for its turn or run `{}` / 席位 {seat_label} 正在執行，請等待或停止會話", printed(&["session", "stop", "--agent", &seat.id])));
            continue;
        }
        guards.push(lock);
        let Some(folder) = managed else { continue };
        let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
            folder,
            verified.clone(),
            repo,
        );
        match read_seat(folder, &target.oid, &with_repair(whose)) {
            SeatState::Missing | SeatState::CleanAtMain => {}
            SeatState::Unknown(cause) => blockers.push(format!(
                "seat {seat_label} cannot be read at {} ({cause}); restore its folder or run `{}` / 無法讀取席位 {seat_label}（{cause}），請修復資料夾或將代理退役", folder.display(), printed(&["agent", "retire", &seat.id])
            )),
            SeatState::HoldsWork { head, dirty } => {
                let record = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                    verified.clone(),
                    repo,
                );
                let record = with_repair(record);
                if dirty
                    || (field_str(&seat, "base") != Some(head.as_str())
                        && !seat_tip_landed(store, project, repo, &head, target, &record)?
                        && !current
                            .as_ref()
                            .map(|r| seat_tip_landed(store, project, repo, &head, r, &record))
                            .transpose()?
                            .unwrap_or(false))
                {
                    blockers.push(format!("seat {seat_label} holds work at {head}; report and promote it, or preserve it before running `{}` / 席位 {seat_label} 在 {head} 持有工作，請回報並提升，或先保存再將代理退役", printed(&["agent", "retire", &seat.id])));
                }
            }
        }
    }
    if blockers.is_empty() {
        for guard in &guards {
            guard.heartbeat()?;
        }
        return Ok(guards);
    }
    Err(WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "Finish the following work before retrying `{}` / 請先完成下列工作，再重試變更主分支：{}",
            printed(&["project", "set-main-branch", &target.branch]),
            blockers.join("; "),
        ),
        details: [(
            "reason".into(),
            JsonValue::String("main_branch_change_blocked".into()),
        )]
        .into(),
    })
}

fn not_git_repository(path: &Path) -> WeftonError {
    let en = "is not a git repository; run git init or choose another path";
    let zh = "不是 Git 儲存庫；請執行 git init 或選擇其他路徑";
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{}: {}", path.display(), wefton_cli::ui_text::pick(en, zh)),
        details: [(
            "reason".into(),
            JsonValue::String("project_open_not_git_repository".into()),
        )]
        .into(),
    }
}

pub(crate) fn worktree_required(repo: &Path) -> WeftonError {
    let message = wefton_cli::ui_text::pick(
        "open a checked-out worktree with --repo <path>; a bare repository or .git directory has no working files",
        "請用 --repo <路徑> 開啟已簽出的工作樹；裸儲存庫或 .git 目錄沒有工作檔案",
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{}: {message}", repo.display()),
        details: [(
            "reason".into(),
            JsonValue::String("project_open_worktree_required".into()),
        )]
        .into(),
    }
}

fn no_commit_yet(repo: &Path) -> WeftonError {
    let en = "has no commit yet; run `git add -A && git commit -m first` or, for an empty repository, `git commit --allow-empty -m first`, then run the command again";
    let zh = "還沒有任何 commit；請執行 `git add -A && git commit -m first`，若儲存庫是空的則執行 `git commit --allow-empty -m first`，再重新執行指令";
    let mut refused = not_git_repository(repo);
    refused.message = format!("{}: {}", repo.display(), wefton_cli::ui_text::pick(en, zh));
    refused.details.insert(
        "reason".into(),
        JsonValue::String("project_open_no_commit".into()),
    );
    refused
}

fn detached_head_open() -> WeftonError {
    let en = "HEAD is not on a branch; run `git switch <branch>` or pass `--main-branch <name>`, then run the command again";
    let zh = "HEAD 不在任何分支上；請執行 `git switch <branch>` 或加上 `--main-branch <name>`，再重新執行指令";
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("repository unavailable: {en} / 儲存庫無法使用：{zh}"),
        details: [
            (
                "reason".into(),
                JsonValue::String("project_repo_unavailable".into()),
            ),
            ("cause".into(), JsonValue::String(en.into())),
        ]
        .into(),
    }
}

pub(crate) fn open_branch_missing(repo: &Path, full_ref: &str) -> WeftonError {
    let branch = short_branch_name(full_ref);
    let command_branch = wefton_foundation::next_command::quote(branch);
    let separator = if branch.starts_with('-') { "-- " } else { "" };
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "Main branch '{branch}' ({full_ref}) does not exist in '{}'; pass an existing branch with `--main-branch <name>` or create it with `git branch {separator}{command_branch}` / 主分支 '{branch}'（{full_ref}）在 '{}' 中不存在；請以 `--main-branch <name>` 指定既有分支，或先執行 `git branch {separator}{command_branch}` 建立",
            repo.display(),
            repo.display()
        ),
        details: [
            (
                "reason".into(),
                JsonValue::String("main_branch_missing".into()),
            ),
            ("mainRef".into(), JsonValue::String(full_ref.into())),
            ("branch".into(), JsonValue::String(branch.into())),
        ]
        .into(),
    }
}

/// Reserve the parent names used by generated integration and worker branches.
pub(crate) fn normalize_new_main_ref(input: &str) -> Result<String, WeftonError> {
    let full_ref = normalize_main_ref(input)?;
    if matches!(short_branch_name(&full_ref), "integration" | "wefton") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "Main branch '{input}' is reserved for generated branches; choose or create another branch / 主分支 '{input}' 保留供系統產生分支使用；請選擇或建立其他分支"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("main_ref_reserved".into()),
            )]
            .into(),
        });
    }
    Ok(full_ref)
}

/// Verify a branch name exists as a direct commit ref inside `repo` using Git's ref checker.
// gitrepo-reviewed: verify_branch_in_repo
pub(crate) fn verify_branch_in_repo(
    repo: &Path,
    branch_input: &str,
    env: &ChildEnvironment,
) -> Result<ResolvedMain, WeftonError> {
    let full_ref = normalize_new_main_ref(branch_input)?;
    let clean = clean_git_env(env);
    // The person's own command names this repository; no row exists yet.
    let person = wefton_foundation::git_repo::GitRepo::person_argument(repo);
    let (fmt_code, _) = git_output(repo, &["check-ref-format", &full_ref], &clean, &person)?;
    if fmt_code != 0 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "Invalid main branch name '{branch_input}' / 主分支名稱 '{branch_input}' 無效"
            ),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("main_ref_invalid".into()),
                ),
                ("branch".into(), JsonValue::String(branch_input.into())),
            ]
            .into(),
        });
    }
    let Some(oid) = resolve_direct_commit_env(repo, &full_ref, &clean, &person)? else {
        return Err(open_branch_missing(repo, &full_ref));
    };
    let branch = short_branch_name(&full_ref).to_owned();
    Ok(ResolvedMain {
        reference: full_ref,
        branch,
        oid,
    })
}

/// Detect and verify the project's main branch at `project open` time before any state is written.
// gitrepo-reviewed: detect_at_open
pub(crate) fn detect_at_open(
    repo: &Path,
    main_branch_flag: Option<&str>,
    env: &ChildEnvironment,
) -> Result<ResolvedMain, WeftonError> {
    let clean = clean_git_env(env);
    // The person's own open names this repository; no row exists yet.
    let person = wefton_foundation::git_repo::GitRepo::person_argument(repo);
    let (is_repo_code, inside) = git_output(
        repo,
        &["rev-parse", "--is-inside-work-tree", "--show-prefix"],
        &clean,
        &person,
    )
    .map_err(|_| not_git_repository(repo))?;
    if is_repo_code != 0 {
        return Err(not_git_repository(repo));
    }
    let mut location = inside.lines();
    if location.next() == Some("false") {
        return Err(worktree_required(repo));
    }
    if location.next().is_some() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "'{}' is a subdirectory. Pass the worktree root with --repo or run project open inside the checkout without --repo. / '{}' 是子目錄。請以 --repo 指定工作樹根目錄，或在工作樹內執行 project open 並省略 --repo。",
                repo.display(),
                repo.display()
            ),
            details: [(
                "reason".into(),
                JsonValue::String("project_open_subdirectory".into()),
            )]
            .into(),
        });
    }
    // An unborn HEAD cannot serve as the start point for `git branch`.
    // A checkout on an orphan branch may still have usable local branches.
    let unborn = |full_ref: &str| {
        let (code, refs) = git_output(
            repo,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(objectname)",
                "refs/heads/",
            ],
            &clean,
            &person,
        )?;
        if code == 0 && refs.is_empty() {
            return Err(no_commit_yet(repo));
        }
        let branch = short_branch_name(full_ref);
        let mut error = open_branch_missing(repo, full_ref);
        error.message = format!(
            "Branch '{branch}' has no commit. Select an existing branch with --main-branch <name> / 分支 '{branch}' 沒有 commit，請以 --main-branch <名稱> 指定既有分支"
        );
        Err(error)
    };
    if let Some(flag) = main_branch_flag {
        let full_ref = normalize_new_main_ref(flag)?;
        let (fmt_code, _) = git_output(repo, &["check-ref-format", &full_ref], &clean, &person)?;
        if fmt_code != 0 {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!("Invalid main branch name '{flag}' / 主分支名稱 '{flag}' 無效"),
                details: [
                    (
                        "reason".into(),
                        JsonValue::String("main_ref_invalid".into()),
                    ),
                    ("branch".into(), JsonValue::String(flag.into())),
                ]
                .into(),
            });
        }
        if let Some(oid) = resolve_direct_commit_env(repo, &full_ref, &clean, &person)? {
            let branch = short_branch_name(&full_ref).to_owned();
            return Ok(ResolvedMain {
                reference: full_ref,
                branch,
                oid,
            });
        }
        let (head_code, _) = git_output(
            repo,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            &clean,
            &person,
        )?;
        if head_code != 0 {
            return unborn(&full_ref);
        }
        return Err(open_branch_missing(repo, &full_ref));
    }
    let (sym_code, sym_out) =
        git_output(repo, &["symbolic-ref", "--quiet", "HEAD"], &clean, &person)?;
    if sym_code == 0 {
        let full_ref = normalize_new_main_ref(sym_out.trim())?;
        let Some(oid) = resolve_direct_commit_env(repo, &full_ref, &clean, &person)? else {
            return unborn(&full_ref);
        };
        let branch = short_branch_name(&full_ref).to_owned();
        return Ok(ResolvedMain {
            reference: full_ref,
            branch,
            oid,
        });
    }
    let (head_code, _) = git_output(
        repo,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        &clean,
        &person,
    )?;
    if head_code != 0 {
        return Err(no_commit_yet(repo));
    }
    Err(detached_head_open())
}

/// Observe committed, tracked and untracked work without changing the index.
/// An unreadable or over-budget folder supplies no progress evidence.
// gitrepo-reviewed: request_folder_mark
// The seat row supplies the worktree and the registered project supplies its Git identity.
pub fn request_folder_mark(
    store: &dyn StorePort,
    seat: &StoredRecord,
) -> Result<Option<(String, String)>, WeftonError> {
    use wefton_foundation::git_repo::{GitRepo, VerifiedGitFolder};
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemPort};
    let (Some(path), Some(project)) = (field_str(seat, "worktree"), field_str(seat, "projectId"))
    else {
        return Ok(None);
    };
    let folder = Path::new(path);
    if !folder.is_absolute()
        || !matches!(
            field_str(seat, "role"),
            Some("worker" | "engineer" | "researcher")
        )
    {
        return Ok(None);
    }
    let Some(project) = wefton_messages::request::project_registration(store, project)? else {
        return Ok(None);
    };
    let Some(repo) = field_str(&project, "repo") else {
        return Ok(None);
    };
    let whose = GitRepo::seat_record_or_legacy(
        folder,
        VerifiedGitFolder::from_row(&project.fields),
        Path::new(repo),
    );
    let inspect = || -> Option<(String, String)> {
        let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(folder).ok()?;
        let pin = filesystem.checked_path(folder, false).ok()?;
        let boundary = filesystem
            .acquire(&AcquisitionRequest {
                registered_source: folder.into(),
                authorized_identity: pin.identity()?,
            })
            .ok()?;
        let mut env = git_environment();
        env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
        let read = |args: &[&str]| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            let output = worktree_git::run_git_output_with_timeout(
                folder,
                &args,
                &env,
                None,
                worktree_git::git_status_probe_timeout(),
                &whose,
            )
            .ok()?;
            (output.exit_code == 0).then_some(output.stdout)
        };
        let head = String::from_utf8(read(&["rev-parse", "--verify", "HEAD"])?)
            .ok()?
            .trim()
            .to_string();
        if !is_commit_oid(&head) {
            return None;
        }
        let diff = read(&[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            &head,
            "--",
        ])?;
        let paths = read(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        let mut digest = wefton_foundation::sha256_hex(&diff);
        digest.push_str(&wefton_foundation::sha256_hex(&paths));
        let mut left = 8 * 1024 * 1024;
        for (index, name) in paths
            .split(|b| *b == 0)
            .filter(|n| !n.is_empty())
            .enumerate()
        {
            if index >= 256 {
                return None;
            }
            let relative = Path::new(std::str::from_utf8(name).ok()?);
            if boundary.stat(relative).ok()??.kind != EntryKind::File {
                continue;
            }
            let bytes = boundary.read_bounded(relative, left).ok()?;
            left = left.checked_sub(bytes.len())?;
            digest.push_str(&wefton_foundation::sha256_hex(&bytes));
        }
        pin.check().ok()?;
        Some((head, wefton_foundation::sha256_hex(digest.as_bytes())))
    };
    Ok(inspect())
}

#[cfg(test)]
mod seat_missing_parent_regression {
    use super::{SeatState, read_seat};

    #[test]
    fn seat_missing_parent_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let seat = root.path().join("absent-parent").join("seat");
        assert!(matches!(
            read_seat(
                &seat,
                "",
                &wefton_foundation::git_repo::GitRepo::wefton_made()
            ),
            SeatState::Unknown(_)
        ));
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn real_iso_main_branch_seat_refusal_names_project_repair() {
    use crate::n01_commands::imp::{agents_of, inputs_of, with_services};
    use crate::space_inventory::tests::{insert_agent, rig};

    let (temp, context, project) = rig();
    let repo = temp.path().join("repo with spaces");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let id = "agent_3123456789abcdef0123456789abcdef";
    let seat = context.data_dir.join("worktrees").join(&project).join(id);
    std::fs::create_dir_all(&seat).unwrap();
    std::fs::write(seat.join(".git"), "gitdir: /does-not-exist\n").unwrap();
    insert_agent(&context, &project, id, "worker", seat.to_str());
    with_services(&context, Some(&project), |set, handles| {
        let (state, _) = inputs_of(set)?;
        let target = ResolvedMain {
            reference: "refs/heads/main".into(),
            branch: "main".into(),
            oid: "a".repeat(40),
        };
        let error = refuse_main_branch_change(
            state.state.as_ref(),
            agents_of(handles)?.as_ref(),
            &project,
            &repo,
            &target,
            "human:test",
        )
        .err()
        .expect("moved seat blocks the change");
        let row = state.state.store().get("projects", &project)?.unwrap();
        let repair = project_reopen_command(&row, &repo, &context.data_dir);
        assert!(error.message.contains(&repair), "{error:?}");
        Ok(())
    })
    .unwrap();
}
