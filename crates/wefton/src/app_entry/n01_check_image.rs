use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::linux_bubblewrap::CheckImagePort;
use wefton_state_ports::filesystem::{FilesystemBoundary, OwnedEntry};

use super::n01_check_owner::check_error;

const IMAGE_FILES: [(&str, &str); 3] = [
    ("/bin/sh", "bin/sh"),
    (
        "/lib/x86_64-linux-gnu/libc.so.6",
        "lib/x86_64-linux-gnu/libc.so.6",
    ),
    ("/lib64/ld-linux-x86-64.so.2", "lib64/ld-linux-x86-64.so.2"),
];

pub(super) fn provides(executable: &str) -> bool {
    IMAGE_FILES
        .iter()
        .any(|(_, guest)| guest.strip_prefix("bin/") == Some(executable))
}

pub(super) struct ShellImage {
    path: PathBuf,
    digest: String,
    entries: Vec<Box<dyn OwnedEntry>>,
}

impl ShellImage {
    pub(super) fn create(
        root: &Path,
        boundary: &dyn FilesystemBoundary,
    ) -> Result<Self, WeftonError> {
        let id = wefton_foundation::core_ids::new_id("checkimage")?;
        let id = wefton_foundation::core_ids::opaque_id_text(&id).to_owned();
        let mut image = Self {
            path: root.join(&id),
            digest: String::new(),
            entries: Vec::new(),
        };
        let relative = Path::new(&id);
        image
            .entries
            .push(boundary.create_private_directory(relative)?);
        // The one list: the same folders the launch builders bind under
        // (`check_image_mount_dirs`, home tool rows folded in), so a bind
        // target is never missing from the image on any host. No second
        // list lives here.
        for dir in wefton_isolation_backends::bwrap_launch::check_image_mount_dirs() {
            image
                .entries
                .push(boundary.create_private_directory(&relative.join(dir))?);
        }
        let mut hash = Sha256::new();
        for (source, guest) in IMAGE_FILES {
            let bytes = approved_system_file(Path::new(source))?;
            if source == "/bin/sh" {
                let shell = std::fs::canonicalize(source).unwrap_or_else(|_| PathBuf::from(source));
                validate_shell_dependencies(&bytes, &shell.display().to_string())?;
            }
            hash.update(guest.as_bytes());
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(&bytes);
            image
                .entries
                .push(boundary.create_file(&relative.join(guest), &bytes, 0o500)?);
        }
        image.digest.push_str("sha256:");
        for byte in hash.finalize() {
            use std::fmt::Write as _;
            write!(image.digest, "{byte:02x}").expect("writing to a string");
        }
        Ok(image)
    }
}

fn validate_shell_dependencies(bytes: &[u8], shell: &str) -> Result<(), WeftonError> {
    let unavailable = || {
        check_error(
            "check_image_unavailable",
            &format!("unsupported shell dependencies: {shell}"),
        )
    };
    let u16_at = |i: usize| -> Option<u16> {
        Some(u16::from_le_bytes(
            bytes.get(i..i.checked_add(2)?)?.try_into().ok()?,
        ))
    };
    let u32_at = |i: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(i..i.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let u64_at = |i: usize| -> Option<u64> {
        Some(u64::from_le_bytes(
            bytes.get(i..i.checked_add(8)?)?.try_into().ok()?,
        ))
    };
    let parse = || -> Option<()> {
        if bytes.get(..6)? != b"\x7fELF\x02\x01" {
            return None;
        }
        let offset = usize::try_from(u64_at(32)?).ok()?;
        let size = usize::from(u16_at(54)?);
        let count = usize::from(u16_at(56)?);
        if size < 56 || count == 0 || count > 4096 {
            return None;
        }
        let program = |i: usize| -> Option<usize> {
            if i >= count {
                return None;
            }
            let start = offset.checked_add(i.checked_mul(size)?)?;
            bytes.get(start..start.checked_add(56)?)?;
            Some(start)
        };
        let mut loads = Vec::new();
        let mut dynamic = None;
        let mut interpreter = false;
        for i in 0..count {
            let header = program(i)?;
            let kind = u32_at(header)?;
            let file_offset = usize::try_from(u64_at(header + 8)?).ok()?;
            let virtual_address = u64_at(header + 16)?;
            let file_size = usize::try_from(u64_at(header + 32)?).ok()?;
            bytes.get(file_offset..file_offset.checked_add(file_size)?)?;
            match kind {
                1 => loads.push((virtual_address, file_offset, file_size)),
                2 if dynamic.is_none() => dynamic = Some((file_offset, file_size)),
                2 => return None,
                3 if !interpreter => {
                    interpreter = true;
                    if bytes.get(file_offset..file_offset.checked_add(file_size)?)?
                        != b"/lib64/ld-linux-x86-64.so.2\0"
                    {
                        return None;
                    }
                }
                3 => return None,
                _ => {}
            }
        }
        let (data, len) = dynamic?;
        if !interpreter || len % 16 != 0 {
            return None;
        }
        let mut str_address = None;
        let mut str_len = None;
        let mut needed = Vec::new();
        let mut terminated = false;
        for entry in (data..data.checked_add(len)?).step_by(16) {
            let tag = u64_at(entry)?;
            let value = u64_at(entry + 8)?;
            match tag {
                0 => {
                    terminated = true;
                    break;
                }
                1 => needed.push(usize::try_from(value).ok()?),
                5 if str_address.is_none() => str_address = Some(value),
                10 if str_len.is_none() => str_len = Some(usize::try_from(value).ok()?),
                5 | 10 => return None,
                _ => {}
            }
        }
        if !terminated {
            return None;
        }
        let address = str_address?;
        let str_len = str_len?;
        let strings = loads.iter().find_map(|(base, start, len)| {
            let relative = usize::try_from(address.checked_sub(*base)?).ok()?;
            if relative.checked_add(str_len)? > *len {
                return None;
            }
            let start = start.checked_add(relative)?;
            bytes.get(start..start.checked_add(str_len)?)
        })?;
        for start in needed {
            let tail = strings.get(start..)?;
            let end = tail.iter().position(|b| *b == 0)?;
            if &tail[..end] != b"libc.so.6" {
                return None;
            }
        }
        Some(())
    };
    parse().ok_or_else(unavailable)
}

fn approved_system_file(path: &Path) -> Result<Vec<u8>, WeftonError> {
    use std::io::Read;
    let unavailable = || {
        check_error(
            "check_image_unavailable",
            "trusted system shell image unavailable",
        )
    };
    let canonical = path.canonicalize().map_err(|_| unavailable())?;
    if !canonical.starts_with("/usr/bin") && !canonical.starts_with("/usr/lib") {
        return Err(unavailable());
    }
    for parent in canonical.ancestors().skip(1) {
        let info = parent.metadata().map_err(|_| unavailable())?;
        if info.uid() != 0 || info.permissions().mode() & 0o022 != 0 {
            return Err(unavailable());
        }
    }
    let file = std::fs::File::open(canonical).map_err(|_| unavailable())?;
    let info = file.metadata().map_err(|_| unavailable())?;
    if !info.is_file() || info.uid() != 0 || info.permissions().mode() & 0o022 != 0 {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes.is_empty() || bytes.len() > 16 * 1024 * 1024 {
        return Err(unavailable());
    }
    Ok(bytes)
}

impl CheckImagePort for ShellImage {
    fn red_list_data_dir(&self) -> Option<&Path> {
        // The owned image lives at <data>/tmp/<image-id>.
        self.path.parent()?.parent()
    }

    fn resolve(&self) -> Result<(String, PathBuf), WeftonError> {
        Ok((self.digest.clone(), self.path.clone()))
    }
}

impl Drop for ShellImage {
    fn drop(&mut self) {
        for entry in self.entries.drain(..).rev() {
            if let Err(error) = entry.remove() {
                let line = format!("check image cleanup failed: {}", error.message);
                wefton_foundation::eprintln_clean!(
                    "{}",
                    wefton_cli::text_table::localize("", &line)
                );
            }
        }
    }
}

#[cfg(test)]
mod dependency_tests {
    use super::validate_shell_dependencies;

    fn elf(library: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 512];
        bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&3u16.to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
        bytes[96..104].copy_from_slice(&512u64.to_le_bytes());
        bytes[120..124].copy_from_slice(&2u32.to_le_bytes());
        bytes[128..136].copy_from_slice(&256u64.to_le_bytes());
        bytes[152..160].copy_from_slice(&64u64.to_le_bytes());
        bytes[176..180].copy_from_slice(&3u32.to_le_bytes());
        bytes[184..192].copy_from_slice(&400u64.to_le_bytes());
        let interp = b"/lib64/ld-linux-x86-64.so.2\0";
        bytes[208..216].copy_from_slice(&(interp.len() as u64).to_le_bytes());
        bytes[256..264].copy_from_slice(&1u64.to_le_bytes());
        bytes[272..280].copy_from_slice(&5u64.to_le_bytes());
        bytes[280..288].copy_from_slice(&320u64.to_le_bytes());
        bytes[288..296].copy_from_slice(&10u64.to_le_bytes());
        bytes[296..304].copy_from_slice(&64u64.to_le_bytes());
        bytes[320..320 + library.len()].copy_from_slice(library.as_bytes());
        bytes[400..400 + interp.len()].copy_from_slice(interp);
        bytes
    }

    #[test]
    fn shell_dependencies_reject_unavailable_libraries() {
        let dir = std::env::temp_dir().join(format!("wefton-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, library, accepted) in [
            ("dash", "libc.so.6", true),
            ("bash", "libtinfo.so.6", false),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, elf(library)).unwrap();
            let result = validate_shell_dependencies(&std::fs::read(&path).unwrap(), name);
            assert_eq!(result.is_ok(), accepted);
            if let Err(error) = result {
                assert!(error.message.contains(name));
                assert_eq!(
                    error.details.get("reason"),
                    Some(&wefton_foundation::core_error::JsonValue::String(
                        "check_image_unavailable".into()
                    ))
                );
            }
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
