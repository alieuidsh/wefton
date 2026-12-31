use super::*;
use crate::model::MANIFEST_FILE;
use std::sync::Mutex;
use wefton_state_ports::mod_store::{ModPack, ModStorePort, PackEntry, PackEntryKind};

const MANIFEST: &str = "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n";

fn pack_with_manifest(manifest: &str) -> ModPack {
    let mut files = BTreeMap::new();
    for rel in mod_files() {
        let bytes = if rel == MANIFEST_FILE {
            manifest.as_bytes().to_vec()
        } else {
            format!("style for {rel}\n").into_bytes()
        };
        files.insert(rel, PackEntry::regular(bytes));
    }
    ModPack { files }
}

fn loaded_with_manifest(manifest: &str) -> LoadedMod {
    crate::loader::load_pack(&pack_with_manifest(manifest)).unwrap()
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("no reason: {other:?} {}", error.message),
    }
}

fn port_error(reason: &str, file: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{file}: {en} / {zh}"),
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("file".to_string(), JsonValue::String(file.to_string())),
        ]),
    }
}

/// An in-memory [`ModStorePort`]: no disk, deterministic order, faithful
/// errors. The scrambled list order proves the domain sorts.
#[derive(Default)]
struct FakeStore {
    copies: Mutex<BTreeMap<String, BTreeMap<String, Vec<u8>>>>,
    insertion_log: Mutex<Vec<String>>,
    folder_pack: Mutex<Option<ModPack>>,
    put_calls: Mutex<u64>,
    get_calls: Mutex<u64>,
}

impl FakeStore {
    fn with_pack(pack: ModPack) -> Self {
        FakeStore {
            folder_pack: Mutex::new(Some(pack)),
            ..FakeStore::default()
        }
    }

    fn tamper(&self, digest: &str, rel: &str, bytes: &[u8]) {
        self.copies
            .lock()
            .unwrap()
            .get_mut(digest)
            .unwrap()
            .insert(rel.to_owned(), bytes.to_vec());
    }
}

impl ModStorePort for FakeStore {
    fn read_pack(
        &self,
        dir: &Path,
        _files: &[String],
        _per_file_limit: u64,
    ) -> Result<ModPack, WeftonError> {
        self.folder_pack.lock().unwrap().clone().ok_or_else(|| {
            port_error(
                "mod_folder_missing",
                dir.to_string_lossy().as_ref(),
                "the mod folder is missing",
                "找不到 mod 資料夾",
            )
        })
    }

    fn installed_put(
        &self,
        data_dir: &Path,
        digest: &str,
        files: &[(String, Vec<u8>)],
        _now: std::time::SystemTime,
        _pid: u32,
    ) -> Result<PathBuf, WeftonError> {
        *self.put_calls.lock().unwrap() += 1;
        if !is_digest(digest) {
            return Err(store_error(
                "mod_digest_invalid",
                "the mod digest is malformed",
                "mod 摘要格式錯誤",
            ));
        }
        let stored: BTreeMap<String, Vec<u8>> = files.iter().cloned().collect();
        let staged = crate::loader::content_digest(&stored);
        if staged != digest {
            return Err(store_error(
                "mod_digest_mismatch",
                "the staged mod copy does not match its digest",
                "暫存的 mod 與其摘要不符",
            ));
        }
        self.copies
            .lock()
            .unwrap()
            .insert(digest.to_owned(), stored);
        self.insertion_log.lock().unwrap().push(digest.to_owned());
        Ok(data_dir
            .join(wefton_foundation::core_path_key::MODS_DIR_NAME)
            .join(digest))
    }

    fn installed_get(
        &self,
        _data_dir: &Path,
        digest: &str,
        files: &[String],
        _per_file_limit: u64,
    ) -> Result<ModPack, WeftonError> {
        *self.get_calls.lock().unwrap() += 1;
        if !is_digest(digest) {
            return Err(store_error(
                "mod_digest_invalid",
                "the mod digest is malformed",
                "mod 摘要格式錯誤",
            ));
        }
        let copies = self.copies.lock().unwrap();
        let stored = copies.get(digest).ok_or_else(|| {
            store_error(
                "mod_copy_missing",
                "the stored mod copy is missing",
                "找不到已存放的 mod",
            )
        })?;
        let mut pack = ModPack::default();
        for rel in files {
            match stored.get(rel) {
                Some(bytes) => {
                    pack.files
                        .insert(rel.clone(), PackEntry::regular(bytes.clone()));
                }
                None => {
                    pack.files
                        .insert(rel.clone(), PackEntry::status(PackEntryKind::Missing));
                }
            }
        }
        Ok(pack)
    }

    fn installed_list(&self, _data_dir: &Path) -> Result<Vec<String>, WeftonError> {
        let copies = self.copies.lock().unwrap();
        let log = self.insertion_log.lock().unwrap();
        let mut digests = Vec::new();
        for digest in log.iter().rev() {
            if copies.contains_key(digest) && !digests.contains(digest) {
                digests.push(digest.clone());
            }
        }
        Ok(digests)
    }

    fn installed_remove(&self, _data_dir: &Path, digest: &str) -> Result<bool, WeftonError> {
        if !is_digest(digest) {
            return Err(store_error(
                "mod_digest_invalid",
                "the mod digest is malformed",
                "mod 摘要格式錯誤",
            ));
        }
        Ok(self.copies.lock().unwrap().remove(digest).is_some())
    }
}

fn data_dir() -> PathBuf {
    PathBuf::from("fake-data-dir")
}

fn seed() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH
}

#[test]
fn install_then_load_roundtrip() {
    let mods = FakeStore::default();
    let loaded = loaded_with_manifest(MANIFEST);
    let target = install(&mods, &data_dir(), &loaded, seed(), 1234).unwrap();
    assert!(target.to_string_lossy().contains(&loaded.digest));
    let again = load_installed(&mods, &data_dir(), &loaded.digest).unwrap();
    assert_eq!(again.digest, loaded.digest);
    assert_eq!(again.manifest.id, "mine");
    // Installing twice publishes the same directory.
    assert_eq!(
        install(&mods, &data_dir(), &loaded, seed(), 1234).unwrap(),
        target
    );
}

#[test]
fn tampered_copy_is_refused() {
    let mods = FakeStore::default();
    let loaded = loaded_with_manifest(MANIFEST);
    install(&mods, &data_dir(), &loaded, seed(), 1234).unwrap();
    mods.tamper(&loaded.digest, "roles/worker.md", b"tampered\n");
    let error = load_installed(&mods, &data_dir(), &loaded.digest).unwrap_err();
    assert_eq!(reason_of(&error), "mod_digest_mismatch");
    assert!(error.message.contains(" / "), "{}", error.message);
}

#[test]
fn missing_copy_is_refused() {
    let mods = FakeStore::default();
    let error = load_installed(&mods, &data_dir(), &"0".repeat(64)).unwrap_err();
    assert_eq!(reason_of(&error), "mod_copy_missing");
}

#[test]
fn malformed_digest_cannot_escape() {
    let mods = FakeStore::default();
    for digest in ["..", "../x", &"g".repeat(64), &"A".repeat(64), "short"] {
        let mut loaded = loaded_with_manifest(MANIFEST);
        loaded.digest = digest.to_string();
        let error = install(&mods, &data_dir(), &loaded, seed(), 1234).unwrap_err();
        assert_eq!(reason_of(&error), "mod_digest_invalid", "{digest}");
        let error = load_installed(&mods, &data_dir(), digest).unwrap_err();
        assert_eq!(reason_of(&error), "mod_digest_invalid", "{digest}");
    }
    assert_eq!(
        *mods.put_calls.lock().unwrap(),
        0,
        "a malformed digest never reaches the port"
    );
    assert_eq!(
        *mods.get_calls.lock().unwrap(),
        0,
        "a malformed digest never reaches the port"
    );
}

#[test]
fn load_dir_refuses_user_mod_claiming_builtin_id() {
    let manifest = MANIFEST.replace("id = \"mine\"", "id = \"builtin\"");
    let mods = FakeStore::with_pack(pack_with_manifest(&manifest));
    let error = load_dir(&mods, Path::new("user-builtin")).unwrap_err();
    assert_eq!(reason_of(&error), "mod_id_reserved", "{error:?}");
}

#[test]
fn list_skips_corrupt_and_sorts_by_id() {
    let mods = FakeStore::default();
    assert!(list_installed(&mods, &data_dir()).is_empty());
    for id in ["a-mod", "b-mod", "c-mod"] {
        let loaded = loaded_with_manifest(&format!(
            "format_version = 1\nid = \"{id}\"\nmin_wefton = \"0.1.0\"\n"
        ));
        install(&mods, &data_dir(), &loaded, seed(), 1234).unwrap();
    }
    let b_digest = list_installed(&mods, &data_dir())
        .into_iter()
        .find(|row| row.id == "b-mod")
        .unwrap()
        .digest;
    mods.tamper(&b_digest, "roles/worker.md", b"tampered\n");
    let listed = list_installed(&mods, &data_dir());
    // The corrupt copy is skipped and the rest arrive sorted by id even
    // though the port lists insertion order, reversed.
    assert_eq!(
        listed.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        vec!["a-mod".to_owned(), "c-mod".to_owned()]
    );
}

#[test]
fn ensure_builtin_installs_and_loads() {
    let mods = FakeStore::default();
    let builtin = ensure_builtin(&mods, &data_dir(), seed(), 1234).unwrap();
    assert_eq!(builtin.manifest.id, "builtin");
    assert_eq!(
        ensure_builtin(&mods, &data_dir(), seed(), 1234)
            .unwrap()
            .digest,
        builtin.digest,
        "second call reuses the copy"
    );
    assert_eq!(
        *mods.put_calls.lock().unwrap(),
        1,
        "the matching copy is not published twice"
    );
}

#[test]
fn load_dir_reads_a_pack_through_the_port() {
    let mods = FakeStore::with_pack(pack_with_manifest(MANIFEST));
    let loaded = load_dir(&mods, Path::new("some-folder")).unwrap();
    assert_eq!(loaded.manifest.id, "mine");
    assert_eq!(loaded.texts.roles.len(), 4);
}

#[test]
fn load_dir_propagates_port_errors() {
    let mods = FakeStore::default();
    let error = load_dir(&mods, Path::new("missing-folder")).unwrap_err();
    assert_eq!(reason_of(&error), "mod_folder_missing");
    assert!(
        error.message.contains("missing-folder"),
        "{}",
        error.message
    );
}
