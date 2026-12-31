//! Path, worktree and option edge tests: same_path, ancestor, normalize, overlap, d8-d10 inputs.
use super::*;

#[test]
fn edge_same_path_empty_is_not_equal_on_linux() {
    assert!(!worktree_git::same_path(
        Path::new(""),
        Path::new("x"),
        "linux"
    ));
    assert!(!worktree_git::same_path(
        Path::new("x"),
        Path::new(""),
        "linux"
    ));
}

#[test]
fn edge_same_path_unknown_platform_is_exact() {
    assert!(!worktree_git::same_path(
        Path::new("A"),
        Path::new("a"),
        "plan9"
    ));
    assert!(worktree_git::same_path(
        Path::new("a"),
        Path::new("a"),
        "plan9"
    ));
}

#[test]
fn edge_is_ancestor_empty_ancestor_prefixes_everything() {
    assert!(worktree_git::is_ancestor(
        Path::new(""),
        Path::new("/a"),
        "linux"
    ));
    assert!(!worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new(""),
        "linux"
    ));
}

#[test]
fn edge_normalize_empty_string_is_refused() {
    let error = normalize_err("", "linux");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(reason_of(&error) == "empty_path", "values differ");
}

#[test]
fn edge_normalize_whitespace_only_is_kept() {
    assert!(normalize_ok("   ", "linux") == "   ", "values differ");
}

#[test]
fn edge_normalize_non_ascii_is_kept() {
    assert!(
        normalize_ok("h\u{e9}llo.js", "linux") == "h\u{e9}llo.js",
        "values differ"
    );
}

#[test]
fn edge_normalize_unknown_platform_is_exact() {
    assert!(normalize_ok("a.js", "plan9") == "a.js", "values differ");
}

#[test]
fn edge_overlap_empty_lists_are_empty() {
    assert!(
        overlap_ok(&[], &[], "linux") == Vec::<String>::new(),
        "values differ"
    );
    assert!(
        overlap_ok(&["a.js"], &[], "linux") == Vec::<String>::new(),
        "values differ"
    );
    assert!(
        overlap_ok(&[], &["b.js"], "linux") == Vec::<String>::new(),
        "values differ"
    );
}

#[test]
fn edge_overlap_skips_empty_entries() {
    assert!(
        overlap_ok(&[""], &["b.js"], "linux") == Vec::<String>::new(),
        "values differ"
    );
    assert!(
        overlap_ok(&["b.js"], &[""], "linux") == Vec::<String>::new(),
        "values differ"
    );
}

#[test]
fn edge_overlap_duplicates_are_reported_once() {
    assert!(
        overlap_ok(&["a.js", "a.js"], &["a.js"], "linux") == string_list(&["a.js"]),
        "values differ"
    );
}

#[test]
fn edge_overlap_unknown_platform_is_exact() {
    assert!(
        overlap_ok(&["A"], &["a"], "plan9") == Vec::<String>::new(),
        "values differ"
    );
    assert!(
        overlap_ok(&["a"], &["a"], "plan9") == string_list(&["a"]),
        "values differ"
    );
}

#[test]
fn edge_overlap_refuses_a_bad_second_list() {
    let error = overlap_err(&["b.js"], &["../x.js"], "linux");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(reason_of(&error) == "path_escapes_repo", "values differ");
}

#[test]
fn edge_create_worktree_whitespace_branch_is_invalid_input() {
    let (_guard, repo, _env) = make_repo("wsbranch");
    let target = _guard.base.join("wt");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: target.clone(),
        branch: "   ".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let error = worktree_git::create_worktree(&request, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(!target.exists());
}

#[test]
fn edge_create_worktree_empty_repo_path_is_invalid_input() {
    let (_guard, repo, _env) = make_repo("emptyrepo");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: PathBuf::new(),
        worktree_path: _guard.base.join("wt"),
        branch: "feature/test-1".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let error = worktree_git::create_worktree(&request, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let _ = repo;
}

#[test]
fn edge_remove_worktree_empty_paths_are_invalid_input() {
    let (_guard, repo, _env) = make_repo("emptyremove");
    let error = worktree_git::remove_worktree(&PathBuf::new(), &repo, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let error = worktree_git::remove_worktree(&repo, &PathBuf::new(), &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(repo.join("README.md").exists());
}

#[test]
fn edge_remove_worktree_second_linked_worktree() {
    let (_guard, repo, _env) = make_repo("secondwt");
    let first = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: _guard.base.join("wt-one"),
        branch: "feature/test-1".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let one = worktree_git::create_worktree(&first, &fresh()).safe();
    let second = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: _guard.base.join("wt-two"),
        branch: "feature/test-2".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let two = worktree_git::create_worktree(&second, &fresh()).safe();
    let removed = worktree_git::remove_worktree(&repo, &one.worktree_path, &fresh()).safe();
    assert!(removed.worktree_path == one.worktree_path, "values differ");
    assert!(!one.worktree_path.exists());
    assert!(two.worktree_path.join("README.md").exists());
}

#[test]
fn edge_delete_branch_empty_inputs_are_invalid_input() {
    let (_guard, repo, _env) = make_repo("emptydelete");
    let error = worktree_git::delete_branch(&PathBuf::new(), "feature/test-1", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let error = worktree_git::delete_branch(&repo, "", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_changed_files_missing_worktree_is_an_io_error() {
    let (_guard, repo, env) = make_repo("missingwt");
    let missing = repo.join("no-such-dir");
    let args = vec!["--version".to_string()];
    let _ = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe();
    let error = worktree_git::changed_files(&missing, "HEAD", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_changed_files_bad_base_ref_is_invalid_input() {
    let (_guard, repo, env) = make_repo("badref");
    let args = vec!["--version".to_string()];
    let _ = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe();
    let error = worktree_git::changed_files(&repo, "-x", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let error = worktree_git::changed_files(&repo, "", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_changed_files_empty_worktree_is_invalid_input() {
    let (_guard, _repo, _env) = make_repo("emptywt");
    let error = worktree_git::changed_files(Path::new(""), "HEAD", &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_exclude_unicode_entry_is_appended_once() {
    let (_guard, repo, _env) = make_repo("unicodentry");
    assert_eq!(
        worktree_git::exclude_from_status(&repo, "donn\u{e9}es/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    );
    assert_eq!(
        worktree_git::exclude_from_status(&repo, "donn\u{e9}es/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::AlreadyPresent
    );
    let exclude = repo.join(".git").join("info").join("exclude");
    let text = std::fs::read_to_string(&exclude).safe();
    let matches = text
        .split(['\r', '\n'])
        .filter(|line| line.trim() == "donn\u{e9}es/")
        .count();
    assert!(matches == 1, "values differ");
}

#[test]
fn edge_same_platform_empty() {
    assert!(!worktree_git::same_path(Path::new("A"), Path::new("a"), ""));
}

#[test]
fn edge_ancestor_platform_empty() {
    assert!(worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new("/a/b"),
        ""
    ));
}

#[test]
fn edge_normalize_platform_empty() {
    assert!(normalize_ok("a/b", "") == "a/b", "path differs");
}

#[test]
fn edge_overlap_platform_empty() {
    assert!(
        overlap_ok(&["a"], &["a"], "") == string_list(&["a"]),
        "overlap differs"
    );
}

#[test]
fn edge_same_platform_space() {
    assert!(!worktree_git::same_path(
        Path::new("A"),
        Path::new("a"),
        " "
    ));
}

#[test]
fn edge_ancestor_platform_space() {
    assert!(worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new("/a/b"),
        " "
    ));
}

#[test]
fn edge_normalize_platform_space() {
    assert!(normalize_ok("a/b", " ") == "a/b", "path differs");
}

#[test]
fn edge_overlap_platform_space() {
    assert!(
        overlap_ok(&["a"], &["a"], " ") == string_list(&["a"]),
        "overlap differs"
    );
}

#[test]
fn edge_same_platform_unicode() {
    assert!(!worktree_git::same_path(
        Path::new("A"),
        Path::new("a"),
        "未知"
    ));
}

#[test]
fn edge_ancestor_platform_unicode() {
    assert!(worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new("/a/b"),
        "未知"
    ));
}

#[test]
fn edge_normalize_platform_unicode() {
    assert!(normalize_ok("a/b", "未知") == "a/b", "path differs");
}

#[test]
fn edge_overlap_platform_unicode() {
    assert!(
        overlap_ok(&["a"], &["a"], "未知") == string_list(&["a"]),
        "overlap differs"
    );
}

#[test]
fn edge_d8_branch_whitespace() {
    let (_guard, repo, _env) = make_repo("branch-space");
    let err = worktree_git::delete_branch(&repo, " ", &fresh()).safe_err();
    assert!(err.code == ErrorCode::InvalidInput);
}

#[test]
fn edge_d8_branch_unicode() {
    let (_guard, repo, _env) = make_repo("branch-unicode");
    let err = worktree_git::delete_branch(&repo, "資料", &fresh()).safe_err();
    assert!(err.code == ErrorCode::InvalidInput);
}

#[test]
fn edge_d8_base_ref_whitespace() {
    let (_guard, repo, _env) = make_repo("ref-space");
    let err = worktree_git::changed_files(&repo, " ", &fresh()).safe_err();
    assert!(err.code == ErrorCode::IoError);
}

#[test]
fn edge_d8_base_ref_unicode() {
    let (_guard, repo, _env) = make_repo("ref-unicode");
    let err = worktree_git::changed_files(&repo, "資料", &fresh()).safe_err();
    assert!(err.code == ErrorCode::IoError);
}

#[test]
fn edge_d8_exclude_empty_entry() {
    let (_guard, repo, _env) = make_repo("empty-entry");
    let returned =
        std::panic::catch_unwind(|| worktree_git::exclude_from_status(&repo, "", &fresh())).is_ok();
    assert!(returned, "exclude call did not return");
}

#[test]
fn edge_d8_exclude_whitespace_entry() {
    let (_guard, repo, _env) = make_repo("space-entry");
    let returned =
        std::panic::catch_unwind(|| worktree_git::exclude_from_status(&repo, " ", &fresh()))
            .is_ok();
    assert!(returned, "exclude call did not return");
}

#[test]
fn edge_d8_exclude_space_repo() {
    let guard = TempGuard::fresh("space-repo");
    let missing = guard.base.join(" ");
    let _outcome = worktree_git::exclude_from_status(&missing, "entry", &fresh());

    #[cfg(not(windows))]
    assert!(!missing.exists());
    #[cfg(windows)]
    assert!(
        std::fs::read_dir(&guard.base).safe().next().is_none(),
        "exclude created an entry"
    );
}

#[test]
fn edge_d8_exclude_unicode_repo() {
    let guard = TempGuard::fresh("unicode-repo");
    let missing = guard.base.join("資料");
    let _outcome = worktree_git::exclude_from_status(&missing, "entry", &fresh());
    assert!(!missing.exists());
}

#[test]
fn edge_d8_run_git_cwd_unicode() {
    let (guard, _repo, env) = make_repo("d8-cwd");
    let result = worktree_git::run_git(
        &guard.base.join("資料"),
        &["--version".into()],
        &env,
        None,
        &fresh(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d8_same_path_a_space() {
    assert!(!worktree_git::same_path(
        Path::new(" "),
        Path::new("x"),
        "linux"
    ));
}

#[test]
fn edge_d8_same_path_a_unicode() {
    assert!(!worktree_git::same_path(
        Path::new("資料"),
        Path::new("x"),
        "linux"
    ));
}

#[test]
fn edge_d8_same_path_b_space() {
    assert!(!worktree_git::same_path(
        Path::new("x"),
        Path::new(" "),
        "linux"
    ));
}

#[test]
fn edge_d8_same_path_b_unicode() {
    assert!(!worktree_git::same_path(
        Path::new("x"),
        Path::new("資料"),
        "linux"
    ));
}

#[test]
fn edge_d8_is_ancestor_ancestor_space() {
    assert!(!worktree_git::is_ancestor(
        Path::new(" "),
        Path::new("/a/b"),
        "linux"
    ));
}

#[test]
fn edge_d8_is_ancestor_ancestor_unicode() {
    assert!(!worktree_git::is_ancestor(
        Path::new("資料"),
        Path::new("/a/b"),
        "linux"
    ));
}

#[test]
fn edge_d8_is_ancestor_child_space() {
    assert!(!worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new(" "),
        "linux"
    ));
}

#[test]
fn edge_d8_is_ancestor_child_unicode() {
    assert!(!worktree_git::is_ancestor(
        Path::new("/a"),
        Path::new("資料"),
        "linux"
    ));
}

#[test]
fn edge_d8_remove_worktree_repo_path_space() {
    let (_guard, repo, _env) = make_repo("d8-path");
    let result = worktree_git::remove_worktree(Path::new(" "), &repo, &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn edge_d8_remove_worktree_repo_path_unicode() {
    let (guard, repo, _env) = make_repo("d8-path");
    let result = worktree_git::remove_worktree(&guard.base.join("資料"), &repo, &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d8_remove_worktree_worktree_path_space() {
    let (_guard, repo, _env) = make_repo("d8-path");
    let result = worktree_git::remove_worktree(&repo, Path::new(" "), &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn edge_d8_remove_worktree_worktree_path_unicode() {
    let (guard, repo, _env) = make_repo("d8-path");
    let result = worktree_git::remove_worktree(&repo, &guard.base.join("資料"), &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn edge_d8_delete_branch_repo_path_space() {
    let (_guard, _repo, _env) = make_repo("d8-path");
    let result = worktree_git::delete_branch(Path::new(" "), "feature/test-1", &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn edge_d8_delete_branch_repo_path_unicode() {
    let (guard, _repo, _env) = make_repo("d8-path");
    let result = worktree_git::delete_branch(&guard.base.join("資料"), "feature/test-1", &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d8_changed_files_worktree_path_space() {
    let (_guard, _repo, _env) = make_repo("d8-path");
    let result = worktree_git::changed_files(Path::new(" "), "HEAD", &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

#[test]
fn edge_d8_changed_files_worktree_path_unicode() {
    let (guard, _repo, _env) = make_repo("d8-path");
    let result = worktree_git::changed_files(&guard.base.join("資料"), "HEAD", &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d9_git_unicode_arg() {
    let (_guard, repo, env) = make_repo("unicode-arg");
    let result = worktree_git::run_git(&repo, &["資料".into()], &env, None, &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d9_git_whitespace_input() {
    let (_guard, repo, env) = make_repo("space-input");
    let result = worktree_git::run_git(&repo, &["stripspace".into()], &env, Some(b" \n"), &fresh());
    assert!(matches!(result, Ok(ref out) if out.is_empty()));
}

#[test]
fn edge_d9_overlap_a_space() {
    assert!(overlap_ok(&[" "], &[" "], "linux") == string_list(&[" "]));
}

#[test]
fn edge_d9_overlap_a_unicode() {
    assert!(overlap_ok(&["資料"], &["資料"], "linux") == string_list(&["資料"]));
}

#[test]
fn edge_d9_overlap_b_space() {
    assert!(overlap_ok(&[" "], &[" "], "linux") == string_list(&[" "]));
}

#[test]
fn edge_d9_overlap_b_unicode() {
    assert!(overlap_ok(&["資料"], &["資料"], "linux") == string_list(&["資料"]));
}

#[test]
fn edge_d9_overlap_b_duplicates() {
    assert!(overlap_ok(&["a"], &["a", "a"], "linux") == string_list(&["a"]));
}

#[test]
fn edge_d9_request_unknown_base() {
    let (guard, repo, _env) = make_repo("unknown-base");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo,
        worktree_path: guard.base.join("wt"),
        branch: "feature/d9".into(),
        base_ref: "nonexistent-d9".into(),
    };
    let result = worktree_git::create_worktree(&request, &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::IoError));
}

#[test]
fn edge_d9_request_unicode_branch() {
    let (guard, repo, _env) = make_repo("unicode-branch");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo,
        worktree_path: guard.base.join("wt"),
        branch: "資料".into(),
        base_ref: "HEAD".into(),
    };
    let result = worktree_git::create_worktree(&request, &fresh());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::InvalidInput));
}

fn d9_git_environment(key: &str, value: &str) -> bool {
    let (_guard, repo, mut env) = make_repo("d9-env");
    env.insert(key.into(), value.into());
    let result = worktree_git::run_git(&repo, &["--version".into()], &env, None, &fresh());
    matches!(result, Ok(ref out) if !out.is_empty())
}

#[test]
fn edge_d9_env_empty_value() {
    assert!(d9_git_environment("D9", ""));
}
#[test]
fn edge_d9_env_space_value() {
    assert!(d9_git_environment("D9", " "));
}
#[test]
fn edge_d9_env_unicode_value() {
    assert!(d9_git_environment("D9", "資料"));
}
#[test]
fn edge_d9_env_missing_key() {
    assert!(d9_git_environment("D9_OTHER", "x"));
}
#[test]
fn edge_d9_env_extra_key() {
    assert!(d9_git_environment("D9_EXTRA", "x"));
}

#[test]
fn edge_d9_git_zero_byte() {
    let (_guard, repo, env) = make_repo("zero-byte");
    let result =
        worktree_git::run_git(&repo, &["stripspace".into()], &env, Some(b"\0\n"), &fresh());
    assert!(matches!(result, Ok(ref out) if out.as_slice() == b"\0\n"));
}

#[test]
fn edge_d9_git_duplicate_bytes() {
    let (_guard, repo, env) = make_repo("duplicate-byte");
    let result =
        worktree_git::run_git(&repo, &["stripspace".into()], &env, Some(b"xx\n"), &fresh());
    assert!(matches!(result, Ok(ref out) if out.as_slice() == b"xx\n"));
}

#[test]
fn edge_d10_delete_existing_branch_control() {
    let (_guard, repo, env) = make_repo("d10-delete-control");
    run_git_ok(&repo, &["branch", "existing-d10"], &env, None);
    let result = worktree_git::delete_branch(&repo, "existing-d10", &fresh());
    assert!(matches!(result, Ok(())), "existing branch deletion failed");
    let listed = run_git_ok(&repo, &["branch", "--list", "existing-d10"], &env, None);
    assert!(
        listed.is_empty(),
        "existing branch still listed after deletion"
    );
}

#[test]
fn edge_d10_delete_unknown_branch() {
    let (_guard, repo, env) = make_repo("d10-delete-unknown");
    run_git_ok(&repo, &["branch", "existing-d10"], &env, None);
    let result = worktree_git::delete_branch(&repo, "nonexistent-d10", &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::IoError),
        "wrong branch error"
    );
}

#[test]
fn edge_d10_changed_files_existing_ref_control() {
    let (_guard, repo, _env) = make_repo("d10-ref-control");
    let result = worktree_git::changed_files(&repo, "HEAD", &fresh());
    assert!(
        matches!(result, Ok(ref files) if files.is_empty()),
        "existing ref failed"
    );
}

#[test]
fn edge_d10_changed_files_unknown_ref() {
    let (_guard, repo, _env) = make_repo("d10-ref-unknown");
    let result = worktree_git::changed_files(&repo, "nonexistent-d10", &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::IoError),
        "wrong ref error"
    );
}
