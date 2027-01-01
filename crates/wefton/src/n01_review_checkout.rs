//! Keep a checked-out main in sync while Git has prepared both ref locks.
use super::*;
use std::collections::BTreeSet;
use std::ops::Bound;
#[path = "n01_review_transaction.rs"]
pub(super) mod transaction;
use transaction::{RecordTransaction, RefTransaction, TxnError, is_publication_uncertain};
fn stale_ref_lock_refusal(locks: &str, branch: &str) -> WeftonError {
    let en = wefton_feature_ports::main_ref::title_branch(branch);
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    refusal(
        ErrorCode::Conflict,
        "promote_main_moved",
        &format!(
            "{en} changed or its ref could not be locked. Git locks remain at {locks}. Remove those files after confirming no Git process is running, then retry / {zh}已變動或無法鎖定其參照。Git 鎖仍存在於 {locks}。確認無 Git 處理程序執行後移除這些檔案，然後重試"
        ),
    )
}

pub(super) fn not_fast_forward() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_not_fast_forward",
        "Promotion is not a fast-forward / 主分支無法快轉",
    )
}

pub(in super::super) fn display_path(dir: &Path) -> Result<&str, WeftonError> {
    dir.to_str()
        .filter(|dir| !dir.contains('"') && !dir.chars().any(char::is_control))
        .ok_or_else(repo_unavailable)
}

pub(super) fn worktree_dirty(workdir: &str) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_dirty",
        &format!(
            "Checked-out worktree at {workdir} is not clean; commit, stash, or discard its local changes in that worktree, then retry / 簽出的工作樹 {workdir} 不是乾淨狀態；請先在該工作樹提交、暫存或捨棄本機變更後再重試"
        ),
    )
}

pub(super) fn worktree_blocked(workdir: &str) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_dirty",
        &format!(
            "Checked-out worktree at {workdir} has untracked or ignored files in the way of the fast-forward; move or remove them in that worktree (see git status there), then retry / 簽出的工作樹 {workdir} 有未追蹤或被忽略的檔案擋住快轉；請先在該工作樹移開或刪除（可在該工作樹用 git status 查看）後再重試"
        ),
    )
}

fn scrub_paths(paths: &[Vec<u8>], limit: usize) -> (Vec<String>, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0;
    for path in paths {
        let Some(text) = std::str::from_utf8(path)
            .ok()
            .filter(|text| safe_text(text))
        else {
            dropped += 1;
            continue;
        };
        if kept.len() >= limit {
            dropped += 1;
            continue;
        }
        kept.push(text.chars().take(200).collect());
    }
    (kept, dropped)
}

fn worktree_collision(workdir: &str, paths: &[String], extra: usize) -> WeftonError {
    let mut en_list = paths.join(", ");
    let mut zh_list = paths.join("、");
    if extra > 0 {
        en_list.push_str(&format!(" (+{extra} more)"));
        zh_list.push_str(&format!("（另有 {extra} 個）"));
    }
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_collision",
        &format!(
            "Checked-out worktree at {workdir} has files that would be overwritten by the fast-forward: {en_list}; move or remove them in that worktree, then retry / 簽出的工作樹 {workdir} 有檔案會被快轉覆寫：{zh_list}；請先在該工作樹移開或刪除後再重試"
        ),
    )
}

pub(in super::super) struct BusyKind {
    entry: &'static str,
    en: &'static str,
    zh: &'static str,
    guidance_en: &'static str,
    guidance_zh: &'static str,
}

const BUSY_STATES: &[BusyKind] = &[
    BusyKind {
        entry: "rebase-merge",
        en: "a rebase",
        zh: "變基",
        guidance_en: "finish or abort the rebase there (git rebase --continue or git rebase --abort)",
        guidance_zh: "在該工作樹完成或中止變基（git rebase --continue 或 git rebase --abort）",
    },
    BusyKind {
        entry: "rebase-apply",
        en: "a rebase",
        zh: "變基",
        guidance_en: "finish or abort the rebase there (git rebase --continue or git rebase --abort)",
        guidance_zh: "在該工作樹完成或中止變基（git rebase --continue 或 git rebase --abort）",
    },
    BusyKind {
        entry: "MERGE_HEAD",
        en: "a merge",
        zh: "合併",
        guidance_en: "finish or abort the merge there (git merge --continue or git merge --abort)",
        guidance_zh: "在該工作樹完成或中止合併（git merge --continue 或 git merge --abort）",
    },
    BusyKind {
        entry: "CHERRY_PICK_HEAD",
        en: "a cherry-pick",
        zh: "揀選",
        guidance_en: "finish or abort the cherry-pick there (git cherry-pick --continue or git cherry-pick --abort)",
        guidance_zh: "在該工作樹完成或中止揀選（git cherry-pick --continue 或 git cherry-pick --abort）",
    },
    BusyKind {
        entry: "REVERT_HEAD",
        en: "a revert",
        zh: "還原",
        guidance_en: "finish or abort the revert there (git revert --continue or git revert --abort)",
        guidance_zh: "在該工作樹完成或中止還原（git revert --continue 或 git revert --abort）",
    },
    BusyKind {
        entry: "BISECT_LOG",
        en: "a bisect",
        zh: "二分搜尋",
        guidance_en: "finish the bisect there (git bisect reset)",
        guidance_zh: "在該工作樹結束二分搜尋（git bisect reset）",
    },
    BusyKind {
        entry: "index.lock",
        en: "an index lock",
        zh: "索引鎖定",
        guidance_en: "wait for the Git operation running there to finish; if none is running, remove its stale index lock",
        guidance_zh: "等候該工作樹執行中的 Git 操作完成；若無操作在執行，移除其過期的索引鎖",
    },
];

/// A linked worktree mid-rebase of main counts as main being checked out
/// there: hold the promote naming the worktree, wherever else main sits.
pub(in super::super) fn rebasing_main_hold(git: &Git<'_>, repo: &Repo) -> Result<(), WeftonError> {
    let Some(path) = git.rebasing_main_worktree(&repo.path, repo.main_ref())? else {
        return Ok(());
    };
    let rebase = BUSY_STATES
        .iter()
        .find(|kind| kind.entry.starts_with("rebase"))
        .ok_or_else(repo_unavailable)?;
    Err(worktree_busy(display_path(&path)?, rebase))
}

pub(in super::super) fn worktree_busy(workdir: &str, busy: &BusyKind) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_busy",
        &format!(
            "Worktree at {workdir} has {} in progress; {}, then retry / 工作樹 {workdir} 正在{}；{}後再重試",
            busy.en, busy.guidance_en, busy.zh, busy.guidance_zh
        ),
    )
}

pub(super) fn worktree_diverged_ahead(
    workdir: &str,
    expected: &str,
    tip: &str,
    branch: &str,
) -> WeftonError {
    let en = wefton_feature_ports::main_ref::title_branch(branch);
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_diverged",
        &format!(
            "{en} ref and the checked-out worktree at {workdir} disagree (files are at {tip}, ref is still {expected}); in that worktree run: git merge --ff-only {tip} / {zh}參照與簽出的工作樹 {workdir} 不一致（檔案已在 {tip}，參照仍為 {expected}）；請在該工作樹執行：git merge --ff-only {tip}"
        ),
    )
}

pub(super) fn worktree_diverged_behind(
    workdir: &str,
    expected: &str,
    current: &str,
    main_ref: &str,
    branch: &str,
) -> WeftonError {
    let en = wefton_feature_ports::main_ref::title_branch(branch);
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    let command_ref = wefton_foundation::next_command::quote(main_ref);
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_diverged",
        &format!(
            "{en} ref and the checked-out worktree at {workdir} disagree (ref moved to {current}, files are still at {expected}); in that worktree run: git reset --hard {command_ref} / {zh}參照與簽出的工作樹 {workdir} 不一致（參照已移到 {current}，檔案仍在 {expected}）；請在該工作樹執行：git reset --hard {command_ref}"
        ),
    )
}

pub(super) fn worktree_commit_restore_failed(
    workdir: &str,
    expected: &str,
    tip: &str,
    main_ref: &str,
    branch: &str,
) -> WeftonError {
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    let command_ref = wefton_foundation::next_command::quote(main_ref);
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_failed",
        &format!(
            "Fast-forward in the checked-out worktree at {workdir} failed; HEAD is detached at {tip} with the worktree at that commit and {branch} still at {expected}; in that worktree run: git checkout --no-overwrite-ignore --detach {expected} then git symbolic-ref HEAD {command_ref} after moving blocking files aside (see git status there); promotion NOT completed / 在簽出的工作樹 {workdir} 中快轉失敗；HEAD 已分離在 {tip} 且工作樹在該提交，{zh}仍為 {expected}；請在該工作樹先移開擋住的檔案（可在該工作樹用 git status 查看），再執行：git checkout --no-overwrite-ignore --detach {expected} 然後 git symbolic-ref HEAD {command_ref}；此次推進未完成"
        ),
    )
}

fn worktree_failure_message(
    expected: &str,
    after: Option<&str>,
    clean: Option<bool>,
    workdir: &str,
    branch: &str,
) -> String {
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    match (after, clean) {
        (Some(after), Some(true)) if after == expected => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref unchanged (still {expected}), worktree unchanged / 在簽出的工作樹中快轉失敗；{zh}參照未變動（仍為 {expected}），工作樹未變動"
        ),
        (Some(after), Some(false)) if after == expected => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref unchanged (still {expected}), worktree files changed; inspect with git status in the worktree at {workdir} / 在簽出的工作樹中快轉失敗；{zh}參照未變動（仍為 {expected}），工作樹檔案已變動；請在工作樹 {workdir} 用 git status 檢查"
        ),
        (Some(after), None) if after == expected => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref unchanged (still {expected}), worktree state could not be confirmed; promotion NOT completed, inspect with git status in the worktree at {workdir} / 在簽出的工作樹中快轉失敗；{zh}參照未變動（仍為 {expected}），無法確認工作樹狀態；此次推進未完成，請在工作樹 {workdir} 用 git status 檢查"
        ),
        (Some(moved), Some(true)) => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref moved to {moved}, worktree is clean at that ref; promotion NOT completed, verify before retrying / 在簽出的工作樹中快轉失敗；{zh}參照已移到 {moved}，工作樹在該參照是乾淨狀態；此次推進未完成，重試前請先確認"
        ),
        (Some(moved), Some(false)) => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref moved to {moved}, worktree files changed; promotion NOT completed, inspect with git status in the worktree at {workdir} / 在簽出的工作樹中快轉失敗；{zh}參照已移到 {moved}，工作樹檔案已變動；此次推進未完成，請在工作樹 {workdir} 用 git status 檢查"
        ),
        (Some(moved), None) => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref moved to {moved}, worktree state could not be confirmed; promotion NOT completed, inspect with git status in the worktree at {workdir} / 在簽出的工作樹中快轉失敗；{zh}參照已移到 {moved}，無法確認工作樹狀態；此次推進未完成，請在工作樹 {workdir} 用 git status 檢查"
        ),
        (None, _) => format!(
            "Fast-forward in the checked-out worktree failed; {branch} ref could not be confirmed after the failure; promotion NOT completed / 在簽出的工作樹中快轉失敗；失敗後無法確認{zh}參照；此次推進未完成"
        ),
    }
}

pub(super) fn worktree_failed(
    expected: &str,
    after: Option<&str>,
    clean: Option<bool>,
    workdir: &str,
    branch: &str,
) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_worktree_failed",
        &worktree_failure_message(expected, after, clean, workdir, branch),
    )
}

/// What the person's folder still holds that the promotion did not touch.
/// `Some` only when the worktree has dirty tracked paths: the success answer
/// then names what was left alone. `None` when clean or unreadable.
/// The answer when a promote finds its tip already on main: a no-op
/// success, not a move. Shared by the checked-out and bare paths so
/// both say the same thing.
pub(in super::super) fn already_there_notice(tip: &str, branch: &str) -> String {
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    format!(
        "already there: {branch} already holds {tip} (reason=already_promoted) / 已在{zh}：{branch} 已是 {tip} (reason=already_promoted)"
    )
}

pub(in super::super) fn left_alone_notice(
    git: &Git<'_>,
    workdir: &Path,
    display: &str,
) -> Option<String> {
    let (mut dirty, _) = git.status_paths(workdir).ok()?;
    if dirty.is_empty() {
        return None;
    }
    dirty.sort();
    dirty.dedup();
    let (kept, extra) = scrub_paths(&dirty, 8);
    let mut list = kept.join(", ");
    if extra > 0 {
        list.push_str(&format!(" (+{extra} more)"));
    }
    Some(format!(
        "Note: the checked-out worktree at {display} holds local changes that were left alone: {list} / 注意：簽出的工作樹 {display} 有未動用的本機變更：{list}"
    ))
}

impl Git<'_> {
    pub(super) fn worktree_state(
        &self,
        workdir: &Path,
        repo: &Path,
        old: &str,
        new: &str,
    ) -> Result<Cleanliness, WeftonError> {
        let (dirty, untracked) = self.status_lists(workdir)?;
        if dirty {
            return Ok(Cleanliness::TrackedDirty);
        }
        if untracked.is_empty() {
            return Ok(Cleanliness::Clean);
        }
        let changed = self.changed_paths(repo, old, new)?;
        if collides(&as_slices(&untracked), &as_slices(&changed)) {
            return Ok(Cleanliness::BlockedByUntracked);
        }
        Ok(Cleanliness::Clean)
    }

    fn status_lists(&self, workdir: &Path) -> Result<(bool, Vec<Vec<u8>>), WeftonError> {
        self.status_paths(workdir)
            .map(|(dirty, untracked)| (!dirty.is_empty(), untracked))
    }

    pub(super) fn status_paths(&self, workdir: &Path) -> Result<StatusPaths, WeftonError> {
        let status = self.run(
            workdir,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored=matching",
                "-z",
            ],
        )?;
        if status.exit_code != 0 || status.stdout.len() > 32 * 1024 * 1024 {
            return Err(repo_unavailable());
        }
        parse_porcelain_z(&status.stdout).ok_or_else(repo_unavailable)
    }

    pub(super) fn changed_paths(
        &self,
        repo: &Path,
        old: &str,
        new: &str,
    ) -> Result<Vec<Vec<u8>>, WeftonError> {
        let diff = self.run(repo, &["diff", "--name-only", "-z", old, new])?;
        if diff.exit_code != 0 || diff.stdout.len() > 32 * 1024 * 1024 {
            return Err(repo_unavailable());
        }
        Ok(diff
            .stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| entry.to_vec())
            .collect())
    }

    pub(super) fn tracked_clean(&self, workdir: &Path) -> Result<bool, WeftonError> {
        self.status_lists(workdir).map(|(dirty, _)| !dirty)
    }

    pub(in super::super) fn worktree_busy(
        &self,
        dir: &Path,
    ) -> Result<Option<&'static BusyKind>, WeftonError> {
        let git_dir = self
            .stdout(dir, &["rev-parse", "--absolute-git-dir"])
            .ok_or_else(repo_unavailable)?;
        let git_dir = Path::new(&git_dir);
        for busy in BUSY_STATES {
            if std::fs::symlink_metadata(git_dir.join(busy.entry)).is_ok() {
                return Ok(Some(busy));
            }
        }
        Ok(None)
    }

    pub(super) fn tree_matches(&self, workdir: &Path, oid: &str) -> bool {
        if self
            .stdout(workdir, &["ls-files", "--others", "--exclude-standard"])
            .as_deref()
            != Some("")
        {
            return false;
        }
        // Check the index first: it compares trees/blobs without running any
        // clean filter, so `diverged_behind` returns false immediately when
        // the index already sits at `tip`.
        self.ok(workdir, &["diff", "--cached", "--quiet", oid, "--"])
            && self.ok(workdir, &["diff", "--quiet", oid, "--"])
    }

    /// Like [`Self::tree_matches`], but treats a neutralized-filter refusal on
    /// `git diff --quiet <tip> --` as matching when there are no untracked
    /// files and the index already matches `<tip>` (racy-clean immediately
    /// after the person's own `git merge --ff-only`).
    pub(super) fn tree_matches_after_person_merge(&self, workdir: &Path, tip: &str) -> bool {
        if self
            .stdout(workdir, &["ls-files", "--others", "--exclude-standard"])
            .as_deref()
            != Some("")
        {
            return false;
        }
        if !self.ok(workdir, &["diff", "--cached", "--quiet", tip, "--"]) {
            return false;
        }
        match self.run(workdir, &["diff", "--quiet", tip, "--"]) {
            Ok(out) => out.exit_code == 0,
            Err(error) => is_driver_refusal_error(&error),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cleanliness {
    Clean,
    TrackedDirty,
    BlockedByUntracked,
}

pub(super) type StatusPaths = (Vec<Vec<u8>>, Vec<Vec<u8>>);

fn parse_porcelain_z(out: &[u8]) -> Option<StatusPaths> {
    let mut dirty = Vec::new();
    let mut untracked = Vec::new();
    let mut rename_source_follows = false;
    for entry in out.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        if entry.len() >= 4 && entry[2] == b' ' {
            rename_source_follows = entry[0] == b'R' || entry[0] == b'C';
            if entry[..2] == *b"??" {
                untracked.push(entry[3..].to_vec());
            } else if entry[..2] == *b"!!" {
                let path = entry[3..].strip_suffix(b"/").unwrap_or(&entry[3..]);
                if !path.is_empty() {
                    untracked.push(path.to_vec());
                }
            } else {
                dirty.push(entry[3..].to_vec());
            }
        } else if rename_source_follows {
            rename_source_follows = false;
        } else {
            return None;
        }
    }
    Some((dirty, untracked))
}

pub(super) fn as_slices(paths: &[Vec<u8>]) -> Vec<&[u8]> {
    paths.iter().map(Vec::as_slice).collect()
}

pub(super) fn collides(untracked: &[&[u8]], changed: &[&[u8]]) -> bool {
    fn fold(path: &[u8]) -> Vec<u8> {
        if cfg!(windows) {
            path.to_ascii_lowercase()
        } else {
            path.to_vec()
        }
    }
    let changed: BTreeSet<Vec<u8>> = changed.iter().map(|path| fold(path)).collect();
    untracked.iter().any(|path| {
        let path = fold(path);
        if changed.contains(&path) {
            return true;
        }
        let mut prefix = Vec::with_capacity(path.len() + 1);
        prefix.extend_from_slice(&path);
        prefix.push(b'/');
        if changed
            .range::<Vec<u8>, _>((Bound::Included(&prefix), Bound::Unbounded))
            .next()
            .is_some_and(|hit| hit.starts_with(&prefix))
        {
            return true;
        }
        let mut start = 0;
        while let Some(slash) = path[start..].iter().position(|byte| *byte == b'/') {
            if changed.contains(&path[..start + slash]) {
                return true;
            }
            start += slash + 1;
        }
        false
    })
}

struct BusyFound<'a> {
    dir: &'a str,
    kind: &'static BusyKind,
}

fn find_busy<'a>(
    git: &Git<'_>,
    repo: &'a Repo,
    workdir: &'a Path,
) -> Result<Option<BusyFound<'a>>, WeftonError> {
    if let Some(kind) = git.worktree_busy(workdir)? {
        return Ok(Some(BusyFound {
            dir: display_path(workdir)?,
            kind,
        }));
    }
    if workdir != repo.path
        && let Some(kind) = git.worktree_busy(&repo.path)?
    {
        return Ok(Some(BusyFound {
            dir: display_path(&repo.path)?,
            kind,
        }));
    }
    Ok(None)
}

pub(super) fn diagnose(
    git: &Git<'_>,
    repo: &Repo,
    workdir: &Path,
    expected: &str,
    display: &str,
) -> WeftonError {
    let after = git.commit_ref(&repo.path, repo.main_ref());
    let clean = git.tracked_clean(workdir).ok();
    let mut failed = worktree_failed(
        expected,
        after.as_deref(),
        clean,
        display,
        repo.main_branch(),
    );
    failed.message.push_str(&state_detail(git, repo, workdir));
    failed
}

pub(super) fn state_detail(git: &Git<'_>, repo: &Repo, workdir: &Path) -> String {
    let current = git.commit_ref(&repo.path, repo.main_ref());
    let paths = git.status_paths(workdir).ok().map(|(dirty, untracked)| {
        let mut all = dirty;
        all.extend(untracked);
        all.sort();
        all.dedup();
        all
    });
    let reference = current.as_deref().unwrap_or("unknown");
    match paths {
        Some(paths) => {
            let (kept, extra) = scrub_paths(&paths, 8);
            let mut list = kept.join(", ");
            if extra > 0 {
                list.push_str(&format!(" (+{extra} more)"));
            }
            if list.is_empty() {
                list.push_str("none");
            }
            format!(
                " Current state: ref {reference}; changed paths: {list} / 目前狀態：參照 {reference}；變更路徑：{list}"
            )
        }
        None => format!(
            " Current state: ref {reference}; worktree state could not be confirmed / 目前狀態：參照 {reference}；無法確認工作樹狀態"
        ),
    }
}

fn collision_refusal(
    git: &Git<'_>,
    repo: &Repo,
    workdir: &Path,
    expected: &str,
    tip: &str,
    display: &str,
) -> WeftonError {
    let colliding = git
        .status_paths(workdir)
        .ok()
        .and_then(|(dirty, untracked)| {
            let changed = git.changed_paths(&repo.path, expected, tip).ok()?;
            let changed = as_slices(&changed);
            let mut colliding: Vec<Vec<u8>> = dirty
                .into_iter()
                .chain(untracked)
                .filter(|path| collides(&[path.as_slice()], &changed))
                .collect();
            colliding.sort();
            colliding.dedup();
            Some(colliding)
        })
        .unwrap_or_default();
    if colliding.is_empty() {
        return diagnose(git, repo, workdir, expected, display);
    }
    let (kept, extra) = scrub_paths(&colliding, 8);
    let mut refused = worktree_collision(display, &kept, extra);
    refused.message.push_str(&state_detail(git, repo, workdir));
    refused
}

pub(super) struct PromoteLock {
    _file: std::fs::File,
}

pub(super) fn take_promote_lock(git: &Git<'_>, repo: &Repo) -> Result<PromoteLock, WeftonError> {
    try_promote_lock(git, repo)?.ok_or_else(|| main_moved_for(repo.main_branch()))
}

pub(super) fn try_promote_lock(
    git: &Git<'_>,
    repo: &Repo,
) -> Result<Option<PromoteLock>, WeftonError> {
    let path = promote_lock_path(git, repo)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|_| repo_unavailable())?;
    match file.try_lock() {
        Ok(()) => Ok(Some(PromoteLock { _file: file })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(_)) => Err(repo_unavailable()),
    }
}

fn promote_lock_path(git: &Git<'_>, repo: &Repo) -> Result<PathBuf, WeftonError> {
    let git_dir = git
        .stdout(&repo.path, &["rev-parse", "--git-common-dir"])
        .ok_or_else(repo_unavailable)?;
    Ok(repo.path.join(git_dir).join("wefton-promote.lock"))
}

pub(super) fn promotion_lock_held(git: &Git<'_>, repo: &Repo) -> Result<bool, WeftonError> {
    let file = match transaction::open_lock(&promote_lock_path(git, repo)?, false) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(repo_unavailable()),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(repo_unavailable());
    }
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(_)) => Err(repo_unavailable()),
    }
}

// Branch refs and their locks live in the common git directory, which is not
// the git directory of a linked worktree. Git may answer with a relative path.
pub(super) fn main_ref_lock(git: &Git<'_>, repo: &Repo) -> Option<PathBuf> {
    git.stdout(&repo.path, &["rev-parse", "--git-common-dir"])
        .map(|dir| {
            repo.path
                .join(dir)
                .join(format!("{}.lock", repo.main_ref()))
        })
}

pub(super) fn stale_ref_lock(git: &Git<'_>, repo: &Repo) -> bool {
    main_ref_lock(git, repo).is_some_and(|lock| std::fs::symlink_metadata(lock).is_ok())
}

fn disabled_hooks_config(windows: bool) -> Result<String, WeftonError> {
    let device = if windows { "NUL" } else { "/dev/null" };
    hooks_config_value(Path::new(device)).ok_or_else(repo_unavailable)
}

pub(super) fn hooks_config_value(dir: &Path) -> Option<String> {
    let text = dir.to_str().filter(|text| safe_text(text))?;
    if cfg!(windows) {
        Some(format!("core.hooksPath={}", text.replace('\\', "/")))
    } else {
        Some(format!("core.hooksPath={text}"))
    }
}

pub(super) fn merge_failure_refusal(
    git: &Git<'_>,
    repo: &Repo,
    workdir: &Path,
    expected: &str,
    tip: &str,
    display: &str,
) -> WeftonError {
    let after = git.commit_ref(&repo.path, repo.main_ref());
    if after.as_deref() == Some(expected) {
        match find_busy(git, repo, workdir) {
            Ok(Some(found)) => {
                let mut refused = worktree_busy(found.dir, found.kind);
                refused.message.push_str(&state_detail(git, repo, workdir));
                return refused;
            }
            Ok(None) => {}
            Err(_) => return diagnose(git, repo, workdir, expected, display),
        }
        if stale_ref_lock(git, repo) {
            return main_moved_for(repo.main_branch());
        }
        return collision_refusal(git, repo, workdir, expected, tip, display);
    }
    // A concurrent writer may have advanced main after Git released the
    // transaction locks. Report the actual checkout and never undo that write.
    diagnose(git, repo, workdir, expected, display)
}

#[cfg(debug_assertions)]
pub(super) fn race_target(workdir: &Path, value: &str) -> Option<PathBuf> {
    if value.is_empty() || value.len() > 256 || !safe_text(value) {
        return None;
    }
    let relative = Path::new(value);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(workdir.join(relative))
}

#[cfg(debug_assertions)]
pub(super) fn race_hook(workdir: &Path) {
    let Ok(value) = std::env::var("WEFTON_TEST_PROMOTE_RACE") else {
        return;
    };
    let Some(target) = race_target(workdir, &value) else {
        return;
    };
    let _ = std::fs::write(target, b"wefton-promote-race");
}

#[cfg(debug_assertions)]
pub(super) fn dirty_after_merge_hook(workdir: &Path) {
    let Ok(value) = std::env::var("WEFTON_TEST_PROMOTE_DIRTY_AFTER_MERGE") else {
        return;
    };
    let Some(target) = race_target(workdir, &value) else {
        return;
    };
    let _ = std::fs::write(target, b"wefton-promote-dirty-after-merge");
}

pub(super) use transaction::check_main;

/// The moved tip, plus what the person's folder still holds when the
/// worktree is dirty afterwards: main moved means promoted, and the answer
/// is a success naming what was left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStatSnap {
    len: u64,
    mtime: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

fn stat_snap(path: &Path) -> Option<FileStatSnap> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    Some(FileStatSnap {
        len: meta.len(),
        mtime: meta.modified().ok(),
        #[cfg(unix)]
        ino,
    })
}

fn snapshot_changed_paths(
    git: &Git<'_>,
    repo: &Path,
    workdir: &Path,
    expected: &str,
    tip: &str,
) -> Vec<(String, Option<FileStatSnap>)> {
    let Ok(out) = git.run(
        repo,
        &["diff", "--name-status", "--no-renames", "-z", expected, tip],
    ) else {
        return Vec::new();
    };
    if out.exit_code != 0 {
        return Vec::new();
    }
    let mut parts = out.stdout.split(|b| *b == 0).filter(|p| !p.is_empty());
    let mut snaps = Vec::new();
    while let (Some(_status), Some(path_bytes)) = (parts.next(), parts.next()) {
        if snaps.len() >= 4096 {
            break;
        }
        let Ok(rel) = std::str::from_utf8(path_bytes) else {
            continue;
        };
        if rel.is_empty()
            || Path::new(rel).is_absolute()
            || Path::new(rel)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        let snap = stat_snap(&workdir.join(rel));
        snaps.push((rel.to_owned(), snap));
    }
    snaps
}

fn restore_partial_merge(
    git: &Git<'_>,
    workdir: &Path,
    hooks_config: &str,
    snaps: &[(String, Option<FileStatSnap>)],
) {
    let mut to_restore: Vec<String> = Vec::new();
    for (rel, before) in snaps {
        let full = workdir.join(rel);
        let after = stat_snap(&full);
        if before.is_none() {
            if after.is_some() {
                let _ = std::fs::remove_file(&full);
                let mut parent = full.parent();
                while let Some(dir) = parent {
                    if dir == workdir || !dir.starts_with(workdir) {
                        break;
                    }
                    if std::fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
        } else if after != *before {
            to_restore.push(rel.clone());
        }
    }
    for chunk in to_restore.chunks(64) {
        let mut args = vec!["-c", hooks_config, "checkout", "HEAD", "--"];
        args.extend(chunk.iter().map(String::as_str));
        let _ = git.run(workdir, &args);
    }
    let _ = git.run(workdir, &["reset", "--quiet", "HEAD"]);
}

pub(super) fn promote_checked_out(
    reference: &str,
    repo: &Repo,
    git: &Git<'_>,
    workdir: &Path,
    expected: &str,
    tip: &str,
    record: &mut RecordTransaction<'_>,
) -> Result<(String, Option<String>), WeftonError> {
    let display = display_path(workdir)?;
    let _claimed = take_promote_lock(git, repo)?;
    if let Some(found) = find_busy(git, repo, workdir)? {
        return Err(worktree_busy(found.dir, found.kind));
    }
    let main_ref = repo.main_ref();
    let main_branch = repo.main_branch();
    let current = git.commit_ref(&repo.path, main_ref);
    if current.as_deref() != Some(expected) {
        if current.as_deref() == Some(tip) && git.tree_matches(workdir, expected) {
            return Err(worktree_diverged_behind(
                display,
                expected,
                tip,
                main_ref,
                main_branch,
            ));
        }
        if current.as_deref() == Some(tip) && git.tree_matches_after_person_merge(workdir, tip) {
            // The person's own merge already landed (after a driver hold):
            // nothing left to move, the batch finalizes as promoted.
            return Ok((tip.to_owned(), Some(already_there_notice(tip, main_branch))));
        }
        return Err(main_moved_for(main_branch));
    }
    match git.worktree_state(workdir, &repo.path, expected, tip)? {
        Cleanliness::Clean => {}
        Cleanliness::TrackedDirty => {
            if git.tree_matches(workdir, tip) {
                return Err(worktree_diverged_ahead(display, expected, tip, main_branch));
            }
            return Err(worktree_dirty(display));
        }
        Cleanliness::BlockedByUntracked => return Err(worktree_blocked(display)),
    }
    if !git.ok(&repo.path, &["merge-base", "--is-ancestor", expected, tip]) {
        return Err(not_fast_forward());
    }
    repo.check()?;
    let head = git
        .stdout(workdir, &["rev-parse", "HEAD"])
        .filter(|oid| is_oid(oid));
    if head.as_deref() != Some(expected) {
        return Err(main_moved_for(main_branch));
    }
    if tip == expected {
        // Both main and the checkout already hold the approved tip.
        return Ok((tip.to_owned(), Some(already_there_notice(tip, main_branch))));
    }
    #[cfg(debug_assertions)]
    race_hook(workdir);

    // No hook runs. Nothing is made on disk for that, so a promotion that
    // dies here leaves no folder behind.
    let hooks_config = disabled_hooks_config(cfg!(windows))?;
    match git.run(
        workdir,
        &["-c", hooks_config.as_str(), "checkout", "--detach"],
    ) {
        Ok(out) if out.exit_code == 0 => {}
        // Wall 0 refused before anything ran: main, the branch and the
        // task stay as they were; the batch holds for the person's step.
        Err(error) if is_driver_refusal_error(&error) => return Err(error),
        _ => {
            return Err(
                transaction_lock_refusal(git, repo, reference, Some(workdir))
                    .unwrap_or_else(|| diagnose(git, repo, workdir, expected, display)),
            );
        }
    }
    let txn =
        match RefTransaction::start(git, repo, &hooks_config, reference, tip, expected, record) {
            Ok(held) => held,
            Err(TxnError::PrepareFailed) => {
                let _ = git.run(workdir, &["symbolic-ref", "HEAD", main_ref]);
                if let Some(error) = transaction_lock_refusal(git, repo, reference, Some(workdir)) {
                    return Err(error);
                }
                if !git.is_commit(&repo.path, tip) {
                    return Err(diagnose(git, repo, workdir, expected, display));
                }
                let mut moved = main_moved_for(main_branch);
                moved.message.push_str(&state_detail(git, repo, workdir));
                return Err(moved);
            }
            Err(TxnError::Refused(error)) => {
                if !is_publication_uncertain(&error) {
                    let _ = git.run(workdir, &["symbolic-ref", "HEAD", main_ref]);
                }
                return Err(error);
            }
        };
    let pre_merge_snaps = snapshot_changed_paths(git, &repo.path, workdir, expected, tip);
    match git.run(
        workdir,
        &[
            "-c",
            hooks_config.as_str(),
            "merge",
            "--ff-only",
            "--no-overwrite-ignore",
            "--no-edit",
            tip,
        ],
    ) {
        Ok(out) if out.exit_code == 0 => {}
        Err(error) if is_driver_refusal_error(&error) => {
            // Git stopped because of a neutralized filter: abort the
            // transaction, undo any partial plain writes the merge made
            // before stopping, and reattach HEAD so main, branch, worktree
            // and task stay unchanged.
            txn.abort(repo)?;
            restore_partial_merge(git, workdir, hooks_config.as_str(), &pre_merge_snaps);
            let _ = git.run(workdir, &["symbolic-ref", "HEAD", main_ref]);
            return Err(error);
        }
        _ => {
            txn.abort(repo)?;

            let _ = git.run(workdir, &["symbolic-ref", "HEAD", main_ref]);
            let after = git.commit_ref(&repo.path, main_ref);
            let clean = git.tracked_clean(workdir).ok();
            if after.as_deref() == Some(tip) && clean == Some(true) {
                return Ok((tip.to_owned(), None));
            }
            return Err(merge_failure_refusal(
                git, repo, workdir, expected, tip, display,
            ));
        }
    }
    #[cfg(debug_assertions)]
    dirty_after_merge_hook(workdir);
    if !txn.commit(git, repo, expected, tip)? {
        let restored = git
            .run(
                workdir,
                &[
                    "-c",
                    hooks_config.as_str(),
                    "checkout",
                    "--no-overwrite-ignore",
                    "--detach",
                    expected,
                ],
            )
            .is_ok_and(|out| out.exit_code == 0);
        if restored {
            let _ = git.run(workdir, &["symbolic-ref", "HEAD", main_ref]);
            return Err(
                transaction_lock_refusal(git, repo, reference, Some(workdir))
                    .unwrap_or_else(|| diagnose(git, repo, workdir, expected, display)),
            );
        }
        let mut detached =
            worktree_commit_restore_failed(display, expected, tip, main_ref, main_branch);
        detached.message.push_str(&state_detail(git, repo, workdir));
        if let Some(error) = transaction_lock_refusal(git, repo, reference, Some(workdir)) {
            detached.message.push(' ');
            detached.message.push_str(&error.message);
        }
        return Err(detached);
    }
    if !git
        .run(workdir, &["symbolic-ref", "HEAD", main_ref])
        .is_ok_and(|out| out.exit_code == 0)
    {
        let mut error = refusal(
            ErrorCode::Conflict,
            "promote_checkout_pending",
            &format!(
                "{main_branch} was published at {tip}. Wefton could not reattach the checkout at {display}; publication recovery will retry / {main_branch} 已推進至 {tip}。無法重新連接 {display} 的工作樹，發佈復原將重試"
            ),
        );
        if let Some(notice) = remaining_transaction_lock(git, repo, reference, Some(workdir)) {
            error.message.push(' ');
            error.message.push_str(&notice);
        }
        return Err(error);
    }
    Ok((
        tip.to_owned(),
        promotion_notices(
            left_alone_notice(git, workdir, display),
            remaining_transaction_lock(git, repo, reference, Some(workdir)),
        ),
    ))
}

fn transaction_lock_list(
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
    workdir: Option<&Path>,
) -> Option<String> {
    let mut paths = Vec::from(transaction::lock_paths(git, repo, reference)?);
    if let Some(dir) = workdir.filter(|dir| *dir != repo.path)
        && let Some(head) = transaction::head_lock_path(git, dir)
        && !paths.contains(&head)
    {
        paths.push(head);
    }
    let locks = paths
        .iter()
        .filter(|path| !wefton_foundation::fs_probe::path_is_absent(path))
        .map(|path| match display_path(path) {
            Ok(path) => format!("\"{path}\""),
            Err(_) => format!("{path:?}"),
        })
        .collect::<Vec<_>>();
    (!locks.is_empty()).then(|| locks.join(", "))
}

fn transaction_lock_refusal(
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
    workdir: Option<&Path>,
) -> Option<WeftonError> {
    transaction_lock_list(git, repo, reference, workdir)
        .map(|locks| stale_ref_lock_refusal(&locks, repo.main_branch()))
}

pub(super) fn remaining_transaction_lock(
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
    workdir: Option<&Path>,
) -> Option<String> {
    let locks = transaction_lock_list(git, repo, reference, workdir)?;
    Some(format!(
        "Git locks remain at {locks}. Remove those files after confirming no Git process is running, then retry / Git 鎖仍存在於 {locks}。確認無 Git 處理程序執行後移除這些檔案，然後重試"
    ))
}

fn promotion_notices(worktree: Option<String>, lock: Option<String>) -> Option<String> {
    match (worktree, lock) {
        (Some(worktree), Some(lock)) => Some(format!("{worktree}\n{lock}")),
        (worktree, lock) => worktree.or(lock),
    }
}

pub(super) fn promote_bare(
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
    expected: &str,
    tip: &str,
    record: &mut RecordTransaction<'_>,
) -> Result<Option<String>, WeftonError> {
    let _claimed = take_promote_lock(git, repo)?;
    let hooks = disabled_hooks_config(cfg!(windows))?;
    let txn = RefTransaction::start(git, repo, &hooks, reference, tip, expected, record).map_err(
        |error| match error {
            TxnError::PrepareFailed => transaction_lock_refusal(git, repo, reference, None)
                .unwrap_or_else(|| main_moved_for(repo.main_branch())),
            TxnError::Refused(error) => error,
        },
    )?;
    if !txn.commit(git, repo, expected, tip)? {
        return Err(transaction_lock_refusal(git, repo, reference, None)
            .unwrap_or_else(|| main_moved_for(repo.main_branch())));
    }
    Ok(promotion_notices(
        (tip == expected).then(|| already_there_notice(tip, repo.main_branch())),
        remaining_transaction_lock(git, repo, reference, None),
    ))
}

#[path = "n01_checkout_recovery.rs"]
mod recovery;
pub(super) use recovery::*;
#[cfg(test)]
#[path = "n01_checkout_tests.rs"]
mod tests;
