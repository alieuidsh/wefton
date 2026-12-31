//! Host side of the O01 canary: gathers the protected-path list, makes a
//! scratch workspace in the data directory and turns probe results into faults.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::linux_exec::HostMask;
use wefton_isolation_backends::sandbox_canary::{
    self, CHECK_GIT, CHECK_NETWORK, CHECK_RED, CHECK_WRITE, CheckResult, Outcome, ProbeRequest,
};

use super::faults::Item;

/// The host paths the sandbox probe should check.
pub(crate) trait RedList {
    fn red_paths(&self, data_dir: &Path) -> Result<Vec<HostMask>, WeftonError>;
}

/// Use the same catalogue and login inventory as the Linux launcher.
pub(crate) struct TodayRedList;

impl RedList for TodayRedList {
    fn red_paths(&self, data_dir: &Path) -> Result<Vec<HostMask>, WeftonError> {
        let inventory =
            wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot()?;
        let data = data_dir.to_str().ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "data directory is not UTF-8".into(),
            details: Default::default(),
        })?;
        let mut masks = super::super::n01_process::host_view_masks(
            &wefton_isolation_rules::mount_plan::HostMaskInputs {
                user_homes: &inventory.user_homes,
                data_dir: data,
                login_dirs: &inventory.login_dirs,
                host_login_dir: None,
            },
            &[],
            &[],
            &[],
        )?;
        for mask in inventory.bwrap_login_masks() {
            if !masks.iter().any(|seen| seen.path == mask.path) {
                masks.push(mask);
            }
        }
        // No home folder is in a sandbox: asked, never planned.
        for home in wefton_isolation_backends::home_view::hidden_homes(&inventory.user_homes) {
            if !masks.iter().any(|seen| seen.path == home) {
                masks.push(HostMask {
                    path: home,
                    directory: true,
                    from: None,
                });
            }
        }
        Ok(masks)
    }
}

pub(crate) struct CanaryConfig {
    pub(crate) path_var: Option<OsString>,
    pub(crate) connect: String,
    pub(crate) deadline: Duration,
    /// Diagnostic: plants an entry that blocks the write check so a run can show
    /// the fault path end to end (`WEFTON_CANARY_PLANT_WRITE_FAULT=1`).
    pub(crate) plant_write_fault: bool,
}

/// Test builds only: whether the canary plants a write fault. A
/// release build never names the variable, so it can never plant one.
#[cfg(feature = "test-runtime")]
fn plant_write_fault_from_env() -> bool {
    std::env::var_os("WEFTON_CANARY_PLANT_WRITE_FAULT").is_some()
}

/// Release builds never plant a write fault.
#[cfg(not(feature = "test-runtime"))]
fn plant_write_fault_from_env() -> bool {
    false
}

impl CanaryConfig {
    /// `WEFTON_CANARY_CONNECT` replaces the default endpoint (the vendor API a
    /// turn needs) for offline hosts and tests.
    pub(crate) fn from_env() -> Self {
        Self {
            path_var: std::env::var_os("PATH"),
            connect: std::env::var("WEFTON_CANARY_CONNECT")
                .unwrap_or_else(|_| "api.openai.com:443".into()),
            // Nothing is started unchecked while the probe runs, and a busy
            // computer needs far more than a few seconds for it.
            deadline: Duration::from_secs(60),
            plant_write_fault: plant_write_fault_from_env(),
        }
    }
}

pub(crate) struct CanaryResult {
    pub(crate) skipped: bool,
    pub(crate) faults: Vec<Item>,
    pub(crate) checks: Vec<CheckResult>,
    pub(crate) ran: bool,
    pub(crate) elapsed_ms: u128,
    pub(crate) cgroup_warning: Option<&'static str>,
}

impl CanaryResult {
    /// `doctor --no-canary`: host checks only, for machines where starting a
    /// sandbox is unwanted or the output must not depend on the host's bwrap.
    pub(crate) fn skipped() -> Self {
        Self {
            skipped: true,
            faults: Vec::new(),
            checks: Vec::new(),
            ran: false,
            elapsed_ms: 0,
            cgroup_warning: None,
        }
    }
}

fn scratch_dir(data_dir: &Path) -> std::io::Result<PathBuf> {
    let base = if data_dir.is_dir() {
        data_dir.canonicalize()?
    } else {
        std::env::temp_dir()
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let path = base.join(format!(".canary-{}-{nanos}", std::process::id()));
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// The canary's warning in the person's language only: the
/// degraded-CPU marker becomes the one-language warning, anything else
/// (the scope-less caveat) passes through as it was carried.
pub(crate) fn render_cgroup_warning(warning: Option<&'static str>) -> Option<&'static str> {
    warning.map(|text| {
        if text == wefton_isolation_backends::bwrap_launch::CPU_SHARE_DEGRADED {
            wefton_cli::ui_text::pick(
                wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_EN,
                wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_ZH,
            )
        } else {
            text
        }
    })
}

fn fault_of(check: &CheckResult) -> Option<Item> {
    if check.ok {
        return None;
    }
    let code = match check.id.as_str() {
        CHECK_WRITE => "sandbox_write_failed",
        CHECK_RED => "red_paths_readable",
        CHECK_GIT if check.detail.starts_with("missing:") => "shell_git_missing",
        CHECK_GIT if check.detail.starts_with("too_old:") => "shell_git_too_old",
        CHECK_GIT => "shell_git_failed",
        CHECK_NETWORK => "network_unreachable",
        _ => "sandbox_launch_failed",
    };
    Some(Item::new(code, check.detail.clone()))
}

/// The default worker seat is the machine probe. Keep the pool already
/// configured for this installation when checking its availability.
pub(crate) fn seat_probe_limits(
    data_dir: &Path,
) -> Result<wefton_isolation_backends::bwrap_launch::ScopeLimits, WeftonError> {
    use wefton_isolation_backends::bwrap_launch::ScopeLimits;
    use wefton_isolation_rules::space_budget::{HostCaps, resolve};
    let budget = resolve(&JsonValue::Null, None, "worker", &HostCaps::linux())?;
    ScopeLimits::from_policy(
        &budget.memory.value,
        budget.processes.amount,
        budget.cpu_cores,
    )
    .map(|limits| {
        limits
            .with_pool_share(None, budget.cpu_weight)
            .with_run_slice(data_dir.to_path_buf(), budget.cpu_quota_bp, false)
    })
    .map_err(|error| WeftonError {
        code: ErrorCode::InvalidInput,
        message: error.to_string(),
        details: Default::default(),
    })
}

pub(crate) fn run(data_dir: &Path, red: &dyn RedList, config: &CanaryConfig) -> CanaryResult {
    let _canary_phase = wefton_foundation::setup_timing::phase("canary_run");
    let started = Instant::now();
    let finish = |faults: Vec<Item>, checks: Vec<CheckResult>, ran: bool| CanaryResult {
        skipped: false,
        faults,
        checks,
        ran,
        elapsed_ms: started.elapsed().as_millis(),
        cgroup_warning: None,
    };
    let Some(bwrap) = sandbox_canary::find_bwrap(config.path_var.clone()) else {
        return finish(
            vec![Item::new("bwrap_missing", "PATH has no bwrap")],
            vec![],
            false,
        );
    };
    let masks = {
        let mut walk = wefton_foundation::setup_timing::phase("red_list_walk");
        match red.red_paths(data_dir) {
            Ok(masks) => {
                walk.detail_with(|| format!("masks={}", masks.len()));
                masks
            }
            Err(error) => {
                let detail = match error.details.get("reason") {
                    Some(wefton_foundation::core_error::JsonValue::String(reason))
                        if reason.starts_with("red_list_") =>
                    {
                        format!("{reason}: {}", error.message)
                    }
                    _ => error.message,
                };
                return finish(
                    vec![Item::new("red_list_unavailable", detail)],
                    vec![],
                    false,
                );
            }
        }
    };
    let limits = match seat_probe_limits(data_dir) {
        Ok(limits) => limits,
        Err(error) => {
            return finish(
                vec![Item::new("sandbox_launch_failed", error.message)],
                vec![],
                false,
            );
        }
    };
    let workspace = match scratch_dir(data_dir) {
        Ok(path) => path,
        Err(error) => {
            return finish(
                vec![Item::new(
                    "data_dir_unusable",
                    format!("scratch workspace: {error}"),
                )],
                vec![],
                false,
            );
        }
    };
    if config.plant_write_fault {
        let _ = std::fs::create_dir(workspace.join(sandbox_canary::WRITE_PROBE_FILE));
    }
    let (outcome, cgroup_warning) = {
        let _probe_phase = wefton_foundation::setup_timing::phase("probe_spawn");
        sandbox_canary::run_with_scope_report(
            &ProbeRequest {
                bwrap: &bwrap,
                workspace: &workspace,
                masks: &masks,
                connect: &config.connect,
                deadline: config.deadline,
                data_dir,
            },
            limits,
        )
    };
    let _ = std::fs::remove_dir_all(&workspace);
    let mut result = match outcome {
        Outcome::Ran(checks) => {
            let faults = checks.iter().filter_map(fault_of).collect();
            finish(faults, checks, true)
        }
        Outcome::LaunchFailed { reason, detail } => {
            let detail = if reason == "sandbox_namespace_denied" {
                format!("bwrap={}; {detail}", bwrap.display())
            } else {
                detail
            };
            finish(vec![Item::new(reason, detail)], vec![], false)
        }
        Outcome::TimedOut => finish(
            vec![Item::new(
                "sandbox_probe_timeout",
                format!("{} s", config.deadline.as_secs()),
            )],
            vec![],
            false,
        ),
        Outcome::Garbled(detail) => finish(
            vec![Item::new("sandbox_probe_garbled", detail)],
            vec![],
            false,
        ),
    };
    result.cgroup_warning = render_cgroup_warning(cgroup_warning);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(detail: &str) -> Option<&'static str> {
        fault_of(&CheckResult {
            id: CHECK_GIT.into(),
            ok: false,
            detail: detail.into(),
        })
        .map(|item| item.code)
    }

    #[test]
    fn git_detail_selects_missing_old_or_broken_fault() {
        assert_eq!(
            code_of("missing: git is not on PATH"),
            Some("shell_git_missing")
        );
        assert_eq!(code_of("too_old: found 2.7.4"), Some("shell_git_too_old"));
        assert_eq!(
            code_of("broken: exit 1: segmentation fault"),
            Some("shell_git_failed")
        );
        assert_eq!(
            code_of("2.43.0"),
            Some("shell_git_failed"),
            "an ok-shaped detail on a failed check stays generic"
        );
    }

    #[test]
    fn red_list_error_prefixes_reason_so_doctor_routes_to_red_list_fix() {
        struct BadRedList;
        impl RedList for BadRedList {
            fn red_paths(&self, _data_dir: &Path) -> Result<Vec<HostMask>, WeftonError> {
                Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "red-list.txt line 1 is invalid. / red-list.txt 第 1 行無效。".into(),
                    details: [(
                        "reason".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "red_list_extension_invalid".into(),
                        ),
                    )]
                    .into(),
                })
            }
        }
        let data = tempfile::tempdir().unwrap();
        let res = run(data.path(), &BadRedList, &CanaryConfig::from_env());
        let item = res
            .faults
            .iter()
            .find(|item| item.code == "red_list_unavailable")
            .expect("red_list_unavailable fault");
        let json = item.to_json();
        let fix_en = json["fix"]["en"].as_str().unwrap_or("");
        assert!(
            fix_en.contains("red-list.txt"),
            "expected red-list.txt fix, got: {json}"
        );
    }
}
