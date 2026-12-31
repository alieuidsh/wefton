//! Check repository source citations, local Markdown links, literal WEFTON_
//! variable names, shell example placeholders and the structure of translated pages.

use super::docs_common as common;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

/// Tree-relative files that documents name but that only exist at build,
/// install or run time. Each entry carries its reason; anything else must
/// exist in the checkout.
const RUNTIME_PATHS: &[(&str, &str)] = &[
    (
        "assets/runtime-list.envelope.json",
        "maintainers copy the signed envelope here when building a release",
    ),
    (
        "assets/runtime-list.envelope.json.sig",
        "companion of the release-time envelope",
    ),
    (
        "config/find.json",
        "machine-wide fallback the operator writes into the data directory",
    ),
];

/// Bare file names that documents may cite although no checkout file has
/// that name: each is created at use time, with its reason.
const CREATED_AT_USE: &[(&str, &str)] = &[
    (
        "red-list.txt",
        "written into the data directory by red-list add or by hand",
    ),
    (
        "pack.md",
        "the session host writes it into the dispatch pack before each turn",
    ),
    (
        "brief.md",
        "the session host writes it into the dispatch pack before each turn",
    ),
    (
        "rules.md",
        "the session host writes it into the dispatch pack before each turn",
    ),
    (
        "runtime-list.json",
        "release artifact and runtime-list branch file",
    ),
    (
        "tokenizer.json",
        "ships inside an exported model directory, not the checkout",
    ),
    (
        "date.py",
        "illustrative file in the task-brief example; the reader names their own file",
    ),
    ("policy.json", "example optimizer input the reader provides"),
    ("task.json", "example optimizer input the reader provides"),
];

fn read_text(path: impl AsRef<std::path::Path>) -> std::io::Result<String> {
    let mut body = String::new();
    const MAX: u64 = 4 * 1024 * 1024;
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_string(&mut body)?;
    if body.len() as u64 > MAX {
        return Err(std::io::Error::other("reference input exceeds 4 MiB"));
    }
    Ok(body)
}

fn top_entries() -> BTreeSet<String> {
    let root = common::repo_root();
    std::fs::read_dir(&root)
        .expect("read repo root")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn tree_files() -> Vec<String> {
    // Root-relative `/`-joined paths of every file, for suffix matching.
    // Skips `.git` and build output.
    let root = common::repo_root();
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    let mut entries_seen = 0;
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries {
            let Ok(entry) = entry else { continue };
            entries_seen += 1;
            assert!(
                entries_seen <= 90_000,
                "checkout tree exceeded the reference-check bound"
            );
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == "target" {
                continue;
            }
            if entry.file_type().expect("entry type").is_dir() {
                stack.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(relative);
        }
    }
    out.sort();
    out
}

fn code_corpus() -> String {
    // Every Rust source plus the runtime JSON data and the workflow files:
    // the vocabulary that settings, ids, permissions and reason codes must
    // come from.
    let root = common::repo_root();
    let mut corpus = String::new();
    for file in tree_files() {
        let interesting = file.ends_with(".rs")
            || (file.starts_with("assets/runtimes/") && file.ends_with(".json"))
            || file.starts_with(".github/workflows/");
        if !interesting {
            continue;
        }
        if let Ok(body) = read_text(root.join(&file)) {
            corpus.push_str(&body);
            corpus.push('\n');
        }
    }
    assert!(corpus.contains("bwrap_missing"), "corpus covers sources");
    corpus
}

fn is_code_file(name: &str) -> bool {
    ["rs", "md", "json", "toml", "yml", "yaml", "txt", "sh", "py"]
        .into_iter()
        .any(|ext| name.ends_with(&format!(".{ext}")))
}

/// Shell assignments (`NAME=value`) name no file, even when the value is a
/// path: the path test judges references, not writes.
fn tree_hit<'a>(tree: &'a [String], token: &str) -> Option<&'a str> {
    let wanted = format!("/{token}");
    tree.iter()
        .find(|path| *path == token || path.ends_with(&wanted))
        .map(String::as_str)
}

fn check_tree_path(
    file: &str,
    line: usize,
    raw: &str,
    top: &BTreeSet<String>,
    tree: &[String],
) -> Vec<String> {
    let mut token = raw.trim();
    if token.is_empty()
        || token.contains('<')
        || token.contains('>')
        || token.contains('$')
        || token.contains('%')
        || token.contains(' ')
        || token.contains('*')
        || token.contains("...")
        || token.starts_with('/')
        || token.starts_with('~')
        || token.starts_with("http")
        || token.starts_with("wsl.exe")
        || token.starts_with("ssh ")
        // Build outputs (`target/...`) exist only after a build, never in
        // git: whether the test worktree holds them depends on the host, so
        // the existence check cannot cover them.
        || token.starts_with("target/")
        || token == "target"
    {
        return Vec::new();
    }
    // `wefton ...` command lines are checked by the command test, but a
    // command may still carry a doc path (rare); only whole-token paths are
    // checked here.
    if token.starts_with("wefton ") || token.starts_with("wefton\t") {
        return Vec::new();
    }
    // Strip a `:symbol` / `:line` cite suffix (`roles.md` style).
    let mut symbol: Option<&str> = None;
    if let Some(slash) = token.rfind('/')
        && let Some(colon) = token[slash..].find(':')
    {
        let cut = slash + colon;
        symbol = Some(&token[cut + 1..]);
        token = &token[..cut];
    }
    if token.is_empty() {
        return Vec::new();
    }
    for (runtime, _reason) in RUNTIME_PATHS {
        if token == *runtime {
            return Vec::new();
        }
    }
    let root = common::repo_root();
    if token.contains('/') {
        let first = token.split('/').next().unwrap_or("");
        if top.contains(first) {
            if root.join(token).exists() {
                return check_symbol(file, line, raw, token, symbol);
            }
            return vec![format!("{file}:{line}: `{raw}` names missing `{token}`")];
        }
        if is_code_file(token) {
            if let Some(hit) = tree_hit(tree, token) {
                return check_symbol(file, line, raw, hit, symbol);
            }
            // `owner/repo/path` slugs (release docs): retry with the leading
            // pair stripped.
            let parts: Vec<&str> = token.split('/').collect();
            if parts.len() >= 3 && !parts[0].contains('.') && !parts[1].contains('.') {
                let short = parts[2..].join("/");
                if let Some(hit) = tree_hit(tree, &short) {
                    return check_symbol(file, line, raw, hit, symbol);
                }
            }
            return vec![format!("{file}:{line}: `{raw}` names missing `{token}`")];
        }
        return Vec::new();
    }
    // Bare file names with a code or doc extension are checked too, not
    // just `*.rs`: a prose `` `SKILL.md` `` must name a real file, unless
    // the file is created at use time (see `CREATED_AT_USE`).
    if is_code_file(token) {
        if CREATED_AT_USE.iter().any(|(name, _)| token == *name) {
            return Vec::new();
        }
        if tree_hit(tree, token).is_some() {
            return Vec::new();
        }
        return vec![format!("{file}:{line}: `{raw}` names missing `{token}`")];
    }
    Vec::new()
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whole-word hit: a name that is only a prefix of a longer identifier
/// (`WEFTON_MCP_MAX_CALL` inside `WEFTON_MCP_MAX_CALLS`) does not count.
/// `Type::member` cites match the member word; the path need not be literal.
fn corpus_contains_word(corpus: &str, symbol: &str) -> bool {
    if symbol.is_empty() {
        return false;
    }
    let member = symbol.rsplit("::").next().unwrap_or(symbol);
    [symbol, member].iter().any(|candidate| {
        if candidate.is_empty() {
            return false;
        }
        corpus.match_indices(*candidate).any(|(at, _)| {
            let left_ok = at == 0 || !is_word_byte(corpus.as_bytes()[at - 1]);
            let end = at + candidate.len();
            let right_ok = end == corpus.len() || !is_word_byte(corpus.as_bytes()[end]);
            left_ok && right_ok
        })
    })
}

fn check_symbol(
    file: &str,
    line: usize,
    raw: &str,
    tree_path: &str,
    symbol: Option<&str>,
) -> Vec<String> {
    let Some(symbol) = symbol else {
        return Vec::new();
    };
    if symbol.is_empty() || symbol.chars().all(|char| char.is_ascii_digit()) {
        return Vec::new();
    }
    let root = common::repo_root();
    let body = read_text(root.join(tree_path)).unwrap_or_default();
    if corpus_contains_word(&body, symbol) {
        return Vec::new();
    }
    vec![format!(
        "{file}:{line}: `{raw}` cites `{symbol}` which is missing from `{tree_path}`"
    )]
}

#[test]
fn doc_file_names_exist() {
    let top = top_entries();
    let tree = tree_files();
    let mut errors = Vec::new();
    for snippet in common::snippets() {
        // A fully qualified source citation asserts a file in this checkout.
        // The extending notes also give suggested files for future changes.
        if snippet.fenced
            || !snippet.text.starts_with("crates/")
            || !snippet.text.contains(".rs")
            || snippet.file.starts_with("docs/extending/")
        {
            continue;
        }
        errors.extend(check_tree_path(
            &snippet.file,
            snippet.line,
            &snippet.text,
            &top,
            &tree,
        ));
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "documents name files outside the tree:\n{}\n",
        errors.join("\n")
    );
}

fn github_slug(heading: &str) -> String {
    // GitHub heading anchors: lowercase, drop punctuation except `-`/`_`,
    // spaces become `-`. CJK passes through.
    let mut slug = String::new();
    for char in heading.trim().to_lowercase().chars() {
        if char.is_alphanumeric() || char == '-' || char == '_' {
            slug.push(char);
        } else if char.is_whitespace() {
            slug.push('-');
        }
    }
    slug
}

fn file_anchors(body: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let Some(heading) = trimmed.strip_prefix('#') else {
            continue;
        };
        let heading = heading.trim_start_matches('#').trim();
        if heading.is_empty() {
            continue;
        }
        // Strip inline formatting for the slug the same way renderers do.
        let plain = heading.replace(['`', '*'], "");
        let base = github_slug(&plain);
        let count = counts.entry(base.clone()).or_insert(0);
        let anchor = if *count == 0 {
            base
        } else {
            format!("{base}-{}", *count)
        };
        *count += 1;
        anchors.insert(anchor);
    }
    anchors
}

fn markdown_links(line: &str) -> Vec<(String, String)> {
    // `(text, target)` for inline `[text](target)` links.
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'[' {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < bytes.len() && bytes[end] != b']' {
            end += 1;
        }
        if end + 1 >= bytes.len() || bytes[end + 1] != b'(' {
            index = end + 1;
            continue;
        }
        let mut close = end + 2;
        while close < bytes.len() && bytes[close] != b')' {
            close += 1;
        }
        if close < bytes.len() {
            out.push((
                line[index + 1..end].to_string(),
                line[end + 2..close].to_string(),
            ));
            index = close + 1;
        } else {
            break;
        }
    }
    out
}

/// Reference-style link definitions: `[id]: target` lines outside fences,
/// with the 1-based line number.
fn link_definitions(body: &str) -> Vec<(String, String, usize)> {
    let mut defs = Vec::new();
    let mut in_fence = false;
    for (index, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || !trimmed.starts_with('[') {
            continue;
        }
        let Some(close) = trimmed.find(']') else {
            continue;
        };
        if trimmed[close + 1..].starts_with(':')
            && let id = trimmed[1..close].trim()
            && !id.is_empty()
            && !id.contains('[')
            && !id.contains(']')
        {
            let target = trimmed[close + 2..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|edge| edge == '<' || edge == '>')
                .to_string();
            if !target.is_empty() {
                defs.push((id.to_string(), target, index + 1));
            }
        }
    }
    defs
}

/// Reference-style link uses on one line: `(text, id)` for `[text][id]`
/// and `(text, text)` for the collapsed `[text][]` form.
fn reference_uses(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'[' {
            index += 1;
            continue;
        }
        let mut mid = index + 1;
        while mid < bytes.len() && bytes[mid] != b']' {
            mid += 1;
        }
        if mid + 1 >= bytes.len() || bytes[mid + 1] != b'[' {
            index = mid + 1;
            continue;
        }
        let mut close = mid + 2;
        while close < bytes.len() && bytes[close] != b']' {
            close += 1;
        }
        if close < bytes.len() {
            let text = line[index + 1..mid].to_string();
            let id = line[mid + 2..close].to_string();
            let id = if id.is_empty() { text.clone() } else { id };
            if !text.contains('[') && !text.contains(']') {
                out.push((text, id));
            }
            index = close + 1;
        } else {
            break;
        }
    }
    out
}

/// One link target validated: the file must exist and the `#anchor` must
/// match a heading in it. `display` is the link text as written, for errors.
fn check_link_target(
    root: &std::path::Path,
    file: &std::path::Path,
    name: &str,
    own_anchors: &BTreeSet<String>,
    line: usize,
    display: &str,
    target: &str,
) -> Vec<String> {
    let mut errors = Vec::new();
    if target.starts_with("http") || target.starts_with("mailto:") {
        return errors;
    }
    let (path_part, anchor) = match target.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor)),
        None => (target, None),
    };
    let (anchor_file, anchors) = if path_part.is_empty() {
        (name.to_string(), own_anchors.clone())
    } else {
        let resolved = file.parent().unwrap_or(root).join(path_part);
        if !resolved.is_file() {
            errors.push(format!("{name}:{line}: {display} points at missing file"));
            return errors;
        }
        let target_body = read_text(&resolved).unwrap_or_default();
        (
            resolved
                .strip_prefix(root)
                .unwrap_or(&resolved)
                .to_string_lossy()
                .replace('\\', "/"),
            file_anchors(&target_body),
        )
    };
    if let Some(anchor) = anchor
        && !anchors.contains(anchor)
    {
        errors.push(format!(
            "{name}:{line}: {display} has no heading for `#{anchor}` in {anchor_file}"
        ));
    }
    errors
}

/// The line without the brackets that stand inside its code spans: a syntax
/// such as `ROLE x1[, ROLE x2][; tier T1]` is no link.
fn brackets_outside_code(line: &str) -> String {
    let mut code = false;
    line.chars()
        .map(|c| {
            code ^= c == '`';
            if code && matches!(c, '[' | ']') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[test]
fn brackets_in_code_are_no_links() {
    let line = "`A x1[, B x2][; tier T1]` and [`name`][id]";
    let uses = reference_uses(&brackets_outside_code(line));
    assert_eq!(uses, [("`name`".to_string(), "id".to_string())]);
}

#[test]
fn doc_links_resolve() {
    let root = common::repo_root();
    let mut errors = Vec::new();
    for file in common::doc_files() {
        let name = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let body = read_text(&file).expect("read doc");
        let own_anchors = file_anchors(&body);
        let defs = link_definitions(&body);
        let by_id: BTreeMap<&str, &str> = defs
            .iter()
            .map(|(id, target, _)| (id.as_str(), target.as_str()))
            .collect();
        for (id, target, line) in &defs {
            errors.extend(check_link_target(
                &root,
                &file,
                &name,
                &own_anchors,
                *line,
                &format!("[{id}]: {target}"),
                target,
            ));
        }
        let mut in_fence = false;
        for (index, line) in body.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
            }
            if in_fence {
                continue;
            }
            let line = &brackets_outside_code(line);
            for (text, target) in markdown_links(line) {
                errors.extend(check_link_target(
                    &root,
                    &file,
                    &name,
                    &own_anchors,
                    index + 1,
                    &format!("[{text}]({target})"),
                    &target,
                ));
            }
            for (text, id) in reference_uses(line) {
                match by_id.get(id.as_str()) {
                    Some(target) => errors.extend(check_link_target(
                        &root,
                        &file,
                        &name,
                        &own_anchors,
                        index + 1,
                        &format!("[{text}][{id}]"),
                        target,
                    )),
                    None => errors.push(format!(
                        "{}:{}: [{text}][{id}] has no link definition",
                        name,
                        index + 1
                    )),
                }
            }
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "documents link outside the tree:\n{}\n",
        errors.join("\n")
    );
}

#[test]
fn doc_names_exist_in_code() {
    let corpus = code_corpus();
    let errors: Vec<_> = common::snippets()
        .into_iter()
        .filter_map(|snippet| {
            let name = snippet.text.trim().trim_start_matches('$');
            if !name.starts_with("WEFTON_")
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
            {
                return None;
            }
            (!corpus_contains_word(&corpus, name)).then(|| {
                format!(
                    "{}:{}: unknown environment variable {name}",
                    snippet.file, snippet.line
                )
            })
        })
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn placeholder_errors(file: &str, line: usize, text: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < bytes.len() && bytes[end] != b'>' {
            end += 1;
        }
        if end >= bytes.len() {
            errors.push(format!("{file}:{line}: `{text}` has an unclosed `<`"));
            break;
        }
        let content = &text[index + 1..end];
        index = end + 1;
        if content.contains('<') || content.contains('>') {
            errors.push(format!("{file}:{line}: `{text}` nests `<...>`"));
            continue;
        }
        let parts: Vec<&str> = content.split('|').collect();
        if parts.iter().any(|part| part.is_empty()) {
            errors.push(format!(
                "{file}:{line}: `{text}` has an empty placeholder choice"
            ));
            continue;
        }
        let single = parts.len() == 1;
        for part in parts {
            let valid = if single {
                !part.is_empty()
                    && part.chars().all(|char| {
                        char.is_ascii_lowercase()
                            || char.is_ascii_digit()
                            || char == '-'
                            || char == '_'
                            || char == '.'
                    })
            } else {
                !part.is_empty()
                    && part.chars().all(|char| {
                        char.is_ascii_alphanumeric() || char == '_' || char == '-' || char == '.'
                    })
            };
            if !valid {
                errors.push(format!(
                    "{file}:{line}: `{text}` placeholder `<{content}>` is not the one `<name>` form"
                ));
                break;
            }
        }
    }
    errors
}

#[test]
fn placeholders_use_one_form() {
    let mut errors = Vec::new();
    for snippet in common::snippets() {
        if !snippet.fenced
            || snippet.excerpt_help
            || !matches!(snippet.fence_info.as_str(), "sh" | "bash")
        {
            continue;
        }
        errors.extend(placeholder_errors(
            &snippet.file,
            snippet.line,
            &snippet.text,
        ));
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "documents use placeholder forms outside the one convention:\n{}\n",
        errors.join("\n")
    );
}

/// Words of our own workshop and leftovers that must never ship in user
/// documents: task markers, worktree paths, and mail addresses.
const FORBIDDEN_WORDS: &[&str] = &[
    "TODO",
    "FIXME",
    "HACK",
    "CHANGEME",
    "REPLACEME",
    concat!("w", "efton-dev"),
    "/mnt/d/",
    "/mnt/c/Users",
    "C:\\Users\\",
    "gmail.com",
    "qq.com",
    "163.com",
];

#[test]
fn no_workshop_or_company_words() {
    let root = common::repo_root();
    let mut errors = Vec::new();
    for file in common::doc_files() {
        let name = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        // Developer extending guides may name example paths; the ban covers
        // user-leading documents.
        if name.starts_with("docs/extending/") || name.starts_with("docs/experiments/") {
            continue;
        }
        let body = read_text(&file).expect("read doc");
        for (index, line) in body.lines().enumerate() {
            for forbidden in FORBIDDEN_WORDS {
                if line.contains(forbidden) {
                    errors.push(format!(
                        "{}:{}: line carries workshop word `{forbidden}`",
                        name,
                        index + 1
                    ));
                }
            }
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "documents carry workshop words:\n{}\n",
        errors.join("\n")
    );
}

/// Check the existing translations and require the root README's twin.
fn twinned_docs() -> Vec<String> {
    let root = common::repo_root();
    let mut names = vec!["README.md".to_string()];
    for path in common::doc_files() {
        let path = path.strip_prefix(&root).expect("document in checkout");
        let path = path.to_string_lossy().replace('\\', "/");
        if let Some(stem) = path.strip_suffix(".zh-TW.md")
            && path.starts_with("docs/")
        {
            names.push(format!("{stem}.md"));
        }
    }
    names
}

fn twin_name(name: &str) -> String {
    name.strip_suffix(".md")
        .map(|stem| format!("{stem}.zh-TW.md"))
        .unwrap_or_else(|| name.to_string())
}

fn heading_count(body: &str) -> usize {
    let mut count = 0;
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") {
            count += 1;
        }
    }
    count
}

#[test]
fn language_twins_match_sections() {
    let root = common::repo_root();
    let mut errors = Vec::new();
    for name in twinned_docs() {
        let twin = twin_name(&name);
        let en = root.join(&name);
        let zh = root.join(&twin);
        if !en.is_file() {
            errors.push(format!("missing English document `{name}`"));
            continue;
        }
        if !zh.is_file() {
            errors.push(format!("missing Traditional Chinese twin `{twin}`"));
            continue;
        }
        let en_body = read_text(&en).expect("read en");
        let zh_body = read_text(&zh).expect("read zh");
        let (en_count, zh_count) = (heading_count(&en_body), heading_count(&zh_body));
        if en_count != zh_count {
            errors.push(format!(
                "`{name}` has {en_count} sections but `{twin}` has {zh_count}: a paragraph is missing on one side"
            ));
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "language twins disagree:\n{}\n",
        errors.join("\n")
    );
}

/// Every runnable `wefton` command line of one document, in document order.
/// The shared `runnable_commands` collection feeds this, so a line counts
/// here exactly as it counts in the command checker.
fn command_lines(name: &str) -> Vec<String> {
    common::runnable_commands()
        .into_iter()
        .filter(|command| command.file == name && command.fenced)
        .map(|command| {
            common::tokenize(&command.raw)
                .into_iter()
                .map(|word| {
                    if common::carries_placeholder(&word) {
                        "<value>".to_owned()
                    } else {
                        word
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn language_twins_match_commands() {
    let mut errors = Vec::new();
    for name in twinned_docs() {
        let twin = twin_name(&name);
        let (en, zh) = (command_lines(&name), command_lines(&twin));
        if en != zh {
            // Report the first divergence in order: twins must carry the
            // same command blocks, not just the same multiset of shapes.
            for (index, (en_line, zh_line)) in en.iter().zip(zh.iter()).enumerate() {
                if en_line != zh_line {
                    errors.push(format!(
                        "`{name}` command {index} differs from `{twin}`:\n  en: {en_line}\n  zh: {zh_line}"
                    ));
                }
            }
            if en.len() != zh.len() {
                errors.push(format!(
                    "`{name}` shows {} commands but `{twin}` shows {}",
                    en.len(),
                    zh.len()
                ));
            }
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "language twins show different commands:\n{}\n",
        errors.join("\n")
    );
}

/// Link file targets per document, normalized across languages.
fn link_files(name: &str) -> Vec<String> {
    let root = common::repo_root();
    let path = root.join(name);
    let Ok(body) = read_text(&path) else {
        return Vec::new();
    };
    let push_target = |target: &str, out: &mut Vec<String>| {
        if target.starts_with("http") || target.starts_with("mailto:") {
            return;
        }
        let file_part = target.split('#').next().unwrap_or("").to_string();
        if file_part.is_empty() {
            return;
        }
        out.push(file_part.replace(".zh-TW", ""));
    };
    let mut out = Vec::new();
    let by_id: BTreeMap<String, String> = link_definitions(&body)
        .into_iter()
        .map(|(id, target, _)| (id, target))
        .collect();
    for target in by_id.values() {
        push_target(target, &mut out);
    }
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
        }
        if in_fence {
            continue;
        }
        for (_, target) in markdown_links(line) {
            push_target(&target, &mut out);
        }
        for (_, id) in reference_uses(line) {
            if let Some(target) = by_id.get(&id) {
                push_target(target, &mut out);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn language_twins_match_links() {
    let mut errors = Vec::new();
    for name in twinned_docs() {
        let twin = twin_name(&name);
        if link_files(&name) != link_files(&twin) {
            errors.push(format!(
                "`{name}` links {:?} but `{twin}` links {:?}",
                link_files(&name),
                link_files(&twin)
            ));
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "language twins link different files:\n{}\n",
        errors.join("\n")
    );
}

/// Bilingual single-file documents must carry both language sections.
#[test]
fn inline_bilingual_files_carry_both_languages() {
    let root = common::repo_root();
    let files = [("SECURITY.md", "## EN", "## zh-TW")];
    let mut errors = Vec::new();
    for (name, en, zh) in files {
        let body = read_text(root.join(name)).unwrap_or_else(|_| panic!("read {name}"));
        if !body.contains(en) {
            errors.push(format!("`{name}` lost its `{en}` section"));
        }
        if !body.contains(zh) {
            errors.push(format!("`{name}` lost its `{zh}` section"));
        }
    }
    assert!(
        errors.is_empty(),
        "bilingual files split:\n{}\n",
        errors.join("\n")
    );
}

/// Planted gaps, one per review finding: each fails on the old checker and
/// passes on the new one.
#[test]
fn planted_prefix_name_is_not_a_word_hit() {
    // The review's counterexample: the tree holds `WEFTON_MCP_MAX_CALLS`,
    // the document invents the shorter `WEFTON_MCP_MAX_CALL`.
    let corpus = "static WEFTON_MCP_MAX_CALLS: u32 = 1;";
    assert!(
        corpus.contains("WEFTON_MCP_MAX_CALL"),
        "old substring logic accepts the invented name"
    );
    assert!(
        !corpus_contains_word(corpus, "WEFTON_MCP_MAX_CALL"),
        "word logic must refuse the prefix"
    );
    assert!(corpus_contains_word(corpus, "WEFTON_MCP_MAX_CALLS"));
    assert!(corpus_contains_word("use foo::bar;", "foo::bar"));
}

#[test]
fn planted_new_document_is_found_by_pattern() {
    let root = std::env::temp_dir().join(format!("docrun-discovery-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["docs", "docs/extending", "assets/skills/brand-new"] {
        std::fs::create_dir_all(root.join(dir)).expect("fixture dir");
    }
    for name in common::DOC_ROOT_FILES {
        std::fs::write(root.join(name), "# fixture\n").expect("fixture root");
    }
    // A new document nobody listed: pattern discovery must cover it without
    // touching the test.
    std::fs::write(root.join("docs/added-later.md"), "# new\n").expect("fixture doc");
    std::fs::write(root.join("assets/skills/brand-new/SKILL.md"), "# new\n")
        .expect("fixture skill");
    // Include material under the extending notes in document discovery.
    std::fs::write(root.join("docs/extending/TEMPLATE.md"), "# template\n")
        .expect("fixture template");
    let files = common::doc_files_in(&root);
    let relative: Vec<String> = files
        .iter()
        .map(|path| {
            path.strip_prefix(&root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert!(
        relative.iter().any(|name| name == "docs/added-later.md"),
        "pattern walk misses the new document: {relative:?}"
    );
    assert!(
        relative
            .iter()
            .any(|name| name == "assets/skills/brand-new/SKILL.md"),
        "pattern walk misses the new skill: {relative:?}"
    );
    assert!(
        relative
            .iter()
            .any(|name| name == "docs/extending/TEMPLATE.md"),
        "pattern walk misses the template material: {relative:?}"
    );
    std::fs::remove_dir_all(&root).expect("fixture cleanup");
}

#[test]
fn planted_reference_link_without_definition_is_flagged() {
    let uses = reference_uses("See [the guide][guide-link] for details.");
    assert_eq!(
        uses,
        vec![("the guide".to_string(), "guide-link".to_string())]
    );
    let defs = link_definitions("[guide-link]: docs/guide.md\n");
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].0, "guide-link");
    // End to end: a use with no definition is an error, and a definition
    // pointing at a missing anchor is an error too.
    let root = std::env::temp_dir().join(format!("docrun-reflink-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("docs")).expect("fixture dir");
    std::fs::write(root.join("docs/guide.md"), "# Guide\n").expect("fixture doc");
    let file = root.join("planted.md");
    let anchors = BTreeSet::new();
    let missing = check_link_target(
        &root,
        &file,
        "planted.md",
        &anchors,
        1,
        "[the guide][guide-link]",
        "docs/guide.md#no-such-heading",
    );
    assert!(
        missing.iter().any(|error| error.contains("no heading")),
        "missing anchor passes: {missing:?}"
    );
    let hit = check_link_target(
        &root,
        &file,
        "planted.md",
        &anchors,
        1,
        "[the guide][guide-link]",
        "docs/guide.md#guide",
    );
    assert!(hit.is_empty(), "good reference link fails: {hit:?}");
    std::fs::remove_dir_all(&root).expect("fixture cleanup");
}

#[test]
fn planted_missing_bare_filename_is_flagged() {
    let tree = vec!["crates/wefton/src/main.rs".to_string()];
    let top: BTreeSet<String> = ["crates".to_string()].into_iter().collect();
    let missing = check_tree_path("planted.md", 1, "nosuchfile.rs", &top, &tree);
    assert!(
        missing.iter().any(|error| error.contains("names missing")),
        "missing bare name passes: {missing:?}"
    );
    assert!(
        check_tree_path("planted.md", 1, "main.rs", &top, &tree).is_empty(),
        "existing bare name fails"
    );
    // Created at use time, not in the checkout: allowed with its reason.
    assert!(
        check_tree_path("planted.md", 1, "brief.md", &top, &tree).is_empty(),
        "use-created bare name fails"
    );
}
