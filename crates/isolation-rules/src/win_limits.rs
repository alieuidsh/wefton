#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitResource {
    Memory,
    Cpu,
    Pids,
    LaunchTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnforcementKind {
    HardCap,
    SampledBreach,
    Deadline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveLimit {
    pub resource: crate::win_limits::LimitResource,
    pub memory: Option<String>,
    pub cpus: Option<f64>,
    pub pids_limit: Option<u64>,
    pub timeout_ms: u64,
    pub enforcement: crate::win_limits::EnforcementKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreachAction {
    pub resource: crate::win_limits::LimitResource,
    pub close_mode: wefton_contracts::platform_tree_records::TreeCloseMode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TopLevelLimits {
    pub memory: Option<String>,
    pub cpus: Option<f64>,
    pub pids_limit: Option<u64>,
}

pub fn resolve_effective_limit(
    role_override: Option<&crate::iso_policy::RoleOverrides>,
    top_level: Option<&crate::win_limits::TopLevelLimits>,
    host_adjusted: &crate::iso_policy::RoleLimits,
    resource: crate::win_limits::LimitResource,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
) -> Result<crate::win_limits::EffectiveLimit, wefton_foundation::core_error::WeftonError> {
    let timeout_ms = role_override
        .and_then(|over| over.timeout_ms)
        .unwrap_or(host_adjusted.timeout_ms);
    let memory = || {
        role_override
            .and_then(|over| over.memory.clone())
            .or_else(|| top_level.and_then(|top| top.memory.clone()))
            .unwrap_or_else(|| host_adjusted.memory.clone())
    };
    let cpus = || {
        role_override
            .and_then(|over| over.cpus)
            .or_else(|| top_level.and_then(|top| top.cpus))
            .unwrap_or(host_adjusted.cpus)
    };
    let pids_limit = || {
        role_override
            .and_then(|over| over.pids_limit)
            .or_else(|| top_level.and_then(|top| top.pids_limit))
            .unwrap_or(host_adjusted.pids_limit)
    };
    if matches!(resource, crate::win_limits::LimitResource::LaunchTimeout) {
        return Ok(crate::win_limits::EffectiveLimit {
            resource,
            memory: None,
            cpus: None,
            pids_limit: None,
            timeout_ms,
            enforcement: crate::win_limits::EnforcementKind::Deadline,
        });
    }

    let job_capped = matches!(
        tree.supervision_mechanism,
        wefton_contracts::platform_tree_records::SupervisionMechanism::Job
            | wefton_contracts::platform_tree_records::SupervisionMechanism::JobAndWatchdog
    ) && matches!(
        tree.assignment_status,
        wefton_contracts::platform_tree_records::AssignmentStatus::Verified
    );
    if !job_capped {
        return Err(sampled_fallback_refusal(&resource, tree));
    }
    let (resolved, memory, cpus, pids_limit) = match resource {
        crate::win_limits::LimitResource::Memory => (
            crate::win_limits::LimitResource::Memory,
            Some(memory()),
            None,
            None,
        ),
        crate::win_limits::LimitResource::Cpu => (
            crate::win_limits::LimitResource::Cpu,
            None,
            Some(cpus()),
            None,
        ),
        crate::win_limits::LimitResource::Pids => (
            crate::win_limits::LimitResource::Pids,
            None,
            None,
            Some(pids_limit()),
        ),
        crate::win_limits::LimitResource::LaunchTimeout => unreachable!("checked above"),
    };
    Ok(crate::win_limits::EffectiveLimit {
        resource: resolved,
        memory,
        cpus,
        pids_limit,
        timeout_ms,
        enforcement: crate::win_limits::EnforcementKind::HardCap,
    })
}

fn sampled_fallback_refusal(
    resource: &crate::win_limits::LimitResource,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    crate::iso_policy::fail(
        ErrorCode::Unsupported,
        "not supported in this release",
        vec![
            (
                "reason",
                JsonValue::String("win_limits_not_in_first_release".into()),
            ),
            (
                "resource",
                JsonValue::String(format!("{resource:?}").to_lowercase()),
            ),
            ("enforcement", JsonValue::String("sampled".into())),
            (
                "mechanism",
                JsonValue::String(format!("{:?}", tree.supervision_mechanism).to_lowercase()),
            ),
            (
                "assignment",
                JsonValue::String(tree.assignment_status.as_str().into()),
            ),
        ],
    )
}

pub fn breach_action(
    resource: crate::win_limits::LimitResource,
    enforcement: crate::win_limits::EnforcementKind,
    consecutive_samples: u32,
) -> Option<crate::win_limits::BreachAction> {
    let event = matches!(
        (&resource, &enforcement),
        (
            crate::win_limits::LimitResource::Memory
                | crate::win_limits::LimitResource::Cpu
                | crate::win_limits::LimitResource::Pids,
            crate::win_limits::EnforcementKind::HardCap,
        ) | (
            crate::win_limits::LimitResource::LaunchTimeout,
            crate::win_limits::EnforcementKind::Deadline,
        )
    );

    let sampled = match (&resource, &enforcement) {
        (
            crate::win_limits::LimitResource::Memory | crate::win_limits::LimitResource::Cpu,
            crate::win_limits::EnforcementKind::SampledBreach,
        ) => consecutive_samples >= 5,
        (
            crate::win_limits::LimitResource::Pids,
            crate::win_limits::EnforcementKind::SampledBreach,
        ) => consecutive_samples >= 1,
        _ => false,
    };
    if !(event || sampled) {
        return None;
    }
    Some(crate::win_limits::BreachAction {
        resource: resource.clone(),
        close_mode: wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
        message: render_breach(None, &resource),
    })
}

pub fn breach_message(
    sandbox_file: &std::path::Path,
    resource: crate::win_limits::LimitResource,
) -> String {
    render_breach(Some(&sandbox_file.display().to_string()), &resource)
}

fn render_breach(
    sandbox_file: Option<&str>,
    resource: &crate::win_limits::LimitResource,
) -> String {
    use crate::win_limits::LimitResource;
    let short = match resource {
        LimitResource::Memory => (
            "The container exceeded its memory limit.",
            "容器超出記憶體上限。",
        ),
        LimitResource::Cpu => (
            "The container exceeded its CPU limit.",
            "容器超出 CPU 上限。",
        ),
        LimitResource::Pids => (
            "The container exceeded its process-count limit.",
            "容器超出處理程序數量上限。",
        ),
        LimitResource::LaunchTimeout => ("The launch exceeded its timeout.", "啟動超出時間上限。"),
    };
    let Some(path) = sandbox_file else {
        return format!("{} / {}", short.0, short.1);
    };
    // Every command renders from the command table. Memory and CPU have
    // a project value that wins over the sandbox file; the process count
    // and the launch timeout live in the sandbox file alone, with no
    // apply command, so their remedy names the file and the inspect line.
    use wefton_contracts::printed_commands::PrintedCommand;
    let set = |key: &str| {
        PrintedCommand::limits_set_for(&format!("{key}.<role>=<value>"), "<id>", "human:<name>")
            .render("wefton.cmd")
    };
    let inspect = PrintedCommand::limits_spaces(None).render("wefton.cmd");
    let (en, zh) = match resource {
        LimitResource::Memory => (
            format!(
                "{} Raise the memory limit with: {}, which wins over the sandbox file '{path}'.",
                short.0,
                set("memory"),
            ),
            format!(
                "{}請執行以下命令提高記憶體上限（專案設定優先於 sandbox 檔案 '{path}'）：{}",
                short.1,
                set("memory"),
            ),
        ),
        LimitResource::Cpu => (
            format!(
                "{} Raise the CPU limit with: {}, which wins over the sandbox file '{path}'.",
                short.0,
                set("cpu"),
            ),
            format!(
                "{}請執行以下命令提高 CPU 上限（專案設定優先於 sandbox 檔案 '{path}'）：{}",
                short.1,
                set("cpu"),
            ),
        ),
        LimitResource::Pids => (
            format!(
                "{} Raise the process-count limit in the sandbox file '{path}'. Inspect with: {inspect}.",
                short.0,
            ),
            format!(
                "{}請在 sandbox 檔案 '{path}' 中提高處理程序數量上限，並以 `{inspect}` 查看。",
                short.1,
            ),
        ),
        LimitResource::LaunchTimeout => (
            format!(
                "{} Raise the launch timeout in the sandbox file '{path}'. Inspect with: {inspect}.",
                short.0,
            ),
            format!(
                "{}請在 sandbox 檔案 '{path}' 中提高啟動逾時，並以 `{inspect}` 查看。",
                short.1,
            ),
        ),
    };
    format!("{en} / {zh}")
}

pub fn sample_period_ms() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "win_limits_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn sustained_sample_count() -> Result<u32, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "win_limits_not_in_first_release".into(),
            ),
        )]),
    })
}
