//! What an answer holds when its time limit passed: the matches found nearest to the
//! definition, and about how many there are. Never an empty list without them.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use wefton_foundation::core_error::WeftonError;

use crate::query::{Deadline, FindRequest, FindSubcommand};
use crate::query_cursor::Source;
use crate::query_exec::{DbPhaseCtx, SqliteDeadlineGuard, run_db_phase};
use crate::query_live::FindResultItem;
use crate::structure::last_segment;
use crate::text_layer::TextIndexBackend;

/// Time allowed for reading what can be returned at once.
const PARTIAL_ALLOWANCE: Duration = Duration::from_millis(250);
/// Time allowed for counting all matches.
const COUNT_ALLOWANCE: Duration = Duration::from_millis(100);
/// Rows read and sorted by nearness; far more than one answer holds.
const MAX_READ: usize = 2000;

fn allow(conn: &Connection, time: Duration) -> Option<SqliteDeadlineGuard> {
    SqliteDeadlineGuard::arm(conn, Deadline::from(Instant::now() + time))
}

/// 0 the same file, 1 the same folder, 2 the same package, 3 elsewhere.
fn distance(path: &str, definitions: &[String]) -> u8 {
    fn folder(p: &str) -> &str {
        p.rsplit_once('/').map_or("", |(dir, _)| dir)
    }
    fn package(p: &str) -> (Option<&str>, Option<&str>) {
        let mut parts = p.split('/');
        (parts.next(), parts.next())
    }
    definitions
        .iter()
        .map(|d| {
            if d == path {
                0
            } else if folder(d) == folder(path) {
                1
            } else if package(d) == package(path) {
                2
            } else {
                3
            }
        })
        .min()
        .unwrap_or(3)
}

fn rank(confidence: &str) -> u8 {
    match confidence {
        "high" => 0,
        "medium" => 1,
        _ => 2,
    }
}

/// Unsorted statements, so that the first rows arrive at once. The joined
/// statements also select the queried target's qualified name (never shown):
/// a qualified query filters on the target, not on the row's own spelling
/// (a caller, a callee, a call site).
fn statements(subcommand: FindSubcommand) -> &'static [&'static str] {
    const RESOLVED: &str = "SELECT r.path,r.line,r.name,e.kind,e.rung,e.confidence,\
        target.qualified_name,(SELECT qualified_name FROM symbols WHERE symbol_id=r.caller_symbol_id) \
        FROM symbols target CROSS JOIN edges e ON e.to_symbol_id=target.symbol_id \
        CROSS JOIN refs r ON r.ref_id=e.ref_id WHERE target.name=?1";
    match subcommand {
        FindSubcommand::Refs => &[
            RESOLVED,
            "SELECT path,line,name,kind,'name','lead',NULL,(SELECT qualified_name FROM symbols WHERE symbol_id=r.caller_symbol_id) FROM refs r WHERE name=?2",
        ],
        FindSubcommand::Callers | FindSubcommand::Impact => {
            &["SELECT coalesce(c.path,r.path),coalesce(c.line,r.line),\
             coalesce(c.qualified_name,r.name),'caller',e.rung,e.confidence,\
             target.qualified_name \
             FROM symbols target CROSS JOIN edges e ON e.to_symbol_id=target.symbol_id \
             CROSS JOIN refs r ON r.ref_id=e.ref_id \
             LEFT JOIN symbols c ON c.symbol_id=e.from_symbol_id \
             WHERE target.name=?1 AND e.kind='call'"]
        }
        FindSubcommand::Callees => &["SELECT c.path,c.line,c.qualified_name,'callee',e.rung,\
             e.confidence,target.qualified_name FROM symbols target CROSS JOIN edges e \
             ON e.from_symbol_id=target.symbol_id CROSS JOIN symbols c \
             ON c.symbol_id=e.to_symbol_id WHERE target.name=?1 AND e.kind='call'"],
        FindSubcommand::Symbol => {
            &["SELECT path,line,qualified_name,kind,'exact','high' FROM symbols WHERE name=?1"]
        }
        _ => &[],
    }
}

/// Added time for a text or file scan that had found nothing when the limit passed.
const SCAN_GRACE: Duration = Duration::from_millis(500);

/// What the base index gives after the time limit passed with nothing found: an indexed
/// lookup by nearness, or for a scan one more allowance (not with a test clock).
pub(crate) fn read_after_limit(
    request: &FindRequest,
    conn: &Connection,
    changed: &BTreeSet<String>,
    text_backend: &dyn TextIndexBackend,
    (page_byte_target, real_clock): (usize, bool),
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<FindResultItem>, WeftonError> {
    if !statements(request.subcommand).is_empty() {
        return Ok(nearest(conn, request, changed, "base"));
    }
    if !real_clock {
        return Ok(Vec::new());
    }
    let (mut page_buf, mut est_bytes, mut progress_cursor) = (Vec::new(), 0, None);
    let (mut stale_paths, mut dropped_stale) = (BTreeSet::new(), 0);
    let (mut stopped_early, mut stopped_by_deadline) = (false, false);
    let engine = crate::exclusions::ExclusionEngine::compile(&crate::exclusions::ExclusionConfig {
        data_dir: request.data_dir.clone(),
        ..Default::default()
    })
    .ok();
    let guard_root = request
        .worktree_root
        .as_deref()
        .or(request.repo_root.as_deref());
    let mut ctx = DbPhaseCtx {
        exclusion: engine.as_ref(),
        guard_root,
        request,
        conn,
        source_label: "base",
        shadow: None,
        text_backend,
        live_dirty_set: changed,
        stale_paths: &mut stale_paths,
        dropped_stale: &mut dropped_stale,
        deadline: Deadline::from(Instant::now() + SCAN_GRACE),
        page_byte_target,
        page_buf: &mut page_buf,
        est_bytes: &mut est_bytes,
        progress_cursor: &mut progress_cursor,
        stopped_early: &mut stopped_early,
        stopped_by_deadline: &mut stopped_by_deadline,
        stage_hook: &mut |_, _| {},
        whose,
    };
    run_db_phase(&mut ctx, None, Source::Base)?;
    Ok(page_buf.into_iter().map(|(item, _)| item).collect())
}

/// Matches found within a short allowance, strongest and nearest first. Paths in
/// `changed` are left out: the index no longer describes them.
fn nearest(
    conn: &Connection,
    request: &FindRequest,
    changed: &BTreeSet<String>,
    source: &str,
) -> Vec<FindResultItem> {
    let name = last_segment(&request.query);
    let _guard = allow(conn, PARTIAL_ALLOWANCE);
    let definitions: Vec<String> = conn
        .prepare("SELECT path FROM symbols WHERE name=?1 LIMIT 64")
        .and_then(|mut stmt| {
            stmt.query_map(params![name], |r| r.get(0))?
                .collect::<Result<_, _>>()
        })
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (index, sql) in statements(request.subcommand).iter().enumerate() {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        // The plain reference list is spelled like the query, qualifier included.
        let wanted = if index == 0 {
            name
        } else {
            request.query.as_str()
        };
        let rows = if index == 0 {
            stmt.query(params![wanted])
        } else {
            stmt.query(params![None::<String>, wanted])
        };
        let Ok(mut rows) = rows else {
            continue;
        };
        // An interrupted statement keeps the rows read before it.
        while found.len() < MAX_READ {
            let Ok(Some(row)) = rows.next() else {
                break;
            };
            let read = || -> rusqlite::Result<FindResultItem> {
                Ok(FindResultItem {
                    function: if request.subcommand == FindSubcommand::Refs {
                        row.get(7)?
                    } else {
                        None
                    },
                    caller: None,
                    path: row.get(0)?,
                    line: row.get(1)?,
                    name: Some(row.get(2)?),
                    kind: Some(row.get(3)?),
                    rung: Some(row.get(4)?),
                    confidence: row.get(5)?,
                    source: source.to_owned(),
                    snippet: None,
                })
            };
            let Ok(item) = read() else {
                break;
            };
            if changed.contains(&item.path) || !request.keeps(&item) {
                continue;
            }
            // A qualified query answers its qualified target, like the main
            // path; rows for another target are another query's answer. The
            // joined statements carry the target in the seventh column; the
            // plain lists match the query's own spelling already.
            let target: Option<String> = row.get(6).ok();
            let answers = target.as_deref().unwrap_or_default();
            let answers = if answers.is_empty() {
                item.name.as_deref().unwrap_or("")
            } else {
                answers
            };
            if !qualifier_keeps(&request.query, answers) {
                continue;
            }
            if seen.insert((item.path.clone(), item.line, item.name.clone())) {
                found.push(item);
            }
        }
    }
    if let (Ok(engine), Some(root)) = (
        crate::exclusions::ExclusionEngine::compile(&crate::exclusions::ExclusionConfig {
            data_dir: request.data_dir.clone(),
            ..Default::default()
        }),
        request
            .worktree_root
            .as_deref()
            .or(request.repo_root.as_deref()),
    ) {
        found.retain(|item| engine.classify_protected(root, &item.path).is_none());
    }
    found.sort_by_cached_key(|i| {
        (
            rank(&i.confidence),
            distance(&i.path, &definitions),
            i.path.clone(),
            i.line,
        )
    });
    found
}

/// Whether a fallback row answers `query`: a qualified query matches qualified
/// names only, like the main path; anything else matches by last segment.
fn qualifier_keeps(query: &str, name: &str) -> bool {
    if !query.contains("::") {
        return true;
    }
    name == query || name.ends_with(&format!("::{query}"))
}

/// About how many matches there are; `None` when that cannot be told cheaply.
pub(crate) fn about(conn: &Connection, request: &FindRequest) -> Option<u64> {
    let table = match request.subcommand {
        FindSubcommand::Refs | FindSubcommand::Callers | FindSubcommand::Impact => "refs",
        FindSubcommand::Symbol => "symbols",
        _ => return None,
    };
    let _guard = allow(conn, COUNT_ALLOWANCE);
    let prefix = request.path_prefix.as_deref().unwrap_or("");
    let filter = if prefix.is_empty() {
        "?2=''"
    } else {
        "(path=?2 OR substr(path,1,length(?2)+1)=?2||'/')"
    };
    // A qualified query counts qualified names, like the main path, and
    // `--kind` narrows the same kind column the rows report.
    let qualified = request.query.contains("::");
    let column = if table == "symbols" && qualified {
        "qualified_name"
    } else {
        "name"
    };
    let wanted = if qualified {
        request.query.as_str()
    } else {
        last_segment(&request.query)
    };
    let mut sql = format!("SELECT count(*) FROM {table} WHERE ({column}=?1");
    let mut args: Vec<String> = vec![wanted.to_owned(), prefix.to_owned()];
    if qualified {
        sql.push_str(&format!(" OR substr({column},-length(?3))=?3)"));
        args.push(format!("::{wanted}"));
    } else {
        sql.push(')');
    }
    sql.push_str(&format!(" AND {filter}"));
    if let Some(kind) = request.kind.as_deref() {
        let at = args.len() + 1;
        sql.push_str(&format!(" AND kind=?{at}"));
        args.push(kind.to_owned());
    }
    conn.query_row(&sql, rusqlite::params_from_iter(args), |r| {
        r.get::<_, i64>(0)
    })
    .ok()
    .and_then(|n| u64::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn nearness_is_file_then_folder_then_package() {
        let at = ["crates/a/src/x.rs".to_owned()];
        assert_eq!(distance("crates/a/src/x.rs", &at), 0);
        assert_eq!(distance("crates/a/src/y.rs", &at), 1);
        assert_eq!(distance("crates/a/tests/y.rs", &at), 2);
        assert_eq!(distance("crates/b/src/x.rs", &at), 3);
    }

    fn seeded() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE symbols(symbol_id INTEGER, path TEXT, name TEXT, qualified_name TEXT, kind TEXT);
             CREATE TABLE refs(ref_id INTEGER, file_id INTEGER, path TEXT, line INTEGER, name TEXT, kind TEXT, caller_symbol_id INTEGER);
             CREATE TABLE edges(ref_id INTEGER, from_symbol_id INTEGER, to_symbol_id INTEGER, kind TEXT, rung TEXT, confidence TEXT);
             INSERT INTO symbols VALUES
                (1, 'a.rs', 'default', 'A::Store::default', 'method'),
                (2, 'b.rs', 'default', 'B::Other::default', 'method');
             INSERT INTO refs VALUES
                (1, 1, 'u.rs', 1, 'Store::default', 'call', NULL),
                (2, 2, 'v.rs', 2, 'default', 'call', NULL),
                (3, 3, 'w.rs', 3, 'Store::default', 'import', NULL);
             INSERT INTO edges VALUES
                (1, NULL, 1, 'call', 'exact', 'high'),
                (2, NULL, 2, 'call', 'exact', 'high');",
        )
        .unwrap();
        conn
    }

    fn refs_request(query: &str) -> FindRequest {
        FindRequest::new(FindSubcommand::Refs, query, "repo", PathBuf::from("index"))
    }

    fn callers_request(query: &str) -> FindRequest {
        FindRequest::new(
            FindSubcommand::Callers,
            query,
            "repo",
            PathBuf::from("index"),
        )
    }

    fn callees_request(query: &str) -> FindRequest {
        FindRequest::new(
            FindSubcommand::Callees,
            query,
            "repo",
            PathBuf::from("index"),
        )
    }

    fn seeded_callers() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE symbols(symbol_id INTEGER, path TEXT, name TEXT, qualified_name TEXT, kind TEXT, line INTEGER);
             CREATE TABLE refs(ref_id INTEGER, file_id INTEGER, path TEXT, line INTEGER, name TEXT, kind TEXT, caller_symbol_id INTEGER);
             CREATE TABLE edges(ref_id INTEGER, from_symbol_id INTEGER, to_symbol_id INTEGER, kind TEXT, rung TEXT, confidence TEXT);
             INSERT INTO symbols VALUES
                (1, 'store.rs', 'default', 'A::Store::default', 'method', 5),
                (2, 'app.rs', 'run', 'App::run', 'fn', 3);
             INSERT INTO refs VALUES
                (1, 1, 'app.rs', 10, 'Store::default', 'call', 2);
             INSERT INTO edges VALUES
                (1, 2, 1, 'call', 'exact', 'high');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn fallback_rows_keep_the_qualifier() {
        let conn = seeded();
        let rows = nearest(
            &conn,
            &refs_request("Store::default"),
            &BTreeSet::new(),
            "base",
        );
        let names: Vec<_> = rows.iter().map(|row| row.name.clone().unwrap()).collect();
        assert!(
            names.iter().all(|name| name.contains("Store")),
            "bare last-segment rows are another query's answer: {names:?}"
        );
        assert!(!names.is_empty());
        let rows = nearest(&conn, &refs_request("default"), &BTreeSet::new(), "base");
        assert_eq!(rows.len(), 2, "an unqualified query keeps every spelling");
    }

    #[test]
    fn fallback_rows_filter_on_the_queried_target() {
        // Qualified callers/callees/refs filter on the queried target, not
        // on the row's own spelling (a caller, a callee, a call site).
        let conn = seeded_callers();
        let rows = nearest(
            &conn,
            &callers_request("Store::default"),
            &BTreeSet::new(),
            "base",
        );
        assert_eq!(rows.len(), 1, "callers of Store::default: {rows:?}");
        assert_eq!(rows[0].name.as_deref(), Some("App::run"));
        let impact = FindRequest::new(
            FindSubcommand::Impact,
            "Store::default",
            "repo",
            PathBuf::from("index"),
        );
        let rows = nearest(&conn, &impact, &BTreeSet::new(), "base");
        assert_eq!(rows.len(), 1, "impact of Store::default: {rows:?}");
        let rows = nearest(
            &conn,
            &callees_request("App::run"),
            &BTreeSet::new(),
            "base",
        );
        assert_eq!(rows.len(), 1, "callees of App::run: {rows:?}");
        assert_eq!(rows[0].name.as_deref(), Some("A::Store::default"));
        let rows = nearest(
            &conn,
            &refs_request("A::Store::default"),
            &BTreeSet::new(),
            "base",
        );
        assert_eq!(rows.len(), 1, "refs of A::Store::default: {rows:?}");
        assert_eq!(rows[0].function.as_deref(), Some("App::run"));
        // Another target's rows are another query's answer.
        let rows = nearest(
            &conn,
            &callers_request("Other::default"),
            &BTreeSet::new(),
            "base",
        );
        assert!(rows.is_empty(), "{rows:?}");
    }

    #[test]
    fn about_matches_literal_qualified_suffixes() {
        let conn = seeded();
        conn.execute(
            "INSERT INTO refs VALUES (4,1,'v.rs',4,'A::Store::default','call',NULL)",
            [],
        )
        .unwrap();
        assert_eq!(about(&conn, &refs_request("store::default")), Some(0));
        assert_eq!(about(&conn, &refs_request("St_re::default")), Some(0));
        assert_eq!(about(&conn, &refs_request("Store::default")), Some(3));
    }

    #[test]
    fn about_counts_the_qualifier_and_the_kind() {
        let conn = seeded();
        assert_eq!(about(&conn, &refs_request("Store::default")), Some(2));
        assert_eq!(about(&conn, &refs_request("default")), Some(1));
        let mut kinded = refs_request("Store::default");
        kinded.kind = Some("call".into());
        assert_eq!(about(&conn, &kinded), Some(1));
        let mut kinded = refs_request("default");
        kinded.kind = Some("import".into());
        assert_eq!(about(&conn, &kinded), Some(0));
    }
}
