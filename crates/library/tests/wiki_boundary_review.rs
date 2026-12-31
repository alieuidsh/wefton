#![allow(missing_docs)]
use std::{fs, path::Path};
use wefton_library::{
    AddRequest, Registry,
    keyword::Fts5Backend,
    wiki::{
        QueryIntent, ReusableAnswerRequest, SourceCitation, WikiDraftBatch, WikiGuidedFindRequest,
        WikiPageProposal, apply_wiki_batch, init_wiki_library, save_reusable_answer, sha256_hex,
        wiki_guided_find,
    },
};
fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn setup(p: &Path) -> Registry {
    fs::create_dir_all(p.join("data/config")).unwrap();
    fs::write(p.join("data/config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    for name in ["src", "wiki"] {
        fs::create_dir(p.join(name)).unwrap();
    }
    let reg = Registry::new(p.join("data"));
    for name in ["src", "wiki"] {
        reg.add(AddRequest {
            root: p.join(name),
            scope: "global".into(),
            id: Some(name.into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    }
    init_wiki_library(&reg, "wiki", "test").unwrap();
    reg
}
fn citation(path: &str, body: &str) -> SourceCitation {
    SourceCitation {
        library: "src".into(),
        path: path.into(),
        line_start: 1,
        line_end: 1,
        page: None,
        source_sha256: sha256_hex(body.as_bytes()),
    }
}
fn batch(c: SourceCitation, path: &str) -> WikiDraftBatch {
    WikiDraftBatch {
        batch_id: "test".into(),
        author_model: "test".into(),
        approved: true,
        proposals: vec![WikiPageProposal {
            page_path: path.into(),
            title: "Test".into(),
            body_markdown: "quota 17 percent".into(),
            citations: vec![c],
            links: vec![],
        }],
    }
}
#[test]
fn citation_escape_is_rejected() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("outside.md"), "secret").unwrap();
    let result = apply_wiki_batch(
        &r,
        "wiki",
        &batch(citation("../outside.md", "secret"), "page.md"),
    )
    .unwrap();
    assert!(result.applied_pages.is_empty());
}
#[cfg(unix)]
#[test]
fn symlinked_destination_is_rejected() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("src/a.md"), "source").unwrap();
    fs::write(t.path().join("outside.md"), "keep").unwrap();
    symlink(t.path().join("outside.md"), t.path().join("wiki/page.md")).unwrap();
    let result = apply_wiki_batch(&r, "wiki", &batch(citation("a.md", "source"), "page.md"));
    assert!(result.is_err() || result.unwrap().applied_pages.is_empty());
    assert_eq!(
        fs::read_to_string(t.path().join("outside.md")).unwrap(),
        "keep"
    );
}
#[test]
fn save_obeys_writer_lock() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("src/a.md"), "source").unwrap();
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(t.path().join("wiki/.wiki-writer.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let req = ReusableAnswerRequest {
        page_path: "page.md".into(),
        title: "title".into(),
        question: "question".into(),
        answer_markdown: "answer".into(),
        date: "today".into(),
        author_model: "test".into(),
        supersedes: None,
        citations: vec![citation("a.md", "source")],
    };
    assert!(save_reusable_answer(&r, "wiki", &req).is_err());
    assert!(!t.path().join("wiki/page.md").exists());
}
#[test]
fn fallback_does_not_certify_old_indexed_text() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    let backend = Fts5Backend::new(tokens);
    let src = t.path().join("src/a.md");
    fs::write(&src, "quota 17 percent\n").unwrap();
    apply_wiki_batch(
        &r,
        "wiki",
        &batch(citation("a.md", "quota 17 percent\n"), "page.md"),
    )
    .unwrap();
    r.index_with_backends("src", Some(&backend), None, true)
        .unwrap();
    r.index_with_backends("wiki", Some(&backend), None, true)
        .unwrap();
    fs::write(&src, "quota 29 percent\n").unwrap();
    let ids = vec!["src".to_owned()];
    let result = wiki_guided_find(
        &r,
        &backend,
        &WikiGuidedFindRequest {
            wiki_id: "wiki",
            source_ids: &ids,
            query: "quota",
            intent: QueryIntent::Synthesis,
            k: 5,
            byte_budget: 4000,
            project: None,
        },
    )
    .unwrap();
    assert!(result.fallback_to_source);
    let source = result
        .hits
        .iter()
        .find(|h| h.origin == "source")
        .expect("fallback must return the source");
    assert!(source.snippet.contains("29 percent"));
    assert_eq!(
        source.source_sha256.as_deref(),
        Some(sha256_hex(b"quota 29 percent\n").as_str())
    );
    assert!(
        result
            .hits
            .iter()
            .filter(|h| h.origin == "source")
            .all(|h| !h.snippet.contains("17"))
    );
}

#[test]
fn unbacked_wiki_page_falls_back() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    let backend = Fts5Backend::new(tokens);
    fs::write(t.path().join("src/a.md"), "quota 29 percent\n").unwrap();
    fs::write(t.path().join("wiki/plain.md"), "quota fabricated\n").unwrap();
    r.index_with_backends("src", Some(&backend), None, true)
        .unwrap();
    r.index_with_backends("wiki", Some(&backend), None, true)
        .unwrap();
    let ids = vec!["src".to_owned()];
    let result = wiki_guided_find(
        &r,
        &backend,
        &WikiGuidedFindRequest {
            wiki_id: "wiki",
            source_ids: &ids,
            query: "quota",
            intent: QueryIntent::Synthesis,
            k: 5,
            byte_budget: 4000,
            project: None,
        },
    )
    .unwrap();
    assert!(result.fallback_to_source);
    assert!(result.hits.iter().all(|h| h.origin != "wiki"));
    assert!(
        result
            .hits
            .iter()
            .any(|h| h.origin == "source" && h.snippet.contains("29 percent"))
    );
}

#[test]
fn batch_pages_are_marked_derived() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("src/a.md"), "source").unwrap();
    apply_wiki_batch(&r, "wiki", &batch(citation("a.md", "source"), "page.md")).unwrap();
    assert!(
        fs::read_to_string(t.path().join("wiki/page.md"))
            .unwrap()
            .contains("derived: true")
    );
}

#[test]
fn citation_to_other_project_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::create_dir(t.path().join("private")).unwrap();
    fs::write(t.path().join("private/a.md"), "secret").unwrap();
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: t.path().join("data"),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "secret".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    r.add(AddRequest {
        root: t.path().join("private"),
        scope: "project:secret".into(),
        id: Some("private".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let mut c = citation("a.md", "secret");
    c.library = "private".into();
    let result = apply_wiki_batch(&r, "wiki", &batch(c, "page.md")).unwrap();
    assert!(result.applied_pages.is_empty());
}

#[cfg(unix)]
#[test]
fn lint_ignores_directory_symlink_cycles_and_external_pages() {
    use std::os::unix::fs::symlink;
    use wefton_library::wiki::run_deterministic_lint;
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("outside.md"), "outside").unwrap();
    symlink(t.path().join("wiki"), t.path().join("wiki/loop")).unwrap();
    symlink(
        t.path().join("outside.md"),
        t.path().join("wiki/external.md"),
    )
    .unwrap();
    let report = run_deterministic_lint(&r, "wiki").unwrap();
    assert_eq!(report.pages_scanned, 0);
}

#[cfg(unix)]
#[test]
fn citation_symlink_cannot_escape_source_root() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("outside.md"), "secret").unwrap();
    symlink(t.path().join("outside.md"), t.path().join("src/link.md")).unwrap();
    let result =
        apply_wiki_batch(&r, "wiki", &batch(citation("link.md", "secret"), "page.md")).unwrap();
    assert!(result.applied_pages.is_empty());
}

#[cfg(unix)]
#[test]
fn manifest_and_audit_symlinks_cannot_overwrite_outside_files() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("outside.md"), "keep").unwrap();
    fs::remove_file(t.path().join("wiki/.wefton-wiki.json")).unwrap();
    symlink(
        t.path().join("outside.md"),
        t.path().join("wiki/.wefton-wiki.json"),
    )
    .unwrap();
    assert!(init_wiki_library(&r, "wiki", "again").is_err());
    assert_eq!(
        fs::read_to_string(t.path().join("outside.md")).unwrap(),
        "keep"
    );
    fs::remove_file(t.path().join("wiki/.wefton-wiki.json")).unwrap();
    init_wiki_library(&r, "wiki", "again").unwrap();
    symlink(
        t.path().join("outside.md"),
        t.path().join("wiki/wiki_audit.jsonl"),
    )
    .unwrap();
    assert!(
        apply_wiki_batch(
            &r,
            "wiki",
            &WikiDraftBatch {
                batch_id: "empty".into(),
                author_model: "test".into(),
                approved: true,
                proposals: vec![]
            }
        )
        .is_err()
    );
    assert_eq!(
        fs::read_to_string(t.path().join("outside.md")).unwrap(),
        "keep"
    );
}

#[test]
fn out_of_range_citation_end_is_rejected() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("src/a.md"), "source").unwrap();
    let mut c = citation("a.md", "source");
    c.line_end = 10;
    assert!(
        apply_wiki_batch(&r, "wiki", &batch(c, "page.md"))
            .unwrap()
            .applied_pages
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn hardlinked_page_cannot_overwrite_external_data() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::write(t.path().join("src/a.md"), "source").unwrap();
    fs::write(t.path().join("outside.md"), "keep").unwrap();
    fs::hard_link(t.path().join("outside.md"), t.path().join("wiki/page.md")).unwrap();
    assert!(apply_wiki_batch(&r, "wiki", &batch(citation("a.md", "source"), "page.md")).is_err());
    assert_eq!(
        fs::read_to_string(t.path().join("outside.md")).unwrap(),
        "keep"
    );
}

#[test]
fn backfill_respects_selected_source_libraries() {
    let t = tempfile::tempdir().unwrap();
    let r = setup(t.path());
    fs::create_dir(t.path().join("other")).unwrap();
    fs::write(t.path().join("other/a.md"), "quota hidden 47 percent\n").unwrap();
    fs::write(t.path().join("src/a.md"), "quota public 29 percent\n").unwrap();
    r.add(AddRequest {
        root: t.path().join("other"),
        scope: "global".into(),
        id: Some("other".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let mut c = citation("a.md", "quota hidden 47 percent\n");
    c.library = "other".into();
    apply_wiki_batch(&r, "wiki", &batch(c, "page.md")).unwrap();
    let backend = Fts5Backend::new(tokens);
    r.index_with_backends("src", Some(&backend), None, true)
        .unwrap();
    r.index_with_backends("wiki", Some(&backend), None, true)
        .unwrap();
    let ids = vec!["src".to_owned()];
    let result = wiki_guided_find(
        &r,
        &backend,
        &WikiGuidedFindRequest {
            wiki_id: "wiki",
            source_ids: &ids,
            query: "quota",
            intent: QueryIntent::Synthesis,
            k: 5,
            byte_budget: 4000,
            project: None,
        },
    )
    .unwrap();
    assert!(result.fallback_to_source);
    assert!(result.hits.iter().all(|h| h.library != "other"));
}

#[test]
fn project_wiki_library_requires_matching_project_context() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::create_dir_all(p.join("data/config")).unwrap();
    fs::write(p.join("data/config/wiki.json"), r#"{"enabled":true}"#).unwrap();
    fs::create_dir(p.join("pwiki")).unwrap();
    {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store};
        let store = open_file_store(FileStoreOptions {
            dir: p.join("data"),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "demo".into(),
                    fields: [(
                        "repo".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            p.to_string_lossy().into_owned(),
                        ),
                    )]
                    .into(),
                },
            )
            .unwrap();
    }
    let reg = Registry::new(p.join("data"));
    reg.add(AddRequest {
        root: p.join("pwiki"),
        scope: "project:demo".into(),
        id: Some("pwiki".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    // Without the project context the wiki boundary still refuses.
    assert!(wefton_library::wiki::init_wiki_library(&reg, "pwiki", "t").is_err());
    // With the matching project it initializes; a wrong project refuses.
    assert!(
        wefton_library::wiki::init_wiki_library_with_project(&reg, "pwiki", "t", Some("other"))
            .is_err()
    );
    wefton_library::wiki::init_wiki_library_with_project(&reg, "pwiki", "t", Some("demo")).unwrap();
}
