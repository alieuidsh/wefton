#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_foundation::core_error::JsonValue;
use wefton_review::review_copy::ReviewCopy;
use wefton_review::review_copy::SweepRequest;
use wefton_review::review_copy::sweep_stale_review_copies;
use wefton_review::review_copy_sweep::RetainedLimits;
use wefton_review::review_copy_sweep::prune_retained_review_copies;
use wefton_state_ports::store::InsertRecord;
use wefton_state_ports::store::StorePort;
use wefton_state_ports::store::StoredRecord;

const DAY_MS: u64 = 24 * 3600 * 1000;

fn sweep_now(data: &std::path::Path, max_age_ms: u64, dry_run: bool) -> SweepRequest {
    SweepRequest {
        data_dir: data.to_path_buf(),
        max_age_ms,
        now: fixed_now(),
        dry_run,
    }
}

fn set_task_state(state: &Arc<FakeState>, task: &str, task_state: &str) {
    state
        .store
        .update("tasks", task, None, &mut |stored: &mut StoredRecord| {
            stored.fields.insert(
                "state".to_string(),
                JsonValue::String(task_state.to_string()),
            );
            Ok(Some(stored.clone()))
        })
        .expect("test set task state");
}

fn seed_reviewer_run(state: &Arc<FakeState>, id: &str) {
    insert_agent(state, id, "IDLE");
    state
        .store
        .insert(
            "runs",
            &InsertRecord {
                id: format!("{id}-run"),
                fields: [
                    ("projectId", "test-project"),
                    ("agentId", id),
                    ("status", "running"),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), JsonValue::String(value.into())))
                .collect(),
            },
        )
        .unwrap();
}

fn insert_agent(state: &Arc<FakeState>, id: &str, status: &str) {
    let mut fields = BTreeMap::new();
    fields.insert(
        "projectId".to_string(),
        JsonValue::String("test-project".to_string()),
    );
    fields.insert(
        "role".to_string(),
        JsonValue::String("reviewer".to_string()),
    );
    fields.insert("status".to_string(), JsonValue::String(status.to_string()));
    state
        .store
        .insert(
            "agents",
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .expect("test agent");
}

fn stale_closed_copy(
    state: &Arc<FakeState>,
    data: &std::path::Path,
    work: &std::path::Path,
    task: &str,
) -> ReviewCopy {
    let copy = create_ok(state, data, work, task, "agent_r", 1);
    attach(state, task, &copy);
    set_task_state(state, task, "DONE");
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    copy
}

#[test]
fn t_sweep_stale_closed_copy_removed_and_audited() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_stale");
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert_eq!(sweep.removed, vec![copy.root_dir.clone()]);
    assert!(sweep.retained.is_empty());
    assert!(sweep.skipped.is_empty());
    assert!(!sweep.truncated);
    assert!(!copy.root_dir.exists());
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    assert!(audit_reasons(&state, "review.copy_removed").contains(&"stale_sweep".to_string()));
    assert!(audit_data(&state, "review.copy_retained").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_sweep_fresh_copy_kept() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_fresh", "agent_r", 1);
    attach(&state, "task_fresh", &copy);
    set_task_state(&state, "task_fresh", "DONE");
    set_mtime(&copy.root_dir, fixed_now());
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(!sweep.truncated);
    assert!(copy.root_dir.is_dir());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    assert!(audit_data(&state, "review.copy_retained").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_sweep_open_task_copy_skipped() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_open", "agent_r", 1);
    attach(&state, "task_open", &copy);
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(copy.root_dir.is_dir());
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
        "reviewed"
    );
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_sweep_live_reviewer_copy_skipped() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_live", "agent_r", 1);
    attach(&state, "task_live", &copy);
    set_task_state(&state, "task_live", "DONE");
    seed_reviewer_run(&state, "agent_r");
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(copy.root_dir.is_dir());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_sweep_dry_run_matches_real_run() {
    let state = make_state();
    let base = fresh_dir("dg rvcopy ☃ dry");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(&work).expect("test work");
    std::fs::write(work.join("review.md"), "reviewed").expect("test file");
    let first = stale_closed_copy(&state, &data, &work, "task_dry_one");
    let second = stale_closed_copy(&state, &data, &work, "task_dry_two");
    let copies = copies_of(&state);
    let dry = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, true))
        .expect("dry sweep succeeds");
    assert!(first.root_dir.is_dir(), "dry run removes nothing");
    assert!(second.root_dir.is_dir(), "dry run removes nothing");
    let real = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("real sweep succeeds");
    assert_eq!(dry.removed, real.removed);
    assert_eq!(dry.retained, real.retained);
    assert_eq!(dry.skipped, real.skipped);
    let mut removed = real.removed.clone();
    removed.sort();
    let mut expected = vec![first.root_dir.clone(), second.root_dir.clone()];
    expected.sort();
    assert_eq!(removed, expected);
    assert!(!first.root_dir.exists());
    assert!(!second.root_dir.exists());
    rm(&base);
}

#[cfg(windows)]
fn plant_escape(target: &std::path::Path, link: &std::path::Path) {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("start mklink");
    assert!(
        output.status.success(),
        "create escape junction: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(not(windows))]
fn plant_escape(target: &std::path::Path, link: &std::path::Path) {
    plant_link(target, link, true).expect("create escape symlink");
}

#[test]
fn t_sweep_symlink_escape_skipped_and_audited() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_link", "agent_r", 1);
    set_mtime(&copy.root_dir, fixed_now());
    let outside = fresh_dir("escape-target");
    std::fs::write(outside.join("secret"), "secret").expect("outside file");
    let root = data.join("review-copies");
    let name = "isolated-review-link";
    plant_escape(&outside, &root.join(name));
    let link = ordinary_fixture_path(&root).join(name);
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert!(sweep.skipped.contains(&link));
    assert!(sweep.skipped.contains(&copy.root_dir));
    assert_eq!(
        canonical_fixture_path(&link),
        canonical_fixture_path(&outside),
        "the link still points outside the review tree"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret")).expect("outside intact"),
        "secret"
    );
    let skips = audit_data(&state, "review.copy_skipped");
    assert!(
        skips.iter().any(|(_, entry)| entry.get("reason")
            == Some(&JsonValue::String("symlink_escape".to_string()))
            && entry.get("path") == Some(&JsonValue::String(link.to_string_lossy().into_owned()))),
        "escape is skipped and audited"
    );
    remove_dir_link(&link).expect("remove escape link");
    rm(&data);
    rm(&work);
    rm(&outside);
}

#[cfg(windows)]
#[test]
fn t_sweep_junction_escape_skipped_and_audited() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_junction", "agent_r", 1);
    attach(&state, "task_junction", &copy);
    let outside = fresh_dir("junction-target");
    std::fs::write(outside.join("secret"), "secret").expect("outside file");
    let link = data.join("review-copies").join("isolated-review-junction");
    plant_junction(&outside, &link).expect("test junction");
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert!(sweep.skipped.contains(&link));
    assert!(sweep.skipped.contains(&copy.root_dir));
    assert!(std::fs::symlink_metadata(&link).is_ok(), "junction remains");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret")).expect("outside intact"),
        "secret"
    );
    let expected = link.to_string_lossy().replace('\\', "/");
    let skips = audit_data(&state, "review.copy_skipped");
    assert!(
        skips.iter().any(|(_, entry)| entry.get("reason")
            == Some(&JsonValue::String("symlink_escape".to_string()))
            && matches!(entry.get("path"), Some(JsonValue::String(recorded)) if recorded.replace('\\', "/") == expected)),
        "escape is skipped and audited"
    );
    rm(&data);
    rm(&work);
    rm(&outside);
}

#[test]
fn t_sweep_retained_older_than_age_removed() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let entry = data.join("review-copies-retained").join("old-copy");
    std::fs::create_dir_all(entry.join("work")).expect("retained entry");
    std::fs::write(entry.join("payload"), "0123456789").expect("retained payload");
    set_mtime(&entry, fixed_mtime(fixed_now(), 8 * 24 * 3600));
    let entry = ordinary_fixture_path(&entry);
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert_eq!(sweep.removed, vec![entry.clone()]);
    assert!(!entry.exists());
    let removed = audit_data(&state, "review.copy_removed");
    let entry_text = entry.to_string_lossy().into_owned();
    let matching: Vec<_> = removed
        .iter()
        .filter(|(_, entry)| {
            entry.get("reason") == Some(&JsonValue::String("retained_age".to_string()))
        })
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(
        matching[0].1.get("path"),
        Some(&JsonValue::String(entry_text))
    );
    assert_eq!(
        matching[0].1.len(),
        2,
        "path and reason only, never contents"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_prune_retained_over_size_cap_removes_oldest_first() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let retained = data.join("review-copies-retained");
    for (name, age_hours) in [("entry-a", 3), ("entry-b", 1)] {
        let entry = retained.join(name);
        std::fs::create_dir_all(&entry).expect("retained entry");
        std::fs::write(entry.join("payload"), "xxx").expect("retained payload");
        set_mtime(&entry, fixed_mtime(fixed_now(), age_hours * 3600));
    }
    let retained = ordinary_fixture_path(&retained);
    let limits = RetainedLimits {
        max_age_ms: u64::MAX,
        max_bytes: 4,
        ..RetainedLimits::default()
    };
    let pruned = prune_retained_review_copies(
        &copies_of(&state),
        &sweep_now(&data, DAY_MS, false),
        &limits,
    )
    .expect("prune succeeds");
    assert_eq!(pruned.removed, vec![retained.join("entry-a")]);
    assert!(!retained.join("entry-a").exists());
    assert_eq!(
        std::fs::read_to_string(retained.join("entry-b").join("payload"))
            .expect("newer entry kept"),
        "xxx"
    );
    assert!(audit_reasons(&state, "review.copy_removed").contains(&"retained_size".to_string()));
    rm(&data);
    rm(&work);
}

#[cfg(unix)]
fn set_tree_mode(path: &std::path::Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&current).expect("test metadata");
        if metadata.is_dir() {
            let mut children: Vec<_> = std::fs::read_dir(&current)
                .expect("test list")
                .map(|entry| entry.expect("test entry").path())
                .collect();
            children.sort();
            stack.extend(children);
        }
        let mut permissions = metadata.permissions();
        let mode = permissions.mode();
        permissions.set_mode(if writable {
            mode | 0o200 | 0o100
        } else {
            mode & !0o222
        });
        std::fs::set_permissions(&current, permissions).expect("test chmod");
    }
}

fn patch_task_reviewer(state: &Arc<FakeState>, task: &str, reviewer: &str) {
    let record = state
        .store
        .get("tasks", task)
        .expect("test task read")
        .expect("test task");
    let mut fields = record.fields.clone();
    let mut copy = match fields.remove("reviewCopy") {
        Some(JsonValue::Object(copy)) => copy,
        _ => panic!("test copy missing"),
    };
    copy.insert(
        "reviewerAgentId".to_string(),
        JsonValue::String(reviewer.to_string()),
    );
    fields.insert("reviewCopy".to_string(), JsonValue::Object(copy));
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.to_string(),
                fields,
            },
        )
        .expect("test task rewrite");
}

#[test]
#[cfg(unix)]
fn t_fix1_readonly_envelope_still_removed() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_readonly");
    set_tree_mode(&copy.root_dir, false);
    let copies = copies_of(&state);
    let dry = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, true))
        .expect("dry sweep succeeds");
    assert_eq!(dry.removed, vec![copy.root_dir.clone()]);
    assert!(dry.retained.is_empty());
    let real = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("real sweep succeeds");
    assert_eq!(dry.removed, real.removed);
    assert_eq!(dry.retained, real.retained);
    assert_eq!(dry.skipped, real.skipped);
    assert!(!copy.root_dir.exists(), "envelope left behind");
    assert!(audit_reasons(&state, "review.copy_removed").contains(&"stale_sweep".to_string()));
    rm(&data);
    rm(&work);
}

#[test]
#[cfg(unix)]
fn t_fix1_descriptorless_unwritable_still_removed() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let envelope = data.join("review-copies").join("isolated-review-manual");
    std::fs::create_dir_all(envelope.join("work")).expect("manual envelope");
    std::fs::write(envelope.join("payload"), "0123456789").expect("manual payload");
    set_mtime(&envelope, fixed_mtime(fixed_now(), 25 * 3600));
    set_tree_mode(&envelope, false);
    let copies = copies_of(&state);
    let dry = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, true))
        .expect("dry sweep succeeds");
    assert_eq!(dry.removed, vec![envelope.clone()]);
    assert!(dry.retained.is_empty());
    let real = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("real sweep succeeds");
    assert_eq!(dry.removed, real.removed);
    assert_eq!(dry.retained, real.retained);
    assert_eq!(dry.skipped, real.skipped);
    assert!(!envelope.exists(), "envelope left behind");
    rm(&data);
    rm(&work);
}

#[test]
fn t_fix2_second_open_attachment_protects_copy() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_a_closed", "agent_r", 1);
    attach(&state, "task_a_closed", &copy);
    set_task_state(&state, "task_a_closed", "DONE");
    attach(&state, "task_z_open", &copy);
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(
        sweep.removed.is_empty(),
        "an open attachment must keep the copy, got {sweep:?}"
    );
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(copy.root_dir.is_dir());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_fix2_live_reviewer_on_later_attachment_protects_copy() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_a_idle", "agent_idle", 1);
    attach(&state, "task_a_idle", &copy);
    set_task_state(&state, "task_a_idle", "DONE");
    insert_agent(&state, "agent_idle", "IDLE");
    attach(&state, "task_m_busy", &copy);
    set_task_state(&state, "task_m_busy", "DONE");
    patch_task_reviewer(&state, "task_m_busy", "agent_busy");
    seed_reviewer_run(&state, "agent_busy");
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(
        sweep.removed.is_empty(),
        "a live reviewer on any attachment must keep the copy, got {sweep:?}"
    );
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(copy.root_dir.is_dir());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_fix3_oversize_file_counts_as_over_cap_without_full_read() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let retained = data.join("review-copies-retained");
    let big = retained.join("entry-big");
    std::fs::create_dir_all(&big).expect("retained entry");
    std::fs::write(big.join("payload"), vec![b'x'; 20]).expect("big payload");
    set_mtime(&big, fixed_mtime(fixed_now(), 2 * 3600));
    let retained = ordinary_fixture_path(&retained);
    let big = retained.join("entry-big");
    let small = retained.join("entry-small");
    std::fs::create_dir_all(&small).expect("retained entry");
    std::fs::write(small.join("payload"), "12345").expect("small payload");
    set_mtime(&small, fixed_mtime(fixed_now(), 3600));
    let limits = RetainedLimits {
        max_age_ms: DAY_MS,
        max_bytes: 100,
        measure_file_cap_bytes: 10,
    };
    let pruned = prune_retained_review_copies(
        &copies_of(&state),
        &sweep_now(&data, DAY_MS, false),
        &limits,
    )
    .expect("prune succeeds");
    assert_eq!(pruned.removed, vec![big.clone()]);
    assert!(
        !big.exists(),
        "entry over the per-file measure cap is evicted first"
    );
    assert_eq!(
        std::fs::read_to_string(small.join("payload")).expect("small entry kept"),
        "12345"
    );
    assert!(audit_reasons(&state, "review.copy_removed").contains(&"retained_size".to_string()));
    rm(&data);
    rm(&work);
}

#[test]
fn t_fix4_module_budget_matches_map_and_reality() {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source =
        std::fs::read_to_string(manifest.join("src/review_copy_sweep.rs")).expect("sweep source");
    let actual = source.lines().count();
    let map = std::fs::read_to_string(manifest.join("../../architecture/crate-map.json"))
        .expect("crate map");
    let needle = "\"path\": \"src/review_copy_sweep.rs\", \"budget\": ";
    let start = map.find(needle).expect("map entry") + needle.len();
    let end = map[start..]
        .find(|cell: char| !cell.is_ascii_digit())
        .expect("budget end");
    let map_budget: usize = map[start..start + end].parse().expect("map budget number");
    assert!(
        actual <= map_budget,
        "sweep module is {actual} lines but the crate map budgets {map_budget}"
    );
}

#[test]
fn t_sweep_second_run_is_noop() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_twice");
    let copies = copies_of(&state);
    let first = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("first sweep succeeds");
    assert_eq!(first.removed, vec![copy.root_dir.clone()]);
    let second = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("second sweep succeeds");
    assert!(second.removed.is_empty());
    assert!(second.retained.is_empty());
    assert!(second.skipped.is_empty());
    assert!(!second.truncated);
    rm(&data);
    rm(&work);
}

#[test]
#[cfg(windows)]
fn t_sweep_unattached_native_envelope_waits_for_teardown() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[]);
    pin_data_root(&data);
    let envelope = data
        .join("review-copies")
        .join("ISOLATED-REVIEW-NATIVE-0000000000000001");
    std::fs::create_dir_all(&envelope).expect("native envelope");
    let payload = envelope.join("payload");
    std::fs::write(&payload, "reviewed").expect("native payload");
    set_mtime(&envelope, fixed_mtime(fixed_now(), 25 * 3600));
    let copies = copies_of(&state);

    for dry_run in [true, false] {
        let sweep = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, dry_run))
            .expect("sweep succeeds");
        assert_eq!(sweep.skipped, vec![envelope.clone()]);
        assert!(sweep.removed.is_empty());
        assert!(sweep.retained.is_empty());
        assert_eq!(std::fs::read_to_string(&payload).unwrap(), "reviewed");
    }
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn a_sweep_never_removes_the_copy_of_another_project() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_stale");
    for project in ["test-project", "other-project"] {
        state
            .store
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
    }
    let other = wefton_review::review_copy::review_copies(
        state.clone(),
        "other-project".into(),
        std::sync::Arc::new(FakeClock),
    );
    let sweep = sweep_stale_review_copies(&other, &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty(), "{:?}", sweep.removed);
    assert!(copy.root_dir.is_dir());
    rm(&data);
    rm(&work);
}

#[test]
fn a_sweep_never_removes_a_foreign_copy_without_a_descriptor() {
    // The legacy path (no usable descriptor) must still refuse a copy
    // that another project's binding row names.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_stale");
    for project in ["test-project", "other-project"] {
        state
            .store
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
    }
    // The descriptor is gone (deleted, corrupt, or unreadable): the sweep can
    // no longer prove whose copy this is from the envelope alone.
    // "isolation.json" is DESCRIPTOR_NAME (pub(crate), so named literally).
    std::fs::remove_file(copy.root_dir.join("isolation.json")).expect("remove descriptor");
    let other = wefton_review::review_copy::review_copies(
        state.clone(),
        "other-project".into(),
        std::sync::Arc::new(FakeClock),
    );
    let sweep = sweep_stale_review_copies(&other, &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(
        sweep.removed.is_empty(),
        "foreign copy removed: {:?}",
        sweep.removed
    );
    assert!(copy.root_dir.is_dir());
    rm(&data);
    rm(&work);
}

#[test]
#[cfg(unix)]
fn an_aliased_root_dir_does_not_bypass_ownership() {
    // Ownership is checked on the canonical envelope name. A
    // caller-supplied root_dir that aliases another project's envelope
    // must not pass as "unclaimed".
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = stale_closed_copy(&state, &data, &work, "task_stale");
    for project in ["test-project", "other-project"] {
        state
            .store
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
    }
    let alias = data.join("review-copies").join("alias-link");
    std::os::unix::fs::symlink(&copy.root_dir, &alias).expect("alias link");
    let mut aliased = copy.clone();
    aliased.root_dir = alias;
    let other = wefton_review::review_copy::review_copies(
        state.clone(),
        "other-project".into(),
        std::sync::Arc::new(FakeClock),
    );
    let result = wefton_review::review_copy::remove_review_copy(
        &other,
        &aliased,
        wefton_review::review_copy::CopyRemovalReason::Timeout,
    );
    assert!(
        result.is_err(),
        "expected refusal for aliased foreign copy, got: {result:?}"
    );
    assert!(
        copy.root_dir.is_dir(),
        "foreign copy was removed through the alias"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn a_sweep_removes_an_unclaimed_copy_without_a_descriptor() {
    // The ownership gate must not break legitimate legacy cleanup. A
    // descriptor-less envelope that no project's binding row names (a true
    // pre-binding leftover) is still removed by the sweeping project.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    // A bare envelope directory with no descriptor and no binding row: not
    // made by create_ok/attach, claimed by nobody.
    let envelope = data.join("review-copies").join("legacy-orphan-0001");
    std::fs::create_dir_all(envelope.join("work").join("files")).expect("work dir");
    std::fs::create_dir_all(envelope.join("scratch").join("files")).expect("scratch dir");
    set_mtime(&envelope, fixed_mtime(fixed_now(), 25 * 3600));
    for project in ["test-project", "other-project"] {
        state
            .store
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
    }
    let copies = copies_of(&state);
    let sweep = sweep_stale_review_copies(&copies, &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(
        sweep.removed.contains(&envelope) || !envelope.is_dir(),
        "unclaimed legacy copy not removed: removed={:?} retained={:?} skipped={:?}",
        sweep.removed,
        sweep.retained,
        sweep.skipped
    );
    rm(&data);
    rm(&work);
}

#[test]
fn a_swapped_folder_survives_a_failed_creation_cleanup() {
    // A swap landing between the identity check and the removal must
    // not delete the victim. The cleanup removes through a verified handle
    // with an identity check, never by re-resolved path: the victim ends up
    // at the envelope path and is left alone, and nothing is quarantined.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let victim = data.join("victim");
    std::fs::create_dir_all(&victim).expect("victim");
    std::fs::write(victim.join("sentinel"), b"victim").expect("sentinel");
    swap_next_remove_tree(&victim);
    // The copy is writable, so nothing marks it read-only while it is made:
    // the creation fails at its last step, recording the binding.
    conflict_next_binding_update(&state);
    let copies = copies_of(&state);
    let result = wefton_review::review_copy::create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_swap", "agent_r", 1, 1024 * 1024),
    );
    assert!(result.is_err(), "creation must fail");
    assert!(
        !swap_hook_pending(),
        "swap hook was never consumed: the test never swapped"
    );
    let entries: Vec<_> = std::fs::read_dir(data.join("review-copies"))
        .expect("copies dir")
        .collect::<Result<_, _>>()
        .expect("copies entries");
    assert_eq!(
        entries.len(),
        1,
        "the swapped path must hold exactly the victim: {entries:?}"
    );
    assert_eq!(
        std::fs::read(entries[0].path().join("sentinel")).expect("victim sentinel"),
        b"victim",
        "a swapped folder was deleted by the cleanup"
    );
    let retained_left = std::fs::read_dir(data.join("review-copies-retained"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(
        retained_left, 0,
        "a refused swap must not quarantine the victim"
    );
    rm(&data);
    rm(&work);
}

#[test]
#[cfg(unix)]
fn a_swap_during_read_only_clear_leaves_the_victim_alone() {
    // Clear_owned_read_only verifies the envelope identity as it
    // walks: a swap landing mid-clear stops the walk instead of flipping
    // the victim's bits, and the victim is never removed or quarantined.
    use std::os::unix::fs::PermissionsExt;
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let victim = data.join("victim");
    let inner = victim.join("inner");
    std::fs::create_dir_all(&inner).expect("victim");
    std::fs::write(inner.join("sentinel"), b"victim").expect("sentinel");
    std::fs::set_permissions(
        inner.join("sentinel"),
        std::fs::Permissions::from_mode(0o444),
    )
    .expect("ro sentinel");
    std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o555)).expect("ro inner");
    swap_next_clear(&victim);
    // The copy is writable, so nothing marks it read-only while it is made:
    // the creation fails at its last step, recording the binding.
    conflict_next_binding_update(&state);
    let copies = copies_of(&state);
    let result = wefton_review::review_copy::create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_swap_clear", "agent_r", 1, 1024 * 1024),
    );
    assert!(result.is_err(), "creation must fail");
    assert!(
        !swap_clear_pending(),
        "clear swap hook was never consumed: the test never swapped"
    );
    let entries: Vec<_> = std::fs::read_dir(data.join("review-copies"))
        .expect("copies dir")
        .collect::<Result<_, _>>()
        .expect("copies entries");
    assert_eq!(
        entries.len(),
        1,
        "the swapped path must hold exactly the victim: {entries:?}"
    );
    let swapped = entries[0].path();
    assert_eq!(
        std::fs::read(swapped.join("inner").join("sentinel")).expect("victim sentinel"),
        b"victim",
        "a swapped folder was deleted by the cleanup"
    );
    assert!(
        std::fs::symlink_metadata(swapped.join("inner").join("sentinel"))
            .expect("sentinel meta")
            .permissions()
            .readonly(),
        "the clear flipped a victim's bits after the swap"
    );
    let retained_left = std::fs::read_dir(data.join("review-copies-retained"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(
        retained_left, 0,
        "a refused swap must not quarantine the victim"
    );
    make_writable_tree(&data);
    rm(&data);
    rm(&work);
}

#[test]
fn only_the_owned_removal_calls_envelope_removal() {
    // No removal path may bypass the ownership proof. The
    // envelope deletion/quarantine primitives live in review_copy.rs and are
    // called only from `remove_owned_envelope`, which takes an
    // `OwnedEnvelope` that only `check_envelope_ownership` can make.
    // Creation cleanup (archive_copy.rs) removes through the held handle
    // instead and never calls these.
    let source = include_str!("../../src/review_copy.rs");
    for primitive in ["remove_envelope(", "move_envelope("] {
        // `move_envelope(` is a suffix of `remove_envelope(`; count only
        // standalone uses.
        let uses: Vec<(usize, &str)> = source
            .match_indices(primitive)
            .filter(|(idx, _)| *idx < 2 || &source[idx - 2..*idx] != "re")
            .collect();
        assert_eq!(
            uses.len(),
            2,
            "{primitive}: expected the definition plus the single call in \
             remove_owned_envelope, found {}",
            uses.len()
        );
        let single = source
            .find("fn remove_owned_envelope")
            .expect("the single removal exists");
        let call = uses[1].0;
        assert!(
            call > single,
            "{primitive}: the call is not after remove_owned_envelope"
        );
        let between = &source[single..call];
        assert!(
            !between.contains("\nfn ") && !between.contains("\n}"),
            "{primitive}: the call is not inside remove_owned_envelope"
        );
    }
    let sweep = include_str!("../../src/review_copy_sweep.rs");
    for primitive in ["remove_envelope(", "move_envelope("] {
        assert!(
            !sweep.contains(primitive),
            "review_copy_sweep.rs calls {primitive} directly instead of the owned removal"
        );
    }
    // Creation cleanup is handle-based end to end.
    let create = include_str!("../../src/review_copy/archive_copy.rs");
    for primitive in ["remove_envelope(", "move_envelope("] {
        // Same suffix caveat as above: `move_envelope(` hides inside
        // `remove_envelope(`; count standalone uses only.
        let uses = create
            .match_indices(primitive)
            .filter(|(idx, _)| *idx < 2 || &create[idx - 2..*idx] != "re")
            .count();
        assert_eq!(
            uses, 0,
            "archive_copy.rs calls {primitive} by path instead of the held handle"
        );
    }
    assert_eq!(
        source.matches("-> Result<OwnedEnvelope").count(),
        1,
        "exactly one function may make an OwnedEnvelope"
    );
    // The proof is sealed (a struct with a private field bound to the
    // checked name), never a unit struct any module could construct.
    assert!(
        !source.contains("struct OwnedEnvelope;"),
        "OwnedEnvelope must be sealed, not a unit struct"
    );
    assert!(
        source.contains("struct OwnedEnvelope {"),
        "OwnedEnvelope must carry the checked envelope name"
    );
}

/// The drop removes no review copy; the regular sweep
/// takes a dropped task's idle copy later by its own rules — and never
/// while the reviewer's turn still runs.
#[test]
fn t_sweep_stale_dropped_copy_removed_only_when_reviewer_idle() {
    // Idle: a stale copy of a dropped task goes.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_dropped", "agent_r", 1);
    attach(&state, "task_dropped", &copy);
    set_task_state(&state, "task_dropped", "CANCELLED");
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert_eq!(sweep.removed, vec![copy.root_dir.clone()]);
    assert!(!copy.root_dir.exists(), "the idle copy goes");
    rm(&data);
    rm(&work);
    // Live: the reviewer's turn still runs, so the stale copy stays.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_dropped_live", "agent_r", 1);
    attach(&state, "task_dropped_live", &copy);
    set_task_state(&state, "task_dropped_live", "CANCELLED");
    insert_agent(&state, "agent_r", "BUSY");
    state
        .store
        .insert(
            "runner-running",
            &InsertRecord {
                id: "test-project:agent_r".to_string(),
                fields: [
                    ("project_id", "test-project"),
                    ("agent_id", "agent_r"),
                    ("message_id", "msg-1"),
                    ("run_id", "run-1"),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
                .collect(),
            },
        )
        .unwrap();
    set_mtime(&copy.root_dir, fixed_mtime(fixed_now(), 25 * 3600));
    let sweep = sweep_stale_review_copies(&copies_of(&state), &sweep_now(&data, DAY_MS, false))
        .expect("sweep succeeds");
    assert!(sweep.removed.is_empty());
    assert_eq!(sweep.skipped, vec![copy.root_dir.clone()]);
    assert!(copy.root_dir.is_dir(), "the live copy stays");
    rm(&data);
    rm(&work);
}
