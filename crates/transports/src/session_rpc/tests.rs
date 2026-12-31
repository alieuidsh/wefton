//! Native-RPC transport unit tests.

mod unit {
    use super::super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};
    use wefton_contracts::usage_records::RuntimeProbeContextInput;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};

    struct FixtureClock;
    #[rustfmt::skip]
        impl wefton_execution_ports::clock::ClockPort for FixtureClock {
            fn now(&self) -> SystemTime { SystemTime::UNIX_EPOCH + Duration::from_secs(10) }
            fn sleep(&self, _: u64) {}
            fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
                Err(native_rpc_unverified())
            }
        }

    pub(crate) fn fixture_config() -> (NativeRpcSessionConfig, NativeRpcAdmissionInputs) {
        let context = RuntimeProbeContextInput {
            runtime: "fixture-runtime".into(),
            version_hash: "fixture-binary".into(),
            manifest_revision: "fixture-revision".into(),
            mode: "fixture-mode".into(),
            protocol_version: None,
            os: "fixture-os".into(),
            arch: "fixture-arch".into(),
            isolation_profile: "fixture-profile".into(),
            auth_principal: "fixture-held-context".into(),
            model: None,
            effort: None,
        };
        let config = NativeRpcSessionConfig {
            profile: NativeRpcProtocolProfile {
                runtime_id: "fixture-runtime".into(),
                candidate_id: "fixture-candidate".into(),
                protocol_id: "fixture-codec".into(),
                runtime_version: "fixture-version".into(),
                binary_hash: "fixture-binary".into(),
                schema_hash: "fixture-schema".into(),
                manifest_revision: "fixture-revision".into(),
                evidence_context: NativeRpcEvidenceContext::Full(context.clone()),
                evidence_ref: "fixture-held-evidence".into(),
                evidence_expires_at: SystemTime::UNIX_EPOCH + Duration::from_secs(20),
                required_capabilities: Vec::new(),
            },
            command: "fixture-command".into(),
            argv: vec!["fixture-arg".into()],
            cwd: std::env::temp_dir(),
            env: BTreeMap::from([("fixture-env".into(), "fixture-held-env".into())]),
            methods: crate::xport_native_rpc::NativeRpcMethods {
                initialize: "fixture-init".into(),
                initialized: None,
                start_session: "fixture-start".into(),
                resume_session: "fixture-resume".into(),
                send_turn: "fixture-send".into(),
                turn_completed: "fixture-complete".into(),
                steer: None,
                interrupt: None,
                compact: None,
            },
            model: None,
            sandbox: ThreadSandbox::ReadOnly,
            approval_policy: "fixture-policy".into(),
            ephemeral: false,
            effort: None,
            instructions: Some("fixture-held-instructions".into()),
            thread_overrides: None,
            resume_session_id: None,
            admitted: reviewed_codex_identity(),
        };
        let admission = NativeRpcAdmissionInputs {
            now: SystemTime::UNIX_EPOCH + Duration::from_secs(10),
            caller_context: NativeRpcEvidenceContext::Full(context),
            binary_hash: "fixture-binary".into(),
            schema_hash: "fixture-schema".into(),
        };
        (config, admission)
    }

    pub(crate) fn fixture_registry(
        methods: &crate::xport_native_rpc::NativeRpcMethods,
    ) -> [ReviewedCodec<'_>; 1] {
        [ReviewedCodec {
            protocol_id: "fixture-codec",
            runtime_version: "fixture-version",
            schema_hash: "fixture-schema",
            methods,
        }]
    }

    fn check_error(result: Result<(), WeftonError>, code: ErrorCode, message: &str) {
        let error = match result {
            Ok(()) => panic!("fixture unexpectedly passed"),
            Err(error) => error,
        };
        assert_eq!(error.code, code);
        assert_eq!(error.message, message);
        assert_eq!(error.details, BTreeMap::new());
    }

    fn scoped_constructor_rejects_blank_choice(model: &str, effort: &str) {
        use wefton_execution_ports::transport::{LaunchScope, ScopedRuntimeProbeContext};
        let (mut config, mut admission) = fixture_config();
        let context = ScopedRuntimeProbeContext {
            scope: LaunchScope {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                session_id: "s1".into(),
                mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            },
            runtime_id: config.profile.runtime_id.clone(),
            version: config.profile.runtime_version.clone(),
            binary_path: "/bin/codex".into(),
            binary_hash: config.profile.binary_hash.clone(),
            schema_hash: config.profile.schema_hash.clone(),
            os: "linux".into(),
            evidence_ref: config.profile.evidence_ref.clone(),
            observed_at: SystemTime::UNIX_EPOCH + Duration::from_secs(5),
            expires_at: config.profile.evidence_expires_at,
            mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            model: Some(model.into()),
            effort: Some(effort.into()),
        };
        config.profile.manifest_revision.clear();
        config.profile.evidence_context = NativeRpcEvidenceContext::Scoped(context.clone());
        admission.caller_context = NativeRpcEvidenceContext::Scoped(context);
        let methods = config.methods.clone();
        let registry = fixture_registry(&methods);
        let process = Arc::new(FixtureProcess::default());
        let result = open_native_rpc_transport_with_registry(
            process.clone(),
            BTreeMap::new(),
            Arc::new(wefton_foundation::redact::held_value_registry()),
            config,
            &admission,
            &registry,
            Arc::new(FixtureClock),
        );
        match result {
            Ok(_) => panic!("a blank choice must be refused"),
            Err(error) => assert_eq!(error.code, ErrorCode::PluginNotReady),
        }
        assert_eq!(process.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn scoped_constructor_refuses_blank_model_only() {
        scoped_constructor_rejects_blank_choice("", "high");
    }

    #[test]
    fn scoped_constructor_refuses_blank_effort_only() {
        scoped_constructor_rejects_blank_choice("model", "");
    }

    #[test]
    fn scoped_admission_requires_bound_evidence_and_context() {
        use wefton_execution_ports::transport::{LaunchScope, ScopedRuntimeProbeContext};
        let (mut config, mut admission) = fixture_config();
        let context = ScopedRuntimeProbeContext {
            scope: LaunchScope {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                session_id: "s1".into(),
                mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            },
            runtime_id: config.profile.runtime_id.clone(),
            version: config.profile.runtime_version.clone(),
            binary_path: "/bin/codex".into(),
            binary_hash: config.profile.binary_hash.clone(),
            schema_hash: config.profile.schema_hash.clone(),
            os: "linux".into(),
            evidence_ref: config.profile.evidence_ref.clone(),
            observed_at: SystemTime::UNIX_EPOCH + Duration::from_secs(5),
            expires_at: config.profile.evidence_expires_at,
            mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            model: Some("model".into()),
            effort: Some("high".into()),
        };
        config.profile.manifest_revision.clear();
        config.profile.evidence_context = NativeRpcEvidenceContext::Scoped(context.clone());
        admission.caller_context = NativeRpcEvidenceContext::Scoped(context.clone());
        assert!(admission.caller_context.scope_matches(&context.scope));
        let mut other_scope = context.scope.clone();
        other_scope.agent_id = "other".into();
        assert!(!admission.caller_context.scope_matches(&other_scope));
        let methods = config.methods.clone();
        let registry = fixture_registry(&methods);
        assert_eq!(
            validate_native_rpc_config(&config, &admission, &registry),
            Ok(())
        );
        // An unnamed model or level is allowed (the vendor default
        // decides); a blank one is refused like any broken binding.
        for unnamed in [true, false] {
            let mut changed = context.clone();
            if unnamed {
                changed.model = None;
                changed.effort = None;
            } else {
                changed.model = Some(String::new());
                changed.effort = Some(String::new());
            }
            let mut scoped_config = config.clone();
            let mut scoped_admission = admission.clone();
            scoped_config.profile.evidence_context =
                NativeRpcEvidenceContext::Scoped(changed.clone());
            scoped_admission.caller_context = NativeRpcEvidenceContext::Scoped(changed);
            if unnamed {
                assert_eq!(
                    validate_native_rpc_config(&scoped_config, &scoped_admission, &registry),
                    Ok(())
                );
            } else {
                assert_eq!(
                    validate_native_rpc_config(&scoped_config, &scoped_admission, &registry)
                        .unwrap_err()
                        .code,
                    ErrorCode::PluginNotReady,
                    "blank"
                );
            }
        }
        for field in ["scope", "mode", "evidence", "future"] {
            let mut changed = context.clone();
            match field {
                "scope" => changed.scope.agent_id.clear(),
                "mode" => {
                    changed.mode = wefton_execution_ports::transport::RuntimeWriteAccess::Write
                }
                "evidence" => changed.evidence_ref.clear(),
                "future" => changed.observed_at = admission.now + Duration::from_secs(1),
                _ => unreachable!(),
            }
            let mut scoped_config = config.clone();
            let mut scoped_admission = admission.clone();
            scoped_config.profile.evidence_context =
                NativeRpcEvidenceContext::Scoped(changed.clone());
            scoped_admission.caller_context = NativeRpcEvidenceContext::Scoped(changed);
            assert_eq!(
                validate_native_rpc_config(&scoped_config, &scoped_admission, &registry)
                    .unwrap_err()
                    .code,
                ErrorCode::PluginNotReady,
                "{field}"
            );
        }
        let mut unexpected_revision = config.clone();
        unexpected_revision.profile.manifest_revision = "not-scoped-evidence".into();
        assert_eq!(
            validate_native_rpc_config(&unexpected_revision, &admission, &registry)
                .unwrap_err()
                .code,
            ErrorCode::PluginNotReady
        );
        let mut changed = context.clone();
        changed.scope.project_id = "other".into();
        admission.caller_context = NativeRpcEvidenceContext::Scoped(changed);
        assert_eq!(
            validate_native_rpc_config(&config, &admission, &registry)
                .unwrap_err()
                .code,
            ErrorCode::PluginNotReady
        );
        let mut fake = context;
        fake.runtime_id = "openai.codex".into();
        fake.version = "0.180.0".into();
        fake.schema_hash = reviewed_codex_identity().schema_hash.into();
        config.profile.runtime_id = fake.runtime_id.clone();
        config.profile.runtime_version = fake.version.clone();
        config.profile.protocol_id = "openai.codex.app-server.v2".into();
        config.profile.schema_hash = fake.schema_hash.clone();
        admission.schema_hash = fake.schema_hash.clone();
        config.profile.evidence_context = NativeRpcEvidenceContext::Scoped(fake.clone());
        admission.caller_context = NativeRpcEvidenceContext::Scoped(fake);
        config.methods = crate::xport_native_rpc::default_native_methods();
        config.methods.initialized = Some("initialized".into());
        let methods = config.methods.clone();
        assert_eq!(
            validate_native_rpc_config(
                &config,
                &admission,
                &reviewed_codex_registry(&methods, &reviewed_codex_identity())
            )
            .unwrap_err()
            .code,
            ErrorCode::Incompatible
        );
    }

    #[test]
    fn pinned_registry_accepts_only_the_reviewed_method_map() {
        let mut methods = crate::xport_native_rpc::default_native_methods();
        methods.initialized = Some("initialized".into());
        methods.interrupt = Some("turn/interrupt".into());
        let registry = reviewed_codex_registry(&methods, &reviewed_codex_identity());
        assert_eq!(registry.len(), 1);
        assert_eq!(registry[0].protocol_id, "openai.codex.app-server.v2");
        assert_eq!(registry[0].runtime_version, "0.180.0");
        assert_eq!(
            registry[0].schema_hash,
            "sha256:7fc7cd4b53cf2f9cb01e3d6898eccf8d0ee2f1fa18c7111b452795373599d3f3"
        );
        methods.send_turn = "other".into();
        assert!(reviewed_codex_registry(&methods, &reviewed_codex_identity()).is_empty());
    }

    #[test]
    fn pinned_codec_refuses_a_different_binary_before_work() {
        let (mut config, mut admission) = fixture_config();
        config.methods = crate::xport_native_rpc::default_native_methods();
        config.methods.initialized = Some("initialized".into());
        config.profile.protocol_id = "openai.codex.app-server.v2".into();
        config.profile.runtime_id = "openai.codex".into();
        if let NativeRpcEvidenceContext::Full(context) = &mut config.profile.evidence_context {
            context.runtime = "openai.codex".into();
        }
        if let NativeRpcEvidenceContext::Full(context) = &mut admission.caller_context {
            context.runtime = "openai.codex".into();
        }
        config.profile.runtime_version = "0.180.0".into();
        config.profile.schema_hash =
            "sha256:7fc7cd4b53cf2f9cb01e3d6898eccf8d0ee2f1fa18c7111b452795373599d3f3".into();
        admission.schema_hash = config.profile.schema_hash.clone();
        let methods = config.methods.clone();
        let registry = reviewed_codex_registry(&methods, &reviewed_codex_identity());
        assert_eq!(
            validate_native_rpc_config(&config, &admission, &registry)
                .unwrap_err()
                .code,
            ErrorCode::Incompatible
        );
        config.profile.binary_hash =
            "046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b".into();
        admission.binary_hash = config.profile.binary_hash.clone();
        if let NativeRpcEvidenceContext::Full(context) = &mut config.profile.evidence_context {
            context.version_hash = config.profile.binary_hash.clone();
        }
        if let NativeRpcEvidenceContext::Full(context) = &mut admission.caller_context {
            context.version_hash = config.profile.binary_hash.clone();
        }
        assert_eq!(
            validate_native_rpc_config(&config, &admission, &registry),
            Ok(())
        );
    }

    #[test]
    fn interrupt_defaults_match_the_reference() {
        assert_eq!(default_interrupt_method(), "turn/interrupt");
        assert_eq!(interrupt_grace_ms(), 5_000);
    }

    #[test]
    fn native_open_refuses_unverified_protocol() {
        check_error(
            Err(native_rpc_unverified()),
            ErrorCode::Unsupported,
            "Native RPC protocol is unverified",
        );
    }

    #[test]
    fn fixture_validation_refusals_and_order() {
        let (base, admission) = fixture_config();
        let methods = base.methods.clone();
        let registry = fixture_registry(&methods);
        assert_eq!(
            validate_native_rpc_config(&base, &admission, &registry),
            Ok(())
        );
        let mut config = base.clone();
        config.command.clear();
        check_error(
            validate_native_rpc_config(&config, &admission, &[]),
            ErrorCode::InvalidInput,
            "Invalid native RPC configuration",
        );
        config = base.clone();
        config.profile.binary_hash.clear();
        check_error(
            validate_native_rpc_config(&config, &admission, &registry),
            ErrorCode::InvalidInput,
            "Invalid native RPC configuration",
        );
        config = base.clone();
        config.profile.schema_hash.clear();
        check_error(
            validate_native_rpc_config(&config, &admission, &registry),
            ErrorCode::Unsupported,
            "Native RPC protocol is unverified",
        );
        config = base.clone();
        config.profile.protocol_id = "unknown".into();
        check_error(
            validate_native_rpc_config(&config, &admission, &registry),
            ErrorCode::Unsupported,
            "Native RPC protocol is unverified",
        );
        for capability in ["steer", "interrupt"] {
            config = base.clone();
            config.profile.required_capabilities.push(capability.into());
            check_error(
                validate_native_rpc_config(&config, &admission, &registry),
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            );
        }
        config = base.clone();
        config.profile.binary_hash = "other".into();
        config.profile.evidence_ref.clear();
        check_error(
            validate_native_rpc_config(&config, &admission, &registry),
            ErrorCode::Incompatible,
            "Native RPC protocol identity mismatch",
        );
        let mut mismatch = NativeRpcAdmissionInputs {
            schema_hash: "other".into(),
            ..admission
        };
        check_error(
            validate_native_rpc_config(&base, &mismatch, &registry),
            ErrorCode::Incompatible,
            "Native RPC protocol identity mismatch",
        );
        mismatch.schema_hash = "fixture-schema".into();
        config = base.clone();
        config.profile.evidence_expires_at = mismatch.now;
        check_error(
            validate_native_rpc_config(&config, &mismatch, &registry),
            ErrorCode::PluginNotReady,
            "Native RPC capability evidence is unavailable",
        );
        if let NativeRpcEvidenceContext::Full(context) = &mut mismatch.caller_context {
            context.auth_principal = "other".into();
        }
        check_error(
            validate_native_rpc_config(&base, &mismatch, &registry),
            ErrorCode::PluginNotReady,
            "Native RPC capability evidence is unavailable",
        );
        check_error(
            validate_native_rpc_config(&base, &mismatch, &[]),
            ErrorCode::Unsupported,
            "Native RPC protocol is unverified",
        );
    }

    #[test]
    fn fixture_debug_redacts_held_values() {
        let (config, _) = fixture_config();
        let debug = format!("{config:?}");
        for held in [
            "fixture-held-context",
            "fixture-held-env",
            "fixture-held-evidence",
            "fixture-held-instructions",
        ] {
            assert!(!debug.contains(held));
        }
    }

    #[derive(Default)]
    struct FixtureProcess(AtomicUsize);

    impl wefton_execution_ports::process::ProcessPort for FixtureProcess {
        fn spawn(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(native_rpc_unverified())
        }
        fn spawn_detached(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(native_rpc_unverified())
        }
        fn wait_exit(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            panic!("fixture unexpectedly waited")
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            panic!("fixture unexpectedly checked liveness")
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            panic!("fixture unexpectedly sampled activity")
        }
        fn close_tree(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            panic!("fixture unexpectedly closed a tree")
        }
    }

    pub(crate) struct FixtureChannel(pub(crate) Arc<AtomicUsize>);

    impl crate::rpc_client::RpcChannel for FixtureChannel {
        fn request(
            &self,
            _method: &str,
            _params: &wefton_foundation::core_error::JsonValue,
            _bound: &crate::rpc_client::RequestBound,
        ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(native_rpc_unverified())
        }
        fn notify(
            &self,
            _method: &str,
            _params: &wefton_foundation::core_error::JsonValue,
            _bound: &crate::rpc_client::RequestBound,
        ) -> Result<(), WeftonError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(native_rpc_unverified())
        }
        fn on_notification(
            &self,
            _method: &str,
            _handler: crate::rpc_client::NotificationHandler,
        ) -> crate::rpc_client::Unsubscribe {
            panic!("fixture unexpectedly registered a notification")
        }
        fn on_request(
            &self,
            _method: &str,
            _handler: crate::rpc_client::RequestHandler,
        ) -> crate::rpc_client::Unsubscribe {
            panic!("fixture unexpectedly registered a request")
        }
        fn exit_status(&self) -> Option<crate::rpc_client::RpcExit> {
            panic!("fixture unexpectedly checked exit")
        }
        fn wait_exit(
            &self,
            _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        ) -> Result<crate::rpc_client::RpcExit, WeftonError> {
            panic!("fixture unexpectedly waited")
        }
        fn close(
            &self,
            _mode: wefton_contracts::platform_tree_records::TreeCloseMode,
            _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            panic!("fixture unexpectedly closed")
        }
    }

    #[test]
    fn production_driver_refuses_without_writes() {
        let (config, admission) = fixture_config();
        let writes = Arc::new(AtomicUsize::new(0));
        let result = crate::xport_native_rpc::open_native_rpc_driver(
            Box::new(FixtureChannel(writes.clone())),
            config,
            Arc::new(wefton_foundation::redact::held_value_registry()),
            &admission,
        );
        let error = match result {
            Ok(_) => panic!("production registry accepted a fixture codec"),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "Native RPC protocol is unverified");
        assert_eq!(error.details, BTreeMap::new());
        assert_eq!(writes.load(Ordering::SeqCst), 0);
    }

    #[test]
        #[rustfmt::skip]
        fn fixture_construction_and_production_refusal_are_effect_free() {
            let (config, admission) = fixture_config();
            let methods = config.methods.clone();
            let registry = fixture_registry(&methods);
            let process = Arc::new(FixtureProcess::default());
            let held = Arc::new(wefton_foundation::redact::held_value_registry());
            let result = open_native_rpc_transport_with_registry(
                process.clone(),
                BTreeMap::new(),
                held.clone(),
                config.clone(),
                &admission,
                &registry,
                Arc::new(FixtureClock),
            );
            let transport = match result {
                Ok(value) => value,
                Err(error) => panic!("fixture constructor refused: {error:?}"),
            };
            assert_eq!(transport._config, config);
            let result =
                open_native_rpc_transport(process.clone(), BTreeMap::new(), held, config, &admission, Arc::new(FixtureClock));
            let error = match result {
                Ok(_) => panic!("production registry accepted a fixture codec"),
                Err(error) => error,
            };
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(error.message, "Native RPC protocol is unverified");
            assert_eq!(error.details, BTreeMap::new());
            assert_eq!(process.0.load(Ordering::SeqCst), 0);
        }

    #[test]
    fn every_refusal_keeps_constructor_effects_zero() {
        let cases = [
            (
                "command",
                ErrorCode::InvalidInput,
                "Invalid native RPC configuration",
            ),
            (
                "identity",
                ErrorCode::InvalidInput,
                "Invalid native RPC configuration",
            ),
            (
                "schema",
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            ),
            (
                "codec",
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            ),
            (
                "steer",
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            ),
            (
                "interrupt",
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            ),
            (
                "binary",
                ErrorCode::Incompatible,
                "Native RPC protocol identity mismatch",
            ),
            (
                "schema_mismatch",
                ErrorCode::Incompatible,
                "Native RPC protocol identity mismatch",
            ),
            (
                "missing_evidence",
                ErrorCode::PluginNotReady,
                "Native RPC capability evidence is unavailable",
            ),
            (
                "expired",
                ErrorCode::PluginNotReady,
                "Native RPC capability evidence is unavailable",
            ),
            (
                "context",
                ErrorCode::PluginNotReady,
                "Native RPC capability evidence is unavailable",
            ),
            (
                "empty_registry",
                ErrorCode::Unsupported,
                "Native RPC protocol is unverified",
            ),
        ];
        for (case, expected_code, expected_message) in cases {
            let (mut config, mut admission) = fixture_config();
            let methods = config.methods.clone();
            let registry = fixture_registry(&methods);
            match case {
                "command" => config.command.clear(),
                "identity" => config.profile.binary_hash.clear(),
                "schema" => config.profile.schema_hash.clear(),
                "codec" => config.profile.protocol_id = "unknown".into(),
                "steer" | "interrupt" => config.profile.required_capabilities.push(case.into()),
                "binary" => admission.binary_hash = "different".into(),
                "schema_mismatch" => admission.schema_hash = "different".into(),
                "missing_evidence" => config.profile.evidence_ref.clear(),
                "expired" => config.profile.evidence_expires_at = admission.now,
                "context" => {
                    if let NativeRpcEvidenceContext::Full(context) = &mut admission.caller_context {
                        context.auth_principal = "different".into();
                    }
                }
                "empty_registry" => (),
                _ => panic!("unknown fixture case"),
            }
            let process = Arc::new(FixtureProcess::default());
            let writes = Arc::new(AtomicUsize::new(0));
            let held = Arc::new(wefton_foundation::redact::held_value_registry());
            let selected = if case == "empty_registry" {
                &[][..]
            } else {
                &registry[..]
            };
            let transport_result = open_native_rpc_transport_with_registry(
                process.clone(),
                BTreeMap::new(),
                held.clone(),
                config.clone(),
                &admission,
                selected,
                Arc::new(FixtureClock),
            );
            let transport_error = match transport_result {
                Ok(_) => panic!("transport accepted refusal fixture {case}"),
                Err(error) => error,
            };
            assert_eq!(transport_error.code, expected_code, "{case}");
            assert_eq!(transport_error.message, expected_message, "{case}");
            assert_eq!(transport_error.details, BTreeMap::new(), "{case}");
            assert_eq!(process.0.load(Ordering::SeqCst), 0, "{case}");
            let driver_result = crate::xport_native_rpc::open_native_rpc_driver_with_registry(
                Box::new(FixtureChannel(writes.clone())),
                config,
                held,
                &admission,
                selected,
                crate::xport_native_rpc::OuterIsolation::None,
            );
            let driver_error = match driver_result {
                Ok(_) => panic!("driver accepted refusal fixture {case}"),
                Err(error) => error,
            };
            assert_eq!(driver_error.code, expected_code, "{case}");
            assert_eq!(driver_error.message, expected_message, "{case}");
            assert_eq!(driver_error.details, BTreeMap::new(), "{case}");
            assert_eq!(writes.load(Ordering::SeqCst), 0, "{case}");
            assert_eq!(process.0.load(Ordering::SeqCst), 0, "{case}");
        }
    }
}

pub(crate) use unit::{FixtureChannel, fixture_config, fixture_registry};
