//! ACCEPTANCE: resolver contract (9 closed kinds, 3-rung exact/scoped/name ladder.
//! 20-candidate cap on name rung, deterministic output, unsupported_language default).

use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::structure::{
    EdgeKind, MAX_NAME_CANDIDATES, NoGrammarsExtractor, ResolutionRung, StoredRef, StoredSymbol,
    StructureExtractor, SymbolKind, resolve_references,
};

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

#[test]
fn closed_symbol_kinds_and_three_rung_resolution_with_20_cap() {
    assert_eq!(SymbolKind::ALL.len(), 9);
    for kind in SymbolKind::ALL {
        assert_eq!(SymbolKind::parse(kind.as_str()), Some(*kind));
    }
    assert_eq!(SymbolKind::parse("unknown_kind"), None);

    let mut symbols = vec![
        // Exact match target (same file + same scope).
        StoredSymbol {
            symbol_id: 1,
            file_id: 10,
            path: "src/a.rs".into(),
            name: "helper".into(),
            qualified_name: "a::helper".into(),
            kind: SymbolKind::Function,
            scope: "a".into(),
            line: 10,
            end_line: 15,
            col: 1,
        },
        // Scoped match target (different file, same module scope `net::tls`).
        StoredSymbol {
            symbol_id: 2,
            file_id: 11,
            path: "src/net_b.rs".into(),
            name: "handshake".into(),
            qualified_name: "net::tls::handshake".into(),
            kind: SymbolKind::Method,
            scope: "net::tls".into(),
            line: 20,
            end_line: 30,
            col: 5,
        },
    ];

    // 25 ambiguous definitions of `run` across files -> Rung 3 (`name`) must cap at 20!
    for i in 0..25usize {
        symbols.push(StoredSymbol {
            symbol_id: 100 + i as i64,
            file_id: 100 + i as i64,
            path: format!("src/mod_{i:02}.rs"),
            name: "run".into(),
            qualified_name: format!("m{i}::run"),
            kind: SymbolKind::Function,
            scope: format!("m{i}"),
            line: 5,
            end_line: 12,
            col: 1,
        });
    }

    let refs = vec![
        // Should hit Rung 1: exact (same file + same scope).
        StoredRef {
            ref_id: 1,
            file_id: 10,
            path: "src/a.rs".into(),
            name: "helper".into(),
            kind: EdgeKind::Call,
            scope: "a".into(),
            caller_symbol_id: Some(1),
            line: 12,
            col: 9,
        },
        // Should hit Rung 2: scoped (same module scope `net::tls`).
        StoredRef {
            ref_id: 2,
            file_id: 12,
            path: "src/net_a.rs".into(),
            name: "handshake".into(),
            kind: EdgeKind::Call,
            scope: "net::tls".into(),
            caller_symbol_id: None,
            line: 40,
            col: 9,
        },
        // Should hit Rung 3: name (25 candidates -> capped strictly at 20).
        StoredRef {
            ref_id: 3,
            file_id: 999,
            path: "src/caller.rs".into(),
            name: "run".into(),
            kind: EdgeKind::Call,
            scope: "other".into(),
            caller_symbol_id: None,
            line: 7,
            col: 5,
        },
    ];

    let edges1 = resolve_references(&symbols, &refs);
    let edges2 = resolve_references(&symbols, &refs);
    assert_eq!(edges1, edges2, "resolver must be deterministic");

    let exact_edges: Vec<_> = edges1.iter().filter(|e| e.ref_id == 1).collect();
    assert_eq!(exact_edges.len(), 1);
    assert_eq!(exact_edges[0].rung, ResolutionRung::Exact);
    assert_eq!(exact_edges[0].confidence, "high");
    assert_eq!(exact_edges[0].to_symbol_id, 1);

    let scoped_edges: Vec<_> = edges1.iter().filter(|e| e.ref_id == 2).collect();
    assert_eq!(scoped_edges.len(), 1);
    assert_eq!(scoped_edges[0].rung, ResolutionRung::Scoped);
    assert_eq!(scoped_edges[0].confidence, "medium");
    assert_eq!(scoped_edges[0].to_symbol_id, 2);

    let name_edges: Vec<_> = edges1.iter().filter(|e| e.ref_id == 3).collect();
    assert_eq!(name_edges.len(), MAX_NAME_CANDIDATES);
    assert!(name_edges.iter().all(|e| e.rung == ResolutionRung::Name));
    assert!(name_edges.iter().all(|e| e.confidence == "lead"));
    // Deterministic ordering by path: first 20 are mod_00..mod_19 -> symbol_id 100..119.
    assert_eq!(name_edges[0].to_symbol_id, 100);
    assert_eq!(name_edges[19].to_symbol_id, 119);
}

#[test]
fn unsupported_language_yields_zero_i2_rows_and_reports_status() {
    let scratch = ScratchDir::new("ci03-unsupported");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "README.xyz", b"plain text note\n");
    let commit = commit_all(&repo_root, "add unsupported file");

    let ext = NoGrammarsExtractor;
    assert_eq!(
        ext.extract("README.xyz", b"plain text"),
        wefton_code_index::structure::ExtractionOutcome::UnsupportedLanguage
    );

    let report = build_base_index(
        &BaseBuildRequest {
            data_dir,
            repo_id: "repo-unsup".into(),
            repo_root,
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(4_000_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");
    assert_eq!(report.symbol_count, 0);
    assert_eq!(report.edge_count, 0);
    assert_eq!(report.structure_status, "unsupported_language");
}
