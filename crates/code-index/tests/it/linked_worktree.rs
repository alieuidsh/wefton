//! R8 code index: the indexed project is a linked worktree. The base build and the find
//! query both run their git through the record value.

use std::cell::Cell;
use std::time::Instant;

use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::RepoIndexPaths;
use wefton_code_index::query::{
    FindRequest, FindSubcommand, execute_find_with_manual_clock_and_backend,
};
use wefton_code_index::text_layer::Fts5TrigramBackend;

use crate::support::{ScratchDir, commit_all, git, init_git_repo, write_file};

struct PlainExtractor;

impl wefton_code_index::structure::StructureExtractor for PlainExtractor {
    fn grammar_version(&self) -> &str {
        "linked:1"
    }

    fn extract(
        &self,
        _path: &str,
        _content: &[u8],
    ) -> wefton_code_index::structure::ExtractionOutcome {
        wefton_code_index::structure::ExtractionOutcome::UnsupportedLanguage
    }
}

#[test]
// gitrepo-reviewed: build_and_find_on_a_linked_worktree_project
fn build_and_find_on_a_linked_worktree_project() {
    let scratch = ScratchDir::new("linked-index");
    let main = scratch.path.join("main");
    init_git_repo(&main);
    write_file(
        &main,
        "src/needle.rs",
        b"pub fn LINKED_NEEDLE_UNIQUE() {}\n",
    );
    commit_all(&main, "linked base");
    let linked = scratch.path.join("linked");
    git(
        &main,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    assert!(linked.join(".git").is_file(), "a linked worktree");

    let data_dir = scratch.path.join("data");
    // The row the person's open would have stored for this linked worktree.
    let common = main.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    let whose = wefton_foundation::git_repo::GitRepo::project_record(&stored);
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-linked".into(),
            repo_root: linked.clone(),
            rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(40_000),
        },
        &whose,
    )
    .expect("build on a linked project");
    let paths = RepoIndexPaths::new(&data_dir, "repo-linked").unwrap();

    let backend = Fts5TrigramBackend::default();
    let extractor = PlainExtractor;
    let mut req = FindRequest::for_paths(FindSubcommand::Files, "needle.rs", &paths);
    req.worktree_root = Some(linked.clone());
    req.repo_root = Some(linked.clone());
    let resp = execute_find_with_manual_clock_and_backend(
        &req,
        &backend,
        &extractor,
        &Cell::new(Instant::now()),
        &mut |_, _| {},
        &whose,
    )
    .unwrap();
    assert_eq!(resp.envelope["index"], "ready");
    assert!(
        !resp.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "find hits the linked file: {}",
        resp.encoded_json
    );
}

#[test]
fn standalone_copy_missing_base_commit_builds_overlay_without_corrupting_base_status() {
    let scratch = ScratchDir::new("standalone-overlay");
    let main = scratch.path.join("main");
    init_git_repo(&main);
    write_file(&main, "src/keep.rs", b"pub fn KEEP_FN() {}\n");
    write_file(&main, "src/change.rs", b"pub fn OLD_FN() {}\n");
    write_file(&main, "src/drop.rs", b"pub fn DROP_FN() {}\n");
    commit_all(&main, "initial");

    // Create a standalone copy (own .git dir) before advancing main.
    let copy = scratch.path.join("worker-copy");
    git(
        &scratch.path,
        &["clone", main.to_str().unwrap(), copy.to_str().unwrap()],
    );
    assert!(copy.join(".git").is_dir(), "standalone git copy");

    // Advance main so base_commit is NOT present in the standalone copy.
    write_file(&main, "src/main_only.rs", b"pub fn MAIN_ONLY() {}\n");
    commit_all(&main, "promoted base");

    let data_dir = scratch.path.join("data");
    // Both repositories are scratch folders this test itself just made, so the
    // no-input case (d) fits, as in every sibling test of this folder.
    let main_whose = wefton_foundation::git_repo::GitRepo::wefton_made();
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-standalone".into(),
            repo_root: main.clone(),
            rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(50_000),
        },
        &main_whose,
    )
    .expect("base build");
    let paths = RepoIndexPaths::new(&data_dir, "repo-standalone").unwrap();
    let status_before = std::fs::read_to_string(paths.repo_dir.join("LAST_BUILD_STATUS.json"))
        .expect("base status");

    // Modify and delete files inside the standalone copy.
    git(&copy, &["config", "user.name", "Test"]);
    git(&copy, &["config", "user.email", "test@example.invalid"]);
    write_file(&copy, "src/change.rs", b"pub fn NEW_FN() {}\n");
    std::fs::remove_file(copy.join("src/drop.rs")).unwrap();
    commit_all(&copy, "worker edit");

    let copy_whose = wefton_foundation::git_repo::GitRepo::wefton_made();
    let backend = Fts5TrigramBackend::default();
    let extractor = PlainExtractor;
    let report = wefton_code_index::overlay::build_space_overlay(
        &wefton_code_index::overlay::OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-standalone".into(),
            space_id: "worker-1".into(),
            repo_root: copy.clone(),
            space_rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            bounds: wefton_code_index::bounds::IndexBounds::default(),
            published_at_ms: Some(51_000),
        },
        &backend,
        &extractor,
        &copy_whose,
    )
    .expect("overlay should fall back to tree-vs-base-blob comparison");

    // Changed file + main_only.rs (missing in copy -> tombstone) + drop.rs (tombstone).
    assert!(report.changed_files >= 1, "{report:?}");
    assert!(report.tombstone_files >= 2, "{report:?}");
    let status_after = std::fs::read_to_string(paths.repo_dir.join("LAST_BUILD_STATUS.json"))
        .expect("status after overlay");
    assert_eq!(
        status_before, status_after,
        "overlay build must never overwrite base LAST_BUILD_STATUS.json"
    );
}
