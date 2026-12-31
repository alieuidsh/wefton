use super::{
    fixed_error, git_error,
    ownership::unproven,
    win_private_writer::{PrivateWriterPaths, PrivateWriterPlan},
    win_writer_budget::{CLONE_DEADLINE, VolumeSample, WriterDiskBudget},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};

pub(crate) fn failure(reason: &str) -> WeftonError {
    fixed_error(
        ErrorCode::IoError,
        "Windows private writer allocation failed",
        reason,
    )
}

pub(crate) struct CloneScope<'a> {
    pub fs: &'a dyn FilesystemPort,
    pub parent: &'a dyn FilesystemBoundary,
    pub source_pin: &'a dyn PinnedEntry,
    pub source: &'a Path,
    pub target: &'a Path,
    pub target_pin: &'a dyn PinnedEntry,
    pub branch: &'a str,
    pub base: &'a str,
    pub identity: Option<&'a wefton_execution_ports::git_identity::GitIdentity>,
    pub timeout: Duration,
    pub max_bytes: u64,
}

fn dos(filesystem: &dyn FilesystemPort, path: &Path) -> Result<PathBuf, WeftonError> {
    let checked = filesystem.real_path(path)?;
    let text = checked.to_str().ok_or_else(unproven)?;
    let result = PathBuf::from(text.strip_prefix(r"\\?\").ok_or_else(unproven)?);
    if !result.is_absolute() || filesystem.real_path(&result).ok().as_ref() != Some(&checked) {
        return Err(unproven());
    }
    Ok(result)
}

pub(crate) fn initialize(
    scope: CloneScope<'_>,
    runner: &dyn GitRunPort,
    environment: &ChildEnvironment,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let elapsed = runner.monitored_git_clock()?;
    let time_limit = scope.timeout.min(CLONE_DEADLINE);
    let left = || time_limit.saturating_sub(elapsed());
    let parent_path = scope.target.parent().ok_or_else(unproven)?;
    let nonce = wefton_foundation::core_ids::new_id("gitcopy")?;
    let scratch_name = format!(
        ".writer-{}",
        wefton_foundation::core_ids::opaque_id_text(&nonce)
    );
    let scratch_leaf = Path::new(&scratch_name);
    let scratch_owned = scope.parent.create_directory(scratch_leaf)?;
    let scratch_id = scratch_owned.identity();
    let scratch_path = parent_path.join(scratch_leaf);
    let mut in_doubt = false;
    let result = (|| {
        let scratch_pin = scope.fs.checked_path(&scratch_path, false)?;
        if scratch_pin.identity().as_ref() != Some(&scratch_id) {
            return Err(unproven());
        }
        let scratch = dos(scope.fs, &scratch_path)?;
        let hooks = scratch.join("hooks");
        let config = scratch.join("empty-config");
        let scratch_boundary = scope.fs.acquire(&AcquisitionRequest {
            registered_source: scratch_path.clone(),
            authorized_identity: scratch_id.clone(),
        })?;
        scratch_boundary.create_directory(Path::new("hooks"))?;
        scratch_boundary.create_file(Path::new("empty-config"), &[], 0o600)?;
        let target = dos(scope.fs, scope.target)?;
        let source = dos(scope.fs, scope.source)?;
        let plan = PrivateWriterPlan::build(
            &PrivateWriterPaths {
                source_git_dir: &source,
                destination: &target,
                empty_hooks: &hooks,
                empty_config: &config,
            },
            scope.branch,
            scope.base,
            scope.identity,
        )?;
        let mut env: ChildEnvironment = environment
            .iter()
            .filter(|(name, _)| {
                ["PATH", "PATHEXT", "SystemRoot", "windir", "ComSpec"]
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed))
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        for (key, value) in [
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", config.to_str().ok_or_else(unproven)?),
            ("GIT_CONFIG_SYSTEM", config.to_str().ok_or_else(unproven)?),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            (
                "GIT_CEILING_DIRECTORIES",
                target
                    .parent()
                    .and_then(Path::to_str)
                    .ok_or_else(unproven)?,
            ),
            ("HOME", scratch.to_str().ok_or_else(unproven)?),
            ("TMP", scratch.to_str().ok_or_else(unproven)?),
            ("TEMP", scratch.to_str().ok_or_else(unproven)?),
        ] {
            env.insert(key.into(), value.into());
        }
        let target_id = scope.target_pin.identity().ok_or_else(unproven)?;
        if target_id.device != scratch_id.device {
            return Err(unproven());
        }
        let mut budget =
            WriterDiskBudget::new(&[target_id.device]).map_err(|_| failure("disk_coverage"))?;
        let mut sample = || {
            for pin in [scope.source_pin, scope.target_pin, scratch_pin.as_ref()] {
                pin.check()?;
            }
            let allocated = scope
                .fs
                .allocated_tree_bytes(&target, &target_id, left())?
                .checked_add(
                    scope
                        .fs
                        .allocated_tree_bytes(&scratch, &scratch_id, left())?,
                )
                .ok_or_else(|| failure("disk_accounting"))?;
            if allocated > scope.max_bytes {
                return Err(failure("disk_allowance"));
            }
            let (_, free) = scope.fs.disk_space(&target)?;
            budget
                .record(
                    elapsed(),
                    &[VolumeSample {
                        volume: target_id.device,
                        allocated,
                        free,
                    }],
                )
                .map_err(|reason| {
                    failure(match reason {
                        super::win_writer_budget::BudgetStop::Headroom => "disk_headroom",
                        super::win_writer_budget::BudgetStop::Allowance => "disk_allowance",
                        super::win_writer_budget::BudgetStop::Deadline => "disk_deadline",
                        _ => "disk_accounting",
                    })
                })?;
            Ok(())
        };
        for (index, command) in plan.commands.iter().enumerate() {
            let args = command
                .iter()
                .map(|arg| arg.to_str().map(str::to_owned).ok_or_else(unproven))
                .collect::<Result<Vec<_>, _>>()?;
            let out = runner
                .run_git_monitored(&target, &args, &env, left(), &mut sample, whose)
                .inspect_err(|error| {
                    in_doubt = error.details.get("reason")
                        == Some(&JsonValue::String("cleanup_unconfirmed".into()));
                })?;
            if out.exit_code != 0 {
                return Err(git_error("private writer", "private clone step refused"));
            }
            let actual = std::str::from_utf8(&out.stdout)
                .map_err(|_| unproven())?
                .trim();
            if (index == 3 && actual != format!("refs/heads/{}", scope.branch))
                || (index == 4 && actual != scope.base)
            {
                return Err(unproven());
            }
        }
        scope.source_pin.check()?;
        scope.target_pin.check()
    })();
    if in_doubt {
        return Err(failure("cleanup_unconfirmed"));
    }
    if !scope.parent.remove_tree_expect(scratch_leaf, &scratch_id)? {
        return Err(failure("cleanup_unconfirmed"));
    }
    result
}
