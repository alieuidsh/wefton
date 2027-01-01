//! Call graph of the tree as it is now, built for one query.
//!
//! An index generation resolves edges over its own tree. Once a branch overlay or a changed
//! worktree file differs from that tree, its edges are wrong: calls are missing, and deleted
//! or renamed definitions still have callers. So such a query resolves a small graph of its
//! own, over the unchanged rows of the generations and the rows of the changed files. Only
//! the names the query touches are loaded and resolved.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params};
use wefton_foundation::core_error::WeftonError;

use crate::query::{Deadline, FindSubcommand};
use crate::query_complete::Definitions;
use crate::schema::{create_tables, sqlite_err};
use crate::structure::{
    EdgeKind, ExtractedRef, ExtractedSymbol, StoredRef, StoredSymbol, SymbolKind, first_segment,
    last_segment, qualifier, resolve_references,
};

/// Where a row came from, kept per file in the in-memory view.
pub(crate) const FROM_BASE: i64 = 0;
pub(crate) const FROM_OVERLAY: i64 = 1;
pub(crate) const FROM_WORKTREE: i64 = 2;

/// Levels of callers `impact` follows.
const IMPACT_ROUNDS: usize = 2;

/// The graph one query resolved.
pub(crate) struct View {
    pub conn: Connection,
    /// `impact`: something refers to a caller of the last level.
    pub deeper: bool,
}

/// Structure of one changed worktree file.
pub(crate) struct LiveStructure {
    pub path: String,
    pub symbols: Vec<ExtractedSymbol>,
    pub refs: Vec<ExtractedRef>,
}

/// One generation and the paths a newer layer replaces.
pub(crate) struct Layer<'a> {
    pub conn: &'a Connection,
    pub origin: i64,
    pub hidden: BTreeSet<String>,
}

#[derive(Clone)]
struct Sym {
    origin: i64,
    path: String,
    name: String,
    qualified: String,
    kind: SymbolKind,
    scope: String,
    line: u32,
    end_line: u32,
    col: u32,
}

#[derive(Clone)]
struct Ref {
    origin: i64,
    path: String,
    name: String,
    kind: EdgeKind,
    scope: String,
    /// The calling definition.
    caller: Option<Sym>,
    line: u32,
    col: u32,
}

type SymKey = (String, u32, String);

fn key(sym: &Sym) -> SymKey {
    (sym.path.clone(), sym.line, sym.qualified.clone())
}

/// Identity of one reference across scans.
fn place(r: &Ref) -> (String, u32, u32, String) {
    (r.path.clone(), r.line, r.col, r.name.clone())
}

fn err(e: rusqlite::Error) -> WeftonError {
    sqlite_err("find_graph_view_failed", e)
}

struct Sources<'a> {
    layers: &'a [Layer<'a>],
    live: &'a [LiveStructure],
    deadline: Deadline<'a>,
}

impl Sources<'_> {
    fn live_symbol(file: &LiveStructure, s: &ExtractedSymbol) -> Sym {
        Sym {
            origin: FROM_WORKTREE,
            path: file.path.clone(),
            name: s.name.clone(),
            qualified: s.qualified_name.clone(),
            kind: s.kind,
            scope: s.scope.clone(),
            line: s.line,
            end_line: s.end_line,
            col: s.col,
        }
    }

    /// Every definition with one of `names`.
    fn symbols(&self, names: &BTreeSet<String>) -> Result<Vec<Sym>, WeftonError> {
        let mut out = Vec::new();
        for layer in self.layers {
            let mut stmt = layer
                .conn
                .prepare(
                    "SELECT path, name, qualified_name, kind, scope, line, end_line, col \
                     FROM symbols WHERE name = ?1",
                )
                .map_err(err)?;
            for name in names {
                let mut rows = stmt.query(params![name]).map_err(err)?;
                while let Some(r) = rows.next().map_err(err)? {
                    let path: String = r.get(0).map_err(err)?;
                    let kind: String = r.get(3).map_err(err)?;
                    let Some(kind) = SymbolKind::parse(&kind) else {
                        continue;
                    };
                    if layer.hidden.contains(&path) {
                        continue;
                    }
                    out.push(Sym {
                        origin: layer.origin,
                        path,
                        name: r.get(1).map_err(err)?,
                        qualified: r.get(2).map_err(err)?,
                        kind,
                        scope: r.get(4).map_err(err)?,
                        line: r.get(5).map_err(err)?,
                        end_line: r.get(6).map_err(err)?,
                        col: r.get(7).map_err(err)?,
                    });
                }
            }
        }
        for file in self.live {
            out.extend(
                file.symbols
                    .iter()
                    .filter(|s| names.contains(&s.name))
                    .map(|s| Self::live_symbol(file, s)),
            );
        }
        Ok(out)
    }

    /// References whose last segment is in `names` and that `keep(name, scope)` accepts.
    /// The scan reads the name index only. `None` when time ran out.
    fn refs_named(
        &self,
        names: &BTreeSet<String>,
        keep: &dyn Fn(&str, &str) -> bool,
    ) -> Result<Option<Vec<Ref>>, WeftonError> {
        let mut out = Vec::new();
        for layer in self.layers {
            let mut ids: Vec<i64> = Vec::new();
            let mut stmt = layer
                .conn
                .prepare("SELECT ref_id, name FROM ref_sites INDEXED BY idx_refs_name")
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            let mut seen = 0u64;
            while let Some(r) = rows.next().map_err(err)? {
                seen += 1;
                if seen.is_multiple_of(4096) && self.deadline.expired() {
                    return Ok(None);
                }
                let name = r.get_ref(1).map_err(err)?.as_str().unwrap_or_default();
                if names.contains(last_segment(name)) {
                    ids.push(r.get(0).map_err(err)?);
                }
            }
            if !self.load(layer, &ids, keep, &mut out)? {
                return Ok(None);
            }
        }
        for (path, r, caller) in self.live_refs() {
            if names.contains(last_segment(&r.name)) && keep(&r.name, &r.scope) {
                out.push(Self::live_ref(path, r, caller));
            }
        }
        Ok(Some(out))
    }

    /// Whether any reference can mean one of `wanted`; reads the name index only.
    fn refers_to(
        &self,
        wanted: &BTreeMap<String, Definitions>,
    ) -> Result<Option<bool>, WeftonError> {
        let means = |name: &str| {
            wanted
                .get(last_segment(name))
                .is_some_and(|d| qualifier(name).is_none() || d.can_be_meant_by(name, ""))
        };
        if wanted.is_empty() {
            return Ok(Some(false));
        }
        for layer in self.layers {
            let mut stmt = layer
                .conn
                .prepare("SELECT path, name FROM refs")
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            let mut seen = 0u64;
            while let Some(r) = rows.next().map_err(err)? {
                seen += 1;
                if seen.is_multiple_of(4096) && self.deadline.expired() {
                    return Ok(None);
                }
                let path = r.get_ref(0).map_err(err)?.as_str().unwrap_or_default();
                let name = r.get_ref(1).map_err(err)?.as_str().unwrap_or_default();
                if !layer.hidden.contains(path) && means(name) {
                    return Ok(Some(true));
                }
            }
        }
        Ok(Some(self.live_refs().any(|(_, r, _)| means(&r.name))))
    }

    /// Imports in `files` whose last segment is in `names`.
    fn imports_named(
        &self,
        names: &BTreeSet<String>,
        files: &BTreeSet<String>,
    ) -> Result<Option<Vec<Ref>>, WeftonError> {
        let mut out = Vec::new();
        for layer in self.layers {
            let mut ids: Vec<i64> = Vec::new();
            let mut stmt = layer
                .conn
                .prepare("SELECT ref_id, path, name FROM refs WHERE kind = 'import'")
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            let mut seen = 0u64;
            while let Some(r) = rows.next().map_err(err)? {
                seen += 1;
                if seen.is_multiple_of(4096) && self.deadline.expired() {
                    return Ok(None);
                }
                let path = r.get_ref(1).map_err(err)?.as_str().unwrap_or_default();
                let name = r.get_ref(2).map_err(err)?.as_str().unwrap_or_default();
                if files.contains(path) && names.contains(last_segment(name)) {
                    ids.push(r.get(0).map_err(err)?);
                }
            }
            if !self.load(layer, &ids, &|_, _| true, &mut out)? {
                return Ok(None);
            }
        }
        for (path, r, caller) in self.live_refs() {
            if r.kind == EdgeKind::Import
                && files.contains(path)
                && names.contains(last_segment(&r.name))
            {
                out.push(Self::live_ref(path, r, caller));
            }
        }
        Ok(Some(out))
    }

    /// References made inside one of `targets`.
    fn refs_inside(&self, targets: &BTreeSet<SymKey>) -> Result<Option<Vec<Ref>>, WeftonError> {
        let names: BTreeSet<String> = targets
            .iter()
            .map(|t| last_segment(&t.2).to_owned())
            .collect();
        let mut out = Vec::new();
        for layer in self.layers {
            let mut callers = BTreeSet::new();
            let mut stmt = layer
                .conn
                .prepare(
                    "SELECT symbol_id, path, line, qualified_name FROM symbols WHERE name = ?1",
                )
                .map_err(err)?;
            for name in &names {
                let mut rows = stmt.query(params![name]).map_err(err)?;
                while let Some(r) = rows.next().map_err(err)? {
                    let at = (
                        r.get(1).map_err(err)?,
                        r.get(2).map_err(err)?,
                        r.get(3).map_err(err)?,
                    );
                    if targets.contains(&at) {
                        callers.insert(r.get::<_, i64>(0).map_err(err)?);
                    }
                }
            }
            let mut ids: Vec<i64> = Vec::new();
            let mut stmt = layer
                .conn
                .prepare("SELECT ref_id, caller_symbol_id FROM ref_sites")
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            let mut seen = 0u64;
            while let Some(r) = rows.next().map_err(err)? {
                seen += 1;
                if seen.is_multiple_of(4096) && self.deadline.expired() {
                    return Ok(None);
                }
                if r.get::<_, Option<i64>>(1)
                    .map_err(err)?
                    .is_some_and(|id| callers.contains(&id))
                {
                    ids.push(r.get(0).map_err(err)?);
                }
            }
            if !self.load(layer, &ids, &|_, _| true, &mut out)? {
                return Ok(None);
            }
        }
        for (path, r, caller) in self.live_refs() {
            if caller.as_ref().is_some_and(|c| targets.contains(&key(c))) {
                out.push(Self::live_ref(path, r, caller));
            }
        }
        Ok(Some(out))
    }

    fn load(
        &self,
        layer: &Layer<'_>,
        ids: &[i64],
        keep: &dyn Fn(&str, &str) -> bool,
        out: &mut Vec<Ref>,
    ) -> Result<bool, WeftonError> {
        let mut stmt = layer
            .conn
            .prepare(
                "SELECT r.path, r.name, r.kind, r.scope, r.line, r.col, c.path, c.name, \
                        c.qualified_name, c.kind, c.scope, c.line, c.end_line, c.col \
                 FROM refs r LEFT JOIN symbols c ON c.symbol_id = r.caller_symbol_id \
                 WHERE r.ref_id = ?1",
            )
            .map_err(err)?;
        for (index, id) in ids.iter().enumerate() {
            if index.is_multiple_of(512) && self.deadline.expired() {
                return Ok(false);
            }
            let mut rows = stmt.query(params![id]).map_err(err)?;
            let Some(r) = rows.next().map_err(err)? else {
                continue;
            };
            let path: String = r.get(0).map_err(err)?;
            let name: String = r.get(1).map_err(err)?;
            let scope: String = r.get(3).map_err(err)?;
            if layer.hidden.contains(&path) || !keep(&name, &scope) {
                continue;
            }
            let caller = match r.get::<_, Option<String>>(6).map_err(err)? {
                Some(at) => {
                    let kind: String = r.get(9).map_err(err)?;
                    match SymbolKind::parse(&kind) {
                        Some(kind) => Some(Sym {
                            origin: layer.origin,
                            path: at,
                            name: r.get(7).map_err(err)?,
                            qualified: r.get(8).map_err(err)?,
                            kind,
                            scope: r.get(10).map_err(err)?,
                            line: r.get(11).map_err(err)?,
                            end_line: r.get(12).map_err(err)?,
                            col: r.get(13).map_err(err)?,
                        }),
                        None => None,
                    }
                }
                None => None,
            };
            let kind: String = r.get(2).map_err(err)?;
            out.push(Ref {
                origin: layer.origin,
                path,
                name,
                kind: EdgeKind::parse(&kind).unwrap_or(EdgeKind::Call),
                scope,
                caller,
                line: r.get(4).map_err(err)?,
                col: r.get(5).map_err(err)?,
            });
        }
        Ok(true)
    }

    fn live_refs(&self) -> impl Iterator<Item = (&str, &ExtractedRef, Option<Sym>)> {
        self.live.iter().flat_map(|file| {
            let defined: BTreeMap<&str, &ExtractedSymbol> = file
                .symbols
                .iter()
                .map(|s| (s.qualified_name.as_str(), s))
                .collect();
            file.refs.iter().map(move |r| {
                let caller = r
                    .caller_qualified_name
                    .as_deref()
                    .and_then(|q| defined.get(q))
                    .map(|s| Self::live_symbol(file, s));
                (file.path.as_str(), r, caller)
            })
        })
    }

    fn live_ref(path: &str, r: &ExtractedRef, caller: Option<Sym>) -> Ref {
        Ref {
            origin: FROM_WORKTREE,
            path: path.to_owned(),
            name: r.name.clone(),
            kind: r.kind,
            scope: r.scope.clone(),
            caller,
            line: r.line,
            col: r.col,
        }
    }
}

/// Build the graph `query_edges` reads for `mode` and `query`. `None` when time ran out.
pub(crate) fn build_view(
    mode: FindSubcommand,
    query: &str,
    layers: &[Layer<'_>],
    live: &[LiveStructure],
    deadline: Deadline<'_>,
) -> Result<Option<View>, WeftonError> {
    let sources = Sources {
        layers,
        live,
        deadline,
    };
    let target = last_segment(query).to_owned();
    // Definitions an edge must reach to matter: `None` keeps every edge.
    let mut followed: Option<BTreeSet<SymKey>> = None;
    let mut names = BTreeSet::from([target.clone()]);
    let mut refs: Vec<Ref>;
    if mode == FindSubcommand::Callees {
        let targets: BTreeSet<SymKey> = sources.symbols(&names)?.iter().map(key).collect();
        let Some(body) = sources.refs_inside(&targets)? else {
            return Ok(None);
        };
        names.extend(body.iter().map(|r| last_segment(&r.name).to_owned()));
        refs = body;
    } else {
        let rounds = if mode == FindSubcommand::Impact {
            IMPACT_ROUNDS
        } else {
            1
        };
        let Some(first) = sources.refs_named(&names, &|_, _| true)? else {
            return Ok(None);
        };
        refs = first;
        let mut reached: BTreeSet<SymKey> = BTreeSet::new();
        // The callers among `refs`, and what a qualified reference needs to mean one.
        let frontier = |refs: &[Ref], reached: &mut BTreeSet<SymKey>| {
            let mut out: BTreeMap<String, Definitions> = BTreeMap::new();
            for caller in refs.iter().filter_map(|r| r.caller.as_ref()) {
                reached.insert(key(caller));
                if caller.name != target {
                    out.entry(caller.name.clone())
                        .or_default()
                        .add(&caller.qualified, caller.kind.as_str());
                }
            }
            out
        };
        let mut from = 0;
        for _ in 1..rounds {
            let next = frontier(&refs[from..], &mut reached);
            if next.is_empty() {
                break;
            }
            let wanted: BTreeSet<String> = next.keys().cloned().collect();
            let Some(found) = sources.refs_named(&wanted, &|name, scope| {
                qualifier(name).is_none()
                    || next
                        .get(last_segment(name))
                        .is_some_and(|d| d.can_be_meant_by(name, scope))
            })?
            else {
                return Ok(None);
            };
            from = refs.len();
            let have: BTreeSet<_> = refs.iter().map(place).collect();
            refs.extend(found.into_iter().filter(|r| !have.contains(&place(r))));
            names.extend(wanted);
        }
        if mode == FindSubcommand::Impact {
            followed = Some(reached);
        }
    }

    // The resolver also reads the imports of those files and what qualifiers name.
    // Imports match by last segment, and a `use` item binds the qualifier's
    // first segment (`use x::a` for a call `a::b::c()`), so both ends seed
    // the lookup: the last segment alone would miss the qualifier root.
    let files: BTreeSet<String> = refs.iter().map(|r| r.path.clone()).collect();
    let mut symbol_names = names.clone();
    symbol_names.extend(
        refs.iter()
            .filter_map(|r| qualifier(&r.name))
            .flat_map(|q| [last_segment(q).to_owned(), first_segment(q).to_owned()]),
    );
    let Some(found) = sources.imports_named(&symbol_names, &files)? else {
        return Ok(None);
    };
    let have: BTreeSet<_> = refs.iter().map(place).collect();
    let extra: Vec<Ref> = found
        .into_iter()
        .filter(|r| !have.contains(&place(r)))
        .collect();
    refs.extend(extra);

    let mut symbols = sources.symbols(&symbol_names)?;
    let known: BTreeSet<SymKey> = symbols.iter().map(key).collect();
    // Callers only need to be rows of the view: the resolver must not see them.
    let callers: BTreeMap<SymKey, &Sym> = refs
        .iter()
        .filter_map(|r| r.caller.as_ref())
        .filter(|c| !known.contains(&key(c)))
        .map(|c| (key(c), c))
        .collect();
    if deadline.expired() {
        return Ok(None);
    }

    symbols.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
    let mut order: Vec<&Ref> = refs.iter().collect();
    order.sort_by(|a, b| (&a.path, a.line, a.col, &a.name).cmp(&(&b.path, b.line, b.col, &b.name)));
    let (conn, mut beyond) = write_view(
        query,
        &symbols,
        callers.into_values(),
        &order,
        followed.as_ref(),
    )?;
    beyond.retain(|name, _| !names.contains(name));
    let Some(deeper) = sources.refers_to(&beyond)? else {
        return Ok(None);
    };
    Ok(Some(View { conn, deeper }))
}

fn write_view<'s>(
    query: &str,
    symbols: &'s [Sym],
    callers: impl Iterator<Item = &'s Sym>,
    refs: &[&Ref],
    followed: Option<&BTreeSet<SymKey>>,
) -> Result<(Connection, BTreeMap<String, Definitions>), WeftonError> {
    let mut beyond = BTreeMap::<String, Definitions>::new();
    let conn = Connection::open_in_memory().map_err(err)?;
    create_tables(&conn)?;
    // Base, overlay and live files share one ID space. Only this transient graph
    // needs the origin column, for the source label on a result.
    conn.execute_batch("ALTER TABLE files ADD COLUMN origin INTEGER")
        .map_err(err)?;
    let mut files: BTreeMap<String, i64> = BTreeMap::new();
    let mut file_id = |path: &str, origin: i64| -> Result<i64, WeftonError> {
        if let Some(id) = files.get(path) {
            return Ok(*id);
        }
        let next = files.len() as i64 + 1;
        conn.execute(
            "INSERT INTO files(file_id,path,blob_id,content_sha256,layer,size_bytes,line_count,origin)
             VALUES (?1,?2,'','','I2',0,0,?3)",
            params![next, path, origin],
        ).map_err(err)?;
        files.insert(path.to_owned(), next);
        Ok(next)
    };
    let mut ids: BTreeMap<SymKey, i64> = BTreeMap::new();
    let mut stored = Vec::with_capacity(symbols.len());
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO definitions(symbol_id, file_id, name, qualified_name, kind, scope, line, end_line, col) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )
            .map_err(err)?;
        let resolved = symbols.len();
        for (index, s) in symbols.iter().chain(callers).enumerate() {
            let id = index as i64 + 1;
            ids.insert(key(s), id);
            let fid = file_id(&s.path, s.origin)?;
            insert
                .execute(params![
                    id,
                    fid,
                    s.name,
                    s.qualified,
                    s.kind.as_str(),
                    s.scope,
                    s.line,
                    s.end_line,
                    s.col
                ])
                .map_err(err)?;
            if index < resolved {
                stored.push(StoredSymbol {
                    symbol_id: id,
                    file_id: fid,
                    path: s.path.clone(),
                    name: s.name.clone(),
                    qualified_name: s.qualified.clone(),
                    kind: s.kind,
                    scope: s.scope.clone(),
                    line: s.line,
                    end_line: s.end_line,
                    col: s.col,
                });
            }
        }
    }
    let mut stored_refs = Vec::with_capacity(refs.len());
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO ref_sites(ref_id, file_id, name, kind, scope, caller_symbol_id, line, col) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .map_err(err)?;
        for (index, r) in refs.iter().enumerate() {
            let id = index as i64 + 1;
            let caller = r.caller.as_ref().and_then(|c| ids.get(&key(c)).copied());
            let fid = file_id(&r.path, r.origin)?;
            insert
                .execute(params![
                    id,
                    fid,
                    r.name,
                    r.kind.as_str(),
                    r.scope,
                    caller,
                    r.line,
                    r.col
                ])
                .map_err(err)?;
            stored_refs.push(StoredRef {
                ref_id: id,
                file_id: fid,
                path: r.path.clone(),
                name: r.name.clone(),
                kind: r.kind,
                scope: r.scope.clone(),
                caller_symbol_id: caller,
                line: r.line,
                col: r.col,
            });
        }
    }
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO edges(edge_id, ref_id, from_symbol_id, to_symbol_id, kind, rung, confidence) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .map_err(err)?;
        let mut edges = resolve_references(&stored, &stored_refs);
        if let Some(followed) = followed {
            let target = last_segment(query);
            // Definitions of the asked name are always kept: the query starts there.
            let wanted: BTreeSet<i64> = symbols
                .iter()
                .enumerate()
                .filter(|(_, s)| s.name == target || followed.contains(&key(s)))
                .map(|(index, _)| index as i64 + 1)
                .collect();
            edges.retain(|e| wanted.contains(&e.to_symbol_id));
            // Only a second hop reached from the requested definition can
            // justify a depth warning. The scan above also loaded namesakes.
            let suffix = format!("::{query}");
            let roots: BTreeSet<_> = stored
                .iter()
                .filter(|s| {
                    s.name == target
                        && (!query.contains("::")
                            || s.qualified_name == query
                            || s.qualified_name.ends_with(&suffix))
                })
                .map(|s| s.symbol_id)
                .collect();
            let first: BTreeSet<_> = edges
                .iter()
                .filter(|e| roots.contains(&e.to_symbol_id))
                .filter_map(|e| e.from_symbol_id)
                .collect();
            for edge in &edges {
                if first.contains(&edge.to_symbol_id)
                    && let Some(caller) = &refs[edge.ref_id as usize - 1].caller
                {
                    beyond
                        .entry(caller.name.clone())
                        .or_default()
                        .add(&caller.qualified, caller.kind.as_str());
                }
            }
        }
        for (index, e) in edges.iter().enumerate() {
            insert
                .execute(params![
                    index as i64 + 1,
                    e.ref_id,
                    e.from_symbol_id,
                    e.to_symbol_id,
                    e.kind.as_str(),
                    e.rung.as_str(),
                    e.confidence
                ])
                .map_err(err)?;
        }
    }
    Ok((conn, beyond))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn layer_with(conn: &Connection) -> Layer<'_> {
        // Cross-crate: both x and y define `a::b::c`, so the suffix rule alone
        // stays ambiguous (two matches, caller in neither crate). Only the
        // imported expansion (`use x::a`) resolves the intended target.
        conn.execute_batch(
            "INSERT INTO files VALUES
             (1,'crates/x/src/a/b.rs','','',NULL,'I2',0,0,0),
             (2,'crates/y/src/a/b.rs','','',NULL,'I2',0,0,0),
             (3,'crates/caller/src/lib.rs','','',NULL,'I2',0,0,0),
             (4,'crates/x/src/a.rs','','',NULL,'I2',0,0,0);
             INSERT INTO definitions(symbol_id, file_id, name, qualified_name, kind, scope, line, end_line, col) VALUES
             (1, 1, 'c', 'crates::x::src::a::b::c', 'function', 'crates::x::src::a::b', 10, 15, 1),
             (2, 2, 'c', 'crates::y::src::a::b::c', 'function', 'crates::y::src::a::b', 10, 15, 1),
             (3, 4, 'a', 'x::a', 'module', 'x', 1, 50, 1);
             INSERT INTO ref_sites(ref_id, file_id, name, kind, scope, caller_symbol_id, line, col) VALUES
             (1, 3, 'a::b::c', 'call', 'top', NULL, 7, 5),
             (2, 3, 'x::a', 'import', 'top', NULL, 1, 1);",
        )
        .unwrap();
        Layer {
            conn,
            origin: FROM_BASE,
            hidden: BTreeSet::new(),
        }
    }

    #[test]
    fn a_qualifier_root_import_is_loaded_and_keeps_rung_one() {
        let conn = Connection::open_in_memory().unwrap();
        create_tables(&conn).unwrap();
        let layer = layer_with(&conn);
        let deadline = Deadline::from(Instant::now() + Duration::from_secs(60));
        let view = build_view(FindSubcommand::Refs, "c", &[layer], &[], deadline)
            .unwrap()
            .expect("view builds");
        let imports: Vec<String> = view
            .conn
            .prepare("SELECT name FROM refs WHERE kind = 'import'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            imports,
            ["x::a"],
            "the qualifier-root import is in the view"
        );
        let edges: Vec<(String, String, String)> = view
            .conn
            .prepare(
                "SELECT s.qualified_name, e.rung, e.confidence FROM edges e \
                 JOIN symbols s ON s.symbol_id = e.to_symbol_id WHERE e.kind = 'call'",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            edges,
            [(
                "crates::x::src::a::b::c".to_owned(),
                "exact".to_owned(),
                "high".to_owned()
            )],
            "only the imported expansion resolves the intended target: {edges:?}"
        );
    }
}
