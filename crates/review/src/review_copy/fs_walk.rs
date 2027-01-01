use std::path::{Component, Path};

/// The caller checks the directories crossed by `..` against the same
/// commit. Cancelling a link or a missing component would change the target.
pub(crate) fn resolve_link_target(
    root: &Path,
    base_dir: &str,
    target: &Path,
) -> Option<(String, Vec<String>)> {
    let (base_dir, target) = if target.is_absolute() {
        #[cfg(windows)]
        return resolve_windows_absolute(root, target).map(|path| (path, Vec::new()));
        #[cfg(not(windows))]
        {
            // A backslash is part of a Unix name. Walk the suffix from
            // the root, with the same parent checks as a relative link.
            ("", target.strip_prefix(root).ok()?)
        }
    } else {
        (base_dir, target)
    };
    let mut parts: Vec<String> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').map(str::to_string).collect()
    };
    let mut crossed = Vec::new();
    let mut known = parts.len();
    for part in target.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => return None,
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() > known {
                    if crossed.len() >= super::MAX_SYMLINK_HOPS {
                        return None;
                    }
                    crossed.push(parts.join("/"));
                }
                parts.pop()?;
                known = known.min(parts.len());
            }
            Component::Normal(piece) => parts.push(piece.to_str()?.to_owned()),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((parts.join("/"), crossed))
}

#[cfg(windows)]
fn resolve_windows_absolute(root: &Path, target: &Path) -> Option<String> {
    fn components(path: &Path) -> Option<Vec<String>> {
        let text = path.to_str()?.replace('\\', "/");
        let text = if text
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("//?/UNC/"))
        {
            format!("//{}", &text[8..])
        } else if let Some(rest) = text.strip_prefix("//?/") {
            rest.to_string()
        } else {
            text
        };
        let mut parts = Vec::new();
        for component in Path::new(&text).components() {
            match component {
                Component::Prefix(prefix) => parts.push(prefix.as_os_str().to_str()?.to_string()),
                Component::RootDir => parts.push("/".to_string()),
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::Normal(value) => parts.push(value.to_str()?.to_string()),
            }
        }
        Some(parts)
    }
    let root = components(root)?;
    let target = components(target)?;
    if target.len() <= root.len()
        || !root
            .iter()
            .zip(&target)
            .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
    {
        return None;
    }
    Some(target[root.len()..].join("/"))
}

pub(crate) fn rebase_target(candidate: &str, link_dir: &str) -> String {
    let link_parts: Vec<&str> = if link_dir.is_empty() {
        Vec::new()
    } else {
        link_dir.split('/').collect()
    };
    let candidate_parts: Vec<&str> = candidate.split('/').collect();
    let common = link_parts
        .iter()
        .zip(candidate_parts.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut out = vec![".."; link_parts.len().saturating_sub(common)];
    out.extend(candidate_parts[common..].iter().copied());
    if out.is_empty() {
        ".".to_string()
    } else {
        out.join("/")
    }
}

fn escape_json(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(super) fn descriptor_text_with_commit(
    envelope: &Path,
    root: &Path,
    worktree: &Path,
    commit: Option<&str>,
    base: Option<&str>,
) -> String {
    let envelope_text = escape_json(&envelope.to_string_lossy());
    let root_text = escape_json(&root.to_string_lossy());
    let worktree_text = escape_json(&worktree.to_string_lossy());
    let commit_text = commit.map_or(String::new(), |sha| {
        format!(",\"commit\":\"{}\"", escape_json(sha))
    });
    let base_text = base.map_or(String::new(), |sha| {
        format!(",\"base\":\"{}\"", escape_json(sha))
    });
    format!(
        "{{\"root_dir\":\"{envelope_text}\",\"source\":\"{worktree_text}\",\"dirs\":[\"{root_text}\",\"{envelope_text}\"]{commit_text}{base_text}}}"
    )
}

fn read_quoted(text: &str, mut index: usize) -> Option<(String, usize)> {
    if text.as_bytes().get(index) != Some(&b'"') {
        return None;
    }
    index += 1;
    let mut out = String::new();
    loop {
        let rest = text.get(index..)?;
        let mut chars = rest.chars();
        match chars.next()? {
            '"' => return Some((out, index + 1)),
            '\\' => {
                let escaped = chars.next()?;
                match escaped {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    _ => {
                        out.push('\\');
                        out.push(escaped);
                    }
                }
                index += 1 + escaped.len_utf8();
            }
            other => {
                out.push(other);
                index += other.len_utf8();
            }
        }
    }
}

fn find_value(text: &str, key: &str) -> Option<usize> {
    let quoted = format!("\"{key}\"");
    let mut search = 0;
    while let Some(found) = text[search..].find(&quoted) {
        let mut index = search + found + quoted.len();
        while text.as_bytes().get(index) == Some(&b' ') {
            index += 1;
        }
        if text.as_bytes().get(index) != Some(&b':') {
            search += found + 1;
            continue;
        }
        index += 1;
        while text.as_bytes().get(index) == Some(&b' ') {
            index += 1;
        }
        return Some(index);
    }
    None
}

pub(crate) fn parse_descriptor(text: &str) -> Option<(String, Vec<String>)> {
    let root_start = find_value(text, "root_dir")?;
    let (root_dir, _) = read_quoted(text, root_start)?;
    let dirs_start = find_value(text, "dirs")?;
    if text.as_bytes().get(dirs_start) != Some(&b'[') {
        return Some((root_dir, vec![String::new()]));
    }
    let mut dirs = Vec::new();
    let mut index = dirs_start + 1;
    loop {
        while matches!(text.as_bytes().get(index), Some(b' ') | Some(b',')) {
            index += 1;
        }
        if text.as_bytes().get(index) == Some(&b']') {
            break;
        }
        let Some((value, next)) = read_quoted(text, index) else {
            return Some((root_dir, vec![String::new()]));
        };
        dirs.push(value);
        index = next;
        if dirs.len() > 64 {
            break;
        }
    }
    Some((root_dir, dirs))
}

fn ordinary_text(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    text.to_string()
}

pub(crate) fn descriptor_matches_envelope(
    descriptor: &(String, Vec<String>),
    envelope: &Path,
) -> bool {
    let Some(root) = envelope.parent() else {
        return false;
    };
    ordinary_text(&descriptor.0) == ordinary_text(&envelope.to_string_lossy())
        && descriptor.1.len() == 2
        && ordinary_text(&descriptor.1[0]) == ordinary_text(&root.to_string_lossy())
        && ordinary_text(&descriptor.1[1]) == ordinary_text(&envelope.to_string_lossy())
}
