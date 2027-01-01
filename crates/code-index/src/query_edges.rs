//! Layer I2 edge-based structural queries (`refs`, `callers`, `callees`, `impact`)
//! with shared deadline and SQLite keyset resumption.

use std::sync::Arc;

use rusqlite::{Connection, params};
use wefton_foundation::core_error::WeftonError;

use crate::graph_view::{FROM_BASE, FROM_OVERLAY};
use crate::query::{Deadline, FindSubcommand};
use crate::query_cursor::{SourceResumeKey, digest, invalid_cursor, narrow_query};
use crate::query_live::{CallerSite, FindResultItem};
use crate::query_structure::{collect_bounded, is_sqlite_interrupted};
use crate::schema::sqlite_err;

// Only first-hop callers with incoming edges need expansion. Compress runs
// of adjacent symbol IDs with identical name-rung propagation into ranges.
// The cap applies to pending expansion, never to the number of results.
const MAX_SEEDS: usize = 8192;
/// Source label of a query over a graph view; each row names its own origin.
pub(crate) const VIEW_SOURCE: &str = "view";

fn origin_label(origin: i64) -> &'static str {
    match origin {
        FROM_BASE => "base",
        FROM_OVERLAY => "overlay",
        _ => "live",
    }
}
const MAX_FRONTIER_BYTES: usize = 2048;

fn impact_frontier(
    conn: &Connection,
    target: &str,
    query: &str,
    suffix: &str,
    deadline: Deadline<'_>,
) -> Result<Option<Arc<str>>, WeftonError> {
    let sql = format!("SELECT e.from_symbol_id, min(e.rung='name')
        FROM symbols target JOIN edges e ON e.to_symbol_id=target.symbol_id
        WHERE {target} AND EXISTS (SELECT 1 FROM edges child WHERE child.to_symbol_id=e.from_symbol_id)
        GROUP BY e.from_symbol_id ORDER BY e.from_symbol_id LIMIT ?3");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| sqlite_err("find_impact_frontier_failed", e))?;
    let rows = stmt
        .query_map(params![query, suffix, MAX_SEEDS as i64 + 1], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| sqlite_err("find_impact_frontier_failed", e))?;
    let mut ranges: Vec<[i64; 3]> = Vec::new();
    for (i, row) in rows.enumerate() {
        if deadline.expired() {
            return Ok(None);
        }
        let (id, lead) = match row {
            Ok(pair) => pair,
            Err(e) if is_sqlite_interrupted(&e) => return Ok(None),
            Err(e) => return Err(sqlite_err("find_impact_frontier_failed", e)),
        };
        if i >= MAX_SEEDS {
            return Err(narrow_query());
        }
        if let Some([_, end, prev]) = ranges.last_mut()
            && *prev == lead
            && end.checked_add(1) == Some(id)
        {
            *end = id;
        } else {
            ranges.push([id, id, lead]);
        }
    }
    let encoded = serde_json::to_string(&ranges).expect("integer ranges");
    if encoded.len() > MAX_FRONTIER_BYTES {
        return Err(narrow_query());
    }
    Ok(Some(encoded.into()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_edges(
    mode: FindSubcommand,
    conn: &Connection,
    query: &str,
    (path_prefix, only_kind): (Option<&str>, Option<&str>),
    source: &str,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    truncated: &mut bool,
    hit_deadline: &mut bool,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    let target = if query.contains("::") {
        "(target.qualified_name=?1 OR substr(target.qualified_name,-length(?2))=?2)"
    } else {
        "target.name=?1"
    };
    let suffix = format!("::{query}");
    let frontier = if mode != FindSubcommand::Impact {
        Arc::from("")
    } else if let Some(key) = after {
        if key.frontier.len() > MAX_FRONTIER_BYTES || key.visited.len() != 24 {
            return Err(invalid_cursor());
        }
        key.frontier.clone()
    } else if let Some(seeds) = impact_frontier(conn, target, query, &suffix, deadline)? {
        seeds
    } else {
        *truncated = true;
        *hit_deadline = true;
        return Ok(Vec::new());
    };
    // Both impact hops
    // participate before the sort, so an interrupted traversal cannot emit
    // an incomplete prefix. Expand exact IDs, never same-name neighbours.
    let hits = match mode {
        FindSubcommand::Refs => format!("
            SELECT r.path,r.line,r.name,e.kind,e.rung,e.confidence,r.file_id,r.caller_symbol_id
            FROM symbols target JOIN edges e ON e.to_symbol_id=target.symbol_id
            JOIN refs r ON r.ref_id=e.ref_id WHERE {target}
            UNION ALL
            SELECT r.path,r.line,r.name,coalesce(e.kind,r.kind),
                   coalesce(e.rung,'name'),coalesce(e.confidence,'lead'),r.file_id,r.caller_symbol_id
            FROM refs r LEFT JOIN named e ON e.ref_id=r.ref_id WHERE r.name=?1"),
        FindSubcommand::Callers => format!("
            SELECT coalesce(c.path,r.path),coalesce(c.line,r.line),coalesce(c.qualified_name,r.name),
                   'caller',e.rung,e.confidence,r.file_id,
                   r.line,coalesce(c.end_line,r.line),r.name,target.path,target.line,coalesce(c.kind='test',0)
            FROM symbols target JOIN edges e ON e.to_symbol_id=target.symbol_id
            JOIN refs r ON r.ref_id=e.ref_id LEFT JOIN symbols c ON c.symbol_id=e.from_symbol_id
            WHERE {target} AND e.kind='call'"),
        FindSubcommand::Callees => format!("
            SELECT c.path,c.line,c.qualified_name,'callee',e.rung,e.confidence,c.file_id
            FROM symbols target JOIN edges e ON e.from_symbol_id=target.symbol_id
            JOIN symbols c ON c.symbol_id=e.to_symbol_id
            WHERE {target} AND e.kind='call'"),
        FindSubcommand::Impact => format!("
            WITH matches AS (
                SELECT e.edge_id, 0 AS weaken
                FROM symbols target JOIN edges e ON e.to_symbol_id=target.symbol_id
                WHERE {target}
                UNION ALL
                SELECT e.edge_id, (json_extract(seed.value,'$[2]') OR e.rung='name')
                FROM json_each(?3) seed CROSS JOIN edges e
                WHERE e.to_symbol_id BETWEEN json_extract(seed.value,'$[0]') AND json_extract(seed.value,'$[1]')
            )
            SELECT coalesce(c.path,r.path),coalesce(c.line,r.line),coalesce(c.qualified_name,r.name),
                   'impact',e.rung,CASE WHEN m.weaken THEN 'lead' ELSE e.confidence END,r.file_id
            FROM matches m JOIN edges e ON e.edge_id=m.edge_id
            JOIN refs r ON r.ref_id=e.ref_id LEFT JOIN symbols c ON c.symbol_id=e.from_symbol_id"),
        _ => unreachable!("edge query"),
    };
    // `edges` has no index on `ref_id`: joining the references of a common name to it
    // reads the whole table once per reference. Collect their edges in one pass.
    let named = if mode == FindSubcommand::Refs {
        "named AS MATERIALIZED (SELECT ref_id,kind,rung,confidence FROM edges \
         WHERE ref_id IN (SELECT ref_id FROM refs WHERE name=?1)),"
    } else {
        ""
    };
    // Pick the strongest edge per identity before seeking, including when
    // repeated call sites straddle a batch/page boundary. The visited set
    // is exactly the closed prefix of this immutable ordered relation.
    let origin = if source == VIEW_SOURCE {
        "(SELECT origin FROM files WHERE file_id=fid)"
    } else {
        "fid"
    };
    // Repeated calls collapse to one caller. Keep the first actual call at
    // the winning rung and the definition it reached, never a same-name guess
    // from a separate query.
    let (site, order) = if mode == FindSubcommand::Callers {
        (
            ",call_line,end_line,spelling,target_path,target_line,is_test",
            ",call_line,target_path,target_line,spelling",
        )
    } else if mode == FindSubcommand::Refs {
        (",owner", "")
    } else {
        ("", "")
    };
    let projection = if mode == FindSubcommand::Refs {
        ",(SELECT qualified_name FROM symbols WHERE symbol_id=best.owner)"
    } else {
        site
    };
    let sql = format!(
        "WITH {named} hits(path,line,name,kind,rung,confidence,fid{site}) AS ({hits}),
        ranked AS (
            SELECT *,CASE confidence WHEN 'high' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END AS cr
            FROM hits
        ), best AS (
            SELECT *,row_number() OVER (
                PARTITION BY path,line,name ORDER BY cr,rung,kind,confidence{order}
            ) AS choice FROM ranked
        )
        SELECT path,line,name,rung,cr,kind,confidence,{origin}{projection} FROM best
        WHERE choice=1 AND (cr,path,line,name) > (?4,?5,?6,?7)
          AND (?9='' OR path=?9 OR substr(path,1,length(?9)+1)=?9||'/')
          AND (?10='' OR kind=?10)
        ORDER BY cr,path,line,name LIMIT ?8"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| sqlite_err("find_edges_failed", e))?;
    let mut visited = after.map_or_else(String::new, |k| k.visited.clone());
    let rows = stmt
        .query_map(
            params![
                query,
                suffix,
                frontier.as_ref(),
                after.map_or(-1, |k| i64::from(k.rank)),
                after.map_or("", |k| &k.path),
                after.map_or(0, |k| k.line),
                after.map_or("", |k| &k.tie),
                max_rows as i64 + 1,
                path_prefix.unwrap_or(""),
                only_kind.unwrap_or("")
            ],
            |r| {
                let path: String = r.get(0)?;
                let line: u32 = r.get(1)?;
                let name: String = r.get(2)?;
                let rank: u8 = r.get(4)?;
                if mode == FindSubcommand::Impact {
                    visited = digest(&[
                        visited.as_bytes(),
                        path.as_bytes(),
                        &line.to_le_bytes(),
                        name.as_bytes(),
                    ]);
                }
                let key = SourceResumeKey {
                    rank,
                    path: path.clone(),
                    line,
                    tie: name.clone(),
                    skip: 0,
                    frontier: frontier.clone(),
                    visited: visited.clone(),
                };
                Ok((
                    FindResultItem {
                        path,
                        line,
                        source: if source == VIEW_SOURCE {
                            origin_label(r.get(7)?).to_owned()
                        } else {
                            source.to_owned()
                        },
                        confidence: r.get(6)?,
                        kind: Some(r.get(5)?),
                        name: Some(name),
                        rung: Some(r.get(3)?),
                        snippet: None,
                        function: if mode == FindSubcommand::Refs {
                            r.get(8)?
                        } else {
                            None
                        },
                        caller: if mode == FindSubcommand::Callers {
                            Some(CallerSite {
                                line: r.get(8)?,
                                end_line: r.get(9)?,
                                spelling: r.get(10)?,
                                is_test: r.get(13)?,
                                defined_at: format!(
                                    "{}:{}",
                                    r.get::<_, String>(11)?,
                                    r.get::<_, u32>(12)?
                                ),
                                text: None,
                            })
                        } else {
                            None
                        },
                    },
                    key,
                ))
            },
        )
        .map_err(|e| sqlite_err("find_edges_failed", e))?;
    collect_bounded(
        rows,
        deadline,
        max_rows,
        truncated,
        hit_deadline,
        "find_edges_failed",
    )
}
