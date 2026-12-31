pub mod eval;

use crate::keyword::KeywordBackend;
use crate::search::{FindMode, FindScope, HybridFindRequest};
use crate::{Registry, error, field};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

pub const MAX_PAGES_PER_BATCH: usize = 3;
pub const MAX_BACKFILL_PASSAGES: usize = 3;
pub const MAX_CONFLICT_CANDIDATES: usize = 5;
pub const DEFAULT_SPEND_CAP_USD: f64 = 1.0;
pub const WIKI_MANIFEST_FILE: &str = ".wefton-wiki.json";
pub const WIKI_AUDIT_FILE: &str = "wiki_audit.jsonl";

fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WikiConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_max_pages")]
    pub max_pages_per_batch: usize,
    #[serde(default = "default_max_backfill")]
    pub max_backfill_passages: usize,
    #[serde(default = "default_spend_cap")]
    pub spend_cap_usd: f64,
}

/// The wiki is on without a file to edit first; only an explicit
/// `"enabled": false` in `<data>/config/wiki.json` switches it off.
fn default_enabled() -> bool {
    true
}

fn default_max_pages() -> usize {
    MAX_PAGES_PER_BATCH
}

fn default_max_backfill() -> usize {
    MAX_BACKFILL_PASSAGES
}

fn default_spend_cap() -> f64 {
    DEFAULT_SPEND_CAP_USD
}

impl Default for WikiConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            max_pages_per_batch: MAX_PAGES_PER_BATCH,
            max_backfill_passages: MAX_BACKFILL_PASSAGES,
            spend_cap_usd: DEFAULT_SPEND_CAP_USD,
        }
    }
}

const WIKI_CONFIG_CAP: usize = 1024 * 1024;

fn config_error(detail: &str) -> WeftonError {
    bilingual(
        ErrorCode::InvalidInput,
        "wiki_config_read_failed",
        &format!("cannot read wiki.json: {detail}"),
        &format!("無法讀取 wiki.json：{detail}"),
    )
}

#[cfg(target_os = "linux")]
fn read_wiki_config(data_dir: &Path) -> Result<Option<Vec<u8>>, WeftonError> {
    use std::io::Read;
    use wefton_foundation::retention_dir::RetentionDir;
    let file =
        RetentionDir::open(data_dir).and_then(|root| root.dir("config")?.regular("wiki.json"));
    let file = match file {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(config_error(&e.to_string())),
    };
    let mut bytes = Vec::new();
    file.take(WIKI_CONFIG_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| config_error(&e.to_string()))?;
    if bytes.len() > WIKI_CONFIG_CAP {
        return Err(config_error("file exceeds 1 MiB / 檔案超過 1 MiB"));
    }
    Ok(Some(bytes))
}

#[cfg(windows)]
fn read_wiki_config(data_dir: &Path) -> Result<Option<Vec<u8>>, WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    if wefton_foundation::fs_probe::path_is_absent(data_dir) {
        return Ok(None);
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir)?;
    let checked = fs.checked_path(data_dir, false)?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_owned(),
        authorized_identity: checked
            .identity()
            .ok_or_else(|| config_error("data directory unavailable"))?,
    })?;
    let path = Path::new("config/wiki.json");
    if boundary.stat(Path::new("config"))?.is_none() {
        return Ok(None);
    }
    let Some(identity) = boundary.stat(path)? else {
        return Ok(None);
    };
    let file = boundary.acquire_owned(path, &identity, "wiki-settings")?;
    file.read_bounded(WIKI_CONFIG_CAP)
        .map(Some)
        .map_err(|e| config_error(&e.message))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn read_wiki_config(data_dir: &Path) -> Result<Option<Vec<u8>>, WeftonError> {
    let path = data_dir.join("config/wiki.json");
    if wefton_foundation::fs_probe::path_is_absent(&path) {
        return Ok(None);
    }
    wefton_foundation::fs_probe::read_regular_file_bounded(&path, WIKI_CONFIG_CAP as u64)
        .map(Some)
        .map_err(|_| config_error("expected a regular file up to 1 MiB"))
}

impl WikiConfig {
    pub fn load(data_dir: &Path) -> Result<Self, WeftonError> {
        let Some(raw) = read_wiki_config(data_dir)? else {
            return Ok(Self::default());
        };
        let mut cfg: Self = serde_json::from_slice(&raw).map_err(|e| {
            bilingual(
                ErrorCode::InvalidInput,
                "wiki_config_invalid",
                &format!("invalid wiki.json: {e}"),
                &format!("wiki.json 格式無效：{e}"),
            )
        })?;
        cfg.max_pages_per_batch = cfg.max_pages_per_batch.clamp(1, MAX_PAGES_PER_BATCH);
        cfg.max_backfill_passages = cfg.max_backfill_passages.clamp(1, MAX_BACKFILL_PASSAGES);
        if !cfg.spend_cap_usd.is_finite() || cfg.spend_cap_usd < 0.0 {
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "wiki_spend_cap_invalid",
                "spend_cap_usd must be a non-negative finite number",
                "spend_cap_usd 必須是非負有限數值",
            ));
        }
        Ok(cfg)
    }

    pub fn require_enabled(&self) -> Result<(), WeftonError> {
        if !self.enabled {
            return Err(bilingual(
                ErrorCode::Forbidden,
                "wiki_experiments_disabled",
                "LLM-Wiki experiments are switched off in <data>/config/wiki.json (enabled=false); remove that line to switch them on",
                "LLM-Wiki 實驗已在 <data>/config/wiki.json 關閉（enabled=false）；移除該行即可啟用",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceCitation {
    pub library: String,
    pub path: String,
    pub line_start: usize,
    pub line_end: usize,
    #[serde(default)]
    pub page: Option<u32>,
    pub source_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiPageProposal {
    pub page_path: String,
    pub title: String,
    pub body_markdown: String,
    pub citations: Vec<SourceCitation>,
    #[serde(default)]
    pub links: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiDraftBatch {
    pub batch_id: String,
    pub author_model: String,
    pub approved: bool,
    pub proposals: Vec<WikiPageProposal>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiRejectedPage {
    pub page_path: String,
    pub reason: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiBatchApplyResult {
    pub batch_id: String,
    pub applied_pages: Vec<String>,
    pub rejected_pages: Vec<WikiRejectedPage>,
    pub deferred_to_next_batch: Vec<String>,
    pub model_calls: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct WikiPageMeta {
    pub title: String,
    pub batch_id: String,
    pub author_model: String,
    pub derived: bool,
    #[serde(default)]
    pub question: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub supersedes: Option<String>,
    pub citations: Vec<SourceCitation>,
    #[serde(default)]
    pub links: Vec<String>,
}

fn validate_rel_md_path(rel: &str) -> Result<PathBuf, WeftonError> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains("..")
        || !rel.ends_with(".md")
    {
        return Err(bilingual(
            ErrorCode::InvalidInput,
            "wiki_page_path_invalid",
            "wiki page path must be a relative .md path without '..'",
            "Wiki 頁面路徑必須是無 '..' 的相對 .md 路徑",
        ));
    }
    Ok(PathBuf::from(rel))
}

fn library_root_p(
    registry: &Registry,
    library_id: &str,
    project: Option<&str>,
) -> Result<PathBuf, WeftonError> {
    let rec = registry
        .store
        .get("libraries", library_id)?
        .ok_or_else(|| {
            bilingual(
                ErrorCode::NotFound,
                "library_not_found",
                &format!("library `{library_id}` not found"),
                &format!("找不到資料庫 `{library_id}`"),
            )
        })?;
    let root = field(&rec, "root")
        .ok_or_else(|| error(ErrorCode::InvalidInput, "missing library root"))?;
    let scope = field(&rec, "scope").unwrap_or("global");
    let allowed =
        scope == "global" || project.is_some_and(|proj| scope == format!("project:{proj}"));
    if !allowed {
        return Err(bilingual(
            ErrorCode::Forbidden,
            "library_scope_forbidden",
            "this library is not readable without its project context",
            "缺少專案脈絡，無法讀取此資料庫",
        ));
    }
    Ok(PathBuf::from(root))
}

pub fn init_wiki_library(
    registry: &Registry,
    wiki_id: &str,
    topic: &str,
) -> Result<PathBuf, WeftonError> {
    init_wiki_library_with_project(registry, wiki_id, topic, None)
}

pub fn init_wiki_library_with_project(
    registry: &Registry,
    wiki_id: &str,
    topic: &str,
    project: Option<&str>,
) -> Result<PathBuf, WeftonError> {
    let cfg = WikiConfig::load(&registry.data)?;
    cfg.require_enabled()?;
    let root = library_root_p(registry, wiki_id, project)?;
    let manifest_path = root.join(WIKI_MANIFEST_FILE);
    let _lock = paths::writer_lock(&root)?;
    let manifest = json!({
        "kind": "wiki",
        "wiki_id": wiki_id,
        "topic": topic,
        "derived_only": true,
        "auto_promote_rules": false,
        "created_at_s": now_epoch_secs(),
    });
    paths::write_page(
        &root,
        Path::new(WIKI_MANIFEST_FILE),
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_else(|_| "{}".into())
            .as_bytes(),
    )?;
    Ok(manifest_path)
}

pub fn is_wiki_library(root: &Path) -> bool {
    root.join(WIKI_MANIFEST_FILE).is_file()
}

/// Whether the one door refuses this file now. A list that cannot be
/// read refuses every file.
fn wiki_protected(registry: &Registry, root: &Path, rel: &str) -> bool {
    match wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            data_dir: Some(registry.data.clone()),
            ..Default::default()
        },
    ) {
        Ok(engine) => engine.classify_protected(root, rel).is_some(),
        Err(_) => true,
    }
}

fn verify_citation(
    registry: &Registry,
    citation: &SourceCitation,
) -> Result<(PathBuf, Vec<String>), (String, String)> {
    verify_citation_p(registry, citation, None)
}

fn verify_citation_p(
    registry: &Registry,
    citation: &SourceCitation,
    project: Option<&str>,
) -> Result<(PathBuf, Vec<String>), (String, String)> {
    let root = library_root_p(registry, &citation.library, project)
        .map_err(|e| ("missing_source".to_owned(), e.message))?;
    if wiki_protected(registry, &root, &citation.path) {
        return Err((
            "missing_source".to_owned(),
            format!(
                "cited source {}:{} not found",
                citation.library, citation.path
            ),
        ));
    }
    let full = root.join(&citation.path);
    let bytes = paths::read(&root, &citation.path).map_err(|_| {
        (
            "missing_source".to_owned(),
            format!(
                "cited source {}:{} not found",
                citation.library, citation.path
            ),
        )
    })?;
    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(&citation.source_sha256) {
        return Err((
            "source_version_mismatch".to_owned(),
            format!(
                "source {}:{} sha256 changed (expected {}, live {})",
                citation.library, citation.path, citation.source_sha256, actual_sha
            ),
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if citation.line_start == 0
        || citation.line_end < citation.line_start
        || citation.line_end > lines.len()
    {
        return Err((
            "broken_citation".to_owned(),
            format!(
                "citation lines {}..={} out of bounds for {}:{} ({} lines)",
                citation.line_start,
                citation.line_end,
                citation.library,
                citation.path,
                lines.len()
            ),
        ));
    }
    Ok((full, lines))
}

fn render_wiki_markdown(meta: &WikiPageMeta, body: &str) -> String {
    let meta_json = serde_json::to_string(meta).unwrap_or_else(|_| "{}".to_owned());
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("title: {}\n", meta.title));
    out.push_str(&format!("batch_id: {}\n", meta.batch_id));
    out.push_str(&format!("author_model: {}\n", meta.author_model));
    out.push_str(&format!("derived: {}\n", meta.derived));
    out.push_str(&format!("wefton_wiki_meta: {meta_json}\n"));
    out.push_str("---\n\n");
    out.push_str(&format!("# {}\n\n", meta.title));
    out.push_str(body.trim());
    out.push('\n');
    if !meta.citations.is_empty() {
        out.push_str("\n## Sources\n");
        for c in &meta.citations {
            let page_part = c.page.map(|p| format!(" p.{p}")).unwrap_or_default();
            out.push_str(&format!(
                "- `{}:{}` L{}-L{}{page_part} (`{}`)\n",
                c.library,
                c.path,
                c.line_start,
                c.line_end,
                &c.source_sha256[..c.source_sha256.len().min(12)]
            ));
        }
    }
    out
}

fn parse_wiki_page_meta(content: &str) -> Option<WikiPageMeta> {
    let rest = content.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    let header = &rest[..end];
    for line in header.lines() {
        if let Some(raw) = line.strip_prefix("wefton_wiki_meta:") {
            return serde_json::from_str::<WikiPageMeta>(raw.trim()).ok();
        }
    }
    None
}

fn append_audit(wiki_root: &Path, entry: &Value) -> Result<(), WeftonError> {
    paths::append(wiki_root, WIKI_AUDIT_FILE, format!("{entry}\n").as_bytes())
}

pub fn apply_wiki_batch(
    registry: &Registry,
    wiki_id: &str,
    batch: &WikiDraftBatch,
) -> Result<WikiBatchApplyResult, WeftonError> {
    apply_wiki_batch_with_project(registry, wiki_id, batch, None)
}

pub fn apply_wiki_batch_with_project(
    registry: &Registry,
    wiki_id: &str,
    batch: &WikiDraftBatch,
    project: Option<&str>,
) -> Result<WikiBatchApplyResult, WeftonError> {
    let cfg = WikiConfig::load(&registry.data)?;
    cfg.require_enabled()?;
    if !batch.approved {
        return Err(bilingual(
            ErrorCode::Forbidden,
            "wiki_review_required",
            "wiki draft batch requires human review approval before apply",
            "Wiki 草稿批次必須經人工審閱核准才可套用",
        ));
    }
    let wiki_root = library_root_p(registry, wiki_id, project)?;
    if !is_wiki_library(&wiki_root) {
        return Err(bilingual(
            ErrorCode::Forbidden,
            "wiki_library_required",
            "target library is not an initialized wiki summary library; refusing to write to a source library",
            "目標資料庫並非已初始化的獨立摘要庫；拒絕寫入原文資料庫",
        ));
    }
    let _lock = paths::writer_lock(&wiki_root)?;

    let mut applied_pages = Vec::new();
    let mut rejected_pages = Vec::new();
    let mut deferred_to_next_batch = Vec::new();
    let mut source_versions: BTreeMap<String, String> = BTreeMap::new();

    for (idx, prop) in batch.proposals.iter().enumerate() {
        if idx >= cfg.max_pages_per_batch {
            deferred_to_next_batch.push(prop.page_path.clone());
            continue;
        }
        let rel = match validate_rel_md_path(&prop.page_path) {
            Ok(p) => p,
            Err(e) => {
                rejected_pages.push(WikiRejectedPage {
                    page_path: prop.page_path.clone(),
                    reason: "invalid_path".into(),
                    detail: e.message,
                });
                continue;
            }
        };
        if prop.citations.is_empty() {
            rejected_pages.push(WikiRejectedPage {
                page_path: prop.page_path.clone(),
                reason: "citations_required".into(),
                detail: "wiki page must cite at least one verified source / Wiki 頁面必須附帶至少一筆來源引用".into(),
            });
            continue;
        }
        let mut mismatch: Option<(String, String)> = None;
        for c in &prop.citations {
            if let Err(err) = verify_citation_p(registry, c, project) {
                mismatch = Some(err);
                break;
            }
        }
        if let Some((reason, detail)) = mismatch {
            rejected_pages.push(WikiRejectedPage {
                page_path: prop.page_path.clone(),
                reason,
                detail,
            });
            continue;
        }
        for c in &prop.citations {
            source_versions.insert(format!("{}:{}", c.library, c.path), c.source_sha256.clone());
        }
        let meta = WikiPageMeta {
            title: prop.title.clone(),
            batch_id: batch.batch_id.clone(),
            author_model: batch.author_model.clone(),
            derived: true,
            question: None,
            date: None,
            supersedes: None,
            citations: prop.citations.clone(),
            links: prop.links.clone(),
        };
        let content = render_wiki_markdown(&meta, &prop.body_markdown);
        paths::write_page(&wiki_root, &rel, content.as_bytes())?;
        applied_pages.push(prop.page_path.clone());
    }

    append_audit(
        &wiki_root,
        &json!({
            "kind": "batch_apply",
            "batch_id": batch.batch_id,
            "author_model": batch.author_model,
            "applied_pages": applied_pages,
            "rejected_count": rejected_pages.len(),
            "deferred_to_next_batch": deferred_to_next_batch,
            "source_versions": source_versions,
            "ts_s": now_epoch_secs(),
        }),
    )?;

    Ok(WikiBatchApplyResult {
        batch_id: batch.batch_id.clone(),
        applied_pages,
        rejected_pages,
        deferred_to_next_batch,
        model_calls: 0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryIntent {
    ExactFact,
    Synthesis,
}

impl QueryIntent {
    pub fn parse(raw: &str) -> Result<Self, WeftonError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "exact" | "exact_fact" => Ok(Self::ExactFact),
            "synthesis" | "summary" => Ok(Self::Synthesis),
            _ => Err(bilingual(
                ErrorCode::InvalidInput,
                "wiki_intent_invalid",
                "intent must be exact_fact or synthesis",
                "查詢類型必須是 exact_fact 或 synthesis",
            )),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WikiTaggedHit {
    pub origin: String,
    pub library: String,
    pub path: String,
    pub line_start: i64,
    pub line_end: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    pub score: f64,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WikiGuidedFindResult {
    pub query: String,
    pub intent: QueryIntent,
    pub hits: Vec<WikiTaggedHit>,
    pub backfilled_passages: usize,
    pub fallback_to_source: bool,
    pub fallback_reason: Option<String>,
    pub bytes_used: usize,
    pub byte_budget: usize,
    pub model_calls: usize,
}

#[derive(Clone, Debug)]
pub struct WikiGuidedFindRequest<'a> {
    pub wiki_id: &'a str,
    pub source_ids: &'a [String],
    pub query: &'a str,
    pub intent: QueryIntent,
    pub k: usize,
    pub byte_budget: usize,
    pub project: Option<&'a str>,
}

pub fn wiki_guided_find(
    registry: &Registry,
    backend: &dyn KeywordBackend,
    request: &WikiGuidedFindRequest<'_>,
) -> Result<WikiGuidedFindResult, WeftonError> {
    let wiki_id = request.wiki_id;
    let source_ids = request.source_ids;
    let query = request.query;
    let intent = request.intent;
    let k = request.k;
    let byte_budget = request.byte_budget;
    let cfg = WikiConfig::load(&registry.data)?;
    cfg.require_enabled()?;

    library_root_p(registry, wiki_id, request.project)?;
    for id in source_ids {
        library_root_p(registry, id, request.project)?;
    }
    let mut hits = Vec::new();
    let mut used_bytes = 0usize;
    let mut backfilled_passages = 0usize;
    let mut fallback_to_source = false;
    let mut fallback_reason: Option<String> = None;

    let search_sources =
        |used: &mut usize, out: &mut Vec<WikiTaggedHit>| -> Result<(), WeftonError> {
            if source_ids.is_empty() {
                return Ok(());
            }
            let req = HybridFindRequest {
                query: query.to_owned(),
                scope: FindScope::Default,
                libraries: source_ids.to_vec(),
                project: request.project.map(str::to_owned),
                k,
                byte_budget: byte_budget.saturating_sub(*used),
                mode: FindMode::Keyword,
            };
            let res = registry.hybrid_find(backend, None, None, &req)?;
            for h in res.hits {
                let root = library_root_p(registry, &h.library, request.project)?;
                if wiki_protected(registry, &root, &h.path) {
                    continue;
                }
                let Ok(bytes) = paths::read(&root, &h.path) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&bytes);
                let snippet = text
                    .lines()
                    .skip(h.line_start.saturating_sub(1) as usize)
                    .take((h.line_end - h.line_start + 1).max(0) as usize)
                    .collect::<Vec<_>>()
                    .join("\n");
                let need = snippet.len();
                if snippet.is_empty() || *used + need > byte_budget {
                    continue;
                }
                let sha = Some(sha256_hex(&bytes));
                *used += need;
                out.push(WikiTaggedHit {
                    origin: "source".into(),
                    library: h.library,
                    path: h.path,
                    line_start: h.line_start,
                    line_end: h.line_end,
                    page: None,
                    source_sha256: sha,
                    score: h.score,
                    snippet,
                });
            }
            Ok(())
        };

    if intent == QueryIntent::ExactFact {
        search_sources(&mut used_bytes, &mut hits)?;
        return Ok(WikiGuidedFindResult {
            query: query.to_owned(),
            intent,
            hits,
            backfilled_passages: 0,
            fallback_to_source: false,
            fallback_reason: None,
            bytes_used: used_bytes,
            byte_budget,
            model_calls: 0,
        });
    }

    let wiki_root = library_root_p(registry, wiki_id, request.project)?;
    let wiki_req = HybridFindRequest {
        query: query.to_owned(),
        scope: FindScope::Default,
        libraries: vec![wiki_id.to_owned()],
        project: request.project.map(str::to_owned),
        k,
        byte_budget,
        mode: FindMode::Keyword,
    };
    let wiki_res = registry.hybrid_find(backend, None, None, &wiki_req)?;
    if wiki_res.hits.is_empty() {
        fallback_to_source = true;
        fallback_reason = Some("wiki_no_hits".into());
        search_sources(&mut used_bytes, &mut hits)?;
    } else {
        let mut stale_detected = false;
        let mut seen_citations: BTreeSet<(String, String, usize, usize)> = BTreeSet::new();
        for h in wiki_res.hits {
            let page_content = paths::read(&wiki_root, &h.path)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default();
            let meta = parse_wiki_page_meta(&page_content);
            let mut valid_backfills: Vec<(SourceCitation, String)> = Vec::new();
            let mut page_stale = meta.as_ref().is_none_or(|m| m.citations.is_empty());
            if let Some(m) = &meta {
                for c in &m.citations {
                    if !source_ids.contains(&c.library) {
                        page_stale = true;
                        continue;
                    }
                    match verify_citation_p(registry, c, request.project) {
                        Ok((_, lines)) => {
                            let s = c.line_start.saturating_sub(1);
                            let e = c.line_end.min(lines.len());
                            let excerpt = if s < e {
                                lines[s..e].join("\n")
                            } else {
                                String::new()
                            };
                            valid_backfills.push((c.clone(), excerpt));
                        }
                        Err(_) => {
                            page_stale = true;
                        }
                    }
                }
            }
            if page_stale {
                stale_detected = true;
                continue;
            }
            let snippet = page_content
                .lines()
                .skip(h.line_start.saturating_sub(1) as usize)
                .take((h.line_end - h.line_start + 1).max(0) as usize)
                .collect::<Vec<_>>()
                .join("\n");
            let need = snippet.len();
            if used_bytes + need <= byte_budget {
                used_bytes += need;
                hits.push(WikiTaggedHit {
                    origin: "wiki".into(),
                    library: h.library,
                    path: h.path,
                    line_start: h.line_start,
                    line_end: h.line_end,
                    page: None,
                    source_sha256: None,
                    score: h.score,
                    snippet,
                });
            }
            for (c, excerpt) in valid_backfills {
                if backfilled_passages >= cfg.max_backfill_passages {
                    break;
                }
                let key = (c.library.clone(), c.path.clone(), c.line_start, c.line_end);
                if !seen_citations.insert(key) {
                    continue;
                }
                if used_bytes + excerpt.len() > byte_budget {
                    continue;
                }
                used_bytes += excerpt.len();
                backfilled_passages += 1;
                hits.push(WikiTaggedHit {
                    origin: "source".into(),
                    library: c.library,
                    path: c.path,
                    line_start: c.line_start as i64,
                    line_end: c.line_end as i64,
                    page: c.page,
                    source_sha256: Some(c.source_sha256),
                    score: h.score,
                    snippet: excerpt,
                });
            }
        }
        if stale_detected || hits.is_empty() || backfilled_passages == 0 {
            if backfilled_passages == 0 {
                hits.clear();
                used_bytes = 0;
            }
            fallback_to_source = true;
            fallback_reason = Some(if stale_detected {
                "cited_source_changed_or_missing".into()
            } else {
                "wiki_unbacked".into()
            });
            search_sources(&mut used_bytes, &mut hits)?;
        }
    }

    Ok(WikiGuidedFindResult {
        query: query.to_owned(),
        intent,
        hits,
        backfilled_passages,
        fallback_to_source,
        fallback_reason,
        bytes_used: used_bytes,
        byte_budget,
        model_calls: 0,
    })
}

mod lint;
pub(crate) mod paths;
mod save;
pub use lint::{
    WikiLintFinding, WikiLintReport, run_deterministic_lint, run_deterministic_lint_with_project,
};
pub use save::{
    ReusableAnswerRequest, ReusableAnswerResult, save_reusable_answer,
    save_reusable_answer_with_project,
};
