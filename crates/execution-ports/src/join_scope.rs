//! Join derivation shared by the report verifier and the review packet.
//!
//! A join request and a joined report keep three commit ids (the commit
//! that passed, the main commit that was asked for, the reported tip).
//! Every list and text worked out from them lives here, in one place,
//! so a second report of the same tip, a leader who sends the task back,
//! and a later reviewer all get the same answer. Nothing here is stored.

use std::collections::{BTreeMap, HashSet};
use wefton_contracts::restack_scope::{RESTACK_MAX_FILES, is_oid};

use crate::process::GitRunPort;

/// A join remerge diff above this size becomes a normal (unscoped) review.
pub const JOIN_REMERGE_MAX_BYTES: usize = 204_800;

/// Settings the host pins for every verification git call. The worker
/// owns its seat's settings, so anything that shapes diffs, merges or
/// paging is fixed here; the runner already drops system and user
/// settings, and `-c` wins over the repository's own.
pub const VERIFY_CONFIG: &[&str] = &[
    "--no-replace-objects",
    "-c",
    "core.pager=cat",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.renames=false",
    "-c",
    "core.quotePath=false",
    "-c",
    "diff.ignoreSubmodules=none",
    "-c",
    "merge.renames=true",
    "-c",
    "merge.conflictStyle=merge",
];

/// `VERIFY_CONFIG` plus the caller's git arguments.
pub fn join_git_args(args: &[&str]) -> Vec<String> {
    VERIFY_CONFIG
        .iter()
        .chain(args.iter())
        .map(|s| s.to_string())
        .collect()
}

/// File paths out of a NUL-terminated raw tree diff (`git diff-tree -z
/// --raw`): `:oldmode newmode oldsha newsha status\0path\0` records, with
/// a second path for renames and copies. Paths are raw bytes, quoted the
/// way git does: binary files, mode and link changes, quoted names and
/// any seat diff setting cannot hide a name. `None` when malformed (the
/// caller judges everything) or past the file bound.
pub fn raw_diff_names(raw: &[u8]) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    Some(
        raw_entries(raw)?
            .into_iter()
            .flatten()
            .filter(|path| seen.insert(path.clone()))
            .map(|path| wefton_foundation::git_path::quote_lossless(&path))
            .collect(),
    )
}

fn raw_entries(raw: &[u8]) -> Option<Vec<Vec<Vec<u8>>>> {
    let mut entries = Vec::new();
    let mut names = 0;
    let mut records = raw.split(|byte| *byte == 0);
    loop {
        let header = records.next()?;
        if header.is_empty() {
            return records.next().is_none().then_some(entries);
        }
        if !header.starts_with(b":") {
            return None;
        }
        let status = header.rsplit(|byte| *byte == b' ').next()?;
        let count = match status.first()? {
            b'R' | b'C' => 2,
            b'A' | b'D' | b'M' | b'T' => 1,
            _ => return None,
        };
        names += count;
        if names > RESTACK_MAX_FILES {
            return None;
        }
        let mut entry = Vec::new();
        for _ in 0..count {
            entry.push(records.next().filter(|path| !path.is_empty())?.to_vec());
        }
        entries.push(entry);
    }
}

/// The result tree plus every conflicting path of a `git merge-tree
/// --write-tree -z` output, plus a count of records too broken to name.
/// Names are raw bytes, quoted the way git does, so a newline or a
/// non-UTF-8 name is never dropped. First-seen order is kept.
pub fn parse_merge_tree_output(stdout: &[u8]) -> (Option<String>, Vec<String>, usize) {
    let (tree, names, unnamed) = merge_tree_bytes(stdout);
    (tree, display_names(&names), unnamed)
}

fn display_names(names: &[Vec<u8>]) -> Vec<String> {
    names
        .iter()
        .map(|path| wefton_foundation::git_path::quote_lossless(path))
        .collect()
}

fn merge_tree_bytes(stdout: &[u8]) -> (Option<String>, Vec<Vec<u8>>, usize) {
    let mut records = stdout.split(|byte| *byte == 0);
    let first = records.next().unwrap_or(b"");
    let tree = std::str::from_utf8(first)
        .ok()
        .map(str::trim)
        .filter(|oid| is_oid(oid))
        .map(str::to_string);
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut unnamed = usize::from(!stdout.ends_with(&[0]));
    for entry in records.take_while(|entry| !entry.is_empty()) {
        // A stage record is `<mode> <blob> <stage>\t<path>`; the
        // path is raw bytes up to the NUL, whatever it holds.
        let path = entry
            .iter()
            .position(|byte| *byte == b'\t')
            .map(|tab| &entry[tab + 1..])
            .filter(|path| !path.is_empty());
        match path {
            Some(path) => {
                if seen.insert(path) {
                    files.push(path.to_vec());
                }
            }
            None => unnamed += 1,
        }
    }
    (tree, files, unnamed)
}

/// A join remerge diff or name list above this size becomes a normal
/// (unscoped) review. Name output is stopped while it is read, never
/// held past this plus one read.
pub const JOIN_NAMES_MAX_BYTES: usize = 1_048_576;

/// One-line git answers (a tree id, a parent line, a merge probe) stop
/// after this many bytes.
const JOIN_LINE_MAX_BYTES: usize = 4096;

/// What Git says about a join merge, derived from the three ids whenever
/// it is needed and never stored: the conflicts between the parents, the
/// worker's own files, and the capped remerge diff.
pub struct JoinDerived {
    /// Paths the automatic merge flags as conflicting between the parents.
    pub conflicts: Vec<String>,
    /// The worker's own files: the hand resolution (automatic merge vs
    /// committed tree) plus the seat's own range (passed commit vs first
    /// parent, or the superseded join's own side). `None` when the names
    /// cannot be read or do not fit: the review is a normal one then, over
    /// unknown files never a scoped one.
    pub files: Option<Vec<String>>,
    /// The remerge diff with the seat's own range appended, capped at
    /// [`JOIN_REMERGE_MAX_BYTES`]. `None` when empty, too big or unreadable.
    pub remerge: Option<Vec<u8>>,
    /// Proven only when every read worked: the worker resolved nothing by
    /// hand and added no own range. Never true when truncated.
    pub empty: bool,
    /// Too big or unreadable: judge the merge as a normal review.
    pub truncated: bool,
}

/// What a join derivation is anchored at: the passed commit, the main
/// commit that was asked for, the last verified join tip, the parents
/// and the reported tip.
#[derive(Debug, Clone, Copy)]
pub struct JoinDerive<'a> {
    /// The commit that passed review.
    pub reviewed: &'a str,
    /// The main commit the join request asked for.
    pub asked_main: Option<&'a str>,
    /// The join tip the last verified report left, if this report
    /// supersedes one.
    pub own_base: Option<&'a str>,
    /// The reported tip's first parent (the seat's line).
    pub p1: &'a str,
    /// The reported tip's second parent (main's line).
    pub p2: &'a str,
    /// The reported tip.
    pub tip: &'a str,
}

/// One git read with a limit, for names, merge-tree and remerge output:
/// the reader stops at the limit while git is still writing, so big
/// output is never held whole. `None` when git cannot answer at all.
pub struct CappedOutput {
    /// The bytes kept: the whole output, or the limit plus one proving
    /// byte when `over`.
    pub bytes: Vec<u8>,
    /// The output did not fit: the caller degrades, it never shows a cut.
    pub over: bool,
    /// Git's own exit code; `None` when the reader stopped git first.
    pub exit_code: Option<i32>,
}

fn capped_error(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: format!("join git read stopped: {reason}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

/// THE limited git reader: every join derivation read goes through here.
/// The reader takes at most the limit plus one byte from the stream, then
/// fails: on a streaming runner that stops git at once, on a collecting
/// runner the kept bytes prove the output did not fit.
pub fn read_capped(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    args: &[&str],
    limit: usize,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<CappedOutput> {
    let owned = join_git_args(args);
    let mut kept = Vec::new();
    let mut over = false;
    let mut ran = false;
    let result = git.read_git(
        repo,
        &owned,
        &BTreeMap::new(),
        None,
        &mut |stream: &mut dyn std::io::Read| {
            ran = true;
            let mut chunk = [0u8; 8192];
            loop {
                if kept.len() > limit {
                    over = true;
                    return Err(capped_error("join_output_over_limit"));
                }
                let want = (limit + 1 - kept.len()).min(chunk.len());
                let n = stream
                    .read(&mut chunk[..want])
                    .map_err(|_| capped_error("join_output_unread"))?;
                if n == 0 {
                    return Ok(());
                }
                kept.extend_from_slice(&chunk[..n]);
            }
        },
        whose,
    );
    match result {
        Ok(output) if ran => Some(CappedOutput {
            bytes: kept,
            over: false,
            exit_code: Some(output.exit_code),
        }),
        Ok(_) => {
            // A runner without streaming never calls the reader for a
            // nonzero exit and drops what it collected: read once more,
            // directly, and enforce the limit post-hoc.
            let retry = git
                .run_git(repo, &owned, &BTreeMap::new(), None, whose)
                .ok()?;
            let over = retry.stdout.len() > limit;
            Some(CappedOutput {
                bytes: retry.stdout,
                over,
                exit_code: Some(retry.exit_code),
            })
        }
        Err(_) if over => Some(CappedOutput {
            bytes: kept,
            over: true,
            exit_code: None,
        }),
        Err(_) => None,
    }
}

/// Whether `ancestor` reaches `head`: one exit code, no output read.
fn is_ancestor(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    ancestor: &str,
    head: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<bool> {
    let out = git
        .run_git(
            repo,
            &join_git_args(&["merge-base", "--is-ancestor", ancestor, head]),
            &BTreeMap::new(),
            None,
            whose,
        )
        .ok()?;
    Some(out.exit_code == 0)
}

/// Whether the range holds a merge commit: a seat line that merged is not
/// the worker's own line alone. `None` when git cannot answer.
fn range_has_merge(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    base: &str,
    head: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<bool> {
    let range = format!("{base}..{head}");
    let out = read_capped(
        git,
        repo,
        &["rev-list", "--merges", "--max-count=1", &range],
        JOIN_LINE_MAX_BYTES,
        whose,
    )?;
    if out.over || out.exit_code != Some(0) {
        return None;
    }
    Some(!String::from_utf8_lossy(&out.bytes).trim().is_empty())
}

/// The parents of one commit, when it is exactly a two-parent merge.
fn merge_parents_of(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<(String, String)> {
    let out = read_capped(
        git,
        repo,
        &["rev-list", "--parents", "-n", "1", tip],
        JOIN_LINE_MAX_BYTES,
        whose,
    )?;
    if out.over || out.exit_code != Some(0) {
        return None;
    }
    let text = String::from_utf8(out.bytes).ok()?;
    let mut words = text.split_whitespace();
    let (Some(_), Some(first), Some(second), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    (is_oid(first) && is_oid(second)).then(|| (first.to_string(), second.to_string()))
}

/// THE join derivation: everything a join review shows, worked out from
/// the passed commit, the asked main and the reported tip. A second
/// report of the same tip, a leader who sends the task back, and a later
/// reviewer all get the same answer, because nothing here is stored.
/// Anything too big or unreadable degrades to a normal review; no size
/// and no git failure ever fails the report.
pub fn derive_join(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    input: JoinDerive<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> JoinDerived {
    // Report verification and partitioning consume only the size, names
    // and emptiness. Reviewer text uses derive_join_with below.
    derive_join_with(git, repo, input, whose, |_, own, _| {
        let patch = |args: &[&str]| {
            let out = read_capped(git, repo, args, JOIN_REMERGE_MAX_BYTES, whose)?;
            (!out.over && out.exit_code == Some(0)).then_some(out.bytes)
        };
        let extra = match own {
            Some(range) => patch(&[
                "diff",
                "--no-textconv",
                "--no-ext-diff",
                "--no-renames",
                &range.from,
                &range.to,
                "--",
            ])?,
            None => Vec::new(),
        };
        Some((
            patch(&[
                "show",
                "--remerge-diff",
                "--format=",
                "--no-textconv",
                "--no-ext-diff",
                "--no-renames",
                input.tip,
            ])?,
            extra,
        ))
    })
}

/// Two pinned Git trees and their exact changed names, paired for renames.
pub struct JoinRange {
    pub from: String,
    pub to: String,
    pub entries: Vec<Vec<Vec<u8>>>,
}

/// Resolve *both* ranges and the conflicts before asking for any patch.
/// The callback sees only unquoted bytes. A failed decision degrades the
/// packet to an unscoped review without a body.
pub fn derive_join_with(
    git: &dyn GitRunPort,
    repo: &std::path::Path,
    input: JoinDerive<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
    patches: impl FnOnce(&JoinRange, Option<&JoinRange>, &[Vec<u8>]) -> Option<(Vec<u8>, Vec<u8>)>,
) -> JoinDerived {
    let truncated = |conflicts: Vec<String>| JoinDerived {
        conflicts,
        files: None,
        remerge: None,
        empty: false,
        truncated: true,
    };
    // Only full commit ids reach git: anything else degrades, it never
    // becomes a flag or a revision expression.
    for id in [
        Some(input.reviewed),
        input.asked_main,
        input.own_base,
        Some(input.p1),
        Some(input.p2),
        Some(input.tip),
    ]
    .into_iter()
    .flatten()
    {
        if !is_oid(id) {
            return truncated(Vec::new());
        }
    }
    // When a reader stops git at its limit, git gets SIGTERM first and up to
    // 2 s to clean up after itself, then SIGKILL.
    // The seat's own range when p1 moved past the passed tip (or a
    // superseded join's own side): its files and diff join the review.
    let mut own = None;
    let mut own_superseded = false;
    if input.p1 != input.reviewed {
        enum OwnRange {
            /// From the passed commit to the first parent.
            Direct,
            /// From the automatic merge of the passed commit and the asked
            /// main to the first parent.
            Superseded { asked: String },
        }
        let supersede_base = match (input.own_base, input.asked_main) {
            (Some(base), Some(asked)) if base != input.reviewed => Some((base, asked)),
            _ => None,
        };
        let range = match supersede_base {
            Some((base, asked)) => match is_ancestor(git, repo, base, input.p1, whose) {
                // The seat line starts at the verified join: its own side
                // is worked out from the passed commit and the asked main.
                Some(true) => {
                    let verified = merge_parents_of(git, repo, base, whose)
                        .is_some_and(|(_, second)| second == asked);
                    let clean =
                        range_has_merge(git, repo, base, input.p1, whose).is_some_and(|has| !has);
                    if verified && clean {
                        OwnRange::Superseded {
                            asked: asked.to_string(),
                        }
                    } else {
                        return truncated(Vec::new());
                    }
                }
                // The worker rebuilt from the passed commit: the direct
                // range, guarded below against a merged main.
                Some(false) => OwnRange::Direct,
                None => return truncated(Vec::new()),
            },
            None => OwnRange::Direct,
        };
        // A seat line that merged holds main's side: only a merge-free
        // direct range counts as the worker's own.
        if matches!(range, OwnRange::Direct)
            && range_has_merge(git, repo, input.reviewed, input.p1, whose) != Some(false)
        {
            return truncated(Vec::new());
        }
        let range_from = match &range {
            OwnRange::Direct => input.reviewed.to_string(),
            OwnRange::Superseded { asked } => {
                let auto = read_capped(
                    git,
                    repo,
                    &["merge-tree", "--write-tree", "-z", input.reviewed, asked],
                    JOIN_NAMES_MAX_BYTES,
                    whose,
                );
                let (tree, _, unnamed) = auto
                    .as_ref()
                    .filter(|out| !out.over)
                    .map(|out| merge_tree_bytes(&out.bytes))
                    .unwrap_or((None, Vec::new(), 0));
                let good = auto
                    .as_ref()
                    .is_some_and(|out| !out.over && matches!(out.exit_code, Some(0) | Some(1)));
                match (good && unnamed == 0, tree) {
                    (true, Some(tree)) => {
                        own_superseded = true;
                        tree
                    }
                    _ => return truncated(Vec::new()),
                }
            }
        };
        let raw = read_capped(
            git,
            repo,
            &[
                "diff-tree",
                "--no-commit-id",
                "--raw",
                "--no-abbrev",
                "-M",
                "-r",
                "-z",
                &range_from,
                input.p1,
                "--",
            ],
            JOIN_NAMES_MAX_BYTES,
            whose,
        );
        let Some(entries) = raw
            .filter(|out| !out.over && out.exit_code == Some(0))
            .and_then(|out| raw_entries(&out.bytes))
        else {
            return truncated(Vec::new());
        };
        own = Some(JoinRange {
            from: range_from,
            to: input.p1.into(),
            entries,
        });
    }
    // The automatic merge result with default settings: on conflict git
    // still writes the marker tree, which separates hand-touched files
    // from cleanly merged ones the same way.
    let auto = read_capped(
        git,
        repo,
        &["merge-tree", "--write-tree", "-z", input.p1, input.p2],
        JOIN_NAMES_MAX_BYTES,
        whose,
    );
    let (auto_tree, raw_conflicts, unnamed) = auto
        .as_ref()
        .filter(|out| !out.over)
        .map(|out| merge_tree_bytes(&out.bytes))
        .unwrap_or((None, Vec::new(), 0));
    let usable = auto
        .as_ref()
        .is_some_and(|out| !out.over && matches!(out.exit_code, Some(0) | Some(1)));
    let conflicts = display_names(&raw_conflicts);
    if unnamed != 0 || conflicts.len() > RESTACK_MAX_FILES {
        return truncated(conflicts);
    }
    let auto_tree = match (usable, auto_tree) {
        (true, Some(tree)) => tree,
        _ => return truncated(Vec::new()),
    };
    let tree_arg = format!("{}^{{tree}}", input.tip);
    let committed = read_capped(
        git,
        repo,
        &["rev-parse", tree_arg.as_str()],
        JOIN_LINE_MAX_BYTES,
        whose,
    )
    .filter(|out| !out.over && out.exit_code == Some(0))
    .and_then(|out| String::from_utf8(out.bytes).ok())
    .map(|tree| tree.trim().to_string())
    .filter(|tree| is_oid(tree));
    let Some(committed) = committed else {
        return truncated(conflicts);
    };
    // Names come from the tree comparison; the patch text is only shown,
    // never read for names.
    let raw = read_capped(
        git,
        repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--raw",
            "--no-abbrev",
            "-M",
            "-r",
            "-z",
            auto_tree.as_str(),
            committed.as_str(),
            "--",
        ],
        JOIN_NAMES_MAX_BYTES,
        whose,
    );
    let Some(entries) = raw
        .filter(|out| !out.over && out.exit_code == Some(0))
        .and_then(|out| raw_entries(&out.bytes))
    else {
        return truncated(conflicts);
    };
    let resolution = JoinRange {
        from: auto_tree,
        to: committed,
        entries,
    };
    let mut files: Vec<_> = resolution
        .entries
        .iter()
        .chain(own.iter().flat_map(|range| range.entries.iter()))
        .flatten()
        .map(|name| wefton_foundation::git_path::quote_lossless(name))
        .collect();
    files.sort();
    files.dedup();
    if files.len() > RESTACK_MAX_FILES {
        return truncated(conflicts);
    }
    let Some((mut shown, extra_diff)) = patches(&resolution, own.as_ref(), &raw_conflicts) else {
        return truncated(conflicts);
    };
    if !extra_diff.is_empty() {
        let head = if own_superseded {
            "\n--- own side since the passed commit and the asked main (not from main; judge these too) ---\n"
                .to_string()
        } else {
            format!(
                "\n--- own commits {}..{} (not from main; judge these too) ---\n",
                input.reviewed, input.p1
            )
        };
        shown.extend_from_slice(head.as_bytes());
        shown.extend_from_slice(&extra_diff);
    }
    if shown.len() > JOIN_REMERGE_MAX_BYTES {
        return truncated(conflicts);
    }
    let empty = shown
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'));
    JoinDerived {
        conflicts,
        files: Some(files),
        remerge: if empty { None } else { Some(shown) },
        empty,
        truncated: false,
    }
}

#[cfg(test)]
mod join_scope_tests {
    use super::*;

    #[test]
    fn raw_tree_diff_names_cover_binary_quoted_and_weird_names() {
        // One added binary file, one modified file with a space, one with
        // a newline, one outside UTF-8: all named, none read from patch
        // text, none dropped.
        let mut raw = b":000000 100644 0000000000000000000000000000000000000000 aaaabbbbccccddddeeeeffff0000111122223333 A\0".to_vec();
        raw.extend_from_slice(b"sneakybin.dat\0");
        raw.extend_from_slice(b":100644 100644 aaaabbbbccccddddeeeeffff0000111122223333 bbbbccccddddeeeeffff00001111222233334444 M\0sp ace.txt\0");
        raw.extend_from_slice(b":100644 100644 aaaabbbbccccddddeeeeffff0000111122223333 bbbbccccddddeeeeffff00001111222233334444 M\0a\nb.txt\0");
        raw.extend_from_slice(b":100644 100644 aaaabbbbccccddddeeeeffff0000111122223333 bbbbccccddddeeeeffff00001111222233334444 M\0bin\xffname.txt\0");
        let names = raw_diff_names(&raw).expect("names parse");
        assert_eq!(
            names,
            vec![
                "sneakybin.dat",
                "sp ace.txt",
                "\"a\\nb.txt\"",
                "\"bin\\377name.txt\""
            ]
        );
    }

    #[test]
    fn raw_tree_diff_names_reject_garbage() {
        assert_eq!(raw_diff_names(b""), Some(Vec::new()));
        assert!(raw_diff_names(b"diff --git a/f.txt b/f.txt\n").is_none());
        assert!(raw_diff_names(b":100644 100644 a b M\0").is_none());
    }
}

#[cfg(test)]
mod capped_read_tests {
    use super::*;
    use crate::process::{GitRunOutput, GitRunPort};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_foundation::core_error::WeftonError;

    /// A git that streams `size` bytes through the reader and counts what
    /// the reader actually took, like the real streaming runner: a reader
    /// failure stops the stream and fails the read.
    struct BigGit {
        size: usize,
        pulled: Arc<AtomicUsize>,
    }

    impl GitRunPort for BigGit {
        fn run_git(
            &self,
            _: &Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            panic!("the capped reader streams, it never collects");
        }

        fn read_git(
            &self,
            _: &Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&mut crate::process::GitInput<'_>>,
            read: &mut crate::process::GitReader<'_>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            struct Count<'a> {
                left: usize,
                pulled: &'a AtomicUsize,
            }
            impl std::io::Read for Count<'_> {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    let n = self.left.min(buf.len());
                    buf[..n].fill(b'x');
                    self.left -= n;
                    self.pulled.fetch_add(n, Ordering::SeqCst);
                    Ok(n)
                }
            }
            let mut stream = Count {
                left: self.size,
                pulled: &self.pulled,
            };
            read(&mut stream)?;
            Ok(GitRunOutput {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    /// A git without streaming: the default `read_git` collects first and
    /// only calls the reader for a zero exit.
    struct CollectGit {
        exit_code: i32,
        stdout: Vec<u8>,
    }

    impl GitRunPort for CollectGit {
        fn run_git(
            &self,
            _: &Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            Ok(GitRunOutput {
                exit_code: self.exit_code,
                stdout: self.stdout.clone(),
                stderr: Vec::new(),
            })
        }
    }

    #[test]
    fn big_output_stops_at_the_limit_while_it_is_read() {
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let pulled = Arc::new(AtomicUsize::new(0));
        let git = BigGit {
            size: 2 * 1024 * 1024,
            pulled: pulled.clone(),
        };
        let out = read_capped(&git, Path::new("/repo"), &["show", "tip"], 204_800, &fresh)
            .expect("an over-limit read degrades, it never fails");
        assert!(out.over, "two megabytes do not fit two hundred kilobytes");
        assert_eq!(
            pulled.load(Ordering::SeqCst),
            204_801,
            "the reader stops at the limit plus one proving byte"
        );
        assert_eq!(out.bytes.len(), 204_801);
        assert_eq!(out.exit_code, None, "git was stopped, not waited on");
    }

    #[test]
    fn small_output_reads_exactly() {
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let pulled = Arc::new(AtomicUsize::new(0));
        let git = BigGit {
            size: 100,
            pulled: pulled.clone(),
        };
        let out =
            read_capped(&git, Path::new("/repo"), &["show", "tip"], 204_800, &fresh).expect("read");
        assert!(!out.over);
        assert_eq!(out.bytes, vec![b'x'; 100]);
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(pulled.load(Ordering::SeqCst), 100);
    }

    #[test]
    fn a_nonzero_exit_without_streaming_keeps_its_output() {
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        // merge-tree reports conflicts with exit 1 and its output: a
        // collecting runner never calls the reader for it, so the
        // collected bytes are used, post-hoc.
        let git = CollectGit {
            exit_code: 1,
            stdout: b"tree-and-conflicts".to_vec(),
        };
        let out = read_capped(
            &git,
            Path::new("/repo"),
            &["merge-tree", "a", "b"],
            204_800,
            &fresh,
        )
        .expect("read");
        assert!(!out.over);
        assert_eq!(out.bytes, b"tree-and-conflicts");
        assert_eq!(out.exit_code, Some(1));
    }

    #[test]
    fn a_collecting_runner_still_enforces_the_limit() {
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let git = CollectGit {
            exit_code: 0,
            stdout: vec![b'x'; 300_000],
        };
        let out =
            read_capped(&git, Path::new("/repo"), &["show", "tip"], 204_800, &fresh).expect("read");
        assert!(out.over, "the limit holds however the runner reads");
    }
}

#[cfg(test)]
mod supersede_tests {
    use super::*;
    use crate::process::{GitRunOutput, GitRunPort};
    use std::path::Path;
    use std::sync::Mutex;
    use wefton_foundation::core_error::WeftonError;

    const R: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const T1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const M1: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const T2: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const M2: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const R2: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const F: &str = "9999999999999999999999999999999999999999";
    const AUTO: &str = "1111111111111111111111111111111111111111";
    const AUTO2: &str = "2222222222222222222222222222222222222222";
    const COMMITTED: &str = "3333333333333333333333333333333333333333";

    /// A merge of the passed commit and the asked main, then main moves
    /// and the worker merges again: every answer is scripted, every call
    /// recorded, so the test proves WHICH range was derived, not only that
    /// an answer came back.
    struct ScriptGit {
        calls: Mutex<Vec<Vec<String>>>,
        m1_second_parent: &'static str,
        merges_on_seat_line: bool,
        p1_descends_m1: bool,
    }

    impl ScriptGit {
        fn scripted(&self, args: &[String]) -> (i32, Vec<u8>) {
            let has = |word: &str| args.iter().any(|arg| arg == word);
            if has("--is-ancestor") {
                let yes = self.p1_descends_m1
                    && args.iter().any(|arg| arg == M1)
                    && !args.iter().any(|arg| arg.contains(".."));
                return ((if yes { 0 } else { 1 }), Vec::new());
            }
            if has("--merges") {
                let range = args.last().cloned().unwrap_or_default();
                // M1..M1 is empty; R..M1 holds the M1 merge itself; the
                // seat line past M1 holds a merge only when scripted.
                let holds = if range == format!("{M1}..{M1}") {
                    false
                } else if range == format!("{R}..{M1}") {
                    true
                } else {
                    self.merges_on_seat_line
                };
                let out = if holds {
                    format!("{M1}\n").into_bytes()
                } else {
                    Vec::new()
                };
                return (0, out);
            }
            if has("--parents") {
                if args.iter().any(|arg| arg == M1) {
                    return (
                        0,
                        format!("{M1} {R} {}\n", self.m1_second_parent).into_bytes(),
                    );
                }
                return (0, format!("{M2} {M1} {T2}\n").into_bytes());
            }
            if has("merge-tree") {
                let tree = if args.iter().any(|arg| arg == R) {
                    AUTO2
                } else {
                    AUTO
                };
                return (0, format!("{tree}\0").into_bytes());
            }
            if has("rev-parse") {
                return (0, format!("{COMMITTED}\n").into_bytes());
            }
            if has("diff-tree") {
                // The superseded own side names only the worker's own
                // resolution; the naive passed..first-parent range would
                // also name main's file (probed below, never answered).
                let names = if args.iter().any(|arg| arg == AUTO2) {
                    ":100644 100644 0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 M\0own-res.txt\0"
                } else if args.iter().any(|arg| arg == R) && args.iter().any(|arg| arg == M1) {
                    ":100644 100644 0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 M\0main-only.txt\0:100644 100644 0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 M\0own-res.txt\0"
                } else if args.iter().any(|arg| arg == R2) {
                    ":100644 100644 0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 M\0own-seat.txt\0"
                } else {
                    ":100644 100644 0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 M\0m2res.txt\0"
                };
                return (0, names.as_bytes().to_vec());
            }
            if has("diff") {
                return (0, b"diff --git a/own-res.txt b/own-res.txt\n".to_vec());
            }
            if has("--remerge-diff") {
                return (0, b"diff --git a/m2res.txt b/m2res.txt\n".to_vec());
            }
            (0, Vec::new())
        }
    }

    impl GitRunPort for ScriptGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            self.calls.lock().unwrap().push(args.to_vec());
            let (exit_code, stdout) = self.scripted(args);
            Ok(GitRunOutput {
                exit_code,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    fn git() -> ScriptGit {
        ScriptGit {
            calls: Mutex::new(Vec::new()),
            m1_second_parent: T1,
            merges_on_seat_line: false,
            p1_descends_m1: true,
        }
    }

    fn asked_for_tip(git: &ScriptGit) -> JoinDerived {
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        derive_join(
            git,
            Path::new("/repo"),
            JoinDerive {
                reviewed: R,
                asked_main: Some(T1),
                own_base: Some(M1),
                p1: M1,
                p2: T2,
                tip: M2,
            },
            &fresh,
        )
    }

    fn ranged(calls: &[Vec<String>], from: &str, to: &str) -> bool {
        calls.iter().any(|args| {
            args.iter().any(|arg| arg == "diff-tree")
                && args.iter().any(|arg| arg == from)
                && args.iter().any(|arg| arg == to)
        })
    }

    #[test]
    fn a_second_report_derives_against_the_passed_commit_and_the_asked_main() {
        let git = git();
        let derived = asked_for_tip(&git);
        assert!(!derived.truncated, "the superseded join derives");
        let files = derived.files.expect("files");
        assert!(
            files.contains(&"own-res.txt".to_string()),
            "the earlier join's own side stays judged: {files:?}"
        );
        assert!(
            files.contains(&"m2res.txt".to_string()),
            "the new merge's own files stay judged: {files:?}"
        );
        assert!(
            !files.iter().any(|file| file == "main-only.txt"),
            "main-side names never count as the worker's: {files:?}"
        );
        let calls = git.calls.lock().unwrap();
        assert!(
            ranged(&calls, AUTO2, M1),
            "the own range starts at the automatic merge of passed and asked: {calls:?}"
        );
        assert!(
            !ranged(&calls, R, M1),
            "the naive passed..first-parent range is never read: {calls:?}"
        );
        let remerge = String::from_utf8(derived.remerge.expect("remerge")).unwrap();
        assert!(remerge.contains("m2res.txt"), "{remerge}");
        assert!(remerge.contains("own-res.txt"), "{remerge}");
        assert!(
            remerge.contains("own side since the passed commit and the asked main"),
            "{remerge}"
        );
    }

    #[test]
    fn a_base_that_merged_a_newer_main_degrades() {
        let git = ScriptGit {
            m1_second_parent: T2,
            ..git()
        };
        let derived = asked_for_tip(&git);
        assert!(
            derived.truncated,
            "the own side cannot exclude a main it was not asked for"
        );
        assert!(derived.files.is_none());
    }

    #[test]
    fn a_merge_on_the_seat_line_past_the_join_degrades() {
        // The seat line past the verified join merged again: its content
        // may hold a newer main, so the own side cannot be derived.
        let git = ScriptGit {
            merges_on_seat_line: true,
            ..git()
        };
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let derived = derive_join(
            &git,
            Path::new("/repo"),
            JoinDerive {
                reviewed: R,
                asked_main: Some(T1),
                own_base: Some(M1),
                p1: F,
                p2: T2,
                tip: M2,
            },
            &fresh,
        );
        assert!(
            derived.truncated,
            "a merge past the verified join may carry a newer main"
        );
        assert!(derived.files.is_none());
    }

    #[test]
    fn a_rebuilt_first_parent_falls_back_to_the_passed_commit() {
        // The worker rebuilt from the passed commit instead of building on
        // the verified join: the direct range, which holds no main.
        let git = ScriptGit {
            p1_descends_m1: false,
            ..git()
        };
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let derived = derive_join(
            &git,
            Path::new("/repo"),
            JoinDerive {
                reviewed: R,
                asked_main: Some(T1),
                own_base: Some(M1),
                p1: R2,
                p2: T2,
                tip: M2,
            },
            &fresh,
        );
        assert!(!derived.truncated, "a rebuilt seat line still derives");
        let files = derived.files.expect("files");
        assert!(
            files.contains(&"own-seat.txt".to_string()),
            "the rebuilt seat's own files stay judged: {files:?}"
        );
        assert!(
            !files.iter().any(|file| file == "main-only.txt"),
            "main-side names never count as the worker's: {files:?}"
        );
    }

    #[test]
    fn a_seat_line_that_merged_main_is_not_the_workers_own() {
        // No verified join beneath, but the direct range holds a merge:
        // legacy ranges with merges degrade instead of charging main.
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let git = ScriptGit {
            merges_on_seat_line: true,
            ..git()
        };
        let out = range_has_merge(&git, Path::new("/repo"), R, M1, &fresh);
        assert_eq!(out, Some(true), "the probe sees the R..M1 merge");
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let derived = derive_join(
            &git,
            Path::new("/repo"),
            JoinDerive {
                reviewed: R,
                asked_main: None,
                own_base: None,
                p1: M1,
                p2: T2,
                tip: M2,
            },
            &fresh,
        );
        assert!(
            derived.truncated,
            "a main-carrying range never counts as the worker's own"
        );
    }

    #[test]
    fn non_oid_anchors_never_reach_git() {
        let git = git();
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let derived = derive_join(
            &git,
            Path::new("/repo"),
            JoinDerive {
                reviewed: "--flag",
                asked_main: None,
                own_base: None,
                p1: M1,
                p2: T2,
                tip: M2,
            },
            &fresh,
        );
        assert!(derived.truncated);
        assert!(
            git.calls.lock().unwrap().is_empty(),
            "no git call is made with a non-id anchor"
        );
    }
}
