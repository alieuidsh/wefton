use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::runtime_list::document::ListDocument;
use wefton_contracts::runtime_list::merge::merge_reported;
use wefton_contracts::runtime_list::refresh::{
    Fetched, ListSource, PreviousList, RefreshOutcome, VerifiedDownloadList, decide_with_embedded,
    seconds_remaining,
};
use wefton_contracts::runtime_list::resolve::Refusal;
use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
use wefton_contracts::runtime_list::verify::{
    ListKey, NpmKey, production_list_keys, production_npm_keys,
};
use wefton_contracts::runtime_list::{
    LAUNCH_UNVERIFIED, LIST_BELOW_FLOOR, LIST_EXPIRED, LIST_EXPIRING, LIST_NOT_THERE, LIST_OFFLINE,
    LIST_OK, LIST_REJECTED, LIST_WARNING_DAYS, production_floor,
};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_plugins::registry::n01_runtime_list_store::read_cache_and_sequence;
use wefton_state_ports::audit::sanitize_audit_event;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemPort};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StatePorts, StorePort, StoredRecord,
};

pub(crate) const LIST_URL_ENV: &str = "WEFTON_RUNTIME_LIST_URL";
pub(crate) use wefton_contracts::runtime_list::MAX_LIST_BYTES;

pub trait RuntimeFetchPort: Send + Sync {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String>;

    fn fetch_with_cached_list(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        self.fetch(url, max_bytes)
    }

    fn embedded_envelope(&self) -> Option<&[u8]> {
        None
    }
}

struct ReleaseListFetch {
    host: Arc<dyn RuntimeFetchPort>,
    embedded: Option<Arc<[u8]>>,
}

impl RuntimeFetchPort for ReleaseListFetch {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        self.host.fetch(url, max_bytes)
    }

    fn fetch_with_cached_list(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        self.host.fetch_with_cached_list(url, max_bytes)
    }

    fn embedded_envelope(&self) -> Option<&[u8]> {
        self.embedded.as_deref()
    }
}

pub(crate) struct HostFetch {
    http: Arc<dyn HttpPort>,
    stage: PathBuf,
    pin: Option<wefton_storage::st_must_exist::DataDirPin>,
    setup: bool,
    setup_source: Option<String>,
    setup_reply: std::sync::OnceLock<Result<Vec<u8>, String>>,
}

impl HostFetch {
    pub(crate) fn new(http: Arc<dyn HttpPort>, stage: PathBuf) -> Self {
        Self {
            http,
            stage,
            pin: None,
            setup: false,
            setup_source: None,
            setup_reply: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn for_setup(mut self) -> Self {
        self.setup = true;
        self.setup_source = std::env::var(LIST_URL_ENV)
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(default_source);
        self
    }

    /// Fetches below the pinned data root: the stage is made through the
    /// pin, and a gone or replaced root fails instead of being rebuilt.
    /// Without a pin the stage is made as setup needs; only first use and
    /// setup fetch that way.
    pub(crate) fn with_pin(mut self, pin: &wefton_storage::st_must_exist::DataDirPin) -> Self {
        self.pin = Some(pin.clone());
        self
    }
}

pub(crate) const FETCH_BUDGET: Duration = Duration::from_secs(60);

pub(crate) enum FileReadError {
    Unreadable,
    Oversized,
    Expired,
    Reparse,
}

impl FileReadError {
    fn detail(&self) -> &'static str {
        match self {
            Self::Unreadable => "the list source could not be read",
            Self::Oversized => "the source exceeds the size limit",
            Self::Expired => "the list fetch deadline elapsed",
            Self::Reparse => "the runtime list file is a reparse point",
        }
    }
}

pub(crate) fn read_list_file(
    path: &Path,
    max_bytes: u64,
    end: Instant,
) -> Result<Vec<u8>, FileReadError> {
    let unreadable = |_| FileReadError::Unreadable;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK prevents a substituted FIFO from blocking open.
        const O_NONBLOCK: i32 = 0o4000;
        options.custom_flags(O_NONBLOCK);
    }
    if super::host_probe::probe_now() >= end {
        return Err(FileReadError::Expired);
    }
    let file = options.open(path).map_err(unreadable)?;
    let metadata = file.metadata().map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(FileReadError::Unreadable);
    }
    if metadata.len() > max_bytes {
        return Err(FileReadError::Oversized);
    }
    let mut reader = file.take(max_bytes + 1);
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        if super::host_probe::probe_now() >= end {
            return Err(FileReadError::Expired);
        }
        let size = reader.read(&mut chunk).map_err(unreadable)?;
        if size == 0 {
            return Ok(bytes);
        }
        if bytes.len() as u64 + size as u64 > max_bytes {
            return Err(FileReadError::Oversized);
        }
        bytes.extend_from_slice(&chunk[..size]);
    }
}

impl HostFetch {
    fn fetch_with_budget(
        &self,
        url: &str,
        max_bytes: u64,
        budget: Duration,
    ) -> Result<Vec<u8>, String> {
        if let Some(path) = url.strip_prefix("file://") {
            return read_list_file(Path::new(path), max_bytes, Instant::now() + budget)
                .map_err(|error| error.detail().into());
        }
        #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
        let loopback = std::env::var("WEFTON_TEST_SIGNED_FETCH_PORT")
            .ok()
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port > 0 && url.starts_with(&format!("http://127.0.0.1:{port}/")));
        #[cfg(not(all(target_os = "linux", debug_assertions, feature = "test-runtime")))]
        let loopback = false;
        // Lists, vendor metadata and evidence use this path without
        // passing through setup's artifact URL rewrite.
        #[cfg(debug_assertions)]
        if !loopback && super::setup_fetch::loopback_only() {
            return Err("the list transfer failed".into());
        }
        if !loopback && !url.starts_with("https://") {
            return Err("only https:// and file:// list sources are accepted".into());
        }
        match &self.pin {
            Some(pin) => pin
                .create_below(&self.stage)
                .map_err(|_| "the list transfer failed".to_owned())?,
            // Setup first use; steady-state callers pin.
            None => {
                #[cfg(unix)]
                let stage_ready = {
                    use std::os::unix::fs::DirBuilderExt;
                    std::fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(&self.stage)
                };
                #[cfg(not(unix))]
                let stage_ready = std::fs::create_dir_all(&self.stage);
                stage_ready.map_err(|_| "the list transfer failed".to_owned())?;
            }
        }
        // Start the network budget at the transfer, after local staging preparation.
        let end = Instant::now() + budget;
        let remaining_ms = u64::try_from(budget.as_millis()).unwrap_or(0);
        if remaining_ms == 0 {
            return Err(FileReadError::Expired.detail().into());
        }
        let result = self
            .http
            .transfer(&HttpTransferRequest {
                source_ref: url.to_owned(),
                staging_destination: self.stage.clone(),
                max_bytes,
                expected_sha512_sri: None,
                declared_redirect_host: None,
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: "runtime-list".into(),
                    phase: "fetch".into(),
                    remaining_ms,
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            })
            .map_err(|error| {
                // The server answered with an error page, not with a file.
                let answered = matches!(
                    error.details.get("reason"),
                    Some(JsonValue::String(reason)) if reason == "release_unavailable"
                );
                let detail = if answered {
                    LIST_NOT_THERE
                } else {
                    "the list transfer failed"
                };
                detail.to_owned()
            })?;
        let read = read_list_file(&result.staged_path, max_bytes, end);
        std::fs::remove_file(&result.staged_path)
            .map_err(|_| "the list transfer failed".to_owned())?;
        read.map_err(|error| error.detail().into())
    }
}

impl HostFetch {
    fn fetch_setup_list(
        &self,
        url: &str,
        max_bytes: u64,
        budget: Duration,
    ) -> Result<Vec<u8>, String> {
        // A setup admission must reuse its first list response for every candidate.
        if self.setup_source.as_deref() == Some(url) && max_bytes == MAX_LIST_BYTES {
            self.setup_reply
                .get_or_init(|| self.fetch_with_budget(url, max_bytes, budget))
                .clone()
        } else {
            self.fetch_with_budget(url, max_bytes, budget)
        }
    }
}

impl RuntimeFetchPort for HostFetch {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        self.fetch_setup_list(url, max_bytes, FETCH_BUDGET)
    }

    fn fetch_with_cached_list(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        // Setup can use a verified cache, but an ordinary refresh still gets its full budget.
        let budget = if self.setup {
            Duration::from_secs(4)
        } else {
            FETCH_BUDGET
        };
        self.fetch_setup_list(url, max_bytes, budget)
    }
}

#[derive(Clone)]
pub struct RuntimeListInputs {
    pub floor: ListDocument,
    pub list_keys: Vec<ListKey>,
    pub npm_keys: Vec<NpmKey>,
    pub source: Option<String>,
    pub fetch: Arc<dyn RuntimeFetchPort>,
    pub machine_id: Option<String>,
    pub os: &'static str,
    pub arch: &'static str,
}

impl RuntimeListInputs {
    pub(crate) fn production(fetch: Arc<dyn RuntimeFetchPort>) -> Self {
        Self::try_production(fetch).expect("invalid compiled runtime list floor")
    }
    pub(crate) fn try_production(fetch: Arc<dyn RuntimeFetchPort>) -> Result<Self, WeftonError> {
        let list_keys = production_list_keys();
        #[cfg(all(test, windows, feature = "test-runtime"))]
        let list_keys = list_keys
            .into_iter()
            .chain([crate::windows_report_git::native_fixture_list_key()])
            .collect();
        let floor = production_floor()
            .map_err(|_| list_error(LIST_REJECTED, "invalid runtime list floor"))?;
        #[cfg(debug_assertions)]
        let (floor, list_keys) = local_list_fixture(floor, list_keys);
        let source = std::env::var(LIST_URL_ENV)
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(default_source);
        #[allow(unused_mut)]
        let mut npm_keys = production_npm_keys();
        let fetch: Arc<dyn RuntimeFetchPort> = Arc::new(ReleaseListFetch {
            host: fetch,
            embedded: embedded_source(),
        });
        #[cfg(debug_assertions)]
        let fetch = local_npm_fixture(fetch, &mut npm_keys);
        Ok(Self {
            floor,
            list_keys,
            npm_keys,
            source,
            fetch,
            machine_id: machine_id(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        })
    }
}

// Debug builds only, and only when a test opts in through
// WEFTON_TEST_NPM_FIXTURE: registry documents and archives are read from that
// folder (one file per URL, named by the URL's SHA-256) and the folder's test
// key is trusted beside the vendor keys. Signatures, digests and every file
// hash are still checked; only where the bytes and the key come from changes,
// exactly like the list fixture above. Release builds never see this.
#[cfg(debug_assertions)]
fn local_npm_fixture(
    fetch: Arc<dyn RuntimeFetchPort>,
    keys: &mut Vec<wefton_contracts::runtime_list::verify::NpmKey>,
) -> Arc<dyn RuntimeFetchPort> {
    let Some(dir) = std::env::var_os("WEFTON_TEST_NPM_FIXTURE").filter(|dir| !dir.is_empty())
    else {
        return fetch;
    };
    let dir = std::path::PathBuf::from(dir);
    if let Ok(spki_der) = std::fs::read(dir.join("key.spki")) {
        keys.push(wefton_contracts::runtime_list::verify::NpmKey {
            key_id: "wefton-test-npm-fixture".into(),
            spki_der,
        });
    }
    Arc::new(NpmFixture { dir, inner: fetch })
}

#[cfg(debug_assertions)]
struct NpmFixture {
    dir: std::path::PathBuf,
    inner: Arc<dyn RuntimeFetchPort>,
}

#[cfg(debug_assertions)]
impl RuntimeFetchPort for NpmFixture {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        if !url.starts_with(super::runtime_evidence::NPM_REGISTRY) {
            return self.inner.fetch(url, max_bytes);
        }
        use sha2::Digest as _;
        let name = wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(url.as_bytes()));
        match std::fs::read(self.dir.join(name)) {
            Ok(bytes) if bytes.len() as u64 <= max_bytes => Ok(bytes),
            Ok(_) => Err(format!("{url}: exceeds {max_bytes} bytes")),
            Err(_) => Err(format!("{url}: offline")),
        }
    }

    fn fetch_with_cached_list(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        self.inner.fetch_with_cached_list(url, max_bytes)
    }

    fn embedded_envelope(&self) -> Option<&[u8]> {
        self.inner.embedded_envelope()
    }
}

#[cfg(not(debug_assertions))]
fn default_source() -> Option<String> {
    Some(wefton_contracts::runtime_list::DEFAULT_LIST_URL.into())
}

#[cfg(not(debug_assertions))]
fn embedded_source() -> Option<Arc<[u8]>> {
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/runtime-list.envelope.json"));
    (!bytes.is_empty()).then(|| Arc::from(bytes.as_slice()))
}

/// The environment of the runner and its hosts. A debug build also carries the
/// test's own choice of runtime list, so that a test's runner reads the list
/// its commands read; release builds add nothing.
pub(crate) fn runner_child_environment(
    #[allow(unused_mut)] mut environment: wefton_contracts::child_env::ChildEnvironment,
) -> wefton_contracts::child_env::ChildEnvironment {
    #[cfg(debug_assertions)]
    for name in [
        "WEFTON_TEST_RUNTIME_LIST",
        "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
    ] {
        if let Ok(value) = std::env::var(name) {
            environment.insert(name.into(), value);
        }
    }
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    if let Ok(value) = std::env::var("WEFTON_TEST_SOAK_LEAK") {
        environment.insert("WEFTON_TEST_SOAK_LEAK".into(), value);
    }
    environment
}

/// The resident host needs the configured list source. Keep this setting in
/// the runner launch snapshot, outside the environment passed to turns.
#[cfg(target_os = "linux")]
pub(crate) fn runner_list_environment(
    mut environment: wefton_contracts::child_env::ChildEnvironment,
) -> wefton_contracts::child_env::ChildEnvironment {
    if !wefton_cli::cli_context::outside_sandbox() {
        return environment;
    }
    if let Ok(value) = std::env::var(LIST_URL_ENV) {
        environment.insert(LIST_URL_ENV.into(), value);
    }
    #[cfg(all(debug_assertions, feature = "test-runtime"))]
    {
        for name in [
            "WEFTON_TEST_SIGNED_FETCH_PORT",
            "WEFTON_TEST_FETCH_TABLE",
            "WEFTON_TEST_QUOTA_PASS_SECS",
        ] {
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.into(), value);
            }
        }
    }
    environment
}

#[cfg(debug_assertions)]
fn default_source() -> Option<String> {
    ship_test_fixture()
        .then(|| std::env::var("WEFTON_TEST_RUNTIME_LIST_DEFAULT").ok())
        .flatten()
}

#[cfg(debug_assertions)]
fn embedded_source() -> Option<Arc<[u8]>> {
    if !ship_test_fixture() {
        return None;
    }
    let path = std::env::var_os("WEFTON_TEST_RUNTIME_LIST_EMBEDDED")?;
    read_list_file(
        Path::new(&path),
        MAX_LIST_BYTES,
        Instant::now() + FETCH_BUDGET,
    )
    .ok()
    .map(Arc::from)
}

#[cfg(debug_assertions)]
fn ship_test_fixture() -> bool {
    std::env::var("WEFTON_TEST_RUNTIME_LIST").as_deref() == Ok("runtime-list-ship-01")
}

// Only debug builds can trust the fixture signer, and only when the test
// opts in via WEFTON_TEST_RUNTIME_LIST (release builds never see this key).
// The signature is still verified; the seam swaps key trust, never the
// check, exactly like the debug-only WEFTON_TEST_FETCH_TABLE override in
// setup_fetch.rs. Gating on the test-runtime feature as well would hide the
// installed-entry acceptance test from the default gate, which builds
// without that feature.
#[cfg(debug_assertions)]
fn local_list_fixture(
    mut floor: ListDocument,
    mut keys: Vec<ListKey>,
) -> (ListDocument, Vec<ListKey>) {
    let sr_rp_05 = std::env::var("WEFTON_TEST_RUNTIME_LIST").as_deref() == Ok("sr-rp-05");
    #[cfg(feature = "test-runtime")]
    if std::env::var("WEFTON_TEST_RUNTIME_LIST").as_deref() == Ok("reviewed-acp") {
        let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/reviewed_acp_floor.json"
        ))
        .expect("valid reviewed ACP fixture");
        // The packed floor now carries copilot and grok blocks: the fixture
        // takes their place (same identity, fixture row hashes) instead of
        // landing beside them as duplicates, whose production rows would
        // shadow the fixture hashes at resolve time.
        for fixture_block in fixture.clis {
            // The reviewed-acp stand-ins both identify as 1.0.0. Use
            // the fixture minimum in both places the resolver checks.
            if let Some(policy) = floor
                .policies
                .iter_mut()
                .find(|policy| policy.runtime_id == fixture_block.runtime_id)
            {
                policy.min_version.clone_from(&fixture_block.min_version);
            }
            match floor
                .clis
                .iter_mut()
                .find(|block| block.runtime_id == fixture_block.runtime_id)
            {
                Some(base) => *base = fixture_block,
                None => floor.clis.push(fixture_block),
            }
        }
    }
    if sr_rp_05 {
        let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/sr_rp_05_floor.json"
        ))
        .expect("valid SR-RP-05 fixture floor");
        floor.clis.extend(fixture.clis);
    }
    if sr_rp_05 || ship_test_fixture() {
        use base64::Engine as _;
        keys.push(ListKey {
            key_id: "sr-rp-05-fixture".into(),
            public_key: base64::engine::general_purpose::STANDARD
                .decode("11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=")
                .expect("valid fixture public key"),
        });
    }
    if std::env::var_os("WEFTON_TEST_RUNTIME_LIST").as_deref()
        == Some(std::ffi::OsStr::new("lnx-d47-muse"))
    {
        use base64::Engine as _;
        let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/lnx_d47_muse_floor.json"
        ))
        .expect("valid LNX-D47 Muse fixture floor");
        // The packed floor already carries a muse block: the fixture takes
        // its place (same identity, fixture row hashes) instead of landing
        // beside it as a duplicate second block, whose rows the floor check
        // would then demand from every downloaded list.
        for fixture_block in fixture.clis {
            match floor
                .clis
                .iter_mut()
                .find(|block| block.runtime_id == fixture_block.runtime_id)
            {
                Some(base) => *base = fixture_block,
                None => floor.clis.push(fixture_block),
            }
        }
        keys.push(ListKey {
            key_id: "lnx-d47-muse-fixture".into(),
            public_key: base64::engine::general_purpose::STANDARD
                .decode("PUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=")
                .expect("valid fixture public key"),
        });
    }
    if std::env::var_os("WEFTON_TEST_RUNTIME_LIST").as_deref()
        == Some(std::ffi::OsStr::new("lnx-d48-pi"))
    {
        let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/lnx_d48_pi_floor.json"
        ))
        .expect("valid LNX-D48 pi fixture floor");
        // The packed floor carries a pi block: the fixture takes its
        // place (same identity, fixture row hashes) instead of landing
        // beside it, whose hashless production row would shadow the
        // fixture hashes at resolve time.
        for fixture_block in fixture.clis {
            match floor
                .clis
                .iter_mut()
                .find(|block| block.runtime_id == fixture_block.runtime_id)
            {
                Some(base) => *base = fixture_block,
                None => floor.clis.push(fixture_block),
            }
        }
    }
    if std::env::var_os("WEFTON_TEST_RUNTIME_LIST").as_deref()
        == Some(std::ffi::OsStr::new("lnx-d47-muse-no-linux"))
    {
        use base64::Engine as _;
        let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/lnx_d47_muse_no_linux_floor.json"
        ))
        .expect("valid LNX-D47 Muse no-linux fixture floor");
        // The downloaded list merges into the first Muse block. Replace the
        // compiled block so setup never probes a second, Windows-only block.
        floor.clis.retain(|block| block.runtime_id != "meta.muse");
        floor.clis.extend(fixture.clis);
        keys.push(ListKey {
            key_id: "lnx-d47-muse-fixture".into(),
            public_key: base64::engine::general_purpose::STANDARD
                .decode("PUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=")
                .expect("valid fixture public key"),
        });
    }
    (floor, keys)
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedList {
    pub merged: ListDocument,
    pub source: ListSource,
    pub notice: Option<(&'static str, String)>,
}

impl LoadedList {
    /// New admissions and host sign-ins need a current decision. A failed
    /// refresh may keep a valid cache, but a rejected cache offers nothing.
    pub(crate) fn current(&self, now: std::time::SystemTime) -> Result<&ListDocument, Refusal> {
        if self.source == ListSource::Rejected
            || (self.source == ListSource::Floor
                && self
                    .notice
                    .as_ref()
                    .is_some_and(|(reason, _)| *reason != LIST_OFFLINE))
        {
            return Err(Refusal::new(LIST_REJECTED, "runtime_list"));
        }
        if self.source != ListSource::Floor
            && seconds_remaining(&self.merged, now).is_none_or(|seconds| seconds <= 0)
        {
            return Err(Refusal::new(LIST_EXPIRED, "runtime_list"));
        }
        Ok(&self.merged)
    }

    pub(crate) fn expiry(&self, now: std::time::SystemTime) -> Option<ExpiryNotice<'_>> {
        if matches!(self.source, ListSource::Floor | ListSource::Rejected) {
            return None;
        }
        let remaining = seconds_remaining(&self.merged, now)?;
        let days = u64::try_from(remaining).unwrap_or(0).div_ceil(86_400);
        let reason = match remaining {
            ..=0 => LIST_EXPIRED,
            _ if days <= LIST_WARNING_DAYS => LIST_EXPIRING,
            _ => return None,
        };
        Some(ExpiryNotice {
            reason,
            expires_at: &self.merged.expires_at,
            days,
        })
    }

    pub(crate) fn json(&self, now: std::time::SystemTime) -> serde_json::Value {
        let mut value = serde_json::json!({
            "source": self.source.as_str(),
            "sequence": self.merged.sequence,
            "expiresAt": self.merged.expires_at,
        });
        if let Some(notice) = self.expiry(now) {
            let (en, zh) = notice.messages();
            value["warning"] = serde_json::json!({
                "reason": notice.reason, "daysLeft": notice.days, "message": en, "messageZh": zh,
            });
        }
        super::client_notice::add_json(&mut value, &self.merged);
        value
    }

    /// The list state for people: one line, English then Traditional
    /// Chinese, with no internal reason id.
    pub(crate) fn human_line(&self, prefix: &str) -> String {
        let source = self.source.as_str();
        match &self.notice {
            None => format!(
                "{prefix}: runtime list {source}, sequence {}, expires {}: Using the reviewed runtime list. / 正在使用已審核的執行階段清單。",
                self.merged.sequence, self.merged.expires_at
            ),
            Some((reason, detail)) => {
                let (en, zh) = list_notice_text(reason, self.source);
                let detail = public_detail(detail);
                format!(
                    "{prefix}: runtime list {source}: sequence {}: {en} ({detail}) / {zh}",
                    self.merged.sequence
                )
            }
        }
    }

    pub(crate) fn line(&self, prefix: &str) -> String {
        let source = self.source.as_str();
        match &self.notice {
            None => format!(
                "{prefix}: runtime list {source} sequence={} expiresAt={} {LIST_OK} Using the reviewed runtime list. / 正在使用已審核的執行階段清單。",
                self.merged.sequence, self.merged.expires_at
            ),
            Some((reason, detail)) => {
                let (en, zh) = list_notice_text(reason, self.source);
                let detail = public_detail(detail);
                format!("{prefix}: runtime list {source}: {reason} {en} ({detail}) / {zh}")
            }
        }
    }
}

pub(crate) struct ExpiryNotice<'a> {
    pub(crate) reason: &'static str,
    pub(crate) expires_at: &'a str,
    days: u64,
}

impl ExpiryNotice<'_> {
    pub(crate) fn messages(&self) -> (String, String) {
        let date = self.expires_at;
        let days = self.days;
        if self.reason == LIST_EXPIRED {
            (
                format!(
                    "The runtime list expired at {date} (UTC). Update wefton, run setup with network access, or supply a current signed list with --runtime-list-file."
                ),
                format!(
                    "執行階段清單已於 {date}（UTC）到期。請更新 wefton、在可連線時執行 setup，或使用 --runtime-list-file 提供有效的已簽署清單。"
                ),
            )
        } else {
            (
                format!(
                    "The runtime list expires at {date} (UTC), in {days} days. Update wefton, run setup with network access, or supply a current signed list with --runtime-list-file."
                ),
                format!(
                    "執行階段清單將於 {date}（UTC）到期，剩餘 {days} 天。請更新 wefton、在可連線時執行 setup，或使用 --runtime-list-file 提供有效的已簽署清單。"
                ),
            )
        }
    }
}

/// Whether a notice detail is a below-floor skip note as
/// [`skipped_detail`] writes it: the fixed prefix, then names in a
/// safe alphabet. Anything else renders as a generic failure.
fn is_below_floor_detail(detail: &str) -> bool {
    const PREFIX: &str = "below-floor rows not taken: ";
    detail.len() <= 1200
        && detail.strip_prefix(PREFIX).is_some_and(|names| {
            !names.is_empty()
                && names
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ',' | ' '))
        })
}

fn public_detail(detail: &str) -> std::borrow::Cow<'_, str> {
    // A skip note beside an earlier notice detail renders both halves;
    // one split only, so an untrusted tail cannot nest. A forged tail
    // is text in a log line, never an admitted row.
    if let Some((head, tail)) = detail.rsplit_once("; ")
        && is_below_floor_detail(tail)
    {
        return std::borrow::Cow::Owned(format!("{}; {tail}", public_plain_detail(head)));
    }
    std::borrow::Cow::Borrowed(public_plain_detail(detail))
}

fn public_plain_detail(detail: &str) -> &str {
    if is_below_floor_detail(detail) {
        return detail;
    }
    match detail {
        "no list source configured"
        | "list lowers a cached minimum"
        | "the list fetch deadline elapsed"
        | "the list source could not be read"
        | "the runtime list file is a reparse point"
        | "the source exceeds the size limit"
        | "the list transfer failed"
        | LIST_NOT_THERE
        | "the trusted list could not be read or committed"
        | "the stored list is unreadable"
        | "the verified list could not be committed"
        | "the launch list cannot be verified"
        | "envelope: the signature does not verify" => detail,
        "cached runtime list expired" => "cached runtime list expired / 快取的執行階段清單已到期",
        "fetched runtime list expired" => "fetched runtime list expired / 取得的執行階段清單已到期",
        "list sequence must increase" => "list sequence must increase / 清單序號必須遞增",
        _ => wefton_contracts::runtime_list::verify::public_verification_detail(detail)
            .unwrap_or("runtime list verification failed"),
    }
}

fn list_notice_text(reason: &str, source: ListSource) -> (String, String) {
    if reason == LIST_OFFLINE && matches!(source, ListSource::Cached | ListSource::Embedded) {
        return (
            "The runtime list source is unavailable. The last verified list remains usable; automatic updates will retry when enabled. Run `wefton setup` later to refresh it.".into(),
            "無法取得執行階段清單來源，仍可使用上次驗證的清單；啟用自動更新時會自動重試。稍後執行 `wefton setup` 更新清單。".into(),
        );
    }
    if source == ListSource::Rejected {
        return (
            "A verified runtime list is unavailable.".into(),
            "沒有可用且已驗證的執行階段清單。".into(),
        );
    }
    match reason {
        LIST_REJECTED => (
            "The downloaded reviewed list was refused and the previous list stays in use.".into(),
            "下載的已審核清單遭拒絕，繼續使用先前的清單。".into(),
        ),
        LIST_OFFLINE => (
            "The runtime list source is unavailable. The reviewed list shipped with wefton remains usable; automatic updates will retry when enabled.".into(),
            "無法取得執行階段清單來源，仍可使用 wefton 內建的已審核清單；啟用自動更新時會自動重試。".into(),
        ),
        _ => reason_text(reason, &TextArgs::default()).unwrap_or_default(),
    }
}

const COLLECTION: &str = "runtime-lists";
const CURRENT: &str = "current";

fn ensure_audit_lock_dir(fs: &dyn FilesystemPort) -> Result<(), WeftonError> {
    let root = fs.bound_data_root()?;
    let locks = Path::new("locks");
    if fs.probe_path(&root.join(locks))?.is_some() {
        // The store verifies existing lock directories when acquiring its barrier.
        return Ok(());
    }
    let pin = fs.checked_path(&root, false)?;
    let identity = pin
        .identity()
        .ok_or_else(|| list_error(LIST_REJECTED, "the data directory is unavailable"))?;
    pin.check()?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: identity,
    })?;
    pin.close()?;
    match boundary.create_private_directory(locks) {
        Ok(_) => Ok(()),
        Err(_)
            if boundary
                .stat(locks)?
                .is_some_and(|entry| entry.kind == EntryKind::Directory) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) struct TrustedList {
    pub version: Option<u64>,
    pub envelope: Option<Vec<u8>>,
    pub sequence: Option<u64>,
}

impl TrustedList {
    fn read(state: &dyn StatePorts) -> Result<Self, WeftonError> {
        Self::read_from(state.store(), state.filesystem())
    }

    fn read_from(store: &dyn StorePort, fs: &dyn FilesystemPort) -> Result<Self, WeftonError> {
        let Some(row) = store.get(COLLECTION, CURRENT)? else {
            return Self::read_files(fs);
        };
        Self::decode(row)
    }

    fn read_snapshot(state: &dyn StatePorts) -> Result<Self, WeftonError> {
        let Some(row) = state.store().snapshot_record(COLLECTION, CURRENT)? else {
            return Self::read_files(state.filesystem());
        };
        Self::decode(row)
    }

    fn read_files(fs: &dyn FilesystemPort) -> Result<Self, WeftonError> {
        let (envelope, sequence) = read_cache_and_sequence(fs)?;
        Ok(Self {
            version: None,
            envelope,
            sequence,
        })
    }

    fn decode(mut row: StoredRecord) -> Result<Self, WeftonError> {
        let Some(JsonValue::String(envelope)) = row.fields.remove("envelope") else {
            return Err(list_error(LIST_REJECTED, "the stored envelope is missing"));
        };
        if envelope.len() as u64 > MAX_LIST_BYTES {
            return Err(list_error(
                LIST_REJECTED,
                "the stored envelope exceeds the size limit",
            ));
        }
        let sequence = match row.fields.get("sequence") {
            Some(JsonValue::String(value)) => value.parse::<u64>().ok(),
            _ => None,
        }
        .ok_or_else(|| list_error(LIST_REJECTED, "the stored sequence is invalid"))?;
        Ok(Self {
            version: Some(row.version),
            envelope: Some(envelope.into_bytes()),
            sequence: Some(sequence),
        })
    }

    fn publish(
        self,
        state: &dyn StatePorts,
        envelope: Vec<u8>,
        sequence: u64,
    ) -> Result<(), WeftonError> {
        // A replacement uses the exact version against which the signature, sequence
        // and minimums were checked. A concurrent winner invalidates this write.
        let sequence = sequence.to_string();
        let envelope = String::from_utf8(envelope)
            .map_err(|_| list_error(LIST_REJECTED, "the verified envelope is not UTF-8"))?;
        let fields = BTreeMap::from([
            ("envelope".into(), JsonValue::String(envelope)),
            ("sequence".into(), JsonValue::String(sequence.clone())),
        ]);
        let change = match self.version {
            Some(version) => AuditedChange::Replace {
                collection: COLLECTION.into(),
                record: StoredRecord {
                    id: CURRENT.into(),
                    version,
                    fields,
                },
            },
            None => AuditedChange::Insert {
                collection: COLLECTION.into(),
                record: InsertRecord {
                    id: CURRENT.into(),
                    fields,
                },
            },
        };
        let key = format!(
            "audit.obligation/{}",
            wefton_contracts::runtime_list::hex(
                format!("runtime_list.verified:{sequence}").as_bytes()
            )
        );
        let data = JsonValue::Object(BTreeMap::from([
            ("outboxKey".into(), JsonValue::String(key.clone())),
            ("sequence".into(), JsonValue::String(sequence)),
        ]));
        let event = sanitize_audit_event(
            "system:runtime-list",
            "runtime_list.verified",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        ensure_audit_lock_dir(state.filesystem())?;
        state.store().commit_audited_at_head(
            &[change],
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        )?;
        Ok(())
    }
}

include!("runtime_list_decision.rs");

/// What may authorize a download: the stored envelope plus its durable
/// sequence watermark, verified against the workflow keyless signature.
/// Only this opens the install path; nothing else can make wefton fetch.
pub(crate) fn download_authority_from_trusted(
    trusted: &TrustedList,
    now: std::time::SystemTime,
) -> Result<VerifiedDownloadList, WeftonError> {
    use wefton_contracts::runtime_list::refresh::verified_download_list;
    let Some(envelope) = trusted.envelope.as_deref() else {
        return Err(list_error(
            LIST_REJECTED,
            "the runtime list is not downloaded yet",
        ));
    };
    let Some(watermark) = trusted.sequence else {
        return Err(list_error(
            LIST_REJECTED,
            "the runtime list is not downloaded yet",
        ));
    };
    let verified = verified_download_list(envelope, watermark, now);
    #[cfg(all(debug_assertions, feature = "test-runtime"))]
    let verified = if std::env::var("WEFTON_TEST_RUNTIME_LIST").as_deref() == Ok("sr-rp-05") {
        wefton_contracts::runtime_list::production_floor().and_then(|floor| {
            let (floor, keys) = local_list_fixture(floor, Vec::new());
            wefton_contracts::runtime_list::refresh::verified_download_list_for_test(
                &floor, &keys, envelope, watermark, now,
            )
        })
    } else {
        verified
    };
    verified.map_err(|error| {
        let mut out = list_error(LIST_REJECTED, "the runtime list cannot authorize downloads");
        out.details
            .insert("list_reason".into(), JsonValue::String(error.reason.into()));
        out
    })
}

/// The install path's download authority from the stored list.
pub(crate) fn verified_download_authority(
    state: &dyn StatePorts,
    now: std::time::SystemTime,
) -> Result<VerifiedDownloadList, WeftonError> {
    let trusted = TrustedList::read(state)
        .map_err(|_| list_error(LIST_REJECTED, "the stored list is unreadable"))?;
    download_authority_from_trusted(&trusted, now)
}

#[cfg(test)]
mod download_authority_tests {
    use super::*;
    #[test]
    fn firstday_rejected_list_cannot_reauthorize_the_floor() {
        use wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED;
        let mut loaded = LoadedList {
            source: ListSource::Floor,
            merged: production_floor().unwrap(),
            notice: Some((LIST_OFFLINE, String::new())),
        };
        let now = std::time::SystemTime::now();
        assert!(loaded.current(now).is_ok());
        for reason in [
            LIST_REJECTED,
            "runtime_list_too_new",
            VENDOR_EVIDENCE_FAILED,
        ] {
            loaded.notice = Some((reason, String::new()));
            assert_eq!(loaded.current(now).unwrap_err().reason, LIST_REJECTED);
        }
        loaded.source = ListSource::Rejected;
        loaded.notice = None;
        assert_eq!(loaded.current(now).unwrap_err().reason, LIST_REJECTED);
    }

    #[test]
    fn download_authority_rejects_missing_watermark_or_untrusted_envelope() {
        let now = std::time::SystemTime::now();
        let missing = TrustedList {
            version: None,
            envelope: None,
            sequence: None,
        };
        assert!(download_authority_from_trusted(&missing, now).is_err());
        let malformed = TrustedList {
            version: None,
            envelope: Some(b"{}".to_vec()),
            sequence: Some(1),
        };
        assert!(download_authority_from_trusted(&malformed, now).is_err());
    }
}
