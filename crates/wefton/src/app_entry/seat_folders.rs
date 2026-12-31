//! Skill folders on this host, for the command and for a turn.
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_host_state::skill_folder::{self, MAIN_FILE, SkillFile};
use wefton_skill_rules::format::{SkillResource, SkillTree};
use wefton_skills::SkillFolders;

pub struct HostSkillFolders {
    data_dir: PathBuf,
}

impl HostSkillFolders {
    pub fn with_data_dir(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
        }
    }
}

/// Only Linux has a sandbox that mounts them; elsewhere the pack names none.
pub fn for_turns(data_dir: &Path) -> Option<std::sync::Arc<dyn SkillFolders>> {
    if cfg!(target_os = "linux") {
        Some(std::sync::Arc::new(HostSkillFolders::with_data_dir(
            data_dir,
        )))
    } else {
        None
    }
}

/// The protected list holds for a skill as for every file an agent sees.
/// `skill add` runs this before approval, and every turn-time read runs
/// it again, so a folder the person's list names after approval is
/// refused when the turn starts.
#[cfg(target_os = "linux")]
pub(crate) fn not_protected(folder: &Path, data: &Path) -> Result<(), WeftonError> {
    if wefton_isolation_backends::home_view::skill_folder_allowed(folder, data) {
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::Forbidden,
        message: format!(
            "'{}' is on the protected list (a program's sign-in folder, for example); copy the skill to another folder and add that / 「{}」在保護清單內（例如某個程式的登入資料夾）；請把技能複製到別的資料夾再加入",
            display_path(&folder.to_string_lossy()),
            display_path(&folder.to_string_lossy())
        ),
        details: [(
            "reason".into(),
            JsonValue::String(wefton_skills::PROTECTED_REASON.into()),
        )]
        .into(),
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn not_protected(_: &Path, _: &Path) -> Result<(), WeftonError> {
    Ok(())
}

/// Make a path safe to show in one terminal line without changing the path used.
#[cfg(target_os = "linux")]
pub(crate) fn display_path(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
    }
    shown
}

impl SkillFolders for HostSkillFolders {
    fn read(&self, folder: &Path) -> Result<SkillTree, WeftonError> {
        not_protected(folder, &self.data_dir)?;
        let (main, rest): (Vec<_>, Vec<_>) = skill_folder::read(folder)?
            .into_iter()
            .partition(|file| file.path == MAIN_FILE);
        let Some(main) = main.into_iter().next() else {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!(
                    "{}: a skill's folder has a SKILL.md / {}：技能資料夾必須有 SKILL.md",
                    folder.display(),
                    folder.display()
                ),
                details: [(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("skill_main_missing".into()),
                )]
                .into(),
            });
        };
        Ok(SkillTree {
            directory_name: folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            skill_md: main.bytes,
            resources: rest
                .into_iter()
                .map(|file| SkillResource {
                    relative_path: file.path,
                    content: file.bytes,
                    executable: file.executable,
                })
                .collect(),
            source_revision: String::new(),
        })
    }

    fn place(
        &self,
        seat: &Path,
        skills: &mut dyn Iterator<Item = SkillTree>,
    ) -> Result<(), WeftonError> {
        let skills = skills.map(|tree| {
            let main = SkillFile {
                path: MAIN_FILE.into(),
                bytes: tree.skill_md,
                executable: false,
            };
            let rest = tree.resources.into_iter().map(|file| SkillFile {
                path: file.relative_path,
                bytes: file.content,
                executable: file.executable,
            });
            (
                tree.directory_name,
                std::iter::once(main).chain(rest).collect(),
            )
        });
        skill_folder::place(seat, skills)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod safelib_tests {
    use super::*;

    /// The turn-time read runs the same protection check as
    /// `skill add`, so a folder the person's list names after approval is
    /// refused when the turn starts.
    #[test]
    fn read_refuses_newly_red_listed_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("skill");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            "---\nname: s\ndescription: d\n---\n# s\n",
        )
        .unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::write(data.join("red-list.txt"), format!("{}\n", folder.display())).unwrap();
        let folders = HostSkillFolders::with_data_dir(&data);
        let error = folders.read(&folder).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                wefton_skills::PROTECTED_REASON.into()
            )),
            "{error:?}"
        );
    }
}
