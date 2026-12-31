mod copy;
pub(crate) use copy::{create_missing_target, run_packaged};
pub mod embedded;
pub mod embedded_tiers;

pub fn split_skills_dir_list(value: Option<&str>, platform: &str) -> Vec<String> {
    let separator = if platform == "win32" { ';' } else { ':' };
    value
        .unwrap_or_default()
        .split(separator)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn skill_targets(
    home: &std::path::Path,
    skills_dir_override: Option<&str>,
    platform: &str,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    working_directory: &dyn wefton_execution_ports::clock::WorkingDirectoryPort,
) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
    use std::path::{Component, Path, PathBuf};
    let entries = split_skills_dir_list(skills_dir_override, platform);
    if !entries.is_empty() {
        let cwd = working_directory.working_directory()?;
        let mut targets = Vec::new();
        for entry in entries {
            let path = cwd.join(entry);
            let mut normalized = PathBuf::new();
            for component in path.components() {
                match component {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        normalized.pop();
                    }
                    other => normalized.push(other.as_os_str()),
                }
            }
            if !targets.contains(&normalized) {
                targets.push(normalized);
            }
        }
        return Ok(targets);
    }
    let detected = (|| {
        use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
        let pinned = fs.checked_path(home, false).ok()?;
        pinned.check().ok()?;
        let identity = pinned.identity()?;
        if identity.kind != EntryKind::Directory {
            return None;
        }
        let boundary = fs
            .acquire(&AcquisitionRequest {
                registered_source: home.to_path_buf(),
                authorized_identity: identity,
            })
            .ok()?;
        let mut names: Vec<_> = boundary
            .list_entries_bounded(Path::new(""), 4096, 512 * 1024)
            .ok()?
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        names.sort();
        Some(
            names
                .into_iter()
                .filter_map(|name| {
                    let name = name.file_name()?;
                    let text = name.to_string_lossy();
                    if !text.starts_with('.') || text == "." || text == ".." {
                        return None;
                    }
                    let relative = Path::new(name).join("skills");
                    match boundary.stat(&relative) {
                        Ok(Some(id)) if id.kind == EntryKind::Directory => {
                            Some(home.join(relative))
                        }
                        // The agent is installed but has no skills folder yet: offer it.
                        Ok(None) if text == ".claude" || text == ".codex" => {
                            match boundary.stat(Path::new(name)) {
                                Ok(Some(id)) if id.kind == EntryKind::Directory => {
                                    Some(home.join(relative))
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                })
                .collect(),
        )
    })();
    Ok(detected.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillCopyOutcome {
    Unavailable,
    ConfirmationRequired {
        source: std::path::PathBuf,
        destination: std::path::PathBuf,
    },
    Copied {
        source: std::path::PathBuf,
        destination: std::path::PathBuf,
    },
}

pub(crate) fn copy_setup_skill_for_operation(
    target: &std::path::Path,
    confirmed: bool,
    overwrite: bool,
    targets: &[std::path::PathBuf],
    source: Option<&std::path::Path>,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<SkillCopyOutcome, wefton_foundation::core_error::WeftonError> {
    copy::run(target, confirmed, overwrite, targets, source, fs)
}
