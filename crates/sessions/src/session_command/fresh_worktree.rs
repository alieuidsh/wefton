use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use wefton_contracts::{child_env::ChildEnvironment, proto_vocab::ContextPolicy};
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::filesystem::FilesystemPort;

use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

const MOVE_PLANS: &str = "fresh-moves";
const FRESH_BRANCH_PREFIX: &str = "wefton/fresh";
const NAME_ATTEMPTS: usize = 100;
const SHORT_LEN: usize = 12;
const AUDIT_ACTION: &str = "worktree.reset";
/// The marker inside a moved-aside folder's name:
/// `<tree>.fresh-moved.<date>.<task>`. Removal flows only address worktrees
/// named by an agent record, and the orphan scan keeps and reports what no
/// seat owns, so a moved folder stands until a snapshot-gated removal takes
/// it (not implemented yet).
const MOVED_MARK: &str = ".fresh-moved.";
/// The task part of a moved name is capped so the whole name stays far below
/// the file system's name limit even for very long branch names.
const MOVED_TASK_LEN: usize = 64;
/// Moved candidates named in a refusal at most; the count always covers all.
const CANDIDATES_NAMED_MOST: usize = 8;

pub struct FreshResetInputs<'a> {
    pub agents: &'a dyn AgentService,
    pub projects: &'a dyn ProjectService,
    pub git: &'a dyn GitRunPort,
    pub env: &'a ChildEnvironment,
    pub filesystem: &'a dyn FilesystemPort,
    pub project_store: &'a dyn StorePort,
    pub audit: &'a dyn AuditPort,
    pub held: &'a wefton_foundation::redact::HeldValueRegistry,
    pub fence: &'a dyn Fn() -> Result<(), WeftonError>,
    pub reopen_command: Option<&'a str>,
    /// Now, for the moved folder's date stamp. The caller owns the clock.
    pub now: SystemTime,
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
    /// Where the old tree stands now. Only skipped turns have no move.
    pub moved_to: Option<String>,
    /// The command that shows the moved tree's state. `None` with no move.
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

pub fn count_changed(output: &[u8]) -> usize {
    let mut parts = output.split(|b| *b == 0).filter(|part| !part.is_empty());
    let mut count = 0;
    while let Some(entry) = parts.next() {
        count += 1;
        // A rename or copy carries its original path as a second NUL field
        // (`R  new\0old\0`); it belongs to the same entry.
        if matches!(entry.first(), Some(b'R' | b'C')) {
            parts.next();
        }
    }
    count
}

pub fn sanitize_ref_component(value: &str) -> String {
    let mut kept = String::new();
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/') {
            kept.push(c);
        } else if !kept.ends_with('-') {
            kept.push('-');
        }
    }
    while kept.contains("//") {
        kept = kept.replace("//", "/");
    }
    kept.trim_matches(|c| c == '/' || c == '.').to_owned()
}

/// A branch label flattened into one file name: letters, digits, dots,
/// dashes and underscores survive, everything else (including `/`) becomes
/// `-`, and the whole is capped. Never empty.
pub fn sanitize_filename(value: &str) -> String {
    let mut kept = String::new();
    for c in value.chars().take(MOVED_TASK_LEN + 16) {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            kept.push(c);
        } else if !kept.ends_with('-') {
            kept.push('-');
        }
    }
    let trimmed = kept.trim_matches(|c| c == '.' || c == '-').to_owned();
    let mut capped: String = trimmed.chars().take(MOVED_TASK_LEN).collect();
    capped = capped.trim_matches(|c| c == '.' || c == '-').to_owned();
    if capped.is_empty() {
        capped.push_str("moved");
    }
    capped
}

/// The UTC date and time for a moved name: `YYYYMMDD-HHMMSS`. A clock before
/// the epoch reads as the epoch; the attempt suffix keeps names unique.
fn utc_stamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Days to civil (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// The moved-aside name for this turn: the tree's own name, the marker, the
/// UTC date and the old branch (the task the work belongs to). `attempt`
/// disambiguates a repeated turn within the same second. A sibling of the
/// tree, so the move is one rename on the same disk.
fn moved_name(tree: &Path, stamp: &str, label: &str, attempt: usize) -> PathBuf {
    let base = tree
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut name = format!("{base}{MOVED_MARK}{stamp}.{}", sanitize_filename(label));
    if attempt > 0 {
        name.push_str(&format!("-{attempt}"));
    }
    tree.parent()
        .map(|dir| dir.join(name))
        .unwrap_or_else(|| PathBuf::from(format!("{stamp}-{}", sanitize_filename(label))))
}

/// True when the path resolves to anything. Any failure reads as missing:
/// the git step after it reports the real problem.
fn exists(filesystem: &dyn FilesystemPort, path: &Path) -> bool {
    filesystem.real_path(path).is_ok()
}

/// The command the answer names beside the moved folder: it shows the moved
/// tree's state. The path is shell-quoted; fresh never runs on Windows, so
/// POSIX quoting is the pasteable form.
fn show_command_for(moved: &str) -> String {
    format!(
        "git -C {} status --short",
        wefton_foundation::next_command::quote_posix(moved, false)
    )
}

/// The command that re-links a half-moved folder at its moved path, for the
/// refusal that names it.
fn repair_command_for(repo: &str, moved: &str) -> String {
    format!(
        "git -C {} worktree repair {}",
        wefton_foundation::next_command::quote_posix(repo, false),
        wefton_foundation::next_command::quote_posix(moved, false)
    )
}

fn outside_line(value: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_contracts::outside_text::OutsideText::new(value).plain_for_person(
        &held,
        wefton_contracts::outside_text::PersonStyle::OneLine,
        200,
    )
}

/// The move is impossible (busy, locked, no free name): refuse in one
/// sentence, with nothing changed. `why` is git's first complaint line.
fn move_refusal(agent: &str, branch: &str, why: &str) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "Fresh worktree reset refused for agent '{}' on branch '{}': {}; nothing was changed / 為代理 '{}' 在分支 '{}' 上的全新工作樹重設已被拒絕：{}；未做任何變更",
            outside_line(agent),
            outside_line(branch),
            why,
            outside_line(agent),
            outside_line(branch),
            why,
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("fresh_reset_move_refused".to_owned()),
            ),
            (
                "branch".to_owned(),
                JsonValue::String(wefton_foundation::redact::scrub_secrets(branch, &held)),
            ),
        ]),
    }
}

/// The tree is gone and several moved folders stand beside it: refuse in one
/// sentence. The candidates (bounded) ride in the details.
fn ambiguity_refusal(
    agent: &str,
    tree: &str,
    parent: &str,
    candidates: &[String],
    total: usize,
) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "Fresh worktree reset refused for agent '{}': its worktree is missing and {total} moved folders stand beside it in '{}'; keep one and retry / 為代理 '{}' 的全新工作樹重設已被拒絕：其工作樹已遺失，旁邊有 {total} 個已移開的資料夾（見 '{}'）；請只留下一個後重試",
            outside_line(agent),
            outside_line(parent),
            outside_line(agent),
            outside_line(parent),
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("fresh_reset_move_ambiguous".to_owned()),
            ),
            (
                "tree".to_owned(),
                JsonValue::String(wefton_foundation::redact::scrub_secrets(tree, &held)),
            ),
            (
                "candidates".to_owned(),
                JsonValue::Array(
                    candidates
                        .iter()
                        .map(|name| JsonValue::String(name.clone()))
                        .collect(),
                ),
            ),
            (
                "candidateCount".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(total as u64)),
            ),
        ]),
    }
}

/// The move failed after renaming the folder (git renames first and updates
/// its records after): nothing is lost — the index, the staging, ignored
/// files and late writes all stand in the moved folder — but the old place
/// is empty. Name the folder, the command that shows it, and the repair.
fn half_moved_error(agent: &str, branch: &str, moved: &str, repo: &str, why: &str) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let repair = repair_command_for(repo, moved);
    WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "Fresh worktree reset for agent '{}' on branch '{}' could not move the worktree aside: {}; all work stands untouched in '{}' — run `{repair}` and retry the fresh turn / 為代理 '{}' 在分支 '{}' 上的全新工作樹重設無法移開工作樹：{}；所有工作原樣保留在 '{}'——請執行 `{repair}` 修復後重試全新工作樹",
            outside_line(agent),
            outside_line(branch),
            why,
            outside_line(moved),
            outside_line(agent),
            outside_line(branch),
            why,
            outside_line(moved),
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("fresh_reset_move_interrupted".to_owned()),
            ),
            (
                "branch".to_owned(),
                JsonValue::String(wefton_foundation::redact::scrub_secrets(branch, &held)),
            ),
            ("movedTo".to_owned(), JsonValue::String(moved.to_owned())),
            (
                "showCommand".to_owned(),
                JsonValue::String(show_command_for(moved)),
            ),
        ]),
    }
}

/// A later step failed after the move: the old work stands aside in `moved`
/// and the next fresh turn completes the reset. The cause keeps its code.
fn interrupted_after_move(mut error: WeftonError, moved: &str) -> WeftonError {
    error
        .message
        .push_str("; the old work stands untouched in '");
    error.message.push_str(moved);
    error
        .message
        .push_str("' — retry the fresh turn to complete it / 舊工作原樣保留在 '");
    error.message.push_str(moved);
    error.message.push_str("'——請重試全新工作樹以完成它");
    error
        .details
        .insert("movedTo".to_owned(), JsonValue::String(moved.to_owned()));
    error.details.insert(
        "showCommand".to_owned(),
        JsonValue::String(show_command_for(moved)),
    );
    error
}

fn integrity(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message,
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    }
}

fn git_failed(command: &str, stderr: &[u8]) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "git {command} failed: {}",
            String::from_utf8_lossy(stderr).trim()
        ),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("fresh_reset_git_failed".to_owned()),
        )]),
    }
}

/// Git's first complaint line, for a one-sentence refusal.
fn first_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .next()
        .unwrap_or("the move failed")
        .trim()
        .chars()
        .take(300)
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_control())
        .collect()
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

fn agent_worktree(record: &JsonValue, agent_id: &str) -> Result<Option<String>, WeftonError> {
    let JsonValue::Object(fields) = record else {
        return Err(integrity(
            "fresh_reset_agent_record_invalid",
            format!("agent '{agent_id}' record is not an object"),
        ));
    };
    match fields.get("worktree") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(path)) if path.is_empty() => Ok(None),
        Some(JsonValue::String(path)) => Ok(Some(path.clone())),
        Some(_) => Err(integrity(
            "fresh_reset_agent_record_invalid",
            format!("agent '{agent_id}' worktree is not a path"),
        )),
    }
}

/// Every registered worktree path of the repo, in list order. Rows that do
/// not parse are skipped: registration is decided by the rows that do.
fn worktree_paths(git: &Git, repo: &Path) -> Result<Vec<String>, WeftonError> {
    let list = git.run(repo, &["worktree", "list", "--porcelain"])?;
    if list.exit_code != 0 {
        return Err(git_failed("worktree list", &list.stderr));
    }
    Ok(text(&list.stdout)?
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

fn is_registered_worktree(
    git: &Git,
    filesystem: &dyn FilesystemPort,
    repo: &Path,
    tree: &str,
) -> Result<bool, WeftonError> {
    for path in worktree_paths(git, repo)? {
        let Ok(real) = filesystem.real_path(Path::new(&path)) else {
            continue;
        };
        if real.to_str() == Some(tree) {
            return Ok(true);
        }
    }
    Ok(false)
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

fn ref_exists(git: &Git, repo: &Path, name: &str) -> Result<Option<String>, WeftonError> {
    let out = git.run(repo, &["rev-parse", "--verify", "--quiet", name])?;
    if out.exit_code == 0 {
        return Ok(Some(text(&out.stdout)?));
    }
    if out.exit_code == 1 {
        return Ok(None);
    }
    Err(git_failed("rev-parse", &out.stderr))
}

fn valid_ref(git: &Git, repo: &Path, name: &str) -> Result<bool, WeftonError> {
    let out = git.run(repo, &["check-ref-format", name])?;
    if out.exit_code == 0 {
        return Ok(true);
    }
    if out.exit_code == 1 {
        return Ok(false);
    }
    Err(git_failed("check-ref-format", &out.stderr))
}

fn fresh_branch_name(
    git: &Git,
    repo: &Path,
    agent: &str,
    main_tip: &str,
    moved: &str,
) -> Result<String, WeftonError> {
    // The retained sibling distinguishes resets even on an unchanged main.
    let suffix = wefton_foundation::sha256_hex(moved.as_bytes());
    let short = main_tip
        .get(..SHORT_LEN.min(main_tip.len()))
        .unwrap_or(main_tip);
    let base = format!(
        "{FRESH_BRANCH_PREFIX}/{}-{short}",
        sanitize_ref_component(agent)
    );
    if !valid_ref(git, repo, &base)? {
        return Err(integrity(
            "fresh_reset_branch_invalid",
            format!("fresh branch base '{base}' is not a valid ref"),
        ));
    }
    for attempt in 0..NAME_ATTEMPTS {
        let name = if attempt == 0 {
            base.clone()
        } else {
            format!("{base}-{}-{attempt}", &suffix[..SHORT_LEN])
        };
        match ref_exists(git, repo, &name)? {
            Some(_) => continue,
            None => return Ok(name),
        }
    }
    Err(integrity(
        "fresh_reset_branch_invalid",
        "no free fresh branch name was found".into(),
    ))
}

/// Best-effort return of a half-moved folder: repair its linkage at the
/// moved path, move it back, and verify the old place is registered again.
/// True only when verified; never deletes anything.
fn move_back(
    git: &Git,
    filesystem: &dyn FilesystemPort,
    repo: &Path,
    tree: &str,
    candidate: &str,
) -> bool {
    if !exists(filesystem, Path::new(candidate)) {
        return false;
    }
    let _ = git.run(repo, &["worktree", "repair", candidate]);
    let _ = git.run(repo, &["worktree", "move", candidate, tree]);
    exists(filesystem, Path::new(tree))
        && is_registered_worktree(git, filesystem, repo, tree).unwrap_or(false)
}

fn git_directory(git: &Git, tree: &Path) -> Result<String, WeftonError> {
    let out = git.run(tree, &["rev-parse", "--absolute-git-dir"])?;
    if out.exit_code != 0 {
        return Err(git_failed("rev-parse", &out.stderr));
    }
    text(&out.stdout)
}

// A verified seat cannot run Git until its back link has been fixed.
// Resolve the forward pointer from the verified project instead.
fn repair_planned_move(
    git: &Git,
    inputs: &FreshResetInputs<'_>,
    repo: &Path,
    moved: &str,
    expected: &str,
) -> Result<(), WeftonError> {
    let pointer = Path::new(moved).join(".git");
    let out = git.run(
        repo,
        &["rev-parse", "--resolve-git-dir", &pointer.to_string_lossy()],
    )?;
    if out.exit_code != 0 || text(&out.stdout)? != expected {
        return Err(integrity(
            "fresh_reset_plan_invalid",
            format!("worktree identity changed at '{moved}'"),
        ));
    }
    if !is_registered_worktree(git, inputs.filesystem, repo, moved)? {
        (inputs.fence)()?;
        let repair = git.run(repo, &["worktree", "repair", moved])?;
        // Git may update the back link and then fail to rewrite the
        // already correct, read-only forward pointer. Verify both links.
        if !is_registered_worktree(git, inputs.filesystem, repo, moved)?
            || git_directory(git, Path::new(moved))? != expected
        {
            return Err(git_failed("worktree repair", &repair.stderr));
        }
    }
    Ok(())
}

// Confined Git sees an external worktree as a mount point. Linux refuses
// to rename that mount even when the host directory is movable. Keep Git
// confined and perform only the planned no-replace rename through its
// pinned parent. A genuinely busy directory still refuses the rename.
fn rename_sibling(
    git: &Git,
    inputs: &FreshResetInputs<'_>,
    tree: &Path,
    moved: &Path,
    expected: &str,
) -> Result<(), WeftonError> {
    let invalid = || {
        integrity(
            "fresh_reset_plan_invalid",
            "invalid fresh move source".into(),
        )
    };
    let parent = tree.parent().ok_or_else(invalid)?;
    if moved.parent() != Some(parent) {
        return Err(invalid());
    }
    let pin = inputs.filesystem.checked_path(parent, false)?;
    let root = inputs
        .filesystem
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: parent.into(),
            authorized_identity: pin.identity().ok_or_else(invalid)?,
        })?;
    let name = Path::new(tree.file_name().ok_or_else(invalid)?);
    let identity = root.stat(name)?.ok_or_else(invalid)?;
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        return Err(invalid());
    }
    let mut source = root.acquire_owned(name, &identity, MOVE_PLANS)?;
    let mut target =
        root.new_rename_destination(Path::new(moved.file_name().ok_or_else(invalid)?))?;
    if git_directory(git, tree)? != expected {
        return Err(invalid());
    }
    (inputs.fence)()?;
    source.rename(target.as_mut())
}

// The agent fence serializes turns. A retry with a registered active tree
// can replace a pre-rename plan or a plan left after worktree add.
fn record_move(
    store: &dyn StorePort,
    agent: &str,
    tree: &str,
    moved: &str,
    task: &str,
    git_dir: &str,
) -> Result<(), WeftonError> {
    let fields = BTreeMap::from([
        ("oldPath".into(), JsonValue::String(tree.into())),
        ("newPath".into(), JsonValue::String(moved.into())),
        ("task".into(), JsonValue::String(task.into())),
        ("gitDir".into(), JsonValue::String(git_dir.into())),
    ]);
    if let Some(previous) = store.get(MOVE_PLANS, agent)? {
        store.update(MOVE_PLANS, agent, Some(previous.version), &mut |draft| {
            draft.fields.clone_from(&fields);
            Ok(None)
        })?;
    } else {
        store.insert(
            MOVE_PLANS,
            &InsertRecord {
                id: agent.into(),
                fields,
            },
        )?;
    }
    Ok(())
}

fn plan_field<'a>(plan: &'a StoredRecord, field: &str) -> Result<&'a str, WeftonError> {
    match plan.fields.get(field) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value),
        _ => Err(integrity(
            "fresh_reset_plan_invalid",
            format!("missing move plan field {field}"),
        )),
    }
}

/// Move the tree aside whole: one `git worktree move` to a lasting sibling
/// name. The index, the staging, ignored files and late writes all move with
/// the folder; a process with the old folder open keeps writing into the
/// moved one. No `add`, no `reset`, no `clean` ever touches the person's or
/// the worker's files. Returns the moved path, verified registered.
///
/// A refused move changes nothing. A move that fails after renaming (git
/// renames first and updates its records after) is moved back when found,
/// else named with the repair.
fn move_aside(
    git: &Git,
    inputs: &FreshResetInputs<'_>,
    repo: &Path,
    tree: &str,
    stamp: &str,
    agent: &str,
    branch: &str,
) -> Result<String, WeftonError> {
    let filesystem = inputs.filesystem;
    let tree_path = Path::new(tree);
    let git_dir = git_directory(git, tree_path)?;
    if tree_path.file_name().is_none_or(|name| name.is_empty()) {
        return Err(integrity(
            "fresh_reset_tree_nameless",
            "the worktree path has no file name to move aside under".into(),
        ));
    }
    let base = tree_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    for attempt in 0..NAME_ATTEMPTS {
        let candidate = moved_name(tree_path, stamp, branch, attempt);
        let Some(candidate_str) = candidate.to_str() else {
            continue;
        };
        if exists(filesystem, &candidate) {
            continue;
        }
        (inputs.fence)()?;
        record_move(
            inputs.project_store,
            agent,
            tree,
            candidate_str,
            branch,
            &git_dir,
        )?;
        (inputs.fence)()?;
        let moved = git.run(repo, &["worktree", "move", tree, candidate_str]);
        match moved {
            Ok(out) if out.exit_code == 0 => {
                if !exists(filesystem, tree_path)
                    && is_registered_worktree(git, filesystem, repo, candidate_str)?
                {
                    return Ok(candidate_str.to_owned());
                }
                // An occupant appeared after the pre-check: git moves the
                // tree inside it instead of failing. Move it back from
                // there and try the next name.
                let nested = format!("{candidate_str}/{base}");
                if !base.is_empty()
                    && !exists(filesystem, tree_path)
                    && is_registered_worktree(git, filesystem, repo, &nested)?
                    && move_back(git, filesystem, repo, tree, &nested)
                {
                    continue;
                }
                // Success reported but the tree did not move as expected.
                return Err(restore_or_name(
                    git,
                    filesystem,
                    repo,
                    tree,
                    candidate_str,
                    agent,
                    branch,
                    "the move reported success but the worktree did not move as expected",
                ));
            }
            Ok(out) => {
                let why = first_line(&out.stderr);
                if why.ends_with("Device or resource busy")
                    && !exists(filesystem, &candidate)
                    && rename_sibling(git, inputs, tree_path, &candidate, &git_dir).is_ok()
                {
                    repair_planned_move(git, inputs, repo, candidate_str, &git_dir)
                        .map_err(|error| interrupted_after_move(error, candidate_str))?;
                    return Ok(candidate_str.to_owned());
                }
                match move_outcome(
                    git,
                    filesystem,
                    repo,
                    tree,
                    candidate_str,
                    agent,
                    branch,
                    &why,
                )? {
                    Some(error) => return Err(error),
                    None => continue,
                }
            }
            Err(error) => {
                // Git itself failed: verify before believing nothing happened.
                match move_outcome(
                    git,
                    filesystem,
                    repo,
                    tree,
                    candidate_str,
                    agent,
                    branch,
                    &error.message,
                )? {
                    Some(error) => return Err(error),
                    None => continue,
                }
            }
        }
    }
    Err(move_refusal(
        agent,
        branch,
        "no free moved-aside name was found",
    ))
}

/// What a failed move left behind: the old place still registered means
/// nothing happened (a lost name race tries the next name, anything else
/// refuses); anything else is a half move to restore or name. `Ok(None)`
/// tries the next name.
#[allow(clippy::too_many_arguments)]
fn move_outcome(
    git: &Git,
    filesystem: &dyn FilesystemPort,
    repo: &Path,
    tree: &str,
    candidate: &str,
    agent: &str,
    branch: &str,
    why: &str,
) -> Result<Option<WeftonError>, WeftonError> {
    let old_ok =
        exists(filesystem, Path::new(tree)) && is_registered_worktree(git, filesystem, repo, tree)?;
    if !old_ok {
        return Ok(Some(restore_or_name(
            git, filesystem, repo, tree, candidate, agent, branch, why,
        )));
    }
    if exists(filesystem, Path::new(candidate)) {
        // Occupied by another: the next name is tried.
        return Ok(None);
    }
    if why.contains("already exists") {
        // Lost a name race after the pre-check; the occupant is gone.
        return Ok(None);
    }
    Ok(Some(move_refusal(agent, branch, why)))
}

/// The move did not cleanly refuse: move the folder back when it is found
/// (net nothing changed), else name where the work stands and the repair.
/// Nothing is ever deleted here.
#[allow(clippy::too_many_arguments)]
fn restore_or_name(
    git: &Git,
    filesystem: &dyn FilesystemPort,
    repo: &Path,
    tree: &str,
    candidate: &str,
    agent: &str,
    branch: &str,
    why: &str,
) -> WeftonError {
    if move_back(git, filesystem, repo, tree, candidate) {
        return move_refusal(
            agent,
            branch,
            &format!("{why}; the folder was moved back to its place"),
        );
    }
    // Where the work stands: inside an occupant after an into-dir race, else
    // the moved path, else the old place.
    let nested = Path::new(tree)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|base| format!("{candidate}/{base}"))
        .unwrap_or_default();
    let nested_registered = !nested.is_empty()
        && is_registered_worktree(git, filesystem, repo, &nested).unwrap_or(false);
    let moved = if nested_registered {
        nested.as_str()
    } else if exists(filesystem, Path::new(candidate)) {
        candidate
    } else if exists(filesystem, Path::new(tree)) {
        tree
    } else {
        candidate
    };
    half_moved_error(agent, branch, moved, &repo.to_string_lossy(), why)
}

/// Create the new worktree at the old place, audit the reset, and answer.
/// The old work already stands aside in `moved`; every failure names it, and
/// a failed creation moves the folder back when found, so the old tree
/// either stands at its place or both are found again.
#[allow(clippy::too_many_arguments)]
fn add_and_finish(
    git: &Git,
    inputs: &FreshResetInputs<'_>,
    request: &FreshResetRequest<'_>,
    repo: &Path,
    tree_add: &str,
    moved: &str,
    old_branch: &str,
    main: &str,
) -> Result<FreshResetOutcome, WeftonError> {
    if let Err(error) = (inputs.fence)() {
        return Err(interrupted_after_move(error, moved));
    }
    let new_branch = match fresh_branch_name(git, repo, request.agent_id, main, moved) {
        Ok(name) => name,
        Err(error) => return Err(interrupted_after_move(error, moved)),
    };
    let added = git.run(
        repo,
        &["worktree", "add", tree_add, "-b", &new_branch, main],
    );
    let created =
        match &added {
            Ok(out) if out.exit_code == 0 => canonical(inputs.filesystem, tree_add)
                .ok()
                .is_some_and(|canon| {
                    is_registered_worktree(git, inputs.filesystem, repo, &canon).unwrap_or(false)
                }),
            _ => false,
        };
    if !created {
        let why = match &added {
            Ok(out) => first_line(&out.stderr),
            Err(error) => error.message.clone(),
        };
        if move_back(git, inputs.filesystem, repo, tree_add, moved) {
            let mut error = git_failed("worktree add", why.as_bytes());
            error.message.push_str(
                "; the old worktree was moved back and stands unchanged / 舊工作樹已移回且未更動",
            );
            return Err(error);
        }
        let mut error = git_failed("worktree add", why.as_bytes());
        error.message.push_str("; all work stands untouched in '");
        error.message.push_str(moved);
        error.message.push_str("' — remove any partial folder at '");
        error.message.push_str(tree_add);
        error
            .message
            .push_str("' and retry the fresh turn to complete it / 所有工作原樣保留在 '");
        error.message.push_str(moved);
        error.message.push_str("'——請刪去 '");
        error.message.push_str(tree_add);
        error
            .message
            .push_str("' 的殘留資料夾後重試全新工作樹以完成它");
        error
            .details
            .insert("movedTo".to_owned(), JsonValue::String(moved.to_owned()));
        error.details.insert(
            "showCommand".to_owned(),
            JsonValue::String(show_command_for(moved)),
        );
        return Err(error);
    }
    if let Err(error) = (inputs.fence)() {
        return Err(interrupted_after_move(error, moved));
    }
    if let Some(plan) = inputs
        .project_store
        .get(MOVE_PLANS, request.agent_id)
        .map_err(|error| interrupted_after_move(error, moved))?
        && plan_field(&plan, "newPath")? == moved
    {
        inputs
            .project_store
            .delete(MOVE_PLANS, request.agent_id, Some(plan.version))
            .map_err(|error| interrupted_after_move(error, moved))?;
    }
    let data = reset_audit_data(
        request.agent_id,
        old_branch,
        moved,
        &show_command_for(moved),
        &new_branch,
    );
    // The audit itself failed: both the moved folder and the new tree stand,
    // and the error names both. Nothing is rolled back — a concurrent writer
    // may already write into the new tree, and no removal ever runs here.
    let event = match wefton_state_ports::audit::sanitize_audit_event(
        request.actor,
        AUDIT_ACTION,
        &JsonValue::String(request.project_id.to_owned()),
        &JsonValue::String(request.session_id.to_owned()),
        &data,
        inputs.held,
    ) {
        Ok(event) => event,
        Err(error) => {
            return Err(applied_but_unrecorded(
                owner_error(error, "fresh_reset_audit_invalid"),
                request.agent_id,
                old_branch,
                moved,
                &new_branch,
            ));
        }
    };
    if let Err(error) = inputs.audit.append(&event, &mut |_| {}) {
        return Err(applied_but_unrecorded(
            error,
            request.agent_id,
            old_branch,
            moved,
            &new_branch,
        ));
    }
    Ok(FreshResetOutcome {
        reset: true,
        old_branch: Some(old_branch.to_owned()),
        moved_to: Some(moved.to_owned()),
        show_command: Some(show_command_for(moved)),
        new_branch: Some(new_branch),
    })
}

/// The reset applied but its audit event was not recorded: name the moved
/// folder and the new branch, so both are found again.
fn applied_but_unrecorded(
    error: WeftonError,
    agent_id: &str,
    old_branch: &str,
    moved: &str,
    new_branch: &str,
) -> WeftonError {
    let mut details = error.details;
    details.insert(
        "reason".to_owned(),
        JsonValue::String("fresh_reset_audit_unrecorded".to_owned()),
    );
    details.insert("movedTo".to_owned(), JsonValue::String(moved.to_owned()));
    details.insert(
        "showCommand".to_owned(),
        JsonValue::String(show_command_for(moved)),
    );
    WeftonError {
        code: error.code,
        message: format!(
            "Fresh worktree reset of agent '{agent_id}' from '{old_branch}' to '{new_branch}' applied but the audit event was not recorded: {}; the moved work stands in '{moved}'",
            error.message,
        ),
        details,
    }
}

/// The tree is gone: finish a move the last turn did not survive, or refuse
/// when no single moved folder stands beside it. `unresolved` is the
/// original error, kept for the nothing-found case.
fn recover_interrupted_move(
    inputs: &FreshResetInputs<'_>,
    request: &FreshResetRequest<'_>,
    verified: &Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    repo_path: &Path,
    tree_given: &str,
    unresolved: WeftonError,
) -> Result<FreshResetOutcome, WeftonError> {
    let tree_path = Path::new(tree_given);
    let (Some(base), Some(parent)) = (
        tree_path.file_name().and_then(|name| name.to_str()),
        tree_path.parent().filter(|dir| !dir.as_os_str().is_empty()),
    ) else {
        return Err(unresolved);
    };
    let Some(parent_str) = parent.to_str() else {
        return Err(unresolved);
    };
    let Ok(canon_parent) = canonical(inputs.filesystem, parent_str) else {
        return Err(unresolved);
    };
    let git = make_git(
        inputs.git,
        inputs.env,
        verified.clone(),
        inputs.reopen_command,
        repo_path.to_path_buf(),
        tree_path.to_path_buf(),
    );
    let prefix = format!("{base}{MOVED_MARK}");
    let plan = inputs.project_store.get(MOVE_PLANS, request.agent_id)?;
    let moved = if let Some(plan) = &plan {
        // Git may still list the missing source. Never substitute another
        // registered sibling for this turn's destination.
        let old = Path::new(&canon_parent).join(base);
        let destination = plan_field(plan, "newPath")?;
        let path = Path::new(destination);
        if Path::new(plan_field(plan, "oldPath")?) != old
            || exists(inputs.filesystem, &old)
            || path.parent() != Some(Path::new(&canon_parent))
            || !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
            || canonical(inputs.filesystem, destination).as_deref() != Ok(destination)
        {
            return Err(unresolved);
        }
        destination.to_owned()
    } else {
        let mut found: Vec<String> = Vec::new();
        let mut total: usize = 0;
        for entry in worktree_paths(&git, repo_path)? {
            let Ok(real) = inputs.filesystem.real_path(Path::new(&entry)) else {
                continue;
            };
            let (Some(path), Some(name)) =
                (real.to_str(), real.file_name().and_then(|n| n.to_str()))
            else {
                continue;
            };
            if !name.starts_with(&prefix) {
                continue;
            }
            if real
                .parent()
                .is_none_or(|dir| dir.to_str() != Some(canon_parent.as_str()))
            {
                continue;
            }
            total += 1;
            if found.len() < CANDIDATES_NAMED_MOST {
                found.push(path.to_owned());
            }
        }
        if total == 0 {
            return Err(unresolved);
        }
        if total > 1 {
            return Err(ambiguity_refusal(
                request.agent_id,
                tree_given,
                &canon_parent,
                &found,
                total,
            ));
        }
        found.pop().unwrap_or_default()
    };
    let moved_path = PathBuf::from(&moved);
    let git = make_git(
        inputs.git,
        inputs.env,
        verified.clone(),
        inputs.reopen_command,
        repo_path.to_path_buf(),
        moved_path.clone(),
    );
    let old_branch = if let Some(plan) = &plan {
        let task = plan_field(plan, "task")?;
        repair_planned_move(&git, inputs, repo_path, &moved, plan_field(plan, "gitDir")?)
            .map_err(|error| interrupted_after_move(error, &moved))?;
        task.to_owned()
    } else {
        // Best effort: the moved folder is never touched, only read for the label.
        git.run(&moved_path, &["symbolic-ref", "--short", "HEAD"])
            .ok()
            .filter(|out| out.exit_code == 0)
            .and_then(|out| text(&out.stdout).ok())
            .filter(|branch| !branch.is_empty())
            .unwrap_or_else(|| "unknown".to_owned())
    };
    let stored_main_ref = inputs
        .projects
        .project_main_ref(request.project_id)
        .map_err(|error| owner_error(error, "fresh_reset_project_unavailable"))?;
    let main = main_tip(
        &git,
        repo_path,
        request.project_id,
        stored_main_ref.as_deref(),
    )?
    .oid;
    add_and_finish(
        &git,
        inputs,
        request,
        repo_path,
        tree_given,
        &moved,
        &old_branch,
        &main,
    )
}

/// The `worktree.reset` audit data: where the old work stands, the command
/// that shows it, and the new branch.
fn reset_audit_data(
    agent_id: &str,
    old_branch: &str,
    moved_to: &str,
    show_command: &str,
    new_branch: &str,
) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("agentId".to_owned(), JsonValue::String(agent_id.to_owned())),
        (
            "oldBranch".to_owned(),
            JsonValue::String(old_branch.to_owned()),
        ),
        ("movedTo".to_owned(), JsonValue::String(moved_to.to_owned())),
        (
            "showCommand".to_owned(),
            JsonValue::String(show_command.to_owned()),
        ),
        (
            "newBranch".to_owned(),
            JsonValue::String(new_branch.to_owned()),
        ),
    ]))
}

pub fn reset_agent_worktree_for_fresh(
    inputs: &FreshResetInputs<'_>,
    request: &FreshResetRequest<'_>,
) -> Result<FreshResetOutcome, WeftonError> {
    if !wants_reset(request.fresh, request.context.as_ref()) {
        return Ok(FreshResetOutcome::skipped());
    }
    (inputs.fence)()?;
    let record = inputs
        .agents
        .get_agent(request.agent_id)
        .map_err(|error| owner_error(error, "fresh_reset_agent_unavailable"))?;
    let Some(tree) = agent_worktree(&record, request.agent_id)? else {
        return Ok(FreshResetOutcome::skipped());
    };
    let projects = inputs
        .projects
        .projects()
        .map_err(|error| owner_error(error, "fresh_reset_project_unavailable"))?;
    let project = projects
        .iter()
        .find(|project| project.id == request.project_id)
        .ok_or_else(|| {
            integrity(
                "fresh_reset_project_unavailable",
                format!("project '{}' is unknown", request.project_id),
            )
        })?;
    let Some(repo) = project.repo.clone().filter(|repo| !repo.is_empty()) else {
        return Ok(FreshResetOutcome::skipped());
    };
    let verified = inputs.projects.verified_git_folder(request.project_id);
    let canon_repo = canonical(inputs.filesystem, &repo)?;
    let repo_path = PathBuf::from(&canon_repo);
    // The tree that is gone: a move the last turn did not finish, or an
    // admin's delete. Recovery completes the first and refuses the second.
    let canon_tree = match canonical(inputs.filesystem, &tree) {
        Ok(path) => path,
        Err(error) => {
            let unresolved = integrity(
                "fresh_reset_worktree_unresolvable",
                format!(
                    "agent '{}' worktree cannot be resolved: {}",
                    request.agent_id, error.message
                ),
            );
            return recover_interrupted_move(
                inputs, request, &verified, &repo_path, &tree, unresolved,
            );
        }
    };
    if canon_tree == canon_repo {
        return Err(integrity(
            "fresh_reset_tree_is_repo",
            format!(
                "agent '{}' worktree is the project repo itself; it is never touched",
                request.agent_id
            ),
        ));
    }
    let tree_path = PathBuf::from(&canon_tree);
    let git = make_git(
        inputs.git,
        inputs.env,
        verified,
        inputs.reopen_command,
        repo_path.clone(),
        tree_path.clone(),
    );
    let top = git.run(&tree_path, &["rev-parse", "--show-toplevel"])?;
    if top.exit_code != 0 {
        return Err(integrity(
            "fresh_reset_not_git",
            format!(
                "agent '{}' worktree is not a git working folder",
                request.agent_id
            ),
        ));
    }
    let top_path = canonical(inputs.filesystem, &text(&top.stdout)?)?;
    if top_path != canon_tree {
        return Err(integrity(
            "fresh_reset_not_owned_worktree",
            format!(
                "agent '{}' worktree is not its own allocated tree",
                request.agent_id
            ),
        ));
    }
    if !is_registered_worktree(&git, inputs.filesystem, &repo_path, &canon_tree)? {
        return Err(integrity(
            "fresh_reset_not_owned_worktree",
            format!(
                "agent '{}' worktree is not a worktree of the project repo; it is never touched",
                request.agent_id
            ),
        ));
    }
    let status = git.run(
        &tree_path,
        &["status", "--porcelain=v1", "--untracked-files=all", "-z"],
    )?;
    if status.exit_code != 0 {
        return Err(git_failed("status", &status.stderr));
    }
    let current = git.run(&tree_path, &["symbolic-ref", "--short", "HEAD"])?;
    let branch = if current.exit_code == 0 {
        Some(text(&current.stdout)?)
    } else {
        None
    };
    let head = git.run(&tree_path, &["rev-parse", "--verify", "HEAD"])?;
    if head.exit_code != 0 {
        return Err(git_failed("rev-parse", &head.stderr));
    }
    let tip = text(&head.stdout)?;
    let label = match &branch {
        Some(branch) if !branch.is_empty() => branch.clone(),
        _ => format!(
            "detached@{}",
            tip.get(..SHORT_LEN.min(tip.len())).unwrap_or(&tip)
        ),
    };
    // A detached HEAD moves like any other: the whole folder goes, nothing
    // is recorded, so nothing needs a branch name.
    let stored_main_ref = inputs
        .projects
        .project_main_ref(request.project_id)
        .map_err(|error| owner_error(error, "fresh_reset_project_unavailable"))?;
    let main = main_tip(
        &git,
        &repo_path,
        request.project_id,
        stored_main_ref.as_deref(),
    )?
    .oid;
    let stamp = utc_stamp(inputs.now);
    let moved = move_aside(
        &git,
        inputs,
        &repo_path,
        &canon_tree,
        &stamp,
        request.agent_id,
        &label,
    )?;
    add_and_finish(
        &git,
        inputs,
        request,
        &repo_path,
        &canon_tree,
        &moved,
        &label,
        &main,
    )
}

pub(super) fn reset_for_fresh_turn(
    coordinator: &super::SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &super::host_resolution::HostIdentity,
    actor: &str,
    session_id: &str,
    fence: &super::host_agent_lock::LockFence,
) -> Result<(), WeftonError> {
    if !wants_reset(request.fresh, request.context.as_ref()) {
        return Ok(());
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
        agents: coordinator._services.as_ref(),
        projects: coordinator._services.as_ref(),
        git: coordinator._git_run.as_ref(),
        env: &coordinator._child_env,
        filesystem: coordinator._store.filesystem(),
        project_store: coordinator._store.project_store(&identity.project_id)?,
        audit: coordinator._store.audit(),
        held: coordinator._held.as_ref(),
        fence: &fence_check,
        reopen_command: reopen_command.as_deref(),
        now: coordinator._clock.now(),
    };
    let turn = FreshResetRequest {
        agent_id: &identity.agent_id,
        project_id: &identity.project_id,
        actor,
        session_id,
        fresh: request.fresh,
        context: request.context.clone(),
    };
    reset_agent_worktree_for_fresh(&inputs, &turn)?;
    Ok(())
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

    #[test]
    fn nul_separated_status_counts_every_entry_once() {
        assert_eq!(count_changed(&[]), 0);
        assert_eq!(count_changed(b"\0"), 0);
        assert_eq!(count_changed(b"M file\0"), 1);
        assert_eq!(count_changed(b"M a\0?? b\0"), 2);
        assert_eq!(count_changed(b"M a\0\0"), 1);
    }

    #[test]
    fn nul_separated_status_counts_rename_and_copy_once() {
        // `git status -z` appends the original path as a second NUL field.
        assert_eq!(count_changed(b"R  b.txt\0a.txt\0"), 1);
        assert_eq!(count_changed(b"C  b.txt\0a.txt\0"), 1);
        assert_eq!(count_changed(b"R  b.txt\0a.txt\0M c\0"), 2);
        assert_eq!(count_changed(b"M a\0R  new\0old\0?? u\0"), 3);
    }

    #[test]
    fn sanitize_keeps_ref_characters_only() {
        assert_eq!(sanitize_ref_component("agent_1"), "agent_1");
        assert_eq!(sanitize_ref_component("wefton/p"), "wefton/p");
        assert_eq!(sanitize_ref_component("a b:c"), "a-b-c");
        assert_eq!(sanitize_ref_component("/lead/"), "lead");
        assert_eq!(sanitize_ref_component("a//b"), "a/b");
    }

    #[test]
    fn sanitize_filename_flattens_to_one_capped_name() {
        assert_eq!(sanitize_filename("agent-branch"), "agent-branch");
        assert_eq!(sanitize_filename("wefton/fresh/x"), "wefton-fresh-x");
        assert_eq!(sanitize_filename("a b:c"), "a-b-c");
        assert_eq!(sanitize_filename("///"), "moved");
        assert_eq!(sanitize_filename(""), "moved");
        let long = "b".repeat(200);
        assert_eq!(sanitize_filename(&long).len(), MOVED_TASK_LEN);
        assert!(!sanitize_filename("a/b").contains('/'));
    }

    #[test]
    fn utc_stamp_shapes_a_sortable_date() {
        let stamp = utc_stamp(UNIX_EPOCH);
        assert_eq!(stamp, "19700101-000000");
        let stamp = utc_stamp(UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600));
        assert_eq!(stamp, "20260101-000000");
    }

    #[test]
    fn moved_name_carries_tree_date_and_task() {
        let tree = Path::new("/tmp/agent work 樹");
        let name = moved_name(tree, "20261230-071530", "agent-branch", 0);
        assert_eq!(
            name,
            PathBuf::from("/tmp/agent work 樹.fresh-moved.20261230-071530.agent-branch")
        );
        let retry = moved_name(tree, "20261230-071530", "agent-branch", 2);
        assert!(retry.to_str().unwrap().ends_with("-2"));
        // A branch with a slash stays one folder.
        let slashed = moved_name(tree, "20261230-071530", "wefton/fresh/x", 0);
        assert_eq!(slashed.parent(), Some(Path::new("/tmp")));
    }

    #[test]
    fn move_refusal_is_one_sentence_and_names_nothing_changed() {
        let error = move_refusal("agent_1", "wefton/p/a", "cannot move a locked working tree");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.message.contains("agent_1"), "names the agent");
        assert!(error.message.contains("wefton/p/a"), "names the branch");
        assert!(
            error.message.contains("nothing was changed"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("未做任何變更"),
            "carries Traditional Chinese"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("fresh_reset_move_refused".into()))
        );
    }

    #[test]
    fn move_refusals_escape_controls_and_scrub_secrets() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let err = move_refusal("ag\x1b[31m", &format!("br\n{secret}"), "busy");
        assert!(!err.message.contains('\x1b'), "{}", err.message);
        assert!(!err.message.contains('\n'), "{}", err.message);
        assert!(!err.message.contains(secret), "{}", err.message);
        assert!(err.message.contains("\\x1b[31m"), "{}", err.message);
    }
}
