use sha2::Digest;
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, FilesystemBoundary, FilesystemPort, OwnedEntry,
};

/// One backup payload: where its bytes come from. Payloads are staged in the scratch
/// folder or read from the source as they are written, never held whole.
pub(super) enum PayloadSource {
    /// A database snapshot in the scratch folder.
    TempFile(std::path::PathBuf),
    /// A file below the source boundary, relative path.
    SourceFile(std::path::PathBuf),
    /// Small bytes already in hand: the manifest only.
    Bytes(Vec<u8>),
}

/// How a payload's copy is checked against its pre-copy digest. The lock is only
/// held for the freeze; the copies land after it, so a live store keeps moving.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Verify {
    /// Fresh bytes win: the manifest takes the copied size and hash. State files,
    /// sealed segments, database snapshots.
    Fresh,
    /// The pre-copy digest must still match: the sealed-audit manifest, which only a
    /// seal, prune or recovery rewrites mid-backup (then the person runs again).
    Strict,
    /// The audit active file with a proven cut: exactly this many leading bytes, so
    /// records appended after the moment stay out. A shorter file means a seal
    /// landed mid-backup: the person runs again.
    Prefix(u64),
}

pub(super) struct Payload {
    /// Manifest name, forward slashes.
    pub name: String,
    pub source: PayloadSource,
    /// Pre-copy size: the space estimate (and the strict comparison).
    pub bytes: u64,
    /// Pre-copy digest: the strict comparison only.
    pub sha256: String,
    pub verify: Verify,
}

/// One staged payload's final size and hash: what the manifest signs.
pub(super) struct StagedFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

fn changed_during_backup() -> WeftonError {
    error(
        ErrorCode::Conflict,
        "backup source changed during backup; run again",
    )
}

type OpenReader<'a> = dyn FnMut(&PayloadSource) -> Result<Box<dyn std::io::Read>, WeftonError> + 'a;
type ManifestBuilder<'a> = dyn FnMut(&[StagedFile]) -> Result<Vec<u8>, WeftonError> + 'a;

static NEXT: AtomicU64 = AtomicU64::new(0);

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: Default::default(),
    }
}

struct HashRead {
    inner: Box<dyn std::io::Read>,
    hash: sha2::Sha256,
    bytes: u64,
}

impl std::io::Read for HashRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let count = self.inner.read(buf)?;
        self.bytes += count as u64;
        self.hash.update(&buf[..count]);
        Ok(count)
    }
}

impl HashRead {
    fn finish(self) -> (u64, String) {
        use sha2::Digest;
        let bytes = self.bytes;
        (bytes, hex(&self.hash.finalize()))
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

pub(super) fn publish_streaming(
    filesystem: &dyn FilesystemPort,
    target_dir: &Path,
    target: &dyn FilesystemBoundary,
    source: &dyn FilesystemBoundary,
    payloads: &[Payload],
    manifest: &mut ManifestBuilder<'_>,
) -> Result<(), WeftonError> {
    let mut open = |origin: &PayloadSource| -> Result<Box<dyn std::io::Read>, WeftonError> {
        match origin {
            PayloadSource::TempFile(path) => std::fs::File::open(path)
                .map(|file| Box::new(file) as Box<dyn std::io::Read>)
                .map_err(|_| error(ErrorCode::IoError, "backup snapshot read failed")),
            PayloadSource::SourceFile(relative) => source.open_read(relative),
            PayloadSource::Bytes(bytes) => Ok(Box::new(std::io::Cursor::new(bytes.clone()))),
        }
    };
    publish_streaming_with(
        filesystem, target_dir, target, payloads, &mut open, manifest,
    )
}

/// Size and SHA-256 of a file of at most `max_bytes`: streamed where the adapter
/// can, read whole on minimal fakes (which only tests use).
pub(super) fn digest_capped(
    boundary: &dyn FilesystemBoundary,
    relative: &Path,
    max_bytes: u64,
) -> Result<(u64, String), WeftonError> {
    match boundary.digest_file(relative, max_bytes) {
        Ok(found) => Ok(found),
        Err(failure) if failure.code == ErrorCode::Unsupported => {
            let bytes = boundary.read(relative)?;
            if bytes.len() as u64 > max_bytes {
                return Err(error(
                    ErrorCode::LimitExceeded,
                    "file is larger than allowed",
                ));
            }
            let digest = sha2::Sha256::digest(&bytes);
            Ok((bytes.len() as u64, hex(digest.as_slice())))
        }
        Err(failure) => Err(failure),
    }
}

/// One file's frozen size and hash, checked without holding it: the restore's
/// pre-pass over every file and `copy_verified`'s own pre-pass share it.
pub(super) fn verify_digest(
    source: &dyn FilesystemBoundary,
    source_name: &Path,
    bytes: u64,
    sha256: &str,
) -> Result<(), WeftonError> {
    let found = digest_capped(source, source_name, bytes.saturating_add(1));
    let (found_bytes, found_hash) = match found {
        Ok(found) => found,
        Err(failure) if failure.code == ErrorCode::LimitExceeded => {
            return Err(error(ErrorCode::IntegrityFailure, "backup hash mismatch"));
        }
        Err(failure) => return Err(failure),
    };
    if found_bytes != bytes || found_hash != sha256 {
        return Err(error(ErrorCode::IntegrityFailure, "backup hash mismatch"));
    }
    Ok(())
}

/// Stream one file from the source boundary to its final place below the target
/// boundary, checking size and hash as it passes. Answers the staged entry for the
/// caller to sync.
pub(super) fn copy_verified(
    source: &dyn FilesystemBoundary,
    source_name: &Path,
    target: &dyn FilesystemBoundary,
    target_name: &Path,
    bytes: u64,
    sha256: &str,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    // The digest pre-pass already proved the source file; this second pass proves
    // the copy landed whole.
    verify_digest(source, source_name, bytes, sha256)?;
    let reader = source.open_read(source_name)?;
    let mut hashed = HashRead {
        inner: reader,
        hash: sha2::Sha256::new(),
        bytes: 0,
    };
    let (mut entry, _) = target.create_file_from(target_name, &mut hashed, 0o600)?;
    let (landed_bytes, landed) = hashed.finish();
    if landed_bytes != bytes || landed != sha256 {
        return Err(error(ErrorCode::IoError, "backup copy failed"));
    }
    entry.sync()?;
    Ok(entry)
}

fn parent_of(name: &str) -> &str {
    name.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn base_of(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn publish_streaming_with(
    filesystem: &dyn FilesystemPort,
    target_dir: &Path,
    target: &dyn FilesystemBoundary,
    payloads: &[Payload],
    open: &mut OpenReader<'_>,
    manifest: &mut ManifestBuilder<'_>,
) -> Result<(), WeftonError> {
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    // Rollback records: relative paths, never held entries. Holding every
    // staged entry open until the end exhausted the file limit on ordinary
    // projects, so each entry is dropped right after it lands and a failure
    // removes what these lists name. The target folder starts empty and
    // temporary names are unique, so every named path is ours.
    let mut created_dirs: Vec<(String, EntryIdentity)> = Vec::new();
    let mut landed_names: Vec<String> = Vec::new();
    let mut staged_temps: HashSet<String> = HashSet::new();
    // Every parent folder, shallow first, so each is made before its children.
    let mut parents: Vec<&str> = payloads
        .iter()
        .flat_map(|payload| {
            let mut chain = Vec::new();
            let mut rest = parent_of(&payload.name);
            while !rest.is_empty() {
                chain.push(rest);
                rest = parent_of(rest);
            }
            chain
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    parents.sort_by_key(|parent| parent.len());
    // Payload indices by parent folder, so one folder's files are staged and
    // renamed together while only its boundary is held.
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, payload) in payloads.iter().enumerate() {
        groups
            .entry(parent_of(&payload.name))
            .or_default()
            .push(index);
    }
    let mut ordered: Vec<(&str, &Vec<usize>)> = groups
        .iter()
        .map(|(parent, indices)| (*parent, indices))
        .collect();
    ordered.sort_by_key(|(parent, _)| (parent.len(), *parent));
    let result = (|| {
        // The folders first, shallow first; only paths and identities are
        // kept, and each entry is dropped at once. Each folder's boundary
        // is acquired below for its own files and dropped again: at most
        // one folder boundary at a time.
        let mut identities: BTreeMap<&str, EntryIdentity> = BTreeMap::new();
        for parent in &parents {
            let entry = target.create_directory(Path::new(parent))?;
            let identity = entry.identity();
            identities.insert(parent, identity.clone());
            created_dirs.push((parent.to_string(), identity));
        }
        // (payload index, staged) in landing order; sorted back to payload
        // order for the manifest so its file order never depends on grouping.
        let mut landed: Vec<(usize, StagedFile)> = Vec::with_capacity(payloads.len());
        for &(parent, indices) in &ordered {
            let held: Option<Box<dyn FilesystemBoundary>> = if parent.is_empty() {
                None
            } else {
                let path = target_dir.join(parent);
                let identity = identities
                    .get(parent)
                    .expect("created backup directory")
                    .clone();
                Some(filesystem.acquire(&AcquisitionRequest {
                    registered_source: path,
                    authorized_identity: identity,
                })?)
            };
            let boundary: &dyn FilesystemBoundary = held.as_deref().unwrap_or(target);
            for &index in indices {
                let payload = &payloads[index];
                let temporary =
                    format!(".wefton-backup-{}-{serial}-{index}.tmp", std::process::id());
                // Strict payloads are checked before the copy, so a mid-backup rewrite is
                // refused without moving bytes that the manifest could never sign.
                if payload.verify == Verify::Strict {
                    digest_matches(open, payload)?;
                }
                let reader = open(&payload.source).map_err(map_vanished)?;
                let mut hashed = HashRead {
                    // A proven audit cut keeps exactly its leading bytes: records appended
                    // after the moment stay out of the backup.
                    inner: match payload.verify {
                        Verify::Prefix(cut) => Box::new(reader.take(cut)) as Box<dyn std::io::Read>,
                        _ => reader,
                    },
                    hash: sha2::Sha256::new(),
                    bytes: 0,
                };
                // Streamed on adapters that can: the bytes pass through the hasher
                // into the file without ever being held whole. The temporary
                // is named for the rollback from the moment it exists, so any
                // failure below still removes it by name; the entry itself is
                // dropped once the file has landed.
                let (mut entry, _) =
                    boundary.create_file_from(Path::new(&temporary), &mut hashed, 0o600)?;
                let temp_name = if parent.is_empty() {
                    temporary.clone()
                } else {
                    format!("{parent}/{temporary}")
                };
                staged_temps.insert(temp_name.clone());
                entry.sync()?;
                let (landed_bytes, sha256) = hashed.finish();
                let changed = match payload.verify {
                    Verify::Fresh => false,
                    Verify::Strict => {
                        landed_bytes != payload.bytes
                            || (!payload.sha256.is_empty() && sha256 != payload.sha256)
                    }
                    // A shorter file means a seal landed mid-backup: the cut's tail is gone.
                    Verify::Prefix(cut) => landed_bytes != cut,
                };
                if changed {
                    return Err(changed_during_backup());
                }
                let mut destination =
                    boundary.new_child_destination(Path::new(base_of(&payload.name)))?;
                entry.rename(destination.as_mut())?;
                // Named before the final sync: a sync failure still rolls the
                // renamed file back by name, and drops the temporary's record.
                landed_names.push(payload.name.clone());
                staged_temps.remove(&temp_name);
                entry.sync()?;
                drop(entry);
                landed.push((
                    index,
                    StagedFile {
                        name: payload.name.clone(),
                        bytes: landed_bytes,
                        sha256,
                    },
                ));
            }
        }
        landed.sort_by_key(|(index, _)| *index);
        let landed_files: Vec<StagedFile> = landed.into_iter().map(|(_, staged)| staged).collect();
        // The manifest signs what landed, not what the freeze saw: the two only
        // differ while someone else writes to the store mid-backup.
        let manifest_bytes = manifest(&landed_files)?;
        let temporary = format!(
            ".wefton-backup-{}-{serial}-{}.tmp",
            std::process::id(),
            payloads.len()
        );
        let mut reader = open(&PayloadSource::Bytes(manifest_bytes)).map_err(map_vanished)?;
        let (mut entry, _) = target.create_file_from(Path::new(&temporary), &mut reader, 0o600)?;
        staged_temps.insert(temporary.clone());
        entry.sync()?;
        let mut destination = target.new_child_destination(Path::new("manifest.json"))?;
        entry.rename(destination.as_mut())?;
        landed_names.push("manifest.json".to_owned());
        staged_temps.remove(&temporary);
        entry.sync()?;
        drop(entry);
        Ok(())
    })();
    result.map_err(|error| {
        super::rollback_paths(target, staged_temps, landed_names, created_dirs, error)
    })
}

fn map_vanished(error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::NotFound {
        return changed_during_backup();
    }
    error
}

/// The strict pre-copy check: the source still digests to the frozen hash.
fn digest_matches(open: &mut OpenReader<'_>, payload: &Payload) -> Result<(), WeftonError> {
    let reader = open(&payload.source).map_err(map_vanished)?;
    let mut hashed = HashRead {
        inner: reader,
        hash: sha2::Sha256::new(),
        bytes: 0,
    };
    std::io::copy(&mut hashed, &mut std::io::sink())
        .map_err(|_| error(ErrorCode::IoError, "backup read failed"))?;
    let (landed_bytes, sha256) = hashed.finish();
    if landed_bytes != payload.bytes || (!payload.sha256.is_empty() && sha256 != payload.sha256) {
        return Err(changed_during_backup());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::ErrorCode;

    #[test]
    fn write_error_removes_only_owned_temporary_files() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("output");
        std::fs::create_dir(&output).unwrap();
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
        let pin = fs.checked_path(&output, false).unwrap();
        let boundary = fs
            .acquire(&AcquisitionRequest {
                registered_source: output.clone(),
                authorized_identity: pin.identity().unwrap(),
            })
            .unwrap();
        std::fs::write(output.join("user-backup"), b"preserve").unwrap();
        let payloads = vec![
            Payload {
                name: "first".into(),
                source: PayloadSource::Bytes(vec![1; 100]),
                bytes: 100,
                sha256: String::new(),
                verify: Verify::Fresh,
            },
            Payload {
                name: "audit-segments/audit-1-2.log".into(),
                source: PayloadSource::Bytes(vec![2; 50]),
                bytes: 50,
                sha256: String::new(),
                verify: Verify::Fresh,
            },
        ];
        let mut reads = 0;
        let error = publish_streaming_with(
            &fs,
            &output,
            boundary.as_ref(),
            &payloads,
            &mut |_| {
                reads += 1;
                if reads == 1 {
                    return Ok(
                        Box::new(std::io::Cursor::new(vec![1u8; 100])) as Box<dyn std::io::Read>
                    );
                }
                Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "injected read failure".into(),
                    details: Default::default(),
                })
            },
            &mut |_| Ok(vec![3; 50]),
        )
        .unwrap_err();
        assert_eq!(error.message, "injected read failure");
        assert_eq!(std::fs::read_dir(&output).unwrap().count(), 1);
        assert_eq!(
            std::fs::read(output.join("user-backup")).unwrap(),
            b"preserve"
        );
    }

    fn test_boundaries(
        root: &tempfile::TempDir,
    ) -> (
        std::path::PathBuf,
        wefton_host_state::fs_boundary::HostFilesystemAdapter,
    ) {
        let output = root.path().join("output");
        std::fs::create_dir(&output).unwrap();
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
        (output, fs)
    }

    #[test]
    fn manifest_signs_what_landed_and_prefix_keeps_its_cut() {
        use sha2::Digest;
        let root = tempfile::tempdir().unwrap();
        let (output, fs) = test_boundaries(&root);
        let pin = fs.checked_path(&output, false).unwrap();
        let boundary = fs
            .acquire(&AcquisitionRequest {
                registered_source: output.clone(),
                authorized_identity: pin.identity().unwrap(),
            })
            .unwrap();
        let source_pin = fs.checked_path(root.path(), false).unwrap();
        let source = fs
            .acquire(&AcquisitionRequest {
                registered_source: root.path().to_path_buf(),
                authorized_identity: source_pin.identity().unwrap(),
            })
            .unwrap();
        let grown = b"abcdef".to_vec();
        let grown_hash = hex(sha2::Sha256::digest(&grown).as_slice());
        let payloads = vec![
            Payload {
                // The freeze saw three bytes; the copy found six. Fresh wins.
                name: "fresh".into(),
                source: PayloadSource::Bytes(grown),
                bytes: 3,
                sha256: hex(sha2::Sha256::digest(b"abc").as_slice()),
                verify: Verify::Fresh,
            },
            Payload {
                name: "audit.log".into(),
                source: PayloadSource::Bytes(b"0123456789".to_vec()),
                bytes: 10,
                sha256: hex(sha2::Sha256::digest(b"0123456789").as_slice()),
                verify: Verify::Prefix(4),
            },
        ];
        let mut seen: Vec<(String, u64, String)> = Vec::new();
        publish_streaming(
            &fs,
            &output,
            boundary.as_ref(),
            source.as_ref(),
            &payloads,
            &mut |staged| {
                seen = staged
                    .iter()
                    .map(|file| (file.name.clone(), file.bytes, file.sha256.clone()))
                    .collect();
                Ok(br#"{"signed":true}"#.to_vec())
            },
        )
        .unwrap();
        assert_eq!(
            seen,
            vec![
                ("fresh".to_owned(), 6, grown_hash),
                (
                    "audit.log".to_owned(),
                    4,
                    hex(sha2::Sha256::digest(b"0123").as_slice())
                ),
            ]
        );
        assert_eq!(std::fs::read(output.join("fresh")).unwrap(), b"abcdef");
        assert_eq!(std::fs::read(output.join("audit.log")).unwrap(), b"0123");
        assert_eq!(
            std::fs::read(output.join("manifest.json")).unwrap(),
            br#"{"signed":true}"#
        );
    }

    #[test]
    fn short_prefix_is_a_changed_source() {
        let root = tempfile::tempdir().unwrap();
        let (output, fs) = test_boundaries(&root);
        let pin = fs.checked_path(&output, false).unwrap();
        let boundary = fs
            .acquire(&AcquisitionRequest {
                registered_source: output.clone(),
                authorized_identity: pin.identity().unwrap(),
            })
            .unwrap();
        let source_pin = fs.checked_path(root.path(), false).unwrap();
        let source = fs
            .acquire(&AcquisitionRequest {
                registered_source: root.path().to_path_buf(),
                authorized_identity: source_pin.identity().unwrap(),
            })
            .unwrap();
        let payloads = vec![Payload {
            // A seal landed mid-backup: only two bytes where the cut named four.
            name: "audit.log".into(),
            source: PayloadSource::Bytes(b"01".to_vec()),
            bytes: 10,
            sha256: String::new(),
            verify: Verify::Prefix(4),
        }];
        let error = publish_streaming(
            &fs,
            &output,
            boundary.as_ref(),
            source.as_ref(),
            &payloads,
            &mut |_| Ok(Vec::new()),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            std::fs::read_dir(&output).unwrap().count(),
            0,
            "nothing lands on a changed source"
        );
    }

    #[test]
    fn strict_keeps_the_cut_and_refuses_a_changed_source() {
        use sha2::Digest;
        let root = tempfile::tempdir().unwrap();
        let (output, fs) = test_boundaries(&root);
        let pin = fs.checked_path(&output, false).unwrap();
        let boundary = fs
            .acquire(&AcquisitionRequest {
                registered_source: output.clone(),
                authorized_identity: pin.identity().unwrap(),
            })
            .unwrap();
        let source_pin = fs.checked_path(root.path(), false).unwrap();
        let source = fs
            .acquire(&AcquisitionRequest {
                registered_source: root.path().to_path_buf(),
                authorized_identity: source_pin.identity().unwrap(),
            })
            .unwrap();
        // The freeze saw "abc"; a seal rewrote the index before the publish.
        let payloads = vec![Payload {
            name: "audit-segments.json".into(),
            source: PayloadSource::Bytes(b"abcdef".to_vec()),
            bytes: 3,
            sha256: hex(sha2::Sha256::digest(b"abc").as_slice()),
            verify: Verify::Strict,
        }];
        let error = publish_streaming(
            &fs,
            &output,
            boundary.as_ref(),
            source.as_ref(),
            &payloads,
            &mut |_| Ok(Vec::new()),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(
            error.message.contains("changed during backup"),
            "{}",
            error.message
        );
        assert_eq!(
            std::fs::read_dir(&output).unwrap().count(),
            0,
            "nothing lands on a changed source"
        );
    }
}
