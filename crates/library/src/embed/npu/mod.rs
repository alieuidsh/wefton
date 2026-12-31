pub mod onnx_proto;
pub mod rewrite;

use super::{DEFAULT_RECIPE, EmbedKind, Embedder, l2_normalize, model_unavailable_error};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_foundation::core_error::WeftonError;

pub const NPU_RECIPE: &str = "eg2-text-q8|daa72c51|npu-rope4|prompt-v1|trunc1024|l2|int8";
pub const NPU_BUCKETS: [usize; 4] = [128, 256, 512, 1024];
pub const OPENVINO_VERSION: &str = "2026.4.1";
/// Test builds only: a release build never takes a native library
/// from the environment.
#[cfg(feature = "test-runtime")]
pub const OPENVINO_LIB_ENV: &str = "WEFTON_OPENVINO_LIB";
pub const OPENVINO_LIB_LINUX: &str = "libopenvino_c.so";
pub const OPENVINO_LIB_WINDOWS: &str = "openvino_c.dll";
pub const OV_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const PARITY_COSINE_MIN: f32 = 0.99;

pub const PARITY_TEXTS: [&str; 8] = [
    "short rust parser",
    "繁體中文短查詢測試",
    "hybrid search combines sqlite fts5 bm25 keyword scoring with int8 quantized embedding vectors for local knowledge libraries across project and global scopes",
    "統一資料庫透過混合檢索結合全文關鍵字分數與向量餘弦相似度提供低延遲可驗證的原文片段與行號引用",
    "bucket 512 verification passage repeating technical specification tokens for deterministic embedding parity evaluation across cpu and npu execution backends with padding masks and l2 normalization checks",
    "針對五百一十二字元區間的嵌入一致性閘門測試文本用來確認重新改寫後的旋轉位置編碼與均方根正規化圖在神經處理器與中央處理器之間維持高度餘弦相似度",
    "bucket 1024 extended technical design memo describing incremental content hashing sqlite wal concurrent readers tantivy inverted index switching threshold pdf tier two cross vendor verification and deterministic wiki lint checks over local documentation repositories",
    "針對一千零二十四字元長文本區間的端到端嵌入一致性驗證段落涵蓋本地知識庫增量索引離線權重驗證隔離區清理與跨語言檢索排序規則確保長輸入截斷與右側補零遮罩行為在各裝置完全一致",
];

pub fn is_compatible_recipe(stored: &str, target: &str) -> bool {
    if stored == target {
        return true;
    }
    matches!(
        (stored, target),
        (DEFAULT_RECIPE, NPU_RECIPE) | (NPU_RECIPE, DEFAULT_RECIPE)
    )
}

pub fn select_bucket(seq_len: usize) -> usize {
    for &b in &NPU_BUCKETS {
        if seq_len <= b {
            return b;
        }
    }
    NPU_BUCKETS[NPU_BUCKETS.len() - 1]
}

pub fn pad_to_bucket(ids: &[i64], mask: &[i64]) -> (usize, Vec<i64>, Vec<i64>) {
    let n = ids.len().min(NPU_BUCKETS[NPU_BUCKETS.len() - 1]);
    let bucket = select_bucket(n);
    let mut padded_ids = vec![0i64; bucket];
    let mut padded_mask = vec![0i64; bucket];
    for i in 0..n {
        padded_ids[i] = ids[i];
        padded_mask[i] = mask.get(i).copied().unwrap_or(1);
    }
    (bucket, padded_ids, padded_mask)
}

pub fn platform_openvino_lib_name() -> &'static str {
    if cfg!(windows) {
        OPENVINO_LIB_WINDOWS
    } else {
        OPENVINO_LIB_LINUX
    }
}

pub fn detect_openvino_lib(data_dir: &Path) -> Option<PathBuf> {
    // Test builds only: the override below names no variable in a
    // release build.
    #[cfg(feature = "test-runtime")]
    if let Some(env_val) = std::env::var_os(OPENVINO_LIB_ENV) {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some(p);
        }
    }
    let lib_name = platform_openvino_lib_name();
    let base = data_dir
        .join("runtimes")
        .join("openvino")
        .join(OPENVINO_VERSION);
    let candidates = [
        base.join(lib_name),
        base.join("runtime/lib/intel64").join(lib_name),
        base.join("lib").join(lib_name),
    ]
    .into_iter();
    #[cfg(target_os = "linux")]
    let candidates = candidates.chain(
        [
            "/usr/lib/x86_64-linux-gnu/libopenvino_c.so",
            "/usr/lib/libopenvino_c.so",
            "/usr/local/lib/libopenvino_c.so",
        ]
        .into_iter()
        .map(PathBuf::from),
    );
    let mut paths = candidates;
    paths.find(|candidate| candidate.is_file())
}

pub fn has_linux_accel_device() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/dev/accel") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("accel")
                && std::fs::File::open(entry.path()).is_ok()
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub fn prune_ov_cache(cache_dir: &Path, max_bytes: u64) -> std::io::Result<usize> {
    if !cache_dir.is_dir() {
        return Ok(0);
    }
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in std::fs::read_dir(cache_dir)?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }
    if total <= max_bytes {
        return Ok(0);
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut removed = 0usize;
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    Ok(removed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmbedDevicePref {
    #[default]
    Auto,
    Cpu,
    Npu,
    Gpu,
}

impl EmbedDevicePref {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cpu" => Self::Cpu,
            "npu" => Self::Npu,
            "gpu" => Self::Gpu,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmbedderChoice {
    pub device: String,
    pub notice: Option<String>,
}

pub trait DeviceProbe: Send + Sync {
    fn has_npu(&self) -> bool;
    fn has_gpu(&self) -> bool;
    fn openvino_available(&self, data_dir: &Path) -> Result<PathBuf, String>;
}

pub struct OsDeviceProbe;

/// Build an OpenVINO core without letting a missing native runtime unwind
/// into the caller: both `Err` and a panic become `None` (fail closed to CPU).
fn openvino_core() -> Option<openvino::Core> {
    let attempt = std::panic::catch_unwind(openvino::Core::new);
    match attempt {
        Ok(Ok(core)) => Some(core),
        _ => None,
    }
}

impl DeviceProbe for OsDeviceProbe {
    fn has_npu(&self) -> bool {
        #[cfg(target_os = "linux")]
        if !has_linux_accel_device() {
            return false;
        }
        let Some(core) = openvino_core() else {
            return false;
        };
        core.available_devices()
            .map(|devs| devs.iter().any(|d| d.as_ref().starts_with("NPU")))
            .unwrap_or(false)
    }

    fn has_gpu(&self) -> bool {
        let Some(core) = openvino_core() else {
            return false;
        };
        core.available_devices()
            .map(|devs| devs.iter().any(|d| d.as_ref().starts_with("GPU")))
            .unwrap_or(false)
    }

    fn openvino_available(&self, data_dir: &Path) -> Result<PathBuf, String> {
        detect_openvino_lib(data_dir).ok_or_else(|| {
            format!(
                "OpenVINO native runtime ({}) not found in {}/runtimes/openvino/{}/; native binary is not bundled / 找不到 OpenVINO 原生執行庫（{}）",
                platform_openvino_lib_name(),
                data_dir.display(),
                OPENVINO_VERSION,
                platform_openvino_lib_name()
            )
        })
    }
}

pub trait NpuSingleTextRunner: Send + Sync {
    fn embed_one(
        &self,
        text: &str,
        kind: EmbedKind,
        bucket: usize,
    ) -> Result<Vec<f32>, WeftonError>;
}

pub struct NpuEmbedder {
    runner: Box<dyn NpuSingleTextRunner>,
    cpu_fallback: Arc<dyn Embedder>,
    notices: Mutex<Vec<String>>,
    cache_dir: PathBuf,
}

impl NpuEmbedder {
    pub fn new(
        runner: Box<dyn NpuSingleTextRunner>,
        cpu_fallback: Arc<dyn Embedder>,
        data_dir: &Path,
    ) -> Self {
        let cache_dir = data_dir.join("cache").join("openvino");
        let _ = prune_ov_cache(&cache_dir, OV_CACHE_MAX_BYTES);
        Self {
            runner,
            cpu_fallback,
            notices: Mutex::new(Vec::new()),
            cache_dir,
        }
    }

    pub fn notices(&self) -> Vec<String> {
        self.notices.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn record_notice_once(&self, msg: String) {
        if let Ok(mut guard) = self.notices.lock()
            && !guard.contains(&msg)
        {
            guard.push(msg);
        }
    }
}

impl Embedder for NpuEmbedder {
    fn recipe(&self) -> &str {
        NPU_RECIPE
    }

    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        let mut out = Vec::with_capacity(texts.len());
        for &text in texts {
            // Character count is the conservative token estimate: CJK text
            // has no whitespace (one char is roughly one token), and for
            // alphabetic text it only over-estimates, which pads to a larger
            // but still correct bucket instead of truncating.
            let approx_tokens = text.chars().count().max(1);
            let bucket = select_bucket(approx_tokens);
            let npu_res = self.runner.embed_one(text, kind, bucket);
            let valid = match npu_res {
                Ok(mut v) if !v.is_empty() => {
                    if l2_normalize(&mut v) {
                        Some(v)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(v) = valid {
                out.push(v);
            } else {
                self.record_notice_once(
                    "NPU output was non-finite or zero-norm; fell back to CPU for affected text / NPU 輸出為非有限值或零向量，該筆改由 CPU 計算"
                        .to_owned(),
                );
                let mut cpu_vecs = self.cpu_fallback.embed(&[text], kind)?;
                let mut v = cpu_vecs
                    .pop()
                    .ok_or_else(|| model_unavailable_error("CPU fallback returned no vector"))?;
                let _ = l2_normalize(&mut v);
                out.push(v);
            }
        }
        Ok(out)
    }
}

pub fn cosine_f32(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for i in 0..a.len() {
        let x = f64::from(a[i]);
        let y = f64::from(b[i]);
        if !x.is_finite() || !y.is_finite() {
            return 0.0;
        }
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = (na * nb).sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        0.0
    } else {
        (dot / denom) as f32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParityKey {
    pub input_sha256: String,
    pub output_sha256: String,
    pub ov_version: String,
    pub device: String,
}

impl ParityKey {
    pub fn as_cache_key(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.input_sha256, self.output_sha256, self.ov_version, self.device
        )
    }
}

pub fn run_parity_gate(
    manifest_path: &Path,
    key: &ParityKey,
    npu: &dyn Embedder,
    cpu: &dyn Embedder,
) -> Result<Vec<f32>, String> {
    let cache_key = key.as_cache_key();
    let mut manifest: Value = manifest_path
        .is_file()
        .then(|| std::fs::read_to_string(manifest_path).ok())
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    if let Some(prev) = manifest
        .pointer(&format!("/parity/{}", cache_key.replace('/', "~1")))
        .or_else(|| {
            manifest
                .get("parity")
                .and_then(Value::as_object)
                .and_then(|m| m.get(&cache_key))
        })
    {
        if prev.get("passed").and_then(Value::as_bool) == Some(true) {
            let cosines = prev
                .get("cosines")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_f64)
                        .map(|v| v as f32)
                        .collect()
                })
                .unwrap_or_default();
            return Ok(cosines);
        }
        let reason = prev
            .get("notice")
            .and_then(Value::as_str)
            .unwrap_or("cached NPU parity gate failure; staying on CPU / NPU 一致性檢查先前未通過，維持使用 CPU");
        return Err(reason.to_owned());
    }

    let npu_vecs = npu
        .embed(&PARITY_TEXTS, EmbedKind::Document)
        .map_err(|e| format!("NPU parity embed failed: {}", e.message))?;
    let cpu_vecs = cpu
        .embed(&PARITY_TEXTS, EmbedKind::Document)
        .map_err(|e| format!("CPU parity embed failed: {}", e.message))?;

    if npu_vecs.len() != PARITY_TEXTS.len() || cpu_vecs.len() != PARITY_TEXTS.len() {
        return Err("parity vector count mismatch / 一致性向量數量不符".to_owned());
    }

    let mut cosines = Vec::with_capacity(PARITY_TEXTS.len());
    let mut min_cos = 1.0f32;
    for (nv, cv) in npu_vecs.iter().zip(cpu_vecs.iter()) {
        let c = cosine_f32(nv, cv);
        if c < min_cos {
            min_cos = c;
        }
        cosines.push(c);
    }

    let passed = min_cos >= PARITY_COSINE_MIN;
    let notice = if passed {
        None
    } else {
        Some(format!(
            "NPU parity gate failed (min cosine {min_cos:.4} < {PARITY_COSINE_MIN}); falling back to CPU / NPU 一致性檢查未通過（最低餘弦相似度 {min_cos:.4} < {PARITY_COSINE_MIN}），改用 CPU"
        ))
    };

    if let Some(parent) = manifest_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let entry = json!({
        "passed": passed,
        "min_cosine": min_cos,
        "cosines": cosines,
        "notice": notice,
    });
    if let Some(obj) = manifest.as_object_mut() {
        let parity_map = obj
            .entry("parity")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(pm) = parity_map.as_object_mut() {
            pm.insert(cache_key, entry);
        }
    }
    let _ = std::fs::write(
        manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap_or_else(|_| "{}".to_owned()),
    );

    if passed {
        Ok(cosines)
    } else {
        Err(notice.unwrap_or_default())
    }
}

pub fn select_embedder<F, G>(
    data_dir: &Path,
    pref: EmbedDevicePref,
    probe: &dyn DeviceProbe,
    make_cpu: F,
    make_npu: G,
) -> (Box<dyn Embedder>, EmbedderChoice)
where
    F: Fn() -> Box<dyn Embedder>,
    G: Fn(&Path) -> Result<Box<dyn Embedder>, String>,
{
    match pref {
        EmbedDevicePref::Cpu => (
            make_cpu(),
            EmbedderChoice {
                device: "cpu".to_owned(),
                notice: None,
            },
        ),
        EmbedDevicePref::Gpu => {
            if probe.has_gpu() {
                match probe.openvino_available(data_dir) {
                    Ok(lib) => match make_npu(&lib) {
                        Ok(emb) => (
                            emb,
                            EmbedderChoice {
                                device: "gpu".to_owned(),
                                notice: None,
                            },
                        ),
                        Err(reason) => (
                            make_cpu(),
                            EmbedderChoice {
                                device: "cpu".to_owned(),
                                notice: Some(reason),
                            },
                        ),
                    },
                    Err(reason) => (
                        make_cpu(),
                        EmbedderChoice {
                            device: "cpu".to_owned(),
                            notice: Some(reason),
                        },
                    ),
                }
            } else {
                (
                    make_cpu(),
                    EmbedderChoice {
                        device: "cpu".to_owned(),
                        notice: Some(
                            "requested GPU device not found; falling back to CPU / 找不到指定的 GPU 裝置，改用 CPU"
                                .to_owned(),
                        ),
                    },
                )
            }
        }
        EmbedDevicePref::Auto | EmbedDevicePref::Npu => {
            if !probe.has_npu() {
                let notice = if pref == EmbedDevicePref::Npu {
                    Some(
                        "requested NPU device not found; falling back to CPU / 找不到指定的 NPU 裝置，改用 CPU"
                            .to_owned(),
                    )
                } else {
                    None
                };
                return (
                    make_cpu(),
                    EmbedderChoice {
                        device: "cpu".to_owned(),
                        notice,
                    },
                );
            }
            match probe.openvino_available(data_dir) {
                Ok(lib) => match make_npu(&lib) {
                    Ok(emb) => (
                        emb,
                        EmbedderChoice {
                            device: "npu".to_owned(),
                            notice: None,
                        },
                    ),
                    Err(reason) => (
                        make_cpu(),
                        EmbedderChoice {
                            device: "cpu".to_owned(),
                            notice: Some(reason),
                        },
                    ),
                },
                Err(reason) => (
                    make_cpu(),
                    EmbedderChoice {
                        device: "cpu".to_owned(),
                        notice: Some(reason),
                    },
                ),
            }
        }
    }
}
