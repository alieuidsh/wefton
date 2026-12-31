//! The row of an approved skill. It is version and approval in one: the folder,
//! the hash of everything in it, and who approved it for whom.
use std::collections::BTreeMap;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_skill_rules::format::{SkillTree, normalize, version_hash};
use wefton_state_ports::audit::sanitize_audit_event;
use wefton_state_ports::leader_inbox::{Notice, enqueue};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

const SKILLS: &str = "skills";
/// The hash of the changed folder that the leader has heard about.
const TOLD: &str = "toldHash";
const MAX_SKILLS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub id: String,
    pub description: String,
    pub folder: String,
    pub hash: String,
    /// The one role that gets it; none means every role.
    pub role: Option<String>,
    pub by: String,
    pub at_ms: u64,
}

/// The refusal reason when a turn-time read finds the skill folder on
/// the protected list. The skill reads as changed, never as silently
/// missing, so the leader re-approves (or moves) it with eyes open.
pub const PROTECTED_REASON: &str = "skill_folder_protected";

/// The recorded stand-in for a protected folder: non-empty, so the
/// skill reads as changed, and never a real content hash.
const PROTECTED_MARKER: &str = "protected";

/// Skill folders on the host.
pub trait SkillFolders: Send + Sync {
    /// Everything in a skill's folder, read once.
    fn read(&self, folder: &Path) -> Result<SkillTree, WeftonError>;
    /// Consume one verified tree at a time. A full project can hold 2 GiB.
    fn place(
        &self,
        seat: &Path,
        skills: &mut dyn Iterator<Item = SkillTree>,
    ) -> Result<(), WeftonError>;

    /// Try both folders even if the first clear fails.
    fn clear_seat(&self, seat: &Path) -> Result<(), WeftonError> {
        let other = wefton_contracts::seat_skills::other_dir(seat);
        self.place(seat, &mut std::iter::empty())
            .and(self.place(&other, &mut std::iter::empty()))
    }
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn refuse(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &[("reason".to_string(), text(reason))].into(),
        &held_value_registry(),
    )
}

fn decode(row: &StoredRecord) -> Option<Skill> {
    let get = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    Some(Skill {
        id: row.id.clone(),
        description: get("description")?,
        folder: get("folder")?,
        hash: get("hash")?,
        role: get("role"),
        by: get("approvedBy")?,
        at_ms: match row.fields.get("approvedAtMs") {
            Some(JsonValue::Number(JsonNumber::Unsigned(ms))) => *ms,
            _ => 0,
        },
    })
}

fn obligation(
    project: &str,
    actor: &str,
    action: &str,
    skill: &Skill,
    version: u64,
) -> Result<AuditObligation, WeftonError> {
    let identity = format!("{action}:{project}:{}:{version}:{}", skill.id, skill.hash);
    let hex: String = identity.bytes().map(|b| format!("{b:02x}")).collect();
    let key = format!("audit.obligation/{hex}");
    let data = BTreeMap::from([
        ("outboxKey".to_string(), text(&key)),
        ("skill".to_string(), text(&skill.id)),
        ("folder".to_string(), text(&skill.folder)),
        ("hash".to_string(), text(&skill.hash)),
        (
            "role".to_string(),
            skill.role.as_deref().map_or(JsonValue::Null, text),
        ),
    ]);
    let event = sanitize_audit_event(
        actor,
        action,
        &text(project),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

/// Another writer between the read and the commit: look again, three times.
fn retried<T>(mut op: impl FnMut() -> Result<T, WeftonError>) -> Result<T, WeftonError> {
    for _ in 0..3 {
        match op() {
            Err(error) if error.code == ErrorCode::Conflict => {}
            other => return other,
        }
    }
    op()
}

/// Approve the folder as it was read, for one project. Approving a skill of
/// the same name again replaces the row.
pub fn approve(
    store: &dyn StorePort,
    project: &str,
    folder: &Path,
    tree: &SkillTree,
    role: Option<&str>,
    actor: &str,
    at_ms: u64,
) -> Result<Skill, WeftonError> {
    let checked = normalize(
        tree,
        &wefton_skill_rules::format::embedded_field_registry()?,
    )?;
    let Some(folder) = folder
        .to_str()
        .filter(|text| folder.is_absolute() && !text.chars().any(char::is_control))
    else {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "skill_folder_invalid",
            "the skill's folder needs a full path in plain text",
            "技能資料夾需要完整的文字路徑",
        ));
    };
    let skill = Skill {
        id: checked.frontmatter.name,
        description: checked.frontmatter.description,
        folder: folder.into(),
        hash: checked.version_hash,
        role: role.map(str::to_owned),
        by: actor.into(),
        at_ms,
    };
    let mut fields = BTreeMap::from([
        ("projectId".to_string(), text(project)),
        ("description".to_string(), text(&skill.description)),
        ("folder".to_string(), text(&skill.folder)),
        ("hash".to_string(), text(&skill.hash)),
        ("approvedBy".to_string(), text(&skill.by)),
        (
            "approvedAtMs".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(at_ms)),
        ),
    ]);
    if let Some(role) = role {
        fields.insert("role".to_string(), text(role));
    }
    retried(|| {
        let current = store.get(SKILLS, &skill.id)?;
        let version = current.as_ref().map_or(0, |row| row.version);
        let change = match current {
            Some(row) => AuditedChange::Replace {
                collection: SKILLS.into(),
                record: StoredRecord {
                    fields: fields.clone(),
                    ..row
                },
            },
            None => {
                if approved(store)?.len() >= MAX_SKILLS {
                    return Err(refuse(
                        ErrorCode::LimitExceeded,
                        "skills_full",
                        "this project has 256 skills; remove some first",
                        "此專案已有 256 個技能；請先移除一些",
                    ));
                }
                AuditedChange::Insert {
                    collection: SKILLS.into(),
                    record: InsertRecord {
                        id: skill.id.clone(),
                        fields: fields.clone(),
                    },
                }
            }
        };
        store.commit_audited_at_head(
            &[change],
            &[obligation(
                project,
                actor,
                "skill.approved",
                &skill,
                version,
            )?],
        )?;
        Ok(skill.clone())
    })
}

/// The project's approved skills, by name.
pub fn approved(store: &dyn StorePort) -> Result<Vec<Skill>, WeftonError> {
    Ok(store
        .list_page(SKILLS, "", MAX_SKILLS)?
        .iter()
        .filter_map(decode)
        .collect())
}

/// Take the approval back; the folder itself stays as it is.
pub fn remove(
    store: &dyn StorePort,
    project: &str,
    id: &str,
    actor: &str,
) -> Result<Skill, WeftonError> {
    retried(|| {
        let row = store.get(SKILLS, id)?;
        let Some((version, skill)) = row.and_then(|row| Some((row.version, decode(&row)?))) else {
            let list = wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "list"])
                .flag("project", project);
            return Err(refuse(
                ErrorCode::NotFound,
                "skill_unknown",
                &format!("no approved skill '{id}'; see {list}"),
                &format!("沒有已核准的技能「{id}」；請見 {list}"),
            ));
        };
        store.commit_audited_at_head(
            &[AuditedChange::Delete {
                collection: SKILLS.into(),
                id: id.into(),
                version,
            }],
            &[obligation(
                project,
                actor,
                "skill.removed",
                &skill,
                version,
            )?],
        )?;
        Ok(skill)
    })
}

/// The skill as approved, or the hash of what lies there now ("" when it
/// cannot be read as a skill's folder any more).
pub(crate) fn read_approved(
    folders: &dyn SkillFolders,
    skill: &Skill,
) -> Result<SkillTree, String> {
    let tree = folders.read(Path::new(&skill.folder)).map_err(|error| {
        if error.details.get("reason") == Some(&JsonValue::String(PROTECTED_REASON.to_owned())) {
            return PROTECTED_MARKER.to_owned();
        }
        String::new()
    })?;
    let hash = version_hash(&tree.skill_md, &tree.resources).map_err(|_| String::new())?;
    if hash == skill.hash && tree.directory_name == skill.id {
        Ok(tree)
    } else {
        Err(hash)
    }
}

/// `approved`, `changed` or `missing`, looked up now.
pub fn state_of(folders: &dyn SkillFolders, skill: &Skill) -> &'static str {
    match read_approved(folders, skill) {
        Ok(_) => "approved",
        Err(hash) if hash.is_empty() => "missing",
        Err(_) => "changed",
    }
}

/// Tell the leader that a folder is no longer what was approved. Once per
/// change: the row remembers which content was reported, in the same commit.
pub(crate) fn tell_changed(
    store: &dyn StorePort,
    project: &str,
    skill: &Skill,
    found: &str,
    at_ms: u64,
) -> Result<(), WeftonError> {
    let seen = if found.is_empty() { "missing" } else { found };
    retried(|| {
        let Some(mut row) = store.get(SKILLS, &skill.id)? else {
            return Ok(());
        };
        // Approved again or told already.
        if decode(&row).is_none_or(|now| now.hash != skill.hash)
            || row.fields.get(TOLD) == Some(&text(seen))
        {
            return Ok(());
        }
        row.fields.insert(TOLD.into(), text(seen));
        let version = row.version;
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "add"])
            .arg(&skill.folder)
            .flag("project", project)
            .opt_flag("for", skill.role.as_deref())
            .to_string();
        let (id, folder) = (&skill.id, &skill.folder);
        let remove = wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "remove"])
            .arg(id)
            .flag("project", project);
        let notice = Notice {
            id: format!("skill-changed:{id}:{}", &seen[..seen.len().min(16)]),
            kind: "skill_changed".into(),
            agent: "system:runner".into(),
            text: format!(
                "skill_changed: {folder} is no longer what was approved as skill {id}; no agent gets it. Look at it, then approve it again: {command} ; or: {remove} / skill_changed：{folder} 與核准為技能 {id} 時的內容不同（或已不在），代理不再取得它。檢查後重新核准：{command} ；或移除：{remove}"
            ),
            at_ms,
        };
        store.commit_audited_at_head(
            &[
                AuditedChange::Replace {
                    collection: SKILLS.into(),
                    record: row,
                },
                enqueue(store, project, notice)?,
            ],
            &[obligation(
                project,
                "system:runner",
                "skill.changed",
                skill,
                version,
            )?],
        )?;
        Ok(())
    })
}

/// A worker proposes the skill in `folder`: the leader gets the command.
pub fn propose_notice(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    project_root: &Path,
    folder: &Path,
    why: &str,
    at_ms: u64,
) -> Result<(), WeftonError> {
    let key =
        wefton_foundation::sha256_hex(format!("{agent}:{}:{why}", folder.display()).as_bytes());
    let id = format!("skill-proposed:{}", &key[..16]);
    let add = |path: &Path| {
        wefton_foundation::next_command::PrintedCommand::wefton(&["skill", "add"])
            .arg(path.to_string_lossy())
            .flag("project", project)
            .to_string()
    };
    let command = add(folder);
    let why = wefton_contracts::outside_text::OutsideText::new(why).plain_for_person(
        &held_value_registry(),
        wefton_contracts::outside_text::PersonStyle::OneLine,
        200,
    );
    // Leave room in the wait preview for the instructions and the whole command.
    let message = if command.len() > 1_400
        && let Ok(relative) = folder.strip_prefix(project_root)
    {
        let command = add(&Path::new(".").join(relative));
        format!(
            "skill_proposed: {agent} proposes a skill: {why}. After the work is merged and you have read the folder, run from the project root / 等成果併入專案並讀過資料夾後，請從專案根目錄執行：{command}"
        )
    } else {
        format!(
            "skill_proposed: {agent} proposes a skill: {why}. When its work is in the project and you have read the folder, approve it: {command} / skill_proposed：{agent} 提議一個技能：{why}。等它的工作併入專案、你也看過資料夾後，用此命令核准：{command}"
        )
    };
    let notice = || Notice {
        id: id.clone(),
        kind: "skill_proposed".into(),
        agent: agent.into(),
        text: message.clone(),
        at_ms,
    };
    retried(|| {
        let (waiting, _) = wefton_state_ports::leader_inbox::peek(store, project);
        if waiting.iter().any(|notice| notice.id == id) {
            return Ok(());
        }
        store
            .commit_batch(&[enqueue(store, project, notice())?])
            .map(|_| ())
    })
}

#[cfg(test)]
mod safelib_tests {
    use super::*;

    struct ProtectedFolders;

    impl SkillFolders for ProtectedFolders {
        fn read(&self, _folder: &Path) -> Result<SkillTree, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "protected".into(),
                details: [("reason".into(), JsonValue::String(PROTECTED_REASON.into()))].into(),
            })
        }

        fn place(
            &self,
            _seat: &Path,
            _skills: &mut dyn Iterator<Item = SkillTree>,
        ) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    fn skill() -> Skill {
        Skill {
            id: "s".into(),
            description: "d".into(),
            folder: "/skills/s".into(),
            hash: "abc123".into(),
            role: None,
            by: "human:me".into(),
            at_ms: 0,
        }
    }

    /// When the turn-time read refuses a newly protected
    /// folder, the skill reads as changed (withheld until re-approved),
    /// never as silently missing.
    #[test]
    fn read_approved_reports_protected_for_turn_time_refusal() {
        assert_eq!(
            read_approved(&ProtectedFolders, &skill()),
            Err("protected".to_string())
        );
        assert_eq!(state_of(&ProtectedFolders, &skill()), "changed");
    }
}
