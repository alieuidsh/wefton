use std::io::Write;
use std::path::{Path, PathBuf};

use super::src_scan::ScanCrate;

const RULE: &str = "S6";

fn message(item: &str) -> String {
    format!(
        "linux-gated harness item `{item}` used without a target_os linux gate / 在缺少 target_os linux 閘門的情況下使用了 linux 限定的 harness 項目 `{item}`"
    )
}

struct Attr {
    start: usize,
    end: usize,
    inner: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ident,
    Colon2,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semi,
    Star,
    Comma,
}

struct Tok {
    kind: Kind,
    line: usize,
    start: usize,
    end: usize,
}

struct File {
    masked: Vec<u8>,
    attrs: Vec<Attr>,
    toks: Vec<Tok>,
    closer: std::collections::HashMap<usize, usize>,
    depth: Vec<usize>,
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn string_open(b: &[u8], i: usize) -> Option<(usize, Option<usize>)> {
    let mut p = i;
    if p < b.len() && (b[p] == b'b' || b[p] == b'c') {
        let q = p + 1;
        if b.get(q) == Some(&b'r') {
            p = q;
        } else if b.get(q) == Some(&b'"') {
            return Some((q + 1, None));
        } else {
            return None;
        }
    }
    if b.get(p) == Some(&b'r') {
        p += 1;
        let hashes = p;
        while b.get(p) == Some(&b'#') {
            p += 1;
        }
        if b.get(p) == Some(&b'"') {
            return Some((p + 1, Some(p - hashes)));
        }
        return None;
    }
    if b.get(i) == Some(&b'"') {
        return Some((i + 1, None));
    }
    None
}

fn char_end(text: &str, q: usize) -> Option<usize> {
    let b = text.as_bytes();
    if b.get(q) != Some(&b'\'') {
        return None;
    }
    let mut p = q + 1;
    if b.get(p) == Some(&b'\\') {
        p += 1;
        if b.get(p) == Some(&b'u') && b.get(p + 1) == Some(&b'{') {
            p += 2;
            while p < b.len() && b[p] != b'}' {
                p += 1;
            }
            p += usize::from(p < b.len());
        } else if b.get(p) == Some(&b'x') {
            p += 3;
        } else {
            p += usize::from(p < b.len());
        }
    } else {
        let len = text[q + 1..].chars().next().map_or(0, char::len_utf8);
        if len == 0 || b[q + 1] == b'\n' {
            return None;
        }
        p += len;
    }
    if b.get(p) == Some(&b'\'') {
        Some(p + 1)
    } else {
        None
    }
}

fn mask(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b.get(i..i + 2) == Some(b"//") {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        if b.get(i..i + 2) == Some(b"/*") {
            let mut depth = 1;
            out.extend_from_slice(b"  ");
            i += 2;
            while i < b.len() && depth > 0 {
                if b.get(i..i + 2) == Some(b"/*") {
                    depth += 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else if b.get(i..i + 2) == Some(b"*/") {
                    depth -= 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else {
                    out.push(if b[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
            }
            continue;
        }
        if let Some((content, raw)) = string_open(b, i) {
            while out.len() < content {
                out.push(b[i]);
                i += 1;
            }
            if let Some(hashes) = raw {
                let mut p = content;
                loop {
                    let closed = b.get(p) == Some(&b'"')
                        && (0..hashes).all(|h| b.get(p + 1 + h) == Some(&b'#'));
                    if closed || p >= b.len() {
                        break;
                    }
                    out.push(if b[p] == b'\n' { b'\n' } else { b' ' });
                    p += 1;
                }
                for _ in 0..1 + hashes {
                    if p >= b.len() {
                        break;
                    }
                    out.push(b[p]);
                    p += 1;
                }
                i = p;
            } else {
                let mut p = content;
                while p < b.len() {
                    if b[p] == b'\\' {
                        out.push(b' ');
                        p += 1;
                        if p < b.len() {
                            out.push(if b[p] == b'\n' { b'\n' } else { b' ' });
                            p += 1;
                        }
                    } else if b[p] == b'"' {
                        out.push(b'"');
                        p += 1;
                        break;
                    } else {
                        out.push(if b[p] == b'\n' { b'\n' } else { b' ' });
                        p += 1;
                    }
                }
                i = p;
            }
            continue;
        }
        if b[i] == b'\'' || (b[i] == b'b' && b.get(i + 1) == Some(&b'\'')) {
            if b[i] == b'b' {
                out.push(b' ');
                i += 1;
            }
            if let Some(end) = char_end(text, i) {
                while i < end {
                    out.push(b' ');
                    i += 1;
                }
            } else {
                out.push(b[i]);
                i += 1;
            }
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn line_of(starts: &[usize], at: usize) -> usize {
    starts.partition_point(|s| *s <= at)
}

fn parse(text: &str) -> File {
    let masked = mask(text);
    let b = masked.as_slice();
    let mut starts = vec![0];
    for (i, c) in masked.iter().enumerate() {
        if *c == b'\n' {
            starts.push(i + 1);
        }
    }
    let mut attrs = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'#' {
            let inner = b.get(i + 1) == Some(&b'!');
            let open = if inner { i + 2 } else { i + 1 };
            if b.get(open) == Some(&b'[') {
                let mut depth = 0;
                let mut p = open;
                while p < b.len() {
                    if b[p] == b'"' {
                        p += 1;
                        while p < b.len() && b[p] != b'"' {
                            p += 1;
                        }
                        p += usize::from(p < b.len());
                    } else if b[p] == b'[' {
                        depth += 1;
                        p += 1;
                    } else if b[p] == b']' {
                        depth -= 1;
                        p += 1;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        p += 1;
                    }
                }
                if depth == 0 {
                    attrs.push(Attr {
                        start: i,
                        end: p,
                        inner,
                    });
                    i = p;
                    continue;
                }
            }
        }
        i += 1;
    }
    let mut toks = Vec::new();
    let mut j = 0;
    while j < b.len() {
        let line = line_of(&starts, j);
        if ident_start(b[j]) {
            let from = j;
            while j < b.len() && ident_cont(b[j]) {
                j += 1;
            }
            if masked[from..j] == *b"r"
                && b.get(j) == Some(&b'#')
                && b.get(j + 1).is_some_and(|c| ident_start(*c))
            {
                let from = j + 1;
                j = from + 1;
                while j < b.len() && ident_cont(b[j]) {
                    j += 1;
                }
                toks.push(Tok {
                    kind: Kind::Ident,
                    line,
                    start: from,
                    end: j,
                });
            } else {
                toks.push(Tok {
                    kind: Kind::Ident,
                    line,
                    start: from,
                    end: j,
                });
            }
            continue;
        }
        if b.get(j..j + 2) == Some(b"::") {
            toks.push(Tok {
                kind: Kind::Colon2,
                line,
                start: j,
                end: j + 2,
            });
            j += 2;
            continue;
        }
        let kind = match b[j] {
            b'{' => Some(Kind::LBrace),
            b'}' => Some(Kind::RBrace),
            b'(' => Some(Kind::LParen),
            b')' => Some(Kind::RParen),
            b'[' => Some(Kind::LBracket),
            b']' => Some(Kind::RBracket),
            b';' => Some(Kind::Semi),
            b'*' => Some(Kind::Star),
            b',' => Some(Kind::Comma),
            _ => None,
        };
        if let Some(kind) = kind {
            toks.push(Tok {
                kind,
                line,
                start: j,
                end: j + 1,
            });
        }
        j += 1;
    }
    let mut closer = std::collections::HashMap::new();
    let mut depth = vec![0; toks.len()];
    let mut stack: Vec<(Kind, usize)> = Vec::new();
    for (idx, tok) in toks.iter().enumerate() {
        depth[idx] = stack.len();
        match tok.kind {
            Kind::LBrace | Kind::LParen | Kind::LBracket => stack.push((tok.kind, idx)),
            Kind::RBrace | Kind::RParen | Kind::RBracket => {
                let want = match tok.kind {
                    Kind::RBrace => Kind::LBrace,
                    Kind::RParen => Kind::LParen,
                    _ => Kind::LBracket,
                };
                if stack.last().is_some_and(|s| s.0 == want) {
                    closer.insert(stack.pop().unwrap().1, idx);
                } else {
                    stack.clear();
                }
            }
            _ => {}
        }
    }
    File {
        masked,
        attrs,
        toks,
        closer,
        depth,
    }
}

fn is_linux_gate(text: &str, attr: &Attr) -> bool {
    let mut body = &text[attr.start..attr.end];
    body = body.strip_prefix('#').unwrap_or(body);
    body = body.strip_prefix('!').unwrap_or(body);
    body = body.strip_prefix('[').unwrap_or(body);
    body = body.strip_suffix(']').unwrap_or(body);
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    compact == "cfg(target_os=\"linux\")"
}

fn path_value(text: &str, attr: &Attr) -> Option<String> {
    let body = text[attr.start..attr.end].trim();
    let body = body.strip_prefix('#')?.trim_start();
    let body = body.strip_prefix('!').unwrap_or(body).trim_start();
    let body = body.strip_prefix('[')?.trim_start();
    let body = body.strip_suffix(']')?.trim_end();
    let rest = body.strip_prefix("path")?;
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    rest.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .map(str::to_owned)
}

fn in_attr(file: &File, at: usize) -> bool {
    file.attrs.iter().any(|a| a.start <= at && at < a.end)
}

fn resolve_harness(tests_dir: &Path, text: &str, file: &File) -> Option<PathBuf> {
    for (n, tok) in file.toks.iter().enumerate() {
        if tok.kind != Kind::Ident || !is_word(&file.masked, tok.start, b"mod") {
            continue;
        }
        let (Some(name), Some(after)) = (file.toks.get(n + 1), file.toks.get(n + 2)) else {
            continue;
        };
        if name.kind != Kind::Ident || !is_word(&file.masked, name.start, b"harness") {
            continue;
        }
        if after.kind == Kind::LBrace {
            return None;
        }
        if after.kind != Kind::Semi {
            continue;
        }
        let mut cursor = tok.start;
        let mut path: Option<String> = None;
        loop {
            let mut found: Option<&Attr> = None;
            for attr in &file.attrs {
                if attr.end <= cursor
                    && file.masked[attr.end..cursor]
                        .iter()
                        .all(|c| c.is_ascii_whitespace())
                    && found.is_none_or(|f| attr.end > f.end)
                {
                    found = Some(attr);
                }
            }
            let Some(attr) = found else {
                break;
            };
            if path.is_none() {
                path = path_value(text, attr);
            }
            cursor = attr.start;
        }
        if let Some(value) = path {
            let joined = tests_dir.join(&value);
            let candidate = if joined.is_dir() {
                joined.join("mod.rs")
            } else {
                joined
            };
            return candidate.is_file().then_some(candidate);
        }
        for candidate in [
            tests_dir.join("harness/mod.rs"),
            tests_dir.join("harness.rs"),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    None
}

fn is_word(masked: &[u8], at: usize, word: &[u8]) -> bool {
    masked[at..].starts_with(word)
        && !masked
            .get(at + word.len())
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

fn skip_modifiers(file: &File, mut n: usize) -> Option<usize> {
    let word = |n: usize| file.toks.get(n).map(|t| word_at(file, t));
    loop {
        let tok = file.toks.get(n)?;
        if tok.kind != Kind::Ident {
            return Some(n);
        }
        let text = word(n).unwrap_or_default();
        if text == b"pub" {
            n += 1;
            if file.toks.get(n).is_some_and(|t| t.kind == Kind::LParen) {
                n = file.closer.get(&n).map_or(file.toks.len(), |c| c + 1);
            }
        } else if text == b"unsafe"
            || text == b"async"
            || text == b"extern"
            || (text == b"const" && word(n + 1).is_some_and(|w| w == b"fn"))
        {
            n += 1;
        } else {
            return Some(n);
        }
    }
}

fn word_at<'a>(file: &'a File, tok: &Tok) -> &'a [u8] {
    &file.masked[tok.start..tok.end]
}

fn modifiers_have_pub(file: &File, first: usize) -> bool {
    let mut n = first;
    while let Some(tok) = file.toks.get(n) {
        if tok.kind != Kind::Ident {
            return false;
        }
        let text = word_at(file, tok);
        if text == b"pub" {
            return true;
        }
        if text == b"unsafe" || text == b"async" || text == b"extern" {
            n += 1;
            continue;
        }
        let next_is_fn = file
            .toks
            .get(n + 1)
            .is_some_and(|t| t.kind == Kind::Ident && word_at(file, t) == b"fn");
        if text == b"const" && next_is_fn {
            n += 1;
            continue;
        }
        return false;
    }
    false
}

fn item_name(file: &File, n: usize, with_pub: bool, names: &mut Vec<String>) {
    let tok = match file.toks.get(n) {
        Some(t) => t,
        None => return,
    };
    if tok.kind != Kind::Ident {
        return;
    }
    let keyword = word_at(file, tok);
    if keyword == b"use" {
        if !with_pub {
            return;
        }

        let mut m = n + 1;
        while m < file.toks.len() {
            let t = &file.toks[m];
            if t.kind == Kind::Semi {
                break;
            }
            if t.kind == Kind::Ident {
                let text = word_at(file, t);
                let prev = if m > 0 { Some(&file.toks[m - 1]) } else { None };
                let next = file.toks.get(m + 1);
                let is_kw = text == b"pub"
                    || text == b"crate"
                    || text == b"self"
                    || text == b"super"
                    || text == b"as";
                let prev_is = |kind: Kind| prev.is_some_and(|p| p.kind == kind);
                let prev_word_is =
                    |w: &[u8]| prev.is_some_and(|p| p.kind == Kind::Ident && word_at(file, p) == w);
                let next_is = |kind: Kind| next.is_some_and(|x| x.kind == kind);
                let next_word_is =
                    |w: &[u8]| next.is_some_and(|x| x.kind == Kind::Ident && word_at(file, x) == w);
                let prev_is_use = m == n + 1;
                if !is_kw
                    && !next_is(Kind::Colon2)
                    && !next_is(Kind::LBrace)
                    && !next_word_is(b"as")
                    && (prev_word_is(b"as")
                        || prev_is(Kind::Colon2)
                        || prev_is(Kind::LBrace)
                        || prev_is(Kind::Comma)
                        || prev_is_use)
                {
                    names.push(String::from_utf8_lossy(text).into_owned());
                }
            }
            m += 1;
            if m > n + 512 {
                break;
            }
        }
        return;
    }
    if keyword == b"impl" {
        return;
    }
    let mut name_idx = n + 1;
    if keyword == b"extern"
        && file
            .toks
            .get(name_idx)
            .is_some_and(|t| t.kind == Kind::Ident && word_at(file, t) == b"crate")
    {
        name_idx += 1;
    }
    if matches!(
        keyword,
        b"struct"
            | b"enum"
            | b"union"
            | b"trait"
            | b"type"
            | b"mod"
            | b"fn"
            | b"const"
            | b"static"
            | b"macro_rules"
            | b"macro"
            | b"crate"
    ) && let Some(name) = file.toks.get(name_idx)
        && name.kind == Kind::Ident
    {
        names.push(String::from_utf8_lossy(word_at(file, name)).into_owned());
    }
}

fn gated_item_names(harness: &str) -> Vec<String> {
    let file = parse(harness);
    let mut names = Vec::new();
    let mut file_gate = false;
    for attr in &file.attrs {
        if !is_linux_gate(harness, attr) {
            continue;
        }
        if attr.inner {
            if innermost_brace(&file, attr).is_none() {
                file_gate = true;
            }
            continue;
        }
        let Some(first) = file
            .toks
            .iter()
            .position(|t| t.start >= attr.end && !in_attr(&file, t.start))
        else {
            continue;
        };
        if let Some(item) = skip_modifiers(&file, first) {
            item_name(&file, item, modifiers_have_pub(&file, first), &mut names);
        }
    }
    if file_gate {
        for (n, tok) in file.toks.iter().enumerate() {
            if tok.kind == Kind::Ident && file.depth[n] == 0 {
                let keyword = word_at(&file, tok);
                if matches!(
                    keyword,
                    b"struct"
                        | b"enum"
                        | b"union"
                        | b"trait"
                        | b"type"
                        | b"mod"
                        | b"fn"
                        | b"const"
                        | b"static"
                ) && let Some(name) = file.toks.get(n + 1)
                    && name.kind == Kind::Ident
                {
                    let text = String::from_utf8_lossy(word_at(&file, name)).into_owned();
                    if !names.contains(&text) {
                        names.push(text);
                    }
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

fn innermost_brace(file: &File, attr: &Attr) -> Option<usize> {
    let mut enclosing: Option<usize> = None;
    for (open, close) in &file.closer {
        let (o, c) = (&file.toks[*open], &file.toks[*close]);
        if o.kind == Kind::LBrace
            && o.start < attr.start
            && attr.end < c.start
            && enclosing.is_none_or(|e| file.toks[e].start < o.start)
        {
            enclosing = Some(*open);
        }
    }
    enclosing
}

fn gate_spans(text: &str, file: &File) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for attr in &file.attrs {
        if !is_linux_gate(text, attr) {
            continue;
        }
        if attr.inner {
            match innermost_brace(file, attr) {
                None => spans.push((0, text.len())),
                Some(open) => {
                    let close = file.closer[&open];
                    spans.push((file.toks[open].start, file.toks[close].end));
                }
            }
            continue;
        }
        let Some(first) = file
            .toks
            .iter()
            .position(|t| t.start >= attr.end && !in_attr(file, t.start))
        else {
            continue;
        };
        let start = file.toks[first].start;
        let mut end = text.len();
        let mut k = first;
        while let Some(tok) = file.toks.get(k) {
            if tok.kind == Kind::Semi {
                end = tok.end;
                break;
            }
            if tok.kind == Kind::LBrace {
                end = file
                    .closer
                    .get(&k)
                    .map_or(text.len(), |c| file.toks[*c].end);
                break;
            }
            k += 1;
            if k > first + 4096 {
                break;
            }
        }
        spans.push((start, end.max(start)));
    }
    spans
}

fn use_spans(file: &File) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (n, tok) in file.toks.iter().enumerate() {
        if tok.kind != Kind::Ident || word_at(file, tok) != b"use" {
            continue;
        }
        let mut depth: usize = 0;
        let mut k = n + 1;
        while let Some(t) = file.toks.get(k) {
            match t.kind {
                Kind::Semi if depth == 0 => {
                    out.push((tok.start, t.end));
                    break;
                }
                Kind::LBrace => depth += 1,
                Kind::RBrace => depth = depth.saturating_sub(1),
                _ => {}
            }
            k += 1;
            if k > n + 512 {
                break;
            }
        }
    }
    out
}

fn use_leaves(file: &File) -> Vec<(Vec<String>, String)> {
    let mut out = Vec::new();
    for (n, tok) in file.toks.iter().enumerate() {
        if tok.kind != Kind::Ident || word_at(file, tok) != b"use" {
            continue;
        }
        let mut path = Vec::new();
        let mut prefixes = Vec::new();
        let mut alias = None;
        let mut k = n + 1;
        while let Some(t) = file.toks.get(k) {
            match t.kind {
                Kind::Ident if word_at(file, t) == b"as" => {
                    if let Some(binding) = file.toks.get(k + 1).filter(|t| t.kind == Kind::Ident) {
                        alias = Some(String::from_utf8_lossy(word_at(file, binding)).into_owned());
                        k += 1;
                    }
                }
                Kind::Ident | Kind::Star => {
                    path.push(String::from_utf8_lossy(word_at(file, t)).into_owned());
                }
                Kind::LBrace => prefixes.push(path.len()),
                Kind::Comma | Kind::RBrace | Kind::Semi => {
                    let prefix = prefixes.last().copied().unwrap_or(0);
                    if path.len() > prefix {
                        let mut leaf = path.clone();
                        if leaf.len() > 1 && leaf.last().is_some_and(|s| s == "self") {
                            leaf.pop();
                        }
                        let binding = alias.take().unwrap_or_else(|| leaf.last().unwrap().clone());
                        out.push((leaf, binding));
                    }
                    path.truncate(prefix);
                    alias = None;
                    if t.kind == Kind::RBrace {
                        prefixes.pop();
                        path.truncate(prefixes.last().copied().unwrap_or(0));
                    } else if t.kind == Kind::Semi {
                        break;
                    }
                }
                _ => {}
            }
            k += 1;
        }
    }
    out
}

fn harness_imports(file: &File, gated: &[String]) -> Vec<(String, String)> {
    let aliases = harness_aliases(file);
    let mut out = Vec::new();
    for (path, binding) in use_leaves(file) {
        let Some((item, prefix)) = path.split_last() else {
            continue;
        };
        if !prefix.iter().any(|p| p == "harness" || aliases.contains(p)) {
            continue;
        }
        if item == "*" {
            out.extend(gated.iter().map(|g| (g.clone(), g.clone())));
        } else if gated.contains(item) {
            out.push((binding, item.clone()));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn is_introducer(name: &[u8]) -> bool {
    const INTRODUCERS: &[&[u8]] = &[
        b"as", b"use", b"mod", b"struct", b"enum", b"union", b"trait", b"type", b"fn", b"const",
        b"static", b"impl", b"let", b"mut", b"ref", b"extern", b"crate", b"pub", b"unsafe",
        b"async", b"self", b"super",
    ];
    INTRODUCERS.contains(&name)
}

fn harness_aliases(file: &File) -> Vec<String> {
    let leaves = use_leaves(file);
    let mut out = Vec::new();
    loop {
        let before = out.len();
        for (path, binding) in &leaves {
            let Some((module, prefix)) = path.split_last() else {
                continue;
            };
            if prefix
                .iter()
                .all(|p| matches!(p.as_str(), "crate" | "self" | "super"))
                && (module == "harness" || out.contains(module))
                && binding != "harness"
                && !out.contains(binding)
            {
                out.push(binding.clone());
            }
        }
        if out.len() == before {
            break;
        }
    }
    out.sort();
    out
}

fn find_uses(file: &File, gated: &[String]) -> Vec<(usize, usize, String)> {
    let is_gated = |name: &[u8]| gated.iter().find(|g| g.as_bytes() == name).cloned();
    let mut out = Vec::new();
    let imports = use_spans(file);
    let in_import = |at: usize| imports.iter().any(|(s, e)| *s <= at && at < *e);
    let aliases = harness_aliases(file);
    let mut n = 0;
    while n < file.toks.len() {
        let scoped = file.toks[n].kind == Kind::Ident
            && word_at(file, &file.toks[n]) == b"crate"
            && file.toks.get(n + 1).is_some_and(|t| t.kind == Kind::Colon2)
            && file
                .toks
                .get(n + 2)
                .is_some_and(|t| t.kind == Kind::Ident && word_at(file, t) == b"harness");
        let direct = file.toks[n].kind == Kind::Ident
            && word_at(file, &file.toks[n]) == b"harness"
            && file.toks.get(n + 1).is_some_and(|t| t.kind == Kind::Colon2);
        let aliased = file.toks[n].kind == Kind::Ident
            && aliases
                .iter()
                .any(|a| a.as_bytes() == word_at(file, &file.toks[n]))
            && file.toks.get(n + 1).is_some_and(|t| t.kind == Kind::Colon2);
        if !scoped && !direct && !aliased {
            n += 1;
            continue;
        }
        let mut k = if scoped { n + 3 } else { n + 2 };
        if file.toks.get(k).is_some_and(|t| t.kind == Kind::Star) {
            let star = &file.toks[k];
            for g in gated {
                out.push((star.start, star.line, g.clone()));
            }
            n = k + 1;
            continue;
        }
        if file.toks.get(k).is_some_and(|t| t.kind == Kind::LBrace) {
            let close = file.closer.get(&k).copied();
            let mut m = k + 1;
            while m < file.toks.len() && close.is_none_or(|c| m < c) {
                if file.toks[m].kind == Kind::Ident
                    && let Some(g) = is_gated(word_at(file, &file.toks[m]))
                {
                    out.push((file.toks[m].start, file.toks[m].line, g));
                }
                m += 1;
            }
            n = close.map_or(m, |c| c + 1);
            continue;
        }
        let mut advanced = false;
        while file.toks.get(k).is_some_and(|t| t.kind == Kind::Ident) {
            if let Some(g) = is_gated(word_at(file, &file.toks[k])) {
                out.push((file.toks[k].start, file.toks[k].line, g));
            }
            if file.toks.get(k + 1).is_some_and(|t| t.kind == Kind::Colon2)
                && file.toks.get(k + 2).is_some_and(|t| t.kind == Kind::Ident)
            {
                k += 2;
                advanced = true;
            } else {
                k += 1;
                break;
            }
        }
        n = if advanced || k > n + 2 { k } else { n + 1 };
    }

    let bound = harness_imports(file, gated);
    if !bound.is_empty() {
        for (m, tok) in file.toks.iter().enumerate() {
            if tok.kind != Kind::Ident || in_attr(file, tok.start) || in_import(tok.start) {
                continue;
            }
            if file.toks.get(m.wrapping_sub(1)).is_some_and(|p| {
                p.kind == Kind::Colon2 || (p.kind == Kind::Ident && is_introducer(word_at(file, p)))
            }) {
                continue;
            }

            let name = word_at(file, tok);
            if let Some((_, item)) = bound.iter().find(|(b, _)| b.as_bytes() == name) {
                out.push((tok.start, tok.line, item.clone()));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn report_io(out: &mut dyn Write, krate: &ScanCrate, path: &Path, message: &str) {
    let relative = path.strip_prefix(&krate.dir).unwrap_or(path);
    let display = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let _ = writeln!(
        out,
        "FAIL check-src {} {display}:1 IO {message} / 無法讀取輸入：{message}",
        krate.name
    );
}

pub fn scan_crates(crates: &[ScanCrate], out: &mut dyn Write) -> usize {
    let mut failures = 0;
    for krate in crates {
        let tests = krate.dir.join("tests");
        failures += scan_test_dir(krate, &tests, out);
        failures += scan_test_dir(krate, &tests.join("it"), out);
    }
    failures
}

fn scan_test_dir(krate: &ScanCrate, tests: &Path, out: &mut dyn Write) -> usize {
    let mut failures = 0;
    let entries = match std::fs::read_dir(tests) {
        Ok(entries) => entries,
        Err(e) => {
            if tests.is_dir() {
                report_io(out, krate, tests, &e.to_string());
                failures += 1;
            }
            return failures;
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => files.push(entry.path()),
            Err(e) => {
                report_io(out, krate, tests, &e.to_string());
                failures += 1;
            }
        }
    }
    files.sort();
    for path in files {
        if !path.is_file() || path.extension() != Some(std::ffi::OsStr::new("rs")) {
            continue;
        }
        if path.file_stem() == Some(std::ffi::OsStr::new("harness")) {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                report_io(out, krate, &path, &e.to_string());
                failures += 1;
                continue;
            }
        };
        let file = parse(&text);
        let harness_path = resolve_harness(tests, &text, &file).or_else(|| {
            if tests.ends_with("it")
                && text
                    .lines()
                    .any(|line| line.trim() == "use crate::harness;")
            {
                [tests.join("harness/mod.rs"), tests.join("harness.rs")]
                    .into_iter()
                    .find(|candidate| candidate.is_file())
            } else {
                None
            }
        });
        let Some(harness_path) = harness_path else {
            continue;
        };
        let harness = match std::fs::read_to_string(&harness_path) {
            Ok(harness) => harness,
            Err(e) => {
                let relative = harness_path
                    .strip_prefix(&krate.dir)
                    .unwrap_or(&harness_path);
                let display = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                report_io(
                    out,
                    krate,
                    &path,
                    &format!("cannot read harness file {display}: {e}"),
                );
                failures += 1;
                continue;
            }
        };
        let gated = gated_item_names(&harness);
        if gated.is_empty() {
            continue;
        }
        let spans = gate_spans(&text, &file);
        for (offset, line, item) in find_uses(&file, &gated) {
            if spans.iter().any(|(s, e)| *s <= offset && offset < *e) {
                continue;
            }
            let relative = path.strip_prefix(&krate.dir).unwrap_or(&path);
            let display = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let _ = writeln!(
                out,
                "FAIL check-src {} {display}:{line} {RULE} {}",
                krate.name,
                message(&item)
            );
            failures += 1;
        }
    }
    failures
}
