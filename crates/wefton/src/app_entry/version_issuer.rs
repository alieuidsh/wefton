use std::{path::Path, sync::Arc};
use wefton_contracts::platform_policy_records::{
    InstallationLease, IntegrityEvidence, LaunchVersionEvidence, LaunchVersionIdentity,
};
use wefton_contracts::platform_records::PlatformScope;
use wefton_execution_ports::{
    clock::ClockPort,
    transport::{LaunchScope, ScopedRuntimeProbeInputPort},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{
    filesystem::{EntryKind, PinnedEntry},
    store::StatePorts,
};

fn refuse(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: if reason.starts_with("signed_endpoints_") {
            "Signed Windows relay endpoints could not be verified / 無法驗證已簽署的 Windows 轉送端點"
        } else if reason == "verified_endpoints_missing" {
            "Windows Full needs verified relay endpoints / Windows Full 需要已驗證的轉送端點"
        } else {
            "launch version unconfirmed"
        }
        .into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn one_shot_catalog_mode(runtime: &str) -> String {
    wefton_environment_rules::native_catalog::native_catalog()
        .ok()
        .and_then(|catalog| {
            super::scoped_probe_inputs::catalog_profile_mode(&catalog, runtime).map(str::to_owned)
        })
        .unwrap_or_else(|| "one-shot".into())
}
fn probe_mismatch(runtime: &str) -> WeftonError {
    if std::env::consts::OS == "linux" && matches!(runtime, "meta.muse" | "pi.pi") {
        return WeftonError {
            code: ErrorCode::PluginNotReady,
            message: format!(
                "launch version unconfirmed: probed runtime does not match the admitted version for runtime {runtime} / 啟動版本未確認：探測到的執行階段與已准入版本不符（執行環境 {runtime}）"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("version_probe_unconfirmed".into()),
            )]
            .into_iter()
            .collect(),
        };
    }
    refuse("version_probe_unconfirmed")
}
#[cfg(target_os = "linux")]
fn missing_signed_one_shot(runtime: &str) -> WeftonError {
    use wefton_contracts::runtime_list::SIGNED_ENTRY_MISSING;
    use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
    let (en, zh) = reason_text(
        SIGNED_ENTRY_MISSING,
        &TextArgs {
            runtime_id: runtime,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: en,
        details: [
            (
                "reason".into(),
                JsonValue::String(SIGNED_ENTRY_MISSING.into()),
            ),
            ("field".into(), JsonValue::String("signed_list".into())),
            ("message_zh_tw".into(), JsonValue::String(zh)),
        ]
        .into_iter()
        .collect(),
    }
}
pub(super) fn digest(path: &Path, end: std::time::Instant) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    wefton_isolation_backends::file_digest::sha256_of(&file, &mut |_| {
        std::time::Instant::now() >= end
    })
    .ok()
}
pub(crate) struct IssuedVersion {
    pub version: LaunchVersionIdentity,
    pub lease: InstallationLease,
    pub evidence: LaunchVersionEvidence,
    #[cfg(windows)]
    pub(super) signed_endpoint_ref: Option<String>,
    _executable: Box<dyn PinnedEntry>,
}
pub struct VersionIssuer {
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
    probes: Arc<dyn ScopedRuntimeProbeInputPort>,
    admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
}
impl VersionIssuer {
    pub fn new(
        state: Arc<dyn StatePorts>,
        clock: Arc<dyn ClockPort>,
        probes: Arc<dyn ScopedRuntimeProbeInputPort>,
    ) -> Self {
        Self {
            state,
            clock,
            probes,
            admitted: wefton_transports::runtime_identity::unresolved_identity(
                super::runtime_launch::CODEX_RUNTIME_ID,
            ),
        }
    }
    pub fn with_admitted(
        mut self,
        admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
    ) -> Self {
        self.admitted = admitted;
        self
    }
    #[cfg(test)]
    pub(crate) fn with_test_reviewed(
        self,
        reviewed: wefton_transports::session_rpc::ReviewedCodexIdentity,
    ) -> Self {
        self.with_admitted(reviewed)
    }
    fn issue(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        lease_id: &str,
        runtime: &str,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<IssuedVersion, WeftonError> {
        use wefton_contracts::platform_records::ClockEvidence;
        let now = self.clock.now();
        let absolute = match deadline.clock_evidence {
            ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. } => {
                deadline.absolute_not_after_utc
            }
            ClockEvidence::Unconfirmed => None,
        };
        let mut remaining = std::time::Duration::from_millis(deadline.remaining_ms);
        if let Some(absolute) = absolute {
            remaining = remaining.min(absolute.duration_since(now).unwrap_or_default());
        }
        if remaining.is_zero() {
            return Err(refuse("version_deadline"));
        }
        let end = std::time::Instant::now()
            .checked_add(remaining)
            .ok_or_else(|| refuse("version_deadline"))?;
        if scope.project_id.as_deref() != Some(launch.project_id.as_str())
            || self.state.filesystem().bound_data_root().ok().as_deref()
                != Some(std::path::Path::new(&scope.data_dir_identity))
            || launch.agent_id.is_empty()
            || launch.session_id.is_empty()
        {
            return Err(refuse("version_scope_unconfirmed"));
        }
        #[cfg(any(windows, target_os = "linux"))]
        let signed_one_shot = runtime == "meta.muse"
            || (cfg!(target_os = "linux") && matches!(runtime, "google.agy" | "pi.pi"));
        #[cfg(not(any(windows, target_os = "linux")))]
        let signed_one_shot = false;
        let reviewed: wefton_transports::runtime_identity::RuntimeIdentity = if signed_one_shot {
            #[cfg(windows)]
            {
                super::runtime_launch::signed_muse_identity(
                    self.state.as_ref(),
                    &scope.data_dir_identity,
                    now,
                )
                .ok_or_else(|| refuse("windows_admission_unconfirmed"))?
            }
            #[cfg(target_os = "linux")]
            {
                super::runtime_launch::signed_print_identity(
                    self.state.as_ref(),
                    &scope.data_dir_identity,
                    runtime,
                    now,
                )
                .ok_or_else(|| missing_signed_one_shot(runtime))?
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            return Err(refuse("version_probe_unconfirmed"));
        } else if runtime.starts_with("unverified.") {
            super::runtime_launch::checked_plan(
                self.state.as_ref(),
                &scope.data_dir_identity,
                runtime,
                now,
            )?
            .identity()
        } else if matches!(runtime, "github.copilot" | "xai.grok") {
            super::runtime_launch::signed_acp(
                self.state.as_ref(),
                &scope.data_dir_identity,
                runtime,
                now,
            )
            .ok_or_else(|| refuse("version_probe_unconfirmed"))?
        } else if runtime == self.admitted.runtime_id {
            (&self.admitted).into()
        } else {
            return Err(refuse("version_probe_unconfirmed"));
        };
        let probe = self.probes.context(launch, runtime)?;
        if probe.scope != *launch
            || probe.mode != launch.mode
            || probe.runtime_id != reviewed.runtime_id
            || probe.version != reviewed.runtime_version
            || probe.binary_hash != reviewed.binary_hash
            || Some(probe.schema_hash.as_str()) != reviewed.schema_hash.as_deref()
            || probe.os != scope.os
            || probe.evidence_ref.is_empty()
            || probe.observed_at > now
            || probe.expires_at <= now
        {
            return Err(probe_mismatch(runtime));
        }
        super::runtime_fetch::check_launch_minimum(
            self.state.as_ref(),
            &probe.runtime_id,
            &probe.version,
            now,
        )?;
        let lease = wefton_artifacts::native_lease::current_run_lease(
            self.state.clone(),
            scope.clone(),
            lease_id,
            now,
        )?;
        if lease.runtime_id != probe.runtime_id {
            return Err(refuse("version_lease_unconfirmed"));
        }
        let path = &probe.binary_path;
        if !path.is_absolute()
            || std::fs::canonicalize(path).ok().as_deref() != Some(path.as_path())
        {
            return Err(refuse("version_executable_unconfirmed"));
        }
        let pin = self
            .state
            .filesystem()
            .checked_path(path, false)
            .map_err(|_| refuse("version_executable_unconfirmed"))?;
        if !matches!(pin.identity().map(|i| i.kind), Some(EntryKind::File)) || pin.check().is_err()
        {
            return Err(refuse("version_executable_unconfirmed"));
        }
        let measured = digest(path, end).ok_or_else(|| refuse("version_executable_unconfirmed"))?;
        if pin.check().is_err()
            || self.clock.now() >= probe.expires_at
            || self.clock.now() >= lease.expires_at_utc
            || std::time::Instant::now() >= end
            || absolute.is_some_and(|end| self.clock.now() >= end)
        {
            return Err(refuse("version_executable_unconfirmed"));
        }
        if measured != reviewed.binary_hash {
            #[cfg(windows)]
            {
                // The issuer checks the bytes before the Windows image cache can
                // report the changed runtime. Keep the same actionable refusal.
                let mut error = refuse("runtime_identity_changed");
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    error
                        .details
                        .insert("field".into(), JsonValue::String(name.into()));
                }
                return Err(error);
            }
            #[cfg(not(windows))]
            return Err(refuse("version_executable_unconfirmed"));
        }
        let path = path
            .to_str()
            .ok_or_else(|| refuse("version_executable_unconfirmed"))?
            .to_owned();
        let evidence = LaunchVersionEvidence {
            runtime_id: probe.runtime_id.clone(),
            runtime_version: probe.version.clone(),
            schema_hash: probe.schema_hash.clone(),
            binary_hash: probe.binary_hash.clone(),
            evidence_ref: probe.evidence_ref.clone(),
            expires_at: probe.expires_at,
        };
        #[cfg(windows)]
        let (integrity_evidence, asset_identities, signed_endpoint_ref) = self
            .windows_publication(
                scope,
                &probe.runtime_id,
                &probe.version,
                Path::new(&path),
                &probe.binary_hash,
                end,
            )?;
        #[cfg(not(windows))]
        let (integrity_evidence, asset_identities) = (IntegrityEvidence::NotPublished, Vec::new());
        #[cfg(windows)]
        if signed_one_shot
            && !matches!(&integrity_evidence, IntegrityEvidence::PublishedVerified(_))
        {
            return Err(refuse("windows_admission_unconfirmed"));
        }
        let version = LaunchVersionIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: lease.request_id.clone(),
            scope: scope.clone(),
            reason_code: "startup_probe".into(),
            runtime_id: probe.runtime_id,
            mode: if signed_one_shot {
                one_shot_catalog_mode(runtime)
            } else if runtime == "github.copilot"
                || runtime == "xai.grok"
                || runtime.starts_with("unverified.")
            {
                // ACP runtimes issue in acp mode, never app-server.
                "acp".into()
            } else {
                "app-server".into()
            },
            install_id: lease.install_id.clone(),
            selected_version: probe.version,
            artifact_identity: path.clone(),
            canonical_executable_identity: path,
            asset_identities,
            verification_record_ref: probe.evidence_ref.clone(),
            capability_record_ref: probe.evidence_ref.clone(),
            active_generation: 0,
            known_good_ref: None,
            provenance_ref: probe.evidence_ref,
            integrity_evidence,
        };
        Ok(IssuedVersion {
            version,
            lease,
            evidence,
            #[cfg(windows)]
            signed_endpoint_ref,
            _executable: pin,
        })
    }
    #[cfg(windows)]
    fn windows_publication(
        &self,
        scope: &PlatformScope,
        runtime: &str,
        version: &str,
        executable: &Path,
        binary_hash: &str,
        end: std::time::Instant,
    ) -> Result<(IntegrityEvidence, Vec<String>, Option<String>), WeftonError> {
        use wefton_contracts::{
            platform_policy_records::PublishedVerificationEvidence,
            runtime_list::resolve::AdmissionKind,
        };
        let fs = self.state.filesystem();
        let inputs = super::runtime_fetch::RuntimeListInputs::production(Arc::new(
            super::runtime_fetch::NoFetch,
        ));
        let Ok(admitted) = super::runtime_launch::resolve_admitted(
            self.state.as_ref(),
            &scope.data_dir_identity,
            &inputs,
            runtime,
            self.clock.now(),
        ) else {
            return Ok((IntegrityEvidence::NotPublished, Vec::new(), None));
        };
        if admitted.runtime_id != runtime
            || admitted.version != version
            || admitted.executable_sha256 != binary_hash
        {
            return Err(refuse("windows_admission_unconfirmed"));
        }
        let installed = executable
            .ancestors()
            .nth(Path::new(&admitted.executable_relpath).components().count())
            .filter(|root| root.join(&admitted.executable_relpath) == executable)
            .ok_or_else(|| refuse("windows_admission_executable_unconfirmed"))?;
        let mut assets = Vec::new();
        for helper in &admitted.helpers {
            let path = installed.join(&helper.relpath);
            let pin = fs
                .checked_path(&path, false)
                .map_err(|_| refuse("windows_companion_unconfirmed"))?;
            if !matches!(
                pin.identity().map(|identity| identity.kind),
                Some(EntryKind::File)
            ) || pin.check().is_err()
                || digest(&path, end).as_deref() != Some(&helper.sha256)
                || pin.check().is_err()
            {
                return Err(refuse("windows_companion_unconfirmed"));
            }
            let path = path
                .to_str()
                .ok_or_else(|| refuse("windows_companion_unconfirmed"))?;
            assets.push(format!("{}:{path}", helper.sha256));
        }
        let signed_endpoint_ref =
            wefton_isolation_backends::win_egress::signed_endpoint_reference(&admitted)?;
        let (algorithm, evidence_ref) = match admitted.admission {
            AdmissionKind::Signed => (
                "ed25519",
                format!("windows-admit:{}", admitted.executable_sha256),
            ),
            // Admitted on the vendor's registry signature; relay endpoints
            // come from the runtime's reviewed trust policy.
            AdmissionKind::LocalVerified if signed_endpoint_ref.is_some() => (
                "ecdsa-p256-sha256",
                format!("windows-admit-vendor:{}", admitted.executable_sha256),
            ),
            AdmissionKind::LocalVerified if runtime == "openai.codex" => {
                return Ok((
                    IntegrityEvidence::LocalWindowsVerified {
                        executable_sha256: binary_hash.to_owned(),
                    },
                    assets,
                    None,
                ));
            }
            _ => return Err(refuse("windows_admission_unconfirmed")),
        };
        Ok((
            IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
                algorithm: algorithm.into(),
                result: true,
                evidence_ref,
            }),
            assets,
            signed_endpoint_ref,
        ))
    }

    #[cfg(windows)]
    pub(super) fn preflight_signed_egress(
        &self,
        scope: &PlatformScope,
        runtime: &str,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::runtime_list::resolve::AdmissionKind;
        let admitted = self.windows_signed_runtime(scope, runtime)?;
        let reference =
            wefton_isolation_backends::win_egress::signed_endpoint_reference(&admitted)?;
        if reference.is_some() {
            return Ok(());
        }
        // A signed row that names no hosts keeps the signed reason; a
        // locally admitted runtime without verified endpoints gets its own.
        if admitted.admission == AdmissionKind::Signed {
            return Err(refuse("signed_endpoints_missing"));
        }
        Err(refuse("verified_endpoints_missing"))
    }

    #[cfg(windows)]
    fn windows_signed_runtime(
        &self,
        scope: &PlatformScope,
        runtime: &str,
    ) -> Result<wefton_contracts::runtime_list::resolve::ResolvedIdentity, WeftonError> {
        let inputs = super::runtime_fetch::RuntimeListInputs::production(Arc::new(
            super::runtime_fetch::NoFetch,
        ));
        super::runtime_launch::resolve_admitted(
            self.state.as_ref(),
            &scope.data_dir_identity,
            &inputs,
            runtime,
            self.clock.now(),
        )
        .map_err(|_| refuse("signed_endpoints_missing"))
    }

    #[cfg(windows)]
    pub(crate) fn signed_egress(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<Vec<wefton_isolation_backends::win_egress::ApprovedEndpoint>, WeftonError> {
        let admitted = self.windows_signed_runtime(&request.scope, &request.runtime_id)?;
        wefton_isolation_backends::win_egress::authenticated_endpoints(&admitted, request)
    }

    pub(crate) fn issue_retained(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<IssuedVersion, WeftonError> {
        let lease = wefton_artifacts::native_lease::current_run_lease(
            self.state.clone(),
            scope.clone(),
            owner.lease_id(),
            self.clock.now(),
        )?;
        owner.verify(scope, launch, &lease)?;
        let issued = self.issue(
            scope,
            launch,
            owner.lease_id(),
            &owner.work().runtime_id,
            deadline,
        )?;
        owner.verify(scope, launch, &issued.lease)?;
        Ok(issued)
    }
    pub(crate) fn revalidate(
        &self,
        issued: &IssuedVersion,
        scope: &PlatformScope,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<(), WeftonError> {
        if issued._executable.check().is_err() {
            return Err(refuse("version_executable_unconfirmed"));
        }
        let current = self.issue_retained(scope, launch, owner, deadline)?;
        if current.version != issued.version
            || current.lease != issued.lease
            || current.evidence != issued.evidence
            || issued._executable.check().is_err()
        {
            return Err(refuse("version_binding_changed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_execution_ports::transport::{RuntimeWriteAccess, ScopedRuntimeProbeContext};
    struct Probe(bool);
    impl ScopedRuntimeProbeInputPort for Probe {
        fn context(
            &self,
            scope: &LaunchScope,
            _: &str,
        ) -> Result<ScopedRuntimeProbeContext, WeftonError> {
            let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
            Ok(ScopedRuntimeProbeContext {
                scope: scope.clone(),
                runtime_id: reviewed.runtime_id.into(),
                version: reviewed.runtime_version.into(),
                binary_path: "/nonexistent".into(),
                binary_hash: if self.0 {
                    "mismatch"
                } else {
                    reviewed.binary_hash
                }
                .into(),
                schema_hash: reviewed.schema_hash.into(),
                os: std::env::consts::OS.into(),
                evidence_ref: "probe".into(),
                observed_at: std::time::SystemTime::UNIX_EPOCH,
                expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(60),
                mode: scope.mode.clone(),
                model: None,
                effort: None,
            })
        }
    }
    #[test]
    fn issuer_rejects_missing_lease_and_mismatched_scope() {
        let root = tempfile::tempdir().unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: root.path().into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let graph = wefton_feature_ports::compose::service_graph_with_profile(
            1,
            wefton_feature_ports::compose::ServiceGraphProfile::N01,
        )
        .unwrap();
        let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
        let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
        let project = "proj_11111111111111111111111111111111";
        inputs
            .state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: project.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let mut scope = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap();
        scope.project_id = Some(project.into());
        let launch = LaunchScope {
            project_id: project.into(),
            agent_id: "agent".into(),
            session_id: "session".into(),
            mode: RuntimeWriteAccess::Write,
        };
        let deadline = wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        };
        let issuer = VersionIssuer::new(
            inputs.state.clone(),
            Arc::new(wefton_process::clock::NativeClock),
            Arc::new(Probe(false)),
        )
        .with_admitted(wefton_transports::session_rpc::reviewed_codex_identity());
        let err = match issuer.issue(&scope, &launch, "missing", "openai.codex", &deadline) {
            Err(e) => e,
            Ok(_) => panic!("missing lease was admitted"),
        };
        assert_eq!(err.code, ErrorCode::PluginNotReady, "{err:?}");
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("native_run_lease_missing".into()))
        );
        let mismatch = VersionIssuer::new(
            inputs.state,
            Arc::new(wefton_process::clock::NativeClock),
            Arc::new(Probe(true)),
        )
        .with_admitted(wefton_transports::session_rpc::reviewed_codex_identity());
        let error = match mismatch.issue(&scope, &launch, "missing", "openai.codex", &deadline) {
            Err(e) => e,
            Ok(_) => panic!("mismatched probe was admitted"),
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("version_probe_unconfirmed".into()))
        );
        let mut expired = deadline.clone();
        expired.remaining_ms = 0;
        let error = match issuer.issue(&scope, &launch, "missing", "openai.codex", &expired) {
            Err(e) => e,
            Ok(_) => panic!("expired deadline was admitted"),
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("version_deadline".into()))
        );
        scope.project_id = Some("other".into());
        assert!(
            issuer
                .issue(&scope, &launch, "missing", "openai.codex", &deadline)
                .is_err()
        );
    }
}
