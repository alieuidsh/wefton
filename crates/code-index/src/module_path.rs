//! Calls written through a crate or module path (`crate::a::b()`, `other_crate::b()`,
//! a `use`d name): matched against where each definition lies in the tree.
//!
//! The path of a Rust source file gives its crate folder and module path, so no manifest
//! and no further parsing is needed. A target is returned only when it is the single one.

use std::collections::BTreeMap;

use crate::structure::{ResolutionRung, StoredRef, StoredSymbol, SymbolKind};
use crate::ts_imports::file_module_scope;
use crate::ts_queries::LangId;

/// Crate folder and module path of a Rust file under `src/`.
fn place(path: &str) -> Option<(&str, Vec<&str>)> {
    let stem = path.strip_suffix(".rs")?;
    let parts: Vec<&str> = stem.split('/').collect();
    let src = parts.iter().rposition(|p| *p == "src")?;
    let folder = if src == 0 { "" } else { parts[src - 1] };
    let modules = parts[src + 1..]
        .iter()
        .copied()
        .filter(|p| !matches!(*p, "lib" | "main" | "mod"))
        .collect();
    Some((folder, modules))
}

/// Whether code writes `written` for the crate in `folder` (`wefton_code_index` or
/// `code_index` for `code-index`).
fn names_crate(written: &str, folder: &str) -> bool {
    let folder = folder.replace('-', "_");
    !folder.is_empty()
        && written
            .strip_suffix(folder.as_str())
            .is_some_and(|head| head.is_empty() || head.ends_with('_'))
}

/// The crate folder `written` names; exact beats suffix, whatever the row order.
fn crate_folder<'a>(written: &str, folders: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut suffix = None;
    for folder in folders {
        if !names_crate(written, folder) {
            continue;
        }
        if folder.replace('-', "_") == written {
            return Some(folder);
        }
        suffix = suffix.or(Some(folder));
    }
    suffix
}

/// The unique best candidate and the strength of the path evidence.
pub(crate) fn target<'a>(
    written: &str,
    from: &StoredRef,
    by_name: &BTreeMap<&'a str, Vec<&'a StoredSymbol>>,
    accepts: impl Fn(SymbolKind) -> bool,
) -> Option<(&'a StoredSymbol, ResolutionRung)> {
    // A test or example file belongs to no `src/`: only a crate's name leads from it.
    let own = place(&from.path);
    let segments: Vec<&str> = written.split("::").collect();
    if segments.len() < 2 || matches!(segments[0], "self" | "Self" | "std" | "core" | "alloc") {
        return None;
    }
    let name = *segments.last()?;
    let candidates = by_name.get(name)?;
    let parents = segments.iter().take_while(|part| **part == "super").count();
    let local = matches!(segments[0], "crate" | "super");
    let mut segments = &segments[parents + usize::from(segments[0] == "crate")..];
    if matches!(segments.first(), None | Some(&("crate" | "super"))) {
        return None;
    }
    // Resolve every parent before comparing paths. A suffix match outside
    // that parent may be useful, but cannot establish the target.
    // Lexical scopes also include impls, so extra scope segments do not
    // reliably tell us how many inline modules surround this reference.
    let nested = parents > 0
        && !from.scope.is_empty()
        && from.scope != file_module_scope(LangId::Rust, &from.path);
    let parent = if parents > 0 && !nested {
        let (_, modules) = own.as_ref()?;
        &modules[..modules.len().checked_sub(parents)?]
    } else {
        &[][..]
    };
    let folders = || {
        candidates
            .iter()
            .filter_map(|s| place(&s.path))
            .map(|(f, _)| f)
    };
    let folder = (!local)
        .then(|| crate_folder(segments[0], folders()))
        .flatten();
    if folder.is_some() {
        segments = &segments[1..];
    }
    let folder = folder.or_else(|| own.as_ref().map(|(folder, _)| *folder))?;
    // 0: the path as written. 1: its tail. 2: re-exported by a module above it.
    // 3: a member of a type that another module of the crate re-exports.
    let mut found: [Vec<&StoredSymbol>; 4] = Default::default();
    // A module and a function may share a name: a call means the function.
    for symbol in candidates.iter().filter(|s| accepts(s.kind)) {
        let Some((symbol_folder, modules)) = place(&symbol.path) else {
            continue;
        };
        if symbol_folder != folder {
            continue;
        }
        // A qualified name starts with its file's own scope.
        let scope = file_module_scope(LangId::Rust, &symbol.path);
        let inside: Vec<&str> = symbol
            .qualified_name
            .strip_prefix(&format!("{scope}::"))
            .unwrap_or(&symbol.qualified_name)
            .split("::")
            .collect();
        let full: Vec<&str> = modules.iter().chain(&inside).copied().collect();
        if full.strip_prefix(parent) == Some(segments) {
            found[0].push(symbol);
        } else if full.ends_with(segments) {
            found[1].push(symbol);
        } else if segments.ends_with(&inside)
            && modules.starts_with(&segments[..segments.len() - inside.len()])
        {
            found[2].push(symbol);
        } else if inside.len() > 1
            && inside[0].starts_with(char::is_uppercase)
            && segments.ends_with(&inside)
        {
            found[3].push(symbol);
        }
    }
    let (tier, best) = found
        .into_iter()
        .enumerate()
        .find(|(_, hits)| !hits.is_empty())?;
    let rung = if tier == 3 || nested || (parents > 0 && tier != 0) {
        ResolutionRung::Scoped
    } else {
        ResolutionRung::Exact
    };
    (best.len() == 1).then(|| (best[0], rung))
}

/// The full path and the name in use of one Rust `use` item (`a::b as c` or `a::b`).
pub(crate) fn imported(written: &str) -> (&str, &str) {
    match written.split_once(" as ") {
        Some((path, alias)) => (path.trim(), alias.trim()),
        None => (
            written,
            written.rsplit("::").next().unwrap_or(written).trim(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_path_gives_crate_and_modules() {
        assert_eq!(
            place("crates/code-index/src/a/mod.rs"),
            Some(("code-index", vec!["a"]))
        );
        assert_eq!(place("src/lib.rs"), Some(("", vec![])));
        assert_eq!(place("crates/x/tests/it.rs"), None);
        assert!(names_crate("wefton_code_index", "code-index"));
        assert!(!names_crate("barcode_index", "code-index"));
    }

    #[test]
    fn a_use_item_may_rename() {
        assert_eq!(imported("a::b as c"), ("a::b", "c"));
        assert_eq!(imported("a::b"), ("a::b", "b"));
    }

    #[test]
    fn exact_crate_name_beats_suffix_match() {
        let folders = ["store", "zzz-store"];
        assert_eq!(
            crate_folder("zzz_store", folders.into_iter()),
            Some("zzz-store")
        );
        assert_eq!(crate_folder("store", folders.into_iter()), Some("store"));
    }
}
