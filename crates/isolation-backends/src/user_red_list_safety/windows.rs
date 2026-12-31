//! Windows spelling and launch-safety rules for user-added red-list entries.
//!
//! Entries are accepted in their native forms (`C:\folder`, `C:/folder`,
//! `\\?\C:\folder`, `~\folder`, `%VAR%\folder`, `**\name`) and stored in one
//! spelling: forward slashes, an uppercase drive letter, no `\\?\` prefix and
//! no repeated or trailing separator. Matching an entry against a protected
//! folder ignores case, like the file system.
//!
//! The Unix checks protect `/`, the system roots a sandbox mounts and the
//! files it starts from. Their Windows twins are what every launch needs:
//! any drive root, the Windows folder and everything below it, the program
//! and program-data folders, and the user profile folder. A folder is
//! compared in every spelling that names it: as given, resolved through
//! links, and its 8.3 short form where the volume keeps short names.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::WeftonError;

use super::{
    Protected, SafetyContext, canonical_or_best, compile_for_launch, invalid_entry, is_drive_root,
    launch_conflict, protected,
};
use crate::red_list_rules::CompiledUserLine;

fn is_drive_absolute(text: &str) -> bool {
    matches!(text.as_bytes(), [letter, b':', b'/', ..] if letter.is_ascii_alphabetic())
}

/// The stored spelling of a native Windows entry: backslashes become `/`, a
/// `\\?\` drive prefix is dropped (it names the same path), separators do not
/// repeat and the drive letter is uppercase. Network shares and device paths
/// are refused: launches only protect drive paths.
pub(super) fn native_spelling(text: &str) -> Result<String, WeftonError> {
    let slashed = text.replace('\\', "/");
    let slashed = match slashed.strip_prefix("//?/") {
        Some(rest) if is_drive_absolute(rest) => rest.to_owned(),
        _ => slashed,
    };
    if slashed.starts_with("//") {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            r"network shares and device paths (\\server\share, \\?\UNC\..., \\.\...) are not supported; pass a drive-letter path such as C:\folder",
            r"不支援網路共用與裝置路徑（\\server\share、\\?\UNC\...、\\.\...）；請提供磁碟機代號路徑，例如 C:\folder",
        ));
    }
    let mut out = String::with_capacity(slashed.len());
    for ch in slashed.chars() {
        if ch != '/' || !out.ends_with('/') {
            out.push(ch);
        }
    }
    if matches!(out.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic()) {
        out[..1].make_ascii_uppercase();
    }
    Ok(out)
}

/// Whether the entry is a `%NAME%` or `%NAME%/rest` form. The name follows
/// the rule dialect (letters, digits, `_`); anything else after a leading
/// `%` is refused here with the form to use.
pub(super) fn variable_form(text: &str) -> Result<bool, WeftonError> {
    let Some(rest) = text.strip_prefix('%') else {
        return Ok(false);
    };
    let valid = rest.split_once('%').is_some_and(|(name, suffix)| {
        !name.is_empty()
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            && (suffix.is_empty() || suffix.starts_with('/'))
    });
    if valid {
        return Ok(true);
    }
    Err(invalid_entry(
        "red_list_entry_invalid",
        &format!(
            r"'{text}' is not a usable variable form: write %NAME% or %NAME%\folder with letters, digits and '_' in NAME, or pass the folder path itself"
        ),
        &format!(
            r"'{text}' 不是可用的變數格式：請寫成 %NAME% 或 %NAME%\folder（NAME 僅含英數字與 '_'），或直接提供資料夾路徑"
        ),
    ))
}

fn env_folder(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The 8.3 short forms of a path (as given and resolved through links),
/// where they differ from it. A path that does not exist yet takes the
/// short form of its deepest existing folder plus the rest.
pub(super) fn short_forms(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for spelling in [path.to_path_buf(), canonical_or_best(path)] {
        if let Some(short) = short_or_best(&spelling)
            && short != spelling
            && !out.contains(&short)
        {
            out.push(short);
        }
    }
    out
}

fn short_or_best(path: &Path) -> Option<PathBuf> {
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        if let Some(short) = short_path_name(current) {
            let mut out = short;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        tail.push(current.file_name()?.to_os_string());
        current = current.parent()?;
    }
}

/// `GetShortPathNameW` for an existing path; `None` when it does not exist.
#[allow(unsafe_code)]
fn short_path_name(path: &Path) -> Option<PathBuf> {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; no buffer asks
    // only for the length the short form needs.
    let needed = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), None) } as usize;
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u16; needed];
    // SAFETY: the wrapper passes the writable buffer with its length.
    let written = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buffer)) } as usize;
    if written == 0 || written >= buffer.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buffer[..written])))
}

/// This host's system folders, in the order conflicts are named: the
/// Windows folder (with everything below it), the program and
/// program-data folders, and the user profile folders.
pub(super) fn system_folders(homes: &[String], ctx: &SafetyContext) -> Vec<Protected> {
    const SYSTEM: (&str, &str) = ("required system path", "必要系統路徑");
    const PROFILE: (&str, &str) = ("user profile folder", "使用者設定檔資料夾");
    let mut out = Vec::new();
    // The Windows folder comes from the system, not only from the
    // environment, so a cleared environment still protects it.
    let system_root = wefton_process::win_process::windows_system_root().map(PathBuf::from);
    let drive = system_root
        .as_ref()
        .and_then(|root| root.to_str())
        .and_then(|root| root.get(..2))
        .filter(|drive| drive.ends_with(':'))
        .unwrap_or("C:")
        .to_owned();
    for root in system_root
        .into_iter()
        .chain(["SystemRoot", "windir"].into_iter().filter_map(env_folder))
    {
        out.push(protected(root, SYSTEM.0, SYSTEM.1, true));
    }
    let program_folders = [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
    ]
    .into_iter()
    .filter_map(env_folder)
    .chain(
        ["Program Files", "Program Files (x86)", "ProgramData"]
            .into_iter()
            .map(|name| PathBuf::from(format!(r"{drive}\{name}"))),
    );
    for folder in program_folders.chain(ctx.extra_system_paths.iter().cloned()) {
        out.push(protected(folder, SYSTEM.0, SYSTEM.1, false));
    }
    let profiles = env_folder("USERPROFILE")
        .into_iter()
        .chain(
            homes
                .iter()
                .map(PathBuf::from)
                .filter(|home| home.is_absolute()),
        )
        .chain([PathBuf::from(format!(r"{drive}\Users"))]);
    for profile in profiles {
        out.push(protected(profile, PROFILE.0, PROFILE.1, false));
    }
    out
}

/// The Windows checks that come before the launch compiler, then the
/// compile: a Unix path, a drive root and `~/**` are refused outright, and
/// an entry whose rules all land in the data folder names no folder here.
pub(super) fn check_entry(
    normalized: &str,
    homes: &[String],
    ctx: &SafetyContext,
) -> Result<CompiledUserLine, WeftonError> {
    if normalized.starts_with('/') {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            &format!(
                r"red-list entry '{normalized}' is a Unix path and cannot be enforced on this host; pass a drive-letter path such as C:\folder"
            ),
            &format!(
                r"紅名單項目 '{normalized}' 是 Unix 路徑，無法在此主機上生效；請提供磁碟機代號路徑，例如 C:\folder"
            ),
        ));
    }
    let base = normalized.strip_suffix("/**").unwrap_or(normalized);
    if is_drive_root(base) || is_drive_root(&format!("{base}/")) {
        let root = PathBuf::from(format!(r"{}\", &base[..2]));
        return Err(launch_conflict(
            normalized,
            None,
            "required system path",
            "必要系統路徑",
            &root,
        ));
    }
    // `~/**` names every home folder itself, which the rule dialect cannot
    // express and a launch cannot do without.
    if base == "~" {
        let home = homes
            .first()
            .map(PathBuf::from)
            .or_else(|| env_folder("USERPROFILE"))
            .unwrap_or_else(|| PathBuf::from("~"));
        return Err(launch_conflict(
            normalized,
            None,
            "user profile folder",
            "使用者設定檔資料夾",
            &home,
        ));
    }
    let compiled = compile_for_launch(normalized, homes, ctx)?;
    // A `~/` entry also lands in the data folder, which a launch treats as
    // one more home; with no other rule it names no folder on this host.
    let home_entry = normalized.starts_with("~/");
    if compiled
        .rules
        .iter()
        .all(|rule| home_entry && compiled.in_data(rule))
    {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            &format!(
                r"red-list entry '{normalized}' names no folder on this host: its variable or home folder is not set, or is not a drive-letter path; pass a drive-letter path such as C:\folder"
            ),
            &format!(
                r"紅名單項目 '{normalized}' 在此主機上未指向任何資料夾：其變數或家目錄未設定，或不是磁碟機代號路徑；請提供磁碟機代號路徑，例如 C:\folder"
            ),
        ));
    }
    Ok(compiled)
}
