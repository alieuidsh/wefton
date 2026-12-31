//! Direct definition/relation/outline queries for the typed agent
//! surface (`wefton_relations`, `wefton_outline`). These read the same
//! immutable generations as `execute_find`, but keyed by symbol identity
//! so one definition can be answered for exactly, never merged by name.

use std::path::Path;

use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::reader::{GenerationReader, OpenedGeneration};

fn io_err(e: impl std::fmt::Display) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    }
}

/// One symbol definition in a generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolDefinition {
    pub path: String,
    pub line: u32,
    pub end_line: u32,
    pub kind: String,
    pub qualified: String,
    pub source: String,
}

fn open_generations(
    index_dir: &Path,
    repo_id: &str,
    space_id: Option<&str>,
) -> Vec<(String, OpenedGeneration)> {
    let mut opened = Vec::new();
    if let Ok(opened_gen) = GenerationReader::open_base_in_dir(index_dir, repo_id) {
        opened.push(("base".to_owned(), opened_gen));
    }
    if let Some(space) = space_id
        && let Ok(opened_gen) = GenerationReader::open_overlay_in_dir(index_dir, repo_id, space)
    {
        opened.push(("overlay".to_owned(), opened_gen));
    }
    opened
}

/// Tombstoned paths in one open generation, read from its own handle.
/// A generation without the marker (base) yields nothing.
fn tombstones(opened: &OpenedGeneration) -> Vec<String> {
    let Ok(mut stmt) = opened
        .conn
        .prepare("SELECT path FROM files WHERE is_tombstone = 1")
    else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok).collect()
}

pub struct Relations {
    pub definitions: Vec<SymbolDefinition>,
    pub hits: Vec<Value>,
}

/// Symbol IDs belong to one open generation. Resolve the selected path and
/// follow its edges before dropping that handle, including on an index rebuild.
/// Rows whose path is tombstoned or classified protected by `guard` never
/// leave: neither the definitions nor the relation hits name them, so a
/// protected definition contributes no edges either.
#[allow(clippy::too_many_arguments)]
pub fn relations(
    index_dir: &Path,
    repo_id: &str,
    space_id: Option<&str>,
    symbol: &str,
    path: Option<&str>,
    kind: &str,
    depth: u32,
    guard: Option<(&crate::exclusions::ExclusionEngine, &Path)>,
) -> Result<Relations, WeftonError> {
    const MAX_DEFINITIONS: usize = 4096;
    let mut definitions = Vec::new();
    let mut hits = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (label, opened) in open_generations(index_dir, repo_id, space_id) {
        let dead = tombstones(&opened);
        let mut stmt = opened
            .conn
            .prepare(
                "SELECT path, line, end_line, kind, qualified_name, symbol_id FROM symbols \
                 WHERE name = ?1 OR qualified_name = ?1 ORDER BY path ASC, line ASC LIMIT ?2",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![symbol, MAX_DEFINITIONS as i64 + 1], |r| {
                Ok((
                    SymbolDefinition {
                        path: r.get(0)?,
                        line: r.get(1)?,
                        end_line: r.get(2)?,
                        kind: r.get(3)?,
                        qualified: r.get(4)?,
                        source: label.clone(),
                    },
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(io_err)?;
        let mut ids = Vec::new();
        for (index, row) in rows.enumerate() {
            if index == MAX_DEFINITIONS {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "Too many definitions. Use a qualified name. / 定義過多。請使用完整限定名稱。".into(),
                    details: Default::default(),
                });
            }
            let (def, id) = row.map_err(io_err)?;
            if dead.iter().any(|p| p == &def.path) {
                continue;
            }
            if let Some((engine, root)) = guard
                && engine.classify_protected(root, &def.path).is_some()
            {
                continue;
            }
            if path == Some(def.path.as_str()) {
                ids.push(id);
            }
            if seen.insert((def.path.clone(), def.line)) {
                definitions.push(def);
            }
        }
        if !ids.is_empty() {
            relations_for_ids(&opened, &ids, kind, depth, guard, &dead, &mut hits)?;
        }
    }
    Ok(Relations { definitions, hits })
}

/// Every direction binds the entire set once, regardless of how many
/// definitions the selected file has. Only impact takes a second input.
/// Every hit row passes the same door as the definitions: tombstoned or
/// protected neighbours never leave, whatever the direction.
fn relations_for_ids(
    opened: &OpenedGeneration,
    ids: &[i64],
    kind: &str,
    depth: u32,
    guard: Option<(&crate::exclusions::ExclusionEngine, &Path)>,
    dead: &[String],
    hits: &mut Vec<Value>,
) -> Result<(), WeftonError> {
    let ids = serde_json::to_string(ids).map_err(io_err)?;
    let sql = match kind {
        "callees" => {
            "SELECT c.path, c.line, c.qualified_name, 'callee', e.rung, e.confidence \
                 FROM edges e JOIN symbols c ON c.symbol_id = e.to_symbol_id \
                 WHERE e.from_symbol_id IN (SELECT value FROM json_each(?1)) AND e.kind = 'call' LIMIT 500"
        }
        "refs" => {
            "SELECT r.path, r.line, r.name, 'ref', e.rung, e.confidence \
                 FROM edges e JOIN refs r ON r.ref_id = e.ref_id \
                 WHERE e.to_symbol_id IN (SELECT value FROM json_each(?1)) LIMIT 500"
        }
        "impact" => {
            "WITH RECURSIVE reach(id, d) AS (\
                   SELECT value, 0 FROM json_each(?1) \
                   UNION \
                   SELECT e.from_symbol_id, reach.d + 1 FROM edges e JOIN reach ON e.to_symbol_id = reach.id \
                   WHERE reach.d < ?2 AND e.from_symbol_id IS NOT NULL \
                   LIMIT json_array_length(?1) + 500 * ?2)\
                 SELECT s.path, s.line, s.qualified_name, 'impact', 'exact', 'high' \
                 FROM symbols s WHERE s.symbol_id IN (SELECT id FROM reach WHERE d > 0) LIMIT 500"
        }
        _ => {
            "SELECT coalesce(c.path, r.path), coalesce(c.line, r.line), coalesce(c.qualified_name, r.name), 'caller', e.rung, e.confidence \
                 FROM edges e JOIN refs r ON r.ref_id = e.ref_id LEFT JOIN symbols c ON c.symbol_id = e.from_symbol_id \
                 WHERE e.to_symbol_id IN (SELECT value FROM json_each(?1)) AND e.kind = 'call' LIMIT 500"
        }
    };
    let mut stmt = opened.conn.prepare(sql).map_err(io_err)?;
    let depth = depth.clamp(1, 6);
    let params: &[&dyn rusqlite::ToSql] = if kind == "impact" {
        &[&ids, &depth]
    } else {
        &[&ids]
    };
    let rows = stmt
        .query_map(params, |r| {
            Ok(json!({
                "path": r.get::<_, String>(0)?,
                "line": r.get::<_, u32>(1)?,
                "name": r.get::<_, String>(2)?,
                "kind": r.get::<_, String>(3)?,
                "rung": r.get::<_, String>(4)?,
                "confidence": r.get::<_, String>(5)?,
            }))
        })
        .map_err(io_err)?;
    for row in rows {
        let hit = row.map_err(io_err)?;
        let path = hit.get("path").and_then(Value::as_str).unwrap_or("");
        if dead.iter().any(|p| p == path) {
            continue;
        }
        if let Some((engine, root)) = guard
            && engine.classify_protected(root, path).is_some()
        {
            continue;
        }
        if hits.len() == 500 {
            break;
        }
        if !hits.contains(&hit) {
            hits.push(hit);
        }
    }
    Ok(())
}

/// Outline entries for one file (line ranges from the existing
/// `symbols.end_line`, no schema change). Overlay shadows base.
/// Bound the number of rows an outline can collect before the text budget
/// applies. One extra row lets the renderer say when the index has more.
pub const MAX_OUTLINE_ENTRIES: usize = 4096;

pub fn outline_entries(
    index_dir: &Path,
    repo_id: &str,
    space_id: Option<&str>,
    path: &str,
    kinds: &[String],
) -> Result<Vec<Value>, WeftonError> {
    let kinds = serde_json::to_string(kinds).map_err(io_err)?;
    let generations = open_generations(index_dir, repo_id, space_id);
    for (_label, opened) in generations.iter().rev() {
        let mut stmt = opened
            .conn
            .prepare(
                "SELECT line, end_line, kind, qualified_name FROM symbols \
                 WHERE path = ?1 AND (?2 = '[]' OR kind IN (SELECT value FROM json_each(?2))) \
                 ORDER BY line ASC, symbol_id ASC LIMIT ?3",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![path, kinds, MAX_OUTLINE_ENTRIES as i64 + 1],
                |r| {
                    Ok((
                        r.get::<_, u32>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(io_err)?;
        let mut found = Vec::new();
        for row in rows {
            let (line, end_line, kind, qualified) = row.map_err(io_err)?;
            found.push(json!({
                "path": path, "line": line, "end_line": end_line,
                "range": format!("{line}-{end_line}"),
                "kind": kind, "name": qualified,
            }));
        }
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}
