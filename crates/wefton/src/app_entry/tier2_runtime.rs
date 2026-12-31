use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
#[cfg(target_os = "linux")]
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::child_env::ChildEnvironment;
#[cfg(target_os = "linux")]
use wefton_contracts::platform_records::PlatformDeadline;
#[cfg(target_os = "linux")]
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::proto_vocab::{ContextPolicy, PluginState};
use wefton_contracts::turn_contract::{
    TurnDeadline, TurnRequest, TurnResult, TurnStatus, TurnTimeouts,
};
use wefton_contracts::usage_records::{ReadingCompleteness, ReadingValidity, UsageBinding};
use wefton_execution_ports::process::ProcessPort;
#[cfg(target_os = "linux")]
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest, SpawnOutcome};
use wefton_execution_ports::transport::TransportPort;
use wefton_feature_ports::usage_reading::UsageRead;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_library::ingest::pdf_detect::{PageRenderer, PdfiumPageRenderer};
use wefton_library::keyword::Fts5Backend;
use wefton_library::tier2::{
    QuotaProbe, Tier2Config, Tier2PassSummary, Tier2Reply, Tier2Runtime, VENDOR_CODEX, VENDOR_MUSE,
    run_library_tier2_if_needed_with_sync,
};
use wefton_state_ports::store::{StatePorts, default_lock_options};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports};
use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};

const GUEST_WORK_DIR: &str = "/work";
const GUEST_IMAGE_PATH: &str = "/work/mosaic.png";
const GUEST_VENDOR_BIN: &str = "/opt/wefton/runtime/tier2-vendor";

#[cfg(target_os = "linux")]
const BWRAP_RO_BINDS: &[&str] = &[
    "/etc/ssl/certs",
    "/etc/ssl/cert.pem",
    "/etc/ssl/openssl.cnf",
    "/etc/ca-certificates",
    "/etc/resolv.conf",
];

fn tier2_error(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    }
}

fn io_err(reason: &str, en: &str, zh: &str) -> WeftonError {
    tier2_error(ErrorCode::IoError, reason, en, zh)
}

fn unadmitted(en: impl AsRef<str>, zh: impl AsRef<str>) -> WeftonError {
    tier2_error(
        ErrorCode::Forbidden,
        "tier2_runtime_unadmitted",
        en.as_ref(),
        zh.as_ref(),
    )
}

#[cfg(target_os = "linux")]
fn iso_unavail(en: &str, zh: &str) -> WeftonError {
    tier2_error(
        ErrorCode::Unsupported,
        "tier2_isolation_unavailable",
        en,
        zh,
    )
}

fn open_state_ports(data_dir: &Path) -> Result<Arc<dyn StatePorts>, WeftonError> {
    if !data_dir.is_dir() {
        return Err(tier2_error(
            ErrorCode::NotFound,
            "tier2_data_dir_missing",
            "data directory not found",
            "找不到資料目錄",
        ));
    }
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir)?;
    let credentials = wefton_host_state::signin_store::host_credential_store(data_dir, vec![])?;
    let timeout = default_lock_options().timeout;
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let store = open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: data_dir.to_path_buf(),
            lock_timeout: timeout,
            max_cache_bytes: 2 * 1024 * 1024,
        },
    );
    let audit = open_audit_log(AuditLogOptions {
        file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: timeout,
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    Ok(Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    )))
}

fn validate_vendor(vendor: &str) -> Result<(), WeftonError> {
    if matches!(vendor, VENDOR_CODEX | VENDOR_MUSE) {
        Ok(())
    } else {
        Err(tier2_error(
            ErrorCode::InvalidInput,
            "tier2_vendor_unsupported",
            &format!("unsupported tier2 vendor {vendor}"),
            &format!("不支援的 Tier-2 廠商 {vendor}"),
        ))
    }
}

/// Find the admitted vendor's program for a start: the returned path
/// reads only by borrow, and its guard (the install's shared lock, taken
/// here through the one door) must live until the started child has been
/// waited for. `retry` is the bare command the busy sentence names.
pub(crate) fn resolve_admitted_executable(
    data_dir: &Path,
    vendor: &str,
    retry: &str,
) -> Result<
    (
        wefton_isolation_backends::run_lease_sync::HeldProgram,
        super::host_pin::PinnedBinary,
    ),
    WeftonError,
> {
    let (resolved, pinned) = verified_admitted_pin(data_dir, vendor)?;
    // Without the lock nobody gets the path: the install's shared lock is
    // taken here, before the path leaves this function, and travels with
    // it as one held program. The pin-then-guard gap is closed by the
    // rehash below, under the guard: a swap between pin and take refuses.
    let install = wefton_host_state::run_locks::install_for_digest(&resolved.executable_sha256)
        .ok_or_else(|| {
            unadmitted(
                format!("tier2 runtime {vendor} binary digest is not usable"),
                format!("Tier-2 執行環境 {vendor} 執行檔雜湊無法使用"),
            )
        })?;
    let held = wefton_isolation_backends::run_lease_sync::HeldProgram::hold(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data_dir.to_path_buf(),
            runtime: vendor.to_owned(),
            install: install.clone(),
        },
        pinned.path().to_path_buf(),
    )
    .map_err(|error| match error {
        wefton_host_state::run_locks::TakeError::Busy => {
            wefton_host_state::run_locks::install_busy_sentence(
                vendor,
                &install,
                wefton_host_state::run_locks::BusySide::SharedTaker,
                retry,
            )
        }
        _ => unadmitted(
            format!("tier2 runtime {vendor} install lock is unavailable ({error})"),
            format!("Tier-2 執行環境 {vendor} 安裝鎖定無法使用（{error}）"),
        ),
    })?;
    if pinned.rehash_path().ok().as_deref() != Some(pinned.hash()) {
        return Err(unadmitted(
            format!("tier2 runtime {vendor} changed after pin"),
            format!("Tier-2 執行環境 {vendor} 執行檔於驗證後變更"),
        ));
    }
    Ok((held, pinned))
}

fn verified_admitted_pin(
    data_dir: &Path,
    vendor: &str,
) -> Result<
    (
        wefton_contracts::runtime_list::resolve::ResolvedIdentity,
        super::host_pin::PinnedBinary,
    ),
    WeftonError,
> {
    let state = open_state_ports(data_dir)?;
    let scope = wefton_host_state::platform_scope::platform_scope(data_dir)?;
    let inputs = super::runtime_fetch::RuntimeListInputs::production(Arc::new(
        super::runtime_fetch::NoFetch,
    ));
    let resolved = super::runtime_launch::resolve_admitted(
        state.as_ref(),
        &scope.data_dir_identity,
        &inputs,
        vendor,
        SystemTime::now(),
    )
    .map_err(|r| {
        unadmitted(
            format!("tier2 runtime {vendor} is not admitted ({})", r.reason),
            format!("Tier-2 執行環境 {vendor} 未獲核准（{}）", r.reason),
        )
    })?;
    // The Tier-2 helper shares the host network, so the one rule applies
    // here too: a locally verified record whose stored registry signature
    // does not verify against the pinned keys is never launched.
    if resolved.admission == wefton_contracts::runtime_list::resolve::AdmissionKind::LocalVerified
        && !resolved.evidence_verifiable
    {
        return Err(unadmitted(
            format!("tier2 runtime {vendor} vendor evidence is not verified"),
            format!("Tier-2 執行環境 {vendor} 供應商證據未經驗證"),
        ));
    }
    let inventory = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .map_err(|_| {
            unadmitted(
                format!("tier2 runtime {vendor} registry unavailable"),
                format!("無法讀取 Tier-2 執行環境 {vendor} 註冊表"),
            )
        })?;
    let raw_path = inventory
        .into_iter()
        .find(|e| e.id == vendor && e.state == PluginState::Ready)
        .and_then(|e| e.path)
        .ok_or_else(|| {
            unadmitted(
                format!("tier2 runtime {vendor} executable not ready"),
                format!("Tier-2 執行環境 {vendor} 執行檔尚未就緒"),
            )
        })?;
    let path = PathBuf::from(&raw_path);
    if !path.is_absolute() || super::host_pin::path_has_reparse(&path) {
        return Err(unadmitted(
            format!(
                "tier2 runtime {vendor} path is not canonical: {}",
                path.display()
            ),
            format!(
                "Tier-2 執行環境 {vendor} 路徑不是規範路徑：{}",
                path.display()
            ),
        ));
    }
    let pinned = super::host_pin::pin(&path).map_err(|r| {
        unadmitted(
            format!(
                "tier2 runtime {vendor} pin failed ({r}): {}",
                path.display()
            ),
            format!(
                "Tier-2 執行環境 {vendor} 固定驗證失敗（{r}）：{}",
                path.display()
            ),
        )
    })?;
    if pinned.hash() != resolved.executable_sha256 {
        return Err(unadmitted(
            format!(
                "tier2 runtime {vendor} binary digest mismatch: {}",
                pinned.path().display()
            ),
            format!(
                "Tier-2 執行環境 {vendor} 執行檔雜湊不符：{}",
                pinned.path().display()
            ),
        ));
    }
    Ok((resolved, pinned))
}

#[cfg(target_os = "linux")]
fn verified_bubblewrap(data_dir: &Path) -> Result<PathBuf, WeftonError> {
    let raw = super::n01_process::recorded_bubblewrap(data_dir).map_err(|_| {
        iso_unavail(
            "tier2 bubblewrap sandbox is not configured",
            "未設定 Tier-2 Bubblewrap 沙盒",
        )
    })?;
    if !raw.is_absolute() {
        return Err(iso_unavail(
            "tier2 bubblewrap path must be absolute",
            "Tier-2 Bubblewrap 路徑必須是絕對路徑",
        ));
    }
    let canonical = raw.canonicalize().map_err(|_| {
        iso_unavail(
            "tier2 bubblewrap executable not found",
            "找不到 Tier-2 Bubblewrap 執行檔",
        )
    })?;
    if canonical != raw || !canonical.is_file() {
        return Err(iso_unavail(
            "tier2 bubblewrap executable is invalid",
            "Tier-2 Bubblewrap 執行檔無效",
        ));
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
#[path = "tier2_binding.rs"]
mod binding;

#[cfg(target_os = "linux")]
struct BwrapProcessPort {
    table: wefton_isolation_backends::launch_table::Launch,
    account: Option<binding::Account>,
    inner: wefton_process::tree_supervision::NativeTreeSupervisor,
    bwrap: PathBuf,
    host_exe: PathBuf,
    guest_exe: String,
    mosaic_dir: PathBuf,
    data_dir: PathBuf,
}

/// The tier-2 sandbox words for the `sandbox_mark_on_every_builder`
/// test: the mark words do not depend on the account or the
/// supervisor, so a bare port wraps an empty request.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn wrap_request_for_mark_test(
    host_exe: PathBuf,
    guest_exe: String,
    mosaic_dir: PathBuf,
    data_dir: PathBuf,
) -> Vec<String> {
    wrap_probe_request(host_exe, guest_exe, mosaic_dir, Vec::new(), data_dir).argv
}

/// The tier-2 sandbox words for the border test: the product's own
/// admitted words (scoping included), but the guest runs `guest_argv`
/// after the vendor executable. Public so the border test runs its
/// hostile probe through the product's own words. The data folder is
/// the install's: the words do not read it, but the port carries it
/// like every production port, so the probe words come from a whole one.
#[cfg(target_os = "linux")]
pub fn wrap_probe_request(
    host_exe: PathBuf,
    guest_exe: String,
    mosaic_dir: PathBuf,
    guest_argv: Vec<String>,
    data_dir: PathBuf,
) -> wefton_execution_ports::process::ProcessSpawnRequest {
    let port = BwrapProcessPort {
        table: wefton_isolation_backends::launch_table::Launch::tier2_process(),
        account: None,
        inner: wefton_process::tree_supervision::native_tree_supervisor(false),
        bwrap: PathBuf::from("/usr/bin/bwrap"),
        host_exe,
        guest_exe,
        mosaic_dir: mosaic_dir.clone(),
        data_dir,
    };
    let request = ProcessSpawnRequest {
        command: String::new(),
        argv: guest_argv,
        cwd: mosaic_dir,
        environment: ChildEnvironment::new(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "border-test".into(),
            phase: "probe".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    port.admitted(&request)
        .expect("the probe words pass the launch")
}

/// A tier-2 launch with both seals held: the base seal (the product
/// filter plus the base of every sandbox) and the scope seal (the turn
/// limits). Both must stay alive until the spawn finished: the scope
/// seal reuses the base seal's lent filter instead of lending its own.
#[cfg(target_os = "linux")]
struct PreparedTier2 {
    _based: wefton_isolation_backends::sealed_command::SealedRequest,
    sealed: wefton_isolation_backends::bwrap_launch::PreparedBwrap,
}

#[cfg(target_os = "linux")]
impl PreparedTier2 {
    fn request(&self) -> &ProcessSpawnRequest {
        self.sealed.request()
    }
}

#[cfg(target_os = "linux")]
impl BwrapProcessPort {
    /// Tier-2 turns run vendor runtimes like worker turns, so they carry
    /// the worker role defaults Project-stored overrides are
    /// not plumbed into this port; the defaults bound every turn. The turn
    /// joins the run slice under the resolved pool without authority, so
    /// a person's pool stays as it is; with no person-set value the scope
    /// carries weight only.
    fn turn_limits(
        &self,
    ) -> Result<wefton_isolation_backends::bwrap_launch::ScopeLimits, WeftonError> {
        let budget = wefton_isolation_rules::space_budget::resolve(
            &JsonValue::Null,
            None,
            "worker",
            &wefton_isolation_rules::space_budget::HostCaps::linux(),
        )
        .map_err(|_| {
            tier2_error(
                ErrorCode::Unsupported,
                "tier2_limits_unavailable",
                "tier2 sandbox limits are unavailable",
                "Tier-2 沙盒限額無法使用",
            )
        })?;
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy(
            &budget.memory.value,
            budget.processes.amount,
            budget.cpu_cores,
        )
        .map(|limits| {
            limits
                .with_resolved_cpu(
                    budget.cpu_scope_cap_bp,
                    budget.cpu_shared.then_some(budget.cpu_weight),
                )
                .with_run_slice(
                    self.data_dir.clone(),
                    budget.cpu_quota_bp,
                    budget.cpu_pool_required,
                )
                .require_pool_quota(budget.cpu_pool_required)
                .with_detect_budget_ms(budget.launch_timeout_ms)
        })
        .map_err(|_| {
            tier2_error(
                ErrorCode::Unsupported,
                "tier2_limits_unavailable",
                "tier2 sandbox limits are unavailable",
                "Tier-2 沙盒限額無法使用",
            )
        })
    }

    fn admitted(&self, request: &ProcessSpawnRequest) -> Result<ProcessSpawnRequest, WeftonError> {
        let mut wrapped = self.wrap_request(request);
        // Tier-2 shares the host network (it phones its vendor): on
        // a scoping kernel it runs behind the Landlock helper like a
        // shared-network turn, or the launch is refused.
        wefton_isolation_backends::desktop_launch::scope_shared_network_argv(&mut wrapped.argv)
            .map_err(|_| {
                tier2_error(
                    ErrorCode::Unsupported,
                    "sandbox_landlock_helper_unavailable",
                    "tier2 sandbox scoping helper is unavailable",
                    "Tier-2 沙盒隔離輔助程式無法使用",
                )
            })?;
        self.table.admit(&wrapped.argv).map_err(|_| {
            tier2_error(
                ErrorCode::Forbidden,
                "launch_table_endpoint_refused",
                "tier2 sandbox mounts were refused",
                "Tier-2 沙箱掛載遭拒",
            )
        })?;
        Ok(wrapped)
    }

    /// Admit, seal, and hold a turn's sandbox launch: the request stands
    /// on the base of every sandbox, runs in a scope with the turn
    /// limits, and carries the product syscall filter. The prepared
    /// launch must stay alive until the spawn finished.
    fn prepared(&self, request: &ProcessSpawnRequest) -> Result<PreparedTier2, WeftonError> {
        use wefton_isolation_backends::bwrap_launch::{PreparedBwrap, SealedFilter};
        use wefton_isolation_backends::sealed_command::SealedRequest;
        let based = SealedRequest::new(self.admitted(request)?, true).ok_or_else(|| {
            tier2_error(
                ErrorCode::Unsupported,
                "sandbox_seccomp_unavailable",
                "tier2 sandbox filter is unavailable",
                "Tier-2 沙盒過濾器無法使用",
            )
        })?;
        let filter = SealedFilter::create().map_err(|_| {
            tier2_error(
                ErrorCode::Unsupported,
                "sandbox_seccomp_unavailable",
                "tier2 sandbox filter is unavailable",
                "Tier-2 沙盒過濾器無法使用",
            )
        })?;
        let sealed = PreparedBwrap::seal(
            based.request().clone(),
            self.turn_limits()?,
            &filter,
            0,
            &[],
        )?;
        Ok(PreparedTier2 {
            _based: based,
            sealed,
        })
    }

    fn wrap_request(&self, request: &ProcessSpawnRequest) -> ProcessSpawnRequest {
        let mut argv = wefton_contracts::sandbox_role::sandbox_system();
        // Wefton's own mark, first: the wall believes only it.
        argv.splice(0..0, wefton_contracts::sandbox_role::sandbox_mark_argv());
        argv.extend(
            "--clearenv --setenv PATH /usr/bin:/bin --setenv HOME /tmp --setenv TMPDIR /tmp"
                .split_whitespace()
                .map(str::to_owned),
        );
        for p in BWRAP_RO_BINDS {
            argv.extend(["--ro-bind-try".into(), (*p).into(), (*p).into()]);
        }
        let mut controls = request.controls.clone();
        if let Some(account) = &self.account {
            account.append(&mut argv, &mut controls);
        } else {
            argv.extend([
                "--ro-bind".into(),
                self.host_exe.to_string_lossy().into_owned(),
                self.guest_exe.clone(),
            ]);
        }
        argv.extend([
            "--ro-bind".into(),
            self.mosaic_dir.to_string_lossy().into_owned(),
            GUEST_WORK_DIR.into(),
            "--chdir".into(),
            GUEST_WORK_DIR.into(),
            "--".into(),
            self.guest_exe.clone(),
        ]);
        argv.extend(request.argv.iter().cloned());
        ProcessSpawnRequest {
            command: self.bwrap.to_string_lossy().into_owned(),
            argv,
            cwd: self.mosaic_dir.clone(),
            environment: ChildEnvironment::new(),
            controls,
            deadline: request.deadline.clone(),
        }
    }
}

#[cfg(target_os = "linux")]
impl ProcessPort for BwrapProcessPort {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        self.inner.git_runner()
    }

    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.inner.wait_exit(tree, deadline)
    }

    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(tier2_error(
            ErrorCode::Forbidden,
            "tier2_detached_denied",
            "tier2 does not permit detached processes",
            "Tier-2 不允許分離式子程序",
        ))
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let prepared = self.prepared(request)?;
        self.inner.spawn(prepared.request())
    }

    fn spawn_owned(&self, request: &ProcessSpawnRequest) -> SpawnOutcome {
        match self.prepared(request) {
            Ok(prepared) => self.inner.spawn_owned(prepared.request()),
            Err(error) => SpawnOutcome::Refused(error),
        }
    }

    fn check_fresh_identity(
        &self,
        request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        self.inner.check_fresh_identity(request)
    }

    fn sample_activity(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(tree)
    }

    fn cancellation_requested(&self, cancel: &str) -> Result<bool, WeftonError> {
        self.inner.cancellation_requested(cancel)
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.inner.close_tree(request)
    }
}

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn tier2_manifest(vendor: &str, executable: &str) -> Result<JsonValue, WeftonError> {
    validate_vendor(vendor)?;
    let runtime = if vendor == VENDOR_MUSE {
        "meta.muse"
    } else {
        "openai.codex"
    };
    let args = wefton_contracts::runtime_start::argv(runtime, "question_argv_template");
    let args = JsonValue::Array(args.into_iter().map(JsonValue::String).collect());
    let output = if vendor == VENDOR_MUSE {
        match wefton_transports::session_oneshot::manifest_transport(runtime)? {
            JsonValue::Object(mut fields) => fields.remove("output").unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        }
    } else {
        JsonValue::Object(BTreeMap::from([("format".into(), s("text"))]))
    };
    Ok(JsonValue::Object(BTreeMap::from([
        ("driver".into(), s("structured-cli")),
        ("executable".into(), s(executable)),
        ("args".into(), args.clone()),
        ("write_args".into(), args),
        ("output".into(), output),
    ])))
}

fn parse_reply_text(
    raw: &str,
    usage: Option<&wefton_contracts::turn_contract::TurnUsage>,
) -> Tier2Reply {
    let trimmed = raw.trim();
    let usage_in = usage.and_then(|u| u.counters.input_count);
    let usage_out = usage.and_then(|u| u.counters.output_count);
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(text) = ["text", "reply", "content"]
            .into_iter()
            .find_map(|k| val.get(k).and_then(serde_json::Value::as_str))
    {
        let tok = |k, ptr| {
            val.get(k)
                .or_else(|| val.pointer(ptr))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        return Tier2Reply {
            text: text.to_owned(),
            tokens_in: usage_in.unwrap_or_else(|| tok("tokens_in", "/usage/input_tokens")),
            tokens_out: usage_out.unwrap_or_else(|| tok("tokens_out", "/usage/output_tokens")),
        };
    }
    Tier2Reply {
        text: trimmed.to_owned(),
        tokens_in: usage_in.unwrap_or(0),
        tokens_out: usage_out.unwrap_or(0),
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppTier2Runtime {
    data_dir: PathBuf,
    injected_scripts: BTreeMap<String, PathBuf>,
    policy: Option<gate::SendPolicy>,
    meter: Arc<gate::Meter>,
}

impl AppTier2Runtime {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            injected_scripts: BTreeMap::new(),
            policy: None,
            meter: Arc::default(),
        }
    }

    pub fn with_policy(mut self, policy: gate::SendPolicy) -> Self {
        self.policy = Some(policy);
        self
    }

    fn policy(&self) -> gate::SendPolicy {
        self.policy
            .clone()
            .unwrap_or_else(|| gate::SendPolicy::unattended(&self.data_dir, ""))
    }

    /// The numbers of this run for the command's output.
    pub fn report(&self, waiting: u64) -> Option<serde_json::Value> {
        self.meter.report(&self.policy(), waiting)
    }

    pub fn with_injected_script(
        mut self,
        vendor: impl Into<String>,
        executable: impl Into<PathBuf>,
    ) -> Self {
        self.injected_scripts
            .insert(vendor.into(), executable.into());
        self
    }
}

#[path = "tier2_gate.rs"]
pub mod gate;
#[path = "tier2_injected.rs"]
mod injected;
use injected::launch_injected_unboxed;

#[cfg(target_os = "linux")]
fn bwrap_port(
    bwrap: PathBuf,
    host_exe: PathBuf,
    mosaic_dir: &Path,
    account: Option<binding::Account>,
    data_dir: &Path,
) -> Arc<dyn ProcessPort> {
    Arc::new(BwrapProcessPort {
        table: wefton_isolation_backends::launch_table::Launch::tier2_process(),
        inner: wefton_process::tree_supervision::native_tree_supervisor(false),
        bwrap,
        account,
        host_exe,
        guest_exe: GUEST_VENDOR_BIN.into(),
        mosaic_dir: mosaic_dir.to_path_buf(),
        data_dir: data_dir.to_path_buf(),
    })
}

impl AppTier2Runtime {
    /// Start the runtime and send one turn. An outer error means nothing was
    /// sent; the inner result is what the send returned. Only [`Self::read`]
    /// calls this, after the gate admitted the turn.
    fn send_admitted(
        &self,
        vendor: &str,
        png: &[u8],
        prompt: &str,
        deadline: Duration,
        login_dir: Option<&Path>,
        machine: &dyn wefton_state_ports::store::StorePort,
    ) -> Result<Result<TurnResult, WeftonError>, WeftonError> {
        let _ = login_dir;
        let mosaic_dir = tempfile::tempdir().map_err(|e| {
            io_err(
                "tier2_temp_dir_failed",
                &format!("tier2 temp dir failed: {e}"),
                &format!("無法建立 Tier-2 暫存目錄：{e}"),
            )
        })?;
        let host_image = mosaic_dir.path().join("mosaic.png");
        std::fs::write(&host_image, png).map_err(|e| {
            io_err(
                "tier2_mosaic_write_failed",
                &format!("tier2 mosaic write failed: {e}"),
                &format!("無法寫入 Tier-2 拼貼圖：{e}"),
            )
        })?;

        #[cfg(target_os = "linux")]
        let mut _pinned_guard = None;
        // The admitted program's install lock, held from the resolve until
        // the send below (the wait for the child) has ended; dropped
        // explicitly there, never before.
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut held_program: Option<
            wefton_isolation_backends::run_lease_sync::HeldProgram,
        > = None;
        let mut _home_guard = None;
        let (process, guest_exe, guest_image, parent_env): (
            Arc<dyn ProcessPort>,
            String,
            String,
            ChildEnvironment,
        ) = if let Some(script) = self.injected_scripts.get(vendor) {
            let canonical_script = script.canonicalize().map_err(|_| {
                io_err(
                    "tier2_runtime_failed",
                    "injected tier2 script not found",
                    "找不到注入的 Tier-2 腳本",
                )
            })?;
            #[cfg(target_os = "linux")]
            if let Ok(bwrap) = verified_bubblewrap(&self.data_dir) {
                (
                    bwrap_port(
                        bwrap,
                        canonical_script,
                        mosaic_dir.path(),
                        None,
                        &self.data_dir,
                    ),
                    GUEST_VENDOR_BIN.into(),
                    GUEST_IMAGE_PATH.into(),
                    ChildEnvironment::new(),
                )
            } else {
                let u = launch_injected_unboxed(&canonical_script, &host_image)?;
                _home_guard = Some(u.home);
                (u.process, u.exe, u.image, u.env)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let u = launch_injected_unboxed(&canonical_script, &host_image)?;
                _home_guard = Some(u.home);
                (u.process, u.exe, u.image, u.env)
            }
        } else {
            let (held, pinned) =
                resolve_admitted_executable(&self.data_dir, vendor, "wefton library")?;
            #[cfg(target_os = "linux")]
            {
                let bwrap = verified_bubblewrap(&self.data_dir)?;
                if pinned.rehash().ok().as_deref() != Some(pinned.hash()) {
                    return Err(unadmitted(
                        format!("tier2 runtime {vendor} changed after pin"),
                        format!("Tier-2 執行環境 {vendor} 執行檔於驗證後變更"),
                    ));
                }
                let account = binding::resolve(&self.data_dir, vendor, &pinned, &bwrap, login_dir)?;
                _pinned_guard = Some(pinned);
                let port = bwrap_port(
                    bwrap,
                    held.path().to_path_buf(),
                    mosaic_dir.path(),
                    Some(account),
                    &self.data_dir,
                );
                held_program = Some(held);
                (
                    port,
                    GUEST_VENDOR_BIN.into(),
                    GUEST_IMAGE_PATH.into(),
                    ChildEnvironment::new(),
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (held, pinned);
                return Err(tier2_error(
                    ErrorCode::Unsupported,
                    "tier2_isolation_unavailable",
                    "tier2 isolated launch binding is unavailable on this platform",
                    "此平台尚未提供 Tier-2 隔離啟動綁定",
                ));
            }
        };

        let manifest = tier2_manifest(vendor, &guest_exe)?;
        let options = OneShotSessionOptions {
            cwd: mosaic_dir.path().to_path_buf(),
            model: None,
            effort: None,
            options: BTreeMap::new(),
            placeholders: BTreeMap::from([("{image}".into(), guest_image)]),
            instructions: None,
            recap: None,
            write: false,
            conversation: false,
            resume: None,
        };
        let total_ms = deadline.as_millis().clamp(1, u128::from(u64::MAX)) as u64;
        let turn = TurnRequest {
            project_id: "tier2".into(),
            agent_id: "tier2".into(),
            message_id: "tier2-msg".into(),
            turn_id: "tier2-turn".into(),
            runtime_session_id: "tier2-session".into(),
            context_policy: ContextPolicy::Fresh,
            effort: None,
            text: prompt.to_owned(),
            prompt_member_ids: Vec::new(),
            timeouts: TurnTimeouts {
                idle_ms: total_ms,
                tool_ms: total_ms,
                total_ms,
                first_event_ms: total_ms,
            },
            deadline: TurnDeadline {
                expires_at: Instant::now() + deadline,
                cleanup_budget: Duration::from_secs(3),
            },
            cancellation_ref: "tier2-cancel".into(),
        };
        // Open the one-shot transport under the same start lock as session
        // transports. Leave setup free while the vendor reads the page.
        let transport = wefton_state_ports::effects::with_turn_start(machine, || {
            open_one_shot_transport(process, parent_env, manifest, options)
        })?;
        let outcome = transport.send_turn(&turn, &mut |_| {});
        // The install's shared lock frees only now that the wait for the
        // child has ended; an uninstall, fetch or remove waited it out.
        drop(held_program);
        Ok(outcome)
    }

    fn reply_of(
        vendor: &str,
        result: Result<TurnResult, WeftonError>,
    ) -> Result<Tier2Reply, WeftonError> {
        let mut result = result?;
        result.redact();
        if result.status == TurnStatus::TimedOut {
            return Err(io_err(
                "tier2_timeout",
                &format!("tier2 vendor {vendor} timed out"),
                &format!("Tier-2 廠商 {vendor} 逾時"),
            ));
        }
        if !result.ok || result.status != TurnStatus::Completed {
            let detail = result.reason.as_deref().unwrap_or("turn failed");
            return Err(io_err(
                "tier2_runtime_failed",
                &format!("tier2 vendor {vendor} failed: {detail}"),
                &format!("Tier-2 廠商 {vendor} 執行失敗：{detail}"),
            ));
        }
        let reply_text = result.reply.as_deref().unwrap_or("");
        Ok(parse_reply_text(reply_text, result.usage.as_ref()))
    }
}

impl Tier2Runtime for AppTier2Runtime {
    fn plan(&self, pages: usize) {
        let policy = self.policy();
        // The project's own setting wins; the machine-wide
        // `config/find.json` cap covers libraries whose project sets none.
        let limit = project_turn_limit(&policy)
            .or_else(|| load_tier2_config(&self.data_dir).model_turns_per_run);
        self.meter.plan(&policy, pages, limit);
    }

    fn read(
        &self,
        vendor: &str,
        png: &[u8],
        prompt: &str,
        deadline: Duration,
    ) -> Result<Tier2Reply, WeftonError> {
        validate_vendor(vendor)?;
        let policy = self.policy();
        self.meter.check(&policy)?;
        let result = gated(&policy, vendor, |login_dir, machine| {
            let sent = self.send_admitted(vendor, png, prompt, deadline, login_dir, machine)?;
            self.meter.count();
            Ok(sent)
        });
        match result {
            Ok(Gated::Answer(result)) => Self::reply_of(vendor, *result),
            Ok(Gated::Limited) => Err(self.meter.stop("tier2_quota_reached")),
            Ok(Gated::Refused(reason)) => Err(self.meter.stop(&reason)),
            Err(error) => Err(error),
        }
    }
}

/// What the gate made of one send.
enum Gated {
    Answer(Box<Result<TurnResult, WeftonError>>),
    Limited,
    Refused(String),
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => "tier2_gate_unavailable".into(),
    }
}

/// `limits.library.model_turns_per_run` of the library's project.
#[cfg(target_os = "linux")]
fn project_turn_limit(policy: &gate::SendPolicy) -> Option<u64> {
    use wefton_feature_ports::projects::ProjectService as _;
    let project = policy.project.as_deref()?;
    crate::n01_session_command::with_services(&policy.context, Some(project), |_, handles| {
        handles.effective_project_limits(project)
    })
    .ok()
    .and_then(|limits| match limits {
        JsonValue::Object(limits) => match limits.get("library") {
            Some(JsonValue::Object(library)) => match library.get("model_turns_per_run") {
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
                Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    })
}

/// Run one send through the gate every turn passes.
#[cfg(target_os = "linux")]
fn gated(
    policy: &gate::SendPolicy,
    vendor: &str,
    send: impl FnOnce(
        Option<&Path>,
        &dyn wefton_state_ports::store::StorePort,
    ) -> Result<Result<TurnResult, WeftonError>, WeftonError>,
) -> Result<Gated, WeftonError> {
    use wefton_sessions::outside_turn::OutsideGate;
    let project = policy.project.as_deref();
    crate::n01_session_command::with_services(&policy.context, project, |set, handles| {
        let (state, execution) = crate::n01_session_command::inputs_of(set)?;
        let turn_gate = OutsideGate {
            services: handles.clone(),
            state: state.state.clone(),
            clock: execution.clock.clone(),
            data_dir: policy.context.data_dir.clone(),
            scope: wefton_host_state::platform_scope::platform_scope(&policy.context.data_dir)?,
            project: policy.project.clone(),
            actor: policy.actor.clone(),
        };
        let permit = match turn_gate.admit(vendor) {
            Ok(permit) => permit,
            Err(error) if wefton_state_ports::effects::is_suspended(&error) => return Err(error),
            Err(error) => return Ok(Gated::Refused(reason_of(&error))),
        };
        let result = match send(permit.login_dir.as_deref(), state.state.root_store()) {
            Ok(result) => result,
            Err(error) => {
                turn_gate.not_sent(permit)?;
                return Err(error);
            }
        };
        Ok(if turn_gate.settle(permit, &result)? {
            Gated::Limited
        } else {
            Gated::Answer(Box::new(result))
        })
    })
}

#[cfg(not(target_os = "linux"))]
fn project_turn_limit(_: &gate::SendPolicy) -> Option<u64> {
    None
}

#[cfg(not(target_os = "linux"))]
fn gated(
    _: &gate::SendPolicy,
    _: &str,
    _: impl FnOnce(
        Option<&Path>,
        &dyn wefton_state_ports::store::StorePort,
    ) -> Result<Result<TurnResult, WeftonError>, WeftonError>,
) -> Result<Gated, WeftonError> {
    Ok(Gated::Refused("tier2_isolation_unavailable".into()))
}

#[derive(Clone, Debug)]
pub struct AppUsageQuotaProbe {
    data_dir: PathBuf,
}

impl AppUsageQuotaProbe {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn read_live_usage(&self, vendor: &str) -> Option<f64> {
        let state = open_state_ports(&self.data_dir).ok()?;
        let projects = state.store().list("projects", &|_| true).ok()?;
        let reads = wefton_usage::read_state::read_state(state.clone());
        let now = SystemTime::now();
        type WindowKey = (String, String, String, String);
        let mut latest_per_window: BTreeMap<WindowKey, (SystemTime, u64, f64)> = BTreeMap::new();

        for proj in projects {
            let Ok(pstore) = state.project_store(&proj.id) else {
                continue;
            };
            let Ok(records) = pstore.list("usage-read-bindings", &|_| true) else {
                continue;
            };
            for rec in records {
                let runtime_match = matches!(
                    rec.fields.get("runtime_or_route_id"),
                    Some(JsonValue::String(v)) if v == vendor
                );
                if !runtime_match {
                    continue;
                }
                let Some(JsonValue::String(opaque)) = rec.fields.get("opaque_source_binding")
                else {
                    continue;
                };
                let binding = UsageBinding {
                    project_id: proj.id.clone(),
                    runtime_or_route_id: vendor.to_owned(),
                    opaque_source_binding: opaque.clone(),
                    pool_model_associations: Vec::new(),
                    selected_at: now,
                    assigned_at: None,
                    statuses: BTreeMap::new(),
                    agent_id: None,
                    current_turn: None,
                    latest_admitted_turn_start: None,
                    configured: true,
                };
                let Ok(snapshot) = reads.snapshot(&binding) else {
                    continue;
                };
                let rows = if !snapshot.readings.is_empty() {
                    &snapshot.readings
                } else {
                    &snapshot.last_good_readings
                };
                for r in rows {
                    if r.quota.runtime_or_route_id != vendor
                        || r.completeness == ReadingCompleteness::Unknown
                        || wefton_usage::read_state::reading_validity(
                            r,
                            &snapshot.health,
                            snapshot.effective_check_minutes,
                            now,
                        ) != ReadingValidity::Valid
                    {
                        continue;
                    }
                    let Some(rem) = r.remaining_percent.filter(|v| v.is_finite()).or_else(|| {
                        r.used_percent
                            .filter(|v| v.is_finite())
                            .map(|u| (100.0 - u).clamp(0.0, 100.0))
                    }) else {
                        continue;
                    };
                    let key = (
                        r.quota.opaque_source_id.clone(),
                        r.quota.pool.clone(),
                        r.quota.window.clone(),
                        r.quota.model_scope.clone().unwrap_or_default(),
                    );
                    if latest_per_window
                        .get(&key)
                        .is_none_or(|(obs, seq, _)| (r.observed_at_utc, r.sequence) >= (*obs, *seq))
                    {
                        latest_per_window.insert(key, (r.observed_at_utc, r.sequence, rem));
                    }
                }
            }
        }
        latest_per_window
            .into_values()
            .map(|(_, _, rem)| rem)
            .reduce(f64::min)
    }
}

impl QuotaProbe for AppUsageQuotaProbe {
    fn remaining_percent(&self, vendor: &str) -> Option<f64> {
        self.read_live_usage(vendor)
    }
}

pub fn load_tier2_config(data_dir: &Path) -> Tier2Config {
    let mut cfg = Tier2Config::default();
    let path = data_dir.join("config").join("find.json");
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        if let Some(floor) = val
            .pointer("/tier2/quota_floor_percent")
            .and_then(serde_json::Value::as_f64)
            && floor.is_finite()
            && floor >= 0.0
        {
            cfg.quota_floor_percent = floor;
        }
        if let Some(primary) = val
            .pointer("/tier2/primary_vendor")
            .and_then(serde_json::Value::as_str)
            && !primary.is_empty()
        {
            cfg.primary_vendor = primary.to_owned();
        }
        // The machine-wide per-run cap, like the project setting
        // `limits.library.model_turns_per_run` (0-1000 there); anything
        // else leaves the default in place.
        if let Some(cap) = val
            .pointer("/tier2/model_turns_per_run")
            .and_then(serde_json::Value::as_u64)
            && cap <= 1000
        {
            cfg.model_turns_per_run = Some(cap);
        }
    }
    cfg
}

#[allow(clippy::too_many_arguments)]
pub fn run_library_tier2_pass_if_needed(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: Option<&dyn PageRenderer>,
    runtime: Option<&dyn Tier2Runtime>,
    quota: Option<&dyn QuotaProbe>,
    embedder: Option<&dyn wefton_library::embed::Embedder>,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    run_library_tier2_pass_if_needed_inner(
        data_dir,
        library_id,
        library_root,
        renderer,
        runtime,
        quota,
        embedder,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_library_tier2_pass_if_needed_locked(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: Option<&dyn PageRenderer>,
    runtime: Option<&dyn Tier2Runtime>,
    quota: Option<&dyn QuotaProbe>,
    embedder: Option<&dyn wefton_library::embed::Embedder>,
    lock: &wefton_library::ingest::IndexLock,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    run_library_tier2_pass_if_needed_inner(
        data_dir,
        library_id,
        library_root,
        renderer,
        runtime,
        quota,
        embedder,
        Some(lock),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_library_tier2_pass_if_needed_inner(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: Option<&dyn PageRenderer>,
    runtime: Option<&dyn Tier2Runtime>,
    quota: Option<&dyn QuotaProbe>,
    embedder: Option<&dyn wefton_library::embed::Embedder>,
    held_lock: Option<&wefton_library::ingest::IndexLock>,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    let default_renderer = PdfiumPageRenderer::new(Some(data_dir.to_path_buf()));
    let default_runtime = AppTier2Runtime::new(data_dir.to_path_buf());
    let default_quota = AppUsageQuotaProbe::new(data_dir.to_path_buf());
    let cfg = load_tier2_config(data_dir);
    let keyword = Fts5Backend::new(wefton_context_index::tokenise::tokenise);
    let res = match held_lock {
        Some(lock) => wefton_library::tier2::run_library_tier2_if_needed_with_sync_locked(
            data_dir,
            library_id,
            library_root,
            renderer.unwrap_or(&default_renderer),
            runtime.unwrap_or(&default_runtime),
            quota.unwrap_or(&default_quota),
            &cfg,
            Some(&keyword),
            embedder,
            lock,
        ),
        None => run_library_tier2_if_needed_with_sync(
            data_dir,
            library_id,
            library_root,
            renderer.unwrap_or(&default_renderer),
            runtime.unwrap_or(&default_runtime),
            quota.unwrap_or(&default_quota),
            &cfg,
            Some(&keyword),
            embedder,
        ),
    };
    match res {
        Ok(summary) => Ok(summary),
        Err(err) => {
            let reason = match err.details.get("reason") {
                Some(JsonValue::String(r)) => r.clone(),
                _ if err.code == ErrorCode::Conflict => "tier2_index_busy".to_owned(),
                _ => "tier2_db_error".to_owned(),
            };
            Ok(Some(Tier2PassSummary::with_error(reason, err.message)))
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tier2_pool_tests {
    use super::*;

    fn user_runtime_dir_or_skip() -> Option<String> {
        if !std::env::var_os("WEFTON_REQUIRE_USER_SUPERVISION").is_some_and(|value| value == "1") {
            eprintln!("SKIP tier-2 pool authority: set WEFTON_REQUIRE_USER_SUPERVISION=1 to run");
            return None;
        }
        let uid = rustix::process::geteuid().as_raw();
        let dir = format!("/run/user/{uid}");
        assert!(
            Path::new("/usr/bin/systemctl").is_file(),
            "WEFTON_REQUIRE_USER_SUPERVISION=1 but /usr/bin/systemd-run is missing"
        );
        assert!(
            Path::new(&dir).is_dir(),
            "WEFTON_REQUIRE_USER_SUPERVISION=1 but {dir} is missing"
        );
        Some(dir)
    }

    fn quota_of(runtime_dir: &str, slice: &str) -> Option<String> {
        let output = std::process::Command::new("/usr/bin/systemctl")
            .args([
                "--user",
                "show",
                slice,
                "-p",
                "CPUQuotaPerSecUSec",
                "--value",
            ])
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// A tier-2 turn joins the run slice without authority: a person's
    /// `cpu.total`, asserted by their own turn, stays as it is until the
    /// next ordinary turn. Red before the fix: the join carried
    /// authority, so the default pool overwrote the person's number.
    #[test]
    fn tier2_turn_leaves_a_person_pool_alone() {
        use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits, pool_slice_name};
        let Some(runtime_dir) = user_runtime_dir_or_skip() else {
            return;
        };
        // A person's cpu.total is an odd pool no host default can equal.
        const PERSON_BP: u64 = 12345;
        let data = tempfile::tempdir().expect("tier-2 pool test data dir");
        let data_dir = data.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let slice = pool_slice_name(&data_dir);
        let person = ScopeLimits::from_policy("2g", 128, 1.25)
            .unwrap()
            .with_run_slice(data_dir.clone(), PERSON_BP, true);
        Scope::detect(person, Duration::from_secs(30)).expect("person scope detects");
        let before = quota_of(&runtime_dir, &slice).expect("person pool is readable");
        assert!(
            !before.is_empty() && before != "infinity",
            "person pool {PERSON_BP} did not land: {before:?}"
        );
        // The tier-2 turn joins the same slice with the default pool.
        let port = BwrapProcessPort {
            table: wefton_isolation_backends::launch_table::Launch::tier2_process(),
            account: None,
            inner: wefton_process::tree_supervision::native_tree_supervisor(false),
            bwrap: PathBuf::from("/usr/bin/bwrap"),
            host_exe: PathBuf::from("/bin/true"),
            guest_exe: GUEST_VENDOR_BIN.to_owned(),
            mosaic_dir: data.path().to_path_buf(),
            data_dir: data_dir.clone(),
        };
        let limits = port.turn_limits().expect("tier-2 defaults resolve");
        Scope::detect(limits, Duration::from_secs(30)).expect("tier-2 scope detects");
        assert_eq!(
            quota_of(&runtime_dir, &slice).as_deref(),
            Some(before.as_str()),
            "a tier-2 turn rewrote the person's pool"
        );
        // Best effort: the folder goes first, then its test-only slice
        // with its drop-ins, like every removed installation.
        drop(data);
        wefton_isolation_backends::bwrap_launch::release_removed_pool_slice(&slice);
    }
}
