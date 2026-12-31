//! Even an open descendant can prevent an ancestor rename on Windows.
//! Between staging operations retain only process-local directory keys.
//! Each use gets a fresh, fully pinned boundary rooted at the staging leaf.
use super::*;
use crate::fs_boundary_owned::Registry;

pub(crate) struct StagingLineage {
    path: PathBuf,
    directories: Vec<EntryIdentity>,
    marker: Option<EntryIdentity>,
    registry: Registry,
}

fn key(pin: &Pin) -> EntryIdentity {
    pin.identity.clone()
}

impl StagingLineage {
    pub(crate) fn capture(
        leaf: &BoundaryLease,
        marker: Option<&BoundaryLease>,
    ) -> Result<Self, WeftonError> {
        leaf.check()?;
        let marker = marker
            .map(|lease| {
                lease.check()?;
                lease.identity().ok_or_else(unsafe_path)
            })
            .transpose()?;
        Ok(Self {
            path: leaf.path.clone(),
            directories: leaf.pins.iter().map(key).collect(),
            marker,
            // Owned entries and their rename destinations can be acquired
            // on separate uses of this same staging boundary.
            registry: crate::fs_boundary_owned::new_registry(),
        })
    }

    pub(crate) fn open(&self) -> Result<HostBoundary, WeftonError> {
        let root_lease = BoundaryLease::root(&self.path)?;
        if root_lease
            .pins
            .iter()
            .map(key)
            .ne(self.directories.iter().cloned())
        {
            return Err(unsafe_path());
        }
        if let Some(expected) = &self.marker {
            let marker = root_lease.sibling(OsStr::new(".project"), FILE_READ_ATTRIBUTES)?;
            if !same_entry(&identify(&marker)?, expected) {
                return Err(unsafe_path());
            }
        }
        Ok(HostBoundary {
            root_identity: root_lease.identity().ok_or_else(unsafe_path)?,
            root_lease,
            registry: self.registry.clone(),
        })
    }
}
