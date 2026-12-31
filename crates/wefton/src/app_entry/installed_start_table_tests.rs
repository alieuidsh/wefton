//! Every start of an installed program holds its shared lock: one table
//! over all entries, by type. Each arm holds the entry's install exclusive
//! and attempts the entry's real production start; the entry must refuse
//! without starting anything. An entry that goes past the one
//! [`start_installed`](wefton_isolation_backends::run_lease_sync::start_installed)
//! function proceeds under the exclusive hold and fails its arm. The
//! refusal happens before any spawn; the free path (the start works when
//! the install is free) is covered by each entry's own tests, and the
//! hold-across-lifetime by the turn, grandchild and killed-host tests.
//!
//! Turns (worker, reviewer, pi) drive the backend's spawn through fakes
//! that live in the backend crate, so their arms are the twin table in
//! `u_n01_r7_retained.rs`. The pi relay helper runs inside the pi turn's
//! locked sandbox; `lnx_d48_pi_plans` pins that shape.

use std::sync::Arc;
use std::time::Duration;

/// Every entry that starts an installed program from this crate,
/// exhaustively: adding an entry without an arm fails to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstalledEntry {
    Version,
    Help,
    Schema,
    AgyLogin,
    CommunityAdd,
    CommunityLogin,
    Acp,
    Usage,
    Login,
}

impl InstalledEntry {
    const ALL: [Self; 9] = [
        Self::Version,
        Self::Help,
        Self::Schema,
        Self::AgyLogin,
        Self::CommunityAdd,
        Self::CommunityLogin,
        Self::Acp,
        Self::Usage,
        Self::Login,
    ];
}

/// The entry's runtime, matching what its arm derives.
fn entry_runtime(entry: InstalledEntry) -> &'static str {
    match entry {
        InstalledEntry::AgyLogin => "google.agy",
        InstalledEntry::CommunityAdd | InstalledEntry::CommunityLogin => "unverified.demo",
        InstalledEntry::Acp => "github.copilot",
        _ => "openai.codex",
    }
}

/// The entry's binary digest, matching what its arm derives.
fn entry_digest(entry: InstalledEntry) -> String {
    use sha2::Digest;
    if matches!(
        entry,
        InstalledEntry::CommunityAdd | InstalledEntry::CommunityLogin
    ) {
        return community_script_sha256();
    }
    let bytes: &[u8] = match entry {
        InstalledEntry::Usage => b"#!/bin/sh\necho usage\n",
        InstalledEntry::Acp => return "c".repeat(64),
        InstalledEntry::Login => return "a".repeat(64),
        _ => FIXTURE_SCRIPT,
    };
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Runs with the install free, before the driver holds it exclusive.
/// Only the community login needs it: its admission is added first, and
/// the login itself succeeds free, so the arm cannot pass vacuously.
fn prepare_entry(entry: InstalledEntry, data: &std::path::Path) {
    if entry == InstalledEntry::CommunityLogin && !super::runtime_test_support::bwrap_unavailable()
    {
        let (_dir, args, _pin) = community_setup(data, "table-login");
        let context = community_context(data);
        let mut out = Vec::new();
        crate::commands::runtime_community::runtime_community_command::run(
            &args, &context, &mut out,
        )
        .expect("the login arm adds its admission first");
        let args: Vec<String> = [
            "runtime",
            "community",
            "login",
            "--runtime",
            "unverified.demo",
        ]
        .iter()
        .map(|word| word.to_string())
        .collect();
        let mut out = Vec::new();
        crate::commands::runtime_community::runtime_community_command::run(
            &args, &context, &mut out,
        )
        .expect("the login arm succeeds while its install is free");
    }
}

/// A probe launcher that answers canned and records every call: the arms
/// prove the production probe path refuses before the launcher runs.
struct RecordingIsolated {
    calls: std::sync::Mutex<Vec<String>>,
}

impl RecordingIsolated {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, what: &str) {
        self.calls.lock().unwrap().push(what.to_owned());
    }
}

impl super::runtime_isolated::IsolatedRuntimePort for RecordingIsolated {
    fn agy_login_status(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> bool {
        self.record("agy_login_status");
        true
    }

    fn version_line(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<String, &'static str> {
        self.record("version_line");
        Ok("codex-cli 0.1.0".to_owned())
    }

    fn schema_files(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        _timeout: Duration,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
        self.record("schema_files");
        Ok(files
            .iter()
            .map(|file| ((*file).to_owned(), b"{}".to_vec()))
            .collect())
    }

    fn help_surface(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        self.record("help_surface");
        Ok(b"fixture --help".to_vec())
    }
}

/// Attempt the entry's real production start against `data` with the
/// install held exclusive by the driver. Ok means the entry started
/// something (or would have); Err means it refused. Probe arms first run
/// free, so the arm cannot pass because its own setup is broken.
fn start_entry(entry: InstalledEntry, data: &std::path::Path) -> Result<(), String> {
    match entry {
        InstalledEntry::Version => {
            // The production version path, `read_version`, wraps its
            // launcher internally: callers cannot go past it.
            let candidate = probe_candidate(data);
            let free_data = tempfile::tempdir().unwrap();
            let free = RecordingIsolated::new();
            let version = super::host_probe::read_version(
                free_data.path(),
                free.as_ref(),
                Duration::from_secs(5),
                entry_runtime(entry),
                &candidate,
                false,
            )
            .expect("the version probe runs while its install is free");
            assert_eq!(version, "0.1.0");
            assert_eq!(free.calls(), vec!["version_line".to_owned()]);
            let busy = RecordingIsolated::new();
            let refused = super::host_probe::read_version(
                data,
                busy.as_ref(),
                Duration::from_secs(5),
                entry_runtime(entry),
                &candidate,
                false,
            );
            assert!(refused.is_err(), "the version probe ran past the lock");
            assert!(busy.calls().is_empty(), "the launcher ran while busy");
            Err("read_version refused".to_owned())
        }
        InstalledEntry::Help => {
            let candidate = probe_candidate(data);
            let free_data = tempfile::tempdir().unwrap();
            let free = RecordingIsolated::new();
            let free_probe = locked_probe(free.clone(), free_data.path(), entry_runtime(entry));
            free_probe
                .help_surface(&candidate, Duration::from_secs(5))
                .expect("the help probe runs while its install is free");
            assert_eq!(free.calls(), vec!["help_surface".to_owned()]);
            let busy = RecordingIsolated::new();
            let busy_probe = locked_probe(busy.clone(), data, entry_runtime(entry));
            let refused = busy_probe.help_surface(&candidate, Duration::from_secs(5));
            assert!(refused.is_err(), "the help probe ran past the lock");
            assert!(busy.calls().is_empty(), "the launcher ran while busy");
            Err("help_surface refused".to_owned())
        }
        InstalledEntry::Schema => {
            let candidate = probe_candidate(data);
            let free_data = tempfile::tempdir().unwrap();
            let free = RecordingIsolated::new();
            let free_probe = locked_probe(free.clone(), free_data.path(), entry_runtime(entry));
            free_probe
                .schema_files(&candidate, &["/schema"], Duration::from_secs(5))
                .expect("the schema probe runs while its install is free");
            assert_eq!(free.calls(), vec!["schema_files".to_owned()]);
            let busy = RecordingIsolated::new();
            let busy_probe = locked_probe(busy.clone(), data, entry_runtime(entry));
            let refused = busy_probe.schema_files(&candidate, &["/schema"], Duration::from_secs(5));
            assert!(refused.is_err(), "the schema probe ran past the lock");
            assert!(busy.calls().is_empty(), "the launcher ran while busy");
            Err("schema_files refused".to_owned())
        }
        InstalledEntry::AgyLogin => {
            let candidate = probe_candidate(data);
            let free_data = tempfile::tempdir().unwrap();
            let free = RecordingIsolated::new();
            let free_probe = locked_probe(free.clone(), free_data.path(), entry_runtime(entry));
            assert!(
                free_probe.agy_login_status(&candidate, Duration::from_secs(5)),
                "the login probe runs while its install is free"
            );
            assert_eq!(free.calls(), vec!["agy_login_status".to_owned()]);
            let busy = RecordingIsolated::new();
            let busy_probe = locked_probe(busy.clone(), data, entry_runtime(entry));
            assert!(
                !busy_probe.agy_login_status(&candidate, Duration::from_secs(5)),
                "the login probe ran past the lock"
            );
            assert!(busy.calls().is_empty(), "the launcher ran while busy");
            Err("agy_login_status refused".to_owned())
        }
        InstalledEntry::CommunityAdd => community_add(data),
        InstalledEntry::CommunityLogin => community_login(data),
        InstalledEntry::Acp => acp_probe(data),
        InstalledEntry::Usage => usage_query(data),
        InstalledEntry::Login => {
            let error = crate::login_command::sign_in_start_guard(
                data,
                entry_runtime(entry),
                &entry_digest(entry),
                "codex",
            )
            .expect_err("the login refuses while its install is held");
            assert_eq!(
                error.code,
                wefton_foundation::core_error::ErrorCode::Conflict,
                "{}",
                error.message
            );
            assert!(
                error.message.contains("openai.codex")
                    && error.message.contains("wefton login codex"),
                "{}",
                error.message
            );
            Err(error.message)
        }
    }
}

fn locked_probe(
    inner: Arc<RecordingIsolated>,
    data: &std::path::Path,
    runtime: &str,
) -> Arc<dyn super::runtime_isolated::IsolatedRuntimePort> {
    super::runtime_isolated::LockedIsolatedLaunch::wrap(
        inner,
        data.to_path_buf(),
        runtime.to_owned(),
    )
}

/// A fake installed CLI answering every probe, so an entry that goes
/// past the lock succeeds (and fails its arm) instead of failing closed.
const FIXTURE_SCRIPT: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"auth\" ]; then\n  echo \"token: fixture\"\n  exit 0\nfi\necho fixture 1.0\n";

fn probe_candidate(data: &std::path::Path) -> super::host_admission::AdmittedCandidate {
    // No file on disk: the wrapper reads only the digest, and the
    // recording launcher never spawns.
    let fixture = data.join("fixture-cli");
    super::host_admission::AdmittedCandidate::new(
        fixture.clone(),
        fixture.to_string_lossy().into_owned(),
        entry_digest(InstalledEntry::Version),
        None,
    )
}

fn community_context(data: &std::path::Path) -> wefton_feature_ports::commands::GlobalContext {
    wefton_feature_ports::commands::GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: Some("human:tester".into()),
        project: None,
        json_output: true,
        platform: "linux".into(),
    }
}

const COMMUNITY_MANIFEST: &str = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"version":{"args":["--version"],"pattern":"(\\d+\\.\\d+\\.\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;

/// The candidate the community arms add: byte-identical to the
/// `installed_add_tests` fixture, answering `--version` and the ACP
/// `initialize` handshake. The sentinel path is fixed (no pid): the
/// driver's digest must match these exact bytes, and the table's arms
/// run one after another, so one name is safe here.
const COMMUNITY_SCRIPT: &str = r#"#!/bin/sh
# CANDIDATE_ENV_CHECK
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "demo-acp 1.2.3"
        exit 0
    fi
done
# Write a host sentinel attempt: inside bwrap the root is read-only, so
# this must never appear on the host outside the scratch work dir.
: > __HOST_SENTINEL__ 2>/dev/null || true
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*|*'"method": "initialize"'*)
            id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\).*/\1/p')
            if [ -z "$id" ]; then
                id=$(printf '%s' "$line" | sed -n 's/"id":[[:space:]]*\([0-9][0-9]*\).*/\1/p')
            fi
            [ -n "$id" ] || continue
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"demo-acp","version":"1.2.3"},"agentCapabilities":{"loadSession":false}}}\n' "$id"
            ;;
    esac
done
exit 0
"#;

/// This table's only host-sentinel name: no other test uses it, and the
/// arms run in sequence.
const COMMUNITY_SENTINEL: &str = "/tmp/wefton-community-host-sentinel-table";

fn community_script_bytes() -> Vec<u8> {
    COMMUNITY_SCRIPT
        .replace("__HOST_SENTINEL__", COMMUNITY_SENTINEL)
        .into_bytes()
}

fn community_script_sha256() -> String {
    use sha2::Digest;
    sha2::Sha256::digest(community_script_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn community_setup(data: &std::path::Path, tag: &str) -> (std::path::PathBuf, Vec<String>, String) {
    let dir = data.join(format!("community-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest_path = dir.join("manifest.json");
    std::fs::write(&manifest_path, COMMUNITY_MANIFEST).unwrap();
    let script = community_script_bytes();
    let binary_path = dir.join("fake-acp");
    std::fs::write(&binary_path, &script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let pin: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&script)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let args: Vec<String> = [
        "runtime",
        "community",
        "add",
        "--manifest",
        manifest_path.to_str().unwrap(),
        "--runtime-binary",
        binary_path.to_str().unwrap(),
        "--pin-sha256",
        &pin,
        "--accept-unverified",
        "--actor",
        "human:tester",
        "--json",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    (dir, args, pin)
}

fn community_add(data: &std::path::Path) -> Result<(), String> {
    if super::runtime_test_support::bwrap_unavailable() {
        eprintln!("SKIP CommunityAdd: no working bwrap on this host");
        return Err("skipped".to_owned());
    }
    // Free first, so the arm cannot pass on a broken fixture.
    let free_data = tempfile::tempdir().unwrap();
    let (_dir, free_args, _pin) = community_setup(free_data.path(), "table-add-free");
    let mut out = Vec::new();
    crate::commands::runtime_community::runtime_community_command::run(
        &free_args,
        &community_context(free_data.path()),
        &mut out,
    )
    .expect("the add runs while its install is free");
    let (_dir, args, _pin) = community_setup(data, "table-add");
    let mut out = Vec::new();
    let error = crate::commands::runtime_community::runtime_community_command::run(
        &args,
        &community_context(data),
        &mut out,
    )
    .expect_err("the add refuses while its install is held");
    assert!(
        !data.join("community-admissions.json").exists(),
        "the refused add wrote an admission"
    );
    Err(error.message)
}

fn community_login(data: &std::path::Path) -> Result<(), String> {
    if super::runtime_test_support::bwrap_unavailable() {
        eprintln!("SKIP CommunityLogin: no working bwrap on this host");
        return Err("skipped".to_owned());
    }
    let args: Vec<String> = [
        "runtime",
        "community",
        "login",
        "--runtime",
        "unverified.demo",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let mut out = Vec::new();
    let error = crate::commands::runtime_community::runtime_community_command::run(
        &args,
        &community_context(data),
        &mut out,
    )
    .expect_err("the login refuses while its install is held");
    Err(error.message)
}

fn acp_probe(data: &std::path::Path) -> Result<(), String> {
    let manifest = wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap();
    let isolation = super::runtime_isolated::BubblewrapRuntimeLaunch::new(
        "/usr/bin/bwrap".into(),
        data.join("scratch"),
    );
    let install = format!("host-{}", entry_digest(InstalledEntry::Acp));
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let error = super::acp_discovery::reviewed_probe(
        &isolation,
        data,
        &install,
        data,
        &data.join("stand-in"),
        &manifest,
        None,
        None,
        process,
    )
    .expect_err("the ACP probe refuses while its install is held");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "install_busy".into()
        )),
        "{}",
        error.message
    );
    Err(error.message)
}

fn usage_query(data: &std::path::Path) -> Result<(), String> {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    let request = || wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest {
        project_id: "project-table".to_owned(),
        runtime_id: entry_runtime(InstalledEntry::Usage).to_owned(),
        launch_context_ref: "context-table".to_owned(),
        effective_os_identity: "user-table".to_owned(),
        executable: "usage-cli".to_owned(),
        args: Vec::new(),
        stdin: Vec::new(),
        credential_reference: None,
        access_requirements: Vec::new(),
        timeout_ms: 5_000,
        until: None,
        executable_digest: Some(entry_digest(InstalledEntry::Usage)),
        turn: None,
    };
    let reason = |error: &wefton_foundation::core_error::WeftonError| {
        error
            .details
            .get("reason")
            .cloned()
            .unwrap_or(wefton_foundation::core_error::JsonValue::Null)
    };
    // Free first: the guard runs before validation, so this reason proves
    // the guard passed and the request is otherwise well formed.
    let free_data = tempfile::tempdir().unwrap();
    let free_backend = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend
        .with_usage_data_dir(free_data.path().to_path_buf());
    let free_error = free_backend
        .run_usage_query(&request())
        .expect_err("the free usage source refuses past its guard");
    assert_eq!(
        reason(&free_error),
        wefton_foundation::core_error::JsonValue::String(
            "usage_scoped_launcher_unavailable".into()
        ),
        "{}",
        free_error.message
    );
    let backend = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend
        .with_usage_data_dir(data.to_path_buf());
    let error = backend
        .run_usage_query(&request())
        .expect_err("the usage source refuses while its install is held");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "usage_source_busy".into()
        )),
        "{}",
        error.message
    );
    Err(error.message)
}

/// The one door refuses what it cannot guard: an empty runtime or
/// install name, or a data folder that is not a folder. Never "no lock".
#[test]
fn the_door_refuses_empty_identity_and_missing_dirs() {
    use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    for start in [
        InstalledStart {
            data_dir: data.clone(),
            runtime: String::new(),
            install: "host-x".to_owned(),
        },
        InstalledStart {
            data_dir: data.clone(),
            runtime: "openai.codex".to_owned(),
            install: String::new(),
        },
        InstalledStart {
            data_dir: dir.path().join("missing"),
            runtime: "openai.codex".to_owned(),
            install: "host-x".to_owned(),
        },
    ] {
        assert!(
            start_installed(&start).is_err(),
            "refused, never no lock: {start:?}"
        );
    }
    start_installed(&InstalledStart {
        data_dir: data,
        runtime: "openai.codex".to_owned(),
        install: "host-x".to_owned(),
    })
    .expect("a valid start still works");
}

#[test]
fn every_entry_refuses_while_its_install_is_held_exclusive() {
    for entry in InstalledEntry::ALL {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        prepare_entry(entry, &data);
        let install = format!("host-{}", entry_digest(entry));
        let _held = wefton_host_state::run_locks::take_exclusive(
            &data,
            &wefton_host_state::run_locks::run_key(entry_runtime(entry), &install),
        )
        .unwrap();
        let refused = start_entry(entry, &data);
        assert!(
            refused.is_err(),
            "{entry:?} started its program past the shared lock"
        );
    }
}
