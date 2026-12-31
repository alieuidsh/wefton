use crate::{Registry, error, field};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

/// One library status lookup over the libraries a caller may read.
pub struct StatusRequest {
    pub library: Option<String>,
    pub project: Option<String>,
    /// Reveal the refused file names (`--show-skipped`). The count line
    /// never carries names, with or without this flag.
    pub show_skipped: bool,
}

fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.to_string()))]),
    }
}

fn db_error(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}

fn allowed(scope: Option<&str>, project: Option<&str>) -> bool {
    match scope {
        None | Some("global") => true,
        Some(scope) => project.is_some_and(|p| scope == format!("project:{p}")),
    }
}

/// A limited, scope-aware probe for tool discovery. Never open an index or
/// start a download just to decide whether to suggest searching documents.
pub fn has_library(store: &dyn StorePort, project: Option<&str>) -> bool {
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(
        "libraries",
        &|row| allowed(field(row, "scope"), project),
        1,
        4096,
    ) {
        Ok(Bounded::Complete(rows)) => !rows.is_empty(),
        Ok(Bounded::Exceeded { matches_seen, .. }) => matches_seen > 0,
        Err(_) => false,
    }
}

impl Registry {
    fn resolve(
        &self,
        library: Option<&str>,
        project: Option<&str>,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        if let Some(id) = library {
            if !crate::valid_id(id) {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "library_id_invalid",
                    "invalid library id",
                    "資料庫編號無效",
                ));
            }
            let record = self.store.get("libraries", id)?.ok_or_else(|| {
                bilingual(
                    ErrorCode::NotFound,
                    "library_not_found",
                    "library not found",
                    "找不到資料庫",
                )
            })?;
            if !allowed(field(&record, "scope"), project) {
                return Err(bilingual(
                    ErrorCode::Forbidden,
                    "library_scope_forbidden",
                    "this library is not readable in the current scope",
                    "目前範圍無法讀取此資料庫",
                ));
            }
            return Ok(vec![record]);
        }
        Ok(self
            .list(None)?
            .into_iter()
            .filter(|r| allowed(field(r, "scope"), project))
            .collect())
    }

    fn db_path(&self, id: &str) -> std::path::PathBuf {
        self.data.join("libraries").join(id).join("library.db")
    }

    /// Report document counts and index freshness for the allowed libraries.
    pub fn status(&self, request: &StatusRequest) -> Result<Value, WeftonError> {
        let records = self.resolve(request.library.as_deref(), request.project.as_deref())?;
        // Vector search is usable only when the production embedder loads
        // on this machine; stored vectors alone do not prove it.
        let active_embedder = crate::embed::cached_default_ort_present(&self.data);
        let embedder_available = active_embedder.is_some();
        let active_recipe = active_embedder
            .as_ref()
            .map(|e| e.recipe().to_owned())
            .unwrap_or_else(|| crate::embed::DEFAULT_RECIPE.to_owned());
        let mut libraries = Vec::new();
        let mut keyword_only_ids: Vec<String> = Vec::new();
        for record in &records {
            let (documents, chunks, vectors, vector_recipe) =
                self.counts(&self.db_path(&record.id))?;
            let failed = self.failed_media(&self.db_path(&record.id))?;
            let state = field(record, "status").unwrap_or("registered");
            let last = field(record, "last_indexed_at");
            // Search ranks keyword-only unless stored vectors exist, their
            // recipe is compatible with the active embedder, and that
            // embedder is available. An empty library has no vector
            // search either, so it carries the same disclosure.
            let recipe_ok = vector_recipe
                .as_deref()
                .is_some_and(|stored| crate::embed::is_compatible_recipe(stored, &active_recipe));
            let keyword_only = !(vectors > 0 && recipe_ok && embedder_available);
            if keyword_only {
                keyword_only_ids.push(record.id.clone());
            }
            let mut lib = json!({
                "id": record.id,
                "scope": field(record, "scope").unwrap_or("global"),
                "root": field(record, "root"),
                "status": state,
                "documents": documents,
                "document_count": documents,
                "chunks": chunks,
                "chunk_count": chunks,
                "vectors": vectors,
                "vector_recipe": vector_recipe,
                "last_indexed_at": last,
                "indexed": state == "indexed",
                "freshness": {
                    "state": state,
                    "last_indexed_at": last,
                    "documents": documents,
                    "chunks": chunks,
                },
                "skip_counts": crate::skips::SkipCounts::from_record(
                    record.fields.get("skip_counts")
                ).json(),
            });
            {
                // Names of broken or unreadable files are always shown.
                // Only protected names wait for `--show-skipped`.
                let all = crate::skips::entries_from_record(record.fields.get("skipped_paths"));
                let shown: Vec<Value> = if request.show_skipped {
                    all
                } else {
                    all.into_iter()
                        .filter(|row| {
                            row.get("reason")
                                .and_then(Value::as_str)
                                .is_some_and(|r| !crate::skips::is_protection(r))
                        })
                        .collect()
                };
                if request.show_skipped || !shown.is_empty() {
                    lib["skipped"] = Value::Array(shown);
                }
            }
            if keyword_only {
                lib["notice"] = json!(crate::embed::keyword_only_notice());
            }
            if !failed.is_empty() {
                lib["media_failed"] = failed
                    .iter()
                    .map(|(path, reason)| {
                        let (en, zh) = crate::media::media_error_bilingual(reason);
                        json!({"path": path, "reason": reason, "reason_en": en, "reason_zh_tw": zh})
                    })
                    .collect();
                lib["media_retry"] = json!(
                    wefton_foundation::next_command::PrintedCommand::wefton(&["library", "index"])
                        .arg(&record.id)
                        .arg("--retry-failed")
                        .to_string()
                );
            }
            libraries.push(lib);
        }
        let mut root = serde_json::Map::new();
        let total = libraries.len();
        root.insert("libraries".into(), Value::Array(libraries));
        if !keyword_only_ids.is_empty() {
            if keyword_only_ids.len() == total {
                root.insert("notice".into(), json!(crate::embed::keyword_only_notice()));
            } else {
                let names: Vec<&str> = keyword_only_ids.iter().map(String::as_str).collect();
                root.insert(
                    "notice".into(),
                    json!(crate::embed::mixed_keyword_only_notice(&names)),
                );
            }
        }
        Ok(Value::Object(root))
    }

    fn failed_media(&self, path: &std::path::Path) -> Result<Vec<(String, String)>, WeftonError> {
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let conn =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| {
                    crate::error(
                        wefton_foundation::core_error::ErrorCode::IoError,
                        e.to_string(),
                    )
                })?;
        crate::media::failed_media(&conn)
    }

    fn counts(
        &self,
        path: &std::path::Path,
    ) -> Result<(u64, u64, u64, Option<String>), WeftonError> {
        if !path.is_file() {
            return Ok((0, 0, 0, None));
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(db_error)?;
        wefton_storage::st_store::check_library_db_readable(
            &conn,
            std::time::Duration::from_secs(10),
        )?;
        let has = |table: &str| -> Result<bool, WeftonError> {
            conn.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .map_err(db_error)
        };
        let count = |table: &str| -> Result<u64, WeftonError> {
            if !has(table)? {
                return Ok(0);
            }
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|n| n.max(0) as u64)
            .map_err(db_error)
        };
        let (vectors, recipe) = crate::embed::vector_summary(&conn)?;
        Ok((count("files")?, count("chunks")?, vectors, recipe))
    }
}
