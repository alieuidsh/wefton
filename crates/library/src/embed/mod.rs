pub mod artifacts;
pub mod npu;
pub mod ort_embedder;
pub mod store;

pub use artifacts::model_dir;
pub use npu::{
    DeviceProbe, EmbedDevicePref, EmbedderChoice, NPU_BUCKETS, NPU_RECIPE, NpuEmbedder,
    NpuSingleTextRunner, OPENVINO_VERSION, OsDeviceProbe, PARITY_COSINE_MIN, PARITY_TEXTS,
    ParityKey, cosine_f32, detect_openvino_lib, has_linux_accel_device, is_compatible_recipe,
    pad_to_bucket, prune_ov_cache, run_parity_gate, select_bucket, select_embedder,
};
pub use ort_embedder::{
    DEFAULT_INTER_THREADS, DEFAULT_INTRA_THREADS, MAX_SEQ_LEN, OrtEmbedder, configure_tokenizer,
    detect_model_files, detect_onnxruntime_lib, init_ort_dynamic, platform_ort_lib_name,
    tokenize_batch_for_ort,
};
pub(crate) use store::library_vector_summary;
pub use store::{
    EmbedStats, MEANING_TRIAL_BUDGET_SECS, MeaningTrial, PAUSE_BELOW_AVAILABLE_MB, VectorIndex,
    VectorIndexCache, apply_slow_trial, available_memory_mb, cached_default_ort_present,
    clear_available_memory_for_test, clear_default_embedder_for_test, cosine_i8_f32,
    dequantize_int8, device_pref, embed_missing, embed_missing_pausable, ensure_schema,
    l2_normalize, memory_pause, production_embedder, production_embedder_present,
    production_embedder_with, quantize_int8, run_meaning_trial, set_available_memory_for_test,
    set_default_embedder_for_test, vector_summary,
};

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const SCHEMA_PART: &str = "embed:1";
pub const DEFAULT_RECIPE: &str = "eg2-text-q8|daa72c51|cpu|prompt-v1|trunc1024|l2|int8";
pub const MODEL_DIR_NAME: &str = crate::parts::MODEL.dir;
pub const MODEL_REV: &str = crate::parts::MODEL.revision;
pub const EMBED_BATCH_SIZE: usize = 8;
pub const EMBED_DIM: usize = crate::parts::MODEL.dimension;

pub const REASON_MODEL_INTEGRITY: &str = "model_integrity";
pub const REASON_MODEL_UNAVAILABLE: &str = "model_unavailable";

/// How to get search by meaning, shared by both notices below.
fn switch_on_en() -> String {
    if crate::parts::text_parts_megabytes() == 0 {
        return "Search by meaning is not available on this system in this release. `wefton doctor` says what is missing.".into();
    }
    format!(
        "To search by meaning: `wefton settings set search.meaning on --actor human:<name>`, then `wefton library index <id>` (the first run downloads about {} MB). `wefton doctor` says what is missing.",
        crate::parts::text_parts_megabytes()
    )
}

fn switch_on_zh_tw() -> String {
    if crate::parts::text_parts_megabytes() == 0 {
        return "此版本在此系統不提供語意搜尋。`wefton doctor` 會說明缺什麼。".into();
    }
    format!(
        "要用語意搜尋：執行 `wefton settings set search.meaning on --actor human:<name>`，再執行 `wefton library index <id>`（第一次會下載約 {} MB）。`wefton doctor` 會說明缺什麼。",
        crate::parts::text_parts_megabytes()
    )
}

/// One-line English notice (no newline) shown when ranking used no vector
/// scores.
pub fn keyword_only_notice_en() -> String {
    format!(
        "Search is keyword-only because vector search has no scores (search by meaning is off, its parts are not here, or nothing is indexed with them yet), so a query written in a different language than a note cannot match it by meaning. {}",
        switch_on_en()
    )
}

/// Traditional Chinese counterpart of [`keyword_only_notice_en`].
pub fn keyword_only_notice_zh_tw() -> String {
    format!(
        "搜尋僅使用關鍵字，因為向量搜尋沒有分數（語意搜尋沒有開啟、元件還不在，或尚未建立向量），因此以不同語言撰寫的查詢無法依語意命中筆記。{}",
        switch_on_zh_tw()
    )
}

/// Bilingual one line: English, then Traditional Chinese.
pub fn keyword_only_notice() -> String {
    format!(
        "{} / {}",
        keyword_only_notice_en(),
        keyword_only_notice_zh_tw()
    )
}

/// Bilingual one line for a mixed search: only the named libraries
/// were searched keyword-only, the others used vector scores.
pub fn mixed_keyword_only_notice(libraries: &[&str]) -> String {
    let names = libraries.join(", ");
    let en = format!(
        "Some libraries were searched keyword-only because they have no usable vector scores: {names}. The other searched libraries used vector scores. A query written in a different language than a note in a keyword-only library cannot match it by meaning. {}",
        switch_on_en()
    );
    let zh = format!(
        "部分資料庫僅使用關鍵字搜尋，因為它們沒有可用的向量分數：{names}。其他被搜尋的資料庫使用了向量分數。以與關鍵字資料庫中筆記不同的語言撰寫的查詢，無法依語意命中該筆記。{}",
        switch_on_zh_tw()
    );
    format!("{en} / {zh}")
}

/// Short bilingual line for an explicitly requested keyword-mode ranking.
pub fn keyword_mode_notice() -> String {
    "Ranking is keyword-only because keyword mode was requested. / 排序僅使用關鍵字，因為已指定關鍵字模式。".to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbedKind {
    Document,
    Query,
}

pub fn format_prompt(text: &str, kind: EmbedKind) -> String {
    match kind {
        EmbedKind::Document => format!("title: none | text: {text}"),
        EmbedKind::Query => format!("task: search result | query: {text}"),
    }
}

/// Keep interpolated names distinct from the language separator used
/// both here and by doctor. Escape the space before each ambiguous slash,
/// including adjacent separators that share a space.
pub(crate) fn integrity_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.contains(" / ") {
        name.replace(" /", r"\x20/").into()
    } else {
        name.into()
    }
}

pub fn model_integrity_error(detail: impl Into<String>) -> WeftonError {
    let detail = detail.into();
    let (en, zh) = detail.split_once(" / ").unwrap_or((&detail, &detail));
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!(
            "embedding model integrity check failed ({en}) / 嵌入模型完整性驗證失敗（{zh}）"
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String(REASON_MODEL_INTEGRITY.to_owned()),
            ),
            (
                "kind".to_owned(),
                JsonValue::String("ModelIntegrity".to_owned()),
            ),
        ]),
    }
}

pub fn model_unavailable_error(detail: impl Into<String>) -> WeftonError {
    let detail = detail.into();
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("embedding model unavailable ({detail}) / 嵌入模型不可用（{detail}）"),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String(REASON_MODEL_UNAVAILABLE.to_owned()),
            ),
            (
                "kind".to_owned(),
                JsonValue::String("ModelUnavailable".to_owned()),
            ),
        ]),
    }
}

pub fn is_model_integrity(err: &WeftonError) -> bool {
    matches!(
        err.details.get("reason"),
        Some(JsonValue::String(r)) if r == REASON_MODEL_INTEGRITY
    )
}

pub fn is_model_unavailable(err: &WeftonError) -> bool {
    matches!(
        err.details.get("reason"),
        Some(JsonValue::String(r)) if r == REASON_MODEL_UNAVAILABLE
    )
}

pub trait Embedder: Send + Sync {
    fn recipe(&self) -> &str {
        DEFAULT_RECIPE
    }

    /// Stop a timed-out trial from outside the inference thread.
    /// The timed-out session is discarded and never reused.
    fn cancel_trial(&self) {}

    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError>;
}

pub struct UnavailableEmbedder {
    detail: String,
}

impl UnavailableEmbedder {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl Embedder for UnavailableEmbedder {
    fn embed(&self, _texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Err(model_unavailable_error(&self.detail))
    }
}
