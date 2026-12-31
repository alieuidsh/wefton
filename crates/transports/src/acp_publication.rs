//! A durable undo record precedes the first rename. Its unlink commits.
//! Recovery is idempotent even when interrupted during restoration.
use super::{ManifestError, err, valid_community_id};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use wefton_contracts::runtime_list::community::{
    CommunityAdmissionRecord, parse_community_admissions, render_community_admissions,
};

const LOG: &str = ".community-undo.json";
type Snapshot = [Option<Vec<u8>>; 5];

fn files(root: &Path, id: &str) -> io::Result<[PathBuf; 5]> {
    if !valid_community_id(id) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let slug = &id["unverified.".len()..];
    for dir in [root.join("runtimes"), root.join("runtimes/community")] {
        match dir.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok([
        root.join("community-admissions.json"),
        root.join(format!("runtimes/community/{slug}.json")),
        root.join("community-audit.jsonl"),
        root.join("runtimes/registry.json"),
        root.join(format!(".acp-health-{id}")),
    ])
}
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => fs::read(path).map(Some),
        Ok(_) => Err(io::ErrorKind::InvalidInput.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn sync(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    let _ = dir;
    Ok(())
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if wefton_foundation::redact::scrub_bytes(bytes) != bytes {
        return Err(io::ErrorKind::InvalidData.into());
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut opts = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.create_new(true).write(true).open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    sync(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}
fn replay(root: &Path) -> io::Result<()> {
    let path = root.join(LOG);
    if let Some(bytes) = read(&path)? {
        let (id, prior): (String, Snapshot) = serde_json::from_slice(&bytes)?;
        for (file, saved) in files(root, &id)?.iter().zip(prior) {
            if read(file)? == saved {
                continue;
            }
            if let Some(bytes) = saved {
                atomic_write(file, &bytes)?;
            } else {
                fs::remove_file(file)?;
                sync(file.parent().unwrap())?;
            }
        }
        fs::remove_file(path)?;
        sync(root)?;
    }
    Ok(())
}
fn lock(root: &Path) -> io::Result<Option<File>> {
    #[cfg(unix)]
    {
        let f = File::open(root)?;
        f.lock()?;
        replay(root)?;
        Ok(Some(f))
    }
    #[cfg(not(unix))]
    {
        replay(root)?;
        Ok(None)
    }
}
/// Serialize sign-in with installation and removal, without journaling login data.
pub fn login_guard(root:&Path)->io::Result<Option<File>> { lock(root) }

pub fn recover(root: &Path) -> io::Result<()> {
    if root.join(LOG).try_exists()? {
        let _guard = lock(root)?;
    }
    Ok(())
}
pub struct Publication {
    root: PathBuf,
    paths: [PathBuf; 5],
    _lock: Option<File>,
}
impl Publication {
    pub fn begin(root: &Path, id: &str) -> io::Result<Self> {
        let guard = lock(root)?;
        let paths = files(root, id)?;
        let prior = [
            read(&paths[0])?,
            read(&paths[1])?,
            read(&paths[2])?,
            read(&paths[3])?,
            read(&paths[4])?,
        ];
        if let Some(bytes) = &prior[2] {
            let text = std::str::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            for line in text.lines() {
                serde_json::from_str::<serde_json::Value>(line)?;
            }
        }
        let journal = serde_json::to_vec(&(id, prior))?;
        atomic_write(&root.join(LOG), &journal)?;
        Ok(Self {
            root: root.into(),
            paths,
            _lock: guard,
        })
    }
    pub fn finish(self, commit: bool) -> io::Result<()> {
        if !commit {
            return replay(&self.root);
        }
        sync(&self.root.join("runtimes/community"))?;
        sync(&self.root.join("runtimes"))?;
        fs::remove_file(self.root.join(LOG))?;
        sync(&self.root)
    }
    pub fn update(
        &self,
        id: &str,
        add: Option<(&str, &CommunityAdmissionRecord)>,
    ) -> Result<PathBuf, ManifestError> {
        let fail = || err("bad_type", "community-admissions.json");
        if files(&self.root, id).map_err(|_| fail())? != self.paths {
            return Err(fail());
        }
        let path = &self.paths[0];
        let mut rows: Vec<serde_json::Value> = match read(path).map_err(|_| fail())? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| fail())?,
            None => vec![],
        };
        let n = rows.len();
        // Explicit re-admission can replace the selected legacy record. No
        // unverified fields from it are carried into the new installation.
        rows.retain(|row| row["runtime_id"] != id);
        if n - rows.len() > 1
            || rows
                .iter()
                .any(|row| !row["runtime_id"].as_str().is_some_and(valid_community_id))
        {
            return Err(fail());
        }
        if let Some((_, record)) = add {
            if record.runtime_id != id {
                return Err(fail());
            }
            let bytes = render_community_admissions(std::slice::from_ref(record));
            parse_community_admissions(&bytes).map_err(|_| fail())?;
            rows.extend(
                serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).map_err(|_| fail())?,
            );
        } else if rows.len() == n {
            return Err(err("community_admission_missing", "community_remove"));
        }
        let next = serde_json::to_vec(&rows).map_err(|_| fail())?;
        let manifest = &self.paths[1];
        let parent = manifest.parent().ok_or_else(fail)?;
        fs::create_dir_all(parent).map_err(|_| fail())?;
        atomic_write(path, &next).map_err(|_| fail())?;
        if let Some((text, _)) = add {
            atomic_write(manifest, text.as_bytes()).map_err(|_| fail())?;
        } else if read(manifest).map_err(|_| fail())?.is_some() {
            fs::remove_file(manifest).map_err(|_| fail())?;
        }
        if self.paths[4].try_exists().map_err(|_| fail())? {
            fs::remove_file(&self.paths[4]).map_err(|_| fail())?;
        }
        Ok(manifest.to_owned())
    }
}
fn change(
    root: &Path,
    id: &str,
    add: Option<(&str, &CommunityAdmissionRecord)>,
) -> Result<PathBuf, ManifestError> {
    let fail = || err("bad_type", "community_publication");
    let tx = Publication::begin(root, id).map_err(|_| fail())?;
    let result = tx.update(id, add);
    tx.finish(result.is_ok()).map_err(|_| fail())?;
    result
}
pub fn community_add_to_data_dir(
    root: &Path,
    text: &str,
    r: &CommunityAdmissionRecord,
) -> Result<PathBuf, ManifestError> {
    change(root, &r.runtime_id, Some((text, r)))
}
pub fn community_remove_from_data_dir(root: &Path, id: &str) -> Result<(), ManifestError> {
    change(root, id, None).map(|_| ())
}

/// Community evidence covers both digests, the installation and the acceptance time.
/// Reviewed opens use the binary digest checked by the launch policy.
pub(crate) fn record_open(root: &Path, id: &str, binding: &str, ok: bool) -> io::Result<()> {
    let _guard = lock(root)?;
    if id.starts_with("unverified.") && current_binding(root, id).as_deref() != Some(binding) {
        return Ok(());
    }
    let result = if ok { "ok" } else { "unauthenticated" };
    let marker = serde_json::json!({"binding":binding,"result":result});
    atomic_write(
        &root.join(format!(".acp-health-{id}")),
        marker.to_string().as_bytes(),
    )
}
fn current_binding(root: &Path, id: &str) -> Option<String> {
    let bytes = read(&files(root, id).ok()?[0]).ok()??;
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&bytes).ok()?;
    let row = rows.into_iter().find(|r| r["runtime_id"] == id)?;
    let records = parse_community_admissions(&serde_json::to_vec(&[row]).ok()?).ok()?;
    Some(wefton_foundation::sha256_hex(&render_community_admissions(
        &records,
    )))
}
pub fn last_open(root: &Path, id: &str, binding: &str) -> Option<bool> {
    if !valid_community_id(id) && super::manifest_for(id).is_none() {
        return None;
    }
    let bytes = read(&root.join(format!(".acp-health-{id}"))).ok()??;
    let marker: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if marker["binding"] != binding {
        return None;
    }
    match marker["result"].as_str()? {
        "ok" => Some(true),
        "unauthenticated" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod secret_gate_tests {
    use super::*;
    #[test]
    fn atomic_write_refuses_secret_bearing_bytes() {
        let dir = std::env::temp_dir().join(format!("acp-pub-secret-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let secret = b"{\"token\": \"sk-AbCdEfGh12345678\"}";
        assert!(atomic_write(&dir.join("a.json"), secret).is_err());
        assert!(!dir.join("a.json").exists());
        let clean = b"{\"action\": \"added\"}";
        atomic_write(&dir.join("b.json"), clean).unwrap();
        assert_eq!(std::fs::read(dir.join("b.json")).unwrap(), clean);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
