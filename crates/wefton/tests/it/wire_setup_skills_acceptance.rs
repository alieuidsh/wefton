//! ACCEPTANCE:
#![cfg(target_os = "linux")]

pub(super) mod wire_setup_skills_support;
use wire_setup_skills_support as harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_setup::operations::run_setup_operation;
use wefton_setup_rules::front_args::SetupOperation;
use wefton_state_ports::filesystem::FilesystemPort;

struct Rig {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    home: PathBuf,
    source: PathBuf,
    target: PathBuf,
    shared: Arc<Mutex<harness::Shared>>,
    state: Arc<harness::DecoratedState>,
    ops: wefton_setup::operations::SetupOperations,
    graph: wefton_feature_ports::compose::ServiceGraph,
}

fn rig_with(
    label: &str,
    fails: Vec<harness::FailRule>,
    hook: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Rig {
    let tmp = harness::fixture_root(label);
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    harness::sandbox_done(&data);
    let home = harness::fixture_home(tmp.path());
    let source = harness::fixture_source(tmp.path());
    let target = harness::fixture_target(tmp.path(), "member");
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails,
        before_publish: hook,
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared.clone()));
    let (graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state.clone() as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        home.clone(),
        Some(target.to_string_lossy().into_owned()),
        Some(source.clone()),
    );
    Rig {
        _tmp: tmp,
        data,
        home,
        source,
        target,
        shared,
        state,
        ops,
        graph,
    }
}

fn rig(label: &str) -> Rig {
    rig_with(label, Vec::new(), None)
}

#[test]
fn child_runner() {
    let scenario = std::env::var("WIRE_SETUP_SKILLS_CHILD").unwrap_or_default();
    if scenario.is_empty() {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let data = PathBuf::from(std::env::var("WIRE_DATA_DIR").unwrap());
    let target = PathBuf::from(std::env::var("WIRE_TARGET").unwrap());
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data,
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let mut argv = vec!["setup".to_string()];
    match scenario.as_str() {
        "installed_operation" | "composer_refusal" => argv.extend([
            "--operation=skills-copy".into(),
            "--target".into(),
            target.to_string_lossy().into_owned(),
            "--confirmed".into(),
        ]),
        "skills_list" => argv.push("--operation=skills".into()),
        "operation_name" => argv.push(format!("--operation={}", target.display())),
        "operation_flag" => {
            argv.extend([
                "--operation=skills".into(),
                format!("--{}", target.display()),
            ]);
        }
        _ => panic!("unknown child scenario"),
    }
    let handlers = wefton::n01_commands::handlers();
    let (_, handler) = handlers
        .into_iter()
        .find(|(name, _)| *name == "setup")
        .expect("the setup handler is registered");
    let mut out = Vec::new();
    match handler(&argv, &context, &mut out) {
        Ok(exit) => println!(
            "CHILD outcome=ok exit={exit:?} stdout={}",
            String::from_utf8_lossy(&out)
        ),
        Err(error) => println!(
            "CHILD outcome=err reason={} message={} stdout={}",
            harness::reason_of(&error),
            error.message,
            String::from_utf8_lossy(&out)
        ),
    }
}

#[test]
fn wire_installed_operation_reaches_owner() {
    let tmp = harness::fixture_root("installed-owner");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = harness::fixture_target(tmp.path(), "member");
    harness::sandbox_done(&data);
    let override_dir = target.to_string_lossy().into_owned();
    let out = harness::spawn_child(
        "installed_operation",
        &data,
        &target,
        &[("WEFTON_SKILLS_DIR", override_dir.as_str())],
    );
    assert!(
        out.contains("\"copied\":true"),
        "the installed operation must copy the first-party skill, got: {out}"
    );
    assert!(
        out.contains("\"version_hash\":\""),
        "the outcome carries the version hash, got: {out}"
    );
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes();
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        expected,
        "the destination bytes equal the embedded asset"
    );
    let source_dir = only_skill_source_dir(&data);
    assert_eq!(
        std::fs::read(source_dir.join("SKILL.md")).unwrap(),
        expected,
        "the materialized source equals the embedded asset"
    );
    assert!(
        out.contains(&format!("\"source\":\"{}", source_dir.display())),
        "the outcome names the versioned source dir, got: {out}"
    );
    assert_no_stage_temps(&data.join("skill-source"));
    assert!(
        !data.join("context.json").exists(),
        "the context was mutated"
    );
    assert!(!data.join("projects").exists(), "a project was mutated");
    assert_eq!(
        std::fs::read(data.join("sandbox.json")).unwrap(),
        br#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        "the sandbox record changed"
    );
}

#[test]
fn wire_composer_binds_source_refusal() {
    let tmp = harness::fixture_root("composer-refusal");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let home = harness::fixture_home(tmp.path());
    let target = home.join(".claude").join("skills");
    harness::sandbox_done(&data);
    let home_text = home.to_string_lossy().into_owned();
    let out = harness::spawn_child(
        "composer_refusal",
        &data,
        &target,
        &[("HOME", home_text.as_str())],
    );
    assert!(
        out.contains("\"copied\":true"),
        "the composer-bound operation must copy the first-party skill, got: {out}"
    );
    assert!(
        out.contains("\"version_hash\":\""),
        "the outcome carries the version hash, got: {out}"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes(),
        "the destination bytes equal the embedded asset"
    );
    assert_no_stage_temps(&data.join("skill-source"));
    assert!(
        !data.join("context.json").exists(),
        "the context was mutated"
    );
}

#[test]
fn wire_operation_calls_copy() {
    let rig = rig("operation-copy");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    let result = result.unwrap();
    assert!(harness::is_copied(&result), "expected a copied outcome");
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap(),
        b"# Wefton skill\n",
        "the destination bytes must equal the source"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("rules").join("a.md")).unwrap(),
        b"rule a\n",
        "nested bytes must equal the source"
    );
}

fn data_boundary(data: &Path) -> Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let pinned = fs.checked_path(data, false).unwrap();
    pinned.check().unwrap();
    pinned.check_parents().unwrap();
    let identity = pinned.identity().unwrap();
    assert_eq!(identity.kind, EntryKind::Directory);
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: data.to_path_buf(),
            authorized_identity: identity,
        })
        .unwrap();
    pinned.close().unwrap();
    Arc::from(boundary)
}

macro_rules! machine_call {
    ($rig:expr, $input:expr) => {{
        let fronts = machine_fronts($rig);
        let mut machine_lines = Vec::new();
        let result = wefton_setup::front::route_machine_front(
            &fronts,
            &harness::machine_args(),
            &[],
            &harness::package(),
            $input,
            &mut |line: &str| machine_lines.push(line.to_string()),
        );
        (result, machine_lines.join("\n"))
    }};
}

fn machine_fronts(rig: &Rig) -> wefton_setup::front::SetupFronts {
    use wefton_setup::front::n01_front::boundary_setup_writer;
    let state = rig.state.clone() as Arc<dyn wefton_state_ports::store::StatePorts>;
    let writer = boundary_setup_writer(
        rig.data.clone(),
        data_boundary(&rig.data),
        Some(Arc::new(harness::FixtureSandboxOwner)),
    )
    .unwrap();
    wefton_setup::front::setup_fronts(state, Arc::new(rig.ops.clone()), "test".to_string())
        .with_installed_command(std::env::current_exe().unwrap())
        .with_commit_writer(Arc::new(writer))
}

fn machine_input(
    rig: &Rig,
    target: Option<&str>,
    confirmed: bool,
    overwrite: bool,
) -> wefton_setup_rules::engine::SetupEvaluationInput {
    let mut answers = BTreeMap::new();
    answers.insert("useDefaults".to_string(), JsonValue::Bool(true));
    answers.insert("environmentReady".to_string(), JsonValue::Bool(true));
    answers.insert("loginRuntimes".to_string(), JsonValue::Array(Vec::new()));
    answers.insert("confirm".to_string(), JsonValue::Bool(true));
    answers.insert(
        "dataDir".to_string(),
        JsonValue::String(rig.data.to_string_lossy().into_owned()),
    );
    answers.insert(
        "runtime".to_string(),
        JsonValue::String("codex".to_string()),
    );
    answers.insert(
        "variant".to_string(),
        JsonValue::String("plain".to_string()),
    );
    if let Some(target) = target {
        answers.insert(
            "skillsTarget".to_string(),
            JsonValue::String(target.to_string()),
        );
    }
    answers.insert("skillsConfirmed".to_string(), JsonValue::Bool(confirmed));
    answers.insert("skillsOverwrite".to_string(), JsonValue::Bool(overwrite));
    wefton_setup_rules::engine::SetupEvaluationInput {
        answers: JsonValue::Object(answers),
        defaults: wefton_setup_rules::engine::setup_defaults(&rig.data, None),
        signed_in_runtimes: vec!["codex".to_string()],
        offered_runtimes: vec!["codex".to_string()],
        meaning_machine: None,
    }
}

#[test]
fn wire_machine_answers_copy_before_commit() {
    let rig = rig("machine-commit");
    harness::fixture_sandbox_box(&rig.data);
    let target = rig.target.to_string_lossy().into_owned();
    let input = machine_input(&rig, Some(target.as_str()), true, false);
    let (result, lines) = machine_call!(&rig, &input);
    assert!(result.is_ok(), "the commit must succeed: {lines}");
    assert!(
        matches!(result.unwrap(), wefton_setup::front::SetupExitCode::Done),
        "expected a done exit: {lines}"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap_or_default(),
        b"# Wefton skill\n",
        "copied bytes must exist after the machine copy"
    );
    assert!(
        rig.data.join("context.json").is_file(),
        "context committed: {lines}"
    );
}

#[test]
fn wire_machine_copy_refusal_blocks_commit() {
    let rig = rig("machine-refusal");
    harness::fixture_sandbox_box(&rig.data);
    harness::existing_dest(&rig.target, b"existing\n");
    let target = rig.target.to_string_lossy().into_owned();
    let input = machine_input(&rig, Some(target.as_str()), true, true);
    let (result, lines) = machine_call!(&rig, &input);
    assert!(
        result.is_err(),
        "the refusal must block the commit: {lines}"
    );
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "expected the overwrite refusal: {lines}"
    );
    assert!(
        !rig.data.join("context.json").exists(),
        "no commit: {lines}"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap(),
        b"existing\n",
        "the destination is unchanged"
    );
}

#[test]
fn wire_machine_skip_is_read_only() {
    let rig = rig("machine-skip");
    harness::fixture_sandbox_box(&rig.data);
    let input = machine_input(&rig, Some("skip"), true, false);
    let (result, lines) = machine_call!(&rig, &input);
    assert!(result.is_ok(), "skip must commit: {lines}");
    assert!(
        matches!(result.unwrap(), wefton_setup::front::SetupExitCode::Done),
        "expected a done exit: {lines}"
    );
    assert!(
        rig.data.join("context.json").is_file(),
        "context committed: {lines}"
    );
    assert!(
        !rig.target.join("wefton").exists(),
        "no skill target was mutated"
    );
}

#[test]
fn wire_copy_unavailable_inputs() {
    let rig = rig("unavailable-inputs");
    let outsider = harness::fixture_target(rig._tmp.path(), "outsider");
    let secret = rig._tmp.path().join("sk-secretvalue1");
    std::fs::create_dir_all(&secret).unwrap();
    let unconfirmed = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, false, false),
        None,
    );
    assert!(
        unconfirmed.is_ok(),
        "the unconfirmed case must answer unavailable"
    );
    assert!(
        harness::is_unavailable(&unconfirmed.unwrap()),
        "the unconfirmed case must be unavailable"
    );
    std::fs::remove_dir_all(&rig.target).unwrap();
    let missing = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(missing.is_ok(), "the missing case must answer unavailable");
    assert!(
        harness::is_unavailable(&missing.unwrap()),
        "the missing case must be unavailable"
    );
    let nonmember = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&outsider, true, false),
        None,
    );
    assert!(
        nonmember.is_ok(),
        "the nonmember case must answer unavailable"
    );
    assert!(
        harness::is_unavailable(&nonmember.unwrap()),
        "the nonmember case must be unavailable"
    );
    let guarded = harness::copy_args(&secret, true, false);
    let guarded = run_setup_operation(&rig.ops, SetupOperation::SkillsCopy, &guarded, None);
    assert!(guarded.is_ok(), "the secret case must answer unavailable");
    assert!(
        harness::is_unavailable(&guarded.unwrap()),
        "the secret case must be unavailable"
    );
    assert!(
        !rig.target.join("wefton").exists(),
        "the target is untouched"
    );
    assert!(
        !outsider.join("wefton").exists(),
        "the outsider is untouched"
    );
}

#[test]
fn wire_copy_source_unavailable() {
    let tmp = harness::fixture_root("source-unavailable");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = harness::fixture_target(tmp.path(), "member");
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails: Vec::new(),
        before_publish: None,
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared));
    let (_graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
        None,
    );
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&target, true, false),
        None,
    );
    assert!(result.is_err(), "the absent source must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_source_not_in_first_release",
        "expected the typed source refusal"
    );
    assert!(!target.join("wefton").exists(), "nothing was mutated");

    let unconfirmed = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&target, false, false),
        None,
    );
    assert!(
        unconfirmed.is_ok(),
        "the unconfirmed sourceless case must answer unavailable"
    );
    assert!(
        harness::is_unavailable(&unconfirmed.unwrap()),
        "the unconfirmed sourceless case must be unavailable"
    );
    let outsider = harness::fixture_target(tmp.path(), "outsider");
    let nonmember = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&outsider, true, false),
        None,
    );
    assert!(
        nonmember.is_ok(),
        "the nonmember sourceless case must answer unavailable"
    );
    assert!(
        harness::is_unavailable(&nonmember.unwrap()),
        "the nonmember sourceless case must be unavailable"
    );
    assert!(!target.join("wefton").exists(), "nothing was mutated");
    assert!(
        !outsider.join("wefton").exists(),
        "the outsider was not mutated"
    );
}

#[test]
fn wire_copy_confirmation_required() {
    let rig = rig("confirmation-required");
    harness::existing_dest(&rig.target, b"existing\n");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "confirmation must not refuse");
    let result = result.unwrap();
    assert!(
        matches!(&result, JsonValue::Object(fields) if fields.get("confirmationRequired") == Some(&JsonValue::Bool(true))),
        "expected confirmationRequired"
    );
    assert!(matches!(&result, JsonValue::Object(fields)
        if fields.get("copied") == Some(&JsonValue::Bool(false))
        && fields.get("overwriteAvailable") == Some(&JsonValue::Bool(false))));
    assert!(
        harness::field_text(&result, "message")
            .unwrap()
            .contains("cannot overwrite")
    );
    assert!(
        harness::field_text(&result, "messageZh")
            .unwrap()
            .contains("不支援覆寫")
    );
    assert_eq!(
        harness::field_text(&result, "destination").unwrap(),
        rig.target.join("wefton").to_string_lossy(),
        "the destination is reported"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap(),
        b"existing\n",
        "the tree is unchanged"
    );
    let temps: Vec<_> = std::fs::read_dir(rig.target.join("wefton"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".wefton-"))
        .collect();
    assert!(temps.is_empty(), "no temporary was staged");
}

#[test]
fn wire_copy_overwrite_refused() {
    let rig = rig("overwrite-refused");
    harness::existing_dest(&rig.target, b"existing\n");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, true),
        None,
    );
    assert!(result.is_err(), "overwrite must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "expected the typed overwrite refusal"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap(),
        b"existing\n",
        "existing bytes are unchanged"
    );
}

fn poisoned_rig(label: &str, poison: fn(&Rig, &Path)) -> (Rig, tempfile::TempDir, PathBuf) {
    let outside = harness::fixture_root("unsafe-outside");
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, b"outside\n").unwrap();
    let outside_dir = outside.path().join("outside-dir");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let rig = rig(label);
    poison(&rig, outside.path());
    (rig, outside, outside_file)
}

#[test]
fn wire_copy_unsafe_entries() {
    fn link(rig: &Rig, outside: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("outside.txt"), rig.source.join("link.md"))
            .unwrap();
    }
    fn hardlink(rig: &Rig, _: &Path) {
        std::fs::write(rig.source.join("hard-a.md"), b"hard\n").unwrap();
        std::fs::hard_link(rig.source.join("hard-a.md"), rig.source.join("hard-b.md")).unwrap();
    }
    fn special(rig: &Rig, _: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(rig.source.join("pipe"))
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "the fifo fixture exists");
    }
    fn subdir_link(rig: &Rig, outside: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("outside-dir"), rig.source.join("sub")).unwrap();
    }
    fn dest_link(rig: &Rig, outside: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("outside-dir"), rig.target.join("wefton")).unwrap();
    }
    for (label, poison) in [
        ("unsafe-link", link as fn(&Rig, &Path)),
        ("unsafe-hardlink", hardlink as fn(&Rig, &Path)),
        ("unsafe-special", special as fn(&Rig, &Path)),
        ("unsafe-subdir-link", subdir_link as fn(&Rig, &Path)),
        ("unsafe-dest-link", dest_link as fn(&Rig, &Path)),
    ] {
        let (rig, _outside, outside_file) = poisoned_rig(label, poison);
        let result = run_setup_operation(
            &rig.ops,
            SetupOperation::SkillsCopy,
            &harness::copy_args(&rig.target, true, false),
            None,
        );
        assert!(result.is_err(), "the unsafe case must refuse");
        assert_eq!(
            result.unwrap_err().code,
            ErrorCode::Forbidden,
            "typed safety refusal"
        );
        assert_eq!(
            std::fs::read(&outside_file).unwrap(),
            b"outside\n",
            "the outside sentinel is unchanged"
        );
        assert!(
            !rig.target.join("wefton").join("SKILL.md").exists(),
            "nothing was published"
        );
    }
    let outside = harness::fixture_root("unsafe-ancestor-outside");
    let real = outside.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let sentinel = outside.path().join("sentinel.txt");
    std::fs::write(&sentinel, b"sentinel\n").unwrap();
    let tmp = harness::fixture_root("unsafe-ancestor");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let source = harness::fixture_source(tmp.path());
    let linked = tmp.path().join("linked-skills");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails: Vec::new(),
        before_publish: None,
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared));
    let (_graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(linked.to_string_lossy().into_owned()),
        Some(source),
    );
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&linked, true, false),
        None,
    );
    assert!(result.is_err(), "a linked target must refuse");
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"sentinel\n");
}

#[test]
fn wire_copy_validates_before_effects() {
    let rig = rig("validates-first");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    let shared = rig.shared.lock().unwrap();
    assert!(!shared.records.is_empty(), "calls were recorded");
    let first_mutation = shared
        .records
        .iter()
        .position(|record| {
            record.method == "create_directory"
                || record.method == "create_file"
                || record.method == "rename"
        })
        .expect("the copy publishes");
    let lists: Vec<_> = shared
        .records
        .iter()
        .enumerate()
        .filter(|(_, record)| record.method == "list")
        .map(|(index, _)| index)
        .collect();
    assert!(!lists.is_empty(), "source enumeration was observed");
    assert!(
        lists.iter().all(|index| *index < first_mutation),
        "validation precedes the first effect"
    );
}

#[test]
fn wire_copy_creates_checked_directories() {
    let rig = rig("creates-dirs");
    assert!(
        !rig.target.join("wefton").exists(),
        "the destination starts absent"
    );
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    assert!(
        harness::is_copied(&result.unwrap()),
        "expected a copied outcome"
    );
    assert!(
        rig.target.join("wefton").join("rules").is_dir(),
        "missing directories were created"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("rules").join("b.md")).unwrap(),
        b"rule b\n",
        "nested bytes match the source"
    );
}

#[test]
fn wire_copy_reuses_safe_directories() {
    let rig = rig("reuses-dirs");
    std::fs::create_dir_all(rig.target.join("keep")).unwrap();
    std::fs::write(rig.target.join("keep").join("note.txt"), b"keep\n").unwrap();
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    assert!(
        harness::is_copied(&result.unwrap()),
        "expected a copied outcome"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("rules").join("a.md")).unwrap(),
        b"rule a\n",
        "the first nested file published"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("rules").join("b.md")).unwrap(),
        b"rule b\n",
        "the second nested file reused the directory"
    );
    assert_eq!(
        std::fs::read(rig.target.join("keep").join("note.txt")).unwrap(),
        b"keep\n",
        "unrelated content is preserved"
    );
}

#[test]
fn wire_copy_read_or_directory_failure() {
    for (name, method, marker) in [
        ("acquire", "acquire", ""),
        ("create-directory", "create_directory", "wefton"),
        ("list", "list", ""),
        ("read", "read", "SKILL.md"),
    ] {
        let rig = rig_with(
            &format!("read-failure-{name}"),
            vec![harness::fail_rule(
                method,
                marker,
                ErrorCode::IoError,
                &format!("injected_{name}"),
            )],
            None,
        );
        std::fs::write(rig.target.join("sentinel.txt"), b"sentinel\n").unwrap();
        let result = run_setup_operation(
            &rig.ops,
            SetupOperation::SkillsCopy,
            &harness::copy_args(&rig.target, true, false),
            None,
        );
        assert!(result.is_err(), "case {name} must fail");
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError, "case {name} keeps its code");
        assert_eq!(
            harness::reason_of(&error),
            format!("injected_{name}"),
            "case {name} keeps its typed failure"
        );
        assert_eq!(
            std::fs::read(rig.target.join("sentinel.txt")).unwrap(),
            b"sentinel\n",
            "case {name} preserves the sentinel"
        );
        assert!(
            !rig.target.join("wefton").join("SKILL.md").exists(),
            "case {name} publishes nothing"
        );
    }
}

#[test]
fn wire_copy_stages_complete_file() {
    let rig = rig("stages-file");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    let shared = rig.shared.lock().unwrap();
    let staged = shared
        .records
        .iter()
        .find(|record| record.method == "create_file" && record.path.contains(".wefton-setup-"));
    assert!(staged.is_some(), "a complete temporary file was staged");
    assert_eq!(
        staged.unwrap().bytes,
        b"# Wefton skill\n",
        "the staged bytes are complete"
    );
    let staged_at = shared
        .records
        .iter()
        .position(|record| record.method == "create_file" && record.path.contains(".wefton-setup-"))
        .unwrap();
    let renamed_at = shared
        .records
        .iter()
        .position(|record| record.method == "rename")
        .expect("the file was published");
    assert!(staged_at < renamed_at, "staging precedes publication");
}

#[test]
fn wire_copy_stage_failure() {
    let rig = rig_with(
        "stage-failure",
        vec![harness::fail_rule(
            "create_file",
            ".wefton",
            ErrorCode::IoError,
            "injected_stage",
        )],
        None,
    );
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_err(), "staging must fail");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "injected_stage",
        "the injected failure is exact"
    );
    assert!(
        !rig.target.join("wefton").join("SKILL.md").exists(),
        "no final file"
    );
}

#[test]
fn wire_copy_publishes_absent_file() {
    let rig = rig("publishes-file");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    assert!(
        harness::is_copied(&result.unwrap()),
        "expected a copied outcome"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("SKILL.md")).unwrap_or_default(),
        b"# Wefton skill\n",
        "copied bytes exist at the final name"
    );
    assert_eq!(
        std::fs::read(rig.target.join("wefton").join("rules").join("a.md")).unwrap_or_default(),
        b"rule a\n",
        "nested bytes exist at the final name"
    );
}

#[test]
fn wire_copy_precommit_race() {
    let tmp = harness::fixture_root("precommit-dest");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let source = harness::fixture_source(tmp.path());
    let target = harness::fixture_target(tmp.path(), "member");
    std::fs::write(target.join("sentinel.txt"), b"sentinel\n").unwrap();
    let final_name = target.join("wefton").join("SKILL.md");
    let hook = {
        let final_name = final_name.clone();
        Arc::new(move || {
            std::fs::create_dir_all(final_name.parent().unwrap()).unwrap();
            std::fs::write(&final_name, b"competing\n").unwrap();
        })
    };
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails: Vec::new(),
        before_publish: Some(hook),
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared));
    let (_graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
        Some(source),
    );
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&target, true, false),
        None,
    );
    assert!(result.is_err(), "the appeared destination must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_precommit_changed",
        "the race refusal is typed"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        b"competing\n",
        "the competing entry is preserved"
    );
    assert_eq!(
        std::fs::read(target.join("sentinel.txt")).unwrap(),
        b"sentinel\n",
        "the outside sentinel is unchanged"
    );
    let swapped = rig_with("precommit-source", Vec::new(), None);
    swapped.shared.lock().unwrap().stat_swaps.push((
        "SKILL.md".to_string(),
        wefton_state_ports::filesystem::EntryIdentity {
            device: 999999,
            inode: 999999,
            birth_time: std::time::UNIX_EPOCH,
            kind: wefton_state_ports::filesystem::EntryKind::File,
        },
    ));
    let swapped_result = run_setup_operation(
        &swapped.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&swapped.target, true, false),
        None,
    );
    assert!(swapped_result.is_err(), "the changed source must refuse");
    assert!(
        !swapped.target.join("wefton").join("SKILL.md").exists(),
        "nothing was published"
    );
}

#[test]
fn wire_copy_rename_failure_cleanup() {
    let rig = rig_with(
        "rename-cleanup",
        vec![harness::fail_rule(
            "rename",
            "",
            ErrorCode::IoError,
            "injected_rename",
        )],
        None,
    );
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_err(), "the rename must fail");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "injected_rename",
        "the injected failure is exact"
    );
    assert!(
        !rig.target.join("wefton").join("SKILL.md").exists(),
        "no final file"
    );
    let temps: Vec<_> = std::fs::read_dir(copy_stage(&rig.target))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(temps.is_empty(), "the owned temporary was cleaned up");
}

fn copy_stage(target: &Path) -> PathBuf {
    assert!(!target.join("wefton").exists());
    std::fs::read_dir(target)
        .unwrap()
        .take(8)
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".wefton-setup-")
        })
        .expect("private copy directory")
        .path()
}

#[test]
fn wire_copy_cleanup_uncertain_keeps() {
    let rig = rig_with(
        "cleanup-uncertain",
        vec![
            harness::fail_rule("rename", "", ErrorCode::IoError, "injected_rename"),
            harness::fail_rule("remove", "", ErrorCode::IoError, "injected_cleanup"),
        ],
        None,
    );
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_err(), "the uncertain cleanup must fail");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_cleanup_uncertain",
        "the cleanup failure is typed"
    );
    let temps: Vec<PathBuf> = std::fs::read_dir(copy_stage(&rig.target))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".wefton-")
        })
        .collect();
    assert_eq!(temps.len(), 1, "the temporary is retained");
    assert_eq!(
        std::fs::read(&temps[0]).unwrap(),
        b"# Wefton skill\n",
        "the retained replacement bytes are complete"
    );
    assert!(
        !rig.target.join("wefton").join("SKILL.md").exists(),
        "no final file"
    );
}

#[test]
fn wire_copy_multiple_files() {
    let rig = rig("multiple-files");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    assert!(
        harness::is_copied(&result.unwrap()),
        "expected a copied outcome"
    );
    for (name, body) in [
        ("SKILL.md", b"# Wefton skill\n".as_slice()),
        ("rules/a.md", b"rule a\n".as_slice()),
        ("rules/b.md", b"rule b\n".as_slice()),
    ] {
        assert_eq!(
            std::fs::read(rig.target.join("wefton").join(name)).unwrap_or_default(),
            body,
            "every file equals its source"
        );
    }
}

#[test]
fn wire_copy_reports_complete() {
    let rig = rig("reports-complete");
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(result.is_ok(), "the copy must succeed");
    let result = result.unwrap();
    assert!(harness::is_copied(&result), "expected a copied outcome");
    assert_eq!(
        harness::field_text(&result, "source").unwrap(),
        rig.source.to_string_lossy(),
        "the source path is exact"
    );
    assert_eq!(
        harness::field_text(&result, "destination").unwrap(),
        rig.target.join("wefton").to_string_lossy(),
        "the destination path is exact"
    );
}

#[test]
fn wire_copy_holder_unknown() {
    let rig = rig("holder-unknown");
    let dest = harness::existing_dest(&rig.target, b"existing\n");
    std::fs::write(dest.join(".wefton-old.tmp"), b"lookalike\n").unwrap();
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, true),
        None,
    );
    assert!(result.is_err(), "the holder must stay unknown");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "the overwrite refusal is exact"
    );
    assert_eq!(
        std::fs::read(dest.join("SKILL.md")).unwrap(),
        b"existing\n",
        "the existing file is retained"
    );
    assert_eq!(
        std::fs::read(dest.join(".wefton-old.tmp")).unwrap(),
        b"lookalike\n",
        "the unowned lookalike is retained"
    );
}

#[test]
fn wire_copy_process_gone_pre_rename() {
    let rig = rig("gone-pre-rename");
    let dest = rig.target.join("wefton");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join(".wefton-gone.tmp"), b"# Wefton skill\n").unwrap();
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, true),
        None,
    );
    assert!(result.is_err(), "the retry must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "the overwrite refusal is exact"
    );
    assert_eq!(
        std::fs::read(dest.join(".wefton-gone.tmp")).unwrap(),
        b"# Wefton skill\n",
        "the leftover bytes are retained"
    );
    assert!(
        !dest.join("SKILL.md").exists(),
        "the final file stays absent"
    );
}

#[test]
fn wire_copy_crash_post_rename() {
    let rig = rig("crash-post-rename");
    let dest = rig.target.join("wefton");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("SKILL.md"), b"# Wefton skill\n").unwrap();
    std::fs::write(dest.join(".wefton-gone.tmp"), b"leftover\n").unwrap();
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, true),
        None,
    );
    assert!(result.is_err(), "the retry must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "the overwrite refusal is exact"
    );
    assert_eq!(
        std::fs::read(dest.join("SKILL.md")).unwrap(),
        b"# Wefton skill\n",
        "the complete final file is retained"
    );
    assert_eq!(
        std::fs::read(dest.join(".wefton-gone.tmp")).unwrap(),
        b"leftover\n",
        "the leftover is retained"
    );
}

#[test]
fn wire_copy_crash_between_files() {
    let rig = rig("crash-between");
    let dest = rig.target.join("wefton");
    std::fs::create_dir_all(dest.join("rules")).unwrap();
    std::fs::write(dest.join("SKILL.md"), b"# Wefton skill\n").unwrap();
    std::fs::write(dest.join(".wefton-gone.tmp"), b"leftover\n").unwrap();
    let result = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, true),
        None,
    );
    assert!(result.is_err(), "the retry must refuse");
    assert_eq!(
        harness::reason_of(&result.unwrap_err()),
        "setup_skill_overwrite_unavailable",
        "the overwrite refusal is exact"
    );
    assert_eq!(
        std::fs::read(dest.join("SKILL.md")).unwrap(),
        b"# Wefton skill\n",
        "the published file is retained"
    );
    assert!(
        !dest.join("rules").join("a.md").exists(),
        "the absent file stays absent"
    );
    assert_eq!(
        std::fs::read(dest.join(".wefton-gone.tmp")).unwrap(),
        b"leftover\n",
        "the leftover is retained"
    );
}

#[test]
fn wire_copy_timeout() {
    let rig = rig_with(
        "timeout-first",
        vec![harness::fail_rule(
            "read",
            "SKILL.md",
            ErrorCode::IoError,
            "setup_skill_io_timeout",
        )],
        None,
    );
    let first = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(first.is_err(), "the timeout must fail");
    assert_eq!(
        harness::reason_of(&first.unwrap_err()),
        "setup_skill_io_timeout",
        "the timeout reason is exact"
    );
    assert!(
        !rig.target.join("wefton").join("SKILL.md").exists(),
        "no incomplete final file"
    );
    let rig = rig_with(
        "timeout-later",
        vec![harness::fail_rule(
            "read",
            "a.md",
            ErrorCode::IoError,
            "setup_skill_io_timeout",
        )],
        None,
    );
    let later = run_setup_operation(
        &rig.ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&rig.target, true, false),
        None,
    );
    assert!(later.is_err(), "the later timeout must fail");
    assert_eq!(
        harness::reason_of(&later.unwrap_err()),
        "setup_skill_io_timeout",
        "the timeout reason is exact"
    );
    assert_eq!(
        std::fs::read(copy_stage(&rig.target).join("SKILL.md")).unwrap(),
        b"# Wefton skill\n",
        "the previous file is kept private until the whole copy is ready"
    );
    assert!(
        !rig.target
            .join("wefton")
            .join("rules")
            .join("a.md")
            .exists(),
        "no incomplete final file"
    );
}

#[test]
fn wire_copy_empty_source() {
    let tmp = harness::fixture_root("empty-source");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let source = tmp.path().join("empty");
    std::fs::create_dir_all(&source).unwrap();
    let target = harness::fixture_target(tmp.path(), "member");
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails: Vec::new(),
        before_publish: None,
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared));
    let (_graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        tmp.path().to_path_buf(),
        Some(target.to_string_lossy().into_owned()),
        Some(source.clone()),
    );
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&target, true, false),
        None,
    );
    assert!(result.is_ok(), "the empty tree must complete");
    assert!(
        harness::is_copied(&result.unwrap()),
        "expected a copied outcome"
    );
    assert!(target.join("wefton").is_dir(), "the destination exists");
    let entries: Vec<_> = std::fs::read_dir(target.join("wefton")).unwrap().collect();
    assert!(entries.is_empty(), "nothing was published");
}

#[test]
fn wire_skills_lists_host_folders() {
    let tmp = harness::fixture_root("lists-folders");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let home = harness::fixture_home(tmp.path());
    let shared = Arc::new(Mutex::new(harness::Shared {
        records: Vec::new(),
        fails: Vec::new(),
        before_publish: None,
        ..Default::default()
    }));
    let state = Arc::new(harness::DecoratedState::new(&data, shared));
    let (_graph, handles) = harness::real_handles();
    let ops = harness::real_operations(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        &handles,
        home.clone(),
        None,
        None,
    );
    let args = harness::copy_args(&home, true, false);
    let args = wefton_setup_rules::front_args::SetupFrontArgs {
        operation: Some(SetupOperation::Skills),
        ..args
    };
    let result =
        run_setup_operation(&ops, SetupOperation::Skills, &args, None).expect("skills lists");
    let choices = match &result {
        JsonValue::Object(fields) => fields.get("choices").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    };
    let choices = match choices {
        JsonValue::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert!(
        choices.contains(&"skip".to_string()),
        "skip is always offered"
    );
    assert!(
        choices.contains(
            &home
                .join(".claude")
                .join("skills")
                .to_string_lossy()
                .into_owned()
        ),
        "the host-side .claude folder is offered: {choices:?}"
    );
    assert!(
        choices.contains(
            &home
                .join(".codex")
                .join("skills")
                .to_string_lossy()
                .into_owned()
        ),
        "the host-side .codex folder is offered: {choices:?}"
    );
}

#[test]
fn wire_skills_override() {
    use wefton_setup::setup_skills::split_skills_dir_list;
    assert!(split_skills_dir_list(None, "linux").is_empty());
    assert_eq!(
        split_skills_dir_list(Some("a:b::c"), "linux"),
        ["a", "b", "c"]
    );
    assert_eq!(split_skills_dir_list(Some("a;;b"), "win32"), ["a", "b"]);
    let rig = rig("override-folders");
    let cwd = &rig.home;
    let first = rig.target.to_string_lossy();
    let second = cwd.join("sub/skills");
    let ops = harness::real_operations(
        rig.state.clone(),
        &Arc::new(wefton_feature_ports::compose::service_handles(&rig.graph)),
        cwd.clone(),
        Some(format!("{first}:{first}:sub/skills")),
        None,
    );
    let args = wefton_setup_rules::front_args::SetupFrontArgs {
        operation: Some(SetupOperation::Skills),
        target: None,
        ..harness::copy_args(&rig.target, false, false)
    };
    let result = run_setup_operation(&ops, SetupOperation::Skills, &args, None).unwrap();
    assert_eq!(
        result,
        JsonValue::Object(BTreeMap::from([
            (
                "choices".into(),
                JsonValue::Array(vec![
                    JsonValue::String("skip".into()),
                    JsonValue::String(first.into_owned()),
                    JsonValue::String(second.to_string_lossy().into_owned()),
                ]),
            ),
            // Without a terminal there is no choosing here, so
            // the answer says how to choose instead.
            (
                "next".into(),
                JsonValue::String(
                    "pick one with: wefton setup --operation skills-copy --target <choice> --confirmed"
                        .into(),
                ),
            ),
            (
                "nextZh".into(),
                JsonValue::String(
                    "請以下列指令選擇其一：wefton setup --operation skills-copy --target <選項> --confirmed"
                        .into(),
                ),
            ),
        ])),
        "override entries resolve and deduplicate in order"
    );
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

// The embedded skills-copy tests (wire_embedded_*) live in
// wire_setup_skills_embedded_acceptance so they also run on Windows;
// this module keeps the Linux-only WIRE-SETUP-SKILLS-L1 preflight tests.
