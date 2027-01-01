use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::commands::flags::{
    Flag, PROJECT_MEMORY_ADD, PROJECT_MEMORY_LIST, PROJECT_MEMORY_REMOVE, find,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_projects::project_memory::{MemoryCaller, add_memory, list_memory, remove_memory};
use wefton_session_rules::project_memory::{
    MEMORY_L2_DEFAULT_BYTES, MEMORY_L2_MAX_BYTES, MemoryEntry, render_memory_page_for,
};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports};

const USAGE_TEXT: &str = "usage: project memory add|list|remove [--project <id>] [--text <text>] [--id <id>] [--offset <bytes>] [--max-bytes <bytes>] [--json] [--data-dir <path>] / 用法：project memory add|list|remove";

fn usage(msg: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: msg.to_string(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("usage_error".into()))]),
    }
}

#[cfg(any(target_os = "linux", windows))]
fn forbidden(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn io_err(err: impl ToString) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: err.to_string(),
        details: BTreeMap::new(),
    }
}

fn sanitize_os_user(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(64)
        .collect()
}

/// Derives the authenticated local host caller from the OS process identity,
/// never from untrusted `--actor` CLI text or `WEFTON_ACTOR`.
pub(crate) fn host_authenticated_caller() -> Result<MemoryCaller, WeftonError> {
    #[cfg(unix)]
    let user = {
        let uid = rustix::process::geteuid().as_raw();
        let uid_text = uid.to_string();
        let from_passwd = std::fs::read_to_string("/etc/passwd").ok().and_then(|raw| {
            raw.lines().find_map(|line| {
                let mut parts = line.split(':');
                let name = parts.next()?;
                let _pw = parts.next()?;
                if parts.next() == Some(uid_text.as_str()) {
                    let clean = sanitize_os_user(name);
                    (!clean.is_empty()).then_some(clean)
                } else {
                    None
                }
            })
        });
        from_passwd.unwrap_or_else(|| format!("uid-{uid}"))
    };
    #[cfg(windows)]
    let user = {
        let raw = std::env::var("USERNAME").unwrap_or_default();
        let clean = sanitize_os_user(&raw);
        if clean.is_empty() {
            "operator".to_string()
        } else {
            clean
        }
    };
    #[cfg(not(any(unix, windows)))]
    let user = "operator".to_string();

    Ok(MemoryCaller::HostOperator(format!("human:{user}")))
}

/// The host caller for one project: a bound agent acts with its own identity
/// (an agent leader never appears as human); otherwise the authenticated OS
/// operator. Reads the process binding, never `--actor` text.
pub(crate) fn host_or_bound_caller(project_id: &str) -> Result<MemoryCaller, WeftonError> {
    if let wefton_cli::caller::Binding::Agent(id) = wefton_cli::caller::binding() {
        return Ok(MemoryCaller::ChannelAgent {
            project_id: project_id.to_owned(),
            agent_id: id,
        });
    }
    host_authenticated_caller()
}

pub(crate) fn open_memory_state(
    data_dir: &Path,
) -> Result<wefton_storage::st_store::StorageStatePorts, WeftonError> {
    if data_dir.as_os_str().is_empty() || !data_dir.is_dir() {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: format!(
                "data directory `{}` does not exist / 資料目錄 `{}` 不存在",
                data_dir.display(),
                data_dir.display()
            ),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("data_dir_missing".into()),
            )]),
        });
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir)?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let locks_dir = data_dir.join("locks");
    if !locks_dir.exists() {
        let _ = pin.create_below(&locks_dir);
    }
    let credentials = wefton_host_state::signin_store::host_credential_store(data_dir, vec![])?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: data_dir.to_owned(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = open_audit_log(AuditLogOptions {
        file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: 1024 * 1024,
    });
    Ok(storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ))
}

struct ParsedArgs {
    values: BTreeMap<String, String>,
    switches: BTreeMap<String, bool>,
    words: Vec<String>,
}

fn parse_args(args: &[String], spec: &[Flag]) -> Result<ParsedArgs, WeftonError> {
    let mut values = BTreeMap::new();
    let mut switches = BTreeMap::new();
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(stripped) = arg.strip_prefix("--") {
            let (name, inline) = match stripped.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (stripped, None),
            };
            let Some(flag) = find(spec, name) else {
                // Never echo untrusted flag text into diagnostics (secret redaction).
                return Err(usage(
                    "unknown option for project memory / project memory 有未知的選項",
                ));
            };
            if flag.value.is_some() {
                if !flag.repeatable && values.contains_key(flag.name) {
                    return Err(usage(&format!(
                        "give --{} only once / --{} 僅可指定一次",
                        flag.name, flag.name
                    )));
                }
                let value = match inline {
                    Some(v) => v.to_string(),
                    None => {
                        let Some(next) = args.get(i + 1).filter(|v| !v.starts_with("--")) else {
                            return Err(usage(&format!(
                                "option --{} needs a value / 選項 --{} 需要值",
                                flag.name, flag.name
                            )));
                        };
                        i += 1;
                        next.clone()
                    }
                };
                values.insert(flag.name.to_string(), value);
            } else {
                if inline.is_some() {
                    return Err(usage(&format!(
                        "option --{} takes no value / 選項 --{} 不接受值",
                        flag.name, flag.name
                    )));
                }
                switches.insert(flag.name.to_string(), true);
            }
        } else {
            words.push(arg.to_string());
        }
        i += 1;
    }
    Ok(ParsedArgs {
        values,
        switches,
        words,
    })
}

fn resolve_project(parsed: &ParsedArgs, context: &GlobalContext) -> Result<String, WeftonError> {
    parsed
        .values
        .get("project")
        .cloned()
        .or_else(|| context.project.clone())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| usage("project id is required (--project) / 必須指定專案代碼（--project）"))
}

fn entry_json(entry: &MemoryEntry) -> serde_json::Value {
    serde_json::json!({
        "id": entry.id,
        "text": entry.text,
        "author": entry.author,
        "createdAt": entry.created_at,
    })
}

pub(crate) fn parse_max_bytes(raw: Option<&str>) -> Result<usize, WeftonError> {
    let Some(raw) = raw else {
        return Ok(MEMORY_L2_DEFAULT_BYTES);
    };
    let value = raw.parse::<usize>().map_err(|_| {
        usage(
            "invalid --max-bytes value: expected positive integer / 無效的 --max-bytes 值：需為正整數",
        )
    })?;
    if value == 0 || value > MEMORY_L2_MAX_BYTES {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!(
                "--max-bytes must be between 1 and {MEMORY_L2_MAX_BYTES} / --max-bytes 必須介於 1 與 {MEMORY_L2_MAX_BYTES} 之間"
            ),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("project_memory_cap_invalid".into()),
            )]),
        });
    }
    Ok(value)
}

fn parse_offset(raw: Option<&str>) -> Result<usize, WeftonError> {
    let Some(raw) = raw else {
        return Ok(0);
    };
    raw.parse::<usize>().map_err(|_| {
        usage(
            "invalid --offset value: expected non-negative integer / 無效的 --offset 值：需為非負整數",
        )
    })
}

fn execute_add(
    parsed: &ParsedArgs,
    context: &GlobalContext,
    project_id: &str,
    caller: &MemoryCaller,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let text = match parsed.values.get("text") {
        Some(t) if parsed.words.is_empty() => t.clone(),
        Some(_) => return Err(usage("give memory text once / 記憶內容僅可指定一次")),
        None if !parsed.words.is_empty() => parsed.words.join(" "),
        None => {
            return Err(usage(
                "memory text is required (--text <text>) / 必須提供記憶體內容（--text <文字>）",
            ));
        }
    };
    let json_out = context.json_output || parsed.switches.contains_key("json");
    let state = open_memory_state(&context.data_dir)?;
    let clock = wefton_process::clock::NativeClock;
    let added = add_memory(&state, &clock, project_id, caller, &text)?;
    if json_out {
        let payload = serde_json::json!({
            "ok": true,
            "projectId": project_id,
            "entry": entry_json(&added.entry),
            "prunedIds": added.pruned_ids,
        });
        writeln!(out, "{}", serde_json::to_string(&payload).map_err(io_err)?).map_err(io_err)?;
    } else {
        let line = format!(
            "added {} ({} pruned)",
            added.entry.id,
            added.pruned_ids.len()
        );
        writeln!(out, "{}", wefton_cli::text_table::localize("", &line)).map_err(io_err)?;
    }
    Ok(ExitCode::Success)
}

fn page_too_small() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Increase --max-bytes to fit a complete memory page / 請提高 --max-bytes 以容納完整的記憶體分頁".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("project_memory_cap_too_small".into()))]),
    }
}

pub(crate) fn page_data_dir(context: &GlobalContext) -> Option<&str> {
    context
        .data_dir
        .to_str()
        .filter(|_| context.data_source == "flag")
}

pub(crate) fn write_plain_page(
    entries: &[MemoryEntry],
    project: &str,
    offset: usize,
    cap: usize,
    data_dir: Option<&str>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // A complete document already contains its final newline.
    let mut page = render_memory_page_for(entries, project, offset, cap, data_dir)?;
    if page.next_offset.is_some() {
        // A cut page needs a visible hint and one byte for the CLI newline.
        if page.text.len() == cap {
            page =
                render_memory_page_for(entries, project, offset, cap.saturating_sub(1), data_dir)?;
        }
        if !page
            .next_page_hint
            .as_ref()
            .is_some_and(|hint| page.text.ends_with(hint))
        {
            return Err(page_too_small());
        }
        page.text.push('\n');
    }
    if page.text.len() > cap {
        return Err(page_too_small());
    }
    out.write_all(page.text.as_bytes()).map_err(io_err)?;
    Ok(ExitCode::Success)
}

// Byte offsets refer to item starts in the compact comma-separated sequence
// inside the entries array. No item is split across responses.
fn json_page(
    entries: &[MemoryEntry],
    project: &str,
    offset: usize,
    cap: usize,
) -> Result<String, WeftonError> {
    let items: Vec<_> = entries.iter().map(entry_json).collect();
    let mut positions = vec![0];
    let mut end = 0;
    for (i, item) in items.iter().enumerate() {
        end += serde_json::to_vec(item).map_err(io_err)?.len() + usize::from(i + 1 < items.len());
        positions.push(end);
    }
    let start = positions.binary_search(&offset).map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Use the nextOffset from a memory page / 請使用記憶體分頁傳回的 nextOffset".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("project_memory_offset_out_of_range".into()),
        )]),
    })?;
    let encode = |stop: usize| {
        let next = (stop < items.len()).then_some(positions[stop]);
        serde_json::to_string(&serde_json::json!({
            "ok": true, "projectId": project, "count": stop-start,
            "entries": &items[start..stop], "nextOffset": next,
        }))
        .map_err(io_err)
    };
    let mut low = (start + 1).min(items.len());
    let mut high = items.len();
    while low < high {
        let mid = (low + high).div_ceil(2);
        if encode(mid)?.len() < cap {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let page = encode(low)?;
    if page.len() >= cap {
        return Err(page_too_small());
    }
    Ok(page)
}

fn execute_list(
    parsed: &ParsedArgs,
    context: &GlobalContext,
    project_id: &str,
    caller: &MemoryCaller,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if !parsed.words.is_empty() {
        return Err(usage(USAGE_TEXT));
    }
    let offset = parse_offset(parsed.values.get("offset").map(String::as_str))?;
    let max_bytes = parse_max_bytes(parsed.values.get("max-bytes").map(String::as_str))?;
    let json_out = context.json_output || parsed.switches.contains_key("json");
    let state = open_memory_state(&context.data_dir)?;
    let entries = list_memory(&state, project_id, caller)?;
    if !json_out {
        return write_plain_page(
            &entries,
            project_id,
            offset,
            max_bytes,
            page_data_dir(context),
            out,
        );
    }
    let encoded = if parsed.values.contains_key("max-bytes") || parsed.values.contains_key("offset")
    {
        json_page(&entries, project_id, offset, max_bytes)?
    } else {
        serde_json::to_string(&serde_json::json!({
            "ok": true,
            "projectId": project_id,
            "count": entries.len(),
            "entries": entries.iter().map(entry_json).collect::<Vec<_>>(),
        }))
        .map_err(io_err)?
    };
    writeln!(out, "{encoded}").map_err(io_err)?;
    Ok(ExitCode::Success)
}

/// Host CLI entry point (`wefton project memory add|list|remove`).
/// Always derives the caller from the authenticated OS operator, never from `--actor`.
pub(crate) fn memory(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let action = argv.get(2).map(String::as_str);
    let tail = argv.get(3..).unwrap_or_default();
    match action {
        Some("add") => {
            let parsed = parse_args(tail, PROJECT_MEMORY_ADD)?;
            let project_id = resolve_project(&parsed, context)?;
            let caller = host_or_bound_caller(&project_id)?;
            execute_add(&parsed, context, &project_id, &caller, out)
        }
        Some("list") => {
            let parsed = parse_args(tail, PROJECT_MEMORY_LIST)?;
            let project_id = resolve_project(&parsed, context)?;
            let caller = host_or_bound_caller(&project_id)?;
            execute_list(&parsed, context, &project_id, &caller, out)
        }
        Some("remove") => {
            let parsed = parse_args(tail, PROJECT_MEMORY_REMOVE)?;
            if parsed.words.len() + usize::from(parsed.values.contains_key("id")) > 1 {
                return Err(usage("give one memory entry id / 僅可指定一個記憶編號"));
            }
            let project_id = resolve_project(&parsed, context)?;
            let caller = host_or_bound_caller(&project_id)?;
            let entry_id = parsed
                .values
                .get("id")
                .cloned()
                .or_else(|| parsed.words.first().cloned())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    usage("entry id is required (<entry-id> or --id) / 必須指定項目代碼")
                })?;
            let json_out = context.json_output || parsed.switches.contains_key("json");
            let state = open_memory_state(&context.data_dir)?;
            let removed = remove_memory(&state, &project_id, &caller, &entry_id)?;
            if json_out {
                let payload = serde_json::json!({
                    "ok": true,
                    "projectId": project_id,
                    "removed": true,
                    "entry": entry_json(&removed),
                });
                writeln!(out, "{}", serde_json::to_string(&payload).map_err(io_err)?)
                    .map_err(io_err)?;
            } else {
                writeln!(out, "removed {}", removed.id).map_err(io_err)?;
            }
            Ok(ExitCode::Success)
        }
        _ => Err(usage(USAGE_TEXT)),
    }
}

/// Authenticated sandboxed worker-channel entry point for project memory.
/// Allows `project memory list`, `context show --memory`, and `project memory add`
/// scoped strictly to `(channel_project, channel_agent)`. Refuses `--actor`,
/// cross-project requests, and `project memory remove`.
#[cfg(any(target_os = "linux", windows))]
/// Serves a worker's on-demand L2 fetch for its own task's recorded mod.
/// The task must belong to the channel project and be assigned to the
/// channel agent; anything else is refused.
fn serve_worker_role_l2(
    parsed: &ParsedArgs,
    context: &GlobalContext,
    channel_project: &str,
    channel_agent: &str,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_state_ports::store::StatePorts;
    let role = parsed
        .values
        .get("role")
        .map(String::as_str)
        .ok_or_else(|| {
            forbidden(
                "project_memory_worker_refused",
                "worker context request refused",
                "拒絕工作者的脈絡查詢請求",
            )
        })?;
    let task_id = parsed
        .values
        .get("task")
        .map(String::as_str)
        .ok_or_else(|| {
            forbidden(
                "project_memory_worker_refused",
                "worker role fetch must name its task",
                "工作者細則查詢必須指定任務",
            )
        })?;
    if parsed.values.contains_key("project")
        || parsed.values.contains_key("agent")
        || parsed.switches.contains_key("memory")
    {
        return Err(forbidden(
            "project_memory_worker_refused",
            "worker role fetch takes --role, --task, --offset and --json only",
            "工作者細則查詢僅接受 --role、--task、--offset 與 --json",
        ));
    }
    let state = open_memory_state(&context.data_dir)?;
    let owned = state
        .project_store(channel_project)?
        .get("tasks", task_id)?
        .is_some_and(|row| {
            row.fields.get("projectId") == Some(&JsonValue::String(channel_project.to_owned()))
                && row.fields.get("assignee") == Some(&JsonValue::String(channel_agent.to_owned()))
        });
    if !owned {
        return Err(forbidden(
            "project_memory_forbidden",
            "worker may only fetch role details for its own task",
            "工作者僅可查詢所屬任務的角色細則",
        ));
    }
    let texts =
        crate::context_l2::resolve_role_texts(context, Some(channel_project), None, Some(task_id))?;
    crate::context_l2::write_role_l2_page_for(
        &texts,
        &[("task", Some(task_id))],
        role,
        parsed.values.get("offset").map(String::as_str),
        parsed.values.get("max-bytes").map(String::as_str),
        parsed.switches.contains_key("json"),
        out,
    )
}

pub fn dispatch_worker(
    argv: &[String],
    context: &GlobalContext,
    channel_project: &str,
    channel_agent: &str,
    out: &mut dyn Write,
    _permit: &crate::channel_permission::Permit,
) -> Result<ExitCode, WeftonError> {
    if !crate::worker_cli_wire::valid_request(argv)
        || argv
            .iter()
            .any(|arg| arg == "--actor" || arg.starts_with("--actor="))
    {
        return Err(forbidden(
            "project_memory_worker_refused",
            "worker project memory request refused",
            "拒絕工作者的專案記憶體請求",
        ));
    }
    let caller = MemoryCaller::ChannelAgent {
        project_id: channel_project.to_string(),
        agent_id: channel_agent.to_string(),
    };
    match argv.first().map(String::as_str) {
        Some("project") => {
            if argv.get(1).map(String::as_str) != Some("memory") {
                return Err(forbidden(
                    "project_memory_worker_refused",
                    "worker project memory request refused",
                    "拒絕工作者的專案記憶體請求",
                ));
            }
            let action = argv.get(2).map(String::as_str);
            let tail = argv.get(3..).unwrap_or_default();
            match action {
                Some("list") => {
                    let parsed = parse_args(tail, PROJECT_MEMORY_LIST)?;
                    let requested = parsed
                        .values
                        .get("project")
                        .map(String::as_str)
                        .unwrap_or(channel_project);
                    if requested != channel_project {
                        return Err(forbidden(
                            "project_memory_forbidden",
                            "worker may only read project memory of its own project",
                            "工作者僅可讀取所屬專案的記憶體",
                        ));
                    }
                    execute_list(&parsed, context, channel_project, &caller, out)
                }
                Some("add") => {
                    let parsed = parse_args(tail, PROJECT_MEMORY_ADD)?;
                    let requested = parsed
                        .values
                        .get("project")
                        .map(String::as_str)
                        .unwrap_or(channel_project);
                    if requested != channel_project {
                        return Err(forbidden(
                            "project_memory_forbidden",
                            "worker may only write project memory of its own project",
                            "工作者僅可寫入所屬專案的記憶體",
                        ));
                    }
                    execute_add(&parsed, context, channel_project, &caller, out)
                }
                _ => Err(forbidden(
                    "project_memory_remove_host_only",
                    "removing project memory entries is host-only",
                    "移除專案記憶體項目僅限主機操作",
                )),
            }
        }
        Some("context") => {
            if argv.get(1).map(String::as_str) != Some("show") {
                return Err(forbidden(
                    "project_memory_worker_refused",
                    "worker context request refused",
                    "拒絕工作者的脈絡查詢請求",
                ));
            }
            let tail = argv.get(2..).unwrap_or_default();
            let parsed = parse_args(tail, wefton_feature_ports::commands::flags::CONTEXT_SHOW)?;
            if parsed.values.contains_key("role") {
                return serve_worker_role_l2(&parsed, context, channel_project, channel_agent, out);
            }
            if !parsed.switches.contains_key("memory") {
                return Err(forbidden(
                    "project_memory_worker_refused",
                    "worker context request must target --memory",
                    "工作者脈絡查詢必須指定 --memory",
                ));
            }
            let requested = parsed
                .values
                .get("project")
                .map(String::as_str)
                .unwrap_or(channel_project);
            if requested != channel_project {
                return Err(forbidden(
                    "project_memory_forbidden",
                    "worker may only read project memory of its own project",
                    "工作者僅可讀取所屬專案的記憶體",
                ));
            }
            let json_out = parsed.switches.contains_key("json");
            crate::context_l2::write_memory_l2_page_for_caller(
                context,
                &caller,
                Some(channel_project),
                parsed.values.get("offset").map(String::as_str),
                parsed.values.get("max-bytes").map(String::as_str),
                json_out,
                out,
            )
        }
        _ => Err(forbidden(
            "project_memory_worker_refused",
            "worker project memory request refused",
            "拒絕工作者的專案記憶體請求",
        )),
    }
}
