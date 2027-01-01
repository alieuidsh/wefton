#[path = "n01_review_bisect.rs"]
mod bisect;
#[path = "n01_review_checkout.rs"]
mod checkout;
#[path = "n01_integrate.rs"]
pub(crate) mod integrate;
#[path = "n01_review_import.rs"]
mod private_import;
#[path = "n01_review_single.rs"]
mod single;

#[cfg(unix)]
use std::ffi::OsStr;
use std::io::Write;

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use wefton_cli::cli_output::ExitCode;
use wefton_contracts::child_env::{ChildEnvironment, allowlisted_env};
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{Principal, agent_id_of, is_human_principal, parse_principal};
use wefton_state_ports::filesystem::{EntryKind, PinnedEntry};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::{Flags, agents_of, inputs_of, with_services};

pub(super) fn invalid_options() -> WeftonError {
    refusal(
        ErrorCode::InvalidInput,
        "review_ref_usage",
        "Invalid review ref options / 審查參照選項無效",
    )
}

fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn repo_unavailable() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "review_repo_unavailable",
        "Cannot confirm the project repository / 無法確認專案儲存庫",
    )
}

/// The batch hold reason when a neutralized git driver stops a promotion
/// step: the project's git settings would run their own program, so the
/// person does the step themselves and promotion retries afterwards.
const PROMOTE_DRIVER_HOLD_REASON: &str = "promote_git_driver_refused";

/// Whether `error` is a neutralized-driver refusal (machine reason carried
/// from the runner, message already the bilingual sentence + next step).
fn is_driver_refusal_error(error: &WeftonError) -> bool {
    error.details.get("reason").is_some_and(
        |reason| matches!(reason, JsonValue::String(text) if text == "git_driver_refused"),
    )
}

fn renewal_hint(
    state: &dyn StatePorts,
    project: &str,
    actor: &str,
    action: &str,
) -> Option<WeftonError> {
    let lease = state
        .project_store(project)
        .ok()?
        .get("leases", project)
        .ok()??;
    wefton_policy_rules::lead::expired_holder(
        &lease.fields,
        &wefton_agents::lease_store::lease_time_text(std::time::SystemTime::now()),
        actor,
        project,
        action,
    )
}

/// The promote refusal; the take-the-lead command carries the real agent,
/// project and actor: an agent takes its own seat, anyone else is told who
/// holds it.
fn actor_forbidden_for(
    agents: &dyn AgentService,
    project: &str,
    actor: Option<&str>,
) -> WeftonError {
    let holder = agents.current_leader(project).ok().flatten();
    if let Some(id) = holder {
        return refusal(
            ErrorCode::Forbidden,
            "promote_actor_forbidden",
            &format!(
                "Only an owner or the current project leader may promote main / 只有使用者或目前的專案領導者可以推進主分支。 {}",
                wefton_policy_rules::lead::ask_leader_hint(Some(&id), Some(project))
            ),
        );
    }
    let seat = "no leader holds the seat";
    refusal(
        ErrorCode::Forbidden,
        "promote_actor_forbidden",
        &actor_forbidden_text(seat, actor, project),
    )
}

/// The same refusal before any database is open (early argument parse):
/// the seat holder is unknown, the actor may still be named.
fn actor_forbidden() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "promote_actor_forbidden",
        &actor_forbidden_text("no leader holds the seat", None, "<id>"),
    )
}

fn actor_forbidden_text(seat: &str, actor: Option<&str>, project: &str) -> String {
    let take_lead = match actor {
        Some(candidate) => match agent_id_of(candidate) {
            Some(id) => {
                wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                    .flag("agent", &id)
                    .flag_or_placeholder("project", project, "<id>")
                    .flag("actor", candidate)
                    .to_string()
            }
            // A person seats itself, then re-runs; any other claimed
            // identity is pointed at the person's command.
            None => {
                let seat_actor = if is_human_principal(candidate) {
                    candidate.to_owned()
                } else {
                    "human:<name>".to_owned()
                };
                format!(
                    "{}, then re-run the promote",
                    wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
                        .flag_raw("name", "<you>")
                        .flag("role", "leader")
                        .arg("--seat")
                        .flag_or_placeholder("project", project, "<id>")
                        .flag_or_placeholder("actor", &seat_actor, "human:<name>")
                )
            }
        },
        None => format!(
            "{}, then re-run the promote ({seat})",
            wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
                .flag_raw("name", "<you>")
                .flag("role", "leader")
                .arg("--seat")
                .flag_or_placeholder("project", project, "<id>")
                .flag_raw("actor", "human:<name>")
        ),
    };
    format!(
        "Only an owner or the current project leader may promote main (take the lead: {take_lead}) / 只有使用者或目前的專案領導者可以推進主分支（取得領導權：{take_lead}）"
    )
}

fn reviewed_mismatch() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "promote_review_mismatch",
        "Review does not match the integration commit / 審查與整合提交不符",
    )
}

/// The same mismatch, but the answer names what failed and the exact retry
/// with the real task, branch and main in it.
fn reviewed_mismatch_for(
    task: &str,
    project: &str,
    actor: Option<&str>,
    integration: &str,
    expected: &str,
    fact_en: &str,
    fact_zh: &str,
) -> WeftonError {
    let retry = promote_retry(task, project, actor, integration, expected);
    refusal(
        ErrorCode::Conflict,
        "promote_review_mismatch",
        &format!(
            "Review does not match the integration commit ({fact_en}); retry: {retry} / 審查與整合提交不符（{fact_zh}）；請重試：{retry}"
        ),
    )
}

/// The worker's seat no longer stands at the reviewed commit: running
/// promote again reads the same task tip and returns here. The step that
/// cures it returns the task to the worker to report again, then a fresh
/// review judges the new commit; only then does promote run again.
fn reviewed_worker_moved_for(
    task: &str,
    project: &str,
    actor: Option<&str>,
    _integration: &str,
    _expected: &str,
) -> WeftonError {
    let instruction = format!(
        "Your seat's commit is no longer the reviewed one for {task}: report again (TASK_REPORT {task}: COMPLETE with the new commit), then the leader assigns a fresh review / 你的工作區提交已不是受審的那一個：請重新回報（TASK_REPORT {task}: COMPLETE 並寫新提交），之後由負責人指派新的審查"
    );
    let mut command = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
        .arg(task)
        .flag("reason", &instruction)
        .flag("project", project);
    if let Some(actor) = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner")
    {
        command = command.flag("actor", actor);
    }
    let command = command.to_string();
    let mut error = refusal(
        ErrorCode::Conflict,
        "promote_review_mismatch",
        &format!(
            "Review does not match the integration commit (the worker's commit is no longer the reviewed one); the worker must report again, then a fresh review: return it with `{command}`, and after the new report assign a review before promoting / 審查與整合提交不符（工作者的提交已不是受審的那一個）；工作者須重新回報，再做新的審查：請以 `{command}` 退回，新回報後先指派審查再推進"
        ),
    );
    error.details.insert(
        "cause".into(),
        JsonValue::String("worker_commit_moved".into()),
    );
    error
        .details
        .insert("command".into(), JsonValue::String(command));
    error
}

fn main_moved_for(branch: &str) -> WeftonError {
    let en = wefton_feature_ports::main_ref::title_branch(branch);
    let zh = wefton_feature_ports::main_ref::zh_branch(branch);
    refusal(
        ErrorCode::Conflict,
        "promote_main_moved",
        &format!("{en} changed or its ref could not be locked / {zh}已變動或無法鎖定其參照"),
    )
}

fn promote_retry(
    task: &str,
    project: &str,
    actor: Option<&str>,
    integration: &str,
    expected: &str,
) -> String {
    let mut words = wefton_feature_ports::task_wait::promote_words(task, project, actor, expected);
    words.extend(["--integration-ref".into(), integration.into()]);
    wefton_foundation::next_command::command(&words)
}

fn field<'a>(record: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match record.fields.get(name)? {
        JsonValue::String(value) => Some(value),
        _ => None,
    }
}

fn is_oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn safe_text(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}

/// The program knows the task, so `promote --task` needs no branch at all;
/// when one is given, the short seat/batch forms resolve to full refs. A bare
/// name is not a ref and is refused with the expected forms, never with a
/// mismatch about some other thing.
fn normalize_integration_ref(reference: &str) -> String {
    if reference.starts_with("refs/") {
        reference.to_string()
    } else if reference.starts_with("wefton/") || reference.starts_with("integration/") {
        format!("refs/heads/{reference}")
    } else {
        reference.to_string()
    }
}

struct Git<'a> {
    port: &'a dyn GitRunPort,
    environment: ChildEnvironment,
    /// The project record's repository: calls at it run as the project, calls
    /// anywhere else as a seat that verifies against it.
    repo: PathBuf,
    /// The project record's verified git folder, if the row names one.
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    reopen_command: Option<String>,
}

// Concurrent read-only facts for a batch promote. The ref oids feed the
// main-moved and tip checks; the worktree and git-dir feed checkout; the
// ancestry answer is immutable once the oids are fixed.
struct BatchProbes {
    integration: Option<String>,
    main: Option<String>,
    detached_git_dir: Option<PathBuf>,
    listed_main: Option<PathBuf>,
    ancestry: Option<bool>,
}

// A candidate may no longer exist locally. Never trigger a fetch on its
// behalf. If Git cannot decide, check the actual tip on the normal path.
fn local_ancestry(git: &Git<'_>, path: &Path, expected: &str, candidate: &str) -> Option<bool> {
    let mut environment = git.environment.clone();
    environment.insert("GIT_NO_LAZY_FETCH".into(), "1".into());
    let local = Git {
        port: git.port,
        environment,
        repo: git.repo.clone(),
        verified: git.verified.clone(),
        reopen_command: git.reopen_command.clone(),
    };
    match local
        .run(path, &["merge-base", "--is-ancestor", expected, candidate])
        .ok()?
        .exit_code
    {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

impl Git<'_> {
    /// Whose repository a call in `cwd` runs for: the project record's own
    /// folder runs as the project, every other folder as a seat of it.
    // gitrepo-reviewed: whose
    fn whose(&self, cwd: &Path) -> wefton_foundation::git_repo::GitRepo {
        use wefton_foundation::git_repo::GitRepo;
        let whose = if cwd == self.repo.as_path() {
            GitRepo::project_record_or_legacy(self.verified.clone(), &self.repo)
        } else {
            GitRepo::seat_record_or_legacy(cwd, self.verified.clone(), &self.repo)
        };
        match self.reopen_command.as_ref() {
            Some(command) => whose.with_reopen_command(command.clone()),
            None => whose,
        }
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Result<GitRunOutput, WeftonError> {
        let args = wefton_execution_ports::process::review_git_argv(args);
        let whose = self.whose(cwd);
        self.port
            .run_git(cwd, &args, &self.environment, None, &whose)
            .map_err(|error| {
                if is_driver_refusal_error(&error) {
                    error
                } else {
                    repo_unavailable()
                }
            })
    }

    fn input(&self, cwd: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, WeftonError> {
        let args = wefton_execution_ports::process::review_git_argv(args);
        let whose = self.whose(cwd);
        let out = self
            .port
            .run_git(cwd, &args, &self.environment, Some(input), &whose)
            .map_err(|error| {
                if is_driver_refusal_error(&error) {
                    error
                } else {
                    reviewed_mismatch()
                }
            })?;
        (out.exit_code == 0)
            .then_some(out.stdout)
            .ok_or_else(reviewed_mismatch)
    }

    /// The pack of the revisions `revs` written into `into`, never held in memory.
    fn pack(&self, cwd: &Path, revs: &str, into: &Path) -> Result<(), WeftonError> {
        let args = [
            "pack-objects",
            "--stdout",
            "--revs",
            "--no-reuse-delta",
            "--no-reuse-object",
        ];
        self.streamed(cwd, &args, &mut revs.as_bytes(), &mut |out| {
            let mut file = std::fs::File::create(into).map_err(|_| repo_unavailable())?;
            let mut magic = [0_u8; 4];
            std::io::Read::read_exact(out, &mut magic).map_err(|_| reviewed_mismatch())?;
            if &magic != b"PACK" {
                return Err(reviewed_mismatch());
            }
            std::io::Write::write_all(&mut file, &magic).map_err(|_| repo_unavailable())?;
            std::io::copy(out, &mut file)
                .map(drop)
                .map_err(|_| repo_unavailable())
        })
    }

    /// Run git with the file `from` as its input.
    fn fed(&self, cwd: &Path, args: &[&str], from: &Path) -> Result<(), WeftonError> {
        let mut input = std::fs::File::open(from).map_err(|_| repo_unavailable())?;
        self.streamed(cwd, args, &mut input, &mut |_| Ok(()))
    }

    fn streamed(
        &self,
        cwd: &Path,
        args: &[&str],
        input: &mut wefton_execution_ports::process::GitInput<'_>,
        read: &mut wefton_execution_ports::process::GitReader<'_>,
    ) -> Result<(), WeftonError> {
        let args = wefton_execution_ports::process::review_git_argv(args);
        let whose = self.whose(cwd);
        let out = self
            .port
            .read_git(cwd, &args, &self.environment, Some(input), read, &whose)
            .map_err(|_| reviewed_mismatch())?;
        (out.exit_code == 0)
            .then_some(())
            .ok_or_else(reviewed_mismatch)
    }

    fn ok(&self, cwd: &Path, args: &[&str]) -> bool {
        self.run(cwd, args)
            .is_ok_and(|output| output.exit_code == 0)
    }

    fn stdout(&self, cwd: &Path, args: &[&str]) -> Option<String> {
        let out = self.run(cwd, args).ok()?;
        if out.exit_code != 0 {
            return None;
        }
        Some(
            String::from_utf8(out.stdout)
                .ok()?
                .trim_end_matches(['\r', '\n'])
                .into(),
        )
    }

    /// A commit of `tree` with the author, the date and the message of `like`.
    fn commit_like(
        &self,
        cwd: &Path,
        tree: &str,
        parents: &[&str],
        like: &str,
    ) -> Result<String, WeftonError> {
        let format = "--format=%an%n%ae%n%ad%n%B";
        let about = self.run(
            cwd,
            &[
                "rev-list",
                "--no-commit-header",
                "--date=raw",
                "-n1",
                format,
                like,
            ],
        )?;
        let mut parts = about.stdout.splitn(4, |byte| *byte == b'\n');
        let mut environment = self.environment.clone();
        for name in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_AUTHOR_DATE"] {
            let value = parts.next().unwrap_or_default();
            environment.insert(name.into(), String::from_utf8_lossy(value).into_owned());
        }
        for (name, value) in [
            ("GIT_COMMITTER_NAME", "Wefton"),
            ("GIT_COMMITTER_EMAIL", "wefton@localhost"),
        ] {
            environment.insert(name.into(), value.into());
        }
        let mut args = vec!["commit-tree".to_owned(), tree.to_owned()];
        for parent in parents {
            args.extend(["-p".to_owned(), (*parent).to_owned()]);
        }
        args.extend(["-F".to_owned(), "-".to_owned()]);
        let whose = self.whose(cwd);
        let out = self
            .port
            .run_git(cwd, &args, &environment, parts.next(), &whose)
            .map_err(|_| repo_unavailable())?;
        String::from_utf8(out.stdout)
            .ok()
            .map(|oid| oid.trim().to_owned())
            .filter(|oid| out.exit_code == 0 && is_oid(oid))
            .ok_or_else(repo_unavailable)
    }

    fn is_commit(&self, cwd: &Path, oid: &str) -> bool {
        self.stdout(cwd, &["cat-file", "-t", oid]).as_deref() == Some("commit")
    }

    fn commit_ref(&self, cwd: &Path, name: &str) -> Option<String> {
        if self
            .run(cwd, &["symbolic-ref", "--quiet", name])
            .ok()?
            .exit_code
            != 1
        {
            return None;
        }
        let oid = self.stdout(cwd, &["rev-parse", "--verify", "--end-of-options", name])?;
        (is_oid(&oid) && self.is_commit(cwd, &oid)).then_some(oid)
    }

    fn branch_candidate(name: &str) -> bool {
        name.len() <= 1024
            && safe_text(name)
            && name.starts_with("refs/heads/")
            && !name.contains(['*', '?', '[', '\\'])
    }

    fn valid_branch(&self, cwd: &Path, name: &str) -> bool {
        Self::branch_candidate(name) && self.ok(cwd, &["check-ref-format", name])
    }

    // Read both direct refs with their object types in one Git invocation.
    // Patterns also match descendants, so only accept the exact full name.
    fn promotion_refs(
        &self,
        cwd: &Path,
        integration: &str,
        main_ref: &str,
    ) -> Result<(Option<String>, Option<String>), WeftonError> {
        let refs = self
            .stdout(
                cwd,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
                    "--",
                    integration,
                    main_ref,
                ],
            )
            .ok_or_else(reviewed_mismatch)?;
        let direct_commit = |name: &str| {
            refs.lines().find_map(|line| {
                let mut fields = line.split('\0');
                let reference = fields.next()?;
                let oid = fields.next()?;
                (reference == name
                    && is_oid(oid)
                    && fields.next()? == "commit"
                    && fields.next()?.is_empty()
                    && fields.next().is_none())
                .then(|| oid.to_owned())
            })
        };
        Ok((direct_commit(integration), direct_commit(main_ref)))
    }

    fn branch_in_use(&self, cwd: &Path, name: &str) -> Result<bool, WeftonError> {
        Ok(self.checked_out_here(cwd, name)? || self.listed_worktree(cwd, name)?.is_some())
    }

    // All probes are read-only. Issue them concurrently: independent Git
    // reads must be in flight at the same time, and no write starts before
    // every probe has joined. The two refs can still move afterwards, so
    // the pre-write gates re-read exactly those.
    fn batch_probes(
        repo: &Repo,
        git: &Git<'_>,
        reference: &str,
        expected: &str,
        tip: &str,
    ) -> Result<BatchProbes, WeftonError> {
        let main_ref = repo.main_ref();
        std::thread::scope(|scope| {
            let valid = scope.spawn(|| git.valid_branch(&repo.path, reference));
            let refs = scope.spawn(|| git.promotion_refs(&repo.path, reference, main_ref));
            let root = scope.spawn(|| repo.probe_root(git));
            let listed = scope.spawn(|| git.listed_worktree(&repo.path, main_ref));
            let ancestry = scope.spawn(|| local_ancestry(git, &repo.path, expected, tip));
            let detached_git_dir = root.join().unwrap()?;
            if !valid.join().unwrap() {
                return Err(reviewed_mismatch());
            }
            let (integration, main) = refs.join().unwrap()?;
            let listed_main = listed.join().unwrap()?;
            let ancestry = ancestry.join().unwrap();
            Ok(BatchProbes {
                integration,
                main,
                detached_git_dir,
                listed_main,
                ancestry,
            })
        })
    }

    fn checked_out_here(&self, cwd: &Path, name: &str) -> Result<bool, WeftonError> {
        let head = self.run(cwd, &["symbolic-ref", "--quiet", "HEAD"])?;
        match head.exit_code {
            0 if String::from_utf8_lossy(&head.stdout).trim_end_matches(['\r', '\n']) == name => {
                if self
                    .stdout(cwd, &["rev-parse", "--is-inside-work-tree"])
                    .as_deref()
                    == Some("true")
                {
                    return Ok(true);
                }
            }
            0 | 1 => {}
            _ => return Err(repo_unavailable()),
        }
        Ok(false)
    }

    fn listed_worktree(&self, cwd: &Path, name: &str) -> Result<Option<PathBuf>, WeftonError> {
        let out = self.run(cwd, &["worktree", "list", "--porcelain", "-z"])?;
        if out.exit_code != 0 || out.stdout.len() > 256 * 1024 || !out.stdout.ends_with(b"\0\0") {
            return Err(repo_unavailable());
        }
        let mut current: Option<&[u8]> = None;
        for entry in out.stdout.split(|byte| *byte == 0) {
            if let Some(rest) = entry.strip_prefix(b"worktree ") {
                current = Some(rest);
                continue;
            }
            let Some(branch) = entry.strip_prefix(b"branch ") else {
                continue;
            };
            let hit = branch == name.as_bytes()
                || (cfg!(windows) && branch.eq_ignore_ascii_case(name.as_bytes()));
            if !hit {
                continue;
            }
            let dir = current.ok_or_else(repo_unavailable)?;
            if dir.is_empty() {
                return Err(repo_unavailable());
            }
            #[cfg(unix)]
            let path = PathBuf::from(OsStr::from_bytes(dir));
            #[cfg(not(unix))]
            let path = PathBuf::from(std::str::from_utf8(dir).map_err(|_| repo_unavailable())?);
            if !path.is_absolute() {
                return Err(repo_unavailable());
            }
            return Ok(Some(path));
        }
        Ok(None)
    }

    /// A linked worktree in the middle of a rebase of the project's main branch: its HEAD is
    /// detached (so `listed_worktree` misses it) but its rebase state still
    /// names the branch. Moving it now would pull the ref out from under the
    /// person's rebase, so this counts as it being checked out there.
    fn rebasing_main_worktree(
        &self,
        cwd: &Path,
        main_ref: &str,
    ) -> Result<Option<PathBuf>, WeftonError> {
        let out = self.run(cwd, &["worktree", "list", "--porcelain", "-z"])?;
        if out.exit_code != 0 || out.stdout.len() > 256 * 1024 || !out.stdout.ends_with(b"\0\0") {
            return Err(repo_unavailable());
        }
        // One record per worktree: `worktree <path>` first, then detail lines,
        // records split by empty entries.
        let mut records: Vec<Vec<&[u8]>> = vec![Vec::new()];
        for entry in out.stdout.split(|byte| *byte == 0) {
            if entry.is_empty() {
                records.push(Vec::new());
                continue;
            }
            if let Some(record) = records.last_mut() {
                record.push(entry);
            }
        }
        let mut candidates: Vec<&[u8]> = Vec::new();
        for record in &records {
            let mut dir: Option<&[u8]> = None;
            let mut detached = false;
            let mut branched = false;
            let mut bare = false;
            for entry in record {
                if let Some(rest) = entry.strip_prefix(b"worktree ") {
                    dir = Some(rest);
                } else if *entry == b"detached" {
                    detached = true;
                } else if entry.strip_prefix(b"branch ").is_some() {
                    branched = true;
                } else if *entry == b"bare" {
                    bare = true;
                }
            }
            if let Some(dir) = dir
                && detached
                && !branched
                && !bare
                && !dir.is_empty()
            {
                candidates.push(dir);
            }
        }
        for dir in candidates {
            #[cfg(unix)]
            let path = PathBuf::from(OsStr::from_bytes(dir));
            #[cfg(not(unix))]
            let path = PathBuf::from(std::str::from_utf8(dir).map_err(|_| repo_unavailable())?);
            if !path.is_absolute() {
                return Err(repo_unavailable());
            }
            let Some(admin) = self.stdout(&path, &["rev-parse", "--absolute-git-dir"]) else {
                continue;
            };
            for state in ["rebase-merge/head-name", "rebase-apply/head-name"] {
                let head_name = Path::new(&admin).join(state);
                let is_file =
                    std::fs::symlink_metadata(&head_name).is_ok_and(|meta| meta.is_file());
                if !is_file {
                    continue;
                }
                let Ok(name) = std::fs::read(&head_name) else {
                    continue;
                };
                let name = name
                    .strip_suffix(b"\n")
                    .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
                    .unwrap_or(&name);
                let hit = name == main_ref.as_bytes()
                    || (cfg!(windows) && name.eq_ignore_ascii_case(main_ref.as_bytes()));
                if hit {
                    return Ok(Some(path));
                }
            }
        }
        Ok(None)
    }

    fn cas(&self, repo: &Path, name: &str, new: &str, old: &str) -> bool {
        self.ok(repo, &["update-ref", "--no-deref", name, new, old])
    }
}

struct Repo {
    project_id: String,
    main_ref: String,
    main_branch: String,
    path: PathBuf,
    pin: Box<dyn PinnedEntry>,
}

impl Repo {
    fn main_ref(&self) -> &str {
        &self.main_ref
    }

    fn main_branch(&self) -> &str {
        &self.main_branch
    }

    fn main_commit(&self, git: &Git<'_>) -> Result<String, WeftonError> {
        wefton_feature_ports::main_ref::resolve_project_main(
            &self.project_id,
            Some(&self.main_ref),
            |r| Ok(git.commit_ref(&self.path, r)),
        )
        .map(|resolved| resolved.oid)
    }

    fn pin(state: &dyn StatePorts, project: &StoredRecord) -> Result<Self, WeftonError> {
        let path = field(project, "repo")
            .filter(|p| safe_text(p))
            .ok_or_else(repo_unavailable)?;
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(repo_unavailable());
        }
        let pin = state
            .filesystem()
            .checked_path(&path, false)
            .map_err(|_| repo_unavailable())?;
        if !pin
            .identity()
            .is_some_and(|entry| matches!(entry.kind, EntryKind::Directory))
        {
            return Err(repo_unavailable());
        }
        let main_ref = wefton_feature_ports::main_ref::effective_main_ref(
            wefton_feature_ports::main_ref::stored_main_ref(&project.fields)?,
        )?;
        let main_branch = wefton_feature_ports::main_ref::short_branch_name(&main_ref).to_owned();
        let repo = Self {
            project_id: project.id.clone(),
            main_ref,
            main_branch,
            path,
            pin,
        };
        repo.check()?;
        Ok(repo)
    }

    // Only cache the Git directory for detached HEAD. Attached branches
    // prove the root as well, but still require the checked-out path checks.
    fn probe_root(&self, git: &Git<'_>) -> Result<Option<PathBuf>, WeftonError> {
        if let Some(info) = git.stdout(
            &self.path,
            &[
                "rev-parse",
                "--show-prefix",
                "--absolute-git-dir",
                "--symbolic-full-name",
                "HEAD",
            ],
        ) {
            let mut lines = info.lines();
            if let (Some(""), Some(dir), Some(head), None) =
                (lines.next(), lines.next(), lines.next(), lines.next())
                && Path::new(dir).is_absolute()
            {
                if head == "HEAD" {
                    return Ok(Some(dir.into()));
                }
                if head.strip_prefix("refs/heads/").is_some_and(safe_text) {
                    return Ok(None);
                }
            }
        }
        if git
            .stdout(&self.path, &["rev-parse", "--show-prefix"])
            .as_deref()
            != Some("")
        {
            return Err(repo_unavailable());
        }
        Ok(None)
    }

    fn check(&self) -> Result<(), WeftonError> {
        self.pin
            .check_parents()
            .and_then(|_| self.pin.check())
            .map_err(|_| repo_unavailable())
    }
}

pub(super) fn run_integrate(
    flags: &Flags,
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    integrate::run_json(flags, context, out, port)
}

#[cfg(target_os = "linux")]
pub(super) fn run_integrate_with_stdin(
    flags: &Flags,
    context: &wefton_feature_ports::commands::GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    integrate::run_json_with_stdin(flags, context, stdin_override, out, port)
}

// A waiver cannot supply a missing commit. Answer-only reports have
// their own close step and need no commit to promote.
fn waiver_without_tip(row: &StoredRecord) -> bool {
    matches!(row.fields.get("reviewWaiver"), Some(JsonValue::Object(_)))
        && !field(row, "tip").is_some_and(is_oid)
        && wefton_feature_ports::task_wait::delivery_step(row)
            == wefton_feature_ports::task_wait::DeliveryStep::PromoteWork
}

/// Whether the task row carries no fresh PASS at its tip: the mirror of the
/// plan's `review_stale` deferral, for the stopped-promote next lines.
fn task_needs_review(row: &StoredRecord) -> bool {
    let tip = match row.fields.get("tip") {
        Some(JsonValue::String(tip)) => tip.as_str(),
        _ => return true,
    };
    let freshness = wefton_feature_ports::review_freshness::compare(&row.fields, Some(tip));
    if freshness.state() != "fresh" {
        return true;
    }
    let review = wefton_feature_ports::review_freshness::selected_pass(&row.fields);
    !matches!(review.and_then(|row| row.get("id")), Some(JsonValue::String(id)) if !id.trim().is_empty())
}

/// A stopped promote still names the one command that helps: the worker's
/// re-report when it must restack, the review assign when the task still
/// needs its review, else watching the task. Best effort: never fails the
/// command.
fn print_stopped_next(
    context: &GlobalContext,
    project: &str,
    task: &str,
    actor: Option<&str>,
    person: bool,
) {
    let caller = crate::next_commands::caller_or_bound(actor.or(context.actor.as_deref()));
    let lines: Result<Vec<String>, WeftonError> = with_services(context, None, |set, _| {
        let (state, _) = inputs_of(set).map_err(|_| repo_unavailable())?;
        let project_store = state.state.project_store(project)?;
        let leader = crate::next_commands::leader_actor(project_store, project, &caller);
        if leader.is_empty() {
            return Ok(Vec::new());
        }
        let row = project_store
            .get("tasks", task)?
            .ok_or_else(reviewed_mismatch)?;
        if let Some(line) = crate::next_commands::after_promotion(
            state.state.as_ref(),
            project,
            &row,
            &leader,
            &context.data_dir,
            &context.data_source,
        ) {
            return Ok(vec![line]);
        }
        let worker = match row.fields.get("assignee") {
            Some(JsonValue::String(assignee)) => Some(format!("agent:{assignee}")),
            _ => None,
        };
        let restack = match row.fields.get("restack") {
            Some(JsonValue::Object(restack)) if matches!(restack.get("state"), Some(JsonValue::String(state)) if state == "pending") => {
                Some(restack.clone())
            }
            _ => None,
        };
        let target = match &restack {
            Some(restack) => match restack.get("target") {
                Some(JsonValue::String(target)) => Some(target.clone()),
                _ => None,
            },
            _ => None,
        };
        let join = restack.as_ref().is_some_and(|restack| {
            matches!(restack.get("kind"), Some(JsonValue::String(kind)) if kind == "join")
        });
        // One stopped promote names the one command that helps: the seat's
        // own restack when it must restack (the re-report only after it),
        // the review assign when the task still needs its review, else
        // watching the task.
        let lines = match (&worker, &target) {
            (Some(worker), Some(target)) => {
                let summary = crate::next_commands::report_summary(
                    task,
                    &format!(
                        "{} {target}",
                        if join {
                            "joined with"
                        } else {
                            "restacked onto"
                        }
                    ),
                );
                let epoch = crate::next_commands::task_epoch(&row.fields);
                let words = crate::next_commands::report_words(
                    task,
                    project,
                    worker,
                    &summary,
                    epoch,
                    &context.data_dir,
                    &context.data_source,
                );
                let worktree = match row.fields.get("assignee") {
                    Some(JsonValue::String(assignee)) => {
                        crate::next_commands::seat_worktree(project_store, assignee)
                    }
                    _ => None,
                };
                // A join merges; a rebase restack rebases. The named command
                // must be the step the seat really runs.
                let step = if join {
                    crate::next_commands::merge_line
                } else {
                    crate::next_commands::rebase_line
                };
                match worktree {
                    Some(worktree) => vec![
                        step(&worktree, target),
                        wefton_foundation::next_command::also_line(&words),
                    ],
                    None => vec![crate::next_commands::missing_restack_worktree_line()],
                }
            }
            _ if row.fields.contains_key("reviewRequestMessageId") || waiver_without_tip(&row) => {
                // Inspect pending reviews and missing commits before
                // recommending another assignment or waiver.
                vec![wefton_foundation::next_command::next_line(
                    &crate::next_commands::show_words(
                        task,
                        project,
                        &leader,
                        &context.data_dir,
                        &context.data_source,
                    ),
                )]
            }
            _ if wefton_feature_ports::messages::review_waiver_stale(&row.fields) => {
                // A stored waiver that does not count for this report:
                // waive again instead of assigning a review.
                let reason = crate::next_commands::waive_again_reason(&row);
                vec![wefton_foundation::next_command::next_line(
                    &crate::next_commands::waive_again_words(
                        task,
                        &reason,
                        project,
                        &leader,
                        &context.data_dir,
                        &context.data_source,
                    ),
                )]
            }
            _ if task_needs_review(&row) => {
                vec![wefton_foundation::next_command::next_line(
                    &crate::next_commands::assign_words(
                        task,
                        project,
                        &leader,
                        &context.data_dir,
                        &context.data_source,
                    ),
                )]
            }
            _ => vec![wefton_foundation::next_command::next_line(
                &crate::next_commands::show_words(
                    task,
                    project,
                    &leader,
                    &context.data_dir,
                    &context.data_source,
                ),
            )],
        };
        Ok(lines)
    });
    if let Ok(lines) = lines
        && person
    {
        crate::next_commands::emit(&lines);
    }
}

/// The worker channel's integrate entry: the caller is `agent` (the one the
/// channel server recorded for the turn), never the spawn environment.
#[cfg(target_os = "linux")]
pub(super) fn run_integrate_with_binding(
    flags: &Flags,
    context: &wefton_feature_ports::commands::GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    agent: &str,
) -> Result<ExitCode, WeftonError> {
    integrate::run_json_with_binding(flags, context, stdin_override, out, agent)
}

pub(super) fn run(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
    port: Option<&dyn GitRunPort>,
    promote: bool,
) -> Result<ExitCode, WeftonError> {
    let project = flags
        .value("project")
        .filter(|id| wefton_projects::project_store::is_project_id(id))
        .filter(|_| flags.words.is_empty())
        .ok_or_else(invalid_options)?;
    let actor = flags.value("actor").or(context.actor.as_deref());
    // Bootstrap no per-project directory here: the project must already exist
    // (created by project open), and a refused promote must not leave an empty
    // `projects/{id}` folder behind. The project store ensures the locks
    // directory itself after it confirms the project row exists.
    // One task with no batch named: a batch of one is planned and gated first,
    // outside the promotion lock that the steps take themselves.
    let mut prepared = None;
    let integration_ref = flags
        .value("integration-ref")
        .map(normalize_integration_ref);
    if promote
        && flags.value("batch").is_none()
        && flags.value("version").is_none()
        // No ref, or the seat's own branch; any other ref is not this form.
        && integration_ref
            .as_deref()
            .is_none_or(|r| r.starts_with("refs/heads/wefton/"))
        && let Some(task) = flags.value("task")
    {
        let expected = flags
            .value("expect-main")
            .filter(|oid| is_oid(oid))
            .ok_or_else(invalid_options)?;
        match single::prepare(flags, context, port, project, task, expected)? {
            single::Prepared::Ready(batch) => prepared = Some(batch),
            single::Prepared::Stopped(code, report) => {
                single::report(out, &report)?;
                out.flush().map_err(|_| {
                    refusal(
                        ErrorCode::IoError,
                        "review_ref_output_failed",
                        "Could not write the review ref result / 無法寫入審查參照結果",
                    )
                })?;
                // A machine reader arrives through the `--json` switch, the
                // context flag, or a batch line.
                let person = crate::next_commands::person_reads(
                    context.json_output || flags.has_json(),
                    false,
                );
                // A stop names its hold on stdout; stderr carries exactly
                // the one helping command. The run receipts stay where the
                // leader looks them up (`task show`), never beside `next:`.
                let body = serde_json::from_slice::<serde_json::Value>(&report).unwrap_or_default();
                if body["reason"] == "answer_no_change" && body["next"] == "none" {
                    if person {
                        crate::next_commands::emit(&[wefton_foundation::next_command::next_none(
                            "answer saved",
                            "已儲存回答",
                        )]);
                    }
                } else if (body["next"] == "restack"
                    || body["reason"] == "answer_no_change"
                    || body["reason"] == "batch_active")
                    && let Some(command) = body["command"].as_str()
                {
                    if person {
                        crate::next_commands::emit(&[format!("next: {command}")]);
                    }
                } else {
                    print_stopped_next(context, project, task, actor, person);
                }
                return Ok(code);
            }
        }
    }
    // A full ref outside the worker's namespaces is the review's business:
    // the batch path below refuses it with the mismatch it is, keeping the
    // reason a program reads. Only a value that is no usable ref at all (a
    // bare name, or a bare group) is a usage error.
    let foreign_ref = integration_ref.as_deref().is_some_and(|reference| {
        reference.starts_with("refs/")
            && reference != "refs/heads/wefton"
            && reference != "refs/heads/integration"
            && !(reference.starts_with("refs/heads/wefton/")
                || reference.starts_with("refs/heads/integration/"))
    });
    if promote
        && let Some(reference) = integration_ref.as_deref()
        && !(reference.starts_with("refs/heads/wefton/")
            || reference.starts_with("refs/heads/integration/"))
        && !foreign_ref
    {
        // A bare name is not a ref: say what is, and name the working form.
        // The error prints first; the one command that helps follows it.
        let mut error = refusal(
            ErrorCode::InvalidInput,
            "review_ref_usage",
            "an integration ref is refs/heads/wefton/<seat branch> (the worker's branch), refs/heads/integration/<batch>, or omitted entirely (promote --task needs no branch); the short wefton/... and integration/... forms are accepted / 整合參照須為 refs/heads/wefton/<工作分支>、refs/heads/integration/<批次>，或完全省略（promote --task 不需要分支）；亦接受 wefton/... 與 integration/... 短寫",
        );
        if let Some(task) = flags.value("task") {
            let caller = crate::next_commands::caller_or_bound(actor.or(context.actor.as_deref()));
            let words: Result<Vec<String>, WeftonError> = with_services(context, None, |set, _| {
                let (state, _) = inputs_of(set).map_err(|_| repo_unavailable())?;
                let project_store = state.state.project_store(project)?;
                let leader = crate::next_commands::leader_actor(project_store, project, &caller);
                if leader.is_empty() {
                    return Ok(Vec::new());
                }
                Ok(crate::next_commands::show_words(
                    task,
                    project,
                    &leader,
                    &context.data_dir,
                    &context.data_source,
                ))
            });
            if let Ok(words) = words
                && !words.is_empty()
            {
                error = crate::next_commands::refusal_next(error, &words);
            }
        }
        return Err(error);
    }
    // The one binding read of this entry; the pre-lock check and the
    // under-lock mint share it.
    let binding = wefton_cli::caller::binding();
    let result = with_services(context, None, |set, handles| {
        let (state, execution) = inputs_of(set).map_err(|_| repo_unavailable())?;
        let agents = agents_of(handles).map_err(|_| repo_unavailable())?;
        // One word for one thing: the guide's seat name counts as the actor.
        let owned;
        let actor = match actor {
            Some(text) => {
                owned = crate::n01_commands::review_support::canonical_actor(
                    agents.as_ref(),
                    text,
                    Some(project),
                );
                Some(owned.as_str())
            }
            None => None,
        };
        let authorize = || {
            integrate::authority::authorize_promote(
                state.state.as_ref(),
                agents.as_ref(),
                project,
                actor,
                &binding,
            )
        };
        if promote {
            authorize()?;
        }
        // Host git children: base names only, never the person's XDG folders.
        let mut environment =
            allowlisted_env(&execution.child_environment, &Default::default(), &[], &[])
                .map_err(|_| repo_unavailable())?;
        environment.retain(|key, value| safe_text(key) && safe_text(value));
        environment.extend([
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                if cfg!(windows) {
                    "NUL".into()
                } else {
                    "/dev/null".into()
                },
            ),
            ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
        ]);
        let project_row = state
            .state
            .store()
            .get("projects", project)
            .map_err(|_| repo_unavailable())?
            .ok_or_else(repo_unavailable)?;
        let repo = Repo::pin(state.state.as_ref(), &project_row)?;
        // The record names the project, so a linked checkout verifies against it.
        let git = Git {
            port: port.unwrap_or(execution.git_run.as_ref()),
            environment,
            repo: repo.path.clone(),
            verified: wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project_row.fields),
            reopen_command: Some(crate::project_main::project_reopen_command(
                &project_row,
                &repo.path,
                &context.data_dir,
            )),
        };
        if promote {
            // Confirm the project exists before the lock so a refused
            // unknown project still answers review_repo_unavailable and
            // leaves no folder. The branch itself is read only under the lock.
            if state
                .state
                .store()
                .get("projects", project)
                .map_err(|_| repo_unavailable())?
                .is_none()
            {
                return Err(repo_unavailable());
            }
            let probe = crate::test_seams::PromoteLockProbe::start();
            let _guard = integrate::promote_guard(state.state.as_ref(), project)?;
            probe.acquired();
            let owner = authorize()?;
            let project_row = state
                .state
                .store()
                .get("projects", project)?
                .ok_or_else(repo_unavailable)?;
            let repo = Repo::pin(state.state.as_ref(), &project_row)?;
            let expected = flags
                .value("expect-main")
                .filter(|oid| is_oid(oid))
                .ok_or_else(invalid_options)?;
            let version_opt = flags.value("version").and_then(|v| v.parse::<u64>().ok());
            if flags.value("batch").is_some() || version_opt.is_some() || prepared.is_some() {
                let version = match &prepared {
                    Some(single) => single.version,
                    None => version_opt.ok_or_else(reviewed_mismatch)?,
                };
                let (batch, task) = match (
                    flags.value("batch"),
                    flags.value("task"),
                    integration_ref.as_deref(),
                ) {
                    _ if prepared.is_some() => (
                        prepared.as_ref().map_or("", |single| single.batch.as_str()),
                        flags.value("task"),
                    ),
                    (Some(batch), None, None) => (batch, None),
                    (None, Some(task), Some(reference))
                        if reference.starts_with("refs/heads/integration/") =>
                    {
                        (reference, Some(task))
                    }
                    _ => return Err(reviewed_mismatch()),
                };
                if prepared.is_none() {
                    match task {
                        Some(task) => super::print_unrun_checks(
                            state.state.as_ref(),
                            Some(project),
                            task,
                            actor,
                        ),
                        None => {
                            let store = state.state.project_store(project)?;
                            let id = wefton_review::integration_queue::batch_id(batch);
                            if let Some(row) = store.get("integration-batches", &id)? {
                                let members = integrate::strings_field(&row, "members");
                                let tasks = members
                                    .iter()
                                    .take(64)
                                    .filter_map(|id| store.get("tasks", id).ok().flatten());
                                if let Some(warning) =
                                    wefton_feature_ports::task_wait::unrun_batch_checks(
                                        store,
                                        project_row
                                            .fields
                                            .get("policy")
                                            .unwrap_or(&JsonValue::Null),
                                        tasks,
                                        actor,
                                    )
                                {
                                    wefton_foundation::eprintln_clean!("{warning}");
                                }
                            }
                        }
                    }
                }
                let (tip, worktree_notice) = integrate::promote::promote_batch(
                    state.state.as_ref(),
                    &project_row,
                    &repo,
                    &git,
                    batch,
                    expected,
                    flags.value("expect-tip"),
                    version,
                    task,
                    None,
                    owner,
                )?;
                // The seat's own branch name, when it was given, records what
                // of the seat's work is on main: its next task starts there.
                if let (Some(_), Some(task), Some(reference)) =
                    (&prepared, task, integration_ref.as_deref())
                {
                    single::record_seat_branch(
                        state.state.as_ref(),
                        &git,
                        &repo,
                        project,
                        task,
                        reference,
                        &tip,
                    );
                }
                // A tip already on main is a no-op success: the answer
                // names that instead of a move it did not make, for a task
                // and for a batch alike.
                let already_there = tip == expected;
                let branch = repo.main_branch();
                let zh_branch = wefton_feature_ports::main_ref::zh_branch(branch);
                let mut body = if already_there {
                    checkout::already_there_notice(&tip, branch)
                } else if task.is_some() {
                    format!(
                        "Promoted {branch} from {expected} to {tip} / 已推進{zh_branch} (reason=promote_succeeded)"
                    )
                } else {
                    format!(
                        "Promoted batch {branch} from {expected} to {tip} / 已推進批次{zh_branch} (reason=batch_promoted)"
                    )
                };
                if let Ok(store) = state.state.project_store(project) {
                    body.push('\n');
                    body.push_str(&crate::check_summary::promotion(store, batch, &tip));
                }
                if !already_there && let Some(notice) = worktree_notice {
                    body.push('\n');
                    body.push_str(&notice);
                }
                if let Some(note) =
                    integrate::unchecked::note_for(state.state.as_ref(), project, batch)?
                {
                    body.push('\n');
                    body.push_str(&note);
                }
                if let Some(note) =
                    integrate::promote::unreviewed_note_for(state.state.as_ref(), project, batch)?
                {
                    body.push('\n');
                    body.push_str(&note);
                }
                crate::code_index_triggers::on_branch_promoted(
                    &context.data_dir,
                    project,
                    state.state.as_ref(),
                );
                {
                    let caller =
                        crate::next_commands::caller_or_bound(actor.or(context.actor.as_deref()));
                    let members: Vec<String> = match task {
                        Some(task) => vec![task.to_string()],
                        None => state
                            .state
                            .project_store(project)
                            .ok()
                            .and_then(|store| {
                                store.get("integration-batches", batch).ok().flatten()
                            })
                            .and_then(|row| match row.fields.get("members") {
                                Some(JsonValue::Array(members)) => Some(
                                    members
                                        .iter()
                                        .filter_map(|member| match member {
                                            JsonValue::String(id) => Some(id.clone()),
                                            _ => None,
                                        })
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default(),
                    };
                    if !members.is_empty()
                        && let Ok(store) = state.state.project_store(project)
                    {
                        let leader = crate::next_commands::leader_actor(store, project, &caller);
                        if !leader.is_empty() {
                            let mut lines = Vec::new();
                            for (index, member) in members.iter().enumerate() {
                                let words = crate::next_commands::close_words(
                                    member,
                                    project,
                                    &leader,
                                    &context.data_dir,
                                    &context.data_source,
                                );
                                lines.push(if index == 0 {
                                    wefton_foundation::next_command::next_line(&words)
                                } else {
                                    wefton_foundation::next_command::also_line(&words)
                                });
                            }
                            // A machine reader arrives through the `--json`
                            // switch, the context flag, or a batch line.
                            crate::next_commands::emit_gated(
                                context.json_output || flags.has_json(),
                                false,
                                &lines,
                            );
                        }
                    }
                }
                Ok((ExitCode::Success, body))
            } else {
                // Every review promote goes through promote_batch and receipt
                // verification: a task without --batch/--version is refused.
                repo.probe_root(&git)?;
                Err(invalid_options())
            }
        } else {
            let project_row = state
                .state
                .store()
                .get("projects", project)
                .map_err(|_| repo_unavailable())?
                .ok_or_else(repo_unavailable)?;
            let repo = Repo::pin(state.state.as_ref(), &project_row)?;
            repo.probe_root(&git)?;
            bisect::run(
                flags,
                state.state.clone(),
                handles,
                &project_row,
                &repo,
                &git,
            )
        }
    })?;
    writeln!(out, "{}", result.1).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "review_ref_output_failed",
            "Could not write the review ref result / 無法寫入審查參照結果",
        )
    })?;
    Ok(result.0)
}

/// How the caller proved who they are: a terminal human, or one bound agent id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CallerIdentity {
    Human(String),
    Bound(String),
    /// `--actor agent:<id>` from a process that carries no binding: accepted
    /// for the project's current leader only.
    Claimed(String),
}

/// ONE identity resolver for the review/integrate authority boundary.
///
/// The binding is an argument, read once at the entry: a CLI entry reads
/// this process's environment, the worker channel passes the agent it
/// recorded for the turn, never this process's own spawn environment. It
/// fails closed: any blank, malformed, or mutually inconsistent
/// `WEFTON_AGENT_ID` / `WEFTON_AGENT` / `WEFTON_PRINCIPAL` triple is a
/// coded refusal, and a human actor is accepted only when no agent
/// identity is present at all and the actor passes `safe_text` with
/// `parse_principal == Human`.
fn caller_identity_for(
    actor: Option<&str>,
    binding: &wefton_cli::caller::Binding,
) -> Result<CallerIdentity, WeftonError> {
    let binding_invalid = |detail: &str| {
        refusal(
            ErrorCode::Conflict,
            "integrate_agent_binding_invalid",
            &format!("Agent binding is refused: {detail} / 代理繫結無效"),
        )
    };
    // The one binding parse: every later step reuses its verdict and never
    // reads the binding environment again.
    let bound = match binding {
        wefton_cli::caller::Binding::Broken(detail) => {
            return Err(binding_invalid(detail));
        }
        wefton_cli::caller::Binding::Agent(id) => Some(id.clone()),
        wefton_cli::caller::Binding::Absent => None,
    };
    // A present-but-blank --actor flag is a refusal, never silent absence.
    let actor = match actor {
        Some(value) if value.trim().is_empty() => {
            return Err(binding_invalid("present but blank --actor"));
        }
        actor => actor,
    };
    if let Some(id) = bound {
        match actor {
            None => Ok(CallerIdentity::Bound(id)),
            Some(flag) => {
                let flag_id = flag.strip_prefix("agent:").unwrap_or(flag);
                if flag_id == id {
                    Ok(CallerIdentity::Bound(id))
                } else {
                    Err(actor_forbidden())
                }
            }
        }
    } else {
        let Some(flag) = actor else {
            return Err(actor_forbidden());
        };
        if !safe_text(flag) {
            return Err(actor_forbidden());
        }
        match parse_principal(flag) {
            Principal::Human(_) => Ok(CallerIdentity::Human(flag.to_string())),
            Principal::Agent(id) => Ok(CallerIdentity::Claimed(id.to_string())),
            _ => Err(actor_forbidden()),
        }
    }
}

/// The canonical actor string for an already-parsed identity. No database
/// access: safe to call before stdin is read.
pub(super) fn caller_actor(identity: &CallerIdentity) -> String {
    match identity {
        CallerIdentity::Human(actor) => actor.clone(),
        CallerIdentity::Bound(id) | CallerIdentity::Claimed(id) => format!("agent:{id}"),
    }
}

/// The recorded status of one agent, if the row says it.
fn agent_status(agents: &dyn AgentService, id: &str) -> Option<String> {
    match agents.get_agent(id).ok()? {
        JsonValue::Object(fields) => match fields.get("status") {
            Some(JsonValue::String(status)) => Some(status.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Authority lookup for an already-parsed identity: the current project
/// leader, or a non-retired integrator of this project. MUST run while the
/// project lock is held: a leader demoted (or an integrator retired) while
/// stdin was open or while waiting for the lock is refused here. A retired
/// leader is refused on both agent branches even when the lease row still
/// names it: retirement ends the lead, whatever the lease says.
pub(super) fn resolve_role(
    agents: &dyn AgentService,
    project: &str,
    identity: &CallerIdentity,
) -> Result<integrate::Caller, WeftonError> {
    let actor_text = caller_actor(identity);
    match identity {
        CallerIdentity::Human(_) => Ok(integrate::Caller::Human),
        CallerIdentity::Claimed(id) => {
            let leader = agents
                .current_leader(project)
                .map_err(|_| actor_forbidden_for(agents, project, Some(&actor_text)))?;
            if leader.as_deref() == Some(id.as_str())
                && agent_status(agents, id).as_deref() != Some("RETIRED")
            {
                Ok(integrate::Caller::Leader)
            } else {
                Err(actor_forbidden_for(agents, project, Some(&actor_text)))
            }
        }
        CallerIdentity::Bound(id) => {
            if agents
                .current_leader(project)
                .map_err(|_| actor_forbidden_for(agents, project, Some(&actor_text)))?
                .as_deref()
                == Some(id.as_str())
                && agent_status(agents, id).as_deref() != Some("RETIRED")
            {
                return Ok(integrate::Caller::Leader);
            }
            let record = agents
                .get_agent(id)
                .map_err(|_| actor_forbidden_for(agents, project, Some(&actor_text)))?;
            let (role, agent_project, status) = match &record {
                JsonValue::Object(fields) => {
                    let str_of = |key: &str| match fields.get(key) {
                        Some(JsonValue::String(value)) => Some(value.clone()),
                        _ => None,
                    };
                    (str_of("role"), str_of("projectId"), str_of("status"))
                }
                _ => (None, None, None),
            };
            if role.as_deref() == Some("integrator")
                && agent_project.as_deref() == Some(project)
                && status.as_deref() != Some("RETIRED")
            {
                return Ok(integrate::Caller::Integrator);
            }
            Err(actor_forbidden_for(agents, project, Some(&actor_text)))
        }
    }
}

/// Resolve the single `(Caller, canonical actor)` pair for a review/integrate
/// entry point. Every later step reuses the returned actor string and never
/// reads the binding again.
pub(super) fn resolve_caller(
    agents: &dyn AgentService,
    project: &str,
    actor: Option<&str>,
    binding: &wefton_cli::caller::Binding,
) -> Result<(integrate::Caller, String), WeftonError> {
    let identity = caller_identity_for(actor, binding)?;
    let role = resolve_role(agents, project, &identity)?;
    Ok((role, caller_actor(&identity)))
}

#[cfg(test)]
mod authority_tests {
    use super::*;
    use std::collections::BTreeMap;
    use wefton_feature_ports::agents as ag;

    struct StaticAgents {
        leader: Option<String>,
        rows: BTreeMap<String, JsonValue>,
    }

    fn unavailable() -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".into(),
            details: Default::default(),
        }
    }

    impl AgentService for StaticAgents {
        fn roster(&self, _: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
            Err(unavailable())
        }
        fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> {
            Ok(self.leader.clone())
        }
        fn admitted_work(&self, _: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError> {
            Err(unavailable())
        }
        fn bindings(
            &self,
            _: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
            Err(unavailable())
        }
        fn capabilities(
            &self,
            _: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>
        {
            Err(unavailable())
        }
        fn wait_agent_lock(
            &self,
            _: &ag::AgentLockRequest,
            _: std::time::Duration,
        ) -> Result<Box<dyn ag::AgentLockHandle>, WeftonError> {
            Err(unavailable())
        }
        fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
            self.rows.get(agent_id).cloned().ok_or_else(unavailable)
        }
        fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> Result<String, WeftonError> {
            Err(unavailable())
        }
        fn list_agent_rows(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
            _: bool,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(unavailable())
        }
        fn spawn_agent(&self, _: &ag::SpawnRequest) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn retire_agent(&self, _: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
            Err(unavailable())
        }
        fn get_agent_refs(&self, _: &str) -> Result<Vec<JsonValue>, WeftonError> {
            Err(unavailable())
        }
        fn inspect_agent(&self, _: &str, _: u32) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn leader_status(&self, _: &str) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn transfer_leadership(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn insights_for(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: &[String],
            _: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn say_agent(
            &self,
            _: &wefton_feature_ports::messages::SayRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn ask_agent(
            &self,
            _: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn begin_ask(
            &self,
            _: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn wait_run(&self, _: &str, _: std::time::Duration) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn agent_runs(
            &self,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: bool,
            _: Option<&str>,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(unavailable())
        }
        fn request_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn runner_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
            Err(unavailable())
        }
        fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
            Err(unavailable())
        }
    }

    fn row(role: &str, status: &str) -> JsonValue {
        JsonValue::Object(
            [
                ("role".to_string(), JsonValue::String(role.into())),
                ("projectId".to_string(), JsonValue::String("p".into())),
                ("status".to_string(), JsonValue::String(status.into())),
            ]
            .into(),
        )
    }

    fn agents(leader: Option<&str>, rows: &[(&str, JsonValue)]) -> StaticAgents {
        StaticAgents {
            leader: leader.map(str::to_string),
            rows: rows
                .iter()
                .map(|(id, row)| (id.to_string(), row.clone()))
                .collect(),
        }
    }

    fn reason_of(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn retired_leader_is_refused_on_both_agent_branches() {
        for identity in [
            CallerIdentity::Claimed("old".into()),
            CallerIdentity::Bound("old".into()),
        ] {
            // Even when the lease row still names it: retirement ends the lead.
            let agents = agents(Some("old"), &[("old", row("leader", "RETIRED"))]);
            let error = resolve_role(&agents, "p", &identity).unwrap_err();
            assert_eq!(
                reason_of(&error),
                Some("promote_actor_forbidden"),
                "{identity:?}: {error:?}"
            );
        }
    }

    #[test]
    fn live_leader_is_accepted_on_both_agent_branches() {
        for identity in [
            CallerIdentity::Claimed("lead".into()),
            CallerIdentity::Bound("lead".into()),
        ] {
            let agents = agents(Some("lead"), &[("lead", row("leader", "IDLE"))]);
            assert!(
                matches!(
                    resolve_role(&agents, "p", &identity),
                    Ok(integrate::Caller::Leader)
                ),
                "{identity:?}"
            );
        }
    }

    #[test]
    fn worker_and_reviewer_cannot_promote() {
        for identity in [
            CallerIdentity::Claimed("w".into()),
            CallerIdentity::Bound("w".into()),
            CallerIdentity::Claimed("r".into()),
            CallerIdentity::Bound("r".into()),
        ] {
            let agents = agents(
                Some("lead"),
                &[
                    ("lead", row("leader", "IDLE")),
                    ("w", row("worker", "IDLE")),
                    ("r", row("reviewer", "IDLE")),
                ],
            );
            let error = resolve_role(&agents, "p", &identity).unwrap_err();
            assert_eq!(
                reason_of(&error),
                Some("promote_actor_forbidden"),
                "{identity:?}: {error:?}"
            );
        }
    }

    #[test]
    fn integrator_needs_a_live_row() {
        let live = agents(Some("lead"), &[("i", row("integrator", "IDLE"))]);
        assert!(matches!(
            resolve_role(&live, "p", &CallerIdentity::Bound("i".into())),
            Ok(integrate::Caller::Integrator)
        ));
        let retired = agents(Some("lead"), &[("i", row("integrator", "RETIRED"))]);
        assert_eq!(
            reason_of(
                &resolve_role(&retired, "p", &CallerIdentity::Bound("i".into())).unwrap_err()
            ),
            Some("promote_actor_forbidden")
        );
    }
}

#[cfg(test)]
mod review_git_argv_tests {
    use super::*;
    use std::sync::Mutex;

    struct Capture {
        argv: Mutex<Vec<Vec<String>>>,
    }

    impl GitRunPort for Capture {
        fn run_git(
            &self,
            _cwd: &std::path::Path,
            args: &[String],
            _env: &ChildEnvironment,
            _stdin: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            self.argv.lock().expect("argv").push(args.to_vec());
            Ok(GitRunOutput {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    /// Table row: every integrate git command goes through the one function.
    #[test]
    fn review_git_argv_of_git_run_input_and_streamed() {
        let port = Capture {
            argv: Mutex::new(Vec::new()),
        };
        let git = Git {
            port: &port,
            environment: ChildEnvironment::new(),
            repo: std::path::PathBuf::from("/tmp"),
            verified: None,
            reopen_command: Some(
                "wefton project open --actor human:test --repo /tmp --data-dir /data".into(),
            ),
        };
        let dir = std::path::Path::new("/tmp");
        assert_eq!(
            git.whose(dir).reopen_command(),
            git.reopen_command.as_deref()
        );
        assert_eq!(
            git.whose(std::path::Path::new("/tmp/seat"))
                .reopen_command(),
            git.reopen_command.as_deref()
        );
        let _ = git.run(dir, &["diff", "--numstat", "a", "b", "--"]);
        let _ = git.input(dir, &["rev-parse", "HEAD"], b"");
        let mut fed: &[u8] = b"";
        let _ = git.streamed(dir, &["cat-file", "--batch"], &mut fed, &mut |_| Ok(()));
        let argv = port.argv.lock().expect("argv");
        assert_eq!(argv.len(), 3);
        for command in argv.iter() {
            assert_eq!(command[0], "--no-replace-objects", "{command:?}");
            assert!(
                command
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == "core.fsmonitor=false"),
                "{command:?}"
            );
        }
        let diff = &argv[0];
        let flag = diff
            .iter()
            .position(|arg| arg == "--ignore-submodules=none")
            .expect("submodule bumps shown");
        let dash = diff
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(diff.len());
        assert!(flag < dash, "{diff:?}");
    }
}
