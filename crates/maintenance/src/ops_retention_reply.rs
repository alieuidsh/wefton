use super::{DataRetentionRequest, apply::Split, batch, prune::bump, unavailable};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::messages::reply_evidence as evidence;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::{
    Bounded, InsertRecord, StatePorts, StorePort, StoredRecord,
    project_lock::ProjectLock,
    reservation::{Reservation, timed_out},
    without_lock_wait,
};

pub(super) const RULE: (&str, &str, &str) = ("reply_evidence", "reports_days", "reports_max_mb");
const SWEEP_BUDGET: Duration = Duration::from_secs(1);
const MESSAGE_SCAN_LIMIT: usize = 1_000_000;
pub(super) const STATE: &str = "reply-retention";
pub(super) const CAP_PROTECTED: &str = "capProtected";
const AFTER: &str = "after";
const SUCCESSOR: &str = "successor";

struct File {
    path: PathBuf,
    identity: EntryIdentity,
    modified: SystemTime,
    size: u64,
}

impl File {
    fn name(&self) -> &Path {
        Path::new(self.path.file_name().expect("inventory child"))
    }
}

fn reply_name(name: &Path) -> bool {
    evidence::turn_from_name(name).is_some()
        || evidence::staged_destination(name).is_some()
        || name.to_str().is_some_and(|name| {
            // The owned-entry remover may have staged a file when the host died.
            if let Some(id) = name.strip_prefix(".wefton-") {
                return id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
            }
            name.strip_prefix('.')
                .and_then(|name| name.strip_suffix(".tmp"))
                .is_some_and(|id| {
                    id.starts_with("reply_") && wefton_foundation::core_ids::validate_id(id).is_ok()
                })
        })
}

fn inventory(
    directory: &Path,
    boundary: &dyn FilesystemBoundary,
    time_budget: Duration,
    seen_before: Option<SystemTime>,
) -> Result<(Vec<File>, bool), WeftonError> {
    let Some(id) = boundary.stat(directory)? else {
        return Ok((Vec::new(), true));
    };
    if id.kind != EntryKind::Directory {
        return Err(unavailable("retention_path_invalid"));
    }
    let entries = boundary.list_file_metadata_bounded(
        directory,
        evidence::MAX_FILES,
        evidence::MAX_NAME_BYTES,
        time_budget,
    )?;
    let mut complete = entries.complete;
    let mut files = Vec::new();
    for entry in entries.files {
        if !reply_name(&entry.name) {
            continue;
        }
        if seen_before.is_some_and(|start| entry.modified >= start) {
            // A reply being published during this call belongs to the next pass.
            complete = false;
            continue;
        }
        files.push(File {
            path: directory.join(entry.name),
            identity: entry.identity,
            modified: entry.modified,
            size: entry.bytes,
        });
    }
    files.sort_unstable_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok((files, complete))
}

fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn task_is_open(task: &StoredRecord) -> bool {
    !matches!(text(task, "state"), Some("DONE" | "FAILED" | "CANCELLED"))
}

fn review_message<'a>(task: &StoredRecord, binding: &'a StoredRecord) -> Option<&'a str> {
    let message = text(binding, "messageId")?;
    (text(task, "reviewRequestMessageId") == Some(message)).then_some(message)
}

fn message_pending(row: &StoredRecord) -> bool {
    !matches!(
        text(row, "delivery_state"),
        Some("ACKNOWLEDGED" | "FAILED" | "EXPIRED" | "WITHDRAWN")
    )
}

// Forwarded settlement markers can be the recipient's only link to the
// saved bytes, even after the task has closed. Match a whole turn argument
// in the printed command, including when it ends at a marker's bracket.
fn reply_turns(value: &str) -> impl Iterator<Item = &str> {
    value
        .split("wefton task reply ")
        .skip(1)
        .filter_map(|rest| {
            let turn = rest
                .trim_start()
                .trim_start_matches(['\'', '"'])
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .next()?;
            evidence::valid_id(turn).then_some(turn)
        })
}

fn pending_reply_turns(row: &StoredRecord) -> impl Iterator<Item = &str> {
    let body = match row.fields.get("body") {
        Some(JsonValue::Object(body)) if message_pending(row) => Some(body),
        _ => None,
    };
    body.into_iter()
        .flat_map(|body| body.values())
        .filter_map(|value| match value {
            JsonValue::String(value) => Some(value),
            _ => None,
        })
        .flat_map(|value| reply_turns(value))
}

fn is_protected(store: &dyn StorePort, binding: &StoredRecord) -> Result<bool, WeftonError> {
    let Some(task) = text(binding, "taskId") else {
        return Ok(false);
    };
    let Some(task) = store.get("tasks", task)? else {
        return Ok(false);
    };
    if task_is_open(&task) {
        return Ok(true);
    }
    // An outstanding review request can still exist while the task closes.
    let Some(message) = review_message(&task, binding) else {
        return Ok(false);
    };
    Ok(store
        .get("messages", message)?
        .is_some_and(|row| message_pending(&row)))
}

fn file_turn(file: &File) -> Option<&str> {
    evidence::turn_from_name(file.name())
}

fn staged_is_pending(project: &str, target: &Path, binding: &StoredRecord) -> bool {
    !binding.fields.contains_key(evidence::REMOVED_AT)
        && evidence::bound_path(project, binding).as_deref() == Some(target)
}

fn protection_snapshot<'a>(
    store: &dyn StorePort,
    files: &'a [File],
    project: &str,
    budget: &Reservation,
) -> Result<Option<HashSet<&'a Path>>, WeftonError> {
    let turns: HashSet<_> = files
        .iter()
        .filter_map(|file| {
            evidence::turn_from_name(
                evidence::staged_destination(file.name()).unwrap_or_else(|| file.name()),
            )
        })
        .collect();
    if budget.remaining().is_zero() {
        return Ok(None);
    }
    let bindings = store.list_ids(evidence::COLLECTION, &turns)?;
    let task_ids: HashSet<_> = bindings
        .iter()
        .filter_map(|row| text(row, "taskId"))
        .collect();
    let mut task_by_id = HashMap::<String, StoredRecord>::new();
    let mut keep_turns: HashSet<&str> = HashSet::new();
    // The task scan also finds turns attached after launch.
    const PAGE: usize = 128;
    const PAGES: usize = 2 * evidence::MAX_FILES / PAGE;
    let mut cursor = String::new();
    for page in 0..PAGES {
        if budget.remaining().is_zero() {
            return Ok(None);
        }
        let tasks = store.list_page("tasks", &cursor, PAGE)?;
        let done = tasks.len() < PAGE;
        if let Some(last) = tasks.last() {
            cursor.clone_from(&last.id);
        }
        for task in tasks {
            if task_is_open(&task) {
                keep_turns.extend(
                    evidence::task_turns(&task).filter_map(|turn| turns.get(turn).copied()),
                );
            }
            if task_ids.contains(task.id.as_str()) {
                task_by_id.insert(task.id.clone(), task);
            }
        }
        if done {
            break;
        }
        if page + 1 == PAGES {
            return Ok(None);
        }
    }
    let mut reviews = HashMap::<&str, Vec<&str>>::new();
    for binding in &bindings {
        if let Some(task) = text(binding, "taskId").and_then(|id| task_by_id.get(id)) {
            if task_is_open(task) {
                keep_turns.insert(&binding.id);
            } else if let Some(message) = review_message(task, binding) {
                reviews.entry(message).or_default().push(&binding.id);
            }
        }
    }
    let Some(notices) =
        wefton_state_ports::leader_inbox::pending_bounded(store, project, evidence::MAX_FILES)?
    else {
        return Ok(None);
    };
    for notice in notices {
        keep_turns.extend(reply_turns(&notice.text).filter_map(|turn| turns.get(turn).copied()));
    }
    cursor.clear();
    const MESSAGE_PAGES: usize = MESSAGE_SCAN_LIMIT / PAGE;
    for page in 0..MESSAGE_PAGES {
        if budget.remaining().is_zero() {
            return Ok(None);
        }
        let messages = store.list_page("messages", &cursor, PAGE)?;
        for message in &messages {
            if budget.remaining().is_zero() {
                return Ok(None);
            }
            if message_pending(message)
                && let Some(bound) = reviews.remove(message.id.as_str())
            {
                keep_turns.extend(bound);
            }
            keep_turns
                .extend(pending_reply_turns(message).filter_map(|turn| turns.get(turn).copied()));
        }
        if messages.len() < PAGE {
            break;
        }
        if page + 1 == MESSAGE_PAGES {
            return Ok(None);
        }
        cursor.clone_from(&messages[PAGE - 1].id);
    }
    if budget.remaining().is_zero() {
        return Ok(None);
    }
    let intents = store.list_ids("turn-intents", &turns)?;
    keep_turns.extend(intents.iter().map(|intent| intent.id.as_str()));
    let names: HashSet<_> = files.iter().map(File::name).collect();
    let bindings: HashMap<_, _> = bindings.iter().map(|row| (row.id.as_str(), row)).collect();
    Ok(Some(
        files
            .iter()
            .filter(|file| {
                if let Some(target) = evidence::staged_destination(file.name())
                    && !names.contains(target)
                    && let Some(binding) =
                        evidence::turn_from_name(target).and_then(|turn| bindings.get(turn))
                {
                    return staged_is_pending(project, &file.path.with_file_name(target), binding);
                }
                file_turn(file).is_some_and(|turn| keep_turns.contains(turn))
            })
            .map(|file| file.path.as_path())
            .collect(),
    ))
}

fn candidate_binding(
    boundary: &dyn FilesystemBoundary,
    project: &str,
    store: &dyn StorePort,
    file: &File,
    budget: Option<&Reservation>,
) -> Result<Option<Option<StoredRecord>>, WeftonError> {
    let name = file.name();
    if let Some(staged) = evidence::staged_destination(name) {
        let turn = evidence::turn_from_name(staged).expect("staged reply destination");
        let target = file.path.with_file_name(staged);
        let binding = store.get(evidence::COLLECTION, turn)?;
        if binding
            .as_ref()
            .is_some_and(|row| staged_is_pending(project, &target, row))
            && boundary.stat(&target)?.is_none()
        {
            return Ok(None);
        }
        return Ok(Some(None));
    }
    let Some(turn) = file_turn(file) else {
        return Ok(Some(None));
    };
    let binding = store.get(evidence::COLLECTION, turn)?;
    if let Some(binding) = &binding
        && is_protected(store, binding)?
    {
        return Ok(None);
    }
    if store.get("turn-intents", turn)?.is_some() {
        return Ok(None);
    }
    // A task or message may have begun using the reply since inventory.
    // Fail closed if the recheck runs out of budget.
    if let Some(budget) = budget
        && (!matches!(
            store.list_bounded(
                "tasks",
                &|task| budget.remaining().is_zero()
                    || (task_is_open(task) && evidence::task_turns(task).any(|id| id == turn)),
                0,
                2 * evidence::MAX_FILES,
            )?,
            Bounded::Complete(_)
        ) || !matches!(
            store.list_bounded(
                "messages",
                &|message| budget.remaining().is_zero()
                    || pending_reply_turns(message).any(|id| id == turn),
                0,
                MESSAGE_SCAN_LIMIT,
            )?,
            Bounded::Complete(_)
        ) || wefton_state_ports::leader_inbox::pending_bounded(
            store,
            project,
            evidence::MAX_FILES,
        )?
        .is_none_or(|notices| {
            notices.iter().any(|notice| {
                budget.remaining().is_zero() || reply_turns(&notice.text).any(|id| id == turn)
            })
        }))
    {
        return Ok(None);
    }
    Ok(Some(binding.filter(|row| {
        evidence::bound_path(project, row).as_ref() == Some(&file.path)
    })))
}

fn expire(
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    store: &dyn StorePort,
    binding: Option<StoredRecord>,
    file: &File,
    budget: &Reservation,
) -> Result<bool, WeftonError> {
    if boundary.stat(&file.path)?.as_ref() != Some(&file.identity) {
        return Ok(false);
    }
    let owner = request
        .data_dir
        .to_str()
        .ok_or_else(|| unavailable("retention_path_invalid"))?;
    let entry = boundary.acquire_owned(&file.path, &file.identity, owner)?;
    if entry.file_metadata()? != (file.modified, file.size) || budget.remaining().is_zero() {
        return Ok(false);
    }
    if let Some(binding) = binding
        && !binding.fields.contains_key(evidence::REMOVED_AT)
    {
        let at = request
            .now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| unavailable("retention_time_out_of_range"))?;
        // Record the date before unlink. A restart can retry the unlink,
        // preserving its original date. The reader prefers a present file.
        store.update(
            evidence::COLLECTION,
            &binding.id,
            Some(binding.version),
            &mut |row| {
                row.fields.insert(
                    evidence::REMOVED_AT.into(),
                    JsonValue::Number(JsonNumber::Unsigned(at.as_secs())),
                );
                Ok(Some(row.clone()))
            },
        )?;
    }
    drop(entry);
    crate::ops_retention_removal::remove_manual(store, boundary, &file.path, &file.identity)?;
    Ok(true)
}

fn save_position(
    store: &dyn StorePort,
    project: &str,
    previous: Option<&StoredRecord>,
    after: Option<&Path>,
    successor: Option<&Path>,
    cap_protected: bool,
) -> Result<(), WeftonError> {
    let after = after.and_then(Path::to_str);
    let mut fields = BTreeMap::new();
    if let Some(after) = after {
        fields.insert(AFTER.into(), JsonValue::String(after.into()));
    }
    if let Some(successor) = successor.and_then(Path::to_str) {
        fields.insert(SUCCESSOR.into(), JsonValue::String(successor.into()));
    }
    if cap_protected {
        fields.insert(CAP_PROTECTED.into(), JsonValue::Bool(true));
    }
    match previous {
        Some(row) if row.fields != fields => {
            store.update(STATE, project, Some(row.version), &mut |row| {
                row.fields.clone_from(&fields);
                Ok(None)
            })?;
        }
        None if !fields.is_empty() => {
            store.insert(
                STATE,
                &InsertRecord {
                    id: project.into(),
                    fields,
                },
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn remove_candidate(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    store: &dyn StorePort,
    file: &File,
    budget: &Reservation,
) -> Result<bool, WeftonError> {
    let lock = ProjectLock::acquire_within(state.store(), &request.project.id, Duration::ZERO)?;
    let removed = batch::guarded_until(state, request, Some(budget), |pending| {
        if pending || budget.remaining().is_zero() {
            return Ok(false);
        }
        let binding = candidate_binding(boundary, &request.project.id, store, file, Some(budget))?;
        match binding {
            Some(binding) if !budget.remaining().is_zero() => {
                expire(boundary, request, store, binding, file, budget)
            }
            _ => Ok(false),
        }
    })?;
    lock.release()?;
    Ok(removed)
}

pub(super) fn prune(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    request: &DataRetentionRequest,
    protected: bool,
) -> Result<Split, WeftonError> {
    let budget = Reservation::new(state.store(), SWEEP_BUDGET);
    let seen_before = (!request.dry_run).then_some(request.now);
    let (class, days, megabytes) = RULE;
    let base = Path::new(evidence::DIRECTORY);
    let project = base.join(&request.project.id);
    let directory = project.join(evidence::REPLIES);
    if !evidence::valid_id(&request.project.id)
        || boundary.stat(base)?.is_none()
        || boundary.stat(&project)?.is_none()
        || boundary.stat(&directory)?.is_none()
    {
        return Ok(Split::default());
    }
    let checkpoint = !request.dry_run && !protected;
    let global = state.store();
    let days = super::prune::limit_for_key(request, days)?;
    let cap = super::prune::limit_for_key(request, megabytes)? * 1024 * 1024;
    let cutoff = request
        .now
        .checked_sub(Duration::from_secs(days * 86_400))
        .ok_or_else(|| unavailable("retention_time_out_of_range"))?;
    // The sweep lock serializes cap calculations and checkpoints.
    // Writers never need this lock.
    let _sweep = if checkpoint {
        let path = PathBuf::from(format!("locks/reply-retention-{}.lock", request.project.id));
        match without_lock_wait(|| {
            global.acquire_file_lock(&path, &wefton_state_ports::store::default_lock_options())
        }) {
            Ok(lock) => Some(lock),
            Err(error) if timed_out(&error) => return Ok(Split::default()),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let mark = if checkpoint {
        match without_lock_wait(|| global.get(STATE, &request.project.id)) {
            Ok(mark) => mark,
            Err(error) if timed_out(&error) => return Ok(Split::default()),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let previous_name = mark
        .as_ref()
        .and_then(|row| text(row, AFTER))
        .map(Path::new);
    let previous_successor = mark
        .as_ref()
        .and_then(|row| text(row, SUCCESSOR))
        .map(Path::new);
    let was_over_cap = mark
        .as_ref()
        .is_some_and(|row| row.fields.get(CAP_PROTECTED) == Some(&JsonValue::Bool(true)));
    let (files, complete) = inventory(
        &directory,
        boundary,
        budget.remaining().min(SWEEP_BUDGET / 2),
        seen_before,
    )?;
    let mut bytes = files
        .iter()
        .try_fold(0_u64, |total, file| total.checked_add(file.size))
        .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
    let mut split = Split::default();
    if protected || (files.first().is_none_or(|file| file.modified >= cutoff) && bytes <= cap) {
        if !files.is_empty() {
            bump(&mut split.kept, class, files.len() as u64)?;
        }
        if checkpoint && complete && (was_over_cap || (files.is_empty() && previous_name.is_some()))
        {
            // A busy resume mark defers like the sweep-lock and mark-read
            // siblings above: the next pass rescans from the previous mark.
            match without_lock_wait(|| {
                save_position(
                    global,
                    &request.project.id,
                    mark.as_ref(),
                    None,
                    None,
                    false,
                )
            }) {
                Ok(()) => {}
                Err(error) if timed_out(&error) => {}
                Err(error) => return Err(error),
            }
        }
        return Ok(split);
    }
    let store = state.project_store(&request.project.id)?;
    let _open = checkpoint.then(|| without_lock_wait(|| store.hold_open()));
    let read_budget = Reservation::new(global, budget.remaining().min(SWEEP_BUDGET / 4));
    let protections = match without_lock_wait(|| {
        protection_snapshot(store, &files, &request.project.id, &read_budget)
    }) {
        Ok(protections) => protections,
        Err(error) if timed_out(&error) => None,
        Err(error) => return Err(error),
    };
    if request.dry_run && protections.is_none() {
        // Only the live pass rechecks task references under the project lock.
        bump(&mut split.kept, class, files.len() as u64)?;
        return Ok(split);
    }
    // Open work cannot be removed to meet the cap. Give removable replies
    // their own cap so protected work does not evict every recent answer.
    // If the snapshot timed out, defer size pruning until a later pass.
    let protected_bytes = protections.as_ref().map(|paths| {
        files
            .iter()
            .filter(|file| paths.contains(file.path.as_path()))
            .map(|file| file.size)
            .sum::<u64>()
    });
    let mut removable_bytes = protected_bytes.map(|protected| bytes - protected);
    // A removed reply has no position in a new oldest-first inventory.
    // Its successor lets us resume without storing timestamps or a file list.
    let start = previous_name
        .filter(|name| reply_name(name))
        .and_then(|name| {
            files
                .iter()
                .position(|file| file.name() == name)
                .map(|index| (index + 1) % files.len())
                .or_else(|| {
                    files
                        .iter()
                        .position(|file| Some(file.name()) == previous_successor)
                })
        })
        .unwrap_or(0);
    let mut last = None;
    let mut successor = None;
    let mut removed_count = 0_u64;
    let mut gone = vec![false; files.len()];
    // The mark steers this look for protected and expired files only: it
    // resumes the scan where the last pass stopped.
    for (index, file) in files
        .iter()
        .enumerate()
        .skip(start)
        .chain(files.iter().enumerate().take(start))
    {
        if budget.remaining().is_zero() {
            break;
        }
        last = Some(file.name());
        successor = None;
        if file.modified >= cutoff
            || protections
                .as_ref()
                .is_some_and(|paths| paths.contains(file.path.as_path()))
        {
            continue;
        }
        let removed = if request.dry_run {
            without_lock_wait(|| {
                candidate_binding(boundary, &request.project.id, store, file, None)
            })
            .map(|candidate| candidate.is_some())
        } else {
            without_lock_wait(|| remove_candidate(state, boundary, request, store, file, &budget))
        };
        match removed {
            Ok(true) => {
                bytes -= file.size;
                if let Some(removable) = &mut removable_bytes {
                    *removable -= file.size;
                }
                removed_count += 1;
                gone[index] = true;
                successor = files.get(index + 1).map(File::name);
            }
            Ok(false) => {}
            Err(error) if timed_out(&error) => break,
            Err(error) => return Err(error),
        }
        if checkpoint {
            std::thread::yield_now();
        }
    }
    // Over the size cap the oldest removable replies go first, over the
    // whole set and not from the saved mark on: whatever a pass leaves
    // behind — by the bound or by its time budget half way — is newer
    // than what went. The dry run has no mark and starts at the oldest,
    // so it describes what the live pass removes.
    if removable_bytes.is_some_and(|removable| removable > cap) {
        for (index, file) in files.iter().enumerate() {
            if removable_bytes.is_none_or(|removable| removable <= cap)
                || budget.remaining().is_zero()
            {
                break;
            }
            if gone[index] {
                continue;
            }
            if protections
                .as_ref()
                .is_some_and(|paths| paths.contains(file.path.as_path()))
            {
                continue;
            }
            let removed = if request.dry_run {
                without_lock_wait(|| {
                    candidate_binding(boundary, &request.project.id, store, file, None)
                })
                .map(|candidate| candidate.is_some())
            } else {
                without_lock_wait(|| {
                    remove_candidate(state, boundary, request, store, file, &budget)
                })
            };
            match removed {
                Ok(true) => {
                    bytes -= file.size;
                    if let Some(removable) = &mut removable_bytes {
                        *removable -= file.size;
                    }
                    removed_count += 1;
                    gone[index] = true;
                }
                Ok(false) => {}
                Err(error) if timed_out(&error) => break,
                Err(error) => return Err(error),
            }
            if checkpoint {
                std::thread::yield_now();
            }
        }
    }
    let kept = files.len() as u64 - removed_count;
    bump(&mut split.kept, class, kept)?;
    if removed_count != 0 {
        bump(&mut split.removed, class, removed_count)?;
    }
    if checkpoint {
        // Only a full inventory can establish why the size limit can't be met.
        // Recompute from live protections so closing a task makes files eligible again.
        let cap_protected = if complete {
            protected_bytes.map_or(was_over_cap, |protected| {
                protected > 0
                    && bytes > cap
                    && removable_bytes.is_some_and(|removable| removable <= cap)
            })
        } else {
            was_over_cap
        };
        // Files already deleted stay counted; only the cursor save
        // defers, so the next pass rescans from the previous mark.
        match without_lock_wait(|| {
            save_position(
                global,
                &request.project.id,
                mark.as_ref(),
                last.or(previous_name),
                if last.is_some() {
                    successor
                } else {
                    previous_successor
                },
                cap_protected,
            )
        }) {
            Ok(()) => {}
            Err(error) if timed_out(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(split)
}
