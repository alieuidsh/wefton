use super::*;
use wefton_foundation::core_error::JsonValue;
use wefton_review::review::optimizer_stats::{self, Stats, blocking_causes};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{StorePort, StoredRecord};

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}

fn project_store(root: &Path, project: &str) -> Result<Option<impl StorePort + use<>>> {
    if project.is_empty()
        || !project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(invalid());
    }
    let dir = root.join("projects").join(project);
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(root) else {
        return Ok(None);
    };
    Ok(Some(wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: std::time::Duration::from_millis(100),
            max_cache_bytes: 0,
        },
    )))
}

pub(super) fn stats(root: &Path, project: &str) -> Result<Option<Stats>> {
    match project_store(root, project)? {
        Some(store) => optimizer_stats::read(&store, project),
        None => Ok(None),
    }
}

impl Control {
    fn sync(&mut self, db: &dyn StorePort, stats: &Stats) -> Result<bool> {
        let (generation, total) = stats.position();
        let after = self
            .state()
            .ledger_position
            .as_ref()
            .filter(|(known, _)| known == generation)
            .map_or(0, |(_, position)| *position);
        if after == total {
            return Ok(true);
        }
        let (next, events) = optimizer_stats::since(db, stats, after)?;
        for e in events {
            let Some(id) = e.task_id else { continue };
            if e.date < self.state().epoch || self.state().stopped {
                self.edit().scope.seen.insert(id);
                continue;
            }
            let Some(task) = db.get("tasks", &id)? else {
                continue;
            };
            if (field(&task, "unitType").or_else(|| field(&task, "taskClass")) == Some("spec"))
                != self.state().spec
            {
                continue;
            }
            let p = &self.state().policy;
            let author = db.get("agents", &e.author.identity)?;
            let reviewer = db.get("agents", &e.reviewer.identity)?;
            let model = author
                .as_ref()
                .and_then(|a| field(a, "modelId"))
                .unwrap_or_default();
            let Some(seat) = p.seat(model) else { continue };
            if reviewer.as_ref().and_then(|a| field(a, "modelId")) != Some(&p.reviewer)
                || !e
                    .author
                    .vendor
                    .as_ref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&seat.vendor))
                || !e
                    .reviewer
                    .vendor
                    .as_ref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&p.seat(&p.reviewer).unwrap().vendor))
            {
                continue;
            }
            let assignment = self
                .state()
                .assignments
                .get(&id)
                .cloned()
                .unwrap_or_else(|| Assignment {
                    seal: e.event_id.clone(),
                    arm: Arm {
                        model: model.into(),
                        ..p.baseline.clone()
                    },
                    text: field(&task, "description").unwrap_or_default().into(),
                    route: Route::default(),
                });
            if assignment.arm.model != model {
                continue;
            }
            let blocking = blocking_causes(&e.findings);
            self.review(
                &id,
                e.verdict == Verdict::Pass,
                &blocking,
                &assignment,
                &json!({"task":assignment.text,"artifact":e.artifact_id,"review":e.review_id}),
            )?;
        }
        self.edit().ledger_position = Some((generation.into(), next));
        self.save()?;
        Ok(next == total)
    }
}

/// A reviewer's own answer bypasses the record command. The runner checks
/// one record and leaves unfinished backfill or configured catch-up for its
/// next round.
pub(crate) fn watch(
    data_dir: &Path,
    project: &str,
    seen: &std::sync::Mutex<Option<(String, u64)>>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) {
    report(look_once(data_dir, project, seen, clock));
}

fn look_once(
    data_dir: &Path,
    project: &str,
    seen: &std::sync::Mutex<Option<(String, u64)>>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<()> {
    let Some(store) = project_store(data_dir, project)? else {
        return Ok(());
    };
    let stats = match optimizer_stats::read(&store, project)? {
        Some(stats) if stats.ready() => stats,
        // A busy store defers the rebuild to the next round instead of
        // printing the raw lock error as a note.
        _ => match wefton_state_ports::store::without_lock_wait(|| {
            optimizer_stats::rebuild(&store, project, clock)
        }) {
            Ok(stats) => stats,
            Err(error) if wefton_state_ports::store::reservation::timed_out(&error) => {
                return Ok(());
            }
            Err(error) => return Err(error),
        },
    };
    let (generation, count) = stats.position();
    let Ok(mut seen) = seen.try_lock() else {
        return Ok(());
    };
    if !stats.ready()
        || seen
            .as_ref()
            .is_some_and(|(known, n)| known == generation && *n == count)
    {
        return Ok(());
    }
    let context = GlobalContext {
        data_dir: data_dir.to_owned(),
        data_source: "runner".into(),
        actor: None,
        project: Some(project.into()),
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    if publish(&context, &store, project, &stats)? {
        *seen = Some((generation.into(), count));
    }
    Ok(())
}

pub(crate) fn committed(context: &GlobalContext, project: &str) {
    report((|| {
        if let Some(store) = project_store(&context.data_dir, project)?
            && let Some(stats) = optimizer_stats::read(&store, project)?
            && stats.ready()
        {
            publish(context, &store, project, &stats)?;
        }
        Ok(())
    })());
}

fn report(result: Result<()>) {
    if let Err(error) = result {
        wefton_foundation::eprintln_clean!(
            "note: optimization could not process the reviews: {} / 注意：最佳化無法處理審查結果",
            error.message
        );
    }
}

fn publish(
    context: &GlobalContext,
    store: &dyn StorePort,
    project: &str,
    stats: &Stats,
) -> Result<bool> {
    let file = context.data_dir.join("optimizer.json").is_file();
    let notes = super::idle::notices(stats, project);
    if !file && notes.is_empty() {
        return Ok(true);
    }
    if matches!(
        super::idle::mode(context, project),
        Ok(super::idle::Mode::Off)
    ) {
        return Ok(true);
    }
    let mut caught_up = true;
    let mut configured = false;
    let mut news = Vec::new();
    if file {
        for spec in [false, true] {
            let mut c = Control::open_inner(&context.data_dir, project, spec, false)?;
            if c.db.scopes.contains_key(&c.key) {
                configured = true;
                let before = c.state().scope.history.len();
                caught_up &= c.sync(store, stats)?;
                for (index, row) in c.state().scope.history.iter().enumerate().skip(before) {
                    let state = row["state"].as_str().unwrap_or_default();
                    if matches!(
                        state,
                        "EVALUATING"
                            | "ADOPTED"
                            | "ROLLED-BACK"
                            | "SUGGEST-GATE"
                            | "COST-BLOCKED"
                            | "FROZEN"
                            | "UPDATE-SKILL"
                    ) {
                        news.push(super::idle::News {
                            spec,
                            index,
                            state: state.into(),
                        });
                    }
                }
            }
        }
    }
    super::idle::digest(
        context,
        project,
        if configured { Vec::new() } else { notes },
        &news,
    )?;
    Ok(caught_up)
}

#[cfg(target_os = "linux")]
pub(crate) fn dispatch(
    context: &GlobalContext,
    project: &str,
    id: &str,
    text: String,
    request: &mut wefton_feature_ports::agents::SpawnRequest,
) -> Result<String> {
    if !context.data_dir.join("optimizer.json").is_file()
        || super::idle::mode(context, project)? == super::idle::Mode::Off
    {
        return Ok(String::new());
    }
    let mut c = Control::open(&context.data_dir, project, false)?;
    if !c.db.scopes.contains_key(&c.key) {
        return Ok(String::new());
    }
    if let Some(store) = project_store(&context.data_dir, project)?
        && let Some(stats) = optimizer_stats::read(&store, project)?
        && stats.ready()
    {
        c.sync(&store, &stats)?;
    }
    if request.model.as_ref() != Some(&c.state().policy.baseline.model) {
        return Ok(String::new());
    }
    let task = Task {
        id: id.into(),
        version: digest(&text),
        text,
        manifest: Value::Null,
    };
    let a = c.prepare(&task)?;
    let seat = c.state().policy.seat(&a.arm.model).ok_or_else(invalid)?;
    request.runtime = Some(seat.runtime.clone());
    request.model = Some(a.arm.model.clone());
    request.effort = Some(a.arm.effort.clone());
    // Dispatch keeps the original brief authoritative. Only supplementary
    // instructions may be sent in the separate routing block.
    Ok(a.arm.guidance())
}

#[cfg(target_os = "linux")]
pub(crate) fn bind(context: &GlobalContext, project: &str, id: &str, task: &str) -> Result<()> {
    if !context.data_dir.join("optimizer.json").is_file() {
        return Ok(());
    }
    let mut c = Control::open(&context.data_dir, project, false)?;
    if let Some(s) = c.db.scopes.get_mut(&c.key)
        && let Some(a) = s.assignments.get(id).cloned()
    {
        s.assignments.insert(task.into(), a);
        c.save()?;
    }
    Ok(())
}

/// Read the two configured reviewer identities without creating state for an
/// unconfigured project. Only the task reviewer can enter the normal route.
pub(crate) fn reviewers(root: &Path, project: &str, spec: bool) -> Result<Option<Policy>> {
    if !root.join("optimizer.json").is_file() {
        return Ok(None);
    }
    let c = Control::open(root, project, spec)?;
    Ok(c.db.scopes.get(&c.key).map(|s| s.policy.clone()))
}

pub(crate) fn check_assignment(
    context: &GlobalContext,
    store: &dyn StorePort,
    project: &str,
    task: &str,
    reviewer: &str,
) -> Result<()> {
    if !context.data_dir.join("optimizer.json").is_file() {
        return Ok(());
    }
    let Some(row) = store.get("tasks", task)? else {
        return Ok(());
    };
    let spec = field(&row, "unitType").or_else(|| field(&row, "taskClass")) == Some("spec");
    let Some(p) = reviewers(&context.data_dir, project, spec)? else {
        return Ok(());
    };
    let Some(agent) = store.get("agents", reviewer)? else {
        return Ok(());
    };
    if field(&agent, "modelId") != Some(&p.reviewer) {
        return Err(usage(
            "Use the configured task reviewer. / 請使用指定的任務審查員。",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busyzero_r2_optimizer_rebuild_busy_defers_silently() {
        // The stats rebuild runs without a lock wait. A
        // concurrent writer must defer it to the next round, not print
        // the raw lock error as a note. BEGIN IMMEDIATE lets the read
        // succeed and trips only the zero-wait rebuild write.
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let project = "p1";
        let store = project_store(data_dir, project)
            .unwrap()
            .expect("project store");
        store
            .insert(
                "tasks",
                &wefton_state_ports::store::InsertRecord {
                    id: "busyzero-seed".into(),
                    fields: [("projectId".into(), JsonValue::String(project.into()))].into(),
                },
            )
            .unwrap();
        drop(store);
        std::fs::create_dir_all(data_dir.join("projects").join(project).join("locks")).unwrap();
        let db = data_dir.join("projects").join(project).join("wefton.db");
        assert!(db.is_file(), "project store must exist");
        let clock = wefton_testkit::clock::FakeClock::new(1_700_000_000);
        let seen = std::sync::Mutex::new(None);
        let held = rusqlite::Connection::open(&db).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        let under_lock = look_once(data_dir, project, &seen, &clock);
        assert!(
            under_lock.is_ok(),
            "busy rebuild must defer, not fail: {under_lock:?}"
        );
        drop(held);
        look_once(data_dir, project, &seen, &clock).expect("rebuild after release");
    }
}
