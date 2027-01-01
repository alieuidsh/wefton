use super::*;

fn question_item(project: &str, row: &StoredRecord, actor: Option<&str>) -> QueueItem {
    let (text, next) = wefton_feature_ports::task_wait::question_statement(row, project, actor);
    let (since, since_ms) = task_since(row);
    // Include the displayed question and target without a reader-specific
    // actor flag, so a new answer command wakes the same waiter.
    let blocker = wefton_feature_ports::task_wait::question_statement(row, project, None).0;
    QueueItem {
        kind: "question",
        project: project.to_string(),
        task: Some(row.id.clone()),
        text,
        next: Some(next),
        item_id: row.id.clone(),
        state: format!("{}:blocked:{blocker}", field(row, "state").unwrap_or("?")),
        since,
        since_ms,
        more: 0,
        receipt: None,
    }
}

fn failed_item(project: &str, row: &StoredRecord, actor: Option<&str>) -> QueueItem {
    let id = row.id.as_str();
    let command = wefton_feature_ports::task_wait::show_command(id, project, actor);
    let (since, since_ms) = task_since(row);
    QueueItem {
        kind: "failed",
        project: project.to_string(),
        task: Some(id.to_string()),
        text: format!("task {id} FAILED. Next: `{command}` / 任務 {id} 失敗。下一步：`{command}`"),
        next: Some(command),
        item_id: id.to_string(),
        state: "FAILED".to_string(),
        since,
        since_ms,
        more: 0,
        receipt: None,
    }
}

/// The same request is shown on every command, including taskless work.
/// A stop wins over both a stale run and the presence of a live daemon.
#[allow(clippy::too_many_arguments)]
pub(crate) fn request_lines(
    root: &dyn StorePort,
    store: &dyn StorePort,
    project: &str,
    selection: wefton_feature_ports::request::Selection<'_>,
    agent: Option<&str>,
    actor: Option<&str>,
    data_dir: &std::path::Path,
    mut observe: impl FnMut(&wefton_contracts::request::Row, bool),
) -> Result<Vec<QueueItem>, WeftonError> {
    use wefton_contracts::request::{self, Kind, State, Stop};
    let missing = root
        .get("projects", project)?
        .as_ref()
        .and_then(|row| field(row, "repo"))
        .is_some_and(|path| !path.is_empty() && !std::path::Path::new(path).is_dir());
    let mut alive = None;
    let records = wefton_feature_ports::request::lines(store, project, selection, |row| {
        if row.state == State::Stopped {
            return Ok(None);
        }
        if missing {
            return Ok(Some("the project folder is missing"));
        }
        if alive.is_none() {
            alive = Some(runner_running(store, project, data_dir)?);
        }
        // Ordinary queued and running requests need no queue warning,
        // but task show must still know the runner owns the next step.
        observe(row, alive == Some(true));
        if alive == Some(false) {
            return Ok(Some("no runner is running"));
        }
        if row.state == State::Runs && !turn_running(store, project, &row.agent_id, &row.id)? {
            return Ok(Some("the request turn is not running"));
        }
        Ok(None)
    })?;
    let actor = actor.filter(|s| !s.is_empty() && *s != "human:runner" && *s != "system:wefton");
    // A stopped runner has not swept its old queue yet. Don't send a
    // successor to start a request that the task move already fenced.
    // Keep stopped diagnostics and live turns visible.
    let mut current = Vec::with_capacity(records.len());
    for (row, line) in records {
        if matches!(row.state, State::Queued | State::Waits)
            && matches!(
                row.kind,
                Kind::Work | Kind::Rework | Kind::Review | Kind::Confirmation
            )
            && let Some(id) = &row.task_id
            && let Some(task) = store.get("tasks", id)?
        {
            if wefton_feature_ports::task_wait::pending_handover_target(&task).is_some() {
                continue;
            }
            if task.fields.contains_key("handovers")
                && let Some(message) = store.get("messages", &row.id)?
                && !wefton_messages::request::wanted(store, &message, &row)?
            {
                continue;
            }
        }
        current.push((row, line));
    }
    Ok(current
        .into_iter()
        .filter_map(|(row, line)| {
            if agent.is_some_and(|want| want != row.agent_id) {
                return None;
            }
            let since_ms = row.broken_ms.unwrap_or(0);
            let state = format!(
                "request:{:?}:{}:{:?}:{}",
                row.state, row.tries, row.next_ms, line
            );
            let mut next = request::next_command(&row).map(|cmd| match row.stop {
                Some(Stop::Seat) => row.task_id.as_deref().map_or_else(
                    || {
                        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "list"])
                            .flag("project", project)
                            .opt_flag("actor", actor)
                            .to_string()
                    },
                    |task| wefton_feature_ports::task_wait::show_command(task, project, actor),
                ),
                _ => format!(
                    "{cmd}{}",
                    wefton_feature_ports::task_wait::actor_flag(actor)
                ),
            });
            let mut screen = Screen::default();
            if let Some((reason, _)) = line.rsplit_once(", next: `")
                && next.is_some()
            {
                screen.ours(reason);
            } else {
                screen.ours(line);
            }
            if next.is_none() && row.state != State::Stopped && alive == Some(false) && !missing {
                next = Some(start_runner(project, actor));
            }
            if let Some(cmd) = next.as_ref() {
                screen.ours(format!("Next: `{cmd}`"));
            }
            Some(QueueItem {
                kind: "request",
                project: project.into(),
                task: row.task_id,
                text: screen.render(),
                next,
                item_id: row.id,
                state,
                since: row.broken_ms.map(iso_from_ms).unwrap_or_else(|| "-".into()),
                since_ms,
                more: 0,
                receipt: None,
            })
        })
        .collect())
}

/// The project folder is gone: no turn starts in this project, and it
/// goes on by itself when the folder is back.
fn project_missing_item(project: &str, path: &str) -> QueueItem {
    QueueItem {
        kind: "project-missing",
        project: project.to_string(),
        task: None,
        text: {
            let mut screen = Screen::default();
            screen.ours("project folder is gone / 專案資料夾不存在");
            screen.outside(Outside::read(path), None, 2048);
            screen.ours("No turn starts until the folder is back / 資料夾回來後自動接續");
            screen.render()
        },
        next: None,
        item_id: format!("project-missing:{project}"),
        receipt: None,
        state: format!("project-missing:{path}"),
        since: "-".to_string(),
        since_ms: 0,
        more: 0,
    }
}

/// The task rows of one project waiting for the leader, uncapped:
/// blocked questions, tasks awaiting review, failed tasks and assigned
/// tasks whose handover died. Shared by
/// `collect` (which caps per kind for display) and `collect_open`
/// (which sorts everything by time and cuts once).
#[allow(clippy::too_many_arguments)]
pub(super) fn scan_tasks(
    advice: &Advice,
    root: &dyn StorePort,
    store: &dyn StorePort,
    project_id: &str,
    actor: Option<&str>,
    agent: Option<&str>,
    data_dir: &std::path::Path,
    deliveries: Vec<wefton_contracts::request::Row>,
) -> (Vec<QueueItem>, Vec<QueueItem>, Vec<QueueItem>) {
    let project = match root.get("projects", project_id) {
        Ok(project) => project,
        Err(e) => return (vec![error_item(project_id, "projects", e)], vec![], vec![]),
    };
    let policy = project
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    let tip = std::cell::OnceCell::new();
    let main = || {
        tip.get_or_init(|| crate::next_commands::main_oid(root, project_id))
            .clone()
    };
    let mut rows = match store.list_bounded(
        "tasks",
        &|row| {
            wefton_feature_ports::task_wait::delivery_task(row)
                && field(row, "projectId") == Some(project_id)
                && agent.is_none_or(|want| field(row, "assignee") == Some(want))
        },
        100_000,
        100_001,
    ) {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        Ok(_) => return (vec![limit_item(project_id, "tasks")], vec![], vec![]),
        Err(e) => return (vec![error_item(project_id, "tasks", e)], vec![], vec![]),
    };
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    // One screen reads the review state once into tables by task, and
    // every reported item looks there: per-task reads multiplied full
    // scans and hundreds of keyed reads by the number of reported tasks
    // (live 12-28, 12-29).
    let reported_rows: Vec<&StoredRecord> = rows
        .iter()
        .filter(|row| field(row, "state") == Some("REPORTED"))
        .collect();
    let tables = wefton_feature_ports::task_wait::ReviewStateTables::collect(store, &reported_rows);
    let task_ids: Vec<&str> = reported_rows.iter().map(|row| row.id.as_str()).collect();
    let budgets = wefton_review::review::loop_sync::round_budgets(store, &task_ids);
    let mut questions = Vec::new();
    let mut reported = Vec::new();
    let mut failed = Vec::new();
    failed.extend(exited_items(store, project_id, actor, agent));
    if let Some(path) = project
        .as_ref()
        .and_then(|row| field(row, "repo"))
        .filter(|path| !path.is_empty() && !std::path::Path::new(path).is_dir())
    {
        failed.push(project_missing_item(project_id, path));
    }
    let mut requests = std::collections::BTreeSet::new();
    match request_lines(
        root,
        store,
        project_id,
        wefton_feature_ports::request::Selection::Queue(deliveries),
        agent,
        actor,
        data_dir,
        |_, _| {},
    ) {
        Err(error) => failed.push(error_item(project_id, "requests", error)),
        Ok(lines) => {
            for request in lines {
                requests.insert(request.item_id.clone());
                failed.push(request);
            }
        }
    }
    for row in &rows {
        if let Some(item) = unfinished_handover(store, project_id, row, actor) {
            questions.push(item);
            continue;
        }
        // Retired seats first: an orphaned task names its handover,
        // even when it is not blocked and has nothing else to report.
        if let Some(item) = orphan_item(store, project_id, row, actor) {
            match item.kind {
                "reported" => reported.push(item),
                _ => questions.push(item),
            }
            continue;
        }
        if wefton_feature_ports::messages::answer_unconfirmed(&row.fields)
            && let Some(cmd) = wefton_feature_ports::messages::answer_retry_command(
                row,
                project_id,
                actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner"),
            )
        {
            let (since, since_ms) = task_since(row);
            let id = &row.id;
            reported.push(QueueItem {
                kind: "reported",
                project: project_id.into(),
                task: Some(id.clone()),
                text: format!("Task {id} remains open. Request a fresh report with `{cmd}` / 任務 {id} 的答案未確認，請用此命令要求重新回報"),
                next: Some(cmd.to_string()),
                item_id: id.clone(),
                state: format!("{}:answer_unconfirmed", field(row, "state").unwrap_or("?")),
                since,
                since_ms,
                more: 0,
                receipt: None,
            });
            continue;
        }
        match field(row, "state") {
            Some("ASSIGNED" | "IN_PROGRESS") if is_blocked(row) => {
                questions.push(question_item(project_id, row, actor));
            }
            Some("REPORTED")
                if !field(row, "reviewRequestMessageId")
                    .is_some_and(|id| requests.contains(id)) =>
            {
                // A review running normally is not the leader's to do.
                match observed_review_indexed(store, project_id, row, data_dir, &tables) {
                    Ok(wefton_feature_ports::task_wait::ReviewWait::InProgress { .. }) => {}
                    Ok(situation) => reported.push(
                        reported_item(
                            advice,
                            root,
                            store,
                            policy,
                            project_id,
                            row,
                            actor,
                            &main,
                            &tables,
                            budgets.get(&row.id).copied(),
                            situation,
                        )
                        .unwrap_or_else(|e| error_item(project_id, "review", e)),
                    ),
                    Err(e) => reported.push(error_item(project_id, "review", e)),
                }
            }
            Some("FAILED") => {
                failed.push(failed_item(project_id, row, actor));
            }
            _ => {}
        }
    }
    if let Some(oid) = tip.get().and_then(Option::as_deref) {
        combine_passes(store, project_id, actor, oid, &mut reported);
        if let Some(index) = reported
            .iter()
            .position(|item| item.state.starts_with("batch:") && item.next.is_some())
        {
            reported[..=index].rotate_right(1);
        }
    }
    (questions, reported, failed)
}

fn combine_passes(
    store: &dyn StorePort,
    project: &str,
    actor: Option<&str>,
    main: &str,
    reported: &mut [QueueItem],
) {
    use crate::n01_commands::review_commands::review_refs::integrate::leader;
    let actor = actor.filter(|a| !a.is_empty() && *a != "human:runner");
    let mut passes = reported
        .iter_mut()
        .filter(|item| item.state.starts_with("REPORTED:land:") && item.next.is_some())
        .collect::<Vec<_>>();
    if passes.is_empty() {
        return;
    }
    let active = store.list_bounded(
        "integration-batches",
        &|row| {
            field(row, "projectId") == Some(project)
                && field(row, "base") == Some(main)
                && !matches!(field(row, "state"), Some("superseded" | "promoted"))
        },
        100_000,
        100,
    );
    let mut action = None;
    let mut note = String::new();
    let mut tag = format!("batch:plan:{main}");
    if let Ok(wefton_state_ports::store::Bounded::Complete(batches)) = active {
        for batch in batches {
            let Some(JsonValue::Array(members)) = batch.fields.get("members") else {
                continue;
            };
            if !members
                .iter()
                .any(|v| passes.iter().any(|item| text_of(v) == item.task.as_deref()))
            {
                continue;
            }
            if let Some(id) = field(&batch, "culpritTask") {
                let Some(task) = store.get("tasks", id).ok().flatten() else {
                    continue;
                };
                if !wefton_messages::task_lifecycle::current_batch_return(&batch, &task) {
                    continue;
                }
                let writer = field(&task, "assignee").unwrap_or("?");
                note = format!(
                    "Combined check failed. Return {id} to {writer}. / 合併檢查失敗，將 {id} 退回 {writer}。"
                );
            }
            if let Some((op, command)) = leader::step(project, actor, &batch) {
                tag = format!("batch:{op}:{}:{}", batch.id, batch.version);
                action = Some(command);
                break;
            }
        }
    }
    if passes.len() < 2 && action.is_none() {
        return;
    }
    let command = action.unwrap_or_else(|| leader::plan(project, actor, main));
    if note.is_empty() {
        note = "Check and land together / 一起檢查並合併".into();
    }
    passes.sort_by_key(|item| std::cmp::Reverse(item.since_ms));
    for (index, item) in passes.into_iter().enumerate() {
        let Some(previous) = item.next.take() else {
            continue;
        };
        item.text = item
            .text
            .replace(&format!(". Next: `{previous}`"), ".")
            .replace(&format!("下一步：`{previous}`"), "");
        item.state = tag.clone();
        if index == 0 {
            item.text.push_str(&format!(" {note} Next: `{command}`"));
            item.next = Some(command.clone());
        }
    }
}

/// The exited-delivery item when its own recheck cannot be read: the
/// message stays named, with the command to look, instead of vanishing
/// while the other retries read as always.
pub(super) fn message_recheck_failed(
    project: &str,
    row: &StoredRecord,
    error: WeftonError,
) -> QueueItem {
    let mut screen = Screen::default();
    screen.ours(format!(
        "message {} cannot be rechecked: run `wefton doctor` to inspect the store / 訊息 {} 無法重新確認：請執行 `wefton doctor` 檢查儲存",
        row.id, row.id
    ));
    screen.outside(Outside::read(error.message), None, 2048);
    let since = field(row, "failed_at").unwrap_or("-");
    QueueItem {
        kind: "failed",
        project: project.to_owned(),
        task: field(row, "task_id").map(str::to_owned),
        text: screen.render(),
        next: Some("wefton doctor".to_string()),
        item_id: row.id.clone(),
        state: "recheck_unreadable".into(),
        since: since.to_owned(),
        since_ms: iso_ms(since).unwrap_or_default(),
        more: 0,
        receipt: None,
    }
}

pub(super) fn error_item(project: &str, collection: &'static str, error: WeftonError) -> QueueItem {
    let mut screen = Screen::default();
    screen.ours(format!(
        "{collection} cannot be read / 無法讀取 {collection}:"
    ));
    screen.outside(Outside::read(error.message), None, 2048);
    // The one command to look with; no other next step for this item.
    // The screen binder adds the data directory to it at render.
    screen.ours("Run `wefton doctor` to inspect the store. / 請執行 `wefton doctor` 檢查儲存。");
    QueueItem {
        kind: "error",
        project: project.into(),
        task: None,
        text: screen.render(),
        next: Some("wefton doctor".to_string()),
        item_id: format!("read-error-{collection}"),
        state: "error".into(),
        since: "-".into(),
        since_ms: 0,
        more: 0,
        receipt: None,
    }
}

pub(super) fn limit_item(project: &str, collection: &'static str) -> QueueItem {
    error_item(
        project,
        collection,
        WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: "scan limit reached / 已達讀取上限".into(),
            details: Default::default(),
        },
    )
}

#[cfg(test)]
mod joinreads_tests {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };

    struct AgentsListFails<'a>(&'a dyn StorePort);

    fn injected() -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: "injected agents list failure".to_string(),
            details: Default::default(),
        }
    }

    impl StorePort for AgentsListFails<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.0.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == "agents" {
                return Err(injected());
            }
            self.0.list(collection, predicate)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.0.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.0.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.0.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.0
                .archive_and_prune(collection, archive, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            self.0.acquire_file_lock(lock_file, options)
        }
    }

    // An orphaned task whose free-seat scan cannot be read
    // names the failed scan plus the command to look, never "nobody
    // is free", and keeps no handover suggestion.
    #[test]
    fn joinreads_orphan_agents_unreadable_names_doctor() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "agents",
            StoredRecord {
                id: "worker-gone".into(),
                version: 1,
                fields: [
                    ("status".into(), JsonValue::String("RETIRED".into())),
                    ("projectId".into(), JsonValue::String("project_orph".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                ]
                .into(),
            },
        );
        let failing = AgentsListFails(&store);
        let row = StoredRecord {
            id: "task_orph".into(),
            version: 1,
            fields: [
                ("state".into(), JsonValue::String("ASSIGNED".into())),
                ("assignee".into(), JsonValue::String("worker-gone".into())),
            ]
            .into(),
        };
        let item = super::orphan_item(&failing, "project_orph", &row, Some("human:lead"))
            .expect("orphaned task stays an item");
        assert!(
            item.text.contains("cannot be read"),
            "unreadable seat scan must be said: {}",
            item.text
        );
        assert!(
            !item.text.contains("hand the task over"),
            "no handover suggestion on an unreadable scan: {}",
            item.text
        );
        assert_eq!(item.next.as_deref(), Some("wefton doctor"));
    }

    // Every queue error item carries the one command to
    // look with, in text and in next, and no other next step.
    #[test]
    fn joinreads_error_item_names_doctor() {
        let item = super::error_item("project_err", "review", injected());
        assert!(item.text.contains("cannot be read"), "{}", item.text);
        assert!(
            item.text.contains("`wefton doctor`"),
            "error text names the look command: {}",
            item.text
        );
        assert_eq!(item.next.as_deref(), Some("wefton doctor"));
    }

    // Exited deliveries whose scan cannot be read are an
    // error item, never a silent empty list.
    #[test]
    fn joinreads_exited_items_unreadable_scan_is_said() {
        let store = wefton_testkit::store::FakeStore::new();
        store.inject_error(injected());
        let items = super::exited_items(&store, "project_exit", None, None);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].kind, "error");
        assert!(
            items[0].text.contains("cannot be read"),
            "unreadable scan must be said: {}",
            items[0].text
        );
    }
}
