use std::path::Path;
use wefton_contracts::runtime_list::admissions::{
    LocalAdmission, parse_admissions, render_admissions, upsert,
};
use wefton_contracts::runtime_list::policy::{
    UpdatePolicy, parse_update_policies, render_update_policies,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{FilesystemBoundary, FilesystemPort};

pub const CACHE_FILE: &str = "runtime-list.json";
pub const SEQUENCE_FILE: &str = "runtime-list.seq";
pub const ADMISSIONS_FILE: &str = "local-admissions.json";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const OWNER: &str = "n01-runtime-list";

fn open(fs: &dyn FilesystemPort) -> Result<Option<Box<dyn FilesystemBoundary>>, WeftonError> {
    let root = fs.bound_data_root()?;
    if fs.probe_path(&root.join("runtimes"))?.is_none() {
        return Ok(None);
    }
    super::n01_registry_file::open_data_registry(fs).map(Some)
}

fn open_data_root(fs: &dyn FilesystemPort) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    use wefton_state_ports::filesystem::AcquisitionRequest;
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    let identity = pin.identity().ok_or_else(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "data directory not found".into(),
        details: Default::default(),
    })?;
    pin.check()?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })?;
    pin.close()?;
    Ok(boundary)
}

fn read_at(boundary: &dyn FilesystemBoundary, name: &str) -> Result<Option<Vec<u8>>, WeftonError> {
    match boundary.stat(Path::new(name))? {
        Some(_) => Ok(Some(boundary.read_bounded(Path::new(name), MAX_BYTES)?)),
        None => Ok(None),
    }
}

fn write_at(
    boundary: &dyn FilesystemBoundary,
    name: &str,
    bytes: &[u8],
) -> Result<(), WeftonError> {
    if bytes.len() > MAX_BYTES {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: format!("{name} exceeds the size limit"),
            details: Default::default(),
        });
    }
    let target = Path::new(name);
    let mut destination = match boundary.stat(target)? {
        Some(identity) => boundary.acquire_owned(target, &identity, OWNER)?,
        None => boundary.new_child_destination(target)?,
    };
    let stage = format!("{name}.tmp");
    if boundary.stat(Path::new(&stage))?.is_some() {
        let identity = boundary
            .stat(Path::new(&stage))?
            .ok_or_else(|| WeftonError {
                code: ErrorCode::Conflict,
                message: "stage vanished".into(),
                details: Default::default(),
            })?;
        boundary
            .acquire_owned(Path::new(&stage), &identity, OWNER)?
            .remove()?;
    }
    let mut staged = boundary.create_file(Path::new(&stage), bytes, 0o600)?;
    if let Err(error) = staged.rename(&mut *destination) {
        let _ = staged.remove();
        return Err(error);
    }
    Ok(())
}

fn read(fs: &dyn FilesystemPort, name: &str) -> Result<Option<Vec<u8>>, WeftonError> {
    let Some(boundary) = open(fs)? else {
        return Ok(None);
    };
    match boundary.stat(Path::new(name))? {
        Some(_) => Ok(Some(boundary.read_bounded(Path::new(name), MAX_BYTES)?)),
        None => Ok(None),
    }
}

fn write(fs: &dyn FilesystemPort, name: &str, bytes: &[u8]) -> Result<(), WeftonError> {
    if bytes.len() > MAX_BYTES {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: format!("{name} exceeds the size limit"),
            details: Default::default(),
        });
    }
    super::n01_runtime_ready::ensure_runtimes_dir(fs)?;
    let boundary = super::n01_registry_file::open_data_registry(fs)?;
    let target = Path::new(name);
    let mut destination = match boundary.stat(target)? {
        Some(identity) => boundary.acquire_owned(target, &identity, OWNER)?,
        None => boundary.new_child_destination(target)?,
    };
    let stage = format!("{name}.tmp");
    if boundary.stat(Path::new(&stage))?.is_some() {
        let identity = boundary
            .stat(Path::new(&stage))?
            .ok_or_else(|| WeftonError {
                code: ErrorCode::Conflict,
                message: "stage vanished".into(),
                details: Default::default(),
            })?;
        boundary
            .acquire_owned(Path::new(&stage), &identity, OWNER)?
            .remove()?;
    }
    let mut staged = boundary.create_file(Path::new(&stage), bytes, 0o600)?;
    if let Err(error) = staged.rename(&mut *destination) {
        let _ = staged.remove();
        return Err(error);
    }
    Ok(())
}

pub fn read_cache(fs: &dyn FilesystemPort) -> Result<Option<Vec<u8>>, WeftonError> {
    read(fs, CACHE_FILE)
}

/// Read both files through one freshly checked runtimes directory. The
/// sequence can still be present when the envelope is missing.
pub fn read_cache_and_sequence(
    fs: &dyn FilesystemPort,
) -> Result<(Option<Vec<u8>>, Option<u64>), WeftonError> {
    let Some(boundary) = open(fs)? else {
        return Ok((None, None));
    };
    let envelope = read_at(boundary.as_ref(), CACHE_FILE)?;
    let sequence = parse_sequence(read_at(boundary.as_ref(), SEQUENCE_FILE)?)?;
    Ok((envelope, sequence))
}

pub fn write_cache(fs: &dyn FilesystemPort, envelope: &[u8]) -> Result<(), WeftonError> {
    write(fs, CACHE_FILE, envelope)
}

pub fn read_sequence(fs: &dyn FilesystemPort) -> Result<Option<u64>, WeftonError> {
    parse_sequence(read(fs, SEQUENCE_FILE)?)
}

fn parse_sequence(bytes: Option<Vec<u8>>) -> Result<Option<u64>, WeftonError> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!("{SEQUENCE_FILE}: not text"),
        details: Default::default(),
    })?;
    text.trim()
        .parse::<u64>()
        .map(Some)
        .map_err(|_| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("{SEQUENCE_FILE}: not a sequence number"),
            details: Default::default(),
        })
}

pub fn write_sequence(fs: &dyn FilesystemPort, sequence: u64) -> Result<(), WeftonError> {
    if let Some(kept) = read_sequence(fs)? {
        if kept > sequence {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: format!(
                    "{SEQUENCE_FILE}: refusing to roll back from {kept} to {sequence}"
                ),
                details: Default::default(),
            });
        }
        if kept == sequence {
            return Ok(());
        }
    }
    write(fs, SEQUENCE_FILE, sequence.to_string().as_bytes())
}

pub fn read_admissions(fs: &dyn FilesystemPort) -> Result<Vec<LocalAdmission>, WeftonError> {
    match read(fs, ADMISSIONS_FILE)? {
        None => Ok(Vec::new()),
        Some(bytes) => parse_admissions(&bytes).map_err(|error| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("{ADMISSIONS_FILE}: {}", error.detail),
            details: Default::default(),
        }),
    }
}

pub fn record_admission(
    fs: &dyn FilesystemPort,
    record: LocalAdmission,
) -> Result<(), WeftonError> {
    let mut records = read_admissions(fs)?;
    upsert(&mut records, record);
    write(fs, ADMISSIONS_FILE, &render_admissions(&records))
}

pub const COMMUNITY_ADMISSIONS_FILE: &str = "community-admissions.json";

/// Read `community-admissions.json` (separate from
/// local-admissions.json; only `runtime community add|remove` writes it).
pub fn read_community_admissions(
    fs: &dyn FilesystemPort,
) -> Result<Vec<wefton_contracts::runtime_list::community::CommunityAdmissionRecord>, WeftonError> {
    let boundary = open_data_root(fs)?;
    let Some(bytes) = read_at(boundary.as_ref(), COMMUNITY_ADMISSIONS_FILE)? else {
        return Ok(Vec::new());
    };
    wefton_contracts::runtime_list::community::parse_community_admissions(&bytes).map_err(|_| {
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("{COMMUNITY_ADMISSIONS_FILE}: invalid community admissions"),
            details: Default::default(),
        }
    })
}

pub fn write_community_admissions(
    fs: &dyn FilesystemPort,
    records: &[wefton_contracts::runtime_list::community::CommunityAdmissionRecord],
) -> Result<(), WeftonError> {
    let bytes = wefton_contracts::runtime_list::community::render_community_admissions(records);
    let boundary = open_data_root(fs)?;
    write_at(boundary.as_ref(), COMMUNITY_ADMISSIONS_FILE, &bytes)
}

/// Per-runtime setting for runtimes without checkable vendor evidence: ask
/// before each new version (the default) or accept new versions
/// automatically (an explicit opt-in that keeps the unverified label).
pub const UPDATE_POLICY_FILE: &str = "update-policies.json";

fn read_update_policies(
    fs: &dyn FilesystemPort,
) -> Result<std::collections::BTreeMap<String, UpdatePolicy>, WeftonError> {
    match read(fs, UPDATE_POLICY_FILE)? {
        None => Ok(Default::default()),
        Some(bytes) => parse_update_policies(&bytes).map_err(|error| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: format!("{UPDATE_POLICY_FILE}: {}", error.detail),
            details: Default::default(),
        }),
    }
}

pub fn read_update_policy(
    fs: &dyn FilesystemPort,
    runtime_id: &str,
) -> Result<UpdatePolicy, WeftonError> {
    Ok(read_update_policies(fs)?
        .get(runtime_id)
        .copied()
        .unwrap_or_default())
}

pub fn write_update_policy(
    fs: &dyn FilesystemPort,
    runtime_id: &str,
    setting: UpdatePolicy,
) -> Result<(), WeftonError> {
    let mut map = read_update_policies(fs)?;
    map.insert(runtime_id.to_owned(), setting);
    write(fs, UPDATE_POLICY_FILE, &render_update_policies(&map))
}

/// When the list was last looked at and which install candidates were
/// seen. A lost or damaged file only restarts the count.
pub const LOOK_FILE: &str = "runtime-look.json";

pub fn read_look(
    fs: &dyn FilesystemPort,
) -> Result<wefton_contracts::runtime_list::look::LookFile, WeftonError> {
    match read(fs, LOOK_FILE)? {
        None => Ok(Default::default()),
        Some(bytes) => {
            Ok(wefton_contracts::runtime_list::look::parse_look_file(&bytes).unwrap_or_default())
        }
    }
}

pub fn write_look(
    fs: &dyn FilesystemPort,
    file: &wefton_contracts::runtime_list::look::LookFile,
) -> Result<(), WeftonError> {
    let Some(rendered) = wefton_contracts::runtime_list::look::render_look_file(file) else {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: format!("{LOOK_FILE} exceeds the size limit"),
            details: Default::default(),
        });
    };
    write(fs, LOOK_FILE, rendered.as_bytes())
}
