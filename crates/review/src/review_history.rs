use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, FilesystemPort, OwnedEntry,
};

mod fingerprint;
pub use fingerprint::{artifact_fingerprint, fingerprint_matches};

type Res<T> = Result<T, WeftonError>;

fn fail(code: ErrorCode, message: impl Into<String>) -> WeftonError {
    wefton_error(
        code,
        &message.into(),
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentRule {
    SnapshotContent,
    ReviewedPathsChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedContent {
    pub rule: crate::review_history::ContentRule,
    pub reviewed_commit: String,
    pub changed: bool,
}

#[derive(Clone)]
pub struct ReviewHistory {
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
}

pub fn review_history(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
) -> crate::review_history::ReviewHistory {
    ReviewHistory {
        process,
        filesystem,
    }
}

pub fn reconstruction_git_timeout_ms() -> u64 {
    60_000
}

pub fn reconstruction_output_cap_bytes() -> u64 {
    8 * 1024 * 1024
}

pub fn reviewed_content(
    history: &crate::review_history::ReviewHistory,
    task: &wefton_foundation::core_error::JsonValue,
    worktree: &std::path::Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<
    Option<crate::review_history::ReviewedContent>,
    wefton_foundation::core_error::WeftonError,
> {
    let assignee = field_str(task, "assignee");
    let passes = eligible_passes(task, assignee.as_deref())?;
    if passes.is_empty() {
        return Ok(None);
    }
    let temp = open_temp(history.filesystem.as_ref(), worktree)?;
    let result = reconstruct(history, worktree, &temp, &passes, whose);
    if let Err(error) = &result
        && wefton_execution_ports::process::is_spawn_uncertain(error)
    {
        return result;
    }
    let cleanup = temp.remove();
    match result {
        Err(error) => Err(error),
        Ok(value) => {
            cleanup?;
            Ok(value)
        }
    }
}

struct TempDir {
    root: PathBuf,
    rel: String,
    owned: Box<dyn OwnedEntry>,
    boundary: Box<dyn FilesystemBoundary>,
}

impl TempDir {
    fn path(&self) -> PathBuf {
        self.root.join(&self.rel)
    }
    fn remove(self) -> Res<()> {
        self.boundary.validate_for_launch()?;
        let relative = Path::new(&self.rel);
        match self
            .boundary
            .remove_tree_expect(relative, &self.owned.identity())
        {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            // Where the platform cannot check while it removes, check first.
            Err(error) if error.code == ErrorCode::Unsupported => {
                if self.boundary.stat(relative)? == Some(self.owned.identity()) {
                    return self.boundary.remove_tree(relative);
                }
            }
            Err(error) => return Err(error),
        }
        Err(fail(ErrorCode::Forbidden, "temporary directory changed"))
    }
}

fn open_temp(fs: &dyn FilesystemPort, worktree: &Path) -> Res<TempDir> {
    let pinned = fs.checked_path(worktree, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let id = pinned
        .identity()
        .filter(|id| matches!(id.kind, EntryKind::Directory))
        .ok_or_else(|| fail(ErrorCode::NotFound, "worktree missing"))?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: worktree.to_path_buf(),
        authorized_identity: id,
    })?;
    let id = new_id("reviewedtree")?;
    let hex = opaque_id_text(&id)
        .split_once('_')
        .map(|(_, suffix)| suffix.to_string())
        .unwrap_or_else(|| opaque_id_text(&id).to_string());
    let rel = format!("wefton-reviewed-tree-{hex}");
    let owned = boundary.create_directory(Path::new(&rel))?;
    Ok(TempDir {
        root: worktree.to_path_buf(),
        rel,
        owned,
        boundary,
    })
}

fn field_str(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(map) => match map.get(key)? {
            JsonValue::String(text) if !text.is_empty() => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn eligible_passes<'a>(task: &'a JsonValue, assignee: Option<&str>) -> Res<Vec<&'a JsonValue>> {
    let JsonValue::Object(map) = task else {
        return Ok(Vec::new());
    };
    let Some(JsonValue::Array(reviews)) = map.get("reviews") else {
        return Ok(Vec::new());
    };
    let pass = JsonValue::String("PASS".into());
    let mut out = Vec::new();
    for item in reviews {
        let JsonValue::Object(review) = item else {
            continue;
        };
        if review.get("verdict") != Some(&pass) {
            continue;
        }
        let Some(JsonValue::String(reviewer)) = review.get("reviewerAgentId") else {
            continue;
        };
        if assignee == Some(reviewer.as_str()) {
            continue;
        }
        let Some(JsonValue::Object(artifact)) = review.get("artifact") else {
            continue;
        };
        let format_two = match artifact.get("format") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(2)))
            | Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2))) => {
                true
            }
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Float(value))) => {
                *value == 2.0
            }
            _ => false,
        };
        if !format_two {
            continue;
        }
        let Some(JsonValue::String(head)) = artifact.get("head") else {
            continue;
        };
        if head.len() < 40
            || head.len() > 64
            || !head
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        out.push(item);
    }
    Ok(out)
}

fn deadline(phase: &str) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: format!("review_history.{phase}"),
        phase: phase.to_string(),
        remaining_ms: reconstruction_git_timeout_ms(),
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn git(
    history: &ReviewHistory,
    cwd: &Path,
    args: &[&str],
    allow_difference: bool,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Res<(i32, Vec<u8>)> {
    let mut env = ChildEnvironment::new();
    wefton_contracts::child_env::git_message_locale(&mut env);
    git_with(history, cwd, &env, args, allow_difference, whose)
}

fn git_with(
    history: &ReviewHistory,
    cwd: &Path,
    env: &ChildEnvironment,
    args: &[&str],
    allow_difference: bool,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Res<(i32, Vec<u8>)> {
    let mut argv = vec!["-C".to_string(), cwd.to_string_lossy().into_owned()];
    argv.extend(wefton_execution_ports::process::review_git_argv(args));
    let wefton_execution_ports::process::PreparedGit {
        command,
        argv,
        environment,
        controls,
        mut lent,
    } = history
        .process
        .git_runner()
        .prepare_git(cwd, argv, env, whose)
        .map_err(|_| fail(ErrorCode::IoError, "git workspace refused"))?;
    let request = ProcessSpawnRequest {
        controls,
        command,
        argv,
        cwd: cwd.to_path_buf(),
        environment,
        deadline: deadline("reconstruction"),
    };
    let outcome = wefton_execution_ports::bounded_run::run_port_completed(
        history.process.as_ref(),
        &request,
    )?;
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        return Err(fail(ErrorCode::IoError, "git cleanup unconfirmed"));
    }
    history
        .process
        .git_runner()
        .finish_prepared_git(&mut lent)?;
    if outcome.timed_out {
        return Err(fail(ErrorCode::IoError, "git output deadline exceeded"));
    }
    if outcome.output_error {
        return Err(fail(ErrorCode::IoError, "git pipe reader stopped"));
    }
    let cap = reconstruction_output_cap_bytes() as usize;
    if outcome.stdout.len() > cap || outcome.stderr.len() > cap {
        return Err(fail(ErrorCode::LimitExceeded, "git output cap exceeded"));
    }
    let code = outcome
        .exit_code
        .ok_or_else(|| fail(ErrorCode::IoError, "git exit unavailable"))?;
    if code != 0 && !(allow_difference && code == 1) {
        return Err(fail(ErrorCode::IoError, "git command failed"));
    }
    Ok((code, outcome.stdout))
}

fn reconstruct(
    history: &ReviewHistory,
    worktree: &Path,
    temp: &TempDir,
    passes: &[&JsonValue],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Res<Option<ReviewedContent>> {
    let wt = worktree.to_string_lossy();
    let dest_path = temp.path();
    let dest = dest_path.to_string_lossy();
    git(
        history,
        worktree,
        &[
            "clone",
            "--shared",
            "--no-checkout",
            "--quiet",
            "--",
            wt.as_ref(),
            dest.as_ref(),
        ],
        false,
        whose,
    )?;

    // Our repository for the worktree checks below: the host reads the
    // worktree itself and compares commits, so no filter, attribute or
    // ignore setting of the worker can spoof "unchanged". Without one the
    // worktree counts as changed.
    let trust = history.filesystem.bound_data_root().ok().and_then(|data| {
        crate::review_repo::ScopedReviewRepo::create_with_git(
            history.process.git_runner(),
            history.filesystem.as_ref(),
            &data,
            worktree,
        )
        .ok()
    });
    // The `--shared` clone below keeps its objects in the worktree's: git in
    // the clone reads them through its alternates, so they are named for the
    // sandbox exactly as the trust repository names its own. Without this a
    // confined git cannot normalize the clone's alternates. The trust
    // repository already resolved the same object folders.
    let mut bare_env = ChildEnvironment::new();
    wefton_contracts::child_env::git_message_locale(&mut bare_env);
    let dest_env = trust.as_ref().map_or(bare_env, |trust| trust.repo().env());
    let mut changed = None;
    for review in passes.iter().rev() {
        let JsonValue::Object(review) = review else {
            continue;
        };
        let Some(JsonValue::Object(artifact)) = review.get("artifact") else {
            continue;
        };
        let Some(JsonValue::String(head)) = artifact.get("head") else {
            continue;
        };
        let Some(head) = crate::review_repo::full_oid(head) else {
            continue;
        };
        if !matches!(artifact.get("scope"), Some(JsonValue::String(scope)) if scope == "paths") {
            const EMPTY_SNAPSHOT: &str =
                "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
            if !matches!(artifact.get("diffSha256"), Some(JsonValue::String(hash)) if hash == EMPTY_SNAPSHOT)
            {
                continue;
            }
            let (_, commits) = git_with(
                history,
                &dest_path,
                &dest_env,
                &["rev-list", "--first-parent", "HEAD"],
                false,
                whose,
            )?;
            let commits = std::str::from_utf8(&commits)
                .map_err(|_| fail(ErrorCode::IoError, "invalid git output"))?;
            if !commits.lines().any(|commit| commit.trim() == head) {
                continue;
            }
            git_with(
                history,
                &dest_path,
                &dest_env,
                &["checkout", "--force", "--detach", head.as_str()],
                false,
                whose,
            )?;
            // The worktree as a commit of ours, compared to the head: no
            // worktree diff runs, so no filter can spoof "unchanged", and
            // the untracked walk honors no ignore setting of the worker.
            // Unknown counts as changed; a submodule counts as changed too
            // (its bump cannot be told without reading the worker's refs).
            let is_changed = match trust.as_ref() {
                Some(trust) => {
                    let mut is_changed = true;
                    if let Some(found) = trust
                        .repo()
                        .commit_worktree(
                            history.process.git_runner(),
                            history.filesystem.as_ref(),
                            &head,
                            worktree,
                        )
                        .ok()
                        .flatten()
                    {
                        // The diff runs in our repository, made by wefton alone.
                        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
                        let (code, _) = git_with(
                            history,
                            trust.repo().dir(),
                            &trust.repo().env(),
                            &[
                                "diff",
                                "--quiet",
                                head.as_str(),
                                found.oid.as_str(),
                                "--",
                                ":(top,exclude)TASK_REPORT",
                                ":(top,exclude)TASK_REPORT.md",
                            ],
                            true,
                            &made,
                        )?;
                        let has_untracked = trust.repo().untracked_present(
                            history.process.git_runner(),
                            history.filesystem.as_ref(),
                            &head,
                            worktree,
                            &|name| {
                                let own_temp =
                                    name.strip_prefix(temp.rel.as_bytes())
                                        .is_some_and(|suffix| {
                                            suffix.is_empty() || suffix.starts_with(b"/")
                                        });
                                name == b"TASK_REPORT" || name == b"TASK_REPORT.md" || own_temp
                            },
                        );
                        is_changed = code != 0 || has_untracked || !found.submodules.is_empty();
                    }
                    is_changed
                }
                None => true,
            };
            let result = ReviewedContent {
                rule: if is_changed {
                    ContentRule::ReviewedPathsChanged
                } else {
                    ContentRule::SnapshotContent
                },
                reviewed_commit: head.clone(),
                changed: is_changed,
            };
            if !is_changed {
                return Ok(Some(result));
            }
            changed = Some(result);
            continue;
        }
        let paths = match (artifact.get("scope"), artifact.get("paths")) {
            (Some(JsonValue::String(scope)), Some(JsonValue::Array(paths))) if scope == "paths" => {
                paths
            }
            _ => continue,
        };
        let Some(JsonValue::String(expected_hash)) = artifact.get("filesSha256") else {
            continue;
        };
        let mut names = Vec::new();
        let mut pathspecs = Vec::new();
        for path in paths {
            match path {
                JsonValue::String(path) if !path.is_empty() => {
                    names.push(path.clone());
                    pathspecs.push(format!(":(top,literal){path}"));
                }
                _ => {
                    pathspecs.clear();
                    break;
                }
            }
        }
        if pathspecs.is_empty() {
            continue;
        }
        let (_, commits) = git_with(
            history,
            &dest_path,
            &dest_env,
            &["rev-list", "--first-parent", "HEAD"],
            false,
            whose,
        )?;
        let commits = std::str::from_utf8(&commits)
            .map_err(|_| fail(ErrorCode::IoError, "invalid git output"))?;
        if !commits.lines().any(|commit| commit.trim() == head) {
            continue;
        }
        git_with(
            history,
            &dest_path,
            &dest_env,
            &["checkout", "--force", "--detach", head.as_str()],
            false,
            whose,
        )?;
        if missing_paths_hash(history, &dest_path, &names)?.as_deref()
            != Some(expected_hash.as_str())
        {
            continue;
        }
        let under_review: Vec<Vec<u8>> =
            names.iter().map(|name| name.as_bytes().to_vec()).collect();
        let is_changed = match trust.as_ref() {
            Some(trust) => {
                let mut is_changed = true;
                if let Some(found) = trust
                    .repo()
                    .commit_worktree(
                        history.process.git_runner(),
                        history.filesystem.as_ref(),
                        &head,
                        worktree,
                    )
                    .ok()
                    .flatten()
                {
                    let mut diff = vec!["diff", "--quiet", head.as_str(), found.oid.as_str(), "--"];
                    diff.extend(pathspecs.iter().map(String::as_str));
                    // The diff runs in our repository, made by wefton alone.
                    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
                    let (code, _) = git_with(
                        history,
                        trust.repo().dir(),
                        &trust.repo().env(),
                        &diff,
                        true,
                        &made,
                    )?;
                    let wanted = |name: &[u8]| {
                        under_review.iter().any(|root| {
                            name == root.as_slice()
                                || name.starts_with(&[root.as_slice(), b"/"].concat())
                        })
                    };
                    let has_untracked = trust.repo().untracked_present(
                        history.process.git_runner(),
                        history.filesystem.as_ref(),
                        &head,
                        worktree,
                        &|name| !wanted(name),
                    );
                    let submodule_moved = found.submodules.iter().any(|name| wanted(name));
                    is_changed = code != 0 || has_untracked || submodule_moved;
                }
                is_changed
            }
            None => true,
        };
        let result = ReviewedContent {
            rule: if is_changed {
                ContentRule::ReviewedPathsChanged
            } else {
                ContentRule::SnapshotContent
            },
            reviewed_commit: head.clone(),
            changed: is_changed,
        };
        if !is_changed {
            return Ok(Some(result));
        }
        changed = Some(result);
    }
    Ok(changed)
}

fn missing_paths_hash(
    history: &ReviewHistory,
    root: &Path,
    names: &[String],
) -> Res<Option<String>> {
    let pinned = history.filesystem.checked_path(root, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let Some(id) = pinned.identity() else {
        return Ok(None);
    };
    let boundary = history.filesystem.acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: id,
    })?;
    let mut names = names.to_vec();
    names.sort();
    names.dedup();
    let mut json = String::from("[");
    for (index, name) in names.iter().enumerate() {
        let path = Path::new(name);
        if !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Ok(None);
        }
        if boundary.stat(path)?.is_some() {
            return Ok(None);
        }
        if index != 0 {
            json.push(',');
        }
        json.push_str("[\"");
        for ch in name.chars() {
            match ch {
                '\"' => json.push_str("\\\""),
                '\\' => json.push_str("\\\\"),
                '\n' => json.push_str("\\n"),
                '\r' => json.push_str("\\r"),
                '\t' => json.push_str("\\t"),
                '\u{0008}' => json.push_str("\\b"),
                '\u{000c}' => json.push_str("\\f"),
                ch if ch < ' ' => json.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => json.push(ch),
            }
        }
        json.push_str("\",\"missing\",false,null]");
    }
    json.push(']');
    let digest = Sha256::digest(json.as_bytes());
    let alphabet = b"0123456789abcdef";
    let mut hex = String::with_capacity(digest.len() * 2);
    for &byte in digest.iter() {
        hex.push(char::from(alphabet[usize::from(byte >> 4)]));
        hex.push(char::from(alphabet[usize::from(byte & 15)]));
    }
    Ok(Some(hex))
}

#[cfg(test)]
mod proc_leak_thin_tests {
    use super::*;

    fn tree() -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
        wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: String::new(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            reason_code: String::new(),
            tree_id: String::new(),
            work_identity_ref: String::new(),
            owner_epoch: 0,
            boot_identity: String::new(),
            root_pid: 0,
            root_start_identity: String::new(),
            supervision_ref: String::new(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
            assignment_status:
                wefton_contracts::platform_tree_records::AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: String::new(),
            lifecycle_claim_ref: String::new(),
            backend_invocation_id: String::new(),
            launch_version_ref: String::new(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        }
    }

    struct Mock {
        code: i32,
        wait_none: bool,
        unconfirmed: bool,
        seen: std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    }
    struct PlainGit;

    impl wefton_execution_ports::process::GitRunPort for PlainGit {
        fn prepare_git(
            &self,
            _cwd: &std::path::Path,
            args: Vec<String>,
            env: &wefton_contracts::child_env::ChildEnvironment,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::PreparedGit, WeftonError> {
            Ok(wefton_execution_ports::process::PreparedGit {
                command: "git".into(),
                argv: args,
                environment: env.clone(),
                controls: wefton_execution_ports::process::SpawnControls::none(),
                lent: None,
            })
        }

        fn run_git(
            &self,
            _cwd: &std::path::Path,
            _args: &[String],
            _env: &wefton_contracts::child_env::ChildEnvironment,
            _stdin: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            unreachable!("this double only prepares git")
        }
    }

    impl wefton_execution_ports::process::ProcessPort for Mock {
        fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
            &PlainGit
        }

        fn wait_exit(
            &self,
            _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            Ok(if self.wait_none {
                None
            } else {
                Some(wefton_execution_ports::process::ChildExit {
                    exit_code: Some(self.code),
                    signal: None,
                })
            })
        }
        fn spawn_detached(
            &self,
            _: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unused".into(),
                details: std::collections::BTreeMap::new(),
            })
        }
        fn spawn(
            &self,
            request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            self.seen.lock().expect("argv").push(request.argv.clone());
            Ok(wefton_execution_ports::process::ChildHandle {
                tree: tree(),
                stdin: Box::new(std::io::sink()),
                stdout: Box::new(std::io::Cursor::new(Vec::new())),
                stderr: Box::new(std::io::Cursor::new(Vec::new())),
            })
        }
        fn check_fresh_identity(
            &self,
            _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unused".into(),
                details: std::collections::BTreeMap::new(),
            })
        }
        fn sample_activity(
            &self,
            _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unused".into(),
                details: std::collections::BTreeMap::new(),
            })
        }
        fn close_tree(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status: if self.unconfirmed {
                    wefton_contracts::platform_tree_records::TreeCloseStatus::CleanupUnconfirmed
                } else {
                    wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead
                },
                tree_id: request.tree.tree_id.clone(),
                verified_scopes: vec![],
                unconfirmed_scopes: vec![],
                exit_code: Some(0),
                signal: None,
                pending_operation_id: None,
            })
        }
    }

    fn history(process: Mock) -> ReviewHistory {
        ReviewHistory {
            process: std::sync::Arc::new(process),
            filesystem: std::sync::Arc::new(UnusedFs),
        }
    }
    struct UnusedFs;
    impl wefton_state_ports::filesystem::FilesystemPort for UnusedFs {
        fn allocate_disposable_copy(
            &self,
            _: &AcquisitionRequest,
            _: &Path,
            _: &Path,
        ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
        fn entry_stat(
            &self,
            _: &Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
        fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
        fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
        fn checked_path(
            &self,
            _: &Path,
            _: bool,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
        fn acquire(
            &self,
            _: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            Err(fail(ErrorCode::Unsupported, "unused"))
        }
    }
    #[test]
    fn git_timeout_and_unconfirmed_are_surfaced() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let timeout = history(Mock {
            code: 0,
            wait_none: true,
            unconfirmed: false,
            seen: seen.clone(),
        });
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let error = git(&timeout, Path::new("/tmp"), &["status"], false, &fresh).unwrap_err();
        assert_eq!(error.message, "git output deadline exceeded");
        let unconfirmed = history(Mock {
            code: 0,
            wait_none: false,
            unconfirmed: true,
            seen,
        });
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let error = git(&unconfirmed, Path::new("/tmp"), &["status"], false, &fresh).unwrap_err();
        assert_eq!(error.message, "git cleanup unconfirmed");
    }

    #[test]
    fn only_git_diff_exit_one_is_a_difference() {
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        for code in [-1, 0, 1, 2] {
            let history = history(Mock {
                code,
                wait_none: false,
                unconfirmed: false,
                seen: Default::default(),
            });
            let result = git(
                &history,
                Path::new("/tmp"),
                &["diff", "--quiet"],
                true,
                &made,
            );
            assert_eq!(result.is_ok(), matches!(code, 0 | 1));
        }
    }

    /// Table row: the history's git commands go through the one function.
    #[test]
    fn review_git_argv_of_history_git() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let history = history(Mock {
            code: 0,
            wait_none: false,
            unconfirmed: false,
            seen: seen.clone(),
        });
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        let _ = git(
            &history,
            Path::new("/tmp"),
            &["diff", "--name-only", "a", "b", "--"],
            false,
            &made,
        );
        let seen = seen.lock().expect("argv");
        assert_eq!(seen.len(), 1);
        let argv = &seen[0];
        // `-C <dir>` first (the helper's own), then the fixed settings.
        assert_eq!(argv[0], "-C");
        assert_eq!(argv[2], "--no-replace-objects");
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "-c" && pair[1] == "core.fsmonitor=false"),
            "{argv:?}"
        );
        let flag = argv
            .iter()
            .position(|arg| arg == "--ignore-submodules=none")
            .expect("submodule bumps shown");
        let dash = argv
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(argv.len());
        assert!(flag < dash, "{argv:?}");
    }
}
