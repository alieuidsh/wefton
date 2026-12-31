use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_execution_ports::transport::LaunchScope;
use wefton_feature_ports::sessions::{
    L1DeliveryRecord, L1InstructionFileSignal, L1RuleConflict, SessionHostOutcome,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::l1_rules::{
    L1DeliveryMode, delivery_mode_for_runtime, instruction_file_name, resolve_launch_l1,
};
use wefton_session_rules::role_prompts;
use wefton_state_ports::store::StatePorts;

use super::SessionCoordinator;

/// Request passed to the host-state L1 instruction-file staging port before transport open.
pub struct L1StageRequest<'a> {
    pub state: Arc<dyn StatePorts>,
    pub data_dir: &'a Path,
    pub scope: &'a LaunchScope,
    pub runtime_id: &'a str,
    pub file_name: &'a str,
    pub profile: &'a str,
    pub l1_text: &'a str,
}

/// Active staged L1 instruction file guard; `finish()` removes or restores the file cleanly.
pub trait L1StagingGuard: Send {
    fn path(&self) -> &Path;
    fn finish(self: Box<Self>) -> Result<(), WeftonError>;
}

/// Port bridging `wefton-sessions` to `wefton-host-state` without violating crate layer bounds.
pub trait HostL1InstructionStaging: Send + Sync {
    fn stage(&self, request: &L1StageRequest<'_>) -> Result<Box<dyn L1StagingGuard>, WeftonError>;
}

pub type L1StagingHook = Arc<dyn HostL1InstructionStaging>;
pub type L1PromptResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub(super) struct PreparedL1Launch {
    pub profile: String,
    pub l1_text: String,
    pub pointer_line: String,
    pub conflicts: Vec<L1RuleConflict>,
    pub staged: Option<Box<dyn L1StagingGuard>>,
    /// The task's mod texts when the task recorded a non-built-in mod; the
    /// first turn's L2 block and later resolutions use them instead.
    pub texts: Option<wefton_mods::model::ModTexts>,
    pub task_pointer: Option<String>,
}

impl PreparedL1Launch {
    pub(super) fn inline_details(&self) -> Option<String> {
        if !role_prompts::l2_in_first_turn(&self.profile) {
            return None;
        }
        match &self.texts {
            Some(texts) => role_prompts::l2_details_for(texts, &self.profile),
            None => role_prompts::l2_details(&self.profile),
        }
    }
}

/// A task's recorded mod, resolved from the store for one launch.
pub struct ResolvedTaskMod {
    pub task_id: String,
    pub digest: String,
    pub texts: wefton_mods::model::ModTexts,
}

/// Resolves the mod a task recorded when it started. Tasks without a record
/// (created before mods) use the built-in texts; a recorded copy that is
/// missing or no longer matches its digest refuses the launch.
pub(super) fn resolve_task_mod(
    store: &Arc<dyn StatePorts>,
    mods: Option<&Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
    data_dir: &Path,
    project_id: &str,
    task_ids: &[String],
) -> Result<Option<ResolvedTaskMod>, WeftonError> {
    let Some(task_id) = task_ids.first() else {
        return Ok(None);
    };
    let task = store.project_store(project_id)?.get("tasks", task_id)?;
    let Some(task) = task else {
        return Ok(None);
    };
    let Some(recorded) = task.fields.get("mod") else {
        return Ok(None);
    };
    let selection = wefton_mods::ModSelection::from_json(recorded).ok_or_else(|| {
        staging_error(
            ErrorCode::IntegrityFailure,
            "task_mod_invalid",
            "the task's recorded mod is malformed",
            "任務記錄的 mod 已損壞",
        )
    })?;
    if selection.digest == wefton_mods::core::builtin_selection().digest {
        return Ok(None);
    }
    let Some(mods) = mods else {
        return Err(staging_error(
            ErrorCode::Unsupported,
            "mod_store_unavailable",
            "the mod store is not wired for this host",
            "此主機未接入 mod 存放區",
        ));
    };
    let loaded = wefton_mods::load_installed(mods.as_ref(), data_dir, &selection.digest)?;
    Ok(Some(ResolvedTaskMod {
        task_id: task_id.clone(),
        digest: selection.digest,
        texts: loaded.into_effective_texts(),
    }))
}

fn staging_error(code: ErrorCode, reason: &str, en: &str, zh_tw: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh_tw}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn agent_role_and_name(agent: &JsonValue) -> Option<(String, &str)> {
    let JsonValue::Object(fields) = agent else {
        return None;
    };
    let role = match fields.get("role") {
        Some(JsonValue::String(value)) if !value.is_empty() => value.to_ascii_lowercase(),
        _ => return None,
    };
    let name = match fields.get("name") {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    Some((role, name))
}

/// Validates L1 bounds, rule 7 conflict checks, and rule 8 L3 brief overrides, then stages
/// the native L1 instruction file BEFORE the transport opens for verified CLIs (e.g. Codex).
pub(super) fn prepare_and_stage(
    coordinator: &SessionCoordinator,
    agent: &JsonValue,
    limits: &JsonValue,
    scope: &LaunchScope,
    runtime_id: &str,
    brief_text: &str,
    task_mod: Option<&ResolvedTaskMod>,
) -> Result<Option<PreparedL1Launch>, WeftonError> {
    let Some((role_lower, agent_name)) = agent_role_and_name(agent) else {
        return Ok(None);
    };
    let Some(profile) = role_prompts::profile(&role_lower, &scope.agent_id, agent_name, limits)
    else {
        return Ok(None);
    };
    let l1_text = match &coordinator._l1_prompt_override {
        Some(resolver) => resolver(profile),
        None => match task_mod {
            Some(resolved) => role_prompts::prompt_for(&resolved.texts, profile),
            None => role_prompts::prompt(profile),
        },
    }
    .ok_or_else(|| {
        staging_error(
            ErrorCode::NotFound,
            "l1_prompt_missing",
            &format!("no L1 prompt is defined for role profile `{profile}`"),
            &format!("找不到角色 `{profile}` 的 L1 提示"),
        )
    })?;

    let l1_source = format!("l1:{profile}");
    let brief_source = format!("l3:{}", scope.session_id);
    let (l1_text, resolution) = resolve_launch_l1(l1_text, &l1_source, brief_text, &brief_source)?;
    let conflicts = resolution
        .conflicts
        .into_iter()
        .filter_map(|conflict| {
            Some(L1RuleConflict {
                rule_id: conflict.overridden_rule_id?,
                loser_source: conflict.loser_source,
                winner_source: conflict.winner_source,
            })
        })
        .collect();
    let pointer_line = role_prompts::l2_pointer_line(profile).ok_or_else(|| {
        staging_error(
            ErrorCode::IntegrityFailure,
            "l1_pointer_missing",
            &format!("missing L2 pointer line for role profile `{profile}`"),
            &format!("缺少角色 `{profile}` 的 L2 指標行"),
        )
    })?;
    // A worker fetches its L2 on demand; with a recorded mod the fetch names
    // the task so the host serves that mod's page instead of the built-in one.
    let task_pointer = task_mod
        .filter(|_| profile == "worker")
        .map(|resolved| format!("{pointer_line} --task {}", resolved.task_id));

    let staged = match delivery_mode_for_runtime(runtime_id) {
        L1DeliveryMode::NativeFile => {
            let file_name = instruction_file_name(runtime_id).ok_or_else(|| {
                staging_error(
                    ErrorCode::Unsupported,
                    "l1_instruction_file_unsupported",
                    &format!("no native instruction filename for `{runtime_id}`"),
                    &format!("`{runtime_id}` 缺少原生指令檔名稱"),
                )
            })?;
            if let Some(staging) = coordinator._l1_staging.as_ref() {
                let guard = staging.stage(&L1StageRequest {
                    state: coordinator._store.clone(),
                    data_dir: &coordinator._data_dir,
                    scope,
                    runtime_id,
                    file_name,
                    profile,
                    l1_text: &l1_text,
                })?;
                Some(guard)
            } else {
                None
            }
        }
        L1DeliveryMode::PrependFallback => None,
    };

    Ok(Some(PreparedL1Launch {
        profile: profile.to_string(),
        l1_text,
        pointer_line,
        task_pointer,
        conflicts,
        staged,
        texts: task_mod.map(|resolved| resolved.texts.clone()),
    }))
}

fn unsupported_signal(runtime_id: &str) -> L1InstructionFileSignal {
    L1InstructionFileSignal {
        reason: "l1_instruction_file_unsupported",
        runtime_id: runtime_id.to_string(),
        message_en: "This runtime received role instructions in the turn because it has no verified per-space instruction file.",
        message_zh_tw: "此執行環境尚無經驗證的工作區專用指示檔，角色指示已透過本輪訊息傳送。",
    }
}

/// Applies the prepared L1 delivery to the turn text:
/// - Verified native file staged -> sends ONLY the one pointer line, never full L1 text.
/// - Unverified fallback turn 1 -> prepends bounded L1 and emits `l1_instruction_file_unsupported`.
/// - Unverified fallback turn 2+ -> sends ONLY the one pointer line, never full L1 text.
/// - Reviewer and researcher turn 1 (either mode) -> also carries the role's full details (L2):
///   their sandbox reaches no wefton command and has no pack folder to read them from.
pub(super) fn apply_to_turn(
    prepared: Option<PreparedL1Launch>,
    role_prompt_sent: bool,
    runtime_id: &str,
    steady: bool,
    turn_text: &mut String,
    outcome: &mut SessionHostOutcome,
) -> Option<Box<dyn L1StagingGuard>> {
    let mut prepared = prepared?;
    if steady && prepared.task_pointer.is_some() {
        let role = role_prompts::canonical_profile(&prepared.profile).unwrap_or("worker");
        prepared.pointer_line = format!(
            "Role L1 active ({role}); the task-specific role details command is in the turn context."
        );
    } else if let Some(pointer) = prepared.task_pointer.take() {
        prepared.pointer_line = pointer;
    }
    let l1_bytes = prepared.l1_text.len();
    // Reviewers and researchers reach no wefton command from their sandbox: the first turn of
    // each conversation carries their full role details (L2) instead.
    if (steady || !role_prompt_sent)
        && let Some(details) = prepared.inline_details()
    {
        *turn_text = format!(
            "## {}\n\n{details}\n\n---\n\n{turn_text}",
            role_prompts::L2_TURN_HEADING
        );
    }
    if let Some(guard) = prepared.staged {
        let staged_path: PathBuf = guard.path().to_path_buf();
        *turn_text = format!("{}\n\n---\n\n{turn_text}", prepared.pointer_line);
        outcome.l1_delivery = Some(L1DeliveryRecord {
            conflicts: prepared.conflicts,
            profile: prepared.profile,
            mode: "native_file",
            staged_path: Some(staged_path),
            l1_bytes,
            pointer_line: prepared.pointer_line,
        });
        return Some(guard);
    }

    if steady || !role_prompt_sent {
        *turn_text = format!(
            "Role profile: {}\n\n{}\n\n---\n\n{turn_text}",
            prepared.profile, prepared.l1_text
        );
        if !role_prompt_sent
            && delivery_mode_for_runtime(runtime_id) == L1DeliveryMode::PrependFallback
        {
            outcome.l1_instruction_file_signal = Some(unsupported_signal(runtime_id));
        }
        outcome.l1_delivery = Some(L1DeliveryRecord {
            conflicts: prepared.conflicts,
            profile: prepared.profile,
            mode: "prepend_fallback",
            staged_path: None,
            l1_bytes,
            pointer_line: prepared.pointer_line,
        });
    } else {
        *turn_text = format!("{}\n\n---\n\n{turn_text}", prepared.pointer_line);
        outcome.l1_delivery = Some(L1DeliveryRecord {
            conflicts: prepared.conflicts,
            profile: prepared.profile,
            mode: "pointer_only",
            staged_path: None,
            l1_bytes,
            pointer_line: prepared.pointer_line,
        });
    }
    None
}

#[cfg(test)]
mod steady_pointer_tests {
    use super::*;

    fn prepared(profile: &str) -> PreparedL1Launch {
        PreparedL1Launch {
            profile: profile.into(),
            l1_text: "role text".into(),
            pointer_line: "Role L1 active (worker)".into(),
            conflicts: Vec::new(),
            staged: None,
            texts: None,
            task_pointer: Some("fetch with: wefton context show --task t1".into()),
        }
    }

    fn pointer_for(profile: &str) -> String {
        let mut turn_text = "brief".to_string();
        let mut outcome = SessionHostOutcome::default();
        apply_to_turn(
            Some(prepared(profile)),
            true,
            "meta.muse",
            true,
            &mut turn_text,
            &mut outcome,
        );
        outcome.l1_delivery.unwrap().pointer_line
    }

    #[test]
    fn steady_task_pointer_names_the_seats_own_role() {
        assert!(pointer_for("reviewer").starts_with("Role L1 active (reviewer);"));
        assert!(pointer_for("researcher").starts_with("Role L1 active (researcher);"));
        assert!(pointer_for("dispatcher").starts_with("Role L1 active (dispatcher);"));
    }

    #[test]
    fn steady_task_pointer_keeps_worker_for_workers() {
        assert!(pointer_for("worker").starts_with("Role L1 active (worker);"));
        assert!(pointer_for("engineer").starts_with("Role L1 active (worker);"));
    }
}
