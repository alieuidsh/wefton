use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReusableAnswerRequest {
    pub page_path: String,
    pub title: String,
    pub question: String,
    pub answer_markdown: String,
    pub date: String,
    pub author_model: String,
    #[serde(default)]
    pub supersedes: Option<String>,
    pub citations: Vec<SourceCitation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReusableAnswerResult {
    pub page_path: String,
    pub derived: bool,
    pub auto_promoted_to_rules: bool,
    pub experience_table_active: bool,
    pub supersedes: Option<String>,
    pub model_calls: usize,
}

pub fn save_reusable_answer(
    registry: &Registry,
    wiki_id: &str,
    req: &ReusableAnswerRequest,
) -> Result<ReusableAnswerResult, WeftonError> {
    save_reusable_answer_with_project(registry, wiki_id, req, None)
}

pub fn save_reusable_answer_with_project(
    registry: &Registry,
    wiki_id: &str,
    req: &ReusableAnswerRequest,
    project: Option<&str>,
) -> Result<ReusableAnswerResult, WeftonError> {
    let cfg = WikiConfig::load(&registry.data)?;
    cfg.require_enabled()?;
    let wiki_root = library_root_p(registry, wiki_id, project)?;
    if !is_wiki_library(&wiki_root) {
        return Err(bilingual(
            ErrorCode::Forbidden,
            "wiki_library_required",
            "save-back must target a dedicated wiki library, never a source library",
            "回答回存必須寫入獨立摘要庫，禁止寫入原文資料庫",
        ));
    }
    let _lock = paths::writer_lock(&wiki_root)?;
    let rel = validate_rel_md_path(&req.page_path)?;
    if req.question.trim().is_empty() || req.citations.is_empty() {
        return Err(bilingual(
            ErrorCode::InvalidInput,
            "wiki_answer_evidence_required",
            "reusable answer requires a non-empty question and at least one verified citation",
            "可重用回答必須包含問題與至少一筆可驗證來源引用",
        ));
    }
    for c in &req.citations {
        if let Err((reason, detail)) = verify_citation_p(registry, c, project) {
            return Err(bilingual(
                ErrorCode::Conflict,
                &reason,
                &detail,
                &format!("來源引用驗證失敗：{detail}"),
            ));
        }
    }
    let meta = WikiPageMeta {
        title: req.title.clone(),
        batch_id: format!("save-{}", now_epoch_secs()),
        author_model: req.author_model.clone(),
        derived: true,
        question: Some(req.question.clone()),
        date: Some(req.date.clone()),
        supersedes: req.supersedes.clone(),
        citations: req.citations.clone(),
        links: Vec::new(),
    };
    let body = format!(
        "**Question:** {}\n**Date:** {}\n{}\n\n{}",
        req.question.trim(),
        req.date.trim(),
        req.supersedes
            .as_deref()
            .map(|s| format!("**Supersedes:** `{s}`"))
            .unwrap_or_else(|| "**Supersedes:** none".into()),
        req.answer_markdown.trim()
    );
    let content = render_wiki_markdown(&meta, &body);
    paths::write_page(&wiki_root, &rel, content.as_bytes())?;

    append_audit(
        &wiki_root,
        &json!({
            "kind": "save_reusable_answer",
            "page_path": req.page_path,
            "question": req.question,
            "date": req.date,
            "author_model": req.author_model,
            "supersedes": req.supersedes,
            "derived": true,
            "auto_promoted_to_rules": false,
            "experience_table_active": false,
            "ts_s": now_epoch_secs(),
        }),
    )?;

    Ok(ReusableAnswerResult {
        page_path: req.page_path.clone(),
        derived: true,
        auto_promoted_to_rules: false,
        experience_table_active: false,
        supersedes: req.supersedes.clone(),
        model_calls: 0,
    })
}
