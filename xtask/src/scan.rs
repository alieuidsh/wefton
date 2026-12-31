//! Shared single-pass workspace file enumeration for the internal checks.
//!
//! `check-src`, `check-acceptance` and `check-no-script-runtime` used to walk
//! the whole tree on their own, and `check-layers` plus the `fmt` step each
//! spawned their own `cargo metadata`. They now share one walk (and, through
//! `cargo xtask check`, one metadata document): directory entries are listed
//! once and every check filters the same list with its own predicate.
//!
//! The walk covers the full tree and skips nothing by name: the standalone
//! walks it replaces descended everywhere (`check-src` and
//! `check-no-script-runtime` scanned `target` directories too). A check whose
//! old walk skipped directories (only `check-acceptance` skipped `.git` and
//! `target`) reapplies that skip as its own path filter.

use std::path::{Path, PathBuf};

/// How the walk saw a path. Symlinks are never followed, exactly like the
/// standalone walks this replaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Kind,
}

/// A directory listing or stat that failed during the walk. Callers replay
/// these with their own message wording so diagnostics stay identical.
#[derive(Debug)]
pub struct TraversalError {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    pub errors: Vec<TraversalError>,
}

fn kind_of(file_type: &std::fs::FileType) -> Kind {
    if file_type.is_symlink() {
        Kind::Symlink
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn walk(dir: &Path, scan: &mut Scan) {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(error) => {
            scan.errors.push(TraversalError {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
            return;
        }
    };
    let mut ordered = Vec::new();
    for entry in read {
        match entry {
            Ok(entry) => ordered.push(entry),
            Err(error) => scan.errors.push(TraversalError {
                path: dir.to_path_buf(),
                message: error.to_string(),
            }),
        }
    }
    ordered.sort_by_key(|entry| entry.file_name());
    for entry in ordered {
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(file_type) => kind_of(&file_type),
            Err(error) => {
                scan.errors.push(TraversalError {
                    path: path.clone(),
                    message: error.to_string(),
                });
                continue;
            }
        };
        if kind == Kind::Dir {
            walk(&path, scan);
        } else {
            scan.entries.push(Entry { path, kind });
        }
    }
}

/// Walk each root once, depth-first with siblings in file-name order.
/// Roots must be disjoint. Descends everywhere and never follows symlinks.
/// Never fails: every listing or stat error is recorded in [`Scan::errors`]
/// for the caller to report with its own wording.
pub fn collect_roots(roots: &[PathBuf]) -> Scan {
    let mut scan = Scan::default();
    for root in roots {
        walk(root, &mut scan);
    }
    scan.entries.sort_by(|a, b| a.path.cmp(&b.path));
    scan
}
