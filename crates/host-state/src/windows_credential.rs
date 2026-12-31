use wefton_foundation::core_error::{ErrorCode, WeftonError};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
};

const GENERIC_READ_WRITE_DELETE: u32 = 0xC001_0000;

#[allow(unsafe_code)]
pub(crate) fn protect(value: &[u8]) -> Result<Vec<u8>, WeftonError> {
    let len = u32::try_from(value.len())
        .map_err(|_| crate::file_credential_store::error(ErrorCode::InvalidInput))?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: value.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads the input for the call and allocates the output, which is freed once.
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|_| crate::file_credential_store::error(ErrorCode::Unsupported))?;
        if output.pbData.is_null() {
            return Err(crate::file_credential_store::error(ErrorCode::Unsupported));
        }
        let protected = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(protected)
    }
}

pub(crate) fn save(
    root: &std::path::Path,
    value: &[u8],
) -> Result<wefton_state_ports::credentials::CredentialReference, WeftonError> {
    use base64::Engine;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    use wefton_state_ports::filesystem::{EntryKind, PinnedEntry};
    if !root.is_absolute() {
        return Err(crate::file_credential_store::error(ErrorCode::InvalidInput));
    }
    let pin = crate::fs_identity::checked_path(root, false).map_err(|error| match error.code {
        ErrorCode::NotFound => crate::file_credential_store::error(ErrorCode::InvalidInput),
        ErrorCode::IoError => crate::file_credential_store::error(ErrorCode::Unsupported),
        _ => error,
    })?;
    if !matches!(pin.identity(), Some(i) if i.kind == EntryKind::Directory) {
        return Err(crate::file_credential_store::error(ErrorCode::InvalidInput));
    }
    let protected = protect(value)?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random)
        .map_err(|_| crate::file_credential_store::error(ErrorCode::Unsupported))?;
    let hex: String = random.iter().map(|b| format!("{b:02X}")).collect();
    let name = format!("WEFTON_SAVED_API_{hex}");
    let reference = wefton_state_ports::credentials::credential_reference(&name)?;
    pin.check()?;
    let path = root.join(name);
    let temp = root.join(format!(".credential-{hex}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_READ_WRITE_DELETE)
        .open(&temp)
        .map_err(|_| crate::file_credential_store::error(ErrorCode::Unsupported))?;
    let result = (|| {
        let (identity, links) = crate::fs_identity::identity_of(&file)?;
        if identity.kind != EntryKind::File || links != 1 {
            return Err(crate::fs_identity::unsafe_path());
        }
        let file_pin = crate::fs_identity::checked_path(&temp, false)?;
        crate::fs_identity::check_file(&file_pin, &file)?;
        pin.check()?;
        file.write_all(
            base64::engine::general_purpose::STANDARD
                .encode(protected)
                .as_bytes(),
        )
        .and_then(|_| file.sync_all())
        .map_err(|_| crate::file_credential_store::error(ErrorCode::Unsupported))?;
        crate::fs_identity::check_file(&file_pin, &file)?;
        file_pin.check()?;
        pin.check()?;
        move_new(&temp, &path)?;
        pin.check()?;
        Ok(())
    })();
    if result.is_err() {
        remove_open_file(&file)?;
    }
    result?;
    Ok(reference)
}

#[allow(unsafe_code)]
fn remove_open_file(file: &std::fs::File) -> Result<(), WeftonError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    use windows::core::BOOL;
    let disposition = FILE_DISPOSITION_INFO {
        DeleteFile: BOOL(1).into(),
    };
    // SAFETY: The live file handle and disposition buffer remain valid for this call.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(|_| crate::file_credential_store::error(ErrorCode::IoError))
}

#[allow(unsafe_code)]
fn move_new(from: &std::path::Path, to: &std::path::Path) -> Result<(), WeftonError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::PCWSTR;
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both paths are NUL-terminated and remain live throughout the call.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|_| crate::file_credential_store::error(ErrorCode::Unsupported))
}

#[allow(unsafe_code)]
pub(crate) fn unprotect(value: &[u8]) -> Result<Vec<u8>, WeftonError> {
    use windows::Win32::Security::Cryptography::CryptUnprotectData;
    let len = u32::try_from(value.len())
        .map_err(|_| crate::file_credential_store::error(ErrorCode::IntegrityFailure))?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: value.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads the input for the call and allocates the output, which is wiped and freed once.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|_| crate::file_credential_store::error(ErrorCode::IntegrityFailure))?;
        if output.cbData == 0 {
            if !output.pbData.is_null() {
                let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
            }
            return Ok(Vec::new());
        }
        if output.pbData.is_null() {
            return Err(crate::file_credential_store::error(
                ErrorCode::IntegrityFailure,
            ));
        }
        let secret = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = secret.to_vec();
        secret.fill(0);
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

pub(crate) fn load(
    root: &std::path::Path,
    reference: &wefton_state_ports::credentials::CredentialReference,
) -> Result<Vec<u8>, WeftonError> {
    use base64::Engine;
    use std::io::Read;
    use wefton_state_ports::filesystem::PinnedEntry;
    if !root.is_absolute() {
        return Err(crate::file_credential_store::error(ErrorCode::InvalidInput));
    }
    let path = root.join(wefton_state_ports::credentials::credential_reference_text(
        reference,
    ));
    let pin = crate::fs_identity::checked_path(&path, false)?;
    let mut file = crate::fs_identity::open_no_follow(&path)
        .map_err(|_| crate::file_credential_store::error(ErrorCode::IoError))?;
    crate::fs_identity::check_file(&pin, &file)?;
    let mut data = Vec::new();
    file.by_ref()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut data)
        .map_err(|_| crate::file_credential_store::error(ErrorCode::IoError))?;
    if data.len() > 1024 * 1024 {
        return Err(crate::file_credential_store::error(
            ErrorCode::IntegrityFailure,
        ));
    }
    pin.check()?;
    let protected = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| crate::file_credential_store::error(ErrorCode::IntegrityFailure))?;
    unprotect(&protected)
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn removes_only_the_open_file() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        let renamed = dir.path().join("renamed");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(super::GENERIC_READ_WRITE_DELETE)
            .open(&original)
            .unwrap();
        std::fs::rename(&original, &renamed).unwrap();
        std::fs::write(&original, b"replacement").unwrap();
        super::remove_open_file(&file).unwrap();
        drop(file);
        assert_eq!(std::fs::read(&original).unwrap(), b"replacement");
        assert!(!renamed.exists());
    }

    #[test]
    fn failed_move_cleans_only_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        std::fs::write(&destination, b"existing").unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(super::GENERIC_READ_WRITE_DELETE)
            .open(&source)
            .unwrap();
        assert_eq!(
            super::move_new(&source, &destination).unwrap_err().code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
        super::remove_open_file(&file).unwrap();
        drop(file);
        assert!(!source.exists());
        assert_eq!(std::fs::read(destination).unwrap(), b"existing");
    }
}
