//! ACCEPTANCE:

use prost::Message;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::WeftonError;
use wefton_library::embed::npu::onnx_proto::{
    FunctionProto, GraphProto, ModelProto, NodeProto, OperatorSetIdProto, TENSOR_FLOAT,
    TENSOR_INT64, TensorProto, ValueInfoProto,
};
use wefton_library::embed::npu::rewrite::{
    ensure_rewritten_model, make_float_attr, make_int_attr_pub, rewrite_onnx_bytes, sha256_hex,
};
use wefton_library::embed::{
    DEFAULT_RECIPE, DeviceProbe, EmbedDevicePref, EmbedKind, Embedder, NPU_RECIPE, NpuEmbedder,
    NpuSingleTextRunner, OPENVINO_VERSION, OsDeviceProbe, ParityKey, VectorIndex, VectorIndexCache,
    embed_missing, is_model_integrity, pad_to_bucket, prune_ov_cache, run_parity_gate,
    select_embedder,
};

struct ConstEmbedder {
    recipe: String,
    vec: Vec<f32>,
    calls: Arc<AtomicUsize>,
}

impl Embedder for ConstEmbedder {
    fn recipe(&self) -> &str {
        &self.recipe
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(texts.iter().map(|_| self.vec.clone()).collect())
    }
}

struct FixtureDeviceProbe {
    npu: bool,
    gpu: bool,
    ov_lib: Result<PathBuf, String>,
}

impl DeviceProbe for FixtureDeviceProbe {
    fn has_npu(&self) -> bool {
        self.npu
    }

    fn has_gpu(&self) -> bool {
        self.gpu
    }

    fn openvino_available(&self, _data_dir: &Path) -> Result<PathBuf, String> {
        self.ov_lib.clone()
    }
}

fn synthetic_model(interleaved: i64, pos_dims: Vec<i64>, opset: i64) -> Vec<u8> {
    let model = ModelProto {
        ir_version: 10,
        opset_import: vec![
            OperatorSetIdProto {
                domain: String::new(),
                version: opset,
            },
            OperatorSetIdProto {
                domain: "com.microsoft".into(),
                version: 1,
            },
        ],
        graph: Some(GraphProto {
            name: "eg2_test".into(),
            input: vec![
                ValueInfoProto {
                    name: "input_ids".into(),
                    ..Default::default()
                },
                ValueInfoProto {
                    name: "image_features".into(),
                    ..Default::default()
                },
                ValueInfoProto {
                    name: "video_features".into(),
                    ..Default::default()
                },
                ValueInfoProto {
                    name: "audio_features".into(),
                    ..Default::default()
                },
            ],
            initializer: vec![
                TensorProto {
                    name: "pos_ids".into(),
                    dims: pos_dims,
                    data_type: TENSOR_INT64,
                    int64_data: vec![0],
                    ..Default::default()
                },
                TensorProto {
                    name: "cos_cache".into(),
                    dims: vec![16, 4],
                    data_type: TENSOR_FLOAT,
                    float_data: vec![1.0; 64],
                    ..Default::default()
                },
                TensorProto {
                    name: "sin_cache".into(),
                    dims: vec![16, 4],
                    data_type: TENSOR_FLOAT,
                    float_data: vec![0.0; 64],
                    ..Default::default()
                },
                TensorProto {
                    name: "gamma".into(),
                    dims: vec![8],
                    data_type: TENSOR_FLOAT,
                    float_data: vec![1.0; 8],
                    ..Default::default()
                },
            ],
            node: vec![
                NodeProto {
                    name: "rope_0".into(),
                    domain: "com.microsoft".into(),
                    op_type: "RotaryEmbedding".into(),
                    input: vec![
                        "x".into(),
                        "pos_ids".into(),
                        "cos_cache".into(),
                        "sin_cache".into(),
                    ],
                    output: vec!["rope_out".into()],
                    attribute: vec![make_int_attr_pub("interleaved", interleaved)],
                    ..Default::default()
                },
                NodeProto {
                    name: "skip_sln_0".into(),
                    domain: "com.microsoft".into(),
                    op_type: "SkipSimplifiedLayerNormalization".into(),
                    input: vec!["rope_out".into(), "skip".into(), "gamma".into()],
                    output: vec![
                        "skip_y".into(),
                        "skip_mean".into(),
                        "skip_inv".into(),
                        "skip_res".into(),
                    ],
                    attribute: vec![make_float_attr("epsilon", 1e-12)],
                    ..Default::default()
                },
                NodeProto {
                    name: "sln_0".into(),
                    domain: String::new(),
                    op_type: "SimplifiedLayerNormalization".into(),
                    input: vec!["skip_y".into(), "gamma".into()],
                    output: vec!["sln_y".into(), "sln_inv".into()],
                    attribute: vec![
                        make_int_attr_pub("axis", -1),
                        make_int_attr_pub("stash_type", i64::from(TENSOR_FLOAT)),
                        make_float_attr("epsilon", 1e-5),
                    ],
                    ..Default::default()
                },
                NodeProto {
                    name: "size_0".into(),
                    domain: String::new(),
                    op_type: "Size".into(),
                    input: vec!["sln_y".into()],
                    output: vec!["total_elems".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        functions: vec![FunctionProto {
            name: "helper_fn".into(),
            node: vec![NodeProto {
                name: "fn_size".into(),
                op_type: "Size".into(),
                input: vec!["a".into()],
                output: vec!["b".into()],
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    model.encode_to_vec()
}

#[test]
fn probe_none_uses_cpu_no_notice_and_gpu_never_chosen_in_auto() {
    let tmp = tempfile::tempdir().unwrap();
    let cpu_calls = Arc::new(AtomicUsize::new(0));
    let mk_cpu = || -> Box<dyn Embedder> {
        Box::new(ConstEmbedder {
            recipe: DEFAULT_RECIPE.into(),
            vec: vec![1.0, 0.0, 0.0, 0.0],
            calls: Arc::clone(&cpu_calls),
        })
    };

    let none_probe = FixtureDeviceProbe {
        npu: false,
        gpu: false,
        ov_lib: Err("missing".into()),
    };
    let (_, choice) = select_embedder(
        tmp.path(),
        EmbedDevicePref::Auto,
        &none_probe,
        mk_cpu,
        |_| Err("unreachable".into()),
    );
    assert_eq!(choice.device, "cpu");
    assert_eq!(choice.notice, None);

    let gpu_only_probe = FixtureDeviceProbe {
        npu: false,
        gpu: true,
        ov_lib: Ok(PathBuf::from("/fake/libopenvino_c.so")),
    };
    let (_, auto_choice) = select_embedder(
        tmp.path(),
        EmbedDevicePref::Auto,
        &gpu_only_probe,
        mk_cpu,
        |_| Ok(mk_cpu()),
    );
    assert_eq!(auto_choice.device, "cpu");
    assert_eq!(auto_choice.notice, None);

    let (_, gpu_choice) = select_embedder(
        tmp.path(),
        EmbedDevicePref::Gpu,
        &gpu_only_probe,
        mk_cpu,
        |_| Ok(mk_cpu()),
    );
    assert_eq!(gpu_choice.device, "gpu");
    assert_eq!(gpu_choice.notice, None);
}

#[test]
fn npu_found_openvino_missing_falls_back_to_cpu_with_one_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let probe = FixtureDeviceProbe {
        npu: true,
        gpu: false,
        ov_lib: Err("OpenVINO native runtime not found / 找不到 OpenVINO".into()),
    };
    let (_, choice) = select_embedder(
        tmp.path(),
        EmbedDevicePref::Auto,
        &probe,
        || {
            Box::new(ConstEmbedder {
                recipe: DEFAULT_RECIPE.into(),
                vec: vec![1.0, 0.0],
                calls: Arc::new(AtomicUsize::new(0)),
            })
        },
        |_| panic!("should not construct NPU without OV"),
    );
    assert_eq!(choice.device, "cpu");
    assert!(
        choice.notice.as_deref().unwrap_or("").contains("OpenVINO"),
        "{choice:?}"
    );
}

#[test]
fn rewrite_all_five_transforms_deterministic_zero_custom_ops_and_tamper_rebuilds() {
    let raw = synthetic_model(0, vec![1], 21);
    let (out1, counts1) = rewrite_onnx_bytes(&raw).unwrap();
    let (out2, counts2) = rewrite_onnx_bytes(&raw).unwrap();
    assert_eq!(out1, out2, "rewrite must be byte-for-byte deterministic");
    assert_eq!(counts1, counts2);
    assert_eq!(counts1.dropped_inputs, 3);
    assert_eq!(counts1.rotary_embedding, 1);
    assert_eq!(counts1.skip_simplified_ln, 1);
    assert_eq!(counts1.simplified_ln, 1);
    assert_eq!(counts1.size_ops, 2);

    let decoded = ModelProto::decode(out1.as_slice()).unwrap();
    let g = decoded.graph.unwrap();
    assert_eq!(g.input.len(), 1);
    assert_eq!(g.input[0].name, "input_ids");
    for feat in ["image_features", "video_features", "audio_features"] {
        let init = g.initializer.iter().find(|t| t.name == feat).unwrap();
        assert_eq!(init.dims, vec![0, 512]);
        assert_eq!(init.data_type, TENSOR_FLOAT);
    }
    assert!(g.node.iter().all(|n| n.domain != "com.microsoft"));
    assert!(g.node.iter().all(|n| n.op_type != "Size"));
    assert!(
        g.node
            .iter()
            .all(|n| n.op_type != "SimplifiedLayerNormalization")
    );
    assert!(
        g.node
            .iter()
            .all(|n| n.op_type != "SkipSimplifiedLayerNormalization")
    );
    assert!(
        decoded.functions[0]
            .node
            .iter()
            .all(|n| n.op_type != "Size")
    );

    let tmp = tempfile::tempdir().unwrap();
    let in_path = tmp.path().join("model_quantized.onnx");
    let out_path = tmp.path().join("model_rope4.onnx");
    let manifest_path = tmp.path().join("rope4.json");
    std::fs::write(&in_path, &raw).unwrap();

    let bad_err =
        ensure_rewritten_model(&in_path, "0000badsha", &out_path, &manifest_path).unwrap_err();
    assert!(is_model_integrity(&bad_err), "{bad_err:?}");
    assert!(!out_path.exists(), "bad input sha must leave no rope4 file");

    let good_sha = sha256_hex(&raw);
    let info1 = ensure_rewritten_model(&in_path, &good_sha, &out_path, &manifest_path).unwrap();
    assert!(info1.rebuilt);
    let info2 = ensure_rewritten_model(&in_path, &good_sha, &out_path, &manifest_path).unwrap();
    assert!(!info2.rebuilt);
    assert_eq!(info1.output_sha256, info2.output_sha256);

    std::fs::write(&out_path, b"tampered-onnx-bytes").unwrap();
    let info3 = ensure_rewritten_model(&in_path, &good_sha, &out_path, &manifest_path).unwrap();
    assert!(info3.rebuilt, "tampered rope4 file must be rebuilt");
    assert_eq!(info3.output_sha256, info1.output_sha256);
}

#[test]
fn rewrite_refuses_interleaved_bad_position_ids_and_wrong_opset() {
    let bad_interleaved = synthetic_model(1, vec![1], 21);
    assert!(rewrite_onnx_bytes(&bad_interleaved).is_err());

    let bad_pos_dims = synthetic_model(0, vec![1, 16], 21);
    assert!(rewrite_onnx_bytes(&bad_pos_dims).is_err());

    let bad_opset = synthetic_model(0, vec![1], 17);
    assert!(rewrite_onnx_bytes(&bad_opset).is_err());
}

#[test]
fn parity_gate_fails_at_098_caches_verdict_without_retry_until_key_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = tmp.path().join("rope4.json");

    let cpu_calls = Arc::new(AtomicUsize::new(0));
    let npu_calls = Arc::new(AtomicUsize::new(0));
    let cpu = ConstEmbedder {
        recipe: DEFAULT_RECIPE.into(),
        vec: vec![1.0, 0.0, 0.0, 0.0],
        calls: Arc::clone(&cpu_calls),
    };
    let cos98_sin = (1.0f32 - 0.98 * 0.98).sqrt();
    let npu_bad = ConstEmbedder {
        recipe: NPU_RECIPE.into(),
        vec: vec![0.98, cos98_sin, 0.0, 0.0],
        calls: Arc::clone(&npu_calls),
    };

    let key = ParityKey {
        input_sha256: "in_sha_1".into(),
        output_sha256: "out_sha_1".into(),
        ov_version: OPENVINO_VERSION.into(),
        device: "NPU".into(),
    };
    let err1 = run_parity_gate(&manifest, &key, &npu_bad, &cpu).unwrap_err();
    assert!(err1.contains("0.98"), "{err1}");
    assert_eq!(npu_calls.load(Ordering::SeqCst), 1);

    let err2 = run_parity_gate(&manifest, &key, &npu_bad, &cpu).unwrap_err();
    assert!(err2.contains("0.98"), "{err2}");
    assert_eq!(
        npu_calls.load(Ordering::SeqCst),
        1,
        "cached failed verdict must not re-run NPU until key changes"
    );

    let key2 = ParityKey {
        ov_version: "2026.4.2".into(),
        ..key
    };
    let npu_good = ConstEmbedder {
        recipe: NPU_RECIPE.into(),
        vec: vec![0.999, (1.0f32 - 0.999 * 0.999).sqrt(), 0.0, 0.0],
        calls: Arc::clone(&npu_calls),
    };
    let cosines = run_parity_gate(&manifest, &key2, &npu_good, &cpu).unwrap();
    assert_eq!(cosines.len(), 8);
    assert!(cosines.iter().all(|&c| c >= 0.99));
}

struct NanOnSecondRunner;

impl NpuSingleTextRunner for NanOnSecondRunner {
    fn embed_one(
        &self,
        text: &str,
        _kind: EmbedKind,
        _bucket: usize,
    ) -> Result<Vec<f32>, WeftonError> {
        if text == "trigger_nan" {
            Ok(vec![f32::NAN, 0.0, 0.0, 0.0])
        } else {
            Ok(vec![0.0, 1.0, 0.0, 0.0])
        }
    }
}

#[test]
fn fake_npu_nan_falls_back_single_text_to_cpu_and_device_switch_embeds_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let cpu_calls = Arc::new(AtomicUsize::new(0));
    let cpu = Arc::new(ConstEmbedder {
        recipe: DEFAULT_RECIPE.into(),
        vec: vec![1.0, 0.0, 0.0, 0.0],
        calls: Arc::clone(&cpu_calls),
    });
    let npu = NpuEmbedder::new(Box::new(NanOnSecondRunner), cpu.clone(), tmp.path());

    let vecs = npu
        .embed(&["normal_doc", "trigger_nan"], EmbedKind::Document)
        .unwrap();
    assert_eq!(vecs.len(), 2);
    assert!((vecs[0][1] - 1.0).abs() < 1e-5, "first text from NPU");
    assert!(
        (vecs[1][0] - 1.0).abs() < 1e-5,
        "NaN text from CPU fallback"
    );
    assert_eq!(npu.notices().len(), 1);
    assert_eq!(cpu_calls.load(Ordering::SeqCst), 1);

    let (bucket, padded_ids, padded_mask) = pad_to_bucket(&[10, 20, 30], &[1, 1, 1]);
    assert_eq!(bucket, 128);
    assert_eq!(padded_ids.len(), 128);
    assert_eq!(padded_mask[2], 1);
    assert_eq!(padded_mask[3], 0);

    let db_dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(db_dir.path().join("library.db")).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON; \
         CREATE TABLE schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('a.md', 'h', 10, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) VALUES(1, 'a.md', 0, 'H', 1, 2, 'c1', 'hello', '{}')",
        params![],
    )
    .unwrap();

    let s_cpu = embed_missing(&writer(&conn), cpu.as_ref(), 100).unwrap();
    assert_eq!(s_cpu.embedded, 1);
    let s_npu = embed_missing(&writer(&conn), &npu, 100).unwrap();
    assert_eq!(
        s_npu.embedded, 0,
        "switching cpu -> npu must count existing cpu rows as present"
    );
}

#[test]
fn ov_cache_pruning_evicts_oldest_first_above_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("ov_cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("a.blob"), vec![1u8; 60]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(cache.join("b.blob"), vec![2u8; 60]).unwrap();
    let removed = prune_ov_cache(&cache, 80).unwrap();
    assert_eq!(removed, 1);
    assert!(!cache.join("a.blob").exists());
    assert!(cache.join("b.blob").exists());
}

#[test]
#[ignore = "requires host with /dev/accel/accel* NPU hardware and OpenVINO 2026.4.1 native runtime"]
fn real_npu_hardware_check_requires_dev_accel() {
    assert!(wefton_library::embed::has_linux_accel_device());
}

struct BucketRecorder {
    buckets: Arc<Mutex<Vec<usize>>>,
}

impl NpuSingleTextRunner for BucketRecorder {
    fn embed_one(
        &self,
        _text: &str,
        _kind: EmbedKind,
        bucket: usize,
    ) -> Result<Vec<f32>, WeftonError> {
        self.buckets.lock().unwrap().push(bucket);
        Ok(vec![1.0, 0.0, 0.0, 0.0])
    }
}

#[test]
fn cjk_text_without_spaces_buckets_by_character_count() {
    let tmp = tempfile::tempdir().unwrap();
    let cpu = Arc::new(ConstEmbedder {
        recipe: DEFAULT_RECIPE.into(),
        vec: vec![1.0, 0.0, 0.0, 0.0],
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let buckets = Arc::new(Mutex::new(Vec::new()));
    let npu = NpuEmbedder::new(
        Box::new(BucketRecorder {
            buckets: buckets.clone(),
        }),
        cpu,
        tmp.path(),
    );
    // 600 Traditional-Chinese characters with no whitespace: the old
    // whitespace estimator always landed in bucket 128.
    let long_zh: String = "繁".repeat(600);
    npu.embed(&[&long_zh], EmbedKind::Document).unwrap();
    let got = buckets.lock().unwrap()[0];
    assert!(
        got >= 512,
        "600 CJK chars with no spaces must not land in bucket 128, got {got}"
    );
}

#[test]
fn os_device_probe_never_panics_without_runtime() {
    // A missing OpenVINO native library must fail closed to `false`
    // (CPU fallback), never unwind into the caller.
    let probe = OsDeviceProbe;
    let _ = probe.has_gpu();
    let _ = probe.has_npu();
}

#[test]
fn rewrite_refuses_non_float_skip_sln() {
    let raw = synthetic_model(0, vec![1], 21);
    let mut model = ModelProto::decode(raw.as_slice()).unwrap();
    for node in model.graph.as_mut().unwrap().node.iter_mut() {
        if node.op_type == "SkipSimplifiedLayerNormalization" {
            // ONNX TensorProto.DataType DOUBLE = 11: transform (c) is fp32-only.
            node.attribute.push(make_int_attr_pub("stash_type", 11));
        }
    }
    let bytes = model.encode_to_vec();
    let err = rewrite_onnx_bytes(&bytes).unwrap_err();
    assert!(err.message.contains("stash_type"), "{err:?}");
}

#[test]
fn rewrite_refuses_sln_inside_function_body() {
    let raw = synthetic_model(0, vec![1], 21);
    let mut model = ModelProto::decode(raw.as_slice()).unwrap();
    model.functions[0].node.push(NodeProto {
        name: "fn_sln".into(),
        op_type: "SimplifiedLayerNormalization".into(),
        input: vec!["a".into(), "g".into()],
        output: vec!["b".into()],
        ..Default::default()
    });
    let bytes = model.encode_to_vec();
    let err = rewrite_onnx_bytes(&bytes).unwrap_err();
    assert!(err.message.contains("function"), "{err:?}");
}

#[test]
fn compatible_npu_recipe_loads_cpu_rows_after_device_switch() {
    let db_dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(db_dir.path().join("library.db")).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON; \
         CREATE TABLE schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('a.md', 'h', 10, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) VALUES(1, 'a.md', 0, 'H', 1, 2, 'c1', 'hello', '{}')",
        [],
    )
    .unwrap();
    let cpu = ConstEmbedder {
        recipe: DEFAULT_RECIPE.into(),
        vec: vec![1.0, 0.0, 0.0, 0.0],
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let stats = embed_missing(&writer(&conn), &cpu, 100).unwrap();
    assert_eq!(stats.embedded, 1);
    let idx = VectorIndex::load_for_recipe(&conn, NPU_RECIPE).unwrap();
    assert_eq!(
        idx.len(),
        1,
        "NPU filter must see compatible CPU rows after a device switch"
    );
}

#[test]
fn vector_cache_invalidates_on_equal_count_wal_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; \
         CREATE TABLE schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));",
    )
    .unwrap();
    for id in 1..=2 {
        conn.execute(
            "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES('a.md', 'h', 10, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) VALUES(?1, 'a.md', ?1, 'H', 1, 2, 'c', 'hello', '{}')",
            params![id],
        )
        .unwrap();
    }
    let cpu = ConstEmbedder {
        recipe: DEFAULT_RECIPE.into(),
        vec: vec![1.0, 0.0, 0.0, 0.0],
        calls: Arc::new(AtomicUsize::new(0)),
    };
    embed_missing(&writer(&conn), &cpu, 100).unwrap();

    let mut cache = VectorIndexCache::new();
    let first = cache.get_or_load(&db_path, &conn, None).unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(cache.load_count(), 1);

    // A second connection replaces vector bytes in place: same row count,
    // same recipe, main-file size untouched. The cache must still reload.
    {
        let writer = Connection::open(&db_path).unwrap();
        writer
            .execute("UPDATE vectors SET scale = 999.0 WHERE chunk_id = 1", [])
            .unwrap();
    }
    let second = cache.get_or_load(&db_path, &conn, None).unwrap();
    assert_eq!(second.len(), 2);
    assert_eq!(
        cache.load_count(),
        2,
        "equal-count WAL replacement must invalidate the cache"
    );
}

#[test]
fn rewrite_refuses_unmodeled_tensor_segment_field() {
    // Hand-built wire bytes: ModelProto{ graph{ initializer{ name:"x",
    // segment{begin:0} } } }. Tag 3 (segment) is not modeled by the prost
    // subset, so the rewrite must fail closed instead of dropping it.
    let tensor: Vec<u8> = vec![0x42, 0x01, b'x', 0x1A, 0x02, 0x08, 0x00];
    let mut graph: Vec<u8> = vec![0x12, 0x01, b'g', 0x2A, tensor.len() as u8];
    graph.extend_from_slice(&tensor);
    let mut model: Vec<u8> = vec![0x3A, graph.len() as u8];
    model.extend_from_slice(&graph);
    let err = rewrite_onnx_bytes(&model).unwrap_err();
    assert!(is_model_integrity(&err), "{err:?}");
    assert!(err.message.contains('3'), "{err:?}");
}

#[test]
fn production_selection_gates_accelerated_embedder_on_parity() {
    use wefton_library::embed::{EmbedderChoice, ParityKey, production_embedder_with};
    let dir = tempfile::tempdir().unwrap();
    let probe = FixtureDeviceProbe {
        npu: true,
        gpu: false,
        ov_lib: Ok(PathBuf::from("/fake/libopenvino_c.so")),
    };
    let cpu = || -> Arc<dyn Embedder> {
        Arc::new(ConstEmbedder {
            recipe: DEFAULT_RECIPE.into(),
            vec: vec![1.0, 0.0, 0.0, 0.0],
            calls: Arc::new(AtomicUsize::new(0)),
        })
    };
    let key = ParityKey {
        input_sha256: "in".into(),
        output_sha256: "out".into(),
        ov_version: OPENVINO_VERSION.into(),
        device: "npu".into(),
    };
    // Accelerated embedder identical to CPU: parity passes, NPU is chosen.
    let (_emb, choice) =
        production_embedder_with(dir.path(), EmbedDevicePref::Auto, &probe, cpu, |_lib| {
            Ok((
                Arc::new(ConstEmbedder {
                    recipe: NPU_RECIPE.into(),
                    vec: vec![1.0, 0.0, 0.0, 0.0],
                    calls: Arc::new(AtomicUsize::new(0)),
                }) as Arc<dyn Embedder>,
                key.clone(),
            ))
        });
    assert_eq!(choice.device, "npu", "{choice:?}");
    let _ = EmbedderChoice::default();
    // Divergent accelerated embedder: parity fails, CPU is kept with notice.
    let dir2 = tempfile::tempdir().unwrap();
    let (_emb2, choice2) =
        production_embedder_with(dir2.path(), EmbedDevicePref::Auto, &probe, cpu, |_lib| {
            Ok((
                Arc::new(ConstEmbedder {
                    recipe: NPU_RECIPE.into(),
                    vec: vec![0.0, 1.0, 0.0, 0.0],
                    calls: Arc::new(AtomicUsize::new(0)),
                }) as Arc<dyn Embedder>,
                ParityKey {
                    input_sha256: "in2".into(),
                    output_sha256: "out2".into(),
                    ov_version: OPENVINO_VERSION.into(),
                    device: "npu".into(),
                },
            ))
        });
    assert_eq!(choice2.device, "cpu", "{choice2:?}");
    assert!(choice2.notice.is_some(), "{choice2:?}");
}

mod udb14_npu {
    mod cpu_parity;
    mod round4;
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
