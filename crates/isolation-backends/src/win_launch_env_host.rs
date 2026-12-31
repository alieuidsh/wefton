//! Windows host reads for the setup-time launch environment: machine and user PATH from the
//! registry (not this process's PATH, which a parent shell may have extended).

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::PCWSTR;

const MAX_VALUE_BYTES: u32 = 64 * 1024;

/// Machine then user PATH entries, expanded, split on `;`.
pub(super) fn registry_path_entries() -> (Vec<String>, Vec<String>) {
    let machine = read_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let user = read_string(HKEY_CURRENT_USER, "Environment");
    (split(machine), split(user))
}

fn split(value: Option<String>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

#[allow(unsafe_code)]
fn read_string(root: HKEY, subkey: &str) -> Option<String> {
    let key: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let name: Vec<u16> = "Path".encode_utf16().chain(Some(0)).collect();
    let mut buffer = vec![0u16; (MAX_VALUE_BYTES / 2) as usize];
    let mut written = MAX_VALUE_BYTES;
    // SAFETY: the names are NUL-terminated; `buffer` holds `written` bytes and outlives the call.
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            Some(&mut written),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = (written as usize / 2).min(buffer.len());
    let text = &buffer[..units];
    let end = text
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(text.len());
    String::from_utf16(&text[..end]).ok()
}
