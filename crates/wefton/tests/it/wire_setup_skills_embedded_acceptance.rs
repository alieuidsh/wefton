//! ACCEPTANCE:

//! Versioned first-party skill install (`skills-copy` with no injected
//! source). This module is intentionally free of `cfg(target_os)` gating:
//! every test runs on Linux and on Windows through the same production
//! entry (`run_setup_operation`), so brief item D stays proven on both
//! hosts. The pre-existing `wire_setup_skills_acceptance` module keeps the
//! Linux-only WIRE-SETUP-SKILLS-L1 preflight tests unchanged.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_setup::operations::run_setup_operation;
use wefton_setup_rules::front_args::{SetupFront, SetupOperation};

fn fixture_root(label: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("wire embedded 技能 {label} "))
        .tempdir()
        .unwrap();
    println!("fixture root: {}", dir.path().display());
    dir
}

fn fixture_target(root: &Path, name: &str) -> PathBuf {
    let target = root.join(name).join("skills");
    std::fs::create_dir_all(&target).unwrap();
    target
}

fn real_state(root: &Path) -> wefton_storage::st_store::StorageStatePorts {
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    real_state_with_filesystem(root, Box::new(fs))
}

fn real_state_with_filesystem(
    root: &Path,
    fs: Box<dyn wefton_state_ports::filesystem::FilesystemPort>,
) -> wefton_storage::st_store::StorageStatePorts {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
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
    storage_state_ports(store, audit, fs, Box::new(credentials))
}

fn real_handles() -> (
    wefton_feature_ports::compose::ServiceGraph,
    Arc<wefton_feature_ports::compose::ServiceHandles>,
) {
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    (graph, handles)
}

struct FixtureWorkingDirectory(PathBuf);

impl FixtureWorkingDirectory {
    fn new(root: &Path) -> Self {
        Self(root.to_owned())
    }
}

impl wefton_execution_ports::clock::WorkingDirectoryPort for FixtureWorkingDirectory {
    fn working_directory(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.0.clone())
    }
}

fn real_operations(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    home: PathBuf,
    skills_override: Option<String>,
) -> wefton_setup::operations::SetupOperations {
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    wefton_setup::operations::setup_operations(state, handles.clone(), process).with_host_inputs(
        wefton_setup::operations::SetupHostInputs {
            clock: Arc::new(wefton_process::clock::NativeClock),
            working_directory: Arc::new(FixtureWorkingDirectory::new(&home)),
            home,
            skills_dir_override: skills_override,
            platform: if cfg!(windows) { "win32" } else { "linux" }.to_string(),
        },
    )
}

fn copy_args(
    target: &Path,
    confirmed: bool,
    overwrite: bool,
) -> wefton_setup_rules::front_args::SetupFrontArgs {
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
        overwrite,
        confirmed,
    }
}

fn field_text(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn is_unavailable(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(fields) if fields.get("available") == Some(&JsonValue::Bool(false)))
}

fn is_copied(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(fields) if fields.get("copied") == Some(&JsonValue::Bool(true)))
}

fn existing_dest(target: &Path, body: &[u8]) -> PathBuf {
    let dest = target.join("wefton");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("SKILL.md"), body).unwrap();
    dest
}

fn embedded_rig(
    label: &str,
) -> (
    tempfile::TempDir,
    PathBuf,
    PathBuf,
    wefton_setup::operations::SetupOperations,
    wefton_feature_ports::compose::ServiceGraph,
) {
    let tmp = fixture_root(label);
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = fixture_target(tmp.path(), "member");
    let state = Arc::new(real_state(&data));
    let (graph, handles) = real_handles();
    let ops = real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
    );
    (tmp, data, target, ops, graph)
}

fn only_skill_source_dir(data: &Path) -> PathBuf {
    let root = data.join("skill-source");
    let versions: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap_or_else(|_| panic!("the skill source root was materialized: {}", root.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        versions.len(),
        1,
        "one versioned source dir is kept: {versions:?}"
    );
    versions.into_iter().next().unwrap().join("wefton")
}

fn assert_no_stage_temps(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    let mut temps = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.map(|entry| entry.unwrap()) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if entry.file_name().to_string_lossy().starts_with(".wefton-") {
                temps.push(path);
            }
        }
    }
    assert!(temps.is_empty(), "no stage temp was left: {temps:?}");
}

fn only_version_without_skill(data: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(data.join("skill-source")) else {
        return true;
    };
    for entry in entries.map(|entry| entry.unwrap()) {
        if entry.path().join("wefton").join("SKILL.md").exists() {
            return false;
        }
    }
    true
}

#[test]
fn wire_embedded_copy_installs_versioned_skill() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-copy");
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    );
    assert!(result.is_ok(), "the embedded copy must succeed");
    let result = result.unwrap();
    assert!(is_copied(&result), "expected a copied outcome");
    let version =
        field_text(&result, "version_hash").expect("the outcome carries the version hash");
    assert!(!version.is_empty(), "the version hash is not empty");
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes();
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        expected,
        "the destination bytes equal the embedded asset"
    );
    let source_dir = only_skill_source_dir(&data);
    assert_eq!(
        source_dir.file_name().unwrap().to_string_lossy(),
        "wefton",
        "the source is the versioned wefton dir"
    );
    assert!(
        source_dir
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            == version,
        "the source dir is keyed by the version hash"
    );
    assert_eq!(
        field_text(&result, "source").unwrap(),
        source_dir.to_string_lossy(),
        "the outcome names the versioned source dir"
    );
    assert_eq!(
        std::fs::read(source_dir.join("SKILL.md")).unwrap(),
        expected,
        "the materialized source equals the embedded asset"
    );
    assert_no_stage_temps(&data.join("skill-source"));
}

#[test]
fn wire_embedded_second_run_reuses_source() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-rerun");
    let first = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .unwrap();
    assert!(is_copied(&first), "the first run copies");
    let source = field_text(&first, "source").unwrap();
    let version = field_text(&first, "version_hash").unwrap();
    let before = std::fs::read(Path::new(&source).join("SKILL.md")).unwrap();
    let second = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    );
    assert!(
        second.is_ok(),
        "the existing destination must not fail the run"
    );
    let second = second.unwrap();
    assert!(
        matches!(&second, JsonValue::Object(fields) if fields.get("confirmationRequired") == Some(&JsonValue::Bool(true))),
        "the second run refuses the existing destination"
    );
    assert_eq!(
        field_text(&second, "source").as_deref(),
        Some(source.as_str()),
        "the source dir is reused by hash"
    );
    assert_eq!(
        field_text(&second, "version_hash").as_deref(),
        Some(version.as_str()),
        "the version hash is stable"
    );
    assert_eq!(
        std::fs::read(Path::new(&source).join("SKILL.md")).unwrap(),
        before,
        "the source bytes are untouched"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
        "the destination bytes are unchanged"
    );
    assert_no_stage_temps(&data.join("skill-source"));
}

#[test]
fn wire_embedded_unconfirmed_writes_nothing() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-unconfirmed");
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, false, false),
        Some(&data),
    );
    assert!(result.is_ok(), "the unconfirmed run answers unavailable");
    assert!(
        is_unavailable(&result.unwrap()),
        "the unconfirmed run is unavailable"
    );
    assert!(
        !data.join("skill-source").exists(),
        "no source dir is materialized without confirmation"
    );
    assert!(!target.join("wefton").exists(), "the target is untouched");
}

#[test]
fn wire_embedded_nonmember_writes_nothing() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-nonmember");
    let outsider = fixture_target(_tmp.path(), "outsider");
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&outsider, true, false),
        Some(&data),
    );
    assert!(result.is_ok(), "the outsider run answers unavailable");
    assert!(
        is_unavailable(&result.unwrap()),
        "the outsider run is unavailable"
    );
    assert!(
        !data.join("skill-source").exists(),
        "no source dir is materialized for an outside target"
    );
    assert!(
        !outsider.join("wefton").exists(),
        "the outsider is untouched"
    );
    assert!(
        !target.join("wefton").exists(),
        "the member target is untouched"
    );
}

#[test]
fn wire_embedded_existing_destination_confirms() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-existing");
    existing_dest(&target, b"existing\n");
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    );
    assert!(
        result.is_ok(),
        "the existing destination must not fail the run"
    );
    let result = result.unwrap();
    assert!(
        matches!(&result, JsonValue::Object(fields) if fields.get("confirmationRequired") == Some(&JsonValue::Bool(true))),
        "the existing destination needs confirmation"
    );
    assert!(
        field_text(&result, "version_hash").is_some(),
        "the confirmation carries the version hash"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        b"existing\n",
        "the tree is unchanged"
    );
    assert_no_stage_temps(&data.join("skill-source"));
}

#[test]
fn wire_embedded_corrupt_tree_refuses_bilingual() {
    let tmp = fixture_root("embedded-corrupt");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let bad = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.replacen(
        "name: wefton",
        "name: bogus",
        1,
    );
    assert_ne!(bad, wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD);
    let error = wefton_setup::setup_skills::embedded::materialize_bytes(bad.as_bytes(), &data, &fs)
        .expect_err("the corrupt tree must refuse");
    assert_eq!(
        reason_of(&error),
        "setup_skill_source_invalid",
        "the refusal names the corrupt source"
    );
    assert!(
        error.message.contains("packaged skill source is invalid"),
        "english text names the cause: {}",
        error.message
    );
    assert!(
        error.message.contains("封裝的技能來源無效"),
        "zh-TW text names the cause: {}",
        error.message
    );
    assert!(
        !data.join("skill-source").exists() || only_version_without_skill(&data),
        "no usable source was published"
    );
    let empty = wefton_setup::setup_skills::embedded::materialize_bytes(&[], &data, &fs)
        .expect_err("empty bytes must refuse");
    assert_eq!(
        reason_of(&empty),
        "setup_skill_source_not_in_first_release",
        "the empty build keeps the first-release refusal"
    );
}

#[test]
fn wire_embedded_unwritable_data_dir_refuses_bilingual() {
    let tmp = fixture_root("embedded-unwritable");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let file_as_dir = data.join("not-a-dir");
    std::fs::write(&file_as_dir, b"blocking\n").unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let error = wefton_setup::setup_skills::embedded::materialize_bytes(
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
        &file_as_dir,
        &fs,
    )
    .expect_err("the unwritable data dir must refuse");
    assert_eq!(
        reason_of(&error),
        "setup_skill_data_dir_unwritable",
        "the refusal names the data dir"
    );
    assert!(
        error.message.contains("not writable"),
        "english text names the cause: {}",
        error.message
    );
    assert!(
        error.message.contains("無法寫入"),
        "zh-TW text names the cause: {}",
        error.message
    );
}

#[test]
fn wire_embedded_unwritable_data_dir_refuses_through_operation() {
    let tmp = fixture_root("embedded-unwritable-op");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = fixture_target(tmp.path(), "member");
    let file_as_dir = data.join("not-a-dir");
    std::fs::write(&file_as_dir, b"blocking\n").unwrap();
    let state = Arc::new(real_state(&data));
    let (graph, handles) = real_handles();
    let _graph = graph;
    let ops = real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
    );
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&file_as_dir),
    )
    .expect_err("the unwritable data dir must refuse through the operation");
    assert_eq!(
        reason_of(&error),
        "setup_skill_data_dir_unwritable",
        "the refusal names the data dir"
    );
    assert!(
        error.message.contains("not writable"),
        "english text names the cause: {}",
        error.message
    );
    assert!(
        error.message.contains("無法寫入"),
        "zh-TW text names the cause: {}",
        error.message
    );
    assert!(!target.join("wefton").exists(), "the target is untouched");
    assert!(
        !data.join("skill-source").exists(),
        "no source dir is materialized"
    );
}

fn assert_invalid_source_bilingual(error: &WeftonError) {
    assert_eq!(
        reason_of(error),
        "setup_skill_source_invalid",
        "the refusal names the damaged cached source"
    );
    assert!(
        error.message.contains("packaged skill source is invalid"),
        "english text names the cause: {}",
        error.message
    );
    assert!(
        error.message.contains("封裝的技能來源無效"),
        "zh-TW text names the cause: {}",
        error.message
    );
}

fn first_copy(
    data: &Path,
    target: &Path,
    ops: &wefton_setup::operations::SetupOperations,
) -> PathBuf {
    let result = run_setup_operation(
        ops,
        SetupOperation::SkillsCopy,
        &copy_args(target, true, false),
        Some(data),
    );
    assert!(result.is_ok(), "the first run copies");
    assert!(is_copied(&result.unwrap()), "the first run copies");
    let source_dir = only_skill_source_dir(data);
    std::fs::remove_dir_all(target.join("wefton")).unwrap();
    source_dir
}

#[test]
fn wire_embedded_extra_cached_file_refuses() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-extra");
    let source_dir = first_copy(&data, &target, &ops);
    let extra = source_dir.join("extra.md");
    std::fs::write(&extra, b"planted\n").unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("an extra cached file must refuse before anything is installed");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(&extra).unwrap(),
        b"planted\n",
        "the unexpected entry is refused, never installed or removed"
    );
    assert_eq!(
        std::fs::read(source_dir.join("SKILL.md")).unwrap(),
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
        "the cached skill bytes are untouched"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[test]
fn wire_embedded_damaged_cache_refuses_and_preserves() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-damaged");
    let source_dir = first_copy(&data, &target, &ops);
    std::fs::write(source_dir.join("SKILL.md"), b"damaged cache\n").unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a damaged cache must refuse instead of wiping the tree");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(source_dir.join("SKILL.md")).unwrap(),
        b"damaged cache\n",
        "the damaged cache is refused, never deleted or republished"
    );
    assert!(source_dir.exists(), "the cached tree is preserved");
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[cfg(unix)]
fn plant_symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn plant_symlink(target: &Path, link: &Path) {
    std::os::windows::fs::symlink_file(target, link).unwrap();
}

fn symlink_privilege_available() -> bool {
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(symlink_privilege_probe)
    }
}

#[cfg(windows)]
fn symlink_privilege_probe() -> bool {
    let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
    std::fs::create_dir(&base).expect("create symlink probe directory");
    std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
    std::fs::create_dir(base.join("target-dir")).expect("create symlink probe target directory");
    let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
        .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
    std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
    match result {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("unexpected symlink probe failure: {error}"),
    }
}

#[test]
fn wire_embedded_cached_symlink_refuses() {
    if !symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let (tmp, data, target, ops, _graph) = embedded_rig("embedded-symlink");
    let source_dir = first_copy(&data, &target, &ops);
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, b"outside\n").unwrap();
    let planted = source_dir.join("evil.md");
    plant_symlink(&outside, &planted);
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a cached symlink must refuse");
    assert_invalid_source_bilingual(&error);
    assert!(
        std::fs::symlink_metadata(&planted)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the planted link is refused, never followed or removed"
    );
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        b"outside\n",
        "the link target is untouched"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[test]
fn wire_embedded_cached_hardlink_refuses() {
    let (tmp, data, target, ops, _graph) = embedded_rig("embedded-hardlink");
    let source_dir = first_copy(&data, &target, &ops);
    let cached = source_dir.join("SKILL.md");
    let outside = tmp.path().join("outside-same.bin");
    std::fs::write(
        &outside,
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
    )
    .unwrap();
    std::fs::remove_file(&cached).unwrap();
    std::fs::hard_link(&outside, &cached).unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a multi-link cached skill must refuse");
    assert_invalid_source_bilingual(&error);
    assert!(
        cached.exists(),
        "the cached entry is refused, never removed"
    );
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
        "the other link is untouched"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[test]
fn wire_embedded_foreign_stage_refuses() {
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-stage");
    let source_dir = first_copy(&data, &target, &ops);
    let stage = source_dir.join(".wefton-skill-source.tmp");
    std::fs::write(&stage, b"foreign stage\n").unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a foreign stage file must refuse");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(&stage).unwrap(),
        b"foreign stage\n",
        "foreign stage content is refused, never swept"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

/// Forged ownership-marker bytes in the previous round's in-stage format
/// (magic line, version-hash line, token line). Nothing found in the stage
/// area is ever trusted as proof of ownership, so a marker in this format
/// is just a foreign file: the sweep must keep it and the run must refuse.
fn sim_owned_marker(version: &str) -> Vec<u8> {
    format!("wefton-skill-source-owner v1\n{version}\nsim-owned-token\n").into_bytes()
}

fn cached_version(source_dir: &Path) -> String {
    source_dir
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// State dir holding the publish ownership records
/// (`<version>/.publish-state`), beside the skill dir.
fn state_dir(source_dir: &Path) -> PathBuf {
    source_dir.parent().unwrap().join(".publish-state")
}

/// Plant a completed stage ownership record for `stage_path` in the format
/// `publish` writes (see `crates/setup/src/setup_skills/embedded.rs`:
/// magic, version hash, device, inode, size, mtime secs, mtime nanos), with
/// the identity read back through the same filesystem port production uses.
/// Returns the record bytes written. On Unix the record is made owner-only,
/// which the sweep verifies before trusting it.
fn plant_record(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    state: &Path,
    stage_name: &str,
    stage_path: &Path,
    version: &str,
) -> Vec<u8> {
    assert!(state.is_dir(), "the publish state dir exists");
    let pin = fs.checked_path(stage_path, false).unwrap();
    let identity = pin.identity().unwrap();
    pin.close().unwrap();
    let (stat, len) = fs.entry_stat_with_len(stage_path).unwrap();
    assert_eq!(stat.link_count, 1, "the planted stage is single-link");
    let modified = stat.modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    let bytes = format!(
        "wefton-skill-stage-record v1\n{version}\n{}\n{}\n{}\n{}\n{}\n",
        identity.device,
        identity.inode,
        len,
        modified.as_secs(),
        modified.subsec_nanos()
    )
    .into_bytes();
    let record = state.join(stage_name);
    std::fs::write(&record, &bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    bytes
}

#[test]
fn wire_embedded_stale_stage_recovers() {
    // An interrupted publish's leftover — a stage entry recorded by an
    // earlier run whose file identity still matches its record — is swept
    // and the run succeeds. A second leftover at the previous fixed stage
    // name with its own matching record is swept the same way.
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-recover");
    let source_dir = first_copy(&data, &target, &ops);
    let version = cached_version(&source_dir);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD
        .as_bytes()
        .to_vec();
    let stage_name = ".wefton-skill-source.sim-stale-run.tmp";
    let stage = source_dir.join(stage_name);
    std::fs::write(&stage, &expected).unwrap();
    let state = state_dir(&source_dir);
    plant_record(&fs, &state, stage_name, &stage, &version);
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    );
    assert!(result.is_ok(), "a recorded stale stage is swept");
    assert!(
        is_copied(&result.unwrap()),
        "the run copies after the sweep"
    );
    assert!(!stage.exists(), "the stale stage is gone");
    assert!(
        !state.join(stage_name).exists(),
        "the ownership record is gone"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        expected,
        "the destination bytes equal the embedded asset"
    );
    assert_no_stage_temps(&data.join("skill-source"));
    // The previous fixed stage name with a matching record is owned too.
    std::fs::remove_dir_all(target.join("wefton")).unwrap();
    let legacy_name = ".wefton-skill-source.tmp";
    let legacy = source_dir.join(legacy_name);
    std::fs::write(&legacy, &expected).unwrap();
    plant_record(&fs, &state, legacy_name, &legacy, &version);
    let rerun = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    );
    assert!(rerun.is_ok(), "a recorded legacy stage is swept");
    assert!(is_copied(&rerun.unwrap()), "the rerun copies");
    assert!(!legacy.exists(), "the legacy stage is gone");
    assert!(
        !state.join(legacy_name).exists(),
        "the legacy record is gone"
    );
    assert_no_stage_temps(&data.join("skill-source"));
}

#[test]
fn wire_embedded_foreign_stage_matching_bytes_preserved() {
    // A foreign file at the stage name holding the embedded skill's exact
    // bytes — but no ownership record from this publish mechanism — is
    // preserved and reported, never swept.
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-foreign-bytes");
    let source_dir = first_copy(&data, &target, &ops);
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD
        .as_bytes()
        .to_vec();
    let stage = source_dir.join(".wefton-skill-source.tmp");
    std::fs::write(&stage, &expected).unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a foreign stage file with matching bytes must refuse instead of being swept");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(&stage).unwrap(),
        expected,
        "the foreign stage file is preserved, never swept"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[test]
fn wire_embedded_forged_marker_stage_preserved() {
    // A foreign stage file with the embedded bytes plus a marker in the old
    // in-stage format proves nothing: nothing found in the stage area is
    // ever trusted as proof of ownership. Both files are preserved and the
    // run refuses with the invalid-source reason.
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-forged");
    let source_dir = first_copy(&data, &target, &ops);
    let version = cached_version(&source_dir);
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD
        .as_bytes()
        .to_vec();
    let stage = source_dir.join(".wefton-skill-source.tmp");
    std::fs::write(&stage, &expected).unwrap();
    let marker = source_dir.join(".wefton-skill-source.tmp.owner");
    let marker_bytes = sim_owned_marker(&version);
    std::fs::write(&marker, &marker_bytes).unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a foreign stage file with a forged marker must refuse instead of being swept");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(&stage).unwrap(),
        expected,
        "the foreign stage file is preserved, never swept"
    );
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        marker_bytes,
        "the forged marker is preserved, never trusted or swept"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

#[test]
fn wire_embedded_changed_identity_preserved() {
    // A recorded stage entry whose file identity changed after the record
    // was written is not proven ours: it is kept and the run refuses with
    // the invalid-source reason, and the record itself is left alone.
    let (_tmp, data, target, ops, _graph) = embedded_rig("embedded-changed");
    let source_dir = first_copy(&data, &target, &ops);
    let version = cached_version(&source_dir);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let stage_name = ".wefton-skill-source.sim-changed-run.tmp";
    let stage = source_dir.join(stage_name);
    std::fs::write(
        &stage,
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
    )
    .unwrap();
    let state = state_dir(&source_dir);
    let record_bytes = plant_record(&fs, &state, stage_name, &stage, &version);
    std::fs::write(&stage, b"replaced stage content\n").unwrap();
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a recorded stage entry whose identity changed must refuse instead of being swept");
    assert_invalid_source_bilingual(&error);
    assert_eq!(
        std::fs::read(&stage).unwrap(),
        b"replaced stage content\n",
        "the changed stage file is preserved, never swept"
    );
    assert_eq!(
        std::fs::read(state.join(stage_name)).unwrap(),
        record_bytes,
        "the mismatched record is left alone"
    );
    assert!(
        !target.join("wefton").exists(),
        "nothing is installed after the refusal"
    );
}

/// Filesystem port that delegates to the real host adapter except that every
/// boundary acquired for `data_dir` fails private-directory creation while
/// ordinary creation still succeeds, proving the fail-closed path takes no
/// fallback.
struct FailPrivatePort {
    inner: Box<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: PathBuf,
}

struct FailPrivateBoundary {
    inner: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
}

fn private_creation_failed() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "owner-only directories need handle-based chmod, which this platform lacks"
            .to_string(),
        details: Default::default(),
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for FailPrivatePort {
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
        let boundary = self.inner.acquire(request)?;
        if request.registered_source == self.data_dir {
            Ok(Box::new(FailPrivateBoundary { inner: boundary }))
        } else {
            Ok(boundary)
        }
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

impl wefton_state_ports::filesystem::FilesystemBoundary for FailPrivateBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.inner.identity()
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.inner.validate_for_launch()
    }

    fn lease(
        &self,
        relative: &Path,
        options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        self.inner.lease(relative, options)
    }

    fn stat(
        &self,
        relative: &Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        self.inner.stat(relative)
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.inner.list(relative)
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        self.inner.read(relative)
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.inner.create_file(relative, bytes, permissions)
    }

    fn create_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.inner.create_directory(relative)
    }

    fn create_private_directory(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(private_creation_failed())
    }

    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        self.inner.read_link(relative)
    }

    fn create_symlink(
        &self,
        relative: &Path,
        target: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        self.inner.create_symlink(relative, target, directory)
    }

    fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
        self.inner.remove_link(relative)
    }

    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        self.inner.remove_tree(relative)
    }

    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
        ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        self.inner.acquire_owned(relative, expected, ownership_ref)
    }

    fn new_child_destination(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        self.inner.new_child_destination(relative)
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.inner.close()
    }
}

#[test]
fn wire_embedded_private_dir_failure_refuses_through_operation() {
    let tmp = fixture_root("embedded-private-fail");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = fixture_target(tmp.path(), "member");
    let real_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let state = Arc::new(real_state_with_filesystem(
        &data,
        Box::new(FailPrivatePort {
            inner: Box::new(real_fs),
            data_dir: data.clone(),
        }),
    ));
    let (graph, handles) = real_handles();
    let _graph = graph;
    let ops = real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
    );
    let error = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &copy_args(&target, true, false),
        Some(&data),
    )
    .expect_err("a private-directory failure must refuse with no fallback");
    assert_eq!(
        reason_of(&error),
        "setup_skill_private_dir_unavailable",
        "the refusal names the privacy failure"
    );
    assert!(
        error.message.contains("cannot create a private directory"),
        "english text names the cause: {}",
        error.message
    );
    assert!(
        error.message.contains("無法建立專用目錄"),
        "zh-TW text names the cause: {}",
        error.message
    );
    assert!(
        !data.join("skill-source").exists(),
        "no fallback directory is created"
    );
    assert!(!target.join("wefton").exists(), "the target is untouched");
}
