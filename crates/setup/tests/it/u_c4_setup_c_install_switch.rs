#[path = "install_fakes.rs"]
mod install_fakes;
use install_fakes::Reply;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_setup::install::{
    InstallPhase, InstallProgress, UpdateExit, complete_staged, rollback_active,
    run_staged_install, switch_active, verify_staged,
};

use install_fakes::{Disk, Proc};

fn checks(version: &'static str, doctor: i32) -> impl Fn(&str, &[String]) -> Reply + 'static {
    move |_command, argv| {
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["--version"] => Reply::Exit(0, format!("wefton {version}\n")),
            ["setup", "--help"] => Reply::Exit(0, String::new()),
            ["doctor"] => Reply::Exit(doctor, String::new()),
            _ => Reply::Exit(0, String::new()),
        }
    }
}

trait Refusal {
    fn refusal(self) -> WeftonError;
}

impl<T> Refusal for Result<T, WeftonError> {
    fn refusal(self) -> WeftonError {
        match self {
            Ok(_) => panic!("the row needs a refusal, got a success"),
            Err(error) => error,
        }
    }
}

const PAYLOAD: [&str; 5] = [
    "config/images.json",
    "package-lock.json",
    "package.json",
    "setup-windows.ps1",
    "src/cli/wefton.js",
];

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Tmp {
        let id = new_id("fixture").expect("id");
        let hex = opaque_id_text(&id)
            .split_once('_')
            .expect("prefix")
            .1
            .to_string();
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("u-c4-install")
            .join(format!("{name}-{hex}"));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Tmp(dir)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, text).expect("write fixture");
}

fn get(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read")
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

fn payload(dir: &Path, version: &str, cli: &str) {
    put(
        &dir.join("package.json"),
        &format!("{{\"name\":\"wefton\",\"version\":\"{version}\"}}"),
    );
    put(&dir.join("package-lock.json"), "{}");
    put(&dir.join("setup-windows.ps1"), "# setup");
    put(&dir.join("src/cli/wefton.js"), cli);
    put(&dir.join("config/images.json"), "{\"img\":1}");
}

fn marker_text(files: &[&str]) -> String {
    let list: Vec<String> = files.iter().map(|f| format!("\"{f}\"")).collect();
    format!(
        "{{\"schema\":1,\"product\":\"wefton\",\"files\":[{}]}}",
        list.join(",")
    )
}

fn legacy_install(install: &Path, version: &str) {
    payload(install, version, "// version one");
    put(
        &install.join(".wefton-install.json"),
        &marker_text(&PAYLOAD),
    );
}

fn source(root: &Path, version: &str) -> PathBuf {
    let dir = root.join("download");
    payload(&dir, version, "// version two");
    dir
}

fn state_json(candidate: &str, previous: Option<&str>, verified: bool) -> String {
    let prev = previous.map_or("null".to_string(), |p| format!("\"{p}\""));
    format!(
        "{{\"product\":\"wefton\",\"schema\":1,\"previous\":{prev},\"candidate\":\"{candidate}\",\"verified\":{verified}}}"
    )
}

fn active_version(install: &Path) -> String {
    let pointer = install.join(".wefton-active-version");
    let dir = if pointer.exists() {
        let name = get(&pointer).trim().to_string();
        if name == "." {
            install.to_path_buf()
        } else {
            install.join("versions").join(name)
        }
    } else {
        install.to_path_buf()
    };
    let text = get(&dir.join("package.json"));
    text.split("\"version\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
        .to_string()
}

fn phase_name(phase: &InstallPhase) -> &'static str {
    match phase {
        InstallPhase::Detect => "Detect",
        InstallPhase::Stage => "Stage",
        InstallPhase::Verify => "Verify",
        InstallPhase::Switch => "Switch",
        InstallPhase::Rollback => "Rollback",
    }
}

fn run(
    install: &Path,
    source: &Path,
    fs: &Disk,
    process: &Proc,
) -> Result<UpdateExit, WeftonError> {
    run_staged_install(install, source, fs, process, &mut |_: InstallProgress| {})
}

fn phases_of(
    result: Result<UpdateExit, WeftonError>,
    phases: &Mutex<Vec<&'static str>>,
) -> Vec<&'static str> {
    assert!(result.is_ok());
    phases.lock().unwrap().clone()
}

fn payload_list() -> Vec<String> {
    PAYLOAD.iter().map(|s| s.to_string()).collect()
}

impl install_fakes::Disk {
    fn link(&self, path: &Path) {
        self.0.lock().unwrap().links.insert(path.to_path_buf());
    }

    fn fail_write_to(&self, path: &Path) {
        self.0.lock().unwrap().fail_write = Some(path.to_path_buf());
    }

    fn writes(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().writes.clone()
    }

    fn removes(&self) -> usize {
        self.0.lock().unwrap().removes
    }
}

#[test]
fn f21_switch_active_publishes_candidate_pointer() {
    let root = Tmp::new("switch");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    put(&install.join("personal.txt"), "keep");
    let before = get(&install.join("package.json"));
    let candidate = install.join("versions/1.0.1");
    payload(&candidate, "1.0.1", "// version two");
    put(
        &candidate.join(".wefton-update.json"),
        &state_json("1.0.1", None, true),
    );
    switch_active(&install, &candidate, &Disk::default()).expect("switch");
    assert_eq!(get(&install.join(".wefton-active-version")).trim(), "1.0.1");
    assert_eq!(get(&install.join("package.json")), before);
    assert_eq!(get(&install.join("personal.txt")), "keep");
}

#[test]
fn f21_staged_candidate_inactive_until_switch() {
    let root = Tmp::new("inactive");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let candidate = install.join("versions/1.0.1");
    let disk = Disk::default();
    complete_staged(&src, &candidate, &payload_list(), &disk).expect("complete");
    verify_staged(&candidate, "1.0.1", &Proc::new(checks("1.0.1", 0))).expect("verify");
    assert_eq!(active_version(&install), "1.0.0");
    put(
        &candidate.join(".wefton-update.json"),
        &state_json("1.0.1", None, true),
    );
    switch_active(&install, &candidate, &disk).expect("switch");
    assert_eq!(active_version(&install), "1.0.1");
}

#[test]
fn f21_rollback_active_restores_previous() {
    let root = Tmp::new("rollback");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    let result = run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("update");
    assert!(matches!(result, UpdateExit::Ok));
    rollback_active(&install, &disk).expect("rollback");
    assert_eq!(active_version(&install), "1.0.0");
    assert!(install.join("versions/1.0.1").is_dir());
}

#[test]
fn f18_rollback_keeps_replacement_file_when_identity_changed() {
    let root = Tmp::new("rollback-replacement");
    let install = root.0.join("install");
    legacy_install(&install, "1.0.0");
    let recovery = install.join(".wefton-install-0123456789abcdef0123456789abcdef");
    put(&recovery.join("old/package-lock.json"), "{}");
    put(&recovery.join("new/package-lock.json"), "{\"new\":true}");
    put(&install.join("package-lock.json"), "unrelated replacement");
    let refused = rollback_active(&install, &Disk::default()).refusal();
    assert!(refused.message.contains("Original program files remain"));
    assert_eq!(
        get(&install.join("package-lock.json")),
        "unrelated replacement"
    );
    assert_eq!(get(&recovery.join("old/package-lock.json")), "{}");
}

#[test]
fn f21_staged_install_success_switches_and_keeps_old() {
    let root = Tmp::new("success");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    put(&install.join("personal.txt"), "keep");
    put(&root.0.join("data/records.json"), "{\"kept\":true}");
    let old_tree: Vec<String> = PAYLOAD.iter().map(|rel| get(&install.join(rel))).collect();
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    )
    .expect("update");
    assert!(matches!(result, UpdateExit::Ok));
    assert_eq!(get(&install.join(".wefton-active-version")).trim(), "1.0.1");
    assert!(get(&install.join("versions/1.0.1/.wefton-update.json")).contains("\"verified\":true"));
    let after: Vec<String> = PAYLOAD.iter().map(|rel| get(&install.join(rel))).collect();
    assert_eq!(old_tree, after);
    assert_eq!(get(&install.join("personal.txt")), "keep");
    assert_eq!(get(&root.0.join("data/records.json")), "{\"kept\":true}");
}

#[test]
fn f21_staged_install_verify_failure_rolls_back() {
    let root = Tmp::new("verify-rollback");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 1)),
    )
    .expect("update");
    assert!(matches!(result, UpdateExit::RolledBack));
    assert_eq!(active_version(&install), "1.0.0");
    assert!(install.join("versions/1.0.1").is_dir());
}

#[test]
fn f21_staged_install_same_version_changes_nothing() {
    let root = Tmp::new("same");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("first");
    let pointer = get(&install.join(".wefton-active-version"));
    let second = Proc::new(checks("1.0.1", 0));
    let result = run(&install, &src, &disk, &second).expect("second");
    assert!(matches!(result, UpdateExit::Same));
    assert_eq!(get(&install.join(".wefton-active-version")), pointer);
    let verification = second.spawns().len();
    assert_eq!(verification, 0);
}

#[test]
fn f21_staged_install_older_refused_changes_nothing() {
    let root = Tmp::new("older");
    let src = source(&root.0, "1.0.0");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.1");
    let proc = Proc::new(checks("1.0.0", 0));
    let result = run(&install, &src, &Disk::default(), &proc).expect("older");
    assert!(matches!(result, UpdateExit::Older));
    assert!(!install.join("versions").exists());
    assert!(!install.join(".wefton-active-version").exists());
    assert!(proc.spawns().is_empty());
}

#[test]
fn f21_staged_install_resumes_partial_candidate() {
    let root = Tmp::new("resume");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    put(
        &install.join("versions/1.0.1/src/cli/wefton.js"),
        &get(&src.join("src/cli/wefton.js")),
    );
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    )
    .expect("resume");
    assert!(matches!(result, UpdateExit::Ok));
    assert_eq!(
        get(&install.join("versions/1.0.1/package.json")),
        get(&src.join("package.json"))
    );
}

#[test]
fn f21_staged_install_unverified_pointer_reverifies() {
    let root = Tmp::new("reverify");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let candidate = install.join("versions/1.0.1");
    payload(&candidate, "1.0.1", "// version two");
    put(
        &candidate.join(".wefton-update.json"),
        &state_json("1.0.1", None, false),
    );
    put(&install.join(".wefton-active-version"), "1.0.1\n");
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 1)),
    )
    .expect("reverify");
    assert!(matches!(result, UpdateExit::RolledBack));
    assert_eq!(active_version(&install), "1.0.0");
}

#[test]
fn f17_staged_install_paths_with_spaces_and_cjk() {
    let root = Tmp::new("spaces");
    let base = root.0.join("wefton 資料夾 測試");
    let src = source(&base, "1.0.1");
    let install = base.join("install 資料");
    legacy_install(&install, "1.0.0");
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    )
    .expect("update");
    assert!(matches!(result, UpdateExit::Ok));
    assert_eq!(get(&install.join(".wefton-active-version")).trim(), "1.0.1");
}

#[test]
fn f21_staged_install_deletes_nothing() {
    let root = Tmp::new("deletes");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("update");
    assert_eq!(disk.removes(), 0);
}

#[test]
fn f21_staged_install_writes_only_candidate_and_pointer() {
    let root = Tmp::new("writes");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("update");
    let candidate = install.join("versions/1.0.1");
    for path in disk.writes() {
        assert!(
            path.starts_with(&candidate) || path == install.join(".wefton-active-version"),
            "unexpected write {}",
            path.display()
        );
    }
    assert!(
        names(&install.join("versions"))
            .iter()
            .all(|n| !n.starts_with(".wefton-install-"))
    );
}

#[test]
fn f21_staged_install_half_written_record_recovers() {
    let root = Tmp::new("half-record");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let candidate = install.join("versions/1.0.1");
    payload(&candidate, "1.0.1", "// version two");
    put(&candidate.join(".wefton-update.json"), "{\"product\":\"wef");
    put(
        &candidate.join(".wefton-update.previous.json"),
        &state_json("1.0.1", None, false),
    );
    put(&install.join(".wefton-active-version"), "1.0.1\n");
    let result = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 1)),
    )
    .expect("recover");
    assert!(matches!(result, UpdateExit::RolledBack));
    assert_eq!(active_version(&install), "1.0.0");
}

#[test]
fn f21_staged_install_unverified_active_error_rolls_back() {
    let root = Tmp::new("unverified-error");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let candidate = install.join("versions/1.0.1");
    payload(&candidate, "1.0.1", "// version two");
    put(
        &candidate.join(".wefton-update.json"),
        &state_json("1.0.1", None, false),
    );
    put(&install.join(".wefton-active-version"), "1.0.1\n");
    let failed = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(|_, _| Reply::SpawnFail),
    );
    assert!(failed.is_err());
    assert_eq!(active_version(&install), "1.0.0");
}

#[test]
fn f21_staged_install_killed_verify_keeps_previous() {
    let root = Tmp::new("killed");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    payload(&install.join("versions/1.0.0"), "1.0.0", "// version one");
    put(&install.join(".wefton-active-version"), "1.0.0\n");
    let failed = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(|_, _| Reply::SpawnFail),
    );
    assert!(failed.is_err());
    assert_eq!(get(&install.join(".wefton-active-version")).trim(), "1.0.0");
}

#[test]
fn f17_staged_install_reports_phases_in_order() {
    let root = Tmp::new("phases-ok");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let phases = Mutex::new(Vec::new());
    let result = run_staged_install(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
        &mut |p: InstallProgress| {
            phases.lock().unwrap().push(phase_name(&p.phase));
        },
    );
    assert_eq!(
        phases_of(result, &phases),
        vec!["Detect", "Stage", "Verify", "Switch"]
    );
}

#[test]
fn f17_staged_install_failure_ends_with_rollback_phase() {
    let root = Tmp::new("phases-fail");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let phases = Mutex::new(Vec::new());
    let result = run_staged_install(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 1)),
        &mut |p: InstallProgress| {
            phases.lock().unwrap().push(phase_name(&p.phase));
        },
    );
    assert_eq!(
        phases_of(result, &phases),
        vec!["Detect", "Stage", "Verify", "Rollback"]
    );
}

#[test]
fn f17_staged_install_interrupted_resume_skips_done_work() {
    let root = Tmp::new("resume-skip");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    disk.fail_write_to(&install.join(".wefton-active-version"));
    assert!(run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).is_err());
    let before = disk.writes().len();
    let result = run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("rerun");
    assert!(matches!(result, UpdateExit::Ok));
    let payload_copies: Vec<PathBuf> = disk.writes()[before..]
        .iter()
        .filter(|p| {
            PAYLOAD
                .iter()
                .any(|rel| install.join("versions/1.0.1").join(rel) == **p)
        })
        .cloned()
        .collect();
    assert!(payload_copies.is_empty());
}

#[test]
fn f18_staged_install_refuses_unrelated_nonempty_dir() {
    let root = Tmp::new("unrelated");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    put(&install.join("notes.txt"), "keep");
    let refused = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    )
    .refusal();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("not a recognized wefton install"));
    assert_eq!(names(&install), vec!["notes.txt".to_string()]);
    assert_eq!(get(&install.join("notes.txt")), "keep");
}

#[test]
fn f18_staged_install_target_link_cannot_redirect() {
    let root = Tmp::new("target-link");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    put(&root.0.join("outside/sentinel"), "sentinel");
    std::fs::create_dir_all(&install).expect("install");
    let disk = Disk::default();
    disk.link(&install);
    let refused = run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("install"));
    assert_eq!(names(&root.0.join("outside")), vec!["sentinel".to_string()]);
    let nested = install.join("nested");
    let nested_refused = complete_staged(&src, &nested, &payload_list(), &disk).refusal();
    assert_eq!(nested_refused.code, ErrorCode::Forbidden);
    assert!(!root.0.join("outside/nested").exists());
}

#[test]
fn f18_staged_install_preserves_interrupted_bytes_no_removal() {
    let root = Tmp::new("interrupted-bytes");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    let disk = Disk::default();
    run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("first install");
    put(&install.join("node_modules/partial"), "keep");
    run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).expect("retry");
    assert_eq!(disk.removes(), 0);
    assert_eq!(get(&install.join("node_modules/partial")), "keep");
}

#[test]
fn f21_switch_active_invalid_candidate_refused() {
    let root = Tmp::new("switch-invalid");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    for name in ["", " ", "0", "-1", "資料夾"] {
        let refused = switch_active(&install, Path::new(name), &disk).refusal();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
    }
    let refused = switch_active(&install, &install.join("other/1.0.1"), &disk).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
}

#[test]
fn f21_switch_active_invalid_install_dir_refused() {
    let root = Tmp::new("switch-install");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let candidate = install.join("versions/1.0.1");
    payload(&candidate, "1.0.1", "// version two");
    put(
        &candidate.join(".wefton-update.json"),
        &state_json("1.0.1", None, true),
    );
    let disk = Disk::default();
    for name in ["", " ", "0", "-1", "資料夾"] {
        let refused = switch_active(Path::new(name), &candidate, &disk).refusal();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
    }
    let elsewhere = root.0.join("elsewhere");
    let refused = switch_active(&elsewhere, &candidate, &disk).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
}

#[test]
fn f18_rollback_active_file_install_dir_refused() {
    let root = Tmp::new("rollback-file");
    let file = root.0.join("file");
    put(&file, "bytes");
    let refused = rollback_active(&file, &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
}

#[test]
fn f21_rollback_active_missing_dirs_succeed() {
    let root = Tmp::new("rollback-missing");

    let names: &[&str] = if cfg!(windows) {
        &["", "0", "-1", "資料夾"]
    } else {
        &["", " ", "0", "-1", "資料夾"]
    };
    let mut count = 0;
    for name in names {
        rollback_active(&root.0.join(name), &Disk::default()).expect("rollback");
        count += 1;
    }
    assert_eq!(count, names.len());
}

#[test]
fn f21_staged_install_empty_install_dir_is_separate() {
    let root = Tmp::new("run-empty-install");
    let src = source(&root.0, "1.0.1");
    let failed = run(
        Path::new(""),
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    );
    assert_eq!(failed.refusal().code, ErrorCode::InvalidInput);
}

#[test]
fn f21_staged_install_invalid_install_dir_refused() {
    let root = Tmp::new("run-invalid-install");
    let src = source(&root.0, "1.0.1");
    for name in [" ", "0", "-1", "資料夾"] {
        let failed = run(
            Path::new(name),
            &src,
            &Disk::default(),
            &Proc::new(checks("1.0.1", 0)),
        );
        assert_eq!(failed.refusal().code, ErrorCode::InvalidInput);
    }
}

#[test]
fn f21_staged_install_missing_source_is_not_found() {
    let root = Tmp::new("run-missing-source");
    let install = root.0.join("program");
    for name in [" ", "0", "-1", "資料夾"] {
        let failed = run(
            &install,
            Path::new(name),
            &Disk::default(),
            &Proc::new(checks("1.0.1", 0)),
        );
        assert_eq!(failed.refusal().code, ErrorCode::NotFound);
    }
    let overlapped = run(
        &install,
        Path::new(""),
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    );
    assert_eq!(overlapped.refusal().code, ErrorCode::InvalidInput);
}

#[test]
fn f18_staged_install_unreadable_source_refused() {
    let root = Tmp::new("run-unreadable-source");
    let src = root.0.join("download");
    put(&src.join("package.json"), "not json");
    let install = root.0.join("program");
    let failed = run(
        &install,
        &src,
        &Disk::default(),
        &Proc::new(checks("1.0.1", 0)),
    );
    assert_eq!(failed.refusal().code, ErrorCode::InvalidInput);
}

#[test]
fn f21_staged_install_failed_write_rolls_back_with_io_error() {
    let root = Tmp::new("run-failed-write");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let disk = Disk::default();
    disk.fail_write_to(&install.join("versions/1.0.1/package.json"));
    let failed = run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0)));
    assert_eq!(failed.refusal().code, ErrorCode::IoError);
}
