//! The approved skills of one turn: brought into the seat before it starts,
//! gone from the disk when it has ended.
use std::path::PathBuf;
use std::sync::Arc;

use wefton_contracts::seat_skills;
use wefton_foundation::core_error::WeftonError;
use wefton_skills::SkillFolders;
use wefton_state_ports::store::StatePorts;

use crate::continuity::CONVERSATION_SKILLS;

pub(super) struct TurnSkills {
    pub project: String,
    pub role: String,
    pub brief: String,
    /// The dispatcher's choice, from the task.
    pub named: Vec<String>,
    pub task: Option<String>,
    pub top: usize,
    pub at_ms: u64,
    pub conversation: Option<Vec<String>>,
}

/// Empties the seat's skills folder when the turn is over, however it ends.
struct SeatFolder(Option<(Arc<dyn SkillFolders>, PathBuf)>);

impl Drop for SeatFolder {
    fn drop(&mut self) {
        if let Some((folders, seat)) = self.0.take()
            && let Err(error) = folders.clear_seat(&seat)
        {
            wefton_foundation::eprintln_clean!("seat_skills_not_emptied: {error:?}");
        }
    }
}

pub(crate) struct SeatSkills {
    pub(crate) lines: String,
    pub(super) ids: Vec<String>,
    folder: SeatFolder,
}

impl SeatSkills {
    pub(super) fn after_shortening(
        &self,
        coordinator: &super::SessionCoordinator,
        ready: &super::host_admission::Ready,
    ) -> Result<(String, Vec<String>), WeftonError> {
        // Keep the directory itself in place so the mounted view sees the new set.
        for_turn(coordinator, ready, &self.folder, false)
    }
}

/// Before the launch: a program may look into its skills folder only when it
/// starts, and a folder that is not there yet cannot be mounted.
pub(crate) fn before_launch(
    coordinator: &super::SessionCoordinator,
    ready: &super::host_admission::Ready,
) -> Result<SeatSkills, WeftonError> {
    let seat = seat_skills::host_dir(&coordinator._data_dir, &ready.admitted.work.agent_id);
    let folder = SeatFolder(coordinator._skill_folders.clone().zip(seat));
    let (lines, ids) = for_turn(
        coordinator,
        ready,
        &folder,
        ready.admitted.runtime_session_id.is_some(),
    )?;
    Ok(SeatSkills { lines, ids, folder })
}

fn for_turn(
    coordinator: &super::SessionCoordinator,
    ready: &super::host_admission::Ready,
    folder: &SeatFolder,
    keep_conversation: bool,
) -> Result<(String, Vec<String>), WeftonError> {
    use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
    use wefton_foundation::core_error::JsonValue;
    let work = &ready.admitted.work;
    let role = match coordinator._services.get_agent(&work.agent_id)? {
        JsonValue::Object(fields) => match fields.get("role") {
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("engineer") => {
                "worker".into()
            }
            Some(JsonValue::String(role)) => role.to_ascii_lowercase(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let limits = coordinator
        ._services
        .effective_project_limits(&work.project_id)?;
    let prompt = ready.admitted.prompt(
        coordinator._store.as_ref(),
        ready.first_prompt(),
        (!role.is_empty()).then_some(role.as_str()),
    )?;
    let rendered = prompt.render(|text| ready.with_instructions(text.into()).into_owned());
    let (named, brief, task) =
        super::role_pack::task_skill_selection(coordinator, &work.project_id, ready, &rendered)?;
    prepare(
        coordinator._store.as_ref(),
        folder,
        &work.runtime_id,
        &TurnSkills {
            project: work.project_id.clone(),
            role,
            brief,
            named,
            task,
            top: wefton_policy_rules::policy_limits::skills_link_top_k_of(&limits),
            at_ms: now_ms(coordinator),
            conversation: keep_conversation.then(|| {
                match ready
                    .snapshot
                    .as_ref()
                    .and_then(|row| row.fields.get(CONVERSATION_SKILLS))
                {
                    Some(JsonValue::Array(ids)) => ids
                        .iter()
                        .take(seat_skills::MAX)
                        .filter_map(|id| match id {
                            JsonValue::String(id) => Some(id.clone()),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                }
            }),
        },
    )
}

/// The pack's `skills` field and the guard. A turn goes on without skills
/// when the list cannot be read; a seat folder that cannot be made to hold
/// exactly this turn's skills refuses the turn.
fn prepare(
    state: &dyn StatePorts,
    folder: &SeatFolder,
    runtime: &str,
    turn: &TurnSkills,
) -> Result<(String, Vec<String>), WeftonError> {
    let none = || "none".to_string();
    let Some((folders, seat)) = &folder.0 else {
        return Ok((none(), Vec::new()));
    };
    let brought = state.project_store(&turn.project).and_then(|store| {
        use wefton_skills::Selection;
        let place = |selection: Selection<'_>| {
            wefton_skills::place_selection(
                store,
                folders.as_ref(),
                &turn.project,
                &turn.role,
                seat,
                selection,
                turn.at_ms,
            )
        };
        let mut initial = None;
        let saved = if let (None, Some(task)) = (&turn.conversation, &turn.task) {
            // For a new automatic choice let placement skip changed or missing
            // folders before counting the picks. Do the folder I/O outside the
            // project transaction. A concurrent dispatch or saved choice wins.
            if turn.named.is_empty()
                && !store
                    .get("task-skill-choices", task)?
                    .is_some_and(|row| row.fields.contains_key(&turn.role))
            {
                initial = Some(place(Selection::Brief {
                    text: &turn.brief,
                    named: &[],
                    top: turn.top,
                })?);
            }
            let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
                store,
                &turn.project,
            )?;
            Some(task_selection(
                store,
                task,
                turn,
                initial.as_ref().map(|p| p.ids.as_slice()),
            )?)
        } else {
            None
        };
        if let Some(placed) = initial
            && saved.as_deref() == Some(placed.ids.as_slice())
        {
            return Ok(placed);
        }
        let selection = match (turn.conversation.as_deref(), saved.as_deref()) {
            (Some(ids), _) => Selection::Conversation(ids),
            (None, Some(ids)) => Selection::Saved {
                text: &turn.brief,
                ids,
            },
            (None, None) => Selection::Brief {
                text: &turn.brief,
                named: &turn.named,
                top: turn.top,
            },
        };
        place(selection)
    });
    match brought {
        Ok(placed) => {
            let lines = super::host_turn::prompt_skill_text(runtime, &placed);
            Ok((lines, turn.conversation.clone().unwrap_or(placed.ids)))
        }
        Err(error) => {
            wefton_foundation::eprintln_clean!("session_skills_failed: {error:?}");
            folders.clear_seat(seat)?;
            Ok((none(), turn.conversation.clone().unwrap_or_default()))
        }
    }
}

pub(super) fn task_selection(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &str,
    turn: &TurnSkills,
    verified: Option<&[String]>,
) -> Result<Vec<String>, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let task_row = store.get("tasks", task)?.ok_or_else(|| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::NotFound,
        message: "skill selection task missing".into(),
        details: Default::default(),
    })?;
    let existing = store.get("task-skill-choices", task)?;
    if let Some(JsonValue::Array(ids)) =
        existing.as_ref().and_then(|row| row.fields.get(&turn.role))
    {
        return Ok(ids
            .iter()
            .filter_map(|id| match id {
                JsonValue::String(id) => Some(id.clone()),
                _ => None,
            })
            .collect());
    }
    let named: Vec<String> = match task_row.fields.get("skills") {
        Some(JsonValue::Array(ids)) => ids
            .iter()
            .filter_map(|id| match id {
                JsonValue::String(id) => Some(id.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let brief =
        wefton_contracts::dispatch_directives::task_brief(&task_row.fields).unwrap_or(&turn.brief);
    let chosen: Vec<String> = if named.is_empty() {
        let picks = verified
            .filter(|_| brief == turn.brief)
            .ok_or_else(|| WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "task changed during skill selection".into(),
                details: Default::default(),
            })?;
        picks.to_vec()
    } else {
        named
    };
    let ids = JsonValue::Array(chosen.iter().cloned().map(JsonValue::String).collect());
    match existing {
        Some(row) => {
            store.update("task-skill-choices", task, Some(row.version), &mut |row| {
                row.fields.insert(turn.role.clone(), ids.clone());
                Ok(None)
            })?;
        }
        None => {
            store.insert(
                "task-skill-choices",
                &wefton_state_ports::store::InsertRecord {
                    id: task.into(),
                    fields: [(turn.role.clone(), ids)].into(),
                },
            )?;
        }
    }
    Ok(chosen)
}

pub(super) fn now_ms(coordinator: &super::SessionCoordinator) -> u64 {
    coordinator
        ._clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as u64)
}

/// A settled reply that proposes a skill: the leader gets the command.
pub(super) fn tell_proposals(
    coordinator: &super::SessionCoordinator,
    turn: &wefton_contracts::turn_contract::TurnRequest,
    result: &wefton_contracts::turn_contract::TurnResult,
) {
    use wefton_feature_ports::projects::ProjectService;
    let proposed = proposals(result.reply.as_deref().unwrap_or_default());
    if proposed.is_empty() {
        return;
    }
    let told = (|| {
        let root = coordinator
            ._services
            .projects()?
            .into_iter()
            .find(|row| row.id == turn.project_id)
            .and_then(|row| row.repo);
        let Some(root) = root.as_deref().map(std::path::Path::new) else {
            return Ok(());
        };
        let store = coordinator._store.project_store(&turn.project_id)?;
        for (folder, why) in proposed {
            let Some(folder) = in_project(root, folder) else {
                continue;
            };
            wefton_skills::propose_notice(
                store,
                &turn.project_id,
                &turn.agent_id,
                root,
                &folder,
                why,
                now_ms(coordinator),
            )?;
        }
        Ok::<(), WeftonError>(())
    })();
    if let Err(error) = told {
        wefton_foundation::eprintln_clean!("skill_proposal_notice_failed: {error:?}");
    }
}

/// `Proposal: skill <folder>: <why>` lines of a reply.
pub(super) fn proposals(reply: &str) -> Vec<(&str, &str)> {
    reply
        .lines()
        .filter_map(|line| {
            let line = line.trim_start_matches(|c: char| c.is_whitespace() || "-*>".contains(c));
            let line = line.strip_prefix("PROPOSALS:").unwrap_or(line).trim_start();
            let rest = line.strip_prefix("Proposal:")?.trim_start();
            let rest = rest.strip_prefix("a ").unwrap_or(rest);
            let rest = rest.strip_prefix("skill ")?;
            let (folder, why) = rest.split_once(':')?;
            let folder = folder.trim().trim_matches('`');
            (!folder.is_empty()).then(|| (folder, why.trim()))
        })
        .take(4)
        .collect()
}

/// Where a worker's folder will be in the project: its worktree is mounted at
/// `/work` and goes away, the project stays. None for a path that leaves it.
pub(super) fn in_project(root: &std::path::Path, folder: &str) -> Option<PathBuf> {
    // Longer, or with control characters, the notice could not show the command.
    if folder.len() > 300 || folder.chars().any(char::is_control) {
        return None;
    }
    let inside = folder.strip_prefix("/work/").unwrap_or(folder);
    let inside = std::path::Path::new(inside);
    inside
        .components()
        .all(|part| {
            matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
        .then(|| root.join(inside).components().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_proposal_line_names_folder_and_reason() {
        let reply = "done\nPROPOSALS: Proposal: skill skills/pdf: tables come up often\n- Proposal: a skill `/work/tools/csv`: rows\nProposal: an MCP server x: y\nProposal: skill nothing\nTASK_REPORT t: COMPLETE";
        assert_eq!(
            proposals(reply),
            [
                ("skills/pdf", "tables come up often"),
                ("/work/tools/csv", "rows")
            ]
        );
    }

    #[test]
    fn a_proposed_folder_stays_in_the_project() {
        let root = Path::new("/srv/p");
        assert_eq!(
            in_project(root, "/work/skills/pdf"),
            Some("/srv/p/skills/pdf".into())
        );
        assert_eq!(in_project(root, "./a/b"), Some("/srv/p/a/b".into()));
        for bad in [
            "../x",
            "/etc/x",
            "/work/../x",
            "a\u{1b}[2Jb",
            &"a".repeat(301),
        ] {
            assert_eq!(in_project(root, bad), None, "{bad}");
        }
    }
}
