//! `check-release-public`: the exported (public) tree holds no work notes or
//! internal names. It scans exactly the bytes the release export would ship:
//! one pinned commit minus `release-private/` and minus the left-out paths
//! of `release-private/release.json` (the same rule as
//! `tools/release/export_release.py`, which stays the single writer of the
//! export). With a resolvable HEAD the check reads only that commit,
//! including its configs.
//!
//! When Git cannot resolve HEAD, even if `.git` exists, the
//! same sweep reads the working tree as it stands, `.git` and `target`
//! aside like `check-acceptance`; only the history-derived goal names
//! need git, and they fall back to the built-in list under a named SKIP.
//!
//! Markers are the classes of the finding: notes addressed to a reviewer or
//! the repository owner, changelog comparisons ("before this change"), and goal
//! branch names (`goal-*`, product words aside). Secret shapes, private paths
//! and hosts stay with `tools/release/leak_scan.py`, which CI already runs.
//! Findings name the file, line and marker only, never the matched bytes.
//!
//! One pattern per sweep kind runs beside them: k1 approval notes, k2
//! rulings and rework rounds, k3 goal ids, k4 `ACCEPTANCE:` ids, k5 work
//! ids, k6 work dates, k7 note names, k8 work ids in test paths and
//! function names. Kind patterns read comments and prose only (k8 also
//! reads paths and code); golden files, licence texts and machine-read
//! records are skipped here. Callers may pass `--warn-only` to report
//! findings without failing the build. Invalid exceptions always fail.
//!
//! Each exception names a file, marker, exact line text, occurrence count
//! and reason. A null text denotes the path itself for k8. The list is
//! scanned too, so use JSON Unicode escapes for literal scanner examples.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PRIVATE_DIR: &str = "release-private";
const PRIVATE_FILE: &str = "release-private/release.json";
const ALLOWLIST_FILE: &str = "xtask/release-public-allowlist.json";
const MAX_FILES: usize = 100_000;

/// Case-insensitive substring markers: (label, needle).
const MARKERS: &[(&str, &str)] = &[
    ("reviewer-note", "for the reviewer:"),
    ("before-change-note", "compared to before this change"),
    ("owner-note", "for the owner of the repository"),
    ("reviewer-note-zh", "給審查者："),
    ("before-change-note-zh", "此次變更前相比"),
    ("owner-note-zh", "儲存庫擁有者只需做一次"),
];

/// `goal-*` words that are product vocabulary, not goal branch names:
/// the dispatch `--goal-id` flag, and agent-goal reminders and overrides.
const GOAL_PRODUCT_WORDS: &[&str] = &["id", "override", "reminder"];

/// Kind labels, one per sweep kind.
const KIND_LABELS: &[&str] = &["k1", "k2", "k3", "k4", "k5", "k6", "k7", "k8"];

/// Our break and fault id prefixes (k5), plus the head-only stems the
/// sweep rewrites through headers and parens.
const K5_PREFIXES: &[&str] = &[
    "BREAK-",
    "BRK-",
    "REDFULL-",
    "SR-WF-",
    "SR-RP-",
    "QUOTAHOLD-",
    "D-BATCH-",
    "INT-PI-",
    "INT-F-",
    "HOST-SVC-",
    "WINFIX-",
    "PROD-HARNESS",
    "PILOT-P",
    "OPT-O",
    "F-CLI-",
    "F-REVIEW-",
    "GROK2-",
    "ACP-G",
    "RT-LIST-",
    "COMPETITOR-",
    "LNX-",
    "WF-REVIEW",
    "WF-INT",
    "WF-LOOPGUARD",
    "REDFULL",
    "P18-",
    "N08-",
    "N05-",
    "E6-CD",
    "WRT-",
    "WIN-RUNNER-",
    "REALACP",
    "ROOTSTORE",
    "SETUPONE",
    "MCPHOOK",
    "GOESON",
    "FIRSTDAY",
];

/// Words beside a bare `round N` that mark the product's own review,
/// retry and scan rounds (k2): the line is not our rework then.
const K2_COMPANIONS: &[&str] = &[
    "rework",
    "verdict",
    "takeover",
    "take-over",
    "scan",
    "refusal",
    "refusals",
    "blocks_after",
    "judges everything",
    "human's",
];

/// Files whose round words are the product's review rounds (k2):
/// basenames, so a task module that merely mentions a lifecycle hides.
const K2_REVIEW_FILES: &[&str] = &[
    "rework_round",
    "loop_sync",
    "lifecycle.rs",
    "review_loop",
    "rework_ladder",
    "converge.rs",
];

/// Whole-file prose: every line outside fenced code is comment-like.
const PROSE_EXT: &[&str] = &["md", "txt", "rst", "json"];

/// Extensions with line-comment markers; anything else reads whole.
const COMMENT_EXT: &[&str] = &[
    "rs", "js", "ts", "py", "sh", "toml", "yml", "yaml", "ini", "cfg", "html", "css",
];

/// Detect-only in the sweep (program output, licence words); the kind
/// check skips them too, except the crate map, whose job prose is swept.
const SKIP_KIND_DIRS: &[&str] = &["golden", "goldens", "license-texts"];
const SKIP_KIND_FILES: &[&str] = &["knowledge.json", "windows-parity-allow.txt"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn usage() -> i32 {
    eprintln!(
        "check_release_public_usage: Usage: check-release-public [--root DIR] [--warn-only] / 用法：check-release-public [--root 目錄] [--warn-only]"
    );
    2
}

fn excluded(name: &str, paths: &[String]) -> bool {
    name == PRIVATE_DIR
        || name.starts_with(&format!("{PRIVATE_DIR}/"))
        || paths
            .iter()
            .any(|p| name == p || name.starts_with(&format!("{p}/")))
}

/// One committed blob by pinned revision, or none when the path is
/// absent there. The working tree is never read: an uncommitted edit
/// must neither silence nor invent a finding on the commit.
fn head_blob(root: &Path, rev: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
    let spec = format!("{rev}:{path}");
    if git(root, &["cat-file", "-e", &spec], None).is_err() {
        return Ok(None);
    }
    git(root, &["show", &spec], None).map(Some)
}

/// Left-out paths of the maintainer-only data file, read from the
/// pinned commit like every scanned blob. Absent on the public tree
/// (and before the file exists): no maintainer-only left-outs then.
fn load_excludes(root: &Path, rev: &str) -> Result<Vec<String>, String> {
    let bytes = match head_blob(root, rev, PRIVATE_FILE)? {
        Some(bytes) => bytes,
        None => return Ok(Vec::new()),
    };
    parse_excludes(&root.join(PRIVATE_FILE), &bytes)
}

fn parse_excludes(path: &Path, bytes: &[u8]) -> Result<Vec<String>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let entries = value
        .get("exclude")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("{} lacks an exclude array", path.display()))?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry_path = entry
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{} entry lacks a string path", path.display()))?;
        let reason = entry
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if reason.trim().is_empty() {
            return Err(format!(
                "{} entry for {entry_path} lacks a reason",
                path.display()
            ));
        }
        out.push(entry_path.to_owned());
    }
    Ok(out)
}

struct AllowEntry {
    path: String,
    marker: String,
    text: Option<String>,
    remaining: u64,
}

/// Load fresh counts for each sweep, from the same commit as the blobs.
fn load_allowlist(root: &Path, rev: &str) -> Result<Vec<AllowEntry>, String> {
    let bytes = match head_blob(root, rev, ALLOWLIST_FILE)? {
        Some(bytes) => bytes,
        None => return Ok(Vec::new()),
    };
    parse_allowlist(&root.join(ALLOWLIST_FILE), &bytes)
}

fn parse_allowlist(path: &Path, bytes: &[u8]) -> Result<Vec<AllowEntry>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let items = value
        .as_array()
        .ok_or_else(|| format!("{} must hold a JSON array", path.display()))?;
    if items.len() > MAX_FILES {
        return Err(format!("{} has too many exceptions", path.display()));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let entry_path = item
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{} entry lacks a string path", path.display()))?;
        let marker = item
            .get("marker")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{} entry lacks a string marker", path.display()))?;
        if marker != "goalname"
            && !MARKERS.iter().any(|(label, _)| *label == marker)
            && !KIND_LABELS.contains(&marker)
        {
            return Err(format!(
                "{} entry for {entry_path} names an unknown marker {marker}",
                path.display()
            ));
        }
        let count = item
            .get("count")
            .and_then(|v| v.as_u64())
            .filter(|&n| n > 0)
            .ok_or_else(|| {
                format!(
                    "{} entry for {entry_path} needs a positive count",
                    path.display()
                )
            })?;
        let text = match item.get("text") {
            Some(serde_json::Value::Null) if marker == "k8" && count == 1 => None,
            Some(serde_json::Value::String(s)) if !s.is_empty() && !s.contains('\n') => {
                Some(s.as_str())
            }
            _ => {
                return Err(format!(
                    "{} entry for {entry_path} needs exact text",
                    path.display()
                ));
            }
        };
        if item.get("line").is_some() || !seen.insert((entry_path, marker, text)) {
            return Err(format!(
                "{} duplicate or line-number exception for {entry_path} marker {marker}",
                path.display()
            ));
        }
        let reason = item
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if reason.trim().is_empty() {
            return Err(format!(
                "{} entry for {entry_path} marker {marker} lacks a reason",
                path.display()
            ));
        }
        entries.push(AllowEntry {
            path: entry_path.to_owned(),
            marker: marker.to_owned(),
            text: text.map(str::to_owned),
            remaining: count,
        });
    }
    Ok(entries)
}

fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(root);
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(if args.first() == Some(&"rev-parse") {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|error| format!("cannot run git {}: {error}", args.join(" ")))?;
    // Feed stdin from its own thread: with a whole tree of blobs both pipes
    // exceed their buffers, so writing first and reading after would wedge.
    let output = std::thread::scope(|scope| {
        if let (Some(input), Some(mut fed)) = (input, child.stdin.take()) {
            scope.spawn(move || {
                use std::io::Write as _;
                let _ = fed.write_all(input);
            });
        }
        child.wait_with_output()
    })
    .map_err(|error| format!("cannot run git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        if let Some(line) = detail.lines().find(|line| !line.is_empty()) {
            return Err(line.chars().take(1024).collect());
        }
        return Err(format!("git {} failed", args.join(" ")));
    }
    Ok(output.stdout)
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Lowercase ASCII copy for case-insensitive matching; non-ASCII bytes
/// (the Chinese markers) pass through unchanged.
fn fold(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|b| b.to_ascii_lowercase()).collect()
}

/// Labels hit by one line: substring markers, plus `goal-<word>` for words
/// outside the product vocabulary.
fn line_markers(line: &[u8]) -> Vec<&'static str> {
    let mut out = Vec::new();
    let folded = fold(line);
    for (label, needle) in MARKERS {
        if folded.len() >= needle.len()
            && folded.windows(needle.len()).any(|w| w == needle.as_bytes())
        {
            out.push(*label);
        }
    }
    if has_goal_name(&folded) {
        out.push("goalname");
    }
    out
}

fn has_goal_name(folded: &[u8]) -> bool {
    let mut i = 0;
    while i + 5 < folded.len() {
        if folded[i..].starts_with(b"goal-")
            && (i == 0 || !is_ident(folded[i - 1]))
            && folded[i + 5].is_ascii_alphanumeric()
        {
            let mut end = i + 5;
            while end < folded.len() && (folded[end].is_ascii_alphanumeric()) {
                end += 1;
            }
            let word = &folded[i + 5..end];
            if !GOAL_PRODUCT_WORDS.iter().any(|w| word == w.as_bytes()) {
                return true;
            }
            i = end;
            continue;
        }
        i += 1;
    }
    false
}

// ------------------------------------------------- kind scanning

fn trim_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b' ' || first == b'\t' || first == b'\r' {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn has_sub(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Case-insensitive needle with word boundaries on both sides.
fn has_word_ci(folded: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || folded.len() < needle.len() {
        return false;
    }
    for (i, w) in folded.windows(needle.len()).enumerate() {
        if w == needle
            && (i == 0 || !is_ident(folded[i - 1]))
            && folded.get(i + needle.len()).is_none_or(|&b| !is_ident(b))
        {
            return true;
        }
    }
    false
}

fn ext_of(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or("")
}

/// Comment or prose lines only, mirroring the sweep's reader: whole-file
/// prose outside fences, docstrings, line comments. A lone star needs its
/// space, so `*ptr` deref code never counts as a comment continuation.
fn is_comment_line(line: &[u8], ext: &str) -> bool {
    let stripped = trim_start(line);
    match ext {
        "rs" | "js" | "ts" => {
            stripped.starts_with(b"//")
                || stripped.starts_with(b"/*")
                || stripped.starts_with(b"* ")
                || stripped.starts_with(b"*\t")
                || stripped.starts_with(b"*/")
        }
        "py" | "sh" | "toml" | "yml" | "yaml" => stripped.starts_with(b"#"),
        "ini" | "cfg" => stripped.starts_with(b"#") || stripped.starts_with(b";"),
        "html" => stripped.starts_with(b"<!--"),
        "css" => {
            stripped.starts_with(b"/*")
                || stripped.starts_with(b"* ")
                || stripped.starts_with(b"*\t")
                || stripped.starts_with(b"*/")
        }
        _ => false,
    }
}

fn skip_kinds(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".rs") {
        return lower.split('/').any(|p| p == "license-texts");
    }
    if lower.split('/').any(|p| SKIP_KIND_DIRS.contains(&p)) {
        return true;
    }
    let base = lower.rsplit('/').next().unwrap_or("");
    if base.contains("golden") || SKIP_KIND_FILES.contains(&base) {
        return true;
    }
    base == "notice"
        || base == "license"
        || base == "licence"
        || base == "copyright"
        || [
            "notice.",
            "license.",
            "licence.",
            "copyright.",
            "license-",
            "licence-",
        ]
        .iter()
        .any(|prefix| base.starts_with(prefix))
}

/// Fence state for one file: `.md` code fences, `.py` docstrings, and
/// doctest fences (exactly three backticks at the doc-comment start).
struct KindState {
    in_fence: bool,
    in_docstring: bool,
}

impl KindState {
    fn new() -> KindState {
        KindState {
            in_fence: false,
            in_docstring: false,
        }
    }

    /// Whether kind patterns read this line; updates fence state first.
    fn kinds_read(&mut self, line: &[u8], ext: &str) -> bool {
        if ext == "md" {
            let stripped = trim_start(line);
            if stripped.starts_with(b"```") || stripped.starts_with(b"~~~") {
                self.in_fence = !self.in_fence;
            }
        } else if ext == "rs" || ext == "js" || ext == "ts" {
            let stripped = trim_start(line);
            if stripped.starts_with(b"//!") || stripped.starts_with(b"///") {
                let content = trim_start(&stripped[3..]);
                if content.starts_with(b"```") && content.get(3).is_none_or(|&b| b != b'`') {
                    self.in_fence = !self.in_fence;
                }
            }
        } else if ext == "py" {
            let mut count = 0;
            let mut rest = line;
            while rest.len() >= 3 {
                match rest.windows(3).position(|w| w == b"\"\"\"") {
                    Some(at) => {
                        count += 1;
                        rest = &rest[at + 3..];
                    }
                    None => break,
                }
            }
            if count % 2 == 1 {
                self.in_docstring = !self.in_docstring;
            }
            if trim_start(line).starts_with(b"\"\"\"") || trim_start(line).starts_with(b"'''") {
                return true;
            }
        }
        if self.in_fence {
            return false;
        }
        if self.in_docstring {
            return true;
        }
        // Whole-file prose, plus any extension the sweep has no comment
        // markers for: the sweep reads those lines too.
        if PROSE_EXT.contains(&ext) || !COMMENT_EXT.contains(&ext) {
            return true;
        }
        is_comment_line(line, ext)
    }
}

fn has_k1(folded: &[u8]) -> bool {
    has_sub(folded, b"owner-approved")
        || has_sub(folded, b"owner's download approval")
        || has_sub(folded, b"maintainer download check")
}

fn scan_digits(line: &[u8], mut i: usize) -> usize {
    while i < line.len() && line[i].is_ascii_digit() {
        i += 1;
    }
    i
}

/// A caps stem (`[A-Z0-9]*[A-Z][A-Z0-9]*(?:-[A-Z0-9]+)*`) ending at `end`.
fn caps_stem(line: &[u8], end: usize) -> bool {
    let mut i = end;
    let mut seen_upper = false;
    let mut len = 0;
    while i > 0 {
        let byte = line[i - 1];
        if byte.is_ascii_uppercase() {
            seen_upper = true;
        } else if !byte.is_ascii_digit() && byte != b'-' {
            break;
        }
        i -= 1;
        len += 1;
    }
    seen_upper && len > 0 && (i == 0 || !is_ident(line[i - 1]))
}

fn has_k2(line: &[u8], folded: &[u8], path: &str) -> bool {
    // No bare `ruling:` needle: standing rules (`Language ruling:`)
    // stay, like the sweep keeps them.
    if has_word_ci(folded, b"main's ruling")
        || has_word_ci(folded, b"main decided")
        || has_sub(folded, b"the ruling")
    {
        return true;
    }
    // `R\d+ ruling`, `round-\d+ ruling`, `OBSCURA r\d+`, `MAIN \d\d:\d\d`.
    let mut i = 0;
    while i < line.len() {
        if line[i] == b'R' && (i == 0 || !is_ident(line[i - 1])) {
            let end = scan_digits(line, i + 1);
            if end > i + 1 && line[end..].starts_with(b" ruling") {
                return true;
            }
        }
        if line[i..].starts_with(b" ruling ") && caps_stem(line, i) {
            let end = scan_digits(line, i + 8);
            if end > i + 8 && line.get(end) == Some(&b':') {
                return true;
            }
        }
        if line[i..].starts_with(b"round-") {
            let end = scan_digits(line, i + 6);
            if end > i + 6 && line[end..].starts_with(b" ruling") {
                return true;
            }
        }
        if line[i..].starts_with(b"OBSCURA r") {
            let end = scan_digits(line, i + 9);
            if end > i + 9 {
                return true;
            }
        }
        if line[i..].starts_with(b"MAIN ")
            && line.len() >= i + 10
            && line[i + 5].is_ascii_digit()
            && line[i + 6].is_ascii_digit()
            && line[i + 7] == b':'
            && line[i + 8].is_ascii_digit()
            && line[i + 9].is_ascii_digit()
        {
            return true;
        }
        // Lowercase round ids r10-r19, but never a bare r1-r9.
        if line[i] == b'r' && (i == 0 || !is_ident(line[i - 1])) {
            let end = scan_digits(line, i + 1);
            if end == i + 3
                && line[i + 1] == b'1'
                && line[end..].first().is_none_or(|&b| !is_ident(b))
            {
                return true;
            }
        }
        i += 1;
    }
    // `GOAL R\d` and `GOAL-R\d` heads.
    let mut i = 0;
    while i < line.len() {
        if (line[i] == b'R' || line[i] == b'r') && i > 0 {
            let end = scan_digits(line, i + 1);
            if end > i + 1
                && line[end..].first().is_none_or(|&b| !is_ident(b))
                && ((line[i - 1] == b' ' && caps_stem(line, i - 1))
                    || (line[i - 1] == b'-' && caps_stem(line, i - 1)))
            {
                return true;
            }
        }
        i += 1;
    }
    let has_lower_round = line.len() >= 8
        && line
            .windows(8)
            .enumerate()
            .any(|(i, w)| w.starts_with(b" round ") && line[i + 7].is_ascii_digit());
    if !has_lower_round {
        let mut i = 0;
        while i + 6 < line.len() {
            if line[i..].starts_with(b"Round ")
                && (i == 0 || !is_ident(line[i - 1]))
                && line[i + 6].is_ascii_digit()
            {
                return true;
            }
            i += 1;
        }
    }
    // `round-\d+`, except before review-family words (product).
    let mut i = 0;
    while i + 7 < line.len() {
        if (line[i] == b' ' || line[i] == b'(')
            && line[i + 1..].starts_with(b"round-")
            && line[i + 7].is_ascii_digit()
        {
            let mut end = scan_digits(line, i + 7);
            if line[end..].starts_with(b"+") {
                end += 1;
            }
            let rest = &line[end..];
            let product = rest
                .strip_prefix(b" ")
                .and_then(|tail| {
                    ["review", "takeover", "rework", "vote", "verdict", "request"]
                        .iter()
                        .find(|word| {
                            tail.starts_with(word.as_bytes())
                                && tail[word.len()..].first().is_none_or(|&b| !is_ident(b))
                        })
                })
                .is_some();
            if !product {
                return true;
            }
        }
        i += 1;
    }
    // Bare `round N`: ours, unless the line or file says product.
    let mut bare = false;
    let mut i = 0;
    while i + 7 < line.len() {
        if line[i..].starts_with(b" round ") && line[i + 7].is_ascii_digit() {
            // `rework round N` states the product's own round.
            if line[..i].ends_with(b"rework") || line[..i].ends_with(b"rework,") {
                i += 1;
                continue;
            }
            // `round N of M` counts rounds, not rework.
            let end = scan_digits(line, i + 7);
            let of_total = line[end..].starts_with(b" of ")
                && line.get(end + 4).is_some_and(|&b| b.is_ascii_digit());
            if !of_total {
                bare = true;
                break;
            }
        }
        i += 1;
    }
    if !bare {
        return false;
    }
    if K2_REVIEW_FILES.iter().any(|part| path.contains(part)) {
        return false;
    }
    // The product's round companions, with the sweep's own case rules:
    // `FAIL round` is caps-only, cycle/task/decided/reviewed/stored are
    // case-insensitive, the rest match lowercase as written.
    if has_sub(line, b"FAIL round ") {
        return false;
    }
    for prefix in [
        "cycle round ",
        "task round ",
        "decided round ",
        "reviewed round ",
        "stored round ",
    ] {
        if has_sub(folded, prefix.as_bytes()) {
            return false;
        }
    }
    if has_sub(folded, b"cycle ") {
        // `cycle N round M` is the product's rework counter.
        let mut i = 0;
        while i + 6 < folded.len() {
            if folded[i..].starts_with(b"cycle ") {
                let end = scan_digits(folded, i + 6);
                if end > i + 6 && folded[end..].starts_with(b" round ") {
                    return false;
                }
            }
            i += 1;
        }
    }
    if has_sub(line, b"human's round ") {
        return false;
    }
    if K2_COMPANIONS
        .iter()
        .any(|word| has_sub(line, word.as_bytes()))
    {
        return false;
    }
    if has_sub(line, b" round/base") {
        return false;
    }
    for needle in [b"base ".as_slice(), b"prospective ".as_slice()] {
        let mut i = 0;
        while i + needle.len() < line.len() {
            if line[i..].starts_with(needle) && line[i + needle.len()].is_ascii_digit() {
                return false;
            }
            i += 1;
        }
    }
    true
}

fn has_k3(line: &[u8], folded: &[u8]) -> bool {
    if has_goal_name(folded) {
        return true;
    }
    let mut i = 0;
    while i + 11 < line.len() {
        if line[i..].starts_with(b"(goal task ") {
            let end = scan_digits(line, i + 11);
            if end > i + 11 && line[end..].starts_with(b")") {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// An `ACCEPTANCE:` head token carrying an id: a capital with a digit or
/// hyphen. A bare topic word never counts, not even twice.
fn has_k4(line: &[u8]) -> bool {
    let mut i = 0;
    while i + 10 < line.len() {
        if line[i..].starts_with(b"ACCEPTANCE") {
            let mut j = i + 10;
            while j < line.len() && (line[j] == b' ' || line[j] == b'\t') {
                j += 1;
            }
            if line[j..].starts_with(b"(") {
                return true;
            }
            if line[j..].starts_with(b":") {
                j += 1;
                while j < line.len() && (line[j] == b' ' || line[j] == b'\t') {
                    j += 1;
                }
                let start = j;
                while j < line.len()
                    && (line[j].is_ascii_alphanumeric() || b"._/-".contains(&line[j]))
                {
                    j += 1;
                }
                let token = &line[start..j];
                if !token.is_empty()
                    && token.iter().any(|b| b.is_ascii_uppercase())
                    && token.iter().any(|b| b.is_ascii_digit() || *b == b'-')
                {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn blank_sub(line: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut i = 0;
    while i + needle.len() <= line.len() {
        if line[i..].starts_with(needle) {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(line[i]);
            i += 1;
        }
    }
    out.extend_from_slice(&line[i.min(line.len())..]);
    out
}

/// Blank the crate map's id keys and record names for k5: they are data,
/// while the surrounding job prose is still checked.
fn k5_probe(line: &[u8], path: &str) -> Vec<u8> {
    // The frozen ownership-table range cites shipped data, not our work.
    let mut probe = blank_sub(line, "(B1a–B1d)".as_bytes(), b"()");
    probe = blank_sub(&probe, b"(B1a-B1d)", b"()");
    // Fixture name references and the architecture record table.
    probe = blank_sub(&probe, b"COMPETITOR-...", b"C");
    {
        let mut out = Vec::with_capacity(probe.len());
        let mut i = 0;
        while i < probe.len() {
            if probe[i..].starts_with(b"D-BATCH-") {
                let mut j = i + 8;
                while j < probe.len() && probe[j].is_ascii_uppercase() {
                    j += 1;
                }
                if j > i + 8 && probe[j..].starts_with(b" |") {
                    out.extend_from_slice(b"D");
                    i = j;
                    continue;
                }
            }
            out.push(probe[i]);
            i += 1;
        }
        probe = out;
    }
    if path.ends_with("architecture/crate-map.json") {
        // `"id": "..."` values are record keys.
        let mut out = Vec::with_capacity(probe.len());
        let mut i = 0;
        while i < probe.len() {
            if probe[i..].starts_with(b"\"id\"") {
                let mut j = i + 4;
                while j < probe.len() && (probe[j] == b' ' || probe[j] == b'\t') {
                    j += 1;
                }
                if probe[j..].starts_with(b":") {
                    j += 1;
                    while j < probe.len() && (probe[j] == b' ' || probe[j] == b'\t') {
                        j += 1;
                    }
                    if probe[j..].starts_with(b"\"") {
                        j += 1;
                        while j < probe.len() && probe[j] != b'"' {
                            j += 1;
                        }
                        if j < probe.len() {
                            out.extend_from_slice(b"\"id\":\"\"");
                            i = j + 1;
                            continue;
                        }
                    }
                }
            }
            // `D-BATCH-PLAN` and friends name records being defined.
            if probe[i..].starts_with(b"D-BATCH-") {
                let mut j = i + 8;
                while j < probe.len()
                    && (probe[j].is_ascii_uppercase() || probe[j].is_ascii_digit())
                {
                    j += 1;
                }
                if j > i + 8 {
                    out.extend_from_slice(b"D");
                    i = j;
                    continue;
                }
            }
            out.push(probe[i]);
            i += 1;
        }
        probe = out;
    }
    probe
}

/// A break/fault id prefix fires only where the sweep's head and
/// paren rules rewrite it: a head id with a `:` or ` (` follower, a
/// `, per <id>` cite, or an id(-tag) inside parens. Anywhere else it
/// is product vocabulary or a hand decision, never a rule.
fn prefix_fires(line: &[u8], i: usize, prefix_len: usize) -> bool {
    let mut end = i + prefix_len;
    while end < line.len()
        && (line[end].is_ascii_uppercase()
            || line[end].is_ascii_digit()
            || matches!(line[end], b'_' | b'.' | b'-'))
    {
        end += 1;
    }
    let head = !line[..i].iter().any(|b| b.is_ascii_alphanumeric());
    if head && (line[end..].starts_with(b":") || line[end..].starts_with(b" (")) {
        return true;
    }
    if line[..i].ends_with(b", per ") {
        return true;
    }
    let mut depth: u32 = 0;
    for b in &line[..i] {
        if *b == b'(' {
            depth += 1;
        } else if *b == b')' {
            depth = depth.saturating_sub(1);
        }
    }
    if depth == 0 {
        return false;
    }
    if line[end..].starts_with(b":") || line[end..].starts_with(b";") {
        return true;
    }
    let mut j = end;
    while j < line.len() && matches!(line[j], b',' | b' ' | b'/') {
        j += 1;
    }
    line.get(j) == Some(&b')')
}

fn has_k5(line: &[u8], path: &str) -> bool {
    let probe = k5_probe(line, path);
    let line = probe.as_slice();
    if has_sub(line, b"REVIEW-") {
        let mut i = 0;
        while i + 7 < line.len() {
            if line[i..].starts_with(b"REVIEW-")
                && (line[i + 7].is_ascii_uppercase() || line[i + 7].is_ascii_digit())
            {
                return true;
            }
            i += 1;
        }
    }
    let mut i = 0;
    while i < line.len() {
        // `(W29)`, `(P1`, `,P1)` shapes.
        if line[i] == b'('
            && line
                .get(i + 1)
                .is_some_and(|&b| b == b'W' || b == b'B' || b == b'P')
            && line.get(i + 2).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        if (line[i] == b'(' || line[i] == b',')
            && line.get(i + 1).is_some_and(|&b| b == b'P' || b == b'F')
            && line.get(i + 2).is_some_and(|&b| b.is_ascii_digit())
        {
            let end = scan_digits(line, i + 2);
            if line[end..].starts_with(b")") {
                return true;
            }
        }
        // `W1-2` hyphenated codes with a word boundary.
        if (line[i] == b'W' || line[i] == b'B' || line[i] == b'P')
            && (i == 0 || !is_ident(line[i - 1]))
        {
            let end = scan_digits(line, i + 1);
            if end > i + 1 && line[end..].starts_with(b"-") {
                let end2 = scan_digits(line, end + 1);
                if end2 > end + 1 {
                    return true;
                }
            }
        }
        // `P1:` severities outside backticks, `B2:`/`R35:` batch heads.
        if (line[i] == b'P' || line[i] == b'F')
            && (i == 0 || !is_ident(line[i - 1]))
            && (i == 0 || line[i - 1] != b'`')
        {
            let end = scan_digits(line, i + 1);
            if end > i + 1 && line[end..].starts_with(b":") {
                return true;
            }
        }
        if matches!(line[i], b'B' | b'R' | b'W') && (i == 0 || !is_ident(line[i - 1])) {
            let end = scan_digits(line, i + 1);
            if end > i + 1 && line[end..].starts_with(b":") {
                return true;
            }
        }
        // `R10 P1-1` round plus severity.
        if line[i] == b'R' && (i == 0 || !is_ident(line[i - 1])) {
            let end = scan_digits(line, i + 1);
            if end > i + 1
                && line[end..].starts_with(b" ")
                && line.get(end + 1).is_some_and(|&b| b == b'P' || b == b'F')
                && line.get(end + 2).is_some_and(|&b| b.is_ascii_digit())
            {
                return true;
            }
        }
        // `finding 2`, `findings W29`.
        if line[i..].starts_with(b"finding ")
            && (i == 0 || !is_ident(line[i - 1]))
            && line.get(i + 8).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        if (line[i..].starts_with(b"finding ") || line[i..].starts_with(b"findings "))
            && (i == 0 || !is_ident(line[i - 1]))
        {
            let rest = if line[i + 7] == b's' {
                &line[i + 9..]
            } else {
                &line[i + 8..]
            };
            if rest.starts_with(b"W") && rest.get(1).is_some_and(|&b| b.is_ascii_digit()) {
                return true;
            }
        }
        // `(round 3)`, `(F11)`, `(R2)`, `(r2:` shapes.
        if line[i..].starts_with(b"(round ") {
            let end = scan_digits(line, i + 7);
            if end > i + 7 && line[end..].starts_with(b")") {
                return true;
            }
        }
        if line[i..].starts_with(b"(F") {
            let end = scan_digits(line, i + 2);
            if end > i + 2 && line[end..].starts_with(b")") {
                return true;
            }
        }
        // `(R2)`, `(R2X)`, `(R2:` round tags.
        if line[i] == b'('
            && line.get(i + 1).is_some_and(|&b| b == b'R' || b == b'r')
            && line.get(i + 2).is_some_and(|&b| b.is_ascii_digit())
        {
            let end = scan_digits(line, i + 2);
            if line[end..].starts_with(b";") || line[end..].starts_with(b":") {
                return true;
            }
            let mut end = end;
            while end < line.len() && (line[end].is_ascii_uppercase() || line[end].is_ascii_digit())
            {
                end += 1;
            }
            if line[end..].starts_with(b")") {
                return true;
            }
        }
        i += 1;
    }
    // Break and fault id prefixes fire only where the sweep's
    // head and paren rules rewrite them (see `prefix_fires`).
    let mut i = 0;
    while i < line.len() {
        for prefix in K5_PREFIXES {
            if line[i..].starts_with(prefix.as_bytes())
                && (i == 0 || !is_ident(line[i - 1]))
                && prefix_fires(line, i, prefix.len())
            {
                return true;
            }
        }
        // Review citations the sweep drops without a detector of its own.
        if line[i..].starts_with(b"map-review-r")
            && line.get(i + 12).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        if line[i..].starts_with(b"leader r")
            && (i == 0 || !is_ident(line[i - 1]))
            && line.get(i + 8).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        // `CI-12` work packages.
        if line[i..].starts_with(b"CI-")
            && (i == 0 || !is_ident(line[i - 1]))
            && line.get(i + 3).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        i += 1;
    }
    false
}

fn is_date(word: &[u8]) -> bool {
    word.len() == 10
        && word[0].is_ascii_digit()
        && word[1].is_ascii_digit()
        && word[2].is_ascii_digit()
        && word[3].is_ascii_digit()
        && word[4] == b'-'
        && word[5].is_ascii_digit()
        && word[6].is_ascii_digit()
        && word[7] == b'-'
        && word[8].is_ascii_digit()
        && word[9].is_ascii_digit()
}

fn has_k6(line: &[u8]) -> bool {
    let mut i = 0;
    while i + 5 < line.len() {
        if (line[i..].starts_with(b"Seen ") || line[i..].starts_with(b"seen "))
            && line.len() >= i + 15
            && is_date(&line[i + 5..i + 15])
        {
            return true;
        }
        // `(12-14)` month-day spans.
        if line[i] == b'(' {
            let mut j = i + 1;
            while j < line.len() && line[j].is_ascii_digit() {
                j += 1;
            }
            let first = j - (i + 1);
            if (first == 1 || first == 2) && line[j..].starts_with(b"-") {
                j += 1;
                let start = j;
                while j < line.len() && line[j].is_ascii_digit() {
                    j += 1;
                }
                if (j - start == 1 || j - start == 2) && line[j..].starts_with(b")") {
                    return true;
                }
            }
        }
        // A caps id holding a full date (a letter is required).
        if line[i].is_ascii_digit() && line.len() >= i + 10 && is_date(&line[i..i + 10]) {
            let mut j = i;
            let mut seen_upper = false;
            while j > 0 {
                let byte = line[j - 1];
                if byte.is_ascii_uppercase() {
                    seen_upper = true;
                    j -= 1;
                } else if byte.is_ascii_alphanumeric() || byte == b'-' {
                    j -= 1;
                } else {
                    break;
                }
            }
            if seen_upper && j < i {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_k7(line: &[u8]) -> bool {
    // `our reviewer` covers `our reviewers` and sentence-initial forms.
    if has_sub(line, b"Our reviewer")
        || has_sub(line, b"our reviewer")
        || has_sub(line, b"main decided")
        || has_sub(line, b"MAIN-CHANGES")
        || has_sub(line, b"REDLIST-CATALOGUE")
    {
        return true;
    }
    let mut i = 0;
    while i < line.len() {
        // `REPORT-X.md`, `TASK-X.md` note names.
        if (line[i..].starts_with(b"REPORT-") || line[i..].starts_with(b"TASK-"))
            && (i == 0 || !is_ident(line[i - 1]))
        {
            let mut j = i + (if line[i] == b'R' { 7 } else { 5 });
            while j < line.len()
                && (line[j].is_ascii_uppercase() || line[j].is_ascii_digit() || line[j] == b'-')
            {
                j += 1;
            }
            if line[j..].starts_with(b".md") {
                return true;
            }
        }
        // Untracked slice specs and interface notes: `S15-interface.md`,
        // `S03 spec-sessions.md`, `S10 spec-release section 5`.
        if line[i] == b'S' && (i == 0 || !is_ident(line[i - 1])) {
            let mut j = scan_digits(line, i + 1);
            if j > i + 1 {
                if line[j..].first().is_some_and(|&b| b.is_ascii_lowercase()) {
                    j += 1;
                    j = scan_digits(line, j);
                }
                if line[j..].starts_with(b"-interface") || line[j..].starts_with(b" spec-") {
                    return true;
                }
                // Bare slice lines (`; S16c:205`) and items (`(S16-5)`).
                if line[j..].starts_with(b":")
                    && line.get(j + 1).is_some_and(|&b| b.is_ascii_digit())
                {
                    return true;
                }
                if line[j..].starts_with(b"-")
                    && line.get(j + 1).is_some_and(|&b| b.is_ascii_digit())
                    && i > 0
                    && line[i - 1] == b'('
                {
                    return true;
                }
            }
        }
        // `errata/E2-4.md`, `errata/E6-CD1-24.md`.
        if line[i..].starts_with(b"errata/E") && (i == 0 || !is_ident(line[i - 1])) {
            let mut j = scan_digits(line, i + 8);
            if j > i + 8 {
                let mut groups = 0;
                while line[j..].starts_with(b"-") {
                    let mut k = j + 1;
                    while k < line.len()
                        && (line[k].is_ascii_uppercase() || line[k].is_ascii_digit())
                    {
                        k += 1;
                    }
                    if k == j + 1 {
                        break;
                    }
                    groups += 1;
                    j = k;
                }
                if groups > 0 && line[j..].starts_with(b".md") {
                    return true;
                }
            }
        }
        // `OQ-1` open questions.
        if line[i..].starts_with(b"OQ-")
            && (i == 0 || !is_ident(line[i - 1]))
            && line.get(i + 3).is_some_and(|&b| b.is_ascii_digit())
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Work-id stems the test rename must see (k8): path parts below the
/// second level, minus keep-stems and hyphenated product stems.
const K8_KEEP_STEMS: &[&str] = &["main", "mod", "it", "tests", "support", "src", "crates"];
const K8_PARTS: &[&str] = &[
    "u", "sr", "wf", "dg", "rf", "ru", "rr", "pm", "pmg", "opt", "lnx", "int", "ts", "ea", "cr",
    "qrl", "rel", "mb", "udb", "winrf", "winacc", "winlift", "wrt", "host_svc", "fix",
];

fn k8_part(part: &str) -> bool {
    if K8_PARTS.contains(&part) {
        return true;
    }
    let bytes = part.as_bytes();
    let mut letters = 0;
    while letters < bytes.len() && bytes[letters].is_ascii_lowercase() {
        letters += 1;
    }
    if letters == 0 || letters > 3 {
        return false;
    }
    let mut digits = 0;
    while letters + digits < bytes.len() && bytes[letters + digits].is_ascii_digit() {
        digits += 1;
    }
    if digits == 0 {
        return false;
    }
    let rest = &bytes[letters + digits..];
    rest.is_empty() || (rest.len() == 1 && rest[0].is_ascii_lowercase())
}

/// Work-id pieces in a test path (the evening rename's list).
fn path_work_ids(name: &str) -> Vec<String> {
    if !is_test_path(name) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let parts: Vec<&str> = name.split('/').collect();
    for stem in parts.iter().skip(2) {
        let stem = stem.strip_suffix(".rs").unwrap_or(stem);
        if K8_KEEP_STEMS.contains(&stem) || stem.contains('-') {
            continue;
        }
        for part in stem.split('_') {
            if (part.len() > 1 || part == "u") && k8_part(part) {
                out.push(part.to_owned());
            }
        }
        {
            let bytes = stem.as_bytes();
            let mut goal_hit = false;
            let mut i = 0;
            while i + 5 < bytes.len() {
                if bytes[i..].starts_with(b"goal-") && bytes[i + 5].is_ascii_lowercase() {
                    goal_hit = true;
                    break;
                }
                i += 1;
            }
            if goal_hit {
                out.push("goal-".to_owned());
            }
        }
        for needle in ["ACCEPTANCE", "REVIEW-", "WF-REVIEW"] {
            if stem.contains(needle) {
                out.push(needle.to_owned());
            }
        }
        // Bare `W29`/`B29` in a stem.
        let bytes = stem.as_bytes();
        let mut i = 0;
        while i + 2 < bytes.len() {
            if (bytes[i] == b'W' || bytes[i] == b'B')
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
            {
                out.push(stem[i..i + 3].to_owned());
            }
            i += 1;
        }
    }
    out.sort();
    out.dedup();
    out
}

fn is_test_path(name: &str) -> bool {
    if !name.ends_with(".rs") {
        return false;
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.first() != Some(&"crates") && parts.first() != Some(&"xtask") {
        return false;
    }
    if parts[..parts.len().saturating_sub(1)].contains(&"tests") {
        return true;
    }
    name.contains("_test.")
        || name.contains("_tests.")
        || name.contains("_test/")
        || name.contains("_tests/")
        || name.contains("/u_")
}

/// One letter plus digits: `r2`, `w29` (rounds stay one or two digits).
fn k8_letter_digits(part: &[u8], letters: &[u8], max_digits: usize) -> bool {
    part.len() >= 2
        && letters.contains(&part[0])
        && part.len() - 1 <= max_digits
        && part[1..].iter().all(|b| b.is_ascii_digit())
}

fn k8_round(part: &[u8]) -> bool {
    part.len() > 5 && part.starts_with(b"round") && part[5..].iter().all(|b| b.is_ascii_digit())
}

/// `fn` names carrying work ids (k8): narrow leading part plus an
/// infix, mirroring the sweep's detector.
fn has_k8_fn(line: &[u8], test_path: bool) -> bool {
    let mut i = 0;
    while i + 3 < line.len() {
        if line[i..].starts_with(b"fn ")
            && (i == 0 || !is_ident(line[i - 1]))
            && is_ident(line[i + 3])
        {
            let mut j = i + 3;
            while j < line.len() && is_ident(line[j]) {
                j += 1;
            }
            let name = &line[i + 3..j];
            let parts: Vec<&[u8]> = name.split(|&b| b == b'_').collect();
            let narrow = |part: &[u8]| {
                if part == b"u" || part == b"goal" || k8_round(part) {
                    return true;
                }
                if test_path {
                    k8_letter_digits(part, b"r", 2) || k8_letter_digits(part, b"wbndfg", 99)
                } else {
                    k8_letter_digits(part, b"r", 2)
                }
            };
            let infix = |part: &[u8]| {
                if k8_round(part) || k8_letter_digits(part, b"r", 2) {
                    return true;
                }
                if test_path {
                    k8_letter_digits(part, b"wb", 99)
                } else {
                    part == b"u"
                }
            };
            if parts.first().is_some_and(|first| narrow(first))
                || parts[1..].iter().any(|part| infix(part))
            {
                return true;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    false
}

/// Kind labels firing on one comment or prose line (k8 function names
/// are checked separately: they live in code, not comments).
fn kind_markers(line: &[u8], folded: &[u8], path: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if has_k1(folded) {
        out.push("k1");
    }
    if has_k2(line, folded, path) {
        out.push("k2");
    }
    if has_k3(line, folded) {
        out.push("k3");
    }
    if has_k4(line) {
        out.push("k4");
    }
    if has_k5(line, path) {
        out.push("k5");
    }
    if has_k6(line) {
        out.push("k6");
    }
    if has_k7(line) {
        out.push("k7");
    }
    out
}

pub(crate) fn pre_release_args() -> Vec<String> {
    vec!["--warn-only".into()]
}

type Goals = std::collections::BTreeSet<String>;

fn names_from_subjects(subjects: &[u8]) -> Goals {
    // Short names from before the repository adopted merge subjects.
    let mut goals: Goals = "RELSMALL XDGDAEMON REDTEAM DOCRUN JOINREADS JOINFIVE SILENTOK DISKFULL NOPIN2 ASKSTEALS LEADFLOW USAGEREAD ROLETEXT NOHUMAN"
        .split_whitespace().map(String::from).collect();
    let product = "ID OVERRIDE REMINDER MODS LAUNCH FILTER STABLE UNSTABLE FRESH ACCEPTANCE NOTE TODO SAFETY WARNING NOTICE LICENSE REVIEW STATUS SETUP LOGIN TASK AGENT RUNNER CLI API MCP CI";
    for subject in String::from_utf8_lossy(subjects).lines() {
        for tail in subject.split("GOAL-").skip(1) {
            let name = tail
                .split(|c: char| {
                    !c.is_ascii_uppercase() && !c.is_ascii_digit() && c != '-' && c != '_'
                })
                .next()
                .unwrap_or_default();
            if !name.is_empty() && !product.split_whitespace().any(|word| word == name) {
                goals.insert(name.to_owned());
            }
        }
    }
    goals
}

fn has_goal_head(line: &[u8], goals: &Goals) -> bool {
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    let head = text.trim_start_matches([' ', '\t', '/', '!', '*', '#']);
    head.split_once(':')
        .is_some_and(|(name, _)| goals.contains(name))
}

pub fn run(args: &[String]) -> i32 {
    run_to(args, &mut std::io::stdout())
}

fn run_to(args: &[String], out: &mut dyn Write) -> i32 {
    let mut root = workspace_root();
    let mut warn_only = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => root = value.into(),
                _ => return usage(),
            }
        } else if arg == "--warn-only" {
            warn_only = true;
        } else {
            return usage();
        }
    }
    // One pinned commit for configs and blobs alike: a concurrent
    // commit cannot split what the check reads.
    let rev = match git(&root, &["rev-parse", "--verify", "HEAD^{commit}"], None)
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
        .and_then(|text| {
            let rev = text.trim();
            if rev.is_empty() {
                Err("git rev-parse returned no commit".to_owned())
            } else {
                Ok(rev.to_owned())
            }
        }) {
        Ok(rev) => rev,
        Err(reason) => {
            let _ = writeln!(out, "check-release-public cannot resolve HEAD: {reason}");
            return run_exported_tree(&root, warn_only, out);
        }
    };
    let Ok(subjects) = git(
        &root,
        &["log", "--format=%s", "--grep=GOAL-", "-100001", &rev, "--"],
        None,
    ) else {
        let _ = writeln!(out, "FAIL check-release-public cannot read goal subjects");
        return 1;
    };
    if subjects.iter().filter(|&&b| b == b'\n').count() > 100_000 {
        let _ = writeln!(out, "FAIL check-release-public too many goal subjects");
        return 1;
    }
    let goals = names_from_subjects(&subjects);
    let excludes = match load_excludes(&root, &rev) {
        Ok(excludes) => excludes,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    let mut allowlist = match load_allowlist(&root, &rev) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    // The committed tree, like the export reads it: stored blobs, no
    // working-tree conversion. Uncommitted edits are not scanned.
    let listing = match git(&root, &["ls-tree", "-rz", &rev], None) {
        Ok(listing) => listing,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    let mut wanted: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for record in listing.split(|b| *b == 0) {
        if record.is_empty() {
            continue;
        }
        if wanted.len() >= MAX_FILES {
            let _ = writeln!(
                out,
                "FAIL check-release-public tree exceeds {MAX_FILES} files"
            );
            return 1;
        }
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            let _ = writeln!(out, "FAIL check-release-public cannot parse ls-tree");
            return 1;
        };
        let (meta, name) = record.split_at(tab);
        let name = &name[1..];
        let mut meta = meta.split(|b| *b == b' ');
        let kind = meta.nth(1);
        let oid = meta.next();
        let (Some(kind), Some(oid)) = (kind, oid) else {
            let _ = writeln!(out, "FAIL check-release-public cannot parse ls-tree");
            return 1;
        };
        if kind != b"blob" {
            let _ = writeln!(
                out,
                "FAIL check-release-public unsupported tree entry (not a file): {}",
                String::from_utf8_lossy(name)
            );
            return 1;
        }
        let name_text = String::from_utf8_lossy(name).into_owned();
        if excluded(&name_text, &excludes) {
            continue;
        }
        wanted.push((name.to_vec(), oid.to_vec()));
    }
    let mut request = Vec::new();
    for (_, oid) in &wanted {
        request.extend_from_slice(oid);
        request.push(b'\n');
    }
    let blobs = match git(&root, &["cat-file", "--batch"], Some(&request)) {
        Ok(blobs) => blobs,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    let mut findings: Vec<String> = Vec::new();
    let mut rest = blobs.as_slice();
    for (raw_name, oid) in &wanted {
        let Some(end) = rest.iter().position(|b| *b == b'\n') else {
            let _ = writeln!(out, "FAIL check-release-public cannot parse cat-file");
            return 1;
        };
        let header = &rest[..end];
        rest = &rest[end + 1..];
        let mut header = header.split(|b| *b == b' ');
        let (Some(actual), Some(kind), Some(size)) = (header.next(), header.next(), header.next())
        else {
            let _ = writeln!(out, "FAIL check-release-public cannot parse cat-file");
            return 1;
        };
        let size: usize = match std::str::from_utf8(size).ok().and_then(|s| s.parse().ok()) {
            Some(size) => size,
            None => {
                let _ = writeln!(out, "FAIL check-release-public cannot parse cat-file");
                return 1;
            }
        };
        if actual != oid.as_slice()
            || kind != b"blob"
            || rest.len() < size + 1
            || rest[size] != b'\n'
        {
            let _ = writeln!(out, "FAIL check-release-public stored bytes do not verify");
            return 1;
        }
        let (data, tail) = rest.split_at(size);
        rest = &tail[1..];
        let name = String::from_utf8_lossy(raw_name).into_owned();
        scan_blob(&name, data, &goals, &mut allowlist, &mut findings);
    }
    finish(out, warn_only, wanted.len(), &allowlist, &mut findings)
}

/// One blob's sweep: markers, kinds and goal heads, allow-listed or
/// recorded. Shared by the pinned-commit read and the exported-tree read.
fn scan_blob(
    name: &str,
    data: &[u8],
    goals: &Goals,
    allowlist: &mut [AllowEntry],
    findings: &mut Vec<String>,
) {
    if data.contains(&0) {
        // Binary: prose markers cannot hide in it readably.
        return;
    }
    let mut check = |line_no: u64, label: &str, text: Option<&[u8]>| {
        if let Some(entry) = allowlist.iter_mut().find(|entry| {
            entry.remaining > 0
                && entry.path == name
                && entry.marker == label
                && entry.text.as_deref().map(str::as_bytes) == text
        }) {
            entry.remaining -= 1;
        } else {
            findings.push(format!("{name}:{line_no}: {label}"));
        }
    };
    if !path_work_ids(name).is_empty() {
        check(0, "k8", None);
    }
    let ext = ext_of(name);
    let mut state = KindState::new();
    let kinds_here = !skip_kinds(name);
    let test_path = is_test_path(name);
    for (line_no, line) in data.split(|b| *b == b'\n').enumerate() {
        let line_no = line_no as u64 + 1;
        for label in line_markers(line) {
            check(line_no, label, Some(line));
        }
        if ext == "rs" && has_k8_fn(line, test_path) {
            check(line_no, "k8", Some(line));
        }
        if kinds_here && state.kinds_read(line, ext) {
            let folded = fold(line);
            let mut labels = kind_markers(line, &folded, name);
            if has_goal_head(line, goals) && !labels.contains(&"k3") {
                labels.push("k3");
            }
            for label in labels {
                check(line_no, label, Some(line));
            }
        }
    }
}

/// One config file from the exported tree. Absent means none, as with
/// a missing blob on the pinned commit; any other IO error fails.
fn worktree_config(root: &Path, rel: &str) -> Result<Option<Vec<u8>>, String> {
    let path = root.join(rel);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// The old standalone walks never descended into `.git` or `target`
/// directories; same filter as `check-acceptance`, so build outputs on
/// an exported tree are not scanned as shipped bytes.
fn under_skipped_dir(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    rel.components()
        .any(|c| c.as_os_str() == ".git" || c.as_os_str() == "target")
}

/// The gate's exported tree has no history: scan the working tree as
/// it stands (the export is the pinned tree), with the configs read
/// from disk. Only the history-derived goal names need git; they fall
/// back to the built-in list, skipped by name below.
fn run_exported_tree(root: &Path, warn_only: bool, out: &mut dyn Write) -> i32 {
    let excludes = match worktree_config(root, PRIVATE_FILE) {
        Ok(Some(bytes)) => match parse_excludes(&root.join(PRIVATE_FILE), &bytes) {
            Ok(excludes) => excludes,
            Err(error) => {
                let _ = writeln!(out, "FAIL check-release-public {error}");
                return 1;
            }
        },
        Ok(None) => Vec::new(),
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    let mut allowlist = match worktree_config(root, ALLOWLIST_FILE) {
        Ok(Some(bytes)) => match parse_allowlist(&root.join(ALLOWLIST_FILE), &bytes) {
            Ok(entries) => entries,
            Err(error) => {
                let _ = writeln!(out, "FAIL check-release-public {error}");
                return 1;
            }
        },
        Ok(None) => Vec::new(),
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-public {error}");
            return 1;
        }
    };
    let goals = names_from_subjects(b"");
    let _ = writeln!(
        out,
        "STEP check-release-public SKIP goal-history (working tree scan; k3 goal heads use the built-in goal list)"
    );
    let scan = crate::scan::collect_roots(&[root.to_path_buf()]);
    let mut findings: Vec<String> = Vec::new();
    for error in &scan.errors {
        if under_skipped_dir(root, &error.path) {
            continue;
        }
        findings.push(format!(
            "{}: cannot list: {}",
            error.path.display(),
            error.message
        ));
    }
    let mut files = 0usize;
    for entry in &scan.entries {
        if !matches!(
            entry.kind,
            crate::scan::Kind::File | crate::scan::Kind::Symlink
        ) {
            continue;
        }
        if under_skipped_dir(root, &entry.path) {
            continue;
        }
        let Ok(rel) = entry.path.strip_prefix(root) else {
            continue;
        };
        let name = rel.to_string_lossy().replace('\\', "/");
        if excluded(&name, &excludes) {
            continue;
        }
        if files >= MAX_FILES {
            let _ = writeln!(
                out,
                "FAIL check-release-public tree exceeds {MAX_FILES} files"
            );
            return 1;
        }
        files += 1;
        if entry.kind == crate::scan::Kind::Symlink {
            // A link ships as its target text, as its blob does.
            match std::fs::read_link(&entry.path) {
                Ok(target) => {
                    scan_blob(
                        &name,
                        target.to_string_lossy().as_bytes(),
                        &goals,
                        &mut allowlist,
                        &mut findings,
                    );
                }
                Err(error) => findings.push(format!("{name}: cannot read link: {error}")),
            }
            continue;
        }
        match std::fs::read(&entry.path) {
            Ok(data) => scan_blob(&name, &data, &goals, &mut allowlist, &mut findings),
            Err(error) => findings.push(format!("{name}: cannot read: {error}")),
        }
    }
    finish(out, warn_only, files, &allowlist, &mut findings)
}

/// Stale exceptions plus the one summary line. Shared by both reads.
fn finish(
    out: &mut dyn Write,
    warn_only: bool,
    files: usize,
    allowlist: &[AllowEntry],
    findings: &mut Vec<String>,
) -> i32 {
    for (index, entry) in allowlist.iter().enumerate() {
        if entry.remaining > 0 {
            findings.push(format!(
                "stale allow-list entry: {} marker \"{}\" has {} unused occurrence(s) in {ALLOWLIST_FILE} entry {}",
                entry.path, entry.marker, entry.remaining, index + 1
            ));
        }
    }
    if findings.is_empty() {
        let _ = writeln!(
            out,
            "STEP check-release-public PASS public tree ({files} files, {} allow-listed)",
            allowlist.len()
        );
        0
    } else {
        let stale = findings.iter().any(|f| f.starts_with("stale allow-list"));
        for finding in findings.iter() {
            let _ = writeln!(out, "FAIL check-release-public {finding}");
        }
        let _ = writeln!(
            out,
            "FAIL check-release-public {} work note(s) or internal name(s) in the public tree; reword them or record an exception in {ALLOWLIST_FILE}",
            findings.len()
        );
        let _ = writeln!(
            out,
            "FAIL check-release-public 發現 {} 個工作筆記或內部名稱；請改寫或記入 {ALLOWLIST_FILE} / reword or record an exception",
            findings.len()
        );
        if warn_only && !stale { 0 } else { 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_hit_headings_not_prose() {
        // The known work notes, and the product-vocabulary lookalikes that
        // must stay quiet.
        assert!(line_markers(b"## For the reviewer: what is new").contains(&"reviewer-note"));
        assert!(line_markers(b"wait for the reviewer's answer").is_empty());
        assert!(line_markers(b"diff for the reviewer and hidden").is_empty());
        assert!(
            line_markers(b"Compared to before this change, an agent now sees")
                .contains(&"before-change-note")
        );
        assert!(line_markers(b"// as before this change: the Meta block").is_empty());
        assert!(line_markers(b"## For the owner of the repository, once").contains(&"owner-note"));
        assert!(line_markers(b"Repository owners who run their own releases").is_empty());
        assert!(
            line_markers("## 給審查者：沙箱中新增了什麼".as_bytes()).contains(&"reviewer-note-zh")
        );
        assert!(line_markers("第二項是給審查者的文字".as_bytes()).is_empty());
        assert!(line_markers("## 儲存庫擁有者只需做一次".as_bytes()).contains(&"owner-note-zh"));
        assert!(
            line_markers("與此次變更前相比，代理會看到".as_bytes())
                .contains(&"before-change-note-zh")
        );
    }

    #[test]
    fn goalname_hits_and_product_words_miss() {
        assert!(line_markers(b"(kept from goal-livefind2; the ruling").contains(&"goalname"));
        assert!(line_markers(b"// Reconciled with goal-relfix: its test").contains(&"goalname"));
        assert!(line_markers(b"Flag::optional(\"goal-id\", \"id\")").is_empty());
        assert!(line_markers(b"dispatch record needs --goal-id, --task-id").is_empty());
        assert!(line_markers(b"goal-override for this turn").is_empty());
        assert!(line_markers(b"a goal-reminder row").is_empty());
        assert!(line_markers(b"the goal is ready").is_empty());
        assert!(line_markers(b"categorical-goalpost").is_empty());
    }

    static NEXT_REPO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// A committed one-commit git repo holding exactly `files`.
    fn fixture_repo(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let n = NEXT_REPO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "xtask-release-public-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, content).unwrap();
        }
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "-f", "--all"],
            vec![
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} in fixture");
        }
        dir
    }

    fn head_rev(dir: &Path) -> String {
        String::from_utf8(git(dir, &["rev-parse", "HEAD^{commit}"], None).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }

    #[test]
    fn excludes_and_allowlist_need_reasons() {
        let dir = fixture_repo("excludes", &[("notes.md", "plain\n")]);
        let root = dir.as_path();
        let rev = head_rev(root);
        assert_eq!(load_excludes(root, &rev).unwrap(), Vec::<String>::new());
        assert!(load_allowlist(root, &rev).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        let dir = fixture_repo(
            "excludes",
            &[(
                PRIVATE_FILE,
                r#"{"exclude": [{"path": "internal", "reason": ""}]}"#,
            )],
        );
        assert!(load_excludes(dir.as_path(), &head_rev(dir.as_path())).is_err());
        let entry = serde_json::json!({
            "path": "a.md", "marker": "goalname", "text": "example", "count": 1,
            "reason": "product word"
        });
        let parse = |value: serde_json::Value| {
            parse_allowlist(Path::new(ALLOWLIST_FILE), value.to_string().as_bytes())
        };
        assert!(parse(serde_json::json!([entry])).is_ok());
        assert!(parse(serde_json::json!([entry, entry])).is_err());
        for (key, value) in [
            ("reason", serde_json::json!(" ")),
            ("marker", serde_json::json!("unknown")),
            ("line", serde_json::json!(1)),
            ("text", serde_json::Value::Null),
            ("text", serde_json::json!("two\nlines")),
            ("count", serde_json::json!(0)),
            ("count", serde_json::json!(-1)),
        ] {
            let mut bad = entry.clone();
            bad[key] = value;
            assert!(parse(serde_json::json!([bad])).is_err(), "{key}");
        }
        for key in ["text", "count"] {
            let mut bad = entry.clone();
            bad.as_object_mut().unwrap().remove(key);
            assert!(parse(serde_json::json!([bad])).is_err(), "{key}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn note_exceptions(notes: &[(&str, &str)]) -> String {
        let entries: Vec<_> = notes
            .iter()
            .map(|(marker, text)| {
                serde_json::json!({
                    "path": "notes.md", "marker": marker, "text": text.trim_end_matches('\n'),
                    "count": 1, "reason": "test"
                })
            })
            .collect();
        // The JSON file itself is public, so escape the examples.
        serde_json::to_string(&entries)
            .unwrap()
            .replace(' ', "\\u0020")
            .replace('-', "\\u002d")
    }

    /// The whole check, run for real: a planted note fails, the exact
    /// exception passes. A gutted always-PASS `run_to` fails this test.
    #[test]
    fn check_runs_end_to_end_red_then_green() {
        // Built, never literal: the plant must not trip this file's
        // own scan.
        let note = format!("## {} what is new\n", MARKERS[0].1);
        let kind = "// P1-4. Warm the bytes first.\n";
        let red = fixture_repo("e2e", &[("notes.md", &format!("{note}{kind}"))]);
        let mut output = Vec::new();
        let args = ["--root".to_string(), red.to_string_lossy().into_owned()];
        assert_eq!(run_to(&args, &mut output), 1);
        let text = String::from_utf8(output).unwrap();
        assert!(
            text.contains("notes.md:1: reviewer-note"),
            "marker finding: {text}"
        );
        assert!(text.contains("notes.md:2: k5"), "kind finding: {text}");
        let green = fixture_repo(
            "e2e",
            &[
                ("notes.md", &format!("plain\n{note}{kind}")),
                (
                    ALLOWLIST_FILE,
                    &note_exceptions(&[("reviewer-note", &note), ("k5", kind)]),
                ),
            ],
        );
        let mut output = Vec::new();
        let args = ["--root".to_string(), green.to_string_lossy().into_owned()];
        assert_eq!(run_to(&args, &mut output), 0);
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("PASS"), "pass line: {text}");
        let _ = std::fs::remove_dir_all(&red);
        let _ = std::fs::remove_dir_all(&green);
    }

    /// Configs come from the pinned commit: an uncommitted excuse in
    /// the working tree silences nothing.
    #[test]
    fn check_ignores_uncommitted_config() {
        let note = format!("## {} what is new\n", MARKERS[0].1);
        let dir = fixture_repo("e2e", &[("notes.md", &note)]);
        let mut output = Vec::new();
        let args = ["--root".to_string(), dir.to_string_lossy().into_owned()];
        assert_eq!(run_to(&args, &mut output), 1);
        std::fs::create_dir_all(dir.join("xtask")).unwrap();
        std::fs::write(
            dir.join(ALLOWLIST_FILE),
            note_exceptions(&[("reviewer-note", &note)]),
        )
        .unwrap();
        let mut output = Vec::new();
        assert_eq!(run_to(&args, &mut output), 1);
        let text = String::from_utf8(output).unwrap();
        assert!(
            text.contains("notes.md:1: reviewer-note"),
            "still red: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_dir_is_always_left_out() {
        assert!(excluded("release-private/release.json", &[]));
        assert!(excluded("release-private", &[]));
        assert!(!excluded("release-private-notes.md", &[]));
        assert!(excluded("internal/notes.md", &[String::from("internal")]));
        assert!(!excluded("internal-notes.md", &[String::from("internal")]));
    }

    fn kinds_of(line: &[u8], path: &str) -> Vec<&'static str> {
        let folded = fold(line);
        kind_markers(line, &folded, path)
    }

    #[test]
    fn kind_samples_flagged_or_quiet() {
        // One planted red sample per kind, each with the product-vocabulary
        // lookalike that must stay quiet.
        assert!(kinds_of(b"// owner-approved 2026-12-19, sealed", "a.rs").contains(&"k1"));
        assert!(kinds_of(b"// the owner reads the sealed file", "a.rs").is_empty());
        assert!(kinds_of(b"// main decided the gate stays shut", "a.rs").contains(&"k2"));
        assert!(kinds_of(b"// cycle round 4, the takeover round.", "a.rs").is_empty());
        assert!(kinds_of(b"// kept from goal-livefind2", "a.rs").contains(&"k3"));
        assert!(kinds_of(b"// the dispatch --goal-id flag", "a.rs").is_empty());
        assert!(
            kinds_of(b"//! ACCEPTANCE: SR-WF-FAILOVER P4: the transport", "a.rs").contains(&"k4")
        );
        assert!(kinds_of(b"//! ACCEPTANCE: the transport resolves it.", "a.rs").is_empty());
        assert!(kinds_of(b"// P1-4. Warm the exact same bytes first.", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// the lease holder P1 writes first", "a.rs").is_empty());
        assert!(kinds_of(b"// Seen 2026-12-19, and the file stayed.", "a.rs").contains(&"k6"));
        assert!(kinds_of(b"// the list expires 2026-12-31.", "a.rs").is_empty());
        assert!(kinds_of(b"// our reviewer asked for a second probe", "a.rs").contains(&"k7"));
        assert!(kinds_of(b"// a reviewer reads the output", "a.rs").is_empty());
    }

    #[test]
    fn kind_paths_and_fns_flagged_or_quiet() {
        assert!(!path_work_ids("crates/wefton/tests/it/u_pm1_worker_complete.rs").is_empty());
        assert!(path_work_ids("crates/wefton/src/main.rs").is_empty());
        assert!(path_work_ids("crates/foundation/src/sha256_hex.rs").is_empty());
        assert!(path_work_ids("crates/context-index/src/bm25.rs").is_empty());
        assert!(has_k8_fn(b"fn u_pm1_worker_done() {", true));
        assert!(!has_k8_fn(b"fn worker_done() {", true));
        assert!(!has_k8_fn(b"fn main() {", false));
    }

    #[test]
    fn release_comment_heads_and_golden_sources() {
        let goals = names_from_subjects(b"GOAL-FUTURE2: merge\nGOAL-MODS: merge");
        assert!(has_goal_head(b"//! FUTURE2: test", &goals));
        assert!(has_goal_head(b"/// XDGDAEMON: test", &goals));
        assert!(!has_goal_head(b"// MODS: test", &goals));
        assert!(!has_goal_head(b"// see FUTURE2: test", &goals));
        assert!(kinds_of(b"//! CHECKFIT ruling 4: test", "a.rs").contains(&"k2"));
        assert!(kinds_of(b"// W1: test", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// Our reviewer asked", "a.rs").contains(&"k7"));
        for path in ["tests/p01_golden.rs", "xtask/tests/notice.rs"] {
            assert!(!skip_kinds(path));
            assert!(kinds_of(b"//! ACCEPTANCE: P01-GOLDEN-K2B", path).contains(&"k4"));
        }
        assert!(skip_kinds("tests/golden/data.json"));
    }

    #[test]
    fn kind_scoping_rules_hold() {
        // Review-round files and companions silence bare rounds.
        assert!(
            !kinds_of(
                b"// at round 3 escalates",
                "crates/review/src/review/rework_round.rs"
            )
            .contains(&"k2")
        );
        assert!(kinds_of(b"// Red before round 4 (Requeued first", "a.rs").contains(&"k2"));
        // Standing rules stay; only ruled heads fire.
        assert!(kinds_of(b"// Language ruling: skill files stay", "a.rs").is_empty());
        assert!(kinds_of(b"// BRK-1: fix this first", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// (BRK-1) fix this first", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// x, per BRK-1 drops this", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// (BRK-1: x) drops this", "a.rs").contains(&"k5"));
        assert!(kinds_of(b"// the SETUPONE branch answers", "a.rs").is_empty());
        assert!(kinds_of(b"// (N08-X, option A) names it", "a.rs").is_empty());
        assert!(kinds_of(b"// RFL3KusqW7570rl7 hash tail", "a.rs").is_empty());
        assert!(kinds_of(b"// UDB keeps its rows", "a.rs").is_empty());
        // Fixture name references and record tables stay accepted.
        assert!(kinds_of(b"/// finds `COMPETITOR-...`.", "a.rs").is_empty());
        assert!(
            kinds_of(
                b"- D-BATCH-PLAN | Immutable plan | ports",
                "docs/architecture.md"
            )
            .is_empty()
        );
        // Backticked attribute names are code references, not severities.
        assert!(kinds_of(b"/// (`P1:css-leak=\"x\"` on the engine).", "a.rs").is_empty());
        // Crate-map id keys are data; job prose is still checked.
        assert!(
            kinds_of(
                br#""id": "R35:ops_reverify_delete""#,
                "architecture/crate-map.json"
            )
            .is_empty()
        );
        assert!(
            kinds_of(
                br#""job": "REVERIFY-AT-DELETE R1-R5 acceptance: runs""#,
                "architecture/crate-map.json"
            )
            .contains(&"k2")
        );
    }

    /// An exported tree: files without any `.git`, like the gate's copy.
    fn fixture_export(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let n = NEXT_REPO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "xtask-release-public-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, content).unwrap();
        }
        dir
    }

    fn run_root(dir: &Path, extra: &[&str]) -> (i32, String) {
        let mut args = vec!["--root".to_string(), dir.to_string_lossy().into_owned()];
        args.extend(extra.iter().map(|s| s.to_string()));
        let mut out = Vec::new();
        let code = run_to(&args, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn exported_tree_scans_the_working_tree_and_skips_goal_history() {
        let dir = fixture_export(
            "export",
            &[
                ("notes.md", "plain\n"),
                ("a.rs", "//! JOINFIVE: test\nfn f() {}\n"),
                ("target/evil.rs", "## For the reviewer: built output\n"),
            ],
        );
        let (code, out) = run_root(&dir, &[]);
        assert!(out.contains("SKIP goal-history"), "{out}");
        assert!(out.contains("a.rs:1: k3"), "{out}");
        assert!(!out.contains("target/evil.rs"), "{out}");
        assert_eq!(code, 1, "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exported_tree_marks_notes_and_honours_the_allowlist() {
        let dir = fixture_export(
            "export-note",
            &[
                ("notes.md", "## For the reviewer: what is new\n"),
                (
                    ALLOWLIST_FILE,
                    r###"[{"path":"notes.md","marker":"reviewer-note","text":"## For\u0020the reviewer: what is new","count":1,"reason":"test"}]"###,
                ),
            ],
        );
        let (code, out) = run_root(&dir, &[]);
        assert!(out.contains("SKIP goal-history"), "{out}");
        assert!(
            out.contains("PASS public tree (2 files, 1 allow-listed)"),
            "{out}"
        );
        assert_eq!(code, 0, "{out}");
        let _ = std::fs::remove_dir_all(&dir);
        let dir = fixture_export(
            "export-note-bare",
            &[("notes.md", "## For the reviewer: what is new\n")],
        );
        let (code, out) = run_root(&dir, &[]);
        assert!(out.contains("notes.md:1: reviewer-note"), "{out}");
        assert_eq!(code, 1, "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unresolved_head_scans_working_tree_and_rejects_a_planted_finding() {
        let dir = fixture_export("broken-git", &[("notes.md", "plain\n")]);
        git(&dir, &["init", "-q"], None).unwrap();
        let (code, out) = run_root(&dir, &[]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("cannot resolve HEAD: fatal:"), "{out}");
        assert!(out.contains("SKIP goal-history"), "{out}");
        assert!(out.contains("PASS public tree (1 files"), "{out}");
        std::fs::write(dir.join("notes.md"), "## For the reviewer: planted\n").unwrap();
        let (code, out) = run_root(&dir, &[]);
        assert!(out.contains("notes.md:1: reviewer-note"), "{out}");
        assert_eq!(code, 1, "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
