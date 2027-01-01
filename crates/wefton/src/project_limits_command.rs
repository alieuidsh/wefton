use crate::n01_commands::fast_read;
use crate::n01_commands::imp::{
    Flags, agents_of, canonical_actor_of, inputs_of, io_failure, usage, with_services,
};
use std::io::Write;
use std::sync::Arc;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};

pub(crate) fn limits(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(result) = fast_read::try_fast(argv, context, out) {
        return result;
    }
    let action = argv.get(2).map(String::as_str);
    if action == Some("spaces") {
        return spaces(argv, context, out);
    }
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_LIMITS_SET,
    )?;
    if !matches!(action, Some("show" | "set"))
        || (action == Some("show") && (!flags.words.is_empty() || flags.value("actor").is_some()))
        || (action == Some("set") && flags.words.is_empty())
    {
        return Err(usage(
            "usage: project limits show [--project <id>] | project limits set <key>=<value> [...] [--project <id>] [--actor <actor>] | project limits spaces [--project <id>] [--space <agent-id>] [--json] / 用法：project limits show、project limits set 或 project limits spaces",
        ));
    }
    let project = flags.project_required(context)?;
    let actor = if action == Some("set") {
        Some(flags.actor(context)?)
    } else {
        None
    };
    // The one person question, asked once: the proof travels as a
    // type into the store, which is the wall. A made-up `human:<name>`
    // over MCP, a channel, a binding, or a sandbox never mints it.
    let person = if action == Some("set") {
        Some(wefton_cli::person::admit_person(
            actor.as_deref(),
            context.data_source == "worker-cli",
        ))
    } else {
        None
    };
    // Parse the words before the services open: the entrance sees the
    // same patch tree the store merges, so `usage={...}` and
    // `usage=null` get the same sentence as the dotted spelling.
    let mut patch = std::collections::BTreeMap::new();
    let mut review_mode = None;
    let mut sandbox_network: Option<String> = None;
    if action == Some("set") {
        for word in &flags.words {
            let (key, raw) = word
                .split_once('=')
                .ok_or_else(|| usage("expected key=value / 需要 key=value"))?;
            if key == "review.mode" {
                review_mode = Some(raw.to_owned());
                continue;
            }
            let parts: Vec<_> = key.split('.').collect();
            if parts.iter().any(|part| part.is_empty()) {
                return Err(usage("empty key / 鍵不可為空"));
            }
            let value = wefton_storage::st_state_files::parse_json_text(raw)
                .unwrap_or_else(|_| JsonValue::String(raw.to_owned()));
            if parts.len() == 1 {
                patch.insert(key.to_owned(), value);
                continue;
            }
            let section = patch
                .entry(parts[0].to_owned())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            set_nested(section, &parts[1..], value)?;
        }
        if review_mode.is_some() && !patch.is_empty() {
            return Err(usage("set review.mode on its own / review.mode 請單獨設定"));
        }
        // `sandbox.network` is a sandbox policy, not a limit: it is set
        // on its own and routed to the network write, never merged into
        // the limits.
        if let Some(sandbox) = patch.remove("sandbox") {
            if review_mode.is_some() || !patch.is_empty() {
                return Err(usage(
                    "set sandbox.network on its own / sandbox.network 請單獨設定",
                ));
            }
            let JsonValue::Object(mut sandbox) = sandbox else {
                return Err(usage(
                    "sandbox.network must be full or none / sandbox.network 只能是 full 或 none",
                ));
            };
            if sandbox.len() != 1 {
                return Err(usage(
                    "only sandbox.network can be set / 只能設定 sandbox.network",
                ));
            }
            let Some(JsonValue::String(mode)) = sandbox.remove("network") else {
                return Err(usage(
                    "only sandbox.network can be set / 只能設定 sandbox.network",
                ));
            };
            sandbox_network = Some(mode);
        }
    }
    // The better sentence for the person-only ceiling, on every
    // spelling that mentions it. Not the wall: the store rechecks
    // the merged result with the typed proof.
    if action == Some("set")
        && wefton_projects::person_write::patch_mentions_person_only(&JsonValue::Object(
            patch.clone(),
        ))
        && person.as_ref().is_some_and(Result::is_err)
    {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Forbidden,
            message:
                "Only a person can change the extra plan spend ceiling, blocking on exhaustion or paid API models / 只有本人能變更方案外支出上限、額度用盡時是否停止或付費 API 模型設定"
                    .to_owned(),
            details: [(
                "reason".to_owned(),
                JsonValue::String("usage_extra_spend_human_required".into()),
            )]
            .into(),
        });
    }
    let result = with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the actor.
        let actor: Option<String> = actor
            .as_deref()
            .map(|actor| canonical_actor_of(handles, actor, Some(&project)));
        let (state, execution) = inputs_of(set)?;
        let mut env = execution.child_environment.clone();
        env.retain(|key, _| !key.starts_with("GIT_"));
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            agents_of(handles)?,
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (handles.clone(), handles.clone()),
            (handles.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    Arc::new(crate::app_entry::n01_project::FsPathProbe {
                        filesystem: state.filesystem.clone(),
                    }),
                    env,
                    "linux".to_owned(),
                    execution.git_run.clone(),
                ),
            ),
        );
        let mut changed_mode = None;
        let mut changed_network: Option<(String, String)> = None;
        let mut committed = None;
        if let Some(actor) = actor {
            if let Some(mode) = &review_mode {
                wefton_projects::project_store::set_review_mode(&store, &actor, &project, mode)?;
                changed_mode = review_mode.clone();
            }
            if let Some(mode) = &sandbox_network {
                let (_, previous) = wefton_projects::project_store::set_project_network(
                    &store, &actor, &project, mode,
                )?;
                changed_network = Some((mode.clone(), previous));
            }
            if !patch.is_empty() {
                if let Some(JsonValue::Object(usage)) = patch.get_mut("usage") {
                    if let Some(JsonValue::String(zone)) = usage.get("display_zone") {
                        wefton_usage_rules::present::resolve_display_zone(None, Some(zone), None)?;
                    }
                    // Both spellings set one daily count. Replace or clear the other
                    // spelling in this same patch, preserving explicit conflicts.
                    let snake = "fallback_turns_per_day";
                    let camel = "fallbackTurnsPerDay";
                    if usage.contains_key(snake) {
                        usage.entry(camel.into()).or_insert(JsonValue::Null);
                    } else if usage.contains_key(camel) {
                        usage.insert(snake.into(), JsonValue::Null);
                    }
                }
                if let Some(JsonValue::Object(runner)) = patch.get("runner")
                    && runner
                        .get("maxConsecutiveFailures")
                        .is_some_and(|value| *value != JsonValue::Null)
                {
                    return Err(usage(
                        "runner.maxConsecutiveFailures is retired. Use settings for runner options / runner.maxConsecutiveFailures 已停用。請用 settings 設定 runner",
                    ));
                }
                committed = Some(
                    wefton_projects::project_store::set_project_limits(
                        &store,
                        &actor,
                        &project,
                        &JsonValue::Object(patch),
                        true,
                        person.as_ref().and_then(|admitted| admitted.as_ref().ok()),
                    )
                    .map_err(with_whole_number_hint)?,
                );
            }
        }
        // The change committed but its read-back failed (a blocked audit
        // relay fails the re-read): the command still says so, from the
        // committed values, instead of reporting a failure for a change
        // that stands.
        let mut read_back_warning = None;
        let mut limits = match wefton_projects::project_store::effective_project_limits(
            &store, &project,
        ) {
            Ok(limits) => limits,
            Err(error)
                if committed.is_some() || changed_mode.is_some() || changed_network.is_some() =>
            {
                read_back_warning = Some(format!(
                    "limits committed but the read-back failed ({}); showing the committed values / 已寫入限制但讀回失敗（{}）；顯示已寫入的值",
                    error.message, error.message
                ));
                committed_view(committed.as_ref(), changed_mode.clone())
            }
            Err(error) => return Err(error),
        };
        // The network answer stands on its own: the new mode, what it
        // replaces, and the one sentence that matters — running turns
        // keep the network they launched with.
        if let Some((mode, previous)) = changed_network {
            let mut fields = std::collections::BTreeMap::from([
                ("network".to_owned(), JsonValue::String(mode)),
                ("previous".to_owned(), JsonValue::String(previous)),
                (
                    "appliesTo".to_owned(),
                    JsonValue::String(
                        "next turns only; running turns keep their network / 下一回合起生效；執行中的回合維持原網路"
                            .to_owned(),
                    ),
                ),
            ]);
            if let Some(warning) = read_back_warning {
                fields.insert(
                    "warnings".to_owned(),
                    JsonValue::Array(vec![JsonValue::String(warning)]),
                );
            }
            return Ok(JsonValue::Object(fields));
        }
        hide_retired_limits(&mut limits);
        let mut warnings: Vec<JsonValue> = flags
            .words
            .iter()
            .filter(|_| action == Some("set"))
            .filter_map(|word| word.split_once('='))
            // Only the final review.mode was applied, even if it was given twice.
            .filter(|(key, _)| *key != "review.mode")
            .chain(changed_mode.as_deref().map(|mode| ("review.mode", mode)))
            .filter_map(|(key, value)| care_warning(key, value))
            .map(|text| JsonValue::String(text.to_owned()))
            .collect();
        if let (Some(mode), JsonValue::Object(fields)) = (changed_mode, &mut limits) {
            fields.insert("reviewMode".to_owned(), JsonValue::String(mode));
        }
        if let Some(warning) = read_back_warning {
            warnings.push(JsonValue::String(warning));
        }
        if let (false, JsonValue::Object(fields)) = (warnings.is_empty(), &mut limits) {
            fields.insert("warnings".to_owned(), JsonValue::Array(warnings));
        }
        Ok(limits)
    })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&result)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

/// The limits view from the committed record, for a set whose re-read
/// failed: the same pure evaluation `show` uses, over values already
/// committed instead of freshly loaded. Never fails: a view that cannot
/// be evaluated degrades to the changed mode alone.
fn committed_view(
    committed: Option<&wefton_feature_ports::projects::ProjectRecord>,
    changed_mode: Option<String>,
) -> JsonValue {
    if let Some(record) = committed {
        let synthetic = wefton_state_ports::store::StoredRecord {
            id: record.id.clone(),
            version: 0,
            fields: std::collections::BTreeMap::from([(
                "policy".to_owned(),
                record.policy.clone(),
            )]),
        };
        if let Ok(view) = wefton_projects::project_store::effective_project_limits_of(&synthetic) {
            return view;
        }
    }
    let mut fields = std::collections::BTreeMap::new();
    if let Some(mode) = changed_mode {
        fields.insert("reviewMode".to_owned(), JsonValue::String(mode));
    }
    JsonValue::Object(fields)
}

/// An effective view must never advertise an ignored override or default.
pub(super) fn hide_retired_limits(limits: &mut JsonValue) {
    let JsonValue::Object(fields) = limits else {
        return;
    };
    for key in wefton_policy_rules::policy_limits::REMOVED_SETTINGS {
        if let Some((section, name)) = key.split_once('.') {
            if let Some(JsonValue::Object(values)) = fields.get_mut(section) {
                values.remove(name);
            }
        } else {
            fields.remove(*key);
        }
    }
}

fn spaces(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use crate::n01_commands::shared::not_found_refusal;
    use crate::space_inventory;
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_LIMITS_SPACES,
    )?;
    if !flags.words.is_empty() || flags.value("actor").is_some() {
        return Err(usage(
            "usage: project limits spaces [--project <id>] [--space <agent-id>] [--json] / 用法：project limits spaces",
        ));
    }
    let project = flags.project_required(context)?;
    let only_space = flags.value("space").map(str::to_owned);
    let json_out = context.json_output || flags.has("json");
    let data_dir = context.data_dir.clone();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0);
    let views = with_services(context, Some(&project), |set, handles| {
        let (state, _) = inputs_of(set)?;
        let record = state
            .state
            .store()
            .get("projects", &project)?
            .ok_or_else(|| {
                not_found_refusal(WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::NotFound,
                    message: "project not found".into(),
                    details: Default::default(),
                })
            })?;
        let policy = match record.fields.get("policy") {
            Some(JsonValue::Object(policy)) => policy.clone(),
            _ => Default::default(),
        };
        let stored_limits = policy.get("limits").cloned().unwrap_or(JsonValue::Null);
        let sandbox = match policy.get("sandbox") {
            Some(value) => wefton_isolation_rules::iso_policy::normalize_sandbox(value)?,
            None => None,
        };
        let agents = agents_of(handles)?.list_agent_rows(&project, None, None, true)?;
        let mut picked: Vec<(String, String, Option<String>)> = Vec::new();
        for agent in &agents {
            let JsonValue::Object(fields) = agent else {
                continue;
            };
            let id = match fields.get("id") {
                Some(JsonValue::String(id)) => id.clone(),
                _ => continue,
            };
            let role = match fields.get("role") {
                Some(JsonValue::String(role)) => role.clone(),
                _ => continue,
            };
            // Leaders run outside spaces; they have no budget to show.
            if role == "leader" {
                continue;
            }
            if let Some(only) = only_space.as_deref()
                && only != id
            {
                continue;
            }
            let worktree = match fields.get("worktree") {
                Some(JsonValue::String(path)) if !path.is_empty() => Some(path.clone()),
                _ => None,
            };
            picked.push((id, role, worktree));
        }
        picked.sort_by(|left, right| left.0.cmp(&right.0));
        if let Some(only) = only_space.as_deref()
            && picked.is_empty()
        {
            return Err(space_inventory::unknown_space(only));
        }
        let mut views = Vec::new();
        for (id, role, worktree) in &picked {
            views.push(space_inventory::space_view(
                state.state.as_ref(),
                &data_dir,
                &project,
                id,
                role,
                worktree.as_deref(),
                &stored_limits,
                sandbox.as_ref(),
                now_ms,
            )?);
        }
        Ok(views)
    })?;
    #[cfg(target_os = "linux")]
    let cpu_warning = crate::app_entry::platform_check::canary::seat_probe_limits(&data_dir)
        .ok()
        .and_then(|limits| {
            wefton_isolation_backends::bwrap_launch::Scope::detect(
                limits,
                std::time::Duration::from_secs(2),
            )
            .ok()
        })
        .filter(|scope| scope.cpu_degraded())
        .map(|_| {
            wefton_cli::ui_text::pick(
                wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_EN,
                wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_ZH,
            )
        });
    #[cfg(not(target_os = "linux"))]
    let cpu_warning: Option<&str> = None;
    #[cfg(target_os = "linux")]
    let copies = if only_space.is_none() {
        crate::worker_copy::status(&data_dir, Some(&project))
    } else {
        Vec::new()
    };
    if json_out {
        let mut inventory = space_inventory::render_json(&project, &views);
        if let Some(warning) = cpu_warning
            && let JsonValue::Object(fields) = &mut inventory
        {
            fields.insert(
                "cpuSharingWarning".into(),
                JsonValue::String(warning.into()),
            );
        }
        #[cfg(target_os = "linux")]
        if !copies.is_empty()
            && let JsonValue::Object(fields) = &mut inventory
        {
            let pending = serde_json::Value::Array(copies).to_string();
            let pending = wefton_storage::st_state_files::parse_json_text(&pending)?;
            fields.insert("workerCopies".into(), pending);
        }
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(&inventory)
        )
        .map_err(io_failure)?;
    } else {
        write!(
            out,
            "{}",
            space_inventory::render_text(&project, &views, cpu_warning.is_some())
        )
        .map_err(io_failure)?;
        if let Some(warning) = cpu_warning {
            writeln!(out, "{warning}").map_err(io_failure)?;
        }
        if views.iter().any(|view| view.budget.cpu_shared) {
            writeln!(
                out,
                "{}",
                wefton_cli::ui_text::pick(
                    "The task guard counts threads and stops runaway forks.",
                    "工作項目上限包含執行緒，用於防止程序無限衍生。",
                )
            )
            .map_err(io_failure)?;
        }
        #[cfg(target_os = "linux")]
        for copy in &copies {
            writeln!(out, "{}", crate::worker_copy::status_text(copy)).map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

/// A plain warning for a setting that needs care. It never stops the change.
fn care_warning(key: &str, value: &str) -> Option<&'static str> {
    Some(match key.split('.').next().unwrap_or_default() {
        "review" if key == "review.mode" && value == "off" => {
            "Warning: work is now delivered without review. / 注意：之後成果不經審查就會交付。"
        }
        "memory" | "cargo_home" => {
            "Warning: a high memory limit can slow other work on this machine. / 注意：記憶體上限過高可能拖慢這台電腦上的其他工作。"
        }
        "budget" | "task_budget" | "accounting" | "usage" | "runner" | "runtime_rpm" => {
            "Warning: this can let agents run more turns and use more quota. / 注意：代理可能因此執行更多回合、用掉更多配額。"
        }
        "retention" => {
            "Warning: shorter retention deletes records and files sooner. / 注意：保留時間較短會較早刪除紀錄與檔案。"
        }
        "images" | "project_env" | "session" => {
            "Warning: this changes how agent turns run or update. / 注意：這會改變代理回合的執行或更新方式。"
        }
        _ => return None,
    })
}

/// Explain how to write a whole number when a setting refusal rejects one.
fn with_whole_number_hint(mut error: WeftonError) -> WeftonError {
    if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
        && error.message.contains("whole number")
        && !error.message.contains("write 3, not 3.5")
    {
        if wefton_cli::ui_text::lang() == wefton_cli::cli_output::Language::ZhTw {
            let base = wefton_cli::text_table::localize_error(&error).into_owned();
            error.message = format!("{base}（請寫 3，不要寫 3.5）");
        } else {
            error.message.push_str(" (write 3, not 3.5)");
        }
    }
    error
}

/// Set one dotted CLI key inside the patch object. A `null` value stays
/// in the patch as a removal marker: the merge drops the stored key,
/// so `section.key=null` really removes the override instead of
/// silently sending an empty section.
fn set_nested(target: &mut JsonValue, parts: &[&str], value: JsonValue) -> Result<(), WeftonError> {
    let JsonValue::Object(map) = target else {
        return Err(usage("key is not an object / 鍵不是物件"));
    };
    if parts.len() == 1 {
        map.insert(parts[0].to_owned(), value);
    } else {
        set_nested(
            map.entry(parts[0].to_owned())
                .or_insert_with(|| JsonValue::Object(Default::default())),
            &parts[1..],
            value,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_patch_preserves_siblings_and_keeps_null_as_a_removal_marker() {
        // The patch keeps `null` so the merge can drop the stored key;
        // removing it here would send an empty section (a silent no-op).
        let mut section = wefton_storage::st_state_files::parse_json_text(
            r#"{"disk_floor_gb":150,"disk_warn_gb":200}"#,
        )
        .unwrap();
        set_nested(&mut section, &["disk_floor_gb"], JsonValue::Null).unwrap();
        assert_eq!(
            wefton_storage::st_audit_log::canonical_json(&section),
            r#"{"disk_floor_gb":null,"disk_warn_gb":200}"#
        );
    }
    #[test]
    fn real_project_limits_show_set_validate_and_remove() {
        use wefton_projects::project_store::{OpenProjectRequest, open_project};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("space 資料");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let mut context = GlobalContext {
            data_dir: root,
            data_source: "test".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let project = with_services(&context, None, |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let store = wefton_projects::project_store::project_store(
                state.state.clone(),
                agents_of(handles)?,
                execution.clock.clone(),
                execution.status_exclusion.clone(),
                (handles.clone(), handles.clone()),
                (handles.clone(), execution.backend.clone()),
                (
                    execution.process.clone(),
                    (
                        Arc::new(crate::app_entry::n01_project::FsPathProbe {
                            filesystem: state.filesystem.clone(),
                        }),
                        execution.child_environment.clone(),
                        "linux".into(),
                        execution.git_run.clone(),
                    ),
                ),
            );
            let id = open_project(
                &store,
                &OpenProjectRequest {
                    checks_source: None,
                    name: "test".into(),
                    repo: None,
                    policy: None,
                    actor: "human:test".into(),
                    now: std::time::SystemTime::now(),
                    main_ref: None,
                    verified_git_folder: None,
                },
            )?
            .id;
            for (agent, role) in [
                ("agent_0123456789abcdef0123456789abcde1", "leader"),
                ("agent_0123456789abcdef0123456789abcde2", "worker"),
            ] {
                let fields = [
                    ("projectId", id.as_str()),
                    ("role", role),
                    ("status", "IDLE"),
                    ("name", role),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), JsonValue::String(v.to_owned())))
                .collect();
                let row = wefton_state_ports::store::InsertRecord {
                    id: agent.into(),
                    fields,
                };
                if state
                    .state
                    .project_store(&id)?
                    .insert("agents", &row)
                    .is_err()
                {
                    state.state.store().insert("agents", &row)?;
                }
            }
            Ok(id)
        })
        .unwrap();
        context.project = Some(project);
        with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            let id = context.project.as_deref().unwrap();
            state
                .state
                .store()
                .update("projects", id, None, &mut |row| {
                    let JsonValue::Object(policy) = row.fields.get_mut("policy").unwrap() else {
                        panic!("policy")
                    };
                    policy.insert(
                        "limits".into(),
                        wefton_storage::st_state_files::parse_json_text(
                            r#"{"review":{"mode":"off"}}"#,
                        )
                        .unwrap(),
                    );
                    Ok(None)
                })?;
            let report = crate::app_entry::n01_status::inject_review_off(
                "{\"ok\":true}".into(),
                state.state.as_ref(),
                &[id.into()],
            )?;
            let report: serde_json::Value = serde_json::from_str(&report).unwrap();
            assert_eq!(report["reviewOff"], serde_json::json!([id]));
            let record = state.state.store().get("projects", id)?.unwrap();
            let JsonValue::Object(policy) = &record.fields["policy"] else {
                panic!("policy")
            };
            assert_eq!(
                policy.get("review"),
                Some(
                    &wefton_storage::st_state_files::parse_json_text(r#"{"mode":"off"}"#).unwrap()
                )
            );
            Ok(())
        })
        .unwrap();
        let call = |args: &[&str]| {
            let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let mut output = Vec::new();
            let result = super::super::imp::project(&argv, &context, &mut output);
            (result, String::from_utf8(output).unwrap())
        };
        let (result, output) = call(&["project", "limits", "show"]);
        assert!(result.is_ok());
        assert!(output.contains("\"memory\""), "{output}");
        assert!(output.contains("\"worker\""), "{output}");
        assert!(output.contains("6g"), "{output}");
        assert!(output.contains("\"reviewer\""), "{output}");
        let (result, output) = call(&["project", "limits", "set", "memory.worker=6g"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("6g"), "{output}");
        let (result, _) = call(&["project", "limits", "set", "memory=6g"]);
        assert!(result.is_err());
        let (result, _) = call(&["project", "limits", "set", "memory.worker=64g"]);
        assert!(result.is_err());
        let (result, output) = call(&["project", "limits", "set", "retention.disk_warn_gb=150"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("150"));
        let audit_count = with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            Ok(state
                .state
                .audit()
                .read_since(0, &mut |_| {})?
                .into_iter()
                .filter(|event| event.action == "policy.limits_set" && event.actor == "human:test")
                .count())
        })
        .unwrap();
        assert_eq!(audit_count, 2);
        let leader = "agent:agent_0123456789abcdef0123456789abcde1";
        for setting in [
            "checks_run=off",
            "checks_run=claimed",
            "project_env.max_bases=2",
            r#"accounting={"enabled":true}"#,
        ] {
            let (result, output) = call(&[
                "project",
                "limits",
                "set",
                "memory.worker=7g",
                setting,
                "--actor",
                leader,
            ]);
            let error = result.unwrap_err();
            assert!(error.message.contains("retired"), "{error:?}");
            if setting.starts_with("checks_run") {
                assert!(error.message.contains("wefton project checks"));
            }
            assert!(output.is_empty());
        }
        let (_, output) = call(&["project", "limits", "show"]);
        assert!(
            !output.contains("checks_run") && !output.contains("7g"),
            "{output}"
        );
        let (result, output) = call(&[
            "project",
            "limits",
            "set",
            "retention.run_log_days=30",
            "--actor",
            leader,
        ]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("Warning"), "{output}");
        let (result, output) = call(&["project", "limits", "set", "retention.run_log_days=30"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("30"));
        let (result, _) = call(&[
            "project",
            "limits",
            "set",
            "retention.run_log_days=31",
            "--actor",
            "agent:agent_0123456789abcdef0123456789abcde2",
        ]);
        assert!(result.is_err());
        let (result, _) = call(&["project", "limits", "set", "retention.disk_floor_gb=150"]);
        assert_eq!(
            result.unwrap_err().details.get("reason"),
            Some(&JsonValue::String("limits_invalid".into()))
        );
        let (result, _) = call(&["project", "limits", "set", "retention.disk_warn_gb=-1"]);
        assert!(result.is_err());
        let (result, output) = call(&["project", "limits", "set", "retention.disk_warn_gb=null"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("disk_warn_gb"), "{output}");
        // A nested `=null` removes the override instead of silently
        // keeping it: the distinctive value is gone afterwards.
        let (result, _) = call(&["project", "limits", "set", "retention.disk_warn_gb=151"]);
        assert!(result.is_ok(), "{result:?}");
        let (result, output) = call(&["project", "limits", "set", "retention.disk_warn_gb=null"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(
            !output.contains("151"),
            "null removes the override: {output}"
        );

        let (result, _) = call(&["project", "limits", "set", "review.max_rework_rounds=5"]);
        assert!(result.is_ok(), "{result:?}");
        // Review mode: a person or the leader, never a worker; audited.
        for setting in [
            "review.automatic=true",
            "review.unavailable_alert_threshold=3",
        ] {
            let (result, _) = call(&["project", "limits", "set", setting]);
            assert_eq!(
                result.unwrap_err().details.get("reason"),
                Some(&JsonValue::String("review_setting_unsupported".into())),
                "{setting}"
            );
        }
        let worker = "agent:agent_0123456789abcdef0123456789abcde2";
        let (result, _) = call(&[
            "project",
            "limits",
            "set",
            "review.mode=off",
            "--actor",
            worker,
        ]);
        assert!(result.is_err());
        let (result, _) = call(&["project", "limits", "set", "review.mode=sometimes"]);
        assert_eq!(
            result.unwrap_err().details.get("reason"),
            Some(&JsonValue::String("review_mode_invalid".into()))
        );
        let leader = "agent:agent_0123456789abcdef0123456789abcde1";
        let (unleased, _) = call(&[
            "project",
            "limits",
            "set",
            "review.mode=off",
            "--actor",
            leader,
        ]);
        assert!(
            unleased.is_err(),
            "a leader role without the leadership lease must be refused"
        );
        with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            let leases = wefton_agents::lease_store::lease_store(
                state.state.clone(),
                std::time::Duration::from_secs(60),
            )?;
            let leadership = wefton_agents::leadership::leadership(state.state.clone(), leases);
            wefton_agents::leadership::acquire_leadership(
                &leadership,
                context.project.as_deref().unwrap(),
                "agent_0123456789abcdef0123456789abcde1",
                "human:test",
                std::time::Duration::from_secs(60),
                std::time::SystemTime::now(),
            )?;
            Ok(())
        })
        .unwrap();
        let (result, _) = call(&["project", "limits", "set", "review.mode=standard"]);
        assert!(result.is_ok(), "{result:?}");
        let (result, output) = call(&[
            "project",
            "limits",
            "set",
            "review.mode=off",
            "--actor",
            leader,
        ]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("\"reviewMode\":\"off\""), "{output}");
        let audited = with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            let off = crate::app_entry::n01_status::inject_review_off(
                "{\"ok\":true}".into(),
                state.state.as_ref(),
                &[context.project.clone().unwrap_or_default()],
            )?;
            assert!(off.contains("reviewOff"), "{off}");
            let report: serde_json::Value = serde_json::from_str(&off).unwrap();
            let review = &report["projectSettings"][context.project.as_deref().unwrap()]["review"];
            assert_eq!(review["max_rework_rounds"], 5, "{off}");
            assert_eq!(review["mode"], "off", "{off}");
            let events: Vec<_> = state
                .state
                .audit()
                .read_since(0, &mut |_| {})?
                .into_iter()
                .filter(|event| event.action == "policy.review_mode_set")
                .collect();
            assert_eq!(events.len(), 2);
            let JsonValue::Object(data) = &events[1].data else {
                panic!("audit data")
            };
            assert_eq!(
                data.get("before"),
                Some(&JsonValue::String("standard".into()))
            );
            assert_eq!(data.get("after"), Some(&JsonValue::String("off".into())));
            Ok(events.len())
        })
        .unwrap();
        assert_eq!(audited, 2);

        // A worker cannot set the mode.
        let (refused, _) = call(&[
            "project",
            "limits",
            "set",
            "review.mode=off",
            "--actor",
            "agent:agent_0123456789abcdef0123456789abcde2",
        ]);
        assert!(refused.is_err(), "a worker must not set review.mode");

        // The choice made at setup goes to a new project and says so.
        std::fs::write(
            context.data_dir.join("context.json"),
            r#"{"answers":{"reviewMode":"t3-only"}}"#,
        )
        .unwrap();
        with_services(&context, context.project.as_deref(), |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let store = wefton_projects::project_store::project_store(
                state.state.clone(),
                agents_of(handles)?,
                execution.clock.clone(),
                execution.status_exclusion.clone(),
                (handles.clone(), handles.clone()),
                (handles.clone(), execution.backend.clone()),
                (
                    execution.process.clone(),
                    (
                        Arc::new(crate::app_entry::n01_project::FsPathProbe {
                            filesystem: state.filesystem.clone(),
                        }),
                        execution.child_environment.clone(),
                        "linux".into(),
                        execution.git_run.clone(),
                    ),
                ),
            );
            let fresh = open_project(
                &store,
                &OpenProjectRequest {
                    checks_source: None,
                    name: "chosen".into(),
                    repo: None,
                    policy: None,
                    actor: "human:test".into(),
                    now: std::time::SystemTime::now(),
                    main_ref: None,
                    verified_git_folder: None,
                },
            )?
            .id;
            let effective = |id: &str| -> Result<wefton_mods::EffectiveReview, WeftonError> {
                let record = state.state.store().get("projects", id)?.unwrap();
                Ok(wefton_mods::effective_review(&record.fields["policy"]))
            };
            assert_eq!(
                effective(&fresh)?.mode_source,
                wefton_mods::SettingSource::Mod
            );
            crate::app_entry::n01_project::take_setup_review(
                &store,
                &context.data_dir,
                &fresh,
                "human:test",
            )?;
            let chosen = effective(&fresh)?;
            assert_eq!(chosen.mode, "t3-only");
            assert_eq!(chosen.mode_source.as_str(), "chosen at setup");
            wefton_projects::project_store::set_review_mode(
                &store,
                "human:test",
                &fresh,
                "standard",
            )?;
            assert_eq!(
                effective(&fresh)?.mode_source,
                wefton_mods::SettingSource::Project
            );
            let (en, _) = wefton_mods::review_mode_sentence("standard", false);
            assert!(en.contains("default, not chosen yet"), "{en}");
            Ok(())
        })
        .unwrap();

        // A mod cannot turn review off without an explicit project choice.
        with_services(&context, context.project.as_deref(), |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let store = wefton_projects::project_store::project_store(
                state.state.clone(),
                agents_of(handles)?,
                execution.clock.clone(),
                execution.status_exclusion.clone(),
                (handles.clone(), handles.clone()),
                (handles.clone(), execution.backend.clone()),
                (
                    execution.process.clone(),
                    (
                        Arc::new(crate::app_entry::n01_project::FsPathProbe {
                            filesystem: state.filesystem.clone(),
                        }),
                        execution.child_environment.clone(),
                        "linux".into(),
                        execution.git_run.clone(),
                    ),
                ),
            );
            let other = open_project(
                &store,
                &OpenProjectRequest {
                    checks_source: None,
                    name: "other".into(),
                    repo: None,
                    policy: None,
                    actor: "human:test".into(),
                    now: std::time::SystemTime::now(),
                    main_ref: None,
                    verified_git_folder: None,
                },
            )?
            .id;
            let selection = wefton_mods::model::ModSelection {
                id: "m".into(),
                version: "0.1.0".into(),
                digest: "d".into(),
                mode: "off".into(),
                max_rework_rounds: 3,
                second_look_percent: 0,
                blocks_after_first: "all".into(),
                rerun_failed_once: false,
            }
            .to_json();
            wefton_projects::project_store::set_project_mod(
                &store,
                "human:test",
                &other,
                &selection,
            )?;
            let off = crate::app_entry::n01_status::inject_review_off(
                "{\"a\":1}".into(),
                state.state.as_ref(),
                &[other],
            )?;
            assert!(!off.contains("reviewOff"), "{off}");
            Ok::<_, WeftonError>(())
        })
        .unwrap();
    }

    #[test]
    fn project_limits_set_sandbox_network_next_turns_only() {
        use wefton_projects::project_store::{OpenProjectRequest, open_project};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("net 專案");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"full"}"#).unwrap();
        let mut context = GlobalContext {
            data_dir: root.clone(),
            data_source: "test".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let project = with_services(&context, None, |set, handles| {
            let (state, execution) = inputs_of(set)?;
            let store = wefton_projects::project_store::project_store(
                state.state.clone(),
                agents_of(handles)?,
                execution.clock.clone(),
                execution.status_exclusion.clone(),
                (handles.clone(), handles.clone()),
                (handles.clone(), execution.backend.clone()),
                (
                    execution.process.clone(),
                    (
                        Arc::new(crate::app_entry::n01_project::FsPathProbe {
                            filesystem: state.filesystem.clone(),
                        }),
                        execution.child_environment.clone(),
                        "linux".into(),
                        execution.git_run.clone(),
                    ),
                ),
            );
            let id = open_project(
                &store,
                &OpenProjectRequest {
                    checks_source: None,
                    name: "net".into(),
                    repo: None,
                    // What `project open` stores from sandbox.json: the
                    // sandbox policy the network write changes.
                    policy: Some(
                        wefton_storage::st_state_files::parse_json_text(
                            r#"{"sandbox":{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"full"}}"#,
                        )
                        .unwrap(),
                    ),
                    actor: "human:test".into(),
                    now: std::time::SystemTime::now(),
                    main_ref: None,
                    verified_git_folder: None,
                },
            )?
            .id;
            for (agent, role) in [
                ("agent_0123456789abcdef0123456789abcde1", "leader"),
                ("agent_0123456789abcdef0123456789abcde2", "worker"),
            ] {
                let fields = [
                    ("projectId", id.as_str()),
                    ("role", role),
                    ("status", "IDLE"),
                    ("name", role),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), JsonValue::String(v.to_owned())))
                .collect();
                let row = wefton_state_ports::store::InsertRecord {
                    id: agent.into(),
                    fields,
                };
                if state
                    .state
                    .project_store(&id)?
                    .insert("agents", &row)
                    .is_err()
                {
                    state.state.store().insert("agents", &row)?;
                }
            }
            Ok(id)
        })
        .unwrap();
        context.project = Some(project.clone());
        let call = |args: &[&str]| {
            let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let mut output = Vec::new();
            let result = super::super::imp::project(&argv, &context, &mut output);
            (result, String::from_utf8(output).unwrap())
        };
        // A person sets the network; the answer names the new mode, the
        // old one, and that running turns keep theirs.
        let (result, output) = call(&["project", "limits", "set", "sandbox.network=none"]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains(r#""network":"none""#), "{output}");
        assert!(output.contains(r#""previous":"full""#), "{output}");
        assert!(output.contains("next turns only"), "{output}");
        assert!(output.contains("下一回合起生效"), "{output}");
        let stored = with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            let record = state.state.store().get("projects", &project)?.unwrap();
            Ok(
                wefton_contracts::launch_answer::project_network(&record.fields)
                    .unwrap_or("?")
                    .to_owned(),
            )
        })
        .unwrap();
        assert_eq!(stored, "none");
        // One audit line, before/after.
        let events = with_services(&context, context.project.as_deref(), |set, _| {
            let (state, _) = inputs_of(set)?;
            Ok(state
                .state
                .audit()
                .read_since(0, &mut |_| {})?
                .into_iter()
                .filter(|event| event.action == "policy.network_set")
                .collect::<Vec<_>>())
        })
        .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].actor, "human:test");
        // allowlist stays refused, like at open; nothing else sets.
        let (result, _) = call(&["project", "limits", "set", "sandbox.network=allowlist"]);
        assert_eq!(
            result.unwrap_err().details.get("reason"),
            Some(&JsonValue::String("network_invalid".into()))
        );
        let (result, _) = call(&[
            "project",
            "limits",
            "set",
            "sandbox.network=full",
            "memory.worker=6g",
        ]);
        assert!(
            result.unwrap_err().message.contains("on its own"),
            "network sets alone"
        );
        let (result, _) = call(&["project", "limits", "set", "sandbox.backend=x"]);
        assert!(result.is_err());
        // A worker cannot; the lead with the lease can.
        let worker = "agent:agent_0123456789abcdef0123456789abcde2";
        let (result, _) = call(&[
            "project",
            "limits",
            "set",
            "sandbox.network=full",
            "--actor",
            worker,
        ]);
        assert!(result.is_err());
        // The lead sets it too, under the same rule as every other
        // `limits set` (a leader role; the lease is not asked).
        let leader = "agent:agent_0123456789abcdef0123456789abcde1";
        let (result, output) = call(&[
            "project",
            "limits",
            "set",
            "sandbox.network=full",
            "--actor",
            leader,
        ]);
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains(r#""network":"full""#), "{output}");
        // Status and doctor show the same map through the one function.
        let networks = crate::app_entry::n01_status::project_networks(&root);
        assert_eq!(
            networks["projects"][&project],
            serde_json::json!("full"),
            "{networks}"
        );
        assert_eq!(
            networks["truncated"],
            serde_json::json!(false),
            "{networks}"
        );
    }
}
