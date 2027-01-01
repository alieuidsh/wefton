use crate::n01_commands::shared::{Flags, failure, io_failure};
use std::{
    io::Write,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_foundation::{
    core_error::{ErrorCode, JsonValue, WeftonError},
    deadline,
};
use wefton_state_ports::{
    reminders::{self, PROMISES},
    store::{
        AuditedChange, InsertRecord, StatePorts, StorePort, StoredRecord, project_lock::ProjectLock,
    },
};

const PAGE: usize = 64;

fn invalid(message: &str) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        message,
        "promise_arguments_invalid",
    )
}

pub(super) fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let (verb, declared, operands) = match args.get(1).map(String::as_str) {
        Some("add") => ("add", flags::PROMISE_ADD, 1),
        Some("list") => ("list", flags::PROMISE_LIST, 0),
        Some("done") => ("done", flags::PROMISE_DONE, 1),
        _ => {
            return Err(invalid(
                "Use promise add, list or done. / 請使用 promise add、list 或 done。",
            ));
        }
    };
    let flags = Flags::parse_declared(&args[2..], declared)?;
    if flags.words.len() != operands
        || flags.all("due").len() > 1
        || flags.all("task").len() > 1
        || flags.all("request-id").len() > 1
    {
        return Err(invalid(
            "Check the promise arguments. / 請檢查承諾指令的參數。",
        ));
    }
    let project = flags.project_required(context)?;
    let actor = flags.actor(context)?;
    if !matches!(
        crate::context_command::check_bound_actor(&actor, &crate::context_command::agent_binding()),
        crate::context_command::BoundActor::Allowed
    ) {
        return Err(forbidden());
    }
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    let state = open(&context.data_dir)?;
    let store = state.project_store(&project)?;
    let lock = ProjectLock::acquire(state.store(), &project)?;
    let registry = wefton_agents::agent_registry::agent_registry(
        state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    if !crate::next_commands::leader_round_actor(&registry, &project, &actor)? {
        return Err(forbidden());
    }
    let mut already_done = false;
    let rows = match verb {
        "add" => vec![add(store, &project, &flags)?],
        "done" => vec![done(store, &project, &flags.words[0], &mut already_done)?],
        _ => store.list_page(PROMISES, flags.value("after").unwrap_or(""), PAGE + 1)?,
    };
    lock.release()?;
    let json = flags.has_json();
    for row in rows.iter().take(PAGE) {
        print(row, &actor, json, already_done, out)?;
    }
    if rows.len() > PAGE {
        let mut next =
            wefton_foundation::next_command::PrintedCommand::wefton(&["promise", "list"])
                .flag("project", &project)
                .flag("actor", &actor)
                .flag("after", &rows[PAGE - 1].id);
        if json {
            next = next.raw("--json");
        }
        let next = crate::next_commands::command_at_data_dir(
            next.to_string(),
            &context.data_dir,
            &context.data_source,
        );
        if json {
            writeln!(out, "{}", serde_json::json!({"next":next})).map_err(io_failure)?;
        } else if actor.starts_with("agent:") {
            writeln!(out, "More: {next}").map_err(io_failure)?;
        } else {
            writeln!(out, "More / 更多：{next}").map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

fn forbidden() -> WeftonError {
    failure(
        ErrorCode::Forbidden,
        "Only a human or the current project leader may manage promises. Check wefton leader status --project <id>. / 只有人員或目前的專案領導者能管理承諾。",
        "promise_forbidden",
    )
}

fn open(root: &Path) -> Result<Arc<dyn StatePorts>, WeftonError> {
    use wefton_state_ports::filesystem::LocalFolderGuard as _;
    wefton_host_state::core_synced_folders::SyncedFolderGuard.assert_local_folder(root)?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let timeout = Duration::from_secs(10);
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: root.into(),
            lock_timeout: timeout,
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: timeout,
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    Ok(Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
            root,
        )?),
        Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials),
    )))
}

fn add(store: &dyn StorePort, project: &str, flags: &Flags) -> Result<StoredRecord, WeftonError> {
    let text = flags.words[0].trim();
    if text.is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
        return Err(invalid(
            "Use one line of up to 512 bytes for the promise. / 承諾須為一行且不超過 512 位元組。",
        ));
    }
    let when = flags
        .value("due")
        .ok_or_else(|| invalid("promise add requires --due. / promise add 需要 --due。"))?;
    let now = deadline::unix_ms(SystemTime::now())
        .ok_or_else(|| invalid("Clock time is out of range. / 時鐘時間超出範圍。"))?;
    let task = flags.value("task");
    let text = wefton_foundation::redact::scrub_secrets(
        text,
        &wefton_foundation::redact::held_value_registry(),
    );
    let id = if let Some(request_id) = flags.value("request-id") {
        if request_id.trim().is_empty()
            || request_id.len() > 256
            || request_id.chars().any(char::is_control)
        {
            return Err(invalid(
                "Use a request ID of up to 256 bytes. / 請使用不超過 256 位元組的請求編號。",
            ));
        }
        let hash = wefton_foundation::sha256_hex(request_id.as_bytes());
        format!("promise_{}", &hash[..32])
    } else {
        let id = wefton_foundation::core_ids::new_id("promise")?;
        wefton_foundation::core_ids::opaque_id_text(&id).to_owned()
    };
    if let Some(existing) = store.get(PROMISES, &id)? {
        let original = reminders::number(&existing.fields, "dueSince").unwrap_or(now);
        if reminders::text(&existing.fields, "text") == Some(text.as_str())
            && reminders::text(&existing.fields, "taskId") == task
            && reminders::number(&existing.fields, "dueAt")
                == Some(deadline::parse(when, original)?)
        {
            return Ok(existing);
        }
        return Err(failure(
            ErrorCode::Conflict,
            "This request ID already names a different promise. / 此請求編號已用於另一項承諾。",
            "promise_request_id_reused",
        ));
    }
    let due = deadline::parse(when, now)?;
    let mut fields = std::collections::BTreeMap::from([
        ("projectId".into(), JsonValue::String(project.into())),
        ("text".into(), JsonValue::String(text)),
        ("done".into(), JsonValue::Bool(false)),
    ]);
    if let Some(task) = task {
        if !store
            .get("tasks", task)?
            .is_some_and(|row| reminders::text(&row.fields, "projectId") == Some(project))
        {
            return Err(failure(
                ErrorCode::NotFound,
                "Task not found in this project. / 在此專案中找不到任務。",
                "promise_task_not_found",
            ));
        }
        fields.insert("taskId".into(), JsonValue::String(task.into()));
    }
    reminders::set_due(&mut fields, due, now);
    Ok(store.insert(PROMISES, &InsertRecord { id, fields })?.value)
}

fn done(
    store: &dyn StorePort,
    project: &str,
    id: &str,
    already_done: &mut bool,
) -> Result<StoredRecord, WeftonError> {
    let missing = || {
        failure(
            ErrorCode::NotFound,
            "Promise not found. / 找不到承諾。",
            "promise_not_found",
        )
    };
    let mut row = store
        .get(PROMISES, id)?
        .filter(|row| reminders::text(&row.fields, "projectId") == Some(project))
        .ok_or_else(missing)?;
    *already_done = row.fields.get("done") == Some(&JsonValue::Bool(true));
    if !*already_done {
        row.fields.insert("done".into(), JsonValue::Bool(true));
        let mut changes = vec![AuditedChange::Replace {
            collection: PROMISES.into(),
            record: row,
        }];
        changes.extend(reminders::clear_due_notices(store, project, PROMISES, id)?);
        store.commit_batch(&changes)?;
        row = store.get(PROMISES, id)?.ok_or_else(missing)?;
    }
    Ok(row)
}

fn print(
    row: &StoredRecord,
    actor: &str,
    json: bool,
    already_done: bool,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let text = reminders::text(&row.fields, "text").unwrap_or("");
    let task = reminders::text(&row.fields, "taskId");
    let due = reminders::number(&row.fields, "dueAt").ok_or_else(|| {
        failure(
            ErrorCode::IntegrityFailure,
            "Promise deadline is unreadable. / 無法讀取承諾到期時間。",
            "promise_due_invalid",
        )
    })?;
    let local = deadline::display(due);
    let done = row.fields.get("done") == Some(&JsonValue::Bool(true));
    if json {
        let mut value = serde_json::json!({
            "id":row.id,"text":text,"taskId":task,"done":done,"dueAt":due,"dueLocal":local,
        });
        if already_done {
            value["alreadyDone"] = true.into();
        }
        writeln!(out, "{value}").map_err(io_failure)
    } else {
        let status = match (done, actor.starts_with("agent:")) {
            (true, _) if already_done => "already done / 早已完成",
            (true, true) => "done",
            (true, false) => "done / 已完成",
            (false, true) => "open",
            (false, false) => "open / 待完成",
        };
        let linked = task.map_or(String::new(), |task| format!(" [{task}]"));
        writeln!(out, "{}  {status}  {local}{linked}  {text}", row.id).map_err(io_failure)
    }
}
