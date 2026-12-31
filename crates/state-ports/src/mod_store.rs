//! The mod pack store contract: read a mod folder, keep installed packs.
//!
//! A mod pack is data: relative path to bytes plus what kind of entry each
//! path was. The domain crate (`wefton-mods`) validates packs and owns every
//! refusal; this trait only moves bytes between the filesystem and the pack,
//! under the limits the caller passes. Time and process id arrive as values
//! so staging and sweeping stay deterministic in tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What kind of filesystem entry a pack path was when the port looked at it.
/// The domain refuses every non-regular kind with the file and the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackEntryKind {
    /// A regular file; `bytes` holds its full content.
    Regular,
    /// A symbolic link; never followed, never read.
    Symlink,
    /// Anything else that exists: directory, fifo, socket, device.
    Other,
    /// No entry at all, or its metadata could not be read.
    Missing,
    /// A regular file that failed to open or read.
    Unreadable,
    /// A regular file larger than the per-file limit; not read past it.
    /// `size` is the file's actual length in bytes, so the domain can refuse
    /// it naming what was found, not just the limit.
    TooLarge { size: u64 },
}

/// One pack path: its kind plus, for regular files, its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackEntry {
    pub kind: PackEntryKind,
    pub bytes: Vec<u8>,
}

impl PackEntry {
    pub fn regular(bytes: Vec<u8>) -> Self {
        PackEntry {
            kind: PackEntryKind::Regular,
            bytes,
        }
    }

    pub fn status(kind: PackEntryKind) -> Self {
        PackEntry {
            kind,
            bytes: Vec::new(),
        }
    }
}

/// A mod pack as data: mod-relative path to entry, exactly the paths asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModPack {
    pub files: BTreeMap<String, PackEntry>,
}

/// The content digest: sha256 over the ordered `path NUL bytes NUL` records.
/// The single definition both the domain checks and the store reads use, so a
/// digest computed before install matches the one recomputed from the copy.
pub fn pack_digest<'a, I>(files: I) -> String
where
    I: IntoIterator<Item = (&'a str, &'a [u8])>,
{
    let mut input = Vec::new();
    for (rel, bytes) in files {
        input.extend_from_slice(rel.as_bytes());
        input.push(0);
        input.extend_from_slice(bytes);
        input.push(0);
    }
    wefton_foundation::sha256_hex(&input)
}

/// Reads one pack folder under limits and keeps installed packs addressed by
/// content digest. Installed-pack paths stay inside `<data_dir>/mods/<digest>`
/// and a malformed digest is refused before any path is built.
pub trait ModStorePort: Send + Sync {
    /// Reads `files` under `dir` into a pack. Every path is checked and opened
    /// as the same file, links are never followed, and no file is read past
    /// `per_file_limit` bytes; per-path failures arrive as entry kinds, while
    /// a missing, linked or non-folder `dir` is an error.
    fn read_pack(
        &self,
        dir: &Path,
        files: &[String],
        per_file_limit: u64,
    ) -> Result<ModPack, wefton_foundation::core_error::WeftonError>;

    /// Publishes `files` (ordered `(relative path, bytes)` pairs) as the
    /// installed copy of `digest`: files land with private permissions in a
    /// staging sibling, the staged copy must match `digest`, and one atomic
    /// rename publishes it. `now` and `pid` seed staging names and stale
    /// staging cleanup. Returns the digest directory.
    fn installed_put(
        &self,
        data_dir: &Path,
        digest: &str,
        files: &[(String, Vec<u8>)],
        now: std::time::SystemTime,
        pid: u32,
    ) -> Result<PathBuf, wefton_foundation::core_error::WeftonError>;

    /// Reads the installed copy of `digest` as a pack, like [`ModStorePort::read_pack`].
    fn installed_get(
        &self,
        data_dir: &Path,
        digest: &str,
        files: &[String],
        per_file_limit: u64,
    ) -> Result<ModPack, wefton_foundation::core_error::WeftonError>;

    /// The digests with an installed copy, unsorted. Staging directories and
    /// non-digest names are skipped, never listed.
    fn installed_list(
        &self,
        data_dir: &Path,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError>;

    /// Removes the installed copy of `digest`; `Ok(false)` when none exists.
    fn installed_remove(
        &self,
        data_dir: &Path,
        digest: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;
}
