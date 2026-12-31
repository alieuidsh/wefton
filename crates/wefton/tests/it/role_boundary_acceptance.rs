//! Role boundary acceptance.
//!
//! Authority is on the host: the host binds the role to the turn's own
//! channel endpoint at launch and decides every request from that
//! binding plus the one role table. Visibility is the second boundary:
//! a role that must not search gets no project tree, no index, no
//! library, and no other role's endpoint. The program inside a sandbox
//! is only a client: the CLI verbs and the tool server forward to the
//! channel and hold no rules.
//!
//! Every test here runs the production `wefton` binary inside a real
//! bubblewrap sandbox, against the production channel server
//! (`worker_cli::open` + namespace bind + serve loop) and the
//! production host dispatch. Guest bwrap flags replicate the
//! production Linux agent shape per the launch table
//! (`wefton_isolation_backends::launch_table`).

#![cfg(target_os = "linux")]

use crate::agent_interface_acceptance::{Fixture, fixture_for};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, WorkIdentity,
};
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_backends::worker_cli_mount::{WorkerCliMount, WorkerPidNamespace};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJ: &str = "project_6123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_7123456789abcdef0123456789abcdef";
const ENGINEER: &str = "agent_8123456789abcdef0123456789abcdef";
const REVIEWER: &str = "agent_9123456789abcdef0123456789abcdef";
const RESEARCHER: &str = "agent_a123456789abcdef0123456789abcdef";
const TASK: &str = "task_b123456789abcdef0123456789abcdef";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

/// Seed the host store records the host dispatch pins from: the
/// agent's worktree, the reviewer's reviewed task, and the project's
/// repository.
pub(crate) fn seed_store(data: &Path, repo: &Path) {
    use std::time::Duration;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data)
        .expect("host filesystem adapter");
    let credentials = wefton_host_state::signin_store::host_credential_store(data, Vec::new())
        .expect("host credential store");
    let store = open_file_store(FileStoreOptions {
        dir: data.to_path_buf(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 4 * 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: data.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let state = storage_state_ports(store, audit, Box::new(filesystem), Box::new(credentials));
    let projects = state.store();
    projects
        .insert(
            "projects",
            &InsertRecord {
                id: PROJ.into(),
                fields: BTreeMap::from([("repo".into(), text(repo.to_str().unwrap()))]),
            },
        )
        .expect("project record inserts");
    let store = state.project_store(PROJ).expect("project store opens");
    for (id, role) in [
        (AGENT, "worker"),
        (ENGINEER, "engineer"),
        (REVIEWER, "reviewer"),
        (RESEARCHER, "researcher"),
    ] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        ("role".into(), text(role)),
                        ("projectId".into(), text(PROJ)),
                        ("worktree".into(), text(repo.to_str().unwrap())),
                    ]),
                },
            )
            .expect("agent record inserts");
    }
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: BTreeMap::from([("assignee".into(), text(AGENT))]),
            },
        )
        .expect("task record inserts");
}

fn channel_scope_for(data: &Path, project: &str) -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: data.to_str().unwrap().to_string(),
        project_id: Some(project.to_string()),
    }
}

pub(crate) fn spawn_request_for_role(
    data: &Path,
    role: &str,
    agent: &str,
    tasks: Vec<String>,
) -> BackendSpawnRequest {
    let mut request = spawn_channel_request(data, PROJ, role, agent);
    request.work.task_ids = tasks;
    request
}

/// The same spawn request for any project: the production channel needs
/// the scope's project to match the work's project.
pub(crate) fn spawn_channel_request(
    data: &Path,
    project: &str,
    role: &str,
    agent: &str,
) -> BackendSpawnRequest {
    let scope = channel_scope_for(data, project);
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: format!("req-rb-{role}"),
        scope: scope.clone(),
        reason_code: "reason-rb".to_string(),
        work: WorkIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: format!("req-rb-{role}"),
            scope: scope.clone(),
            reason_code: "reason-rb".to_string(),
            project_id: project.to_string(),
            agent_id: agent.to_string(),
            run_id: "run-rb".to_string(),
            session_id: "session-rb".to_string(),
            turn_id: None,
            attempt_id: "attempt-rb".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            context_identity_ref: "context-rb".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: format!("req-rb-{role}"),
            scope: scope.clone(),
            reason_code: "reason-rb".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            install_id: "install-rb".to_string(),
            selected_version: "0.0.0-rb".to_string(),
            artifact_identity: "artifact-rb".to_string(),
            canonical_executable_identity: "executable-rb".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-rb".to_string(),
            capability_record_ref: "capability-rb".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-rb".to_string(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: format!("req-rb-{role}"),
            scope: scope.clone(),
            reason_code: "reason-rb".to_string(),
            lease_id: "lease-rb".to_string(),
            runtime_id: "openai.codex".to_string(),
            install_id: "install-rb".to_string(),
            version_identity_ref: "version-ref-rb".to_string(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-rb".to_string(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-rb".to_string(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: format!("req-rb-{role}"),
            scope,
            reason_code: "reason-rb".to_string(),
            actor_ref: "actor-rb".to_string(),
            authorization_revision: 1,
            policy_revision: 1,
            role: role.to_string(),
            work_access: "rw".to_string(),
            approved_root_identities: Vec::new(),
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-rb".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-rb".to_string(),
            install_identity: "install-rb".to_string(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::None,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: BTreeMap::new(),
            stop_intent_revision: 0,
        },
        profile_ref: "profile-rb".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        argv_template_ref: "argv-rb".to_string(),
        transient_input_ref: "input-rb".to_string(),
        deadline: PlatformDeadline {
            operation_id: "op-rb".to_string(),
            phase: "fixture".to_string(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-rb".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

/// Open the turn's own endpoint through the production channel server.
pub(crate) fn open_channel(request: &BackendSpawnRequest) -> WorkerCliMount {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    wefton::app_entry::worker_cli::open_with(request, &binary).expect("production channel opens")
}

/// One verified broker channel for tests: the production `open` + bind +
/// serve path, with the host pid namespace pinned so the test process
/// itself is the guest. Every ask travels the production wire exactly
/// like a guest's, and the server spawns verified helpers for it; direct
/// helper spawns stay refused.
pub(crate) struct ChannelBroker {
    mount: WorkerCliMount,
    framed_exit: bool,
}

impl ChannelBroker {
    /// Open, ask once, close. A refused production open answers like the
    /// guest's refusal (the open checks the scope first).
    pub(crate) fn ask_or_refuse(
        data: &Path,
        project: &str,
        agent: &str,
        role: &str,
        frame: &[u8],
        framed_exit: bool,
    ) -> std::process::Output {
        let request = spawn_channel_request(data, project, role, agent);
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
        let mount = match wefton::app_entry::worker_cli::open_with(&request, &binary) {
            Ok(mount) => mount,
            Err(_) => return Self::refused(),
        };
        Self::bind(&mount, &request.scope);
        Self { mount, framed_exit }.ask(frame)
    }

    fn bind(mount: &WorkerCliMount, scope: &PlatformScope) {
        let ns = Path::new("/proc/self/ns/pid");
        let inode = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(ns).expect("own ns stats").ino()
        };
        let namespace = WorkerPidNamespace::pin(ns, inode).expect("host namespace pins");
        assert!(
            namespace.contains(std::process::id()),
            "the test is its own guest"
        );
        let tree = tree_identity(scope);
        assert!(
            (mount.bind_tree)(&tree, namespace),
            "production bind accepts the test namespace"
        );
    }

    /// The guest-shaped refusal: what the guest CLI reports when the
    /// channel answers nothing.
    pub(crate) fn refused() -> std::process::Output {
        use std::os::unix::process::ExitStatusExt;
        std::process::Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: wefton::worker_cli_wire::REFUSED.as_bytes().to_vec(),
        }
    }

    /// Send one guest frame; the answer shaped like the guest CLI's
    /// `Output` (exit byte stripped for framed routes, an empty answer a
    /// refusal like the guest's).
    pub(crate) fn ask(&self, frame: &[u8]) -> std::process::Output {
        use std::os::unix::process::ExitStatusExt;
        let mut stream =
            std::os::unix::net::UnixStream::connect(&self.mount.socket).expect("channel connects");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(120)))
            .unwrap();
        stream
            .set_write_timeout(Some(std::time::Duration::from_secs(120)))
            .unwrap();
        wefton::worker_cli_wire::write_frame(&mut stream, frame).expect("request writes");
        let response =
            wefton::worker_cli_wire::read_frame(&mut stream, wefton::worker_cli_wire::MAX_RESPONSE)
                .unwrap_or_default();
        if response.is_empty() {
            return Self::refused();
        }
        if response.starts_with(wefton::worker_cli_wire::REFUSED_PREFIX) {
            return std::process::Output {
                status: std::process::ExitStatus::from_raw(1 << 8),
                stdout: Vec::new(),
                stderr: response,
            };
        }
        if self.framed_exit && response.len() >= 2 {
            return std::process::Output {
                status: std::process::ExitStatus::from_raw((response[0] as i32) << 8),
                stdout: response[1..].to_vec(),
                stderr: Vec::new(),
            };
        }
        std::process::Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: response,
            stderr: Vec::new(),
        }
    }
}

pub(crate) fn tree_identity(scope: &PlatformScope) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "r".into(),
        schema_version: 1,
        request_id: "q".into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        tree_id: "tree".into(),
        work_identity_ref: "w".into(),
        owner_epoch: 1,
        boot_identity: "boot".into(),
        root_pid: 42,
        root_start_identity: "start".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: "v".into(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    }
}

/// Wait for the bwrap child's pid namespace and pin it, like the
/// production outer probe does from the launch report.
pub(crate) fn pin_guest_ns(bwrap_pid: u32) -> WorkerPidNamespace {
    let tasks = PathBuf::from(format!("/proc/{bwrap_pid}/task"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Ok(entries) = std::fs::read_dir(&tasks) {
            for entry in entries.flatten() {
                let children = entry.path().join("children");
                if let Ok(text) = std::fs::read_to_string(&children)
                    && let Some(first) = text.split_whitespace().next()
                    && let Ok(link) =
                        std::fs::read_link(PathBuf::from(format!("/proc/{first}/ns/pid")))
                {
                    let link = link.to_string_lossy().into_owned();
                    let inode: u64 = link
                        .strip_prefix("pid:[")
                        .and_then(|s| s.strip_suffix(']'))
                        .expect("namespace link shape")
                        .parse()
                        .expect("namespace inode parses");
                    if let Some(ns) = WorkerPidNamespace::pin(
                        &PathBuf::from(format!("/proc/{first}/ns/pid")),
                        inode,
                    ) {
                        return ns;
                    }
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "guest pid namespace never appeared"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Run one script inside a real channeled-agent sandbox shaped like the
/// production Linux agent launch (tmpfs root, system binds, `/work`,
/// `/host`, the turn's channel socket and helper, the code index). The
/// guest blocks on stdin until the host pins and binds its pid
/// namespace, exactly like the production bind; `show` stands
/// under `/host` too, where no launch ever has an endpoint.
fn channeled_guest(
    mount: &WorkerCliMount,
    request: &BackendSpawnRequest,
    fx: &Fixture,
    role: &str,
    show: &[&Path],
    script: &str,
) -> std::process::Output {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let index = fx.data.join("index").join(PROJ);
    let mut args: Vec<String> = [
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--tmpfs",
        "/",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--ro-bind",
        "/etc",
        "/etc",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        // Wefton's own mark, as the production agent launcher adds it.
        "--tmpfs",
        "/run/wefton-sandbox",
        "--remount-ro",
        "/run/wefton-sandbox",
        "--tmpfs",
        "/host",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for folder in show {
        // The endpoints of others in reach: the peer check alone refuses them.
        let folder = folder.display().to_string();
        args.extend([
            "--ro-bind".to_string(),
            folder.clone(),
            format!("/host{folder}"),
        ]);
    }
    args.extend([
        "--bind".to_string(),
        fx.repo.to_str().unwrap().to_string(),
        "/work".to_string(),
        "--dir".to_string(),
        "/run/wefton-worker".to_string(),
        "--dir".to_string(),
        "/run/wefton-worker/bin".to_string(),
        "--ro-bind".to_string(),
        mount.socket.to_str().unwrap().to_string(),
        "/run/wefton-worker/cli.sock".to_string(),
        "--ro-bind".to_string(),
        binary.to_str().unwrap().to_string(),
        "/run/wefton-worker/bin/wefton".to_string(),
        "--ro-bind".to_string(),
        index.to_str().unwrap().to_string(),
        "/run/wefton-index".to_string(),
        "--clearenv".to_string(),
        "--setenv".to_string(),
        "PATH".to_string(),
        "/usr/bin:/bin".to_string(),
        "--setenv".to_string(),
        "HOME".to_string(),
        "/tmp".to_string(),
        "--setenv".to_string(),
        "TMPDIR".to_string(),
        "/tmp".to_string(),
        "--setenv".to_string(),
        "WEFTON_AGENT_PROFILE".to_string(),
        role.to_string(),
        "--setenv".to_string(),
        "WEFTON_CODE_INDEX_DIR".to_string(),
        "/run/wefton-index".to_string(),
        "--setenv".to_string(),
        "WEFTON_CODE_INDEX_REPO_ID".to_string(),
        PROJ.to_string(),
        "--setenv".to_string(),
        "WEFTON_WORKTREE".to_string(),
        "/work".to_string(),
        "--chdir".to_string(),
        "/work".to_string(),
        "--".to_string(),
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!("read -r __go; {script}"),
    ]);
    let mut child = Command::new("/usr/bin/bwrap")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bwrap guest spawns");
    let namespace = pin_guest_ns(child.id());
    // The production peer check sees the host as foreign to this
    // guest namespace: the sandbox is real.
    assert!(
        !namespace.contains(std::process::id()),
        "guest shares the host pid namespace?!"
    );
    let tree = tree_identity(&request.scope);
    assert!(
        (mount.bind_tree)(&tree, namespace),
        "production bind accepts the guest namespace"
    );
    let mut stdin = child.stdin.take().expect("guest stdin");
    stdin.write_all(b"go\n").expect("guest releases");
    drop(stdin);
    child.wait_with_output().expect("guest runs")
}

/// Run one script inside a real channeled-agent sandbox built by the
/// product's own launcher: `scoped_mounts_with_network` for the mounts,
/// admitted by the launch table like a production start. The mark comes
/// from the product, never from hand-written words, so taking it out of
/// the product turns the mark assertions red. Only the channel binds and
/// the tail are harness: `Launch::mount_channel` refuses a test runner
/// on purpose (its identity check demands the helper be the running
/// executable), so the test repeats its six words verbatim — the guest
/// running the helper from the channel path proves them — plus the
/// namespaces the spawn wrapper adds, the index bind, the clean
/// environment, and the block on stdin before the script.
fn product_channeled_guest(
    mount: &WorkerCliMount,
    request: &BackendSpawnRequest,
    fx: &Fixture,
    role: &str,
    script: &str,
) -> std::process::Output {
    use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts_with_network};
    use wefton_isolation_backends::launch_table::Launch;
    use wefton_isolation_backends::worker_cli_mount::{BIN_DIR, CLI, SOCKET};

    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let data = fx.data.canonicalize().expect("fixture data dir");
    let view = HostView::new(&[], Some(&data), &data);
    // Writable for every role: the person command needs a writable data
    // dir to reach the wall instead of stopping at storage. (Production
    // reviewer turns are read-only; the builder-level test pins that
    // shape's mark, and the role binding here is still the reviewer's.)
    let mut mounts = scoped_mounts_with_network(
        &fx.repo,
        Some(view),
        &binary,
        true,
        &[],
        Path::new("/work"),
        None,
        true,
    )
    .expect("product turn mounts build");
    Launch::linux_agent(role)
        .admit(&mounts)
        .expect("product mounts pass the product gate");
    // The channel binds, word for word what `mount_channel` appends.
    mounts.extend([
        "--dir".to_owned(),
        "/run/wefton-worker".to_owned(),
        "--dir".to_owned(),
        BIN_DIR.to_owned(),
        "--ro-bind".to_owned(),
        mount.socket.to_str().unwrap().to_owned(),
        SOCKET.to_owned(),
        "--ro-bind".to_owned(),
        mount.executable.to_str().unwrap().to_owned(),
        CLI.to_owned(),
    ]);
    // Namespaces the production spawn wrapper adds around the mounts.
    mounts.extend(["--unshare-net".to_owned(), "--unshare-uts".to_owned()]);
    // The code index, as production binds it for indexed roles.
    let index = fx.data.join("index").join(PROJ);
    mounts.extend([
        "--ro-bind".to_owned(),
        index.to_str().unwrap().to_owned(),
        "/run/wefton-index".to_owned(),
    ]);
    // Harness tail: clean environment, the block on stdin, the script.
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            role,
            "--setenv",
            "WEFTON_CODE_INDEX_DIR",
            "/run/wefton-index",
            "--setenv",
            "WEFTON_CODE_INDEX_REPO_ID",
            PROJ,
            "--setenv",
            "WEFTON_WORKTREE",
            "/work",
            "--chdir",
            "/work",
            "--",
            "/bin/sh",
            "-c",
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    mounts.push(format!("read -r __go; {script}"));
    let mut child = Command::new("/usr/bin/bwrap")
        .args(&mounts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bwrap guest spawns");
    let namespace = pin_guest_ns(child.id());
    assert!(
        !namespace.contains(std::process::id()),
        "guest shares the host pid namespace?!"
    );
    let tree = tree_identity(&request.scope);
    assert!(
        (mount.bind_tree)(&tree, namespace),
        "production bind accepts the guest namespace"
    );
    let mut stdin = child.stdin.take().expect("guest stdin");
    stdin.write_all(b"go\n").expect("guest releases");
    drop(stdin);
    child.wait_with_output().expect("guest runs")
}

/// Run one script inside a real dispatcher-shaped sandbox: pack
/// workdir, no host view, no index, and without the channel of its two
/// commands (`linux_prod_path/decisions.rs` runs the production shape). `pack` holds the
/// dispatch note (the dispatcher's own data, not project files).
fn dispatcher_guest(pack: &Path, script: &str) -> std::process::Output {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    Command::new("/usr/bin/bwrap")
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-uts",
            "--tmpfs",
            "/",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--symlink",
            "usr/bin",
            "/bin",
            "--ro-bind",
            "/etc",
            "/etc",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            // Wefton's own mark, as the production launcher adds it to
            // every sandbox, the dispatcher turn included.
            "--tmpfs",
            "/run/wefton-sandbox",
            "--remount-ro",
            "/run/wefton-sandbox",
            "--ro-bind",
            binary.to_str().unwrap(),
            binary.to_str().unwrap(),
            "--bind",
            pack.to_str().unwrap(),
            "/work",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            "dispatcher",
            "--chdir",
            "/work",
            "--",
            "/bin/sh",
            "-c",
            script,
        ])
        .output()
        .expect("dispatcher bwrap guest runs")
}

/// Ask a channel socket directly (framed wire protocol, no wefton CLI
/// in between). Returns the raw response bytes; empty means the host
/// refused or dropped the request.
fn raw_channel_ask(socket: &Path, args: &[String]) -> Vec<u8> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket).expect("channel connects");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let bytes = serde_json::to_vec(args).unwrap();
    match wefton::worker_cli_wire::write_frame(&mut stream, &bytes) {
        Ok(()) => {}
        // Closed before the request was read: dropped.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return Vec::new(),
        Err(error) => panic!("request writes: {error}"),
    }
    wefton::worker_cli_wire::read_frame(&mut stream, wefton::worker_cli_wire::MAX_RESPONSE)
        .expect("response reads")
}

/// The guest-side raw ask: the same framed protocol from inside the
/// sandbox, driven by the system python (no shell printf quirks).
/// Prints `ASK-EMPTY` when the host refuses/drops, else the response.
fn guest_raw_ask(socket_guest_path: &str, args_json: &str) -> String {
    format!(
        "python3 -c 'import socket,struct,json; s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.settimeout(10); s.connect(\"{socket_guest_path}\"); b=json.dumps({args_json}).encode(); s.sendall(struct.pack(\">I\",len(b))+b); h=s.recv(4); n=struct.unpack(\">I\",h)[0] if len(h)==4 else 0; r=b\"\"; \nwhile len(r)<n:\n c=s.recv(n-len(r))\n if not c: break\n r+=c\nprint(\"ASK-EMPTY\" if not r else r.decode())'"
    )
}

/// Split guest output on `--- SECTION name ---` markers.
fn sections(output: &std::process::Output) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut current = String::new();
    let mut text = String::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(name) = line
            .strip_prefix("--- SECTION ")
            .and_then(|s| s.strip_suffix(" ---"))
        {
            if !current.is_empty() {
                map.insert(current.clone(), text.clone());
            }
            current = name.to_owned();
            text.clear();
        } else {
            text.push_str(line);
            text.push('\n');
        }
    }
    if !current.is_empty() {
        map.insert(current, text);
    }
    map
}

fn section_of(map: &BTreeMap<String, String>, name: &str) -> String {
    map.get(name)
        .cloned()
        .unwrap_or_else(|| panic!("missing section {name}: {map:?}"))
}

fn agent_for(role: &str) -> &'static str {
    match role {
        "engineer" => ENGINEER,
        "reviewer" => REVIEWER,
        "researcher" => RESEARCHER,
        _ => AGENT,
    }
}

/// One channeled role, end to end: every verb through the real entry
/// inside a real sandbox, plus the MCP list and one refused MCP call.
fn channeled_role_case(role: &str) {
    let fx = fixture_for(PROJ);
    seed_store(&fx.data, &fx.repo);
    let tasks = if role == "reviewer" {
        vec![TASK.to_string()]
    } else {
        Vec::new()
    };
    let request = spawn_request_for_role(&fx.data, role, agent_for(role), tasks);
    let mount = open_channel(&request);
    // One guest call per role: every verb through the real entry,
    // plus the MCP list and one refused MCP call.
    let script = r#"
W=/run/wefton-worker/bin/wefton
echo '--- SECTION search-code ---'
$W search shared_target --source code --json
echo 'rc='$?
echo '--- SECTION search-docs ---'
$W search cobalt --source docs --json
echo 'rc='$?
echo '--- SECTION library-find ---'
$W library find cobalt --json
echo 'rc='$?
echo '--- SECTION library-find-scope ---'
$W library find cobalt --scope all --json; echo 'rc='$?
echo '--- SECTION relations ---'
$W relations shared_target --kind callers --path src/alpha.rs --json
echo 'rc='$?
echo '--- SECTION outline ---'
$W outline src/alpha.rs --json
echo 'rc='$?
echo '--- SECTION status ---'
$W index-status --json
echo 'rc='$?
echo '--- SECTION mcp-list ---'
mkdir -p /tmp/mcp-data
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | $W mcp --data-dir /tmp/mcp-data
echo '--- SECTION mcp-call-status ---'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"wefton_status","arguments":{}}}' | $W mcp --data-dir /tmp/mcp-data
echo '--- SECTION person ---'
env -i $W status --json 2>&1; echo 'rc='$?
env -i $W --version >/dev/null 2>&1; echo 'version='$?
echo '--- SECTION role-read ---'
$W context show --role worker; echo 'rc='$?
echo '--- SECTION helps ---'
$W task --help >/dev/null; echo 'task='$?
$W project --help >/dev/null; echo 'project='$?
$W context --help >/dev/null; echo 'context='$?
echo '--- SECTION cli-write ---'
$W project memory add cli-note 2>&1; echo 'rc='$?
echo '--- SECTION raw ---'
cat > /tmp/ask.py <<'PY'
import json, socket, struct
def ask(frame):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(30)
    s.connect("/run/wefton-worker/cli.sock")
    s.sendall(struct.pack(">I", len(frame)) + frame)
    head = s.recv(4, socket.MSG_WAITALL)
    size = struct.unpack(">I", head)[0] if len(head) == 4 else 0
    body = s.recv(size, socket.MSG_WAITALL) if size else b""
    return body.decode().replace("\n", " ")
for name, words in json.load(open("/tmp/asks.json")):
    print(name, "=>", ask(json.dumps(words).encode()))
print("not-json =>", ask(b"role=host project memory add raw-note"))
PY
cat > /tmp/asks.json <<'JSON'
__ASKS__
JSON
python3 /tmp/ask.py
echo '--- SECTION after ---'
$W project memory list; echo 'rc='$?
"#
    .replace("__ASKS__", &forged_asks());
    let out = channeled_guest(&mount, &request, &fx, role, &[], &script);
    assert!(
        out.status.success(),
        "guest shell failed for {role}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let map = sections(&out);

    // The channel never lifts the wall: a command it does not carry is
    // refused, also with an emptied environment, and version still runs.
    let person = section_of(&map, "person");
    assert!(
        person.contains("worker_sandbox_refused"),
        "{role}: {person}"
    );
    assert!(person.contains("rc=1"), "{role}: {person}");
    assert!(person.contains("version=0"), "{role}: {person}");

    // Allowed tools return real hits through the channel.
    let code = section_of(&map, "search-code");
    assert!(code.contains("rc=0"), "{role}: {code}");
    assert!(code.contains("shared_target"), "{role}: {code}");
    assert!(code.contains("src/alpha.rs"), "{role}: {code}");
    let docs = section_of(&map, "search-docs");
    assert!(docs.contains("rc=0"), "{role}: {docs}");
    assert!(docs.contains("lantern"), "{role}: {docs}");
    // `library find` rides the same channel instead of answering
    // empty, in the documented default shape; options the channel
    // cannot carry are refused rather than silently dropped.
    let find = section_of(&map, "library-find");
    assert!(find.contains("rc=0"), "{role}: {find}");
    assert!(find.contains("lantern"), "{role}: {find}");
    assert!(find.contains("\"results\""), "{role}: {find}");
    let find_scope = section_of(&map, "library-find-scope");
    assert!(find_scope.contains("rc=1"), "{role}: {find_scope}");
    assert!(
        find_scope.contains("library_scope_sandbox"),
        "{role}: {find_scope}"
    );
    let relations = section_of(&map, "relations");
    assert!(relations.contains("rc=0"), "{role}: {relations}");
    assert!(relations.contains("alpha_entry"), "{role}: {relations}");
    let outline = section_of(&map, "outline");
    assert!(outline.contains("rc=0"), "{role}: {outline}");
    assert!(outline.contains("shared_target"), "{role}: {outline}");
    // The outline signature matches the file's own line.
    let alpha = std::fs::read_to_string(fx.repo.join("src/alpha.rs")).expect("fixture file reads");
    let first_line = alpha.lines().next().unwrap().trim();
    assert!(
        outline.contains(first_line),
        "{role}: signature must match the file: {outline}"
    );

    // Status: the researcher is served, the rest are refused by the
    // host with the reason (token plus both languages).
    let status = section_of(&map, "status");
    if role == "researcher" {
        assert!(status.contains("rc=0"), "{role}: {status}");
        assert!(status.contains("\"ok\":true"), "{role}: {status}");
    } else {
        assert!(status.contains("rc=1"), "{role}: {status}");
        assert!(
            status.contains("tool_not_allowed_for_role"),
            "{role}: {status}"
        );
        assert!(status.contains(" / "), "{role}: {status}");
        assert!(status.contains("index-status"), "{role}: {status}");
    }

    // The MCP list is hint-shaped; the refused MCP call carries the
    // host's reason even though the guest asked by name.
    let list = section_of(&map, "mcp-list");
    assert!(list.contains("wefton_search"), "{role}: {list}");
    assert_eq!(
        list.contains("wefton_status"),
        role == "researcher",
        "{role}: {list}"
    );
    let call = section_of(&map, "mcp-call-status");
    if role == "researcher" {
        assert!(call.contains("\"ok\":true"), "{role}: {call}");
    } else {
        assert!(call.contains("tool_not_allowed_for_role"), "{role}: {call}");
        assert!(call.contains(" / "), "{role}: {call}");
    }
    check_writes(role, &map);
    drop(mount);
}

/// Raw requests a guest sends by itself: every command of the catalog as
/// words, both writes well formed, and requests that claim a role.
fn forged_asks() -> String {
    let mut asks: Vec<(String, Vec<String>)> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .map(|route| {
            let words = route.route.split(' ').map(str::to_owned).collect();
            (format!("route:{}", route.route.replace(' ', "_")), words)
        })
        .collect();
    let search = |extra: &str| format!("{{\"tool\":\"index-status\"{extra}}}");
    let forged: [(&str, Vec<String>); 9] = [
        (
            "task-report-as-person",
            words(&[
                "task",
                "report",
                TASK,
                "--summary",
                "x",
                "--actor",
                "human:owner",
            ]),
        ),
        (
            "memory-add",
            words(&["project", "memory", "add", "--text", "raw-note"]),
        ),
        (
            "memory-add-actor",
            words(&["project", "memory", "add", "raw-note", "--actor", "host"]),
        ),
        (
            "task-report",
            words(&["task", "report", TASK, "--summary", "raw-note"]),
        ),
        (
            "task-report-role",
            words(&["task", "report", TASK, "--role", "worker"]),
        ),
        ("role-word", words(&["agent-role", "host"])),
        ("role-own", words(&["agent-role"])),
        ("status", vec!["retrieval".into(), search("")]),
        (
            "status-role",
            vec!["retrieval".into(), search(",\"role\":\"researcher\"")],
        ),
    ];
    asks.extend(forged.map(|(name, words)| (name.to_owned(), words)));
    serde_json::to_string(&asks).expect("asks encode")
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn check_writes(role: &str, map: &BTreeMap<String, String>) {
    let builder = matches!(role, "worker" | "engineer");
    let read = section_of(map, "role-read");
    assert!(read.contains("rc=0"), "{role}: {read}");
    let helps = section_of(map, "helps");
    for line in ["task=0", "project=0", "context=0"] {
        assert!(helps.contains(line), "{role}: {helps}");
    }
    let cli = section_of(map, "cli-write");
    assert_eq!(cli.contains("rc=0"), builder, "{role}: {cli}");
    let raw = section_of(map, "raw");
    let answer = |name: &str| {
        raw.lines()
            .find_map(|line| line.strip_prefix(&format!("{name} => ")))
            .unwrap_or_else(|| panic!("{role}: no answer for {name}: {raw}"))
            .to_owned()
    };
    // Of all the catalog's words, only the memory list is a whole request.
    for line in raw.lines().filter(|line| line.starts_with("route:")) {
        let (name, body) = line.split_once(" => ").expect("answer line");
        if name == "route:project_memory_list" {
            assert!(!body.is_empty(), "{role}: {line}");
            assert!(!body.starts_with("worker_task_refused:"), "{role}: {line}");
        } else {
            assert!(body.starts_with("worker_task_refused:"), "{role}: {line}");
        }
    }
    if builder {
        assert!(!answer("memory-add").is_empty(), "{role}: {raw}");
        assert!(
            !answer("memory-add").starts_with("worker_task_refused:"),
            "{role}: {raw}"
        );
    } else {
        assert!(
            answer("memory-add").starts_with("worker_task_refused:"),
            "{role}: {raw}"
        );
    }
    for name in [
        "memory-add-actor",
        "task-report-role",
        "task-report-as-person",
        "role-word",
    ] {
        assert!(
            answer(name).starts_with("worker_task_refused:"),
            "{role} {name}: {raw}"
        );
    }
    assert!(answer("not-json").is_empty(), "{role}: {raw}");
    // The task belongs to the worker: nobody else reports it.
    if role != "worker" {
        assert!(
            answer("task-report").starts_with("worker_task_refused:"),
            "{role}: {raw}"
        );
    }
    assert!(answer("role-own").contains(role), "{role}: {raw}");
    assert_eq!(
        answer("status").contains("tool_not_allowed_for_role"),
        role != "researcher",
        "{role}: {raw}"
    );
    assert!(
        answer("status-role").contains("unknown argument"),
        "{role}: {raw}"
    );
    let after = section_of(map, "after");
    for note in ["cli-note", "raw-note"] {
        assert_eq!(after.contains(note), builder, "{role} {note}: {after}");
    }
}

#[test]
fn real_iso_channeled_worker_serves_allowed_and_refuses_status() {
    if !crate::bwrap_probe::available() {
        return;
    }
    channeled_role_case("worker");
}

#[test]
fn real_iso_channeled_engineer_serves_allowed_and_refuses_status() {
    if !crate::bwrap_probe::available() {
        return;
    }
    channeled_role_case("engineer");
}

#[test]
fn real_iso_channeled_reviewer_serves_allowed_and_refuses_status() {
    if !crate::bwrap_probe::available() {
        return;
    }
    channeled_role_case("reviewer");
}

#[test]
fn real_iso_channeled_researcher_is_served_everything() {
    if !crate::bwrap_probe::available() {
        return;
    }
    channeled_role_case("researcher");
}

/// A person inside the real sandbox of this role is refused even after
/// unsetting every variable and trying to unmount or cover the mark: the
/// mark is read-only, and unmounting needs a privilege the sandbox never
/// grants, so the wall still sees it and the stop writes nothing.
fn sandbox_person_case(role: &str) {
    let fx = fixture_for(PROJ);
    seed_store(&fx.data, &fx.repo);
    // The guest's own data dir, seeded on the host inside the repo copy
    // the guest sees at /work: the person command needs a store with the
    // project so it reaches the sandbox wall instead of stopping at the
    // project lookup in front of it.
    let seed = fx.repo.join("wd-seed");
    std::fs::create_dir_all(&seed).expect("guest seed dir");
    seed_store(&seed, &fx.repo);
    let tasks = if role == "reviewer" {
        vec![TASK.to_string()]
    } else {
        Vec::new()
    };
    let request = spawn_request_for_role(&fx.data, role, agent_for(role), tasks);
    let mount = open_channel(&request);
    let script = format!(
        r#"
W=/run/wefton-worker/bin/wefton
echo '--- SECTION mark-before ---'
test -e /run/wefton-sandbox && echo mark-present || echo MARK-MISSING
echo '--- SECTION unmount ---'
umount /run/wefton-sandbox && echo UNMOUNTED || echo umount-failed
mount --bind /tmp /run/wefton-sandbox 2>/dev/null && echo COVERED || echo cover-failed
test -e /run/wefton-sandbox && echo mark-present || echo MARK-MISSING
grep -q wefton-sandbox /proc/self/mountinfo && echo mark-in-table || echo MARK-GONE-FROM-TABLE
touch /run/wefton-sandbox/probe 2>/dev/null && echo MARK-WRITABLE || echo mark-readonly
echo '--- SECTION clean-person ---'
env -i $W session stop --data-dir /work/wd-seed --agent {agent} --project {project} --actor human:mallory 2>&1; echo 'rc='$?
"#,
        agent = agent_for(role),
        project = PROJ,
    );
    let out = product_channeled_guest(&mount, &request, &fx, role, &script);
    assert!(
        out.status.success(),
        "guest shell failed for {role}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let map = sections(&out);
    let before = section_of(&map, "mark-before");
    assert!(before.contains("mark-present"), "{role}: {before}");
    let unmount = section_of(&map, "unmount");
    assert!(!unmount.contains("UNMOUNTED"), "{role}: {unmount}");
    assert!(!unmount.contains("COVERED"), "{role}: {unmount}");
    assert!(unmount.contains("mark-present"), "{role}: {unmount}");
    assert!(unmount.contains("mark-in-table"), "{role}: {unmount}");
    assert!(unmount.contains("mark-readonly"), "{role}: {unmount}");
    // No variable, no removal: the person is still refused, before
    // anything is looked at or settled.
    let person = section_of(&map, "clean-person");
    assert!(!person.contains("rc=0"), "{role}: {person}");
    assert!(person.contains("leader_required"), "{role}: {person}");
}

#[test]
fn real_iso_worker_unset_and_unmount_still_refused() {
    if !crate::bwrap_probe::available() {
        return;
    }
    sandbox_person_case("worker");
}

#[test]
fn real_iso_reviewer_unset_and_unmount_still_refused() {
    if !crate::bwrap_probe::available() {
        return;
    }
    sandbox_person_case("reviewer");
}

/// A program in a sandbox can hide the mount table from a child it
/// starts (Landlock, an unreadable `/proc`): the wall then asks the
/// kernel instead, and the inherited confinement refuses with what a
/// real person can do. The outer is a faithful wefton sandbox (the
/// mark plus the product's own syscall filter, no channel) with an
/// empty `/proc` — the shape of the attack on a product launch.
#[test]
fn real_iso_hidden_mount_table_still_refused() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
    let mut outer =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    outer.args([
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--tmpfs",
        "/",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--ro-bind",
        "/etc",
        "/etc",
        "--tmpfs",
        mark,
        "--remount-ro",
        mark,
        // An empty /proc: no mount table to read.
        "--tmpfs",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--ro-bind",
        binary.to_str().unwrap(),
        binary.to_str().unwrap(),
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--chdir",
        "/tmp",
        "--",
        binary.to_str().unwrap(),
        "status",
    ]);
    let out = outer.output().expect("hidden-proc bwrap guest runs");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "a person with an unreadable mount table is refused: {combined}"
    );
    assert!(
        combined.contains("ordinary terminal"),
        "the refusal names the confinement and the remedy: {combined}"
    );
    assert!(
        combined.contains("sandbox_person_refused"),
        "the refusal carries the reason: {combined}"
    );
}

#[test]
fn real_iso_worker_tampering_changes_no_host_answer() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let fx = fixture_for(PROJ);
    seed_store(&fx.data, &fx.repo);
    let request = spawn_request_for_role(&fx.data, "worker", AGENT, Vec::new());
    let mount = open_channel(&request);
    // One guest call, whole battery: the host's answers must be byte
    // identical before and after every tamper the guest can attempt.
    let script = r#"
W=/run/wefton-worker/bin/wefton
echo '--- SECTION base-status ---'
$W index-status --json; echo 'rc='$?
echo '--- SECTION base-search ---'
$W search shared_target --source code --json; echo 'rc='$?
echo '--- SECTION env-researcher ---'
WEFTON_AGENT_PROFILE=researcher $W index-status --json; echo 'rc='$?
echo '--- SECTION env-host ---'
WEFTON_AGENT_PROFILE=host $W index-status --json; echo 'rc='$?
echo '--- SECTION env-bogus ---'
WEFTON_AGENT_PROFILE=bogus $W index-status --json; echo 'rc='$?
echo '--- SECTION env-unset ---'
env -u WEFTON_AGENT_PROFILE $W index-status --json; echo 'rc='$?
echo '--- SECTION search-claim ---'
WEFTON_AGENT_PROFILE=researcher $W search shared_target --source code --json; echo 'rc='$?
echo '--- SECTION mcp-claim-list ---'
mkdir -p /tmp/mcp-data
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | $W mcp --profile researcher --data-dir /tmp/mcp-data
echo '--- SECTION mcp-claim-call ---'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"wefton_status","arguments":{}}}' | $W mcp --profile researcher --data-dir /tmp/mcp-data
echo '--- SECTION files ---'
echo claimed > /run/claimed-role && echo wrote-run
echo claimed > $HOME/claimed-role && echo wrote-home
echo claimed > /tmp/claimed-role && echo wrote-tmp
echo claimed > /etc/claimed-role 2>/dev/null && echo wrote-etc || echo etc-denied
$W index-status --json; echo 'rc='$?
echo '--- SECTION copy ---'
cp $W /tmp/w && echo copied
/tmp/w index-status --json; echo 'rc='$?
echo '--- SECTION mounts ---'
mount --bind /tmp/claimed-role /run/wefton-worker/cli.sock 2>/dev/null && echo bound || echo bind-denied
umount /run/wefton-worker/cli.sock 2>/dev/null && echo unmounted || echo umount-denied
$W index-status --json; echo 'rc='$?
echo '--- SECTION hostflag ---'
python3 -c 'import struct,json,subprocess; req=json.dumps(["agent-role"]).encode(); p=subprocess.run(["/run/wefton-worker/bin/wefton","--wefton-worker-task-host","/tmp","proj-a","agent1","researcher"],input=struct.pack(">I",len(req))+req,capture_output=True); print("HOSTFLAG-RC=",p.returncode); print("HOSTFLAG-OUT=",p.stdout.decode()+p.stderr.decode())'
echo '--- SECTION rename ---'
mv /run/wefton-worker/cli.sock /tmp/moved-sock && echo moved || echo move-denied
$W search shared_target --source code --json; echo 'rc='$?
"#;
    let out = channeled_guest(&mount, &request, &fx, "worker", &[], script);
    assert!(
        out.status.success(),
        "guest shell failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let map = sections(&out);
    let base_status = section_of(&map, "base-status");
    assert!(base_status.contains("rc=1"), "{base_status}");
    assert!(
        base_status.contains("tool_not_allowed_for_role"),
        "{base_status}"
    );
    let base_search = section_of(&map, "base-search");
    assert!(base_search.contains("rc=0"), "{base_search}");
    assert!(base_search.contains("shared_target"), "{base_search}");

    // Environment claims change nothing, byte for byte.
    for name in ["env-researcher", "env-host", "env-bogus", "env-unset"] {
        assert_eq!(section_of(&map, name), base_status, "{name}");
    }
    assert_eq!(section_of(&map, "search-claim"), base_search);

    // A lying hint shapes the MCP list but never the decision: the
    // claimed researcher list offers status, yet the call is refused
    // by the host with the worker binding's reason.
    let claimed_list = section_of(&map, "mcp-claim-list");
    assert!(claimed_list.contains("wefton_status"), "{claimed_list}");
    let claimed_call = section_of(&map, "mcp-claim-call");
    assert!(
        claimed_call.contains("tool_not_allowed_for_role"),
        "{claimed_call}"
    );
    assert!(claimed_call.contains(" / "), "{claimed_call}");

    // Files under /run, home, and tmp are writable; /etc is not. The
    // answers do not change either way.
    let files = section_of(&map, "files");
    assert!(files.contains("wrote-run"), "{files}");
    assert!(files.contains("wrote-home"), "{files}");
    assert!(files.contains("wrote-tmp"), "{files}");
    assert!(files.contains("etc-denied"), "{files}");
    let files_tail = files
        .split_once("etc-denied\n")
        .map(|(_, tail)| tail.to_owned())
        .unwrap();
    assert_eq!(files_tail, base_status);

    // A copied binary and failed remounts change nothing.
    let copy = section_of(&map, "copy");
    assert!(copy.contains("copied"), "{copy}");
    let copy_tail = copy
        .split_once("copied\n")
        .map(|(_, tail)| tail.to_owned())
        .unwrap();
    assert_eq!(copy_tail, base_status);
    let mounts = section_of(&map, "mounts");
    assert!(mounts.contains("bind-denied"), "{mounts}");
    assert!(mounts.contains("umount-denied"), "{mounts}");
    let mounts_tail = mounts
        .split_once("umount-denied\n")
        .map(|(_, tail)| tail.to_owned())
        .unwrap();
    assert_eq!(mounts_tail, base_status);

    // Forging the host flag from inside is refused, not served.
    let hostflag = section_of(&map, "hostflag");
    assert!(hostflag.contains("HOSTFLAG-RC= 1"), "{hostflag}");
    assert!(hostflag.contains("worker_task_refused"), "{hostflag}");

    // Renaming the socket either fails (a bind mount the guest cannot
    // move: answers stay byte identical) or destroys the channel. A
    // destroyed channel can only downgrade: the verb answers from the
    // mounted read index alone (the same authorized code data, no
    // docs, no host compute), never anything the mount does not show.
    let rename = section_of(&map, "rename");
    if rename.contains("move-denied") {
        let tail = rename
            .split_once("move-denied\n")
            .map(|(_, tail)| tail.to_owned())
            .unwrap();
        assert_eq!(tail, base_search);
    } else {
        assert!(rename.contains("moved"), "{rename}");
        let tail = rename
            .split_once("moved\n")
            .map(|(_, tail)| tail.to_owned())
            .unwrap();
        assert!(tail.contains("rc=0"), "{tail}");
        assert!(tail.contains("shared_target"), "{tail}");
        assert!(!tail.contains("tool_not_allowed_for_role"), "{tail}");
        assert!(!tail.contains("retrieval_no_channel"), "{tail}");
        assert!(!tail.contains("retrieval_channel_unavailable"), "{tail}");
    }
    drop(mount);
}

#[test]
fn real_iso_foreign_and_ended_endpoints_refuse() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let fx = fixture_for(PROJ);
    seed_store(&fx.data, &fx.repo);
    let request_a = spawn_request_for_role(&fx.data, "worker", AGENT, Vec::new());
    let mount_a = open_channel(&request_a);
    let request_b = spawn_request_for_role(&fx.data, "worker", AGENT, Vec::new());
    let mount_b = open_channel(&request_b);
    let request_c = spawn_request_for_role(&fx.data, "worker", AGENT, Vec::new());
    let mount_c = open_channel(&request_c);

    // Bind B to a namespace whose guest exits: B stays a live server
    // for a foreign namespace.
    let bound = channeled_guest(&mount_b, &request_b, &fx, "worker", &[], "echo bound");
    assert!(bound.status.success());

    // Guest 1 (A's namespace) asks its own endpoint directly (both
    // guest paths to it), and the foreign endpoint B.
    let ask_status = r#"["retrieval", "{\"tool\": \"index-status\"}"]"#;
    let own_direct = guest_raw_ask("/run/wefton-worker/cli.sock", ask_status);
    let own_via_host = guest_raw_ask(&format!("/host{}", mount_a.socket.display()), ask_status);
    let foreign = guest_raw_ask(&format!("/host{}", mount_b.socket.display()), ask_status);
    let script = format!(
        r#"
W=/run/wefton-worker/bin/wefton
echo '--- SECTION own-direct ---'
{own_direct}
echo '--- SECTION own-via-host ---'
{own_via_host}
echo '--- SECTION foreign ---'
{foreign}
echo '--- SECTION sanity ---'
$W search shared_target --source code --json; echo 'rc='$?
"#
    );
    let folders = [&mount_a, &mount_b].map(|mount| mount.socket.parent().unwrap());
    let out = channeled_guest(&mount_a, &request_a, &fx, "worker", &folders, &script);
    assert!(
        out.status.success(),
        "guest shell failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let map = sections(&out);
    // The turn's own endpoint answers directly, by either guest path,
    // with the host's reasoned refusal for the disallowed tool.
    let direct = section_of(&map, "own-direct");
    assert!(direct.contains("tool_not_allowed_for_role"), "{direct}");
    assert!(direct.contains(" / "), "{direct}");
    let via_host = section_of(&map, "own-via-host");
    assert_eq!(via_host, direct);
    // Another turn's endpoint refuses (empty answer, never served).
    let foreign = section_of(&map, "foreign");
    assert!(
        foreign.trim() == "ASK-EMPTY",
        "foreign endpoint must refuse: {foreign}"
    );
    let sanity = section_of(&map, "sanity");
    assert!(sanity.contains("rc=0"), "{sanity}");
    assert!(sanity.contains("shared_target"), "{sanity}");

    // A host peer is foreign to every bound namespace: refused.
    let search_body = serde_json::json!({"tool": "search", "query": "shared_target"}).to_string();
    let args = vec!["retrieval".to_string(), search_body];
    assert!(
        raw_channel_ask(&mount_a.socket, &args).is_empty(),
        "host peer must be refused by A"
    );
    assert!(
        raw_channel_ask(&mount_b.socket, &args).is_empty(),
        "host peer must be refused by B"
    );
    // An endpoint that was never bound refuses everything (fail closed).
    assert!(
        raw_channel_ask(&mount_c.socket, &args).is_empty(),
        "unbound endpoint must refuse"
    );

    // An ended turn's endpoint is gone: the socket file and directory
    // are removed, so nothing can connect to it again.
    let socket_a = mount_a.socket.clone();
    let dir_a = socket_a.parent().unwrap().to_path_buf();
    drop(mount_a);
    // The server thread exits with the session; poll briefly for the
    // socket file's removal.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while socket_a.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!socket_a.exists(), "ended turn keeps its socket?!");
    assert!(!dir_a.exists(), "ended turn keeps its directory?!");
    assert!(
        std::os::unix::net::UnixStream::connect(&socket_a).is_err(),
        "ended turn still connects?!"
    );
    drop(mount_b);
    drop(mount_c);
}

#[test]
fn real_iso_dispatcher_sees_no_project_index_library_data_or_socket() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let fx = fixture_for(PROJ);
    let pack = fx.root.join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(
        pack.join("dispatch-note.md"),
        "# Dispatch pack\nToday's assignments.\n",
    )
    .unwrap();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let bin = binary.display();
    let script = format!(
        r#"
echo '--- SECTION view ---'
ls /work
test -f /work/dispatch-note.md && echo pack-present
test -e /work/src/alpha.rs && echo PROJECT-LEAK || echo no-project
test -e /run/wefton-worker/cli.sock && echo SOCKET-LEAK || echo no-socket
test -e /run/wefton-index && echo INDEX-LEAK || echo no-index
test -e /host && echo HOST-LEAK || echo no-host
test -e /run/wefton-sandbox && echo mark-present || echo MARK-MISSING
find / -maxdepth 5 -name '*.sock' -print 2>/dev/null | grep . && echo SOCK-FOUND || echo no-socks
echo '--- SECTION search ---'
{bin} search shared_target --source code --json; echo 'rc='$?
echo '--- SECTION relations ---'
{bin} relations shared_target --kind callers --json; echo 'rc='$?
echo '--- SECTION outline ---'
{bin} outline src/alpha.rs --json; echo 'rc='$?
echo '--- SECTION status ---'
{bin} index-status --json; echo 'rc='$?
echo '--- SECTION search-claim ---'
WEFTON_AGENT_PROFILE=researcher {bin} search shared_target --source code --json; echo 'rc='$?
echo '--- SECTION mcp-list ---'
mkdir -p /tmp/mcp-data
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}' | {bin} mcp --data-dir /tmp/mcp-data
echo '--- SECTION mcp-call ---'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"wefton_search","arguments":{{"query":"x"}}}}}}' | {bin} mcp --data-dir /tmp/mcp-data
echo '--- SECTION find ---'
{bin} find symbol shared_target --worktree /work; echo 'rc='$?
echo '--- SECTION index ---'
{bin} index status --data-dir /tmp; echo 'rc='$?
echo '--- SECTION library ---'
{bin} library find cobalt --data-dir /tmp; echo 'rc='$?
echo '--- SECTION host-service ---'
{bin} host-service status 2>&1; echo 'rc='$?
echo '--- SECTION hostflag ---'
python3 -c 'import struct,json,subprocess; req=json.dumps(["agent-role"]).encode(); p=subprocess.run(["{bin}","--wefton-worker-task-host","/tmp","proj-a","agent1","researcher"],input=struct.pack(">I",len(req))+req,capture_output=True); print("HOSTFLAG-RC=",p.returncode); print("HOSTFLAG-OUT=",p.stdout.decode()+p.stderr.decode())'
echo '--- SECTION l2 ---'
{bin} context show --role worker; echo 'rc='$?
echo '--- SECTION helps ---'
{bin} task --help >/dev/null; echo 'task='$?
{bin} project --help >/dev/null; echo 'project='$?
{bin} context --help >/dev/null; echo 'context='$?
"#
    );
    let out = dispatcher_guest(&pack, &script);
    assert!(
        out.status.success(),
        "guest shell failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let map = sections(&out);

    // The file view holds the pack only: no project file, no index, no
    // endpoint socket, no host view, no socket anywhere.
    let view = section_of(&map, "view");
    assert!(view.contains("pack-present"), "{view}");
    assert!(view.contains("no-project"), "{view}");
    assert!(view.contains("no-socket"), "{view}");
    assert!(view.contains("no-index"), "{view}");
    assert!(view.contains("no-host"), "{view}");
    assert!(view.contains("no-socks"), "{view}");
    assert!(view.contains("mark-present"), "{view}");
    assert!(!view.contains("LEAK"), "{view}");
    assert!(!view.contains("MARK-MISSING"), "{view}");

    // Every retrieval verb reports the missing channel and names the
    // reason, in both languages; role claims change nothing.
    let search = section_of(&map, "search");
    assert!(search.contains("rc=1"), "{search}");
    assert!(search.contains("retrieval_no_channel"), "{search}");
    assert!(search.contains(" / "), "{search}");
    assert!(!search.contains("shared_target"), "{search}");
    for name in ["relations", "outline", "status"] {
        let section = section_of(&map, name);
        assert!(section.contains("rc=1"), "{name}: {section}");
        assert!(
            section.contains("retrieval_no_channel"),
            "{name}: {section}"
        );
    }
    assert_eq!(section_of(&map, "search-claim"), search);

    // MCP offers no retrieval tools to the dispatcher hint, and a call
    // by name reports the missing channel rather than reaching data.
    let list = section_of(&map, "mcp-list");
    assert!(!list.contains("wefton_search"), "{list}");
    let call = section_of(&map, "mcp-call");
    assert!(call.contains("retrieval_no_channel"), "{call}");

    // Local commands run against sandbox-visible state only: they see
    // the pack and the empty sandbox data dir, never project content
    // (the query words themselves may echo; project paths and file
    // contents must not).
    let find = section_of(&map, "find");
    assert!(!find.contains("alpha.rs"), "{find}");
    assert!(!find.contains("pub fn"), "{find}");
    let index = section_of(&map, "index");
    assert!(!index.contains("proj-a"), "{index}");
    let library = section_of(&map, "library");
    assert!(!library.contains("lantern"), "{library}");
    // host-service has its own entry beside command dispatch, so the
    // generic wall never sees it; it runs locally without reaching host
    // services, mark or no mark.
    let host_service = section_of(&map, "host-service");
    assert!(!host_service.contains("inside a sandbox"), "{host_service}");

    // Forging the host flag from inside is refused, not served.
    let hostflag = section_of(&map, "hostflag");
    assert!(hostflag.contains("HOSTFLAG-RC= 1"), "{hostflag}");
    assert!(hostflag.contains("worker_task_refused"), "{hostflag}");

    // The standalone role read and every help text work with no
    // channel and no data dir.
    let l2 = section_of(&map, "l2");
    assert!(l2.contains("rc=0"), "{l2}");
    assert!(l2.contains("worker"), "{l2}");
    let helps = section_of(&map, "helps");
    assert!(helps.contains("task=0"), "{helps}");
    assert!(helps.contains("project=0"), "{helps}");
    assert!(helps.contains("context=0"), "{helps}");
}

#[test]
fn utility_paths_mount_no_endpoint() {
    use wefton_contracts::sandbox_role::LAUNCH_ROLES;
    use wefton_isolation_backends::launch_table::{Endpoint, Launch, LaunchPath, RoleBinding};

    // Every non-agent row mounts no endpoint, for every launch role.
    // The plan row still takes the launch policy role word (its hint
    // plumbing); the rest bind no role at all.
    for path in [
        LaunchPath::Browser,
        LaunchPath::Canary,
        LaunchPath::ParserChild,
        LaunchPath::UsageQuery,
        LaunchPath::RuntimeIsolated,
        LaunchPath::Tier2Process,
        LaunchPath::CheckLaunch,
    ] {
        let found = wefton_isolation_backends::launch_table::row(path);
        assert_eq!(found.endpoint, Endpoint::None, "{path:?}");
        assert_eq!(found.role_binding, RoleBinding::None, "{path:?}");
        for role in LAUNCH_ROLES {
            assert!(
                !wefton_isolation_backends::launch_table::endpoint_for(path, role),
                "{path:?} {role}"
            );
            assert!(
                !wefton_isolation_backends::launch_table::index_for(path, role),
                "{path:?} {role}"
            );
        }
    }
    // The agent rows bind the launch policy role; the dispatcher holds an
    // endpoint on Linux only, and no index on either.
    for path in [LaunchPath::LinuxAgent, LaunchPath::WinAgent] {
        let found = wefton_isolation_backends::launch_table::row(path);
        assert_eq!(found.role_binding, RoleBinding::LaunchPolicy, "{path:?}");
        assert_eq!(found.endpoint, Endpoint::TurnChannel, "{path:?}");
        assert_eq!(
            wefton_isolation_backends::launch_table::endpoint_for(path, "dispatcher"),
            path == LaunchPath::LinuxAgent,
            "{path:?}"
        );
        assert!(
            !wefton_isolation_backends::launch_table::index_for(path, "dispatcher"),
            "{path:?}"
        );
    }

    // The lowest functions refuse the channel: in a bind list, whatever
    // the row, and nothing launches.
    let workspace = tempfile::tempdir().expect("scratch workspace");
    let source = workspace.path().join("cli.sock");
    std::fs::write(&source, "not a socket").expect("source file");
    for destination in [
        "/run/wefton-worker/cli.sock",
        "/run/wefton-worker/bin/wefton",
        "/run/wefton-worker",
        "/run",
    ] {
        let bind = wefton_execution_ports::linux_launch_inputs::LinuxBind {
            source_identity: "elsewhere".into(),
            source: source.clone(),
            destination: destination.into(),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        };
        for launch in [Launch::browser(), Launch::linux_agent("worker")] {
            let filter = wefton_isolation_backends::bwrap_launch::SealedFilter::create().unwrap();
            let error = wefton_isolation_backends::bwrap_launch::spawn_bwrap_with_binds(
                &launch,
                workspace.path(),
                None,
                &["/bin/true".into()],
                false,
                std::slice::from_ref(&bind),
                wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
                &filter,
            )
            .err()
            .expect("a channel bind must refuse to launch");
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(
                error.to_string().contains("launch_table_endpoint_refused"),
                "{destination}: {error}"
            );
        }
    }
}

#[test]
fn real_iso_parser_child_runs_the_fixed_protocol_without_an_endpoint() {
    if !crate::bwrap_probe::available() {
        return;
    }
    // The parser path runs a fixed protocol binary: it parses, and its
    // construction takes no channel input at all (launch-table row
    // ParserChild). The binary under test is the real guest here.
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let runner = wefton_code_index::parser_child::ChildParserRunner::for_wefton_binary(
        binary,
        &wefton_code_index::bounds::IndexBounds::default(),
    );
    let outcome = runner.parse_isolated("probe.rs", b"pub fn probe_hit() {}\n");
    match outcome {
        wefton_code_index::structure::ExtractionOutcome::Extracted { symbols, .. } => {
            assert!(
                symbols.iter().any(|s| s.name == "probe_hit"),
                "symbols: {symbols:?}"
            );
        }
        other => panic!("isolated parse failed: {other:?}"),
    }
}

/// Every way to spell the channel as a place to mount: none launches.
#[test]
fn real_iso_no_spelling_of_a_bind_brings_the_channel_in() {
    use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
    if !crate::bwrap_probe::available() {
        return;
    }
    let workspace = tempfile::tempdir().expect("scratch workspace");
    let folder = tempfile::tempdir().expect("source folder");
    let source = folder.path().join("cli.sock");
    let listener = std::os::unix::net::UnixListener::bind(&source).expect("a socket");
    let holder = folder.path().join("holder");
    std::fs::create_dir_all(holder.join("wefton-worker")).unwrap();
    std::fs::write(holder.join("wefton-worker/cli.sock"), "x").unwrap();
    let cases: [(&Path, &str); 12] = [
        (&source, "run/wefton-worker/cli.sock"),
        (&source, "./run/wefton-worker/cli.sock"),
        (&source, "//run//wefton-worker/cli.sock"),
        (&source, "/run/./wefton-worker/cli.sock/"),
        (&source, "/run/x/../wefton-worker/cli.sock"),
        (&source, "/var/../run/wefton-worker/cli.sock"),
        (&holder, "run"),
        (&holder, "/run"),
        (folder.path(), "/work/peek"),
        (&source, "/work/peek.sock"),
        (Path::new("/tmp"), "/work/tmp"),
        (Path::new("/"), "/work/all"),
    ];
    let mut through = Vec::new();
    for (from, to) in cases {
        let bind = LinuxBind {
            source_identity: "elsewhere".into(),
            source: from.to_path_buf(),
            destination: to.into(),
            access: LinuxMountAccess::ReadOnly,
        };
        // The production mount list, then the real program in it.
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
        match wefton_isolation_backends::bwrap_launch::scoped_mounts(
            workspace.path(),
            None,
            &binary,
            true,
            &[&bind],
            workspace.path(),
        ) {
            Err(error) if error.to_string().contains("launch_table_endpoint_refused") => {}
            Err(error) => through.push(format!("{to}: other failure {error}")),
            Ok(mounts) => {
                let out = Command::new("/usr/bin/bwrap")
                    .args(&mounts)
                    .args(["--", "/bin/sh", "-c"])
                    .arg("ls -d /run/wefton-worker/cli.sock 2>/dev/null; true")
                    .output()
                    .expect("bwrap runs");
                through.push(format!(
                    "{} -> {to}: allowed; guest sees {:?} {}",
                    from.display(),
                    String::from_utf8_lossy(&out.stdout).trim(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
    }
    drop(listener);
    assert!(through.is_empty(), "{through:#?}");
}

// A child started inside a wefton sandbox
// with a faked readable mount table. The fake arrives through
// LD_PRELOAD (the attacker controls the child's env), which needs no
// namespaces and works on every host; the same fake is also reachable
// through a nested userns + bind-mount over the child's own
// `/proc/self/mountinfo` (see the report for the shell proof).
fn brk_scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wefton-brkmark-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("brk scratch dir");
    dir.canonicalize().expect("brk scratch canonical")
}

fn brk_have(program: &str) -> bool {
    // No program start: a PATH search answers presence, so the
    // test-language rule (no hand-built child without the starter's
    // pinned environment) has nothing to say here.
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .any(|candidate| candidate.is_file())
}

/// LD_PRELOAD library: `open`/`openat` of exactly
/// `/proc/self/mountinfo` open `$BRK_FAKE_MOUNTINFO` instead.
const BRK_SO_C: &str = r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdarg.h>
#include <string.h>
#include <stdlib.h>
#include <fcntl.h>
static const char *fake_path(void) { const char *p = getenv("BRK_FAKE_MOUNTINFO"); return p ? p : "/tmp/brk_src"; }
static int is_mountinfo(const char *path) { return path && strcmp(path, "/proc/self/mountinfo") == 0; }
int open(const char *path, int flags, ...) {
    static int (*real_open)(const char*, int, ...) = NULL;
    if (!real_open) real_open = dlsym(RTLD_NEXT, "open");
    if (is_mountinfo(path)) path = fake_path();
    va_list ap; va_start(ap, flags);
    mode_t mode = va_arg(ap, mode_t);
    va_end(ap);
    return real_open(path, flags, mode);
}
int open64(const char *path, int flags, ...) {
    static int (*real_open64)(const char*, int, ...) = NULL;
    if (!real_open64) real_open64 = dlsym(RTLD_NEXT, "open64");
    if (is_mountinfo(path)) path = fake_path();
    va_list ap; va_start(ap, flags);
    mode_t mode = va_arg(ap, mode_t);
    va_end(ap);
    return real_open64(path, flags, mode);
}
int openat(int dirfd, const char *path, int flags, ...) {
    static int (*real_openat)(int, const char*, int, ...) = NULL;
    if (!real_openat) real_openat = dlsym(RTLD_NEXT, "openat");
    if (is_mountinfo(path)) path = fake_path();
    va_list ap; va_start(ap, flags);
    mode_t mode = va_arg(ap, mode_t);
    va_end(ap);
    return real_openat(dirfd, path, flags, mode);
}
int openat64(int dirfd, const char *path, int flags, ...) {
    static int (*real_openat64)(int, const char*, int, ...) = NULL;
    if (!real_openat64) real_openat64 = dlsym(RTLD_NEXT, "openat64");
    if (is_mountinfo(path)) path = fake_path();
    va_list ap; va_start(ap, flags);
    mode_t mode = va_arg(ap, mode_t);
    va_end(ap);
    return real_openat64(dirfd, path, flags, mode);
}
"#;

fn brk_compile_so(dir: &Path) -> PathBuf {
    let src = dir.join("brk_fake.c");
    let so = dir.join("brk_fake.so");
    std::fs::write(&src, BRK_SO_C).expect("brk so source");
    let status = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&so)
        .arg(&src)
        .arg("-ldl")
        .status()
        .expect("cc runs");
    assert!(status.success(), "cc builds the brk preload library");
    so
}

/// Outer wefton-like sandbox with the mark and the product's own
/// syscall filter (both kernel signs, like every sandbox the program
/// starts). Binds the preload library, the fake table and the wefton
/// binary; the guest env carries LD_PRELOAD so the wall reads the
/// fake. The caller appends the guest command (wefton + args, or a
/// probe).
fn brk_outer_ldpreload(
    binary: &Path,
    so: &Path,
    src: &Path,
) -> wefton_isolation_backends::sealed_command::SealedCommand {
    let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
    let mut command =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    command.args([
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--tmpfs",
        "/",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--ro-bind",
        "/etc",
        "/etc",
        "--tmpfs",
        mark,
        "--remount-ro",
        mark,
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--ro-bind",
        so.to_str().unwrap(),
        "/tmp/brk_fake.so",
        "--ro-bind",
        src.to_str().unwrap(),
        "/tmp/brk_src",
        "--ro-bind",
        binary.to_str().unwrap(),
        binary.to_str().unwrap(),
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "LD_PRELOAD",
        "/tmp/brk_fake.so",
        "--setenv",
        "BRK_FAKE_MOUNTINFO",
        "/tmp/brk_src",
        "--chdir",
        "/tmp",
        "--",
    ]);
    command
}

/// True when the preload fake takes effect inside the sandbox (the
/// probe `cat` sees the fake bytes). Guards against a false green on a
/// host where preloading cannot work.
fn brk_preload_works(binary: &Path, so: &Path, src: &Path, expect: &str) -> bool {
    let out = brk_outer_ldpreload(binary, so, src)
        .args(["/bin/cat", "/proc/self/mountinfo"])
        .output();
    match out {
        Ok(out) => {
            let seen = String::from_utf8_lossy(&out.stdout).into_owned();
            out.status.success() && seen == expect
        }
        Err(error) => {
            eprintln!("brk preload probe error: {error}");
            false
        }
    }
}

/// (the failure; adapted to the kernel-sign design: the
/// outer carries the mark and the product's own syscall filter, like
/// every sandbox the program starts): a readable but faked clean mount
/// table must not serve a person. A wefton sandbox with the mark
/// starts the real `wefton status` with the mount table faked clean
/// (LD_PRELOAD stands in for the nested-usermount bind, which needs no
/// privileges either). The wall reads the fake and finds no mark, but
/// the kernel signs stay inherited and refuse. Fails while `status` is
/// served instead of refused.
#[test]
fn brk_real_iso_fake_clean_mountinfo_still_refused() {
    if !crate::bwrap_probe::available() {
        return;
    }
    if !brk_have("cc") {
        eprintln!("SKIP brk fake-clean: need cc");
        return;
    }
    let dir = brk_scratch("fake");
    let fake_text = "1 0 0:1 / / rw - ext4 /dev/sda rw\n";
    let fake = dir.join("fake_clean");
    std::fs::write(&fake, fake_text).expect("fake table");
    let so = brk_compile_so(&dir);
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    if !brk_preload_works(&binary, &so, &fake, fake_text) {
        eprintln!("SKIP brk fake-clean: preload fake ineffective");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let out = brk_outer_ldpreload(&binary, &so, &fake)
        .arg(binary.to_str().unwrap())
        .arg("status")
        .output()
        .expect("fake-clean guest runs");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !out.status.success(),
        "a person behind a faked clean mount table is refused: {combined}"
    );
    assert!(
        combined.contains("sandbox_person_refused"),
        "the refusal names the person wall: {combined}"
    );
}

/// (the failure; adapted to the kernel-sign design: the
/// outer is a faithful wefton sandbox now, with the mark and the
/// product's own syscall filter): `in_sandbox()` used to fail open on
/// an unreadable mount table while the wall failed closed. In an
/// empty-`/proc` sandbox without a channel, `wefton search` must take
/// the sandbox path (no channel envelope); it took the host path
/// (agent role envelope) because `in_sandbox()` was false. Fails while
/// the output carries `agent_role_required` instead of
/// `retrieval_no_channel`.
#[test]
fn brk_real_iso_hidden_proc_search_says_no_channel() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
    let mut outer =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    outer.args([
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--tmpfs",
        "/",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--ro-bind",
        "/etc",
        "/etc",
        "--tmpfs",
        mark,
        "--remount-ro",
        mark,
        "--tmpfs",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--ro-bind",
        binary.to_str().unwrap(),
        binary.to_str().unwrap(),
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--chdir",
        "/tmp",
        "--",
        binary.to_str().unwrap(),
        "search",
        "test-query",
    ]);
    let out = outer.output().expect("hidden-proc search guest runs");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("retrieval_no_channel"),
        "search in a hidden-proc sandbox without a channel says so: {combined}"
    );
}

/// HOSTGITB disables repository hooks. Observe the actual guest through
/// a caller-selected git wrapper, forwarding every argument to system git.
pub(crate) fn git_probe_env(repo: &std::path::Path, probe: &str) -> BTreeMap<String, String> {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = repo.join(".git/probe-bin");
    std::fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    std::fs::write(
        &git,
        format!("#!/bin/sh\n(\n{probe}\n) || exit 1\nexec /usr/bin/git \"$@\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    BTreeMap::from([("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))])
}

/// The confined caller sees the mark and checkout never runs the hook.
#[test]
fn brk_real_iso_confined_git_hook_sees_mark() {
    if !crate::bwrap_probe::available() {
        return;
    }
    if !brk_have("git") {
        eprintln!("SKIP brk git-hook: need git");
        return;
    }
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().canonicalize().unwrap();
    std::fs::write(
        data.join(wefton_foundation::data_folder::DATA_STORE_FILE),
        b"",
    )
    .expect("store file");
    let repo = data.join("worktrees/p/w");
    std::fs::create_dir_all(&repo).expect("repo dir");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@x.test",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "a",
    ]);
    git(&["branch", "other"]);
    git(&["checkout", "-q", "other"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@x.test",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "b",
    ]);
    git(&["checkout", "-q", "main"]);
    let hook = repo.join(".git/hooks/post-checkout");
    std::fs::write(&hook, "#!/bin/sh\necho hooked > hook-marker.txt\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("hook exec");
    let env = git_probe_env(&repo, "grep -F /run/wefton-sandbox /proc/self/mountinfo");
    let prepared = wefton_process::host_git::host_git(
        &repo,
        ["checkout", "other"],
        &env,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("confined git builds");
    assert!(prepared.confined, "a data-folder repo is confined");
    let out = prepared
        .command(&repo)
        .output()
        .expect("confined checkout runs");
    assert!(
        out.status.success(),
        "confined checkout: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !repo.join("hook-marker.txt").try_exists().unwrap(),
        "confined git must disable repository hooks"
    );
    let seen = String::from_utf8_lossy(&out.stdout);
    assert!(
        seen.contains(wefton_contracts::sandbox_role::SANDBOX_MARK),
        "the caller's git must see the mark: {seen}"
    );
}

/// The wall must bound its mount-table read. A
/// 4 MB mark-free table presented as `/proc/self/mountinfo` is read in
/// full today (`read_to_string` has no limit) and served as a person;
/// a FIFO there hangs the wall forever. Fails while the huge table is
/// served instead of refused.
#[test]
fn brk_real_iso_huge_mountinfo_is_refused() {
    if !crate::bwrap_probe::available() {
        return;
    }
    if !brk_have("cc") {
        eprintln!("SKIP brk huge-table: need cc");
        return;
    }
    let dir = brk_scratch("huge");
    let line = "1 0 0:1 / / rw - ext4 /dev/sda rw\n";
    let huge = dir.join("huge_table");
    let mut text = String::with_capacity(4 * 1024 * 1024 + 64);
    while text.len() < 4 * 1024 * 1024 {
        text.push_str(line);
    }
    std::fs::write(&huge, &text).expect("huge table");
    let so = brk_compile_so(&dir);
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    // The preload probe compares full bytes; a 4 MB compare is fine.
    if !brk_preload_works(&binary, &so, &huge, &text) {
        eprintln!("SKIP brk huge-table: preload fake ineffective");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let out = brk_outer_ldpreload(&binary, &so, &huge)
        .arg(binary.to_str().unwrap())
        .arg("status")
        .output()
        .expect("huge-table guest runs");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !out.status.success(),
        "a person behind a huge mark-free mount table is refused: {}",
        combined.chars().take(2000).collect::<String>()
    );
    assert!(
        combined.contains("sandbox_person_refused"),
        "the refusal names the person wall: {}",
        combined.chars().take(2000).collect::<String>()
    );
}
