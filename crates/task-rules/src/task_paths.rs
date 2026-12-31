//! Declared-path overlap.
//!
//! Pure domain decisions over supplied snapshots (zero I/O):
//! - Single-pass conservative path normalization across platforms (both slash
//!   styles count as separators; case-insensitive; preserves significant
//!   trailing whitespace in path components).
//! - Component-wise containment overlap (`src` overlaps `src/x.rs`, not
//!   `srcs/x.rs`).
/// Maximum declared paths on one dispatch.
pub const DISPATCH_PATHS_MAX: usize = 64;
/// Maximum length of one declared path.
pub const DISPATCH_PATH_CHARS_MAX: usize = 512;
/// Maximum live path-bearing tasks compared on one dispatch; more refuses
/// with `dispatch_paths_unverifiable` (fail closed).
pub const DISPATCH_PATH_TASKS_MAX: usize = 256;
/// Maximum rows scanned from the task collection on one dispatch overlap
/// check; more refuses with `dispatch_paths_unverifiable` (fail closed).
pub const DISPATCH_PATH_SCANNED_MAX: usize = 100_000;

/// Why a declared path list was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathsInvalid {
    TooMany,
    Empty,
    TooLong,
    Absolute,
    Escaping,
    Control,
}

impl PathsInvalid {
    pub fn reason(&self) -> &'static str {
        match self {
            PathsInvalid::TooMany => "dispatch_paths_too_many",
            PathsInvalid::Empty
            | PathsInvalid::TooLong
            | PathsInvalid::Absolute
            | PathsInvalid::Escaping
            | PathsInvalid::Control => "dispatch_paths_invalid",
        }
    }
}

fn normalize(path: &str) -> Result<String, PathsInvalid> {
    if path.is_empty() || path.trim().is_empty() {
        return Err(PathsInvalid::Empty);
    }
    if path.chars().count() > DISPATCH_PATH_CHARS_MAX {
        return Err(PathsInvalid::TooLong);
    }
    if path.bytes().any(|b| b == 0 || (b < 0x20 && b != b'\t')) {
        return Err(PathsInvalid::Control);
    }
    let unified = path.replace('\\', "/");
    if unified.starts_with('/')
        || unified
            .bytes()
            .next()
            .is_some_and(|b| b == b'~' && unified.len() > 1)
        || unified.len() >= 2
            && unified.as_bytes()[1] == b':'
            && unified.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err(PathsInvalid::Absolute);
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in unified.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(PathsInvalid::Escaping);
                }
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(PathsInvalid::Empty);
    }
    Ok(parts.join("/").to_lowercase())
}

/// Normalize a declared path list once; returned keys are lowercase
/// slash-joined paths in input order.
pub fn normalize_declared(paths: &[String]) -> Result<Vec<String>, PathsInvalid> {
    if paths.len() > DISPATCH_PATHS_MAX {
        return Err(PathsInvalid::TooMany);
    }
    paths.iter().map(|path| normalize(path)).collect()
}

/// Component-wise overlap between two already-normalized path keys.
fn keys_overlap(left: &str, right: &str) -> bool {
    left == right
        || left.len() > right.len()
            && left.starts_with(right)
            && left.as_bytes()[right.len()] == b'/'
        || right.len() > left.len()
            && right.starts_with(left)
            && right.as_bytes()[left.len()] == b'/'
}

/// Indexes into `left` whose pre-normalized key overlaps any pre-normalized
/// key of `right`.
pub fn shared_indexes(left: &[String], right: &[String]) -> Vec<usize> {
    left.iter()
        .enumerate()
        .filter(|(_, key)| right.iter().any(|other| keys_overlap(key, other)))
        .map(|(index, _)| index)
        .collect()
}

/// True when any pre-normalized key of `left` overlaps any of `right`.
pub fn keys_overlap_any(left: &[String], right: &[String]) -> bool {
    left.iter()
        .any(|key| right.iter().any(|other| keys_overlap(key, other)))
}

/// Overlapping normalized paths between two raw declared lists.
pub fn dispatch_overlap(ours: &[String], theirs: &[String]) -> Result<Vec<String>, PathsInvalid> {
    let left = normalize_declared(ours)?;
    let right = normalize_declared(theirs)?;
    let mut shared: Vec<String> = shared_indexes(&left, &right)
        .into_iter()
        .map(|index| left[index].clone())
        .collect();
    shared.sort();
    shared.dedup();
    Ok(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_string()).collect()
    }

    #[test]
    fn overlap_is_conservative_and_component_aware() {
        assert_eq!(
            dispatch_overlap(&list(&["src\\x.rs"]), &list(&["SRC/X.RS"])).unwrap(),
            list(&["src/x.rs"])
        );
        assert_eq!(
            dispatch_overlap(&list(&["src"]), &list(&["SRC/a/b.rs"])).unwrap(),
            list(&["src"])
        );
        assert!(
            dispatch_overlap(&list(&["srcs/x.rs"]), &list(&["src"]))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            dispatch_overlap(&list(&["data "]), &list(&["data /x.rs"])).unwrap(),
            list(&["data "])
        );
    }
}
