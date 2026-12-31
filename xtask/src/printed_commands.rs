//! `check-printed-commands`: every printed command goes through the type.
//!
//! A pasted command must do what it says and nothing else. Any production
//! format string that holds `wefton <word>` (or another printed program)
//! together with a `{}` value must build a
//! `wefton_foundation::next_command::PrintedCommand` instead of interpolating
//! the value, or stand on the [`ALLOWLIST`] with a reason. Prose that merely
//! mentions wefton, log lines, and tests never trip this check.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 10_000;
const MAX_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
/// How far past the program name a value placeholder still counts as part of
/// the printed command.
const SPAN_CAP: usize = 240;

/// Other programs the tree shows a person or an agent as commands to paste.
const OTHER_PROGRAMS: [&str; 7] = [
    "mkdir",
    "mv",
    "cp",
    "printf",
    "New-Item",
    "Move-Item",
    "Copy-Item",
];

/// (path relative to workspace root, exact line fragment, reason) lines that
/// hold `wefton <word>` plus a `{}` yet are not printed commands: prose, log
/// lines, pre-quoted dual-shell renders, and script templates with shell
/// variables. An empty path matches every file: only the `wefton runner {`
/// log-line shape earns that, and only because no pasted command uses it.
/// Kept short on purpose: at most 30 entries.
const ALLOWLIST: [(&str, &str, &str); 30] = [
    (
        "crates/execution-ports/src/git_identity.rs",
        "wefton worker ",
        "git author name, not a command",
    ),
    ("", "wefton runner {", "log lines, not commands"),
    (
        "crates/messages/src/task_lifecycle/loopguard.rs",
        "wefton goes on",
        "prose, not a command",
    ),
    (
        "crates/wefton/src/app_entry/client_notice.rs",
        "wefton {running}",
        "version prose, not a command",
    ),
    (
        "crates/wefton/src/app_entry/client_notice.rs",
        "wefton versions below",
        "version prose, not a command",
    ),
    (
        "crates/wefton/src/uninstall_command.rs",
        "wefton is still running",
        "prose, not a command",
    ),
    (
        "crates/wefton/src/sandbox_probe_command.rs",
        "wefton executable path",
        "prose, not a command",
    ),
    (
        "crates/wefton/src/code_index_triggers.rs",
        "wefton binary",
        "prose, not a command",
    ),
    (
        "crates/process/src/runtime_launch.rs",
        "wefton can run",
        "prose, not a command",
    ),
    (
        "crates/isolation-backends/src/linux_exec.rs",
        "the wefton program",
        "prose, not a command",
    ),
    (
        "crates/isolation-backends/src/bwrap_launch.rs",
        "build wefton from",
        "prose, not a command",
    ),
    (
        "crates/isolation-backends/src/runtime_owner_common.rs",
        "wefton login 測試",
        "temporary directory name, not a command",
    ),
    (
        "crates/code-index/src/savings_drivers.rs",
        "wefton usage record",
        "prose, not a command",
    ),
    (
        "crates/mods/src/loader.rs",
        "wefton {min_wefton}",
        "prose, not a command",
    ),
    (
        "crates/cli/src/cli_output.rs",
        "wefton {word} is not available",
        "prose echo of a bad subcommand word",
    ),
    (
        "crates/cli/src/command_registry.rs",
        "wefton {0} is not available",
        "prose echo of a bad subcommand word",
    ),
    (
        "crates/wefton/src/win_check/first_run.rs",
        "unknown command `wefton {word}`",
        "diagnostic echo of an internal fix word",
    ),
    (
        "crates/wefton/src/app_entry/platform_check/faults.rs",
        "unknown command `wefton {word}`",
        "diagnostic echo of an internal fix word",
    ),
    (
        "crates/wefton/src/app_entry/runtime_updates.rs",
        "$BIN",
        "probe script template with shell variables",
    ),
    (
        "crates/wefton/src/app_entry/runtime_install.rs",
        "wefton copy",
        "prose, not a command",
    ),
    (
        "crates/cli/src/cli_output.rs",
        "wefton {cmd} {args}",
        "values pre-quoted via quote_posix/quote_powershell with a dual-shell render",
    ),
    (
        "crates/storage/src/st_sqlite_migrate.rs",
        "wefton {last_written_by}",
        "prose version marker, not a command",
    ),
    (
        "crates/wefton/src/sandbox_probe_command.rs",
        "with wefton {}",
        "prose, not a command",
    ),
    (
        "crates/host-state/src/folder_access.rs",
        "wefton cannot check",
        "prose, not a command",
    ),
    (
        "crates/sign-in/src/signin_login.rs",
        "earlier wefton install",
        "prose, not a command",
    ),
    (
        "crates/wefton/src/home_openings.rs",
        "wefton searches a folder",
        "prose, not a command",
    ),
    (
        "crates/wefton/src/app_entry/client_notice.rs",
        "this wefton is too old",
        "version prose, not a command",
    ),
    (
        "crates/isolation-backends/src/win_space_acl_stale.rs",
        "a running wefton process",
        "prose, not a command",
    ),
    (
        "crates/isolation-backends/src/mxc_mode_availability.rs",
        "wefton {}",
        "prose version labels, not a command",
    ),
    (
        "crates/process/src/win_process/restricted.rs",
        "another wefton install",
        "prose, not a command",
    ),
];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

pub fn run(args: &[String]) -> i32 {
    let root = match parse_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let scan = crate::scan::collect_roots(&[root.join("crates")]);
    check_root_with_scan(&root, &scan, &mut std::io::stdout())
}

pub fn run_with_scan(args: &[String], scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    let root = match parse_root(args) {
        Ok(root) => root,
        Err(code) => return code,
    };
    check_root_with_scan(&root, scan, out)
}

fn parse_root(args: &[String]) -> Result<PathBuf, i32> {
    let mut root = workspace();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let Some(value) = args.get(i + 1).filter(|v| !v.starts_with("--")) else {
                    eprintln!("FAIL check-printed-commands --root needs a value");
                    return Err(2);
                };
                root = value.into();
                i += 2;
            }
            _ => {
                eprintln!("FAIL check-printed-commands unknown argument {}", args[i]);
                return Err(2);
            }
        }
    }
    Ok(root)
}

/// A production file is a `.rs` file under `crates/` with a `src` directory
/// on its ancestor chain, outside test modules and files.
fn production_file(crates: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(crates) else {
        return false;
    };
    if relative.components().any(|c| c.as_os_str() == "tests") {
        return false;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && (name == "tests.rs" || name.ends_with("_tests.rs"))
    {
        return false;
    }
    let mut components = relative.components();
    if components.next_back().is_none() {
        return false;
    }
    components.any(|component| component.as_os_str() == "src")
}

fn check_root_with_scan(root: &Path, scan: &crate::scan::Scan, out: &mut dyn Write) -> i32 {
    assert!(
        ALLOWLIST.len() <= 30,
        "printed-commands allowlist exceeds 30 entries"
    );
    let crates = root.join("crates");
    let mut files: Vec<&Path> = scan
        .entries
        .iter()
        .filter(|entry| entry.kind == crate::scan::Kind::File)
        .map(|entry| entry.path.as_path())
        .filter(|path| {
            production_file(&crates, path)
                && path.extension().is_some_and(|extension| extension == "rs")
        })
        .collect();
    files.sort();
    files.truncate(MAX_FILES);
    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let Ok(text) = read_bounded(path, MAX_BYTES_PER_FILE) else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, line) in violations_in(&rel, &text) {
            violations.push(format!("{rel}:{line_no}: {line}"));
        }
    }
    if violations.is_empty() {
        let _ = writeln!(
            out,
            "PASS check-printed-commands {} production files scanned",
            files.len()
        );
        0
    } else {
        for violation in &violations {
            let _ = writeln!(out, "FAIL check-printed-commands {violation}");
        }
        let _ = writeln!(
            out,
            "FAIL check-printed-commands {} printed command(s) built with a bare value",
            violations.len()
        );
        1
    }
}

fn read_bounded(path: &Path, cap: u64) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(cap + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(std::io::Error::other("file exceeds scan cap"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Byte spans of string literals in the file: plain `"..."` (with `\"`
/// escapes), `b"..."`, and raw `r"..."`/`r#"..."#` forms. Comments and
/// `'x'` char literals are skipped, so a quote there never pairs with a
/// string delimiter and hides the rest of the file. Only literal contents
/// are scanned, so comments never trip the check.
fn literal_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1;
            i += 2;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'\'' || (bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'\'')) {
            // A char literal `'x'` (a lifetime `'a` has no closing quote).
            let tick = if bytes[i] == b'b' { i + 1 } else { i };
            let mut j = tick + 1;
            if bytes.get(j) == Some(&b'\\') {
                j += 1;
                if bytes.get(j) == Some(&b'u') {
                    while j < bytes.len() && bytes[j] != b'}' {
                        j += 1;
                    }
                    j += 1;
                } else {
                    j += 1;
                }
            } else if let Some(rest) = text.get(j..) {
                j += rest.chars().next().map_or(1, |c| c.len_utf8());
            } else {
                j += 1;
            }
            i = if bytes.get(j) == Some(&b'\'') {
                j + 1
            } else {
                tick + 1
            };
            continue;
        }
        let (hashes, start_quote) = if bytes[i] == b'"' {
            (None, i)
        } else if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'"') {
            (None, i + 1)
        } else if bytes[i] == b'r'
            && let Some(rest) = bytes.get(i + 1..)
            && let hashes = rest.iter().take_while(|b| **b == b'#').count()
            && rest.get(hashes) == Some(&b'"')
        {
            (Some(hashes), i + 1 + hashes)
        } else {
            i += 1;
            continue;
        };
        if let Some(hashes) = hashes {
            let closer = format!("\"{}", "#".repeat(hashes));
            if let Some(end) = text[start_quote + 1..].find(&closer) {
                spans.push((start_quote + 1, start_quote + 1 + end));
                i = start_quote + 1 + end + closer.len();
            } else {
                i = bytes.len();
            }
        } else {
            let mut j = start_quote + 1;
            let mut closed = false;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'"' {
                    closed = true;
                    break;
                }
                j += 1;
            }
            if closed {
                spans.push((start_quote + 1, j));
                i = j + 1;
            } else {
                i = bytes.len();
            }
        }
    }
    spans
}

fn program_matches(literal: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for program in std::iter::once("wefton").chain(OTHER_PROGRAMS) {
        let needle = format!("{program} ");
        let mut rest = literal;
        let mut base = 0;
        while let Some(at) = rest.find(&needle) {
            let absolute = base + at;
            let before_ok = absolute == 0
                || !literal[..absolute]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-');
            let after = &literal[absolute + needle.len()..];
            let after_ok = after.chars().next().is_some_and(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '{' | '"' | '\\' | '<' | '-')
            });
            if before_ok && after_ok {
                found.push((absolute, program.to_owned()));
            }
            base = absolute + 1;
            rest = &literal[base..];
        }
    }
    found
}

/// Whether the command span (past the program name) holds a value placeholder
/// before the span ends: backtick, closing quote, ` / `, sentence end,
/// clause end, newline, or a clean quoted section.
fn span_has_placeholder(span: &str) -> bool {
    let bytes = span.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < SPAN_CAP {
        let Some(rest) = span.get(i..) else {
            i += 1;
            continue;
        };
        if rest.starts_with('`')
            || rest.starts_with('"')
            || rest.starts_with(" / ")
            || rest.starts_with(". ")
            || rest.starts_with('。')
            || rest.starts_with('（')
            || rest.starts_with(')')
            || rest.starts_with(';')
            || rest.starts_with('\n')
            || rest.starts_with("\\n")
        {
            return false;
        }
        if rest.starts_with("\\\"") {
            // A quoted section holding a placeholder is a value in quotes
            // (`--data-dir "{dir}"`); a clean one (JSON `"next":"wefton
            // setup"`) ends the command span.
            let closed = |at: usize| span.get(at..).is_some_and(|s| s.starts_with("\\\""));
            let mut j = i + 2;
            while j + 1 < bytes.len() && !closed(j) {
                j += 1;
            }
            if closed(j) {
                if has_single_brace(&span[i + 2..j]) {
                    return true;
                }
                return false;
            }
            return false;
        }
        if rest.starts_with("{{") {
            i += 2;
            continue;
        }
        if rest.starts_with('{') {
            return true;
        }
        i += 1;
    }
    false
}

fn has_single_brace(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rest) = text.get(i..) else {
            i += 1;
            continue;
        };
        if rest.starts_with("{{") {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            return true;
        }
        i += 1;
    }
    false
}

/// 1-based line number of a byte offset.
fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// Whether a trimmed line declares a function (besides doc comments and
/// attributes, which the caller skips first).
fn fn_decl(trimmed: &str) -> bool {
    let rest = trimmed
        .strip_prefix("pub")
        .map_or(trimmed, |rest| {
            rest.strip_prefix(|c: char| c == '(')
                .and_then(|rest| rest.find(')').map(|at| &rest[at + 1..]))
                .unwrap_or(rest)
        })
        .trim_start();
    rest.starts_with("fn ") || rest.starts_with("async fn ") || rest.starts_with("unsafe fn ")
}

/// Whether a 1-based line sits inside a `#[cfg(test)]` region or a test
/// function body. Test asserts quote commands without pasting them. A
/// `#[cfg(test)]` on a braceless item (a `use`, a `const`) covers that item
/// only, never the production code below it.
fn test_lines(text: &str) -> Vec<bool> {
    let mut inside = vec![false; text.lines().count() + 1];
    let mut balance: Option<i64> = None;
    let mut pending = false;
    let mut pending_test_fn = false;
    let mut test_fn_balance: Option<i64> = None;
    let mut test_fn_opened = false;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") {
            pending = true;
        }
        if trimmed.starts_with("#[test]")
            || trimmed.starts_with("#[tokio::test]")
            || trimmed.starts_with("#[rstest]")
        {
            pending_test_fn = true;
            if let Some(at) = trimmed.find("]") {
                // `#[test] fn ...` on one line.
                if fn_decl(trimmed[at + 1..].trim_start()) {
                    test_fn_balance = Some(0);
                    test_fn_opened = false;
                }
            }
        }
        if pending_test_fn && test_fn_balance.is_none() && fn_decl(trimmed) {
            test_fn_balance = Some(0);
            test_fn_opened = false;
        }
        if let Some(level) = test_fn_balance {
            let next = level + line.matches('{').count() as i64 - line.matches('}').count() as i64;
            test_fn_opened = test_fn_opened || next > 0;
            if test_fn_opened && next <= 0 {
                test_fn_balance = None;
                pending_test_fn = false;
                test_fn_opened = false;
            } else {
                test_fn_balance = Some(next);
            }
            inside[index + 1] = true;
            continue;
        }
        if pending {
            if balance.is_none()
                && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('/'))
            {
                inside[index + 1] = true;
                continue;
            }
            let delta = line.matches('{').count() as i64 - line.matches('}').count() as i64;
            match balance {
                None => {
                    if delta > 0 {
                        balance = Some(delta);
                        pending = false;
                    } else if trimmed.contains(';') {
                        // A braceless item (`use`, `const`, `static`): the
                        // gated region ends with this line.
                        pending = false;
                        inside[index + 1] = true;
                        continue;
                    }
                }
                Some(level) => {
                    let next = level + delta;
                    if next <= 0 {
                        balance = None;
                        pending = false;
                    } else {
                        balance = Some(next);
                    }
                }
            }
            if balance.is_some() || pending {
                inside[index + 1] = true;
                continue;
            }
        } else if balance.is_some() {
            inside[index + 1] = true;
        }
    }
    inside
}

/// Returns (1-based line number, trimmed line) for each printed command built
/// with a bare value outside `#[cfg(test)]` regions and the allowlist. Each
/// violation is reported on the line where the program name starts, even
/// inside a multi-line literal.
fn violations_in(rel: &str, text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let in_test = test_lines(text);
    let mut reported = std::collections::BTreeSet::new();
    for (start, end) in literal_spans(text) {
        let literal = &text[start..end];
        for (at, program) in program_matches(literal) {
            if !span_has_placeholder(&literal[at + program.len()..]) {
                continue;
            }
            let line_no = line_of(text, start + at);
            if line_no >= in_test.len() || in_test[line_no] || !reported.insert(line_no) {
                continue;
            }
            let line = lines[line_no - 1];
            if ALLOWLIST.iter().any(|(path, fragment, _)| {
                (path.is_empty() || *path == rel) && line.contains(fragment)
            }) {
                continue;
            }
            found.push((line_no, line.trim().to_owned()));
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_values_in_printed_commands_fail() {
        let text = r#"fn a() {
    let c = format!("wefton task show {task} --project {project}");
    let d = format!("wefton login {}", name);
    let e = format!("`wefton settings set review.mode {advice} --project {p}`");
    let f = format!("mkdir {keep}; then `mv {db} {keep}/`");
}
"#;
        let found = violations_in("crates/x/src/a.rs", text);
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn fixed_words_prose_and_tests_pass() {
        let text = r#"fn a() {
    let c = format!("rerun `wefton task precheck` / 重跑 `{reason}`");
    let d = format!("end this running wefton (still {n} left)");
    let e = format!("{\"next\":\"wefton setup\",\"v\":{v}}");
    let f = format!("setup done\nwefton setup\n{rest}");
}
#[cfg(test)]
mod tests {
    fn b() {
        let c = format!("wefton task show {task}");
    }
}
"#;
        assert!(violations_in("crates/x/src/a.rs", text).is_empty());
    }

    #[test]
    fn test_function_bodies_pass() {
        let text = r#"fn a() -> String {
    format!("wefton login {tool}")
}
#[test]
fn b() {
    let wait = format!("wefton wait --project {project} --actor '{actor}'");
    assert!(wait.contains("wefton wait"));
}
"#;
        let found = violations_in("crates/x/src/a.rs", text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 2);
    }

    #[test]
    fn quoted_values_in_quotes_fail() {
        let text =
            "fn a() {\n    let c = \"wefton setup --data-dir \\\"{dir}\\\"\".to_owned();\n}\n";
        assert_eq!(violations_in("crates/x/src/a.rs", text).len(), 1);
    }

    #[test]
    fn allowlist_stays_short() {
        assert!(ALLOWLIST.len() <= 30);
    }

    #[test]
    fn quotes_in_comments_and_chars_hide_nothing() {
        let text = r#"fn a() {
    // a " stray quote in a comment
    /* another " stray quote */
    out.push('"');
    let c = format!("wefton task show {task}");
}
"#;
        let found = violations_in("crates/x/src/a.rs", text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 5);
    }

    #[test]
    fn cfg_test_on_a_braceless_item_hides_nothing_below() {
        let text = r#"#[cfg(test)]
const FLAG: u32 = 1;
fn a() {
    let c = format!("wefton task show {task}");
}
"#;
        let found = violations_in("crates/x/src/a.rs", text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 4);
    }

    #[test]
    fn one_line_and_tokio_test_bodies_pass() {
        let text = r#"#[test] fn a() {
    let c = format!("wefton task show {task}");
}
#[tokio::test]
async fn b() {
    let c = format!("wefton login {tool}");
}
"#;
        assert!(violations_in("crates/x/src/a.rs", text).is_empty());
    }
}
