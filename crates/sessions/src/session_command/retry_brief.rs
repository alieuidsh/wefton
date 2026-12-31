//! A turn that starts again after an interruption never starts from nothing.
//!
//! What the program knows at a restart, and how certain each of it is:
//!
//! * the task's assigned base (`assignedBase` on the task row): certain — it
//!   is written at assignment and never moves for that assignment;
//! * the seat worktree's HEAD and uncommitted files: certain — read live from
//!   the seat's own folder at turn start;
//! * the earlier worker's commits: certain when the assignment brought them
//!   into this seat under `refs/wefton/earlier/*` (`folderMoved.earlier`);
//!   another seat's folder is never read for this turn;
//! * the turn's records (turn rows, host-run records, turn-intents): certain —
//!   store rows, read by id;
//! * a reply already written but not settled (a kept turn-intent, a staged
//!   reply): certain — its bytes are in the store; recovery settles it and no
//!   new turn starts for it;
//! * effects outside the repository (a message sent, a command with an
//!   effect): UNCERTAIN — they cannot be taken back and leave no complete
//!   trace, so the brief says so and asks to check before doing them again.
//!
//! The brief below is built at every turn start from that durable state, so a
//!! resumed session, a fresh session, a turn stopped by a limit or by a stop
//! command, and a turn restarted after a dead host all see the same truth.
//! Empty when there is nothing left over: ordinary turns read nothing new.
//!
//! Machine contract (also read by the soak stand-in): leftover commits are
//! listed newest first, one per line as `RETRY-COMMIT: <40 hex> <title>` (own
//! branch) or `RETRY-EARLIER: <40 hex> <title>` (fetched under the named ref,
//! not on the branch); past the display cap the newest stay named and a
//! `(+N more ...)` line carries the count and the git command that lists
//! them; uncommitted files as `RETRY-UNCOMMITTED: <xy> <path>`; an already
//! written reviewer verdict as `RETRY-VERDICT: <line>`; the quoted draft of
//! an unfinished turn as `RETRY-DRAFT:` plus its quoted lines, never as a
//! verdict or report to confirm; anything git could not read as
//! `unknown: <reason>`, never as none.

use super::SessionCoordinator;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{Bounded, StorePort, StoredRecord};

const MAX_COMMITS: usize = 20;
const MAX_FILES: usize = 20;
const MAX_TITLE: usize = 120;
/// The longest quoted draft of an unfinished turn carried in a brief.
const MAX_DRAFT: usize = 2_000;
const MAX_PATH: usize = 200;
const MAX_REASON: usize = 160;
/// One git log read carries at most this many lines: the count past the
/// display cap stays exact up to here, then reads `capped`.
const READ_LINES: usize = 400;
/// One brief-memory range resolves to at most this many ids.
const RESOLVE_IDS: usize = 400;
/// Crash-simulation points between "commit made" and "report settled", in
/// turn order. `running-after-commit` is kill-driven (the turn is killed
/// after its effect and before its report); the rest are reached in the
/// session host, which exits before going on. Loop tests iterate this
/// registry instead of naming places by hand.
pub fn retry_stop_points() -> &'static [&'static str] {
    &[
        "running-after-commit",
        "after-keep",
        "after-stage",
        "after-settle",
        "after-register",
    ]
}

/// Crash-simulation triggers, armed by tests through the store: row `point`
/// in collection `retry-stop` with `armed` true. Firing marks the row, so a
/// retry never stops again, and the test observes the same row.
const STOP_COLLECTION: &str = "retry-stop";

/// Let the installed-path test hold the interval after the answer and before
/// its first write. The store row also lets the test observe that exact point.
#[cfg(all(feature = "test-runtime", target_os = "linux"))]
pub(crate) fn pause_before_record(coordinator: &SessionCoordinator, project_id: &str) {
    let Ok(store) = coordinator._store.project_store(project_id) else {
        return;
    };
    let id = "before-record";
    let paused = || {
        store
            .get(STOP_COLLECTION, id)
            .ok()
            .flatten()
            .filter(|row| row.fields.get("paused") == Some(&JsonValue::Bool(true)))
    };
    let Some(row) = paused() else { return };
    if store
        .update(STOP_COLLECTION, id, Some(row.version), &mut |row| {
            row.fields.insert("fired".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .is_err()
    {
        return;
    }
    for _ in 0..800 {
        if paused().is_none() {
            break;
        }
        coordinator._clock.sleep(10);
    }
}

/// Ends this host process when `point` is armed, after marking the trigger
/// row fired. A crash simulation: the turn's process dies with the message
/// in flight, like under kill -9, and the live daemon's recovery converges
/// afterwards. Only unwinding cleanup runs; no settlement write follows.
pub(crate) fn maybe_retry_stop(coordinator: &SessionCoordinator, project_id: &str, point: &str) {
    let Ok(store) = coordinator._store.project_store(project_id) else {
        return;
    };
    let armed = store
        .get(STOP_COLLECTION, point)
        .ok()
        .flatten()
        .is_some_and(|row| {
            row.fields.get("armed") == Some(&JsonValue::Bool(true))
                && row.fields.get("fired") != Some(&JsonValue::Bool(true))
        });
    if !armed {
        return;
    }
    let _ = store.update(STOP_COLLECTION, point, None, &mut |row| {
        row.fields.insert("fired".into(), JsonValue::Bool(true));
        Ok(Some(row.clone()))
    });
    panic!("retry-stop: exiting at {point}");
}

fn text(fields: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

/// Whose repository a brief git call in `folder` runs for: the seat plus the
/// project record it verifies against, read from the machine-wide projects row.
fn seat_repo_of(
    coordinator: &SessionCoordinator,
    project_id: &str,
    folder: &Path,
) -> wefton_foundation::git_repo::GitRepo {
    super::seat_repo_for(coordinator, project_id, folder)
}

fn git(
    coordinator: &SessionCoordinator,
    folder: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, String> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let output = coordinator
        ._git_run
        .run_git(folder, &argv, &coordinator._child_env, None, whose)
        .map_err(|error| {
            let reason = format!("{:?}: {}", error.code, error.message);
            if let Some(command) = whose.reopen_command()
                && reason.contains(command)
            {
                return format!("git could not verify the project; run `{command}`");
            }
            truncate_end(&reason, MAX_REASON)
        })?;
    if output.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().next().unwrap_or_default().trim();
        let reason = if first.is_empty() {
            format!("git {} exited {}", argv.join(" "), output.exit_code)
        } else {
            format!(
                "git {} exited {}: {first}",
                argv.join(" "),
                output.exit_code
            )
        };
        return Err(truncate_end(&reason, MAX_REASON));
    }
    Ok(output.stdout)
}

fn truncate_end(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    let mut end = max.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &value[..end])
}

/// What a read for the brief found: the value, or the reason it is not
/// known. There is deliberately no default and no way to turn an unknown
/// into an empty list: every caller renders unknown as unknown and tells
/// the turn to look first.
enum Read<T> {
    Known(T),
    Unknown(String),
}

/// What one bounded git listing found. `commits` is newest first; display
/// names the newest [`MAX_COMMITS`] of it. `total` is the exact count in
/// the range — the listing length when it all fits, else `rev-list
/// --count` — or the reason the full count is not known.
struct Commits {
    commits: Vec<(String, String)>,
    total: Read<usize>,
}

struct Files {
    named: Vec<String>,
    total: usize,
}

/// Full id plus title of each commit in `range`, newest first, bounded: the
/// newest [`MAX_COMMITS`] are named, the rest counted exactly.
fn log_lines(
    coordinator: &SessionCoordinator,
    folder: &Path,
    range: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Read<Commits> {
    let limit = (READ_LINES + 1).to_string();
    let out = match git(
        coordinator,
        folder,
        &["log", "--format=%H %s", "-n", &limit, range],
        whose,
    ) {
        Ok(out) => out,
        Err(reason) => return Read::Unknown(reason),
    };
    let mut lines: Vec<(String, String)> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| {
            let (id, title) = line.split_once(' ')?;
            if id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Some((id.to_string(), truncate_end(title, MAX_TITLE)))
            } else {
                None
            }
        })
        .collect();
    let capped = lines.len() > READ_LINES;
    lines.truncate(READ_LINES);
    let total = if capped {
        count_range(coordinator, folder, range, whose)
    } else {
        Read::Known(lines.len())
    };
    Read::Known(Commits {
        commits: lines,
        total,
    })
}

/// The exact number of commits in `range`, however many the listing holds.
fn count_range(
    coordinator: &SessionCoordinator,
    folder: &Path,
    range: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Read<usize> {
    let out = match git(coordinator, folder, &["rev-list", "--count", range], whose) {
        Ok(out) => out,
        Err(reason) => return Read::Unknown(reason),
    };
    match String::from_utf8_lossy(&out).trim().parse::<usize>() {
        Ok(count) => Read::Known(count),
        Err(_) => Read::Unknown(format!(
            "rev-list --count {} is unreadable",
            truncate_end(range, 64)
        )),
    }
}

fn status_lines(
    coordinator: &SessionCoordinator,
    folder: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Read<Files> {
    let out = match git(
        coordinator,
        folder,
        &["-c", "core.quotePath=false", "status", "--porcelain=v1"],
        whose,
    ) {
        Ok(out) => out,
        Err(reason) => return Read::Unknown(reason),
    };
    let mut lines: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(|line| truncate_end(line, MAX_PATH + 4))
        .collect();
    let total = lines.len();
    lines.truncate(MAX_FILES);
    Read::Known(Files {
        named: lines,
        total,
    })
}

/// The newest commits plus the true count and the git command for the rest.
fn render_commit_lines(
    out: &mut String,
    tag: &str,
    commits: &Commits,
    scope: &str,
    list_command: &str,
) {
    let shown = commits.commits.len().min(MAX_COMMITS);
    for (id, title) in commits.commits.iter().take(shown) {
        out.push_str(&format!("\n{tag}: {id} {title}"));
    }
    match &commits.total {
        Read::Known(total) if *total > shown => {
            out.push_str(&format!(
                "\n(+{} more commit(s) {scope}; list them with: {list_command})",
                total - shown,
            ));
        }
        Read::Unknown(reason) if commits.commits.len() > shown => {
            out.push_str(&format!(
                "\n(+{} more commit(s) listed {scope}, possibly more — the full count is unknown: {reason}; list them with: {list_command})",
                commits.commits.len() - shown,
            ));
        }
        _ => {}
    }
}

fn render_status_lines(out: &mut String, status: &Files) {
    for line in &status.named {
        out.push_str(&format!("\nRETRY-UNCOMMITTED: {line}"));
    }
    if status.total > status.named.len() {
        out.push_str(&format!(
            "\n(+{} more uncommitted file(s); list them with: git status --porcelain=v1)",
            status.total - status.named.len()
        ));
    }
}

/// A read the brief needed failed: say what is unknown and tell the turn to
/// look first instead of starting over.
fn unknown_brief(coordinator: &SessionCoordinator, task_id: Option<&str>, reason: &str) -> String {
    let mut out = match task_id {
        Some(task) => format!(
            "RETRY-BRIEF task {task}: the earlier work for this task is unknown: {reason}. Look at the task, the seat folder and the leader's inbox first, then go on from what you find — do not start over. / 重試簡報：此任務的先前成果不明：{reason}。請先查看任務、席位資料夾與負責人收件匣，再從所見接續——不要從頭開始。"
        ),
        None => format!(
            "RETRY-BRIEF: this seat's earlier work is unknown: {reason}. Look at the seat folder and the leader's inbox first, then go on from what you find — do not start over. / 重試簡報：此席位的先前成果不明：{reason}。請先查看席位資料夾與負責人收件匣，再從所見接續——不要從頭開始。"
        ),
    };
    out.push_str(&format!("\n{}", outside_effects_note()));
    wefton_foundation::redact::scrub_secrets(&out, coordinator._held.as_ref())
}

fn store_reason(error: &wefton_foundation::core_error::WeftonError) -> String {
    truncate_end(&format!("{:?}: {}", error.code, error.message), MAX_REASON)
}

/// One line on how far the required checks were recorded for the report.
fn checks_line(task_fields: &std::collections::BTreeMap<String, JsonValue>) -> String {
    use wefton_feature_ports::required_checks as checks;
    let revision = checks::revision(task_fields);
    let mut parts = vec![format!("report revision {revision}")];
    match checks::current_evidence(task_fields) {
        Some(evidence) => {
            let mut names: Vec<&str> = evidence.keys().map(String::as_str).collect();
            names.sort();
            names.truncate(8);
            parts.push(format!("evidence: {}", names.join(", ")));
        }
        None => parts.push("no check evidence recorded".to_string()),
    }
    if checks::waived(task_fields) {
        parts.push("waived".to_string());
    }
    if let Some(pending) = checks::return_for_report(task_fields)
        && let Some(trigger) = pending
            .get("triggerMessageId")
            .and_then(|value| match value {
                JsonValue::String(value) => Some(value.as_str()),
                _ => None,
            })
    {
        parts.push(format!("a required-check return is queued for {trigger}"));
    }
    parts.join("; ")
}

fn outside_effects_note() -> &'static str {
    "Effects outside the repository (a message sent, a command with an effect) cannot be taken back: check what already happened — the task, the run records, the leader's inbox — before doing anything with an effect again. / 倉庫之外的效果（送出的訊息、有副作用的指令）無法收回：重做之前請先查明已經發生了什麼（任務、執行紀錄、負責人的收件匣）。"
}

/// The commits the brief named, kept per seat AND task on the agent row so
/// the report intake can see work the turn left out of its report. One task's
/// brief never wipes another's. Stored as ranges (`base..tip`), never as a
/// list: the list is worked out from the range each time it is read, so what
/// the turn committed after the brief never leaks into the memory. The memory
/// cannot be derived from the kept replies instead: a turn that ignores its
/// brief names nothing in its reply, which is exactly the case the memory
/// must catch.
const BRIEF_FIELD: &str = "retryBrief";

/// A revision the memory may name in a range: anything but an option flag or
/// a range walk. All revs reach git as a single argv, never through a shell.
fn safe_rev(rev: &str) -> bool {
    !rev.is_empty() && !rev.starts_with('-') && !rev.contains("..")
}

fn remember_brief(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    task_id: &str,
    own: Option<(&str, &str)>,
    earlier: &[(String, String, String)],
) {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(_) => return,
    };
    let mut tasks = match store.get("agents", agent_id) {
        Ok(Some(agent)) => match agent.fields.get(BRIEF_FIELD) {
            Some(JsonValue::Object(note)) => match note.get("tasks") {
                Some(JsonValue::Object(tasks)) => tasks.clone(),
                _ => BTreeMap::new(),
            },
            _ => BTreeMap::new(),
        },
        _ => return,
    };
    // What was briefed before is never overwritten by less: ranges the new
    // read did not see — unknown or empty — leave the earlier entry standing.
    // Only a fully known-empty brief clears, through `clear_brief`.
    let mut entry = match tasks.get(task_id) {
        Some(JsonValue::Object(entry)) => entry.clone(),
        _ => BTreeMap::new(),
    };
    if let Some((base, tip)) = own {
        entry.insert("base".to_string(), JsonValue::String(base.to_string()));
        entry.insert("tip".to_string(), JsonValue::String(tip.to_string()));
    }
    if !earlier.is_empty() {
        entry.insert(
            "earlier".to_string(),
            JsonValue::Array(
                earlier
                    .iter()
                    .map(|(name, head, tip)| {
                        JsonValue::Object(
                            [
                                ("name".to_string(), JsonValue::String(name.clone())),
                                ("head".to_string(), JsonValue::String(head.clone())),
                                ("tip".to_string(), JsonValue::String(tip.clone())),
                            ]
                            .into(),
                        )
                    })
                    .collect(),
            ),
        );
    }
    if entry.is_empty() {
        return;
    }
    tasks.insert(task_id.to_string(), JsonValue::Object(entry));
    let value = JsonValue::Object([("tasks".to_string(), JsonValue::Object(tasks))].into());
    let _ = store.update("agents", agent_id, None, &mut |row| {
        row.fields.insert(BRIEF_FIELD.into(), value.clone());
        Ok(Some(row.clone()))
    });
}

pub(super) fn brief_commits_for(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    task_id: &str,
) -> Vec<String> {
    let Ok(store) = coordinator._store.project_store(project_id) else {
        return Vec::new();
    };
    let Ok(Some(agent)) = store.get("agents", agent_id) else {
        return Vec::new();
    };
    let Some(JsonValue::Object(note)) = agent.fields.get(BRIEF_FIELD) else {
        return Vec::new();
    };
    let Some(JsonValue::Object(tasks)) = note.get("tasks") else {
        return Vec::new();
    };
    let Some(JsonValue::Object(entry)) = tasks.get(task_id) else {
        return Vec::new();
    };
    let Some(Read::Known(folder)) = worktree_of(&agent.fields) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    if let (Some(JsonValue::String(base)), Some(JsonValue::String(tip))) =
        (entry.get("base"), entry.get("tip"))
    {
        ranges.push((base.as_str(), tip.as_str()));
    }
    if let Some(JsonValue::Array(refs)) = entry.get("earlier") {
        for item in refs {
            if let JsonValue::Object(item) = item
                && let (Some(JsonValue::String(head)), Some(JsonValue::String(tip))) =
                    (item.get("head"), item.get("tip"))
            {
                ranges.push((head.as_str(), tip.as_str()));
            }
        }
    }
    let mut ids = Vec::new();
    let whose = seat_repo_of(coordinator, project_id, &folder);
    for (base, tip) in ranges {
        ids.extend(resolve_range(coordinator, &folder, base, tip, &whose));
    }
    ids.sort();
    ids.dedup();
    ids
}

/// The ids in `base..tip`, bounded. The range is pinned at brief time, so
/// resolving it later never picks up commits the turn made after the brief.
fn resolve_range(
    coordinator: &SessionCoordinator,
    folder: &Path,
    base: &str,
    tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Vec<String> {
    if !safe_rev(base) || !safe_rev(tip) {
        return Vec::new();
    }
    let limit = (RESOLVE_IDS + 1).to_string();
    let range = format!("{base}..{tip}");
    let Ok(out) = git(
        coordinator,
        folder,
        &["log", "--format=%H", "-n", &limit, &range],
        whose,
    ) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| {
            let id = line.split_whitespace().next()?;
            if id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Some(id.to_string())
            } else {
                None
            }
        })
        .collect();
    ids.truncate(RESOLVE_IDS);
    ids
}

fn clear_brief(coordinator: &SessionCoordinator, project_id: &str, agent_id: &str, task_id: &str) {
    let Ok(store) = coordinator._store.project_store(project_id) else {
        return;
    };
    let _ = store.update("agents", agent_id, None, &mut |row| {
        let Some(JsonValue::Object(note)) = row.fields.get(BRIEF_FIELD) else {
            return Ok(None);
        };
        let Some(JsonValue::Object(tasks)) = note.get("tasks") else {
            return Ok(None);
        };
        if !tasks.contains_key(task_id) {
            return Ok(None);
        }
        let mut tasks = tasks.clone();
        tasks.remove(task_id);
        if tasks.is_empty() {
            row.fields.remove(BRIEF_FIELD);
        } else {
            row.fields.insert(
                BRIEF_FIELD.into(),
                JsonValue::Object([("tasks".to_string(), JsonValue::Object(tasks))].into()),
            );
        }
        Ok(Some(row.clone()))
    });
}

/// The seat's folder: `None` when the seat names none (nothing can be
/// leftover there), unknown when it names one that cannot be used.
fn worktree_of(
    agent_fields: &std::collections::BTreeMap<String, JsonValue>,
) -> Option<Read<PathBuf>> {
    let folder = text(agent_fields, "worktree")?;
    let path = PathBuf::from(&folder);
    if path.is_absolute() {
        Some(Read::Known(path))
    } else {
        Some(Read::Unknown(format!(
            "seat worktree is not an absolute path: {}",
            truncate_end(&folder, 80)
        )))
    }
}

/// Commits on the seat's branch since `base`, newest first. No base means
/// no range (nothing); a base that is not a revision is told as unknown.
/// Callers with a task binding treat a missing base as unknown themselves:
/// the seat owes that task its work, so no base means unverifiable.
fn own_commits(
    coordinator: &SessionCoordinator,
    folder: &Path,
    base: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Read<Commits> {
    if base.is_empty() {
        return Read::Known(Commits {
            commits: Vec::new(),
            total: Read::Known(0),
        });
    }
    if !safe_rev(base) {
        return Read::Unknown(format!("unsafe base rejected: {}", truncate_end(base, 40)));
    }
    let range = format!("{base}..HEAD");
    log_lines(coordinator, folder, &range, whose)
}

struct EarlierKnown {
    name: String,
    head: String,
    tip: String,
    commits: Commits,
}

/// The earlier worker's commits brought into this seat for `task_id` under
/// `folderMoved.earlier`, minus what this branch already holds. `None` means
/// no earlier note for this task; a note whose ref cannot be read is told as
/// unknown, never as none.
fn earlier_commits(
    coordinator: &SessionCoordinator,
    agent_fields: &BTreeMap<String, JsonValue>,
    folder: &Path,
    task_id: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Read<EarlierKnown>> {
    let JsonValue::Object(note) = agent_fields.get("folderMoved")? else {
        return None;
    };
    let (Some(JsonValue::String(note_task)), Some(JsonValue::String(name))) =
        (note.get("task"), note.get("earlier"))
    else {
        return None;
    };
    if note_task != task_id || name.is_empty() {
        return None;
    }
    let unreadable = |reason: String| {
        Some(Read::Unknown(format!(
            "{}: {reason}",
            truncate_end(name, 80)
        )))
    };
    if name.starts_with('-') || name.contains("..") {
        return unreadable(format!(
            "unsafe earlier ref rejected: {}",
            truncate_end(name, 40)
        ));
    }
    let tip = match git(coordinator, folder, &["rev-parse", "--verify", name], whose) {
        Ok(out) => {
            let tip = String::from_utf8_lossy(&out).trim().to_string();
            if tip.len() == 40 && tip.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                tip
            } else {
                return unreadable(format!("{name} is not a commit"));
            }
        }
        Err(reason) => return unreadable(reason),
    };
    let head = match git(
        coordinator,
        folder,
        &["rev-parse", "--verify", "HEAD"],
        whose,
    ) {
        Ok(out) => {
            let head = String::from_utf8_lossy(&out).trim().to_string();
            if head.len() == 40 && head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                head
            } else {
                return unreadable("HEAD is not a commit".to_string());
            }
        }
        Err(reason) => return unreadable(reason),
    };
    // Commits the earlier ref holds beyond this branch, newest first.
    let range = format!("HEAD..{name}");
    match log_lines(coordinator, folder, &range, whose) {
        Read::Known(commits) => Some(Read::Known(EarlierKnown {
            name: name.clone(),
            head,
            tip,
            commits,
        })),
        Read::Unknown(reason) => unreadable(reason),
    }
}

/// The correction chain from `message_id` to the original request, oldest
/// last, bounded: a correction ask points at its request through
/// `correlation_id`.
fn verdict_chain(
    store: &dyn StorePort,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> Read<Vec<String>> {
    const HOPS: usize = 8;
    let mut chain = vec![message_id.to_string()];
    for _ in 0..HOPS {
        let current = chain.last().cloned().unwrap_or_default();
        let next =
            match super::verdict_intake::original_request(store, project_id, agent_id, &current) {
                Ok(next) => next,
                Err(error) => return Read::Unknown(store_reason(&error)),
            };
        if next == current || chain.contains(&next) {
            return Read::Known(chain);
        }
        chain.push(next);
    }
    Read::Unknown("review request chain exceeds its limit".into())
}

fn kept_intents(store: &dyn StorePort, message_id: &str) -> Read<Vec<StoredRecord>> {
    match store.list_bounded(
        "turn-intents",
        &|row| row.fields.get("messageId") == Some(&JsonValue::String(message_id.to_owned())),
        512,
        100_000,
    ) {
        Ok(Bounded::Complete(rows)) => Read::Known(rows),
        Ok(Bounded::Exceeded { .. }) => Read::Unknown("kept reply scan exceeded its limit".into()),
        Err(error) => Read::Unknown(store_reason(&error)),
    }
}

/// The kept reply of a turn-intent row, when it is a final answer. A row
/// without the mark counts as early and reads as nothing.
fn stored_intent(
    row: &wefton_state_ports::store::StoredRecord,
) -> Option<wefton_contracts::turn_text::FinalAnswer> {
    let JsonValue::String(reply) = row.fields.get("reply")? else {
        return None;
    };
    wefton_contracts::turn_text::TurnText::from_stored(
        reply.clone(),
        row.fields.get("early").and_then(|mark| match mark {
            JsonValue::Bool(mark) => Some(*mark),
            _ => None,
        }),
    )
    .final_answer()
}

/// The draft of an unfinished turn kept under one of these messages, if any:
/// quoted, so the next turn reads it as the words of a dead turn, never as
/// a verdict or a report to confirm.
fn earlier_draft(
    coordinator: &SessionCoordinator,
    project_id: &str,
    chain: &[String],
) -> Option<String> {
    let store = coordinator._store.project_store(project_id).ok()?;
    for message_id in chain {
        let rows = store
            .list("turn-intents", &|row| {
                row.fields.get("messageId") == Some(&JsonValue::String(message_id.clone()))
            })
            .ok()?;
        for row in rows {
            let Some(JsonValue::String(reply)) = row.fields.get("reply") else {
                continue;
            };
            if reply.trim().is_empty() {
                continue;
            }
            let Some(early) = wefton_contracts::turn_text::TurnText::from_stored(
                reply.clone(),
                row.fields.get("early").and_then(|mark| match mark {
                    JsonValue::Bool(mark) => Some(*mark),
                    _ => None,
                }),
            )
            .early_text() else {
                continue;
            };
            return Some(truncate_end(&early.quoted(), MAX_DRAFT));
        }
    }
    None
}

/// The verdict line of an already written reviewer reply, following the chain
/// from the correction ask to the original request, plus which message id it
/// was kept under. Reads kept turn-intents (a well-formed kept reply carries
/// a session) and earlier attempts. Only final answers are read; the draft
/// of an unfinished turn goes to the brief as a quotation instead.
fn earlier_verdict(
    coordinator: &SessionCoordinator,
    project_id: &str,
    chain: &[String],
) -> Read<Option<(String, String)>> {
    let read = || -> Result<Result<Option<(String, String)>, String>, wefton_foundation::core_error::WeftonError> {
        let store = coordinator._store.project_store(project_id)?;
        for message_id in chain {
            let rows = match kept_intents(store, message_id) {
                Read::Known(rows) => rows,
                Read::Unknown(reason) => return Ok(Err(reason)),
            };
            let mut bodies = Vec::new();
            for row in rows {
                let complete = matches!(row.fields.get("role"), Some(JsonValue::String(role)) if role == "reviewer")
                    && text(&row.fields, "sessionId").is_some()
                    && !matches!(row.fields.get("unanswered"), Some(JsonValue::String(left)) if !left.is_empty());
                if complete && let Some(said) = stored_intent(&row) { bodies.push(said); }
            }
            if let Some(said) = super::verdict_intake::stored_attempt(store, message_id)? { bodies.push(said); }
            if let Some(line) = bodies.iter().find_map(verdict_line) { return Ok(Ok(Some((line, message_id.clone())))); }
        }
        Ok(Ok(None))
    };
    match read() {
        Ok(Ok(value)) => Read::Known(value),
        Ok(Err(reason)) => Read::Unknown(reason),
        Err(error) => Read::Unknown(store_reason(&error)),
    }
}

/// The VERDICT line of one final answer, if any: read through the one
/// directive scanner, so a quoted or fenced `VERDICT` example is never
/// handed to the next turn as the earlier verdict.
fn verdict_line(body: &wefton_contracts::turn_text::FinalAnswer) -> Option<String> {
    wefton_contracts::directive_lines::directive_lines_of(body.text())
        .into_iter()
        .find_map(|line| {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('>') {
                return None;
            }
            let after = trimmed.strip_prefix("VERDICT")?;
            after
                .starts_with([' ', '\t', ':', '*'])
                .then(|| truncate_end(trimmed, MAX_TITLE))
        })
}

fn verdict_misses(
    coordinator: &SessionCoordinator,
    project_id: &str,
    message_id: &str,
) -> Read<Option<String>> {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => return Read::Unknown(store_reason(&error)),
    };
    let row = match store.get("verdict-attempts", message_id) {
        Ok(Some(row)) => row,
        Ok(None) => return Read::Known(None),
        Err(error) => return Read::Unknown(store_reason(&error)),
    };
    let misses = match row.fields.get("misses") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => {
            n.to_string()
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            n.to_string()
        }
        _ => return Read::Known(None),
    };
    let cause = match row.fields.get("cause") {
        Some(JsonValue::String(cause)) => format!(" ({cause})"),
        _ => String::new(),
    };
    Read::Known(Some(format!("{misses} miss(es){cause}")))
}

/// The TASK_REPORT line of a complete reply kept for `message_id` but never
/// settled, if any: recovery settles it, so this turn only confirms it.
/// Only final answers are read; the draft of an unfinished turn goes to
/// the brief as a quotation instead.
fn kept_report_line(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> Read<Option<String>> {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => return Read::Unknown(store_reason(&error)),
    };
    let rows = match kept_intents(store, message_id) {
        Read::Known(rows) => rows,
        Read::Unknown(reason) => return Read::Unknown(reason),
    };
    Read::Known(rows.iter().find_map(|row| {
        let mine = row.fields.get("agentId") == Some(&JsonValue::String(agent_id.to_string()));
        let complete = matches!(row.fields.get("role"), Some(JsonValue::String(role))
            if role == "worker" || role == "researcher")
            && text(&row.fields, "sessionId").is_some()
            && !matches!(row.fields.get("unanswered"), Some(JsonValue::String(left)) if !left.trim().is_empty());
        if !mine || !complete {
            return None;
        }
        let said = stored_intent(row)?;
        said.text().lines().find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("TASK_REPORT")
                .filter(|_| {
                    trimmed["TASK_REPORT".len()..]
                        .starts_with([' ', '\t', ':'])
                })
                .map(|_| truncate_end(trimmed, MAX_TITLE))
        })
    }))
}

/// What the hand-over carried into this seat's branch (or left
/// behind): the brief names it in one sentence and says it is
/// unproven. Ignored and secret-looking files are named with the old
/// folder's path; a pending move warns instead of staying silent.
fn carried_work_paragraph(task_fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    let JsonValue::Object(carried) = task_fields.get("carriedWork")? else {
        return None;
    };
    let state = text(carried, "state")?;
    let from = text(carried, "from").unwrap_or_else(|| "?".to_string());
    let folder = text(carried, "oldFolder").unwrap_or_else(|| "?".to_string());
    let folder = truncate_end(&folder, 200);
    if state == "pending" {
        let to = text(carried, "to").unwrap_or_else(|| "?".to_string());
        return Some(format!(
            "Hand-over from {from} to {to} is unfinished: no work starts on it until the same hand-over runs again. / 從 {from} 移交給 {to} 未完成：在同一移交重跑完成前，不要在此動工。"
        ));
    }
    let names = |key: &str, total_key: &str, capped_key: &str| -> Option<String> {
        let total = match carried.get(total_key) {
            Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0),
            _ => 0,
        };
        if total == 0 {
            return None;
        }
        let shown: Vec<String> = match carried.get(key) {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    JsonValue::String(name) => Some(truncate_end(name, 120)),
                    _ => None,
                })
                .take(20)
                .collect(),
            _ => Vec::new(),
        };
        let mut out = shown.join(", ");
        if total > shown.len() as u64 {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(&format!("+{} more", total - shown.len() as u64));
        }
        if matches!(carried.get(capped_key), Some(JsonValue::Bool(true))) {
            out.push('+');
        }
        Some(out)
    };
    let mut stay_en = String::new();
    let mut stay_zh = String::new();
    // A `none` record without an old head names a folder outside git:
    // its files stay behind, but they are not git-ignored files.
    let non_repo = state == "none" && text(carried, "oldHead").is_none();
    if let Some(ignored) = names("ignoredNames", "ignoredTotal", "ignoredCapped") {
        if non_repo {
            stay_en.push_str(&format!(" Files stay in {folder}: {ignored}."));
            stay_zh.push_str(&format!(" 檔案留在 {folder}：{ignored}。"));
        } else {
            stay_en.push_str(&format!(
                " Ignored files stay in {folder} (not carried): {ignored}."
            ));
            stay_zh.push_str(&format!(" 忽略檔案留在 {folder}（不攜帶）：{ignored}。"));
        }
    }
    if let Some(secrets) = names("secretNames", "secretTotal", "secretCapped") {
        stay_en.push_str(&format!(
            " Secret-looking files were NOT carried, in {folder}: {secrets}."
        ));
        stay_zh.push_str(&format!(" 疑似機密檔案未攜帶，在 {folder}：{secrets}。"));
    }
    if let Some(note) = text(carried, "stateNote").filter(|note| !note.trim().is_empty()) {
        let note = truncate_end(&note, 300);
        stay_en.push_str(&format!(" Note: {note}."));
        stay_zh.push_str(&format!(" 注意：{note}。"));
    }
    if state == "skipped" {
        return Some(format!(
            "Hand-over from {from} left its work behind in {folder} (leader decision): it is NOT in your branch — fetch it before starting.{stay_en} / 移交自 {from} 的工作留在 {folder}（領導者決定）：不在你的分支中——動手前請先取回。{stay_zh}"
        ));
    }
    if state == "none" {
        let word = text(carried, "word").unwrap_or_else(|| "nothing to carry".to_string());
        if stay_en.is_empty() {
            return None;
        }
        return Some(format!(
            "Hand-over to you carries no work ({word}); the old folder {folder} stays as it was.{stay_en} / 移交給你未攜帶工作（{word}）；舊資料夾 {folder} 原處未動。{stay_zh}"
        ));
    }
    if state != "carried" {
        return None;
    }
    let commits = match carried.get("commits") {
        Some(JsonValue::Number(n)) => format!("{} commit(s)", n.as_u64().unwrap_or(0)),
        _ => "its commits".to_string(),
    };
    let unfinished = match carried.get("unfinished") {
        Some(JsonValue::String(_)) => format!(", the last one unfinished work of {from}"),
        _ => String::new(),
    };
    let skipped = match carried.get("skipped") {
        Some(JsonValue::Number(n)) if n.as_u64().unwrap_or(0) > 0 => {
            format!(
                " ({} file(s) skipped: links or special files)",
                n.as_u64().unwrap_or(0)
            )
        }
        _ => String::new(),
    };
    Some(format!(
        "Work of {from} is in your branch: {commits}{unfinished}{skipped}. This work is UNPROVEN — inspect it (git log, git show) before building on it. The old folder {folder} stays as it was.{stay_en} / 舊席位 {from} 的工作已在你的分支：{commits}{unfinished}{skipped}。這些工作未經驗證——接續前請先檢查（git log、git show）。舊資料夾 {folder} 原處未動。{stay_zh}"
    ))
}

fn worker_brief(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    task_id: &str,
    message_id: &str,
) -> String {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the project store is unreadable: {}", store_reason(&error)),
            );
        }
    };
    // A row that cannot be read is unknown, never nothing; a row that is
    // simply absent was never recorded, so there is nothing to brief.
    let task = match store.get("tasks", task_id) {
        Ok(Some(task)) => task,
        Ok(None) => return String::new(),
        Err(error) => {
            return unknown_brief(
                coordinator,
                Some(task_id),
                &format!("the task row is unreadable: {}", store_reason(&error)),
            );
        }
    };
    let agent = match store.get("agents", agent_id) {
        Ok(Some(agent)) => agent,
        Ok(None) => return String::new(),
        Err(error) => {
            return unknown_brief(
                coordinator,
                Some(task_id),
                &format!("the agent row is unreadable: {}", store_reason(&error)),
            );
        }
    };
    // Only the seat the task is assigned to is told about its worktree:
    // after a hand-over the wrong seat hears nothing of it.
    if text(&task.fields, "assignee").as_deref() != Some(agent_id) {
        return String::new();
    }
    let folder = match worktree_of(&agent.fields) {
        None => return String::new(),
        Some(Read::Known(folder)) => folder,
        Some(Read::Unknown(reason)) => {
            return unknown_brief(coordinator, Some(task_id), &reason);
        }
    };
    let base = text(&task.fields, "assignedBase")
        .or_else(|| text(&task.fields, "base"))
        .or_else(|| text(&agent.fields, "base"))
        .unwrap_or_default();
    // The seat owes this task its work: with no base the range cannot be
    // verified, so it is unknown, never none.
    let whose = seat_repo_of(coordinator, project_id, &folder);
    let own = if base.is_empty() {
        Read::Unknown(format!("task {task_id} names no assigned base"))
    } else {
        own_commits(coordinator, &folder, &base, &whose)
    };
    let status = status_lines(coordinator, &folder, &whose);
    let earlier = earlier_commits(coordinator, &agent.fields, &folder, task_id, &whose);
    let kept = match kept_report_line(coordinator, project_id, agent_id, message_id) {
        Read::Known(value) => value,
        Read::Unknown(reason) => {
            return unknown_brief(
                coordinator,
                Some(task_id),
                &format!("the kept reply is unreadable: {reason}"),
            );
        }
    };
    let draft = earlier_draft(coordinator, project_id, &[message_id.to_string()]);
    let earlier_empty = earlier
        .as_ref()
        .is_none_or(|read| matches!(read, Read::Known(known) if known.commits.commits.is_empty()));
    let unknown_any = matches!(own, Read::Unknown(_))
        || matches!(status, Read::Unknown(_))
        || matches!(earlier, Some(Read::Unknown(_)));
    // What the hand-over carried (or left behind) is briefed even when
    // the folder itself reads empty: only ignored files may have moved.
    let carried = carried_work_paragraph(&task.fields);
    if matches!(&own, Read::Known(known) if known.commits.is_empty())
        && matches!(&status, Read::Known(files) if files.named.is_empty())
        && earlier_empty
        && kept.is_none()
        && draft.is_none()
        && !unknown_any
        && carried.is_none()
    {
        clear_brief(coordinator, project_id, agent_id, task_id);
        return String::new();
    }
    let own_range = match &own {
        Read::Known(known) => known
            .commits
            .first()
            .map(|(tip, _)| (base.as_str(), tip.as_str())),
        Read::Unknown(_) => None,
    };
    let earlier_ranges: Vec<(String, String, String)> = earlier
        .iter()
        .filter_map(|read| match read {
            Read::Known(known) if !known.commits.commits.is_empty() => {
                Some((known.name.clone(), known.head.clone(), known.tip.clone()))
            }
            _ => None,
        })
        .collect();
    remember_brief(
        coordinator,
        project_id,
        agent_id,
        task_id,
        own_range,
        &earlier_ranges,
    );
    let state = text(&task.fields, "state").unwrap_or_else(|| "?".into());
    let mut out = format!(
        "RETRY-BRIEF task {task_id} (state {state}): an earlier turn already did work for this task. Inspect it, go on from there and REPORT it — do not do it again. / 重試簡報：此任務已有先前回合做出的成果。請檢查它、接續它、回報它——不要重做。"
    );
    if let Some(carried) = carried {
        out.push('\n');
        out.push_str(&carried);
    }
    match &own {
        Read::Unknown(reason) => {
            out.push_str(&format!(
                "\nCommits since the assigned base: unknown: {reason}. / 自指派基底以來的提交：未知：{reason}。"
            ));
        }
        Read::Known(known) => {
            render_commit_lines(
                &mut out,
                "RETRY-COMMIT",
                known,
                "since the assigned base",
                &format!("git log --format='%H %s' {base}..HEAD"),
            );
        }
    }
    match &earlier {
        Some(Read::Known(known)) => {
            out.push_str(&format!(
                "\nThe earlier worker's commits for this task are fetched in your folder under {}; they are not on your branch until you take them. / 先前工作者的提交已取到你的資料夾 {}，取用前不在你的分支上。",
                known.name, known.name
            ));
            render_commit_lines(
                &mut out,
                "RETRY-EARLIER",
                &known.commits,
                &format!("under {}", known.name),
                &format!("git log --format='%H %s' HEAD..{}", known.name),
            );
        }
        Some(Read::Unknown(reason)) => {
            out.push_str(&format!(
                "\nEarlier commits: unknown: {reason}. Look at the seat folder first, then go on from what you find. / 先前提交不明：{reason}。請先查看席位資料夾，再從所見接續。"
            ));
        }
        None => {}
    }
    match &status {
        Read::Unknown(reason) => {
            out.push_str(&format!(
                "\nUncommitted files: unknown: {reason}. / 未提交的檔案：未知：{reason}。"
            ));
        }
        Read::Known(files) => {
            if files.named.is_empty() {
                out.push_str("\nUncommitted files: none. / 未提交的檔案：無。");
            } else {
                out.push_str("\nUncommitted files in your folder / 你資料夾中未提交的檔案:");
                render_status_lines(&mut out, files);
            }
        }
    }
    if let Some(line) = kept {
        out.push_str(&format!(
            "\nA complete reply was already written for this message and is being registered; confirm it, do not redo the work. / 此訊息已有寫好的完整回覆正在登記，請確認，不要重做。\nRETRY-REPLY: {line}"
        ));
    }
    if let Some(quotation) = draft {
        out.push_str(&format!(
            "\nAn earlier turn of this message ended before it finished; its draft follows as a quotation, not a report to confirm. / 此訊息的先前回合未完成即結束，其草稿如下引文，不是待確認的回報。\nRETRY-DRAFT:\n{quotation}"
        ));
    }
    out.push_str(&format!(
        "\nRecorded checks / 已記錄的檢查: {}.",
        checks_line(&task.fields)
    ));
    out.push_str(&format!(
        "\nLook at the commits (git show, git log, git diff), continue from them, and report the result with your TASK_REPORT. / 動手前請先查看上述提交（git show、git log、git diff），從它們接續，並用 TASK_REPORT 回報成果。{}",
        outside_effects_note()
    ));
    wefton_foundation::redact::scrub_secrets(&out, coordinator._held.as_ref())
}

/// The seat part of a brief whose seat reads failed: what is unknown and
/// the instruction to look first.
fn seat_unknown_part(reason: &str) -> String {
    format!(
        "Your seat's earlier work is unknown: {reason}. Look at the seat folder first instead of starting over. / 席位的先前成果不明：{reason}。請先查看席位資料夾，不要從頭開始。"
    )
}

fn reviewer_brief(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> String {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the project store is unreadable: {}", store_reason(&error)),
            );
        }
    };
    // A row that cannot be read is unknown, never nothing; a row that is
    // simply absent was never recorded, so there is nothing to brief.
    let mut parts: Vec<String> = Vec::new();
    match store.get("agents", agent_id) {
        Err(error) => {
            parts.push(seat_unknown_part(&format!(
                "the agent row is unreadable: {}",
                store_reason(&error)
            )));
        }
        Ok(agent) => {
            if let Some(agent) = agent {
                match worktree_of(&agent.fields) {
                    None => {}
                    Some(Read::Unknown(reason)) => {
                        parts.push(seat_unknown_part(&reason));
                    }
                    Some(Read::Known(folder)) => {
                        let base = text(&agent.fields, "base").unwrap_or_default();
                        let whose = seat_repo_of(coordinator, project_id, &folder);
                        let own = own_commits(coordinator, &folder, &base, &whose);
                        let status = status_lines(coordinator, &folder, &whose);
                        if matches!(&own, Read::Known(known) if !known.commits.is_empty())
                            || matches!(&status, Read::Known(files) if !files.named.is_empty())
                            || matches!(own, Read::Unknown(_))
                            || matches!(status, Read::Unknown(_))
                        {
                            let mut seat = String::from(
                                "Your seat holds work from an earlier turn; inspect it and go on from there instead of starting over. / 你的席位留有先前回合的成果，請接續它，不要從頭開始。",
                            );
                            match &own {
                                Read::Unknown(reason) => {
                                    seat.push_str(&format!(
                                "\nSeat commits: unknown: {reason}. / 席位的提交不明：{reason}。"
                            ));
                                }
                                Read::Known(known) => {
                                    render_commit_lines(
                                        &mut seat,
                                        "RETRY-COMMIT",
                                        known,
                                        "on this seat",
                                        &format!("git log --format='%H %s' {base}..HEAD"),
                                    );
                                }
                            }
                            match &status {
                                Read::Unknown(reason) => {
                                    seat.push_str(&format!(
                                "\nUncommitted files: unknown: {reason}. / 未提交的檔案：未知：{reason}。"
                            ));
                                }
                                Read::Known(files) => {
                                    render_status_lines(&mut seat, files);
                                }
                            }
                            parts.push(seat);
                        }
                    }
                }
            }
        }
    }
    // A verdict already written for this request is named so the new turn
    // confirms it instead of reviewing from nothing.
    let chain = match verdict_chain(store, project_id, agent_id, message_id) {
        Read::Known(chain) => chain,
        Read::Unknown(reason) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the review request is unreadable: {reason}"),
            );
        }
    };
    let request = chain
        .last()
        .cloned()
        .unwrap_or_else(|| message_id.to_string());
    let request_row = match store.get("messages", &request) {
        Ok(row) => row,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the review request is unreadable: {}", store_reason(&error)),
            );
        }
    };
    let is_review = request_row.is_some_and(|row| {
        matches!(
            row.fields.get("body"),
            Some(JsonValue::Object(body))
                if matches!(body.get("kind"), Some(JsonValue::String(kind))
                    if kind == "review_request")
        )
    });
    if is_review {
        let earlier = earlier_verdict(coordinator, project_id, &chain);
        if let Read::Known(Some((line, kept_under))) = &earlier {
            let where_kept = if kept_under == &request {
                format!("kept under the original request {kept_under}")
            } else {
                format!("kept under the correction ask {kept_under}")
            };
            parts.push(format!(
                "An earlier turn of this review already wrote a verdict ({where_kept}); confirm it against the work instead of reviewing from nothing. / 此審查的先前回合已寫出 verdict（{where_kept}），請核對後確認，不要從頭審查。\nRETRY-VERDICT: {line}"
            ));
        } else if let Read::Unknown(reason) = &earlier {
            parts.push(format!("The earlier verdict is unreadable: {reason}; check it before reviewing again. / 無法讀取先前的判定，請先確認再重新審查。"));
        } else {
            match verdict_misses(coordinator, project_id, &request) {
                Read::Known(Some(misses)) => parts.push(format!(
                    "An earlier turn of this review missed its verdict ({misses}); the correction ask names what to add. / 此審查的先前回合未寫出 verdict（{misses}），補正要求已說明要補什麼。"
                )),
                Read::Known(None) => {},
                Read::Unknown(reason) => parts.push(format!("The earlier verdict attempt is unreadable: {reason}; check it before reviewing again. / 無法讀取先前的判定紀錄，請先確認再重新審查。")),
            }
        }
        if let Some(quotation) = earlier_draft(coordinator, project_id, &chain) {
            parts.push(format!(
                "An earlier turn of this review ended before it finished; its draft follows as a quotation, not a verdict to confirm. / 此審查的先前回合未完成即結束，其草稿如下引文，不是待確認的 verdict。\nRETRY-DRAFT:\n{quotation}"
            ));
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    parts.push(outside_effects_note().to_string());
    let mut out = String::from(
        "RETRY-BRIEF: an earlier turn of this review left work behind. / 重試簡報：此審查的先前回合留下了成果。",
    );
    for part in parts {
        out.push_str("\n\n");
        out.push_str(&part);
    }
    wefton_foundation::redact::scrub_secrets(&out, coordinator._held.as_ref())
}

fn seat_brief(coordinator: &SessionCoordinator, project_id: &str, agent_id: &str) -> String {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the project store is unreadable: {}", store_reason(&error)),
            );
        }
    };
    // A row that cannot be read is unknown, never nothing; a row that is
    // simply absent was never recorded, so there is nothing to brief.
    let agent = match store.get("agents", agent_id) {
        Ok(Some(agent)) => agent,
        Ok(None) => return String::new(),
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the agent row is unreadable: {}", store_reason(&error)),
            );
        }
    };
    let folder = match worktree_of(&agent.fields) {
        None => return String::new(),
        Some(Read::Known(folder)) => folder,
        Some(Read::Unknown(reason)) => {
            return unknown_brief(coordinator, None, &reason);
        }
    };
    let base = text(&agent.fields, "base").unwrap_or_default();
    let whose = seat_repo_of(coordinator, project_id, &folder);
    let own = own_commits(coordinator, &folder, &base, &whose);
    let status = status_lines(coordinator, &folder, &whose);
    if matches!(&own, Read::Known(known) if known.commits.is_empty())
        && matches!(&status, Read::Known(files) if files.named.is_empty())
    {
        return String::new();
    }
    let mut out = String::from(
        "RETRY-BRIEF: your seat holds work from an earlier turn; inspect it and go on from there instead of starting over. / 重試簡報：你的席位留有先前回合的成果，請接續它，不要從頭開始。",
    );
    match &own {
        Read::Unknown(reason) => {
            out.push_str(&format!(
                "\nSeat commits: unknown: {reason}. / 席位的提交不明：{reason}。"
            ));
        }
        Read::Known(known) => {
            render_commit_lines(
                &mut out,
                "RETRY-COMMIT",
                known,
                "on this seat",
                &format!("git log --format='%H %s' {base}..HEAD"),
            );
        }
    }
    match &status {
        Read::Unknown(reason) => {
            out.push_str(&format!(
                "\nUncommitted files: unknown: {reason}. / 未提交的檔案：未知：{reason}。"
            ));
        }
        Read::Known(files) => {
            render_status_lines(&mut out, files);
        }
    }
    out.push_str(&format!("\n{}", outside_effects_note()));
    wefton_foundation::redact::scrub_secrets(&out, coordinator._held.as_ref())
}

/// How many bases one union count may name: the count query takes every
/// base as one range argument, so the argument list stays bounded.
const MAX_COUNT_BASES: usize = 64;

/// The exact number of commits in the union of `base..HEAD` over `bases`:
/// one `rev-list --count` names every range, and rev-list unions them.
fn count_union(
    coordinator: &SessionCoordinator,
    folder: &Path,
    bases: &[String],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Read<usize> {
    if bases.len() > MAX_COUNT_BASES {
        return Read::Unknown(format!("more than {MAX_COUNT_BASES} bases to count"));
    }
    let ranges: Vec<String> = bases.iter().map(|base| format!("{base}..HEAD")).collect();
    let mut args: Vec<&str> = vec!["rev-list", "--count"];
    args.extend(ranges.iter().map(String::as_str));
    let out = match git(coordinator, folder, &args, whose) {
        Ok(out) => out,
        Err(reason) => return Read::Unknown(reason),
    };
    match String::from_utf8_lossy(&out).trim().parse::<usize>() {
        Ok(count) => Read::Known(count),
        Err(_) => Read::Unknown("rev-list --count over the seat bases is unreadable".to_string()),
    }
}

/// A worker turn with no task binding: the brief is worked out from the seat
/// — the commits in its worktree since the oldest base of its open
/// assignments. Never empty while there are such commits.
fn taskless_worker_brief(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> String {
    let store = match coordinator._store.project_store(project_id) {
        Ok(store) => store,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the project store is unreadable: {}", store_reason(&error)),
            );
        }
    };
    // A row that cannot be read is unknown, never nothing; a row that is
    // simply absent was never recorded, so there is nothing to brief.
    let agent = match store.get("agents", agent_id) {
        Ok(Some(agent)) => agent,
        Ok(None) => return String::new(),
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the agent row is unreadable: {}", store_reason(&error)),
            );
        }
    };
    let folder = match worktree_of(&agent.fields) {
        None => return String::new(),
        Some(Read::Known(folder)) => folder,
        Some(Read::Unknown(reason)) => {
            return unknown_brief(coordinator, None, &reason);
        }
    };
    // The seat's open assignments; bases sorted so the union is deterministic.
    // A list that cannot be read is unknown, never empty.
    let listed = match store.list("tasks", &|row| {
        row.fields.get("assignee") == Some(&JsonValue::String(agent_id.to_string()))
            && matches!(row.fields.get("state"), Some(JsonValue::String(state))
            if matches!(
                state.as_str(),
                "PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS"
            ))
    }) {
        Ok(listed) => listed,
        Err(error) => {
            return unknown_brief(
                coordinator,
                None,
                &format!(
                    "the seat's open assignments are unknown: {}",
                    store_reason(&error)
                ),
            );
        }
    };
    // The seat owes each open task its work: a task without a base cannot
    // be ranged, so it is unknown, never dropped.
    let mut missing_base: Vec<String> = Vec::new();
    let mut open: Vec<(String, String)> = Vec::new();
    for task in listed {
        let base = text(&task.fields, "assignedBase")
            .or_else(|| text(&task.fields, "base"))
            .or_else(|| text(&agent.fields, "base"));
        match base {
            Some(base) => open.push((task.id.clone(), base)),
            None => missing_base.push(task.id.clone()),
        }
    }
    open.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    // A base that is not a revision is told, not silently dropped.
    let mut rejected: Option<String> = None;
    open.retain(|(_, base)| {
        if safe_rev(base) {
            return true;
        }
        let reason = format!("unsafe base rejected: {}", truncate_end(base, 40));
        rejected = Some(match rejected.take() {
            Some(prior) if prior != reason => format!("{prior}; {reason}"),
            Some(prior) => prior,
            None => reason,
        });
        false
    });
    let mut bases: Vec<String> = open.iter().map(|(_, base)| base.clone()).collect();
    bases.dedup();
    let whose = seat_repo_of(coordinator, project_id, &folder);
    let mut reads: BTreeMap<String, Read<Commits>> = BTreeMap::new();
    for base in &bases {
        reads.insert(
            base.clone(),
            own_commits(coordinator, &folder, base, &whose),
        );
    }
    // With one base the list is exactly that base's range; with several
    // the union over the bases is a superset, so nothing is ever hidden.
    let mut seen = BTreeSet::new();
    let mut union: Vec<(String, String)> = Vec::new();
    let mut union_capped = false;
    let mut read_capped = false;
    let mut unknown: Option<String> = rejected;
    let mut note_unknown = |reason: &str| {
        if unknown.as_ref() != Some(&reason.to_string()) {
            unknown = Some(match unknown.take() {
                Some(prior) => format!("{prior}; {reason}"),
                None => reason.to_string(),
            });
        }
    };
    if !missing_base.is_empty() {
        missing_base.sort();
        let mut ids = missing_base
            .iter()
            .take(MAX_FILES)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if missing_base.len() > MAX_FILES {
            ids.push_str(&format!(" and {} more", missing_base.len() - MAX_FILES));
        }
        note_unknown(&format!("no assigned base for open task(s) {ids}"));
    }
    for base in &bases {
        let Some(read) = reads.get(base) else {
            continue;
        };
        let list = match read {
            Read::Known(list) => list,
            Read::Unknown(reason) => {
                note_unknown(reason);
                continue;
            }
        };
        read_capped = read_capped
            || matches!(&list.total, Read::Known(total) if *total > list.commits.len())
            || matches!(&list.total, Read::Unknown(_));
        for (id, title) in &list.commits {
            if union.len() >= READ_LINES {
                union_capped = true;
                break;
            }
            if seen.insert(id.clone()) {
                union.push((id.clone(), title.clone()));
            }
        }
    }
    // The exact union count, however many the listing holds; with one base
    // it is that base's own count.
    let total: Read<usize> = if union_capped || read_capped {
        if bases.len() == 1 {
            match reads.get(&bases[0]) {
                Some(Read::Known(list)) => match &list.total {
                    Read::Known(total) => Read::Known(*total),
                    Read::Unknown(reason) => Read::Unknown(reason.clone()),
                },
                _ => Read::Unknown("the seat range is unreadable".to_string()),
            }
        } else {
            count_union(coordinator, &folder, &bases, &whose)
        }
    } else {
        Read::Known(union.len())
    };
    let status = status_lines(coordinator, &folder, &whose);
    let kept = match kept_report_line(coordinator, project_id, agent_id, message_id) {
        Read::Known(value) => value,
        Read::Unknown(reason) => {
            return unknown_brief(
                coordinator,
                None,
                &format!("the kept reply is unreadable: {reason}"),
            );
        }
    };
    let draft = earlier_draft(coordinator, project_id, &[message_id.to_string()]);
    if union.is_empty()
        && matches!(&status, Read::Known(files) if files.named.is_empty())
        && kept.is_none()
        && draft.is_none()
        && unknown.is_none()
    {
        return String::new();
    }
    for (task, base) in &open {
        let tip = match reads.get(base) {
            Some(Read::Known(list)) => list
                .commits
                .first()
                .map(|(id, _)| (base.as_str(), id.as_str())),
            _ => None,
        };
        remember_brief(coordinator, project_id, agent_id, task, tip, &[]);
    }
    let mut out = String::from(
        "RETRY-BRIEF: an earlier turn left commits in this seat (commits of this seat; the task is not clear). Look at them first, then go on from there and REPORT them — do not do them again. / 重試簡報：此席位留有先前回合的提交，但任務不明。請先查看它們，再接續、回報——不要重做。",
    );
    if let Some(reason) = &unknown {
        out.push_str(&format!(
            "\nSeat commits: unknown: {reason}. / 席位的提交不明：{reason}。"
        ));
    }
    let shown = union.len().min(MAX_COMMITS);
    for (id, title) in union.iter().take(shown) {
        out.push_str(&format!("\nRETRY-COMMIT: {id} {title}"));
    }
    match &total {
        Read::Known(count) if *count > shown => {
            let more = count - shown;
            if bases.len() == 1 {
                out.push_str(&format!(
                    "\n(+{more} more seat commit(s); list them with: git log --format='%H %s' {}..HEAD)",
                    bases.first().cloned().unwrap_or_default(),
                ));
            } else {
                out.push_str(&format!(
                    "\n(+{more} more seat commit(s) across {} bases):",
                    bases.len(),
                ));
                for base in &bases {
                    out.push_str(&format!(
                        "\nList this seat's commits since {base} with: git log --format='%H %s' {base}..HEAD"
                    ));
                }
            }
        }
        Read::Unknown(reason) if union.len() > shown => {
            let more = union.len() - shown;
            out.push_str(&format!(
                "\n(+{more} more seat commit(s) listed, possibly more — the full count is unknown: {reason}; list them with: git log --format='%H %s' {}..HEAD)",
                bases.first().cloned().unwrap_or_default(),
            ));
        }
        _ => {}
    }
    match &status {
        Read::Unknown(reason) => {
            out.push_str(&format!(
                "\nUncommitted files: unknown: {reason}. / 未提交的檔案：未知：{reason}。"
            ));
        }
        Read::Known(files) => {
            if files.named.is_empty() {
                out.push_str("\nUncommitted files: none. / 未提交的檔案：無。");
            } else {
                out.push_str("\nUncommitted files in your folder / 你資料夾中未提交的檔案:");
                render_status_lines(&mut out, files);
            }
        }
    }
    if let Some(line) = kept {
        out.push_str(&format!(
            "\nA complete reply was already written for this message and is being registered; confirm it, do not redo the work. / 此訊息已有寫好的完整回覆正在登記，請確認，不要重做。\nRETRY-REPLY: {line}"
        ));
    }
    if let Some(quotation) = draft {
        out.push_str(&format!(
            "\nAn earlier turn of this message ended before it finished; its draft follows as a quotation, not a report to confirm. / 此訊息的先前回合未完成即結束，其草稿如下引文，不是待確認的回報。\nRETRY-DRAFT:\n{quotation}"
        ));
    }
    out.push_str(&format!(
        "\nLook at the commits (git show, git log, git diff), continue from them, and report the result with your TASK_REPORT. / 動手前請先查看上述提交（git show、git log、git diff），從它們接續，並用 TASK_REPORT 回報成果。{}",
        outside_effects_note()
    ));
    wefton_foundation::redact::scrub_secrets(&out, coordinator._held.as_ref())
}

/// The retry brief for a turn that is about to start: what an interrupted
/// earlier turn left behind, or empty when there is known to be nothing.
/// Never fails the turn: a read that fails is briefed as unknown, with the
/// instruction to look first. Every seat with a worktree of its own gets
/// the seat brief; a leader or dispatcher holds none and gets none.
pub(super) fn brief_for_turn(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    task_id: Option<&str>,
    message_id: &str,
    role: &str,
) -> String {
    match role {
        "worker" => match task_id {
            Some(task) => worker_brief(coordinator, project_id, agent_id, task, message_id),
            None => taskless_worker_brief(coordinator, project_id, agent_id, message_id),
        },
        "reviewer" => reviewer_brief(coordinator, project_id, agent_id, message_id),
        "researcher" | "integrator" => seat_brief(coordinator, project_id, agent_id),
        _ => String::new(),
    }
}
