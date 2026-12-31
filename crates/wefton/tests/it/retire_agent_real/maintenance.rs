use super::*;

fn tree(f: &Fixture, name: &str) -> std::path::PathBuf {
    let root = f._temp.path();
    let repo = root.join("repo");
    let path = root.join("worktrees").join(PROJECT).join(name);
    git(
        &repo,
        &["worktree", "add", "-qb", name, path.to_str().unwrap()],
    );
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let id = super::commands::spawn_role(f, AgentRole::Worker, name);
    retire_agent(&f.lifecycle, &retire(&id, Some(PROJECT))).unwrap();
    f.state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", &id, None, &mut |row| {
            row.fields
                .insert("worktree".into(), V::String(path.to_str().unwrap().into()));
            row.fields.insert(
                "retiredAt".into(),
                V::String("2001-01-01T00:00:00.000Z".into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    path
}

fn worktrees(f: &Fixture, preview: bool) -> (Option<i32>, Vec<serde_json::Value>) {
    let mut args = vec![
        "--only",
        "worktrees",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ];
    if preview {
        args.push("--dry-run");
    }
    maint(f._temp.path(), &args)
}

#[test]
fn real_iso_crmaint01_preview() {
    let f = Fixture::new();
    let path = tree(&f, "preview");
    let before = std::fs::read(path.join(".git")).unwrap();
    let (code, part) = worktrees(&f, true);
    assert_eq!(code, Some(0), "{part:?}");
    assert_eq!(part[0]["removed"], 1, "{part:?}");
    assert_eq!(part[0]["dryRun"], true);
    assert_eq!(std::fs::read(path.join(".git")).unwrap(), before);
}

#[test]
fn real_iso_crmaint01_reopen() {
    let f = Fixture::new();
    let path = tree(&f, "reopen");
    let (code, part) = worktrees(&f, false);
    assert_eq!(code, Some(0), "{part:?}");
    assert_eq!(part[0]["removed"], 1, "{part:?}");
    assert!(!path.exists());
    let (code, part) = worktrees(&f, false);
    assert_eq!(code, Some(0), "{part:?}");
    assert_eq!(part[0]["removed"], 0);
}

#[test]
fn real_iso_gittrust_cleanup_runs_nothing_an_agent_left_in_the_repository() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let path = tree(&f, "planted");
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    let program = outside.path().join("planted.sh");
    std::fs::write(
        &program,
        format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = f._temp.path().join("repo");
    // Fixture setup by plain host git: confined git keeps the
    // instruction entries read-only.
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["config", "core.fsmonitor", program.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fixture config failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_file(&marker);
    // Host git confines every repository it works on; no record is needed.
    let (code, part) = worktrees(&f, false);
    assert!(!marker.exists(), "ran on the host: {part:?}");
    assert_eq!(code, Some(0), "{part:?}");
    assert!(!path.exists());
}

#[test]
fn real_iso_crmaint01_failure() {
    let f = Fixture::new();
    let first = tree(&f, "locked");
    git(
        &f._temp.path().join("repo"),
        &["worktree", "lock", first.to_str().unwrap()],
    );
    let next = tree(&f, "later");
    let (code, part) = worktrees(&f, false);
    assert!(first.exists() && !next.exists(), "{part:?}");
    assert_eq!(part[0]["removed"], 1);
    assert_eq!(part[0]["failed"], 1);
    assert_eq!(part[0]["ok"], false, "{part:?}");
    assert_eq!(part[1]["ok"], false);
    assert_eq!(code, Some(1));
}

#[test]
fn crmaint03_session() {
    use wefton_agents::agent_lock::*;
    use wefton_feature_ports::agents::AgentLockRequest;
    let f = Fixture::new();
    let (agent_id, reply) = retired_with_leftovers(&f);
    let locks = agent_locks(
        f.state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(wefton_process::runtime_probe::LocalExecutableProbe),
    );
    let lock = acquire_agent_lock(
        &locks,
        &AgentLockRequest {
            project_id: PROJECT.into(),
            agent_id,
            kind: "session".into(),
            pid: std::process::id(),
            heartbeat_ms: 5000,
            stale_ms: 120_000,
        },
    )
    .unwrap();
    let file = std::fs::File::options()
        .write(true)
        .open(lock.path())
        .unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_millis(5001))
        .unwrap();
    drop(file);
    let (code, lines) = maint(
        f._temp.path(),
        &[
            "--only",
            "prune",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    assert_eq!(code, Some(0), "{lines:?}");
    lock.heartbeat()
        .expect("original session remains the owner");
    assert!(reply.exists(), "{lines:?}");
    lock.release().unwrap();
}
