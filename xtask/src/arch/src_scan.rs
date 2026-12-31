use std::io::Write;
use std::path::{Path, PathBuf};

pub struct ScanCrate {
    pub name: String,
    pub dir: PathBuf,
    pub layer: String,
}

const ALL: &[&str] = &[
    "foundation",
    "contracts",
    "ports",
    "domain",
    "orchestration",
];
const HIGH: &[&str] = &["contracts", "ports", "domain", "orchestration"];
const FOUNDATION: &[&str] = &["foundation"];
const RULES: &[(&[&str], &str, &str, &str)] = &[
    (
        ALL,
        "S1",
        "unsafe or include macro",
        "unsafe or include macro not allowed",
    ),
    (
        HIGH,
        "S2",
        "restricted standard paths and clocks",
        "restricted standard path or clock not allowed",
    ),
    (
        FOUNDATION,
        "S3",
        "process and net",
        "process or net not allowed",
    ),
    (ALL, "S4", "build script", "build script not allowed"),
    (
        ALL,
        "S5",
        "session admission mint",
        "session admission mint not allowed",
    ),
];

#[derive(Debug)]
struct Token {
    text: String,
    line: usize,
    raw: bool,
    start: usize,
    end: usize,
}
#[derive(Debug)]
struct Hit {
    line: usize,
    rule: &'static str,
    message: &'static str,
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
            start,
            end: i,
        });
    }
    out
}

fn rule(layer: &str, id: &str) -> Option<&'static str> {
    RULES
        .iter()
        .find(|(layers, name, _, _)| *name == id && layers.contains(&layer))
        .map(|r| r.3)
}
fn add(hits: &mut Vec<Hit>, layer: &str, id: &'static str, line: usize) {
    if let Some(message) = rule(layer, id) {
        hits.push(Hit {
            line,
            rule: id,
            message,
        });
    }
}
fn banned(s: &str) -> bool {
    matches!(s, "fs" | "process" | "net" | "os" | "env")
}
fn path_hit(hits: &mut Vec<Hit>, layer: &str, segment: &Token) {
    if banned(&segment.text) {
        add(hits, layer, "S2", segment.line);
    }
    if matches!(segment.text.as_str(), "process" | "net") {
        add(hits, layer, "S3", segment.line);
    }
}
fn group(t: &[Token], mut i: usize, root: bool, layer: &str, hits: &mut Vec<Hit>) -> usize {
    while i < t.len() && t[i].text != "}" && t[i].text != ";" {
        if t[i].text == "{" {
            i = group(t, i + 1, root, layer, hits);
            continue;
        }
        if root && banned(&t[i].text) {
            path_hit(hits, layer, &t[i]);
        }
        while i < t.len() && !matches!(t[i].text.as_str(), "," | "}" | ";" | "{") {
            i += 1;
        }
        if i < t.len() && t[i].text == "{" {
            i = group(t, i + 1, false, layer, hits);
        }
        if i < t.len() && t[i].text == "," {
            i += 1;
        }
    }
    if i < t.len() && t[i].text == "}" {
        i + 1
    } else {
        i
    }
}
const CLOCK_HEADER: &str = "pub trait ClockPort: Send + Sync {";
const CLOCK_DEFAULT: &str = "fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {\nlet origin = std::time::Instant::now();\nBox::new(move || origin.elapsed())\n}";

fn clock_default_position(text: &str, t: &[Token], pattern: &[Token]) -> Option<usize> {
    let offset = pattern.iter().position(|token| token.text == "Instant")?;
    let mut stack = Vec::new();
    for (i, token) in t.iter().enumerate() {
        let header = i.checked_sub(1).and_then(|pub_index| {
            let public = t.get(pub_index)?;
            let open = t.get(i + 6)?;
            (public.text == "pub"
                && !public.raw
                && open.text == "{"
                && text.get(public.start..open.end) == Some(CLOCK_HEADER))
            .then_some(i + 6)
        });
        if stack.is_empty()
            && token.text == "trait"
            && !token.raw
            && let Some(open) = header
        {
            let mut body = Vec::new();
            let mut candidate = None;
            for (j, part) in t.iter().enumerate().skip(open) {
                if body.len() == 1
                    && body[0] == "{"
                    && candidate.is_none()
                    && t.get(j..j + pattern.len()).is_some_and(|window| {
                        window
                            .iter()
                            .zip(pattern)
                            .all(|(a, b)| a.text == b.text && a.raw == b.raw)
                            && window.last().is_some_and(|last| {
                                text.get(part.start..last.end).is_some_and(|raw| {
                                    raw.lines()
                                        .map(|line| line.trim_start_matches([' ', '\t']))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                        == CLOCK_DEFAULT
                                })
                            })
                    })
                {
                    candidate = Some(j + offset);
                }
                match part.text.as_str() {
                    "{" | "(" | "[" => body.push(part.text.as_str()),
                    "}" | ")" | "]" => {
                        let expected = match part.text.as_str() {
                            "}" => "{",
                            ")" => "(",
                            _ => "[",
                        };
                        if body.pop() != Some(expected) {
                            break;
                        }
                        if body.is_empty() {
                            if let Some(found) = candidate {
                                return Some(found);
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        match token.text.as_str() {
            "{" | "(" | "[" => stack.push(token.text.as_str()),
            "}" | ")" | "]" => {
                let expected = match token.text.as_str() {
                    "}" => "{",
                    ")" => "(",
                    _ => "[",
                };
                if stack.pop() != Some(expected) {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn scan_text(text: &str, layer: &str, crate_name: &str, path: &Path) -> Vec<Hit> {
    let t = tokens(text);
    let mut hits = Vec::new();
    let allowed = if layer == "ports"
        && crate_name == "wefton-execution-ports"
        && path == Path::new("src/clock.rs")
    {
        clock_default_position(text, &t, &tokens(CLOCK_DEFAULT))
    } else {
        None
    };

    let acquisition_s2_exception = crate_name == "wefton-artifacts"
        && [
            "src/native_release/acquire.rs",
            "src/native_release/acquire/archive.rs",
            "src/native_release/acquire/tests.rs",
            "src/native_release/acquire_fetch.rs",
            "src/native_release/acquire_table.rs",
            "src/gateway_artifact.rs",
            "src/gateway_artifact_tests.rs",
            "src/http_transfer/transfer.rs",
            "src/http_transfer/transfer_io.rs",
            "src/http_transfer/transfer_policy.rs",
        ]
        .iter()
        .any(|candidate| path == Path::new(candidate));
    for i in 0..t.len() {
        let at = |n: usize| t.get(i + n).map(|x| x.text.as_str());
        if at(0) == Some("__mint_from_session_grant")
            && !matches!(
                (crate_name, path.to_str()),
                ("wefton-feature-ports", Some("src/usage.rs"))
                    | (
                        "wefton-sessions",
                        Some("src/session_command/turn_invocation.rs")
                    )
                    | (
                        "wefton-sessions",
                        Some("src/session_command/turn_context/bootstrap.rs")
                    )
            )
        {
            add(&mut hits, layer, "S5", t[i].line);
        }
        if (at(0) == Some("unsafe") && !t[i].raw)
            || (at(0) == Some("include") && at(1) == Some("!") && at(2) == Some("("))
        {
            add(&mut hits, layer, "S1", t[i].line);
        }
        if at(0) == Some("std") && at(1) == Some("::") {
            if at(2) == Some("{") {
                group(&t, i + 3, true, layer, &mut hits);
            } else if let Some(segment) = t.get(i + 2) {
                path_hit(&mut hits, layer, segment);
            }
        }
        if matches!(at(0), Some("SystemTime" | "Instant"))
            && at(1) == Some("::")
            && at(2) == Some("now")
            && allowed != Some(i)
        {
            add(&mut hits, layer, "S2", t[i].line);
        }
    }
    if acquisition_s2_exception {
        hits.retain(|hit| hit.rule != "S2");
    }
    hits
}

fn report(
    out: &mut dyn Write,
    krate: &ScanCrate,
    path: &Path,
    line: usize,
    id: &str,
    message: &str,
) {
    let relative = path.strip_prefix(&krate.dir).unwrap_or(path);
    let path = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let _ = writeln!(
        out,
        "FAIL check-src {} {}:{} {} {}",
        krate.name, path, line, id, message
    );
}
fn key_part(s: &str) -> &str {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

pub fn run_with(crates: &[ScanCrate], out: &mut dyn Write) -> i32 {
    let roots: Vec<PathBuf> = crates
        .iter()
        .filter(|c| ALL.contains(&c.layer.as_str()))
        .map(|c| c.dir.join("src"))
        .collect();
    let scan = crate::scan::collect_roots(&roots);
    run_with_scan(crates, &scan, out)
}

pub fn run_with_scan(crates: &[ScanCrate], scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let (mut files, mut failures) = (0, 0);
    for krate in crates.iter().filter(|c| ALL.contains(&c.layer.as_str())) {
        let build = krate.dir.join("build.rs");
        if build.is_file() {
            report(
                out,
                krate,
                &build,
                1,
                "S4",
                &format!("build script not allowed in {}", krate.layer),
            );
            failures += 1;
        }
        let manifest = krate.dir.join("Cargo.toml");
        match std::fs::read_to_string(&manifest) {
            Ok(text) => {
                let mut package = false;
                let mut top_level = true;
                for (line, text) in text.lines().enumerate() {
                    let s = text.split('#').next().unwrap_or("").trim();
                    if s.starts_with('[') {
                        package = s
                            .strip_prefix('[')
                            .and_then(|v| v.strip_suffix(']'))
                            .is_some_and(|v| key_part(v) == "package");
                        top_level = false;
                    } else if s.split_once('=').is_some_and(|(key, _)| {
                        let parts: Vec<_> = key.split('.').map(key_part).collect();
                        (package && parts == ["build"])
                            || (top_level && parts == ["package", "build"])
                    }) {
                        report(
                            out,
                            krate,
                            &manifest,
                            line + 1,
                            "S4",
                            &format!("build script not allowed in {}", krate.layer),
                        );
                        failures += 1;
                    }
                }
            }
            Err(e) => {
                report(out, krate, &manifest, 1, "IO", &e.to_string());
                failures += 1;
            }
        }
        let src = krate.dir.join("src");
        if std::fs::symlink_metadata(&src).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            report(out, krate, &src, 1, "IO", "source directory is a symlink");
            failures += 1;
            continue;
        }
        // A workspace-wide scan holds no entry or error for a missing `src`
        // directory, while the old per-crate walk failed it; validate the
        // root explicitly. When the scan already recorded this root's
        // failure (per-`src` roots), the replay below reports it.
        if let Err(error) = std::fs::read_dir(&src)
            && !scan.errors.iter().any(|entry| entry.path == src)
        {
            report(out, krate, &src, 1, "IO", &error.to_string());
            failures += 1;
        }
        for entry in scan
            .entries
            .iter()
            .filter(|entry| entry.path.starts_with(&src))
        {
            if entry.kind == crate::scan::Kind::Symlink {
                report(out, krate, &entry.path, 1, "IO", "symlink not scanned");
                failures += 1;
            } else if entry.kind == crate::scan::Kind::File
                && entry.path.extension().is_some_and(|e| e == "rs")
            {
                match std::fs::read_to_string(&entry.path) {
                    Ok(text) => {
                        files += 1;
                        for hit in scan_text(
                            &text,
                            &krate.layer,
                            &krate.name,
                            entry.path.strip_prefix(&krate.dir).unwrap_or(&entry.path),
                        ) {
                            report(out, krate, &entry.path, hit.line, hit.rule, hit.message);
                            failures += 1;
                        }
                    }
                    Err(error) => {
                        report(out, krate, &entry.path, 1, "IO", &error.to_string());
                        failures += 1;
                    }
                }
            }
        }
        for error in scan
            .errors
            .iter()
            .filter(|error| error.path.starts_with(&src))
        {
            report(out, krate, &error.path, 1, "IO", &error.message);
            failures += 1;
        }
    }

    failures += super::win_harness_gate::scan_crates(crates, out);
    if failures == 0 {
        let _ = writeln!(out, "check-src: PASS {files} files");
        0
    } else {
        let _ = writeln!(out, "check-src: FAIL {failures} problems");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hits(text: &str, layer: &str) -> Vec<Hit> {
        scan_text(text, layer, "sample", Path::new("src/lib.rs"))
    }
    #[test]
    fn admission_mint_is_restricted_to_owner_sites() {
        let source = "fn f() { __mint_from_session_grant(); }";
        for (name, path) in [
            ("wefton-feature-ports", "src/usage.rs"),
            ("wefton-sessions", "src/session_command/turn_invocation.rs"),
            (
                "wefton-sessions",
                "src/session_command/turn_context/bootstrap.rs",
            ),
        ] {
            assert!(scan_text(source, "domain", name, Path::new(path)).is_empty());
            assert_eq!(
                scan_text(source, "domain", name, Path::new("src/stray.rs"))[0].rule,
                "S5"
            );
        }
        assert_eq!(
            scan_text(source, "domain", "other", Path::new("src/lib.rs"))[0].rule,
            "S5"
        );
    }
    #[test]
    fn acquisition_exception_is_s2_only_and_exact_path() {
        let text = "std::fs::read(); unsafe {}";
        for path in [
            "src/native_release/acquire.rs",
            "src/native_release/acquire/archive.rs",
            "src/native_release/acquire/tests.rs",
            "src/gateway_artifact.rs",
            "src/gateway_artifact_tests.rs",
        ] {
            let hits = scan_text(text, "domain", "wefton-artifacts", Path::new(path));
            assert_eq!(hits.iter().map(|h| h.rule).collect::<Vec<_>>(), vec!["S1"]);
            assert!(
                scan_text(text, "domain", "another-crate", Path::new(path))
                    .iter()
                    .any(|hit| hit.rule == "S2")
            );
        }
        let sibling = scan_text(
            text,
            "domain",
            "wefton-artifacts",
            Path::new("src/native_release/acquire/sibling.rs"),
        );
        assert!(sibling.iter().any(|hit| hit.rule == "S2"));
    }
    macro_rules! check {
        ($name:ident, $layer:expr, $text:expr, $count:expr) => {
            #[test]
            fn $name() {
                assert_eq!(hits($text, $layer).len(), $count);
            }
        };
    }
    check!(src_std_fs_in_domain_fails, "domain", "std::fs::read();", 1);
    check!(src_grouped_import_fails, "domain", "use std::{io, fs};", 1);
    check!(
        src_nested_grouped_import_fails,
        "domain",
        "use std::{io::Read, net::TcpStream};",
        1
    );
    #[test]
    fn src_multiline_grouped_import_reports_segment_line() {
        let h = hits("use std::{\nio,\nfs};", "domain");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].line, 3);
    }
    check!(
        src_leading_colons_fail,
        "domain",
        "::std::net::TcpStream",
        1
    );
    check!(src_spaced_path_fails, "domain", "std :: fs :: read", 1);
    check!(src_comment_passes, "domain", "// std::fs", 0);
    check!(
        src_nested_block_comment_passes,
        "domain",
        "/* a /* std::fs */ b */",
        0
    );
    check!(
        src_doc_comment_passes,
        "domain",
        "/// std::fs\n/** std::net */",
        0
    );
    check!(src_string_literal_passes, "domain", "\"std::fs\"", 0);
    check!(
        src_escaped_quote_in_string_passes,
        "domain",
        "\"a\\\"std::fs\"",
        0
    );
    check!(
        src_raw_string_passes,
        "domain",
        "r#\"std::fs\"# r##\"a \"# std::fs\"##",
        0
    );
    check!(
        src_byte_string_passes,
        "domain",
        "b\"std::fs\" br#\"std::net\"#",
        0
    );
    check!(
        src_c_string_passes,
        "domain",
        "c\"std::fs\" cr#\"a \" std::fs\"#",
        0
    );
    #[test]
    fn src_raw_c_string_then_std_fs_fails() {
        let h = hits(
            "let p = cr\"C:\\\"; let q = cr#\"a \" b\"#;\nstd::fs::read(p);",
            "domain",
        );
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].rule, h[0].line), ("S2", 2));
    }
    check!(
        src_unicode_and_raw_identifiers_pass,
        "domain",
        "let r#unsafe = 1; ästd::fs; let éunsafe = 2;",
        0
    );
    #[test]
    fn src_raw_identifier_path_fails() {
        let h = hits(
            "r#std::fs::read(p);\nstd::r#net::TcpStream;\nr#include!(\"x\");",
            "domain",
        );
        assert_eq!(
            h.iter().map(|hit| (hit.rule, hit.line)).collect::<Vec<_>>(),
            [("S2", 1), ("S2", 2), ("S1", 3)]
        );
    }
    #[test]
    fn src_raw_group_and_clock_fails() {
        let h = hits(
            "::r#std::{r#fs};\nr#SystemTime::r#now();\nr#Instant::now();",
            "domain",
        );
        assert_eq!(
            h.iter().map(|hit| (hit.rule, hit.line)).collect::<Vec<_>>(),
            [("S2", 1), ("S2", 2), ("S2", 3)]
        );
    }
    #[test]
    fn src_clock_reference_fails() {
        let h = hits("let f = SystemTime::now;", "domain");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].rule, "S2");
    }
    check!(src_char_literal_passes, "domain", "'\"' std::fs", 1);
    #[test]
    fn src_lifetime_not_char_literal() {
        let h = hits("fn f<'a>(x: &'a str) -> &'a str { x }\nstd::fs", "domain");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].line, 2);
    }
    #[test]
    fn src_unsafe_in_domain_fails() {
        assert_rule("unsafe {}", "domain", "S1");
    }
    check!(
        src_unsafe_code_lint_attribute_passes,
        "domain",
        "#![forbid(unsafe_code)]",
        0
    );
    check!(
        src_identifier_containing_std_passes,
        "domain",
        "mystd::fs::read(); my_std::process",
        0
    );
    #[test]
    fn src_include_macro_fails() {
        assert_rule("include!(\"x\")", "domain", "S1");
    }
    check!(
        src_same_code_in_adapter_passes,
        "adapter",
        "unsafe { std::fs::read(); include!(\"x\"); }",
        0
    );
    fn assert_rule(text: &str, layer: &str, rule: &str) {
        let h = hits(text, layer);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].rule, rule);
    }
    #[test]
    fn src_foundation_allows_fs_but_not_process() {
        let h = hits("std::fs;\nstd::process;", "foundation");
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].rule, h[0].line), ("S3", 2));
    }
    #[test]
    fn src_foundation_net_fails() {
        assert_rule("std::net", "foundation", "S3");
    }
    #[test]
    fn src_every_banned_path_fails() {
        let h = hits(
            "std::fs\nstd::process\nstd::net\nstd::os\nstd::env\nSystemTime::now()\nInstant::now()\nstd::time::Instant::now()",
            "domain",
        );
        assert_eq!(h.len(), 8);
        for (i, hit) in h.iter().enumerate() {
            assert_eq!(hit.line, i + 1);
            assert_eq!(hit.rule, "S2");
        }
    }
    fn clock_default() -> String {
        format!("pub trait ClockPort: Send + Sync {{\n{CLOCK_DEFAULT}\n}}\n")
    }

    fn clock_hits(text: &str, layer: &str, name: &str, path: &str) -> Vec<(&'static str, usize)> {
        scan_text(text, layer, name, Path::new(path))
            .iter()
            .map(|hit| (hit.rule, hit.line))
            .collect()
    }

    #[test]
    fn src_elapsed_origin_allowance_identity_and_layer() {
        let name = "wefton-execution-ports";
        assert_eq!(
            clock_hits(&clock_default(), "ports", name, "src/clock.rs"),
            []
        );
        assert_eq!(
            clock_hits(
                &clock_default(),
                "ports",
                "wefton-feature-ports",
                "src/clock.rs"
            ),
            [("S2", 3)]
        );
        assert_eq!(
            clock_hits(&clock_default(), "ports", name, "src/platform.rs"),
            [("S2", 3)]
        );
        assert_eq!(
            clock_hits(&clock_default(), "domain", name, "src/clock.rs"),
            [("S2", 3)]
        );
    }

    #[test]
    fn src_elapsed_origin_allowance_is_one_call_in_body() {
        let name = "wefton-execution-ports";
        let path = "src/clock.rs";
        let scan = |text| clock_hits(text, "ports", name, path);
        assert_eq!(scan("fn now_elapsed() {\n Instant::now();\n}"), [("S2", 2)]);
        assert_eq!(
            scan("fn elapsed_origin() {\n SystemTime::now();\n}"),
            [("S2", 2)]
        );
        assert_eq!(
            scan("fn elapsed_origin() {\n Instant::now();\n Instant::now();\n}"),
            [("S2", 2), ("S2", 3)]
        );
        assert_eq!(
            scan("fn elapsed_origin() {\n std::fs; std::process; std::net; std::os; std::env;\n}"),
            [("S2", 2), ("S2", 2), ("S2", 2), ("S2", 2), ("S2", 2)]
        );
        assert_eq!(
            scan("fn elapsed_origin() {\n let x = Instant::now;\n}"),
            [("S2", 2)]
        );
        assert_eq!(
            scan("fn elapsed_origin();\nfn another() { Instant::now(); }"),
            [("S2", 2)]
        );
        assert_eq!(
            scan(
                "fn elapsed_origin() { if true {\n Instant::now();\n } }\nfn another() { Instant::now(); }"
            ),
            [("S2", 2), ("S2", 4)]
        );
        assert_eq!(
            scan("fn elapsed_origin() { fn another() {\n Instant::now();\n } }"),
            [("S2", 2)]
        );
    }

    #[test]
    fn src_elapsed_origin_macro_return_type_fails_closed() {
        let text = "macro_rules! Ty { ($($t:tt)*) => { () } }\nfn elapsed_origin() -> Ty!{\n Instant::now()\n} {\n Instant::now();\n}";
        assert_eq!(
            clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs"),
            [("S2", 3), ("S2", 5)]
        );
    }

    #[test]
    fn src_elapsed_origin_nested_functions_share_outer_limit() {
        let scan = |text| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(
                "fn elapsed_origin() {\n Instant::now();\n fn elapsed_origin() {\n Instant::now();\n }\n}"
            ),
            [("S2", 2), ("S2", 4)]
        );
        assert_eq!(
            scan(
                "fn elapsed_origin() {\n Instant::now();\n fn another() {\n Instant::now();\n }\n}"
            ),
            [("S2", 2), ("S2", 4)]
        );
        assert_eq!(
            scan("fn elapsed_origin() {\n fn another() { Instant::now(); }\n Instant::now();\n}"),
            [("S2", 2), ("S2", 3)]
        );
    }

    #[test]
    fn src_clock_exact_default_mutations_fail() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}"
            )),
            []
        );
        assert_eq!(
            scan(&CLOCK_DEFAULT.replace("Duration", "Instant")),
            [("S2", 2)]
        );
        assert_eq!(scan(&CLOCK_DEFAULT.replace("&self", "self")), [("S2", 2)]);
        assert_eq!(scan(&CLOCK_DEFAULT.replace("move ", "")), [("S2", 2)]);
        assert_eq!(
            scan(&CLOCK_DEFAULT.replace("let origin", "let extra = 1; let origin")),
            [("S2", 2)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ /* comment */ {} }}",
                CLOCK_DEFAULT
            )),
            []
        );
        assert_eq!(scan(&CLOCK_DEFAULT[..CLOCK_DEFAULT.len() - 1]), [("S2", 2)]);
        assert_eq!(scan(&CLOCK_DEFAULT.replace("now()", "now(")), [("S2", 2)]);
    }

    #[test]
    fn src_clock_only_first_exact_default_is_allowed() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}\npub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}"
            )),
            [("S2", 6)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}\nmod m {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 7)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}\nimpl X {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 7)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{ {CLOCK_DEFAULT} }}\nm! {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 7)]
        );
    }

    #[test]
    fn src_clock_default_requires_top_level_trait_context() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(&format!("struct X;\nimpl X {{\n{CLOCK_DEFAULT}\n}}")),
            [("S2", 4)]
        );
        assert_eq!(
            scan(&format!(
                "m! {{\n{CLOCK_DEFAULT}\n}}\npub trait ClockPort: Send + Sync {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&format!(
                "mod m {{\npub trait ClockPort: Send + Sync {{\n{CLOCK_DEFAULT}\n}}\n}}"
            )),
            [("S2", 4)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort: Send + Sync {{\nfn other() {{\n{CLOCK_DEFAULT}\n}}\n}}"
            )),
            [("S2", 4)]
        );
        assert_eq!(scan(&clock_default()), []);
        assert_eq!(
            scan(&format!(
                "impl X {{\n{CLOCK_DEFAULT}\n}}\npub trait ClockPort: Send + Sync {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 3)]
        );
    }

    #[test]
    fn src_clock_trait_name_and_header_must_be_valid() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(&format!("trait ClockPort\u{0301} {{\n{CLOCK_DEFAULT}\n}}")),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&format!("trait ClockPort\nimpl X {{\n{CLOCK_DEFAULT}\n}}")),
            [("S2", 4)]
        );
        assert_eq!(
            scan(&format!(
                "trait ClockPort: Send + Sync {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&format!(
                "pub trait ClockPort<T: Clone> where T: Send {{\n{CLOCK_DEFAULT}\n}}"
            )),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&format!("trait ClockPortß {{\n{CLOCK_DEFAULT}\n}}")),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&format!("trait ClockPort \"x\" {{\n{CLOCK_DEFAULT}\n}}")),
            [("S2", 3)]
        );
    }

    #[test]
    fn src_clock_published_source_is_required() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        let wrap = |header: &str, body: &str| format!("{header}\n{body}\n}}");
        for header in [
            "pub trait ClockPort: Send + Sync = X {",
            "trait ClockPort: = X {",
            "trait \"x\" ClockPort {",
            "pub trait ClockPort<T>: Send + Sync {",
            "pub trait ClockPort: Send + Sync where T: Clone {",
            "pub trait ClockPort: Send {",
        ] {
            assert_eq!(scan(&wrap(header, CLOCK_DEFAULT)), [("S2", 3)]);
        }
        assert_eq!(
            scan(&wrap(
                CLOCK_HEADER,
                &CLOCK_DEFAULT.replace("now()", "now(\"x\")")
            )),
            [("S2", 3)]
        );
        assert_eq!(
            scan(&wrap(
                CLOCK_HEADER,
                &CLOCK_DEFAULT.replace("let origin", "/* comment */ let origin")
            )),
            [("S2", 3)]
        );
        let indented = CLOCK_DEFAULT
            .lines()
            .map(|line| format!("    {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let text =
            format!("{CLOCK_HEADER}\n    fn other(&self);\n    /// Clock default\n{indented}\n}}");
        assert_eq!(scan(&text), []);
        assert_eq!(scan(&text.replace('\n', "\r\n")), []);
        let tabbed = CLOCK_DEFAULT
            .lines()
            .map(|line| format!("\t{line}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(scan(&wrap(CLOCK_HEADER, &tabbed)), []);
    }

    #[test]
    fn src_clock_rejected_signature_and_truncated_body() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(
            scan(
                "macro_rules! Ty { ($($t:tt)*) => { () } }\nfn elapsed_origin() -> Ty! { fn elapsed_origin() { Instant::now(); } } {}"
            ),
            [("S2", 2)]
        );
        assert_eq!(scan("fn elapsed_origin() { Instant::now( }"), [("S2", 1)]);
    }

    #[test]
    fn src_clock_other_restrictions_still_apply() {
        let scan = |text: &str| clock_hits(text, "ports", "wefton-execution-ports", "src/clock.rs");
        assert_eq!(scan("fn other() {\n Instant::now();\n}"), [("S2", 2)]);
        assert_eq!(
            scan(&CLOCK_DEFAULT.replace("let origin", "SystemTime::now(); let origin")),
            [("S2", 2), ("S2", 2)]
        );
        assert_eq!(
            scan(&CLOCK_DEFAULT.replace("let origin", "std::fs; let origin")),
            [("S2", 2), ("S2", 2)]
        );
    }

    #[test]
    fn src_run_with_elapsed_origin_report() {
        let t = Temp::new();
        let c = ScanCrate {
            name: "wefton-execution-ports".into(),
            dir: t.0.to_path_buf(),
            layer: "ports".into(),
        };
        std::fs::write(t.0.join("src/clock.rs"), clock_default()).unwrap();
        let mut out = Vec::new();
        assert_eq!(run_with(&[c], &mut out), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "check-src: PASS 1 files\n");
        std::fs::write(
            t.0.join("src/clock.rs"),
            "fn other() {\n Instant::now();\n}\n",
        )
        .unwrap();
        let c = ScanCrate {
            name: "wefton-execution-ports".into(),
            dir: t.0.to_path_buf(),
            layer: "ports".into(),
        };
        let mut out = Vec::new();
        assert_eq!(run_with(&[c], &mut out), 1);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "FAIL check-src wefton-execution-ports src/clock.rs:2 S2 restricted standard path or clock not allowed\ncheck-src: FAIL 1 problems\n"
        );
    }
    struct Temp(wefton_testkit::TempDir);
    impl Temp {
        fn new() -> Self {
            let p = wefton_testkit::TempDir::new("src-scan");
            std::fs::create_dir_all(p.join("src")).unwrap();
            std::fs::write(p.join("Cargo.toml"), "[package]\nname = \"test\"\n").unwrap();
            Self(p)
        }
        fn run(&self) -> (i32, String) {
            let c = ScanCrate {
                name: "sample".into(),
                dir: self.0.to_path_buf(),
                layer: "domain".into(),
            };
            let mut out = Vec::new();
            let result = run_with(&[c], &mut out);
            (result, String::from_utf8(out).unwrap())
        }
    }
    #[test]
    fn src_scan_rejects_stray_admission_mint() {
        let t = Temp::new();
        std::fs::write(
            t.0.join("src/stray.rs"),
            "fn f() { __mint_from_session_grant(); }\n",
        )
        .unwrap();
        let (code, output) = t.run();
        assert_eq!(code, 1);
        assert!(output.contains("src/stray.rs:1 S5"));
    }
    #[test]
    fn src_run_with_reports_path_and_line() {
        let t = Temp::new();
        std::fs::create_dir(t.0.join("src/a")).unwrap();
        std::fs::write(t.0.join("src/a/b.rs"), "\n\n\nstd::fs").unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 1);
        assert!(out.contains("FAIL check-src sample src/a/b.rs:4 S2 "));
        assert!(out.ends_with("check-src: FAIL 1 problems\n"));
    }
    #[test]
    fn src_run_with_clean_crate_passes() {
        let t = Temp::new();
        std::fs::write(t.0.join("src/lib.rs"), "fn f() {}\n").unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 0);
        assert!(out.ends_with("check-src: PASS 1 files\n"));
    }
    #[test]
    fn src_build_script_in_domain_fails() {
        let t = Temp::new();
        std::fs::write(t.0.join("build.rs"), "").unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 1);
        assert!(out.contains("build.rs:1 S4 build script not allowed in domain"));
    }
    #[test]
    fn src_missing_src_dir_fails() {
        let t = Temp::new();
        std::fs::remove_dir(t.0.join("src")).unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 1);
        assert!(out.contains("FAIL check-src sample src:"));
        assert!(out.ends_with("check-src: FAIL 1 problems\n"));
    }
    fn manifest_fails(text: &str) {
        let t = Temp::new();
        std::fs::write(t.0.join("Cargo.toml"), text).unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 1);
        assert!(out.contains(" S4 build script not allowed in domain"));
        assert!(out.ends_with("check-src: FAIL 1 problems\n"));
    }
    #[test]
    fn src_manifest_build_bare() {
        manifest_fails("[package]\nbuild = false\n");
    }
    #[test]
    fn src_manifest_build_double_quoted() {
        manifest_fails("[ package ]\n\"build\" = 'x'\n");
    }
    #[test]
    fn src_manifest_build_single_quoted() {
        manifest_fails("[package]\n'build' = 'x'\n");
    }
    #[test]
    fn src_manifest_build_dotted() {
        manifest_fails("package . build = 'x'\n");
    }
    #[cfg(unix)]
    #[test]
    fn src_symlink_fails() {
        let t = Temp::new();
        std::os::unix::fs::symlink(t.0.join("Cargo.toml"), t.0.join("src/lib.rs")).unwrap();
        let (code, out) = t.run();
        assert_eq!(code, 1);
        assert!(out.contains("src/lib.rs:1 IO symlink not scanned"));
    }
    #[cfg(windows)]
    #[test]
    fn src_symlink_fails() {
        println!("SKIP symlink creation");
    }
}
