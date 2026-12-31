#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_review::review_copy::CopyRemovalReason;
use wefton_review::review_copy::ReviewCopy;
use wefton_review::review_copy::create_review_copy;
use wefton_review::review_copy::remove_review_copy;
use wefton_review::review_copy::review_copies;
use wefton_state_ports::store::StatePorts;
use wefton_state_ports::store::StorePort;

struct Fixture {
    base: FreshDir,
    data: PathBuf,
    work: PathBuf,
}

fn fixture() -> Fixture {
    let base = fresh_dir("dg rvro 審查");
    let data = base.join("data");
    let work = base.join("repo");
    std::fs::create_dir_all(&data).expect("fixture data dir");
    std::fs::create_dir_all(&work).expect("fixture repo dir");
    git(&work, &["init", "-b", "main"]);
    Fixture { base, data, work }
}

fn create_copy(state: &Arc<FakeState>, fixture: &Fixture, task: &str, max: u64) -> ReviewCopy {
    let copies = copies_with_git(state);
    create_review_copy(
        &copies,
        &mkreq_bare(&fixture.data, &fixture.work, task, "agent_r", 1, max),
    )
    .expect("archive copy")
}

fn copy_text(copy: &ReviewCopy, name: &str) -> String {
    std::fs::read_to_string(copy.dir.join(name)).expect("copy file read")
}

#[test]
fn rvro_untracked_file_absent() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("tracked.txt", "tracked")]);
    std::fs::write(fx.work.join("extra.txt"), "untracked").expect("untracked file");
    let copy = create_copy(&state, &fx, "task_untracked", 1024 * 1024);
    assert!(
        !copy.dir.join("extra.txt").exists(),
        "untracked file copied"
    );
    assert_eq!(copy_text(&copy, "tracked.txt"), "tracked");
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_ignored_target_absent() {
    let state = make_state();
    let fx = fixture();
    git_commit(
        &fx.work,
        "base",
        &[
            (".gitignore", "/target/\n"),
            ("src/main.rs", "fn main() {}"),
        ],
    );
    std::fs::create_dir_all(fx.work.join("target")).expect("target dir");
    std::fs::write(fx.work.join("target").join("out.txt"), "build output").expect("ignored file");
    let copy = create_copy(&state, &fx, "task_ignored", 1024 * 1024);
    assert!(!copy.dir.join("target").exists(), "ignored target/ copied");
    assert_eq!(copy_text(&copy, "src/main.rs"), "fn main() {}");
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_git_dir_absent() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("tracked.txt", "tracked")]);
    let copy = create_copy(&state, &fx, "task_git", 1024 * 1024);
    assert!(!copy.dir.join(".git").exists(), ".git copied");
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_commit_content_wins_over_worktree_edit() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "v1", &[("tracked.txt", "v1")]);
    std::fs::write(fx.work.join("tracked.txt"), "v2-uncommitted").expect("worktree edit");
    let copy = create_copy(&state, &fx, "task_commit", 1024 * 1024);
    assert_eq!(
        copy_text(&copy, "tracked.txt"),
        "v1",
        "copy holds the reviewed commit content"
    );
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_the_copy_is_the_reviewers_to_change() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("a.txt", "a"), ("sub/b.txt", "b")]);
    let copy = create_copy(&state, &fx, "task_rw", 1024 * 1024);
    for name in ["a.txt", "sub/b.txt", "added_test.txt", "sub/added.txt"] {
        std::fs::write(copy.dir.join(name), "reviewer").expect(name);
    }
    std::fs::create_dir(copy.dir.join("build")).expect("build folder");
    assert_eq!(
        std::fs::read_to_string(fx.work.join("a.txt")).expect("source"),
        "a",
        "the original is out of reach"
    );
    let copies = copies_with_git(&state);
    let removal =
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds");
    assert!(removal.removed, "copy retained: {removal:?}");
    assert!(!copy.root_dir.exists(), "envelope left behind");
}

#[test]
fn rvro_tmp_dir_writable() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("a.txt", "a")]);
    let copy = create_copy(&state, &fx, "task_tmp", 1024 * 1024);
    std::fs::write(copy.tmp_dir.join("notes.txt"), "scratch").expect("tmp write");
    assert_eq!(
        std::fs::read_to_string(copy.tmp_dir.join("notes.txt")).expect("tmp read"),
        "scratch"
    );
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_descriptor_records_commit() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("a.txt", "a")]);
    let head = git_head(&fx.work);
    assert!(head.len() >= 40, "no head recorded");
    let copy = create_copy(&state, &fx, "task_desc", 1024 * 1024);
    let descriptor =
        std::fs::read_to_string(copy.root_dir.join("isolation.json")).expect("descriptor read");
    assert!(
        descriptor.contains(&head),
        "descriptor misses the commit: {descriptor}"
    );
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_symlink_rules() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("real.txt", "reviewer")]);
    stage_git_symlink(&fx.work, "in_link", "real.txt");
    std::fs::write(fx.base.join("outside-secret.txt"), "outside").expect("outside fixture");
    stage_git_symlink(&fx.work, "out_link", "../outside-secret.txt");
    stage_git_symlink(&fx.work, "git_link", ".git/HEAD");
    commit_index(&fx.work, "links");
    let can_create = crate::review_copy_fakes::probe::symlink_privilege_available();
    if !can_create {
        extra::NEXT_LINK_ERROR.with(|slot| {
            *slot.borrow_mut() = Some((ErrorCode::Forbidden, "symlink_privilege_missing".into()));
        });
    }
    let copy = create_copy(&state, &fx, "task_links", 1024 * 1024);
    if can_create {
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("in_link")).expect("link read"),
            "reviewer",
            "in-tree link broken"
        );
    } else {
        extra::NEXT_LINK_ERROR.with(|slot| {
            assert!(
                slot.borrow().is_none(),
                "the safe link reached the destination"
            );
        });
        assert!(std::fs::symlink_metadata(copy.dir.join("in_link")).is_err());
    }
    assert!(
        std::fs::symlink_metadata(copy.dir.join("out_link")).is_err(),
        "outside link copied"
    );
    assert!(
        std::fs::symlink_metadata(copy.dir.join("git_link")).is_err(),
        "git-escaping link copied"
    );
    let mut skipped = copy.skipped_symlinks.clone();
    skipped.sort();
    let expected = if can_create {
        vec!["git_link", "out_link"]
    } else {
        vec!["git_link", "in_link", "out_link"]
    };
    assert_eq!(skipped, expected);
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}

#[test]
fn rvro_no_git_runner_refused_without_copy() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "base", &[("a.txt", "a")]);
    let ports: Arc<dyn StatePorts> = state.clone();
    let copies = review_copies(ports, "test-project".to_string(), Arc::new(FakeClock));
    let error = create_review_copy(
        &copies,
        &mkreq_bare(
            &fx.data,
            &fx.work,
            "task_norunner",
            "agent_r",
            1,
            1024 * 1024,
        ),
    )
    .expect_err("copy without a git runner must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("git_runner_unavailable".to_string()))
    );
    assert!(
        error.message.contains("審查副本"),
        "missing zh-TW: {}",
        error.message
    );
    assert_eq!(
        std::fs::read_dir(fx.data.join("review-copies"))
            .expect("list")
            .count(),
        0,
        "failed copy left an envelope"
    );
}

#[test]
fn rvro_non_git_worktree_refused_without_copy() {
    let state = make_state();
    let base = fresh_dir("dg rvro nogit 審查");
    let data = base.join("data");
    let work = base.join("repo");
    std::fs::create_dir_all(&data).expect("fixture data dir");
    std::fs::create_dir_all(&work).expect("fixture work dir");
    std::fs::write(work.join("a.txt"), "a").expect("work file");
    let copies = copies_with_git(&state);
    let error = create_review_copy(
        &copies,
        &mkreq_bare(&data, &work, "task_nogit", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("copy outside a git checkout must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("worktree_not_git".to_string()))
    );
    assert!(
        error.message.contains("審查副本"),
        "missing zh-TW: {}",
        error.message
    );
    assert_eq!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("list")
            .count(),
        0,
        "failed copy left an envelope"
    );
}

#[test]
fn rvro_recorded_commit_used() {
    let state = make_state();
    let fx = fixture();
    git_commit(&fx.work, "first", &[("tracked.txt", "first")]);
    let first = git_head(&fx.work);
    git_commit(&fx.work, "second", &[("tracked.txt", "second")]);
    let artifact = JsonValue::Object(BTreeMap::from([
        (
            "format".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(2)),
        ),
        ("head".to_string(), JsonValue::String(first.clone())),
    ]));
    let review = JsonValue::Object(BTreeMap::from([("artifact".to_string(), artifact)]));
    let mut fields = BTreeMap::new();
    fields.insert("reviews".to_string(), JsonValue::Array(vec![review]));
    state
        .store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task_recorded".to_string(),
                fields,
            },
        )
        .expect("task record");
    let copy = create_copy(&state, &fx, "task_recorded", 1024 * 1024);
    assert_eq!(
        copy_text(&copy, "tracked.txt"),
        "first",
        "copy misses the recorded commit content"
    );
    let descriptor =
        std::fs::read_to_string(copy.root_dir.join("isolation.json")).expect("descriptor read");
    assert!(
        descriptor.contains(&first),
        "descriptor misses the recorded commit: {descriptor}"
    );
    let copies = copies_with_git(&state);
    remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal");
}
