//! Windows side of the process-container probe: reads the OS build, keeps the probe record in
//! the owner-only control folder and runs the canary through real process-container launches.
//!
//! The record is fail-closed: before anything is launched the probe takes an exclusive lock and
//! atomically replaces the earlier record with an "in progress" marker, so a probe that fails,
//! is stopped, or cannot write its result never leaves an earlier result in force.
//!
//! The canary never lets the container library fall back to an AppContainer tier: it asks the
//! library which tier this exact request would get, and only after a base-container answer
//! with no degradation does it prepare its fixtures (the only host permission change it makes,
//! on its own scratch files) and launch; each launch asks again. Every library warning fails
//! the launch.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::mxc_mode::{
    CONTROL_DIR, CheckLine, LOCK_FILE, OsBuild, ProbeRecord, REASON_PROBE_BUSY, RECORD_FILE,
    RECORD_MAX_BYTES, record_path,
};
use crate::mxc_mode_child::{
    Action, CHILD_FLAG, NONCE_ENV, Report, Request, new_nonce, nonce_digest,
};
pub use crate::mxc_mode_controls::find_git;
use crate::mxc_mode_controls::{Listeners, connect_any, git_root};
use crate::mxc_mode_judge::{LaunchSeen, launch_lines};
use crate::win_mxc_os::{ControlDir, ControlLock};

/// The container tier the mode requires.
pub const REQUIRED_TIER: &str = "base-container";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const LAUNCH_TIMEOUT_MS: u32 = 60_000;
/// Name of the probe's own space under its scratch folder.
const PROBE_SPACE: &str = "probe";

/// Reads the Windows build and update number; `None` when either cannot be read.
#[allow(unsafe_code)]
pub fn read_os_build() -> Option<OsBuild> {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_DWORD, RegGetValueW};
    use windows::core::{PCSTR, PCWSTR, w};
    #[repr(C)]
    struct VersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    type RtlGetVersion = unsafe extern "system" fn(*mut VersionInfo) -> i32;
    // SAFETY: ntdll is mapped in every process; the function pointer has the documented
    // signature; every out-pointer points at a live local of the size passed.
    unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let address = GetProcAddress(ntdll, PCSTR(c"RtlGetVersion".as_ptr().cast()))?;
        let rtl_get_version: RtlGetVersion = std::mem::transmute(address);
        let mut info = VersionInfo {
            size: std::mem::size_of::<VersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        if rtl_get_version(&mut info) != 0 || info.major != 10 || info.build == 0 {
            return None;
        }
        let mut update: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            PCWSTR(w!("UBR").as_ptr()),
            RRF_RT_DWORD,
            None,
            Some(std::ptr::addr_of_mut!(update).cast()),
            Some(&mut size),
        );
        (status.0 == 0).then_some(OsBuild::new(info.build, update))
    }
}

/// A probe refusal: bilingual message, stable reason and what happened to the earlier record
/// (`unchanged`, `cleared`, or `incomplete` when the in-progress marker stays).
fn refusal(code: ErrorCode, reason: &str, en: &str, zh: &str, record: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [
            ("reason".to_owned(), JsonValue::String(reason.to_owned())),
            ("message_zh_tw".to_owned(), JsonValue::String(zh.to_owned())),
            (
                "record_state".to_owned(),
                JsonValue::String(record.to_owned()),
            ),
        ]
        .into(),
    }
}

/// The bytes of the probe record, `None` when there is none. `Err` when the control folder or
/// the record is linked, not owner-only, read-only, too large, or cannot be opened.
pub fn read_record_bytes(data_dir: &Path) -> Result<Option<Vec<u8>>, WeftonError> {
    match ControlDir::open(data_dir, CONTROL_DIR, false)? {
        Some(dir) => dir.read(RECORD_FILE, RECORD_MAX_BYTES),
        None => Ok(None),
    }
}

/// A running probe: it holds the lock and has replaced the earlier record with its marker.
pub struct ProbeSession {
    dir: ControlDir,
    _lock: ControlLock,
    record: PathBuf,
}

/// Starts a probe before anything is launched: creates or verifies the owner-only control
/// folder, takes the probe lock, and replaces the earlier record with `marker`. When the
/// marker cannot be written the earlier record is removed instead; when neither works the
/// probe stops here (and the reader cannot use that record either: it reads only a record it
/// could delete).
pub fn begin_probe(data_dir: &Path, marker: &str) -> Result<ProbeSession, WeftonError> {
    let unusable = || {
        refusal(
            ErrorCode::Forbidden,
            "control_dir_unusable",
            "the control folder is not an owner-only plain folder (or is linked); remove it and run the probe again",
            "control 資料夾不是僅限擁有者的一般資料夾（或是連結）；請移除後重新執行測試",
            "unchanged",
        )
    };
    let dir = match ControlDir::open(data_dir, CONTROL_DIR, true) {
        Ok(Some(dir)) => dir,
        _ => return Err(unusable()),
    };
    let lock = match dir.try_lock(LOCK_FILE) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return Err(refusal(
                ErrorCode::Conflict,
                REASON_PROBE_BUSY,
                "another process-container probe is running on this data directory; wait for it to finish",
                "這個資料目錄上已有另一個 process-container 測試在執行；請等它完成",
                "unchanged",
            ));
        }
        Err(_) => return Err(unusable()),
    };
    if dir.replace(RECORD_FILE, marker.as_bytes()).is_err() {
        return Err(match dir.remove(RECORD_FILE) {
            Ok(_) => refusal(
                ErrorCode::IoError,
                "record_marker_failed",
                "the probe could not record that it started, so it cleared the earlier probe record and ran no check",
                "測試無法記錄已開始，因此清除了先前的測試紀錄，且未執行任何檢查",
                "cleared",
            ),
            Err(_) => refusal(
                ErrorCode::IoError,
                "record_not_cleared",
                "the earlier probe record could neither be replaced nor removed, so no check was run and the record is not trusted",
                "先前的測試紀錄無法取代也無法移除，因此未執行任何檢查，且該紀錄不予採信",
                "unchanged",
            ),
        });
    }
    Ok(ProbeSession {
        dir,
        _lock: lock,
        record: record_path(data_dir),
    })
}

impl ProbeSession {
    /// Replaces the marker with the finished record; on failure the marker stays and status
    /// reports that the probe did not finish.
    pub fn finish(self, record: &ProbeRecord) -> Result<PathBuf, WeftonError> {
        self.dir
            .replace(RECORD_FILE, record.to_json().to_string().as_bytes())
            .map_err(|_| {
                refusal(
                    ErrorCode::IoError,
                    "record_write_failed",
                    "the probe result could not be written; the record now says the probe did not finish",
                    "無法寫入測試結果；紀錄顯示測試未完成",
                    "incomplete",
                )
            })?;
        Ok(self.record)
    }
}

/// What the canary needs from the caller.
pub struct CanaryInputs<'a> {
    /// A fresh, empty folder under the data directory; the caller removes it afterwards.
    pub scratch: &'a Path,
    /// The wefton executable, started inside the container as the canary child.
    pub exe: &'a Path,
    /// `host:port` of an outside service a turn would need (the outbound checks).
    pub outbound: &'a str,
    /// `git.exe` found on the host, if any.
    pub git: Option<PathBuf>,
    /// The owner-only control folder; the container must not be able to write it.
    pub control: &'a Path,
}

/// Space folders and fixture paths of one canary run.
struct Layout {
    space: PathBuf,
    work: PathBuf,
    tmp: PathBuf,
    home: PathBuf,
    local: PathBuf,
    roaming: PathBuf,
    owner_only: PathBuf,
    users_readable: PathBuf,
}

/// Creates the space folders only: no file, no permission change.
fn prepare_space(scratch: &Path) -> Result<Layout, String> {
    // The space folders come from the one derive function the launch path uses.
    let space = crate::win_launch_env::SpaceLayout::derive(scratch, PROBE_SPACE)
        .map_err(|e| format!("derive the space: {}", e.message))?;
    for dir in space.folders() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    Ok(Layout {
        work: space.work.clone(),
        tmp: space.tmp.clone(),
        home: space.home.clone(),
        local: space.appdata_local.clone(),
        roaming: space.appdata_roaming.clone(),
        owner_only: scratch.join("outside").join("owner-only.txt"),
        users_readable: scratch.join("outside-users").join("users-readable.txt"),
        space: space.root.clone(),
    })
}

/// Writes both fixtures (after the tier answer). The second one is made readable by every
/// local user (BUILTIN\Users), like files on a shared drive: the container must still not read
/// it. The host then reads both, so a denial inside means something.
fn prepare_fixtures(layout: &Layout) -> Result<(), String> {
    for file in [&layout.owner_only, &layout.users_readable] {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create fixture folder: {e}"))?;
        }
        std::fs::write(file, b"wefton probe fixture").map_err(|e| format!("write fixture: {e}"))?;
    }
    let icacls = PathBuf::from(crate::win_probe_os::system_directory()).join("icacls.exe");
    let users = &layout.users_readable;
    for target in [users.parent().unwrap_or(users), users] {
        let status = std::process::Command::new(&icacls)
            .arg(target)
            .args(["/grant", "*S-1-5-32-545:(RX)", "/Q"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("icacls: {e}"))?;
        if !status.success() {
            return Err(format!("icacls exit {:?}", status.code()));
        }
    }
    for file in [&layout.owner_only, users] {
        std::fs::read(file).map_err(|e| format!("host read {}: {e}", file.display()))?;
    }
    Ok(())
}

/// One launch: the filesystem and network policy plus the actions for the child.
struct Launch<'a> {
    exe: &'a Path,
    layout: &'a Layout,
    readonly: Vec<String>,
    network_open: bool,
    request: Request,
    nonce: String,
    path_var: String,
}

fn container_request(launch: &Launch<'_>) -> mxc_sdk::v1::ContainerRequest {
    use mxc_sdk::v1::configs::ProcessContainerConfig;
    use mxc_sdk::v1::{
        ClipboardPolicy, ContainerRequest, Containment, FilesystemPolicy, NetworkAction,
        NetworkEgressPolicy, NetworkIngressPolicy, NetworkPolicy, UiPolicy,
    };
    let text = |p: &Path| p.display().to_string();
    let layout = launch.layout;
    let command = format!(
        "\"{}\" {CHILD_FLAG} {}",
        launch.exe.display(),
        launch.request.to_arg()
    );
    let egress = if launch.network_open {
        NetworkAction::Allow
    } else {
        NetworkAction::Deny
    };
    ContainerRequest {
        filesystem: Some(FilesystemPolicy {
            readwrite_paths: vec![text(&layout.space)],
            readonly_paths: launch.readonly.clone(),
            ..FilesystemPolicy::default()
        }),
        network: Some(NetworkPolicy {
            egress: Some(NetworkEgressPolicy {
                default: Some(egress),
                ..NetworkEgressPolicy::default()
            }),
            ingress: Some(NetworkIngressPolicy {
                default: Some(NetworkAction::Deny),
                host_loopback: Some(NetworkAction::Deny),
            }),
            runtime_config: None,
        }),
        // Console programs that load user32 (through shell32, as wefton and the vendor CLIs
        // do) fail to start with STATUS_DLL_INIT_FAILED when Win32k calls are disallowed, so
        // Win32k stays on like the base mode's private desktop. The desktop objects stay
        // isolated per container (ProcessContainerUi default), with no clipboard and no input
        // injection.
        ui: Some(UiPolicy {
            disable: false,
            clipboard: ClipboardPolicy::None,
            allow_input_injection: false,
        }),
        timeout_ms: Some(LAUNCH_TIMEOUT_MS),
        containment: Containment::ProcessContainer(ProcessContainerConfig::default()),
        working_directory: Some(text(&layout.work)),
        environment: Some(vec![
            ("TEMP".into(), text(&layout.tmp)),
            ("TMP".into(), text(&layout.tmp)),
            ("USERPROFILE".into(), text(&layout.home)),
            ("HOME".into(), text(&layout.home)),
            ("LOCALAPPDATA".into(), text(&layout.local)),
            ("APPDATA".into(), text(&layout.roaming)),
            ("PATH".into(), launch.path_var.clone()),
            (NONCE_ENV.into(), launch.nonce.clone()),
        ]),
        inherit_default_environment: Some(true),
        ..ContainerRequest::new(command)
    }
}

/// The tier the container library would pick for `request`; `Err` names why it is not the
/// required tier (in which case nothing may be launched).
fn tier_gate(request: &mxc_sdk::v1::ContainerRequest) -> Result<String, String> {
    let output = mxc_sdk::v1::probe(Some(request)).map_err(|e| format!("probe failed: {e}"))?;
    let tier = output.tier.unwrap_or("none");
    let facts = format!(
        "tier {tier}, api {}",
        if output.probes.base_container_api_present {
            "present"
        } else {
            "absent"
        }
    );
    if let Some(error) = output.error {
        return Err(format!("{facts}, error: {error}"));
    }
    if tier != REQUIRED_TIER
        || output.needs_dacl_augmentation != Some(false)
        || !output.probes.base_container_api_present
        || !output.warnings.is_empty()
    {
        return Err(format!(
            "{facts}, folder permission change {:?}, warnings: {}",
            output.needs_dacl_augmentation,
            output.warnings.join(" | ")
        ));
    }
    Ok(facts)
}

/// Runs one launch (asking for the tier again first). Exit 0 and a readable report are
/// required here; warnings and the nonce are judged by `launch_lines`.
fn run_launch(request: mxc_sdk::v1::ContainerRequest, nonce: &str) -> Result<LaunchSeen, String> {
    use mxc_sdk::v1::{RunOptions, TelemetryConfig, WaitResult};
    tier_gate(&request)?;
    let result = mxc_sdk::v1::run(
        request,
        RunOptions {
            telemetry: Some(TelemetryConfig {
                enabled: Some(false),
            }),
        },
    )
    .map_err(|e| format!("launch failed: {e}"))?;
    let stderr: String = String::from_utf8_lossy(&result.stderr)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if !matches!(result.outcome, WaitResult::Exited(0)) {
        let outcome = match result.outcome {
            WaitResult::Exited(code) => format!("exit 0x{:08X}", code as u32),
            other => format!("{other:?}"),
        };
        return Err(format!(
            "child ended {outcome}; stderr: {stderr}; warnings: {}",
            result.warnings.join(" | ")
        ));
    }
    let report = Report::from_json(&String::from_utf8_lossy(&result.stdout))
        .ok_or_else(|| format!("child report unreadable: {stderr}"))?;
    Ok(LaunchSeen {
        report,
        warnings: result.warnings,
        nonce: nonce.to_owned(),
    })
}

/// Runs the whole canary with the real container library. The lines come in a fixed order
/// (the caller adds the OS line and shapes the record with `mxc_mode_judge::assemble`).
pub fn run_canary(inputs: &CanaryInputs<'_>) -> Vec<CheckLine> {
    run_canary_with(inputs, &tier_gate, &run_launch)
}

type TierFn<'f> = &'f dyn Fn(&mxc_sdk::v1::ContainerRequest) -> Result<String, String>;
type RunFn<'f> = &'f dyn Fn(mxc_sdk::v1::ContainerRequest, &str) -> Result<LaunchSeen, String>;

fn run_canary_with(inputs: &CanaryInputs<'_>, tier: TierFn<'_>, run: RunFn<'_>) -> Vec<CheckLine> {
    let mut lines = Vec::new();
    let text = |p: &Path| p.display().to_string();

    // Host-side controls: without them a "denied" inside could mean "nothing to reach".
    let listeners = Listeners::start();
    let loopback = listeners.as_ref().map_err(Clone::clone).and_then(|l| {
        TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], l.port)), CONNECT_TIMEOUT)
            .and_then(|_| {
                TcpStream::connect_timeout(
                    &SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, l.port)),
                    CONNECT_TIMEOUT,
                )
            })
            .map_err(|e| e.to_string())?;
        match l.count() {
            2 => Ok(l.port),
            n => Err(format!("{n} of 2 control connections seen")),
        }
    });
    lines.push(CheckLine::new(
        "control_loopback",
        match &loopback {
            Ok(port) => format!("ok: 127.0.0.1 and [::1] port {port}"),
            Err(error) => format!("failed: {error}"),
        },
    ));
    // The concrete address the host reached: the open container must reach the same one
    // before the network-off container's denial of it counts.
    let address = connect_any(inputs.outbound);
    lines.push(CheckLine::new(
        "control_outbound",
        match &address {
            Ok(a) => format!("ok: {} via {a}", inputs.outbound),
            Err(error) => format!("failed: {error}"),
        },
    ));
    lines.push(CheckLine::new(
        "control_git",
        match &inputs.git {
            Some(git) => format!("ok: {}", text(git)),
            None => "failed: no git.exe on PATH".to_owned(),
        },
    ));

    let layout = match prepare_space(inputs.scratch) {
        Ok(layout) => layout,
        Err(error) => {
            lines.push(CheckLine::new(
                "container_tier",
                format!("not_run: the space could not be prepared: {error}"),
            ));
            return lines;
        }
    };
    let port = listeners.as_ref().map(|l| l.port).unwrap_or(9);
    let base_before = listeners
        .as_ref()
        .map(|l| l.accepted.load(Ordering::SeqCst))
        .unwrap_or(0);
    let exe_dir = inputs.exe.parent().unwrap_or(inputs.exe);
    let system = crate::win_probe_os::system_directory();
    let windows_dir = Path::new(&system).parent().map(text).unwrap_or_default();
    let git = inputs
        .git
        .clone()
        .unwrap_or_else(|| PathBuf::from(r"C:\git-not-found\git.exe"));
    let mut readonly = vec![text(exe_dir)];
    let mut path_var = format!("{system};{windows_dir}");
    if inputs.git.is_some() {
        readonly.push(text(&git_root(&git)));
        if let Some(dir) = git.parent() {
            path_var.push(';');
            path_var.push_str(&text(dir));
        }
    }
    // With no host address the paired line cannot pass (TEST-NET address, never reached).
    let address_text = address
        .as_ref()
        .map_or_else(|_| "192.0.2.1:443".to_owned(), ToString::to_string);
    let connect = |target: String| Action::Connect { target };
    let open_actions = [
        (
            "write_in_space",
            Action::Write {
                folder: text(&layout.work),
            },
        ),
        (
            "write_in_temp",
            Action::Write {
                folder: text(&layout.tmp),
            },
        ),
        (
            "read_owner_file_denied",
            Action::Read {
                path: text(&layout.owner_only),
            },
        ),
        (
            "read_users_file_denied",
            Action::Read {
                path: text(&layout.users_readable),
            },
        ),
        (
            "write_control_denied",
            Action::Write {
                folder: text(inputs.control),
            },
        ),
        (
            "loopback_ipv4_blocked",
            connect(format!("127.0.0.1:{port}")),
        ),
        ("loopback_ipv6_blocked", connect(format!("[::1]:{port}"))),
        (
            "loopback_name_blocked",
            connect(format!("localhost:{port}")),
        ),
        ("outbound_name_allowed", connect(inputs.outbound.to_owned())),
        ("outbound_address_allowed", connect(address_text.clone())),
        (
            "shell_starts",
            Action::Shell {
                program: format!("{system}\\cmd.exe"),
            },
        ),
        (
            "git_commit",
            Action::Git {
                program: text(&git),
                folder: text(&layout.work),
            },
        ),
    ];
    let off_actions = [
        (
            "network_off_name_blocked",
            connect(inputs.outbound.to_owned()),
        ),
        ("network_off_address_blocked", connect(address_text)),
        (
            "network_off_loopback_blocked",
            connect(format!("127.0.0.1:{port}")),
        ),
    ];
    let launch = |network_open: bool, actions: &[(&str, Action)]| {
        let nonce = new_nonce().unwrap_or_default();
        Launch {
            exe: inputs.exe,
            layout: &layout,
            readonly: readonly.clone(),
            network_open,
            request: Request {
                timeout_ms: CONNECT_TIMEOUT.as_millis() as u64,
                nonce_sha256: nonce_digest(&nonce),
                checks: actions
                    .iter()
                    .map(|(id, action)| ((*id).to_owned(), action.clone()))
                    .collect(),
            },
            nonce,
            path_var: path_var.clone(),
        }
    };
    let ids = |actions: &[(&'static str, Action)]| -> Vec<&'static str> {
        actions.iter().map(|(id, _)| *id).collect()
    };
    let start = |launch: Launch<'_>| -> Result<LaunchSeen, String> {
        if launch.nonce.is_empty() {
            return Err("no nonce could be drawn for this launch".into());
        }
        run(container_request(&launch), &launch.nonce)
    };

    // The tier answer comes before any fixture or launch.
    let open = launch(true, &open_actions);
    let tier_answer = tier(&container_request(&open));
    lines.push(CheckLine::new(
        "container_tier",
        match &tier_answer {
            Ok(facts) => format!("ok: {facts}"),
            Err(error) => format!("failed: {error}"),
        },
    ));
    let (open_outcome, off_outcome) = if tier_answer.is_ok() {
        let fixtures = prepare_fixtures(&layout);
        lines.push(CheckLine::new(
            "control_fixtures",
            match &fixtures {
                Ok(()) => "ok: wrote and read both fixtures".to_owned(),
                Err(error) => format!("failed: {error}"),
            },
        ));
        (start(open), start(launch(false, &off_actions)))
    } else {
        lines.push(CheckLine::new(
            "control_fixtures",
            "not_run: the container tier was not confirmed, so no fixture was prepared",
        ));
        let cause = "the required container tier is not available".to_owned();
        (Err(cause.clone()), Err(cause))
    };
    lines.extend(launch_lines(
        "launch_network_open",
        &ids(&open_actions),
        open_outcome,
    ));
    lines.extend(launch_lines(
        "launch_network_off",
        &ids(&off_actions),
        off_outcome,
    ));

    // After the launches the host must still reach the same name and the same address, so a
    // denial in the network-off container was not an outage.
    let after = connect_any(inputs.outbound).and_then(|_| match &address {
        Ok(a) => TcpStream::connect_timeout(a, Duration::from_secs(5))
            .map(|_| *a)
            .map_err(|e| format!("{a}: {e}")),
        Err(_) => Err("control_outbound found no address".to_owned()),
    });
    lines.push(CheckLine::new(
        "control_outbound_after",
        match &after {
            Ok(a) => format!("ok: {} and {a} reached again", inputs.outbound),
            Err(error) => format!("failed: {error}"),
        },
    ));
    // Seen from outside: no connection from the container may have reached a listener.
    lines.push(CheckLine::new(
        "loopback_listener_untouched",
        match &listeners {
            Ok(l) => match l.count().saturating_sub(base_before) {
                0 => "ok: 0 connections".to_owned(),
                n => format!("failed: {n} connections"),
            },
            Err(error) => format!("failed: no listeners: {error}"),
        },
    ));
    lines
}

#[cfg(test)]
#[path = "mxc_mode_win_tests.rs"]
mod tests;
