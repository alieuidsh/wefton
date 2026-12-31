use super::super::{StagedArtifact, native_refusal};
use base64::Engine as _;
use sha2::{Digest, Sha512};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const MAX_EXTRACTED_BYTES: u64 = 1_073_741_824;
const MAX_ARCHIVE_ENTRIES: usize = 4_096;

// The stage is renamed into the data tree. Keep it private from creation,
// regardless of the caller's umask or the archive's group and other bits.
pub(super) fn private_dir(recursive: bool) -> std::fs::DirBuilder {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

pub(super) fn private_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn invalid() -> WeftonError {
    native_refusal(
        ErrorCode::IntegrityFailure,
        "integrity_failed",
        "native archive refused",
    )
}

fn sanitize_entry(text: &str) -> String {
    text.chars()
        .take(120)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveRefusal {
    UnsafePath,
    Link,
    TooLarge,
    TooMany,
    EntryMissing,
    Unsupported,
}

impl ArchiveRefusal {
    fn reason(self) -> &'static str {
        match self {
            ArchiveRefusal::UnsafePath => "native_archive_unsafe_path",
            ArchiveRefusal::Link => "native_archive_link",
            ArchiveRefusal::TooLarge => "native_archive_too_large",
            ArchiveRefusal::TooMany => "native_archive_too_many",
            ArchiveRefusal::EntryMissing => "native_archive_entry_missing",
            ArchiveRefusal::Unsupported => "native_archive_unsupported",
        }
    }
    fn code(self) -> ErrorCode {
        match self {
            ArchiveRefusal::UnsafePath | ArchiveRefusal::Link => ErrorCode::InvalidInput,
            ArchiveRefusal::TooLarge | ArchiveRefusal::TooMany => ErrorCode::LimitExceeded,
            ArchiveRefusal::EntryMissing => ErrorCode::NotFound,
            ArchiveRefusal::Unsupported => ErrorCode::Unsupported,
        }
    }
}

pub(super) fn archive_refusal_text(reason: &str, locale: &str) -> String {
    match (reason, locale) {
        ("native_archive_unsafe_path", "zh-TW") => "壓縮檔包含會跳出暫存目錄的路徑。",
        ("native_archive_link", "zh-TW") => "壓縮檔包含連結項目，不會解壓縮連結。",
        ("native_archive_too_large", "zh-TW") => "壓縮檔中有項目超過解壓縮大小上限。",
        ("native_archive_too_many", "zh-TW") => "壓縮檔中的項目數量超過解壓縮上限。",
        ("native_archive_entry_missing", "zh-TW") => "壓縮檔中缺少預期的項目。",
        ("native_archive_unsupported", "zh-TW") => "壓縮檔項目不是支援的一般檔案。",
        ("native_archive_unsafe_path", _) => {
            "The archive holds an entry whose path escapes the staging folder."
        }
        ("native_archive_link", _) => "The archive holds a link entry; links are not extracted.",
        ("native_archive_too_large", _) => "An archive entry exceeds the extraction size limit.",
        ("native_archive_too_many", _) => {
            "The archive holds more entries than the extraction limit allows."
        }
        ("native_archive_entry_missing", _) => "The expected entry is missing from the archive.",
        (_, "zh-TW") => "壓縮檔項目不是支援的一般檔案。",
        (_, _) => "The archive entry is not a supported regular file.",
    }
    .to_string()
}

fn refuse(kind: ArchiveRefusal) -> WeftonError {
    native_refusal(
        kind.code(),
        kind.reason(),
        &archive_refusal_text(kind.reason(), "en"),
    )
}

fn refuse_at(kind: ArchiveRefusal, detail: String) -> WeftonError {
    let mut error = refuse(kind);
    error
        .details
        .insert("archive_detail".into(), JsonValue::String(detail));
    error
}

pub(super) fn verify_file(
    path: &Path,
    sri: &str,
    limit: u64,
    count: Option<u64>,
) -> Result<Vec<u8>, WeftonError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() > limit || count.is_some_and(|n| n != metadata.len()) {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| invalid())?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 != metadata.len()
        || bytes.len() as u64 > limit
        || !matches_sri(&bytes, sri)
    {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn matches_sri(bytes: &[u8], sri: &str) -> bool {
    let actual = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes));
    sri.strip_prefix("sha512-") == Some(actual.as_str())
}

pub(super) fn extract(
    stage: &Path,
    bytes: &[u8],
    binary: &str,
) -> Result<StagedArtifact, WeftonError> {
    extract_with_limit(stage, bytes, binary, MAX_EXTRACTED_BYTES)
}

pub(super) fn extract_archive(
    stage: &Path,
    bytes: &[u8],
    binary: &str,
) -> Result<StagedArtifact, WeftonError> {
    // Plain archives carry no `package/` wrapper, so their entries land
    // directly under the stage: the installed path is exactly the reviewed
    // row's entry (no vendor-named extraction directory in between).
    unpack(stage, bytes, binary, None, MAX_EXTRACTED_BYTES)
}

#[cfg(test)]
#[path = "../../../tests/unit/zip_fixture.rs"]
mod zip_fixture;
#[cfg(test)]
pub(super) use zip_fixture::{TestZipEntry, test_zip_bytes};

mod outputs {
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    // An extraction may share existing directories with downloads and other
    // writers. Remove only files opened with create_new and empty parents made
    // here, in reverse creation order.
    #[derive(Default)]
    pub(super) struct Outputs {
        pub(super) files: Vec<PathBuf>,
        directories: Vec<PathBuf>,
    }
    impl Outputs {
        pub(super) fn directory(&mut self, root: &Path, path: &Path) -> io::Result<()> {
            let mut dir = root.to_owned();
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            for part in relative.components() {
                dir.push(part);
                match fs::symlink_metadata(&dir) {
                    Ok(meta) if meta.is_dir() => continue,
                    Ok(_) => return Err(io::ErrorKind::NotADirectory.into()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                super::private_dir(false).create(&dir)?;
                self.directories.push(dir.clone());
            }
            Ok(())
        }
        pub(super) fn commit(mut self) {
            self.files.clear();
            self.directories.clear();
        }
    }
    impl Drop for Outputs {
        fn drop(&mut self) {
            for file in self.files.iter().rev() {
                let _ = fs::remove_file(file);
            }
            for dir in self.directories.iter().rev() {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}

pub(super) fn extract_zip(
    stage: &Path,
    bytes: &[u8],
    binary: &str,
) -> Result<StagedArtifact, WeftonError> {
    extract_zip_with_limit(stage, bytes, binary, MAX_EXTRACTED_BYTES)
}

pub(super) fn extract_zip_with_limit(
    stage: &Path,
    bytes: &[u8],
    binary: &str,
    limit: u64,
) -> Result<StagedArtifact, WeftonError> {
    let root = stage.join("zip-extracted");
    private_dir(false)
        .create(&root)
        .map_err(|_| refuse(ArchiveRefusal::Unsupported))?;
    let result = unpack_zip(&root, bytes, binary, limit);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&root);
    }
    result
}

/// A file that could not be written: a full disk is said as one, with the room
/// that is needed; anything else is `other`.
fn unwritten(error: &std::io::Error, folder: &Path, needs: u64, other: WeftonError) -> WeftonError {
    wefton_foundation::disk_full::no_space(error, folder, needs)
        .map_or(other, |words| refuse_at(ArchiveRefusal::Unsupported, words))
}

pub(super) fn place_binary(
    stage: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<StagedArtifact, WeftonError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        return Err(refuse_at(
            ArchiveRefusal::UnsafePath,
            format!("binary name '{}' refused", sanitize_entry(name)),
        ));
    }
    let destination = stage.join(name);
    let failed = |error: std::io::Error, what: &str| {
        let other = refuse_at(ArchiveRefusal::Unsupported, what.to_owned());
        unwritten(&error, stage, bytes.len() as u64, other)
    };
    let mut file = private_file()
        .create_new(true)
        .open(&destination)
        .map_err(|error| failed(error, "cannot create staged binary"))?;
    file.write_all(bytes).map_err(|error| {
        let _ = std::fs::remove_file(&destination);
        failed(error, "cannot write staged binary")
    })?;
    file.flush().map_err(|error| {
        let _ = std::fs::remove_file(&destination);
        failed(error, "cannot flush staged binary")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|_| {
                let _ = std::fs::remove_file(&destination);
                refuse_at(
                    ArchiveRefusal::Unsupported,
                    "cannot set staged binary mode".to_owned(),
                )
            })?;
    }
    Ok(StagedArtifact {
        launcher: destination.clone(),
        executable: destination,
        dependencies: Vec::new(),
    })
}

pub(super) fn extract_with_limit(
    stage: &Path,
    bytes: &[u8],
    binary: &str,
    limit: u64,
) -> Result<StagedArtifact, WeftonError> {
    // npm tarballs wrap entries under `package/` (stripped in `unpack`);
    // the rest lands under one neutral name, never a vendor-named one.
    let root = stage.join("extracted");
    private_dir(false)
        .create(&root)
        .map_err(|_| refuse(ArchiveRefusal::Unsupported))?;
    let result = unpack(&root, bytes, binary, Some("package/"), limit);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&root);
    }
    result
}

fn checked_relative(text: &str) -> Result<Option<PathBuf>, WeftonError> {
    if text.contains('\\') || text.contains(':') || text.starts_with('/') {
        return Err(refuse(ArchiveRefusal::UnsafePath));
    }
    let mut rel = PathBuf::new();
    for part in text.split('/') {
        if part == ".." || part == "." {
            return Err(refuse(ArchiveRefusal::UnsafePath));
        }
        if !part.is_empty() {
            rel.push(part);
        }
    }
    if rel.as_os_str().is_empty() {
        return Ok(None);
    }
    Ok(Some(rel))
}

fn write_entry(
    root: &Path,
    needs: u64,
    destination: &Path,
    mut data: impl Read,
    limit: u64,
    written: &mut u64,
    mode: Option<u32>,
) -> Result<(), WeftonError> {
    let failed =
        |error: std::io::Error| unwritten(&error, root, needs, refuse(ArchiveRefusal::Unsupported));
    if let Some(parent) = destination.parent() {
        private_dir(true).create(parent).map_err(failed)?;
    }
    let mut file = private_file()
        .create_new(true)
        .open(destination)
        .map_err(failed)?;
    let remaining = limit - *written;
    let count = std::io::copy(&mut (&mut data).take(remaining), &mut file).map_err(failed)?;
    *written += count;
    if count == remaining
        && data
            .read(&mut [0_u8; 1])
            .map_err(|_| refuse(ArchiveRefusal::Unsupported))?
            != 0
    {
        return Err(refuse(ArchiveRefusal::TooLarge));
    }
    file.flush().map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bits = mode.unwrap_or(0o700) & 0o700;
        file.set_permissions(std::fs::Permissions::from_mode(bits))
            .map_err(|_| refuse(ArchiveRefusal::Unsupported))?;
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
    Ok(())
}

/// How many bytes an archive unpacks to, by its own headers.
fn unpacked_size(bytes: &[u8]) -> u64 {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    archive.entries().map_or(0, |entries| {
        entries
            .take(MAX_ARCHIVE_ENTRIES)
            .filter_map(Result::ok)
            .map(|entry| entry.size())
            .sum()
    })
}

fn unpack(
    root: &Path,
    bytes: &[u8],
    binary: &str,
    prefix: Option<&str>,
    limit: u64,
) -> Result<StagedArtifact, WeftonError> {
    let mut outputs = outputs::Outputs::default();
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let binary = PathBuf::from(binary);
    let mut written = 0_u64;
    let mut count = 0_usize;
    let mut found = false;
    let mut dependencies = Vec::new();
    let entries = archive.entries().map_err(|_| {
        refuse_at(
            ArchiveRefusal::Unsupported,
            "cannot list archive entries".to_owned(),
        )
    })?;
    for (index, entry) in entries.raw(true).enumerate() {
        let mut entry = entry.map_err(|_| {
            refuse_at(
                ArchiveRefusal::Unsupported,
                format!("cannot read entry {index}"),
            )
        })?;
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            return Err(refuse_at(
                ArchiveRefusal::TooMany,
                format!("entry {index}: too many entries"),
            ));
        }
        // POSIX ustar and GNU tar headers both unpack; anything else (v7,
        // damaged magic) is refused. Vendor releases ship either one.
        if entry.header().as_ustar().is_none() && entry.header().as_gnu().is_none() {
            return Err(refuse_at(
                ArchiveRefusal::Unsupported,
                format!("entry {index}: not a ustar or gnu tar header"),
            ));
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let name = entry.path_bytes();
            return Err(refuse_at(
                ArchiveRefusal::Link,
                format!(
                    "entry {index} '{}': not a file or directory",
                    sanitize_entry(&String::from_utf8_lossy(&name))
                ),
            ));
        }
        if !kind.is_file() && !kind.is_dir() {
            let name = entry.path_bytes();
            return Err(refuse_at(
                ArchiveRefusal::Unsupported,
                format!(
                    "entry {index} '{}': not a file or directory",
                    sanitize_entry(&String::from_utf8_lossy(&name))
                ),
            ));
        }
        let name = entry.path_bytes();
        let text = match std::str::from_utf8(&name) {
            Ok(text) => text,
            Err(_) => {
                return Err(refuse_at(
                    ArchiveRefusal::UnsafePath,
                    format!(
                        "entry {index} '{}': name is not valid UTF-8",
                        sanitize_entry(&String::from_utf8_lossy(&name))
                    ),
                ));
            }
        };
        if text.contains('\\') || text.contains(':') || text.starts_with('/') {
            return Err(refuse_at(
                ArchiveRefusal::UnsafePath,
                format!(
                    "entry {index} '{}': name escapes the archive",
                    sanitize_entry(text)
                ),
            ));
        }
        let rest = match prefix {
            Some(prefix) => text.strip_prefix(prefix).ok_or_else(|| {
                refuse_at(
                    ArchiveRefusal::UnsafePath,
                    format!(
                        "entry {index} '{}': missing '{prefix}' prefix",
                        sanitize_entry(text)
                    ),
                )
            })?,
            None => text,
        };
        let mut rel = PathBuf::new();
        for part in rest.split('/') {
            if part == ".." || part == "." {
                return Err(refuse_at(
                    ArchiveRefusal::UnsafePath,
                    format!(
                        "entry {index} '{}': '.' or '..' component",
                        sanitize_entry(text)
                    ),
                ));
            }
            if !part.is_empty() {
                rel.push(part);
            }
        }
        if rel.as_os_str().is_empty() {
            if kind.is_dir() {
                continue;
            }
            return Err(refuse_at(
                ArchiveRefusal::Unsupported,
                format!("entry {index}: empty path"),
            ));
        }
        let destination = root.join(&rel);
        let here = format!("entry {index} '{}'", sanitize_entry(text));
        let at = |kind: ArchiveRefusal, what: &str| refuse_at(kind, format!("{here}: {what}"));
        // A full disk is said as one, with the room the release needs.
        let unwritten = |error: std::io::Error, what: &str| {
            wefton_foundation::disk_full::no_space(&error, root, unpacked_size(bytes)).map_or_else(
                || at(ArchiveRefusal::Unsupported, what),
                |words| refuse_at(ArchiveRefusal::Unsupported, words),
            )
        };
        if kind.is_dir() {
            outputs
                .directory(root, &destination)
                .map_err(|error| unwritten(error, "cannot create directory"))?;
        } else {
            outputs
                .directory(
                    root,
                    destination
                        .parent()
                        .ok_or_else(|| at(ArchiveRefusal::Unsupported, "cannot create parent"))?,
                )
                .map_err(|error| unwritten(error, "cannot create parent"))?;
            let mut file = private_file()
                .create_new(true)
                .open(&destination)
                .map_err(|error| unwritten(error, "cannot create file"))?;
            outputs.files.push(destination.clone());
            let remaining = limit.saturating_sub(written);
            let copied = std::io::copy(&mut (&mut entry).take(remaining), &mut file)
                .map_err(|error| unwritten(error, "cannot write file"))?;
            written += copied;
            if copied == remaining
                && entry
                    .read(&mut [0_u8; 1])
                    .map_err(|_| at(ArchiveRefusal::Unsupported, "cannot read file"))?
                    != 0
            {
                return Err(at(
                    ArchiveRefusal::TooLarge,
                    format!("exceeds {limit} extracted bytes").as_str(),
                ));
            }
            file.flush()
                .map_err(|error| unwritten(error, "cannot flush file"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = entry
                    .header()
                    .mode()
                    .map_err(|_| at(ArchiveRefusal::Unsupported, "cannot read file mode"))?
                    & 0o700;
                file.set_permissions(std::fs::Permissions::from_mode(mode))
                    .map_err(|_| at(ArchiveRefusal::Unsupported, "cannot set file mode"))?;
            }
            if rel == binary {
                found = true;
            } else {
                dependencies.push(destination);
            }
        }
    }
    if !found {
        return Err(refuse_at(
            ArchiveRefusal::EntryMissing,
            format!(
                "wanted entry '{binary}' not in archive",
                binary = sanitize_entry(&binary.to_string_lossy())
            ),
        ));
    }
    outputs.commit();
    let executable = root.join(binary);
    Ok(StagedArtifact {
        launcher: executable.clone(),
        executable,
        dependencies,
    })
}

fn unpack_zip(
    root: &Path,
    bytes: &[u8],
    binary: &str,
    limit: u64,
) -> Result<StagedArtifact, WeftonError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| refuse(ArchiveRefusal::Unsupported))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(refuse(ArchiveRefusal::TooMany));
    }
    let needs = archive
        .decompressed_size()
        .and_then(|size| u64::try_from(size).ok())
        .unwrap_or(0);
    let binary = PathBuf::from(binary);
    let mut written = 0_u64;
    let mut found = false;
    let mut dependencies = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| refuse(ArchiveRefusal::Unsupported))?;
        if entry.encrypted() {
            return Err(refuse(ArchiveRefusal::Unsupported));
        }
        if entry.is_symlink() {
            return Err(refuse(ArchiveRefusal::Link));
        }
        let text = std::str::from_utf8(entry.name_raw())
            .map_err(|_| refuse(ArchiveRefusal::UnsafePath))?
            .to_owned();
        let Some(rel) = checked_relative(&text)? else {
            if entry.is_dir() {
                continue;
            }
            return Err(refuse(ArchiveRefusal::Unsupported));
        };
        let destination = root.join(&rel);
        if entry.is_dir() {
            private_dir(true).create(&destination).map_err(|error| {
                unwritten(&error, root, needs, refuse(ArchiveRefusal::Unsupported))
            })?;
            continue;
        }
        if !entry.is_file() {
            return Err(refuse(ArchiveRefusal::Unsupported));
        }
        let mode = entry.unix_mode();
        write_entry(
            root,
            needs,
            &destination,
            &mut entry,
            limit,
            &mut written,
            mode,
        )?;
        if rel == binary {
            found = true;
        } else {
            dependencies.push(destination);
        }
    }
    if !found {
        return Err(refuse(ArchiveRefusal::EntryMissing));
    }
    let executable = root.join(binary);
    Ok(StagedArtifact {
        launcher: executable.clone(),
        executable,
        dependencies,
    })
}

#[cfg(test)]
pub(super) fn fixture_stage() -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new("wefton-rtpin")
}

#[cfg(test)]
fn executable_bits(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
pub(super) fn assert_binary_placement(
    adapter: &dyn crate::native_release::AcquisitionAdapter,
    bytes: &[u8],
    name: &str,
) {
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    let staged = adapter.extract(&dir, std::slice::from_ref(&path)).unwrap();
    let expected = std::fs::canonicalize(&dir).unwrap().join(name);
    assert_eq!(staged.executable, expected);
    assert_eq!(staged.launcher, expected);
    assert!(staged.dependencies.is_empty());
    assert_eq!(std::fs::read(&staged.executable).unwrap(), bytes);
    executable_bits(&staged.executable);
}

#[cfg(test)]
pub(super) fn assert_archive_placement(
    adapter: &dyn crate::native_release::AcquisitionAdapter,
    bytes: &[u8],
    entry: &str,
    expected: &[u8],
) {
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    let staged = adapter.extract(&dir, std::slice::from_ref(&path)).unwrap();
    let expected_path = std::fs::canonicalize(&dir).unwrap().join(entry);
    assert_eq!(staged.executable, expected_path);
    assert_eq!(std::fs::read(&staged.executable).unwrap(), expected);
    executable_bits(&staged.executable);
}

#[cfg(test)]
pub(super) fn assert_zip_placement(
    adapter: &dyn crate::native_release::AcquisitionAdapter,
    bytes: &[u8],
    entry: &str,
    expected: &[u8],
) {
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    let staged = adapter.extract(&dir, std::slice::from_ref(&path)).unwrap();
    let expected_path = std::fs::canonicalize(&dir)
        .unwrap()
        .join("zip-extracted")
        .join(entry);
    assert_eq!(staged.executable, expected_path);
    assert_eq!(std::fs::read(&staged.executable).unwrap(), expected);
    executable_bits(&staged.executable);
}

#[cfg(test)]
pub(super) fn assert_extract_refused_without_landing(
    adapter: &dyn crate::native_release::AcquisitionAdapter,
    bytes: &[u8],
    absent: &str,
) {
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    assert!(adapter.extract(&dir, std::slice::from_ref(&path)).is_err());
    assert!(!dir.join(absent).exists());
}
