use wefton_contracts::platform_records::{
    BackendProbeResult, BackendProbeStatus, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus, PlatformDeadline, PlatformScope,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const INTERFACE_REVISION: &str = "S15-IF-2";
const SCHEMA_VERSION: u32 = 1;
const PROBE_BOUND_MS: u64 = 10_000;
const USER_NAMESPACES_SYSCTL: &str = "/proc/sys/user/max_user_namespaces";
const APPARMOR_USERNS_SYSCTL: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

/// The probe's bubblewrap words. Every entry point that starts the probe
/// uses this one function, so the sandbox mark cannot be forgotten.
/// Public for the `sandbox_mark_on_every_builder` test, which pins this
/// probe mark-free (host root) and executing nothing but true.
pub fn probe_argv(isolated_network: bool) -> Vec<String> {
    let mut args = vec![
        "--die-with-parent",
        // No controlling terminal, like every other sandbox: the
        // probe never reaches the terminal wefton started from.
        "--new-session",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ];
    if isolated_network {
        args.push("--unshare-net");
    }
    // No mark here: this probe runs against the host root (read-only or
    // shared), where no mount point may be created, and it execs only
    // /usr/bin/true: no person can act inside it. Sandboxes that carry
    // people get the mark from their own builders.
    args.extend(["--", "/usr/bin/true"]);
    args.into_iter().map(str::to_owned).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxProbeItem {
    ExactBinaries,
    NamespaceCreation,
    Mappings,
    KernelPolicy,
}

pub fn probe_item(
    candidate: crate::backend_registry::IsolationBackendKind,
    item: crate::linux_probe::LinuxProbeItem,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<
    wefton_contracts::platform_records::EnforcementCapabilityEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    let (component, _) = component_of(candidate)?;
    check_deadline(deadline)?;
    Ok(probe_with(component, item, deadline))
}

pub fn gather_prerequisites(
    candidate: crate::backend_registry::IsolationBackendKind,
    request: &wefton_contracts::platform_records::BackendProbeRequest,
) -> Result<
    Vec<wefton_contracts::platform_records::EnforcementCapabilityEvidence>,
    wefton_foundation::core_error::WeftonError,
> {
    let (component, _) = component_of(candidate)?;
    check_deadline(&request.deadline)?;
    let items = [
        LinuxProbeItem::ExactBinaries,
        LinuxProbeItem::NamespaceCreation,
        LinuxProbeItem::Mappings,
        LinuxProbeItem::KernelPolicy,
    ];
    Ok(items
        .into_iter()
        .map(|item| probe_with(component, item, &request.deadline))
        .collect())
}

pub(crate) fn verify_bubblewrap(
    executable: Option<&std::path::Path>,
    deadline: &PlatformDeadline,
    isolated_network: bool,
) -> Result<(), WeftonError> {
    check_deadline(deadline)?;
    let path = executable
        .filter(|path| path.is_absolute())
        .and_then(|path| path.to_str())
        .ok_or_else(|| {
            refusal(
                ErrorCode::Unsupported,
                "bubblewrap_preflight_path_missing",
                "retained bubblewrap executable is unavailable",
            )
        })?;
    let remaining = std::time::Duration::from_millis(deadline.remaining_ms.min(PROBE_BOUND_MS));
    let budget = deadline.absolute_not_after_utc.map_or(remaining, |end| {
        end.duration_since(crate::wall_now())
            .unwrap_or_default()
            .min(remaining)
    });
    if budget.is_zero() {
        return Err(refusal(
            ErrorCode::IoError,
            "deadline",
            "bubblewrap preflight deadline expired",
        ));
    }
    let args = probe_argv(isolated_network);
    // The probe is a sandbox start like any other: no filter, no probe.
    #[cfg(target_os = "linux")]
    {
        let filter = wefton_process::sealed_filter::SealedFilter::create().map_err(|_| {
            refusal(
                ErrorCode::Unsupported,
                "sandbox_seccomp_unavailable",
                "sandbox filter is unavailable",
            )
        })?;
        let mut sealed = vec!["--seccomp".to_owned(), filter.fd_number()];
        sealed.extend(args);
        wefton_process::runtime_probe::verify_backend_command_sealed(
            path,
            &sealed,
            budget,
            |command| filter.arm(command),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        wefton_process::runtime_probe::verify_backend_command(path, &args, budget)
    }
}

pub fn map_to_i01(
    candidate: crate::backend_registry::IsolationBackendKind,
    request: &wefton_contracts::platform_records::BackendProbeRequest,
    evidence: &[wefton_contracts::platform_records::EnforcementCapabilityEvidence],
) -> Result<
    wefton_contracts::platform_records::BackendProbeResult,
    wefton_foundation::core_error::WeftonError,
> {
    let (_, backend_id) = component_of(candidate)?;
    let mut refused = false;
    let mut unconfirmed = request.required_capabilities.is_empty();
    let mut fix_keys: Vec<String> = Vec::new();
    if unconfirmed {
        fix_keys.push("linux_probe.remedy.no_required_capability".to_string());
    }
    for required in &request.required_capabilities {
        let levels: Vec<&EnforcementCapabilityLevel> = evidence
            .iter()
            .filter(|entry| entry.name == *required)
            .map(|entry| &entry.level)
            .collect();
        let all_native = !levels.is_empty()
            && levels
                .iter()
                .all(|level| matches!(level, EnforcementCapabilityLevel::Native));
        if levels.iter().any(|level| {
            matches!(
                level,
                EnforcementCapabilityLevel::Absent | EnforcementCapabilityLevel::Partial
            )
        }) {
            refused = true;
        } else if !all_native {
            unconfirmed = true;
        }
        if !all_native {
            let key = format!("linux_probe.remedy.{required}");
            if !fix_keys.contains(&key) {
                fix_keys.push(key);
            }
        }
    }
    let status = if refused {
        BackendProbeStatus::Unsupported
    } else if unconfirmed {
        BackendProbeStatus::Unconfirmed
    } else {
        BackendProbeStatus::Supported
    };
    Ok(BackendProbeResult {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        scope: copy_scope(&request.scope),
        reason_code: request.reason_code.clone(),
        status,
        backend_id: backend_id.to_string(),
        observed_integration: None,
        os_version: None,
        interactive_session: InteractiveSessionStatus::Unconfirmed,
        capabilities: evidence.iter().map(copy_evidence).collect(),
        observed_at: crate::wall_now(),
        fix_keys,
    })
}

pub fn linux_probe_bound_ms() -> u64 {
    PROBE_BOUND_MS
}

fn component_of(
    candidate: crate::backend_registry::IsolationBackendKind,
) -> Result<(&'static str, &'static str), WeftonError> {
    use crate::backend_registry::IsolationBackendKind;
    match candidate {
        IsolationBackendKind::Bubblewrap => Ok(("bwrap", "linux-bubblewrap")),
        IsolationBackendKind::ProcessContainer => Err(refusal(
            ErrorCode::Unsupported,
            "unsupported",
            "isolation backend has no Linux prerequisite probe",
        )),
    }
}

fn check_deadline(deadline: &PlatformDeadline) -> Result<(), WeftonError> {
    if deadline.remaining_ms == 0 {
        Err(refusal(
            ErrorCode::IoError,
            "deadline",
            "isolation probe deadline already expired; no probe ran",
        ))
    } else if let Some(abs) = deadline.absolute_not_after_utc
        && abs <= crate::wall_now()
    {
        Err(refusal(
            ErrorCode::IoError,
            "deadline",
            "isolation probe deadline already expired; no probe ran",
        ))
    } else {
        Ok(())
    }
}

fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn probe_with(
    component: &str,
    item: LinuxProbeItem,
    deadline: &PlatformDeadline,
) -> EnforcementCapabilityEvidence {
    let (name, level, evidence_ref) = match item {
        LinuxProbeItem::ExactBinaries => {
            let level = if executable_on_path(component) {
                EnforcementCapabilityLevel::Native
            } else {
                EnforcementCapabilityLevel::Absent
            };
            (
                format!("{component}_binaries"),
                level,
                component.to_string(),
            )
        }
        LinuxProbeItem::NamespaceCreation => {
            let remaining =
                std::time::Duration::from_millis(deadline.remaining_ms.min(PROBE_BOUND_MS));
            let budget = deadline
                .absolute_not_after_utc
                .map(|end| {
                    end.duration_since(crate::wall_now())
                        .unwrap_or_default()
                        .min(remaining)
                })
                .unwrap_or(remaining);
            let (level, evidence) = match read_host_text(USER_NAMESPACES_SYSCTL).as_deref() {
                Some("0") => (EnforcementCapabilityLevel::Absent, "max_user_namespaces"),
                _ if wefton_process::runtime_probe::verify_linux_namespaces(budget) => {
                    (EnforcementCapabilityLevel::Native, "linux_unshare_verified")
                }
                _ => (
                    EnforcementCapabilityLevel::Unverified,
                    "linux_unshare_unverified",
                ),
            };
            ("namespaces".to_string(), level, evidence.to_string())
        }
        LinuxProbeItem::Mappings => (
            "mappings".to_string(),
            EnforcementCapabilityLevel::Unverified,
            "uid_map".to_string(),
        ),
        LinuxProbeItem::KernelPolicy => {
            let level = match read_host_text(APPARMOR_USERNS_SYSCTL).as_deref() {
                Some("1") => EnforcementCapabilityLevel::Absent,
                _ => EnforcementCapabilityLevel::Unverified,
            };
            (
                "kernel_policy".to_string(),
                level,
                "apparmor_restrict_unprivileged_userns".to_string(),
            )
        }
    };
    EnforcementCapabilityEvidence {
        name,
        level,
        evidence_ref,
        preserved_gpu_semantics: Vec::new(),
    }
}

fn executable_on_path(component: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(component).is_file()))
}

fn read_host_text(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

fn copy_scope(scope: &PlatformScope) -> PlatformScope {
    PlatformScope {
        os: scope.os.clone(),
        user_identity: scope.user_identity.clone(),
        data_dir_identity: scope.data_dir_identity.clone(),
        project_id: scope.project_id.clone(),
    }
}

fn copy_evidence(entry: &EnforcementCapabilityEvidence) -> EnforcementCapabilityEvidence {
    let level = match &entry.level {
        EnforcementCapabilityLevel::Native => EnforcementCapabilityLevel::Native,
        EnforcementCapabilityLevel::Partial => EnforcementCapabilityLevel::Partial,
        EnforcementCapabilityLevel::Absent => EnforcementCapabilityLevel::Absent,
        EnforcementCapabilityLevel::Unverified => EnforcementCapabilityLevel::Unverified,
    };
    EnforcementCapabilityEvidence {
        name: entry.name.clone(),
        level,
        evidence_ref: entry.evidence_ref.clone(),
        preserved_gpu_semantics: Vec::new(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod probe_tests {
    /// The host preflight probe runs sealed: through the real
    /// `verify_bubblewrap`, which carries the product filter. A probe
    /// without the filter (or with an unarmed one) fails the spawn and
    /// turns this red.
    #[test]
    fn preflight_probe_runs_sealed() {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        if !std::path::Path::new("/usr/bin/bwrap").is_file() {
            eprintln!("SKIP sealed preflight: bwrap is not installed");
            return;
        }
        let namespaces = std::process::Command::new("/usr/bin/bwrap")
            .args(["--ro-bind", "/", "/", "--", "/bin/true"])
            .output();
        if !matches!(&namespaces, Ok(output) if output.status.success()) {
            eprintln!("SKIP sealed preflight: bubblewrap namespaces unavailable");
            return;
        }
        let deadline = PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        };
        super::verify_bubblewrap(
            Some(std::path::Path::new("/usr/bin/bwrap")),
            &deadline,
            false,
        )
        .expect("the sealed preflight probe runs");
    }
}
