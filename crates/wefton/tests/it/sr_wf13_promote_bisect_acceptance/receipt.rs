//! ACCEPTANCE:
//! Prepare the persisted input for the WF13 ref and checkout tests. The
//! integration acceptance tests exercise the full command that issues it.
use super::*;
use wefton_review::integration_queue as queue;
fn put(store: &FileStore, collection: &str, id: &str, body: Value) {
    if store.get(collection, id).unwrap().is_some() {
        store
            .update(collection, id, None, &mut |r| {
                r.fields = fields(body.clone());
                Ok(Some(r.clone()))
            })
            .unwrap();
    } else {
        insert(store, collection, id, body);
    }
}

pub(super) fn seed(f: &Fixture, task: &str, oid: Option<&str>) {
    let reference = if task == TASK { INTEGRATION } else { SECOND };
    if !f
        .git_may_fail(&["show-ref", "--verify", "--quiet", reference])
        .status
        .success()
    {
        return;
    }
    let tip = f.git(&["rev-parse", reference]);
    let base = f.git(&["rev-parse", MAIN]);
    let id = queue::batch_id(reference);
    let policy = json!({"required_checks":["test"],"sandbox_checks":{"test":{"argv":["sh","test.sh"],"wall_s":30}}});
    store(&f.data)
        .update("projects", &f.project_id, None, &mut |r| {
            r.fields
                .extend(fields(json!({"policy":policy,"policyRevision":1})));
            Ok(Some(r.clone()))
        })
        .unwrap();
    f.project
        .update("tasks", task, None, &mut |row| {
            row.fields.remove("integratedBatch");
            row.fields
                .extend(fields(json!({"assignedBase":base,"tip":tip})));
            // The required check ran and passed for this report, as a
            // promoted task needs.
            let revision = match row.fields.get("reportRevision") {
                Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => {
                    *n
                }
                Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
                    n.unsigned_abs()
                }
                _ => 0,
            };
            row.fields.extend(fields(json!({
                "runnerEvidence":{"reportRevision":revision,"outcome":"passed"},
                "checks":[{"name":"test","exitCode":0},{"name":"batch","exitCode":0}]
            })));
            Ok(Some(row.clone()))
        })
        .unwrap();
    if oid != Some(&tip) {
        if let Some(row) = f.project.get(queue::BATCHES, &id).unwrap() {
            f.project
                .delete(queue::BATCHES, &id, Some(row.version))
                .unwrap();
        }
        return;
    }
    let (worker, leaf) = if task == TASK {
        (WORKER, "worker")
    } else {
        ("agent_00000000000000000000000000000019", "other")
    };
    let path = f.data.join("worktrees").join(&f.project_id).join(leaf);
    let branch =
        wefton_projects::worktree_alloc::branch_name_for(Some(leaf), &f.project_id).unwrap();
    if !path.exists() {
        f.git(&[
            "clone",
            "--quiet",
            f.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ]);
    }
    f.git_in(
        &path,
        &["fetch", "--quiet", f.repo.to_str().unwrap(), reference],
    );
    f.git_in(&path, &["checkout", "-B", &branch, &tip]);
    // Record the worktree the way agent spawn does: under the resolved data
    // root. On Linux the fixture root is already resolved; on Windows the
    // resolved form carries the verbatim (\\?\) prefix the fixture path lacks.
    let recorded = path.canonicalize().unwrap();
    put(
        &f.project,
        "agents",
        worker,
        json!({"projectId":f.project_id,"name":leaf,"role":"worker","status":"IDLE","base":base,"worktree":recorded}),
    );
    f.project
        .update("tasks", task, None, &mut |t| {
            t.fields
                .insert("assignee".into(), JsonValue::String(worker.into()));
            Ok(None)
        })
        .unwrap();
    let sequence = if task == TASK { 1 } else { 2 };
    put(
        &f.project,
        queue::QUEUE,
        task,
        json!({"task":task,"sequence":sequence,"priority":false,"projectId":f.project_id}),
    );
    let mut entries = Vec::new();
    for (n, key) in [(1, TASK), (2, TASK_TWO)] {
        if f.project.get(queue::QUEUE, key).unwrap().is_some() {
            entries.push(format!("{key}:{n}:false"))
        }
    }
    let log = f.data.join("logs/verify").join(format!("{id}.log"));
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "pass").unwrap();
    // Gate logs are recorded under the resolved data root, like the worktree.
    let log = log.canonicalize().unwrap();
    let digest = wefton_foundation::sha256_hex(b"pass");
    let policy = wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(fields(policy)));
    let check_plan =
        wefton_foundation::sha256_hex(format!("{}:{policy}", std::env::consts::OS).as_bytes());
    put(
        &f.project,
        queue::BATCHES,
        &id,
        json!({
            "projectId":f.project_id,"integrationRef":reference,"state":"ready","base":base,"stackedTip":tip,
            "members":[task],"reviewedOids":[tip],"memberBases":[base],"gateRuns":1,"resolutions":{},
            "snapshot":{"members":[[task,"review-fixture",base,tip,"REPORTED",1,null,worker]],
                "generation":0,"protected":[],"policyRevision":1,"checkPlanDigest":check_plan,"queue":entries},
            "checks":[{"id":"test","outcome":"passed","tip":tip,"attempts":1,
                "evidence":[{"log":log,"complete":true,"success":true,"infraError":false,"truncated":false,"digest":digest}]}]
        }),
    );
    if task == TASK_TWO && f.project.get(queue::BATCHES, "first").unwrap().is_some() {
        f.project
            .update(queue::BATCHES, "first", None, &mut |r| {
                if let Some(JsonValue::Object(snapshot)) = r.fields.get_mut("snapshot") {
                    snapshot.extend(fields(json!({"queue":entries})));
                }
                Ok(Some(r.clone()))
            })
            .unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_recover_checkout_across_publication_crashes() {
    if skip_unmapped_root() {
        return;
    }
    for phase in ["detach", "merge", "commit", "commit-advanced"] {
        let f = Fixture::seeded(None);
        let base = f.base.clone();
        fs::write(f.repo.join("newfile"), "published").unwrap();
        let tip = f.tip(&base, INTEGRATION, "new");
        f.approve(TASK, Some(&tip));
        f.git(&["switch", "main"]);
        let dir = f.data.join("shim");
        fs::create_dir_all(&dir).unwrap();
        // The crash marker lives in the repository (outside `.git`, ignored
        // via info/exclude): the confined shim sees its own folder read-only,
        // and Wall 2 keeps `.git` restricted to plain git data.
        let hit = f.repo.canonicalize().unwrap().join(".shim-markers/git.hit");
        let exclude = f.repo.join(".git/info/exclude");
        fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        {
            use std::io::Write as _;
            let mut ef = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&exclude)
                .unwrap();
            writeln!(ef, ".shim-markers").unwrap();
        }
        fs::create_dir_all(hit.parent().unwrap()).unwrap();
        let hit = hit.display().to_string();
        let shim = format!(
            r#"#!/bin/sh
hold() {{
  exec 9>"{hit}.lock"
  flock -x 9 || exit 1
  touch "{hit}"
  n=0
  while [ -f "$0" ] && [ ! -f "{hit}.release" ] && [ "$n" -lt 6000 ]; do sleep 0.1; n=$((n + 1)); done
}}
case "{phase} $* " in
detach*" update-ref --no-deref --stdin "*) hold; exit 1;;
merge*" merge --ff-only "*) /usr/bin/git "$@" || exit 1; hold; exit 0;;
commit*" symbolic-ref HEAD refs/heads/main "*) hold; exit 1;;
esac
exec /usr/bin/git "$@"
"#
        );
        wefton_testkit::exec_fixture::write_executable(&dir.join("git"), shim.as_bytes(), 0o755)
            .unwrap();
        let mut cmd = f
            .promote(TASK, INTEGRATION, &base, "human:operator")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            if Path::new(&hit).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(Path::new(&hit).exists(), "{phase}");
        assert!(cmd.id() > 1);
        cmd.kill().unwrap();
        cmd.wait().unwrap();
        fs::write(format!("{hit}.release"), b"release").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!("{hit}.lock"))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => break,
                Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the git shim did not finish: {phase}"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("cannot check git shim lock for {phase}: {error}"),
            }
        }
        drop(lock);
        let landed = if phase == "commit-advanced" {
            f.git(&["commit", "--allow-empty", "-m", "later main"]);
            let newer = f.git(&["rev-parse", "HEAD"]);
            f.git(&["update-ref", "refs/heads/main", &newer, &tip]);
            f.git(&["checkout", "--detach", &tip]);
            newer
        } else {
            tip.clone()
        };
        for _ in 0..3 {
            let out = f
                .promote(TASK, INTEGRATION, &base, "human:operator")
                .output()
                .unwrap();
            if out.status.success() {
                break;
            }
        }
        f.main_is(&landed);
        assert_eq!(f.git(&["branch", "--show-current"]), "main");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), landed);
        assert_eq!(f.git(&["status", "--porcelain"]), "");
    }
}
