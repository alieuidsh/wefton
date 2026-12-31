#[path = "install_fakes.rs"]
mod install_fakes;
use install_fakes::Reply;

use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_setup::install::{
    InstallProgress, UpdateExit, UpdatePlanKind, compare_versions, complete_staged,
    create_installer_stage, plan_update, run_staged_install, update_exit_status, verify_staged,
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

fn run(
    install: &Path,
    source: &Path,
    fs: &Disk,
    process: &Proc,
) -> Result<UpdateExit, WeftonError> {
    run_staged_install(install, source, fs, process, &mut |_: InstallProgress| {})
}

fn kind_name(kind: &UpdatePlanKind) -> &'static str {
    match kind {
        UpdatePlanKind::Fresh => "fresh",
        UpdatePlanKind::Same => "same",
        UpdatePlanKind::Older => "older",
        UpdatePlanKind::Update => "update",
    }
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

    fn swap_after_write(&self, dir: &Path, saved: &Path) {
        self.0.lock().unwrap().swap = Some((dir.to_path_buf(), saved.to_path_buf()));
    }

    fn writes(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().writes.clone()
    }

    fn dirs(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().dirs.clone()
    }

    fn removes(&self) -> usize {
        self.0.lock().unwrap().removes
    }
}

#[test]
fn f21_update_exit_status_ok_is_0() {
    assert_eq!(update_exit_status(UpdateExit::Ok), 0);
}

#[test]
fn f21_update_exit_status_same_is_2() {
    assert_eq!(update_exit_status(UpdateExit::Same), 2);
}

#[test]
fn f21_update_exit_status_older_is_3() {
    assert_eq!(update_exit_status(UpdateExit::Older), 3);
}

#[test]
fn f21_update_exit_status_rolled_back_is_4() {
    assert_eq!(update_exit_status(UpdateExit::RolledBack), 4);
}

#[test]
fn f21_update_exit_status_failed_is_5() {
    assert_eq!(update_exit_status(UpdateExit::Failed), 5);
}

#[test]
fn f21_compare_versions_patch_bump_is_greater() {
    assert_eq!(
        compare_versions("1.0.1", "1.0.0"),
        std::cmp::Ordering::Greater
    );
}

#[test]
fn f21_compare_versions_patch_bump_reversed_is_less() {
    assert_eq!(compare_versions("1.0.0", "1.0.1"), std::cmp::Ordering::Less);
}

#[test]
fn f21_compare_versions_segments_are_numeric() {
    assert_eq!(
        compare_versions("1.0.10", "1.0.9"),
        std::cmp::Ordering::Greater
    );
}

#[test]
fn f21_compare_versions_major_ten_beats_two() {
    assert_eq!(
        compare_versions("2.0.0", "10.0.0"),
        std::cmp::Ordering::Less
    );
}

#[test]
fn f21_compare_versions_equal_is_equal() {
    assert_eq!(
        compare_versions("1.0.0", "1.0.0"),
        std::cmp::Ordering::Equal
    );
}

#[test]
fn f21_plan_update_fresh_install_dir_absent() {
    let root = Tmp::new("plan-fresh");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    let plan = plan_update(&install, &src, &Disk::default()).expect("plan");
    assert_eq!(kind_name(&plan.kind), "fresh");
    assert_eq!(plan.current, None);
    assert_eq!(plan.candidate, "1.0.1");
    assert!(plan.dir.is_none());
    assert!(!plan.resume);
    assert!(!install.exists());
}

#[test]
fn f21_plan_update_newer_candidate_is_update() {
    let root = Tmp::new("plan-update");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let plan = plan_update(&install, &src, &Disk::default()).expect("plan");
    assert_eq!(kind_name(&plan.kind), "update");
    assert_eq!(plan.current.as_deref(), Some("1.0.0"));
    assert_eq!(plan.candidate, "1.0.1");
    assert!(!plan.resume);
}

#[test]
fn f21_plan_update_same_version_is_same() {
    let root = Tmp::new("plan-same");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.1");
    let plan = plan_update(&install, &src, &Disk::default()).expect("plan");
    assert_eq!(kind_name(&plan.kind), "same");
}

#[test]
fn f21_plan_update_older_candidate_is_older() {
    let root = Tmp::new("plan-older");
    let src = source(&root.0, "1.0.0");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.1");
    let plan = plan_update(&install, &src, &Disk::default()).expect("plan");
    assert_eq!(kind_name(&plan.kind), "older");
}

#[test]
fn f21_plan_update_partial_candidate_sets_resume() {
    let root = Tmp::new("plan-partial");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    put(
        &install.join("versions/1.0.1/src/cli/wefton.js"),
        "// partial",
    );
    let plan = plan_update(&install, &src, &Disk::default()).expect("plan");
    assert_eq!(kind_name(&plan.kind), "update");
    assert!(plan.resume);
}

#[test]
fn f21_plan_update_uses_version_order_not_text() {
    let root = Tmp::new("plan-order");
    let src = source(&root.0, "1.0.10");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.9");
    assert_eq!(
        kind_name(
            &plan_update(&install, &src, &Disk::default())
                .expect("plan")
                .kind
        ),
        "update"
    );
    let root2 = Tmp::new("plan-order-major");
    let src2 = source(&root2.0, "10.0.0");
    let install2 = root2.0.join("program");
    legacy_install(&install2, "2.0.0");
    assert_eq!(
        kind_name(
            &plan_update(&install2, &src2, &Disk::default())
                .expect("plan")
                .kind
        ),
        "update"
    );
}

#[test]
fn f21_plan_update_writes_nothing() {
    let root = Tmp::new("plan-nowrite");
    let src = source(&root.0, "1.0.1");
    let fresh = Disk::default();
    plan_update(&root.0.join("program"), &src, &fresh).expect("fresh");
    let update_install = root.0.join("update");
    legacy_install(&update_install, "1.0.0");
    let update = Disk::default();
    plan_update(&update_install, &src, &update).expect("update");
    let same_install = root.0.join("same");
    legacy_install(&same_install, "1.0.1");
    let same = Disk::default();
    plan_update(&same_install, &src, &same).expect("same");
    for disk in [&fresh, &update, &same] {
        assert!(disk.writes().is_empty());
        assert!(disk.dirs().is_empty());
        assert_eq!(disk.removes(), 0);
    }
}

#[test]
fn f18_plan_update_rejects_overlapping_paths() {
    let root = Tmp::new("plan-overlap");
    let src = source(&root.0, "1.0.1");
    let nested = src.join("nested");
    let refused = plan_update(&nested, &src, &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(!nested.exists());
    assert_eq!(
        get(&src.join("package.json")),
        "{\"name\":\"wefton\",\"version\":\"1.0.1\"}"
    );
    let parent = plan_update(&root.0, &src, &Disk::default()).refusal();
    assert_eq!(parent.code, ErrorCode::InvalidInput);
}

#[test]
fn f17_stage_is_unique_private_folder_under_profile() {
    let root = Tmp::new("stage-unique");
    let disk = Disk::default();
    let first = create_installer_stage(&root.0, &disk).expect("first");
    let second = create_installer_stage(&root.0, &disk).expect("second");
    assert_ne!(first, second);
    for path in [&first, &second] {
        assert_eq!(path.parent(), Some(root.0.as_path()));
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with(".wefton-install-"));
        assert_eq!(name.len(), ".wefton-install-".len() + 32);
        assert!(!path.display().to_string().contains("AppData"));
    }
}

#[test]
fn f17_stage_profile_under_appdata_refused() {
    let root = Tmp::new("stage-appdata");
    let nested = root.0.join("AppData/Local/wefton/data/nested-profile");
    std::fs::create_dir_all(&nested).expect("nested");
    let refused = create_installer_stage(&nested, &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(refused.message.contains("must be outside AppData"));
    assert!(names(&nested).is_empty());
}

#[test]
fn f17_stage_relative_profile_refused() {
    let refused = create_installer_stage(Path::new("relative"), &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(
        refused
            .message
            .contains("absolute user profile is required")
    );
}

#[test]
fn f21_complete_staged_fills_missing_payload() {
    let root = Tmp::new("complete-fill");
    let src = source(&root.0, "1.0.1");
    let dir = root.0.join("program/versions/1.0.1");
    put(
        &dir.join("src/cli/wefton.js"),
        &get(&src.join("src/cli/wefton.js")),
    );
    complete_staged(&src, &dir, &payload_list(), &Disk::default()).expect("complete");
    assert_eq!(
        get(&dir.join("package.json")),
        get(&src.join("package.json"))
    );
    assert_eq!(
        get(&dir.join("config/images.json")),
        get(&src.join("config/images.json"))
    );
}

#[test]
fn f21_complete_staged_unknown_file_stops() {
    let root = Tmp::new("complete-unknown");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    let dir = install.join("versions/1.0.1");
    put(&dir.join("stranger.txt"), "not ours");
    let refused = complete_staged(&src, &dir, &payload_list(), &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("unknown file"));
    assert_eq!(get(&dir.join("stranger.txt")), "not ours");
    assert!(!install.join(".wefton-active-version").exists());
}

#[test]
fn f21_complete_staged_first_install_unknown_file_stops() {
    let root = Tmp::new("complete-first");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    put(&install.join("personal.txt"), "keep");
    let refused = complete_staged(&src, &install, &payload_list(), &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("unknown file"));
    assert_eq!(get(&install.join("personal.txt")), "keep");
    assert_eq!(names(&install).len(), 1);
}

#[test]
fn f21_complete_staged_refuses_linked_bookkeeping() {
    let root = Tmp::new("complete-linked-record");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    let dir = install.join("versions/1.0.1");
    put(&dir.join("package.json"), "{}");
    put(&root.0.join("outside.json"), "outside-bytes");
    let disk = Disk::default();
    disk.link(&dir.join(".wefton-update.json"));
    let refused = complete_staged(&src, &dir, &payload_list(), &disk).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("not a plain file"));
    assert_eq!(get(&root.0.join("outside.json")), "outside-bytes");
    assert!(!install.join(".wefton-active-version").exists());
}

#[test]
fn f21_retry_refuses_linked_bookkeeping_in_candidate() {
    let root = Tmp::new("retry-linked-record");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    let dir = install.join("versions/1.0.1");
    put(&dir.join(".wefton-update.json"), "untouched");
    let disk = Disk::default();
    disk.link(&dir.join(".wefton-update.json"));
    let refused = run(&install, &src, &disk, &Proc::new(checks("1.0.1", 0))).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("not a plain file"));
    assert_eq!(get(&dir.join(".wefton-update.json")), "untouched");
}

#[test]
fn f21_complete_staged_refuses_linked_candidate_ancestor() {
    let root = Tmp::new("complete-ancestor");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    legacy_install(&install, "1.0.0");
    put(&root.0.join("outside/1.0.1/package.json"), "sentinel");
    let disk = Disk::default();
    disk.link(&install.join("versions"));
    let refused = complete_staged(
        &src,
        &install.join("versions/1.0.1"),
        &payload_list(),
        &disk,
    )
    .refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("linked"));
    assert_eq!(get(&root.0.join("outside/1.0.1/package.json")), "sentinel");
    assert!(disk.writes().is_empty());
}

#[test]
fn f18_complete_staged_failed_copy_keeps_previous() {
    let root = Tmp::new("complete-failed-copy");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    legacy_install(&install, "1.0.0");
    let marker_before = get(&install.join(".wefton-install.json"));
    let disk = Disk::default();
    disk.fail_write_to(&install.join("src/cli/wefton.js"));
    let refused = complete_staged(&src, &install, &payload_list(), &disk).refusal();
    assert_eq!(refused.code, ErrorCode::IoError);
    assert_eq!(get(&install.join("src/cli/wefton.js")), "// version one");
    assert_eq!(get(&install.join(".wefton-install.json")), marker_before);
    assert!(
        names(&install)
            .iter()
            .all(|n| !n.starts_with(".wefton-install-") || n == ".wefton-install.json")
    );
}

#[test]
fn f18_complete_staged_unowned_conflict_refused() {
    let root = Tmp::new("complete-unowned");
    let src = source(&root.0, "1.0.1");
    put(&src.join("personal.txt"), "public");
    let install = root.0.join("install");
    legacy_install(&install, "1.0.0");
    put(&install.join("personal.txt"), "private");
    let mut files = payload_list();
    files.push("personal.txt".to_string());
    let refused = complete_staged(&src, &install, &files, &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("unowned file: personal.txt"));
    assert_eq!(get(&install.join("personal.txt")), "private");
}

#[test]
fn f18_complete_staged_malformed_record_refused() {
    let root = Tmp::new("complete-malformed");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    put(
        &install.join(".wefton-install.json"),
        "{\"schema\":1,\"product\":\"wefton\",\"files\":[\"../outside\"]}",
    );
    let refused = complete_staged(&src, &install, &payload_list(), &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(
        refused
            .message
            .contains("Invalid wefton installation record")
    );
    assert!(!root.0.join("outside").exists());
}

#[test]
fn f18_complete_staged_linked_source_file_fails_closed() {
    let root = Tmp::new("complete-linked-source");
    let src = source(&root.0, "1.0.1");
    put(&root.0.join("outside/sentinel"), "sentinel");
    let disk = Disk::default();
    disk.link(&src.join("linked"));
    let refused = complete_staged(
        &src,
        &root.0.join("install"),
        &["linked/sentinel".to_string()],
        &disk,
    )
    .refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("linked"));
    assert_eq!(names(&root.0.join("outside")), vec!["sentinel".to_string()]);
}

#[test]
fn f18_complete_staged_swapped_parent_fails_closed() {
    let root = Tmp::new("complete-swap");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("install");
    legacy_install(&install, "1.0.0");
    put(&root.0.join("outside/sentinel"), "sentinel");
    let disk = Disk::default();
    disk.swap_after_write(&install.join("src"), &install.join("src.saved"));
    let refused = complete_staged(&src, &install, &payload_list(), &disk).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(refused.message.contains("src"));
    assert_eq!(names(&root.0.join("outside")), vec!["sentinel".to_string()]);
    assert_eq!(
        get(&install.join("src.saved/cli/wefton.js")),
        "// version one"
    );
}

#[test]
fn f21_verify_staged_ok_runs_version_setup_doctor() {
    let root = Tmp::new("verify-ok");
    let proc = Proc::new(checks("1.0.1", 0));
    let check = verify_staged(&root.0, "1.0.1", &proc).expect("verify");
    assert!(check.ok);
    assert!(check.code.is_none());
    let argv: Vec<Vec<String>> = proc.spawns().into_iter().map(|(_, a)| a).collect();
    assert_eq!(
        argv,
        vec![vec!["--version"], vec!["setup", "--help"], vec!["doctor"]]
    );
}

#[test]
fn f21_verify_staged_failure_carries_code() {
    let root = Tmp::new("verify-fail");
    let proc = Proc::new(checks("1.0.1", 1));
    let check = verify_staged(&root.0, "1.0.1", &proc).expect("verify");
    assert!(!check.ok);
    assert_eq!(check.code.as_deref(), Some("checkDoctor"));
    assert_eq!(proc.spawns().len(), 3);
}

#[test]
fn f21_plan_update_empty_install_dir_is_separate() {
    let root = Tmp::new("plan-empty-install");
    let src = source(&root.0, "1.0.1");
    let refused = plan_update(Path::new(""), &src, &Disk::default()).refusal();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
}

#[test]
fn f21_plan_update_linked_source_is_forbidden() {
    let root = Tmp::new("plan-linked-source");
    let src = source(&root.0, "1.0.1");
    let install = root.0.join("program");
    let disk = Disk::default();
    disk.link(&src);
    let refused = plan_update(&install, &src, &disk).refusal();
    assert_eq!(refused.code, ErrorCode::Forbidden);
}

#[test]
fn f17_stage_relative_profile_shapes_refused() {
    let disk = Disk::default();
    for profile in ["", " ", "0", "-1", "資料夾"] {
        let refused = create_installer_stage(Path::new(profile), &disk).refusal();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
        assert!(
            refused
                .message
                .contains("absolute user profile is required")
        );
    }
}

#[test]
fn f21_complete_staged_missing_source_is_not_found() {
    let root = Tmp::new("complete-missing-source");
    let dir = root.0.join("program/versions/1.0.1");
    for name in ["", " ", "0", "-1", "資料夾"] {
        let refused =
            complete_staged(Path::new(name), &dir, &payload_list(), &Disk::default()).refusal();
        assert_eq!(refused.code, ErrorCode::NotFound);
    }
}

#[test]
fn f21_complete_staged_fresh_dir_succeeds() {
    let root = Tmp::new("complete-fresh");
    let src = source(&root.0, "1.0.1");
    let dir = root.0.join("program/versions/1.0.1");
    let disk = Disk::default();
    complete_staged(&src, &dir, &payload_list(), &disk).expect("complete");
    assert_eq!(
        get(&dir.join("package.json")),
        get(&src.join("package.json"))
    );
    assert!(!disk.writes().is_empty());
}

#[test]
fn f18_complete_staged_invalid_dir_refused() {
    let root = Tmp::new("complete-invalid-dir");
    let src = source(&root.0, "1.0.1");
    for name in ["", " ", "0", "-1", "資料夾"] {
        let refused =
            complete_staged(&src, Path::new(name), &payload_list(), &Disk::default()).refusal();
        assert_eq!(refused.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn f21_verify_staged_ok_for_process_port() {
    let root = Tmp::new("verify-process");
    let proc = Proc::new(checks("1.0.1", 0));
    let check = verify_staged(&root.0, "1.0.1", &proc).expect("verify");
    assert!(check.ok);
    assert!(check.code.is_none());
    assert_eq!(proc.spawns().len(), 3);
}

#[test]
fn f21_compare_versions_degenerate_text_orders() {
    assert_eq!(compare_versions("", "1.0.0"), std::cmp::Ordering::Less);
    assert_eq!(compare_versions(" ", "1.0.0"), std::cmp::Ordering::Less);
    assert_eq!(compare_versions("0", "1.0.0"), std::cmp::Ordering::Less);
    assert_eq!(compare_versions("-1", "1.0.0"), std::cmp::Ordering::Less);
    assert_eq!(
        compare_versions("abc", "1.0.0"),
        std::cmp::Ordering::Greater
    );
    assert_eq!(compare_versions("é", "1.0.0"), std::cmp::Ordering::Greater);
}

#[test]
fn f21_plan_update_absent_shaped_dirs_are_fresh() {
    let root = Tmp::new("plan-absent-shapes");
    let src = source(&root.0, "1.0.1");
    for name in [" ", "0", "-1", "資料夾"] {
        let install = root.0.join(name);
        let before = names(&root.0);
        let disk = Disk::default();
        let plan = plan_update(&install, &src, &disk).expect("plan");
        assert_eq!(kind_name(&plan.kind), "fresh");
        assert_eq!(plan.current, None);
        assert_eq!(plan.candidate, "1.0.1");
        assert!(plan.dir.is_none());

        assert!(disk.0.lock().unwrap().dirs.is_empty());
        assert_eq!(disk.0.lock().unwrap().removes, 0);
        assert_eq!(names(&root.0), before);
    }
}

#[test]
fn f21_verify_staged_ignores_dir_text() {
    let mut spawns = 0;
    for name in ["", " ", "0", "-1", "a/b", "資料夾"] {
        let proc = Proc::new(checks("1.0.1", 0));
        let check = verify_staged(Path::new(name), "1.0.1", &proc).expect("verify");
        assert!(check.ok);
        assert_eq!(check.code, None);
        spawns += proc.spawns().len();
    }
    assert_eq!(spawns, 18);
}
