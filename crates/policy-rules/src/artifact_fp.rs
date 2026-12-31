#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintScope {
    WholeWorktree,
    Paths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathEntryKind {
    Regular,
    Directory,
    Symlink,
    Missing,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContentEntry {
    pub path: String,
    pub entry_kind: crate::artifact_fp::PathEntryKind,
    pub executable: bool,
    pub content_hash: Option<String>,
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactFingerprint {
    pub format: u32,
    pub head: String,
    pub scope: crate::artifact_fp::FingerprintScope,
    pub diff_sha256: Option<String>,
    pub files_sha256: Option<String>,
    pub file_hashes: std::collections::BTreeMap<String, crate::artifact_fp::PathContentEntry>,
    pub paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub file_count: u64,
    pub recorded_at: std::time::SystemTime,
}

pub fn compute_worktree_fingerprint(
    head: &str,
    diff: &[u8],
    entries: &[crate::artifact_fp::PathContentEntry],
    recorded_at: std::time::SystemTime,
) -> crate::artifact_fp::ArtifactFingerprint {
    let sorted = normalized(entries);
    let mut digest_input = diff.to_vec();
    digest_input.extend_from_slice(tuples_json(&sorted).as_bytes());
    let mut fingerprint = path_scope(head, &sorted, recorded_at);
    fingerprint.scope = FingerprintScope::WholeWorktree;
    fingerprint.diff_sha256 = Some(wefton_foundation::sha256_hex(&digest_input));
    fingerprint
}

pub fn compute_path_fingerprint(
    head: &str,
    entries: &[crate::artifact_fp::PathContentEntry],
    recorded_at: std::time::SystemTime,
) -> crate::artifact_fp::ArtifactFingerprint {
    path_scope(head, &normalized(entries), recorded_at)
}

pub fn review_matches_fingerprint(
    recorded: &crate::artifact_fp::ArtifactFingerprint,
    current: &crate::artifact_fp::ArtifactFingerprint,
) -> bool {
    if recorded.format != 2 || current.format != 2 {
        return false;
    }
    match recorded.scope {
        FingerprintScope::Paths => {
            matches!(current.scope, FingerprintScope::Paths)
                && recorded.files_sha256 == current.files_sha256
                && recorded.paths == current.paths
        }
        FingerprintScope::WholeWorktree => {
            matches!(current.scope, FingerprintScope::WholeWorktree)
                && recorded.head == current.head
                && recorded.diff_sha256 == current.diff_sha256
        }
    }
}

fn normalized(entries: &[PathContentEntry]) -> Vec<&PathContentEntry> {
    let mut sorted: Vec<&PathContentEntry> =
        entries.iter().filter(|e| !e.path.is_empty()).collect();
    sorted.sort_by(|a, b| a.path.encode_utf16().cmp(b.path.encode_utf16()));
    sorted.dedup_by(|later, earlier| later.path == earlier.path);
    sorted
}

fn path_scope(
    head: &str,
    sorted: &[&PathContentEntry],
    at: std::time::SystemTime,
) -> ArtifactFingerprint {
    let paths: Vec<String> = sorted.iter().map(|e| e.path.clone()).collect();
    ArtifactFingerprint {
        format: 2,
        head: head.to_string(),
        scope: FingerprintScope::Paths,
        diff_sha256: None,
        files_sha256: Some(wefton_foundation::sha256_hex(
            tuples_json(sorted).as_bytes(),
        )),
        file_hashes: sorted
            .iter()
            .map(|e| (e.path.clone(), copy_entry(e)))
            .collect(),
        file_count: paths.len() as u64,
        changed_paths: paths.clone(),
        paths,
        recorded_at: at,
    }
}

fn copy_entry(entry: &PathContentEntry) -> PathContentEntry {
    PathContentEntry {
        path: entry.path.clone(),
        entry_kind: match entry.entry_kind {
            PathEntryKind::Regular => PathEntryKind::Regular,
            PathEntryKind::Directory => PathEntryKind::Directory,
            PathEntryKind::Symlink => PathEntryKind::Symlink,
            PathEntryKind::Missing => PathEntryKind::Missing,
            PathEntryKind::Other => PathEntryKind::Other,
        },
        executable: entry.executable,
        content_hash: entry.content_hash.clone(),
        link_target: entry.link_target.clone(),
    }
}

fn tuples_json(sorted: &[&PathContentEntry]) -> String {
    let mut out = String::from("[");
    for (i, e) in sorted.iter().enumerate() {
        let (kind, value) = match e.entry_kind {
            PathEntryKind::Regular => ("regular", e.content_hash.as_deref()),
            PathEntryKind::Directory => ("directory", None),
            PathEntryKind::Symlink => ("symlink", e.link_target.as_deref()),
            PathEntryKind::Missing => ("missing", None),
            PathEntryKind::Other => ("other", None),
        };
        out.push_str(if i == 0 { "[" } else { ",[" });
        json_string(&mut out, &e.path);
        out.push_str(&format!(",\"{kind}\",{},", e.executable));
        match value {
            Some(v) => json_string(&mut out, v),
            None => out.push_str("null"),
        }
        out.push(']');
    }
    out.push(']');
    out
}

pub(crate) fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}
