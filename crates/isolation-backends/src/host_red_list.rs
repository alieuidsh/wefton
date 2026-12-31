use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, FileType, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use globset::{GlobSet, GlobSetBuilder};
use unicode_normalization::UnicodeNormalization;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};

use crate::linux_exec::HostMask;
use crate::red_list_rules::{
    CATALOGUE, MAX_EXTENSION_LINES, Rules, env_path, extension, refused, valid_path,
};

const MAX_ENTRIES: usize = 1_000_000;
const MAX_DEPTH: usize = 128;
const MAX_MASK_BYTES: usize = 100_000;
const MAX_MASKS: usize = 4096;
/// The most time the search of one opening may take.
pub(crate) const SEARCH_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
/// A folder with at least this many entries, each to be hidden, is hidden whole.
const WHOLE_FOLDER: usize = 8;
const PRIVATE_KEY_HEADER_BYTES: u64 = 16 * 1024;

use crate::content_seen::{ContentSeen, remember, remembered};

/// The literal directory prefix a pattern must match for the pattern to
/// match: up to the first character outside a small literal allowlist,
/// cut at the last `/`. `None` when there is none: the pattern floats
/// (`**`-leading, metacharacter first, or non-ASCII) and is matched
/// separately. Sound by construction: only allowlisted characters count
/// as literal, so no glob syntax old or new can hide behind a prefix;
/// anything the router cannot prove floats instead. Selectivity is only
/// speed; soundness never depends on it.
fn anchor_prefix(pattern: &str) -> Option<&str> {
    if !pattern.is_ascii() {
        return None;
    }
    let literal = pattern
        .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '/' | '.' | '_' | '-' | '+'))
        .map(|end| &pattern[..end])
        .unwrap_or(pattern);
    let (prefix, _) = literal.rsplit_once('/')?;
    (!prefix.is_empty()).then_some(prefix)
}

/// Whether a folded pattern holds no glob character at all: it matches
/// only itself, by equality. The allowlist mirrors [`anchor_prefix`]: any
/// character outside it may be syntax, so only a fully allowlisted
/// pattern counts as literal.
fn is_literal(pattern: &str) -> bool {
    pattern.is_ascii()
        && !pattern.is_empty()
        && pattern
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+'))
}

/// Whether the last components of `path` match one wanted suffix: the
/// last component first (one match rejects most), then the rest.
fn suffix_match(wanted: &[globset::GlobMatcher], parts: &[&str]) -> bool {
    if parts.len() < wanted.len() {
        return false;
    }
    let tail = &parts[parts.len() - wanted.len()..];
    tail.iter()
        .zip(wanted)
        .rev()
        .all(|(part, glob)| glob.is_match(part))
}

/// Every rule pattern, routed so a path is matched only against the
/// patterns that can name it. Matches exactly when any one pattern
/// matches; the four sets still give the verdict. Each drawer proves
/// itself:
/// - `exact`: literal patterns match only themselves, by equality.
/// - `groups`: anchored patterns, matched only below their literal
///   directory prefix (glob characters never reach left across the `/`
///   before them).
/// - `names`/`name_globs`: `**/<name>` matches by the last component
///   alone (`**/` crosses separators, the rest cannot).
/// - `suffix`: `**/a/b/...` matches the last components alone, gated by
///   `suffix_last`/`suffix_last_globs` on the last one.
/// - `floaters`: anything else (non-ASCII, metacharacter-first, a
///   second `**`), matched whole as before.
pub(crate) struct RuleRouter {
    exact: rustc_hash::FxHashSet<String>,
    groups: rustc_hash::FxHashMap<String, GlobSet>,
    names: rustc_hash::FxHashSet<String>,
    name_globs: GlobSet,
    suffix: Vec<Vec<globset::GlobMatcher>>,
    suffix_last: rustc_hash::FxHashSet<String>,
    suffix_last_globs: GlobSet,
    floaters: GlobSet,
}

impl RuleRouter {
    fn build(patterns: &[String]) -> Result<Self, WeftonError> {
        use std::collections::BTreeMap;
        let mut exact = rustc_hash::FxHashSet::default();
        let mut grouped: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut names = rustc_hash::FxHashSet::default();
        let mut name_globs: Vec<&str> = Vec::new();
        let mut suffix: Vec<Vec<&str>> = Vec::new();
        let mut floating: Vec<&str> = Vec::new();
        for pattern in patterns {
            if is_literal(pattern) {
                exact.insert(pattern.clone());
            } else if let Some(rest) = pattern.strip_prefix("**/") {
                // A second `**` still crosses separators: only a single
                // `**/` head keeps the rest to the last components. A
                // brace alternation may hold `/` too (`**/{foo/bar,baz}`),
                // so anything braced floats whole instead of splitting.
                let parts: Vec<&str> = rest.split('/').collect();
                if rest.is_empty() || rest.contains("**") || rest.contains(['{', '}']) {
                    floating.push(pattern);
                } else if parts.len() == 1 {
                    if is_literal(rest) {
                        names.insert(rest.to_owned());
                    } else {
                        name_globs.push(rest);
                    }
                } else if parts.iter().all(|part| !part.is_empty()) {
                    suffix.push(parts);
                } else {
                    floating.push(pattern);
                }
            } else if let Some(prefix) = anchor_prefix(pattern) {
                grouped.entry(prefix).or_default().push(pattern);
            } else {
                floating.push(pattern);
            }
        }
        let set = |patterns: &[&str]| {
            let mut built = GlobSetBuilder::new();
            for pattern in patterns {
                built.add(
                    crate::red_list_rules::glob(pattern)
                        .map_err(|_| refused("red_list_glob_limit", None))?,
                );
            }
            built
                .build()
                .map_err(|_| refused("red_list_glob_limit", None))
        };
        let mut suffix_last = rustc_hash::FxHashSet::default();
        let mut suffix_last_globs: Vec<&str> = Vec::new();
        for parts in &suffix {
            if let Some(last) = parts.last() {
                if is_literal(last) {
                    suffix_last.insert(last.to_string());
                } else {
                    suffix_last_globs.push(last);
                }
            }
        }
        Ok(Self {
            exact,
            groups: grouped
                .into_iter()
                .map(|(prefix, patterns)| set(&patterns).map(|set| (prefix.to_owned(), set)))
                .collect::<Result<_, _>>()?,
            names,
            name_globs: set(&name_globs)?,
            suffix: suffix
                .into_iter()
                .map(|parts| {
                    parts
                        .into_iter()
                        .map(|part| {
                            crate::red_list_rules::glob(part)
                                .map(|glob| glob.compile_matcher())
                                .map_err(|_| refused("red_list_glob_limit", None))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .collect::<Result<_, _>>()?,
            suffix_last,
            suffix_last_globs: set(&suffix_last_globs)?,
            floaters: set(&floating)?,
        })
    }

    /// Whether any one pattern matches `path`, through the drawers above.
    pub(crate) fn is_match(&self, path: &str) -> bool {
        if self.exact.contains(path) {
            return true;
        }
        // No group anchors at the path itself (prefixes are strict
        // parents) or at "": those lookups are skipped.
        let mut prefix = path.rsplit_once('/').map(|(parent, _)| parent);
        while let Some(part) = prefix.filter(|part| !part.is_empty()) {
            if self.groups.get(part).is_some_and(|set| set.is_match(path)) {
                return true;
            }
            prefix = part.rsplit_once('/').map(|(parent, _)| parent);
        }
        // A path without `/` is its own last component: `**/x` names `x`
        // too. (A suffix wants at least two components, so a bare name
        // can never take that row.)
        let name = path.rsplit_once('/').map(|(_, name)| name).unwrap_or(path);
        if self.names.contains(name) || self.name_globs.is_match(name) {
            return true;
        }
        // A suffix matches only when its last component does: most
        // paths skip the whole row here, without even splitting.
        if !self.suffix.is_empty()
            && (self.suffix_last.contains(name) || self.suffix_last_globs.is_match(name))
        {
            let parts: Vec<&str> = path.split('/').collect();
            if self
                .suffix
                .iter()
                .any(|wanted| suffix_match(wanted, &parts))
            {
                return true;
            }
        }
        self.floaters.is_match(path)
    }
}

/// Whether any path part is exactly `.git`: the byte form of checking
/// every component, without building the parts.
fn under_dot_git(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // Finds the `g`, then verifies around it: the same verdict as
    // checking every component, without building the parts.
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let Some(found) = bytes[at..].iter().position(|&byte| byte == b'g') else {
            break;
        };
        let i = at + found;
        if i >= 1
            && bytes[i - 1] == b'.'
            && bytes.get(i + 1..i + 3) == Some(b"it".as_slice())
            && (i == 1 || bytes[i - 2] == b'/')
            && bytes.get(i + 3).is_none_or(|&byte| byte == b'/')
        {
            return true;
        }
        at = i + 1;
    }
    false
}

/// Whether an innocently named path hides a private-key file: a regular file
/// up to 16 KiB whose first bytes are a key header. History (`.git`) stays
/// as it is; anything unreadable or swapped under the look is treated as
/// today, not hidden.
pub(crate) fn content_key(path: &Path) -> Result<bool, WeftonError> {
    use crate::red_list_rules::PRIVATE_KEY_CONTENT_MAX_BYTES;
    if under_dot_git(path) {
        return Ok(false);
    }
    let Some(meta) = visible(fs::symlink_metadata(path))? else {
        return Ok(false);
    };
    if !meta.is_file() || meta.len() > PRIVATE_KEY_CONTENT_MAX_BYTES {
        return Ok(false);
    }
    let seen = ContentSeen::of(&meta);
    if let Some(found) = remembered(&seen) {
        #[cfg(test)]
        content_look_hit_for_test();
        return Ok(found);
    }
    let found = content_head_is_key(path, &meta)?;
    remember(seen, found);
    Ok(found)
}

/// What the content looks on this thread did: files opened, head bytes
/// read, looks answered from memory. Test-only counts for the cost test:
/// wall time on a shared host proves nothing, counts do. Thread-local so
/// a neighbour test in this process never moves another test's numbers.
#[cfg(test)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct ContentLookCounts {
    pub(crate) opens: u64,
    pub(crate) bytes: u64,
    pub(crate) hits: u64,
}

#[cfg(test)]
thread_local! {
    static CONTENT_LOOK_COUNTS: std::cell::Cell<ContentLookCounts> =
        const { std::cell::Cell::new(ContentLookCounts::ZERO) };
}

#[cfg(test)]
impl ContentLookCounts {
    const ZERO: Self = Self {
        opens: 0,
        bytes: 0,
        hits: 0,
    };
}

#[cfg(test)]
pub(crate) fn content_look_counts_for_test() -> ContentLookCounts {
    CONTENT_LOOK_COUNTS.with(|counts| counts.get())
}

#[cfg(test)]
pub(crate) fn reset_content_look_counts_for_test() {
    CONTENT_LOOK_COUNTS.with(|counts| counts.set(ContentLookCounts::ZERO));
}

#[cfg(test)]
fn content_look_hit_for_test() {
    CONTENT_LOOK_COUNTS.with(|counts| {
        let mut now = counts.get();
        now.hits += 1;
        counts.set(now);
    });
}

#[cfg(test)]
fn content_look_open_for_test(bytes: u64) {
    CONTENT_LOOK_COUNTS.with(|counts| {
        let mut now = counts.get();
        now.opens += 1;
        now.bytes += bytes;
        counts.set(now);
    });
}

/// The first bytes of `path`, read without following a swap: the opened file
/// must still be the regular file the stat saw.
fn content_head_is_key(path: &Path, meta: &fs::Metadata) -> Result<bool, WeftonError> {
    use crate::red_list_rules::{PRIVATE_KEY_CONTENT_HEAD_BYTES, private_key_header};
    let Some(mut file) = visible(
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path),
    )?
    else {
        return Ok(false);
    };
    let Some(fresh) = visible(file.metadata())? else {
        return Ok(false);
    };
    if !fresh.is_file() || fresh.dev() != meta.dev() || fresh.ino() != meta.ino() {
        return Ok(false);
    }
    let mut head = [0_u8; crate::red_list_rules::PRIVATE_KEY_CONTENT_HEAD_BYTES];
    let mut got = 0;
    while got < PRIVATE_KEY_CONTENT_HEAD_BYTES {
        match visible(file.read(&mut head[got..]))? {
            Some(0) | None => break,
            Some(count) => got += count,
        }
    }
    #[cfg(test)]
    content_look_open_for_test(got as u64);
    Ok(private_key_header(&head[..got]))
}

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    depth: usize,
    masks: usize,
    bytes: usize,
}

const LIMITS: Limits = Limits {
    entries: MAX_ENTRIES,
    depth: MAX_DEPTH,
    masks: MAX_MASKS,
    bytes: MAX_MASK_BYTES,
};

const GROWING_TOP_NAMES: &str =
    "agent-state projects reports review-copies review-copies-retained review-trust runs worktrees";
pub(crate) fn growing_tops(data_dir: &Path) -> Vec<PathBuf> {
    let canonical = data_dir.canonicalize();
    let data = canonical.as_ref().map_or(data_dir, |real| real.as_path());
    GROWING_TOP_NAMES
        .split(' ')
        .map(|n| data.join(n))
        .filter(|t| t.is_dir())
        .collect()
}
fn top_depth(data: &Path, path: &Path) -> Option<usize> {
    let mut parts = path.strip_prefix(data).ok()?.components();
    let top = parts.next()?.as_os_str();
    GROWING_TOP_NAMES
        .split(' ')
        .any(|n| top == std::ffi::OsStr::new(n))
        .then(|| parts.count() + 1)
}

struct Scan {
    data: PathBuf,
    core: GlobSet,
    broad: GlobSet,
    exceptions: GlobSet,
    /// User-added red entries: deny like core, but win over a user exception
    /// for the same path instead of refusing the launch.
    user_core: GlobSet,
    /// Every pattern of every set above, user exceptions included,
    /// routed by literal prefix: a path no rule names skips the four-way
    /// verdict. The verdict is the same, only faster.
    router: RuleRouter,
    user_exceptions: Vec<(usize, bool, GlobSet)>,
    matches: BTreeMap<PathBuf, bool>,
    scope: Vec<PathBuf>,
    /// The `HEAD` paths of each scope root: the same committed set the
    /// project walk shares. What history holds is not a secret found by
    /// its content, so the looks below skip it.
    committed: Vec<(PathBuf, BTreeSet<Vec<u8>>)>,
    bytes: usize,
    remaining: usize,
    limits: Limits,
    /// When an unfinished search of an opening ends.
    end: Option<std::time::Instant>,
    /// Folders that could not be listed (no read right or any other error
    /// but a gone one): each is covered whole, and each is told.
    unsearched: Vec<PathBuf>,
    /// Cover sockets, pipes and devices too: a program outside answers behind
    /// them, read-only mount or not. Not in the active workspace, where the
    /// agent makes its own.
    specials: bool,
    /// Host Windows-drive mounts: candidates under one are folded before
    /// matching, like the rules, so letter case never matters on a drive.
    drives: Vec<PathBuf>,
    thru_tops: bool,
}

impl Scan {
    fn denied(&self, path: &Path) -> Result<bool, WeftonError> {
        // Match Unicode spellings without changing the path passed to the kernel.
        let text = path.to_string_lossy();
        let folded = crate::wsl::fold_drive_text(&text, &self.drives);
        let normalized: std::borrow::Cow<'_, str> = if folded.is_ascii() {
            folded
        } else {
            std::borrow::Cow::Owned(folded.nfc().collect())
        };
        let private_ssh_name = Path::new(normalized.as_ref())
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                !name.ends_with(".pub")
                    && ["id_rsa", "id_ed25519", "id_ecdsa"]
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
            });
        if !private_ssh_name && !self.router.is_match(normalized.as_ref()) {
            // No rule names this path at all: below, every set misses, no
            // exception fires, and broad misses too, so the verdict is the
            // content look alone. The clock is looked at before it is read.
            if self.end.is_some_and(|end| std::time::Instant::now() > end) {
                return Err(refused("red_list_scan_limit", None));
            }
            if self.committed_below(path) {
                return Ok(false);
            }
            return content_key(path);
        }
        // Built-in core matches fail closed against user exceptions; a match
        // from a user-added red entry only wins over the exception instead.
        let user_match = self.user_core.is_match(normalized.as_ref());
        let builtin_core =
            private_ssh_name || (self.core.is_match(normalized.as_ref()) && !user_match);
        let core = builtin_core || user_match;
        let mut excepted = self.exceptions.is_match(normalized.as_ref());
        for (line, broad_rule, patterns) in &self.user_exceptions {
            if patterns.is_match(normalized.as_ref()) {
                if builtin_core && !broad_rule {
                    return Err(refused("red_list_core_exception", Some(*line)));
                }
                excepted = true;
            }
        }
        if core || excepted {
            return Ok(core);
        }
        if !self.broad.is_match(normalized.as_ref()) {
            // No name matched: a private key under a harmless name still
            // hides. The clock is looked at before it is read, like above.
            if self.end.is_some_and(|end| std::time::Instant::now() > end) {
                return Err(refused("red_list_scan_limit", None));
            }
            if self.committed_below(path) {
                return Ok(false);
            }
            return content_key(path);
        }
        if Path::new(normalized.as_ref())
            .extension()
            .is_some_and(|ext| matches!(ext.to_str(), Some("pem" | "key" | "asc")))
        {
            // A slow file is still watched: the clock is looked at before it
            // is read, wherever in the search it stands.
            if self.end.is_some_and(|end| std::time::Instant::now() > end) {
                return Err(refused("red_list_scan_limit", None));
            }
            if self.committed_below(path) {
                return Ok(false);
            }
            return private_key(path);
        }
        Ok(true)
    }

    /// Whether `path` is committed history below the active workspace: the
    /// `HEAD` set both scans share. History is never a secret found by its
    /// content. A name the person listed stays hidden; this only skips the
    /// content looks above, never a name match.
    fn committed_below(&self, path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        self.committed.iter().any(|(root, set)| {
            path.strip_prefix(root)
                .ok()
                .is_some_and(|rel| set.contains(rel.as_os_str().as_bytes()))
        })
    }

    fn insert(&mut self, path: PathBuf, directory: bool) -> Result<(), WeftonError> {
        // A cover that cannot be spelled cannot be made: its opening is
        // refused instead. Never dropped without a word.
        if !path.to_str().is_some_and(valid_path) {
            return Err(refused("red_list_uncoverable", None));
        }
        if path == Path::new("/")
            || ["/proc", "/sys", "/dev"]
                .iter()
                .any(|root| path.starts_with(root))
            || self.covered(&path)
        {
            return Ok(());
        }
        self.bytes += path.as_os_str().len() + 32;
        self.matches.insert(path, directory);
        if self.matches.len() > self.limits.masks || self.bytes > self.limits.bytes {
            return Err(refused("red_list_mask_limit", None));
        }
        Ok(())
    }

    fn covered(&self, path: &Path) -> bool {
        !self.matches.is_empty()
            && (self.matches.contains_key(path)
                || path
                    .ancestors()
                    .skip(1)
                    .any(|ancestor| self.matches.get(ancestor) == Some(&true)))
    }

    fn cover(
        &mut self,
        path: &Path,
        preserve: &[PathBuf],
        remaining: &mut usize,
    ) -> Result<(), WeftonError> {
        if preserve.iter().any(|kept| path.starts_with(kept)) || self.covered(path) {
            return Ok(());
        }
        if self.thru_tops
            && top_depth(&self.data, path).is_some_and(|depth| depth > 1)
            && preserve.iter().all(|kept| !kept.starts_with(path))
            && self.scope.iter().all(|k| !path.starts_with(k))
        {
            return Ok(());
        }
        let Some(meta) = visible(fs::symlink_metadata(path))? else {
            return Ok(());
        };
        if meta.is_symlink() {
            return Ok(());
        }
        if meta.is_dir() && preserve.iter().any(|kept| kept.starts_with(path)) {
            let lister = Walker {
                remaining: &mut *remaining,
                end: self.end,
                unsearched: &mut self.unsearched,
            };
            let children = match lister.entries(path)? {
                // Nothing in it can be kept apart: it is covered whole,
                // loudly, rather than left open silently.
                Listed::Unlistable => return self.insert(path.to_owned(), true),
                Listed::Present(children) => children,
            };
            for (child, _) in children {
                self.cover(&child, preserve, remaining)?;
            }
            return Ok(());
        }
        self.insert(path.to_owned(), meta.is_dir())
    }

    fn add(&mut self, path: PathBuf, directory: bool) -> Result<(), WeftonError> {
        if path == self.data {
            return Ok(());
        }
        if self.data.starts_with(&path)
            || [self.data.join("worktrees"), self.data.join("review-copies")].contains(&path)
        {
            let preserve = self
                .scope
                .iter()
                .filter(|root| *root != &path && root.starts_with(&path))
                .cloned()
                .chain(self.data.starts_with(&path).then(|| self.data.clone()))
                .collect::<Vec<_>>();
            let mut remaining = MAX_ENTRIES;
            return self.cover(&path, &preserve, &mut remaining);
        }
        self.insert(path, directory)
    }

    fn visit(&mut self, path: &Path, kind: FileType, depth: usize) -> Result<(), WeftonError> {
        if self.covered(path) {
            return Ok(());
        }
        if self.thru_tops
            && let Some(depth) = top_depth(&self.data, path)
            && self
                .scope
                .iter()
                .all(|k| !path.starts_with(k) && !k.starts_with(path))
        {
            if depth == 1 && kind.is_dir() && self.denied(path)? {
                self.add(path.to_path_buf(), true)?;
            }
            if depth > 1 || kind.is_dir() {
                return Ok(());
            }
        }
        // Every entry counts once: the root in `region`, every other in its
        // parent's listing. Only the depth is checked here.
        if depth > self.limits.depth {
            return Err(refused("red_list_scan_limit", None));
        }
        if kind.is_symlink() {
            self.direct(path)?;
            return Ok(());
        }
        if self.special(path, kind)? {
            return self.insert(path.to_owned(), false);
        }
        if self.denied(path)? {
            self.add(path.to_owned(), kind.is_dir())?;
            if self.covered(path) {
                return Ok(());
            }
        }
        if kind.is_dir() {
            let children = match self.walker().entries(path)? {
                // Listed nowhere: closed with an empty cover, and told.
                Listed::Unlistable => return self.insert(path.to_owned(), true),
                Listed::Present(children) => children,
            };
            if self.specials && !self.in_workspace(path) && self.all_hidden(&children)? {
                return self.insert(path.to_owned(), true);
            }
            for (child, kind) in children {
                self.visit(&child, kind, depth + 1)?;
            }
        }
        Ok(())
    }

    fn walker(&mut self) -> Walker<'_> {
        Walker {
            remaining: &mut self.remaining,
            end: self.end,
            unsearched: &mut self.unsearched,
        }
    }

    fn in_workspace(&self, path: &Path) -> bool {
        self.scope
            .first()
            .is_some_and(|work| path.starts_with(work))
    }

    /// Whether `path` is a socket, a pipe or a device to cover.
    fn special(&self, path: &Path, kind: FileType) -> Result<bool, WeftonError> {
        let special = self.specials
            && !(kind.is_dir() || kind.is_file() || kind.is_symlink())
            && !path.starts_with(&self.data)
            && !self.in_workspace(path);
        if special && !path.to_str().is_some_and(valid_path) {
            return Err(refused("red_list_uncoverable", None));
        }
        Ok(special)
    }

    /// Whether `children` holds many entries and every one is to be hidden.
    /// Ends at the first that is not, so an ordinary folder costs one look.
    /// Pure examination: the listing (counted, watched) stands already.
    fn all_hidden(&self, children: &[(PathBuf, FileType)]) -> Result<bool, WeftonError> {
        let mut entries = 0;
        for (path, kind) in children {
            if kind.is_symlink() || !(self.special(path, *kind)? || self.denied(path)?) {
                return Ok(false);
            }
            entries += 1;
        }
        Ok(entries >= WHOLE_FOLDER)
    }

    fn direct(&mut self, path: &Path) -> Result<bool, WeftonError> {
        // An alias cannot make its destination red. Evaluate the canonical spelling
        // before adding a mask, so the mount target never traverses a symlink.
        if let Some(real) = visible(path.canonicalize())?
            && (self.covered(&real) || self.denied(&real)?)
            && let Some(metadata) = visible(fs::metadata(&real))?
        {
            self.add(real, metadata.is_dir())?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Coarsen just the overflowing region. Keep the active scope and D05
    /// controls available while refusing reads from the unexamined branches.
    fn region(&mut self, root: &Path, scoped: Option<Limits>) -> Result<bool, WeftonError> {
        if self.covered(root) {
            return Ok(true);
        }
        let Some(real) = visible(root.canonicalize())? else {
            return Ok(true);
        };
        let Some(metadata) = visible(fs::metadata(&real))? else {
            return Ok(true);
        };
        self.thru_tops = self.end.is_none() && top_depth(&self.data, &real).is_none();
        let budget = scoped.unwrap_or(LIMITS);
        self.remaining = budget.entries;
        self.limits = Limits {
            masks: MAX_MASKS.min(self.matches.len() + budget.masks),
            bytes: MAX_MASK_BYTES.min(self.bytes + budget.bytes),
            ..budget
        };
        // The root counts too: every entry counts once.
        let rooted = self.walker().spend();
        let result = rooted.and_then(|()| self.visit(&real, metadata.file_type(), 0));
        self.limits = LIMITS;
        match result {
            Ok(()) => Ok(true),
            Err(cause)
                if scoped.is_some()
                    && matches!(cause.details.get("reason"), Some(JsonValue::String(reason))
                if reason == "red_list_scan_limit" || reason == "red_list_mask_limit") =>
            {
                self.matches.retain(|path, _| !path.starts_with(&real));
                self.bytes = self
                    .matches
                    .keys()
                    .map(|path| path.as_os_str().len() + 32)
                    .sum();
                let mut preserve: Vec<_> = self
                    .scope
                    .iter()
                    .filter(|scope| *scope != &real && scope.starts_with(&real))
                    .cloned()
                    .collect();
                if real == self.data {
                    preserve.extend(
                        ["wefton.db", "authority.json", "runtimes"]
                            .map(|name| self.data.join(name)),
                    );
                } else if self.data.starts_with(&real) {
                    preserve.push(self.data.clone());
                }
                let mut remaining = MAX_ENTRIES;
                self.cover(&real, &preserve, &mut remaining)?;
                Ok(false)
            }
            Err(cause) => Err(cause),
        }
    }
}

/// What listing a folder gave: its entries, or the word that it cannot be
/// listed. Gone folders list as empty: nothing stands there to cover.
#[derive(Debug)]
enum Listed {
    Present(Vec<(PathBuf, FileType)>),
    Unlistable,
}

/// A folder that went away while it was listed: listing it again is no use,
/// and nothing stands there to cover.
fn is_gone(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(libc::ELOOP)
}

/// The one folder lister of the red-list search. Every listing of a folder
/// goes through [`Walker::entries`]: it alone asks the kernel for entries, it
/// counts every entry against the one entry limit, and it looks at the clock
/// at every entry. A folder that cannot be listed (no read right, or any
/// other error but a gone one) is recorded as unsearched, and the caller
/// covers it whole. (`one_folder_lister` refuses a second listing call in
/// this file.)
struct Walker<'a> {
    remaining: &'a mut usize,
    end: Option<std::time::Instant>,
    unsearched: &'a mut Vec<PathBuf>,
}

impl Walker<'_> {
    /// One entry examined: it counts against the limit, and the clock is
    /// looked at. Past either, the search ends instead of guessing.
    fn spend(&mut self) -> Result<(), WeftonError> {
        *self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| refused("red_list_scan_limit", None))?;
        if self.end.is_some_and(|end| std::time::Instant::now() > end) {
            return Err(refused("red_list_scan_limit", None));
        }
        Ok(())
    }

    /// The entries of `folder`: the one place that lists a folder.
    fn entries(mut self, folder: &Path) -> Result<Listed, WeftonError> {
        let listing = match fs::read_dir(folder) {
            Ok(listing) => listing,
            Err(error) if is_gone(&error) => return Ok(Listed::Present(Vec::new())),
            Err(_) => {
                self.mark_unsearched(folder);
                return Ok(Listed::Unlistable);
            }
        };
        let items = listing.map(|entry| match entry {
            Err(_) => Err(io::Error::other("unreadable entry")),
            Ok(entry) => match entry.file_type() {
                Ok(kind) => Ok(Some((entry.path(), kind))),
                // Went away while it was listed: nothing stands there.
                Err(error) if is_gone(&error) => Ok(None),
                Err(_) => Err(io::Error::other("unreadable kind")),
            },
        });
        self.collect(folder, items)
    }

    /// A folder that cannot be judged: recorded once, covered whole by the
    /// caller, and told apart from the covers.
    fn mark_unsearched(&mut self, folder: &Path) {
        let folder = folder.to_path_buf();
        if !self.unsearched.contains(&folder) {
            self.unsearched.push(folder);
        }
    }

    /// Fold one listing: an entry read, a skip for one that went away, or
    /// the failure to read one. Every item counts against the one entry
    /// limit, and the clock is looked at at every item, even one that
    /// cannot be read.
    fn collect<I>(mut self, folder: &Path, listing: I) -> Result<Listed, WeftonError>
    where
        I: Iterator<Item = io::Result<Option<(PathBuf, FileType)>>>,
    {
        let mut out = Vec::new();
        for item in listing {
            // Every entry counts, and the clock is looked at at every entry,
            // even one that cannot be read.
            self.spend()?;
            let Ok(item) = item else {
                // An entry that cannot be read: the folder cannot be
                // judged, whatever stood readable around it.
                self.mark_unsearched(folder);
                return Ok(Listed::Unlistable);
            };
            if let Some(entry) = item {
                out.push(entry);
            }
        }
        Ok(Listed::Present(out))
    }
}

fn private_key(path: &Path) -> Result<bool, WeftonError> {
    use crate::red_list_rules::{PRIVATE_KEY_CONTENT_HEAD_BYTES, private_key_header};
    if !visible(fs::symlink_metadata(path))?.is_some_and(|meta| meta.is_file()) {
        return Ok(false);
    }
    let Some(file) = visible(
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path),
    )?
    else {
        return Ok(false);
    };
    if !visible(file.metadata())?.is_some_and(|meta| meta.is_file()) {
        return Ok(false);
    }
    let mut header = Vec::new();
    visible(file.take(PRIVATE_KEY_HEADER_BYTES).read_to_end(&mut header))?;
    // The one header matcher first (age, BOM, PuTTY, PARAMETERS), so a key
    // renamed to `.pem`/`.key`/`.asc` hides like under any other name; the
    // old any-line PEM backstop stays, so nothing once hidden comes back.
    let head = &header[..header.len().min(PRIVATE_KEY_CONTENT_HEAD_BYTES)];
    Ok(private_key_header(head)
        || header.split(|byte| *byte == b'\n').any(|line| {
            line.starts_with(b"-----BEGIN ")
                && [b"PRIVATE KEY-----".as_slice(), b"PRIVATE KEY BLOCK-----"]
                    .iter()
                    .any(|end| line.strip_suffix(b"\r").unwrap_or(line).ends_with(end))
        }))
}

fn visible<T>(result: io::Result<T>) -> Result<Option<T>, WeftonError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotADirectory
            ) || error.raw_os_error() == Some(libc::ELOOP) =>
        {
            Ok(None)
        }
        Err(_) => Err(refused("red_list_scan_failed", None)),
    }
}

pub(crate) fn masks(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
) -> Result<Vec<HostMask>, WeftonError> {
    masks_granted(homes, data_dir, other_roots, &[])
}

/// The masks of a launch: only what the sandbox can reach (the system folders,
/// the project, what is put back, wefton's data folder for the binds from it)
/// is matched and walked, so the size of a home or a disk does not matter.
pub(crate) fn masks_in_view(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
    granted: &[String],
    shown: &[PathBuf],
) -> Result<Vec<HostMask>, WeftonError> {
    scan_paths(
        homes,
        Some(data_dir),
        other_roots,
        granted,
        LIMITS,
        None,
        Some(shown),
        &crate::wsl::host_windows_drives(),
        &[],
    )
    .map(|found| found.masks)
}

/// Like `masks`, and keep every `granted` path visible as the active
/// workspace is. A launch binds these paths on purpose (the review scratch
/// directory), so a container mask for their space must not cover them.
pub(crate) fn masks_granted(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
    granted: &[String],
) -> Result<Vec<HostMask>, WeftonError> {
    let drives = crate::wsl::host_windows_drives();
    scan_paths(
        homes,
        Some(data_dir),
        other_roots,
        granted,
        LIMITS,
        None,
        None,
        &drives,
        &[],
    )
    .map(|found| found.masks)
}

#[cfg(test)]
fn masks_with_limits(
    homes: &[String],
    data_dir: &Path,
    other_roots: &[String],
    limits: Limits,
) -> Result<Vec<HostMask>, WeftonError> {
    let drives = crate::wsl::host_windows_drives();
    scan_paths(
        homes,
        Some(data_dir),
        other_roots,
        &[],
        limits,
        None,
        None,
        &drives,
        &[],
    )
    .map(|found| found.masks)
}

/// Check an independently mounted source even if the host-view scan covered it
/// with a coarse home-directory mask. A scan limit here refuses the projection.
/// Whether `source` may be shown to a sandbox: false when the red list covers it, anything
/// above it, or anything below it, or when the region cannot be checked. A source under
/// `/proc`, `/sys` or `/dev` is refused, as is a match the masks cannot name (not UTF-8, a
/// control character): either would otherwise come back empty and allowed.
pub fn projection_allowed(home: &str, data_dir: Option<&Path>, source: &Path) -> bool {
    let drives = crate::wsl::host_windows_drives();
    scan_paths(
        &[home.into()],
        data_dir,
        &[],
        &[],
        LIMITS,
        Some(source),
        None,
        &drives,
        &[],
    )
    .is_ok_and(|found| found.masks.is_empty())
}

/// What one look found at and below `source`: the covers, and the folders
/// that could not be listed (each covered whole). A start looks once and
/// hands this on as a value; nothing is remembered between two starts.
pub(crate) struct Projection {
    pub(crate) masks: Vec<HostMask>,
    pub(crate) unsearched: Vec<PathBuf>,
}

/// The red-list masks at and below `source` (a home tool folder, a single home
/// file, or a folder the leader opens): what a launch must cover when it
/// brings `source` in. `Err` when `source` itself, or anything above it, is
/// refused — the red list wins over every row, after links are resolved — or
/// when the region cannot be checked (too large is left out, not guessed at).
/// A single opening has no scope and judges by content; a launch project
/// root goes through [`projection_masks_scoped`] instead.
pub(crate) fn projection_masks(
    homes: &[String],
    data_dir: Option<&Path>,
    source: &Path,
) -> Result<Projection, WeftonError> {
    projection_masks_scoped(homes, data_dir, source, &[])
}

/// [`projection_masks`] for a launch project root: history below
/// `committed_scope` is not a secret found by its content, the same HEAD
/// set the launch scan shares. Openings never take this path.
pub(crate) fn projection_masks_scoped(
    homes: &[String],
    data_dir: Option<&Path>,
    source: &Path,
    committed_scope: &[PathBuf],
) -> Result<Projection, WeftonError> {
    let drives = crate::wsl::host_windows_drives();
    scan_paths(
        homes,
        data_dir,
        &[],
        &[],
        LIMITS,
        Some(source),
        None,
        &drives,
        committed_scope,
    )
}

/// [`projection_masks`] with every home a launch plans with: what a host
/// copy of a project (a tool server's export of the commit) must cover.
/// The same catalogue, user file and exceptions as a launch, matched
/// against this folder itself.
pub(crate) fn masks_below(
    homes: &[String],
    data_dir: Option<&Path>,
    source: &Path,
) -> Result<Vec<HostMask>, WeftonError> {
    projection_masks(homes, data_dir, source).map(|found| found.masks)
}

#[allow(clippy::too_many_arguments)]
fn scan_paths(
    homes: &[String],
    extension_dir: Option<&Path>,
    other_roots: &[String],
    granted: &[String],
    limits: Limits,
    projection: Option<&Path>,
    view: Option<&[PathBuf]>,
    drives: &[PathBuf],
    committed_scope: &[PathBuf],
) -> Result<Projection, WeftonError> {
    let data_dir = extension_dir.unwrap_or_else(|| Path::new("/var/lib/wefton"));
    if !data_dir
        .to_str()
        .is_some_and(|path| valid_path(path) && path != "/")
    {
        return Err(refused("red_list_target_invalid", None));
    }
    let data_dir = visible(data_dir.canonicalize())?.unwrap_or_else(|| data_dir.to_owned());
    // A path the sandbox cannot reach needs no mask and no walk.
    let system = view
        .map(|_| crate::bwrap_launch::system_paths())
        .transpose()
        .map_err(|_| refused("red_list_scan_failed", None))?
        .unwrap_or_default();
    let in_view = |path: &Path| {
        view.is_none_or(|shown| {
            path.starts_with(&data_dir)
                || shown.iter().any(|root| path.starts_with(root))
                || system.iter().any(|root| path.starts_with(root))
                || other_roots.iter().any(|root| path.starts_with(root))
        })
    };
    let data = data_dir
        .to_str()
        .filter(|path| valid_path(path) && *path != "/")
        .ok_or_else(|| refused("red_list_target_invalid", None))?;
    let real_home = env_path("HOME")
        .filter(|home| homes.contains(home))
        .filter(|_| view.is_none());
    let homes: Vec<_> = homes.iter().map(String::as_str).chain([data]).collect();
    let mut rules = Rules::default();
    for line in CATALOGUE
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let (kind, pattern) = line.split_once(' ').expect("catalogue row");
        rules
            .add(kind, pattern, &homes, data, drives)
            .map_err(|()| refused("red_list_builtin_invalid", None))?;
    }

    let mut user_exceptions = Vec::new();
    let extension = extension_dir
        .map(|_| extension(&data_dir))
        .transpose()?
        .unwrap_or_default();
    for (index, line) in extension.lines().enumerate() {
        if index >= MAX_EXTENSION_LINES {
            return Err(refused("red_list_extension_too_large", Some(index + 1)));
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let invalid = |_| refused("red_list_extension_invalid", Some(index + 1));
        if line.len() > 1024 || line.starts_with('@') {
            return Err(invalid(()));
        }
        if let Some(exception) = line.strip_prefix('!') {
            let mut rule = Rules::default();
            rule.add("E", exception, &homes, data, drives)
                .map_err(invalid)?;
            rules.absorb_any(&rule);
            let broad_rule = CATALOGUE
                .lines()
                .any(|line| line.strip_prefix("B ") == Some(exception));
            user_exceptions.push((
                index + 1,
                broad_rule,
                rule.exceptions.build().map_err(|_| invalid(()))?,
            ));
        } else {
            rules
                .add("U", line, &homes, data, drives)
                .map_err(invalid)?;
        }
    }
    let build = |builder: GlobSetBuilder| {
        builder
            .build()
            .map_err(|_| refused("red_list_glob_limit", None))
    };
    let scope: Vec<PathBuf> = other_roots
        .iter()
        .chain(granted)
        .filter_map(|root| Path::new(root).canonicalize().ok())
        .collect();
    // The committed set of every launch root, one listing per root: history
    // is never a secret found by its content, in any project of the launch.
    // A projection of a single opening carries no scope and judges by
    // content; a project-root projection carries its root.
    let mut committed_roots: Vec<PathBuf> = other_roots
        .iter()
        .chain(granted)
        .filter_map(|root| Path::new(root).canonicalize().ok())
        .chain(
            committed_scope
                .iter()
                .filter_map(|root| root.canonicalize().ok()),
        )
        .collect();
    committed_roots.sort();
    committed_roots.dedup();
    let committed: Vec<(PathBuf, BTreeSet<Vec<u8>>)> = committed_roots
        .into_iter()
        .map(|root| {
            let set = crate::seat_marks::committed(&root);
            (root, set)
        })
        .collect();
    let mut scan = Scan {
        data: data_dir.clone(),
        core: build(rules.core)?,
        broad: build(rules.broad)?,
        exceptions: build(rules.exceptions)?,
        user_core: build(rules.user_core)?,
        router: RuleRouter::build(&rules.any_patterns)?,
        user_exceptions,
        matches: BTreeMap::new(),
        scope,
        committed,
        remaining: limits.entries,
        bytes: 0,
        limits: LIMITS,
        end: projection.map(|_| std::time::Instant::now() + SEARCH_LIMIT),
        unsearched: Vec::new(),
        specials: projection.is_some() || view.is_some(),
        drives: drives.to_vec(),
        thru_tops: true,
    };
    if let Some(source) = projection {
        // A virtual folder cannot be judged by scanning files: its entries are the kernel's,
        // not files with red content to find. Refuse spelled and real paths alike, so a link
        // at an ordinary path cannot smuggle one in.
        let real = source
            .canonicalize()
            .unwrap_or_else(|_| source.to_path_buf());
        if ["/proc", "/sys", "/dev"]
            .iter()
            .any(|root| source.starts_with(root) || real.starts_with(root))
        {
            return Err(refused("red_list_unjudgeable", None));
        }
        for ancestor in source.ancestors() {
            if scan.denied(ancestor)? {
                return Err(refused("red_list_projection_denied", None));
            }
        }
        return match scan.region(source, None) {
            Ok(_) => Ok(collect(scan)),
            Err(mut error) => {
                // How far the search came, for the sentence to the leader.
                let hidden = scan.matches.len();
                let searched = limits.entries - scan.remaining;
                for (name, count) in [("hidden", hidden), ("searched", searched)] {
                    let count = JsonNumber::Unsigned(count as u64);
                    error.details.insert(name.into(), JsonValue::Number(count));
                }
                Err(error)
            }
        };
    }
    // Establish the space container masks first so ordinary traversal never
    // counts inactive worktrees or review copies against the launch budget.
    for name in ["worktrees", "review-copies"] {
        scan.direct(&data_dir.join(name))?;
    }
    for path in &rules.direct {
        if !scan.covered(path) && in_view(path) {
            scan.direct(path)?;
        }
    }
    // The real homes, project roots and data directory are the recursive search roots.
    // A passwd entry with home "/" is not permission to crawl the entire machine.
    let runtime_store = data_dir.join("runtimes");
    let explicit_roots: BTreeSet<_> = [data]
        .into_iter()
        .chain(real_home.as_deref())
        .chain(other_roots.iter().map(String::as_str))
        .chain(
            view.into_iter()
                .flat_map(|shown| shown.iter().filter_map(|path| path.to_str())),
        )
        .filter(|root| valid_path(root) && *root != "/")
        .map(PathBuf::from)
        .chain([runtime_store])
        .collect();
    rules.roots.extend(explicit_roots.iter().cloned());
    let mut visited = Vec::<PathBuf>::new();
    for root in rules.roots {
        let covered_by_scan = visited.iter().any(|parent| root.starts_with(parent))
            && visible(root.canonicalize())?.as_ref() == Some(&root)
            && top_depth(&scan.data, &root).is_none_or(|depth| depth <= 1);
        let scoped = explicit_roots.iter().any(|scope| root.starts_with(scope));
        if in_view(&root) && !covered_by_scan && scan.region(&root, scoped.then_some(limits))? {
            visited.push(root);
        }
    }
    Ok(collect(scan))
}

fn collect(scan: Scan) -> Projection {
    Projection {
        masks: scan
            .matches
            .into_iter()
            .map(|(path, directory)| HostMask {
                path,
                directory,
                from: None,
            })
            .collect(),
        unsearched: scan.unsearched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scratch::Scratch;
    use std::os::unix::fs::symlink;

    /// Every search looks again: nothing is remembered between two starts,
    /// so every change that could matter shows at once, with no settling.
    #[test]
    fn a_search_looks_again_each_time() {
        let dir = Scratch::new("look-again").unwrap();
        let root = dir.canonicalize().unwrap();
        let (data, folder) = (root.join("data"), root.join("opened/deep"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.pem"), "public").unwrap();
        let hidden = || {
            projection_masks(&[], Some(&data), &root.join("opened"))
                .unwrap()
                .masks
                .len()
        };
        assert_eq!((hidden(), hidden()), (0, 0));
        let private = concat!("-----BEGIN ", "PRIVATE KEY-----\n");
        fs::write(folder.join("a.pem"), private).unwrap();
        assert_eq!((hidden(), hidden()), (1, 1));
        fs::write(folder.join(".env"), "").unwrap();
        assert_eq!((hidden(), hidden()), (2, 2));
        fs::write(data.join("red-list.txt"), "mine.csv\n").unwrap();
        fs::write(folder.join("mine.csv"), "").unwrap();
        assert_eq!(hidden(), 3);
    }

    // A private key under a harmless name hides like a
    // secret name. History (.git) and big files stay as they are.
    #[test]
    fn innocent_name_with_key_content_hides_like_a_secret_name() {
        let dir = Scratch::new("content-key").unwrap();
        let root = dir.canonicalize().unwrap();
        let (data, folder) = (root.join("data"), root.join("project"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&folder).unwrap();
        let key = concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n");
        fs::write(folder.join("notes.txt"), key).unwrap();
        fs::write(folder.join("plain.txt"), "plain words\n").unwrap();
        fs::create_dir_all(folder.join(".git/objects")).unwrap();
        fs::write(folder.join(".git/objects/x"), key).unwrap();
        let mut big = vec![b'x'; 17 * 1024];
        big[..key.len()].copy_from_slice(key.as_bytes());
        fs::write(folder.join("big.txt"), big).unwrap();
        let masks = projection_masks(&[], Some(&data), &root.join("project"))
            .unwrap()
            .masks;
        assert!(
            includes(&masks, &folder.join("notes.txt")),
            "key content hides whatever it is called"
        );
        assert!(
            !includes(&masks, &folder.join("plain.txt")),
            "plain content stays"
        );
        assert!(
            !includes(&masks, &folder.join(".git/objects/x")),
            "history stays as it is"
        );
        assert!(
            !includes(&masks, &folder.join("big.txt")),
            "files past 16 KiB are not opened"
        );
    }

    /// Forget every remembered look: the cost test below starts cold even
    /// when other tests in this process looked first.
    fn content_forget_for_test() {
        crate::content_seen::forget_for_test();
    }

    // What the budget protects, in counts that hold
    // on any host, however busy: the first look over a 40,000-file project
    // opens each file once and reads only its head; the second look opens
    // nothing and answers every file from memory. Wall time prints for the
    // record only and asserts nothing.
    #[test]
    fn content_look_cost_stays_within_budget_on_forty_thousand_files() {
        use crate::red_list_rules::PRIVATE_KEY_CONTENT_HEAD_BYTES;
        use std::time::Instant;
        let _big_scan = crate::content_seen::big_scan_lock_for_test();
        content_forget_for_test();
        reset_content_look_counts_for_test();
        let dir = Scratch::new_system("content-perf").unwrap();
        let root = dir.canonicalize().unwrap();
        let (data, folder) = (root.join("data"), root.join("project"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&folder).unwrap();
        for n in 0..40_000 {
            // Half the files are bigger than one head: a look that reads
            // whole files instead of heads shows in the byte count.
            let body: Vec<u8> = if n % 2 == 0 {
                vec![b'x'; 4096]
            } else {
                b"plain words\n".to_vec()
            };
            fs::write(folder.join(format!("f{n:05}.txt")), body).unwrap();
        }
        let key = concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n");
        fs::write(folder.join("key-copy.txt"), key).unwrap();
        let key_copy = folder.join("key-copy.txt");
        let files: Vec<PathBuf> = (0..40_000)
            .map(|n| folder.join(format!("f{n:05}.txt")))
            .chain(std::iter::once(key_copy.clone()))
            .collect();
        let start = Instant::now();
        for file in &files {
            assert!(!content_key(file).unwrap() || file == &key_copy);
        }
        let cold = start.elapsed();
        let cold_counts = content_look_counts_for_test();
        assert_eq!(
            cold_counts.hits, 0,
            "cold look answers nothing from memory: {cold_counts:?}"
        );
        assert_eq!(
            cold_counts.opens,
            files.len() as u64,
            "cold look opens each file once: {cold_counts:?}"
        );
        assert!(
            cold_counts.bytes <= files.len() as u64 * PRIVATE_KEY_CONTENT_HEAD_BYTES as u64,
            "cold look reads at most one head per file: {cold_counts:?}"
        );
        reset_content_look_counts_for_test();
        let start = Instant::now();
        for file in &files {
            assert!(!content_key(file).unwrap() || file == &key_copy);
        }
        let warm = start.elapsed();
        let warm_counts = content_look_counts_for_test();
        assert_eq!(
            warm_counts.opens, 0,
            "second look opens nothing: {warm_counts:?}"
        );
        assert_eq!(
            warm_counts.bytes, 0,
            "second look reads nothing: {warm_counts:?}"
        );
        assert_eq!(
            warm_counts.hits,
            files.len() as u64,
            "second look answers every file from memory: {warm_counts:?}"
        );
        println!(
            "content look over {} files: cold {cold:?} ({cold_counts:?}), warm {warm:?} ({warm_counts:?})",
            files.len()
        );
        // And the whole projection still masks the key on a tree this size.
        for masks in [
            projection_masks(&[], Some(&data), &root.join("project")).unwrap(),
            projection_masks(&[], Some(&data), &root.join("project")).unwrap(),
        ] {
            assert!(includes(&masks.masks, &folder.join("key-copy.txt")));
        }
    }

    fn includes(masks: &[HostMask], path: &Path) -> bool {
        masks
            .iter()
            .any(|mask| mask.path == path || (mask.directory && path.starts_with(&mask.path)))
    }

    /// Thousands of siblings with a red file each below the growing tops:
    /// no mask lists them, so the limit is never reached; the scope roots
    /// themselves still list their own red paths exactly as before.
    #[test]
    fn masktwo_siblings_below_tops_are_never_listed_at_scale() {
        let dir = Scratch::new("masktwo-scale").unwrap();
        let data = dir.join("data");
        let active = data.join("worktrees/active");
        fs::create_dir_all(&active).unwrap();
        fs::write(active.join("secret.env"), b"fixture").unwrap();
        for n in 0..1400 {
            for top in ["agent-state", "worktrees", "review-copies"] {
                let old = data.join(format!("{top}/old-{n:04}"));
                fs::create_dir_all(&old).unwrap();
                fs::write(old.join("keys.env"), b"fixture").unwrap();
            }
        }
        fs::create_dir_all(data.join("runtimes")).unwrap();
        let masks = masks(&[], &data, &[active.to_str().unwrap().into()]).unwrap();
        assert!(masks.len() < 200, "masks={}", masks.len());
        assert!(includes(&masks, &active.join("secret.env")));
        // No mask stands strictly below a growing top except inside the
        // scope itself. (A top holding no scope stays covered whole with one
        // mask, exactly as today; that cover is the top itself, not a list.)
        for mask in &masks {
            for top in ["agent-state", "worktrees", "review-copies"] {
                assert!(
                    !(mask.path.starts_with(data.join(top))
                        && mask.path != data.join(top)
                        && !mask.path.starts_with(&active)),
                    "sibling listed: {mask:?}"
                );
            }
        }
        for top in ["agent-state", "worktrees", "review-copies"] {
            assert!(growing_tops(&data).contains(&data.join(top)));
        }
    }

    /// The scope is a growing top itself: the top stays covered whole with
    /// one mask, exactly as today; no sibling is opened or listed.
    #[test]
    fn masktwo_scope_equal_to_top_covers_it_whole() {
        let dir = Scratch::new("masktwo-scope-top").unwrap();
        let data = dir.join("data");
        let top = data.join("worktrees");
        fs::create_dir_all(top.join("old-0001")).unwrap();
        fs::write(top.join("old-0001/keys.env"), b"fixture").unwrap();
        fs::create_dir_all(data.join("runtimes")).unwrap();
        let masks = masks(&[], &data, &[top.to_str().unwrap().into()]).unwrap();
        assert!(
            masks.iter().any(|mask| mask.path == top && mask.directory),
            "{masks:?}"
        );
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path != top && mask.path.starts_with(&top)),
            "no sibling listed: {masks:?}"
        );
    }

    /// A red folder with a red file inside an opened worktree lists only
    /// the folder: the inner file is never a second mask, so the mount that
    /// covers the folder is never followed by a file cover inside it.
    #[test]
    fn masktwo_nested_red_dir_lists_only_the_dir() {
        let dir = Scratch::new("masktwo-nested").unwrap();
        let data = dir.join("data");
        let active = data.join("worktrees/active");
        fs::create_dir_all(active.join(".vercel")).unwrap();
        fs::write(active.join(".vercel/secret.env"), b"fixture").unwrap();
        fs::create_dir_all(data.join("runtimes")).unwrap();
        let masks = masks(&[], &data, &[active.to_str().unwrap().into()]).unwrap();
        assert!(includes(&masks, &active.join(".vercel")));
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path == active.join(".vercel/secret.env")),
            "{masks:?}"
        );
    }

    /// A projection that starts below a growing top lists everything in it,
    /// exactly as today: the skip only applies when walking in from above.
    /// (Below a denied top the ancestors refuse first, as today.)
    #[test]
    fn masktwo_projection_below_top_lists_inner_reds() {
        let dir = Scratch::new("masktwo-projection").unwrap();
        let data = dir.join("data");
        let sibling = data.join("agent-state/old-0001");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("keys.env"), b"fixture").unwrap();
        let found = masks_below(&[], Some(&data), &sibling).unwrap();
        assert!(includes(&found, &sibling.join("keys.env")));
        let denied = data.join("worktrees/old-0001");
        fs::create_dir_all(&denied).unwrap();
        assert!(masks_below(&[], Some(&data), &denied).is_err());
    }

    /// The router must match exactly what the flat union of the same
    /// patterns matches: no miss (unsound), no extra (wasted slow path).
    /// Checked over pattern-derived candidates, tricky fixed paths, and
    /// seeded-random paths, against the catalogue's real expansion plus
    /// hostile shapes.
    #[test]
    fn router_matches_exactly_what_the_union_matches() {
        use crate::red_list_rules::{CATALOGUE, Rules};
        let mut rules = Rules::default();
        for line in CATALOGUE
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
        {
            let (kind, pattern) = line.split_once(' ').expect("catalogue row");
            rules.add(kind, pattern, &["/tmp"], "/tmp", &[]).unwrap();
        }
        let mut patterns = rules.any_patterns.clone();
        patterns.extend(
            [
                "/a/**",
                "/a/",
                "/root",
                "/",
                "**",
                "**/",
                "**/**",
                "**/a/**/b",
                "**/x",
                "**/{foo/bar,baz}",
                "/tmp/x*",
                "/e/*.foo",
                "/e/?",
                "/q/{b,c}",
                "/q/{b,c}/d",
                "/w/*",
                "rel/path",
                "plain",
                "**.pem",
                "*",
                "/non-ascii/é",
                "**/é",
                "/sp ace/x",
                "/a//b",
                "/a/./b",
                "/trail/",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        let mut built = GlobSetBuilder::new();
        for pattern in &patterns {
            built.add(crate::red_list_rules::glob(pattern).unwrap());
        }
        let flat = built.build().unwrap();
        let router = RuleRouter::build(&patterns).unwrap();
        let mut paths: Vec<String> = Vec::new();
        // Derived candidates: each meta shape replaced a few ways, at a
        // few depths, with parents and near misses.
        for pattern in &patterns {
            for star in ["", "q", "qq", "d/e"] {
                let mut candidate = String::with_capacity(pattern.len() + 4);
                let mut rest = pattern.as_str();
                while let Some(at) = rest.find("**") {
                    candidate.push_str(&rest[..at]);
                    candidate.push_str(star);
                    rest = &rest[at + 2..];
                }
                candidate.push_str(rest);
                // Single-character metas turn in one pass (`star` holds no
                // meta, so the order against the `**` above is free).
                let mut candidate: String = candidate
                    .chars()
                    .map(|char| match char {
                        '*' | '?' => 'q',
                        _ => char,
                    })
                    .collect();
                // One `{a,b}` alternative at a time; the rest stay literal
                // (a literal `{` matches nothing, which is the point: the
                // router must agree with the union on those too).
                while let Some(start) = candidate.find('{')
                    && let Some(end) = candidate[start..].find('}')
                {
                    let end = start + end;
                    let choices: Vec<&str> = candidate[start + 1..end].split(',').collect();
                    let choice = choices[paths.len() % choices.len()].to_owned();
                    candidate.replace_range(start..=end, &choice);
                }
                for candidate in [
                    candidate.clone(),
                    format!("/pre/{candidate}"),
                    format!("{candidate}/post"),
                ] {
                    if paths.len() < 6000 {
                        paths.push(candidate);
                    }
                }
                if let Some((parent, _)) = pattern.rsplit_once('/') {
                    paths.push(parent.to_owned());
                }
            }
        }
        paths.extend(
            [
                "/",
                "/a",
                "/a/",
                "rel",
                "x",
                "/auth.json",
                "/x/auth.json",
                "/x/y/auth.json",
                "/tmp/.aws",
                "/tmp/.aws/f",
                "/root",
                "/rooted",
                "/etc/x",
                "/e/x.foo",
                "/e/.foo",
                "/trail",
                "/trail/x",
                "/é",
                "/x/é",
                "/x/y/é",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        // Seeded-random paths: deterministic, no dependency.
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        let parts = [
            "a",
            "b",
            "tmp",
            ".aws",
            "x",
            "auth.json",
            ".env",
            "f",
            "config",
            "q",
            "é",
            "*",
            "?",
            "{a,b}",
            "**",
            "",
            " ",
            ".foo",
        ];
        for _ in 0..2000 {
            let depth = 1 + next(5);
            let mut path = if next(10) > 0 {
                String::from("/")
            } else {
                String::new()
            };
            for n in 0..depth {
                if n > 0 {
                    path.push('/');
                }
                path.push_str(parts[next(parts.len())]);
            }
            if next(20) == 0 {
                path.push('/');
            }
            paths.push(path);
        }
        let mut checked = 0;
        for path in &paths {
            assert_eq!(
                router.is_match(path),
                flat.is_match(path),
                "router disagrees on {path:?}"
            );
            checked += 1;
        }
        assert!(checked > 7000, "battery too small: {checked}");
    }

    // A `**/` brace pattern with `/` inside floats
    // whole instead of failing the load, and a bare name matches the
    // `**/name` rules like the flat union does.
    #[test]
    fn router_braces_with_slash_float_and_relative_paths_match() {
        let patterns = ["**/{foo/bar,baz}", "**/x", "**/a/b"]
            .iter()
            .map(|pattern| pattern.to_string())
            .collect::<Vec<_>>();
        let mut built = GlobSetBuilder::new();
        for pattern in &patterns {
            built.add(crate::red_list_rules::glob(pattern).unwrap());
        }
        let flat = built.build().unwrap();
        let router = RuleRouter::build(&patterns).unwrap();
        for path in [
            "x",
            "y",
            "foo/bar",
            "baz",
            "/a/foo/bar",
            "/a/baz",
            "/a/foo",
            "/a/x",
            "/a/b",
            "a/b",
            "/q/a/b",
        ] {
            assert_eq!(
                router.is_match(path),
                flat.is_match(path),
                "router disagrees on {path:?}"
            );
        }
        assert!(router.is_match("x"));
        assert!(router.is_match("/a/foo/bar"));
        assert!(router.is_match("/a/baz"));
        assert!(!router.is_match("y"));
    }

    fn git_run(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    // The workspace scan shares the project
    // walk's HEAD set. Committed keys stay readable whatever they are
    // called; staged-but-uncommitted ones still hide; a name the person
    // listed stays hidden, committed or not.
    #[test]
    fn workspace_scan_shares_the_head_set_with_the_project_walk() {
        let dir = Scratch::new("head-set").unwrap();
        let root = dir.canonicalize().unwrap();
        let (data, project) = (root.join("data"), root.join("project"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(project.join("tests")).unwrap();
        let key = concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n");
        fs::write(project.join("tests/fixture-key.txt"), key).unwrap();
        fs::write(project.join("tests/fixture-key.pem"), key).unwrap();
        fs::write(project.join("listed.txt"), key).unwrap();
        git_run(&project, &["init", "-q", "--initial-branch=main"]);
        git_run(&project, &["add", "-A"]);
        git_run(
            &project,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "base",
            ],
        );
        fs::write(project.join("fresh.txt"), key).unwrap();
        fs::write(project.join("staged.txt"), key).unwrap();
        git_run(&project, &["add", "staged.txt"]);
        fs::write(
            data.join("red-list.txt"),
            format!("{}\n", project.join("listed.txt").display()),
        )
        .unwrap();
        let masks =
            masks_granted(&[], &data, &[project.to_str().unwrap().to_owned()], &[]).unwrap();
        for (name, hidden) in [
            ("tests/fixture-key.txt", false),
            ("tests/fixture-key.pem", false),
            ("fresh.txt", true),
            ("staged.txt", true),
            ("listed.txt", true),
        ] {
            assert_eq!(
                includes(&masks, &project.join(name)),
                hidden,
                "{name}: {masks:?}"
            );
        }
    }

    // The launch view judges a project root outside
    // the data folder with the same HEAD set the launch scan shares, so
    // committed fixture keys stay readable instead of masked with
    // `/dev/null`. Uncommitted keys still hide.
    #[test]
    fn project_outside_data_dir_keeps_committed_fixture_keys_readable() {
        let dir = Scratch::new("head-set-outside").unwrap();
        let root = dir.canonicalize().unwrap();
        let (data, project) = (root.join("data"), root.join("project"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(project.join("tests")).unwrap();
        let key = concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n");
        fs::write(project.join("tests/fixture-key.txt"), key).unwrap();
        fs::write(project.join("tests/fixture-key.pem"), key).unwrap();
        git_run(&project, &["init", "-q", "--initial-branch=main"]);
        git_run(&project, &["add", "-A"]);
        git_run(
            &project,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "base",
            ],
        );
        fs::write(project.join("fresh.txt"), key).unwrap();
        let masks = crate::host_inventory::view_without_homes(
            &[],
            &data,
            &[project.to_str().unwrap().to_owned()],
            &[],
            &[],
            Vec::new(),
        )
        .unwrap();
        // Covers only: the view also lists put-back markers (`from` set)
        // for shown roots, which hide nothing.
        let covers: Vec<HostMask> = masks
            .into_iter()
            .filter(|mask| mask.from.is_none())
            .collect();
        for (name, hidden) in [
            ("tests/fixture-key.txt", false),
            ("tests/fixture-key.pem", false),
            ("fresh.txt", true),
        ] {
            assert_eq!(
                includes(&covers, &project.join(name)),
                hidden,
                "{name}: {covers:?}"
            );
        }
    }

    // Every launch root shares the HEAD set, not just
    // the first: a committed fixture key in the second project stays
    // readable too.
    #[test]
    fn every_launch_root_shares_the_head_set_not_just_the_first() {
        let dir = Scratch::new("head-set-roots").unwrap();
        let root = dir.canonicalize().unwrap();
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        let key = concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n");
        let mut roots = Vec::new();
        for name in ["first", "second"] {
            let project = root.join(name);
            fs::create_dir_all(&project).unwrap();
            fs::write(project.join("fixture-key.txt"), key).unwrap();
            git_run(&project, &["init", "-q", "--initial-branch=main"]);
            git_run(&project, &["add", "-A"]);
            git_run(
                &project,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    "base",
                ],
            );
            fs::write(project.join("fresh.txt"), key).unwrap();
            roots.push(project.to_str().unwrap().to_owned());
        }
        let masks = masks_granted(&[], &data, &roots, &[]).unwrap();
        for name in ["first", "second"] {
            let project = root.join(name);
            assert!(
                !includes(&masks, &project.join("fixture-key.txt")),
                "{name} committed key stays readable: {masks:?}"
            );
            assert!(
                includes(&masks, &project.join("fresh.txt")),
                "{name} fresh key still hides: {masks:?}"
            );
        }
    }

    #[test]
    fn d04_r1_oversized_data_keeps_active_scope_and_d05_controls() {
        let dir = Scratch::new("d04-budget").unwrap();
        let data = dir.join("data");
        let active = data.join("worktrees/active/worker");
        let inactive = data.join("worktrees/other/worker");
        let archive = data.join("archive");
        for path in [&active, &inactive, &archive] {
            fs::create_dir_all(path).unwrap();
        }
        for n in 0..64 {
            for path in [&archive, &inactive] {
                fs::write(path.join(format!("{n}.env")), b"fixture").unwrap();
            }
        }
        for name in ["wefton.db", "authority.json"] {
            fs::write(data.join(name), b"fixture").unwrap();
        }
        fs::write(active.join("credentials.json"), b"fixture").unwrap();

        fs::create_dir_all(archive.join("deep/nested/path")).unwrap();
        fs::create_dir_all(data.join("runtimes")).unwrap();
        fs::write(data.join("runtimes/credentials.json"), b"fixture").unwrap();
        for budget in [
            Limits {
                entries: 24,
                ..LIMITS
            },
            Limits { depth: 3, ..LIMITS },
            Limits {
                masks: 12,
                ..LIMITS
            },
            Limits {
                bytes: 1300,
                ..LIMITS
            },
        ] {
            let masks =
                masks_with_limits(&[], &data, &[active.to_str().unwrap().into()], budget).unwrap();
            assert!(includes(&masks, &archive.join("63.env")));
            // The inactive sibling stands below a growing top: no mask lists
            // it; the top cover hides it where it can be reached.
            assert!(!includes(&masks, &inactive.join("63.env")));
            assert!(growing_tops(&data).contains(&data.join("worktrees")));
            assert!(includes(&masks, &active.join("credentials.json")));
            assert!(includes(&masks, &data.join("runtimes/credentials.json")));
            for keep in [
                &data,
                &active,
                &data.join("wefton.db"),
                &data.join("authority.json"),
                &data.join("runtimes"),
            ] {
                assert!(!includes(&masks, keep), "preserved scope was masked");
            }
        }
    }

    #[test]
    fn d04_r1_link_names_cannot_mask_unrelated_targets() {
        let dir = Scratch::new("d04-links").unwrap();
        let data = dir.join("data");
        let work = dir.join("work");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(work.join("credentials.json"), b"fixture").unwrap();
        for (target, alias) in [
            (Path::new("/usr"), "a.env"),
            (Path::new("/"), "b.env"),
            (&data, "c.env"),
            (&work, "d.env"),
            (&work.join("credentials.json"), "innocent"),
        ] {
            symlink(target, data.join(alias)).unwrap();
        }
        let masks = masks(&[], &data, &[]).unwrap();
        for path in [Path::new("/usr"), Path::new("/"), &data, &work] {
            assert!(!includes(&masks, path), "symbolic link retargeted a mask");
        }
        assert!(includes(&masks, &work.join("credentials.json")));
    }

    #[test]
    fn rescan_drops_mask_target_removed_after_inventory() {
        // A retry re-runs the inventory, so a mask for a file another process
        // removed in between must be gone: guarding a nonexistent path would
        // fail the setup bind while protecting nothing.
        let dir = Scratch::new("d04-rescan").unwrap();
        let data = dir.join("data");
        let sibling = data.join("sibling");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("credentials.lock"), b"fixture").unwrap();
        let before = masks(&[], &data, &[]).unwrap();
        assert!(
            includes(&before, &sibling.join("credentials.lock")),
            "inventory must mask the live lock file"
        );
        fs::remove_dir_all(&sibling).unwrap();
        let after = masks(&[], &data, &[]).unwrap();
        assert!(
            !includes(&after, &sibling.join("credentials.lock")),
            "a fresh inventory must drop the removed mask target"
        );
    }

    #[test]
    fn d04_r1_virtual_history_and_data_ancestor_can_launch() {
        let dir = Scratch::new("d04-ancestor").unwrap();
        let home = dir.join("home");
        let data = home.join(".local/share/wefton");
        fs::create_dir_all(&data).unwrap();
        fs::write(home.join("private"), b"fixture").unwrap();
        fs::write(data.join("authority.json"), b"fixture").unwrap();
        symlink("/dev/null", data.join(".mysql_history")).unwrap();
        fs::write(
            data.join("red-list.txt"),
            format!("{}/**\n/dev/null\n", home.display()),
        )
        .unwrap();

        let masks = masks(&[], &data, &[]).unwrap();
        assert!(includes(&masks, &home.join("private")));
        for path in [
            &home,
            &data,
            &data.join("authority.json"),
            Path::new("/dev/null"),
        ] {
            assert!(!includes(&masks, path));
        }
    }

    #[test]
    fn drive_entry_masks_without_regard_to_case() {
        // A fake Windows drive mount: the typed entry and the visited
        // paths fold to the same spelling before matching. The files use
        // lowercase names because the folded rule must resolve while
        // traversing; on a real (case-insensitive) drive any case resolves.
        let dir = Scratch::new("wsl-drive-scan").unwrap();
        let data = dir.join("data");
        let drive = dir.join("mnt-d");
        fs::create_dir(&data).unwrap();
        fs::create_dir_all(drive.join("secret")).unwrap();
        fs::write(drive.join("secret/token.txt"), b"fixture").unwrap();
        fs::create_dir_all(drive.join("keys")).unwrap();
        fs::write(drive.join("keys/note.txt"), b"fixture").unwrap();
        let label = "RSA PRIVATE KEY";
        fs::write(
            drive.join("keys/A.PEM"),
            format!("-----BEGIN {label}-----\nfixture\n"),
        )
        .unwrap();
        fs::create_dir_all(dir.join("plain")).unwrap();
        fs::write(dir.join("plain/other.txt"), b"fixture").unwrap();
        let typed = |path: &Path| path.display().to_string().to_uppercase();
        fs::write(
            data.join("red-list.txt"),
            format!(
                "{}\n{}/keys/*.TXT\n",
                typed(&drive.join("secret")),
                typed(&drive)
            ),
        )
        .unwrap();
        let masks = scan_paths(
            &[],
            Some(&data),
            &[],
            &[],
            LIMITS,
            None,
            None,
            std::slice::from_ref(&drive),
            &[],
        )
        .unwrap()
        .masks;
        for file in ["secret/token.txt", "keys/note.txt", "keys/A.PEM"] {
            assert!(
                includes(&masks, &drive.join(file)),
                "folded drive rules must hide {file}: {masks:?}"
            );
        }
        // The same wrong-case spelling off the drive hides nothing.
        fs::write(
            data.join("red-list.txt"),
            format!("{}\n", typed(&dir.join("plain"))),
        )
        .unwrap();
        let masks = scan_paths(
            &[],
            Some(&data),
            &[],
            &[],
            LIMITS,
            None,
            None,
            std::slice::from_ref(&drive),
            &[],
        )
        .unwrap()
        .masks;
        assert!(
            !includes(&masks, &dir.join("plain/other.txt")),
            "off-drive case still counts: {masks:?}"
        );
    }

    #[test]
    fn d04_r1_public_trust_bundles_are_not_masked_by_extension() {
        let dir = Scratch::new("d04-trust").unwrap();
        let packages = dir.join("venv/lib/certifi");
        fs::create_dir_all(&packages).unwrap();
        for (name, label) in [
            ("cacert.pem", "CERTIFICATE"),
            ("certificate.key", "CERTIFICATE"),
            ("user.pem", "RSA PRIVATE KEY"),
            ("user.key", "ENCRYPTED PRIVATE KEY"),
            ("user.asc", "PGP PRIVATE KEY BLOCK"),
        ] {
            fs::write(
                packages.join(name),
                format!("-----BEGIN {label}-----\nfixture\n"),
            )
            .unwrap();
        }
        let masks = masks(&[], &dir, &[]).unwrap();
        assert!(!includes(&masks, &packages.join("cacert.pem")));
        assert!(!includes(&masks, &packages.join("certificate.key")));
        for file in ["user.pem", "user.key", "user.asc"] {
            assert!(includes(&masks, &packages.join(file)));
        }
    }

    // The broad `.pem`/`.key`/`.asc` rules consult the
    // one header matcher, so renaming a key file changes nothing: age,
    // BOM-prefixed PEM and PuTTY keys hide under those extensions too,
    // while trust bundles stay readable.
    #[test]
    fn broad_key_extensions_consult_the_one_header_matcher() {
        let dir = Scratch::new("broad-header").unwrap();
        // Not `keys`: `@data/keys` is red by name in the catalogue.
        let folder = dir.join("bundles");
        fs::create_dir_all(&folder).unwrap();
        // Split like every other fixture: no whole key header stands in
        // this source (the release leak-scan forbids it).
        const BEGIN: &str = "-----BEGIN ";
        const PRIVATE: &str = "PRIVATE KEY-----\n";
        let age = concat!(
            "# created: 2026-12-29T00:00:00Z\n",
            "# public key: age1example0000000000000000000000000000000000000000\n",
            "AGE-SECRET-KEY-",
            "1EXAMPLE0000000000000000000000000000000000000000\n",
        );
        let bom: Vec<u8> = [b"\xef\xbb\xbf".as_slice(), BEGIN.as_bytes()].concat();
        let files: &[(&str, Vec<u8>)] = &[
            ("backup.key", age.as_bytes().to_vec()),
            ("bom.pem", [bom, format!("{PRIVATE}body\n").into_bytes()].concat()),
            (
                "putty.key",
                "PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\n"
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "ecparam.pem",
                format!(
                    "{BEGIN}EC PARAMETERS-----\nBgUrgQQAAaE=\n-----END EC PARAMETERS-----\n{BEGIN}EC {PRIVATE}body\n"
                )
                .into_bytes(),
            ),
            (
                "user.asc",
                concat!("-----BEGIN PGP PRIVATE", " KEY BLOCK-----\nbody\n")
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "cacert.pem",
                format!("{BEGIN}CERTIFICATE-----\nbody\n").into_bytes(),
            ),
        ];
        for (name, body) in files {
            fs::write(folder.join(name), body).unwrap();
        }
        let masks = masks(&[], &dir, &[]).unwrap();
        for name in [
            "backup.key",
            "bom.pem",
            "putty.key",
            "ecparam.pem",
            "user.asc",
        ] {
            assert!(
                includes(&masks, &folder.join(name)),
                "a key hides whatever it is called: {name}: {masks:?}"
            );
        }
        assert!(
            !includes(&masks, &folder.join("cacert.pem")),
            "a trust bundle stays readable: {masks:?}"
        );
    }

    #[test]
    fn user_red_entry_masks_path_and_wins_over_user_exception() {
        let dir = Scratch::new("user-red-entry").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        let project = dir.join("projB");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("readme.txt"), b"fixture").unwrap();
        fs::write(
            data.join("red-list.txt"),
            format!("{}/**\n!{}/**\n", project.display(), project.display()),
        )
        .unwrap();
        let masks = masks(&[], &data, &[]).unwrap();
        assert!(
            includes(&masks, &project.join("readme.txt")),
            "user-added entry must mask the project despite the user exception"
        );
        assert!(
            includes(&masks, &project),
            "the project root itself is masked with its subtree"
        );
    }

    #[test]
    fn user_exception_against_builtin_core_still_refuses_launch() {
        let dir = Scratch::new("user-exception-core").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("id_rsa"), b"fixture").unwrap();
        fs::write(data.join("red-list.txt"), "!**/id_rsa\n").unwrap();
        let error = masks(&[], &data, &[]).expect_err("core exception must refuse");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_core_exception".into())),
            "{error:?}"
        );
    }

    #[test]
    fn d04_r1_other_workers_and_review_copies_are_hidden() {
        let dir = Scratch::new("d04-spaces").unwrap();
        let active = dir.join("worktrees/active/worker");
        let older = dir.join("worktrees/other/worker");
        let review = dir.join("review-copies/review");
        for path in [&active, &older, &review] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("brief"), b"fixture").unwrap();
        }
        fs::write(active.join("credentials.json"), b"fixture").unwrap();
        let scopes = [
            active.to_str().unwrap().to_owned(),
            older.to_str().unwrap().to_owned(),
        ];
        let masks = masks(&[], &dir, &scopes).unwrap();
        // The other worker is a sibling below a growing top with the scope
        // beside it: never listed. The review top holds no scope, so it stays
        // covered whole with one mask, exactly as today.
        assert!(!includes(&masks, &older.join("brief")));
        assert!(
            masks
                .iter()
                .any(|mask| mask.path == dir.join("review-copies") && mask.directory),
            "{masks:?}"
        );
        assert!(!masks.iter().any(|mask| mask.path == review));
        assert!(!includes(&masks, &active.join("brief")));
        assert!(includes(&masks, &active.join("credentials.json")));
        for top in ["worktrees", "review-copies"] {
            assert!(growing_tops(&dir).contains(&dir.join(top)));
        }
    }
    /// RU3: a review launch binds `<envelope>/scratch/files` as the guest `/tmp`.
    /// The envelope's `scratch` sits in the `review-copies` space, so without a
    /// grant the space mask covers it and the mount plan puts an empty read-only
    /// tmpfs over the bind: the outer boundary check never sees a writable
    /// `/tmp` and the launch is refused as `outer_bubblewrap_unverified`.
    fn review_layout(name: &str) -> (Scratch, PathBuf, PathBuf) {
        let dir = Scratch::new(name).unwrap();
        let copy = dir.join("review-copies/env/work/files");
        let scratch = dir.join("review-copies/env/scratch/files");
        let other = dir.join("review-copies/other/scratch/files");
        for path in [&copy, &scratch, &other] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("brief"), b"fixture").unwrap();
        }
        (dir, copy, scratch)
    }

    fn tmp_over_scratch(masks: &[HostMask], copy: &Path, scratch: &Path) -> Vec<String> {
        use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
        use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
        let plans = masks
            .iter()
            .map(|mask| MountPlanEntry {
                source: String::new(),
                target: format!("/host{}", mask.path.display()),
                access: if mask.directory {
                    MountAccess::MaskDirectory
                } else {
                    MountAccess::MaskFile
                },
                alias: None,
            })
            .collect::<Vec<_>>();
        let bind = LinuxBind {
            source_identity: scratch.to_string_lossy().into_owned(),
            source: scratch.to_path_buf(),
            destination: "/tmp".into(),
            access: LinuxMountAccess::ReadWrite,
        };
        crate::bwrap_launch::scoped_mounts(
            copy,
            Some(crate::bwrap_launch::HostView::new(
                &plans,
                None,
                &std::env::temp_dir(),
            )),
            Path::new("/bin/true"),
            true,
            &[&bind],
            Path::new("/work"),
        )
        .unwrap()
    }

    fn scratch_bind_is_overmounted(args: &[String], scratch: &Path) -> bool {
        let at = args
            .windows(3)
            .position(|w| w[0] == "--bind" && Path::new(&w[1]) == scratch && w[2] == "/tmp")
            .expect("scratch bind");
        args[at + 3..]
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == "/tmp")
    }

    #[test]
    fn ru3_review_scratch_is_visible_when_granted() {
        let (dir, copy, scratch) = review_layout("ru3-granted");
        let roots = [copy.to_str().unwrap().to_owned()];
        let granted = [
            copy.to_str().unwrap().to_owned(),
            scratch.to_str().unwrap().to_owned(),
        ];
        let masks = masks_granted(&[], &dir, &roots, &granted).unwrap();
        assert!(
            !includes(&masks, &scratch.join("brief")),
            "granted scratch was masked"
        );
        assert!(!includes(&masks, &copy.join("brief")));
        // The other envelope is a sibling below a growing top: covered by
        // the top, never listed as a mask.
        assert!(!includes(
            &masks,
            &dir.join("review-copies/other/scratch/files/brief")
        ));
        let args = tmp_over_scratch(&masks, &copy, &scratch);
        assert!(!scratch_bind_is_overmounted(&args, &scratch), "{args:?}");
    }

    #[test]
    fn ru3_review_scratch_without_grant_lists_no_sibling_below_top() {
        // Below a growing top no sibling is ever listed, so the old
        // overmount of an ungranted scratch cannot happen there: the grant
        // still decides visibility outside the tops.
        let (dir, copy, scratch) = review_layout("ru3-ungranted");
        let roots = [copy.to_str().unwrap().to_owned()];
        let masks = masks(&[], &dir, &roots).unwrap();
        assert!(!includes(&masks, &scratch.join("brief")));
        let args = tmp_over_scratch(&masks, &copy, &scratch);
        assert!(!scratch_bind_is_overmounted(&args, &scratch), "{args:?}");
    }

    /// The one folder lister counts every entry against the one
    /// entry limit and watches the clock at every entry: twenty pipes with
    /// ten entries left end the search instead of hiding the folder past the
    /// limit, and a spent clock ends it too.
    #[cfg(target_os = "linux")]
    #[test]
    fn r3_p1_3_all_hidden_honours_entry_and_time_limits() {
        let dir = Scratch::new("r3p13").unwrap();
        let folder = dir.join("fifos");
        fs::create_dir_all(&folder).unwrap();
        let mut shell = std::process::Command::new("sh");
        shell
            .args(["-c", "seq 20 | xargs mkfifo"])
            .current_dir(&folder);
        assert!(shell.status().unwrap().success());
        let empty = || GlobSetBuilder::new().build().unwrap();
        let mut scan = Scan {
            data: dir.join("data"),
            core: empty(),
            broad: empty(),
            exceptions: empty(),
            user_core: empty(),
            router: RuleRouter::build(&[]).unwrap(),
            user_exceptions: Vec::new(),
            matches: BTreeMap::new(),
            scope: Vec::new(),
            committed: Vec::new(),
            bytes: 0,
            remaining: 10,
            limits: Limits {
                entries: 10,
                ..LIMITS
            },
            end: Some(std::time::Instant::now() + SEARCH_LIMIT),
            unsearched: Vec::new(),
            specials: true,
            drives: Vec::new(),
            thru_tops: true,
        };
        let limit = |error: WeftonError| {
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("red_list_scan_limit".into())),
                "{error:?}"
            );
        };
        limit(
            scan.walker()
                .entries(&folder)
                .expect_err("ten entries cannot list twenty pipes"),
        );
        scan.remaining = LIMITS.entries;
        scan.limits = LIMITS;
        scan.end = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        limit(
            scan.walker()
                .entries(&folder)
                .expect_err("a spent clock ends the search"),
        );
        scan.remaining = LIMITS.entries;
        scan.end = Some(std::time::Instant::now() + SEARCH_LIMIT);
        let Listed::Present(children) = scan.walker().entries(&folder).unwrap() else {
            panic!("twenty pipes list");
        };
        assert_eq!(children.len(), 20);
        assert!(
            scan.all_hidden(&children).unwrap(),
            "twenty pipes hide whole with entries to spare"
        );
    }

    /// Follow-up 2: an entry that cannot be read in the middle of a folder
    /// makes that folder "cannot be judged": covered whole and told, never
    /// skipped. An entry that simply went away is still skipped.
    #[test]
    fn an_unreadable_entry_mid_folder_makes_it_unlistable() {
        let dir = Scratch::new("f2-mid-error").unwrap();
        let folder = dir.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let before = folder.join("a.txt");
        let after = folder.join("b.txt");
        fs::write(&before, "plain").unwrap();
        fs::write(&after, "plain").unwrap();
        let kind_of = |path: &Path| fs::symlink_metadata(path).unwrap().file_type();
        let empty = || GlobSetBuilder::new().build().unwrap();
        let mut scan = Scan {
            data: dir.join("data"),
            core: empty(),
            broad: empty(),
            exceptions: empty(),
            user_core: empty(),
            router: RuleRouter::build(&[]).unwrap(),
            user_exceptions: Vec::new(),
            matches: BTreeMap::new(),
            scope: Vec::new(),
            committed: Vec::new(),
            bytes: 0,
            remaining: LIMITS.entries,
            limits: LIMITS,
            end: None,
            unsearched: Vec::new(),
            specials: true,
            drives: Vec::new(),
            thru_tops: true,
        };
        // A failure between two readable entries: the folder cannot be
        // judged, whatever stood readable around it.
        let items = [
            Ok(Some((before.clone(), kind_of(&before)))),
            Err(io::Error::other("mid-listing failure")),
            Ok(Some((after.clone(), kind_of(&after)))),
        ];
        let Listed::Unlistable = scan.walker().collect(&folder, items.into_iter()).unwrap() else {
            panic!("an unreadable entry makes its folder unlistable");
        };
        assert_eq!(scan.unsearched, vec![folder.clone()]);
        // An entry that went away is nothing to cover: skipped, and the
        // folder still lists.
        let items = [
            Ok(Some((before.clone(), kind_of(&before)))),
            Ok(None),
            Ok(Some((after.clone(), kind_of(&after)))),
        ];
        let Listed::Present(children) = scan.walker().collect(&folder, items.into_iter()).unwrap()
        else {
            panic!("a gone entry is skipped");
        };
        assert_eq!(children.len(), 2);
        assert_eq!(scan.unsearched, vec![folder.clone()]);
    }

    /// One type lists folders. A second listing call in this file
    /// (outside the tests) fails this rule.
    #[test]
    fn one_folder_lister() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host_red_list.rs");
        let text = fs::read_to_string(here).unwrap();
        let (code, _) = text.split_once("mod tests").unwrap();
        let listing = ["read", "_dir"].concat();
        assert_eq!(
            code.matches(&listing).count(),
            1,
            "one folder lister: a single listing call outside the tests"
        );
    }

    /// The 30 s search limit ends a projection search. A scan
    /// whose clock is spent refuses with the search limit instead of guessing.
    #[test]
    fn r3_search_limit_ends_a_projection() {
        let dir = Scratch::new("r3limit").unwrap();
        let data = dir.join("data");
        let folder = dir.join("opened");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(folder.join("deep")).unwrap();
        fs::write(folder.join("deep/a.txt"), "plain").unwrap();
        let empty = || GlobSetBuilder::new().build().unwrap();
        let mut scan = Scan {
            data,
            core: empty(),
            broad: empty(),
            exceptions: empty(),
            user_core: empty(),
            router: RuleRouter::build(&[]).unwrap(),
            user_exceptions: Vec::new(),
            matches: BTreeMap::new(),
            scope: Vec::new(),
            committed: Vec::new(),
            bytes: 0,
            remaining: LIMITS.entries,
            limits: LIMITS,
            end: Some(std::time::Instant::now() - std::time::Duration::from_secs(1)),
            unsearched: Vec::new(),
            specials: true,
            drives: Vec::new(),
            thru_tops: true,
        };
        let meta = fs::symlink_metadata(&folder).unwrap();
        let error = scan
            .visit(&folder, meta.file_type(), 0)
            .expect_err("a spent clock ends the visit");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_scan_limit".into())),
            "{error:?}"
        );
    }

    fn projection_verdict(home: &str, data: &Path, source: &Path) -> (bool, Option<String>) {
        let allowed = projection_allowed(home, Some(data), source);
        let reason = scan_paths(
            &[home.to_owned()],
            Some(data),
            &[],
            &[],
            LIMITS,
            Some(source),
            None,
            &[],
            &[],
        )
        .err()
        .and_then(|error| error.details.get("reason").cloned())
        .and_then(|reason| match reason {
            JsonValue::String(reason) => Some(reason),
            _ => None,
        });
        (allowed, reason)
    }

    // A secret under a folder with a newline in its name refuses the projection; the match
    // cannot be masked, so the scan fails instead of coming back empty.
    #[test]
    fn projection_refuses_a_secret_below_a_newline() {
        let dir = Scratch::new("unjudgeable-newline").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        let home = dir.join("home").to_string_lossy().into_owned();
        let secret = dir.join("dir\nnewline");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("id_ed25519"), b"fixture").unwrap();
        fs::write(secret.join(".env"), b"SECRET=leaked_via_newline").unwrap();
        let (allowed, reason) = projection_verdict(&home, &data, &secret);
        assert!(!allowed, "a secret below a newline must refuse");
        assert_eq!(reason.as_deref(), Some("red_list_uncoverable"));
        // A clean folder with a newline judges clean: nothing matched, nothing to mask.
        let clean = dir.join("plain\nname");
        fs::create_dir_all(&clean).unwrap();
        fs::write(clean.join("readme.txt"), b"fixture").unwrap();
        let (allowed, _) = projection_verdict(&home, &data, &clean);
        assert!(allowed, "a clean newline folder judges clean");
    }

    // A secret under a folder whose name is not UTF-8 refuses the projection.
    #[test]
    fn projection_refuses_a_secret_below_a_non_utf8_name() {
        use std::os::unix::ffi::OsStrExt;
        let dir = Scratch::new("unjudgeable-nonutf8").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        let home = dir.join("home").to_string_lossy().into_owned();
        let secret = dir.join(std::ffi::OsStr::from_bytes(b"dir\xffname"));
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("id_ed25519"), b"fixture").unwrap();
        assert!(secret.to_str().is_none(), "the fixture is not UTF-8");
        let (allowed, reason) = projection_verdict(&home, &data, &secret);
        assert!(!allowed, "a secret below a non-UTF-8 name must refuse");
        assert_eq!(reason.as_deref(), Some("red_list_uncoverable"));
    }

    // Under `/proc` nothing can be judged by scanning files: the projection refuses, spelled
    // or through a link, self or numbered.
    #[test]
    fn projection_refuses_below_proc() {
        let dir = Scratch::new("unjudgeable-proc").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        let home = dir.join("home").to_string_lossy().into_owned();
        for source in [
            PathBuf::from("/proc/self"),
            PathBuf::from(format!("/proc/{}", std::process::id())),
            PathBuf::from("/proc/self/cmdline"),
        ] {
            let (allowed, reason) = projection_verdict(&home, &data, &source);
            assert!(!allowed, "{source:?} must refuse");
            assert_eq!(
                reason.as_deref(),
                Some("red_list_unjudgeable"),
                "{source:?}"
            );
        }
        let link = dir.join("ordinary-link");
        symlink("/proc/self", &link).unwrap();
        let (allowed, _) = projection_verdict(&home, &data, &link);
        assert!(
            !allowed,
            "a link at an ordinary path must not smuggle /proc in"
        );
    }

    // Under `/sys` and `/dev` nothing can be judged either.
    #[test]
    fn projection_refuses_below_sys_and_dev() {
        let dir = Scratch::new("unjudgeable-sysdev").unwrap();
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        let home = dir.join("home").to_string_lossy().into_owned();
        for source in [
            PathBuf::from("/sys"),
            PathBuf::from("/sys/kernel"),
            PathBuf::from("/dev"),
            PathBuf::from("/dev/null"),
        ] {
            let (allowed, reason) = projection_verdict(&home, &data, &source);
            assert!(!allowed, "{source:?} must refuse");
            assert_eq!(
                reason.as_deref(),
                Some("red_list_unjudgeable"),
                "{source:?}"
            );
        }
        // An ordinary folder still judges both ways: clean passes, a secret masks.
        let plain = dir.join("plain");
        fs::create_dir_all(&plain).unwrap();
        fs::write(plain.join("readme.txt"), b"fixture").unwrap();
        assert!(projection_allowed(&home, Some(&data), &plain));
        fs::write(plain.join("id_ed25519"), b"fixture").unwrap();
        assert!(!projection_allowed(&home, Some(&data), &plain));
    }
}
