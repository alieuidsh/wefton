//! A skill's folder: read whole into memory, and written into a seat's folder.
//! What was hashed is what the agent gets: nothing is read twice.
use std::io::Read;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const MAX_FILES: usize = 512;
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 8;
pub const MAIN_FILE: &str = "SKILL.md";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    /// Relative to the skill's folder, with `/`.
    pub path: String,
    pub bytes: Vec<u8>,
    pub executable: bool,
}

fn refuse(reason: &str, at: &Path, en: &str, zh: &str) -> WeftonError {
    let code = if reason == "skill_folder_too_large" {
        ErrorCode::LimitExceeded
    } else {
        ErrorCode::InvalidInput
    };
    WeftonError {
        code,
        message: wefton_foundation::redact::scrub_secrets(
            &format!("{}: {en} / {}：{zh}", at.display(), at.display()),
            &wefton_foundation::redact::held_value_registry(),
        ),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn unreadable(at: &Path) -> WeftonError {
    refuse(
        "skill_folder_unreadable",
        at,
        "the skill's folder cannot be read",
        "無法讀取技能資料夾",
    )
}

fn too_large(at: &Path) -> WeftonError {
    refuse(
        "skill_folder_too_large",
        at,
        "a skill has at most 512 files, 8 levels and 8 MiB",
        "技能最多 512 個檔案、8 層、8 MiB",
    )
}

/// Every file below `folder`, sorted by path; `.git` is not part of a skill.
/// Links and special files are refused: what they lead to can change unseen.
pub fn read(folder: &Path) -> Result<Vec<SkillFile>, WeftonError> {
    let root = std::fs::symlink_metadata(folder).map_err(|_| unreadable(folder))?;
    if !root.is_dir() {
        return Err(not_plain(folder));
    }
    let mut files = Vec::new();
    let mut left = MAX_BYTES;
    let mut queue = vec![(folder.to_path_buf(), String::new(), 1usize)];
    let mut seen = 0usize;
    while let Some((dir, prefix, depth)) = queue.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|_| unreadable(&dir))? {
            let entry = entry.map_err(|_| unreadable(&dir))?;
            let path = entry.path();
            seen += 1;
            if seen > MAX_FILES * 2 {
                return Err(too_large(folder));
            }
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let Some(name) = name.to_str() else {
                return Err(unreadable(&path));
            };
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type().map_err(|_| unreadable(&path))?;
            if kind.is_dir() {
                if depth == MAX_DEPTH {
                    return Err(too_large(folder));
                }
                queue.push((path, format!("{relative}/"), depth + 1));
            } else if kind.is_file() {
                if files.len() == MAX_FILES {
                    return Err(too_large(folder));
                }
                let file = read_file(&path, relative, left)?;
                left -= file.bytes.len() as u64;
                files.push(file);
            } else {
                return Err(not_plain(&path));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn not_plain(at: &Path) -> WeftonError {
    refuse(
        "skill_folder_link",
        at,
        "a skill holds plain files and folders only; put a copy here instead of the link",
        "技能只能包含一般檔案與資料夾；請放入副本而不是連結",
    )
}

fn read_file(path: &Path, relative: String, left: u64) -> Result<SkillFile, WeftonError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A link or a pipe put there since the listing is not followed.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| unreadable(path))?;
    let meta = file.metadata().map_err(|_| unreadable(path))?;
    if !meta.is_file() {
        return Err(not_plain(path));
    }
    // A second name of the file lets it change from outside the folder.
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
        return Err(not_plain(path));
    }
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    let mut bytes = Vec::new();
    file.take(left + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable(path))?;
    if bytes.len() as u64 > left {
        return Err(too_large(path));
    }
    Ok(SkillFile {
        path: relative,
        bytes,
        executable,
    })
}

/// Make `seat` hold exactly `skills` (name and files). The folder itself
/// stays: a sandbox may have it mounted. A failure leaves it empty.
pub fn place(
    seat: &Path,
    skills: impl IntoIterator<Item = (String, Vec<SkillFile>)>,
) -> Result<(), WeftonError> {
    let stop = |_| {
        refuse(
            "skill_seat_unwritable",
            seat,
            "the agent's skills folder cannot be written",
            "無法寫入代理的技能資料夾",
        )
    };
    std::fs::create_dir_all(seat).map_err(stop)?;
    clear(seat).map_err(stop)?;
    let written = write(seat, skills);
    if written.is_err() {
        clear(seat).map_err(stop)?;
    }
    written.map_err(stop)
}

fn clear(seat: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(seat)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn write(
    seat: &Path,
    skills: impl IntoIterator<Item = (String, Vec<SkillFile>)>,
) -> std::io::Result<()> {
    for (name, files) in skills {
        for file in files {
            let path = seat.join(&name).join(&file.path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, &file.bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if file.executable { 0o755 } else { 0o644 };
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path) -> std::path::PathBuf {
        let folder = root.join("pdf");
        std::fs::create_dir_all(folder.join("scripts/deep")).unwrap();
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        std::fs::write(folder.join(".git/HEAD"), "x").unwrap();
        std::fs::write(folder.join(MAIN_FILE), "main").unwrap();
        std::fs::write(folder.join("scripts/deep/run.sh"), "echo").unwrap();
        folder
    }

    #[test]
    fn the_whole_folder_is_read_and_placed_and_replaced() {
        let root = tempfile::tempdir().unwrap();
        let folder = skill(root.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                folder.join("scripts/deep/run.sh"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        let files = read(&folder).unwrap();
        let names: Vec<_> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(names, ["SKILL.md", "scripts/deep/run.sh"]);
        #[cfg(unix)]
        assert!(files[1].executable && !files[0].executable);
        let seat = root.path().join("seat-skills/a1");
        place(&seat, [("pdf".into(), files.clone())]).unwrap();
        assert_eq!(read(&seat.join("pdf")).unwrap(), files);
        place(&seat, [("csv".into(), files)]).unwrap();
        assert!(!seat.join("pdf").exists() && seat.join("csv/SKILL.md").is_file());
        place(&seat, []).unwrap();
        assert_eq!(std::fs::read_dir(&seat).unwrap().count(), 0);
    }

    #[test]
    fn skill_folder_failed_second_tree_clears_partial_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let files = read(&skill(root.path())).unwrap();
        let seat = root.path().join("seat.other");
        let first = ("pdf".to_string(), files);
        let broken = (
            "bad".to_string(),
            vec![SkillFile {
                path: "invalid\0name".into(),
                bytes: vec![],
                executable: false,
            }],
        );
        assert!(place(&seat, [first.clone(), broken]).is_err());
        assert!(std::fs::read_dir(&seat).unwrap().next().is_none());
        place(&seat, [first.clone()]).unwrap();
        assert_eq!(read(&seat.join("pdf")).unwrap(), first.1);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folder = skill(root.path());
        std::fs::write(root.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(root.path().join("secret"), folder.join("notes")).unwrap();
        let refused = read(&folder).unwrap_err();
        assert!(format!("{refused:?}").contains("skill_folder_link"));
    }

    #[test]
    fn a_folder_over_the_limits_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folder = skill(root.path());
        std::fs::write(folder.join("big"), vec![0u8; MAX_BYTES as usize]).unwrap();
        assert_eq!(read(&folder).unwrap_err().code, ErrorCode::LimitExceeded);
        std::fs::remove_file(folder.join("big")).unwrap();
        for n in 0..MAX_FILES {
            std::fs::write(folder.join(format!("f{n}")), "").unwrap();
        }
        assert_eq!(read(&folder).unwrap_err().code, ErrorCode::LimitExceeded);
    }
}
