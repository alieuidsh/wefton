//! A review nobody can take yet starts by itself, through the runner and the
//! stand-ins: when a seat of another vendor appears, and when a held one comes
//! free.

use super::*;

#[path = "review_waits/dispatch_plans.rs"]
mod dispatch_plans;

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
    id_in(&run.typed(&words), "agent_")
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

/// A task given to `worker`, a runner beside it, until the worker reported.
fn reported(run: &Run, actor: &str, worker: &str) -> String {
    let agent = ["--project", PROJECT, "--actor", actor];
    let brief = run.root.join("brief.md");
    fs::write(
        &brief,
        "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
         LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n",
    )
    .unwrap();
    let mut words = vec!["task", "create"];
    words.extend(agent);
    words.extend(["--brief-file", brief.to_str().unwrap(), "--tier", "T2"]);
    let task = id_in(&run.typed(&words), "task_");
    // A failed start retries after 1s here instead of 60s: the tests would
    // otherwise wait minutes for the runner's own retry.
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
    // The auto-started daemon runs 10s rounds; this test wants 0.5s ones,
    // so stop it (confirmed stopped) and start an owned one before any work
    // queues. Neither command queues work, so nothing re-ensures the 10s
    // daemon in between.
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", actor]);
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        actor,
        "--interval",
        "0.5",
        "--daemon",
    ]);
    let mut words = vec!["agent", "ask"];
    words.extend(agent);
    words.extend(["--agent", worker, "--task", &task]);
    run.typed(&words);
    run.until(&task, "state", "REPORTED");
    task
}

fn wish_tries(run: &Run, task: &str) -> u64 {
    run.task(task)
        .as_ref()
        .and_then(|row| row.fields.get("reviewSeatWait"))
        .and_then(|wish| match wish {
            JsonValue::Object(wish) => match wish.get("tries") {
                Some(JsonValue::Number(JsonNumber::Unsigned(tries))) => Some(*tries),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or(0)
}

fn not_reviewed(run: &Run, actor: &str, task: &str) {
    // The runner counts every round it looks at the wish; a queued
    // review without a wish leaves no such count, so the daemon's own
    // finished rounds cover that case. Either way the wait ends on
    // observed looks, however slow the loaded daemon is; the bound
    // below only fails a runner that never looks at all.
    let before = run.runner_daemon(actor);
    assert!(
        before.contains("running"),
        "runner up, daemon line: {before:?}{}",
        run.picture()
    );
    let (_, first_rounds) = run.daemon_rounds(actor);
    let start = std::time::Instant::now();
    loop {
        let looks = wish_tries(run, task);
        let (_, rounds) = run.daemon_rounds(actor);
        let finished = rounds.saturating_sub(first_rounds);
        if looks >= 3 || finished >= 6 {
            break;
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(600),
            "runner never looked (looks {looks}, rounds {finished}){}",
            run.picture()
        );
        assert!(
            !run.rows("review-records")
                .iter()
                .any(|row| row.contains(task)),
            "reviewed too early{}",
            run.picture()
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(
        !run.rows("review-records")
            .iter()
            .any(|row| row.contains(task)),
        "reviewed too early{}",
        run.picture()
    );
}

#[test]
fn real_iso_a_review_without_a_seat_starts_when_one_appears() {
    let mut run = start();
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let crev = seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    // Unanswered before the report (the shared seed answers it, and
    // this test is about the seat wait): the runner's own auto-review
    // must see it too, or it assigns under the seed first.
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let task = reported(&run, &actor, &eng);
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &crev]);
    let (ok, said) = run.command(&words);
    assert!(
        ok && !said.contains("error:") && said.contains("seat"),
        "{said}{}",
        run.picture()
    );
    assert!(
        run.rows("tasks")
            .iter()
            .any(|row| row.contains(&task) && row.contains("reviewSeatWait")),
        "{}",
        run.picture()
    );
    not_reviewed(&run, &actor, &task);
    // The command the leader was given makes the seat.
    let command = said
        .split('`')
        .find(|part| part.starts_with("wefton agent spawn "))
        .unwrap_or_else(|| panic!("no command in {said}"));
    run.typed(&command.split(' ').skip(1).collect::<Vec<_>>());
    run.passed(&task);
}

#[test]
fn real_iso_a_review_waits_for_a_held_seat_and_starts_when_it_comes_free() {
    let mut run = start();
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    let meng = seat(&run, &who, ["meng", "worker", MUSE, MUSE_MODEL, "high"]);
    let rev = seat(&run, &who, ["rev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    lift(&run, &actor);
    let task = reported(&run, &actor, &meng);
    save_reading(&run.root, &eng, 96.0, 0);
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &rev]);
    let (ok, receipt) = run.command(&words);
    assert!(
        ok && !receipt.contains("has no effort set") && !receipt.contains("unresolved_effort"),
        "{receipt}"
    );
    not_reviewed(&run, &actor, &task);
    lift(&run, &actor);
    run.passed(&task);
}

#[test]
fn real_iso_a_hand_assignment_sees_a_signed_out_vendor() {
    let mut run = start();
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let crev = seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    let task = reported(&run, &actor, &eng);
    // Back to unanswered (the shared seed answers it, and this
    // test is about the wait).
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    // Signed out = no holder file in wefton's own store.
    let _ = fs::remove_file(run.root.join("logins/meta.muse/muse/auth.json"));
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &crev]);
    // A signed-out vendor is not another vendor: the review waits for
    // the answer, naming the exact way back.
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("may a vendor review its own work")
            && said.contains("wefton login muse"),
        "{said}{}",
        run.picture()
    );
    // Changing the answer also frees the runner to fulfil the pending
    // request. Keep that automatic assignment out of this manual one.
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    let status = run.typed(&[
        "runner",
        "status",
        "--json",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let status: Value = serde_json::from_str(&status).unwrap();
    assert!(
        status
            .get("daemon")
            .is_some_and(|daemon| daemon.is_null() || daemon["alive"] == false),
        "{status}"
    );
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "off",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    run.typed(&words);
    assert!(
        run.rows("messages")
            .iter()
            .any(|row| row.contains("wefton login muse")),
        "{}",
        run.picture()
    );
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.5",
        "--daemon",
    ]);
    run.passed(&task);
}

/// A review that cannot be started says so once, and starts by itself when the reason
/// is gone.
#[test]
fn real_iso_a_review_that_cannot_start_is_told_once_and_starts_by_itself() {
    let mut run = start();
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let rev = seat(&run, &who, ["rev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    lift(&run, &actor);
    let limit = |value: &str| {
        run.typed(&[
            "project",
            "limits",
            "set",
            value,
            "--project",
            PROJECT,
            "--actor",
            &actor,
        ]);
    };
    // Before the report: the runner asks for the review by itself as soon as
    // the task is reported, so a limit that comes later meets a review that
    // has begun already. This is the first failed try.
    limit("review.copy_max_bytes=1");
    let task = reported(&run, &actor, &eng);
    run.until_told();
    assert_eq!(run.told_count(), 1, "{}", run.picture());
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &rev]);
    // The second try, by hand: refused with the reason, not told again.
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("review.copy_max_bytes"),
        "{said}{}",
        run.picture()
    );
    assert_eq!(run.told_count(), 1, "{}", run.picture());
    let (_, shown) = run.command(&[
        "task",
        "show",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--json",
    ]);
    assert!(shown.contains("reviewSeatWait"), "{shown}");
    let (_, status) = run.command(&["runner", "status", "--project", PROJECT, "--actor", &actor]);
    assert!(status.contains("review not started"), "{status}");
    not_reviewed(&run, &actor, &task);
    limit("review.copy_max_bytes=100000000");
    // The runner retries 1s after the last failed try here (the tests set
    // review.start_retry_s=1); passed() waits for the PASS itself.
    run.passed(&task);
}

/// The reviewer's three probes through the installed program: one CLI
/// run per R3 finding, each pasting the printed commands verbatim.
fn sign_out_muse(run: &Run) {
    // Signed out = no holder file in wefton's own store.
    let _ = fs::remove_file(run.root.join("logins/meta.muse/muse/auth.json"));
}

fn sign_in_muse(run: &Run) {
    // Signed in = a holder file with private rights.
    use std::os::unix::fs::PermissionsExt;
    let fixture = run.root.join("logins/meta.muse/muse/auth.json");
    let logins = run.root.join("logins");
    fs::create_dir_all(fixture.parent().unwrap()).unwrap();
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(logins.join("meta.muse"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(fixture.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&fixture, "{}").unwrap();
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o600)).unwrap();
}

fn paste(run: &Run, command: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().collect();
    assert_eq!(words.first().copied(), Some("wefton"), "{command}");
    run.typed(&words[1..])
}

fn backticked(said: &str, prefix: &str) -> String {
    said.split('`')
        .find(|part| part.starts_with(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}...` in {said}"))
        .to_string()
}

/// A second vendor set up (but seatless) after an unanswered
/// wait never assigns the same vendor: the review waits and names the
/// seat command, and the new vendor reviews once its seat exists.
#[test]
fn real_iso_probe_second_vendor_without_seat_never_assigns_same() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let crev = seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    // Unanswered before the report: the runner's own auto-review must
    // see it too, or it assigns under the shared seed (off) first and
    // the hand assignments below only re-ask.
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let task = reported(&run, &actor, &eng);
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &crev]);
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("may a vendor review its own work"),
        "{said}{}",
        run.picture()
    );
    let mut services = compose(&run.root);
    services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("tasks", &task, None, &mut |row| {
            let Some(JsonValue::Object(wish)) = row.fields.get_mut("reviewSeatWait") else {
                panic!("missing reviewer wait");
            };
            wish.insert("since".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    // The second printed command (another vendor), taken after the
    // wait began: signed in, but with no reviewer seat yet.
    sign_in_muse(&run);
    let (ok, said) = run.command(&words);
    assert!(
        ok && !said.contains("error:"),
        "expected a seat wait: {said}{}",
        run.picture()
    );
    assert!(
        said.contains("wefton agent spawn ") && said.contains("Make one"),
        "no seat command: {said}{}",
        run.picture()
    );
    let spawn = backticked(&said, "wefton agent spawn ");
    assert!(
        run.rows("messages").iter().any(|row| row.contains(&spawn)),
        "the second vendor's seat command never reached the leader{}",
        run.picture()
    );
    assert!(
        !run.rows("review-records")
            .iter()
            .any(|row| row.contains(&task)),
        "reviewed too early{}",
        run.picture()
    );
    // The command the leader was given makes the seat; the new vendor
    // reviews across vendors.
    paste(&run, &spawn);
    run.passed(&task);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("cross_vendor"),
        "{}",
        run.picture()
    );
}

#[test]
fn real_iso_dispatch_launch_runs_reviewer_after_yes() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let who = ["--project", PROJECT, "--actor", actor.as_str()];
    // Leave this T2 review for the explicit launch command.
    for (key, value) in [("review.mode", "t3-only"), ("review.diversity", "auto")] {
        run.typed(&[&["settings", "set", key, value][..], &who].concat());
    }
    let brief = "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
                 LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n";
    let plan = run.typed(
        &[
            &[
                "dispatch",
                "plan",
                "--tier",
                "T2",
                "--goal",
                brief,
                "--file",
                "textkit/size.py",
            ][..],
            &who,
            &["--json"],
        ]
        .concat(),
    );
    let plan: serde_json::Value = serde_json::from_str(plan.trim()).unwrap();
    assert_eq!(plan["reviewer"]["runtime"], "", "{plan}");
    let plan_id = plan["plan_id"].as_str().unwrap();
    run.typed(
        &[
            &["runner", "start", "--interval", "0.5", "--daemon"][..],
            &who,
        ]
        .concat(),
    );
    let worker = run.typed(
        &[
            &["dispatch", "launch", "--plan", plan_id, "--role", "worker"][..],
            &who,
        ]
        .concat(),
    );
    let task = id_in(&worker, "task_");
    run.until(&task, "state", "REPORTED");
    let yes = backticked(
        plan["reviewer"]["reason"].as_str().unwrap(),
        "wefton settings set review.diversity prefer",
    );
    paste(&run, &yes);
    run.typed(
        &[
            &[
                "dispatch", "launch", "--plan", plan_id, "--role", "reviewer",
            ][..],
            &who,
        ]
        .concat(),
    );
    run.passed(&task);
    let reviewer = run.field("tasks", &task, "reviewerAgentId").unwrap();
    dispatch_plans::completed(&run, plan_id, &task, &reviewer);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("same_vendor"),
        "{}",
        run.picture()
    );
}

/// A runner turn that takes the chain number the
/// reviewer's `dispatch launch` staged loses the launch's first publish;
/// the installed launch runs again on the fresh head: one reviewer start,
/// no raw store text, both links in the chain.
/// Needs the `test-runtime` hooks in the driven binary (the staging pause
/// answers `WEFTON_TEST_DISPATCH_STAGE_PAUSE` only then; without them no
/// `staged` file is ever written), so the test exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_dispatch_launch_rival_chain_move_starts_once() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let who = ["--project", PROJECT, "--actor", actor.as_str()];
    // Leave this T2 review for the explicit launch command.
    for (key, value) in [("review.mode", "t3-only"), ("review.diversity", "auto")] {
        run.typed(&[&["settings", "set", key, value][..], &who].concat());
    }
    let brief = "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
                 LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n";
    let plan = run.typed(
        &[
            &[
                "dispatch",
                "plan",
                "--tier",
                "T2",
                "--goal",
                brief,
                "--file",
                "textkit/size.py",
            ][..],
            &who,
            &["--json"],
        ]
        .concat(),
    );
    let plan: serde_json::Value = serde_json::from_str(plan.trim()).unwrap();
    let plan_id = plan["plan_id"].as_str().unwrap();
    run.typed(
        &[
            &["runner", "start", "--interval", "0.5", "--daemon"][..],
            &who,
        ]
        .concat(),
    );
    let worker = run.typed(
        &[
            &["dispatch", "launch", "--plan", plan_id, "--role", "worker"][..],
            &who,
        ]
        .concat(),
    );
    let task = id_in(&worker, "task_");
    run.until(&task, "state", "REPORTED");
    let yes = backticked(
        plan["reviewer"]["reason"].as_str().unwrap(),
        "wefton settings set review.diversity prefer",
    );
    paste(&run, &yes);
    // Forced order: pause the reviewer's launch after it stages the
    // seal's chain entry; a runner-shaped direct turn takes the staged
    // number; then release the launch into its retry.
    let pause = run.root.join("dispatch-pause");
    fs::create_dir_all(&pause).unwrap();
    let rival_root = run.root.clone();
    let rival_pause = pause.clone();
    let rival_task = task.clone();
    // When launch returns, no later stage can race this command. Wake the
    // rival even on early refusal so the assertions report the CLI output.
    let (launch, finished) = std::sync::mpsc::channel::<()>();
    let rival = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while !rival_pause.join("staged").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the launch never staged its seal"
            );
            if !matches!(
                finished.recv_timeout(Duration::from_millis(10)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
        }
        let mut services = compose(&rival_root);
        let inputs = services.state_inputs().unwrap();
        let store = inputs.state.project_store(PROJECT).unwrap();
        let mut fields = std::collections::BTreeMap::from([
            (
                "projectId".to_string(),
                JsonValue::String(PROJECT.to_string()),
            ),
            (
                "taskIds".to_string(),
                JsonValue::Array(vec![JsonValue::String(rival_task.clone())]),
            ),
            (
                "turnId".to_string(),
                JsonValue::String("turn-rival-1".to_string()),
            ),
            (
                "status".to_string(),
                JsonValue::String("completed".to_string()),
            ),
        ]);
        let body_hash = wefton_state_ports::store::ledger_chain::chain_body_hash(&fields).unwrap();
        fields.insert(
            "ledgerBodyHash".to_string(),
            JsonValue::String(body_hash.clone()),
        );
        wefton_state_ports::store::ledger_chain::commit_chained(
            store,
            wefton_state_ports::store::AuditedChange::Insert {
                collection: "host-run-records".to_string(),
                record: wefton_state_ports::store::InsertRecord {
                    id: "turn-rival-1".to_string(),
                    fields,
                },
            },
            "host-run-records",
            "turn-rival-1",
            &body_hash,
            &[(rival_task.as_str(), "turn")],
        )
        .expect("the rival turn commits");
        close(&mut services);
        fs::write(rival_pause.join("rivaled"), "rivaled\n").unwrap();
        fs::write(rival_pause.join("release"), "release\n").unwrap();
    });
    let words: Vec<&str> = [
        &[
            "dispatch", "launch", "--plan", plan_id, "--role", "reviewer",
        ][..],
        &who,
    ]
    .concat();
    let (ok, said) = run.command_with(&words, |command| {
        command.env("WEFTON_TEST_DISPATCH_STAGE_PAUSE", &pause);
    });
    drop(launch);
    rival.join().unwrap();
    assert!(
        pause.join("staged").exists(),
        "the launch staged its seal: {said}{}",
        run.picture()
    );
    assert!(
        pause.join("rivaled").exists(),
        "the rival took the staged number: {said}{}",
        run.picture()
    );
    assert!(
        ok,
        "the launch runs again on the lost number: {said}{}",
        run.picture()
    );
    assert!(
        !said.contains("already exists") && !said.contains("ledger-chain/"),
        "no raw store text: {said}"
    );
    // One reviewer start on the retried number: the seal's entry stands
    // after the rival's, and exactly one run carries the request.
    let mut services = compose(&run.root);
    let inputs = services.state_inputs().unwrap();
    let store = inputs.state.project_store(PROJECT).unwrap();
    let mut rival_seq = None;
    let mut seal_seq = None;
    for row in store.list("ledger-chain", &|_| true).unwrap() {
        if row.fields.get("task_id") != Some(&JsonValue::String(task.clone())) {
            continue;
        }
        let Some(JsonValue::Number(JsonNumber::Unsigned(seq))) = row.fields.get("seq") else {
            continue;
        };
        if row.fields.get("kind") == Some(&JsonValue::String("turn".to_string()))
            && row.fields.get("source_id") == Some(&JsonValue::String("turn-rival-1".to_string()))
        {
            rival_seq = Some(*seq);
        }
        if row.fields.get("kind") == Some(&JsonValue::String("attribution".to_string())) {
            seal_seq = Some(*seq);
        }
    }
    let (rival_seq, seal_seq) = (
        rival_seq.expect("the rival link is chained"),
        seal_seq.expect("the seal link is chained"),
    );
    assert!(
        seal_seq > rival_seq,
        "the seal took a later number after losing {rival_seq}"
    );
    let assigned = store.get("tasks", &task).unwrap().unwrap();
    let request = assigned
        .fields
        .get("reviewRequestMessageId")
        .and_then(|id| match id {
            JsonValue::String(id) => Some(id.clone()),
            _ => None,
        })
        .expect("the task carries its review request");
    let starts = store
        .list("runs", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.fields.get("requestMessageId") == Some(&JsonValue::String(request.clone()))
        })
        .count();
    close(&mut services);
    assert_eq!(starts, 1, "one reviewer start, not two");
    run.passed(&task);
    let reviewer = run.field("tasks", &task, "reviewerAgentId").unwrap();
    dispatch_plans::completed(&run, plan_id, &task, &reviewer);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("same_vendor"),
        "{}",
        run.picture()
    );
}

/// After yes, another vendor is taken again as soon as one
/// can review.
#[test]
fn real_iso_probe_after_yes_another_vendor_is_taken_again() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let crev = seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    // Unanswered before the report: the runner's own auto-review must
    // see it too, or it assigns under the shared seed (off) first.
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let task = reported(&run, &actor, &eng);
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(["--project", PROJECT, "--actor", &actor]);
    words.extend(["--reviewer", &crev]);
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("may a vendor review its own work"),
        "{said}{}",
        run.picture()
    );
    // The runner is stopped while the answer and the seat land, so the
    // hand assignment below is what decides.
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    paste(
        &run,
        &backticked(&said, "wefton settings set review.diversity prefer"),
    );
    sign_in_muse(&run);
    let mrev = seat(&run, &who, ["mrev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    let _ = run.typed(&words);
    assert_eq!(
        run.field("tasks", &task, "reviewerAgentId").as_deref(),
        Some(mrev.as_str()),
        "{}",
        run.picture()
    );
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("cross_vendor"),
        "{}",
        run.picture()
    );
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.5",
        "--daemon",
    ]);
    run.passed(&task);
}

/// With no reviewer seat, the answer is told the seat command
/// (a new kind of notice), not dropped by the once-only question.
#[test]
fn real_iso_probe_no_seat_answer_tells_the_seat_command() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    let task = reported(&run, &actor, &eng);
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    // No reviewer seat and no --reviewer: the question waits with its
    // two commands.
    let words = [
        "review",
        "assign",
        "--task",
        task.as_str(),
        "--project",
        PROJECT,
        "--actor",
        actor.as_str(),
    ];
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("may a vendor review its own work"),
        "{said}{}",
        run.picture()
    );
    assert!(
        !said.contains("wefton agent spawn "),
        "a seat command before the answer: {said}{}",
        run.picture()
    );
    paste(
        &run,
        &backticked(&said, "wefton settings set review.diversity prefer"),
    );
    // After the answer the same ask names the seat command, and the
    // leader's inbox holds it: a new kind of notice is told.
    let (ok, said) = run.command(&words);
    assert!(
        ok && !said.contains("error:"),
        "expected a wait with no seat: {said}{}",
        run.picture()
    );
    let spawn = backticked(&said, "wefton agent spawn ");
    assert!(
        run.rows("messages")
            .iter()
            .any(|row| row.contains("wefton agent spawn ")),
        "seat command never told{}",
        run.picture()
    );
    paste(&run, &spawn);
    run.passed(&task);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("same_vendor"),
        "{}",
        run.picture()
    );
}

/// The one-vendor walk: the first command to merged work with no
/// reviewer seat at the start; an answer, a second vendor and a real
/// runner restart in the middle.
#[test]
fn real_iso_walk_one_vendor_answer_second_vendor_restart_to_merged() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    let task = reported(&run, &actor, &eng);
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    // No reviewer seat: the question waits with its two commands.
    let words = [
        "review",
        "assign",
        "--task",
        task.as_str(),
        "--project",
        PROJECT,
        "--actor",
        actor.as_str(),
    ];
    let (ok, said) = run.command(&words);
    assert!(
        !ok && said.contains("may a vendor review its own work"),
        "{said}{}",
        run.picture()
    );
    // The runner restarts while the wish waits: stop it (confirmed
    // down), answer, sign the second vendor in, and ask again before
    // it is back, so the wish (not a retry) carries the walk through
    // the restart.
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    assert!(
        !run.runner_daemon(&actor).contains("running"),
        "runner still up{}",
        run.picture()
    );
    paste(
        &run,
        &backticked(&said, "wefton settings set review.diversity prefer"),
    );
    sign_in_muse(&run);
    let (ok, said) = run.command(&words);
    assert!(
        ok && !said.contains("error:"),
        "expected a wait with no seat: {said}{}",
        run.picture()
    );
    // The answer with no seat anywhere names the author's seat
    // command; the second vendor's seat command went to the inbox with
    // it (line 3's seat tell beside line 5). The leader takes the
    // cross-vendor one.
    assert!(
        said.contains("wefton agent spawn "),
        "no seat command: {said}{}",
        run.picture()
    );
    let spawn = run
        .rows("messages")
        .iter()
        .filter(|row| row.contains(MUSE) && row.contains("wefton agent spawn "))
        .find_map(|row| {
            row.split('`')
                .find(|part| part.starts_with("wefton agent spawn "))
                .map(str::to_string)
        })
        .unwrap_or_else(|| panic!("no muse seat command told{}", run.picture()));
    paste(&run, &spawn);
    // The restarted runner finds the wish and the new seat: the review
    // goes across vendors by itself.
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.5",
        "--daemon",
    ]);
    let tip = run.passed(&task);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("cross_vendor"),
        "{}",
        run.picture()
    );
    run.typed(&[
        "review",
        "verify",
        "--task",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    // Close refuses until the reviewed tip reaches main. The installed
    // command now includes the data directory that Run adds to every call.
    let close = [
        "task",
        "close",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ];
    let (ok, close_out) = run.command(&close);
    assert!(
        !ok && close_out.contains("task_close_unmerged"),
        "{close_out}"
    );
    let promote = close_out
        .lines()
        .find_map(|line| line.strip_prefix("next: wefton review promote "))
        .unwrap_or_else(|| panic!("no promote command in {close_out}"));
    let args = promote
        .strip_suffix(&format!(" --data-dir {}", run.root.display()))
        .unwrap_or_else(|| panic!("wrong data directory in {promote}"));
    paste(&run, &format!("wefton review promote {args}"));
    run.typed(&close);
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    assert_eq!(main.trim(), tip, "{}", run.picture());
}

#[test]
fn real_iso_rvq_a_signed_out_second_vendor_launch() {
    let mut run = start();
    sign_out_muse(&run);
    let registry: serde_json::Value =
        serde_json::from_reader(fs::File::open(run.root.join("runtimes/registry.json")).unwrap())
            .unwrap();
    assert!(
        registry["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == MUSE),
        "{registry}"
    );
    let actor = leader(&mut run);
    lift(&run, &actor);
    let who = ["--project", PROJECT, "--actor", actor.as_str()];
    // Leave this T2 review for the explicit launch command.
    for (key, value) in [("review.mode", "t3-only"), ("review.diversity", "auto")] {
        run.typed(&[&["settings", "set", key, value][..], &who].concat());
    }
    let brief = "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
                 LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n";
    let plan = run.typed(
        &[
            &[
                "dispatch",
                "plan",
                "--tier",
                "T2",
                "--goal",
                brief,
                "--file",
                "textkit/size.py",
            ][..],
            &who,
            &["--json"],
        ]
        .concat(),
    );
    let plan: serde_json::Value = serde_json::from_str(plan.trim()).unwrap();
    assert_eq!(plan["reviewer"]["runtime"], "", "{plan}");
    let question = plan["reviewer"]["reason"].as_str().unwrap();
    let yes = backticked(question, "wefton settings set review.diversity prefer");
    let no = backticked(question, "wefton settings set review.diversity require");
    let plan_id = plan["plan_id"].as_str().unwrap();
    run.typed(
        &[
            &["runner", "start", "--interval", "0.5", "--daemon"][..],
            &who,
        ]
        .concat(),
    );
    let worker = run.typed(
        &[
            &["dispatch", "launch", "--plan", plan_id, "--role", "worker"][..],
            &who,
        ]
        .concat(),
    );
    let task = id_in(&worker, "task_");
    run.until(&task, "state", "REPORTED");
    let go = [
        &[
            "dispatch", "launch", "--plan", plan_id, "--role", "reviewer",
        ][..],
        &who,
    ]
    .concat();
    use wefton_contracts::review_choice::{TellKind, tell_key};
    for (answer, kind) in [
        (None, TellKind::Question),
        (Some(no.as_str()), TellKind::Held),
    ] {
        if let Some(command) = answer {
            paste(&run, command);
        }
        for attempt in 0..2 {
            let (ok, said) = run.command(&go);
            assert!(!ok && said.contains("starts by itself"), "{said}");
            if answer.is_none() && attempt == 0 {
                assert!(said.contains(&yes), "{said}");
            }
        }
        assert!(
            run.task(&task)
                .unwrap()
                .fields
                .contains_key("reviewSeatWait")
        );
        let key = tell_key(&task, 1, kind, MUSE);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while run.field("messages", &key, "to").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "missing {key}{}",
                run.picture()
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(
            run.field("messages", &key, "to").as_deref(),
            Some(run.lead.as_str()),
            "{}",
            run.picture()
        );
        let prefix = tell_key(&task, 1, kind, "");
        assert_eq!(
            run.rows("messages")
                .iter()
                .filter(|row| row.starts_with(&prefix))
                .count(),
            1
        );
        assert!(
            !run.rows("agents")
                .iter()
                .any(|row| row.contains(r#""role": String("reviewer")"#))
        );
    }
    paste(&run, &yes);
    run.until_set(&task, "reviewerAgentId");
    let reviewer = run.field("tasks", &task, "reviewerAgentId").unwrap();
    check_one_dispatched_review(&run, &task, &reviewer, 1);
    assert_eq!(
        run.field("agents", &reviewer, "runtimePluginId").as_deref(),
        Some(RUNTIME)
    );
    run.passed(&task);
    dispatch_plans::completed(&run, plan_id, &task, &reviewer);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("same_vendor"),
        "{}",
        run.picture()
    );
}

#[test]
fn real_iso_rvq_b_yes_then_second_vendor_is_told_its_seat() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    let lead = run.lead.clone();
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &lead];
    let eng = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let crev = seat(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    lift(&run, &actor);
    let control = ["--project", PROJECT, "--actor", &actor];
    for (key, value) in [("review.mode", "t3-only"), ("review.diversity", "prefer")] {
        run.typed(&[&["settings", "set", key, value][..], &control].concat());
    }
    let task = reported(&run, &actor, &eng);
    sign_in_muse(&run);
    let assign = [
        &["review", "assign", "--task", &task, "--reviewer", &crev][..],
        &control,
    ]
    .concat();
    run.typed(&assign);
    run.passed(&task);
    assert_eq!(
        run.field("tasks", &task, "independence").as_deref(),
        Some("same_vendor")
    );
    let notices = || {
        run.rows("messages")
            .into_iter()
            .filter(|row| {
                row.split_once(' ')
                    .is_some_and(|(id, _)| id.starts_with("review-choice:") && id.contains(&task))
                    && row.contains("wefton agent spawn ")
                    && row.contains("--runtime meta.muse")
            })
            .collect::<Vec<_>>()
    };
    let first = notices();
    assert_eq!(first.len(), 1, "{}", run.picture());
    let id = first[0].split_once(' ').unwrap().0;
    assert_eq!(
        run.field("messages", id, "to").as_deref(),
        Some(lead.as_str())
    );
    run.typed(&assign);
    assert_eq!(notices(), first);
}

fn dispatch_seat_wait(
    run: &Run,
    actor: &str,
    mode: &str,
    diversity: &str,
) -> (String, String, String) {
    let who = ["--project", PROJECT, "--actor", actor];
    let from = [&who[..], &["--from", run.lead.as_str()]].concat();
    let same = seat(run, &from, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    let (plan, task) = dispatch_report(run, actor, mode, diversity);
    (plan, task, same)
}

fn dispatch_report(run: &Run, actor: &str, mode: &str, diversity: &str) -> (String, String) {
    let (plan, task) = launch_dispatch_worker(run, actor, mode, diversity);
    dispatch_plans::runner(run, actor, true);
    run.until(&task, "state", "REPORTED");
    (plan, task)
}

fn launch_dispatch_worker(run: &Run, actor: &str, mode: &str, diversity: &str) -> (String, String) {
    let who = ["--project", PROJECT, "--actor", actor];
    for (key, value) in [("review.mode", mode), ("review.diversity", diversity)] {
        run.typed(&[&["settings", "set", key, value][..], &who].concat());
    }
    let brief = "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
                 LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n";
    let plan = run.typed(
        &[
            &[
                "dispatch",
                "plan",
                "--tier",
                "T2",
                "--goal",
                brief,
                "--file",
                "textkit/size.py",
                "--json",
            ][..],
            &who,
        ]
        .concat(),
    );
    let plan: serde_json::Value = serde_json::from_str(plan.trim()).unwrap();
    let plan_id = plan["plan_id"].as_str().unwrap().to_owned();
    run.command(&[&["runner", "stop"][..], &who].concat());
    let worker = run.typed(
        &[
            &["dispatch", "launch", "--plan", &plan_id, "--role", "worker"][..],
            &who,
        ]
        .concat(),
    );
    let task = id_in(&worker, "task_");
    (plan_id, task)
}

fn launch_waiting_reviewer(run: &Run, actor: &str, plan: &str) -> (bool, String) {
    run.command(&[
        "dispatch",
        "launch",
        "--plan",
        plan,
        "--role",
        "reviewer",
        "--project",
        PROJECT,
        "--actor",
        actor,
    ])
}

fn check_dispatch_wait(run: &Run, actor: &str, plan: &str, task: &str, reason: &str) {
    for expected in [reason, "The runner is waiting"] {
        let (ok, said) = launch_waiting_reviewer(run, actor, plan);
        assert!(
            !ok && said.contains(expected) && said.contains("starts by itself"),
            "{said}"
        );
        assert!(
            run.task(task)
                .unwrap()
                .fields
                .contains_key("reviewSeatWait")
        );
        assert!(run.field("tasks", task, "reviewRequestMessageId").is_none());
    }
    let notices: Vec<_> = run
        .rows("messages")
        .into_iter()
        .filter(|row| row.starts_with(&format!("review-choice:{task}:")))
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("starts by itself"), "{notices:?}");
}

fn check_one_dispatched_review(run: &Run, task: &str, reviewer: &str, reviewer_count: usize) {
    run.until_set(task, "reviewRequestMessageId");
    let mut services = compose(&run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    let row = store.get("tasks", task).unwrap().unwrap();
    assert!(!row.fields.contains_key("reviewSeatWait"));
    assert_eq!(
        row.fields["reviewerAgentId"],
        JsonValue::String(reviewer.into())
    );
    let requests = store
        .list("messages", &|row| {
            row.fields.get("task_id") == Some(&JsonValue::String(task.into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("review_request".into())))
        })
        .unwrap();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let request = JsonValue::String(requests[0].id.clone());
    assert_eq!(row.fields["reviewRequestMessageId"], request);
    let runs = store
        .list("runs", &|row| {
            row.fields.get("requestMessageId") == Some(&request)
        })
        .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    let seats = store
        .list("agents", &|row| {
            row.fields.get("role") == Some(&JsonValue::String("reviewer".into()))
        })
        .unwrap();
    assert_eq!(seats.len(), reviewer_count, "{seats:?}");
    close(&mut services);
}

#[test]
fn real_iso_rvz_held_then_second_vendor() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task, _) = dispatch_seat_wait(&run, &actor, "standard", "require");
    check_dispatch_wait(
        &run,
        &actor,
        &plan,
        &task,
        "until another vendor can review",
    );
    let mut services = compose(&run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    let lock = store
        .acquire_file_lock(
            std::path::Path::new("locks/dispatch-replies.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .unwrap();
    sign_in_muse(&run);
    let reviewer = seat(
        &run,
        &["--project", PROJECT, "--actor", &actor, "--from", &run.lead],
        ["mrev", "reviewer", MUSE, MUSE_MODEL, "high"],
    );
    drop(lock);
    close(&mut services);
    check_one_dispatched_review(&run, &task, &reviewer, 2);
    run.passed(&task);
    dispatch_plans::completed(&run, &plan, &task, &reviewer);
}

#[test]
fn real_iso_rvz_question_then_yes() {
    let mut run = start();
    sign_out_muse(&run);
    let actor = leader(&mut run);
    lift(&run, &actor);
    let (plan, task, reviewer) = dispatch_seat_wait(&run, &actor, "standard", "auto");
    check_dispatch_wait(&run, &actor, &plan, &task, "waits for the leader's answer");
    // Let a contender recover from the deliberately held dispatch lock
    // within the scenario's deadline.
    run.typed(&[
        "project",
        "limits",
        "set",
        "review.start_retry_s=1",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);

    // Start the next daemon round after sampling tries. A live daemon
    // could already have counted its attempt and be blocked on our lock.
    dispatch_plans::runner(&run, &actor, false);
    let mut services = compose(&run.root);
    let state = services.state_inputs().unwrap();
    let store = state.state.project_store(PROJECT).unwrap();
    let lock = store
        .acquire_file_lock(
            std::path::Path::new("locks/dispatch-replies.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .unwrap();
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "prefer",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let first = wish_tries(&run, &task);
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let launch = scope.spawn(|| {
            start.wait();
            launch_waiting_reviewer(&run, &actor, &plan)
        });
        start.wait();
        dispatch_plans::runner(&run, &actor, true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while wish_tries(&run, &task) == first {
            assert!(
                std::time::Instant::now() < deadline,
                "runner did not try the wait"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(lock);
        let (ok, said) = launch.join().unwrap();
        assert!(
            !ok && (said.contains("starts by itself")
                || said.contains("already has a reviewer request")),
            "{said}"
        );
    });
    close(&mut services);
    check_one_dispatched_review(&run, &task, &reviewer, 1);
    run.passed(&task);
    dispatch_plans::completed(&run, &plan, &task, &reviewer);
}

#[test]
fn real_iso_mod_switch_cannot_skip_an_existing_tasks_full_review() {
    let mut run = start();
    let actor = leader(&mut run);
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &run.lead];
    let worker = seat(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    seat(&run, &who, ["rev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    lift(&run, &actor);

    let brief = run.root.join("brief.md");
    fs::write(
        &brief,
        "TIER: T2\nGOAL: Add size.\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
         LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n",
    )
    .unwrap();
    let typed = |args: &[&str]| {
        let mut command = args.to_vec();
        command.extend(["--project", PROJECT, "--actor", &actor]);
        run.typed(&command)
    };
    let task = id_in(
        &typed(&[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T2",
        ]),
        "task_",
    );
    let folder = run.root.join("later");
    run.typed(&["mod", "copy", "builtin", folder.to_str().unwrap()]);
    let manifest = folder.join("mod.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap()
        .replace("\"standard\"", "\"off\"");
    fs::write(manifest, text).unwrap();
    typed(&["mod", "use", folder.to_str().unwrap()]);
    typed(&["agent", "ask", "--agent", &worker, "--task", &task]);

    run.until_set(&task, "reportDeliveries");
    let row = run.task(&task).unwrap();
    let revision = wefton_feature_ports::messages::report_revision(&row.fields).unwrap();
    let sent = wefton_feature_ports::messages::report_delivery(&row.fields, revision).unwrap();
    assert!(!sent.contains_key("reviewSkip"), "{sent:?}");
    run.passed(&task);
}

#[path = "review_waits/onenext.rs"]
mod onenext;
