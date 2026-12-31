use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn run(args: &[String]) -> i32 {
    let root = match parse_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let scan = crate::scan::collect_roots(std::slice::from_ref(&root));
    check_with_scan(&root, &scan, &mut io::stdout())
}

pub fn run_with_scan(args: &[String], scan: &crate::scan::Scan) -> i32 {
    let root = match parse_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    check_with_scan(&root, scan, &mut io::stdout())
}

fn parse_root(args: &[String]) -> Result<PathBuf, i32> {
    let mut root = workspace();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => root = value.into(),
                _ => {
                    eprintln!("Usage: check-acceptance [--root DIR]");
                    return Err(2);
                }
            }
        } else {
            eprintln!("Usage: check-acceptance [--root DIR]");
            return Err(2);
        }
    }
    Ok(root)
}

struct Token {
    text: String,
    line: usize,
    raw: bool,
}

fn tokens(s: &str) -> Vec<Token> {
    let b = s.as_bytes();
    let (mut i, mut line) = (0, 1);
    let mut out = Vec::new();
    while i < b.len() {
        let start = i;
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
            let mut depth = 1;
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
        let raw = if b[i] == b'r' {
            Some(i + 1)
        } else if matches!(b.get(i..i + 2), Some(b"br" | b"cr")) {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut p) = raw {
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
            let mut p = q + 1;
            if ch == b'\'' {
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
                    p += s[p..].chars().next().map_or(0, char::len_utf8);
                }
                if b.get(p) == Some(&b'\'') {
                    i = p + 1;
                    continue;
                }
            } else {
                i = q + 1;
                while i < b.len() {
                    if b[i] == b'\\' {
                        i += 1;
                        if i < b.len() {
                            if b[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                    } else if b[i] == ch {
                        i += 1;
                        break;
                    } else {
                        if b[i] == b'\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                }
                continue;
            }
        }
        let token_line = line;
        let first = s[i..].chars().next().unwrap();
        let raw_ident = b.get(i..i + 2) == Some(b"r#")
            && s[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_');
        if first.is_alphabetic() || first == '_' || raw_ident {
            if raw_ident {
                i += 2;
            }
            while i < b.len() {
                let c = s[i..].chars().next().unwrap();
                if !c.is_alphanumeric() && c != '_' {
                    break;
                }
                i += c.len_utf8();
            }
        } else if b.get(i..i + 2) == Some(b"::") {
            i += 2;
        } else {
            i += s[i..].chars().next().unwrap().len_utf8();
        }
        out.push(Token {
            text: s[start + if raw_ident { 2 } else { 0 }..i].to_owned(),
            line: token_line,
            raw: raw_ident,
        });
    }
    out
}

fn is_ident(t: &Token) -> bool {
    t.raw
        || t.text
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
}

fn is_banned(name: &str) -> bool {
    name.starts_with("Fake")
        || name.starts_with("Mock")
        || name.starts_with("Stub")
        || name.starts_with("InMemory")
        || name.starts_with("in_memory")
        || (name.starts_with("Mem") && name.ends_with("Store"))
        || name == "NullStore"
        || name == "FixedClock"
        || name == "AllowAll"
}

fn harness_rooted(t: &[Token], index: usize) -> bool {
    let mut root = index;
    while root >= 2 && t[root - 1].text == "::" && is_ident(&t[root - 2]) {
        root -= 2;
    }
    t[root].text == "harness"
}

struct Finding {
    line: usize,
    token: String,
}

fn attr_close(t: &[Token], open: usize) -> Option<usize> {
    t[open..]
        .iter()
        .position(|x| x.text == "]")
        .map(|p| p + open)
}

fn scan(t: &[Token]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let end = if t[i].text == "#" && t.get(i + 1).is_some_and(|x| x.text == "[") {
            attr_close(t, i + 2)
        } else {
            None
        };
        let Some(end) = end else {
            i += 1;
            continue;
        };
        if let Some(at) = (i + 2..end)
            .find(|&j| t[j].text == "path" && t.get(j + 1).is_some_and(|x| x.text == "="))
        {
            let mut m = end + 1;
            loop {
                let more = t.get(m).is_some_and(|x| x.text == "#")
                    && t.get(m + 1).is_some_and(|x| x.text == "[");
                if !more {
                    break;
                }
                let Some(next) = attr_close(t, m + 2) else {
                    break;
                };
                m = next + 1;
            }
            while m < t.len()
                && matches!(
                    t[m].text.as_str(),
                    "pub" | "(" | ")" | "crate" | "self" | "super" | "in" | "::" | "," | "unsafe"
                )
            {
                m += 1;
            }
            if t.get(m).is_some_and(|x| x.text == "mod" && !x.raw) {
                out.push(Finding {
                    line: t[at].line,
                    token: "path".to_string(),
                });
            }
        }
        i = end + 1;
    }
    for (i, token) in t.iter().enumerate() {
        if token.text == "mod"
            && !token.raw
            && t.get(i + 1).is_some_and(|x| x.text == "common")
            && !harness_rooted(t, i + 1)
        {
            out.push(Finding {
                line: t[i + 1].line,
                token: "common".to_string(),
            });
        }
        if token.text == "use" && !token.raw {
            let mut j = i + 1;
            if t.get(j).is_some_and(|x| x.text == "::") {
                j += 1;
            }
            if t.get(j).is_some_and(|x| x.text == "common")
                && t.get(j + 1).is_some_and(|x| x.text == "::")
                && !harness_rooted(t, j)
            {
                out.push(Finding {
                    line: t[j].line,
                    token: "common".to_string(),
                });
            }
        }
        if is_ident(token) && is_banned(&token.text) && !harness_rooted(t, i) {
            out.push(Finding {
                line: token.line,
                token: token.text.clone(),
            });
        }
    }
    out.sort_by(|a, b| a.line.cmp(&b.line).then(a.token.cmp(&b.token)));
    out
}

fn show(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn marker_line(text: &str) -> Option<usize> {
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if line.trim_start().starts_with("//! ACCEPTANCE:") {
            return Some(index + 1);
        }
        return None;
    }
    None
}

fn under_tests(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut parts = rel.components();
    if matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(a), Some(_), Some(b))
            if a.as_os_str() == "crates" && b.as_os_str() == "tests"
    ) {
        return true;
    }
    let mut parts = rel.components();
    matches!(
        (parts.next(), parts.next()),
        (Some(a), Some(b)) if a.as_os_str() == "xtask" && b.as_os_str() == "tests"
    )
}

fn display(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

/// The old standalone walk never descended into `.git` or `target`
/// directories. The shared walk covers the full tree, so those paths are
/// filtered back out here to keep this check's coverage identical.
fn under_skipped_dir(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    rel.components()
        .any(|c| c.as_os_str() == ".git" || c.as_os_str() == "target")
}

pub fn check_with_scan(root: &Path, shared: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let mut files: Vec<&Path> = shared
        .entries
        .iter()
        .filter(|entry| entry.kind == crate::scan::Kind::File)
        .map(|entry| entry.path.as_path())
        .filter(|path| !under_skipped_dir(root, path))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("rs"))
        })
        .collect();
    files.sort();
    let mut tagged = 0;
    let mut findings = 0;
    for error in &shared.errors {
        if under_skipped_dir(root, &error.path) {
            continue;
        }
        let _ = writeln!(
            out,
            "FAIL check-acceptance {}: {}",
            show(&error.path),
            error.message
        );
        findings += 1;
    }
    for path in files {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(
                    out,
                    "FAIL check-acceptance {}:1: IO {e}",
                    display(root, path)
                );
                findings += 1;
                continue;
            }
        };
        let Some(marked) = marker_line(&text) else {
            continue;
        };
        tagged += 1;
        let name = display(root, path);
        if !under_tests(root, path) {
            let _ = writeln!(
                out,
                "FAIL check-acceptance {name}:{marked}: ACCEPTANCE tagged file outside crates/*/tests/"
            );
            findings += 1;
            continue;
        }
        for hit in scan(&tokens(&text)) {
            let _ = writeln!(
                out,
                "FAIL check-acceptance {name}:{}: {}",
                hit.line, hit.token
            );
            findings += 1;
        }
    }
    let _ = writeln!(
        out,
        "check-acceptance: {tagged} tagged files, {findings} findings"
    );
    i32::from(findings != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_and_git_dirs_stay_skipped_through_entries() {
        let dir = wefton_testkit::TempDir::new("wefton-accept-skip");
        for skipped in ["target", ".git"] {
            let evil = dir.join(skipped);
            std::fs::create_dir_all(&evil).unwrap();
            std::fs::write(evil.join("evil.rs"), "//! ACCEPTANCE: DEMO\nfn f() {}\n").unwrap();
        }
        let root = dir.to_string_lossy().into_owned();
        assert_eq!(run(&["--root".to_string(), root.clone()]), 0);
        let scan = crate::scan::collect_roots(&[dir.to_path_buf()]);
        assert_eq!(run_with_scan(&["--root".to_string(), root], &scan), 0);
    }

    fn lines(text: &str) -> Vec<(usize, String)> {
        scan(&tokens(text))
            .iter()
            .map(|f| (f.line, f.token.clone()))
            .collect()
    }

    #[test]
    fn harness_paths_are_allowed() {
        let text = "//! ACCEPTANCE: DEMO\nmod harness;\nfn t() { let _ = harness::Prod::new(); }\n";
        assert!(lines(text).is_empty());
        let text = "use harness::ext::StubGit;\nfn t() { let _ = harness::StubGit::new(); }\n";
        assert!(lines(text).is_empty());
    }

    #[test]
    fn banned_identifiers_are_found() {
        for name in [
            "FakeStore",
            "MockClock",
            "StubGit",
            "InMemoryStore",
            "MemStore",
            "NullStore",
            "FixedClock",
            "AllowAll",
        ] {
            let text = format!("//! ACCEPTANCE: DEMO\nstruct {name};\n");
            assert_eq!(lines(&text), vec![(2, name.to_string())], "{name}");
        }
    }

    #[test]
    fn comments_and_literals_do_not_count() {
        let text = "//! ACCEPTANCE: DEMO\n// FakeStore\nconst S: &str = \"MockClock\";\n/* StubGit */\nlet _ = 'x';\n";
        assert!(lines(text).is_empty());
    }

    #[test]
    fn other_identifiers_on_a_harness_line_still_count() {
        let text = "fn t() { let _ = harness::StubGit::new(FakeStore); }\n";
        assert_eq!(lines(text), vec![(1, "FakeStore".to_string())]);
    }

    #[test]
    fn common_module_uses_are_found() {
        assert_eq!(
            lines("//! ACCEPTANCE: DEMO\nmod common;\n"),
            vec![(2, "common".to_string())]
        );
        assert_eq!(
            lines("//! ACCEPTANCE: DEMO\nuse common::fakes;\n"),
            vec![(2, "common".to_string())]
        );
        assert_eq!(
            lines("//! ACCEPTANCE: DEMO\nuse harness::common::fakes;\n"),
            vec![]
        );
    }

    #[test]
    fn path_attribute_on_mod_is_found() {
        assert_eq!(
            lines("//! ACCEPTANCE: DEMO\n#[path = \"common.rs\"]\nmod common;\n"),
            vec![(2, "path".to_string()), (3, "common".to_string())]
        );
        assert!(lines("#[allow(dead_code)]\nfn f() {}\n").is_empty());
    }

    #[test]
    fn only_the_first_non_empty_line_tags() {
        assert_eq!(marker_line("\n\n//! ACCEPTANCE: DEMO\n"), Some(3));
        assert_eq!(marker_line("// plain\n//! ACCEPTANCE: DEMO\n"), None);
        assert_eq!(marker_line(""), None);
    }
}
