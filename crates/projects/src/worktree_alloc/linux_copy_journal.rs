use super::{WorktreeAlloc, ownership::unproven};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::core_path_key::{WORKTREES_DIR_NAME, worker_copy_journal};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, OwnedEntry,
};

pub(super) fn managed_leaf(filesystem: &dyn FilesystemPort, path: &Path) -> bool {
    // A fresh turn never retries a path. It publishes the checked copy
    // through the seat row and leaves interrupted copies to retention.
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(wefton_foundation::core_path_key::fresh_worktree_parts)
        .is_some()
    {
        return false;
    }
    let Ok(root) = filesystem.bound_data_root() else {
        return false;
    };
    let worktrees = root.join(WORKTREES_DIR_NAME);
    path.strip_prefix(worktrees).is_ok_and(|relative| {
        relative.components().count() == 2
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
    })
}

pub(super) fn has_journal(alloc: &WorktreeAlloc, path: &str) -> Result<bool, WeftonError> {
    let Some(fs) = alloc._paths.filesystem() else {
        return Ok(false);
    };
    let path = Path::new(path);
    if !managed_leaf(fs, path) {
        return Ok(false);
    }
    let journal = journal_path(path.file_name().ok_or_else(unproven)?);
    let parent = path.parent().ok_or_else(unproven)?;
    if !alloc
        ._paths
        .is_directory(parent.to_str().ok_or_else(unproven)?)
    {
        return Ok(false);
    }
    let identity = fs
        .checked_path(parent, false)?
        .identity()
        .ok_or_else(unproven)?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: parent.into(),
        authorized_identity: identity,
    })?;
    Ok(boundary.stat(&journal)?.is_some())
}

fn journal_path(leaf: &std::ffi::OsStr) -> PathBuf {
    PathBuf::from(worker_copy_journal(leaf))
}

pub(super) struct Journal {
    relative: PathBuf,
    identity: EntryIdentity,
}

impl Journal {
    pub(super) fn begin(parent: &dyn FilesystemBoundary, leaf: &Path) -> Result<Self, WeftonError> {
        let relative = journal_path(leaf.as_os_str());
        if let Some(identity) = parent.stat(&relative)? {
            let old = Self {
                relative: relative.clone(),
                identity,
            };
            let marker = old.relative.join("owner");
            if parent
                .read_bounded(&marker, 512)
                .is_ok_and(|bytes| bytes == receipt_for(&old.identity))
            {
                old.clear_interrupted(parent, leaf)?;
            } else if parent.stat(leaf)?.is_none()
                && parent
                    .list_entries_bounded(&old.relative, 2, 512)?
                    .iter()
                    .all(|entry| entry.name == Path::new("owner"))
            {
                // An interruption before the owner marker was flushed could
                // have made the journal and marker only. Neither holds work.
                old.clear(parent)?;
            } else {
                return Err(unproven());
            }
        }
        let owned = parent.create_private_directory(&relative)?;
        let identity = owned.identity();
        let mut marker =
            parent.create_file(&relative.join("owner"), &receipt_for(&identity), 0o600)?;
        marker.sync()?;
        parent.sync_directory(&relative)?;
        Ok(Self { relative, identity })
    }

    fn receipt(&self) -> PathBuf {
        self.relative.join("publication")
    }

    pub(super) fn workspace(&self) -> PathBuf {
        self.relative.join("work")
    }

    fn clear_interrupted(
        &self,
        parent: &dyn FilesystemBoundary,
        leaf: &Path,
    ) -> Result<(), WeftonError> {
        // A final name is ours only if the synced receipt names its exact
        // directory identity. The worktree can already belong to an agent;
        // the caller holds the project spawn lock and checks that first.
        if let Some(published) = parent.stat(leaf)?
            && (published.kind != EntryKind::Directory
                || parent.read_bounded(&self.receipt(), 512)? != receipt_for(&published)
                || parent.stat(&self.workspace())?.is_some()
                || !parent.remove_tree_expect(leaf, &published)?)
        {
            return Err(unproven());
        }
        self.clear(parent)
    }

    pub(super) fn publish(
        &self,
        parent: &dyn FilesystemBoundary,
        owned: &mut dyn OwnedEntry,
        leaf: &Path,
    ) -> Result<(), WeftonError> {
        let mut receipt =
            parent.create_file(&self.receipt(), &receipt_for(&owned.identity()), 0o600)?;
        receipt.sync()?;
        parent.sync_directory(&self.relative)?;
        let mut destination = parent.new_child_destination(leaf)?;
        owned.rename(destination.as_mut())?;
        parent.sync_directory(Path::new(""))
    }

    pub(super) fn clear(&self, parent: &dyn FilesystemBoundary) -> Result<(), WeftonError> {
        if parent.remove_tree_expect(&self.relative, &self.identity)? {
            Ok(())
        } else {
            Err(unproven())
        }
    }
}

fn receipt_for(identity: &EntryIdentity) -> Vec<u8> {
    format!(
        "{} {} {:?}\n",
        identity.device, identity.inode, identity.birth_time
    )
    .into_bytes()
}
