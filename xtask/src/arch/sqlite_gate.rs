//! S8: one function writes a live database, and only it.
//! Every read/write SQLite open in production code is refused unless the file is
//! listed, with a reason, in `xtask/sqlite-writes.txt`: the live writer open
//! (`sqlite_engine::open_inner`) and the live-read open (`sqlite_engine::open_readonly`),
//! which SQLite itself keeps from writing via `query_only`, and scratch opens
//! of temp files that are never a live database (pre-upgrade copies, backup
//! snapshots, code-index generations).
//! Read-only opens (`SQLITE_OPEN_READ_ONLY`, `open_in_memory`) are not counted.
//! Test code is not scanned: `tests/` directories, file names containing `test`,
//! files only included through `#[path]` from test code, and inline `#[cfg(test)]`
//! modules.

use std::io::Write;
use std::path::Path;

fn is_hit(code: &str) -> bool {
    // `Connection::open(` defaults to read/write-create; `open_in_memory` and
    // `open_with_flags` do not match this prefix.
    if code.contains("Connection::open(") {
        return true;
    }
    if code.contains("SQLITE_OPEN_READ_WRITE") {
        return true;
    }
    false
}

/// The production lines of one file that open SQLite read/write.
fn scan_file(text: &str) -> Vec<usize> {
    super::data_dir_guard::product_lines(text)
        .into_iter()
        .filter(|(_, code)| is_hit(code))
        .map(|(number, _)| number)
        .collect()
}

/// Only admission and the three unpublished code-index builders can start
/// a raw immediate transaction. The library facade has no raw transaction API.
fn raw_immediate(code: &str) -> bool {
    code.contains("TransactionBehavior::Immediate") || code.contains("BEGIN IMMEDIATE")
}

const RAW_IMMEDIATE: &[(&str, &str)] = &[
    ("crates/storage/src/st_sqlite_engine.rs", "begin_write"),
    ("crates/code-index/src/builder.rs", "populate_entries"),
    (
        "crates/code-index/src/incremental.rs",
        "populate_full_bounded",
    ),
    (
        "crates/code-index/src/incremental_patch.rs",
        "patch_seeded_db_delta",
    ),
];

/// Returns the number of problems.
pub fn check(root: &Path, out: &mut dyn Write) -> usize {
    let list = std::fs::read_to_string(root.join("xtask/sqlite-writes.txt")).unwrap_or_default();
    let allowed = super::data_dir_guard::allowed(&list);
    let mut files = Vec::new();
    let crates = root.join("crates");
    if let Ok(entries) = std::fs::read_dir(&crates) {
        for entry in entries.flatten() {
            let src = entry.path().join("src");
            if src.is_dir() {
                super::data_dir_guard::sources(&src, &mut files);
            }
        }
    }
    files.sort();
    let mut failures = 0;
    for path in &files {
        let crate_src = path
            .ancestors()
            .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
            .unwrap_or(Path::new("."));
        if super::data_dir_guard::test_only_include(path, crate_src) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
        let name = name.replace('\\', "/");
        let mut function = "";
        let lines = super::data_dir_guard::product_lines(&text);
        for (number, code) in &lines {
            if let Some((_, signature)) = code.split_once("fn ")
                && let Some((name, _)) = signature.split_once('(')
            {
                function = name.trim();
            }
            if raw_immediate(code) && !RAW_IMMEDIATE.contains(&(name.as_str(), function)) {
                failures += 1;
                let _ = writeln!(
                    out,
                    "FAIL check-src {name}:{number} S8 raw SQLite write transaction in {function}; use sqlite_engine::begin_write"
                );
            }
        }
        let hits = scan_file(&text);
        let limit = allowed.get(name.as_str()).copied().unwrap_or(0);
        if hits.len() > limit {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:{} S8 {} read/write SQLite opens, {limit} listed: open live databases for writing only through the writer gate (sqlite_engine::open_inner / open_library_db_write), or list the file in xtask/sqlite-writes.txt with why it opens scratch (lines {hits:?})",
                hits.first().copied().unwrap_or(1),
                hits.len(),
            );
        } else if hits.len() < limit {
            failures += 1;
            let _ = writeln!(
                out,
                "FAIL check-src {name}:1 S8 stale allowlist: {limit} opens listed but {} found: keep xtask/sqlite-writes.txt exact (lines {hits:?})",
                hits.len(),
            );
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_read_write_opens_are_counted_and_test_code_is_not() {
        let text = "fn a() {\n    Connection::open(p);\n    rusqlite::Connection::open(&staged);\n    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE\n    Connection::open_in_memory();\n    OpenFlags::SQLITE_OPEN_READ_ONLY\n}\n#[cfg(test)]\nmod tests {\n    fn b() { Connection::open(q); }\n}\n";
        assert_eq!(scan_file(text), vec![2, 3, 4]);
        assert!(!is_hit("Connection::open_in_memory()"));
        assert!(!is_hit("Connection::open_with_flags(p, f)"));
    }

    #[test]
    fn raw_write_transactions_are_limited_to_admission_and_generations() {
        assert!(raw_immediate(r#"conn.execute_batch("BEGIN IMMEDIATE;")"#));
        assert!(raw_immediate(
            "Transaction::new_unchecked(db, TransactionBehavior::Immediate)"
        ));
        assert!(!raw_immediate(r#"conn.execute_batch("BEGIN DEFERRED;")"#));
        assert_eq!(
            RAW_IMMEDIATE
                .iter()
                .map(|(_, function)| *function)
                .collect::<Vec<_>>(),
            [
                "begin_write",
                "populate_entries",
                "populate_full_bounded",
                "patch_seeded_db_delta"
            ],
        );
    }
}
