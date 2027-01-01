use std::path::{Path, PathBuf};
use wefton_feature_ports::projects::{ProjectRecord, WorkerGitCopy};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::worktree_git::{
    PrivateGitCopy, WorkerSourceIdentity, create_private_git_copy, run_git, run_git_output,
    validate_worker_source,
};
use wefton_projects::project_store::{OpenProjectRequest, ProjectStore};
#[cfg(test)]
use wefton_projects::worktree_alloc::WriterWorktreeRequest;
use wefton_projects::worktree_alloc::branch_name_for;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryIdentity};

fn leader_required(action: &str) -> WeftonError {
    let mut error = wefton_policy_rules::lead::leader_required(action, None, None);
    error.code = ErrorCode::InvalidInput;
    error
}

pub(crate) fn project_open_leader_required(repo: Option<&str>, data: &Path) -> WeftonError {
    let mut error = leader_required("project open");
    if let Some(repo) = repo {
        let command = wefton_foundation::next_command::command(&[
            "project".into(),
            "open".into(),
            "--actor".into(),
            format!(
                "human:{}",
                std::env::var("USER")
                    .or_else(|_| std::env::var("USERNAME"))
                    .unwrap_or_else(|_| "op".into())
            ),
            "--repo".into(),
            repo.to_owned(),
            "--data-dir".into(),
            data.to_string_lossy().into_owned(),
        ]);
        error.message.push_str(&format!(
            "; a person can open and approve the repository with `{command}` / 本人可執行 `{command}` 來開啟並核准儲存庫"
        ));
    }
    error
}

fn failure(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

/// A git failure during open keeps the git layer's own boundary refusal
/// (missing bubblewrap, or a linked worktree whose pointer does not verify or
/// stands outside the sandbox); otherwise the generic open failure applies.
fn open_git_failure(error: WeftonError, fallback: &str) -> WeftonError {
    // A boundary refusal arrives as the message itself (see the command
    // road); pass it through untouched. Older shapes still carry it in the
    // reason and are lifted into the message.
    if error.message.starts_with("cannot run git in")
        || error.message.contains("open the repository that holds it")
    {
        return error;
    }
    if let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
        error.details.get("reason")
        && reason.contains("open the repository that holds it")
    {
        return WeftonError {
            code: error.code,
            message: reason.clone(),
            details: error.details,
        };
    }
    failure(fallback)
}

fn not_git_repository(path: &Path) -> WeftonError {
    let en = "is not a git repository; run git init or choose another path";
    let zh = "不是 Git 儲存庫；請執行 git init 或選擇其他路徑";
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{}: {}", path.display(), wefton_cli::ui_text::pick(en, zh)),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "project_open_not_git_repository".into(),
            ),
        )]
        .into_iter()
        .collect(),
    }
}

fn read_bounded_document(path: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
    let unavailable = || failure("project JSON document unavailable or not a bounded regular file");
    let parent = path.parent().ok_or_else(unavailable)?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let parent = parent.canonicalize().map_err(|_| unavailable())?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&parent)?;
    let boundary = pin_directory(&filesystem, &parent)?;
    let name = Path::new(path.file_name().ok_or_else(unavailable)?);
    let data = boundary
        .read_bounded(name, max_bytes + 1)
        .map_err(|_| unavailable())?;
    boundary.close()?;
    if data.len() > max_bytes {
        return Err(unavailable());
    }
    Ok(data)
}

#[cfg(target_os = "linux")]
pub(crate) fn check_sandbox_network(config: &serde_json::Value) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_isolation_backends::network_allowlist;
    if config["network"] == "allowlist" {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: network_allowlist::bilingual_message(),
            details: [(
                "reason".into(),
                JsonValue::String(network_allowlist::NETWORK_ALLOWLIST_UNSUPPORTED.into()),
            )]
            .into(),
        });
    }
    if config.get("egress").is_some() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Remove sandbox.egress. Linux does not enforce it. Set sandbox.network to none for isolation. / 請移除 sandbox.egress，Linux 尚未支援此設定。若需隔離，請將 sandbox.network 設為 none。".into(),
            details: [("reason".into(), JsonValue::String(network_allowlist::NETWORK_ALLOWLIST_UNSUPPORTED.into()))].into(),
        });
    }
    Ok(())
}

fn read_json(path: &Path) -> Result<serde_json::Value, WeftonError> {
    let data = read_bounded_document(path, 64 * 1024)?;
    serde_json::from_slice(&data).map_err(|_| failure("sandbox evidence malformed"))
}

pub(crate) fn initialized_sandbox(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
    use wefton_foundation::core_error::JsonValue;

    let root = filesystem.bound_data_root()?;
    let boundary = pin_directory(filesystem, &root)?;
    if boundary.stat(Path::new("sandbox.json"))?.is_none()
        && boundary
            .stat(Path::new("sandbox/authority.json"))?
            .is_none()
    {
        boundary.close()?;
        return Ok(JsonValue::Object(Default::default()));
    }
    let read = |name: &str| -> Result<serde_json::Value, WeftonError> {
        let bytes = boundary.read_bounded(Path::new(name), 64 * 1024)?;
        serde_json::from_slice(&bytes).map_err(|_| failure("sandbox document malformed"))
    };
    let config = read("sandbox.json")?;
    #[cfg(target_os = "linux")]
    check_sandbox_network(&config)?;
    let authority = read("sandbox/authority.json")?;
    boundary.close()?;
    let missing = || WeftonError {
        code: ErrorCode::Forbidden,
        message: "sandbox configuration or authority is unconfirmed".into(),
        details: [(
            "reason".into(),
            JsonValue::String("project_sandbox_unconfirmed".into()),
        )]
        .into(),
    };
    let mut fields = std::collections::BTreeMap::new();
    for field in ["kind", "runtime", "executable", "image", "network"] {
        let value = config[field].as_str().ok_or_else(missing)?;
        fields.insert(field.into(), JsonValue::String(value.into()));
    }
    if let Some(value) = config.get("backend") {
        fields.insert(
            "backend".into(),
            JsonValue::String(value.as_str().ok_or_else(missing)?.into()),
        );
    }
    let sandbox = JsonValue::Object(fields);
    let normalized =
        wefton_isolation_rules::iso_policy::normalize_sandbox(&sandbox)?.ok_or_else(missing)?;
    let backend = match normalized.runtime.as_str() {
        "bubblewrap" => "bwrap",
        name => name,
    };
    if authority["backend"].as_str() != Some(backend)
        || authority["binary"].as_str() != Some(normalized.executable.as_str())
    {
        return Err(missing());
    }
    #[cfg(target_os = "linux")]
    if let Some(reason) =
        wefton_isolation_backends::network_allowlist::refusal_reason(&normalized.network)
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: wefton_isolation_backends::network_allowlist::bilingual_message(),
            details: [("reason".into(), JsonValue::String(reason.into()))].into(),
        });
    }
    Ok(JsonValue::Object([("sandbox".into(), sandbox)].into()))
}

fn windows_shape_invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "windows scratch sandbox shape unsupported".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("windows_sandbox_unsupported".into()),
        )]
        .into(),
    }
}
/// The Windows sandbox has no network boundary, so only a project network of `full` is accepted.
fn windows_network_refused() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: wefton_contracts::platform_policy_records::NetworkMode::WINDOWS_FULL_ONLY.into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "network_enforcement_unavailable".into(),
            ),
        )]
        .into(),
    }
}
pub(crate) fn initialized_windows_sandbox(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let root = filesystem.bound_data_root()?;
    let boundary = pin_directory(filesystem, &root)?;
    if boundary.stat(Path::new("sandbox.json"))?.is_none() {
        boundary.close()?;
        return Ok(JsonValue::Null);
    }
    let bytes = boundary.read_bounded(Path::new("sandbox.json"), 64 * 1024 + 1)?;
    boundary.close()?;
    let parsed = parse_windows_sandbox(&bytes)?;
    let fields = parsed
        .into_iter()
        .map(|(k, v)| (k, JsonValue::String(v)))
        .collect();
    Ok(JsonValue::Object(
        [("sandbox".into(), JsonValue::Object(fields))].into(),
    ))
}
fn parse_windows_sandbox(
    bytes: &[u8],
) -> Result<std::collections::BTreeMap<String, String>, WeftonError> {
    if bytes.len() > 64 * 1024 {
        return Err(windows_shape_invalid());
    }
    let malformed = || failure("sandbox document malformed");
    let mut pos = 0usize;
    let skip_ws = |pos: &mut usize| {
        while matches!(bytes.get(*pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            *pos += 1;
        }
    };
    let parse_string = |pos: &mut usize| -> Result<String, WeftonError> {
        if bytes.get(*pos) != Some(&b'"') {
            return Err(malformed());
        }
        let start = *pos + 1;
        let end = bytes[start..]
            .iter()
            .position(|b| matches!(b, b'"' | b'\\' | 0..=0x1f))
            .map(|offset| start + offset)
            .filter(|end| bytes[*end] == b'"')
            .ok_or_else(malformed)?;
        *pos = end + 1;
        String::from_utf8(bytes[start..end].to_vec()).map_err(|_| malformed())
    };
    skip_ws(&mut pos);
    if bytes.get(pos) != Some(&b'{') {
        return Err(malformed());
    }
    pos += 1;
    let mut fields = std::collections::BTreeMap::new();
    loop {
        skip_ws(&mut pos);
        let key = parse_string(&mut pos)?;
        if !matches!(key.as_str(), "kind" | "runtime" | "backend" | "network") {
            return Err(windows_shape_invalid());
        }
        skip_ws(&mut pos);
        if bytes.get(pos) != Some(&b':') {
            return Err(malformed());
        }
        pos += 1;
        skip_ws(&mut pos);
        let value = parse_string(&mut pos)?;
        if fields.insert(key, value).is_some() {
            return Err(windows_shape_invalid());
        }
        skip_ws(&mut pos);
        match bytes.get(pos) {
            Some(b',') => pos += 1,
            Some(b'}') => break,
            _ => return Err(malformed()),
        }
    }
    pos += 1;
    skip_ws(&mut pos);
    if pos != bytes.len() || fields.len() != 4 {
        return Err(windows_shape_invalid());
    }
    let text = |key: &str| fields.get(key).map(String::as_str);
    if text("kind") != Some("container")
        || text("runtime") != Some("windows-mxc")
        || text("backend") != Some("windows-mxc")
    {
        return Err(windows_shape_invalid());
    }
    if text("network") != Some("full") {
        return Err(windows_network_refused());
    }
    Ok(fields)
}

/// The refusal for a repository the open cannot use, naming why on one line in English and
/// Traditional Chinese; `reason` stays the stable code and `cause` keeps the English cause.
fn repository_unavailable(en: &str, zh: &str) -> WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let mut error = failure(&format!(
        "repository unavailable: {en} / 儲存庫無法使用：{zh}"
    ));
    error.details.insert(
        "reason".into(),
        JsonValue::String("project_repo_unavailable".into()),
    );
    error
        .details
        .insert("cause".into(), JsonValue::String(en.into()));
    error
}

/// The same refusal for a Git run that failed. The cause is the Git error and its reason (Git's
/// own error text, or why the run could not be confirmed, such as a deadline or an unconfirmed
/// cleanup), folded onto one line; the Git error's code is kept.
fn repository_unavailable_git(error: WeftonError) -> WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let cause = match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.trim().is_empty() => {
            format!("{} ({})", error.message, reason)
        }
        _ => error.message.clone(),
    };
    let cause = cause
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(300)
        .collect::<String>();
    let mut refused = repository_unavailable(&cause, &cause);
    refused.code = error.code;
    refused
}

fn windows_git_text(
    repo: &Path,
    args: &[&str],
    env: &wefton_contracts::child_env::ChildEnvironment,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let output = run_git(repo, &argv, env, None, whose).map_err(repository_unavailable_git)?;
    String::from_utf8(output).map_err(|_| {
        repository_unavailable("Git output is not UTF-8 text", "Git 輸出不是 UTF-8 文字")
    })
}

// gitrepo-reviewed: windows_prepare
fn windows_prepare(
    request: &OpenProjectRequest,
    worktree: &Path,
    data: &Path,
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<Prepared, WeftonError> {
    let principal = wefton_policy_rules::rbac::parse_principal(&request.actor);
    if matches!(principal, wefton_policy_rules::rbac::Principal::Invalid) {
        return Err(failure(
            "project open requires a valid actor (human:<name> or agent:<id>)",
        ));
    }
    let repo = PathBuf::from(
        request
            .repo
            .as_ref()
            .ok_or_else(|| failure("project repository required"))?,
    );
    let clean = git_env(env);
    let person = wefton_foundation::git_repo::GitRepo::person_argument(&repo);
    let live = |args: &[&str]| windows_git_text(&repo, args, &clean, &person);
    let toplevel = live(&["rev-parse", "--show-toplevel"]).and_then(|top| {
        PathBuf::from(top.trim_end_matches(['\r', '\n']))
            .canonicalize()
            .map_err(|_| {
                repository_unavailable(
                    "its top folder cannot be resolved",
                    "無法解析其最上層資料夾",
                )
            })
    })?;
    let canonical_repo = repo
        .canonicalize()
        .map_err(|_| repository_unavailable("its path cannot be resolved", "無法解析其路徑"))?;
    if canonical_repo != toplevel {
        return Err(failure("repository or worktree outside approved roots"));
    }
    let common = {
        let raw = live(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        PathBuf::from(raw.trim_end_matches(['\r', '\n']))
            .canonicalize()
            .map_err(|_| {
                repository_unavailable("its Git folder cannot be resolved", "無法解析其 Git 資料夾")
            })?
    };
    let (head, branch) = match request.main_ref.as_deref() {
        Some(main_ref) => {
            let main_ref = wefton_feature_ports::main_ref::normalize_main_ref(main_ref)?;
            let head = live(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{main_ref}^{{commit}}"),
            ])?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
            let branch = wefton_feature_ports::main_ref::short_branch_name(&main_ref).to_owned();
            (head, branch)
        }
        None => {
            let head = live(&["rev-parse", "HEAD"])?
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            let branch = live(&["rev-parse", "--abbrev-ref", "HEAD"])?
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            if branch.is_empty() || branch == "HEAD" {
                return Err(detached_head());
            }
            (head, branch)
        }
    };
    let expected = WorkerSourceIdentity {
        toplevel: toplevel.clone(),
        common_dir: common.clone(),
        head: head.clone(),
        branch: branch.clone(),
    };
    validate_worker_source(&toplevel, &expected, env, &person).map_err(|error| {
        let fallback = error.message.clone();
        open_git_failure(error, &fallback)
    })?;
    let data_root = data
        .canonicalize()
        .map_err(|_| failure("worktree parent unavailable"))?;
    let repo_parent = toplevel
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .ok_or_else(|| {
            repository_unavailable(
                "its parent folder cannot be resolved",
                "無法解析其上層資料夾",
            )
        })?;
    let parent = worktree
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| failure("worktree parent unavailable"))?;
    let within = |path: &Path| path.starts_with(&data_root) || path.starts_with(&repo_parent);
    if !within(&toplevel) || !within(&parent) || !worktree.is_absolute() {
        return Err(failure("repository or worktree outside approved roots"));
    }
    // The row's verified folder, followed once here, under the same roots.
    let verified = verify_open_git_folder(&toplevel, data, &within)?;
    check_git_names_verified(&toplevel, &common, &verified)?;
    Ok(Prepared {
        added_root: None,
        repo: toplevel.clone(),
        source: expected,
        roots: vec![
            data_root.to_string_lossy().into_owned(),
            repo_parent.to_string_lossy().into_owned(),
        ],
        identity: git_identity(
            &toplevel.to_string_lossy(),
            &common.to_string_lossy(),
            &head,
            &branch,
        ),
        verified,
    })
}

/// A directory one project open created, removed again when that open fails.
#[derive(Debug, Clone)]
struct CreatedDir {
    relative: PathBuf,
    identity: EntryIdentity,
    /// The shared `worktrees` or `evidence` folder. Other projects keep their folders in it, so
    /// it is removed only while it is still empty.
    shared: bool,
}

fn defaulted_directory(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    id: &str,
    kind: &str,
) -> Result<(PathBuf, Vec<CreatedDir>), WeftonError> {
    let relative = PathBuf::from(kind).join(id);
    let boundary = pin_directory(filesystem, data)?;
    let kind_existed = boundary.stat(Path::new(kind))?.is_some();
    let pre_existing = if kind_existed {
        boundary.stat(&relative)?
    } else {
        None
    };
    boundary.close()?;
    let path = super::n01_project_defaults::directory(data, id, kind, filesystem)?;
    if pre_existing.is_some() {
        return Ok((path, Vec::new()));
    }
    let boundary = pin_directory(filesystem, data)?;
    let mut created = Vec::new();
    if let Some(identity) = boundary.stat(&relative)? {
        created.push(CreatedDir {
            relative,
            identity,
            shared: false,
        });
    }
    if !kind_existed && let Some(identity) = boundary.stat(Path::new(kind))? {
        created.push(CreatedDir {
            relative: PathBuf::from(kind),
            identity,
            shared: true,
        });
    }
    Ok((path, created))
}

/// Removes what a failed open created. Every directory is tried even when an earlier one fails,
/// so one folder that cannot go does not leave the others behind. A project folder is removed
/// with its contents once nothing holds it any more (a Git child stopped by the failed step can
/// still hold it while it exits); a shared parent goes only while it is empty. Nothing is
/// removed whose identity is not the one this open created.
fn remove_created_project_dirs(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    created: &[CreatedDir],
) -> Result<(), WeftonError> {
    let mut failures = Vec::new();
    for dir in created.iter().filter(|dir| !dir.shared) {
        let removed = wefton_process::tree_removal::retry_removal_while_held(
            wefton_process::tree_removal::CREATED_TREE_RELEASE_WAIT,
            &mut || {
                pin_directory(filesystem, data)?.remove_tree_expect(&dir.relative, &dir.identity)
            },
        );
        match removed {
            Ok(true) => {}
            Ok(false) => {
                failures.push("created project directory was not present for cleanup".to_string())
            }
            Err(error) => failures.push(error.message),
        }
    }
    for dir in created.iter().filter(|dir| dir.shared) {
        let Ok(boundary) = pin_directory(filesystem, data) else {
            continue;
        };
        if boundary
            .list(&dir.relative)
            .is_ok_and(|entries| entries.is_empty())
            && let Ok(owned) = boundary.acquire_owned(&dir.relative, &dir.identity, "project-open")
        {
            // Removal refuses a folder that is no longer empty: another project's folder stays.
            let _ = owned.remove();
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failure(&failures.join("; ")))
    }
}

fn rollback_open(
    store: &ProjectStore,
    proof: wefton_projects::project_store::ProjectOpenRollback,
    error: WeftonError,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    created: &[CreatedDir],
) -> WeftonError {
    let mut message = match wefton_projects::project_store::rollback_open_project(store, proof) {
        Ok(()) => {
            return remove_created_project_dirs(filesystem, data, created)
                .err()
                .map_or(error.clone(), |cleanup| {
                    failure(&format!(
                        "{}; project directory cleanup failed: {}",
                        error.message, cleanup.message
                    ))
                });
        }
        Err(rollback) => format!(
            "{}; project rollback failed: {}",
            error.message, rollback.message
        ),
    };
    if let Err(cleanup) = remove_created_project_dirs(filesystem, data, created) {
        message = format!(
            "{message}; project directory cleanup failed: {}",
            cleanup.message
        );
    }
    failure(&message)
}

/// The person's repository spelling, canonicalized before the record is
/// written: the record keeps the verified folder, and prepare validates it
/// (rolling the record back when it does not verify).
fn canonical_request_repo(request: &OpenProjectRequest) -> Result<OpenProjectRequest, WeftonError> {
    let Some(repo) = request.repo.as_deref() else {
        return Ok(request.clone());
    };
    let canonical = PathBuf::from(repo)
        .canonicalize()
        .map_err(|_| failure("repository unavailable"))?;
    let mut verified = request.clone();
    verified.repo = Some(canonical.to_string_lossy().into_owned());
    Ok(verified)
}

/// One sentence, both languages: the open is refused and names what to open instead.
fn refuse_open(en: String, zh: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: Default::default(),
    }
}

/// The first line of a repository pointer file (`.git`, a back link), read without
/// following links: on Linux with the capped no-follow reader that never waits, elsewhere
/// with a bounded read after a symlink check. `None` when it cannot be read that way.
fn pointer_line(path: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        wefton_process::host_git::repo_pointer_line(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::io::Read;
        if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            return None;
        }
        let file = std::fs::File::open(path).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(4097).read_to_end(&mut bytes).ok()?;
        let end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(bytes.len());
        if end > 4096 {
            return None;
        }
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }
}

/// A folder shaped like a git repository: a `HEAD` file with `objects/` and `refs/` below
/// it, all by link metadata so a link in their place fails. Shape only; no content is read.
fn open_repo_shape(root: &Path) -> bool {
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

/// The common folder of the repository the person opens, followed once here, with
/// whether it came from a `.git` pointer file: a real `<repo>/.git` folder is it; a
/// pointer file names the admin folder, whose back link must name this work tree back
/// and whose `commondir` must resolve to a folder of repository shape with the admin
/// below its `worktrees/` (both directions proved). A bare repository lends itself.
/// Anything else (a link, a missing folder) is refused and never followed.
fn open_common_folder(repo: &Path) -> Result<(PathBuf, bool), WeftonError> {
    let dotgit = repo.join(".git");
    let kind = dotgit.symlink_metadata().ok().map(|meta| {
        if meta.is_dir() {
            0u8
        } else if meta.is_file() {
            1u8
        } else {
            2u8
        }
    });
    match kind {
        Some(0) => Ok((
            std::fs::canonicalize(&dotgit).map_err(|_| failure("repository unavailable"))?,
            false,
        )),
        Some(1) => Ok((open_linked_common(repo, &dotgit)?, true)),
        _ => {
            if dotgit
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_symlink())
            {
                let target = std::fs::read_link(&dotgit)
                    .ok()
                    .map(|link| {
                        repo.join(&link)
                            .canonicalize()
                            .unwrap_or_else(|_| repo.join(link))
                    })
                    .unwrap_or_else(|| dotgit.clone());
                return Err(refuse_open(
                    format!(
                        "cannot open {}: its .git is a link; open the repository at {} instead",
                        repo.display(),
                        target.display()
                    ),
                    format!(
                        "無法開啟 {}：它的 .git 是連結；請改開啟位於 {} 的儲存庫",
                        repo.display(),
                        target.display()
                    ),
                ));
            }
            if open_repo_shape(repo) {
                Ok((repo.to_path_buf(), false))
            } else {
                Err(not_git_repository(repo))
            }
        }
    }
}

/// The verified git folder of the repository the person opens, followed once here: the
/// common folder above, and for a linked worktree it then passes the same red list and
/// approved roots as the project folder itself. A folder that fails is refused in one
/// sentence naming it and what to open instead. `allowed` is the approved-roots check
/// the project folder itself passed.
pub(crate) fn verify_open_git_folder(
    repo: &Path,
    data_dir: &Path,
    allowed: &dyn Fn(&Path) -> bool,
) -> Result<wefton_foundation::git_repo::VerifiedGitFolder, WeftonError> {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    #[cfg(not(target_os = "linux"))]
    let _ = data_dir;
    let (common, linked) = open_common_folder(repo)?;
    if linked {
        #[cfg(target_os = "linux")]
        {
            let red = std::env::var_os("HOME")
                .map(|home| home.to_string_lossy().into_owned())
                .is_some_and(|home| {
                    !wefton_isolation_backends::projection_allowed(&home, Some(data_dir), &common)
                });
            if red {
                return Err(refuse_open(
                    format!(
                        "cannot open {}: its git folder {} stands in a folder wefton never touches; move the repository to an allowed folder and open the moved copy instead",
                        repo.display(),
                        common.display()
                    ),
                    format!(
                        "無法開啟 {}：它的 git 目錄 {} 位於 wefton 絕不觸碰的資料夾；請將儲存庫移到允許的資料夾再開啟搬移後的副本",
                        repo.display(),
                        common.display()
                    ),
                ));
            }
        }
        if !allowed(&common) {
            let suggestion = match common.file_name().and_then(|name| name.to_str()) {
                Some(".git") => common
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| common.clone()),
                _ => common.clone(),
            };
            return Err(refuse_open(
                format!(
                    "cannot open {}: its git folder {} stands outside the approved roots; open {} instead",
                    repo.display(),
                    common.display(),
                    suggestion.display()
                ),
                format!(
                    "無法開啟 {}：它的 git 目錄 {} 在核准的根目錄之外；請改開啟 {}",
                    repo.display(),
                    common.display(),
                    suggestion.display()
                ),
            ));
        }
    }
    let (dev, ino) =
        VerifiedGitFolder::file_id(&common).ok_or_else(|| failure("repository unavailable"))?;
    Ok(VerifiedGitFolder::new(common, dev, ino))
}

/// The common folder a linked worktree's pointer names, after both directions are proved:
/// forward to the admin folder and its `commondir`, back from the admin's `gitdir` to this
/// work tree, with the admin below the common folder's `worktrees/` and repository shape.
/// A pointer that does not verify is refused with the sentence that names another folder.
fn open_linked_common(repo: &Path, dotgit: &Path) -> Result<PathBuf, WeftonError> {
    let fail = || {
        let mut refused = not_git_repository(repo);
        refused.message = format!(
            "{}: its .git pointer does not verify; open the repository that holds it / {}：它的 .git 指標無法驗證；請開啟持有它的儲存庫",
            repo.display(),
            repo.display()
        );
        refused
    };
    let pointer = pointer_line(dotgit).ok_or_else(fail)?;
    let spelled = pointer
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(fail)?;
    let admin = std::fs::canonicalize(repo.join(spelled)).map_err(|_| fail())?;
    let back = pointer_line(&admin.join("gitdir")).ok_or_else(fail)?;
    let back_target = std::fs::canonicalize(admin.join(back.trim())).map_err(|_| fail())?;
    if back_target != *dotgit {
        return Err(fail());
    }
    let common_text = pointer_line(&admin.join("commondir")).ok_or_else(fail)?;
    let common = std::fs::canonicalize(admin.join(common_text.trim())).map_err(|_| fail())?;
    let worktrees = common.join("worktrees");
    if admin == worktrees || !admin.starts_with(&worktrees) {
        return Err(fail());
    }
    if !open_repo_shape(&common) {
        return Err(fail());
    }
    Ok(common)
}

/// The verified folder for the row the open is about to write: the common folder by
/// shape alone, without the red-list and approved-roots gate (prepare applies the full
/// gate with the final roots and rolls the row back when it fails, so no row is ever
/// left for one). Nothing when the open names no repository or the shape does not
/// verify: prepare refuses those properly later.
fn pre_create_verified_git_folder(
    request: &OpenProjectRequest,
) -> Option<wefton_foundation::git_repo::VerifiedGitFolder> {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let repo = PathBuf::from(request.repo.as_deref()?);
    let (common, _) = open_common_folder(&repo).ok()?;
    let (dev, ino) = VerifiedGitFolder::file_id(&common)?;
    Some(VerifiedGitFolder::new(common, dev, ino))
}

/// A renewed verified git folder: the record's old folder and the folder the person's
/// reopen proved again from the start. The caller reports it in one line and audits it.
pub(crate) struct GitFolderRenewal {
    pub old: wefton_foundation::git_repo::VerifiedGitFolder,
    pub new: wefton_foundation::git_repo::VerifiedGitFolder,
}

/// A reopen's proved git folder, not yet stored: the folder the reopen's single commit
/// writes. `renewal` is `Some` only when a stored folder is replaced (the one line and
/// the old/new audit); an older row's first fill stores silently, as before.
pub(crate) struct PendingGitFolder {
    pub verified: wefton_foundation::git_repo::VerifiedGitFolder,
    pub renewal: Option<GitFolderRenewal>,
}

/// Re-verify the repository of a reopened project, without storing anything: an older
/// row names no verified folder, and a worktree whose `.git` no longer matches the
/// stored one names a stale folder. A matching folder keeps the shortcut (`None`).
/// A stored folder the worktree no longer leads to is renewed only by the person (or
/// the leader who holds the lead, as for approving a folder): the folder is proved
/// again from the start, exactly as a first open proves it, and returned for the
/// reopen's single commit; any other actor is refused, and a folder that fails the
/// proof is refused with the sentence that names it. Nothing is written here, so a
/// reopen that fails later (or crashes) leaves the record exactly as it was. An older
/// row is verified once here and returned, as before. A repository without shape is
/// left for the person to repair (its calls refuse meanwhile), never refused here.
pub(crate) fn verify_reopen_git_folder(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    repo: &Path,
    data: &Path,
    actor: &str,
) -> Result<Option<PendingGitFolder>, WeftonError> {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let Ok(Some(row)) = state.store().get("projects", project_id) else {
        return Ok(None);
    };
    let stored = VerifiedGitFolder::from_row(&row.fields);
    let current = open_common_folder(&repo).ok().and_then(|(common, _)| {
        let (dev, ino) = VerifiedGitFolder::file_id(&common)?;
        Some(VerifiedGitFolder::new(common, dev, ino))
    });
    if stored.as_ref() == current.as_ref() {
        return Ok(None);
    }
    // A stored folder the worktree no longer leads to and that cannot be read either is
    // refused, never renewed: there is nothing to prove. The person restores it (or
    // opens the true repository) and opens again. When the stored path itself is
    // gone, the repository was moved: the repair is `project move`, which links
    // its new path to the project again, not a reopen of the gone path.
    if stored.is_some() && current.is_none() && !repo.is_dir() {
        let moved = crate::project_main::project_move_command(&row, project_id, data);
        return Err(refuse_open(
            format!(
                "cannot run git in {}: the repository is not at its stored place; link its new path with `{moved}`",
                repo.display(),
            ),
            format!(
                "無法在 {} 執行 git：儲存庫不在原來的位置；請以 `{moved}` 連結它的新路徑",
                repo.display(),
            ),
        ));
    }
    if let Some(stored) = stored.as_ref()
        && current.is_none()
    {
        let named = pointer_line(&repo.join(".git"))
            .filter(|line| !line.is_empty())
            .unwrap_or_else(|| repo.join(".git").display().to_string());
        // The repair runs as printed: actor and data folder included, like every
        // other command a person must run.
        let repair = crate::project_main::project_reopen_command(&row, &repo, data);
        return Err(refuse_open(
            format!(
                "cannot run git in {}: its .git no longer leads to the project's git folder {} (it names {}); run `{}` to verify it again",
                repo.display(),
                stored.path().display(),
                named,
                repair
            ),
            format!(
                "無法在 {} 執行 git：它的 .git 不再指向專案的 git 目錄 {}（它指向 {}）；請執行 `{}` 重新驗證",
                repo.display(),
                stored.path().display(),
                named,
                repair
            ),
        ));
    }
    #[cfg(target_os = "linux")]
    let allowed = {
        let roots = read_json(&data.join("sandbox/approved-roots.json"))?;
        let roots: Vec<String> = roots
            .get("write")
            .and_then(|v| v.as_array())
            .ok_or_else(|| failure("approved write roots missing"))?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        move |path: &Path| roots.iter().any(|root| path.starts_with(root))
    };
    #[cfg(not(target_os = "linux"))]
    let allowed = {
        let data_root = data
            .canonicalize()
            .map_err(|_| failure("worktree parent unavailable"))?;
        let repo_parent = repo
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .ok_or_else(|| failure("repository unavailable"))?;
        move |path: &Path| path.starts_with(&data_root) || path.starts_with(&repo_parent)
    };
    // A replaced folder is trusted again only by the person's own reopen (or the leader
    // who holds the lead, as for approving a folder): a worker, reviewer, dispatcher or
    // the runner cannot renew it. The folder is proved again from the start, exactly as
    // a first open proves it (both pointer directions, red list, approved roots), and
    // returned for the reopen's single commit; nothing is stored here.
    if let Some(stored) = stored {
        if crate::red_list_command::authorize_leader(
            data,
            Some(actor.to_owned()),
            Some(project_id),
            false,
        )
        .is_err()
        {
            let repair = crate::project_main::project_reopen_command(&row, &repo, data);
            return Err(refuse_open(
                format!(
                    "cannot trust the replaced git folder of {} for {}: only the person or the project's controlling leader may verify it again; the person runs `{}`",
                    repo.display(),
                    actor,
                    repair
                ),
                format!(
                    "無法為 {} 信任 {} 被替換的 git 目錄：只有本人或專案控制中的負責人可以重新驗證；請本人執行 `{}`",
                    actor,
                    repo.display(),
                    repair
                ),
            ));
        }
        let verified = verify_open_git_folder(&repo, data, &allowed)?;
        return Ok(Some(PendingGitFolder {
            verified: verified.clone(),
            renewal: Some(GitFolderRenewal {
                old: stored,
                new: verified,
            }),
        }));
    }
    // An older row whose pointer cannot be read either compares equal above
    // (both `None`): nothing is returned, and the resolve below refuses with the
    // same sentence. Only an older row with a readable pointer reaches here.
    let verified = verify_open_git_folder(&repo, data, &allowed)?;
    Ok(Some(PendingGitFolder {
        verified,
        renewal: None,
    }))
}

fn begin_project_copy(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    worktree: Option<&Path>,
    data: &Path,
    evidence: Option<&Path>,
    ports: &CopyPorts<'_>,
    pending: Option<ProjectRecord>,
) -> Result<
    (
        ProjectRecord,
        Option<wefton_projects::project_store::ProjectOpenRollback>,
    ),
    WeftonError,
> {
    let (project, proof) = if let Some(project) = pending {
        // These are the roots reserved by this project's generated id.
        // External worktree or evidence paths are never removed on retry.
        let boundary = pin_directory(ports.filesystem, data)?;
        for (kind, use_default) in [
            ("worktrees", worktree.is_none()),
            ("evidence", evidence.is_none()),
        ] {
            let relative = Path::new(kind).join(&project.id);
            if use_default
                && boundary.stat(Path::new(kind))?.is_some()
                && let Some(identity) = boundary.stat(&relative)?
            {
                boundary.remove_tree_expect(&relative, &identity)?;
            }
        }
        boundary.close()?;
        (project, None)
    } else {
        let (project, proof) =
            wefton_projects::project_store::open_project_with_rollback(store, request)?;
        (project, Some(proof))
    };
    Ok((project, proof))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_project_windows(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    worktree: Option<&Path>,
    data: &Path,
    evidence: Option<&Path>,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
    pending: Option<ProjectRecord>,
) -> Result<(ProjectRecord, WorkerGitCopy, PathBuf), WeftonError> {
    if !wefton_projects::project_gate::leader_or_human(store, &request.actor, None, None) {
        return Err(project_open_leader_required(request.repo.as_deref(), data));
    }
    let mut verified = canonical_request_repo(request)?;
    // The row carries the verified folder from the start, so no update after the
    // write is needed; prepare gates it fully and rolls the row back on refusal.
    verified.verified_git_folder = pre_create_verified_git_folder(&verified);
    let (project, proof) =
        begin_project_copy(store, &verified, worktree, data, evidence, ports, pending)?;
    open_test_checkpoint("row");
    let mut created_dirs: Vec<CreatedDir> = Vec::new();
    let result = (|| {
        let mut worktree_root = PathBuf::new();
        if worktree.is_none() {
            let (path, created) =
                defaulted_directory(ports.filesystem, data, &project.id, "worktrees")?;
            created_dirs.extend(created);
            worktree_root = path;
        }
        let mut evidence_root = PathBuf::new();
        if evidence.is_none() {
            let (path, created) =
                defaulted_directory(ports.filesystem, data, &project.id, "evidence")?;
            created_dirs.extend(created);
            evidence_root = path;
        }
        open_test_checkpoint("directories");
        let owner = Path::new(ports.owner_agent_id);
        if worktree.is_none()
            && (owner.components().count() != 1
                || !matches!(
                    owner.components().next(),
                    Some(std::path::Component::Normal(_))
                ))
        {
            return Err(failure(wefton_cli::ui_text::pick(
                "owner agent is not a path component",
                "擁有者代理名稱不是有效路徑元件",
            )));
        }
        let default_worktree = worktree_root.join(owner);
        let worktree = worktree.unwrap_or(&default_worktree);
        let evidence = evidence.unwrap_or(&evidence_root);
        let prepared = windows_prepare(&verified, worktree, data, env)?;
        open_test_checkpoint("prepared");
        let (project, copy) = finish(
            project.clone(),
            &prepared,
            worktree,
            evidence,
            env,
            ports,
            &request.actor,
        )?;
        open_test_checkpoint("copy");
        Ok((project, copy, evidence.to_path_buf()))
    })();
    match result {
        Ok(result) => Ok(result),
        Err(error) => match proof {
            Some(proof) => Err(rollback_open(
                store,
                proof,
                error,
                ports.filesystem,
                data,
                &created_dirs,
            )),
            None => Err(error),
        },
    }
}

pub(crate) fn add_required_checks(
    policy: &mut wefton_foundation::core_error::JsonValue,
    path: &Path,
) -> Result<(), WeftonError> {
    let bytes = read_bounded_document(path, 1024 * 1024)?;
    let definitions =
        wefton_storage::st_state_files::parse_json_text(&String::from_utf8_lossy(&bytes))?;
    wefton_review::verify_checks::apply_required_checks(
        policy,
        &definitions,
        &super::check_detect::check_allowed_executables(),
    )
}

fn field<'a>(object: &'a serde_json::Value, key: &str) -> Result<&'a str, WeftonError> {
    object
        .get(key)
        .and_then(|value| value.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failure("sandbox Git identity missing"))
}

type EvidenceIo = dyn Fn(&Path, &mut std::fs::File, &[u8]) -> std::io::Result<()>;

fn write_and_sync(_: &Path, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    file.write_all(bytes).and_then(|()| file.sync_all())
}

struct EvidenceSink<'a> {
    dir: &'a Path,
    io: &'a EvidenceIo,
}

fn write_evidence(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    sink: &EvidenceSink<'_>,
    name: &str,
    value: serde_json::Value,
) -> Result<EntryIdentity, WeftonError> {
    let bytes = serde_json::to_vec(&value).map_err(|_| failure("evidence serialization failed"))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let path = sink.dir.join(name);
    // Written in a folder of its own beside its place, and named only when whole and synced.
    let folder = sink
        .dir
        .join(format!(".wefton-{}-{name}.tmp", std::process::id()));
    std::fs::create_dir(&folder).map_err(|_| failure("evidence write failed"))?;
    let beside = folder.join(name);
    let written = options.open(&beside).and_then(|mut file| {
        (sink.io)(&beside, &mut file, &bytes)?;
        drop(file);
        std::fs::hard_link(&beside, &path)
    });
    let cleanup: Vec<String> = std::fs::remove_file(&beside)
        .and_then(|()| std::fs::remove_dir(&folder))
        .err()
        .map(|error| format!("evidence cleanup failed: {error}"))
        .into_iter()
        .collect();
    if written.is_err() {
        let _ = std::fs::remove_dir(&folder);
        return Err(with_cleanup(failure("evidence write failed"), cleanup));
    }
    pin_directory(filesystem, sink.dir)
        .and_then(|boundary| {
            boundary
                .stat(Path::new(name))?
                .ok_or_else(|| failure("evidence identity unavailable"))
        })
        .map_err(|error| {
            with_cleanup(
                error,
                vec![format!(
                    "evidence file {name} left behind: identity unavailable"
                )],
            )
        })
}

fn utf8(path: &Path) -> Result<String, WeftonError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| failure("path is not UTF-8"))
}

use wefton_isolation::iso_init::git_identity;

pub struct CopyPorts<'a> {
    pub allocator: &'a wefton_projects::worktree_alloc::WorktreeAlloc,
    pub filesystem: &'a dyn wefton_state_ports::filesystem::FilesystemPort,
    pub effect: &'a dyn wefton_feature_ports::intake::EffectAuthorization,
    pub owner_agent_id: &'a str,
}

struct Prepared {
    /// The approved write root this open added, taken back if it fails.
    added_root: Option<PathBuf>,
    repo: PathBuf,
    source: WorkerSourceIdentity,
    roots: Vec<String>,
    identity: String,
    /// The repository's verified git folder, stored in the row with it.
    verified: wefton_foundation::git_repo::VerifiedGitFolder,
}

/// The verified folder must be what git itself names: anything else means the
/// repository changed while opening, and the open is refused, never stored.
fn check_git_names_verified(
    repo: &Path,
    git_common: &Path,
    verified: &wefton_foundation::git_repo::VerifiedGitFolder,
) -> Result<(), WeftonError> {
    if git_common != verified.path() {
        return Err(refuse_open(
            format!(
                "cannot open {}: its git folder changed while opening (git names {}); run the command again",
                repo.display(),
                git_common.display()
            ),
            format!(
                "無法開啟 {}：它的 git 目錄在開啟過程中改變（git 指向 {}）；請重新執行指令",
                repo.display(),
                git_common.display()
            ),
        ));
    }
    Ok(())
}

fn with_validated_source<T>(
    source: &WorkerSourceIdentity,
    widen: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<(T, String), WeftonError> {
    let identity = git_identity(
        utf8(&source.toplevel)?.as_str(),
        utf8(&source.common_dir)?.as_str(),
        &source.head,
        &source.branch,
    );
    let result = widen()?;
    Ok((result, identity))
}

fn no_commit_yet(repo: &Path) -> WeftonError {
    let en = "has no commit yet; run `git add -A && git commit -m first` or, for an empty repository, `git commit --allow-empty -m first`, then run the command again";
    let zh = "還沒有任何 commit；請執行 `git add -A && git commit -m first`，若儲存庫是空的則執行 `git commit --allow-empty -m first`，再重新執行指令";
    let mut refused = not_git_repository(repo);
    refused.message = format!("{}: {}", repo.display(), wefton_cli::ui_text::pick(en, zh));
    refused.details.insert(
        "reason".into(),
        wefton_foundation::core_error::JsonValue::String("project_open_no_commit".into()),
    );
    refused
}

fn detached_head() -> WeftonError {
    repository_unavailable(
        "HEAD is not on a branch; run `git switch <branch>` or pass `--main-branch <name>`, then run the command again",
        "HEAD 不在任何分支上；請執行 `git switch <branch>` 或加上 `--main-branch <name>`，再重新執行指令",
    )
}

// gitrepo-reviewed: derive_worker_source
fn derive_worker_source(
    repo: &Path,
    main_ref: Option<&str>,
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<WorkerSourceIdentity, WeftonError> {
    let clean = git_env(env);
    let person = wefton_foundation::git_repo::GitRepo::person_argument(repo);
    let live = |args: &[&str]| -> Result<String, WeftonError> {
        let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let output = run_git(repo, &argv, &clean, None, &person)
            .map_err(|error| open_git_failure(error, "repository unavailable"))?;
        String::from_utf8(output).map_err(|_| failure("repository unavailable"))
    };
    let toplevel = PathBuf::from(
        live(&["rev-parse", "--show-toplevel"])?
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    )
    .canonicalize()
    .map_err(|_| failure("repository unavailable"))?;
    if toplevel != repo {
        return Err(failure("repository or worktree outside approved roots"));
    }
    let common = PathBuf::from(
        live(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    )
    .canonicalize()
    .map_err(|_| failure("repository unavailable"))?;
    let (head, branch) = match main_ref {
        Some(main_ref) => {
            let main_ref = wefton_feature_ports::main_ref::normalize_main_ref(main_ref)?;
            let head = live(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{main_ref}^{{commit}}"),
            ])?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
            let branch = wefton_feature_ports::main_ref::short_branch_name(&main_ref).to_owned();
            (head, branch)
        }
        None => {
            let head = live(&["rev-parse", "HEAD"])?
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            let branch = live(&["rev-parse", "--abbrev-ref", "HEAD"])?
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            if branch.is_empty() || branch == "HEAD" {
                return Err(detached_head());
            }
            (head, branch)
        }
    };
    Ok(WorkerSourceIdentity {
        toplevel,
        common_dir: common,
        head,
        branch,
    })
}

fn add_approved_root(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    repo: &Path,
) -> Result<Vec<String>, WeftonError> {
    let repo_text = utf8(repo)?;
    edit_approved_roots(filesystem, data, |write| {
        if !write.iter().any(|v| v.as_str() == Some(repo_text.as_str())) {
            write.push(serde_json::Value::String(repo_text.clone()));
        }
    })
}

/// Ensure `path` stands within the approved write roots for a
/// project move, widening by exactly this path when the actor is the
/// top authority (never its parent), like a first open. Returns the
/// roots and the added root, if any, so the caller takes it back when
/// a later check refuses.
pub(crate) fn widen_approved_root_for_move(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    actor: &str,
    path: &Path,
) -> Result<(Vec<String>, Option<PathBuf>), WeftonError> {
    let roots = read_json(&data.join("sandbox/approved-roots.json"))?;
    let write: Vec<String> = roots
        .get("write")
        .and_then(|value| value.as_array())
        .ok_or_else(|| failure("approved write roots missing"))?
        .iter()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect();
    if write.iter().any(|root| path.starts_with(root)) {
        return Ok((write, None));
    }
    if crate::red_list_command::authorize_leader(data, Some(actor.to_owned()), None, false).is_err()
    {
        return Err(failure("repository outside approved roots"));
    }
    let roots = add_approved_root(filesystem, data, path)?;
    Ok((roots, Some(path.to_path_buf())))
}

/// Take back a root [`widen_approved_root_for_move`] added, so a
/// refused move widens nothing. Best effort, like the open path.
pub(crate) fn forget_moved_root(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    added: Option<&Path>,
) {
    if let Some(repo) = added {
        let _ = edit_approved_roots(filesystem, data, |write| {
            write.retain(|value| value.as_str() != repo.to_str());
        });
    }
}

/// Takes back the root this open added, so a refused open widens nothing.
fn forget_added_root(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    added: Option<&Path>,
    error: WeftonError,
) -> WeftonError {
    let Some(repo) = added else { return error };
    let removed = edit_approved_roots(filesystem, data, |write| {
        write.retain(|v| v.as_str() != repo.to_str());
    });
    match removed {
        Ok(_) => error,
        Err(cleanup) => with_cleanup(
            error,
            vec![format!("approved root cleanup failed: {}", cleanup.message)],
        ),
    }
}

/// Applies `edit` to the approved write roots and replaces the record when it
/// changed; returns the roots as they are then.
fn edit_approved_roots(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    edit: impl FnOnce(&mut Vec<serde_json::Value>),
) -> Result<Vec<String>, WeftonError> {
    let boundary = pin_directory(filesystem, &data.join("sandbox"))?;
    let name = Path::new("approved-roots.json");
    let identity = boundary
        .stat(name)?
        .ok_or_else(|| failure("approved write roots missing"))?;
    let bytes = boundary.read_bounded(name, 64 * 1024)?;
    let mut document: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| failure("sandbox evidence malformed"))?;
    let write = document
        .get_mut("write")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| failure("approved write roots missing"))?;
    let before = write.clone();
    edit(write);
    let changed = *write != before;
    let roots = write
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    if !changed {
        boundary.close()?;
        return Ok(roots);
    }
    let new_bytes = serde_json::to_vec(&document)
        .map_err(|_| failure("approved roots serialization failed"))?;
    let mut destination = boundary.acquire_owned(name, &identity, "approved-roots")?;
    let stage_name = format!(".approved-roots.{}.tmp", std::process::id());
    let stage = Path::new(&stage_name);
    if let Some(stage_identity) = boundary.stat(stage)? {
        boundary
            .acquire_owned(stage, &stage_identity, "approved-roots")?
            .remove()?;
    }
    let mut staged = boundary.create_file(stage, &new_bytes, 0o600)?;
    if let Err(error) = staged.rename(&mut *destination) {
        let _ = staged.remove();
        return Err(error);
    }
    boundary.close()?;
    Ok(roots)
}

// gitrepo-reviewed: prepare
fn prepare(
    request: &OpenProjectRequest,
    worktree: &Path,
    data: &Path,
    env: &wefton_contracts::child_env::ChildEnvironment,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<Prepared, WeftonError> {
    let principal = wefton_policy_rules::rbac::parse_principal(&request.actor);
    if matches!(principal, wefton_policy_rules::rbac::Principal::Invalid) {
        return Err(failure(
            "project open requires a valid actor (human:<name> or agent:<id>)",
        ));
    }
    let repo = PathBuf::from(
        request
            .repo
            .as_ref()
            .ok_or_else(|| failure("project repository required"))?,
    );
    let repo = repo
        .canonicalize()
        .map_err(|_| failure("repository unavailable"))?;
    let person = wefton_foundation::git_repo::GitRepo::person_argument(&repo);
    let git_value = |args: &[&str]| -> Result<String, WeftonError> {
        let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let output = run_git_output(&repo, &argv, env, None, &person)
            .map_err(|error| open_git_failure(error, "git repository lookup failed"))?;
        if output.exit_code != 0 {
            return Err(not_git_repository(&repo));
        }
        String::from_utf8(output.stdout)
            .map(|value| value.trim_end_matches(['\r', '\n']).to_owned())
            .map_err(|_| failure("git metadata is not UTF-8"))
    };
    let top = PathBuf::from(git_value(&["rev-parse", "--show-toplevel"])?)
        .canonicalize()
        .map_err(|_| failure("repository unavailable"))?;
    let common = PathBuf::from(git_value(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
    ])?)
    .canonicalize()
    .map_err(|_| failure("git metadata unavailable"))?;
    let (head, branch) = match request.main_ref.as_deref() {
        Some(main_ref) => {
            let main_ref = wefton_feature_ports::main_ref::normalize_main_ref(main_ref)?;
            let head = git_value(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{main_ref}^{{commit}}"),
            ])
            .map_err(|refused| match refused.details.get("reason") {
                Some(wefton_foundation::core_error::JsonValue::String(reason))
                    if reason == "project_open_not_git_repository" =>
                {
                    crate::project_main::open_branch_missing(&repo, &main_ref)
                }
                _ => refused,
            })?;
            let branch = wefton_feature_ports::main_ref::short_branch_name(&main_ref).to_owned();
            (head, branch)
        }
        None => {
            let head = git_value(&["rev-parse", "HEAD"]).map_err(|refused| {
                // Inside a repository (the lookups above passed), a missing HEAD means no commit.
                match refused.details.get("reason") {
                    Some(wefton_foundation::core_error::JsonValue::String(reason))
                        if reason == "project_open_not_git_repository" =>
                    {
                        no_commit_yet(&repo)
                    }
                    _ => refused,
                }
            })?;
            let branch = git_value(&["rev-parse", "--abbrev-ref", "HEAD"])?;
            if branch == "HEAD" {
                return Err(detached_head());
            }
            (head, branch)
        }
    };
    let top_text = top
        .to_str()
        .ok_or_else(|| failure("repository path is not UTF-8"))?;
    let common_text = common
        .to_str()
        .ok_or_else(|| failure("git metadata path is not UTF-8"))?;
    let identity = git_identity(top_text, common_text, &head, &branch);
    let expected = WorkerSourceIdentity {
        toplevel: top,
        common_dir: common,
        head,
        branch,
    };
    let roots = read_json(&data.join("sandbox/approved-roots.json"))?;
    let roots: Vec<String> = roots
        .get("write")
        .and_then(|v| v.as_array())
        .ok_or_else(|| failure("approved write roots missing"))?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let parent = worktree
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| failure("worktree parent unavailable"))?;
    let within = |path: &Path| roots.iter().any(|root| path.starts_with(root));
    // The setup-time toplevel (when recorded) decides whether this open
    // targets the setup repository or a different one. Identity and
    // source evidence always come live from --repo itself, so a moved
    // HEAD on the setup repository is fine; a different repository
    // takes the top-authority widening path below. Setup outside a Git
    // repository may likewise approve a different repository.
    let setup_metadata = read_json(&data.join("sandbox/git-metadata.json")).ok();
    let setup_toplevel = setup_metadata
        .as_ref()
        .and_then(|meta| {
            meta.get("toplevel")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
        })
        .and_then(|path| path.canonicalize().ok());
    let setup_repo = setup_toplevel.as_deref().map_or_else(
        || {
            if setup_metadata.as_ref().and_then(|meta| meta.get("git"))
                == Some(&serde_json::Value::Bool(false))
            {
                within(&repo)
            } else {
                true
            }
        },
        |top| top == repo.as_path(),
    );
    if setup_repo {
        if !within(&repo)
            || !within(&parent)
            || repo != expected.toplevel
            || !worktree.is_absolute()
        {
            return Err(failure("repository or worktree outside approved roots"));
        }
        // The row's verified folder, followed once here: a linked worktree whose
        // common folder stands in a red folder or outside the roots is refused with
        // the sentence that names it, before any git runs there for the copy.
        let verified = verify_open_git_folder(&repo, data, &within)?;
        check_git_names_verified(&repo, &expected.common_dir, &verified)?;
        validate_worker_source(&repo, &expected, env, &person).map_err(|error| {
            let fallback = error.message.clone();
            open_git_failure(error, &fallback)
        })?;
        return Ok(Prepared {
            added_root: None,
            repo,
            source: expected,
            roots,
            identity,
            verified,
        });
    }
    // A different repository than the setup-time one: only the top
    // authority may widen the approved roots, and only by this exact
    // repository (never its parent). Derive the Git evidence from
    // --repo itself and validate it before persisting anything. Both
    // callers gate the whole open through `leader_or_human` first; this
    // asks the same question from the data dir, so a future caller that
    // skips the gate still cannot widen.
    if crate::red_list_command::authorize_leader(data, Some(request.actor.clone()), None, false)
        .is_err()
    {
        return Err(failure("repository or worktree outside approved roots"));
    }
    if !within(&parent) || !worktree.is_absolute() {
        return Err(failure("repository or worktree outside approved roots"));
    }
    let source = derive_worker_source(&repo, request.main_ref.as_deref(), env)?;
    validate_worker_source(&repo, &source, env, &person).map_err(|error| {
        let fallback = error.message.clone();
        open_git_failure(error, &fallback)
    })?;
    let added_root = (!within(&repo)).then(|| repo.clone());
    let (roots, live_identity) = with_validated_source(&source, || {
        Ok(match &added_root {
            Some(added) => add_approved_root(filesystem, data, added)?,
            None => roots,
        })
    })?;
    // Widening covers the worktree, never the common folder of a linked worktree:
    // when it stands in a red folder or outside the roots the open is refused with
    // the sentence that names it. Open the main repository first to widen to it.
    // The added root is taken back with the refusal: a refused open widens nothing.
    let widened = |path: &Path| roots.iter().any(|root| path.starts_with(root));
    let verified = match verify_open_git_folder(&repo, data, &widened) {
        Ok(verified) => verified,
        Err(error) => {
            return Err(forget_added_root(
                filesystem,
                data,
                added_root.as_deref(),
                error,
            ));
        }
    };
    if let Err(error) = check_git_names_verified(&repo, &source.common_dir, &verified) {
        return Err(forget_added_root(
            filesystem,
            data,
            added_root.as_deref(),
            error,
        ));
    }
    Ok(Prepared {
        added_root,
        repo,
        source,
        roots,
        identity: live_identity,
        verified,
    })
}

fn destination(worktree: &Path, prepared: &Prepared) -> Result<PathBuf, WeftonError> {
    let (Some(parent), Some(leaf)) = (worktree.parent(), worktree.file_name()) else {
        return Err(failure("worker Git copy request invalid"));
    };
    if prepared.roots.is_empty() || !worktree.is_absolute() {
        return Err(failure("worker Git copy request invalid"));
    }
    let parent = parent
        .canonicalize()
        .map_err(|_| failure("worker Git copy refused: parent missing"))?;
    let dest = parent.join(leaf);
    let within = |path: &Path| prepared.roots.iter().any(|root| path.starts_with(root));
    if std::fs::symlink_metadata(&dest).is_ok()
        || !within(&prepared.repo)
        || !within(&dest)
        || dest.starts_with(&prepared.repo)
        || prepared.repo.starts_with(&dest)
    {
        return Err(failure(
            "worker Git copy refused: outside approved roots or destination exists",
        ));
    }
    Ok(dest)
}

fn git_env(
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> wefton_contracts::child_env::ChildEnvironment {
    let mut clean = env.clone();
    clean.retain(|key, _| !key.to_ascii_uppercase().starts_with("GIT_"));
    clean.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    clean.insert(
        "GIT_CONFIG_GLOBAL".into(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
    );
    clean
}

#[cfg(unix)]
fn tighten_git_copy_tree(root: &Path) -> Result<(), WeftonError> {
    use std::os::unix::fs::PermissionsExt;
    let denied = || failure("worker Git copy could not be secured");
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| denied())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = metadata.permissions().mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & !0o077))
                .map_err(|_| denied())?;
        }
        if metadata.is_dir() {
            let mut children = Vec::new();
            for entry in std::fs::read_dir(&path).map_err(|_| denied())? {
                children.push(entry.map_err(|_| denied())?.path());
            }
            stack.extend(children);
        }
    }
    Ok(())
}

fn name_branch(
    copy: &PrivateGitCopy,
    branch: &str,
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<(), WeftonError> {
    let clean = git_env(env);
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        run_git(&copy.worktree, &args, &clean, None, &fresh)
    };
    run(&["checkout", "-q", "-b", branch])?;
    let head = run(&["rev-parse", "HEAD"])?;
    let status = run(&["status", "--porcelain"])?;
    if String::from_utf8_lossy(&head).trim() != copy.head || !status.is_empty() {
        return Err(failure(
            "worker Git copy is not clean at the approved commit",
        ));
    }
    Ok(())
}

pub(super) fn pin_directory(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    directory: &Path,
) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
    let pinned = filesystem
        .checked_path(directory, false)?
        .identity()
        .ok_or_else(|| failure("copy parent identity unavailable"))?;
    filesystem.acquire(&AcquisitionRequest {
        registered_source: directory.into(),
        authorized_identity: pinned,
    })
}

fn remove_copy(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    copy: &Path,
    identity: &EntryIdentity,
) -> Result<(), WeftonError> {
    let (Some(parent), Some(leaf)) = (copy.parent(), copy.file_name()) else {
        return Err(failure("copy location unavailable"));
    };
    let boundary = pin_directory(filesystem, parent)?;
    let removed = wefton_process::tree_removal::retry_removal_while_held(
        wefton_process::tree_removal::CREATED_TREE_RELEASE_WAIT,
        &mut || boundary.remove_tree_expect(Path::new(leaf), identity),
    )?;
    if !removed {
        return Err(failure("copy was not present for cleanup"));
    }
    Ok(())
}

fn remove_evidence(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    directory: &Path,
    name: &str,
    identity: &EntryIdentity,
) -> Result<(), WeftonError> {
    pin_directory(filesystem, directory)?
        .acquire_owned(Path::new(name), identity, "evidence")?
        .remove()
}

fn with_cleanup(error: WeftonError, cleanup: Vec<String>) -> WeftonError {
    if cleanup.is_empty() {
        error
    } else {
        failure(&format!("{}; {}", error.message, cleanup.join("; ")))
    }
}

fn finish(
    project: ProjectRecord,
    prepared: &Prepared,
    worktree: &Path,
    evidence: &Path,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
    actor: &str,
) -> Result<(ProjectRecord, WorkerGitCopy), WeftonError> {
    let sink = EvidenceSink {
        dir: evidence,
        io: &write_and_sync,
    };
    finish_with(project, prepared, worktree, &sink, env, ports, actor)
}

// gitrepo-reviewed: finish_with
fn finish_with(
    project: ProjectRecord,
    prepared: &Prepared,
    worktree: &Path,
    sink: &EvidenceSink<'_>,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
    actor: &str,
) -> Result<(ProjectRecord, WorkerGitCopy), WeftonError> {
    let dest = destination(worktree, prepared)?;
    let branch = branch_name_for(None, &project.id)?;
    let scope = wefton_feature_ports::intake::EffectScope {
        project_id: Some(project.id.clone()),
        task_id: None,
        workspace_root: Some(dest.clone()),
        workspace_identity: None,
        resource: Some("worker_git_copy".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    };
    let operation = "projects.worker_git_copy";
    let authorization = ports.effect.authorize_effect(actor, operation, &scope)?;
    let mut made: Option<(WorkerGitCopy, EntryIdentity)> = None;
    let mut effect = || -> Result<(), WeftonError> {
        let person = wefton_foundation::git_repo::GitRepo::person_argument(&prepared.repo);
        let created = create_private_git_copy(
            &prepared.repo,
            &dest,
            &prepared.source,
            env,
            ports.filesystem,
            &person,
        )?;
        let identity = created.ownership.identity();
        let built = (|| -> Result<WorkerGitCopy, WeftonError> {
            name_branch(&created, &branch, env)?;
            #[cfg(unix)]
            tighten_git_copy_tree(&created.worktree)?;
            let worktree_text = utf8(&created.worktree)?;
            Ok(WorkerGitCopy {
                created: true,
                path: worktree_text.clone(),
                branch: Some(branch.clone()),
                authority: wefton_contracts::platform_policy_records::GitMetadataAuthority {
                    authority_ref: format!(
                        "{}:{}:{}",
                        project.id, ports.owner_agent_id, created.head
                    ),
                    owner_agent_id: ports.owner_agent_id.into(),
                    own_branch_ref: format!("refs/heads/{branch}"),
                    expected_head: created.head.clone(),
                    source_repository_identity: utf8(&prepared.source.common_dir)?,
                    copy_worktree_identity: worktree_text,
                    copy_metadata_identity: utf8(&created.git_dir)?,
                },
            })
        })();
        match built {
            Ok(copy) => {
                if let Err(error) = wefton_projects::worktree_alloc::register_private_git_copy(
                    ports.allocator,
                    &utf8(&prepared.repo)?,
                    &project.id,
                    &copy,
                    created.ownership,
                    Some(prepared.verified.clone()),
                ) {
                    let cleanup = remove_copy(ports.filesystem, &created.worktree, &identity)
                        .err()
                        .map(|e| vec![format!("copy cleanup failed: {}", e.message)])
                        .unwrap_or_default();
                    return Err(with_cleanup(error, cleanup));
                }
                made = Some((copy, identity));
                Ok(())
            }
            Err(error) => {
                let cleanup = match remove_copy(ports.filesystem, &created.worktree, &identity) {
                    Ok(()) => Vec::new(),
                    Err(cleanup) => vec![format!("copy cleanup failed: {}", cleanup.message)],
                };
                Err(with_cleanup(error, cleanup))
            }
        }
    };
    let ran = ports
        .effect
        .with_effect(&authorization, actor, operation, &scope, &mut effect);
    let Some((copy, _identity)) = made else {
        return ran.and(Err(failure("worker Git copy was not created")));
    };
    let discard = |error: WeftonError, written: &[(&str, EntryIdentity)]| {
        let mut failures = Vec::new();
        for (done, identity) in written {
            if let Err(cleanup) = remove_evidence(ports.filesystem, sink.dir, done, identity) {
                failures.push(format!("evidence cleanup failed: {}", cleanup.message));
            }
        }
        if let Err(cleanup) =
            wefton_projects::worktree_alloc::undo_private_git_copy(ports.allocator, &copy)
        {
            failures.push(format!("copy cleanup failed: {}", cleanup.message));
        }
        with_cleanup(error, failures)
    };
    if let Err(error) = ran {
        return Err(discard(error, &[]));
    }
    open_test_checkpoint("git_copy");
    let authority = &copy.authority;
    let records = [
        (
            "project",
            serde_json::json!({"id": project.id, "name": project.name, "repo": project.repo}),
        ),
        (
            "worker-worktree",
            serde_json::json!({
                "path": copy.path, "branch": copy.branch, "head": authority.expected_head,
                "git_dir": authority.copy_metadata_identity,
                "source_common_dir": authority.source_repository_identity,
                "identity_sha256": prepared.identity, "owner_agent_id": authority.owner_agent_id,
                "authority_ref": authority.authority_ref,
            }),
        ),
    ];
    let mut written: Vec<(&str, EntryIdentity)> = Vec::new();
    for (name, value) in records {
        match write_evidence(ports.filesystem, sink, name, value) {
            Ok(identity) => {
                written.push((name, identity));
                open_test_checkpoint(name);
            }
            Err(error) => return Err(discard(error, &written)),
        }
    }
    Ok((project, copy))
}

pub(crate) struct FsPathProbe {
    pub(crate) filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
}

impl wefton_projects::worktree_share::HostPathProbe for FsPathProbe {
    fn real_path(&self, path: &str) -> Result<Option<String>, WeftonError> {
        self.filesystem
            .probe_path(Path::new(path))?
            .map(|(resolved, _)| {
                resolved
                    .into_os_string()
                    .into_string()
                    .map_err(|_| failure("path is not valid Unicode"))
            })
            .transpose()
    }

    fn is_directory(&self, path: &str) -> bool {
        self.filesystem
            .probe_path(Path::new(path))
            .is_ok_and(|entry| matches!(entry, Some((_, true))))
    }

    fn filesystem(&self) -> Option<&dyn wefton_state_ports::filesystem::FilesystemPort> {
        Some(self.filesystem.as_ref())
    }
}

pub fn open_project(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    worktree: &Path,
    data: &Path,
    evidence: &Path,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
) -> Result<(ProjectRecord, WorkerGitCopy), WeftonError> {
    if !wefton_projects::project_gate::leader_or_human(store, &request.actor, None, None) {
        return Err(project_open_leader_required(request.repo.as_deref(), data));
    }
    let prepared = prepare(request, worktree, data, env, ports.filesystem)?;
    // The record keeps the verified folder, not the person's spelling of it:
    // from here on only the record counts.
    let mut verified = request.clone();
    verified.repo = Some(prepared.repo.to_string_lossy().into_owned());
    verified.verified_git_folder = Some(prepared.verified.clone());
    let opened = wefton_projects::project_store::open_project_with_rollback(store, &verified)
        .and_then(|(project, proof)| {
            finish(
                project,
                &prepared,
                worktree,
                evidence,
                env,
                ports,
                &request.actor,
            )
            .map_err(|error| {
                match wefton_projects::project_store::rollback_open_project(store, proof) {
                    Ok(()) => error,
                    Err(rollback) => failure(&format!(
                        "{}; project rollback failed: {}",
                        error.message, rollback.message
                    )),
                }
            })
        });
    opened.map_err(|error| {
        forget_added_root(
            ports.filesystem,
            data,
            prepared.added_root.as_deref(),
            error,
        )
    })
}

pub(crate) fn open_project_defaulted(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    worktree: Option<&Path>,
    data: &Path,
    evidence: Option<&Path>,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
) -> Result<(ProjectRecord, WorkerGitCopy, PathBuf), WeftonError> {
    open_project_defaulted_from(store, request, worktree, data, evidence, env, ports, None)
}

pub(crate) fn resume_project_defaulted(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    data: &Path,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
    project: ProjectRecord,
) -> Result<(ProjectRecord, WorkerGitCopy, PathBuf), WeftonError> {
    open_project_defaulted_from(store, request, None, data, None, env, ports, Some(project))
}

pub(crate) fn open_test_checkpoint(phase: &str) {
    #[cfg(debug_assertions)]
    if std::env::var("WEFTON_TEST_PROJECT_OPEN_INTERRUPT").as_deref() == Ok(phase) {
        // Like a closed terminal here: destructors and rollback do not run.
        std::process::exit(99);
    }
    let _ = phase;
}

#[allow(clippy::too_many_arguments)]
fn open_project_defaulted_from(
    store: &ProjectStore,
    request: &OpenProjectRequest,
    worktree: Option<&Path>,
    data: &Path,
    evidence: Option<&Path>,
    env: &wefton_contracts::child_env::ChildEnvironment,
    ports: &CopyPorts<'_>,
    pending: Option<ProjectRecord>,
) -> Result<(ProjectRecord, WorkerGitCopy, PathBuf), WeftonError> {
    if !wefton_projects::project_gate::leader_or_human(store, &request.actor, None, None) {
        return Err(project_open_leader_required(request.repo.as_deref(), data));
    }
    let mut verified = canonical_request_repo(request)?;
    // The row carries the verified folder from the start, so no update after the
    // write is needed; prepare gates it fully and rolls the row back on refusal.
    verified.verified_git_folder = pre_create_verified_git_folder(&verified);
    let (project, proof) =
        begin_project_copy(store, &verified, worktree, data, evidence, ports, pending)?;
    open_test_checkpoint("row");
    let mut created_dirs: Vec<CreatedDir> = Vec::new();
    let mut added_root: Option<PathBuf> = None;
    let result = (|| {
        let mut worktree_root = PathBuf::new();
        if worktree.is_none() {
            let (path, created) =
                defaulted_directory(ports.filesystem, data, &project.id, "worktrees")?;
            created_dirs.extend(created);
            worktree_root = path;
        }
        let mut evidence_root = PathBuf::new();
        if evidence.is_none() {
            let (path, created) =
                defaulted_directory(ports.filesystem, data, &project.id, "evidence")?;
            created_dirs.extend(created);
            evidence_root = path;
        }
        open_test_checkpoint("directories");
        let owner = Path::new(ports.owner_agent_id);
        if worktree.is_none()
            && (owner.components().count() != 1
                || !matches!(
                    owner.components().next(),
                    Some(std::path::Component::Normal(_))
                ))
        {
            return Err(failure(wefton_cli::ui_text::pick(
                "owner agent is not a path component",
                "擁有者代理名稱不是有效路徑元件",
            )));
        }
        let default_worktree = worktree_root.join(owner);
        let worktree = worktree.unwrap_or(&default_worktree);
        let evidence = evidence.unwrap_or(&evidence_root);
        let prepared = prepare(&verified, worktree, data, env, ports.filesystem)?;
        added_root.clone_from(&prepared.added_root);
        open_test_checkpoint("prepared");
        let (project, copy) = finish(
            project.clone(),
            &prepared,
            worktree,
            evidence,
            env,
            ports,
            &request.actor,
        )?;
        open_test_checkpoint("copy");
        Ok((project, copy, evidence.to_path_buf()))
    })();
    match result {
        Ok(result) => Ok(result),
        Err(error) => {
            let error = forget_added_root(ports.filesystem, data, added_root.as_deref(), error);
            match proof {
                Some(proof) => Err(rollback_open(
                    store,
                    proof,
                    error,
                    ports.filesystem,
                    data,
                    &created_dirs,
                )),
                None => Err(error),
            }
        }
    }
}

#[cfg(test)]
#[path = "n01_project_tests.rs"]
mod tests;

/// The review mode the person's setup answer chose, if any, goes to the project.
pub(crate) fn take_setup_review(
    store: &ProjectStore,
    data: &Path,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    match saved_review_mode(data) {
        Some(mode) => {
            wefton_projects::project_store::apply_setup_review(store, actor, project_id, &mode)
        }
        None => Ok(()),
    }
}

/// `answers.reviewMode` of the data folder's setup record.
pub(crate) fn saved_review_mode(data: &Path) -> Option<String> {
    saved_setup_answers(data)?["reviewMode"]
        .as_str()
        .map(str::to_owned)
}

/// `answers.allowApiKeyModels` of the data folder's setup record.
pub(crate) fn saved_allow_api_key_models(data: &Path) -> Option<bool> {
    match saved_setup_answers(data)?["allowApiKeyModels"].as_str()? {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Bounded read of `context.json`'s `answers` object.
pub(crate) fn saved_setup_answers(data: &Path) -> Option<serde_json::Value> {
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(
        &data.join("context.json"),
        wefton_contracts::setup_context::MAX_BYTES as u64,
    )
    .ok()?;
    wefton_contracts::setup_context::decode(&bytes)?
        .get("answers")
        .cloned()
}
