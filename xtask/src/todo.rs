use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn run(args: &[String]) -> i32 {
    run_with(args, &mut std::io::stdout())
}

struct Opts {
    root: PathBuf,
    baseline: PathBuf,
    update: bool,
    allow_raise: bool,
}

fn default_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let usage = "Usage: check-todo [--root DIR] [--baseline FILE] [--update] [--allow-raise]";
    let mut root = default_root();
    let mut baseline: Option<PathBuf> = None;
    let mut update = false;
    let mut allow_raise = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" | "--baseline" => {
                let value = args.get(i + 1).filter(|v| !v.starts_with("--"));
                match value {
                    Some(v) if args[i] == "--root" => root = v.into(),
                    Some(v) => baseline = Some(v.into()),
                    None => return Err(usage.into()),
                }
                i += 2;
            }
            "--update" => {
                update = true;
                i += 1;
            }
            "--allow-raise" => {
                allow_raise = true;
                i += 1;
            }
            _ => return Err(usage.into()),
        }
    }
    if allow_raise && !update {
        return Err(usage.into());
    }
    let baseline = baseline.unwrap_or_else(|| root.join("xtask/todo-baseline.json"));
    Ok(Opts {
        root,
        baseline,
        update,
        allow_raise,
    })
}

fn package_name(dir: &Path) -> Result<Option<String>, String> {
    let manifest = dir.join("Cargo.toml");
    let text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", manifest.display())),
    };
    let mut in_package = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_package = t == "[package]";
            continue;
        }
        if in_package && t.starts_with("name") {
            let parsed = (|| {
                let rest = t.strip_prefix("name")?.trim_start();
                let value = rest.strip_prefix('=')?.trim();
                let value = value.split('#').next().unwrap_or("").trim();
                value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            })();
            return Ok(parsed.map(str::to_string));
        }
    }
    Ok(None)
}

struct CrateHits {
    key: String,
    hits: Vec<(String, usize)>,
}

fn walk_rs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| format!("cannot read entry in {}: {e}", dir.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        let md = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            walk_rs(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn is_test_file_name(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n == "tests.rs" || n.ends_with("_tests.rs")
    })
}

fn display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn ws_back(b: &[u8], mut j: usize) -> usize {
    while j > 0 && b[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    j
}

fn ends_with_word(b: &[u8], end: usize, word: &[u8]) -> bool {
    end >= word.len()
        && &b[end - word.len()..end] == word
        && (end == word.len() || !is_ident(b[end - word.len() - 1]))
}

fn strip_pub(b: &[u8], end: usize) -> usize {
    let mut j = ws_back(b, end);
    if j > 0 && b[j - 1] == b')' {
        let mut depth = 0usize;
        let mut k = j;
        while k > 0 {
            k -= 1;
            if b[k] == b')' {
                depth += 1;
            } else if b[k] == b'(' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if depth != 0 {
            return j;
        }
        j = ws_back(b, k);
    }
    if ends_with_word(b, j, b"pub") {
        j -= 3;
    }
    ws_back(b, j)
}

fn attr_open(b: &[u8], end: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut k = end;
    while k > 0 {
        k -= 1;
        if b[k] == b']' {
            depth += 1;
        } else if b[k] == b'[' {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

fn trim_cfg(b: &[u8]) -> &[u8] {
    let mut from = 0;
    let mut to = b.len();
    while from < to && b[from].is_ascii_whitespace() {
        from += 1;
    }
    while to > from && b[to - 1].is_ascii_whitespace() {
        to -= 1;
    }
    &b[from..to]
}

fn is_not_test(b: &[u8]) -> bool {
    let mut v = Vec::with_capacity(b.len());
    for &c in b {
        if !c.is_ascii_whitespace() {
            v.push(c);
        }
    }
    v == b"not(test)"
}

fn cfg_predicate_is_test_only(inner: &[u8]) -> bool {
    let inner = trim_cfg(inner);
    if inner == b"test" {
        return true;
    }
    if inner.len() > 5 && inner.starts_with(b"all") && !is_ident(inner[3]) {
        let mut k = 3;
        while k < inner.len() && inner[k].is_ascii_whitespace() {
            k += 1;
        }
        if k >= inner.len() || inner[k] != b'(' {
            return false;
        }
        let mut depth = 0usize;
        let mut close: Option<usize> = None;
        let mut m = k;
        while m < inner.len() {
            if inner[m] == b'(' {
                depth += 1;
            } else if inner[m] == b')' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(m);
                    break;
                }
            }
            m += 1;
        }
        let close = match close {
            Some(close) => close,
            None => return false,
        };
        if !trim_cfg(&inner[close + 1..]).is_empty() {
            return false;
        }
        let args = &inner[k + 1..close];
        let mut depth = 0usize;
        let mut start = 0usize;
        let mut has_test = false;
        let mut has_not_test = false;
        let mut i = 0;
        while i <= args.len() {
            if i == args.len() || (args[i] == b',' && depth == 0) {
                let arg = trim_cfg(&args[start..i]);
                if arg == b"test" {
                    has_test = true;
                } else if is_not_test(arg) {
                    has_not_test = true;
                }
                start = i + 1;
            } else if args[i] == b'(' {
                depth += 1;
            } else if args[i] == b')' {
                depth = depth.saturating_sub(1);
            }
            i += 1;
        }
        return has_test && !has_not_test;
    }
    false
}

fn is_cfg_test(b: &[u8], open: usize, end: usize) -> bool {
    if open == 0 || b[open - 1] != b'#' || open + 1 >= end {
        return false;
    }
    let mut k = open + 1;
    while k < end && b[k].is_ascii_whitespace() {
        k += 1;
    }
    if !b[k..].starts_with(b"cfg") || (k + 3 < end && is_ident(b[k + 3])) {
        return false;
    }
    let mut k = k + 3;
    while k < end && b[k].is_ascii_whitespace() {
        k += 1;
    }
    if k < end && b[k] == b'!' {
        return false;
    }
    if k >= end || b[k] != b'(' {
        return false;
    }
    let mut depth = 0usize;
    let mut close: Option<usize> = None;
    let mut m = k;
    while m < end {
        if b[m] == b'(' {
            depth += 1;
        } else if b[m] == b')' {
            if depth == 0 {
                return false;
            }
            depth -= 1;
            if depth == 0 {
                close = Some(m);
                break;
            }
        }
        m += 1;
    }
    let close = match close {
        Some(close) => close,
        None => return false,
    };
    cfg_predicate_is_test_only(&b[k + 1..close])
}

fn mod_is_test_gated(b: &[u8], mod_pos: usize) -> bool {
    let mut j = strip_pub(b, ws_back(b, mod_pos));
    loop {
        j = ws_back(b, j);
        if j == 0 || b[j - 1] != b']' {
            return false;
        }
        let Some(open) = attr_open(b, j) else {
            return false;
        };
        if is_cfg_test(b, open, j) {
            return true;
        }
        j = open.saturating_sub(1);
    }
}

fn raw_end(src: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if src.get(j..j + 2) == Some(b"br") || src.get(j..j + 2) == Some(b"cr") {
        j += 2;
    } else if src.get(j) == Some(&b'r') {
        j += 1;
    } else {
        return None;
    }
    let mut hashes = 0usize;
    while src.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if src.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < src.len() {
        if src[j] == b'"' {
            let mut k = j + 1;
            let mut n = 0;
            while n < hashes && src.get(k) == Some(&b'#') {
                n += 1;
                k += 1;
            }
            if n == hashes {
                return Some(k);
            }
        }
        j += 1;
    }
    None
}

fn char_end(src: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    if j < src.len() && src[j] == b'\\' {
        j += 1;
        if j < src.len() {
            j += 1;
        }
    } else if j < src.len() && src[j] != b'\n' && src[j] != b'\'' {
        j += 1;
    }
    if j < src.len() && src[j] == b'\'' {
        Some(j + 1)
    } else {
        None
    }
}

fn string_end(src: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < src.len() {
        if src[j] == b'\\' {
            j += 2;
            continue;
        }
        if src[j] == b'"' {
            return j + 1;
        }
        if src[j] == b'\n' {
            return j;
        }
        j += 1;
    }
    j
}

fn blank(out: &mut [u8], from: usize, to: usize) {
    for k in from..to.min(out.len()) {
        if out[k] != b'\n' {
            out[k] = b' ';
        }
    }
}

fn mask(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'/' && src.get(i + 1) == Some(&b'/') {
            let mut j = i + 2;
            while j < src.len() && src[j] != b'\n' {
                j += 1;
            }
            blank(&mut out, i, j);
            i = j;
            continue;
        }
        if src[i] == b'/' && src.get(i + 1) == Some(&b'*') {
            let mut j = i + 2;
            let mut depth = 1;
            while j < src.len() && depth > 0 {
                if src[j] == b'/' && src.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else if src[j] == b'*' && src.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
            continue;
        }
        if let Some(end) = raw_end(src, i) {
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        if src[i] == b'"' {
            let end = string_end(src, i);
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        if src[i] == b'\''
            && let Some(end) = char_end(src, i)
        {
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn ident(b: &[u8], mut i: usize) -> (String, usize) {
    let from = i;
    while i < b.len() && is_ident(b[i]) {
        i += 1;
    }
    (String::from_utf8_lossy(&b[from..i]).into_owned(), i)
}

fn ws_fwd(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

struct TestMod {
    range: Option<(usize, usize)>,
    name: Option<String>,
}

fn test_mods(masked: &[u8]) -> Vec<TestMod> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < masked.len() {
        let is_start = (masked[i] == b'm')
            && masked.get(i..i + 3) == Some(b"mod")
            && (i == 0 || !is_ident(masked[i - 1]))
            && (i + 3 >= masked.len() || !is_ident(masked[i + 3]));
        if !is_start {
            i += 1;
            continue;
        }
        let mut j = ws_fwd(masked, i + 3);
        let is_name = j < masked.len() && (masked[j] == b'_' || masked[j].is_ascii_alphabetic());
        if is_name {
            let (name, k) = ident(masked, j);
            j = ws_fwd(masked, k);
            if j < masked.len() && masked[j] == b'{' {
                let mut depth = 1usize;
                let mut m = j + 1;
                while m < masked.len() && depth > 0 {
                    if masked[m] == b'{' {
                        depth += 1;
                    } else if masked[m] == b'}' {
                        depth -= 1;
                    }
                    m += 1;
                }
                if mod_is_test_gated(masked, i) {
                    out.push(TestMod {
                        range: Some((j, m)),
                        name: None,
                    });
                }
                i = j + 1;
                continue;
            }
            if j < masked.len() && masked[j] == b';' {
                if mod_is_test_gated(masked, i) {
                    out.push(TestMod {
                        range: None,
                        name: Some(name),
                    });
                }
                i = j + 1;
                continue;
            }
        }
        i += 3;
    }
    out
}

fn mod_targets(file: &Path, name: &str) -> Vec<PathBuf> {
    let sib = match file.file_name().and_then(|n| n.to_str()) {
        Some("mod.rs") | Some("lib.rs") | Some("main.rs") => {
            file.parent().unwrap_or(Path::new("")).to_path_buf()
        }
        _ => file
            .parent()
            .unwrap_or(Path::new(""))
            .join(file.file_stem().unwrap_or_default()),
    };
    vec![
        sib.join(format!("{name}.rs")),
        sib.join(name).join("mod.rs"),
    ]
}

fn line_of(masked: &[u8], pos: usize) -> usize {
    masked[..pos.min(masked.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn find_hits(masked: &[u8], cut: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < masked.len() {
        if cut.iter().any(|&(a, b)| i >= a && i < b) {
            i += 1;
            continue;
        }
        let is_todo = masked.get(i..i + 4) == Some(b"todo")
            && (i == 0 || !is_ident(masked[i - 1]))
            && (i + 4 >= masked.len() || !is_ident(masked[i + 4]));
        let is_unimpl = masked.get(i..i + 13) == Some(b"unimplemented")
            && (i == 0 || !is_ident(masked[i - 1]))
            && (i + 13 >= masked.len() || !is_ident(masked[i + 13]));
        let len = if is_todo {
            4
        } else if is_unimpl {
            13
        } else {
            i += 1;
            continue;
        };
        let mut j = ws_fwd(masked, i + len);
        if j < masked.len() && masked[j] == b'!' {
            j = ws_fwd(masked, j + 1);
            if j < masked.len() && masked[j] == b'(' {
                out.push(line_of(masked, i));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn scan_file(path: &Path, masked: &[u8]) -> Vec<usize> {
    let _ = path;
    let mut cut: Vec<(usize, usize)> = Vec::new();
    for m in test_mods(masked) {
        if let Some(range) = m.range {
            cut.push(range);
        }
    }
    find_hits(masked, &cut)
}

fn scan_workspace(root: &Path) -> Result<Vec<CrateHits>, String> {
    let crates_dir = root.join("crates");
    let rd = fs::read_dir(&crates_dir)
        .map_err(|e| format!("cannot read {}: {e}", crates_dir.display()))?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in rd {
        let entry =
            entry.map_err(|e| format!("cannot read entry in {}: {e}", crates_dir.display()))?;
        let path = entry.path();
        let md = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    let mut crates = Vec::new();
    for dir in dirs {
        let src = dir.join("src");

        match fs::symlink_metadata(&src) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot read {}: {e}", src.display())),
        }
        let dirname = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key = package_name(&dir)?.unwrap_or(dirname);
        let mut files = Vec::new();
        walk_rs(&src, &mut files)?;
        files.sort();
        let mut masked_by_file: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for file in &files {
            match fs::read(file) {
                Ok(bytes) => masked_by_file.push((file.clone(), mask(&bytes))),
                Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
            }
        }
        let mut excluded: BTreeSet<PathBuf> = BTreeSet::new();
        for (file, masked) in &masked_by_file {
            for m in test_mods(masked) {
                if let Some(name) = m.name {
                    for target in mod_targets(file, &name) {
                        if target.is_file() {
                            excluded.insert(target);
                        }
                    }
                }
            }
        }
        let mut hits: Vec<(String, usize)> = Vec::new();
        for (file, masked) in &masked_by_file {
            if excluded.contains(file) || is_test_file_name(file) {
                continue;
            }
            for line in scan_file(file, masked) {
                hits.push((display(root, file), line));
            }
        }
        hits.sort();
        crates.push(CrateHits { key, hits });
    }
    crates.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(crates)
}

fn load_baseline(path: &Path) -> Result<BTreeMap<String, u64>, String> {
    match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("cannot parse {}: {e}", path.display())),
    }
}

fn save_baseline(path: &Path, counts: &BTreeMap<String, u64>) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut text =
        serde_json::to_string_pretty(counts).map_err(|e| format!("cannot encode baseline: {e}"))?;
    text.push('\n');
    fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn check(opts: &Opts, out: &mut dyn Write) -> i32 {
    let crates = match scan_workspace(&opts.root) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-todo scan: {e}");
            let _ = writeln!(out, "check-todo: FAIL 1 problems");
            return 1;
        }
    };
    let baseline = match load_baseline(&opts.baseline) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-todo baseline: {e}");
            let _ = writeln!(out, "check-todo: FAIL 1 problems");
            return 1;
        }
    };
    let mut failed = 0;
    let mut total = 0u64;
    for c in &crates {
        let now = c.hits.len() as u64;
        total += now;
        let base = baseline.get(&c.key).copied().unwrap_or(0);
        if now > base {
            failed += 1;
            let _ = writeln!(
                out,
                "FAIL check-todo {} above baseline {base} -> {now}",
                c.key
            );
            for (file, line) in &c.hits {
                let _ = writeln!(out, "FAIL check-todo {} {file}:{line}", c.key);
            }
        } else if now < base {
            let _ = writeln!(
                out,
                "check-todo: {} fell {base} -> {now}; run --update to lower the baseline",
                c.key
            );
        }
    }
    if failed == 0 {
        let _ = writeln!(
            out,
            "check-todo: PASS {} crates, {total} todos",
            crates.len()
        );
        0
    } else {
        let _ = writeln!(out, "check-todo: FAIL {failed} crates above baseline");
        1
    }
}

fn update(opts: &Opts, out: &mut dyn Write) -> i32 {
    let crates = match scan_workspace(&opts.root) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-todo scan: {e}");
            let _ = writeln!(out, "check-todo: FAIL 1 problems");
            return 1;
        }
    };
    let old = match load_baseline(&opts.baseline) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-todo baseline: {e}");
            let _ = writeln!(out, "check-todo: FAIL 1 problems");
            return 1;
        }
    };
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut refused = 0;
    for c in &crates {
        let now = c.hits.len() as u64;
        let base = old.get(&c.key).copied().unwrap_or(0);
        if now > base && !opts.allow_raise {
            refused += 1;
            counts.insert(c.key.clone(), base);
            let _ = writeln!(
                out,
                "WARN check-todo {} rose {base} -> {now}; kept {base} (use --allow-raise to raise)",
                c.key
            );
        } else {
            if now > base {
                let _ = writeln!(
                    out,
                    "WARN check-todo {} rose {base} -> {now} with --allow-raise",
                    c.key
                );
            } else if old.contains_key(&c.key) && now < base {
                let _ = writeln!(out, "check-todo: {} {base} -> {now}", c.key);
            } else if !old.contains_key(&c.key) {
                let _ = writeln!(out, "check-todo: {} new {now}", c.key);
            }
            counts.insert(c.key.clone(), now);
        }
    }
    for key in old.keys() {
        if !counts.contains_key(key) {
            let _ = writeln!(out, "INFO check-todo {key} removed from baseline");
        }
    }
    if refused > 0 {
        let _ = writeln!(out, "check-todo: FAIL {refused} raises refused");
        return 1;
    }
    match save_baseline(&opts.baseline, &counts) {
        Ok(()) => {
            let _ = writeln!(
                out,
                "check-todo: updated {} {} crates",
                opts.baseline.display(),
                counts.len()
            );
            0
        }
        Err(e) => {
            let _ = writeln!(out, "FAIL check-todo baseline: {e}");
            let _ = writeln!(out, "check-todo: FAIL 1 problems");
            1
        }
    }
}

fn run_with(args: &[String], out: &mut dyn Write) -> i32 {
    let opts = match parse(args) {
        Ok(o) => o,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    if opts.update {
        update(&opts, out)
    } else {
        check(&opts, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fx {
        root: wefton_testkit::TempDir,
        baseline: PathBuf,
    }

    impl Fx {
        fn new(label: &str) -> Self {
            let root = wefton_testkit::TempDir::new(&format!("xtask todo {label}"));
            let baseline = root.join("base.json");
            Self { root, baseline }
        }

        fn put(&self, rel: &str, text: &str) {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }

        fn set_baseline(&self, text: &str) {
            fs::write(&self.baseline, text).unwrap();
        }

        fn args(&self, extra: &[&str]) -> Vec<String> {
            let mut a = vec![
                "--root".to_string(),
                self.root.to_string_lossy().into_owned(),
                "--baseline".to_string(),
                self.baseline.to_string_lossy().into_owned(),
            ];
            a.extend(extra.iter().map(|s| s.to_string()));
            a
        }

        fn check(&self, extra: &[&str]) -> (i32, String) {
            let args = self.args(extra);
            let mut out = Vec::new();
            let code = run_with(&args, &mut out);
            assert_eq!(run(&args), code, "run and run_with disagree");
            (code, String::from_utf8(out).unwrap())
        }
    }

    #[test]
    fn todo_test_scoped_noise_excluded() {
        let f = Fx::new("scoped");
        f.put(
            "crates/alpha/src/lib.rs",
            "pub fn f() { todo!(\"real\") }\n\
             // todo!(\"comment\")\n\
             pub fn g() { let _s = \"todo!(\"; }\n\
             /* unimplemented!(\"block\") */\n\
             pub fn h() { let _r = r#\"todo!(\"#; }\n\
             #[cfg(test)]\n\
             mod tests {\n\
                 #[test]\n\
                 fn t() { todo!(\"inner\") }\n\
             }\n\
             mod sub;\n\
             #[cfg(test)]\n\
             mod hidden;\n",
        );
        f.put(
            "crates/alpha/src/sub.rs",
            "pub fn s() {\n    unimplemented!(\"sub\")\n}\n",
        );
        f.put("crates/alpha/src/hidden.rs", "pub fn h() { todo!() }\n");
        f.put(
            "crates/alpha/src/extra_tests.rs",
            "pub fn e() { todo!() }\n",
        );
        f.put("crates/alpha/src/tests.rs", "pub fn e() { todo!() }\n");
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo alpha crates/alpha/src/lib.rs:1"),
            "{out}"
        );
        assert!(
            out.contains("FAIL check-todo alpha crates/alpha/src/sub.rs:2"),
            "{out}"
        );
        assert!(!out.contains("hidden.rs"), "{out}");
        assert!(!out.contains("extra_tests.rs"), "{out}");
        assert!(!out.contains("src/tests.rs"), "{out}");
    }

    #[test]
    fn todo_cfg_not_test_counts() {
        let f = Fx::new("cfg-not-test");
        f.put(
            "crates/kappa/src/lib.rs",
            "#[cfg(not(test))]\nmod prod {\n    pub fn f() { todo!() }\n}\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo kappa above baseline 0 -> 1"),
            "{out}"
        );
        assert!(out.contains("crates/kappa/src/lib.rs:3"), "{out}");
    }

    #[test]
    fn todo_cfg_any_test_counts() {
        let f = Fx::new("cfg-any-test");
        f.put(
            "crates/lambda/src/lib.rs",
            "#[cfg(any(test, unix))]\nmod prod {\n    pub fn f() { todo!() }\n}\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo lambda above baseline 0 -> 1"),
            "{out}"
        );
        assert!(out.contains("crates/lambda/src/lib.rs:3"), "{out}");
    }

    #[test]
    fn todo_cfg_all_not_test_counts() {
        let f = Fx::new("cfg-all-not-test");
        f.put(
            "crates/mu/src/lib.rs",
            "#[cfg(all(unix, not(test)))]\nmod prod {\n    pub fn f() { todo!() }\n}\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo mu above baseline 0 -> 1"),
            "{out}"
        );
        assert!(out.contains("crates/mu/src/lib.rs:3"), "{out}");
    }

    #[test]
    fn todo_cfg_all_test_excluded() {
        let f = Fx::new("cfg-all-test");
        f.put(
            "crates/nu/src/lib.rs",
            "#[cfg(all(test, unix))]\nmod test_only {\n    pub fn f() { todo!() }\n}\n\
             #[cfg(all(test, unix))]\nmod hidden;\n\
             #[cfg(all(unix, not(test)))]\nmod prod {\n    pub fn f() { todo!() }\n}\n\
             #[cfg(all(unix, not(test)))]\nmod visible;\n",
        );
        f.put("crates/nu/src/hidden.rs", "pub fn f() { todo!() }\n");
        f.put(
            "crates/nu/src/visible.rs",
            "pub fn f() { unimplemented!() }\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo nu above baseline 0 -> 2"),
            "{out}"
        );
        assert!(out.contains("crates/nu/src/lib.rs:9"), "{out}");
        assert!(out.contains("crates/nu/src/visible.rs:1"), "{out}");
        assert!(!out.contains("crates/nu/src/lib.rs:3"), "{out}");
        assert!(!out.contains("crates/nu/src/hidden.rs"), "{out}");
    }

    #[test]
    fn todo_cfg_plain_test_excluded() {
        let f = Fx::new("cfg-plain-test");
        f.put(
            "crates/xi/src/lib.rs",
            "#[cfg(test)]\nmod test_only {\n    pub fn f() { todo!() }\n}\n\
             #[cfg(test)]\nmod hidden;\n\
             #[cfg(not(test))]\nmod prod {\n    pub fn f() { todo!() }\n}\n\
             #[cfg(not(test))]\nmod visible;\n",
        );
        f.put("crates/xi/src/hidden.rs", "pub fn f() { todo!() }\n");
        f.put(
            "crates/xi/src/visible.rs",
            "pub fn f() { unimplemented!() }\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo xi above baseline 0 -> 2"),
            "{out}"
        );
        assert!(out.contains("crates/xi/src/lib.rs:9"), "{out}");
        assert!(out.contains("crates/xi/src/visible.rs:1"), "{out}");
        assert!(!out.contains("crates/xi/src/lib.rs:3"), "{out}");
        assert!(!out.contains("crates/xi/src/hidden.rs"), "{out}");
    }

    #[test]
    fn todo_cfg_not_all_test_counts() {
        let f = Fx::new("cfg-not-all-test");
        f.put(
            "crates/omicron/src/lib.rs",
            "#[cfg(not(all(test, unix)))]\nmod prod {\n    pub fn f() { todo!() }\n}\n",
        );
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo omicron above baseline 0 -> 1"),
            "{out}"
        );
        assert!(out.contains("crates/omicron/src/lib.rs:3"), "{out}");
    }

    #[test]
    fn todo_increase_fails_naming_file_line() {
        let f = Fx::new("increase");
        f.put(
            "crates/beta/src/lib.rs",
            "pub fn a() { todo!() }\npub fn b() { todo!() }\n",
        );
        f.set_baseline("{\"beta\": 1}\n");
        let (code, out) = f.check(&[]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("FAIL check-todo beta above baseline 1 -> 2"),
            "{out}"
        );
        assert!(out.contains("crates/beta/src/lib.rs:1"), "{out}");
        assert!(out.contains("crates/beta/src/lib.rs:2"), "{out}");
    }

    #[test]
    fn todo_decrease_passes_with_hint() {
        let f = Fx::new("decrease");
        f.put("crates/gamma/src/lib.rs", "pub fn a() { todo!() }\n");
        f.set_baseline("{\"gamma\": 2}\n");
        let (code, out) = f.check(&[]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("check-todo: gamma fell 2 -> 1; run --update to lower the baseline"),
            "{out}"
        );
    }

    #[test]
    fn todo_update_refuses_raise_without_allow_raise() {
        let f = Fx::new("refuse");
        f.put(
            "crates/delta/src/lib.rs",
            "pub fn a() { todo!() }\npub fn b() { todo!() }\n",
        );
        f.set_baseline("{\"delta\": 1}\n");
        let (code, out) = f.check(&["--update"]);
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("WARN check-todo delta rose 1 -> 2; kept 1 (use --allow-raise to raise)"),
            "{out}"
        );
        assert_eq!(fs::read_to_string(&f.baseline).unwrap(), "{\"delta\": 1}\n");
        let (code, out) = f.check(&["--update", "--allow-raise"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("WARN check-todo delta rose 1 -> 2 with --allow-raise"),
            "{out}"
        );
        let saved: BTreeMap<String, u64> =
            serde_json::from_str(&fs::read_to_string(&f.baseline).unwrap()).unwrap();
        assert_eq!(saved.get("delta"), Some(&2));
    }

    #[cfg(target_family = "unix")]
    fn running_as_root() -> bool {
        fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find(|line| line.starts_with("Uid:"))
                    .and_then(|line| line.split_whitespace().nth(1))
                    .and_then(|uid| uid.parse::<u32>().ok())
            })
            == Some(0)
    }

    #[test]

    fn todo_unreadable_entry_fails_closed() {
        let f = Fx::new("unreadable-entry");
        f.put("crates/foo/Cargo.toml", "[package]\nname = \"foo\"\n");
        f.put("crates/foo/src", "not a directory\n");
        let (code, out) = f.check(&[]);
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("FAIL check-todo scan:"), "{out}");
    }

    #[test]

    fn todo_mode000_dir_fails_closed() {
        #[cfg(target_family = "unix")]
        {
            use std::os::unix::fs::PermissionsExt;
            if running_as_root() {
                eprintln!(
                    "todo_mode000_dir_fails_closed: running as root (euid 0); \
                     mode-000 fixture cannot apply, returning early"
                );
                return;
            }
            let f = Fx::new("mode000");
            f.put("crates/bar/Cargo.toml", "[package]\nname = \"bar\"\n");
            f.put("crates/bar/src/lib.rs", "pub fn a() {}\n");
            f.put("crates/bar/src/locked/inner.rs", "pub fn b() { todo!() }\n");
            let locked = f.root.join("crates/bar/src/locked");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let (code, out) = f.check(&[]);
            let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
            assert_ne!(code, 0, "{out}");
            assert!(out.contains("FAIL check-todo scan:"), "{out}");
        }
        #[cfg(not(target_family = "unix"))]
        {
            eprintln!(
                "todo_mode000_dir_fails_closed: not a unix process; \
                 mode-000 fixture cannot apply, returning early"
            );
        }
    }

    #[test]

    fn todo_update_scan_error_keeps_baseline() {
        let f = Fx::new("update-keeps-baseline");
        f.put("crates/foo/Cargo.toml", "[package]\nname = \"foo\"\n");
        f.put("crates/foo/src", "not a directory\n");
        f.set_baseline("{\"foo\": 7}\n");
        let before = fs::read(&f.baseline).unwrap();
        let (code, out) = f.check(&["--update"]);
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("FAIL check-todo scan:"), "{out}");
        assert_eq!(fs::read(&f.baseline).unwrap(), before);
    }

    #[test]

    fn todo_manifest_unreadable_fails_closed() {
        let f = Fx::new("manifest-unreadable");
        fs::create_dir_all(f.root.join("crates/baz/Cargo.toml")).unwrap();
        f.put("crates/baz/src/lib.rs", "pub fn a() {}\n");
        let (code, out) = f.check(&[]);
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("FAIL check-todo scan:"), "{out}");
    }

    #[test]

    fn todo_crates_file_fails_closed() {
        let f = Fx::new("crates-file");
        f.put("crates", "not a directory\n");
        let (code, out) = f.check(&[]);
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("FAIL check-todo scan:"), "{out}");
    }
}
