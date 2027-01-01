//! Says when a `find` answer is not complete, and what to do next.
//!
//! An answer is either complete or carries `partial: true` and a `notice` that names each
//! gap with the next step. References whose name matches the query but that no edge
//! resolves are counted and listed, so a caller list never drops them silently.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::graph_view::View;
use crate::query::{Deadline, FindSubcommand};
use crate::query_exec::SqliteDeadlineGuard;
use crate::reader::OpenedGeneration;
use crate::schema::get_meta;
use crate::structure::{last_segment, qualifier};

/// From this byte budget an answer carries every notice and the unresolved sites.
pub(crate) const ROOMY_BUDGET: usize = 2000;
/// Below this byte budget `partial` is the only mark.
pub(crate) const NOTICE_BUDGET: usize = 400;
/// Unresolved sites listed in one answer; the count covers all of them.
const MAX_UNRESOLVED_SITES: usize = 5;
/// Time allowed for the completeness checks after the query itself.
const CHECK_ALLOWANCE: Duration = Duration::from_millis(100);

const NOT_ANALYZED: &str = "calls through strings or computed names are not analyzed: check \
`wefton find text <name>` / 經由字串或動態名稱的呼叫未分析：請用 `wefton find text <name>` 查";

/// One reason why an answer is not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gap {
    MoreResults,
    Unscanned,
    ChangesUnchecked,
    BadIndex,
    NoIndex,
    /// Files past the file cap.
    DroppedFiles,
    /// Name parts, read by `find related`.
    DroppedNames,
    /// Text search data.
    DroppedText,
    /// Definitions and references.
    DroppedGraph,
    LiteralSearch,
    ParseFailed,
    UnsupportedLanguage,
    BranchBehind,
    ImpactDepth,
    Unresolved,
}

impl Gap {
    /// A dropped tier never appears on later pages, so at small budgets it
    /// wins over the cut and the more-results hint.
    fn is_dropped(self) -> bool {
        matches!(
            self,
            Self::DroppedFiles
                | Self::DroppedNames
                | Self::DroppedText
                | Self::DroppedGraph
                | Self::LiteralSearch
        )
    }

    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::MoreResults => (
                "more results: repeat with --cursor <next_cursor>",
                "尚有結果：以 --cursor <next_cursor> 再查",
            ),
            Self::Unscanned => (
                "not everything was checked: run again or narrow the query",
                "尚未全部檢查：請再查一次或縮小查詢",
            ),
            Self::ChangesUnchecked => (
                "uncommitted changes not checked (git failed): check `git status`, run again",
                "未提交的變更沒有檢查（git 失敗）：確認 `git status` 後再查",
            ),
            Self::BadIndex => (
                "index unreadable: run `wefton index build --force-full`",
                "索引無法讀取：請執行 `wefton index build --force-full`",
            ),
            Self::NoIndex => (
                "no index: run `wefton index build`",
                "沒有索引：請執行 `wefton index build`",
            ),
            Self::DroppedFiles => (
                "the index holds only the first files (file cap): search the rest with `git grep`",
                "索引只收了前面一部分檔案（檔案數上限）：其餘請用 `git grep` 查",
            ),
            Self::DroppedNames => (
                "index over its size cap: name parts were dropped, so `find related` may miss names",
                "索引超過大小上限：已刪除名稱片段，`find related` 可能漏掉名稱",
            ),
            Self::DroppedText => (
                "index over its size cap: text search data was dropped, search with `git grep`",
                "索引超過大小上限：已刪除全文搜尋資料，請用 `git grep` 查",
            ),
            Self::LiteralSearch => ("No definitions; text search instead", "無定義，改查"),
            Self::DroppedGraph => (
                "index over its size cap: definitions and references were dropped, search with `git grep`",
                "索引超過大小上限：已刪除定義與參照，請用 `git grep` 查",
            ),
            Self::UnsupportedLanguage => (
                "language may be unsupported: try `wefton find text <name>`",
                "可能不支援此語言，請用 `wefton find text <name>` 查詢",
            ),
            Self::ParseFailed => (
                "some files could not be parsed: also use `wefton find text`",
                "部分檔案解析失敗：另用 `wefton find text` 查",
            ),
            Self::BranchBehind => (
                "main index is newer than the branch index: run `wefton index build --space`",
                "主線索引比分支索引新：請執行 `wefton index build --space`",
            ),
            Self::ImpactDepth => (
                "callers beyond 2 levels not followed: run impact on the listed callers",
                "只追兩層呼叫者：請對列出的呼叫者再查 impact",
            ),
            Self::Unresolved => (
                "names not resolved: check the `unresolved` lines",
                "有未解析的名稱：請查看 `unresolved` 所列行",
            ),
        }
    }
}

/// References to the queried name that resolved to no definition.
#[derive(Debug, Clone, Default)]
pub(crate) struct Unresolved {
    /// `None` when the deadline stopped the count.
    pub count: Option<u64>,
    pub sites: Vec<String>,
}

impl Unresolved {
    /// A small answer keeps the count only, so the rows keep their fields.
    pub fn to_json(&self, roomy: bool) -> Value {
        if roomy {
            json!({ "count": self.count, "sites": self.sites, "not_analyzed": NOT_ANALYZED })
        } else {
            json!({ "count": self.count })
        }
    }
}

/// The `notice` line. The compact form keeps a dropped tier first, else the first gap.
/// An answer that the time limit cut off.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cut {
    /// About how many matches there are, when that could be counted.
    pub about: Option<u64>,
    /// Whether `--kind` narrows this query.
    pub takes_kind: bool,
}

impl Cut {
    pub(crate) fn new(subcommand: FindSubcommand, about: Option<u64>) -> Self {
        let takes_kind = matches!(subcommand, FindSubcommand::Symbol | FindSubcommand::Refs);
        Self { about, takes_kind }
    }

    fn text(self, shown: usize) -> String {
        // A count of references misses nothing that was shown.
        let about = self.about.map(|n| n.max(shown as u64));
        let (en_of, zh_of) = match about {
            Some(n) => (format!("about {n}"), format!("約 {n} 筆")),
            None => ("an unknown number".into(), "不明筆數".into()),
        };
        let (en_by, zh_by) = if self.takes_kind {
            ("--path or --kind", "--path 或 --kind")
        } else {
            ("--path", "--path")
        };
        format!(
            "cut after {shown} of {en_of}, narrow it with {en_by} / \
             {zh_of}中只列出 {shown} 筆就中斷：用 {zh_by} 縮小範圍"
        )
    }
}

pub(crate) fn notice(
    gaps: &[Gap],
    has_cursor: bool,
    live_partial: bool,
    compact: bool,
    cut: Option<(Cut, usize)>,
) -> Option<String> {
    let mut all = Vec::with_capacity(gaps.len() + 1);
    if has_cursor {
        all.push(Gap::MoreResults);
    } else if live_partial && gaps.is_empty() && cut.is_none() {
        all.push(Gap::Unscanned);
    }
    all.extend_from_slice(gaps);
    let mut parts: Vec<String> = cut
        .map(|(cut, shown)| cut.text(shown))
        .into_iter()
        .chain(all.iter().map(|gap| {
            let (en, zh) = gap.text();
            format!("{en} / {zh}")
        }))
        .collect();
    if compact {
        // A dropped tier never appears on later pages, so it wins over the
        // cut and the more-results hint (the cursor still pages).
        if let Some(dropped) = all.iter().find(|gap| gap.is_dropped()) {
            let (en, zh) = dropped.text();
            parts = vec![format!("{en} / {zh}")];
        } else {
            parts.truncate(1);
        }
    }
    (!parts.is_empty()).then(|| format!("INCOMPLETE: {}", parts.join(" | ")))
}

/// Everything the completeness check looks at.
pub(crate) struct Assessment<'a> {
    pub subcommand: FindSubcommand,
    pub query: &'a str,
    pub index_state: &'a str,
    pub empty_answer: bool,
    pub base: Option<&'a OpenedGeneration>,
    pub overlay: Option<&'a OpenedGeneration>,
    /// The graph of the current tree, when the query had to build one.
    pub view: Option<&'a View>,
    pub base_behind: bool,
    pub changes_unchecked: bool,
}

/// A size cap drops whole tiers, the word list first. Say so only to the command that
/// reads a dropped one; a file cap leaves files out for every command.
fn lost_what_it_reads(conn: &Connection, subcommand: FindSubcommand) -> Vec<Gap> {
    use FindSubcommand as S;
    let lost = dropped_parts(conn);
    let wanted = match subcommand {
        S::Files => Gap::DroppedFiles,
        S::Text => Gap::DroppedText,
        S::Related => Gap::DroppedNames,
        _ => Gap::DroppedGraph,
    };
    // Past the file cap, every answer misses those files; a combined cap names both.
    let mut out = Vec::new();
    for gap in [Gap::DroppedFiles, wanted] {
        if lost.contains(&gap) && !out.contains(&gap) {
            out.push(gap);
        }
    }
    out
}

/// What a build left out to stay under the file or size cap.
fn dropped_parts(conn: &Connection) -> Vec<Gap> {
    let Some(reason) = get_meta(conn, "degraded_reason").ok().flatten() else {
        return Vec::new();
    };
    let mut lost = Vec::new();
    if reason.contains("file_cap") {
        lost.push(Gap::DroppedFiles);
    }
    if reason.contains("size_cap") {
        // Dropped in this order, the least used part first.
        for (table, gap) in [
            ("idents", Gap::DroppedNames),
            ("trigrams", Gap::DroppedText),
            ("symbols", Gap::DroppedGraph),
        ] {
            let sql = format!("SELECT EXISTS(SELECT 1 FROM {table})");
            if !conn.query_row(&sql, [], |r| r.get(0)).unwrap_or(false) {
                lost.push(gap);
            }
        }
    }
    lost
}

pub(crate) fn dropped_graph(conn: &Connection) -> bool {
    dropped_parts(conn).contains(&Gap::DroppedGraph)
}

/// The lines `index status` shows for [`dropped_parts`].
pub(crate) fn dropped_lines(conn: &Connection) -> Vec<String> {
    dropped_parts(conn)
        .into_iter()
        .map(|gap| {
            let (en, zh) = gap.text();
            format!("{en} / {zh}")
        })
        .collect()
}

/// Normal file policy exclusions do not make a query time out or require a
/// cursor. Name the categories once, across both layers, without exposing a
/// denied path. Parser failures and resource limits have their own notices.
pub(crate) fn omitted(
    mode: FindSubcommand,
    base: Option<&OpenedGeneration>,
    overlay: Option<&OpenedGeneration>,
) -> Vec<&'static str> {
    let mut omitted = Vec::new();
    for generation in base.into_iter().chain(overlay) {
        let Some(counts) = get_meta(&generation.conn, "skip_counts_json")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        else {
            continue;
        };
        for key in [
            "too_large",
            "user_excluded",
            "red_listed",
            "secret_name",
            "binary",
            "non_regular",
            "lock_file",
            "i0_only_generated_or_vendored",
        ] {
            if counts[key].as_u64().unwrap_or(0) == 0 {
                continue;
            }
            let label = match key {
                "red_listed" | "secret_name" => "protected files",
                "i0_only_generated_or_vendored" if mode == FindSubcommand::Files => continue,
                "i0_only_generated_or_vendored" => "generated/vendor",
                _ => key,
            };
            if !omitted.contains(&label) {
                omitted.push(label);
            }
        }
    }
    omitted
}

fn parser_failed(conn: &Connection) -> bool {
    get_meta(conn, "skip_counts_json")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .is_some_and(|v| v["parser_failed"].as_u64().unwrap_or(0) > 0)
}

pub(crate) fn assess(a: &Assessment<'_>, deadline: Deadline<'_>) -> (Vec<Gap>, Option<Unresolved>) {
    use FindSubcommand as S;
    let mut gaps = Vec::new();
    let structural = !matches!(a.subcommand, S::Text | S::Files);
    let edges = matches!(a.subcommand, S::Refs | S::Callers | S::Callees | S::Impact);
    if a.changes_unchecked {
        gaps.push(Gap::ChangesUnchecked);
    }
    if a.index_state == "bad" {
        gaps.push(Gap::BadIndex);
    } else if a.base.is_none()
        && structural
        && (a.empty_answer || matches!(a.subcommand, S::Callers | S::Callees | S::Impact))
    {
        // A live scan can answer a definition or reference query, but an
        // empty answer needs a way to build the missing index. Graph
        // queries always need it, even when there are live matches.
        gaps.push(Gap::NoIndex);
    }
    let opened = || a.base.iter().chain(a.overlay.iter());
    for generation in opened() {
        for gap in lost_what_it_reads(&generation.conn, a.subcommand) {
            if !gaps.contains(&gap) {
                gaps.push(gap);
            }
        }
    }
    if structural && opened().any(|g| parser_failed(&g.conn)) {
        gaps.push(Gap::ParseFailed);
    }
    if edges && a.base_behind {
        gaps.push(Gap::BranchBehind);
    }

    let graph = a.view.map(|v| &v.conn).or_else(|| a.base.map(|b| &b.conn));
    let Some(graph) = graph.filter(|_| edges) else {
        return (gaps, None);
    };
    let check = Deadline {
        at: deadline.at.max(
            deadline
                .clock
                .map_or_else(Instant::now, std::cell::Cell::get)
                + CHECK_ALLOWANCE,
        ),
        clock: deadline.clock,
    };
    let _guard = SqliteDeadlineGuard::arm(graph, check);
    // A view loads two levels only, so it says itself whether there is more.
    let deeper = || match a.view {
        Some(view) => view.deeper,
        None => deeper_callers(graph, a.query).unwrap_or(true),
    };
    if a.subcommand == S::Impact && deeper() {
        gaps.push(Gap::ImpactDepth);
    }
    if a.subcommand == S::Callees {
        return (gaps, None);
    }
    // `find refs` already lists references spelled exactly like the query.
    let listed = (a.subcommand == S::Refs).then_some(a.query);
    let unresolved = unresolved_sites(graph, a.query, listed).unwrap_or_default();
    if unresolved.count != Some(0) {
        gaps.push(Gap::Unresolved);
    }
    (gaps, Some(unresolved))
}

/// True when a caller exists that two levels of callers do not reach.
fn deeper_callers(conn: &Connection, query: &str) -> rusqlite::Result<bool> {
    let target = if query.contains("::") {
        "(qualified_name=?1 OR substr(qualified_name,-length(?2))=?2)"
    } else {
        "(name=?1 AND ?2 IS NOT NULL)"
    };
    let callers_of = "SELECT from_symbol_id FROM edges \
                      WHERE from_symbol_id IS NOT NULL AND to_symbol_id IN";
    let sql = format!(
        "WITH hop0 AS (SELECT symbol_id AS id FROM symbols WHERE {target}),
         hop1(id) AS ({callers_of} hop0),
         hop2(id) AS ({callers_of} hop1)
         SELECT EXISTS(SELECT 1 FROM edges
             WHERE to_symbol_id IN hop2 AND from_symbol_id NOT IN
                 (SELECT id FROM hop0 UNION SELECT id FROM hop1 UNION SELECT id FROM hop2))"
    );
    conn.query_row(&sql, params![query, format!("::{query}")], |r| r.get(0))
}

/// What a reference needs to mean one of the definitions of one name.
#[derive(Default)]
pub(crate) struct Definitions {
    any: bool,
    /// The last segment before the name: a type or a module.
    containers: HashSet<String>,
    /// Path segments of the definitions a module path can reach.
    free_paths: HashSet<String>,
}

impl Definitions {
    pub fn add(&mut self, qualified: &str, kind: &str) {
        self.any = true;
        let path = qualifier(qualified).unwrap_or_default();
        if !path.is_empty() {
            self.containers.insert(last_segment(path).to_owned());
        }
        if matches!(kind, "function" | "macro" | "test") {
            self.free_paths.extend(
                path.split([':', '.'])
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
    }

    /// Whether a reference spelled `name` in `scope` can mean one of them. A bare name
    /// that no edge resolved cannot. A qualified one can through its own container, or
    /// for a free function through a module path that names a part of its path.
    pub fn can_be_meant_by(&self, name: &str, scope: &str) -> bool {
        let Some(prefix) = qualifier(name).filter(|_| self.any) else {
            return false;
        };
        let parts: Vec<&str> = prefix.split([':', '.']).filter(|s| !s.is_empty()).collect();
        let (Some(root), Some(owner)) = (parts.first().copied(), parts.last().copied()) else {
            return false;
        };
        if matches!(root, "std" | "core" | "alloc") {
            return false;
        }
        if matches!(owner, "self" | "Self" | "this") {
            return self.containers.contains(last_segment(scope));
        }
        if self.containers.contains(owner) {
            return true;
        }
        if owner.starts_with(|c: char| c.is_uppercase()) {
            return false;
        }
        // `wefton_process::...` names the directory `process`.
        let names = |part: &str| {
            std::iter::successors(Some(part), |p| p.split_once('_').map(|(_, rest)| rest))
                .any(|p| self.free_paths.contains(p))
        };
        match parts.len() {
            1 => names(root),
            _ => parts[1..].iter().any(|part| names(part)),
        }
    }
}

fn definitions(conn: &Connection, name: &str) -> rusqlite::Result<Definitions> {
    let mut stmt = conn.prepare("SELECT qualified_name, kind FROM symbols WHERE name = ?1")?;
    let mut rows = stmt.query(params![name])?;
    let mut out = Definitions::default();
    while let Some(row) = rows.next()? {
        out.add(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?);
    }
    Ok(out)
}

/// The caller's own package as a path prefix: the crate folder for a `crates/`
/// tree, the repository root for a `src/` tree.
fn caller_package(caller: &str) -> &str {
    let mut parts = caller.split_inclusive('/');
    let first = parts.next().unwrap_or("");
    if first != "crates/" {
        return "";
    }
    &caller[..first.len() + parts.next().unwrap_or("").len()]
}

/// True for `Type::method` where the caller's own package has the type but writes no such
/// method: it is derived or comes with a trait, so no listed definition is meant.
fn is_generated(conn: &Connection, caller: &str, name: &str) -> rusqlite::Result<bool> {
    let method = last_segment(name);
    let Some(owner) = qualifier(name)
        .map(last_segment)
        .filter(|o| o.starts_with(char::is_uppercase) && *o != "Self")
    else {
        return Ok(false);
    };
    let package = caller_package(caller);
    // `support::Store::default`: the module written before the type says which one.
    let module = name
        .rsplit("::")
        .nth(2)
        .filter(|m| !matches!(*m, "crate" | "super" | "self"))
        .unwrap_or_default();
    let of_type = "SELECT path FROM symbols WHERE name = ?1 AND kind = 'type'
        AND substr(path, 1, length(?2)) = ?2";
    let in_module = "(instr(path, '/' || ?4 || '/') > 0 OR instr(path, '/' || ?4 || '.') > 0)";
    let found = |filter: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            &format!("SELECT EXISTS({of_type} AND {filter}) AND ?3 IS NOT NULL"),
            params![owner, package, method, module],
            |r| r.get(0),
        )
    };
    let narrowed = !module.is_empty() && found(in_module)?;
    let (types, methods) = if narrowed {
        let types = format!("{of_type} AND {in_module}");
        (types.clone(), format!("path IN ({types})"))
    } else {
        let types = format!("{of_type} AND ?4 IS NOT NULL");
        (types, "substr(path, 1, length(?2)) = ?2".to_owned())
    };
    conn.query_row(
        &format!(
            "SELECT EXISTS({types}) AND NOT EXISTS(SELECT 1 FROM symbols WHERE name = ?3
             AND {methods} AND instr(qualified_name, ?1 || '::' || ?3) > 0)"
        ),
        params![owner, package, method, module],
        |r| r.get(0),
    )
}

/// Foreign roots name no local file: `use std::fs::File;` can never be a dangling
/// local import, even when the queried name has no definition left.
fn is_foreign_import(name: &str) -> bool {
    let root = qualifier(name).and_then(|prefix| prefix.split([':', '.']).find(|s| !s.is_empty()));
    matches!(root, Some("std" | "core" | "alloc"))
}

/// References to the name that no edge resolves. With no definition left (deleted or
/// renamed) every one matters; otherwise only those that can mean a definition.
fn unresolved_sites(
    conn: &Connection,
    query: &str,
    listed: Option<&str>,
) -> rusqlite::Result<Unresolved> {
    let last = last_segment(query);
    let targets = definitions(conn, last)?;
    let suffix = format!("::{query}");
    let mut candidates: Vec<i64> = Vec::new();
    {
        // The name index alone answers which references are spelled like the query.
        let mut stmt =
            conn.prepare("SELECT ref_id, name FROM ref_sites INDEXED BY idx_refs_name")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name = row.get_ref(1)?.as_str().unwrap_or_default();
            if last_segment(name) == last
                && (name == query || name.ends_with(&suffix) || !query.contains("::"))
                && listed != Some(name)
            {
                candidates.push(row.get(0)?);
            }
        }
    }
    let resolved: BTreeSet<i64> = {
        let mut stmt = conn.prepare(
            "SELECT e.ref_id FROM symbols s JOIN edges e ON e.to_symbol_id = s.symbol_id
             WHERE s.name = ?1",
        )?;
        let rows = stmt.query_map(params![last], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut stmt =
        conn.prepare("SELECT path, line, name, kind, scope FROM refs WHERE ref_id = ?1")?;
    let mut sites = Vec::new();
    for id in candidates.iter().filter(|id| !resolved.contains(id)) {
        let (path, line, name, kind, scope): (String, u32, String, String, String) = stmt
            .query_row(params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        // Imports name a path too: `use foo::gone;` dangles exactly like a call
        // once `gone` is deleted or renamed. A live name keeps its imports
        // out: an unresolved import of one is a resolution gap (a re-export
        // the index does not follow), never a missing answer. Foreign roots
        // name no local file, so they stay out even for a deleted name.
        if kind == "call"
            && (!targets.any
                || targets.can_be_meant_by(&name, &scope) && !is_generated(conn, &path, &name)?)
            || kind == "import" && !targets.any && !is_foreign_import(&name)
        {
            sites.push((path, line, name));
        }
    }
    sites.sort();
    Ok(Unresolved {
        count: Some(sites.len() as u64),
        sites: sites
            .iter()
            .take(MAX_UNRESOLVED_SITES)
            .map(|(path, line, name)| format!("{path}:{line} {name}"))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_caps_name_both_drops() {
        let conn = Connection::open_in_memory().expect("db");
        conn.execute_batch(
            "CREATE TABLE meta(key TEXT, value TEXT); \
             INSERT INTO meta VALUES('degraded_reason', 'file_cap,size_cap'); \
             CREATE TABLE idents(x); CREATE TABLE trigrams(x); CREATE TABLE symbols(x);",
        )
        .expect("seed");
        let text = lost_what_it_reads(&conn, FindSubcommand::Text);
        assert_eq!(text, vec![Gap::DroppedFiles, Gap::DroppedText]);
        let files = lost_what_it_reads(&conn, FindSubcommand::Files);
        assert_eq!(files, vec![Gap::DroppedFiles]);
    }

    #[test]
    fn caller_package_is_the_crate_not_two_segments() {
        assert_eq!(
            caller_package("crates/code-index/src/query.rs"),
            "crates/code-index/"
        );
        assert_eq!(caller_package("crates/a/tests/it.rs"), "crates/a/");
        assert_eq!(caller_package("src/query.rs"), "");
        assert_eq!(caller_package("main.rs"), "");
    }

    #[test]
    fn generated_check_sees_a_src_layout_package() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE symbols(name TEXT, kind TEXT, path TEXT, qualified_name TEXT);
             INSERT INTO symbols VALUES
                ('Owner', 'type', 'src/owner.rs', 'src::owner::Owner');",
        )
        .unwrap();
        assert!(
            is_generated(&conn, "src/call.rs", "Owner::default").unwrap(),
            "the type sits in the caller's own package"
        );
        conn.execute(
            "INSERT INTO symbols VALUES ('default', 'method', 'src/owner.rs', 'src::owner::Owner::default')",
            [],
        )
        .unwrap();
        assert!(
            !is_generated(&conn, "src/call.rs", "Owner::default").unwrap(),
            "a written method is meant"
        );
    }

    #[test]
    fn compact_notice_keeps_a_dropped_gap() {
        let cut = Cut::new(FindSubcommand::Refs, Some(100));
        let note = notice(&[Gap::DroppedText], true, false, true, Some((cut, 5))).unwrap();
        assert!(
            note.contains("text search data was dropped"),
            "a dropped tier never appears later: {note}"
        );
        assert!(!note.contains("cut after"), "{note}");
        let note = notice(&[Gap::Unscanned], true, false, true, Some((cut, 5))).unwrap();
        assert!(note.contains("cut after 5 of about 100"), "{note}");
    }

    #[test]
    fn cut_hint_names_kind_only_where_kind_exists() {
        let cut = Cut::new(FindSubcommand::Symbol, Some(100));
        let note = notice(&[], false, false, false, Some((cut, 5))).unwrap();
        assert!(note.contains("--path or --kind"), "{note}");
        assert!(note.contains("--path 或 --kind"), "{note}");
        let cut = Cut::new(FindSubcommand::Text, Some(100));
        let note = notice(&[], false, false, false, Some((cut, 5))).unwrap();
        assert!(note.contains("narrow it with --path /"), "{note}");
        assert!(!note.contains("--kind"), "{note}");
        assert!(note.contains("中只列出 5 筆就中斷"), "{note}");
        assert!(note.contains("縮小範圍"), "{note}");
    }
}
