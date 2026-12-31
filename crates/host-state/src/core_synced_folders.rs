#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedFolderFinding {
    pub folder: std::path::PathBuf,
    pub root: std::path::PathBuf,
    pub tool: String,
}

pub fn resolved_folder(
    _target: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    use std::path::{Component, PathBuf};

    let absolute = if _target.is_absolute() {
        _target.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| crate::fs_identity::io_error(&error))?
            .join(_target)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut current = normalized.as_path();
    let mut tail = Vec::new();
    loop {
        match std::fs::canonicalize(current) {
            Ok(mut resolved) => {
                for component in tail.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                match (current.file_name(), current.parent()) {
                    (Some(name), Some(parent)) => {
                        tail.push(name);
                        current = parent;
                    }
                    _ => return Ok(normalized),
                }
            }
            Err(error) => return Err(crate::fs_identity::io_error(&error)),
        }
    }
}

pub fn find_synced_folder(
    _target: &std::path::Path,
) -> Result<
    Option<crate::core_synced_folders::SyncedFolderFinding>,
    wefton_foundation::core_error::WeftonError,
> {
    #[allow(deprecated)]
    let home = std::env::home_dir();
    let platform = if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    };
    find_synced_folder_in(
        _target,
        home.as_deref(),
        &|key| std::env::var(key).ok(),
        platform,
    )
}
fn find_synced_folder_in(
    target: &std::path::Path,
    home: Option<&std::path::Path>,
    env: &dyn Fn(&str) -> Option<String>,
    platform: &str,
) -> Result<Option<SyncedFolderFinding>, wefton_foundation::core_error::WeftonError> {
    find_synced_folder_with_volume(
        target,
        home,
        env,
        platform,
        std::path::Path::new("/Volumes/GoogleDrive"),
        &std::path::Path::exists,
    )
}

fn find_synced_folder_with_volume(
    target: &std::path::Path,
    home: Option<&std::path::Path>,
    env: &dyn Fn(&str) -> Option<String>,
    platform: &str,
    volume: &std::path::Path,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Result<Option<SyncedFolderFinding>, wefton_foundation::core_error::WeftonError> {
    use serde_json::Value;
    use std::path::{Path, PathBuf};
    if target.as_os_str().is_empty() {
        return Ok(None);
    }
    let full = resolved_folder(target)?;
    let mut homes = Vec::new();
    for value in [env("HOME"), env("USERPROFILE")].into_iter().flatten() {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() && !homes.contains(&path) {
            homes.push(path);
        }
    }
    if let Some(home) = home.filter(|home| !home.as_os_str().is_empty())
        && !homes.iter().any(|item| item == home)
    {
        homes.push(home.to_path_buf());
    }
    let mut roots: Vec<(PathBuf, &str)> = Vec::new();
    for (tool, home_roots) in [
        ("OneDrive", &["OneDrive", "onedrive"][..]),
        ("Dropbox", &["Dropbox"][..]),
        (
            "Google Drive",
            &["Google Drive", "My Drive", "GoogleDrive"][..],
        ),
        ("iCloud", &["iCloudDrive", "iCloud Drive"][..]),
    ] {
        if tool == "OneDrive" {
            for key in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
                if let Some(value) = env(key) {
                    add_root(&mut roots, PathBuf::from(value), tool);
                }
            }
        }
        if tool == "Google Drive"
            && platform == "darwin"
            && let Some(root) = google_volume_root(volume, exists)
        {
            add_root(&mut roots, root, tool);
        }
        for home in &homes {
            roots.extend(home_roots.iter().filter_map(|root| {
                let root = home.join(root);
                root.is_absolute().then_some((root, tool))
            }));
            if tool == "iCloud" && platform == "darwin" {
                add_root(&mut roots, home.join("Library/Mobile Documents"), tool);
            }
            if let Ok(entries) = std::fs::read_dir(home) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if matches_home_pattern(&name, tool, platform) {
                        add_root(&mut roots, entry.path(), tool);
                    }
                }
            }
        }
        if tool == "Dropbox" {
            let mut metadata: Vec<PathBuf> = homes
                .iter()
                .map(|home| home.join(".dropbox/info.json"))
                .collect();
            for key in ["APPDATA", "LOCALAPPDATA"] {
                if let Some(value) = env(key).filter(|value| !value.is_empty()) {
                    metadata.push(Path::new(&value).join("Dropbox/info.json"));
                }
            }
            if platform == "win32" {
                for home in &homes {
                    for folder in ["Roaming", "Local"] {
                        metadata.push(home.join("AppData").join(folder).join("Dropbox/info.json"));
                    }
                }
            }
            for file in metadata {
                if let Ok(data) = std::fs::read(file)
                    && let Ok(value) = serde_json::from_slice::<Value>(&data)
                {
                    let accounts = match value {
                        Value::Object(_) => ordered_object_values(&data),
                        Value::Array(items) => items,
                        _ => Vec::new(),
                    };
                    for account in accounts {
                        if let Some(path) = account.get("path").and_then(|value| value.as_str()) {
                            add_root(&mut roots, PathBuf::from(path), tool);
                        }
                    }
                }
            }
        }
    }
    if platform == "darwin" {
        for home in &homes {
            let directory = home.join("Library/CloudStorage");
            if let Ok(entries) = std::fs::read_dir(&directory) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    let tool = if name.starts_with("onedrive-") {
                        "OneDrive"
                    } else if name.starts_with("dropbox") {
                        "Dropbox"
                    } else if name.starts_with("googledrive-") || name.starts_with("google drive") {
                        "Google Drive"
                    } else if name.starts_with("icloud") {
                        "iCloud"
                    } else {
                        "macOS File Provider"
                    };
                    add_root(&mut roots, entry.path(), tool);
                }
            }
            add_root(&mut roots, directory, "macOS File Provider");
        }
    }
    for (root, tool) in roots {
        let resolved = resolved_folder(&root)?;
        let inside = if platform == "linux" {
            full.starts_with(&resolved)
        } else {
            let folded_full = PathBuf::from(full.to_string_lossy().to_lowercase());
            let folded_root = PathBuf::from(resolved.to_string_lossy().to_lowercase());
            folded_full.starts_with(folded_root)
        };
        if inside {
            return Ok(Some(SyncedFolderFinding {
                folder: full,
                root,
                tool: tool.to_string(),
            }));
        }
    }
    Ok(None)
}
fn google_volume_root(
    volume: &std::path::Path,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    exists(volume).then(|| volume.to_path_buf())
}
fn ordered_object_values(data: &[u8]) -> Vec<serde_json::Value> {
    let mut position = 0;
    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
    while position < data.len() {
        match data[position] {
            b'{' | b',' | b' ' | b'\t' | b'\r' | b'\n' => position += 1,
            b'}' => break,
            _ => {
                let mut key_stream =
                    serde_json::Deserializer::from_slice(&data[position..]).into_iter::<String>();
                let Some(Ok(key)) = key_stream.next() else {
                    return Vec::new();
                };
                position += key_stream.byte_offset();
                while position < data.len() && data[position].is_ascii_whitespace() {
                    position += 1;
                }
                if data.get(position) != Some(&b':') {
                    return Vec::new();
                }
                position += 1;
                let mut value_stream = serde_json::Deserializer::from_slice(&data[position..])
                    .into_iter::<serde_json::Value>();
                let Some(Ok(value)) = value_stream.next() else {
                    return Vec::new();
                };
                position += value_stream.byte_offset();
                if let Some((_, old)) = entries.iter_mut().find(|(name, _)| name == &key) {
                    *old = value;
                } else {
                    entries.push((key, value));
                }
            }
        }
    }
    entries.into_iter().map(|(_, value)| value).collect()
}
fn add_root(
    roots: &mut Vec<(std::path::PathBuf, &'static str)>,
    root: std::path::PathBuf,
    tool: &'static str,
) {
    if root.is_absolute() {
        roots.push((root, tool));
    }
}
fn matches_home_pattern(name: &str, tool: &str, platform: &str) -> bool {
    let name = if platform == "linux" {
        name.to_string()
    } else {
        name.to_lowercase()
    };
    let prefix = match (tool, platform == "linux") {
        ("OneDrive", true) => "OneDrive - ",
        ("OneDrive", false) => "onedrive - ",
        ("Dropbox", true) => "Dropbox (",
        ("Dropbox", false) => "dropbox (",
        _ => return false,
    };
    let Some(mut suffix) = name.strip_prefix(prefix) else {
        return false;
    };
    if tool == "Dropbox" {
        suffix = match suffix.strip_suffix(')') {
            Some(inner) => inner,
            None => return false,
        };
    }
    !suffix.is_empty()
        && !suffix.starts_with(char::is_whitespace)
        && !suffix.ends_with(char::is_whitespace)
        && !suffix.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}
pub fn synced_refusal_message(
    _finding: &crate::core_synced_folders::SyncedFolderFinding,
    _locale: &str,
) -> String {
    let locale = _locale.split('.').next().unwrap_or("").replace('_', "-");
    let template = match locale.as_str() {
        "zh-TW" => {
            "{folder} 位於 {tool} 同步資料夾內。同步工具可能在 wefton 執行時更改、鎖定或還原檔案，導致專案、工作樹或資料狀態損毀。使用 wefton 前，請先移到同步資料夾以外的本機資料夾。"
        }
        _ => {
            "{folder} is inside {tool}, a syncing folder. Sync tools can change, lock or revert files while wefton runs and corrupt project, worktree or data state. Move it to a local folder outside syncing folders before using wefton."
        }
    };
    template
        .replace("{folder}", &_finding.folder.to_string_lossy())
        .replace("{tool}", &_finding.tool)
}
pub fn assert_local_folder(
    _folder: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let finding = find_synced_folder(_folder)?;
    let locale = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LC_MESSAGES"))
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_else(|_| "en".to_string());
    refuse_finding(finding, &locale)
}
fn refuse_finding(
    finding: Option<SyncedFolderFinding>,
    locale: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if let Some(finding) = finding {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: synced_refusal_message(&finding, locale),
            details: [
                ("reason", "synced_folder".to_string()),
                ("folder", finding.folder.to_string_lossy().into_owned()),
                ("root", finding.root.to_string_lossy().into_owned()),
                ("tool", finding.tool),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_string(), JsonValue::String(value)))
            .collect(),
        });
    }
    Ok(())
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedFolderGuard;
impl wefton_state_ports::filesystem::LocalFolderGuard for SyncedFolderGuard {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        assert_local_folder(_folder)
    }
}
#[cfg(all(test, target_os = "windows"))]
mod public_platform_tests {
    #[test]
    fn public_discovery_uses_default_root() -> Result<(), Box<dyn std::error::Error>> {
        if let Some(home) = std::env::var_os("C5_FAKE_HOME") {
            let home = std::path::PathBuf::from(home);
            let root = home.join("Dropbox");
            let folder = root.join("wefton-test-project");
            assert_eq!(
                super::find_synced_folder(&folder),
                Ok(Some(super::SyncedFolderFinding {
                    folder: super::resolved_folder(&folder)
                        .map_err(|error| format!("{error:?}"))?,
                    root,
                    tool: "Dropbox".to_string(),
                }))
            );
            assert_eq!(super::find_synced_folder(&home.join("ordinary")), Ok(None));
            return Ok(());
        }
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args([
                "--exact",
                "public_platform_tests::public_discovery_uses_default_root",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("C5_FAKE_HOME", &home);
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        let mut child = ChildGuard(command.spawn()?);
        assert_eq!(child.0.wait()?.code(), Some(0));
        Ok(())
    }
}
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{SyncedFolderFinding, find_synced_folder_in};
    use std::path::PathBuf;
    #[test]
    fn all_roots_metadata_and_platform_paths() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let custom = home.join("custom");
        let env = |key: &str| match key {
            "OneDriveCommercial" => Some(custom.to_string_lossy().into_owned()),
            _ => None,
        };
        for (path, tool) in [
            (home.join("OneDrive"), "OneDrive"),
            (home.join("onedrive"), "OneDrive"),
            (custom.clone(), "OneDrive"),
            (home.join("Dropbox"), "Dropbox"),
            (home.join("Google Drive"), "Google Drive"),
            (home.join("My Drive"), "Google Drive"),
            (home.join("GoogleDrive"), "Google Drive"),
            (home.join("iCloudDrive"), "iCloud"),
            (home.join("iCloud Drive"), "iCloud"),
        ] {
            let folder = path.join("project");
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &env, "linux"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root: path,
                    tool: tool.to_string(),
                })),
            );
        }
        assert_eq!(
            find_synced_folder_in(&home.join("Dropbox-backup"), Some(&home), &env, "linux"),
            Ok(None),
        );
        std::fs::create_dir(home.join(".dropbox"))?;
        std::fs::write(
            home.join(".dropbox/info.json"),
            r#"{"personal":{"path":"/custom/files"}}"#,
        )?;
        let root = PathBuf::from("/custom/files");
        let provider = home.join("Library/CloudStorage/GoogleDrive-account");
        std::fs::create_dir_all(&provider)?;
        for (folder, root, tool, platform) in [
            (root.join("project"), root, "Dropbox", "linux"),
            (provider.join("project"), provider, "Google Drive", "darwin"),
            (
                home.join("DROPBOX/project"),
                home.join("Dropbox"),
                "Dropbox",
                "win32",
            ),
        ] {
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &env, platform),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root,
                    tool: tool.to_string(),
                })),
            );
        }
        Ok(())
    }
    #[test]
    fn injected_environment_and_home_patterns() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        for key in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
            let root = home.join(format!("env-{key}"));
            let env = |name: &str| (name == key).then(|| root.to_string_lossy().into_owned());
            let folder = root.join("project");
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &env, "win32"),
                Ok(Some(SyncedFolderFinding {
                    folder: folder.clone(),
                    root: root.clone(),
                    tool: "OneDrive".to_string(),
                }))
            );
        }
        for key in ["HOME", "USERPROFILE"] {
            let root = home.join(format!("home-{key}"));
            let env = |name: &str| (name == key).then(|| root.to_string_lossy().into_owned());
            let folder = root.join("Dropbox/project");
            assert_eq!(
                find_synced_folder_in(&folder, None, &env, "win32"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root: root.join("Dropbox"),
                    tool: "Dropbox".to_string(),
                }))
            );
        }
        for (name, tool) in [
            ("OneDrive - Work", "OneDrive"),
            ("Dropbox (Work)", "Dropbox"),
        ] {
            let root = home.join(name);
            std::fs::create_dir(&root)?;
            let folder = root.join("project");
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &|_| None, "linux"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root,
                    tool: tool.to_string(),
                }))
            );
        }
        for name in ["OneDrive - Work\nTeam", "Dropbox (Work\nTeam)"] {
            std::fs::create_dir(home.join(name))?;
            assert_eq!(
                find_synced_folder_in(&home.join(name), Some(&home), &|_| None, "linux"),
                Ok(None)
            );
        }
        for separator in ['\n', '\r', '\u{2028}', '\u{2029}'] {
            assert!(!super::matches_home_pattern(
                &format!("OneDrive - Work{separator}Team"),
                "OneDrive",
                "linux"
            ));
            assert!(!super::matches_home_pattern(
                &format!("Dropbox (Work{separator}Team)"),
                "Dropbox",
                "linux"
            ));
        }
        Ok(())
    }
    #[test]
    fn metadata_sources_and_account_order() -> Result<(), Box<dyn std::error::Error>> {
        for source in ["APPDATA", "LOCALAPPDATA", "Roaming", "Local"] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().canonicalize()?;
            let base = match source {
                "Roaming" | "Local" => home.join("AppData").join(source),
                _ => home.join(source),
            };
            std::fs::create_dir_all(base.join("Dropbox"))?;
            let root = home.join("custom");
            let nested = root.join("nested");

            let data = format!(
                "{{\"personal\":{{\"path\":{}}},\"business\":{{\"path\":{}}}}}",
                serde_json::to_string(&root.to_string_lossy())?,
                serde_json::to_string(&nested.to_string_lossy())?
            );
            std::fs::write(base.join("Dropbox/info.json"), data)?;
            let env = |key: &str| (key == source).then(|| base.to_string_lossy().into_owned());
            let folder = nested.join("project");
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &env, "win32"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root,
                    tool: "Dropbox".to_string(),
                }))
            );
        }
        Ok(())
    }
    #[test]
    fn macos_roots_providers_and_absence() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let cloud = home.join("Library/CloudStorage");
        for (name, tool) in [
            ("OneDrive-account", "OneDrive"),
            ("Dropbox-account", "Dropbox"),
            ("GoogleDrive-account", "Google Drive"),
            ("Google Drive account", "Google Drive"),
            ("iCloud-account", "iCloud"),
            ("Other-provider", "macOS File Provider"),
        ] {
            let root = cloud.join(name);
            std::fs::create_dir_all(&root)?;
            let folder = root.join("project");
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &|_| None, "darwin"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root,
                    tool: tool.to_string(),
                }))
            );
        }
        for (root, tool) in [
            (home.join("Library/Mobile Documents"), "iCloud"),
            (cloud.join("missing-provider"), "macOS File Provider"),
        ] {
            let folder = root.join("project");
            let expected_root = if tool == "macOS File Provider" {
                &cloud
            } else {
                &root
            };
            assert_eq!(
                find_synced_folder_in(&folder, Some(&home), &|_| None, "darwin"),
                Ok(Some(SyncedFolderFinding {
                    folder,
                    root: expected_root.clone(),
                    tool: tool.to_string(),
                }))
            );
        }
        for platform in ["win32", "darwin"] {
            assert_eq!(
                find_synced_folder_in(&home.join("ordinary"), Some(&home), &|_| None, platform,),
                Ok(None)
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod volume_tests {
    use super::{
        SyncedFolderFinding, find_synced_folder_with_volume, google_volume_root, resolved_folder,
    };

    #[test]
    fn macos_google_volume_present_and_absent() -> Result<(), Box<dyn std::error::Error>> {
        let volume = std::path::Path::new("/Volumes/GoogleDrive");
        assert_eq!(
            google_volume_root(volume, &|path| path == volume),
            Some(volume.into())
        );
        assert_eq!(google_volume_root(volume, &|_| false), None);
        let root = std::env::temp_dir().join("wefton-c5-fake-google-volume");
        let folder = root.join("project");
        let resolved = resolved_folder(&folder).map_err(|error| format!("{error:?}"))?;
        let exists = |path: &std::path::Path| path == root;
        assert_eq!(
            find_synced_folder_with_volume(&folder, None, &|_| None, "darwin", &root, &exists),
            Ok(Some(SyncedFolderFinding {
                folder: resolved,
                root: root.clone(),
                tool: "Google Drive".to_string(),
            }))
        );
        assert_eq!(
            find_synced_folder_with_volume(&folder, None, &|_| None, "darwin", &root, &|_| false),
            Ok(None)
        );
        Ok(())
    }
}
