use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiLintFinding {
    pub kind: String,
    pub wiki_page: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WikiLintReport {
    pub wiki_id: String,
    pub pages_scanned: usize,
    pub pages_modified: usize,
    pub model_calls: usize,
    pub findings: Vec<WikiLintFinding>,
    pub conflict_candidates: Vec<(String, String, String)>,
}

fn collect_md_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(p);
            } else if kind.is_file() && p.extension().is_some_and(|e| e == "md") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn extract_numbers(text: &str) -> BTreeSet<String> {
    let mut nums = BTreeSet::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() || (ch == '.' && !cur.is_empty()) {
            cur.push(ch);
        } else if !cur.is_empty() {
            nums.insert(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        nums.insert(cur);
    }
    nums
}

pub fn run_deterministic_lint(
    registry: &Registry,
    wiki_id: &str,
) -> Result<WikiLintReport, WeftonError> {
    run_deterministic_lint_with_project(registry, wiki_id, None)
}

pub fn run_deterministic_lint_with_project(
    registry: &Registry,
    wiki_id: &str,
    project: Option<&str>,
) -> Result<WikiLintReport, WeftonError> {
    let cfg = WikiConfig::load(&registry.data)?;
    cfg.require_enabled()?;
    let wiki_root = library_root_p(registry, wiki_id, project)?;
    if !is_wiki_library(&wiki_root) {
        return Err(bilingual(
            ErrorCode::InvalidInput,
            "wiki_library_required",
            "target library is not a wiki summary library",
            "目標資料庫並非獨立摘要庫",
        ));
    }

    let files = collect_md_files(&wiki_root);
    let mut findings = Vec::new();
    let mut incoming_links: HashMap<String, usize> = HashMap::new();
    let mut pages_by_source: BTreeMap<String, Vec<(String, BTreeSet<String>)>> = BTreeMap::new();
    let mut all_pages: Vec<String> = Vec::new();

    for file in &files {
        let rel = file
            .strip_prefix(&wiki_root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        all_pages.push(rel.clone());
        let content = paths::read(&wiki_root, &rel)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let Some(meta) = parse_wiki_page_meta(&content) else {
            findings.push(WikiLintFinding {
                kind: "missing_metadata".into(),
                wiki_page: rel,
                detail: "wiki page lacks structured wefton_wiki_meta header".into(),
                source_ref: None,
                recorded_sha256: None,
                live_sha256: None,
            });
            continue;
        };
        for target in &meta.links {
            *incoming_links.entry(target.clone()).or_insert(0) += 1;
        }
        let body_nums = extract_numbers(&content);
        for c in &meta.citations {
            let src_ref = format!("{}:{}", c.library, c.path);
            pages_by_source
                .entry(src_ref.clone())
                .or_default()
                .push((rel.clone(), body_nums.clone()));
            match library_root_p(registry, &c.library, project) {
                Err(_) => {
                    findings.push(WikiLintFinding {
                        kind: "missing_source".into(),
                        wiki_page: rel.clone(),
                        detail: format!("cited library `{}` does not exist", c.library),
                        source_ref: Some(src_ref),
                        recorded_sha256: Some(c.source_sha256.clone()),
                        live_sha256: None,
                    });
                }
                Ok(sroot) => {
                    let bytes = paths::read(&sroot, &c.path).ok();
                    match bytes {
                        None => {
                            findings.push(WikiLintFinding {
                                kind: "missing_source".into(),
                                wiki_page: rel.clone(),
                                detail: format!("cited source file `{}` is missing", c.path),
                                source_ref: Some(src_ref),
                                recorded_sha256: Some(c.source_sha256.clone()),
                                live_sha256: None,
                            });
                        }
                        Some(bytes) => {
                            let live_sha = sha256_hex(&bytes);
                            if !live_sha.eq_ignore_ascii_case(&c.source_sha256) {
                                findings.push(WikiLintFinding {
                                    kind: "stale_source".into(),
                                    wiki_page: rel.clone(),
                                    detail: format!(
                                        "cited source `{}` changed since summary was authored",
                                        c.path
                                    ),
                                    source_ref: Some(src_ref),
                                    recorded_sha256: Some(c.source_sha256.clone()),
                                    live_sha256: Some(live_sha),
                                });
                            } else {
                                let line_count = String::from_utf8_lossy(&bytes).lines().count();
                                if c.line_start == 0
                                    || c.line_end < c.line_start
                                    || c.line_end > line_count
                                {
                                    findings.push(WikiLintFinding {
                                        kind: "broken_citation".into(),
                                        wiki_page: rel.clone(),
                                        detail: format!(
                                            "line range L{}-L{} exceeds {} lines in `{}`",
                                            c.line_start, c.line_end, line_count, c.path
                                        ),
                                        source_ref: Some(src_ref),
                                        recorded_sha256: Some(c.source_sha256.clone()),
                                        live_sha256: Some(live_sha),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if all_pages.len() > 1 {
        for page in &all_pages {
            if page == "index.md" {
                continue;
            }
            if incoming_links.get(page).copied().unwrap_or(0) == 0 {
                findings.push(WikiLintFinding {
                    kind: "orphan_page".into(),
                    wiki_page: page.clone(),
                    detail: "page has no incoming links from other wiki pages".into(),
                    source_ref: None,
                    recorded_sha256: None,
                    live_sha256: None,
                });
            }
        }
    }

    let mut conflict_candidates = Vec::new();
    for (src_ref, pages) in pages_by_source {
        if pages.len() < 2 {
            continue;
        }
        for i in 0..pages.len() {
            for j in (i + 1)..pages.len() {
                if conflict_candidates.len() >= MAX_CONFLICT_CANDIDATES {
                    break;
                }
                if pages[i].0 != pages[j].0 && pages[i].1 != pages[j].1 {
                    conflict_candidates.push((
                        pages[i].0.clone(),
                        pages[j].0.clone(),
                        src_ref.clone(),
                    ));
                }
            }
        }
    }

    Ok(WikiLintReport {
        wiki_id: wiki_id.to_owned(),
        pages_scanned: files.len(),
        pages_modified: 0,
        model_calls: 0,
        findings,
        conflict_candidates,
    })
}
