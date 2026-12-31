//! Runtime images outside the data root (a CLI installed under the user's
//! profile, for example) run from a verified copy inside the data root: the
//! AppContainer is only ever granted objects the data root owns, and a grant
//! never falls back to the outside path.
//!
//! Copies are content-addressed: `<data>\image-cache\<program digest>\<name>`,
//! staged once (digest checked while copying) in host-only directories, so
//! agents cannot write them. Each launch confirms the copy is the one staged
//! (same file identity, size and digest record); a changed identity is
//! re-verified against the full digest. Per runtime the current image and at
//! most one previous image are kept; older ones are removed once no running
//! turn holds them, and each removal is recorded.

use super::*;
use wefton_foundation::core_error::JsonValue;

const CACHE_DIR: &str = "image-cache";
const REMOVALS: &str = "removals.jsonl";

fn hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One bilingual refusal naming the image and why it could not be staged.
fn image_refusal(reason: &'static str, image: &Path, cause: &str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::Forbidden,
        reason,
        &format!(
            "the runtime image {} cannot run from the data folder: {cause} / 執行檔 {} 無法從資料夾執行：{cause}",
            image.display(),
            image.display()
        ),
    );
    error.details.insert(
        "image".into(),
        JsonValue::String(image.display().to_string()),
    );
    error
}

fn normalized(path: &Path) -> String {
    plan::strip_verbatim_prefix(&path.to_string_lossy())
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Whether `path` lies inside `data_root` (lexically, no `..` steps).
pub(super) fn inside(data_root: &Path, path: &Path) -> bool {
    use std::path::Component;
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    let root = normalized(data_root);
    let candidate = normalized(path);
    candidate.len() > root.len() + 1
        && candidate.starts_with(&root)
        && candidate.as_bytes()[root.len()] == b'\\'
}

/// A cache folder only the owner can change. Besides the owner, SYSTEM and Administrators it may
/// carry exactly the read and list entries the sandbox ledger recorded for this install's agents
/// (a launch grants them on the image folder and lists through its ancestors).
fn host_only_dir(
    data_root: &Path,
    parent: &Path,
    name: &str,
    image: &Path,
) -> Result<PathBuf, WeftonError> {
    let path = parent.join(name);
    if path.exists() {
        os::verify_host_only_directory_under(data_root, &path).map_err(|_| {
            image_refusal(
                "image_cache_unverified",
                image,
                "the image cache folder is not private to this user",
            )
        })?;
    } else {
        os::create_host_only_directory(parent, name).map_err(|error| {
            image_refusal(
                "image_stage_failed",
                image,
                &format!(
                    "the image cache folder could not be created ({})",
                    error.message
                ),
            )
        })?;
    }
    Ok(path)
}

struct Record {
    digest: String,
    size: u64,
    volume_serial: u64,
    file_id: u128,
}

fn record_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.staged.json"))
}

fn read_record(path: &Path) -> Option<Record> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(Record {
        digest: value["digest"].as_str()?.to_owned(),
        size: value["size"].as_u64()?,
        volume_serial: value["volumeSerial"].as_u64()?,
        file_id: value["fileId"].as_str()?.parse().ok()?,
    })
}

fn write_record(path: &Path, record: &Record, source: &Path) -> std::io::Result<()> {
    let text = serde_json::json!({
        "digest": record.digest,
        "size": record.size,
        "volumeSerial": record.volume_serial,
        "fileId": record.file_id.to_string(),
        "source": source.display().to_string(),
    })
    .to_string();
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, path)
}

/// The staged copy's identity and size, as the record keeps them.
fn observed(path: &Path, image: &PinnedImage) -> Option<(u64, u128, u64)> {
    let identity = os::capture_identity(path).ok()?;
    let size = image.file.metadata().ok()?.len();
    Some((identity.volume_serial, identity.file_id, size))
}

/// The pinned copy at `staged` when it is the one staged for `digest`: same
/// identity and size as its record, or, when those changed, a full digest.
fn reuse(
    staged: &Path,
    record_file: &Path,
    source: &Path,
    digest: &str,
    end: Instant,
) -> Option<PinnedImage> {
    if !staged.exists() {
        return None;
    }
    let mut image = open_image(staged, end).ok()?;
    let (volume_serial, file_id, size) = observed(staged, &image)?;
    if let Some(record) = read_record(record_file)
        && record.digest == digest
        && record.size == size
        && record.volume_serial == volume_serial
        && record.file_id == file_id
    {
        return Some(image);
    }
    // The identity changed (or the record is gone): re-verify the full digest.
    if image_digest(&mut image.file, None, end).ok()? != digest {
        return None;
    }
    let record = Record {
        digest: digest.to_owned(),
        size,
        volume_serial,
        file_id,
    };
    write_record(record_file, &record, source).ok()?;
    open_image(staged, end).ok()
}

/// Copies `source` to `target` while hashing it; the copy is kept only when
/// its digest is `digest`.
fn stage_copy(source: &Path, target: &Path, digest: &str, end: Instant) -> Result<(), WeftonError> {
    let mut from = open_image(source, end).map_err(|_| {
        image_refusal(
            "image_stage_failed",
            source,
            "the installed image could not be opened",
        )
    })?;
    let partial = target.with_extension(format!("partial-{}", std::process::id()));
    let _ = std::fs::remove_file(&partial);
    let result = (|| {
        use sha2::{Digest, Sha256};
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&partial)
            .map_err(|error| {
                image_refusal(
                    "image_stage_failed",
                    source,
                    &format!("the copy could not be created ({error})"),
                )
            })?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            if Instant::now() >= end {
                return Err(image_refusal(
                    "image_stage_failed",
                    source,
                    "the launch deadline passed while copying; the next launch continues",
                ));
            }
            let n = from.file.read(&mut buf).map_err(|error| {
                image_refusal(
                    "image_stage_failed",
                    source,
                    &format!("the installed image could not be read ({error})"),
                )
            })?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n]).map_err(|error| {
                image_refusal(
                    "image_stage_failed",
                    source,
                    &format!("the copy could not be written, the disk may be full ({error})"),
                )
            })?;
            hash.update(&buf[..n]);
        }
        to.sync_all().map_err(|error| {
            image_refusal(
                "image_stage_failed",
                source,
                &format!("the copy could not be saved ({error})"),
            )
        })?;
        let got: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if got != digest {
            return Err(image_refusal(
                "image_digest_mismatch",
                source,
                "its digest differs from the admitted one; admit it again with wefton setup",
            ));
        }
        drop(to);
        if target.exists() {
            // Another launch staged it meanwhile; its copy is checked on reuse.
            return Ok(());
        }
        std::fs::rename(&partial, target).map_err(|error| {
            image_refusal(
                "image_stage_failed",
                source,
                &format!("the copy could not be put in place ({error})"),
            )
        })
    })();
    let _ = std::fs::remove_file(&partial);
    result
}

/// The pinned copy of `source` (digest `digest`) in the image cache group
/// `group`, staged now if it is not there yet.
pub(super) fn cached_image(
    data_root: &Path,
    group: &str,
    source: &Path,
    digest: &str,
    end: Instant,
) -> Result<PinnedImage, WeftonError> {
    if !hex64(group) || !hex64(digest) {
        return Err(denied("windows_image_unverified"));
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && !name.contains(['\\', '/', ':']))
        .ok_or_else(|| image_refusal("image_stage_failed", source, "the image has no file name"))?
        .to_owned();
    let cache = host_only_dir(data_root, data_root, CACHE_DIR, source)?;
    let dir = host_only_dir(data_root, &cache, group, source)?;
    let staged = dir.join(&name);
    let record_file = record_path(&dir, &name);
    if let Some(image) = reuse(&staged, &record_file, source, digest, end) {
        return Ok(image);
    }
    if staged.exists() {
        // A copy that is not the staged one is replaced.
        std::fs::remove_file(&staged).map_err(|error| {
            image_refusal(
                "image_stage_failed",
                source,
                &format!("a stale copy could not be replaced ({error})"),
            )
        })?;
    }
    stage_copy(source, &staged, digest, end)?;
    let image = open_image(&staged, end).map_err(|_| {
        image_refusal(
            "image_stage_failed",
            source,
            "the staged copy could not be opened",
        )
    })?;
    let (volume_serial, file_id, size) = observed(&staged, &image).ok_or_else(|| {
        image_refusal(
            "image_stage_failed",
            source,
            "the staged copy could not be identified",
        )
    })?;
    let record = Record {
        digest: digest.to_owned(),
        size,
        volume_serial,
        file_id,
    };
    write_record(&record_file, &record, source).map_err(|error| {
        image_refusal(
            "image_stage_failed",
            source,
            &format!("the staged copy could not be recorded ({error})"),
        )
    })?;
    Ok(image)
}

fn runtime_index(cache: &Path, runtime_id: &str) -> PathBuf {
    let key: String = runtime_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    cache.join(format!("runtime-{key}.json"))
}

/// Marks `group` as the runtime's current image, keeps the one before it, and
/// removes older groups once no running turn holds them (a group whose files
/// are still open or mapped stays listed and is tried again next time). Each
/// removal is recorded in `removals.jsonl`. Best effort: a launch never fails
/// because an old image could not be removed yet.
pub(super) fn settle_runtime(data_root: &Path, runtime_id: &str, group: &str) {
    let cache = data_root.join(CACHE_DIR);
    let index = runtime_index(&cache, runtime_id);
    let value: serde_json::Value = std::fs::read_to_string(&index)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(serde_json::Value::Null);
    let text = |key: &str| value[key].as_str().filter(|g| hex64(g)).map(str::to_owned);
    let mut stale: Vec<String> = value["stale"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().filter(|g| hex64(g)).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let (current, previous) = match (text("current"), text("previous")) {
        (Some(current), previous) if current == group => (current, previous),
        (Some(current), previous) => {
            if let Some(previous) = previous.filter(|p| p != group) {
                stale.push(previous);
            }
            (group.to_owned(), Some(current))
        }
        (None, _) => (group.to_owned(), None),
    };
    stale.retain(|g| *g != current && Some(g) != previous.as_ref());
    stale.sort();
    stale.dedup();
    let mut kept = Vec::new();
    for old in stale {
        let dir = cache.join(&old);
        let removable = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| !entry.file_name().to_string_lossy().ends_with(".json"))
                    .all(|entry| std::fs::remove_file(entry.path()).is_ok())
            })
            .unwrap_or(true);
        if removable && (!dir.exists() || std::fs::remove_dir_all(&dir).is_ok()) {
            let line = serde_json::json!({
                "action": "image_cache.removed",
                "runtime": runtime_id,
                "digest": old,
                "atUnixMs": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0),
            })
            .to_string();
            let _ = OpenOptions::new()
                .create(true)
                .append(true)
                .open(cache.join(REMOVALS))
                .and_then(|mut file| writeln!(file, "{line}"));
        } else {
            kept.push(old);
        }
    }
    let next = serde_json::json!({
        "current": current,
        "previous": previous,
        "stale": kept,
    })
    .to_string();
    let temp = index.with_extension("json.tmp");
    if std::fs::write(&temp, next).is_ok() {
        let _ = std::fs::rename(&temp, &index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn digest_of(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A temporary folder removed when the test ends.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("wefton-image-cache-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn end() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn reason(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason.as_str()),
            _ => None,
        }
    }

    #[test]
    fn inside_is_lexical_and_never_climbs() {
        let root = Path::new(r"\\?\C:\Users\u\data");
        assert!(inside(
            root,
            Path::new(r"C:\Users\u\data\image-cache\x.exe")
        ));
        assert!(inside(root, Path::new(r"\\?\c:\users\U\DATA\a")));
        assert!(!inside(root, Path::new(r"C:\Users\u\data")));
        assert!(!inside(root, Path::new(r"C:\Users\u\database\x.exe")));
        assert!(!inside(root, Path::new(r"C:\Users\u\data\..\x.exe")));
        assert!(!inside(root, Path::new(r"C:\Program Files\x.exe")));
    }

    /// An image outside the data root is copied once into the cache, reused
    /// without a second copy while its identity holds, and a copy whose bytes
    /// differ from the admitted digest is refused, naming the image.
    #[test]
    fn an_outside_image_is_staged_once_and_reused() {
        let temp = TempDir::new();
        let data = temp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let data = data.canonicalize().unwrap();
        let installed = temp.path().join("installed");
        std::fs::create_dir(&installed).unwrap();
        let source = installed.canonicalize().unwrap().join("tool.exe");
        let bytes = b"fixture image bytes".repeat(1000);
        std::fs::write(&source, &bytes).unwrap();
        let digest = digest_of(&bytes);

        let first = cached_image(&data, &digest, &source, &digest, end()).unwrap();
        assert!(inside(&data, &first.path), "{}", first.path.display());
        assert_eq!(std::fs::read(&first.path).unwrap(), bytes);
        let staged = first.path.clone();
        let identity = os::capture_identity(&staged).unwrap();
        drop(first);
        let second = cached_image(&data, &digest, &source, &digest, end()).unwrap();
        assert_eq!(second.path, staged);
        assert_eq!(
            os::capture_identity(&staged).unwrap(),
            identity,
            "the cached copy was copied again"
        );
        drop(second);

        let other = digest_of(b"something else");
        let Err(error) = cached_image(&data, &other, &source, &other, end()) else {
            panic!("a copy with a different digest was accepted");
        };
        assert_eq!(reason(&error), Some("image_digest_mismatch"));
        assert!(error.message.contains("tool.exe") && error.message.contains(" / "));
        assert!(!data.join(CACHE_DIR).join(&other).join("tool.exe").exists());
    }

    /// Per runtime the current image and one previous image stay; an older
    /// one is removed and the removal is recorded.
    #[test]
    fn only_the_current_and_one_previous_image_stay() {
        let temp = TempDir::new();
        let data = temp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let data = data.canonicalize().unwrap();
        let installed = temp.path().join("installed");
        std::fs::create_dir(&installed).unwrap();
        let mut groups = Vec::new();
        for version in 0..3 {
            let source = installed.canonicalize().unwrap().join("tool.exe");
            let bytes = format!("version {version}").repeat(100).into_bytes();
            std::fs::write(&source, &bytes).unwrap();
            let digest = digest_of(&bytes);
            drop(cached_image(&data, &digest, &source, &digest, end()).unwrap());
            settle_runtime(&data, "runtime.a", &digest);
            groups.push(digest);
        }
        let cache = data.join(CACHE_DIR);
        assert!(!cache.join(&groups[0]).exists(), "the oldest image stayed");
        assert!(cache.join(&groups[1]).join("tool.exe").exists());
        assert!(cache.join(&groups[2]).join("tool.exe").exists());
        let removals = std::fs::read_to_string(cache.join(REMOVALS)).unwrap();
        assert_eq!(removals.lines().count(), 1, "{removals}");
        assert!(removals.contains(&groups[0]));
    }
}
