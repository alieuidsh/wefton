use super::*;

pub(super) const MASK_READ_WRITE: u32 = 0x80000000 | 0x40000000 | 0x00010000;
pub(super) const MASK_READ_ONLY: u32 = 0x80000000;
pub(super) const MASK_READ_EXECUTE_EA: u32 = 0x80000000 | 0x20000000;
pub(super) const INHERIT_DIR: u32 = 0x01 | 0x02;

impl AccessClass {
    pub(super) fn name(self) -> &'static str {
        match self {
            AccessClass::ReadWrite => "rw",
            AccessClass::ReadOnly => "ro",
            AccessClass::ReadExecuteEa => "rx-ea",
            AccessClass::MetadataTraverse => "metadata-traverse",
            AccessClass::ReadOnlyRootTraverse => "ro-root-traverse",
            AccessClass::ReadWriteRootTraverse => "rw-root-traverse",
        }
    }

    pub fn mask(self) -> u32 {
        match self {
            AccessClass::ReadWrite => MASK_READ_WRITE,
            AccessClass::ReadOnly => MASK_READ_ONLY,
            AccessClass::ReadExecuteEa => MASK_READ_EXECUTE_EA,
            AccessClass::MetadataTraverse => 0x0010_00a0,
            AccessClass::ReadOnlyRootTraverse => MASK_READ_ONLY | 0x20,
            AccessClass::ReadWriteRootTraverse => MASK_READ_WRITE | 0x20,
        }
    }

    pub(super) fn inherit_for(self, is_dir: bool) -> u32 {
        if is_dir && self != Self::MetadataTraverse {
            INHERIT_DIR
        } else {
            0
        }
    }
}

pub(super) fn validate_spec(spec: &SpaceSpec) -> Result<(), WeftonError> {
    if !profile_name_valid(&spec.profile_name) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "profile name is missing or too long",
        ));
    }
    validate_sid(&spec.sid)?;
    check_profile_binding(&spec.profile_name, &spec.sid)?;
    if spec.roots.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "space needs at least one root",
        ));
    }
    require_live_owner(&spec.owner)?;
    for id in [&spec.space_id, &spec.run_id, &spec.attempt_id] {
        if id.is_empty() {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "invalid_input",
                "space, run and attempt ids are required",
            ));
        }
    }
    if !spec.data_root.is_absolute() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "data root must be absolute",
        ));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let root_meta = std::fs::symlink_metadata(&spec.data_root).map_err(|_| {
            refusal(
                ErrorCode::Forbidden,
                "policy_denied",
                "data root cannot be granted",
            )
        })?;
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return Err(refusal(
                ErrorCode::Forbidden,
                "policy_denied",
                "data root cannot be granted",
            ));
        }
    }
    let mut seen: Vec<(u64, u128)> = Vec::new();
    for root in &spec.roots {
        if root.access == AccessClass::MetadataTraverse
            || (matches!(
                root.access,
                AccessClass::ReadOnlyRootTraverse | AccessClass::ReadWriteRootTraverse
            ) && (!cfg!(target_os = "windows") || !root.identity.is_dir))
            || !root.path.is_absolute()
            || root.path.to_str().is_none()
        {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "invalid_input",
                "grant root must be absolute",
            ));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let data_id = capture_identity(&spec.data_root)?;
            let ledger_id = capture_identity(&spec.data_root.join(LEDGER_DIR)).ok();
            prove_under_data_root(&root.path, &spec.data_root, &data_id, &ledger_id)
                .map_err(|error| naming_refused_path(error, &root.path))?;
        }
        #[cfg(target_os = "windows")]
        grant_relative(&spec.data_root, &root.path)
            .map_err(|error| naming_refused_path(error, &root.path))?;
        let key = (root.identity.volume_serial, root.identity.file_id);
        if seen.contains(&key) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "invalid_input",
                "duplicate grant root identity",
            ));
        }
        seen.push(key);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(super) fn metadata_in_scope(data: &Path, path: &Path) -> bool {
    (path == data && data.parent().is_some()) || grant_relative(data, path).is_ok()
}

#[cfg(target_os = "windows")]
pub(super) fn open_metadata_path(
    data: &Path,
    pinned: &CheckedHandle,
    path: &Path,
    access: u32,
) -> Result<win_impl::handles::PinnedPath, WeftonError> {
    use win_impl::handles::PinnedPath;
    if path == data && data.parent().is_some() {
        let opened = PinnedPath::absolute(path, access)?;
        if opened.leaf.identity() == pinned.identity() {
            return Ok(opened);
        }
        return Err(overlap_refused());
    }
    PinnedPath::relative(pinned, &grant_relative(data, path)?, access)
}

#[cfg(target_os = "windows")]
pub(super) fn metadata_ancestors(
    dir: &LedgerDir,
    roots: &[SpaceRoot],
) -> Result<Vec<SpaceRoot>, WeftonError> {
    let data = &dir.data_root;
    let pinned = &dir.store.data.leaf;
    let mut result: Vec<SpaceRoot> = Vec::new();
    for root in roots {
        let relative = grant_relative(data, &root.path)?;
        let mut parent = data.clone();
        for name in std::iter::once(None).chain(
            relative
                .parent()
                .into_iter()
                .flat_map(|p| p.iter().map(Some)),
        ) {
            if let Some(name) = name {
                parent.push(name);
            }
            let path = open_metadata_path(data, pinned, &parent, win_impl::handles::ATTR)?;
            let identity = path.leaf.identity();
            if !identity.is_dir {
                return Err(overlap_refused());
            }
            if roots.iter().all(|other| {
                other.identity != identity
                    && !(other.identity.is_dir && grant_relative(&other.path, &parent).is_ok())
            }) && result.iter().all(|other| other.identity != identity)
            {
                result.push(SpaceRoot {
                    path: parent.clone(),
                    identity,
                    access: AccessClass::MetadataTraverse,
                });
            }
        }
    }
    Ok(result)
}

pub(super) fn open_and_verify<'a>(
    root: &'a SpaceRoot,
    _data_root: &Path,
    #[cfg(target_os = "windows")] pinned: &CheckedHandle,
) -> Result<CheckedRoot<'a>, WeftonError> {
    #[cfg(target_os = "windows")]
    let win_impl::handles::PinnedPath {
        leaf: handle,
        parents,
    } = {
        use win_impl::handles::{self, PinnedPath};
        let path = if root.access == AccessClass::MetadataTraverse {
            open_metadata_path(_data_root, pinned, &root.path, handles::ACL_WRITE)?
        } else {
            let relative = grant_relative(_data_root, &root.path)?;
            PinnedPath::relative(pinned, &relative, handles::ACL_WRITE | 1)?
        };
        platform_check_spelling(&root.path, &handles::final_path(&path.leaf)?)?;
        path
    };
    #[cfg(not(target_os = "windows"))]
    let handle = platform_open_no_follow(&root.path)?;
    if handle.identity() != root.identity {
        return Err(refusal(
            ErrorCode::Forbidden,
            "identity_mismatch",
            "object identity changed; the new object is never touched",
        ));
    }
    #[cfg(not(target_os = "windows"))]
    platform_check_spelling(
        &root.path,
        &std::fs::canonicalize(&root.path).map_err(|e| io_error(&e))?,
    )?;
    Ok(CheckedRoot {
        root,
        handle,
        #[cfg(target_os = "windows")]
        parents,
    })
}

/// A grant refused for its scope names the refused path, so the refusal says
/// which object asked to be granted.
pub(super) fn naming_refused_path(mut error: WeftonError, path: &Path) -> WeftonError {
    if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "scope_denied")
    {
        error.details.insert(
            "refused_path".into(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        );
    }
    error
}
