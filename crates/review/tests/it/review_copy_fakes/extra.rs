use super::*;

pub(crate) fn attach(state: &Arc<FakeState>, task: &str, copy: &ReviewCopy) {
    let mut isolation_dirs = Vec::new();
    for directory in &copy.isolation.directories {
        let mut fields = BTreeMap::new();
        fields.insert(
            "path".to_string(),
            JsonValue::String(directory.path.to_string_lossy().into_owned()),
        );
        fields.insert(
            "identity".to_string(),
            JsonValue::String(format!(
                "{}:{}",
                directory.identity.device, directory.identity.inode
            )),
        );
        isolation_dirs.push(JsonValue::Object(fields));
    }
    let mut isolation = BTreeMap::new();
    isolation.insert("directories".to_string(), JsonValue::Array(isolation_dirs));
    isolation.insert(
        "source".to_string(),
        JsonValue::String(copy.isolation.source.to_string_lossy().into_owned()),
    );
    isolation.insert(
        "sourceIdentity".to_string(),
        JsonValue::String(format!(
            "{}:{}",
            copy.isolation.source_identity.device, copy.isolation.source_identity.inode
        )),
    );
    isolation.insert(
        "mount".to_string(),
        match &copy.isolation.mount {
            Some(mount) => JsonValue::Object(BTreeMap::from([
                (
                    "device".to_string(),
                    JsonValue::String(mount.device.clone()),
                ),
                ("path".to_string(), JsonValue::String(mount.path.clone())),
            ])),
            None => JsonValue::Null,
        },
    );
    let mut copy_fields = BTreeMap::new();
    copy_fields.insert(
        "dir".to_string(),
        JsonValue::String(copy.dir.to_string_lossy().into_owned()),
    );
    copy_fields.insert(
        "tmpDir".to_string(),
        JsonValue::String(copy.tmp_dir.to_string_lossy().into_owned()),
    );
    copy_fields.insert(
        "rootDir".to_string(),
        JsonValue::String(copy.root_dir.to_string_lossy().into_owned()),
    );
    copy_fields.insert(
        "reviewerAgentId".to_string(),
        JsonValue::String(copy.reviewer_agent_id.clone()),
    );
    copy_fields.insert(
        "reportRevision".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            copy.report_revision,
        )),
    );
    copy_fields.insert("isolation".to_string(), JsonValue::Object(isolation));
    copy_fields.insert(
        "createdAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    copy_fields.insert(
        "skippedSymlinks".to_string(),
        JsonValue::Array(
            copy.skipped_symlinks
                .iter()
                .cloned()
                .map(JsonValue::String)
                .collect(),
        ),
    );
    copy_fields.insert(
        "copiedBytes".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            copy.copied_bytes,
        )),
    );
    let mut fields = BTreeMap::new();
    fields.insert("reviewCopy".to_string(), JsonValue::Object(copy_fields));
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.to_string(),
                fields,
            },
        )
        .expect("test attach task");
}

thread_local! {
    pub(crate) static DIRECTORY_SWAP: std::cell::RefCell<Option<(PathBuf, PathBuf, PathBuf)>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn swap_before_directory_lease(
    root: &Path,
    relative: &Path,
    directory: bool,
) -> Result<(), WeftonError> {
    let swap = DIRECTORY_SWAP.with(|slot| {
        let mut slot = slot.borrow_mut();
        if directory
            && relative == Path::new("nested")
            && slot.as_ref().is_some_and(|(source, _, _)| {
                std::fs::canonicalize(source).ok() == std::fs::canonicalize(root).ok()
            })
        {
            slot.take()
        } else {
            None
        }
    });
    if let Some((source, saved, outside)) = swap {
        let nested = source.join("nested");
        fake_rename(&nested, &saved)
            .map_err(|_| fake_error(ErrorCode::IoError, "swap rename failed"))?;
        plant_link(&outside, &nested, true)
            .map_err(|_| fake_error(ErrorCode::IoError, "swap link failed"))?;
    }
    Ok(())
}

thread_local! {
    pub(crate) static LIST_COPY_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static LINK_PROBE: std::cell::RefCell<Option<(PathBuf, PathBuf, usize)>> = const { std::cell::RefCell::new(None) };
    pub(crate) static LIST_SWAP: std::cell::RefCell<Option<(PathBuf, PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
    pub(crate) static NEXT_LINK_ERROR: std::cell::RefCell<Option<(ErrorCode, String)>> = const { std::cell::RefCell::new(None) };
    pub(crate) static DEFAULT_LIST_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn use_default_listing(root: &Path) -> bool {
    DEFAULT_LIST_ROOT.with(|slot| slot.borrow().as_deref() == Some(root))
}

pub(super) fn list_entries(
    root: &Path,
    relative: &Path,
) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
    use wefton_state_ports::filesystem::{ListedEntry, ListedKind};
    let directory = root.join(relative);
    let mut out = Vec::new();
    for item in std::fs::read_dir(&directory)
        .map_err(|_| fake_error(ErrorCode::IoError, "fake list failed"))?
    {
        let item = item.map_err(|_| fake_error(ErrorCode::IoError, "fake list entry failed"))?;
        let metadata = item
            .metadata()
            .map_err(|_| fake_error(ErrorCode::IoError, "fake list kind failed"))?;
        let kind = if is_link(&metadata) {
            ListedKind::Symlink
        } else if metadata.is_dir() {
            ListedKind::Directory
        } else if metadata.is_file() {
            ListedKind::File
        } else {
            ListedKind::Other
        };
        out.push(ListedEntry {
            name: PathBuf::from(item.file_name()),
            kind,
        });
    }
    let swap = LIST_SWAP.with(|slot| {
        if slot
            .borrow()
            .as_ref()
            .is_some_and(|(child, _, _)| child.parent() == Some(directory.as_path()))
        {
            slot.borrow_mut().take()
        } else {
            None
        }
    });
    if let Some((child, saved, outside)) = swap {
        fake_rename(&child, &saved)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake swap failed"))?;
        plant_link(&outside, &child, true)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake link failed"))?;
    }
    Ok(out)
}

pub(super) struct DefaultListingBoundary(pub(super) FakeBoundary);
impl wefton_state_ports::filesystem::FilesystemBoundary for DefaultListingBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.0.identity()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.0.validate_for_launch()
    }
    fn lease(
        &self,
        path: &Path,
        options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        self.0.lease(path, options)
    }
    fn stat(
        &self,
        path: &Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        self.0.stat(path)
    }
    fn list(&self, path: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.0.list(path)
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, WeftonError> {
        self.0.read(path)
    }
    fn read_bounded(&self, path: &Path, limit: usize) -> Result<Vec<u8>, WeftonError> {
        self.0.read_bounded(path, limit)
    }
    fn create_file(
        &self,
        path: &Path,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.0.create_file(path, bytes, permissions)
    }
    fn create_directory(
        &self,
        path: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.0.create_directory(path)
    }
    fn create_private_directory(
        &self,
        path: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.0.create_private_directory(path)
    }
    fn read_link(&self, path: &Path) -> Result<Option<PathBuf>, WeftonError> {
        self.0.read_link(path)
    }
    fn create_symlink(
        &self,
        path: &Path,
        target: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        self.0.create_symlink(path, target, directory)
    }
    fn remove_link(&self, path: &Path) -> Result<(), WeftonError> {
        self.0.remove_link(path)
    }
    fn set_read_only(&self, path: &Path, readonly: bool) -> Result<(), WeftonError> {
        self.0.set_read_only(path, readonly)
    }
    fn remove_tree(&self, path: &Path) -> Result<(), WeftonError> {
        self.0.remove_tree(path)
    }
    fn acquire_owned(
        &self,
        path: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
        owner: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.0.acquire_owned(path, expected, owner)
    }
    fn new_child_destination(
        &self,
        path: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        self.0.new_child_destination(path)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Box::new(self.0).close()
    }
}

pub(super) fn take_symlink_error() -> Option<WeftonError> {
    NEXT_LINK_ERROR
        .with(|slot| slot.borrow_mut().take())
        .map(|(code, reason)| WeftonError {
            code,
            message: "fake link creation failed".to_string(),
            details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason))]),
        })
}

pub(super) fn note_link_read(root: &Path, relative: &Path) {
    LINK_PROBE.with(|slot| {
        if let Some((watched_root, watched_path, count)) = slot.borrow_mut().as_mut()
            && watched_root == root
            && watched_path == relative
        {
            *count += 1;
        }
    });
}

pub(super) fn note_copy_bytes(path: &std::path::Path, bytes: usize) {
    // The door's own skeleton (HEAD, config, alternates) is setup, not copy
    // content: it is never counted.
    if path
        .components()
        .any(|part| part.as_os_str() == "review-trust")
    {
        return;
    }
    LIST_COPY_BYTES.with(|count| count.set(count.get().saturating_add(bytes)));
}
