//! Only explicit link operations accept a reparse point at the final component.
//! Never traverse it, and reject tags other than symlinks and junctions.
use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
use windows_sys::Win32::System::{
    IO::DeviceIoControl,
    Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
};

#[allow(unsafe_code)]
fn control(file: &File, code: u32, input: &[u16], output: &mut [u16]) -> io::Result<usize> {
    let mut returned = 0;
    // SAFETY: the slices (at most 16 KiB) and handle are borrowed throughout
    // the synchronous request. Both lengths are in bytes.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            input.as_ptr().cast(),
            size_of_val(input) as u32,
            output.as_mut_ptr().cast(),
            size_of_val(output) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(returned as usize)
}

pub(super) fn target(file: &File) -> Result<PathBuf, WeftonError> {
    let mut buffer = [0u16; 8192];
    let length =
        control(file, FSCTL_GET_REPARSE_POINT, &[], &mut buffer).map_err(|_| unsafe_path())?;
    let base = match buffer[..2] {
        [3, 0xa000] => 8,   // mount point
        [12, 0xa000] => 10, // symbolic link
        _ => return Err(unsafe_path()),
    };
    let offset = usize::from(buffer[4]);
    let bytes = usize::from(buffer[5]);
    if length < base * 2
        || length > size_of_val(&buffer)
        || length != 8 + usize::from(buffer[2])
        || !offset.is_multiple_of(2)
        || !bytes.is_multiple_of(2)
        || bytes == 0
        || base * 2 + offset + bytes > length
    {
        return Err(unsafe_path());
    }
    let start = base + offset / 2;
    let units = &buffer[start..start + bytes / 2];
    if units.contains(&0) {
        return Err(unsafe_path());
    }
    let value = OsString::from_wide(units);
    let text = value.to_str().ok_or_else(unsafe_path)?;
    if let Some(path) = text.strip_prefix(r"\??\") {
        return Ok(strip_verbatim(PathBuf::from(format!(r"\\?\{path}"))));
    }
    Ok(PathBuf::from(value))
}

fn symlink_data(path: &Path) -> Result<Vec<u16>, WeftonError> {
    let text = path.to_str().ok_or_else(unsafe_path)?.replace('/', r"\");
    if text.is_empty() || text.contains('\0') {
        return Err(unsafe_path());
    }
    let relative = path.is_relative();
    let substitute = if relative {
        text.clone()
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        format!(r"\??\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\") {
        format!(r"\??\UNC\{rest}")
    } else {
        format!(r"\??\{text}")
    };
    let substitute: Vec<_> = substitute.encode_utf16().collect();
    let print: Vec<_> = text.encode_utf16().collect();
    let length = 12 + size_of_val(substitute.as_slice()) + size_of_val(print.as_slice());
    if length > 16_384 - 8 {
        return Err(unsafe_path());
    }
    let offset = (substitute.len() * 2) as u16;
    let mut buffer = vec![
        12,
        0xa000,
        length as u16,
        0,
        0,
        offset,
        offset,
        (print.len() * 2) as u16,
        u16::from(relative),
        0,
    ];
    buffer.extend(substitute);
    buffer.extend(print);
    Ok(buffer)
}

fn key(file: &File) -> Result<(u64, u64), WeftonError> {
    let info = winapi_util::file::information(file).map_err(|e| io_error(&e))?;
    Ok((info.volume_serial_number(), info.file_index()))
}

impl BoundaryLease {
    fn child(&self, name: &OsStr, access: u32) -> Result<File, WeftonError> {
        native::open(self.directory()?, name, access, None).map_err(|e| io_error(&e))
    }

    pub(crate) fn remove_link(
        &self,
        name: &OsStr,
        before: impl FnOnce(),
    ) -> Result<(), WeftonError> {
        let file = self.child(name, DELETE)?;
        target(&file)?;
        self.check()?;
        before();
        if key(&self.child(name, FILE_READ_ATTRIBUTES)?)? != key(&file)? {
            return Err(unsafe_path());
        }
        remove(&file)?;
        self.check()
    }

    pub(crate) fn read_link(&self, name: &OsStr) -> Result<Option<PathBuf>, WeftonError> {
        let file = self.child(name, FILE_READ_ATTRIBUTES)?;
        let result = if is_link(&file.metadata().map_err(|e| io_error(&e))?) {
            Some(target(&file)?)
        } else {
            None
        };
        if key(&self.child(name, FILE_READ_ATTRIBUTES)?)? != key(&file)? {
            return Err(unsafe_path());
        }
        self.check()?;
        Ok(result)
    }

    pub(crate) fn create_link(
        &self,
        name: &OsStr,
        path: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        let data = symlink_data(path)?;
        self.create(name, directory, |file| {
            if let Err(error) = control(file, FSCTL_SET_REPARSE_POINT, &data, &mut []) {
                if error.raw_os_error() != Some(ERROR_PRIVILEGE_NOT_HELD as i32) {
                    return Err(io_error(&error));
                }
                if !directory {
                    return Err(link::windows_link::privilege_error());
                }
                let absolute =
                    std::path::absolute(self.path.join(path)).map_err(|e| io_error(&e))?;
                let junction =
                    link::windows_link::junction_data(&absolute).map_err(|e| io_error(&e))?;
                control(file, FSCTL_SET_REPARSE_POINT, &junction, &mut [])
                    .map_err(|e| io_error(&e))?;
            }
            if key(&self.child(name, FILE_READ_ATTRIBUTES)?)? != key(file)? {
                return Err(unsafe_path());
            }
            Ok(())
        })
    }
}
