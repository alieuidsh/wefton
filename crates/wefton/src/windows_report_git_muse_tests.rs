use super::*;

pub(super) fn installed_muse(
    state: &dyn StatePorts,
    context: &GlobalContext,
    copy: &str,
    assignment: &[u8],
) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use wefton_contracts::runtime_list::{
        document::{CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow, render_document},
        production_floor,
        refresh::load_envelope,
        verify::{open_envelope, production_list_keys},
    };
    use wefton_plugins::registry::{
        n01_runtime_list_store::write_cache,
        n01_runtime_ready::{ReadyRuntime, mark_ready},
    };
    let data = &context.data_dir;
    let own = std::env::current_exe().unwrap();
    let image = own
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("wefton-test-stub.exe");
    let program = data.join("installed-test-muse.exe");
    let size = std::fs::copy(&image, &program)
        .expect("package test builds the dedicated TEST runtime binary");
    assert!((1..=64 * 1024 * 1024).contains(&size));
    let digest = wefton_foundation::sha256_hex(&std::fs::read(&program).unwrap());
    let floor = production_floor().unwrap();
    let mut document = crate::app_entry::runtime_test_support::list_for_signing();
    document.sequence += 1;
    document.clis.push(CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: wefton_transports::xport_native_rpc::codex_contract::MUSE_PROTOCOL_ID.into(),
        min_version: "1.2.3".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.2.3".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                os: "windows".into(),
                arch: std::env::consts::ARCH.into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: Some(digest.clone()),
                manifest_url: Some("https://muse-manifest.test.invalid/fixture.json".into()),
                executable: FileEntry {
                    relpath: "installed-test-muse.exe".into(),
                    sha256: digest.clone(),
                },
                helpers: vec![],
                egress_hosts: vec!["api.example.org".into()],

                replaces: None,
            }],
        }],
    });
    let payload = render_document(&document);
    let envelope = serde_json::to_vec(&serde_json::json!({
        "key_id": TEST_LIST_KEY_ID,
        "payload": STANDARD.encode(&payload),
        "signature": STANDARD.encode(test_signer().sign(&payload)),
    }))
    .unwrap();
    assert!(
        open_envelope(&envelope, &production_list_keys()).is_err(),
        "production must never trust the TEST signer"
    );
    assert_eq!(
        load_envelope(&floor, &[native_fixture_list_key()], &envelope).unwrap(),
        document
    );
    let manifest = JsonValue::Object(BTreeMap::from([
        ("kind".into(), text("AgentRuntimePlugin")),
        (
            "metadata".into(),
            JsonValue::Object(BTreeMap::from([
                ("id".into(), text("meta.muse")),
                ("name".into(), text("TEST signed Muse")),
                ("version".into(), text("1.2.3")),
            ])),
        ),
    ]));
    let scope = wefton_host_state::platform_scope::platform_scope(data).unwrap();
    mark_ready(
        state.filesystem(),
        &ReadyRuntime {
            id: "meta.muse",
            plugin_version: "1.2.3",
            binary_path: &path(&program),
            digest: &digest,
            manifest: &manifest,
            actor: "human:fixture",
            tested_at: std::time::SystemTime::now(),
            data_dir_identity: &scope.data_dir_identity,
            schema_hash: Some("afafafafafafafafafafafafafafafafafafafafafafafafafafafafafafafaf"),
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
    write_cache(state.filesystem(), &envelope).unwrap();
    use crate::app_entry::runtime_fetch::{NoFetch, RuntimeListInputs};
    let admitted = crate::app_entry::runtime_launch::resolve_admitted(
        state,
        &scope.data_dir_identity,
        &RuntimeListInputs::production(Arc::new(NoFetch)),
        "meta.muse",
        std::time::SystemTime::now(),
    )
    .expect("TEST signed runtime must preserve the floor and resolve through real admission");
    assert!(
        wefton_isolation_backends::win_egress::signed_endpoint_reference(&admitted)
            .unwrap()
            .is_some()
    );
    state
        .store()
        .update("projects", PROJECT, None, &mut |project| {
            let Some(JsonValue::Object(policy)) = project.fields.get_mut("policy") else {
                panic!("missing fixture policy");
            };
            let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else {
                panic!("missing fixture sandbox");
            };
            sandbox.insert("network".into(), text("full"));
            project.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(project.version + 1)),
            );
            Ok(Some(project.clone()))
        })
        .unwrap();

    let assignment: serde_json::Value = serde_json::from_slice(assignment).unwrap();
    let run = assignment["review_request"]["runId"]
        .as_str()
        .or_else(|| assignment["runId"].as_str())
        .unwrap();
    let system = PathBuf::from(wefton_process::win_process::windows_system_root().unwrap());
    let mut child_env = env(&system, &image);
    child_env.insert("META_API_KEY".into(), "test-only-installed-muse-key".into());
    child_env.insert("WF_NATIVE_MUSE_TEST_DATA".into(), path(data));
    child_env.insert("WF_NATIVE_MUSE_TEST_RUN".into(), run.into());
    child_env.insert(
        "WF_NATIVE_MUSE_TEST_RELAY_IMAGE".into(),
        path(&image.with_file_name("wefton.exe")),
    );

    let dos = crate::app_entry::win_candidate::checked_git_dos_path;
    let outcome = bounded::run_bounded(BoundedSpec {
        program: path(&dos(&own).unwrap()),
        cwd: dos(data).unwrap(),
        args: ["--exact", "windows_report_git::tests::installed_prepared_muse_reviews_the_sealed_writer_candidate",
            "--nocapture"].map(str::to_owned).to_vec(),
        env: child_env, stdin: BoundedStdin::Null, timeout: Duration::from_secs(90),
        cleanup: Duration::from_secs(5), max_output: 16384, stdout_cap: 8192, stderr_cap: 8192,
        appcontainer_sid: None,
    });
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert_eq!(
        outcome.exit_code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&outcome.stdout),
        String::from_utf8_lossy(&outcome.stderr)
    );
    assert_eq!(
        std::fs::read(Path::new(copy).join("candidate.txt")).unwrap(),
        b"candidate"
    );
    let envelope = Path::new(copy).parent().and_then(Path::parent).unwrap();
    assert_eq!(
        std::fs::read(envelope.join("scratch/files/installed-muse-marker")).unwrap(),
        b"reviewed exact readonly copy",
    );
    let receipt = assigned_review_binding(state, copy);
    assert_eq!(
        receipt.fields.get(REVIEW_PHASE),
        Some(&text("closed")),
        "installed Muse teardown must record verified Job close, not leave the copy unstarted"
    );
    let Some(JsonValue::String(tree)) = receipt.fields.get("windows_review_closed_tree") else {
        panic!("reviewer close is missing its verified Job tree");
    };
    assert!(!tree.is_empty());
    let tree = text(tree);
    let dispatch = state
        .project_store(PROJECT)
        .unwrap()
        .list("turn-dispatch-evidence", &|row| {
            row.fields.get("runtime_turn_ref") == Some(&tree)
        })
        .unwrap();
    let [row] = dispatch.as_slice() else {
        panic!("installed acceptance must record the same Job tree as the reviewer close receipt");
    };
    assert_eq!(row.fields["state"], text("dispatched"));
}
