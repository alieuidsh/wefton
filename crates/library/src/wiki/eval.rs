use super::{
    QueryIntent, SourceCitation, WikiConfig, WikiDraftBatch, WikiPageProposal, apply_wiki_batch,
    init_wiki_library, run_deterministic_lint, sha256_hex, wiki_guided_find,
};
use crate::keyword::KeywordBackend;
use crate::search::{FindMode, FindScope, HybridFindRequest};
use crate::{AddRequest, Registry};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::Instant;
use wefton_foundation::core_error::WeftonError;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModeEvalMetrics {
    pub mode: String,
    pub total_queries: usize,
    pub exact_hit_at_5: f64,
    pub synthesis_hit_at_5: f64,
    pub post_update_catch_rate: f64,
    pub citation_accuracy: f64,
    pub citation_accuracy_basis: String,
    pub citation_precision: f64,
    pub source_fallback_rate: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub avg_bytes: f64,
    pub model_calls: usize,
    pub held_out_hit_at_5: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExperimentDecision {
    pub experiment: String,
    pub verdict: String,
    pub rationale: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WikiAbEvalReport {
    pub corpus_docs: usize,
    pub wiki_pages: usize,
    pub byte_budget: usize,
    pub source_only: ModeEvalMetrics,
    pub wiki_only: ModeEvalMetrics,
    pub two_layer: ModeEvalMetrics,
    pub lint_stale_detected: usize,
    pub decisions: Vec<ExperimentDecision>,
    pub held_out_queries: usize,
    pub unmeasured: Vec<String>,
    pub save_back_verified: bool,
}

struct EvalScratch(std::path::PathBuf);
impl EvalScratch {
    fn create(data: &Path) -> Result<Self, WeftonError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..1000 {
            let path = data.join(format!(
                ".wiki-eval-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(crate::error(
                        wefton_foundation::core_error::ErrorCode::IoError,
                        e.to_string(),
                    ));
                }
            }
        }
        Err(crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            "cannot allocate evaluation scratch directory",
        ))
    }
}
impl Drop for EvalScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct EvalQuery {
    query: &'static str,
    category: &'static str,
    expected_needles: &'static [&'static str],
    expected_evidence: &'static [(&'static str, &'static str)],
    intent: QueryIntent,
    held_out: bool,
}

fn percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn run_wiki_ab_eval(
    data_dir: &Path,
    backend: &dyn KeywordBackend,
) -> Result<WikiAbEvalReport, WeftonError> {
    let mut cfg = WikiConfig::load(data_dir)?;
    cfg.require_enabled()?;
    cfg.max_pages_per_batch = super::MAX_PAGES_PER_BATCH;

    let scratch = EvalScratch::create(data_dir)?;
    let eval_root = &scratch.0;
    let src_dir = eval_root.join("sources");
    let wiki_dir = eval_root.join("wiki");
    let eval_data = eval_root.join("data");
    fs::create_dir_all(&src_dir).map_err(|e| {
        crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            e.to_string(),
        )
    })?;
    fs::create_dir_all(&wiki_dir).map_err(|e| {
        crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            e.to_string(),
        )
    })?;
    fs::create_dir_all(eval_data.join("config")).map_err(|e| {
        crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            e.to_string(),
        )
    })?;
    fs::write(
        eval_data.join("config").join("wiki.json"),
        serde_json::to_string(&cfg).unwrap_or_else(|_| r#"{"enabled":true}"#.into()),
    )
    .map_err(|e| {
        crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            e.to_string(),
        )
    })?;

    let docs = [
        (
            "budget_2026.md",
            "# Budget 2026\nQuarterly latency target is 100ms.\nAnnual storage cap is 4096MB.\nexact_token_alpha_9142\n",
        ),
        (
            "policy_zh.md",
            "# 隔離政策\n繁體中文規則：所有代理執行緒必須在沙盒內啟動，禁止繞過權限邊界。\n版本鎖定號：v2026.12.19\n",
        ),
        (
            "architecture.md",
            "# Search Architecture\nHybrid search fuses SQLite FTS5 BM25 with int8 cosine vectors.\nTantivy activates above 200000 chunks.\n",
        ),
        (
            "release_notes.md",
            "# Release Notes\nInitial quota floor is 5 percent.\n",
        ),
    ];
    let mut shas = std::collections::HashMap::new();
    for (name, body) in &docs {
        fs::write(src_dir.join(name), body).map_err(|e| {
            crate::error(
                wefton_foundation::core_error::ErrorCode::IoError,
                e.to_string(),
            )
        })?;
        shas.insert(*name, sha256_hex(body.as_bytes()));
    }

    let reg = Registry::new(eval_data.clone());
    reg.add(AddRequest {
        root: src_dir.clone(),
        scope: "global".into(),
        id: Some("eval-src".into()),
        include: vec![],
        exclude: vec![],
    })?;
    reg.add(AddRequest {
        root: wiki_dir.clone(),
        scope: "global".into(),
        id: Some("eval-wiki".into()),
        include: vec![],
        exclude: vec![],
    })?;
    init_wiki_library(&reg, "eval-wiki", "wefton-architecture")?;

    let batch = WikiDraftBatch {
        batch_id: "eval-b1".into(),
        author_model: "deterministic-fixture".into(),
        approved: true,
        proposals: vec![
            WikiPageProposal {
                page_path: "index.md".into(),
                title: "Knowledge Overview".into(),
                body_markdown: "Cross-document synthesis overview linking architecture and zh-TW policy.".into(),
                citations: vec![SourceCitation {
                    library: "eval-src".into(),
                    path: "architecture.md".into(),
                    line_start: 1,
                    line_end: 3,
                    page: None,
                    source_sha256: shas["architecture.md"].clone(),
                }],
                links: vec!["retrieval_synthesis.md".into(), "quota_summary.md".into()],
            },
            WikiPageProposal {
                page_path: "retrieval_synthesis.md".into(),
                title: "Retrieval and Isolation Synthesis".into(),
                body_markdown: "Cross-source synthesis: hybrid retrieval fuses FTS5 and int8 vectors while sandbox isolation enforces permission boundaries (沙盒權限邊界與混合檢索綜整).".into(),
                citations: vec![
                    SourceCitation {
                        library: "eval-src".into(),
                        path: "architecture.md".into(),
                        line_start: 1,
                        line_end: 3,
                        page: None,
                        source_sha256: shas["architecture.md"].clone(),
                    },
                    SourceCitation {
                        library: "eval-src".into(),
                        path: "policy_zh.md".into(),
                        line_start: 1,
                        line_end: 3,
                        page: None,
                        source_sha256: shas["policy_zh.md"].clone(),
                    },
                ],
                links: vec!["index.md".into()],
            },
            WikiPageProposal {
                page_path: "quota_summary.md".into(),
                title: "Quota Policy Summary".into(),
                body_markdown: "Tier-2 quota floor summary: initial quota floor is 5 percent.".into(),
                citations: vec![SourceCitation {
                    library: "eval-src".into(),
                    path: "release_notes.md".into(),
                    line_start: 1,
                    line_end: 2,
                    page: None,
                    source_sha256: shas["release_notes.md"].clone(),
                }],
                links: vec!["index.md".into()],
            },
        ],
    };
    let applied = apply_wiki_batch(&reg, "eval-wiki", &batch)?;
    reg.index_with_backends("eval-src", Some(backend), None, true)?;
    reg.index_with_backends("eval-wiki", Some(backend), None, true)?;

    fs::write(
        src_dir.join("release_notes.md"),
        "# Release Notes\nUpdated quota floor is 12 percent after team decision.\n",
    )
    .map_err(|e| {
        crate::error(
            wefton_foundation::core_error::ErrorCode::IoError,
            e.to_string(),
        )
    })?;
    reg.index_with_backends("eval-src", Some(backend), None, true)?;
    let lint = run_deterministic_lint(&reg, "eval-wiki")?;
    let lint_stale = lint
        .findings
        .iter()
        .filter(|f| f.kind == "stale_source")
        .count();

    let queries = [
        EvalQuery {
            query: "exact_token_alpha_9142",
            category: "exact",
            expected_needles: &["exact_token_alpha_9142"],
            expected_evidence: &[("budget_2026.md", "exact_token_alpha_9142")],
            intent: QueryIntent::ExactFact,
            held_out: false,
        },
        EvalQuery {
            query: "4096MB storage cap",
            category: "exact",
            expected_needles: &["4096MB"],
            expected_evidence: &[("budget_2026.md", "4096MB")],
            intent: QueryIntent::ExactFact,
            held_out: false,
        },
        EvalQuery {
            query: "v2026.12.19 版本鎖定",
            category: "exact",
            expected_needles: &["v2026.12.19"],
            expected_evidence: &[("policy_zh.md", "v2026.12.19")],
            intent: QueryIntent::ExactFact,
            held_out: false,
        },
        EvalQuery {
            query: "200000 chunks Tantivy",
            category: "exact",
            expected_needles: &["200000"],
            expected_evidence: &[("architecture.md", "200000 chunks")],
            intent: QueryIntent::ExactFact,
            held_out: false,
        },
        EvalQuery {
            query: "hybrid retrieval sandbox isolation synthesis",
            category: "synthesis",
            expected_needles: &["hybrid", "沙盒"],
            expected_evidence: &[
                ("architecture.md", "Hybrid search fuses"),
                ("policy_zh.md", "沙盒內啟動"),
            ],
            intent: QueryIntent::Synthesis,
            held_out: false,
        },
        EvalQuery {
            query: "沙盒權限邊界 混合檢索綜整",
            category: "synthesis",
            expected_needles: &["hybrid", "沙盒"],
            expected_evidence: &[
                ("architecture.md", "Hybrid search fuses"),
                ("policy_zh.md", "沙盒內啟動"),
            ],
            intent: QueryIntent::Synthesis,
            held_out: false,
        },
        EvalQuery {
            query: "quota floor percent",
            category: "post_update",
            expected_needles: &["12 percent"],
            expected_evidence: &[("release_notes.md", "12 percent")],
            intent: QueryIntent::Synthesis,
            held_out: false,
        },
        EvalQuery {
            query: "annual capacity in megabytes",
            category: "exact",
            expected_needles: &["4096MB"],
            expected_evidence: &[("budget_2026.md", "4096MB")],
            intent: QueryIntent::ExactFact,
            held_out: true,
        },
        EvalQuery {
            query: "team decision changed quota",
            category: "post_update",
            expected_needles: &["12 percent"],
            expected_evidence: &[("release_notes.md", "12 percent")],
            intent: QueryIntent::Synthesis,
            held_out: true,
        },
    ];

    let byte_budget = 4000usize;
    let source_ids = vec!["eval-src".to_owned()];

    let eval_mode = |mode_name: &str| -> Result<ModeEvalMetrics, WeftonError> {
        let mut exact_ok = 0usize;
        let mut exact_n = 0usize;
        let mut syn_ok = 0usize;
        let mut syn_n = 0usize;
        let mut upd_ok = 0usize;
        let mut upd_n = 0usize;
        let mut cite_ok = 0usize;
        let mut presented_evidence = 0usize;
        let mut verified_evidence = 0usize;
        let mut held_out_hits = 0usize;
        let mut held_out_n = 0usize;
        let mut fallbacks = 0usize;
        let mut total_bytes = 0usize;
        let mut lats = Vec::with_capacity(queries.len());

        for q in &queries {
            let t0 = Instant::now();
            let (combined_text, evidence, used, did_fallback) = match mode_name {
                "source_only" => {
                    let req = HybridFindRequest {
                        query: q.query.into(),
                        scope: FindScope::All,
                        libraries: source_ids.clone(),
                        project: None,
                        k: 5,
                        byte_budget,
                        mode: FindMode::Keyword,
                    };
                    let res = reg.hybrid_find(backend, None, None, &req)?;
                    let txt: String = res
                        .hits
                        .iter()
                        .map(|h| h.snippet.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let bytes: usize = res.hits.iter().map(|h| h.snippet.len()).sum();
                    let evidence = res
                        .hits
                        .iter()
                        .filter_map(|h| {
                            let bytes = fs::read(src_dir.join(&h.path)).ok()?;
                            let live = String::from_utf8_lossy(&bytes);
                            let excerpt = live
                                .lines()
                                .skip(h.line_start.saturating_sub(1) as usize)
                                .take((h.line_end - h.line_start + 1).max(0) as usize)
                                .collect::<Vec<_>>()
                                .join("\n");
                            (!h.snippet.trim().is_empty() && excerpt.contains(h.snippet.trim()))
                                .then_some((h.path.clone(), h.snippet.clone()))
                        })
                        .collect::<Vec<_>>();
                    (txt, evidence, bytes, false)
                }
                "wiki_only" => {
                    let req = HybridFindRequest {
                        query: q.query.into(),
                        scope: FindScope::All,
                        libraries: vec!["eval-wiki".into()],
                        project: None,
                        k: 5,
                        byte_budget,
                        mode: FindMode::Keyword,
                    };
                    let res = reg.hybrid_find(backend, None, None, &req)?;
                    let txt: String = res
                        .hits
                        .iter()
                        .map(|h| h.snippet.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let bytes: usize = res.hits.iter().map(|h| h.snippet.len()).sum();
                    let evidence = res
                        .hits
                        .iter()
                        .flat_map(|h| {
                            fs::read_to_string(wiki_dir.join(&h.path))
                                .ok()
                                .and_then(|page| super::parse_wiki_page_meta(&page))
                                .map(|meta| {
                                    meta.citations
                                        .into_iter()
                                        .filter_map(|c| {
                                            if c.library != "eval-src" {
                                                return None;
                                            }
                                            let (_, lines) =
                                                super::verify_citation(&reg, &c).ok()?;
                                            Some((
                                                c.path,
                                                lines[c.line_start - 1..c.line_end].join("\n"),
                                            ))
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default()
                        })
                        .collect::<Vec<_>>();
                    (txt, evidence, bytes, false)
                }
                _ => {
                    let res = wiki_guided_find(
                        &reg,
                        backend,
                        &super::WikiGuidedFindRequest {
                            wiki_id: "eval-wiki",
                            source_ids: &source_ids,
                            query: q.query,
                            intent: q.intent,
                            k: 5,
                            byte_budget,
                            project: None,
                        },
                    )?;
                    let txt: String = res
                        .hits
                        .iter()
                        .map(|h| h.snippet.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let evidence = res
                        .hits
                        .iter()
                        .filter(|h| h.origin == "source" && h.library == "eval-src")
                        .filter_map(|h| {
                            let bytes = fs::read(src_dir.join(&h.path)).ok()?;
                            if h.source_sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
                                return None;
                            }
                            let live = String::from_utf8_lossy(&bytes);
                            let excerpt = live
                                .lines()
                                .skip(h.line_start.saturating_sub(1) as usize)
                                .take((h.line_end - h.line_start + 1).max(0) as usize)
                                .collect::<Vec<_>>()
                                .join("\n");
                            (excerpt.trim() == h.snippet.trim())
                                .then_some((h.path.clone(), excerpt))
                        })
                        .collect::<Vec<_>>();
                    (txt, evidence, res.bytes_used, res.fallback_to_source)
                }
            };
            lats.push(t0.elapsed().as_secs_f64() * 1000.0);
            total_bytes += used;
            if did_fallback {
                fallbacks += 1;
            }
            let lower = combined_text.to_lowercase();
            presented_evidence += evidence.len();
            verified_evidence += evidence
                .iter()
                .filter(|(path, excerpt)| {
                    q.expected_evidence.iter().any(|(source, passage)| {
                        path == source && excerpt.to_lowercase().contains(&passage.to_lowercase())
                    })
                })
                .count();
            let supported = q.expected_evidence.iter().all(|(source, passage)| {
                evidence.iter().any(|(path, excerpt)| {
                    path == source && excerpt.to_lowercase().contains(&passage.to_lowercase())
                })
            });
            let hit = supported
                && q.expected_needles
                    .iter()
                    .all(|needle| lower.contains(&needle.to_lowercase()));
            if hit {
                cite_ok += 1;
            }
            if q.held_out {
                held_out_n += 1;
                if hit {
                    held_out_hits += 1;
                }
                continue;
            }
            match q.category {
                "exact" => {
                    exact_n += 1;
                    if hit {
                        exact_ok += 1;
                    }
                }
                "synthesis" => {
                    syn_n += 1;
                    if hit {
                        syn_ok += 1;
                    }
                }
                "post_update" => {
                    upd_n += 1;
                    if hit {
                        upd_ok += 1;
                    }
                }
                _ => {}
            }
        }
        lats.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Ok(ModeEvalMetrics {
            mode: mode_name.to_owned(),
            total_queries: queries.len(),
            exact_hit_at_5: if exact_n == 0 {
                0.0
            } else {
                exact_ok as f64 / exact_n as f64
            },
            synthesis_hit_at_5: if syn_n == 0 {
                0.0
            } else {
                syn_ok as f64 / syn_n as f64
            },
            post_update_catch_rate: if upd_n == 0 {
                0.0
            } else {
                upd_ok as f64 / upd_n as f64
            },
            citation_accuracy: cite_ok as f64 / queries.len() as f64,
            citation_accuracy_basis: "fraction of questions whose answer and all expected source passages are verified; not citation precision".into(),
            citation_precision: if presented_evidence == 0 {
                0.0
            } else {
                verified_evidence as f64 / presented_evidence as f64
            },
            source_fallback_rate: fallbacks as f64 / queries.len() as f64,
            p50_ms: percentile(&lats, 0.50),
            p95_ms: percentile(&lats, 0.95),
            avg_bytes: total_bytes as f64 / queries.len() as f64,
            model_calls: 0,
            held_out_hit_at_5: if held_out_n == 0 { 0.0 } else { held_out_hits as f64 / held_out_n as f64 },
        })
    };

    let source_only = eval_mode("source_only")?;
    let wiki_only = eval_mode("wiki_only")?;
    let two_layer = eval_mode("two_layer")?;

    let saved_path = wiki_dir.join("saved_answer.md");
    let absent_before_save = !saved_path.exists();
    let save = super::save_reusable_answer(
        &reg,
        "eval-wiki",
        &super::ReusableAnswerRequest {
            page_path: "saved_answer.md".into(),
            title: "Storage answer".into(),
            question: "What is the annual storage cap?".into(),
            answer_markdown: "The annual storage cap is 4096MB.".into(),
            date: "2026-12-19".into(),
            author_model: "deterministic-fixture".into(),
            supersedes: None,
            citations: vec![SourceCitation {
                library: "eval-src".into(),
                path: "budget_2026.md".into(),
                line_start: 1,
                line_end: 3,
                page: None,
                source_sha256: shas["budget_2026.md"].clone(),
            }],
        },
    )?;
    let saved = fs::read_to_string(&saved_path)
        .ok()
        .and_then(|page| super::parse_wiki_page_meta(&page));
    let save_back_verified = absent_before_save
        && save.derived
        && !save.auto_promoted_to_rules
        && saved.is_some_and(|meta| {
            meta.derived
                && meta.citations.len() == 1
                && super::verify_citation(&reg, &meta.citations[0]).is_ok()
        });

    let decisions = [
        "Exp 1: Independent Summary Library (獨立摘要庫)",
        "Exp 2: Summary Navigation, Source as Evidence (摘要導覽、原文作證)",
        "Exp 3: Deterministic Lint (確定式 lint)",
        "Exp 4: Explicit Answer Save-Back (只回存值得重用的答案)",
        "Exp 5: Controlled A/B Measurement Harness (先量是否值得擴大)",
    ].into_iter().map(|experiment| ExperimentDecision {
        experiment: experiment.into(),
        verdict: "needs evidence".into(),
        rationale: "Fixture measurements do not establish real-world cost, quota, review effort, or amortized ingest and lint costs; save-back workload has not been measured here. / 此測試未量測實際費用、額度、審查工作量或攤銷成本，也未量測回存。".into(),
    }).collect();

    Ok(WikiAbEvalReport {
        corpus_docs: docs.len(),
        wiki_pages: applied.applied_pages.len(),
        byte_budget,
        source_only,
        wiki_only,
        two_layer,
        lint_stale_detected: lint_stale,
        decisions,
        held_out_queries: queries.iter().filter(|q| q.held_out).count(),
        save_back_verified,
        unmeasured: [
            "cost",
            "quota",
            "review",
            "amortized_ingest_lint",
            "save_back",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    })
}
