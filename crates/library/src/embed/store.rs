use super::{
    DEFAULT_INTRA_THREADS, DEFAULT_RECIPE, EMBED_BATCH_SIZE, EmbedKind, Embedder, NPU_RECIPE,
    OrtEmbedder, SCHEMA_PART,
};
use crate::error;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_storage::st_store::LibraryDb;

fn db_err(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}

pub fn l2_normalize(vec: &mut [f32]) -> bool {
    let mut sum_sq = 0.0f64;
    for &v in vec.iter() {
        if !v.is_finite() {
            return false;
        }
        let d = f64::from(v);
        sum_sq += d * d;
    }
    if sum_sq <= 0.0 || !sum_sq.is_finite() {
        return false;
    }
    let inv = 1.0 / sum_sq.sqrt();
    for v in vec.iter_mut() {
        *v = (f64::from(*v) * inv) as f32;
    }
    true
}

pub fn quantize_int8(vec: &[f32]) -> (f32, Vec<u8>) {
    let mut max_abs = 0.0f32;
    for &v in vec {
        let a = v.abs();
        if a.is_finite() && a > max_abs {
            max_abs = a;
        }
    }
    if max_abs == 0.0 {
        return (0.0, vec![0u8; vec.len()]);
    }
    let scale = max_abs / 127.0;
    let mut out = Vec::with_capacity(vec.len());
    for &v in vec {
        let q = (v / scale).round().clamp(-127.0, 127.0) as i8;
        out.push(q as u8);
    }
    (scale, out)
}

pub fn dequantize_int8(scale: f32, bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        out.push(f32::from(b as i8) * scale);
    }
    out
}

pub fn cosine_i8_f32(scale: f32, bytes: &[u8], query: &[f32]) -> f32 {
    if bytes.len() != query.len() || bytes.is_empty() || scale == 0.0 {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_v = 0.0f64;
    let mut norm_q = 0.0f64;
    let s = f64::from(scale);
    for i in 0..bytes.len() {
        let v = f64::from(bytes[i] as i8) * s;
        let q = f64::from(query[i]);
        dot += v * q;
        norm_v += v * v;
        norm_q += q * q;
    }
    let denom = (norm_v * norm_q).sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        return 0.0;
    }
    (dot / denom) as f32
}

pub fn ensure_schema(db: &LibraryDb) -> Result<(), WeftonError> {
    let conn = db.transaction()?;
    conn.execute_batch(
        "
         CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE IF NOT EXISTS vectors(\
             chunk_id INTEGER PRIMARY KEY REFERENCES chunks(id) ON DELETE CASCADE, \
             scale REAL NOT NULL, \
             data BLOB NOT NULL, \
             recipe TEXT NOT NULL\
         );",
    )
    .map_err(db_err)?;
    // Triggers also observe foreign-key cascades and writes from other processes.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS vector_generation(
        id INTEGER PRIMARY KEY CHECK(id=1), generation INTEGER NOT NULL);
        INSERT OR IGNORE INTO vector_generation VALUES (1,0);
        CREATE TRIGGER IF NOT EXISTS vectors_insert AFTER INSERT ON vectors BEGIN
            UPDATE vector_generation SET generation=generation+1; END;
        CREATE TRIGGER IF NOT EXISTS vectors_update AFTER UPDATE ON vectors BEGIN
            UPDATE vector_generation SET generation=generation+1; END;
        CREATE TRIGGER IF NOT EXISTS vectors_delete AFTER DELETE ON vectors BEGIN
            UPDATE vector_generation SET generation=generation+1; END;",
    )
    .map_err(db_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
        params![SCHEMA_PART],
    )
    .map_err(db_err)?;
    conn.commit_schema()
}

fn has_vectors_table(conn: &Connection) -> Result<bool, WeftonError> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='vectors'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(db_err)
}

pub fn vector_summary(conn: &Connection) -> Result<(u64, Option<String>), WeftonError> {
    summarize_vectors(|sql| conn.prepare(sql))
}

pub(crate) fn library_vector_summary(
    conn: &LibraryDb,
) -> Result<(u64, Option<String>), WeftonError> {
    summarize_vectors(|sql| conn.prepare(sql))
}

fn summarize_vectors<'a>(
    mut prepare: impl FnMut(&str) -> rusqlite::Result<rusqlite::Statement<'a>>,
) -> Result<(u64, Option<String>), WeftonError> {
    let exists: bool =
        prepare("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='vectors')")
            .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
            .map_err(db_err)?;
    if !exists {
        return Ok((0, None));
    }
    let count: i64 = prepare("SELECT count(*) FROM vectors")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
        .map_err(db_err)?;
    let recipe = prepare("SELECT recipe FROM vectors LIMIT 1")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
        .optional()
        .map_err(db_err)?;
    Ok((count.max(0) as u64, recipe))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmbedStats {
    pub embedded: usize,
    pub remaining: usize,
    /// The loop stopped early because memory is short; the rest waits
    /// for the next run.
    pub paused: bool,
}

/// Available memory below this many MB pauses indexing: the rest
/// waits for the next run instead of risking the machine.
pub const PAUSE_BELOW_AVAILABLE_MB: u64 = 512;

/// Whether indexing pauses for this much available memory: below
/// [`PAUSE_BELOW_AVAILABLE_MB`]. Unreadable memory never pauses.
pub fn memory_pause(available_mb: Option<u64>) -> bool {
    available_mb.is_some_and(|mb| mb < PAUSE_BELOW_AVAILABLE_MB)
}

fn mem_override() -> &'static std::sync::Mutex<Option<Option<u64>>> {
    static MEM_OVERRIDE: std::sync::OnceLock<std::sync::Mutex<Option<Option<u64>>>> =
        std::sync::OnceLock::new();
    MEM_OVERRIDE.get_or_init(|| std::sync::Mutex::new(None))
}

/// Test hook: pretend this much memory is available (or unknown with
/// `None`), so the pause is exercisable without filling memory.
pub fn set_available_memory_for_test(mb: Option<u64>) {
    if let Ok(mut guard) = mem_override().lock() {
        *guard = Some(mb);
    }
}

/// Test hook: read the real memory again.
pub fn clear_available_memory_for_test() {
    if let Ok(mut guard) = mem_override().lock() {
        *guard = None;
    }
}

/// The real available memory, or the test override when set. The
/// media loop reads this directly; the text loop takes its reader as
/// a parameter so tier-2 stays unpaused.
pub(crate) fn effective_available_memory_mb() -> Option<u64> {
    if let Ok(guard) = mem_override().lock()
        && let Some(mb) = *guard
    {
        return mb;
    }
    available_memory_mb()
}

/// Available memory in MB, or `None` where it cannot be read (then
/// indexing never pauses for memory).
pub fn available_memory_mb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        for line in text.lines() {
            let mut parts = line.split_ascii_whitespace();
            if parts.next() == Some("MemAvailable:") {
                return parts.next()?.parse::<u64>().ok().map(|kb| kb / 1024);
            }
        }
        None
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: status has the required length and is writable for the call.
        #[allow(unsafe_code)]
        unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
        Some(status.ullAvailPhys / (1024 * 1024))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

pub fn embed_missing(
    conn: &LibraryDb,
    embedder: &dyn Embedder,
    max_chunks: usize,
) -> Result<EmbedStats, WeftonError> {
    embed_missing_pausable(conn, embedder, max_chunks, &|| None)
}

/// Like [`embed_missing`], but the index pauses when memory is short:
/// each batch checks `available_mb`, and below
/// [`PAUSE_BELOW_AVAILABLE_MB`] the rest waits for the next run.
/// Every committed batch stays, so the next run finishes it.
pub fn embed_missing_pausable(
    conn: &LibraryDb,
    embedder: &dyn Embedder,
    max_chunks: usize,
    available_mb: &dyn Fn() -> Option<u64>,
) -> Result<EmbedStats, WeftonError> {
    ensure_schema(conn)?;
    let recipe = embedder.recipe();
    let pending: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT c.id, c.text, v.recipe FROM chunks c \
                 LEFT JOIN vectors v ON v.chunk_id = c.id \
                 ORDER BY c.id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, text, existing_recipe) = row.map_err(db_err)?;
            let matches = existing_recipe
                .as_deref()
                .is_some_and(|stored| super::is_compatible_recipe(stored, recipe));
            if !matches {
                out.push((id, text));
            }
        }
        out
    };
    let total_pending = pending.len();
    let to_process = total_pending.min(max_chunks);
    let mut embedded = 0usize;
    let mut paused = false;
    for batch in pending[..to_process].chunks(EMBED_BATCH_SIZE) {
        if memory_pause(available_mb()) {
            paused = true;
            break;
        }
        let texts: Vec<&str> = batch.iter().map(|(_, t)| t.as_str()).collect();
        let mut vectors = embedder.embed(&texts, EmbedKind::Document)?;
        if vectors.len() != batch.len() {
            return Err(error(
                ErrorCode::IoError,
                format!(
                    "embedder returned {} vectors for {} texts / 嵌入器回傳向量數量與輸入不符",
                    vectors.len(),
                    batch.len()
                ),
            ));
        }
        let tx = conn.transaction()?;
        for ((chunk_id, _), vec) in batch.iter().zip(vectors.iter_mut()) {
            let _ = l2_normalize(vec);
            let (scale, data) = quantize_int8(vec);
            tx.execute(
                "INSERT INTO vectors(chunk_id, scale, data, recipe) VALUES(?1, ?2, ?3, ?4) \
                 ON CONFLICT(chunk_id) DO UPDATE SET scale=excluded.scale, data=excluded.data, recipe=excluded.recipe",
                params![chunk_id, f64::from(scale), data, recipe],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        embedded += batch.len();
    }
    Ok(EmbedStats {
        embedded,
        remaining: total_pending.saturating_sub(embedded),
        paused,
    })
}

#[derive(Clone, Debug)]
pub struct VectorIndex {
    recipe: Option<String>,
    entries: Vec<(i64, f32, Vec<u8>)>,
}

impl VectorIndex {
    pub fn empty() -> Self {
        Self {
            recipe: None,
            entries: Vec::new(),
        }
    }

    pub fn load(conn: &Connection) -> Result<Self, WeftonError> {
        Self::load_filtered(conn, None)
    }

    pub fn load_for_recipe(conn: &Connection, recipe: &str) -> Result<Self, WeftonError> {
        Self::load_filtered(conn, Some(recipe))
    }

    /// The compatible counterpart of a recipe filter: CPU (`DEFAULT_RECIPE`)
    /// and NPU (`NPU_RECIPE`) rows are interchangeable for search after a
    /// device switch, mirroring `embed_missing`'s compatibility rule. Exact
    /// match for every other recipe.
    fn alt_recipe(recipe: &str) -> Option<&'static str> {
        if recipe == DEFAULT_RECIPE {
            Some(NPU_RECIPE)
        } else if recipe == NPU_RECIPE {
            Some(DEFAULT_RECIPE)
        } else {
            None
        }
    }

    fn load_filtered(conn: &Connection, recipe_filter: Option<&str>) -> Result<Self, WeftonError> {
        if !has_vectors_table(conn)? {
            return Ok(Self::empty());
        }
        let mut entries = Vec::new();
        let mut seen_recipe = recipe_filter.map(str::to_owned);
        if let Some(recipe) = recipe_filter {
            // `?2` is the compatible counterpart (or an empty sentinel that
            // matches no stored recipe) so CPU/NPU rows stay visible to each
            // other after a device switch.
            let alt_param: &str = Self::alt_recipe(recipe).unwrap_or("");
            let mut stmt = conn
                .prepare(
                    "SELECT chunk_id, scale, data FROM vectors WHERE recipe = ?1 OR recipe = ?2 ORDER BY chunk_id ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![recipe, alt_param], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, f64>(1)? as f32,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(db_err)?;
            // One row per chunk: a chunk indexed under both recipes keeps its
            // first row so vector search never returns the same chunk twice.
            let mut last_id = i64::MIN;
            for row in rows {
                let entry = row.map_err(db_err)?;
                if entry.0 != last_id {
                    last_id = entry.0;
                    entries.push(entry);
                }
            }
        } else {
            let mut stmt = conn
                .prepare("SELECT chunk_id, scale, data, recipe FROM vectors ORDER BY chunk_id ASC")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, f64>(1)? as f32,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(db_err)?;
            for row in rows {
                let (id, scale, data, recipe) = row.map_err(db_err)?;
                if seen_recipe.is_none() {
                    seen_recipe = Some(recipe);
                }
                entries.push((id, scale, data));
            }
        }
        Ok(Self {
            recipe: seen_recipe,
            entries,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn recipe(&self) -> Option<&str> {
        self.recipe.as_deref()
    }

    pub fn search(&self, query: &[f32], k: usize) -> Vec<(i64, f32)> {
        if k == 0 || self.entries.is_empty() || query.is_empty() {
            return Vec::new();
        }
        let mut norm_q = query.to_vec();
        if !l2_normalize(&mut norm_q) {
            return Vec::new();
        }
        let mut scored: Vec<(i64, f32)> = Vec::with_capacity(self.entries.len());
        for (chunk_id, scale, bytes) in &self.entries {
            if bytes.len() != norm_q.len() {
                continue;
            }
            let cos = cosine_i8_f32(*scale, bytes, &norm_q);
            scored.push((*chunk_id, cos));
        }
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        scored.truncate(k);
        scored
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheStamp {
    mtime_ns: u128,
    file_len: u64,
    vector_count: u64,
    recipe: Option<String>,
    generation: Option<i64>,
}

struct CachedIndex {
    stamp: CacheStamp,
    index: VectorIndex,
}

#[derive(Default)]
pub struct VectorIndexCache {
    entries: HashMap<(PathBuf, Option<String>), CachedIndex>,
    loads: u64,
}

impl VectorIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_count(&self) -> u64 {
        self.loads
    }

    pub fn get_or_load(
        &mut self,
        db_path: &Path,
        conn: &Connection,
        recipe_filter: Option<&str>,
    ) -> Result<&VectorIndex, WeftonError> {
        let meta = std::fs::metadata(db_path).map_err(db_err)?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let (vector_count, recipe) = vector_summary(conn)?;
        // Old read-only libraries cannot install triggers. Bypass reuse until
        // the next writer upgrades them, even if WAL metadata looks unchanged.
        let generation = if conn
            .table_exists(None, "vector_generation")
            .map_err(db_err)?
        {
            conn.query_row(
                "SELECT generation FROM vector_generation WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
        } else {
            None
        };
        let stamp = CacheStamp {
            mtime_ns,
            file_len: meta.len(),
            vector_count,
            recipe,
            generation,
        };
        let key = (db_path.to_path_buf(), recipe_filter.map(str::to_owned));
        let needs_reload = match self.entries.get(&key) {
            Some(existing) => generation.is_none() || existing.stamp != stamp,
            None => true,
        };
        if needs_reload {
            let index = match recipe_filter {
                Some(r) => VectorIndex::load_for_recipe(conn, r)?,
                None => VectorIndex::load(conn)?,
            };
            self.loads += 1;
            self.entries
                .insert(key.clone(), CachedIndex { stamp, index });
        }
        Ok(&self.entries[&key].index)
    }
}

type DefaultOrtCache = Mutex<HashMap<PathBuf, Arc<dyn Embedder>>>;

fn default_ort_cache() -> &'static DefaultOrtCache {
    static CACHE: OnceLock<DefaultOrtCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Release the cache's reference outside the guard. An in-flight query
/// can finish with its own reference.
pub(crate) fn evict_default_ort(data_dir: &Path) {
    let removed = default_ort_cache()
        .lock()
        .ok()
        .and_then(|mut cache| cache.remove(data_dir));
    drop(removed);
}

/// Process-wide cache of successfully loaded default ONNX embedders, keyed by
/// data dir, so repeated hybrid/vector queries reuse one warm session instead
/// of reloading the model on every request.
///
/// The search path: a search answers by words at once and never waits
/// for the model, so this loads only what is already present and
/// never downloads. Indexing downloads through [`production_embedder`].
pub fn cached_default_ort_present(data_dir: &Path) -> Option<Arc<dyn Embedder>> {
    if crate::parts::meaning(data_dir) == Some(false) {
        return None;
    }
    let key = data_dir.to_path_buf();
    if let Ok(guard) = default_ort_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let (loaded, _choice) = production_embedder_present(data_dir);
    let loaded = loaded?;
    if let Ok(mut guard) = default_ort_cache().lock() {
        guard.insert(key, loaded.clone());
    }
    // The setting may have changed while the model was loading.
    // Observe it after insertion so a concurrent switch cannot leave
    // a newly loaded model cached after turning meaning off.
    (crate::parts::meaning(data_dir) != Some(false)).then_some(loaded)
}

/// Device preference from `config/embed.json` (`{"device":"auto|cpu|npu|gpu"}`),
/// defaulting to auto when the file or key is absent or unreadable.
pub fn device_pref(data_dir: &Path) -> super::EmbedDevicePref {
    let Ok(Some(val)) = crate::parts::embed_settings(data_dir) else {
        return super::EmbedDevicePref::Auto;
    };
    val.get("device")
        .and_then(serde_json::Value::as_str)
        .map(super::EmbedDevicePref::parse)
        .unwrap_or_default()
}

/// Production embedder selection: honor the device preference through
/// `select_embedder`, and when an accelerated embedder is chosen, gate it
/// with the CPU parity check before trusting it. Without a real accelerated
/// runner the selection falls back to CPU with a bilingual notice; the CPU
/// load failure itself surfaces as an unavailable embedder, never a panic.
pub fn production_embedder_with(
    data_dir: &Path,
    pref: super::EmbedDevicePref,
    probe: &dyn super::DeviceProbe,
    make_cpu: impl Fn() -> std::sync::Arc<dyn Embedder>,
    make_accelerated: impl Fn(&Path) -> Result<(std::sync::Arc<dyn Embedder>, super::ParityKey), String>,
) -> (std::sync::Arc<dyn Embedder>, super::EmbedderChoice) {
    let (mut chosen, mut choice) = super::select_embedder(
        data_dir,
        pref,
        probe,
        || Box::new(ArcEmbedder(make_cpu())) as Box<dyn Embedder>,
        |lib| {
            let (emb, _key) = make_accelerated(lib)?;
            Ok(Box::new(ArcEmbedder(emb)) as Box<dyn Embedder>)
        },
    );
    if choice.device == "npu" || choice.device == "gpu" {
        // Re-run selection through the accelerated factory to obtain the
        // parity key, then gate accelerated vs CPU on the parity texts.
        if let Ok(lib) = probe.openvino_available(data_dir)
            && let Ok((accel, key)) = make_accelerated(&lib)
        {
            let manifest = data_dir.join("cache").join("openvino").join("parity.json");
            match super::run_parity_gate(&manifest, &key, accel.as_ref(), make_cpu().as_ref()) {
                Ok(_) => {
                    chosen = Box::new(ArcEmbedder(accel));
                }
                Err(reason) => {
                    chosen = Box::new(ArcEmbedder(make_cpu()));
                    choice = super::EmbedderChoice {
                        device: "cpu".to_owned(),
                        notice: Some(reason),
                    };
                }
            }
        }
    }
    (std::sync::Arc::from(chosen), choice)
}

struct ArcEmbedder(std::sync::Arc<dyn Embedder>);
impl Embedder for ArcEmbedder {
    fn cancel_trial(&self) {
        self.0.cancel_trial();
    }

    fn recipe(&self) -> &str {
        self.0.recipe()
    }
    fn embed(&self, texts: &[&str], kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        self.0.embed(texts, kind)
    }
}

/// Real production selection for this host. No OpenVINO single-text runner
/// Seconds the meaning trial gets: three short texts past this budget
/// mean the machine is too slow for meaning search.
pub const MEANING_TRIAL_BUDGET_SECS: u64 = 60;

/// Three short fixed texts, both languages: the trial embeds what a
/// search waits for.
const MEANING_TRIAL_TEXTS: [&str; 3] = [
    "the cat sits on the mat",
    "貓坐在墊子上",
    "release 1.10 notes and dates",
];

/// What the short timed trial after the download says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeaningTrial {
    /// Fast enough: meaning search runs.
    Fast,
    /// Too slow: words only, one command tries again.
    Slow { secs: u64 },
    /// Embeds fail: the unavailable path, without switching anything.
    Broken,
}

/// Embed the three trial texts and judge the machine against
/// `budget`. Only a timeout flips meaning off; an error keeps the
/// existing unavailable path.
pub fn run_meaning_trial(embedder: Arc<dyn Embedder>, budget: std::time::Duration) -> MeaningTrial {
    use std::sync::mpsc::{RecvTimeoutError, sync_channel};
    let start = std::time::Instant::now();
    let worker = embedder.clone();
    let (send, recv) = sync_channel(1);
    if std::thread::Builder::new()
        .name("meaning-trial".into())
        .spawn(move || {
            let ok = worker
                .embed(&MEANING_TRIAL_TEXTS, super::EmbedKind::Query)
                .is_ok();
            let _ = send.send((ok, start.elapsed()));
        })
        .is_err()
    {
        return MeaningTrial::Broken;
    }
    match recv.recv_timeout(budget.saturating_sub(start.elapsed())) {
        Ok((ok, elapsed)) if elapsed <= budget => {
            if ok {
                MeaningTrial::Fast
            } else {
                MeaningTrial::Broken
            }
        }
        Err(RecvTimeoutError::Disconnected) => MeaningTrial::Broken,
        _ => {
            embedder.cancel_trial();
            MeaningTrial::Slow {
                secs: start.elapsed().as_secs(),
            }
        }
    }
}

/// Switch meaning off after a slow trial. Returns the slow line when
/// it switched, so the caller says it.
pub fn apply_slow_trial(data_dir: &Path, verdict: MeaningTrial) -> Option<String> {
    let MeaningTrial::Slow { secs } = verdict else {
        return None;
    };
    let line = meaning_too_slow_line(secs);
    if let Err(error) = crate::parts::save_slow_trial(data_dir, &line) {
        return Some(format!(
            "The meaning trial timed out. Using words this time. Could not save the setting: {} / 語意試跑逾時，本次使用字詞搜尋，設定儲存失敗。",
            error.message
        ));
    }
    Some(line)
}

fn meaning_too_slow_line(secs: u64) -> String {
    format!(
        "The meaning model is too slow on this machine (the trial took {secs}s), so search stays word-only; to try again run `wefton settings set search.meaning on`. / 語意模型在這台電腦太慢（試跑花了 {secs} 秒），搜尋維持只用字詞；要重試請執行 `wefton settings set search.meaning on`。"
    )
}

/// is bundled, so an accelerated choice honestly falls back to CPU with a
/// notice naming the missing runner (end-to-end NPU needs `/dev/accel`).
pub fn production_embedder(
    data_dir: &Path,
) -> (Option<std::sync::Arc<dyn Embedder>>, super::EmbedderChoice) {
    production_inner(data_dir, true, true)
}

/// The search path: load only what is already present, never
/// download, never trial. A search answers by words at once.
pub fn production_embedder_present(
    data_dir: &Path,
) -> (Option<std::sync::Arc<dyn Embedder>>, super::EmbedderChoice) {
    production_inner(data_dir, false, false)
}

fn production_inner(
    data_dir: &Path,
    fetch: bool,
    trial: bool,
) -> (Option<std::sync::Arc<dyn Embedder>>, super::EmbedderChoice) {
    match crate::parts::meaning(data_dir) {
        Some(false) => {
            let choice = super::EmbedderChoice {
                device: "off".to_owned(),
                notice: crate::parts::slow_trial_notice(data_dir),
            };
            return (None, choice);
        }
        // The first need fetches what is missing, where downloading is
        // allowed; a failure has told the person and words are searched.
        Some(true) => {
            if fetch {
                let _ = crate::parts::ensure(
                    data_dir,
                    &[crate::parts::ONNXRUNTIME, crate::parts::TEXT_MODEL],
                );
            } else if !crate::parts::text_bundle_present(data_dir) {
                let choice = super::EmbedderChoice {
                    device: "off".to_owned(),
                    notice: None,
                };
                return (None, choice);
            }
        }
        None => {}
    }
    let pref = device_pref(data_dir);
    let load_failed = std::sync::Arc::new(Mutex::new(false));
    let flag = load_failed.clone();
    let (emb, choice) = production_embedder_with(
        data_dir,
        pref,
        &super::OsDeviceProbe,
        move || -> std::sync::Arc<dyn Embedder> {
            match OrtEmbedder::load_default(data_dir, DEFAULT_INTRA_THREADS) {
                Ok(e) => std::sync::Arc::new(e),
                Err(err) => {
                    if let Ok(mut g) = flag.lock() {
                        *g = true;
                    }
                    std::sync::Arc::new(super::UnavailableEmbedder::new(err.message))
                }
            }
        },
        |_lib| {
            Err("real NPU runner not bundled: OpenVINO single-text inference is unavailable on this build, so accelerated embedding falls back to CPU / 本版未內附真正的 NPU 執行器，改用 CPU".to_owned())
        },
    );
    // A failed CPU load is reported as no embedder so callers keep their
    // existing unavailable handling; the placeholder is never cached.
    if choice.device == "cpu" && load_failed.lock().map(|g| *g).unwrap_or(false) {
        return (None, choice);
    }
    if trial {
        let verdict = run_meaning_trial(
            emb.clone(),
            std::time::Duration::from_secs(MEANING_TRIAL_BUDGET_SECS),
        );
        match verdict {
            MeaningTrial::Fast => {}
            MeaningTrial::Slow { .. } => {
                let notice = apply_slow_trial(data_dir, verdict);
                let choice = super::EmbedderChoice {
                    device: "off".to_owned(),
                    notice,
                };
                return (None, choice);
            }
            MeaningTrial::Broken => return (None, choice),
        }
    }
    (Some(emb), choice)
}

/// Test hook: prime the process-wide default-embedder cache for one data dir
/// so warm-model reuse is exercisable without a native ONNX runtime.
pub fn set_default_embedder_for_test(data_dir: &Path, embedder: Arc<dyn Embedder>) {
    if let Ok(mut guard) = default_ort_cache().lock() {
        guard.insert(data_dir.to_path_buf(), embedder);
    }
}

/// Test hook: drop one data dir (or the whole cache) from the default cache.
pub fn clear_default_embedder_for_test(data_dir: Option<&Path>) {
    if let Ok(mut guard) = default_ort_cache().lock() {
        match data_dir {
            Some(dir) => {
                guard.remove(&dir.to_path_buf());
            }
            None => guard.clear(),
        }
    }
}
