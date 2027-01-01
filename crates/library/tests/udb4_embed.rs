//! ACCEPTANCE:
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;
use wefton_foundation::core_error::WeftonError;
use wefton_library::embed::{
    DEFAULT_RECIPE, EMBED_DIM, EmbedKind, Embedder, VectorIndex, VectorIndexCache, cosine_i8_f32,
    dequantize_int8, embed_missing, is_model_unavailable, l2_normalize, quantize_int8,
};

const DDL: &str = "
PRAGMA foreign_keys=ON;
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    ord INTEGER NOT NULL,
    heading_path TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL,
    meta TEXT NOT NULL DEFAULT '{}',
    UNIQUE(path, ord)
);
";

struct HashEmbedder {
    recipe: String,
    dim: usize,
    batch_sizes: Mutex<Vec<usize>>,
}

impl HashEmbedder {
    fn new(recipe: &str, dim: usize) -> Self {
        Self {
            recipe: recipe.to_owned(),
            dim,
            batch_sizes: Mutex::new(Vec::new()),
        }
    }

    fn batches(&self) -> Vec<usize> {
        self.batch_sizes.lock().unwrap().clone()
    }
}

impl Embedder for HashEmbedder {
    fn recipe(&self) -> &str {
        &self.recipe
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        self.batch_sizes.lock().unwrap().push(texts.len());
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let mut v = vec![0.0f32; self.dim];
            let digest = Sha256::digest(text.as_bytes());
            for (i, slot) in v.iter_mut().enumerate() {
                let b = digest[i % digest.len()];
                *slot = (f32::from(b) - 127.5) / 127.5;
            }
            let _ = l2_normalize(&mut v);
            out.push(v);
        }
        Ok(out)
    }
}

fn open_db(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(DDL).unwrap();
    conn
}

fn insert_chunk(conn: &Connection, id: i64, path: &str, ord: i64, text: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, 'h', 1, 0)",
        params![path],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text) \
         VALUES (?1, ?2, ?3, 'H', 1, 2, 'h', ?4)",
        params![id, path, ord, text],
    )
    .unwrap();
}

#[test]
fn embed_missing_incremental_edit_delete_recipe_and_batches() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = open_db(&tmp.path().join("library.db"));
    for i in 1..=20 {
        insert_chunk(&conn, i, "doc.md", i, &format!("chunk text number {i}"));
    }

    let emb = HashEmbedder::new(DEFAULT_RECIPE, 16);
    let first = embed_missing(&writer(&conn), &emb, usize::MAX).unwrap();
    assert_eq!(first.embedded, 20);
    assert_eq!(first.remaining, 0);
    assert_eq!(emb.batches(), vec![8, 8, 4]);

    let has_part: i64 = conn
        .query_row(
            "SELECT count(*) FROM schema_parts WHERE part = 'embed:1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_part, 1);

    let second = embed_missing(&writer(&conn), &emb, usize::MAX).unwrap();
    assert_eq!(second.embedded, 0);
    assert_eq!(second.remaining, 0);

    conn.execute("DELETE FROM chunks WHERE id = 2", []).unwrap();
    let vec_for_2: i64 = conn
        .query_row("SELECT count(*) FROM vectors WHERE chunk_id = 2", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(vec_for_2, 0);

    insert_chunk(&conn, 21, "doc.md", 21, "edited replacement chunk");
    let third = embed_missing(&writer(&conn), &emb, usize::MAX).unwrap();
    assert_eq!(third.embedded, 1);
    assert_eq!(third.remaining, 0);

    let emb_v2 = HashEmbedder::new("eg2-text-q8|daa72c51|cpu|prompt-v2|trunc1024|l2|int8", 16);
    let reembedded = embed_missing(&writer(&conn), &emb_v2, usize::MAX).unwrap();
    assert_eq!(reembedded.embedded, 20);
    assert_eq!(reembedded.remaining, 0);
}

#[test]
fn int8_round_trip_cosine_and_search_k_over_count() {
    let mut state: u64 = 0x5eed_cafe_1234_5678;
    let mut orig = Vec::with_capacity(EMBED_DIM);
    for _ in 0..EMBED_DIM {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let unit = ((state >> 33) as f32 / (u32::MAX as f32)) * 2.0 - 1.0;
        orig.push(unit);
    }
    assert!(l2_normalize(&mut orig));
    let (scale, quantized) = quantize_int8(&orig);
    let recon = dequantize_int8(scale, &quantized);
    let cos = cosine_i8_f32(scale, &quantized, &orig);
    assert!(cos >= 0.999, "cosine {cos} < 0.999");
    let dot_recon: f32 = recon.iter().zip(&orig).map(|(a, b)| a * b).sum();
    let norm_recon: f32 = recon.iter().map(|a| a * a).sum::<f32>().sqrt();
    assert!((dot_recon / norm_recon) >= 0.999);

    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("library.db");
    let conn = open_db(&db_path);
    insert_chunk(&conn, 1, "a.md", 0, "alpha");
    insert_chunk(&conn, 2, "b.md", 0, "beta");
    insert_chunk(&conn, 3, "c.md", 0, "gamma");
    let emb = HashEmbedder::new(DEFAULT_RECIPE, 8);
    embed_missing(&writer(&conn), &emb, usize::MAX).unwrap();

    let mut cache = VectorIndexCache::new();
    let q = emb.embed(&["beta"], EmbedKind::Query).unwrap().remove(0);
    let idx = cache.get_or_load(&db_path, &conn, None).unwrap();
    let hits = idx.search(&q, 10);
    assert_eq!(cache.load_count(), 1);
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].0, 2);
    assert!(hits.windows(2).all(|w| w[0].1 >= w[1].1));

    let _ = cache.get_or_load(&db_path, &conn, None).unwrap();
    assert_eq!(cache.load_count(), 1);
    let loaded = VectorIndex::load(&conn).unwrap();
    assert_eq!(loaded.len(), 3);
}

#[test]
fn ort_embedder_refuses_bilingually_when_native_runtime_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let err = match wefton_library::embed::OrtEmbedder::load_default(
        tmp.path(),
        wefton_library::embed::DEFAULT_INTRA_THREADS,
    ) {
        Ok(_) => panic!("expected refusal when native ONNX Runtime shared library is absent"),
        Err(e) => e,
    };
    assert!(is_model_unavailable(&err), "{err:?}");
    assert!(err.message.contains("嵌入模型不可用"), "{}", err.message);
    assert!(
        err.message.contains("libonnxruntime.so") || err.message.contains("onnxruntime.dll"),
        "{}",
        err.message
    );
}

#[test]
fn ort_tokenizer_formats_prompts_pads_and_truncates_at_1024() {
    use std::str::FromStr;
    use tokenizers::Tokenizer;

    let json_tok = r#"{
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": [],
        "normalizer": null,
        "pre_tokenizer": { "type": "Whitespace" },
        "post_processor": null,
        "decoder": null,
        "model": {
            "type": "WordLevel",
            "vocab": {
                "[UNK]": 0,
                "title": 1,
                ":": 2,
                "none": 3,
                "|": 4,
                "text": 5,
                "task": 6,
                "search": 7,
                "result": 8,
                "query": 9,
                "alpha": 10,
                "beta": 11,
                "word": 12
            },
            "unk_token": "[UNK]"
        }
    }"#;
    let mut tok = Tokenizer::from_str(json_tok).unwrap();
    wefton_library::embed::configure_tokenizer(&mut tok).unwrap();

    let long_text = std::iter::repeat_n("word", 1500)
        .collect::<Vec<_>>()
        .join(" ");
    let (ids, mask) = wefton_library::embed::tokenize_batch_for_ort(
        &tok,
        &["alpha", &long_text],
        EmbedKind::Document,
    )
    .unwrap();
    assert_eq!(ids.nrows(), 2);
    assert_eq!(ids.ncols(), wefton_library::embed::MAX_SEQ_LEN);
    assert_eq!(mask.shape(), ids.shape());
    assert_eq!(mask[[0, 0]], 1);
    assert_eq!(mask[[0, wefton_library::embed::MAX_SEQ_LEN - 1]], 0);
    assert_eq!(mask[[1, wefton_library::embed::MAX_SEQ_LEN - 1]], 1);

    let (q_ids, q_mask) =
        wefton_library::embed::tokenize_batch_for_ort(&tok, &["beta"], EmbedKind::Query).unwrap();
    assert_eq!(q_ids.nrows(), 1);
    assert!(q_ids.ncols() >= 5);
    assert_eq!(q_mask[[0, 0]], 1);
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    assert_eq!(path.file_name().unwrap(), "library.db");
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}

#[cfg(all(debug_assertions, unix))]
#[test]
fn model_load_without_receipt_and_damage_in_a_spaced_path() {
    use std::fs;
    use wefton_library::parts;
    let tmp = tempfile::tempdir().unwrap();
    if std::env::var_os("WEFTON_TEST_MODEL_LOAD").is_none() {
        // Only this child uses the stand-in catalog, even under cargo test.
        let catalog = tmp.path().join("parts.json");
        let document = serde_json::json!({"parts": [{
            "key": parts::TEXT_MODEL, "name": "test model", "files": [{
                "url":"http://127.0.0.1:1/model", "dest":"model", "bytes":4,
                "sha256":Sha256::digest(b"good").iter().map(|b| format!("{b:02x}")).collect::<String>()
            }]
        }]});
        fs::write(&catalog, document.to_string()).unwrap();
        let mut child = wefton_process::test_guard::ChildGuard::spawn(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "model_load_without_receipt_and_damage_in_a_spaced_path",
                ])
                .env("WEFTON_TEST_MODEL_LOAD", "1")
                .env(parts::ENV_CATALOG, catalog),
        )
        .unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(20));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let data = tmp.path().join("a / / b");
    fs::create_dir_all(data.join("model.receipt")).unwrap();
    let path = data.join("model");
    fs::write(&path, b"good").unwrap();
    let value = parts::load_unchanged(&data, parts::TEXT_MODEL, || Ok(42)).unwrap();
    assert_eq!(value, 42);
    assert!(data.join("model.receipt").is_dir());
    fs::write(&path, b"oops").unwrap();
    let err =
        parts::load_unchanged::<()>(&data, parts::TEXT_MODEL, || panic!("damaged")).unwrap_err();
    assert!(wefton_library::embed::is_model_integrity(&err));
    let (en, zh) = err.message.split_once(" / ").unwrap();
    assert!(
        en.contains(r"a\x20/\x20/ b/model.damaged") && en.contains("set aside"),
        "{en}"
    );
    assert!(
        zh.contains(r"a\x20/\x20/ b/model.damaged") && zh.contains("已移到"),
        "{zh}"
    );
    assert!(!zh.contains("set aside") && !zh.contains(" / "), "{zh}");
}
