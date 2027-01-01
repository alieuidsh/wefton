//! Discover the public documentation and extract fenced and inline command examples.
//!
//! Shell examples use `<name>` for a substituted value and `<a|b>` for a
//! choice. Shell expansions such as `$HOME` keep their ordinary meaning.

use std::io::Read;
use std::path::{Path, PathBuf};

/// The public documentation surfaces checked by the command and reference tests.
pub const DOC_ROOT_FILES: &[&str] = &[
    "README.md",
    "README.zh-TW.md",
    "INSTALL_FOR_AGENTS.md",
    "SECURITY.md",
];

pub const DOC_WALK_DIRS: &[&str] = &["docs", "assets/skills"];

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Every in-scope document: the root list plus every `.md` below the walk
/// directories, minus the exceptions. New files are covered without touching
/// the test; deletions of listed roots fail loudly.
pub fn doc_files() -> Vec<PathBuf> {
    doc_files_in(&repo_root())
}

pub fn doc_files_in(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = DOC_ROOT_FILES.iter().map(|name| root.join(name)).collect();
    for dir in DOC_WALK_DIRS {
        walk_markdown(&root.join(dir), &mut files, 0);
    }
    for file in &files {
        assert!(
            file.is_file(),
            "document missing from the tree: {}",
            file.display()
        );
    }
    files.sort();
    files
}

/// Recursive `.md` walk that skips nothing but build output: `.git` and
/// `target/` never hold user documents.
fn walk_markdown(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    assert!(
        depth < 16,
        "too many document directory levels: {}",
        dir.display()
    );
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for (index, entry) in entries.enumerate() {
        assert!(
            index < 4096,
            "too many directory entries: {}",
            dir.display()
        );
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == "target" {
            continue;
        }
        let kind = entry.file_type().expect("document type");
        if kind.is_dir() {
            walk_markdown(&path, out, depth + 1);
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}

/// One extracted line: a logical fenced line or one inline backtick span.
pub struct Snippet {
    /// Root-relative file name for failure messages.
    pub file: String,
    /// 1-based line number of the snippet start.
    pub line: usize,
    pub text: String,
    /// True for fenced code lines, false for inline backtick spans.
    pub fenced: bool,
    /// True for the README `--help` excerpt blocks, which the command test
    /// checks against the generated help instead of parsing as commands.
    pub excerpt_help: bool,
    /// Fence info string (`sh`, `rust`, `json`, ...) for fenced lines, empty
    /// for inline spans.
    pub fence_info: String,
}

/// One runnable `wefton ...` line from the user documents, in document
/// order: every fenced line whose shell segment names the `wefton` program,
/// plus every inline span that spells a full invocation (launcher-led or
/// bare). Prose mentions (`Installed wefton to ...`, `wefton CLI`) are not
/// collected, and neither are group-first prose shorthands (`setup fetch
/// --check`), which only the command checker reads.
pub struct RunnableCommand {
    /// Root-relative file name for failure messages.
    pub file: String,
    /// 1-based line number of the snippet start.
    pub line: usize,
    /// The command tail from the `wefton` word onward.
    pub raw: String,
    pub fenced: bool,
}

/// Every runnable `wefton` line in every in-scope document, in order. This
/// is the one collection point: the command checker and the bilingual
/// command-equality test both read it, so a line counts the same way in
/// both.
pub fn runnable_commands() -> Vec<RunnableCommand> {
    let mut out = Vec::new();
    for snippet in snippets() {
        if snippet.excerpt_help {
            continue;
        }
        if snippet.fenced {
            if snippet.text.starts_with("Usage:") {
                continue;
            }
            for segment in shell_segments(&snippet.text) {
                let Some(tail) = wefton_tail(&segment) else {
                    continue;
                };
                let words = tokenize(tail);
                if words.len() < 2 || words[0] != "wefton" {
                    continue;
                }
                out.push(RunnableCommand {
                    file: snippet.file.clone(),
                    line: snippet.line,
                    raw: tail.to_string(),
                    fenced: true,
                });
            }
            continue;
        }
        let text = snippet.text.trim();
        let Some(tail) = wefton_tail(text) else {
            continue;
        };
        let words = tokenize(tail);
        // Full invocations start with `wefton`, or follow a launcher
        // (`ssh user@host wefton mcp`, `wsl.exe ... -- wefton mcp`).
        // Anything else (`Installed wefton to ...`) is output prose.
        let head = text.strip_suffix(tail).unwrap_or("").trim();
        let launched = head.is_empty()
            || program_path(head)
            || head.starts_with("ssh ")
            || (head.starts_with("wsl.exe") && head.ends_with("--"));
        // A bare `wefton` or prose (`wefton CLI`) is skipped: commands
        // continue lowercase, with `-`, `<` or `$`.
        let runnable = launched
            && words.len() >= 2
            && words[0] == "wefton"
            && words[1].chars().next().is_some_and(|head| {
                head.is_lowercase() || head == '-' || head == '<' || head == '$'
            });
        if runnable {
            out.push(RunnableCommand {
                file: snippet.file.clone(),
                line: snippet.line,
                raw: tail.to_string(),
                fenced: false,
            });
        }
    }
    out
}

/// Pull every fenced logical line and every inline backtick span out of every
/// in-scope document, each tagged with file and line.
pub fn snippets() -> Vec<Snippet> {
    let root = repo_root();
    let mut out = Vec::new();
    for file in doc_files() {
        let name = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let mut body = String::new();
        std::fs::File::open(&file)
            .unwrap_or_else(|err| panic!("open {}: {err}", file.display()))
            .take(1024 * 1024 + 1)
            .read_to_string(&mut body)
            .unwrap_or_else(|err| panic!("read {}: {err}", file.display()));
        assert!(
            body.len() <= 1024 * 1024,
            "document exceeds 1 MiB: {}",
            file.display()
        );
        extract_file(&name, &body, &mut out);
    }
    out
}

fn extract_file(file: &str, body: &str, out: &mut SnippetVec) {
    let lines: Vec<&str> = body.lines().collect();
    let mut index = 0;
    // Last non-empty prose line, to recognize the `--help` excerpt fences.
    let mut last_prose = String::new();
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        if trimmed.starts_with("```") {
            let info = trimmed
                .trim_start_matches('`')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_lowercase();
            index += 1;
            let mut block: Vec<(usize, &str)> = Vec::new();
            while index < lines.len() && !lines[index].trim_start().starts_with("```") {
                block.push((index + 1, lines[index]));
                index += 1;
            }
            // Skip the closing fence if present.
            index += usize::from(index < lines.len());
            let excerpt = last_prose.contains("--help")
                && (last_prose.contains("includes") || last_prose.contains("包含"));
            push_fenced_lines(file, block, excerpt, &info, out);
            continue;
        }
        let trimmed_line = lines[index].trim();
        if !trimmed_line.is_empty() {
            last_prose = lines[index].to_string();
            push_inline_spans(file, index + 1, lines[index], out);
        }
        index += 1;
    }
}

type SnippetVec = Vec<Snippet>;

/// Join `\`-continued lines, drop blanks and `#` comments.
fn push_fenced_lines(
    file: &str,
    block: Vec<(usize, &str)>,
    excerpt_help: bool,
    info: &str,
    out: &mut SnippetVec,
) {
    let mut pending: Option<(usize, String)> = None;
    let flush = |pending: &mut Option<(usize, String)>, out: &mut SnippetVec| {
        if let Some((line, text)) = pending.take() {
            let text = text.trim().to_string();
            if text.is_empty() || text.starts_with('#') {
                return;
            }
            out.push(Snippet {
                file: file.to_string(),
                line,
                text,
                fenced: true,
                excerpt_help,
                fence_info: info.to_string(),
            });
        }
    };
    for (line, raw) in block {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Strip a leading `$ ` shell prompt if an author used one.
        let chunk = trimmed.strip_prefix("$ ").unwrap_or(trimmed);
        if let Some(first) = pending.as_mut() {
            first.1.push(' ');
            first.1.push_str(chunk);
        } else {
            pending = Some((line, chunk.to_string()));
        }
        let continued = pending
            .as_ref()
            .is_some_and(|(_, text)| text.trim_end().ends_with('\\'));
        if continued {
            if let Some((_, text)) = pending.as_mut() {
                let end = text.trim_end();
                let end = end.strip_suffix('\\').unwrap_or(end);
                *text = end.trim_end().to_string();
            }
            continue;
        }
        flush(&mut pending, out);
    }
    flush(&mut pending, out);
}

/// Single-backtick spans on one prose line (code fences never reach here).
fn push_inline_spans(file: &str, line: usize, text: &str, out: &mut SnippetVec) {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        // Skip double-backtick runs; only single spans are extracted.
        if bytes.get(index + 1) == Some(&b'`') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'`' {
                index += 1;
            }
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'`' {
            end += 1;
        }
        if end < bytes.len() {
            let span = &text[start..end];
            if !span.trim().is_empty() {
                out.push(Snippet {
                    file: file.to_string(),
                    line,
                    text: span.to_string(),
                    fenced: false,
                    excerpt_help: false,
                    fence_info: String::new(),
                });
            }
            index = end + 1;
        } else {
            break;
        }
    }
}

/// Split a fenced logical line into shell segments on `&&`, `||`, `;`, `|`,
/// respecting single and double quotes. `wsl.exe -d <d> -- wefton mcp` keeps
/// the `--` separator: callers look for the `wefton` word in each segment.
pub fn shell_segments(line: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(char) = chars.next() {
        if let Some(open) = quote {
            current.push(char);
            if char == open {
                quote = None;
            }
            continue;
        }
        match char {
            '\'' | '"' => {
                quote = Some(char);
                current.push(char);
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                segments.push(std::mem::take(&mut current));
            }
            '|' if chars.peek() == Some(&'|') => {
                chars.next();
                segments.push(std::mem::take(&mut current));
            }
            ';' | '|' => {
                segments.push(std::mem::take(&mut current));
            }
            _ => current.push(char),
        }
    }
    segments.push(current);
    segments
        .into_iter()
        .map(|segment| segment.trim().to_string())
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Explicit executable paths, excluding URLs and owner/repository slugs.
fn program_path(prefix: &str) -> bool {
    prefix.ends_with('/')
        && !prefix.contains(char::is_whitespace)
        && !prefix.contains("://")
        && ["./", "../", "/", "~/", "target/", "bin/"]
            .iter()
            .any(|dir| prefix.starts_with(dir))
}

/// Find the program word, returning a bare command for the shared tokenizer.
pub fn wefton_tail(segment: &str) -> Option<&str> {
    let bytes = segment.as_bytes();
    for (index, _) in segment.match_indices("wefton") {
        let end = index + "wefton".len();
        let left_ok = index == 0
            || (!is_word_byte(bytes[index - 1]) && bytes[index - 1] != b'/')
            || program_path(&segment[..index]);
        let right_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if left_ok && right_ok {
            return Some(segment[index..].trim());
        }
    }
    None
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// Tokenize a command tail: quotes glue words, `>` redirection and its target
/// are dropped, `<...>` placeholders glue across spaces, `$...`/`$(...)`
/// stay one opaque token.
pub fn tokenize(command: &str) -> Vec<String> {
    // Cut `>` / `>>` redirections. `<...>` is placeholder syntax, never
    // input redirection, so a `>` inside angle brackets never cuts.
    let mut cut = command.len();
    let mut quote: Option<char> = None;
    let mut angle: usize = 0;
    for (index, char) in command.char_indices() {
        match quote {
            Some(open) => {
                if char == open {
                    quote = None;
                }
            }
            None => match char {
                '\'' | '"' => quote = Some(char),
                '<' => angle += 1,
                '>' => {
                    if angle > 0 {
                        angle -= 1;
                    } else {
                        cut = index;
                        break;
                    }
                }
                _ => {}
            },
        }
    }
    let head = command[..cut].trim();
    // Quote-aware split. `$(...)` stays one token even with nested quotes
    // (`"$(readlink -f "$(command -v codex)")"`): track its paren depth.
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    quote = None;
    let mut chars = head.chars().peekable();
    let mut dollar_depth: usize = 0;
    while let Some(char) = chars.next() {
        if dollar_depth > 0 {
            current.push(char);
            match char {
                '(' => dollar_depth += 1,
                ')' => dollar_depth -= 1,
                _ => {}
            }
            in_word = true;
            continue;
        }
        if let Some(open) = quote {
            if char == '$' && chars.peek() == Some(&'(') {
                current.push(char);
                current.push(chars.next().expect("peeked paren"));
                dollar_depth = 1;
                in_word = true;
                continue;
            }
            if char == open {
                quote = None;
            } else {
                current.push(char);
            }
            continue;
        }
        match char {
            '\'' | '"' => {
                quote = Some(char);
                in_word = true;
            }
            '$' if chars.peek() == Some(&'(') => {
                current.push(char);
                current.push(chars.next().expect("peeked paren"));
                dollar_depth = 1;
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            _ => {
                current.push(char);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    // Glue `<...>` across spaces: `<runtime id>` is one placeholder.
    let mut glued: Vec<String> = Vec::new();
    let mut open: Option<String> = None;
    for word in words {
        if let Some(part) = open.as_mut() {
            part.push(' ');
            part.push_str(&word);
            if word.contains('>') {
                glued.push(open.take().expect("open placeholder"));
            }
            continue;
        }
        if word.contains('<') && !word.contains('>') {
            open = Some(word);
            continue;
        }
        glued.push(word);
    }
    if let Some(part) = open.take() {
        // Unbalanced `<`: keep the raw text so the check fails on it.
        glued.push(part);
    }
    glued
}

/// True when the token carries a `<...>` placeholder (possibly with shell
/// punctuation around it, as in `<id>[,<id>]` or `v<version>`).
pub fn carries_placeholder(token: &str) -> bool {
    match (token.find('<'), token.rfind('>')) {
        (Some(open), Some(close)) => open < close,
        _ => false,
    }
}

/// True for shell expansions and Windows `%NAME%` references: opaque values.
pub fn is_shell_value(token: &str) -> bool {
    token.contains('$') || (token.starts_with('%') && token.ends_with('%') && token.len() > 2)
}
