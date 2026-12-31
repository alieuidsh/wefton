use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{
    io::{BufReader, Read},
    time::{Duration, Instant},
};
use wefton_contracts::runtime_list::{
    document::{parse_document, render_document},
    production_floor,
    resolve::{ResolvedIdentity, Target, resolve_launch},
    verify::{ListKey, open_envelope, production_list_keys},
};
use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
use wefton_isolation_backends::{
    win_egress::signed_endpoint_reference, win_mxc_retained::PolicyBoundWindowsFactory,
};

fn test_admission(request: &mut BackendSpawnRequest) -> ResolvedIdentity {
    let mut list = production_floor().expect("reviewed document schema");
    let cli = &mut list.clis[0];
    if request.runtime_id == "meta.muse" {
        cli.runtime_id.clone_from(&request.runtime_id);
        cli.protocol_id =
            wefton_transports::xport_native_rpc::codex_contract::MUSE_PROTOCOL_ID.into();
    }
    let protocol = cli.protocol_id.clone();
    let version = &mut cli.versions[0];
    request.version.selected_version = version.version.clone();
    let row = version
        .platforms
        .iter_mut()
        .find(|row| row.os == "windows" && row.arch == "x86_64")
        .expect("the production floor includes the Windows row");
    let evidence = request.policy.version_evidence.as_mut().unwrap();
    evidence.runtime_version = version.version.clone();
    row.executable.sha256 = evidence.binary_hash.clone();
    row.egress_hosts = vec!["api.example.org".into()];
    let test_key = Ed25519KeyPair::from_seed_unchecked(&[23; 32]).unwrap();
    let key_id = "test-only-winlift-full";
    let payload = render_document(&list);
    let envelope = serde_json::to_vec(&serde_json::json!({
        "key_id": key_id,
        "payload": STANDARD.encode(&payload),
        "signature": STANDARD.encode(test_key.sign(&payload).as_ref()),
    }))
    .unwrap();
    assert!(open_envelope(&envelope, &production_list_keys()).is_err());
    let checked = open_envelope(
        &envelope,
        &[ListKey {
            key_id: key_id.into(),
            public_key: test_key.public_key().as_ref().to_vec(),
        }],
    )
    .expect("TEST signature must verify");
    resolve_launch(
        &parse_document(&checked).expect("TEST payload must parse"),
        &[],
        &[],
        &request.scope.data_dir_identity,
        None,
        &Target {
            runtime_id: &request.runtime_id,
            os: "windows",
            arch: "x86_64",
        },
        &evidence.binary_hash,
        &|actual| actual == protocol,
    )
    .expect("TEST signed exact image must admit")
}

#[test]
fn full_network_launch_runs_in_the_restricted_job_without_a_relay() {
    let (root, mut request) = launchable_native_fixture();
    request.work.mode = "foreground".into();
    let runtime = root.path().join("winlift-full.exe");
    let copied = std::fs::copy(env!("CARGO_BIN_EXE_wefton-test-stub"), &runtime).unwrap();
    assert!((1..=128 * 1024 * 1024).contains(&copied));
    let digest = wefton_foundation::sha256_hex(&std::fs::read(&runtime).unwrap());
    request.version.canonical_executable_identity = runtime.to_str().unwrap().into();
    request
        .policy
        .version_evidence
        .as_mut()
        .unwrap()
        .binary_hash = digest;
    let admitted = test_admission(&mut request);
    request.policy.network.mode = NetworkMode::Full;
    request.policy.network.domain_policy_ref = signed_endpoint_reference(&admitted).unwrap();
    write_approval(
        root.path(),
        &root.path().join("dedicated"),
        plan::host_now_utc_secs() + 60,
    );

    let issued = request.clone();
    let factory = PolicyBoundWindowsFactory::new(move |current, _, _| {
        assert_eq!(current, &issued);
        Ok(())
    });
    let owner = Arc::new(FakeOwner {
        work: request.work.clone(),
        lease_id: request.lease.lease_id.clone(),
    });
    let bound = factory
        .bind(&request, owner, Arc::new(FakeProcess::default()))
        .expect("TEST admission binds");
    let started = match bound.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        other => panic!("TEST signed Full should start in the restricted job: {other:?}"),
    };
    let child = bound
        .take_stdio(&request, &started.tree, &started.stdio_refs)
        .expect("real retained streams");
    let (report, captured) = std::sync::mpsc::channel();
    let _pump = std::thread::spawn(move || {
        let mut line = Vec::new();
        for byte in BufReader::new(child.stdout).bytes().take(4096) {
            let Ok(byte) = byte else { return };
            if byte == b'\n' {
                let text = std::str::from_utf8(&line).unwrap_or_default().trim();
                if let Some(code) = text.strip_prefix("I2_DENY=") {
                    let _ = report.send(code.to_owned());
                    return;
                }
                line.clear();
            } else {
                line.push(byte);
            }
        }
    });
    let status = captured
        .recv_timeout(Duration::from_secs(60))
        .expect("the runtime reports what proxy it was given");
    assert_eq!(
        status, "fixture_InvalidData",
        "no relay: the runtime gets no proxy setting and reaches the network directly"
    );
    let start = Instant::now();
    bound
        .close(&request, &started.tree)
        .expect("restricted job close");
    assert!(start.elapsed() < Duration::from_secs(60));
    let stage = root.path().join(format!("egress-{}", started.tree.tree_id));
    assert!(
        matches!(std::fs::symlink_metadata(stage), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
        "no relay helper is staged"
    );
}

#[test]
fn prepared_muse_starts_native_one_shot_after_exact_argv() {
    use wefton_execution_ports::process::SpawnControls;
    use wefton_execution_ports::transport::{LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess};
    use wefton_transports::{
        PinnedMuseExpectation, authorize_muse_invocation, session_oneshot::OneShotLaunch,
    };
    let (root, mut request) = launchable_native_fixture();
    let image = root.path().join("winlift-muse.exe");
    let source = env!("CARGO_BIN_EXE_wefton-test-stub");
    let size = std::fs::copy(source, &image).unwrap();
    assert!((1..=128 * 1024 * 1024).contains(&size));
    let scratch = root.path().join("review-scratch");
    std::fs::create_dir(&scratch).unwrap();
    let cwd = root.path().join("work");
    let program = image.to_str().unwrap();
    request.runtime_id = "meta.muse".into();
    request.mode = "one-shot".into();
    request.work.runtime_id.clone_from(&request.runtime_id);
    request.work.mode.clone_from(&request.mode);
    request.lease.runtime_id.clone_from(&request.runtime_id);
    request.version.runtime_id.clone_from(&request.runtime_id);
    request.version.mode.clone_from(&request.mode);
    request.version.canonical_executable_identity = program.into();
    request.version.artifact_identity = program.into();
    request.profile_ref = "native-catalog:meta.muse:one-shot".into();
    request.argv_template_ref = "native-catalog:meta.muse:one-shot:argv".into();
    request.policy.role = "reviewer".into();
    request.policy.review_roots = vec![
        cwd.to_str().unwrap().into(),
        scratch.to_str().unwrap().into(),
    ];
    request.policy.sign_in_store_access_ref = format!("windows-muse:{}", request.lease.lease_id);
    let evidence = request.policy.version_evidence.as_mut().unwrap();
    evidence.runtime_id.clone_from(&request.runtime_id);
    evidence.binary_hash = wefton_foundation::sha256_hex(&std::fs::read(&image).unwrap());
    let admitted = test_admission(&mut request);
    request.policy.network.mode = NetworkMode::Full;
    request.policy.network.domain_policy_ref = signed_endpoint_reference(&admitted).unwrap();

    let issued = request.clone();
    let factory = PolicyBoundWindowsFactory::new(move |current, _, _| {
        assert_eq!(*current, issued);
        Ok(())
    });
    let owner = Arc::new(FakeOwner {
        work: request.work.clone(),
        lease_id: request.lease.lease_id.clone(),
    });
    let process: Arc<dyn ProcessPort> = Arc::new(FakeProcess::default());
    assert!(
        factory
            .bind(&request, owner.clone(), process.clone())
            .is_err()
    );
    let expectation = PinnedMuseExpectation {
        program: program.into(),
        cwd: cwd.clone(),
        model: Some("test-model".into()),
        effort: Some("high".into()),
        write_access: RuntimeWriteAccess::Write,
        allowed_argv_template: [
            "exec",
            "--json",
            "--disable-approval",
            "--trust-workspace",
            "--model",
            "test-model",
            "--effort",
            "high",
            "{prompt}",
        ]
        .map(str::to_owned)
        .to_vec(),
        max_prompt_bytes: 128,
        windows_cmdline_limit: 32767,
    };
    let args = expectation.allowed_argv_template.clone();
    let mut launch = OneShotLaunch {
        request: ProcessSpawnRequest {
            command: expectation.program.clone(),
            cwd: cwd.clone(),
            argv: args,
            environment: Default::default(),
            controls: SpawnControls::none(),
            deadline: request.deadline.clone(),
        },
        input: None,
    };
    launch.request.argv[8] = "a checked native prompt".into();
    let invocation = authorize_muse_invocation(&expectation, &launch).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let binding = factory
        .start_prepared_muse(&request, owner, process, invocation, muse_key(), deadline)
        .expect("the signed native Muse one-shot must start from its authorized argv");
    let tree = binding.started().tree.clone();
    let backend = binding.backend().clone();
    let open = RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: request.work.project_id.clone(),
            agent_id: request.work.agent_id.clone(),
            session_id: request.work.session_id.clone(),
            mode: RuntimeWriteAccess::Write,
        },
        runtime_id: request.runtime_id.clone(),
        mode: request.mode.clone(),
        plugin_version: request.version.selected_version.clone(),
        model: expectation.model.clone(),
        effort: expectation.effort.clone(),
        write_access: RuntimeWriteAccess::Write,
        cwd,
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: deadline,
            cleanup_budget: Duration::from_secs(3),
        },
        cancellation_ref: request.cancel_ref.clone(),
        session_id: None,
        compact: false,
    };
    let (_, child) = wefton_transports::take_prepared_stdio(binding, &open).unwrap();
    assert_eq!(child.tree, tree);
    let (send, receive) = std::sync::mpsc::channel();
    let _pump = std::thread::spawn(move || {
        let mut data = Vec::new();
        for byte in BufReader::new(child.stdout).bytes().take(128) {
            let Ok(byte) = byte else { return };
            data.push(byte);
            if byte == b'\n' {
                let _ = send.send(data);
                break;
            }
        }
    });
    let line = receive.recv_timeout(Duration::from_secs(60));
    let close = backend.close(&request, &tree);
    assert_eq!(line.unwrap().as_slice(), b"MUSE_FIXTURE_READY\n");
    close.expect("native one-shot job, process and red-list close");
    assert!(!scratch.join("unexpected").exists());
}
