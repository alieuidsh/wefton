use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{EntryKind, EntryStat, PinnedEntry};

pub(crate) fn entry_stat(path: &std::path::Path) -> Result<EntryStat, WeftonError> {
    let pin = crate::fs_identity::checked_path(path, false)?;
    pin.check_parents()?;
    pin.check()?;
    let file = crate::fs_identity::open_no_follow(path)
        .map_err(|error| crate::fs_identity::io_error(&error))?;
    let (identity, link_count) = crate::fs_identity::identity_of(&file)?;
    if pin.identity().as_ref() != Some(&identity)
        || (identity.kind == EntryKind::File && link_count != 1)
    {
        return Err(crate::fs_identity::unsafe_path());
    }
    let modified = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .map_err(|error| crate::fs_identity::io_error(&error))?;
    pin.check()?;
    pin.check_parents()?;
    Ok(EntryStat {
        link_count,
        modified,
    })
}

pub(crate) fn entry_stat_with_len(path: &std::path::Path) -> Result<(EntryStat, u64), WeftonError> {
    let pin = crate::fs_identity::checked_path(path, false)?;
    pin.check_parents()?;
    pin.check()?;
    let file = crate::fs_identity::open_no_follow(path)
        .map_err(|error| crate::fs_identity::io_error(&error))?;
    let (identity, link_count) = crate::fs_identity::identity_of(&file)?;
    if pin.identity().as_ref() != Some(&identity) || link_count != 1 {
        return Err(crate::fs_identity::unsafe_path());
    }
    let metadata = file
        .metadata()
        .map_err(|error| crate::fs_identity::io_error(&error))?;
    if !metadata.is_file() {
        return Err(crate::fs_identity::unsafe_path());
    }
    let modified = metadata
        .modified()
        .map_err(|error| crate::fs_identity::io_error(&error))?;
    let length = metadata.len();
    pin.check()?;
    pin.check_parents()?;
    Ok((
        EntryStat {
            link_count,
            modified,
        },
        length,
    ))
}
