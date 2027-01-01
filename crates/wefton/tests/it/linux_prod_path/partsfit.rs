//! A big change is reviewed by the reviewers that there are: one seat reads
//! the whole change, two seats take two parts, a busy seat lowers the cut,
//! a retired part reviewer is replaced, and a runner restart keeps the parts.

use super::*;

fn seat(run: &Run, who: &[&str], [name, role, runtime, model, effort]: [&str; 5]) -> String {
    let mut words = vec!["agent", "spawn"];
    words.extend(who);
    words.extend([
        "--name",
        name,
        "--role",
        role,
        "--runtime",
        runtime,
        "--model",
        model,
        "--effort",
        effort,
        "--seat",
    ]);
    run.typed(&words);
    use wefton_feature_ports::agents::AgentService;
    let mut services = compose(&run.root);
    let id = services
        .handles()
        .resolve_agent_id(name, Some(PROJECT))
        .unwrap();
    close(&mut services);
    id
}

fn lift(run: &Run, actor: &str) {
    for pool in [RUNTIME, MUSE] {
        run.typed(&[
            "runtime-hold",
            "clear",
            "--pool",
            pool,
            "--project",
            PROJECT,
            "--for",
            "2h",
            "--actor",
            actor,
        ]);
    }
}

fn leader(run: &mut Run) -> String {
    let human = ["--project", PROJECT, "--actor", "human:test"];
    run.lead = seat(run, &human, ["lead", "leader", RUNTIME, MODEL, "low"]);
    let mut words = vec!["leader", "acquire"];
    words.extend(human);
    words.extend(["--agent", &run.lead, "--ttl", "7200"]);
    run.typed(&words);
    format!("agent:{}", run.lead)
}

fn start_runner(run: &Run, actor: &str) {
    run.typed(&[
        "project",
        "limits",
        "set",
        "review.start_retry_s=1",
        "--project",
        PROJECT,
        "--actor",
        actor,
    ]);
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", actor]);
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        actor,
        "--interval",
        "0.2",
        "--daemon",
    ]);
}

fn create_and_ask(run: &Run, actor: &str, worker: &str, brief_text: &str) -> String {
    let agent = ["--project", PROJECT, "--actor", actor];
    let brief = run.root.join("brief.md");
    fs::write(&brief, brief_text).unwrap();
    let mut words = vec!["task", "create"];
    words.extend(agent);
    words.extend(["--brief-file", brief.to_str().unwrap()]);
    let task = id_in(&run.typed(&words), "task_");
    let mut words = vec!["agent", "ask"];
    words.extend(agent);
    words.extend(["--agent", worker, "--task", &task, "--tier", "T2"]);
    run.typed(&words);
    task
}

fn big_brief(hold: bool) -> String {
    let hold = if hold { " PARTSFIT-HOLD" } else { "" };
    format!(
        "TIER: T2\nGOAL: PARTSFIT-BIG{hold} change three areas.\nENTRIES: crates/part.txt\n\
         CHECKS: the files are committed.\nLIMITS: change crates, xtask and docs.\n\
         REPORT: what changed and the commit id.\n"
    )
}

fn small_hold_brief() -> &'static str {
    "TIER: T2\nGOAL: Add size. PARTSFIT-HOLD\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
     LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n"
}

fn parts_of(run: &Run, task: &str) -> Vec<(String, String)> {
    let Some(row) = run.task(task) else {
        return Vec::new();
    };
    let Some(JsonValue::Object(parts)) = row.fields.get("reviewParts") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (part, entry) in parts {
        let reviewer = match entry {
            JsonValue::Object(fields) => match fields.get("reviewer") {
                Some(JsonValue::String(id)) => id.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        out.push((part.clone(), reviewer));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn until_parts(run: &Run, task: &str, count: usize) {
    let start = Instant::now();
    loop {
        let parts = parts_of(run, task);
        if parts.len() == count && parts.iter().all(|(_, reviewer)| !reviewer.is_empty()) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "{task} never had {count} review parts{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn until_reported(run: &Run, task: &str) {
    run.until(task, "state", "REPORTED");
}

fn scratch(run: &Run, task: &str, part: Option<&str>) -> Option<PathBuf> {
    let task = run.task(task)?;
    let field = if let Some(part) = part {
        let JsonValue::Object(parts) = task.fields.get("reviewParts")? else {
            return None;
        };
        let JsonValue::Object(entry) = parts.get(part)? else {
            return None;
        };
        entry.get("copy")?
    } else {
        task.fields.get("reviewCopy")?
    };
    let JsonValue::Object(copy) = field else {
        return None;
    };
    let JsonValue::String(path) = copy.get("tmpDir")? else {
        return None;
    };
    let path = PathBuf::from(path);
    assert!(path.starts_with(run.root.join("review-copies")));
    Some(path)
}

fn wait_for(run: &Run, what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(110);
    while !ready() {
        assert!(Instant::now() < end, "{what}{} ", run.picture());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn release(run: &Run, task: &str, part: Option<&str>) {
    let scratch = scratch(run, task, part).expect("assigned review has a scratch directory");
    // Every launch resets scratch. Release only after this reviewer has
    // started and published its marker in the freshly mounted directory.
    wait_for(run, "reviewer did not enter its scratch directory", || {
        scratch.join("partsfit-ready").is_file()
    });
    fs::write(scratch.join("partsfit-go"), "go").unwrap();
}

fn part_verdict(run: &Run, task: &str, part: &str) -> Option<String> {
    let row = run.task(task)?;
    let JsonValue::Object(verdicts) = row.fields.get("reviewPartVerdicts")? else {
        return None;
    };
    let JsonValue::Object(evidence) = verdicts.get(part)? else {
        return None;
    };
    let JsonValue::String(verdict) = evidence.get("verdict")? else {
        return None;
    };
    Some(verdict.clone())
}

fn hold_before_launch(
    run: &Run,
    reviewer: &str,
) -> Box<dyn wefton_feature_ports::agents::AgentLockHandle> {
    use wefton_feature_ports::agents::{AgentLockRequest, AgentService};
    let mut services = compose(&run.root);
    let hold = services
        .handles()
        .wait_agent_lock(
            &AgentLockRequest {
                project_id: PROJECT.into(),
                agent_id: reviewer.to_owned(),
                kind: "session".into(),
                pid: std::process::id(),
                heartbeat_ms: 5_000,
                stale_ms: 300_000,
            },
            Duration::ZERO,
        )
        .unwrap();
    close(&mut services);
    hold
}

fn seed_retired(run: &Run, actor: &str, reviewer: &str) {
    let (ok, refusal) = run.command(&[
        "agent",
        "retire",
        reviewer,
        "--project",
        PROJECT,
        "--actor",
        actor,
    ]);
    assert!(!ok && refusal.contains("reviewer part"), "{refusal}");
    // The command protects an open part. Inject the retired seat to exercise
    // runner recovery when a reviewer has nevertheless disappeared.
    let mut services = compose(&run.root);
    services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", reviewer, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
}

fn no_capacity_wait(run: &Run) {
    assert!(
        !run.rows("messages")
            .iter()
            .any(|row| row.contains("waiting_capacity")),
        "waiting_capacity must not appear{}",
        run.picture()
    );
}

fn setup_reviewers(run: &mut Run, reviewers: usize) -> (String, String, Vec<String>) {
    let (actor, workers, reviewers) = setup_workers(run, reviewers, 1);
    (actor, workers[0].clone(), reviewers)
}

fn setup_workers(
    run: &mut Run,
    reviewers: usize,
    workers: usize,
) -> (String, Vec<String>, Vec<String>) {
    if reviewers > 1 {
        // A rotating Muse login serializes turns. These reviewers must be
        // able to hold separate parts while a sibling is still running.
        fs::write(
            run.root.join("logins/meta.muse/muse/auth.json"),
            br#"{"apiKey":"fixture"}"#,
        )
        .unwrap();
    }
    let actor = leader(run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let mut worker_ids = Vec::new();
    worker_ids.push(seat(run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]));
    for index in 1..workers {
        let name = format!("eng{index}");
        worker_ids.push(seat(run, &who, [&name, "worker", RUNTIME, MODEL, "medium"]));
    }
    let mut ids = Vec::new();
    for index in 0..reviewers {
        let name = format!("rev{index}");
        ids.push(seat(
            run,
            &who,
            [&name, "reviewer", MUSE, MUSE_MODEL, "high"],
        ));
    }
    lift(run, &actor);
    start_runner(run, &actor);
    (actor, worker_ids, ids)
}

#[test]
fn real_iso_partsfit_one_reviewer_reads_the_whole_change() {
    let mut run = start();
    let (actor, worker, reviewers) = setup_reviewers(&mut run, 1);
    let task = create_and_ask(&run, &actor, &worker, &big_brief(false));
    until_reported(&run, &task);
    let tip = run.passed(&task);
    let worktree = PathBuf::from(run.field("agents", &worker, "worktree").unwrap());
    let diff = local_git(&worktree, &["show", "--format=", "--numstat", &tip]);
    for file in ["crates/part.txt", "docs/part.txt", "xtask/part.txt"] {
        assert!(
            diff.lines().any(|line| line == format!("1000\t0\t{file}")),
            "{diff}"
        );
    }
    no_capacity_wait(&run);
    assert!(
        parts_of(&run, &task).is_empty(),
        "one reviewer reads the whole change{}",
        run.picture()
    );
    assert_eq!(
        run.field("tasks", &task, "reviewerAgentId").as_deref(),
        Some(reviewers[0].as_str()),
        "{}",
        run.picture()
    );
}

#[test]
fn real_iso_partsfit_two_reviewers_take_two_parts() {
    let mut run = start();
    let (actor, worker, _) = setup_reviewers(&mut run, 2);
    let brief = big_brief(false).replace("PARTSFIT-BIG", "PARTSFIT-BIG PARTSFIT-PACKET");
    let task = create_and_ask(&run, &actor, &worker, &brief);
    until_reported(&run, &task);
    until_parts(&run, &task, 2);
    run.passed(&task);
    no_capacity_wait(&run);
    let row = run.task(&task).unwrap();
    let Some(JsonValue::Array(reviews)) = row.fields.get("reviews") else {
        panic!("missing consolidated review{}", run.picture());
    };
    assert_eq!(reviews.len(), 1, "{}", run.picture());
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("invalid consolidated review");
    };
    let Some(JsonValue::Object(evidence)) = review.get("partEvidence") else {
        panic!("missing part evidence");
    };
    assert_eq!(evidence.len(), 2);
    for name in ["p1", "p2"] {
        let expected = format!("{name} reviewed by command");
        assert!(
            matches!(
                evidence.get(name),
                Some(JsonValue::Object(part))
                    if part.get("verdict") == Some(&text("PASS"))
                        && matches!(part.get("summary"), Some(JsonValue::String(summary))
                            if summary.lines().next() == Some(expected.as_str()))
            ),
            "{name} did not record its command verdict: {evidence:?}"
        );
    }
}

#[test]
fn real_iso_partsfit_three_reviewers_one_busy_take_two_parts() {
    let mut run = start();
    let (actor, workers, _) = setup_workers(&mut run, 3, 2);
    assert_ne!(workers[0], workers[1]);
    let held = create_and_ask(&run, &actor, &workers[0], small_hold_brief());
    until_reported(&run, &held);
    wait_for(&run, "first review did not enter its copy", || {
        scratch(&run, &held, None).is_some_and(|path| path.join("partsfit-ready").is_file())
    });
    let task = create_and_ask(&run, &actor, &workers[1], &big_brief(false));
    until_reported(&run, &task);
    until_parts(&run, &task, 2);
    no_capacity_wait(&run);
    assert_eq!(parts_of(&run, &task).len(), 2, "{}", run.picture());
    release(&run, &held, None);
    run.passed(&held);
    run.passed(&task);
}

#[test]
fn real_iso_partsfit_retired_reviewers_leave_three_parts_for_one_reviewer() {
    let mut run = start();
    let (actor, worker, mut reviewers) = setup_reviewers(&mut run, 3);
    reviewers.sort();
    // Retire the owners of p1 and p2 after assignment, before either turn
    // launches. A running seat cannot be retired through the CLI.
    let holds = [&reviewers[0], &reviewers[1]].map(|reviewer| hold_before_launch(&run, reviewer));
    let brief = big_brief(true).replace("PARTSFIT-HOLD", "PARTSFIT-HOLD PARTSFIT-FAIL");
    let task = create_and_ask(&run, &actor, &worker, &brief);
    until_parts(&run, &task, 3);
    let before = parts_of(&run, &task);
    let survivor = &before[2].1;
    assert_eq!(before[0].1, reviewers[0]);
    assert_eq!(before[1].1, reviewers[1]);
    let original_p1 = scratch(&run, &task, Some("p1")).unwrap();
    let original_p2 = scratch(&run, &task, Some("p2")).unwrap();
    let original_p3 = scratch(&run, &task, Some("p3")).unwrap();
    assert_ne!(original_p1, original_p2);
    assert_ne!(original_p1, original_p3);
    assert_ne!(original_p2, original_p3);
    seed_retired(&run, &actor, &before[0].1);
    seed_retired(&run, &actor, &before[1].1);
    for hold in holds {
        hold.release().unwrap();
    }
    release(&run, &task, Some("p3"));
    // The launch can replace an assigned copy if its protected paths
    // expand differently in the runner. Check the copy the survivor got.
    let entered = |id| {
        scratch(&run, &task, Some(id)).is_some_and(|path| path.join("partsfit-ready").is_file())
    };
    wait_for(
        &run,
        "p3 did not finish and free the surviving reviewer",
        || {
            part_verdict(&run, &task, "p3").as_deref() == Some("PASS")
                && parts_of(&run, &task)[0].1 == *survivor
                && entered("p1")
        },
    );
    let new_p1 = scratch(&run, &task, Some("p1")).unwrap();
    assert_ne!(new_p1, original_p1);
    assert_ne!(new_p1, original_p3);
    assert_eq!(parts_of(&run, &task)[1], before[1]);
    release(&run, &task, Some("p1"));
    wait_for(
        &run,
        "p1 FAIL did not free the surviving reviewer for p2",
        || {
            part_verdict(&run, &task, "p1").as_deref() == Some("FAIL")
                && parts_of(&run, &task)[1].1 == *survivor
                && entered("p2")
        },
    );
    assert_eq!(
        run.field("tasks", &task, "state").as_deref(),
        Some("REPORTED")
    );
    let new_p2 = scratch(&run, &task, Some("p2")).unwrap();
    assert_ne!(new_p2, original_p2);
    assert_ne!(new_p2, new_p1);
    assert_ne!(new_p2, original_p3);
    assert_eq!(part_verdict(&run, &task, "p3").as_deref(), Some("PASS"));
    let interim = run.task(&task).unwrap();
    assert!(interim.fields.get("reviews").is_none_or(|reviews| {
        matches!(reviews, JsonValue::Array(entries) if entries.is_empty())
    }));
    release(&run, &task, Some("p2"));
    wait_for(&run, "all three parts did not settle into a FAIL", || {
        let Some(row) = run.task(&task) else {
            return false;
        };
        let Some(JsonValue::Array(reviews)) = row.fields.get("reviews") else {
            return false;
        };
        reviews.iter().any(|review| {
            let JsonValue::Object(review) = review else { return false };
            let Some(JsonValue::Object(evidence)) = review.get("partEvidence") else { return false };
            review.get("verdict") == Some(&text("FAIL"))
                && [("p1", "FAIL"), ("p2", "PASS"), ("p3", "PASS")].iter().all(|(part, verdict)| {
                    matches!(evidence.get(*part), Some(JsonValue::Object(entry))
                        if entry.get("verdict") == Some(&text(verdict)) && entry.get("reviewer") == Some(&text(survivor)))
                })
        })
    });
    // Use the requests captured before settlement, so an earlier assignment
    // to a retired seat cannot satisfy a replacement notice.
    let name = run.field("agents", survivor, "name").unwrap();
    let parts = wefton_review::review::parts::parts_state(&interim.fields).unwrap();
    assert_eq!(parts.parts.len(), 3);
    let mut services = compose(&run.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    for (position, part) in (1..=3).zip(parts.parts) {
        assert_eq!(part.part, format!("p{position}"));
        let notice = store
            .get(
                "messages",
                &format!("review-part-assigned:{}", part.request),
            )
            .unwrap()
            .unwrap();
        assert_eq!(notice.fields["to"], text(&run.lead));
        let JsonValue::Object(body) = &notice.fields["body"] else {
            panic!("missing notice body")
        };
        let expected = format!("Review of task {task}: part {position} of 3 with {name} /");
        assert!(
            matches!(&body["text"], JsonValue::String(s) if s.starts_with(&expected)),
            "{body:?}"
        );
    }
    close(&mut services);
    no_capacity_wait(&run);
}

#[test]
fn real_iso_partsfit_runner_restart_between_two_parts() {
    let mut run = start();
    let (actor, worker, reviewers) = setup_reviewers(&mut run, 2);
    let later = reviewers.iter().max().unwrap();
    let hold = hold_before_launch(&run, later);
    let task = create_and_ask(&run, &actor, &worker, &big_brief(true));
    until_parts(&run, &task, 2);
    let before = parts_of(&run, &task);
    assert_eq!(&before[1].1, later);
    release(&run, &task, Some("p1"));
    wait_for(&run, "p1 did not finish before restart", || {
        part_verdict(&run, &task, "p1").as_deref() == Some("PASS")
    });
    wait_for(&run, "runner did not stop between parts", || {
        let (stopped, text) =
            run.command(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
        // Stop records the stopped intent before waiting for the old holder.
        // Under load that holder can take longer than one CLI wait to exit.
        assert!(
            stopped || text.contains("reason=process_still_alive"),
            "{text}"
        );
        stopped
    });
    hold.release().unwrap();
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.2",
        "--daemon",
    ]);
    release(&run, &task, Some("p2"));
    run.passed(&task);
    no_capacity_wait(&run);
    assert_eq!(parts_of(&run, &task), before, "{}", run.picture());
}

/// A finished sibling survives a vendor death in the second part. Scratch
/// belongs to one attempt, so only the interrupted launch sees the cut.
#[test]
fn real_iso_partsfit_goeson_review_part_dies_after_sibling_verdict() {
    let check = r#"        if not os.path.exists("/tmp/partsfit-go"):"#;
    let vendor = VENDOR.replace(
        check,
        &format!(
            "        if os.path.exists('/tmp/goeson-exit'):\n            sys.exit(24)\n{check}"
        ),
    );
    assert_ne!(vendor, VENDOR);
    let mut run = start_with_vendor(&vendor, None);
    let (actor, worker, _) = setup_reviewers(&mut run, 2);
    let task = create_and_ask(&run, &actor, &worker, &big_brief(true));
    until_parts(&run, &task, 2);
    let before = parts_of(&run, &task);
    let Some(JsonValue::Object(parts)) = run.task(&task).unwrap().fields.remove("reviewParts")
    else {
        panic!("missing parts")
    };
    let request = |name: &str| {
        let JsonValue::Object(entry) = &parts[name] else {
            panic!("invalid part")
        };
        let JsonValue::String(id) = &entry["request"] else {
            panic!("invalid request")
        };
        id.clone()
    };
    let first = request("p1");
    let second = request("p2");
    let read = |id: &str| {
        let mut services = compose(&run.root);
        let row = wefton_feature_ports::request::load(
            services
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap(),
            id,
        )
        .unwrap();
        close(&mut services);
        row
    };
    release(&run, &task, Some("p1"));
    wait_for(&run, "sibling has no verdict", || {
        part_verdict(&run, &task, "p1").as_deref() == Some("PASS")
    });
    let tmp = scratch(&run, &task, Some("p2")).unwrap();
    wait_for(&run, "p2 did not start", || {
        tmp.join("partsfit-ready").is_file()
    });
    fs::write(tmp.join("goeson-exit"), b"exit").unwrap();
    fs::write(tmp.join("partsfit-go"), b"go").unwrap();
    wait_for(&run, "p2 did not resume", || {
        let r = read(&second).unwrap();
        assert!(r.starts.len() <= 2, "extra p2 start: {r:?}");
        r.starts.len() == 2 && r.state == wefton_contracts::request::State::Runs
    });
    assert_eq!(part_verdict(&run, &task, "p1").as_deref(), Some("PASS"));
    assert_eq!(read(&first).unwrap().starts.len(), 1);
    assert_eq!(read(&second).unwrap().part.as_deref(), Some("p2"));
    wait_for(&run, "stale scratch from the first p2 attempt", || {
        scratch(&run, &task, Some("p2")).is_some_and(|dir| {
            !dir.join("goeson-exit").exists() && dir.join("partsfit-ready").is_file()
        })
    });
    release(&run, &task, Some("p2"));
    run.passed(&task);
    assert_eq!(parts_of(&run, &task), before);
    let done = read(&second).unwrap();
    assert_eq!(done.state, wefton_contracts::request::State::Done);
    assert_eq!(done.starts.len(), 2);
    let mut services = compose(&run.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(store, PROJECT).unwrap();
    let attempts = wefton_usage::budget::attempts_for_message_with_held_lock(
        &lock,
        store,
        PROJECT,
        MUSE,
        &done.agent_id,
        &second,
    )
    .unwrap();
    lock.release().unwrap();
    close(&mut services);
    assert_eq!(
        attempts.iter().map(|a| a.key.attempt).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[path = "batchlead.rs"]
mod batchlead;
