//! A review turn can leave a repair, but the directory it ran in is disposable.

use std::{collections::BTreeSet, io::Read, time::Duration};

use sha2::{Digest, Sha256};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_state_ports::{
    filesystem::FilesystemBoundary,
    store::{StorePort, project_command},
};

use super::archive_copy::{CopyReplay, create_copy};
use super::base_manifest::{ManifestFile, read_base_manifest};
use super::instructions::{ReviewInstructions, protects_alias, valid_oid};
use super::*;
use crate::review_assign::instruction_files;
use crate::review_assign::lifecycle::{
    copy_budget, copy_value, finish_projection, policy, string, task, worker,
};
use crate::review_record::{line_diff::unified_diff, patch_max_bytes};
use wefton_code_index::exclusions::ExclusionEngine;

pub(super) const TURN: &str = "review_copy_turn";
const FINISHED: &str = "review_copy_finished";
const NOTICE: &str = "review_copy_restart_notice";
const FILE_BYTES: usize = 1024 * 1024;
const CAPTURE_BYTES: usize = 64 * FILE_BYTES;
const CAPTURE_ENTRIES: usize = 50_000;
const CAPTURE_SECONDS: u64 = 10;
const NAMED: usize = 20;
const FILE_COUNT_LIMIT: (&str, &str) = ("changed-file count limit", "變更檔案數量上限");

struct Assignment<'a> {
    project: &'a str,
    reviewer: &'a str,
    task: &'a str,
    request: &'a str,
    turn: &'a str,
    revision: u64,
}

impl<'a> Assignment<'a> {
    fn new(work: &'a WorkIdentity, request: &'a str, revision: u64) -> Result<Self, WeftonError> {
        let [task] = work.task_ids.as_slice() else {
            return Err(changed_source());
        };
        Ok(Self {
            project: &work.project_id,
            reviewer: &work.agent_id,
            task,
            request,
            turn: work
                .turn_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .ok_or_else(changed_source)?,
            revision,
        })
    }

    fn attachment<'b>(&self, row: &'b StoredRecord) -> Result<&'b JsonValue, WeftonError> {
        launch_copy_attachment(&row.fields, self.reviewer, self.revision, self.request)
    }

    fn binding(
        &self,
        store: &dyn StorePort,
        copy: &ReviewCopy,
    ) -> Result<StoredRecord, WeftonError> {
        let name = copy
            .root_dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(changed_source)?;
        store
            .get(
                binding::COLLECTION,
                &binding::binding_id(self.project, name),
            )?
            .filter(|bound| {
                string(&bound.fields, "task_id") == Some(self.task)
                    && string(&bound.fields, "request_id").is_none_or(|id| id == self.request)
            })
            .ok_or_else(changed_source)
    }
}

/// Refresh just the displayed row, without consuming a turn or changing
/// an assignment. When its binding has gone, the old text stays withheld.
pub fn project_task_view(copies: &ReviewCopies, row: &mut StoredRecord) {
    let cached = row.fields.remove("diffText");
    omit_cached_patches(&mut row.fields);
    let Some(cached) = cached else { return };
    let Ok(data) = copies._state.filesystem().bound_data_root() else {
        return;
    };
    let Ok(guard) = instruction_files::policy_for(&data) else {
        return;
    };
    let fingerprint = guard.policy_fingerprint();
    if string(&row.fields, instruction_files::POLICY) == Some(fingerprint) {
        row.fields.insert("diffText".into(), cached);
        return;
    }
    let Some(attached) = row.fields.get("reviewCopy") else {
        return;
    };
    let Ok(copy) = parse_stored_copy(attached) else {
        return;
    };
    let Ok((_, bound)) = binding::verify_copy_binding(
        copies._state.as_ref(),
        &copies._project_id,
        &row.id,
        &copy,
        None,
    ) else {
        return;
    };
    if let Ok(material) = TurnMaterial::build(copies, row, &copy, &bound, &guard)
        && instruction_files::require_policy(&data, Some(fingerprint)).is_ok()
    {
        material
            .changes
            .update_task(row, &material.projection, &copy, fingerprint);
    }
}

pub fn review_round_preview(
    copies: &ReviewCopies,
    work: &WorkIdentity,
    request: &str,
    revision: u64,
) -> Result<Option<String>, WeftonError> {
    let assignment = Assignment::new(work, request, revision)?;
    if assignment.project != copies._project_id {
        return Err(changed_source());
    }
    let store = owner_store(copies)?;
    let row = task(store, assignment.project, assignment.task)?;
    let copy = parse_stored_copy(assignment.attachment(&row)?)?;
    let bound = assignment.binding(store, &copy)?;
    let tip = string(&bound.fields, "reviewed_oid")
        .filter(|oid| valid_oid(oid))
        .ok_or_else(changed_source)?;
    let data = copies._state.filesystem().bound_data_root()?;
    let guard = instruction_files::policy_for(&data)?;
    if !binding::projection_current(&bound, &row, guard.policy_fingerprint()) {
        return Err(changed_source());
    }
    let preview = crate::review_assign::converge::turn_preview(
        copies,
        &row,
        &copy.isolation.source,
        tip,
        &guard,
    )?;
    instruction_files::require_policy(&data, Some(guard.policy_fingerprint()))?;
    Ok(preview)
}

/// Publish the fresh attachment in one command. The launch boundary spends
/// it before the sandbox can see it.
pub fn prepare_review_copy_turn(
    copies: &ReviewCopies,
    work: &WorkIdentity,
    request: &str,
    revision: u64,
) -> Result<Option<String>, WeftonError> {
    let assignment = Assignment::new(work, request, revision)?;
    let store = owner_store(copies)?;
    if assignment.project != copies._project_id {
        return Err(changed_source());
    }
    project_command(store, assignment.project, true, || {
        let row = task(store, assignment.project, assignment.task)?;
        let attached = assignment.attachment(&row)?;
        let old = parse_stored_copy(attached)?;
        if old.reviewer_agent_id != assignment.reviewer || old.report_revision != revision {
            return Err(changed_source());
        }
        let part = crate::review::parts::parts_manifest_present(&row.fields);
        let (_, bound) = binding::verify_copy_binding(
            copies._state.as_ref(),
            assignment.project,
            assignment.task,
            &old,
            part.then_some(request),
        )
        .map_err(mark_copy_start_refusal)?;
        if string(&bound.fields, "request_id").is_some_and(|id| id != request) {
            return Err(changed_source());
        }
        let data = copies._state.filesystem().bound_data_root()?;
        let guard = instruction_files::policy_for(&data)?;
        let fingerprint = guard.policy_fingerprint();
        let changed = !binding::projection_current(&bound, &row, fingerprint);
        if bound.fields.contains_key(TURN) || changed {
            crate::review_assign::lifecycle::require_report(&row)?;
            let material = TurnMaterial::build(copies, &row, &old, &bound, &guard)?;
            let (fresh, mut notice) =
                remake(copies, &assignment, &row, &old, &bound, &material, &guard)?;
            if changed {
                notice.push_str("\nThe protected file list changed. Use the new copy and its patches. / 受保護檔案清單已變更，請使用新的副本和差異檔。");
            }
            let fresh_value = copy_value(&fresh);
            store.update("tasks", &row.id, Some(row.version), &mut |current| {
                if assignment.attachment(current)? != attached {
                    return Err(changed_source());
                }
                material
                    .changes
                    .update_task(current, &material.projection, &fresh, fingerprint);
                if current.fields.get("reviewCopy") == Some(attached) {
                    current
                        .fields
                        .insert("reviewCopy".into(), fresh_value.clone());
                }
                if part
                    && let Some(JsonValue::Object(parts)) = current.fields.get_mut("reviewParts")
                {
                    for part in parts.values_mut().filter_map(|part| match part {
                        JsonValue::Object(fields)
                            if string(fields, "request") == Some(request)
                                && string(fields, "reviewer") == Some(assignment.reviewer) =>
                        {
                            Some(fields)
                        }
                        _ => None,
                    }) {
                        part.insert("copy".into(), fresh_value.clone());
                        part.insert("copyDir".into(), s(&fresh.dir.to_string_lossy()));
                    }
                }
                Ok(None)
            })?;
            if changed {
                for line in wefton_contracts::review_wait::unreviewed_sentences(
                    &task(store, assignment.project, assignment.task)?.fields,
                ) {
                    notice.push('\n');
                    notice.push_str(&line);
                }
            }
            if let Some(line) = task(store, assignment.project, assignment.task)?
                .fields
                .get(wefton_contracts::review_wait::OMITTED_FILES_FIELD)
                .and_then(wefton_contracts::review_wait::HiddenFact::from_json)
                .map(|fact| wefton_contracts::review_wait::hidden_notice_for_reviewer(&fact))
            {
                notice.push('\n');
                notice.push_str(&line);
            }
            let copies = copies.clone();
            store.after_commit(Box::new(move || {
                if let Err(error) = remove_review_copy(&copies, &old, CopyRemovalReason::Reassigned)
                {
                    wefton_foundation::eprintln_clean!("Review copy cleanup: {}", error.message);
                }
            }));
            let next = assignment.binding(store, &fresh)?;
            store.update(
                binding::COLLECTION,
                &next.id,
                Some(next.version),
                &mut |row| {
                    row.fields.insert(NOTICE.into(), s(&notice));
                    Ok(None)
                },
            )?;
            Ok(Some(notice))
        } else {
            Ok(string(&bound.fields, NOTICE).map(str::to_owned))
        }
    })
}

pub(super) fn spend(row: &mut StoredRecord, work: &WorkIdentity) -> Result<(), WeftonError> {
    let turn = work
        .turn_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(changed_source)?;
    if row.fields.contains_key(TURN) {
        return Err(changed_source());
    }
    row.fields.insert(TURN.into(), s(turn));
    Ok(())
}

/// Allow the next turn to capture a repair after a final answer or a recorded
/// provider hold. Capture also checks that the matching sandbox is gone.
pub fn finish_review_copy_turn(
    copies: &ReviewCopies,
    work: &WorkIdentity,
    request: &str,
    revision: u64,
) -> Result<(), WeftonError> {
    let assignment = Assignment::new(work, request, revision)?;
    let store = owner_store(copies)?;
    if assignment.project != copies._project_id {
        return Err(changed_source());
    }
    let task = task(store, assignment.project, assignment.task)?;
    let copy = parse_stored_copy(assignment.attachment(&task)?)?;
    let bound = assignment.binding(store, &copy)?;
    if string(&bound.fields, TURN) != Some(assignment.turn) {
        return Err(changed_source());
    }
    store.update(
        binding::COLLECTION,
        &bound.id,
        Some(bound.version),
        &mut |row| {
            row.fields.insert(FINISHED.into(), JsonValue::Bool(true));
            Ok(None)
        },
    )?;
    Ok(())
}

/// No derived text is read from an earlier scratch or packet. The binding
/// pins the source and both endpoints even if the worker has since moved.
pub(super) struct TurnMaterial {
    tip: String,
    base: Option<String>,
    pub(super) projection: ReviewInstructions,
    changes: crate::review_assign::changed_files::PreparedChanges,
}

impl TurnMaterial {
    pub(super) fn build(
        copies: &ReviewCopies,
        task: &StoredRecord,
        copy: &ReviewCopy,
        bound: &StoredRecord,
        guard: &Arc<ExclusionEngine>,
    ) -> Result<Self, WeftonError> {
        let Some(JsonValue::Object(descriptor)) =
            string(&bound.fields, "descriptor").and_then(parse_json_text)
        else {
            return Err(changed_source());
        };
        let tip = string(&descriptor, "commit")
            .filter(|oid| valid_oid(oid) && Some(*oid) == string(&bound.fields, "reviewed_oid"))
            .ok_or_else(changed_source)?;
        let base = string(&descriptor, "base");
        if base.is_some_and(|value| !valid_oid(value)) {
            return Err(changed_source());
        }
        let runner = copies._git.as_deref().ok_or_else(changed_source)?;
        #[cfg(windows)]
        let candidate_git = super::archive_copy::WindowsReviewGit::new(
            copies._state.clone(),
            copies._project_id.clone(),
            task.id.clone(),
        );
        #[cfg(windows)]
        let runner: &dyn wefton_execution_ports::process::GitRunPort =
            if task.fields.contains_key("winCandidate") {
                &candidate_git
            } else {
                runner
            };
        let source = &copy.isolation.source;
        let mut pinned = task.clone();
        pinned.fields.insert("tip".into(), s(tip));
        let mut seat = worker(owner_store(copies)?, &copies._project_id, &pinned)?;
        seat.fields.insert(
            "worktree".into(),
            s(source.to_str().ok_or_else(changed_source)?),
        );
        let mut instructions =
            instruction_files::pinned(copies, runner, &pinned, source, base, tip, guard)?;
        let (changes, _) = finish_projection(
            copies,
            runner,
            &pinned,
            &seat,
            tip,
            guard,
            &mut instructions,
        )?;
        Ok(Self {
            tip: tip.into(),
            base: base.map(str::to_owned),
            projection: instructions.projection,
            changes,
        })
    }
}

fn remake(
    copies: &ReviewCopies,
    assignment: &Assignment<'_>,
    task: &StoredRecord,
    old: &ReviewCopy,
    bound: &StoredRecord,
    material: &TurnMaterial,
    guard: &ExclusionEngine,
) -> Result<(ReviewCopy, String), WeftonError> {
    let fs = copies._state.filesystem();
    let elapsed = copies._clock.elapsed_origin();
    let mut repair = if bound.fields.get(FINISHED) == Some(&JsonValue::Bool(true)) {
        let settings = crate::review_record::repair_settings(copies._state.as_ref(), task)?;
        let limits = (
            settings.repair_files as usize,
            settings.repair_lines as usize,
        );
        Repair::capture(fs, old, bound, guard, limits, &|| {
            elapsed() < Duration::from_secs(CAPTURE_SECONDS)
        })
        .ok()
    } else {
        None
    };
    let mut apply = |destination: &dyn FilesystemBoundary| {
        if let Some(repair) = &mut repair {
            repair.apply(destination)?;
        }
        Ok(())
    };
    let fresh = create_copy(
        copies,
        &CreateCopyRequest {
            data_dir: fs.bound_data_root()?,
            worktree: old.isolation.source.clone(),
            task_id: assignment.task.into(),
            reviewer_agent_id: assignment.reviewer.into(),
            report_revision: assignment.revision,
            max_bytes: copy_budget(
                copies._state.as_ref(),
                task,
                &policy(copies._state.as_ref(), assignment.project)?,
            )?,
        },
        Some(&material.tip),
        Some(assignment.request),
        &material.projection,
        material.base.as_deref(),
        Some(CopyReplay { apply: &mut apply }),
    )?;
    if bound.fields.get("source_identity")
        != Some(&binding::identity_value(&fresh.isolation.source_identity))
    {
        return Err(changed_source());
    }
    let notice = repair.map_or_else(
        || "Review restarted from the reported commit alone. No repair could be captured. / 已從回報的提交重新開始審查，沒有可保留的修補。".into(),
        |repair| repair.notice(),
    );
    Ok((fresh, notice))
}

fn eligible(path: &str) -> bool {
    !protects_alias(path)
        && !matches!(path, "TASK_REPORT" | "TASK_REPORT.md")
        && !path.contains(['\n', '\r', '\0'])
        && (!cfg!(windows) || !path.contains('\\'))
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

struct Repair {
    edits: Vec<(String, ManifestFile, Vec<u8>)>,
    omitted: Vec<String>,
    omitted_count: usize,
    limits: BTreeSet<(&'static str, &'static str)>,
    unexamined: usize,
    max_files: usize,
    max_lines: usize,
}

fn compare_tracked(
    file: impl Read,
    base_size: u64,
    time_left: &dyn Fn() -> bool,
) -> std::io::Result<Option<(u64, String)>> {
    let mut file = file.take(base_size.max(FILE_BYTES as u64).saturating_add(1));
    let mut hash = Sha256::new();
    let mut block = [0; 64 * 1024];
    let mut size = 0;
    while time_left() {
        let count = file.read(&mut block)?;
        if count == 0 {
            let digest = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            return Ok(Some((size, digest)));
        }
        size += count as u64;
        hash.update(&block[..count]);
    }
    Ok(None)
}

impl Repair {
    fn omit(&mut self, path: &str) {
        self.omitted_count += 1;
        if self.omitted.len() < NAMED {
            self.omitted.push(path.chars().take(160).collect());
        }
    }

    fn capture(
        fs: &dyn FilesystemPort,
        old: &ReviewCopy,
        bound: &StoredRecord,
        guard: &ExclusionEngine,
        (max_files, max_lines): (usize, usize),
        time_left: &dyn Fn() -> bool,
    ) -> Result<Self, WeftonError> {
        #[cfg(target_os = "linux")]
        let _turn = binding::lock_scratch(fs, &old.tmp_dir, bound)?;
        #[cfg(windows)]
        if !super::windows_run::closed_for_repair(bound) {
            return Err(changed_source());
        }
        let manifest = read_base_manifest(fs, &old.root_dir)?
            .filter(|manifest| manifest.source == old.isolation.source)
            .ok_or_else(changed_source)?;
        let source = acquire_directory(fs, &old.dir)?;
        if bound.fields.get("copy_identity") != Some(&binding::identity_value(&source.identity())) {
            return Err(changed_source());
        }
        #[cfg(target_os = "linux")]
        source.verify_private_root()?;
        let mut repair = Self {
            edits: Vec::new(),
            omitted: Vec::new(),
            omitted_count: 0,
            limits: BTreeSet::new(),
            unexamined: 0,
            max_files,
            max_lines,
        };
        if manifest.truncated {
            repair.limits.insert((
                "base manifest inventory limit (all repairs left out)",
                "基準清單項目上限，已略過所有修補",
            ));
            source.close()?;
            return Ok(repair);
        }
        let mut remaining = CAPTURE_BYTES;
        let total = manifest.files.len();
        for (index, (path, base)) in manifest.files.into_iter().enumerate() {
            // Only names from the host's manifest are opened. An untracked
            // tree (including a build or a link to a folder) is never walked.
            if index == CAPTURE_ENTRIES {
                repair
                    .limits
                    .insert(("50,000-entry repair scan limit", "修補掃描的 50,000 項上限"));
                repair.unexamined = total - index;
                break;
            }
            if !eligible(&path)
                || crate::review_assign::changed_files::is_protected(
                    guard,
                    &old.isolation.source,
                    &path,
                )
                .is_some()
            {
                continue;
            }
            let relative = Path::new(&path);
            let comparison = source
                .open_read(relative)
                .ok()
                .and_then(|file| compare_tracked(file, base.size, time_left).ok());
            let (size, digest) = match comparison {
                Some(Some(value)) => value,
                _ if !time_left() => {
                    repair
                        .limits
                        .insert(("10-second repair scan limit", "修補掃描的 10 秒上限"));
                    repair.unexamined = total - index;
                    break;
                }
                _ => {
                    repair.omit(&path);
                    continue;
                }
            };
            if size == base.size && digest == base.sha256 {
                continue;
            }
            let limit = if size.max(base.size) > FILE_BYTES as u64 {
                Some(("1 MiB per-file repair limit", "單一修補檔案的 1 MiB 上限"))
            } else if size > remaining as u64 {
                Some((
                    "64 MiB changed-file capture limit",
                    "擷取變更檔案的 64 MiB 上限",
                ))
            } else if repair.edits.len() >= repair.max_files {
                Some(FILE_COUNT_LIMIT)
            } else {
                None
            };
            if let Some(limit) = limit {
                repair.limits.insert(limit);
                repair.omit(&path);
                continue;
            }
            let Ok(bytes) = source.read_bounded(relative, size as usize) else {
                repair.omit(&path);
                continue;
            };
            if bytes.len() as u64 != size
                || wefton_foundation::sha256_hex(&bytes) != digest
                || bytes.contains(&0)
                || std::str::from_utf8(&bytes).is_err()
            {
                repair.omit(&path);
                continue;
            }
            remaining -= bytes.len();
            repair.edits.push((path, base, bytes));
        }
        source.close()?;
        Ok(repair)
    }

    fn apply(&mut self, destination: &dyn FilesystemBoundary) -> Result<(), WeftonError> {
        let mut lines = self.max_lines;
        let mut bytes = patch_max_bytes();
        for (path, base, after) in std::mem::take(&mut self.edits) {
            let relative = Path::new(&path);
            if !eligible(&path) {
                self.omit(&path);
                continue;
            }
            let identity = destination
                .stat(relative)?
                .filter(|entry| entry.kind == EntryKind::File)
                .ok_or_else(changed_source)?;
            let before = destination.read_bounded(relative, FILE_BYTES)?;
            if wefton_foundation::sha256_hex(&before) != base.sha256 {
                return Err(changed_source());
            }
            let diff = std::str::from_utf8(&before)
                .ok()
                .filter(|_| !before.contains(&0))
                .zip(std::str::from_utf8(&after).ok())
                .and_then(|(before, after)| unified_diff(&path, before, after, self.max_lines + 1));
            let Some(diff) =
                diff.filter(|diff| diff.budget_lines(&path) <= lines && diff.text.len() <= bytes)
            else {
                self.limits
                    .insert(("patch size or changed-line limit", "修補大小或變更行數上限"));
                self.omit(&path);
                continue;
            };
            lines -= diff.budget_lines(&path);
            bytes -= diff.text.len();
            let mut file =
                destination.acquire_owned(relative, &identity, "review repair replay")?;
            file.write(&after, base.mode.unwrap_or(0o600))?;
            super::instructions::sync_material(file)?;
        }
        Ok(())
    }

    fn notice(self) -> String {
        use wefton_foundation::redact::{held_value_registry, scrub_secrets};
        let held = held_value_registry();
        let names = self
            .omitted
            .iter()
            .map(|path| format!("\"{}\"", scrub_secrets(path, &held).escape_debug()))
            .collect::<Vec<_>>();
        let mut notice = "Review restarted in a fresh copy. Only eligible tracked text repairs carried over. Instruction files, settings, links, special files and untracked files were excluded from the repair. / 審查已在新副本重新開始，只保留符合條件的追蹤文字修補。".to_owned();
        for (limit, zh) in self.limits {
            notice.push_str(&format!(" Reached the {limit}. / 已達{zh}。"));
        }
        if self.unexamined != 0 {
            notice.push_str(&format!(
                " {0} tracked paths were left unexamined, and any repairs in them were left out. / 有 {0} 個追蹤路徑未檢查，其中的修補均已略過。",
                self.unexamined
            ));
        }
        if !names.is_empty() {
            notice.push_str(&format!(
                " Paths left out / 已略過的路徑：{}",
                names.join(", ")
            ));
            if self.omitted_count > names.len() {
                notice.push_str(&format!(" (+{})", self.omitted_count - names.len()));
            }
        }
        notice
    }
}

#[cfg(all(test, unix))]
#[test]
fn restart_keeps_literal_backslashes_in_tracked_names() {
    assert!(eligible(r"src/part:one\two"));
    assert!(!eligible(r"src/../part:one\two"));
}

#[cfg(test)]
#[test]
fn restart_explains_limits_and_unexamined_paths_in_both_languages() {
    let repair = Repair {
        edits: Vec::new(),
        omitted: Vec::new(),
        omitted_count: 0,
        limits: BTreeSet::from([FILE_COUNT_LIMIT]),
        unexamined: 7,
        max_files: 1,
        max_lines: 1,
    };
    let notice = repair.notice();
    for phrase in [
        "Reached the changed-file count limit",
        "已達變更檔案數量上限",
        "7 tracked paths",
        "7 個追蹤路徑未檢查",
    ] {
        assert!(notice.contains(phrase), "{notice}");
    }
}
