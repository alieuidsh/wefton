//! Git-object-only repository reader built on the single hardened git runner.
//!
//! The indexer NEVER reads the repository working directory. Every file list, blob byte slice,
//! commit OID, and diff comes through `wefton_process::worktree_git::run_git_output_with_timeout`.

use crate::kept_index;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_process::worktree_git::run_git_output_with_timeout;

use crate::bilingual_error;

pub(crate) const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// True when a git error represents a query/command deadline expiry.
pub fn is_git_deadline_err(err: &WeftonError) -> bool {
    matches!(
        err.details.get("reason"),
        Some(JsonValue::String(s)) if s == "deadline" || s == "index_git_deadline"
    )
}

fn remaining_git_timeout(deadline: Instant) -> Result<Duration, WeftonError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(bilingual_error(
            ErrorCode::IoError,
            "index_git_deadline",
            "git operation aborted at query deadline",
            "Git 作業已達查詢時限而中止",
        ));
    }
    Ok(rem.min(DEFAULT_GIT_TIMEOUT))
}

/// One tree entry at an indexed commit (`git ls-tree -r -z --long <commit>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitTreeEntry {
    /// Git mode string, e.g. `"100644"`, `"100755"`, `"120000"`, `"160000"`.
    pub mode: String,
    /// Object type (`"blob"`, `"commit"` for submodules, etc.).
    pub object_type: String,
    /// 40-hex (or 64-hex SHA-256) git object ID.
    pub blob_id: String,
    /// Raw blob byte length (0 for non-blobs).
    pub size_bytes: u64,
    /// Repository-relative POSIX path.
    pub path: String,
    /// True when the raw git path bytes were not valid UTF-8 (skipped cleanly as `NonRegular`).
    pub non_utf8_path: bool,
}

impl GitTreeEntry {
    /// True only for regular UTF-8-named files (`100644` / `100755`) of object type `blob`.
    pub fn is_regular_blob(&self) -> bool {
        !self.non_utf8_path
            && self.object_type == "blob"
            && (self.mode == "100644" || self.mode == "100755")
    }
}

/// One change between two commits (`git diff --name-status -z -M <old>..<new>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitDiffChange {
    Added { path: String },
    Modified { path: String },
    Deleted { path: String },
    Renamed { old_path: String, new_path: String },
    Copied { old_path: String, new_path: String },
}

fn clean_git_env() -> ChildEnvironment {
    let mut env = ChildEnvironment::default();
    for key in [
        "PATH",
        "HOME",
        "USER",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
    ] {
        if let Ok(val) = std::env::var(key) {
            env.insert(key.to_owned(), val);
        }
    }
    env.insert("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned());
    env
}

fn run_git_checked(
    repo_root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    whose: &GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    run_git_checked_with_timeout(repo_root, args, input, DEFAULT_GIT_TIMEOUT, whose)
}

fn run_git_checked_with_timeout(
    repo_root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    timeout: Duration,
    whose: &GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let env = clean_git_env();
    let out = run_git_output_with_timeout(repo_root, &owned, &env, input, timeout, whose)?;
    if out.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let cmd = args.first().copied().unwrap_or("git");
        return Err(bilingual_error(
            ErrorCode::IoError,
            "index_git_failed",
            &format!("git {cmd} failed: {stderr}"),
            &format!("git {cmd} 執行失敗：{stderr}"),
        ));
    }
    Ok(out.stdout)
}

/// Resolve a git revision (e.g. `HEAD`, branch name, or commit SHA) to a full commit OID.
pub fn resolve_commit(repo_root: &Path, rev: &str, whose: &GitRepo) -> Result<String, WeftonError> {
    resolve_commit_with_timeout(repo_root, rev, DEFAULT_GIT_TIMEOUT, whose)
}

/// Resolve a git revision bounded by a shared query deadline.
pub fn resolve_commit_with_deadline(
    repo_root: &Path,
    rev: &str,
    deadline: Instant,
    whose: &GitRepo,
) -> Result<String, WeftonError> {
    let timeout = remaining_git_timeout(deadline)?;
    resolve_commit_with_timeout(repo_root, rev, timeout, whose)
}

fn resolve_commit_with_timeout(
    repo_root: &Path,
    rev: &str,
    timeout: Duration,
    whose: &GitRepo,
) -> Result<String, WeftonError> {
    if rev.is_empty() || rev.starts_with('-') || rev.contains('\0') {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_rev",
            "invalid git revision specification",
            "無效的 Git 修訂版本指定",
        ));
    }
    let spec = format!("{rev}^{{commit}}");
    let stdout = run_git_checked_with_timeout(
        repo_root,
        &["rev-parse", "--verify", "--quiet", &spec],
        None,
        timeout,
        whose,
    )?;
    let oid = String::from_utf8_lossy(&stdout).trim().to_owned();
    if oid.len() < 7 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_commit_oid",
            &format!("resolved commit OID is invalid: {oid}"),
            &format!("解析到的提交雜湊無效：{oid}"),
        ));
    }
    Ok(oid)
}

fn validate_git_commit_arg(label: &str, commit: &str) -> Result<(), WeftonError> {
    let ok = !commit.is_empty()
        && !commit.starts_with('-')
        && !commit.contains('\0')
        && !commit.contains("..")
        && !commit.chars().any(char::is_whitespace);
    if !ok {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_commit_oid",
            &format!("invalid git commit argument `{label}`: {commit:?}"),
            &format!("無效的 Git 提交參數 `{label}`：{commit:?}"),
        ));
    }
    Ok(())
}

/// List every tree entry at `commit` without touching the working directory.
pub fn list_tree(
    repo_root: &Path,
    commit: &str,
    whose: &GitRepo,
) -> Result<Vec<GitTreeEntry>, WeftonError> {
    validate_git_commit_arg("commit", commit)?;
    let stdout = run_git_checked(
        repo_root,
        &["ls-tree", "-r", "-z", "--long", "--full-tree", commit],
        None,
        whose,
    )?;
    parse_ls_tree_z(&stdout)
}

fn parse_ls_tree_z(bytes: &[u8]) -> Result<Vec<GitTreeEntry>, WeftonError> {
    let mut entries = Vec::new();
    for record in bytes.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_git_ls_tree_parse",
                "malformed git ls-tree record (missing tab)",
                "git ls-tree 輸出格式錯誤（缺少定位字元）",
            ));
        };
        let header = std::str::from_utf8(&record[..tab_pos]).map_err(|_| {
            bilingual_error(
                ErrorCode::IoError,
                "index_git_ls_tree_parse",
                "non-UTF-8 git ls-tree header",
                "git ls-tree 標頭不是有效的 UTF-8",
            )
        })?;
        let raw_path = &record[tab_pos + 1..];
        let (path, non_utf8_path) = match std::str::from_utf8(raw_path) {
            Ok(s) => (s.to_owned(), false),
            Err(_) => (String::from_utf8_lossy(raw_path).into_owned(), true),
        };
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() < 4 {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_git_ls_tree_parse",
                &format!("malformed git ls-tree header: {header}"),
                &format!("git ls-tree 標頭欄位不足：{header}"),
            ));
        }
        let size_bytes = if parts[3] == "-" {
            0
        } else {
            parts[3].parse::<u64>().unwrap_or(0)
        };
        entries.push(GitTreeEntry {
            mode: parts[0].to_owned(),
            object_type: parts[1].to_owned(),
            blob_id: parts[2].to_owned(),
            size_bytes,
            path,
            non_utf8_path,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

/// Read a single git blob by object ID (never touches the working directory).
pub fn read_blob(repo_root: &Path, blob_id: &str, whose: &GitRepo) -> Result<Vec<u8>, WeftonError> {
    read_blob_with_timeout(repo_root, blob_id, DEFAULT_GIT_TIMEOUT, whose)
}

/// Read a single git blob bounded by a shared query deadline.
pub fn read_blob_with_deadline(
    repo_root: &Path,
    blob_id: &str,
    deadline: Instant,
    whose: &GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    let timeout = remaining_git_timeout(deadline)?;
    read_blob_with_timeout(repo_root, blob_id, timeout, whose)
}

fn read_blob_with_timeout(
    repo_root: &Path,
    blob_id: &str,
    timeout: Duration,
    whose: &GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    if blob_id.is_empty() || !blob_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bilingual_error(
            ErrorCode::InvalidInput,
            "index_invalid_blob_id",
            "invalid git blob id",
            "無效的 Git 物件雜湊",
        ));
    }
    run_git_checked_with_timeout(
        repo_root,
        &["cat-file", "blob", blob_id],
        None,
        timeout,
        whose,
    )
}

/// Maximum expected uncompressed payload bytes per `git cat-file --batch` chunk (16 MiB, well
/// below `worktree_git`'s 64 MiB stdout capture limit, including batch header framing).
pub const MAX_GIT_BATCH_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum blobs per `git cat-file --batch` chunk when exact sizes are unknown (16 * 1 MiB = 16 MiB worst case).
const MAX_BLOBS_PER_UNSIZED_CHUNK: usize = 16;
/// Maximum blobs per size-aware chunk so small-file repos still stay fast while checking budgets regularly.
const MAX_BLOBS_PER_SIZED_CHUNK: usize = 512;
const BATCH_HEADER_OVERHEAD_BYTES: u64 = 96;

/// Read multiple git blobs in size-bounded `git cat-file --batch` chunks so stdout never hits
/// the 64 MiB capture limit even on repositories with >64 MiB of distinct blobs.
pub fn read_blobs_batch(
    repo_root: &Path,
    blob_ids: &[String],
    whose: &GitRepo,
) -> Result<BTreeMap<String, Vec<u8>>, WeftonError> {
    if blob_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut unique: Vec<&str> = blob_ids.iter().map(String::as_str).collect();
    unique.sort_unstable();
    unique.dedup();
    let mut map = BTreeMap::new();
    for chunk in unique.chunks(MAX_BLOBS_PER_UNSIZED_CHUNK) {
        let part = read_blobs_single_chunk(repo_root, chunk, whose)?;
        map.extend(part);
    }
    Ok(map)
}

/// Read git blobs for `entries` in byte-bounded chunks (`<= 16 MiB` expected payload per git call),
/// invoking `on_chunk` after each chunk so builders can enforce wall/RSS budgets incrementally.
pub fn read_blobs_for_entries_chunked<F>(
    repo_root: &Path,
    entries: &[GitTreeEntry],
    mut on_chunk: F,
    whose: &GitRepo,
) -> Result<BTreeMap<String, Vec<u8>>, WeftonError>
where
    F: FnMut() -> Result<(), WeftonError>,
{
    let mut sizes_by_oid: BTreeMap<&str, u64> = BTreeMap::new();
    for entry in entries {
        sizes_by_oid
            .entry(entry.blob_id.as_str())
            .or_insert(entry.size_bytes);
    }
    let mut all = BTreeMap::new();
    let mut chunk: Vec<&str> = Vec::new();
    let mut chunk_bytes = 0u64;
    for (oid, sz) in sizes_by_oid {
        let est = sz.saturating_add(BATCH_HEADER_OVERHEAD_BYTES);
        if !chunk.is_empty()
            && (chunk_bytes.saturating_add(est) > MAX_GIT_BATCH_BYTES
                || chunk.len() >= MAX_BLOBS_PER_SIZED_CHUNK)
        {
            let part = read_blobs_single_chunk(repo_root, &chunk, whose)?;
            all.extend(part);
            on_chunk()?;
            chunk.clear();
            chunk_bytes = 0;
        }
        chunk.push(oid);
        chunk_bytes = chunk_bytes.saturating_add(est);
    }
    if !chunk.is_empty() {
        let part = read_blobs_single_chunk(repo_root, &chunk, whose)?;
        all.extend(part);
        on_chunk()?;
    }
    Ok(all)
}

fn read_blobs_single_chunk(
    repo_root: &Path,
    unique: &[&str],
    whose: &GitRepo,
) -> Result<BTreeMap<String, Vec<u8>>, WeftonError> {
    let mut stdin_buf = String::with_capacity(unique.len() * 42);
    for oid in unique {
        if oid.is_empty() || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bilingual_error(
                ErrorCode::InvalidInput,
                "index_invalid_blob_id",
                "invalid git blob id in batch",
                "批次讀取中包含無效的 Git 物件雜湊",
            ));
        }
        stdin_buf.push_str(oid);
        stdin_buf.push('\n');
    }
    let stdout = run_git_checked(
        repo_root,
        &["cat-file", "--batch"],
        Some(stdin_buf.as_bytes()),
        whose,
    )?;
    parse_cat_file_batch(&stdout, unique)
}

fn parse_cat_file_batch(
    bytes: &[u8],
    requested: &[&str],
) -> Result<BTreeMap<String, Vec<u8>>, WeftonError> {
    let mut map = BTreeMap::new();
    let mut pos = 0usize;
    for expected_oid in requested {
        let Some(nl_rel) = bytes[pos..].iter().position(|&b| b == b'\n') else {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_git_batch_truncated",
                "truncated git cat-file --batch stream",
                "git cat-file --batch 串流遭到截斷",
            ));
        };
        let header = std::str::from_utf8(&bytes[pos..pos + nl_rel]).map_err(|_| {
            bilingual_error(
                ErrorCode::IoError,
                "index_git_batch_parse",
                "non-UTF-8 git cat-file --batch header",
                "git cat-file --batch 標頭不是有效的 UTF-8",
            )
        })?;
        pos += nl_rel + 1;
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() == 2 && parts[1] == "missing" {
            return Err(bilingual_error(
                ErrorCode::NotFound,
                "index_git_blob_missing",
                &format!("git blob missing: {expected_oid}"),
                &format!("找不到 Git 物件：{expected_oid}"),
            ));
        }
        if parts.len() < 3 {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_git_batch_parse",
                &format!("malformed git cat-file header: {header}"),
                &format!("git cat-file 標頭格式錯誤：{header}"),
            ));
        }
        let size: usize = parts[2].parse().map_err(|_| {
            bilingual_error(
                ErrorCode::IoError,
                "index_git_batch_parse",
                &format!("invalid blob size in git cat-file header: {header}"),
                &format!("git cat-file 標頭中的大小無效：{header}"),
            )
        })?;
        if pos + size > bytes.len() {
            return Err(bilingual_error(
                ErrorCode::IoError,
                "index_git_batch_truncated",
                "truncated git cat-file blob payload",
                "git cat-file 物件內容遭到截斷",
            ));
        }
        let payload = bytes[pos..pos + size].to_vec();
        pos += size;
        if bytes.get(pos) == Some(&b'\n') {
            pos += 1;
        }
        map.insert((*expected_oid).to_owned(), payload);
    }
    Ok(map)
}

/// Compute changed/added/deleted/renamed paths between `old_commit` and `new_commit`.
pub fn diff_commits(
    repo_root: &Path,
    old_commit: &str,
    new_commit: &str,
    whose: &GitRepo,
) -> Result<Vec<GitDiffChange>, WeftonError> {
    diff_commits_with_timeout(
        repo_root,
        old_commit,
        new_commit,
        DEFAULT_GIT_TIMEOUT,
        whose,
    )
}

/// Compute changed/added/deleted/renamed paths bounded by a shared query deadline.
pub fn diff_commits_with_deadline(
    repo_root: &Path,
    old_commit: &str,
    new_commit: &str,
    deadline: Instant,
    whose: &GitRepo,
) -> Result<Vec<GitDiffChange>, WeftonError> {
    let timeout = remaining_git_timeout(deadline)?;
    diff_commits_with_timeout(repo_root, old_commit, new_commit, timeout, whose)
}

fn diff_commits_with_timeout(
    repo_root: &Path,
    old_commit: &str,
    new_commit: &str,
    timeout: Duration,
    whose: &GitRepo,
) -> Result<Vec<GitDiffChange>, WeftonError> {
    validate_git_commit_arg("old_commit", old_commit)?;
    validate_git_commit_arg("new_commit", new_commit)?;
    let range = format!("{old_commit}..{new_commit}");
    let stdout = run_git_checked_with_timeout(
        repo_root,
        &["diff", "--name-status", "-z", "-M", &range],
        None,
        timeout,
        whose,
    )?;
    parse_diff_name_status_z(&stdout)
}

fn parse_diff_name_status_z(bytes: &[u8]) -> Result<Vec<GitDiffChange>, WeftonError> {
    let tokens: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|t| !t.is_empty())
        .map(|t| String::from_utf8_lossy(t).into_owned())
        .collect();
    let mut changes = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let status = tokens[i].as_str();
        let code = status.as_bytes().first().copied().unwrap_or(0);
        match code {
            b'A' => {
                let path = tokens.get(i + 1).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing path after A status in git diff",
                        "git diff 的 A 狀態後缺少路徑",
                    )
                })?;
                changes.push(GitDiffChange::Added { path });
                i += 2;
            }
            b'M' | b'T' => {
                let path = tokens.get(i + 1).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing path after M status in git diff",
                        "git diff 的 M 狀態後缺少路徑",
                    )
                })?;
                changes.push(GitDiffChange::Modified { path });
                i += 2;
            }
            b'D' => {
                let path = tokens.get(i + 1).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing path after D status in git diff",
                        "git diff 的 D 狀態後缺少路徑",
                    )
                })?;
                changes.push(GitDiffChange::Deleted { path });
                i += 2;
            }
            b'R' => {
                let old_path = tokens.get(i + 1).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing old path after R status in git diff",
                        "git diff 的 R 狀態後缺少舊路徑",
                    )
                })?;
                let new_path = tokens.get(i + 2).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing new path after R status in git diff",
                        "git diff 的 R 狀態後缺少新路徑",
                    )
                })?;
                changes.push(GitDiffChange::Renamed { old_path, new_path });
                i += 3;
            }
            b'C' => {
                let old_path = tokens.get(i + 1).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing old path after C status in git diff",
                        "git diff 的 C 狀態後缺少舊路徑",
                    )
                })?;
                let new_path = tokens.get(i + 2).cloned().ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_git_diff_parse",
                        "missing new path after C status in git diff",
                        "git diff 的 C 狀態後缺少新路徑",
                    )
                })?;
                changes.push(GitDiffChange::Copied { old_path, new_path });
                i += 3;
            }
            _ => {
                i += 2;
            }
        }
    }
    Ok(changes)
}

/// List uncommitted modified/untracked/deleted paths in a working tree (ONLY for query-time live scan, NEVER for index building).
pub fn worktree_dirty_paths(
    worktree_root: &Path,
    whose: &GitRepo,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    worktree_dirty_paths_with_timeout(worktree_root, DEFAULT_GIT_TIMEOUT, whose)
}

/// List uncommitted modified/untracked/deleted paths bounded by a shared query deadline.
pub fn worktree_dirty_paths_with_deadline(
    worktree_root: &Path,
    deadline: Instant,
    whose: &GitRepo,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    let timeout = remaining_git_timeout(deadline)?;
    worktree_dirty_paths_with_timeout(worktree_root, timeout, whose)
}

/// As above, reusing a refreshed copy of the git index kept in `keep_in`, so that only
/// the first query after a checkout pays for reading unchanged files.
pub(crate) fn worktree_dirty_paths_kept(
    worktree_root: &Path,
    keep_in: Option<&Path>,
    deadline: Instant,
    whose: &GitRepo,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    if let Some(kept) = keep_in.and_then(|dir| kept_index::prepare(worktree_root, dir))
        && let Some(copy) = kept.path().to_str()
    {
        let mut env = clean_git_env();
        env.insert("GIT_INDEX_FILE".to_owned(), copy.to_owned());
        // The lock taken for the refresh is on the copy, never on the person's index.
        env.insert("GIT_OPTIONAL_LOCKS".to_owned(), "1".to_owned());
        let args: Vec<String> = STATUS_ARGS.iter().map(|a| (*a).to_owned()).collect();
        let timeout = remaining_git_timeout(deadline)?;
        // Keep the cache lock while Git uses the copy; on failure the plain
        // status below still answers correctly.
        if let Ok(out) =
            run_git_output_with_timeout(worktree_root, &args, &env, None, timeout, whose)
            && out.exit_code == 0
        {
            return Ok(parse_status(&out.stdout));
        }
    }
    worktree_dirty_paths_with_deadline(worktree_root, deadline, whose)
}

const STATUS_ARGS: &[&str] = &["status", "--porcelain=v1", "-z", "-uall"];

fn worktree_dirty_paths_with_timeout(
    worktree_root: &Path,
    timeout: Duration,
    whose: &GitRepo,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    let mut args = vec!["--no-optional-locks"];
    args.extend_from_slice(STATUS_ARGS);
    let stdout = run_git_checked_with_timeout(worktree_root, &args, None, timeout, whose)?;
    Ok(parse_status(&stdout))
}

fn parse_status(stdout: &[u8]) -> (Vec<String>, Vec<String>) {
    let mut changed = Vec::new();
    let mut deleted = Vec::new();
    let mut parts = stdout.split(|&b| b == 0).filter(|p| !p.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        // Porcelain -z gives the destination first. A copy keeps its
        // source, while a rename also hides the old indexed path.
        if (matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C'))
            && let Some(old) = parts.next()
            && (x == b'R' || y == b'R')
        {
            deleted.push(String::from_utf8_lossy(old).into_owned());
        }
        // DU and UD are modify/delete conflicts with a file left to inspect.
        if (x == b'D' || y == b'D') && x != b'U' && y != b'U' {
            deleted.push(path);
        } else {
            changed.push(path);
        }
    }
    changed.sort();
    changed.dedup();
    deleted.sort();
    deleted.dedup();
    // A staged deletion or rename can be followed by ?? at the old path.
    deleted.retain(|path| changed.binary_search(path).is_err());
    (changed, deleted)
}

#[test]
fn status_keeps_copy_sources_replacements_and_unmerged_files() {
    let (changed, deleted) = parse_status(
        b"C  copy.go\0source.go\0M  source.go\0R  moved.py\0old.py\0?? old.py\0DU ours.rs\0UD theirs.ts\0 D gone.rs\0",
    );
    assert_eq!(
        changed,
        [
            "copy.go",
            "moved.py",
            "old.py",
            "ours.rs",
            "source.go",
            "theirs.ts"
        ]
    );
    assert_eq!(deleted, ["gone.rs"]);
}
