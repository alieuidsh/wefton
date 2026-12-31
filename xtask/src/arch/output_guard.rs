//! S6: text that may hold foreign content leaves the program through one place,
//! `wefton_foundation::redact`. A plain print or stream is refused; a new direct
//! file write is refused until it is listed, with a reason, in
//! `xtask/output-writes.txt`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Printing and the process streams.
const PRINTS: [&str; 6] = [
    "println!(",
    "eprintln!(",
    "print!(",
    "eprint!(",
    "io::stdout()",
    "io::stderr()",
];
/// Direct file and pipe writes.
const WRITES: [&str; 4] = [
    "fs::write(",
    ".write_all(",
    "File::create",
    "OpenOptions::new(",
];
/// A line with one of these already goes through the scrubber, or writes nothing.
const CLEAN: [&str; 5] = [
    "RedactingWriter::new(",
    "scrub_bytes(",
    "IsTerminal::is_terminal(",
    "println_clean!(",
    "eprintln_clean!(",
];

fn found(line: &str, token: &str) -> bool {
    line.match_indices(token).any(|(at, _)| {
        // `println!(` must not match inside `eprintln!(` or a quoted name.
        !line[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '"')
            || token.starts_with('.')
    })
}

/// The product lines of one file: (number, line), up to the test module.
fn product_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let lines: Vec<&str> = text.lines().collect();
    let end = (0..lines.len())
        .find(|&i| {
            lines[i].starts_with("#[cfg(")
                && lines[i].contains("test")
                && lines.get(i + 1).is_some_and(|next| {
                    next.trim_start_matches("pub(crate) ")
                        .trim_start_matches("pub ")
                        .starts_with("mod ")
                })
        })
        .unwrap_or(lines.len());
    lines
        .into_iter()
        .take(end)
        .enumerate()
        .map(|(i, line)| (i + 1, line))
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
}

/// Plain prints (by line) and the number of direct writes of one file.
fn scan_file(text: &str) -> (Vec<usize>, usize) {
    let (mut prints, mut writes) = (Vec::new(), 0);
    let mut wrapped = false;
    for (number, line) in product_lines(text) {
        // The formatter may put the stream on the line after its wrapper.
        let after_wrapper = std::mem::replace(
            &mut wrapped,
            line.trim_end().ends_with("RedactingWriter::new("),
        );
        if after_wrapper || CLEAN.iter().any(|clean| line.contains(clean)) {
            continue;
        }
        if PRINTS.iter().any(|token| found(line, token)) {
            prints.push(number);
        }
        writes += usize::from(WRITES.iter().any(|token| found(line, token)));
    }
    (prints, writes)
}

/// `<path> <count> <reason>` per line; `prints:` before the path allows prints.
fn allowed(list: &str) -> BTreeMap<&str, usize> {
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

fn sources(folder: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            // Test programs under src/bin are not part of the product.
            if name != "tests" && name != "bin" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.contains("test") {
            out.push(path);
        }
    }
}

/// Returns the number of problems.
pub fn check(root: &Path, out: &mut dyn Write) -> usize {
    let list = std::fs::read_to_string(root.join("xtask/output-writes.txt")).unwrap_or_default();
    let allowed = allowed(&list);
    let mut files = Vec::new();
    let Ok(crates) = std::fs::read_dir(root.join("crates")) else {
        return 0;
    };
    for krate in crates.flatten() {
        if krate.file_name() != "testkit" {
            sources(&krate.path().join("src"), &mut files);
        }
    }
    files.sort();
    let mut failures = 0;
    for path in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
        let name = name.replace('\\', "/");
        let (prints, writes) = scan_file(&text);
        let print_key = format!("prints:{name}");
        if prints.len() > allowed.get(print_key.as_str()).copied().unwrap_or(0) {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:{} S6 plain print or stream: use eprintln_clean!, println_clean! or RedactingWriter (lines {prints:?})",
                prints[0]
            );
        }
        let limit = allowed.get(name.as_str()).copied().unwrap_or(0);
        if writes > limit {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:1 S6 {writes} direct writes, {limit} listed: write foreign text through redact::scrub_bytes, or list the file in xtask/output-writes.txt with why it is clean"
            );
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_print_or_write_is_counted_and_test_code_is_not() {
        let text = "fn a() {\n    eprintln!(\"x\");\n    std::fs::write(p, b);\n    wefton_foundation::eprintln_clean!(\"y\");\n    w.write_all(&scrub_bytes(b));\n}\n#[cfg(test)]\nmod tests {\n    fn b() { println!(); }\n}\n";
        assert_eq!(scan_file(text), (vec![2], 1));
        assert_eq!(allowed("# c\na.rs 2 why\nb.rs 1\n").get("a.rs"), Some(&2));
        assert!(!allowed("b.rs 1\n").contains_key("b.rs"));
    }
}
