use super::super::{RealSteps, SetupSteps, StepState};
use super::{context, skip_unmapped_root};
use std::path::{Path, PathBuf};

#[test]
fn unknown_setup_flow_option_is_rejected() {
    let flags = ["--defaults", "--no-project", "--definitely-bogus", "--json"].map(str::to_owned);
    assert!(super::super::validate_flow_flags(&flags).is_err());
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let args = [
        "setup",
        "--defaults",
        "--no-project",
        "--definitely-bogus",
        "--json",
    ]
    .map(str::to_owned);
    let mut output = Vec::new();
    let status = super::super::run(&args, &context(&data), &mut output).unwrap();
    assert_eq!(status, wefton_cli::cli_output::ExitCode::UsageError);
    let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(value["reason"], "usage_error");
    assert!(
        value["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("--definitely-bogus")),
        "expected unknown option name in {value}"
    );
    assert!(!data.exists());
}

#[test]
fn missing_authority_and_activation_is_not_already_done() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(data.join("sandbox")).unwrap();
    std::fs::write(data.join("sandbox.json"), "{}").unwrap();
    std::fs::write(data.join("sandbox/approved-roots.json"), "{}").unwrap();
    std::fs::write(data.join("sandbox/git-metadata.json"), "{\"git\":true}").unwrap();
    let mut out = Vec::new();
    let mut steps = RealSteps {
        context: context(&data),
        actor_context: context(&data),
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut out,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    assert!(!matches!(steps.sandbox(), StepState::AlreadyDone));
}

#[test]
fn real_iso_a_sandbox_step_finishes_what_an_interrupted_setup_left() {
    // The sandbox step needs the real bubblewrap program.
    if skip_unmapped_root() || !std::path::Path::new("/usr/bin/bwrap").exists() {
        eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let mut out = Vec::new();
    let mut nobody = context(&data);
    nobody.actor = None;
    let mut steps = RealSteps {
        context: context(&data),
        actor_context: nobody,
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut out,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    let done = |state: StepState| matches!(state, StepState::Done(_));
    // The sandbox files exist but nothing activated the authorization.
    assert!(done(steps.sandbox()));
    steps.actor_context.actor = Some("human:operator".into());
    assert!(done(steps.sandbox()));
    let third = steps.sandbox();
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("sandbox/git-metadata.json")).unwrap())
            .unwrap();
    // The runner's own working folder decides the git facts: a plain repository (or no
    // repository at all) finishes into AlreadyDone with no sentence, while a tree whose
    // objects stand elsewhere (like a shared checkout) keeps git unreadable by design,
    // retries the facts on every setup, and names the missing store with the way out. A
    // seat without a project is the third shape: the sandbox sees only the workspace, so
    // the seat's git folder is refused by name, with the same way out.
    match (meta["git"].as_bool(), meta.get("git_unreadable")) {
        (Some(false), Some(sentence)) => {
            assert!(done(third));
            let sentence = sentence.as_str().expect("the sentence is kept");
            let alternates = sentence.contains("repack -a -d")
                && sentence.contains("objects/info/alternates")
                && sentence.contains("open the repository that holds it");
            let seat = sentence.contains("stands outside the sandbox")
                && sentence.contains("open the repository that holds it");
            assert!(alternates || seat, "{sentence}");
        }
        _ => {
            assert!(matches!(third, StepState::AlreadyDone));
            assert!(meta.get("git_unreadable").is_none());
        }
    }
}

// B832's test in the second form of the tree: the repository's objects stand elsewhere
// (a shared clone), so sandboxed git sees only the workspace and fails. The step still
// finishes what the interrupted setup left, and the evidence carries the sentence naming the
// missing store and the way out. The child below runs the same `RealSteps::sandbox` sequence
// as the test above, with its working folder in the tree, through a spawned test binary like
// the fresh-setup support child (no process-wide directory change in the suite itself).

/// Hermetic git for building fixtures: no global or system settings, fixed identity.
fn build_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} in {} failed", dir.display());
}

/// A committed repository at `dir`.
fn build_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    build_git(dir, &["init", "-q", "-b", "main"]);
    build_git(dir, &["commit", "-q", "--allow-empty", "-m", "initial"]);
}

fn git_metadata(data: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(data.join("sandbox/git-metadata.json")).unwrap()).unwrap()
}

#[test]
fn r7_b832_support_run() {
    let Some(layout) = std::env::var_os("WEFTON_TEST_R7_B832_LAYOUT") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let data = PathBuf::from(std::env::var_os("WEFTON_TEST_R7_B832_DATA").unwrap());
    let layout = PathBuf::from(layout);
    std::env::set_current_dir(&layout).unwrap();
    // The same sequence as `real_iso_a_sandbox_step_finishes_what_an_interrupted_setup_left`.
    let mut out = Vec::new();
    let mut nobody = context(&data);
    nobody.actor = None;
    let mut steps = RealSteps {
        context: context(&data),
        actor_context: nobody,
        plan: None,
        selected_ids: Vec::new(),
        setup_args: Vec::new(),
        out: &mut out,
        cwd: None,
        signin_status: 0,
        admitted_runtime: false,
        activated_effects: false,
        model_notes: Vec::new(),
    };
    let done = |state: StepState| matches!(state, StepState::Done(_));
    assert!(done(steps.sandbox()), "sandbox step is Done in {layout:?}");
    steps.actor_context.actor = Some("human:operator".into());
    assert!(done(steps.sandbox()));
    // Unreadable git facts retry on every setup, so a repaired repository is picked up.
    assert!(done(steps.sandbox()));
    let meta = git_metadata(&data);
    assert_eq!(meta["git"], false);
    let sentence = meta["git_unreadable"]
        .as_str()
        .expect("the sentence is kept");
    let src = layout.parent().unwrap().join("src");
    assert!(
        sentence.contains("repack -a -d")
            && sentence.contains("objects/info/alternates")
            && sentence.contains("open the repository that holds it")
            && sentence.contains("doctor")
            && sentence.contains(src.to_str().unwrap()),
        "{sentence}"
    );
}

#[test]
fn real_iso_a_sandbox_step_finishes_what_an_interrupted_setup_left_with_alternates() {
    // The sandbox gate, written out: the sandbox step needs the real bubblewrap program.
    if skip_unmapped_root() || !std::path::Path::new("/usr/bin/bwrap").exists() {
        eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
        return;
    }
    let held = tempfile::tempdir().unwrap();
    let root = held.path().canonicalize().unwrap();
    let data = root.join("data-alternates");
    let src = root.join("src");
    build_repo(&src);
    let dst = root.join("dst");
    build_git(
        &root,
        &[
            "clone",
            "-q",
            "--shared",
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
        ],
    );
    assert!(dst.join(".git/objects/info/alternates").is_file());
    let module = module_path!();
    let relative = module
        .split_once("::")
        .map(|(_, rest)| rest)
        .unwrap_or(module);
    let filter = format!("{relative}::r7_b832_support_run");
    let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", &root)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", &root)
        .current_dir(&dst)
        .args(["--exact", &filter, "--nocapture"])
        .env("WEFTON_TEST_R7_B832_LAYOUT", &dst)
        .env("WEFTON_TEST_R7_B832_DATA", &data)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "alternates child failed: stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // `wefton doctor` finds the sentence again.
    let mut doctor = Vec::new();
    let argv = ["doctor".to_owned(), "--no-canary".to_owned()];
    crate::commands::doctor::doctor_command::run(&argv, &context(&data), &mut doctor).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&doctor).unwrap();
    assert_eq!(report["projectGit"]["ok"], false);
    assert!(
        report["projectGit"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("repack -a -d")),
        "{report}"
    );
}
