//! Deadline-aware resumable text verification and byte-budgeted JSON envelope packing.

use std::collections::BTreeSet;

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::exclusions::MAX_INDEXED_FILE_BYTES;
use crate::git_objects::{is_git_deadline_err, read_blob_with_deadline};
use crate::query::Deadline;
use crate::query_complete::{NOTICE_BUDGET, ROOMY_BUDGET, notice};
use crate::query_cursor::{QueryContinuation, SourceResumeKey};
use crate::query_live::{
    EnvelopeMeta, FindResultItem, read_contained_regular_file, trim_snippet, validate_byte_budget,
};
use crate::text_layer::{
    ContentSource, IndexedFileRow, TextIndexBackend, is_sqlite_interrupted_wefton, sha256_hex,
};

/// Output of one resumable text query batch against a single SQLite DB (`base` or `overlay`).
pub(crate) struct ResumableTextBatch {
    pub items: Vec<(FindResultItem, SourceResumeKey)>,
    pub stale_paths: Vec<String>,
    pub progress_key: Option<SourceResumeKey>,
    pub truncated: bool,
    pub hit_deadline: bool,
}

fn load_verified_text_bounded(
    file: &IndexedFileRow,
    source: &ContentSource<'_>,
    deadline: Deadline<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    match source {
        ContentSource::GitObjects { repo_root } => {
            let bytes =
                read_blob_with_deadline(repo_root, &file.blob_id, deadline.git_deadline(), whose)?;
            Ok(String::from_utf8(bytes).ok())
        }
        ContentSource::VerifiedWorktree { worktree_root } => {
            let Some(bytes) =
                read_contained_regular_file(worktree_root, &file.path, MAX_INDEXED_FILE_BYTES)
            else {
                return Ok(None);
            };
            if sha256_hex(&bytes) != file.content_sha256 {
                return Ok(None);
            }
            Ok(String::from_utf8(bytes).ok())
        }
    }
}

/// Resumable, deadline-enforced literal/regex text search over one SQLite DB.
#[allow(clippy::too_many_arguments)]
pub(crate) fn query_text_resumable(
    conn: &Connection,
    query: &str,
    is_regex: bool,
    source_label: &str,
    text_backend: &dyn TextIndexBackend,
    content_src: Option<&ContentSource<'_>>,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<ResumableTextBatch, WeftonError> {
    let mut batch = ResumableTextBatch {
        items: Vec::new(),
        stale_paths: Vec::new(),
        progress_key: None,
        truncated: false,
        hit_deadline: false,
    };
    if deadline.expired() {
        batch.truncated = true;
        batch.hit_deadline = true;
        return Ok(batch);
    }
    if !is_regex && query.is_empty() {
        return Ok(batch);
    }
    let re = if is_regex {
        Some(Regex::new(query).map_err(|e| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_invalid_regex",
                &format!("invalid regular expression: {e}"),
                &format!("無效的正規表示式：{e}"),
            )
        })?)
    } else {
        None
    };

    let after_path = after.map(|k| k.path.as_str()).unwrap_or("");
    let after_line = after.map_or(0, |k| k.line);
    let inventory =
        !is_regex && content_src.is_some() && crate::query_complete::dropped_graph(conn);
    let cand_res = if inventory {
        crate::text_layer::text_files(
            conn,
            Some((after_path, after_line == u32::MAX, max_rows + 1)),
        )
        .map(|files| (files, false))
    } else if is_regex {
        text_backend.candidate_files_for_regex(conn, query)
    } else {
        text_backend.candidate_files_for_literal(conn, query)
    };
    let (candidates, _) = match cand_res {
        Ok(v) => v,
        Err(err) if is_sqlite_interrupted_wefton(&err) => {
            batch.truncated = true;
            batch.hit_deadline = true;
            return Ok(batch);
        }
        Err(err) => return Err(err),
    };

    let Some(src) = content_src else {
        for file in candidates {
            if deadline.expired() {
                batch.truncated = true;
                batch.hit_deadline = true;
                break;
            }
            if !after_path.is_empty() && file.path.as_str() <= after_path {
                continue;
            }
            if batch.items.len() >= max_rows {
                batch.truncated = true;
                break;
            }
            let key = SourceResumeKey {
                rank: 0,
                path: file.path.clone(),
                line: 1,
                tie: String::new(),
                skip: 0,
                ..Default::default()
            };
            batch.progress_key = Some(key.clone());
            batch.items.push((
                FindResultItem {
                    function: None,
                    caller: None,
                    path: file.path,
                    line: 1,
                    source: source_label.to_owned(),
                    confidence: "medium".into(),
                    kind: Some("text".into()),
                    name: None,
                    rung: None,
                    snippet: None,
                },
                key,
            ));
        }
        return Ok(batch);
    };

    for (index, file) in candidates.into_iter().enumerate() {
        if inventory && index == max_rows {
            batch.truncated = true;
            break;
        }
        if deadline.expired() {
            batch.truncated = true;
            batch.hit_deadline = true;
            break;
        }
        if file.path.as_str() < after_path || (file.path == after_path && after_line == u32::MAX) {
            continue;
        }
        let min_line = if file.path.as_str() == after_path {
            after_line
        } else {
            0
        };
        if batch.items.len() >= max_rows {
            batch.truncated = true;
            break;
        }
        let text = match load_verified_text_bounded(&file, src, deadline, whose) {
            Ok(Some(t)) => t,
            Ok(None) => {
                batch.stale_paths.push(file.path.clone());
                batch.progress_key = Some(SourceResumeKey {
                    rank: 0,
                    path: file.path,
                    line: u32::MAX,
                    tie: String::new(),
                    skip: 0,
                    ..Default::default()
                });
                continue;
            }
            Err(err) if is_git_deadline_err(&err) => {
                batch.truncated = true;
                batch.hit_deadline = true;
                break;
            }
            Err(err) => return Err(err),
        };
        let mut file_completed = true;
        let generated =
            inventory && crate::exclusions::is_generated_or_vendored(&file.path, text.as_bytes());
        let searchable = if generated { "" } else { &text };
        for (idx, line) in searchable.lines().enumerate() {
            let line_no = (idx + 1) as u32;
            if line_no <= min_line {
                continue;
            }
            if idx % 256 == 0 && deadline.expired() {
                batch.truncated = true;
                batch.hit_deadline = true;
                batch.progress_key = Some(SourceResumeKey {
                    rank: 0,
                    path: file.path.clone(),
                    line: line_no.saturating_sub(1),
                    tie: String::new(),
                    skip: 0,
                    ..Default::default()
                });
                file_completed = false;
                break;
            }
            let matched = match &re {
                Some(r) => r.is_match(line),
                None => line.contains(query),
            };
            if matched {
                if batch.items.len() >= max_rows {
                    batch.truncated = true;
                    file_completed = false;
                    break;
                }
                let key = SourceResumeKey {
                    rank: 0,
                    path: file.path.clone(),
                    line: line_no,
                    tie: String::new(),
                    skip: 0,
                    ..Default::default()
                };
                batch.progress_key = Some(key.clone());
                batch.items.push((
                    FindResultItem {
                        function: None,
                        caller: None,
                        path: file.path.clone(),
                        line: line_no,
                        source: source_label.to_owned(),
                        confidence: "high".into(),
                        kind: Some("text".into()),
                        name: None,
                        rung: None,
                        snippet: Some(trim_snippet(line)),
                    },
                    key,
                ));
            }
        }
        if !file_completed {
            break;
        }
        batch.progress_key = Some(SourceResumeKey {
            rank: 0,
            path: file.path,
            line: u32::MAX,
            tie: String::new(),
            skip: 0,
            ..Default::default()
        });
    }
    Ok(batch)
}

/// Pack a streaming page buffer of `(item, cursor_after_item)` into a JSON envelope strictly
/// `<= byte_budget` bytes, always emitting a non-null continuation cursor whenever work remains.
pub(crate) fn pack_page_envelope(
    items: &[(FindResultItem, QueryContinuation)],
    fallback_cursor: Option<&QueryContinuation>,
    exhausted: bool,
    fp: &str,
    byte_budget: usize,
    meta: &EnvelopeMeta,
    deadline: Deadline<'_>,
) -> Result<(Value, String), WeftonError> {
    let cursor_for_count = |consumed: usize| {
        if consumed < items.len() {
            // Packing can trim the merged batch. Never advance beyond a
            // result that actually fit in this envelope.
            return Some(items[consumed - 1].1.encode(fp));
        }
        if exhausted {
            return None;
        }
        fallback_cursor.map(|c| c.encode(fp))
    };
    let budget = validate_byte_budget(byte_budget)?;

    // Condense generated cache names only in the answer. Keep them in
    // discovery, shadowing and the cursor fingerprint.
    let cache_paths: BTreeSet<_> = meta
        .stale_paths
        .iter()
        .chain(&meta.unscanned_paths)
        .filter(|path| crate::exclusions::is_cache_path(path))
        .collect();
    let caches = cache_paths.len();
    let stale: Vec<_> = meta
        .stale_paths
        .iter()
        .filter(|p| !cache_paths.contains(*p))
        .collect();
    let unscanned: Vec<_> = meta
        .unscanned_paths
        .iter()
        .filter(|p| !cache_paths.contains(*p))
        .collect();
    let incomplete = meta.live_partial || !meta.gaps.is_empty() || meta.cut.is_some();
    let roomy = byte_budget >= ROOMY_BUDGET;
    let literal = meta
        .gaps
        .contains(&crate::query_complete::Gap::LiteralSearch);
    let add_notice = |value: &mut Value, has_next: bool, compact: bool| {
        if literal && byte_budget < NOTICE_BUDGET {
            value["notice"] = json!("No definitions, text search instead / 無定義，改查文字");
        } else if byte_budget >= NOTICE_BUDGET
            && let Some(text) = notice(
                &meta.gaps,
                has_next,
                meta.live_partial,
                compact || !roomy,
                meta.cut
                    .map(|cut| (cut, value["data"]["results"].as_array().map_or(0, Vec::len))),
            )
        {
            value["notice"] = json!(text);
        }
    };

    let build_full = |vals: &[Value], partial: bool, next_cursor: Option<&str>| -> Value {
        let mut value = json!({
            "ok": true,
            "data": { "results": vals },
            "index": meta.index_state,
            "index_commit": meta.index_commit,
            "branch_commit": meta.branch_commit,
            "base_behind": meta.base_behind,
            "stale_paths": stale,
            "unscanned_paths": unscanned,
            "partial": partial,
            "next_cursor": next_cursor,
            "dropped_stale": meta.dropped_stale,
            "structure": meta.structure,
        });
        if caches > 0 {
            value["cache_count"] = json!(caches);
        }
        if !meta.omitted.is_empty() {
            value["omitted"] = json!(meta.omitted);
        }
        if let Some(unresolved) = &meta.unresolved
            && unresolved.count != Some(0)
        {
            value["unresolved"] = unresolved.to_json(roomy);
        }
        if partial {
            add_notice(&mut value, next_cursor.is_some(), false);
        }
        value
    };

    let build_compact = |vals: &[Value], partial: bool, next_cursor: Option<&str>| -> Value {
        let mut map = serde_json::Map::new();
        map.insert("ok".into(), json!(true));
        map.insert("data".into(), json!({ "results": vals }));
        map.insert("index".into(), json!(meta.index_state));
        map.insert("partial".into(), json!(partial));
        map.insert("next_cursor".into(), json!(next_cursor));
        map.insert("dropped_stale".into(), json!(meta.dropped_stale));
        map.insert("meta_truncated".into(), json!(true));
        if !meta.omitted.is_empty() {
            map.insert("omitted".into(), json!(meta.omitted));
        }
        if meta.base_behind {
            map.insert("base_behind".into(), json!(true));
        }
        if caches > 0 {
            map.insert("cache_count".into(), json!(caches));
        }
        if !stale.is_empty() {
            map.insert("stale_count".into(), json!(stale.len()));
        }
        if !unscanned.is_empty() {
            map.insert("unscanned_count".into(), json!(unscanned.len()));
        }
        if let Some(unresolved) = meta.unresolved.as_ref() {
            match unresolved.count {
                Some(count) if count > 0 => {
                    map.insert("unresolved_count".into(), json!(count));
                }
                // The count deadline-stopped: emit the null count so the
                // `unresolved`-lines notice does not point at nothing.
                None => {
                    map.insert("unresolved_count".into(), Value::Null);
                }
                Some(_) => {}
            }
        }
        let mut value = Value::Object(map);
        if partial {
            add_notice(&mut value, next_cursor.is_some(), true);
        }
        value
    };

    let build_minimal = |vals: &[Value], partial: bool, next_cursor: Option<&str>| -> Value {
        let mut value = json!({
            "ok": true,
            "data": { "results": vals },
            "partial": partial,
            "next_cursor": next_cursor,
        });
        if literal {
            value["notice"] = json!("No definitions, text search instead / 無定義，改查文字");
        }
        if !meta.omitted.is_empty() {
            value["omitted"] = json!(meta.omitted);
        }
        value
    };

    let probe_cursor = if items.is_empty() {
        cursor_for_count(0)
    } else {
        cursor_for_count(1)
    };
    let use_compact = serde_json::to_string(&build_full(&[], true, probe_cursor.as_deref()))
        .map_or(true, |s| s.len() > budget);

    // Compute exact JSON byte costs in linear time. Only the cursor and
    // partial flag change as the array grows. Allow one already merged row
    // to be flushed even on a deadline stop.
    // The notice differs with and without a cursor: size for the longer one.
    let skeleton_len = |next: Option<&str>| {
        let skeleton = if use_compact {
            build_compact(&[], true, next)
        } else {
            build_full(&[], true, next)
        };
        serde_json::to_vec(&skeleton).expect("JSON value").len()
    };
    let mut fixed = (skeleton_len(None) - 4).max(skeleton_len(Some("")) - 2); // null, ""
    if meta.cut.is_some() {
        // The notice counts the results, written here for none.
        fixed += 8;
    }
    let mut chosen = Vec::new();
    let mut consumed = 0;
    let mut used_minimal = false;
    let mut bytes = 0;
    for (idx, (item, _)) in items.iter().enumerate() {
        if idx > 0 && deadline.expired() {
            break;
        }
        let next_cur = cursor_for_count(idx + 1);
        let partial = next_cur.is_some() || incomplete;
        let value = item.to_json(use_compact);
        bytes += serde_json::to_vec(&value).expect("JSON value").len() + usize::from(idx > 0);
        let cursor_bytes = serde_json::to_vec(&next_cur).expect("JSON string").len();
        if fixed + cursor_bytes + usize::from(!partial) + bytes <= budget {
            chosen.push(value);
            consumed = idx + 1;
        } else {
            if chosen.is_empty() {
                let mut trimmed = item.clone();
                trimmed.snippet = None;
                chosen.push(trimmed.to_json(true));
                let tiny_compact = build_compact(&chosen, partial, next_cur.as_deref());
                let tiny_compact_enc = serde_json::to_string(&tiny_compact).unwrap_or_default();
                if tiny_compact_enc.len() <= budget {
                    consumed = 1;
                } else {
                    let tiny_min = build_minimal(&chosen, partial, next_cur.as_deref());
                    let tiny_min_enc = serde_json::to_string(&tiny_min).unwrap_or_default();
                    if tiny_min_enc.len() <= budget {
                        consumed = 1;
                        used_minimal = true;
                    } else {
                        let min_needed = tiny_min_enc.len();
                        return Err(bilingual_error(
                            ErrorCode::InvalidInput,
                            "find_byte_budget_too_small",
                            &format!(
                                "byte budget {budget} is too small to fit even 1 result with cursor (minimum needed: {min_needed} bytes)"
                            ),
                            &format!(
                                "位元組預算 {budget} 過小，無法容納至少 1 筆結果與游標（最少需要 {min_needed} 位元組）"
                            ),
                        ));
                    }
                }
            }
            break;
        }
    }

    let next_cur = cursor_for_count(consumed);
    let partial = next_cur.is_some() || incomplete;

    let final_val = if used_minimal {
        build_minimal(&chosen, partial, next_cur.as_deref())
    } else if use_compact {
        build_compact(&chosen, partial, next_cur.as_deref())
    } else {
        let full = build_full(&chosen, partial, next_cur.as_deref());
        let full_len = serde_json::to_string(&full).map_or(usize::MAX, |s| s.len());
        if full_len <= budget {
            full
        } else {
            build_compact(&chosen, partial, next_cur.as_deref())
        }
    };
    let mut final_str = serde_json::to_string(&final_val).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "find_encode_failed",
            &format!("failed to encode find response: {e}"),
            &format!("編碼搜尋結果失敗：{e}"),
        )
    })?;
    if final_str.len() > budget {
        let min_val = build_minimal(&chosen, partial, next_cur.as_deref());
        final_str = serde_json::to_string(&min_val).unwrap_or_else(|_| "{\"ok\":true}".into());
        if final_str.len() > budget {
            let need = final_str.len();
            let en = format!("byte budget {budget} too small for cursor (need {need})");
            let zh = format!("位元組預算 {budget} 過小，無法容納游標（需 {need}）");
            let reason = "find_byte_budget_too_small";
            return Err(bilingual_error(ErrorCode::InvalidInput, reason, &en, &zh));
        }
        return Ok((min_val, final_str));
    }
    Ok((final_val, final_str))
}

impl crate::query::FindResponse {
    /// Keep ordinary caller answers short. Explicit JSON retains the original
    /// provenance and snippets. Never trim warnings, cursors or stale paths.
    pub fn concise_callers(self) -> String {
        let mut page = self.envelope;
        if page["partial"] != false
            || page["index"] != "ready"
            || page["base_behind"] != false
            || page["dropped_stale"] != 0
            || page.get("unresolved").is_some()
            || page.get("cache_count").is_some()
            || !page["next_cursor"].is_null()
            || page["stale_paths"].as_array().is_none_or(|v| !v.is_empty())
        {
            return self.encoded_json;
        }
        let data = &mut page["data"];
        let Some(rows) = data["results"]
            .as_array_mut()
            .filter(|rows| !rows.is_empty())
        else {
            return self.encoded_json;
        };
        let count = rows.len();
        let many = count > 1;
        let mut common = serde_json::Map::new();
        for key in ["source", "confidence", "defined_at"] {
            let value = &rows[0][key];
            if (many || key == "defined_at")
                && !value.is_null()
                && rows.iter().all(|r| r[key] == *value)
            {
                common.insert(key.into(), value.clone());
            }
        }

        // A lower-confidence caller always carries its own warning, even
        // among long runs of exact matches.
        let default_high = !common.contains_key("confidence")
            && rows.iter().filter(|r| r["confidence"] == "high").count() > 1;
        let mut definitions = std::collections::BTreeMap::new();
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            for key in common.keys() {
                row.remove(key);
            }
            // When one spelling denotes several functions, keep each caller
            // linked to its own definition without repeating long paths.
            if let Some(Value::String(at)) = row.remove("defined_at") {
                let next = definitions.len() + 1;
                let id = definitions.entry(at).or_insert(next);
                row.insert("def".into(), json!(*id));
            }
            row.remove("kind");
            if row.get("confidence").is_none_or(|c| c == "high")
                && common.get("confidence").is_none_or(|c| c == "high")
            {
                row.remove("rung");
            }
            if default_high && row.get("confidence").is_some_and(|c| c == "high") {
                row.remove("confidence");
            }
            if many && let Some(Value::String(call)) = row.get_mut("call") {
                // Keep the call itself. Adjacent context is useful for a
                // single hit, but grows with every additional caller.
                call.truncate(call.find('\n').unwrap_or(call.len()));
            }
            // Keep both the declaration line and the first call site.
            if let Some(line) = row.remove("call_line") {
                row.remove("snippet");
                row.insert("site".into(), line);
            }
            // The path already says the module. Keep nested scopes and methods.
            if let Some(path) = row.get("path").and_then(Value::as_str)
                && let Some(lang) = crate::ts_extractor::TreeSitterExtractor::detect_language(path)
                && let Some(name) = row.get("name").and_then(Value::as_str)
                && let Some(short) = name.strip_prefix(&format!(
                    "{}::",
                    crate::ts_imports::file_module_scope(lang, path)
                ))
            {
                row.insert("name".into(), json!(short));
            }
        }
        if default_high {
            common.insert("default_confidence".into(), json!("high"));
        }
        if !definitions.is_empty() {
            common.insert(
                "definitions".into(),
                Value::Object(
                    definitions
                        .into_iter()
                        .map(|(at, id)| (id.to_string(), Value::String(at)))
                        .collect(),
                ),
            );
        }
        data.as_object_mut().expect("results object").extend(common);
        let noun = if many { "callers" } else { "caller" };
        let mut concise = json!({
            "ok":true,"index":"ready","partial":false,"data":data,
            "notice":format!("All {count} indexed {noun} in scope / 範圍內已索引的呼叫者共 {count} 個")
        });
        if let Some(omitted) = page.get("omitted") {
            concise["omitted"] = omitted.clone();
        }
        let answer = concise.to_string();
        if answer.len() < self.encoded_json.len() {
            answer
        } else {
            self.encoded_json
        }
    }
}

/// Merge helper: deduplicate live-file results deterministically before indexing sub-positions.
pub(crate) fn sort_and_dedup_live_file_items(items: &mut Vec<FindResultItem>) {
    items.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    items.dedup_by(|a, b| {
        a.path == b.path && a.line == b.line && a.source == b.source && a.name == b.name
    });
}

/// Push up to `cap` distinct unscanned path entries to keep envelope metadata bounded.
pub(crate) fn push_unscanned_bounded(
    unscanned: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    path: String,
    cap: usize,
) {
    if unscanned.len() < cap && seen.insert(path.clone()) {
        unscanned.push(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;

    #[test]
    fn short_callers_keep_a_weak_match_and_never_trim_a_partial_page() {
        let mut page = json!({
            "index":"ready","ok":true,"partial":false,"base_behind":false,
            "dropped_stale":0,"stale_paths":[],"next_cursor":null,
            "data":{"results":[
                {"path":"a.py","name":"first","line":1,"call_line":2,"confidence":"high"},
                {"path":"a.py","name":"other","line":3,"call_line":4,"confidence":"high"},
                {"path":"b.py","name":"possible","line":5,"call_line":6,"confidence":"lead"}
            ]}
        });
        let format = |envelope: Value| {
            crate::query::FindResponse {
                encoded_json: envelope.to_string(),
                envelope,
                total_matched: 3,
            }
            .concise_callers()
        };
        let answer: Value = serde_json::from_str(&format(page.clone())).unwrap();
        assert_eq!(answer["data"]["default_confidence"], "high");
        assert_eq!(answer["data"]["results"][2]["confidence"], "lead");
        page["partial"] = json!(true);
        page["notice"] = json!("INCOMPLETE");
        page["next_cursor"] = json!("more");
        assert_eq!(format(page.clone()), page.to_string());
    }

    #[test]
    fn pack_page_envelope_rejects_long_cursor_over_budget() {
        let meta = EnvelopeMeta {
            omitted: vec![],
            index_state: "ready".into(),
            index_commit: None,
            branch_commit: None,
            base_behind: false,
            stale_paths: vec![],
            unscanned_paths: vec![],
            dropped_stale: 0,
            live_partial: true,
            structure: "ok".into(),
            gaps: vec![],
            unresolved: None,
            cut: None,
        };
        let path = "crates/some_pkg/src/module/submodule/very_long_file_name.rs".into();
        let cur = crate::query_cursor::Source::Live.after(SourceResumeKey {
            path,
            ..Default::default()
        });
        let err = pack_page_envelope(
            &[],
            Some(&cur),
            false,
            "01234567",
            128,
            &meta,
            std::time::Instant::now().into(),
        )
        .unwrap_err();
        let want = JsonValue::String("find_byte_budget_too_small".into());
        assert_eq!(err.details.get("reason"), Some(&want));
    }

    #[test]
    fn compact_envelope_keeps_null_unresolved_count() {
        use crate::query_complete::{Gap, Unresolved};
        let meta = EnvelopeMeta {
            omitted: vec![],
            index_state: "ready".into(),
            index_commit: None,
            branch_commit: None,
            base_behind: false,
            stale_paths: (0..60)
                .map(|i| format!("src/deep/module_{i:02}/file.rs"))
                .collect(),
            unscanned_paths: vec![],
            dropped_stale: 0,
            live_partial: false,
            structure: "ok".into(),
            gaps: vec![Gap::Unresolved],
            unresolved: Some(Unresolved {
                count: None,
                sites: vec![],
            }),
            cut: None,
        };
        let (value, enc) = pack_page_envelope(
            &[],
            None,
            true,
            "01234567",
            1500,
            &meta,
            std::time::Instant::now().into(),
        )
        .expect("pack");
        assert_eq!(value["meta_truncated"], true, "{value}");
        assert!(
            value.get("unresolved_count").is_some_and(|c| c.is_null()),
            "{value}"
        );
        assert!(
            value["notice"]
                .as_str()
                .unwrap_or_default()
                .contains("unresolved"),
            "{value}"
        );
        assert!(enc.len() <= 1500, "over budget: {}", enc.len());
    }
}
