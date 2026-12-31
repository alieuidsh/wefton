use super::*;
use crate::fs_boundary_tree::{TreeRemoval, identity_mismatch, private_name};

pub(crate) fn stage_tree_with<F, D, R>(
    boundary: &HostBoundary,
    relative: &Path,
    expected: &EntryIdentity,
    mode: TreeRemoval,
    after_stage: F,
    before_descent: D,
    restore: R,
) -> Result<bool, WeftonError>
where
    F: FnOnce(&Path, &Path),
    D: FnOnce(&Path),
    R: FnOnce(&BoundaryLease, &Path, &EntryIdentity) -> Result<(), WeftonError>,
{
    if relative_parts(relative)?.is_empty() {
        return Err(unsafe_path());
    }
    let mut removal = Removal {
        path: relative.to_owned(),
        changed: false,
        mode,
    };
    let lease = boundary
        .make_lease(
            relative,
            &LeaseOptions {
                allow_missing: true,
                directory: false,
            },
        )
        .map_err(|e| removal.error(e))?;
    let Some(actual) = lease.identity() else {
        return Ok(false);
    };
    if actual.kind != EntryKind::Directory {
        return Err(unsafe_path());
    }
    let name = private_name()?;
    let path = lease.path.with_file_name(&name);
    #[cfg(test)]
    crate::fs_boundary::swap_tests::run("tree");
    let dir = lease
        .reopen(DELETE | FILE_LIST_DIRECTORY)
        .map_err(|e| removal.error(e))?;
    let live = LiveEntry::capture(&dir)?;
    rename(&dir, lease.parent()?, OsStr::new(&name), false)
        .map_err(|e| removal.error(io_error(&e)))?;
    after_stage(&lease.path, &path);
    let staged = lease
        .check_parents()
        .and_then(|()| lease.sibling(OsStr::new(&name), FILE_READ_ATTRIBUTES))
        .and_then(|file| live.compare(&file));
    let (identity, same) = match staged {
        Ok(id) => id,
        Err(error) => {
            rename(&dir, lease.parent()?, lease.name()?, false)
                .map_err(|_| crate::fs_boundary_owned::restore_failed())?;
            return Err(removal.error(error));
        }
    };
    if !same_entry(&identity, expected) || !same {
        restore(&lease, &path, &identity)?;
        return Err(identity_mismatch());
    }
    before_descent(&path);
    let result = (|| {
        lease.check_parents()?;
        let current = lease.sibling(OsStr::new(&name), FILE_READ_ATTRIBUTES)?;
        if !live.compare(&current)?.1 {
            return Err(identity_mismatch());
        }
        removal.walk(&dir)?;
        removal.delete(&dir)
    })();
    if let Err(error) = result {
        restore(&lease, &path, &identity)?;
        return Err(removal.error(error));
    }
    lease.check_parents()?;
    Ok(true)
}

// The original boundary-relative path is for diagnostics only. Leave it
// pointing at the failing entry on early return. All I/O stays handle-relative.
struct Removal {
    path: PathBuf,
    changed: bool,
    mode: TreeRemoval,
}

impl Removal {
    fn error(&self, mut error: WeftonError) -> WeftonError {
        let context = if self.changed {
            error.code = ErrorCode::IoError;
            "tree removal was incomplete"
        } else {
            "tree removal failed"
        };
        let path = self.path.to_string_lossy();
        error
            .details
            .insert("path".into(), JsonValue::String(path.to_string()));
        wefton_error(
            error.code,
            &format!("{context} at {path}: {}", error.message),
            &error.details,
            &wefton_foundation::redact::held_value_registry(),
        )
    }

    fn delete(&self, file: &File) -> Result<(), WeftonError> {
        // Only remove_tree_expect supplies an independent expected identity
        // and rejects every reparse point. Git objects in these copies are read-only.
        match self.mode {
            TreeRemoval::Ordinary => remove(file),
            TreeRemoval::ExpectIdentity => native::rollback_owned(file),
        }
    }

    fn walk(&mut self, dir: &File) -> Result<(), WeftonError> {
        let mut children = Vec::new();
        native::visit(dir, |name, attributes| {
            self.path.push(&name);
            // Legacy disposition requires clearing the attribute on the held handle.
            let access = if self.mode == TreeRemoval::ExpectIdentity
                && attributes & FILE_ATTRIBUTE_READONLY != 0
            {
                DELETE | FILE_WRITE_ATTRIBUTES
            } else {
                DELETE
            };
            let file = native::open(dir, &name, access, None).map_err(|e| io_error(&e))?;
            let metadata = file.metadata().map_err(|e| io_error(&e))?;
            if is_link(&metadata) {
                if self.mode == TreeRemoval::ExpectIdentity {
                    return Err(unsafe_path());
                }
                links::target(&file)?;
            } else {
                identify(&file)?;
            }
            if is_link(&metadata) != (attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0) {
                return Err(identity_mismatch());
            }
            self.path.pop();
            children.push((name, file, metadata.is_dir() && !is_link(&metadata)));
            Ok(())
        })?;
        for (name, child, directory) in children {
            self.path.push(name);
            if directory {
                self.walk(&child)?;
            }
            self.delete(&child)?;
            self.changed = true;
            self.path.pop();
        }
        Ok(())
    }
}
