use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const TEST_STUB_RUNTIME_ID: &[u8] = b"test.stub";
const TEST_STUB_MARKER: &[u8] = b"wefton-test-stub-v1-4d8f2a61c3e5";
// The git test door marker (`TEST_DIRECT_DOOR` in `wefton-process`): a
// `#[used]` static the door builds emit and release builds must not.
const DOOR_SENTINEL: &[u8] = b"wefton-test-direct-git-door-below-tempdir-v1";

/// Features enabled by the release build (`cargo build -p wefton --release
/// --features pdf`; the wefton package declares no default features). A
/// behaviour gate on any other feature is off in the shipped exe, so it must
/// either be fixed to the tested default or recorded in the allow-list file.
const RELEASE_FEATURES: [&str; 1] = ["pdf"];
const ALLOWLIST_FILE: &str = "xtask/release-behaviour-allowlist.json";
const MAX_FILES: usize = 10_000;
const MAX_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"))
}

fn release_binary(target: &Path) -> PathBuf {
    if cfg!(windows) {
        target.join("release").join("wefton.exe")
    } else {
        target.join("release").join("wefton")
    }
}

fn probe_bytes(bytes: &[u8]) -> bool {
    let hit = |needle: &[u8]| {
        bytes.len() >= needle.len() && bytes.windows(needle.len()).any(|w| w == needle)
    };
    !(hit(TEST_STUB_RUNTIME_ID) || hit(TEST_STUB_MARKER) || hit(DOOR_SENTINEL))
}

/// The probe reads through one bounded handle, never the whole file
/// unbounded: a 200 MB engine binary fits, anything bigger is refused.
const PROBE_MAX_BYTES: u64 = 512 * 1024 * 1024;

fn probe_file(path: &Path) -> Result<bool, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(PROBE_MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > PROBE_MAX_BYTES {
        return Err(format!("{} is over the probe cap", path.display()));
    }
    Ok(probe_bytes(&bytes))
}

fn usage() -> i32 {
    eprintln!(
        "check_release_usage: Usage: check-release-features [--root DIR] [--release-bin PATH] [--engine-bin PATH] / 用法：check-release-features [--root 目錄] [--release-bin 路徑] [--engine-bin 路徑]"
    );
    2
}

pub fn run(args: &[String]) -> i32 {
    let mut release_bin: Option<PathBuf> = None;
    let mut engine_bin: Option<PathBuf> = None;
    let mut root = workspace_root();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => root = value.into(),
                _ => return usage(),
            }
        } else if arg == "--release-bin" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => release_bin = Some(value.into()),
                _ => {
                    return usage();
                }
            }
        } else if arg == "--engine-bin" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => engine_bin = Some(value.into()),
                _ => {
                    return usage();
                }
            }
        } else {
            return usage();
        }
    }
    if release_bin.is_some() && engine_bin.is_some() {
        return usage();
    }
    // One binary to check: probe it for the test runtime identity and ask
    // it for its engine. The release packaging calls this form on the file
    // it packs; the tree legs below do not run for a single file.
    if let Some(path) = engine_bin {
        return check_engine_binary(&path);
    }
    let binary = match release_bin {
        Some(path) => path,
        None => {
            // Always build: only Cargo's own fingerprint validation can tell
            // whether the artifact matches these sources, features and
            // compiler configuration. A no-op rebuild is fast when fresh.
            let status = Command::new("cargo")
                .args([
                    "build",
                    "--frozen",
                    "-p",
                    "wefton",
                    "--release",
                    "--features",
                    "pdf",
                ])
                .current_dir(&root)
                .status();
            match status {
                Ok(status) if status.success() => release_binary(&target_dir(&root)),
                Ok(status) => return status.code().unwrap_or(1),
                Err(error) => {
                    eprintln!("check-release-features: cannot run cargo build: {error}");
                    return 1;
                }
            }
        }
    };
    let mut code = 0;
    match probe_file(&binary) {
        Ok(true) => {
            println!("STEP check-release-features PASS {}", binary.display());
        }
        Ok(false) => {
            eprintln!(
                "FAIL check-release-features {} carries the test runtime identity or the git test door",
                binary.display()
            );
            eprintln!(
                "FAIL check-release-features 該發佈二進位檔含有測試運行時識別或測試之門，不得發佈"
            );
            code = 1;
        }
        Err(error) => {
            eprintln!("FAIL check-release-features {error}");
            code = 1;
        }
    }
    if scan_behaviour(&root) != 0 {
        code = 1;
    }
    if scan_test_env(&root) != 0 {
        code = 1;
    }
    if scan_test_door_wiring(&root) != 0 {
        code = 1;
    }
    // The engine binary is checked where it is packed, not built here: the
    // packaging calls `check-release-features --engine-bin` on the file it
    // packs. This leg never builds an engine by itself.
    println!(
        "STEP check-release-features SKIP engine binary (the packaging checks the shipped program with --engine-bin)"
    );
    code
}

/// The shipped program, checked as a file: probe it for the test runtime
/// identity, and ask it for its engine.
fn check_engine_binary(binary: &Path) -> i32 {
    match probe_file(binary) {
        Ok(true) => {}
        Ok(false) => {
            eprintln!(
                "FAIL check-release-features {} carries the test runtime identity or the git test door",
                binary.display()
            );
            eprintln!(
                "FAIL check-release-features 該引擎二進位檔含有測試運行時識別或測試之門，不得發佈"
            );
            return 1;
        }
        Err(error) => {
            eprintln!("FAIL check-release-features {error}");
            return 1;
        }
    }
    match ask_engine_version(binary) {
        Ok(()) => {
            println!(
                "STEP check-release-features PASS engine {}",
                binary.display()
            );
            0
        }
        Err(error) => {
            eprintln!("FAIL check-release-features {error}");
            1
        }
    }
}

/// Ask the engine program for its engine: `wefton version` must name the
/// linked engine, proving this is the shipped program and not the
/// main-workspace binary passed by mistake.
fn ask_engine_version(binary: &Path) -> Result<(), String> {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    let result = run_bounded(BoundedSpec {
        program: binary.display().to_string(),
        args: vec!["version".to_string()],
        env: std::env::vars().collect(),
        cwd: binary
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_owned(),
        stdin: BoundedStdin::Null,
        timeout: std::time::Duration::from_secs(120),
        cleanup: std::time::Duration::from_secs(10),
        max_output: 65536,
        stdout_cap: 32768,
        stderr_cap: 32768,
        appcontainer_sid: None,
    });
    if result.timed_out {
        return Err(format!("{} version timed out after 120s", binary.display()));
    }
    let ok = result.exit.is_some_and(|status| status.success());
    if !ok {
        return Err(format!(
            "{} version exited {}",
            binary.display(),
            result.exit.map(|s| s.to_string()).unwrap_or_default()
        ));
    }
    let out = String::from_utf8_lossy(&result.stdout);
    if out.contains("browser obscura") {
        Ok(())
    } else {
        Err(format!(
            "{} is not the engine program (`wefton version` lacks the linked engine)",
            binary.display()
        ))
    }
}

struct AllowEntry {
    path: String,
    feature: String,
}

fn load_allowlist(root: &Path) -> Result<Vec<AllowEntry>, String> {
    let path = root.join(ALLOWLIST_FILE);
    let allow_path = path.display();
    let bytes =
        std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let items = value
        .as_array()
        .ok_or_else(|| format!("{} must hold a JSON array", path.display()))?;
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let entry_path = item
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{allow_path} entry lacks a string path"))?;
        let feature = item
            .get("feature")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{allow_path} entry lacks a string feature"))?;
        let reason = item
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if reason.trim().is_empty() {
            return Err(format!(
                "{allow_path} entry for {entry_path} feature {feature} lacks a reason"
            ));
        }
        entries.push(AllowEntry {
            path: entry_path.to_owned(),
            feature: feature.to_owned(),
        });
    }
    Ok(entries)
}

fn scan_behaviour(root: &Path) -> i32 {
    scan_behaviour_to(root, &mut std::io::stdout())
}

fn scan_behaviour_to(root: &Path, out: &mut dyn Write) -> i32 {
    let allowlist = match load_allowlist(root) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-features {error}");
            let _ = writeln!(
                out,
                "FAIL check-release-features 缺少發佈行為 allow-list 檔案，不得放行 / missing release-behaviour allow-list"
            );
            return 1;
        }
    };
    let mut files = Vec::new();
    collect_rs(&root.join("crates"), &mut files, MAX_FILES);
    // The shipped program is the engine binary: its own sources get
    // the same gates as the main workspace (the vendored engine
    // crates under vendor/ are third-party code and stay out).
    collect_rs_files(&root.join("engine").join("src"), &mut files, MAX_FILES);
    let mut violations: Vec<String> = Vec::new();
    let mut used = vec![false; allowlist.len()];
    for path in &files {
        let Ok(text) = read_bounded(path, MAX_BYTES_PER_FILE) else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, feature) in violations_in(&rel, &text) {
            if RELEASE_FEATURES.contains(&feature.as_str()) {
                continue;
            }
            if let Some(at) = allowlist
                .iter()
                .position(|entry| entry.path == rel && entry.feature == feature)
            {
                used[at] = true;
                continue;
            }
            violations.push(format!(
                "{rel}:{line_no}: gates runtime behaviour on feature \"{feature}\", not in the release set (pdf)"
            ));
        }
    }
    // An allow-list entry whose file no longer holds the gate is an
    // error: otherwise removing a gate (and compiling the seam into
    // release builds) stays green, and stale entries pile up unnoticed.
    for (entry, used) in allowlist.iter().zip(&used) {
        if !used {
            violations.push(format!(
                "stale allow-list entry: {} no longer gates runtime behaviour on feature \"{}\"; remove it from {ALLOWLIST_FILE}",
                entry.path, entry.feature
            ));
        }
    }
    if violations.is_empty() {
        let _ = writeln!(
            out,
            "STEP check-release-features PASS behaviour gates ({} files, {} allow-listed)",
            files.len(),
            allowlist.len()
        );
        0
    } else {
        for violation in &violations {
            let _ = writeln!(out, "FAIL check-release-features {violation}");
        }
        let _ = writeln!(
            out,
            "FAIL check-release-features {} behaviour gate(s) on non-release features; fix the default or record them in {ALLOWLIST_FILE}",
            violations.len()
        );
        let _ = writeln!(
            out,
            "FAIL check-release-features 發現 {} 個非發佈特徵的行為門控；請修正預設值或記入 {ALLOWLIST_FILE} / fix the default or record an exception",
            violations.len()
        );
        1
    }
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    if out.len() >= cap {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= cap {
            return;
        }
        if path.is_dir() {
            let in_src = path.file_name().is_some_and(|n| n == "src");
            if in_src {
                collect_rs_files(&path, out, cap);
            } else {
                collect_rs(&path, out, cap);
            }
        }
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    if out.len() >= cap {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= cap {
            return;
        }
        if path.is_dir() {
            collect_rs_files(&path, out, cap);
        } else if path.extension().is_some_and(|e| e == "rs") && !is_test_only_file(&path) {
            out.push(path);
        }
    }
}

/// Test-only sources live in `*_tests.rs` / `tests.rs` files or under a
/// `tests` directory by repo convention; they never ship in the release exe.
fn is_test_only_file(path: &Path) -> bool {
    if path.components().any(|part| part.as_os_str() == "tests") {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

fn read_bounded(path: &Path, cap: u64) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(cap + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(std::io::Error::other("file exceeds scan cap"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// True when `rest` opens a raw string: an optional `b`, then `r`, then zero
/// or more `#`, then `"`. A bare identifier starting with `r` never matches
/// because the character after `r` must be `#` or `"`.
fn is_raw_string_start(rest: &[u8]) -> bool {
    let mut h = 0;
    if rest.first() == Some(&b'b') && rest.get(1) == Some(&b'r') {
        h = 1;
    }
    if rest.get(h) != Some(&b'r') {
        return false;
    }
    h += 1;
    while rest.get(h) == Some(&b'#') {
        h += 1;
    }
    rest.get(h) == Some(&b'"')
}

/// Blank string literals, character literals and comments so brace and cfg
/// scans see only real code. Handles `\"` escapes, raw strings (`r"..."`,
/// `r#"..."#`) and `//` / `/* ... */` comments; `in_block` threads a
/// multi-line block comment across lines.
fn skeleton(line: &str, in_block: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if *in_block {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                *in_block = false;
                i += 2;
            } else {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        let rest = &bytes[i..];
        if rest.starts_with(b"//") {
            break;
        }
        if rest.starts_with(b"/*") {
            *in_block = true;
            out.push_str("  ");
            i += 2;
            continue;
        }
        if is_raw_string_start(rest) {
            let mut h = i;
            if bytes[h] == b'b' {
                h += 1;
            }
            h += 1;
            let mut hashes = 0;
            while bytes.get(h) == Some(&b'#') {
                hashes += 1;
                h += 1;
            }
            h += 1;
            let mut j = h;
            while j < bytes.len()
                && !(bytes[j] == b'"'
                    && bytes
                        .get(j + 1..j + 1 + hashes)
                        .is_some_and(|tail| tail.iter().all(|c| *c == b'#')))
            {
                j += 1;
            }
            let end = (j + 1 + hashes).min(bytes.len());
            out.push_str(&" ".repeat(end - i));
            i = end;
            continue;
        }
        match bytes[i] {
            b'"' => {
                let mut j = i + 1;
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'"' {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                out.push_str(&" ".repeat(j - i));
                i = j;
            }
            b'\'' => {
                let is_char =
                    bytes.get(i + 1) == Some(&b'\\') || (bytes.get(i + 2) == Some(&b'\''));
                if is_char {
                    let mut j = i + 1;
                    while j < bytes.len() {
                        if bytes[j] == b'\\' {
                            j += 2;
                            continue;
                        }
                        if bytes[j] == b'\'' {
                            j += 1;
                            break;
                        }
                        j += 1;
                    }
                    out.push_str(&" ".repeat(j - i));
                    i = j;
                } else {
                    out.push('\'');
                    i += 1;
                }
            }
            _ => {
                out.push(bytes[i] as char);
                i += 1;
            }
        }
    }
    out
}

/// True when the (string-stripped) cfg line gates on `test` in a positive
/// position, as in `#[cfg(test)]` or `#[cfg(all(test, ...))]`. A `test`
/// under `not(...)` gates production code, and under `any(...)` gates a
/// disjunction that includes production, so neither skips the item: the
/// release scan must still see it. A quoted `test-runtime` feature name is
/// not a predicate (see `strip_strings`). Malformed predicates stay
/// checked (false): for a release gate, checking too much is safe.
fn is_test_cfg(line: &str) -> bool {
    requires_test_cfg(line, false)
}

fn is_test_runtime_cfg(line: &str) -> bool {
    requires_test_cfg(line, true)
}

fn requires_test_cfg(line: &str, include_test_runtime: bool) -> bool {
    if !(line.contains("cfg") && line.contains("test")) {
        return false;
    }
    let bytes = line.as_bytes();
    let mut at = 0;
    while at + 3 <= bytes.len() {
        if &bytes[at..at + 3] == b"cfg" {
            let before = at.checked_sub(1).map(|i| bytes[i]);
            if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
                at += 3;
                continue;
            }
            let mut i = at + 3;
            // A longer `cfg...` ident (`cfg_attr`, ...) never gates the
            // item itself: skip its whole group, so the `cfg(test)`
            // inside `#[cfg_attr(unix, cfg(test))]` is not mistaken for
            // a gate. Skipping stays checked (false), the safe side.
            if bytes
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'(') {
                    at = skip_balanced(&line[i..]).map_or(bytes.len(), |end| i + end);
                    continue;
                }
                at = i;
                continue;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if bytes.get(i) == Some(&b'(') {
                // Several `#[cfg]` on one line conjoin: any arm that
                // requires `test` gates the item.
                if cfg_group_requires_test(&line[i..], include_test_runtime) {
                    return true;
                }
            }
        }
        at += 1;
    }
    false
}

/// Bytes past the end of the balanced group starting at `from_paren`
/// (which holds the opening paren), or `None` when unbalanced.
fn skip_balanced(from_paren: &str) -> Option<usize> {
    let bytes = from_paren.as_bytes();
    let mut depth = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

/// True when the first paren group requires `test`.
fn cfg_group_requires_test(from_paren: &str, include_test_runtime: bool) -> bool {
    let bytes = from_paren.as_bytes();
    let mut depth = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return PredicateParser {
                    bytes: &bytes[1..i],
                    pos: 0,
                    include_test_runtime,
                }
                .parse();
            }
        }
    }
    false
}

struct PredicateParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    include_test_runtime: bool,
}

impl PredicateParser<'_> {
    fn parse(&mut self) -> bool {
        self.skip_space();
        let name = self.ident();
        self.skip_space();
        if !self.eat(b'(') {
            // Keys like `target_os`/`feature` carry `= value`.
            self.skip_space();
            if self.eat(b'=') {
                self.skip_space();
                let start = self.pos;
                self.skip_value();
                return self.include_test_runtime
                    && name == "feature"
                    && &self.bytes[start..self.pos] == b"\"test-runtime\"";
            }
            return name == "test";
        }
        let mut args = Vec::new();
        loop {
            self.skip_space();
            if self.eat(b')') {
                break;
            }
            if self.pos >= self.bytes.len() {
                return false;
            }
            args.push(self.parse());
            self.skip_space();
            if !self.eat(b',') {
                if !self.eat(b')') {
                    return false;
                }
                break;
            }
        }
        match name.as_str() {
            // Anything under `not` counts as production-gated, even a
            // double negation: staying checked is the safe direction.
            "not" => false,
            "all" => args.iter().any(|arg| *arg),
            "any" => !args.is_empty() && args.iter().all(|arg| *arg),
            _ => false,
        }
    }

    fn skip_space(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn skip_value(&mut self) {
        if self.eat(b'"') {
            while self.pos < self.bytes.len() && self.bytes[self.pos] != b'"' {
                self.pos += 1;
            }
            self.eat(b'"');
            return;
        }
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric()
                || matches!(self.bytes[self.pos], b'_' | b'-' | b'.'))
        {
            self.pos += 1;
        }
    }

    fn ident(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric() || self.bytes[self.pos] == b'_')
        {
            self.pos += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .unwrap_or("")
            .to_owned()
    }

    fn eat(&mut self, want: u8) -> bool {
        if self.bytes.get(self.pos) == Some(&want) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

/// True when the line carries `word` as a standalone cfg predicate: word
/// characters (alphanumeric, `_`, `-`) on neither side. A quoted
/// `test-runtime` feature name is not a predicate (see `strip_strings`).
fn has_cfg_word(line: &str, word: &str) -> bool {
    let bytes = line.as_bytes();
    let target = word.as_bytes();
    let mut i = 0;
    while i + target.len() <= bytes.len() {
        if &bytes[i..i + target.len()] == target {
            let before = i.checked_sub(1).map(|j| bytes[j]);
            let after = bytes.get(i + target.len()).copied();
            let word_char = |b: Option<u8>| {
                b.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            };
            // `not(test)` is the opposite: that code does ship.
            let negated = line[..i].trim_end().ends_with("not(");
            if !word_char(before) && !word_char(after) && !negated {
                return true;
            }
            i += target.len();
        } else {
            i += 1;
        }
    }
    false
}

/// True when the (string-stripped) line carries a standalone
/// `debug_assertions` cfg predicate, as in `#[cfg(debug_assertions)]` or
/// `#[cfg(all(windows, debug_assertions))]`. Such code is compiled out of
/// release builds, so its test-env reads never ship.
fn is_debug_cfg(line: &str) -> bool {
    if !(line.contains("cfg") && line.contains("debug_assertions")) {
        return false;
    }
    has_cfg_word(line, "debug_assertions")
}

/// Join a multi-line `#[...]` attribute into one logical line so a feature
/// written on its own line is still tied to its cfg.
fn paren_balance(line: &str) -> i32 {
    line.matches('(').count() as i32 + line.matches('[').count() as i32
        - line.matches(')').count() as i32
        - line.matches(']').count() as i32
}

/// Join a multi-line cfg into one logical line so a feature written on its
/// own line is still tied to its cfg, whether the cfg is an attribute or a
/// `cfg!` value in code. A chunk starts only on a line that already mentions
/// cfg, so ordinary multi-line code is never merged.
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut joined = Vec::new();
    let mut pending: Option<(usize, String, i32)> = None;
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        let code = skeleton(line, &mut false);
        match pending.take() {
            Some((start, mut acc, mut depth)) => {
                acc.push('\n');
                acc.push_str(line);
                depth += paren_balance(&code);
                if depth <= 0 {
                    joined.push((start, acc));
                } else {
                    pending = Some((start, acc, depth));
                }
            }
            None => {
                if code.contains("cfg") && paren_balance(&code) > 0 {
                    pending = Some((line_no, line.to_owned(), paren_balance(&code)));
                } else {
                    joined.push((line_no, line.to_owned()));
                }
            }
        }
    }
    if let Some((start, acc, _)) = pending {
        joined.push((start, acc));
    }
    joined
}

/// Returns (1-based line number, feature name) for each behaviour gate on a
/// feature, skipping `#[cfg(test)]` regions and test-only cfg lines.
fn violations_in(_rel: &str, text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut test_brace_balance: Option<i64> = None;
    let mut pending_test = false;
    let mut in_block = false;
    let mut feature_lexer = FeatureLexer::default();
    for (line_no, line) in logical_lines(text) {
        let features = feature_names(&line, &mut feature_lexer);
        let stripped = skeleton(&line, &mut in_block);
        let trimmed = stripped.trim();
        if trimmed.starts_with('#') && trimmed.contains("cfg") && is_test_cfg(&stripped) {
            pending_test = true;
        }
        // Track `#[cfg(test)]` regions on every line: a braced item (module,
        // fn body, struct) is skipped to its closing brace; a braceless item
        // (statement, `mod x;`, signature) is the one line; blank lines,
        // comments and further attributes keep waiting for the item.
        if pending_test || test_brace_balance.is_some() {
            let delta = stripped.matches('{').count() as i64 - stripped.matches('}').count() as i64;
            if pending_test
                && test_brace_balance.is_none()
                && delta <= 0
                && !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !trimmed.starts_with('/')
            {
                pending_test = false;
                continue;
            }
            match test_brace_balance {
                None => {
                    if delta > 0 {
                        test_brace_balance = Some(delta);
                        pending_test = false;
                    }
                }
                Some(balance) => {
                    let next = balance + delta;
                    if next <= 0 {
                        test_brace_balance = None;
                        pending_test = false;
                    } else {
                        test_brace_balance = Some(next);
                    }
                }
            }
            if test_brace_balance.is_some() || pending_test {
                continue;
            }
        }
        if !stripped.contains("cfg") {
            continue;
        }
        for feature in features {
            found.push((line_no, feature));
        }
    }
    found
}

// Carry lexical state across logical lines: Rust strings and nested block
// comments can span them. Only a feature inside an actual cfg group counts.
#[derive(Default)]
struct FeatureLexer {
    comment_depth: usize,
    raw_hashes: Option<usize>,
    quoted: bool,
    paren_depth: usize,
    cfg_depth: Option<usize>,
}

fn feature_names(line: &str, lexer: &mut FeatureLexer) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut names = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(hashes) = lexer.raw_hashes {
            if bytes[i] == b'"'
                && bytes
                    .get(i + 1..i + 1 + hashes)
                    .is_some_and(|tail| tail.iter().all(|c| *c == b'#'))
            {
                lexer.raw_hashes = None;
                i += 1 + hashes;
            } else {
                i += 1;
            }
            continue;
        }
        if lexer.quoted {
            if bytes[i] == b'\\' {
                i = (i + 2).min(bytes.len());
            } else if bytes[i] == b'"' {
                lexer.quoted = false;
                i += 1;
            } else {
                i += 1;
            }
            continue;
        }
        if lexer.comment_depth > 0 {
            if bytes[i..].starts_with(b"/*") {
                lexer.comment_depth += 1;
                i += 2;
            } else if bytes[i..].starts_with(b"*/") {
                lexer.comment_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            lexer.comment_depth = 1;
            i += 2;
            continue;
        }
        if is_raw_string_start(&bytes[i..]) {
            let mut j = i + usize::from(bytes[i] == b'b') + 1;
            let mut hashes = 0;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            lexer.raw_hashes = Some(hashes);
            i = j + 1;
            continue;
        }
        if bytes[i] == b'"' {
            lexer.quoted = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'\''
            && (bytes.get(i + 1) == Some(&b'\\') || bytes.get(i + 2) == Some(&b'\''))
        {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'(' {
            lexer.paren_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b')' {
            if lexer.cfg_depth == Some(lexer.paren_depth) {
                lexer.cfg_depth = None;
            }
            lexer.paren_depth = lexer.paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &bytes[start..i];
            if (ident == b"cfg" || ident == b"cfg_attr") && lexer.cfg_depth.is_none() {
                let mut j = i;
                while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'!') {
                    j += 1;
                }
                while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'(') {
                    lexer.cfg_depth = Some(lexer.paren_depth + 1);
                }
                continue;
            }
            if ident != b"feature" || lexer.cfg_depth.is_none() {
                continue;
            }
            let mut j = i;
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                j += 1;
            }
            if bytes.get(j) != Some(&b'=') {
                continue;
            }
            j += 1;
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                j += 1;
            }
            if bytes.get(j) != Some(&b'"') {
                continue;
            }
            let start = j + 1;
            j = start;
            while j < bytes.len() && bytes[j] != b'"' && bytes[j] != b'\\' {
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                if let Ok(name) = std::str::from_utf8(&bytes[start..j]) {
                    names.push(name.to_owned());
                }
                i = j + 1;
            }
            continue;
        }
        i += 1;
    }
    names
}

/// Allow-list for `WEFTON_TEST_` reads that stay outside test code and the
/// test-runtime feature: debug-only hooks, each compiled out of release
/// builds. Every entry names the exact variable so a new name still fails.
const TEST_ENV_ALLOWLIST_FILE: &str = "xtask/test-env-allowlist.json";
const TEST_ENV_PREFIX: &str = "WEFTON_TEST_";

struct TestEnvAllowEntry {
    path: String,
    name: String,
}

fn load_test_env_allowlist(root: &Path) -> Result<Vec<TestEnvAllowEntry>, String> {
    let path = root.join(TEST_ENV_ALLOWLIST_FILE);
    let bytes =
        std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let items = value
        .as_array()
        .ok_or_else(|| format!("{} must hold a JSON array", path.display()))?;
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let entry_path = item
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{} entry lacks a string path", path.display()))?;
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{} entry lacks a string name", path.display()))?;
        let reason = item
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if reason.trim().is_empty() {
            return Err(format!(
                "{} entry for {entry_path} {name} lacks a reason",
                path.display()
            ));
        }
        entries.push(TestEnvAllowEntry {
            path: entry_path.to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(entries)
}

/// Manifests whose wiring may switch the git test door on: the workspace
/// root, every member manifest, and the engine manifest.
fn door_manifests(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![
        root.join("Cargo.toml"),
        root.join("xtask/Cargo.toml"),
        root.join("engine/Cargo.toml"),
    ];
    if let Ok(dirs) = std::fs::read_dir(root.join("crates")) {
        let mut names: Vec<PathBuf> = dirs
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .collect();
        names.sort();
        for dir in names {
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file() {
                out.push(manifest);
            }
        }
    }
    out.into_iter().filter(|path| path.is_file()).collect()
}

/// Lines naming the `test-door` feature outside its two test-only homes:
/// dev-dependencies (plain or target-specific), which cargo resolves for
/// test builds and never for `cargo build --release`, and the feature's
/// own definition. (wefton-process's own integration tests get the door
/// through feature unification in combined test invocations; a package
/// cannot dev-depend on itself.) Comments never count; multi-line arrays
/// are joined, so a split spelling hides nothing.
/// One joined manifest line: the offending text when it names the
/// `test-door` feature outside its test-only homes.
fn door_logical_violation(section: &str, line: &str) -> Option<String> {
    let stripped = line.split('#').next().unwrap_or("").trim();
    if stripped.is_empty() || !stripped.contains("test-door") {
        return None;
    }
    if section == "dev-dependencies" || section.ends_with(".dev-dependencies") {
        return None;
    }
    let define = stripped
        .strip_prefix("test-door")
        .is_some_and(|rest| rest.trim_start().starts_with('='));
    if define {
        return None;
    }
    Some(stripped.to_string())
}

fn door_wiring_violations(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut pending = String::new();
    let mut depth = 0i32;
    for line in text.lines() {
        let bare = line.split('#').next().unwrap_or("");
        if depth == 0 {
            let head = bare.trim();
            if let Some(inner) = head
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                section = inner.to_string();
                continue;
            }
        }
        if depth == 0 && !bare.contains(['[', '{']) {
            out.extend(door_logical_violation(&section, line));
            continue;
        }
        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(line);
        depth += bare.chars().filter(|c| *c == '[' || *c == '{').count() as i32
            - bare.chars().filter(|c| *c == ']' || *c == '}').count() as i32;
        if depth <= 0 {
            depth = 0;
            let joined = std::mem::take(&mut pending);
            out.extend(door_logical_violation(&section, &joined));
        }
    }
    if !pending.is_empty() {
        out.extend(door_logical_violation(&section, &pending));
    }
    out
}

/// The git test door (`test-door` on wefton-process) may be switched on
/// only through dev-dependencies: cargo resolves those for test builds,
/// never for `cargo build --release`, so the shipped program cannot carry
/// the door. Anything else naming the feature fails.
fn scan_test_door_wiring(root: &Path) -> i32 {
    let mut failures = 0;
    let mut scanned = 0;
    for manifest in door_manifests(root) {
        let Ok(text) = read_bounded(&manifest, MAX_BYTES_PER_FILE) else {
            continue;
        };
        if !text.contains("test-door") {
            continue;
        }
        scanned += 1;
        let rel = manifest
            .strip_prefix(root)
            .unwrap_or(&manifest)
            .display()
            .to_string();
        for line in door_wiring_violations(&text) {
            eprintln!(
                "FAIL check-release-features {rel}: test-door switched on outside dev-dependencies: {line}"
            );
            failures += 1;
        }
    }
    if failures == 0 {
        println!(
            "PASS check-release-features test-door wiring test-only ({scanned} manifests name it)"
        );
    }
    i32::from(failures != 0)
}

fn scan_test_env(root: &Path) -> i32 {
    scan_test_env_to(root, &mut std::io::stdout())
}

fn scan_test_env_to(root: &Path, out: &mut dyn Write) -> i32 {
    let allowlist = match load_test_env_allowlist(root) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = writeln!(out, "FAIL check-release-features {error}");
            let _ = writeln!(
                out,
                "FAIL check-release-features 缺少測試環境變數 allow-list 檔案，不得放行 / missing test-env allow-list"
            );
            return 1;
        }
    };
    let mut files = Vec::new();
    collect_rs(&root.join("crates"), &mut files, MAX_FILES);
    // The shipped program is the engine binary: its own sources get
    // the same gates as the main workspace (the vendored engine
    // crates under vendor/ are third-party code and stay out).
    collect_rs_files(&root.join("engine").join("src"), &mut files, MAX_FILES);
    let gated = mod_gated_files(&files);
    let mut violations: Vec<String> = Vec::new();
    let mut named = 0usize;
    for path in &files {
        if gated.contains(path) {
            continue;
        }
        let Ok(text) = read_bounded(path, MAX_BYTES_PER_FILE) else {
            continue;
        };
        if !text.contains(TEST_ENV_PREFIX) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, name) in test_env_reads(&text) {
            if allowlist
                .iter()
                .any(|entry| entry.path == rel && entry.name == name)
            {
                named += 1;
                continue;
            }
            violations.push(format!(
                "{rel}:{line_no}: reads {name} outside test code and the test-runtime feature"
            ));
        }
    }
    if violations.is_empty() {
        let _ = writeln!(
            out,
            "STEP check-release-features PASS test-env ({} files, {} allow-listed)",
            files.len(),
            named
        );
        0
    } else {
        for violation in &violations {
            let _ = writeln!(out, "FAIL check-release-features {violation}");
        }
        let _ = writeln!(
            out,
            "FAIL check-release-features {} test-env read(s) outside test code and the test-runtime feature; gate them or record them in {TEST_ENV_ALLOWLIST_FILE}",
            violations.len()
        );
        let _ = writeln!(
            out,
            "FAIL check-release-features 發現 {} 個測試環境變數讀取不在測試程式碼與 test-runtime 特徵內；請加上門控或記入 {TEST_ENV_ALLOWLIST_FILE} / gate them or record an exception",
            violations.len()
        );
        1
    }
}

/// Files whose module declaration is itself test-gated (`#[cfg(test)]` or
/// `#[cfg(feature = "test-runtime")]` directly above the `mod`, with an
/// optional `#[path]` between): the whole file ships only under that gate,
/// so its test-env reads need no per-line gate. Maps both `#[path]` and
/// plain `mod name;` declarations.
fn mod_gated_files(files: &[PathBuf]) -> std::collections::BTreeSet<PathBuf> {
    use std::collections::BTreeSet;
    let known: BTreeSet<&Path> = files.iter().map(PathBuf::as_path).collect();
    let mut gated = BTreeSet::new();
    for path in files {
        let Ok(text) = read_bounded(path, MAX_BYTES_PER_FILE) else {
            continue;
        };
        let Some(dir) = path.parent() else {
            continue;
        };
        let mut pending: Vec<String> = Vec::new();
        let mut in_block = false;
        for line in text.lines() {
            let code = skeleton(line, &mut in_block);
            let trimmed = code.trim();
            if trimmed.starts_with('#') && trimmed.contains('[') {
                pending.push(line.to_owned());
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with("//!") || trimmed.starts_with("///") {
                continue;
            }
            if let Some(name) = mod_declaration_name(trimmed) {
                let target = mod_target(dir, &pending, &name);
                let gate = pending.iter().any(|attr| {
                    let stripped = skeleton(attr, &mut false);
                    is_test_cfg(&stripped)
                        || (stripped.contains("cfg")
                            && is_test_runtime_cfg(&strip_comments(attr, &mut false)))
                });
                if gate
                    && let Some(target) = target
                    && known.contains(target.as_path())
                {
                    gated.insert(target);
                }
            }
            pending.clear();
        }
    }
    gated
}

/// The module name of a `mod name;` declaration line, if that is all the
/// line holds besides visibility and whitespace.
fn mod_declaration_name(trimmed: &str) -> Option<String> {
    let rest = trimmed
        .strip_prefix("pub(crate) mod ")
        .or_else(|| trimmed.strip_prefix("pub(super) mod "))
        .or_else(|| trimmed.strip_prefix("pub mod "))
        .or_else(|| trimmed.strip_prefix("mod "))?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() || !rest[name.len()..].trim_start().starts_with(';') {
        return None;
    }
    Some(name)
}

/// The file a `mod` declaration names: the `#[path]` override when one is
/// in the pending attributes, else `name.rs` or `name/mod.rs` beside the
/// declaring file. Lexically normalized to match collected paths.
fn mod_target(dir: &Path, pending: &[String], name: &str) -> Option<PathBuf> {
    for attr in pending {
        if let Some(quoted) = attr.split("#[path").nth(1)
            && let Some(start) = quoted.find('"')
            && let Some(end) = quoted[start + 1..].find('"')
        {
            let override_path = &quoted[start + 1..start + 1 + end];
            return Some(normalize_lexical(&dir.join(override_path)));
        }
    }
    let flat = dir.join(format!("{name}.rs"));
    if flat.is_file() {
        return Some(normalize_lexical(&flat));
    }
    let nested = dir.join(name).join("mod.rs");
    if nested.is_file() {
        return Some(normalize_lexical(&nested));
    }
    None
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Strip `//` and `/* ... */` comments so only real code (and the string
/// literals a read names) is scanned. `in_block` threads a multi-line
/// block comment across lines.
fn strip_comments(line: &str, in_block: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if *in_block {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        let rest = &bytes[i..];
        if rest.starts_with(b"//") {
            break;
        }
        if rest.starts_with(b"/*") {
            *in_block = true;
            i += 2;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Returns (1-based line number, variable name) for each `WEFTON_TEST_`
/// read outside `#[cfg(test)]` / `#[test]` regions, outside
/// `#[cfg(feature = "test-runtime")]` regions, and outside
/// `#[cfg(debug_assertions)]` regions (compiled out of release builds).
/// Region tracking mirrors
/// [`violations_in`]: a braced item is skipped to its closing brace, a
/// braceless item is the one line — unless the gated statement continues
/// past it (an operator at the end, or one starting the next line, as in
/// a split `if a` / `&& b {` condition), in which case the gate stays
/// until the statement ends. A line ending in `;` always ends the gate,
/// and a following line starting with a closer never continues it, so an
/// ungated line is never swallowed.
fn test_env_reads(text: &str) -> Vec<(usize, String)> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Gate {
        Test,
        Feature,
        Debug,
    }
    let mut found = Vec::new();
    let mut brace_balance: Option<(Gate, i64)> = None;
    let mut pending: Option<Gate> = None;
    let mut in_block = false;
    let mut in_comment = false;
    let mut in_cfg_comment = false;
    let chunks = logical_lines(text);
    let mut index = 0;
    while index < chunks.len() {
        let (line_no, line) = &chunks[index];
        let line_no = *line_no;
        let stripped = skeleton(line, &mut in_block);
        let cfg_code = strip_comments(line, &mut in_cfg_comment);
        let trimmed = stripped.trim();
        if trimmed.starts_with('#') && trimmed.contains("cfg") {
            if is_test_cfg(&stripped) {
                pending = Some(Gate::Test);
            } else if is_test_runtime_cfg(&cfg_code) {
                pending = Some(Gate::Feature);
            } else if is_debug_cfg(&stripped) {
                pending = Some(Gate::Debug);
            }
        } else if trimmed.starts_with("#[test") {
            pending = Some(Gate::Test);
        }
        if pending.is_some() || brace_balance.is_some() {
            let delta = stripped.matches('{').count() as i64 - stripped.matches('}').count() as i64;
            if pending.is_some()
                && brace_balance.is_none()
                && delta <= 0
                && !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !trimmed.starts_with('/')
            {
                let next = chunks.get(index + 1).map(|(_, text)| text.as_str());
                if !statement_continues(trimmed, next) {
                    pending = None;
                }
                index += 1;
                continue;
            }
            match brace_balance {
                None => {
                    if delta > 0 {
                        brace_balance = Some((pending.unwrap_or(Gate::Test), delta));
                        pending = None;
                    }
                }
                Some((kind, balance)) => {
                    let next = balance + delta;
                    if next <= 0 {
                        brace_balance = None;
                        pending = None;
                    } else {
                        brace_balance = Some((kind, next));
                    }
                }
            }
            if brace_balance.is_some() || pending.is_some() {
                index += 1;
                continue;
            }
        }
        let code = strip_comments(line, &mut in_comment);
        for name in test_env_names(&code) {
            found.push((line_no, name));
        }
        index += 1;
    }
    found
}

/// Whether a braceless gated line's statement runs past it: an operator
/// at its end, or one starting the next chunk's first line. `;` ends the
/// statement outright; closers never continue one.
fn statement_continues(trimmed: &str, next: Option<&str>) -> bool {
    if trimmed.ends_with(';') {
        return false;
    }
    const ENDS: [&str; 17] = [
        "&&", "||", "(", "[", "=", "=>", ".", "?", "+", "-", "*", "/", "%", "|", "&", "!", ":",
    ];
    if ENDS.iter().any(|end| trimmed.ends_with(end)) {
        return true;
    }
    let Some(next) = next else {
        return false;
    };
    let first = next.lines().next().unwrap_or_default();
    let mut in_block = false;
    let trimmed = skeleton(first, &mut in_block);
    let trimmed = trimmed.trim();
    const STARTS: [&str; 14] = [
        "&&", "||", ".", "+", "-", "*", "/", "%", "=", "|", "&", "?", "{", ":",
    ];
    STARTS.iter().any(|start| trimmed.starts_with(start))
}

/// Every `WEFTON_TEST_*` variable name on one comment-free line.
fn test_env_names(line: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find(TEST_ENV_PREFIX) {
        let after = &rest[at + TEST_ENV_PREFIX.len()..];
        let len = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .map(|c| c.len_utf8())
            .sum::<usize>();
        if len == 0 {
            rest = after;
            continue;
        }
        names.push(format!("{TEST_ENV_PREFIX}{}", &after[..len]));
        rest = &after[len..];
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_probe_detects_test_identity_marker() {
        assert!(probe_bytes(b"production bytes without the identity"));
        assert!(!probe_bytes(
            &[
                b"prefix ".as_slice(),
                TEST_STUB_MARKER,
                b" suffix".as_slice()
            ]
            .concat()
        ));
        assert!(!probe_bytes(
            &[b"runtime ".as_slice(), TEST_STUB_RUNTIME_ID].concat()
        ));
        assert!(!probe_bytes(&[b"git ".as_slice(), DOOR_SENTINEL].concat()));
    }

    #[test]
    fn door_wiring_allows_dev_deps_and_definition() {
        let dev = "[dev-dependencies]\nwefton-process = { path = \"../process\", features = [\"test-door\"] }\n";
        assert!(door_wiring_violations(dev).is_empty());
        let target_dev = "[target.'cfg(windows)'.dev-dependencies]\nwefton-process = { path = \"../process\", features = [\"test-door\"] }\n";
        assert!(door_wiring_violations(target_dev).is_empty());
        let define = "[features]\ntest-door = []\n";
        assert!(door_wiring_violations(define).is_empty());
        let comment = "[features]\n# test-door stays out of here\nfoo = []\n";
        assert!(door_wiring_violations(comment).is_empty());
    }

    #[test]
    fn door_wiring_refuses_every_other_home() {
        let deps = "[dependencies]\nwefton-process = { path = \"../process\", features = [\"test-door\"] }\n";
        assert_eq!(door_wiring_violations(deps).len(), 1);
        let features = "[features]\nfoo = [\"wefton-process/test-door\"]\n";
        assert_eq!(door_wiring_violations(features).len(), 1);
        let split = "[features]\nfoo = [\n\"wefton-process/test-door\",\n]\n";
        assert_eq!(door_wiring_violations(split).len(), 1);
        let shipped_target = "[[bin]]\nname = \"tool\"\nrequired-features = [\"test-door\"]\n";
        assert_eq!(door_wiring_violations(shipped_target).len(), 1);
        let required = "[[test]]\nname = \"it\"\nrequired-features = [\"test-door\"]\n";
        assert_eq!(door_wiring_violations(required).len(), 1);
    }

    #[test]
    fn check_release_features_probes_named_binaries() {
        let dir = wefton_testkit::TempDir::new("wefton-check-release-features");
        let clean = dir.join("clean.bin");
        std::fs::write(&clean, b"production bytes without the identity").unwrap();
        assert_eq!(
            run(&[
                "--release-bin".into(),
                clean.to_str().expect("temp path").into()
            ]),
            0
        );
        let mut tainted = b"prefix ".to_vec();
        tainted.extend_from_slice(TEST_STUB_MARKER);
        let tainted_path = dir.join("tainted.bin");
        std::fs::write(&tainted_path, tainted).unwrap();
        assert_eq!(
            run(&[
                "--release-bin".into(),
                tainted_path.to_str().expect("temp path").into()
            ]),
            1
        );
    }

    #[test]
    fn behaviour_scan_lists_every_gated_feature() {
        // violations_in reports every gated feature; the release set and the
        // allow-list are applied by the caller (see scan_behaviour_to).
        let text = "    let live = cfg!(feature = \"stall-zero-a\");\n    let _ = cfg!(feature = \"pdf\");\n";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(
            found,
            vec![(1, "stall-zero-a".to_owned()), (2, "pdf".to_owned())]
        );
    }

    #[test]
    fn behaviour_scan_flags_multiline_cfg_attributes() {
        let text = "#[cfg(all(\n    target_os = \"linux\",\n    feature = \"stall-zero-a\"\n))]\nfn f() {}";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(found, vec![(1, "stall-zero-a".to_owned())]);
    }

    #[test]
    fn behaviour_scan_flags_code_level_multiline_cfg() {
        let text = "let transport = open_one_shot_transport(process, parent, manifest, options)?\n    .with_verified_progress(cfg!(all(\n        target_os = \"linux\",\n        feature = \"stall-zero-a\"\n    )));\nlet _ = cfg!(feature = \"stall-zero-b\");";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(
            found,
            vec![
                (2, "stall-zero-a".to_owned()),
                (6, "stall-zero-b".to_owned())
            ]
        );
    }

    #[test]
    fn behaviour_scan_ignores_braces_inside_strings() {
        let text = "#[cfg(test)]\nmod status_tests {\n    #[test]\n    fn f() {\n        let _ = format!(\"{{\\\"v\\\":{v},{}}}\", &r[1..]);\n    }\n}\nlet _ = cfg!(feature = \"stall-zero-a\");";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(found, vec![(8, "stall-zero-a".to_owned())]);
    }

    #[test]
    fn behaviour_scan_unsticks_after_braceless_test_item() {
        let text = "#[cfg(all(test, target_os = \"linux\"))]\nrecord_bound_row(&row);\nlet _ = cfg!(feature = \"stall-zero-a\");";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(found, vec![(3, "stall-zero-a".to_owned())]);
    }

    #[test]
    fn behaviour_scan_skips_test_cfgs_and_quoted_prose() {
        let unit = "#[cfg(test)]\nmod tests {\n    let _ = cfg!(feature = \"stall-zero-b\");\n}\nlet _ = cfg!(feature = \"stall-zero-b\");";
        let found = violations_in("crates/x/src/lib.rs", unit);
        assert_eq!(found, vec![(5, "stall-zero-b".to_owned())]);
        let all_test = "#[cfg(all(test, target_os = \"linux\"))]\nmod tests {\n    let _ = cfg!(feature = \"stall-zero-b\");\n}";
        assert!(violations_in("crates/x/src/lib.rs", all_test).is_empty());
        let prose = "// the test-runtime flag ships no code here\nlet _ = 1;";
        assert!(violations_in("crates/x/src/lib.rs", prose).is_empty());
    }

    #[test]
    fn test_cfg_gate_requires_a_positive_test() {
        for gated in [
            "#[cfg(test)]",
            "#[cfg(all(test, target_os))]",
            "#[cfg(all(test, target_os = \"linux\"))]",
            "#[cfg(all(not(windows), test))]",
            "#[cfg(any(test))]",
            "#[cfg(unix)] #[cfg(test)]",
        ] {
            assert!(is_test_cfg(gated), "{gated}");
        }
        for checked in [
            "#[cfg(not(test))]",
            "#[cfg(any(test, unix))]",
            "#[cfg(all(not(test), unix))]",
            "#[cfg(not(not(test)))]",
            "#[cfg_attr(test, allow(dead))]",
            "#[cfg_attr(unix, cfg(test))]",
            "#[cfg_attr(test, cfg(test))]",
            "#[cfg(feature)]",
        ] {
            assert!(!is_test_cfg(checked), "{checked}");
        }
    }

    #[test]
    fn behaviour_scan_sees_through_a_negated_test() {
        // `not(test)` gates production code: a feature gate inside stays
        // visible instead of skipped with the item.
        let text =
            "#[cfg(not(test))]\nmod prod {\n    let _ = cfg!(feature = \"stall-zero-a\");\n}";
        let found = violations_in("crates/x/src/lib.rs", text);
        assert_eq!(found, vec![(3, "stall-zero-a".to_owned())]);
    }

    #[test]
    fn behaviour_scan_reports_both_languages() {
        let dir = std::env::temp_dir().join(format!(
            "wefton-check-release-behaviour-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(dir.join("crates/x/src"));
        let _ = std::fs::create_dir_all(dir.join("xtask"));
        std::fs::write(dir.join("xtask/release-behaviour-allowlist.json"), b"[]").unwrap();
        std::fs::write(
            dir.join("crates/x/src/lib.rs"),
            b"pub fn f() -> bool { cfg!(feature = \"stall-zero-a\") }\n",
        )
        .unwrap();
        let mut sink: Vec<u8> = Vec::new();
        let code = scan_behaviour_to(&dir, &mut sink);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 1);
        let out = String::from_utf8(sink).unwrap();
        assert!(out.contains("fix the default"), "{out}");
        assert!(out.contains("非發佈特徵"), "{out}");
    }

    #[test]
    fn allowlist_exception_clears_a_listed_gate() {
        let dir =
            std::env::temp_dir().join(format!("wefton-check-release-allow-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("crates/x/src"));
        let _ = std::fs::create_dir_all(dir.join("xtask"));
        std::fs::write(
            dir.join("xtask/release-behaviour-allowlist.json"),
            br#"[{"path": "crates/x/src/lib.rs", "feature": "stall-zero-a", "reason": "fixture review"}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/x/src/lib.rs"),
            b"pub fn f() -> bool { cfg!(feature = \"stall-zero-a\") }\n",
        )
        .unwrap();
        let mut sink: Vec<u8> = Vec::new();
        let code = scan_behaviour_to(&dir, &mut sink);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&sink));
    }

    #[test]
    fn behaviour_scan_rejects_a_stale_allowlist_entry() {
        // The release-cleanliness proof for the review retry seam
        // (start_failure.rs) rests on its cfg gate being present: if the
        // gate is removed, the seam compiles into release builds. The scan
        // must fail on an allow-list entry whose file no longer holds the
        // gate; today it passes, so removing the gate stays green (and two
        // stale entries already sit in the real allow-list unnoticed).
        let dir =
            std::env::temp_dir().join(format!("wefton-check-release-stale-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("crates/x/src"));
        let _ = std::fs::create_dir_all(dir.join("xtask"));
        std::fs::write(
            dir.join("xtask/release-behaviour-allowlist.json"),
            br#"[{"path": "crates/x/src/lib.rs", "feature": "test-runtime", "reason": "fixture review"}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/x/src/lib.rs"),
            b"pub fn f(fields: &Fields) -> Option<u64> {\n    unsigned(fields, \"testStartRetryMs\")\n}\n",
        )
        .unwrap();
        let mut sink: Vec<u8> = Vec::new();
        let code = scan_behaviour_to(&dir, &mut sink);
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(
            code,
            0,
            "an allow-listed gate that is gone from the file must fail the scan: {}",
            String::from_utf8_lossy(&sink)
        );
    }

    #[test]
    fn workspace_tip_behaviour_gates_are_listed_or_released() {
        let mut sink: Vec<u8> = Vec::new();
        assert_eq!(
            scan_behaviour_to(&workspace_root(), &mut sink),
            0,
            "{}",
            String::from_utf8_lossy(&sink)
        );
    }

    #[test]
    fn test_env_scan_flags_ungated_reads() {
        let text = "pub const ENV: &str = \"WEFTON_TEST_SELF_EXECUTABLE\";\nfn f() {\n    let _ = std::env::var_os(\"WEFTON_TEST_FORCE_NO_LANDLOCK\");\n}\n";
        assert_eq!(
            test_env_reads(text),
            vec![
                (1, "WEFTON_TEST_SELF_EXECUTABLE".to_owned()),
                (3, "WEFTON_TEST_FORCE_NO_LANDLOCK".to_owned()),
            ]
        );
    }

    #[test]
    fn test_env_scan_skips_test_regions_and_comments() {
        let unit = "#[cfg(test)]\nmod tests {\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\n// WEFTON_TEST_B in a comment\n/* WEFTON_TEST_C\nstill a comment */\n/// WEFTON_TEST_D doc\nlet _ = std::env::var(\"WEFTON_TEST_E\"); // trailing WEFTON_TEST_F\n";
        assert_eq!(test_env_reads(unit), vec![(9, "WEFTON_TEST_E".to_owned())]);
        let attr_test = "#[test]\nfn f() {\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\nlet _ = std::env::var(\"WEFTON_TEST_B\");\n";
        assert_eq!(
            test_env_reads(attr_test),
            vec![(5, "WEFTON_TEST_B".to_owned())]
        );
    }

    #[test]
    fn test_env_scan_skips_feature_gated_items() {
        let gated = "#[cfg(feature = \"test-runtime\")]\nfn f() {\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\n#[cfg(any(test, feature = \"test-runtime\"))]\npub const ENV: &str = \"WEFTON_TEST_B\";\nlet _ = std::env::var(\"WEFTON_TEST_C\");\n";
        assert_eq!(test_env_reads(gated), vec![(7, "WEFTON_TEST_C".to_owned())]);
        // A braceless gated statement is one line: the read after it counts.
        let statement = "fn f() {\n    #[cfg(feature = \"test-runtime\")]\n    if std::env::var_os(\"WEFTON_TEST_A\").is_some() {\n        return;\n    }\n    let _ = std::env::var(\"WEFTON_TEST_B\");\n}\n";
        assert_eq!(
            test_env_reads(statement),
            vec![(6, "WEFTON_TEST_B".to_owned())]
        );
    }

    #[test]
    fn test_env_scan_skips_debug_assertion_gated_reads() {
        // A read under #[cfg(debug_assertions)] passes; the same read
        // without the gate fails.
        let gated = "#[cfg(debug_assertions)]\nfn hook() {\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\nlet _ = std::env::var(\"WEFTON_TEST_A\");\n";
        assert_eq!(test_env_reads(gated), vec![(5, "WEFTON_TEST_A".to_owned())]);
        // Statement-level gates (as in PromoteLockProbe::start) hide the
        // whole split condition; the read after the statement still counts.
        let statement = "fn start() {\n    #[cfg(debug_assertions)]\n    if let Some(dir) = std::env::var_os(\"WEFTON_TEST_A\")\n        .filter(|dir| !dir.is_empty())\n        .map(std::path::PathBuf::from)\n    && std::fs::write(dir.join(\"waiting\"), \"waiting\\n\").is_ok()\n    {\n        return;\n    }\n    let _ = std::env::var(\"WEFTON_TEST_B\");\n}\n";
        assert_eq!(
            test_env_reads(statement),
            vec![(10, "WEFTON_TEST_B".to_owned())]
        );
        // Combined predicates gate too.
        let combined = "#[cfg(all(windows, debug_assertions))]\nfn hook() {\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\n";
        assert!(test_env_reads(combined).is_empty());
        // The opposite gate is what a release build compiles.
        for shipped in ["debug_assertions", "test"] {
            let text = format!(
                "#[cfg(not({shipped}))]\nfn hook() {{\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}}\n"
            );
            assert_eq!(test_env_reads(&text), vec![(3, "WEFTON_TEST_A".to_owned())]);
        }
    }

    #[test]
    fn test_env_scan_follows_split_gated_statements() {
        // The gate covers the whole statement: a split `if a` / `&& b`
        // condition hides its reads, while the line after the statement
        // still counts.
        let split = "#[cfg(feature = \"test-runtime\")]\nlet x = if cond_a\n    && std::env::var(\"WEFTON_TEST_A\").is_ok()\n{\n    1\n} else {\n    2\n};\nlet _ = std::env::var(\"WEFTON_TEST_B\");\n";
        assert_eq!(test_env_reads(split), vec![(9, "WEFTON_TEST_B".to_owned())]);
        // A `;` ends the gate even before a block; a closer never
        // continues one.
        let shut = "fn f() {\n    #[cfg(test)]\n    helper();\n    let _ = std::env::var(\"WEFTON_TEST_A\");\n}\n";
        assert_eq!(test_env_reads(shut), vec![(4, "WEFTON_TEST_A".to_owned())]);
    }

    #[test]
    fn test_env_allowlist_clears_a_listed_pair_only() {
        let dir =
            std::env::temp_dir().join(format!("wefton-check-test-env-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("crates/x/src"));
        let _ = std::fs::create_dir_all(dir.join("xtask"));
        std::fs::write(dir.join("xtask/release-behaviour-allowlist.json"), b"[]").unwrap();
        std::fs::write(
            dir.join(TEST_ENV_ALLOWLIST_FILE),
            br#"[{"path": "crates/x/src/lib.rs", "name": "WEFTON_TEST_NAMED", "reason": "fixture review"}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/x/src/lib.rs"),
            b"let _ = std::env::var(\"WEFTON_TEST_NAMED\");\nlet _ = std::env::var(\"WEFTON_TEST_OTHER\");\n",
        )
        .unwrap();
        let mut sink: Vec<u8> = Vec::new();
        let code = scan_test_env_to(&dir, &mut sink);
        let out = String::from_utf8(sink).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("WEFTON_TEST_OTHER"), "{out}");
        assert!(!out.contains("WEFTON_TEST_NAMED"), "{out}");
    }

    #[test]
    fn test_env_scan_honours_gated_mod_declarations() {
        let dir =
            std::env::temp_dir().join(format!("wefton-check-test-env-mod-{}", std::process::id()));
        let src = dir.join("crates/x/src");
        let _ = std::fs::create_dir_all(src.join("win_process"));
        let _ = std::fs::create_dir_all(dir.join("xtask"));
        std::fs::write(dir.join("xtask/release-behaviour-allowlist.json"), b"[]").unwrap();
        std::fs::write(dir.join(TEST_ENV_ALLOWLIST_FILE), b"[]").unwrap();
        std::fs::write(
            src.join("lib.rs"),
            b"#[cfg(all(windows, feature = \"test-runtime\"))]\n#[path = \"win_process/boundary.rs\"]\nmod boundary;\n#[cfg(test)]\nmod tests;\nmod plain;\n",
        )
        .unwrap();
        std::fs::write(
            src.join("win_process/boundary.rs"),
            b"fn f() { std::env::var(\"WEFTON_TEST_GATED\"); }\n",
        )
        .unwrap();
        std::fs::write(src.join("tests.rs"), b"fn f() {}\n").unwrap();
        std::fs::write(
            src.join("plain.rs"),
            b"fn f() { std::env::var(\"WEFTON_TEST_PLAIN\"); }\n",
        )
        .unwrap();
        let mut files = Vec::new();
        collect_rs(&dir.join("crates"), &mut files, MAX_FILES);
        let gated = mod_gated_files(&files);
        assert!(
            gated.contains(&src.join("win_process/boundary.rs")),
            "gated: {gated:?}"
        );
        assert!(!gated.contains(&src.join("plain.rs")), "gated: {gated:?}");
        let mut sink: Vec<u8> = Vec::new();
        let code = scan_test_env_to(&dir, &mut sink);
        let out = String::from_utf8(sink).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("WEFTON_TEST_PLAIN"), "{out}");
        assert!(!out.contains("WEFTON_TEST_GATED"), "{out}");
    }

    #[test]
    fn workspace_tip_test_env_reads_are_gated_or_named() {
        let mut sink: Vec<u8> = Vec::new();
        assert_eq!(
            scan_test_env_to(&workspace_root(), &mut sink),
            0,
            "{}",
            String::from_utf8_lossy(&sink)
        );
    }
}
