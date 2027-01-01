use super::*;

/// Tie a printed command to the same data root if it was selected by flag.
pub(crate) fn at_data_dir(items: &mut [QueueItem], data_dir: &std::path::Path, data_source: &str) {
    let bind =
        |command: String| crate::next_commands::command_at_data_dir(command, data_dir, data_source);
    for item in items {
        if matches!(item.kind, "failed" | "hold") {
            item.text = Screen::line(&item.text);
        }
        if item.state.starts_with("batch:")
            && let Some(cmd) = &item.next
        {
            item.text = item.text.replace(cmd, &bind(cmd.clone()));
        } else {
            item.text = Screen::steps(&item.text, &bind);
        }
        item.next = item.next.take().map(bind);
    }
}

/// All status routes bind their generated actions before composing
/// the human report. The queue's commands already carry this binding.
pub(crate) fn prepare_status(
    value: &mut serde_json::Value,
    context: &wefton_feature_ports::commands::GlobalContext,
) {
    if value.get("dataDir").is_none() {
        value["dataDir"] = if value["data_dir_missing"] == true {
            crate::n01_commands::missing_data_dir_display(context)
        } else {
            context.data_dir.display().to_string()
        }
        .into();
    }
    Screen::status_fields(value, &|command| {
        crate::next_commands::command_at_data_dir(command, &context.data_dir, &context.data_source)
    });
}

pub(crate) fn queue_json(items: &[QueueItem]) -> impl Iterator<Item = serde_json::Value> + '_ {
    items.iter().map(|item| {
        serde_json::json!({
            "kind": item.kind,
            "project": item.project,
            "task": item.task,
            "text": item.text,
            "next": item.next,
        })
    })
}

/// JSON array of everything waiting for the leader across all projects: the
/// same queue `inbox` shows, so a leader back from idle sees what waits
/// without replaying cursors (A10/B12). Each item names its project, task,
/// bilingual line and exact next command. The next commands address the
/// leader of record where one is known.
pub(crate) fn status_json(
    state: std::sync::Arc<dyn StatePorts>,
    projects: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
) -> String {
    let actor = match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Agent(id) => format!("agent:{id}"),
        wefton_cli::caller::Binding::Absent => context
            .actor
            .clone()
            .unwrap_or_else(|| "human:operator".into()),
        wefton_cli::caller::Binding::Broken(_) => return "[]".into(),
    };
    let principal = wefton_policy_rules::rbac::parse_principal(&actor);
    let mut ids: Vec<&str> = projects.iter().map(String::as_str).collect();
    ids.sort();
    let mut items: Vec<serde_json::Value> = Vec::new();
    for id in ids {
        let mut queue = match crate::commands::inbox::inbox_command::reader(&state, id, &principal)
        {
            Ok(reader) if reader.may_read(None) => match state.project_store(id) {
                Ok(store) => collect(
                    state.store(),
                    store,
                    id,
                    Some(&actor),
                    &reader,
                    &context.data_dir,
                ),
                Err(e) => vec![error_item(id, "project", e)],
            },
            Ok(_) => continue,
            Err(e) => vec![error_item(id, "leader queue", e)],
        };
        at_data_dir(&mut queue, &context.data_dir, &context.data_source);
        items.extend(queue_json(&queue));
    }
    serde_json::Value::Array(items).to_string()
}

/// Splice the leader queue into a `status` JSON report object.
pub(crate) fn inject_status(report: &str, queue: &str) -> String {
    match report.strip_prefix('{') {
        Some(rest) => format!("{{\"leaderQueue\":{queue},{rest}"),
        None => report.to_string(),
    }
}

/// The `status` human lines for the leader queue: `none / 無` when nothing
/// waits, otherwise one bilingual line with its next command per item.
pub(crate) fn human_status(value: &serde_json::Value) -> Vec<String> {
    let items = value
        .get("leaderQueue")
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return vec!["Leader queue / 負責人待辦: none / 無".to_string()];
    }
    let mut lines = vec![format!(
        "Leader queue / 負責人待辦: {} waiting / {} 等待中",
        items.len(),
        items.len()
    )];
    for item in &items {
        let project = item.get("project").and_then(|v| v.as_str()).unwrap_or("?");
        let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("?");
        let project = Screen::label(Outside::read(project));
        lines.push(format!("{project}: {text}"));
    }
    lines
}
