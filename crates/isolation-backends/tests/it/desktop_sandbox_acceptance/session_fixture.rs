//! Live session harness, guest CLI runner, and host leak scans.
use super::*;

/// Guest runner: the fixture runtime's `command/exec` answers with an
/// exit code only, so CLI output goes through here — run argv[1:] with
/// output captured, and report code, tail, and error to `/work/out.json`.
/// The runner itself always exits 0 once it ran (its own crash is an
/// exec failure instead).
const CLI_RUNNER: &str = r#"
import json, subprocess, sys
try:
    done = subprocess.run(
        sys.argv[1:], stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        timeout=120)
    out = {"code": done.returncode,
           "out": done.stdout.decode("utf-8", "replace")[-4000:],
           "err": done.stderr.decode("utf-8", "replace")[-4000:]}
except subprocess.TimeoutExpired as error:
    out = {"code": -9,
           "out": (error.stdout or b"").decode("utf-8", "replace")[-4000:],
           "err": "TIMEOUT"}
with open("/work/out.json", "w") as handle:
    json.dump(out, handle)
"#;

/// A live production session: the backend, its request and tree, the
/// fixture runtime's stdio, the supervisor port (deadline waits, cancel
/// reads), the channel held open, and the host paths of the sandbox's
/// binds. `data_temp` is `None` when the session borrows another
/// session's data dir (the cross-talk test), which only the owner removes.
pub(super) struct Session {
    pub(super) backend: wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend,
    pub(super) process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub(super) request: BackendSpawnRequest,
    pub(super) tree: ProcessTreeIdentity,
    stdin: Option<Box<dyn Write + Send>>,
    replies: std::sync::mpsc::Receiver<Value>,
    reader: Option<std::thread::JoinHandle<()>>,
    next_id: i64,
    pub(super) work: PathBuf,
    pub(super) install: PathBuf,
    pub(super) cancel: wefton_process::tree_supervision::CancellationSignal,
    // Held for its `Drop` (which removes the socket dir at session end),
    // never read: while the session runs, the path must keep existing.
    #[allow(dead_code)]
    channel: Option<ChannelMount>,
    pub(super) data: PathBuf,
    pub(super) agent_leaf: PathBuf,
    data_temp: Option<PathBuf>,
}

/// The test's end of the turn's channel: a mode-0600 socket under `/tmp`,
/// opened exactly like the production opener
/// (`worker_cli::open_with_paths`) minus its serve loop — the desktop
/// verbs run locally and never RPC, so nothing serves the socket; its
/// presence is the launcher-made channel fact the worker entry reads.
struct ChannelMount {
    dir: PathBuf,
    _listener: std::os::unix::net::UnixListener,
}

impl Drop for ChannelMount {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Open the turn's channel: the bound helper is this process's own
/// executable (in production the wefton supervisor; here the test binary,
/// which the guest never executes — the CLI under test is staged on
/// `/work`). The bind refuses any tree outside this turn's scope, like
/// the production bind.
fn open_channel(
    request: &BackendSpawnRequest,
) -> (
    wefton_isolation_backends::worker_cli_mount::WorkerCliMount,
    ChannelMount,
) {
    use std::os::unix::fs::DirBuilderExt;
    let unique = format!(
        "wefton-channel-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let dir = Path::new("/tmp").join(unique);
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let socket = dir.join("cli.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
    let scope = request.scope.clone();
    let mount = wefton_isolation_backends::worker_cli_mount::WorkerCliMount {
        socket,
        executable,
        // No tool servers: the desktop verbs run locally and never RPC.
        tool_servers: Vec::new(),
        bind_tree: Box::new(move |tree, _| tree.scope == scope),
    };
    (
        mount,
        ChannelMount {
            dir,
            _listener: listener,
        },
    )
}

/// Test authorization: the work dir as cwd plus one state bind. Unlike the
/// cargo-target fixture (whose state lives outside the data dir), our
/// agent-state leaf sits under the data root, where a second bind would
/// trip `worker_data_bind_denied`; the credential file rides inside the
/// single read-write bind instead.
struct StateAuthorization {
    work: PathBuf,
    state: PathBuf,
}

impl LinuxAuthorizationPort for StateAuthorization {
    fn acquire_authorized_values(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        let auth = "/var/lib/wefton-state/auth.json";
        Ok(Box::new(crate::common::Authorized(
            Script {
                calls: Default::default(),
                drops: Default::default(),
                budget: Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX)),
                fail: 0,
                class: PlatformErrorClass::IoError,
                reason: "fixture",
                retained: Default::default(),
                strict_sign_in: false,
            },
            LinuxAuthorizedValues {
                host_cwd: self.work.clone(),
                runtime_cwd: "/work".into(),
                state_identity: self.state.to_str().unwrap().into(),
                mounts: vec![LinuxBind {
                    source_identity: self.state.to_str().unwrap().into(),
                    source: self.state.clone(),
                    destination: "/var/lib/wefton-state".into(),
                    access: LinuxMountAccess::ReadWrite,
                }],
                credential: LinuxCredentialProjection {
                    store_access_ref: "fixture".into(),
                    destination: auth.into(),
                    state_link: auth.into(),
                    link_target: auth.into(),
                },
                launcher_environment: Default::default(),
                runtime_environment: [("CODEX_HOME".into(), "/var/lib/wefton-state".into())].into(),
            },
        )))
    }
}

/// A unique scratch dir (removed by the session teardown below).
pub(super) fn scratch_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-desktop-sandbox-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Poll `found` until it reads empty: stopping a tree is asynchronous,
/// so the "nothing left" asserts wait for the kernel instead of racing
/// it. Panics past `secs` with the stragglers still listed.
pub(super) fn poll_empty(label: &str, secs: u64, found: impl Fn() -> Vec<u32>) {
    let deadline = Instant::now() + Duration::from_secs(secs.max(60));
    loop {
        let rest = found();
        if rest.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: still alive past the deadline: {rest:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Poll until `pid` is gone (or the deadline passes with it listed).
pub(super) fn poll_gone(label: &str, secs: u64, pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(secs.max(60));
    loop {
        if !wefton_desktop::pid_alive(pid) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: pid {pid} still alive past the deadline"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Session {
    /// Launch through the production path with `variant` in the launch
    /// record (`desktop` or `plain`) on the given network posture. Holds
    /// the desktop lock across the spawn only, so the two-session test
    /// can hold two live sessions at once.
    pub(super) fn launch(
        label: &str,
        variant: &str,
        mode: NetworkMode,
        control: LinuxNetworkControl,
    ) -> Self {
        Self::launch_as(label, variant, mode, control, "worker")
    }

    /// Launch as `role` (worker by default above): read-only roles launch
    /// read-only, as the launch admits them.
    pub(super) fn launch_as(
        label: &str,
        variant: &str,
        mode: NetworkMode,
        control: LinuxNetworkControl,
        role: &str,
    ) -> Self {
        let _held = DesktopLock::acquire();
        Self::launch_locked(label, variant, mode, control, role, None, "agent-a")
    }

    /// Launch onto a borrowed data dir under another agent leaf (the
    /// cross-talk test): the borrower never removes the dir.
    pub(super) fn launch_shared(
        label: &str,
        variant: &str,
        mode: NetworkMode,
        control: LinuxNetworkControl,
        role: &str,
        data: &Path,
        agent: &str,
    ) -> Self {
        let _held = DesktopLock::acquire();
        Self::launch_locked(label, variant, mode, control, role, Some(data), agent)
    }

    fn launch_locked(
        label: &str,
        variant: &str,
        mode: NetworkMode,
        control: LinuxNetworkControl,
        role: &str,
        shared_data: Option<&Path>,
        agent: &str,
    ) -> Self {
        // The session label doubles as the fixture layout: the synthetic
        // root embeds it, so two live sessions never share (and wipe)
        // one install.
        let fixture = real_iso_fixture("WEFTON_TEST_R12_CODEX_DIR", label);
        let install = fixture.install.clone();
        let reviewed = fixture.identity.clone();
        let data_temp = shared_data.is_none().then(|| scratch_dir(label));
        let data = match (&data_temp, shared_data) {
            (Some(temp), _) => temp.canonicalize().unwrap(),
            (None, Some(shared)) => shared.canonicalize().unwrap(),
            (None, None) => unreachable!("owned sessions always make a dir"),
        };
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({"answers": {"variant": variant}}).to_string(),
        )
        .unwrap();
        let agent_leaf = data.join("agent-state").join(agent).join("codex");
        std::fs::create_dir_all(&agent_leaf).unwrap();
        std::fs::write(agent_leaf.join("auth.json"), "{}").unwrap();
        let work = install.join(format!("{label}-work"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o700)).unwrap();

        let (process, cancel) = wefton_process::tree_supervision::native_tree_supervisor(false)
            .for_cancellation_run()
            .unwrap();
        let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(process);
        let mut request = spawn_request(vec![work.to_str().unwrap().into()]);
        request.scope.data_dir_identity = data.to_str().unwrap().into();
        request.scope.user_identity = format!("uid:{}", std::fs::metadata(&install).unwrap().uid());
        request.work.scope = request.scope.clone();
        request.version.scope = request.scope.clone();
        request.policy.scope = request.scope.clone();
        request.lease.scope = request.scope.clone();
        request.cancel_ref = cancel.reference().into();
        request.policy.work_access = match role {
            "worker" | "engineer" => "rw",
            _ => "ro",
        }
        .into();
        request.policy.role = role.into();
        request.policy.network.mode = mode;
        request.work.mode = "foreground".into();
        request.deadline.remaining_ms = 300_000;
        request.version.selected_version = reviewed.runtime_version.into();
        request.version.canonical_executable_identity =
            install.join("bin/codex").to_str().unwrap().into();
        request.version.capability_record_ref = request.version.verification_record_ref.clone();
        request.policy.version_evidence = Some(LaunchVersionEvidence {
            runtime_id: reviewed.runtime_id.into(),
            runtime_version: reviewed.runtime_version.into(),
            schema_hash: reviewed.schema_hash.into(),
            binary_hash: reviewed.binary_hash.into(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: std::time::SystemTime::now() + Duration::from_secs(300),
        });
        let binding = || LinuxAdmissionBinding {
            scope: request.scope.clone(),
            request_id: request.request_id.clone(),
            attempt_id: request.work.attempt_id.clone(),
            policy_revision: request.policy.policy_revision,
            runtime_id: request.runtime_id.clone(),
            mode: request.mode.clone(),
            install_id: request.version.install_id.clone(),
        };
        let inputs = LinuxLaunchInputs {
            admissions: LinuxControlAdmissions {
                mount: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: Vec::new(),
                }),
                network: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control,
                }),
                resource: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxResourceControl {
                        cgroup: PathBuf::new(),
                    },
                }),
                native_control: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxNativeControl {
                        inherited_fds: Vec::new(),
                    },
                }),
            },
            profiles: Arc::new(
                wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
                    "profile-fixture".into(),
                    "argv-fixture".into(),
                    "settings".into(),
                    "openai.codex".into(),
                    "app-server".into(),
                    Arc::new(Catalog),
                )
                .unwrap(),
            ),
            executables: Arc::new(
                wefton_isolation_backends::runtime_executable::RuntimeExecutableOwner::new(
                    Arc::new(
                        wefton_host_state::fs_boundary::host_filesystem_adapter(&install).unwrap(),
                    ),
                    "/usr/bin/bwrap".into(),
                    wefton_isolation_backends::runtime_executable::codex_admitted_row(&reviewed),
                )
                .unwrap(),
            ),
            authorization: Arc::new(StateAuthorization {
                work: work.clone(),
                state: agent_leaf.clone(),
            }),
            stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
        };
        let masked = data.clone();
        let backend = wefton_isolation_backends::linux_bubblewrap::with_launch_inputs(
            process.clone(),
            inputs,
            None,
        )
        .with_scope_limits(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                .unwrap(),
        )
        .with_work_ref("desktop-probe")
        .with_verified_outer_boundary()
        .with_host_masks(Arc::new(move |_| {
            Ok(vec![
                wefton_isolation_backends::linux_bubblewrap::HostMask {
                    path: masked.clone(),
                    directory: true,
                    from: None,
                },
            ])
        }));
        // The turn's channel rides the production mount for exactly the
        // roles the launch table names (worker, engineer, reviewer,
        // researcher) — the display rule narrows that further itself.
        let (channel, backend) = if wefton_isolation_backends::launch_table::endpoint_for(
            wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
            role,
        ) {
            let (mount, held) = open_channel(&request);
            (Some(held), backend.with_worker_cli(mount))
        } else {
            (None, backend)
        };
        let result = backend.spawn(&request);
        let BackendLaunchResult::Started(started) = result else {
            panic!("{label}: the sandbox did not launch: {result:?}")
        };
        assert!(
            backend.outer_bubblewrap_verified(&started),
            "{label}: outer sandbox verification failed"
        );
        let child = backend
            .take_stdio(&request, &started.tree, &started.stdio_refs)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stdout = child.stdout;
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(message);
                }
            }
        });
        let mut session = Self {
            backend,
            process,
            request,
            tree: started.tree.clone(),
            stdin: Some(child.stdin),
            replies: rx,
            reader: Some(reader),
            next_id: 0,
            work,
            install,
            cancel,
            channel,
            data: data.clone(),
            agent_leaf,
            data_temp,
        };
        let hello = session.call(
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"wefton-g21-desktop","version":"1"}}}),
        );
        assert!(
            hello.is_some_and(|reply| reply.get("result").is_some()),
            "{label}: the fixture runtime did not answer initialize"
        );
        let _ = session.call(json!({"method":"initialized"}));
        session
    }

    /// One JSON-RPC round trip; `initialized` (no id) fires and forgets.
    fn call(&mut self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned();
        writeln!(self.stdin.as_mut().expect("stdin open"), "{message}").ok()?;
        self.stdin.as_mut().expect("stdin open").flush().ok()?;
        let id = id?;
        let stop = Instant::now() + Duration::from_secs(120);
        loop {
            let reply = self
                .replies
                .recv_timeout(stop.saturating_duration_since(Instant::now()))
                .ok()?;
            if reply.get("id") == Some(&id) {
                return Some(reply);
            }
        }
    }

    /// Run `command` in the sandbox via the fixture runtime; returns the
    /// exit code. The runtime runs no shell: absolute binary, argv words.
    pub(super) fn exec(&mut self, label: &str, command: Vec<&str>) -> i64 {
        let id = {
            let id = self.next_id + 1;
            self.next_id = id;
            id
        };
        let reply = self
            .call(json!({
                "id": id,
                "method": "command/exec",
                "params": {
                    "command": command,
                    "cwd": "/work",
                    "sandboxPolicy": {"type": "dangerFullAccess"},
                    "timeoutMs": 60000,
                },
            }))
            .unwrap_or_else(|| panic!("{label}: no command/exec response"));
        reply["result"]["exitCode"]
            .as_i64()
            .unwrap_or_else(|| panic!("{label}: command/exec without an exit code: {reply}"))
    }

    pub(super) fn write_probe(&self, name: &str, body: &str) {
        std::fs::write(self.work.join(name), body).unwrap();
    }

    pub(super) fn read_probe(&self) -> Value {
        let text = std::fs::read_to_string(self.work.join("probe.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// Run `command` through the CLI runner and read back its report
    /// (`code`, `out`, `err`): the fixture answers an exec with an exit
    /// code only, so guest output travels via `/work/out.json`.
    pub(super) fn exec_output(&mut self, label: &str, command: &[String]) -> Value {
        self.write_probe("run.py", CLI_RUNNER);
        let mut full = vec!["/usr/bin/python3", "/work/run.py"];
        full.extend(command.iter().map(String::as_str));
        let code = self.exec(label, full);
        let out = std::fs::read_to_string(self.work.join("out.json"))
            .unwrap_or_else(|_| panic!("{label}: the runner never reported (exec {code})"));
        assert_eq!(code, 0, "{label}: the runner crashed: {out}");
        serde_json::from_str(&out).unwrap()
    }

    /// Stage the freshly built `wefton` binary at guest `/work/wefton`
    /// (a host-side copy into the work bind; the guest root is read-only).
    /// Returns the guest path.
    pub(super) fn stage_wefton(&self, binary: &Path) -> String {
        let staged = self.work.join("wefton");
        std::fs::copy(binary, &staged).unwrap();
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
        "/work/wefton".to_owned()
    }

    /// Full teardown: stop the tree, drop stdio, join the reader, close
    /// (the supervision verifies the tree is empty), and remove the
    /// fixture install plus the owned data dir, if any. The session
    /// record goes before the data dir: its path hashes the canonical
    /// dir, which is unhashable once removed.
    pub(super) fn close(mut self) {
        self.backend.stop(&self.request, &self.tree).unwrap();
        drop(self.stdin.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.backend.close(&self.request, &self.tree).unwrap();
        let _ = std::fs::remove_dir_all(&self.install);
        if let Some(data) = &self.data_temp {
            remove_session_record(&self.data);
            let _ = std::fs::remove_dir_all(data);
        }
    }

    /// Teardown after the test already killed part of the tree itself:
    /// stop what remains, drop stdio, join the reader, close, and clean
    /// the fixture dirs. Returns the close result for the test to assert.
    /// Tests assert their "nothing left" BEFORE calling this.
    pub(super) fn close_after_kill(mut self) -> Result<(), WeftonError> {
        self.backend.stop(&self.request, &self.tree).unwrap();
        drop(self.stdin.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let result = self.backend.close(&self.request, &self.tree);
        let _ = std::fs::remove_dir_all(&self.install);
        if let Some(data) = &self.data_temp {
            remove_session_record(&self.data);
            let _ = std::fs::remove_dir_all(data);
        }
        result.map(|_| ())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Backstop for owned data dirs when a test fails before `close`:
        // the record lives outside the data dir, so it would survive the
        // dir removal. Borrowed dirs belong to the test, which reads the
        // record after close. After `close` the dir is gone and the
        // removal below resolves to nothing, so this is a no-op then.
        if self.data_temp.is_some() {
            remove_session_record(&self.data);
        }
    }
}

/// Host `/proc` scan for display servers that escaped a session: a live
/// (never zombie) `Xvfb` on a test display without an `-auth` word (the
/// engine always passes one, so the desktop-crate live suite never
/// matches; the host's own server is `:0`). The sandbox tests below run
/// one session at a time, so any match after close is a leak from the
/// test at hand.
pub(super) fn leaked_bare_xvfb() -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let mut words = text.split_whitespace();
        let program = words.next().unwrap_or_default();
        if program.rsplit('/').next().unwrap_or(program) != "Xvfb" {
            continue;
        }
        if text.contains("-auth") {
            continue;
        }
        let display = words.next().unwrap_or_default();
        let number: u32 = display
            .strip_prefix(':')
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0);
        if !(10..100).contains(&number) {
            continue;
        }
        if wefton_desktop::pid_alive(pid) {
            out.push(pid);
        }
    }
    out
}

/// Host `/proc` scan for worker-driven display servers: a live `Xvfb`
/// whose authority is the fixed sandbox runtime path (the desktop-crate
/// live suite uses tempdir authorities, so it never matches).
pub(super) fn leaked_worker_xvfb() -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let mut words = text.split_whitespace();
        let program = words.next().unwrap_or_default();
        if program.rsplit('/').next().unwrap_or(program) != "Xvfb" {
            continue;
        }
        if !text.contains("-auth /tmp/wefton-desktop/Xauthority") {
            continue;
        }
        if wefton_desktop::pid_alive(pid) {
            out.push(pid);
        }
    }
    out
}

/// Host pids whose command line mentions `needle` (bwrap or the fixture
/// runtime of the session at hand).
pub(super) fn host_procs_with(needle: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        if String::from_utf8_lossy(&cmdline)
            .replace('\0', " ")
            .contains(needle)
        {
            out.push(pid);
        }
    }
    out
}

/// Live (never zombie) host pids whose command line mentions `needle`:
/// the dead-but-unreaped owned children of a killed tree are the
/// teardown's to reap, not stragglers.
pub(super) fn live_pids_with(needle: &str) -> Vec<u32> {
    host_procs_with(needle)
        .into_iter()
        .filter(|pid| wefton_desktop::pid_alive(*pid))
        .collect()
}

fn ppid_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = stat.rsplit_once(')')?.1;
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse().ok()
}

/// Whether `pid` descends from a bwrap supervisor whose command line
/// mentions `needle` (attributes sandbox members to our own session when
/// other goals' sandboxes share the host).
pub(super) fn descends_from_own_bwrap(pid: u32, needle: &str) -> bool {
    let mut current = ppid_of(pid);
    for _ in 0..64 {
        let Some(ppid) = current else {
            return false;
        };
        if ppid <= 1 {
            return false;
        }
        let cmdline = std::fs::read(format!("/proc/{ppid}/cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        let base = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default();
        if base == "bwrap" && text.contains(needle) {
            return true;
        }
        current = ppid_of(ppid);
    }
    false
}

pub(super) fn kill9(pid: u32) {
    let _ = std::process::Command::new("/bin/kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}
