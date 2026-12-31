//! `wefton inbox`: what waits for the leader right now, each with the
//! exact next command. The same queue `status` shows as a section (A11).

use crate::n01_commands::shared::{Flags, failure};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

const USAGE: &str = "usage: wefton inbox --project <id> --actor <actor> [--json] / 用法：wefton inbox --project <id> --actor <actor> [--json]";

fn usage() -> WeftonError {
    failure(ErrorCode::InvalidInput, USAGE, "usage_error")
}

/// Use the same binding verdict at all mail entry points. A process bound
/// to a seat cannot grant itself the rights of a person with --actor.
pub(crate) fn principal(actor: &str) -> wefton_policy_rules::rbac::Principal {
    use crate::context_command::{BoundActor, agent_binding, check_bound_actor};
    if matches!(
        check_bound_actor(actor, &agent_binding()),
        BoundActor::Allowed
    ) {
        wefton_policy_rules::rbac::parse_principal(actor)
    } else {
        wefton_policy_rules::rbac::Principal::Invalid
    }
}

pub(crate) fn reader<'a>(
    state: &Arc<dyn StatePorts>,
    project: &'a str,
    actor: &wefton_policy_rules::rbac::Principal,
) -> Result<wefton_messages::reader::Reader<'a>, WeftonError> {
    wefton_messages::reader::Reader::load(state.project_store(project)?, project, actor, || {
        use wefton_agents::lease_store::{default_lease_ttl_ms, lease_store, live_leader};
        let leases = lease_store(state.clone(), Duration::from_millis(default_lease_ttl_ms()))?;
        Ok(live_leader(&leases, project, std::time::SystemTime::now())?
            .map(|lease| lease.leader_id))
    })
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if args.first().map(String::as_str) != Some("inbox") {
        return Err(usage());
    }
    use wefton_feature_ports::commands::flags::{INBOX, find};
    let flags = Flags::parse_with(
        args.get(1..).unwrap_or_default(),
        |name| find(INBOX, name).map(|flag| flag.value.is_some()),
        |name| find(INBOX, name).is_some_and(|flag| flag.repeatable),
    )
    .map_err(|_| usage())?;
    if !flags.words.is_empty() {
        return Err(usage());
    }
    let project = flags.project_required(context).map_err(|_| usage())?;
    let actor = flags.actor(context).map_err(|_| usage())?;
    let json = flags.has("json");
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    let root = &context.data_dir;
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(
            root,
        )?),
        Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials),
    ));
    if state.store().get("projects", &project)?.is_none() {
        return Err(failure(
            ErrorCode::NotFound,
            "project not found / 找不到專案",
            "project_not_found",
        ));
    }
    let ports: Arc<dyn StatePorts> = state.clone();
    let principal = principal(&actor);
    let reader = reader(&ports, &project, &principal)?;
    if !reader.may_read(None) {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "Only a human or project leader may read this inbox / 僅人員或專案領導者可讀取收件匣"
                .into(),
            details: [(
                "reason".into(),
                JsonValue::String("inbox_forbidden".into()),
            )]
            .into(),
        });
    }
    let store = state.project_store(&project)?;
    let mut items = crate::leader_queue::collect(
        state.store(),
        store,
        &project,
        Some(actor.as_str()),
        &reader,
        &context.data_dir,
    );
    crate::leader_queue::at_data_dir(&mut items, &context.data_dir, &context.data_source);
    if json {
        let items: Vec<JsonValue> = items
            .iter()
            .map(|item| {
                JsonValue::Object(
                    [
                        ("kind".to_string(), JsonValue::String(item.kind.to_string())),
                        (
                            "task".to_string(),
                            item.task
                                .as_deref()
                                .map(str::to_string)
                                .map(JsonValue::String)
                                .unwrap_or(JsonValue::Null),
                        ),
                        ("text".to_string(), JsonValue::String(item.text.clone())),
                        (
                            "next".to_string(),
                            item.next
                                .as_deref()
                                .map(str::to_string)
                                .map(JsonValue::String)
                                .unwrap_or(JsonValue::Null),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect();
        let value = JsonValue::Object(
            [
                ("project".to_string(), JsonValue::String(project.clone())),
                ("actor".to_string(), JsonValue::String(actor.clone())),
                ("items".to_string(), JsonValue::Array(items)),
            ]
            .into_iter()
            .collect(),
        );
        writeln!(
            out,
            "{}",
            wefton_contracts::outside_text::Screen::json(
                &wefton_storage::st_audit_log::canonical_json(&value)
            )
        )
        .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
        return Ok(ExitCode::Success);
    }
    if items.is_empty() {
        writeln!(out, "Inbox empty / 收件匣是空的")
            .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
        return Ok(ExitCode::Success);
    }
    for item in &items {
        writeln!(out, "{}", item.text)
            .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
    }
    Ok(ExitCode::Success)
}
