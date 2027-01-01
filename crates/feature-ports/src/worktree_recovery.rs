use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemPort,
};
use wefton_state_ports::store::AdvisoryLock;
type AllocationLockResult = Result<Option<Box<dyn AdvisoryLock>>, WeftonError>;
fn refusal(path: &Path) -> WeftonError {
    let name = wefton_foundation::redact::scrub_secrets(
        &path.to_string_lossy(),
        &wefton_foundation::redact::held_value_registry(),
    );
    let command = wefton_foundation::next_command::PrintedCommand::new("mv", &["--"])
        .arg(&name)
        .arg(format!("{name}.kept"))
        .to_sh();
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "Incomplete Git worktree registration {name}; when no wefton runs, a person may move it away with `{command}` / Git 工作樹登記不完整 {name}；沒有 wefton 執行時，可用 `{command}` 移走"
        ),
        details: Default::default(),
    }
}
// Only Git's failure to read a registration's commondir justifies recovery.
pub fn failed_registration(error: &WeftonError) -> Option<&str> {
    fn name(message: &str) -> Option<&str> {
        for (prefix, suffix, separator) in [
            (".git/worktrees/", "/commondir", '/'),
            (".git\\worktrees\\", "\\commondir", '\\'),
        ] {
            if let Some((_, tail)) = message.split_once(prefix)
                && let Some((leaf, _)) = tail.split_once(suffix)
                && !leaf.is_empty()
                && !leaf.contains(separator)
            {
                return Some(leaf);
            }
        }
        None
    }
    name(&error.message).or_else(|| match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => name(reason),
        _ => None,
    })
}

pub fn retry_error(error: WeftonError, common: &Path) -> WeftonError {
    match failed_registration(&error) {
        Some(name) => refusal(&common.join("worktrees").join(name)),
        None => error,
    }
}

// Git's initializing lock does not identify its creator. The allocation lock
// and a stable observation protect a child that outlived its parent.
pub fn recover(
    fs: &dyn FilesystemPort,
    common: &Path,
    work_parent: &Path,
    lock: &dyn Fn(&str) -> AllocationLockResult,
    elapsed: &dyn Fn() -> Duration,
    sleep: &dyn Fn(u64),
) -> Result<(), WeftonError> {
    let pin = fs.checked_path(common, false)?;
    let dir = fs.acquire(&AcquisitionRequest {
        registered_source: common.into(),
        authorized_identity: pin.identity().ok_or_else(|| refusal(common))?,
    })?;
    let trees = Path::new("worktrees");
    if dir.stat(trees)?.is_none() {
        return Ok(());
    }
    let mut pending = Vec::new();
    let deadline = elapsed() + Duration::from_secs(5);
    for entry in dir.list_entries_bounded(trees, 10000, 1024 * 1024)? {
        let leaf = entry.name;
        let relative = trees.join(&leaf);
        let admin = common.join(&relative);
        // A candidate is untrusted until every ownership and liveness check
        // passes. Anything incomplete, foreign or changing is left for Git.
        let _ = (|| -> Result<(), WeftonError> {
            let commondir = relative.join("commondir");
            if dir.stat(&commondir)?.is_none() || !dir.read_bounded(&commondir, 4096)?.is_empty() {
                return Ok(());
            }
            let fail = || refusal(&admin);
            let name = leaf.to_str().ok_or_else(fail)?;
            if wefton_foundation::core_path_key::fresh_worktree_parts(name).is_none() {
                return Err(fail());
            }
            let bytes = dir
                .read_bounded(&relative.join("gitdir"), 8192)
                .map_err(|_| fail())?;
            let pointer = std::str::from_utf8(&bytes)
                .map_err(|_| fail())?
                .trim_end_matches(['\r', '\n']);
            let work = Path::new(pointer).parent().ok_or_else(fail)?;
            if !Path::new(pointer).is_absolute()
                || Path::new(pointer).file_name().is_none_or(|n| n != ".git")
                || work.parent() != Some(work_parent)
                || work.file_name() != Some(leaf.as_os_str())
            {
                return Err(fail());
            }
            let path = work.to_str().ok_or_else(fail)?;
            let _lock = match lock(path) {
                Ok(Some(lock)) => lock,
                Ok(None) => return Ok(()),
                Err(error) if wefton_state_ports::store::reservation::timed_out(&error) => {
                    // Wait only for the active allocator, sharing one budget across
                    // every registration. After it finishes, let Git decide again.
                    loop {
                        let remaining = deadline.saturating_sub(elapsed());
                        if remaining.is_zero() {
                            break;
                        }
                        sleep(remaining.as_millis().clamp(1, 25) as u64);
                        match lock(path) {
                            Ok(_) => break,
                            Err(error)
                                if wefton_state_ports::store::reservation::timed_out(&error) => {}
                            Err(_) => break,
                        }
                    }
                    return Ok(());
                }
                Err(_) => return Ok(()),
            };
            let original = (
                dir.stat(&relative)?.ok_or_else(fail)?,
                snapshot(dir.as_ref(), &relative).map_err(|_| fail())?,
            );
            let work_pin = fs.checked_path(work, false)?;
            let work_dir = fs.acquire(&AcquisitionRequest {
                registered_source: work.into(),
                authorized_identity: work_pin.identity().ok_or_else(fail)?,
            })?;
            let dotgit = work_dir.stat(Path::new(".git"))?;
            let link = if dotgit.is_some() {
                let pointer = work_dir
                    .read_bounded(Path::new(".git"), 8192)
                    .map_err(|_| fail())?;
                if pointer.strip_suffix(b"\n").unwrap_or(&pointer)
                    != format!("gitdir: {}", admin.display()).as_bytes()
                {
                    return Err(fail());
                }
                Some(pointer)
            } else {
                None
            };
            let identity = dir.stat(&relative)?.ok_or_else(fail)?;
            let modified = fs.entry_stat(&admin).map_err(|_| fail())?.modified;
            let snapshot = snapshot(dir.as_ref(), &relative).map_err(|_| fail())?;
            // Git before its ref backends (2.43) writes an all-zero HEAD just
            // before commondir. Any other HEAD is somebody's work.
            let (head, files): (Vec<_>, Vec<_>) = snapshot
                .iter()
                .partition(|file| file.0 == Path::new("HEAD"));
            if original.0 != identity
                || original.1 != snapshot
                || head.iter().any(|file| !unborn(&file.2))
                || files.len() != 3
                || files[0].0 != Path::new("commondir")
                || !files[0].2.is_empty()
                || files[1].0 != Path::new("gitdir")
                || files[1].2 != bytes
                || files[2].0 != Path::new("locked")
                || (files[2].2 != b"initializing" && files[2].2 != b"initializing\n")
            {
                return Err(fail());
            }
            pending.push((
                relative, admin, identity, modified, snapshot, _lock, work_pin, work_dir, dotgit,
                link,
            ));
            Ok(())
        })();
    }
    if !pending.is_empty() {
        sleep(10_000);
    }
    for (relative, admin, identity, modified, before, _lock, work_pin, work_dir, dotgit, link) in
        pending
    {
        let fail = || refusal(&admin);
        let unchanged = (|| -> Result<bool, WeftonError> {
            work_pin.check()?;
            Ok(work_dir.stat(Path::new(".git"))? == dotgit
                && (link.is_none() || work_dir.read_bounded(Path::new(".git"), 8192).ok() == link)
                && fs.entry_stat(&admin).map(|m| m.modified).ok() == Some(modified)
                && dir.stat(&relative)?.as_ref() == Some(&identity)
                && snapshot(dir.as_ref(), &relative)? == before)
        })();
        if !unchanged.unwrap_or(false) {
            continue;
        }
        let kept = Path::new("wefton-kept");
        if dir.stat(kept)?.is_none() {
            let _ = dir.create_directory(kept)?;
        }
        let Ok(mut owned) = dir.acquire_owned(&relative, &identity, "worktree-recovery") else {
            continue;
        };
        let mut destination =
            dir.new_rename_destination(&kept.join(relative.file_name().ok_or_else(fail)?))?;
        owned.rename(destination.as_mut())?;
    }
    pin.check()
}
fn unborn(head: &[u8]) -> bool {
    let id = head.strip_suffix(b"\n").unwrap_or(head);
    matches!(id.len(), 40 | 64) && id.iter().all(|digit| *digit == b'0')
}
type FileState = (PathBuf, EntryIdentity, Vec<u8>, std::time::SystemTime, u64);
fn snapshot(
    dir: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &Path,
) -> Result<Vec<FileState>, WeftonError> {
    let mut result = Vec::new();
    for entry in dir.list_entries_bounded(relative, 4, 4096)? {
        let path = relative.join(&entry.name);
        let identity = dir.stat(&path)?.ok_or_else(|| refusal(&path))?;
        if identity.kind != EntryKind::File {
            return Err(refusal(&path));
        }
        let file = dir.acquire_owned(&path, &identity, "worktree-recovery")?;
        let bytes = file.read_bounded(8192)?;
        let (modified, len) = file.file_metadata()?;
        result.push((entry.name, identity, bytes, modified, len));
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}
