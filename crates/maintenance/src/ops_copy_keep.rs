//! A seat's own copy of the project (an independent repository) and how it goes: first
//! what it holds is made safe in the project's repository under `refs/wefton/kept/`,
//! then the folder is removed without following any link out of it. Whatever cannot be
//! made safe keeps the copy.
//! 席位自己的專案副本（獨立儲存庫）的移除：先把其中的提交保存到專案儲存庫的
//! `refs/wefton/kept/`，再在不跟隨任何連結的情況下移除資料夾。凡是無法保存的，副本一律保留。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};
use wefton_execution_ports::bounded_run::{Elapsed, new_elapsed};
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

use super::host_error;
use crate::ops_retention_host::WorktreeKeptReason as Reason;

/// Build output and installed packages: made again by the next build. A
/// project's own list (`limits.retention.copy_build_folders`) adds to these.
const BUILD_FOLDERS: &[&str] = &[
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    "dist",
    "build",
];
/// How long a copy with other ignored files stays after its seat retired.
const IGNORED_STAYS: Duration = Duration::from_secs(7 * 86_400);
/// The first pass over a project only records; removal starts a day later.
const FIRST_PASS_WAITS: Duration = Duration::from_secs(86_400);
pub(crate) const KEPT_PREFIX: &str = "refs/wefton/kept/";
const KEPT_STAYS_SECS: u64 = 90 * 86_400;
const KEPT_MOST: usize = 100;
/// A large history takes long to bring over.
const LONG_MS: u64 = 600_000;
/// Copies removed per pass at most; the next pass goes on with the rest.
const REMOVALS_PER_PASS: usize = 8;
/// New removals stop starting this long into a pass; the next pass goes on.
const SWEEP_BUDGET: Duration = Duration::from_secs(120);
/// Tips kept per copy at most; more means the copy stays and doctor says why.
const KEEP_TIPS_MOST: usize = 512;
/// Ignored files named per copy at most; the count always covers all of them.
const IGNORED_NAMED_MOST: usize = 16;
/// The sweep record per project: entries kept per list at most.
const RECORD_REMOVED_MOST: usize = 16;
const RECORD_KEPT_MOST: usize = 32;
const RECORD_FAILED_MOST: usize = 16;
const RECORD_TOLD_MOST: usize = 128;

pub(super) struct SeatCopy<'a> {
    pub state: &'a dyn StatePorts,
    pub process: &'a dyn ProcessPort,
    pub root: &'a Path,
    pub path: &'a Path,
    /// The project record's value, for the reads and ref writes in the
    /// project's own repository. Reads in the copy itself run as
    /// wefton-made: the copy is no project repository.
    pub record: wefton_foundation::git_repo::GitRepo,
}

/// How much of this pass the sweep may still spend: a number of removals and
/// a span of time. Either running out defers the rest to the next pass. The
/// span is measured by a stopwatch from the ports layer, which owns the clock;
/// every wall-clock decision still uses the caller-supplied `now`.
pub(super) struct CopyBudget {
    left: usize,
    spent: Elapsed,
    budget: Duration,
}

impl CopyBudget {
    pub(super) fn default_pass() -> Self {
        Self::for_pass(REMOVALS_PER_PASS, SWEEP_BUDGET, new_elapsed())
    }

    fn for_pass(removals: usize, budget: Duration, spent: Elapsed) -> Self {
        Self {
            left: removals,
            spent,
            budget,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.left > 0 && (self.spent)() < self.budget
    }

    /// Take one removal: false when the number or the time is spent.
    pub(super) fn take(&mut self) -> bool {
        if !self.available() {
            return false;
        }
        self.left -= 1;
        true
    }
}

/// A project's own build folders add to the built-in ones. Read from the
/// stored or the effective policy alike; anything malformed is skipped, so a
/// bad setting never breaks the sweep (setting one rejects it first).
fn build_folders_of(policy: &JsonValue) -> Vec<String> {
    let mut folders: Vec<String> = BUILD_FOLDERS.iter().map(ToString::to_string).collect();
    let JsonValue::Object(policy) = policy else {
        return folders;
    };
    let Some(JsonValue::Object(limits)) = policy.get("limits") else {
        return folders;
    };
    let Some(JsonValue::Object(retention)) = limits.get("retention") else {
        return folders;
    };
    let Some(JsonValue::Array(extra)) = retention.get("copy_build_folders") else {
        return folders;
    };
    for name in extra {
        let JsonValue::String(name) = name else {
            continue;
        };
        let clean = name.trim();
        if clean.is_empty()
            || clean.len() > 64
            || clean == "."
            || clean == ".."
            || clean.contains(['/', '\\'])
            || folders.iter().any(|known| known == clean)
        {
            continue;
        }
        folders.push(clean.to_string());
    }
    folders
}

/// One ignored file that is no build output: told with its size, once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IgnoredFile {
    pub name: String,
    pub bytes: u64,
}

/// What keeps a copy, with the ignored files when those keep it.
pub(super) struct Holdback {
    pub reason: Reason,
    pub ignored: Vec<IgnoredFile>,
    pub ignored_total: usize,
}

impl Holdback {
    fn reason(reason: Reason) -> Self {
        Self {
            reason,
            ignored: Vec::new(),
            ignored_total: 0,
        }
    }
}

pub(super) struct Save {
    pub refs: Vec<String>,
    head: String,
    tree: String,
}

impl SeatCopy<'_> {
    fn git(&self, folder: &Path, args: &[&str]) -> Result<String, WeftonError> {
        let made;
        let whose = if folder == self.path {
            made = wefton_foundation::git_repo::GitRepo::wefton_made();
            &made
        } else {
            &self.record
        };
        crate::ops_cleanup::git_output_within(self.process, self.root, folder, args, LONG_MS, whose)
    }

    fn path_output(&self, args: &[&str]) -> Result<Vec<u8>, WeftonError> {
        crate::ops_cleanup::git_bytes_within(
            self.process,
            self.root,
            self.path,
            args,
            LONG_MS,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
    }

    /// Whether the folder is a repository of its own, not a linked working tree.
    pub(super) fn is_independent(&self) -> Result<bool, WeftonError> {
        // A linked worktree has a gitfile pointing back into the person's
        // repository. Only the linked worktree path is authorized to follow it.
        let git = self
            .state
            .filesystem()
            .checked_path(&self.path.join(".git"), false)?;
        git.check()?;
        let linked = git
            .identity()
            .is_some_and(|id| id.kind == wefton_state_ports::filesystem::EntryKind::File);
        git.close()?;
        if linked {
            return Ok(false);
        }
        // Git reports an absolute path when the confined copy has a
        // commondir pin. Only this copy's own .git directory qualifies.
        let common = self.git(self.path, &["rev-parse", "--git-common-dir"])?;
        Ok(self.path.join(common.trim()) == self.path.join(".git"))
    }

    /// What keeps the copy although its seat is retired, with the ignored files
    /// that are no build output when those keep it.
    pub(super) fn held_back(
        &self,
        policy: &JsonValue,
        retired_at: Option<SystemTime>,
        now: SystemTime,
    ) -> Result<Option<Holdback>, WeftonError> {
        // A git command works in it right now, on any system; the folder check
        // below also sees shells and open files where the port can look.
        if self
            .path
            .join(".wefton-keep")
            .try_exists()
            .map_err(|_| unkept())?
        {
            return Ok(Some(Holdback::reason(Reason::KeptByPerson)));
        }
        let git_dir = self.path.join(".git");
        if git_dir.join("index.lock").exists() || self.process.folder_in_use(self.path) {
            return Ok(Some(Holdback::reason(Reason::InUse)));
        }
        // A merge, rebase, cherry-pick, revert or bisect half done keeps state
        // that a single-parent commit snapshot cannot carry.
        if [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "rebase-merge",
            "rebase-apply",
            "BISECT_LOG",
        ]
        .iter()
        .any(|marker| git_dir.join(marker).exists())
        {
            return Ok(Some(Holdback::reason(Reason::WorktreeStateUnknown)));
        }
        // A submodule's own work and a repository inside the folder are not in any
        // commit of the copy.
        if self
            .path_output(&["ls-files", "--stage", "-z"])?
            .split(|b| *b == 0)
            .any(|row| row.starts_with(b"160000 "))
        {
            return Ok(Some(Holdback::reason(Reason::NestedRepository)));
        }
        let status = self.path_output(&["status", "--porcelain", "-z", "--ignored", "-uall"])?;
        // One command keeps a copy: `touch <folder>/.wefton-keep`.
        if status
            .split(|b| *b == 0)
            .any(|row| row == b"?? .wefton-keep" || row == b"!! .wefton-keep")
        {
            return Ok(Some(Holdback::reason(Reason::KeptByPerson)));
        }
        // A linked worktree of this copy keeps its own index and HEAD,
        // which neither the status nor the snapshot above can see.
        if self
            .git(self.path, &["worktree", "list", "--porcelain"])?
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count()
            > 1
        {
            return Ok(Some(Holdback::reason(Reason::WorktreeStateUnknown)));
        }
        if self.index_only_work()? {
            return Ok(Some(Holdback::reason(Reason::StagedChanges)));
        }
        let folders = build_folders_of(policy);
        let mut ignored = Vec::new();
        let mut ignored_total = 0_usize;
        for row in status.split(|b| *b == 0) {
            if row
                .strip_prefix(b"?? ")
                .or_else(|| row.strip_prefix(b"!! "))
                .is_some_and(|name| name.ends_with(b"/"))
            {
                return Ok(Some(Holdback::reason(Reason::NestedRepository)));
            }
            if let Some(name) = row.strip_prefix(b"!! ")
                && !name
                    .split(|b| *b == b'/')
                    .any(|part| folders.iter().any(|folder| folder.as_bytes() == part))
            {
                ignored_total += 1;
                // Count every path. Only name and measure those the text
                // report can represent exactly, never a lossy substitute.
                if ignored.len() < IGNORED_NAMED_MOST
                    && let Ok(name) = std::str::from_utf8(name)
                {
                    ignored.push(IgnoredFile {
                        name: name.to_string(),
                        bytes: self.ignored_bytes(name),
                    });
                }
            }
        }
        let recent = retired_at.is_none_or(|at| {
            now.duration_since(at)
                .map_or(true, |age| age < IGNORED_STAYS)
        });
        Ok((ignored_total > 0 && recent).then_some(Holdback {
            reason: Reason::IgnoredFiles,
            ignored,
            ignored_total,
        }))
    }

    /// How much an ignored row holds, without following any link out of the
    /// copy: plain files by their own size, folders by a bounded walk. The
    /// ports open without following links and refuse anything else, so a link,
    /// a pipe, or a file with more links holds nothing counted.
    fn ignored_bytes(&self, name: &str) -> u64 {
        let path = self.path.join(name);
        if let Ok((_, len)) = self.state.filesystem().entry_stat_with_len(&path) {
            return len;
        }
        if !self.state.filesystem().readable_dir(&path).unwrap_or(false) {
            return 0;
        }
        wefton_foundation::fs_tree_size::measure_tree(
            &path,
            wefton_foundation::fs_tree_size::WalkBudget::default(),
        )
        .bytes
    }

    // Compare by path without rename pairing. This also covers a staged
    // addition subsequently edited or unlinked, and a rename then edit.
    fn index_only_work(&self) -> Result<bool, WeftonError> {
        let staged = self.path_output(&[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            "HEAD",
            "--",
        ])?;
        if staged.is_empty() {
            return Ok(false);
        }
        let names: std::collections::BTreeSet<_> = staged
            .split(|b| *b == 0)
            .filter(|name| !name.is_empty())
            .collect();
        let changed =
            self.path_output(&["diff-files", "--no-renames", "--name-only", "-z", "--"])?;
        Ok(changed
            .split(|b| *b == 0)
            .filter(|name| !name.is_empty())
            .any(|name| names.contains(name)))
    }

    pub(super) fn unchanged_since_save(&self, save: &Save) -> Result<bool, WeftonError> {
        Ok(
            self.git(self.path, &["rev-parse", "HEAD"])?.trim() == save.head
                && self.git(self.path, &["write-tree"])?.trim() == save.tree
                && self
                    .path_output(&["diff-files", "--name-only", "-z", "--"])?
                    .is_empty()
                && self
                    .path_output(&["ls-files", "--others", "--exclude-standard", "-z"])?
                    .is_empty(),
        )
    }

    /// Every commit the copy holds that the repository's own branch does not.
    /// Bounded: more tips than fit means the copy stays and doctor says why.
    fn tips(&self) -> Result<Save, WeftonError> {
        let mut tips = Vec::new();
        let refs = self.git(
            self.path,
            &["for-each-ref", "--format=%(objectname) %(refname)"],
        )?;
        let mut stash = false;
        for row in refs.lines() {
            if let Some((oid, name)) = row.split_once(' ')
                && !name.starts_with("refs/wefton-keep/")
            {
                stash |= name == "refs/stash";
                tips.push(oid.to_string());
            }
        }
        let head = self
            .git(self.path, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        tips.push(head.clone());
        let mut tree = self
            .git(self.path, &["rev-parse", "HEAD^{tree}"])?
            .trim()
            .to_string();
        if stash {
            let older = self.git(self.path, &["log", "-g", "--format=%H", "refs/stash", "--"])?;
            tips.extend(older.lines().map(str::to_string));
        }
        // Uncommitted work, as a commit beside the branch; the branch does not move.
        if !self
            .path_output(&["status", "--porcelain"])?
            .trim_ascii()
            .is_empty()
        {
            if self.index_only_work()? {
                return Err(unkept());
            }
            self.git(self.path, &["add", "-A"])?;
            tree = self.git(self.path, &["write-tree"])?.trim().to_string();
            let commit = self.git(
                self.path,
                &[
                    "-c",
                    "user.name=wefton",
                    "-c",
                    "user.email=wefton@localhost",
                    "-c",
                    "commit.gpgsign=false",
                    "commit-tree",
                    tree.trim(),
                    "-p",
                    &head,
                    "-m",
                    "wefton: uncommitted work of a retired seat",
                ],
            )?;
            tips.push(commit.trim().to_string());
        }
        tips.sort();
        tips.dedup();
        if tips.len() > KEEP_TIPS_MOST {
            return Err(too_many_refs());
        }
        Ok(Save {
            refs: tips,
            head,
            tree,
        })
    }

    /// Bring what the copy holds into `repo`, and prove it is reachable there. Returns
    /// the refs that now keep it.
    pub(super) fn keep_commits(
        &self,
        repo: &Path,
        agent: &str,
        now: SystemTime,
    ) -> Result<Save, WeftonError> {
        let seconds = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let main = self.git(repo, &["rev-parse", "HEAD"])?.trim().to_string();
        let mut wanted = Vec::new();
        let mut save = self.tips()?;
        for tip in save.refs {
            let commit = format!("{tip}^{{commit}}");
            self.git(self.path, &["cat-file", "-e", &commit])?;
            if self
                .git(repo, &["merge-base", "--is-ancestor", &tip, &main])
                .is_err()
            {
                wanted.push(tip);
            }
        }
        let missing: Vec<&String> = wanted
            .iter()
            .filter(|tip| {
                self.git(repo, &["cat-file", "-e", &format!("{tip}^{{commit}}")])
                    .is_err()
            })
            .collect();
        if !missing.is_empty() {
            let mut names = Vec::new();
            for (number, tip) in missing.iter().enumerate() {
                let name = format!("refs/wefton-keep/{number}");
                self.git(self.path, &["update-ref", &name, tip])?;
                names.push(name);
            }
            let bundle = ".git/wefton-keep.bundle";
            let mut words = vec!["bundle", "create", bundle];
            words.extend(names.iter().map(String::as_str));
            let not_main = format!("^{main}");
            if self.git(self.path, &["cat-file", "-e", &main]).is_ok() {
                words.push(&not_main);
            }
            self.git(self.path, &words)?;
            let file = self.path.join(bundle);
            let file = file.to_str().ok_or_else(unkept)?;
            let into = format!("refs/wefton-keep/*:{KEPT_PREFIX}{seconds}/{agent}/bundle-*");
            self.git(
                repo,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--",
                    file,
                    &into,
                ],
            )?;
        }
        let mut kept = Vec::new();
        for tip in &wanted {
            let name = format!("{KEPT_PREFIX}{seconds}/{agent}/{tip}");
            self.git(repo, &["update-ref", &name, tip])?;
            if self.git(repo, &["rev-parse", "--verify", &name])?.trim() != tip {
                return Err(unkept());
            }
            kept.push(name);
        }
        // Whatever the bundle brought in has its own name now.
        let brought = self.git(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("{KEPT_PREFIX}{seconds}/{agent}"),
            ],
        )?;
        for name in brought.lines().filter(|name| name.contains("/bundle-")) {
            self.git(repo, &["update-ref", "-d", name])?;
        }
        save.refs = kept;
        Ok(save)
    }
}

fn unkept() -> WeftonError {
    host_error(
        ErrorCode::IntegrityFailure,
        "the copy's work could not be saved in the project's repository / 無法把副本的內容保存到專案儲存庫",
        "copy_not_kept",
    )
}

fn too_many_refs() -> WeftonError {
    host_error(
        ErrorCode::LimitExceeded,
        "the copy holds more refs than one pass saves / 副本的參照太多，一次無法全部保存",
        "copy_too_many_refs",
    )
}

/// The kept refs have a bound of their own: 90 days, and the newest 100.
pub(super) fn bound_kept_refs(
    process: &dyn ProcessPort,
    root: &Path,
    repo: &Path,
    now: SystemTime,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let git = |args: &[&str]| {
        crate::ops_cleanup::git_output_within(process, root, repo, args, LONG_MS, whose)
    };
    let seconds = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let listed = git(&["for-each-ref", "--format=%(refname)", KEPT_PREFIX])?;
    let mut refs: Vec<(u64, &str)> = listed
        .lines()
        .filter_map(|name| {
            let stamp = name.strip_prefix(KEPT_PREFIX)?.split('/').next()?;
            Some((stamp.parse().ok()?, name))
        })
        .collect();
    refs.sort_by(|a, b| b.cmp(a));
    for (position, (stamp, name)) in refs.into_iter().enumerate() {
        if position >= KEPT_MOST || seconds.saturating_sub(stamp) > KEPT_STAYS_SECS {
            git(&["update-ref", "-d", name])?;
        }
    }
    Ok(())
}

/// Whether removal may start in this project: the first pass after an update only
/// records that there is something, and a day must have gone by.
pub(super) fn may_start(
    state: &dyn StatePorts,
    project: &str,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    let seconds = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let store = state.store();
    let since = match store
        .get("projects", project)?
        .and_then(|row| row.fields.get("copySweepSince").cloned())
    {
        Some(JsonValue::Number(JsonNumber::Unsigned(since))) => since,
        _ => {
            store.update("projects", project, None, &mut |row| {
                row.fields.insert(
                    "copySweepSince".into(),
                    JsonValue::Number(JsonNumber::Unsigned(seconds)),
                );
                Ok(Some(row.clone()))
            })?;
            return Ok(false);
        }
    };
    Ok(seconds.saturating_sub(since) >= FIRST_PASS_WAITS.as_secs())
}

/// The commands that bring kept work back, one per kept ref.
pub(crate) fn restore_commands(repo: &Path, agent: &str, refs: &[String]) -> Vec<String> {
    let repo_word = if cfg!(windows) {
        wefton_foundation::next_command::quote_powershell(&repo.display().to_string(), true)
    } else {
        wefton_foundation::next_command::quote_posix(&repo.display().to_string(), true)
    };
    refs.iter()
        .enumerate()
        .map(|(number, name)| {
            let branch = format!("wefton-restored/{agent}/{number}");
            format!(
                "git -C {repo_word} branch {} {}",
                wefton_foundation::next_command::quote(&branch),
                wefton_foundation::next_command::quote(name)
            )
        })
        .collect()
}

/// One line for each copy that went: what, how large, and which refs keep its commits.
pub(super) fn audit_removed(
    state: &dyn StatePorts,
    actor: &str,
    agent: &str,
    path: &Path,
    bytes: u64,
    refs: &[String],
    repo: &Path,
) -> Result<(), WeftonError> {
    let restore: Vec<JsonValue> = restore_commands(repo, agent, refs)
        .into_iter()
        .map(JsonValue::String)
        .collect();
    let data = BTreeMap::from([
        ("restore".into(), JsonValue::Array(restore)),
        ("agentId".into(), JsonValue::String(agent.into())),
        (
            "path".into(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        ),
        (
            "bytes".into(),
            JsonValue::Number(JsonNumber::Unsigned(bytes)),
        ),
        (
            "keptRefs".into(),
            JsonValue::Array(refs.iter().cloned().map(JsonValue::String).collect()),
        ),
    ]);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "cleanup.copy_removing",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

/// Stable codes for why a copy stays, read by `wefton doctor`.
pub(super) fn reason_code(reason: &Reason) -> &'static str {
    match reason {
        Reason::AgentActive => "agent-active",
        Reason::WithinRetentionPeriod => "within-retention",
        Reason::GitUnavailable => "git-unavailable",
        Reason::UncommittedChanges => "uncommitted-changes",
        Reason::UnmergedOrUnpushedCommits => "unmerged-or-unpushed",
        Reason::WorktreeStateUnknown => "state-unknown",
        Reason::OpenTask => "open-task",
        Reason::InUse => "in-use",
        Reason::IgnoredFiles => "ignored-files",
        Reason::NestedRepository => "nested-repository",
        Reason::FirstPass => "first-pass",
        Reason::KeptByPerson => "kept-by-person",
        Reason::StagedChanges => "staged-changes",
        Reason::SeatUnknown => "seat-unknown",
        Reason::Deferred => "deferred",
    }
}

/// One line that tells the leader a copy stays and why: ignored files with
/// their names and sizes, a seat nobody knows, or work that could not be
/// saved. Said once per copy and cause (see [`tell_once`]).
pub(super) fn audit_waiting(
    state: &dyn StatePorts,
    actor: &str,
    agent: Option<&str>,
    path: &Path,
    cause: &str,
    ignored: &[IgnoredFile],
    ignored_total: usize,
) -> Result<(), WeftonError> {
    let data = BTreeMap::from([
        ("cause".into(), JsonValue::String(cause.to_string())),
        (
            "path".into(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        ),
        (
            "agentId".into(),
            agent.map_or(JsonValue::Null, |id| JsonValue::String(id.into())),
        ),
        (
            "ignored".into(),
            JsonValue::Array(
                ignored
                    .iter()
                    .map(|file| {
                        JsonValue::Object(BTreeMap::from([
                            ("name".into(), JsonValue::String(file.name.clone())),
                            (
                                "bytes".into(),
                                JsonValue::Number(JsonNumber::Unsigned(file.bytes)),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        ),
        (
            "ignoredTotal".into(),
            JsonValue::Number(JsonNumber::Unsigned(
                u64::try_from(ignored_total).unwrap_or(u64::MAX),
            )),
        ),
    ]);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "cleanup.copy_waiting",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

/// What the sweep remembers per project for `wefton doctor`: one record per
/// project id with `removed` (newest first), `kept` and `failed` (one entry
/// per path: the newest outcome wins), and `told` (causes already told once).
/// Every list is capped; anything that does not decode reads as empty.
pub const COPY_SWEEP_COLLECTION: &str = "copy-sweep";

fn record_seconds(now: SystemTime) -> u64 {
    now.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn record_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn record_list(fields: &BTreeMap<String, JsonValue>, key: &str) -> Vec<JsonValue> {
    match fields.get(key) {
        Some(JsonValue::Array(entries)) => entries.clone(),
        _ => Vec::new(),
    }
}

fn entry_path(entry: &JsonValue) -> &str {
    match entry {
        JsonValue::Object(fields) => match fields.get("path") {
            Some(JsonValue::String(path)) => path,
            _ => "",
        },
        _ => "",
    }
}

/// The newest entry first, one per path, capped.
fn upsert_capped(entries: Vec<JsonValue>, entry: JsonValue, most: usize) -> Vec<JsonValue> {
    let path = entry_path(&entry).to_string();
    let mut kept = Vec::with_capacity(most.min(entries.len() + 1));
    kept.push(entry);
    for old in entries {
        if kept.len() >= most {
            break;
        }
        if entry_path(&old) != path {
            kept.push(old);
        }
    }
    kept
}

fn without_path(entries: Vec<JsonValue>, path: &str) -> Vec<JsonValue> {
    entries
        .into_iter()
        .filter(|entry| entry_path(entry) != path)
        .collect()
}

fn told_list(fields: &BTreeMap<String, JsonValue>) -> Vec<String> {
    match fields.get("told") {
        Some(JsonValue::Array(markers)) => markers
            .iter()
            .filter_map(|marker| match marker {
                JsonValue::String(marker) => Some(marker.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn apply_record(
    fields: &mut BTreeMap<String, JsonValue>,
    list: &str,
    entry: JsonValue,
    most: usize,
) {
    let path = entry_path(&entry).to_string();
    let entries = record_list(fields, list);
    fields.insert(
        list.to_string(),
        JsonValue::Array(upsert_capped(entries, entry, most)),
    );
    // One path, one newest outcome: it leaves the other two lists.
    for other in ["removed", "kept", "failed"] {
        if other != list {
            let entries = record_list(fields, other);
            fields.insert(
                other.to_string(),
                JsonValue::Array(without_path(entries, &path)),
            );
        }
    }
}

fn write_record(
    state: &dyn StatePorts,
    project: &str,
    apply: &mut dyn FnMut(&mut BTreeMap<String, JsonValue>),
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::store::InsertRecord;
    let store = state.store();
    for _ in 0..2 {
        let mut applied = false;
        match store.update(COPY_SWEEP_COLLECTION, project, None, &mut |draft| {
            apply(&mut draft.fields);
            applied = true;
            Ok(Some(draft.clone()))
        }) {
            Ok(_) => return Ok(()),
            Err(error) if !applied && matches!(error.code, ErrorCode::NotFound) => {
                let mut fields = BTreeMap::new();
                apply(&mut fields);
                match store.insert(
                    COPY_SWEEP_COLLECTION,
                    &InsertRecord {
                        id: project.to_string(),
                        fields,
                    },
                ) {
                    Ok(_) => return Ok(()),
                    Err(error) if matches!(error.code, ErrorCode::Conflict) => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(host_error(
        ErrorCode::IoError,
        "the sweep record could not be written / 無法寫入清理紀錄",
        "copy_record_unavailable",
    ))
}

/// Remember a copy that went, with the commands that bring its work back.
pub(super) fn record_removed(
    state: &dyn StatePorts,
    project: &str,
    path: &Path,
    bytes: u64,
    refs: &[String],
    restore: &[String],
    now: SystemTime,
) -> Result<(), WeftonError> {
    let entry = JsonValue::Object(BTreeMap::from([
        ("path".into(), JsonValue::String(record_path(path))),
        (
            "bytes".into(),
            JsonValue::Number(JsonNumber::Unsigned(bytes)),
        ),
        (
            "at".into(),
            JsonValue::Number(JsonNumber::Unsigned(record_seconds(now))),
        ),
        (
            "refs".into(),
            JsonValue::Array(refs.iter().cloned().map(JsonValue::String).collect()),
        ),
        (
            "restore".into(),
            JsonValue::Array(restore.iter().cloned().map(JsonValue::String).collect()),
        ),
    ]));
    write_record(state, project, &mut |fields| {
        apply_record(fields, "removed", entry.clone(), RECORD_REMOVED_MOST);
    })
}

/// Remember a copy that stays and why. `detail` carries the ignored files'
/// names and sizes when those keep it, else an empty string.
pub(super) fn record_kept(
    state: &dyn StatePorts,
    project: &str,
    path: &Path,
    bytes: u64,
    reason: &Reason,
    detail: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    let entry = JsonValue::Object(BTreeMap::from([
        ("path".into(), JsonValue::String(record_path(path))),
        (
            "bytes".into(),
            JsonValue::Number(JsonNumber::Unsigned(bytes)),
        ),
        (
            "reason".into(),
            JsonValue::String(reason_code(reason).to_string()),
        ),
        ("detail".into(), JsonValue::String(detail.to_string())),
        (
            "at".into(),
            JsonValue::Number(JsonNumber::Unsigned(record_seconds(now))),
        ),
    ]));
    write_record(state, project, &mut |fields| {
        apply_record(fields, "kept", entry.clone(), RECORD_KEPT_MOST);
    })
}

/// Remember a copy whose work could not be saved, and why it stays.
pub(super) fn record_failed(
    state: &dyn StatePorts,
    project: &str,
    path: &Path,
    reason: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    let entry = JsonValue::Object(BTreeMap::from([
        ("path".into(), JsonValue::String(record_path(path))),
        ("reason".into(), JsonValue::String(reason.to_string())),
        (
            "at".into(),
            JsonValue::Number(JsonNumber::Unsigned(record_seconds(now))),
        ),
    ]));
    write_record(state, project, &mut |fields| {
        apply_record(fields, "failed", entry.clone(), RECORD_FAILED_MOST);
    })
}

/// Whether `cause` for `path` was already told once. The first call marks it;
/// later calls answer true. Capped: after 128 other tells the oldest marker
/// drops and may be told again.
pub(super) fn tell_once(state: &dyn StatePorts, project: &str, cause: &str, path: &Path) -> bool {
    let marker = format!("{cause}|{}", record_path(path));
    let mut told = true;
    let _ = write_record(state, project, &mut |fields| {
        let mut markers = told_list(fields);
        if markers.iter().any(|known| known == &marker) {
            return;
        }
        told = false;
        markers.push(marker.clone());
        while markers.len() > RECORD_TOLD_MOST {
            markers.remove(0);
        }
        fields.insert(
            "told".to_string(),
            JsonValue::Array(markers.into_iter().map(JsonValue::String).collect()),
        );
    });
    told
}

/// One line of ignored names and sizes for the sweep record.
pub(super) fn ignored_detail(ignored: &[IgnoredFile], total: usize) -> String {
    let mut parts: Vec<String> = ignored
        .iter()
        .map(|file| format!("{} ({} bytes)", file.name, file.bytes))
        .collect();
    if total > ignored.len() {
        parts.push(format!("and {} more", total - ignored.len()));
    }
    parts.join("; ")
}

#[cfg(test)]
mod copy_keep_tests {
    use super::*;

    #[test]
    fn budget_counts_removals_and_expires() {
        use std::sync::Arc;
        let fresh: Elapsed = Arc::from(|| Duration::ZERO);
        let mut one = CopyBudget::for_pass(1, Duration::from_secs(60), fresh.clone());
        assert!(one.take(), "first removal fits");
        assert!(!one.take(), "second removal waits for the next pass");
        let mut spent =
            CopyBudget::for_pass(8, Duration::ZERO, Arc::from(|| Duration::from_secs(1)));
        assert!(!spent.take(), "no time left means no removal starts");
        let mut none = CopyBudget::for_pass(0, Duration::from_secs(60), fresh);
        assert!(!none.take(), "no removals left means none starts");
    }

    fn policy_with_folders(value: JsonValue) -> JsonValue {
        JsonValue::Object(BTreeMap::from([(
            "limits".into(),
            JsonValue::Object(BTreeMap::from([(
                "retention".into(),
                JsonValue::Object(BTreeMap::from([("copy_build_folders".into(), value)])),
            )])),
        )]))
    }

    #[test]
    fn build_folders_default_and_project_union() {
        let defaults = build_folders_of(&JsonValue::Null);
        assert_eq!(defaults.len(), BUILD_FOLDERS.len());
        let union = build_folders_of(&policy_with_folders(JsonValue::Array(vec![
            JsonValue::String("_build".into()),
            JsonValue::String("target".into()),
            JsonValue::String("../out".into()),
            JsonValue::String("".into()),
            JsonValue::Number(JsonNumber::Unsigned(3)),
        ])));
        assert!(
            union.contains(&"_build".to_string()),
            "project adds: {union:?}"
        );
        assert_eq!(
            union
                .iter()
                .filter(|name| name.as_str() == "target")
                .count(),
            1,
            "no duplicate: {union:?}"
        );
        assert!(
            union
                .iter()
                .all(|name| !name.contains("..") && !name.is_empty()),
            "malformed skipped: {union:?}"
        );
    }

    #[test]
    fn reason_codes_are_stable_and_distinct() {
        let reasons = [
            Reason::AgentActive,
            Reason::WithinRetentionPeriod,
            Reason::GitUnavailable,
            Reason::UncommittedChanges,
            Reason::UnmergedOrUnpushedCommits,
            Reason::WorktreeStateUnknown,
            Reason::OpenTask,
            Reason::InUse,
            Reason::IgnoredFiles,
            Reason::NestedRepository,
            Reason::FirstPass,
            Reason::KeptByPerson,
            Reason::StagedChanges,
            Reason::SeatUnknown,
            Reason::Deferred,
        ];
        let mut codes = std::collections::BTreeSet::new();
        for reason in reasons {
            let code = reason_code(&reason);
            assert!(!code.is_empty(), "every reason has a code");
            assert!(codes.insert(code), "codes stay distinct: {code}");
        }
        assert_eq!(reason_code(&Reason::SeatUnknown), "seat-unknown");
        assert_eq!(reason_code(&Reason::Deferred), "deferred");
    }

    fn kept_entry(path: &str, reason: &str) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            ("path".into(), JsonValue::String(path.into())),
            ("reason".into(), JsonValue::String(reason.into())),
        ]))
    }

    #[test]
    fn record_upsert_keeps_newest_per_path_capped() {
        let mut fields = BTreeMap::new();
        apply_record(&mut fields, "kept", kept_entry("/a", "first-pass"), 2);
        apply_record(&mut fields, "kept", kept_entry("/b", "in-use"), 2);
        apply_record(&mut fields, "kept", kept_entry("/a", "ignored-files"), 2);
        let entries = record_list(&fields, "kept");
        assert_eq!(entries.len(), 2, "one entry per path: {entries:?}");
        assert_eq!(entry_path(&entries[0]), "/a", "newest first");
        assert_eq!(
            match &entries[0] {
                JsonValue::Object(entry) => match entry.get("reason") {
                    Some(JsonValue::String(reason)) => reason.clone(),
                    _ => String::new(),
                },
                _ => String::new(),
            },
            "ignored-files",
            "newest outcome wins"
        );
        apply_record(&mut fields, "kept", kept_entry("/c", "deferred"), 2);
        let entries = record_list(&fields, "kept");
        assert_eq!(entries.len(), 2, "capped: {entries:?}");
        assert_eq!(entry_path(&entries[0]), "/c");
    }

    #[test]
    fn record_outcome_moves_a_path_between_lists() {
        let mut fields = BTreeMap::new();
        apply_record(&mut fields, "kept", kept_entry("/a", "ignored-files"), 32);
        apply_record(
            &mut fields,
            "removed",
            JsonValue::Object(BTreeMap::from([(
                "path".into(),
                JsonValue::String("/a".into()),
            )])),
            16,
        );
        assert!(
            record_list(&fields, "kept").is_empty(),
            "a removed copy leaves kept"
        );
        assert_eq!(record_list(&fields, "removed").len(), 1);
    }

    #[test]
    fn record_lists_read_empty_when_malformed() {
        let fields = BTreeMap::from([
            ("kept".into(), JsonValue::String("no list".into())),
            ("told".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
        ]);
        assert!(record_list(&fields, "kept").is_empty());
        assert!(told_list(&fields).is_empty());
        assert_eq!(entry_path(&JsonValue::Null), "");
    }

    #[test]
    fn ignored_detail_names_sizes_and_remainder() {
        let files = vec![
            IgnoredFile {
                name: "secret.env".into(),
                bytes: 17,
            },
            IgnoredFile {
                name: "notes.tmp".into(),
                bytes: 205,
            },
        ];
        assert_eq!(
            ignored_detail(&files, 2),
            "secret.env (17 bytes); notes.tmp (205 bytes)"
        );
        assert_eq!(
            ignored_detail(&files[..1], 4),
            "secret.env (17 bytes); and 3 more"
        );
        assert_eq!(ignored_detail(&[], 0), "");
    }

    #[test]
    fn restore_commands_escape_single_quotes() {
        let refs = vec!["refs/wefton/kept/1/seat/abc".to_string()];
        let commands = restore_commands(Path::new("/tmp/o'brien/repo"), "seat", &refs);
        assert_eq!(
            commands,
            vec![
                "git -C '/tmp/o'\\''brien/repo' branch wefton-restored/seat/0 refs/wefton/kept/1/seat/abc"
            ]
        );
    }
}
