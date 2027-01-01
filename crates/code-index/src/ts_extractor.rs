//! Production tree-sitter `StructureExtractor` adapter for the 8 V1 languages
//!
//!
//! Runs each grammar's upstream `TAGS_QUERY` plus supplemental queries to emit:
//! - all 9 closed `SymbolKind` definitions,
//! - all 4 `EdgeKind` unresolved references (`call`, `type_use`, `implementation`, `import`),
//! - `ExtractionOutcome::UnsupportedLanguage` for all non-V1 file extensions.

use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tree_sitter::{Node, ParseOptions, Parser, Query, QueryCursor, StreamingIterator};

use crate::bounds::max_nesting_depth;
use crate::schema::GRAMMAR_VERSION_V1;
use crate::structure::{
    EdgeKind, ExtractedRef, ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use crate::ts_imports::{
    base_type_name, extract_imports_from_node, file_module_scope, lexical_scope, node_text,
    refine_symbol_kind,
};
use crate::ts_queries::{LangId, is_ignored_ref_name};

const DEFAULT_MAX_NESTING: usize = 512;
const DEFAULT_PER_FILE_TIMEOUT_MS: u64 = 2_000;
const QUERY_MATCH_LIMIT: u32 = 16_384;

struct CompiledDialect {
    lang: LangId,
    language: tree_sitter::Language,
    queries: Vec<Query>,
    match_limit: u32,
}

impl CompiledDialect {
    /// Query sources in run order: inherited tags, upstream tags, supplemental.
    fn sources(lang: LangId) -> Vec<&'static str> {
        let mut sources = Vec::new();
        if let Some(inherited) = lang.inherited_tags_query() {
            sources.push(inherited);
        }
        sources.push(lang.upstream_tags_query());
        sources.push(lang.supplemental_query());
        sources
    }

    fn compile(lang: LangId) -> Self {
        let language = lang.language();
        let sources = Self::sources(lang);
        // One pass over the tree instead of 2-3: the sources share the
        // capture vocabulary (`process_match` is name-driven) and matches
        // dedup by position downstream, so the merged query emits the same
        // symbols and refs. The match budget triples (one budget per source).
        let combined = sources.join("\n");
        if let Ok(q) = Query::new(&language, &combined) {
            return Self {
                lang,
                language,
                queries: vec![q],
                match_limit: QUERY_MATCH_LIMIT * 3,
            };
        }
        // Fallback: separate queries, as before (a combination-only breakage
        // must never silently disable extraction).
        let mut queries = Vec::new();
        for src in sources {
            if let Ok(q) = Query::new(&language, src) {
                queries.push(q);
            }
        }
        Self {
            lang,
            language,
            queries,
            match_limit: QUERY_MATCH_LIMIT,
        }
    }
}

/// Thread-safe tree-sitter extractor compiling each V1 language's queries once.
pub struct TreeSitterExtractor {
    dialects: BTreeMap<LangId, OnceLock<CompiledDialect>>,
    max_nesting: usize,
    per_file_timeout: Duration,
}

static GLOBAL_EXTRACTOR: OnceLock<TreeSitterExtractor> = OnceLock::new();

impl TreeSitterExtractor {
    /// Return the process-wide `TreeSitterExtractor` singleton.
    pub fn global() -> &'static Self {
        GLOBAL_EXTRACTOR.get_or_init(Self::new)
    }

    /// Construct a fresh extractor for all 8 V1 languages.
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_NESTING, DEFAULT_PER_FILE_TIMEOUT_MS)
    }

    /// Construct an extractor with explicit delimiter nesting and per-file timeout caps.
    pub fn with_limits(max_nesting: usize, per_file_timeout_ms: u64) -> Self {
        // Readiness and the first parse share one file deadline. Compile only
        // the requested dialect on first use and reuse it for later requests.
        let dialects = LangId::ALL
            .iter()
            .map(|&lang| (lang, OnceLock::new()))
            .collect();
        Self {
            dialects,
            max_nesting,
            per_file_timeout: Duration::from_millis(per_file_timeout_ms),
        }
    }

    /// Verify that every V1 language's queries compile, mirroring production:
    /// the combined query first, the separate sources when it fails.
    pub fn validate_all_queries() -> Result<(), String> {
        for &lang in LangId::ALL {
            let language = lang.language();
            let sources = CompiledDialect::sources(lang);
            if Query::new(&language, &sources.join("\n")).is_ok() {
                continue;
            }
            for src in sources {
                Query::new(&language, src).map_err(|e| format!("{lang:?} query error: {e}"))?;
            }
        }
        Ok(())
    }

    /// Detect the V1 language dialect of a path (or `None` if unsupported).
    pub fn detect_language(path: &str) -> Option<LangId> {
        LangId::from_path(path)
    }
}

impl Default for TreeSitterExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl StructureExtractor for TreeSitterExtractor {
    fn grammar_version(&self) -> &str {
        GRAMMAR_VERSION_V1
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        let Some(lang) = LangId::from_path(path) else {
            return ExtractionOutcome::UnsupportedLanguage;
        };
        let depth = max_nesting_depth(content);
        if depth > self.max_nesting {
            return ExtractionOutcome::ParserFailed {
                reason: format!("nesting_depth_exceeded:{depth}>{}", self.max_nesting),
            };
        }
        let Some(dialect) = self.dialects.get(&lang) else {
            return ExtractionOutcome::UnsupportedLanguage;
        };
        let compiled = dialect.get_or_init(|| CompiledDialect::compile(lang));
        let mut parser = Parser::new();
        if let Err(err) = parser.set_language(&compiled.language) {
            return ExtractionOutcome::ParserFailed {
                reason: format!("set_language_failed:{err}"),
            };
        }

        let deadline = Instant::now() + self.per_file_timeout;
        let mut timed_out = false;
        let mut read_cb = |byte_offset: usize, _pos: tree_sitter::Point| -> &[u8] {
            if byte_offset < content.len() {
                &content[byte_offset..]
            } else {
                &[]
            }
        };
        let mut progress = |_state: &tree_sitter::ParseState| {
            if Instant::now() >= deadline {
                timed_out = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let tree = parser.parse_with_options(
            &mut read_cb,
            None,
            Some(ParseOptions::new().progress_callback(&mut progress)),
        );
        if timed_out {
            return ExtractionOutcome::ParserFailed {
                reason: "parser_timeout".into(),
            };
        }
        let Some(tree) = tree else {
            return ExtractionOutcome::ParserFailed {
                reason: "parse_returned_none".into(),
            };
        };

        let file_scope = file_module_scope(lang, path);
        let (symbols, refs) = extract_from_tree(compiled, tree.root_node(), content, &file_scope);
        ExtractionOutcome::Extracted {
            language: lang.label().to_owned(),
            symbols,
            refs,
            has_error: tree.root_node().has_error(),
        }
    }
}

struct RawDef {
    sym: ExtractedSymbol,
    def_start_byte: usize,
    def_end_byte: usize,
    name_start_byte: usize,
    name_end_byte: usize,
}

struct RawRef {
    name: String,
    kind: EdgeKind,
    bare_call: bool,
    scope: String,
    line: u32,
    col: u32,
    start_byte: usize,
    end_byte: usize,
}

fn extract_from_tree(
    compiled: &CompiledDialect,
    root: Node<'_>,
    source: &[u8],
    file_scope: &str,
) -> (Vec<ExtractedSymbol>, Vec<ExtractedRef>) {
    let mut raw_defs: Vec<RawDef> = Vec::new();
    let mut raw_refs: Vec<RawRef> = Vec::new();
    let mut imports: Vec<ExtractedRef> = Vec::new();

    for query in &compiled.queries {
        let names = query.capture_names();
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(compiled.match_limit);
        let mut matches = cursor.matches(query, root, source);
        while let Some(m) = matches.next() {
            process_match(
                compiled.lang,
                names,
                m.captures(),
                source,
                file_scope,
                &mut raw_defs,
                &mut raw_refs,
                &mut imports,
            );
        }
    }

    // Deduplicate definitions by `(line, col, name)`, preferring more specific kinds
    // (Test > Trait/Method/Const/Macro > Type/Function/Field/Module).
    let mut by_pos: BTreeMap<(u32, u32, String), RawDef> = BTreeMap::new();
    for def in raw_defs {
        let key = (def.sym.line, def.sym.col, def.sym.name.clone());
        match by_pos.get(&key) {
            Some(existing) if kind_priority(existing.sym.kind) >= kind_priority(def.sym.kind) => {}
            _ => {
                by_pos.insert(key, def);
            }
        }
    }

    let mut defs: Vec<RawDef> = by_pos.into_values().collect();
    defs.sort_by(|a, b| {
        a.sym
            .line
            .cmp(&b.sym.line)
            .then_with(|| a.sym.col.cmp(&b.sym.col))
            .then_with(|| a.sym.qualified_name.cmp(&b.sym.qualified_name))
    });

    let def_name_spans: HashSet<(usize, usize)> = defs
        .iter()
        .map(|d| (d.name_start_byte, d.name_end_byte))
        .collect();
    let impl_spans: HashSet<(usize, usize)> = raw_refs
        .iter()
        .filter(|r| r.kind == EdgeKind::Implementation)
        .map(|r| (r.start_byte, r.end_byte))
        .collect();

    // Deduplicate refs by `(line, col, kind, name)` and attach innermost enclosing caller symbol.
    let mut ref_map: BTreeMap<(u32, u32, EdgeKind, String), ExtractedRef> = BTreeMap::new();
    let functions: HashSet<_> = defs
        .iter()
        .filter(|d| matches!(d.sym.kind, SymbolKind::Function | SymbolKind::Test))
        .map(|d| (d.sym.scope.as_str(), d.sym.name.as_str()))
        .collect();
    for mut r in raw_refs {
        if def_name_spans.contains(&(r.start_byte, r.end_byte)) {
            continue;
        }
        if r.kind == EdgeKind::TypeUse && impl_spans.contains(&(r.start_byte, r.end_byte)) {
            continue;
        }
        let ignored = is_ignored_ref_name(&r.name);
        if ignored && !r.bare_call {
            continue;
        }
        let caller = enclosing_caller(&defs, r.start_byte);
        // A directly called local function (even `get` or `flush`) is known
        // here. Do not apply that binding to a selector on another object.
        if r.bare_call {
            let scope = caller.as_deref().unwrap_or(&r.scope);
            let local = std::iter::successors(Some(scope), |s| s.rsplit_once("::").map(|(p, _)| p))
                // Rust child modules do not inherit the parent's bindings.
                .take_while(|s| compiled.lang != LangId::Rust || s.len() >= r.scope.len())
                .find(|s| functions.contains(&(*s, r.name.as_str())));
            if let Some(scope) = local {
                r.scope = scope.to_owned();
            } else if ignored {
                continue;
            }
        }
        let key = (r.line, r.col, r.kind, r.name.clone());
        ref_map.entry(key).or_insert_with(|| ExtractedRef {
            name: r.name,
            kind: r.kind,
            scope: r.scope,
            caller_qualified_name: caller,
            line: r.line,
            col: r.col,
        });
    }
    for imp in imports {
        if is_ignored_ref_name(&imp.name) {
            continue;
        }
        let key = (imp.line, imp.col, imp.kind, imp.name.clone());
        ref_map.entry(key).or_insert(imp);
    }

    let symbols: Vec<ExtractedSymbol> = defs.into_iter().map(|d| d.sym).collect();
    let refs: Vec<ExtractedRef> = ref_map.into_values().collect();
    (symbols, refs)
}

#[allow(clippy::too_many_arguments)]
fn process_match(
    lang: LangId,
    capture_names: &[&str],
    captures: &[tree_sitter::QueryCapture<'_>],
    source: &[u8],
    file_scope: &str,
    raw_defs: &mut Vec<RawDef>,
    raw_refs: &mut Vec<RawRef>,
    imports: &mut Vec<ExtractedRef>,
) {
    let mut name_node: Option<Node<'_>> = None;
    let mut def_pair: Option<(SymbolKind, Node<'_>)> = None;
    let mut ref_pair: Option<(EdgeKind, Node<'_>)> = None;
    let mut is_const_candidate = false;

    for cap in captures {
        let cap_name = capture_names.get(cap.index as usize).copied().unwrap_or("");
        match cap_name {
            "name" => name_node = Some(cap.node),
            "import_decl" => {
                let scope = lexical_scope(lang, cap.node, source, file_scope, false);
                extract_imports_from_node(lang, cap.node, source, &scope, imports);
                return;
            }
            "definition.module_decl" => {
                // Java `package com.example.app;`
                let raw = node_text(cap.node, source)
                    .trim_start_matches("package")
                    .trim()
                    .trim_end_matches(';')
                    .trim()
                    .replace('.', "::");
                if !raw.is_empty() {
                    let pos = cap.node.start_position();
                    let end = cap.node.end_position();
                    raw_defs.push(RawDef {
                        sym: ExtractedSymbol {
                            name: raw.clone(),
                            qualified_name: raw,
                            kind: SymbolKind::Module,
                            scope: file_scope.to_owned(),
                            line: pos.row as u32 + 1,
                            end_line: end.row as u32 + 1,
                            col: pos.column as u32 + 1,
                        },
                        def_start_byte: cap.node.start_byte(),
                        def_end_byte: cap.node.end_byte(),
                        name_start_byte: cap.node.start_byte(),
                        name_end_byte: cap.node.end_byte(),
                    });
                }
                return;
            }
            "definition.const_candidate" => {
                is_const_candidate = true;
                def_pair = Some((SymbolKind::Const, cap.node));
            }
            _ if cap_name.starts_with("definition.") => {
                if let Some(kind) = map_def_capture(cap_name) {
                    def_pair = Some((kind, cap.node));
                }
            }
            _ if cap_name.starts_with("reference.") => {
                if let Some(kind) = map_ref_capture(cap_name, cap.node) {
                    ref_pair = Some((kind, cap.node));
                }
            }
            _ => {}
        }
    }

    let Some(nnode) = name_node else {
        return;
    };

    if let Some((init_kind, dnode)) = def_pair {
        // JS/TS `const x = ...`: skip function values (already captured as Function) and non-const `let`.
        if is_const_candidate {
            if dnode.kind() == "lexical_declaration"
                && !node_text(dnode, source).starts_with("const")
            {
                return;
            }
            if let Some(parent_decl) = nnode.parent()
                && let Some(val) = parent_decl.child_by_field_name("value")
                && matches!(val.kind(), "arrow_function" | "function_expression")
            {
                return;
            }
        }
        let raw_name = clean_symbol_name(node_text(nnode, source));
        if raw_name.is_empty() {
            return;
        }
        let Some(kind) = refine_symbol_kind(lang, init_kind, dnode, &raw_name, source) else {
            return;
        };
        let scope = lexical_scope(lang, dnode, source, file_scope, true);
        let qualified_name = if scope.is_empty() {
            raw_name.clone()
        } else {
            format!("{scope}::{raw_name}")
        };
        let pos = nnode.start_position();
        let end = dnode.end_position();
        raw_defs.push(RawDef {
            sym: ExtractedSymbol {
                name: raw_name,
                qualified_name,
                kind,
                scope,
                line: pos.row as u32 + 1,
                end_line: end.row as u32 + 1,
                col: pos.column as u32 + 1,
            },
            def_start_byte: dnode.start_byte(),
            def_end_byte: dnode.end_byte(),
            name_start_byte: nnode.start_byte(),
            name_end_byte: nnode.end_byte(),
        });
        return;
    }

    if let Some((mut edge_kind, rnode)) = ref_pair {
        // Avoid double-capturing bare inner `type_identifier` inside a `scoped_type_identifier`
        // (e.g. `std::io::Error` is already captured qualified as `std::io::Error`).
        if lang == LangId::Rust
            && edge_kind == EdgeKind::TypeUse
            && nnode.kind() == "type_identifier"
            && nnode
                .parent()
                .is_some_and(|p| p.kind() == "scoped_type_identifier")
        {
            return;
        }
        // C# upstream tags.scm tags `base_list` items as `@reference.class` / `@reference.interface`.
        if lang == LangId::CSharp && has_parent_kind(nnode, "base_list") {
            edge_kind = EdgeKind::Implementation;
        }
        // JS/TS `test("name", ...)` / `it("name", ...)` produces a Test symbol definition in addition to the call.
        if matches!(lang, LangId::TypeScript | LangId::Tsx | LangId::JavaScript)
            && edge_kind == EdgeKind::Call
            && matches!(node_text(nnode, source), "test" | "it")
            && let Some(test_name) = js_test_call_name(rnode, source)
        {
            let scope = lexical_scope(lang, rnode, source, file_scope, true);
            let qualified_name = if scope.is_empty() {
                test_name.clone()
            } else {
                format!("{scope}::{test_name}")
            };
            let pos = rnode.start_position();
            let end = rnode.end_position();
            raw_defs.push(RawDef {
                sym: ExtractedSymbol {
                    name: test_name,
                    qualified_name,
                    kind: SymbolKind::Test,
                    scope,
                    line: pos.row as u32 + 1,
                    end_line: end.row as u32 + 1,
                    col: pos.column as u32 + 1,
                },
                def_start_byte: rnode.start_byte(),
                def_end_byte: rnode.end_byte(),
                name_start_byte: nnode.start_byte(),
                name_end_byte: nnode.end_byte(),
            });
            return;
        }
        let raw_name = clean_ref_name(lang, nnode, source);
        if raw_name.is_empty() {
            return;
        }
        let scope = lexical_scope(lang, rnode, source, file_scope, false);
        let pos = nnode.start_position();
        raw_refs.push(RawRef {
            name: raw_name,
            kind: edge_kind,
            bare_call: edge_kind == EdgeKind::Call
                && nnode.kind() == "identifier"
                && matches!(
                    lang,
                    LangId::Rust
                        | LangId::Go
                        | LangId::Python
                        | LangId::TypeScript
                        | LangId::Tsx
                        | LangId::JavaScript
                )
                && nnode.parent().is_some_and(|p| {
                    matches!(p.kind(), "call" | "call_expression" | "generic_function")
                }),
            scope,
            line: pos.row as u32 + 1,
            col: pos.column as u32 + 1,
            start_byte: nnode.start_byte(),
            end_byte: nnode.end_byte(),
        });
    }
}

fn map_def_capture(cap: &str) -> Option<SymbolKind> {
    match cap {
        "definition.function" => Some(SymbolKind::Function),
        "definition.method" => Some(SymbolKind::Method),
        "definition.class" | "definition.struct" | "definition.type" | "definition.enum" => {
            Some(SymbolKind::Type)
        }
        "definition.interface" | "definition.trait" => Some(SymbolKind::Trait),
        "definition.module" => Some(SymbolKind::Module),
        "definition.constant" | "definition.const" => Some(SymbolKind::Const),
        "definition.field" => Some(SymbolKind::Field),
        "definition.macro" => Some(SymbolKind::Macro),
        "definition.test" => Some(SymbolKind::Test),
        _ => None,
    }
}

fn map_ref_capture(cap: &str, node: Node<'_>) -> Option<EdgeKind> {
    match cap {
        "reference.call" | "reference.send" => Some(EdgeKind::Call),
        "reference.implementation" => Some(EdgeKind::Implementation),
        "reference.import" => Some(EdgeKind::Import),
        "reference.class" | "reference.type" | "reference.type_use" | "reference.interface" => {
            if matches!(node.kind(), "superclass" | "type_list" | "base_list") {
                Some(EdgeKind::Implementation)
            } else {
                Some(EdgeKind::TypeUse)
            }
        }
        _ => None,
    }
}

fn kind_priority(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Test => 9,
        SymbolKind::Trait => 8,
        SymbolKind::Method => 7,
        SymbolKind::Macro => 6,
        SymbolKind::Const => 5,
        SymbolKind::Field => 4,
        SymbolKind::Type => 3,
        SymbolKind::Function => 2,
        SymbolKind::Module => 1,
    }
}

fn clean_symbol_name(raw: &str) -> String {
    base_type_name(raw)
        .rsplit("::")
        .next()
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn clean_ref_name(lang: LangId, nnode: Node<'_>, source: &[u8]) -> String {
    if matches!(lang, LangId::TypeScript | LangId::Tsx | LangId::JavaScript)
        && let Some(parent) = nnode.parent()
        && parent.kind() == "member_expression"
        && parent
            .child_by_field_name("object")
            .is_some_and(|obj| obj.kind() == "this")
    {
        return format!("this::{}", node_text(nnode, source));
    }
    // For Rust `self.method()` or Python `self.method()`, preserve `self::method` so
    // the resolver can hit Rung 1 against the enclosing type.
    if matches!(lang, LangId::Rust)
        && nnode.kind() == "field_identifier"
        && let Some(parent) = nnode.parent()
        && parent.kind() == "field_expression"
        && let Some(val) = parent.child_by_field_name("value")
        && node_text(val, source) == "self"
    {
        return format!("self::{}", node_text(nnode, source));
    }
    if matches!(lang, LangId::Python)
        && let Some(parent) = nnode.parent()
        && parent.kind() == "attribute"
        && let Some(obj) = parent.child_by_field_name("object")
        && node_text(obj, source) == "self"
    {
        return format!("self::{}", node_text(nnode, source));
    }
    let text = node_text(nnode, source);
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    base_type_name(&compact)
}

fn has_parent_kind(node: Node<'_>, kind: &str) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == kind {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn js_test_call_name(call_node: Node<'_>, source: &[u8]) -> Option<String> {
    let args = call_node.child_by_field_name("arguments")?;
    let first = args.named_child(0)?;
    if first.kind() == "string" {
        let s = node_text(first, source)
            .trim_matches(['"', '\'', '`'])
            .trim();
        if !s.is_empty() && s.len() <= 80 {
            return Some(s.to_owned());
        }
    }
    None
}

fn enclosing_caller(defs: &[RawDef], byte_offset: usize) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for d in defs {
        if d.def_start_byte <= byte_offset
            && byte_offset < d.def_end_byte
            && matches!(
                d.sym.kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Test | SymbolKind::Type
            )
        {
            let span = d.def_end_byte - d.def_start_byte;
            if best.is_none_or(|(best_span, _)| span < best_span) {
                best = Some((span, d.sym.qualified_name.as_str()));
            }
        }
    }
    best.map(|(_, q)| q.to_owned())
}

#[test]
fn parser_compiles_only_requested_dialects() {
    let extractor = TreeSitterExtractor::new();
    let compiled = || {
        extractor
            .dialects
            .iter()
            .filter_map(|(&lang, dialect)| dialect.get().map(|_| lang))
            .collect::<Vec<_>>()
    };
    assert!(compiled().is_empty());
    assert!(matches!(
        extractor.extract("README.xyz", b"plain text"),
        ExtractionOutcome::UnsupportedLanguage
    ));
    assert!(compiled().is_empty());
    let check_symbol = |path: &str, source: &[u8], name: &str| {
        assert!(matches!(
            extractor.extract(path, source),
            ExtractionOutcome::Extracted { symbols, .. } if symbols.iter().any(|s| s.name == name)
        ));
    };
    check_symbol("a.rs", b"pub fn alpha() {}", "alpha");
    assert_eq!(compiled(), [LangId::Rust]);
    check_symbol("b.py", b"def beta(): pass", "beta");
    check_symbol("c.rs", b"pub fn gamma() {}", "gamma");
    assert_eq!(compiled(), [LangId::Rust, LangId::Python]);
}

#[test]
fn perf_each_language_compiles_a_single_combined_query() {
    for &lang in LangId::ALL {
        let dialect = CompiledDialect::compile(lang);
        assert_eq!(
            dialect.queries.len(),
            1,
            "{lang:?}: expected one combined query per language"
        );
    }
}

#[test]
fn extract_reports_error_nodes() {
    let extractor = TreeSitterExtractor::new();
    let broken = b"pub fn keeps_calling() {\n<<<<<<< HEAD\n    target_fn();\n=======\n}\n";
    assert!(
        matches!(
            extractor.extract("broken.rs", broken),
            ExtractionOutcome::Extracted {
                has_error: true,
                ..
            }
        ),
        "conflict markers must flag error nodes"
    );
    let clean = b"pub fn keeps_calling() {\n    target_fn();\n}\n";
    assert!(
        matches!(
            extractor.extract("clean.rs", clean),
            ExtractionOutcome::Extracted {
                has_error: false,
                ..
            }
        ),
        "clean source must not flag error nodes"
    );
}
