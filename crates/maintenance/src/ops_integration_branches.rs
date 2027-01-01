//! Delete merged `integration/batch_*` branches from the person's own repository.
//!
//! Every promoted task leaves `refs/heads/integration/batch_<16 hex>` behind;
//! nothing ever removed them. The manual pass now deletes one when its commit
//! is on the main branch and nobody needs it: only names of exactly the form
//! wefton's own selection makes, only when wefton's own batch record still
//! says it made that ref at that tip, with the old value given to
//! `update-ref -d` (so a branch of the person, or one that moved, is never
//! touched), and never while it is checked out anywhere. A bounded
//! oldest-first batch goes per pass; the rest waits for the next one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_state_ports::store::StorePort;

use crate::ops_cleanup::git_output_within;
use crate::ops_maintenance_steps::{MaintenanceStep, StepContext, StepOutcome};

/// Branches removed per pass, oldest first; the rest waits for the next one.
const BRANCHES_PER_PASS: usize = 256;
/// Wall clock for one pass; past it the unjudged rest waits.
const PASS_BUDGET: Duration = Duration::from_secs(120);
const LIST_MS: u64 = 30_000;
const REF_MS: u64 = 10_000;

pub struct IntegrationBranchesStep;

impl MaintenanceStep for IntegrationBranchesStep {
    fn name(&self) -> &'static str {
        "integration-branches"
    }

    fn scope(&self) -> crate::ops_maintenance_steps::StepScope {
        crate::ops_maintenance_steps::StepScope::Project
    }

    fn skip_notice(&self) -> Option<&'static str> {
        Some("integration-branches needs --project")
    }

    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let project_id = ctx.request.project_id.clone().unwrap_or_default();
        match run_for_project(ctx, &project_id) {
            Ok(outcome) => outcome,
            Err(error) => StepOutcome::failure(&error),
        }
    }
}

/// Exactly the branch names wefton's own selection makes: `batch_` plus 16
/// lowercase hex digits. (Promote in the wefton crate carries the same
/// check; the two must stay identical.)
fn is_batch_branch(reference: &str) -> bool {
    const PREFIX: &str = "refs/heads/integration/batch_";
    reference.len() == PREFIX.len() + 16
        && reference.starts_with(PREFIX)
        && reference[PREFIX.len()..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn is_oid(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn failure(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn count(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

/// No usable working repository or a detached operation in progress.
fn skipped(notice: &str) -> StepOutcome {
    StepOutcome::success(BTreeMap::from([
        ("notice".into(), JsonValue::String(notice.into())),
        ("removed".into(), count(0)),
        ("kept".into(), count(0)),
        ("failed".into(), count(0)),
    ]))
}

struct BranchOutcome {
    removed: u64,
    kept: u64,
    failed: u64,
    removed_refs: Vec<String>,
}

// gitrepo-reviewed: run_for_project
// The path comes from the project's record, is absolute and pinned
// by checked_path, not from the content of a worktree.
fn run_for_project(ctx: &StepContext<'_>, project_id: &str) -> Result<StepOutcome, WeftonError> {
    let services = ctx.coordinator;
    let projects = services.projects().projects().map_err(|_| {
        failure(
            "projects_unreadable",
            "integration-branches cannot list projects",
        )
    })?;
    let project = projects
        .iter()
        .find(|row| row.id == project_id)
        .ok_or_else(|| failure("project_missing", "integration-branches project is unknown"))?;
    let Some(repo_text) = project.repo.as_deref().filter(|repo| !repo.is_empty()) else {
        return Ok(StepOutcome::success(BTreeMap::from([
            ("notice".into(), JsonValue::String("no_repo".into())),
            ("removed".into(), count(0)),
            ("kept".into(), count(0)),
            ("failed".into(), count(0)),
        ])));
    };
    let state = services._state.as_ref();
    let repo_path = PathBuf::from(repo_text);
    if !repo_path.is_absolute() {
        return Ok(StepOutcome::success(BTreeMap::from([
            (
                "notice".into(),
                JsonValue::String("repo_unavailable".into()),
            ),
            ("removed".into(), count(0)),
            ("kept".into(), count(0)),
            ("failed".into(), count(0)),
        ])));
    }
    let pin = match state.filesystem().checked_path(&repo_path, false) {
        Ok(pin) => pin,
        Err(_) => {
            return Ok(StepOutcome::success(BTreeMap::from([
                (
                    "notice".into(),
                    JsonValue::String("repo_unavailable".into()),
                ),
                ("removed".into(), count(0)),
                ("kept".into(), count(0)),
                ("failed".into(), count(0)),
            ])));
        }
    };
    if !matches!(
        pin.identity().map(|id| id.kind),
        Some(wefton_state_ports::filesystem::EntryKind::Directory)
    ) {
        return Ok(StepOutcome::success(BTreeMap::from([
            (
                "notice".into(),
                JsonValue::String("repo_unavailable".into()),
            ),
            ("removed".into(), count(0)),
            ("kept".into(), count(0)),
            ("failed".into(), count(0)),
        ])));
    }
    let row = state
        .store()
        .get("projects", project_id)
        .map_err(|_| {
            failure(
                "project_unreadable",
                "integration-branches cannot read the project",
            )
        })?
        .ok_or_else(|| failure("project_missing", "integration-branches project is unknown"))?;
    let stored = wefton_feature_ports::main_ref::stored_main_ref(&row.fields).map_err(|_| {
        failure(
            "main_ref_invalid",
            "integration-branches main ref is invalid",
        )
    })?;
    let main_ref = wefton_feature_ports::main_ref::effective_main_ref(stored).map_err(|_| {
        failure(
            "main_ref_invalid",
            "integration-branches main ref is invalid",
        )
    })?;
    let process = services._process.as_ref();
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let whose = GitRepo::project_record_or_legacy(verified, &repo_path);
    let Ok(refs) = list_batch_refs(process, &repo_path, &whose, &main_ref) else {
        return Ok(skipped("refs_unreadable"));
    };
    let store = state.project_store(project_id)?;
    let Ok(checked_out) = checked_out_branches(process, &repo_path, &whose) else {
        return Ok(skipped("worktrees_unreadable"));
    };
    let proof = Proof {
        store,
        main_ref: &main_ref,
        checked_out: &checked_out,
        head: current_head(process, &repo_path, &whose),
        process,
        repo: &repo_path,
        whose: &whose,
    };
    let elapsed = ctx.coordinator.clock.elapsed_origin();
    let mut outcome = BranchOutcome {
        removed: 0,
        kept: 0,
        failed: 0,
        removed_refs: Vec::new(),
    };
    for (reference, oid) in refs {
        if elapsed() >= PASS_BUDGET || outcome.removed as usize >= BRANCHES_PER_PASS {
            break;
        }
        if proof.deletable(&reference, &oid)? {
            if ctx.request.dry_run {
                outcome.removed += 1;
                outcome.removed_refs.push(reference);
                continue;
            }
            if pin.check().is_err() {
                return Err(failure(
                    "repo_moved",
                    "integration-branches repository moved under the pass",
                ));
            }
            match git_output_within(
                process,
                &repo_path,
                &repo_path,
                &["update-ref", "--no-deref", "-d", &reference, &oid],
                REF_MS,
                &whose,
            ) {
                Ok(_) => {
                    outcome.removed += 1;
                    outcome.removed_refs.push(reference);
                }
                Err(_) => outcome.failed += 1,
            }
        } else {
            outcome.kept += 1;
        }
    }
    let ok = outcome.failed == 0;
    Ok(StepOutcome {
        ok,
        fails_run: true,
        fields: BTreeMap::from([
            ("removed".into(), count(outcome.removed)),
            ("kept".into(), count(outcome.kept)),
            ("failed".into(), count(outcome.failed)),
            (
                "removedRefs".into(),
                JsonValue::Array(
                    outcome
                        .removed_refs
                        .into_iter()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
        ]),
    })
}

/// `(refname, oid)` pairs of exactly our batch branches, oldest first.
fn list_batch_refs(
    process: &dyn ProcessPort,
    repo: &Path,
    whose: &GitRepo,
    main_ref: &str,
) -> Result<Vec<(String, String)>, WeftonError> {
    let out = git_output_within(
        process,
        repo,
        repo,
        &[
            "for-each-ref",
            "--format=%(objectname)%00%(refname)%00%(symref)",
            "--sort=creatordate",
            "--",
            "refs/heads/integration/batch_*",
            main_ref,
        ],
        LIST_MS,
        whose,
    )
    .map_err(|_| failure("refs_unreadable", "integration-branches cannot list refs"))?;
    let mut refs = Vec::new();
    let mut direct_main = false;
    for line in out.lines() {
        // A symbolic ref reports its target's OID. Neither an alias nor
        // the project's main branch is an abandoned batch branch.
        let mut fields = line.split('\0');
        let (Some(oid), Some(reference), Some("")) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if reference == main_ref {
            direct_main = is_oid(oid);
        } else if is_oid(oid) && is_batch_branch(reference) {
            refs.push((reference.to_string(), oid.to_string()));
        }
    }
    if !refs.is_empty() && !direct_main {
        return Err(failure(
            "refs_unreadable",
            "integration-branches needs a direct main branch",
        ));
    }
    Ok(refs)
}

/// Branches checked out in any worktree of the repository.
fn checked_out_branches(
    process: &dyn ProcessPort,
    repo: &Path,
    whose: &GitRepo,
) -> Result<std::collections::BTreeSet<String>, WeftonError> {
    let out = git_output_within(
        process,
        repo,
        repo,
        &["worktree", "list", "--porcelain"],
        LIST_MS,
        whose,
    )
    .map_err(|_| {
        failure(
            "worktrees_unreadable",
            "integration-branches cannot list worktrees",
        )
    })?;
    // Git can detach HEAD during a bisect or rebase, then need the
    // original branch to finish the operation.
    if out.lines().any(|line| line == "detached") {
        return Err(failure(
            "worktree_detached",
            "A worktree has a detached HEAD",
        ));
    }
    Ok(out
        .lines()
        .filter_map(|line| line.strip_prefix("branch "))
        .map(str::to_string)
        .collect())
}

fn current_head(process: &dyn ProcessPort, repo: &Path, whose: &GitRepo) -> Option<String> {
    git_output_within(
        process,
        repo,
        repo,
        &["symbolic-ref", "-q", "HEAD"],
        REF_MS,
        whose,
    )
    .ok()
    .map(|out| out.trim().to_string())
    .filter(|head| !head.is_empty())
}

struct Proof<'a> {
    store: &'a dyn StorePort,
    main_ref: &'a str,
    checked_out: &'a std::collections::BTreeSet<String>,
    head: Option<String>,
    process: &'a dyn ProcessPort,
    repo: &'a Path,
    whose: &'a GitRepo,
}

impl Proof<'_> {
    /// Whether the ref goes: our record still says we made exactly this ref
    /// at exactly this tip for a promoted batch, the tip is on main, and
    /// nothing has it checked out. Every uncertainty keeps it.
    fn deletable(&self, reference: &str, oid: &str) -> Result<bool, WeftonError> {
        if self.checked_out.contains(reference) || self.head.as_deref() == Some(reference) {
            return Ok(false);
        }
        let batch_id = reference.rsplit('/').next().unwrap_or_default();
        let Some(record) = self.store.get("integration-batches", batch_id)? else {
            return Ok(false);
        };
        let text = |key: &str| match record.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        if text("state").is_none()
            || (text("state") == Some("promoted")
                && (text("integrationRef").is_none() || text("stackedTip").is_none()))
        {
            return Err(failure(
                "batch_invalid",
                "Cannot verify the integration batch",
            ));
        }
        if text("integrationRef") != Some(reference)
            || text("state") != Some("promoted")
            || text("stackedTip") != Some(oid)
        {
            return Ok(false);
        }
        Ok(git_output_within(
            self.process,
            self.repo,
            self.repo,
            &["merge-base", "--is-ancestor", oid, self.main_ref],
            REF_MS,
            self.whose,
        )
        .is_ok())
    }
}

#[cfg(test)]
mod branch_name_tests {
    use super::is_batch_branch;

    #[test]
    fn batch_branch_names_match_exactly_the_form_wefton_makes() {
        assert!(is_batch_branch(
            "refs/heads/integration/batch_0123456789abcdef"
        ));
        for bad in [
            "refs/heads/integration/batch_0123456789abcde",
            "refs/heads/integration/batch_0123456789abcdef0",
            "refs/heads/integration/batch_0123456789ABCDEF",
            "refs/heads/integration/batch_xxxxxxxxxxxxxxxx",
            "refs/heads/integration/nightly",
            "refs/heads/main",
            "integration/batch_0123456789abcdef",
            "refs/heads/integration/batch_0123456789abcdef/extra",
        ] {
            assert!(!is_batch_branch(bad), "{bad}");
        }
    }
}
