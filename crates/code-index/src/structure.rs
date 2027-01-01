//! Layer I2 structural extraction interface and 3-rung reference resolver.
//!
//! - Closed 9-kind symbol taxonomy (`function`, `method`, `type`, `trait`, `module`,
//!   `const`, `field`, `macro`, `test`).
//! - Closed 4-kind reference/edge taxonomy (`call`, `type_use`, `implementation`, `import`).
//! - 3-rung reference resolution ladder (`exact` -> `scoped` -> `name`, with `name`
//!   strictly capped at `MAX_NAME_CANDIDATES = 20`), recording the rung and edge kind
//!   on every edge.

use crate::module_path;
use std::collections::{BTreeMap, BTreeSet};

use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::schema::GRAMMAR_VERSION_NONE;

/// Hard cap on candidate targets emitted by Rung 3 (`name`) resolution.
pub const MAX_NAME_CANDIDATES: usize = 20;

/// Closed list of Layer I2 symbol kinds (Spec 2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolKind {
    Function,
    Method,
    Type,
    Trait,
    Module,
    Const,
    Field,
    Macro,
    Test,
}

impl SymbolKind {
    pub const ALL: &'static [Self] = &[
        Self::Function,
        Self::Method,
        Self::Type,
        Self::Trait,
        Self::Module,
        Self::Const,
        Self::Field,
        Self::Macro,
        Self::Test,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Type => "type",
            Self::Trait => "trait",
            Self::Module => "module",
            Self::Const => "const",
            Self::Field => "field",
            Self::Macro => "macro",
            Self::Test => "test",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "function" => Some(Self::Function),
            "method" => Some(Self::Method),
            "type" => Some(Self::Type),
            "trait" => Some(Self::Trait),
            "module" => Some(Self::Module),
            "const" => Some(Self::Const),
            "field" => Some(Self::Field),
            "macro" => Some(Self::Macro),
            "test" => Some(Self::Test),
            _ => None,
        }
    }
}

/// Closed list of Layer I2 reference / edge kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeKind {
    Call,
    TypeUse,
    Implementation,
    Import,
}

impl EdgeKind {
    pub const ALL: &'static [Self] = &[
        Self::Call,
        Self::TypeUse,
        Self::Implementation,
        Self::Import,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::TypeUse => "type_use",
            Self::Implementation => "implementation",
            Self::Import => "import",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "call" => Some(Self::Call),
            "type_use" => Some(Self::TypeUse),
            "implementation" => Some(Self::Implementation),
            "import" => Some(Self::Import),
            _ => None,
        }
    }
}

/// Resolution rung recorded on every edge in `edges`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResolutionRung {
    Exact,
    Scoped,
    Name,
}

impl ResolutionRung {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Scoped => "scoped",
            Self::Name => "name",
        }
    }

    pub fn confidence(self) -> &'static str {
        match self {
            Self::Exact => "high",
            Self::Scoped => "medium",
            Self::Name => "lead",
        }
    }
}

/// Extracted symbol definition prior to DB row insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSymbol {
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub scope: String,
    pub line: u32,
    pub end_line: u32,
    pub col: u32,
}

/// Extracted unresolved reference prior to DB row insertion and 3-rung resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedRef {
    pub name: String,
    pub kind: EdgeKind,
    pub scope: String,
    pub caller_qualified_name: Option<String>,
    pub line: u32,
    pub col: u32,
}

/// Outcome of attempting Layer I2 extraction for one source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionOutcome {
    Extracted {
        language: String,
        symbols: Vec<ExtractedSymbol>,
        refs: Vec<ExtractedRef>,
        /// The parse tree contains error nodes: rows are error-recovery scraps.
        has_error: bool,
    },
    /// File extension has no compiled grammar; yields zero I2 rows (`structure: unsupported_language`).
    UnsupportedLanguage,
    /// Per-file failure or a fatal `containment_unavailable` startup failure.
    ParserFailed { reason: String },
}

impl ExtractionOutcome {
    /// Refuse the operation on sandbox launch failure, before applying per-file fallbacks.
    pub(crate) fn require_containment(self) -> Result<Self, WeftonError> {
        if let Self::ParserFailed { reason } = &self
            && reason.starts_with("containment_unavailable")
        {
            return Err(bilingual_error(
                ErrorCode::Unsupported,
                "containment_unavailable",
                "parser sandbox unavailable. Check bubblewrap, user namespace permissions and prlimit.",
                "解析器沙箱不可用。請檢查 bubblewrap、使用者命名空間權限和 prlimit。",
            ));
        }
        Ok(self)
    }
}

/// Trait implemented by language extractors (`TreeSitterExtractor` in production, or test doubles).
pub trait StructureExtractor: Send + Sync {
    fn grammar_version(&self) -> &str;
    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome;
    /// Extract with an optional caller wall-clock deadline (honored by isolated child runners
    /// so live queries cannot exceed their shared deadline while parsing one file).
    fn extract_with_deadline(
        &self,
        path: &str,
        content: &[u8],
        _deadline: Option<std::time::Instant>,
    ) -> ExtractionOutcome {
        self.extract(path, content)
    }
}

/// Extractor stub that disables all grammars (`structure: unsupported_language`).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoGrammarsExtractor;

impl StructureExtractor for NoGrammarsExtractor {
    fn grammar_version(&self) -> &str {
        GRAMMAR_VERSION_NONE
    }

    fn extract(&self, _path: &str, _content: &[u8]) -> ExtractionOutcome {
        ExtractionOutcome::UnsupportedLanguage
    }
}

/// Stored symbol row used as input to the 3-rung reference resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSymbol {
    pub symbol_id: i64,
    pub file_id: i64,
    pub path: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub scope: String,
    pub line: u32,
    pub end_line: u32,
    pub col: u32,
}

/// Stored unresolved reference row used as input to the 3-rung resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRef {
    pub ref_id: i64,
    pub file_id: i64,
    pub path: String,
    pub name: String,
    pub kind: EdgeKind,
    pub scope: String,
    pub caller_symbol_id: Option<i64>,
    pub line: u32,
    pub col: u32,
}

/// Resolved directed edge produced by `resolve_references`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEdge {
    pub ref_id: i64,
    pub from_symbol_id: Option<i64>,
    pub to_symbol_id: i64,
    pub kind: EdgeKind,
    pub rung: ResolutionRung,
    pub confidence: &'static str,
}

/// One `use` item in one file: the path it writes, the scope it sits in,
/// and where that path leads. Same-name imports must not overwrite each
/// other: the scope of the call decides, or no edge is certain.
struct ImportOcc<'a> {
    written: &'a str,
    scope: &'a str,
    targets: Vec<&'a StoredSymbol>,
    tentative: bool,
}

/// Whether a `use` item in `import_scope` binds a name used in `call_scope`:
/// the same scope, the file top (empty), or an ancestor scope. A `use` in a
/// child scope never binds a call in its parent or sibling.
fn import_applies(import_scope: &str, call_scope: &str) -> bool {
    if import_scope == call_scope {
        return true;
    }
    if import_scope.is_empty() {
        return true;
    }
    is_ancestor_scope(import_scope, call_scope)
}

/// The import targets a call certainly means: the single target where the
/// call can see it, or the single applicable target where the scope decides.
/// Empty when no import applies or several do (ambiguous).
fn decided_import_targets<'a>(occs: &[ImportOcc<'a>], call_scope: &str) -> Vec<&'a StoredSymbol> {
    let mut all_ids: BTreeSet<i64> = BTreeSet::new();
    let mut all: Vec<&StoredSymbol> = Vec::new();
    for o in occs {
        for t in &o.targets {
            if all_ids.insert(t.symbol_id) {
                all.push(*t);
            }
        }
    }
    if all.is_empty() {
        return Vec::new();
    }
    if all.len() == 1 {
        let seen = occs.iter().any(|o| {
            o.targets.iter().any(|t| t.symbol_id == all[0].symbol_id)
                && import_applies(o.scope, call_scope)
        });
        return if seen { all } else { Vec::new() };
    }
    let mut app_ids: BTreeSet<i64> = BTreeSet::new();
    let mut app: Vec<&StoredSymbol> = Vec::new();
    for o in occs {
        if !import_applies(o.scope, call_scope) {
            continue;
        }
        for t in &o.targets {
            if app_ids.insert(t.symbol_id) {
                app.push(*t);
            }
        }
    }
    if app.len() == 1 { app } else { Vec::new() }
}

/// Resolve all unresolved references against all known symbol definitions using the
/// deterministic 3-rung ladder:
/// 1. `exact`: exact `qualified_name` match, self/Self/this member match, same `file_id` +
///    same `scope` + same `name`, unique qualified suffix match, or explicit file import binding.
/// 2. `scoped`: same `file_id` + same `name`, same non-empty `scope` or `parent_scope`,
///    or ambiguous qualified suffix match.
/// 3. `name`: global `name` match sorted deterministically by `(path, line, col, symbol_id)`,
///    strictly capped at `MAX_NAME_CANDIDATES` (20).
pub fn resolve_references(symbols: &[StoredSymbol], refs: &[StoredRef]) -> Vec<ResolvedEdge> {
    let mut by_qualified: BTreeMap<&str, Vec<&StoredSymbol>> = BTreeMap::new();
    let mut by_suffix2: BTreeMap<String, Vec<&StoredSymbol>> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<&StoredSymbol>> = BTreeMap::new();

    for sym in symbols {
        by_qualified
            .entry(sym.qualified_name.as_str())
            .or_default()
            .push(sym);
        by_name.entry(sym.name.as_str()).or_default().push(sym);
        if let Some(suf2) = last_two_segments(&sym.qualified_name) {
            by_suffix2.entry(suf2).or_default().push(sym);
        }
    }

    for list in by_qualified
        .values_mut()
        .chain(by_name.values_mut())
        .chain(by_suffix2.values_mut())
    {
        sort_symbols(list);
    }

    // Pass 1: one row per `use` item (`file_id, short_name -> items`), so a
    // later same-name import never overwrites an earlier one. The scope of
    // each call decides which item binds it, or no edge is certain.
    let mut import_occs: BTreeMap<(i64, String), Vec<ImportOcc<'_>>> = BTreeMap::new();
    for r in refs {
        if r.kind != EdgeKind::Import {
            continue;
        }
        let (written, short) = module_path::imported(&r.name);
        let norm = normalize_ref_name(written, &r.path);
        if norm.is_empty() {
            continue;
        }
        // Where the path leads in the tree is exact; names alone may match several.
        let (matches, tentative) = match module_path::target(written, r, &by_name, |_| true) {
            Some((symbol, rung)) => (vec![symbol], rung != ResolutionRung::Exact),
            None => (
                lookup_import_targets(&norm, &by_qualified, &by_suffix2, &by_name),
                norm.starts_with("super::"),
            ),
        };
        import_occs
            .entry((r.file_id, short.to_owned()))
            .or_default()
            .push(ImportOcc {
                written,
                scope: r.scope.as_str(),
                targets: matches,
                tentative,
            });
    }

    let mut edges = Vec::new();
    let mut sorted_refs: Vec<&StoredRef> = refs.iter().collect();
    sorted_refs.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
            .then_with(|| a.ref_id.cmp(&b.ref_id))
    });

    for r in sorted_refs {
        let written = module_path::imported(&r.name).0;
        // A module-qualified imported type uses the same binding as the
        // bare type. Keep self::method (also used for self.method()) intact.
        let written = if r.path.ends_with(".rs")
            && r.kind != EdgeKind::Import
            && let Some(local) = written.strip_prefix("self::")
            && let Some((head, _)) = local.split_once("::")
            && import_occs
                .get(&(r.file_id, head.to_owned()))
                .is_some_and(|items| {
                    // A method's scope includes its type. A nested module,
                    // on the other hand, does not inherit the parent's use.
                    let module = by_qualified
                        .get(r.scope.as_str())
                        .and_then(|symbols| {
                            symbols.iter().find(|s| {
                                s.file_id == r.file_id
                                    && matches!(s.kind, SymbolKind::Type | SymbolKind::Trait)
                            })
                        })
                        .map_or(r.scope.as_str(), |s| s.scope.as_str());
                    items.iter().any(|item| item.scope == module)
                }) {
            local
        } else {
            written
        };
        let norm = normalize_ref_name(written, &r.path);
        if norm.is_empty() {
            continue;
        }
        let (qual_prefix, short_name) = split_qualifier(&norm);

        // Same-name imports for this call's head: the scope decides which
        // `use` item binds it (`decided_path`), or no edge is certain
        // (`ambiguous_head`, with every applicable path kept for rung 2).
        let head = written.split_once("::").map(|(h, _)| h).unwrap_or(written);
        let mut ambiguous_head = false;
        let mut ambiguous_paths: Vec<&str> = Vec::new();
        let mut decided_path: Option<&str> = None;
        if qual_prefix.is_some()
            && !matches!(qual_prefix, Some("self" | "Self" | "this"))
            && let Some(occs) = import_occs.get(&(r.file_id, head.to_owned()))
        {
            let mut all: BTreeSet<&str> = BTreeSet::new();
            for o in occs {
                if o.written.contains("::") {
                    all.insert(o.written);
                }
            }
            if all.len() == 1 {
                if occs
                    .iter()
                    .any(|o| o.written.contains("::") && import_applies(o.scope, &r.scope))
                {
                    decided_path = all.into_iter().next();
                }
            } else if all.len() >= 2 {
                let mut app: BTreeSet<&str> = BTreeSet::new();
                for o in occs {
                    if o.written.contains("::") && import_applies(o.scope, &r.scope) {
                        app.insert(o.written);
                    }
                }
                if app.len() == 1 {
                    decided_path = app.into_iter().next();
                } else if app.len() >= 2 {
                    ambiguous_head = true;
                    ambiguous_paths = app.into_iter().collect();
                }
            }
        }
        let ambiguous_bare = if r.path.ends_with(".rs")
            && r.kind != EdgeKind::Import
            && qual_prefix.is_none()
            && let Some(occs) = import_occs.get(&(r.file_id, short_name.to_owned()))
        {
            let mut visible = occs
                .iter()
                .filter(|o| import_applies(o.scope, &r.scope))
                .map(|o| o.written);
            occs.iter()
                .any(|o| o.tentative && import_applies(o.scope, &r.scope))
                || visible
                    .next()
                    .is_some_and(|first| visible.any(|path| path != first))
        } else {
            false
        };
        let uncertain_head = r.path.ends_with(".rs")
            && r.kind != EdgeKind::Import
            && (ambiguous_head || ambiguous_bare);

        // Rung 1: exact match.
        let mut exact_hits: Vec<&StoredSymbol> = Vec::new();
        // A scoped import owns the head; a coincidentally matching name or
        // same-crate suffix cannot choose a different target first.
        let imported_head =
            r.path.ends_with(".rs") && r.kind != EdgeKind::Import && decided_path.is_some();
        if !imported_head
            && !uncertain_head
            && let Some(qhits) = by_qualified.get(norm.as_str())
        {
            exact_hits.extend(qhits.iter().copied());
        }
        if exact_hits.is_empty() && matches!(qual_prefix, Some("self" | "Self" | "this")) {
            let member_q = format!("{}::{short_name}", r.scope);
            if let Some(hits) = by_qualified.get(member_q.as_str()) {
                exact_hits.extend(hits.iter().copied());
            } else if let Some(parent_type) = r.scope.rsplit("::").next() {
                let suf = format!("{parent_type}::{short_name}");
                if let Some(hits) = by_suffix2.get(&suf) {
                    exact_hits.extend(hits.iter().filter(|s| s.file_id == r.file_id).copied());
                }
            }
        }
        if exact_hits.is_empty()
            && let Some(qp) = qual_prefix
            && !matches!(qp, "self" | "Self" | "this")
        {
            // An ambiguous head suppresses even the suffix guess: no edge certain.
            if !ambiguous_head
                && !imported_head
                && let Some(suf2) = last_two_segments(&norm)
                && let Some(cands) = by_suffix2.get(&suf2)
            {
                let suffix_pat = format!("::{norm}");
                let exact_path: Vec<&StoredSymbol> = cands
                    .iter()
                    .copied()
                    .filter(|s| s.qualified_name == norm || s.qualified_name.ends_with(&suffix_pat))
                    .collect();
                if exact_path.len() == 1 {
                    exact_hits.push(exact_path[0]);
                } else if !exact_path.is_empty() {
                    let same_crate: Vec<&StoredSymbol> = exact_path
                        .iter()
                        .copied()
                        .filter(|s| share_top_dir(&s.path, &r.path))
                        .collect();
                    if same_crate.len() == 1 {
                        exact_hits.push(same_crate[0]);
                    }
                }
            }
            // Match via imported qualifier (`use foo::Bar; Bar::method()`).
            // The scope decides which same-name import binds it.
            if exact_hits.is_empty()
                && !uncertain_head
                && let Some(occs) = import_occs.get(&(r.file_id, qp.to_owned()))
                && !occs
                    .iter()
                    .any(|o| o.tentative && import_applies(o.scope, &r.scope))
            {
                for target in decided_import_targets(occs, &r.scope) {
                    let member_q = format!("{}::{short_name}", target.qualified_name);
                    if let Some(hits) = by_qualified.get(member_q.as_str()) {
                        exact_hits.extend(hits.iter().copied());
                    }
                }
            }
        }
        if exact_hits.is_empty() && qual_prefix.is_none() && !ambiguous_bare {
            if let Some(cands) = by_name.get(short_name) {
                for sym in cands {
                    if sym.file_id == r.file_id && sym.scope == r.scope {
                        exact_hits.push(sym);
                    }
                }
            }
            // The scope decides which same-name import binds an unqualified call.
            if exact_hits.is_empty()
                && r.kind != EdgeKind::Import
                && let Some(occs) = import_occs.get(&(r.file_id, short_name.to_owned()))
            {
                let decided = decided_import_targets(occs, &r.scope);
                if decided.len() == 1 {
                    exact_hits.push(decided[0]);
                }
            }
        }
        let mut scoped_hits: Vec<&StoredSymbol> = Vec::new();
        // Rung 1b: the crate or module path, its first name replaced by what `use` says.
        // Ambiguous: no expansion here; rung 2 carries every candidate instead.
        if exact_hits.is_empty() && r.kind != EdgeKind::Import && !ambiguous_head && !ambiguous_bare
        {
            let tail = written.split_once("::").map(|(_, t)| t).unwrap_or("");
            let expanded = decided_path
                .filter(|_| !tail.is_empty())
                .map(|path| format!("{path}::{tail}"));
            let path = expanded.as_deref().unwrap_or(written);
            if let Some((symbol, rung)) =
                module_path::target(path, r, &by_name, |kind| edge_accepts_target(r.kind, kind))
            {
                if rung == ResolutionRung::Exact {
                    exact_hits.push(symbol);
                } else {
                    scoped_hits.push(symbol);
                }
            }
        }
        if emit_filtered(r, &exact_hits, ResolutionRung::Exact, &mut edges) {
            continue;
        }

        // Rung 2: scoped match (same file, same scope/parent_scope, or multi-target qualified suffix).
        if let Some(qp) = qual_prefix
            && !matches!(qp, "self" | "Self" | "this")
        {
            if !imported_head
                && !uncertain_head
                && let Some(suf2) = last_two_segments(&norm)
                && let Some(cands) = by_suffix2.get(&suf2)
            {
                let suffix_pat = format!("::{norm}");
                for sym in cands {
                    if sym.qualified_name == norm || sym.qualified_name.ends_with(&suffix_pat) {
                        scoped_hits.push(sym);
                    }
                }
            }
            // Ambiguous head: every applicable import expansion is a candidate
            // here, on this lower rung, never certain above. The suffix rows
            // above already hold the ones they spell; these add the ones only
            // an import can reach.
            if ambiguous_head && r.kind != EdgeKind::Import {
                let tail = written.split_once("::").map(|(_, t)| t).unwrap_or("");
                if !tail.is_empty() {
                    for path in &ambiguous_paths {
                        let expanded = format!("{path}::{tail}");
                        if let Some((sym, _)) =
                            module_path::target(&expanded, r, &by_name, |kind| {
                                edge_accepts_target(r.kind, kind)
                            })
                            && !scoped_hits.iter().any(|s| s.symbol_id == sym.symbol_id)
                        {
                            scoped_hits.push(sym);
                        }
                    }
                }
                if let Some(occs) = import_occs.get(&(r.file_id, qp.to_owned())) {
                    let mut seen_member: BTreeSet<i64> = BTreeSet::new();
                    for o in occs {
                        if !import_applies(o.scope, &r.scope) {
                            continue;
                        }
                        for t in &o.targets {
                            if !seen_member.insert(t.symbol_id) {
                                continue;
                            }
                            let member_q = format!("{}::{short_name}", t.qualified_name);
                            if let Some(hits) = by_qualified.get(member_q.as_str()) {
                                for h in hits {
                                    if !scoped_hits.iter().any(|s| s.symbol_id == h.symbol_id) {
                                        scoped_hits.push(h);
                                    }
                                }
                            }
                        }
                    }
                }
                sort_symbols(&mut scoped_hits);
            }
            if scoped_hits.is_empty() && r.kind == EdgeKind::Import {
                let imp_matches =
                    lookup_import_targets(&norm, &by_qualified, &by_suffix2, &by_name);
                scoped_hits.extend(imp_matches);
            }
        } else if ambiguous_bare {
            if let Some(occs) = import_occs.get(&(r.file_id, short_name.to_owned())) {
                for target in occs
                    .iter()
                    .filter(|o| import_applies(o.scope, &r.scope))
                    .flat_map(|o| o.targets.iter().copied())
                {
                    if !scoped_hits
                        .iter()
                        .any(|seen| seen.symbol_id == target.symbol_id)
                    {
                        scoped_hits.push(target);
                        sort_symbols(&mut scoped_hits);
                        if scoped_hits.len() > MAX_NAME_CANDIDATES {
                            scoped_hits.pop();
                        }
                    }
                }
            }
        } else if let Some(cands) = by_name.get(short_name) {
            for sym in cands {
                let same_file = sym.file_id == r.file_id;
                let same_parent =
                    parent_scope(&sym.scope).is_some_and(|ps| Some(ps) == parent_scope(&r.scope));
                let same_scope = !r.scope.is_empty()
                    && !sym.scope.is_empty()
                    && (sym.scope == r.scope
                        || same_parent
                        || is_ancestor_scope(&sym.scope, &r.scope));
                if same_file || same_scope {
                    scoped_hits.push(sym);
                }
            }
        }
        if emit_filtered(
            r,
            &scoped_hits[..scoped_hits.len().min(MAX_NAME_CANDIDATES)],
            ResolutionRung::Scoped,
            &mut edges,
        ) {
            continue;
        }

        // Rung 3: global name match (unqualified refs only), strictly capped at MAX_NAME_CANDIDATES (20).
        // Explicit qualified references (e.g. `Command::new`, `ExclusionConfig::default`, `std::fs::write`)
        // must not strip their qualifier to link against unrelated types' methods across the repo.
        if qual_prefix.is_some() || ambiguous_bare {
            continue;
        }
        if let Some(cands) = by_name.get(short_name) {
            let capped: Vec<&StoredSymbol> = cands
                .iter()
                .copied()
                .filter(|sym| {
                    edge_accepts_target(r.kind, sym.kind) && !is_self_definition_echo(r, sym)
                })
                .take(MAX_NAME_CANDIDATES)
                .collect();
            let _ = emit_filtered(r, &capped, ResolutionRung::Name, &mut edges);
        }
    }
    edges
}

fn edge_accepts_target(edge_kind: EdgeKind, sym_kind: SymbolKind) -> bool {
    match edge_kind {
        EdgeKind::Call => matches!(
            sym_kind,
            SymbolKind::Function
                | SymbolKind::Method
                | SymbolKind::Macro
                | SymbolKind::Type
                | SymbolKind::Test
        ),
        EdgeKind::TypeUse | EdgeKind::Implementation => {
            matches!(sym_kind, SymbolKind::Type | SymbolKind::Trait)
        }
        EdgeKind::Import => true,
    }
}

fn emit_filtered(
    r: &StoredRef,
    candidates: &[&StoredSymbol],
    rung: ResolutionRung,
    edges: &mut Vec<ResolvedEdge>,
) -> bool {
    let mut emitted = false;
    let mut seen = BTreeSet::new();
    for sym in candidates {
        if !edge_accepts_target(r.kind, sym.kind)
            || is_self_definition_echo(r, sym)
            || !seen.insert(sym.symbol_id)
        {
            continue;
        }
        edges.push(ResolvedEdge {
            ref_id: r.ref_id,
            from_symbol_id: r.caller_symbol_id,
            to_symbol_id: sym.symbol_id,
            kind: r.kind,
            rung,
            confidence: rung.confidence(),
        });
        emitted = true;
    }
    emitted
}

fn is_self_definition_echo(r: &StoredRef, sym: &StoredSymbol) -> bool {
    sym.file_id == r.file_id
        && sym.line == r.line
        && sym.col == r.col
        && r.caller_symbol_id == Some(sym.symbol_id)
}

fn sort_symbols(list: &mut [&StoredSymbol]) {
    list.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
            .then_with(|| a.symbol_id.cmp(&b.symbol_id))
    });
}

/// Name without its qualifier, as the resolver sees it.
pub(crate) fn last_segment(raw: &str) -> &str {
    let raw = raw.trim().trim_end_matches([':', '.']);
    raw.rsplit([':', '.', '\\', '>']).next().unwrap_or(raw)
}

/// Qualifier of a reference name (`a::b` for `a::b::c`).
pub(crate) fn qualifier(raw: &str) -> Option<&str> {
    let head = &raw[..raw.len() - last_segment(raw).len()];
    let head = head.trim_end_matches([':', '.', '\\', '>', '-']);
    (!head.is_empty()).then_some(head)
}

/// First segment of a qualified name (`a` for `a::b`): the identifier a
/// `use` item binds, as the resolver sees it.
pub(crate) fn first_segment(raw: &str) -> &str {
    let raw = raw.trim().trim_start_matches([':', '.', '\\', '>', '-']);
    let head = raw.split([':', '.', '\\', '>']).next().unwrap_or(raw);
    head.trim_end_matches('-')
}

fn normalize_ref_name(raw: &str, path: &str) -> String {
    let mut s = raw.trim().replace(['.', '\\'], "::").replace("->", "::");
    while s.contains("::::") {
        s = s.replace("::::", "::");
    }
    let trimmed = s.trim_matches(':');
    // A Rust parent path must reach the module resolver intact. Dropping
    // its first segment turns an unrelated suffix into an exact match.
    if path.ends_with(".rs") && trimmed.starts_with("super::") {
        return trimmed.to_owned();
    }
    for prefix in ["crate::", "super::", "global::"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    trimmed.to_owned()
}

fn split_qualifier(norm: &str) -> (Option<&str>, &str) {
    match norm.rsplit_once("::") {
        Some((prefix, name)) if !prefix.is_empty() && !name.is_empty() => (Some(prefix), name),
        _ => (None, norm),
    }
}

fn last_two_segments(qname: &str) -> Option<String> {
    let (prefix, last) = qname.rsplit_once("::")?;
    let prev = prefix.rsplit("::").next()?;
    if prev.is_empty() || last.is_empty() {
        return None;
    }
    Some(format!("{prev}::{last}"))
}

fn share_top_dir(a: &str, b: &str) -> bool {
    fn segs(p: &str) -> (&str, &str) {
        let mut it = p.split('/');
        (it.next().unwrap_or(""), it.next().unwrap_or(""))
    }
    segs(a) == segs(b)
}

fn lookup_import_targets<'a>(
    norm: &str,
    by_qualified: &BTreeMap<&'a str, Vec<&'a StoredSymbol>>,
    by_suffix2: &BTreeMap<String, Vec<&'a StoredSymbol>>,
    by_name: &BTreeMap<&'a str, Vec<&'a StoredSymbol>>,
) -> Vec<&'a StoredSymbol> {
    if let Some(hits) = by_qualified.get(norm) {
        return hits.clone();
    }
    if let Some(suf2) = last_two_segments(norm)
        && let Some(cands) = by_suffix2.get(&suf2)
    {
        let pat = format!("::{norm}");
        let exact: Vec<&StoredSymbol> = cands
            .iter()
            .copied()
            .filter(|s| s.qualified_name == norm || s.qualified_name.ends_with(&pat))
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        return cands.clone();
    }
    let short = norm.rsplit("::").next().unwrap_or(norm);
    if !norm.contains("::")
        && let Some(cands) = by_name.get(short)
        && cands.len() == 1
    {
        return cands.clone();
    }
    Vec::new()
}

fn parent_scope(scope: &str) -> Option<&str> {
    if let Some((p, _)) = scope.rsplit_once("::") {
        return (!p.is_empty()).then_some(p);
    }
    if let Some((p, _)) = scope.rsplit_once('.') {
        return (!p.is_empty()).then_some(p);
    }
    None
}

fn is_ancestor_scope(ancestor: &str, descendant: &str) -> bool {
    descendant
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with("::") || rest.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(id: i64, file: i64, krate: &str) -> StoredSymbol {
        let path = format!("crates/{krate}/src/a/b.rs");
        let scope = format!("crates::{krate}::src::a::b");
        StoredSymbol {
            symbol_id: id,
            file_id: file,
            path,
            name: "c".into(),
            qualified_name: format!("{scope}::c"),
            kind: SymbolKind::Function,
            scope,
            line: 1,
            end_line: 1,
            col: 1,
        }
    }

    fn imp(id: i64, name: &str, scope: &str, line: u32) -> StoredRef {
        StoredRef {
            ref_id: id,
            file_id: 3,
            path: "crates/caller/src/lib.rs".into(),
            name: name.into(),
            kind: EdgeKind::Import,
            scope: scope.into(),
            caller_symbol_id: None,
            line,
            col: 1,
        }
    }

    fn call(id: i64, scope: &str, line: u32) -> StoredRef {
        StoredRef {
            ref_id: id,
            file_id: 3,
            path: "crates/caller/src/lib.rs".into(),
            name: "a::b::c".into(),
            kind: EdgeKind::Call,
            scope: scope.into(),
            caller_symbol_id: None,
            line,
            col: 1,
        }
    }

    #[test]
    fn rust_parent_depth_and_unproven_reexports_do_not_promote_guesses() {
        let mut method = sym(2, 2, "caller");
        method.name = "standard".into();
        method.qualified_name = format!("{}::Limits::standard", method.scope);
        method.kind = SymbolKind::Method;
        let symbols = [sym(1, 1, "caller"), method];
        let mut refs = vec![imp(1, "super::b::c as alias", "", 1)];
        for name in [
            "alias",
            "super::b::c",
            "super::super::a::b::c",
            "wrong::Limits::standard",
            "super::super::super::b::c",
        ] {
            let mut row = call(refs.len() as i64 + 1, "", 2);
            row.name = name.into();
            refs.push(row);
        }
        for r in &mut refs {
            r.path = "crates/caller/src/other/file.rs".into();
        }
        let edges = resolve_references(&symbols, &refs);
        let rungs = |id| {
            edges
                .iter()
                .filter(|e| e.ref_id == id)
                .map(|e| e.rung)
                .collect::<Vec<_>>()
        };
        for id in [2, 3, 5] {
            assert_eq!(rungs(id), [ResolutionRung::Scoped], "{edges:?}");
        }
        assert_eq!(rungs(4), [ResolutionRung::Exact]);
        assert!(rungs(6).is_empty());
    }

    #[test]
    fn rust_parent_prefers_the_sibling_over_a_root_namesake() {
        let sibling = sym(1, 1, "caller");
        let mut root = sym(2, 2, "caller");
        root.path = "crates/caller/src/b.rs".into();
        root.scope = "crates::caller::src::b".into();
        root.qualified_name = format!("{}::c", root.scope);
        let mut row = call(1, "crates::caller::src::a::user", 2);
        row.path = "crates/caller/src/a/user.rs".into();
        row.name = "super::b::c".into();
        let edges = resolve_references(&[sibling, root], &[row]);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to_symbol_id, 1);
        assert_eq!(edges[0].rung, ResolutionRung::Exact);
    }

    #[test]
    fn same_name_imports_in_distinct_scopes_resolve_by_scope() {
        let symbols = vec![sym(1, 1, "x"), sym(2, 2, "y")];
        let refs = vec![
            imp(1, "x::a", "first", 1),
            call(2, "first", 2),
            imp(3, "y::a", "second", 3),
            call(4, "second", 4),
        ];
        let edges = resolve_references(&symbols, &refs);
        let calls: Vec<_> = edges.iter().filter(|e| e.kind == EdgeKind::Call).collect();
        let for_ref = |id| {
            calls
                .iter()
                .filter(|e| e.ref_id == id)
                .map(|e| (e.to_symbol_id, e.rung, e.confidence))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            for_ref(2),
            vec![(1, ResolutionRung::Exact, "high")],
            "the call in `first` means x::a::b::c, not the later import: {calls:?}"
        );
        assert_eq!(
            for_ref(4),
            vec![(2, ResolutionRung::Exact, "high")],
            "the call in `second` means y::a::b::c: {calls:?}"
        );
    }

    #[test]
    fn same_name_imports_in_one_scope_stay_ambiguous() {
        let symbols = vec![sym(1, 1, "x"), sym(2, 2, "y")];
        let refs = vec![
            imp(1, "x::a", "top", 1),
            imp(2, "y::a", "top", 2),
            call(3, "top", 3),
        ];
        let edges = resolve_references(&symbols, &refs);
        let calls: Vec<_> = edges.iter().filter(|e| e.kind == EdgeKind::Call).collect();
        assert!(
            calls.iter().all(|e| e.rung != ResolutionRung::Exact),
            "no edge is certain when the scope does not decide: {calls:?}"
        );
        let mut targets: Vec<i64> = calls.iter().map(|e| e.to_symbol_id).collect();
        targets.sort_unstable();
        assert_eq!(
            targets,
            vec![1, 2],
            "both candidates on the lower rung: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .all(|e| e.rung == ResolutionRung::Scoped && e.confidence == "medium"),
            "ambiguous means scoped/medium: {calls:?}"
        );
    }
}
