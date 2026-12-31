//! The mod store: chosen mods kept in wefton's own data folder.
//!
//! Each mod lives at `<data-dir>/mods/<digest>/`, addressed by the digest of
//! its content. A task records the digest when it starts and keeps reading
//! that content to its end, even after another mod is chosen, the source
//! folder changes or disappears, or the program restarts. A stored copy that
//! no longer matches its digest is refused, never silently replaced.
//!
//! This module is pure orchestration: it validates digests, reads packs
//! through a [`wefton_state_ports::mod_store::ModStorePort`], and checks
//! every pack with the one loader. Crash-safe publishing, private
//! permissions and symlink-safe reading live in the port implementation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::mod_store::ModStorePort;

use crate::loader::{LoadedMod, load_pack};
use crate::model::{MAX_FILE_BYTES, mod_files};

fn store_error(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && (b.is_ascii_digit() || b.is_ascii_lowercase()))
}

fn checked_digest(digest: &str) -> Result<(), WeftonError> {
    if is_digest(digest) {
        return Ok(());
    }
    Err(store_error(
        "mod_digest_invalid",
        "the mod digest is malformed",
        "mod 摘要格式錯誤",
    ))
}

/// Loads and checks the mod in `dir`: reads the pack through the port, then
/// the one validation. Only the fixed file names are read, so no manifest
/// entry can steer a path out of the folder.
pub fn load_dir(mods: &dyn ModStorePort, dir: &Path) -> Result<LoadedMod, WeftonError> {
    let pack = mods.read_pack(dir, &mod_files(), MAX_FILE_BYTES)?;
    let loaded = load_pack(&pack)?;
    if loaded.manifest.id == "builtin" {
        return Err(store_error(
            "mod_id_reserved",
            "the mod id `builtin` is reserved for the built-in mod",
            "mod id `builtin` 保留給內建 mod 使用",
        ));
    }
    Ok(loaded)
}

/// Copies a checked mod into the store and returns its digest directory.
/// Installing the same content twice is a no-op; a stored copy that no
/// longer matches its digest is replaced by the freshly checked content.
pub fn install(
    mods: &dyn ModStorePort,
    data_dir: &Path,
    loaded: &LoadedMod,
    now: std::time::SystemTime,
    pid: u32,
) -> Result<PathBuf, WeftonError> {
    checked_digest(&loaded.digest)?;
    let mut files = Vec::with_capacity(mod_files().len());
    for rel in mod_files() {
        let bytes = loaded.files.get(&rel).ok_or_else(|| {
            store_error(
                "mod_file_missing",
                "the checked mod misses a file",
                "已檢查的 mod 缺少檔案",
            )
        })?;
        files.push((rel, bytes.as_bytes().to_vec()));
    }
    mods.installed_put(data_dir, &loaded.digest, &files, now, pid)
}

/// Loads the stored copy of `digest` and refuses it unless it still matches.
pub fn load_installed(
    mods: &dyn ModStorePort,
    data_dir: &Path,
    digest: &str,
) -> Result<LoadedMod, WeftonError> {
    checked_digest(digest)?;
    let pack = mods.installed_get(data_dir, digest, &mod_files(), MAX_FILE_BYTES)?;
    let loaded = load_pack(&pack)?;
    if loaded.digest != digest {
        return Err(store_error(
            "mod_digest_mismatch",
            "the stored mod copy no longer matches its digest",
            "已存放的 mod 與其摘要不符",
        ));
    }
    Ok(loaded)
}

/// Installs the built-in mod when its copy is missing or stale, then loads it.
pub fn ensure_builtin(
    mods: &dyn ModStorePort,
    data_dir: &Path,
    now: std::time::SystemTime,
    pid: u32,
) -> Result<LoadedMod, WeftonError> {
    let builtin = crate::builtin::builtin()?;
    match load_installed(mods, data_dir, &builtin.digest) {
        Ok(loaded) => Ok(loaded),
        Err(_) => {
            install(mods, data_dir, &builtin, now, pid)?;
            load_installed(mods, data_dir, &builtin.digest)
        }
    }
}

/// One installed mod for `mod list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledMod {
    pub id: String,
    pub version: String,
    pub digest: String,
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

/// Every valid installed mod, sorted by id then digest. Staging directories
/// and copies that no longer match their digest are skipped, never listed.
pub fn list_installed(mods: &dyn ModStorePort, data_dir: &Path) -> Vec<InstalledMod> {
    let mut installed = Vec::new();
    let digests = mods.installed_list(data_dir).unwrap_or_default();
    for digest in digests {
        let Ok(loaded) = load_installed(mods, data_dir, &digest) else {
            continue;
        };
        installed.push(InstalledMod {
            id: loaded.manifest.id,
            version: loaded.manifest.version,
            digest: loaded.digest,
        });
    }
    installed.sort_by(|a, b| (&a.id, &a.digest).cmp(&(&b.id, &b.digest)));
    installed
}
