use super::artifacts::model_dir;
use super::{
    DEFAULT_RECIPE, EMBED_DIM, EmbedKind, Embedder, format_prompt, l2_normalize,
    model_integrity_error, model_unavailable_error,
};
use ndarray::Array2;
use ort::environment::Environment;
use ort::session::{Session, SessionInputValue, SessionInputs};
use ort::value::Tensor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokenizers::{Tokenizer, TruncationDirection, TruncationParams, TruncationStrategy};
use wefton_foundation::core_error::WeftonError;

pub const DEFAULT_INTRA_THREADS: usize = 2;
pub const DEFAULT_INTER_THREADS: usize = 1;
pub const MAX_SEQ_LEN: usize = 1024;
/// Width of one media soft token, as the encoders give it.
const MEDIA_WIDTH: usize = 512;
pub const ORT_LIB_NAME_LINUX: &str = "libonnxruntime.so";
pub const ORT_LIB_NAME_WINDOWS: &str = "onnxruntime.dll";

static ORT_INIT: OnceLock<Result<Environment, String>> = OnceLock::new();

pub fn platform_ort_lib_name() -> &'static str {
    if cfg!(windows) {
        ORT_LIB_NAME_WINDOWS
    } else {
        ORT_LIB_NAME_LINUX
    }
}

/// The installed runtime, when it is there. No other file is looked for and no
/// variable of the computer names one: what is loaded here sees all we hold.
pub fn detect_onnxruntime_lib(data_dir: &Path) -> Option<PathBuf> {
    let part = crate::parts::catalog::find(crate::parts::ONNXRUNTIME)?;
    part.files
        .iter()
        .map(|file| data_dir.join(&file.dest).join(platform_ort_lib_name()))
        .find(|path| path.is_file())
}

pub fn detect_model_files(data_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let base = model_dir(data_dir);
    let tok = base.join("tokenizer.json");
    let model = base.join("onnx/model_quantized.onnx");
    (tok.is_file() && model.is_file()).then_some((model, tok))
}

/// Loads the installed runtime, once for the process. A library that is no
/// longer the checked file when it has been loaded is never used.
pub(crate) fn init_installed_runtime(data_dir: &Path) -> Result<&'static Environment, WeftonError> {
    let name = platform_ort_lib_name();
    let (path, file) = crate::parts::installed(data_dir, crate::parts::ONNXRUNTIME, name)?;
    let seen = crate::parts::file_identity(&file).ok();
    drop(file);
    let loaded = init_ort_dynamic(&path);
    if loaded.is_ok() {
        static CHANGED: OnceLock<bool> = OnceLock::new();
        if *CHANGED.get_or_init(|| {
            !seen
                .as_deref()
                .is_some_and(|seen| crate::parts::still_same(&path, seen))
        }) {
            let p = path.to_string_lossy();
            let p = super::integrity_name(&p);
            return Err(model_integrity_error(format!(
                "{p} changed while it was loaded; run the command again / {p} 在載入時被改動；請再執行一次指令"
            )));
        }
    }
    loaded
}

pub fn init_ort_dynamic(lib_path: &Path) -> Result<&'static Environment, WeftonError> {
    if !lib_path.is_file() {
        return Err(model_unavailable_error(format!(
            "ONNX Runtime shared library not found at {}; native runtime binary is not bundled",
            lib_path.display()
        )));
    }
    let res = ORT_INIT.get_or_init(|| {
        let builder = ort::init_from(lib_path).map_err(|e| {
            format!(
                "failed to load ONNX Runtime from {}: {e}",
                lib_path.display()
            )
        })?;
        builder.build().map_err(|e| {
            format!(
                "failed to build ONNX Runtime environment from {}: {e}",
                lib_path.display()
            )
        })
    });
    match res {
        Ok(env) => Ok(env),
        Err(msg) => Err(model_unavailable_error(msg.clone())),
    }
}

pub fn configure_tokenizer(tokenizer: &mut Tokenizer) -> Result<(), WeftonError> {
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length: MAX_SEQ_LEN,
            strategy: TruncationStrategy::LongestFirst,
            stride: 0,
            direction: TruncationDirection::Right,
        }))
        .map_err(|e| model_unavailable_error(format!("tokenizer truncation config failed: {e}")))?;
    tokenizer.with_padding(None);
    Ok(())
}

pub fn tokenize_batch_for_ort(
    tokenizer: &Tokenizer,
    texts: &[&str],
    kind: EmbedKind,
) -> Result<(Array2<i64>, Array2<i64>), WeftonError> {
    if texts.is_empty() {
        return Ok((Array2::zeros((0, 0)), Array2::zeros((0, 0))));
    }
    let prompts: Vec<String> = texts.iter().map(|t| format_prompt(t, kind)).collect();
    let encodings = tokenizer
        .encode_batch(prompts, true)
        .map_err(|e| model_unavailable_error(format!("tokenizer encode failed: {e}")))?;
    let batch = encodings.len();
    let max_len = encodings
        .iter()
        .map(|enc| enc.get_ids().len().min(MAX_SEQ_LEN))
        .max()
        .unwrap_or(1)
        .max(1);
    let mut input_ids = Array2::<i64>::zeros((batch, max_len));
    let mut attention_mask = Array2::<i64>::zeros((batch, max_len));
    for (row, enc) in encodings.iter().enumerate() {
        let ids = enc.get_ids();
        let mask = enc.get_attention_mask();
        let n = ids.len().min(MAX_SEQ_LEN);
        for col in 0..n {
            input_ids[[row, col]] = i64::from(ids[col]);
            attention_mask[[row, col]] = i64::from(mask.get(col).copied().unwrap_or(1));
        }
    }
    Ok((input_ids, attention_mask))
}

pub struct OrtEmbedder {
    session: Mutex<Session>,
    options: ort::session::RunOptions,
    tokenizer: Tokenizer,
    recipe: String,
}

impl OrtEmbedder {
    fn from_files(
        env: &Environment,
        model_path: &Path,
        tokenizer_path: &Path,
        intra_threads: usize,
    ) -> Result<Self, WeftonError> {
        if !model_path.is_file() {
            return Err(model_unavailable_error(format!(
                "ONNX model file not found at {}",
                model_path.display()
            )));
        }
        if !tokenizer_path.is_file() {
            return Err(model_unavailable_error(format!(
                "tokenizer file not found at {}",
                tokenizer_path.display()
            )));
        }
        let mut tokenizer = Tokenizer::from_file(tokenizer_path)
            .map_err(|e| model_unavailable_error(format!("cannot load tokenizer.json: {e}")))?;
        configure_tokenizer(&mut tokenizer)?;
        let session = Session::builder(env)
            .map_err(|e| model_unavailable_error(format!("ORT session builder failed: {e}")))?
            .with_intra_threads(intra_threads.max(1))
            .map_err(|e| model_unavailable_error(format!("ORT intra_threads config failed: {e}")))?
            .with_inter_threads(DEFAULT_INTER_THREADS)
            .map_err(|e| model_unavailable_error(format!("ORT inter_threads config failed: {e}")))?
            .commit_from_file(model_path)
            .map_err(|e| model_unavailable_error(format!("ORT model load failed: {e}")))?;
        Ok(Self {
            session: Mutex::new(session),
            options: ort::session::RunOptions::new()
                .map_err(|e| model_unavailable_error(format!("ORT run options: {e}")))?,

            tokenizer,
            recipe: DEFAULT_RECIPE.to_owned(),
        })
    }

    pub fn load_default(data_dir: &Path, intra_threads: usize) -> Result<Self, WeftonError> {
        detect_onnxruntime_lib(data_dir).ok_or_else(|| {
            model_unavailable_error(format!(
                "ONNX Runtime native library ({}) not found in {}/runtimes/onnxruntime/; native runtime binary is not bundled",
                platform_ort_lib_name(),
                data_dir.display()
            ))
        })?;
        let (model_path, tokenizer_path) = detect_model_files(data_dir).ok_or_else(|| {
            model_unavailable_error(format!(
                "EmbeddingGemma 2 model files not found in {}; model weights are not bundled",
                model_dir(data_dir).display()
            ))
        })?;
        crate::parts::load_unchanged(data_dir, crate::parts::TEXT_MODEL, || {
            let env = init_installed_runtime(data_dir)?;
            Self::from_files(env, &model_path, &tokenizer_path, intra_threads)
        })
    }

    pub fn with_recipe(mut self, recipe: impl Into<String>) -> Self {
        self.recipe = recipe.into();
        self
    }

    pub fn embed_with_extra_features(
        &self,
        input_ids: Array2<i64>,
        attention_mask: Array2<i64>,
        image_features: Option<Array2<f32>>,
        audio_features: Option<Array2<f32>>,
    ) -> Result<Vec<Vec<f32>>, WeftonError> {
        let batch = input_ids.nrows();
        let seq = input_ids.ncols();
        if batch == 0 {
            return Ok(Vec::new());
        }
        let mut guard = self
            .session
            .lock()
            .map_err(|_| model_unavailable_error("ORT session mutex poisoned"))?;
        let input_names: Vec<String> = guard.inputs().iter().map(|o| o.name().to_owned()).collect();
        let mut pairs: Vec<(String, SessionInputValue<'_>)> = Vec::with_capacity(input_names.len());
        for name in &input_names {
            match name.as_str() {
                "input_ids" => {
                    let t = Tensor::from_array(input_ids.clone())
                        .map_err(|e| model_unavailable_error(format!("input_ids tensor: {e}")))?;
                    pairs.push((name.clone(), t.into()));
                }
                "attention_mask" => {
                    let t = Tensor::from_array(attention_mask.clone()).map_err(|e| {
                        model_unavailable_error(format!("attention_mask tensor: {e}"))
                    })?;
                    pairs.push((name.clone(), t.into()));
                }
                "token_type_ids" => {
                    let zeros = Array2::<i64>::zeros((batch, seq));
                    let t = Tensor::from_array(zeros).map_err(|e| {
                        model_unavailable_error(format!("token_type_ids tensor: {e}"))
                    })?;
                    pairs.push((name.clone(), t.into()));
                }
                // The model takes the soft tokens of every media kind on each
                // run; a kind that is not there has no rows.
                "image_features" | "video_features" | "audio_features" => {
                    let given = match name.as_str() {
                        "image_features" => image_features.clone(),
                        "audio_features" => audio_features.clone(),
                        _ => None,
                    };
                    let arr = given.unwrap_or_else(|| Array2::<f32>::zeros((0, MEDIA_WIDTH)));
                    let t = Tensor::from_array(arr)
                        .map_err(|e| model_unavailable_error(format!("{name} tensor: {e}")))?;
                    pairs.push((name.clone(), t.into()));
                }
                name => {
                    // Fail closed with a named bilingual error instead of
                    // feeding a guessed zero-shape tensor that would either
                    // crash inside the session or silently corrupt scores.
                    return Err(model_unavailable_error(format!(
                        "ONNX model has unsupported input '{name}' (expected input_ids, attention_mask, token_type_ids, image_features, video_features, or audio_features); refusing to guess its type or shape / ONNX 模型含有不支援的輸入「{name}」；拒絕猜測其型別或形狀"
                    )));
                }
            }
        }
        let outputs = guard
            .run_with_options(SessionInputs::from(pairs), &self.options)
            .map_err(|e| model_unavailable_error(format!("ORT inference failed: {e}")))?;
        let out_val = if let Some(v) = outputs.get("sentence_embedding") {
            v
        } else if outputs.len() > 0 {
            &outputs[0]
        } else {
            return Err(model_unavailable_error(
                "ORT session returned no output tensor",
            ));
        };
        let array = out_val
            .try_extract_array::<f32>()
            .map_err(|e| model_unavailable_error(format!("ORT output extract failed: {e}")))?;
        let shape = array.shape();
        // Require exactly [batch, dim]: a 3-D (or higher) output must be a
        // bilingual refusal, never an indexing panic.
        if shape.len() != 2 || shape[0] != batch || shape[1] != EMBED_DIM {
            return Err(model_unavailable_error(format!(
                "unexpected ORT embedding output shape {shape:?} (expected [batch={batch}, {EMBED_DIM}]); refusing to guess the layout / ORT 輸出形狀非預期的二維批次向量，拒絕猜測其排佈"
            )));
        }
        let dim = EMBED_DIM;
        let mut results = Vec::with_capacity(batch);
        for row in 0..batch {
            let mut vec = Vec::with_capacity(dim);
            for col in 0..dim {
                vec.push(array[[row, col]]);
            }
            let _ = l2_normalize(&mut vec);
            results.push(vec);
        }
        Ok(results)
    }
}

impl Embedder for OrtEmbedder {
    fn cancel_trial(&self) {
        // This must not take the session mutex held by run_with_options.
        let _ = self.options.terminate();
    }

    fn recipe(&self) -> &str {
        &self.recipe
    }

    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let (input_ids, attention_mask) = tokenize_batch_for_ort(&self.tokenizer, texts, kind)?;
        self.embed_with_extra_features(input_ids, attention_mask, None, None)
    }
}
