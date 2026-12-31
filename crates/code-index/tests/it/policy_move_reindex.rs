//! ACCEPTANCE: the exclusion-policy fingerprint covers.
//! everything that decides whether a file is indexed, including the data-dir
//! location where a rule depends on it. A file excluded before a data-dir
//! move and allowed after it is found after the next build (no stale
//! generation reuse).

use std::path::Path;

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{NoopPublishHook, RepoIndexPaths};
use wefton_code_index::incremental::{IncrementalBuildRequest, build_incremental_base_with};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::structure::{
    ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use wefton_code_index::text_layer::Fts5TrigramBackend;

use crate::support::{ScratchDir, commit_all, find_with, init_git_repo, write_file};

/// Minimal `pub fn <name>` extractor with a fixed grammar version.
struct FnExtractor;

impl StructureExtractor for FnExtractor {
    fn grammar_version(&self) -> &str {
        "fn-fixture:1"
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        if !path.ends_with(".rs") {
            return ExtractionOutcome::UnsupportedLanguage;
        }
        let Ok(text) = std::str::from_utf8(content) else {
            return ExtractionOutcome::ParserFailed {
                reason: "non_utf8".into(),
            };
        };
        let scope = path.trim_end_matches(".rs").replace('/', "::");
        let mut symbols = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            let line_no = (idx + 1) as u32;
            if let Some(rest) = line.trim().strip_prefix("pub fn ")
                && let Some(name) = rest.split('(').next()
            {
                let name = name.trim().to_owned();
                symbols.push(ExtractedSymbol {
                    name: name.clone(),
                    qualified_name: format!("{scope}::{name}"),
                    kind: SymbolKind::Function,
                    scope: scope.clone(),
                    line: line_no,
                    end_line: line_no,
                    col: 1,
                });
            }
        }
        ExtractionOutcome::Extracted {
            language: "rust".into(),
            symbols,
            refs: Vec::new(),
            has_error: false,
        }
    }
}

fn build(
    backend: &Fts5TrigramBackend,
    extractor: &FnExtractor,
    hook: &mut NoopPublishHook,
    data_dir: &Path,
    repo_root: &Path,
    rev: String,
) -> wefton_code_index::incremental::IncrementalBuildReport {
    build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.to_path_buf(),
            repo_id: "repo-move".into(),
            repo_root: repo_root.to_path_buf(),
            rev,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(1_000),
        },
        backend,
        extractor,
        hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build")
}

fn symbol_found(
    backend: &Fts5TrigramBackend,
    extractor: &FnExtractor,
    data_dir: &Path,
    worktree_root: &Path,
    query: &str,
) -> bool {
    let paths = RepoIndexPaths::new(data_dir, "repo-move").expect("paths");
    let mut request = FindRequest::for_paths(FindSubcommand::Symbol, query, &paths);
    request.worktree_root = Some(worktree_root.to_path_buf());
    request.byte_budget = 64_000;
    let answer = find_with(&request, backend, extractor).expect("find");
    answer.envelope["data"]["results"]
        .as_array()
        .is_some_and(|results| !results.is_empty())
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("copy dst");
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir.strip_prefix(src).expect("prefix");
        let target = dst.join(rel);
        std::fs::create_dir_all(&target).expect("copy dir");
        for entry in std::fs::read_dir(&dir).expect("read src").flatten() {
            if entry.file_type().expect("type").is_dir() {
                stack.push(entry.path());
            } else {
                std::fs::copy(entry.path(), target.join(entry.file_name())).expect("copy file");
            }
        }
    }
}

#[test]
fn newly_allowed_file_is_found_after_data_dir_move() {
    let scratch = ScratchDir::new("policy-move");
    // A user red-list rule that EXPANDS the data dir (`~/...` expands
    // against the data folder too, which stands in as one more home): it
    // excludes the repo's `src` tree while the repo lives under the old
    // data dir. Paths are canonicalized so the comparison with the
    // canonicalized rule expansion is exact on every host.
    let data_a = scratch.path.join("A");
    std::fs::create_dir_all(&data_a).expect("data dir A");
    std::fs::write(data_a.join("red-list.txt"), "~/worktrees/r/src\n").expect("user rule");
    let repo_a = data_a.join("worktrees").join("r");
    init_git_repo(&repo_a);
    write_file(
        &repo_a,
        "src/needle.rs",
        b"pub fn needle_in_haystack() -> u32 { 7 }\n",
    );
    write_file(
        &repo_a,
        "src/other.rs",
        b"pub fn other_one() -> u32 { 1 }\n",
    );
    let c1 = commit_all(&repo_a, "one");
    let data_a = data_a.canonicalize().expect("canon A");
    let repo_a = repo_a.canonicalize().expect("canon repo A");

    let backend = Fts5TrigramBackend::default();
    let extractor = FnExtractor;
    let mut noop = NoopPublishHook;

    let first = build(&backend, &extractor, &mut noop, &data_a, &repo_a, c1);
    assert_eq!(first.mode, "full", "first build is full");
    assert!(
        !symbol_found(&backend, &extractor, &data_a, &repo_a, "needle_in_haystack"),
        "control: the red-listed file is absent before the move"
    );
    assert!(
        !symbol_found(&backend, &extractor, &data_a, &repo_a, "other_one"),
        "control: the sibling is absent too"
    );

    // Migrate: the data dir (with its index) moves to B while the repo
    // moves out from under it; an unrelated file changes.
    let data_b = scratch.path.join("B");
    std::fs::rename(&data_a, &data_b).expect("move data dir");
    let data_b = data_b.canonicalize().expect("canon B");
    let repo_b = scratch.path.join("repos").join("r");
    copy_dir(&data_b.join("worktrees").join("r"), &repo_b);
    let repo_b = repo_b.canonicalize().expect("canon repo B");
    write_file(
        &repo_b,
        "src/other.rs",
        b"pub fn other_one() -> u32 { 2 }\n",
    );
    let c2 = commit_all(&repo_b, "two");

    let report = build(&backend, &extractor, &mut noop, &data_b, &repo_b, c2);
    assert_eq!(
        report.mode, "full",
        "the move changes the policy, so the next build is full, not reused"
    );
    assert!(
        symbol_found(&backend, &extractor, &data_b, &repo_b, "needle_in_haystack"),
        "the newly allowed file is found after the next build"
    );
    assert!(
        symbol_found(&backend, &extractor, &data_b, &repo_b, "other_one"),
        "control: the changed file is found too"
    );
}
