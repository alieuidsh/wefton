//! `project checks refresh`, `require`, `set` and `show`: the required
//! checks run on what is already on the project's main; a trialed check
//! becomes required on the person's word; the definitions are replaced
//! from a file and shown back. The
//! first-open trial shares the runner: a detected check is tried once on
//! the project as it stands. Pending checks already gate reports.
use crate::n01_commands::shared::{
    Flags, canonical_actor_of, inputs_of, io_failure, usage, with_services,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(target_os = "linux")]
use wefton_review::verify_checks::CheckDefinition;
#[cfg(target_os = "linux")]
use wefton_review::verify_exec::{CheckRunEvidence, RunChecksRequest};

#[cfg(target_os = "linux")]
#[path = "project_checks_command/discovery.rs"]
pub(crate) mod discovery;

/// The platform name the project copy and its Git environment are prepared for.
const PLATFORM: &str = if cfg!(windows) { "win32" } else { "linux" };

#[cfg(target_os = "linux")]
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(target_os = "linux")]
const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);

const USAGE: &str = "usage: project checks refresh [--project <id>] [--check <name>] [--actor <actor>] [--data-dir <path>] | project checks require --project <id> --check <name> [--actor <actor>] [--data-dir <path>] | project checks set --project <id> --file <path> [--actor <actor>] [--data-dir <path>] | project checks show [--project <id>] [--actor <actor>] [--data-dir <path>] / 用法：project checks refresh [--project <id>] [--check <name>] [--actor <actor>] [--data-dir <path>]，或 project checks require --project <id> --check <name> [--actor <actor>] [--data-dir <path>]，或 project checks set --project <id> --file <path> [--actor <actor>] [--data-dir <path>]，或 project checks show [--project <id>] [--actor <actor>] [--data-dir <path>]";

fn failure(code: ErrorCode, reason: &str, en: String, zh: String) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]),
    }
}

#[cfg(target_os = "linux")]
fn git(
    repo: &Path,
    args: &[&str],
    timeout: Duration,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    let env = wefton_contracts::child_env::ChildEnvironment::from([("LC_ALL".into(), "C".into())]);
    let args_owned: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let output = wefton_process::worktree_git::run_git_output_with_timeout(
        repo,
        &args_owned,
        &env,
        None,
        timeout,
        whose,
    )?;
    if output.exit_code != 0 {
        return Err(failure(
            ErrorCode::InvalidInput,
            "refresh_git_failed",
            format!("git {} failed on {}", args.join(" "), repo.display()),
            format!("git {} 在 {} 上失敗", args.join(" "), repo.display()),
        ));
    }
    String::from_utf8(output.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|error| io_failure(std::io::Error::other(error.to_string())))
}

/// The main line exported to a disposable worktree, removed afterwards.
#[cfg(target_os = "linux")]
pub(crate) struct MainExport {
    repo: PathBuf,
    path: PathBuf,
    whose: wefton_foundation::git_repo::GitRepo,
    /// The export's life, as the kernel sees it: held from creation to drop,
    /// so a later sweep tells a live export from a crashed one by the lock,
    /// never by a pid or a time.
    held: std::fs::File,
    project: String,
}

#[cfg(target_os = "linux")]
impl MainExport {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// A fresh export of the project's main branch, for running checks on
/// main's content: refresh and a reopened trial both run here. Removed
/// with the value.
#[cfg(target_os = "linux")]
// gitrepo-reviewed: export_main
pub(crate) fn export_main(
    bound: &Path,
    project_row: &wefton_state_ports::store::StoredRecord,
    repo: &Path,
) -> Result<(MainExport, wefton_feature_ports::main_ref::ResolvedMain), WeftonError> {
    let project = project_row.id.as_str();
    if !repo.is_dir() {
        return Err(failure(
            ErrorCode::InvalidInput,
            "main_export_repo_missing",
            format!("project '{project}' has no usable repo"),
            format!("專案 '{project}' 沒有可用的 repo"),
        ));
    }
    let resolved =
        crate::project_main::resolve_in_repo_with_repair(project_row, repo, Some(bound))?;
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project_row.fields);
    let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, repo)
        .with_reopen_command(crate::project_main::project_reopen_command(
            project_row,
            repo,
            bound,
        ));
    let export = export_commit(bound, project, repo, &resolved.oid, &whose, EXPORT_TIMEOUT)?;
    Ok((export, resolved))
}

#[cfg(target_os = "linux")]
fn export_commit(
    bound: &Path,
    project: &str,
    repo: &Path,
    commit: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
    checkout_timeout: Duration,
) -> Result<MainExport, WeftonError> {
    let export = reserve_export(bound, project, repo, commit, whose)?;
    // Git holds its "initializing" lock throughout a regular worktree
    // add. Finish registration before materializing a potentially large tree.
    export.register(commit, GIT_TIMEOUT)?;
    git(
        export.path(),
        &["checkout", "--detach", commit],
        checkout_timeout,
        whose,
    )?;
    // Once handed to a check, only a completely clean tree can be removed.
    export.mark('C')?;
    Ok(export)
}

#[cfg(target_os = "linux")]
fn reserve_export(
    bound: &Path,
    project: &str,
    repo: &Path,
    commit: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<MainExport, WeftonError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    let common = whose
        .verified()
        .ok_or_else(|| io_failure(std::io::Error::other("unverified export repository")))?;
    let tmp = bound.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(io_failure)?;
    if !tmp.symlink_metadata().map_err(io_failure)?.is_dir() {
        return Err(io_failure(std::io::Error::other("invalid export parent")));
    }
    sweep_dead_main_exports(&tmp, project, repo, whose);
    let name = format!("main-{:032x}", rand::random::<u128>());
    let path = tmp.join(&name);
    let lock = tmp.join(format!(".{name}.export"));
    let admin = common.path().join("worktrees").join(&name);
    if !absent(&admin) {
        return Err(io_failure(std::io::Error::other(
            "export already registered",
        )));
    }
    let held = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(&lock)
        .map_err(io_failure)?;
    held.try_lock().map_err(|e| io_failure(e.into()))?;
    let export = MainExport {
        repo: repo.to_path_buf(),
        path,
        whose: whose.clone(),
        held,
        project: project.into(),
    };
    // Make the empty destination ourselves so even a stop *inside* add
    // leaves a complete, synced identity. Git accepts an empty directory.
    let meta = export.held.metadata().map_err(io_failure)?;
    if let Err(error) = std::fs::DirBuilder::new().mode(0o700).create(export.path()) {
        export.unlink_record(&lock);
        return Err(io_failure(error));
    }
    let dir = export_directory(export.path()).map_err(io_failure)?;
    let id = dir.metadata().map_err(io_failure)?;
    let record = serde_json::json!([
        "wefton-main",
        project,
        name,
        commit,
        meta.dev(),
        meta.ino(),
        common.dev(),
        common.ino(),
        id.dev(),
        id.ino()
    ]);
    if let Err(error) = writeln!(&export.held, "{record}")
        .and_then(|()| export.held.sync_all())
        .and_then(|()| export_directory(&tmp)?.sync_all())
    {
        // No Git operation has started. Roll back only the empty
        // directory pinned above, even if the record could not be written.
        if export
            .path
            .symlink_metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == (id.dev(), id.ino()))
            && std::fs::remove_dir(export.path()).is_ok()
        {
            export.unlink_record(&lock);
        }
        return Err(io_failure(error));
    }
    Ok(export)
}

#[cfg(target_os = "linux")]
fn export_directory(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(target_os = "linux")]
fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
enum ExportStage {
    Registering,
    CheckingOut,
    Ready,
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct ExportRecord {
    lock: PathBuf,
    oid: String,
    admin: PathBuf,
    stage: ExportStage,
    directory: (u64, u64),
    present: bool,
}

/// A sweep never creates a lock and never waits for a live exporter. Limit
/// both the enumeration and the number of candidates that can run Git.
#[cfg(target_os = "linux")]
fn sweep_dead_main_exports(
    tmp: &Path,
    project: &str,
    repo: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    let mut left = 4;
    for entry in entries.take(512).flatten() {
        let file = entry.file_name();
        let Some(name) = file
            .to_str()
            .and_then(|s| s.strip_prefix('.'))
            .and_then(|s| s.strip_suffix(".export"))
        else {
            continue;
        };
        if !name
            .strip_prefix("main-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            continue;
        }
        let Ok(held) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(entry.path())
        else {
            continue;
        };
        if held.try_lock().is_err() {
            continue;
        }
        let export = MainExport {
            repo: repo.into(),
            path: tmp.join(name),
            whose: whose.clone(),
            held,
            project: project.into(),
        };
        if export.owned().is_some() {
            left -= 1;
        }
        drop(export);
        if left == 0 {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
impl MainExport {
    fn register(&self, commit: &str, timeout: Duration) -> Result<(), WeftonError> {
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "--detach",
                &self.path.to_string_lossy(),
                commit,
            ],
            timeout,
            &self.whose,
        )?;
        self.mark('R')
    }

    fn mark(&self, stage: char) -> Result<(), WeftonError> {
        write!(&self.held, "{stage}")
            .and_then(|()| self.held.sync_all())
            .map_err(io_failure)
    }

    fn unlink_record(&self, lock: &Path) {
        if self.record_file(lock).is_some() {
            let _ = std::fs::remove_file(lock);
        }
    }

    fn record_file(&self, lock: &Path) -> Option<std::fs::Metadata> {
        use std::os::unix::fs::MetadataExt;
        let meta = self.held.metadata().ok()?;
        let installed = lock.symlink_metadata().ok()?;
        let parent = export_directory(self.path.parent()?)
            .ok()?
            .metadata()
            .ok()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != parent.uid()
            || meta.mode() & 0o777 != 0o600
            || (installed.dev(), installed.ino()) != (meta.dev(), meta.ino())
            || meta.len() > 1024
        {
            return None;
        }
        Some(meta)
    }

    fn owned(&self) -> Option<ExportRecord> {
        use std::io::{Read, Seek};
        use std::os::unix::fs::MetadataExt;
        let name = self.path.file_name()?.to_str()?;
        let lock = self.path.with_file_name(format!(".{name}.export"));
        let meta = self.record_file(&lock)?;
        let mut file = &self.held;
        file.rewind().ok()?;
        let mut text = String::new();
        file.take(1025).read_to_string(&mut text).ok()?;
        let (record, stage) = text.split_once('\n')?;
        let row: serde_json::Value = serde_json::from_str(record).ok()?;
        let oid = row.get(3)?.as_str()?;
        let common = self.whose.verified()?;
        let dev = row.get(8)?.as_u64()?;
        let ino = row.get(9)?.as_u64()?;
        // Each completed Git operation appends exactly one byte. A torn
        // first line or an unknown suffix authorizes no removal.
        let stage = match stage {
            "" => ExportStage::Registering,
            "R" => ExportStage::CheckingOut,
            "RC" => ExportStage::Ready,
            _ => return None,
        };
        if !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
            || row
                != serde_json::json!([
                    "wefton-main",
                    self.project,
                    name,
                    oid,
                    meta.dev(),
                    meta.ino(),
                    common.dev(),
                    common.ino(),
                    dev,
                    ino
                ])
        {
            return None;
        }
        let present = match self.path.symlink_metadata() {
            Ok(dir) if dir.is_dir() && (dir.dev(), dir.ino()) == (dev, ino) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            _ => return None,
        };
        Some(ExportRecord {
            lock,
            oid: oid.into(),
            admin: common.path().join("worktrees").join(name),
            stage,
            directory: (dev, ino),
            present,
        })
    }

    fn remove_clean(&self) -> Option<()> {
        let record = self.owned()?;
        // Pin the directory until Git finishes. Recheck the installed
        // identity after every probe before acting on the path.
        let _directory = if record.present {
            use std::os::unix::fs::MetadataExt;
            let dir = export_directory(&self.path).ok()?;
            let meta = dir.metadata().ok()?;
            if (meta.dev(), meta.ino()) != record.directory {
                return None;
            }
            Some(dir)
        } else {
            None
        };
        let verified = self.whose.verified()?;
        let seat = wefton_foundation::git_repo::GitRepo::seat_or_made(&self.path, Some(verified));
        let path = self.path.to_str()?;
        let admin = &record.admin;
        let list_args = ["worktree", "list", "--porcelain", "-z"];
        let expected = format!("worktree {path}\0HEAD {}\0detached", record.oid);
        if !record.present
            || absent(admin)
            || (record.stage == ExportStage::Registering
                && (absent(&admin.join("gitdir")) || !absent(&admin.join("locked"))))
        {
            // The target may be empty (add never started), only partly
            // registered, or already gone when a previous removal stopped.
            let list = git(&self.repo, &list_args, GIT_TIMEOUT, &self.whose).ok()?;
            self.remove_interrupted(&record, &list, &expected)?;
        } else {
            // The seat check verifies Git's common directory and both links.
            let list = git(&self.path, &list_args, GIT_TIMEOUT, &seat).ok()?;
            if !list.split("\0\0").any(|entry| entry == expected) {
                return None;
            }
            // Before checkout commits its index, status reports every
            // tracked file as deleted and the ones already written as
            // untracked. Ask Git for extras against the recorded tree,
            // including ignored files. Never relax status after handoff.
            let args: &[&str] =
                if record.stage != ExportStage::Ready && absent(&admin.join("index")) {
                    &["ls-files", "-z", "--others", "--with-tree=HEAD"]
                } else {
                    &[
                        "status",
                        "--porcelain",
                        "-z",
                        "--ignored",
                        "--ignore-submodules=none",
                        "-uall",
                    ]
                };
            if !git(&self.path, args, EXPORT_TIMEOUT, &seat)
                .ok()?
                .is_empty()
                || self.owned()? != record
            {
                return None;
            }
            git(
                &self.repo,
                &["worktree", "remove", "--force", "--", path],
                EXPORT_TIMEOUT,
                &self.whose,
            )
            .ok()?;
        }
        if absent(&self.path) && absent(admin) {
            self.unlink_record(&record.lock);
        }
        Some(())
    }

    fn remove_interrupted(&self, record: &ExportRecord, list: &str, expected: &str) -> Option<()> {
        use wefton_process::host_git::repo_pointer_line;
        let path = self.path.to_str()?;
        let admin = &record.admin;
        let prefix = format!("worktree {path}\0");
        let entry = list.split("\0\0").find(|entry| entry.starts_with(&prefix));
        if self.owned()? != *record {
            return None;
        }
        if absent(admin) {
            if entry.is_none() && record.present && record.stage == ExportStage::Registering {
                std::fs::remove_dir(&self.path).ok()?;
            }
            return entry.is_none().then_some(());
        }
        if admin.canonicalize().ok()? != *admin {
            return None;
        }
        let dotgit = self.path.join(".git");
        if entry.is_none()
            && record.stage == ExportStage::Registering
            && record.present
            && absent(&admin.join("gitdir"))
        {
            // Git writes "initializing" before the back link. There is
            // no worktree for Git to remove yet. Only accept this single
            // file or an already empty admin folder on retry.
            if std::fs::read_dir(&self.path).ok()?.next().is_some() || self.owned()? != *record {
                return None;
            }
            let locked = admin.join("locked");
            if !absent(&locked) {
                if repo_pointer_line(&locked)? != "initializing"
                    || std::fs::read_dir(admin).ok()?.take(2).count() != 1
                {
                    return None;
                }
                std::fs::remove_file(locked).ok()?;
            }
            std::fs::remove_dir(admin).ok()?;
            return std::fs::remove_dir(&self.path).ok();
        }
        let back = admin.join(repo_pointer_line(&admin.join("gitdir"))?);
        // The last two components may already be gone. Resolve a
        // relative gitdir link from the admin folder up to tmp only.
        let target = back.parent()?;
        if target.parent()?.canonicalize().ok()? != self.path.parent()?
            || target.file_name()? != self.path.file_name()?
            || back.file_name()? != ".git"
        {
            return None;
        }
        let entry = entry?;
        let initializing = record.stage == ExportStage::Registering
            && (entry == format!("{expected}\0locked initializing")
                || entry
                    == format!(
                        "{prefix}HEAD {}\0detached\0locked initializing",
                        "0".repeat(record.oid.len())
                    ));
        if initializing {
            // add can die after writing the back link but before HEAD.
            // Git cannot validate such a .git file. Only detach an exact
            // pointer in our otherwise empty, still unpublished directory.
            if record.present {
                if !absent(&dotgit) {
                    let pointer = repo_pointer_line(&dotgit)?;
                    if self
                        .path
                        .join(pointer.strip_prefix("gitdir: ")?)
                        .canonicalize()
                        .ok()?
                        != *admin
                        || std::fs::read_dir(&self.path).ok()?.take(2).count() != 1
                    {
                        return None;
                    }
                    std::fs::remove_file(dotgit).ok()?;
                }
                std::fs::remove_dir(&self.path).ok()?;
            }
            if !absent(&self.path)
                || repo_pointer_line(&admin.join("locked"))? != "initializing"
                || self.owned()?.present
            {
                return None;
            }
            git(
                &self.repo,
                &["worktree", "remove", "--force", "--force", "--", path],
                GIT_TIMEOUT,
                &self.whose,
            )
            .ok()?;
        } else if !record.present
            && entry.strip_prefix(expected)?.starts_with("\0prunable ")
            && absent(&self.path)
        {
            git(
                &self.repo,
                &["worktree", "remove", "--force", "--", path],
                GIT_TIMEOUT,
                &self.whose,
            )
            .ok()?;
        }
        Some(())
    }
}

#[cfg(target_os = "linux")]
impl Drop for MainExport {
    fn drop(&mut self) {
        let _ = self.remove_clean();
    }
}

/// One check run on main-line content: the evidence, or the message when
/// the run itself was refused.
#[cfg(target_os = "linux")]
pub(crate) struct MainLineRow {
    pub name: String,
    pub argv: Vec<String>,
    pub evidence: Result<CheckRunEvidence, String>,
}

#[cfg(target_os = "linux")]
pub(crate) fn row_outcome(project: &str, row: &MainLineRow) -> &'static str {
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    let answer = match &row.evidence {
        Err(_) => CheckOutcome::CouldNotRun {
            reason: String::new(),
        },
        Ok(evidence) => check_outcome(project, evidence),
    };
    match answer {
        CheckOutcome::Passed => "passed",
        CheckOutcome::Failed { .. } => "failed",
        CheckOutcome::Unfinished { .. } => "unfinished",
        CheckOutcome::CouldNotRun { .. } => "unavailable",
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn row_detail(row: &MainLineRow, project: &str) -> String {
    match &row.evidence {
        Err(message) => message.clone(),
        Ok(evidence) => evidence_detail(evidence, project),
    }
}

/// What happened, in one line: the limit with its number and the
/// command that raises it, the spawn error, or the exit code. A pass
/// needs no line.
#[cfg(target_os = "linux")]
fn evidence_detail(evidence: &CheckRunEvidence, project: &str) -> String {
    use wefton_feature_ports::required_checks::limit_words;
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    match check_outcome(project, evidence) {
        CheckOutcome::Passed => String::new(),
        CheckOutcome::Failed { code } => format!(
            "exit code {code} (the check ran without network) / 結束碼 {code}（檢查執行時無網路）"
        ),
        CheckOutcome::Unfinished {
            limit,
            value,
            unit,
            command,
        } => {
            let words = limit_words(&limit);
            format!(
                "could not finish: {} limit {value} {unit} reached; {command} / 無法完成：{}上限 {value} {unit}已達；{command}",
                words.0, words.1,
            )
        }
        CheckOutcome::CouldNotRun { reason } => {
            if reason.is_empty() {
                "could not run / 無法執行".to_owned()
            } else {
                reason
            }
        }
    }
}

/// Run checks with no seat on main-line content: the first-open trial and
/// `refresh` share this. The tree at `root` must hold main's content.
#[cfg(target_os = "linux")]
pub(crate) fn run_main_line_checks(
    bound: &Path,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    project: &str,
    actor: &str,
    root: &Path,
    checks: &[(String, CheckDefinition)],
    policy: &JsonValue,
) -> Result<Vec<MainLineRow>, WeftonError> {
    // A batch of checks with no seat: the project's worker limits bound
    // every run, like any batch check.
    let executor =
        crate::app_entry::n01_checks::compose_batch_executor(bound, state.clone(), project, actor)?;
    let mut rows = Vec::new();
    for (name, definition) in checks {
        // Like a report, a main-line run never runs a host check.
        if !definition.sandbox {
            rows.push(MainLineRow {
                name: name.clone(),
                argv: definition.argv.clone(),
                evidence: Err("check is not sandboxed".into()),
            });
            continue;
        }
        // The report path's rule: any stored `cargo` check runs with the
        // toolchain, like detection's, so refresh refuses nothing a report runs.
        let allowed_executables =
            wefton_review::check_plan::allowed_executables_for(&definition.argv);
        let request = RunChecksRequest {
            hidden: None,
            root: root.to_path_buf(),
            temp_parent: bound.join("tmp"),
            cwd: wefton_review::check_plan::check_workdir(root, policy, name)?,
            timeout_ms: definition.timeout_s * 1000,
            commands: vec![definition.clone()],
            log_dir: PathBuf::from("verify"),
            allowed_executables,
            sandbox_work_read_write: true,
            data_dir: None,
            project_id: Some(project.to_owned()),
            // The batch runs as the refresher, not as a seat: the
            // owner matches it to the batch leader, the books give it
            // the project's worker limits.
            space_id: actor.to_owned(),
            refs: Vec::new(),
            cancel_ref: None,
            // No report is involved: nothing is cancelled after one.
            cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::BeforeReport,
        };
        let argv = request.commands[0].argv.clone();
        match wefton_review::verify_exec::run_checks(&executor, &request) {
            Ok(ran) => {
                rows.extend(ran.into_iter().map(|row| MainLineRow {
                    name: name.clone(),
                    argv: argv.clone(),
                    evidence: Ok(row),
                }));
            }
            Err(error) => rows.push(MainLineRow {
                name: name.clone(),
                argv,
                evidence: Err(error.message.clone()),
            }),
        }
    }
    Ok(rows)
}

#[cfg(target_os = "linux")]
fn refresh_outcome(project: &str, row: &CheckRunEvidence) -> &'static str {
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    match check_outcome(project, row) {
        CheckOutcome::Passed => "passed",
        CheckOutcome::Failed { .. } => "failed",
        CheckOutcome::Unfinished { .. } => "unfinished",
        CheckOutcome::CouldNotRun { .. } => "unavailable",
    }
}

#[cfg(target_os = "linux")]
fn evidence_json(name: &str, argv: &[String], row: &CheckRunEvidence, project: &str) -> JsonValue {
    let limit = row.limit.as_ref().map_or(JsonValue::Null, |hit| {
        JsonValue::Object(BTreeMap::from([
            ("kind".into(), JsonValue::String(hit.kind.name().into())),
            (
                "value".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    hit.value,
                )),
            ),
            ("unit".into(), JsonValue::String(hit.kind.unit().into())),
            (
                "scope".into(),
                JsonValue::String(if hit.raise.own { "check" } else { "budget" }.into()),
            ),
            ("key".into(), JsonValue::String(hit.raise.key.into())),
            ("role".into(), JsonValue::String(hit.role.clone())),
        ]))
    });
    JsonValue::Object(BTreeMap::from([
        ("name".into(), JsonValue::String(name.into())),
        (
            "argv".into(),
            JsonValue::Array(argv.iter().cloned().map(JsonValue::String).collect()),
        ),
        (
            "outcome".into(),
            JsonValue::String(refresh_outcome(project, row).into()),
        ),
        (
            "exitCode".into(),
            row.exit_code.map_or(JsonValue::Null, |code| {
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(
                    i64::from(code),
                ))
            }),
        ),
        (
            "durationMs".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                row.duration_ms,
            )),
        ),
        ("logPath".into(), JsonValue::String(row.log_path.clone())),
        ("limit".into(), limit),
        (
            "detail".into(),
            JsonValue::String(evidence_detail(row, project)),
        ),
    ]))
}

#[cfg(target_os = "linux")]
fn unavailable_json(name: &str, argv: Vec<String>, message: String) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("name".into(), JsonValue::String(name.into())),
        (
            "argv".into(),
            JsonValue::Array(argv.into_iter().map(JsonValue::String).collect()),
        ),
        ("outcome".into(), JsonValue::String("unavailable".into())),
        ("exitCode".into(), JsonValue::Null),
        (
            "durationMs".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
        ),
        ("logPath".into(), JsonValue::String(String::new())),
        ("limit".into(), JsonValue::Null),
        ("detail".into(), JsonValue::String(message)),
    ]))
}

/// The one command that sets a project's checks, and the shared
/// sentences around it. The open answer, status and task create all name
/// these same words. They live in status, the one answer built where the
/// command module cannot be reached; this re-export keeps every caller.
pub(crate) use crate::app_entry::n01_status::{CHECKS_FILE_MINIMAL, set_command};
#[cfg(target_os = "linux")]
pub(crate) use crate::app_entry::n01_status::{definition_names, found_sentence, require_command};

#[cfg(target_os = "linux")]
fn trial_answer_row(project: &str, actor: &str, row: &MainLineRow, data: &Path) -> JsonValue {
    let outcome = row_outcome(project, row);
    let base = match &row.evidence {
        Ok(evidence) => evidence_json(&row.name, &row.argv, evidence, project),
        Err(message) => unavailable_json(&row.name, row.argv.clone(), message.clone()),
    };
    let JsonValue::Object(mut fields) = base else {
        return base;
    };
    fields.insert(
        "require".into(),
        if outcome == "passed" {
            JsonValue::Null
        } else {
            JsonValue::String(require_command(project, &row.name, Some(actor), data))
        },
    );
    JsonValue::Object(fields)
}

#[cfg(target_os = "linux")]
fn trial_record_row(row: &MainLineRow, now_ms: u64, project: &str) -> JsonValue {
    let (exit_code, duration_ms) = match &row.evidence {
        Ok(evidence) => (
            evidence.exit_code.map_or(JsonValue::Null, |code| {
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(
                    i64::from(code),
                ))
            }),
            evidence.duration_ms,
        ),
        Err(_) => (JsonValue::Null, 0),
    };
    JsonValue::Object(BTreeMap::from([
        (
            "outcome".into(),
            JsonValue::String(row_outcome(project, row).into()),
        ),
        ("exitCode".into(), exit_code),
        (
            "durationMs".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                duration_ms,
            )),
        ),
        ("detail".into(), JsonValue::String(row_detail(row, project))),
        (
            "atMs".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(now_ms)),
        ),
    ]))
}

/// Commit each result separately. A restart can resume at the first
/// unfinished check without rerunning any completed sibling.
#[cfg(target_os = "linux")]
fn save_trial(
    store: &dyn wefton_state_ports::store::StorePort,
    original: &wefton_state_ports::store::StoredRecord,
    actor: &str,
    rows: &[MainLineRow],
    commit: Option<&str>,
    data: &Path,
) -> Result<Vec<JsonValue>, WeftonError> {
    let project = original.id.as_str();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0);
    let mut answer = Vec::new();
    let mut record_rows = BTreeMap::new();
    for row in rows {
        let mut reply = trial_answer_row(project, actor, row, data);
        let mut record = trial_record_row(row, now_ms, project);
        if let Some(commit) = commit {
            if let JsonValue::Object(fields) = &mut record {
                fields.insert("main".into(), JsonValue::String(commit.into()));
            }
        } else {
            // Export failed before the check could run. Preserve the reason,
            // but leave the check pending even if the commit stays the same.
            for value in [&mut reply, &mut record] {
                if let JsonValue::Object(fields) = value {
                    fields.insert("outcome".into(), JsonValue::String("not_tried".into()));
                }
            }
        }
        answer.push(reply);
        record_rows.insert(row.name.clone(), record);
    }
    let durations: BTreeMap<&str, u64> = rows
        .iter()
        .filter_map(|row| match &row.evidence {
            Ok(evidence) if row_outcome(project, row) == "passed" => {
                Some((row.name.as_str(), evidence.duration_ms))
            }
            _ => None,
        })
        .collect();
    store.update(
        "projects",
        project,
        None,
        &mut |stored: &mut wefton_state_ports::store::StoredRecord| {
            let mut policy = stored
                .fields
                .get("policy")
                .cloned()
                .unwrap_or(JsonValue::Null);
            if stored.fields.get("checksSource") != Some(&JsonValue::String("detected".into()))
                || rows.iter().any(|row| {
                    let definition = |record: &wefton_state_ports::store::StoredRecord| {
                        wefton_feature_ports::required_checks::object(record.fields.get("policy")?)?
                            .get("sandbox_checks")
                            .and_then(wefton_feature_ports::required_checks::object)?
                            .get(&row.name)
                            .cloned()
                    };
                    definition(stored) != definition(original)
                })
            {
                return Err(failure(
                    ErrorCode::Conflict,
                    "trial_checks_changed",
                    "The check definitions changed during their trial.".into(),
                    "檢查定義在試跑期間已變更。".into(),
                ));
            }
            let JsonValue::Object(policy_map) = &mut policy else {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "trial_policy_missing",
                    format!("project '{project}' has no policy to trial against"),
                    format!("專案 '{project}' 沒有可供試跑的政策"),
                ));
            };
            // A pass stays required, with its measured time.
            if let Some(JsonValue::Object(definitions)) = policy_map.get_mut("sandbox_checks") {
                for (name, duration_ms) in &durations {
                    if let Some(JsonValue::Object(definition)) = definitions.get_mut(*name) {
                        definition.insert(
                            "measured_ms".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                *duration_ms,
                            )),
                        );
                    }
                }
            }
            // Apply each outcome to the current policy, including a
            // requirement made while this trial was running.
            let key = if policy_map.contains_key("requiredChecks") {
                "requiredChecks"
            } else {
                "required_checks"
            };
            let Some(JsonValue::Array(required)) = policy_map.get_mut(key) else {
                return Err(failure(
                    ErrorCode::Conflict,
                    "trial_checks_changed",
                    "The required checks changed during the trial.".into(),
                    "試跑期間必要檢查已變更。".into(),
                ));
            };
            for (name, result) in &mut record_rows {
                use wefton_feature_ports::required_checks::{object, string};
                let previous = stored
                    .fields
                    .get("checkTrials")
                    .and_then(object)
                    .and_then(|rows| rows.get(name))
                    .and_then(object);
                if let JsonValue::Object(row) = result {
                    if let Some(by) = previous.and_then(|old| old.get("requiredBy")) {
                        row.insert("requiredBy".into(), by.clone());
                    }
                    apply_trial_required(
                        required,
                        name,
                        string(row, "outcome"),
                        row.contains_key("requiredBy"),
                    );
                }
            }
            stored.fields.insert("policy".into(), policy);
            let mut trials = match stored.fields.remove("checkTrials") {
                Some(JsonValue::Object(trials)) => trials,
                _ => BTreeMap::new(),
            };
            trials.extend(record_rows.clone());
            stored
                .fields
                .insert("checkTrials".into(), JsonValue::Object(trials));
            stored.fields.remove("checkTrialReported");
            // This write moves the row version past the sealed
            // policy revision; re-seal one ahead for this bump,
            // or the next turn reads the policy as unconfirmed.
            stored.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    stored.version.saturating_add(1),
                )),
            );
            Ok(None)
        },
    )?;
    Ok(answer)
}

/// Only a completed failure or a missing prerequisite can make a
/// detected command optional. No deadline or interrupted export can.
#[cfg(target_os = "linux")]
fn apply_trial_required(
    required: &mut Vec<JsonValue>,
    name: &str,
    outcome: Option<&str>,
    explicit: bool,
) {
    let entry = JsonValue::String(name.into());
    if !explicit && matches!(outcome, Some("failed" | "unavailable")) {
        required.retain(|item| item != &entry);
    } else if !required.contains(&entry) {
        required.push(entry);
    }
}

#[cfg(target_os = "linux")]
fn trial_passed(trials: &JsonValue, name: &str) -> bool {
    matches!(trials, JsonValue::Object(trials) if matches!(trials.get(name), Some(JsonValue::Object(row)) if row.get("outcome") == Some(&JsonValue::String("passed".into()))))
}

/// Checks with a definition but no passed trial: failed, unfinished,
/// unavailable and never-tried are all "not tried yet", and the next
/// open tries them again.
#[cfg(target_os = "linux")]
pub(crate) fn untried_definitions(
    policy: &JsonValue,
    trials: &JsonValue,
) -> Vec<(String, CheckDefinition)> {
    let mut names = std::collections::BTreeSet::new();
    if let JsonValue::Object(policy) = policy {
        for key in ["checks", "sandbox_checks"] {
            if let Some(JsonValue::Object(definitions)) = policy.get(key) {
                names.extend(definitions.keys().cloned());
            }
        }
    }
    names
        .into_iter()
        .filter(|name| !trial_passed(trials, name))
        .filter_map(|name| {
            wefton_review::verify_checks::check_definition_of(policy, &name)
                .map(|definition| (name, definition))
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub(crate) fn pending_rows(policy: &JsonValue) -> Vec<JsonValue> {
    wefton_feature_ports::required_checks::configured(policy)
        .into_iter()
        .take(20)
        .map(|name| {
            JsonValue::Object(BTreeMap::from([
                ("name".into(), JsonValue::String(name.into())),
                ("outcome".into(), JsonValue::String("not_tried".into())),
                (
                    "detail".into(),
                    JsonValue::String(
                        wefton_cli::ui_text::pick(
                            "Not tried yet. Required on delivery.",
                            "尚未試跑。交付時必須執行。",
                        )
                        .into(),
                    ),
                ),
            ]))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn trial_notice(
    record: &wefton_state_ports::store::StoredRecord,
    actor: Option<&str>,
    data: &Path,
) -> Vec<JsonValue> {
    let Some(JsonValue::Object(rows)) = record.fields.get("checkTrials") else {
        return Vec::new();
    };
    let policy = record.fields.get("policy").unwrap_or(&JsonValue::Null);
    rows.iter()
        .filter_map(|(name, row)| {
            let JsonValue::Object(row) = row else {
                return None;
            };
            let mut row = row.clone();
            let name_field = JsonValue::String(name.clone());
            row.insert("name".into(), name_field);
            if let Ok(cwd) = wefton_review::check_plan::check_definition_cwd(policy, name)
                && cwd != "."
            {
                row.insert("cwd".into(), JsonValue::String(cwd));
            }
            if let Some(definition) =
                wefton_review::verify_checks::check_definition_of(policy, name)
            {
                row.insert(
                    "argv".into(),
                    JsonValue::Array(definition.argv.into_iter().map(JsonValue::String).collect()),
                );
            }
            if !wefton_feature_ports::required_checks::configured(policy).contains(&name.as_str()) {
                row.insert(
                    "require".into(),
                    JsonValue::String(require_command(&record.id, name, actor, data)),
                );
            }
            Some(JsonValue::Object(row))
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub(crate) fn take_trial_notice(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    record: Option<&wefton_state_ports::store::StoredRecord>,
    actor: &str,
    data: &Path,
) -> Result<Vec<JsonValue>, WeftonError> {
    let Some(record) = record else {
        return Ok(Vec::new());
    };
    use wefton_feature_ports::required_checks::{object, string};
    let pending = if string(&record.fields, "checksSource") == Some("detected") {
        let trials = record.fields.get("checkTrials").and_then(object);
        pending_rows(record.fields.get("policy").unwrap_or(&JsonValue::Null))
            .into_iter()
            .filter(|row| {
                object(row)
                    .and_then(|row| string(row, "name"))
                    .is_some_and(|name| trials.is_none_or(|rows| !rows.contains_key(name)))
            })
            .collect()
    } else {
        Vec::new()
    };
    if record.fields.contains_key("checkTrialReported") {
        return Ok(pending);
    }
    let mut rows = trial_notice(record, Some(actor), data);
    if rows.is_empty() {
        return Ok(pending);
    }
    rows.extend(pending);
    match store.update("projects", project, Some(record.version), &mut |row| {
        row.fields
            .insert("checkTrialReported".into(), JsonValue::Bool(true));
        let previous = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            row.version,
        ));
        if row.fields.get("policyRevision") == Some(&previous) {
            row.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    row.version.saturating_add(1),
                )),
            );
        }
        Ok(None)
    }) {
        Ok(_) => Ok(rows),
        Err(error) if error.code == ErrorCode::Conflict => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn schedule_trial(data: &Path, project: &str) {
    let actor = crate::runner_command::RUNNER_ACTOR;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};

    let result = (|| {
        let data_dir = data.canonicalize().map_err(io_failure)?;
        let exe =
            wefton_isolation_backends::self_executable::self_executable().map_err(io_failure)?;
        let environment: wefton_contracts::child_env::ChildEnvironment = [
            "PATH",
            "HOME",
            "XDG_RUNTIME_DIR",
            "RUSTUP_HOME",
            "RUSTUP_TOOLCHAIN",
            "CARGO_HOME",
            "WEFTON_LANG",
        ]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?)))
        .collect();
        #[cfg(debug_assertions)]
        let environment = {
            let mut environment = environment;
            if let Ok(tools) = std::env::var("WEFTON_TEST_CHECK_TOOLS") {
                environment.insert("WEFTON_TEST_CHECK_TOOLS".into(), tools);
            }
            environment
        };
        let mut controls = SpawnControls::none();
        controls.stdio_null = true;
        let request = ProcessSpawnRequest {
            controls,
            command: exe.to_string_lossy().into_owned(),
            argv: [
                "project",
                "checks",
                "__trial",
                "--project",
                project,
                "--actor",
                actor,
                "--data-dir",
                &data_dir.to_string_lossy(),
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            cwd: data_dir,
            environment,
            deadline: PlatformDeadline {
                operation_id: "project-check-trial".into(),
                phase: "spawn".into(),
                remaining_ms: 1_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        wefton_process::tree_supervision::native_tree_supervisor(false).spawn_detached(&request)
    })();
    if let Err(error) = result {
        wefton_foundation::eprintln_clean!(
            "Check trial could not start: {} / 無法啟動檢查試跑。",
            error.message
        );
    }
}

#[cfg(target_os = "linux")]
// gitrepo-reviewed: trial
fn trial(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_CHECKS_SHOW,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(USAGE));
    }
    let project = flags.project_required(context)?;
    let actor = flags.actor(context)?;
    let rows = with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the
        // actor, turned into the id here, before the gate and every
        // write below see it.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let (state, execution) = inputs_of(set)?;
        let store = project_store_of(state, handles, execution)?;
        leader_or_human(&store, &project, &actor, "project checks trial")?;
        let project_store = state.state.project_store(&project)?;
        let _held = match discovery::lock(project_store) {
            Ok(held) => held,
            Err(error)
                if error.details.get("reason")
                    == Some(&JsonValue::String("lock_timeout".into())) =>
            {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let Some(record) = state.state.store().get("projects", &project)? else {
            return Ok(Vec::new());
        };
        if record.fields.get("checksSource") != Some(&JsonValue::String("detected".into())) {
            return Ok(Vec::new());
        }
        let policy = record.fields.get("policy").unwrap_or(&JsonValue::Null);
        let Some(JsonValue::String(repo)) = record.fields.get("repo") else {
            return Ok(Vec::new());
        };
        let repo = Path::new(repo);
        let bound = state.state.filesystem().bound_data_root()?;
        // Resolve the selected main under the trial lock. A missing ref
        // cannot establish a new trial or invalidate any existing result.
        let main = crate::project_main::resolve_in_repo_with_repair(&record, repo, Some(&bound))?;
        let commit = main.oid.as_str();
        let detected = discovery::pending(&record, Some(commit));
        // Nothing untried: the durable trial rows stand in the answers
        // already. Discovery never sends a notice.
        if detected.is_empty() {
            return Ok(Vec::new());
        }
        let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&record.fields);
        let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, repo)
            .with_reopen_command(crate::project_main::project_reopen_command(
                &record, repo, &bound,
            ));
        let export = match export_commit(&bound, &project, repo, commit, &whose, EXPORT_TIMEOUT) {
            Ok(export) => export,
            Err(error) => {
                let rows = detected
                    .iter()
                    .map(|(name, definition)| MainLineRow {
                        name: name.clone(),
                        argv: definition.argv.clone(),
                        evidence: Err(error.message.clone()),
                    })
                    .collect::<Vec<_>>();
                return save_trial(state.state.store(), &record, &actor, &rows, None, &bound);
            }
        };
        let mut answer = Vec::new();
        for check in &detected {
            let mut rows = run_main_line_checks(
                &bound,
                state.state.clone(),
                &project,
                &actor,
                export.path(),
                std::slice::from_ref(check),
                policy,
            )
            .unwrap_or_else(|error| {
                vec![MainLineRow {
                    name: check.0.clone(),
                    argv: check.1.argv.clone(),
                    evidence: Err(error.message),
                }]
            });
            for row in &mut rows {
                if let Ok(evidence) = &mut row.evidence {
                    wefton_review::verify_checks::acceptance::classify_prerequisite(
                        evidence, &project,
                    );
                }
            }
            answer.extend(save_trial(
                state.state.store(),
                &record,
                &actor,
                &rows,
                Some(commit),
                &bound,
            )?);
            if let Some(current) = state.state.store().get("projects", &project)?
                && current.fields.get("checksSource") != record.fields.get("checksSource")
            {
                break;
            }
        }
        Ok(answer)
    })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&JsonValue::Array(rows))
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

fn project_store_of(
    state: &wefton_state_ports::compose::StateInputs,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
) -> Result<wefton_projects::project_store::ProjectStore, WeftonError> {
    use crate::n01_commands::shared::agents_of;
    let mut env = execution.child_environment.clone();
    env.retain(|key, _| !key.starts_with("GIT_"));
    Ok(wefton_projects::project_store::project_store(
        state.state.clone(),
        agents_of(handles)?,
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
                env,
                PLATFORM.to_owned(),
                execution.git_run.clone(),
            ),
        ),
    ))
}

fn leader_or_human(
    store: &wefton_projects::project_store::ProjectStore,
    project: &str,
    actor: &str,
    action: &str,
) -> Result<(), WeftonError> {
    if wefton_projects::project_gate::leader_or_human(store, actor, Some(project), None) {
        return Ok(());
    }
    Err(failure(
        ErrorCode::Forbidden,
        "checks_actor_refused",
        format!("{action} requires the leader or a human; '{actor}' is neither"),
        format!("{action} 需要領導者或人類；'{actor}' 兩者皆非"),
    ))
}

#[cfg(target_os = "linux")]
fn refresh(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_CHECKS_REFRESH,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(USAGE));
    }
    let project = flags.project_required(context)?;
    let only = flags.value("check").map(str::to_owned);
    let actor = flags.actor(context)?;
    if let Some(name) = only.as_deref()
        && (name.is_empty() || name.len() > 40)
    {
        return Err(usage(USAGE));
    }

    with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the
        // actor, turned into the id here, before the gate and every
        // write below see it.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let (state, execution) = inputs_of(set)?;
        let store = project_store_of(state, handles, execution)?;
        leader_or_human(&store, &project, &actor, "project checks refresh")?;
        let bound = state.state.filesystem().bound_data_root()?;
        let record = state
            .state
            .store()
            .get("projects", &project)?
            .ok_or_else(|| {
                failure(
                    ErrorCode::NotFound,
                    "refresh_project_missing",
                    format!("project '{project}' does not exist"),
                    format!("專案 '{project}' 不存在"),
                )
            })?;
        let repo = record
            .fields
            .get("repo")
            .and_then(|value| match value {
                JsonValue::String(repo) => Some(PathBuf::from(repo)),
                _ => None,
            })
            .unwrap_or_default();
        let empty = JsonValue::Null;
        let policy = record.fields.get("policy").unwrap_or(&empty);
        let mut names: Vec<String> =
            wefton_feature_ports::required_checks::names(policy, &BTreeMap::new())
                .into_iter()
                .map(str::to_owned)
                .collect();
        if let Some(name) = only.as_deref() {
            if !names.iter().any(|item| item == name) {
                return Err(failure(
                    ErrorCode::NotFound,
                    "refresh_check_missing",
                    format!("project '{project}' has no required check '{name}'"),
                    format!("專案 '{project}' 沒有必要檢查 '{name}'"),
                ));
            }
            names = vec![name.to_owned()];
        }
        let (_export, resolved_main) = export_main(&bound, &record, &repo)?;
        let main = resolved_main.oid;
        let main_branch = resolved_main.branch;
        let export_dir = _export.path().to_path_buf();
        let mut detected = Vec::new();
        let mut rows = Vec::new();
        for name in &names {
            let Some(definition) = wefton_review::verify_checks::check_definition_of(policy, name)
            else {
                rows.push(unavailable_json(
                    name,
                    Vec::new(),
                    format!("Check '{name}' has no command in the project policy / 專案政策未指定檢查「{name}」的指令"),
                ));
                continue;
            };
            detected.push((name.clone(), definition));
        }
        for row in run_main_line_checks(
            &bound,
            state.state.clone(),
            &project,
            &actor,
            &export_dir,
            &detected,
            policy,
        )? {
            match row.evidence {
                Ok(evidence) => rows.push(evidence_json(&row.name, &row.argv, &evidence, &project)),
                Err(message) => rows.push(unavailable_json(&row.name, row.argv, message)),
            }
        }
        let summary = JsonValue::Object(BTreeMap::from([
            ("project".into(), JsonValue::String(project.clone())),
            ("main".into(), JsonValue::String(main)),
            ("refreshedBy".into(), JsonValue::String(actor)),
            ("checks".into(), JsonValue::Array(rows)),
        ]));
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(&summary)
        )
        .map_err(io_failure)?;
        let passed = match &summary {
            JsonValue::Object(fields) => match fields.get("checks") {
                Some(JsonValue::Array(checks)) => checks.iter().all(|row| match row {
                    JsonValue::Object(row) => {
                        row.get("outcome") == Some(&JsonValue::String("passed".into()))
                    }
                    _ => false,
                }),
                _ => false,
            },
            _ => false,
        };
        if passed {
            return Ok(ExitCode::Success);
        }
        let zh = wefton_feature_ports::main_ref::zh_branch(&main_branch);
        Err(failure(
            ErrorCode::Conflict,
            "checks_refresh_failed",
            format!("project '{project}' has checks that did not pass on {main_branch}"),
            format!("專案 '{project}' 有檢查在{zh}上未通過"),
        ))
    })
}

/// Require one trialed check: the person's word that makes it required.
/// Only a human or the leader says it; the worker's own change never can.
fn require(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_CHECKS_REQUIRE,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(USAGE));
    }
    let project = flags.project_required(context)?;
    let name = flags
        .value("check")
        .filter(|name| !name.is_empty() && name.len() <= 40)
        .ok_or_else(|| usage(USAGE))?;
    let actor = flags.actor(context)?;

    let summary = with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the
        // actor, turned into the id here, before the gate and every
        // write below see it.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let (state, execution) = inputs_of(set)?;
        let store = project_store_of(state, handles, execution)?;
        leader_or_human(&store, &project, &actor, "project checks require")?;
        let record = state
            .state
            .store()
            .get("projects", &project)?
            .ok_or_else(|| {
                failure(
                    ErrorCode::NotFound,
                    "require_project_missing",
                    format!("project '{project}' does not exist"),
                    format!("專案 '{project}' 不存在"),
                )
            })?;
        let empty = JsonValue::Null;
        let policy = record.fields.get("policy").unwrap_or(&empty);
        let defined = ["checks", "sandbox_checks"].iter().any(|key| match policy {
            JsonValue::Object(policy) => matches!(
                policy.get(*key),
                Some(JsonValue::Object(definitions)) if definitions.contains_key(name)
            ),
            _ => false,
        });
        if !defined {
            return Err(failure(
                ErrorCode::NotFound,
                "require_check_missing",
                format!("project '{project}' defines no check '{name}'"),
                format!("專案 '{project}' 未定義檢查 '{name}'"),
            ));
        }
        let updated =
            wefton_projects::project_store::require_project_check(&store, &actor, &project, name)?;
        let required = wefton_feature_ports::required_checks::configured(&updated.policy);
        Ok(JsonValue::Object(BTreeMap::from([
            ("project".into(), JsonValue::String(project.clone())),
            ("check".into(), JsonValue::String(name.to_owned())),
            (
                "requiredChecks".into(),
                JsonValue::Array(
                    required
                        .into_iter()
                        .map(|name| JsonValue::String(name.to_owned()))
                        .collect(),
                ),
            ),
        ])))
    })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&summary)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

/// Replace the sandbox check definitions from a file: the person's own
/// choice, so every named check is required at once, with no trial. A
/// trial row survives only for a check whose definition did not change.
fn set(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_CHECKS_SET,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(USAGE));
    }
    let project = flags.project_required(context)?;
    let file = flags
        .value("file")
        .filter(|path| !path.is_empty())
        .ok_or_else(|| usage(USAGE))?;
    let file = crate::context_defaults::translate_cli_path(file)?;
    let actor = flags.actor(context)?;
    // Validated first, on a scratch policy: the file's checks must be
    // runnable sandbox checks before anything is stored.
    let mut scratch = JsonValue::Object(BTreeMap::new());
    if let Err(error) =
        crate::app_entry::n01_project::add_required_checks(&mut scratch, Path::new(&file))
    {
        // The printed command names a file that does not exist yet: say
        // so first, with the shortest content that works, then the read
        // detail. Anything else (bad JSON, bad checks) keeps its error.
        if !Path::new(&file).exists() {
            let detail = error.message.clone();
            return Err(failure(
                ErrorCode::InvalidInput,
                "checks_file_missing",
                format!(
                    "write {file} first, e.g. {minimal} (see docs/checks.md), then run this command again: {detail}",
                    minimal = CHECKS_FILE_MINIMAL,
                ),
                format!(
                    "請先寫入 {file}，例如 {minimal}（見 docs/checks.zh-TW.md），再重新執行此指令：{detail}",
                    minimal = CHECKS_FILE_MINIMAL,
                ),
            ));
        }
        return Err(error);
    }
    let JsonValue::Object(scratch) = &scratch else {
        return Err(usage(USAGE));
    };
    let sandbox_checks = scratch
        .get("sandbox_checks")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let names: Vec<String> =
        wefton_feature_ports::required_checks::configured(&JsonValue::Object(scratch.clone()))
            .into_iter()
            .map(str::to_owned)
            .collect();

    let summary = with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the
        // actor, turned into the id here, before the gate and every
        // write below see it.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let (state, execution) = inputs_of(set)?;
        let store = project_store_of(state, handles, execution)?;
        leader_or_human(&store, &project, &actor, "project checks set")?;
        let updated = wefton_projects::project_store::set_project_checks(
            &store,
            &wefton_projects::project_store::ChecksSetRequest {
                actor: actor.clone(),
                project_id: project.clone(),
                checks: None,
                sandbox_checks: Some(sandbox_checks),
                required_checks: Some(names),
            },
        )?;
        let required = wefton_feature_ports::required_checks::configured(&updated.policy);
        Ok(JsonValue::Object(BTreeMap::from([
            ("project".into(), JsonValue::String(project.clone())),
            ("checksSource".into(), JsonValue::String("file".into())),
            (
                "requiredChecks".into(),
                JsonValue::Array(
                    required
                        .into_iter()
                        .map(|name| JsonValue::String(name.to_owned()))
                        .collect(),
                ),
            ),
        ])))
    })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&summary)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

/// Show the required checks with their definitions: the command, the
/// limits, the measured time, and the last trial outcome. Read-only: any
/// actor may look.
fn show(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(3..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::PROJECT_CHECKS_SHOW,
    )?;
    if !flags.words.is_empty() {
        return Err(usage(USAGE));
    }
    let project = flags.project_required(context)?;
    let summary = with_services(context, Some(&project), |set, handles| {
        #[cfg(not(target_os = "linux"))]
        let _ = &handles;
        let (state, _execution) = inputs_of(set)?;
        let record = state
            .state
            .store()
            .get("projects", &project)?
            .ok_or_else(|| {
                failure(
                    ErrorCode::NotFound,
                    "show_project_missing",
                    format!("project '{project}' does not exist"),
                    format!("專案 '{project}' 不存在"),
                )
            })?;
        let empty = JsonValue::Null;
        let policy = record.fields.get("policy").unwrap_or(&empty);
        let required = wefton_feature_ports::required_checks::configured(policy);
        let mut checks = BTreeMap::new();
        for name in &required {
            checks.insert((*name).to_owned(), show_row(policy, &record, name));
        }
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut fields = BTreeMap::from([
            ("project".into(), JsonValue::String(project.clone())),
            (
                "requiredChecks".into(),
                JsonValue::Array(
                    required
                        .into_iter()
                        .map(|name| JsonValue::String(name.to_owned()))
                        .collect(),
                ),
            ),
            ("checks".into(), JsonValue::Object(checks)),
        ]);
        #[cfg(target_os = "linux")]
        if record.fields.contains_key("checkTrials") {
            // One word for one thing: the printed trial command carries
            // the id, so it pastes bound and unbound alike.
            let display = flags
                .value("actor")
                .or(context.actor.as_deref())
                .map(|actor| canonical_actor_of(handles, actor, Some(&project)));
            fields.insert(
                "checksTrial".into(),
                JsonValue::Array(trial_notice(&record, display.as_deref(), &context.data_dir)),
            );
        }
        Ok(JsonValue::Object(fields))
    })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&summary)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

/// One required check, as the runner sees it: a missing definition shows
/// nulls, so the leader sees what must be fixed.
fn show_row(
    policy: &JsonValue,
    record: &wefton_state_ports::store::StoredRecord,
    name: &str,
) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    let trial = match record.fields.get("checkTrials") {
        Some(JsonValue::Object(trials)) => match trials.get(name) {
            Some(JsonValue::Object(row)) => row.get("outcome").cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        },
        _ => JsonValue::Null,
    };
    // The trial's one-line detail: for an unfinished trial it names the
    // limit and the command that raises it.
    let trial_detail = match record.fields.get("checkTrials") {
        Some(JsonValue::Object(trials)) => match trials.get(name) {
            Some(JsonValue::Object(row)) => row.get("detail").cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        },
        _ => JsonValue::Null,
    };
    #[cfg(target_os = "linux")]
    let trial = if trial == JsonValue::Null
        && wefton_feature_ports::required_checks::string(&record.fields, "checksSource")
            == Some("detected")
    {
        JsonValue::String("not_tried".into())
    } else {
        trial
    };
    let mut fields = BTreeMap::from([
        ("trial".to_string(), trial),
        ("trialDetail".to_string(), trial_detail),
    ]);
    match wefton_review::verify_checks::check_definition_of(policy, name) {
        Some(definition) => {
            fields.insert(
                "argv".into(),
                JsonValue::Array(definition.argv.into_iter().map(JsonValue::String).collect()),
            );
            if let Ok(cwd) = wefton_review::check_plan::check_definition_cwd(policy, name)
                && cwd != "."
            {
                fields.insert("cwd".into(), JsonValue::String(cwd));
            }
            fields.insert(
                "wallS".into(),
                JsonValue::Number(JsonNumber::Unsigned(definition.limits.wall_s)),
            );
            fields.insert(
                "cpuS".into(),
                JsonValue::Number(JsonNumber::Unsigned(definition.limits.cpu_s)),
            );
            fields.insert(
                "memory".into(),
                definition
                    .limits
                    .memory
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "processes".into(),
                definition
                    .limits
                    .processes
                    .map(|count| JsonValue::Number(JsonNumber::Unsigned(count)))
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "write".into(),
                definition
                    .limits
                    .write
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            fields.insert(
                "measuredMs".into(),
                definition
                    .limits
                    .measured_ms
                    .map(|ms| JsonValue::Number(JsonNumber::Unsigned(ms)))
                    .unwrap_or(JsonValue::Null),
            );
        }
        None => {
            for key in [
                "argv",
                "wallS",
                "cpuS",
                "memory",
                "processes",
                "write",
                "measuredMs",
            ] {
                fields.insert(key.into(), JsonValue::Null);
            }
        }
    }
    JsonValue::Object(fields)
}

pub(crate) fn checks(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match argv.get(2).map(String::as_str) {
        #[cfg(target_os = "linux")]
        Some("refresh") => refresh(argv, context, out),
        #[cfg(target_os = "linux")]
        Some("__trial") => trial(argv, context, out),
        #[cfg(not(target_os = "linux"))]
        Some("refresh") => Err(failure(
            ErrorCode::Unsupported,
            "checks_refresh_linux_only",
            "project checks refresh runs the checks on main, which needs Linux".into(),
            "project checks refresh 會在主分支上執行檢查，需要 Linux".into(),
        )),
        Some("require") => require(argv, context, out),
        Some("set") => set(argv, context, out),
        Some("show") => show(argv, context, out),
        _ => Err(usage(USAGE)),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    #[test]
    fn trial_required_outcomes_preserve_overrides_and_siblings() {
        for outcome in ["not_tried", "unfinished", "passed", "failed", "unavailable"] {
            for explicit in [false, true] {
                let mut required = vec![text("other"), text("test")];
                for _ in 0..2 {
                    apply_trial_required(&mut required, "test", Some(outcome), explicit);
                }
                if !explicit && matches!(outcome, "failed" | "unavailable") {
                    assert_eq!(required, [text("other")]);
                } else {
                    assert_eq!(required, [text("other"), text("test")]);
                }
                apply_trial_required(&mut required, "test", Some("passed"), false);
                assert_eq!(required, [text("other"), text("test")]);
            }
        }
    }

    #[test]
    fn failed_check_detail_says_the_run_had_no_network() {
        let evidence = CheckRunEvidence {
            run_id: String::new(),
            name: "suite".into(),
            argv: vec!["sh".into()],
            exit_code: Some(1),
            timed_out: false,
            duration_ms: 7,
            log_path: "verify/x.log".into(),
            log_sha256: "abc".into(),
            spawn_error: None,
            isolation: wefton_review::verify_exec::CheckIsolation::Process,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            hidden: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit: None,
        };
        let detail = evidence_detail(&evidence, "proj");
        assert!(detail.contains("exit code 1"), "{detail}");
        assert!(
            detail.contains("without network") && detail.contains("無網路"),
            "{detail}"
        );
    }

    #[test]
    fn trial_required_first_open_drops_non_pass() {
        let mut required = vec![text("a"), text("b"), text("c")];
        apply_trial_required(&mut required, "a", Some("passed"), false);
        apply_trial_required(&mut required, "b", Some("failed"), false);
        apply_trial_required(&mut required, "d", Some("failed"), false);
        assert_eq!(required, [text("a"), text("c")]);
    }

    #[test]
    fn trial_required_retrial_adds_pass_and_keeps_person_word() {
        let mut required = vec![text("override"), text("legacy")];
        apply_trial_required(&mut required, "override", Some("failed"), true);
        apply_trial_required(&mut required, "legacy", Some("failed"), false);
        apply_trial_required(&mut required, "fixed", Some("passed"), false);
        assert_eq!(required, [text("override"), text("fixed")]);
    }

    #[test]
    fn untried_is_defined_but_never_passed() {
        let policy = JsonValue::Object(BTreeMap::from([(
            "sandbox_checks".into(),
            JsonValue::Object(BTreeMap::from([
                (
                    "passed".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![text("sh"), text("a.sh")]),
                    )])),
                ),
                (
                    "failed".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![text("sh"), text("b.sh")]),
                    )])),
                ),
                (
                    "broken".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::String("not-an-array".into()),
                    )])),
                ),
            ])),
        )]));
        let trials = JsonValue::Object(BTreeMap::from([(
            "passed".into(),
            JsonValue::Object(BTreeMap::from([("outcome".into(), text("passed"))])),
        )]));
        let untried: Vec<String> = untried_definitions(&policy, &trials)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(untried, vec!["failed".to_owned()]);
    }

    #[test]
    fn project_checks_require_command_carries_actor_and_quotes_values() {
        assert_eq!(
            require_command(
                "project name",
                "check name",
                Some("human:tester"),
                Path::new("data dir")
            ),
            "wefton project checks require --project 'project name' --check 'check name' --actor human:tester --data-dir 'data dir'"
        );
    }

    #[test]
    fn interrupted_trial_keeps_the_check_required_until_a_result() {
        let data = tempfile::tempdir().unwrap();
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.path().to_path_buf(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            });
        let policy = JsonValue::Object(BTreeMap::from([
            (
                "sandbox_checks".into(),
                JsonValue::Object(BTreeMap::from([(
                    "test".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![text("sh"), text("test.sh")]),
                    )])),
                )])),
            ),
            (
                "required_checks".into(),
                JsonValue::Array(vec![text("test")]),
            ),
        ]));

        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "p".into(),
                    fields: BTreeMap::from([
                        ("policy".into(), policy),
                        ("checksSource".into(), text("detected")),
                    ]),
                },
            )
            .unwrap();
        let original = store.get("projects", "p").unwrap().unwrap();
        let failed = MainLineRow {
            name: "test".into(),
            argv: vec!["sh".into(), "test.sh".into()],
            evidence: Err("trial never ran".into()),
        };
        let rows = save_trial(
            &store,
            &original,
            "human:tester",
            std::slice::from_ref(&failed),
            None,
            data.path(),
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        let JsonValue::Object(reply) = &rows[0] else {
            panic!("trial reply missing")
        };
        assert_eq!(reply.get("outcome"), Some(&text("not_tried")));
        assert_eq!(
            reply.get("require"),
            Some(&text(&require_command(
                "p",
                "test",
                Some("human:tester"),
                data.path()
            )))
        );
        let pending = store.get("projects", "p").unwrap().unwrap();
        let JsonValue::Object(policy) = &pending.fields["policy"] else {
            panic!("policy missing")
        };
        assert_eq!(
            policy.get("required_checks"),
            Some(&JsonValue::Array(vec![text("test")]))
        );
        let JsonValue::Object(trials) = &pending.fields["checkTrials"] else {
            panic!("trial missing")
        };
        let JsonValue::Object(test) = &trials["test"] else {
            panic!("test missing")
        };
        assert_eq!(test.get("outcome"), Some(&text("not_tried")));
        assert!(!test.contains_key("main"));
        assert_eq!(discovery::pending(&pending, Some("commit")).len(), 1);
        let rows = save_trial(
            &store,
            &pending,
            "human:tester",
            &[failed],
            Some("commit"),
            data.path(),
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        let JsonValue::Object(row) = &rows[0] else {
            panic!("row shape: {rows:?}");
        };
        assert_eq!(row.get("outcome"), Some(&text("unavailable")), "{rows:?}");
        assert!(
            matches!(row.get("require"), Some(JsonValue::String(require)) if require.contains("project checks require")),
            "{rows:?}"
        );
        let row = store.get("projects", "p").unwrap().unwrap();
        let JsonValue::Object(policy) = row.fields.get("policy").unwrap() else {
            panic!("policy lost");
        };
        assert_eq!(
            policy.get("required_checks"),
            Some(&JsonValue::Array(Vec::new()))
        );
        let JsonValue::Object(trials) = row.fields.get("checkTrials").unwrap() else {
            panic!("trials missing");
        };
        let Some(JsonValue::Object(test)) = trials.get("test") else {
            panic!("test trial missing");
        };
        assert_eq!(test.get("outcome"), Some(&text("unavailable")));
        assert_eq!(test.get("main"), Some(&text("commit")));
        assert!(discovery::pending(&row, Some("commit")).is_empty());
        assert_eq!(discovery::pending(&row, Some("next")).len(), 1);
    }

    #[test]
    fn unfinished_detail_names_the_limit_and_its_raise_command() {
        use wefton_execution_ports::isolation_backend::{CheckLimitKind, CheckLimitRaise};
        use wefton_review::verify_exec::{CheckIsolation, CheckLimitHit};
        let evidence = CheckRunEvidence {
            name: "test".into(),
            argv: vec!["sh".into()],
            exit_code: Some(137),
            timed_out: false,
            duration_ms: 1,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: CheckIsolation::Native,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            hidden: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit: Some(CheckLimitHit {
                kind: CheckLimitKind::Memory,
                value: 1024,
                raise: CheckLimitRaise {
                    own: false,
                    key: "memory",
                },
                role: "worker".into(),
            }),
        };
        let detail = evidence_detail(&evidence, "blog");
        assert!(detail.contains("could not finish"), "{detail}");
        assert!(
            detail.contains("memory limit 1024 bytes reached"),
            "{detail}"
        );
        assert!(
            detail.contains("wefton project limits set 'memory.worker=<size>' --project blog"),
            "{detail}"
        );
        assert!(detail.contains("記憶體上限 1024 bytes已達"), "{detail}");
    }

    #[cfg(target_os = "linux")]
    fn git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[cfg(target_os = "linux")]
    fn export_fixture(root: &Path) -> (PathBuf, String, wefton_foundation::git_repo::GitRepo) {
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("one"), b"one\n").unwrap();
        std::fs::write(repo.join("two"), b"two\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "base"]);
        let tip = git(&repo, &["rev-parse", "HEAD"]);
        let verified = wefton_foundation::git_repo::VerifiedGitFolder::legacy_dir(&repo).unwrap();
        let who = wefton_foundation::git_repo::GitRepo::project_or_made(Some(&verified));
        (repo, tip, who)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn export_large_repository_checks_out_and_removes_200000_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, _, who) = export_fixture(&root);
        // Reuse one tree object so only the export materializes the files.
        let tree = |rows: String| {
            let output = wefton_process::worktree_git::run_git_with_timeout(
                &repo,
                &["mktree".into()],
                &Default::default(),
                Some(rows.as_bytes()),
                GIT_TIMEOUT,
                &who,
            )
            .unwrap();
            String::from_utf8(output).unwrap().trim().to_owned()
        };
        let blob = git(&repo, &["hash-object", "-w", "--stdin"]);
        let files = tree(
            (0..1000)
                .map(|i| format!("100644 blob {blob}\tf{i}\n"))
                .collect(),
        );
        let directories = tree(
            (0..200)
                .map(|i| format!("040000 tree {files}\td{i}\n"))
                .collect(),
        );
        let tip = git(&repo, &["commit-tree", &directories, "-m", "large"]);
        let list = || git(&repo, &["worktree", "list", "--porcelain"]);
        let before = list();
        let export = export_commit(&root, "project", &repo, &tip, &who, EXPORT_TIMEOUT).unwrap();
        assert!(export.path().join("d0/f0").is_file());
        assert!(export.path().join("d199/f999").is_file());
        assert!(!list().contains("locked"));
        drop(export);
        assert_eq!(list(), before);
        assert!(root.join("tmp").read_dir().unwrap().next().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn export_recovers_interrupted_registration_and_retries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, tip, who) = export_fixture(&root);
        let list = || git(&repo, &["worktree", "list", "--porcelain"]);
        let before = list();
        let reserve = || reserve_export(&root, "project", &repo, &tip, &who).unwrap();
        let timed = reserve();
        assert!(timed.register(&tip, Duration::ZERO).is_err());
        drop(timed);
        assert_eq!(list(), before);
        assert!(root.join("tmp").read_dir().unwrap().next().is_none());

        // Git created its initializing lock but has no back link yet.
        let early = reserve();
        let pending = early.owned().unwrap();
        std::fs::create_dir_all(&pending.admin).unwrap();
        std::fs::write(pending.admin.join("locked"), b"initializing").unwrap();
        early.held.unlock().unwrap();

        // Reproduce the state inside add, after the two links and the
        // initializing lock, but before Git commits HEAD or returns.
        let dead = reserve();
        assert!(!pending.admin.exists() && !early.path().exists() && !pending.lock.exists());
        let record = dead.owned().unwrap();
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "--detach",
                "--lock",
                "--reason=initializing",
                dead.path().to_str().unwrap(),
                &tip,
            ],
        );
        std::fs::remove_file(record.admin.join("HEAD")).unwrap();
        assert!(list().contains("locked initializing"));
        dead.held.unlock().unwrap();
        let retry = export_commit(&root, "project", &repo, &tip, &who, EXPORT_TIMEOUT).unwrap();
        assert!(
            !record.admin.exists(),
            "Git registration survived: {}",
            list()
        );
        assert!(!dead.path().exists());
        assert!(!record.lock.exists());
        assert_eq!(std::fs::read(retry.path().join("two")).unwrap(), b"two\n");
        drop(retry);
        assert_eq!(list(), before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn export_sweeps_half_checkout_beside_a_live_export() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, tip, who) = export_fixture(&root);
        let list = || git(&repo, &["worktree", "list", "--porcelain"]);
        let before = list();
        let live = export_commit(&root, "project", &repo, &tip, &who, EXPORT_TIMEOUT).unwrap();
        let with_live = list();
        let dead = reserve_export(&root, "project", &repo, &tip, &who).unwrap();
        dead.register(&tip, GIT_TIMEOUT).unwrap();
        let record = dead.owned().unwrap();
        assert!(!dead.path().join("one").exists());
        assert!(!list().contains("locked"));
        // A killed checkout has written part of the tree, but Git has
        // not yet renamed index.lock into place.
        std::fs::write(record.admin.join("index.lock"), b"").unwrap();
        std::fs::write(dead.path().join("one"), b"o").unwrap();
        let extra = dead.path().join("notes");
        std::fs::write(&extra, b"mine").unwrap();
        std::fs::write(repo.join(".git/info/exclude"), b"notes\n").unwrap();
        dead.held.unlock().unwrap();
        let sweep = || sweep_dead_main_exports(&root.join("tmp"), "project", &repo, &who);
        let moved = root.join("moved");
        std::fs::rename(dead.path(), &moved).unwrap();
        std::fs::create_dir(dead.path()).unwrap();
        std::fs::copy(moved.join(".git"), dead.path().join(".git")).unwrap();
        sweep();
        assert!(dead.path().join(".git").is_file() && record.admin.is_dir());
        std::fs::remove_file(dead.path().join(".git")).unwrap();
        std::fs::remove_dir(dead.path()).unwrap();
        std::fs::rename(moved, dead.path()).unwrap();
        sweep();
        assert_eq!(std::fs::read(&extra).unwrap(), b"mine");
        std::fs::remove_file(extra).unwrap();
        sweep();
        assert_eq!(list(), with_live);
        assert!(!dead.path().exists() && !record.lock.exists() && !record.admin.exists());
        assert_eq!(std::fs::read(live.path().join("two")).unwrap(), b"two\n");
        drop(live);
        assert_eq!(list(), before);
        assert!(root.join("tmp").read_dir().unwrap().next().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn export_sweep_finishes_a_removal_after_the_directory_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, tip, who) = export_fixture(&root);
        let dead = export_commit(&root, "project", &repo, &tip, &who, EXPORT_TIMEOUT).unwrap();
        let record = dead.owned().unwrap();
        std::fs::remove_dir_all(dead.path()).unwrap();
        dead.held.unlock().unwrap();
        sweep_dead_main_exports(&root.join("tmp"), "project", &repo, &who);
        assert!(!record.admin.exists() && !record.lock.exists());
    }

    /// R8 checks: the project is a linked worktree, and the main-branch export still works.
    #[cfg(target_os = "linux")]
    #[test]
    // gitrepo-reviewed: export_main_on_a_linked_worktree_project
    fn export_main_on_a_linked_worktree_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("file.txt"), "v\n").unwrap();
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-qm", "base"]);
        let linked = root.join("linked");
        git(
            &main,
            &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");
        let bound = root.join("bound");
        std::fs::create_dir(&bound).unwrap();
        // The row the person's open would have stored for this linked worktree.
        let common = main.join(".git").canonicalize().unwrap();
        let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
        let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
        let row = wefton_state_ports::store::StoredRecord {
            id: "project".into(),
            version: 1,
            fields: [
                (
                    "repo".to_string(),
                    JsonValue::String(linked.to_string_lossy().into_owned()),
                ),
                (
                    wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.to_string(),
                    stored.json(),
                ),
            ]
            .into(),
        };
        // Force checkout to time out after registration. No locked or
        // prunable entry may survive, and the same checkout must retry.
        let who = wefton_foundation::git_repo::GitRepo::project_record(&stored);
        let before = git(&main, &["worktree", "list", "--porcelain"]);
        let tip = git(&linked, &["rev-parse", "refs/heads/main"]);
        assert!(export_commit(&bound, "project", &linked, &tip, &who, Duration::ZERO).is_err());
        assert_eq!(git(&main, &["worktree", "list", "--porcelain"]), before);
        assert!(
            std::fs::read_dir(bound.join("tmp"))
                .unwrap()
                .next()
                .is_none()
        );
        let (export, resolved) = export_main(&bound, &row, &linked).unwrap();
        assert_eq!(
            resolved.oid,
            git(&linked, &["rev-parse", "refs/heads/main"])
        );
        let tmp = bound.join("tmp");
        let sweep = |project| sweep_dead_main_exports(&tmp, project, &linked, &export.whose);
        assert_eq!(
            std::fs::read(export.path().join("file.txt")).unwrap(),
            b"v\n"
        );
        let lock = export.owned().unwrap().lock;
        sweep("project");
        assert!(
            export.path().is_dir(),
            "the live lock protects the checkout"
        );
        export.held.unlock().unwrap();
        sweep("other");
        assert!(
            export.path().is_dir(),
            "even the same repo needs the same project"
        );
        let saved = lock.with_extension("saved");
        std::fs::rename(&lock, &saved).unwrap();
        sweep("project");
        assert!(export.path().is_dir(), "a missing lock is not proof");
        std::fs::copy(&saved, &lock).unwrap();
        sweep("project");
        assert!(
            export.path().is_dir(),
            "a copied record cannot authorize removal"
        );
        std::fs::rename(saved, &lock).unwrap();
        let extra = export.path().join("unsaved");
        std::fs::write(&extra, b"mine").unwrap();
        std::fs::write(main.join(".git/info/exclude"), b"unsaved\n").unwrap();
        sweep("project");
        assert_eq!(std::fs::read(&extra).unwrap(), b"mine");
        std::fs::remove_file(extra).unwrap();
        git(
            &main,
            &[
                "worktree",
                "lock",
                "--reason=initializing",
                export.path().to_str().unwrap(),
            ],
        );
        sweep("project");
        assert!(export.path().is_dir(), "Git's refusal must stand");
        git(
            &main,
            &["worktree", "unlock", export.path().to_str().unwrap()],
        );
        sweep("project");
        assert!(
            !export.path().exists(),
            "a clean abandoned checkout is swept"
        );
        assert!(!lock.exists());
        let (fresh, _) = export_main(&bound, &row, &linked).unwrap();
        let path = fresh.path.clone();
        drop(fresh);
        assert!(!path.exists(), "normal drop removes its clean checkout");
        drop(export);
        assert_eq!(git(&main, &["worktree", "list", "--porcelain"]), before);
    }
}
