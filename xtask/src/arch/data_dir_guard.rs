//! S7: a data folder that is gone or replaced is never made again.
//! Below the data folder, folders are made only through the must-exist pin
//! (`wefton_storage::st_must_exist::DataDirPin::create_below`), databases
//! only through the pinned open (`sqlite_engine::open_pinned`), stores only
//! through the pinned open (`open_pinned_file_store`). `create_dir_all`,
//! `.recursive(true)`, `sqlite_engine::open(` and `open_file_store(` in
//! production code of the crates that serve the data folder
//! (`crates/storage`, `crates/wefton`) are refused unless the file is
//! listed, with a reason, in `xtask/data-dir-creates.txt`: first use,
//! setup and restore, or paths proven outside the data folder.
//!
//! Read-only database opens (`sqlite_engine::open(` with `, false` on the
//! same line) make nothing and are not counted. Test code is not scanned:
//! `tests/` directories, file names containing `test`, files only included
//! through `#[path]` from test code, and inline `#[cfg(test)]` modules.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Crates that serve the data folder, relative to the workspace root.
const SCOPED: [&str; 2] = ["crates/storage", "crates/wefton"];

/// `<path> <count> <reason>` per line.
pub(super) fn allowed(list: &str) -> BTreeMap<&str, usize> {
    list.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let path = words.next()?;
            let count = words.next()?.parse().ok()?;
            words.next().map(|_| (path, count))
        })
        .collect()
}

pub(super) fn sources(folder: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" && name != "bin" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.contains("test") {
            out.push(path);
        }
    }
}

/// Whether a test item opens at `at`: `#[test]` or `#[cfg(test...)]`,
/// then optional attribute lines, then `mod name {` or `fn ...`. Returns
/// the index of the `mod`/`fn` line.
fn test_item_at(lines: &[&str], at: usize) -> Option<usize> {
    let line = lines[at].trim_start();
    let is_test =
        line.starts_with("#[test") || (line.starts_with("#[cfg(") && line.contains("test"));
    if !is_test {
        return None;
    }
    let mut look = at + 1;
    while look < lines.len() && lines[look].trim_start().starts_with("#[") {
        look += 1;
    }
    let next = lines.get(look)?;
    let next = next
        .trim_start()
        .trim_start_matches("pub(crate) ")
        .trim_start_matches("pub ");
    if next.starts_with("mod ") && next.contains('{') && !next.contains(';') {
        return Some(look);
    }
    if next.starts_with("fn ") || next.starts_with("async fn ") {
        return Some(look);
    }
    None
}

/// Strips `//` line comments and `/* */` block comments from one line,
/// tracking string/char state well enough for brace matching. Returns the
/// code part and the brace delta. Raw strings keep their braces hidden;
/// an unbalanced line never hides a later one.
fn code_braces(line: &str, block: &mut usize, raw_hashes: &mut Option<usize>) -> (String, i32) {
    let mut code = String::with_capacity(line.len());
    let mut delta = 0i32;
    let mut chars = line.chars().peekable();
    let mut normal_string = false;
    let mut escaped = false;
    let mut character = false;
    while let Some(char) = chars.next() {
        if let Some(hashes) = *raw_hashes {
            code.push(char);
            if char == '"' {
                let mut tail = 0;
                while chars.peek() == Some(&'#') {
                    chars.next();
                    code.push('#');
                    tail += 1;
                }
                if tail == hashes {
                    *raw_hashes = None;
                }
            }
            continue;
        }
        if *block > 0 {
            if char == '/' && chars.peek() == Some(&'*') {
                chars.next();
                *block += 1;
            } else if char == '*' && chars.peek() == Some(&'/') {
                chars.next();
                *block -= 1;
            }
            continue;
        }
        if normal_string {
            code.push(char);
            if escaped {
                escaped = false;
            } else if char == '\\' {
                escaped = true;
            } else if char == '"' {
                normal_string = false;
            }
            continue;
        }
        if character {
            code.push(char);
            if escaped {
                escaped = false;
            } else if char == '\\' {
                escaped = true;
            } else if char == '\'' {
                character = false;
            }
            continue;
        }
        if char == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if char == '/' && chars.peek() == Some(&'*') {
            chars.next();
            *block += 1;
            continue;
        }
        if char == '"' {
            normal_string = true;
            code.push(char);
            continue;
        }
        if char == '\'' {
            // A lifetime (`&'a str`) or a loop label (`'done:`) opens no
            // char literal: only `'x'` and escapes do. A misread `'` would
            // eat a later `'` and hide the braces between them.
            let mut probe = chars.clone();
            let opens = match probe.next() {
                Some('\\') => true,
                Some(_) => probe.next() == Some('\''),
                None => false,
            };
            if opens {
                character = true;
            }
            code.push(char);
            continue;
        }
        if char == 'r' && matches!(chars.peek(), Some('#' | '"')) {
            let mut hashes = 0;
            let mut clone = chars.clone();
            while clone.peek() == Some(&'#') {
                clone.next();
                hashes += 1;
            }
            if clone.peek() == Some(&'"') {
                for _ in 0..hashes {
                    code.push(chars.next().unwrap_or('#'));
                }
                code.push(chars.next().unwrap_or('"'));
                code.push(char);
                *raw_hashes = Some(hashes);
                continue;
            }
        }
        if char == '{' {
            delta += 1;
        } else if char == '}' {
            delta -= 1;
        }
        code.push(char);
    }
    (code, delta)
}

/// The production lines of one file: inline `#[cfg(test)]` modules
/// removed, full-line comments dropped. An unclosed test module hides to
/// the end of the file, like the S6 scan.
pub(super) fn product_lines(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut skip: Option<i32> = None;
    let mut block = 0usize;
    let mut raw: Option<usize> = None;
    let mut index = 0;
    while index < lines.len() {
        if skip.is_none()
            && let Some(item_at) = test_item_at(&lines, index)
        {
            // Skip the attribute lines and the `mod`/`fn` line itself.
            // A function body opens at its first `{`; a `;` first means a
            // declaration with no body to skip.
            let is_fn = {
                let item = lines[item_at]
                    .trim_start()
                    .trim_start_matches("pub(crate) ")
                    .trim_start_matches("pub ");
                item.starts_with("fn ") || item.starts_with("async fn ")
            };
            while index <= item_at {
                let (_, delta) = code_braces(lines[index], &mut block, &mut raw);
                skip = Some(skip.unwrap_or(0) + delta);
                index += 1;
            }
            if is_fn && skip == Some(0) {
                loop {
                    if index >= lines.len() {
                        break;
                    }
                    let (code, delta) = code_braces(lines[index], &mut block, &mut raw);
                    skip = Some(skip.unwrap_or(0) + delta);
                    index += 1;
                    if code.contains('{') || code.contains(';') {
                        break;
                    }
                }
            }
            if skip.is_some_and(|depth| depth <= 0) {
                skip = None;
            }
            continue;
        }
        let line = lines[index];
        let (code, delta) = code_braces(line, &mut block, &mut raw);
        if let Some(depth) = &mut skip {
            *depth += delta;
            if *depth <= 0 {
                skip = None;
            }
        } else if !line.trim_start().starts_with("//") {
            out.push((index + 1, code));
        }
        index += 1;
    }
    out
}

/// Whether the file is only compiled as test code: every `#[path]`
/// declaration that resolves to it sits under `#[cfg(test)]` or in a
/// test-only file (one level: a `#[path]` from a file that is itself only
/// a test-only include is not followed). Files with no `#[path]`
/// declaration are production (implicit `mod`).
pub(super) fn test_only_include(path: &Path, crate_src: &Path) -> bool {
    let mut declared = false;
    let mut stack = vec![crate_src.to_path_buf()];
    let mut files = Vec::new();
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path();
            if candidate.is_dir() {
                stack.push(candidate);
            } else if candidate.extension().is_some_and(|ext| ext == "rs") {
                files.push(candidate);
            }
        }
    }
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("#[path") {
                continue;
            }
            let Some(quoted) = trimmed.split('"').nth(1) else {
                continue;
            };
            let Some(parent) = file.parent() else {
                continue;
            };
            let mut resolved = parent.join(quoted);
            let mut parts: Vec<String> = Vec::new();
            for part in resolved.components() {
                use std::path::Component as C;
                match part {
                    C::ParentDir => {
                        parts.pop();
                    }
                    C::CurDir => {}
                    other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
                }
            }
            resolved = PathBuf::from(parts.join(std::path::MAIN_SEPARATOR_STR));
            if resolved != *path {
                continue;
            }
            declared = true;
            let gated = (at.saturating_sub(3)..at).any(|above| {
                lines
                    .get(above)
                    .is_some_and(|line| line.contains("cfg") && line.contains("test"))
            });
            let declaring_test = file
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains("test"));
            if !gated && !declaring_test {
                return false;
            }
        }
    }
    declared
}

fn is_hit(code: &str) -> bool {
    if code.contains("create_dir_all") || code.contains(".recursive(true)") {
        return true;
    }
    if code.contains("sqlite_engine::open(") && !code.contains(", false") {
        return true;
    }
    if code.contains("open_file_store(") && !code.contains("fn open_file_store") {
        return true;
    }
    false
}

/// The production lines of one file that create below the data folder
/// outside the must-exist pin.
fn scan_file(text: &str) -> Vec<usize> {
    product_lines(text)
        .into_iter()
        .filter(|(_, code)| is_hit(code))
        .map(|(number, _)| number)
        .collect()
}

/// Returns the number of problems.
pub fn check(root: &Path, out: &mut dyn Write) -> usize {
    // Match #[path] includes the same way for --root . and the default root.
    let root = &std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    let list = std::fs::read_to_string(root.join("xtask/data-dir-creates.txt")).unwrap_or_default();
    let mut listed = allowed(&list);
    let mut files = Vec::new();
    for scoped in SCOPED {
        let src = root.join(scoped).join("src");
        sources(&src, &mut files);
    }
    files.sort();
    let mut failures = 0;
    for path in &files {
        let crate_src = path
            .ancestors()
            .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
            .unwrap_or(Path::new("."));
        if test_only_include(path, crate_src) {
            continue;
        }
        let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
        let name = name.replace('\\', "/");
        let limit = listed.remove(name.as_str()).unwrap_or(0);
        let Ok(text) = std::fs::read_to_string(path) else {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:1 S7 unreadable production source"
            );
            continue;
        };
        let hits = scan_file(&text);
        if hits.len() > limit {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:{} S7 {} folder creates below the data folder outside the must-exist pin, {limit} listed: route steady-state creates through DataDirPin::create_below, sqlite_engine::open_pinned or open_pinned_file_store, or list the file in xtask/data-dir-creates.txt with why it creates (lines {hits:?})",
                hits.first().copied().unwrap_or(1),
                hits.len(),
            );
        } else if hits.len() < limit {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:1 S7 stale allowlist: {limit} creates listed but {} found: keep xtask/data-dir-creates.txt exact (lines {hits:?})",
                hits.len(),
            );
        }
    }
    for name in listed.keys() {
        failures += 1;
        let _ = writeln!(
            out,
            "FAIL check-src {name}:1 S7 stale allowlist: no matching production source, remove the entry from xtask/data-dir-creates.txt"
        );
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_creates_are_counted_and_test_code_is_not() {
        let text = "fn a() {\n    std::fs::create_dir_all(p);\n    options.recursive(true);\n    sqlite_engine::open(d, t, true);\n    sqlite_engine::open(d, t, false);\n    open_file_store(opts);\n    open_pinned_file_store(&pin, opts);\n    pin.create_below(d);\n}\n#[cfg(test)]\nmod tests {\n    fn b() { std::fs::create_dir_all(q); }\n}\n";
        assert_eq!(scan_file(text), vec![2, 3, 4, 6]);
        assert!(!is_hit("pub fn open_file_store(o: O) -> S {"));
        assert_eq!(allowed("# c\na.rs 2 why\nb.rs 1\n").get("a.rs"), Some(&2));
        assert!(!allowed("b.rs 1\n").contains_key("b.rs"));
    }

    #[test]
    fn mid_file_test_module_hides_only_itself() {
        let text = "fn a() {\n    std::fs::create_dir_all(p);\n}\n#[cfg(test)]\nmod tests {\n    fn b() {\n        std::fs::create_dir_all(q);\n        let s = format!(\"{}\", 1);\n    }\n}\nfn c() {\n    std::fs::create_dir_all(r);\n}\n";
        assert_eq!(scan_file(text), vec![2, 12]);
    }

    #[test]
    fn top_level_test_fn_hides_only_itself() {
        let text = "fn a() {\n    std::fs::create_dir_all(p);\n}\n#[test]\nfn t() {\n    std::fs::create_dir_all(q);\n}\nfn c() {\n    std::fs::create_dir_all(r);\n}\n";
        assert_eq!(scan_file(text), vec![2, 9]);
    }

    #[test]
    fn full_line_comments_are_not_counted() {
        let text = "//! like `create_dir_all` except the root\nfn a() {\n    // sqlite_engine::open( is refused\n    std::fs::create_dir_all(p); // trailing mention create_dir_all\n}\n";
        assert_eq!(scan_file(text), vec![4]);
    }

    #[test]
    fn lifetimes_and_labels_do_not_hide_braces() {
        // A closure with a lifetime opens a block on its own line; the
        // test module must still hide to its own end, not past it.
        let text = "#[cfg(test)]\nmod t {\n    fn b() {\n        let f = |x: &'a str| {\n        };\n    }\n    fn c() { std::fs::create_dir_all(q); }\n}\nfn d() {\n    std::fs::create_dir_all(r);\n}\n";
        assert_eq!(scan_file(text), vec![10]);
        // A loop label and a char literal on one line: the block still counts.
        let text = "fn a() {\n    'done: loop {\n        let c = '{';\n        std::fs::create_dir_all(p);\n        break 'done;\n    }\n}\n";
        assert_eq!(scan_file(text), vec![4]);
    }
}
