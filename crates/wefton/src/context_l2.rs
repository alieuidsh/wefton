use std::collections::BTreeMap;
use wefton_cli::cli_output::ExitCode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::l1_rules::L2_PAGE_MAX_BYTES;
use wefton_session_rules::role_prompts::l2_details_page_for;

/// True when `argv` is a pure read-only L2 role-details query
/// (`wefton context show --role <role> [--offset <N>] [--json]`) that requires
/// zero host state, filesystem access, or data directory. A shape
/// predicate for the context command's own fast path, not a role rule.
pub fn is_standalone_role_l2_request(argv: &[String]) -> bool {
    if argv.first().map(String::as_str) != Some("context")
        || argv.get(1).map(String::as_str) != Some("show")
    {
        return false;
    }
    let mut saw_role = false;
    let mut i = 2;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--json" {
            i += 1;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--role=") {
            if val.is_empty() || val.contains('\0') {
                return false;
            }
            saw_role = true;
            i += 1;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--offset=") {
            if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            i += 1;
            continue;
        }
        if arg == "--role" {
            let Some(val) = argv.get(i + 1) else {
                return false;
            };
            if val.is_empty() || val.starts_with("--") || val.contains('\0') {
                return false;
            }
            saw_role = true;
            i += 2;
            continue;
        }
        if arg == "--offset" {
            let Some(val) = argv.get(i + 1) else {
                return false;
            };
            if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            i += 2;
            continue;
        }
        return false;
    }
    saw_role
}

fn parse_offset(raw: Option<&str>) -> Result<usize, WeftonError> {
    let Some(raw) = raw else {
        return Ok(0);
    };
    raw.parse::<usize>().map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "invalid --offset value `{raw}`: expected non-negative byte offset / 無效的 --offset 值 `{raw}`：需為非負位元組位移"
        ),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("l2_page_offset_invalid".into()),
        )]),
    })
}

fn io_err(err: impl ToString) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: err.to_string(),
        details: BTreeMap::new(),
    }
}

/// Renders one on-demand L2 role-details page (strictly `<= 8192` bytes total
/// including any next-page hint or JSON envelope).
pub fn write_role_l2_page(
    role: &str,
    offset_raw: Option<&str>,
    max_bytes_raw: Option<&str>,
    json_output: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    write_role_l2_page_for(
        wefton_mods::core::builtin_texts(),
        &[],
        role,
        offset_raw,
        max_bytes_raw,
        json_output,
        out,
    )
}

/// Renders one on-demand L2 role-details page from a loaded mod's texts.
pub fn write_role_l2_page_for(
    texts: &wefton_mods::model::ModTexts,
    selectors: &[(&str, Option<&str>)],
    role: &str,
    offset_raw: Option<&str>,
    max_bytes_raw: Option<&str>,
    json_output: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let offset = parse_offset(offset_raw)?;
    let max_bytes =
        crate::project_memory_command::parse_max_bytes(max_bytes_raw)?.min(L2_PAGE_MAX_BYTES);
    let mut flags = selectors.to_vec();
    if let Some(raw) = max_bytes_raw {
        flags.push(("max-bytes", Some(raw)));
    }
    if !json_output {
        let mut page = l2_details_page_for(texts, role, offset, max_bytes, &flags)?;
        if page.text.len() == max_bytes && !page.text.ends_with('\n') {
            // A zero cap selects the default in l2_details_page_for.
            if max_bytes == 1 {
                return Err(page_too_small());
            }
            page = l2_details_page_for(texts, role, offset, max_bytes - 1, &flags)?;
        }
        if page.text.ends_with('\n') {
            write!(out, "{}", page.text).map_err(io_err)?;
        } else {
            writeln!(out, "{}", page.text).map_err(io_err)?;
        }
        return Ok(ExitCode::Success);
    }

    write_json_page(max_bytes, out, |cap| {
        let page = l2_details_page_for(texts, role, offset, cap, &flags)?;
        let value = serde_json::json!({
            "role": page.role,
            "offset": page.offset,
            "bytes": page.bytes,
            "totalBytes": page.total_bytes,
            "nextOffset": page.next_offset,
            "nextPageHint": page.next_page_hint,
            "text": page.text,
        });
        Ok(value)
    })
}

fn page_too_small() -> WeftonError {
    task_error(
        "l2_page_cap_too_small",
        "Increase --max-bytes to fit a complete L2 page",
        "請提高 --max-bytes 以容納完整的 L2 分頁",
    )
}

// Try the complete tail first. Cutting it can add a continuation twice
// (in the text and in nextPageHint). For cut pages, search the actual
// encoded sizes, including escaping and the final newline.
fn write_json_page(
    max_bytes: usize,
    out: &mut dyn std::io::Write,
    render: impl Fn(usize) -> Result<serde_json::Value, WeftonError>,
) -> Result<ExitCode, WeftonError> {
    let (mut low, mut high) = (1, max_bytes);
    let mut cap = high;
    let mut best = None;
    while low <= high {
        match render(cap) {
            Ok(value) => {
                let encoded = serde_json::to_string(&value).map_err(io_err)?;
                if encoded.len() < max_bytes {
                    best = Some(encoded);
                    low = cap + 1;
                } else {
                    high = cap - 1;
                }
            }
            Err(err)
                if matches!(err.details.get("reason"), Some(JsonValue::String(reason))
                if matches!(reason.as_str(), "l2_page_cap_too_small" | "project_memory_cap_too_small")) =>
            {
                low = cap + 1;
            }
            Err(err) => return Err(err),
        }
        cap = low.midpoint(high);
    }
    let encoded = best.ok_or_else(page_too_small)?;
    writeln!(out, "{encoded}").map_err(io_err)?;
    Ok(ExitCode::Success)
}

fn task_error(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

/// Resolves the L2 texts for `context show --role`: the named task's recorded
/// mod, else the named agent's task mod, else the project's choice, else the
/// built-in texts. A recorded copy that is missing or no longer matches its
/// digest is refused, never silently replaced by the built-in one.
pub fn resolve_role_texts(
    context: &wefton_feature_ports::commands::GlobalContext,
    project_override: Option<&str>,
    agent: Option<&str>,
    task: Option<&str>,
) -> Result<wefton_mods::model::ModTexts, WeftonError> {
    use wefton_state_ports::store::{Bounded, StatePorts};
    let builtin = || wefton_mods::core::builtin_texts().clone();
    let store = wefton_host_state::mod_store::FileModStore;
    let texts_for_digest = |digest: &str| -> Result<wefton_mods::model::ModTexts, WeftonError> {
        if digest == wefton_mods::core::builtin_selection().digest {
            return Ok(builtin());
        }
        Ok(wefton_mods::load_installed(&store, &context.data_dir, digest)?.into_effective_texts())
    };
    let state = crate::project_memory_command::open_memory_state(&context.data_dir)?;
    if let Some(task_id) = task {
        let projects = if let Some(project) = project_override {
            state
                .store()
                .get("projects", project)?
                .into_iter()
                .collect()
        } else {
            let Bounded::Complete(projects) =
                state
                    .store()
                    .list_bounded("projects", &|_| true, 4096, 4096)?
            else {
                return Err(task_error(
                    "mod_project_required",
                    "too many projects to search, pass --project",
                    "專案過多，請指定 --project",
                ));
            };
            projects
        };
        let mut found = None;
        for project in projects {
            if let Some(row) = state.project_store(&project.id)?.get("tasks", task_id)?
                && found.replace(row).is_some()
            {
                return Err(task_error(
                    "task_id_ambiguous",
                    "task id is ambiguous, pass --project",
                    "任務編號不唯一，請指定 --project",
                ));
            }
        }
        let row =
            found.ok_or_else(|| task_error("task_not_found", "task not found", "找不到任務"))?;
        let Some(recorded) = row.fields.get("mod") else {
            return Ok(builtin());
        };
        let selection = wefton_mods::ModSelection::from_json(recorded).ok_or_else(|| {
            task_error(
                "task_mod_invalid",
                "the task's recorded mod is malformed",
                "任務記錄的 mod 已損壞",
            )
        })?;
        return texts_for_digest(&selection.digest);
    }
    let project = project_override
        .map(str::to_owned)
        .or_else(|| context.project.clone())
        .filter(|name| !name.trim().is_empty());
    if let Some(agent_id) = agent
        && let Some(project) = project.clone()
    {
        let store = state.project_store(&project)?;
        let Bounded::Complete(owned) = store.list_bounded(
            "tasks",
            &|row| {
                row.fields.get("assignee") == Some(&JsonValue::String(agent_id.to_owned()))
                    && !matches!(
                        row.fields.get("state"),
                        Some(JsonValue::String(state)) if state == "DONE" || state == "CANCELLED"
                    )
            },
            4096,
            65536,
        )?
        else {
            return Err(task_error(
                "mod_task_required",
                "too many tasks to search, pass --task",
                "任務過多，請指定 --task",
            ));
        };
        if let Some(row) = owned.iter().min_by_key(|row| &row.id)
            && let Some(recorded) = row.fields.get("mod")
        {
            let selection = wefton_mods::ModSelection::from_json(recorded).ok_or_else(|| {
                task_error(
                    "task_mod_invalid",
                    "the task's recorded mod is malformed",
                    "任務記錄的 mod 已損壞",
                )
            })?;
            return texts_for_digest(&selection.digest);
        }
    }
    let Some(project) = project else {
        return Ok(builtin());
    };
    let record = state
        .store()
        .get("projects", &project)?
        .ok_or_else(|| task_error("mod_project_missing", "Project not found", "找不到專案"))?;
    let selection = match record.fields.get("policy") {
        Some(JsonValue::Object(policy)) => policy
            .get("mod")
            .and_then(wefton_mods::ModSelection::from_json),
        _ => None,
    };
    match selection {
        Some(selection) => texts_for_digest(&selection.digest),
        None => Ok(builtin()),
    }
}

/// Renders one on-demand L2 project-memory page for the authenticated host caller
/// (strictly `<= max_bytes`, defaulting to 8 KiB and capped at 32 KiB per PM-03 / SPEC-PM09).
pub fn write_memory_l2_page(
    context: &wefton_feature_ports::commands::GlobalContext,
    project_override: Option<&str>,
    offset_raw: Option<&str>,
    max_bytes_raw: Option<&str>,
    json_output: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let caller = crate::project_memory_command::host_authenticated_caller()?;
    write_memory_l2_page_for_caller(
        context,
        &caller,
        project_override,
        offset_raw,
        max_bytes_raw,
        json_output,
        out,
    )
}

/// Renders one on-demand L2 project-memory page authorized for `caller`.
pub(crate) fn write_memory_l2_page_for_caller(
    context: &wefton_feature_ports::commands::GlobalContext,
    caller: &wefton_projects::project_memory::MemoryCaller,
    project_override: Option<&str>,
    offset_raw: Option<&str>,
    max_bytes_raw: Option<&str>,
    json_output: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let project_id = project_override
        .map(str::to_owned)
        .or_else(|| context.project.clone())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            crate::context_defaults::usage_error(wefton_cli::ui_text::pick(
                "--memory requires --project <id>",
                "--memory 需要搭配 --project <id>",
            ))
        })?;
    let offset = parse_offset(offset_raw)?;
    let max_bytes = crate::project_memory_command::parse_max_bytes(max_bytes_raw)?;
    let state = crate::project_memory_command::open_memory_state(&context.data_dir)?;
    let entries = wefton_projects::project_memory::list_memory(&state, &project_id, caller)?;
    let data_dir = crate::project_memory_command::page_data_dir(context);
    if !json_output {
        return crate::project_memory_command::write_plain_page(
            &entries,
            &project_id,
            offset,
            max_bytes,
            data_dir,
            out,
        );
    }
    write_json_page(max_bytes, out, |cap| {
        let page = wefton_session_rules::project_memory::render_memory_page_for(
            &entries,
            &project_id,
            offset,
            cap,
            data_dir,
        )?;
        let value = serde_json::json!({
            "projectId": page.project_id,
            "offset": page.offset,
            "bytes": page.bytes,
            "totalBytes": page.total_bytes,
            "nextOffset": page.next_offset,
            "nextPageHint": page.next_page_hint,
            "text": page.text,
        });
        Ok(value)
    })
}
