//! ACCEPTANCE:
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton::library_command::{run_with_embedder, vector_cache_loads};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_library::embed::{DEFAULT_RECIPE, EmbedKind, Embedder, UnavailableEmbedder};
use wefton_library::embed::{clear_default_embedder_for_test, set_default_embedder_for_test};
use wefton_state_ports::store::{InsertRecord, StorePort};

struct KeywordVectorEmbedder;

impl Embedder for KeywordVectorEmbedder {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts
            .iter()
            .map(|t| {
                let lower = t.to_ascii_lowercase();
                let v0 = if lower.contains("vectoronly") || lower.contains("semantic") {
                    1.0
                } else {
                    0.05
                };
                let v1 = if lower.contains("keywordonly") || lower.contains("lexical") {
                    1.0
                } else {
                    0.05
                };
                let v2 = if t.contains("索引") || t.contains("知識") {
                    1.0
                } else {
                    0.05
                };
                let v3 = if lower.contains("both") || lower.contains("hybrid") {
                    1.0
                } else {
                    0.05
                };
                vec![v0, v1, v2, v3]
            })
            .collect())
    }
}

fn cli(data: &Path, cwd: &Path, args: &[&str]) -> (bool, serde_json::Value) {
    let output = crate::harness::ext::wefton_command()
        .current_dir(cwd)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", cwd)
        .env("WEFTON_DATA_DIR", data)
        .args(args)
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), value)
}

fn ctx(data: &Path, project: Option<&str>) -> GlobalContext {
    GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: project.map(str::to_owned),
        json_output: true,
        platform: std::env::consts::OS.into(),
    }
}

fn inproc(
    data: &Path,
    project: Option<&str>,
    args: &[&str],
    embedder: Option<&dyn Embedder>,
) -> (bool, serde_json::Value) {
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut out = Vec::new();
    let code = run_with_embedder(&argv, &ctx(data, project), embedder, &mut out).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
    (code == wefton_cli::cli_output::ExitCode::Success, value)
}

/// Serializes the tests that assert on the process-wide vector-cache load
/// counter: `library find` shares one `VectorIndexCache` per test process,
/// so interleaved finds from parallel tests would move the counter.
static CACHE_COUNTER_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn hold_cache_counter() -> std::sync::MutexGuard<'static, ()> {
    CACHE_COUNTER_SERIAL.lock().unwrap()
}

#[test]
fn udb5_empty_unindexed_no_embed_and_invalid_weights() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();

    let (ok, res) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "anything", "--mode", "hybrid"],
    );
    assert!(ok, "{res}");
    assert_eq!(res["hits"], serde_json::json!([]));
    assert_eq!(res["libraries"], serde_json::json!([]));

    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "# 指南\n繁體中文全文索引引擎\n").unwrap();
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "gdoc",
        ],
    );
    assert!(ok);

    let (ok, unindexed) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "索引", "--mode", "hybrid"],
    );
    assert!(ok, "{unindexed}");
    assert_eq!(unindexed["libraries"][0]["id"], "gdoc");
    assert_eq!(unindexed["libraries"][0]["status"], "registered");
    assert_eq!(unindexed["hits"], serde_json::json!([]));

    let (ok, idx) = cli(
        &data,
        tmp.path(),
        &["library", "index", "gdoc", "--no-embed"],
    );
    assert!(ok, "{idx}");
    assert_eq!(idx["embed"], "skipped");
    assert_eq!(idx["keyword_added"], 1);
    assert_eq!(idx["vectors_embedded"], 0);

    let (ok, cjk) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "索引", "--mode", "hybrid"],
    );
    assert!(ok, "{cjk}");
    assert_eq!(cjk["hits"].as_array().unwrap().len(), 1);
    assert_eq!(cjk["hits"][0]["path"], "a.md");
    assert_eq!(cjk["libraries"][0]["vector"], "unavailable");

    let (ok, budget_zero) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "find",
            "--query",
            "索引",
            "--mode",
            "keyword",
            "--byte-budget",
            "1",
        ],
    );
    assert!(ok, "{budget_zero}");
    assert_eq!(budget_zero["hits"], serde_json::json!([]));
    assert_eq!(budget_zero["truncated"], 1);

    let cfg_dir = data.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("find.json"),
        r#"{"keyword_weight": -0.5, "vector_weight": 0.5}"#,
    )
    .unwrap();
    let (ok, bad_cfg) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "索引", "--mode", "hybrid"],
    );
    assert!(!ok, "{bad_cfg}");
    assert_eq!(bad_cfg["error"]["code"], "InvalidArgument");
    assert!(
        bad_cfg["error"]["message"]
            .as_str()
            .unwrap()
            .contains("權重")
    );
}

#[test]
fn udb5_hybrid_modes_scopes_unavailable_fallback_and_cache() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();

    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [(
                    "repo".into(),
                    JsonValue::String(tmp.path().to_string_lossy().into_owned()),
                )]
                .into(),
            },
        )
        .unwrap();

    let global_root = tmp.path().join("global-lib");
    let proj_root = tmp.path().join("proj-lib");
    std::fs::create_dir(&global_root).unwrap();
    std::fs::create_dir(&proj_root).unwrap();
    std::fs::write(
        global_root.join("semantic.md"),
        "# Semantic\nThis passage carries semantic meaning.\n",
    )
    .unwrap();
    std::fs::write(
        global_root.join("lexical.md"),
        "# Lexical\nThis passage mentions vectoronly exact token.\n",
    )
    .unwrap();
    std::fs::write(
        proj_root.join("project_doc.md"),
        "# Project\nThis project note covers hybrid vectoronly design.\n",
    )
    .unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            global_root.to_str().unwrap(),
            "--id",
            "glob",
            "--scope",
            "global",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            proj_root.to_str().unwrap(),
            "--id",
            "projlib",
            "--scope",
            "project:p1",
        ],
    );
    assert!(ok);

    let emb = KeywordVectorEmbedder;
    let (ok, g_idx) = inproc(&data, Some("p1"), &["library", "index", "glob"], Some(&emb));
    assert!(ok, "{g_idx}");
    assert_eq!(g_idx["embed"], "ok");
    assert_eq!(g_idx["vectors_embedded"], 2);
    assert_eq!(g_idx["vectors_remaining"], 0);

    let (ok, p_idx) = inproc(
        &data,
        Some("p1"),
        &["library", "index", "projlib"],
        Some(&emb),
    );
    assert!(ok, "{p_idx}");
    assert_eq!(p_idx["vectors_embedded"], 1);

    let (ok, kw_res) = inproc(
        &data,
        Some("p1"),
        &[
            "library",
            "find",
            "--query",
            "vectoronly",
            "--mode",
            "keyword",
        ],
        Some(&emb),
    );
    assert!(ok, "{kw_res}");
    let kw_hits = kw_res["hits"].as_array().unwrap();
    assert_eq!(kw_hits.len(), 2);
    assert!(kw_hits.iter().all(|h| h["vector_score"] == 0.0));
    assert!(kw_hits.iter().any(|h| h["scope"] == "global"));
    assert!(kw_hits.iter().any(|h| h["scope"] == "project:p1"));

    let loads_before = vector_cache_loads();
    let (ok, vec_res) = inproc(
        &data,
        Some("p1"),
        &["library", "find", "--query", "semantic", "--mode", "vector"],
        Some(&emb),
    );
    assert!(ok, "{vec_res}");
    let loads_after_first = vector_cache_loads();
    assert!(loads_after_first > loads_before);
    let vec_hits = vec_res["hits"].as_array().unwrap();
    assert_eq!(vec_hits.len(), 3);
    assert!(vec_hits.iter().all(|h| h["keyword_score"] == 0.0));

    let (ok, vec_res2) = inproc(
        &data,
        Some("p1"),
        &["library", "find", "--query", "semantic", "--mode", "vector"],
        Some(&emb),
    );
    assert!(ok, "{vec_res2}");
    assert_eq!(
        vector_cache_loads(),
        loads_after_first,
        "second warm query must not reload unchanged VectorIndex"
    );

    let unavail = UnavailableEmbedder::new("offline-test");
    let (ok, fallback) = inproc(
        &data,
        Some("p1"),
        &[
            "library",
            "find",
            "--query",
            "vectoronly",
            "--mode",
            "hybrid",
        ],
        Some(&unavail),
    );
    assert!(ok, "{fallback}");
    assert_eq!(fallback["hits"].as_array().unwrap().len(), 2);
    assert!(
        fallback["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["vector"] == "unavailable")
    );

    let (ok, status) = inproc(&data, Some("p1"), &["library", "status", "glob"], None);
    assert!(ok, "{status}");
    assert_eq!(status["libraries"][0]["vectors"], 2);
    assert_eq!(status["libraries"][0]["vector_recipe"], DEFAULT_RECIPE);
}

/// Embedder whose query leg is fixed but whose document leg separates the
/// two fixtures, so the vector ranking provably differs from the keyword one.
struct SplitRankEmbedder;

impl Embedder for SplitRankEmbedder {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }

    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts
            .iter()
            .map(|t| match kind {
                EmbedKind::Query => vec![0.0, 1.0],
                EmbedKind::Document if t.contains("vecb") => vec![0.2, 0.98],
                EmbedKind::Document => vec![1.0, 0.0],
            })
            .collect())
    }
}

#[test]
fn udb5_hybrid_fusion_equation_and_vector_rank_flip() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    // `a.md` wins the keyword leg for "gamma" (tf 3 vs tf 1); `b.md` wins the
    // vector leg (cosine 0.98 vs 0.0). Fusion must blend the two, not repeat
    // the keyword order.
    std::fs::write(root.join("a.md"), "# A\ngamma gamma gamma\n").unwrap();
    std::fs::write(root.join("b.md"), "# B\ngamma vecb\n").unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "fused",
        ],
    );
    assert!(ok);
    let emb = SplitRankEmbedder;
    let (ok, idx) = inproc(&data, None, &["library", "index", "fused"], Some(&emb));
    assert!(ok, "{idx}");

    let (ok, kw) = inproc(
        &data,
        None,
        &["library", "find", "--query", "gamma", "--mode", "keyword"],
        Some(&emb),
    );
    assert!(ok, "{kw}");
    let kw_hits = kw["hits"].as_array().unwrap();
    assert_eq!(kw_hits.len(), 2, "{kw}");
    assert_eq!(
        kw_hits[0]["path"], "a.md",
        "keyword leg must rank a.md first"
    );

    let (ok, hy) = inproc(
        &data,
        None,
        &["library", "find", "--query", "gamma", "--mode", "hybrid"],
        Some(&emb),
    );
    assert!(ok, "{hy}");
    let hits = hy["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hy}");
    // The fusion equation must hold exactly for every hit: dropping fusion
    // and returning keyword scores would fail this line.
    for h in hits {
        let fused = h["score"].as_f64().unwrap();
        let kw_s = h["keyword_score"].as_f64().unwrap();
        let vec_s = h["vector_score"].as_f64().unwrap();
        assert!(
            (fused - (0.5 * kw_s + 0.5 * vec_s)).abs() < 1e-9,
            "hybrid score must fuse both legs: {h}"
        );
    }
    assert!(
        hits.iter()
            .any(|h| h["vector_score"].as_f64().unwrap() > 0.0),
        "vector leg must contribute: {hy}"
    );
    // NOTE: with default 0.5/0.5 weights this fixture fuses to a 0.5/0.5 tie
    // (keyword-normalized 1.0/0.0 vs vector-normalized 0.0/1.0), which the
    // deterministic keyword-first tie-break resolves to a.md. The rank flip
    // is proven below with vector-only weights against the keyword order.

    // With vector-only weights the fused score equals the vector score.
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(
        data.join("config").join("find.json"),
        r#"{"keyword_weight": 0.0, "vector_weight": 1.0}"#,
    )
    .unwrap();
    let (ok, vo) = inproc(
        &data,
        None,
        &["library", "find", "--query", "gamma", "--mode", "hybrid"],
        Some(&emb),
    );
    assert!(ok, "{vo}");
    let vo_hits = vo["hits"].as_array().unwrap();
    assert_eq!(vo_hits[0]["path"], "b.md", "{vo}");
    for h in vo_hits {
        assert!(
            (h["score"].as_f64().unwrap() - h["vector_score"].as_f64().unwrap()).abs() < 1e-9,
            "{h}"
        );
    }
}

struct CountingEmbedder {
    calls: Arc<AtomicUsize>,
}

impl Embedder for CountingEmbedder {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

#[test]
fn udb5_warm_default_model_reused_across_queries() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("hello.md"), "# Hello\nhello world\n").unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "warm",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &["library", "index", "warm", "--no-embed"],
    );
    assert!(ok);

    // Prime the process-wide default-model cache: both queries below pass
    // `None` as the embedder, so only a warm cache lets the vector leg run.
    clear_default_embedder_for_test(Some(&data));
    let calls = Arc::new(AtomicUsize::new(0));
    let primed: Arc<dyn Embedder> = Arc::new(CountingEmbedder {
        calls: calls.clone(),
    });
    set_default_embedder_for_test(&data, primed);

    let mut seen_empty = false;
    for _ in 0..2 {
        let (ok, res) = inproc(
            &data,
            None,
            &["library", "find", "--query", "hello", "--mode", "hybrid"],
            None,
        );
        assert!(ok, "{res}");
        // No vectors were ever embedded, so the state is honestly "empty" —
        // not "unavailable": the primed model answered the query leg.
        assert_eq!(res["libraries"][0]["vector"], "empty", "{res}");
        assert_eq!(res["hits"].as_array().unwrap().len(), 1, "{res}");
        seen_empty = true;
    }
    assert!(seen_empty);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "each query must embed through the warm cached model"
    );
    clear_default_embedder_for_test(Some(&data));
}

#[test]
fn udb5_empty_vectors_with_working_model_stays_available() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("plain.md"), "# Plain\njust some words\n").unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "evec",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &["library", "index", "evec", "--no-embed"],
    );
    assert!(ok);

    // Working model but zero embedded rows: empty, never unavailable, and the
    // keyword hits still come back.
    let emb = SplitRankEmbedder;
    let (ok, res) = inproc(
        &data,
        None,
        &["library", "find", "--query", "words", "--mode", "hybrid"],
        Some(&emb),
    );
    assert!(ok, "{res}");
    assert_eq!(res["libraries"][0]["vector"], "empty", "{res}");
    assert_eq!(res["hits"].as_array().unwrap().len(), 1, "{res}");

    // k=0 is rejected instead of silently returning one hit.
    let (ok, bad) = inproc(
        &data,
        None,
        &[
            "library", "find", "--query", "words", "--mode", "keyword", "--k", "0",
        ],
        Some(&emb),
    );
    assert!(!ok, "{bad}");
    assert_eq!(bad["error"]["code"], "InvalidArgument", "{bad}");
}

#[test]
fn udb5_find_succeeds_while_writer_holds_transaction() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("wal.md"),
        "# WAL\nconcurrent reader survives writer\n",
    )
    .unwrap();
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "wallib",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &["library", "index", "wallib", "--no-embed"],
    );
    assert!(ok);

    let mut writer = rusqlite::Connection::open(data.join("libraries/wallib/library.db")).unwrap();
    let tx = writer.transaction().unwrap();
    tx.execute(
        "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES ('pending.md','h',1,1)",
        [],
    )
    .unwrap();
    let (ok, found) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "find",
            "--query",
            "concurrent reader",
            "--mode",
            "keyword",
        ],
    );
    assert!(ok, "{found}");
    assert_eq!(found["hits"].as_array().unwrap().len(), 1);
    tx.rollback().unwrap();
}

#[test]
fn limit_and_k_identical_and_plain_find_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.md"), "# A\nalpha beta first note\n").unwrap();
    std::fs::write(root.join("b.md"), "# B\nalpha beta second note\n").unwrap();
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "aliases",
        ],
    );
    assert!(ok);
    let (ok, idx) = cli(
        &data,
        tmp.path(),
        &["library", "index", "aliases", "--no-embed"],
    );
    assert!(ok, "{idx}");
    // Index states keyword-only in one bilingual line with enable steps.
    let idx_notice = idx["notice"].as_str().expect("index notice");
    assert!(idx_notice.contains("keyword-only"), "{idx_notice}");
    assert!(
        idx_notice.contains("wefton settings set search.meaning on"),
        "{idx_notice}"
    );

    let (ok, by_limit) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "alpha", "--limit", "1"],
    );
    assert!(ok, "{by_limit}");
    let (ok, by_k) = cli(
        &data,
        tmp.path(),
        &["library", "find", "--query", "alpha", "--k", "1"],
    );
    assert!(ok, "{by_k}");
    // Identical output shape: both keep the default legacy shape.
    for res in [&by_limit, &by_k] {
        assert!(res.get("results").is_some(), "{res}");
        assert!(res.get("hits").is_none(), "must stay legacy shape: {res}");
        assert_eq!(res["results"].as_array().unwrap().len(), 1, "{res}");
        // Plain find says ranking is keyword-only (D4).
        let notice = res["notice"].as_str().expect("plain find notice");
        assert!(notice.contains("keyword-only"), "{notice}");
    }
    assert_eq!(by_limit["results"], by_k["results"]);

    // Status states keyword-only the same way.
    let (ok, status) = cli(&data, tmp.path(), &["library", "status", "aliases"]);
    assert!(ok, "{status}");
    assert_eq!(status["libraries"][0]["vectors"], 0);
    assert!(
        status["notice"]
            .as_str()
            .expect("status notice")
            .contains("keyword-only")
    );
}

#[test]
fn filename_like_query_ranks_owner_and_ordinary_query_uses_relevance() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    for (name, body) in [
        (
            "overview.md",
            "# Target\nmigration procedure migration procedure migration procedure\n",
        ),
        ("the-one.md", "# Irrelevant\nunrelated\n"),
        ("the-two.md", "# Irrelevant\nunrelated\n"),
        ("the-three.md", "# Irrelevant\nunrelated\n"),
        ("foo.md", "# Owner\ncontents\n"),
        ("foo-md.md", "# Other\nunrelated\n"),
    ] {
        std::fs::write(root.join(name), body).unwrap();
    }
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "kb",
        ],
    );
    assert!(ok);
    let (ok, idx) = cli(&data, tmp.path(), &["library", "index", "kb", "--no-embed"]);
    assert!(ok, "{idx}");
    let (ok, ordinary) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "find",
            "the migration procedure",
            "--library",
            "kb",
            "--limit",
            "5",
        ],
    );
    assert!(ok, "{ordinary}");
    assert_eq!(
        ordinary["results"][0]["path"], "overview.md",
        "ordinary query must use relevance: {ordinary}"
    );
    let (ok, exact) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "find",
            "foo.md",
            "--library",
            "kb",
            "--limit",
            "5",
        ],
    );
    assert!(ok, "{exact}");
    assert_eq!(
        exact["results"][0]["path"], "foo.md",
        "exact filename query must rank owner first: {exact}"
    );
}

#[test]
fn filename_query_with_extension_ranks_exact_stem_first() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("foo.md"), "# Other\nfoo\n").unwrap();
    std::fs::write(
        root.join("foo.txt.md"),
        "# Target\nfoo txt foo txt foo txt\n",
    )
    .unwrap();
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "kb",
        ],
    );
    assert!(ok);
    let (ok, idx) = cli(&data, tmp.path(), &["library", "index", "kb", "--no-embed"]);
    assert!(ok, "{idx}");
    let (ok, res) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "find",
            "foo.txt",
            "--library",
            "kb",
            "--limit",
            "5",
        ],
    );
    assert!(ok, "{res}");
    assert_eq!(
        res["results"][0]["path"], "foo.txt.md",
        "exact stem must rank first: {res}"
    );
}

#[test]
fn library_find_shows_the_matching_passage_or_declines_a_weak_match() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    let filler = "Some unrelated text about the schedule. ".repeat(15);
    std::fs::write(
        docs.join("handbook.md"),
        format!(
            "# Payment\nInvoice overview.\n{filler}\nInvoices expiring tomorrow renew for 45 days.\n# 規定\n郵寄包裹每次限重八公斤。\n"
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let (ok, value) = cli(&data, tmp.path(), args);
        assert!(ok, "{value}");
        value
    };
    run(&[
        "library",
        "add",
        "--id",
        "notes",
        "--root",
        docs.to_str().unwrap(),
    ]);
    run(&["library", "index", "notes", "--no-embed"]);
    let hit = run(&["library", "find", "invoice renew", "--limit", "1"]);
    let first = &hit["results"][0];
    assert_eq!(first["heading_path"], "Payment");
    assert!(
        first["snippet"].as_str().unwrap().contains("45 days"),
        "{hit}"
    );
    let zh = run(&[
        "library",
        "find",
        "請問郵寄包裹有什麼規定",
        "--mode",
        "keyword",
    ]);
    assert!(
        zh["hits"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("八公斤"),
        "{zh}"
    );
    let absent = run(&["library", "find", "slide 9 invoice renew"]);
    assert_eq!(absent["results"], serde_json::json!([]), "{absent}");
    assert!(
        absent["notice"]
            .as_str()
            .unwrap()
            .contains("No close match")
    );
    let miss = run(&["library", "find", "invoice volcano eruptions"]);
    assert_eq!(miss["results"], serde_json::json!([]), "{miss}");
    let line = miss["notice"].as_str().unwrap();
    assert!(
        line.contains("No close match") && !line.contains('\n'),
        "{line}"
    );
}
