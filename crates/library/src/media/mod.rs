pub mod encoders;
mod index;

pub use index::{MediaHit, MediaIndex};

pub use encoders::{
    AUDIO_PLACEHOLDER_TOKEN_ID, BOS_TOKEN_ID, EOS_TOKEN_ID, IMAGE_PLACEHOLDER_TOKEN_ID,
    LogMelFeatures, MEL_BINS, MEL_FFT_SIZE, MEL_FLOOR, MEL_FRAME_LEN, MEL_HOP_LEN, MEL_MAX_HZ,
    MEL_MIN_HZ, MediaItemEncoder, OrtMediaEncoder, build_placeholder_token_ids,
    compute_log_mel_spectrogram, detect_ffmpeg_on_path, extract_video_frame_ffmpeg,
    run_media_child_loop, run_media_child_stdio, video_sample_timestamps_secs,
};

use crate::embed::{cosine_i8_f32, l2_normalize, quantize_int8};
use crate::{Registry, error, field};
use image::imageops::FilterType;
use image::{GenericImageView, ImageFormat};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{LibraryDb, open_library_db_write};

pub const SCHEMA_PART: &str = "media:1";
pub const VISION_RECIPE: &str = "eg2-vision-q8|daa72c51|proc-v2|l2|int8";
pub const AUDIO_RECIPE: &str = "eg2-audio-q8|daa72c51|proc-v2|crop11.2s|l2|int8";
pub const DEFAULT_ITEM_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
pub const IMAGE_PATCH_SIZE: u32 = 16;
pub const IMAGE_POOLING: u32 = 3;
pub const IMAGE_MAX_SOFT_TOKENS: u32 = 280;
pub const AUDIO_TARGET_HZ: u32 = 16_000;
pub const AUDIO_CROP_SAMPLES: usize = 179_200;

/// Whether a stored vector of this media file was made the way it is made now.
/// The rule is the one for text; only the recipe to compare with differs.
fn is_current(path: &str, stored: &str) -> bool {
    crate::embed::is_compatible_recipe(stored, recipe_for(path))
}

fn recipe_for(path: &str) -> &'static str {
    match MediaKind::from_path(path) {
        Some(MediaKind::Audio) => AUDIO_RECIPE,
        _ => VISION_RECIPE,
    }
}

fn db_err(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Audio,
    Video,
}

impl MediaKind {
    pub fn from_path(path: &str) -> Option<Self> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            Some(Self::Image)
        } else if lower.ends_with(".wav") {
            Some(Self::Audio)
        } else if lower.ends_with(".mp4") || lower.ends_with(".mkv") || lower.ends_with(".webm") {
            Some(Self::Video)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    pub fn is_unsupported_media_ext(path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        lower.ends_with(".mp3")
            || lower.ends_with(".flac")
            || lower.ends_with(".ogg")
            || lower.ends_with(".webp")
            || lower.ends_with(".bmp")
            || lower.ends_with(".gif")
    }
}

fn failure_kind(path: &str) -> &'static str {
    MediaKind::from_path(path).map_or("unsupported", MediaKind::as_str)
}

pub fn ensure_schema(db: &LibraryDb) -> Result<(), WeftonError> {
    let conn = db.transaction()?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE IF NOT EXISTS media_vectors(\
             chunk_id INTEGER PRIMARY KEY REFERENCES chunks(id) ON DELETE CASCADE, \
             scale REAL NOT NULL, \
             data BLOB NOT NULL, \
             recipe TEXT NOT NULL\
         ); \
         CREATE TABLE IF NOT EXISTS media_failures(\
             content TEXT NOT NULL, \
             kind TEXT NOT NULL, \
             recipe TEXT NOT NULL, \
             attempts INTEGER NOT NULL DEFAULT 0, \
             last_reason TEXT NOT NULL DEFAULT '', \
             updated_at INTEGER NOT NULL DEFAULT 0, \
             PRIMARY KEY (content, kind, recipe)\
         );",
    )
    .map_err(db_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
        params![SCHEMA_PART],
    )
    .map_err(db_err)?;
    conn.commit_schema()
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreprocessedImage {
    pub width: u32,
    pub height: u32,
    pub patches: usize,
    pub soft_tokens: usize,
    pub pixel_values: Vec<f32>,
    pub pixel_position_ids: Vec<[i64; 2]>,
}

pub fn preprocess_image_bytes(bytes: &[u8]) -> Result<PreprocessedImage, &'static str> {
    let format = image::guess_format(bytes).map_err(|_| "corrupt-image")?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err("unsupported");
    }
    let img = image::load_from_memory_with_format(bytes, format).map_err(|_| "corrupt-image")?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("corrupt-image");
    }
    let unit = IMAGE_PATCH_SIZE * IMAGE_POOLING;
    let max_patches = IMAGE_MAX_SOFT_TOKENS * IMAGE_POOLING * IMAGE_POOLING;
    let scale = {
        let cur_patches = (f64::from(w) / f64::from(IMAGE_PATCH_SIZE))
            * (f64::from(h) / f64::from(IMAGE_PATCH_SIZE));
        if cur_patches > f64::from(max_patches) {
            (f64::from(max_patches) / cur_patches).sqrt()
        } else {
            1.0
        }
    };
    let target_w = (((f64::from(w) * scale) / f64::from(unit)).round() as u32).max(1) * unit;
    let target_h = (((f64::from(h) * scale) / f64::from(unit)).round() as u32).max(1) * unit;
    let mut tw = target_w;
    let mut th = target_h;
    while (tw / IMAGE_PATCH_SIZE) * (th / IMAGE_PATCH_SIZE) > max_patches {
        if tw >= th && tw > unit {
            tw -= unit;
        } else if th > unit {
            th -= unit;
        } else {
            break;
        }
    }
    let rgb = img.resize_exact(tw, th, FilterType::CatmullRom).to_rgb8();
    let grid_x = (tw / IMAGE_PATCH_SIZE) as usize;
    let grid_y = (th / IMAGE_PATCH_SIZE) as usize;
    let patches = grid_x * grid_y;
    let soft_tokens = patches / ((IMAGE_POOLING * IMAGE_POOLING) as usize);
    let mut pixel_values = Vec::with_capacity(patches * 768);
    let mut pixel_position_ids = Vec::with_capacity(patches);
    for py in 0..grid_y {
        for px in 0..grid_x {
            pixel_position_ids.push([px as i64, py as i64]);
            for dy in 0..(IMAGE_PATCH_SIZE as usize) {
                for dx in 0..(IMAGE_PATCH_SIZE as usize) {
                    let p = rgb.get_pixel(
                        (px * IMAGE_PATCH_SIZE as usize + dx) as u32,
                        (py * IMAGE_PATCH_SIZE as usize + dy) as u32,
                    );
                    pixel_values.push(f32::from(p[0]) / 255.0);
                    pixel_values.push(f32::from(p[1]) / 255.0);
                    pixel_values.push(f32::from(p[2]) / 255.0);
                }
            }
        }
    }
    Ok(PreprocessedImage {
        width: tw,
        height: th,
        patches,
        soft_tokens,
        pixel_values,
        pixel_position_ids,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreprocessedAudio {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

pub fn preprocess_wav_bytes(bytes: &[u8]) -> Result<PreprocessedAudio, &'static str> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("corrupt-wav");
    }
    // Declared rates outside this band would explode the resampler output or
    // carry no usable audio; refuse with a stable skip instead of allocating.
    const MIN_RATE: u32 = 1_000;
    const MAX_RATE: u32 = 384_000;
    const MAX_CHANNELS: u16 = 8;
    let mut pos = 12usize;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut audio_fmt = 0u16;
    let mut pcm_start = 0usize;
    let mut pcm_len = 0usize;
    let mut have_pcm = false;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        // A chunk claiming bytes past EOF is truncation, never a short read.
        let chunk_end = data_start.saturating_add(size);
        if chunk_end > bytes.len() {
            return Err("corrupt-wav");
        }
        if id == b"fmt " {
            if size < 16 || data_start + 16 > chunk_end {
                return Err("corrupt-wav");
            }
            audio_fmt = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);
        } else if id == b"data" && !have_pcm {
            pcm_start = data_start;
            pcm_len = size;
            have_pcm = true;
        }
        // Chunks are word-aligned; the pad byte may be the file's last byte.
        pos = chunk_end.saturating_add(size & 1);
    }
    if audio_fmt != 1 || bits_per_sample != 16 {
        return Err("unsupported");
    }
    if channels == 0 || channels > MAX_CHANNELS {
        return Err("unsupported");
    }
    if !(MIN_RATE..=MAX_RATE).contains(&sample_rate) {
        return Err("unsupported");
    }
    if !have_pcm || pcm_len == 0 {
        return Err("corrupt-wav");
    }
    let frame_bytes = usize::from(channels) * 2;
    let frame_count = pcm_len / frame_bytes;
    if frame_count == 0 {
        return Err("corrupt-wav");
    }
    let read_mono = |idx: usize| -> f32 {
        let mut acc = 0.0f32;
        for c in 0..usize::from(channels) {
            let off = pcm_start + idx * frame_bytes + c * 2;
            let s = i16::from_le_bytes([bytes[off], bytes[off + 1]]);
            acc += f32::from(s) / 32768.0;
        }
        acc / f32::from(channels)
    };
    // Resample only the centred 11.2 s output window, so a multi-hour file
    // decodes at most a few million source frames instead of the whole file.
    let total_out = ((frame_count as f64) * f64::from(AUDIO_TARGET_HZ) / f64::from(sample_rate))
        .round() as usize;
    let total_out = total_out.max(1);
    let (out_start, out_len) = if total_out <= AUDIO_CROP_SAMPLES {
        (0, total_out)
    } else {
        ((total_out - AUDIO_CROP_SAMPLES) / 2, AUDIO_CROP_SAMPLES)
    };
    let mut samples = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos =
            ((out_start + i) as f64) * f64::from(sample_rate) / f64::from(AUDIO_TARGET_HZ);
        let idx = (src_pos.floor() as usize).min(frame_count - 1);
        let next = (idx + 1).min(frame_count - 1);
        let frac = (src_pos - src_pos.floor()) as f32;
        samples.push(read_mono(idx) * (1.0 - frac) + read_mono(next) * frac);
    }
    Ok(PreprocessedAudio {
        sample_rate: AUDIO_TARGET_HZ,
        samples,
    })
}

pub fn write_frame(writer: &mut dyn Write, value: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "media frame exceeds limit",
        ));
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len)?;
    writer.write_all(&payload)?;
    writer.flush()
}

pub fn read_frame(reader: &mut dyn Read) -> std::io::Result<Option<Value>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "media frame exceeds limit",
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let val = serde_json::from_slice(&payload).map_err(std::io::Error::other)?;
    Ok(Some(val))
}

#[derive(Clone, Debug)]
pub struct ChildLaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    pub item_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildState {
    Stopped,
    Running,
}

pub struct MediaChildHost {
    spec: ChildLaunchSpec,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    state: ChildState,
    spawns: u64,
}

impl MediaChildHost {
    pub fn new(spec: ChildLaunchSpec) -> Self {
        Self {
            spec,
            child: None,
            stdin: None,
            stdout: None,
            state: ChildState::Stopped,
            spawns: 0,
        }
    }

    pub fn state(&self) -> ChildState {
        self.state
    }

    pub fn spawn_count(&self) -> u64 {
        self.spawns
    }

    fn ensure_started(&mut self) -> Result<(), &'static str> {
        if self.state == ChildState::Running && self.child.is_some() {
            return Ok(());
        }

        let mut cmd = Command::new(&self.spec.program);
        cmd.args(&self.spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in &self.spec.envs {
            cmd.env(k, v);
        }
        let mut child = wefton_foundation::spawn_gate::exclusive(|| cmd.spawn())
            .map_err(|_| "child-spawn-failed")?;
        let stdin = child.stdin.take().ok_or("child-spawn-failed")?;
        let stdout = child.stdout.take().ok_or("child-spawn-failed")?;
        self.child = Some(child);
        self.stdin = Some(stdin);
        self.stdout = Some(stdout);
        self.state = ChildState::Running;
        self.spawns += 1;
        Ok(())
    }

    fn kill_and_reap(&mut self) {
        self.stdin.take();
        self.stdout.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.state = ChildState::Stopped;
    }

    pub fn shutdown(&mut self) {
        self.stdin.take();
        self.stdout.take();
        if let Some(mut child) = self.child.take() {
            let start = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if start.elapsed() < Duration::from_secs(2) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        self.state = ChildState::Stopped;
    }

    pub fn embed_item(&mut self, request: &Value) -> Result<Vec<f32>, &'static str> {
        self.ensure_started()?;
        let Some(stdin) = self.stdin.as_mut() else {
            self.kill_and_reap();
            return Err("child-crash");
        };
        if write_frame(stdin, request).is_err() {
            self.kill_and_reap();
            return Err("child-crash");
        }
        let Some(mut stdout) = self.stdout.take() else {
            self.kill_and_reap();
            return Err("child-crash");
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let res = read_frame(&mut stdout);
            let _ = tx.send((stdout, res));
        });
        match rx.recv_timeout(self.spec.item_timeout) {
            Ok((returned_stdout, Ok(Some(frame)))) => {
                self.stdout = Some(returned_stdout);
                if let Some(err_str) = frame.get("error").and_then(Value::as_str) {
                    return Err(match err_str {
                        "corrupt-image" => "corrupt-image",
                        "corrupt-wav" => "corrupt-wav",
                        "unsupported" => "unsupported",
                        "no-ffmpeg" => "no-ffmpeg",
                        "model-unavailable" => "model-unavailable",
                        "model-integrity" => "model-integrity",
                        _ => "child-error",
                    });
                }
                let arr = frame
                    .get("vector")
                    .and_then(Value::as_array)
                    .ok_or("child-error")?;
                let mut vec = Vec::with_capacity(arr.len());
                for v in arr {
                    vec.push(v.as_f64().ok_or("child-error")? as f32);
                }
                if !l2_normalize(&mut vec) {
                    return Err("child-error");
                }
                Ok(vec)
            }
            Ok((_, Ok(None))) | Ok((_, Err(_))) => {
                self.kill_and_reap();
                Err("child-crash")
            }
            Err(_) => {
                self.kill_and_reap();
                Err("timeout")
            }
        }
    }
}

impl Drop for MediaChildHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaStats {
    pub embedded: usize,
    pub skipped: Vec<(String, String)>,
    pub remaining: usize,
    /// The loop stopped early because memory is short; the rest waits
    /// for the next run.
    pub paused: bool,
}

/// Stable per-reason bilingual text for every `MediaStats::skipped` code.
/// Codes stay machine-readable; this helper carries the human wording.
pub fn media_error_bilingual(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "timeout" => ("media item embedding timed out", "媒體項目嵌入逾時"),
        "child-crash" => (
            "media encoder child process crashed",
            "媒體編碼子程序異常結束",
        ),
        "child-error" => ("media encoder child error", "媒體編碼子程序錯誤"),
        "corrupt-image" => ("corrupt image file; skipped", "圖片檔損毀，已略過"),
        "corrupt-wav" => ("corrupt WAV file; skipped", "WAV 檔損毀，已略過"),
        "unsupported" => (
            "unsupported media type; skipped",
            "不支援的媒體類型，已略過",
        ),
        "no-ffmpeg" => (
            "ffmpeg not found; video frames skipped",
            "找不到 ffmpeg，已略過影片影格",
        ),
        "model-unavailable" => (
            "media model unavailable; item skipped",
            "媒體模型不可用，已略過此項目",
        ),
        "model-integrity" => (
            "media model integrity check failed; item skipped",
            "媒體模型完整性驗證失敗，已略過此項目",
        ),
        _ => ("media item skipped", "已略過媒體項目"),
    }
}

/// Attempts after which a failing item is named and left for a later run.
pub const MEDIA_MAX_ATTEMPTS: i64 = 3;
/// How long it is left.
pub const MEDIA_RETRY_AFTER_SECS: i64 = 86_400;

fn is_permanent_media_reason(reason: &str) -> bool {
    matches!(reason, "unsupported" | "corrupt-image" | "corrupt-wav")
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A media chunk that has no vector made the present way, with what has
/// failed for its file's content and recipe.
struct Waiting {
    id: i64,
    path: String,
    content: String,
    meta: String,
    attempts: i64,
    reason: String,
    failed_at: i64,
}

fn waiting<'a>(
    prepare: impl FnOnce(&str) -> rusqlite::Result<rusqlite::Statement<'a>>,
) -> Result<Vec<Waiting>, WeftonError> {
    const MEDIA_EXTS: [&str; 13] = [
        "png", "jpg", "jpeg", "wav", "mp4", "mkv", "webm", "mp3", "flac", "ogg", "webp", "bmp",
        "gif",
    ];
    let pred = MEDIA_EXTS
        .map(|ext| format!("lower(c.path) LIKE '%.{ext}'"))
        .join(" OR ");
    let sql = format!(
        "SELECT c.id, c.path, fi.content_hash, c.meta, mv.recipe, COALESCE(f.attempts, 0), \
         COALESCE(f.last_reason, ''), COALESCE(f.updated_at, 0) FROM chunks c \
         JOIN files fi ON fi.path = c.path \
         LEFT JOIN media_vectors mv ON mv.chunk_id = c.id \
         LEFT JOIN media_failures f ON f.content = fi.content_hash \
         AND f.kind = CASE \
             WHEN lower(c.path) LIKE '%.png' OR lower(c.path) LIKE '%.jpg' OR lower(c.path) LIKE '%.jpeg' THEN 'image' \
             WHEN lower(c.path) LIKE '%.wav' THEN 'audio' \
             WHEN lower(c.path) LIKE '%.mp4' OR lower(c.path) LIKE '%.mkv' OR lower(c.path) LIKE '%.webm' THEN 'video' \
             ELSE 'unsupported' END \
         AND f.recipe = CASE WHEN lower(c.path) LIKE '%.wav' THEN ?1 ELSE ?2 END \
         WHERE {pred} ORDER BY c.id ASC"
    );
    let mut stmt = prepare(&sql).map_err(db_err)?;
    let mut rows = stmt
        .query(params![AUDIO_RECIPE, VISION_RECIPE])
        .map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let path: String = row.get(1).map_err(db_err)?;
        let made: Option<String> = row.get(4).map_err(db_err)?;
        if made.is_some_and(|stored| is_current(&path, &stored)) {
            continue;
        }
        out.push(Waiting {
            id: row.get(0).map_err(db_err)?,
            content: row.get(2).map_err(db_err)?,
            meta: row.get(3).map_err(db_err)?,
            attempts: row.get(5).map_err(db_err)?,
            reason: row.get(6).map_err(db_err)?,
            failed_at: row.get(7).map_err(db_err)?,
            path,
        });
    }
    Ok(out)
}

/// The files that are not in the search by meaning because they failed
/// [`MEDIA_MAX_ATTEMPTS`] times, each with its last reason.
pub fn failed_media(conn: &Connection) -> Result<Vec<(String, String)>, WeftonError> {
    let has: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='media_failures'",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if has == 0 {
        return Ok(Vec::new());
    }
    let mut out: Vec<(String, String)> = waiting(|sql| conn.prepare(sql))?
        .into_iter()
        .filter(|item| item.attempts >= MEDIA_MAX_ATTEMPTS)
        .map(|item| (item.path, item.reason))
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// Try the failed files again at the next index run, without the day's wait.
/// Callers in `library index` hold the library's `IndexLock`.
pub fn forget_media_failures(registry: &Registry, library_id: &str) -> Result<(), WeftonError> {
    if !crate::valid_id(library_id) {
        return Err(error(ErrorCode::InvalidInput, "invalid library id"));
    }
    let dir = registry.data.join("libraries").join(library_id);
    if let Some(conn) = open_library_db_write(&dir, Duration::from_secs(5), false)? {
        ensure_schema(&conn)?;
        conn.execute("DELETE FROM media_failures", [])?;
    }
    Ok(())
}

fn record_media_failure(conn: &LibraryDb, item: &Waiting, reason: &str) -> Result<(), WeftonError> {
    let permanent = is_permanent_media_reason(reason);
    let initial = if permanent { MEDIA_MAX_ATTEMPTS } else { 1 };
    conn.execute(
        "INSERT INTO media_failures(content, kind, recipe, attempts, last_reason, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(content, kind, recipe) DO UPDATE SET \
         attempts = CASE WHEN ?7 THEN ?8 ELSE MIN(media_failures.attempts + 1, ?8) END, \
         last_reason = excluded.last_reason, updated_at = excluded.updated_at",
        params![
            item.content,
            failure_kind(&item.path),
            recipe_for(&item.path),
            initial,
            reason,
            now_unix_secs(),
            permanent,
            MEDIA_MAX_ATTEMPTS,
        ],
    )?;
    Ok(())
}

pub fn index_media(
    registry: &Registry,
    library_id: &str,
    conn: &LibraryDb,
    child_spec: &ChildLaunchSpec,
    max_items: usize,
) -> Result<MediaStats, WeftonError> {
    if !crate::valid_id(library_id) {
        return Err(error(ErrorCode::InvalidInput, "invalid library id"));
    }
    let record = registry
        .store
        .get("libraries", library_id)?
        .ok_or_else(|| error(ErrorCode::NotFound, "library not found"))?;
    let root = PathBuf::from(
        field(&record, "root")
            .ok_or_else(|| error(ErrorCode::InvalidInput, "missing library root"))?,
    );
    ensure_schema(conn)?;
    // Environment-missing failures are not content failures: retry them on
    // the next index run so installing the model or ffmpeg resumes parked
    // items without a manual reset. Content failures keep their count.
    conn.execute(
        "DELETE FROM media_failures WHERE last_reason IN \
         ('model-unavailable', 'model-integrity', 'no-ffmpeg')",
        [],
    )?;

    // Failed items keep their count, so one bad item never blocks later
    // ones: untried items go first and the run is bounded.
    let due = now_unix_secs() - MEDIA_RETRY_AFTER_SECS;
    let mut pending = waiting(|sql| conn.prepare(sql))?;
    pending.retain(|item| item.attempts < MEDIA_MAX_ATTEMPTS || item.failed_at <= due);
    pending.sort_by_key(|item| (item.attempts, item.id));

    let mut host = MediaChildHost::new(child_spec.clone());
    let mut stats = MediaStats::default();
    let mut handled = 0usize;
    let mut failed_this_run: HashSet<(String, &'static str, &'static str)> = HashSet::new();
    let mut succeeded_this_run: HashSet<(String, &'static str, &'static str)> = HashSet::new();

    for item in pending {
        let kind_key = failure_kind(&item.path);
        let recipe = recipe_for(&item.path);
        let key = (item.content.clone(), kind_key, recipe);
        if failed_this_run.contains(&key) {
            continue;
        }
        if handled >= max_items {
            break;
        }
        if crate::embed::memory_pause(crate::embed::store::effective_available_memory_mb()) {
            stats.paused = true;
            break;
        }
        let (chunk_id, rel_path, meta) = (item.id, item.path.clone(), item.meta.clone());
        if MediaKind::is_unsupported_media_ext(&rel_path) {
            record_media_failure(conn, &item, "unsupported")?;
            failed_this_run.insert(key);
            stats.skipped.push((rel_path, "unsupported".into()));
            handled += 1;
            continue;
        }
        let Some(kind) = MediaKind::from_path(&rel_path) else {
            continue;
        };
        handled += 1;
        let abs_path = root.join(&rel_path);
        let req = json!({
            "kind": kind.as_str(),
            "path": abs_path.to_string_lossy(),
            "rel_path": rel_path,
            "meta": meta,
        });
        match host.embed_item(&req) {
            Ok(vec) => {
                let (scale, data) = quantize_int8(&vec);
                conn.execute(
                    "INSERT INTO media_vectors(chunk_id, scale, data, recipe) VALUES(?1, ?2, ?3, ?4) \
                     ON CONFLICT(chunk_id) DO UPDATE SET scale=excluded.scale, data=excluded.data, recipe=excluded.recipe",
                    params![chunk_id, f64::from(scale), data, recipe],
                )?;
                if item.attempts > 0 {
                    succeeded_this_run.insert(key);
                }
                stats.embedded += 1;
            }
            Err(reason) => {
                record_media_failure(conn, &item, reason)?;
                failed_this_run.insert(key);
                stats.skipped.push((rel_path, reason.to_owned()));
            }
        }
    }
    host.shutdown();
    let left = waiting(|sql| conn.prepare(sql))?;
    for (content, kind_key, recipe) in succeeded_this_run {
        if !left.iter().any(|item| {
            item.content == content
                && failure_kind(&item.path) == kind_key
                && recipe_for(&item.path) == recipe
        }) {
            conn.execute(
                "DELETE FROM media_failures WHERE content = ?1 AND kind = ?2 AND recipe = ?3",
                params![content, kind_key, recipe],
            )?;
        }
    }
    stats.remaining = left.len();
    Ok(stats)
}

/// Count chunks that belong to media files (production round-trip gate).
pub fn media_chunk_count(conn: &LibraryDb) -> Result<i64, WeftonError> {
    conn.query_row(
        "SELECT count(*) FROM chunks WHERE lower(path) LIKE '%.png' \
         OR lower(path) LIKE '%.jpg' OR lower(path) LIKE '%.jpeg' \
         OR lower(path) LIKE '%.wav' OR lower(path) LIKE '%.mp4' \
         OR lower(path) LIKE '%.mkv' OR lower(path) LIKE '%.webm'",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

/// Fetch the picture or sound model this library's files need, when search
/// by meaning is switched on and downloading is allowed. A failed download
/// has told the person; the items are then reported as unavailable.
fn ensure_media_parts(data_dir: &Path, conn: &LibraryDb) -> Result<(), WeftonError> {
    if crate::parts::meaning(data_dir) != Some(true) {
        return Ok(());
    }
    let (pictures, sounds): (i64, i64) = conn
        .query_row(
            "SELECT count(*) FILTER (WHERE lower(path) NOT LIKE '%.wav'), \
             count(*) FILTER (WHERE lower(path) LIKE '%.wav') FROM chunks \
             WHERE lower(path) LIKE '%.png' OR lower(path) LIKE '%.jpg' \
             OR lower(path) LIKE '%.jpeg' OR lower(path) LIKE '%.wav' \
             OR lower(path) LIKE '%.mp4' OR lower(path) LIKE '%.mkv' \
             OR lower(path) LIKE '%.webm'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_err)?;
    let mut keys = Vec::new();
    if pictures > 0 {
        keys.push(crate::parts::VISION_MODEL);
    }
    if sounds > 0 {
        keys.push(crate::parts::AUDIO_MODEL);
    }
    let _ = crate::parts::ensure(data_dir, &keys);
    Ok(())
}

/// Like `index_media_for_library`, but returns `None` when the library has
/// no media chunks so text-only libraries keep their exact index output.
pub fn index_media_if_any(
    registry: &Registry,
    library_id: &str,
    child_spec: &ChildLaunchSpec,
    max_items: usize,
) -> Result<Option<MediaStats>, WeftonError> {
    if !crate::valid_id(library_id) {
        return Err(error(ErrorCode::InvalidInput, "invalid library id"));
    }
    let dir = registry.data.join("libraries").join(library_id);
    if !dir.join("library.db").is_file() {
        return Ok(None);
    }
    let lock = crate::ingest::acquire_index_lock(&dir, library_id, crate::ingest::INDEX_LOCK_WAIT)?;
    index_media_if_any_locked(registry, library_id, &lock, child_spec, max_items)
}

/// Same as [`index_media_if_any`] when the caller already holds `lock`.
pub fn index_media_if_any_locked(
    registry: &Registry,
    library_id: &str,
    lock: &crate::ingest::IndexLock,
    child_spec: &ChildLaunchSpec,
    max_items: usize,
) -> Result<Option<MediaStats>, WeftonError> {
    if lock.library_id() != library_id {
        return Err(error(
            ErrorCode::InvalidInput,
            "index lock does not match library id",
        ));
    }
    let dir = registry.data.join("libraries").join(library_id);
    let Some(conn) = open_library_db_write(&dir, Duration::from_secs(5), false)? else {
        return Ok(None);
    };
    if media_chunk_count(&conn)? == 0 {
        return Ok(None);
    }
    ensure_media_parts(&registry.data, &conn)?;
    index_media(registry, library_id, &conn, child_spec, max_items).map(Some)
}

/// Open the library database and embed pending media items through `spec`.
pub fn index_media_for_library(
    registry: &Registry,
    library_id: &str,
    child_spec: &ChildLaunchSpec,
    max_items: usize,
) -> Result<MediaStats, WeftonError> {
    if !crate::valid_id(library_id) {
        return Err(error(ErrorCode::InvalidInput, "invalid library id"));
    }
    let dir = registry.data.join("libraries").join(library_id);
    let _lock =
        crate::ingest::acquire_index_lock(&dir, library_id, crate::ingest::INDEX_LOCK_WAIT)?;
    let conn = open_library_db_write(&dir, Duration::from_secs(5), true)?
        .ok_or_else(|| db_err("library database unavailable"))?;
    index_media(registry, library_id, &conn, child_spec, max_items)
}
