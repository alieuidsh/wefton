//! Production lifecycle triggers, space discard, and authorized
//! Linux sandbox code-index mount selection.
//!
//! Every lifecycle trigger is one-shot (zero resident process) and best-effort:
//! a missed or failed trigger never blocks project open, turn end, task close, or agent retire,
//! and is automatically repaired on the next trigger or space launch.

use std::path::Path;
use std::time::Duration;

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{NoopPublishHook, RepoIndexPaths};
use wefton_code_index::git_objects::resolve_commit;
use wefton_code_index::incremental::{
    IncrementalBuildRequest, OverlayBuildRequest, build_incremental_base_with, build_space_overlay,
};
use wefton_code_index::reader::{GenerationReader, OpenedGeneration};
#[cfg(any(test, target_os = "linux"))]
use wefton_code_index::schema::SCHEMA_VERSION;
use wefton_code_index::structure::StructureExtractor;
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::git_repo::GitRepo;
use wefton_state_ports::store::{StatePorts, StoredRecord};

fn field_str<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

/// Read one text field for host-side pin lookups (channel retrieval):
/// `collection`/`id` from the project's store (tasks, agents). Any
/// failure reads as absent; callers fall back to base-only views.
pub(crate) fn project_store_text(
    data_dir: &Path,
    project: &str,
    collection: &str,
    id: &str,
    key: &str,
) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let state = open_trigger_state(data_dir)?;
        let store = state.project_store(project).ok()?;
        let record = store.get(collection, id).ok()??;
        field_str(&record, key).map(str::to_owned)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (data_dir, project, collection, id, key);
        None
    }
}

/// Read one text field from the global store for host-side pin
/// lookups (channel retrieval): the project's repository path.
/// Absent on any failure.
pub(crate) fn global_store_text(
    data_dir: &Path,
    collection: &str,
    id: &str,
    key: &str,
) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let state = open_trigger_state(data_dir)?;
        let record = state.store().get(collection, id).ok()??;
        field_str(&record, key).map(str::to_owned)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (data_dir, collection, id, key);
        None
    }
}

/// Read one raw field from the global store: the project's verified git folder
/// value. Absent on any failure.
pub(crate) fn global_store_json(
    data_dir: &Path,
    collection: &str,
    id: &str,
    key: &str,
) -> Option<JsonValue> {
    #[cfg(target_os = "linux")]
    {
        let state = open_trigger_state(data_dir)?;
        let record = state.store().get(collection, id).ok()??;
        record.fields.get(key).cloned()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (data_dir, collection, id, key);
        None
    }
}

fn is_git_checkout(path: &Path) -> bool {
    path.is_dir() && path.join(".git").exists()
}

// gitrepo-reviewed: resolve_integration_rev
fn resolve_integration_rev(
    data_dir: &Path,
    project_id: &str,
    repo_root: &Path,
) -> Result<String, String> {
    let stored_ref = global_store_text(data_dir, "projects", project_id, "mainRef");
    // The project record's own repository; its verified folder comes from
    // the row, an older row falls back to the legacy road.
    let verified = global_store_json(
        data_dir,
        "projects",
        project_id,
        wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
    )
    .and_then(|value| wefton_foundation::git_repo::VerifiedGitFolder::from_json(&value));
    let whose = GitRepo::project_record_or_legacy(verified, repo_root);
    wefton_feature_ports::main_ref::resolve_project_main(
        project_id,
        stored_ref.as_deref(),
        |reference| Ok(resolve_commit(repo_root, reference, &whose).ok()),
    )
    .map(|resolved| resolved.oid)
    .map_err(|error| error.message)
}

/// Check the commit and the exclusion inputs on the same opened generation.
/// The overlay depends on which files were allowed in the base as well.
fn generation_current(
    paths: &RepoIndexPaths,
    root: &Path,
    commit: &str,
    grammar: &str,
    overlay: Option<(&str, &OpenedGeneration)>,
) -> bool {
    let Ok(engine) = wefton_code_index::exclusions::ExclusionEngine::compile(&ExclusionConfig {
        data_dir: Some(paths.data_dir.clone()),
        ..Default::default()
    }) else {
        return false;
    };
    let base_policy = match overlay {
        Some((space, base)) => {
            if base.pointer.grammar_version != grammar {
                return false;
            }
            let Ok(stored) = wefton_code_index::schema::get_meta(&base.conn, "exclusion_policy_fp")
            else {
                return false;
            };
            if base.pointer.commit == commit
                && base.pointer.grammar_version == grammar
                && stored.as_deref() == Some(engine.generation_fingerprint(root, None).as_str())
                && paths
                    .overlay_pointer_path(space)
                    .is_ok_and(|path| wefton_foundation::fs_probe::path_is_absent(&path))
            {
                return true;
            }
            stored
        }
        None => None,
    };
    let opened = match overlay {
        Some((space, _)) => GenerationReader::open_overlay(paths, space),
        None => GenerationReader::open_base(paths),
    };
    let Ok(opened) = opened else { return false };
    if opened.pointer.commit != commit
        || opened.pointer.grammar_version != grammar
        || opened.pointer.base_commit.as_deref()
            != overlay.map(|(_, base)| base.pointer.commit.as_str())
    {
        return false;
    }
    let expected = engine.generation_fingerprint(root, base_policy.as_deref());
    wefton_code_index::schema::get_meta(&opened.conn, "exclusion_policy_fp")
        .is_ok_and(|stored| stored.as_deref() == Some(expected.as_str()))
}

/// Build or incrementally update the repository base index on the integration branch
/// using the supervised isolated parser child (fails closed when containment is unavailable).
pub fn trigger_base_build(data_dir: &Path, project_id: &str, repo_root: &Path) -> bool {
    trigger_base_build_report(data_dir, project_id, repo_root).is_ok()
}

/// The same build with the failure reason kept for progress reporting.
/// Every `false` the boolean wrappers ever returned is an `Err` here, and vice versa.
fn trigger_base_build_report(
    data_dir: &Path,
    project_id: &str,
    repo_root: &Path,
) -> Result<(), String> {
    let bounds = IndexBounds::default();
    let isolated = crate::code_index_command::production_isolated_parser(&bounds)
        .map_err(|error| error.message.clone())?;
    isolated
        .ensure_containment_available()
        .map_err(|error| error.message.clone())?;
    trigger_base_build_with_result(data_dir, project_id, repo_root, &isolated)
}

/// Build or incrementally update the repository base index with an explicitly injected extractor.
pub fn trigger_base_build_with(
    data_dir: &Path,
    project_id: &str,
    repo_root: &Path,
    extractor: &dyn StructureExtractor,
) -> bool {
    trigger_base_build_with_result(data_dir, project_id, repo_root, extractor).is_ok()
}

/// The same build with the failure reason kept for progress reporting.
/// Every `false` the boolean wrapper ever returned is an `Err` here, and vice versa.
// gitrepo-reviewed: trigger_base_build_with_result
fn trigger_base_build_with_result(
    data_dir: &Path,
    project_id: &str,
    repo_root: &Path,
    extractor: &dyn StructureExtractor,
) -> Result<(), String> {
    if !data_dir.is_dir() {
        return Err("data directory is not available".to_owned());
    }
    if !is_git_checkout(repo_root) {
        return Err("repository is not a git checkout".to_owned());
    }
    let rev = resolve_integration_rev(data_dir, project_id, repo_root)?;
    let verified = global_store_json(
        data_dir,
        "projects",
        project_id,
        wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
    )
    .and_then(|value| wefton_foundation::git_repo::VerifiedGitFolder::from_json(&value));
    let whose = GitRepo::project_record_or_legacy(verified, repo_root);
    let paths = RepoIndexPaths::new(data_dir, project_id).map_err(|error| error.message.clone())?;
    if generation_current(&paths, repo_root, &rev, extractor.grammar_version(), None) {
        return Ok(());
    }
    let bounds = IndexBounds::default();
    let backend = Fts5TrigramBackend::default();
    let mut hook = NoopPublishHook;
    let req = IncrementalBuildRequest {
        data_dir: data_dir.to_path_buf(),
        repo_id: project_id.to_owned(),
        repo_root: repo_root.to_path_buf(),
        rev,
        exclusions: ExclusionConfig {
            data_dir: Some(data_dir.to_path_buf()),
            ..Default::default()
        },
        bounds,
        force_full: false,
        published_at_ms: None,
    };
    build_incremental_base_with(&req, &backend, extractor, &mut hook, &whose)
        .map(|_| ())
        .map_err(|error| error.message.clone())
}

/// Build or refresh a space's per-space overlay against the current base generation
/// using the supervised isolated parser child (fails closed when containment is unavailable).
pub fn trigger_space_overlay(
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    worktree_root: &Path,
) -> bool {
    let bounds = IndexBounds::default();
    let Ok(isolated) = crate::code_index_command::production_isolated_parser(&bounds) else {
        return false;
    };
    if isolated.ensure_containment_available().is_err() {
        return false;
    }
    trigger_space_overlay_with(data_dir, project_id, space_id, worktree_root, &isolated)
}

/// Build or refresh a space's per-space overlay with an explicitly injected extractor.
// gitrepo-reviewed: trigger_space_overlay_with
pub fn trigger_space_overlay_with(
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    worktree_root: &Path,
    extractor: &dyn StructureExtractor,
) -> bool {
    if !data_dir.is_dir() || !is_git_checkout(worktree_root) {
        return false;
    }
    // The seat plus the project record it verifies against; where the record
    // names none the old no-record road runs, plain git in the worktree's folder.
    let record_repo = global_store_text(data_dir, "projects", project_id, "repo");
    let verified = global_store_json(
        data_dir,
        "projects",
        project_id,
        wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
    )
    .and_then(|value| wefton_foundation::git_repo::VerifiedGitFolder::from_json(&value));
    let whose = match record_repo {
        Some(ref record_repo) => {
            GitRepo::seat_record_or_legacy(worktree_root, verified, Path::new(record_repo))
        }
        None => GitRepo::wefton_made(),
    };
    let Ok(paths) = RepoIndexPaths::new(data_dir, project_id) else {
        return false;
    };
    let Ok(base) = GenerationReader::open_base(&paths) else {
        return false;
    };
    let Ok(space_head) = resolve_commit(worktree_root, "HEAD", &whose) else {
        return false;
    };
    if generation_current(
        &paths,
        worktree_root,
        &space_head,
        extractor.grammar_version(),
        Some((space_id, &base)),
    ) {
        return true;
    }
    drop(base);
    let bounds = IndexBounds::default();
    let backend = Fts5TrigramBackend::default();
    let req = OverlayBuildRequest {
        data_dir: data_dir.to_path_buf(),
        repo_id: project_id.to_owned(),
        space_id: space_id.to_owned(),
        repo_root: worktree_root.to_path_buf(),
        space_rev: space_head,
        exclusions: ExclusionConfig {
            data_dir: Some(data_dir.to_path_buf()),
            ..Default::default()
        },
        bounds,
        published_at_ms: None,
    };
    build_space_overlay(&req, &backend, extractor, &whose).is_ok()
}

/// True when the project's base index pointer is already on disk.
pub fn base_index_exists(data_dir: &Path, project_id: &str) -> bool {
    RepoIndexPaths::new(data_dir, project_id)
        .map(|paths| paths.base_pointer_path().is_file())
        .unwrap_or(false)
}

/// First-build notice when `project open` launches the cold base index build
/// in the background: English and Traditional Chinese (Taiwan), one plain line.
pub fn first_index_build_background_line() -> &'static str {
    "Code index is being built in the background; `wefton index status` shows it. / 程式碼索引正在背景建立中；可用 `wefton index status` 查看進度。"
}

/// First-build notice before a cold base index build: English and Traditional Chinese
/// (Taiwan), one plain line, like the neighbouring messages.
pub fn first_index_build_start_line() -> &'static str {
    "Building the code index for the first time; this can take some minutes on a large repository. / 首次建立程式碼索引，大型儲存庫可能需要幾分鐘。"
}

/// Elapsed time as shown in the completion line: seconds below a minute, else minutes.
pub fn format_index_build_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64();
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let minutes = (secs / 60.0).floor() as u64;
        let rest = secs - minutes as f64 * 60.0;
        format!("{minutes}m {rest:04.1}s")
    }
}

/// Completion line after a cold base index build: English and Traditional Chinese (Taiwan).
pub fn first_index_build_done_line(elapsed: Duration) -> String {
    let taken = format_index_build_elapsed(elapsed);
    format!("Code index built in {taken}. / 程式碼索引建立完成，耗時 {taken}。")
}

/// Failure line after a cold base index build that did not finish: the English
/// reason replaces the time; opening the project still succeeds.
pub fn first_index_build_failed_line(reason: &str) -> String {
    let reason = reason.trim();
    let reason = if reason.is_empty() {
        "unknown error"
    } else {
        reason
    };
    format!(
        "Code index build failed ({reason}); continuing without an index. / 程式碼索引建立失敗（{reason}），將在沒有索引的情況下繼續。"
    )
}

/// Queue a detached one-shot index build and return its process number, or
/// `None` while another build holds the repository lock. The child takes the
/// lock before building, so a concurrent launch can exit without building.
#[cfg(target_os = "linux")]
pub fn spawn_background_base_build(
    data_dir: &Path,
    project_id: &str,
    repo_root: &Path,
) -> Result<Option<u32>, String> {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};

    if !data_dir.is_dir() {
        return Err("data directory is not available".to_owned());
    }
    if !is_git_checkout(repo_root) {
        return Err("repository is not a git checkout".to_owned());
    }
    let rev = resolve_integration_rev(data_dir, project_id, repo_root)?;
    let paths = RepoIndexPaths::new(data_dir, project_id).map_err(|error| error.message.clone())?;
    if wefton_code_index::lock_lease::RepoLock::is_locked(&paths) {
        return Ok(None);
    }
    let req = IncrementalBuildRequest {
        data_dir: data_dir.to_path_buf(),
        repo_id: project_id.to_owned(),
        repo_root: repo_root.to_path_buf(),
        rev: rev.clone(),
        exclusions: ExclusionConfig {
            data_dir: Some(data_dir.to_path_buf()),
            ..Default::default()
        },
        bounds: IndexBounds::default(),
        force_full: false,
        published_at_ms: None,
    };
    if let Ok(identity) = wefton_code_index::incremental::base_build_identity(&req, &rev)
        && let Some(last) = wefton_code_index::lock_lease::read_last_build_status(&paths)
        && last.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
        && last.get("identity").and_then(serde_json::Value::as_str) == Some(identity.as_str())
    {
        wefton_foundation::eprintln_clean!(
            "Code index retry skipped for unchanged inputs; run `wefton index build --force-full` to retry. / 內容沒有改變，略過重建程式碼索引；要重試請執行 `wefton index build --force-full`。"
        );
        return Ok(None);
    }
    let exe = wefton_isolation_backends::self_executable::self_executable()
        .map_err(|error| format!("cannot locate wefton binary: {error}"))?;
    let mut env = wefton_contracts::child_env::ChildEnvironment::new();
    for key in [
        "PATH",
        "HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "TMPDIR",
        "WEFTON_LANG",
    ] {
        if let Some(value) = std::env::var_os(key).and_then(|v| v.into_string().ok()) {
            env.insert(key.to_owned(), value);
        }
    }
    let mut controls = SpawnControls::none();
    controls.stdio_null = true;
    let request = ProcessSpawnRequest {
        controls,
        command: exe.to_string_lossy().into_owned(),
        argv: vec![
            "index".to_owned(),
            "build".to_owned(),
            "--data-dir".to_owned(),
            data_dir.to_string_lossy().into_owned(),
            format!("--repo={project_id}"),
            "--repo-root".to_owned(),
            repo_root.to_string_lossy().into_owned(),
            "--rev".to_owned(),
            rev,
        ],
        cwd: repo_root.to_path_buf(),
        environment: env,
        deadline: PlatformDeadline {
            operation_id: "code-index-bg".to_owned(),
            phase: "spawn".to_owned(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    supervisor
        .spawn_detached(&request)
        .map(|tree| Some(tree.root_pid))
        .map_err(|error| error.message.clone())
}

/// How long opening a small project waits for its first index.
#[cfg(target_os = "linux")]
const SMALL_BUILD_WAIT: Duration = Duration::from_secs(10);

/// A repository of up to 500 tracked files, told from the header of git's
/// own index. No index file means nothing is tracked yet. Anything else that
/// cannot be read counts as large: its build stays in the background.
#[cfg(target_os = "linux")]
fn is_small_repository(repo_root: &Path) -> bool {
    use std::io::Read;
    let mut head = [0_u8; 12];
    match std::fs::File::open(repo_root.join(".git").join("index")) {
        Ok(mut file) => {
            file.read_exact(&mut head).is_ok()
                && head.starts_with(b"DIRC")
                && u32::from_be_bytes([head[8], head[9], head[10], head[11]]) <= 500
        }
        Err(error) => {
            error.kind() == std::io::ErrorKind::NotFound && repo_root.join(".git").is_dir()
        }
    }
}

/// Wait until the detached build has ended (it stays a zombie of ours until
/// this command ends). False when the time ran out.
#[cfg(target_os = "linux")]
fn build_ended_within(pid: u32, wait: Duration) -> bool {
    let end = std::time::Instant::now() + wait;
    loop {
        let ended = std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |row| {
            row.rsplit_once(')').is_none_or(|(_, rest)| {
                matches!(rest.trim_start().as_bytes().first(), Some(b'Z' | b'X'))
            })
        });
        if ended {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Report the previous build error before queueing a retry, on both cold
/// and warm opens. The first index of a small project is there when the
/// command ends; a large one is built in the background and says so. An index
/// that already stands at the main branch is left alone.
#[cfg(target_os = "linux")]
pub fn on_project_opened(data_dir: &Path, project_id: &str, repo: Option<&str>) {
    use wefton_code_index::lock_lease::{RepoLock, record_build_outcome};
    let Some(repo_path) = repo.map(Path::new) else {
        return;
    };
    let Ok(paths) = RepoIndexPaths::new(data_dir, project_id) else {
        return;
    };
    if RepoLock::is_locked(&paths) {
        return;
    }
    let status = wefton_code_index::builder::read_index_status(&paths);
    // Even an unchanged commit may need reindexing after a move.
    if status.last_build_failure.is_none()
        && status.schema_version.as_deref() == Some(SCHEMA_VERSION)
        && status.grammar_version.as_deref() == Some(wefton_code_index::schema::GRAMMAR_VERSION_V1)
        && status.degraded_reason.is_none()
        && let Some(commit) = status.index_commit.as_deref()
        && resolve_integration_rev(data_dir, project_id, repo_path).as_deref() == Ok(commit)
        && generation_current(
            &paths,
            repo_path,
            commit,
            wefton_code_index::schema::GRAMMAR_VERSION_V1,
            None,
        )
    {
        return;
    }
    if let Some(reason) = status.last_build_failure {
        wefton_foundation::eprintln_clean!("{}", first_index_build_failed_line(&reason));
    }
    let cold = !paths.base_pointer_path().is_file();
    match spawn_background_base_build(data_dir, project_id, repo_path) {
        Ok(Some(pid)) => {
            let ended = is_small_repository(repo_path) && build_ended_within(pid, SMALL_BUILD_WAIT);
            if cold && !ended {
                wefton_foundation::eprintln_clean!("{}", first_index_build_background_line());
            }
        }
        Err(reason) => {
            if data_dir.is_dir()
                && let Ok(_held) = RepoLock::acquire(&paths, "background_spawn_failure")
            {
                record_build_outcome(
                    &paths,
                    false,
                    Some("index_build_spawn_failed"),
                    Some(&reason),
                );
            }
            wefton_foundation::eprintln_clean!("{}", first_index_build_failed_line(&reason));
        }
        Ok(None) => {}
    }
}

fn warn_stale_index() {
    wefton_foundation::eprintln_clean!(
        "Code index may be stale. Check `wefton index status` before relying on it. / 程式碼索引可能過期，請先用 `wefton index status` 檢查。"
    );
}

/// Promotion trigger: incrementally update base index after promoting onto integration branch.
pub fn on_branch_promoted(data_dir: &Path, project_id: &str, state: &dyn StatePorts) {
    if let Ok(Some(project)) = state.store().get("projects", project_id)
        && let Some(repo) = field_str(&project, "repo")
        && !trigger_base_build(data_dir, project_id, Path::new(repo))
    {
        warn_stale_index();
    }
}

fn refresh_agent_overlay(
    data_dir: &Path,
    project_id: &str,
    agent_id: &str,
    state: &dyn StatePorts,
) {
    if let Ok(paths) = RepoIndexPaths::new(data_dir, project_id) {
        if wefton_code_index::lock_lease::RepoLock::is_locked(&paths) {
            warn_stale_index();
            return;
        }
        if !paths.base_pointer_path().is_file()
            && let Ok(Some(project)) = state.store().get("projects", project_id)
            && let Some(repo) = field_str(&project, "repo")
            && !trigger_base_build(data_dir, project_id, Path::new(repo))
        {
            warn_stale_index();
            return;
        }
    }
    if let Ok(store) = state.project_store(project_id)
        && let Ok(Some(agent)) = store.get("agents", agent_id)
        && let Some(wt) = field_str(&agent, "worktree")
        && !trigger_space_overlay(data_dir, project_id, agent_id, Path::new(wt))
    {
        warn_stale_index();
    }
}

/// Task-report trigger: refresh the reporting worker's overlay when a clean commit tip is reported.
pub fn on_task_reported(
    data_dir: &Path,
    project_id: &str,
    state: &dyn StatePorts,
    task_row: &StoredRecord,
) {
    if let Some(assignee) = field_str(task_row, "assignee") {
        refresh_agent_overlay(data_dir, project_id, assignee, state);
    }
}

/// Review-assign trigger: ensure the reviewed space's overlay is up to date before reviewer launch.
pub fn on_review_assigned(
    data_dir: &Path,
    project_id: &str,
    task_id: &str,
    state: &dyn StatePorts,
) {
    if let Ok(store) = state.project_store(project_id)
        && let Ok(Some(task_row)) = store.get("tasks", task_id)
        && let Some(assignee) = field_str(&task_row, "assignee")
    {
        refresh_agent_overlay(data_dir, project_id, assignee, state);
    }
}

/// Discard trigger: delete the retired space's overlay pointer and DB files cleanly.
/// That space's private display, if any, dies with its session tree when
/// the session ends; nothing display-specific happens here.
/// Best-effort like every lifecycle trigger here; failures never block
/// agent retire.
#[cfg(target_os = "linux")]
pub fn on_space_discarded(data_dir: &Path, project_id: &str, space_id: &str) {
    if let Ok(paths) = RepoIndexPaths::new(data_dir, project_id) {
        let _ = wefton_code_index::lifecycle::discard_space(&paths, space_id);
    }
}

/// Linux `session` wrapper that invokes `n01_session_command::session` and refreshes the agent's
/// per-space overlay on turn end whenever the space's worktree HEAD advanced.
#[cfg(target_os = "linux")]
pub(crate) fn session_linux(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    let result = crate::n01_session_command::session(argv, context, out)?;
    if argv.get(1).map(String::as_str) == Some("run") {
        refresh_after_session_run(argv, context);
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
fn open_trigger_state(data_dir: &Path) -> Option<std::sync::Arc<dyn StatePorts>> {
    use std::time::Duration;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports};
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir).ok()?;
    let credentials =
        wefton_host_state::signin_store::host_credential_store(data_dir, vec![]).ok()?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir).ok()?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: data_dir.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 4 * 1024 * 1024,
        },
    );
    let audit = open_audit_log(AuditLogOptions {
        file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    Some(std::sync::Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    )))
}

#[cfg(target_os = "linux")]
fn refresh_after_session_run(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
) {
    let mut project = context.project.clone();
    let mut agent: Option<String> = None;
    let mut iter = argv.iter().skip(2);
    while let Some(arg) = iter.next() {
        if let Some(v) = arg.strip_prefix("--project=") {
            project = Some(v.to_owned());
        } else if arg == "--project"
            && let Some(v) = iter.next()
        {
            project = Some(v.clone());
        } else if let Some(v) = arg.strip_prefix("--agent=") {
            agent = Some(v.to_owned());
        } else if arg == "--agent"
            && let Some(v) = iter.next()
        {
            agent = Some(v.clone());
        }
    }
    let (Some(project_id), Some(agent_id)) = (project, agent) else {
        return;
    };
    let Some(state) = open_trigger_state(&context.data_dir) else {
        return;
    };
    refresh_agent_overlay(&context.data_dir, &project_id, &agent_id, state.as_ref());
}

/// Prepare and validate the read-only Linux bubblewrap code-index mount for an authorized space launch.
///
/// - Workers/engineers receive base + their own space overlay (never a sibling space).
/// - Reviewers receive base + the reviewed task's assignee space overlay (never an unrelated space).
/// - Lazily builds base if absent on a real git repo and lazily refreshes stale/`base_behind` overlays.
#[cfg(target_os = "linux")]
pub fn prepare_space_code_index_mount(
    state: &dyn StatePorts,
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Option<wefton_isolation_backends::code_index_mount::CodeIndexMount> {
    let bounds = IndexBounds::default();
    let isolated = crate::code_index_command::production_isolated_parser(&bounds).ok()?;
    if isolated.ensure_containment_available().is_err() {
        return None;
    }
    prepare_space_code_index_mount_with(state, request, &isolated)
}

/// Prepare and validate the Linux bubblewrap code-index mount with an explicitly injected extractor.
#[cfg(target_os = "linux")]
pub fn prepare_space_code_index_mount_with(
    state: &dyn StatePorts,
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    extractor: &dyn StructureExtractor,
) -> Option<wefton_isolation_backends::code_index_mount::CodeIndexMount> {
    let data_dir = std::path::PathBuf::from(&request.scope.data_dir_identity);
    let project_id = request.work.project_id.as_str();
    let paths = RepoIndexPaths::new(&data_dir, project_id).ok()?;

    // Never wait behind a background builder: if the repo lock is held while
    // the base index is still absent, launch without a mount and let a later
    // turn pick up the published index.
    let locked = wefton_code_index::lock_lease::RepoLock::is_locked(&paths);
    if !paths.base_pointer_path().is_file() {
        if locked {
            return None;
        }
        if let Ok(Some(project)) = state.store().get("projects", project_id)
            && let Some(repo) = field_str(&project, "repo")
        {
            let _ = trigger_base_build_with(&data_dir, project_id, Path::new(repo), extractor);
        }
    }
    if !paths.base_pointer_path().is_file() {
        return None;
    }

    // Resolve authorized space overlay ID (own space for workers; reviewed assignee space for reviewers).
    let authorized_space: Option<String> = if request.policy.role == "reviewer" {
        request.work.task_ids.first().and_then(|task_id| {
            let store = state.project_store(project_id).ok()?;
            let task = store.get("tasks", task_id).ok()??;
            field_str(&task, "assignee").map(str::to_owned)
        })
    } else if !request.work.agent_id.is_empty() {
        Some(request.work.agent_id.clone())
    } else {
        None
    };

    if !locked
        && let Some(ref sid) = authorized_space
        && let Ok(store) = state.project_store(project_id)
        && let Ok(Some(agent)) = store.get("agents", sid)
        && let Some(wt) = field_str(&agent, "worktree")
    {
        let _ = trigger_space_overlay_with(&data_dir, project_id, sid, Path::new(wt), extractor);
    }

    wefton_code_index::exposure::build_linux_code_index_mount(&paths, authorized_space.as_deref())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_code_index::generations::GenerationPointer;
    use wefton_code_index::schema::set_meta;
    use wefton_code_index::structure::NoGrammarsExtractor;

    fn git(repo: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .status()
            .expect("git must run");
        assert!(
            status.success(),
            "git {args:?} failed in {}",
            repo.display()
        );
    }

    fn commit_file(repo: &Path, name: &str, contents: &str, message: &str) {
        std::fs::write(repo.join(name), contents).unwrap();
        git(repo, &["add", name]);
        git(
            repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                message,
            ],
        );
    }

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let data_dir = root.join("data");
        let repo = root.join("repo");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        commit_file(&repo, "note.txt", "hello", "first");
        (temp, data_dir, repo)
    }

    /// Rewrite a generation as one written by a newer binary: pointer and
    /// database meta agree on a future schema version.
    fn bump_schema_to_future(paths: &RepoIndexPaths, pointer_path: &Path) {
        let pointer = GenerationPointer::read_file(pointer_path).unwrap();
        {
            let rw = rusqlite::Connection::open(paths.repo_dir.join(&pointer.filename)).unwrap();
            set_meta(&rw, "schema_version", "code-index:999").unwrap();
        }
        let text = std::fs::read_to_string(pointer_path).unwrap();
        assert!(text.contains(SCHEMA_VERSION));
        std::fs::write(pointer_path, text.replace(SCHEMA_VERSION, "code-index:999")).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn project_open_skips_failed_build_for_same_inputs() {
        let (_temp, data_dir, repo) = fixture();
        let rev = resolve_integration_rev(&data_dir, "proj1", &repo).unwrap();
        let paths = RepoIndexPaths::new(&data_dir, "proj1").unwrap();
        let req = IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "proj1".into(),
            repo_root: repo.clone(),
            rev: rev.clone(),
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: None,
        };
        let identity = wefton_code_index::incremental::base_build_identity(&req, &rev).unwrap();
        let mut moved = req.clone();
        moved.repo_root = repo.with_file_name("moved");
        assert_ne!(
            identity,
            wefton_code_index::incremental::base_build_identity(&moved, &rev).unwrap()
        );
        wefton_code_index::lock_lease::record_build_outcome_with_identity(
            &paths,
            false,
            Some("index_size_cap_exceeded"),
            Some("too large"),
            Some(&identity),
        );
        assert!(
            spawn_background_base_build(&data_dir, "proj1", &repo)
                .unwrap()
                .is_none()
        );
        let status = wefton_code_index::builder::read_index_status(&paths);
        assert!(status.last_build_failure.unwrap().contains("--force-full"));
        std::fs::write(data_dir.join("index-exclusions.txt"), "note.txt\n").unwrap();
        let changed = wefton_code_index::incremental::base_build_identity(&req, &rev).unwrap();
        assert_ne!(identity, changed);
        commit_file(&repo, "other.txt", "changed", "second");
        let next = resolve_integration_rev(&data_dir, "proj1", &repo).unwrap();
        assert_ne!(rev, next);
        assert_ne!(
            identity,
            wefton_code_index::incremental::base_build_identity(&req, &next).unwrap()
        );
    }

    #[test]
    fn same_commit_triggers_refresh_changed_extractor() {
        let (_temp, data_dir, repo) = fixture();
        let paths = RepoIndexPaths::new(&data_dir, "proj1").unwrap();
        let parser = wefton_code_index::ts_extractor::TreeSitterExtractor::global();
        commit_file(&repo, "base.rs", "fn first() {}", "base");
        for extractor in [&NoGrammarsExtractor as &dyn StructureExtractor, parser] {
            assert!(trigger_base_build_with(
                &data_dir, "proj1", &repo, extractor
            ));
            let base = GenerationReader::open_base(&paths).unwrap();
            assert_eq!(base.pointer.grammar_version, extractor.grammar_version());
        }
        commit_file(&repo, "new.rs", "fn second() {}", "next");
        for extractor in [&NoGrammarsExtractor as &dyn StructureExtractor, parser] {
            assert!(trigger_space_overlay_with(
                &data_dir, "proj1", "s1", &repo, extractor
            ));
            let overlay = GenerationReader::open_overlay(&paths, "s1").unwrap();
            assert_eq!(overlay.pointer.grammar_version, extractor.grammar_version());
        }
    }

    #[test]
    fn warm_index_refuses_an_oversize_exclusion_list_and_retries() {
        let (_temp, data, repo) = fixture();
        let build = || trigger_base_build_with(&data, "proj1", &repo, &NoGrammarsExtractor);
        assert!(build());
        let policy = data.join("index-exclusions.txt");
        std::fs::File::create(&policy)
            .unwrap()
            .set_len(4 * 1024 * 1024 + 1)
            .unwrap();
        assert!(!build());
        std::fs::write(policy, "note.txt\n").unwrap();
        assert!(build());
    }

    #[test]
    fn moving_only_the_checkout_invalidates_base_and_overlay_at_the_same_commit() {
        let (_temp, data, repo) = fixture();
        let moved = repo.with_file_name("moved");
        let paths = RepoIndexPaths::new(&data, "proj1").unwrap();
        let extractor = NoGrammarsExtractor;
        let base = |path| trigger_base_build_with(&data, "proj1", path, &extractor);
        let overlay = |path| trigger_space_overlay_with(&data, "proj1", "space1", path, &extractor);
        let has = |opened: OpenedGeneration, name: &str| {
            opened
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM files WHERE path=?1 AND is_tombstone=0)",
                    [name],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        };
        let path = repo
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");
        std::fs::write(
            data.join("red-list.txt"),
            format!("{path}/note.txt\n{path}/second.txt\n"),
        )
        .unwrap();
        assert!(base(&repo));
        assert!(!has(
            GenerationReader::open_base(&paths).unwrap(),
            "note.txt"
        ));
        std::fs::rename(&repo, &moved).unwrap();
        assert!(overlay(&moved));
        assert!(has(
            GenerationReader::open_overlay(&paths, "space1").unwrap(),
            "note.txt"
        ));
        assert!(base(&moved));
        assert!(has(
            GenerationReader::open_base(&paths).unwrap(),
            "note.txt"
        ));
        commit_file(&moved, "second.txt", "more", "second");
        assert!(overlay(&moved));
        assert!(has(
            GenerationReader::open_overlay(&paths, "space1").unwrap(),
            "second.txt"
        ));
        std::fs::rename(&moved, &repo).unwrap();
        assert!(overlay(&repo));
        assert!(!has(
            GenerationReader::open_overlay(&paths, "space1").unwrap(),
            "second.txt"
        ));
    }

    #[test]
    fn base_trigger_rebuilds_a_future_schema_generation_at_the_same_commit() {
        let (_temp, data_dir, repo) = fixture();
        let extractor = NoGrammarsExtractor;
        assert!(trigger_base_build_with(
            &data_dir, "proj1", &repo, &extractor
        ));
        let paths = RepoIndexPaths::new(&data_dir, "proj1").unwrap();
        assert!(GenerationReader::open_base(&paths).is_ok());
        bump_schema_to_future(&paths, &paths.base_pointer_path());
        assert!(GenerationReader::open_base(&paths).is_err());
        assert!(trigger_base_build_with(
            &data_dir, "proj1", &repo, &extractor
        ));
        let reopened = GenerationReader::open_base(&paths)
            .expect("the trigger must rebuild a future-schema generation, not skip it");
        assert_eq!(reopened.pointer.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn space_trigger_rebuilds_a_future_schema_overlay_at_the_same_commit() {
        let (_temp, data_dir, repo) = fixture();
        let extractor = NoGrammarsExtractor;
        assert!(trigger_base_build_with(
            &data_dir, "proj1", &repo, &extractor
        ));
        // A second commit makes the space differ from the base, so the
        // overlay trigger builds instead of taking the no-overlay shortcut.
        commit_file(&repo, "second.txt", "more", "second");
        assert!(trigger_space_overlay_with(
            &data_dir, "proj1", "space1", &repo, &extractor
        ));
        let paths = RepoIndexPaths::new(&data_dir, "proj1").unwrap();
        let overlay_pointer = paths.overlay_pointer_path("space1").unwrap();
        assert!(overlay_pointer.is_file());
        assert!(GenerationReader::open_overlay(&paths, "space1").is_ok());
        bump_schema_to_future(&paths, &overlay_pointer);
        assert!(GenerationReader::open_overlay(&paths, "space1").is_err());
        assert!(trigger_space_overlay_with(
            &data_dir, "proj1", "space1", &repo, &extractor
        ));
        let reopened = GenerationReader::open_overlay(&paths, "space1")
            .expect("the trigger must rebuild a future-schema overlay, not skip it");
        assert_eq!(reopened.pointer.schema_version, SCHEMA_VERSION);
    }
}

#[cfg(test)]
mod first_build_notice_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn start_line_is_one_bilingual_line() {
        let line = first_index_build_start_line();
        assert!(!line.contains('\n'), "{line}");
        assert!(
            line.contains("Building the code index for the first time"),
            "{line}"
        );
        assert!(line.contains("some minutes"), "{line}");
        assert!(line.contains("首次建立程式碼索引"), "{line}");
        assert!(line.chars().any(|c| (c as u32) > 0x7F), "{line}");
    }

    #[test]
    fn done_line_reports_elapsed_in_both_languages() {
        let line = first_index_build_done_line(Duration::from_millis(2300));
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("Code index built in 2.3s."), "{line}");
        assert!(line.contains("程式碼索引建立完成"), "{line}");
        assert!(line.contains("耗時 2.3s"), "{line}");
    }

    #[test]
    fn done_line_reports_minutes_past_an_hour() {
        let line = first_index_build_done_line(Duration::from_millis(125_000));
        assert!(line.contains("2m 05.0s"), "{line}");
        assert!(line.contains("耗時 2m 05.0s"), "{line}");
    }

    #[test]
    fn failed_line_carries_reason_instead_of_time() {
        let line = first_index_build_failed_line("parser sandbox unavailable");
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("Code index build failed"), "{line}");
        assert!(line.contains("parser sandbox unavailable"), "{line}");
        assert!(!line.contains("built in"), "{line}");
        assert!(line.contains("程式碼索引建立失敗"), "{line}");
        assert!(line.contains("將在沒有索引的情況下繼續"), "{line}");
    }

    #[test]
    fn failed_line_falls_back_without_a_reason() {
        let line = first_index_build_failed_line("   ");
        assert!(line.contains("unknown error"), "{line}");
    }

    #[test]
    fn missing_pointer_reads_as_first_build() {
        let data_dir = tempfile::tempdir().unwrap();
        assert!(!base_index_exists(data_dir.path(), "demo"));
    }

    #[test]
    fn non_git_checkout_never_builds() {
        let data_dir = tempfile::tempdir().unwrap();
        let plain = tempfile::tempdir().unwrap();
        assert!(!trigger_base_build(data_dir.path(), "demo", plain.path()));
        let report = trigger_base_build_report(data_dir.path(), "demo", plain.path());
        assert!(report.is_err(), "{report:?}");
        let line = first_index_build_failed_line(&report.unwrap_err());
        assert!(line.contains("git checkout"), "{line}");
    }
}
