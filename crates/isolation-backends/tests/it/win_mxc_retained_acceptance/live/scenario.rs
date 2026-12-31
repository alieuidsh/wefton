use super::*;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::SystemTime;
use wefton_contracts::platform_policy_records::LaunchVersionEvidence;
use wefton_contracts::platform_records::StartedTree;

pub(super) struct Directory(pub(super) PathBuf);

impl Directory {
    fn new() -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).unwrap();
        let suffix: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = std::env::temp_dir().join(format!("wefton-retained-test-{suffix}"));
        std::fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> &'static [u8] {
    static EXE: OnceLock<Vec<u8>> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = Directory::new();
        let src = dir.0.join("retained_fixture.rs");
        let exe = dir.0.join("retained_fixture.exe");
        std::fs::write(&src, FIXTURE).unwrap();
        let output = std::process::Command::new("rustc")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read(exe).unwrap()
    })
}

pub(crate) struct Scenario {
    pub(crate) request: BackendSpawnRequest,
    pub(super) process: Arc<dyn ProcessPort>,
    pub(super) dir: Directory,
}

impl Scenario {
    pub(crate) fn new() -> Self {
        let dir = Directory::new();
        let data = dir.0.join("data");
        let work = data.join("work with spaces 測試");
        let outside = data.join("outside");
        for path in [&data, &work, &outside] {
            std::fs::create_dir(path).unwrap();
        }
        let path = data.join("fixture.exe");
        std::fs::write(&path, fixture()).unwrap();
        let hash: String = Sha256::digest(fixture())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mut request = catalog_request();
        // The retained AppContainer profile is named from the request id and the test
        // process id, so scenarios running in parallel need distinct request ids or they
        // race for one OS profile (profile_create_failed).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = format!(
            "req-bind-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        request.request_id = request_id.clone();
        request.work.request_id = request_id.clone();
        request.version.request_id = request_id.clone();
        request.lease.request_id = request_id.clone();
        request.policy.request_id = request_id;
        request.scope.project_id = Some(request.work.project_id.clone());
        request.scope.data_dir_identity = data.to_str().unwrap().into();
        request.work.scope = request.scope.clone();
        request.lease.scope = request.scope.clone();
        request.version.scope = request.scope.clone();
        request.policy.scope = request.scope.clone();
        request.policy.network.mode = NetworkMode::None;
        request.policy.state_identity.clear();
        request.policy.sign_in_store_access_ref.clear();
        request.policy.approved_root_identities = vec![work.to_str().unwrap().into()];
        request.version.canonical_executable_identity = path.to_str().unwrap().into();
        request.policy.version_evidence = Some(LaunchVersionEvidence {
            runtime_id: request.runtime_id.clone(),
            runtime_version: request.version.selected_version.clone(),
            schema_hash: "fixture-codec".into(),
            binary_hash: hash,
            evidence_ref: request.lease.version_identity_ref.clone(),
            expires_at: SystemTime::now() + Duration::from_secs(120),
        });
        let (process, cancellation) =
            wefton_process::tree_supervision::native_tree_supervisor(false)
                .for_cancellation_run()
                .unwrap();
        request.cancel_ref = cancellation.reference().into();
        let process = Arc::new(process);
        Self {
            request,
            process,
            dir,
        }
    }

    pub(crate) fn bind(&self) -> Arc<dyn RetainedBackend> {
        self.bind_with(WinMxcRetainedFactory::default())
    }

    pub(super) fn bind_concrete(
        &self,
    ) -> Arc<wefton_isolation_backends::win_mxc_retained::WinMxcRetained> {
        WinMxcRetainedFactory::default()
            .bind_concrete(
                &self.request,
                Arc::new(FixtureLaunchOwner {
                    work: self.request.work.clone(),
                    lease_id: self.request.lease.lease_id.clone(),
                }),
                self.process.clone(),
            )
            .unwrap()
    }

    pub(super) fn bind_with(&self, factory: WinMxcRetainedFactory) -> Arc<dyn RetainedBackend> {
        factory
            .bind(
                &self.request,
                Arc::new(FixtureLaunchOwner {
                    work: self.request.work.clone(),
                    lease_id: self.request.lease.lease_id.clone(),
                }),
                self.process.clone(),
            )
            .unwrap()
    }

    pub(crate) fn started(&self, backend: &dyn RetainedBackend) -> StartedTree {
        // Provisioning an AppContainer and recording the suspended child's
        // recovery evidence share a bounded launch window. Queue concurrent
        // fixtures before that window starts, leaving live jobs independent.
        static START: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let launch = {
            let _guard = START.lock().unwrap();
            backend.spawn(&self.request)
        };
        match launch {
            BackendLaunchResult::Started(tree) => *tree,
            other => panic!("expected started tree, got {other:?}"),
        }
    }
}
