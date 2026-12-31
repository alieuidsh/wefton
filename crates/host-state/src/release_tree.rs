//! Re-verify a fetched release tree at launch, with pinned descriptors.
//!
//! `setup fetch` unpacks a verified archive into the data dir and leaves a
//! receipt (`fetch-receipt.json`) with the tree's digest. A launch mounts a
//! release folder: the fetched folder itself, or a folder at another path
//! whose files all match. This module re-checks that with descriptors held
//! open from a pinned root, so no path in the walk can be swapped for a
//! symlink mid-check: every entry is opened `O_NOFOLLOW` relative to its
//! parent's descriptor, and anything but a regular file or a directory
//! refuses. The install tree's digest must equal the receipt's (the same
//! length-delimited walk the fetch uses), and
//! the candidate's files must equal the install's files under the release
//! executable's parent folder, same names, same bytes, same exec bits.

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The fetch receipt of an installed release, as `setup fetch` wrote it.
#[derive(Debug, Clone)]
pub struct ReleaseReceipt {
    pub runtime_id: String,
    pub version: String,
    pub sri: String,
    pub executable: String,
    pub os: String,
    pub arch: String,
    pub payload_sha256: String,
}

/// Why a candidate folder is not the release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeVerifyError {
    /// Stable reason for the refusal (`pi_folder_*`).
    pub reason: &'static str,
    /// What differs, with the first path when there is one.
    pub detail: String,
}

impl TreeVerifyError {
    fn refused(reason: &'static str, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for TreeVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.detail)
    }
}

impl std::error::Error for TreeVerifyError {}

const RECEIPT: &str = "fetch-receipt.json";
const RECEIPT_LIMIT: u64 = 65_536;

/// Read the fetch receipt of an installed release.
pub fn read_release_receipt(install_dir: &Path) -> Option<ReleaseReceipt> {
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(install_dir.join(RECEIPT))
        .ok()?
        .take(RECEIPT_LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > RECEIPT_LIMIT {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let field = |name: &str| -> Option<String> { Some(value.get(name)?.as_str()?.to_owned()) };
    Some(ReleaseReceipt {
        runtime_id: field("runtime_id")?,
        version: field("version")?,
        sri: field("sri")?,
        executable: field("executable")?,
        os: field("os")?,
        arch: field("arch")?,
        payload_sha256: field("payload_sha256")?,
    })
}

/// The receipt digest of an install tree, recomputed with pinned
/// descriptors: the same walk the fetch-time digest uses, so the two
/// agree byte for byte.
pub fn release_tree_digest(root: &Path, budget: Duration) -> Result<String, String> {
    let (ordered, _) = walk_pinned(root, Instant::now(), budget, true)?;
    Ok(install_digest(&ordered))
}

/// Verify `candidate` is exactly the fetched release: the install tree's
/// digest is recomputed with pinned descriptors and must equal the
/// receipt's, and every file of the candidate must equal the install's
/// files under `exe_parent` (the release executable's parent folder).
/// Empty folders on either side are ignored: the receipt only sees files.
pub fn verify_release_subtree(
    candidate: &Path,
    install_dir: &Path,
    exe_parent: &str,
    budget: Duration,
) -> Result<ReleaseReceipt, TreeVerifyError> {
    let receipt = read_release_receipt(install_dir).ok_or_else(|| {
        TreeVerifyError::refused(
            "pi_folder_no_receipt",
            format!(
                "no fetch receipt in {}: fetch the release first (`wefton setup fetch --runtime <id>`)",
                install_dir.display()
            ),
        )
    })?;
    let started = Instant::now();
    let (ordered, install_files) = walk_pinned(install_dir, started, budget, true)
        .map_err(|detail| TreeVerifyError::refused("pi_folder_install_unreadable", detail))?;
    if install_digest(&ordered) != receipt.payload_sha256 {
        return Err(TreeVerifyError::refused(
            "pi_folder_install_changed",
            "the fetched release changed since fetch: fetch it again",
        ));
    }
    // The install's own folder was read just now.
    if candidate == install_dir.join(exe_parent) {
        if exe_parent.is_empty() {
            // The executable sits at the install root: the candidate
            // IS the verified install, receipt and lock file included.
            return Ok(receipt);
        }
        return match install_files
            .keys()
            .find(|rel| *rel != RECEIPT && !rel.starts_with(&format!("{exe_parent}/")))
        {
            None => Ok(receipt),
            Some(rel) => Err(TreeVerifyError::refused(
                "pi_folder_install_shape",
                format!("the fetched release has an unexpected top level: {rel}"),
            )),
        };
    }
    let (_, candidate_files) = walk_pinned(candidate, started, budget, false)
        .map_err(|detail| TreeVerifyError::refused("pi_folder_unreadable", detail))?;
    let prefix = if exe_parent.is_empty() {
        String::new()
    } else {
        format!("{exe_parent}/")
    };
    let mut expected: BTreeMap<String, FileEntry> = BTreeMap::new();
    for (rel, entry) in &install_files {
        if rel == RECEIPT {
            continue;
        }
        let Some(stripped) = rel.strip_prefix(&prefix) else {
            return Err(TreeVerifyError::refused(
                "pi_folder_install_shape",
                format!("the fetched release has an unexpected top level: {rel}"),
            ));
        };
        if stripped.is_empty() {
            continue;
        }
        expected.insert(stripped.to_owned(), entry.clone());
    }
    for (rel, entry) in &candidate_files {
        match expected.get(rel) {
            None => {
                return Err(TreeVerifyError::refused(
                    "pi_folder_extra_file",
                    format!("{rel} is not part of the fetched release"),
                ));
            }
            Some(want) if want != entry => {
                return Err(TreeVerifyError::refused(
                    "pi_folder_file_changed",
                    format!("{rel} differs from the fetched release"),
                ));
            }
            Some(_) => {}
        }
    }
    if let Some(rel) = expected
        .keys()
        .find(|rel| !candidate_files.contains_key(*rel))
    {
        return Err(TreeVerifyError::refused(
            "pi_folder_file_missing",
            format!("{rel} of the fetched release is missing"),
        ));
    }
    Ok(receipt)
}

/// One file of a walked tree: exec bits and content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEntry {
    exec: u32,
    sha256: [u8; 32],
}

/// A walked tree in fetch-time order, and the same files by name.
type Walked = (Vec<(String, FileEntry)>, BTreeMap<String, FileEntry>);

/// The receipt digest over a walked install tree: the same
/// length-delimited encoding the fetch-time walk uses (names and digests
/// in traversal order), so the two digests agree byte for byte.
fn install_digest(ordered: &[(String, FileEntry)]) -> String {
    use sha2::Digest as _;
    let mut hash = sha2::Sha256::new();
    for (rel, entry) in ordered {
        hash.update((rel.len() as u64).to_le_bytes());
        hash.update(rel.as_bytes());
        hash.update(entry.exec.to_le_bytes());
        hash.update(entry.sha256);
    }
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(hash.finalize())
}

/// Walk a tree with pinned descriptors: every entry opens `O_NOFOLLOW`
/// relative to its parent's held descriptor, so a swapped path fails the
/// walk instead of escaping it. Returns files in fetch-time traversal
/// order (each folder's names sorted, folders depth-first last-in), plus
/// the same files as a map. The receipt is skipped on install trees and
/// refused by shape anywhere else, exactly like the fetch-time walk.
/// The `.in-use` launch lock is skipped only as
/// `wefton_foundation::install_lock::excluded` says: a regular, empty
/// file at the root of an install tree. Anywhere else it is walked
/// like any entry, so it marks the tree changed instead of hiding
/// files.
fn walk_pinned(
    root: &Path,
    started: Instant,
    budget: Duration,
    installed: bool,
) -> Result<Walked, String> {
    #[cfg(unix)]
    {
        walk_pinned_unix(root, started, budget, installed)
    }
    #[cfg(not(unix))]
    {
        let _ = (root, started, budget, installed);
        Err("pinned verification needs unix descriptors".into())
    }
}

#[cfg(unix)]
fn walk_pinned_unix(
    root: &Path,
    started: Instant,
    budget: Duration,
    installed: bool,
) -> Result<Walked, String> {
    use sha2::Digest as _;
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    fn open_pinned(path: &Path) -> Option<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .ok()
    }

    let expired = |started: Instant| started.elapsed() > budget;
    // The root opens as a directory or the walk refuses: a symlink root
    // fails O_NOFOLLOW, a file root fails the directory check below.
    let root_dir = {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open(root)
            .map_err(|_| format!("cannot open {}", root.display()))?
    };
    let mut ordered = Vec::new();
    let mut files = BTreeMap::new();
    // (held folder descriptor, path relative to the root).
    let mut todo: Vec<(std::fs::File, PathBuf)> = vec![(root_dir, PathBuf::new())];
    let mut buffer = [0; 32 * 1024];
    while let Some((dir, rel_dir)) = todo.pop() {
        use std::os::unix::io::AsRawFd as _;
        if expired(started) {
            return Err("verification ran out of time".into());
        }
        if !dir.metadata().map_err(|_| "cannot stat a folder")?.is_dir() {
            return Err("not a folder".into());
        }
        // Names through the held descriptor: the folder cannot be
        // swapped under the walk.
        let via = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let mut names: Vec<std::ffi::OsString> = Vec::new();
        for entry in std::fs::read_dir(&via).map_err(|_| "cannot list a folder")? {
            if expired(started) {
                return Err("verification ran out of time".into());
            }
            names.push(entry.map_err(|_| "cannot list a folder")?.file_name());
        }
        names.sort();
        for name in names {
            let rel = rel_dir.join(&name);
            let rel = rel
                .to_str()
                .ok_or_else(|| "a name is not unicode".to_owned())?;
            if rel.eq_ignore_ascii_case(RECEIPT) {
                if installed && rel == RECEIPT {
                    continue;
                }
                return Err(format!("unexpected {RECEIPT} casing: {rel}"));
            }
            let child = open_pinned(&via.join(&name))
                .ok_or_else(|| format!("cannot open {rel} (a symlink refuses)"))?;
            let meta = child.metadata().map_err(|_| format!("cannot stat {rel}"))?;
            if installed && wefton_foundation::install_lock::excluded(rel, &meta) {
                continue;
            }
            if meta.is_dir() {
                todo.push((child, PathBuf::from(rel)));
                continue;
            }
            if !meta.is_file() {
                return Err(format!("{rel} is not a regular file"));
            }
            let mut content = sha2::Sha256::new();
            let mut child = child;
            loop {
                if expired(started) {
                    return Err("verification ran out of time".into());
                }
                let seen = child
                    .read(&mut buffer)
                    .map_err(|_| format!("cannot read {rel}"))?;
                if seen == 0 {
                    break;
                }
                content.update(&buffer[..seen]);
            }
            let entry = FileEntry {
                exec: meta.permissions().mode() & 0o111,
                sha256: content.finalize().into(),
            };
            ordered.push((rel.to_owned(), entry.clone()));
            files.insert(rel.to_owned(), entry);
        }
    }
    Ok((ordered, files))
}
