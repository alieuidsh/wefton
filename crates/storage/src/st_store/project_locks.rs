use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn create_owner_only_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn create_owner_only_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

#[cfg(windows)]
const FILESYSTEM_REFUSAL: &str = "Refused: the data folder is on a network or mapped drive where locks are not reliable. Move it to a local drive and run the same command with --data-dir <local folder> (for example %LOCALAPPDATA%\\wefton). / 已拒絕：資料夾位於網路或對應磁碟機，鎖定不可靠。請將資料夾移到本機磁碟，並以 --data-dir <本機資料夾>（例如 %LOCALAPPDATA%\\wefton）重新執行同一命令。";
#[cfg(not(windows))]
const FILESYSTEM_REFUSAL: &str = "Refused: the data folder is on a network or mapped drive where locks are not reliable. Move it to the Linux side and run the same command with --data-dir <linux folder> (for example ~/.local/share/wefton). / 已拒絕：資料夾位於網路或對應磁碟機，鎖定不可靠。請將資料夾移到 Linux 端，並以 --data-dir <Linux 資料夾>（例如 ~/.local/share/wefton）重新執行同一命令。";

fn refusal(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: match reason {
            "lock_filesystem_unsupported" => FILESYSTEM_REFUSAL,
            "lock_dir_foreign_owner" => "Refused: the lock folder belongs to another account. Run the command as that account, or move the data folder to one you own and pass it with --data-dir. / 已拒絕：鎖定資料夾屬於其他帳戶。請以該帳戶執行命令，或將資料夾移到您擁有的位置並以 --data-dir 指定。",
            _ => "project locks directory refused",
        }
        .into(),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))].into(),
    }
}

fn is_plain_directory(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink() && metadata.is_dir()
}

pub(super) fn ensure_locks_dir(
    pin: Option<&crate::st_must_exist::DataDirPin>,
    project_dir: &Path,
) -> Result<(), WeftonError> {
    match pin {
        // The project folder may be made, but never the data root again:
        // the pin must already exist.
        Some(pin) => pin.create_below(project_dir)?,
        None => create_owner_only_dir_all(project_dir)
            .map_err(|_| refusal(ErrorCode::IoError, "project_dir"))?,
    }
    let locks = project_dir.join("locks");
    let unsafe_entry = || refusal(ErrorCode::Forbidden, "locks_not_a_plain_directory");
    match std::fs::symlink_metadata(&locks) {
        Ok(metadata) if is_plain_directory(&metadata) => return Ok(()),
        Ok(_) => return Err(unsafe_entry()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(refusal(ErrorCode::IoError, "locks_stat")),
    }
    match create_owner_only_dir(&locks) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(refusal(ErrorCode::IoError, "locks_create")),
    }
    match std::fs::symlink_metadata(&locks) {
        Ok(metadata) if is_plain_directory(&metadata) => Ok(()),
        Ok(_) => Err(unsafe_entry()),
        Err(_) => Err(refusal(ErrorCode::IoError, "locks_stat")),
    }
}

// Check at acquisition. Opening a project for read-only status must still work.
#[cfg(any(target_os = "linux", windows))]
fn require_local(kind: Option<u32>) -> Result<(), WeftonError> {
    #[cfg(test)]
    let kind = acquisition_tests::FILESYSTEM.take().or(kind);
    #[cfg(target_os = "linux")]
    let local = kind.is_some_and(|magic| {
        !matches!(
            magic,
            0x6969 | 0x517b | 0xff534d42 | 0xfe534d42 // NFS, SMB, CIFS, SMB2
        | 0x01021997 | 0x53464846 // 9P and DrvFS
        | 0x00c36400 | 0x5346414f | 0x6b414653 | 0x73757245 | 0x564c // Ceph, AFS, Coda, NCP
        | 0x65735546 // FUSE also backs remote mounts such as SSHFS
        )
    });
    #[cfg(windows)]
    let local = matches!(kind, Some(2 | 3 | 6)); // removable, fixed or RAM disk
    if !local {
        return Err(refusal(
            ErrorCode::Unsupported,
            "lock_filesystem_unsupported",
        ));
    }
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn check_volume(root: &Path) -> Result<(), WeftonError> {
    use std::path::{Component, Prefix};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::HSTRING;
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return require_local(None);
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        // Includes UNC and verbatim UNC. Do not try to open the share.
        return require_local(None);
    };
    let volume = HSTRING::from(format!("{}:\\", char::from(drive)));
    // SAFETY: volume owns the terminated drive root for the duration of the call.
    require_local(Some(unsafe { GetDriveTypeW(&volume) }))
}

#[cfg(any(target_os = "linux", windows))]
pub(super) fn check_directory(parent: &std::fs::File, path: &Path) -> Result<(), WeftonError> {
    #[cfg(target_os = "linux")]
    require_local(rustix::fs::fstatfs(parent).ok().map(|s| s.f_type as u32))?;
    if super::in_locks_dir(path) {
        let owned = owned_by_user(parent);
        #[cfg(test)]
        let owned = owned && !acquisition_tests::FOREIGN_OWNER.take();
        if !owned {
            return Err(refusal(ErrorCode::Forbidden, "lock_dir_foreign_owner"));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn owned_by_user(parent: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no arguments and cannot fail.
    let user = unsafe { libc::geteuid() };
    parent.metadata().is_ok_and(|m| m.uid() == user)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn owned_by_user(parent: &std::fs::File) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    #[repr(C)]
    #[derive(Default)]
    struct User {
        info: TOKEN_USER,
        sid: [u32; SECURITY_MAX_SID_SIZE as usize / 4],
    }

    // SAFETY: the token handle is owned once. The aligned user buffer and
    // the returned descriptor keep both SIDs alive through EqualSid. The
    // directory handle is borrowed from the validated path lineage.
    unsafe {
        let mut raw = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw).is_err() {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(raw.0);
        let mut user = User::default();
        let mut needed = 0;
        if GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenUser,
            Some(std::ptr::from_mut(&mut user).cast()),
            size_of::<User>() as u32,
            &mut needed,
        )
        .is_err()
        {
            return false;
        }
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        if GetSecurityInfo(
            HANDLE(parent.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let matches = !owner.0.is_null() && EqualSid(owner, user.info.User.Sid).is_ok();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        matches
    }
}

#[cfg(test)]
mod tests {
    use super::ensure_locks_dir;
    use wefton_foundation::core_error::ErrorCode;

    #[test]
    fn creates_a_missing_locks_directory_and_accepts_an_existing_one() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("projects").join("p");
        ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            &project,
        )
        .unwrap();
        assert!(project.join("locks").is_dir());
        ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            &project,
        )
        .unwrap();
    }

    #[test]
    fn a_file_in_place_of_locks_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("locks"), b"x").unwrap();
        let error = ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            &project,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_locks_directory_is_refused_and_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let project = root.path().join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::os::unix::fs::symlink(&outside, project.join("locks")).unwrap();
        let error = ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            &project,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_in_place_of_locks_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::os::unix::fs::symlink(root.path().join("missing"), project.join("locks")).unwrap();
        let error = ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            &project,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(!root.path().join("missing").exists());
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod acquisition_tests {
    use crate::st_store::{FileStoreOptions, open_file_store};
    use std::cell::Cell;
    use std::time::Duration;
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::project_lock::ProjectLock;

    thread_local! {
        pub(super) static FILESYSTEM: Cell<Option<u32>> = const { Cell::new(None) };
        pub(super) static FOREIGN_OWNER: Cell<bool> = const { Cell::new(false) };
    }

    fn check_refusal(reason: &str) {
        let root = tempfile::tempdir().unwrap();
        super::ensure_locks_dir(
            Some(&crate::st_must_exist::pin_data_dir(root.path()).unwrap()),
            root.path(),
        )
        .unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.path().canonicalize().unwrap(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let error =
            ProjectLock::acquire(&store, "project_0123456789abcdef0123456789abcdef").unwrap_err();
        assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
        assert!(error.message.starts_with("Refused: ") && error.message.contains(" / 已拒絕："));
        assert_eq!(error.message.lines().count(), 1);
        assert!(
            error.message.contains("--data-dir"),
            "{reason} names the repair: {}",
            error.message
        );
        if reason == "lock_filesystem_unsupported" {
            #[cfg(windows)]
            assert!(
                !error.message.contains("Linux"),
                "Windows repair names no Linux side: {}",
                error.message
            );
            #[cfg(not(windows))]
            assert!(
                error.message.contains("Linux side"),
                "repairs name their side: {}",
                error.message
            );
        }
        assert_eq!(
            std::fs::read_dir(root.path().join("locks"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn project_lock_rejects_remote_filesystems_before_creating_a_leaf() {
        #[cfg(target_os = "linux")]
        let types = [
            0x6969, 0xff534d42, 0xfe534d42, 0x517b, 0x01021997, 0x00c36400, 0x65735546,
        ];
        #[cfg(windows)]
        let types = [4, 0, 1];
        for value in types {
            FILESYSTEM.set(Some(value));
            check_refusal("lock_filesystem_unsupported");
        }
    }

    #[test]
    fn project_lock_rejects_a_foreign_directory_owner_before_creating_a_leaf() {
        FOREIGN_OWNER.set(true);
        check_refusal("lock_dir_foreign_owner");
    }
}
