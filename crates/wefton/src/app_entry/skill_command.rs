//! `wefton skill add|list|remove|route`: the skills a project's agents may get.
use std::path::{Path, PathBuf};

use wefton_cli::skill_cli::SkillCommand;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_skills::{Skill, SkillFolders};
use wefton_state_ports::store::StatePorts;

use super::seat_folders::{HostSkillFolders, display_path, not_protected};

fn refuse(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// The folder a person or leader named, as the full path without links.
fn folder_of(raw: &str, data_dir: &Path) -> Result<PathBuf, WeftonError> {
    let named = Path::new(raw);
    // `<folder>/SKILL.md` means its folder.
    let named = if named.ends_with("SKILL.md") {
        named
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    } else {
        named
    };
    let folder = named.canonicalize().map_err(|_| WeftonError {
        code: ErrorCode::NotFound,
        message: format!("'{0}' does not exist / 「{0}」不存在", display_path(raw)),
        details: [(
            "reason".into(),
            JsonValue::String("skill_folder_missing".into()),
        )]
        .into(),
    })?;
    let data = data_dir.canonicalize().unwrap_or_else(|_| data_dir.into());
    if folder.starts_with(&data) || data.starts_with(&folder) {
        return Err(refuse(
            "skill_folder_in_data",
            "a skill cannot come from wefton's own data folder; keep it in the project or in a folder of your own",
            "技能不可來自 wefton 自己的資料目錄；請放在專案或你自己的資料夾",
        ));
    }
    not_protected(&folder, &data)?;
    Ok(folder)
}

fn json(skill: &Skill, state: &str) -> serde_json::Value {
    serde_json::json!({
        "name": skill.id, "description": skill.description, "folder": skill.folder,
        "hash": skill.hash, "for": skill.role, "approvedBy": skill.by,
        "approvedAtMs": skill.at_ms, "state": state,
    })
}

fn line(skill: &Skill, state: &str) -> String {
    let what = match state {
        "approved" => "approved / 已核准".to_string(),
        "missing" => "folder gone, not used / 資料夾不在，不使用".to_string(),
        _ => "changed, not used until added again / 已變更，重新加入前不使用".to_string(),
    };
    let role = skill.role.as_deref().unwrap_or("all roles");
    format!("{}  [{what}]  {role}  {}", skill.id, skill.folder)
}

/// Run one command; the caller has checked who may add and remove.
pub(crate) fn run(
    state: &dyn StatePorts,
    data_dir: &Path,
    command: &SkillCommand,
    actor: &str,
) -> Result<Vec<String>, WeftonError> {
    let folders = HostSkillFolders::with_data_dir(data_dir);
    match command {
        SkillCommand::Add(args) => {
            let store = state.project_store(&args.project)?;
            let folder = folder_of(&args.folder, data_dir)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |at| at.as_millis() as u64);
            let tree = folders.read(&folder)?;
            let skill = wefton_skills::approve(
                store,
                &args.project,
                &folder,
                &tree,
                args.role.as_deref(),
                actor,
                now,
            )?;
            if args.json {
                return Ok(vec![json(&skill, "approved").to_string()]);
            }
            // One line before the approval when the skill brings something
            // that runs: a hook or an executable file, by name.
            let mut lines = Vec::new();
            if let Some(brings) = brings_line(&tree.resources) {
                lines.push(brings);
            }
            lines.push(line(&skill, "approved"));
            lines.push(format!(
                "{} files, approved as they are now; agents get it from their next turn on. After a change add it again. / 共 {} 個檔案，以目前內容核准；代理下一回合起取得。內容變更後請重新加入。",
                tree.resources.len() + 1,
                tree.resources.len() + 1
            ));
            Ok(lines)
        }
        SkillCommand::Remove(args) => {
            let store = state.project_store(&args.project)?;
            let skill = wefton_skills::remove(store, &args.project, &args.id, actor)?;
            if args.json {
                return Ok(vec![json(&skill, "removed").to_string()]);
            }
            Ok(vec![format!(
                "removed {}; its folder stays: {} / 已移除 {}；資料夾保留",
                skill.id, skill.folder, skill.id
            )])
        }
        SkillCommand::List(args) => {
            let skills = wefton_skills::approved(state.project_store(&args.project)?)?;
            let states = skills
                .iter()
                .map(|skill| (skill, wefton_skills::state_of(&folders, skill)));
            if args.json {
                let rows: Vec<_> = states.map(|(skill, state)| json(skill, state)).collect();
                return Ok(vec![serde_json::json!({ "skills": rows }).to_string()]);
            }
            if skills.is_empty() {
                return Ok(vec![nothing(&args.project)]);
            }
            Ok(states.map(|(skill, state)| line(skill, state)).collect())
        }
        SkillCommand::Route(args) => {
            let skills = wefton_skills::approved(state.project_store(&args.project)?)?;
            let hits: Vec<_> = wefton_skills::search(&skills, &args.task)
                .into_iter()
                .filter(|hit| wefton_skills::state_of(&folders, &hit.skill) == "approved")
                .take(args.top)
                .collect();
            if args.json {
                let rows: Vec<_> = hits
                    .iter()
                    .map(|hit| serde_json::json!({ "skill": json(&hit.skill, "approved"), "why": hit.why }))
                    .collect();
                return Ok(vec![serde_json::json!({ "matches": rows }).to_string()]);
            }
            if skills.is_empty() {
                return Ok(vec![nothing(&args.project)]);
            }
            let found: Vec<String> = hits.iter().map(|hit| hit.line(&hit.skill.folder)).collect();
            if found.is_empty() {
                return Ok(vec![
                    "no skill shares a word with this task / 沒有技能與此任務有共同的字詞".into(),
                ]);
            }
            Ok(found)
        }
    }
}

/// One line naming what the skill brings that runs: hooks (`hooks/`) and
/// executable files, by name. Nothing when it brings neither.
fn brings_line(resources: &[wefton_skill_rules::format::SkillResource]) -> Option<String> {
    let mut hooks = Vec::new();
    let mut executables = Vec::new();
    for resource in resources {
        let name = display_path(&resource.relative_path);
        if resource.relative_path.starts_with("hooks/") {
            hooks.push(name);
        } else if resource.executable {
            executables.push(name);
        }
    }
    if hooks.is_empty() && executables.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut han = Vec::new();
    if !hooks.is_empty() {
        parts.push(format!("hook {}", hooks.join(", ")));
        han.push(format!("hook {}", hooks.join("、")));
    }
    if !executables.is_empty() {
        parts.push(format!("executable {}", executables.join(", ")));
        han.push(format!("可執行檔 {}", executables.join("、")));
    }
    Some(format!(
        "brings {} / 帶來 {}",
        parts.join(" and "),
        han.join("和")
    ))
}

fn nothing(project: &str) -> String {
    let add = wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "add"])
        .raw("<folder>")
        .flag("project", project);
    let add_zh = wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "add"])
        .raw("<資料夾>")
        .flag("project", project);
    format!(
        "project {project} has no skills; add one: {add} / 專案 {project} 沒有技能；加入：{add_zh}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource(path: &str, executable: bool) -> wefton_skill_rules::format::SkillResource {
        wefton_skill_rules::format::SkillResource {
            relative_path: path.to_string(),
            content: Vec::new(),
            executable,
        }
    }

    // Skill add names a hook or an executable file.
    #[test]
    fn brings_line_names_hooks_and_executables() {
        assert_eq!(brings_line(&[]), None);
        assert_eq!(
            brings_line(&[resource("notes.md", false)]),
            None,
            "plain files stay silent"
        );
        let line = brings_line(&[
            resource("hooks/setup.sh", true),
            resource("bin/run", true),
            resource("notes.md", false),
        ])
        .expect("a line");
        assert!(
            line.contains("hooks/setup.sh") && line.contains("bin/run"),
            "by name: {line}"
        );
        assert!(
            line.contains("hook ") && line.contains("executable "),
            "both kinds: {line}"
        );
        assert_eq!(line.lines().count(), 1, "one line: {line}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn skill_folder_refuses_external_red_listed_and_home_secrets_but_allows_clean_tmp() {
        let data = tempfile::tempdir().unwrap();
        let ext = tempfile::tempdir().unwrap();
        std::fs::write(
            ext.path().join("SKILL.md"),
            "---\nname: ext\ndescription: d\n---\nbody\n",
        )
        .unwrap();
        std::fs::write(
            data.path().join("red-list.txt"),
            format!("{}\n", ext.path().display()),
        )
        .unwrap();
        let err = folder_of(ext.path().to_str().unwrap(), data.path()).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("skill_folder_protected".into())),
            "external red-listed skill must be refused: {err:?}"
        );

        let clean = tempfile::tempdir().unwrap();
        std::fs::write(
            clean.path().join("SKILL.md"),
            "---\nname: clean\ndescription: d\n---\nbody\n",
        )
        .unwrap();
        assert!(
            folder_of(clean.path().to_str().unwrap(), data.path()).is_ok(),
            "clean /tmp skill must still be accepted"
        );

        if let Some(home) = std::env::home_dir() {
            let home_skill = tempfile::tempdir_in(home).unwrap();
            std::fs::write(
                home_skill.path().join("SKILL.md"),
                "---\nname: hs\ndescription: d\n---\nbody\n",
            )
            .unwrap();
            std::fs::write(home_skill.path().join(".env"), "DUMMY=1\n").unwrap();
            let err = folder_of(home_skill.path().to_str().unwrap(), data.path()).unwrap_err();
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("skill_folder_protected".into())),
                "skill folder in HOME containing .env must be refused: {err:?}"
            );
        }
    }
}
