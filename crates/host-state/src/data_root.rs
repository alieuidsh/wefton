//! First-run creation of the data root, and a diagnosis of the folders above it.
//!
//! The credential store refuses a data root when the root or any folder above it can be
//! deleted, renamed, re-owned or re-permissioned by an account other than the current user,
//! SYSTEM, Administrators or TrustedInstaller (the rule is in `folder_access`).
//! On Windows `create_data_root` creates the data root and every missing folder above it with
//! one private access list that passes that check; `refused_folder` names the folder that
//! fails it and why; `would_refuse` checks a folder before it exists against exactly what
//! `create_data_root` makes, so `setup` never recommends a folder it would refuse.

use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub use crate::folder_access::{CHOOSE_PRIVATE_FOLDER, FolderRefusal, RefusedFolder};

fn io_failure(error: &std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    }
}

/// Creates `path` when it is missing and returns whether this call created it.
///
/// On Windows the data root and every missing folder above it are created one level at a
/// time, each inside the handle of the folder above it and never through a link, owned by the
/// current user with a protected DACL that grants full access, inherited by everything inside,
/// only to that user, SYSTEM and Administrators (`folder_access::private_folder_entries`).
/// They therefore never take the access the folder they are created in would pass on, nor the
/// default access of the process token. An existing folder on the way that is a link or not a
/// folder is an error. Elsewhere missing parents keep their normal permissions and the data
/// root is created with mode 0700. An existing directory is left exactly as it is.
pub fn create_data_root(path: &Path) -> Result<bool, WeftonError> {
    let created = create_data_dir_only(path)?;
    crate::run_locks::ensure_lock_dir(path).map_err(|error| io_failure(&error))?;
    Ok(created)
}

/// Make the data root without the lock folder: for the setup path,
/// which must leave a refused folder exactly as it found it. The
/// first lock take makes the lock folder itself.
pub fn create_data_dir_only(path: &Path) -> Result<bool, WeftonError> {
    if path.is_dir() {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        private_chain::create(path)
    }
    #[cfg(not(windows))]
    {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| io_failure(&error))?;
        }
        match create_private_dir(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {
                Ok(false)
            }
            Err(error) => Err(io_failure(&error)),
        }
    }
}

/// Returns the first folder, from the volume root down to `path` itself, that the
/// credential store would refuse. `None` when every folder passes, when a folder cannot be
/// opened for the check, or on platforms other than Windows.
pub fn refused_ancestor(path: &Path) -> Option<PathBuf> {
    refused_folder(path).map(|refused| refused.folder)
}

/// [`refused_ancestor`] with the reason: the account and rights, or the owner, that make the
/// folder unsafe.
pub fn refused_folder(path: &Path) -> Option<RefusedFolder> {
    #[cfg(windows)]
    {
        let folders = folder_chain(path);
        let leaf = folders.len().checked_sub(1)?;
        for (index, folder) in folders.into_iter().enumerate() {
            let file = crate::fs_identity::open_no_follow(&folder).ok()?;
            if let Some(refusal) = crate::folder_access::check_open_folder(&file, index == leaf) {
                return Some(RefusedFolder { folder, refusal });
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Whether a data root at `path` would be refused once `create_data_root` has made it.
/// Existing folders are judged as they are. Every missing folder, the root included, is judged
/// with `folder_access::private_folder_entries` and the current user as owner, which is what
/// `create_data_root` gives it. A folder that exists but cannot be opened, is not a plain
/// folder or cannot be read counts as refused, so a folder recommended after this check is
/// never one the credential store refuses. `None` on platforms other than Windows.
pub fn would_refuse(path: &Path) -> Option<RefusedFolder> {
    #[cfg(windows)]
    {
        use crate::folder_access::{FolderRefusal, judge, private_folder_entries};
        let unreadable = |folder: &Path| {
            Some(RefusedFolder {
                folder: folder.to_path_buf(),
                refusal: FolderRefusal::Unreadable,
            })
        };
        if !path.is_absolute() {
            return unreadable(path);
        }
        let folders = folder_chain(path);
        let leaf = folders.len().checked_sub(1)?;
        for (index, folder) in folders.iter().enumerate() {
            match crate::fs_identity::open_no_follow(folder) {
                Ok(file) => {
                    let is_directory =
                        crate::fs_identity::identity_of(&file).is_ok_and(|(identity, _)| {
                            identity.kind == wefton_state_ports::filesystem::EntryKind::Directory
                        });
                    if !is_directory {
                        return unreadable(folder);
                    }
                    if let Some(refusal) =
                        crate::folder_access::check_open_folder(&file, index == leaf)
                    {
                        return Some(RefusedFolder {
                            folder: folder.clone(),
                            refusal,
                        });
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // This folder and every one below it are created by `create_data_root`
                    // with the private entries, owned by the current user.
                    let Ok(current) = crate::file_credential_store::current_sid() else {
                        return unreadable(folder);
                    };
                    let user = current.as_bytes();
                    let private = private_folder_entries(user);
                    for (below, missing) in folders.iter().enumerate().skip(index) {
                        if let Some(refusal) = judge(user, Some(&private), user, below == leaf) {
                            return Some(RefusedFolder {
                                folder: missing.clone(),
                                refusal,
                            });
                        }
                    }
                    return None;
                }
                Err(_) => return unreadable(folder),
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// The data folder `setup` may recommend after refusing `refused_data_dir`: the default
/// folder, only when it is a different folder and [`would_refuse`] passes it. `None` means no
/// folder can be recommended; say what to do instead ([`CHOOSE_PRIVATE_FOLDER`]).
pub fn recommended_data_dir(refused_data_dir: &Path) -> Option<PathBuf> {
    let candidate = crate::core_locations::default_data_dir();
    let same = |a: &Path, b: &Path| {
        if cfg!(windows) {
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        } else {
            a == b
        }
    };
    if !candidate.is_absolute()
        || same(&candidate, refused_data_dir)
        || would_refuse(&candidate).is_some()
    {
        return None;
    }
    Some(candidate)
}

/// The account name of the SID a refusal names, when Windows can name it on this PC.
pub fn refusal_account_name(refused: &RefusedFolder) -> Option<String> {
    #[cfg(windows)]
    {
        crate::folder_access::refusal_sid(&refused.refusal)
            .and_then(crate::folder_access::account_name)
    }
    #[cfg(not(windows))]
    {
        let _ = refused;
        None
    }
}

/// The error a refused data folder returns everywhere: the folder, the account and its rights
/// in English and Traditional Chinese, reason `data_dir_folder_unsafe`.
pub fn refusal_error(refused: &RefusedFolder) -> WeftonError {
    crate::folder_access::refusal_error(refused, refusal_account_name(refused).as_deref())
}

/// Adds to a refusal (reason `data_dir_folder_unsafe`) that the data folder was set by the
/// pointer file of [`crate::core_locations::pointer_file`]; other errors are returned as they
/// are.
pub fn with_pointer_source(error: WeftonError) -> WeftonError {
    crate::folder_access::with_pointer_note(error, &crate::core_locations::pointer_file())
}

#[cfg(windows)]
fn folder_chain(path: &Path) -> Vec<PathBuf> {
    let mut current = PathBuf::new();
    let mut folders = Vec::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if !matches!(component, std::path::Component::Prefix(_)) {
            folders.push(current.clone());
        }
    }
    folders
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(any(unix, windows)))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Creates exactly the folder `path`, whose parent must already exist, owned by the current
/// user with the same private access list `create_data_root` gives each folder it creates
/// (`folder_access::private_folder_entries`, protected). Any entry already at `path`, a link
/// included, is `AlreadyExists`; nothing is created through it.
#[cfg(windows)]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    private_chain::create_one(path)
}

/// Windows creation of the data root and its missing parents with the private access list.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) mod private_chain {
    use super::io_failure;
    use crate::folder_access::{AccessEntry, private_folder_entries};
    use std::ffi::c_void;
    use std::fs::File;
    use std::path::{Component, Path, PathBuf};
    use wefton_foundation::core_error::{ErrorCode, WeftonError};

    const FILE_OPEN: u32 = 1;
    const FILE_CREATE: u32 = 2;

    fn failure(code: ErrorCode, message: String) -> WeftonError {
        WeftonError {
            code,
            message,
            details: Default::default(),
        }
    }

    fn windows_failure(error: windows::core::Error) -> WeftonError {
        failure(ErrorCode::IoError, error.message())
    }

    /// `bytes` copied into 4-byte aligned storage, as SIDs and ACLs are handed to Windows.
    fn aligned(bytes: &[u8]) -> Vec<u32> {
        let mut storage = vec![0u32; bytes.len().div_ceil(4)];
        for (index, byte) in bytes.iter().enumerate() {
            storage[index / 4] |= u32::from(*byte) << (8 * (index % 4));
        }
        storage
    }

    /// A DACL holding exactly `entries`, in order, in 4-byte aligned storage. Only readable
    /// allow entries can be built.
    pub(crate) fn acl(entries: &[AccessEntry]) -> Result<Vec<u32>, WeftonError> {
        use windows::Win32::Security::{
            ACE_FLAGS, ACL, ACL_REVISION, AddAccessAllowedAceEx, InitializeAcl, PSID,
        };
        if entries
            .iter()
            .any(|entry| entry.kind != 0 || entry.malformed)
        {
            return Err(failure(
                ErrorCode::InvalidInput,
                "only allow entries can be built".into(),
            ));
        }
        let size = 8 + entries
            .iter()
            .map(|entry| 8 + entry.sid.len())
            .sum::<usize>();
        let mut storage = vec![0u32; size.div_ceil(4)];
        let length = u32::try_from(storage.len() * 4)
            .map_err(|_| failure(ErrorCode::InvalidInput, "access list too long".into()))?;
        let mut sids: Vec<Vec<u32>> = entries.iter().map(|entry| aligned(&entry.sid)).collect();
        let acl = storage.as_mut_ptr().cast::<ACL>();
        // SAFETY: `storage` is sized for the header and every entry and outlives these calls;
        // every SID is an aligned copy that Windows validates before adding it.
        unsafe {
            InitializeAcl(acl, length, ACL_REVISION).map_err(windows_failure)?;
            for (entry, sid) in entries.iter().zip(sids.iter_mut()) {
                AddAccessAllowedAceEx(
                    acl,
                    ACL_REVISION,
                    ACE_FLAGS(u32::from(entry.flags)),
                    entry.mask,
                    PSID(sid.as_mut_ptr().cast::<c_void>()),
                )
                .map_err(windows_failure)?;
            }
        }
        Ok(storage)
    }

    /// Calls `use_descriptor` with a security descriptor that makes `owner` the owner and
    /// `entries` the protected DACL of what is created with it.
    fn with_descriptor<T>(
        owner: &[u8],
        entries: &[AccessEntry],
        use_descriptor: impl FnOnce(*mut c_void) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        use windows::Win32::Security::{
            ACL, InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
            SECURITY_DESCRIPTOR, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
            SetSecurityDescriptorOwner,
        };
        let acl = acl(entries)?;
        let mut owner = aligned(owner);
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let raw =
            PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast::<c_void>());
        // SAFETY: the descriptor, the owner SID and the ACL all live until this function
        // returns, after the callback has used the descriptor.
        unsafe {
            InitializeSecurityDescriptor(raw, 1).map_err(windows_failure)?;
            SetSecurityDescriptorOwner(raw, Some(PSID(owner.as_mut_ptr().cast::<c_void>())), false)
                .map_err(windows_failure)?;
            SetSecurityDescriptorDacl(raw, true, Some(acl.as_ptr().cast::<ACL>()), false)
                .map_err(windows_failure)?;
            SetSecurityDescriptorControl(raw, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                .map_err(windows_failure)?;
        }
        use_descriptor(raw.0)
    }

    /// The folder is a folder, not a link, junction or file.
    fn plain_folder(file: &File) -> Result<(), WeftonError> {
        let (identity, _) = crate::fs_identity::identity_of(file)?;
        if identity.kind == wefton_state_ports::filesystem::EntryKind::Directory {
            Ok(())
        } else {
            Err(failure(
                ErrorCode::IoError,
                "a part of the data folder path is not a folder".into(),
            ))
        }
    }

    /// See [`super::create_data_root`].
    pub(super) fn create(path: &Path) -> Result<bool, WeftonError> {
        use crate::file_credential_store::{FILE_SHARE_ALL, nt_open_relative};
        use windows::Win32::Foundation::GENERIC_READ;
        let invalid = || {
            failure(
                ErrorCode::InvalidInput,
                format!(
                    "the data folder path is not a plain absolute path: {}",
                    path.display()
                ),
            )
        };
        let absolute = std::path::absolute(path).map_err(|error| io_failure(&error))?;
        let mut components = absolute.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(invalid());
        };
        if !matches!(components.next(), Some(Component::RootDir)) {
            return Err(invalid());
        }
        let mut names = Vec::new();
        for component in components {
            match component {
                Component::Normal(name) => names.push(name.to_str().ok_or_else(invalid)?),
                _ => return Err(invalid()),
            }
        }
        if names.is_empty() {
            return Err(invalid());
        }
        let mut volume = PathBuf::from(prefix.as_os_str());
        volume.push(std::path::MAIN_SEPARATOR_STR);
        let mut folder =
            crate::fs_identity::open_no_follow(&volume).map_err(|error| io_failure(&error))?;
        plain_folder(&folder)?;
        let user = crate::file_credential_store::current_sid()?;
        let entries = private_folder_entries(user.as_bytes());
        with_descriptor(user.as_bytes(), &entries, |descriptor| {
            let open = |dir: &File, name: &str, disposition: u32, descriptor| {
                nt_open_relative(
                    dir,
                    name,
                    GENERIC_READ.0,
                    FILE_SHARE_ALL,
                    disposition,
                    true,
                    descriptor,
                )
            };
            let mut created = false;
            for name in names {
                let (next, made) = match open(&folder, name, FILE_OPEN, None) {
                    Ok(file) => (file, false),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        match open(&folder, name, FILE_CREATE, Some(descriptor)) {
                            Ok(file) => (file, true),
                            // Made by someone else meanwhile: checked below like any folder
                            // that already exists.
                            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (
                                open(&folder, name, FILE_OPEN, None)
                                    .map_err(|error| io_failure(&error))?,
                                false,
                            ),
                            Err(error) => return Err(io_failure(&error)),
                        }
                    }
                    Err(error) => return Err(io_failure(&error)),
                };
                plain_folder(&next)?;
                created = made;
                folder = next;
            }
            Ok(created)
        })
    }

    /// See [`super::create_private_dir`].
    pub(super) fn create_one(path: &Path) -> std::io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Security::SECURITY_ATTRIBUTES;
        use windows::Win32::Storage::FileSystem::CreateDirectoryW;
        use windows::core::PCWSTR;
        let other = |error: WeftonError| std::io::Error::other(error.message);
        let user = crate::file_credential_store::current_sid().map_err(other)?;
        let entries = private_folder_entries(user.as_bytes());
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        with_descriptor(user.as_bytes(), &entries, |descriptor| {
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: false.into(),
            };
            // SAFETY: the path, the attributes and the descriptor they point to outlive the
            // call; CreateDirectoryW only reads them.
            let created = unsafe {
                CreateDirectoryW(
                    PCWSTR(wide.as_ptr()),
                    Some(&attributes as *const SECURITY_ATTRIBUTES),
                )
            };
            Ok(created.map_err(|error| {
                // A Win32 error arrives as HRESULT 0x8007xxxx; keep its code so callers can
                // tell `AlreadyExists` from other failures.
                let code = error.code().0 as u32;
                if code & 0xFFFF_0000 == 0x8007_0000 {
                    std::io::Error::from_raw_os_error((code & 0xFFFF) as i32)
                } else {
                    std::io::Error::other(error.message())
                }
            }))
        })
        .map_err(other)?
    }
}
