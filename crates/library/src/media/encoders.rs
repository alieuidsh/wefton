use super::{
    AUDIO_TARGET_HZ, PreprocessedAudio, PreprocessedImage, media_error_bilingual,
    preprocess_image_bytes, preprocess_wav_bytes, read_frame, write_frame,
};
use crate::embed::ort_embedder::init_installed_runtime;
use crate::embed::{
    DEFAULT_INTER_THREADS, DEFAULT_INTRA_THREADS, OrtEmbedder, detect_model_files,
    is_model_integrity, is_model_unavailable, l2_normalize, model_dir, model_unavailable_error,
};

fn media_error_code(e: &WeftonError) -> String {
    if is_model_integrity(e) {
        "model-integrity".to_owned()
    } else if is_model_unavailable(e) {
        "model-unavailable".to_owned()
    } else {
        e.message.clone()
    }
}
use ndarray::{Array2, Array3};
use ort::session::{Session, SessionInputValue, SessionInputs};
use ort::value::Tensor;
use serde_json::{Value, json};
use std::f32::consts::PI;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use wefton_foundation::core_error::WeftonError;

pub const MEL_BINS: usize = 128;
pub const MEL_FRAME_LEN: usize = 320;
pub const MEL_HOP_LEN: usize = 160;
pub const MEL_FFT_SIZE: usize = 512;
pub const MEL_MIN_HZ: f32 = 0.0;
pub const MEL_MAX_HZ: f32 = 8000.0;
pub const MEL_FLOOR: f32 = 0.001;
pub const IMAGE_PLACEHOLDER_TOKEN_ID: i64 = 258_880;
pub const AUDIO_PLACEHOLDER_TOKEN_ID: i64 = 258_881;
pub const BOS_TOKEN_ID: i64 = 2;
pub const EOS_TOKEN_ID: i64 = 1;
/// The marks before and after the soft tokens of a picture or a sound, and
/// the log-mel settings below, are the publisher's: `config.json` and
/// `processor_config.json` of onnx-community/embeddinggemma-2-ONNX
/// (Apache-2.0) at the revision of the model record.
const IMAGE_START_TOKEN_ID: i64 = 255_999;
const IMAGE_END_TOKEN_ID: i64 = 258_882;
const AUDIO_START_TOKEN_ID: i64 = 256_000;
const AUDIO_END_TOKEN_ID: i64 = 258_883;

#[derive(Clone, Debug, PartialEq)]
pub struct LogMelFeatures {
    pub frames: usize,
    pub n_mels: usize,
    pub values: Vec<f32>,
    pub attention_mask: Vec<bool>,
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10.0f32.powf(mel / 2595.0) - 1.0)
}

fn fft_radix2(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        let ang = -2.0 * PI / (len as f32);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut start = 0usize;
        while start < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[start + k];
                let u_im = im[start + k];
                let v_re = re[start + k + half] * w_re - im[start + k + half] * w_im;
                let v_im = re[start + k + half] * w_im + im[start + k + half] * w_re;
                re[start + k] = u_re + v_re;
                im[start + k] = u_im + v_im;
                re[start + k + half] = u_re - v_re;
                im[start + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                let next_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
                w_im = next_im;
            }
            start += len;
        }
        len <<= 1;
    }
}

fn mel_filterbank(n_fft: usize, n_mels: usize, sample_rate: u32) -> Vec<Vec<(usize, f32)>> {
    let n_bins = n_fft / 2 + 1;
    let mel_min = hz_to_mel(MEL_MIN_HZ);
    let mel_max = hz_to_mel(MEL_MAX_HZ.min(sample_rate as f32 / 2.0));
    let mut points = Vec::with_capacity(n_mels + 2);
    for i in 0..=(n_mels + 1) {
        let mel = mel_min + (mel_max - mel_min) * (i as f32) / ((n_mels + 1) as f32);
        let hz = mel_to_hz(mel);
        let bin = ((n_fft as f32 + 1.0) * hz / (sample_rate as f32)).floor() as usize;
        points.push(bin.min(n_bins.saturating_sub(1)));
    }
    let mut bank = Vec::with_capacity(n_mels);
    for m in 0..n_mels {
        let left = points[m];
        let center = points[m + 1].max(left + 1);
        let right = points[m + 2].max(center + 1).min(n_bins - 1);
        let mut weights = Vec::new();
        for b in left..center {
            if b < n_bins {
                let w = (b - left) as f32 / (center - left) as f32;
                if w > 0.0 {
                    weights.push((b, w));
                }
            }
        }
        for b in center..=right {
            if b < n_bins {
                let denom = (right - center).max(1) as f32;
                let w = (right.saturating_sub(b)) as f32 / denom;
                if w > 0.0 {
                    weights.push((b, w));
                }
            }
        }
        if weights.is_empty() && center < n_bins {
            weights.push((center, 1.0));
        }
        bank.push(weights);
    }
    bank
}

pub fn compute_log_mel_spectrogram(audio: &PreprocessedAudio) -> LogMelFeatures {
    if audio.samples.is_empty() {
        return LogMelFeatures {
            frames: 0,
            n_mels: MEL_BINS,
            values: Vec::new(),
            attention_mask: Vec::new(),
        };
    }
    let n_frames = if audio.samples.len() <= MEL_FRAME_LEN {
        1
    } else {
        (audio.samples.len() - MEL_FRAME_LEN) / MEL_HOP_LEN + 1
    };
    let hann: Vec<f32> = (0..MEL_FRAME_LEN)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * (i as f32) / (MEL_FRAME_LEN as f32)).cos()))
        .collect();
    let bank = mel_filterbank(
        MEL_FFT_SIZE,
        MEL_BINS,
        audio.sample_rate.max(AUDIO_TARGET_HZ),
    );
    let n_bins = MEL_FFT_SIZE / 2 + 1;
    let mut values = Vec::with_capacity(n_frames * MEL_BINS);
    let mut attention_mask = Vec::with_capacity(n_frames);
    let mut re = vec![0.0f32; MEL_FFT_SIZE];
    let mut im = vec![0.0f32; MEL_FFT_SIZE];
    let mut magnitude = vec![0.0f32; n_bins];

    for frame_idx in 0..n_frames {
        let offset = frame_idx * MEL_HOP_LEN;
        re.fill(0.0);
        im.fill(0.0);
        for i in 0..MEL_FRAME_LEN {
            let s = audio.samples.get(offset + i).copied().unwrap_or(0.0);
            re[i] = s * hann[i];
        }
        fft_radix2(&mut re, &mut im);
        for b in 0..n_bins {
            magnitude[b] = (re[b] * re[b] + im[b] * im[b]).sqrt();
        }
        for mel_weights in &bank {
            let mut energy = 0.0f32;
            for &(bin, w) in mel_weights {
                energy += magnitude[bin] * w;
            }
            values.push((energy + MEL_FLOOR).ln());
        }
        attention_mask.push(true);
    }

    LogMelFeatures {
        frames: n_frames,
        n_mels: MEL_BINS,
        values,
        attention_mask,
    }
}

pub fn build_placeholder_token_ids(
    placeholder_id: i64,
    feature_count: usize,
) -> Result<(Array2<i64>, Array2<i64>), WeftonError> {
    if feature_count == 0 {
        return Err(model_unavailable_error(
            "media encoder produced zero feature rows",
        ));
    }
    let (start, end) = if placeholder_id == IMAGE_PLACEHOLDER_TOKEN_ID {
        (IMAGE_START_TOKEN_ID, IMAGE_END_TOKEN_ID)
    } else {
        (AUDIO_START_TOKEN_ID, AUDIO_END_TOKEN_ID)
    };
    let mut row = vec![BOS_TOKEN_ID, start];
    row.resize(feature_count + 2, placeholder_id);
    row.extend([end, EOS_TOKEN_ID]);
    let seq = row.len();
    let ids = Array2::from_shape_vec((1, seq), row)
        .map_err(|e| model_unavailable_error(format!("token row: {e}")))?;
    let mask = Array2::<i64>::ones((1, seq));
    let expanded = ids.iter().filter(|&&tok| tok == placeholder_id).count();
    if expanded != feature_count {
        return Err(model_unavailable_error(format!(
            "placeholder token count mismatch: expected {feature_count}, got {expanded}"
        )));
    }
    Ok((ids, mask))
}

pub fn video_sample_timestamps_secs(duration_secs: Option<u64>) -> Vec<u64> {
    let mut times: Vec<u64> = (0..=30).step_by(2).collect();
    if let Some(d) = duration_secs {
        let mid = d / 2;
        if !times.contains(&mid) {
            times.push(mid);
        }
        times.retain(|&t| t <= d || t == 0);
    }
    times.sort_unstable();
    times.dedup();
    times
}

pub fn detect_ffmpeg_on_path() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn extract_video_frame_ffmpeg(video_path: &Path, t_secs: u64) -> Result<Vec<u8>, &'static str> {
    let Some(ffmpeg) = detect_ffmpeg_on_path() else {
        return Err("no-ffmpeg");
    };

    let out = wefton_foundation::spawn_gate::exclusive(|| {
        Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-ss",
                &t_secs.to_string(),
                "-i",
                &video_path.to_string_lossy(),
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-",
            ])
            // Match the former output helper: close stdin and capture stdout and stderr, overriding configured stdio.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
    })
    .map_err(|_| "no-ffmpeg")?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err("corrupt-image");
    }
    Ok(out.stdout)
}

pub struct OrtMediaEncoder {
    data_dir: PathBuf,
    text_tower: Option<OrtEmbedder>,
    vision_session: Option<Mutex<Session>>,
    audio_session: Option<Mutex<Session>>,
}

impl OrtMediaEncoder {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            text_tower: None,
            vision_session: None,
            audio_session: None,
        }
    }

    fn ensure_text_tower(&mut self) -> Result<&OrtEmbedder, WeftonError> {
        if self.text_tower.is_none() {
            let emb = OrtEmbedder::load_default(&self.data_dir, DEFAULT_INTRA_THREADS)?;
            self.text_tower = Some(emb);
        }
        Ok(self.text_tower.as_ref().expect("initialized"))
    }

    fn ensure_vision_session(&mut self) -> Result<&Mutex<Session>, WeftonError> {
        if self.vision_session.is_none() {
            let data = self.data_dir.clone();
            let model = model_dir(&data).join("onnx/vision_encoder_quantized.onnx");
            let session = crate::parts::load_unchanged(&data, crate::parts::VISION_MODEL, || {
                let env = init_installed_runtime(&data)?;
                Session::builder(env)
                    .map_err(|e| model_unavailable_error(format!("vision session builder: {e}")))?
                    .with_intra_threads(DEFAULT_INTRA_THREADS)
                    .map_err(|e| model_unavailable_error(format!("vision intra_threads: {e}")))?
                    .with_inter_threads(DEFAULT_INTER_THREADS)
                    .map_err(|e| model_unavailable_error(format!("vision inter_threads: {e}")))?
                    .commit_from_file(&model)
                    .map_err(|e| model_unavailable_error(format!("vision model load: {e}")))
            })?;
            self.vision_session = Some(Mutex::new(session));
        }
        Ok(self.vision_session.as_ref().expect("initialized"))
    }

    fn ensure_audio_session(&mut self) -> Result<&Mutex<Session>, WeftonError> {
        if self.audio_session.is_none() {
            let data = self.data_dir.clone();
            let model = model_dir(&data).join("onnx/audio_encoder_quantized.onnx");
            let session = crate::parts::load_unchanged(&data, crate::parts::AUDIO_MODEL, || {
                let env = init_installed_runtime(&data)?;
                Session::builder(env)
                    .map_err(|e| model_unavailable_error(format!("audio session builder: {e}")))?
                    .with_intra_threads(DEFAULT_INTRA_THREADS)
                    .map_err(|e| model_unavailable_error(format!("audio intra_threads: {e}")))?
                    .with_inter_threads(DEFAULT_INTER_THREADS)
                    .map_err(|e| model_unavailable_error(format!("audio inter_threads: {e}")))?
                    .commit_from_file(&model)
                    .map_err(|e| model_unavailable_error(format!("audio model load: {e}")))
            })?;
            self.audio_session = Some(Mutex::new(session));
        }
        Ok(self.audio_session.as_ref().expect("initialized"))
    }

    pub fn encode_preprocessed_image(
        &mut self,
        prep: &PreprocessedImage,
    ) -> Result<Vec<f32>, WeftonError> {
        let _ = detect_model_files(&self.data_dir).ok_or_else(|| {
            model_unavailable_error(format!(
                "EmbeddingGemma 2 text tower not found in {}",
                model_dir(&self.data_dir).display()
            ))
        })?;
        let pv = Array3::from_shape_vec((1, prep.patches, 768), prep.pixel_values.clone())
            .map_err(|e| model_unavailable_error(format!("pixel_values shape: {e}")))?;
        let pos_flat: Vec<i64> = prep
            .pixel_position_ids
            .iter()
            .flat_map(|p| [p[0], p[1]])
            .collect();
        let pos = Array3::from_shape_vec((1, prep.patches, 2), pos_flat)
            .map_err(|e| model_unavailable_error(format!("pixel_position_ids shape: {e}")))?;

        let features: Array2<f32> = {
            let sess_mutex = self.ensure_vision_session()?;
            let mut guard = sess_mutex
                .lock()
                .map_err(|_| model_unavailable_error("vision session poisoned"))?;
            let t_pv = Tensor::from_array(pv)
                .map_err(|e| model_unavailable_error(format!("pixel_values tensor: {e}")))?;
            let t_pos = Tensor::from_array(pos)
                .map_err(|e| model_unavailable_error(format!("pixel_position_ids tensor: {e}")))?;
            let pairs: Vec<(String, SessionInputValue<'_>)> = vec![
                ("pixel_values".to_owned(), t_pv.into()),
                ("pixel_position_ids".to_owned(), t_pos.into()),
            ];
            let outputs = guard
                .run(SessionInputs::from(pairs))
                .map_err(|e| model_unavailable_error(format!("vision inference: {e}")))?;
            let out_val = if let Some(v) = outputs.get("image_features") {
                v
            } else if outputs.len() > 0 {
                &outputs[0]
            } else {
                return Err(model_unavailable_error("vision encoder returned no output"));
            };
            let arr = out_val
                .try_extract_array::<f32>()
                .map_err(|e| model_unavailable_error(format!("vision output extract: {e}")))?;
            let shape = arr.shape();
            if shape.len() < 2 {
                return Err(model_unavailable_error(format!(
                    "unexpected vision output shape {shape:?}"
                )));
            }
            let (rows, cols) = if shape.len() == 3 {
                (shape[0] * shape[1], shape[2])
            } else {
                (shape[0], shape[1])
            };
            let flat: Vec<f32> = arr.iter().copied().collect();
            Array2::from_shape_vec((rows, cols), flat)
                .map_err(|e| model_unavailable_error(format!("vision features reshape: {e}")))?
        };

        let (ids, mask) =
            build_placeholder_token_ids(IMAGE_PLACEHOLDER_TOKEN_ID, features.nrows())?;
        let text_tower = self.ensure_text_tower()?;
        let mut vecs = text_tower.embed_with_extra_features(ids, mask, Some(features), None)?;
        let mut v = vecs
            .pop()
            .ok_or_else(|| model_unavailable_error("text tower produced no vector"))?;
        let _ = l2_normalize(&mut v);
        Ok(v)
    }

    pub fn encode_preprocessed_audio(
        &mut self,
        mel: &LogMelFeatures,
    ) -> Result<Vec<f32>, WeftonError> {
        let _ = detect_model_files(&self.data_dir).ok_or_else(|| {
            model_unavailable_error(format!(
                "EmbeddingGemma 2 text tower not found in {}",
                model_dir(&self.data_dir).display()
            ))
        })?;
        let feats = Array3::from_shape_vec((1, mel.frames, mel.n_mels), mel.values.clone())
            .map_err(|e| model_unavailable_error(format!("log-mel shape: {e}")))?;
        let mask_arr = Array2::from_shape_vec((1, mel.frames), mel.attention_mask.clone())
            .map_err(|e| model_unavailable_error(format!("audio mask shape: {e}")))?;

        let features: Array2<f32> = {
            let sess_mutex = self.ensure_audio_session()?;
            let mut guard = sess_mutex
                .lock()
                .map_err(|_| model_unavailable_error("audio session poisoned"))?;
            let t_feats = Tensor::from_array(feats)
                .map_err(|e| model_unavailable_error(format!("audio input_features: {e}")))?;
            let t_mask = Tensor::from_array(mask_arr)
                .map_err(|e| model_unavailable_error(format!("audio attention_mask: {e}")))?;
            let pairs: Vec<(String, SessionInputValue<'_>)> = vec![
                ("input_features".to_owned(), t_feats.into()),
                ("input_features_mask".to_owned(), t_mask.into()),
            ];
            let outputs = guard
                .run(SessionInputs::from(pairs))
                .map_err(|e| model_unavailable_error(format!("audio inference: {e}")))?;
            let out_val = if let Some(v) = outputs.get("audio_features") {
                v
            } else if outputs.len() > 0 {
                &outputs[0]
            } else {
                return Err(model_unavailable_error("audio encoder returned no output"));
            };
            let arr = out_val
                .try_extract_array::<f32>()
                .map_err(|e| model_unavailable_error(format!("audio output extract: {e}")))?;
            let shape = arr.shape();
            if shape.len() < 2 {
                return Err(model_unavailable_error(format!(
                    "unexpected audio output shape {shape:?}"
                )));
            }
            let (rows, cols) = if shape.len() == 3 {
                (shape[0] * shape[1], shape[2])
            } else {
                (shape[0], shape[1])
            };
            let flat: Vec<f32> = arr.iter().copied().collect();
            Array2::from_shape_vec((rows, cols), flat)
                .map_err(|e| model_unavailable_error(format!("audio features reshape: {e}")))?
        };

        let (ids, mask) =
            build_placeholder_token_ids(AUDIO_PLACEHOLDER_TOKEN_ID, features.nrows())?;
        let text_tower = self.ensure_text_tower()?;
        let mut vecs = text_tower.embed_with_extra_features(ids, mask, None, Some(features))?;
        let mut v = vecs
            .pop()
            .ok_or_else(|| model_unavailable_error("text tower produced no vector"))?;
        let _ = l2_normalize(&mut v);
        Ok(v)
    }
}

pub trait MediaItemEncoder {
    fn encode_request(&mut self, req: &Value) -> Result<Vec<f32>, String>;
}

impl MediaItemEncoder for OrtMediaEncoder {
    fn encode_request(&mut self, req: &Value) -> Result<Vec<f32>, String> {
        let kind = req
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "unsupported".to_owned())?;
        let path_str = req
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "unsupported".to_owned())?;
        let path = Path::new(path_str);
        match kind {
            "image" => {
                let bytes = std::fs::read(path).map_err(|_| "corrupt-image".to_owned())?;
                let prep = preprocess_image_bytes(&bytes).map_err(str::to_owned)?;
                self.encode_preprocessed_image(&prep)
                    .map_err(|e| media_error_code(&e))
            }
            "audio" => {
                let bytes = std::fs::read(path).map_err(|_| "corrupt-wav".to_owned())?;
                let prep = preprocess_wav_bytes(&bytes).map_err(str::to_owned)?;
                let mel = compute_log_mel_spectrogram(&prep);
                self.encode_preprocessed_audio(&mel)
                    .map_err(|e| media_error_code(&e))
            }
            "video" => {
                let t_s = req
                    .get("meta")
                    .and_then(Value::as_str)
                    .and_then(|m| serde_json::from_str::<Value>(m).ok())
                    .and_then(|v| v.get("t_s").and_then(Value::as_u64))
                    .unwrap_or(0);
                let png = extract_video_frame_ffmpeg(path, t_s).map_err(str::to_owned)?;
                let prep = preprocess_image_bytes(&png).map_err(str::to_owned)?;
                self.encode_preprocessed_image(&prep)
                    .map_err(|e| media_error_code(&e))
            }
            _ => Err("unsupported".to_owned()),
        }
    }
}

pub fn run_media_child_loop(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    encoder: &mut dyn MediaItemEncoder,
) -> std::io::Result<()> {
    while let Some(req) = read_frame(reader)? {
        let reply = match encoder.encode_request(&req) {
            Ok(vec) => json!({ "vector": vec }),
            Err(err) => {
                let (en, zh) = media_error_bilingual(&err);
                json!({ "error": err, "message": format!("{en} / {zh}") })
            }
        };
        write_frame(writer, &reply)?;
    }
    Ok(())
}

pub fn run_media_child_stdio(data_dir: &Path) -> i32 {
    let mut encoder = OrtMediaEncoder::new(data_dir.to_path_buf());
    let mut stdin = std::io::stdin().lock();
    let mut stdout = wefton_foundation::redact::RedactingWriter::new(std::io::stdout());
    match run_media_child_loop(&mut stdin, &mut stdout, &mut encoder) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
