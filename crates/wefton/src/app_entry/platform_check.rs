//! One report of every platform fault and every human-only step (O01).
//!
//! `setup` merges it into its summary and `doctor` prints it alone; both run
//! the same checks and the same sandbox canary, and collect all faults
//! instead of stopping at the first.
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[path = "platform_check/canary.rs"]
pub(crate) mod canary;
#[path = "platform_check/faults.rs"]
pub(crate) mod faults;

use crate::app_entry::setup_flow::{FlowReport, SetupFault, StepState};
use canary::{CanaryConfig, RedList};
use faults::Item;

/// Ubuntu installs all dependencies together. Desktop readiness still comes
/// from the live program probes and never gates setup or doctor.
pub(crate) fn ubuntu_install() -> String {
    let desktop = wefton_desktop::packages::missing_with(|_| false);
    let mut packages = vec!["git", "curl", "bubblewrap"];
    packages.extend(desktop);
    wefton_desktop::packages::install_line(&packages)
}

fn packages_missing(path: &std::ffi::OsStr, desktop: &[&str]) -> bool {
    !desktop.is_empty()
        || [wefton_process::host_git::GIT_PROGRAM, "curl", "bwrap"]
            .iter()
            .any(|name| {
                !std::env::split_paths(path).take(256).any(|dir| {
                    dir.is_absolute() && wefton_desktop::packages::present_probe(&dir.join(name))
                })
            })
}

/// Keep a package advisory out of the fault and readiness decisions. A
/// blocking git or bwrap repair can already be on the terminal screen.
pub(crate) fn render_with_packages(
    mut summary: Value,
    screen: Option<String>,
    desktop: &[&str],
) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if packages_missing(&path, desktop) {
        let command = ubuntu_install();
        if let Some(screen) = screen {
            return if screen.contains(&command) {
                screen
            } else {
                format!("{screen}\nUbuntu: {command}")
            };
        }
        summary["ubuntuInstall"] = command.into();
    }
    screen.unwrap_or_else(|| summary.to_string())
}

pub(crate) struct PlatformReport {
    pub(crate) faults: Vec<Item>,
    pub(crate) human_steps: Vec<Item>,
    namespace_advisory: Option<Item>,
    core_dump_advisory: Option<Item>,
    canary: canary::CanaryResult,
    runtime_list: Option<Value>,
    wsl: WslStatus,
}

/// What the report knows about Windows Subsystem for Linux: recognized
/// versions, whether systemd (and with it sandbox limits) is up, how
/// much memory the distro has, and whether distro-level facts (drives,
/// interop, the distro runtime folder) show this is a real distro
/// rather than a container under the WSL kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WslStatus {
    version: Option<wefton_isolation_backends::wsl::WslVersion>,
    systemd: bool,
    memory_mib: Option<u64>,
    distro: bool,
}

impl WslStatus {
    fn live() -> Self {
        Self {
            version: wefton_isolation_backends::wsl::detect(),
            systemd: wefton_isolation_backends::wsl::systemd_running(),
            memory_mib: wefton_isolation_backends::wsl::total_memory_mib(),
            distro: wefton_isolation_backends::wsl::distro_signals_present(),
        }
    }

    /// Plain Linux, no WSL: fake hosts pass this so reports stay hermetic
    /// wherever the suite runs.
    pub(crate) fn plain_linux() -> Self {
        Self {
            version: None,
            systemd: true,
            memory_mib: None,
            distro: false,
        }
    }

    fn json(&self) -> Value {
        json!({
            "detected": self.version.is_some(),
            "version": self.version.map(|version| version.number()),
            "systemd": self.systemd,
            "memoryMiB": self.memory_mib,
        })
    }
}

/// A distro under this much memory earns a human step: sandbox launches
/// default to 6 GB, so below 8 GB they may run out.
const WSL_MEMORY_STEP_MIB: u64 = 8192;

/// Faults and human steps for a WSL status. WSL1 is refused outright,
/// with or without distro signals: a real WSL1 distro with automount
/// and interop off has none, and a container under the WSL kernel never
/// reports V1. A WSL2 distro without systemd earns a step, not a fault:
/// launches already refuse without a scope exactly as on plain Linux, so
/// the report only shows the weaker state (as does the canary warning).
/// A small distro earns a memory step. Only that WSL2 distro advice
/// needs distro signals: a container under the WSL kernel shares its
/// release but is no distro, and systemd or memory advice would be wrong
/// there (as well as breaking the suite's exact step and fault
/// assertions). Pure over the status so tests drive every branch on any
/// machine.
fn wsl_items(status: &WslStatus) -> (Vec<Item>, Vec<Item>) {
    use wefton_isolation_backends::wsl::WslVersion;
    let mut faults = Vec::new();
    let mut human = Vec::new();
    match status.version {
        Some(WslVersion::V1) => {
            let distro = std::env::var("WSL_DISTRO_NAME").unwrap_or_else(|_| "<distro>".to_owned());
            faults.push(Item::new(
                "wsl1_unsupported",
                format!("wsl1 (distro {distro})"),
            ));
        }
        Some(WslVersion::V2) if status.distro => {
            if !status.systemd {
                human.push(Item::new("wsl_systemd_off", "systemd is not PID 1"));
            }
            if status
                .memory_mib
                .is_some_and(|mib| mib < WSL_MEMORY_STEP_MIB)
            {
                human.push(Item::new(
                    "wsl_memory_low",
                    format!("{} MiB total", status.memory_mib.unwrap_or(0)),
                ));
            }
        }
        Some(WslVersion::V2) | None => {}
    }
    (faults, human)
}

impl PlatformReport {
    pub(crate) fn ok(&self) -> bool {
        self.faults.is_empty()
    }

    /// The canary's one warning (for example that the CPU share is not
    /// limited), when the run worked with a caveat.
    pub(crate) fn cgroup_warning(&self) -> Option<&str> {
        self.canary.cgroup_warning
    }

    pub(crate) fn json_fields_for<'a>(
        &self,
        next: &'a str,
        context: &wefton_feature_ports::commands::GlobalContext,
        vendor_for: impl Fn(&str) -> Option<(&'a str, &'a str)>,
    ) -> Vec<(&'static str, Value)> {
        let mut fields = self.json_fields();
        for (key, value) in &mut fields {
            if *key == "human_steps"
                && let Some(rows) = value.as_array_mut()
            {
                for (item, row) in self.human_steps.iter().zip(rows) {
                    if matches!(item.code, "vendor_sign_in" | "runtime_binary_unavailable") {
                        if super::paid_models::untypeable(&context.data_dir) {
                            use super::paid_models::{RENAME_DATA_DIR, RENAME_DATA_DIR_ZH};
                            row["next"] = RENAME_DATA_DIR.into();
                            row["detail"] =
                                wefton_cli::ui_text::pick(RENAME_DATA_DIR, RENAME_DATA_DIR_ZH)
                                    .into();
                            row["fix"] = json!({"en":RENAME_DATA_DIR, "zh-TW":RENAME_DATA_DIR_ZH});
                            continue;
                        }
                        let download;
                        let (state, next) = match item.runtime.as_deref() {
                            Some(id) if item.code == "runtime_binary_unavailable" => {
                                download = super::readiness::decide(
                                    super::readiness::Need::Missing(id.into()),
                                    None,
                                )
                                .in_context(context);
                                ("not_installed", download.command.as_str())
                            }
                            id => id.and_then(&vendor_for).unwrap_or(("", next)),
                        };
                        row["next"] = next.into();
                        // A downloaded program must pass verification before sign-in.
                        // Preserve community instructions from the manifest.
                        if let Some(id) = item.runtime.as_deref()
                            && let Some(tool) = super::setup_flow::login_tool_name(id)
                        {
                            let (en, zh) = match (item.code, state) {
                                ("runtime_binary_unavailable", _) | (_, "not_installed") => (
                                    format!(
                                        "Run `{next}` for Wefton’s {tool} copy (about 60 to 565 MB per vendor). Your own programs are left alone."
                                    ),
                                    format!(
                                        "請執行 `{next}` 下載 Wefton 的 {tool} 副本（每家廠商約 60 至 565 MB），您原有的程式不會被更動。"
                                    ),
                                ),
                                (_, "refused" | "present_not_checked") => {
                                    row["code"] = "runtime_copy_unverified".into();
                                    (
                                        "Verify the program before signing in.".into(),
                                        "請先驗證程式再登入。".into(),
                                    )
                                }
                                _ => (
                                    "Sign in to finish setup.".into(),
                                    "請登入以完成設定。".into(),
                                ),
                            };
                            row["detail"] =
                                format!("{id}: {}", wefton_cli::ui_text::pick(&en, &zh)).into();
                            row["cause"] = json!({"en":en, "zh-TW":zh});
                        }
                        row["fix"] = json!({"en":format!("Run `{next}`."),"zh-TW":format!("請執行 `{next}`。")});
                    }
                }
            }
        }
        fields
    }

    /// Keys shared by the `setup` summary and the `doctor` output.
    pub(crate) fn json_fields(&self) -> Vec<(&'static str, Value)> {
        let items = |items: &[Item]| Value::Array(items.iter().map(Item::to_json).collect());
        let checks: Vec<Value> = self
            .canary
            .checks
            .iter()
            .map(|c| json!({"id": c.id, "ok": c.ok, "detail": c.detail}))
            .collect();
        let mut canary = json!({
            "ran": self.canary.ran,
            "skipped": self.canary.skipped,
            "elapsed_ms": self.canary.elapsed_ms,
            "checks": checks,
        });
        if !self.canary.skipped {
            canary["cgroup_warning"] = json!(self.canary.cgroup_warning);
        }
        let mut fields = vec![
            ("platform_faults", items(&self.faults)),
            ("human_steps", items(&self.human_steps)),
            ("canary", canary),
            ("wsl", self.wsl.json()),
        ];
        let advisories: Vec<Value> = [&self.namespace_advisory, &self.core_dump_advisory]
            .into_iter()
            .flatten()
            .map(Item::to_json)
            .collect();
        if !advisories.is_empty() {
            fields.push(("platform_advisories", Value::Array(advisories)));
        }
        if let Some(runtime_list) = &self.runtime_list {
            fields.push(("runtime_list", runtime_list.clone()));
        }
        fields
    }
}

/// Owner, mode and drive of a data directory. A directory setup
/// creates is 0700; an existing one is never chmod-ed behind the user's
/// back, only reported. A directory on a Windows drive is refused: its
/// SQLite files must stay on the Linux side. The drive spelling is
/// judged before the filesystem is touched, so a missing folder on a
/// drive still faults instead of passing silently.
pub(crate) fn data_dir_faults(dir: &Path, drives: &[std::path::PathBuf]) -> Vec<Item> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut faults = Vec::new();
    if wefton_isolation_backends::wsl::path_targets_windows_drive(dir, drives) {
        faults.push(Item::new(
            "data_dir_windows_drive",
            format!("{} is on a Windows drive", dir.display()),
        ));
    }
    let Ok(meta) = std::fs::metadata(dir) else {
        return faults;
    };
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        faults.push(Item::new(
            "data_dir_mode",
            format!("{} has mode {mode:03o}, expected 700", dir.display()),
        ));
    }
    let euid = rustix::process::geteuid().as_raw();
    if meta.uid() != euid {
        faults.push(Item::new(
            "data_dir_owner",
            format!(
                "{} is owned by uid {}, you are uid {euid}",
                dir.display(),
                meta.uid()
            ),
        ));
    }
    faults
}

/// Runtime ids that are retired: never probed for sign-in steps, even when
/// explicitly selected (the route table already refuses them; this keeps the
/// report consistent with it).
const RETIRED_RUNTIME_IDS: &[&str] = &["cursor.cursor"];

pub(crate) fn push_selected_id(selected: &mut Vec<String>, id: &str) {
    let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(id);
    if id.is_empty() || selected.iter().any(|seen| seen == &id) {
        return;
    }
    selected.push(id);
}

fn push_answers_doc(selected: &mut Vec<String>, doc: &Value) {
    if let Some(id) = doc.get("runtime").and_then(Value::as_str) {
        push_selected_id(selected, id);
    }
    if let Some(items) = doc.get("loginRuntimes").and_then(Value::as_array) {
        for item in items {
            if let Some(id) = item.as_str() {
                push_selected_id(selected, id);
            }
        }
    }
}

fn answers_file_arg(args: &[String]) -> Option<&str> {
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        if arg == "--answers-file" {
            return items.next().map(String::as_str);
        }
        if let Some(path) = arg.strip_prefix("--answers-file=") {
            return Some(path);
        }
    }
    None
}

/// Every runtime chosen NOW, in first-seen order: CLI `--runtime`,
/// then the answers file's `runtime`/`loginRuntimes`. Unknown ids are
/// kept (probing skips what the catalog does not know); retired ids
/// are kept here too and skipped while probing, so "selected but
/// retired" still counts as a selection. Empty means nothing chose a
/// runtime. `setup` decides from this only: a previous setup's
/// committed answers never choose for the current one.
pub(crate) fn selected_runtime_ids_now(args: &[String]) -> Vec<String> {
    let mut selected = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--runtime" {
            if let Some(id) = rest.next() {
                push_selected_id(&mut selected, id);
            }
        } else if let Some(id) = arg.strip_prefix("--runtime=") {
            push_selected_id(&mut selected, id);
        }
    }
    if let Some(path) = answers_file_arg(args)
        && let Ok(path) = crate::context_defaults::translate_cli_path(path)
        && let Some(bytes) = super::n01_setup::read_answers_file(Path::new(&path))
        && let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
    {
        push_answers_doc(&mut selected, &doc);
    }
    selected
}

/// Every runtime the user selected, in first-seen order: the ones
/// chosen now, then the committed `context.json` answers. `doctor`
/// reads this: it takes no runtime flags, so the committed answers
/// are what it can know.
pub(crate) fn selected_runtime_ids(data_dir: &Path, args: &[String]) -> Vec<String> {
    let mut selected = selected_runtime_ids_now(args);
    if let Ok(bytes) = std::fs::read(data_dir.join("context.json"))
        && let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
        && let Some(answers) = doc.get("answers")
    {
        push_answers_doc(&mut selected, answers);
    }
    selected
}

fn has_content(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// The sign-in files setup probes for `runtime`: wefton's own sign-in
/// files under `<data_dir>/logins/<runtime>/`. Never touches `$HOME`.
pub(crate) fn runtime_login_files_in(runtime: &str, data_dir: &Path) -> Vec<PathBuf> {
    if !runtime_login_checkable(runtime) || runtime == "pi.pi" {
        return Vec::new();
    }
    wefton_execution_ports::person_login::wefton_login_files(runtime, data_dir)
}

/// Whether a missing sign-in of this runtime can be told from the files on this host.
pub(crate) fn runtime_login_checkable(runtime: &str) -> bool {
    matches!(
        runtime,
        "openai.codex"
            | "github.copilot"
            | "xai.grok"
            | "meta.muse"
            | "pi.pi"
            | "cursor.cursor"
            | "google.agy"
    )
}

/// Whether any runtime the sign-in check covers is signed in. A muse-only
/// user fails setup the same way a codex user does.
fn any_runtime_signed_in(signed_in: &dyn Fn(&str) -> bool) -> bool {
    [
        "openai.codex",
        "github.copilot",
        "xai.grok",
        "meta.muse",
        "pi.pi",
        "cursor.cursor",
    ]
    .iter()
    .any(|runtime| signed_in(runtime))
}

/// Latest `settled_at` timestamp of a non-early settled turn for any agent
/// using `runtime` in this data folder. Read-only, bounded, never creates
/// files or directories.
pub(crate) fn last_good_turn_time(data_dir: &Path, runtime: &str) -> Option<String> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{Bounded, StorePort};
    if !data_dir.is_dir() {
        return None;
    }
    let plain = |id: &str| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let root = crate::app_entry::n01_status::open_store(data_dir, data_dir.to_path_buf()).ok()?;
    let Bounded::Complete(projects) = root
        .list_bounded("projects", &|row| plain(&row.id), 50, 200)
        .ok()?
    else {
        return None;
    };
    let mut latest: Option<String> = None;
    for project in projects {
        let Ok(store) = crate::app_entry::n01_status::open_store(
            data_dir,
            data_dir.join("projects").join(&project.id),
        ) else {
            continue;
        };
        let Ok(Bounded::Complete(agents)) = store.list_bounded(
            "agents",
            &|row| {
                matches!(row.fields.get("runtimePluginId"), Some(JsonValue::String(id)) if id == runtime)
            },
            200,
            1000,
        ) else {
            continue;
        };
        if agents.is_empty() {
            continue;
        }
        let ids: std::collections::BTreeSet<String> = agents.into_iter().map(|a| a.id).collect();
        let Ok(Bounded::Complete(replies)) = store.list_bounded(
            "settled-replies",
            &|row| {
                row.fields.get("early") != Some(&JsonValue::Bool(true))
                    && matches!(row.fields.get("agent_id"), Some(JsonValue::String(id)) if ids.contains(id))
            },
            512,
            2000,
        ) else {
            continue;
        };
        for reply in replies {
            if let Some(JsonValue::String(at)) = reply.fields.get("settled_at")
                && !at.is_empty()
                && latest.as_ref().is_none_or(|cur| at > cur)
            {
                latest = Some(at.clone());
            }
        }
    }
    latest
}

/// Whether a non-empty sign-in file with valid `0700`/`0600` rights exists
/// in wefton's own `<data_dir>/logins/<runtime>/`. Never opens or stats the
/// person's `$HOME` sign-in files.
pub(crate) fn runtime_login_present(data_dir: &Path, runtime: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        matches!(
            wefton_isolation_backends::login_holder::check_rights(data_dir, runtime),
            Ok(true)
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        runtime_login_files_in(runtime, data_dir)
            .iter()
            .any(|file| has_content(file))
    }
}

pub(crate) fn registered_executable_present(data_dir: &Path, runtime: &str) -> bool {
    super::n01_setup::registered_program(data_dir, runtime).is_some()
}

fn runtime_human_steps(
    selected: &[String],
    args: &[String],
    is_registered: impl Fn(&str) -> bool,
    signed_in: impl Fn(&str) -> bool,
) -> Vec<Item> {
    let catalog: Value = serde_json::from_str(include_str!(
        "../../../../assets/runtimes/runtime_records.json"
    ))
    .expect("shipped runtime catalog is valid JSON");
    let profiles = catalog["profiles"].as_array().expect("runtime profiles");
    let binary_given = args
        .iter()
        .any(|arg| arg == "--runtime-binary" || arg.starts_with("--runtime-binary="));
    profiles
        .iter()
        .filter(|p| {
            p["runtime_id"]
                .as_str()
                .is_some_and(|id| !RETIRED_RUNTIME_IDS.contains(&id))
        })
        .filter(|p| {
            p["runtime_id"]
                    .as_str()
                    .is_some_and(|id| selected.iter().any(|seen| seen == id))
        })
        .filter_map(|profile| {
            let id = profile["runtime_id"].as_str()?;
            profile["executable_template"].as_str()?.strip_prefix("install:")?;
            if !binary_given && !is_registered(id) {
                let fetch = super::readiness::decide(super::readiness::Need::Missing(id.into()),None).command;
                return Some(Item {
                    code: "runtime_binary_unavailable",
                    detail: format!(
                        "{id}: Run `{fetch}` to download Wefton’s copy (about 60 to 565 MB per vendor). Your own programs are left alone. / 執行 `{fetch}` 下載 Wefton 的副本（每家廠商約 60 至 565 MB），您原有的程式不會被更動。"
                    ),
                    runtime: Some(id.to_owned()),
                });
            }
            if id != "google.agy" && !signed_in(id)
                && let Some(hint) = profile["login_hint"].as_str()
            {
                return Some(Item::sign_in(id, hint));
            }
            None
        })
        .collect()
}

/// Maps failed setup steps to faults; steps that never ran are not faults.
fn flow_items(flow: &FlowReport, signed_in: bool) -> (Vec<Item>, Vec<Item>) {
    let mut faults = Vec::new();
    let mut human = Vec::new();
    for (step, state) in &flow.steps {
        let StepState::Failed(fault, detail) = state else {
            continue;
        };
        match (*step, fault) {
            ("data_dir", _) => faults.push(Item::new("data_dir_unusable", detail.clone())),
            ("sandbox", SetupFault::BwrapMissing) => {
                faults.push(Item::new("bwrap_missing", detail.clone()))
            }
            ("sandbox", _) => faults.push(Item::new("sandbox_config_failed", detail.clone())),
            // A missing --defaults names its rerun first: when that
            // is the only thing missing, nothing about sign-in is told.
            // The signed list is fine, so the verification fault would
            // blame the wrong cause.
            ("signin", SetupFault::UseDefaults { rerun }) => {
                faults.push(Item::new("setup_use_defaults_missing", rerun.clone()))
            }
            ("signin", fault) if fault.needs_input() || !signed_in => {
                human.push(Item::new("vendor_sign_in", detail.clone()))
            }
            ("signin", _) => faults.push(Item::new("runtime_copy_unverified", detail.clone())),
            ("models", _) => faults.push(Item::new("model_sync_failed", detail.clone())),
            _ => {}
        }
    }
    (faults, human)
}

fn assemble(
    data_dir: &Path,
    flow: Option<&FlowReport>,
    red: &dyn RedList,
    config: Option<&CanaryConfig>,
    signed_in: bool,
    wsl: WslStatus,
) -> PlatformReport {
    let drives = wefton_isolation_backends::wsl::host_windows_drives();
    let mut faults = data_dir_faults(data_dir, &drives);
    let mut human_steps = Vec::new();
    // WSL faults join here; WSL steps join in the `_on` entries after
    // any selected-runtime overwrite, like the drive step below.
    let (wsl_faults, _) = wsl_items(&wsl);
    faults.extend(wsl_faults);
    if let Some(flow) = flow {
        let (flow_faults, flow_human) = flow_items(flow, signed_in);
        faults.extend(flow_faults);
        human_steps.extend(flow_human);
    } else if !signed_in {
        human_steps.push(Item::new("vendor_sign_in", "no runtime login found"));
    }
    let canary = match config {
        Some(config) => canary::run(data_dir, red, config),
        None => canary::CanaryResult::skipped(),
    };
    faults.extend(canary.faults.iter().cloned());
    PlatformReport {
        faults,
        human_steps,
        namespace_advisory: None,
        core_dump_advisory: None,
        canary,
        runtime_list: None,
        wsl,
    }
}

/// Ubuntu 24.04+ AppArmor userns restriction and whether the per-program
/// `/etc/apparmor.d/bwrap` profile is already in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppArmorStatus {
    pub(crate) restrict_userns: bool,
    pub(crate) bwrap_profile_present: bool,
    pub(crate) bwrap_path: Option<std::path::PathBuf>,
}

impl AppArmorStatus {
    pub(crate) fn live(path_var: Option<&std::ffi::OsStr>) -> Self {
        let restrict_userns = wefton_foundation::fs_probe::read_regular_file_bounded(
            Path::new("/proc/sys/kernel/apparmor_restrict_unprivileged_userns"),
            64,
        )
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|text| text.trim() == "1");
        let bwrap_profile_present = restrict_userns
            && wefton_foundation::fs_probe::read_regular_file_bounded(
                Path::new("/etc/apparmor.d/bwrap"),
                16 * 1024,
            )
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|text| text.contains("userns"));
        let bwrap_path = wefton_isolation_backends::sandbox_canary::find_bwrap(
            path_var.map(std::ffi::OsString::from),
        );
        Self {
            restrict_userns,
            bwrap_profile_present,
            bwrap_path,
        }
    }

    pub(crate) fn unrestricted() -> Self {
        Self {
            restrict_userns: false,
            bwrap_profile_present: false,
            bwrap_path: None,
        }
    }
}

/// The host facts a platform report reads, as seams: the real entries pass the
/// live ones, the acceptance tests pass a healthy fake host so the whole
/// report is exercised on every machine.
pub(crate) struct Host<'a> {
    pub(crate) red: &'a dyn RedList,
    pub(crate) canary: Option<&'a CanaryConfig>,
    pub(crate) signed_in: &'a dyn Fn(&str) -> bool,
    pub(crate) wsl: WslStatus,
    pub(crate) apparmor: AppArmorStatus,
}

/// Human steps of the selected runtimes only; `None` when nothing selected a
/// runtime (the report keeps its generic no-login step then). `setup`
/// passes `now_only`: only the runtimes chosen now decide, never a
/// previous setup's committed answers.
fn selected_human_steps(
    data_dir: &Path,
    args: &[String],
    host: &Host<'_>,
    selected: &[String],
) -> Option<Vec<Item>> {
    (!selected.is_empty()).then(|| {
        use wefton_sign_in::login_health::ProbeOutcome;
        let mut steps = runtime_human_steps(
            selected,
            args,
            |id| {
                registered_executable_present(data_dir, id)
                    || super::n01_setup::newest_present_fetched(data_dir, id).is_some()
            },
            |id| {
                let pi_route = {
                    #[cfg(target_os = "linux")]
                    {
                        id == "pi.pi"
                            && !crate::api_route_command::pi_route_rows(data_dir).is_empty()
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = (id, data_dir);
                        false
                    }
                };
                super::runtime_reporting::health(data_dir, id).is_some()
                    || (host.signed_in)(id)
                    || pi_route
            },
        );
        for id in selected {
            if steps.iter().any(|step| {
                step.code == "runtime_binary_unavailable" && step.runtime.as_ref() == Some(id)
            }) {
                continue;
            }
            if let Some((outcome, hint)) = super::runtime_reporting::health(data_dir, id) {
                let detail = match outcome {
                    ProbeOutcome::Ok => continue,
                    // Before the first ACP open the session is unproven.
                    // A checked install with a sign-in already on disk
                    // has no second sign-in step to perform.
                    ProbeOutcome::Unknown(_)
                        if matches!(id.as_str(), "google.agy" | "github.copilot")
                            && registered_executable_present(data_dir, id)
                            && (host.signed_in)(id) =>
                    {
                        continue;
                    }
                    ProbeOutcome::Unknown(info) => info,
                    _ => hint,
                };
                steps.push(Item::sign_in(id, &detail));
            }
        }
        steps
    })
}

/// WSL environment steps (systemd off, low memory) re-applied after any
/// selected-runtime overwrite, so setup with `--runtime` still says what
/// is missing.
fn push_wsl_steps(report: &mut PlatformReport, wsl: &WslStatus) {
    let (_, steps) = wsl_items(wsl);
    report.human_steps.extend(steps);
}

/// A hint when the current directory is on a Windows drive: projects
/// there work but run slower than on the Linux side. Applied after any
/// selected-runtime steps so it is never overwritten by them.
fn push_drive_step(report: &mut PlatformReport) {
    if let Ok(cwd) = std::env::current_dir()
        && wefton_isolation_backends::wsl::path_targets_windows_drive(
            &cwd,
            &wefton_isolation_backends::wsl::host_windows_drives(),
        )
    {
        report.human_steps.push(Item::new(
            "project_on_windows_drive",
            cwd.display().to_string(),
        ));
    }
}

/// Whether the runtimes being set up are signed in: only the
/// runtimes chosen now decide, never a previous setup's committed
/// answers, and every chosen runtime must be signed in — one signed
/// runtime never vouches for another. Without a chosen runtime the
/// generic sign-in check stays.
fn setup_signed_in(data_dir: &Path, selected: &[String], host: &Host<'_>) -> bool {
    use wefton_sign_in::login_health::ProbeOutcome;
    if selected.is_empty() {
        return any_runtime_signed_in(host.signed_in);
    }
    selected.iter().all(|id| {
        matches!(
            super::runtime_reporting::health(data_dir, id),
            Some((ProbeOutcome::Ok, _))
        ) || (host.signed_in)(id)
    })
}

#[cfg(test)]
pub(crate) fn for_setup_on(
    data_dir: &Path,
    flow: &FlowReport,
    args: &[String],
    host: &Host<'_>,
) -> PlatformReport {
    for_host_on(
        data_dir,
        Some(flow),
        args,
        host,
        &selected_runtime_ids_now(args),
    )
}

pub(crate) fn for_doctor_on(data_dir: &Path, host: &Host<'_>) -> PlatformReport {
    for_host_on(
        data_dir,
        None,
        &[],
        host,
        &selected_runtime_ids(data_dir, &[]),
    )
}

fn for_host_on(
    data_dir: &Path,
    flow: Option<&FlowReport>,
    args: &[String],
    host: &Host<'_>,
    selected: &[String],
) -> PlatformReport {
    let agy_registered = registered_executable_present(data_dir, "google.agy");
    let agy_last_good = agy_registered
        .then(|| last_good_turn_time(data_dir, "google.agy"))
        .flatten();
    let signed_in = if flow.is_some() {
        setup_signed_in(data_dir, selected, host)
    } else {
        any_runtime_signed_in(host.signed_in) || agy_last_good.is_some()
    };
    let mut report = assemble(data_dir, flow, host.red, host.canary, signed_in, host.wsl);
    if !signed_in && agy_registered {
        for step in &mut report.human_steps {
            if step.code == "vendor_sign_in" && step.runtime.is_none() {
                step.runtime = Some("google.agy".into());
                step.detail = "google.agy: not proven yet / 尚未驗證可用".into();
            }
        }
    }
    if let Some(steps) = selected_human_steps(data_dir, args, host, selected) {
        report.human_steps = steps;
    }
    // Antigravity's login check during admission can stop before
    // registration. The file has already been checked in this case.
    if let Some(flow) = flow {
        for (_, step) in &flow.steps {
            if let StepState::Failed(SetupFault::SignIn { runtime }, _) = step {
                report.human_steps.retain(|item| {
                    !(matches!(item.code, "runtime_binary_unavailable" | "vendor_sign_in")
                        && item.runtime.as_ref().is_none_or(|id| id == runtime))
                });
                report.human_steps.push(Item::sign_in(
                    runtime,
                    wefton_cli::ui_text::pick("Sign in to finish setup.", "請登入以完成設定。"),
                ));
            }
        }
    }
    report_namespace_finding(&mut report, data_dir, &host.apparmor);
    report_core_dump_advisory(&mut report, wefton_process::core_limit::host_hard_limit());
    push_wsl_steps(&mut report, &host.wsl);
    push_drive_step(&mut report);
    report
}

/// A host hard core limit of 0 forbids every dump, so the sandbox
/// launch keeps 0/0 and cannot arm its 1-byte no-dump guard: doctor
/// says what that means. Any other limit (or an unreadable one) leaves
/// the report alone.
fn report_core_dump_advisory(report: &mut PlatformReport, host_hard: Option<u64>) {
    if host_hard == Some(0) {
        report.core_dump_advisory = Some(Item::new(
            "sandbox_core_dump_guard_off",
            "host hard core limit is 0",
        ));
    }
}

fn report_namespace_finding(
    report: &mut PlatformReport,
    data_dir: &Path,
    apparmor: &AppArmorStatus,
) {
    // A live denial is already a fault with its own repair; it is
    // never copied to the human steps (one row for each cause). Only
    // when the canary never ran do host settings suggest the advisory
    // repair.
    let denied = report
        .canary
        .faults
        .iter()
        .any(|item| item.code == "sandbox_namespace_denied");
    if !denied
        && !report.canary.ran
        && apparmor.restrict_userns
        && !apparmor.bwrap_profile_present
        && data_dir.is_dir()
    {
        // Host settings suggest a repair. Only a live denial makes it required.
        let bwrap = apparmor
            .bwrap_path
            .as_deref()
            .unwrap_or(Path::new("/usr/bin/bwrap"));
        report.namespace_advisory = Some(Item::new(
            "sandbox_apparmor_profile_missing",
            format!(
                "bwrap={}; kernel.apparmor_restrict_unprivileged_userns=1 without /etc/apparmor.d/bwrap",
                bwrap.display()
            ),
        ));
    }
}

/// The report of `setup` and `doctor` for a data folder that is refused: what the host
/// shows without reading anything in the folder, and nothing changed. The sandbox is tried
/// with an empty private folder of this run; the refused one is only looked at from outside.
/// 被拒絕的資料目錄的檢查報告：不讀取其中任何內容、不做任何變更；沙盒以本次執行的空白私人
/// 目錄測試。
/// Take away the `wefton-check-<pid>` folders of dead makers: the probe
/// removes its own folder after itself, but a kill leaves it. Only an
/// empty folder of exactly that name, 0700, owned by this user, whose
/// maker is dead. Bounded: at most 256 entries looked at.
#[cfg(target_os = "linux")]
fn sweep_stale_check_dirs_in(temp: &Path, is_alive: &dyn Fn(u32) -> bool) {
    use std::os::unix::fs::MetadataExt;
    let own = rustix::process::geteuid().as_raw();
    let Ok(rows) = std::fs::read_dir(temp) else {
        return;
    };
    for row in rows.flatten().take(256) {
        let name = row.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix("wefton-check-"))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid <= 1 || is_alive(pid) {
            continue;
        }
        let dir = row.path();
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || meta.uid() != own
            || meta.mode() & 0o777 != 0o700
        {
            continue;
        }
        // Only an empty folder goes: a reused pid's live probe may hold
        // files, and those keep it.
        let _ = std::fs::remove_dir(&dir);
    }
}

/// Whether a maker still runs: its folder in `/proc` answers. No signal
/// is ever sent.
#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    std::fs::metadata(format!("/proc/{pid}")).is_ok()
}

pub(crate) fn refused_folder(data_dir: &Path, fault: &str, why: &str) -> Value {
    use std::os::unix::fs::DirBuilderExt;
    #[cfg(target_os = "linux")]
    sweep_stale_check_dirs_in(&std::env::temp_dir(), &pid_alive);
    let empty = std::env::temp_dir().join(format!("wefton-check-{}", std::process::id()));
    let made = std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&empty)
        .is_ok();
    let canary = CanaryConfig::from_env();
    let wsl = WslStatus::live();
    let present = |rt: &str| runtime_login_present(data_dir, rt);
    let mut report = assemble(
        &empty,
        None,
        &canary::TodayRedList,
        made.then_some(&canary),
        any_runtime_signed_in(&present),
        wsl,
    );
    report_namespace_finding(&mut report, &empty, &AppArmorStatus::unrestricted());
    if made {
        let _ = std::fs::remove_dir_all(&empty);
    }
    push_wsl_steps(&mut report, &wsl);
    let drives = wefton_isolation_backends::wsl::host_windows_drives();
    let mut faults = data_dir_faults(data_dir, &drives);
    if fault == "data_dir_parent" {
        faults.push(Item::new("data_dir_parent", why));
    }
    faults.append(&mut report.faults);
    report.faults = faults;
    let mut summary = serde_json::json!({"ok": false, "ready": false});
    if let Some(object) = summary.as_object_mut() {
        object.extend(
            report
                .json_fields()
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        );
    }
    summary
}

pub(crate) fn for_setup(
    data_dir: &Path,
    flow: &FlowReport,
    args: &[String],
    selected: &[String],
) -> PlatformReport {
    let canary = CanaryConfig::from_env();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let present = |rt: &str| runtime_login_present(data_dir, rt);
    for_host_on(
        data_dir,
        Some(flow),
        args,
        &Host {
            red: &canary::TodayRedList,
            canary: Some(&canary),
            signed_in: &present,
            wsl: WslStatus::live(),
            apparmor: AppArmorStatus::live(Some(&path)),
        },
        selected,
    )
}

/// Whether this host refuses the sandbox canary outright (WSL1): nothing there
/// can run anyway, so callers skip both the canary and its progress line.
pub(crate) fn canary_refused() -> bool {
    WslStatus::live().version == Some(wefton_isolation_backends::wsl::WslVersion::V1)
}

pub(crate) fn for_doctor(data_dir: &Path, run_canary: bool) -> PlatformReport {
    // A refused platform skips the canary: nothing there can run anyway.
    let canary = (run_canary && !canary_refused()).then(CanaryConfig::from_env);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let present = |rt: &str| runtime_login_present(data_dir, rt);
    let mut report = for_doctor_on(
        data_dir,
        &Host {
            red: &canary::TodayRedList,
            canary: canary.as_ref(),
            signed_in: &present,
            wsl: WslStatus::live(),
            apparmor: AppArmorStatus::live(Some(&path)),
        },
    );
    report.runtime_list = Some(super::runtime_fetch::list_status_for(data_dir, true));
    report
}

#[cfg(test)]
#[path = "platform_check_tests.rs"]
mod tests;
