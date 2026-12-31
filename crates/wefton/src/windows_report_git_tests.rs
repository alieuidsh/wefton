use super::*;
use std::collections::BTreeMap;
use wefton_contracts::{
    platform_policy_records::*, platform_records::*, platform_tree_records::WorkIdentity,
};
use wefton_execution_ports::{isolation_backend::RetainedBackendFactory, process::ProcessPort};
use wefton_feature_ports::{commands::GlobalContext, projects::ProjectService};
use wefton_foundation::core_error::JsonNumber;
use wefton_process::bounded::{self, BoundedCleanup, BoundedSpec, BoundedStdin};
use wefton_state_ports::{
    audit::{AuditRelayBudget, sanitize_audit_event},
    store::{AuditObligation, InsertRecord},
};

const PROJECT: &str = "proj_00000000000000000000000000000131";
const WORKER: &str = "agent_00000000000000000000000000000132";
const REVIEWER: &str = "agent_00000000000000000000000000000134";
const LEADER: &str = "agent_00000000000000000000000000000135";
const TASK: &str = "task_00000000000000000000000000000133";
const ACTOR: &str = "agent:agent_00000000000000000000000000000132";
const NOW: &str = "2026-01-01T00:00:00.000Z";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn installed_handler(group: &str) -> wefton_cli::command_registry::OutputHandler {
    let unused = |_: &[String], _: &GlobalContext, _: &mut dyn std::io::Write| {
        panic!("unused command handler")
    };
    crate::installed_command_handlers(unused, unused)
        .into_iter()
        .find(|(name, _)| *name == group)
        .unwrap()
        .1
}

fn explicit_model_selection() -> JsonValue {
    JsonValue::Object(
        [
            ("model".into(), text("explicit")),
            ("effort".into(), text("explicit")),
        ]
        .into(),
    )
}

fn git_location() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("ProgramFiles").unwrap());
    ["ucrt64", "mingw64"]
        .into_iter()
        .map(|abi| root.join("Git").join(abi).join("bin/git.exe"))
        .find(|path| path.is_file())
        .expect("normal Windows VM must have Git for Windows installed")
}

fn path(path: &Path) -> String {
    path.to_str().unwrap().into()
}

fn env(system: &Path, git: &Path) -> std::collections::BTreeMap<String, String> {
    [
        ("SystemRoot", path(system)),
        ("windir", path(system)),
        ("ComSpec", path(&system.join("System32/cmd.exe"))),
        (
            "PATH",
            std::env::join_paths([git.parent().unwrap(), &system.join("System32")])
                .unwrap()
                .into_string()
                .unwrap(),
        ),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "NUL".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect()
}

fn git(program: &Path, system: &Path, cwd: &Path, args: &[&str]) -> String {
    let dos = crate::app_entry::win_candidate::checked_git_dos_path;
    let outcome = bounded::run_bounded(BoundedSpec {
        program: path(&dos(program).unwrap()),
        cwd: dos(cwd).unwrap(),
        args: [
            "-c",
            "user.name=Windows candidate fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect(),
        env: env(system, program),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(12),
        cleanup: Duration::from_secs(2),
        max_output: 8192,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead, "{args:?}");
    assert_eq!(
        outcome.exit_code(),
        Some(0),
        "{args:?} {}",
        String::from_utf8_lossy(&outcome.stderr)
    );
    assert!(!outcome.timed_out && !outcome.output_overflow);
    String::from_utf8(outcome.stdout).unwrap().trim().into()
}

fn login_tool(system: &Path, cwd: &Path, image: &str, args: &[&str]) -> String {
    let dos = crate::app_entry::win_candidate::checked_git_dos_path;
    let program = system.join("System32").join(image);
    let output = bounded::run_bounded(BoundedSpec {
        program: path(&dos(&program).unwrap()),
        cwd: dos(cwd).unwrap(),
        args: args.iter().map(|value| (*value).to_owned()).collect(),
        env: env(system, &program),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(8),
        cleanup: Duration::from_secs(2),
        max_output: 8192,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(output.cleanup, BoundedCleanup::VerifiedDead, "{image}");
    assert_eq!(output.exit_code(), Some(0), "{image}");
    assert!(!output.timed_out && !output.output_overflow, "{image}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn fixture_login(data: &Path, system: &Path) {
    let login = data.join("login");
    std::fs::create_dir(&login).unwrap();
    let auth = login.join("auth.json");
    std::fs::write(&auth, b"{\"test-only\":true}").unwrap();
    let account = login_tool(system, data, "whoami.exe", &["/user", "/fo", "csv", "/nh"]);
    let sid = account.trim().rsplit(',').next().unwrap().trim_matches('"');
    assert!(sid.starts_with("S-1-") && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let principal = format!("*{sid}");
    for (entry, inheritance) in [(&auth, ""), (&login, "(OI)(CI)")] {
        let grant = format!("{principal}:{inheritance}F");
        let dos = crate::app_entry::win_candidate::checked_git_dos_path(entry).unwrap();
        let name = path(&dos);
        login_tool(
            system,
            data,
            "icacls.exe",
            &[&name, "/setowner", &principal],
        );
        login_tool(
            system,
            data,
            "icacls.exe",
            &[&name, "/inheritance:r", "/grant:r", &grant],
        );
    }
    let auth_dos = crate::app_entry::win_candidate::checked_git_dos_path(&auth).unwrap();
    login_tool(
        system,
        data,
        "icacls.exe",
        &[&path(&auth_dos), "/inheritance:e"],
    );
    let (volume_serial, file_id) =
        wefton_isolation_backends::win_mxc_plan::dir_identity_of(&login).unwrap();
    let approved = crate::app_entry::win_candidate::checked_git_dos_path(&login).unwrap();
    let expires = wefton_isolation_backends::win_mxc_plan::host_now_utc_secs() + 90;
    std::fs::write(data.join("windows-switch-codex.json"), serde_json::to_vec(&serde_json::json!({
        "runtimeId": "openai.codex", "approvedRoot": approved, "volumeSerial": volume_serial, "fileId": file_id,
        "expiresAtUtc": expires, "allowRwRotate": true, "descendantAccessAccepted": true,
    })).unwrap()).unwrap();
}

fn installed_task(data: &Path, system: &Path, args: &[&str]) -> Result<Vec<u8>, WeftonError> {
    let test = std::env::current_exe().unwrap();
    let program = test.parent().unwrap().parent().unwrap().join("wefton.exe");
    let dos = crate::app_entry::win_candidate::checked_git_dos_path;
    let directory = dos(data)?;
    let mut cmd_args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    cmd_args.extend(["--data-dir".to_owned(), path(&directory)]);
    let output = bounded::run_bounded(BoundedSpec {
        program: path(&dos(&program)?),
        cwd: directory,
        args: cmd_args,
        env: env(system, &program),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(70),
        cleanup: Duration::from_secs(5),
        max_output: 16384,
        stdout_cap: 8192,
        stderr_cap: 8192,
        appcontainer_sid: None,
    });
    assert_eq!(output.cleanup, BoundedCleanup::VerifiedDead);
    assert!(!output.timed_out && !output.output_overflow);
    if output.exit_code() == Some(0) {
        Ok(output.stdout)
    } else {
        let mut error = refused();
        error.message = String::from_utf8_lossy(&output.stderr).into_owned();
        Err(error)
    }
}

fn imported_images(image: &Path, local_bin: &Path) -> Vec<PathBuf> {
    assert!(std::fs::metadata(image).unwrap().len() <= 64 * 1024 * 1024);
    let bytes = std::fs::read(image).unwrap();
    let u16_at = |offset: usize| u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap());
    let u32_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let pe = u32_at(0x3c) as usize;
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    let sections = u16_at(pe + 6) as usize;
    let opt_size = u16_at(pe + 20) as usize;
    assert!((1..=96).contains(&sections));
    let opt = pe + 24;
    let directory = match u16_at(opt) {
        0x10b => opt + 96,
        0x20b => opt + 112,
        _ => panic!("unsupported PE in TEST Git installation"),
    };
    let section_table = opt + opt_size;
    let file_offset = |rva: u32| {
        (0..sections)
            .find_map(|index| {
                let section = section_table + index * 40;
                let relative = rva.checked_sub(u32_at(section + 12))?;
                (relative < u32_at(section + 16))
                    .then(|| (relative + u32_at(section + 20)) as usize)
            })
            .unwrap()
    };
    let imports = u32_at(directory + 8);
    if imports == 0 {
        return Vec::new();
    }
    let start = file_offset(imports);
    let max = (u32_at(directory + 12) as usize / 20).min(256);
    let mut found = Vec::new();
    for entry in 0..max {
        let name = u32_at(start + entry * 20 + 12);
        if name == 0 {
            break;
        }
        let at = file_offset(name);
        let end = bytes[at..]
            .iter()
            .take(256)
            .position(|byte| *byte == 0)
            .unwrap();
        let name = std::str::from_utf8(&bytes[at..at + end]).unwrap();
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        );
        let dep = local_bin.join(name);
        if dep.is_file() {
            found.push(dep);
        }
    }
    found
}

fn fixture_git_closure(data: &Path, git: &Path) -> Vec<String> {
    wefton_isolation_backends::win_mxc_os::create_host_only_directory(data, "windows-candidate")
        .unwrap();
    let root = data.join("windows-candidate");
    let upstream = git.parent().unwrap();
    let sibling = upstream.join("git-upload-pack.exe");
    let helper = upstream
        .parent()
        .unwrap()
        .join("libexec/git-core/git-upload-pack.exe");
    let upload = [sibling, helper]
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| git.to_path_buf());
    let mut native = std::collections::VecDeque::from([git.to_path_buf()]);
    native.extend(imported_images(&upload, upstream));
    let shell = upstream.parent().unwrap().parent().unwrap().join("usr/bin");
    let shell_images = std::collections::VecDeque::from([shell.join("sh.exe")]);
    let mut images = Vec::new();
    let mut pins = Vec::new();
    for (subdir, upstream, mut pending, writer) in [
        ("bin", upstream, native, true),
        ("usr/bin", shell.as_path(), shell_images, false),
    ] {
        let target_bin = root.join(subdir);
        std::fs::create_dir_all(&target_bin).unwrap();
        let mut checked = std::collections::BTreeSet::new();
        while let Some(image) = pending.pop_front() {
            let name = image.file_name().unwrap().to_str().unwrap();
            if !checked.insert(name.to_ascii_lowercase()) {
                continue;
            }
            assert!(images.len() < 32, "fixture Git closure image cap");
            pending.extend(imported_images(&image, upstream));
            let target = target_bin.join(name);
            let copied = std::fs::copy(&image, &target).unwrap();
            assert!(copied <= 64 * 1024 * 1024);
            let digest = wefton_foundation::sha256_hex(&std::fs::read(&target).unwrap());
            if writer {
                pins.push(format!("{digest}:{}", path(&target)));
            }
            images.push(serde_json::json!({
                "path": Path::new(subdir).join(name),
                "sha256": digest,
            }));
        }
    }
    let upload_rel = Path::new("bin/git-upload-pack.exe");
    let upload_target = root.join(upload_rel);
    let copied = std::fs::copy(&upload, &upload_target).unwrap();
    assert!(copied <= 64 * 1024 * 1024);
    images.push(serde_json::json!({
        "path": upload_rel,
        "sha256": wefton_foundation::sha256_hex(&std::fs::read(upload_target).unwrap()),
    }));
    assert!(
        (1..=32).contains(&images.len()),
        "fixture Git closure image cap: {}",
        images.len()
    );
    std::fs::write(
        root.join("git-closure.json"),
        serde_json::to_vec(&serde_json::json!({"images": images, "search": ["bin", "usr/bin"]}))
            .unwrap(),
    )
    .unwrap();
    pins
}

fn launch_request(
    state: &Arc<dyn StatePorts>,
    services: Arc<wefton_feature_ports::compose::ServiceHandles>,
    data: &Path,
    writer: &Path,
    git_assets: Vec<String>,
    revision: u64,
) -> (
    BackendSpawnRequest,
    Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
) {
    use wefton_sessions::session_command::launch_commit::{
        LaunchCommitInputs, request_retained_launch_lease,
    };
    let mut scope = wefton_host_state::platform_scope::platform_scope(data).unwrap();
    scope.project_id = Some(PROJECT.into());
    let request_id = format!(
        "test-native-writer-launch-{revision}-{}",
        wefton_foundation::sha256_hex(path(data).as_bytes())
    );
    let request_id = request_id.as_str();
    let runtime = "openai.codex";
    let version = "1.0.0";
    let install = "test-native-codex-image";
    let generation = state
        .project_store(PROJECT)
        .unwrap()
        .get("native-leases", &format!("{runtime}--{install}"))
        .unwrap()
        .map(|row| match row.fields.get("install_generation") {
            None => 0,
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                generation,
            ))) => *generation,
            _ => panic!("native lease requires a stored install generation"),
        });
    let now = std::time::SystemTime::now();
    let deadline = PlatformDeadline {
        operation_id: "test-native-writer".into(),
        phase: "turn".into(),
        remaining_ms: 30000,
        absolute_not_after_utc: Some(now + Duration::from_secs(30)),
        clock_evidence: ClockEvidence::Verified,
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request_id.into(),
        scope: scope.clone(),
        reason_code: "live_writer_fixture".into(),
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        run_id: format!("run_{revision:032x}"),
        session_id: format!("session_{revision:032x}"),
        turn_id: None,
        attempt_id: format!("attempt_{revision:032x}"),
        request_message_ids: Vec::new(),
        task_ids: vec![TASK.into()],
        runtime_id: runtime.into(),
        mode: "foreground".into(),
        context_identity_ref: "context-test".into(),
        owner_epoch: revision,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    wefton_sessions::sessions::recovery_identity::claim_work(
        &work,
        state.project_store(PROJECT).unwrap(),
    )
    .unwrap();
    let lease = InstallationLease {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "test-native-writer-lease-req".into(),
        scope: scope.clone(),
        reason_code: "session_retained_launch".into(),
        lease_id: format!("{request_id}-lease"),
        runtime_id: runtime.into(),
        install_id: install.into(),
        version_identity_ref: "test-native-writer-admit".into(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "session-owner".into(),
        owner_epoch: revision,
        fencing_revision: 0,
        expires_at_utc: std::time::UNIX_EPOCH
            + Duration::from_millis(
                (now + Duration::from_secs(60))
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64,
            ),
        operation_id: deadline.operation_id.clone(),
    };
    let lease_request = LeaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "test-native-writer-acquire".into(),
        scope: scope.clone(),
        reason_code: "session_retained_launch".into(),
        operation: LeaseOperation::Acquire,
        lease: lease.clone(),
        expected_fencing_revision: 0,
        expected_install_generation: generation,
        work_identity_ref: Some("test-native-writer-work".into()),
        tree_identity_ref: Some("test-native-writer-tree".into()),
        deadline: deadline.clone(),
    };
    let updates = wefton_artifacts::native_version::launch_update_service(
        state.clone(),
        scope.clone(),
        services,
        Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let held = wefton_foundation::redact::held_value_registry();
    let key = format!("audit.obligation/746573742d6e61746976652d777269746572{revision:02x}");
    let event = sanitize_audit_event(
        "human:fixture",
        "session.lease",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object([("outboxKey".into(), text(&key))].into()),
        &held,
    )
    .unwrap();
    let obligations = [AuditObligation {
        key,
        after_seq: 0,
        event,
    }];
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(8),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let scope_id = format!("{PROJECT}/{WORKER}/{}", work.run_id);
    let owner = request_retained_launch_lease(
        &updates,
        &lease_request,
        work.clone(),
        LaunchCommitInputs {
            state: state.as_ref(),
            scope_id: &scope_id,
            obligations: &obligations,
            barrier: &data.join("locks/audit-obligations.lock"),
            project_id: PROJECT,
            held: &held,
            budget: &mut budget,
            elapsed: &|| Duration::ZERO,
        },
    )
    .unwrap()
    .into_owned(state.clone())
    .unwrap();
    let test = std::env::current_exe().unwrap();
    let stub = test
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("wefton-test-stub.exe");
    let runtime_path = data.join("winlift-writer-fixture.exe");
    let bytes = std::fs::copy(stub, &runtime_path).unwrap();
    assert!((1..=64 * 1024 * 1024).contains(&bytes));
    let binary_hash = wefton_foundation::sha256_hex(&std::fs::read(&runtime_path).unwrap());
    let evidence = LaunchVersionEvidence {
        runtime_id: runtime.into(),
        runtime_version: version.into(),
        schema_hash: "fixture-verified-schema".into(),
        binary_hash: binary_hash.clone(),
        evidence_ref: lease.version_identity_ref.clone(),
        expires_at: lease.expires_at_utc,
    };
    let version = LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request_id.into(),
        scope: scope.clone(),
        reason_code: "test_native_writer".into(),
        runtime_id: runtime.into(),
        mode: "app-server".into(),
        install_id: install.into(),
        selected_version: version.into(),
        artifact_identity: path(&runtime_path),
        canonical_executable_identity: path(&runtime_path),
        asset_identities: git_assets,
        verification_record_ref: lease.version_identity_ref.clone(),
        capability_record_ref: "test-reviewed-capability".into(),
        active_generation: 1,
        known_good_ref: None,
        provenance_ref: "test-native-writer-image".into(),
        integrity_evidence: IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
            algorithm: "fixture-sha256-pin".into(),
            result: true,
            evidence_ref: binary_hash,
        }),
    };
    let policy = EffectivePolicy {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request_id.into(),
        scope: scope.clone(),
        reason_code: "test_native_writer".into(),
        actor_ref: ACTOR.into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".into(),
        work_access: "rw".into(),
        approved_root_identities: vec![path(&writer.canonicalize().unwrap())],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: String::new(),
        version_evidence: Some(evidence),
        sign_in_store_access_ref: format!(
            "{}{}",
            wefton_isolation_backends::win_mxc_plan::STAGED_LOGIN_PREFIX,
            lease.lease_id
        ),
        install_identity: install.into(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: NetworkPolicy {
            // The restricted token has no network boundary: full is the policy it runs.
            mode: NetworkMode::Full,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: Default::default(),
        stop_intent_revision: 0,
    };
    (
        BackendSpawnRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: request_id.into(),
            scope,
            reason_code: "test_native_writer".into(),
            work,
            parent_tree: None,
            version,
            lease,
            policy,
            profile_ref: "native-catalog:openai.codex:app-server".into(),
            runtime_id: runtime.into(),
            mode: "app-server".into(),
            argv_template_ref: "native-catalog:openai.codex:app-server:argv".into(),
            transient_input_ref: "test-native-writer-stdio".into(),
            deadline,
            cancel_ref: "test-native-writer".into(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        },
        Arc::new(owner),
    )
}

#[test]
fn native_writer_job_feeds_the_ordinary_report_and_close() {
    native_writer_case(false, false);
}

#[test]
fn installed_prepared_muse_reviews_the_sealed_writer_candidate() {
    if let Some(data) = std::env::var_os("WF_NATIVE_MUSE_TEST_DATA") {
        let context = GlobalContext {
            data_dir: data.into(),
            data_source: "test".into(),
            actor: None,
            project: Some(PROJECT.into()),
            json_output: false,
            platform: "windows".into(),
        };
        let run = std::env::var("WF_NATIVE_MUSE_TEST_RUN").unwrap();
        let args = [
            "session",
            "run",
            "--agent",
            REVIEWER,
            "--project",
            PROJECT,
            "--actor",
            "human:fixture",
            "--run-id",
            &run,
            "--once",
            "--no-instructions",
        ]
        .map(str::to_owned);
        let mut stdout = Vec::new();
        let result = installed_handler("session")(&args, &context, &mut stdout);
        let rendered = String::from_utf8_lossy(&stdout);
        assert!(!rendered.contains("test-only-installed-muse-key"));
        assert_eq!(
            result.expect("installed signed Muse must consume the assigned copy and launch"),
            wefton_cli::cli_output::ExitCode::Success,
            "{rendered}"
        );
    } else {
        native_writer_case(true, false);
    }
}

fn capture_writer_fixture_pipe(
    mut pipe: Box<dyn std::io::Read + Send>,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = [0_u8; 1024];
        let mut output = Vec::new();
        while let Ok(read) = pipe.read(&mut bytes) {
            if read == 0 || output.len() + read > 4096 {
                break;
            }
            output.extend_from_slice(&bytes[..read]);
        }
        let _ = send.send(output);
    });
    receive
}

fn run_writer_job(
    state: &Arc<dyn StatePorts>,
    request: BackendSpawnRequest,
    owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
    revision: u64,
    trigger: u8,
) {
    let issued = request.clone();
    let relay_state = state.clone();
    let factory = wefton_isolation_backends::win_mxc_retained::PolicyBoundWindowsFactory::new(
        move |current, _, _| {
            if current == &issued {
                Ok(())
            } else {
                Err(refused())
            }
        },
    )
    .with_workspace_receipt(move |request, end| {
        let none: wefton_artifacts::native_lease::InstallHolder = Arc::new(|| Ok(None));
        windows_writer::begin(relay_state.clone(), request, end, &none)
    });
    let process = wefton_process::tree_supervision::native_tree_supervisor(false)
        .with_launch_cancellation(
            &request.cancel_ref,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .unwrap();
    let retained = factory.bind(&request, owner, process).unwrap();
    let started = match retained.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        outcome => panic!("real retained writer Job should start: {outcome:?}"),
    };
    let scope = CandidateScope {
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        task_id: TASK.into(),
        report_revision: revision,
    };
    assert!(
        windows_writer::closed(state.as_ref(), &scope).is_err(),
        "live Job cannot authorize collection"
    );
    let mut child = retained
        .take_stdio(&request, &started.tree, &started.stdio_refs)
        .unwrap();
    let stdout = capture_writer_fixture_pipe(child.stdout);
    let stderr = capture_writer_fixture_pipe(child.stderr);
    std::io::Write::write_all(&mut child.stdin, &[trigger]).unwrap();
    let committed = stdout.recv_timeout(Duration::from_secs(60));
    retained.close(&request, &started.tree).unwrap();
    let output = committed.expect("the writer must finish inside its retained Job");
    let diagnostic = stderr
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or_default();
    assert_eq!(
        String::from_utf8_lossy(&output).trim(),
        "WRITER_FIXTURE_COMMITTED",
        "Git must commit inside the original retained Job: {}",
        String::from_utf8_lossy(&diagnostic)
    );
    assert!(
        windows_writer::closed(state.as_ref(), &scope).is_ok(),
        "verified Job teardown must mint the writer receipt"
    );
}

/// Every install's agents stamp the one window station of this logon session, and a launch
/// refuses a station another install's environment SID can use: one fixture install at a time,
/// revoked before the next one starts.
static SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The Windows sandbox set up on a fixture data folder, revoked again when it ends.
struct SandboxInstall {
    data: PathBuf,
    _session: std::sync::MutexGuard<'static, ()>,
}

impl SandboxInstall {
    fn new(data: &Path) -> Self {
        let session = SESSION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let install = Self {
            data: data.to_owned(),
            _session: session,
        };
        install.run(&["setup"]).expect("sandbox setup");
        install
    }

    fn run(&self, words: &[&str]) -> Result<wefton_cli::cli_output::ExitCode, WeftonError> {
        let context = GlobalContext {
            data_dir: self.data.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "windows".into(),
        };
        // A registry key that does not exist: the fixture install writes no registry entry.
        let argv: Vec<String> = ["sandbox"]
            .iter()
            .chain(words)
            .chain(&["--registry-key", r"Software\wefton-test-absent-key"])
            .map(|word| word.to_string())
            .collect();
        crate::win_sandbox_command::sandbox(&argv, &context, &mut Vec::new())
    }
}

impl Drop for SandboxInstall {
    fn drop(&mut self) {
        let revoked = self.run(&["revoke", "--all"]);
        if !std::thread::panicking() {
            assert!(
                matches!(revoked, Ok(wefton_cli::cli_output::ExitCode::Success)),
                "sandbox revoke: {revoked:?}"
            );
        }
    }
}

#[test]
fn refused_writer_after_begin_and_after_suspended_create_restores_lease_and_workspace() {
    native_writer_case(false, true);
}

#[derive(Clone, Copy, PartialEq)]
enum RefusalPoint {
    AfterBegin,
    Suspended,
    Deadline,
}

#[test]
fn unconfirmed_writer_job_keeps_both_reservations() {
    if std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() == Ok("job-query") {
        native_writer_case(false, true);
        return;
    }
    let result = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "windows_report_git::tests::unconfirmed_writer_job_keeps_both_reservations",
        ])
        .env("WEFTON_TEST_MXC_OS_CASE", "job-query")
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
}

fn refuse_writer(
    state: &Arc<dyn StatePorts>,
    request: BackendSpawnRequest,
    owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
    point: RefusalPoint,
) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = cancelled.clone();
    let checks = Arc::new(AtomicUsize::new(0));
    let count = checks.clone();
    let relay_state = state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let lease_id = format!("{}--{}", request.lease.runtime_id, request.lease.install_id);
    let leases = || {
        store
            .get("native-leases", &lease_id)
            .unwrap()
            .unwrap()
            .fields["leases"]
            .clone()
    };
    let workspace = || store.get("windows-writer-runs", WORKER).unwrap();
    assert_ne!(leases(), JsonValue::Array(vec![]));
    assert!(workspace().is_none());
    let factory = wefton_isolation_backends::win_mxc_retained::PolicyBoundWindowsFactory::new(
        move |_, _, _| {
            if count.fetch_add(1, Ordering::SeqCst) == 2 {
                return Err(refused());
            }
            Ok(())
        },
    )
    .with_workspace_receipt(move |request, end| {
        let none: wefton_artifacts::native_lease::InstallHolder = Arc::new(|| Ok(None));
        let pending = windows_writer::begin(relay_state.clone(), request, end, &none)?;
        match point {
            RefusalPoint::AfterBegin => signal.store(true, Ordering::SeqCst),
            RefusalPoint::Suspended => {}
            RefusalPoint::Deadline => {
                std::thread::sleep(end.saturating_duration_since(std::time::Instant::now()))
            }
        }
        Ok(pending)
    });
    let process = wefton_process::tree_supervision::native_tree_supervisor(false)
        .with_launch_cancellation(&request.cancel_ref, cancelled.clone())
        .unwrap();
    let retained = factory.bind(&request, owner, process).unwrap();
    let result = retained.spawn(&request);
    assert!(
        matches!(result, BackendLaunchResult::Refused(_)),
        "{result:?}"
    );
    assert_eq!(
        checks.load(Ordering::SeqCst),
        if point == RefusalPoint::Suspended {
            3
        } else {
            2
        },
        "{result:?}"
    );
    assert_eq!(
        cancelled.load(Ordering::SeqCst),
        point == RefusalPoint::AfterBegin
    );
    let BackendLaunchResult::Refused(ref error) = result else {
        unreachable!()
    };
    if std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() == Ok("job-query") {
        assert_eq!(
            error.message_args.get("cleanup"),
            Some(&text("job_unconfirmed"))
        );
        assert!(workspace().is_some());
        assert_ne!(leases(), JsonValue::Array(vec![]));
        return;
    }
    if point == RefusalPoint::Deadline {
        assert_eq!(
            error.message_args.get("reason"),
            Some(&text("launch_deadline"))
        );
    }
    assert!(workspace().is_none(), "{result:?}");
    assert_eq!(leases(), JsonValue::Array(vec![]), "{result:?}");
}

fn native_writer_case(dispatch_muse: bool, refusals: bool) {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().canonicalize().unwrap();
    let _install = SandboxInstall::new(&data);
    let system = PathBuf::from(wefton_process::win_process::windows_system_root().unwrap());
    let runtime_git = git_location();
    std::fs::create_dir_all(data.join("projects").join(PROJECT).join("locks")).unwrap();
    std::fs::create_dir_all(data.join("locks")).unwrap();
    let repo = data.join("integration");
    std::fs::create_dir(&repo).unwrap();
    git(
        &runtime_git,
        &system,
        &repo,
        &["init", "--quiet", "--object-format=sha1"],
    );
    std::fs::write(repo.join("candidate.txt"), b"base").unwrap();
    std::fs::write(repo.join("AGENTS.md"), b"base instructions\n").unwrap();
    git(
        &runtime_git,
        &system,
        &repo,
        &["add", "--", "candidate.txt", "AGENTS.md"],
    );
    git(&runtime_git, &system, &repo, &["commit", "-m", "base"]);
    let git_assets = fixture_git_closure(&data, &runtime_git);
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "test".into(),
        actor: Some("human:fixture".into()),
        project: Some(PROJECT.into()),
        json_output: false,
        platform: "windows".into(),
    };
    let mut set = wefton_cli::compose::compose(
        &crate::app_entry::n01_compose::windows_factories(),
        &context,
        None,
    )
    .unwrap_or_else(|error| panic!("Windows compose: {:?}", error.cause));
    if dispatch_muse {
        crate::win_check::win_ensure_effect_authorization(
            set.state_inputs().unwrap(),
            set.execution_inputs().unwrap(),
            "human:fixture",
        )
        .unwrap();
    }
    let state = set.state_inputs().unwrap().state.clone();
    let services = set.handles();
    let project = [
        ("name", text("G9 test")),
        ("createdAt", text(NOW)),
        ("repo", text(&path(&repo))),
        ("policyRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        (
            "policy",
            JsonValue::Object(
                [(
                    "sandbox".into(),
                    JsonValue::Object([("network".into(), text("full"))].into()),
                )]
                .into(),
            ),
        ),
    ];
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: project.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            },
        )
        .unwrap();
    std::fs::create_dir(data.join(PROJECT)).unwrap();
    let writer = data.join(PROJECT).join("worker");
    let allocation = services
        .allocate_writer_worktree(PROJECT, &path(&writer), Some("worker"))
        .unwrap();
    let writer = PathBuf::from(allocation.path);
    let store = state.project_store(PROJECT).unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER.into(),
                fields: [
                    ("projectId", text(PROJECT)),
                    ("role", text("worker")),
                    ("status", text("IDLE")),
                    ("name", text("worker")),
                    ("createdAt", text(NOW)),
                    ("runtimePluginId", text("openai.codex")),
                    ("modelId", text("gpt-5.5")),
                    ("modelSelection", explicit_model_selection()),
                    ("effort", text("high")),
                    ("worktree", text(&path(&writer))),
                ]
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: [
                    ("projectId", text(PROJECT)),
                    ("assignee", text(WORKER)),
                    ("creator", text("human:owner")),
                    ("state", text("ASSIGNED")),
                    ("description", text("Windows proof")),
                    ("createdAt", text(NOW)),
                    ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(0))),
                ]
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect(),
            },
        )
        .unwrap();

    fixture_login(&data, &system);

    if refusals {
        let points: &[RefusalPoint] =
            if std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() == Ok("job-query") {
                &[RefusalPoint::Suspended]
            } else {
                &[
                    RefusalPoint::AfterBegin,
                    RefusalPoint::Suspended,
                    RefusalPoint::Deadline,
                ]
            };
        for (index, &point) in points.iter().enumerate() {
            let revision = index as u64 + 1;
            let (request, owner) = launch_request(
                &state,
                services.clone(),
                &data,
                &writer,
                git_assets.clone(),
                revision,
            );
            refuse_writer(&state, request, owner, point);
        }
        return;
    }
    let (request, owner) = launch_request(
        &state,
        services.clone(),
        &data,
        &writer,
        git_assets.clone(),
        1,
    );
    run_writer_job(&state, request, owner, 1, b'w');
    let scope = CandidateScope {
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        task_id: TASK.into(),
        report_revision: 1,
    };

    let tip = git(&runtime_git, &system, &writer, &["rev-parse", "HEAD"]);
    let review = installed_handler("review");
    let scoped = crate::close_sequence::project_state(state.clone(), PROJECT.into());
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        scoped.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    ));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        scoped.clone(),
        agents,
        services.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    )
    .with_report_root(state.clone());
    let report = |title: &str| {
        let summary = format!("done tip={title}");
        if dispatch_muse {
            let output = installed_task(
                &data,
                &system,
                &[
                    "task",
                    "report",
                    TASK,
                    "--actor",
                    ACTOR,
                    "--summary",
                    &summary,
                ],
            )?;
            let body: serde_json::Value =
                serde_json::from_slice(&output).expect("ordinary task report JSON");
            Ok(body["reportRevision"].as_u64().unwrap())
        } else {
            wefton_messages::task_lifecycle::report_task(
                &tasks,
                TASK,
                &wefton_messages::task_lifecycle::TaskReportRequest {
                    actor: ACTOR.into(),
                    summary: Some(summary),
                    artifacts: vec![],
                    checks: vec![],
                },
            )
            .map(|record| record.report_revision)
        }
    };
    let initial = store.get("tasks", TASK).unwrap().unwrap();
    let wrong = "ffffffffffffffffffffffffffffffffffffffff";
    assert!(report(wrong).is_err());
    assert_eq!(store.get("tasks", TASK).unwrap().unwrap(), initial);
    let check_dirty = || {
        let error = report(&tip).expect_err("ordinary report must refuse a dirty clone");
        if !dispatch_muse {
            assert_eq!(
                error.details.get("reason"),
                Some(&text("worktree_dirty")),
                "{error:?}"
            );
            assert_eq!(
                error.details.get("pathCount"),
                Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
            );
            assert!(error.message.contains("changed paths"));
            assert!(error.message.contains("尚未提交的變更"));
        }
    };
    std::fs::write(
        writer.join("unexpected-untracked"),
        b"not part of the candidate",
    )
    .unwrap();
    check_dirty();
    assert_eq!(store.get("tasks", TASK).unwrap().unwrap(), initial);
    std::fs::remove_file(writer.join("unexpected-untracked")).unwrap();
    std::fs::write(writer.join("candidate.txt"), b"unstaged edit").unwrap();
    check_dirty();
    assert_eq!(store.get("tasks", TASK).unwrap().unwrap(), initial);
    std::fs::write(writer.join("candidate.txt"), b"candidate").unwrap();
    if !dispatch_muse {
        let objects = writer.join(".git/objects");
        let excess: Vec<_> = (0..259)
            .map(|index| objects.join(format!("extra-{index}")))
            .collect();
        for entry in &excess {
            std::fs::create_dir(entry).unwrap();
        }
        let error = report(&tip).expect_err("ordinary report must bound its Git object inventory");
        assert_eq!(
            error.details.get("reason"),
            Some(&text("patch_inventory_limit"))
        );
        assert!(error.message.contains("Directory inventory"));
        assert!(error.message.contains("目錄清單超出限制"));
        assert_eq!(store.get("tasks", TASK).unwrap().unwrap(), initial);
        for entry in &excess {
            std::fs::remove_dir(entry).unwrap();
        }
    }
    let base = git(&runtime_git, &system, &repo, &["rev-parse", "HEAD"]);
    let reference = scope.candidate_ref().unwrap();
    git(
        &runtime_git,
        &system,
        &repo,
        &["update-ref", &reference, &base],
    );
    assert!(
        report(&tip).is_err(),
        "a competing sealed ref is never overwritten"
    );
    assert_eq!(
        git(
            &runtime_git,
            &system,
            &repo,
            &["rev-parse", "--verify", &reference]
        ),
        base
    );
    assert_eq!(store.get("tasks", TASK).unwrap().unwrap(), initial);
    git(
        &runtime_git,
        &system,
        &repo,
        &["update-ref", "-d", &reference, &base],
    );
    let reported =
        report(&tip).expect("ordinary report must seal the exact checked private commit");
    assert_eq!(reported, 1);
    assert_eq!(
        git(
            &runtime_git,
            &system,
            &repo,
            &["rev-parse", "--verify", &reference]
        ),
        tip
    );
    assert!(
        report(&tip).is_err(),
        "competing report cannot replace the sealed revision"
    );
    store
        .insert(
            "agents",
            &InsertRecord {
                id: LEADER.into(),
                fields: [
                    ("projectId", text(PROJECT)),
                    ("role", text("leader")),
                    ("status", text("IDLE")),
                    ("name", text("leader")),
                    ("runtimePluginId", text("openai.codex")),
                    ("modelId", text("gpt-5.5")),
                    ("modelSelection", explicit_model_selection()),
                    ("effort", text("high")),
                    ("createdAt", text(NOW)),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: REVIEWER.into(),
                fields: [
                    ("projectId", text(PROJECT)),
                    ("role", text("reviewer")),
                    ("status", text("IDLE")),
                    ("name", text("reviewer")),
                    ("runtimePluginId", text("meta.muse")),
                    ("modelId", text("muse-spark-1.3")),
                    ("modelSelection", explicit_model_selection()),
                    ("effort", text("high")),
                    ("createdAt", text(NOW)),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
            },
        )
        .unwrap();
    let mut output = Vec::new();
    let args = [
        "review",
        "assign",
        "--task",
        TASK,
        "--actor",
        "human:fixture",
        "--reviewer",
        REVIEWER,
    ]
    .map(str::to_owned);
    review(&args, &context, &mut output)
        .expect("installed review assign must materialize the exact candidate archive");
    let task = store.get("tasks", TASK).unwrap().unwrap();
    let JsonValue::Object(copy) = &task.fields["reviewCopy"] else {
        panic!("missing assigned review copy");
    };
    let JsonValue::String(dir) = &copy["dir"] else {
        panic!("missing assigned review directory");
    };
    assert_eq!(
        std::fs::read(Path::new(dir).join("candidate.txt")).unwrap(),
        b"candidate"
    );
    assert!(
        !Path::new(dir).join(".git").exists(),
        "archive must not expose the worker repository"
    );
    assert_eq!(
        std::fs::read(Path::new(dir).join("AGENTS.md")).unwrap(),
        b"base instructions\n"
    );
    assert!(!Path::new(dir).join("nested/GEMINI.md").exists());
    let JsonValue::String(scratch) = &copy["tmpDir"] else {
        panic!("missing scratch")
    };
    let diff = std::fs::read_to_string(Path::new(scratch).join("worker-review.diff")).unwrap();
    assert!(diff.contains("+approve worker change"));
    assert!(diff.contains("nested/gEmInI.md"));
    let (tip, dir, revision) = if dispatch_muse {
        installed_muse(state.as_ref(), &context, dir, &output);
        (tip, dir.clone(), 1)
    } else {
        assert_unknown_review_cleanup_refused(&state, dir);
        let fail = [
            "review",
            "record",
            "--task",
            TASK,
            "--actor",
            &format!("agent:{REVIEWER}"),
            "--reviewer",
            REVIEWER,
            "--verdict",
            "FAIL",
            "--summary",
            "Repair the candidate file",
        ]
        .map(str::to_owned);
        review(&fail, &context, &mut Vec::new()).expect("record FAIL for the sealed candidate");
        let rework = store.get("tasks", TASK).unwrap().unwrap();
        assert_eq!(rework.fields["state"], text("IN_PROGRESS"));
        assert!(!Path::new(dir).exists());

        let (request, owner) = launch_request(&state, services, &data, &writer, git_assets, 2);
        run_writer_job(&state, request, owner, 2, b'r');
        let repaired = git(&runtime_git, &system, &writer, &["rev-parse", "HEAD"]);
        assert_ne!(repaired, tip);
        assert_eq!(
            git(&runtime_git, &system, &writer, &["rev-parse", "HEAD^"]),
            base
        );
        assert_eq!(report(&repaired).expect("seal the reworked candidate"), 2);
        review(&args, &context, &mut Vec::new()).expect("assign the second candidate");
        let task = store.get("tasks", TASK).unwrap().unwrap();
        let JsonValue::Object(copy) = &task.fields["reviewCopy"] else {
            panic!("missing second review copy");
        };
        let JsonValue::String(second_dir) = &copy["dir"] else {
            panic!("missing second review directory");
        };
        assert_ne!(second_dir, dir);
        assert_eq!(
            std::fs::read(Path::new(second_dir).join("candidate.txt")).unwrap(),
            b"reworked candidate"
        );
        (repaired, second_dir.clone(), 2)
    };
    store
        .update("tasks", TASK, None, &mut |record| {
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("id".into(), text("fixture-review")),
                        ("verdict".into(), text("PASS")),
                        ("reviewedOid".into(), text(&tip)),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(revision)),
                        ),
                    ]
                    .into(),
                )]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let original = store.get("tasks", TASK).unwrap().unwrap();
    store
        .update("tasks", TASK, None, &mut |record| {
            let Some(JsonValue::Object(candidate)) = record.fields.get_mut("winCandidate") else {
                panic!("missing candidate evidence");
            };
            candidate.insert("ownerEpoch".into(), text("9999"));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let close = || {
        if dispatch_muse {
            return installed_task(
                &data,
                &system,
                &["task", "close", TASK, "--actor", "human:owner"],
            )
            .map(|_| ());
        }
        crate::close_sequence::close_sequence(
            &tasks,
            &scoped,
            &state,
            &crate::close_sequence::CloseRequest {
                project: PROJECT.into(),
                task_id: TASK.into(),
                actor: "human:owner".into(),
                reason: None,
                force: false,
                answer_seat: None,
                waive_reason: None,
            },
        )
        .map(|_| ())
    };
    assert!(
        close().is_err(),
        "forged writer proof cannot authorize close"
    );
    assert!(writer.is_dir());
    store
        .update("tasks", TASK, None, &mut |record| {
            record.fields.clone_from(&original.fields);
            Ok(Some(record.clone()))
        })
        .unwrap();
    close().expect("ordinary close follows the verified writer receipt");
    assert!(!writer.exists());
    assert!(
        !Path::new(&dir).exists(),
        "ordinary close removes only the verified inactive review copy"
    );
    assert!(repo.join(".git").is_dir());
    wefton_cli::compose::close_service_set(
        &mut set,
        &PlatformDeadline {
            operation_id: "native-writer-test-close".into(),
            phase: "close".into(),
            remaining_ms: 5000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

const REVIEW_BINDINGS: &str = "review_copy_bindings";
const REVIEW_PHASE: &str = "windows_review_phase";

fn assigned_review_binding(state: &dyn StatePorts, dir: &str) -> StoredRecord {
    let store = state.project_store(PROJECT).unwrap();
    let selected = text(dir);
    let rows = store
        .list(REVIEW_BINDINGS, &|row| {
            row.fields.get("copy_dir") == Some(&selected)
        })
        .unwrap();
    let [binding] = rows.as_slice() else {
        panic!("native review assignment must publish one binding for its exact copy");
    };
    binding.clone()
}

fn assert_unknown_review_cleanup_refused(state: &Arc<dyn StatePorts>, dir: &str) {
    use wefton_review::review_copy::{CopyRemovalReason, expire_review_copy, review_copies};
    let store = state.project_store(PROJECT).unwrap();
    let original = assigned_review_binding(state.as_ref(), dir);
    let updated = store
        .update(
            REVIEW_BINDINGS,
            &original.id,
            Some(original.version),
            &mut |row| {
                assert_eq!(row.fields.remove(REVIEW_PHASE), Some(text("unstarted")));
                Ok(None)
            },
        )
        .unwrap()
        .value;
    let copies = review_copies(
        state.clone(),
        PROJECT.into(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let error = expire_review_copy(
        &copies,
        TASK,
        CopyRemovalReason::Cancel,
        Some(Path::new(dir)),
    )
    .expect_err("missing native reviewer proof never authorizes copy removal");
    assert_eq!(
        error.details["reason"],
        text("windows_review_cleanup_unconfirmed")
    );
    assert!(error.message.contains("Reviewer Job termination"));
    assert!(error.message.contains("無法確認審查工作的終止與權限清理"));
    assert_eq!(
        std::fs::read(Path::new(dir).join("candidate.txt")).unwrap(),
        b"candidate"
    );
    store
        .update(
            REVIEW_BINDINGS,
            &original.id,
            Some(updated.version),
            &mut |row| {
                row.fields.clone_from(&original.fields);
                Ok(None)
            },
        )
        .unwrap();
}

const TEST_LIST_KEY_ID: &str = "test-only-windows-installed-muse";

fn test_signer() -> ring::signature::Ed25519KeyPair {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[57; 32]).unwrap()
}

pub(crate) fn native_fixture_list_key() -> wefton_contracts::runtime_list::verify::ListKey {
    use ring::signature::KeyPair;
    wefton_contracts::runtime_list::verify::ListKey {
        key_id: TEST_LIST_KEY_ID.into(),
        public_key: test_signer().public_key().as_ref().to_vec(),
    }
}

#[path = "windows_report_git_muse_tests.rs"]
mod muse;
use muse::installed_muse;
