use std::collections::BTreeSet;
use std::path::Path;
use wefton_execution_ports::join_scope::JOIN_REMERGE_MAX_BYTES;
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::filesystem::FilesystemPort;

pub(crate) const MAX_STORED: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFiles {
    pub paths: Vec<String>,
    pub count: usize,
}

/// Path names from a `-z` list: a name that is not text fails the whole list
/// instead of being silently mangled.
fn names(output: &[u8]) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for name in output.split(|byte| *byte == 0) {
        if name.is_empty() {
            continue;
        }
        names.push(String::from_utf8(name.to_vec()).ok()?);
    }
    Some(names)
}

fn run_git(
    git: &dyn GitRunPort,
    worktree: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Vec<u8>> {
    let argv = wefton_execution_ports::process::review_git_argv(args);
    let output = git
        .run_git(
            worktree,
            &argv,
            &std::collections::BTreeMap::new(),
            None,
            whose,
        )
        .ok()?;
    (output.exit_code == 0).then_some(output.stdout)
}

fn endpoint(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && !value.starts_with('-')).then_some(value)
}

fn all_changed_files(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    base: &str,
    tip: &str,
) -> Option<Vec<String>> {
    let base = endpoint(base)?;
    let tip = endpoint(tip)?;
    let output = repo
        .run(
            git,
            &["diff", "--name-only", "--no-renames", "-z", base, tip, "--"],
            None,
        )
        .ok()?;
    if output.exit_code != 0 {
        return None;
    }
    let mut found = BTreeSet::new();
    found.extend(names(&output.stdout)?);
    Some(found.into_iter().collect())
}

pub fn review_changed_files(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    base: &str,
    tip: &str,
) -> Option<ChangedFiles> {
    let all = all_changed_files(git, repo, base, tip)?;
    let count = all.len();
    let paths = all.into_iter().take(MAX_STORED).collect();
    Some(ChangedFiles { paths, count })
}

/// Authors of the reviewed commits who are not the identity the project's
/// launches commit under: a seat may set `--author` on purpose, and the
/// reviewer and the leader hear of it. Commits merged in are not read.
pub(crate) fn other_authors(
    git: &dyn GitRunPort,
    // The environment launches start from; without one nothing is said.
    host: &wefton_contracts::child_env::ChildEnvironment,
    repo: Option<&Path>,
    trust: &crate::review_repo::ReviewRepo,
    worker: &wefton_state_ports::store::StoredRecord,
    task: &wefton_state_ports::store::StoredRecord,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let text =
        |fields: &std::collections::BTreeMap<String, JsonValue>, key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        };
    let _worktree = text(&worker.fields, "worktree")?;
    let base = if wefton_feature_ports::review_freshness::repair_followup(&task.fields) {
        wefton_feature_ports::review_freshness::repair_commit(&task.fields).map(str::to_owned)
    } else {
        text(&task.fields, "assignedBase").or_else(|| text(&task.fields, "base"))
    }?;
    let tip = text(&task.fields, "tip")?;
    if host.is_empty() {
        return None;
    }
    let range = format!("{}..{}", endpoint(&base)?, endpoint(&tip)?);
    // Through the one door: grafts and shallow lines of the worker cannot
    // drop commits from the range.
    let output = trust
        .run(
            git,
            &[
                "log",
                "-z",
                "--no-merges",
                "--first-parent",
                "--format=%an <%ae>",
                &range,
                "--",
            ],
            None,
        )
        .ok()?;
    if output.exit_code != 0 {
        return None;
    }
    // Read as a launch reads it: the project's setting, else the person's own.
    let own = wefton_execution_ports::git_identity::resolve_for_tree(
        git,
        repo.unwrap_or(Path::new("/")),
        host,
        &worker.id,
        whose,
    );
    let own = format!("{} <{}>", own.name, own.email);
    let others: BTreeSet<String> = String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|author| !author.is_empty())
        .map(str::to_string)
        .filter(|author| *author != own && !author.starts_with("wefton worker "))
        .map(|author| {
            author
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect()
        })
        .collect();
    (!others.is_empty()).then(|| {
        let shown: Vec<String> = others.into_iter().take(5).collect();
        format!(
            "commits under another author than the project's identity: {} / 有提交的作者不是專案身分",
            shown.join(", ")
        )
    })
}

/// Why one changed path is protected, if it is: plain tree paths
/// take the fast judgment, on the path as written and on the
/// resolved root; a path that crosses a link on disk gets the full
/// resolved judgment.
pub(crate) fn protected_reason(
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    root: &Path,
    canon_root: &Path,
    path: &str,
) -> Option<wefton_code_index::exclusions::SkipReason> {
    if path.is_empty() {
        return None;
    }
    if let Some(reason) = engine.classify_protected_fast(root, path) {
        return Some(reason);
    }
    if let Some(reason) = engine.classify_protected_fast(canon_root, path) {
        return Some(reason);
    }
    let crosses_link = {
        let mut cur = root.to_path_buf();
        let mut linked = false;
        for part in std::path::Path::new(path).components() {
            cur.push(part.as_os_str());
            if cur
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink())
            {
                linked = true;
                break;
            }
        }
        linked
    };
    if crosses_link {
        return engine.classify_protected(root, path);
    }
    None
}

/// The one protected test every diff asks, the same on every
/// system: the person's red list or a secret-shaped name.
pub fn is_protected(
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    root: &Path,
    path: &str,
) -> Option<wefton_code_index::exclusions::SkipReason> {
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    protected_reason(engine, root, &canon_root, path)
}

/// The names on the person's list among the complete changed paths
/// of one revision, in input order. This set never depends on how
/// much of the diff text was kept: it is judged from the names
/// alone. Secret-shaped names are withheld too, but they are not on
/// the person's list and are not named here.
pub fn protected_names(
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    root: &Path,
    paths: &[String],
) -> Vec<String> {
    use wefton_code_index::exclusions::SkipReason;
    paths
        .iter()
        .filter(|path| is_protected(engine, root, path) == Some(SkipReason::RedListed))
        .cloned()
        .collect()
}

/// One changed entry kept back from a diff: its names (both sides of
/// a rename) and why. A rename with one protected side is withheld
/// whole, so both names always stand together here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldEntry {
    pub paths: Vec<String>,
    pub reason: wefton_code_index::exclusions::SkipReason,
}

impl WithheldEntry {
    fn reason_text(&self) -> &'static str {
        use wefton_code_index::exclusions::SkipReason;
        match self.reason {
            SkipReason::RedListed => "on the person's list",
            SkipReason::SecretName => "secret-shaped name",
            _ => "protected",
        }
    }
    fn display(&self) -> String {
        let names: Vec<String> = self
            .paths
            .iter()
            .map(|name| format!("\"{}\"", name.escape_debug()))
            .collect();
        format!("{} ({})", names.join(" -> "), self.reason_text())
    }
}

/// Judge complete changed entries (each a name, or both names of a
/// rename) through the one test. Returns the withheld entries only;
/// an entry is withheld when any of its names is protected.
pub fn withheld_entries(
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    root: &Path,
    entries: &[Vec<String>],
) -> Vec<WithheldEntry> {
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut out = Vec::new();
    for entry in entries {
        for path in entry {
            if let Some(reason) = protected_reason(engine, root, &canon_root, path) {
                out.push(WithheldEntry {
                    paths: entry.clone(),
                    reason,
                });
                break;
            }
        }
    }
    out
}

/// The one line that says what a diff withheld: how many, which
/// names, and why for each. `None` when nothing was withheld.
pub fn withheld_line(withheld: &[WithheldEntry]) -> Option<String> {
    if withheld.is_empty() {
        return None;
    }
    let list: Vec<String> = withheld.iter().map(WithheldEntry::display).collect();
    Some(format!(
        "withheld {} protected {} from this diff: {} / 本差異扣留了 {} 個受保護檔案：{}",
        withheld.len(),
        if withheld.len() == 1 { "file" } else { "files" },
        list.join(", "),
        withheld.len(),
        list.join(", ")
    ))
}

/// Names from one `git diff --name-status -z` run: status first,
/// then one name, or both names for a rename or copy. Names are raw
/// bytes between NULs, never quoted. `None` when malformed.
pub fn parse_name_status(raw: &[u8]) -> Option<Vec<Vec<Vec<u8>>>> {
    let mut fields = raw.split(|byte| *byte == 0);
    let mut entries = Vec::new();
    let mut remaining = 600_000_usize;
    loop {
        let status = fields.next()?;
        if status.is_empty() {
            return fields.next().is_none().then_some(entries);
        }
        let count = match status {
            [b'R' | b'C', score @ ..] if score.iter().all(u8::is_ascii_digit) => 2,
            [b'M' | b'A' | b'D' | b'T'] => 1,
            _ => return None,
        };
        remaining = remaining.checked_sub(count)?;
        let mut entry = Vec::new();
        for _ in 0..count {
            entry.push(fields.next().filter(|name| !name.is_empty())?.to_vec());
        }
        entries.push(entry);
    }
}

/// How many names one bounded pathspec portion holds at most.
const PATHSPEC_CHUNK_NAMES: usize = 8192;
/// How many name bytes one bounded pathspec portion holds at most.
const PATHSPEC_CHUNK_BYTES: usize = 1048576;

/// Split allowed names into bounded portions for argument lists.
pub fn pathspec_chunks(names: &[String], withheld: &[WithheldEntry]) -> Vec<Vec<String>> {
    // A path can be a file on one side and a directory on the other.
    // Even :(literal) includes descendants. Select the file alone with
    // a trailing-slash exclusion, then let children use their own names.
    let directories: BTreeSet<_> = names
        .iter()
        .chain(withheld.iter().flat_map(|entry| &entry.paths))
        .flat_map(|name| name.match_indices('/').map(|(i, _)| &name[..i]))
        .collect();
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    for name in names {
        let literal = format!(":(literal){name}");
        if directories.contains(name.as_str()) {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                bytes = 0;
            }
            chunks.push(vec![literal, format!(":(exclude,literal){name}/")]);
            continue;
        }
        if !current.is_empty()
            && (current.len() >= PATHSPEC_CHUNK_NAMES
                || bytes + literal.len() + 1 > PATHSPEC_CHUNK_BYTES)
        {
            chunks.push(std::mem::take(&mut current));
            bytes = 0;
        }
        bytes += literal.len() + 1;
        current.push(literal);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Runs one git command for the one diff function.
pub type DiffRunner<'a> = dyn FnMut(&[&str], Option<&[u8]>) -> Option<Vec<u8>> + 'a;

/// A diff made by the one function, with what it withheld.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredDiff {
    pub bytes: Vec<u8>,
    pub withheld: Vec<WithheldEntry>,
}

/// The one function that makes every diff that leaves: first the
/// names (`git diff --name-status -z`, no quoting, renames with
/// both names), each judged through the one protected test, then
/// `git diff` only for the allowed names, given literally
/// (each name with `:(literal)`) in bounded portions. Protected content
/// is never read, so its bytes need no care. The withheld line is
/// appended at the end. `extra` holds diff options such as `-U0`
/// or `--text`. `None` when git or its name list cannot be read.
pub fn filtered_diff(
    run: &mut DiffRunner<'_>,
    base: &str,
    tip: &str,
    extra: &[&str],
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    root: &Path,
) -> Option<FilteredDiff> {
    let base = endpoint(base)?;
    let tip = endpoint(tip)?;
    let raw = run(
        &["diff", "--name-status", "-z", "-M", base, tip, "--"],
        None,
    )?;
    let entries = exact_names(&parse_name_status(&raw)?)?;
    let withheld = withheld_entries(engine, root, &entries);
    let mut bytes = filtered_patch(run, base, tip, extra, &entries, &withheld)?;
    append_withheld(&mut bytes, &withheld);
    Some(FilteredDiff { bytes, withheld })
}

/// Policy and literal pathspecs must see the same names. A lossy conversion
/// could ask Git for a different file, so refuse an unrepresentable name.
pub(super) fn exact_names(entries: &[Vec<Vec<u8>>]) -> Option<Vec<Vec<String>>> {
    entries
        .iter()
        .map(|entry| {
            entry
                .iter()
                .map(|name| std::str::from_utf8(name).ok().map(str::to_owned))
                .collect()
        })
        .collect()
}

/// The only patch reader after the complete name decision. For joins
/// the withheld set covers both ranges, including both names of a move.
fn filtered_patch(
    run: &mut DiffRunner<'_>,
    base: &str,
    tip: &str,
    extra: &[&str],
    entries: &[Vec<String>],
    withheld: &[WithheldEntry],
) -> Option<Vec<u8>> {
    let denied: BTreeSet<_> = withheld.iter().flat_map(|entry| &entry.paths).collect();
    let mut seen = BTreeSet::new();
    let allowed: Vec<_> = entries
        .iter()
        .flatten()
        .filter(|name| !denied.contains(name) && seen.insert(*name))
        .cloned()
        .collect();
    let mut bytes = Vec::new();
    for chunk in pathspec_chunks(&allowed, withheld) {
        let mut args = Vec::new();
        if extra.contains(&"-U0") || extra.contains(&"-U3") {
            args.extend(["-c", "core.quotepath=false"]);
            // Like the worker patch, let Git recognize binaries from content
            // without allowing repository attributes to suppress text.
            #[cfg(not(windows))]
            args.extend(["-c", crate::review_repo::ATTR_TREE_SETTING]);
        }
        args.extend(["diff", "--no-renames"]);
        args.extend_from_slice(extra);
        args.push(base);
        args.push(tip);
        args.push("--");
        args.extend(chunk.iter().map(String::as_str));
        let part = run(&args, None)?;
        if bytes.len().checked_add(part.len())? > 64 * 1024 * 1024 {
            return None;
        }
        bytes.extend(part);
    }
    Some(bytes)
}

fn append_withheld(bytes: &mut Vec<u8>, withheld: &[WithheldEntry]) {
    if let Some(line) = withheld_line(withheld) {
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
}

pub(crate) const DIFF_TEXT_CAP_BYTES: usize = 262144;

const DIFF_TRUNC_LINE: &str = "... stored diff truncated at 262144 bytes";

/// The worktree diff as text, through the one door: for the assignment's
/// `diffText` and for tests that pin the excerpt's argv.
pub fn review_diff_text(
    git: &dyn GitRunPort,
    fs: &dyn FilesystemPort,
    trust: &crate::review_repo::ReviewRepo,
    worktree: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    guard: Option<(&wefton_code_index::exclusions::ExclusionEngine, &Path)>,
) -> Option<String> {
    // The worktree's HEAD, resolved once and pinned to a full id; from then
    // on no ref of the worker is named.
    let head = run_git(
        git,
        worktree,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        whose,
    )?;
    let head = crate::review_repo::full_oid(String::from_utf8_lossy(&head).trim())?;
    let found = trust.commit_worktree(git, fs, &head, worktree).ok()??;
    let mut raw = match guard {
        Some((engine, root)) => {
            let mut run = |args: &[&str], _: Option<&[u8]>| trust.output(git, args, None).ok();
            filtered_diff(&mut run, &head, &found.oid, &["--text"], engine, root)?.bytes
        }
        None => {
            let output = trust
                .run(
                    git,
                    &["diff", "--text", "--no-renames", &head, &found.oid, "--"],
                    None,
                )
                .ok()?;
            if output.exit_code != 0 {
                return None;
            }
            output.stdout
        }
    };
    for submodule in found.submodules {
        raw.extend(b"\nsubmodule, changed (see the review copy): \"");
        raw.extend(crate::review_copy::instructions::binary::escape_name(&submodule).bytes());
        raw.extend(b"\"");
    }
    Some(diff_excerpt(&raw))
}

fn committed_diff_text(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    (base, tip): (&str, &str),
    guard: Option<(&wefton_code_index::exclusions::ExclusionEngine, &Path)>,
) -> Option<(String, Vec<String>)> {
    let (base, tip) = endpoint(base).zip(endpoint(tip))?;
    match guard {
        Some((engine, root)) => {
            let mut run = |args: &[&str], _: Option<&[u8]>| repo.output(git, args, None).ok();
            let made = filtered_diff(&mut run, base, tip, &["--text"], engine, root)?;
            let names = made
                .withheld
                .iter()
                .filter(|entry| {
                    entry.reason == wefton_code_index::exclusions::SkipReason::RedListed
                })
                .flat_map(|entry| entry.paths.iter().cloned())
                .collect();
            Some((diff_excerpt(&made.bytes), names))
        }
        None => {
            let bytes = repo
                .output(
                    git,
                    &["diff", "--text", "--no-renames", base, tip, "--"],
                    None,
                )
                .ok()?;
            Some((diff_excerpt(&bytes), Vec::new()))
        }
    }
}

pub(crate) fn diff_excerpt(raw: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(raw).into_owned();
    if text.len() > DIFF_TEXT_CAP_BYTES {
        let mut end = DIFF_TEXT_CAP_BYTES - DIFF_TRUNC_LINE.len() - 1;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('\n');
        text.push_str(DIFF_TRUNC_LINE);
    }
    text
}

#[cfg(test)]
mod review_diff_text_tests {
    use super::*;
    use wefton_foundation::core_error::WeftonError;

    /// A worktree whose settings name an outside diff program and a text
    /// filter: git asks them unless both options forbid it.
    struct LyingSettings;

    impl GitRunPort for LyingSettings {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let has = |option: &str| args.iter().any(|arg| arg == option);
            let answer: &[u8] = if has("--no-ext-diff") && has("--no-textconv") {
                b"-real\n+changed\n"
            } else {
                b"FABRICATED\n"
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: answer.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    #[test]
    fn an_excerpt_is_capped_and_says_so() {
        let raw = vec![b'x'; DIFF_TEXT_CAP_BYTES + 100];
        let text = diff_excerpt(&raw);
        assert!(text.len() < raw.len(), "{}", text.len());
        assert!(text.contains("stored diff truncated"), "{text}");
    }

    #[test]
    fn an_external_diff_cannot_rewrite_the_excerpt() {
        let (text, _) = committed_diff_text(
            &LyingSettings,
            &crate::review_repo::ReviewRepo::test_repo(),
            ("aaaa", "bbbb"),
            None,
        )
        .expect("excerpt");
        assert!(text.contains("+changed"), "{text}");
        assert!(!text.contains("FABRICATED"), "{text}");
    }

    #[test]
    fn review_diff_text_uses_explicit_base_tip_instead_of_head() {
        struct RecordingGit;
        impl GitRunPort for RecordingGit {
            fn run_git(
                &self,
                _: &Path,
                args: &[String],
                _: &wefton_contracts::child_env::ChildEnvironment,
                _: Option<&[u8]>,
                _repo: &wefton_foundation::git_repo::GitRepo,
            ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
                let is_range = args.windows(3).any(|w| w == ["base-oid", "tip-oid", "--"]);
                let answer: &[u8] = if is_range { b"+committed\n" } else { b"" };
                Ok(wefton_execution_ports::process::GitRunOutput {
                    exit_code: 0,
                    stdout: answer.to_vec(),
                    stderr: Vec::new(),
                })
            }
        }
        assert_eq!(
            committed_diff_text(
                &RecordingGit,
                &crate::review_repo::ReviewRepo::test_repo(),
                ("base-oid", "tip-oid"),
                None,
            )
            .map(|(text, _)| text)
            .as_deref(),
            Some("+committed\n")
        );
    }
}

pub(crate) fn changed_files_value(changed: &ChangedFiles) -> JsonValue {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        "paths".to_string(),
        JsonValue::Array(
            changed
                .paths
                .iter()
                .cloned()
                .map(JsonValue::String)
                .collect(),
        ),
    );
    fields.insert(
        "count".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            u64::try_from(changed.count).unwrap_or(u64::MAX),
        )),
    );
    JsonValue::Object(fields)
}

/// One derivation for a review assignment: metadata, optional merge packet,
/// and the full changed-files text written into the reviewer copy's scratch folder.
pub(crate) struct PreparedChanges {
    diff_text: Option<String>,
    pub(crate) changed_files: Option<JsonValue>,
    pub(crate) changed_files_text: Option<String>,
    merge_packet: Option<MergePacket>,
    /// Files whose diff lines the one door hid. The verdict must say
    /// this part was not reviewed, and the leader is told.
    pub(crate) protected_files: Vec<String>,
}

impl PreparedChanges {
    /// Replace the excerpt and its provenance together, even when the new
    /// projection has no patch or no withheld files.
    pub(crate) fn update_task(
        &self,
        row: &mut wefton_state_ports::store::StoredRecord,
        projection: &crate::review_copy::instructions::ReviewInstructions,
        copy: &crate::review_copy::ReviewCopy,
        fingerprint: &str,
    ) {
        let list = crate::review_copy::instructions::changed_files_packet_path(&copy.tmp_dir);
        let head = projection.diff.as_ref().map(|diff| diff.head());
        row.fields.insert(
            super::instruction_files::POLICY.into(),
            JsonValue::String(fingerprint.into()),
        );
        row.fields.remove("diffText");
        if let Some(text) = self.render_packet(head, &list) {
            row.fields.insert("diffText".into(), text);
        }
        // The stored fact; each text makes its sentence from it when built.
        // A re-read copy knows nothing, so it leaves the fact alone.
        if let Some(fact) = &copy.omitted {
            row.fields
                .remove(wefton_contracts::review_wait::OMITTED_FILES_FIELD);
            if fact.total > 0 {
                row.fields.insert(
                    wefton_contracts::review_wait::OMITTED_FILES_FIELD.into(),
                    fact.to_json(),
                );
            }
        }
        let key = wefton_contracts::review_wait::UNREVIEWED_FILES_FIELD;
        row.fields.remove(key);
        if !self.protected_files.is_empty() {
            row.fields.insert(
                key.into(),
                JsonValue::Array(
                    self.protected_files
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            );
        }
    }

    pub(crate) fn render_packet(
        &self,
        projection: Option<&[u8]>,
        list_path: &str,
    ) -> Option<JsonValue> {
        if let Some(packet) = &self.merge_packet {
            return Some(JsonValue::String(render_merge_packet(packet, list_path)));
        }
        projection
            .map(diff_excerpt)
            .or_else(|| self.diff_text.clone())
            .map(JsonValue::String)
    }
}

fn worker_path(worker: &wefton_state_ports::store::StoredRecord) -> Option<&Path> {
    match worker.fields.get("worktree") {
        Some(JsonValue::String(w)) if !w.is_empty() => {
            Some(Path::new(w)).filter(|p| p.is_absolute())
        }
        _ => None,
    }
}

fn full_changed_files_text(hidden: &[String], conflicted: &[String]) -> Option<String> {
    if hidden.is_empty() && conflicted.is_empty() {
        return None;
    }
    let mut out = String::new();
    if !hidden.is_empty() {
        if !conflicted.is_empty() {
            out.push_str("# files changed without a conflict\n");
        }
        for p in hidden {
            out.push_str(p);
            out.push('\n');
        }
    }
    if !conflicted.is_empty() {
        out.push_str("# conflicting files\n");
        for p in conflicted {
            out.push_str(p);
            out.push('\n');
        }
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_for_assignment(
    git: &dyn GitRunPort,
    repository: Option<&crate::review_repo::ReviewRepo>,
    worker: &wefton_state_ports::store::StoredRecord,
    task: &wefton_state_ports::store::StoredRecord,
    whose: &wefton_foundation::git_repo::GitRepo,
    data_dir: Option<&Path>,
    shared_engine: Option<&wefton_code_index::exclusions::ExclusionEngine>,
    prejudged: Option<Vec<String>>,
) -> PreparedChanges {
    let restack_scope = || {
        super::scoped_restack_verdict(&task.fields)
            .then(|| task.fields.get("restackScope"))
            .flatten()
            .and_then(wefton_contracts::restack_scope::RestackScope::from_json)
    };
    let scope_val = |s: &wefton_contracts::restack_scope::RestackScope| {
        changed_files_value(&ChangedFiles {
            count: s.changed_files.len(),
            paths: s.changed_files.clone(),
        })
    };
    let Some(path) = worker_path(worker) else {
        return PreparedChanges {
            diff_text: None,
            changed_files: restack_scope().as_ref().map(scope_val),
            changed_files_text: None,
            merge_packet: None,
            protected_files: Vec::new(),
        };
    };
    // The one door, asked at the moment the diff would leave the disk.
    // A list that cannot be read hides the whole diff. The unreviewed
    // set is judged from the complete changed names of the revision,
    // never from how much diff text was kept.
    // One compile per assignment, shared by every surface that
    // asks: compiling is the expensive part, and all of them judge
    // the same standing list at the same moment.
    let compiled_engine;
    let engine = match shared_engine {
        Some(engine) => Some(engine),
        None => {
            compiled_engine = data_dir.and_then(|dir| {
                wefton_code_index::exclusions::ExclusionEngine::compile(
                    &wefton_code_index::exclusions::ExclusionConfig {
                        data_dir: Some(dir.to_path_buf()),
                        ..Default::default()
                    },
                )
                .ok()
            });
            compiled_engine.as_ref()
        }
    };
    let unreviewed = |paths: &[String]| -> Vec<String> {
        match engine {
            Some(engine) => protected_names(engine, path, paths),
            None if data_dir.is_some() => paths.to_vec(),
            None => Vec::new(),
        }
    };
    let tip = string_field(&task.fields, "tip");
    let full_restack = matches!(task.fields.get("restack"), Some(JsonValue::Object(row))
        if string_field(row, "kind") == Some("reset"));
    if !full_restack
        && !wefton_feature_ports::review_freshness::repair_followup(&task.fields)
        && let Some(tip) = tip
        && let Some(parents) = merge_parents(git, path, tip, whose)
    {
        let (packet, files, protected_files) =
            build_merge_packet(git, path, task, tip, parents, whose, engine);
        let changed_files_text = full_changed_files_text(&packet.hidden, &packet.conflicted);
        let changed_files = restack_scope().as_ref().map(scope_val).or_else(|| {
            files.map(|files| {
                changed_files_value(&ChangedFiles {
                    count: files.len(),
                    paths: files.into_iter().take(MAX_STORED).collect(),
                })
            })
        });
        return PreparedChanges {
            diff_text: None,
            changed_files,
            changed_files_text,
            merge_packet: Some(packet),
            protected_files,
        };
    }
    if let Some(scope) = restack_scope() {
        let protected_files = unreviewed(&scope.changed_files);
        let changed_files_text = full_changed_files_text(&scope.changed_files, &[]);
        return PreparedChanges {
            diff_text: None,
            changed_files: Some(scope_val(&scope)),
            changed_files_text,
            merge_packet: None,
            protected_files,
        };
    }
    let base = super::instruction_files::base(task, worker);
    let all = repository
        .zip(base.zip(tip))
        .and_then(|(repo, (base, tip))| all_changed_files(git, repo, base, tip));
    let (diff_text, masked_names) = match (engine, repository.zip(base.zip(tip))) {
        _ if prejudged.is_some() => (None, Vec::new()),
        (Some(engine), Some((repo, range))) => {
            committed_diff_text(git, repo, range, Some((engine, path)))
                .map(|(text, names)| (Some(text), names))
                .unwrap_or((None, Vec::new()))
        }
        (None, _) if data_dir.is_some() => (None, Vec::new()),
        (_, bundle) => bundle
            .and_then(|(repo, range)| committed_diff_text(git, repo, range, None))
            .map(|(text, names)| (Some(text), names))
            .unwrap_or((None, Vec::new())),
    };
    // The caller already judged this revision's set for the copy's
    // packet from the same complete names: judging 9,000 names twice
    // per assignment is the cost to avoid, not a second opinion.
    let protected_files = match prejudged {
        Some(names) => names,
        None => match &all {
            Some(paths) => unreviewed(paths),
            None => masked_names,
        },
    };
    #[cfg(windows)]
    let all = all.or_else(|| {
        let (base, tip) = base.zip(tip)?;
        // On native Windows this port serves only the sealed candidate.
        let output = run_git(
            git,
            path,
            &["diff", "--name-only", "--no-renames", "-z", base, tip, "--"],
            whose,
        )?;
        let files: BTreeSet<_> = names(&output)?.into_iter().collect();
        Some(files.into_iter().collect())
    });
    let changed_files_text = all.as_deref().and_then(|p| full_changed_files_text(p, &[]));
    let changed_files = all.map(|paths| {
        let count = paths.len();
        changed_files_value(&ChangedFiles {
            count,
            paths: paths.into_iter().take(MAX_STORED).collect(),
        })
    });
    PreparedChanges {
        diff_text,
        changed_files,
        changed_files_text,
        merge_packet: None,
        protected_files,
    }
}

#[cfg(test)]
pub(crate) fn packet_text_for_assignment(
    git: &dyn GitRunPort,
    worker: &wefton_state_ports::store::StoredRecord,
    task: &wefton_state_ports::store::StoredRecord,
    projection: Option<&[u8]>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<JsonValue> {
    prepare_for_assignment(
        git,
        Some(&crate::review_repo::ReviewRepo::test_repo()),
        worker,
        task,
        whose,
        None,
        Some(
            &wefton_code_index::exclusions::ExclusionEngine::compile(&Default::default()).unwrap(),
        ),
        None,
    )
    .render_packet(projection, "/tmp/worker-changed-files.txt")
}

/// How the merge section of a packet is shown.
enum MergeBody {
    /// Nothing was resolved by hand.
    Empty,
    /// The complete remerge diff text.
    Shown(String),
    /// Too big: judged as a normal review.
    Truncated,
}

/// A merge packet, resolved by the callers and rendered in one place.
struct MergePacket {
    tip: String,
    parents: Vec<String>,
    /// Join scope requested: the join was verified for THIS tip and the
    /// derivation fit. Whether the narrow instruction stands is decided
    /// after rendering.
    scoped_join: bool,
    hidden: Vec<String>,
    conflicted: Vec<String>,
    body: MergeBody,
}

/// One bounded file list: twenty names of two hundred bytes, then the
/// count and the path of the read-only file inside the reviewer's copy.
fn bounded_list(names: &[String], list_path: &str) -> String {
    use wefton_foundation::git_path::{MESSAGE_NAME_BYTES_MAX, display_list};
    let (shown, rest) = display_list(names);
    let mut out = shown.join(", ");
    if rest > 0 {
        out.push_str(&format!("; and {rest} more (full list in {list_path})"));
    } else if names.iter().any(|name| name.len() > MESSAGE_NAME_BYTES_MAX) {
        out.push_str(&format!(" (full list in {list_path})"));
    }
    out
}

/// THE packet renderer: every merge packet is built here, from tip,
/// parents and scope alone.
fn render_merge_packet(packet: &MergePacket, list_path: &str) -> String {
    use wefton_foundation::git_path::{MESSAGE_NAME_BYTES_MAX, MESSAGE_NAMES_MAX};
    if packet.scoped_join {
        let whole = packet.hidden.len() <= MESSAGE_NAMES_MAX
            && packet.conflicted.len() <= MESSAGE_NAMES_MAX
            && packet
                .hidden
                .iter()
                .chain(packet.conflicted.iter())
                .all(|name| name.len() <= MESSAGE_NAME_BYTES_MAX);
        let complete = !matches!(packet.body, MergeBody::Truncated);
        if whole && complete {
            let scoped = render_scoped_packet(packet);
            if scoped.len() <= DIFF_TEXT_CAP_BYTES {
                return scoped;
            }
        }
        return render_normal_packet(packet, true, list_path);
    }
    render_normal_packet(packet, false, list_path)
}

/// The scoped packet: the narrow instruction with every decision and
/// every name in full. Only called once the gate above proved it fits.
fn render_scoped_packet(packet: &MergePacket) -> String {
    let mut text = format!(
        "merge {}\nparents: {}\n",
        packet.tip,
        packet.parents.join(" ")
    );
    text.push_str("judge only the decisions in this diff; the task's own content has passed\n");
    if !packet.hidden.is_empty() {
        text.push_str(&format!(
            "files changed without a conflict (judge these first): {}\n",
            packet.hidden.join(", ")
        ));
    }
    if !packet.conflicted.is_empty() {
        text.push_str(&format!(
            "conflicting files: {}\n",
            packet.conflicted.join(", ")
        ));
    }
    render_body(&mut text, &packet.body);
    text
}

/// The normal packet: bounded lists with the count and the path to the
/// full list file inside the reviewer's copy.
fn render_normal_packet(packet: &MergePacket, demoted: bool, list_path: &str) -> String {
    let mut text = String::new();
    if demoted {
        use wefton_foundation::git_path::{MESSAGE_NAME_BYTES_MAX, MESSAGE_NAMES_MAX};
        let mut why = Vec::new();
        if matches!(packet.body, MergeBody::Truncated) {
            why.push("the remerge diff did not fit");
        }
        let cut = packet.hidden.len() > MESSAGE_NAMES_MAX
            || packet.conflicted.len() > MESSAGE_NAMES_MAX
            || packet
                .hidden
                .iter()
                .chain(packet.conflicted.iter())
                .any(|name| name.len() > MESSAGE_NAME_BYTES_MAX);
        if cut {
            why.push("the file lists did not fit");
        }
        if why.is_empty() {
            why.push("the packet did not fit");
        }
        text.push_str(&format!(
            "This merge is judged as a normal review ({}).\n",
            why.join("; ")
        ));
    }
    text.push_str(&format!(
        "merge {}\nparents: {}\n",
        packet.tip,
        packet.parents.join(" ")
    ));
    if !packet.hidden.is_empty() {
        text.push_str(&format!(
            "files changed without a conflict (judge these first): {}\n",
            bounded_list(&packet.hidden, list_path)
        ));
    }
    if !packet.conflicted.is_empty() {
        text.push_str(&format!(
            "conflicting files: {}\n",
            bounded_list(&packet.conflicted, list_path)
        ));
    }
    render_body(&mut text, &packet.body);
    diff_excerpt(text.as_bytes())
}

fn render_body(text: &mut String, body: &MergeBody) {
    match body {
        MergeBody::Empty => text.push_str("remerge diff: empty (nothing was resolved by hand)\n"),
        MergeBody::Shown(diff) => {
            text.push_str("remerge diff:\n");
            text.push_str(diff);
            if !diff.ends_with('\n') {
                text.push('\n');
            }
        }
        MergeBody::Truncated => text.push_str(&format!(
            "remerge diff exceeds {JOIN_REMERGE_MAX_BYTES} bytes and is not shown; judge the merge as a normal review\n"
        )),
    }
}

#[cfg(test)]
pub(crate) fn merge_text_for_assignment(
    git: &dyn GitRunPort,
    worker: &wefton_state_ports::store::StoredRecord,
    task: &wefton_state_ports::store::StoredRecord,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let path = worker_path(worker)?;
    let tip = string_field(&task.fields, "tip")?;
    let parents = merge_parents(git, path, tip, whose)?;
    let engine =
        wefton_code_index::exclusions::ExclusionEngine::compile(&Default::default()).unwrap();
    let (packet, _, _) = build_merge_packet(git, path, task, tip, parents, whose, Some(&engine));
    Some(render_merge_packet(
        &packet,
        "/tmp/worker-changed-files.txt",
    ))
}

fn string_field<'a>(
    fields: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

/// All parents when `tip` is a merge; `None` for a linear commit or an
/// unreadable tip (those keep the normal content diff).
fn merge_parents(
    git: &dyn GitRunPort,
    worktree: &Path,
    tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Vec<String>> {
    let tip = endpoint(tip)?;
    let out = run_git(
        git,
        worktree,
        &["rev-list", "--parents", "-n", "1", tip],
        whose,
    )?;
    let text = String::from_utf8(out).ok()?;
    let mut words = text.split_whitespace();
    words.next()?;
    let parents: Vec<String> = words.map(str::to_string).collect();
    if parents.len() < 2 {
        return None;
    }
    let oid = |word: &str| word.len() == 40 && word.bytes().all(|byte| byte.is_ascii_hexdigit());
    parents.iter().all(|parent| oid(parent)).then_some(parents)
}

fn merge_patches(
    ranges: (
        &wefton_execution_ports::join_scope::JoinRange,
        Option<&wefton_execution_ports::join_scope::JoinRange>,
    ),
    conflicts: &[Vec<u8>],
    engine: &wefton_code_index::exclusions::ExclusionEngine,
    path: &Path,
    run: &mut DiffRunner<'_>,
    withheld: &mut Vec<WithheldEntry>,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let (resolution, own) = ranges;
    let mut entries = exact_names(&resolution.entries)?;
    let split = entries.len();
    if let Some(own) = own {
        entries.extend(exact_names(&own.entries)?);
    }
    let end = entries.len();
    let mut seen: BTreeSet<_> = entries.iter().flatten().cloned().collect();
    for conflict in conflicts {
        let name = std::str::from_utf8(conflict).ok()?;
        if seen.insert(name.to_owned()) {
            entries.push(vec![name.into()]);
        }
    }
    *withheld = withheld_entries(engine, path, &entries);
    let extra = ["--no-textconv", "--no-ext-diff", "--no-color"];
    let mut shown = filtered_patch(
        run,
        &resolution.from,
        &resolution.to,
        &extra,
        &entries[..split],
        withheld,
    )?;
    let own = match own {
        Some(range) => filtered_patch(
            run,
            &range.from,
            &range.to,
            &extra,
            &entries[split..end],
            withheld,
        )?,
        None => Vec::new(),
    };
    append_withheld(&mut shown, withheld);
    Some((shown, own))
}

fn build_merge_packet(
    git: &dyn GitRunPort,
    worktree: &Path,
    task: &wefton_state_ports::store::StoredRecord,
    tip: &str,
    parents: Vec<String>,
    whose: &wefton_foundation::git_repo::GitRepo,
    engine: Option<&wefton_code_index::exclusions::ExclusionEngine>,
) -> (MergePacket, Option<Vec<String>>, Vec<String>) {
    if parents.len() > 2 {
        return (
            MergePacket {
                tip: tip.to_string(),
                parents,
                scoped_join: false,
                hidden: Vec::new(),
                conflicted: Vec::new(),
                body: MergeBody::Truncated,
            },
            None,
            Vec::new(),
        );
    }
    let restack = match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => Some(restack),
        _ => None,
    };
    let bound = restack.is_some_and(|restack| {
        string_field(restack, "kind") == Some("join")
            && string_field(restack, "joinTip") == Some(tip)
    });
    let reported =
        bound && restack.is_some_and(|restack| string_field(restack, "state") == Some("reported"));
    let reviewed = restack
        .and_then(|r| bound.then(|| string_field(r, "reviewed")).flatten())
        .unwrap_or(parents[0].as_str());
    let (asked_main, own_base) = match (bound, restack) {
        (true, Some(r)) => (string_field(r, "target"), string_field(r, "joinPrev")),
        _ => (None, None),
    };
    use wefton_execution_ports::join_scope;
    let input = join_scope::JoinDerive {
        reviewed,
        asked_main,
        own_base,
        p1: &parents[0],
        p2: &parents[1],
        tip,
    };
    let mut withheld = Vec::new();
    let derived =
        join_scope::derive_join_with(git, worktree, input, whose, |resolution, own, conflicts| {
            let engine = engine?;
            let mut left = JOIN_REMERGE_MAX_BYTES;
            let mut run = |args: &[&str], _: Option<&[u8]>| {
                let out = join_scope::read_capped(git, worktree, args, left, whose)?;
                left = left.checked_sub(out.bytes.len())?;
                (!out.over && out.exit_code == Some(0)).then_some(out.bytes)
            };
            merge_patches(
                (resolution, own),
                conflicts,
                engine,
                worktree,
                &mut run,
                &mut withheld,
            )
        });
    let protected = withheld
        .iter()
        .filter(|entry| entry.reason == wefton_code_index::exclusions::SkipReason::RedListed)
        .flat_map(|entry| entry.paths.iter().cloned())
        .collect::<BTreeSet<_>>();
    let conflicts: std::collections::HashSet<&str> =
        derived.conflicts.iter().map(String::as_str).collect();
    let hidden: Vec<String> = derived
        .files
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|file| !conflicts.contains(file.as_str()))
        .cloned()
        .collect();
    let body = match (derived.truncated, derived.remerge) {
        (true, _) => MergeBody::Truncated,
        (false, Some(shown)) => MergeBody::Shown(String::from_utf8_lossy(&shown).into_owned()),
        (false, None) => MergeBody::Empty,
    };
    (
        MergePacket {
            tip: tip.to_string(),
            parents,
            scoped_join: reported && withheld.is_empty(),
            hidden,
            conflicted: derived.conflicts,
            body,
        },
        derived.files,
        protected.into_iter().collect(),
    )
}

#[cfg(test)]
mod other_author_tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn fresh() -> GitRepo {
        GitRepo::wefton_made()
    }
    use wefton_foundation::core_error::WeftonError;

    /// The project's identity is Ann; one commit is signed as another.
    struct AuthorGit;

    impl GitRunPort for AuthorGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let answer: &[u8] = match args.last().map(String::as_str) {
                Some("user.name") => b"Ann\n",
                Some("user.email") => b"ann@example.test\n",
                _ => b"Ann <ann@example.test>\0Forged <forged@example.test>\0",
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: answer.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    fn row(fields: &[(&str, &str)]) -> wefton_state_ports::store::StoredRecord {
        wefton_state_ports::store::StoredRecord {
            id: "worker".into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).into(), JsonValue::String((*v).into())))
                .collect(),
        }
    }

    #[test]
    fn an_author_other_than_the_projects_identity_is_named() {
        let worker = row(&[("worktree", "/work")]);
        let task = row(&[("base", "aaaa"), ("tip", "bbbb")]);
        let host = [("HOME".to_string(), "/home/ann".to_string())].into();
        let trust = crate::review_repo::ReviewRepo::test_repo();
        let said = other_authors(
            &AuthorGit,
            &host,
            Some(Path::new("/repo")),
            &trust,
            &worker,
            &task,
            &fresh(),
        )
        .expect("a stranger is named");
        assert!(said.contains("Forged <forged@example.test>"), "{said}");
        assert!(!said.contains("Ann"), "{said}");
    }
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn spaces_are_part_of_a_file_name() {
        assert_eq!(
            super::names(b" f.rs\0f.rs\0f.rs \0").expect("names"),
            [" f.rs", "f.rs", "f.rs "]
        );
    }

    #[test]
    fn a_name_that_is_not_text_fails_the_list() {
        assert!(super::names(b"ok.rs\0\xff\xfe\0").is_none());
    }
}

#[cfg(test)]
mod merge_packet_tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn fresh() -> GitRepo {
        GitRepo::wefton_made()
    }
    use wefton_foundation::core_error::WeftonError;

    const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const P1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const P2: &str = "cccccccccccccccccccccccccccccccccccccccc";

    struct MergeGit;

    impl GitRunPort for MergeGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            // The full derivation: two parents, an automatic merge that
            // conflicts on f.txt, a committed tree that also touches g.txt,
            // and the remerge diff both resolve.
            let answer: &[u8] = if args.iter().any(|arg| arg == "diff") {
                b"diff --git a/f.txt b/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-main\n+both\n"
            } else if args.iter().any(|arg| arg == "rev-list") {
                b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccccccccccc\n"
            } else if args.iter().any(|arg| arg == "merge-tree") {
                b"1111111111111111111111111111111111111111\0:100644 100644 2222222222222222222222222222222222222222 3333333333333333333333333333333333333333 M\tf.txt\0"
            } else if args.iter().any(|arg| arg == "rev-parse") {
                b"4444444444444444444444444444444444444444\n"
            } else if args.iter().any(|arg| arg == "diff-tree") {
                b":100644 100644 5555555555555555555555555555555555555555 6666666666666666666666666666666666666666 M\0f.txt\0:100644 100644 5555555555555555555555555555555555555555 6666666666666666666666666666666666666666 M\0g.txt\0"
            } else {
                b""
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: answer.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    fn row(fields: &[(&str, JsonValue)]) -> wefton_state_ports::store::StoredRecord {
        wefton_state_ports::store::StoredRecord {
            id: "row".into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).into(), v.clone()))
                .collect(),
        }
    }

    #[test]
    fn a_merge_tip_carries_parents_and_remerge_diff() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        let task = row(&[("tip", JsonValue::String(TIP.into()))]);
        let JsonValue::String(text) =
            packet_text_for_assignment(&MergeGit, &worker, &task, None, &fresh())
                .expect("packet text")
        else {
            panic!("packet text must be a string");
        };
        assert!(text.contains(&format!("parents: {P1} {P2}")), "{text}");
        assert!(text.contains("remerge diff:"), "{text}");
        assert!(text.contains("+both"), "{text}");
        assert!(
            !text.contains("judge only the decisions"),
            "a plain merge is no join: {text}"
        );
    }

    #[test]
    fn a_join_names_hidden_changes_first() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        // Three ids, no lists: the packet derives the conflict on f.txt
        // and the hidden touch on g.txt from them.
        let restack = JsonValue::Object(
            [
                ("kind".into(), JsonValue::String("join".into())),
                ("state".into(), JsonValue::String("reported".into())),
                ("reviewed".into(), JsonValue::String(P1.into())),
                ("target".into(), JsonValue::String(P2.into())),
                ("joinTip".into(), JsonValue::String(TIP.into())),
            ]
            .into(),
        );
        let task = row(&[("tip", JsonValue::String(TIP.into())), ("restack", restack)]);
        let JsonValue::String(text) =
            packet_text_for_assignment(&MergeGit, &worker, &task, None, &fresh())
                .expect("packet text")
        else {
            panic!("packet text must be a string");
        };
        assert!(
            text.contains("judge only the decisions in this diff"),
            "{text}"
        );
        assert!(text.contains("conflicting files: f.txt"), "{text}");
        let hidden = text.find("g.txt").expect("hidden file named");
        let conflict = text.find("conflicting files").expect("conflicts named");
        assert!(hidden < conflict, "hidden changes come first: {text}");
    }
}

/// Join packet break-tests: each pins a way a bad or oversized merge
/// must degrade to an honest normal review instead of a silent cut.
#[cfg(test)]
mod join_break_tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn fresh() -> GitRepo {
        GitRepo::wefton_made()
    }
    use wefton_foundation::core_error::WeftonError;

    const OLD_TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NEW_TIP: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const P1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const P2: &str = "cccccccccccccccccccccccccccccccccccccccc";

    /// A worktree whose merge tip carries a live remerge diff; the rev-list
    /// answer always names the two parents, and the derivation answers a
    /// conflict on f.txt resolved by hand.
    struct LiveGit {
        remerge: &'static [u8],
    }

    impl GitRunPort for LiveGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let answer: &[u8] = if args.iter().any(|arg| arg == "diff") {
                self.remerge
            } else if args.iter().any(|arg| arg == "rev-list") {
                b"dddddddddddddddddddddddddddddddddddddddd bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccccccccccc\n"
            } else if args.iter().any(|arg| arg == "merge-tree") {
                b"1111111111111111111111111111111111111111\0:100644 100644 2222222222222222222222222222222222222222 3333333333333333333333333333333333333333 M\tf.txt\0"
            } else if args.iter().any(|arg| arg == "rev-parse") {
                b"4444444444444444444444444444444444444444\n"
            } else if args.iter().any(|arg| arg == "diff-tree") {
                b":100644 100644 5555555555555555555555555555555555555555 6666666666666666666666666666666666666666 M\0f.txt\0"
            } else {
                b""
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: answer.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    struct OctopusGit;

    impl GitRunPort for OctopusGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let answer: &[u8] = if args.iter().any(|arg| arg == "diff") {
                b"diff --git a/f.txt b/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-old\n+new\n"
            } else {
                b"dddddddddddddddddddddddddddddddddddddddd bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccccccccccc eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\n"
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: answer.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    fn row(fields: &[(&str, JsonValue)]) -> wefton_state_ports::store::StoredRecord {
        wefton_state_ports::store::StoredRecord {
            id: "row".into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).into(), v.clone()))
                .collect(),
        }
    }

    /// Half-way: the worker reported a second merge after the verified join.
    /// The row binds the old tip; the packet for the new tip is derived
    /// live from it and unscoped, since the old row contributes nothing.
    #[test]
    fn brk_stale_remerge_is_not_shown_for_a_new_tip() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        let restack = JsonValue::Object(
            [
                ("kind".into(), JsonValue::String("join".into())),
                ("state".into(), JsonValue::String("reported".into())),
                ("reviewed".into(), JsonValue::String(P1.into())),
                ("target".into(), JsonValue::String(P2.into())),
                ("joinTip".into(), JsonValue::String(OLD_TIP.into())),
            ]
            .into(),
        );
        let task = row(&[
            ("tip", JsonValue::String(NEW_TIP.into())),
            ("restack", restack),
        ]);
        let git = LiveGit {
            remerge: b"diff --git a/g.txt b/g.txt\n+++ b/g.txt\n@@ -1 +1 @@\n-old\n+LIVE-MARKER\n",
        };
        let text = merge_text_for_assignment(&git, &worker, &task, &fresh()).expect("packet text");
        assert!(
            text.contains("LIVE-MARKER"),
            "the packet shows the current tip's diff: {text}"
        );
        assert!(
            !text.contains("judge only the decisions in this diff"),
            "a superseded binding scopes nothing: {text}"
        );
    }

    /// Above 200 KB the packet says so and the merge gets a normal review:
    /// it must not also scope the reviewer to "only the decisions".
    #[test]
    fn brk_truncated_join_packet_is_not_scoped() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        let bound = JsonValue::Object(
            [
                ("kind".into(), JsonValue::String("join".into())),
                ("state".into(), JsonValue::String("reported".into())),
                ("reviewed".into(), JsonValue::String(P1.into())),
                ("target".into(), JsonValue::String(P2.into())),
                ("joinTip".into(), JsonValue::String(NEW_TIP.into())),
            ]
            .into(),
        );
        let task = row(&[
            ("tip", JsonValue::String(NEW_TIP.into())),
            ("restack", bound),
        ]);
        let big = vec![b'x'; JOIN_REMERGE_MAX_BYTES + 1];
        // LiveGit borrows a 'static remerge; leak the oversized one.
        let big: &'static [u8] = Box::leak(big.into_boxed_slice());
        let text = merge_text_for_assignment(&LiveGit { remerge: big }, &worker, &task, &fresh())
            .expect("packet text");
        assert!(
            text.contains("judge the merge as a normal review"),
            "{text}"
        );
        assert!(
            !text.contains("judge only the decisions in this diff"),
            "a truncated join is a normal review, not a scoped one: {text}"
        );
        assert!(
            text.starts_with("This merge is judged as a normal review"),
            "the sentence that says so comes FIRST, never cut away: {text}"
        );
    }

    /// Design 4 is for EVERY merge review: an octopus tip carries its
    /// parents and its remerge diff (`git show --remerge-diff` reads an
    /// octopus fine), not the old content diff.
    #[test]
    fn brk_octopus_merge_packet_carries_parents() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        let task = row(&[("tip", JsonValue::String(NEW_TIP.into()))]);
        let text = merge_text_for_assignment(&OctopusGit, &worker, &task, &fresh())
            .expect("an octopus is still a merge with a packet");
        assert!(text.contains("parents:"), "{text}");
        assert!(text.contains("remerge diff"), "{text}");
    }

    /// A worktree whose octopus tip has one enormous per-parent diff:
    /// rev-list names three parents, remerge reads empty (git skips it
    /// for octopus merges), and the parent diff is past the remerge cap.
    struct HugeOctopusGit;

    impl GitRunPort for HugeOctopusGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let stdout: Vec<u8> = if args.iter().any(|arg| arg == "rev-list") {
                b"dddddddddddddddddddddddddddddddddddddddd bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccccccccccc eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\n".to_vec()
            } else if args.iter().any(|arg| arg == "diff") {
                Vec::new()
            } else {
                vec![b'x'; JOIN_REMERGE_MAX_BYTES + 1]
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    /// A per-parent diff past the remerge cap must degrade like an
    /// oversized remerge: the merge gets a normal review instead of
    /// silently embedding (and excerpt-cutting) the diff.
    #[test]
    fn brk_huge_octopus_parent_diff_is_not_shown() {
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        let task = row(&[("tip", JsonValue::String(NEW_TIP.into()))]);
        let text = merge_text_for_assignment(&HugeOctopusGit, &worker, &task, &fresh())
            .expect("an octopus is still a merge with a packet");
        assert!(
            text.contains("judge the merge as a normal review"),
            "an oversized per-parent diff degrades to a normal review: {}",
            text.chars().take(400).collect::<String>()
        );
    }
}

/// Unscoped merge file-list tests: a merge that is not a verified join
/// of this tip derives the worker's files from the merge itself.
#[cfg(test)]
mod unscoped_merge_file_tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn fresh() -> GitRepo {
        GitRepo::wefton_made()
    }
    use wefton_foundation::core_error::WeftonError;

    const TIP: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const P1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const P2: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const AUTO: &str = "1111111111111111111111111111111111111111";

    /// A clean two-parent merge: the automatic merge equals the reported
    /// tree (the worker resolved nothing by hand), while the base..tip
    /// range still holds main's own file, which the old fallback charged.
    struct CleanMergeGit;

    impl GitRunPort for CleanMergeGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let stdout: Vec<u8> = if args.iter().any(|arg| arg == "rev-list") {
                format!("{TIP} {P1} {P2}\n").into_bytes()
            } else if args.iter().any(|arg| arg == "merge-tree") {
                format!("{AUTO}\0").into_bytes()
            } else if args.iter().any(|arg| arg == "rev-parse") {
                format!("{AUTO}\n").into_bytes()
            } else if args.iter().any(|arg| arg == "diff" || arg == "diff-tree") {
                Vec::new()
            } else if args.first().is_some_and(|arg| arg == "diff") {
                b"f.txt\0main-only.txt\0".to_vec()
            } else {
                Vec::new()
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    /// A merge tip whose main side touched `main-only.txt`: the worker's
    /// file list must not charge the worker with main's files.
    #[test]
    fn unscoped_merge_file_list_excludes_main_side() {
        let base = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let tip = TIP;

        let row = |fields: &[(&str, JsonValue)]| wefton_state_ports::store::StoredRecord {
            id: "row".into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).into(), v.clone()))
                .collect(),
        };
        let worker = row(&[(
            "worktree",
            JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        )]);
        // No restackScope: a truncated, octopus or scope-cleared join, or
        // any plain merge, derives the worker's files from the merge
        // itself, never from the base..tip range that holds main's files.
        let task = row(&[
            ("assignedBase", JsonValue::String(base.into())),
            ("tip", JsonValue::String(tip.into())),
        ]);
        let value = prepare_for_assignment(
            &CleanMergeGit,
            Some(&crate::review_repo::ReviewRepo::test_repo()),
            &worker,
            &task,
            &fresh(),
            None,
            Some(
                &wefton_code_index::exclusions::ExclusionEngine::compile(&Default::default())
                    .unwrap(),
            ),
            None,
        )
        .changed_files
        .expect("file list");
        let JsonValue::Object(fields) = &value else {
            panic!("file list must be an object: {value:?}");
        };
        let Some(JsonValue::Array(paths)) = fields.get("paths") else {
            panic!("file list must name paths: {value:?}");
        };
        assert!(
            !paths
                .iter()
                .any(|p| p == &JsonValue::String("main-only.txt".into())),
            "main's own files must not be charged to the worker: {paths:?}"
        );
    }
}

/// The scope is decided AFTER rendering: the narrow instruction stands
/// only when every decision and every name it speaks of is in the text
/// in full. Past the bound the whole packet becomes the normal review,
/// with the sentence that says so FIRST.
#[cfg(test)]
mod scoped_packet_render_tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn fresh() -> GitRepo {
        GitRepo::wefton_made()
    }
    use wefton_foundation::core_error::WeftonError;

    const TIP: &str = "dddddddddddddddddddddddddddddddddddddddd";
    const P1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const P2: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const AUTO: &str = "1111111111111111111111111111111111111111";

    /// A join merge with `conflicts` conflicting names of `name_len`
    /// bytes each and a short hand resolution.
    struct ManyConflictsGit {
        conflicts: usize,
        name_len: usize,
    }

    impl GitRunPort for ManyConflictsGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            let stdout: Vec<u8> = if args.iter().any(|arg| arg == "rev-list") {
                format!("{TIP} {P1} {P2}\n").into_bytes()
            } else if args.iter().any(|arg| arg == "merge-tree") {
                let mut out = format!("{AUTO}\0").into_bytes();
                for index in 0..self.conflicts {
                    let stem = format!("conflict-{index:04}-");
                    let mut name = stem.clone();
                    while name.len() < self.name_len {
                        name.push('x');
                    }
                    out.extend_from_slice(
                        format!("100644 1111111111111111111111111111111111111111 1\t{name}\0")
                            .as_bytes(),
                    );
                }
                out
            } else if args.iter().any(|arg| arg == "rev-parse") {
                format!("{AUTO}\n").into_bytes()
            } else if args.iter().any(|arg| arg == "diff-tree") {
                b":100644 100644 a b M\0kept.txt\0".to_vec()
            } else if args.iter().any(|arg| arg == "diff") {
                b"diff --git a/kept.txt b/kept.txt\nIMPORTANT RESOLUTION\n".to_vec()
            } else {
                Vec::new()
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    fn join_task() -> wefton_state_ports::store::StoredRecord {
        let bound = JsonValue::Object(
            [
                ("kind".into(), JsonValue::String("join".into())),
                ("state".into(), JsonValue::String("reported".into())),
                ("oldBase".into(), JsonValue::String(P1.into())),
                ("reviewed".into(), JsonValue::String(P1.into())),
                ("target".into(), JsonValue::String(P2.into())),
                ("joinTip".into(), JsonValue::String(TIP.into())),
            ]
            .into(),
        );
        wefton_state_ports::store::StoredRecord {
            id: "row".into(),
            version: 1,
            fields: [
                ("tip".into(), JsonValue::String(TIP.into())),
                ("restack".into(), bound),
            ]
            .into(),
        }
    }

    fn worker() -> wefton_state_ports::store::StoredRecord {
        wefton_state_ports::store::StoredRecord {
            id: "row".into(),
            version: 1,
            fields: [(
                "worktree".into(),
                JsonValue::String(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
            )]
            .into(),
        }
    }

    #[test]
    fn fifteen_hundred_long_names_become_a_normal_review() {
        let git = ManyConflictsGit {
            conflicts: 1500,
            name_len: 180,
        };
        let text = merge_text_for_assignment(&git, &worker(), &join_task(), &fresh())
            .expect("packet text");
        assert!(
            !text.contains("judge only the decisions in this diff"),
            "the narrow instruction must not stand over cut lists: {}",
            text.chars().take(300).collect::<String>()
        );
        assert!(
            text.starts_with("This merge is judged as a normal review"),
            "the sentence that says so comes FIRST: {}",
            text.chars().take(300).collect::<String>()
        );
        assert!(
            text.contains("and 1480 more"),
            "the count of the cut names is named: {}",
            text.chars().take(1200).collect::<String>()
        );
        assert!(
            text.contains("(full list in /tmp/worker-changed-files.txt)"),
            "the full list file path is named: {}",
            text.chars().take(1200).collect::<String>()
        );
        assert!(
            !text.contains("git merge-tree") && !text.contains("git diff-tree"),
            "no git listing commands in the packet: {}",
            text.chars().take(1200).collect::<String>()
        );
        assert!(
            text.contains("IMPORTANT RESOLUTION"),
            "the short resolution stays in the packet: {}",
            text.chars().take(1200).collect::<String>()
        );
        assert!(
            text.len() <= DIFF_TEXT_CAP_BYTES,
            "the packet fits the cap: {}",
            text.len()
        );
    }

    #[test]
    fn twenty_short_names_stay_scoped() {
        let git = ManyConflictsGit {
            conflicts: 20,
            name_len: 20,
        };
        let text = merge_text_for_assignment(&git, &worker(), &join_task(), &fresh())
            .expect("packet text");
        assert!(
            text.contains("judge only the decisions in this diff"),
            "twenty short names are all in the text in full: {text}"
        );
        assert!(
            !text.contains("more"),
            "nothing is cut, so no count is named: {text}"
        );
    }

    #[test]
    fn twenty_one_names_become_a_normal_review() {
        let git = ManyConflictsGit {
            conflicts: 21,
            name_len: 20,
        };
        let text = merge_text_for_assignment(&git, &worker(), &join_task(), &fresh())
            .expect("packet text");
        assert!(
            !text.contains("judge only the decisions in this diff"),
            "one cut name already drops the narrow instruction: {text}"
        );
        assert!(
            text.starts_with("This merge is judged as a normal review"),
            "the sentence that says so comes FIRST: {text}"
        );
        assert!(text.contains("and 1 more"), "{text}");
    }

    #[test]
    fn one_overlong_name_becomes_a_normal_review() {
        let git = ManyConflictsGit {
            conflicts: 1,
            name_len: 5000,
        };
        let text = merge_text_for_assignment(&git, &worker(), &join_task(), &fresh())
            .expect("packet text");
        assert!(
            !text.contains("judge only the decisions in this diff"),
            "a shortened name is not in the text in full: {}",
            text.chars().take(500).collect::<String>()
        );
        assert!(
            text.starts_with("This merge is judged as a normal review"),
            "the sentence that says so comes FIRST: {}",
            text.chars().take(500).collect::<String>()
        );
        assert!(
            text.contains("(full list in /tmp/worker-changed-files.txt)"),
            "a single shortened name must still name the full list file: {}",
            text.chars().take(500).collect::<String>()
        );
    }

    #[test]
    fn non_merge_changed_files_list_keeps_all_paths_past_100() {
        struct ManyNonMergeGit;
        impl GitRunPort for ManyNonMergeGit {
            fn run_git(
                &self,
                _: &Path,
                args: &[String],
                _: &wefton_contracts::child_env::ChildEnvironment,
                _: Option<&[u8]>,
                _repo: &wefton_foundation::git_repo::GitRepo,
            ) -> Result<
                wefton_execution_ports::process::GitRunOutput,
                wefton_foundation::core_error::WeftonError,
            > {
                let stdout = if args.iter().any(|a| a == "rev-list") {
                    format!("{TIP} {}\n", "b".repeat(40)).into_bytes()
                } else if args.iter().any(|a| a == "diff") {
                    let mut out = Vec::new();
                    for i in 0..130 {
                        out.extend_from_slice(format!("src/file_{i:03}.rs\0").as_bytes());
                    }
                    out
                } else {
                    Vec::new()
                };
                Ok(wefton_execution_ports::process::GitRunOutput {
                    exit_code: 0,
                    stdout,
                    stderr: Vec::new(),
                })
            }
        }
        let task = wefton_state_ports::store::StoredRecord {
            id: "t1".into(),
            version: 1,
            fields: [
                ("tip".into(), JsonValue::String(TIP.into())),
                ("assignedBase".into(), JsonValue::String("b".repeat(40))),
            ]
            .into(),
        };
        let prepared = prepare_for_assignment(
            &ManyNonMergeGit,
            Some(&crate::review_repo::ReviewRepo::test_repo()),
            &worker(),
            &task,
            &fresh(),
            None,
            None,
            None,
        );
        let full = prepared
            .changed_files_text
            .expect("full changed files text");
        let lines: Vec<&str> = full.lines().collect();
        assert_eq!(lines.len(), 130, "full list must contain all 130 paths");
        assert!(lines.contains(&"src/file_129.rs"));
        let stored = prepared.changed_files.expect("stored changed files");
        let JsonValue::Object(fields) = stored else {
            panic!("expected object");
        };
        let Some(JsonValue::Array(paths)) = fields.get("paths") else {
            panic!("expected paths array");
        };
        assert_eq!(paths.len(), MAX_STORED, "stored metadata caps at 100");
        assert_eq!(
            fields.get("count"),
            Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(130)
            ))
        );
    }
}

#[cfg(test)]
mod filtered_diff_tests {
    use super::*;

    fn test_engine() -> wefton_code_index::exclusions::ExclusionEngine {
        wefton_code_index::exclusions::ExclusionEngine::compile(
            &wefton_code_index::exclusions::ExclusionConfig {
                extra_red_paths: vec!["billing.py".into(), "機密.md".into()],
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn review_merge_filters_paired_names_conflicts_and_own_before_either_patch() {
        use wefton_execution_ports::join_scope::JoinRange;
        let range = |entries| JoinRange {
            from: "tree1".into(),
            to: "tree2".into(),
            entries,
        };
        let mut merge = range(vec![
            vec![b"former".to_vec(), "機密.md".as_bytes().to_vec()],
            vec![b"quoted\"\n".to_vec()],
        ]);
        let own = range(vec![
            vec![b"billing.py".to_vec(), b"moved".to_vec()],
            vec![b"public".to_vec()],
        ]);
        let mut withheld = Vec::new();
        let mut asked = Vec::new();
        let mut run = |args: &[&str], _: Option<&[u8]>| {
            let pos = args.iter().position(|arg| *arg == "--").unwrap();
            asked.extend(args[pos + 1..].iter().map(|arg| arg.to_string()));
            Some(b"public change".to_vec())
        };
        merge_patches(
            (&merge, Some(&own)),
            &[b"private.pem".to_vec()],
            &test_engine(),
            Path::new("."),
            &mut run,
            &mut withheld,
        )
        .unwrap();
        assert_eq!(withheld.len(), 3);
        assert_eq!(asked, [":(literal)quoted\"\n", ":(literal)public"]);
        merge.entries.push(vec![vec![0xff]]);
        assert!(
            merge_patches(
                (&merge, Some(&own)),
                &[],
                &test_engine(),
                Path::new("."),
                &mut |_, _| panic!("undecidable names"),
                &mut withheld
            )
            .is_none()
        );
    }

    /// A canned git: name-status first, then a patch per pathspec
    /// portion. It records every pathspec it was asked for, so a
    /// protected name can be proved never to reach the patch run.
    struct CannedGit {
        asked: std::sync::Mutex<Vec<Vec<String>>>,
    }

    impl CannedGit {
        fn run(&self, args: &[&str]) -> Option<Vec<u8>> {
            self.asked
                .lock()
                .unwrap()
                .push(args.iter().map(|arg| arg.to_string()).collect());
            if args.contains(&"--name-status") {
                // billing.py (listed), private.pem (secret-shaped),
                // a Chinese listed name, a name with " b/", a rename
                // with one protected side, and one public file.
                let mut raw = Vec::new();
                for (status, names) in [
                    ("M", vec!["billing.py"]),
                    ("M", vec!["private.pem"]),
                    ("M", vec!["機密.md"]),
                    ("M", vec!["dir b/public.py"]),
                    ("R100", vec!["old.py", "private.key"]),
                    ("M", vec!["main.py"]),
                ] {
                    raw.extend_from_slice(status.as_bytes());
                    raw.push(0);
                    for name in names {
                        raw.extend_from_slice(name.as_bytes());
                        raw.push(0);
                    }
                }
                return Some(raw);
            }
            // The patch run: answer once per asked name, with bytes
            // that are not UTF-8, so content needs no care.
            let after = args.iter().position(|arg| *arg == "--")?;
            let mut out = Vec::new();
            for name in &args[after + 1..] {
                let name = name.strip_prefix(":(literal)").unwrap_or(name);
                out.extend_from_slice(
                    format!("diff --git a/{name} b/{name}\n+public-{name}\n").as_bytes(),
                );
                out.extend_from_slice(b"+\xff\x00binary\n");
            }
            Some(out)
        }
    }

    #[test]
    fn filtered_diff_never_asks_git_for_protected_names() {
        let root = Path::new("mask-test-root");
        let engine = test_engine();
        let git = CannedGit {
            asked: std::sync::Mutex::new(Vec::new()),
        };
        let mut run = |args: &[&str], _: Option<&[u8]>| git.run(args);
        let made = filtered_diff(&mut run, "aaaa", "bbbb", &["--text"], &engine, root)
            .expect("filtered diff");
        let text = String::from_utf8_lossy(&made.bytes);
        assert!(text.contains("+public-main.py"), "{text}");
        for secret in [
            "SECRETLINE",
            "public-billing.py",
            "public-private.pem",
            "public-機密.md",
            "public-old.py",
            "public-private.key",
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        // The public file inside a folder named with " b/" is judged
        // by its whole name and stays shown.
        assert!(text.contains("public-dir b/public.py"), "{text}");
        assert!(
            made.bytes.windows(2).any(|w| w == b"\xff\x00"),
            "raw bytes pass"
        );
        // One line says how many, which names, and why.
        let line = withheld_line(&made.withheld).expect("withheld line");
        assert!(line.contains("withheld 4 protected files"), "{line}");
        assert!(
            line.contains("\"billing.py\" (on the person's list)"),
            "{line}"
        );
        assert!(
            line.contains("\"private.pem\" (secret-shaped name)"),
            "{line}"
        );
        assert!(
            line.contains("\"機密.md\" (on the person's list)"),
            "{line}"
        );
        assert!(
            line.contains("\"old.py\" -> \"private.key\" (secret-shaped name)"),
            "{line}"
        );
        assert!(text.contains(&line), "{text}");
        // No patch run ever named a protected file.
        let asked = git.asked.lock().unwrap();
        let patch_runs: Vec<_> = asked
            .iter()
            .filter(|args| !args.iter().any(|arg| arg == "--name-status"))
            .collect();
        assert!(!patch_runs.is_empty());
        for run in patch_runs {
            assert!(
                run.iter().any(|arg| arg.starts_with(":(literal)")),
                "{run:?}"
            );
            for name in [
                "billing.py",
                "private.pem",
                "機密.md",
                "old.py",
                "private.key",
            ] {
                assert!(!run.iter().any(|arg| arg == name), "{name} asked: {run:?}");
            }
        }
        // The unreviewed set (the person's list only) comes from the
        // complete names alone.
        assert_eq!(
            protected_names(
                &engine,
                root,
                &["main.py".to_string(), "billing.py".to_string()]
            ),
            vec!["billing.py".to_string()]
        );
        assert_eq!(
            protected_names(&engine, root, &["private.pem".to_string()]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn name_status_parses_renames_with_both_names() {
        let parsed = parse_name_status(b"M\0a.py\0R100\0old.py\0new.py\0").expect("parse");
        assert_eq!(
            parsed,
            vec![
                vec![b"a.py".to_vec()],
                vec![b"old.py".to_vec(), b"new.py".to_vec()]
            ]
        );
        assert!(parse_name_status(b"R100\0only.py\0").is_none());
        assert!(parse_name_status(b"M\0truncated").is_none());
        assert!(parse_name_status(b"X\0unknown\0").is_none());
    }
}

#[test]
fn literal_file_path_does_not_select_private_descendants() {
    let engine = wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            extra_red_paths: vec!["notes/private.txt".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut run = |args: &[&str], _: Option<&[u8]>| {
        if args.contains(&"--name-status") {
            return Some(b"D\0notes\0A\0notes/private.txt\0A\0notes/public.txt\0".to_vec());
        }
        // Git's literal pathspec for the former file also matches the new folder.
        if args.contains(&":(literal)notes") && !args.contains(&":(exclude,literal)notes/") {
            return Some(b"WITHHELD_FIXTURE\n".to_vec());
        }
        Some(b"public change\n".to_vec())
    };
    let diff = filtered_diff(&mut run, "base", "tip", &[], &engine, Path::new(".")).unwrap();
    assert!(
        diff.bytes.starts_with(b"public change\npublic change\n"),
        "{diff:?}"
    );
    assert_eq!(diff.withheld.len(), 1);
}

#[test]
fn filtered_round_diff_counts_a_public_unicode_change() {
    use wefton_review_rules::converge::Changes;
    let engine =
        wefton_code_index::exclusions::ExclusionEngine::compile(&Default::default()).unwrap();
    let mut run = |args: &[&str], _: Option<&[u8]>| {
        if args.contains(&"--name-status") {
            return Some("M\0公開.md\0".as_bytes().to_vec());
        }
        let quoted = |name: &str| {
            if args.contains(&"core.quotepath=false") {
                name.to_owned()
            } else {
                wefton_foundation::git_path::quote_lossless(name.as_bytes())
            }
        };
        Some(
            format!(
                "diff --git {} {}\n@@ -1 +1 @@\n-old\n+new\n",
                quoted("a/公開.md"),
                quoted("b/公開.md")
            )
            .into_bytes(),
        )
    };
    let made = filtered_diff(
        &mut run,
        "base",
        "tip",
        &["-U0", "--text"],
        &engine,
        Path::new("."),
    )
    .unwrap();
    let changes = Changes::from_diff(std::str::from_utf8(&made.bytes).unwrap());
    assert!(changes.touches("公開.md:1"), "{changes:?}");
}
