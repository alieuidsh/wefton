#![allow(missing_docs)]
//! File-name search, keyword-only notices, and mtime tie-breaks.
use std::fs;
use wefton_foundation::core_error::WeftonError;
use wefton_library::embed::{DEFAULT_RECIPE, EmbedKind, Embedder};
use wefton_library::keyword::Fts5Backend;
use wefton_library::query::StatusRequest;
use wefton_library::search::{FindMode, FindScope, HybridFindRequest};
use wefton_library::{AddRequest, Registry};

fn test_tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn backend() -> Fts5Backend {
    Fts5Backend::new(test_tokenize)
}

fn setup(tmp: &tempfile::TempDir, files: &[(&str, &str)]) -> (Registry, std::path::PathBuf) {
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    for (name, body) in files {
        let path = docs.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
    }
    let reg = Registry::new(data);
    reg.add(AddRequest {
        root: docs.clone(),
        scope: "global".into(),
        id: Some("kb".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    (reg, docs)
}

fn find(reg: &Registry, query: &str, mode: FindMode) -> wefton_library::search::HybridFindResult {
    let req = HybridFindRequest {
        query: query.into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode,
    };
    reg.hybrid_find(&backend(), None, None, &req).unwrap()
}

#[test]
fn filename_query_ranks_owner_first_through_hybrid_find() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(
        &tmp,
        &[
            (
                "NETWORK-PERMISSIONS-OWNER-2026-12-21.md",
                "# Title\nbody words here\n",
            ),
            (
                "plan.md",
                "# Plan\nsee NETWORK-PERMISSIONS-OWNER-2026-12-21.md for details\n",
            ),
        ],
    );
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "NETWORK-PERMISSIONS-OWNER", FindMode::Hybrid);
    assert!(!res.hits.is_empty(), "filename query must hit: {res:?}");
    assert_eq!(
        res.hits[0].path, "NETWORK-PERMISSIONS-OWNER-2026-12-21.md",
        "owner must rank first: {:?}",
        res.hits
    );
    // Partial file-name query hits the same owner first.
    let res = find(&reg, "network", FindMode::Hybrid);
    assert_eq!(res.hits[0].path, "NETWORK-PERMISSIONS-OWNER-2026-12-21.md");
}

#[test]
fn equal_scores_newer_mtime_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    // Identical text: keyword scores tie. The older file sorts first by
    // path, so only the mtime tie-break can put the newer file first.
    fs::write(
        docs.join("a-old.md"),
        "# Same\nalpha beta gamma shared passage\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(
        docs.join("z-new.md"),
        "# Same\nalpha beta gamma shared passage\n",
    )
    .unwrap();
    let reg = Registry::new(data);
    reg.add(AddRequest {
        root: docs,
        scope: "global".into(),
        id: Some("kb".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "alpha", FindMode::Keyword);
    assert_eq!(res.hits.len(), 2, "{res:?}");
    assert_eq!(res.hits[0].score, res.hits[1].score, "scores must tie");
    assert_eq!(
        res.hits[0].path, "z-new.md",
        "newer revision must win the tie: {:?}",
        res.hits
    );
}

#[test]
fn keyword_only_notice_in_find_index_and_status() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let idx = reg
        .index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let idx_json = idx.json();
    assert_eq!(idx_json["embed"], "skipped");
    let notice = idx_json["notice"].as_str().expect("index notice");
    assert!(notice.contains("keyword-only"), "{notice}");
    assert!(
        notice.contains("wefton settings set search.meaning on"),
        "{notice}"
    );
    assert!(!notice.contains('\n'), "notice must be one line");

    let res = find(&reg, "alpha", FindMode::Hybrid);
    let notice = res.notice.as_deref().expect("find notice");
    assert!(notice.contains("keyword-only"), "{notice}");
    assert!(res.json()["notice"].as_str().is_some());
    assert!(res.json_legacy()["notice"].as_str().is_some());
    // Plain legacy shape keeps {query, results} alongside the notice.
    assert!(res.json_legacy()["results"].is_array());

    let status = reg
        .status(&StatusRequest {
            library: Some("kb".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    assert_eq!(status["libraries"][0]["vectors"], 0);
    assert!(
        status["notice"]
            .as_str()
            .expect("status notice")
            .contains("keyword-only")
    );
    assert!(status["libraries"][0]["notice"].as_str().is_some());
}

struct ConstEmbedder;

impl Embedder for ConstEmbedder {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts
            .iter()
            .map(|t| {
                let hit = t.to_lowercase().contains("alpha");
                if hit { vec![1.0, 0.0] } else { vec![0.0, 1.0] }
            })
            .collect())
    }
}

#[test]
fn notice_absent_when_vectors_present() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let emb = ConstEmbedder;
    let idx = reg
        .index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    assert_eq!(idx.json()["embed"], "ok", "{}", idx.json());
    assert!(idx.json().get("notice").is_none(), "{}", idx.json());

    let req = HybridFindRequest {
        query: "alpha".into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Hybrid,
    };
    let res = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
    assert_eq!(res.libraries[0].vector, "ok", "{res:?}");
    assert!(res.notice.is_none(), "{res:?}");
    assert!(res.json().get("notice").is_none());
    assert!(res.json_legacy().get("notice").is_none());

    // Status follows the production embedder: prime the default cache so
    // the stored vectors count as usable vector search.
    wefton_library::embed::set_default_embedder_for_test(
        &tmp.path().join("data"),
        std::sync::Arc::new(ConstEmbedder),
    );
    let status = reg
        .status(&StatusRequest {
            library: Some("kb".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    wefton_library::embed::clear_default_embedder_for_test(Some(&tmp.path().join("data")));
    assert!(status["libraries"][0]["vectors"].as_u64().unwrap() > 0);
    assert!(status.get("notice").is_none(), "{status}");
}

struct VectorBiasEmbedder;

impl Embedder for VectorBiasEmbedder {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }
    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts
            .iter()
            .map(|t| {
                let lower = t.to_lowercase();
                match kind {
                    EmbedKind::Query => vec![1.0, 0.0],
                    EmbedKind::Document => {
                        if lower.contains("newvector") || lower.contains("network") {
                            vec![1.0, 0.0]
                        } else {
                            vec![0.0, 1.0]
                        }
                    }
                }
            })
            .collect())
    }
}

#[test]
fn filename_owner_outranks_long_body_quoter_through_hybrid() {
    let tmp = tempfile::tempdir().unwrap();
    let long_body = format!("# Owner\n{}\n", "filler ".repeat(1000));
    let (reg, _docs) = setup(
        &tmp,
        &[
            ("TARGET-NOTE.md", long_body.as_str()),
            ("plan.md", "# Plan\ntarget note short\n"),
        ],
    );
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "TARGET-NOTE.md", FindMode::Hybrid);
    assert!(res.hits.len() >= 2, "{res:?}");
    assert_eq!(
        res.hits[0].path, "TARGET-NOTE.md",
        "owner first: {:?}",
        res.hits
    );
}

#[test]
fn filename_partial_substring_through_hybrid() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(
        &tmp,
        &[
            (
                "COMPETITOR-T3-ORCA-PASEO-2026-12-13.md",
                "# Title\nbody words\n",
            ),
            ("other.md", "# Other\nunrelated\n"),
        ],
    );
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "compet", FindMode::Hybrid);
    assert!(!res.hits.is_empty(), "substring must hit: {res:?}");
    assert_eq!(res.hits[0].path, "COMPETITOR-T3-ORCA-PASEO-2026-12-13.md");
}

#[test]
fn filename_owner_outranks_vector_match_through_hybrid() {
    let tmp = tempfile::tempdir().unwrap();
    let long_body = format!("# Owner\n{}\n", "filler ".repeat(1000));
    let (reg, _docs) = setup(
        &tmp,
        &[
            ("NETWORK-OWNER.md", long_body.as_str()),
            ("plan.md", "# Plan\nnetwork short note\n"),
        ],
    );
    let emb = VectorBiasEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    let req = HybridFindRequest {
        query: "NETWORK-OWNER.md".into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Hybrid,
    };
    let res = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
    assert!(res.hits.len() >= 2, "{res:?}");
    assert_eq!(
        res.hits[0].path, "NETWORK-OWNER.md",
        "filename owner must beat vector quoter: {:?}",
        res.hits
    );
}

#[test]
fn equal_fused_scores_newer_mtime_wins_with_differing_components() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("a-old.md"), "# Same\nalpha alpha alpha alpha\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(docs.join("z-new.md"), "# Same\nalpha newvector\n").unwrap();
    let reg = Registry::new(data);
    reg.add(AddRequest {
        root: docs,
        scope: "global".into(),
        id: Some("kb".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let emb = VectorBiasEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    let req = HybridFindRequest {
        query: "alpha".into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Hybrid,
    };
    let res = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
    assert_eq!(res.hits.len(), 2, "{res:?}");
    assert_eq!(
        res.hits[0].score, res.hits[1].score,
        "fused scores must tie: {:?}",
        res.hits
    );
    assert_eq!(
        res.hits[0].path, "z-new.md",
        "newer must win fused tie: {:?}",
        res.hits
    );
}

#[test]
fn recency_candidate_beyond_backend_cutoff_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    for i in 0..59 {
        fs::write(
            docs.join(format!("n{i:02}.md")),
            "# Same\nalpha beta gamma shared passage\n",
        )
        .unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(
        docs.join("n59.md"),
        "# Same\nalpha beta gamma shared passage\n",
    )
    .unwrap();
    let reg = Registry::new(data);
    reg.add(AddRequest {
        root: docs,
        scope: "global".into(),
        id: Some("kb".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "alpha", FindMode::Keyword);
    assert!(!res.hits.is_empty(), "{res:?}");
    assert_eq!(
        res.hits[0].path,
        "n59.md",
        "newest tied candidate beyond 50 must win: {:?}",
        res.hits.iter().map(|h| &h.path).collect::<Vec<_>>()
    );
}

#[test]
fn vector_mode_does_not_claim_keyword_only() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "alpha", FindMode::Vector);
    assert!(
        res.notice.is_none(),
        "vector mode must not claim keyword-only: {:?}",
        res.notice
    );
}

#[test]
fn mixed_library_notice_not_suppressed_by_one_vector_library() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let docs2 = tmp.path().join("docs2");
    fs::create_dir_all(&docs2).unwrap();
    fs::write(docs2.join("other.md"), "# Other\nalpha beta other\n").unwrap();
    reg.add(AddRequest {
        root: docs2,
        scope: "global".into(),
        id: Some("kb2".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    reg.index_with_backends("kb2", Some(&backend()), None, true)
        .unwrap();
    let req = HybridFindRequest {
        query: "alpha".into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into(), "kb2".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Hybrid,
    };
    let res = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
    assert!(res.libraries.iter().any(|l| l.vector == "ok"), "{res:?}");
    assert!(res.libraries.iter().any(|l| l.vector != "ok"), "{res:?}");
    // Exact literal text: only kb2 is named, and the global claim is
    // not made.
    let expected = "Some libraries were searched keyword-only because they have no usable vector scores: kb2. The other searched libraries used vector scores. A query written in a different language than a note in a keyword-only library cannot match it by meaning. To search by meaning: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>` (the first run downloads about 360 MB). `wefton doctor` says what is missing. / 部分資料庫僅使用關鍵字搜尋，因為它們沒有可用的向量分數：kb2。其他被搜尋的資料庫使用了向量分數。以與關鍵字資料庫中筆記不同的語言撰寫的查詢，無法依語意命中該筆記。要用語意搜尋：執行 `wefton settings set search.meaning on --actor human:<name>`，再執行 `wefton library index <id>`（第一次會下載約 360 MB）。`wefton doctor` 會說明缺什麼。";
    let expected = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        expected.to_string()
    } else {
        expected
            .replace("To search by meaning: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>` (the first run downloads about 360 MB). `wefton doctor` says what is missing.", "Search by meaning is not available on this system in this release. `wefton doctor` says what is missing.")
            .replace("要用語意搜尋：執行 `wefton settings set search.meaning on --actor human:<name>`，再執行 `wefton library index <id>`（第一次會下載約 360 MB）。`wefton doctor` 會說明缺什麼。", "此版本在此系統不提供語意搜尋。`wefton doctor` 會說明缺什麼。")
    };
    assert_eq!(res.notice.as_deref(), Some(expected.as_str()), "{res:?}");
    assert!(
        !expected.contains("Search is keyword-only because vector search has no scores"),
        "{expected}"
    );
    assert!(expected.contains("kb2"), "{expected}");
    assert!(
        !expected.contains('\n'),
        "notice must be one line: {expected}"
    );
}

#[test]
fn all_libraries_keyword_only_notice_is_the_global_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let docs2 = tmp.path().join("docs2");
    fs::create_dir_all(&docs2).unwrap();
    fs::write(docs2.join("other.md"), "# Other\nalpha beta other\n").unwrap();
    reg.add(AddRequest {
        root: docs2,
        scope: "global".into(),
        id: Some("kb2".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    reg.index_with_backends("kb2", Some(&backend()), None, true)
        .unwrap();
    let req = HybridFindRequest {
        query: "alpha".into(),
        scope: FindScope::Global,
        libraries: vec!["kb".into(), "kb2".into()],
        project: None,
        k: 10,
        byte_budget: 8000,
        mode: FindMode::Hybrid,
    };
    let res = reg.hybrid_find(&backend(), None, None, &req).unwrap();
    // Exact literal text: every library is keyword-only, so the
    // global line.
    let expected = "Search is keyword-only because vector search has no scores (search by meaning is off, its parts are not here, or nothing is indexed with them yet), so a query written in a different language than a note cannot match it by meaning. To search by meaning: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>` (the first run downloads about 360 MB). `wefton doctor` says what is missing. / 搜尋僅使用關鍵字，因為向量搜尋沒有分數（語意搜尋沒有開啟、元件還不在，或尚未建立向量），因此以不同語言撰寫的查詢無法依語意命中筆記。要用語意搜尋：執行 `wefton settings set search.meaning on --actor human:<name>`，再執行 `wefton library index <id>`（第一次會下載約 360 MB）。`wefton doctor` 會說明缺什麼。";
    let expected = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        expected.to_string()
    } else {
        expected
            .replace("To search by meaning: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>` (the first run downloads about 360 MB). `wefton doctor` says what is missing.", "Search by meaning is not available on this system in this release. `wefton doctor` says what is missing.")
            .replace("要用語意搜尋：執行 `wefton settings set search.meaning on --actor human:<name>`，再執行 `wefton library index <id>`（第一次會下載約 360 MB）。`wefton doctor` 會說明缺什麼。", "此版本在此系統不提供語意搜尋。`wefton doctor` 會說明缺什麼。")
    };
    assert_eq!(res.notice.as_deref(), Some(expected.as_str()), "{res:?}");
}

#[test]
fn status_notice_when_vectors_exist_but_runtime_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    wefton_library::embed::clear_default_embedder_for_test(Some(&tmp.path().join("data")));
    let status = reg
        .status(&StatusRequest {
            library: Some("kb".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    assert!(
        status["libraries"][0]["vectors"].as_u64().unwrap() > 0,
        "{status}"
    );
    assert!(
        status["notice"]
            .as_str()
            .is_some_and(|n| n.contains("keyword-only")),
        "status must disclose missing runtime: {status}"
    );
}

#[test]
fn status_notice_when_recipe_mismatches_active_embedder() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    let db = data.join("libraries").join("kb").join("library.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute("UPDATE vectors SET recipe='incompatible-recipe'", [])
        .unwrap();
    drop(conn);
    wefton_library::embed::set_default_embedder_for_test(&data, std::sync::Arc::new(ConstEmbedder));
    let status = reg
        .status(&StatusRequest {
            library: Some("kb".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    wefton_library::embed::clear_default_embedder_for_test(Some(&data));
    assert!(
        status["notice"]
            .as_str()
            .is_some_and(|n| n.contains("keyword-only")),
        "recipe mismatch must disclose: {status}"
    );
}

#[test]
fn status_notice_for_newly_registered_empty_library() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _docs) = setup(&tmp, &[("note.md", "# Note\nalpha beta content\n")]);
    // setup registers kb but does not index it: it is empty.
    let status = reg
        .status(&StatusRequest {
            library: Some("kb".into()),
            project: None,
            show_skipped: false,
        })
        .unwrap();
    assert_eq!(status["libraries"][0]["vectors"], 0, "{status}");
    assert!(
        status["notice"]
            .as_str()
            .is_some_and(|n| n.contains("keyword-only")),
        "empty library must disclose: {status}"
    );
    assert!(
        status["libraries"][0]["notice"].as_str().is_some(),
        "{status}"
    );
}

#[test]
fn document_title_searchable_from_all_chunks_through_production() {
    let tmp = tempfile::tempdir().unwrap();
    let body = "preamble intro words\n\n# Zebra Title\nfirst body alphaone\n\n# Later Section\nlater body betatwo\n";
    let (reg, _docs) = setup(&tmp, &[("doc.md", body)]);
    reg.index_with_backends("kb", Some(&backend()), None, true)
        .unwrap();
    let res = find(&reg, "zebra", FindMode::Hybrid);
    let headings: Vec<&str> = res.hits.iter().map(|h| h.heading_path.as_str()).collect();
    assert!(
        headings.iter().any(|h| h.contains("Later Section")),
        "later chunk must carry title: {res:?}"
    );
    assert!(
        headings.iter().any(|h| h.is_empty()),
        "preamble chunk must carry title: {res:?}"
    );
}

#[test]
fn library_find_does_not_promote_an_unrelated_vector_by_normalization() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _) = setup(&tmp, &[("garden.md", "# Seedlings\nalpha\n")]);
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    for mode in [FindMode::Vector, FindMode::Hybrid] {
        let mut req = HybridFindRequest::new("engine torque");
        req.mode = mode;
        let result = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
        assert!(result.hits.is_empty(), "{result:?}");
        assert_eq!(result.truncated, 0);
        assert!(
            result.json()["notice"]
                .as_str()
                .unwrap()
                .contains("No close match")
        );
        req.query = "alpha".into();
        let hit = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
        assert_eq!(hit.hits[0].path, "garden.md");
        assert!(hit.notice.is_none());
    }
}

#[test]
fn library_find_skips_a_hidden_text_layer_even_for_a_perfect_vector() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _) = setup(&tmp, &[("note.md", "alpha\n")]);
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    // Keep the text and vector identical to isolate the page metadata.
    let db = rusqlite::Connection::open(tmp.path().join("data/libraries/kb/library.db")).unwrap();
    for (meta, expected) in [
        (
            r#"{"needs_tier2":true,"page":1,"tier2_reason":"hidden-text-layer"}"#,
            0,
        ),
        (r#"{"page":1,"tier2":{"verified":true}}"#, 1),
    ] {
        assert_eq!(db.execute("UPDATE chunks SET meta=?1", [meta]).unwrap(), 1);
        for mode in [FindMode::Keyword, FindMode::Vector, FindMode::Hybrid] {
            let mut req = HybridFindRequest::new("alpha");
            req.mode = mode;
            let result = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
            assert_eq!(result.hits.len(), expected, "{mode:?} {result:?}");
        }
    }
}

#[test]
fn library_find_numbered_page_excludes_even_perfect_wrong_page_vectors() {
    let tmp = tempfile::tempdir().unwrap();
    let (reg, _) = setup(&tmp, &[("note.md", "alpha\n")]);
    let emb = ConstEmbedder;
    reg.index_with_backends("kb", Some(&backend()), Some(&emb), false)
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("data/libraries/kb/library.db")).unwrap();
    // Keep the same vector for the exact and missing page queries.
    db.execute(
        "INSERT INTO files(path,content_hash,size,mtime_ns) VALUES ('note.pdf','hash',10,0)",
        [],
    )
    .unwrap();
    assert_eq!(
        db.execute(
            "UPDATE chunks SET path='note.pdf', heading_path='p.10 > Overview'",
            []
        )
        .unwrap(),
        1
    );
    for mode in [FindMode::Keyword, FindMode::Vector, FindMode::Hybrid] {
        let mut req = HybridFindRequest::new("PDF page 1 alpha");
        req.mode = mode;
        let result = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
        assert!(result.hits.is_empty(), "{mode:?} {result:?}");
        assert!(result.notice.unwrap().contains("No close match"));
        req.query = "PDF page 10 alpha".into();
        let found = reg.hybrid_find(&backend(), Some(&emb), None, &req).unwrap();
        assert_eq!(found.hits[0].heading_path, "p.10 > Overview");
    }
}
