//! Maintenance installation of wefton-fetched runtime copies.
//!
//! Only this module makes wefton install a CLI, and only on one authority:
//! the stored signed list re-verified at install time
//! (`verified_download_authority`), plus the resolve-and-plan check
//! (`plan_signed_download`) that pins the exact bytes, host and version.
//! A list, a redirect, a changed table or an agent can never widen that:
//! the plan re-binds the version to the launch identity, refuses
//! downgrades, and pins each vendor's host.
//!
//! Per runtime, in order: the update check says a newer signed version
//! exists; unsigned vendors additionally need two equal looks recorded by
//! the look file; the bytes fetch into a private dir beside the old one;
//! on Linux the placed bytes are verified from a held handle before
//! admission; admission (the same path as setup, probe in isolation)
//! publishes the new ready entry only on success. Until then the old
//! entry keeps serving running sessions, and the last good copy stays on
//! disk. Only a later successful install prunes older copies.
//!
//! A named path (including an earlier PATH registration) is report-only.
//! Never re-probe it or change which program its registration selects.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use wefton_artifacts::native_release::acquire::check::{RuntimeUpdateCheck, UpdateStatus};
use wefton_artifacts::native_release::acquire::fetch::{FetchRequest, fetch_planned};
use wefton_contracts::runtime_list::document::EvidenceKind;
use wefton_contracts::runtime_list::refresh::{
    SignedDownloadPlan, plan_signed_download, plan_signed_replacement, replaces_installed,
};
use wefton_contracts::runtime_list::resolve::{Target, compare_for, parse_version};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::http::HttpPort;
use wefton_feature_ports::plugins::ManifestEntry;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;
use wefton_transports::runtime_identity::RuntimeIdentity;

use super::host_probe::AdmissionPorts;
use super::list_look::{current_sight, install_candidate_confirmed, sight_install_candidate};
use super::runtime_fetch::{LoadedList, RuntimeListInputs};
use super::runtime_isolated::IsolatedRuntimePort;

/// The six first-release runtimes, in follower-table order.
pub(crate) const FIRST_RELEASE: &[&str] = &[
    "openai.codex",
    "meta.muse",
    "github.copilot",
    "google.agy",
    "xai.grok",
    "pi.pi",
];

/// One runtime's install outcome. Rows carry their own bilingual notice;
/// the maintenance step stores them as-is.
pub(crate) struct InstallOutcome {
    pub runtime: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub installed: bool,
    pub reason: &'static str,
    pub message: String,
    pub message_zh: String,
}

impl InstallOutcome {
    pub fn json(&self) -> JsonValue {
        use wefton_foundation::core_error::JsonValue as J;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("runtime".into(), J::String(self.runtime.clone()));
        fields.insert("from".into(), self.from.clone().map_or(J::Null, J::String));
        fields.insert("to".into(), self.to.clone().map_or(J::Null, J::String));
        fields.insert("installed".into(), J::Bool(self.installed));
        fields.insert("reason".into(), J::String(self.reason.into()));
        fields.insert("message".into(), J::String(self.message.clone()));
        fields.insert("messageZh".into(), J::String(self.message_zh.clone()));
        J::Object(fields)
    }
}

pub(crate) struct InstallPorts<'a> {
    pub inputs: &'a RuntimeListInputs,
    pub data_dir: &'a Path,
    pub http: Arc<dyn HttpPort>,
    pub isolated: Arc<dyn IsolatedRuntimePort>,
    pub clock: Arc<dyn ClockPort>,
    pub registry: Vec<RuntimeIdentity>,
    pub actor: Option<&'a str>,
    pub data_dir_identity: String,
    pub timeout: Duration,
    pub dry_run: bool,
}

/// Whether the ready entry is a wefton-owned copy: the ready path itself
/// sits in our fetched tree, or it is a private snapshot of a file from
/// that tree. A snapshot of a user-installed binary stays user-owned.
pub(crate) fn wefton_owned(data_dir: &Path, id: &str, entry: &ManifestEntry) -> bool {
    let Some(path) = entry.path.as_deref().map(Path::new) else {
        return false;
    };
    let in_tree = |root: &Path| {
        let runtimes = root.join("runtimes");
        let fetched = runtimes.join("fetched").join(id);
        path.starts_with(&fetched)
            || (path.starts_with(runtimes.join("snapshots"))
                && entry
                    .source_path()
                    .is_some_and(|source| Path::new(source).starts_with(&fetched)))
    };
    if in_tree(data_dir) {
        return true;
    }
    // Admission records canonical paths, including Windows verbatim prefixes.
    #[cfg(windows)]
    if let Ok(root) = data_dir.canonicalize() {
        return in_tree(&root);
    }
    false
}

fn outcome(
    runtime: &str,
    from: Option<String>,
    to: Option<String>,
    installed: bool,
    reason: &'static str,
    message: String,
    message_zh: String,
) -> InstallOutcome {
    InstallOutcome {
        runtime: runtime.into(),
        from,
        to,
        installed,
        reason,
        message,
        message_zh,
    }
}

pub(crate) fn has_codec(protocol: &str) -> bool {
    wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for(protocol).is_some()
}

/// Install updates for the maintenance step. Each runtime is independent:
/// one failure never stops the others. The step already enforced
/// `runtimes.auto_update` before calling.
pub(crate) fn install_updates_for(
    ports: &InstallPorts<'_>,
    state: &dyn StatePorts,
    list: &LoadedList,
    table_text: &str,
    entries: &[ManifestEntry],
    now: SystemTime,
    consent: Option<super::paid_models::PaidConsent>,
) -> Vec<InstallOutcome> {
    let rows = match super::runtime_updates::reports(
        ports.data_dir,
        &[],
        table_text,
        entries,
        ports.inputs,
        list,
        None,
    ) {
        Ok(rows) => rows,
        Err(err) => {
            return vec![outcome(
                "*",
                None,
                None,
                false,
                "update_check_failed",
                format!("update check failed: {}", err.message),
                format!("更新檢查失敗：{}", err.message),
            )];
        }
    };
    let mut out = Vec::new();
    for entry in super::setup_fetch_ports::admitted_entries(entries) {
        let id = entry.id.as_str();
        if !FIRST_RELEASE.contains(&id) {
            continue;
        }
        // No renewal of a paid runtime without its Yes in hand.
        if !super::paid_models::runtime_allowed(id, consent) {
            continue;
        }
        let row = rows.iter().find(|row| row.row.runtime_id == id);
        out.push(install_one(
            ports,
            state,
            list,
            entry,
            row.map(|row| &row.row),
            now,
            consent,
        ));
    }
    out
}

fn install_one(
    ports: &InstallPorts<'_>,
    state: &dyn StatePorts,
    list: &LoadedList,
    entry: &ManifestEntry,
    row: Option<&RuntimeUpdateCheck>,
    now: SystemTime,
    consent: Option<super::paid_models::PaidConsent>,
) -> InstallOutcome {
    let id = entry.id.as_str();
    if !super::paid_models::runtime_allowed(id, consent) {
        return outcome(
            id,
            Some(entry.plugin_version.clone()),
            None,
            false,
            super::paid_models::PI_CONSENT_REASON,
            super::paid_models::PI_CONSENT_MESSAGE.to_owned(),
            super::paid_models::PI_CONSENT_MESSAGE.to_owned(),
        );
    }
    let current = entry.plugin_version.clone();
    if !wefton_owned(ports.data_dir, id, entry) {
        return outcome(
            id,
            Some(current.clone()),
            None,
            false,
            "named_path",
            format!("{id} {current} uses a named path. Wefton leaves it unchanged."),
            format!("{id} {current} 使用指定路徑。Wefton 會保留這個版本。"),
        );
    }
    let target = Target {
        runtime_id: id,
        os: ports.inputs.os,
        arch: ports.inputs.arch,
    };
    let Some(row) = row else {
        return outcome(
            id,
            Some(current),
            None,
            false,
            "not_checked",
            format!("{id} was not in the update check"),
            format!("{id} 不在更新檢查中"),
        );
    };
    let wanted = match &row.status {
        UpdateStatus::Current
            if list.merged.block(id).is_some_and(|block| {
                replaces_installed(block, &target, &current, &entry.digest)
            }) =>
        {
            current.clone()
        }
        UpdateStatus::Current => {
            return outcome(
                id,
                Some(current.clone()),
                None,
                false,
                "no_update",
                format!("{id} {current} is up to date"),
                format!("{id} {current} 已是最新"),
            );
        }
        UpdateStatus::NewerThanTable => {
            return outcome(
                id,
                Some(current.clone()),
                None,
                false,
                "newer_than_table",
                format!("{id} {current} stays installed because the available release is older"),
                format!("{id} {current} 保持安裝，因為可用版本較舊"),
            );
        }
        UpdateStatus::Unknown { reason } => {
            return outcome(
                id,
                Some(current.clone()),
                None,
                false,
                "update_unknown",
                format!("{id} update unknown ({reason}); left alone"),
                format!("{id} 更新未知（{reason}）；保持不動"),
            );
        }
        UpdateStatus::UpdateAvailable { reviewed, .. } => reviewed.clone(),
    };
    if ports.dry_run {
        return outcome(
            id,
            Some(current.clone()),
            Some(wanted.clone()),
            false,
            "dry_run",
            format!("{id} would install {wanted}"),
            format!("{id} 將安裝 {wanted}"),
        );
    }
    install_wefton_owned(ports, state, list, entry, &wanted, now, consent)
}

fn install_wefton_owned(
    ports: &InstallPorts<'_>,
    state: &dyn StatePorts,
    list: &LoadedList,
    entry: &ManifestEntry,
    wanted: &str,
    now: SystemTime,
    consent: Option<super::paid_models::PaidConsent>,
) -> InstallOutcome {
    let id = entry.id.as_str();
    let current = entry.plugin_version.as_str();
    // Downgrade guard, stated plainly before the plan's own refusal: a
    // list that moves the version backwards never installs.
    if parse_version(wanted).is_ok()
        && parse_version(current).is_ok()
        && compare_for(id, wanted, current).is_lt()
    {
        return outcome(
            id,
            Some(current.to_owned()),
            Some(wanted.to_owned()),
            false,
            "downgrade_refused",
            format!("{id} {wanted} refused: not newer than {current}"),
            format!("{id} {wanted} 被拒絕：不比 {current} 更新"),
        );
    }
    let target = Target {
        runtime_id: id,
        os: ports.inputs.os,
        arch: ports.inputs.arch,
    };
    let authority = match super::runtime_fetch::verified_download_authority(state, now) {
        Ok(authority) => authority,
        Err(err) => {
            return outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                false,
                "list_not_authorizing",
                format!(
                    "{id} {wanted} waits: the stored list cannot authorize downloads ({})",
                    err.message
                ),
                format!(
                    "{id} {wanted} 等待中：已存清單無法授權下載（{}）",
                    err.message
                ),
            );
        }
    };
    let planned = if compare_for(id, wanted, current).is_eq() {
        plan_signed_replacement(&authority, &target, wanted, &entry.digest, &has_codec)
    } else {
        plan_signed_download(&authority, &target, current, wanted, &has_codec)
    };
    let plan = match planned {
        Ok(plan) => plan,
        Err(_) => {
            return outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                false,
                "no_download_plan",
                format!("{id} {wanted} has no authorized install source"),
                format!("{id} {wanted} 沒有已授權的安裝來源"),
            );
        }
    };
    // Unsigned vendors need two equal looks; npm-signed vendors install
    // at once. The sighting records this look, so a second maintenance
    // pass after an equal look confirms it.
    let signed_at_once = list
        .merged
        .block(id)
        .is_some_and(|block| block.vendor_evidence_kind == EvidenceKind::NpmRegistrySignature);
    if !signed_at_once {
        let confirmed = sight_install_candidate(
            state,
            id,
            wanted,
            plan.url(),
            plan.size(),
            plan.archive_sri(),
            now,
        ) || install_candidate_confirmed(
            state,
            id,
            wanted,
            plan.url(),
            plan.size(),
            plan.archive_sri(),
            now,
        );
        if !confirmed {
            return awaiting_second_look(
                state,
                id,
                current,
                wanted,
                plan.url(),
                plan.size(),
                plan.archive_sri(),
            );
        }
    }
    fetch_and_admit(ports, state, list, id, current, wanted, &plan, now, consent)
}

fn awaiting_second_look(
    state: &dyn StatePorts,
    id: &str,
    current: &str,
    wanted: &str,
    url: &str,
    size: u64,
    sri: &str,
) -> InstallOutcome {
    let first_seen = current_sight(state, id)
        .filter(|sight| {
            sight.version == wanted && sight.url == url && sight.size == size && sight.sri == sri
        })
        .map(|sight| sight.first_seen);
    second_look_notice(id, current, wanted, first_seen)
}

fn second_look_notice(
    id: &str,
    current: &str,
    wanted: &str,
    first_seen: Option<u64>,
) -> InstallOutcome {
    let (when, when_zh) = first_seen.map_or_else(Default::default, |at| {
        (
            format!(" (first seen {at})"),
            format!("（首次發現時間：{at}）"),
        )
    });
    outcome(
        id,
        Some(current.to_owned()),
        Some(wanted.to_owned()),
        false,
        "awaiting_second_look",
        format!("{id} {wanted} seen once, installs after a second equal look{when}"),
        format!("{id} {wanted} 僅見過一次，第二次一致確認後安裝{when_zh}"),
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(target_os = "windows", allow(unused_variables))]
fn fetch_and_admit(
    ports: &InstallPorts<'_>,
    state: &dyn StatePorts,
    list: &LoadedList,
    id: &str,
    current: &str,
    wanted: &str,
    plan: &SignedDownloadPlan,
    _now: SystemTime,
    consent: Option<super::paid_models::PaidConsent>,
) -> InstallOutcome {
    if !super::paid_models::runtime_allowed(id, consent) {
        return outcome(
            id,
            Some(current.to_owned()),
            Some(wanted.to_owned()),
            false,
            super::paid_models::PI_CONSENT_REASON,
            super::paid_models::PI_CONSENT_MESSAGE.to_owned(),
            super::paid_models::PI_CONSENT_MESSAGE.to_owned(),
        );
    }
    let Some(spec) = plan.fetch_spec().map(super::setup_fetch::download_spec) else {
        return outcome(
            id,
            Some(current.to_owned()),
            Some(wanted.to_owned()),
            false,
            "no_download_plan",
            format!("{id} {wanted} has no authorized install source"),
            format!("{id} {wanted} 沒有已授權的安裝來源"),
        );
    };
    let request = FetchRequest {
        runtime_id: id,
        os: ports.inputs.os,
        arch: ports.inputs.arch,
        data_dir: ports.data_dir,
        deadline: ports.timeout,
        exclusion: super::setup_fetch::fetch_exclusion(ports.data_dir),
    };
    let http = ports.http.as_ref();
    #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
    let http = &super::setup_fetch::SignedFetchFixture(http);
    let placed = match fetch_planned(&spec, &request, http) {
        Ok(placed) => placed,
        Err(err) => {
            return outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                false,
                "fetch_failed",
                format!("{id} {wanted} fetch failed: {0}", err.reason.code()),
                format!("{id} {wanted} 獲取失敗：{0}", err.reason.code()),
            );
        }
    };
    let end = Instant::now() + ports.timeout;
    #[cfg(target_os = "linux")]
    {
        let checked = held_precheck(
            ports,
            list,
            id,
            &placed.executable,
            &plan.identity().executable_sha256,
            end,
            consent,
        );
        if !checked {
            return outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                false,
                "held_check_failed",
                format!("{id} {wanted} failed the held verification"),
                format!("{id} {wanted} 未能通過持有驗證"),
            );
        }
    }
    // Admission publishes only on success: until then the old entry keeps
    // serving running sessions, and the last good copy stays on disk.
    match admit_placed(ports, state, id, &placed.executable, wanted, consent) {
        Ok(result) if result.probed => {
            // The new version serves; the previous one stays as the last
            // good copy, and anything older leaves so the disk does not
            // grow a dir per update. Best-effort: leftovers are harmless.
            prune_old_copies(ports.data_dir, id, &[current, wanted]);
            let message = result
                .message
                .unwrap_or_else(|| format!("{id} updated to {wanted}"));
            let message_zh = result
                .message_zh
                .unwrap_or_else(|| format!("{id} 已更新到 {wanted}"));
            outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                true,
                "installed",
                message,
                message_zh,
            )
        }
        Ok(result) => {
            let reason = result.reason.unwrap_or_else(|| "admission refused".into());
            outcome(
                id,
                Some(current.to_owned()),
                Some(wanted.to_owned()),
                false,
                "admission_failed",
                format!("{id} {wanted} failed its check ({reason})"),
                format!("{id} {wanted} 未能通過檢查（{reason}）"),
            )
        }
        Err(err) => outcome(
            id,
            Some(current.to_owned()),
            Some(wanted.to_owned()),
            false,
            "admission_error",
            format!("{id} {wanted} admission error: {}", err.message),
            format!("{id} {wanted} 准入出錯：{}", err.message),
        ),
    }
}

/// Admit one placed binary through the same path as setup. The wanted
/// version travels with the call so admission refuses before it
/// publishes when the copy probes at anything else.
fn admit_placed(
    ports: &InstallPorts<'_>,
    state: &dyn StatePorts,
    id: &str,
    executable: &Path,
    wanted: &str,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<super::host_probe::HostProbeResult, WeftonError> {
    // The maintenance list step owns fetching. Admission re-verifies the
    // published signed list at the point of use, including any newer denies.
    let mut list = ports.inputs.clone();
    list.source = None;
    let admission = AdmissionPorts {
        expected_version: Some(wanted.to_owned()),
        isolated: ports.isolated.clone(),
        list,
        registry: ports.registry.clone(),
        manifests: None,
        data_dir_identity: ports.data_dir_identity.clone(),
        timeout: ports.timeout,
        windows_rules: cfg!(target_os = "windows"),
    };
    let argv = [
        "--runtime".to_owned(),
        id.to_owned(),
        "--runtime-binary".to_owned(),
        executable.to_string_lossy().into_owned(),
    ];
    let (report, _) = super::host_probe::run_admission_entry(
        &argv,
        &admission,
        state,
        ports.clock.as_ref(),
        ports.actor,
        None,
        consent,
    )?;
    report
        .results
        .into_iter()
        .find(|row| row.runtime == id)
        .ok_or_else(|| WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: format!("{id} admission produced no result"),
            details: Default::default(),
        })
}

/// Verify the fetched bytes from a held handle before admission: the
/// descriptor cannot be swapped mid-probe the way a path can.
#[cfg(target_os = "linux")]
fn held_precheck(
    ports: &InstallPorts<'_>,
    list: &LoadedList,
    id: &str,
    executable: &Path,
    expected_sha256: &str,
    end: Instant,
    consent: Option<super::paid_models::PaidConsent>,
) -> bool {
    if !super::paid_models::runtime_allowed(id, consent) {
        return false;
    }
    let admission = AdmissionPorts {
        expected_version: None,
        isolated: ports.isolated.clone(),
        list: ports.inputs.clone(),
        registry: ports.registry.clone(),
        manifests: None,
        data_dir_identity: ports.data_dir_identity.clone(),
        timeout: ports.timeout,
        windows_rules: false,
    };
    // The held launch uses the descriptor while the canonical path lets
    // the child check its signed sibling files inside the bundle.
    let Ok(pinned) = super::host_pin::pin_with_deadline(executable, end) else {
        return false;
    };
    pinned.hash() == expected_sha256
        && super::host_probe::probe_held_candidate(
            &admission,
            ports.clock.as_ref(),
            list,
            pinned,
            id,
            end,
            consent,
        )
        .is_ok_and(|result| result.candidate && result.protocol_compatible == Some(true))
}

/// Remove fetched version dirs except the kept ones (the new version
/// and the last good copy). Only real version dirs for this platform
/// are candidates; anything else is left alone. A folder a session still
/// runs from stays: the pruning tries the exclusive `.in-use` lock without
/// waiting, and a held shared lock keeps the folder for the next pass.
/// Read-only folders inside are made writable first; the folder is
/// wefton's own.
fn prune_old_copies(data_dir: &Path, id: &str, keep: &[&str]) {
    use wefton_process::in_use::ExclusiveProbe;
    let fetched = data_dir.join("runtimes").join("fetched");
    for (version, dir) in super::n01_setup::fetched_version_dirs(&fetched, id) {
        if keep.contains(&version.as_str()) {
            continue;
        }
        match wefton_process::in_use::try_exclusive(&dir) {
            ExclusiveProbe::InUse | ExclusiveProbe::Failed => {}
            ExclusiveProbe::Free(_guard) => {
                make_writable_recursive(&dir);
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
}

/// Make a wefton-owned tree writable so its removal cannot stop on
/// read-only folders inside. Links are never followed.
fn make_writable_recursive(root: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else {
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = root;
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_contracts::runtime_list::refresh::ListSource;
    use wefton_execution_ports::http::{HttpTransferRequest, HttpTransferResult};

    struct RefusedHttp;

    impl HttpPort for RefusedHttp {
        fn transfer_from_hosts(
            &self,
            _request: &HttpTransferRequest,
            _hosts: &[String],
            _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<HttpTransferResult, WeftonError> {
            panic!("install test must not touch the network");
        }
        fn transfer(
            &self,
            _request: &HttpTransferRequest,
        ) -> Result<HttpTransferResult, WeftonError> {
            panic!("install test must not touch the network");
        }
    }

    struct TestClock;

    impl ClockPort for TestClock {
        fn now(&self) -> SystemTime {
            SystemTime::now()
        }
        fn sleep(&self, ms: u64) {
            std::thread::sleep(Duration::from_millis(ms));
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "clock not reconciled in test".into(),
                details: Default::default(),
            })
        }
    }

    fn test_state(root: &Path) -> Arc<dyn StatePorts> {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        std::fs::create_dir_all(root.join("runtimes")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024 * 1024,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 1024 * 1024,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
        let creds = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
        Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ))
    }

    fn test_inputs() -> RuntimeListInputs {
        RuntimeListInputs::production(Arc::new(
            super::super::runtime_test_support::FakeFetch::default(),
        ))
    }

    fn entry_for(id: &str, version: &str, path: Option<&str>) -> ManifestEntry {
        ManifestEntry {
            id: id.into(),
            state: PluginState::Ready,
            path: path.map(str::to_owned),
            plugin_version: version.into(),
            digest: "digest".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: JsonValue::Object(Default::default()),
        }
    }

    fn check_for(id: &str, status: UpdateStatus) -> RuntimeUpdateCheck {
        RuntimeUpdateCheck {
            runtime_id: id.into(),
            status,
            admitted: None,
            reviewed: None,
            command: None,
            reason: None,
            message: String::new(),
            message_zh_tw: String::new(),
        }
    }

    fn ports<'a>(
        inputs: &'a RuntimeListInputs,
        data_dir: &'a Path,
        http: Arc<dyn HttpPort>,
        clock: Arc<dyn ClockPort>,
        dry_run: bool,
    ) -> InstallPorts<'a> {
        InstallPorts {
            inputs,
            data_dir,
            http,
            isolated: Arc::new(super::super::runtime_isolated::NoIsolatedLaunch),
            clock,
            registry: Vec::new(),
            actor: None,
            data_dir_identity: "test".into(),
            timeout: Duration::from_secs(5),
            dry_run,
        }
    }

    fn entry_with_source(
        id: &str,
        version: &str,
        path: Option<&str>,
        source: Option<&str>,
    ) -> ManifestEntry {
        let mut entry = entry_for(id, version, path);
        if let Some(source) = source {
            entry.manifest = JsonValue::Object(
                [(
                    "source_path".to_string(),
                    JsonValue::String(source.to_owned()),
                )]
                .into(),
            );
        }
        entry
    }

    #[test]
    fn second_look_notice_labels_the_timestamp_in_each_language() {
        let row = second_look_notice("xai.grok", "1", "2", Some(123));
        assert!(row.message.ends_with(" (first seen 123)"));
        assert!(row.message_zh.ends_with("（首次發現時間：123）"));
        assert!(!row.message_zh.contains("first seen"));
        let unknown = second_look_notice("xai.grok", "1", "2", None);
        assert!(!unknown.message_zh.contains("首次發現時間"));
    }

    #[test]
    fn owned_paths_are_exactly_the_fetched_tree() {
        let data = Path::new("/data");
        let owned = |path: Option<&str>| {
            wefton_owned(
                data,
                "openai.codex",
                &entry_for("openai.codex", "1.2.3", path),
            )
        };
        assert!(owned(Some(
            "/data/runtimes/fetched/openai.codex/1.2.3-linux-x64/codex"
        )));
        assert!(!owned(Some("/usr/bin/codex")));
        assert!(!owned(Some(
            "/data/runtimes/fetched/github.copilot/1.0.0-linux-x64/copilot"
        )));
        assert!(!owned(None));
        // A snapshot of our own fetch is ours, so the new version is
        // fetched; a snapshot of a user binary stays theirs.
        let snap = |source: Option<&str>| {
            wefton_owned(
                data,
                "openai.codex",
                &entry_with_source(
                    "openai.codex",
                    "1.2.3",
                    Some("/data/runtimes/snapshots/abc123/codex"),
                    source,
                ),
            )
        };
        assert!(snap(Some(
            "/data/runtimes/fetched/openai.codex/1.2.3-linux-x64/codex"
        )));
        assert!(!snap(Some("/usr/bin/codex")));
        assert!(!snap(None));
    }

    #[cfg(unix)]
    #[test]
    fn prune_old_copies_keeps_the_folder_a_session_runs_from() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let fetched = |version: &str| {
            let dir = root
                .path()
                .join("runtimes")
                .join("fetched")
                .join("openai.codex")
                .join(format!(
                    "{version}-{}-{}",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ));
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::write(dir.join("bin/codex"), b"x").unwrap();
            dir
        };
        let new = fetched("1.2.4");
        let old = fetched("1.2.3");
        // A nested read-only tree, as an archive can leave.
        let nested = old.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("file"), b"x").unwrap();
        std::fs::set_permissions(nested.join("file"), std::fs::Permissions::from_mode(0o400))
            .unwrap();
        std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o500)).unwrap();
        // A session running from the old copy holds the shared lock.
        let held = wefton_process::in_use::hold_shared(&old).expect("shared lock");
        prune_old_copies(root.path(), "openai.codex", &["1.2.4"]);
        assert!(old.exists(), "the copy in use stays for the next pass");
        assert!(new.exists(), "the kept copy stays");
        // Letting go frees the folder; the read-only tree goes with it.
        drop(held);
        prune_old_copies(root.path(), "openai.codex", &["1.2.4"]);
        assert!(!old.exists(), "the freed copy goes with its read-only tree");
        assert!(new.exists(), "the kept copy stays");
    }

    #[test]
    fn second_look_time_is_localized_for_the_matching_version() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let id = "xai.grok";
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let url = "https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64";
        let sri = "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";
        assert!(!sight_install_candidate(
            state.as_ref(),
            id,
            "2.0.25",
            url,
            9,
            sri,
            now
        ));
        let wait = |version, size| {
            awaiting_second_look(state.as_ref(), id, "2.0.24", version, url, size, sri)
        };
        let row = wait("2.0.25", 9);
        assert!(row.message.contains("first seen 100"));
        assert!(row.message_zh.contains("首次發現時間：100"));
        assert!(!row.message_zh.contains("first seen"));
        assert!(!wait("2.0.26", 9).message.contains("first seen"));
        assert!(!wait("2.0.25", 10).message.contains("first seen"));
    }

    #[test]
    fn current_and_dry_run_report_without_touching_anything() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let inputs = test_inputs();
        let http: Arc<dyn HttpPort> = Arc::new(RefusedHttp);
        let clock: Arc<dyn ClockPort> = Arc::new(TestClock);
        let list = LoadedList {
            merged: inputs.floor.clone(),
            source: ListSource::Floor,
            notice: None,
        };
        let now = SystemTime::now();
        let owned = root
            .path()
            .join("runtimes")
            .join("fetched")
            .join("openai.codex")
            .join("x");
        let entry = entry_for("openai.codex", "1.0.0", Some(owned.to_str().unwrap()));

        let dry = ports(&inputs, root.path(), http.clone(), clock.clone(), false);
        let row = check_for("openai.codex", UpdateStatus::Current);
        let out = install_one(&dry, state.as_ref(), &list, &entry, Some(&row), now, None);
        assert_eq!(out.reason, "no_update");
        assert!(!out.installed);

        let dry = ports(&inputs, root.path(), http, clock, true);
        let row = check_for(
            "openai.codex",
            UpdateStatus::UpdateAvailable {
                admitted: "1.0.0".into(),
                reviewed: "1.1.0".into(),
            },
        );
        let out = install_one(&dry, state.as_ref(), &list, &entry, Some(&row), now, None);
        assert_eq!(out.reason, "dry_run");
        assert_eq!(out.to.as_deref(), Some("1.1.0"));
        assert!(!out.installed);
    }

    #[test]
    fn downgrade_is_refused_before_any_authority_or_network() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let inputs = test_inputs();
        let http: Arc<dyn HttpPort> = Arc::new(RefusedHttp);
        let clock: Arc<dyn ClockPort> = Arc::new(TestClock);
        let list = LoadedList {
            merged: inputs.floor.clone(),
            source: ListSource::Floor,
            notice: None,
        };
        let live = ports(&inputs, root.path(), http, clock, false);
        let out = install_wefton_owned(
            &live,
            state.as_ref(),
            &list,
            &entry_with_source("openai.codex", "1.1.0", None, None),
            "1.0.0",
            SystemTime::now(),
            None,
        );
        assert_eq!(out.reason, "downgrade_refused");
        assert!(!out.installed);
    }

    #[test]
    fn install_waits_when_the_stored_list_cannot_authorize() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let inputs = test_inputs();
        let http: Arc<dyn HttpPort> = Arc::new(RefusedHttp);
        let clock: Arc<dyn ClockPort> = Arc::new(TestClock);
        let list = LoadedList {
            merged: inputs.floor.clone(),
            source: ListSource::Floor,
            notice: None,
        };
        let live = ports(&inputs, root.path(), http, clock, false);
        // No stored envelope in this state: the authority is missing and
        // the runtime waits instead of fetching from anywhere else.
        let out = install_wefton_owned(
            &live,
            state.as_ref(),
            &list,
            &entry_with_source("openai.codex", "1.0.0", None, None),
            "1.1.0",
            SystemTime::now(),
            None,
        );
        assert_eq!(out.reason, "list_not_authorizing");
        assert!(!out.installed);
    }

    #[test]
    fn prune_keeps_only_the_new_and_last_good_copies() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let id_dir = data.join("runtimes").join("fetched").join("pi.pi");
        for version in ["0.7.0", "0.8.0", "0.9.0"] {
            let dir = id_dir.join(format!(
                "{version}-{}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("pi"), b"fake").unwrap();
        }
        prune_old_copies(data, "pi.pi", &["0.8.0", "0.9.0"]);
        let left: Vec<String> = std::fs::read_dir(&id_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|name| name.starts_with("0.8.0-")));
        assert!(left.iter().any(|name| name.starts_with("0.9.0-")));
    }

    #[test]
    fn named_and_previously_discovered_paths_are_report_only() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let inputs = test_inputs();
        let list = LoadedList {
            merged: inputs.floor.clone(),
            source: ListSource::Floor,
            notice: None,
        };
        let snapshot = root.path().join("runtimes/snapshots/demo/codex");
        for entry in [
            entry_for("openai.codex", "1.0.0", Some("/usr/bin/codex")),
            entry_with_source(
                "openai.codex",
                "1.0.0",
                snapshot.to_str(),
                Some("/usr/bin/codex"),
            ),
            entry_for("openai.codex", "1.0.0", snapshot.to_str()),
        ] {
            for dry_run in [true, false] {
                let ports = ports(
                    &inputs,
                    root.path(),
                    Arc::new(RefusedHttp),
                    Arc::new(TestClock),
                    dry_run,
                );
                let rows = install_updates_for(
                    &ports,
                    state.as_ref(),
                    &list,
                    wefton_artifacts::native_release::acquire::fetch::embedded_table_text(),
                    std::slice::from_ref(&entry),
                    SystemTime::now(),
                    None,
                );
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].reason, "named_path");
                assert!(!rows[0].installed);
                assert!(rows[0].to.is_none());
            }
        }
    }
}
