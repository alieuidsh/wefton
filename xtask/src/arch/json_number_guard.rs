//! Forbids direct `JsonNumber::Signed(...)` construction outside
//! `crates/foundation/src/core_error.rs`. Whole numbers have one canonical
//! form (`Unsigned` for `0..=u64::MAX`, `Signed` for strictly negative values
//! `i64::MIN..=-1`), so production code must use `JsonNumber::from_i64`,
//! `JsonNumber::from_u64`, `JsonNumber::Unsigned`, or
//! `JsonNumber::parse_json_token`.

use std::io::Write;
use std::path::Path;

const OWNER: &str = "crates/foundation/src/core_error.rs";

#[derive(Debug, Clone)]
struct Tok {
    text: String,
    line: usize,
}

fn tokenize(s: &str) -> Vec<Tok> {
    let b = s.as_bytes();
    let (mut i, mut line) = (0, 1);
    let mut out = Vec::new();
    while i < b.len() {
        if b[i] == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.get(i..i + 2) == Some(b"//") {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b.get(i..i + 2) == Some(b"/*") {
            i += 2;
            let mut depth = 1usize;
            while i < b.len() && depth > 0 {
                if b.get(i..i + 2) == Some(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b.get(i..i + 2) == Some(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literals r#"..."#, br#"..."#, cr#"..."#
        let raw_start = if b[i] == b'r' {
            Some(i + 1)
        } else if matches!(b.get(i..i + 2), Some(b"br" | b"cr")) {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut p) = raw_start {
            let prefix_end = p;
            while b.get(p) == Some(&b'#') {
                p += 1;
            }
            if b.get(p) == Some(&b'"') {
                let hashes = p - prefix_end;
                i = p + 1;
                while i < b.len() {
                    if b[i] == b'"'
                        && i + 1 + hashes <= b.len()
                        && b[i + 1..i + 1 + hashes].iter().all(|c| *c == b'#')
                    {
                        i += 1 + hashes;
                        break;
                    }
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                continue;
            }
        }
        // String / char literals
        let quote = if b[i] == b'"' || b[i] == b'\'' {
            Some(i)
        } else if (b[i] == b'b' && matches!(b.get(i + 1), Some(b'"' | b'\'')))
            || (b[i] == b'c' && b.get(i + 1) == Some(&b'"'))
        {
            Some(i + 1)
        } else {
            None
        };
        if let Some(q) = quote {
            let ch = b[q];
            if ch == b'\'' {
                // Distinguish lifetime ('a) from char literal ('a' or '\n').
                let mut p = q + 1;
                if b.get(p) == Some(&b'\\') {
                    p += 1;
                    if b.get(p) == Some(&b'u') && b.get(p + 1) == Some(&b'{') {
                        p += 2;
                        while p < b.len() && b[p] != b'}' {
                            p += 1;
                        }
                        p += usize::from(p < b.len());
                    } else if b.get(p) == Some(&b'x') {
                        p = (p + 3).min(b.len());
                    } else {
                        p += usize::from(p < b.len());
                    }
                } else if p < b.len() {
                    let step = s[p..].chars().next().map_or(1, char::len_utf8);
                    p += step;
                }
                if b.get(p) == Some(&b'\'') {
                    i = p + 1;
                    continue;
                }
                // Lifetime tick: skip single byte
                i = q + 1;
                continue;
            }
            let mut p = q + 1;
            while p < b.len() {
                if b[p] == b'\\' {
                    if b.get(p + 1) == Some(&b'\n') {
                        line += 1;
                    }
                    p += 2;
                    continue;
                }
                if b[p] == b'\n' {
                    line += 1;
                }
                if b[p] == b'"' {
                    p += 1;
                    break;
                }
                p += 1;
            }
            i = p;
            continue;
        }
        // Multi-char punctuation
        if matches!(b.get(i..i + 2), Some(b"::" | b"=>" | b"->" | b"==" | b"!=")) {
            let text = std::str::from_utf8(&b[i..i + 2]).unwrap_or("").to_owned();
            out.push(Tok { text, line });
            i += 2;
            continue;
        }
        // Identifiers
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let text = std::str::from_utf8(&b[start..i]).unwrap_or("").to_owned();
            out.push(Tok { text, line });
            continue;
        }
        // Single punctuation / digit
        out.push(Tok {
            text: (b[i] as char).to_string(),
            line,
        });
        i += 1;
    }
    out
}

/// Remove `#[cfg(test)]` items (modules, functions, impls) by brace depth.
fn strip_cfg_test(tokens: &[Tok]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let is_cfg_test = tokens[i].text == "#"
            && tokens.get(i + 1).is_some_and(|t| t.text == "[")
            && tokens.get(i + 2).is_some_and(|t| t.text == "cfg")
            && tokens.get(i + 3).is_some_and(|t| t.text == "(")
            && tokens.get(i + 4).is_some_and(|t| t.text == "test")
            && tokens.get(i + 5).is_some_and(|t| t.text == ")")
            && tokens.get(i + 6).is_some_and(|t| t.text == "]");
        if !is_cfg_test {
            out.push(tokens[i].clone());
            i += 1;
            continue;
        }
        i += 7;
        // Skip any following attributes on the same item
        while tokens.get(i).is_some_and(|t| t.text == "#")
            && tokens.get(i + 1).is_some_and(|t| t.text == "[")
        {
            let mut d = 0usize;
            while i < tokens.len() {
                if tokens[i].text == "[" {
                    d += 1;
                } else if tokens[i].text == "]" {
                    d = d.saturating_sub(1);
                    if d == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
        }
        // Skip until ';' at depth 0 (e.g. `mod foo;`) or matching '{' ... '}'
        let mut depth = 0usize;
        let mut saw_brace = false;
        while i < tokens.len() {
            match tokens[i].text.as_str() {
                "{" => {
                    depth += 1;
                    saw_brace = true;
                }
                "}" => {
                    depth = depth.saturating_sub(1);
                    if saw_brace && depth == 0 {
                        i += 1;
                        break;
                    }
                }
                ";" if !saw_brace && depth == 0 => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn push_unique(list: &mut Vec<String>, name: &str) -> bool {
    if name == "_" || !is_ident(name) || list.iter().any(|existing| existing == name) {
        return false;
    }
    list.push(name.to_owned());
    true
}

/// Collect aliases for `JsonNumber`, bare/aliased names for `JsonNumber::Signed`,
/// and a mask covering every token inside `use ...;` statements.
fn collect_aliases(tokens: &[Tok]) -> (Vec<String>, Vec<String>, Vec<bool>) {
    let mut num_names = vec!["JsonNumber".to_owned()];
    let mut signed_names: Vec<String> = Vec::new();
    let mut use_mask = vec![false; tokens.len()];
    let mut use_ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].text == "use" {
            let start = i;
            let mut end = i + 1;
            while end < tokens.len() && tokens[end].text != ";" {
                end += 1;
            }
            let mask_end = (end + 1).min(tokens.len());
            for flag in &mut use_mask[start..mask_end] {
                *flag = true;
            }
            use_ranges.push((start + 1, end));
            i = mask_end;
            continue;
        }
        i += 1;
    }

    let mut changed = true;
    while changed {
        changed = false;
        for &(start, end) in &use_ranges {
            let slice = &tokens[start..end];
            let mut j = 0;
            while j < slice.len() {
                if num_names.iter().any(|name| name == &slice[j].text) {
                    if slice.get(j + 1).is_some_and(|t| t.text == "as")
                        && let Some(alias) = slice.get(j + 2)
                    {
                        changed |= push_unique(&mut num_names, &alias.text);
                    } else if slice.get(j + 1).is_some_and(|t| t.text == "::")
                        && let Some(next) = slice.get(j + 2)
                    {
                        if next.text == "*" {
                            changed |= push_unique(&mut signed_names, "Signed");
                        } else if next.text == "Signed" {
                            if slice.get(j + 3).is_some_and(|t| t.text == "as")
                                && let Some(alias) = slice.get(j + 4)
                            {
                                changed |= push_unique(&mut signed_names, &alias.text);
                            } else {
                                changed |= push_unique(&mut signed_names, "Signed");
                            }
                        } else if next.text == "{" {
                            let mut k = j + 3;
                            let mut depth = 1usize;
                            while k < slice.len() && depth > 0 {
                                match slice[k].text.as_str() {
                                    "{" => depth += 1,
                                    "}" => depth -= 1,
                                    "*" if depth == 1 => {
                                        changed |= push_unique(&mut signed_names, "Signed");
                                    }
                                    "Signed" if depth == 1 => {
                                        if slice.get(k + 1).is_some_and(|t| t.text == "as")
                                            && let Some(alias) = slice.get(k + 2)
                                        {
                                            changed |= push_unique(&mut signed_names, &alias.text);
                                            k += 2;
                                        } else {
                                            changed |= push_unique(&mut signed_names, "Signed");
                                        }
                                    }
                                    _ => {}
                                }
                                k += 1;
                            }
                        }
                    }
                }
                j += 1;
            }
        }

        // Track `type Alias = Path::To::JsonNumber;` and chained `type M = N;`.
        let mut idx = 0;
        while idx < tokens.len() {
            if tokens[idx].text == "type"
                && let Some(alias) = tokens.get(idx + 1)
                && is_ident(&alias.text)
                && tokens.get(idx + 2).is_some_and(|t| t.text == "=")
            {
                let mut end = idx + 3;
                let mut aborted = false;
                while end < tokens.len() && tokens[end].text != ";" {
                    if matches!(tokens[end].text.as_str(), "{" | "}") {
                        aborted = true;
                        break;
                    }
                    end += 1;
                }
                if !aborted && end > idx + 3 && end < tokens.len() {
                    let rhs = &tokens[idx + 3..end];
                    let is_simple_path = rhs.len() % 2 == 1
                        && rhs.iter().enumerate().all(|(pos, tok)| {
                            if pos % 2 == 0 {
                                is_ident(&tok.text)
                            } else {
                                tok.text == "::"
                            }
                        });
                    if is_simple_path
                        && let Some(last) = rhs.last()
                        && num_names.iter().any(|name| name == &last.text)
                    {
                        changed |= push_unique(&mut num_names, &alias.text);
                    }
                }
                idx = end + 1;
                continue;
            }
            idx += 1;
        }
    }
    (num_names, signed_names, use_mask)
}

/// Compute a boolean mask marking every token index that sits in a Rust pattern:
/// - `let <pat> = ...` (including `if let`, `while let`, `let ... else`)
/// - `match <expr> { <pat> [if <guard>] => <expr> [, | }] ... }`
/// - `matches!(<expr>, <pat> [if <guard>])`
fn pattern_mask(tokens: &[Tok]) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Frame {
        Block,
        MatchExpectArm,
        MatchArmPat,
        MatchArmGuard,
        MatchArmExpr,
        Paren,
        MatchesExpr,
        MatchesPat,
        MatchesGuard,
        LetPat,
        Bracket,
    }

    let mut mask = vec![false; tokens.len()];
    let mut stack: Vec<Frame> = Vec::new();
    let mut pending_match = false;
    let mut match_paren = 0usize;
    let mut i = 0;

    let in_pattern = |stack: &[Frame]| -> bool {
        for frame in stack.iter().rev() {
            match frame {
                Frame::MatchArmPat | Frame::MatchesPat | Frame::LetPat => return true,
                Frame::Paren | Frame::Bracket => continue,
                _ => return false,
            }
        }
        false
    };

    while i < tokens.len() {
        let t = tokens[i].text.as_str();
        let cur_pat = in_pattern(&stack);
        if cur_pat {
            mask[i] = true;
        }

        if t == "matches"
            && tokens.get(i + 1).is_some_and(|x| x.text == "!")
            && tokens.get(i + 2).is_some_and(|x| x.text == "(")
        {
            stack.push(Frame::MatchesExpr);
            i += 3;
            continue;
        }

        match t {
            "match" => {
                pending_match = true;
                match_paren = stack.len();
            }
            "let" if !cur_pat => {
                stack.push(Frame::LetPat);
            }
            "{" => {
                if pending_match && stack.len() == match_paren {
                    pending_match = false;
                    stack.push(Frame::MatchExpectArm);
                } else {
                    if matches!(stack.last(), Some(Frame::LetPat)) {
                        stack.pop();
                    }
                    stack.push(Frame::Block);
                }
            }
            "}" => {
                while let Some(top) = stack.pop() {
                    if matches!(
                        top,
                        Frame::Block
                            | Frame::MatchExpectArm
                            | Frame::MatchArmPat
                            | Frame::MatchArmGuard
                            | Frame::MatchArmExpr
                    ) {
                        break;
                    }
                }
                if matches!(stack.last(), Some(Frame::MatchArmExpr)) {
                    let next_is_cont = tokens
                        .get(i + 1)
                        .is_some_and(|n| matches!(n.text.as_str(), "." | "," | ";"));
                    if !next_is_cont && let Some(last) = stack.last_mut() {
                        *last = Frame::MatchExpectArm;
                    }
                }
            }
            "(" => {
                if matches!(stack.last(), Some(Frame::MatchExpectArm))
                    && let Some(last) = stack.last_mut()
                {
                    *last = Frame::MatchArmPat;
                }
                stack.push(Frame::Paren);
            }
            ")" => {
                stack.pop();
            }
            "[" => {
                if matches!(stack.last(), Some(Frame::MatchExpectArm))
                    && let Some(last) = stack.last_mut()
                {
                    *last = Frame::MatchArmPat;
                }
                stack.push(Frame::Bracket);
            }
            "]" => {
                stack.pop();
            }
            "=" => {
                if matches!(stack.last(), Some(Frame::LetPat)) {
                    stack.pop();
                }
            }
            ";" => {
                while matches!(stack.last(), Some(Frame::LetPat)) {
                    stack.pop();
                }
                if pending_match && stack.len() == match_paren {
                    pending_match = false;
                }
            }
            "=>" => {
                if let Some(
                    f @ (Frame::MatchArmPat | Frame::MatchArmGuard | Frame::MatchExpectArm),
                ) = stack.last_mut()
                {
                    *f = Frame::MatchArmExpr;
                    mask[i] = false;
                }
            }
            "," => match stack.last_mut() {
                Some(f @ Frame::MatchArmExpr) => *f = Frame::MatchExpectArm,
                Some(f @ Frame::MatchesExpr) => *f = Frame::MatchesPat,
                _ => {}
            },
            "if" => match stack.last_mut() {
                Some(f @ Frame::MatchArmPat) => {
                    *f = Frame::MatchArmGuard;
                    mask[i] = false;
                }
                Some(f @ Frame::MatchesPat) => {
                    *f = Frame::MatchesGuard;
                    mask[i] = false;
                }
                _ => {}
            },
            _ => {
                if matches!(stack.last(), Some(Frame::MatchExpectArm)) {
                    if let Some(last) = stack.last_mut() {
                        *last = Frame::MatchArmPat;
                    }
                    mask[i] = true;
                }
            }
        }
        i += 1;
    }
    mask
}

/// Returns line numbers of forbidden direct `JsonNumber::Signed` constructions.
pub fn violations(text: &str) -> Vec<usize> {
    let raw = tokenize(text);
    let tokens = strip_cfg_test(&raw);
    let (num_names, signed_names, use_mask) = collect_aliases(&tokens);
    let pat_mask = pattern_mask(&tokens);
    let mut lines = Vec::new();
    for i in 0..tokens.len() {
        if use_mask[i] {
            continue;
        }
        let is_qualified_signed = num_names.iter().any(|name| tokens[i].text == *name)
            && tokens.get(i + 1).is_some_and(|t| t.text == "::")
            && tokens.get(i + 2).is_some_and(|t| t.text == "Signed");
        let prev = i.checked_sub(1).map(|idx| tokens[idx].text.as_str());
        let next = tokens.get(i + 1).map(|tok| tok.text.as_str());
        let prev_is_decl_or_path = matches!(
            prev,
            Some(
                "::" | "."
                    | "fn"
                    | "struct"
                    | "enum"
                    | "type"
                    | "trait"
                    | "mod"
                    | "const"
                    | "static"
                    | "as"
            )
        );
        let is_bare_signed = !signed_names.is_empty()
            && signed_names.iter().any(|name| tokens[i].text == *name)
            && !prev_is_decl_or_path
            && (next == Some("(")
                || (matches!(prev, Some("(" | "," | "=" | "=>" | "return"))
                    && !matches!(next, Some("::" | ":"))));
        if !is_qualified_signed && !is_bare_signed {
            continue;
        }
        let target_idx = if is_qualified_signed { i + 2 } else { i };
        if pat_mask[target_idx] {
            continue;
        }
        lines.push(tokens[i].line);
    }
    lines
}

fn is_test_path(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.contains("_tests/")
        || rel.ends_with("_tests.rs")
        || rel.ends_with("/tests.rs")
}

pub fn check(root: &Path, scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let crates = root.join("crates");
    let mut code = 0;
    for entry in &scan.entries {
        let path = &entry.path;
        if !path.starts_with(&crates) || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if rel == OWNER || !rel.contains("/src/") || is_test_path(&rel) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in violations(&text) {
            let _ = writeln!(
                out,
                "FAIL check-src {rel}:{line} direct JsonNumber::Signed construction is forbidden outside {OWNER}; use JsonNumber::from_i64 or JsonNumber::parse_json_token"
            );
            code = 1;
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::violations;

    #[test]
    fn rejects_direct_signed_constructions() {
        let direct = "fn f(n: i64) -> JsonNumber { JsonNumber::Signed(n) }\n";
        assert_eq!(violations(direct), [1]);
        let neg = "fn f() -> JsonNumber { JsonNumber::Signed(-1) }\n";
        assert_eq!(violations(neg), [1]);
        let mapped = "fn f(x: Option<i64>) { let _ = x.map(JsonNumber::Signed); }\n";
        assert_eq!(violations(mapped), [1]);
        let aliased = "use wefton_foundation::core_error::JsonNumber as N;\nfn f() { let _ = N::Signed(1); }\n";
        assert_eq!(violations(aliased), [2]);
        let bare = "use wefton_foundation::core_error::JsonNumber::Signed;\nfn f() { let _ = Signed(1); }\n";
        assert_eq!(violations(bare), [2]);
        let arm_rhs = "fn f(a: bool) -> JsonNumber {\n    match a {\n        true => JsonNumber::Signed(1),\n        false => JsonNumber::Signed(2),\n    }\n}\n";
        assert_eq!(violations(arm_rhs), [3, 4]);
        let variant_alias = "use wefton_foundation::core_error::JsonNumber::Signed as S;\nfn f() { let _ = S(1); }\n";
        assert_eq!(violations(variant_alias), [2]);
        let variant_alias_braced = "use wefton_foundation::core_error::JsonNumber::{Signed as S, Unsigned};\nfn f() { let _ = S(1); }\n";
        assert_eq!(violations(variant_alias_braced), [2]);
        let variant_alias_nested = "use wefton_foundation::core_error::{JsonNumber::Signed as S};\nfn f() { let _ = S(1); }\n";
        assert_eq!(violations(variant_alias_nested), [2]);
        let variant_alias_map = "use wefton_foundation::core_error::JsonNumber::Signed as S;\nfn f(x: Option<i64>) { let _ = x.map(S); }\n";
        assert_eq!(violations(variant_alias_map), [2]);
        let type_alias = "type N = JsonNumber;\nfn f() { let _ = N::Signed(1); }\n";
        assert_eq!(violations(type_alias), [2]);
        let type_alias_chain = "type N = wefton_foundation::core_error::JsonNumber;\ntype M = N;\nfn f() { let _ = M::Signed(1); }\n";
        assert_eq!(violations(type_alias_chain), [3]);
    }

    #[test]
    fn allows_aliased_patterns_and_compound_type_aliases() {
        let allowed = r#"
use wefton_foundation::core_error::JsonNumber::Signed as S;
type N = JsonNumber;
type Pair = (JsonNumber, JsonNumber);
fn f(v: JsonNumber) -> Option<i64> {
    if let S(n) = v {
        return Some(n);
    }
    match v {
        N::Signed(n) => Some(n),
        _ => None,
    }
}
fn g(p: Pair) -> Option<i64> {
    let _ = p;
    None
}
"#;
        assert_eq!(violations(allowed), Vec::<usize>::new());
    }

    #[test]
    fn allows_patterns_helpers_comments_strings_and_cfg_test() {
        let allowed = r#"
use wefton_foundation::core_error::{JsonNumber, JsonValue};
fn f(v: &JsonValue) -> Option<i64> {
    let _ = JsonNumber::from_i64(5);
    let _ = JsonNumber::Unsigned(5);
    // JsonNumber::Signed(1)
    let _ = "JsonNumber::Signed(2)";
    if let JsonValue::Number(JsonNumber::Signed(n)) = v {
        return Some(*n);
    }
    if matches!(v, JsonValue::Number(JsonNumber::Signed(n)) if *n < 0) {
        return None;
    }
    let JsonValue::Number(JsonNumber::Signed(x)) = v else {
        return None;
    };
    let _ = match v {
        JsonValue::Number(JsonNumber::Signed(a) | JsonNumber::Signed(a)) if *a < 0 => Some(*a),
        _ => Some(*x),
    };
    match (v, v) {
        (JsonValue::Number(JsonNumber::Signed(a)), _) => Some(*a),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    fn helper() -> JsonNumber { JsonNumber::Signed(7) }
}
"#;
        assert_eq!(violations(allowed), Vec::<usize>::new());
    }
}
