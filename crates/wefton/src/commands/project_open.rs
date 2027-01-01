//! `project open` on Linux and Windows: one handler, one set of flags, refusals and
//! JSON fields. Only the sandbox policy it starts from, the copy preparation and the
//! Windows effect authorization differ per platform, each behind its own call.
use crate::n01_commands::shared::{
    Flags, agents_of, canonical_actor_of, inputs_of, io_failure, line, text, usage, with_services,
};
use std::io::Write;
use std::sync::Arc;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

/// The platform name the project copy and its Git environment are prepared for.
const PLATFORM: &str = if cfg!(windows) { "win32" } else { "linux" };

/// The sandbox policy a new project starts from: the data folder's initialized sandbox,
/// or an empty policy when none is initialized.
fn initialized_policy(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<JsonValue, WeftonError> {
    #[cfg(windows)]
    let policy = crate::app_entry::n01_project::initialized_windows_sandbox(filesystem)?;
    #[cfg(not(windows))]
    let policy = crate::app_entry::n01_project::initialized_sandbox(filesystem)?;
    Ok(match policy {
        JsonValue::Null => JsonValue::Object(Default::default()),
        policy => policy,
    })
}

/// The found line for a first open with detected checks: plain words with
/// the command that replaces them. Trial outcomes arrive later, in the
/// reopen rows (checks that still need a decision also appear in status);
/// this line says only what detection found.
fn found_hint(policy: &JsonValue) -> Option<crate::app_entry::check_detect::ChecksHint> {
    let mut names = std::collections::BTreeSet::new();
    if let JsonValue::Object(policy) = policy {
        for key in ["checks", "sandbox_checks"] {
            if let Some(JsonValue::Object(definitions)) = policy.get(key) {
                names.extend(definitions.keys().cloned());
            }
        }
    }
    let mut cmds = Vec::new();
    for name in names.into_iter().take(20) {
        let Some(definition) = wefton_review::verify_checks::check_definition_of(policy, &name)
        else {
            continue;
        };
        let argv = definition.argv.join(" ");
        let cmd = match wefton_review::check_plan::check_definition_cwd(policy, &name) {
            Ok(cwd) if cwd != "." => format!("{argv} ({cwd})"),
            _ => argv,
        };
        cmds.push(format!("{name} ({cmd})"));
    }
    if cmds.is_empty() {
        return None;
    }
    Some(crate::app_entry::check_detect::ChecksHint {
        reason: "checks_detected",
        message: wefton_cli::ui_text::pick(
            &format!(
                "found your tests: {}; trial running; results appear on reopen",
                cmds.join(", ")
            ),
            &format!(
                "找到測試：{}，正在試跑。結果會顯示於下次開啟",
                cmds.join(", ")
            ),
        )
        .to_owned(),
    })
}

/// Once open has assigned an id, only checks set can replace the definitions.
fn set_checks_command(context: &GlobalContext, project: &str, actor: &str, file: &str) -> String {
    crate::n01_commands::project_checks_command::set_command(
        project,
        file,
        Some(actor),
        &context.data_dir,
    )
}

/// A creation-only option the reopen cannot honor: refused, with the
/// command that does it.
fn reopen_refusal(reason: &str, en: String, zh: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: std::collections::BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]),
    }
}

/// Whether a reopened flag repeats the stored path: canonicalized when
/// both sides resolve, plain text otherwise.
fn same_path(stored: &str, want: &str) -> bool {
    if stored == want {
        return true;
    }
    match (std::fs::canonicalize(stored), std::fs::canonicalize(want)) {
        (Ok(have), Ok(want)) => have == want,
        _ => false,
    }
}

/// A path as it is typed on this system: a Windows canonical drive path drops its
/// `\\?\` prefix, which shells and most tools do not accept. Other paths are
/// shown unchanged.
fn shown_path(path: &str) -> JsonValue {
    let shown = match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest,
        _ => path,
    };
    text(shown)
}

#[cfg(target_os = "linux")]
/// `project open` reads `sandbox/approved-roots.json` (written by the
/// `setup` sandbox step, which runs before the project step), so a data
/// directory without it was never set up: refuse with the setup step
/// instead of failing deep inside service composition.
fn require_setup(context: &GlobalContext) -> Result<(), WeftonError> {
    use crate::app_entry::readiness::{self, Need};
    let data_dir = &context.data_dir;
    // Leave absent roots to the shared data_dir_missing check in with_services.
    if !data_dir.is_dir() || data_dir.join("sandbox/approved-roots.json").is_file() {
        return Ok(());
    }
    let dir = data_dir.display().to_string();
    let next = readiness::decide(Need::Sandbox, None)
        .in_context(context)
        .command;
    let en = format!("data directory '{dir}' is not set up yet; run '{next}' first");
    let zh = format!("資料目錄 '{dir}' 尚未設定；請先執行 '{next}'");
    Err(WeftonError {
        code: ErrorCode::NotFound,
        message: format!("{en} / {zh}"),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("data_dir_not_setup".into()),
            ),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]),
    })
}

/// `project open` refuses a git older than the one floor everything needs
/// (2.38: `merge-tree --write-tree` at review and promote), before anything
/// starts: with an older git the open itself would run and the job would
/// refuse, misreport or silently degrade in the middle. Only a proven-old
/// version refuses; a missing or unparsable git is left to the existing
/// repository failures further down, as before. Linux only, like the setup
/// and doctor git canary it shares the floor with.
#[cfg(target_os = "linux")]
fn require_git_version() -> Result<(), WeftonError> {
    use wefton_isolation_backends::sandbox_canary::{
        GIT_MINIMUM, git_version_supported, parse_git_version,
    };
    let Ok(mut command) = wefton_process::worktree_git::git_command(
        std::path::Path::new("/"),
        ["--version"],
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    ) else {
        return Ok(());
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = wefton_process::reap::Waited::spawn(&mut command) else {
        return Ok(());
    };
    let start = std::time::Instant::now();
    let budget = std::time::Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if start.elapsed() >= budget {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    if !status.is_some_and(|status| status.success()) {
        return Ok(());
    }
    let mut bytes = Vec::new();
    if let Some(stdout) = child.take_stdout() {
        use std::io::Read;
        stdout.take(4096).read_to_end(&mut bytes).ok();
    }
    let Some(found) = parse_git_version(&String::from_utf8_lossy(&bytes)) else {
        return Ok(());
    };
    if git_version_supported(found) {
        return Ok(());
    }
    let en = format!(
        "Update git to {}.{} or newer (found {}.{}.{}; Ubuntu 22.04: `sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`).",
        GIT_MINIMUM.0, GIT_MINIMUM.1, found.0, found.1, found.2
    );
    let zh = format!(
        "請將 git 更新到 {}.{} 以上版本（目前 {}.{}.{}；Ubuntu 22.04：`sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`）。",
        GIT_MINIMUM.0, GIT_MINIMUM.1, found.0, found.1, found.2
    );
    Err(WeftonError {
        code: ErrorCode::Incompatible,
        message: format!("{en} / {zh}"),
        details: std::collections::BTreeMap::from([
            ("reason".into(), JsonValue::String("git_too_old".into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]),
    })
}

pub(crate) fn open(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(2..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_OPEN,
    )?;
    if !flags.words.is_empty() {
        return Err(usage("project open takes no arguments"));
    }
    // A person at a terminal takes their own name, as other person
    // commands do; scripts stay explicit.
    let actor = match flags.actor(context) {
        Ok(actor) => actor,
        Err(_) if crate::app_entry::readiness::terminal(flags.has("json")) => {
            crate::app_entry::setup_flow::human_actor()
        }
        Err(error) => return Err(error),
    };
    if let Some(repo) = flags.value("repo") {
        wefton_projects::project_store::reject_url_userinfo(repo)?;
    }
    #[cfg(target_os = "linux")]
    require_setup(context)?;
    #[cfg(target_os = "linux")]
    require_git_version()?;
    let mut defaulted = Vec::new();
    let repo = match flags.value("repo") {
        // A leading agent on Windows passes Windows spellings; translate
        // or refuse naming the Linux path, like every path flag here.
        Some(value) => crate::context_defaults::translate_cli_path(value)?,
        None => {
            defaulted.push("repo");
            let cwd = std::env::current_dir().map_err(io_failure)?;
            crate::app_entry::n01_project_defaults::repo(&cwd)?
        }
    };
    let terminal = crate::app_entry::readiness::terminal(flags.has("json") || context.json_output);
    let mut network_notice = None;
    let mut resumed_copy = false;
    let opened_project = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, None);
        let agents = agents_of(handles)?;
        let mut env = execution.child_environment.clone();
        env.retain(|key, _| !key.starts_with("GIT_"));
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            agents,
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
                    env.clone(),
                    PLATFORM.to_owned(),
                    execution.git_run.clone(),
                ),
            ),
        );
        if !wefton_projects::project_gate::leader_or_human(&store, &actor, None, None) {
            let found = crate::app_entry::n01_project_defaults::existing_for_repo(
                state.state.as_ref(),
                &store,
                &repo,
            )?;
            if let Some(project) = found
                && let Some(row) = state.state.store().get("projects", &project.id)?
            {
                let repair = crate::project_main::project_reopen_command(
                    &row,
                    std::path::Path::new(&repo),
                    &context.data_dir,
                );
                let mut error = crate::app_entry::n01_project::project_open_leader_required(
                    None,
                    &context.data_dir,
                );
                error.message.push_str(&format!("; a person can open the project with `{repair}` / 本人可執行 `{repair}` 重新開啟專案"));
                return Err(error);
            }
            return Err(crate::app_entry::n01_project::project_open_leader_required(
                Some(&repo),
                &context.data_dir,
            ));
        }
        let (leadership, clock) = crate::n01_commands::shared::leadership_of(set)?;
        // Serialize discovery and publication of an open. This outer
        // command lock is separate from the project's authority locks,
        // which the store and copy allocator acquire in their own order.
        let _open_lock = state.state.store().acquire_file_lock(
            std::path::Path::new("locks/open-project.lock"),
            &wefton_state_ports::store::LockOptions {
                timeout: std::time::Duration::from_secs(3),
                stale_after: std::time::Duration::ZERO,
            },
        )?;
        let existing = crate::app_entry::n01_project_defaults::existing_for_repo(
            state.state.as_ref(),
            &store,
            &repo,
        )?;
        let pending = if let Some(project) = existing.as_ref() {
            let row = state.state.store().get("projects", &project.id)?;
            row.filter(|row| row.fields.get("openCopyPending") == Some(&JsonValue::Bool(true)))
                .map(|row| (project.clone(), row))
        } else {
            None
        };
        if let Some(mut existing) = existing
            && pending.is_none()
        {
            // Creation-only options are applied or refused, never silently
            // ignored: a rename applies, a checks file refuses with the
            // command that replaces it. Refusals come first, so a refused
            // reopen changes nothing. Repeated owner-agent, worktree and
            // evidence-dir reuse the stored copy instead.
            if let Some(path) = flags.value("sandbox-checks") {
                let path = crate::context_defaults::translate_cli_path(path)?;
                let set = set_checks_command(context, &existing.id, &actor, &path);
                return Err(reopen_refusal(
                    "open_checks_use_set",
                    format!(
                        "project '{}' is already open; its checks cannot be replaced here; to replace them: {set}",
                        existing.id
                    ),
                    format!(
                        "專案 '{}' 已開啟；此處無法取代其檢查；取代請執行：{set}",
                        existing.id
                    ),
                ));
            }
            // owner-agent names the worker that owns the work copy: on a
            // reopen the stored copy stays, and taking the lead is the
            // leader-acquire command's work, so a repeated flag reuses
            // instead of refusing.
            // A repeated worktree or evidence-dir reuses the stored paths.
            // A different one is refused, never silently ignored: the open
            // below would resolve it the same way the first open did, and
            // the record carries none until something stores them, so only
            // a recorded difference refuses.
            let paths = crate::app_entry::n01_project_defaults::reuse_paths(
                state.state.as_ref(),
                &existing.id,
            )?;
            for (flag, stored) in [
                ("worktree", paths.worktree.as_deref()),
                ("evidence-dir", paths.evidence_dir.as_deref()),
            ] {
                if let Some(want) = flags.value(flag) {
                    let want = crate::context_defaults::translate_cli_path(want)?;
                    if let Some(stored) = stored
                        && !same_path(stored, &want)
                    {
                        return Err(reopen_refusal(
                            "open_paths_fixed",
                            format!(
                                "project '{}' already uses {flag} '{stored}'; paths are fixed at open; to work elsewhere, copy the repo to the new path and open it there: wefton project open --repo <new-path>",
                                existing.id
                            ),
                            format!(
                                "專案 '{}' 已使用 {flag} '{stored}'；路徑在開啟時即固定；若要換處工作，請把 repo 複製到新路徑再開啟：wefton project open --repo <new-path>",
                                existing.id
                            ),
                        ));
                    }
                }
            }
            let project_row = state
                .state
                .store()
                .get("projects", &existing.id)?
                .ok_or_else(|| {
                    reopen_refusal(
                        "project_not_found",
                        format!("project '{}' disappeared during reopen", existing.id),
                        format!("專案 '{}' 在重新開啟期間消失", existing.id),
                    )
                })?;
            let existing_repo = std::path::PathBuf::from(existing.repo.clone().unwrap_or_default());
            let current_main_ref = wefton_feature_ports::main_ref::effective_main_ref(
                wefton_feature_ports::main_ref::stored_main_ref(&project_row.fields)?,
            )?;
            if let Err(mut error) = crate::project_main::normalize_new_main_ref(&current_main_ref) {
                // The data-dir flag joins the same builder (not a string
                // append after it), so the whole line renders as one command.
                let data_dir_flag = if context.data_source.as_str() == "flag" {
                    context.data_dir.to_str()
                } else {
                    None
                };
                let command = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "project",
                    "set-main-branch",
                ])
                .raw("<name>")
                .flag("project", &existing.id)
                .flag("actor", &actor)
                .opt_flag("data-dir", data_dir_flag)
                .to_string();
                error.message = format!(
                    "This project's main branch is reserved for generated branches; choose an existing branch with {command} / 此專案的主分支保留供系統產生分支使用；請用 {command} 選擇現有分支"
                );
                return Err(error);
            }
            let current_branch =
                wefton_feature_ports::main_ref::short_branch_name(&current_main_ref);
            if let Some(want_branch) = flags.value("main-branch") {
                let want_ref = crate::project_main::normalize_new_main_ref(want_branch)?;
                if want_ref != current_main_ref {
                    let want_short = wefton_feature_ports::main_ref::short_branch_name(&want_ref);
                    let set = wefton_foundation::next_command::PrintedCommand::wefton(&[
                        "project",
                        "set-main-branch",
                    ])
                    .arg(want_short)
                    .flag("project", &existing.id)
                    .flag("actor", &actor)
                    .flag("data-dir", context.data_dir.to_string_lossy());
                    return Err(reopen_refusal(
                        "open_main_branch_use_set",
                        format!(
                            "project '{}' already tracks main branch '{current_branch}' ({current_main_ref}); to change it: {set}",
                            existing.id
                        ),
                        format!(
                            "專案 '{}' 已追蹤主分支 '{current_branch}'（{current_main_ref}）；若要變更請執行：{set}",
                            existing.id
                        ),
                    ));
                }
            }
            // An older row names no verified git folder, and a worktree whose `.git`
            // no longer matches names a stale one: the person's reopen verifies once,
            // the repair the refusal sentences name. After the refusals above, so a
            // refused reopen changes nothing. The proved folder is stored only below,
            // in the reopen's single commit together with the rename: every step after
            // this one (resolving main, taking the lead) can still refuse, and a
            // refused or crashed reopen leaves the record exactly as it was. A renewed
            // folder is reported in one line and audited with its old and new identity.
            let pending_folder = if let Some(repo) = existing.repo.as_deref() {
                crate::app_entry::n01_project::verify_reopen_git_folder(
                    state.state.as_ref(),
                    &existing.id,
                    std::path::Path::new(repo),
                    &context.data_dir,
                    &actor,
                )?
            } else {
                None
            };
            let renewal_pending = pending_folder
                .as_ref()
                .is_some_and(|pending| pending.renewal.is_some());
            // The resolve below must see the just-proved folder (a legacy row has no
            // stored one yet): an in-memory copy of the row carries it. Never written.
            let mut effective_row = project_row.clone();
            if let Some(pending) = pending_folder.as_ref() {
                effective_row.fields.insert(
                    wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.into(),
                    pending.verified.json(),
                );
            }
            let resolved_main =
                crate::project_main::resolve_in_repo(&effective_row, &existing_repo)
                    .map_err(|error| note_reopen_failure(error, renewal_pending))?;
            crate::app_entry::n01_lead::take_for_project(
                state.state.as_ref(),
                handles.as_ref(),
                &leadership,
                context,
                &existing.id,
                &actor,
                clock.now(),
            )
            .map_err(|error| note_reopen_failure(error, renewal_pending))?;
            // The reopen's only commit: the proved folder (if any) with the rename (if
            // any). Everything that can still refuse ran above, so a refusal below
            // this point never follows a half-stored record.
            crate::app_entry::n01_project::open_test_checkpoint("reopen_commit");
            let rename: Option<String> = flags
                .value("name")
                .filter(|name| *name != existing.name)
                .map(str::to_owned);
            let mut applied = Vec::new();
            if let Some(name) = rename.as_ref() {
                existing.name = name.clone();
                applied.push("name".to_owned());
            }
            let renewal = pending_folder
                .as_ref()
                .and_then(|pending| pending.renewal.as_ref());
            // The "a person opened this" stamp needs the one person
            // question, not the shape of the actor: a made-up
            // `human:<name>` over MCP never stamps it.
            let update_human =
                wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli")
                    .is_ok()
                    && project_row.fields.get("lastHumanOpenedBy")
                        != Some(&JsonValue::String(actor.clone()));
            if rename.is_some() || pending_folder.is_some() || update_human {
                use wefton_state_ports::store::{AuditObligation, AuditedChange};
                let mut row = project_row;
                if update_human {
                    row.fields
                        .insert("lastHumanOpenedBy".into(), JsonValue::String(actor.clone()));
                }
                if let Some(name) = rename {
                    row.fields.insert("name".into(), JsonValue::String(name));
                }
                if let Some(pending) = pending_folder.as_ref() {
                    row.fields.insert(
                        wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.into(),
                        pending.verified.json(),
                    );
                }
                // Carry the confirmed launch policy through the audited row replacement.
                if matches!(row.fields.get("policyRevision"), Some(JsonValue::Number(JsonNumber::Unsigned(revision))) if *revision > 0 && *revision == row.version)
                    && let Some(next) = row.version.checked_add(1)
                {
                    row.fields.insert(
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(next)),
                    );
                }
                let label = format!("project.open:{}:{}", existing.id, row.version);
                let hex: String = label.bytes().map(|byte| format!("{byte:02x}")).collect();
                let key = format!("audit.obligation/{hex}");
                let notice = renewal.map(git_folder_renewed_line);
                let event = crate::app_entry::n01_project_defaults::reopen_event(
                    &existing,
                    &actor,
                    renewal,
                    Some(&key),
                    notice.as_deref(),
                )?;
                state
                    .state
                    .store()
                    .commit_audited_at_head(
                        &[AuditedChange::Replace {
                            collection: "projects".into(),
                            record: row,
                        }],
                        &[AuditObligation {
                            key,
                            after_seq: 0,
                            event,
                        }],
                    )
                    .map_err(|error| note_reopen_failure(error, renewal_pending))?;
                crate::app_entry::n01_project::open_test_checkpoint("after_commit");
            } else {
                crate::app_entry::n01_project_defaults::audit_reopen(
                    state.state.as_ref(),
                    &existing,
                    &actor,
                    None,
                )?;
            }
            let record = state.state.store().get("projects", &existing.id)?;
            let checks_source = match record
                .as_ref()
                .and_then(|row| row.fields.get("checksSource"))
            {
                Some(JsonValue::String(source)) if source == "detected" => "detected",
                Some(JsonValue::String(source)) if source == "file" => "file",
                _ => "none",
            };
            #[cfg(target_os = "linux")]
            let trial_rows = crate::n01_commands::project_checks_command::take_trial_notice(
                state.state.store(),
                &existing.id,
                record.as_ref(),
                &actor,
                &context.data_dir,
            )?;
            #[cfg(not(target_os = "linux"))]
            let trial_rows = Vec::new();
            let checks_hint = if record
                .as_ref()
                .is_some_and(|row| !row.fields.contains_key("checksSource"))
            {
                let command = wefton_foundation::next_command::command(&[
                    "project".into(),
                    "checks".into(),
                    "show".into(),
                    "--project".into(),
                    existing.id.clone(),
                    "--actor".into(),
                    actor.clone(),
                    "--data-dir".into(),
                    context.data_dir.to_string_lossy().into_owned(),
                ]);
                Some(crate::app_entry::check_detect::ChecksHint {
                    reason: "checks_source_unrecorded",
                    message: format!(
                        "The check source was not recorded; inspect the saved checks with {command}. / 尚未記錄檢查來源；請使用 {command} 查看已儲存的檢查。"
                    ),
                })
            } else {
                None
            };
            return Ok((
                existing,
                None,
                Some(paths),
                (checks_source, checks_hint, state.state.clone()),
                trial_rows,
                applied,
                resolved_main,
                pending_folder.and_then(|pending| pending.renewal),
            ));
        }
        let (pending, prior) = pending.unzip();
        let resolved_main = if let Some(row) = prior.as_ref() {
            // A retry keeps the published mainRef and policy. Resolve that branch
            // again before removing any unfinished copy, even if HEAD has moved.
            let saved = crate::project_main::resolve_in_repo_with_repair(
                row,
                std::path::Path::new(&repo),
                Some(&context.data_dir),
            )?;
            if let Some(want) = flags.value("main-branch")
                && crate::project_main::normalize_new_main_ref(want)? != saved.reference
            {
                let branch = &saved.branch;
                return Err(reopen_refusal(
                    "project_copy_pending",
                    format!(
                        "The interrupted open selected '{branch}'. Retry without --main-branch to finish that copy."
                    ),
                    format!(
                        "上次開啟中斷時已選擇分支 '{branch}'，請省略 --main-branch 重試以完成副本。"
                    ),
                ));
            }
            saved
        } else {
            crate::project_main::detect_at_open(
                std::path::Path::new(&repo),
                flags.value("main-branch"),
                &env,
            )?
        };
        let name = match flags.value("name") {
            Some(value) => value.to_owned(),
            None => {
                defaulted.push("name");
                crate::app_entry::n01_project_defaults::name(&repo)?
            }
        };
        let owner = match flags.value("owner-agent") {
            Some(value) => value.to_owned(),
            None => {
                defaulted.push("owner-agent");
                "worker".to_owned()
            }
        };
        let worktree = flags
            .value("worktree")
            .map(crate::context_defaults::translate_cli_path)
            .transpose()?
            .map(std::path::PathBuf::from);
        let evidence_dir = flags
            .value("evidence-dir")
            .map(crate::context_defaults::translate_cli_path)
            .transpose()?
            .map(std::path::PathBuf::from);
        if worktree.is_none() {
            defaulted.push("worktree");
        }
        if evidence_dir.is_none() {
            defaulted.push("evidence-dir");
        }
        if worktree.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(usage("worktree must be an absolute path"));
        }
        if evidence_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(usage("evidence dir must be an absolute path"));
        }
        if evidence_dir.as_ref().is_some_and(|path| !path.is_dir()) {
            return Err(usage("evidence dir does not exist"));
        }
        let (policy, checks_source, checks_hint) = if let Some(project) = pending.as_ref() {
            if worktree.is_some() || evidence_dir.is_some() {
                let command = wefton_foundation::next_command::command(&[
                    "project".into(),
                    "open".into(),
                    "--actor".into(),
                    actor.clone(),
                    "--repo".into(),
                    repo.clone(),
                    "--data-dir".into(),
                    context.data_dir.to_string_lossy().into_owned(),
                ]);
                return Err(reopen_refusal(
                    "project_copy_pending",
                    format!(
                        "The first project copy was interrupted; continue with the default copy paths using {command}."
                    ),
                    format!("第一份專案副本建立中斷；請以預設副本路徑繼續：{command}。"),
                ));
            }
            resumed_copy = true;
            let source = match prior
                .as_ref()
                .and_then(|row| row.fields.get("checksSource"))
            {
                Some(JsonValue::String(source)) if source == "file" => "file",
                Some(JsonValue::String(source)) if source == "detected" => "detected",
                _ => "none",
            };
            (project.policy.clone(), source, None)
        } else {
            let mut policy = initialized_policy(state.filesystem.as_ref())?;
            let sandbox_checks = flags
                .value("sandbox-checks")
                .map(crate::context_defaults::translate_cli_path)
                .transpose()?;
            let (source, hint) = crate::app_entry::check_detect::resolve(
                state.filesystem.as_ref(),
                std::path::Path::new(&repo),
                flags
                    .value("main-branch")
                    .map(|_| resolved_main.oid.as_str()),
                &env,
                sandbox_checks.as_deref().map(std::path::Path::new),
                &mut policy,
            )?;
            (policy, source, hint)
        };
        // Discovery already made every runnable check required. Publish
        // that policy with the project, before a report or trial can race it.
        #[cfg(windows)]
        crate::win_check::win_ensure_effect_authorization(state, execution, &actor)?;
        if project_network(&policy) == Some("full") {
            let notice = network_open_line(&context.data_dir);
            if terminal {
                writeln!(out, "{notice}").map_err(io_failure)?;
                out.flush().map_err(io_failure)?;
            } else {
                network_notice = Some(notice);
            }
        }
        let request = wefton_projects::project_store::OpenProjectRequest {
            checks_source: Some(checks_source),
            name,
            repo: Some(repo.clone()),
            policy: Some(policy),
            actor: actor.clone(),
            now: std::time::SystemTime::now(),
            main_ref: Some(resolved_main.reference.clone()),
            verified_git_folder: None,
        };
        let repair = if let Some(row) = prior.as_ref() {
            crate::project_main::project_reopen_command(
                row,
                std::path::Path::new(&repo),
                &context.data_dir,
            )
        } else {
            let person = if wefton_cli::person::admit_person(
                Some(&actor),
                context.data_source == "worker-cli",
            )
            .is_ok()
            {
                actor.clone()
            } else {
                format!(
                    "human:{}",
                    std::env::var("USER")
                        .or_else(|_| std::env::var("USERNAME"))
                        .unwrap_or_else(|_| "op".into())
                )
            };
            wefton_foundation::next_command::command(&[
                "project".into(),
                "open".into(),
                "--actor".into(),
                person,
                "--repo".into(),
                repo.clone(),
                "--data-dir".into(),
                context.data_dir.to_string_lossy().into_owned(),
            ])
        };
        let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
            execution.process.clone(),
            state.filesystem.clone(),
            env.clone(),
            PLATFORM,
            execution.git_run.clone(),
        )
        .with_reopen_command(Some(repair));
        let ports = crate::app_entry::n01_project::CopyPorts {
            allocator: &allocator,
            filesystem: state.filesystem.as_ref(),
            effect: handles.as_ref(),
            owner_agent_id: &owner,
        };
        #[cfg(target_os = "linux")]
        let new_copy = || {
            crate::app_entry::n01_project::open_project_defaulted(
                &store,
                &request,
                worktree.as_deref(),
                &context.data_dir,
                evidence_dir.as_deref(),
                &env,
                &ports,
            )
        };
        #[cfg(target_os = "linux")]
        let (project, copy, evidence) = if let Some(project) = pending {
            crate::app_entry::n01_project::resume_project_defaulted(
                &store,
                &request,
                &context.data_dir,
                &env,
                &ports,
                project,
            )?
        } else {
            new_copy()?
        };
        #[cfg(windows)]
        let (project, copy, evidence) = crate::app_entry::n01_project::open_project_windows(
            &store,
            &request,
            worktree.as_deref(),
            &context.data_dir,
            evidence_dir.as_deref(),
            &env,
            &ports,
            pending,
        )?;
        crate::app_entry::n01_project::take_setup_review(
            &store,
            &context.data_dir,
            &project.id,
            &actor,
        )?;
        crate::app_entry::n01_lead::take_for_project(
            state.state.as_ref(),
            handles.as_ref(),
            &leadership,
            context,
            &project.id,
            &actor,
            clock.now(),
        )?;
        crate::app_entry::n01_project::open_test_checkpoint("settings");
        state
            .state
            .store()
            .update("projects", &project.id, None, &mut |row| {
                row.fields.remove("openCopyPending");
                row.fields.insert("worktree".into(), text(&copy.path));
                row.fields
                    .insert("evidenceDir".into(), text(&evidence.to_string_lossy()));
                row.fields.insert(
                    "policyRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        row.version.saturating_add(1),
                    )),
                );
                Ok(None)
            })?;
        crate::app_entry::n01_project::open_test_checkpoint("published");
        Ok((
            project,
            Some((copy, evidence, owner)),
            None,
            (checks_source, checks_hint, state.state.clone()),
            Vec::new(),
            Vec::new(),
            resolved_main,
            None,
        ))
    })?;
    let (project, opened, reused_paths, checks, trial_rows, applied, resolved_main, renewed) =
        opened_project;
    let (checks_source, checks_hint, state) = checks;
    #[cfg(target_os = "linux")]
    if let Err(error) = crate::n01_commands::project_checks_command::discovery::poll(
        state.as_ref(),
        &context.data_dir,
        &project.id,
        Some(&resolved_main.oid),
    ) {
        wefton_foundation::eprintln_clean!("Check discovery for {}: {}", project.id, error.message);
    }
    drop(state);
    #[cfg(target_os = "linux")]
    crate::code_index_triggers::on_project_opened(
        &context.data_dir,
        &project.id,
        project.repo.as_deref(),
    );
    let mut fields = vec![
        ("id", text(&project.id)),
        ("name", text(&project.name)),
        (
            "repo",
            project.repo.as_deref().map_or(JsonValue::Null, text),
        ),
        ("mainRef", text(&resolved_main.reference)),
        ("mainBranch", text(&resolved_main.branch)),
        ("reused", JsonValue::Bool(opened.is_none())),
    ];
    if let Some((copy, evidence, owner)) = &opened {
        fields.push(("path", shown_path(&copy.path)));
        fields.push(("ownerAgent", text(owner)));
        fields.push((
            "branch",
            copy.branch.as_deref().map_or(JsonValue::Null, text),
        ));
        fields.push(("head", text(&copy.authority.expected_head)));
        fields.push(("evidenceDir", shown_path(&evidence.to_string_lossy())));
    }
    if resumed_copy {
        fields.push((
            "warnings",
            JsonValue::Array(vec![text(wefton_cli::ui_text::pick(
                "The interrupted open resumed using the default worktree and evidence folders. If you chose other folders earlier, check them for partial copies.",
                "中斷的開啟作業已使用預設工作樹和證據資料夾繼續。若先前指定了其他資料夾，請檢查其中是否有未完成的副本。",
            ))]),
        ));
    }
    if let Some(paths) = &reused_paths {
        if let Some(path) = &paths.worktree {
            fields.push(("path", shown_path(path)));
        }
        if let Some(path) = &paths.evidence_dir {
            fields.push(("evidenceDir", shown_path(path)));
        }
        if !paths.warnings.is_empty() {
            fields.push((
                "warnings",
                JsonValue::Array(paths.warnings.iter().map(|warning| text(warning)).collect()),
            ));
        }
    }
    fields.push((
        "defaulted",
        JsonValue::Array(if reused_paths.is_some() {
            Vec::new()
        } else {
            defaulted.iter().map(|field| text(field)).collect()
        }),
    ));
    fields.push(("checksSource", text(checks_source)));
    let required = match &project.policy {
        JsonValue::Object(policy) => policy
            .get("requiredChecks")
            .or_else(|| policy.get("required_checks"))
            .cloned(),
        _ => None,
    };
    fields.push((
        "requiredChecks",
        required.unwrap_or(JsonValue::Array(Vec::new())),
    ));
    let empty = wefton_feature_ports::required_checks::configured(&project.policy).is_empty();
    let mut checks_hint = checks_hint.or_else(|| {
        empty.then(|| crate::app_entry::check_detect::ChecksHint {
            reason: "checks_none_configured",
            message: if checks_source == "none" {
                crate::app_entry::check_detect::no_checks_configured()
            } else {
                wefton_cli::ui_text::pick("No required project check.", "未設定專案必要檢查。")
                    .into()
            },
        })
    });
    // A first open with detected checks names them once, in plain words
    // with the command that replaces them. A reopen carries the trial
    // rows instead and never repeats this line.
    if opened.is_some()
        && checks_source == "detected"
        && let Some(mut found) = found_hint(&project.policy)
    {
        if let Some(warning) = checks_hint {
            found.reason = warning.reason;
            found.message = format!("{} {}", warning.message.trim(), found.message);
        }
        checks_hint = Some(found);
    }
    if let Some(mut hint) = checks_hint {
        if hint.reason != "checks_source_unrecorded"
            && (empty || matches!(checks_source, "none" | "detected"))
        {
            let set = set_checks_command(context, &project.id, &actor, "checks.json");
            if checks_source == "detected" {
                hint.message.push_str(wefton_cli::ui_text::pick(
                    "; to change it: ",
                    "。若要變更，請執行 ",
                ));
            } else {
                hint.message.push_str(wefton_cli::ui_text::pick(
                    " Describe your checks in checks.json (see docs/checks.md), then run ",
                    " 請在 checks.json 中定義檢查（見 docs/checks.zh-TW.md），然後執行 ",
                ));
            }
            hint.message.push_str(&set);
        }
        fields.push(("checksHint", text(&hint.message)));
        fields.push(("checksHintReason", text(hint.reason)));
    }
    #[cfg(target_os = "linux")]
    let trial_rows = if opened.is_some() && checks_source == "detected" {
        crate::n01_commands::project_checks_command::pending_rows(&project.policy)
    } else {
        trial_rows
    };
    fields.push(("checksTrial", JsonValue::Array(trial_rows)));
    if !applied.is_empty() {
        fields.push((
            "applied",
            JsonValue::Array(applied.iter().map(|flag| text(flag)).collect()),
        ));
    }
    if let Some(renewal) = &renewed {
        fields.push(("gitFolderNotice", text(&git_folder_renewed_line(renewal))));
    }
    #[cfg(target_os = "linux")]
    if opened.is_some() {
        open_tool_chains(
            project.repo.as_deref(),
            &project.policy,
            &context.data_dir,
            &project.id,
            &actor,
        )?;
    }
    for (name, value) in home_tools_fields(
        project.repo.as_deref(),
        &project.policy,
        &context.data_dir,
        &project.id,
    ) {
        fields.push((name, value));
    }
    #[cfg(target_os = "linux")]
    if project_network(&project.policy) == Some("none") {
        fields.push((
            "networkNotice",
            text(wefton_contracts::platform_policy_records::NetworkMode::NONE_MEANS_OFFLINE),
        ));
    }
    #[cfg(target_os = "linux")]
    if let Some(notice) = drive_notice_for(
        project.repo.as_deref(),
        &wefton_isolation_backends::wsl::host_windows_drives(),
    ) {
        fields.push(("driveNotice", text(notice)));
    }
    if let Some(notice) = network_notice {
        fields.push(("networkNotice", text(&notice)));
    }
    if terminal {
        writeln!(out, "{}", open_human(&fields)).map_err(io_failure)?;
        let answer = crate::app_entry::readiness::assess(context, None).with_project(&project.id);
        writeln!(out, "{}", answer.after_step(&wefton_cli::ui_text::lang())).map_err(io_failure)?;
    } else {
        line(out, fields)?;
    }
    Ok(ExitCode::Success)
}

/// A short readable answer at a terminal: what opened where, warnings,
/// and the checks hint when there is one. Paths and evidence stay JSON.
fn open_human(fields: &[(&str, JsonValue)]) -> String {
    let get = |key: &str| {
        fields
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value)
    };
    let string = |key: &str| match get(key) {
        Some(JsonValue::String(text)) => text.as_str(),
        _ => "?",
    };
    let name = string("name");
    let repo = string("repo");
    let reused = matches!(get("reused"), Some(JsonValue::Bool(true)));
    let mut lines = vec![if reused {
        wefton_cli::ui_text::pick(
            &format!("Project {name} in {repo} is already open."),
            &format!("{repo} 的專案 {name} 已開啟。"),
        )
        .to_owned()
    } else {
        wefton_cli::ui_text::pick(
            &format!("Opened project {name} in {repo}."),
            &format!("已在 {repo} 開啟專案 {name}。"),
        )
        .to_owned()
    }];
    if let Some(JsonValue::Array(warnings)) = get("warnings") {
        for warning in warnings.iter() {
            if let JsonValue::String(text) = warning {
                lines.push(format!(
                    "{} {text}",
                    wefton_cli::ui_text::pick("Warning:", "警告：")
                ));
            }
        }
    }
    if let Some(JsonValue::String(hint)) = get("checksHint") {
        lines.push(hint.clone());
    }
    lines.join("\n")
}

/// A reopen that proved a replaced folder but failed before its single commit (the
/// main branch is gone, the lead cannot be taken): the refusal says the folder was
/// not trusted and the record is unchanged, so the person never mistakes the failure
/// for a renewal. Other failures pass through untouched.
fn note_reopen_failure(mut error: WeftonError, renewal_pending: bool) -> WeftonError {
    if renewal_pending {
        error.message = format!(
            "{} (the replaced git folder was not trusted; the project's record is unchanged / 被替換的 git 目錄未受信任；專案的紀錄未變更)",
            error.message
        );
    }
    error
}

/// One line: the repository's folder was replaced and is trusted from now on. Names
/// what changed (device and inode), since the path itself usually stays the same.
fn git_folder_renewed_line(renewal: &crate::app_entry::n01_project::GitFolderRenewal) -> String {
    format!(
        "the repository's git folder at {} was replaced (device/inode {}/{} became {}/{}) and is trusted from now on",
        renewal.new.path().display(),
        renewal.old.dev(),
        renewal.old.ino(),
        renewal.new.dev(),
        renewal.new.ino()
    )
}

/// A new project gets the tool chains it uses that stand in the usual places
/// outside the home (`/opt`, `/snap`, `/nix`), read-only: known places, found by
/// the project's own commands. What its files name is only proposed.
#[cfg(target_os = "linux")]
fn open_tool_chains(
    repo: Option<&str>,
    policy: &JsonValue,
    data_dir: &std::path::Path,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    use wefton_isolation_backends::home_view::{judge_opening, missing_commands, tool_root_of};
    let (Some(repo), Some(home)) = (repo.map(std::path::Path::new), std::env::home_dir()) else {
        return Ok(());
    };
    let words = crate::app_entry::toolchain_notice::check_words_of_policy(policy);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let homes = crate::home_openings::homes()?;
    let mut folders: Vec<std::path::PathBuf> = missing_commands(repo, &home, &words, &[], data_dir)
        .into_iter()
        .filter_map(|tool| {
            tool.found
                .filter(|found| tool_root_of(&tool.command).as_ref() == Some(found))
        })
        .filter(|folder| judge_opening(folder, &homes, data_dir).is_ok())
        .collect();
    folders.sort();
    folders.dedup();
    if !folders.is_empty() {
        crate::home_openings::open_paths(data_dir, actor, project_id, None, folders)?;
    }
    Ok(())
}

pub(crate) fn set_main_branch(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(2..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_SET_MAIN_BRANCH,
    )?;
    if flags.words.len() != 1 {
        return Err(usage(
            "project set-main-branch requires exactly one branch name / project set-main-branch 需要剛好一個分支名稱",
        ));
    }
    let project_id = flags.project_required(context)?;
    let actor = flags.actor(context)?;
    let branch_arg = &flags.words[0];
    let normalized = crate::project_main::normalize_new_main_ref(branch_arg)?;
    let (resolved, previous_ref) = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let agents = agents_of(handles)?;
        let mut env = execution.child_environment.clone();
        env.retain(|key, _| !key.starts_with("GIT_"));
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            agents.clone(),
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
                    env.clone(),
                    PLATFORM.to_owned(),
                    execution.git_run.clone(),
                ),
            ),
        );
        let project = wefton_projects::project_store::get_project(&store, &project_id)?;
        let repo = project.repo.as_deref().ok_or_else(|| {
            reopen_refusal(
                "project_repo_missing",
                format!("project '{project_id}' has no repository configured"),
                format!("專案 '{project_id}' 未設定儲存庫"),
            )
        })?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, Some(&project_id));
        if !wefton_projects::project_gate::leader_or_human(&store, &actor, Some(&project_id), None)
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "project set-main-branch",
                Some(&project_id),
                None,
            ));
        }
        use wefton_state_ports::store::project_lock::ProjectLock;

        let mut resolved = None;
        let previous = wefton_projects::project_store::set_project_main_ref_checked(
            &store,
            &project_id,
            &normalized,
            &actor,
            || {
                let wait = std::time::Duration::from_secs(60);
                let project_lock = ProjectLock::acquire_within(
                    state.state.project_store(&project_id)?,
                    &project_id,
                    wait,
                )?;
                let repo = std::path::Path::new(repo);
                let candidate =
                    crate::project_main::verify_branch_in_repo(repo, &normalized, &env)?;
                let seats = crate::project_main::refuse_main_branch_change(
                    state.state.as_ref(),
                    agents.as_ref(),
                    &project_id,
                    repo,
                    &candidate,
                    &actor,
                )?;
                resolved = Some(candidate);
                Ok((project_lock, seats))
            },
        )?;
        let resolved = resolved.expect("successful branch change verified the branch");
        #[cfg(target_os = "linux")]
        crate::code_index_triggers::on_branch_promoted(
            &context.data_dir,
            &project_id,
            state.state.as_ref(),
        );
        Ok((resolved, previous))
    })?;
    let mut fields = vec![
        ("id", text(&project_id)),
        ("mainRef", text(&resolved.reference)),
        ("mainBranch", text(&resolved.branch)),
        ("head", text(&resolved.oid)),
    ];
    if previous_ref.as_deref() != Some(&resolved.reference) {
        fields.push(("policyConfirmed", JsonValue::Bool(false)));
        let set = set_checks_command(context, &project_id, &actor, "checks.json");
        fields.push(("notice", text(&format!("Review your checks.json before confirming the policy with `{set}` / 請先檢閱 checks.json 再執行 `{set}` 確認專案政策"))));
    }
    if let Some(prev) = previous_ref {
        fields.push(("previousMainRef", text(&prev)));
    }
    line(out, fields)?;
    Ok(ExitCode::Success)
}

/// What a moved project keeps, with the commands to look at it.
/// Seats' work copies and `refs/wefton/*` stay where they are; only
/// the repository link changes, so tasks and reviews follow the move.
const MOVE_STAYS_EN: &str = "Seats' work copies and `refs/wefton/*` (including `refs/wefton/kept/*`) stay where they are; this project keeps its tasks and reviews at the new path. Look inside each work copy with `git -C <copy> status` and `git -C <copy> branch -vva`; list staying refs with `git -C <repo> for-each-ref 'refs/wefton/*'`.";
const MOVE_STAYS_ZH: &str = "席位的工作副本與 `refs/wefton/*`（包括 `refs/wefton/kept/*`）留在原處；此專案的任務與審查跟著到新路徑。請在每個工作副本中執行 `git -C <copy> status` 和 `git -C <copy> branch -vva` 查看；以 `git -C <repo> for-each-ref 'refs/wefton/*'` 列出留下的參照。";

/// The audit event of a project move: who linked which repository
/// again, with the old and new path and git folder identity. The
/// folders travel as one pair: the identity before and after.
fn move_event(
    project_id: &str,
    name: &str,
    actor: &str,
    old_repo: &str,
    new_repo: &str,
    folders: (
        Option<wefton_foundation::git_repo::VerifiedGitFolder>,
        &wefton_foundation::git_repo::VerifiedGitFolder,
    ),
    outbox_key: &str,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let mut fields = std::collections::BTreeMap::from([
        ("name".into(), JsonValue::String(name.to_owned())),
        ("actor".into(), JsonValue::String(actor.into())),
        ("repoBefore".into(), JsonValue::String(old_repo.into())),
        ("repoAfter".into(), JsonValue::String(new_repo.into())),
        ("outboxKey".into(), JsonValue::String(outbox_key.into())),
    ]);
    let (before, after) = folders;
    if let Some(before) = before {
        fields.insert("gitFolderBefore".into(), before.json());
    }
    fields.insert("gitFolderAfter".into(), after.json());
    let data = JsonValue::Object(fields);
    let scope = JsonValue::String(format!("project:{project_id}"));
    wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "project.move",
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
}

/// Link a moved repository to its project again, with one command.
/// The new path must be the same repository: its git folder carries
/// the same device and inode the open stored (a move keeps both; a
/// copy does not), so tasks and reviews follow the move instead of
/// stranding under the old path. Nothing else changes: seats' work
/// copies and `refs/wefton/*` stay where they are.
pub(crate) fn move_repo(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(2..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_MOVE,
    )?;
    if !flags.words.is_empty() {
        return Err(usage("project move takes no arguments"));
    }
    // A link change never guesses its project from the folder: the
    // person names it, so a move from the wrong directory cannot
    // relink the wrong project.
    let project_id = flags
        .value("project")
        .ok_or_else(|| usage("project move needs --project <id>"))?
        .to_owned();
    let actor = flags.actor(context)?;
    let new_repo = flags
        .value("repo")
        .ok_or_else(|| usage("project move needs --repo <new-path>"))?;
    let new_repo = crate::context_defaults::translate_cli_path(new_repo)?;
    #[cfg(target_os = "linux")]
    require_setup(context)?;
    let moved = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let agents = agents_of(handles)?;
        let mut env = execution.child_environment.clone();
        env.retain(|key, _| !key.starts_with("GIT_"));
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            agents,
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
                    env.clone(),
                    PLATFORM.to_owned(),
                    execution.git_run.clone(),
                ),
            ),
        );
        let project = wefton_projects::project_store::get_project(&store, &project_id)?;
        let old_repo = project.repo.as_deref().ok_or_else(|| {
            reopen_refusal(
                "project_repo_missing",
                format!("project '{project_id}' has no repository configured"),
                format!("專案 '{project_id}' 未設定儲存庫"),
            )
        })?;
        // A human claim faces the one person question first, so a
        // made-up `human:<name>` over MCP, a channel, a binding or a
        // sandbox never relinks a project; over those only the leader
        // arm below may pass.
        if wefton_policy_rules::rbac::is_human_principal(&actor)
            && wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli")
                .is_err()
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "project move",
                Some(&project_id),
                None,
            ));
        }
        if !wefton_projects::project_gate::leader_or_human(&store, &actor, Some(&project_id), None)
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "project move",
                Some(&project_id),
                None,
            ));
        }
        let new_repo = std::path::PathBuf::from(&new_repo)
            .canonicalize()
            .map_err(|_| {
                reopen_refusal(
                    "project_move_repo_missing",
                    format!("cannot link project '{project_id}' to '{new_repo}': no such folder"),
                    format!("無法將專案 '{project_id}' 連結到 '{new_repo}'：沒有這個資料夾"),
                )
            })?;
        // The old path may be a temporary symlink to the new checkout.
        // Only a stored path already naming the destination can stay as is.
        if std::path::Path::new(old_repo) == new_repo {
            return Ok((old_repo.to_owned(), old_repo.to_owned(), None));
        }
        let new_text = new_repo.to_str().ok_or_else(|| {
            reopen_refusal(
                "project_move_repo_invalid",
                format!("cannot link project '{project_id}': the new path is not UTF-8"),
                format!("無法連結專案 '{project_id}'：新路徑不是 UTF-8"),
            )
        })?;
        use wefton_state_ports::store::project_lock::ProjectLock;
        let wait = std::time::Duration::from_secs(60);
        let _project_lock = ProjectLock::acquire_within(
            state.state.project_store(&project_id)?,
            &project_id,
            wait,
        )?;
        let row = state
            .state
            .store()
            .get("projects", &project_id)?
            .ok_or_else(|| {
                reopen_refusal(
                    "project_not_found",
                    format!("project '{project_id}' disappeared during the move"),
                    format!("專案 '{project_id}' 在搬移期間消失"),
                )
            })?;
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
        // Two linked worktrees can share a Git folder. The destination checkout
        // must still belong to only one project, just as on first open.
        if let Some(other) = crate::app_entry::n01_project_defaults::existing_for_repo(
            state.state.as_ref(),
            &store,
            new_text,
        )? && other.id != project_id
        {
            return Err(reopen_refusal(
                "project_move_repo_in_use",
                format!(
                    "Cannot move project '{project_id}' to '{new_text}'. Project '{}' already uses that checkout.",
                    other.id
                ),
                format!(
                    "無法將專案 '{project_id}' 搬移至 '{new_text}'，專案 '{}' 已在使用該工作樹。",
                    other.id
                ),
            ));
        }
        // The new path joins the approved roots like a first open, by
        // the top authority only; a later refusal takes it back.
        let (roots, added) = crate::app_entry::n01_project::widen_approved_root_for_move(
            state.filesystem.as_ref(),
            &context.data_dir,
            &actor,
            &new_repo,
        )?;
        let widened = |path: &std::path::Path| roots.iter().any(|root| path.starts_with(root));
        let verified = match crate::app_entry::n01_project::verify_open_git_folder(
            &new_repo,
            &context.data_dir,
            &widened,
        ) {
            Ok(verified) => verified,
            Err(error) => {
                crate::app_entry::n01_project::forget_moved_root(
                    state.filesystem.as_ref(),
                    &context.data_dir,
                    added.as_deref(),
                );
                return Err(error);
            }
        };
        if verified.path() == new_repo {
            crate::app_entry::n01_project::forget_moved_root(
                state.filesystem.as_ref(),
                &context.data_dir,
                added.as_deref(),
            );
            return Err(crate::project_main::worktree_required(&new_repo));
        }
        // The move proof: the same git folder object, by device and
        // inode. A move keeps both; a copy is a different repository
        // and stays an open-as-new. An older row names no folder: the
        // old path still standing proves it instead.
        let expected = stored
            .as_ref()
            .map(|folder| (folder.dev(), folder.ino()))
            .or_else(|| {
                wefton_foundation::git_repo::VerifiedGitFolder::legacy_dir(std::path::Path::new(
                    old_repo,
                ))
                .map(|folder| (folder.dev(), folder.ino()))
            });
        let same =
            expected.is_some_and(|(dev, ino)| (verified.dev(), verified.ino()) == (dev, ino));
        if !same {
            crate::app_entry::n01_project::forget_moved_root(
                state.filesystem.as_ref(),
                &context.data_dir,
                added.as_deref(),
            );
            let open_new =
                wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                    .flag("repo", new_text)
                    .flag("actor", &actor)
                    .to_string();
            return Err(reopen_refusal(
                "project_move_identity_mismatch",
                if expected.is_none() {
                    format!(
                        "cannot link project '{project_id}' to '{new_text}': the stored repository is gone and its identity was never recorded, so the move cannot be proved; move (not copy) the repository to keep its tasks and reviews, or open the copy as a new project with `{open_new}`"
                    )
                } else {
                    format!(
                        "cannot link project '{project_id}' to '{new_text}': it is not the same repository (a copy is a different repository); move (not copy) the repository to keep its tasks and reviews, or open the copy as a new project with `{open_new}`"
                    )
                },
                if expected.is_none() {
                    format!(
                        "無法將專案 '{project_id}' 連結到 '{new_text}'：原本的儲存庫已消失且未記錄識別，無法證明搬移；請搬移（而非複製）儲存庫以保留任務與審查，或以 `{open_new}` 將副本作為新專案開啟"
                    )
                } else {
                    format!(
                        "無法將專案 '{project_id}' 連結到 '{new_text}'：它不是同一個儲存庫（副本是不同的儲存庫）；請搬移（而非複製）儲存庫以保留任務與審查，或以 `{open_new}` 將副本作為新專案開啟"
                    )
                },
            ));
        }
        // The move's only commit: the new repository path with its
        // proved git folder. Everything that can refuse ran above, so
        // a refusal below this point never follows a half-stored
        // record.
        use wefton_state_ports::store::{AuditObligation, AuditedChange};
        let mut row = row;
        row.fields
            .insert("repo".into(), JsonValue::String(new_text.to_owned()));
        row.fields.insert(
            wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.into(),
            verified.json(),
        );
        // Carry the confirmed launch policy through the audited row replacement.
        if matches!(row.fields.get("policyRevision"), Some(JsonValue::Number(JsonNumber::Unsigned(revision))) if *revision > 0 && *revision == row.version)
            && let Some(next) = row.version.checked_add(1)
        {
            row.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(next)),
            );
        }
        let label = format!("project.move:{}:{}", project_id, row.version);
        let hex: String = label.bytes().map(|byte| format!("{byte:02x}")).collect();
        let key = format!("audit.obligation/{hex}");
        let event = move_event(
            &project_id,
            &project.name,
            &actor,
            old_repo,
            new_text,
            (stored, &verified),
            &key,
        )?;
        state.state.store().commit_audited_at_head(
            &[AuditedChange::Replace {
                collection: "projects".into(),
                record: row,
            }],
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        )?;
        Ok((old_repo.to_owned(), new_text.to_owned(), Some(project.name)))
    })?;
    let (old_repo, new_repo, name) = moved;
    let mut fields = vec![
        ("id", text(&project_id)),
        ("repo", text(&new_repo)),
        ("oldRepo", text(&old_repo)),
    ];
    if name.is_none() {
        fields.push(("notice", text("already linked / 已連結")));
    } else {
        fields.push((
            "notice",
            text(&format!("{MOVE_STAYS_EN} / {MOVE_STAYS_ZH}")),
        ));
    }
    line(out, fields)?;
    Ok(ExitCode::Success)
}

/// Home tools for the opened repo: the installed rows, brought in or why not,
/// and which commands the agents will not find and where to open them. The
/// leader reads this once at open time; the first turn repeats it as a notice
/// when anything is missing. Both fields are always present (empty when the
/// repo is unknown or the system has no home tools), so every system prints
/// the same shape.
fn home_tools_fields(
    repo: Option<&str>,
    policy: &JsonValue,
    data_dir: &std::path::Path,
    project_id: &str,
) -> Vec<(&'static str, JsonValue)> {
    let empty = || {
        vec![
            ("homeTools", JsonValue::Array(Vec::new())),
            ("toolsMissing", JsonValue::Array(Vec::new())),
            ("opened", JsonValue::Array(Vec::new())),
            ("proposed", JsonValue::Array(Vec::new())),
        ]
    };
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (repo, policy, data_dir, project_id);
        empty()
    }
    #[cfg(target_os = "linux")]
    {
        use wefton_isolation_backends::home_view::{PlanMode, missing_commands, plan};
        let Some(repo) = repo else {
            return empty();
        };
        let project = std::path::Path::new(repo);
        if !project.is_dir() {
            return empty();
        }
        let home = std::env::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        let check_words = crate::app_entry::toolchain_notice::check_words_of_policy(policy);
        let check_words: Vec<&str> = check_words.iter().map(String::as_str).collect();
        let opened = wefton_isolation_backends::home_openings::for_launch(
            data_dir,
            Some(project_id),
            &|_| false,
        )
        .unwrap_or_default();
        let projects = [project.to_path_buf()];
        let turn = plan(&home, &projects, &[], &opened, PlanMode::Turn, data_dir);
        let brought: Vec<JsonValue> = turn
            .rows
            .iter()
            .map(|row| {
                JsonValue::Object(
                    [
                        ("id".to_owned(), text(row.id)),
                        ("reason".to_owned(), text(row.reason)),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect();
        let missing: Vec<JsonValue> =
            missing_commands(project, &home, &check_words, &opened, data_dir)
                .iter()
                .map(|tool| {
                    let mut fields = vec![("command", text(&tool.command))];
                    if let Some(row) = tool.row {
                        fields.push(("row", text(row)));
                    }
                    if let Some(folder) = &tool.found {
                        fields.push((
                            "open",
                            text(
                                &wefton_foundation::next_command::PrintedCommand::wefton(&[
                                    "home", "open",
                                ])
                                .arg(folder.to_string_lossy())
                                .flag("project", project_id)
                                .to_string(),
                            ),
                        ));
                    }
                    if let Some(reason) = tool.left_out {
                        fields.push(("leftOut", text(reason)));
                    }
                    if let Some(reason) = tool.row_reason {
                        fields.push(("rowReason", text(reason)));
                    }
                    JsonValue::Object(
                        fields
                            .into_iter()
                            .map(|(key, value)| (key.to_owned(), value))
                            .collect(),
                    )
                })
                .collect();
        let proposals = crate::home_openings::homes()
            .map(|homes| crate::home_proposals::proposals(project, &homes, data_dir))
            .unwrap_or_default();
        let closed: Vec<_> = proposals
            .iter()
            .filter(|one| !opened.iter().any(|open| one.path.starts_with(open)))
            .collect();
        let named = closed.iter().filter(|one| one.closed.is_none()).count();
        let waiting: Vec<JsonValue> = closed
            .iter()
            .map(|one| {
                let mut fields = vec![
                    ("path".to_owned(), shown_path(&one.path.to_string_lossy())),
                    ("namedBy".to_owned(), shown_path(&one.named_by)),
                ];
                if let Some(reason) = one.closed {
                    let (en, zh) = crate::home_openings::refusal_texts(reason);
                    fields.push(("closed".to_owned(), text(&format!("{en} / {zh}"))));
                }
                JsonValue::Object(fields.into_iter().collect())
            })
            .collect();
        let mut fields = vec![
            ("homeTools", JsonValue::Array(brought)),
            ("toolsMissing", JsonValue::Array(missing)),
            (
                "opened",
                JsonValue::Array(
                    opened
                        .iter()
                        .map(|path| shown_path(&path.to_string_lossy()))
                        .collect(),
                ),
            ),
            ("proposed", JsonValue::Array(waiting)),
        ];
        if named > 0 {
            let open = wefton_foundation::next_command::PrintedCommand::wefton(&["home", "open"])
                .arg("--proposed")
                .flag("project", project_id);
            fields.push(("openNotice", text(&format!("The project's files name {named} folder(s) or file(s) outside it that are not open. Open them all with `{open}` (or some with `--only <path,path>`): they become readable, read-only, for this project's agents, which have a network, until you close them. / 專案的檔案指名了 {named} 個專案外且尚未開放的資料夾或檔案。以 `{open}` 全部開放（或以 `--only <路徑,路徑>` 開放部分）：在你關閉之前，這個專案的代理都能唯讀讀取它們，而代理可以連網。"))));
        }
        fields
    }
}

/// A project on a Windows drive works, but every file access crosses
/// into Windows; a project on the Linux side is much faster.
#[cfg(target_os = "linux")]
const DRIVE_PROJECT_HINT: &str = "This project lives on a Windows drive, so file access is slower; for the fastest runs keep projects on the Linux side, for example under your home directory. / 此專案位於 Windows 磁碟機，檔案存取會較慢；若要最快速度，請把專案放在 Linux 端，例如家目錄下。";

/// The drive hint for a project repo, if the repo targets a Windows
/// drive. Pure over the drives so tests drive it on any machine.
#[cfg(target_os = "linux")]
fn drive_notice_for(repo: Option<&str>, drives: &[std::path::PathBuf]) -> Option<&'static str> {
    let repo = repo?;
    wefton_isolation_backends::wsl::path_targets_windows_drive(std::path::Path::new(repo), drives)
        .then_some(DRIVE_PROJECT_HINT)
}

fn project_network(policy: &JsonValue) -> Option<&str> {
    let JsonValue::Object(policy) = policy else {
        return None;
    };
    let JsonValue::Object(sandbox) = policy.get("sandbox")? else {
        return None;
    };
    let JsonValue::String(mode) = sandbox.get("network")? else {
        return None;
    };
    Some(mode)
}

fn network_open_line(data_dir: &std::path::Path) -> String {
    let file = data_dir.join("sandbox.json");
    let file = file.display();
    let (en, zh) = if cfg!(windows) {
        (
            "Windows cannot block this access. For an offline project on Linux, set",
            "Windows 無法封鎖此存取。若要在 Linux 開啟離線專案，請設定",
        )
    } else {
        ("To block access, set", "若要封鎖存取，請設定")
    };
    wefton_cli::ui_text::pick(
        &format!(r#"This project's agents may reach the internet, services on this computer and devices on the local network. Keeping access open is recommended. {en} "network": "none" in {file} before opening the project. Later edits only affect new projects."#),
        &format!(r#"本專案的代理可以連上網際網路、本機服務和區域網路中的裝置。建議保持開放。{zh} {file} 中的 "network": "none"，再開啟專案。事後修改只影響新專案。"#),
    ).to_owned()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn drive_notice_only_for_a_repo_on_a_drive() {
    let drives = [std::path::PathBuf::from("/mnt/d")];
    let notice = drive_notice_for(Some("/mnt/d/proj"), &drives).unwrap();
    assert!(notice.contains("Linux side"), "{notice}");
    assert!(notice.chars().any(|c| (c as u32) > 0x7F), "{notice}");
    assert!(drive_notice_for(Some("/MNT/D/PROJ"), &drives).is_some());
    assert!(drive_notice_for(Some("/home/proj"), &drives).is_none());
    assert!(drive_notice_for(None, &drives).is_none());
    assert!(drive_notice_for(Some("/mnt/d/proj"), &[]).is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn network_notice_only_for_a_none_project() {
    let policy = |network: &str| {
        JsonValue::Object(
            [(
                "sandbox".into(),
                JsonValue::Object([("network".into(), JsonValue::String(network.into()))].into()),
            )]
            .into(),
        )
    };
    for mode in ["none", "full", "allowlist"] {
        assert_eq!(project_network(&policy(mode)), Some(mode));
    }
    assert_eq!(project_network(&JsonValue::Null), None);
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn open_human_names_what_opened_where_then_warnings_and_hint() {
    let fields = vec![
        ("name", text("demo")),
        ("repo", text("/srv/demo")),
        ("reused", JsonValue::Bool(false)),
        ("warnings", JsonValue::Array(vec![text("worktree moved")])),
        (
            "checksHint",
            text("Describe checks, then run `wefton project checks set`"),
        ),
        ("path", text("/ignored/worktree/path")),
        ("evidenceDir", text("/ignored/evidence")),
    ];
    let said = open_human(&fields);
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(lines.len(), 3, "{said}");
    assert!(
        lines[0].contains("Opened project demo in /srv/demo."),
        "{said}"
    );
    assert!(lines[1].contains("worktree moved"), "{said}");
    assert!(lines[2].contains("wefton project checks set"), "{said}");
    assert!(!said.contains("/ignored/"), "{said}");
    let reused = vec![
        ("name", text("demo")),
        ("repo", text("/srv/demo")),
        ("reused", JsonValue::Bool(true)),
    ];
    assert!(
        open_human(&reused).contains("already open"),
        "{}",
        open_human(&reused)
    );
}
