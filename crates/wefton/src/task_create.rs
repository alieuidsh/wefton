use super::*;
use std::io::Read;
use std::path::Path;
use wefton_contracts::review_wait::{HIDDEN_FACT_KEY, HiddenFact, hidden_notice};
use wefton_feature_ports::required_checks::{self as checks, acceptance};
use wefton_messages::task_lifecycle::{TaskLifecycle, create_brief_task};
use wefton_state_ports::store::StoredRecord;

fn review_note(tier: &str, policy: &JsonValue) -> &'static str {
    match (wefton_mods::effective_review(policy).mode.as_str(), tier) {
        ("off", _) => "automatic review off",
        ("t3-only", "T0" | "T1" | "T2") | (_, "T0") => {
            "automatic checks only unless instructions or dotfiles change"
        }
        (_, "T1") => "sampled review unless instructions or dotfiles change",
        _ => "full review",
    }
}

fn classifications(row: &StoredRecord, include_commands: bool) -> Vec<String> {
    let Some(JsonValue::Array(criteria)) = row.fields.get("acceptanceCriteria") else {
        return Vec::new();
    };
    criteria
        .iter()
        .enumerate()
        .filter_map(|(i, criterion)| {
            let JsonValue::String(text) = criterion else {
                return None;
            };
            let name = acceptance::name(i);
            if let Some(command) = acceptance::display(&row.fields, &name) {
                include_commands.then(|| format!("will run {command} / 將執行此指令"))
            } else {
                Some(format!(
                    "not checked by running (reviewer) / 由審查者判斷，不執行指令：{text}"
                ))
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn trial(
    state: Arc<dyn StatePorts>,
    data: &Path,
    project: &str,
    actor: &str,
    task: &StoredRecord,
    repo: &Path,
    base: &str,
) -> Result<JsonValue, WeftonError> {
    use wefton_review::{
        verify_checks::{acceptance as runner, check_verifier},
        verify_exec::{CheckOutcome, check_outcome},
    };
    let executor =
        crate::app_entry::n01_checks::compose_batch_executor(data, state.clone(), project, actor)?;
    let verifier = check_verifier(state, Arc::new(executor))
        .with_git(Arc::new(wefton_process::worktree_git::GitRunAdapter));
    let runs = runner::run(&verifier, task, repo, base, actor, true)?;
    let mut failed = std::collections::BTreeMap::new();
    let issues = runs
        .iter()
        .filter_map(|row| {
            let reason = match check_outcome(project, row) {
                CheckOutcome::CouldNotRun { reason } => reason,
                CheckOutcome::Unfinished { command, .. } => command,
                CheckOutcome::Failed { code } => {
                    failed.insert(row.name.clone(), JsonValue::String(code.to_string()));
                    return None;
                }
                CheckOutcome::Passed => return None,
            };
            Some((row.name.clone(), JsonValue::String(reason)))
        })
        .collect();
    let mut trial = std::collections::BTreeMap::from([
        ("base".into(), JsonValue::String(base.into())),
        ("green".into(), runner::green_before(project, &runs)),
        ("failed".into(), JsonValue::Object(failed)),
        ("unavailable".into(), JsonValue::Object(issues)),
    ]);
    // The joined fact of the trial rows, in the same write as the trial.
    if let Some(fact) = HiddenFact::join(runs.iter().filter_map(|row| row.hidden.clone())) {
        trial.insert(HIDDEN_FACT_KEY.into(), fact.to_json());
    }
    Ok(JsonValue::Object(trial))
}

fn before_notes(
    row: &StoredRecord,
    evidence: Option<&std::collections::BTreeMap<String, JsonValue>>,
) -> Vec<String> {
    let mut notes = Vec::new();
    let trial = row.fields.get("acceptanceTrial").and_then(checks::object);
    let before = evidence
        .and_then(|r| r.get(acceptance::BEFORE))
        .or_else(|| trial?.get("green"));
    if let Some(JsonValue::Array(names)) = before {
        for name in names {
            if let JsonValue::String(name) = name
                && let Some(command) = acceptance::display(&row.fields, name)
            {
                notes.push(format!("{command} was green before / 此指令在變更前已通過"));
            }
        }
    }
    if evidence.is_none()
        && let Some(failed) = trial.and_then(|t| t.get("failed")).and_then(checks::object)
    {
        for (name, code) in failed {
            let cmd = acceptance::display(&row.fields, name).unwrap_or(name);
            let JsonValue::String(code) = code else {
                continue;
            };
            notes.push(format!("{cmd} ran and failed on the base (exit {code}). This can be expected before the work."));
        }
    }
    if evidence.is_none()
        && let Some(issues) = trial
            .and_then(|t| t.get("unavailable"))
            .and_then(checks::object)
    {
        for (name, reason) in issues {
            if let JsonValue::String(reason) = reason {
                let cmd = acceptance::display(&row.fields, name).unwrap_or(name);
                notes.push(format!("Could not run {cmd} on the base ({reason}). Check the sandbox or create a new brief with an offline test that needs no keys. / 基準版本無法執行此指令，請檢查沙盒或另建使用免金鑰離線測試的任務。"));
            }
        }
    }
    // Until a real run exists the trial's own fact speaks, if it has one.
    if evidence.is_none()
        && let Some(fact) =
            trial.and_then(|t| t.get(HIDDEN_FACT_KEY).and_then(HiddenFact::from_json))
    {
        let failed = trial.is_some_and(|t| {
            t.get("failed")
                .and_then(checks::object)
                .is_some_and(|failed| !failed.is_empty())
        });
        notes.push(hidden_notice(&fact, failed));
    }
    notes
}

#[cfg(target_os = "linux")]
fn changed_files(
    state: &dyn StatePorts,
    project: &str,
    task: &StoredRecord,
    base: &str,
    tip: &str,
) -> Result<Option<Vec<String>>, WeftonError> {
    use std::collections::BTreeSet;
    let mut candidates = BTreeSet::new();
    for (_, argv) in acceptance::commands(&task.fields) {
        let JsonValue::Array(args) = argv else {
            continue;
        };
        for arg in args.iter().skip(1) {
            let JsonValue::String(word) = arg else {
                continue;
            };
            let path = word
                .strip_prefix("--")
                .and_then(|v| v.split_once('='))
                .map_or(word.as_str(), |(_, v)| v);
            let path = path.strip_prefix("/work/").unwrap_or(path);
            candidates.insert(Path::new(path).components().collect::<std::path::PathBuf>());
        }
    }
    if candidates.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let agent = match field(task, "assignee") {
        Some(id) => state.project_store(project)?.get("agents", id)?,
        None => None,
    };
    let project_row = state.store().get("projects", project)?;
    let git = wefton_process::worktree_git::GitRunAdapter;
    let fs = state.filesystem();
    let data = fs.bound_data_root()?;
    let diff = [
        agent
            .as_ref()
            .and_then(|a| field(a, "worktree").or_else(|| field(a, "worktreePath"))),
        project_row.as_ref().and_then(|p| field(p, "repo")),
    ]
    .into_iter()
    .flatten()
    .find_map(|path| {
        wefton_review::review_repo::ScopedReviewRepo::create_with_git(
            &git,
            fs,
            &data,
            Path::new(path),
        )
        .ok()?
        .repo()
        .changed(&git, base, tip)
        .ok()
    });
    Ok(diff.map(|changes| {
        use std::os::unix::ffi::OsStrExt;
        changes
            .into_iter()
            .filter_map(|change| {
                candidates.take(Path::new(std::ffi::OsStr::from_bytes(&change.path)))
            })
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }))
}

#[cfg(target_os = "linux")]
pub(super) fn show_acceptance(
    state: &dyn StatePorts,
    project: &str,
    task: &mut StoredRecord,
) -> Result<(), WeftonError> {
    let fields = &task.fields;
    if !acceptance::has_commands(fields) {
        return Ok(());
    }
    let evidence = checks::current_evidence(fields);
    let real_run = evidence.is_some();
    let count = acceptance::commands(fields).count();
    let mut notes = before_notes(task, evidence);
    let status = if let Some(tip) = evidence.and_then(|r| checks::string(r, acceptance::COMMIT)) {
        let green = acceptance::commands(fields)
            .filter(|(name, _)| acceptance::passed(fields, name))
            .count();
        if let Some(base) = evidence.and_then(|r| checks::string(r, acceptance::BASE)) {
            match changed_files(state, project, task, base, tip)? {
                Some(files) if !files.is_empty() => notes.push(format!(
                    "changed by the work: {} / 本次變更的檔案",
                    files.join(", ")
                )),
                None => notes.push("changed files unavailable / 無法取得變更檔案清單".into()),
                _ => {}
            }
        }
        format!("{green} of {count} passed on {tip} / 此提交通過 {green} 項，共 {count} 項")
    } else {
        format!("{count} commands awaiting a checked commit / {count} 項指令等待提交驗收")
    };
    task.fields
        .insert("acceptance".into(), JsonValue::String(status));
    // A real run speaks from its rows, passing, failing and retried alike.
    if real_run {
        let rows: Vec<_> = match task.fields.get("checks") {
            Some(JsonValue::Array(items)) => items.iter().filter_map(checks::object).collect(),
            _ => Vec::new(),
        };
        if let Some((fact, failed)) = crate::check_summary::hidden_from_rows(&rows) {
            notes.push(hidden_notice(&fact, failed));
        }
    }
    notes.extend(classifications(task, false));
    if !notes.is_empty() {
        task.fields.insert(
            "acceptanceNotes".into(),
            JsonValue::Array(notes.into_iter().map(JsonValue::String).collect()),
        );
    }
    Ok(())
}

/// Reads the snapshot a new task records and refuses the task unless the
/// chosen mod has a matching stored copy. An invalid or missing selection
/// blocks the task with a clear error instead of silently falling back to
/// the built-in mod.
pub(super) fn resolve_new_task_mod(
    data_dir: &Path,
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
) -> Result<JsonValue, WeftonError> {
    let recorded = state.store().get("projects", project)?.and_then(|record| {
        match record.fields.get("policy") {
            Some(JsonValue::Object(policy)) => policy.get("mod").cloned(),
            _ => None,
        }
    });
    let store = wefton_host_state::mod_store::FileModStore;
    let Some(recorded) = recorded else {
        wefton_mods::ensure_builtin(
            &store,
            data_dir,
            std::time::SystemTime::now(),
            std::process::id(),
        )?;
        return Ok(wefton_mods::core::builtin_selection().to_json());
    };
    let selection = wefton_mods::ModSelection::from_json(&recorded).ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "the project's chosen mod is malformed / 專案選擇的 mod 已損壞".into(),
        details: [(
            "reason".into(),
            JsonValue::String("task_mod_invalid".into()),
        )]
        .into(),
    })?;
    if selection.digest == wefton_mods::core::builtin_selection().digest {
        wefton_mods::ensure_builtin(
            &store,
            data_dir,
            std::time::SystemTime::now(),
            std::process::id(),
        )?;
    } else {
        wefton_mods::load_installed(&store, data_dir, &selection.digest)?;
    }
    Ok(recorded)
}

#[derive(Default)]
pub(super) struct Create<'a> {
    pub file: Option<&'a str>,
    pub dependencies: Vec<String>,
    pub request_id: Option<&'a str>,
    pub tier: Option<&'a str>,
    pub due: Option<&'a str>,
    pub json: bool,
}

fn io_error(_: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Cannot read or write task brief / 無法讀寫任務簡報".into(),
        details: [("reason".into(), JsonValue::String("task_brief_io".into()))].into(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    options: Create<'_>,
    state: Arc<dyn StatePorts>,
    tasks: &TaskLifecycle,
    project: &str,
    actor: &str,
    mod_snapshot: JsonValue,
    project_row: Option<&wefton_state_ports::store::StoredRecord>,
    data_dir: &Path,
    out: &mut dyn std::io::Write,
) -> Result<(ExitCode, String), WeftonError> {
    let path = options.file.ok_or_else(|| {
        error(&format!(
            "task create requires --brief-file / task create 需要 --brief-file\nExample (`wefton task create --example > brief.md`) / 範例:\n{}",
            wefton_task_rules::brief_cap::BRIEF_EXAMPLE
        ))
    })?;
    let mut bytes = Vec::new();
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let path = crate::context_defaults::translate_cli_path(path)?;
    let file = open.open(path).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(error("Brief must be a regular file / 簡報必須是一般檔案"));
    }
    file.take(wefton_task_rules::brief_cap::MAX_BRIEF_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    // Masking can shorten the capped read or replace invalid UTF-8. Check the
    // input first so a truncated or lossy copy cannot become a valid task.
    let original = wefton_task_rules::brief_hash::parse_brief_bytes(&bytes)?;
    // The brief is stored and handed to agents: it is saved without secrets.
    let bytes = wefton_foundation::redact::scrub_bytes(&bytes);
    if let std::borrow::Cow::Owned(clean) = &bytes {
        let masked = wefton_task_rules::brief_hash::parse_brief_bytes(clean)?;
        let command = |item: &&str| item.starts_with("run:");
        if original
            .acceptance
            .into_iter()
            .filter(command)
            .ne(masked.acceptance.into_iter().filter(command))
        {
            return Err(invalid_reason(
                "brief_acceptance_command_invalid",
                "Masking would change an acceptance command. Use a script or remove the sensitive-looking argument. / 遮罩會改變驗收指令，請改用腳本或移除看似敏感的參數。",
            ));
        }
    }
    // Resolve the project's main branch BEFORE creating any task so a renamed
    // or missing main branch fails with THE ONE refusal instead of skipping.
    let resolved_main = match project_row.and_then(|row| match row.fields.get("repo") {
        Some(JsonValue::String(repo)) => {
            let path = std::path::PathBuf::from(repo);
            path.is_absolute().then_some((row, path))
        }
        _ => None,
    }) {
        Some((row, repo_path)) => Some((
            repo_path.clone(),
            crate::project_main::resolve_in_repo_with_repair(row, &repo_path, Some(data_dir))?,
        )),
        None => None,
    };
    // Lines of a batch are meant: each line is its own command, so two
    // equal briefs make two tasks instead of tripping the twin guard.
    let global_reads = state.store().hold_read_connection();
    let result = create_brief_task(
        tasks,
        project,
        actor,
        &bytes,
        options.dependencies,
        options.request_id,
        wefton_cli::cli_batch::in_batch(),
        options.tier,
        Some(mod_snapshot),
        options.due,
    )
    .map_err(|mut e| {
        if !e.details.contains_key("reason") {
            e.details.insert(
                "reason".into(),
                JsonValue::String("task_create_refused".into()),
            );
            e.message
                .push_str(" / 無法建立任務，請確認權限、相依任務及驗收條件");
        }
        e
    })?;
    let id = result.task.id;
    let hash = result
        .task
        .brief_sha256
        .expect("new task or verified replay");
    let created = result.created;
    // Read back the choice on a replay too. A stored tier or acceptance
    // is never replaced by the defaults of the current program.
    let store = state.project_store(project)?;
    drop(global_reads);
    let row = store
        .get("tasks", &id)?
        .ok_or_else(|| error("task not found"))?;
    let tier = field(&row, "tier")
        .unwrap_or(wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER)
        .to_string();
    let mut policy = project_row
        .and_then(|p| p.fields.get("policy"))
        .and_then(checks::object)
        .cloned()
        .unwrap_or_default();
    if let Some(recorded) = row.fields.get("mod") {
        policy.insert("mod".into(), recorded.clone());
    }
    let policy = JsonValue::Object(policy);
    let review = review_note(&tier, &policy);
    let mut items = classifications(&row, true);
    #[cfg(target_os = "linux")]
    if !acceptance::has_commands(&row.fields) {
        use crate::n01_commands::project_checks_command as checks_command;
        let required = checks::configured(&policy);
        let trials = project_row.and_then(|record| record.fields.get("checkTrials"));
        let found: Vec<(String, Option<String>)> = checks_command::definition_names(&policy)
            .into_iter()
            .map(|name| {
                let outcome = trials
                    .and_then(checks::object)
                    .and_then(|rows| rows.get(&name))
                    .and_then(checks::object)
                    .and_then(|row| row.get("outcome"))
                    .and_then(|outcome| match outcome {
                        JsonValue::String(outcome) => Some(outcome.clone()),
                        _ => None,
                    });
                (name, outcome)
            })
            .collect();
        // No definitions at all and nothing required: the no-checks line
        // stands once per project. A failed check is still narrated when
        // a sibling already stands required, so the found branch below
        // runs whenever definitions exist and skips required names.
        if found.is_empty() && required.is_empty() {
            // The no-checks line stands once per project: only the first
            // task carries it. A count that fails reads as first, like
            // before. Open and status keep saying it.
            let first = state
                .project_store(project)
                .and_then(|store| store.list_page("tasks", "", 2))
                .map(|rows| rows.len() <= 1)
                .unwrap_or(true);
            if first {
                let set =
                    checks_command::set_command(project, "checks.json", Some(actor), data_dir);
                items.push(
                    wefton_cli::ui_text::pick(
                        &format!("nothing will be run for this task; to set checks: {set}"),
                        &format!("這項任務不會執行任何檢查；若要設定檢查：{set}"),
                    )
                    .into(),
                );
            }
        } else {
            for (name, outcome) in &found {
                if required.contains(&name.as_str()) {
                    continue;
                }
                let (en, zh, _) = checks_command::found_sentence(
                    project,
                    name,
                    outcome.as_deref(),
                    Some(actor),
                    data_dir,
                    false,
                );
                items.push(wefton_cli::ui_text::pick(&en, &zh).into());
            }
        }
    }
    #[cfg(target_os = "linux")]
    let mut row = row;
    #[cfg(target_os = "linux")]
    if acceptance::has_commands(&row.fields)
        && let Some((repo, main)) = &resolved_main
        && !row.fields.contains_key("acceptanceTrial")
        && checks::revision(&row.fields) == 0
    {
        match trial(state.clone(), data_dir, project, actor, &row, repo, &main.oid) {
            Ok(value) => {
                // A trial is advisory. If the task has already moved on, the
                // report runner will measure its actual assigned base.
                if store.update("tasks", &id, Some(row.version), &mut |current| {
                    current.fields.insert("acceptanceTrial".into(), value.clone());
                    Ok(Some(current.clone()))
                }).is_err() {
                    items.push("Could not save the trial. The host will check the assigned base on report. / 無法儲存試跑結果，回報時會檢查指派的基準版本。".into());
                }
                row.fields.insert("acceptanceTrial".into(), value);
            }
            Err(e) => items.push(format!("Could not run acceptance on the base. Check the project sandbox and try an offline test. / 基準版本無法驗收，請檢查專案沙盒並改用離線測試。 {}",e.message)),
        }
    }
    items.extend(before_notes(&row, None));
    // Entries paths that are not on the project's main branch get a warning
    // line, and a JSON field with --json. Projects without a repo stay silent.
    let verified = project_row
        .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
    let (missing, branch) = match &resolved_main {
        Some((repo_path, resolved)) => (
            entries_missing_on_main(&bytes, repo_path, &resolved.reference, verified.as_ref()),
            resolved.branch.as_str(),
        ),
        None => (Vec::new(), "main"),
    };
    if options.json {
        writeln!(
            out,
            "{}",
            serde_json::json!({"taskId":id,"briefSha256":hash,"created":created,"entriesNotOnMain":missing,"tier":tier,"review":review,"acceptance":items})
        )
    } else {
        let mut text = format!("Task / 任務 {id} briefSha256={hash} created={created}\n");
        text.push_str(&format!("tier: {tier} ({review})\n"));
        let held = wefton_foundation::redact::held_value_registry();
        for item in items {
            let item = wefton_contracts::outside_text::OutsideText::new(&item).plain_for_person(
                &held, wefton_contracts::outside_text::PersonStyle::OneLine, 4096);
            text.push_str(&format!("acceptance: {item}\n"));
        }
        for path in &missing {
            text.push_str(&format!(
                "warning: entries path {path} is not on {branch}; if it is to be made, write it as new:{path} / 警告：entries 路徑 {path} 不在 {branch} 上；若要新建，請寫成 new:{path}\n"
            ));
        }
        write!(out, "{text}")
    }
    .map_err(io_error)?;
    Ok((ExitCode::Success, id))
}

/// Entries paths of the brief that are absent from the project's main branch.
/// `new:`-marked paths are declared new; absolute, escaping, or odd
/// paths are unverifiable; all are skipped, never warned about.
fn entries_missing_on_main(
    brief: &[u8],
    repo: &Path,
    main_ref: &str,
    verified: Option<&wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(brief) else {
        return Vec::new();
    };
    wefton_task_rules::brief_cap::brief_entries(text)
        .into_iter()
        .filter(|entry| {
            !entry.starts_with("new:")
                && !entry.starts_with('/')
                && !entry.contains("..")
                && !entry.contains(':')
                && git_text(
                    repo,
                    &["cat-file", "-t", &format!("{main_ref}:{entry}")],
                    verified,
                )
                .is_none()
        })
        .collect()
}

/// Names the task's recorded mod, its short digest and the settings that
/// really apply: the current project settings win over the recorded mod,
/// and the output says which side won.
pub(super) fn enrich_mod_fields(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    row: &mut wefton_state_ports::store::StoredRecord,
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::JsonNumber;
    let Some(recorded) = row.fields.get("mod").cloned() else {
        return Ok(());
    };
    let Some(selection) = wefton_mods::ModSelection::from_json(&recorded) else {
        return Ok(());
    };
    row.fields.insert(
        "modDigestShort".into(),
        JsonValue::String(wefton_mods::short_digest(&selection.digest).to_owned()),
    );
    let record = state
        .store()
        .get("projects", project)?
        .map(|record| {
            wefton_state_ports::store::review_mode_migration::migrate_review_mode(state, record)
        })
        .transpose()?;
    let policy = record
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    let effective = wefton_mods::task_review(policy, Some(&recorded));
    let mode = JsonValue::Object(
        [
            (
                "value".to_owned(),
                JsonValue::String(effective.mode.clone()),
            ),
            (
                "source".to_owned(),
                JsonValue::String(effective.mode_source.as_str().to_owned()),
            ),
            (
                "modValue".to_owned(),
                JsonValue::String(effective.mod_mode.clone()),
            ),
        ]
        .into(),
    );
    let rounds = JsonValue::Object(
        [
            (
                "value".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(effective.max_rework_rounds))),
            ),
            (
                "source".to_owned(),
                JsonValue::String(effective.rounds_source.as_str().to_owned()),
            ),
            (
                "modValue".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(
                    effective.mod_max_rework_rounds,
                ))),
            ),
        ]
        .into(),
    );
    row.fields.insert(
        "modEffective".into(),
        JsonValue::Object(
            [
                ("reviewMode".to_owned(), mode),
                ("maxReworkRounds".to_owned(), rounds),
            ]
            .into(),
        ),
    );
    Ok(())
}

pub(super) fn show(
    row: &mut wefton_state_ports::store::StoredRecord,
    raw: bool,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    if let Some(description) = wefton_contracts::dispatch_directives::task_brief(&row.fields) {
        if raw {
            return out.write_all(description.as_bytes()).map_err(io_error);
        }
        let digest = wefton_foundation::sha256_hex(description.as_bytes());
        row.fields
            .entry("briefSha256".into())
            .or_insert(JsonValue::String(digest));
        row.fields
            .entry("briefOrigin".into())
            .or_insert(JsonValue::String("legacy".into()));
    } else if raw {
        return Err(error("Task has no brief / 任務沒有簡報"));
    }
    row.fields.entry("tier".into()).or_insert_with(|| {
        JsonValue::String(wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER.into())
    });
    Ok(())
}
pub(super) fn show_deadline(row: &mut wefton_state_ports::store::StoredRecord) {
    use wefton_foundation::deadline;
    use wefton_state_ports::reminders::{handover, number};
    if let Some(due) = number(&row.fields, "dueAt") {
        row.fields
            .insert("dueLocal".into(), JsonValue::String(deadline::display(due)));
        row.fields.remove("dueSince");
    }
    if let Some(moved) = handover(&row.fields)
        && let Some(at) = moved.at_ms()
    {
        let last = [
            ("fromSeat".into(), JsonValue::String(moved.from.into())),
            ("toSeat".into(), JsonValue::String(moved.to.into())),
            ("atLocal".into(), JsonValue::String(deadline::display(at))),
        ]
        .into();
        row.fields
            .insert("lastHandover".into(), JsonValue::Object(last));
    }
    row.fields.remove("handoverMove");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use wefton_contracts::review_wait::{HIDDEN_FACT_KEY, HiddenFact, HiddenKind};

    fn trial_row(failed: bool) -> StoredRecord {
        let fact = HiddenFact {
            paths: vec![("src/redacted.txt".to_string(), HiddenKind::OwnRule)],
            total: 1,
            own_total: 1,
            builtin_total: 0,
        };
        let trial = JsonValue::Object(BTreeMap::from([
            ("green".into(), JsonValue::Array(Vec::new())),
            (
                "failed".into(),
                JsonValue::Object(
                    failed
                        .then(|| ("acceptance.1".to_string(), JsonValue::String("3".into())))
                        .into_iter()
                        .collect(),
                ),
            ),
            ("unavailable".into(), JsonValue::Object(BTreeMap::new())),
            (HIDDEN_FACT_KEY.into(), fact.to_json()),
        ]));
        StoredRecord {
            id: "t-trial".into(),
            version: 1,
            fields: BTreeMap::from([("acceptanceTrial".into(), trial)]),
        }
    }

    #[test]
    fn before_notes_renders_the_trial_fact_until_a_real_run_exists() {
        let row = trial_row(false);
        let notes = before_notes(&row, None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("1 hidden by your red-list.txt"),
            "{}",
            notes[0]
        );
        assert!(notes[0].contains("src/redacted.txt"), "{}", notes[0]);
        assert!(!notes[0].contains("may come from them"), "{}", notes[0]);
        let row = trial_row(true);
        let notes = before_notes(&row, None);
        assert!(
            notes.iter().any(|note| note.contains("may come from them")),
            "{notes:?}"
        );
        let blank = BTreeMap::new();
        assert!(
            before_notes(&row, Some(&blank))
                .iter()
                .all(|note| !note.contains("red-list.txt")),
            "{notes:?}"
        );
    }

    #[test]
    fn before_notes_without_a_fact_prints_as_before() {
        let mut row = trial_row(false);
        if let Some(JsonValue::Object(trial)) = row.fields.get_mut("acceptanceTrial") {
            trial.remove(HIDDEN_FACT_KEY);
        }
        assert!(before_notes(&row, None).is_empty());
    }
}
