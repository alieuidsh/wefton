#[allow(dead_code)]
#[path = "dg_host/harness.rs"]
mod harness;
use harness::*;
use wefton_foundation::core_error::JsonNumber;

/// A retired seat's own copy: an independent clone under the project's
/// seat-copy folder, with a seat row and a store row for the seat.
fn add_copy(fixture: &Fixture, agent: &str, name: &str, retired_days_ago: Option<u64>) -> PathBuf {
    let path = fixture.data.join("worktrees").join("p").join(name);
    git(
        fixture.data.as_path(),
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    git(&path, &["config", "user.email", "dg-copy@example.com"]);
    git(&path, &["config", "user.name", "dg-copy"]);
    fixture
        .rig
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.to_string(),
                fields: BTreeMap::new(),
            },
        )
        .expect("seat row is stored");
    fixture
        .rig
        .agent_row(agent, "RETIRED", Some(&path), retired_days_ago, fixture.now);
    path
}

/// The first pass only records; tests that remove move the project a day on.
/// The project row always exists where it matters; the fixture stores it.
fn ensure_projects_row(fixture: &Fixture) {
    let _ = fixture.rig.store().insert(
        "projects",
        &InsertRecord {
            id: "p".to_string(),
            fields: BTreeMap::new(),
        },
    );
}

fn set_sweep_since(fixture: &Fixture, secs: u64) {
    ensure_projects_row(fixture);
    fixture
        .rig
        .store()
        .update("projects", "p", None, &mut |row| {
            row.fields.insert(
                "copySweepSince".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(secs)),
            );
            Ok(Some(row.clone()))
        })
        .expect("sweep clock is set");
}

fn backdate_sweep(fixture: &Fixture) {
    set_sweep_since(fixture, 0);
}

/// How many audit lines the sweep wrote so far.
fn audit_len(fixture: &Fixture) -> usize {
    fixture.rig.0.lock().unwrap().audit_events.len()
}

fn host_request_with(
    fixture: &Fixture,
    dry_run: bool,
    repo: Option<String>,
    policy: JsonValue,
) -> HostRetentionRequest {
    HostRetentionRequest {
        data_dir: fixture.data.clone(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "p".into(),
            repo,
            policy,
            created_at: UNIX_EPOCH,
        },
        actor: "human:test".into(),
        dry_run,
        include: vec![PruneTarget::Worktrees],
        host_root: None,
        lock_held: false,
        now: fixture.now,
    }
}

fn run_with(
    fixture: &Fixture,
    dry_run: bool,
    repo: Option<String>,
    policy: JsonValue,
) -> WorktreeRetentionResult {
    let request = host_request_with(fixture, dry_run, repo, policy);
    let result = prune_host_resources(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("worktree prune runs");
    let Some(HostStepOutcome::Worktrees(worktrees)) = result.counts.get("worktrees") else {
        panic!("worktrees step outcome is present");
    };
    worktrees.clone()
}

fn run_default(fixture: &Fixture) -> WorktreeRetentionResult {
    run_with(
        fixture,
        false,
        Some(fixture.repo.to_str().unwrap().into()),
        JsonValue::Null,
    )
}

fn sweep_record(fixture: &Fixture) -> StoredRecord {
    fixture
        .rig
        .store()
        .get("copy-sweep", "p")
        .expect("sweep record reads")
        .expect("sweep record is written")
}

fn record_list(record: &StoredRecord, key: &str) -> Vec<JsonValue> {
    match record.fields.get(key) {
        Some(JsonValue::Array(entries)) => entries.clone(),
        other => panic!("{key} is a list: {other:?}"),
    }
}

fn entry_field(entry: &JsonValue, key: &str) -> JsonValue {
    match entry {
        JsonValue::Object(fields) => fields.get(key).cloned().unwrap_or(JsonValue::Null),
        other => panic!("entry is an object: {other:?}"),
    }
}

fn audit_text(fixture: &Fixture) -> String {
    fixture
        .rig
        .0
        .lock()
        .unwrap()
        .audit_events
        .iter()
        .map(|event| format!("{event:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn count_waiting(fixture: &Fixture, cause: &str) -> usize {
    // Each event's debug text carries its action and cause; split on the
    // action so a cause is only counted on its own event.
    audit_text(fixture)
        .split("cleanup.copy_waiting")
        .skip(1)
        .filter(|event| event.contains(&format!("\"{cause}\"")))
        .count()
}

fn set_retired_days_ago(fixture: &Fixture, agent: &str, days: u64) {
    let mut memory = fixture.rig.0.lock().unwrap();
    let row = memory
        .agents
        .iter_mut()
        .find(|row| matches!(row, JsonValue::Object(fields) if fields.get("id") == Some(&string(agent))))
        .expect("seat row is present");
    let JsonValue::Object(fields) = row else {
        panic!("seat row is an object");
    };
    let retired = fixture.now - Duration::from_secs(days * 86_400);
    fields.insert("retiredAt".into(), string(&fmt_iso(retired)));
}

#[test]
fn copy_sweep_removed_copy_keeps_its_work_and_links_stay_out() {
    let fixture = setup("sweep-remove");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    // A commit of the seat's own, and work nobody committed.
    std::fs::write(path.join("seat.txt"), "seat work\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "seat work"]);
    std::fs::write(path.join("left.py"), "left = 1\n").unwrap();
    // A link out of the folder: the removal must not follow it.
    let outside = fixture.data.join("outside.txt");
    std::fs::write(&outside, "mine\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, path.join("way-out")).unwrap();
    #[cfg(windows)]
    std::fs::write(path.join("way-out.txt"), "plain file on windows\n").unwrap();
    backdate_sweep(&fixture);
    let worktrees = run_default(&fixture);
    assert!(
        worktrees.removed.contains(&path),
        "copy goes: {worktrees:?}"
    );
    assert!(worktrees.kept.is_empty(), "nothing kept: {worktrees:?}");
    assert!(worktrees.failed.is_empty(), "nothing failed: {worktrees:?}");
    assert!(std::fs::symlink_metadata(&path).is_err(), "folder is gone");
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "mine\n",
        "outside the folder nothing is touched"
    );
    let refs = git(
        &fixture.repo,
        &["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"],
    );
    // Each tip has its own ref, ordered by tip hash: the ref that holds a file
    // is found by looking, never by taking the first.
    let holding = |wanted: &str| {
        refs.lines()
            .find(|kept| {
                git(&fixture.repo, &["ls-tree", "-r", "--name-only", kept])
                    .lines()
                    .any(|path| path == wanted)
            })
            .unwrap_or_else(|| panic!("no kept ref holds {wanted}: {refs}"))
            .to_string()
    };
    let kept = holding("left.py");
    let left = git(&fixture.repo, &["show", &format!("{kept}:left.py")]);
    assert_eq!(left, "left = 1\n", "uncommitted work is kept: {refs}");
    let kept = holding("seat.txt");
    let seat = git(&fixture.repo, &["show", &format!("{kept}:seat.txt")]);
    assert_eq!(seat, "seat work\n", "the seat commit is kept: {refs}");
    // The record carries the way back, and the way back works.
    let record = sweep_record(&fixture);
    let removed = record_list(&record, "removed");
    assert_eq!(removed.len(), 1, "one removed entry: {removed:?}");
    assert_eq!(
        entry_field(&removed[0], "path"),
        JsonValue::String(path.to_string_lossy().into_owned())
    );
    let restore = match entry_field(&removed[0], "restore") {
        JsonValue::Array(commands) => commands,
        other => panic!("restore commands are listed: {other:?}"),
    };
    assert!(!restore.is_empty(), "a way back is remembered");
    let command = match &restore[0] {
        JsonValue::String(command) => command.clone(),
        other => panic!("restore is a command: {other:?}"),
    };
    assert!(
        command.starts_with("git -C ") && command.contains("branch wefton-restored/seat1/0"),
        "the command names the branch: {command}"
    );
    #[cfg(unix)]
    {
        let output = std::process::Command::new("sh")
            .args(["-c", &command])
            .output()
            .expect("restore command runs");
        assert!(output.status.success(), "restore works: {command}");
        assert!(
            branch_exists(&fixture.repo, "wefton-restored/seat1/0"),
            "restored branch is there"
        );
    }
    assert!(
        audit_text(&fixture).contains("cleanup.copy_removing"),
        "one audit line per copy that went"
    );
}

#[test]
fn copy_sweep_first_pass_only_records() {
    let fixture = setup("sweep-first");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    ensure_projects_row(&fixture);
    let first = run_default(&fixture);
    assert_eq!(
        kept_reason(&first, &path),
        WorktreeKeptReason::FirstPass,
        "first pass records: {first:?}"
    );
    assert!(path.is_dir(), "nothing goes on the first pass");
    set_sweep_since(&fixture, 0);
    let second = run_default(&fixture);
    assert!(
        second.removed.contains(&path),
        "a day later it goes: {second:?}"
    );
}

#[test]
fn copy_sweep_ignored_files_keep_a_week_and_tell_once() {
    let fixture = setup("sweep-ignored");
    let path = add_copy(&fixture, "seat1", "seat1", Some(1));
    std::fs::write(path.join(".git/info/exclude"), "secret.env\n").unwrap();
    std::fs::write(path.join("secret.env"), "not for history\n").unwrap();
    backdate_sweep(&fixture);
    let waiting = run_default(&fixture);
    assert_eq!(
        kept_reason(&waiting, &path),
        WorktreeKeptReason::IgnoredFiles,
        "ignored files that are no build output keep it: {waiting:?}"
    );
    assert!(path.join("secret.env").is_file(), "the file stays");
    assert_eq!(count_waiting(&fixture, "ignored-files"), 1, "told once");
    let told = audit_text(&fixture);
    assert!(told.contains("secret.env"), "the name is told: {told}");
    let record = sweep_record(&fixture);
    let kept = record_list(&record, "kept");
    assert_eq!(kept.len(), 1, "one kept entry: {kept:?}");
    assert_eq!(
        entry_field(&kept[0], "reason"),
        JsonValue::String("ignored-files".into())
    );
    let detail = match entry_field(&kept[0], "detail") {
        JsonValue::String(detail) => detail,
        other => panic!("detail names the files: {other:?}"),
    };
    assert_eq!(
        detail, "secret.env (16 bytes)",
        "record carries names and sizes"
    );
    let lines = audit_len(&fixture);
    let again = run_default(&fixture);
    assert_eq!(
        kept_reason(&again, &path),
        WorktreeKeptReason::IgnoredFiles,
        "still kept: {again:?}"
    );
    assert_eq!(count_waiting(&fixture, "ignored-files"), 1, "told once");
    assert_eq!(audit_len(&fixture), lines, "no second line");
    // A week on, build output or not, the copy goes.
    set_retired_days_ago(&fixture, "seat1", 8);
    let gone = run_default(&fixture);
    assert!(
        gone.removed.contains(&path),
        "after 7 days it goes: {gone:?}"
    );
}

#[test]
fn copy_sweep_build_output_goes_with_the_copy() {
    let fixture = setup("sweep-build");
    // Retired yesterday: without the build-folder rule this copy would stay.
    let path = add_copy(&fixture, "seat1", "seat1", Some(1));
    std::fs::write(path.join(".gitignore"), "target/\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "ignore target"]);
    std::fs::create_dir_all(path.join("target")).unwrap();
    std::fs::write(path.join("target/out.o"), "object\n").unwrap();
    backdate_sweep(&fixture);
    let worktrees = run_default(&fixture);
    assert!(
        worktrees.removed.contains(&path),
        "build output goes: {worktrees:?}"
    );
}

#[test]
fn copy_sweep_project_build_folders_go() {
    let fixture = setup("sweep-folders");
    let path = add_copy(&fixture, "seat1", "seat1", Some(1));
    std::fs::write(path.join(".gitignore"), "_build/\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "ignore _build"]);
    std::fs::create_dir_all(path.join("_build")).unwrap();
    std::fs::write(path.join("_build/x.o"), "object\n").unwrap();
    backdate_sweep(&fixture);
    let repo = Some(fixture.repo.to_str().unwrap().to_string());
    let waiting = run_with(&fixture, false, repo.clone(), JsonValue::Null);
    assert_eq!(
        kept_reason(&waiting, &path),
        WorktreeKeptReason::IgnoredFiles,
        "without the setting it stays: {waiting:?}"
    );
    let policy = JsonValue::Object(BTreeMap::from([(
        "limits".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "retention".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "copy_build_folders".to_string(),
                JsonValue::Array(vec![JsonValue::String("_build".to_string())]),
            )])),
        )])),
    )]));
    let gone = run_with(&fixture, false, repo, policy);
    assert!(
        gone.removed.contains(&path),
        "the project's build folders go: {gone:?}"
    );
}

#[test]
fn copy_sweep_keep_marker_holds() {
    let fixture = setup("sweep-keep");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    std::fs::write(path.join(".wefton-keep"), "").unwrap();
    backdate_sweep(&fixture);
    let held = run_default(&fixture);
    assert_eq!(
        kept_reason(&held, &path),
        WorktreeKeptReason::KeptByPerson,
        "one command keeps a copy: {held:?}"
    );
    std::fs::remove_file(path.join(".wefton-keep")).unwrap();
    let gone = run_default(&fixture);
    assert!(
        gone.removed.contains(&path),
        "without the marker it goes: {gone:?}"
    );
}

#[test]
fn copy_sweep_nested_repository_holds() {
    let fixture = setup("sweep-nested");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    // Seed the nested repository locally so submodule add does not clone it.
    let nested = path.join("sub");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    git(
        &nested,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "nested",
        ],
    );
    git(
        &path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            fixture.repo.to_str().unwrap(),
            "sub",
        ],
    );
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "submodule"]);
    backdate_sweep(&fixture);
    let held = run_default(&fixture);
    assert_eq!(
        kept_reason(&held, &path),
        WorktreeKeptReason::NestedRepository,
        "a submodule's work is in no commit of the copy: {held:?}"
    );
    assert!(path.is_dir(), "the copy stays");
}

#[test]
fn copy_sweep_unknown_seat_folder_is_kept_and_told() {
    let fixture = setup("sweep-ghost");
    let ghost = fixture.data.join("worktrees").join("p").join("ghost");
    std::fs::create_dir_all(ghost.join(".git")).unwrap();
    std::fs::write(ghost.join("work.txt"), "whose?\n").unwrap();
    // A file beside it is not a copy and stays untold.
    std::fs::write(
        fixture.data.join("worktrees").join("p").join("note.txt"),
        "not a copy\n",
    )
    .unwrap();
    backdate_sweep(&fixture);
    let waiting = run_default(&fixture);
    let kept: Vec<&KeptWorktree> = waiting
        .kept
        .iter()
        .filter(|kept| kept.path == ghost)
        .collect();
    assert_eq!(kept.len(), 1, "the folder is kept: {waiting:?}");
    assert_eq!(kept[0].reason, WorktreeKeptReason::SeatUnknown);
    assert_eq!(kept[0].agent_id, None, "no seat owns it");
    assert!(waiting.removed.is_empty(), "never removed: {waiting:?}");
    assert!(ghost.join("work.txt").is_file(), "untouched");
    assert_eq!(count_waiting(&fixture, "seat-unknown"), 1, "told once");
    let again = run_default(&fixture);
    assert!(
        again.kept.iter().any(|kept| kept.path == ghost),
        "still kept: {again:?}"
    );
    assert_eq!(count_waiting(&fixture, "seat-unknown"), 1, "told once");
    let record = sweep_record(&fixture);
    let kept = record_list(&record, "kept");
    assert!(
        kept.iter().any(|entry| {
            entry_field(entry, "reason") == JsonValue::String("seat-unknown".into())
        }),
        "recorded: {kept:?}"
    );
}

#[test]
fn copy_sweep_unsavable_copy_stays_and_record_says_why() {
    let fixture = setup("sweep-stuck");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    backdate_sweep(&fixture);
    // Not a repository, and nowhere near the copy: nothing of the copy can
    // be saved in it.
    let broken = fixture.data.join("plain");
    std::fs::create_dir_all(&broken).unwrap();
    let failed = run_with(
        &fixture,
        false,
        Some(broken.to_str().unwrap().into()),
        JsonValue::Null,
    );
    assert!(
        failed.failed.iter().any(|failure| failure.path == path),
        "the copy stays as failed: {failed:?}"
    );
    assert!(path.is_dir(), "untouched");
    assert_eq!(count_waiting(&fixture, "unsavable"), 1, "told once");
    let record = sweep_record(&fixture);
    let failures = record_list(&record, "failed");
    assert_eq!(failures.len(), 1, "one failed entry: {failures:?}");
    assert_eq!(
        entry_field(&failures[0], "path"),
        JsonValue::String(path.to_string_lossy().into_owned())
    );
    let reason = match entry_field(&failures[0], "reason") {
        JsonValue::String(reason) => reason,
        other => panic!("a reason is remembered: {other:?}"),
    };
    assert!(!reason.is_empty(), "doctor can say why");
}

#[test]
fn copy_sweep_pass_limit_defers_and_next_pass_goes_on() {
    let fixture = setup("sweep-deferred");
    for number in 0..9 {
        let agent = format!("seat{number}");
        let name = format!("copy{number}");
        add_copy(&fixture, &agent, &name, Some(20));
    }
    backdate_sweep(&fixture);
    let first = run_default(&fixture);
    assert_eq!(first.removed.len(), 8, "eight go: {first:?}");
    assert_eq!(first.kept.len(), 1, "one waits: {first:?}");
    assert_eq!(first.kept[0].reason, WorktreeKeptReason::Deferred);
    let waiting = first.kept[0].path.clone();
    assert!(waiting.is_dir(), "the deferred copy stays");
    let record = sweep_record(&fixture);
    assert!(
        record_list(&record, "kept")
            .iter()
            .any(|entry| { entry_field(entry, "reason") == JsonValue::String("deferred".into()) }),
        "deferred is remembered"
    );
    let second = run_default(&fixture);
    assert!(
        second.removed.contains(&waiting),
        "the next pass goes on: {second:?}"
    );
    assert!(second.kept.is_empty(), "nothing left: {second:?}");
}

#[test]
fn copy_sweep_crash_midway_finishes_from_the_record() {
    let fixture = setup("sweep-crash");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    std::fs::write(path.join("left.py"), "left = 1\n").unwrap();
    backdate_sweep(&fixture);
    // The folder breaks after its work was saved: the removal fails half way.
    fixture.rig.0.lock().unwrap().no_boundary = true;
    let crashed = run_default(&fixture);
    assert!(
        crashed.failed.iter().any(|failure| failure.path == path),
        "removal fails half way: {crashed:?}"
    );
    fixture.rig.0.lock().unwrap().no_boundary = false;
    // Model a later stop after the private rename, mid-unlink. An
    // intact replacement with a hold marker must stay untouched.
    let id = "removal_11111111111111111111111111111111";
    let staged = fixture.data.join(format!(".wefton-removing-{id}"));
    let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    fixture
        .rig
        .store()
        .insert(
            "retention-removal",
            &InsertRecord {
                id: "copy".into(),
                fields: [
                    ("removalId".into(), string(id)),
                    ("device".into(), number(1)),
                    ("inode".into(), number(1)),
                    ("seconds".into(), number(0)),
                    ("nanos".into(), number(0)),
                    ("directory".into(), JsonValue::Bool(true)),
                ]
                .into(),
            },
        )
        .unwrap();
    std::fs::rename(&path, &staged).unwrap();
    std::fs::remove_dir_all(staged.join(".git")).unwrap();
    git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    std::fs::write(path.join(".wefton-keep"), "mine").unwrap();
    let done = run_default(&fixture);
    assert!(!staged.exists(), "the second run finishes it: {done:?}");
    assert!(path.join(".wefton-keep").exists());
    assert!(
        fixture
            .rig
            .store()
            .get("retention-removal", "copy")
            .unwrap()
            .is_none()
    );
    let refs = git(
        &fixture.repo,
        &["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"],
    );
    assert!(
        refs.lines().next().is_some(),
        "the saved work is still there"
    );
    assert!(
        audit_text(&fixture).contains("refs/wefton/kept/"),
        "restore commands survive the crash"
    );
}

#[test]
fn copy_sweep_ignored_nested_repository_holds() {
    let fixture = setup("sweep-ignored-nested");
    let path = add_copy(&fixture, "seat1", "seat1", Some(1));
    std::fs::write(path.join(".gitignore"), "build/\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "ignore build"]);
    let nested = path.join("build/subrepo");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    git(&nested, &["config", "user.email", "nested@example.com"]);
    git(&nested, &["config", "user.name", "nested"]);
    std::fs::write(nested.join("inner.txt"), "inner work\n").unwrap();
    git(&nested, &["add", "inner.txt"]);
    git(&nested, &["commit", "-m", "inner commit"]);
    backdate_sweep(&fixture);
    let held = run_default(&fixture);
    assert_eq!(
        kept_reason(&held, &path),
        WorktreeKeptReason::NestedRepository,
        "an ignored nested repository holds the copy: {held:?}"
    );
    assert!(nested.join("inner.txt").is_file(), "nested work stays");
}

#[test]
fn copy_sweep_merge_in_progress_holds() {
    let fixture = setup("sweep-merge-head");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    let head = git(&path, &["rev-parse", "HEAD"]);
    std::fs::write(path.join(".git/MERGE_HEAD"), format!("{}\n", head.trim())).unwrap();
    backdate_sweep(&fixture);
    let held = run_default(&fixture);
    assert_eq!(
        kept_reason(&held, &path),
        WorktreeKeptReason::WorktreeStateUnknown,
        "a half-done merge holds the copy: {held:?}"
    );
    assert!(path.is_dir(), "the copy stays");
}

#[test]
fn growth_copy_keeps_index_only_work() {
    let fixture = setup("growth-index");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    backdate_sweep(&fixture);
    std::fs::write(path.join("work"), "committed\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "committed"]);
    std::fs::write(path.join("work"), "only staged\n").unwrap();
    git(&path, &["add", "work"]);
    std::fs::write(path.join("work"), "left in folder\n").unwrap();
    let result = run_default(&fixture);
    assert!(path.is_dir(), "lost staged work: {result:?}");
    assert_eq!(git(&path, &["show", ":work"]), "only staged\n");
    assert_eq!(
        std::fs::read_to_string(path.join("work")).unwrap(),
        "left in folder\n"
    );
    run_default(&fixture);
    assert_eq!(count_waiting(&fixture, "staged-changes"), 1);
}

#[test]
fn growth_copy_saved_rechecks_hold_and_new_work() {
    let fixture = setup("growth-saved");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    backdate_sweep(&fixture);
    {
        let mut memory = fixture.rig.0.lock().unwrap();
        let JsonValue::Object(row) = &mut memory.agents[0] else {
            panic!("agent row")
        };
        row.insert("copySaved".into(), JsonValue::Bool(true));
    }
    std::fs::write(path.join("new-work"), "after the stop\n").unwrap();
    std::fs::write(path.join(".wefton-keep"), "").unwrap();
    let result = run_default(&fixture);
    assert!(path.is_dir(), "old mark bypassed hold: {result:?}");
    assert_eq!(
        kept_reason(&result, &path),
        WorktreeKeptReason::KeptByPerson
    );
    std::fs::remove_file(path.join(".wefton-keep")).unwrap();
    assert!(run_default(&fixture).removed.contains(&path));
    let refs = git(
        &fixture.repo,
        &["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"],
    );
    let kept = refs.lines().next().expect("new work saved");
    assert_eq!(
        git(&fixture.repo, &["show", &format!("{kept}:new-work")]),
        "after the stop\n"
    );
}

#[cfg(unix)]
#[test]
fn copy_sweep_keeps_distinct_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = setup("sweep-bytes");
    let path = add_copy(&fixture, "seat1", "seat1", Some(20));
    let first = path.join(std::ffi::OsStr::from_bytes(b"work-\xfe"));
    let second = path.join(std::ffi::OsStr::from_bytes(b"work-\xff"));
    std::fs::write(&first, "old").unwrap();
    std::fs::write(&second, "old").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "two byte names"]);
    git(&path, &["config", "core.quotePath", "false"]);
    // These names collide if compared as lossy text. Only one is staged.
    std::fs::write(&first, "new staged").unwrap();
    git(&path, &["add", "-A"]);
    std::fs::write(&second, "new unstaged").unwrap();

    backdate_sweep(&fixture);
    let result = run_default(&fixture);
    assert!(result.removed.contains(&path), "{result:?}");
    let refs = git(
        &fixture.repo,
        &["for-each-ref", "--format=%(refname)", "refs/wefton/kept/"],
    );
    assert!(
        refs.lines().any(|name| {
            let tree = git(
                &fixture.repo,
                &["-c", "core.quotePath=true", "ls-tree", "-r", name],
            );
            tree.contains(r"work-\376")
                && tree.contains(r"work-\377")
                && git(&fixture.repo, &["show", "--format=", name]).contains("+new unstaged")
        }),
        "{refs}"
    );
}

#[cfg(unix)]
#[test]
fn copy_sweep_non_utf8_ignored_file_still_holds_copy() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = setup("sweep-ignored-bytes");
    let path = add_copy(&fixture, "seat1", "seat1", Some(1));
    std::fs::write(path.join(".git/info/exclude"), "*.tmp\n").unwrap();
    let ignored = path.join(std::ffi::OsStr::from_bytes(b"note-\xff.tmp"));
    std::fs::write(&ignored, "private draft").unwrap();
    backdate_sweep(&fixture);
    let result = run_default(&fixture);
    assert_eq!(
        kept_reason(&result, &path),
        WorktreeKeptReason::IgnoredFiles
    );
    assert!(ignored.is_file());
    let kept = record_list(&sweep_record(&fixture), "kept");
    assert_eq!(entry_field(&kept[0], "detail"), string("and 1 more"));
}

#[cfg(target_os = "linux")]
mod freshnew {
    use super::*;
    use std::fs;
    use wefton_foundation::core_path_key::fresh_worktree_leaf;
    use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};

    struct State<'a>(&'a Rig, HostFilesystemAdapter);
    impl StatePorts for State<'_> {
        fn store(&self) -> &dyn StorePort {
            self.0
        }
        fn audit(&self) -> &dyn AuditPort {
            self.0
        }
        fn filesystem(&self) -> &dyn FilesystemPort {
            &self.1
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.0
        }
        fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
            Ok(self.0)
        }
    }
    fn sweep(f: &Fixture, dry: bool) -> WorktreeRetentionResult {
        let state = State(&f.rig, host_filesystem_adapter(&f.data).unwrap());
        let request = host_request_with(
            f,
            dry,
            Some(f.repo.to_str().unwrap().into()),
            JsonValue::Null,
        );
        let result = prune_host_resources(&state, &f.rig, &Engine, &f.rig, &request).unwrap();
        let Some(HostStepOutcome::Worktrees(result)) = result.counts.get("worktrees") else {
            panic!()
        };
        result.clone()
    }

    fn sibling(f: &Fixture, n: u32, mode: &str) -> PathBuf {
        let base = git(&f.repo, &["rev-parse", "HEAD"]);
        let id = format!("fresh_{n:032x}");
        let path = f
            .data
            .join("worktrees/p")
            .join(fresh_worktree_leaf("seat", base.trim(), &id));
        let name = path.to_str().unwrap();
        if mode == "empty" {
            fs::create_dir(&path).unwrap();
        } else if mode == "init" {
            git(&f.data, &["init", "--template=", name]);
        } else if mode == "private" {
            git(
                &f.data,
                &["clone", "--no-hardlinks", f.repo.to_str().unwrap(), name],
            );
            git(&path, &["remote", "remove", "origin"]);
            git(&path, &["branch", "-m", &format!("wefton/p/{id}")]);
        } else {
            let branch = format!("wefton/fresh/{id}");
            let mut args = vec!["worktree", "add", "-b", &branch, "--", name, base.trim()];
            if mode == "pointer" {
                args.insert(2, "--no-checkout");
            }
            git(&f.repo, &args);
            if matches!(mode, "pointer" | "initializing" | "mine") {
                let reason = if mode == "mine" {
                    "mine"
                } else {
                    "initializing"
                };
                git(&f.repo, &["worktree", "lock", "--reason", reason, name]);
            }
        }
        path
    }

    #[test]
    fn removes_only_unpublished_clean_siblings_including_initializing() {
        let f = setup("fresh new 樹");
        ensure_projects_row(&f);
        let names = [
            "empty",
            "pointer",
            "initializing",
            "clean",
            "private",
            "init",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mode)| sibling(&f, i as u32, mode))
        .collect::<Vec<_>>();
        let owned = sibling(&f, 6, "clean");
        f.rig.agent_row("seat", "IDLE", Some(&owned), None, f.now);
        sweep(&f, true);
        assert!(names.iter().all(|p| p.exists()));
        let result = sweep(&f, false);
        let list = git(&f.repo, &["worktree", "list", "--porcelain", "-z"]);
        for path in names {
            assert!(
                result.removed.contains(&path),
                "missing {} from {:?}",
                path.display(),
                result.removed
            );
            assert!(!path.exists() && !list.contains(path.to_str().unwrap()));
        }
        assert!(owned.is_dir());
    }

    #[test]
    fn reports_unowned_trees_with_any_work_or_a_persons_lock() {
        let f = setup("keep-fresh");
        ensure_projects_row(&f);
        let modes = [
            "clean",
            "clean",
            "clean",
            "initializing",
            "pointer",
            "mine",
            "private",
            "empty",
        ];
        let paths = modes
            .into_iter()
            .enumerate()
            .map(|(i, m)| sibling(&f, i as u32, m))
            .collect::<Vec<_>>();
        fs::write(paths[0].join("seed.txt"), "staged").unwrap();
        git(&paths[0], &["add", "seed.txt"]);
        fs::write(paths[0].join("seed.txt"), "seed\n").unwrap();
        git(&paths[1], &["commit", "--allow-empty", "-m", "unmerged"]);
        fs::write(f.repo.join(".git/info/exclude"), "*.cache\n").unwrap();
        fs::write(paths[2].join("ignored.cache"), "ignored").unwrap();
        fs::write(paths[3].join("seed.txt"), "dirty").unwrap();
        fs::write(paths[4].join("seed.txt"), "different blob").unwrap();
        fs::write(paths[6].join("untracked"), "work").unwrap();
        fs::write(paths[7].join("untracked"), "work").unwrap();
        let result = sweep(&f, false);
        for path in paths {
            assert!(
                path.is_dir() && result.kept.iter().any(|row| row.path == path),
                "{}",
                path.display()
            );
        }
    }
}
