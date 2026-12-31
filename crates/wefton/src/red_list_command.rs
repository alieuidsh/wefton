//! `wefton red-list add|remove|list` — manage user-added machine-wide red-list entries.
//!
//! Host-only (a human or the controlling leader on the host): refused inside
//! sandbox/worker mode with an actionable error. Every change persists to
//! `<data_dir>/red-list.txt` and is appended to `<data_dir>/audit.log`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::sha256_hex::sha256_hex;
use wefton_isolation_backends::user_red_list::{
    RedListMutation, add_user_entry_with, default_user_homes, list_user_entries, read_list_file,
    remove_user_entry_with,
};
use wefton_isolation_backends::user_red_list_safety::SafetyContext;
use wefton_state_ports::audit::sanitize_audit_event;
use wefton_state_ports::store::StorePort;
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StatePorts, default_lock_options,
};
use wefton_storage::st_must_exist::DataDirPin;
use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store};

const USAGE_EN: &str = "use: wefton red-list <add|remove|list> [<path-or-glob>] [--actor <actor>] [--project <id>] [--data-dir <path>] [--json]";
const USAGE_ZH: &str = "請使用：wefton red-list <add|remove|list> [<路徑或萬用字元>] [--actor <操作者>] [--project <id>] [--data-dir <路徑>] [--json]";

fn bilingual_error(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(zh.into())),
        ]),
    }
}

fn usage(detail: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{detail}; {USAGE_EN} / {USAGE_ZH}"),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String("usage_error".into())),
            ("message_zh_tw".into(), JsonValue::String(USAGE_ZH.into())),
        ]),
    }
}

fn io_failure(error: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("io_error".into()))]),
    }
}

fn sandbox_refusal(signal: &str) -> WeftonError {
    let signal_zh = wefton_cli::cli_context::localize_sandbox_finding(signal);
    bilingual_error(
        ErrorCode::Forbidden,
        "red_list_sandbox_refused",
        &format!(
            "red-list cannot be used inside a sandbox or worker session ({signal}); run this command on the host as a human or the controlling leader"
        ),
        &format!(
            "無法在沙盒或工人模式中使用 red-list（{signal_zh}）；請在主機上由人類或控制中的領導代理執行此指令"
        ),
    )
}

/// Host-only gate: the worker-cli data source plus the same
/// person-or-agent wall the CLI entry uses
/// ([`wefton_cli::cli_context::sandbox_evidence`]): the kernel
/// confinement, the sandbox mark, the channel or index mount, or a
/// `WEFTON_` sandbox/binding variable. One shared function, so this
/// gate cannot drift from the wall; the general look of the machine (a
/// tmpfs root, `/host`, `/work`) refuses nobody.
/// Sandbox or worker evidence for the caller's context. Shared with the
/// backup command in the binary, whose person-only gate needs it.
pub fn detect_sandbox_or_worker_mode(context: &GlobalContext) -> Option<String> {
    if context.data_source == "worker-cli" {
        return Some("worker-cli".into());
    }
    wefton_cli::cli_context::sandbox_evidence()
}

enum Action {
    Add(String),
    Remove(String),
    List,
}

struct Request {
    action: Action,
    actor: Option<String>,
    project: Option<String>,
    json: bool,
}

fn parse(argv: &[String], context: &GlobalContext) -> Result<Request, WeftonError> {
    let sub = argv.get(1).map(String::as_str).unwrap_or("");
    let route = match sub {
        "add" => flags::RED_LIST_ADD,
        "remove" => flags::RED_LIST_REMOVE,
        "list" => flags::RED_LIST_LIST,
        _ => return Err(usage("red-list needs an action: add, remove, or list")),
    };
    let mut actor: Option<String> = None;
    let mut project: Option<String> = None;
    let mut json = context.json_output;
    let mut positionals: Vec<String> = Vec::new();
    let mut items = argv.iter().skip(2);
    while let Some(arg) = items.next() {
        if let Some(flag_text) = arg.strip_prefix("--") {
            let (name, inline) = match flag_text.split_once('=') {
                Some((n, v)) => (n, Some(v.to_owned())),
                None => (flag_text, None),
            };
            if name == "data-dir" {
                if inline.is_none() {
                    items
                        .next()
                        .ok_or_else(|| usage("--data-dir needs a value"))?;
                }
                continue;
            }
            let Some(spec) = flags::find(route, name) else {
                return Err(usage(&format!("unknown flag: --{name}")));
            };
            if spec.value.is_none() {
                if inline.is_some() {
                    return Err(usage(&format!("--{name} does not take a value")));
                }
                if name == "json" {
                    json = true;
                }
                continue;
            }
            let value = match inline {
                Some(v) => v,
                None => items.next().cloned().unwrap_or_default(),
            };
            if value.is_empty() || value.starts_with("--") {
                return Err(usage(&format!("flag needs a value: --{name}")));
            }
            match name {
                "actor" => actor = Some(value),
                "project" => project = Some(value),
                _ => return Err(usage(&format!("unknown flag: --{name}"))),
            }
        } else {
            positionals.push(arg.clone());
        }
    }
    let action = match sub {
        "add" => {
            if positionals.len() != 1 {
                return Err(usage("red-list add requires one <path-or-glob>"));
            }
            Action::Add(crate::context_defaults::translate_cli_path(
                &positionals.remove(0),
            )?)
        }
        "remove" => {
            if positionals.len() != 1 {
                return Err(usage("red-list remove requires one <path-or-glob>"));
            }
            Action::Remove(crate::context_defaults::translate_cli_path(
                &positionals.remove(0),
            )?)
        }
        "list" => {
            if !positionals.is_empty() {
                return Err(usage("red-list list does not accept positional arguments"));
            }
            Action::List
        }
        _ => unreachable!(),
    };
    Ok(Request {
        action,
        actor,
        project,
        json,
    })
}

pub(crate) fn open_root_store(
    data_dir: &Path,
) -> Option<(wefton_storage::st_store::FileStore, DataDirPin)> {
    if !data_dir.join("wefton.db").is_file() {
        return None;
    }
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir).ok()?;
    Some((
        open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: data_dir.to_path_buf(),
                lock_timeout: Duration::from_secs(5),
                max_cache_bytes: 4 * 1024 * 1024,
            },
        ),
        pin,
    ))
}

/// The agent that holds the project's live leadership lease: a lease row
/// exists, is not released and has not run out. A time that cannot be read
/// is no live lease, and every unreadable or missing piece is no holder.
/// Read-only. The one reading of a leadership lease for commands that ask
/// the store directly.
pub(crate) fn live_lease_holder(data_dir: &Path, project: &str) -> Option<String> {
    if project.is_empty()
        || project.len() > 128
        || !project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let project_dir = data_dir.join("projects").join(project);
    if !project_dir.join("wefton.db").is_file() {
        return None;
    }
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(data_dir) else {
        return None;
    };
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: project_dir,
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 4 * 1024 * 1024,
        },
    );
    let Ok(Some(record)) = store.get("leases", project) else {
        return None;
    };
    active_holder(&record)
}

pub(crate) fn active_holder(record: &wefton_state_ports::store::StoredRecord) -> Option<String> {
    if record.fields.get("released") == Some(&JsonValue::Bool(true)) {
        return None;
    }
    let holder = record
        .fields
        .get("holderId")
        .or_else(|| record.fields.get("leaderId"));
    let live = wefton_agents::lease_store::expiry_time(&record.fields)
        .is_some_and(|expiry| SystemTime::now() < expiry);
    match holder {
        Some(JsonValue::String(holder)) if live && !holder.is_empty() => Some(holder.clone()),
        _ => None,
    }
}

/// The controlling leader is the agent holding a live lease on the host.
/// Only a human or that agent may change the machine-wide red list.
/// Live leader agent ids for `project_filter` (one project, or every
/// project when `None`), read from the live leases: the holder side of the
/// one leadership question for commands that read the lease store directly.
pub(crate) fn controlling_leader_ids(data_dir: &Path, project_filter: Option<&str>) -> Vec<String> {
    let Some((root_store, pin)) = open_root_store(data_dir) else {
        return Vec::new();
    };
    let project_ids: Vec<String> = match project_filter {
        Some(project) => vec![project.to_owned()],
        None => root_store
            .list("projects", &|_| true)
            .map(|rows| rows.into_iter().map(|row| row.id).collect())
            .unwrap_or_default(),
    };
    drop(pin);
    project_ids
        .iter()
        .filter_map(|project_id| live_lease_holder(data_dir, project_id))
        .collect()
}

/// The project's folder, as wefton's records have it.
#[cfg(target_os = "linux")]
pub(crate) fn project_folder(data_dir: &Path, project: &str) -> Option<PathBuf> {
    let (store, _pin) = open_root_store(data_dir)?;
    match store.get("projects", project).ok()??.fields.get("repo") {
        Some(JsonValue::String(repo)) => Some(PathBuf::from(repo)),
        _ => None,
    }
}

fn is_controlling_leader(data_dir: &Path, agent_id: &str, project_filter: Option<&str>) -> bool {
    controlling_leader_ids(data_dir, project_filter)
        .iter()
        .any(|holder| holder == agent_id)
}

/// Whether a human claim may pass here: the one person question, so a
/// made-up `human:<name>` over MCP, a channel, a binding or a sandbox
/// never counts as the person. Leader claims skip this: the lease
/// check decides them.
fn human_claim_admitted(actor: &str, on_worker_channel: bool) -> bool {
    if !wefton_policy_rules::rbac::is_human_principal(actor) {
        return true;
    }
    wefton_cli::person::admit_person(Some(actor), on_worker_channel).is_ok()
}

/// A human on the host, or the leader that controls the project: the one
/// leadership question over the live leases (this project's holder, or any
/// project's holder when no project is named). `on_worker_channel` is
/// whether the call rode worker-cli; callers without a context pass
/// false (the worker-serve channel guard refuses those anyway).
pub(crate) fn authorize_leader(
    data_dir: &Path,
    actor: Option<String>,
    project: Option<&str>,
    on_worker_channel: bool,
) -> Result<String, WeftonError> {
    let actor = actor.ok_or_else(crate::context_defaults::missing_actor)?;
    let holders = controlling_leader_ids(data_dir, project);
    if wefton_policy_rules::lead::may_lead_any(&actor, &holders)
        && human_claim_admitted(&actor, on_worker_channel)
    {
        return Ok(actor);
    }
    Err(leader_only_refusal(&holders))
}

/// Refusal for an act the controlling leader did not allow. Names the
/// controlling leader and how to ask, like every other `leader_required`.
fn leader_only_refusal(holders: &[String]) -> WeftonError {
    let first = holders.first().map(String::as_str);
    let (en, zh) = match first {
        Some(id) => {
            let ask = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
                .arg(id)
                .raw("<text>")
                .flag_raw("actor", "<actor>");
            let ask_zh =
                wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
                    .arg(id)
                    .raw("<文字>")
                    .flag_raw("actor", "<你的身分>");
            (
                format!(
                    "only the controlling leader on the host (agent:{id}) may do this; ask them with `{ask}`"
                ),
                format!(
                    "只有主機上目前控制中的負責人 (agent:{id}) 可以執行；請用 `{ask_zh}` 向其提出"
                ),
            )
        }
        None => (
            "only the controlling leader on the host may do this; ask a project leader with `wefton message send <leader-id> <text> --actor <actor>`".to_string(),
            "只有主機上目前控制中的負責人可以執行；請用 `wefton message send <負責人> <文字> --actor <你的身分>` 向專案負責人提出".to_string(),
        ),
    };
    bilingual_error(ErrorCode::Forbidden, "leader_only", &en, &zh)
}

fn authorize_host_actor(request: &Request, context: &GlobalContext) -> Result<String, WeftonError> {
    let actor = request
        .actor
        .clone()
        .or_else(|| context.actor.clone())
        .ok_or_else(crate::context_defaults::missing_actor)?;
    if wefton_cli::cli_context::is_valid_human_actor(&actor)
        && human_claim_admitted(&actor, context.data_source == "worker-cli")
    {
        return Ok(actor);
    }
    if let Some(agent_id) = actor.strip_prefix("agent:")
        && !agent_id.is_empty()
    {
        let project = request.project.as_deref().or(context.project.as_deref());
        if is_controlling_leader(&context.data_dir, agent_id, project) {
            return Ok(actor);
        }
        return Err(bilingual_error(
            ErrorCode::Forbidden,
            "red_list_actor_forbidden",
            &format!(
                "actor '{actor}' is not the controlling leader; only a human (human:<name>) or the controlling leader on the host may modify the red list"
            ),
            &format!(
                "操作者 '{actor}' 不是目前控制中的領導代理；只有主機上的人類（human:<名稱>）或控制中的領導代理可以修改紅名單"
            ),
        ));
    }
    Err(bilingual_error(
        ErrorCode::Forbidden,
        "red_list_actor_forbidden",
        &format!(
            "invalid actor '{actor}'; pass --actor human:<name> or the controlling leader agent:<id> on the host"
        ),
        &format!(
            "無效的操作者 '{actor}'；請在主機上提供 --actor human:<名稱> 或控制中的領導代理 agent:<id>"
        ),
    ))
}

fn collect_safety_context(data_dir: &Path) -> SafetyContext {
    let mut protected_work_paths = Vec::new();
    if let Some((root_store, pin)) = open_root_store(data_dir)
        && let Ok(projects) = root_store.list("projects", &|_| true)
    {
        for project in projects {
            let project_dir = data_dir.join("projects").join(&project.id);
            if !project_dir.join("wefton.db").is_file() {
                continue;
            }
            let store = open_pinned_file_store(
                &pin,
                FileStoreOptions {
                    dir: project_dir,
                    lock_timeout: Duration::from_secs(5),
                    max_cache_bytes: 4 * 1024 * 1024,
                },
            );
            if let Ok(agents) = store.list("agents", &|_| true) {
                for agent in agents {
                    let retired = matches!(
                        agent.fields.get("status"),
                        Some(JsonValue::String(s)) if s == "retired"
                    );
                    if !retired
                        && let Some(JsonValue::String(wt)) = agent.fields.get("worktree")
                        && !wt.is_empty()
                    {
                        protected_work_paths.push(PathBuf::from(wt));
                    }
                }
            }
            if let Ok(tasks) = store.list("tasks", &|_| true) {
                for task in tasks {
                    let closed = matches!(
                        task.fields.get("state"),
                        Some(JsonValue::String(s)) if s == "CLOSED"
                    );
                    if !closed {
                        for key in ["worktree", "workspace", "workDir"] {
                            if let Some(JsonValue::String(path)) = task.fields.get(key)
                                && !path.is_empty()
                            {
                                protected_work_paths.push(PathBuf::from(path));
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    let mut extra_system_paths = Vec::new();
    #[cfg(not(target_os = "linux"))]
    let extra_system_paths = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(bwrap) =
        wefton_isolation_backends::sandbox_canary::find_bwrap(std::env::var_os("PATH"))
    {
        extra_system_paths.push(bwrap);
    }
    SafetyContext {
        data_dir: data_dir.to_path_buf(),
        wefton_binary: std::env::current_exe().ok(),
        protected_work_paths,
        extra_system_paths,
    }
}

const INTENTS: &str = "red-list-intents";
const TARGET: &str = "red-list.txt";
const EDIT_LOCK: &str = "locks/red-list.lock";

fn obligation(
    actor: &str,
    action: &str,
    mutation: &RedListMutation,
) -> Result<AuditObligation, WeftonError> {
    let nonce: u128 = rand::random();
    let key = format!(
        "audit.obligation/{}",
        format!("red-list-{nonce:032x}")
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut data = BTreeMap::new();
    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    data.insert("entry".into(), JsonValue::String(mutation.entry.clone()));
    data.insert("changed".into(), JsonValue::Bool(mutation.changed));
    data.insert(
        "totalEntries".into(),
        JsonValue::Number(JsonNumber::Unsigned(mutation.total_entries as u64)),
    );
    if let Some(line) = mutation.line {
        data.insert(
            "line".into(),
            JsonValue::Number(JsonNumber::Unsigned(line as u64)),
        );
    }
    let held = wefton_foundation::redact::held_value_registry();
    let event = sanitize_audit_event(
        actor,
        action,
        &JsonValue::String("machine".into()),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &held,
    )?;
    Ok(AuditObligation {
        key,
        event,
        after_seq: 0,
    })
}

fn pending() {
    wefton_foundation::eprintln_clean!(
        "Red list saved, audit pending. Free space for audit.log and run wefton status / 紅名單已儲存，稽核待寫入。請清出空間後執行 wefton status"
    );
}

fn changed_outside() -> WeftonError {
    bilingual_error(
        ErrorCode::Conflict,
        "red_list_intent_conflict",
        "red-list.txt changed during an edit. Check the file before retrying",
        "編輯時紅名單已變更，請檢查檔案後重試",
    )
}

/// Only the file identities and the sanitized audit obligation survive a
/// crash. A pre-rename crash cancels the intent. A completed replacement
/// consumes it in the same transaction that hands delivery to the outbox.
fn finish(store: &dyn StorePort, root: &Path) -> Result<(), WeftonError> {
    let Some(intent) = store.get(INTENTS, TARGET)? else {
        return Ok(());
    };
    let installed = JsonValue::String(sha256_hex(read_list_file(root)?.as_bytes()));
    if intent.fields.get("before") == Some(&installed) {
        store.delete(INTENTS, TARGET, Some(intent.version))?;
        return Ok(());
    }
    if intent.fields.get("after") != Some(&installed) {
        return Err(changed_outside());
    }
    let Some(JsonValue::Object(event)) = intent.fields.get("event") else {
        return Err(changed_outside());
    };
    let (
        Some(JsonValue::String(actor)),
        Some(JsonValue::String(action)),
        Some(JsonValue::Object(data)),
    ) = (event.get("actor"), event.get("action"), event.get("data"))
    else {
        return Err(changed_outside());
    };
    let Some(JsonValue::String(key)) = data.get("outboxKey") else {
        return Err(changed_outside());
    };
    if !matches!(action.as_str(), "red_list.added" | "red_list.removed") {
        return Err(changed_outside());
    }
    let event = sanitize_audit_event(
        actor,
        action,
        &JsonValue::String("machine".into()),
        &JsonValue::Null,
        &JsonValue::Object(data.clone()),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    wefton_storage::st_audit_log::sync_directory(root)?;
    store.commit_audited_at_head(
        &[AuditedChange::Delete {
            collection: INTENTS.into(),
            id: TARGET.into(),
            version: intent.version,
        }],
        &[AuditObligation {
            key: key.clone(),
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}

/// Called by both live command paths, after the regular obligation relay.
/// A damaged or busy intent must not lock the person out of status.
pub(crate) fn recover(state: &dyn StatePorts, root: &Path) {
    let store = state.store();
    if !matches!(store.get(INTENTS, TARGET), Ok(Some(_))) {
        return;
    }
    let recover = || {
        let _lock = store.acquire_file_lock(Path::new(EDIT_LOCK), &default_lock_options())?;
        finish(store, root)
    };
    if let Err(error) = recover() {
        wefton_foundation::eprintln_clean!("red-list audit pending: {}", error.message);
    }
}

fn publish(
    pin: &DataDirPin,
    store: &dyn StorePort,
    obligation: AuditObligation,
    before: &str,
    after: &str,
) -> Result<(), WeftonError> {
    let root = pin.path();
    let event = wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event).clone();
    store.insert(
        INTENTS,
        &InsertRecord {
            id: TARGET.into(),
            fields: [
                (
                    "before".into(),
                    JsonValue::String(sha256_hex(before.as_bytes())),
                ),
                (
                    "after".into(),
                    JsonValue::String(sha256_hex(after.as_bytes())),
                ),
                ("event".into(), event),
            ]
            .into(),
        },
    )?;
    let write = wefton_storage::st_store::with_pinned_format_write(pin, || {
        pin.check()?;
        if root
            .join(TARGET)
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file())
            || read_list_file(root)? != before
        {
            return Err(changed_outside());
        }
        wefton_foundation::durable::replace(&root.join(TARGET), after.as_bytes())
            .map_err(io_failure)
    });
    // A final directory sync can fail after rename. Keep the intent if
    // the result is unknown, and never repeat the file mutation on relay.
    if let Err(error) = write
        && !read_list_file(root).is_ok_and(|text| text == after)
    {
        let _ = finish(store, root);
        return Err(error);
    }
    if finish(store, root).is_err() {
        pending();
    }
    Ok(())
}

/// Whether sandbox launches on this platform consume red-list entries.
/// Linux bubblewrap launches hide them; Windows worker launches do not
/// apply them yet.
fn red_list_enforced_on_this_platform() -> bool {
    !cfg!(windows)
}

fn platform_notice_en() -> Option<&'static str> {
    (!red_list_enforced_on_this_platform())
        .then_some("Windows launches do not apply red-list entries yet")
}

fn platform_notice_zh() -> Option<&'static str> {
    (!red_list_enforced_on_this_platform()).then_some("Windows 啟動目前不會套用紅名單項目")
}

fn write_mutation(
    action: &str,
    mutation: &RedListMutation,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let mut writer = wefton_foundation::redact::RedactingWriter::new(out);
    let out = &mut writer;
    let enforced = red_list_enforced_on_this_platform();
    if json {
        if action == "added" {
            let value = serde_json::json!({
                "action": action,
                "entry": mutation.entry,
                "given": mutation.given,
                "hides": mutation.hides,
                "symlinkResolved": mutation.symlink_resolved,
                "exists": mutation.exists,
                "enforcedOnThisPlatform": enforced,
                "changed": mutation.changed,
                "line": mutation.line,
                "totalEntries": mutation.total_entries,
                "file": mutation.file.to_string_lossy(),
            });
            writeln!(out, "{value}").map_err(io_failure)?;
            return Ok(());
        }
        let value = serde_json::json!({
            "action": action,
            "entry": mutation.entry,
            "changed": mutation.changed,
            "line": mutation.line,
            "totalEntries": mutation.total_entries,
            "file": mutation.file.to_string_lossy(),
        });
        writeln!(out, "{value}").map_err(io_failure)?;
        return Ok(());
    }
    let mut message = match (action, mutation.changed) {
        ("added", true) => format!(
            "added red-list entry: {} / 已新增紅名單項目：{}",
            mutation.entry, mutation.entry
        ),
        ("added", false) => format!(
            "red-list entry already present: {} / 紅名單項目已存在：{}",
            mutation.entry, mutation.entry
        ),
        ("removed", true) => format!(
            "removed red-list entry: {} / 已移除紅名單項目：{}",
            mutation.entry, mutation.entry
        ),
        _ => format!(
            "red-list entry not present: {} / 紅名單項目不存在：{}",
            mutation.entry, mutation.entry
        ),
    };
    if action == "added" {
        if mutation.symlink_resolved {
            message.push_str(&format!(
                "; given as {}, the link was resolved at add time and the target is stored / 輸入為 {}；已在新增時解析連結並儲存目標",
                mutation.given, mutation.given
            ));
        }
        // A home or variable entry hides more than its own spelling: name the
        // folders a launch hides for it (for `~/` also the data folder copy).
        if mutation.entry.starts_with("~/") || mutation.entry.starts_with('%') {
            let hides = mutation.hides.join(", ");
            message.push_str(&format!("; launches hide: {hides} / 啟動時會隱藏：{hides}"));
        }
        if !mutation.exists {
            message.push_str(
                "; the path does not exist yet: launches started after the path exists will hide it, and a sandbox already running when it appears can still see it / 該路徑目前不存在：在其出現後啟動的沙盒會將其隱藏，但在其出現時已在執行的沙盒仍可看見",
            );
        }
    }
    if let (Some(en), Some(zh)) = (platform_notice_en(), platform_notice_zh()) {
        message.push_str(&format!("; note: {en} / 注意：{zh}"));
    }
    writeln!(out, "{message}").map_err(io_failure)?;
    Ok(())
}

fn write_listing(
    listing: &wefton_isolation_backends::user_red_list::RedListListing,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let mut writer = wefton_foundation::redact::RedactingWriter::new(out);
    let out = &mut writer;
    if json {
        let entries: Vec<_> = listing
            .entries
            .iter()
            .map(|e| serde_json::json!({"line": e.line, "pattern": e.pattern}))
            .collect();
        let exceptions: Vec<_> = listing
            .exceptions
            .iter()
            .map(|e| serde_json::json!({"line": e.line, "pattern": e.pattern}))
            .collect();
        let value = serde_json::json!({
            "file": listing.file.to_string_lossy(),
            "entries": entries,
            "exceptions": exceptions,
            "precedence": "user_red_wins_over_user_exception",
            "enforcedOnThisPlatform": red_list_enforced_on_this_platform(),
        });
        writeln!(out, "{value}").map_err(io_failure)?;
        return Ok(());
    }
    if let (Some(en), Some(zh)) = (platform_notice_en(), platform_notice_zh()) {
        writeln!(out, "note: {en} / 注意：{zh}").map_err(io_failure)?;
    }
    if listing.entries.is_empty() {
        writeln!(
            out,
            "no user-added red-list entries / 尚無使用者新增的紅名單項目"
        )
        .map_err(io_failure)?;
    } else {
        for entry in &listing.entries {
            writeln!(out, "{}  (line {})", entry.pattern, entry.line).map_err(io_failure)?;
        }
        writeln!(
            out,
            "precedence: a user-added red entry wins over a user exception for the same path / 優先順序：同一路徑上，使用者新增的紅名單項目優先於使用者例外規則"
        )
        .map_err(io_failure)?;
    }
    if !listing.exceptions.is_empty() {
        writeln!(out, "exceptions / 例外規則:").map_err(io_failure)?;
        for exc in &listing.exceptions {
            writeln!(out, "!{}  (line {})", exc.pattern, exc.line).map_err(io_failure)?;
        }
    }
    Ok(())
}

fn data_dir_exists(data_dir: &Path) -> Result<(), WeftonError> {
    if data_dir.is_dir() {
        return Ok(());
    }
    Err(bilingual_error(
        ErrorCode::NotFound,
        "data_dir_not_found",
        &format!(
            "data directory '{}' does not exist; run 'wefton setup' first",
            data_dir.display()
        ),
        &format!(
            "資料目錄 '{}' 不存在；請先執行 'wefton setup'",
            data_dir.display()
        ),
    ))
}

/// Entrypoint for `wefton red-list add|remove|list`.
pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(signal) = detect_sandbox_or_worker_mode(context) {
        return Err(sandbox_refusal(&signal));
    }
    let request = parse(argv, context)?;
    match &request.action {
        Action::List => {
            let listing = list_user_entries(&context.data_dir)?;
            write_listing(&listing, request.json, out)?;
            Ok(ExitCode::Success)
        }
        Action::Add(raw) | Action::Remove(raw) => {
            let actor = authorize_host_actor(&request, context)?;
            let root = &context.data_dir;
            data_dir_exists(root)?;
            let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
            let state = crate::app_entry::n01_checks::open_base(root)?;
            let _ = wefton_storage::st_obligation_relay::prepare_command(&state)?;
            let store = state.store();
            let _lock = store.acquire_file_lock(Path::new(EDIT_LOCK), &default_lock_options())?;
            finish(store, root)?;
            let add = matches!(request.action, Action::Add(_));
            let action = if add {
                "red_list.added"
            } else {
                "red_list.removed"
            };
            let commit = |mutation: &RedListMutation, before: &str, after: &str| {
                publish(
                    &pin,
                    store,
                    obligation(&actor, action, mutation)?,
                    before,
                    after,
                )
            };
            let mutation = if add {
                add_user_entry_with(
                    root,
                    raw,
                    &default_user_homes(),
                    &collect_safety_context(root),
                    commit,
                )?
            } else {
                remove_user_entry_with(root, raw, commit)?
            };
            // A no-op skips publish, but the command is still a write
            // command and must refuse an incompatible store.
            if !mutation.changed {
                wefton_storage::st_store::with_pinned_format_write(&pin, || Ok(()))?;
            }
            write_mutation(
                if add { "added" } else { "removed" },
                &mutation,
                request.json,
                out,
            )?;
            Ok(ExitCode::Success)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leader_only_refusal_names_the_controlling_leader_and_how_to_ask() {
        let error = super::leader_only_refusal(&["lead-9".to_string()]);
        assert!(
            error.message.contains("agent:lead-9"),
            "the holder is named: {error:?}"
        );
        assert!(
            error.message.contains("wefton message send lead-9"),
            "the ask path is named: {error:?}"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("leader_only".into()))
        );
        let lonely = super::leader_only_refusal(&[]);
        assert!(
            lonely.message.contains("wefton message send <leader-id>"),
            "without a holder the ask path stays generic: {lonely:?}"
        );
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn fresh_data_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("user-red-list-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The spelling `red-list` stores for a native path: Windows paths use
    /// forward slashes and an uppercase drive letter.
    fn stored_spelling(native: &Path) -> String {
        let text = native.to_string_lossy();
        if cfg!(windows) {
            let mut text = text.replace('\\', "/");
            text[..1].make_ascii_uppercase();
            text
        } else {
            text.into_owned()
        }
    }

    fn host_context(data_dir: &Path) -> GlobalContext {
        GlobalContext {
            data_dir: data_dir.to_path_buf(),
            data_source: "host-test".into(),
            actor: Some("human:tester".into()),
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    #[test]
    fn model_claim_edits_no_red_list() {
        let dir = fresh_data_dir("model-host");
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: dir.clone(),
            data_source: String::new(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        };
        let request = Request {
            action: Action::List,
            actor: Some("model:atlas".into()),
            project: None,
            json: false,
        };
        assert!(authorize_host_actor(&request, &context).is_err());
        let bad = Request {
            action: Action::List,
            actor: Some("bogus".into()),
            project: None,
            json: false,
        };
        assert!(authorize_host_actor(&bad, &context).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_claim_authorizes_no_red_list() {
        let dir = fresh_data_dir("model");
        assert_eq!(
            authorize_leader(&dir, Some("human:op".into()), None, false).unwrap(),
            "human:op"
        );
        assert!(authorize_leader(&dir, Some("model:atlas".into()), None, false).is_err());
        assert!(authorize_leader(&dir, Some("bogus".into()), None, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lease_whose_time_cannot_be_read_is_not_live() {
        let data = tempfile::tempdir().unwrap();
        let store = wefton_storage::st_store::open_file_store(FileStoreOptions {
            dir: data.path().join("projects").join("p1"),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        });
        for (expiry, live) in [
            ("2999-01-01T00:00:00.000Z", true),
            ("2000-01-01T00:00:00.000Z", false),
            ("invalid", false),
            ("never", false),
            ("9999", false),
        ] {
            let _ = store.delete("leases", "p1", None);
            store
                .insert(
                    "leases",
                    &wefton_state_ports::store::InsertRecord {
                        id: "p1".into(),
                        fields: [
                            ("leaderId".into(), JsonValue::String("lead-1".into())),
                            ("expiresAt".into(), JsonValue::String(expiry.into())),
                        ]
                        .into(),
                    },
                )
                .unwrap();
            assert_eq!(
                live_lease_holder(data.path(), "p1").as_deref() == Some("lead-1"),
                live,
                "{expiry}"
            );
        }
    }

    #[test]
    fn worker_channel_is_refused_with_actionable_error() {
        let dir = fresh_data_dir("refused");
        let context = GlobalContext {
            data_source: "worker-cli".into(),
            ..host_context(&dir)
        };
        let mut out = Vec::new();
        let error = run(
            &argv(&["red-list", "add", "/tmp/user-red-list-nope"]),
            &context,
            &mut out,
        )
        .expect_err("sandbox/worker use must be refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_sandbox_refused".into())),
            "{error:?}"
        );
        assert!(error.message.contains("host"), "{error:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_list_remove_round_trip_audits_changes() {
        let dir = fresh_data_dir("round-trip");
        let project =
            std::env::temp_dir().join(format!("user-red-list-{}-projB", std::process::id()));
        let _ = std::fs::remove_dir_all(&project);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("secret.txt"), b"fixture").unwrap();
        let context = host_context(&dir);
        let mut out = Vec::new();
        // The native spelling goes in; the stored spelling is listed.
        let entry = project.to_string_lossy().into_owned();
        let stored = stored_spelling(&project);
        let result = run(&argv(&["red-list", "add", &entry]), &context, &mut out).unwrap();
        assert_eq!(result, ExitCode::Success);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&stored), "{text}");
        assert!(
            dir.join("red-list.txt").is_file(),
            "the entry survives restarts as a plain file"
        );

        let mut listed = Vec::new();
        run(&argv(&["red-list", "list"]), &context, &mut listed).unwrap();
        let text = String::from_utf8(listed).unwrap();
        assert!(text.contains(&stored), "{text}");
        assert!(text.contains("wins over"), "{text}");

        let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
        assert!(audit.contains("red_list.added"), "{audit}");

        let mut removed = Vec::new();
        run(
            &argv(&["red-list", "remove", &entry]),
            &context,
            &mut removed,
        )
        .unwrap();
        let text = String::from_utf8(removed).unwrap();
        assert!(text.contains(&stored), "{text}");
        let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
        assert!(audit.contains("red_list.removed"), "{audit}");

        // Removing a missing entry is a no-op success, not an error.
        let mut missing = Vec::new();
        let result = run(
            &argv(&["red-list", "remove", &entry]),
            &context,
            &mut missing,
        )
        .unwrap();
        assert_eq!(result, ExitCode::Success);
        assert!(
            String::from_utf8(missing).unwrap().contains("not present"),
            "missing remove must say so"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    #[cfg(unix)]
    fn add_missing_path_reports_snapshot_semantics_in_text_and_json() {
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let missing = temp.join(format!(
            "user-red-list-{}-not-yet-created",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&missing);
        let missing_str = missing.to_string_lossy().into_owned();

        let dir = fresh_data_dir("missing-path");
        let context = host_context(&dir);
        let mut out = Vec::new();
        run(
            &argv(&["red-list", "add", &missing_str]),
            &context,
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&missing_str), "{text}");
        assert!(
            text.contains("does not exist yet")
                && text.contains("already running when it appears can still see it"),
            "add must say the path is missing and name both launch outcomes: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);

        let dir = fresh_data_dir("missing-path-json");
        let context = host_context(&dir);
        let mut out = Vec::new();
        run(
            &argv(&["red-list", "add", &missing_str, "--json"]),
            &context,
            &mut out,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["entry"], missing_str.as_str());
        assert_eq!(value["given"], missing_str.as_str());
        assert_eq!(value["symlinkResolved"], false);
        assert_eq!(value["exists"], false);
        assert_eq!(value["enforcedOnThisPlatform"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn add_link_spelling_stores_target_and_shows_both() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("user-red-list-{}-link", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let alias = root.join("alias");
        symlink(&target, &alias).unwrap();
        let canon_target = std::fs::canonicalize(&target).unwrap();

        let dir = fresh_data_dir("link-json");
        let context = host_context(&dir);
        let mut out = Vec::new();
        run(
            &argv(&["red-list", "add", alias.to_str().unwrap(), "--json"]),
            &context,
            &mut out,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["entry"], canon_target.to_str().unwrap());
        assert_eq!(value["given"], alias.to_str().unwrap());
        assert_eq!(value["symlinkResolved"], true);
        assert_eq!(value["exists"], true);

        let mut listed = Vec::new();
        run(&argv(&["red-list", "list"]), &context, &mut listed).unwrap();
        let text = String::from_utf8(listed).unwrap();
        assert!(
            text.contains(canon_target.to_str().unwrap()),
            "list must show the stored target: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn windows_add_and_list_report_no_enforcement() {
        assert!(!red_list_enforced_on_this_platform());
        assert!(platform_notice_en().is_some());
        assert!(platform_notice_zh().is_some());

        let dir = fresh_data_dir("windows-notice");
        let context = host_context(&dir);
        let mut out = Vec::new();
        run(
            &argv(&["red-list", "add", "C:/parity-entry", "--json"]),
            &context,
            &mut out,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["enforcedOnThisPlatform"], false);

        let mut listed = Vec::new();
        run(
            &argv(&["red-list", "list", "--json"]),
            &context,
            &mut listed,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&listed).unwrap();
        assert_eq!(value["enforcedOnThisPlatform"], false);

        let mut text_out = Vec::new();
        run(&argv(&["red-list", "list"]), &context, &mut text_out).unwrap();
        let text = String::from_utf8(text_out).unwrap();
        assert!(
            text.contains("do not apply red-list entries yet"),
            "list must say plainly that Windows launches do not apply entries: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_hidden_folder_notice_masks_secrets() {
        let key = "sk-ant-api03-123456789012345678901234567890";
        let mutation = RedListMutation {
            file: std::path::PathBuf::new(),
            entry: "~/safe".into(),
            given: "~/safe".into(),
            symlink_resolved: false,
            exists: false,
            changed: true,
            line: None,
            total_entries: 1,
            hides: vec![key.into()],
        };
        let mut out = Vec::new();
        write_mutation("added", &mutation, false, &mut out).unwrap();
        assert!(!String::from_utf8(out).unwrap().contains(key));
    }

    #[test]
    fn secret_in_red_list_path_is_not_persisted() {
        let dir = fresh_data_dir("red-list-secret");
        let context = host_context(&dir);
        let key = "sk-ant-api03-123456789012345678901234567890";
        let path = format!("~/{key}");
        assert!(
            run(
                &argv(&["red-list", "add", &path]),
                &context,
                &mut Vec::new()
            )
            .is_err()
        );
        let data = std::fs::read_to_string(dir.join("red-list.txt")).unwrap_or_default();
        assert!(!data.contains(key));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_entry_names_the_folders_it_hides_and_spares_wefton_files() {
        let dir = fresh_data_dir("home-hides");
        let context = host_context(&dir);
        let folder = dir.file_name().unwrap().to_string_lossy().to_lowercase();
        let mut out = Vec::new();
        run(
            &argv(&["red-list", "add", "~/wefton-hide-probe", "--json"]),
            &context,
            &mut out,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let hides: Vec<String> = value["hides"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| rule.as_str().unwrap().to_owned())
            .collect();
        assert!(
            hides
                .iter()
                .any(|rule| rule.ends_with(&format!("{folder}/wefton-hide-probe"))),
            "the data folder copy is named: {hides:?}"
        );
        let mut text = Vec::new();
        run(
            &argv(&["red-list", "add", "~/wefton-hide-probe"]),
            &context,
            &mut text,
        )
        .unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(
            text.contains("launches hide:") && text.contains("/wefton-hide-probe"),
            "{text}"
        );
        let error = run(
            &argv(&["red-list", "add", "~/projects"]),
            &context,
            &mut Vec::new(),
        )
        .expect_err("the data folder copy would hide wefton's projects");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_launch_conflict".into())),
            "{error:?}"
        );
        assert!(error.message.contains("projects"), "{error:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn launch_breaking_entry_is_refused_with_conflict() {
        let dir = fresh_data_dir("conflict");
        let context = host_context(&dir);
        let mut out = Vec::new();
        let error = run(&argv(&["red-list", "add", "/etc"]), &context, &mut out)
            .expect_err("system paths must be refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_launch_conflict".into())),
            "{error:?}"
        );
        assert!(error.message.contains("/etc"), "{error:?}");
        assert!(
            !dir.join("red-list.txt").is_file(),
            "a refused entry must not touch the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn windows_launch_breaking_entry_is_refused_with_conflict() {
        let dir = fresh_data_dir("conflict-windows");
        let context = host_context(&dir);
        for entry in [r"%SystemRoot%\System32", r"C:\", r"%ProgramFiles%"] {
            let mut out = Vec::new();
            let error = run(&argv(&["red-list", "add", entry]), &context, &mut out)
                .expect_err("system folders must be refused");
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{entry}: {error:?}"
            );
            assert!(
                error.message.contains(&entry.replace('\\', "/")),
                "the refusal names the entry: {error:?}"
            );
        }
        assert!(
            !dir.join("red-list.txt").is_file(),
            "a refused entry must not touch the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
