//! Only the drive/share root is opened by path. Lineage checks detect stale
//! names for the caller. They never supply paths to a subsequent mutation.
use super::*;
use crate::fs_identity::{identity_of, same_entry, with_check};
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Component, Prefix};
use std::sync::Arc;
use windows_sys::Win32::Storage::FileSystem::*;

mod links;
mod native;
mod staging;
pub(crate) use staging::StagingLineage;
mod tree;
pub(crate) use native::{remove, rename};
pub(crate) use tree::stage_tree_with;

#[derive(Clone)]
struct Pin {
    file: Arc<File>,
    identity: EntryIdentity,
}

fn identify(file: &File) -> Result<EntryIdentity, WeftonError> {
    let (id, links) = identity_of(file)?;
    if id.kind == EntryKind::File && links != 1 {
        return Err(unsafe_path());
    }
    Ok(id)
}

fn identify_at(file: &File, path: &Path) -> Result<EntryIdentity, WeftonError> {
    let (id, links) = crate::fs_identity::identity_of_at(file, path)?;
    if id.kind == EntryKind::File && links != 1 {
        return Err(PathRefusal::HardLink.at(path));
    }
    Ok(id)
}

// NTFS can tunnel a previous occupant's creation time onto a renamed file.
// Borrow the original handle through the comparison so its index cannot be
// recycled. Both observations still reject reparses and multiply linked files.
pub(crate) struct LiveEntry<'a> {
    held: &'a File,
    pub(crate) identity: EntryIdentity,
}

impl<'a> LiveEntry<'a> {
    pub(crate) fn capture(file: &'a File) -> Result<Self, WeftonError> {
        Ok(Self {
            held: file,
            identity: identify(file)?,
        })
    }

    pub(crate) fn compare(&self, file: &File) -> Result<(EntryIdentity, bool), WeftonError> {
        let current = identify(file)?;
        let same = self.matches(&current);
        Ok((current, same))
    }

    fn matches(&self, current: &EntryIdentity) -> bool {
        self.identity.device == current.device && self.identity.inode == current.inode
    }

    // Only during no-replace installation can we accept exactly two names.
    fn check_link(&self, file: &File) -> Result<(), WeftonError> {
        let (identity, links) = identity_of(file)?;
        if identity.kind != EntryKind::File || links != 2 || !self.matches(&identity) {
            return Err(unsafe_path());
        }
        Ok(())
    }
}

impl Pin {
    fn live(&self) -> LiveEntry<'_> {
        LiveEntry {
            held: &self.file,
            identity: self.identity.clone(),
        }
    }

    fn new(file: File) -> Result<Self, WeftonError> {
        Ok(Self {
            identity: identify(&file)?,
            file: Arc::new(file),
        })
    }
}

// A retained open file would deny renaming its parent on Windows. Keep
// the directory chain for the whole lease and open each regular leaf from
// its pinned directory with the access required by the operation.
#[derive(Clone)]
enum Leaf {
    Directory,
    Named(Option<EntryIdentity>),
}

#[derive(Clone)]
pub(crate) struct BoundaryLease {
    // One pin for the volume root followed by one per directory in the chain.
    pins: Vec<Pin>,
    leaf: Leaf,
    pub(crate) path: PathBuf,
}

fn volume(path: &Path) -> Result<File, WeftonError> {
    crate::fs_identity::open_no_follow(path).map_err(|e| io_error(&e))
}

/// A disk measurement holds its entry from inspection through enumeration.
/// Unlike a write lease it can count hard links and the reparse point itself.
pub struct DiskEntry(File);

impl DiskEntry {
    pub fn root(path: &Path, deadline: std::time::Instant) -> Result<Self, WeftonError> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(unsafe_path());
        };
        if !matches!(
            prefix.kind(),
            Prefix::Disk(_)
                | Prefix::UNC(_, _)
                | Prefix::VerbatimDisk(_)
                | Prefix::VerbatimUNC(_, _)
        ) || parts.next() != Some(Component::RootDir)
        {
            return Err(unsafe_path());
        }
        let mut root = PathBuf::from(prefix.as_os_str());
        root.push(r"\");
        let mut file = volume(&root)?;
        for (depth, component) in parts.enumerate() {
            let Component::Normal(name) = component else {
                return Err(unsafe_path());
            };
            if depth >= 256
                || std::time::Instant::now() >= deadline
                || identity_of(&file)?.0.kind != EntryKind::Directory
            {
                return Err(unsafe_path());
            }
            file =
                native::open(&file, name, FILE_READ_ATTRIBUTES, None).map_err(|e| io_error(&e))?;
        }
        Ok(Self(file))
    }

    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        self.0.metadata()
    }

    pub fn identity(&self) -> Result<EntryIdentity, WeftonError> {
        Ok(identity_of(&self.0)?.0)
    }

    pub fn child(&self, name: &OsStr) -> Result<Self, WeftonError> {
        native::open(&self.0, name, FILE_READ_ATTRIBUTES, None)
            .map(Self)
            .map_err(|e| io_error(&e))
    }

    /// Stop the native cursor on the first refusal. The visitor can check
    /// its remaining budget before opening each child on the same handle.
    pub fn visit_children(&self, visit: &mut dyn FnMut(&OsStr) -> bool) -> Result<(), WeftonError> {
        if self.identity()?.kind != EntryKind::Directory {
            return Err(unsafe_path());
        }
        native::visit(&self.0, |name, _| {
            if visit(&name) {
                Ok(())
            } else {
                Err(unsafe_path())
            }
        })
    }
}

impl BoundaryLease {
    fn root(path: &Path) -> Result<Self, WeftonError> {
        Self::walk_root(path, None)
    }

    fn walk_root(
        path: &Path,
        mut created: Option<&mut Vec<(PathBuf, Pin)>>,
    ) -> Result<Self, WeftonError> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(PathRefusal::Invalid.at(path));
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _))
            || parts.next() != Some(Component::RootDir)
        {
            return Err(PathRefusal::Invalid.at(path));
        }
        let mut path = PathBuf::from(prefix.as_os_str());
        path.push(r"\");
        let first = Pin::new(volume(&path)?)?;
        let mut lease = Self {
            pins: vec![first],
            path,
            leaf: Leaf::Directory,
        };
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(PathRefusal::Invalid.at(&lease.path.join(part.as_os_str())));
            };
            relative_parts(Path::new(name))?;
            if let Err(error) = lease.push(name, false, true) {
                let Some(created) = created
                    .as_mut()
                    .filter(|_| error.code == ErrorCode::NotFound)
                else {
                    return Err(error);
                };
                let pin = lease.create(name, true, |file| {
                    Pin::new(file.try_clone().map_err(|e| io_error(&e))?)
                })?;
                lease.path.push(name);
                created.push((lease.path.clone(), pin.clone()));
                lease.pins.push(pin);
                lease.check()?;
            }
        }
        lease.directory()?;
        lease.check()?;
        Ok(lease)
    }

    fn push(
        &mut self,
        name: &OsStr,
        allow_missing: bool,
        directory: bool,
    ) -> Result<(), WeftonError> {
        let path = self.path.join(name);
        match native::open(self.directory()?, name, FILE_READ_ATTRIBUTES, None) {
            Ok(file) => {
                let identity = identify_at(&file, &path)?;
                if directory {
                    if identity.kind != EntryKind::Directory {
                        return Err(PathRefusal::DirectoryRequired.at(&path));
                    }
                    self.pins.push(Pin {
                        file: Arc::new(file),
                        identity,
                    });
                } else {
                    self.leaf = Leaf::Named(Some(identity));
                }
            }
            Err(e) if allow_missing && e.kind() == io::ErrorKind::NotFound => {
                self.leaf = Leaf::Named(None)
            }
            Err(e) => return Err(io_error(&e)),
        }
        self.path = path;
        Ok(())
    }

    pub(crate) fn directory(&self) -> Result<&File, WeftonError> {
        let error = || PathRefusal::DirectoryRequired.at(&self.path);
        let pin = self.pins.last().ok_or_else(error)?;
        if !matches!(self.leaf, Leaf::Directory) || pin.identity.kind != EntryKind::Directory {
            return Err(error());
        }
        Ok(&pin.file)
    }

    pub(crate) fn parent(&self) -> Result<&File, WeftonError> {
        let mut pins = self.pins.iter().rev();
        if matches!(self.leaf, Leaf::Directory) {
            pins.next();
        }
        Ok(&pins.next().ok_or_else(unsafe_path)?.file)
    }

    pub(crate) fn name(&self) -> Result<&OsStr, WeftonError> {
        self.path.file_name().ok_or_else(unsafe_path)
    }

    pub(crate) fn reopen(&self, access: u32) -> Result<File, WeftonError> {
        let changed = || PathRefusal::Changed.at(&self.path);
        let expected = self.identity().ok_or_else(changed)?;
        let file = match self.leaf {
            Leaf::Directory => {
                let pin = self.pins.last().ok_or_else(changed)?;
                let file = native::reopen(self.directory()?, access)?;
                return if pin.live().matches(&identify_at(&file, &self.path)?) {
                    Ok(file)
                } else {
                    Err(changed())
                };
            }
            Leaf::Named(_) => self.sibling(self.name()?, access)?,
        };
        if !same_entry(&identify_at(&file, &self.path)?, &expected) {
            return Err(changed());
        }
        Ok(file)
    }

    pub(crate) fn sync_parent(&self) -> Result<(), WeftonError> {
        Self::sync_directory(self.parent()?)
    }

    fn sync_directory(dir: &File) -> Result<(), WeftonError> {
        native::reopen(dir, FILE_GENERIC_WRITE)?
            .sync_all()
            .map_err(|e| io_error(&e))
    }

    pub(crate) fn sibling(&self, name: &OsStr, access: u32) -> Result<File, WeftonError> {
        native::open(self.parent()?, name, access, None).map_err(|e| io_error(&e))
    }

    pub(crate) fn require_absent(dir: &File, name: &OsStr) -> Result<(), WeftonError> {
        match native::open(dir, name, FILE_READ_ATTRIBUTES, None) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(_) => Err(existing_error()),
            Err(e) => Err(io_error(&e)),
        }
    }

    fn validate(&self, parents_only: bool) -> Result<(), WeftonError> {
        let mut parts = self.path.components();
        let invalid = || PathRefusal::Invalid.at(&self.path);
        let prefix = parts.next().ok_or_else(invalid)?;
        let mut root = PathBuf::from(prefix.as_os_str());
        root.push(parts.next().ok_or_else(invalid)?.as_os_str());
        let first = self.pins.first().ok_or_else(invalid)?;
        let volume = volume(&root).map_err(|error| lineage_error(&root, error))?;
        if !first.live().matches(&identify_at(&volume, &root)?) {
            return Err(PathRefusal::Changed.at(&root));
        }
        let mut parent = first;
        let mut pins = self.pins.iter().skip(1);
        let mut parts = parts.peekable();
        while let Some(part) = parts.next() {
            if parents_only && parts.peek().is_none() {
                break;
            }
            let name = part.as_os_str();
            root.push(name);
            if parts.peek().is_none()
                && let Leaf::Named(id) = &self.leaf
            {
                return if id.is_some() {
                    self.reopen(FILE_READ_ATTRIBUTES).map(drop)
                } else {
                    Self::require_absent(&parent.file, name)
                };
            }
            let child = native::open(&parent.file, name, FILE_READ_ATTRIBUTES, None)
                .map_err(|e| lineage_error(&root, io_error(&e)))?;
            let next = pins.next().ok_or_else(|| PathRefusal::Changed.at(&root))?;
            if !next.live().matches(&identify_at(&child, &root)?) {
                return Err(PathRefusal::Changed.at(&root));
            }
            parent = next;
        }
        Ok(())
    }

    pub(crate) fn create<T>(
        &self,
        name: &OsStr,
        directory: bool,
        finish: impl FnOnce(&mut File) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        self.create_with_security(name, directory, std::ptr::null_mut(), finish)
    }

    pub(crate) fn create_with_security<T>(
        &self,
        name: &OsStr,
        directory: bool,
        descriptor: *mut core::ffi::c_void,
        finish: impl FnOnce(&mut File) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let parent = self.directory()?;
        Self::require_absent(parent, name)?;
        self.check()?;
        #[cfg(test)]
        super::swap_tests::run("create");
        let mut file = native::create_with_security(
            parent,
            name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
            directory,
            descriptor,
        )
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                existing_error()
            } else {
                io_error(&e)
            }
        })?;
        #[cfg(test)]
        super::swap_tests::run("created");
        let result = (|| {
            self.check()?;
            let value = finish(&mut file)?;
            self.check()?;
            Ok(value)
        })();
        if result.is_err() {
            native::rollback_owned(&file)?;
        }
        result
    }

    pub(crate) fn open_child(&self, name: &OsStr, access: u32) -> Result<File, WeftonError> {
        self.check()?;
        let file = native::open(self.directory()?, name, access, None).map_err(|e| io_error(&e))?;
        self.check()?;
        Ok(file)
    }

    pub(crate) fn created_child(&self, name: &OsStr, file: &File) -> Result<Self, WeftonError> {
        let mut lease = self.clone();
        lease.leaf = Leaf::Named(Some(identify(file)?));
        lease.path.push(name);
        lease.check()?;
        Ok(lease)
    }

    fn install_file_no_replace(
        &self,
        source: &LiveEntry<'_>,
        target: &Self,
    ) -> Result<File, WeftonError> {
        use crate::fs_boundary_owned::restore_failed;
        let parent = target.parent()?;
        let name = target.name()?;
        if let Err(error) = native::hard_link(source.held, parent, name) {
            if error.kind() == io::ErrorKind::AlreadyExists
                || native::open(parent, name, FILE_READ_ATTRIBUTES, None).is_ok()
            {
                return Err(existing_error());
            }
            return Err(crate::fs_boundary_tree::no_replace_unavailable());
        }
        let linked = target.sibling(name, DELETE).map_err(|_| restore_failed())?;
        source.check_link(&linked).map_err(|_| restore_failed())?;
        #[cfg(test)]
        super::swap_tests::run("linked");
        let unlink = || {
            self.check_parents()?;
            target.check_parents()?;
            source.check_link(&self.sibling(self.name()?, FILE_READ_ATTRIBUTES)?)?;
            source.check_link(&target.sibling(name, FILE_READ_ATTRIBUTES)?)?;
            remove(source.held)
        };
        if let Err(error) = unlink() {
            // Roll back only the verified new link, even after a parent swap.
            remove(&linked).map_err(|_| restore_failed())?;
            return Err(error);
        }
        Ok(linked)
    }

    pub(crate) fn rename_to(&self, target: &Self) -> Result<Self, WeftonError> {
        let source = self.reopen(DELETE)?;
        let live = LiveEntry::capture(&source)?;
        let original = self.parent()?;
        let original_name = self.name()?;
        let parent = target.parent()?;
        let name = target.name()?;
        let absent = target.identity().is_none();
        #[cfg(test)]
        super::swap_tests::run(if absent { "install" } else { "rename" });
        let linked;
        let live = if absent && live.identity.kind == EntryKind::File {
            linked = self.install_file_no_replace(&live, target)?;
            // Closing the disposition handle unlinks the original name. The
            // verified destination handle pins the same file across the close.
            let identity = live.identity;
            drop(source);
            LiveEntry {
                held: &linked,
                identity,
            }
        } else {
            rename(&source, parent, name, !absent).map_err(|e| {
                if absent && native::open(parent, name, FILE_READ_ATTRIBUTES, None).is_ok() {
                    existing_error()
                } else {
                    rename_error(&e, absent)
                }
            })?;
            live
        };
        // Retain the exact destination parent even if the public path was
        // exchanged. On stale lineage put the source back without clobbering
        // a new occupant of its old name.
        let verify = || {
            self.check_parents()?;
            target.check_parents()?;
            let current = target.sibling(name, FILE_READ_ATTRIBUTES)?;
            let (identity, same) = live.compare(&current)?;
            if !same {
                return Err(unsafe_path());
            }
            // Later reopens have no live source handle. Save the installed
            // identity, including its possibly tunneled creation time.
            let mut installed = target.clone();
            installed.leaf = Leaf::Named(Some(identity));
            Ok(installed)
        };
        verify().or_else(|error| {
            rename(live.held, original, original_name, false)
                .map_err(|_| crate::fs_boundary_owned::restore_failed())?;
            Err(error)
        })
    }

    pub(crate) fn visit(
        &self,
        mut visit: impl FnMut(std::ffi::OsString, ListedKind) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        native::visit(self.directory()?, |name, attributes| {
            let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                ListedKind::Symlink
            } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                ListedKind::Directory
            } else {
                ListedKind::File
            };
            visit(name, kind)
        })
    }

    pub(crate) fn clear_review_scratch(
        &self,
        deadline: std::time::Instant,
    ) -> Result<(), WeftonError> {
        let directory = self.directory()?;
        let volume = winapi_util::file::information(directory)
            .map_err(|error| io_error(&error))?
            .volume_serial_number();
        let mut budget = crate::review_scratch::ScratchBudget::new(deadline);
        budget.visit(0)?;
        clear_scratch_children(directory, volume, &mut budget, 0)
    }
}

fn clear_scratch_children(
    directory: &File,
    volume: u64,
    budget: &mut crate::review_scratch::ScratchBudget,
    depth: usize,
) -> Result<(), WeftonError> {
    use std::os::windows::fs::MetadataExt;
    native::visit(directory, |name, _| {
        budget.visit(depth)?;
        // Open the reparse point itself. Disposition unlinks that name without
        // opening its target, including junctions and directory symlinks.
        let child = native::open(directory, &name, DELETE, None).map_err(|e| io_error(&e))?;
        let info = winapi_util::file::information(&child).map_err(|e| io_error(&e))?;
        if info.volume_serial_number() != volume {
            return Err(unsafe_path());
        }
        let attributes = child
            .metadata()
            .map_err(|e| io_error(&e))?
            .file_attributes();
        if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            == FILE_ATTRIBUTE_DIRECTORY
        {
            clear_scratch_children(&child, volume, budget, depth + 1)?;
        }
        native::unlink_scratch_entry(&child)
    })
}

fn rename_error(error: &io::Error, absent: bool) -> WeftonError {
    use wefton_foundation::core_error::JsonNumber;
    let mapped = if absent && error.kind() == io::ErrorKind::AlreadyExists {
        existing_error()
    } else {
        io_error(error)
    };
    let mut mapped = with_check(mapped, "rename-os-error");
    if let Some(code) = error.raw_os_error() {
        mapped.details.insert(
            "os_error".into(),
            JsonValue::Number(JsonNumber::from_i64(code.into())),
        );
    }
    mapped
}

fn lineage_error(path: &Path, error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::Forbidden
        && (error.details.contains_key("check") || error.details.contains_key("path"))
    {
        error
    } else {
        with_check(PathRefusal::Changed.at(path), "identity")
    }
}

impl PinnedEntry for BoundaryLease {
    fn identity(&self) -> Option<EntryIdentity> {
        match &self.leaf {
            Leaf::Directory => self.pins.last().map(|p| p.identity.clone()),
            Leaf::Named(id) => id.clone(),
        }
    }
    fn check(&self) -> Result<(), WeftonError> {
        self.validate(false)
            .map_err(|error| lineage_error(&self.path, error))
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        self.validate(true)
            .map_err(|error| lineage_error(&self.path, error))
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) fn acquire_boundary(request: &AcquisitionRequest) -> Result<HostBoundary, WeftonError> {
    let root =
        strip_verbatim(std::path::absolute(&request.registered_source).map_err(|e| io_error(&e))?);
    let root_lease = BoundaryLease::root(&root)?;
    let root_identity = root_lease
        .identity()
        .ok_or_else(|| PathRefusal::Changed.at(&root))?;
    if !same_entry(&root_identity, &request.authorized_identity) {
        return Err(PathRefusal::Changed.at(&root));
    }
    Ok(HostBoundary {
        root_lease,
        root_identity,
        registry: crate::fs_boundary_owned::new_registry(),
    })
}

pub(super) fn boundary_available(root: &Path) -> bool {
    std::path::absolute(root).is_ok_and(|p| BoundaryLease::root(&strip_verbatim(p)).is_ok())
}

impl HostBoundary {
    pub(crate) fn make_lease(
        &self,
        relative: &Path,
        options: &LeaseOptions,
    ) -> Result<BoundaryLease, WeftonError> {
        let parts = relative_parts(relative)?;
        self.validate_for_launch()?;
        let mut lease = self.root_lease.clone();
        for (i, name) in parts.iter().enumerate() {
            lease.push(
                name,
                options.allow_missing && i + 1 == parts.len(),
                options.directory || i + 1 < parts.len(),
            )?;
        }
        if options.directory {
            lease.directory()?;
        }
        lease.check()?;
        Ok(lease)
    }
}

pub(crate) fn readonly(
    boundary: &HostBoundary,
    relative: &Path,
    readonly: bool,
) -> Result<(), WeftonError> {
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: false,
            directory: false,
        },
    )?;
    let file = lease.reopen(FILE_WRITE_ATTRIBUTES)?;
    let mut permissions = file.metadata().map_err(|e| io_error(&e))?.permissions();
    permissions.set_readonly(readonly);
    file.set_permissions(permissions)
        .map_err(|e| io_error(&e))?;
    if file
        .metadata()
        .map_err(|e| io_error(&e))?
        .permissions()
        .readonly()
        != readonly
    {
        return Err(PathRefusal::Mode.at(&lease.path));
    }
    lease.check()
}

#[cfg(test)]
pub(crate) fn sync_directory(path: &Path) -> Result<(), WeftonError> {
    BoundaryLease::sync_directory(BoundaryLease::root(path)?.directory()?)
}

pub(super) fn create_boundary(path: &Path) -> Result<CreatedFilesystemBoundary, WeftonError> {
    if path.as_os_str().is_empty()
        || path.components().any(|part| match part {
            Component::ParentDir => true,
            Component::Normal(name) => relative_parts(Path::new(name)).is_err(),
            _ => false,
        })
    {
        return Err(unsafe_path());
    }
    let absolute = strip_verbatim(std::path::absolute(path).map_err(|e| io_error(&e))?);
    let mut created = Vec::new();
    let root_lease = match BoundaryLease::walk_root(&absolute, Some(&mut created)) {
        Ok(lease) => lease,
        Err(error) => {
            // Keep the original creating handles until the entire chain commits.
            let mut failure = error;
            for (_, pin) in created.into_iter().rev() {
                if let Err(e) = native::rollback_owned(&pin.file) {
                    failure = e;
                }
            }
            return Err(failure);
        }
    };
    let boundary = HostBoundary {
        root_identity: root_lease.identity().ok_or_else(unsafe_path)?,
        root_lease,
        registry: crate::fs_boundary_owned::new_registry(),
    };
    Ok(CreatedFilesystemBoundary {
        boundary: Box::new(boundary),
        created: created
            .into_iter()
            .map(|(path, pin)| (path, pin.identity))
            .collect(),
    })
}

pub(super) fn cleanup_boundary(created: CreatedFilesystemBoundary) -> Result<(), WeftonError> {
    created.boundary.close()?;
    for (path, expected) in created.created.into_iter().rev() {
        let Ok(lease) = BoundaryLease::root(&path) else {
            continue;
        };
        if lease.identity().as_ref() == Some(&expected)
            && let Ok(file) = lease.reopen(DELETE)
        {
            // Disposition on a nonempty directory fails atomically.
            let _ = remove(&file);
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn windows_live_identity_survives_name_reuse_and_rejects_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let n = dir.path().join("N");
    let b = dir.path().join("B");
    std::fs::write(&n, b"A").unwrap();
    std::fs::remove_file(&n).unwrap();
    let held = File::create_new(&b).unwrap();
    let live = LiveEntry::capture(&held).unwrap();
    std::fs::rename(&b, &n).unwrap();
    assert!(live.compare(&File::open(&n).unwrap()).unwrap().1);
    std::fs::rename(&n, &b).unwrap();
    std::fs::write(&n, b"C").unwrap();
    assert!(!live.compare(&File::open(&n).unwrap()).unwrap().1);
}

#[cfg(test)]
#[test]
fn windows_rename_error_retains_raw_code() {
    use wefton_foundation::core_error::JsonNumber;
    let error = rename_error(&io::Error::from_raw_os_error(32), true);
    assert_eq!(
        error.details["check"],
        JsonValue::String("rename-os-error".into())
    );
    assert!(
        matches!(
            error.details["os_error"],
            JsonValue::Number(JsonNumber::Unsigned(32))
        ),
        "expected canonical Unsigned(32), got {:?}",
        error.details["os_error"]
    );
}
