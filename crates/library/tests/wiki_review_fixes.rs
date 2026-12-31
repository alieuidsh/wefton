#![allow(missing_docs)]
use std::fs;
use wefton_library::keyword::Fts5Backend;
use wefton_library::wiki::eval::run_wiki_ab_eval;

fn tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
fn eval_preserves_existing_scratch_named_library() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(data.join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let old = data.join("wiki-eval-scratch");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("valuable.md"), "keep me").unwrap();
    run_wiki_ab_eval(data, &Fts5Backend::new(tokenize)).unwrap();
    assert_eq!(
        fs::read_to_string(old.join("valuable.md")).unwrap(),
        "keep me"
    );
}

#[test]
fn eval_does_not_recommend_without_measured_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(
        tmp.path().join("config/wiki.json"),
        r#"{"enabled":true,"max_pages_per_batch":1}"#,
    )
    .unwrap();
    let report = run_wiki_ab_eval(tmp.path(), &Fts5Backend::new(tokenize)).unwrap();
    assert_eq!(
        report.wiki_pages, 3,
        "evaluation must use its complete fixed fixture"
    );
    assert!(
        report.decisions.iter().all(|d| d.verdict != "adopt"),
        "unmeasured workload, costs and baselines cannot justify adoption"
    );
}

#[test]
fn failed_eval_preserves_existing_directory() {
    use wefton_library::keyword::{KeywordBackend, KeywordHit, KeywordSync};
    struct Failing;
    impl KeywordBackend for Failing {
        fn sync_tx(
            &self,
            _: &wefton_storage::st_store::LibraryTransaction<'_>,
        ) -> rusqlite::Result<KeywordSync> {
            Err(rusqlite::Error::InvalidQuery)
        }
        fn search(
            &self,
            _: &rusqlite::Connection,
            _: &str,
            _: usize,
        ) -> rusqlite::Result<Vec<KeywordHit>> {
            Err(rusqlite::Error::InvalidQuery)
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let old = tmp.path().join("wiki-eval-scratch");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("valuable.md"), "keep").unwrap();
    assert!(run_wiki_ab_eval(tmp.path(), &Failing).is_err());
    assert_eq!(fs::read_to_string(old.join("valuable.md")).unwrap(), "keep");
    assert!(fs::read_dir(tmp.path()).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".wiki-eval-")
    }));
}

#[test]
fn disabled_wiki_operations_refuse_without_writes_or_backend_calls() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_foundation::core_error::ErrorCode;
    use wefton_library::{
        AddRequest, Registry,
        keyword::{KeywordBackend, KeywordHit, KeywordSync},
        wiki::{
            QueryIntent, ReusableAnswerRequest, SourceCitation, WikiDraftBatch,
            WikiGuidedFindRequest, WikiPageProposal, apply_wiki_batch, init_wiki_library,
            run_deterministic_lint, save_reusable_answer, sha256_hex, wiki_guided_find,
        },
    };
    struct Count(AtomicUsize);
    impl KeywordBackend for Count {
        fn sync_tx(
            &self,
            _: &wefton_storage::st_store::LibraryTransaction<'_>,
        ) -> rusqlite::Result<KeywordSync> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(rusqlite::Error::InvalidQuery)
        }
        fn search(
            &self,
            _: &rusqlite::Connection,
            _: &str,
            _: usize,
        ) -> rusqlite::Result<Vec<KeywordHit>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(rusqlite::Error::InvalidQuery)
        }
    }
    fn snapshot(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(path);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        fs::read(&path).unwrap(),
                    );
                }
            }
        }
        files
    }
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let src = tmp.path().join("src");
    let wiki = tmp.path().join("wiki");
    fs::create_dir_all(data.join("config")).unwrap();
    fs::create_dir(&src).unwrap();
    fs::create_dir(&wiki).unwrap();
    let config = data.join("config/wiki.json");
    fs::write(&config, r#"{"enabled":true}"#).unwrap();
    let content = "quota 29 percent\n";
    fs::write(src.join("a.md"), content).unwrap();
    let r = Registry::new(data.clone());
    for (id, root) in [("src", src), ("wiki", wiki)] {
        r.add(AddRequest {
            root,
            scope: "global".into(),
            id: Some(id.into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    }
    init_wiki_library(&r, "wiki", "topic").unwrap();
    let fts = Fts5Backend::new(tokenize);
    r.index_with_backends("src", Some(&fts), None, true)
        .unwrap();
    r.index_with_backends("wiki", Some(&fts), None, true)
        .unwrap();
    fs::write(&config, r#"{"enabled":false}"#).unwrap();
    let before = snapshot(tmp.path());
    let backend = Count(AtomicUsize::new(0));
    let citation = SourceCitation {
        library: "src".into(),
        path: "a.md".into(),
        line_start: 1,
        line_end: 1,
        page: None,
        source_sha256: sha256_hex(content.as_bytes()),
    };
    let proposal = WikiPageProposal {
        page_path: "page.md".into(),
        title: "t".into(),
        body_markdown: "quota".into(),
        citations: vec![citation.clone()],
        links: vec![],
    };
    assert_eq!(
        init_wiki_library(&r, "wiki", "topic").unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        apply_wiki_batch(
            &r,
            "wiki",
            &WikiDraftBatch {
                batch_id: "b".into(),
                author_model: "m".into(),
                approved: true,
                proposals: vec![proposal]
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    let ids = vec!["src".to_owned()];
    assert_eq!(
        wiki_guided_find(
            &r,
            &backend,
            &WikiGuidedFindRequest {
                wiki_id: "wiki",
                source_ids: &ids,
                query: "quota",
                intent: QueryIntent::Synthesis,
                k: 1,
                byte_budget: 1000,
                project: None
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        save_reusable_answer(
            &r,
            "wiki",
            &ReusableAnswerRequest {
                page_path: "answer.md".into(),
                title: "t".into(),
                question: "q".into(),
                answer_markdown: "a".into(),
                date: "d".into(),
                author_model: "m".into(),
                supersedes: None,
                citations: vec![citation]
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        run_deterministic_lint(&r, "wiki").unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        run_wiki_ab_eval(&data, &backend).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
    assert_eq!(snapshot(tmp.path()), before);
}

#[test]
fn eval_reports_held_out_questions_and_unmeasured_costs() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let report = run_wiki_ab_eval(tmp.path(), &Fts5Backend::new(tokenize)).unwrap();
    let json = serde_json::to_value(report).unwrap();
    assert!(json["held_out_queries"].as_u64().unwrap_or(0) >= 2);
    assert!(json["source_only"]["held_out_hit_at_5"].is_number());
    let unmeasured = json["unmeasured"].as_array().unwrap();
    for name in [
        "cost",
        "quota",
        "review",
        "amortized_ingest_lint",
        "save_back",
    ] {
        assert!(
            unmeasured.iter().any(|entry| entry == name),
            "{name} must be explicitly unmeasured"
        );
    }
}

#[test]
fn eval_exercises_save_back_with_verified_source() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let report = run_wiki_ab_eval(tmp.path(), &Fts5Backend::new(tokenize)).unwrap();
    let json = serde_json::to_value(report).unwrap();
    assert_eq!(json["save_back_verified"], true);
}

#[test]
fn evaluation_rejects_fabricated_evidence_even_if_answers_contain_needles() {
    use wefton_library::keyword::{KeywordBackend, KeywordHit, KeywordSync, Tokenize};
    struct Fabricated(Fts5Backend);
    impl KeywordBackend for Fabricated {
        fn sync_tx(
            &self,
            conn: &wefton_storage::st_store::LibraryTransaction<'_>,
        ) -> rusqlite::Result<KeywordSync> {
            self.0.sync_tx(conn)
        }
        fn search(
            &self,
            conn: &rusqlite::Connection,
            query: &str,
            limit: usize,
        ) -> rusqlite::Result<Vec<KeywordHit>> {
            let mut hits = self.0.search(conn, query, limit)?;
            for hit in &mut hits {
                hit.snippet =
                    "exact_token_alpha_9142 4096MB v2026.12.19 200000 hybrid 沙盒 12 percent"
                        .into();
            }
            Ok(hits)
        }
        fn tokenize_fn(&self) -> Option<Tokenize> {
            Some(tokenize)
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let report = run_wiki_ab_eval(tmp.path(), &Fabricated(Fts5Backend::new(tokenize))).unwrap();
    assert_eq!(report.source_only.citation_accuracy, 0.0);
    assert_eq!(report.source_only.exact_hit_at_5, 0.0);
    assert_eq!(report.source_only.synthesis_hit_at_5, 0.0);
}

#[test]
fn concurrent_evaluations_use_independent_scratch() {
    use std::sync::{Arc, Barrier};
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("config")).unwrap();
    fs::write(tmp.path().join("config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let data = tmp.path().to_path_buf();
                scope.spawn(move || {
                    barrier.wait();
                    run_wiki_ab_eval(&data, &Fts5Backend::new(tokenize))
                })
            })
            .collect();
        for thread in threads {
            assert!(thread.join().unwrap().is_ok());
        }
    });
    assert!(fs::read_dir(tmp.path()).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".wiki-eval-")
    }));
}
