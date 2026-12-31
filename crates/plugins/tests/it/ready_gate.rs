mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_feature_ports::plugins::ManifestEntry;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_plugins::n01_ready_gate::{approve_entry, probe_local_observation};
    use wefton_plugins::registry::record_probe;

    fn entry(id: &str, state: PluginState) -> ManifestEntry {
        ManifestEntry {
            id: id.to_owned(),
            state,
            path: None,
            plugin_version: "1.0.0".to_owned(),
            digest: "digest".to_owned(),
            command: Some("runtime --version".to_owned()),
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: false,
            manifest: JsonValue::Object(BTreeMap::new()),
        }
    }

    fn inventory() -> Vec<ManifestEntry> {
        vec![
            entry("openai.codex", PluginState::Ready),
            entry("pi.text", PluginState::Probed),
            entry("x.vendor", PluginState::Installed),
        ]
    }

    #[test]
    fn ready_entry_approves_unchanged() {
        let all = inventory();
        let approved = approve_entry(&all, "openai.codex").expect("READY entry approves");
        assert_eq!(approved, entry("openai.codex", PluginState::Ready));
    }

    #[test]
    fn probed_entry_refuses_naming_probe_enable() {
        let all = inventory();
        let error = approve_entry(&all, "pi.text").expect_err("PROBED entry refuses");
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert!(
            error.message.contains("wefton setup --runtime") && !error.message.contains("plugins "),
            "refusal names both commands: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("plugin_not_ready".to_owned()))
        );
        let fix = match error.details.get("fix") {
            Some(JsonValue::String(fix)) => fix.clone(),
            other => panic!("refusal carries a fix, got {other:?}"),
        };
        assert!(
            fix.contains("setup --runtime pi.text")
                && fix.contains("setup fetch --runtime pi.text"),
            "fix names the entry commands: {fix}"
        );
    }

    #[test]
    fn installed_entry_refuses() {
        let all = inventory();
        let error = approve_entry(&all, "x.vendor").expect_err("INSTALLED entry refuses");
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert!(
            error.message.contains("wefton setup --runtime") && !error.message.contains("plugins "),
            "refusal names both commands: {}",
            error.message
        );
        let unknown = approve_entry(&all, "no.such").expect_err("unknown id refuses");
        assert_eq!(unknown.code, ErrorCode::NotFound);
        assert!(
            unknown.message.contains("plugin_not_found"),
            "unknown id is plugin_not_found: {}",
            unknown.message
        );
    }

    #[test]
    fn probe_never_transitions_state() {
        let before = inventory();
        for row in &before {
            let report = probe_local_observation(&before, &row.id).expect("observation succeeds");
            assert_eq!(report.plugin_id, row.id);
            assert_eq!(report.state, row.state, "probe reports the current state");
        }
        assert_eq!(before, inventory(), "probe changed no entry");
        let unknown = probe_local_observation(&before, "no.such").expect_err("unknown id refuses");
        assert_eq!(unknown.code, ErrorCode::NotFound);
    }

    #[test]
    fn in_container_probe_refused_container_required() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wefton_plugins::plugins_probe::{ProbeError, ProbeOutput, ProbeRunner};
        struct CountingRunner(AtomicUsize);
        impl ProbeRunner for CountingRunner {
            fn run_version(
                &self,
                _: &str,
                _: &[String],
                _: std::time::Duration,
            ) -> Result<ProbeOutput, ProbeError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(ProbeError::Failed)
            }
        }
        let runner = CountingRunner(AtomicUsize::new(0));
        let error = wefton_plugins::plugins_probe::probe(
            &runner,
            "image",
            &["codex".to_owned(), "--version".to_owned()],
            UNIX_EPOCH,
            Duration::from_secs(1),
        )
        .expect_err("production in-container probe stays refused under Q4");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(
            error.message.contains("container_required"),
            "refusal names container_required: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("container_required".to_owned()))
        );
        assert!(
            matches!(error.details.get("fix"), Some(JsonValue::String(_))),
            "refusal carries a fix: {:?}",
            error.details
        );
        assert_eq!(
            runner.0.load(Ordering::SeqCst),
            0,
            "refused probe launches nothing: runner is never called"
        );
        assert_eq!(
            error.details.get("source"),
            Some(&JsonValue::String("plugins_probe::probe".to_owned())),
            "refusal originates from the runtime probe path: {:?}",
            error.details
        );
    }

    struct NoState;
    impl wefton_state_ports::store::StatePorts for NoState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            panic!("service probe must not touch state")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            panic!("service probe must not touch state")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            panic!("service probe must not touch state")
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            panic!("service probe must not touch state")
        }
        fn project_store(
            &self,
            _project_id: &str,
        ) -> Result<
            &dyn wefton_state_ports::store::StorePort,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("service probe must not touch state")
        }
    }

    struct FixtureFs {
        registry_json: Vec<u8>,
    }
    struct FixturePin;
    struct FixtureBoundary {
        registry_json: Vec<u8>,
    }
    struct FixtureState {
        fs: FixtureFs,
    }
    fn fixture_identity() -> wefton_state_ports::filesystem::EntryIdentity {
        wefton_state_ports::filesystem::EntryIdentity {
            device: 7,
            inode: 7,
            birth_time: UNIX_EPOCH,
            kind: wefton_state_ports::filesystem::EntryKind::Directory,
        }
    }
    impl wefton_state_ports::filesystem::FilesystemPort for FixtureFs {
        fn entry_stat(
            &self,
            _path: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::EntryStat,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected filesystem call")
        }
        fn bound_data_root(
            &self,
        ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
            Ok(std::path::PathBuf::from("/data"))
        }
        fn real_path(
            &self,
            _path: &std::path::Path,
        ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected filesystem call")
        }
        fn readable_dir(
            &self,
            _path: &std::path::Path,
        ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected filesystem call")
        }
        fn checked_path(
            &self,
            _path: &std::path::Path,
            _allow_missing: bool,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            Ok(Box::new(FixturePin))
        }
        fn acquire(
            &self,
            _request: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
            wefton_foundation::core_error::WeftonError,
        > {
            Ok(Box::new(FixtureBoundary {
                registry_json: self.registry_json.clone(),
            }))
        }
        fn allocate_disposable_copy(
            &self,
            _source: &wefton_state_ports::filesystem::AcquisitionRequest,
            _cwd: &std::path::Path,
            _parent: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::DisposableCopy,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected filesystem call")
        }
    }
    impl wefton_state_ports::filesystem::PinnedEntry for FixturePin {
        fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
            Some(fixture_identity())
        }
        fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
        fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
        fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
    }
    impl wefton_state_ports::filesystem::FilesystemBoundary for FixtureBoundary {
        fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
            fixture_identity()
        }
        fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn lease(
            &self,
            _relative: &std::path::Path,
            _options: &wefton_state_ports::filesystem::LeaseOptions,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn stat(
            &self,
            _relative: &std::path::Path,
        ) -> Result<
            Option<wefton_state_ports::filesystem::EntryIdentity>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn list(
            &self,
            _relative: &std::path::Path,
        ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn read(
            &self,
            _relative: &std::path::Path,
        ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn read_bounded(
            &self,
            relative: &std::path::Path,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
            assert_eq!(
                relative,
                std::path::Path::new("registry.json"),
                "inventory reads only registry.json"
            );
            Ok(self.registry_json.clone())
        }
        fn create_file(
            &self,
            _relative: &std::path::Path,
            _bytes: &[u8],
            _permissions: u32,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn create_directory(
            &self,
            _relative: &std::path::Path,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn read_link(
            &self,
            _relative: &std::path::Path,
        ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>
        {
            panic!("unexpected boundary call")
        }
        fn create_symlink(
            &self,
            _relative: &std::path::Path,
            _target: &std::path::Path,
            _directory: bool,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn remove_link(
            &self,
            _relative: &std::path::Path,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn remove_tree(
            &self,
            _relative: &std::path::Path,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected boundary call")
        }
        fn acquire_owned(
            &self,
            _relative: &std::path::Path,
            _expected: &wefton_state_ports::filesystem::EntryIdentity,
            _ownership_ref: &str,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn new_child_destination(
            &self,
            _relative: &std::path::Path,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::RenameDestination>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected boundary call")
        }
        fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
            Ok(())
        }
    }
    impl wefton_state_ports::store::StatePorts for FixtureState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            panic!("unexpected state call")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            panic!("unexpected state call")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.fs
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            panic!("unexpected state call")
        }
        fn project_store(
            &self,
            _project_id: &str,
        ) -> Result<
            &dyn wefton_state_ports::store::StorePort,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected state call")
        }
    }
    fn fixture_json() -> Vec<u8> {
        r#"{"version": 1, "runtimes": [
            {"id": "openai.codex", "state": "READY", "plugin_version": "1.0.0", "digest": "d1", "version_argv": ["codex", "--version"], "serve": false, "fixture": false},
            {"id": "pi.text", "state": "PROBED", "digest": "d2", "version_argv": ["pi", "--version"], "serve": false, "fixture": false},
            {"id": "x.vendor", "state": "INSTALLED", "digest": "d3", "version_argv": ["x", "--version"], "serve": false, "fixture": false}
        ]}"#
        .as_bytes()
        .to_vec()
    }
    fn fixture_registry() -> wefton_plugins::registry::PluginRegistry {
        let fs = FixtureFs {
            registry_json: fixture_json(),
        };
        wefton_plugins::registry::plugin_registry(std::sync::Arc::new(FixtureState { fs }))
    }

    #[test]
    fn service_approve_ready_entry_unchanged() {
        use wefton_feature_ports::plugins::PluginService;
        let approved = fixture_registry()
            .approve("openai.codex")
            .expect("READY entry approves through the service");
        assert_eq!(approved.id, "openai.codex");
        assert_eq!(approved.state, PluginState::Ready);
        assert_eq!(approved.command.as_deref(), Some("codex"));
    }

    #[test]
    fn service_approve_probed_entry_refuses_naming_probe_enable() {
        use wefton_feature_ports::plugins::PluginService;
        let error = fixture_registry()
            .approve("pi.text")
            .expect_err("PROBED entry refuses through the service");
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert!(
            error.message.contains("wefton setup --runtime") && !error.message.contains("plugins "),
            "refusal names both commands: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("plugin_not_ready".to_owned()))
        );
        let fix = match error.details.get("fix") {
            Some(JsonValue::String(fix)) => fix.clone(),
            other => panic!("refusal carries a fix, got {other:?}"),
        };
        assert!(
            fix.contains("setup --runtime pi.text")
                && fix.contains("setup fetch --runtime pi.text"),
            "fix names the entry commands: {fix}"
        );
    }

    #[test]
    fn service_approve_installed_entry_refuses() {
        use wefton_feature_ports::plugins::PluginService;
        let registry = fixture_registry();
        let error = registry
            .approve("x.vendor")
            .expect_err("INSTALLED entry refuses through the service");
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert!(
            error.message.contains("wefton setup --runtime") && !error.message.contains("plugins "),
            "refusal names both commands: {}",
            error.message
        );
        let unknown = registry
            .approve("no.such")
            .expect_err("unknown id refuses through the service");
        assert_eq!(unknown.code, ErrorCode::NotFound);
        assert!(
            unknown.message.contains("plugin_not_found"),
            "unknown id is plugin_not_found: {}",
            unknown.message
        );
    }
    #[test]
    fn service_probe_refuses_through_runtime_path() {
        use wefton_feature_ports::plugins::PluginService;
        let registry = wefton_plugins::registry::plugin_registry(std::sync::Arc::new(NoState));
        let error = registry
            .probe("pi.text")
            .expect_err("service probe stays refused under Q4");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(
            error.message.contains("container_required"),
            "refusal names container_required: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("container_required".to_owned()))
        );
        assert_eq!(
            error.details.get("source"),
            Some(&JsonValue::String("plugins_probe::probe".to_owned())),
            "service refusal originates from the runtime probe path: {:?}",
            error.details
        );
    }

    fn valid_report() -> wefton_plugins::plugins_probe::CapabilityReport {
        use wefton_plugins::plugins_probe::{CapabilityReport, ReportPlatform, ReportStatus};
        let tested_at = UNIX_EPOCH + Duration::from_secs(1_000);
        CapabilityReport {
            status: ReportStatus::Unverified,
            runtime_version: "1.2.3".to_owned(),
            protocol_version: None,
            platform: ReportPlatform {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
            },
            auth_principal: None,
            model_id: None,
            tested_at,
            expires_at: tested_at + Duration::from_secs(86_400),
            features: BTreeMap::new(),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn record_probe_valid_report_updates_observation_only() {
        let before = entry("x.vendor", PluginState::Installed);
        let updated = record_probe(&before, &valid_report(), "human:operator", true)
            .expect("valid UNVERIFIED human report records");
        assert_eq!(updated.state, before.state, "record_probe changes no state");
        assert_eq!(updated.id, before.id);
        assert_eq!(updated.report_status.as_deref(), Some("UNVERIFIED"));
        assert!(updated.report_tested_at.is_some(), "test time is recorded");
        let JsonValue::Object(fields) = &updated.manifest else {
            panic!("manifest stays an object");
        };
        assert_eq!(
            fields.get("probe_version"),
            Some(&JsonValue::String("1.2.3".to_owned()))
        );
        assert_eq!(
            fields.get("probed_by"),
            Some(&JsonValue::String("human:operator".to_owned()))
        );
    }

    #[test]
    fn record_probe_invalid_inputs_refused() {
        use wefton_contracts::proto_vocab::CapabilityLevel;
        use wefton_plugins::plugins_probe::{FeatureEntry, ReportStatus};
        let before = entry("x.vendor", PluginState::Installed);
        assert!(record_probe(&before, &valid_report(), "agent:worker", true).is_err());
        assert!(record_probe(&before, &valid_report(), "human:operator", false).is_err());
        let mut report = valid_report();
        report.runtime_version.clear();
        assert!(record_probe(&before, &report, "human:operator", true).is_err());
        let mut report = valid_report();
        report.status = ReportStatus::Ready;
        assert!(record_probe(&before, &report, "human:operator", true).is_err());
        let mut report = valid_report();
        report.features.insert(
            "send".to_owned(),
            FeatureEntry {
                level: CapabilityLevel::Native,
                evidence: Some("observed".to_owned()),
                note: None,
            },
        );
        assert!(record_probe(&before, &report, "human:operator", true).is_err());
        let mut report = valid_report();
        report.expires_at = report.tested_at;
        assert!(record_probe(&before, &report, "human:operator", true).is_err());
        let mut report = valid_report();
        report.expires_at = report.tested_at + Duration::from_secs(31 * 24 * 60 * 60);
        assert!(record_probe(&before, &report, "human:operator", true).is_err());
        let refused = record_probe(&before, &valid_report(), "agent:worker", true).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
    }
}
