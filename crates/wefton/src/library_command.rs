use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_library::embed::{Embedder, VectorIndexCache};
use wefton_library::search::{
    DEFAULT_BYTE_BUDGET, DEFAULT_K, FindMode, FindScope, HybridFindRequest,
};
use wefton_state_ports::store::StoredRecord;

static VECTOR_CACHE: OnceLock<Mutex<VectorIndexCache>> = OnceLock::new();

fn vector_cache() -> &'static Mutex<VectorIndexCache> {
    VECTOR_CACHE.get_or_init(|| Mutex::new(VectorIndexCache::new()))
}

pub fn vector_cache_loads() -> u64 {
    vector_cache()
        .lock()
        .map(|guard| guard.load_count())
        .unwrap_or(0)
}

fn error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}
fn value(v: &JsonValue) -> serde_json::Value {
    match v {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(b) => (*b).into(),
        JsonValue::String(s) => s.clone().into(),
        JsonValue::Number(JsonNumber::Signed(n)) => (*n).into(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => (*n).into(),
        JsonValue::Number(JsonNumber::Float(n)) => serde_json::json!(n),
        JsonValue::Array(a) => a.iter().map(value).collect(),
        JsonValue::Object(o) => o.iter().map(|(k, v)| (k.clone(), value(v))).collect(),
    }
}
fn record(r: StoredRecord) -> serde_json::Value {
    let mut fields: serde_json::Map<String, serde_json::Value> = r
        .fields
        .iter()
        .map(|(k, v)| (k.clone(), value(v)))
        .collect();
    fields.insert("id".into(), r.id.into());
    fields.into()
}
fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]
        .into(),
    }
}
/// What was downloaded (or could not be) is part of the command's answer.
fn add_part_notes(out: &mut serde_json::Value) {
    let notes = wefton_library::parts::take_notes();
    if let Some(object) = out.as_object_mut()
        && !notes.is_empty()
    {
        object.insert("parts".into(), notes.into());
    }
}

/// The `find` options the docs-query channel cannot carry: the host
/// answers the default scope with its own budget, so anything narrower is
/// refused in a turn rather than silently widened or dropped.
fn sandbox_find_refusal(
    scope: &FindScope,
    limit: Option<usize>,
    byte_budget: Option<usize>,
) -> Option<WeftonError> {
    if !matches!(scope, FindScope::Default) {
        return Some(bilingual(
            ErrorCode::InvalidInput,
            "library_scope_sandbox",
            "inside a turn, library find answers the default scope only; run other scopes on the host",
            "在回合內，library find 只回答預設範圍；其他範圍請在主機上執行",
        ));
    }
    if limit.is_some() {
        return Some(bilingual(
            ErrorCode::InvalidInput,
            "library_limit_sandbox",
            "inside a turn, library find uses the channel budget; --limit runs on the host only",
            "在回合內，library find 使用通道預算；--limit 只能在主機上使用",
        ));
    }
    if byte_budget.is_some() {
        return Some(bilingual(
            ErrorCode::InvalidInput,
            "library_byte_budget_sandbox",
            "inside a turn, library find uses the channel budget; --byte-budget runs on the host only",
            "在回合內，library find 使用通道預算；--byte-budget 只能在主機上使用",
        ));
    }
    None
}

/// The documented default `{query, results}` shape rebuilt from a channel
/// answer: the channel speaks structured, so the sandbox narrows each
/// hit to the legacy fields instead of changing shape inside a turn.
fn legacy_find_answer(query: &str, value: &serde_json::Value) -> serde_json::Value {
    let results: Vec<serde_json::Value> = value["hits"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|hit| {
            serde_json::json!({
                "library": hit["library"],
                "scope": hit["scope"],
                "path": hit["path"],
                "heading_path": hit["heading_path"],
                "line_start": hit["line_start"],
                "line_end": hit["line_end"],
                "score": hit["score"],
                "similarity": hit["similarity"],
                "snippet": hit["snippet"],
            })
        })
        .collect();
    let mut root = serde_json::Map::new();
    root.insert("query".into(), serde_json::json!(query));
    root.insert("results".into(), serde_json::Value::Array(results));
    if let Some(notice) = value.get("notice") {
        root.insert("notice".into(), notice.clone());
    }
    serde_json::Value::Object(root)
}
fn execute(
    argv: &[String],
    context: &GlobalContext,
    embedder: Option<&dyn Embedder>,
) -> Result<serde_json::Value, WeftonError> {
    let mut root = None;
    let mut scope = None;
    let mut id = None;
    let mut project = None;
    let mut max_model_turns = None;
    let mut include = Vec::new();
    let mut exclude = Vec::new();
    let mut query: Option<String> = None;
    let mut query_words: Vec<String> = Vec::new();
    let mut libraries: Vec<String> = Vec::new();
    let mut limit: Option<usize> = None;
    let mut byte_budget: Option<usize> = None;
    let mut mode: Option<FindMode> = None;
    let mut no_embed = false;
    let mut retry_failed = false;
    let mut show_skipped = false;
    let mut hybrid_flags = false;
    let mut structured_flag = false;
    let command = argv.get(1).map(String::as_str).unwrap_or("");
    if command == "wiki" {
        return execute_wiki(&argv[2..], context);
    }
    let route = match command {
        "add" => flags::LIBRARY_ADD,
        "find" => flags::LIBRARY_FIND,
        "index" => flags::LIBRARY_INDEX,
        "remove" => flags::LIBRARY_REMOVE,
        "list" => flags::LIBRARY_LIST,
        "status" => flags::LIBRARY_STATUS,
        _ => &[],
    };
    let mut args = argv.iter().skip(2);
    while let Some(arg) = args.next() {
        if arg == "--json" || arg == "--wefton-index-child" {
            continue;
        }
        if let Some(flag) = arg
            .strip_prefix("--")
            .and_then(|name| flags::find(route, name))
            && flag.value.is_none()
        {
            match flag.name {
                "no-embed" => no_embed = true,
                "retry-failed" => retry_failed = true,
                "show-skipped" => show_skipped = true,
                "structured" => structured_flag = true,
                _ => {
                    return Err(bilingual(
                        ErrorCode::InvalidInput,
                        "library_option_unknown",
                        "unknown library option",
                        "未知的知識庫選項",
                    ));
                }
            }
            continue;
        }
        if arg.starts_with("--data-dir=") {
            continue;
        }
        if arg == "--data-dir" {
            args.next().ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "data_dir_required",
                    "missing data directory",
                    "缺少資料目錄",
                )
            })?;
            continue;
        }
        if !arg.starts_with('-') && (command == "remove" || command == "index") && id.is_none() {
            id = Some(arg.clone());
            continue;
        }
        if !arg.starts_with('-') && command == "find" {
            query_words.push(arg.clone());
            continue;
        }
        if !arg.starts_with('-') && command == "status" && libraries.is_empty() {
            libraries.push(arg.clone());
            continue;
        }
        let v = args
            .next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "option_value_required",
                    "option needs a value",
                    "選項需要值",
                )
            })?
            .clone();
        if command == "find" {
            match arg.as_str() {
                "--scope" => {
                    scope = Some(v);
                    hybrid_flags = true;
                    continue;
                }
                "--mode" => {
                    mode = Some(FindMode::parse(&v)?);
                    hybrid_flags = true;
                    continue;
                }
                "--k" => {
                    // `--k` is an exact alias of `--limit`: same limit
                    // effect and same output shape. Only `--structured`
                    // (or an explicit scope/mode/byte-budget request)
                    // selects the structured result.
                    limit = Some(v.parse::<usize>().map_err(|_| {
                        bilingual(
                            ErrorCode::InvalidInput,
                            "k_invalid",
                            "k must be a non-negative integer",
                            "k 必須是非負整數",
                        )
                    })?);
                    continue;
                }
                "--byte-budget" => {
                    byte_budget = Some(v.parse::<usize>().map_err(|_| {
                        bilingual(
                            ErrorCode::InvalidInput,
                            "byte_budget_invalid",
                            "byte-budget must be a non-negative integer",
                            "位元組上限必須是非負整數",
                        )
                    })?);
                    hybrid_flags = true;
                    continue;
                }
                _ => {}
            }
        }
        let flag = arg
            .strip_prefix("--")
            .and_then(|name| flags::find(route, name))
            .ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "library_option_unknown",
                    "unknown library option",
                    "未知的知識庫選項",
                )
            })?;
        let v = if flag.value == Some("path") {
            crate::context_defaults::translate_cli_path(&v)?
        } else {
            v
        };
        match flag.name {
            "root" => root = Some(v),
            "scope" => scope = Some(v),
            "id" if command == "add" => id = Some(v),
            "project" => project = Some(v),
            "include" => include.push(v),
            "max-model-turns" => {
                max_model_turns = Some(v.parse::<u64>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "max_model_turns_invalid",
                        "max-model-turns must be a non-negative integer",
                        "max-model-turns 必須是非負整數",
                    )
                })?);
            }
            "exclude" => exclude.push(v),
            "query" => query = Some(v),
            "library" => libraries.push(v),
            "id" if command == "status" => libraries.push(v),
            "limit" => {
                limit = Some(v.parse::<usize>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "limit_invalid",
                        "limit must be a non-negative integer",
                        "上限必須是非負整數",
                    )
                })?);
            }
            _ => {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "library_option_unknown",
                    "unknown library option",
                    "未知的知識庫選項",
                ));
            }
        }
    }
    if matches!(command, "index" | "find") {
        crate::library_parts::allow_downloads();
    }
    let registry = wefton_library::Registry::new(context.data_dir.clone());
    match command {
        "add" => {
            let root = root.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "root_required",
                    "--root is required",
                    "需要 --root",
                )
            })?;
            let cwd = std::env::current_dir().map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            let root = wefton_library::absolute(&cwd, &PathBuf::from(root));
            if !root.is_dir() {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "root_not_directory",
                    "root must be an existing directory",
                    "根目錄必須是已存在的目錄",
                ));
            }
            let scope = match scope {
                Some(s) => s,
                None => crate::context_defaults::project_or_tie(project.as_deref(), context)?
                    .map_or_else(|| "global".into(), |p| format!("project:{p}")),
            };
            Ok(record(registry.add(wefton_library::AddRequest {
                root,
                scope,
                id,
                include,
                exclude,
            })?))
        }
        "list" => Ok(serde_json::json!({
            "libraries": registry
                .list(scope.as_deref())?
                .into_iter()
                .map(|r| {
                    let mut out = record(r);
                    if let Some(obj) = out.as_object_mut() {
                        // Protected names wait for `--show-skipped` here
                        // too; broken names stay visible.
                        if let Some(serde_json::Value::Array(rows)) = obj.remove("skipped_paths") {
                            let shown: Vec<serde_json::Value> = if show_skipped {
                                rows
                            } else {
                                rows.into_iter()
                                    .filter(|row| {
                                        row.get("reason")
                                            .and_then(serde_json::Value::as_str)
                                            .is_some_and(|reason| {
                                                !wefton_library::skips::is_protection(reason)
                                            })
                                    })
                                    .collect()
                            };
                            obj.insert("skipped".into(), serde_json::Value::Array(shown));
                        }
                    }
                    out
                })
                .collect::<Vec<_>>()
        })),
        "index" => {
            let id = id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "library_id_required",
                    "library id is required",
                    "需要資料庫編號",
                )
            })?;
            let index_lock = registry.lock_index(&id)?;
            let mut out = registry
                .index_with_backends_locked(
                    &id,
                    &index_lock,
                    Some(&keyword_backend()),
                    embedder,
                    no_embed,
                )?
                .json();
            if let Ok(records) = registry.list(None)
                && let Some(rec) = records.into_iter().find(|r| r.id == id)
                && let Some(wefton_foundation::core_error::JsonValue::String(lib_root)) =
                    rec.fields.get("root")
            {
                let runtime =
                    crate::app_entry::tier2_runtime::AppTier2Runtime::new(context.data_dir.clone())
                        .with_policy(send_policy(context, &id, &rec, max_model_turns));
                match crate::app_entry::tier2_runtime::run_library_tier2_pass_if_needed_locked(
                    &context.data_dir,
                    &id,
                    std::path::Path::new(lib_root),
                    None,
                    Some(&runtime),
                    None,
                    if no_embed { None } else { embedder },
                    &index_lock,
                ) {
                    Ok(Some(tier2_summary)) => {
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert("tier2".into(), tier2_summary.json());
                        }
                    }
                    Ok(None) => {}
                    Err(err) if wefton_foundation::core_error::is_schema_write_refusal(&err) => {
                        return Err(err);
                    }
                    Err(err) => {
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert(
                                "tier2".into(),
                                serde_json::json!({"notices": ["tier2_failed"], "error": err.message}),
                            );
                        }
                    }
                }
                let waiting = out
                    .pointer("/tier2/vendors")
                    .and_then(serde_json::Value::as_object)
                    .map_or(0, |vendors| {
                        vendors.values().filter_map(|v| v["pending"].as_u64()).sum()
                    });
                if let Some(numbers) = runtime.report(waiting)
                    && let Some(tier2) = out
                        .get_mut("tier2")
                        .and_then(serde_json::Value::as_object_mut)
                {
                    tier2.insert("turns".into(), numbers);
                }
                // Media round trip: embed pending media chunks through the
                // media child of this same executable and report per-item
                // outcomes in the index JSON.
                if !no_embed && let Ok(program) = std::env::current_exe() {
                    let spec = wefton_library::media::ChildLaunchSpec {
                        program,
                        args: vec![
                            "__media-child".into(),
                            "--data-dir".into(),
                            context.data_dir.to_string_lossy().into_owned(),
                        ],
                        envs: Vec::new(),
                        item_timeout: wefton_library::media::DEFAULT_ITEM_TIMEOUT,
                    };
                    if retry_failed {
                        wefton_library::media::forget_media_failures(&registry, &id)?;
                    }
                    let media = wefton_library::media::index_media_if_any_locked(
                        &registry,
                        &id,
                        &index_lock,
                        &spec,
                        10_000,
                    );
                    if let Err(err) = &media
                        && wefton_foundation::core_error::is_schema_write_refusal(err)
                    {
                        return Err(err.clone());
                    }
                    if let Ok(Some(stats)) = media
                        && let Some(obj) = out.as_object_mut()
                    {
                        let skipped: Vec<serde_json::Value> = stats
                            .skipped
                            .iter()
                            .map(|(p, reason)| {
                                let (en, zh) =
                                    wefton_library::media::media_error_bilingual(reason);
                                serde_json::json!({"path": p, "reason": reason, "reason_en": en, "reason_zh_tw": zh})
                            })
                            .collect();
                        obj.insert(
                            "media".into(),
                            serde_json::json!({"embedded": stats.embedded, "remaining": stats.remaining, "skipped": skipped, "paused": stats.paused}),
                        );
                    }
                }
            }
            drop(index_lock);
            if !show_skipped && let Some(obj) = out.as_object_mut() {
                // Broken or unreadable names stay visible. Only names
                // hidden for protection wait for the flag.
                if let Some(serde_json::Value::Array(rows)) = obj.get_mut("skipped") {
                    rows.retain(|row| {
                        row.get("reason")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|r| !wefton_library::skips::is_protection(r))
                    });
                }
            }
            add_part_notes(&mut out);
            Ok(out)
        }
        "remove" => {
            let id = id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "library_id_required",
                    "library id is required",
                    "需要資料庫編號",
                )
            })?;
            registry.remove(&id)?;
            Ok(serde_json::json!({"removed": id}))
        }
        "find" => {
            let structured = hybrid_flags || structured_flag;
            let text = query.unwrap_or_else(|| query_words.join(" "));
            let effective = project
                .or_else(|| context.project.clone())
                .or_else(|| crate::context_defaults::optional_project(None, context));
            let find_scope = match scope.as_deref() {
                Some(raw) => FindScope::parse(raw)?,
                None => FindScope::Default,
            };
            // Inside a turn the search data is not mounted: ride the
            // docs-query channel like `search` does, instead of answering
            // empty. The channel answers the default scope with its own
            // budget; options it cannot carry are refused here rather than
            // silently dropped.
            if wefton_cli::sandbox_role::channel_present() {
                if let Some(refused) = sandbox_find_refusal(&find_scope, limit, byte_budget) {
                    return Err(refused);
                }
                if let Some(answer) = crate::docs_query_client::try_docs_query(
                    &text,
                    mode.unwrap_or(FindMode::Hybrid),
                    &libraries,
                ) {
                    let mut out = if structured {
                        answer?
                    } else {
                        legacy_find_answer(&text, &answer?)
                    };
                    add_part_notes(&mut out);
                    return Ok(out);
                }
            }
            let request = HybridFindRequest {
                query: text,
                scope: find_scope,
                libraries,
                project: effective,
                k: limit.unwrap_or(DEFAULT_K),
                byte_budget: byte_budget.unwrap_or(DEFAULT_BYTE_BUDGET),
                mode: mode.unwrap_or(FindMode::Hybrid),
            };
            let mut cache = vector_cache().lock().map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "vector cache poisoned / 向量快取鎖定失敗".into(),
                details: Default::default(),
            })?;
            let result =
                registry.hybrid_find(&keyword_backend(), embedder, Some(&mut cache), &request)?;
            // Only an explicit `--structured` (or a scope/mode/byte-budget
            // request) selects the structured result. `--limit` and `--k`
            // are identical aliases and both keep the documented default
            // legacy `{query, results}` shape (plus `notice` when the
            // ranking is keyword-only).
            let mut out = if structured {
                result.json()
            } else {
                result.json_legacy()
            };
            add_part_notes(&mut out);
            Ok(out)
        }
        "status" => {
            let effective = project
                .or_else(|| context.project.clone())
                .or_else(|| crate::context_defaults::optional_project(None, context));
            registry.status(&wefton_library::query::StatusRequest {
                library: libraries.into_iter().next(),
                project: effective,
                show_skipped,
            })
        }
        _ => Err(bilingual(
            ErrorCode::InvalidInput,
            "library_command_unknown",
            "unknown library command",
            "未知的知識庫命令",
        )),
    }
}
fn execute_wiki(
    args: &[String],
    context: &GlobalContext,
) -> Result<serde_json::Value, WeftonError> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let mut wiki_id: Option<String> = None;
    let mut source_ids: Vec<String> = Vec::new();
    let mut topic: Option<String> = None;
    let mut batch_file: Option<String> = None;
    let mut answer_file: Option<String> = None;
    let mut query: Option<String> = None;
    let mut intent = wefton_library::wiki::QueryIntent::Synthesis;
    let mut k = DEFAULT_K;
    let mut byte_budget = DEFAULT_BYTE_BUDGET;
    let mut wiki_project: Option<String> = None;

    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        if arg == "--json" {
            continue;
        }
        if arg.starts_with("--data-dir=") {
            continue;
        }
        if arg == "--data-dir" {
            it.next();
            continue;
        }
        let val = it
            .next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| error("wiki option needs a value / wiki 選項需要值"))?
            .clone();
        let val = if matches!(arg.as_str(), "--batch-file" | "--answer-file") {
            crate::context_defaults::translate_cli_path(&val)?
        } else {
            val
        };
        match arg.as_str() {
            "--wiki-id" => wiki_id = Some(val),
            "--source-id" => source_ids.push(val),
            "--topic" => topic = Some(val),
            "--batch-file" => batch_file = Some(val),
            "--answer-file" => answer_file = Some(val),
            "--query" => query = Some(val),
            "--intent" => intent = wefton_library::wiki::QueryIntent::parse(&val)?,
            "--k" => {
                k = val.parse::<usize>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "k_invalid",
                        "k must be a non-negative integer",
                        "k 必須是非負整數",
                    )
                })?;
            }
            "--project" => wiki_project = Some(val),
            "--byte-budget" => {
                byte_budget = val.parse::<usize>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "byte_budget_invalid",
                        "byte-budget must be a non-negative integer",
                        "位元組上限必須是非負整數",
                    )
                })?;
            }
            _ => {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_option_unknown",
                    &format!("unknown wiki option: {arg}"),
                    &format!("未知的 wiki 選項：{arg}"),
                ));
            }
        }
    }

    let wiki_project = wiki_project
        .or_else(|| context.project.clone())
        .or_else(|| crate::context_defaults::optional_project(None, context));
    let registry = wefton_library::Registry::new(context.data_dir.clone());
    match sub {
        "status" => {
            let cfg = wefton_library::wiki::WikiConfig::load(&context.data_dir)?;
            let mut value = serde_json::to_value(&cfg).map_err(|e| error(&e.to_string()))?;
            // The wiki says what it will spend before it spends: the cap
            // from wiki.json, while lint, apply and find here are local.
            if let Some(map) = value.as_object_mut() {
                map.insert(
                    "spend".to_owned(),
                    serde_json::json!(format!(
                        "Model spend is capped at US${:.2} per wiki (spend_cap_usd); lint, apply and find here are local and spend nothing.",
                        cfg.spend_cap_usd
                    )),
                );
                map.insert(
                    "spend_zh_tw".to_owned(),
                    serde_json::json!(format!(
                        "每個 wiki 的模型花費上限為 US${:.2}（spend_cap_usd）；此處的 lint、apply 與 find 皆為本機執行，不花費。",
                        cfg.spend_cap_usd
                    )),
                );
            }
            Ok(value)
        }
        "init" => {
            let id = wiki_id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_id_required",
                    "--wiki-id is required",
                    "需要 --wiki-id",
                )
            })?;
            let topic = topic.unwrap_or_else(|| "general".to_owned());
            let manifest = wefton_library::wiki::init_wiki_library_with_project(
                &registry,
                &id,
                &topic,
                wiki_project.as_deref(),
            )?;
            Ok(serde_json::json!({
                "wiki_id": id,
                "topic": topic,
                "manifest": manifest.to_string_lossy(),
                "status": "initialized"
            }))
        }
        "apply" => {
            let id = wiki_id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_id_required",
                    "--wiki-id is required",
                    "需要 --wiki-id",
                )
            })?;
            let path = batch_file.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "batch_file_required",
                    "--batch-file is required",
                    "需要 --batch-file",
                )
            })?;
            let raw = std::fs::read_to_string(&path).map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            let batch: wefton_library::wiki::WikiDraftBatch =
                serde_json::from_str(&raw).map_err(|e| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "wiki_batch_json_invalid",
                        &format!("invalid batch JSON: {e}"),
                        &format!("批次 JSON 格式無效：{e}"),
                    )
                })?;
            let res = wefton_library::wiki::apply_wiki_batch_with_project(
                &registry,
                &id,
                &batch,
                wiki_project.as_deref(),
            )?;
            serde_json::to_value(res).map_err(|e| error(&e.to_string()))
        }
        "find" => {
            let id = wiki_id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_id_required",
                    "--wiki-id is required",
                    "需要 --wiki-id",
                )
            })?;
            let q = query.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "query_required",
                    "--query is required",
                    "需要 --query",
                )
            })?;
            let res = wefton_library::wiki::wiki_guided_find(
                &registry,
                &keyword_backend(),
                &wefton_library::wiki::WikiGuidedFindRequest {
                    wiki_id: &id,
                    source_ids: &source_ids,
                    query: &q,
                    intent,
                    k,
                    byte_budget,
                    project: wiki_project.as_deref(),
                },
            )?;
            serde_json::to_value(res).map_err(|e| error(&e.to_string()))
        }
        "lint" => {
            let id = wiki_id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_id_required",
                    "--wiki-id is required",
                    "需要 --wiki-id",
                )
            })?;
            let res = wefton_library::wiki::run_deterministic_lint_with_project(
                &registry,
                &id,
                wiki_project.as_deref(),
            )?;
            serde_json::to_value(res).map_err(|e| error(&e.to_string()))
        }
        "save" => {
            let id = wiki_id.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "wiki_id_required",
                    "--wiki-id is required",
                    "需要 --wiki-id",
                )
            })?;
            let path = answer_file.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "answer_file_required",
                    "--answer-file is required",
                    "需要 --answer-file",
                )
            })?;
            let raw = std::fs::read_to_string(&path).map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            let req: wefton_library::wiki::ReusableAnswerRequest = serde_json::from_str(&raw)
                .map_err(|e| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "wiki_answer_json_invalid",
                        &format!("invalid answer JSON: {e}"),
                        &format!("回答 JSON 格式無效：{e}"),
                    )
                })?;
            let res = wefton_library::wiki::save_reusable_answer_with_project(
                &registry,
                &id,
                &req,
                wiki_project.as_deref(),
            )?;
            serde_json::to_value(res).map_err(|e| error(&e.to_string()))
        }
        "eval" => {
            let res = wefton_library::wiki::eval::run_wiki_ab_eval(
                &context.data_dir,
                &keyword_backend(),
            )?;
            serde_json::to_value(res).map_err(|e| error(&e.to_string()))
        }
        _ => Err(bilingual(
            ErrorCode::InvalidInput,
            "wiki_subcommand_unknown",
            "unknown wiki subcommand (expected status|init|apply|find|lint|save|eval)",
            "未知的 wiki 子命令（應為 status|init|apply|find|lint|save|eval）",
        )),
    }
}

/// MCP tool `wefton_find`: the same search as `library find`.
pub fn find_tool(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut translated = vec!["library".to_string(), "find".to_string()];
    translated.extend(argv.iter().skip(1).cloned());
    run(&translated, context, out)
}
/// MCP tool `wefton_library_status`: the same report as `library status`.
pub fn status_tool(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut translated = vec!["library".to_string(), "status".to_string()];
    translated.extend(argv.iter().skip(1).cloned());
    run(&translated, context, out)
}
#[allow(missing_docs)]
pub fn keyword_backend() -> wefton_library::keyword::Fts5Backend {
    wefton_library::keyword::Fts5Backend::new(wefton_context_index::tokenise::tokenise)
}
/// The agent this process works for, when it is not a person's own shell.
fn agent_of_this_process() -> Option<String> {
    let env = crate::context_command::captured_env();
    ["WEFTON_AGENT_ID", "WEFTON_AGENT"]
        .iter()
        .find_map(|key| env.get(*key).cloned())
        .or_else(|| {
            env.get("WEFTON_PRINCIPAL")
                .filter(|id| id.starts_with("agent:"))
                .cloned()
        })
}

fn send_policy(
    context: &GlobalContext,
    library: &str,
    record: &StoredRecord,
    requested: Option<u64>,
) -> crate::app_entry::tier2_runtime::gate::SendPolicy {
    let project = match record.fields.get("scope") {
        Some(JsonValue::String(scope)) => scope.strip_prefix("project:").map(str::to_owned),
        _ => None,
    };
    let actor = match agent_of_this_process() {
        Some(agent) if agent.starts_with("agent:") => agent,
        Some(agent) => format!("agent:{agent}"),
        None => context
            .actor
            .clone()
            .unwrap_or_else(|| "human:operator".into()),
    };
    crate::app_entry::tier2_runtime::gate::SendPolicy {
        context: context.clone(),
        library: library.into(),
        project,
        actor,
        requested,
    }
}

pub fn run_with_embedder(
    argv: &[String],
    context: &GlobalContext,
    embedder: Option<&dyn Embedder>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // No role gate: inside a sandbox this command only reaches
    // sandbox-visible data (the product data folder is not mounted),
    // while sandboxed document search for agents rides the
    // docs-query channel, which the host gates by its own bound role.
    let (output, status) = match execute(argv, context, embedder) {
        Ok(value) => (value, ExitCode::Success),
        Err(e) => {
            let code = if e.code == ErrorCode::InvalidInput {
                "InvalidArgument".to_owned()
            } else {
                format!("{:?}", e.code)
            };
            (
                {
                    let mut err = serde_json::json!({"code": code, "message": e.message});
                    if let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
                        e.details.get("reason")
                    {
                        err["reason"] = reason.clone().into();
                    }
                    let reason = err["reason"].as_str().unwrap_or(&code).to_owned();
                    crate::refusal_shape::refusal(
                        1,
                        &reason,
                        &e.message,
                        serde_json::json!({"error": err}),
                    )
                },
                ExitCode::RuntimeFailure,
            )
        }
    };
    writeln!(out, "{output}").map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    Ok(status)
}

pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).is_some_and(|s| s == "index")
        && !argv.iter().any(|s| s == "--wefton-index-child")
    {
        let mut cmd =
            std::process::Command::new(std::env::current_exe().map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?);
        cmd.args(argv)
            .arg("--wefton-index-child")
            .arg("--data-dir")
            .arg(&context.data_dir);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x4000);
        }
        // Match the former output helper: close stdin and capture stdout and stderr, overriding configured stdio.
        let child = wefton_foundation::spawn_gate::exclusive(|| {
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                // The turn numbers are said before anything is sent.
                .stderr(std::process::Stdio::inherit())
                .output()
        })
        .map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        out.write_all(&child.stdout).map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        return Ok(if child.status.success() {
            ExitCode::Success
        } else {
            ExitCode::RuntimeFailure
        });
    }
    run_with_embedder(argv, context, None, out)
}

#[cfg(test)]
mod tests {
    use super::{legacy_find_answer, sandbox_find_refusal};
    use wefton_library::search::FindScope;

    #[test]
    fn sandbox_find_refuses_options_the_channel_cannot_carry() {
        assert!(sandbox_find_refusal(&FindScope::Default, None, None).is_none());
        for (scope, limit, budget, reason) in [
            (FindScope::All, None, None, "library_scope_sandbox"),
            (FindScope::Global, None, None, "library_scope_sandbox"),
            (FindScope::Project, None, None, "library_scope_sandbox"),
            (FindScope::Default, Some(5), None, "library_limit_sandbox"),
            (
                FindScope::Default,
                None,
                Some(99),
                "library_byte_budget_sandbox",
            ),
        ] {
            let refused = sandbox_find_refusal(&scope, limit, budget).expect("refused");
            assert_eq!(
                refused.details.get("reason").and_then(|value| match value {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                }),
                Some(reason),
            );
        }
    }

    #[test]
    fn channel_answer_rebuilds_the_legacy_shape() {
        let value = serde_json::json!({
            "query": "cobalt",
            "mode": "hybrid",
            "hits": [{
                "library": "guide", "scope": "global", "path": "guide.md",
                "heading_path": "h", "line_start": 1, "line_end": 2,
                "score": 0.5, "keyword_score": 0.4, "vector_score": 0.1,
                "similarity": null, "snippet": "lantern",
            }],
            "libraries": [],
            "truncated": 0,
            "notice": "keyword-only",
        });
        let legacy = legacy_find_answer("cobalt", &value);
        assert_eq!(legacy["query"], serde_json::json!("cobalt"));
        assert_eq!(legacy["results"][0]["path"], serde_json::json!("guide.md"));
        assert_eq!(
            legacy["results"][0]["snippet"],
            serde_json::json!("lantern")
        );
        assert!(legacy["results"][0].get("keyword_score").is_none());
        assert!(legacy.get("hits").is_none());
        assert_eq!(legacy["notice"], serde_json::json!("keyword-only"));
    }
}
