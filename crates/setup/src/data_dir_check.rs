//! Usable-location check for the setup data directory.
//!
//! `check_data_dir` runs in production setup before any state is written, so an
//! unusable location is refused at setup with a stable reason code, the
//! offending path component and a fix sentence in English and zh-TW, instead
//! of failing much later at launch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

const PROBE_NAME: &str = ".wefton-data-dir-check.tmp";

/// Why a data directory location was refused, with stable bilingual text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirRefusal {
    /// Stable machine reason code, e.g. `data_dir_reparse`.
    pub reason_code: &'static str,
    /// The path component that caused the refusal.
    pub offending_component: String,
    /// English reason sentence (no interpolated path).
    pub reason_en: &'static str,
    /// English fix sentence.
    pub fix_en: &'static str,
    /// zh-TW reason sentence (no interpolated text).
    pub reason_zh_tw: &'static str,
    /// zh-TW fix sentence.
    pub fix_zh_tw: &'static str,
}

impl DataDirRefusal {
    /// Bilingual refusal text: reason code, English reason + fix, then zh-TW.
    pub fn bilingual_text(&self) -> String {
        format!(
            "{}: {} [{}] Fix: {} / {} 修正：{}",
            self.reason_code,
            self.reason_en,
            self.offending_component,
            self.fix_en,
            self.reason_zh_tw,
            self.fix_zh_tw
        )
    }

    /// Map to the setup error channel; the message carries the bilingual text.
    pub fn to_wefton_error(&self) -> WeftonError {
        let mut details = BTreeMap::new();
        details.insert(
            "reasonCode".to_string(),
            JsonValue::String(self.reason_code.to_string()),
        );
        details.insert(
            "offendingComponent".to_string(),
            JsonValue::String(self.offending_component.clone()),
        );
        details.insert(
            "fixEn".to_string(),
            JsonValue::String(self.fix_en.to_string()),
        );
        details.insert(
            "fixZhTw".to_string(),
            JsonValue::String(self.fix_zh_tw.to_string()),
        );
        wefton_error(
            ErrorCode::InvalidInput,
            &self.bilingual_text(),
            &details,
            &wefton_foundation::redact::held_value_registry(),
        )
    }
}

fn refusal(
    reason_code: &'static str,
    offending: String,
    reason_en: &'static str,
    fix_en: &'static str,
    reason_zh_tw: &'static str,
    fix_zh_tw: &'static str,
) -> DataDirRefusal {
    DataDirRefusal {
        reason_code,
        offending_component: offending,
        reason_en,
        fix_en,
        reason_zh_tw,
        fix_zh_tw,
    }
}

fn reparse_refusal(offending: String) -> DataDirRefusal {
    refusal(
        "data_dir_reparse",
        offending,
        "The data directory is at or under a symlink or junction; wefton needs a real folder.",
        "Choose a real folder that is not a symlink or junction, then run setup again.",
        "資料目錄位於符號連結或接合點本身或其下；wefton 需要真實資料夾。",
        "請選擇不是符號連結或接合點的真實資料夾，再重新執行設定。",
    )
}

fn redirected_refusal(offending: String) -> DataDirRefusal {
    refusal(
        "data_dir_redirected_profile",
        offending,
        "The data directory is inside a packaged app redirected profile store; files there are hidden from the real user profile.",
        "Choose a folder outside the packaged app store under AppData Local Packages, for example under your user folder, then run setup again.",
        "資料目錄位於封裝應用程式的重新導向設定目錄內；檔案會對真實使用者設定目錄隱藏。",
        "請選擇封裝應用程式重新導向目錄以外的資料夾，例如使用者資料夾下的資料夾，再重新執行設定。",
    )
}

fn not_directory_refusal(offending: String) -> DataDirRefusal {
    refusal(
        "data_dir_not_directory",
        offending,
        "The data directory path exists but is not a folder.",
        "Choose a folder path that does not already exist as a file, then run setup again.",
        "資料目錄路徑已存在，但不是資料夾。",
        "請選擇不存在為檔案的資料夾路徑，再重新執行設定。",
    )
}

fn parent_missing_refusal(offending: String) -> DataDirRefusal {
    refusal(
        "data_dir_parent_missing",
        offending,
        "The nearest existing ancestor is not a folder, so the data directory cannot be created below it.",
        "Choose a data directory whose existing parent chain is folders, then run setup again.",
        "最近的既有上層不是資料夾，無法在其下建立資料目錄。",
        "請選擇既有上層皆為資料夾的資料目錄位置，再重新執行設定。",
    )
}

fn not_writable_refusal(offending: String) -> DataDirRefusal {
    refusal(
        "data_dir_not_writable",
        offending,
        "The data directory location is not writable.",
        "Choose a folder you can write to, or fix its permissions, then run setup again.",
        "資料目錄位置不可寫入。",
        "請選擇可寫入的資料夾，或修正其權限，再重新執行設定。",
    )
}

/// Segments of a path text split on either slash, with byte ranges in `text`.
fn segments(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (at, ch) in text.char_indices() {
        if ch == '\\' || ch == '/' {
            if let Some(begin) = start.take()
                && begin < at
            {
                out.push((begin, at, text[begin..at].to_ascii_lowercase()));
            }
        } else if start.is_none() {
            start = Some(at);
        }
    }
    if let Some(begin) = start
        && begin < text.len()
    {
        out.push((begin, text.len(), text[begin..].to_ascii_lowercase()));
    }
    out
}

/// Match `Packages/<anything>/LocalCache|LocalState` under `AppData/Local`,
/// case-insensitively, with either slash. Returns the offending prefix text.
fn redirected_offending(text: &str) -> Option<String> {
    let segs = segments(text);
    for i in 0..segs.len() {
        if i + 4 < segs.len()
            && segs[i].2 == "appdata"
            && segs[i + 1].2 == "local"
            && segs[i + 2].2 == "packages"
            && (segs[i + 4].2 == "localcache" || segs[i + 4].2 == "localstate")
        {
            return Some(text[..segs[i + 4].1].to_string());
        }
    }
    None
}

/// String form of the redirected-profile check; testable on any platform.
/// The production caller is [`check_data_dir`].
pub fn is_redirected_profile_path(path_text: &str) -> bool {
    redirected_offending(path_text).is_some()
}

fn boundaries() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in ["USERPROFILE", "HOME"] {
        if let Some(value) = wefton_foundation::fs_probe::env_var_os(name) {
            out.push(PathBuf::from(value));
        }
    }
    out.push(wefton_foundation::fs_probe::temp_dir_path());
    out.sort();
    out.dedup();
    out
}

fn strictly_below(path: &Path, boundary: &Path) -> bool {
    path != boundary && path.starts_with(boundary)
}

fn at_or_below(path: &Path, boundary: &Path) -> bool {
    path.starts_with(boundary)
}

fn probe(dir: &Path) -> Result<(), DataDirRefusal> {
    if wefton_foundation::fs_probe::create_and_remove_probe_file(dir, PROBE_NAME) {
        Ok(())
    } else {
        Err(not_writable_refusal(dir.display().to_string()))
    }
}

/// Refuse an unusable data directory before setup writes any state.
///
/// Checks, in order: redirected packaged-profile store (pure string),
/// symlink/reparse at the path or an existing ancestor strictly below the
/// user home or temp root, existing non-directory, nearest existing ancestor
/// not a directory, and writability via one bounded probe file. Outside the
/// home/temp scope system ancestors are not probed, so paths such as a
/// not-yet-created volume root keep their previous behaviour.
pub fn check_data_dir(path: &Path) -> Result<(), DataDirRefusal> {
    if let Some(offending) = redirected_offending(&path.to_string_lossy()) {
        return Err(redirected_refusal(offending));
    }
    let bounds = boundaries();
    // One stat per ancestor (path itself, then parents), bounded by the path.
    let mut existing: Vec<(PathBuf, wefton_foundation::fs_probe::PathProbe)> = Vec::new();
    for ancestor in path.ancestors() {
        if let Some(probe) = wefton_foundation::fs_probe::probe_path(ancestor) {
            existing.push((ancestor.to_path_buf(), probe));
        }
    }
    for (ancestor, probe) in &existing {
        if bounds.iter().any(|b| strictly_below(ancestor, b)) && probe.is_link_or_reparse {
            return Err(reparse_refusal(ancestor.display().to_string()));
        }
    }
    if let Some((self_path, self_probe)) = existing.first()
        && self_path == path
        && self_probe.is_plain_file
    {
        return Err(not_directory_refusal(path.display().to_string()));
    }
    let Some((nearest, nearest_probe)) = existing.first() else {
        let offending = path
            .parent()
            .map_or_else(|| path.to_path_buf(), Path::to_path_buf);
        return Err(parent_missing_refusal(offending.display().to_string()));
    };
    if !nearest_probe.is_directory {
        return Err(parent_missing_refusal(nearest.display().to_string()));
    }
    if bounds.iter().any(|b| at_or_below(nearest, b)) {
        probe(nearest)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirected_string_cases() {
        assert!(is_redirected_profile_path(
            r"C:\Users\a\AppData\Local\Packages\Vendor.App_abc\LocalCache\Local\wefton"
        ));
        assert!(is_redirected_profile_path(
            "C:/Users/a/AppData/Local/Packages/X/LocalState/d"
        ));
        assert!(!is_redirected_profile_path(
            r"C:\Users\a\AppData\Local\wefton"
        ));
        assert!(!is_redirected_profile_path(r"C:\Users\a\Packages\wefton"));
        assert!(!is_redirected_profile_path(
            r"C:\Users\a\AppData\Local\wefton\Packages\foo"
        ));
        assert!(!is_redirected_profile_path(r"C:\Packages\a\LocalCache\d"));
    }
}
