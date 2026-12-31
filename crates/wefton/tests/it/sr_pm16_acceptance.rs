//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_setup::operations::run_setup_operation;
use wefton_setup_rules::front_args::{SetupFront, SetupOperation};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::store::{DurableCommit, StatePorts};

struct FixedWorkdir(PathBuf);

impl wefton_execution_ports::clock::WorkingDirectoryPort for FixedWorkdir {
    fn working_directory(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.0.clone())
    }
}

// Neither skill installation nor routing should touch credentials, even if
// the caller would otherwise ignore a credential error.
struct NoCredentialAccess;

impl CredentialPort for NoCredentialAccess {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        unreachable!("skill operations must never save credentials")
    }

    fn acquire(
        &self,
        _: &CredentialReference,
        _: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        unreachable!("skill operations must never acquire credentials")
    }
}

fn state_with_cut(
    root: &Path,
    cut: Option<&'static str>,
) -> wefton_storage::st_store::StorageStatePorts {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.to_owned(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 8 * 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: std::time::Duration::from_secs(10),
        max_segment_bytes: 1024 * 1024,
    });
    storage_state_ports(
        store,
        audit,
        Box::new(InstallFs { inner: fs, cut }),
        Box::new(NoCredentialAccess),
    )
}

fn assets_skills_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("assets/skills")
}

fn catalog_destinations() -> Vec<(String, String)> {
    let raw = std::fs::read_to_string(assets_skills_dir().join("catalog.json")).unwrap();
    let root: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let skills = root["skills"]
        .as_array()
        .expect("catalog.json skills array");
    skills
        .iter()
        .map(|row| {
            let name = row["name"].as_str().expect("skill name").to_string();
            let dest = row["destination"]
                .as_str()
                .expect("skill destination")
                .to_string();
            (name, dest)
        })
        .collect()
}

fn copy_args(target: &Path) -> wefton_setup_rules::front_args::SetupFrontArgs {
    wefton_setup_rules::front_args::SetupFrontArgs {
        front: SetupFront::Operation,
        operation: Some(SetupOperation::SkillsCopy),
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: Some(target.to_string_lossy().into_owned()),
        overwrite: false,
        confirmed: true,
    }
}

fn install_tiers(tmp: &Path) -> (PathBuf, PathBuf) {
    try_install(tmp, None).unwrap()
}

fn try_install(tmp: &Path, cut: Option<&'static str>) -> Result<(PathBuf, PathBuf), WeftonError> {
    let data = tmp.join("data");
    let target = tmp.join("member").join("skills");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    let state = Arc::new(state_with_cut(&data, cut));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let ops =
        wefton_setup::operations::setup_operations(state as Arc<dyn StatePorts>, handles, process)
            .with_host_inputs(wefton_setup::operations::SetupHostInputs {
                clock: Arc::new(wefton_process::clock::NativeClock),
                working_directory: Arc::new(FixedWorkdir(tmp.to_path_buf())),
                home: tmp.to_path_buf(),
                skills_dir_override: Some(target.to_string_lossy().into_owned()),
                platform: if cfg!(windows) { "win32" } else { "linux" }.to_string(),
            });
    let outcome = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target),
        Some(&data),
    )?;
    assert!(
        matches!(&outcome, JsonValue::Object(m) if m.get("copied") == Some(&JsonValue::Bool(true))),
        "expected copied outcome, got {outcome:?}"
    );
    Ok((data, target))
}

#[test]
fn sr_pm16_n2_setup_copy_lays_down_all_shipped_tiers() {
    let tmp = tempfile::tempdir().unwrap();
    let (_data, target) = install_tiers(tmp.path());
    for page in wefton_feature_ports::commands::guide::PAGES {
        let path = target.join("wefton-leader/references").join(page.file);
        assert_eq!(std::fs::read(path).unwrap(), page.english.as_bytes());
    }
    let destinations = catalog_destinations();
    assert!(
        destinations.len() >= 3,
        "catalog must ship tier-1 + at least 2 deeper tiers, got {destinations:?}"
    );
    for (name, dest) in &destinations {
        let installed = target.join(dest);
        assert!(
            installed.is_file(),
            "setup skills-copy must install tier '{name}' at {}",
            installed.display()
        );
        let expected = std::fs::read(assets_skills_dir().join(dest))
            .unwrap_or_else(|e| panic!("read shipped payload {dest}: {e}"));
        let actual = std::fs::read(&installed)
            .unwrap_or_else(|e| panic!("read installed payload {}: {e}", installed.display()));
        assert_eq!(
            actual, expected,
            "installed bytes for '{name}' must match shipped payload"
        );
    }
}

struct InstallFs {
    inner: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    cut: Option<&'static str>,
}

impl wefton_state_ports::filesystem::FilesystemPort for InstallFs {
    fn entry_stat_with_len(
        &self,
        path: &Path,
    ) -> Result<(wefton_state_ports::filesystem::EntryStat, u64), WeftonError> {
        self.inner.entry_stat_with_len(path)
    }
    fn credential_file_metadata(
        &self,
        path: &Path,
    ) -> Result<wefton_state_ports::filesystem::CredentialFileMetadata, WeftonError> {
        self.inner.credential_file_metadata(path)
    }
    fn entry_stat(
        &self,
        path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        self.inner.entry_stat(path)
    }

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        self.inner.real_path(path)
    }

    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        self.inner.readable_dir(path)
    }

    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        self.inner.checked_path(path, allow_missing)
    }

    fn acquire(
        &self,
        request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        if let Some(name) = self.cut
            && request.registered_source.ends_with(name)
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "interrupted installation".into(),
                details: BTreeMap::new(),
            });
        }
        self.inner.acquire(request)
    }

    fn allocate_disposable_copy(
        &self,
        source: &wefton_state_ports::filesystem::AcquisitionRequest,
        cwd: &Path,
        parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        self.inner.allocate_disposable_copy(source, cwd, parent)
    }
}

#[test]
fn pmg26_tier_restart() {
    for stop in ["wefton-leader", "wefton-handover"] {
        let root = tempfile::tempdir().unwrap();
        assert!(try_install(root.path(), Some(stop)).is_err());
        assert!(!root.path().join("member/skills/wefton").exists());
        let source = std::fs::read_dir(root.path().join("data/skill-source"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("wefton");
        assert!(source.join("SKILL.md").is_file());
        assert!(source.join(stop).is_dir());
        if stop == "wefton-handover" {
            assert!(source.join("wefton-leader/SKILL.md").is_file());
        } else {
            // The equivalent cut before creating the first directory.
            std::fs::remove_dir(source.join(stop)).unwrap();
        }
        let (_, target) = install_tiers(root.path());
        for (_, dest) in catalog_destinations() {
            assert_eq!(
                std::fs::read(target.join(&dest)).unwrap(),
                std::fs::read(assets_skills_dir().join(dest)).unwrap()
            );
        }
        // A completed install has no pending record. A later deletion
        // must be treated as damage, even with matching base bytes.
        let lost = source.join("wefton-dispatch");
        std::fs::remove_dir_all(target.join("wefton")).unwrap();
        std::fs::remove_dir_all(&lost).unwrap();
        assert!(try_install(root.path(), None).is_err());
        assert!(!lost.exists());
    }
}

#[test]
fn guide_map_completed_source_rejects_a_missing_reference() {
    let tmp = tempfile::tempdir().unwrap();
    let (data, target) = install_tiers(tmp.path());
    let version = std::fs::read_dir(data.join("skill-source"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lost = version.join("wefton/wefton-leader/references/docs.md");
    std::fs::remove_file(&lost).unwrap();
    std::fs::remove_dir_all(target.join("wefton")).unwrap();
    assert!(try_install(tmp.path(), None).is_err());
    assert!(!lost.exists());
}
