use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{MessagePriority, MessageType};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::core_path_key::path_key_text;
use wefton_policy_rules::artifact_fp::{
    ArtifactFingerprint, FingerprintScope, PathContentEntry, PathEntryKind,
    compute_path_fingerprint, compute_worktree_fingerprint, review_matches_fingerprint,
};
use wefton_policy_rules::path_fingerprint::{message_fingerprint, same_path, worktree_key};

const AA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const EMPTY_LIST: &str = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";

fn t() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_792_195_200)
}

fn entry(
    path: &str,
    kind: PathEntryKind,
    executable: bool,
    hash: Option<&str>,
    target: Option<&str>,
) -> PathContentEntry {
    PathContentEntry {
        path: path.to_string(),
        entry_kind: kind,
        executable,
        content_hash: hash.map(String::from),
        link_target: target.map(String::from),
    }
}

fn regular(path: &str, hash: &str) -> PathContentEntry {
    entry(path, PathEntryKind::Regular, false, Some(hash), None)
}

fn e1() -> PathContentEntry {
    regular("tracked.txt", AA)
}

fn is_hex64(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_some_and(|s| s.len() == 64 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
}

fn files_of(entries: &[PathContentEntry]) -> Option<String> {
    compute_path_fingerprint("h1", entries, t()).files_sha256
}

fn diff_of(diff: &[u8], entries: &[PathContentEntry]) -> Option<String> {
    compute_worktree_fingerprint("h1", diff, entries, t()).diff_sha256
}

fn record(
    scope: FingerprintScope,
    head: &str,
    diff: Option<&str>,
    files: Option<&str>,
    paths: &[&str],
) -> ArtifactFingerprint {
    ArtifactFingerprint {
        format: 2,
        head: head.to_string(),
        scope,
        diff_sha256: diff.map(String::from),
        files_sha256: files.map(String::from),
        file_hashes: BTreeMap::new(),
        paths: paths.iter().map(|p| p.to_string()).collect(),
        changed_paths: Vec::new(),
        file_count: 0,
        recorded_at: t(),
    }
}

fn whole(head: &str, diff: &str) -> ArtifactFingerprint {
    record(FingerprintScope::WholeWorktree, head, Some(diff), None, &[])
}

fn scoped(head: &str, files: &str, paths: &[&str]) -> ArtifactFingerprint {
    record(FingerprintScope::Paths, head, None, Some(files), paths)
}

fn envelope() -> Envelope {
    let mut body = BTreeMap::new();
    body.insert("text".to_string(), JsonValue::String("x".to_string()));
    Envelope {
        schema_version: "1.0".to_string(),
        message_id: "msg_1".to_string(),
        project_id: "proj_1".to_string(),
        from: "agent:a".to_string(),
        to: "agent:a".to_string(),
        message_type: MessageType::Info,
        body,
        idempotency_key: "idem_1".to_string(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: MessagePriority::Low,
        response_required: false,
        context_policy: None,
    }
}

fn fp(message: &Envelope) -> String {
    message_fingerprint(message)
}

#[test]
fn p_fingerprint_worktree_stable_same_inputs() {
    let first = compute_worktree_fingerprint("h1", b"diff A", &[e1()], t());
    let second = compute_worktree_fingerprint("h1", b"diff A", &[e1()], t());
    assert!(is_hex64(&first.diff_sha256));
    assert!(is_hex64(&first.files_sha256));
    assert_eq!(first.diff_sha256, second.diff_sha256);
    assert_eq!(first.files_sha256, second.files_sha256);
    assert_eq!(first.format, 2);
    assert!(matches!(first.scope, FingerprintScope::WholeWorktree));
    assert_eq!(first.head, "h1");
    assert_eq!(first.recorded_at, t());
}

#[test]
fn p_fingerprint_changes_with_tracked_diff() {
    assert_ne!(diff_of(b"diff A", &[e1()]), diff_of(b"diff B", &[e1()]));
}

#[test]
fn p_fingerprint_changes_with_new_untracked_entry() {
    let before = compute_worktree_fingerprint("h1", b"diff A", &[e1()], t());
    let after =
        compute_worktree_fingerprint("h1", b"diff A", &[e1(), regular("untracked.txt", AA)], t());
    assert_eq!(before.head, after.head);
    assert_ne!(before.diff_sha256, after.diff_sha256);
}

#[test]
fn p_fingerprint_changes_with_untracked_content_hash() {
    let a = diff_of(b"diff A", &[regular("untracked.txt", AA)]);
    let b = diff_of(b"diff A", &[regular("untracked.txt", BB)]);
    assert_ne!(a, b);
}

#[test]
fn p_fingerprint_diff_not_dependent_on_recorded_at() {
    let early = compute_worktree_fingerprint("h1", b"diff A", &[e1()], t());
    let later =
        compute_worktree_fingerprint("h1", b"diff A", &[e1()], t() + Duration::from_secs(60));
    assert_eq!(early.diff_sha256, later.diff_sha256);
}

#[test]
fn p_fingerprint_beyond_truncated_list() {
    let many = |last: &str| -> Vec<PathContentEntry> {
        (0..201)
            .map(|i| regular(&format!("u{i:03}.txt"), if i == 200 { last } else { AA }))
            .collect()
    };
    assert_ne!(diff_of(b"diff A", &many(AA)), diff_of(b"diff A", &many(BB)));
}

#[test]
fn p_fingerprint_path_scope_shape() {
    let fp = compute_path_fingerprint("h1", &[regular("b.txt", AA), regular("a.txt", AA)], t());
    assert!(matches!(fp.scope, FingerprintScope::Paths));
    assert_eq!(fp.format, 2);
    assert_eq!(fp.head, "h1");
    assert_eq!(fp.paths, vec!["a.txt", "b.txt"]);
    assert_eq!(fp.file_count, 2);
    assert_eq!(fp.diff_sha256, None);
    assert!(is_hex64(&fp.files_sha256));
    assert_eq!(
        fp.file_hashes.keys().collect::<Vec<_>>(),
        vec!["a.txt", "b.txt"]
    );
    assert_eq!(fp.recorded_at, t());
}

#[test]
fn p_fingerprint_path_order_independent() {
    let ba = compute_path_fingerprint("h1", &[regular("b.txt", AA), regular("a.txt", AA)], t());
    let ab = compute_path_fingerprint("h1", &[regular("a.txt", AA), regular("b.txt", AA)], t());
    assert_eq!(ba.files_sha256, ab.files_sha256);
    assert_eq!(ba.paths, ab.paths);
}

#[test]
fn p_fingerprint_path_binds_executable_mode() {
    let exec = entry("tracked.txt", PathEntryKind::Regular, true, Some(AA), None);
    let plain = entry("tracked.txt", PathEntryKind::Regular, false, Some(AA), None);
    assert_ne!(files_of(&[exec]), files_of(&[plain]));
}

#[test]
fn p_fingerprint_path_binds_symlink_vs_regular() {
    let link = entry(
        "link.txt",
        PathEntryKind::Symlink,
        false,
        None,
        Some("tracked.txt"),
    );
    assert_ne!(files_of(&[link]), files_of(&[regular("link.txt", AA)]));
    let symlink_aa = entry("link.txt", PathEntryKind::Symlink, false, None, Some(AA));
    assert_ne!(
        files_of(&[symlink_aa]),
        files_of(&[regular("link.txt", AA)])
    );
}

#[test]
fn p_fingerprint_path_binds_symlink_target() {
    let a = entry(
        "link.txt",
        PathEntryKind::Symlink,
        false,
        None,
        Some("a.txt"),
    );
    let b = entry(
        "link.txt",
        PathEntryKind::Symlink,
        false,
        None,
        Some("b.txt"),
    );
    assert_ne!(files_of(&[a]), files_of(&[b]));
}

#[test]
fn p_fingerprint_path_binds_entry_kind_missing() {
    let missing = entry("x.txt", PathEntryKind::Missing, false, None, None);
    assert_ne!(
        files_of(std::slice::from_ref(&missing)),
        files_of(&[regular("x.txt", AA)])
    );
    let regular_no_hash = entry("x.txt", PathEntryKind::Regular, false, None, None);
    assert_ne!(files_of(&[missing]), files_of(&[regular_no_hash]));
}

#[test]
fn p_review_match_whole_same_head_and_diff() {
    assert!(review_matches_fingerprint(
        &whole("h1", AA),
        &whole("h1", AA)
    ));
}

#[test]
fn p_review_match_whole_head_differs() {
    assert!(!review_matches_fingerprint(
        &whole("h1", AA),
        &whole("h2", AA)
    ));
}

#[test]
fn p_review_match_whole_diff_differs() {
    assert!(!review_matches_fingerprint(
        &whole("h1", AA),
        &whole("h1", BB)
    ));
}

#[test]
fn p_review_match_ignores_recorded_at() {
    let mut current = whole("h1", AA);
    current.recorded_at = t() + Duration::from_secs(3600);
    current.file_count = 7;
    assert!(review_matches_fingerprint(&whole("h1", AA), &current));
}

#[test]
fn p_review_match_recorded_format_not_2() {
    let mut recorded = whole("h1", AA);
    recorded.format = 1;
    assert!(!review_matches_fingerprint(&recorded, &whole("h1", AA)));
}

#[test]
fn p_review_match_current_format_not_2() {
    let mut current = whole("h1", AA);
    current.format = 3;
    assert!(!review_matches_fingerprint(&whole("h1", AA), &current));
}

#[test]
fn p_review_match_paths_same_hash_and_paths() {
    let recorded = scoped("h1", AA, &["a.txt", "b.txt"]);
    assert!(review_matches_fingerprint(
        &recorded,
        &scoped("h1", AA, &["a.txt", "b.txt"])
    ));
}

#[test]
fn p_review_match_paths_hash_differs() {
    let recorded = scoped("h1", AA, &["a.txt", "b.txt"]);
    assert!(!review_matches_fingerprint(
        &recorded,
        &scoped("h1", BB, &["a.txt", "b.txt"])
    ));
}

#[test]
fn p_review_match_paths_list_differs() {
    let recorded = scoped("h1", AA, &["a.txt"]);
    assert!(!review_matches_fingerprint(
        &recorded,
        &scoped("h1", AA, &["a.txt", "b.txt"])
    ));
}

#[test]
fn p_review_match_paths_ignores_head() {
    let recorded = scoped("h1", AA, &["a.txt", "b.txt"]);
    assert!(review_matches_fingerprint(
        &recorded,
        &scoped("h2", AA, &["a.txt", "b.txt"])
    ));
}

#[test]
fn p_review_match_recorded_paths_current_whole() {
    let recorded = scoped("h1", AA, &["a.txt"]);
    let current = record(
        FingerprintScope::WholeWorktree,
        "h1",
        Some(AA),
        Some(AA),
        &["a.txt"],
    );
    assert!(!review_matches_fingerprint(&recorded, &current));
}

#[test]
fn p_review_match_recorded_whole_current_paths() {
    assert!(!review_matches_fingerprint(
        &whole("h1", AA),
        &scoped("h1", AA, &["a.txt"])
    ));
    let mut same_diff = scoped("h1", AA, &["a.txt"]);
    same_diff.diff_sha256 = Some(AA.to_string());
    assert!(!review_matches_fingerprint(&whole("h1", AA), &same_diff));
}

#[test]
fn f15_same_path_darwin_folds_case() {
    assert!(same_path("/Repo/A", "/repo/a", "darwin"));
}

#[test]
fn f15_same_path_linux_case_significant() {
    assert!(!same_path("/Repo/A", "/repo/a", "linux"));
}

#[test]
fn f15_same_path_win32_folds_case() {
    assert!(same_path("/Repo/A", "/repo/a", "win32"));
}

#[test]
fn f15_worktree_key_trailing_separator_darwin() {
    let slash = worktree_key("/Repo/A/", "darwin");
    let plain = worktree_key("/repo/a", "darwin");
    assert_eq!(path_key_text(&slash), path_key_text(&plain));
}

#[test]
fn f15_worktree_key_linux_case_differs() {
    let upper = worktree_key("/Repo/A", "linux");
    let lower = worktree_key("/repo/a", "linux");
    assert_ne!(path_key_text(&upper), path_key_text(&lower));
}

#[test]
fn f15_same_path_different_paths_false() {
    assert!(!same_path("/repo/a", "/repo/b", "linux"));
    assert!(!same_path("/repo/a", "/repo/ab", "darwin"));
}

#[test]
fn f15_same_path_dot_segment_linux() {
    assert!(same_path("/repo/x/../a", "/repo/a", "linux"));
    assert!(same_path("/repo/./a", "/repo/a", "linux"));
}

#[test]
fn f15_same_path_win32_space() {
    assert!(same_path("D:\\My Repo\\WT", "d:\\my repo\\wt", "win32"));
}

#[test]
fn f15_same_path_win32_cjk() {
    assert!(same_path("D:\\專案\\Repo", "d:\\專案\\repo", "win32"));
    assert!(!same_path("D:\\專案\\A", "D:\\專案\\B", "win32"));
}

#[test]
fn f15_same_path_win32_drive_root() {
    assert!(same_path("C:\\", "c:\\", "win32"));
}

#[test]
fn f15_same_path_win32_unc() {
    assert!(same_path(
        "\\\\SERVER\\Share\\x",
        "\\\\server\\share\\x",
        "win32"
    ));
}

#[test]
fn f15_same_path_win32_trailing_separator() {
    assert!(same_path("D:\\Repo\\WT\\", "d:\\repo\\wt", "win32"));
}

#[test]
fn f15_same_path_win32_dot_segment() {
    assert!(same_path("D:\\Repo\\.\\WT", "d:\\repo\\wt", "win32"));
    assert!(same_path("C:\\Repo\\a\\..\\b", "c:\\repo\\b", "win32"));
}

#[test]
fn f15_same_path_win32_mixed_separators() {
    assert!(same_path("D:\\Repo\\WT", "d:/repo/wt", "win32"));
}

#[test]
fn f15_message_fingerprint_same_content_equal() {
    let mut other = envelope();
    other.message_id = "msg_2".to_string();
    other.thread_id = Some("thr_2".to_string());
    other.correlation_id = Some("cor_2".to_string());
    other.idempotency_key = "idem_2".to_string();
    assert_eq!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_from() {
    let mut other = envelope();
    other.from = "agent:b".to_string();
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_to() {
    let mut other = envelope();
    other.to = "agent:b".to_string();
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_type() {
    let mut other = envelope();
    other.message_type = MessageType::Question;
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_body() {
    let mut other = envelope();
    other
        .body
        .insert("text".to_string(), JsonValue::String("y".to_string()));
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_priority() {
    let mut other = envelope();
    other.priority = MessagePriority::High;
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_response_required() {
    let mut other = envelope();
    other.response_required = true;
    assert_ne!(fp(&envelope()), fp(&other));
}

#[test]
fn f15_message_fingerprint_differs_task_id() {
    let mut other = envelope();
    other.task_id = Some("task_1".to_string());
    assert_ne!(fp(&envelope()), fp(&other));
    assert_eq!(fp(&envelope()), fp(&envelope()));
    assert!(fp(&envelope()).contains("\"taskId\":null"));
}

#[test]
fn p_fingerprint_worktree_digest_matches_reference() {
    let u = regular("u.txt", AA);
    assert_eq!(
        diff_of(b"diff A", &[u]).as_deref(),
        Some("5cd10a60d73d480febf6a8203ec50633b655f3e171867af706c04d6383edd143")
    );
}

#[test]
fn p_fingerprint_path_digest_matches_reference() {
    let link = entry("l", PathEntryKind::Symlink, false, None, Some("a.txt"));
    assert_eq!(
        files_of(&[link, regular("a.txt", AA)]).as_deref(),
        Some("aa58fcbfe8ce81f4a5c3d551d4a0f12b24da95f303fce955b5e836877ad0e0db")
    );
}

#[test]
fn e_fp_head_text_kept() {
    for head in ["h1", "", " ", "頭/分支"] {
        let wt = compute_worktree_fingerprint(head, b"diff A", &[e1()], t());
        let ps = compute_path_fingerprint(head, &[e1()], t());
        assert_eq!(wt.head, head);
        assert_eq!(ps.head, head);
        assert_eq!(wt.diff_sha256, diff_of(b"diff A", &[e1()]));
        assert_eq!(ps.files_sha256, files_of(&[e1()]));
    }
}

#[test]
fn e_fp_diff_bytes_edges() {
    assert_eq!(diff_of(b"", &[]).as_deref(), Some(EMPTY_LIST));
    let e1_only = "58824bee5d1468e223511d626b7f5b66c709e1f411fe682250e1d8370525258f";
    assert_eq!(diff_of(b"", &[e1()]).as_deref(), Some(e1_only));
    assert_ne!(diff_of(b" \n", &[e1()]), diff_of(b"", &[e1()]));
    let binary = diff_of(&[0xff, 0xfe, 0xe5, 0xb0], &[e1()]);
    assert!(is_hex64(&binary));
    assert_ne!(binary, diff_of(b"", &[e1()]));
}

#[test]
fn e_fp_entries_empty_list() {
    let wt = compute_worktree_fingerprint("h1", b"", &[], t());
    let ps = compute_path_fingerprint("h1", &[], t());
    assert_eq!(wt.diff_sha256.as_deref(), Some(EMPTY_LIST));
    assert_eq!(wt.file_count, 0);
    assert!(wt.paths.is_empty() && wt.changed_paths.is_empty());
    assert!(wt.file_hashes.is_empty());
    assert_eq!(ps.files_sha256.as_deref(), Some(EMPTY_LIST));
    assert_eq!(ps.file_count, 0);
    assert!(ps.file_hashes.is_empty() && ps.paths.is_empty());
}

#[test]
fn e_fp_entries_empty_path_dropped() {
    let with_empty = [regular("", BB), e1()];
    assert_eq!(files_of(&with_empty), files_of(&[e1()]));
    assert_eq!(diff_of(b"diff A", &with_empty), diff_of(b"diff A", &[e1()]));
    assert_eq!(
        compute_path_fingerprint("h1", &with_empty, t()).paths,
        vec!["tracked.txt"]
    );
    assert_eq!(
        compute_worktree_fingerprint("h1", b"diff A", &with_empty, t()).paths,
        vec!["tracked.txt"]
    );
}

#[test]
fn e_fp_entries_whitespace_path_kept() {
    let wt = compute_worktree_fingerprint("h1", b"", &[regular(" ", AA)], t());
    let ps = compute_path_fingerprint("h1", &[regular(" ", AA)], t());
    assert_eq!(wt.paths, vec![" "]);
    assert_eq!(wt.file_count, 1);
    assert_eq!(ps.paths, vec![" "]);
    assert_eq!(ps.file_count, 1);
    assert_ne!(wt.diff_sha256.as_deref(), Some(EMPTY_LIST));
    assert_ne!(files_of(&[regular(" ", AA)]).as_deref(), Some(EMPTY_LIST));
}

#[test]
fn e_fp_entries_non_ascii_escaped() {
    let expected = "5ccf5dd328c3af040085068de89b639c60e8fffd974e2aacf9690b3b4c5e2ea0";
    let odd = || regular("專案\"\n\u{1}.txt", AA);
    assert_eq!(files_of(&[odd()]).as_deref(), Some(expected));
    assert_eq!(diff_of(b"", &[odd()]).as_deref(), Some(expected));
}

#[test]
fn e_fp_entries_duplicate_first_wins() {
    let dup = [regular("a.txt", AA), regular("a.txt", BB)];
    assert_eq!(files_of(&dup), files_of(&[regular("a.txt", AA)]));
    assert_eq!(diff_of(b"d", &dup), diff_of(b"d", &[regular("a.txt", AA)]));
    assert_eq!(
        compute_worktree_fingerprint("h1", b"d", &dup, t()).file_count,
        1
    );
    assert_eq!(compute_path_fingerprint("h1", &dup, t()).file_count, 1);
}

#[test]
fn e_fp_entries_absent_value_null() {
    let expected = "ca5bc2346e575ee14211764d223cc4902bdb4ef4b8690f14e8a7b1417d4583d6";
    let no_hash = || entry("a.txt", PathEntryKind::Regular, false, None, None);
    assert_eq!(files_of(&[no_hash()]).as_deref(), Some(expected));
    assert_eq!(diff_of(b"", &[no_hash()]).as_deref(), Some(expected));
}

#[test]
fn e_fp_entries_extra_fields_ignored() {
    let expected = "7829854a0c72da8a854c683f7b4422343cfd4498751b603f38fa5a6bbf537d67";
    let extra = || {
        vec![
            entry("o", PathEntryKind::Other, true, Some(AA), Some("t")),
            entry("m", PathEntryKind::Missing, false, Some(AA), Some("t")),
            entry("d", PathEntryKind::Directory, false, Some(AA), Some("t")),
        ]
    };
    assert_eq!(files_of(&extra()).as_deref(), Some(expected));
    assert_eq!(diff_of(b"", &extra()).as_deref(), Some(expected));
    let regular_with_target = entry("a.txt", PathEntryKind::Regular, false, Some(AA), Some("t"));
    assert_eq!(
        diff_of(b"", std::slice::from_ref(&regular_with_target)),
        diff_of(b"", &[regular("a.txt", AA)])
    );
    assert_eq!(
        files_of(&[regular_with_target]),
        files_of(&[regular("a.txt", AA)])
    );
}

#[test]
fn e_fp_entries_hash_text_as_given() {
    let expected = "9ad0eaeacda5baed9015e250a3ff208e4d6d0ba04b1127fdcf5a075da3ecaf03";
    assert_eq!(files_of(&[regular("a.txt", "")]).as_deref(), Some(expected));
    assert_eq!(
        diff_of(b"", &[regular("a.txt", "")]).as_deref(),
        Some(expected)
    );
}

#[test]
fn e_fp_recorded_at_edges() {
    let before_epoch = UNIX_EPOCH - Duration::from_secs(1);
    for at in [UNIX_EPOCH, before_epoch] {
        let wt = compute_worktree_fingerprint("h1", b"diff A", &[e1()], at);
        let ps = compute_path_fingerprint("h1", &[e1()], at);
        assert_eq!(wt.recorded_at, at);
        assert_eq!(ps.recorded_at, at);
        assert_eq!(wt.diff_sha256, diff_of(b"diff A", &[e1()]));
        assert_eq!(ps.files_sha256, files_of(&[e1()]));
    }
}

#[test]
fn e_review_match_absent_digests() {
    let none_whole = record(FingerprintScope::WholeWorktree, "h1", None, None, &[]);
    let none_whole_2 = record(FingerprintScope::WholeWorktree, "h1", None, None, &[]);
    assert!(review_matches_fingerprint(&none_whole, &none_whole_2));
    assert!(!review_matches_fingerprint(&none_whole, &whole("h1", AA)));
    let none_paths = record(FingerprintScope::Paths, "h1", None, None, &["a.txt"]);
    let none_paths_2 = record(FingerprintScope::Paths, "h1", None, None, &["a.txt"]);
    assert!(review_matches_fingerprint(&none_paths, &none_paths_2));
    assert!(!review_matches_fingerprint(
        &none_paths,
        &scoped("h1", AA, &["a.txt"])
    ));
}

#[test]
fn e_review_match_format_edges() {
    let with_format = |format: u32| ArtifactFingerprint {
        format,
        ..whole("h1", AA)
    };
    assert!(review_matches_fingerprint(&with_format(2), &with_format(2)));
    for other in [0, 1, 3] {
        assert!(!review_matches_fingerprint(
            &with_format(other),
            &with_format(2)
        ));
        assert!(!review_matches_fingerprint(
            &with_format(2),
            &with_format(other)
        ));
    }
}

#[test]
fn e_review_match_text_edges() {
    assert!(review_matches_fingerprint(&whole("", AA), &whole("", AA)));
    assert!(!review_matches_fingerprint(&whole(" ", AA), &whole("", AA)));
    assert!(!review_matches_fingerprint(&whole("", AA), &whole(" ", AA)));
    assert!(review_matches_fingerprint(
        &whole("頭", AA),
        &whole("頭", AA)
    ));
    assert!(review_matches_fingerprint(
        &scoped("h1", AA, &[]),
        &scoped("h1", AA, &[])
    ));
    let mut unread = whole("h1", AA);
    unread.file_count = 9;
    unread.changed_paths = vec!["x".to_string()];
    unread.recorded_at = UNIX_EPOCH;
    unread.files_sha256 = Some(BB.to_string());
    assert!(review_matches_fingerprint(&unread, &whole("h1", AA)));
    let one = scoped("h1", AA, &["a.txt"]);
    let dup = scoped("h1", AA, &["a.txt", "a.txt"]);
    assert!(!review_matches_fingerprint(&dup, &one));
    assert!(!review_matches_fingerprint(&one, &dup));
}

#[test]
fn e_same_path_text_edges() {
    assert!(same_path("", "", "linux"));
    assert!(same_path("", ".", "linux"));
    assert!(same_path(" ", " ", "linux"));
    assert!(!same_path(" ", "", "linux"));
    assert!(same_path("a/../b", "b", "linux"));
    assert!(same_path("/a/../..", "/", "linux"));
    assert!(same_path("/repo//a", "/repo/a", "linux"));
    assert!(same_path("/Ä/ü", "/ä/Ü", "darwin"));
    assert!(!same_path("/Ä/ü", "/ä/Ü", "linux"));
}

#[test]
fn e_same_path_platform_edges() {
    for platform in ["", " ", "freebsd", "平台"] {
        assert!(!same_path("/Repo", "/repo", platform));
        assert!(!same_path("a\\b", "a/b", platform));
        assert!(same_path("/repo/./a/", "/repo/a", platform));
    }
}

#[test]
fn e_worktree_key_forms() {
    let key = |p: &str, platform: &str| path_key_text(&worktree_key(p, platform)).to_string();
    assert_eq!(key("", "linux"), ".");
    assert_eq!(key(" ", "linux"), " ");
    assert_eq!(key("//x//y/", "linux"), "/x/y");
    assert_eq!(key("D:/Repo/./WT/", "win32"), "d:\\repo\\wt");
    assert_eq!(key("\\\\Server\\Share", "win32"), "\\\\server\\share\\");
    assert_eq!(key("C:\\..", "win32"), "c:\\");
    assert_eq!(key("/Repo/專案", "darwin"), "/repo/專案");
    assert_eq!(key("/Repo/A", "freebsd"), "/Repo/A");
    assert_eq!(key("/Repo/A", " "), "/Repo/A");
    assert_eq!(key("/Repo/A", "平台"), "/Repo/A");
    assert_eq!(key("a\\B", ""), "a\\B");
}

#[test]
fn e_message_fingerprint_canonical_text() {
    assert_eq!(
        message_fingerprint(&envelope()),
        "{\"body\":{\"text\":\"x\"},\"from\":\"agent:a\",\"priority\":\"low\",\
         \"responseRequired\":false,\"taskId\":null,\"to\":\"agent:a\",\"type\":\"INFO\"}"
    );
    let mut other = envelope();
    other.from = String::new();
    other.to = " ".to_string();
    other.task_id = Some(String::new());
    other.message_type = MessageType::TaskAssign;
    other.priority = MessagePriority::Urgent;
    other.body = BTreeMap::new();
    assert_eq!(
        message_fingerprint(&other),
        "{\"body\":{},\"from\":\"\",\"priority\":\"urgent\",\"responseRequired\":false,\
         \"taskId\":\"\",\"to\":\" \",\"type\":\"TASK_ASSIGN\"}"
    );
}

#[test]
fn e_message_fingerprint_body_values() {
    let mut other = envelope();
    let num = |n: JsonNumber| JsonValue::Number(n);
    let values = [
        ("b_zero", num(JsonNumber::Signed(0))),
        ("c_neg", num(JsonNumber::Signed(-1))),
        ("d_small", num(JsonNumber::Float(1.5e-7))),
        ("e_big", num(JsonNumber::Float(1e21))),
        ("f_whole", num(JsonNumber::Float(2.0))),
        ("g_negzero", num(JsonNumber::Float(-0.0))),
        ("h_nan", num(JsonNumber::Float(f64::NAN))),
        ("i_max", num(JsonNumber::Unsigned(u64::MAX))),
        (
            "j_list",
            JsonValue::Array(vec![JsonValue::Null, JsonValue::Bool(true)]),
        ),
        ("Z_text", JsonValue::String("專\t".to_string())),
    ];
    other.body = values
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    let text = message_fingerprint(&other);
    assert!(text.starts_with(
        "{\"body\":{\"Z_text\":\"專\\t\",\"b_zero\":0,\"c_neg\":-1,\"d_small\":1.5e-7,\
         \"e_big\":1e+21,\"f_whole\":2,\"g_negzero\":0,\"h_nan\":null,\
         \"i_max\":18446744073709552000,\"j_list\":[null,true]},"
    ));
}
