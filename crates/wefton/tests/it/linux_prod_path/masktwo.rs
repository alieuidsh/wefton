//! Old states must not refuse new turns: 5,000 siblings with a red
//! file each beside the scope in agent-state, worktrees and
//! review-copies, then a turn, a review, a check and `login status`
//! through the installed program. (`projects` is covered at unit
//! level; the harness owns that folder's enumeration.)

use super::*;

/// Fifteen thousand old states with a red file each: the launch covers
/// their tops instead of listing them one by one. The tops are made private
/// like the product makes them: the seat open refuses a group-readable
/// `agent-state` before any sandbox starts.
fn plant_old_state(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    for top in ["agent-state", "worktrees", "review-copies"] {
        let dir = root.join(top);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for n in 0..5000 {
        for top in ["agent-state", "worktrees", "review-copies"] {
            let old = root.join(format!("{top}/old-{n:04}"));
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("keys.env"), b"fixture").unwrap();
        }
    }
}

#[test]
fn real_iso_masktwo_turn_with_five_thousand_old_states() {
    let mut run = start();
    plant_old_state(&run.root);
    let (worker, _reviewer, actor) = firsttask_seats(&mut run, "worker");
    let task = firsttask_ask(&run, &actor, &worker, "MASKTWO-TURN");
    run.until(&task, "state", "REPORTED");
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_masktwo_review_with_five_thousand_old_states() {
    let mut run = start();
    plant_old_state(&run.root);
    let (worker, reviewer, actor) = firsttask_seats(&mut run, "worker");
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-SLUG");
    run.until(&task, "state", "REPORTED");
    let agent = ["--project", PROJECT, "--actor", &actor];
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(agent);
    words.extend(["--reviewer", &reviewer]);
    run.typed(&words);
    let tip = run.passed(&task);
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    let mut words = vec!["review", "promote", "--task", &task];
    words.extend(agent);
    words.extend(["--expect-main", main.trim()]);
    run.typed(&words);
    assert_eq!(
        local_git(&run.sample, &["rev-parse", "main"]).trim(),
        tip,
        "{}",
        run.picture()
    );
    let tree = local_git(&run.sample, &["ls-tree", "-r", "main", "--name-only"]);
    assert!(
        tree.lines().any(|name| name == "slug.py"),
        "{tree}{}",
        run.picture()
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_masktwo_check_with_five_thousand_old_states() {
    let mut run = start();
    plant_old_state(&run.root);
    std::fs::set_permissions(&run.root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (_worker, _reviewer, actor) = firsttask_seats(&mut run, "worker");
    let out = run.typed(&["doctor", "--json"]);
    let json = out.find('{').map(|at| &out[at..]).unwrap_or(&out);
    let value: serde_json::Value = serde_json::from_str(json)
        .unwrap_or_else(|_| panic!("doctor output was not JSON: {out:.2000}"));
    assert_eq!(value["canary"]["ran"], true, "{out:.2000}");
    let faults = value["platform_faults"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !faults
            .iter()
            .any(|fault| fault["code"] == "red_list_unavailable"),
        "{out:.2000}"
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_masktwo_login_status_with_five_thousand_old_states() {
    let mut run = start();
    plant_old_state(&run.root);
    let (_worker, _reviewer, actor) = firsttask_seats(&mut run, "worker");
    let out = run.typed(&["login", "status", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["ok"], true, "{out:.2000}");
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}
