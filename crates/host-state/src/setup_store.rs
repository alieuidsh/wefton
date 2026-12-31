#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupLanguage {
    En,
    ZhTw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupAnswer {
    Flag(bool),
    Text(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupViewState {
    pub version: u32,
    pub screen: wefton_feature_ports::setup::SetupScreen,
    pub index: u64,
    pub lang: crate::setup_store::SetupLanguage,
    pub answers: std::collections::BTreeMap<String, crate::setup_store::SetupAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStateStore;

pub fn private_state_path(
    data_root: &std::path::Path,
    path: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    let cwd = std::env::current_dir().map_err(|_| state_error())?;
    let input_root = state_absolute(&cwd, data_root);
    let mut ancestor = input_root.as_path();
    let mut missing = Vec::new();
    let root = loop {
        match std::fs::canonicalize(ancestor) {
            Ok(mut root) => {
                if !root.is_dir() {
                    return Err(state_error());
                }
                for part in missing.iter().rev() {
                    root.push(part);
                }
                break root;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing.push(ancestor.file_name().ok_or_else(state_error)?.to_os_string());
                ancestor = ancestor.parent().ok_or_else(state_error)?;
            }
            Err(_) => return Err(state_error()),
        }
    };
    let input = state_absolute(&cwd, path);
    let comparable_root = ordinary_windows_path(root.clone());
    let suffix = input
        .strip_prefix(&input_root)
        .or_else(|_| input.strip_prefix(&root))
        .or_else(|_| input.strip_prefix(&comparable_root))
        .map_err(|_| state_error())?;
    if suffix.as_os_str().is_empty() {
        return Err(state_error());
    }
    let mut current = root;
    let count = suffix.components().count();
    for (index, component) in suffix.components().enumerate() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || (index + 1 < count && !meta.is_dir()) => {
                return Err(state_error());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(state_error()),
        }
    }
    Ok(ordinary_windows_path(current))
}

#[cfg(not(windows))]
fn ordinary_windows_path(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}

#[cfg(windows)]
fn ordinary_windows_path(path: std::path::PathBuf) -> std::path::PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if can_strip_windows_prefix(&wide) {
        std::path::PathBuf::from(std::ffi::OsString::from_wide(&wide[4..]))
    } else {
        path
    }
}

#[cfg(any(windows, test))]
fn can_strip_windows_prefix(wide: &[u16]) -> bool {
    if wide.len() < 7
        || wide.len() - 4 >= 260
        || wide[..4] != [92, 92, 63, 92]
        || !((wide[4] >= 65 && wide[4] <= 90) || (wide[4] >= 97 && wide[4] <= 122))
        || wide[5] != 58
        || wide[6] != 92
    {
        return false;
    }
    for part in wide[7..].split(|&unit| unit == 92) {
        if part.is_empty() {
            continue;
        }
        if part.len() > 255
            || part.last().is_some_and(|&unit| unit == 32 || unit == 46)
            || part
                .iter()
                .any(|&unit| unit < 32 || [34, 42, 47, 58, 60, 62, 63, 124].contains(&unit))
        {
            return false;
        }
        let stem = part.split(|&unit| unit == 46).next().unwrap_or_default();
        let name = String::from_utf16_lossy(stem)
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if matches!(
            name.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        }) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod windows_path_tests {
    use super::can_strip_windows_prefix;

    #[test]
    fn windows_path_prefix_decisions() {
        let can_strip =
            |text: &str| can_strip_windows_prefix(&text.encode_utf16().collect::<Vec<_>>());
        assert!(can_strip(r"\\?\C:\資料\view.json"));
        assert!(!can_strip(r"\\?\UNC\server\share\view.json"));
        assert!(!can_strip(r"\\.\C:\view.json"));
        assert!(!can_strip(r"\\?\GLOBALROOT\Device\view.json"));
        assert!(!can_strip(&format!(r"\\?\C:\{}", "a".repeat(256))));
        for name in ["CON", "NUL.txt", "COM1.log"] {
            assert!(!can_strip(&format!(r"\\?\C:\{name}")));
        }
    }
}

fn state_absolute(cwd: &std::path::Path, path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn state_error() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "Invalid private setup state. / 私有設定狀態無效。".into(),
        details: Default::default(),
    }
}

pub fn write_setup_private(
    _path: &std::path::Path,
    _text: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "setup_private_unavailable".to_string(),
            ),
        )]
        .into_iter()
        .collect(),
    })
}

pub fn validate_setup_view(
    view: &crate::setup_store::SetupViewState,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if view.index > 1000
        || view.answers.values().any(|value| match value {
            SetupAnswer::Flag(_) => false,
            SetupAnswer::Text(s) => setup_has_secret(s),
            SetupAnswer::List(items) => items.iter().any(|s| setup_has_secret(s)),
        })
    {
        return Err(state_error());
    }
    Ok(())
}

use wefton_foundation::name_bounds::is_js_space;

fn setup_has_secret(text: &str) -> bool {
    use wefton_foundation::redact::{held_value_registry, scrub_secrets};
    if scrub_secrets(text, &held_value_registry()) != text {
        return true;
    }
    let c: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let at = |i: usize, s: &str| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    let word = |i: usize| {
        c.get(i)
            .is_some_and(|x| x.is_ascii_alphanumeric() || "_-".contains(*x))
    };
    let blank = |i: usize| c.get(i).is_some_and(|x| is_js_space(*x));
    let skip = |i: usize| (i..=c.len()).find(|k| !blank(*k)).unwrap_or(i);
    let solid = |i: usize| c.get(i).is_some_and(|x| !is_js_space(*x));
    (0..c.len()).any(|i| {
        let gh =
            at(i, "gh") && c.get(i + 2).is_some_and(|x| "pousr".contains(*x)) && at(i + 3, "_");
        (at(i, "sk-") || at(i, "sk_")) && word(i + 3)
            || gh && word(i + 4)
            || at(i, "github_pat_") && word(i + 11)
            || at(i, "bearer") && blank(i + 6) && solid(skip(i + 6))
            || [
                "password", "token", "secret", "apikey", "api_key", "api-key",
            ]
            .iter()
            .any(|key| {
                let k = skip(i + key.len());
                at(i, key) && matches!(c.get(k), Some('=' | ':')) && solid(skip(k + 1))
            })
    })
}

pub fn read_recorded_sandbox(
    _data_dir: &std::path::Path,
    _record_file: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
    recorded_sandbox::read(_data_dir, _record_file)
}

pub fn write_recorded_sandbox(
    _record_file: &std::path::Path,
    _record: &crate::core_locations::PointerRecord,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    recorded_sandbox::write(_record_file, _record)
}

#[path = "setup_recorded_sandbox.rs"]
mod recorded_sandbox;
