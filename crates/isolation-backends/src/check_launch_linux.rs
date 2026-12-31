use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use super::linux_bubblewrap::CheckLimits;
use wefton_execution_ports::isolation_backend::CheckExecutionRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug)]
pub struct CheckLaunchPlan {
    pub argv: Vec<OsString>,
    // Carried for the launch record and asserted in tests; the supervision
    // runs from `argv` and `caps`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub cwd: PathBuf,
    #[cfg_attr(not(test), allow(dead_code))]
    pub env: Vec<(OsString, OsString)>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub digest: String,

    pub caps: PreExecCaps,
    pub table: crate::launch_table::Launch,
    /// The holds on the mounted home-tool copies: the supervision keeps them
    /// until the check ends, so no prune takes its tools.
    pub copy_hold: super::home_view::CopyHold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreExecCaps {
    pub rlimit_as_bytes: u64,
    pub rlimit_nproc: u64,
    pub rlimit_cpu_soft_seconds: u64,
    pub rlimit_cpu_hard_seconds: u64,
    /// One file may not grow past the check's room to write: past it the
    /// writer dies of `SIGXFSZ`, like past processor time of `SIGXCPU`.
    pub rlimit_fsize_bytes: u64,
    pub watchdog_wall_ms: u64,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code, dead_code)]
#[rustfmt::skip]
fn install_limits(command: &mut std::process::Command, caps: PreExecCaps) {
    use std::os::unix::process::CommandExt;
    #[repr(C)]
    struct Rlimit { current: u64, maximum: u64 }
    unsafe extern "C" { fn setrlimit(resource: u32, limit: *const Rlimit) -> i32; }
    // SAFETY: the closure invokes only async-signal-safe setrlimit before exec.
    unsafe {
        command.pre_exec(move || {
            for (resource, soft, hard) in limit_values(caps) {
                let limit = Rlimit { current: soft, maximum: hard };
                if setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[rustfmt::skip]
fn limit_values(caps: PreExecCaps) -> [(u32, u64, u64); 3] {
    [(9, caps.rlimit_as_bytes, caps.rlimit_as_bytes), (0, caps.rlimit_cpu_soft_seconds, caps.rlimit_cpu_hard_seconds), (1, caps.rlimit_fsize_bytes, caps.rlimit_fsize_bytes)]
}

/// Whether a check launcher is bubblewrap: its file name ends in `bwrap`.
/// Only such a launcher is accepted, and every one of them gets the syscall
/// filter.
pub(crate) fn is_bubblewrap(launcher: &Path) -> bool {
    launcher
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with("bwrap"))
}

fn safe_host_path(path: &Path) -> bool {
    path.is_absolute()
        && path != Path::new("/")
        && !path.components().any(|c| matches!(c, Component::ParentDir))
}

/// The home tools a check gets: the rows its project uses (by marker, script
/// word or check command word) plus the folders the leader opened, at the one
/// guest place of wefton — the same tools the worker of the project gets.
/// `None` when the host has no home or the check has no data folder: without
/// the data folder there is no copy store and no user red list, so the check
/// gets no tools. The mounts and the `PATH` come from the one function.
#[cfg(target_os = "linux")]
fn home_tool_launch(
    request: &CheckExecutionRequest,
    policy_data: Option<&Path>,
    base_path: &str,
) -> Option<super::home_view::LaunchTools> {
    use super::home_view::{PlanMode, argv_first_words, tools_for_launch};
    let data = policy_data?;
    let home = std::env::home_dir().and_then(|home| home.canonicalize().ok())?;
    home.to_str()?;
    // The check names its own tools: the program, plus the script's first
    // words for `sh -c` (and for a script file below).
    let owned = argv_first_words(&request.argv);
    let opened = super::home_openings::for_launch(data, Some(&request.project_id), &|task| {
        task == request.task_id
    })
    .unwrap_or_default();
    // A check that runs a script file (`sh ./check.sh`) names its tools in
    // the file, not in argv: read the project's scripts the same way the
    // missing-command notice does, so `python3` in the file still mounts.
    // Anything unreadable falls back to the argv words alone.
    let mut owned = owned;
    for word in super::home_view::script_first_words(&request.copy_path) {
        if !owned.contains(&word) {
            owned.push(word);
        }
    }
    let words: Vec<&str> = owned.iter().map(String::as_str).collect();
    Some(tools_for_launch(
        "check",
        PlanMode::Check,
        &home,
        std::slice::from_ref(&request.copy_path),
        &words,
        &opened,
        data,
        base_path,
    ))
}

/// Mounts and `PATH` for the home tools of a check: the tool mounts from the
/// one function, and exactly one `--setenv PATH` — the tools' `PATH`, or the
/// base `PATH` when the check gets no tools. Real host binaries need the
/// system folders, devices and process files beside the minimal image.
#[cfg(target_os = "linux")]
fn home_tool_args(
    tools: Option<&super::home_view::LaunchTools>,
    is_cargo: bool,
    base_path: &str,
    has_room: bool,
) -> Vec<String> {
    let mut args = Vec::new();
    let path = match tools {
        Some(tools) => {
            if !is_cargo && (!tools.plan.mounts.is_empty() || !tools.plan.entries.is_empty()) {
                // Devices and process files come from the one base in
                // `build`, never from here: a second `--dev /dev` would
                // shadow the sized `/dev/shm` mount with a fresh tmpfs.
                // The check's own room lies below `/tmp`: a fresh `/tmp` over
                // it would hide the room and what is measured there.
                if !has_room {
                    args.extend(
                        ["--tmpfs", "/tmp", "--setenv", "TMPDIR", "/tmp"].map(str::to_owned),
                    );
                }
            }
            args.extend(tools.args.iter().cloned());
            tools.path.clone()
        }
        None => base_path.to_owned(),
    };
    args.extend(["--setenv".to_owned(), "PATH".to_owned(), path]);
    args
}

/// Whether a check gets the Rust toolchain: naming `cargo` directly, or a
/// shell check of a Rust project (`sh ./check.sh` running `cargo`). The
/// toolchain follows the project, not the command, so a shell check builds
/// and tests with the same read-only tools its seat has. The scratch dir
/// below uses the same predicate.
#[cfg(target_os = "linux")]
pub(crate) fn cargo_toolchain_applies(request: &CheckExecutionRequest) -> bool {
    request.argv.first().is_some_and(|tool| tool == "cargo")
        || request
            .copy_path
            .join("Cargo.toml")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
}

/// Why a check launch plan could not be built. Callers turn this into a
/// person-facing refusal instead of a bare sandbox-unavailable sentence.
#[derive(Debug, Clone)]
pub enum CheckBuildRefusal {
    ZeroLimits,
    InvalidRequest,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    UnsupportedCargoTarget(String),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    CargoToolchainUnavailable(String),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    CargoComponentUnavailable(&'static str),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ScratchBind,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    SystemBinds(String),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Catalogue(WeftonError),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ToolchainRegistry,
}

impl CheckBuildRefusal {
    pub(crate) fn into_wefton_error(self) -> WeftonError {
        match self {
            Self::Catalogue(error) => {
                let detail = match error.details.get("reason") {
                    Some(JsonValue::String(reason)) => reason.clone(),
                    _ => "red_list_unavailable".into(),
                };
                WeftonError {
                    code: ErrorCode::Unsupported,
                    message: format!(
                        "check red-list covers could not be prepared ({detail}); fix the data folder or red-list extension / 檢查紅名單遮蔽無法準備（{detail}）；請修正資料目錄或紅名單延伸設定"
                    ),
                    details: [
                        (
                            "reason".into(),
                            JsonValue::String("sandbox_unavailable".into()),
                        ),
                        ("detail".into(), JsonValue::String(detail)),
                    ]
                    .into_iter()
                    .collect(),
                }
            }
            other => {
                let (message, reason): (String, &str) = match other {
                    Self::ZeroLimits => (
                        "verification check limits are zero or expired / 驗證檢查限額為零或已過期".into(),
                        "check_limits_unavailable",
                    ),
                    Self::InvalidRequest => (
                        "check request or disposable image path is invalid / 檢查請求或可拋棄映像路徑無效".into(),
                        "check_request_invalid",
                    ),
                    Self::UnsupportedCargoTarget(target) => (
                        format!("Rust target {target} is missing here. Run `rustup target add {target}` / 此處缺少 Rust 目標 {target}；請執行 `rustup target add {target}`"),
                        wefton_feature_ports::required_checks::CARGO_TARGET_UNAVAILABLE,
                    ),
                    Self::CargoToolchainUnavailable(target) => (
                        format!("No usable Rust toolchain for target {target}. Make the Rust toolchain available to the check sandbox / Rust 目標 {target} 沒有可用的工具鏈；請為檢查沙盒提供 Rust 工具鏈"),
                        wefton_feature_ports::required_checks::CARGO_TOOLCHAIN_UNAVAILABLE,
                    ),
                    Self::CargoComponentUnavailable(component) => (
                        format!("Rust component {component} is missing here. Run `rustup component add {component}` / 此處缺少 Rust 元件 {component}；請執行 `rustup component add {component}`"),
                        wefton_feature_ports::required_checks::CARGO_COMPONENT_UNAVAILABLE,
                    ),
                    Self::ScratchBind => (
                        "check could not bind its write room in the sandbox / 檢查無法在沙盒中掛載寫入空間".into(),
                        "check_scratch_unavailable",
                    ),
                    Self::SystemBinds(error) => (
                        format!(
                            "check could not bind system folders for the sandbox ({error}) / 檢查無法掛載沙盒所需的系統目錄（{error}）"
                        ),
                        "check_system_binds_unavailable",
                    ),
                    Self::ToolchainRegistry => (
                        "check could not mount the Rust registry for cargo / 檢查無法為 cargo 掛載 Rust 套件庫".into(),
                        "check_cargo_registry_unavailable",
                    ),
                    Self::Catalogue(_) => unreachable!(),
                };
                WeftonError {
                    code: ErrorCode::Unsupported,
                    message,
                    details: [("reason".into(), JsonValue::String(reason.into()))]
                        .into_iter()
                        .collect(),
                }
            }
        }
    }
}

/// The red-list covers of a check: what a seat covers under the system
/// folders, a check covers too, at every place a bind shows it (a linked
/// folder such as `/lib` is bound as a second view of its target). A
/// catalogue that cannot be resolved refuses the check, as it does a seat.
/// The built-in catalogue needs no home folder; only the data folder anchors
/// user extensions.
#[cfg(target_os = "linux")]
fn append_check_masks(args: &mut Vec<String>, data_dir: &Path) -> Result<(), CheckBuildRefusal> {
    let binds = super::bwrap_launch::system_binds(true, true)
        .map_err(|error| CheckBuildRefusal::SystemBinds(error.to_string()))?;
    for mask in super::host_inventory::catalogue_masks(&[], data_dir, &[])
        .map_err(CheckBuildRefusal::Catalogue)?
    {
        // A red path absent on this host needs no cover.
        let Ok(canonical) = std::fs::canonicalize(&mask.path) else {
            continue;
        };
        for bind in binds
            .iter()
            .filter(|bind| bind.action.starts_with("--ro-bind"))
        {
            let Ok(rest) = canonical.strip_prefix(&bind.source) else {
                continue;
            };
            let target = bind.target.join(rest);
            let target = target.to_string_lossy().trim_end_matches('/').to_owned();
            if mask.directory {
                args.extend(["--tmpfs".into(), target]);
            } else {
                args.extend(["--ro-bind".into(), "/dev/null".into(), target]);
            }
        }
    }
    Ok(())
}

/// Build the check runner's launch plan. Public for the
/// `sandbox_mark_on_every_builder` test, which demands the mark here.
pub fn build(
    request: &CheckExecutionRequest,
    image: (String, PathBuf),
    limits: CheckLimits,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] policy_data: Option<&Path>,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] scratch: Option<&Path>,
) -> Result<CheckLaunchPlan, CheckBuildRefusal> {
    let (digest, rootfs) = image;
    // The limits arrive resolved for this run's project and space, already
    // bounded by its budget. The plan refuses a zero it cannot enforce and
    // caps nothing of its own: a clamp here would kill a lawful run early
    // while the evidence still names the budget's number.
    if limits.wall_ms == 0
        || limits.memory_bytes == 0
        || limits.pids == 0
        || limits.cpu_seconds == 0
        || limits.write_bytes == 0
        || request.deadline.remaining_ms == 0
    {
        return Err(CheckBuildRefusal::ZeroLimits);
    }
    if !digest
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        || !safe_host_path(&rootfs)
        || !safe_host_path(&request.copy_path)
        || request.argv.is_empty()
        || request
            .cwd
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(CheckBuildRefusal::InvalidRequest);
    }
    let cwd = Path::new("/work").join(&request.cwd);
    // Address space is capped at twice the memory room: usage, charged
    // to the scope, always trips first, so a memory breach is the cgroup
    // kill the evidence names — never a malloc failure below the room.
    let caps = PreExecCaps {
        rlimit_as_bytes: limits.memory_bytes.saturating_mul(2),
        rlimit_nproc: limits.pids,
        rlimit_cpu_soft_seconds: limits.cpu_seconds,
        rlimit_cpu_hard_seconds: limits.cpu_seconds,
        rlimit_fsize_bytes: limits.write_bytes,
        watchdog_wall_ms: limits.wall_ms.min(request.deadline.remaining_ms),
    };
    // Home tools for checks: the same tools the worker of this project gets,
    // at the one guest place of wefton, so a check whose command names `node`
    // or `python` finds it. A folder the red list refuses stays out.
    #[cfg(target_os = "linux")]
    let is_cargo = cargo_toolchain_applies(request);
    #[cfg(target_os = "linux")]
    let toolchain = if is_cargo {
        use super::linux_rust_toolchain::RustToolchain;
        use wefton_execution_ports::isolation_backend::cargo_target_arg;
        let toolchain = RustToolchain::installed().and_then(|toolchain| {
            toolchain.project(&request.copy_path, policy_data, std::iter::empty())
        });
        if let Some(target) = cargo_target_arg(&request.argv) {
            if !super::linux_rust_toolchain::valid_target_name(target) || target.starts_with('-') {
                return Err(CheckBuildRefusal::InvalidRequest);
            }
            let toolchain = toolchain
                .as_ref()
                .ok_or_else(|| CheckBuildRefusal::CargoToolchainUnavailable(target.to_owned()))?;
            if !toolchain.has_target(target) {
                return Err(CheckBuildRefusal::UnsupportedCargoTarget(target.to_owned()));
            }
            match request.argv.get(1).map(String::as_str) {
                Some("clippy") if !toolchain.has_clippy() => {
                    return Err(CheckBuildRefusal::CargoComponentUnavailable("clippy"));
                }
                Some("fmt") if !toolchain.has_fmt() => {
                    return Err(CheckBuildRefusal::CargoComponentUnavailable("rustfmt"));
                }
                _ => {}
            }
        }
        toolchain
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let mut cargo_args = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(toolchain) = &toolchain {
        use super::linux_rust_toolchain::RustToolchain;
        // Devices and process files come from the one base in `build`
        // below (this procfs sees only the check's PID namespace), never
        // from here: a second `--dev /dev` would shadow the sized
        // `/dev/shm` mount with a fresh tmpfs.
        let mut args: Vec<String> = Vec::new();
        toolchain
            .append_registry_mounts(&mut args)
            .map_err(|_| CheckBuildRefusal::ToolchainRegistry)?;
        RustToolchain::append_env(&mut args);
        cargo_args = args;
    }
    // Every check gets its room to write, Rust or not: what the check
    // writes is measured there, and `TMPDIR` names it, so a shell or
    // Python check writes nowhere else.
    #[cfg(target_os = "linux")]
    let mut scratch_args: Vec<String> = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(scratch) = scratch {
        use super::linux_rust_toolchain::RustToolchain;
        RustToolchain::append_plain_scratch(&mut scratch_args, scratch)
            .map_err(|_| CheckBuildRefusal::ScratchBind)?;
        scratch_args.extend(
            ["--setenv", "TMPDIR", super::linux_rust_toolchain::SCRATCH].map(str::to_owned),
        );
    }
    // The `PATH` the one function composes from: the Rust bins for a cargo
    // check, the system paths otherwise. One `--setenv PATH` per check.
    #[cfg(target_os = "linux")]
    let base_path = toolchain
        .as_ref()
        .map(|toolchain| toolchain.path("/bin:/usr/bin"))
        .unwrap_or_else(|| "/bin:/usr/bin".to_owned());
    #[cfg(target_os = "linux")]
    let home_tools = home_tool_launch(request, policy_data, &base_path);
    #[cfg(target_os = "linux")]
    let home_args = home_tool_args(home_tools.as_ref(), is_cargo, &base_path, scratch.is_some());
    // The one shared system list: every check, trial and probe binds
    // what a seat sees, resolved over the image. Checks never share the
    // host network, so the resolver folder stays out.
    #[cfg(target_os = "linux")]
    let mut system_args: Vec<String> = Vec::new();
    #[cfg(target_os = "linux")]
    for bind in super::bwrap_launch::system_binds(true, true)
        .map_err(|error| CheckBuildRefusal::SystemBinds(error.to_string()))?
    {
        system_args.extend(bind.args().map(|arg| arg.to_string_lossy().into_owned()));
    }
    #[cfg(target_os = "linux")]
    append_check_masks(
        &mut system_args,
        policy_data.unwrap_or_else(|| Path::new(&request.copy_path)),
    )?;
    let rootfs = rootfs
        .to_str()
        .ok_or_else(|| CheckBuildRefusal::SystemBinds("image path is not UTF-8".into()))?;
    let mut argv: Vec<OsString> = vec!["bwrap".into()];
    // The base of every sandbox, except the cgroup namespace: a check
    // reports its own scope from the inside, so it shares the host's
    // cgroup view. The scope still enforces the limits from the outside.
    let base = wefton_contracts::sandbox_role::sandbox_base(false, Some(rootfs))
        .into_iter()
        .filter(|word| word != "--unshare-cgroup-try")
        .map(OsString::from);
    argv.extend(base);
    argv.extend([
        "--clearenv".into(),
        if request.work_read_write {
            "--bind"
        } else {
            "--ro-bind"
        }
        .into(),
        request.copy_path.clone().into_os_string(),
        "/work".into(),
        "--chdir".into(),
        cwd.clone().into_os_string(),
        // Devices for every check, not only toolchain and home-tool ones:
        // background jobs open /dev/null, and without it they fail
        // before the process limit can stop them.
        "--dev".into(),
        "/dev".into(),
        // The wall reads the mark from the mount table, so every check
        // sandbox mounts one: this procfs sees only the check's own PID
        // namespace.
        "--proc".into(),
        "/proc".into(),
    ]);
    // The check's own shm, sized from its room like a turn's (Linux only).
    #[cfg(target_os = "linux")]
    {
        let size = super::bwrap_launch::shm_size_bytes(limits.memory_bytes).to_string();
        argv.extend(
            [
                "--size",
                size.as_str(),
                "--tmpfs",
                "/dev/shm",
                "--chmod",
                "1777",
                "/dev/shm",
                // Once the shm stands, `/dev` and `/proc` are sealed: no
                // check writes beside its shm, and nothing remounts them.
                "--remount-ro",
                "/dev",
                "--remount-ro",
                "/proc",
            ]
            .map(OsString::from),
        );
    }
    // The scratch bind lands before the registry rows: bwrap makes
    // the registry parents under it, and over the read-only image root
    // that mkdir fails, so a cargo check could never start.
    #[cfg(target_os = "linux")]
    argv.extend(scratch_args.into_iter().map(OsString::from));
    #[cfg(target_os = "linux")]
    argv.extend(cargo_args.into_iter().map(OsString::from));
    #[cfg(target_os = "linux")]
    argv.extend(home_args.into_iter().map(OsString::from));
    #[cfg(target_os = "linux")]
    argv.extend(system_args.into_iter().map(OsString::from));
    // Tests only: a stand-in for a host-only bind target the image
    // lacks (like /lib32 on some hosts), as `source:target`. The
    // sandbox cannot be built over it, so the check could not run.
    // Production binds come only from the shared bind lists.
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(extra) = std::env::var("WEFTON_TEST_CHECK_EXTRA_BIND").ok()
        && let Some((source, target)) = extra.split_once(':')
    {
        argv.extend(["--ro-bind".into(), source.into(), target.into()]);
    }
    argv.push("--".into());
    argv.extend(
        [
            "/bin/sh".into(),
            "-c".into(),
            format!(
                "if ! {{ ulimit -u {} || ulimit -p {}; }} 2>&-; then printf '%s\\n' 'wefton-check: cannot set guest process limit' >&2; exit 125; fi; exec \"$@\"",
                caps.rlimit_nproc, caps.rlimit_nproc
            )
            .into(),
            "wefton-check".into(),
        ]
        .into_iter()
        .chain(request.argv.iter().map(OsString::from)),
    );
    #[cfg(target_os = "linux")]
    let copy_hold = home_tools
        .map(|tools| tools.hold)
        .unwrap_or_else(super::home_view::CopyHold::empty);
    Ok(CheckLaunchPlan {
        table: crate::launch_table::Launch::check_launch(),
        argv,
        cwd,
        env: Vec::new(),
        digest,
        caps,
        #[cfg(target_os = "linux")]
        copy_hold,
        #[cfg(not(target_os = "linux"))]
        copy_hold: super::home_view::CopyHold::empty(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::isolation_backend::CheckSandboxKind;
    use wefton_foundation::core_error::JsonValue;

    /// A check's home tools mount at the guest place with a private bin folder
    /// on PATH; nothing stands under /host and no directory is created on the
    /// read-only root.
    #[cfg(target_os = "linux")]
    #[test]
    fn home_tools_mount_at_the_guest_place_not_under_host() {
        use super::super::home_view::{
            PlanMode, STORE_DIR, path_with_home_tools, tools_for_launch,
        };
        use crate::test_scratch::Scratch;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("check-hometools").unwrap();
        let home = scratch.canonicalize().unwrap().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("copy")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(home.join("copy/package.json"), "{}").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tools = tools_for_launch(
            "check",
            PlanMode::Check,
            &home,
            &[home.join("copy")],
            &["node"],
            &[],
            &data,
            "/bin:/usr/bin",
        );
        assert!(!tools.plan.entries.is_empty());
        let args = &tools.args;
        assert!(
            args.windows(3).any(|window| window[0] == "--ro-bind"
                && window[1].starts_with(data.join(STORE_DIR).join("nvm").to_str().unwrap())
                && window[2] == "/opt/wefton/tools/nvm"),
            "the row's copy mounts at its guest place: {args:?}"
        );
        assert!(
            args.windows(3).any(|window| window[0] == "--symlink"
                && window[2] == "/opt/wefton/tools/bin/node"),
            "{args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg.starts_with("/host/")),
            "no tool under /host: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "--dir"),
            "no directory created on the read-only root: {args:?}"
        );
        let sh_args = home_tool_args(Some(&tools), false, "/bin:/usr/bin", false);
        assert!(
            sh_args.windows(3).any(
                |window| window == ["--setenv", "PATH", &path_with_home_tools("/bin:/usr/bin")]
            ),
            "an sh check finds its tools by name: {sh_args:?}"
        );
        // Devices and process files come from the one base in `build`,
        // never from the tool args: a second `--dev /dev` would shadow
        // the sized `/dev/shm` mount. The system folders themselves come
        // from the one shared list.
        for path in ["/dev", "/proc"] {
            assert!(
                !sh_args.iter().any(|arg| arg == path),
                "an sh check with tools gets {path} from the base, not the tools: {sh_args:?}"
            );
        }
        let base = "/opt/wefton/rust/bin:/bin:/usr/bin";
        let tools_cargo = tools_for_launch(
            "check",
            PlanMode::Check,
            &home,
            &[home.join("copy")],
            &["node"],
            &[],
            &data,
            base,
        );
        let cargo_args = home_tool_args(Some(&tools_cargo), true, base, false);
        assert!(
            cargo_args
                .windows(3)
                .any(|window| window == ["--setenv", "PATH", &path_with_home_tools(base)]),
            "a cargo check keeps its toolchain PATH with home tools appended: {cargo_args:?}"
        );
        assert!(
            cargo_args
                .windows(3)
                .any(|window| window[0] == "--ro-bind" && window[2] == "/opt/wefton/tools/nvm"),
            "a cargo check still mounts the tools: {cargo_args:?}"
        );
        // Without tools, the base PATH still stands — exactly one --setenv.
        let plain = home_tool_args(None, false, "/bin:/usr/bin", false);
        assert!(
            plain
                .windows(3)
                .any(|window| window == ["--setenv", "PATH", "/bin:/usr/bin"]),
            "a check without tools keeps its PATH: {plain:?}"
        );
        assert_eq!(
            plain
                .windows(3)
                .filter(|window| window[0] == "--setenv")
                .count(),
            1,
            "exactly one --setenv: {plain:?}"
        );
    }

    /// Checks that are not cargo get a writable temporary folder of
    /// their own (TMPDIR and /tmp) and /etc/alternatives, as cargo checks do.
    #[cfg(target_os = "linux")]
    #[test]
    fn non_cargo_checks_get_tmp_and_alternatives() {
        use super::super::home_view::{PlanMode, tools_for_launch};
        use crate::test_scratch::Scratch;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("check-sh-tmp").unwrap();
        let home = scratch.canonicalize().unwrap().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("copy")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(home.join("copy/package.json"), "{}").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tools = tools_for_launch(
            "check",
            PlanMode::Check,
            &home,
            &[home.join("copy")],
            &["node"],
            &[],
            &data,
            "/bin:/usr/bin",
        );
        assert!(!tools.plan.entries.is_empty(), "the check has tools");
        let args = home_tool_args(Some(&tools), false, "/bin:/usr/bin", false);
        assert!(
            args.windows(2).any(|window| window == ["--tmpfs", "/tmp"]),
            "a writable /tmp of its own: {args:?}"
        );
        assert!(
            args.windows(3)
                .any(|window| window == ["--setenv", "TMPDIR", "/tmp"]),
            "TMPDIR points at it: {args:?}"
        );
        let roomy = home_tool_args(Some(&tools), false, "/bin:/usr/bin", true);
        assert!(
            !roomy.iter().any(|arg| arg == "/tmp" || arg == "TMPDIR"),
            "a check with its own room keeps it: {roomy:?}"
        );
        // The alternatives come with the whole `/etc` of the one shared system
        // list, for every check alike; the real sandbox test looks inside.
        assert!(
            super::super::bwrap_launch::SYSTEM_BINDS.contains(&"/etc"),
            "cc and friends resolve through the alternatives of the shared /etc"
        );
    }

    /// A check mounts folders the leader opened at the guest place (it has no
    /// host view) and runs their programs by name.
    #[cfg(target_os = "linux")]
    #[test]
    fn checks_mount_opened_folders_at_the_guest_place() {
        use super::super::home_view::{GUEST_OPENED, PlanMode, tools_for_launch};
        use crate::test_scratch::Scratch;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("check-opened").unwrap();
        let home = scratch.canonicalize().unwrap().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("copy")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let zig = home.join("opt/zig/zig");
        std::fs::create_dir_all(zig.parent().unwrap()).unwrap();
        std::fs::write(&zig, "#!/bin/sh\necho zig\n").unwrap();
        std::fs::set_permissions(&zig, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tools = tools_for_launch(
            "check",
            PlanMode::Check,
            &home,
            &[home.join("copy")],
            &["zig"],
            &[home.join("opt/zig")],
            &data,
            "/bin:/usr/bin",
        );
        assert!(
            tools.plan.entries.iter().any(
                |entry| entry.name == "zig" && entry.target == "/opt/wefton/tools/opened/0/zig"
            ),
            "an opened tool is an entry: {:?}",
            tools
                .plan
                .entries
                .iter()
                .map(|entry| (&entry.name, &entry.target))
                .collect::<Vec<_>>()
        );
        assert!(
            tools
                .plan
                .mounts
                .iter()
                .any(|mount| mount.host == home.join("opt/zig")
                    && mount.guest == "/opt/wefton/tools/opened/0"),
            "the opened folder mounts at the guest place"
        );
        // The per-opening mount points cannot be pre-created on the read-only
        // root: they stage below a fresh tmpfs, read-only when the check runs.
        let args = &tools.args;
        assert!(
            args.windows(2)
                .any(|window| window == ["--tmpfs", GUEST_OPENED]),
            "opened folders stage below a fresh tmpfs: {args:?}"
        );
        assert!(
            args.windows(3).any(|window| window[0] == "--ro-bind"
                && window[1] == home.join("opt/zig").display().to_string()
                && window[2] == format!("{GUEST_OPENED}/0")),
            "the opened folder binds below it: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|window| window == ["--remount-ro", GUEST_OPENED]),
            "the opened place is read-only when the check runs: {args:?}"
        );
    }

    fn request() -> CheckExecutionRequest {
        CheckExecutionRequest {
            project_id: "project-fixture".into(),
            space_id: "space-fixture".into(),
            task_id: "task-fixture".into(),
            run_id: "run-fixture".into(),
            limits: None,
            check_limits: None,
            kind: CheckSandboxKind::Native,
            sandbox: JsonValue::Null,
            copy_path: "/copy".into(),
            cwd: "sub".into(),
            argv: vec!["tool".into(), "space value".into()],
            work_read_write: false,
            deadline: PlatformDeadline {
                operation_id: "id".into(),
                phase: "verify".into(),
                remaining_ms: 1000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: None,
            output_cap_bytes: 100,
            cancel_slice_ms: 50,
            cleanup_timeout: Duration::from_secs(1),
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    #[rustfmt::skip]
    fn selected_resource_values() {
        let caps = PreExecCaps { rlimit_as_bytes: 8192, rlimit_nproc: 5,
            rlimit_cpu_soft_seconds: 3, rlimit_cpu_hard_seconds: 3, rlimit_fsize_bytes: 4096, watchdog_wall_ms: 1000 };
        assert_eq!(limit_values(caps), [(9, 8192, 8192), (0, 3, 3), (1, 4096, 4096)]);
    }

    #[test]
    fn caps_specified_in_plan() {
        let limits = CheckLimits {
            wall_ms: 2000,
            memory_bytes: 8192,
            pids: 5,
            cpu_seconds: 3,
            write_bytes: 4096,
        };
        let image = (
            format!("sha256:{}", "a".repeat(64)),
            PathBuf::from("/image"),
        );
        let plan = build(&request(), image.clone(), limits, None, None).unwrap();
        assert_eq!(
            plan.caps,
            PreExecCaps {
                // Twice the memory room, so usage trips first.
                rlimit_as_bytes: 16384,
                rlimit_nproc: 5,
                rlimit_cpu_soft_seconds: 3,
                rlimit_cpu_hard_seconds: 3,
                rlimit_fsize_bytes: 4096,
                watchdog_wall_ms: 1000,
            }
        );
        // Above yesterday's ceiling is fine: the budget bounds, not the
        // plan. A zero the plan cannot enforce refuses the run.
        let large = CheckLimits {
            pids: 1_000_000,
            ..limits
        };
        assert!(build(&request(), image.clone(), large, None, None).is_ok());
        for zero in [
            CheckLimits {
                wall_ms: 0,
                ..limits
            },
            CheckLimits {
                memory_bytes: 0,
                ..limits
            },
            CheckLimits { pids: 0, ..limits },
            CheckLimits {
                cpu_seconds: 0,
                ..limits
            },
            CheckLimits {
                write_bytes: 0,
                ..limits
            },
        ] {
            assert!(build(&request(), image.clone(), zero, None, None).is_err());
        }
    }

    #[test]
    fn prelude_refuses_to_exec_if_both_limits_fail() {
        let mut request = request();
        request.argv = vec!["/bin/sh".into(), "-c".into(), "printf guest-ran".into()];
        let image = (format!("sha256:{}", "a".repeat(64)), "/image".into());
        let plan = build(&request, image, CheckLimits::default(), None, None).unwrap();
        let boundary = plan.argv.iter().position(|arg| arg == "--").unwrap();
        let prelude = plan.argv[boundary + 3].to_str().unwrap();
        let output = std::process::Command::new(&plan.argv[boundary + 1])
            .arg("-c")
            .arg(format!("ulimit() {{ return 1; }}; {prelude}"))
            .args(&plan.argv[boundary + 4..])
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(125));
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            b"wefton-check: cannot set guest process limit\n"
        );
    }

    /// Every guest folder in the one image list, plus the parent rule for
    /// file leaves and `--dir` targets.
    fn image_covered(image: &std::collections::BTreeSet<String>, guest: &str) -> bool {
        let stripped = guest.trim_start_matches('/');
        if stripped.is_empty() {
            return true;
        }
        if image.contains(stripped) {
            return true;
        }
        match stripped.rfind('/') {
            Some(cut) => image.contains(&stripped[..cut]),
            None => false,
        }
    }

    /// Require every guest mount target in `argv` (before the `--`
    /// separator, after which the check's own wrapper runs) to be covered
    /// by the image list. A target is covered when the image carries it
    /// (or its parent, for file leaves) or when an earlier mount already
    /// provides it: a `--tmpfs` cover under an earlier host bind (say
    /// `/etc/NetworkManager/...` under the `/etc` bind) needs no image
    /// folder, while a bind straight off the image root (say `/lib32`)
    /// does. Mounts are walked in order, like the wrapper processes them.
    fn require_argv_covered(
        image: &std::collections::BTreeSet<String>,
        argv: &[String],
        what: &str,
    ) {
        let mut mounted: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let under_mounted = |target: &str, mounted: &std::collections::BTreeSet<String>| {
            let stripped = target.trim_start_matches('/');
            if stripped.is_empty() || mounted.contains(stripped) {
                return true;
            }
            let mut parent = stripped;
            while let Some((head, _)) = parent.rsplit_once('/') {
                if mounted.contains(head) {
                    return true;
                }
                parent = head;
            }
            false
        };
        let mut index = 0;
        while index < argv.len() {
            match argv[index].as_str() {
                "--" => break,
                "--ro-bind" | "--bind" => {
                    let (source, target) = (&argv[index + 1], &argv[index + 2]);
                    if target != "/" {
                        assert!(
                            image_covered(image, target) || under_mounted(target, &mounted),
                            "{what}: bind target {target} (from {source}) missing from the check image"
                        );
                        mounted.insert(target.trim_start_matches('/').to_owned());
                    }
                    index += 3;
                }
                "--tmpfs" | "--dev" | "--proc" | "--dir" => {
                    let target = &argv[index + 1];
                    assert!(
                        image_covered(image, target) || under_mounted(target, &mounted),
                        "{what}: mount point {target} missing from the check image"
                    );
                    mounted.insert(target.trim_start_matches('/').to_owned());
                    index += 2;
                }
                "--symlink" => {
                    let link = &argv[index + 2];
                    assert!(
                        image_covered(image, link) || under_mounted(link, &mounted),
                        "{what}: link {link} missing from the check image"
                    );
                    // The link resolves to existing host content.
                    mounted.insert(link.trim_start_matches('/').to_owned());
                    index += 3;
                }
                "--chdir" => {
                    let target = &argv[index + 1];
                    assert!(
                        image_covered(image, target) || under_mounted(target, &mounted),
                        "{what}: working directory {target} missing from the check image"
                    );
                    index += 2;
                }
                "--setenv" => index += 3,
                "--seccomp" | "--block-fd" | "--sync-fd" | "--size" | "--remount-ro" => index += 2,
                _ => index += 1,
            }
        }
    }

    /// ONE LIST: the folders an image needs as mount points come from the
    /// same lists the binds come from, never a second copy. This walks
    /// every launch builder that mounts over the image and fails when a
    /// bind's target is missing from it. Seat launches build a fresh
    /// tmpfs root instead of the image, so the walk classifies their root
    /// instead of requiring image coverage there.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn image_mount_dirs_cover_every_image_based_bind_target() {
        use std::collections::BTreeSet;
        let image: BTreeSet<String> = super::super::bwrap_launch::check_image_mount_dirs()
            .into_iter()
            .collect();
        // The host-varying entries come from the bind list itself: every
        // system bind a check may carry (all but the resolver, which
        // checks never bind) names its image folder. This pins the /lib32
        // class on every host: a host with the folder binds it, so the
        // image carries it even where this host has none.
        for dir in super::super::bwrap_launch::SYSTEM_BINDS {
            if dir == "/run/systemd/resolve" {
                continue;
            }
            assert!(
                image.contains(dir.trim_start_matches('/')),
                "image lacks system bind mount point {dir}"
            );
        }
        // The fixed mount points name the site that binds them, and the
        // tool rows the guest place that mounts them.
        let toolchain = super::super::linux_rust_toolchain::GUEST_ROOT;
        let scratch = super::super::linux_rust_toolchain::SCRATCH;
        for dir in [
            "dev",
            "etc/alternatives",
            "lib/x86_64-linux-gnu",
            "opt",
            "opt/wefton",
            "proc",
            "tmp",
            "tmp/wefton-cargo",
            "work",
            toolchain.trim_start_matches('/'),
            scratch.trim_start_matches('/'),
        ] {
            assert!(image.contains(dir), "image lacks mount point {dir}");
        }
        for dir in super::super::home_view::guest_dir_names() {
            assert!(image.contains(&dir), "image lacks tool mount point {dir}");
        }
        // The predicate is not vacuous: a made-up target is not covered.
        assert!(!image_covered(&image, "/definitely-not-a-mount-xyz"));

        let digest = format!("sha256:{}", "a".repeat(64));
        // The plain check plan: image and copy mounts, proc, devices.
        let plan = build(
            &request(),
            (digest.clone(), "/image".into()),
            CheckLimits::default(),
            None,
            None,
        )
        .unwrap();
        let argv: Vec<String> = plan
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        require_argv_covered(&image, &argv, "check plan");

        // The cargo check plan: scratch bind and target dirs, toolchain
        // binds where a toolchain is installed.
        let scratch_dir = crate::test_scratch::Scratch::new("check-image-walk").unwrap();
        std::fs::write(scratch_dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        let mut cargo = request();
        cargo.copy_path = scratch_dir.to_path_buf();
        cargo.argv = vec!["cargo".into(), "test".into()];
        if let Ok(cargo_plan) = build(
            &cargo,
            (digest.clone(), "/image".into()),
            CheckLimits::default(),
            None,
            Some(&scratch_dir),
        ) {
            let cargo_argv: Vec<String> = cargo_plan
                .argv
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            require_argv_covered(&image, &cargo_argv, "cargo check plan");
        }

        // A script check plan binds the system folders the script's tools
        // live in (`/usr` for `python3`), covered by the system entries
        // above — the same one list, no second list for scripts.
        let script_dir = crate::test_scratch::Scratch::new("check-image-walk-script").unwrap();
        std::fs::write(script_dir.join("check.sh"), "python3 --version\n").unwrap();
        let mut scripted = request();
        scripted.copy_path = script_dir.to_path_buf();
        scripted.argv = vec!["sh".into(), "./check.sh".into()];
        let script_plan = build(
            &scripted,
            (digest.clone(), "/image".into()),
            CheckLimits::default(),
            None,
            None,
        )
        .unwrap();
        let script_argv: Vec<String> = script_plan
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        require_argv_covered(&image, &script_argv, "script check plan");

        // The home tools a check may carry: row mounts, the opened place,
        // the private bin folder and their covers.
        let home = scratch_dir.canonicalize().unwrap().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("copy")).unwrap();
        std::fs::write(home.join("copy/package.json"), "{}").unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\necho node\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tools = super::super::home_view::tools_for_launch(
            "check",
            super::super::home_view::PlanMode::Check,
            &home,
            &[home.join("copy")],
            &["node"],
            &[],
            &data,
            "/bin:/usr/bin",
        );
        let tool_args = home_tool_args(Some(&tools), false, "/bin:/usr/bin", false);
        require_argv_covered(&image, &tool_args, "home tool mounts");

        // Seat, reviewer and turn launches mount a fresh tmpfs root, never
        // the image: no image coverage applies to their binds.
        let mounts = super::super::bwrap_launch::scoped_mounts(
            Path::new("/work/project"),
            None,
            Path::new("/bin/wefton"),
            true,
            &[],
            Path::new("/work/project"),
        )
        .unwrap();
        assert!(
            mounts.windows(2).any(|pair| pair == ["--tmpfs", "/"]),
            "seat launches must keep their fresh tmpfs root, not the image: {mounts:?}"
        );
    }

    #[test]
    fn exact_plan_and_writable_opt_in() {
        let mut request = request();
        let limits = CheckLimits {
            pids: 10,
            ..CheckLimits::default()
        };
        let image = (
            format!("sha256:{}", "a".repeat(64)),
            PathBuf::from("/image"),
        );
        let plan = build(&request, image.clone(), limits, None, None).unwrap();
        // The head and tail are pinned exactly; the system rows in the
        // middle follow the one shared list, whatever this host carries.
        let head = [
            "--clearenv",
            "--ro-bind",
            "/copy",
            "/work",
            "--chdir",
            "/work/sub",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ];
        let tail = [
            "--",
            "/bin/sh",
            "-c",
            "if ! { ulimit -u 10 || ulimit -p 10; } 2>&-; then printf '%s\\n' 'wefton-check: cannot set guest process limit' >&2; exit 125; fi; exec \"$@\"",
            "wefton-check",
            "tool",
            "space value",
        ];
        let mut expected: Vec<OsString> = vec!["bwrap".into()];
        // A check shares the host cgroup view, like the builder: it
        // reports its own scope from the inside.
        let base = wefton_contracts::sandbox_role::sandbox_base(false, Some("/image"))
            .into_iter()
            .filter(|word| word != "--unshare-cgroup-try")
            .map(OsString::from);
        expected.extend(base);
        expected.extend(head.map(OsString::from));
        // The default 2 GiB room: the check's own shm is a quarter of it.
        #[cfg(target_os = "linux")]
        assert_eq!(
            super::super::bwrap_launch::shm_size_bytes(limits.memory_bytes),
            512 * 1024 * 1024
        );
        #[cfg(target_os = "linux")]
        expected.extend(
            [
                "--size",
                "536870912",
                "--tmpfs",
                "/dev/shm",
                "--chmod",
                "1777",
                "/dev/shm",
                "--remount-ro",
                "/dev",
                "--remount-ro",
                "/proc",
            ]
            .map(OsString::from),
        );
        expected.extend(["--setenv", "PATH", "/bin:/usr/bin"].map(OsString::from));
        let shared = super::super::bwrap_launch::system_binds(true, true).unwrap();
        assert!(
            !shared.is_empty(),
            "the shared list binds something on every host"
        );
        expected.extend(shared.into_iter().flat_map(|bind| bind.args()));
        #[cfg(target_os = "linux")]
        {
            let mut covers = Vec::new();
            super::append_check_masks(&mut covers, Path::new(&request.copy_path)).unwrap();
            expected.extend(covers.into_iter().map(OsString::from));
        }
        expected.extend(tail.map(OsString::from));
        assert_eq!(plan.argv, expected);
        assert_eq!(plan.cwd, Path::new("/work/sub"));
        assert!(plan.env.is_empty());
        assert_eq!(plan.digest, format!("sha256:{}", "a".repeat(64)));
        request.work_read_write = true;
        let rw = build(&request, image, limits, None, None).unwrap();
        let at = plan.argv.iter().position(|word| word == "/copy").unwrap() - 1;
        assert_eq!(rw.argv[at], "--bind");
        assert_eq!(&rw.argv[..at], &plan.argv[..at]);
        assert_eq!(&rw.argv[at + 1..], &plan.argv[at + 1..]);
        request.cwd = "../escape".into();
        assert!(
            build(
                &request,
                ("digest".into(), "/image".into()),
                limits,
                None,
                None
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn builtin_catalogue_masks_need_no_home() {
        use crate::test_scratch::Scratch;
        let data = Scratch::new("check-catalogue-no-home").unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let masks = super::super::host_inventory::catalogue_masks(&[], &data, &[]).unwrap();
        assert!(
            masks
                .iter()
                .any(|mask| mask.path == std::path::Path::new("/etc/shadow")),
            "built-in catalogue still covers system paths without a home: {masks:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn check_build_refusal_names_catalogue_not_disposable_copy() {
        let error = CheckBuildRefusal::Catalogue(WeftonError {
            code: ErrorCode::Unsupported,
            message: "host mask inventory unavailable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("red_list_target_invalid".into()),
            )]
            .into_iter()
            .collect(),
        })
        .into_wefton_error();
        assert!(
            error.message.contains("red-list covers"),
            "unexpected message: {}",
            error.message
        );
        assert!(
            !error.message.contains("disposable copy"),
            "catalogue refusal must not hide behind the disposable-copy sentence: {}",
            error.message
        );
        assert_eq!(
            error.details.get("detail"),
            Some(&JsonValue::String("red_list_target_invalid".into()))
        );
    }

    #[test]
    fn break_p1_check_plans_bind_shared_system_list() {
        // Check plans must bind the same shared system folders as seat and
        // review launches, so whatever a worker can run, a check can run.
        // No inline list of folders lives beside the shared one.
        let image = (
            format!("sha256:{}", "a".repeat(64)),
            PathBuf::from("/image"),
        );
        for argv in [
            vec!["true".to_string()],
            vec!["sh".to_string(), "./check.sh".to_string()],
            vec!["python3".to_string(), "check.py".to_string()],
        ] {
            let mut request = request();
            request.argv = argv;
            let plan = build(&request, image.clone(), CheckLimits::default(), None, None)
                .expect("plan builds");
            let targets: Vec<String> = plan
                .argv
                .windows(3)
                .filter(|w| w[0].to_string_lossy().starts_with("--ro-bind"))
                .map(|w| w[2].to_string_lossy().into_owned())
                .collect();
            for expected in ["/bin", "/sbin", "/etc/passwd"] {
                assert!(
                    targets.contains(&expected.to_string()),
                    "missing shared bind target {expected} in {targets:?}",
                );
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(dead_code)]
#[rustfmt::skip]
pub(crate) mod native {
    use super::*;
    use super::super::check_supervision::{self, CheckLaunch, Event, Launch, CHECK_CHUNK_BYTES};
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use wefton_contracts::platform_tree_records::{ProcessTreeIdentity, TreeCloseMode, TreeCloseResult};
    use wefton_execution_ports::clock::ClockPort;
    use wefton_execution_ports::isolation_backend::{
        CheckExecutionResult, CheckOutputCallback, CheckSandboxKind, CheckScopeFacts,
    };
    use wefton_execution_ports::process::ChildExit;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use std::os::unix::process::ExitStatusExt;
    use wefton_process::kill_tree::{CompleteTreeMembers, TreeRegistry};

    /// What the background attempt of a dropped launch starts from; `None`
    /// when the tree is proven empty. A tree that could not be inspected
    /// keeps everything sighted so far.
    fn sightings_to_carry(
        verdict: wefton_process::kill_tree::TreeEndVerdict,
        prior: CompleteTreeMembers,
    ) -> Option<CompleteTreeMembers> {
        use wefton_process::kill_tree::TreeEndVerdict;
        match verdict {
            TreeEndVerdict::ProvenEmpty => None,
            TreeEndVerdict::StillAlive(alive) => Some(alive),
            // The owned path never names unconfirmed strays; bare names can
            // never become the next attempt's prior either way.
            TreeEndVerdict::Unconfirmed(_) | TreeEndVerdict::NotProvable(_) => Some(prior),
        }
    }

    #[cfg(test)]
    #[test]
    fn unprovable_drop_keeps_earlier_sightings() {
        use wefton_process::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict, end_contained_tree};
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .map(wefton_process::reap::Waited::of_new)
            .unwrap();
        assert!(child.id_for_words() > 1);
        let verdict = end_contained_tree(
            &mut child,
            &TreeEndOptions {
                prior: &Default::default(),
                cgroup: None,
                mode: TreeEndMode::Drain,
                reap_root: true,
                deadline: Instant::now(),
                proc_root: None,
            },
        );
        child.kill().unwrap();
        child.wait().unwrap();
        let TreeEndVerdict::StillAlive(prior) = verdict else {
            panic!("live child not recorded: {verdict:?}");
        };
        assert!(prior.contains_key(&child.id_for_words()));
        let unprovable = TreeEndVerdict::NotProvable("unreadable".into());
        assert_eq!(
            sightings_to_carry(unprovable, prior.clone()),
            Some(prior.clone())
        );
        let named = TreeEndVerdict::Unconfirmed(prior.clone());
        assert_eq!(sightings_to_carry(named, prior.clone()), Some(prior.clone()));
        assert_eq!(sightings_to_carry(TreeEndVerdict::ProvenEmpty, prior), None);
    }

    pub(crate) struct NativeLaunch {
        pub plan: CheckLaunchPlan,
        pub tree: ProcessTreeIdentity,
        pub pending: TreeCloseResult,
        child: Option<wefton_process::reap::Waited>,
        exited: bool,
        registry: Option<TreeRegistry>,
        unconfirmed: CompleteTreeMembers,
    }
    impl Drop for NativeLaunch {
        fn drop(&mut self) {
            use wefton_process::kill_tree::{TreeEndMode, TreeEndOptions, end_contained_tree};
            if let Some(mut child) = self.child.take() {
                let end = Instant::now() + Duration::from_secs(1);
                let options = TreeEndOptions { prior: &self.unconfirmed, cgroup: None, mode: TreeEndMode::Kill, reap_root: true, deadline: end, proc_root: None };
                let verdict = match &self.registry {
                    Some(registry) => registry.end(&mut child, &options),
                    None => end_contained_tree(&mut child, &options),
                };
                if let Some(carry) = sightings_to_carry(verdict, self.sighted()) {
                    // Last resort: keep ending the tree in the background
                    // instead of dropping a possibly live tree and its handle.
                    std::thread::spawn(move || {
                        let end = Instant::now() + Duration::from_secs(5);
                        let _ = end_contained_tree(&mut child, &TreeEndOptions { prior: &carry, cgroup: None, mode: TreeEndMode::Kill, reap_root: true, deadline: end, proc_root: None });
                    });
                }
            }
            self.registry.take();
        }
    }
    impl NativeLaunch {
        pub(crate) fn new(plan: CheckLaunchPlan, tree: ProcessTreeIdentity, pending: TreeCloseResult) -> Self {
            Self { plan, tree, pending, child: None, exited: false, registry: None, unconfirmed: CompleteTreeMembers::default() }
        }

        pub(crate) fn attach(&mut self, child: wefton_process::reap::Waited) {
            self.registry = Some(TreeRegistry::watch(child.id_for_words()));
            self.unconfirmed = CompleteTreeMembers::default();
            self.child = Some(child);
        }

        fn sighted(&self) -> CompleteTreeMembers {
            let mut sighted = self.registry
                .as_ref()
                .map(|registry| registry.snapshot())
                .unwrap_or_default();
            sighted.extend(self.unconfirmed.clone());
            sighted
        }

        pub(crate) fn run(&mut self, request: &CheckExecutionRequest, clock: &dyn ClockPort,
            cancel: &dyn Fn() -> Result<bool, WeftonError>, output: &mut CheckOutputCallback<'_>)
            -> Result<CheckExecutionResult, WeftonError> {
            let mut bounded = request.clone();
            bounded.deadline.remaining_ms = bounded.deadline.remaining_ms.min(self.plan.caps.watchdog_wall_ms);
            check_supervision::supervise(self, &bounded, clock, cancel, output)
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_owned(plan: CheckLaunchPlan, owner: &dyn super::super::linux_bubblewrap::CheckOwnershipPort,
        reservation: super::super::linux_bubblewrap::CheckOwnership, request: &CheckExecutionRequest, clock: &dyn ClockPort,
        cancel: &dyn Fn() -> Result<bool, WeftonError>, output: &mut CheckOutputCallback<'_>,
        data_dir: Option<&Path>, scope: Option<super::super::bwrap_launch::Scope>, scratch: Option<&Path>) -> Result<CheckExecutionResult, WeftonError> {
        let mut bounded = request.clone();
        bounded.deadline.remaining_ms = bounded.deadline.remaining_ms.min(plan.caps.watchdog_wall_ms);
        if let Some(end) = bounded.deadline.absolute_not_after_utc {
            let left = end.duration_since(clock.now()).unwrap_or_default();
            let left = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
            bounded.deadline.remaining_ms = bounded.deadline.remaining_ms.min(left);
        }
        let deadline = Instant::now() + Duration::from_millis(bounded.deadline.remaining_ms);
        let mut launch = OwnerLaunch { plan: Some(plan), owner, reservation: Some(reservation), handle: None, data_dir, cancel, deadline, scope, facts: None, unit: None, before_kill: None, copy_hold: None, scratch };
        check_supervision::supervise(&mut launch, &bounded, clock, cancel, output)
    }

    struct OwnerLaunch<'a, 'b> {
        plan: Option<CheckLaunchPlan>,
        owner: &'a dyn super::super::linux_bubblewrap::CheckOwnershipPort,
        reservation: Option<super::super::linux_bubblewrap::CheckOwnership>,
        handle: Option<Box<dyn super::super::linux_bubblewrap::OwnedCheckHandle>>,
        data_dir: Option<&'a Path>,
        cancel: &'b dyn Fn() -> Result<bool, WeftonError>,
        deadline: Instant,
        scope: Option<super::super::bwrap_launch::Scope>,
        facts: Option<super::super::bwrap_launch::FactsChannel>,
        unit: Option<super::super::bwrap_launch::CheckUnit>,
        before_kill: Option<CheckScopeFacts>,
        copy_hold: Option<super::super::home_view::CopyHold>,
        scratch: Option<&'a Path>,
    }
    impl OwnerLaunch<'_, '_> {
        /// We are about to end the check: its scope goes with it, so the
        /// kernel is asked now, once.
        fn read_before_kill(&mut self) {
            if self.before_kill.is_some() {
                return;
            }
            let Some(channel) = self.facts.as_mut() else { return };
            let Some(cgroup) = channel.read().0.and_then(|facts| facts.cgroup) else { return };
            let sample = wefton_process::space_observe::sample_cgroup(&cgroup);
            if sample.oom_kill.is_none() && sample.pids_max_events.is_none() {
                return;
            }
            self.before_kill = Some(CheckScopeFacts {
                cgroup: Some(cgroup),
                memory_max: sample.memory_max,
                memory_current: sample.memory_current,
                memory_peak: sample.memory_peak,
                cpu_quota: sample.cpu_quota,
                cpu_period: sample.cpu_period,
                cpu_weight: sample.cpu_weight,
                cpu_used_usec: sample.cpu_used_usec,
                pids_max: sample.pids_max,
                pids_current: sample.pids_current,
                pids_peak: sample.pids_peak,
                oom_kill: sample.oom_kill,
                pids_max_events: sample.pids_max_events,
                // Walked by final facts after the check ended; unread now.
                scratch_used_bytes: None,
            });
        }
    }
    impl CheckLaunch for OwnerLaunch<'_, '_> {
        fn refuse_unstarted(&mut self, error: Option<WeftonError>) -> Option<WeftonError> {
            let reservation = self.reservation.take()?;
            Some(self.owner.refuse_reservation(reservation, error.unwrap_or_else(cancelled_error)))
        }
        fn launch(&mut self, request: &CheckExecutionRequest) -> Result<Launch, WeftonError> {
            use super::super::linux_bubblewrap::{OwnedCheckLaunch, PreparedCheckLaunch};
            use wefton_contracts::platform_tree_records::TreeCloseStatus;
            let mut plan = self.plan.take().ok_or_else(failed)?;
            // The holds outlive the plan: they stay until the check ends.
            self.copy_hold = Some(std::mem::replace(
                &mut plan.copy_hold,
                super::super::home_view::CopyHold::empty(),
            ));
            let reservation = self.reservation.take().ok_or_else(failed)?;
            let cancelled = || (self.cancel)().unwrap_or(true);
            let target = match add_cargo_target(&mut plan, request, self.data_dir, &reservation.work, self.deadline, &cancelled) {
                Ok(target) => target,
                Err(error) => return Err(self.owner.refuse_reservation(reservation, error)),
            };
            match (self.cancel)() {
                Ok(true) => return Err(self.owner.refuse_reservation(reservation, cancelled_error())),
                Err(error) => return Err(self.owner.refuse_reservation(reservation, error)),
                Ok(false) => {}
            }
            if Instant::now() >= self.deadline {
                return Err(self.owner.refuse_reservation(reservation, expired_error()));
            }
            // A check runs hostile build scripts: it carries the syscall
            // filter like every other sandbox.
            let seccomp = match attach_seccomp_filter(&mut plan) {
                Ok(filter) => filter,
                Err(error) => return Err(self.owner.refuse_reservation(reservation, error)),
            };
            // The status watch proves the command ran: without its
            // `exit-code` document a wrapper exit (a failing mount, a
            // missing program) is the sandbox failing, never the check
            // failing. Refusing the check here leaves it for the owner,
            // exactly like a missing filter. Only a bubblewrap plan gets
            // one: `--json-status-fd` is a wrapper flag, meaningless on
            // any other launcher.
            let status = if is_bubblewrap(std::path::Path::new(&plan.argv[0])) {
                match super::super::bwrap_launch::SandboxStatusWatch::splice(&mut plan.argv) {
                    Ok(watch) => Some(watch),
                    Err(error) => {
                        return Err(self.owner.refuse_reservation(reservation, status_error(&error.to_string())));
                    }
                }
            } else {
                None
            };
            let mut command = Command::new(&plan.argv[0]);
            command.args(&plan.argv[1..]).env_clear();
            // A check runs in its own systemd scope with the turn limits,
            // built by the same builder a turn launch uses. No scope, no
            // check: the caller refuses before this point when the host
            // has no usable scopes, exactly as a turn launch refuses.
            if let Some(scope) = &self.scope {
                let channel = match super::super::bwrap_launch::FactsChannel::new() {
                    Ok(channel) => channel,
                    Err(_) => return Err(self.owner.refuse_reservation(reservation, failed())),
                };
                command = scope.wrap_check_command(command, &channel.path());
                self.facts = Some(channel);
                self.unit = Some(super::super::bwrap_launch::CheckUnit::new(scope.unit()));
            }
            command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            install_limits(&mut command, plan.caps);
            // The filter rides the wrapped command: the wrap rebuilds it
            // and drops earlier hooks, so the arm comes last.
            if let Some(seccomp) = &seccomp {
                seccomp.arm(&mut command);
            }
            if let Some(status) = &status {
                status.inherit(&mut command);
            }
            if let Some((_, _, fd)) = &target {
                inherit_target(&mut command, **fd);
            }
            let prepared = PreparedCheckLaunch { command, wall_timeout: self.deadline.saturating_duration_since(Instant::now()), cargo_target: target.as_ref().map(|(_, expected, _)| *expected), #[cfg(target_os = "linux")] seccomp, status };
            let expected_work = reservation.work.clone();
            let expected_tree_id = reservation.tree.tree_id.clone();
            let expected_pending = reservation.pending.pending_operation_id.clone();
            match self.owner.launch_owned(request, prepared, reservation) {
                OwnedCheckLaunch::Refused(error) => Err(error),
                OwnedCheckLaunch::Uncertain(uncertain) => {
                    let super::super::linux_bubblewrap::UncertainOwnedCheck { tree, closure, error } = *uncertain;
                    let closure = closure.filter(|c| matches!(c.status, TreeCloseStatus::CleanupUnconfirmed));
                    match (tree, closure) {
                        (Some(tree), Some(closure)) if tree.root_pid != 0 && !tree.root_start_identity.is_empty() && closure.tree_id == tree.tree_id && closure.scope == tree.scope =>
                            Ok(Launch::Uncertain { kind: CheckSandboxKind::Native, tree, closure: Box::new(closure), error }),
                        (_, closure) => Ok(Launch::Unidentified { kind: CheckSandboxKind::Native, closure: closure.map(Box::new), error }),
                    }
                }
                OwnedCheckLaunch::Started { ownership, mut handle } => {
                    let owned = *ownership;
                    let tree = owned.tree;
                    let valid = tree.root_pid != 0 && tree.root_pid == handle.root_pid() && !tree.root_start_identity.is_empty()
                        && !tree.boot_identity.is_empty() && owned.work == expected_work && tree.tree_id == expected_tree_id
                        && owned.pending.pending_operation_id == expected_pending
                        && owned.work.scope == tree.scope && owned.work.owner_epoch == tree.owner_epoch
                        && owned.pending.scope == tree.scope && owned.pending.tree_id == tree.tree_id
                        && matches!(owned.pending.status, TreeCloseStatus::CleanupUnconfirmed)
                        && owned.pending.pending_operation_id.as_deref().is_some_and(|id| !id.is_empty())
                        && !tree.tree_id.is_empty() && !tree.lifecycle_claim_ref.is_empty()
                        && !tree.supervision_ref.is_empty() && !tree.work_identity_ref.is_empty();
                    if !valid {
                        let pending = handle.pending_close();
                        let closure = matches!(pending.status, TreeCloseStatus::CleanupUnconfirmed).then_some(Box::new(pending));
                        return Ok(Launch::Unidentified { kind: CheckSandboxKind::Native, closure, error: failed() });
                    }
                    self.handle = Some(handle);
                    Ok(Launch::Started { kind: CheckSandboxKind::Native, tree })
                }
            }
        }
        fn poll_output(&mut self, slice: Duration) -> Result<Event, WeftonError> {
            use super::super::linux_bubblewrap::OwnedCheckEvent;
            match self.handle.as_mut().ok_or_else(failed)?.poll_output(slice)? {
                OwnedCheckEvent::Data { stderr, bytes } if bytes.len() <= CHECK_CHUNK_BYTES => {
                    let len = bytes.len(); let mut chunk = Box::new([0; CHECK_CHUNK_BYTES]);
                    chunk[..len].copy_from_slice(&bytes); Ok(Event::Data { stderr, bytes: chunk, len })
                }
                OwnedCheckEvent::Eof(stderr) => Ok(Event::Eof(stderr)),
                OwnedCheckEvent::Exit(exit) => Ok(Event::Exit(exit)),
                OwnedCheckEvent::Idle => Ok(Event::Idle),
                OwnedCheckEvent::Data { .. } => Err(failed()),
            }
        }
        fn poll_close(&mut self, _: &ProcessTreeIdentity, mode: TreeCloseMode, request: &CheckExecutionRequest, slice: Duration) -> Option<TreeCloseResult> {
            if matches!(mode, TreeCloseMode::Cancel) {
                self.read_before_kill();
            }
            self.handle.as_mut()?.poll_close(mode, request, slice)
        }
        fn pending_close(&mut self, _: &ProcessTreeIdentity) -> TreeCloseResult {
            let mut pending = self.handle.as_mut().expect("started launch has a handle").pending_close();
            pending.status = wefton_contracts::platform_tree_records::TreeCloseStatus::CleanupUnconfirmed;
            pending.verified_scopes.clear();
            pending
        }
        fn final_facts(&mut self) -> Option<CheckScopeFacts> {
            let (start, end) = self.facts.as_mut()?.read();
            let unit = self.unit.as_mut()?;
            let mut facts = if let Some(end) = end {
                if end.oom_kill.is_some_and(|count| count > 0) {
                    unit.settle();
                } else {
                    unit.ended();
                }
                end
            } else {
                // The holder did not live to the end, so no end facts exist.
                // The unit never names a breach (the manager continues our
                // scopes), so the last facts seen stand, with unreadable
                // counters: a guessed memory kill would be a lie.
                let limits = start.map(|mut facts| {
                    facts.oom_kill = None;
                    facts.pids_max_events = None;
                    facts
                });
                self.before_kill.take().or(limits)?
            };
            if !unit.owns(&facts) {
                facts.oom_kill = None;
            }
            facts.scratch_used_bytes = self.scratch.and_then(scratch_used_bytes);
            Some(facts)
        }
    }
    /// Most entries ever walked below the scratch dir: past that the
    /// room counts as full, so a hostile tree cannot stall the verdict.
    const SCRATCH_WALK_ENTRIES: usize = 100_000;

    /// Bytes below the scratch dir. The scratch is fresh per run, so this
    /// is what the run wrote. Links are never followed: a link counts its
    /// own bytes only. `None` when the tree could not be read at all.
    fn scratch_used_bytes(scratch: &Path) -> Option<u64> {
        let mut stack = vec![scratch.to_path_buf()];
        let mut entries = 0usize;
        let mut used = 0u64;
        while let Some(dir) = stack.pop() {
            let read = std::fs::read_dir(&dir).ok()?;
            for entry in read {
                let entry = entry.ok()?;
                entries += 1;
                if entries > SCRATCH_WALK_ENTRIES {
                    return Some(u64::MAX);
                }
                let kind = entry.file_type().ok()?;
                if kind.is_dir() {
                    stack.push(entry.path());
                } else {
                    // Never followed: a link counts its own bytes only.
                    used = used.saturating_add(
                        std::fs::symlink_metadata(entry.path()).ok()?.len(),
                    );
                }
            }
        }
        Some(used)
    }

    #[allow(unsafe_code)]
    fn inherit_target(command: &mut Command, fd: i32) {
        use std::os::unix::process::CommandExt;
        // SAFETY: the target remains open across launch_owned. fcntl changes the
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    /// The build-cache descriptor handed to the sandbox. The holder shell
    /// uses a single-digit descriptor of its own, so this one stays above.
    struct TargetFd(i32, Option<std::os::fd::OwnedFd>);
    impl std::ops::Deref for TargetFd {
        type Target = i32;
        fn deref(&self) -> &i32 {
            &self.0
        }
    }
    impl TargetFd {
        #[allow(unsafe_code)]
        fn above_holder(fd: i32) -> std::io::Result<Self> {
            use std::os::fd::FromRawFd;
            if fd >= 10 {
                return Ok(Self(fd, None));
            }
            // SAFETY: fcntl only duplicates a descriptor that is open here.
            let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
            if copy < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: the copy was just returned and is owned here.
            Ok(Self(copy, Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(copy) })))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_cargo_target(
        plan: &mut CheckLaunchPlan,
        request: &CheckExecutionRequest,
        data: Option<&Path>,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<(wefton_host_state::cargo_targets::CargoTarget, wefton_host_state::cargo_targets::TargetMountExpectation, TargetFd)>, WeftonError> {
        if request.argv.first().is_none_or(|tool| tool != "cargo") {
            return Ok(None);
        }
        let data = data.filter(|data| *data == Path::new(&work.scope.data_dir_identity))
            .ok_or_else(cargo_error)?;
        if work.scope.project_id.as_deref() != Some(work.project_id.as_str())
            || Path::new(&work.context_identity_ref) != request.copy_path
            || ["/usr", "/lib", "/lib64", "/etc/alternatives"].iter().any(|host| {
                Path::new(host).canonicalize().is_ok_and(|host| data.starts_with(&host) || host.starts_with(data))
            })
        {
            return Ok(None);
        }
        let target = match wefton_host_state::cargo_targets::prepare_bounded(data, &work.project_id, &request.copy_path, deadline, cancelled) {
            Ok(target) => target,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => return Err(cancelled_error()),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut && Instant::now() >= deadline => return Err(expired_error()),
            Err(_) => return Ok(None),
        };
        if !target.matches(data, &request.copy_path, target.path()) {
            return Ok(None);
        }
        let Some(expected) = target.mount_expectation() else {
            return Ok(None);
        };
        let Ok(held) = TargetFd::above_holder(target.lease().as_raw_fd()) else {
            return Ok(None);
        };
        let Ok(fd) = held.0.try_into() else {
            return Ok(None);
        };
        let Some(separator) = plan.argv.iter().position(|arg| arg == "--") else {
            return Ok(None);
        };
        let mut mounts = Vec::new();
        if super::super::linux_rust_toolchain::RustToolchain::append_target_mount(&mut mounts, target.path(), fd).is_err() {
            return Ok(None);
        }
        plan.argv.splice(separator..separator, mounts.into_iter().map(OsString::from));
        Ok(Some((target, expected, held)))
    }

    fn failed() -> WeftonError {
        WeftonError { code: ErrorCode::IoError, message: "verification backend failed".into(),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("verification_backend_failed".into()))].into() }
    }
    fn status_error(detail: &str) -> WeftonError {
        WeftonError { code: ErrorCode::IoError, message: format!("verification sandbox status unavailable: {detail}"),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("sandbox_status_unavailable".into()))].into() }
    }
    /// Carry the syscall filter on a bwrap check plan: splice
    /// `--seccomp <fd>` before the command separator and hand back the
    /// filter file (kept open until the spawn). Plans that do not run
    /// through bubblewrap (executor fakes) pass through untouched; a
    /// bwrap plan without a separator, or without a filter, is refused.
    /// Direct callers refuse the untouched plans themselves: a check
    /// without a filter must never start.
    fn attach_seccomp_filter(
        plan: &mut CheckLaunchPlan,
    ) -> Result<Option<wefton_process::sealed_filter::SealedFilter>, WeftonError> {
        let bwrap = plan
            .argv
            .first()
            .is_some_and(|exe| super::is_bubblewrap(std::path::Path::new(exe)));
        if !bwrap {
            return Ok(None);
        }
        let filter =
            wefton_process::sealed_filter::SealedFilter::create().map_err(|_| failed())?;
        let Some(separator) = plan.argv.iter().position(|arg| arg == "--") else {
            return Err(failed());
        };
        plan.argv.splice(
            separator..separator,
            [
                std::ffi::OsString::from("--seccomp"),
                std::ffi::OsString::from(filter.fd_number()),
            ],
        );
        Ok(Some(filter))
    }
    fn cargo_error() -> WeftonError {
        WeftonError { code: ErrorCode::IoError, message: "Cargo target cache unavailable / 無法使用 Cargo 建置快取".into(),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("cargo_target_unavailable".into()))].into() }
    }
    fn cancelled_error() -> WeftonError {
        WeftonError { code: ErrorCode::IoError, message: "verification check cancelled before spawn / 驗證檢查已在啟動前取消".into(),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("check_cancelled".into()))].into() }
    }
    fn expired_error() -> WeftonError {
        WeftonError { code: ErrorCode::IoError, message: "verification deadline expired before spawn / 驗證期限已在啟動前屆滿".into(),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("check_deadline_expired".into()))].into() }
    }
    fn signal_name(signal: i32) -> String {
        let names = ["", "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGBUS", "SIGFPE", "SIGKILL", "SIGUSR1", "SIGSEGV", "SIGUSR2", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGSTKFLT", "SIGCHLD", "SIGCONT", "SIGSTOP", "SIGTSTP", "SIGTTIN", "SIGTTOU", "SIGURG", "SIGXCPU", "SIGXFSZ", "SIGVTALRM", "SIGPROF", "SIGWINCH", "SIGIO", "SIGPWR", "SIGSYS"];
        usize::try_from(signal).ok().and_then(|n| names.get(n)).map_or_else(|| if (34..=64).contains(&signal) { format!("SIGRTMIN+{}", signal - 34) } else { format!("SIG{signal}") }, |name| (*name).into())
    }
    impl CheckLaunch for NativeLaunch {
        fn launch(&mut self, _: &CheckExecutionRequest) -> Result<Launch, WeftonError> {
            let seccomp = attach_seccomp_filter(&mut self.plan)?;
            // A direct spawn without a filter is refused, whatever the
            // launcher is called: /bin/true would otherwise "run the
            // check" with no sandbox and no filter at all.
            let Some(seccomp) = seccomp else {
                return Err(failed());
            };
            self.plan.table.admit(&self.plan.argv[1..]).map_err(|_| failed())?;
            let mut cmd = Command::new(&self.plan.argv[0]);
            cmd.args(&self.plan.argv[1..]).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            install_limits(&mut cmd, self.plan.caps);
            seccomp.arm(&mut cmd);
            let child = wefton_process::reap::Waited::spawn(&mut cmd).map_err(|_| failed())?;
            self.attach(child);
            Ok(Launch::Started { kind: CheckSandboxKind::Native, tree: self.tree.clone() })
        }

        #[allow(unsafe_code)]
        fn poll_output(&mut self, slice: Duration) -> Result<Event, WeftonError> {
            #[repr(C)]
            struct PollFd { fd: i32, events: i16, revents: i16 }
            unsafe extern "C" { fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32; }
            let child = self.child.as_mut().ok_or_else(failed)?;
            if !self.exited && let Some(status) = child.try_wait().map_err(|_| failed())? {
                self.exited = true;
                return Ok(Event::Exit(ChildExit { exit_code: status.code(), signal: status.signal().map(signal_name) }));
            }
            let mut fds = [PollFd { fd: child.stdout_mut().map_or(-1, |s| s.as_raw_fd()), events: 1, revents: 0 }, PollFd { fd: child.stderr_mut().map_or(-1, |s| s.as_raw_fd()), events: 1, revents: 0 }];
            // SAFETY: fds points to two initialized pollfd values for the duration of the call.
            let ready = unsafe { poll(fds.as_mut_ptr(), fds.len(), slice.as_millis().min(i32::MAX as u128) as i32) };
            if ready < 0 {
                return if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted { Ok(Event::Idle) } else { Err(failed()) };
            }
            for (i, fd) in fds.iter().enumerate() {
                if fd.revents != 0 {
                    let mut bytes = Box::new([0; CHECK_CHUNK_BYTES]);
                    let len = if i == 0 { child.stdout_mut().ok_or_else(failed)?.read(&mut *bytes) } else { child.stderr_mut().ok_or_else(failed)?.read(&mut *bytes) }.map_err(|_| failed())?;
                    if len == 0 { if i == 0 { child.take_stdout(); } else { child.take_stderr(); } return Ok(Event::Eof(i == 1)); }
                    return Ok(Event::Data { stderr: i == 1, bytes, len });
                }
            }
            Ok(Event::Idle)
        }

        fn poll_close(&mut self, _: &ProcessTreeIdentity, mode: TreeCloseMode, _: &CheckExecutionRequest, slice: Duration) -> Option<TreeCloseResult> {
            // Cancel ends the whole tree and proves it empty; Drain only
            // waits for the natural exit (the supervisor escalates to
            // Cancel when the wall budget runs out). Both cover processes
            // sighted while attached and since reparented away. While the
            // tree is still live or not provable, None asks the supervisor
            // to poll again within the cleanup allowance instead of
            // reporting early; the unconfirmed set is carried into the next
            // attempt so orphans reparented between the attempts stay
            // visible.
            use wefton_process::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict, end_contained_tree};
            let Some(child) = self.child.as_mut() else {
                return Some(self.pending.clone());
            };
            let end = Instant::now() + slice;
            let options = TreeEndOptions {
                prior: &self.unconfirmed,
                cgroup: None,
                mode: if matches!(mode, TreeCloseMode::Cancel) { TreeEndMode::Kill } else { TreeEndMode::Drain },
                reap_root: true,
                deadline: end,
                proc_root: None,
            };
            let verdict = match &self.registry {
                Some(registry) => registry.end(child, &options),
                None => end_contained_tree(child, &options),
            };
            match verdict {
                TreeEndVerdict::ProvenEmpty => {
                    let _ = self.child.take();
                    if let Some(registry) = self.registry.as_ref() {
                        registry.stop();
                    }
                    self.unconfirmed = CompleteTreeMembers::default();
                    Some(self.pending.clone())
                }
                TreeEndVerdict::StillAlive(alive) => {
                    self.unconfirmed.extend(alive);
                    None
                }
                // The owned path never names unconfirmed strays; kept for
                // the shared verdict.
                TreeEndVerdict::Unconfirmed(_) | TreeEndVerdict::NotProvable(_) => None,
            }
        }
        fn pending_close(&mut self, _: &ProcessTreeIdentity) -> TreeCloseResult { self.pending.clone() }
    }
}
