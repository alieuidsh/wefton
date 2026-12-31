//! The filesystem side of the mod pack store.
//!
//! [`FileModStore`] implements [`wefton_state_ports::mod_store::ModStorePort`]:
//! it reads pack folders and keeps installed packs under
//! `<data_dir>/mods/<digest>/`. Reading stays as strong as the old in-crate
//! loader: no link is followed, only regular files are read, the type check
//! and the read look at the same opened file, and no file is read past the
//! limit. Installs are crash-safe: files land with private permissions in a
//! staging sibling and one atomic rename publishes them. Time and process id
//! arrive as values, so staging names and stale staging cleanup are
//! deterministic.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::mod_store::{ModPack, ModStorePort, PackEntryKind, pack_digest};

#[cfg(test)]
#[path = "mod_store_tests.rs"]
mod tests;

fn refuse(reason: &str, file: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{file}: {en} / {zh}"),
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("file".to_string(), JsonValue::String(file.to_string())),
        ]),
    }
}

fn store_error(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn folder_missing(dir: &Path) -> WeftonError {
    refuse(
        "mod_folder_missing",
        dir.to_string_lossy().as_ref(),
        "the mod folder is missing",
        "找不到 mod 資料夾",
    )
}

/// Every path below a pack folder or the store is reached through here.
#[path = "mod_store_beneath.rs"]
mod beneath;
use beneath::{Fault, Folder};

/// The pinned crash-leftover sweep (SOAK B): every removal below the data
/// folder goes through file descriptors here, never through path strings.
#[cfg(target_os = "linux")]
pub use beneath::{SweepCounts, SweepRules, sweep_pinned};

fn path_invalid(rel: &str) -> WeftonError {
    store_error(
        "mod_path_invalid",
        &format!("`{rel}` is not a pack-relative path"),
        &format!("`{rel}` 不是 pack 相對路徑"),
    )
}

fn folder_is_link(dir: &Path) -> WeftonError {
    refuse(
        "mod_folder_is_link",
        dir.to_string_lossy().as_ref(),
        "the mod folder is a link",
        "mod 資料夾是連結",
    )
}

/// Reads the asked `files` below an open folder. A path that is not
/// pack-relative refuses the whole read.
fn read_files(
    root: &Folder,
    files: &[String],
    per_file_limit: u64,
) -> Result<ModPack, WeftonError> {
    let mut pack = ModPack::default();
    for rel in files {
        if beneath::parts(rel).is_none() {
            return Err(path_invalid(rel));
        }
        pack.files
            .insert(rel.clone(), root.read(rel, per_file_limit));
    }
    Ok(pack)
}

fn read_folder(dir: &Path, files: &[String], per_file_limit: u64) -> Result<ModPack, WeftonError> {
    let root = Folder::root(dir).map_err(|fault| match fault {
        Fault::Link => folder_is_link(dir),
        Fault::Other => refuse(
            "mod_folder_not_dir",
            dir.to_string_lossy().as_ref(),
            "the mod path is not a folder",
            "mod 路徑不是資料夾",
        ),
        Fault::Missing | Fault::Io => folder_missing(dir),
    })?;
    read_files(&root, files, per_file_limit)
}

#[cfg(test)]
fn mods_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(wefton_foundation::core_path_key::MODS_DIR_NAME)
}

/// The store folder of one digest; an error when the digest is malformed, so
/// no stored value can steer the path out of the store.
fn digest_dir(data_dir: &Path, digest: &str) -> Result<PathBuf, WeftonError> {
    wefton_foundation::core_path_key::checked_mod_digest_dir(data_dir, digest).ok_or_else(|| {
        store_error(
            "mod_digest_invalid",
            "the mod digest is malformed",
            "mod 摘要格式錯誤",
        )
    })
}

/// True when the folder `name` in the store holds exactly the bytes of `files`
/// and they match `digest`. Anything else (missing, linked, unreadable,
/// longer) never matches.
fn copy_matches(store: &Folder, name: &str, files: &[(String, Vec<u8>)], digest: &str) -> bool {
    let Ok(copy) = store.folder(name) else {
        return false;
    };
    let mut found = Vec::with_capacity(files.len());
    for (rel, bytes) in files {
        let entry = copy.read(rel, bytes.len() as u64);
        if entry.kind != PackEntryKind::Regular {
            return false;
        }
        found.push(entry.bytes);
    }
    pack_digest(
        files
            .iter()
            .zip(found.iter())
            .map(|((rel, _), bytes)| (rel.as_str(), bytes.as_slice())),
    ) == digest
}

fn write_failed() -> WeftonError {
    store_error(
        "mod_store_io",
        "cannot write the mod store",
        "無法寫入 mod 存放區",
    )
}

/// The store folder of `data_dir`, created (with the data folder) private.
fn create_store(data_dir: &Path) -> Result<Folder, WeftonError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(data_dir).map_err(|_| write_failed())?;
    Folder::trusted(data_dir)
        .and_then(|data| data.ensure_folder(wefton_foundation::core_path_key::MODS_DIR_NAME))
        .map_err(|_| write_failed())
}

/// The store folder when it exists; a link in its place is refused.
fn open_store(data_dir: &Path) -> Result<Option<Folder>, Fault> {
    let data = match Folder::trusted(data_dir) {
        Ok(data) => data,
        Err(Fault::Missing) => return Ok(None),
        Err(fault) => return Err(fault),
    };
    match data.folder(wefton_foundation::core_path_key::MODS_DIR_NAME) {
        Ok(store) => Ok(Some(store)),
        Err(Fault::Missing) => Ok(None),
        Err(fault) => Err(fault),
    }
}

fn staged_dir(store: &Folder, now: std::time::SystemTime, pid: u32) -> Result<String, WeftonError> {
    for attempt in 0..100u32 {
        let name = format!(
            ".tmp-{pid}-{}",
            wefton_foundation::sha256_hex(format!("{now:?}{pid}{attempt}").as_bytes())
                .chars()
                .take(16)
                .collect::<String>()
        );
        match store.new_folder(&name) {
            Ok(()) => return Ok(name),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    Err(store_error(
        "mod_store_io",
        "cannot stage the mod copy",
        "無法暫存 mod",
    ))
}

/// Removes staging directories older than an hour by `now`; readers ignore
/// them anyway, so leftovers of an interrupted publish never pile up.
fn sweep_stale_tmp(store: &Folder, now: std::time::SystemTime) {
    for name in store.names().unwrap_or_default() {
        if !name.starts_with(".tmp-") {
            continue;
        }
        let stale = store
            .modified(&name)
            .and_then(|time| now.duration_since(time).ok())
            .is_some_and(|age| age.as_secs() >= 3600);
        if stale {
            let _ = store.remove(&name);
        }
    }
}

/// The filesystem-backed mod pack store. Stateless: every call names the
/// directories it touches.
pub struct FileModStore;

impl ModStorePort for FileModStore {
    fn read_pack(
        &self,
        dir: &Path,
        files: &[String],
        per_file_limit: u64,
    ) -> Result<ModPack, WeftonError> {
        read_folder(dir, files, per_file_limit)
    }

    fn installed_put(
        &self,
        data_dir: &Path,
        digest: &str,
        files: &[(String, Vec<u8>)],
        now: std::time::SystemTime,
        pid: u32,
    ) -> Result<PathBuf, WeftonError> {
        if files.is_empty() {
            return Err(store_error(
                "mod_path_invalid",
                "the pack lists no files",
                "此 pack 未列出任何檔案",
            ));
        }
        for (rel, _) in files {
            if beneath::parts(rel).is_none() {
                return Err(path_invalid(rel));
            }
        }
        let target = digest_dir(data_dir, digest)?;
        let store = create_store(data_dir)?;
        if copy_matches(&store, digest, files, digest) {
            return Ok(target);
        }
        match store.remove(digest) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(store_error(
                    "mod_store_io",
                    "cannot replace the stored mod copy",
                    "無法取代已存放的 mod",
                ));
            }
        }
        sweep_stale_tmp(&store, now);
        let staging = staged_dir(&store, now, pid)?;
        let done = (|| -> Result<(), WeftonError> {
            {
                let folder = store.folder(&staging).map_err(|_| write_failed())?;
                for (rel, bytes) in files {
                    folder.create(rel, bytes).map_err(|_| write_failed())?;
                }
            }
            if !copy_matches(&store, &staging, files, digest) {
                return Err(store_error(
                    "mod_digest_mismatch",
                    "the staged mod copy does not match its digest",
                    "暫存的 mod 與其摘要不符",
                ));
            }
            match store.rename(&staging, digest) {
                Ok(()) => Ok(()),
                Err(_) if copy_matches(&store, digest, files, digest) => Ok(()),
                Err(_) => Err(store_error(
                    "mod_store_io",
                    "cannot publish the mod copy",
                    "無法發佈 mod",
                )),
            }
        })();
        // Gone already after a successful rename.
        let _ = store.remove(&staging);
        done?;
        Ok(target)
    }

    fn installed_get(
        &self,
        data_dir: &Path,
        digest: &str,
        files: &[String],
        per_file_limit: u64,
    ) -> Result<ModPack, WeftonError> {
        let dir = digest_dir(data_dir, digest)?;
        let missing = || {
            store_error(
                "mod_copy_missing",
                "the stored mod copy is missing",
                "找不到已存放的 mod",
            )
        };
        let fail = |fault| match fault {
            Fault::Link => folder_is_link(&dir),
            _ => missing(),
        };
        let store = open_store(data_dir).map_err(fail)?.ok_or_else(missing)?;
        let copy = store.folder(digest).map_err(fail)?;
        read_files(&copy, files, per_file_limit)
    }

    fn installed_list(&self, data_dir: &Path) -> Result<Vec<String>, WeftonError> {
        let Ok(Some(store)) = open_store(data_dir) else {
            return Ok(Vec::new());
        };
        Ok(store
            .names()
            .unwrap_or_default()
            .into_iter()
            .filter(|name| {
                wefton_foundation::core_path_key::checked_mod_digest_dir(data_dir, name).is_some()
            })
            .collect())
    }

    fn installed_remove(&self, data_dir: &Path, digest: &str) -> Result<bool, WeftonError> {
        digest_dir(data_dir, digest)?;
        let failed = || {
            store_error(
                "mod_store_io",
                "cannot remove the stored mod copy",
                "無法刪除已存放的 mod",
            )
        };
        let Some(store) = open_store(data_dir).map_err(|_| failed())? else {
            return Ok(false);
        };
        match store.remove(digest) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(failed()),
        }
    }
}
