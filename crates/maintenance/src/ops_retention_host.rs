#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PruneTarget {
    Data,
    Images,
    Worktrees,
    Containers,
}

pub fn parse_prune_include(
    _include: Option<&str>,
) -> Result<Vec<crate::ops_retention_host::PruneTarget>, wefton_foundation::core_error::WeftonError>
{
    use crate::ops_retention_host::PruneTarget;
    let Some(text) = _include else {
        return Ok(vec![
            PruneTarget::Data,
            PruneTarget::Images,
            PruneTarget::Worktrees,
            PruneTarget::Containers,
        ]);
    };
    let mut targets = Vec::new();
    for name in text.split(',') {
        let target = match name.trim() {
            "data" => PruneTarget::Data,
            "images" => PruneTarget::Images,
            "worktrees" => PruneTarget::Worktrees,
            "containers" => PruneTarget::Containers,
            other => {
                return Err(host_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    &format!(
                        "unknown prune include: {other} (expected data,images,worktrees,containers) / 不明的 prune include：{other}（應為 data、images、worktrees、containers）"
                    ),
                    "usage_error",
                ));
            }
        };
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    if targets.is_empty() {
        return Err(host_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "empty prune include (expected data,images,worktrees,containers) / 空的 prune include（應為 data、images、worktrees、containers）",
            "usage_error",
        ));
    }
    Ok(targets)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeKeptReason {
    AgentActive,
    WithinRetentionPeriod,
    GitUnavailable,
    UncommittedChanges,
    UnmergedOrUnpushedCommits,
    WorktreeStateUnknown,
    OpenTask,
    /// A process works in the folder: a turn, or a person who opened it.
    InUse,
    /// Files git ignores, other than build output, keep it for a week.
    IgnoredFiles,
    /// A submodule or a repository inside it, whose work no commit holds.
    NestedRepository,
    /// The first day after the first pass: nothing is removed yet.
    FirstPass,
    /// A person put `.wefton-keep` into it.
    KeptByPerson,
    /// Staging the working tree would discard an index-only version.
    StagedChanges,
    /// No seat owns it (after a crash the seat is unknown): kept and told,
    /// never removed by itself.
    SeatUnknown,
    /// This pass reached its limit of time or number; the next pass goes on.
    Deferred,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptWorktree {
    pub path: std::path::PathBuf,
    pub reason: crate::ops_retention_host::WorktreeKeptReason,
    pub busy: Option<bool>,
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostStepSkip {
    CrossDataDirImageUseUnknown,
    ImageUsePendingUnknown,
    ImageInventoryUnknown,
    RunningInventoryUnknown,
    ContainerImageInventoryUnknown,
    ImageUseUnknown,
    ContainerInventoryUnknown,
    AgentInventoryUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRemovalFailure {
    pub path: std::path::PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRetentionResult {
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub removed: Vec<std::path::PathBuf>,
    pub kept: Vec<crate::ops_retention_host::KeptWorktree>,
    /// Unreadable task fields found during inventory or a locked recheck.
    /// A task is counted once, separately from the folders it protects.
    pub kept_tasks: std::collections::BTreeSet<String>,
    pub failed: Vec<crate::ops_retention_host::WorktreeRemovalFailure>,

    pub bound_reached: bool,
    pub cache_records: u64,
    pub cache_bytes_removed: u64,
    pub skipped: Option<crate::ops_retention_host::HostStepSkip>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ByteFigure {
    Bytes(u64),
    SharedNotSummed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemDf {
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageClassCount {
    pub count: u64,
    pub bytes: crate::ops_retention_host::ByteFigure,
    pub names: Vec<String>,
    pub truncated: bool,
    pub removable_after: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageClasses {
    pub protected: crate::ops_retention_host::ImageClassCount,
    pub unrecognized: crate::ops_retention_host::ImageClassCount,
    pub too_young: crate::ops_retention_host::ImageClassCount,
    pub grace: crate::ops_retention_host::ImageClassCount,
    pub unknown_project: crate::ops_retention_host::ImageClassCount,
    pub removable: crate::ops_retention_host::ImageClassCount,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageBuildCacheSkip {
    pub records: u64,
    pub skipped: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageCachePruned {
    pub removed: Vec<wefton_foundation::core_error::JsonValue>,
    pub build_cache: crate::ops_retention_host::ImageBuildCacheSkip,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImagePruneDetail {
    pub tags: Vec<String>,
    pub tags_truncated: bool,
    pub classes: crate::ops_retention_host::ImageClasses,
    pub grace_period_ends_at: Option<std::time::SystemTime>,
    pub cache_pruned: crate::ops_retention_host::ImageCachePruned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerKept {
    pub records: u64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeClassCount {
    pub count: u64,
    pub bytes: Option<u64>,
    pub error: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeClasses {
    pub login: crate::ops_retention_host::VolumeClassCount,
    pub active_agent: crate::ops_retention_host::VolumeClassCount,
    pub expired_agent: crate::ops_retention_host::VolumeClassCount,
    pub unknown_data_dir: crate::ops_retention_host::VolumeClassCount,
    pub inspect_failed: crate::ops_retention_host::VolumeClassCount,
    pub non_wefton: crate::ops_retention_host::VolumeClassCount,
    pub in_use: crate::ops_retention_host::VolumeClassCount,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownDataDirVolume {
    pub name: String,
    pub created_at: Option<std::time::SystemTime>,
    pub days_until_removable: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerPruneDetail {
    pub containers: Vec<String>,
    pub kept: Option<crate::ops_retention_host::ContainerKept>,
    pub volumes: Vec<String>,
    pub volume_classes: crate::ops_retention_host::VolumeClasses,
    pub volumes_kept_reason: Option<String>,
    pub unknown_data_dir_volumes: Vec<crate::ops_retention_host::UnknownDataDirVolume>,
    pub unknown_data_dir_volumes_truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageRetentionResult {
    pub records: u64,
    pub bytes_before: crate::ops_retention_host::ByteFigure,
    pub bytes_after: crate::ops_retention_host::ByteFigure,
    pub system_df: Option<crate::ops_retention_host::SystemDf>,
    pub skipped: Option<crate::ops_retention_host::HostStepSkip>,
    pub detail: Option<crate::ops_retention_host::ImagePruneDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerRetentionResult {
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub skipped: Option<crate::ops_retention_host::HostStepSkip>,
    pub detail: Option<crate::ops_retention_host::ContainerPruneDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialCounts {
    pub containers: u64,
    pub volumes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HostStepOutcome {
    Images(crate::ops_retention_host::ImageRetentionResult),
    Containers(crate::ops_retention_host::ContainerRetentionResult),
    Worktrees(crate::ops_retention_host::WorktreeRetentionResult),
    Data(crate::ops_retention_data::DataRetentionResult),
    Deadline {
        partial: crate::ops_retention_host::PartialCounts,
    },
    EngineTimeout,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostRetentionResult {
    pub dry_run: bool,
    pub counts: std::collections::BTreeMap<String, crate::ops_retention_host::HostStepOutcome>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostRetentionRequest {
    pub data_dir: std::path::PathBuf,
    pub project: wefton_feature_ports::projects::ProjectRecord,
    pub actor: String,
    pub dry_run: bool,
    pub include: Vec<crate::ops_retention_host::PruneTarget>,
    pub host_root: Option<std::path::PathBuf>,
    pub lock_held: bool,
    pub now: std::time::SystemTime,
}

pub fn same_protected_path(
    _filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    _candidate: &std::path::Path,
    _protected: &std::path::Path,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let candidate = _filesystem.real_path(_candidate)?;
    let protected = _filesystem.real_path(_protected)?;
    if protected_equal(&candidate, &protected) {
        return Ok(true);
    }
    Ok(candidate
        .ancestors()
        .skip(1)
        .any(|ancestor| protected_equal(ancestor, &protected)))
}

fn protected_equal(a: &std::path::Path, b: &std::path::Path) -> bool {
    if cfg!(windows) {
        fold_components(a) == fold_components(b)
    } else {
        a == b
    }
}

fn fold_components(path: &std::path::Path) -> Vec<String> {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

fn data_project_with_effective_limits(
    project: &wefton_feature_ports::projects::ProjectRecord,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::JsonValue;
    let stored = match &project.policy {
        JsonValue::Object(policy) => policy
            .get("limits")
            .cloned()
            .unwrap_or(JsonValue::Object(std::collections::BTreeMap::new())),
        JsonValue::Null => JsonValue::Object(std::collections::BTreeMap::new()),
        _ => {
            return Err(host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "retention policy limits must resolve to an object",
                "retention_policy_invalid",
            ));
        }
    };
    let effective =
        wefton_policy_rules::policy_limits::retention_limits_of(&stored).map_err(|error| {
            host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                &error.message,
                "retention_policy_invalid",
            )
        })?;
    let mut limits = match stored {
        JsonValue::Object(limits) => limits,
        _ => std::collections::BTreeMap::new(),
    };
    limits.insert("retention".to_string(), effective);
    let mut policy = match &project.policy {
        JsonValue::Object(policy) => policy.clone(),
        JsonValue::Null => std::collections::BTreeMap::new(),
        _ => {
            return Err(host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "retention policy limits must resolve to an object",
                "retention_policy_invalid",
            ));
        }
    };
    policy.insert("limits".to_string(), JsonValue::Object(limits));
    Ok(wefton_feature_ports::projects::ProjectRecord {
        id: project.id.clone(),
        name: project.name.clone(),
        repo: project.repo.clone(),
        policy: JsonValue::Object(policy),
        created_at: project.created_at,
    })
}

pub fn prune_host_resources(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _request: &crate::ops_retention_host::HostRetentionRequest,
) -> Result<
    crate::ops_retention_host::HostRetentionResult,
    wefton_foundation::core_error::WeftonError,
> {
    use crate::ops_retention_host::{
        ByteFigure, ContainerRetentionResult, HostRetentionResult, HostStepOutcome, HostStepSkip,
        ImageRetentionResult, PruneTarget,
    };
    let _ = _engine;
    let mut result = HostRetentionResult {
        dry_run: _request.dry_run,
        counts: std::collections::BTreeMap::new(),
    };
    if _request.include.contains(&PruneTarget::Images) {
        result.counts.insert(
            "images".to_string(),
            HostStepOutcome::Images(ImageRetentionResult {
                records: 0,
                bytes_before: ByteFigure::Bytes(0),
                bytes_after: ByteFigure::Bytes(0),
                system_df: None,
                skipped: Some(HostStepSkip::ImageInventoryUnknown),
                detail: None,
            }),
        );
    }
    if _request.include.contains(&PruneTarget::Containers) {
        result.counts.insert(
            "containers".to_string(),
            HostStepOutcome::Containers(ContainerRetentionResult {
                records: 0,
                bytes_before: 0,
                bytes_after: 0,
                skipped: Some(HostStepSkip::ContainerInventoryUnknown),
                detail: None,
            }),
        );
    }
    if _request.include.contains(&PruneTarget::Worktrees) {
        let worktrees = prune_worktrees(_state, _process, _agents, _request)?;
        result.counts.insert(
            "worktrees".to_string(),
            HostStepOutcome::Worktrees(worktrees),
        );
    }
    if _request.include.contains(&PruneTarget::Data) {
        let data_request = crate::ops_retention_data::DataRetentionRequest {
            data_dir: _request.data_dir.clone(),
            project: data_project_with_effective_limits(&_request.project)?,
            actor: _request.actor.clone(),
            dry_run: _request.dry_run,
            now: _request.now,
        };
        let data = match _state.project_store(&_request.project.id) {
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound => {
                crate::ops_retention_data::DataRetentionResult {
                    dry_run: _request.dry_run,
                    skipped: Some(
                        crate::ops_retention_data::RetentionSkip::ProjectStoreUnavailable,
                    ),
                    reason: Some("project_store_unavailable".to_string()),
                    counts: std::collections::BTreeMap::new(),
                    plugin_state: None,
                }
            }
            Err(error) => return Err(error),
            Ok(_) => crate::ops_retention_data::prune_scheduled_host_data_dir(
                _state,
                _agents,
                &data_request,
            )?,
        };
        result
            .counts
            .insert("data".to_string(), HostStepOutcome::Data(data));
    }
    Ok(result)
}

#[path = "ops_host_worktrees.rs"]
pub(crate) mod worktrees;
use worktrees::prune_worktrees;

#[cfg(test)]
mod host_path_tests {
    use super::fold_components;

    #[test]
    fn folded_components_ignore_case_and_trailing_separators() {
        let upper = fold_components(std::path::Path::new("/Foo/Bar/"));
        let lower = fold_components(std::path::Path::new("/foo/bar"));
        assert_eq!(upper, lower, "case and trailing separators normalize away");
        let nested = fold_components(std::path::Path::new("/foo/bar/baz"));
        assert_ne!(lower, nested, "different depths stay different");
        assert!(
            fold_components(std::path::Path::new("/Repo")).contains(&"repo".to_string()),
            "names fold to lowercase"
        );
    }
}

fn host_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaintenancePruneResult {
    pub dry_run: bool,
    pub data: Option<crate::ops_retention_data::DataRetentionResult>,
    pub host: Option<crate::ops_retention_host::HostRetentionResult>,
}

pub fn run_maintenance_prune(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _request: &crate::ops_retention_host::HostRetentionRequest,
) -> Result<
    crate::ops_retention_host::MaintenancePruneResult,
    wefton_foundation::core_error::WeftonError,
> {
    use crate::ops_retention_host::{MaintenancePruneResult, PruneTarget};
    let mut result = MaintenancePruneResult {
        dry_run: _request.dry_run,
        data: None,
        host: None,
    };
    if _request.include.contains(&PruneTarget::Data) {
        let data_request = crate::ops_retention_data::DataRetentionRequest {
            data_dir: _request.data_dir.clone(),
            project: _request.project.clone(),
            actor: _request.actor.clone(),
            dry_run: _request.dry_run,
            now: _request.now,
        };
        result.data = Some(crate::ops_retention_data::run_retention_prune(
            _state,
            _agents,
            &data_request,
        )?);
    }
    if _request.include.iter().any(|target| {
        matches!(
            target,
            PruneTarget::Images | PruneTarget::Worktrees | PruneTarget::Containers
        )
    }) {
        result.host = Some(prune_host_resources(
            _state, _process, _engine, _agents, _request,
        )?);
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueSkip {
    Initialized,
    NotDue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DueCheck {
    pub skipped: Option<crate::ops_retention_host::DueSkip>,
    pub result: Option<crate::ops_retention_host::HostRetentionResult>,
}

fn deferred(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([
            (
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(reason.to_string()),
            ),
            (
                "message_zh_tw".to_string(),
                wefton_foundation::core_error::JsonValue::String("本版本不支援".to_string()),
            ),
        ]),
    }
}

pub fn run_host_retention_if_due(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _request: &crate::ops_retention_host::HostRetentionRequest,
) -> Result<crate::ops_retention_host::DueCheck, wefton_foundation::core_error::WeftonError> {
    Err(deferred("host_retention_due_check_not_in_first_release"))
}
