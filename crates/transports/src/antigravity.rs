/// Last-fallback model and effort when nobody names a choice. Mirrors
/// the shipped profile defaults (a test holds them together). The
/// default model is the program's own default: the launch passes no
/// `--model` flag for it, exactly as before.
pub const DEFAULT_MODEL: &str = "antigravity-default";
pub const DEFAULT_EFFORT: &str = "high";

/// Whether `model` names the program's own default (unnamed, blank,
/// or a default pseudo-model): the launch passes no `--model` flag.
pub fn is_default_model(model: Option<&str>) -> bool {
    model.is_none_or(|model| {
        model.trim().is_empty() || model == DEFAULT_MODEL || model == "runtime-default"
    })
}

/// The bound pair a launch serves: the default-ish model normalizes to
/// `None` (no `--model` flag); a `None` effort stays `None` (rows that
/// offer no level launch without a level flag — the launch never fills
/// a shipped level the live list does not offer). The outer spawn, the
/// turn manifest, and the retained binding check all read this one
/// function, so an old binding is never used with other values.
pub fn bound_pair(
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let model = if is_default_model(model.map(|id| id.as_str())) {
        None
    } else {
        model.map(|id| id.as_str().to_owned())
    };
    let effort = effort
        .filter(|effort| !effort.trim().is_empty())
        .map(str::to_owned);
    (model, effort)
}

/// The print-mode argv for one chosen pair, as the `antigravity`
/// program takes it (`--model`, `--effort`, level names verbatim). A
/// `None` effort renders no `--effort` flag.
pub fn argv_for(
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> Vec<String> {
    let (model, effort) = bound_pair(model, effort);
    wefton_contracts::runtime_start::fill(
        wefton_contracts::runtime_start::linux_argv("google.agy"),
        &[
            ("{model}", model.as_deref()),
            ("{effort}", effort.as_deref()),
        ],
    )
}

/// Whether this is the print-mode transport of agy.
pub(crate) fn is_agy_print(manifest: &wefton_foundation::core_error::JsonValue) -> bool {
    use wefton_foundation::core_error::JsonValue;
    matches!(manifest, JsonValue::Object(fields)
        if fields.get("executable") == Some(&JsonValue::String("/opt/wefton/antigravity".into())))
}

/// A failed print turn keeps what the program said: its answer is one JSON
/// object on stdout, also when `status` is not `SUCCESS`, and stderr is then
/// empty. A used-up quota is named by a field, not guessed from words.
pub(crate) fn remap_print_result(
    mut result: crate::structured_cli::StructuredCliResult,
) -> crate::structured_cli::StructuredCliResult {
    use crate::structured_cli::StructuredFailureReason as Reason;
    use crate::vendor_diagnostic::{Channel, diagnostic_at, structured_error};
    use wefton_contracts::turn_contract::FailureClass;
    if !matches!(
        result.reason,
        Some(Reason::ExitCode | Reason::ReportedError | Reason::IncompleteReply)
    ) {
        return result;
    }
    let now = std::time::SystemTime::now();
    let (answer, _) = crate::structured_cli::json_answer(&result.partial_output, |text| {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(serde_json::Value::is_object)
    });
    let answer = answer.unwrap_or_default();
    // A signed-out turn classifies AuthFailed: the seat waits
    // for a sign-in instead of retrying.
    let short = answer["short_error"]
        .as_str()
        .or_else(|| answer["response"].as_str())
        .unwrap_or("");
    if answer["status"] == "UNAUTHENTICATED"
        || (answer["status"] != "SUCCESS" && short.contains("not logged into Antigravity"))
    {
        result.typed_class = Some(FailureClass::AuthFailed);
        result.reason = Some(Reason::AuthFailed);
        result.reply = None;
    } else if answer["status"] == "RESOURCE_EXHAUSTED" || answer["error_code"] == 429 {
        if let Some((diag, _)) = structured_error("google.agy", &answer, now) {
            result.typed_class = Some(diag.class);
            result.quota_reset_at = diag.reset_at;
        }
        result.reason = Some(Reason::RateLimited);
        // The response in this error envelope is the provider's limit
        // diagnostic. Other incomplete responses may carry a draft.
        result.reply = None;
    } else if result.reply.is_none()
        && let Some(diag) = diagnostic_at(
            "google.agy",
            Channel::StartupStderr,
            &result.stderr_tail,
            now,
        )
        && matches!(
            diag.class,
            FailureClass::QuotaExhausted | FailureClass::RateLimited | FailureClass::AuthFailed
        )
    {
        result.reason = Some(if diag.class == FailureClass::AuthFailed {
            Reason::AuthFailed
        } else {
            Reason::RateLimited
        });
        result.typed_class = Some(diag.class);
        result.quota_reset_at = diag.reset_at;
        if diag.class == FailureClass::AuthFailed {
            result.reply = None;
        }
    }
    if result.typed_class.is_none() && answer["status"] != "SUCCESS" {
        let denied = |words: &str| {
            let text = words.to_ascii_lowercase();
            let access = ["access denied", "not have access", "not authorized"];
            let missing = ["not available", "not found", "model_not_found"];
            text.contains("model") && access.into_iter().chain(missing).any(|s| text.contains(s))
        };
        let error = answer["error"].as_str().unwrap_or("");
        if denied(&result.stderr_tail) || denied(error) || denied(short) {
            result.reply = None;
            result.reason = Some(Reason::Classified("model_not_found".into()));
            result.typed_class = Some(FailureClass::ModelNotFound);
        }
    }
    if !result.stderr_tail.is_empty() {
        result.stderr_tail.push('\n');
    }
    result.stderr_tail.push_str(result.partial_output.trim());
    result
}

#[cfg(target_os = "linux")]
pub fn open(
    request: &wefton_execution_ports::transport::RuntimeOpenRequest,
) -> Result<crate::session_oneshot::OneShotTransport, wefton_foundation::core_error::WeftonError> {
    use crate::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};
    use wefton_execution_ports::transport::RuntimeWriteAccess;
    use wefton_foundation::core_error::JsonValue;
    let mismatch = crate::session_oneshot_turn::acceptance_unconfirmed;
    let binding = request.retained_backend.as_ref().ok_or_else(mismatch)?;
    // The retained sandbox is bound to the pair it was launched with:
    // an old binding is never used with other values.
    if request
        .model
        .as_deref()
        .is_some_and(|model| model.contains('\0'))
        || request
            .effort
            .as_deref()
            .is_some_and(|effort| effort.contains('\0'))
        || bound_pair(
            binding.request().model.as_ref(),
            binding.request().effort.as_deref(),
        ) != bound_pair(request.model.as_ref(), request.effort.as_deref())
    {
        return Err(mismatch());
    }
    let launch_role = wefton_contracts::runtime_roles::RuntimeRoleTable::shipped().allows(
        "google.agy",
        &binding.request().scope.os,
        &binding.request().policy.role,
        "write",
    );
    if request.runtime_id != "google.agy"
        || request.mode != "one-shot"
        || request.write_access != RuntimeWriteAccess::Write
        || request.prepared_windows_muse.is_some()
        || !launch_role
        || !binding
            .backend()
            .outer_bubblewrap_verified(binding.started())
    {
        return Err(mismatch());
    }
    let process = crate::retained_process::RetainedProcess::new(
        binding.clone(),
        binding.process().cloned().ok_or_else(mismatch)?,
        request,
        &request.plugin_version,
    )?;
    let mut manifest = crate::session_oneshot::manifest_transport("google.agy")?;
    if let JsonValue::Object(fields) = &mut manifest {
        let launched = argv_for(request.model.as_ref(), request.effort.as_deref());
        let args = JsonValue::Array(launched.into_iter().map(JsonValue::String).collect());
        fields.insert("args".into(), args.clone());
        fields.insert("write_args".into(), args);
    }
    let options = OneShotSessionOptions {
        cwd: request.cwd.clone(),
        model: None,
        effort: None,
        options: Default::default(),
        placeholders: Default::default(),
        instructions: None,
        recap: None,
        write: true,
        conversation: false,
        resume: None,
    };
    open_one_shot_transport(
        std::sync::Arc::new(process),
        Default::default(),
        manifest,
        options,
    )?
    .with_verified_linux_stdin(binding)
}

#[cfg(test)]
mod tests {
    #[test]
    fn quotahold_agy_third_party_quota_from_real_error_channel() {
        use crate::structured_cli::{StructuredCliResult, StructuredFailureReason as Reason};
        use wefton_contracts::turn_contract::{CleanupStatus, FailureClass, TurnStatus};
        let stderr = r#"error: Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 109h53m42s.
AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 109h53m42s.","status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true,"error_id":"redacted"}"#;
        let before = std::time::SystemTime::now();
        let result = super::remap_print_result(StructuredCliResult {
            status: TurnStatus::Failed,
            exit_code: Some(3),
            os_error_code: None,
            reply: None,
            partial_output:
                r#"{"status":"ERROR","response":"","error":"Third-party quota reached."}"#.into(),
            stderr_tail: stderr.into(),
            events: Vec::new(),
            duration_ms: 1,
            reason: Some(Reason::ExitCode),
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: CleanupStatus::VerifiedStopped,
        });
        assert_eq!(result.typed_class, Some(FailureClass::QuotaExhausted));
        let seconds = result
            .quota_reset_at
            .unwrap()
            .duration_since(before)
            .unwrap()
            .as_secs();
        assert!((395_622..=395_627).contains(&seconds));
    }

    #[test]
    fn headless_worker_can_use_tools_inside_outer_sandbox() {
        assert!(super::argv_for(None, None).contains(&"--dangerously-skip-permissions".to_owned()));
    }

    #[test]
    fn quotahold_agy_real_quota_stderr_maps_to_quota_exhausted_with_reset() {
        use crate::structured_cli::{StructuredCliResult, StructuredFailureReason as Reason};
        use wefton_contracts::turn_contract::{CleanupStatus, FailureClass, TurnStatus};
        let stderr = "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,\"code_kind\":\"http\",\"retryable\":true,\"error_id\":\"6b870d53-797e-4c05-82c6-eb327a0338af-128\"}\n";
        let before = std::time::SystemTime::now();
        let res = super::remap_print_result(StructuredCliResult {
            status: TurnStatus::Failed,
            exit_code: Some(1),
            os_error_code: None,
            reply: None,
            partial_output: String::new(),
            stderr_tail: stderr.into(),
            events: Vec::new(),
            duration_ms: 1,
            reason: Some(Reason::ExitCode),
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: CleanupStatus::VerifiedStopped,
        });
        assert_eq!(res.typed_class, Some(FailureClass::QuotaExhausted));
        let reset = res.quota_reset_at.expect("reset timestamp parsed");
        let delta = reset
            .duration_since(before)
            .expect("reset in future")
            .as_secs();
        let expected = 17 * 3600 + 22 * 60 + 18;
        assert!(
            (expected - 5..=expected + 5).contains(&delta),
            "expected ~{expected}s, got {delta}s"
        );
    }

    #[test]
    fn loginrenew_agy_signed_out_answer_maps_to_auth_failed() {
        use crate::structured_cli::{StructuredCliResult, StructuredFailureReason as Reason};
        use wefton_contracts::turn_contract::{CleanupStatus, FailureClass, TurnStatus};
        let failed = |partial_output: &str, stderr_tail: &str| {
            super::remap_print_result(StructuredCliResult {
                status: TurnStatus::Failed,
                exit_code: Some(1),
                os_error_code: None,
                reply: None,
                partial_output: partial_output.into(),
                stderr_tail: stderr_tail.into(),
                events: Vec::new(),
                duration_ms: 1,
                reason: Some(Reason::ExitCode),
                typed_class: None,
                quota_reset_at: None,
                usage: None,
                usage_model: None,
                usage_model_ambiguous: false,
                session_id: None,
                result_grace_expired: false,
                cleanup: CleanupStatus::VerifiedStopped,
            })
        };
        // The UNAUTHENTICATED answer envelope (the loginrenew).
        let res = failed(
            "{\"status\":\"UNAUTHENTICATED\",\"error_code\":401,\"short_error\":\"You are not logged into Antigravity.\"}",
            "",
        );
        assert_eq!(res.typed_class, Some(FailureClass::AuthFailed));
        assert!(matches!(res.reason, Some(Reason::AuthFailed)));
        // The sentence on the error channel.
        let res = failed("", "You are not logged into Antigravity.\n");
        assert_eq!(res.typed_class, Some(FailureClass::AuthFailed));
        assert!(matches!(res.reason, Some(Reason::AuthFailed)));
    }

    #[test]
    fn argv_serves_the_chosen_pair_verbatim() {
        use wefton_contracts::wire_model::WireModelId;
        // Every level the program advertises reaches `--effort`
        // exactly as written; the model reaches `--model`.
        for level in ["none", "low", "medium", "high", "xhigh", "max"] {
            let model = WireModelId::resolve("google.agy", &[], Some("gemini-4-neon"));
            let argv = super::argv_for(model.as_ref(), Some(level));
            let at = argv.iter().position(|arg| arg == "--model").expect("model");
            assert_eq!(argv.get(at + 1).map(String::as_str), Some("gemini-4-neon"));
            let at = argv
                .iter()
                .position(|arg| arg == "--effort")
                .expect("effort");
            assert_eq!(argv.get(at + 1).map(String::as_str), Some(level), "{level}");
        }
        // The default model passes no `--model` flag (the program's
        // own default serves); no level passes no `--effort` flag.
        for model in [None, Some(""), Some("  "), Some(super::DEFAULT_MODEL)] {
            let id = model.and_then(|model| WireModelId::resolve("google.agy", &[], Some(model)));
            let argv = super::argv_for(id.as_ref(), Some("high"));
            assert!(!argv.iter().any(|arg| arg == "--model"), "{model:?}");
        }
        let argv = super::argv_for(None, None);
        assert!(!argv.iter().any(|arg| arg == "--effort"));
        let argv = super::argv_for(None, Some(""));
        assert!(!argv.iter().any(|arg| arg == "--effort"));
    }

    #[test]
    fn fallbacks_mirror_the_shipped_profile_defaults() {
        use wefton_contracts::runtime_list::aliases::{
            launch_default_effort, launch_default_model,
        };
        assert_eq!(
            launch_default_model("google.agy"),
            Some(super::DEFAULT_MODEL)
        );
        assert_eq!(
            launch_default_effort("google.agy"),
            Some(super::DEFAULT_EFFORT)
        );
        assert_eq!(super::bound_pair(None, None), (None, None));
        let default = wefton_contracts::wire_model::WireModelId::resolve(
            "google.agy",
            &[],
            Some(super::DEFAULT_MODEL),
        );
        assert_eq!(
            super::bound_pair(default.as_ref(), Some("high")),
            (None, Some("high".to_owned()))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tool_use_flag_is_absent_without_verified_outer_sandbox() {
        use wefton_execution_ports::transport::{
            LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess,
        };
        // No retained binding means the outer sandbox was never verified:
        // open refuses, so the flagged ARGS above are unreachable.
        let request = RuntimeOpenRequest {
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "project-fixture".into(),
                agent_id: "agent-fixture".into(),
                session_id: "session-fixture".into(),
                mode: RuntimeWriteAccess::Write,
            },
            runtime_id: "google.agy".into(),
            account_login_ref: None,
            mode: "one-shot".into(),
            plugin_version: "v".into(),
            model: wefton_contracts::wire_model::WireModelId::resolve(
                "google.agy",
                &[],
                Some("antigravity-default"),
            ),
            effort: Some("high".into()),
            write_access: RuntimeWriteAccess::Write,
            cwd: "/work".into(),
            deadline: wefton_contracts::turn_contract::TurnDeadline {
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(5),
                cleanup_budget: std::time::Duration::from_secs(1),
            },
            cancellation_ref: "cancel".into(),
            session_id: None,
            compact: false,
        };
        let Err(error) = super::open(&request) else {
            panic!("open without a verified outer sandbox is refused");
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "transport_accept_unconfirmed".into()
            ))
        );
    }

    /// Production-entry coverage for the tool-use flag.
    ///
    /// Both tests open through the module `open`, the same entry a real agy
    /// turn uses, with fake outer-sandbox backends (no real CLI, login or
    /// network).
    /// The verified test runs the turn on the REAL retained transport and
    /// captures the argv `RetainedProcess::spawn` actually received through
    /// the bound launcher seam: filtering the flag out of the manifest's
    /// arguments (leaving `ARGS` and the catalog pin intact), or dropping it
    /// in the retained spawn, must fail the capture assertion.
    #[cfg(target_os = "linux")]
    mod production_launch_tests {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use wefton_contracts::platform_policy_records::{
            EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity,
            LeasePurpose, NetworkMode, NetworkPolicy,
        };
        use wefton_contracts::platform_records::{
            BackendLaunchResult, BackendProbeRequest, BackendProbeResult, BackendSpawnRequest,
            BoundedExecRequest, ClockEvidence, NetworkApplyRequest, PlatformDeadline,
            PlatformScope, SpawnControlAvailability, StartedTree,
        };
        use wefton_contracts::platform_tree_records::{
            AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest,
            TreeCloseResult, TreeLivenessRequest, TreeLivenessResult, WorkIdentity,
        };
        use wefton_contracts::turn_contract::{TurnRequest, TurnStatus, TurnTimeouts};
        use wefton_execution_ports::isolation_backend::{
            BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
        };
        use wefton_execution_ports::process::{
            ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest,
        };
        use wefton_execution_ports::transport::{
            LaunchScope, RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess,
            TransportPort,
        };
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

        fn scope() -> PlatformScope {
            PlatformScope {
                os: "linux".to_string(),
                user_identity: "user-fixture".to_string(),
                data_dir_identity: "data-fixture".to_string(),
                project_id: Some("project-fixture".to_string()),
            }
        }

        fn deadline(operation_id: &str) -> PlatformDeadline {
            PlatformDeadline {
                operation_id: operation_id.to_string(),
                phase: "fixture".to_string(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            }
        }

        fn work() -> WorkIdentity {
            WorkIdentity {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: "req-spawn-1".to_string(),
                scope: scope(),
                reason_code: "reason-spawn-1".to_string(),
                project_id: "project-fixture".to_string(),
                agent_id: "agent-fixture".to_string(),
                run_id: "run-fixture".to_string(),
                session_id: "session-fixture".to_string(),
                turn_id: None,
                attempt_id: "attempt-spawn-1".to_string(),
                request_message_ids: Vec::new(),
                task_ids: Vec::new(),
                runtime_id: "google.agy".to_string(),
                mode: "one-shot".to_string(),
                context_identity_ref: "context-fixture".to_string(),
                owner_epoch: 1,
                checkpoint_ref: None,
                stop_intent_revision: 0,
                predecessor_attempt_id: None,
            }
        }

        fn version() -> LaunchVersionIdentity {
            LaunchVersionIdentity {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: "req-spawn-1".to_string(),
                scope: scope(),
                reason_code: "reason-spawn-1".to_string(),
                runtime_id: "google.agy".to_string(),
                mode: "one-shot".to_string(),
                install_id: "install-fixture".to_string(),
                selected_version: "v".to_string(),
                artifact_identity: "artifact-fixture".to_string(),
                canonical_executable_identity: "executable-fixture".to_string(),
                asset_identities: Vec::new(),
                verification_record_ref: "verification-fixture".to_string(),
                capability_record_ref: "capability-fixture".to_string(),
                active_generation: 1,
                known_good_ref: None,
                provenance_ref: "provenance-fixture".to_string(),
                integrity_evidence: IntegrityEvidence::NotPublished,
            }
        }

        fn lease() -> InstallationLease {
            InstallationLease {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: "req-spawn-1".to_string(),
                scope: scope(),
                reason_code: "reason-spawn-1".to_string(),
                lease_id: "lease-fixture".to_string(),
                runtime_id: "google.agy".to_string(),
                install_id: "install-fixture".to_string(),
                version_identity_ref: "version-ref-fixture".to_string(),
                purpose: LeasePurpose::RunUse,
                owner_identity: "owner-fixture".to_string(),
                owner_epoch: 1,
                fencing_revision: 1,
                expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
                operation_id: "op-lease-fixture".to_string(),
            }
        }

        fn policy() -> EffectivePolicy {
            EffectivePolicy {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: "req-spawn-1".to_string(),
                scope: scope(),
                reason_code: "reason-spawn-1".to_string(),
                actor_ref: "actor-fixture".to_string(),
                authorization_revision: 1,
                policy_revision: 1,
                role: "worker".to_string(),
                work_access: "rw".to_string(),
                approved_root_identities: Vec::new(),
                reference_roots: Vec::new(),
                review_roots: Vec::new(),
                data_mounts: Vec::new(),
                git_metadata_roots: Vec::new(),
                git_metadata_authority: None,
                state_identity: "state-fixture".to_string(),
                version_evidence: None,
                sign_in_store_access_ref: "sign-in-fixture".to_string(),
                install_identity: "install-fixture".to_string(),
                env_name_allowlist: Vec::new(),
                secret_ref_names: Vec::new(),
                network: NetworkPolicy {
                    mode: NetworkMode::None,
                    domain_policy_ref: None,
                    native_cidr_policy_ref: None,
                },
                effective_limits: std::collections::BTreeMap::new(),
                stop_intent_revision: 0,
            }
        }

        fn spawn_request() -> BackendSpawnRequest {
            BackendSpawnRequest {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: "req-spawn-1".to_string(),
                scope: scope(),
                reason_code: "reason-spawn-1".to_string(),
                work: work(),
                parent_tree: None,
                version: version(),
                lease: lease(),
                policy: policy(),
                profile_ref: "profile-fixture".to_string(),
                runtime_id: "google.agy".to_string(),
                mode: "one-shot".to_string(),
                argv_template_ref: "argv-fixture".to_string(),
                transient_input_ref: "input-fixture".to_string(),
                deadline: deadline("op-spawn-1"),
                cancel_ref: "cancel".to_string(),
                account_login_ref: None,
                // The pair the sandbox was launched with: the tests open
                // with the same pair (no level is filled in anymore).
                model: wefton_contracts::wire_model::WireModelId::resolve(
                    "google.agy",
                    &[],
                    Some("antigravity-default"),
                ),
                effort: Some("high".into()),
                session_id: None,
                compact: false,
            }
        }

        fn owned_tree() -> ProcessTreeIdentity {
            ProcessTreeIdentity {
                interface_revision: "r".into(),
                schema_version: 1,
                request_id: "q".into(),
                scope: scope(),
                reason_code: "test".into(),
                tree_id: "tree".into(),
                work_identity_ref: "w".into(),
                owner_epoch: 1,
                boot_identity: "boot".into(),
                root_pid: 42,
                root_start_identity: "start".into(),
                supervision_ref: "scope".into(),
                supervision_mechanism: SupervisionMechanism::ProcessGroup,
                assignment_status: AssignmentStatus::NotApplicable,
                mechanism_evidence_ref: "proof".into(),
                lifecycle_claim_ref: "claim".into(),
                backend_invocation_id: "invocation".into(),
                launch_version_ref: "v".into(),
                created_at: std::time::UNIX_EPOCH,
                last_verified_at: std::time::UNIX_EPOCH,
            }
        }

        fn started() -> StartedTree {
            StartedTree {
                interface_revision: "S15-IF-2".into(),
                schema_version: 1,
                request_id: "req-spawn-1".into(),
                scope: scope(),
                reason_code: "reason-spawn-1".into(),
                work: work(),
                tree: owned_tree(),
                selected_version: version(),
                effective_policy_revision: 1,
                stdio_refs: vec!["a".into(), "b".into(), "c".into()],
                spawn_control_ref: None,
                spawn_control_availability: SpawnControlAvailability::Unavailable,
                started_at: std::time::UNIX_EPOCH,
            }
        }

        fn unavailable() -> WeftonError {
            WeftonError {
                code: ErrorCode::Unsupported,
                message: "fixture".into(),
                details: Default::default(),
            }
        }

        /// Fake outer sandbox: the only production-observed behaviour is the
        /// verified flag. Production `open` never spawns, takes stdio, stops
        /// or closes through it; every such call is recorded for the tests.
        /// `take_stdio` hands over an in-memory child (no real CLI) so the
        /// verified turn can run on the real retained transport.
        struct FakeBackend {
            verified: bool,
            calls: Mutex<Vec<&'static str>>,
        }

        impl FakeBackend {
            fn new(verified: bool) -> Self {
                Self {
                    verified,
                    calls: Mutex::new(Vec::new()),
                }
            }
        }

        #[rustfmt::skip]
        impl IsolationBackend for FakeBackend {
            fn engine_command(&self, _: &[String], _: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unavailable()) }
            fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(unavailable()) }
            fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!("production agy open never spawns the outer sandbox") }
            fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unavailable()) }
            fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unavailable()) }
        }

        impl RetainedBackend for FakeBackend {
            fn outer_bubblewrap_verified(&self, _: &StartedTree) -> bool {
                self.verified
            }
            fn stop(
                &self,
                _: &BackendSpawnRequest,
                _: &ProcessTreeIdentity,
            ) -> Result<(), WeftonError> {
                self.calls.lock().unwrap().push("stop");
                Ok(())
            }
            fn take_stdio(
                &self,
                _: &BackendSpawnRequest,
                tree: &ProcessTreeIdentity,
                _: &[String],
            ) -> Result<ChildHandle, WeftonError> {
                self.calls.lock().unwrap().push("take");
                Ok(ChildHandle {
                    tree: tree.clone(),
                    stdin: Box::new(std::io::sink()),
                    stdout: Box::new(std::io::Cursor::new(b"{\"conversation_id\":\"565168c3-82cb-427e-9ed9-34da9e8a2abc\",\"status\":\"SUCCESS\",\"response\":\"Report from print mode.\\n\",\"duration_seconds\":1.6,\"num_turns\":1,\"usage\":{\"input_tokens\":11530,\"output_tokens\":13,\"thinking_tokens\":11,\"cache_read_tokens\":0,\"total_tokens\":11543}}\n".to_vec())),
                    stderr: Box::new(std::io::Cursor::new(Vec::new())),
                })
            }
            fn close(
                &self,
                _: &BackendSpawnRequest,
                _: &ProcessTreeIdentity,
            ) -> Result<(), WeftonError> {
                self.calls.lock().unwrap().push("close");
                Ok(())
            }
        }

        /// Launcher held by the binding: the retained handover never spawns a
        /// new child through it (the outer sandbox is already started), but
        /// `RetainedProcess::spawn` exposes the argv it actually received via
        /// the observer seam, which this launcher captures for the tests.
        #[derive(Default)]
        struct BindingPort {
            spawns: AtomicUsize,
            observed: Mutex<Vec<ProcessSpawnRequest>>,
        }

        impl ProcessPort for BindingPort {
            fn observe_retained_spawn(&self, request: &ProcessSpawnRequest) {
                self.observed.lock().unwrap().push(request.clone());
            }
            fn wait_exit(
                &self,
                _: &ProcessTreeIdentity,
                _: &PlatformDeadline,
            ) -> Result<Option<ChildExit>, WeftonError> {
                Ok(Some(ChildExit {
                    exit_code: Some(0),
                    signal: None,
                }))
            }
            fn spawn_detached(
                &self,
                _: &ProcessSpawnRequest,
            ) -> Result<ProcessTreeIdentity, WeftonError> {
                Err(unavailable())
            }
            fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
                self.spawns.fetch_add(1, Ordering::SeqCst);
                Err(unavailable())
            }
            fn check_fresh_identity(
                &self,
                _: &TreeLivenessRequest,
            ) -> Result<TreeLivenessResult, WeftonError> {
                Err(unavailable())
            }
            fn sample_activity(
                &self,
                _: &ProcessTreeIdentity,
            ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError>
            {
                Err(unavailable())
            }
            fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
                Ok(false)
            }
            fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
                Err(unavailable())
            }
        }

        fn binding(backend: Arc<FakeBackend>, process: Arc<BindingPort>) -> RetainedRuntimeBinding {
            RetainedRuntimeBinding::new_scoped(backend, spawn_request(), started(), process)
        }

        fn open_request(binding: RetainedRuntimeBinding) -> RuntimeOpenRequest {
            RuntimeOpenRequest {
                retained_backend: Some(binding),
                prepared_windows_muse: None,
                scope: LaunchScope {
                    project_id: "project-fixture".into(),
                    agent_id: "agent-fixture".into(),
                    session_id: "session-fixture".into(),
                    mode: RuntimeWriteAccess::Write,
                },
                runtime_id: "google.agy".into(),
                account_login_ref: None,
                mode: "one-shot".into(),
                plugin_version: "v".into(),
                model: wefton_contracts::wire_model::WireModelId::resolve(
                    "google.agy",
                    &[],
                    Some("antigravity-default"),
                ),
                effort: Some("high".into()),
                write_access: RuntimeWriteAccess::Write,
                cwd: "/work".into(),
                deadline: wefton_contracts::turn_contract::TurnDeadline {
                    expires_at: std::time::Instant::now() + std::time::Duration::from_secs(5),
                    cleanup_budget: std::time::Duration::from_secs(1),
                },
                cancellation_ref: "cancel".into(),
                session_id: None,
                compact: false,
            }
        }

        fn turn_request(session: &str) -> TurnRequest {
            TurnRequest {
                effort: None,
                project_id: "project-fixture".into(),
                agent_id: "agent-fixture".into(),
                message_id: "m".into(),
                turn_id: "turn-agy-flag-1".into(),
                runtime_session_id: session.into(),
                context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
                text: "t".into(),
                prompt_member_ids: Vec::new(),
                timeouts: TurnTimeouts {
                    idle_ms: 5_000,
                    tool_ms: 5_000,
                    total_ms: 5_000,
                    first_event_ms: 5_000,
                },
                deadline: wefton_contracts::turn_contract::TurnDeadline {
                    expires_at: std::time::Instant::now() + std::time::Duration::from_secs(5),
                    cleanup_budget: std::time::Duration::from_secs(1),
                },
                cancellation_ref: "cancel".into(),
            }
        }

        #[test]
        fn drain_closes_retained_tree_before_first_turn() {
            use wefton_contracts::platform_tree_records::TreeCloseMode;
            use wefton_contracts::turn_contract::{CleanupStatus, CloseRequest};
            let backend = Arc::new(FakeBackend::new(true));
            let open = open_request(binding(backend.clone(), Arc::new(BindingPort::default())));
            let transport = super::super::open(&open).unwrap();
            let session = transport.open_runtime(&open).unwrap();
            let close = CloseRequest {
                runtime_session_id: session,
                mode: TreeCloseMode::Cancel,
                deadline: open.deadline.clone(),
            };
            assert_eq!(
                transport.drain(&close).cleanup,
                CleanupStatus::VerifiedStopped
            );
            assert_eq!(*backend.calls.lock().unwrap(), vec!["close"]);
            assert_eq!(
                transport.drain(&close).cleanup,
                CleanupStatus::VerifiedStopped
            );
            assert_eq!(*backend.calls.lock().unwrap(), vec!["close"]);
        }

        #[test]
        fn verified_outer_sandbox_hands_tool_use_flag_to_launcher() {
            let backend = Arc::new(FakeBackend::new(true));
            let bound_process = Arc::new(BindingPort::default());
            let open = open_request(binding(backend.clone(), bound_process.clone()));
            // Production entry: the same `open` a real agy turn uses.
            let transport = super::super::open(&open).expect("verified outer sandbox opens");
            assert!(
                backend.calls.lock().unwrap().is_empty(),
                "production open takes no retained stdio"
            );
            assert!(
                bound_process.observed.lock().unwrap().is_empty(),
                "production open itself spawns nothing"
            );
            // Run the turn on the REAL retained transport: `send_turn` maps
            // the production manifest to argv and hands it to
            // `RetainedProcess::spawn`, which exposes it through the bound
            // capturing launcher before handing over the started stdio.
            let session = transport.open_runtime(&open).expect("runtime opens");
            let result = transport
                .send_turn(&turn_request(&session), &mut |_| {})
                .expect("turn runs");
            assert_eq!(result.status, TurnStatus::Completed, "{result:?}");
            let usage = result.usage.as_ref().expect("print answer includes usage");
            assert_eq!(usage.counters.input_count, Some(11_530));
            assert_eq!(usage.counters.cache_read_count, Some(0));
            assert_eq!(usage.counters.output_count, Some(13));
            assert_eq!(
                result.reply.as_deref().map(str::trim),
                Some("Report from print mode.")
            );
            let observed = bound_process.observed.lock().unwrap();
            assert_eq!(observed.len(), 1, "exactly one retained spawn is observed");
            assert!(
                observed[0]
                    .argv
                    .contains(&"--dangerously-skip-permissions".to_string()),
                "retained spawn argv must carry the tool-use flag: {:?}",
                observed[0].argv
            );
            assert_eq!(
                bound_process.spawns.load(Ordering::SeqCst),
                0,
                "retained handover never spawns a new child through the bound launcher"
            );
            assert_eq!(
                *backend.calls.lock().unwrap(),
                vec!["take", "close"],
                "turn takes the started stdio once and closes it"
            );
        }

        #[test]
        fn existing_but_unverified_outer_sandbox_is_refused_before_spawn() {
            let backend = Arc::new(FakeBackend::new(false));
            let bound_process = Arc::new(BindingPort::default());
            // The binding EXISTS (a retained outer sandbox is attached) but
            // its bubblewrap verification never confirmed.
            let open = open_request(binding(backend.clone(), bound_process.clone()));
            let Err(error) = super::super::open(&open) else {
                panic!("existing but unverified outer sandbox must refuse the launch");
            };
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("transport_accept_unconfirmed".into()))
            );
            assert_eq!(
                bound_process.spawns.load(Ordering::SeqCst),
                0,
                "refused before any spawn"
            );
            assert!(
                backend.calls.lock().unwrap().is_empty(),
                "no retained stdio is taken and no argv is produced"
            );
            assert!(
                bound_process.observed.lock().unwrap().is_empty(),
                "no argv is observed"
            );
        }
    }
}
