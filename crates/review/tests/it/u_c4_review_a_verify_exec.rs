use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::harness::{
    RecordingBackend, RecordingFilesystem, RecordingProcess, abs_host_dir, allowed, check_map,
    fixture_executor, run_request,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::verify_checks::apply_required_checks;
use wefton_review::verify_exec::{CheckIsolation, run_checks, validate_check_definitions};

#[test]
fn r11_verify_checks_known_executable() {
    let result = validate_check_definitions(&check_map("lint", &["node"]), &allowed());
    let mut want = BTreeMap::new();
    want.insert("lint".to_string(), vec!["node".to_string()]);
    match result {
        Ok(map) => assert_eq!(map, want),
        Err(e) => panic!("unexpected refusal: {}", e.message),
    }
}

#[test]
fn r11_verify_checks_unknown_executable() {
    let result = validate_check_definitions(&check_map("lint", &["git"]), &allowed());
    match result {
        Ok(_) => panic!("expected unknown executable refusal"),
        Err(e) => {
            assert_eq!(e.code, ErrorCode::Forbidden);
            assert_eq!(
                e.message,
                "executable is not provided by the installed check image / 已安裝的檢查映像未提供此執行檔"
            );
        }
    }
}

#[test]
fn sandbox_unavailable_refuses_before_launch() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let filesystem = Arc::new(RecordingFilesystem::default());
    let executor = fixture_executor(process.clone(), backend.clone(), filesystem.clone());
    let mut request = run_request();
    request.commands[0].sandbox = true;
    let result = run_checks(&executor, &request);
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.message,
                "sandboxed verification requires a disposable copy"
            );
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("sandbox_unavailable".into()))
            );
        }
        Ok(rows) => panic!("expected refusal, got {} rows", rows.len()),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    assert_eq!(filesystem.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn unsandboxed_checks_use_process_port() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let filesystem = Arc::new(RecordingFilesystem::default());
    let executor = fixture_executor(process.clone(), backend.clone(), filesystem);
    let result = run_checks(&executor, &run_request());
    let rows = match result {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.isolation == CheckIsolation::Process && row.exit_code == Some(0))
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn npm_rejects_disallowed_subcommand() {
    let result = validate_check_definitions(&check_map("install", &["npm", "install"]), &allowed());
    match result {
        Ok(_) => panic!("expected a forbidden npm subcommand to be rejected"),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.message,
                "npm subcommand is not allowed; use test, run, run-script or start"
            );
        }
    }
}

#[test]
fn code_execution_flags_are_refused_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let filesystem = Arc::new(RecordingFilesystem::default());
    let executor = fixture_executor(process.clone(), backend.clone(), filesystem);
    let mut request = run_request();
    request.commands[0].argv[1] = "-e".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "argv contains a code-execution flag");
        }
        Ok(_) => panic!("expected code-execution flag refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn dangerous_flags_on_later_checks_do_not_spawn_earlier_checks() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands[1].argv = vec!["node".into(), "--eval=code".into()];
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.message, "argv contains a code-execution flag");
        }
        Ok(_) => panic!("expected code-execution flag refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn named_code_execution_flags_are_refused() {
    let executables = ["node", "git", "bash", "sh", "npm"];
    let allowed = executables
        .iter()
        .map(|s| (*s).to_string())
        .collect::<Vec<_>>();
    for (executable, flag) in [
        ("node", "-e"),
        ("node", "-p"),
        ("node", "--eval"),
        ("node", "-e=code"),
        ("node", "-p=code"),
        ("node", "--eval=code"),
        ("node", "--print"),
        ("git", "-c"),
        ("git", "--config-env"),
        ("git", "-c=value"),
        ("git", "--config-env=value"),
        ("bash", "-c"),
        ("sh", "-c"),
        ("npm", "--script-shell"),
        ("npm", "--script-shell=value"),
    ] {
        match validate_check_definitions(&check_map("lint", &[executable, flag]), &allowed) {
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert_eq!(error.message, "argv contains a code-execution flag");
            }
            Ok(_) => panic!("expected code-execution flag refusal for {executable} {flag}"),
        }
    }
}

#[test]
fn unknown_executable_never_spawns() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands[0].argv[0] = "git".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert_eq!(
                error.message,
                "executable is not provided by the installed check image / 已安裝的檢查映像未提供此執行檔"
            );
        }
        Ok(_) => panic!("expected unknown executable refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn relative_temp_parent_is_ignored() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.temp_parent = PathBuf::from("relative-temp");
    let rows = match run_checks(&executor, &request) {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.isolation == CheckIsolation::Process)
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
}

#[test]
fn temp_parent_inside_root_is_ignored() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.temp_parent = request.root.join("temp");
    let rows = match run_checks(&executor, &request) {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.isolation == CheckIsolation::Process)
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
}

#[test]
fn outside_temp_parent_is_accepted() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let rows = match run_checks(&executor, &run_request()) {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
}

#[test]
fn sandboxed_later_command_refuses_before_any_launch() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands[1].sandbox = true;
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.message,
                "sandboxed verification requires a disposable copy"
            );
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("sandbox_unavailable".into()))
            );
        }
        Ok(_) => panic!("expected sandbox refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn process_receives_program_and_arguments_separately() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands[0]
        .argv
        .push("literal space; not a shell".into());
    let result = run_checks(&executor, &request);
    assert!(result.is_ok());
    let recorded = process.requests.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].command, "node");
    assert!(
        recorded[0].argv == vec!["one", "literal space; not a shell"],
        "process argv must match exactly"
    );
    assert_eq!(recorded[0].cwd, request.root.join("."));
    let expected = [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_VALUE_0",
    ];
    assert_eq!(
        recorded[0]
            .environment
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        expected.to_vec()
    );
}

#[test]
fn cwd_parent_segments_refused_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    for cwd in [
        "../x".to_string(),
        request
            .root
            .join("a/../../x")
            .to_string_lossy()
            .into_owned(),
    ] {
        request.cwd = cwd;
        match run_checks(&executor, &request) {
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert_eq!(
                    error.message,
                    "cwd and root must not contain parent segments"
                );
            }
            Ok(_) => panic!("expected parent segment refusal"),
        }
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn empty_allowed_executables_fails_closed() {
    match validate_check_definitions(&check_map("lint", &["node"]), &[]) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.message,
                "executable is not provided by the installed check image / 已安裝的檢查映像未提供此執行檔"
            );
        }
        Ok(_) => panic!("expected an empty allowlist refusal"),
    }
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.allowed_executables.clear();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.message,
                "executable is not provided by the installed check image / 已安裝的檢查映像未提供此執行檔"
            );
        }
        Ok(_) => panic!("expected an empty allowlist refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

mod timeout_overflow_fakes {
    use crate::harness::{
        RecordingBackend, RecordingFilesystem, RecordingProcess, fixture_executor,
    };
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;
    use wefton_contracts::usage_records::UsageLaunchContext;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_review::verify_checks::{CheckVerifier, check_verifier};
    use wefton_state_ports::{audit as au, credentials as cr, store as st};
    fn unsupported<T>() -> Result<T, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fake".into(),
            details: BTreeMap::new(),
        })
    }
    pub struct Store(pub BTreeMap<(String, String), st::StoredRecord>);
    impl st::StorePort for Store {
        #[rustfmt::skip]
        fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
        fn get(&self, collection: &str, id: &str) -> Result<Option<st::StoredRecord>, WeftonError> {
            Ok(self.0.get(&(collection.into(), id.into())).cloned())
        }
        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&st::StoredRecord) -> bool,
        ) -> Result<Vec<st::StoredRecord>, WeftonError> {
            unsupported()
        }
        fn insert(
            &self,
            _: &str,
            _: &st::InsertRecord,
        ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
            unsupported()
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            _: Option<u64>,
            mutate: &mut dyn FnMut(
                &mut st::StoredRecord,
            ) -> Result<Option<st::StoredRecord>, WeftonError>,
        ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
            let mut record = self
                .0
                .get(&(collection.into(), id.into()))
                .cloned()
                .ok_or_else(|| WeftonError {
                    code: ErrorCode::NotFound,
                    message: "fake record not found".into(),
                    details: BTreeMap::new(),
                })?;
            let value = mutate(&mut record)?.unwrap_or(record);
            Ok(st::DurableCommit { value })
        }
        fn update_many(
            &self,
            _: &str,
            _: &[st::VersionedPatch],
        ) -> Result<st::DurableCommit<Vec<st::StoredRecord>>, WeftonError> {
            unsupported()
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<st::DurableCommit<bool>, WeftonError> {
            unsupported()
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&st::StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unsupported()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&st::StoredRecord) -> bool,
            _: &mut dyn FnMut(&st::StoredRecord) -> Result<st::InsertRecord, WeftonError>,
        ) -> Result<st::DurableCommit<Vec<String>>, WeftonError> {
            unsupported()
        }
        fn acquire_file_lock(
            &self,
            _: &Path,
            _: &st::LockOptions,
        ) -> Result<Box<dyn st::AdvisoryLock>, WeftonError> {
            unsupported()
        }
    }
    struct Audit;
    impl au::AuditPort for Audit {
        fn read_tail(
            &self,
            _: usize,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<au::AuditRecord>, WeftonError> {
            unsupported()
        }
        fn read_since(
            &self,
            _: u64,
            _: &mut dyn FnMut(u64),
        ) -> Result<Vec<au::AuditRecord>, WeftonError> {
            unsupported()
        }
        fn append(
            &self,
            _: &au::SanitizedAuditEvent,
            _: &mut dyn FnMut(u64),
        ) -> Result<au::AuditRecord, WeftonError> {
            unsupported()
        }
        fn verify(
            &self,
            _: &au::AuditVerifyOptions,
            _: &mut dyn FnMut(u64),
        ) -> Result<au::AuditVerification, WeftonError> {
            unsupported()
        }
        fn archive(
            &self,
            _: &au::AuditArchiveRequest,
            _: &mut dyn FnMut(u64),
        ) -> Result<au::AuditArchiveResult, WeftonError> {
            unsupported()
        }
    }
    struct Credentials;
    impl cr::CredentialPort for Credentials {
        fn save(
            &self,
            _: &UsageLaunchContext,
            _: &[u8],
        ) -> Result<st::DurableCommit<cr::CredentialReference>, WeftonError> {
            unsupported()
        }
        fn acquire(
            &self,
            _: &cr::CredentialReference,
            _: &UsageLaunchContext,
        ) -> Result<Box<dyn cr::CredentialLease>, WeftonError> {
            unsupported()
        }
    }
    struct State {
        store: Store,
        audit: Audit,
        credentials: Credentials,
        filesystem: RecordingFilesystem,
    }
    impl st::StatePorts for State {
        fn store(&self) -> &dyn st::StorePort {
            &self.store
        }
        fn audit(&self) -> &dyn au::AuditPort {
            &self.audit
        }
        fn credentials(&self) -> &dyn cr::CredentialPort {
            &self.credentials
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.filesystem
        }
        fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> {
            unsupported()
        }
    }
    pub(super) fn verifier(
        records: Vec<(&str, st::StoredRecord)>,
        process: Arc<RecordingProcess>,
    ) -> CheckVerifier {
        let entries = records
            .into_iter()
            .map(|(collection, record)| ((collection.to_string(), record.id.clone()), record))
            .collect();
        let state = State {
            store: Store(entries),
            audit: Audit,
            credentials: Credentials,
            filesystem: RecordingFilesystem::default(),
        };
        let executor = fixture_executor(
            process,
            Arc::new(RecordingBackend::default()),
            Arc::new(RecordingFilesystem::default()),
        );
        check_verifier(Arc::new(state), Arc::new(executor))
    }
}

fn timeout_step_verifier(
    timeout_s: u64,
    process: Arc<RecordingProcess>,
    sandbox: bool,
) -> wefton_review::verify_checks::CheckVerifier {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::StoredRecord;
    let definition = |timeout| {
        JsonValue::Object(BTreeMap::from([
            (
                "argv".into(),
                JsonValue::Array(vec![JsonValue::String("node".into())]),
            ),
            (
                "wall_s".into(),
                JsonValue::Number(JsonNumber::Unsigned(timeout)),
            ),
        ]))
    };
    let policy = JsonValue::Object(BTreeMap::from([
        (
            "requiredChecks".into(),
            JsonValue::Array(vec![JsonValue::String("later".into())]),
        ),
        (
            if sandbox { "sandbox_checks" } else { "checks" }.into(),
            JsonValue::Object(BTreeMap::from([("later".into(), definition(timeout_s))])),
        ),
    ]));
    let record = |id: &str, fields| StoredRecord {
        id: id.into(),
        version: 1,
        fields,
    };
    let task = record(
        "task",
        BTreeMap::from([
            ("state".into(), JsonValue::String("REPORTED".into())),
            ("projectId".into(), JsonValue::String("project".into())),
            ("assignee".into(), JsonValue::String("agent".into())),
        ]),
    );
    let project = record("project", BTreeMap::from([("policy".into(), policy)]));
    let agent = record(
        "agent",
        BTreeMap::from([(
            "worktree".into(),
            JsonValue::String(abs_host_dir("verify-root").to_string_lossy().into_owned()),
        )]),
    );
    timeout_overflow_fakes::verifier(
        vec![("tasks", task), ("projects", project), ("agents", agent)],
        process,
    )
}

#[test]
fn verify_checks_step_timeout_overflow_refused_before_spawn() {
    // A stored timeout past a day is not a definition: the step refuses
    // it before anything spawns, and the run records the refusal as the
    // runner failure (see p110_failrec).
    for timeout_s in [u64::MAX / 1000 + 1, u64::MAX] {
        let process = Arc::new(RecordingProcess::default());
        let verifier = timeout_step_verifier(timeout_s, process.clone(), true);
        match wefton_review::verify_checks::verify_checks_step(&verifier, "task", None) {
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert!(
                    error.message.contains("wall_s is too large"),
                    "unexpected reason: {error:?}"
                );
            }
            Ok(result) => panic!("expected a refusal, got {result:?}"),
        }
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn verify_checks_step_timeout_control() {
    let process = Arc::new(RecordingProcess::default());
    let verifier = timeout_step_verifier(1, process.clone(), false);
    match wefton_review::verify_checks::verify_checks_step(&verifier, "task", None) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("host_check_refused".into()))
            );
        }
        Ok(_) => panic!("a host check definition must be refused"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn verify_checks_step_timeout_at_bound_still_host_refused() {
    // A day is the most a definition may ask; a host check at the bound is
    // still refused as a host check, past it is not a definition at all.
    let process = Arc::new(RecordingProcess::default());
    let verifier = timeout_step_verifier(86_400, process.clone(), false);
    match wefton_review::verify_checks::verify_checks_step(&verifier, "task", None) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("host_check_refused".into()))
            );
        }
        Ok(_) => panic!("a host check definition must be refused"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

fn policy_object() -> JsonValue {
    JsonValue::Object(BTreeMap::new())
}

#[test]
fn installed_check_image_provides_only_the_shell() {
    use wefton_review::verify_checks::{host_check_tool_available, sandbox_check_executables};

    // The image supplies sh. Linux x86_64 also mounts system tools read-only.
    // Neither an arbitrary installed tool nor Cargo's detection-only projection
    // is permission to name that executable in a checks file.
    let mut expected = vec!["sh"];
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        expected.extend(
            [
                "npm", "go", "python3", "pytest", "tox", "mvn", "gradle", "make", "just", "ctest",
                "dotnet", "composer", "bundle", "rspec", "deno", "pnpm", "yarn", "bun",
            ]
            .into_iter()
            .filter(|tool| host_check_tool_available(tool)),
        );
    }
    assert_eq!(sandbox_check_executables(), expected);
    let mut policy = policy_object();
    apply_required_checks(&mut policy, &check_map("test", &["sh", "scripts/test.sh"]))
        .expect("sh is provided by the installed check image");
    for argv in [
        vec!["cargo", "test"],
        vec!["python3", "-m", "pytest"],
        vec!["pytest"],
        vec!["go", "test", "./..."],
        vec!["make", "test"],
        vec!["node"],
        vec!["npm", "test"],
    ] {
        let mut policy = policy_object();
        let checks = check_map("test", &argv);
        let result = apply_required_checks(&mut policy, &checks);
        if expected.contains(&argv[0]) {
            result.unwrap();
            assert_eq!(
                policy,
                JsonValue::Object(BTreeMap::from([
                    ("sandbox_checks".into(), checks),
                    (
                        "required_checks".into(),
                        JsonValue::Array(vec![JsonValue::String("test".into())])
                    ),
                ])),
                "{argv:?}"
            );
            continue;
        }
        let error = result.expect_err("unavailable or unlisted executable must be refused");
        assert_eq!(error.code, ErrorCode::Forbidden, "{argv:?}");
        assert_eq!(
            error.message,
            "executable is not provided by the installed check image / 已安裝的檢查映像未提供此執行檔",
            "{argv:?}"
        );
    }
    let mut policy = policy_object();
    let error = apply_required_checks(&mut policy, &check_map("test", &["/bin/rm"])).unwrap_err();
    assert_eq!(error.message, "argv[0] must be a bare executable name");
}
