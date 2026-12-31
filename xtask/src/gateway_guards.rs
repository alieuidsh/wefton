//! No async lock guard lives across a store call in `crates/gateway`.
//!
//! Health sinks (`HealthSink::note`) and day ledgers (`DayLedger::take` /
//! `correct`) reach the file store in production (`StoredHealth`,
//! `StoredDay`). Calling them while a tokio lock guard is held stalls
//! every waiter of that lock on file I/O. The rule is: state first, give
//! the guards back (`drop` or a closed scope), then the store call.
//!
//! This check reads the production sources line by line, tracks
//! `let name = recv.read()/.write()/.lock().await` bindings (single or
//! multi-line) with brace-depth scopes and `drop(name)` releases, and
//! fails when a store call (`.note(`, `note_well(`, ledger
//! `.take(`/`.correct(`) runs with a guard live. Test code
//! (`regression/`, `#[cfg(test)]` modules) is skipped: only production
//! paths can stall the gateway.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

pub fn run(args: &[String]) -> i32 {
    run_with(args, &mut io::stdout())
}

fn run_with(args: &[String], out: &mut dyn Write) -> i32 {
    let root = match parse_root(args, out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let dir = root.join("crates").join("gateway").join("src");
    let mut findings = Vec::new();
    let mut sinks_seen = 0usize;
    let mut files_seen = 0usize;
    let mut entries: Vec<PathBuf> = Vec::new();
    collect_rs(&dir, &mut entries);
    entries.sort();
    for path in entries {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(out, "FAIL check-gateway-guards {}: IO {e}", path.display());
                return 1;
            }
        };
        files_seen += 1;
        let relative = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let (file_findings, file_sinks) = check_text(&relative, &text);
        sinks_seen += file_sinks;
        for finding in file_findings {
            let _ = writeln!(out, "{finding}");
            findings.push(finding);
        }
    }
    if files_seen == 0 {
        let _ = writeln!(
            out,
            "check-gateway-guards: no gateway sources under this root; nothing to check"
        );
        return 0;
    }
    // Never pass vacuously: the health sinks must have been seen.
    if sinks_seen == 0 {
        let _ = writeln!(
            out,
            "FAIL check-gateway-guards: no store calls seen; the sink patterns rotted"
        );
        return 1;
    }
    if findings.is_empty() {
        let _ = writeln!(
            out,
            "check-gateway-guards: {files_seen} files, {sinks_seen} store calls, no guard held across one"
        );
        0
    } else {
        1
    }
}

fn parse_root(args: &[String], out: &mut dyn Write) -> Result<PathBuf, i32> {
    let mut root = workspace();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let Some(value) = args.get(i + 1).filter(|v| !v.starts_with("--")) else {
                    let _ = writeln!(out, "FAIL check-gateway-guards --root needs a value");
                    return Err(2);
                };
                root = value.into();
                i += 2;
            }
            _ => {
                let _ = writeln!(
                    out,
                    "FAIL check-gateway-guards unknown argument {}",
                    args[i]
                );
                return Err(2);
            }
        }
    }
    Ok(root)
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path.is_dir() {
            // Test-only code: regression helpers and their modules.
            if path.file_name().is_some_and(|name| name == "regression") {
                continue;
            }
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Strip string and char literals (normal and raw) so their braces and
/// dots never read as code. `//` comments are cut after. Byte-wise:
/// UTF-8 continuation bytes are never ASCII, so ASCII patterns stay
/// exact on bilingual sources.
fn code_of(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(raw) = raw_string_len(bytes, i) {
            for _ in 0..raw {
                out.push(' ');
            }
            i += raw;
        } else if bytes[i] == b'"' {
            out.push(' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    out.push_str("  ");
                    i += 2;
                } else if bytes[i] == b'"' {
                    out.push(' ');
                    i += 1;
                    break;
                } else {
                    out.push(' ');
                    i += 1;
                }
            }
        } else if bytes[i] == b'\'' && is_char_literal(bytes, i) {
            out.push_str("   ");
            i += 3;
            if bytes.get(i - 2) == Some(&b'\\') {
                out.push(' ');
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

/// A `'` starts a char literal only as `'x'` or an escape; a lifetime
/// (`'a`, `'static`) is code and stays.
fn is_char_literal(bytes: &[u8], i: usize) -> bool {
    if bytes.get(i + 1) == Some(&b'\\') {
        bytes.get(i + 3) == Some(&b'\'')
    } else {
        bytes.get(i + 2) == Some(&b'\'')
    }
}

/// Length of the raw string starting at byte `i` (`r"..."`,
/// `r#"..."#`, ...), if one starts there.
fn raw_string_len(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    let mut hashes = 0;
    while bytes.get(i + 1 + hashes) == Some(&b'#') {
        hashes += 1;
    }
    if bytes.get(i + 1 + hashes) != Some(&b'"') {
        return None;
    }
    let mut j = i + 2 + hashes;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut closed = true;
            for k in 0..hashes {
                if bytes.get(j + 1 + k) != Some(&b'#') {
                    closed = false;
                    break;
                }
            }
            if closed {
                return Some(j + 1 + hashes - i);
            }
        }
        j += 1;
    }
    Some(bytes.len() - i)
}

/// The guard name when the line binds a held tokio lock guard:
/// `let [mut] name = dotted.path.read()/.write()/.lock().await;`. The
/// initializer may run over several lines (rustfmt chains); only
/// whitespace is folded away before the match, so the receiver shape is
/// still exact. A deref (`*x.read().await`), a method on the result, or
/// anything but a dotted receiver is a temporary, never a binding.
fn guard_binding(code: &str) -> Option<String> {
    let trimmed = code.trim();
    let rest = trimmed
        .strip_prefix("let ")?
        .trim_start_matches("mut ")
        .trim_start();
    if rest.starts_with('_') || rest.starts_with('(') || rest.starts_with("if ") {
        return None;
    }
    let (name, init) = rest.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let init: String = init.chars().filter(|c| !c.is_whitespace()).collect();
    let init = init.strip_suffix(';')?;
    let init = init.strip_suffix(".await")?;
    let recv = init
        .strip_suffix(".read()")
        .or_else(|| init.strip_suffix(".write()"))
        .or_else(|| init.strip_suffix(".lock()"))?;
    if recv.is_empty()
        || !recv
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        return None;
    }
    Some(name.to_string())
}

/// The guard name when the line gives one back: `drop(name);`.
fn guard_drop(code: &str) -> Option<String> {
    let trimmed = code.trim();
    let inner = trimmed
        .strip_prefix("drop(")?
        .strip_suffix(';')?
        .strip_suffix(')')?
        .trim();
    if inner.is_empty() || !inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(inner.to_string())
}

/// True when the line calls the file store in production: a health note
/// or a day-ledger take/correct. `Option::take` (`take()` with no
/// arguments) and iterator takes are not store calls.
fn is_store_call(code: &str) -> bool {
    if code.contains(".note(") || code.contains("note_well(") || code.contains(".correct(") {
        return true;
    }
    let mut rest = code;
    while let Some(at) = rest.find(".take(") {
        let after = &rest[at + ".take(".len()..];
        if !after.starts_with(')') && !code.contains("iter()") {
            return true;
        }
        rest = after;
    }
    false
}

/// Check one file's text. Returns the FAIL lines and the store calls seen.
fn check_text(relative: &str, text: &str) -> (Vec<String>, usize) {
    let mut findings = Vec::new();
    let mut sinks = 0usize;
    // (guard name, brace depth of its binding).
    let mut live: Vec<(String, i32)> = Vec::new();
    let mut depth: i32 = 0;
    let mut cfg_test_next_mod = false;
    let mut skip_depth: Option<i32> = None;
    let codes: Vec<String> = text.lines().map(code_of).collect();
    // A `let` without its `;` on the line runs on: join up to 8
    // following lines so multi-line rustfmt bindings match too. Only
    // the binding match reads the joined form; depth, drops, and store
    // calls stay per physical line.
    let mut logic: Vec<String> = Vec::with_capacity(codes.len());
    for (at, code) in codes.iter().enumerate() {
        let trimmed = code.trim();
        if trimmed.starts_with("let ") && !trimmed.contains(';') {
            let mut buf = code.clone();
            for extra in codes.iter().skip(at + 1).take(8) {
                buf.push(' ');
                buf.push_str(extra.trim());
                if extra.contains(';') {
                    break;
                }
            }
            logic.push(buf);
        } else {
            logic.push(code.clone());
        }
    }
    for (index, code) in codes.iter().enumerate() {
        let code = code.as_str();
        let trimmed = code.trim();
        if trimmed == "#[cfg(test)]" {
            cfg_test_next_mod = true;
        } else if cfg_test_next_mod && trimmed.starts_with("mod ") && trimmed.contains('{') {
            skip_depth = Some(depth);
            cfg_test_next_mod = false;
        } else if !trimmed.starts_with("mod ") && !trimmed.starts_with('#') && !trimmed.is_empty() {
            cfg_test_next_mod = false;
        }
        let opens = code.matches('{').count() as i32;
        let closes = code.matches('}').count() as i32;
        if let Some(start) = skip_depth {
            depth += opens - closes;
            if depth <= start {
                skip_depth = None;
            }
            continue;
        }
        if is_store_call(code) {
            sinks += 1;
            if !live.is_empty() {
                let names: Vec<&str> = live.iter().map(|(name, _)| name.as_str()).collect();
                findings.push(format!(
                    "FAIL check-gateway-guards {relative}:{}: store call under async guard(s): {}",
                    index + 1,
                    names.join(", ")
                ));
            }
        }
        if let Some(name) = guard_binding(&logic[index]) {
            live.push((name, depth));
        }
        if let Some(name) = guard_drop(code) {
            live.retain(|(held, _)| held != &name);
        }
        depth += opens - closes;
        live.retain(|(_, bound)| *bound <= depth);
    }
    (findings, sinks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str) -> (Vec<String>, usize) {
        check_text("t.rs", text)
    }

    #[test]
    fn guard_across_note_fails() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let mut limited = v.rate_limited_until.write().await;\n\
             \x20   *limited = None;\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("t.rs:4"), "{}", findings[0]);
        assert!(findings[0].contains("limited"), "{}", findings[0]);
    }

    #[test]
    fn drop_before_note_passes() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let mut limited = v.rate_limited_until.write().await;\n\
             \x20   *limited = None;\n\
             \x20   drop(limited);\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn scoped_guard_passes() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let still = {\n\
             \x20       let mut limited = v.rate_limited_until.write().await;\n\
             \x20       limited.is_some()\n\
             \x20   };\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn multiline_chain_across_note_fails() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let mut limited = v\n\
             \x20       .rate_limited_until\n\
             \x20       .write()\n\
             \x20       .await;\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("t.rs:6"), "{}", findings[0]);
        assert!(findings[0].contains("limited"), "{}", findings[0]);
    }

    #[test]
    fn multiline_chain_with_drop_passes() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let limited = v\n\
             \x20       .rate_limited_until\n\
             \x20       .read()\n\
             \x20       .await;\n\
             \x20   let held = limited.is_some();\n\
             \x20   drop(limited);\n\
             \x20   let _ = held;\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn tokio_lock_across_note_fails() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let guard = v.health_sink.lock().await;\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("guard"), "{}", findings[0]);
    }

    #[test]
    fn multiline_tokio_lock_across_ledger_fails() {
        let (findings, sinks) = check(
            "async fn f(v: &V, day: &dyn DayLedger) {\n\
             \x20   let guard = v\n\
             \x20       .health_sink\n\
             \x20       .lock()\n\
             \x20       .await;\n\
             \x20   let got = day.take(1, 2);\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].contains("guard"), "{}", findings[0]);
    }

    #[test]
    fn deref_temporary_is_no_binding() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   let circuit = *v.circuit.read().await;\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn ledger_take_counts_option_take_does_not() {
        let (findings, sinks) = check(
            "async fn f(day: &dyn DayLedger, v: &V) {\n\
             \x20   let mut failures = v.failures.write().await;\n\
             \x20   let got = day.take(1, 2);\n\
             \x20   drop(failures);\n\
             }\n\
             fn g(stop: &mut Opt) {\n\
             \x20   if let Some(s) = stop.take() {\n\
             \x20       let _ = s;\n\
             \x20   }\n\
             }\n\
             fn h(rest: &[u8]) {\n\
             \x20   for seg in rest.iter().take(1) {\n\
             \x20       let _ = seg;\n\
             \x20   }\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
    }

    #[test]
    fn cfg_test_module_is_skipped() {
        let (findings, sinks) = check(
            "async fn f(v: &V, h: H) {\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n\
             #[cfg(test)]\n\
             mod tests {\n\
             \x20   async fn held(v: &V, h: H) {\n\
             \x20       let g = v.circuit.write().await;\n\
             \x20       h.note(EntryState::Off, None, \"x\");\n\
             \x20   }\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn lifetimes_are_code_not_char_literals() {
        let (findings, sinks) = check(
            "async fn f<'a>(v: &'a V, h: H) {\n\
             \x20   let g = v.circuit.write().await;\n\
             \x20   drop(g);\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
        let (findings, _) = check(
            "fn f(c: char) -> bool {\n\
             \x20   c == 'n' || c == '\\n'\n\
             }\n",
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn bilingual_lines_do_not_panic() {
        let (findings, sinks) = check(
            "fn f(h: H) {\n\
             \x20   let zh = \"已達上限：本回合\";\n\
             \x20   h.note(EntryState::Well, None, \"serving\");\n\
             }\n",
        );
        assert_eq!(sinks, 1);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn strings_and_comments_hold_no_sinks() {
        let (findings, sinks) = check(
            "fn f() {\n\
             \x20   let u = \"http://x/note(\";\n\
             \x20   let r = r#\"a.take(b)\"#;\n\
             \x20   // h.note(EntryState::Well, None, \"x\");\n\
             }\n",
        );
        assert_eq!(sinks, 0);
        assert!(findings.is_empty(), "{findings:?}");
    }
}
