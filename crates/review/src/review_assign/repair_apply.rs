//! A reviewer's small repair, published as the task's tip by the host.
//!
//! The patch is the one the host itself took from the review copy, within the
//! active mod's file and line limits. It becomes a commit of its own, written by the
//! reviewer, on top of exactly the reviewed commit; the required checks then
//! run again like after a report. A patch that does not apply goes back to the
//! worker. One that reaches past what a reviewer may repair is applied by
//! nobody: the leader hears of it.

use std::collections::BTreeMap;
use std::path::Path;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

use super::ReviewCoordinator;
use super::lifecycle::{string, text};

/// Set on the task while the required checks owe a run on the repair commit.
pub use wefton_feature_ports::review_freshness::REPAIR_RECHECK as RECHECK;

/// Why a repair was not committed.
enum Refused {
    /// The reviewer may not repair this; with the reason.
    NotAllowed(String),
    DoesNotApply(String),
    Retry(WeftonError),
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

/// Files no reviewer repairs: instructions, sandbox and check settings, keys,
/// dependency records, and whatever a required check runs.
pub(super) fn protected(path: &str, check_words: &[String]) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let folder = lower.split('/').any(|part| {
        matches!(
            part,
            ".claude" | ".codex" | ".agents" | ".gemini" | ".wefton" | ".github" | ".cargo"
        )
    });
    crate::review_copy::instructions::protects_path(path)
        || wefton_contracts::host_files::host_place(path).is_some()
        || folder
        || matches!(
            name,
            "sandbox.json"
                | "checks.json"
                | "cargo.toml"
                | "cargo.lock"
                | "package.json"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "requirements.txt"
                | "pyproject.toml"
                | "go.mod"
                | "go.sum"
                | "makefile"
                | "build.rs"
        )
        || name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_rsa")
        || name.contains("credential")
        || name.contains("secret")
        || check_words
            .iter()
            .any(|word| word.trim_start_matches("./") == path)
}

fn check_words(policy: &JsonValue) -> Vec<String> {
    crate::verify_checks::required_check_definitions(policy)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|check| check.argv)
        .collect()
}

impl ReviewCoordinator {
    /// The repair's commit, calculated in our private repository, never made by
    /// `git commit` in the worker's folder: the reviewed tree plus the repair
    /// is the tree, and `commit-tree` over it with the reviewed commit as its
    /// only parent, fixed author, committer and message, and the verdict's
    /// time as both dates. The same inputs give the same id every time, so the
    /// id is known before anything is published to the worker repository.
    fn repair_commit(
        &self,
        repo: &crate::review_repo::ReviewRepo,
        reviewed: &str,
        diff: &str,
        (author, at, message): (&str, &str, &str),
    ) -> Result<String, Refused> {
        let run = |args: &[&str], input: Option<&[u8]>| repo.output(self.git.as_ref(), args, input);
        run(&["read-tree", reviewed], None).map_err(Refused::Retry)?;
        run(
            &["apply", "--cached", "--check", "--whitespace=nowarn", "-"],
            Some(diff.as_bytes()),
        )
        .map_err(|error| Refused::DoesNotApply(error.message))?;
        run(
            &["apply", "--cached", "--whitespace=nowarn", "-"],
            Some(diff.as_bytes()),
        )
        .map_err(Refused::Retry)?;
        let tree = String::from_utf8_lossy(&run(&["write-tree"], None).map_err(Refused::Retry)?)
            .trim()
            .to_string();
        let author_email = format!("{author}@wefton.local");
        let env = repo.env_with(&[
            ("GIT_AUTHOR_NAME", author),
            ("GIT_AUTHOR_EMAIL", &author_email),
            ("GIT_AUTHOR_DATE", at),
            ("GIT_COMMITTER_NAME", "Wefton"),
            ("GIT_COMMITTER_EMAIL", "wefton@localhost"),
            ("GIT_COMMITTER_DATE", at),
        ]);
        let made = repo
            .run_env(
                self.git.as_ref(),
                &["commit-tree", &tree, "-p", reviewed, "-m", message],
                None,
                &env,
            )
            .map_err(Refused::Retry)?;
        if made.exit_code != 0 {
            return Err(Refused::Retry(publish_error()));
        }
        let id = String::from_utf8_lossy(&made.stdout).trim().to_string();
        if !crate::review_copy::instructions::valid_oid(&id) {
            return Err(Refused::Retry(publish_error()));
        }
        Ok(id)
    }

    // gitrepo-reviewed: commit_repair
    // Repair retention gets the project folder and verified identity from
    // the project record before asking the host to use it.
    fn commit_repair(
        &self,
        worktree: &Path,
        (base, reviewed): (&str, &str),
        repair: &BTreeMap<String, JsonValue>,
        check_words: &[String],
        (author, task_id, review_id, at): (&str, &str, &str, &str),
        (part_count, max_files): (usize, usize),
    ) -> Result<String, Refused> {
        let not_applied = Refused::DoesNotApply;
        let paths: Vec<&str> = match repair.get("files") {
            Some(JsonValue::Array(files)) if files.len() <= max_files * part_count => files
                .iter()
                .filter_map(object)
                .filter_map(|file| string(file, "path"))
                .collect(),
            _ => Vec::new(),
        };
        let diff = string(repair, "diff").unwrap_or_default();
        if paths.is_empty()
            || diff.is_empty()
            || diff.len() > crate::review_record::patch_max_bytes() * part_count
        {
            return Err(not_applied(
                "the stored patch is empty or exceeds the repair limits".into(),
            ));
        }
        if ![base, reviewed]
            .into_iter()
            .all(crate::review_copy::instructions::valid_oid)
        {
            return Err(Refused::NotAllowed("invalid task commits".into()));
        }
        let reference = wefton_feature_ports::review_freshness::repair_ref(task_id)
            .ok_or_else(|| Refused::NotAllowed("invalid task reference".into()))?;
        let (project, _) = super::lifecycle::scope(self, task_id)
            .map_err(|error| Refused::NotAllowed(error.message))?;
        let whose = super::seat_repo_for(self, &project, worktree);
        let fs = self.state.filesystem();
        let data = fs.bound_data_root().map_err(Refused::Retry)?;
        let trust = crate::review_repo::ScopedReviewRepo::create_with_git(
            self.git.as_ref(),
            fs,
            &data,
            worktree,
        )
        .map_err(Refused::Retry)?;
        let repo = trust.repo();
        let git = |args: &[&str], input: Option<&[u8]>| {
            repo.output(self.git.as_ref(), args, input)
                .map(|output| String::from_utf8_lossy(&output).into_owned())
        };
        let of_task = git(
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                base,
                reviewed,
                "--",
            ],
            None,
        )
        .map_err(Refused::Retry)?;
        // What a guarded place finds through a link is no reviewer's to repair either.
        let guarded = crate::review_copy::instructions::Guarded::load(
            &mut |args, input| {
                crate::review_copy::instructions::run(self.git.as_ref(), repo, args, input)
            },
            reviewed,
        )
        .map_err(|_| Refused::NotAllowed("the links of the commit could not be read".into()))?;
        if let Some(path) = paths.iter().find(|path| {
            protected(path, check_words)
                || guarded.contains(path)
                || !of_task.split('\0').any(|name| name == **path)
        }) {
            return Err(Refused::NotAllowed(format!(
                "{path} is not a file of the task that a reviewer may repair"
            )));
        }
        let diff_paths = git(&["apply", "--numstat", "-z", "-"], Some(diff.as_bytes()))
            .map_err(|error| Refused::NotAllowed(error.message))?;
        let actual: Vec<&str> = diff_paths
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .filter_map(|entry| {
                entry
                    .split_once('\t')
                    .and_then(|(_, rest)| rest.split_once('\t'))
                    .map(|(_, path)| path)
            })
            .collect();
        let declared: std::collections::BTreeSet<_> = paths.iter().copied().collect();
        let changed: std::collections::BTreeSet<_> = actual.iter().copied().collect();
        if actual.len() != changed.len() || paths.len() != declared.len() || changed != declared {
            return Err(Refused::NotAllowed(
                "patch paths do not match the declared files".into(),
            ));
        }
        let message = format!("Reviewer repair for {task_id} ({review_id})");
        let id = self.repair_commit(repo, reviewed, diff, (author, at, &message))?;
        if let Some(project_row) = self
            .state
            .store()
            .get("projects", &project)
            .map_err(Refused::Retry)?
            && let Some(project_repo) = string(&project_row.fields, "repo").map(Path::new)
        {
            // Keep the repair and its parent reachable even after the original
            // worker's seat is removed. The project branch itself does not move.
            let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project_row.fields),
                project_repo,
            );
            let whose = wefton_messages::task_lifecycle::with_project_repair(
                whose,
                self.state.store(),
                &project_row,
                project_repo,
            );
            let run = |args: &[&str], input| {
                self.git
                    .run_git(
                        project_repo,
                        &wefton_execution_ports::process::review_git_argv(args),
                        &BTreeMap::from([
                            ("GIT_ALLOW_PROTOCOL".into(), String::new()),
                            ("GIT_NO_LAZY_FETCH".into(), "1".into()),
                        ]),
                        input,
                        &whose,
                    )
                    .map_err(Refused::Retry)
            };
            let archive = format!("refs/wefton/repair-archive/{task_id}/{id}");
            if run(&["rev-parse", "--verify", "--quiet", &archive], None)?
                .stdout
                .strip_suffix(b"\n")
                != Some(id.as_bytes())
            {
                let pack = repo
                    .output(
                        self.git.as_ref(),
                        &["pack-objects", "--stdout", "--revs"],
                        Some(format!("{id}\n^{base}\n").as_bytes()),
                    )
                    .map_err(Refused::Retry)?;
                if run(
                    &["index-pack", "--stdin", "--strict"],
                    Some(pack.as_slice()),
                )?
                .exit_code
                    != 0
                    || run(
                        &[
                            "update-ref",
                            "--no-deref",
                            &format!("{archive}-before"),
                            reviewed,
                        ],
                        None,
                    )?
                    .exit_code
                        != 0
                    || run(&["update-ref", "--no-deref", &archive, &id], None)?.exit_code != 0
                {
                    return Err(Refused::Retry(publish_error()));
                }
            }
        }
        // Transfer only the objects introduced by this commit. Publish the
        // ref after the pack is installed. Repeating either step is safe.
        let pack = repo
            .output(
                self.git.as_ref(),
                &["pack-objects", "--stdout", "--revs"],
                Some(format!("{id}\n^{reviewed}\n").as_bytes()),
            )
            .map_err(Refused::Retry)?;
        let env = BTreeMap::from([
            ("GIT_ALLOW_PROTOCOL".into(), String::new()),
            ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        ]);
        let admin = crate::review_copy::base_manifest::open_directory(fs, &worktree.join(".git"))
            .map_err(Refused::Retry)?;
        let run = |args: &[&str], input| {
            admin.validate_for_launch().map_err(Refused::Retry)?;
            let argv = wefton_execution_ports::process::review_git_argv(args);
            let result = self
                .git
                .run_git(worktree, &argv, &env, input, &whose)
                .map_err(Refused::Retry)?;
            if result.exit_code != 0 {
                return Err(Refused::Retry(publish_error()));
            }
            admin.validate_for_launch().map_err(Refused::Retry)
        };
        run(
            &["--git-dir=.git", "index-pack", "--stdin", "--strict"],
            Some(pack.as_slice()),
        )?;
        run(
            &[
                "--git-dir=.git",
                "update-ref",
                "--no-deref",
                &reference,
                &id,
            ],
            None,
        )?;
        Ok(id)
    }

    /// Applies the repair of the recorded PASS `review_id`, once.
    pub(super) fn apply_repair(
        &self,
        store: &dyn StorePort,
        project: &str,
        task_id: &str,
        review_id: &str,
    ) -> Result<(), WeftonError> {
        let lock = format!(
            "locks/repair-{}.lock",
            wefton_foundation::sha256_hex(task_id.as_bytes())
        );
        let _lock = store.acquire_file_lock(
            Path::new(&lock),
            &wefton_state_ports::store::default_lock_options(),
        )?;
        let task = super::lifecycle::task(store, project, task_id)?;
        if string(&task.fields, "state") != Some("REPORTED") {
            return Ok(());
        }
        let Some(review) = review_entry(&task, review_id) else {
            return Ok(());
        };
        if string(review, "outcome") != Some("pass_with_repair")
            || review.contains_key("repairCommit")
            || review.contains_key("repairNotApplied")
            || super::lifecycle::unsigned(review, "reportRevision").unwrap_or(1)
                != super::lifecycle::unsigned(&task.fields, "reportRevision").unwrap_or(1)
        {
            return Ok(());
        }
        let (Some(repair), Some(reviewed), Some(base), Some(reviewer), Some(at)) = (
            review.get("repair").and_then(object),
            string(review, "reviewedOid"),
            if wefton_feature_ports::review_freshness::repair_followup(&task.fields) {
                wefton_feature_ports::review_freshness::repair_commit(&task.fields)
            } else {
                string(&task.fields, "assignedBase")
            },
            string(review, "reviewerAgentId"),
            string(review, "at"),
        ) else {
            return Ok(());
        };
        if string(&task.fields, "tip") != Some(reviewed) {
            return Ok(());
        }
        let worker = match super::lifecycle::worker(store, project, &task) {
            Ok(worker) => Some(worker),
            Err(error) if error.code == ErrorCode::NotFound => None,
            Err(error) => return Err(error),
        };
        let worktree = worker.as_ref().and_then(|worker| {
            let original = string(
                &task.fields,
                wefton_feature_ports::review_freshness::REPAIR_WORKER,
            );
            if original.is_some_and(|id| id != worker.id) {
                return None;
            }
            super::lifecycle::worker_worktree(&worker.fields)
        });
        let policy = self
            .state
            .store()
            .get("projects", project)?
            .and_then(|row| row.fields.get("policy").cloned())
            .unwrap_or(JsonValue::Null);
        let leader = self
            .agents
            .current_leader(project)?
            .or_else(|| {
                string(&task.fields, "creator")
                    .map(|creator| creator.strip_prefix("agent:").unwrap_or(creator).to_owned())
            })
            .unwrap_or_else(|| reviewer.to_string());
        let max_files = crate::review_record::repair_settings(self.state.as_ref(), &task)?
            .repair_files as usize;
        let data = self.state.filesystem().bound_data_root()?;
        let policy_check = super::instruction_files::require_policy(
            &data,
            string(repair, super::instruction_files::POLICY),
        );
        let committed = match worktree {
            _ if policy_check.is_err() => Err(Refused::NotAllowed(
                "red-list.txt changed or could not be read. Assign the review again.".into(),
            )),
            Some(worktree) => self.commit_repair(
                worktree,
                (base, reviewed),
                repair,
                &check_words(&policy),
                (reviewer, task_id, review_id, at),
                (
                    if review.contains_key("partEvidence") {
                        crate::review::parts::MAX_PARTS
                    } else {
                        1
                    },
                    max_files,
                ),
            ),
            None if worker.is_none() => Err(Refused::NotAllowed(
                "the original worker's repository is unavailable / 無法使用原工作者的儲存庫".into(),
            )),
            None => Err(Refused::DoesNotApply("the worker has no worktree".into())),
        };
        match committed {
            Ok(commit) => {
                let checks =
                    !wefton_feature_ports::required_checks::names(&policy, &task.fields).is_empty();
                store.update("tasks", task_id, Some(task.version), &mut |row| {
                    row.fields.remove("answerNoChange");
                    row.fields.insert("tip".into(), text(&commit));
                    row.fields.insert("repairCommit".into(), text(&commit));
                    row.fields
                        .insert(super::converge::REPAIR_REVIEW_ID.into(), text(review_id));
                    set_review(row, review_id, "repairCommit", &commit);
                    set_review(row, review_id, "reviewedOid", &commit);
                    if checks {
                        // Nothing observed before the repair speaks for it.
                        for stale in ["checks", "runnerEvidence", "runnerFailure"] {
                            row.fields.remove(stale);
                        }
                        row.fields.insert(RECHECK.into(), text(review_id));
                    }
                    Ok(Some(row.clone()))
                })?;
            }
            Err(Refused::Retry(error)) => return Err(error),
            Err(Refused::NotAllowed(why)) => {
                self.send_repair(
                    project,
                    task_id,
                    (reviewer, &leader),
                    format!("repair-refused:{review_id}"),
                    &format!("The reviewer's repair for task {task_id} was not applied: {why}. The PASS holds only with that repair: decide what to do with the task."),
                    MessageType::Info,
                )?;
                store.update("tasks", task_id, Some(task.version), &mut |row| {
                    wefton_feature_ports::review_freshness::clear_repair_confirmation(
                        &mut row.fields,
                    );
                    set_review(row, review_id, "repairNotApplied", &why);
                    Ok(Some(row.clone()))
                })?;
            }
            Err(Refused::DoesNotApply(why)) => {
                let Some(worker) = worker else {
                    return Err(publish_error());
                };
                self.send_repair(
                    project,
                    task_id,
                    (&leader, &worker.id),
                    format!("repair-return:{review_id}"),
                    &format!("The reviewer passed task {task_id} with a small repair that could not be applied to your branch ({why}). Apply the repair in your prompt, commit, run the checks and report again. If the repair is unavailable, ask the leader to assign a new review."),
                    MessageType::Question,
                )?;
                store.update("tasks", task_id, Some(task.version), &mut |row| {
                    wefton_feature_ports::review_freshness::clear_repair_confirmation(
                        &mut row.fields,
                    );
                    set_review(row, review_id, "repairNotApplied", &why);
                    wefton_contracts::review_wait::end_review_wait(&mut row.fields);
                    row.fields.insert("state".into(), text("IN_PROGRESS"));
                    Ok(Some(row.clone()))
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn send_repair(
        &self,
        project: &str,
        task_id: &str,
        (from, to): (&str, &str),
        key: String,
        said: &str,
        message_type: MessageType,
    ) -> Result<(), WeftonError> {
        if from == to {
            return Ok(());
        }
        let input = EnvelopeInput {
            project_id: project.into(),
            from: from.into(),
            to: to.into(),
            message_type,
            body: BTreeMap::from([("text".into(), text(said))]),
            idempotency_key: key,
            task_id: Some(task_id.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        };
        if input.message_type == MessageType::Info {
            wefton_feature_ports::notice_policy::send_addressed_user_notice(
                self.messages.as_ref(),
                &input,
            )?;
        } else {
            self.messages.send(&input)?;
        }
        Ok(())
    }
}

fn publish_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "The reviewer repair could not be published. Retry the verdict.".into(),
        details: BTreeMap::new(),
    }
}

pub(super) fn review_entry<'a>(
    task: &'a StoredRecord,
    review_id: &str,
) -> Option<&'a BTreeMap<String, JsonValue>> {
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return None;
    };
    reviews
        .iter()
        .filter_map(object)
        .find(|review| string(review, "id") == Some(review_id))
}

pub(super) fn set_review(task: &mut StoredRecord, review_id: &str, key: &str, value: &str) {
    let Some(JsonValue::Array(reviews)) = task.fields.get_mut("reviews") else {
        return;
    };
    for review in reviews {
        if let JsonValue::Object(review) = review
            && string(review, "id") == Some(review_id)
        {
            review.insert(key.into(), text(value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::protected;

    #[test]
    fn instructions_sandbox_checks_keys_and_dependencies_are_nobodys_to_repair() {
        let words = vec!["./scripts/check.sh".to_string()];
        for path in [
            "muse.md",
            ".muse/config",
            "AGENTS.md",
            "docs/CLAUDE.md",
            ".claude/settings.json",
            "sandbox.json",
            ".github/workflows/ci.yml",
            "scripts/check.sh",
            "config/server.key",
            ".env.local",
            "crates/a/Cargo.toml",
        ] {
            assert!(protected(path, &words), "{path}");
        }
        for path in ["src/lib.rs", "docs/guide.md", "scripts/other.sh"] {
            assert!(!protected(path, &words), "{path}");
        }
    }
}
