use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use ring::signature::KeyPair as _;
use wefton_contracts::runtime_list::document::{ListDocument, render_document};
use wefton_contracts::runtime_list::production_floor;
use wefton_contracts::runtime_list::verify::{ListKey, NpmKey, p256_spki_from_point};
#[cfg(target_os = "linux")]
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::process::{
    LocalProbePort, LocalProbeRequest, LocalProbeResult, LocalProbeStatus, ProbeLaunch,
};
use wefton_foundation::core_error::WeftonError;
use wefton_transports::session_rpc::ReviewedCodexIdentity;

use super::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use super::runtime_isolated::{IsolatedRuntimePort, VERSION_TIMEOUT, VERSION_UNREADABLE};

pub(crate) mod probe_time {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    // Admission runs synchronously. Keep the override local to this test thread.
    thread_local! {
        static CLOCK: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
    }

    pub(crate) struct Frozen;

    impl Drop for Frozen {
        fn drop(&mut self) {
            CLOCK.set(None);
        }
    }

    pub(crate) fn freeze(hash_tick: Duration) -> Frozen {
        assert!(CLOCK.replace(Some((Instant::now(), hash_tick))).is_none());
        Frozen
    }

    pub(crate) fn now() -> Option<Instant> {
        CLOCK.get().map(|(now, _)| now)
    }

    pub(crate) fn advance(by: Duration) {
        let (now, tick) = CLOCK.get().expect("frozen probe time");
        CLOCK.set(Some((now + by, tick)));
    }

    pub(crate) fn hash_checkpoint() {
        if let Some((_, tick)) = CLOCK.get() {
            advance(tick);
        }
    }
}

/// The shared snapshot-cleaning temp dir (one helper for unit and
/// integration tests alike): restores owner-write over the tree on drop so
/// read-only snapshot copies leave nothing behind.
pub(crate) use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn list_for_signing() -> ListDocument {
    use std::time::{Duration, SystemTime};
    let now = SystemTime::now();
    let date = |time| {
        format!(
            "{}T00:00:00Z",
            &wefton_agents::lease_store::lease_time_text(time)[..10]
        )
    };
    let mut document = production_floor().expect("production floor");
    document.issued_at = date(now);
    document.expires_at = date(now + Duration::from_secs(30 * 86_400));
    document
}

pub(crate) fn floor_for(identities: &[ReviewedCodexIdentity]) -> ListDocument {
    let mut floor = list_for_signing();
    // A fixture floor carries only the codex block the identities describe;
    // the production floor's other first-release blocks would probe every
    // test binary six times.
    floor
        .clis
        .retain(|block| block.runtime_id == "openai.codex");
    let block = &mut floor.clis[0];
    let template = block.versions[0].clone();
    block.versions = identities
        .iter()
        .map(|identity| {
            let mut row = template.clone();
            row.version = identity.runtime_version.to_owned();
            for platform in &mut row.platforms {
                platform.npm_platform_version =
                    Some(format!("{}-linux-x64", identity.runtime_version));
                platform.executable.sha256 = identity.binary_hash.to_owned();
                for helper in &mut platform.helpers {
                    helper.sha256 = match helper.name.as_str() {
                        "codex-code-mode-host" => identity.linux_code_mode_host_hash,
                        "bwrap" => identity.linux_bwrap_hash,
                        _ => identity.linux_rg_hash,
                    }
                    .to_owned();
                }
            }
            row
        })
        .collect();
    floor
}

pub(crate) struct TestKeys {
    list: ring::signature::Ed25519KeyPair,
    npm: ring::signature::EcdsaKeyPair,
}

pub(crate) const TEST_LIST_KEY: &str = "test-list-key";
pub(crate) const TEST_NPM_KEY: &str = "SHA256:test-npm-key";

impl TestKeys {
    pub(crate) fn new() -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let alg = &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
        let npm8 = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        Self {
            list: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap(),
            npm: ring::signature::EcdsaKeyPair::from_pkcs8(alg, npm8.as_ref(), &rng).unwrap(),
        }
    }
    pub(crate) fn list_keys(&self) -> Vec<ListKey> {
        vec![ListKey {
            key_id: TEST_LIST_KEY.into(),
            public_key: self.list.public_key().as_ref().to_vec(),
        }]
    }
    pub(crate) fn npm_keys(&self) -> Vec<NpmKey> {
        vec![NpmKey {
            key_id: TEST_NPM_KEY.into(),
            spki_der: p256_spki_from_point(self.npm.public_key().as_ref()),
        }]
    }
    pub(crate) fn envelope(&self, document: &ListDocument) -> Vec<u8> {
        self.envelope_bytes(&render_document(document), TEST_LIST_KEY)
    }
    pub(crate) fn envelope_bytes(&self, payload: &[u8], key_id: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "key_id": key_id,
            "payload": b64(payload),
            "signature": b64(self.list.sign(payload).as_ref()),
        }))
        .unwrap()
    }
    pub(crate) fn npm_document(
        &self,
        package: &str,
        platform_version: &str,
        tarball: &[u8],
        tarball_url: &str,
    ) -> Vec<u8> {
        use sha2::Digest as _;
        let integrity = format!("sha512-{}", b64(&sha2::Sha512::digest(tarball)));
        let message = format!("{package}@{platform_version}:{integrity}");
        let rng = ring::rand::SystemRandom::new();
        let sig = b64(self.npm.sign(&rng, message.as_bytes()).unwrap().as_ref());
        serde_json::to_vec(&serde_json::json!({
            "name": package,
            "version": platform_version,
            "dist": {
                "integrity": integrity,
                "tarball": tarball_url,
                "signatures": [{"keyid": TEST_NPM_KEY, "sig": sig}],
            },
        }))
        .unwrap()
    }
}

pub(crate) fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, path, *bytes).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &tar).unwrap();
    gz.finish().unwrap()
}

#[derive(Default)]
pub(crate) struct FakeFetch {
    pub routes: Mutex<BTreeMap<String, Result<Vec<u8>, String>>>,
    pub calls: Mutex<Vec<String>>,
}

impl FakeFetch {
    pub(crate) fn serve(&self, url: &str, bytes: Vec<u8>) {
        self.routes.lock().unwrap().insert(url.into(), Ok(bytes));
    }
    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl RuntimeFetchPort for FakeFetch {
    fn fetch(&self, url: &str, _max: u64) -> Result<Vec<u8>, String> {
        self.calls.lock().unwrap().push(url.into());
        self.routes
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(format!("{url}: offline")))
    }
}

pub(crate) fn list_inputs(
    floor: ListDocument,
    keys: &TestKeys,
    fetch: Arc<dyn RuntimeFetchPort>,
) -> RuntimeListInputs {
    RuntimeListInputs {
        floor,
        list_keys: keys.list_keys(),
        npm_keys: keys.npm_keys(),
        source: None,
        fetch,
        machine_id: Some("test-machine".into()),
        os: "linux",
        arch: "x86_64",
    }
}

type DumpFiles = BTreeMap<String, Vec<u8>>;

pub(crate) struct ScriptedIsolated {
    pub version: Mutex<Result<String, &'static str>>,
    pub dump: Mutex<Option<DumpFiles>>,
    pub calls: Mutex<Vec<(String, String)>>,
}

impl ScriptedIsolated {
    pub(crate) fn new(version_line: &str, dump: Option<DumpFiles>) -> Arc<Self> {
        Arc::new(Self {
            version: Mutex::new(Ok(version_line.into())),
            dump: Mutex::new(dump),
            calls: Mutex::new(Vec::new()),
        })
    }
    pub(crate) fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl IsolatedRuntimePort for ScriptedIsolated {
    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        _: std::time::Duration,
    ) -> Result<String, &'static str> {
        let launch = super::runtime_isolated::checked_launch(candidate)?;
        self.calls
            .lock()
            .unwrap()
            .push(("version".into(), launch.into()));
        self.version.lock().unwrap().clone()
    }
    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        _: std::time::Duration,
    ) -> Result<DumpFiles, &'static str> {
        let launch = super::runtime_isolated::checked_launch(candidate)?;
        self.calls
            .lock()
            .unwrap()
            .push(("schema".into(), launch.into()));
        let dump = self.dump.lock().unwrap();
        let dump = dump.as_ref().ok_or(VERSION_UNREADABLE)?;
        Ok(files
            .iter()
            .filter_map(|file| Some(((*file).to_owned(), dump.get(*file)?.clone())))
            .collect())
    }
    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        _: std::time::Duration,
    ) -> Result<Vec<u8>, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        Ok(MUSE_HELP_FIXTURE.to_vec())
    }
}

pub(crate) const MUSE_HELP_FIXTURE: &[u8] = b"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id";

#[cfg(target_os = "linux")]
pub(crate) fn bwrap_path() -> std::path::PathBuf {
    for candidate in ["/usr/bin/bwrap", "/bin/bwrap"] {
        let path = std::path::PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    if let Some(dirs) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&dirs) {
            let path = dir.join("bwrap");
            if path.is_file() {
                return path;
            }
        }
    }
    panic!("bwrap is not installed: no /usr/bin/bwrap, /bin/bwrap or PATH bwrap");
}

#[cfg(target_os = "linux")]
pub(crate) fn bwrap_unavailable() -> bool {
    if run_short("bwrap", &["--version"]).is_none_or(|status| !status.success()) {
        eprintln!("SKIP real bwrap: bwrap --version did not run");
        return true;
    }
    match run_short(
        "bwrap",
        &[
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "true",
        ],
    ) {
        Some(status) if status.success() => false,
        Some(status) => {
            eprintln!("SKIP real bwrap: nesting probe exited {status}");
            true
        }
        None => {
            eprintln!("SKIP real bwrap: nesting probe did not run");
            true
        }
    }
}

#[cfg(target_os = "linux")]
fn run_short(program: &str, args: &[&str]) -> Option<std::process::ExitStatus> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    let budget = Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => break,
        }
        if start.elapsed() >= budget {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

pub(crate) struct ViaProbe(pub Arc<dyn LocalProbePort>);

impl IsolatedRuntimePort for ViaProbe {
    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: std::time::Duration,
    ) -> Result<String, &'static str> {
        let launch = super::runtime_isolated::checked_launch(candidate)?;
        let result = self
            .0
            .probe_local_executable(&LocalProbeRequest {
                name: "openai.codex".into(),
                version_args: vec!["--version".into()],
                help_args: vec!["--help".into()],
                documented_flags: Vec::new(),
                env: Default::default(),
                timeout,
                cleanup_timeout: timeout,
                launch: Some(ProbeLaunch {
                    command: launch.into(),
                    args: Vec::new(),
                }),
            })
            .map_err(|_| VERSION_UNREADABLE)?;
        match result.status {
            LocalProbeStatus::PresentUnverified => result.version.ok_or(VERSION_UNREADABLE),
            LocalProbeStatus::ProbeTimeout => Err(VERSION_TIMEOUT),
            _ => Err(VERSION_UNREADABLE),
        }
    }
    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        _: std::time::Duration,
    ) -> Result<DumpFiles, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        let dump = dump_0_171();
        Ok(files
            .iter()
            .filter_map(|file| Some(((*file).to_owned(), dump.get(*file)?.clone())))
            .collect())
    }
    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        _: std::time::Duration,
    ) -> Result<Vec<u8>, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        Ok(MUSE_HELP_FIXTURE.to_vec())
    }
}

pub(crate) struct Tripwire;

impl LocalProbePort for Tripwire {
    fn probe_local_executable(
        &self,
        request: &LocalProbeRequest,
    ) -> Result<LocalProbeResult, WeftonError> {
        panic!(
            "the host Command probe ran a runtime binary: {:?}",
            request.launch
        );
    }
    fn is_pid_alive(&self, _: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

macro_rules! schema_fixture {
    ($version:literal, $file:literal) => {
        (
            $file,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../transports/tests/it/fixtures/codex-schema/",
                $version,
                "/",
                $file
            )),
        )
    };
}

#[cfg(target_os = "linux")]
pub(crate) const B108_VERSION: &str = "0.171.0";
#[cfg(target_os = "linux")]
pub(crate) const B108_EXE_DIGEST: &str =
    "7777777777777777777777777777777777777777777777777777777777777777";
#[cfg(target_os = "linux")]
pub(crate) const B108_HOST_DIGEST: &str =
    "8888888888888888888888888888888888888888888888888888888888888888";
#[cfg(target_os = "linux")]
pub(crate) const B108_BWRAP_DIGEST: &str =
    "9999999999999999999999999999999999999999999999999999999999999999";
#[cfg(target_os = "linux")]
pub(crate) const B108_RG_DIGEST: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[cfg(target_os = "linux")]
thread_local! {
    static LAST_BOUND_ROW: std::cell::RefCell<
        Option<wefton_isolation_backends::runtime_executable::RuntimeExecutableRow>,
    > = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
pub(crate) fn record_bound_row(
    row: &wefton_isolation_backends::runtime_executable::RuntimeExecutableRow,
) {
    LAST_BOUND_ROW.with(|held| *held.borrow_mut() = Some(row.clone()));
}

#[cfg(target_os = "linux")]
pub(crate) fn take_bound_row()
-> Option<wefton_isolation_backends::runtime_executable::RuntimeExecutableRow> {
    LAST_BOUND_ROW.with(|held| held.borrow_mut().take())
}

#[cfg(target_os = "linux")]
thread_local! {
    static LAST_SCOPE_MEMORY: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
pub(crate) fn record_scope_memory(memory: &str) {
    LAST_SCOPE_MEMORY.with(|held| *held.borrow_mut() = Some(memory.to_owned()));
}

#[cfg(target_os = "linux")]
pub(crate) fn take_scope_memory() -> Option<String> {
    LAST_SCOPE_MEMORY.with(|held| held.borrow_mut().take())
}

#[cfg(target_os = "linux")]
thread_local! {
    static LAST_OWNER_ENVIRONMENT: std::cell::RefCell<Option<BTreeMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
pub(crate) fn record_owner_environment(environment: &BTreeMap<String, String>) {
    LAST_OWNER_ENVIRONMENT.with(|held| *held.borrow_mut() = Some(environment.clone()));
}

#[cfg(target_os = "linux")]
pub(crate) fn take_owner_environment() -> Option<BTreeMap<String, String>> {
    LAST_OWNER_ENVIRONMENT.with(|held| held.borrow_mut().take())
}

#[cfg(target_os = "linux")]
pub(crate) fn assert_b108_row(
    row: &wefton_isolation_backends::runtime_executable::RuntimeExecutableRow,
) {
    use wefton_isolation_backends::runtime_executable::codex_executable_row;
    assert_eq!(row.runtime_version, B108_VERSION);
    assert_eq!(row.binary_hash, B108_EXE_DIGEST);
    assert_eq!(
        row.nested_gate_helpers,
        vec!["codex-code-mode-host".to_string(), "bwrap".to_string()]
    );
    assert_eq!(
        row.guest_executable_path,
        std::path::Path::new("/opt/wefton/codex")
    );
    assert_ne!(row, &codex_executable_row());
}

#[cfg(target_os = "linux")]
fn b108_machine_id() -> String {
    let value = std::fs::read_to_string("/etc/machine-id").expect(
        "B108 fixture needs /etc/machine-id (the production launch identity is machine-bound)",
    );
    let id = value.trim().to_ascii_lowercase();
    assert!(
        id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && !id.bytes().all(|b| b == b'0'),
        "B108 fixture needs a valid /etc/machine-id"
    );
    id
}

#[cfg(target_os = "linux")]
fn b108_reviewed() -> wefton_transports::session_rpc::ReviewedCodexIdentity {
    wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    }
}

#[cfg(target_os = "linux")]
struct B108Engine;

#[cfg(target_os = "linux")]
impl wefton_execution_ports::isolation_backend::IsolationBackend for B108Engine {
    fn engine_command(
        &self,
        _: &[String],
        _: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
    fn probe(
        &self,
        r: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_records::*;
        Ok(BackendProbeResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: BackendProbeStatus::Supported,
            backend_id: "bubblewrap".into(),
            observed_integration: None,
            os_version: None,
            interactive_session: InteractiveSessionStatus::Absent,
            capabilities: Vec::new(),
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }
    fn spawn(
        &self,
        _: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        unreachable!("the B108 bind check never starts a process")
    }
    fn network_apply(
        &self,
        _: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
    fn exec_bounded(
        &self,
        _: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
}

#[cfg(target_os = "linux")]
fn b108_execution(
    services: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    context: &wefton_feature_ports::commands::GlobalContext,
    state: &wefton_state_ports::compose::StateInputs,
    runner: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
) -> Result<wefton_cli::compose::ExecutionFactoryOutput, wefton_foundation::core_error::WeftonError>
{
    let (mut inputs, receipts) = super::execution_inputs::create(services, context, state, runner)?;
    inputs.backend = Arc::new(B108Engine);
    Ok((inputs, receipts))
}

#[cfg(target_os = "linux")]
fn b108_isolation(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::compose::{BoundService, bind_service};
    let reviewed = b108_reviewed();
    let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    let probes = Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state.state.clone(),
        execution.clock.clone(),
        vec![(&reviewed).into()],
    ));
    let issuer = Arc::new(
        super::version_issuer::VersionIssuer::new(
            state.state.clone(),
            execution.clock.clone(),
            probes,
        )
        .with_test_reviewed(reviewed.clone()),
    );
    let resolver = super::current_policy::ScopedCurrentPolicy::new(state.state.clone(), host)
        .with_admitted_identities(vec![(&reviewed).into()])
        .with_issuer(issuer);
    let coordinator = Arc::new(
        wefton_isolation::launch::isolation_coordinator(
            execution.backend.clone(),
            state.state.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
        )
        .with_current_policy(Arc::new(resolver)),
    );
    bind_service(services, BoundService::Isolation(coordinator.clone()))?;
    bind_service(services, BoundService::Authorization(coordinator))
}

#[cfg(target_os = "linux")]
pub(crate) struct B108Rig {
    pub state: Arc<dyn wefton_state_ports::store::StatePorts>,
    pub filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    pub services: Arc<wefton_feature_ports::compose::ServiceHandles>,
    pub request: wefton_contracts::platform_records::BackendSpawnRequest,
    pub owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
    pub process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub parent: wefton_contracts::child_env::ChildEnvironment,
    pub _set: wefton_cli::compose::ServiceSet,
    pub _root: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
fn b108_parent() -> wefton_contracts::child_env::ChildEnvironment {
    let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    wefton_contracts::child_env::allowlisted_env(&parent, &Default::default(), &[], &[])
        .expect("allowlisted parent")
}

#[cfg(target_os = "linux")]
pub(crate) fn b108_rig(runtime: &str) -> B108Rig {
    b108_rig_with_limits(runtime, None)
}

#[cfg(target_os = "linux")]
pub(crate) fn b108_rig_with_limits(
    runtime: &str,
    limits: Option<wefton_foundation::core_error::JsonValue>,
) -> B108Rig {
    b108_rig_with_limits_and_memory(runtime, limits, None)
}

#[cfg(target_os = "linux")]
pub(crate) fn b108_rig_with_limits_and_memory(
    runtime: &str,
    limits: Option<wefton_foundation::core_error::JsonValue>,
    sandbox_memory: Option<&str>,
) -> B108Rig {
    use wefton_contracts::turn_contract::TurnDeadline;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
    use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
    use wefton_state_ports::store::{AuditObligation, InsertRecord};

    let project = "proj_11111111111111111111111111111111";
    let root = tempfile::tempdir().expect("B108 temp data dir");
    let base = std::fs::canonicalize(root.path()).expect("canonical data dir");
    let repo = base.join("repo");
    std::fs::create_dir(&repo).expect("repo dir");
    std::fs::create_dir(base.join("locks")).expect("locks dir");
    std::fs::write(
        base.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .expect("sandbox record");
    let engine_path = base.join("engine-bin");
    std::fs::write(&engine_path, b"B108 engine").expect("engine file");
    let engine = std::fs::canonicalize(&engine_path).expect("canonical engine");

    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: base.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let set = match wefton_cli::compose::compose(
        &super::n01_compose::factories_with(b108_execution, b108_isolation),
        &context,
        None,
    ) {
        Ok(set) => set,
        Err(error) => panic!("B108 compose: {:?}", error.cause),
    };
    let handles = set.handles();
    let (state, filesystem) = {
        let inputs = set.state_inputs().expect("composed state");
        (inputs.state.clone(), inputs.filesystem.clone())
    };

    let text = |value: &str| JsonValue::String(value.into());
    let num = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let mut sandbox_fields = vec![
        ("runtime".to_string(), text(runtime)),
        ("executable".to_string(), text(&engine.to_string_lossy())),
        ("image".to_string(), text("name:tag")),
        ("network".to_string(), text("none")),
    ];
    if let Some(memory) = sandbox_memory {
        sandbox_fields.push(("memory".to_string(), text(memory)));
    }
    let sandbox = JsonValue::Object(sandbox_fields.into_iter().collect());
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("name".into(), text("b108")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    ("repo".into(), text(repo.to_str().expect("repo path"))),
                    (
                        "policy".into(),
                        JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect()),
                    ),
                    ("policyRevision".into(), num(1)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("project row");
    if let Some(patch) = limits {
        let execution = set.execution_inputs().expect("composed execution inputs");
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            state.clone(),
            execution.clock.clone(),
        ));
        let limits_store = wefton_projects::project_store::project_store(
            state.clone(),
            agents,
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (handles.clone(), handles.clone()),
            (handles.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    Arc::new(super::n01_project::FsPathProbe {
                        filesystem: filesystem.clone(),
                    }),
                    execution.child_environment.clone(),
                    "linux".into(),
                    execution.git_run.clone(),
                ),
            ),
        );
        wefton_projects::project_store::set_project_limits(
            &limits_store,
            "human:test",
            project,
            &patch,
            true,
            None,
        )
        .expect("seed worker memory limit through the product limits path");
    }
    let store = state.project_store(project).expect("project store");
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "agent".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("role".into(), text("worker")),
                    ("modelId".into(), text("model")),
                    ("effort".into(), text("high")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .expect("agent row");

    let mut scope =
        wefton_host_state::platform_scope::platform_scope(&base).expect("platform scope");
    let host = scope.clone();
    scope.project_id = Some(project.into());
    let launch = wefton_execution_ports::transport::LaunchScope {
        project_id: project.into(),
        agent_id: "agent".into(),
        session_id: "session".into(),
        mode: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
    };
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        project_id: project.into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    wefton_sessions::sessions::recovery_identity::claim_work(&work, store).expect("claim");
    let binary = base.join("fake-codex");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.180.0\n").expect("probe binary");
    let reviewed = b108_reviewed();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    super::startup_probe::probe_scope(
        state.as_ref(),
        clock.as_ref(),
        &launch,
        &binary,
        "0.180.0",
        &[(&reviewed).into()],
    )
    .expect("probe scope");
    let reader = Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        clock.clone(),
        vec![(&reviewed).into()],
    ));
    let issuer = Arc::new(
        super::version_issuer::VersionIssuer::new(state.clone(), clock.clone(), reader.clone())
            .with_test_reviewed(reviewed.clone()),
    );
    let current = |issuer: &Arc<super::version_issuer::VersionIssuer>| {
        super::current_policy::ScopedCurrentPolicy::new(state.clone(), host.clone())
            .with_admitted_identities(vec![(&reviewed).into()])
            .with_issuer(issuer.clone())
    };
    let planner = super::retained_plan::HostRetainedPlanner::new(
        state.clone(),
        clock.clone(),
        reader,
        issuer.clone(),
        current(&issuer),
        handles.clone(),
        Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
    );
    let process_owner = wefton_process::tree_supervision::native_tree_supervisor(false);
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let open = wefton_execution_ports::transport::RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: launch.clone(),
        runtime_id: "openai.codex".into(),
        mode: "app-server".into(),
        plugin_version: "0.163.0".into(),
        model: None,
        effort: None,
        write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
        cwd: repo.clone(),
        deadline: TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(10),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "session.run/run".into(),
        session_id: None,
        compact: false,
    };
    let process = process_owner
        .with_launch_cancellation(&open.cancellation_ref, cancelled.clone())
        .expect("cancellation slot");
    let need = RetainedLaunchNeed {
        work: &work,
        open: &open,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "op".into(),
            phase: "launch".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let lease_request = planner.lease_request(&need).expect("lease request");
    let held = wefton_foundation::redact::held_value_registry();
    let event = sanitize_audit_event(
        "human:test",
        "lease",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(
            [("outboxKey".into(), text("audit.obligation/6c65617365"))]
                .into_iter()
                .collect(),
        ),
        &held,
    )
    .expect("audit event");
    let obligations = vec![AuditObligation {
        key: "audit.obligation/6c65617365".into(),
        after_seq: 0,
        event,
    }];
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 1,
        max_steps: 20,
        max_elapsed: Duration::from_secs(5),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let barrier = base.join("locks/audit-obligations.lock");
    let scope_id = format!("{project}/agent/run");
    let updates = planner.updates(&work.scope);
    let lease = wefton_sessions::session_command::launch_commit::request_retained_launch_lease(
        updates.as_ref(),
        &lease_request,
        work.clone(),
        wefton_sessions::session_command::launch_commit::LaunchCommitInputs {
            state: state.as_ref(),
            scope_id: &scope_id,
            obligations: &obligations,
            barrier: &barrier,
            project_id: project,
            held: &held,
            budget: &mut budget,
            elapsed: &|| Duration::ZERO,
        },
    )
    .expect("lease");
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(lease.into_owned(state.clone()).expect("owner"));
    let request = planner
        .spawn_request(&need, owner.as_ref())
        .expect("spawn request");

    let machine_id = b108_machine_id();
    let data_dir_identity = scope.data_dir_identity.clone();
    let manifest = JsonValue::Object(
        [
            (
                "kind".into(),
                JsonValue::String("AgentRuntimePlugin".into()),
            ),
            (
                "metadata".into(),
                JsonValue::Object(
                    [("id".into(), JsonValue::String("openai.codex".into()))]
                        .into_iter()
                        .collect(),
                ),
            ),
        ]
        .into_iter()
        .collect(),
    );
    wefton_plugins::registry::n01_runtime_ready::mark_ready(
        filesystem.as_ref(),
        &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: "openai.codex",
            plugin_version: B108_VERSION,
            binary_path: &engine.to_string_lossy(),
            digest: B108_EXE_DIGEST,
            manifest: &manifest,
            actor: "human:b108",
            tested_at: UNIX_EPOCH,
            data_dir_identity: &data_dir_identity,
            schema_hash: Some("sha256:b108"),
            source_path: None,
            outside_sandbox: true,
        },
    )
    .expect("READY entry");
    let helper = |name: &str, relpath: &str, sha256: &str| {
        wefton_contracts::runtime_list::admissions::AdmittedHelper {
            name: name.into(),
            relpath: relpath.into(),
            sha256: sha256.into(),
        }
    };
    wefton_plugins::registry::n01_runtime_list_store::record_admission(
        filesystem.as_ref(),
        wefton_contracts::runtime_list::admissions::LocalAdmission {
            runtime_id: "openai.codex".into(),
            version: B108_VERSION.into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            admission: wefton_contracts::runtime_list::admissions::LocalKind::LocalVerified,
            executable_sha256: B108_EXE_DIGEST.into(),
            helpers: vec![
                helper(
                    "codex-code-mode-host",
                    "bin/codex-code-mode-host",
                    B108_HOST_DIGEST,
                ),
                helper("bwrap", "codex-resources/bwrap", B108_BWRAP_DIGEST),
                helper("rg", "codex-path/rg", B108_RG_DIGEST),
            ],
            protocol_id: "openai.codex.app-server.v2".into(),
            contract_digest: "sha256:b108".into(),
            vendor_evidence: Some(wefton_contracts::runtime_list::admissions::VendorEvidence {
                kind: "npm-registry-signature".into(),
                package: "@openai/codex".into(),
                npm_platform_version: format!("{B108_VERSION}-linux-x64"),
                integrity: "sha512-b108".into(),
                keyid: "b108-key".into(),
                signature: "b108-signature".into(),
            }),
            data_dir_identity,
            machine_id: Some(machine_id),
            actor: "human:b108".into(),
            confirmed_warning: None,
            snapshot: None,
            admitted_at: "2026-11-22T00:00:00Z".into(),
        },
    )
    .expect("admission record");

    B108Rig {
        state,
        filesystem,
        services: handles,
        request,
        owner,
        process,
        parent: b108_parent(),
        _set: set,
        _root: root,
    }
}

pub(crate) fn dump_0_171() -> DumpFiles {
    [
        schema_fixture!("0.171.0", "v1/InitializeParams.json"),
        schema_fixture!("0.171.0", "v1/InitializeResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnStartParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnInterruptParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartedNotification.json"),
        schema_fixture!("0.171.0", "v2/TurnCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/ItemCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/AgentMessageDeltaNotification.json"),
    ]
    .into_iter()
    .map(|(file, text)| (file.to_owned(), text.as_bytes().to_vec()))
    .collect()
}

pub(crate) fn dump_without_read_path(mut dump: DumpFiles) -> DumpFiles {
    let file = "v2/AgentMessageDeltaNotification.json";
    let mut value: serde_json::Value = serde_json::from_slice(&dump[file]).unwrap();
    value["properties"].as_object_mut().unwrap().remove("delta");
    dump.insert(file.into(), serde_json::to_vec(&value).unwrap());
    dump
}
