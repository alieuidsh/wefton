use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, ListedKind,
};

use super::manifest_json;
use super::{acquire_directory, fail, inspect_entry};

pub(crate) const BASE_MANIFEST_NAME: &str = "base-manifest.json";
const MANIFEST_FORMAT: u64 = 1;
pub(crate) const MANIFEST_MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManifestFile {
    pub(crate) size: u64,
    pub(crate) sha256: String,
    pub(crate) mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BaseManifest {
    pub(crate) source: PathBuf,
    pub(crate) truncated: bool,
    pub(crate) files: BTreeMap<String, ManifestFile>,
    pub(crate) links: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TreeEntry {
    File(EntryIdentity),
    Link(String),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeWalk {
    pub(crate) entries: BTreeMap<String, TreeEntry>,
    pub(crate) truncated: bool,
}

fn invalid_name() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "Review copy entry name is not valid UTF-8".to_string(),
        vec![(
            "reason".to_string(),
            JsonValue::String("path_invalid".to_string()),
        )],
    )
}

pub(crate) fn open_directory(
    fs: &dyn FilesystemPort,
    path: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    acquire_directory(fs, path)
}

pub(crate) fn entry_present(fs: &dyn FilesystemPort, path: &Path) -> Result<bool, WeftonError> {
    let (identity, link) = inspect_entry(fs, path)?;
    Ok(link || identity.is_some())
}

/// The tree below `boundary`, leaving out (and not entering) what `wanted`
/// does not name.
pub(crate) fn walk_tree(
    boundary: &dyn FilesystemBoundary,
    max_entries: usize,
    wanted: &dyn Fn(&str) -> bool,
) -> Result<TreeWalk, WeftonError> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![String::new()];
    let mut names_left = 64 * 1024 * 1024;
    let mut entries_left = 500_000;
    while let Some(dir) = stack.pop() {
        let listed = match boundary.list_entries_bounded(Path::new(&dir), entries_left, names_left)
        {
            Ok(entries) => entries,
            Err(error) if error.code == ErrorCode::LimitExceeded => {
                return Ok(TreeWalk {
                    entries,
                    truncated: true,
                });
            }
            Err(error) => return Err(error),
        };
        entries_left -= listed.len();
        for entry in listed {
            names_left -= entry.name.as_os_str().as_encoded_bytes().len();
            let name = entry.name.to_str().ok_or_else(invalid_name)?;
            if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                return Err(invalid_name());
            }
            let child = if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            };
            if !wanted(&child) {
                continue;
            }
            let found = match entry.kind {
                ListedKind::Directory => {
                    stack.push(child);
                    continue;
                }
                ListedKind::Symlink => {
                    let target = boundary.read_link(Path::new(&child))?.unwrap_or_default();
                    TreeEntry::Link(target.to_string_lossy().into_owned())
                }
                ListedKind::File => match boundary.stat(Path::new(&child))? {
                    Some(identity) if identity.kind == EntryKind::File => TreeEntry::File(identity),
                    _ => TreeEntry::Other,
                },
                ListedKind::Other => TreeEntry::Other,
            };
            entries.insert(child, found);
            if entries.len() > max_entries {
                return Ok(TreeWalk {
                    entries,
                    truncated: true,
                });
            }
        }
    }
    Ok(TreeWalk {
        entries,
        truncated: false,
    })
}

pub(crate) fn read_copied(
    boundary: &dyn FilesystemBoundary,
    relative: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, WeftonError> {
    boundary.read_bounded(Path::new(relative), max_bytes)
}

fn manifest_value(manifest: &BaseManifest) -> JsonValue {
    let text = |value: &str| JsonValue::String(value.to_string());
    let files = manifest
        .files
        .iter()
        .map(|(path, file)| {
            JsonValue::Object(BTreeMap::from([
                ("path".to_string(), text(path)),
                (
                    "size".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(file.size)),
                ),
                ("sha256".to_string(), text(&file.sha256)),
                (
                    "mode".to_string(),
                    file.mode.map_or(JsonValue::Null, |mode| {
                        JsonValue::Number(JsonNumber::Unsigned(u64::from(mode)))
                    }),
                ),
            ]))
        })
        .collect();
    let links = manifest
        .links
        .iter()
        .map(|(path, target)| {
            JsonValue::Object(BTreeMap::from([
                ("path".to_string(), text(path)),
                ("target".to_string(), text(target)),
            ]))
        })
        .collect();
    JsonValue::Object(BTreeMap::from([
        (
            "format".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(MANIFEST_FORMAT)),
        ),
        (
            "source".to_string(),
            text(&manifest.source.to_string_lossy()),
        ),
        ("truncated".to_string(), JsonValue::Bool(manifest.truncated)),
        ("files".to_string(), JsonValue::Array(files)),
        ("links".to_string(), JsonValue::Array(links)),
    ]))
}

fn field<'a>(map: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match map.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn manifest_from(value: &JsonValue) -> Option<BaseManifest> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    if map.get("format") != Some(&JsonValue::Number(JsonNumber::Unsigned(MANIFEST_FORMAT))) {
        return None;
    }
    let source = PathBuf::from(field(map, "source").filter(|path| !path.is_empty())?);
    let JsonValue::Bool(truncated) = map.get("truncated")? else {
        return None;
    };
    let mut files = BTreeMap::new();
    let JsonValue::Array(items) = map.get("files")? else {
        return None;
    };
    for item in items {
        let JsonValue::Object(entry) = item else {
            return None;
        };
        let size = match entry.get("size")? {
            JsonValue::Number(JsonNumber::Unsigned(size)) => *size,
            _ => return None,
        };
        let mode = match entry.get("mode")? {
            JsonValue::Null => None,
            JsonValue::Number(JsonNumber::Unsigned(mode)) => Some(u32::try_from(*mode).ok()?),
            _ => return None,
        };
        let file = ManifestFile {
            size,
            sha256: field(entry, "sha256")?.to_string(),
            mode,
        };
        files.insert(field(entry, "path")?.to_string(), file);
    }
    let mut links = BTreeMap::new();
    let JsonValue::Array(items) = map.get("links")? else {
        return None;
    };
    for item in items {
        let JsonValue::Object(entry) = item else {
            return None;
        };
        links.insert(
            field(entry, "path")?.to_string(),
            field(entry, "target")?.to_string(),
        );
    }
    Some(BaseManifest {
        source,
        truncated: *truncated,
        files,
        links,
    })
}

fn build_manifest(
    fs: &dyn FilesystemPort,
    copy_dir: &Path,
    source: &Path,
    max_entries: usize,
    max_bytes: u64,
) -> Result<BaseManifest, WeftonError> {
    let boundary = acquire_directory(fs, copy_dir)?;
    let built = (|| {
        let walk = walk_tree(boundary.as_ref(), max_entries, &|_| true)?;
        let mut manifest = BaseManifest {
            source: source.to_path_buf(),
            truncated: walk.truncated,
            files: BTreeMap::new(),
            links: BTreeMap::new(),
        };
        if walk.truncated {
            return Ok(manifest);
        }
        for (path, entry) in walk.entries {
            match entry {
                TreeEntry::File(identity) => {
                    // The request's limit, not the global one: a copy the
                    // request allows is not refused while it is listed.
                    let (size, sha256) = boundary.digest_file(Path::new(&path), max_bytes)?;
                    let mode = match boundary.file_mode(Path::new(&path), &identity) {
                        Ok(mode) => Some(mode),
                        Err(error) if error.code == ErrorCode::Unsupported => None,
                        Err(error) => return Err(error),
                    };
                    manifest
                        .files
                        .insert(path, ManifestFile { size, sha256, mode });
                }
                TreeEntry::Link(target) => {
                    manifest.links.insert(path, target);
                }
                TreeEntry::Other => {}
            }
        }
        Ok(manifest)
    })();
    let closed = boundary.close();
    let manifest = built?;
    closed?;
    Ok(manifest)
}

pub(super) fn write_base_manifest(
    fs: &dyn FilesystemPort,
    envelope: &Path,
    copy_dir: &Path,
    source: &Path,
    max_bytes: u64,
) -> Result<(), WeftonError> {
    let manifest = build_manifest(
        fs,
        copy_dir,
        source,
        crate::review_record::patch_max_inventory_entries(),
        max_bytes,
    )?;
    let mut text = String::new();
    manifest_json::encode(&manifest_value(&manifest), &mut text);
    let boundary = acquire_directory(fs, envelope)?;
    let written = boundary.create_file(Path::new(BASE_MANIFEST_NAME), text.as_bytes(), 0o400);
    let closed = boundary.close();
    written?;
    closed
}

pub(crate) fn read_base_manifest(
    fs: &dyn FilesystemPort,
    envelope: &Path,
) -> Result<Option<BaseManifest>, WeftonError> {
    let boundary = acquire_directory(fs, envelope)?;
    let read = (|| {
        match boundary.stat(Path::new(BASE_MANIFEST_NAME))? {
            Some(identity) if identity.kind == EntryKind::File => {}
            _ => return Ok(None),
        }
        if boundary.read_link(Path::new(BASE_MANIFEST_NAME))?.is_some() {
            return Ok(None);
        }
        let bytes = boundary.read_bounded(Path::new(BASE_MANIFEST_NAME), MANIFEST_MAX_BYTES)?;
        Ok(String::from_utf8(bytes)
            .ok()
            .and_then(|text| manifest_json::parse(&text))
            .and_then(|value| manifest_from(&value)))
    })();
    let closed = boundary.close();
    let manifest = read?;
    closed?;
    Ok(manifest)
}

#[cfg(test)]
mod manifest_cap_tests {
    use super::*;
    use wefton_foundation::core_error::WeftonError;
    use wefton_state_ports::filesystem::*;

    /// Bigger than the global copy limit, smaller than the request in the test.
    const BIG: u64 = 9 * 1024 * 1024 * 1024;

    fn dir_identity() -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode: 2,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }

    fn file_identity() -> EntryIdentity {
        EntryIdentity {
            kind: EntryKind::File,
            ..dir_identity()
        }
    }

    fn unsupported(what: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: what.to_string(),
            details: Default::default(),
        }
    }

    struct Pin;

    impl PinnedEntry for Pin {
        fn identity(&self) -> Option<EntryIdentity> {
            Some(dir_identity())
        }

        fn check(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn check_parents(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    /// One file of BIG bytes, held as a number, never as bytes.
    struct OneBigFile;

    impl FilesystemBoundary for OneBigFile {
        fn identity(&self) -> EntryIdentity {
            dir_identity()
        }

        fn validate_for_launch(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn lease(
            &self,
            _relative: &Path,
            _options: &LeaseOptions,
        ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            Err(unsupported("lease"))
        }

        fn stat(&self, _relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
            Ok(Some(file_identity()))
        }

        fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
            Err(unsupported("list"))
        }

        fn list_entries_bounded(
            &self,
            relative: &Path,
            _max_entries: usize,
            _max_name_bytes: usize,
        ) -> Result<Vec<ListedEntry>, WeftonError> {
            if relative.as_os_str().is_empty() {
                Ok(vec![ListedEntry {
                    name: PathBuf::from("big.bin"),
                    kind: ListedKind::File,
                }])
            } else {
                Ok(Vec::new())
            }
        }

        fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
            Err(unsupported("read"))
        }

        fn digest_file(
            &self,
            _relative: &Path,
            max_bytes: u64,
        ) -> Result<(u64, String), WeftonError> {
            // Like the real one: past the cap it refuses, without reading.
            if BIG > max_bytes {
                return Err(WeftonError {
                    code: ErrorCode::LimitExceeded,
                    message: "file is larger than allowed".to_string(),
                    details: Default::default(),
                });
            }
            Ok((BIG, "0123456789abcdef".repeat(4)))
        }

        fn file_mode(
            &self,
            _relative: &Path,
            _identity: &EntryIdentity,
        ) -> Result<u32, WeftonError> {
            Err(unsupported("mode"))
        }

        fn create_file(
            &self,
            _relative: &Path,
            _bytes: &[u8],
            _permissions: u32,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            Err(unsupported("create"))
        }

        fn create_directory(&self, _relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            Err(unsupported("mkdir"))
        }

        fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
            Ok(None)
        }

        fn create_symlink(
            &self,
            _relative: &Path,
            _target: &Path,
            _is_dir: bool,
        ) -> Result<(), WeftonError> {
            Err(unsupported("symlink"))
        }

        fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
            Err(unsupported("remove"))
        }

        fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
            Err(unsupported("remove_tree"))
        }

        fn acquire_owned(
            &self,
            _relative: &Path,
            _identity: &EntryIdentity,
            _purpose: &str,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            Err(unsupported("owned"))
        }

        fn new_child_destination(
            &self,
            _relative: &Path,
        ) -> Result<Box<dyn RenameDestination>, WeftonError> {
            Err(unsupported("destination"))
        }

        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    struct FakeFs;

    impl FilesystemPort for FakeFs {
        fn checked_path(
            &self,
            _path: &Path,
            _allow_missing: bool,
        ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            Ok(Box::new(Pin))
        }

        fn acquire(
            &self,
            _request: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            Ok(Box::new(OneBigFile))
        }

        fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
            Ok(true)
        }

        fn allocate_disposable_copy(
            &self,
            _source: &AcquisitionRequest,
            _cwd: &Path,
            _parent: &Path,
        ) -> Result<DisposableCopy, WeftonError> {
            Err(unsupported("disposable"))
        }

        fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
            Err(unsupported("stat"))
        }

        fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
            Ok(path.to_path_buf())
        }
    }

    #[test]
    fn the_manifest_honors_the_request_limit_past_the_global() {
        let fs = FakeFs;
        let manifest = build_manifest(
            &fs,
            Path::new("copy"),
            Path::new("src"),
            100,
            16 * 1024 * 1024 * 1024,
        )
        .expect("the request allows 16 GiB");
        assert_eq!(manifest.files["big.bin"].size, BIG);
    }

    #[test]
    fn the_manifest_refuses_past_the_request_limit() {
        let fs = FakeFs;
        let error =
            build_manifest(&fs, Path::new("copy"), Path::new("src"), 100, 1024).unwrap_err();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
    }
}
