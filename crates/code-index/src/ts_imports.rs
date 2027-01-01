//! AST helpers for import expansion, lexical scope resolution, and context-aware
//! symbol kind refinement across the 8 V1 languages.

use tree_sitter::Node;

use crate::structure::{EdgeKind, ExtractedRef, SymbolKind};
use crate::ts_queries::LangId;

/// Compute the default module/package scope from a repository-relative file path.
/// File-module languages (Rust, Python, TS/JS) include the file stem (`src/net/tls.rs` -> `src::net::tls`);
/// package/namespace/header languages (Go, Java, C, C++, C#) share the directory scope (`goapp/store.go` -> `goapp`).
pub(crate) fn file_module_scope(lang: LangId, path: &str) -> String {
    let clean = path.replace('\\', "/");
    match lang {
        LangId::Go | LangId::Java | LangId::C | LangId::Cpp | LangId::CSharp => {
            let dir = clean.rsplit_once('/').map_or("", |(d, _)| d);
            dir.split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("::")
        }
        LangId::Rust | LangId::Python | LangId::TypeScript | LangId::Tsx | LangId::JavaScript => {
            let no_ext = match clean.rsplit_once('.') {
                Some((stem, _)) => stem,
                None => clean.as_str(),
            };
            let trimmed = no_ext
                .strip_suffix("/mod")
                .or_else(|| no_ext.strip_suffix("/index"))
                .or_else(|| no_ext.strip_suffix("/__init__"))
                .unwrap_or(no_ext);
            trimmed
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("::")
        }
    }
}

/// Extract the text of an AST node trimmed of surrounding whitespace.
pub(crate) fn node_text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or("").trim()
}

/// Build the enclosing lexical scope by walking container ancestors above `def_node`.
pub(crate) fn lexical_scope(
    lang: LangId,
    def_node: Node<'_>,
    source: &[u8],
    file_scope: &str,
    definition: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    // Go declares the receiver on the method itself, not on a parent type.
    let mut cur = if lang == LangId::Go && def_node.kind() == "method_declaration" {
        Some(def_node)
    } else {
        def_node.parent()
    };
    while let Some(node) = cur {
        // Local definitions in different functions can share a name. Calls
        // use their enclosing caller to look up these definitions.
        if definition
            && matches!(
                (lang, node.kind()),
                (LangId::Rust, "function_item")
                    | (LangId::Python, "function_definition")
                    | (
                        LangId::TypeScript | LangId::Tsx | LangId::JavaScript,
                        "function_declaration" | "method_definition" | "variable_declarator"
                    )
            )
            && (node.kind() != "variable_declarator"
                || node
                    .child_by_field_name("value")
                    .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression")))
            && let Some(name) = node.child_by_field_name("name")
            && matches!(name.kind(), "identifier" | "property_identifier")
        {
            parts.push(node_text(name, source).to_owned());
        }
        if let Some(seg) = container_segment(lang, node, source)
            && !seg.is_empty()
        {
            parts.push(seg);
        }
        cur = node.parent();
    }
    parts.reverse();
    if parts.is_empty() {
        file_scope.to_owned()
    } else if file_scope.is_empty() {
        parts.join("::")
    } else {
        format!("{file_scope}::{}", parts.join("::"))
    }
}

fn container_segment(lang: LangId, node: Node<'_>, source: &[u8]) -> Option<String> {
    let k = node.kind();
    match lang {
        LangId::Rust => match k {
            "mod_item" | "struct_item" | "enum_item" | "union_item" | "trait_item" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            "impl_item" => node
                .child_by_field_name("type")
                .map(|n| base_type_name(node_text(n, source))),
            _ => None,
        },
        LangId::Python => match k {
            "class_definition" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            _ => None,
        },
        LangId::TypeScript | LangId::Tsx | LangId::JavaScript => match k {
            "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "interface_declaration"
            | "module"
            | "enum_declaration" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            _ => None,
        },
        LangId::Go => match k {
            "type_spec" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            "method_declaration" => go_receiver_type(node, source),
            _ => None,
        },
        LangId::Java => match k {
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            _ => None,
        },
        LangId::C | LangId::Cpp => match k {
            "struct_specifier"
            | "union_specifier"
            | "class_specifier"
            | "namespace_definition"
            | "enum_specifier" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).to_owned()),
            _ => None,
        },
        LangId::CSharp => match k {
            "namespace_declaration"
            | "file_scoped_namespace_declaration"
            | "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => node
                .child_by_field_name("name")
                .map(|n| node_text(n, source).replace('.', "::")),
            _ => None,
        },
    }
}

fn go_receiver_type(method_node: Node<'_>, source: &[u8]) -> Option<String> {
    let recv = method_node.child_by_field_name("receiver")?;
    let mut cursor = recv.walk();
    for child in recv.children(&mut cursor) {
        if child.kind() == "parameter_declaration"
            && let Some(ty) = child.child_by_field_name("type")
        {
            let ty = node_text(ty, source).trim_start_matches('*');
            return Some(base_type_name(
                ty.split_once('[').map_or(ty, |(base, _)| base),
            ));
        }
    }
    None
}

/// Strip generic arguments and whitespace from a type expression (`Foo<'a, T>` -> `Foo`).
pub(crate) fn base_type_name(raw: &str) -> String {
    let no_gen = raw.split('<').next().unwrap_or(raw).trim();
    no_gen
        .trim_start_matches('&')
        .trim_start_matches("mut ")
        .trim_start_matches('*')
        .trim()
        .replace('.', "::")
}

/// Refine a captured symbol kind using AST context (methods inside classes/impls,
/// tests via attributes/annotations/naming, constants via modifiers).
pub(crate) fn refine_symbol_kind(
    lang: LangId,
    initial: SymbolKind,
    def_node: Node<'_>,
    name: &str,
    source: &[u8],
) -> Option<SymbolKind> {
    match lang {
        LangId::Rust => {
            if matches!(initial, SymbolKind::Function | SymbolKind::Method)
                && rust_has_test_attr(def_node, source)
            {
                return Some(SymbolKind::Test);
            }
            if matches!(initial, SymbolKind::Function | SymbolKind::Method)
                && let Some(parent) = def_node.parent()
                && parent.kind() == "declaration_list"
            {
                let in_type_or_trait = parent
                    .parent()
                    .is_some_and(|gp| matches!(gp.kind(), "impl_item" | "trait_item"));
                return Some(if in_type_or_trait {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                });
            }
            Some(initial)
        }
        LangId::Python => {
            if initial == SymbolKind::Function {
                if name.starts_with("test_") {
                    return Some(SymbolKind::Test);
                }
                if std::iter::successors(def_node.parent(), |n| n.parent())
                    .find(|n| matches!(n.kind(), "class_definition" | "function_definition"))
                    .is_some_and(|n| n.kind() == "class_definition")
                {
                    return Some(SymbolKind::Method);
                }
            }
            if initial == SymbolKind::Field && has_ancestor(def_node, "function_definition") {
                return None;
            }
            Some(initial)
        }
        LangId::TypeScript | LangId::Tsx | LangId::JavaScript => {
            if initial == SymbolKind::Function && name.starts_with("test_") {
                return Some(SymbolKind::Test);
            }
            Some(initial)
        }
        LangId::Go => {
            if initial == SymbolKind::Function
                && (name.starts_with("Test")
                    || name.starts_with("Benchmark")
                    || name.starts_with("Fuzz"))
            {
                return Some(SymbolKind::Test);
            }
            Some(initial)
        }
        LangId::Java => {
            if initial == SymbolKind::Method && has_java_annotation(def_node, source, "Test") {
                return Some(SymbolKind::Test);
            }
            if initial == SymbolKind::Field {
                let text = node_text(def_node, source);
                if text.contains("static") && text.contains("final") {
                    return Some(SymbolKind::Const);
                }
            }
            Some(initial)
        }
        LangId::C | LangId::Cpp => {
            if initial == SymbolKind::Function {
                // Only treat actual function definitions / prototypes, not call expressions.
                if name.starts_with("test_") || name.starts_with("Test") {
                    return Some(SymbolKind::Test);
                }
                if has_ancestor(def_node, "class_specifier")
                    || has_ancestor(def_node, "struct_specifier")
                {
                    return Some(SymbolKind::Method);
                }
            }
            Some(initial)
        }
        LangId::CSharp => {
            if initial == SymbolKind::Method && has_csharp_test_attr(def_node, source) {
                return Some(SymbolKind::Test);
            }
            if initial == SymbolKind::Field {
                let text = node_text(def_node, source);
                if text.contains("const ")
                    || (text.contains("static ") && text.contains("readonly "))
                {
                    return Some(SymbolKind::Const);
                }
            }
            Some(initial)
        }
    }
}

fn has_ancestor(node: Node<'_>, kind: &str) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == kind {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn rust_has_test_attr(def_node: Node<'_>, source: &[u8]) -> bool {
    let mut prev = def_node.prev_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "attribute_item" {
            let txt = node_text(sib, source);
            if txt.contains("#[test")
                || txt.contains("::test]")
                || txt.contains("::test(")
                || txt.contains("#[rstest")
            {
                return true;
            }
            prev = sib.prev_sibling();
        } else if sib.kind() == "line_comment" || sib.kind() == "block_comment" {
            prev = sib.prev_sibling();
        } else {
            break;
        }
    }
    false
}

fn has_java_annotation(def_node: Node<'_>, source: &[u8], ann_name: &str) -> bool {
    let mut cursor = def_node.walk();
    for child in def_node.children(&mut cursor) {
        if child.kind() == "modifiers" {
            let txt = node_text(child, source);
            if txt.contains(&format!("@{ann_name}")) {
                return true;
            }
        }
    }
    false
}

fn has_csharp_test_attr(def_node: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = def_node.walk();
    for child in def_node.children(&mut cursor) {
        if child.kind() == "attribute_list" {
            let txt = node_text(child, source);
            if txt.contains("Fact")
                || txt.contains("Theory")
                || txt.contains("Test")
                || txt.contains("TestMethod")
            {
                return true;
            }
        }
    }
    false
}

/// Expand language-specific import statements into normalized `EdgeKind::Import` refs.
pub(crate) fn extract_imports_from_node(
    lang: LangId,
    node: Node<'_>,
    source: &[u8],
    scope: &str,
    out: &mut Vec<ExtractedRef>,
) {
    match lang {
        LangId::Rust => {
            if let Some(arg) = node.child_by_field_name("argument") {
                collect_rust_use_tree(arg, "", source, scope, out);
            }
        }
        LangId::Python => collect_python_import(node, source, scope, out),
        LangId::TypeScript | LangId::Tsx | LangId::JavaScript => {
            collect_js_ts_import(node, source, scope, out)
        }
        LangId::Go => {
            if let Some(path_node) = node.child_by_field_name("path") {
                let raw = node_text(path_node, source)
                    .trim_matches('"')
                    .trim_matches('`');
                if !raw.is_empty() {
                    push_import(raw.replace('/', "::"), path_node, scope, out);
                }
            }
        }
        LangId::Java => {
            let raw = node_text(node, source)
                .trim_start_matches("import")
                .trim()
                .trim_start_matches("static")
                .trim()
                .trim_end_matches(';')
                .trim_end_matches(".*")
                .trim();
            if !raw.is_empty() {
                push_import(raw.replace('.', "::"), node, scope, out);
            }
        }
        LangId::C | LangId::Cpp => {
            if let Some(path_node) = node.child_by_field_name("path") {
                let raw = node_text(path_node, source)
                    .trim_matches('"')
                    .trim_matches('<')
                    .trim_matches('>');
                if !raw.is_empty() {
                    push_import(raw.to_owned(), path_node, scope, out);
                }
            }
        }
        LangId::CSharp => {
            if let Some(last_idx) = node.named_child_count().checked_sub(1)
                && let Ok(idx) = u32::try_from(last_idx)
                && let Some(target) = node.named_child(idx)
            {
                let raw = node_text(target, source).replace('.', "::");
                if !raw.is_empty() {
                    push_import(raw, target, scope, out);
                }
            }
        }
    }
}

fn collect_rust_use_tree(
    node: Node<'_>,
    prefix: &str,
    source: &[u8],
    scope: &str,
    out: &mut Vec<ExtractedRef>,
) {
    match node.kind() {
        "scoped_use_list" => {
            let seg = node
                .child_by_field_name("path")
                .map(|p| node_text(p, source))
                .unwrap_or("");
            let next_prefix = join_path(prefix, seg);
            if let Some(list) = node.child_by_field_name("list") {
                let mut cursor = list.walk();
                for child in list.named_children(&mut cursor) {
                    collect_rust_use_tree(child, &next_prefix, source, scope, out);
                }
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_rust_use_tree(child, prefix, source, scope, out);
            }
        }
        "use_as_clause" => {
            if let Some(path_node) = node.child_by_field_name("path") {
                let mut full = join_path(prefix, node_text(path_node, source));
                if !full.is_empty() {
                    if let Some(alias) = node.child_by_field_name("alias") {
                        // Calls use the new name; the edge must still reach the old one.
                        full = format!("{full} as {}", node_text(alias, source));
                    }
                    push_import(full, path_node, scope, out);
                }
            }
        }
        "use_wildcard" => {
            let seg = node
                .named_child(0)
                .map(|c| node_text(c, source))
                .unwrap_or("");
            let full = join_path(prefix, seg);
            if !full.is_empty() {
                push_import(full, node, scope, out);
            }
        }
        "scoped_identifier" | "identifier" => {
            let raw = node_text(node, source);
            if raw == "self" {
                if !prefix.is_empty() {
                    push_import(prefix.to_owned(), node, scope, out);
                }
            } else {
                let full = join_path(prefix, raw);
                if !full.is_empty() {
                    push_import(full, node, scope, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_python_import(node: Node<'_>, source: &[u8], scope: &str, out: &mut Vec<ExtractedRef>) {
    if node.kind() == "import_statement" {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            let target = if child.kind() == "aliased_import" {
                child.child_by_field_name("name").unwrap_or(child)
            } else {
                child
            };
            let raw = node_text(target, source).replace('.', "::");
            if !raw.is_empty() {
                push_import(raw, target, scope, out);
            }
        }
    } else if node.kind() == "import_from_statement" {
        let module = node
            .child_by_field_name("module_name")
            .map(|m| {
                node_text(m, source)
                    .trim_start_matches('.')
                    .replace('.', "::")
            })
            .unwrap_or_default();
        let mut cursor = node.walk();
        for child in node.children_by_field_name("name", &mut cursor) {
            let target = if child.kind() == "aliased_import" {
                child.child_by_field_name("name").unwrap_or(child)
            } else {
                child
            };
            let item = node_text(target, source).replace('.', "::");
            if !item.is_empty() {
                push_import(join_path(&module, &item), target, scope, out);
            }
        }
    }
}

fn collect_js_ts_import(node: Node<'_>, source: &[u8], scope: &str, out: &mut Vec<ExtractedRef>) {
    let source_mod = node
        .child_by_field_name("source")
        .map(|s| {
            node_text(s, source)
                .trim_matches(['"', '\''])
                .trim_start_matches("./")
                .trim_start_matches("../")
                .trim_end_matches(".ts")
                .trim_end_matches(".tsx")
                .trim_end_matches(".js")
                .replace('/', "::")
        })
        .unwrap_or_default();

    let mut emitted = false;
    let mut stack = vec![node];
    while let Some(cur) = stack.pop() {
        match cur.kind() {
            "import_specifier" => {
                if let Some(name_node) = cur.child_by_field_name("name") {
                    let item = node_text(name_node, source);
                    if !item.is_empty() {
                        push_import(join_path(&source_mod, item), name_node, scope, out);
                        emitted = true;
                    }
                }
            }
            "namespace_import" => {
                if !source_mod.is_empty() {
                    push_import(source_mod.clone(), cur, scope, out);
                    emitted = true;
                }
            }
            "import_clause" => {
                let mut cursor = cur.walk();
                for child in cur.named_children(&mut cursor) {
                    if child.kind() == "identifier" {
                        let item = node_text(child, source);
                        if !item.is_empty() {
                            push_import(join_path(&source_mod, item), child, scope, out);
                            emitted = true;
                        }
                    } else {
                        stack.push(child);
                    }
                }
            }
            _ => {
                let mut cursor = cur.walk();
                for child in cur.named_children(&mut cursor) {
                    if matches!(
                        child.kind(),
                        "import_clause" | "named_imports" | "import_specifier" | "namespace_import"
                    ) {
                        stack.push(child);
                    }
                }
            }
        }
    }
    if !emitted && !source_mod.is_empty() {
        push_import(source_mod, node, scope, out);
    }
}

fn join_path(prefix: &str, seg: &str) -> String {
    let p = prefix.trim().trim_matches(':');
    let s = seg.trim().trim_matches(':');
    match (p.is_empty(), s.is_empty()) {
        (true, true) => String::new(),
        (true, false) => s.to_owned(),
        (false, true) => p.to_owned(),
        (false, false) => format!("{p}::{s}"),
    }
}

fn push_import(name: String, node: Node<'_>, scope: &str, out: &mut Vec<ExtractedRef>) {
    let pos = node.start_position();
    out.push(ExtractedRef {
        name,
        kind: EdgeKind::Import,
        scope: scope.to_owned(),
        caller_qualified_name: None,
        line: pos.row as u32 + 1,
        col: pos.column as u32 + 1,
    });
}
