//! An age bound on the dispatcher journals (SOAK): telemetry and overdue
//! rows older than their own project's run-log window go away, and plans
//! keep only their newest row per plan id, which is all `read_plans` ever
//! sees. There is deliberately NO size eviction: a row inside its project's
//! window, a row that cannot be read, a row with no time stamp, and any row
//! of a plan that is still `launching`, `launched` or `reviewing` is kept,
//! whatever the file size. Rows the prune drops are folded into
//! `telemetry-summary.json` first, so the lifetime totals `dispatch
//! telemetry` reports survive their rows; the per-task first-pass rate is
//! computed over the retained rows only and says so. Lines that cannot be
//! parsed or carry no stamp stay byte-identical: the prune never destroys
//! what it cannot judge. Runs under the same data-directory lock as every
//! append.
use std::collections::BTreeMap;
use std::path::Path;

use super::{ErrorCode, failure, io_failure, now_ms};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::retention_dir::RetentionDir;

const TELEMETRY: &str = "telemetry.jsonl";
const SUMMARY: &str = "telemetry-summary.json";

/// Per-project cutoffs for one prune pass: every row is judged against its
/// own project's window, and rows without a project (or from an unknown
/// one) against the widest window of all projects. A project's limits only
/// ever delete that project's rows; global data answers to the widest.
#[derive(Debug, Clone, Default)]
pub(crate) struct JournalCutoffs {
    pub widest_ms: u64,
    pub by_project: BTreeMap<String, u64>,
}

impl JournalCutoffs {
    pub(crate) fn cutoff_for(&self, row: &serde_json::Value) -> u64 {
        row.get("project_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| self.by_project.get(id))
            .copied()
            .unwrap_or(self.widest_ms)
    }
}

/// Journals are never deleted for size; above this many bytes `wefton
/// doctor` and maintenance only SAY the size and which project holds most
/// of it, in both languages. Age is the only thing that removes a row.
pub(crate) const JOURNAL_SIZE_REPORT_BYTES: u64 = 64 * 1024 * 1024;

/// Plan rows of a plan that still needs its reservation: conflict checks
/// (`workers.rs`) and plan lookup read these rows, so the prune never
/// touches any version of such a plan, whatever its age.
const ACTIVE_PLAN_STATUSES: [&str; 3] = ["launching", "launched", "reviewing"];

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct JournalPruneReport {
    pub telemetry_pruned: usize,
    pub telemetry_kept: usize,
    pub overdue_pruned: usize,
    pub overdue_kept: usize,
    pub plans_pruned: usize,
    pub plans_kept: usize,
}

impl JournalPruneReport {
    pub(crate) fn pruned(&self) -> u64 {
        (self.telemetry_pruned + self.overdue_pruned + self.plans_pruned) as u64
    }

    pub(crate) fn kept(&self) -> u64 {
        (self.telemetry_kept + self.overdue_kept + self.plans_kept) as u64
    }
}

#[cfg(test)]
pub(crate) fn prune_dispatcher_journals(
    data_dir: &Path,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
) -> Result<JournalPruneReport, WeftonError> {
    let root = RetentionDir::open(data_dir).map_err(io_failure)?;
    match root.dir("dispatcher") {
        Ok(dir) => prune_pinned(&root, &dir, cutoffs, dry_run),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(JournalPruneReport::default())
        }
        Err(error) => Err(io_failure(error)),
    }
}

pub(crate) fn prune_pinned(
    root: &RetentionDir,
    dir: &RetentionDir,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
) -> Result<JournalPruneReport, WeftonError> {
    root.file().lock().map_err(io_failure)?;
    let _lock = DispatchLock(root.file());
    // Check the whole dispatcher part before rewriting any of its files.
    for name in [SUMMARY, TELEMETRY, "overdue.jsonl", "plans.jsonl"] {
        match dir.regular(name) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    let mut summary = SummaryFold::decode(read_optional(dir, SUMMARY)?.as_deref())?;
    let (telemetry_pruned, telemetry_kept) = prune_telemetry(dir, cutoffs, dry_run, &mut summary)?;
    let (overdue_pruned, overdue_kept) = prune_stamped(dir, cutoffs, dry_run)?;
    let (plans_pruned, plans_kept) = prune_plans_in(dir, "plans.jsonl", cutoffs, dry_run)?;
    Ok(JournalPruneReport {
        telemetry_pruned,
        telemetry_kept,
        overdue_pruned,
        overdue_kept,
        plans_pruned,
        plans_kept,
    })
}

struct DispatchLock<'a>(&'a std::fs::File);

impl Drop for DispatchLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn read_optional(dir: &RetentionDir, name: &str) -> Result<Option<Vec<u8>>, WeftonError> {
    match dir.read(name) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_failure(error)),
    }
}

/// Drop rows stamped older than their own project's cutoff; rows without
/// the stamp, blank lines and lines that are not JSON stay byte-identical.
/// Used for journals with no lifetime fold (overdue lines).
fn prune_stamped(
    dir: &RetentionDir,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
) -> Result<(usize, usize), WeftonError> {
    let name = "overdue.jsonl";
    let Some(bytes) = read_optional(dir, name)? else {
        return Ok((0, 0));
    };
    let mut kept_lines: Vec<&[u8]> = Vec::new();
    let mut dropped = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        let old = serde_json::from_slice::<serde_json::Value>(line)
            .ok()
            .filter(|row| {
                row.get("observed_at_ms")
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|at| at < cutoffs.cutoff_for(row))
            });
        if old.is_some() {
            dropped += 1;
        } else {
            kept_lines.push(line);
        }
    }
    rewrite(dir, name, &kept_lines, dropped, dry_run)?;
    Ok((dropped, kept_lines.len()))
}

/// Fold-generation marker embedded in the telemetry journal on every
/// rewrite that drops rows. Readers (`journal.rs`) skip it; the prune uses
/// it to tell a completed fold from a crashed one.
pub(crate) const FOLD_MARKER_KIND: &str = "wefton-fold-generation";

/// Telemetry rows older than their own project's window fold into the
/// summary and leave the journal; everything else stays, whatever the
/// file size. The summary is written and synced BEFORE the journal is
/// rewritten, so a crash in between leaves the rows in place and the next
/// pass skips the ones the summary already counts (matched by line key
/// while its generation runs ahead of the journal marker's).
fn prune_telemetry(
    dir: &RetentionDir,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
    summary: &mut SummaryFold,
) -> Result<(usize, usize), WeftonError> {
    let Some(bytes) = read_optional(dir, TELEMETRY)? else {
        return Ok((0, 0));
    };
    let mut kept_lines: Vec<&[u8]> = Vec::new();
    let mut dropped: Vec<&[u8]> = Vec::new();
    let mut journal_generation = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        let Ok(row) = serde_json::from_slice::<serde_json::Value>(line) else {
            kept_lines.push(line);
            continue;
        };
        if row.get("kind").and_then(serde_json::Value::as_str) == Some(FOLD_MARKER_KIND) {
            journal_generation = row
                .get("generation")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                .max(journal_generation);
            continue;
        }
        let old = row
            .get("recorded_at_ms")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|at| at < cutoffs.cutoff_for(&row));
        if old {
            dropped.push(line);
        } else {
            kept_lines.push(line);
        }
    }
    if dropped.is_empty() {
        return Ok((0, kept_lines.len()));
    }
    let mut pending = summary.pending_keys(journal_generation);
    // A wider window may now retain rows from the interrupted fold. Keep
    // its generation pending until those rows can leave the journal.
    if kept_lines.iter().any(|line| pending.take(&fold_keys(line))) {
        return Ok((0, kept_lines.len() + dropped.len()));
    }
    if dry_run {
        return Ok((dropped.len(), kept_lines.len()));
    }
    if summary.generation <= journal_generation {
        summary.folded_keys.clear();
    }
    for line in &dropped {
        if !pending.take(&fold_keys(line)) {
            summary.add(line);
        }
    }
    if summary.dirty {
        summary.generation = summary.generation.max(journal_generation) + 1;
        summary.store(dir)?;
    }
    let pruned = dropped.len();
    let marker = format!(
        "{{\"kind\":\"{FOLD_MARKER_KIND}\",\"generation\":{}}}\n",
        summary.generation
    );
    let marker_bytes = marker.into_bytes();
    let mut kept: Vec<&[u8]> = kept_lines;
    kept.push(&marker_bytes);
    rewrite_raw(dir, TELEMETRY, &kept)?;
    // The fold marker is bookkeeping, not a kept row.
    Ok((pruned, kept.len() - 1))
}

/// Keep the newest row per plan id: `read_plans` folds rows into a map with
/// last-row-wins, so older versions change nothing. Of the newest row, an
/// active plan (`launching`, `launched`, `reviewing`) is never pruned,
/// whatever its age; a finished plan's newest row stays for its project's
/// window and goes only when older (a newest row with no stamp is kept).
/// Rows without a plan id and lines that are not JSON stay.
#[cfg(test)]
pub(crate) fn prune_plans(
    path: &Path,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
) -> Result<(usize, usize), WeftonError> {
    let dir = RetentionDir::open(path.parent().unwrap()).map_err(io_failure)?;
    prune_plans_in(
        &dir,
        path.file_name().unwrap().to_str().unwrap(),
        cutoffs,
        dry_run,
    )
}

fn prune_plans_in(
    dir: &RetentionDir,
    name: &str,
    cutoffs: &JournalCutoffs,
    dry_run: bool,
) -> Result<(usize, usize), WeftonError> {
    let Some(bytes) = read_optional(dir, name)? else {
        return Ok((0, 0));
    };
    let lines: Vec<&[u8]> = bytes.split_inclusive(|&byte| byte == b'\n').collect();
    let ids: Vec<Option<String>> = lines
        .iter()
        .map(|line| {
            serde_json::from_slice::<serde_json::Value>(line)
                .ok()
                .and_then(|row| {
                    row.get("plan_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
        })
        .collect();
    let mut newest: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (index, id) in ids.iter().enumerate() {
        if let Some(id) = id {
            newest.insert(id.as_str(), index);
        }
    }
    let last: std::collections::BTreeSet<usize> = newest.into_values().collect();
    let mut keep = Vec::new();
    let mut pruned = 0;
    for (index, line) in lines.iter().enumerate() {
        if ids[index].is_some() && !last.contains(&index) {
            pruned += 1;
            continue;
        }
        if last.contains(&index)
            && let Ok(row) = serde_json::from_slice::<serde_json::Value>(line)
        {
            let active = row
                .get("status")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|status| ACTIVE_PLAN_STATUSES.contains(&status));
            let old = !active
                && row
                    .get("updated_at_ms")
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|at| at < cutoffs.cutoff_for(&row));
            if old {
                pruned += 1;
                continue;
            }
        }
        keep.push(*line);
    }
    rewrite(dir, name, &keep, pruned, dry_run)?;
    Ok((pruned, keep.len()))
}

/// Lifetime counters for telemetry rows the prune has folded away, kept in
/// `dispatcher/telemetry-summary.json`. Pass and fail count review verdicts
/// only, like the optimiser table; attempts counts every folded row.
/// `generation` counts completed folds; `folded_keys` names the rows the
/// latest stored fold counted, so a crash between the summary write and
/// the journal rewrite folds each row once.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct SummaryFold {
    pub attempts: u64,
    pub pass: u64,
    pub fail: u64,
    pub inconclusive: u64,
    pub wall_seconds: u64,
    pub quota_sum: f64,
    pub quota_n: u64,
    pub cost_sum: f64,
    pub cost_n: u64,
    pub buckets: BTreeMap<String, SummaryBucket>,
    pub updated_at_ms: u64,
    pub(crate) generation: u64,
    pub(crate) folded_keys: Vec<String>,
    dirty: bool,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct SummaryBucket {
    pub attempts: u64,
    pub pass: u64,
    pub fail: u64,
    pub inconclusive: u64,
    pub wall_seconds: u64,
    pub quota_sum: f64,
    pub quota_n: u64,
    pub cost_sum: f64,
    pub cost_n: u64,
}

/// The bucket key starts with the project id, so a project-filtered answer
/// never counts another project's folded rows.
fn bucket_key(row: &serde_json::Value) -> String {
    let text = |key: &str| {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
    };
    let effort = row
        .get("effort")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unset");
    format!(
        "{}\0{}\0{}\0{}\0{}",
        row["project_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .unwrap_or(UNKNOWN_PROJECT),
        row.get("tier")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
        text("runtime"),
        text("model"),
        effort
    )
}

const UNKNOWN_PROJECT: &str = "unknown project";

/// Legacy keys contain just tier, runtime, model and effort.
pub(crate) fn bucket_parts(key: &str) -> (&str, &str, &str, &str, &str) {
    let mut parts = key.rsplit('\0');
    let effort = parts.next().unwrap_or("unset");
    let model = parts.next().unwrap_or("");
    let runtime = parts.next().unwrap_or("");
    let tier = parts.next().unwrap_or("");
    let project = parts
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(UNKNOWN_PROJECT);
    (project, tier, runtime, model, effort)
}

/// Stable identity of one folded journal line (FNV-1a over the raw bytes,
/// so a crash-recovery pass recognises the rows the summary already
/// counts even when they never left the journal).
fn fold_key(line: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in line {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

// An append can add a separator after an unterminated line in a
// journal left behind by a crash. Recognize that line with either ending.
pub(super) fn fold_keys(line: &[u8]) -> [String; 2] {
    [
        fold_key(line),
        fold_key(line.strip_suffix(b"\n").unwrap_or(line)),
    ]
}

#[derive(Default)]
pub(super) struct PendingKeys(BTreeMap<String, usize>);

impl PendingKeys {
    pub(super) fn take(&mut self, keys: &[String; 2]) -> bool {
        for key in keys {
            if let Some(count) = self.0.get_mut(key).filter(|count| **count > 0) {
                *count -= 1;
                return true;
            }
        }
        false
    }
}

impl SummaryFold {
    pub(super) fn pending_keys(&self, journal_generation: u64) -> PendingKeys {
        let mut pending = PendingKeys::default();
        if self.generation > journal_generation {
            for key in &self.folded_keys {
                *pending.0.entry(key.clone()).or_default() += 1;
            }
        }
        pending
    }

    pub(crate) fn load(path: &Path) -> Result<Self, WeftonError> {
        match std::fs::read(path) {
            Ok(bytes) => Self::decode(Some(&bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::decode(None),
            Err(error) => Err(io_failure(error)),
        }
    }

    fn decode(bytes: Option<&[u8]>) -> Result<Self, WeftonError> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| {
            failure(
                ErrorCode::IntegrityFailure,
                "telemetry summary is corrupt, repair or remove it before pruning / 遙測彙總檔損毀，清理前請先修復或移除",
                "dispatch_summary_corrupt",
            )
        })?;
        let mut fold = Self::default();
        let number = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        fold.attempts = number("attempts");
        fold.pass = number("pass");
        fold.fail = number("fail");
        fold.inconclusive = number("inconclusive");
        fold.wall_seconds = number("wall_seconds");
        fold.updated_at_ms = number("updated_at_ms");
        fold.generation = number("generation");
        if let Some(keys) = value
            .get("folded_keys")
            .and_then(serde_json::Value::as_array)
        {
            fold.folded_keys = keys
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(object) = value.get("buckets").and_then(serde_json::Value::as_object) {
            for (key, bucket) in object {
                let number = |name: &str| {
                    bucket
                        .get(name)
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                };
                let float = |name: &str| {
                    bucket
                        .get(name)
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(0.0)
                };
                fold.buckets.insert(
                    key.clone(),
                    SummaryBucket {
                        attempts: number("attempts"),
                        pass: number("pass"),
                        fail: number("fail"),
                        inconclusive: number("inconclusive"),
                        wall_seconds: number("wall_seconds"),
                        quota_sum: float("quota_sum"),
                        quota_n: number("quota_n"),
                        cost_sum: float("cost_sum"),
                        cost_n: number("cost_n"),
                    },
                );
            }
        }
        fold.quota_sum = value
            .get("quota_sum")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        fold.quota_n = number("quota_n");
        fold.cost_sum = value
            .get("cost_sum")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        fold.cost_n = number("cost_n");
        Ok(fold)
    }

    fn add(&mut self, line: &[u8]) {
        let Ok(row) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        let kind = row
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let verdict = row
            .get("verdict")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let review = kind == "review";
        self.attempts += 1;
        self.folded_keys.push(fold_key(line));
        let bucket = self.buckets.entry(bucket_key(&row)).or_default();
        bucket.attempts += 1;
        let wall = row
            .get("wall_seconds")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        self.wall_seconds += wall;
        bucket.wall_seconds += wall;
        if review {
            match verdict {
                "PASS" => {
                    self.pass += 1;
                    bucket.pass += 1;
                }
                "FAIL" => {
                    self.fail += 1;
                    bucket.fail += 1;
                }
                _ => {
                    self.inconclusive += 1;
                    bucket.inconclusive += 1;
                }
            }
        }
        if let Some(quota) = row.get("quota_pct").and_then(serde_json::Value::as_f64)
            && quota.is_finite()
        {
            self.quota_sum += quota;
            self.quota_n += 1;
            bucket.quota_sum += quota;
            bucket.quota_n += 1;
        }
        if let Some(cost) = row.get("cost_usd").and_then(serde_json::Value::as_f64)
            && cost.is_finite()
            && cost >= 0.0
        {
            self.cost_sum += cost;
            self.cost_n += 1;
            bucket.cost_sum += cost;
            bucket.cost_n += 1;
        }
        self.dirty = true;
    }

    fn store(&self, dir: &RetentionDir) -> Result<(), WeftonError> {
        if !self.dirty {
            return Ok(());
        }
        let buckets: serde_json::Map<String, serde_json::Value> = self
            .buckets
            .iter()
            .map(|(key, bucket)| {
                (
                    key.clone(),
                    serde_json::json!({
                        "attempts": bucket.attempts,
                        "pass": bucket.pass,
                        "fail": bucket.fail,
                        "inconclusive": bucket.inconclusive,
                        "wall_seconds": bucket.wall_seconds,
                        "quota_sum": bucket.quota_sum,
                        "quota_n": bucket.quota_n,
                        "cost_sum": bucket.cost_sum,
                        "cost_n": bucket.cost_n,
                    }),
                )
            })
            .collect();
        let value = serde_json::json!({
            "attempts": self.attempts,
            "pass": self.pass,
            "fail": self.fail,
            "inconclusive": self.inconclusive,
            "wall_seconds": self.wall_seconds,
            "quota_sum": self.quota_sum,
            "quota_n": self.quota_n,
            "cost_sum": self.cost_sum,
            "cost_n": self.cost_n,
            "buckets": buckets,
            "updated_at_ms": now_ms(),
            "generation": self.generation,
            "folded_keys": self.folded_keys,
        });
        // The value is built from numbers, strings and maps only.
        let bytes = serde_json::to_vec(&value).expect("summary value is primitive JSON");
        dir.replace(SUMMARY, &bytes).map_err(io_failure)
    }
}

/// Rewrite the journal with the kept lines through a temporary file and an
/// atomic rename, so a crash leaves the old journal or the new one, never a
/// mix. A stale temporary file from a crashed prune is removed first.
fn rewrite(
    dir: &RetentionDir,
    name: &str,
    keep: &[&[u8]],
    pruned: usize,
    dry_run: bool,
) -> Result<(), WeftonError> {
    if pruned == 0 || dry_run {
        return Ok(());
    }
    rewrite_raw(dir, name, keep)
}

fn rewrite_raw(dir: &RetentionDir, name: &str, keep: &[&[u8]]) -> Result<(), WeftonError> {
    let mut bytes = Vec::new();
    for (index, line) in keep.iter().enumerate() {
        bytes.extend_from_slice(line);
        if !line.ends_with(b"\n")
            && (index + 1 < keep.len() || serde_json::from_slice::<serde_json::Value>(line).is_ok())
        {
            bytes.push(b'\n');
        }
    }
    dir.replace(name, &bytes).map_err(io_failure)
}

/// How big the dispatcher journals are and which project holds most of
/// the bytes. Sizes come from the files; the per-project share is counted
/// only when the total is over the report threshold, in both languages.
#[derive(Debug, Default)]
pub(crate) struct JournalSizes {
    pub files: Vec<(String, u64)>,
    pub total: u64,
    pub top_project: Option<(String, u64)>,
}

pub(crate) fn journal_sizes(data_dir: &Path) -> JournalSizes {
    RetentionDir::open(data_dir)
        .and_then(|root| root.dir("dispatcher"))
        .map_or_else(
            |_| JournalSizes::default(),
            |dir| journal_sizes_pinned(&dir),
        )
}

pub(crate) fn journal_sizes_pinned(dir: &RetentionDir) -> JournalSizes {
    let mut sizes = JournalSizes::default();
    for name in ["telemetry.jsonl", "overdue.jsonl", "plans.jsonl"] {
        let bytes = dir
            .regular(name)
            .and_then(|file| file.metadata())
            .map(|meta| meta.len())
            .unwrap_or(0);
        sizes.files.push((name.into(), bytes));
        sizes.total += bytes;
    }
    if sizes.total < JOURNAL_SIZE_REPORT_BYTES {
        return sizes;
    }
    let mut by_project: BTreeMap<String, u64> = BTreeMap::new();
    for (name, _) in &sizes.files {
        let Ok(bytes) = dir.read(name) else {
            continue;
        };
        for line in bytes.split(|&byte| byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let project = serde_json::from_slice::<serde_json::Value>(line)
                .ok()
                .and_then(|row| {
                    row.get("project_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "(unscoped)".into());
            *by_project.entry(project).or_default() += line.len() as u64 + 1;
        }
    }
    sizes.top_project = by_project.into_iter().max_by_key(|(_, bytes)| *bytes);
    sizes
}

/// The bilingual size note when the journals are over the report
/// threshold; `None` below it. Nothing is ever deleted for size.
pub(crate) fn journal_size_note(sizes: &JournalSizes) -> Option<(String, String)> {
    if sizes.total < JOURNAL_SIZE_REPORT_BYTES {
        return None;
    }
    let mib = sizes.total / (1024 * 1024);
    let (top, top_mib) = sizes
        .top_project
        .as_ref()
        .map(|(id, bytes)| (id.clone(), bytes / (1024 * 1024)))
        .unwrap_or_else(|| ("(unknown)".into(), 0));
    Some((
        format!(
            "dispatcher journals hold {mib} MiB (over 64 MiB); most belongs to project {top} ({top_mib} MiB). Nothing is deleted for size; narrow that project's run-log window to age-prune it."
        ),
        format!(
            "派工日誌共 {mib} MiB（超過 64 MiB）；其中最多屬於專案 {top}（{top_mib} MiB）。不會因大小刪除任何內容；請縮小該專案的 run-log 保留天數，讓舊列按年齡清理。"
        ),
    ))
}
