fn list_error(reason: &'static str, detail: &str) -> WeftonError {
    let (en, zh) = list_notice_text(reason, ListSource::Rejected);
    let detail = public_detail(detail);
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} ({detail}) / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn decide(
    inputs: &RuntimeListInputs,
    trusted: &TrustedList,
    fetched: Fetched,
    now: std::time::SystemTime,
    new_admission: bool,
) -> RefreshOutcome {
    decide_with_embedded(
        &inputs.floor,
        &inputs.list_keys,
        fetched,
        now,
        new_admission,
        PreviousList {
            envelope: trusted.envelope.as_deref(),
            sequence: trusted.sequence,
            transactional: trusted.version.is_some(),
        },
        inputs.fetch.embedded_envelope(),
    )
}

fn merge_outcome(inputs: &RuntimeListInputs, outcome: &RefreshOutcome) -> LoadedList {
    merge_loaded(inputs, outcome)
}

/// Merge the refresh outcome over the floor for every loader. Rows the
/// merge skipped as below the floor are named in the notice detail, so
/// the log line names them; a Rejected outcome offers nothing.
fn merge_loaded(inputs: &RuntimeListInputs, outcome: &RefreshOutcome) -> LoadedList {
    let (mut merged, skipped) = merge_reported(&inputs.floor, outcome.document.as_ref());
    if outcome.source == ListSource::Rejected {
        merged.clis.clear();
    }
    let mut notice = outcome.notice.clone();
    if !skipped.is_empty() && outcome.source != ListSource::Rejected {
        let detail = skipped_detail(&skipped);
        notice = Some(match notice {
            Some((reason, prev)) => (reason, format!("{prev}; {detail}")),
            None => (LIST_BELOW_FLOOR, detail),
        });
    }
    LoadedList {
        merged,
        source: outcome.source,
        notice,
    }
}

/// One name per skipped row for the log: at most 8 rows, then a count.
/// Names come from a verified envelope but are still scrubbed to a
/// safe alphabet, since the line prints them to people.
fn skipped_detail(skipped: &[String]) -> String {
    const NAMED: usize = 8;
    let clean = |name: &str| {
        name.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
            .take(128)
            .collect::<String>()
    };
    let names: Vec<String> = skipped.iter().take(NAMED).map(|name| clean(name)).collect();
    let mut detail = format!("below-floor rows not taken: {}", names.join(", "));
    let rest = skipped.len().saturating_sub(NAMED);
    if rest > 0 {
        detail.push_str(&format!(", and {rest} more"));
    }
    detail
}

fn publish_verified(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    trusted: TrustedList,
    outcome: &mut RefreshOutcome,
    now: std::time::SystemTime,
    explicit: bool,
) -> Result<(), WeftonError> {
    let Some(bytes) = outcome.write.take() else {
        return Ok(());
    };
    let Some(document) = &outcome.document else {
        return Ok(());
    };
    if trusted.publish(state, bytes, document.sequence).is_ok() {
        return Ok(());
    }
    const DETAIL: &str = "the verified list could not be committed";
    if explicit {
        return Err(list_error(LIST_REJECTED, DETAIL));
    }
    let trusted = TrustedList::read(state).map_err(|_| list_error(LIST_REJECTED, DETAIL))?;
    *outcome = decide(inputs, &trusted, Fetched::NoSource, now, false);
    outcome.notice = Some((LIST_REJECTED, DETAIL.into()));
    Ok(())
}

fn load(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    fetched: Fetched,
    explicit: bool,
) -> Result<LoadedList, WeftonError> {
    // Only a real fetch attempt counts as a look: cached and explicit-file
    // loads teach nothing new about the source.
    let attempted = matches!(fetched, Fetched::Bytes(_) | Fetched::Failed(_));
    let trusted = TrustedList::read(state)
        .map_err(|_| list_error(LIST_REJECTED, "the stored list is unreadable"))?;
    let mut outcome = decide(inputs, &trusted, fetched, now, false);
    if explicit && outcome.source != ListSource::Fetched && !outcome.replayed {
        let (reason, detail) = outcome.notice.as_ref().map_or(
            (LIST_REJECTED, "the list could not be verified"),
            |(reason, detail)| (*reason, detail.as_str()),
        );
        return Err(list_error(reason, detail));
    }
    publish_verified(inputs, state, trusted, &mut outcome, now, explicit)?;
    let loaded = merge_outcome(inputs, &outcome);
    if attempted {
        let sequence = (loaded.source == ListSource::Fetched).then_some(loaded.merged.sequence);
        super::list_look::record_fetch_outcome(state, now, sequence);
    }
    Ok(loaded)
}

fn load_readonly(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    fetched: Fetched,
    explicit: bool,
) -> Result<LoadedList, WeftonError> {
    let trusted = TrustedList::read_snapshot(state)
        .map_err(|_| list_error(LIST_REJECTED, "the stored list is unreadable"))?;
    let outcome = decide(inputs, &trusted, fetched, now, false);
    if explicit && outcome.source != ListSource::Fetched && !outcome.replayed {
        let (reason, detail) = outcome.notice.as_ref().map_or(
            (LIST_REJECTED, "the list could not be verified"),
            |(reason, detail)| (*reason, detail.as_str()),
        );
        return Err(list_error(reason, detail));
    }
    Ok(merge_outcome(inputs, &outcome))
}

fn fetch_source(inputs: &RuntimeListInputs) -> Fetched {
    match &inputs.source {
        None => Fetched::NoSource,
        Some(url) => {
            // One address, asked once: no fallback to an older form.
            let read = inputs.fetch.fetch(url, MAX_LIST_BYTES);
            read.map_or_else(Fetched::Failed, Fetched::Bytes)
        }
    }
}

fn rejected_list(inputs: &RuntimeListInputs) -> LoadedList {
    let mut merged = inputs.floor.clone();
    merged.clis.clear();
    LoadedList {
        merged,
        source: ListSource::Rejected,
        notice: Some((
            LIST_REJECTED,
            "the trusted list could not be read or committed".into(),
        )),
    }
}

pub(crate) fn refresh_list_at(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
) -> LoadedList {
    load(inputs, state, now, fetch_source(inputs), false).unwrap_or_else(|_| rejected_list(inputs))
}

pub(crate) fn refresh_list_at_readonly(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
) -> LoadedList {
    load_readonly(inputs, state, now, fetch_source(inputs), false)
        .unwrap_or_else(|_| rejected_list(inputs))
}

fn read_explicit_bytes(path: &Path, end: Instant) -> Result<Vec<u8>, FileReadError> {
    if super::host_pin::path_has_reparse(path) {
        return Err(FileReadError::Reparse);
    }
    read_list_file(path, MAX_LIST_BYTES, end)
}

fn explicit_refusal(error: FileReadError) -> WeftonError {
    let mut failure = list_error(LIST_REJECTED, error.detail());
    if matches!(error, FileReadError::Oversized) {
        failure.code = ErrorCode::LimitExceeded;
    }
    failure
}

pub(crate) fn load_explicit_list(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    path: &Path,
) -> Result<LoadedList, WeftonError> {
    let bytes =
        read_explicit_bytes(path, Instant::now() + FETCH_BUDGET).map_err(explicit_refusal)?;
    load(inputs, state, now, Fetched::Explicit(bytes), true)
}

pub(crate) fn load_explicit_list_readonly(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    path: &Path,
    end: Instant,
) -> Result<LoadedList, WeftonError> {
    let bytes = match read_explicit_bytes(path, end) {
        Ok(bytes) => bytes,
        Err(FileReadError::Expired) => return Err(timeout_error()),
        Err(error) => return Err(explicit_refusal(error)),
    };
    load_readonly(inputs, state, now, Fetched::Explicit(bytes), true)
}

struct DiskPrevious {
    envelope: Option<Vec<u8>>,
    sequence: Option<u64>,
    transactional: bool,
}

enum PreviousError {
    Busy,
    Unreadable,
    Expired,
}

fn timeout_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "The candidate probe exceeded its deadline. / 候選探查已超過時限。".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String(wefton_contracts::runtime_list::VERSION_TIMEOUT.to_owned()),
        )]),
    }
}

fn read_previous_file(
    path: &Path,
    max_bytes: u64,
    end: Instant,
) -> Result<Option<Vec<u8>>, PreviousError> {
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => return Err(PreviousError::Unreadable),
        Ok(meta) if !meta.is_file() => return Err(PreviousError::Unreadable),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(PreviousError::Unreadable),
    }
    match read_list_file(path, max_bytes, end) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(FileReadError::Expired) => Err(PreviousError::Expired),
        Err(_) => Err(PreviousError::Unreadable),
    }
}

fn previous_from_disk(
    data_dir: &Path,
    end: Instant,
    quiet: bool,
) -> Result<DiskPrevious, PreviousError> {
    use wefton_storage::st_store::sqlite_snapshot::{quiet_snapshot_record_at, snapshot_record_at};
    let read = if quiet {
        quiet_snapshot_record_at
    } else {
        snapshot_record_at
    };
    match read(data_dir, COLLECTION, CURRENT, end) {
        Ok(Some(mut row)) => {
            let Some(JsonValue::String(envelope)) = row.fields.remove("envelope") else {
                return Err(PreviousError::Unreadable);
            };
            if envelope.len() as u64 > MAX_LIST_BYTES {
                return Err(PreviousError::Unreadable);
            }
            let sequence = match row.fields.get("sequence") {
                Some(JsonValue::String(value)) => value.parse::<u64>().ok(),
                _ => None,
            };
            let Some(sequence) = sequence else {
                return Err(PreviousError::Unreadable);
            };
            return Ok(DiskPrevious {
                envelope: Some(envelope.into_bytes()),
                sequence: Some(sequence),
                transactional: true,
            });
        }
        Ok(None) => {}
        Err(error)
            if matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "snapshot_deadline_expired"
            ) =>
        {
            return Err(PreviousError::Expired);
        }
        Err(error)
            if matches!(error.details.get("reason"),
            Some(JsonValue::String(s)) if matches!(s.as_str(),"snapshot_wal_active"|"snapshot_changed_during_read"|"snapshot_journal_active")) =>
        {
            return Err(PreviousError::Busy);
        }
        Err(_) => return Err(PreviousError::Unreadable),
    }
    let runtimes = data_dir.join("runtimes");
    let envelope = read_previous_file(&runtimes.join("runtime-list.json"), MAX_LIST_BYTES, end)?;
    let sequence = match read_previous_file(&runtimes.join("runtime-list.seq"), 4096, end)? {
        Some(bytes) => match std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
        {
            Some(value) => Some(value),
            None => return Err(PreviousError::Unreadable),
        },
        None => None,
    };
    Ok(DiskPrevious {
        envelope,
        sequence,
        transactional: false,
    })
}

/// Read the same evidence as status without opening a writable store or
/// contacting the configured source. An unreadable watermark fails closed.
pub(crate) fn update_snapshot(inputs: &RuntimeListInputs, data_dir: &Path) -> LoadedList {
    let trusted = previous_from_disk(data_dir, Instant::now() + FETCH_BUDGET, true);
    let previous = match trusted {
        Ok(previous) => previous,
        Err(PreviousError::Busy) => {
            let mut list = rejected_list(inputs);
            list.notice = Some(("runtime_list_busy", "database snapshot is busy".into()));
            return list;
        }
        Err(_) => return rejected_list(inputs),
    };
    let outcome = decide_with_embedded(
        &inputs.floor,
        &inputs.list_keys,
        Fetched::NoSource,
        std::time::SystemTime::now(),
        false,
        PreviousList {
            envelope: previous.envelope.as_deref(),
            sequence: previous.sequence,
            transactional: previous.transactional,
        },
        inputs.fetch.embedded_envelope(),
    );
    merge_outcome(inputs, &outcome)
}

/// Load the trusted list for a new trust decision.
pub(crate) fn load_trusted_list_from_disk(
    inputs: &RuntimeListInputs,
    data_dir: &Path,
    now: std::time::SystemTime,
    explicit: Option<&Path>,
    end: Instant,
) -> Result<LoadedList, WeftonError> {
    let previous = match previous_from_disk(data_dir, end, false) {
        Ok(previous) => previous,
        Err(PreviousError::Expired) => return Err(timeout_error()),
        Err(PreviousError::Unreadable | PreviousError::Busy) => return Ok(rejected_list(inputs)),
    };
    let fetched = match explicit {
        Some(path) => match read_explicit_bytes(path, end) {
            Ok(bytes) => Fetched::Explicit(bytes),
            Err(FileReadError::Expired) => return Err(timeout_error()),
            Err(error) => return Err(explicit_refusal(error)),
        },
        None => Fetched::NoSource,
    };
    let trusted = TrustedList {
        version: previous.transactional.then_some(0),
        envelope: previous.envelope,
        sequence: previous.sequence,
    };
    let outcome = decide(inputs, &trusted, fetched, now, true);
    if explicit.is_some() && outcome.source != ListSource::Fetched && !outcome.replayed {
        let (reason, detail) = outcome.notice.as_ref().map_or(
            (LIST_REJECTED, "the list could not be verified"),
            |(reason, detail)| (*reason, detail.as_str()),
        );
        return Err(list_error(reason, detail));
    }
    Ok(merge_loaded(inputs, &outcome))
}

/// Explicit installation can use the ordinary transactional reader,
/// including a live WAL. Never contact a remote source for this preflight.
pub(crate) fn install_snapshot(inputs: &RuntimeListInputs, state: &dyn StatePorts) -> LoadedList {
    local_list(
        inputs,
        TrustedList::read(state),
        std::time::SystemTime::now(),
    )
}

pub(crate) fn cached_list(
    inputs: &RuntimeListInputs,
    state: &dyn StatePorts,
    now: std::time::SystemTime,
) -> Result<ListDocument, Refusal> {
    let report = local_list(inputs, TrustedList::read(state), now);
    if report.source == ListSource::Rejected {
        return Err(Refusal::new(LAUNCH_UNVERIFIED, "runtime_list"));
    }
    Ok(report.merged)
}

pub(crate) fn list_status(data_dir: &Path) -> serde_json::Value {
    list_status_for(data_dir, false)
}

pub(crate) fn list_status_for(data_dir: &Path, doctor: bool) -> serde_json::Value {
    let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
    let now = std::time::SystemTime::now();
    let mut release = serde_json::json!({});
    let trusted = if data_dir.is_dir() {
        wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir).and_then(|fs| {
            let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
            let store = wefton_storage::st_store::open_pinned_file_store(
                &pin,
                wefton_storage::st_store::FileStoreOptions {
                    dir: data_dir.to_path_buf(),
                    lock_timeout: Duration::from_secs(10),
                    max_cache_bytes: 0,
                },
            );
            super::client_notice::add_checked_release(&mut release, &store);
            if doctor {
                super::client_notice::add_check_diagnostic(&mut release, &store);
            }
            TrustedList::read_from(&store, &fs)
        })
    } else {
        Ok(TrustedList {
            version: None,
            envelope: None,
            sequence: None,
        })
    };
    let mut value = local_list(&inputs, trusted, now).json(now);
    if let Some(rows) = release["client"].as_array() {
        if !value["client"].is_array() {
            value["client"] = serde_json::json!([]);
        }
        if let Some(client) = value["client"].as_array_mut() {
            client.extend(rows.iter().cloned());
        }
    }
    if let Some(check) = release.get("releaseCheck") {
        value["releaseCheck"] = check.clone();
    }
    value
}

fn local_list(
    inputs: &RuntimeListInputs,
    trusted: Result<TrustedList, WeftonError>,
    now: std::time::SystemTime,
) -> LoadedList {
    let Ok(trusted) = trusted else {
        return rejected_list(inputs);
    };
    let outcome = decide(inputs, &trusted, Fetched::NoSource, now, false);
    merge_loaded(inputs, &outcome)
}

#[cfg(test)]
pub(crate) fn refresh_list(inputs: &RuntimeListInputs, state: &dyn StatePorts) -> LoadedList {
    refresh_list_at(inputs, state, std::time::SystemTime::now())
}

pub(crate) fn check_launch_minimum(
    state: &dyn StatePorts,
    runtime: &str,
    version: &str,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
    let list = cached_list(&inputs, state, now)
        .map_err(|_| list_error(LIST_REJECTED, "the launch list cannot be verified"))?;
    if let Some(block) = list.block(runtime)
        && let Err(refusal) = block.check_minimum(version)
    {
        let (en, zh) = reason_text(
            refusal.reason,
            &TextArgs {
                runtime_id: runtime,
                version,
                min_version: &block.min_version,
                ..Default::default()
            },
        )
        .unwrap_or_default();
        return Err(WeftonError {
            code: ErrorCode::PluginNotReady,
            message: format!("{en} / {zh}"),
            details: BTreeMap::from([
                ("reason".into(), JsonValue::String(refusal.reason.into())),
                ("field".into(), JsonValue::String(refusal.field)),
            ]),
        });
    }
    Ok(())
}

pub(crate) struct NoFetch;

impl RuntimeFetchPort for NoFetch {
    fn fetch(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
        Err("launch does not fetch".into())
    }
}

pub(crate) struct MaintenanceListRefresh {
    inputs: RuntimeListInputs,
    state: Arc<dyn StatePorts>,
}

impl MaintenanceListRefresh {
    pub(crate) fn new(inputs: RuntimeListInputs, state: Arc<dyn StatePorts>) -> Self {
        Self { inputs, state }
    }

    pub(crate) fn refresh_at(
        &self,
        now: std::time::SystemTime,
    ) -> Option<wefton_maintenance::ops_maintenance::MaintenanceWarning> {
        if (self.inputs.source.is_none() && self.inputs.fetch.embedded_envelope().is_none())
            || !super::list_look::opportunistic_look_due(self.state.as_ref(), now)
        {
            return None;
        }
        let loaded = refresh_list_at(&self.inputs, self.state.as_ref(), now);
        maintenance_list_warning(&loaded, now)
    }
}

impl wefton_maintenance::ops_maintenance::RuntimeListRefresh for MaintenanceListRefresh {
    fn refresh(&self, _: &Path) -> Option<wefton_maintenance::ops_maintenance::MaintenanceWarning> {
        self.refresh_at(std::time::SystemTime::now())
    }
}

pub(crate) fn maintenance_list_warning(
    loaded: &LoadedList,
    now: std::time::SystemTime,
) -> Option<wefton_maintenance::ops_maintenance::MaintenanceWarning> {
    if let Some(expiry) = loaded.expiry(now) {
        let (en, zh) = expiry.messages();
        return Some(wefton_maintenance::ops_maintenance::MaintenanceWarning {
            step: "runtime_list".into(),
            code: expiry.reason.into(),
            reason: Some(expiry.reason.into()),
            message: format!("{en} / {zh}"),
        });
    }
    let (reason, _) = loaded.notice.as_ref()?;
    Some(wefton_maintenance::ops_maintenance::MaintenanceWarning {
        step: "runtime_list".into(),
        code: (*reason).into(),
        reason: Some((*reason).into()),
        message: loaded.line("maintenance"),
    })
}

#[cfg(target_os = "linux")]
pub fn machine_id() -> Option<String> {
    let value = std::fs::read_to_string("/etc/machine-id").ok()?;
    let id = value.trim();
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && !id.bytes().all(|b| b == b'0'))
        .then(|| id.to_ascii_lowercase())
}
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn machine_id() -> Option<String> {
    use std::ffi::c_void;
    use std::mem::size_of_val;

    const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002_u32 as i32 as isize as *mut c_void;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;
    const RRF_NOEXPAND: u32 = 0x1000_0000;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            value_type: *mut u32,
            data: *mut c_void,
            data_bytes: *mut u32,
        ) -> i32;
    }

    let subkey: Vec<u16> = r"SOFTWARE\Microsoft\Cryptography"
        .encode_utf16()
        .chain([0])
        .collect();
    let value: Vec<u16> = "MachineGuid".encode_utf16().chain([0]).collect();
    let mut guid = [0_u16; 37];
    let mut bytes = size_of_val(&guid) as u32;
    // SAFETY: Both names are NUL-terminated and the output buffer holds `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY | RRF_NOEXPAND,
            std::ptr::null_mut(),
            guid.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes as usize != size_of_val(&guid) || guid[36] != 0 {
        return None;
    }
    let id = String::from_utf16(&guid[..36]).ok()?;
    let valid = id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
        && id
            .bytes()
            .any(|byte| byte.is_ascii_hexdigit() && byte != b'0');
    valid.then(|| id.to_ascii_lowercase())
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn machine_id() -> Option<String> {
    None
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::app_entry::runtime_launch::{CODEX_RUNTIME_ID, resolve_admitted};
    use crate::app_entry::startup_probe::hash_reader;
    use wefton_contracts::runtime_list::LAUNCH_UNVERIFIED;
    use wefton_contracts::runtime_list::admissions::{
        LocalAdmission, LocalKind, VendorEvidence, render_admissions,
    };
    use wefton_contracts::runtime_list::resolve::AdmissionKind;

    #[test]
    fn windows_local_admission_uses_production_machine_identity() {
        let data = tempfile::tempdir().unwrap();
        let data_dir_identity = data.path().to_str().unwrap();
        let runtimes = data.path().join("runtimes");
        let executable = runtimes.join("codex/bin/codex.exe");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
        let digest = hash_reader(&mut std::fs::File::open(&executable).unwrap()).unwrap();
        let version = "0.171.0";
        std::fs::write(
            runtimes.join("registry.json"),
            serde_json::json!({
                "version": 1,
                "runtimes": [{
                    "id": CODEX_RUNTIME_ID, "state": "READY", "path": executable,
                    "plugin_version": version, "digest": digest,
                }],
            })
            .to_string(),
        )
        .unwrap();

        let mut record = LocalAdmission {
            runtime_id: CODEX_RUNTIME_ID.into(),
            version: version.into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            admission: LocalKind::LocalVerified,
            executable_sha256: digest.clone(),
            helpers: Vec::new(),
            protocol_id: "openai.codex.app-server.v2".into(),
            contract_digest: "c".repeat(64),
            vendor_evidence: Some(VendorEvidence {
                kind: "npm-registry-signature".into(),
                package: "@openai/codex".into(),
                npm_platform_version: format!("{version}-win32-x64"),
                integrity: "sha512-fixture".into(),
                keyid: "fixture".into(),
                signature: "fixture".into(),
            }),
            data_dir_identity: data_dir_identity.into(),
            machine_id: machine_id(),
            actor: "human:test".into(),
            confirmed_warning: None,
            snapshot: None,
            admitted_at: "2026-01-01T00:00:00Z".into(),
        };
        let state = crate::win_check::win_admission_state(data.path()).unwrap();
        let inputs = RuntimeListInputs::production(Arc::new(NoFetch));
        let resolve = |record: &LocalAdmission| {
            std::fs::write(
                runtimes.join("local-admissions.json"),
                render_admissions(std::slice::from_ref(record)),
            )
            .unwrap();
            resolve_admitted(
                state.as_ref(),
                data_dir_identity,
                &inputs,
                CODEX_RUNTIME_ID,
                std::time::SystemTime::now(),
            )
        };
        let identity =
            resolve(&record).expect("the production resolver admits this machine's record");
        assert_eq!(identity.admission, AdmissionKind::LocalVerified);
        assert_eq!(identity.version, version);
        assert_eq!(identity.executable_sha256, digest);
        assert_eq!(identity.executable_relpath, "bin/codex.exe");
        record.machine_id = Some("00000000-0000-0000-0000-000000000000".into());
        let refusal = resolve(&record).unwrap_err();
        assert_eq!(
            (refusal.reason, refusal.field.as_str()),
            (LAUNCH_UNVERIFIED, "binary_hash")
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    struct RefusedFetch;

    impl wefton_execution_ports::http::HttpPort for RefusedFetch {
        fn transfer_from_hosts(
            &self,
            _: &wefton_execution_ports::http::HttpTransferRequest,
            _: &[String],
            _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            Err(wefton_foundation::core_error::WeftonError {
                code: ErrorCode::IoError,
                message: "refused".into(),
                details: Default::default(),
            })
        }

        fn transfer(
            &self,
            request: &wefton_execution_ports::http::HttpTransferRequest,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            assert!(request.declared_redirect_host.is_none());
            Err(wefton_foundation::core_error::WeftonError {
                code: ErrorCode::IoError,
                message: "refused".into(),
                details: Default::default(),
            })
        }
    }

    #[test]
    fn live_list_fetch_declares_no_redirect() {
        use wefton_contracts::runtime_list::DEFAULT_LIST_URL;
        assert_eq!(
            DEFAULT_LIST_URL,
            "https://raw.githubusercontent.com/alieuidsh/wefton/runtime-list/v1/runtime-list.json"
        );
        let root = tempfile::tempdir().unwrap();
        let fetch = HostFetch::new(Arc::new(RefusedFetch), root.path().join("stage"));
        assert_eq!(
            fetch.fetch(DEFAULT_LIST_URL, 1024).unwrap_err(),
            "the list transfer failed"
        );
    }

    #[test]
    fn the_one_address_is_asked_once_whatever_the_answer() {
        use wefton_contracts::runtime_list::DEFAULT_LIST_URL;
        struct Served {
            answer: &'static str,
            asked: std::sync::Mutex<Vec<String>>,
        }
        impl RuntimeFetchPort for Served {
            fn fetch(&self, url: &str, _: u64) -> Result<Vec<u8>, String> {
                self.asked.lock().unwrap().push(url.into());
                Err(self.answer.into())
            }
        }
        for (source, answer) in [
            (DEFAULT_LIST_URL, LIST_NOT_THERE),
            (DEFAULT_LIST_URL, "the list transfer failed"),
            ("https://example.test/list", LIST_NOT_THERE),
        ] {
            let served = Arc::new(Served {
                answer,
                asked: Default::default(),
            });
            let mut inputs = RuntimeListInputs::production(served.clone());
            inputs.source = Some(source.into());
            let fetched = fetch_source(&inputs);
            assert_eq!(
                served.asked.lock().unwrap().as_slice(),
                &[source.to_owned()],
                "{source} {answer}"
            );
            assert_eq!(fetched, Fetched::Failed(answer.into()));
        }
    }

    #[test]
    fn an_error_page_is_told_apart_from_a_broken_line() {
        struct Answers(&'static str);
        impl wefton_execution_ports::http::HttpPort for Answers {
            fn transfer_from_hosts(
                &self,
                request: &wefton_execution_ports::http::HttpTransferRequest,
                _: &[String],
                _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
            ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
                self.transfer(request)
            }
            fn transfer(
                &self,
                _: &wefton_execution_ports::http::HttpTransferRequest,
            ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
                Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "refused".into(),
                    details: [("reason".into(), JsonValue::String(self.0.into()))].into(),
                })
            }
        }
        let root = tempfile::tempdir().unwrap();
        for (reason, detail) in [
            ("release_unavailable", LIST_NOT_THERE),
            ("http_transport_failed", "the list transfer failed"),
        ] {
            let fetch = HostFetch::new(Arc::new(Answers(reason)), root.path().join("stage"));
            assert_eq!(
                fetch.fetch("https://example.test/list", 1024).unwrap_err(),
                detail
            );
        }
    }

    #[test]
    fn public_list_failures_are_specific_and_do_not_echo_input() {
        for detail in [
            "list sequence must increase",
            "fetched runtime list expired",
        ] {
            let public = public_detail(detail);
            assert!(public.starts_with(detail) && !public.is_ascii());
        }
        assert_eq!(
            public_detail("Invalid DSSE signature / untrusted"),
            "runtime list verification failed"
        );
    }

    #[test]
    fn fetch_never_recreates_a_removed_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root).unwrap();
        let fetch = HostFetch::new(Arc::new(RefusedFetch), root.join("runtimes")).with_pin(&pin);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(fetch.fetch("https://example.test/list", 1024).is_err());
        assert!(
            !root.exists(),
            "HostFetch::fetch must not recreate removed data root"
        );
    }

    #[test]
    fn d15_runtime_stage_dir_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("runtimes").join("stage");
        let fetch = HostFetch::new(Arc::new(RefusedFetch), stage.clone());
        assert!(fetch.fetch("https://example.test/list", 1024).is_err());
        assert_eq!(
            std::fs::metadata(&stage).unwrap().permissions().mode() & 0o7777,
            0o700
        );
    }

    fn look_state(root: &std::path::Path) -> Arc<dyn wefton_state_ports::store::StatePorts> {
        use std::time::Duration;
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

    fn look_failures(root: &std::path::Path) -> Option<u32> {
        let raw = std::fs::read(root.join("runtimes").join("runtime-look.json")).ok()?;
        let file = wefton_contracts::runtime_list::look::parse_look_file(&raw)?;
        file.look.map(|look| look.failures)
    }

    #[test]
    fn failed_fetch_backs_the_look_clock_off() {
        let root = tempfile::tempdir().unwrap();
        let state = look_state(root.path());
        let inputs = RuntimeListInputs::production(Arc::new(HostFetch::new(
            Arc::new(RefusedFetch),
            root.path().join("runtimes"),
        )));
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let loaded = load(
            &inputs,
            state.as_ref(),
            now,
            Fetched::Failed("down".into()),
            false,
        )
        .unwrap();
        assert_ne!(loaded.source, ListSource::Fetched);
        assert_eq!(look_failures(root.path()), Some(1));
    }

    #[test]
    fn unverifiable_bytes_do_not_count_as_a_look() {
        let root = tempfile::tempdir().unwrap();
        let state = look_state(root.path());
        let inputs = RuntimeListInputs::production(Arc::new(HostFetch::new(
            Arc::new(RefusedFetch),
            root.path().join("runtimes"),
        )));
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let loaded = load(
            &inputs,
            state.as_ref(),
            now,
            Fetched::Bytes(b"{broken".to_vec()),
            false,
        )
        .unwrap();
        assert_ne!(loaded.source, ListSource::Fetched);
        assert_eq!(look_failures(root.path()), Some(1));
    }

    #[test]
    fn cached_load_is_not_a_look() {
        let root = tempfile::tempdir().unwrap();
        let state = look_state(root.path());
        let inputs = RuntimeListInputs::production(Arc::new(HostFetch::new(
            Arc::new(RefusedFetch),
            root.path().join("runtimes"),
        )));
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        load(&inputs, state.as_ref(), now, Fetched::NoSource, false).unwrap();
        assert!(
            std::fs::read(root.path().join("runtimes").join("runtime-look.json")).is_err(),
            "a cached load must not write the look file"
        );
    }
}
