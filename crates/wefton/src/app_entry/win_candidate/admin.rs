use super::{CandidateRequest, ErrorCode, WeftonError, index, refuse};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Instant,
};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, ListedEntry, ListedKind};

const MAX_OBJECTS: usize = 100_000;
const MAX_INDEX: usize = 16 * 1024 * 1024;
const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;

fn invalid() -> WeftonError {
    refuse(
        ErrorCode::IntegrityFailure,
        "win_candidate_worker_admin_invalid",
    )
}

fn before(deadline: Instant) -> Result<(), WeftonError> {
    if Instant::now() >= deadline {
        return Err(refuse(
            ErrorCode::LimitExceeded,
            "win_candidate_admin_deadline",
        ));
    }
    Ok(())
}

pub trait ObjectInventory {
    fn list(
        &self,
        worker: &dyn FilesystemBoundary,
        directory: &Path,
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<ListedEntry>, WeftonError>;
}

fn bounded_file(
    worker: &dyn FilesystemBoundary,
    relative: &Path,
    cap: usize,
    deadline: Instant,
) -> Result<Vec<u8>, WeftonError> {
    before(deadline)?;
    let expected = worker.stat(relative)?.ok_or_else(invalid)?;
    if expected.kind != EntryKind::File {
        return Err(invalid());
    }
    let bytes = worker.read_bounded(relative, cap + 1)?;
    if bytes.len() > cap || worker.stat(relative)?.as_ref() != Some(&expected) {
        return Err(invalid());
    }
    before(deadline)?;
    Ok(bytes)
}

fn strict_line(bytes: &[u8]) -> Option<&[u8]> {
    bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
}

fn lower_hex(name: &str, len: usize) -> bool {
    name.len() == len
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn listed(entries: &[ListedEntry], limit: usize) -> Result<Vec<(&str, &ListedKind)>, WeftonError> {
    if entries.len() > limit {
        return Err(invalid());
    }
    let mut names = BTreeSet::new();
    entries
        .iter()
        .map(|entry| {
            let name = entry.name.to_str().ok_or_else(invalid)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-.".contains(&c))
                || matches!(name, "." | "..")
                || !names.insert(name)
            {
                return Err(invalid());
            }
            Ok((name, &entry.kind))
        })
        .collect()
}

/// Mode of the files in the admin copy. The restricted collector reads that copy. On Windows it
/// reaches the files only through the access its space inherits from the admin folder, so an
/// owner-only file (protected ACL, no inheritance) would shut the collector out. With inherited
/// access each file is exactly as private as the admin folder that holds it.
#[cfg(windows)]
const ADMIN_FILE_MODE: u32 = 0o640;
#[cfg(not(windows))]
const ADMIN_FILE_MODE: u32 = 0o600;
fn transfer_objects(
    worker: &dyn FilesystemBoundary,
    admin: &dyn FilesystemBoundary,
    inventory: &dyn ObjectInventory,
    deadline: Instant,
) -> Result<(), WeftonError> {
    let source = Path::new(".git/objects");
    let target = Path::new("objects");
    admin.create_directory(target)?;
    let roots = inventory.list(worker, source, 258, deadline)?;
    let mut remaining = MAX_OBJECTS;
    let mut written = 0_u64;
    for (name, kind) in listed(&roots, 258)? {
        before(deadline)?;
        if *kind != ListedKind::Directory {
            return Err(invalid());
        }
        if name == "info" {
            for redirect in ["alternates", "http-alternates"] {
                if worker.stat(&source.join(name).join(redirect))?.is_some() {
                    return Err(invalid());
                }
            }
            continue;
        }
        let pack = name == "pack";
        if !pack && !lower_hex(name, 2) {
            return Err(invalid());
        }
        let entries = inventory.list(worker, &source.join(name), remaining, deadline)?;
        let entries = listed(&entries, remaining)?;
        remaining -= entries.len();
        let mut pairs = BTreeMap::new();
        for (file, kind) in &entries {
            if **kind != ListedKind::File {
                return Err(invalid());
            }
            if pack {
                let (stem, extension) = file.rsplit_once('.').ok_or_else(invalid)?;
                if !stem
                    .strip_prefix("pack-")
                    .is_some_and(|oid| lower_hex(oid, 40))
                {
                    return Err(invalid());
                }
                *pairs.entry(stem).or_insert(0_u8) |= match extension {
                    "idx" => 1,
                    "pack" => 2,
                    _ => return Err(invalid()),
                };
            } else if !lower_hex(file, 38) {
                return Err(invalid());
            }
        }
        if pairs.values().any(|&mask| mask != 3) {
            return Err(invalid());
        }
        admin.create_directory(&target.join(name))?;
        for (file, _) in entries {
            let limit = (MAX_TOTAL_BYTES - written).min(MAX_OBJECT_BYTES as u64) as usize;
            let relative = PathBuf::from(name).join(file);
            let data = bounded_file(worker, &source.join(&relative), limit, deadline)?;
            if data.is_empty() {
                return Err(invalid());
            }
            written += data.len() as u64;
            admin.create_file(&target.join(&relative), &data, ADMIN_FILE_MODE)?;
        }
    }
    Ok(())
}

pub fn prepare_candidate_admin(
    request: &CandidateRequest<'_>,
    worker: &dyn FilesystemBoundary,
    admin: &dyn FilesystemBoundary,
    inventory: &dyn ObjectInventory,
    sha1: fn(&[u8]) -> [u8; 20],
    deadline: Instant,
) -> Result<(), WeftonError> {
    request.validate()?;
    worker.validate_for_launch()?;
    admin.validate_for_launch()?;
    if worker.identity() == admin.identity() {
        return Err(invalid());
    }
    let reference = format!("refs/heads/{}", request.assigned_branch);
    let wanted_head = format!("ref: {reference}");
    let observed_head = bounded_file(worker, Path::new(".git/HEAD"), 1024, deadline)?;
    if strict_line(&observed_head) != Some(wanted_head.as_bytes()) {
        return Err(invalid());
    }
    let observed_tip = bounded_file(worker, &Path::new(".git").join(&reference), 42, deadline)?;
    if strict_line(&observed_tip) != Some(request.nominated_tip.as_bytes()) {
        return Err(invalid());
    }
    let info = Path::new(".git/info");
    if let Some(directory) = worker.stat(info)?
        && (directory.kind != EntryKind::Directory || worker.stat(&info.join("grafts"))?.is_some())
    {
        return Err(invalid());
    }
    let bytes = bounded_file(worker, Path::new(".git/index"), MAX_INDEX, deadline)?;
    let clean = index::rebuild_candidate_index_checked(&bytes, sha1, |path| {
        before(deadline)?;
        if !worker
            .stat(Path::new(path))?
            .is_some_and(|id| id.kind == EntryKind::File)
        {
            return Err(invalid());
        }
        Ok(())
    })?;
    transfer_objects(worker, admin, inventory, deadline)?;
    let mut dir = PathBuf::new();
    for part in Path::new(&reference)
        .parent()
        .ok_or_else(invalid)?
        .components()
    {
        dir.push(part);
        admin.create_directory(&dir)?;
    }
    admin.create_file(Path::new(&reference), &observed_tip, ADMIN_FILE_MODE)?;
    admin.create_file(Path::new("HEAD"), &observed_head, ADMIN_FILE_MODE)?;
    admin.create_file(
        Path::new("config"),
        b"[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tfilemode = false\n\tsymlinks = false\n",
        ADMIN_FILE_MODE,
    )?;
    admin.create_file(Path::new("index"), &clean, ADMIN_FILE_MODE)?;
    worker.validate_for_launch()?;
    admin.validate_for_launch()?;
    before(deadline)
}
