use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_review::verify_checks::{
    check_definition_of, checks_of_task, compare_claims, host_check_timeout_s,
};
use wefton_review::verify_exec::{CheckIsolation, CheckRunEvidence};
use wefton_review_rules::review_directives::CheckLine;

fn policy_fixture() -> JsonValue {
    let mut unit_argv = BTreeMap::new();
    unit_argv.insert(
        "argv".to_string(),
        JsonValue::Array(vec![
            JsonValue::String("npm".to_string()),
            JsonValue::String("test".to_string()),
        ]),
    );
    let mut lint_argv = BTreeMap::new();
    lint_argv.insert(
        "argv".to_string(),
        JsonValue::Array(vec![
            JsonValue::String("npx".to_string()),
            JsonValue::String("eslint".to_string()),
            JsonValue::String(".".to_string()),
        ]),
    );
    lint_argv.insert(
        "wall_s".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(300)),
    );
    let mut checks = BTreeMap::new();
    checks.insert("unit".to_string(), JsonValue::Object(unit_argv));
    let mut sandbox_checks = BTreeMap::new();
    sandbox_checks.insert("lint".to_string(), JsonValue::Object(lint_argv));
    JsonValue::Object(BTreeMap::from([
        ("checks".to_string(), JsonValue::Object(checks)),
        (
            "sandbox_checks".to_string(),
            JsonValue::Object(sandbox_checks),
        ),
    ]))
}

#[test]
fn checkfit_unknown_field_cannot_fall_through_to_same_named_check() {
    let entry = |extra: bool| {
        let mut fields = BTreeMap::from([(
            "argv".to_string(),
            JsonValue::Array(vec![JsonValue::String("sh".into())]),
        )]);
        if extra {
            fields.insert(
                "wall_seconds".into(),
                JsonValue::Number(JsonNumber::Unsigned(10)),
            );
        }
        JsonValue::Object(fields)
    };
    let policy = JsonValue::Object(BTreeMap::from([
        (
            "checks".into(),
            JsonValue::Object(BTreeMap::from([("unit".into(), entry(true))])),
        ),
        (
            "sandbox_checks".into(),
            JsonValue::Object(BTreeMap::from([("unit".into(), entry(false))])),
        ),
    ]));
    assert!(check_definition_of(&policy, "unit").is_none());
    let issue = wefton_review::verify_checks::definition_issue(&policy, "unit").unwrap();
    assert!(
        issue.contains("wall_seconds") && issue.contains("未知的檢查欄位"),
        "{issue}"
    );
}

fn judged_lint_evidence(exit_code: i32) -> CheckRunEvidence {
    CheckRunEvidence {
        name: "lint".to_string(),
        argv: vec!["npx".to_string(), "eslint".to_string(), ".".to_string()],
        hidden: None,
        exit_code: Some(exit_code),
        timed_out: false,
        duration_ms: 1,
        log_path: "lint.log".to_string(),
        log_sha256: String::new(),
        run_id: String::new(),
        spawn_error: None,
        isolation: CheckIsolation::Process,
        infra_error: false,
        stdout_tail: None,
        stderr_tail: None,
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    }
}

#[test]
fn r11_verify_checks_host_timeout() {
    assert_eq!(host_check_timeout_s(), 600);
}

#[test]
fn r18_verify_checks_unique_names() {
    let policy = policy_fixture();
    let task = JsonValue::Object(BTreeMap::from([(
        "meta".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "checks".to_string(),
            JsonValue::Array(vec![
                JsonValue::String("unit".to_string()),
                JsonValue::String("unit".to_string()),
            ]),
        )])),
    )]));
    let defs = checks_of_task(&policy, &task);
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].name, "unit");
    assert!(!defs[0].sandbox);
    assert!(defs[0].argv == vec!["npm", "test"], "check argv must match");
    assert_eq!(defs[0].timeout_s, 600);
    assert_eq!(
        check_definition_of(&policy, "lint").map(|d| d.sandbox),
        Some(true)
    );
}

#[test]
fn r11_verify_checks_claim_mismatch() {
    let claims = vec![CheckLine {
        name: "lint".to_string(),
        exit_code: 0,
    }];
    let evidence = vec![judged_lint_evidence(1)];
    let result = compare_claims(&claims, &evidence, "p");
    assert_eq!(result.failed, vec!["lint".to_string()]);
    assert_eq!(result.unclaimed.len(), 0);
    assert_eq!(result.mismatches.len(), 1);
    assert_eq!(result.mismatches[0].name, "lint");
    assert_eq!(result.mismatches[0].claimed, 0);
    assert_eq!(result.mismatches[0].exit_code, Some(1));
}

#[test]
fn r11_verify_checks_unclaimed() {
    let claims: Vec<CheckLine> = vec![];
    let evidence = vec![judged_lint_evidence(0)];
    let result = compare_claims(&claims, &evidence, "p");
    assert_eq!(result.unclaimed, vec!["lint".to_string()]);
    assert_eq!(result.failed.len(), 0);
    assert_eq!(result.mismatches.len(), 0);
}

#[test]
fn spawn_error_is_not_a_check_verdict() {
    let mut evidence = judged_lint_evidence(-1);
    evidence.spawn_error = Some("spawn failed".to_string());
    let claims = vec![CheckLine {
        name: "lint".to_string(),
        exit_code: 0,
    }];
    let result = compare_claims(&claims, &[evidence], "p");
    assert!(result.failed.is_empty());
    assert!(result.mismatches.is_empty());
}

#[test]
fn empty_argv_is_a_defined_check() {
    let entry = JsonValue::Object(BTreeMap::from([(
        "argv".to_string(),
        JsonValue::Array(vec![]),
    )]));
    let policy = JsonValue::Object(BTreeMap::from([(
        "checks".to_string(),
        JsonValue::Object(BTreeMap::from([("unit".to_string(), entry)])),
    )]));
    let definition = check_definition_of(&policy, "unit");
    assert!(definition.is_some());
    assert!(
        definition.map(|d| d.argv) == Some(Vec::new()),
        "empty check argv must match"
    );
}

#[test]
fn check_definition_of_empty_name() {
    assert_eq!(check_definition_of(&policy_fixture(), ""), None);
}

#[test]
fn check_definition_missing_policy() {
    assert_eq!(check_definition_of(&JsonValue::Null, "unit"), None);
}

#[test]
fn checks_empty_list() {
    let task = JsonValue::Object(BTreeMap::from([(
        "meta".into(),
        JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![]),
        )])),
    )]));
    assert!(checks_of_task(&policy_fixture(), &task).is_empty());
}

#[test]
fn checks_invalid_entry_skipped() {
    let task = JsonValue::Object(BTreeMap::from([(
        "meta".into(),
        JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![JsonValue::Null, JsonValue::String("unit".into())]),
        )])),
    )]));
    let names: Vec<String> = checks_of_task(&policy_fixture(), &task)
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert_eq!(names, vec!["unit"]);
}

#[test]
fn checks_distinct_definitions() {
    let task = JsonValue::Object(BTreeMap::from([(
        "meta".into(),
        JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![
                JsonValue::String("unit".into()),
                JsonValue::String("lint".into()),
            ]),
        )])),
    )]));
    let names: Vec<String> = checks_of_task(&policy_fixture(), &task)
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert_eq!(names, vec!["unit", "lint"]);
}

#[test]
fn last_claim_wins() {
    let claims = vec![
        CheckLine {
            name: "lint".into(),
            exit_code: 0,
        },
        CheckLine {
            name: "lint".into(),
            exit_code: 1,
        },
    ];
    let result = compare_claims(&claims, &[judged_lint_evidence(1)], "p");
    assert!(result.mismatches.is_empty());
    assert_eq!(result.failed, vec!["lint"]);
    assert!(result.unclaimed.is_empty());
}

#[test]
fn infrastructure_evidence_is_skipped() {
    let mut evidence = judged_lint_evidence(1);
    evidence.infra_error = true;
    let result = compare_claims(&[], &[evidence], "p");
    assert!(result.failed.is_empty());
    assert!(result.unclaimed.is_empty());
    assert!(result.mismatches.is_empty());
}

#[test]
fn valid_host_definition_by_name() {
    let definition = check_definition_of(&policy_fixture(), "unit");
    assert_eq!(definition.map(|d| d.name), Some("unit".to_string()));
}

#[test]
fn valid_host_definition_by_policy() {
    let definition = check_definition_of(&policy_fixture(), "unit");
    assert!(
        definition.map(|d| d.argv) == Some(vec!["npm".into(), "test".into()]),
        "host check argv must match"
    );
}

#[test]
fn invalid_or_unknown_names() {
    for name in [" ", "é", "missing"] {
        assert_eq!(check_definition_of(&policy_fixture(), name), None);
    }
}

#[test]
fn check_name_length_bounds() {
    let names = ["a".repeat(39), "a".repeat(40), "a".repeat(41)];
    let entry = JsonValue::Object(BTreeMap::from([("argv".into(), JsonValue::Array(vec![]))]));
    let checks = names
        .iter()
        .map(|name| (name.clone(), entry.clone()))
        .collect();
    let policy = JsonValue::Object(BTreeMap::from([(
        "checks".into(),
        JsonValue::Object(checks),
    )]));
    assert_eq!(
        check_definition_of(&policy, &names[0]).map(|d| d.name),
        Some(names[0].clone())
    );
    assert_eq!(
        check_definition_of(&policy, &names[1]).map(|d| d.name),
        Some(names[1].clone())
    );
    assert_eq!(check_definition_of(&policy, &names[2]), None);
}

fn non_definition_policies() -> Vec<JsonValue> {
    vec![
        JsonValue::String(String::new()),
        JsonValue::String(" ".into()),
        JsonValue::String("é".into()),
        JsonValue::Number(JsonNumber::Signed(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Array(vec![]),
        JsonValue::Object(BTreeMap::new()),
        JsonValue::Object(BTreeMap::from([("extra".into(), JsonValue::Null)])),
    ]
}

#[test]
fn policy_without_definition() {
    for policy in non_definition_policies() {
        assert_eq!(check_definition_of(&policy, "unit"), None);
    }
}

#[test]
fn task_with_policy_without_definition() {
    let task = JsonValue::Object(BTreeMap::from([(
        "meta".into(),
        JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![JsonValue::String("unit".into())]),
        )])),
    )]));
    for policy in non_definition_policies()
        .into_iter()
        .chain([JsonValue::Null])
    {
        assert_eq!(checks_of_task(&policy, &task).len(), 0);
    }
}

#[test]
fn empty_evidence_has_no_comparison() {
    let claims = [CheckLine {
        name: "lint".into(),
        exit_code: 0,
    }];
    let result = compare_claims(&claims, &[], "p");
    assert_eq!(result.failed.len(), 0);
    assert_eq!(result.unclaimed.len(), 0);
    assert_eq!(result.mismatches.len(), 0);
}

#[test]
fn claimed_success_matches_runner() {
    let claims = [CheckLine {
        name: "lint".into(),
        exit_code: 0,
    }];
    let result = compare_claims(&claims, &[judged_lint_evidence(0)], "p");
    assert_eq!(result.failed.len(), 0);
    assert_eq!(result.unclaimed.len(), 0);
    assert_eq!(result.mismatches.len(), 0);
}

#[test]
fn duplicate_evidence_is_compared() {
    let evidence = [judged_lint_evidence(1), judged_lint_evidence(1)];
    let result = compare_claims(&[], &evidence, "p");
    assert_eq!(result.failed, vec!["lint", "lint"]);
    assert_eq!(result.unclaimed, vec!["lint", "lint"]);
}

#[test]
fn mixed_argv_is_undefined() {
    let entry = JsonValue::Object(BTreeMap::from([(
        "argv".to_string(),
        JsonValue::Array(vec![
            JsonValue::String("node".to_string()),
            JsonValue::Number(JsonNumber::Signed(1)),
        ]),
    )]));
    let policy = JsonValue::Object(BTreeMap::from([(
        "checks".to_string(),
        JsonValue::Object(BTreeMap::from([("unit".to_string(), entry)])),
    )]));
    assert!(check_definition_of(&policy, "unit").is_none());
}

#[test]
fn host_invalid_definition_falls_back_to_sandbox() {
    let policy = JsonValue::Object(BTreeMap::from([
        (
            "checks".into(),
            JsonValue::Object(BTreeMap::from([(
                "unit".into(),
                JsonValue::Object(BTreeMap::new()),
            )])),
        ),
        (
            "sandbox_checks".into(),
            JsonValue::Object(BTreeMap::from([(
                "unit".into(),
                JsonValue::Object(BTreeMap::from([(
                    "argv".into(),
                    JsonValue::Array(vec![JsonValue::String("x".into())]),
                )])),
            )])),
        ),
    ]));
    assert_eq!(
        check_definition_of(&policy, "unit").map(|d| d.sandbox),
        Some(true)
    );
}

#[test]
fn checks_of_task_caps_at_20() {
    for (count, expected) in [(19, 19), (20, 20), (21, 20)] {
        let names: Vec<String> = (0..count).map(|i| format!("check-{i}")).collect();
        let definitions = names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    JsonValue::Object(BTreeMap::from([("argv".into(), JsonValue::Array(vec![]))])),
                )
            })
            .collect();
        let policy = JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Object(definitions),
        )]));
        let task = JsonValue::Object(BTreeMap::from([(
            "meta".into(),
            JsonValue::Object(BTreeMap::from([(
                "checks".into(),
                JsonValue::Array(names.into_iter().map(JsonValue::String).collect()),
            )])),
        )]));
        assert_eq!(checks_of_task(&policy, &task).len(), expected);
    }
}

mod step_fakes {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use wefton_contracts::platform_records as pr;
    use wefton_contracts::platform_tree_records as tr;
    use wefton_contracts::usage_records::UsageLaunchContext;
    use wefton_execution_ports::{isolation_backend as ib, process as proc};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_review::verify_checks::{CheckVerifier, check_verifier};
    use wefton_state_ports::{audit as au, credentials as cr, filesystem as fs, store as st};

    struct ArtifactFake;
    impl wefton_state_ports::filesystem::FilesystemBoundary for ArtifactFake {
        fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
            unreachable!()
        }
        fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn lease(
            &self,
            _: &std::path::Path,
            _: &wefton_state_ports::filesystem::LeaseOptions,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn stat(
            &self,
            _: &std::path::Path,
        ) -> Result<
            Option<wefton_state_ports::filesystem::EntryIdentity>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn list(
            &self,
            _: &std::path::Path,
        ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn read(
            &self,
            _: &std::path::Path,
        ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn create_file(
            &self,
            _: &std::path::Path,
            _: &[u8],
            _: u32,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn create_directory(
            &self,
            _: &std::path::Path,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn read_link(
            &self,
            _: &std::path::Path,
        ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>
        {
            unreachable!()
        }
        fn create_symlink(
            &self,
            _: &std::path::Path,
            _: &std::path::Path,
            _: bool,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn remove_link(
            &self,
            _: &std::path::Path,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn remove_tree(
            &self,
            _: &std::path::Path,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
        fn acquire_owned(
            &self,
            _: &std::path::Path,
            _: &wefton_state_ports::filesystem::EntryIdentity,
            _: &str,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn new_child_destination(
            &self,
            _: &std::path::Path,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::RenameDestination>,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
        fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
            unreachable!()
        }
    }
    struct ClockFake;
    impl wefton_execution_ports::clock::ClockPort for ClockFake {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {
            unreachable!()
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<
            wefton_contracts::platform_policy_records::ClockReconcileResult,
            wefton_foundation::core_error::WeftonError,
        > {
            unreachable!()
        }
    }
    fn fixture_executor(
        p: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
        b: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
        f: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    ) -> wefton_review::verify_exec::CheckExecutor {
        wefton_review::verify_exec::check_executor(
            p,
            b,
            f,
            None,
            std::sync::Arc::new(ArtifactFake),
            if cfg!(windows) {
                std::path::PathBuf::from(r"C:\fixture-artifacts")
            } else {
                std::path::PathBuf::from("/fixture-artifacts")
            },
            std::sync::Arc::new(ClockFake),
        )
    }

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
    struct Filesystem;
    impl fs::FilesystemPort for Filesystem {
        fn allocate_disposable_copy(
            &self,
            _source: &wefton_state_ports::filesystem::AcquisitionRequest,
            _cwd: &std::path::Path,
            _parent: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::DisposableCopy,
            wefton_foundation::core_error::WeftonError,
        > {
            Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "allocate_disposable_copy is unsupported here".to_string(),
                details: std::collections::BTreeMap::new(),
            })
        }
        fn entry_stat(&self, _: &Path) -> Result<fs::EntryStat, WeftonError> {
            unsupported()
        }
        fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
            unsupported()
        }
        fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
            Ok(false)
        }
        fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> {
            unsupported()
        }
        fn acquire(
            &self,
            _: &fs::AcquisitionRequest,
        ) -> Result<Box<dyn fs::FilesystemBoundary>, WeftonError> {
            unsupported()
        }
    }
    struct State {
        store: Store,
        audit: Audit,
        credentials: Credentials,
        filesystem: Filesystem,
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
        fn filesystem(&self) -> &dyn fs::FilesystemPort {
            &self.filesystem
        }
        fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> {
            unsupported()
        }
    }
    struct Process;
    impl proc::ProcessPort for Process {
        fn wait_exit(
            &self,
            _: &tr::ProcessTreeIdentity,
            _: &pr::PlatformDeadline,
        ) -> Result<Option<proc::ChildExit>, WeftonError> {
            unsupported()
        }
        fn spawn_detached(
            &self,
            _: &proc::ProcessSpawnRequest,
        ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
            unsupported()
        }
        fn spawn(&self, _: &proc::ProcessSpawnRequest) -> Result<proc::ChildHandle, WeftonError> {
            unsupported()
        }
        fn check_fresh_identity(
            &self,
            _: &tr::TreeLivenessRequest,
        ) -> Result<tr::TreeLivenessResult, WeftonError> {
            unsupported()
        }
        fn sample_activity(
            &self,
            _: &tr::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            unsupported()
        }
        fn close_tree(&self, _: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
            unsupported()
        }
    }
    struct Backend;
    impl ib::IsolationBackend for Backend {
        fn run_check(
            &self,
            _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            _: &dyn wefton_execution_ports::clock::ClockPort,
            _: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
            _: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
        ) -> Result<
            wefton_execution_ports::isolation_backend::CheckExecutionResult,
            wefton_foundation::core_error::WeftonError,
        > {
            Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "sandboxed verification requires a disposable copy".to_string(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "sandbox_unavailable".to_string(),
                    ),
                )]),
            })
        }
        fn engine_command(
            &self,
            _: &[String],
            _: std::time::Duration,
        ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
            unsupported()
        }
        fn probe(
            &self,
            _: &pr::BackendProbeRequest,
        ) -> Result<pr::BackendProbeResult, WeftonError> {
            unsupported()
        }
        fn spawn(&self, request: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
            pr::BackendLaunchResult::Refused(Box::new(pr::PlatformError {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                class: pr::PlatformErrorClass::Unsupported,
                reason_code: "unused".into(),
                retryable: false,
                phase: "fake".into(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "unused".into(),
                message_args: BTreeMap::new(),
                remedy_key: "unused".into(),
            }))
        }
        fn network_apply(
            &self,
            _: &pr::NetworkApplyRequest,
        ) -> Result<ib::NetworkApplyResult, WeftonError> {
            unsupported()
        }
        fn exec_bounded(
            &self,
            _: &pr::BoundedExecRequest,
        ) -> Result<ib::BoundedExecResult, WeftonError> {
            unsupported()
        }
    }
    pub fn verifier(records: Vec<(&str, st::StoredRecord)>) -> CheckVerifier {
        let entries = records
            .into_iter()
            .map(|(collection, record)| ((collection.to_string(), record.id.clone()), record))
            .collect();
        let state = State {
            store: Store(entries),
            audit: Audit,
            credentials: Credentials,
            filesystem: Filesystem,
        };
        let executor = fixture_executor(Arc::new(Process), Arc::new(Backend), Arc::new(Filesystem));
        check_verifier(Arc::new(state), Arc::new(executor))
    }
    pub fn record(id: &str, fields: BTreeMap<String, JsonValue>) -> st::StoredRecord {
        st::StoredRecord {
            id: id.into(),
            version: 1,
            fields,
        }
    }
}

fn step_fixture(
    state: &str,
    policy: JsonValue,
    worktree: Option<&str>,
) -> wefton_review::verify_checks::CheckVerifier {
    let task = BTreeMap::from([
        ("state".into(), JsonValue::String(state.into())),
        ("projectId".into(), JsonValue::String("project".into())),
        ("assignee".into(), JsonValue::String("agent".into())),
        (
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
    ]);
    let mut agent = BTreeMap::new();
    if let Some(path) = worktree {
        agent.insert("worktree".into(), JsonValue::String(path.into()));
    }
    step_fakes::verifier(vec![
        ("tasks", step_fakes::record("task", task)),
        (
            "projects",
            step_fakes::record("project", BTreeMap::from([("policy".into(), policy)])),
        ),
        ("agents", step_fakes::record("agent", agent)),
    ])
}

fn required_policy(names: Vec<String>) -> JsonValue {
    JsonValue::Object(BTreeMap::from([(
        "requiredChecks".into(),
        JsonValue::Array(names.into_iter().map(JsonValue::String).collect()),
    )]))
}

#[test]
fn verify_checks_step_task_not_found() {
    let verifier = step_fakes::verifier(vec![]);
    for id in ["missing", " "] {
        let err = wefton_review::verify_checks::verify_checks_step(&verifier, id, None).err();
        assert_eq!(
            err.map(|e| e.code),
            Some(wefton_foundation::core_error::ErrorCode::NotFound)
        );
    }
}

#[test]
fn verify_checks_step_stale_state() {
    let verifier = step_fixture("IN_PROGRESS", JsonValue::Null, None);
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None)
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::Stale)
    );
}

#[test]
fn verify_checks_step_stale_revision() {
    let verifier = step_fixture("REPORTED", JsonValue::Null, None);
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", Some(2))
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::Stale)
    );
}

#[test]
fn verify_checks_step_no_worktree() {
    let verifier = step_fixture("REPORTED", required_policy(vec!["unit".into()]), None);
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None)
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::Unavailable)
    );
}

#[test]
fn verify_checks_step_no_names() {
    let verifier = step_fixture("REPORTED", JsonValue::Null, Some("worktree"));
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None)
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::NoChecks)
    );
}

#[test]
fn verify_checks_step_over_20_names_is_invalid_input() {
    let names = (0..21).map(|i| format!("check-{i}")).collect();
    let verifier = step_fixture("REPORTED", required_policy(names), Some("worktree"));
    let err = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None).err();
    assert_eq!(
        err.map(|e| e.code),
        Some(wefton_foundation::core_error::ErrorCode::InvalidInput)
    );
}

#[test]
fn invalid_required_name_is_unavailable() {
    let verifier = step_fixture(
        "REPORTED",
        required_policy(vec!["Lint".into()]),
        Some("worktree"),
    );
    let result = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None).ok();
    assert_eq!(
        result.as_ref().map(|r| &r.outcome),
        Some(&wefton_review::verify_checks::CheckStepOutcome::Unavailable)
    );
    let result = result.expect("unavailable result");
    assert_eq!(result.evidence.len(), 1);
    let spawned = result.evidence[0]
        .spawn_error
        .as_deref()
        .unwrap_or_default();
    assert!(spawned.contains("'Lint'"), "names the check: {spawned}");
}

#[test]
fn host_check_definition_is_refused_before_any_check_runs() {
    let mut policy = match policy_fixture() {
        JsonValue::Object(map) => map,
        _ => BTreeMap::new(),
    };
    policy.insert(
        "requiredChecks".into(),
        JsonValue::Array(vec![
            JsonValue::String("unit".into()),
            JsonValue::String("missing".into()),
        ]),
    );
    let verifier = step_fixture("REPORTED", JsonValue::Object(policy), Some("worktree"));
    let error = wefton_review::verify_checks::verify_checks_step(&verifier, "task", None)
        .expect_err("host definition refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("host_check_refused".into()))
    );
    assert_eq!(
        error.details.get("check"),
        Some(&JsonValue::String("unit".into()))
    );
}

#[test]
fn verify_checks_step_empty_id_not_found() {
    let verifier = step_fakes::verifier(vec![]);
    let err = wefton_review::verify_checks::verify_checks_step(&verifier, "", None).err();
    assert_eq!(
        err.map(|e| e.code),
        Some(wefton_foundation::core_error::ErrorCode::NotFound)
    );
}

#[test]
fn verify_checks_step_current_revision() {
    let verifier = step_fixture("REPORTED", JsonValue::Null, Some("worktree"));
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", Some(1))
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::NoChecks)
    );
}

#[test]
fn checks_of_task_invalid_or_absent_names() {
    for value in [
        JsonValue::Null,
        JsonValue::String("".into()),
        JsonValue::String(" ".into()),
        JsonValue::Number(JsonNumber::Signed(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::String("missing".into()),
        JsonValue::String("é".into()),
    ] {
        let task = JsonValue::Object(BTreeMap::from([(
            "meta".into(),
            JsonValue::Object(BTreeMap::from([(
                "checks".into(),
                JsonValue::Array(vec![value]),
            )])),
        )]));
        assert_eq!(checks_of_task(&policy_fixture(), &task).len(), 0);
    }
    assert_eq!(checks_of_task(&policy_fixture(), &JsonValue::Null).len(), 0);
}

#[test]
fn verify_checks_step_zero_revision_is_stale() {
    let verifier = step_fixture("REPORTED", JsonValue::Null, None);
    let outcome = wefton_review::verify_checks::verify_checks_step(&verifier, "task", Some(0))
        .ok()
        .map(|r| r.outcome);
    assert_eq!(
        outcome,
        Some(wefton_review::verify_checks::CheckStepOutcome::Stale)
    );
}

#[test]
fn verify_checks_step_non_ascii_id_not_found() {
    let verifier = step_fakes::verifier(vec![]);
    let err = wefton_review::verify_checks::verify_checks_step(&verifier, "é", None).err();
    assert_eq!(
        err.map(|e| e.code),
        Some(wefton_foundation::core_error::ErrorCode::NotFound)
    );
}

#[test]
fn empty_claims_and_evidence() {
    let comparison = compare_claims(&[], &[], "p");
    assert_eq!(comparison.failed.len(), 0);
    assert_eq!(comparison.unclaimed.len(), 0);
    assert_eq!(comparison.mismatches.len(), 0);
}

/// The tool probe reads process-wide variables, so the probe tests
/// hold this lock while they mutate them. Nothing else in this
/// package touches them.
#[cfg(target_os = "linux")]
static TOOL_PROBE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "linux")]
fn tool_probe_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wefton-review-toolprobe-{}-{}-{tag}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn host_tool_symlink_into_usr_counts_as_available() {
    use wefton_review::verify_checks::host_check_tool_available;
    let _held = TOOL_PROBE_LOCK.lock().unwrap();
    let dir = tool_probe_dir("link");
    std::os::unix::fs::symlink("/bin/sh", dir.join("wefton-probe-link")).unwrap();
    // SAFETY: the probe lock serializes every in-process writer of
    // these variables; the value is restored before the lock drops.
    unsafe { std::env::set_var("WEFTON_TEST_CHECK_TOOLS", &dir) };
    let found = host_check_tool_available("wefton-probe-link");
    unsafe { std::env::remove_var("WEFTON_TEST_CHECK_TOOLS") };
    std::fs::remove_dir_all(&dir).ok();
    assert!(found, "a symlink into /usr must resolve");
}

#[test]
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn host_tool_probe_never_consults_path() {
    use wefton_review::verify_checks::host_check_tool_available;
    let _held = TOOL_PROBE_LOCK.lock().unwrap();
    let dir = tool_probe_dir("path");
    let name = format!("wefton-probe-path-{}", std::process::id());
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(&name);
    std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    let old_path = std::env::var("PATH").unwrap_or_default();
    // SAFETY: the probe lock serializes every in-process writer of
    // these variables; both are restored before the lock drops.
    unsafe {
        std::env::set_var("PATH", format!("{old_path}:{}", dir.display()));
        std::env::set_var("WEFTON_TEST_CHECK_TOOLS", "");
    }
    let found = host_check_tool_available(&name);
    unsafe {
        std::env::set_var("PATH", old_path);
        std::env::remove_var("WEFTON_TEST_CHECK_TOOLS");
    }
    std::fs::remove_dir_all(&dir).ok();
    assert!(!found, "PATH must never supply a check tool");
}
