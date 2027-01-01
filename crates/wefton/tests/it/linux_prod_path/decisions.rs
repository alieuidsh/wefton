//! What a turn decides by command, through the runner, real sandboxes and the
//! two ways a stand-in is spoken to: the Codex app-server and `muse exec`.
//! The stand-ins say one thing by command and the opposite in their text
//! (`by_command_*` in `rehearsal_vendor.py`); the command must count.

use super::super::retry_effect::session_host_pid;
use super::*;

fn seat(run: &Run, actor: &str, [name, role, runtime, model, effort]: [&str; 5]) -> String {
    let mut words = vec!["agent", "spawn", "--project", PROJECT, "--actor", actor];
    if role != "leader" {
        words.extend(["--from", &run.lead]);
    }
    words.extend(["--name", name, "--role", role, "--runtime", runtime]);
    words.extend(["--model", model, "--effort", effort, "--seat"]);
    id_in(&run.typed(&words), "agent_")
}

/// A leader, both quota pools open and a quick runner.
fn led() -> (Run, String) {
    let mut run = start();
    run.lead = seat(
        &run,
        "human:test",
        ["lead", "leader", RUNTIME, MODEL, "low"],
    );
    let lead = run.lead.clone();
    let mut words = vec!["leader", "acquire", "--project", PROJECT];
    words.extend(["--actor", "human:test", "--agent", &lead, "--ttl", "7200"]);
    run.typed(&words);
    let actor = format!("agent:{lead}");
    let on = ["--project", PROJECT, "--actor", &actor];
    for pool in [RUNTIME, MUSE] {
        let mut words = vec!["runtime-hold", "clear", "--pool", pool, "--for", "2h"];
        words.extend(on);
        run.typed(&words);
    }
    let mut words = vec!["project", "limits", "set", "review.start_retry_s=1"];
    words.extend(on);
    run.typed(&words);
    let mut words = vec!["runner", "stop"];
    words.extend(on);
    run.command(&words);
    let mut words = vec!["runner", "start", "--interval", "0.5", "--daemon"];
    words.extend(on);
    run.typed(&words);
    (run, actor)
}

fn task(run: &Run, actor: &str, goal: &str) -> String {
    let brief = run.root.join("brief.md");
    fs::write(
        &brief,
        format!(
            "TIER: T1\nGOAL: {goal}\nENTRIES: textkit/size.py\nCHECKS: the file is committed.\n\
             LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n"
        ),
    )
    .unwrap();
    let mut words = vec!["task", "create", "--project", PROJECT, "--actor", actor];
    words.extend(["--brief-file", brief.to_str().unwrap()]);
    id_in(&run.typed(&words), "task_")
}

fn ask(run: &Run, actor: &str, agent: &str, task: &str) {
    let mut words = vec!["agent", "ask", "--project", PROJECT, "--actor", actor];
    words.extend(["--agent", agent, "--task", task]);
    run.typed(&words);
}

/// Waits for a message to the leader that holds `words`.
fn told(run: &Run, words: &str) {
    let start = Instant::now();
    while !run.rows("messages").iter().any(|row| {
        row.contains(words) && row.contains(&format!("\"to\": String(\"{}\")", run.lead))
    }) {
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "the leader was never told {words:?}{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Dispatcher and reviewer decide by command, each once through either
/// vendor's way.
#[test]
fn real_iso_a_dispatch_and_a_verdict_said_by_command_count() {
    let (run, actor) = led();
    let disp = seat(&run, &actor, ["disp", "dispatcher", RUNTIME, MODEL, "low"]);
    let mdisp = seat(
        &run,
        &actor,
        ["mdisp", "dispatcher", MUSE, MUSE_MODEL, "high"],
    );
    let eng = seat(&run, &actor, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let meng = seat(&run, &actor, ["meng", "worker", MUSE, MUSE_MODEL, "high"]);
    seat(&run, &actor, ["rev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    seat(&run, &actor, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    for (dispatcher, worker, id, reviewer) in
        [(&disp, "eng", &eng, "rev"), (&mdisp, "meng", &meng, "crev")]
    {
        let task = task(
            &run,
            &actor,
            &format!(
                "Add size. BY-COMMAND the worker is seat {worker}, review full, reviewer {reviewer}."
            ),
        );
        ask(&run, &actor, dispatcher, &task);
        // The text of the dispatcher returned the brief; the command gave it out.
        run.until(&task, "assignee", id);
        // The text of the reviewer said FAIL; the command said PASS.
        let tip = run.passed(&task);
        let reviews = run.rows("review-records").join("\n");
        assert!(reviews.contains(&tip), "{}", run.picture());
        assert!(!reviews.contains("\"FAIL\""), "{}", run.picture());
        assert!(
            reviews.contains("said by command") && reviews.contains("a finding from stdin"),
            "{}",
            run.picture()
        );
    }
    let said = run.rows("messages").join("\n");
    assert!(!said.contains("the stand-in failed"), "{}", run.picture());
    assert!(!said.contains("reply_delivery_failed"), "{}", run.picture());
}

/// A question said by command reaches the leader, though the text reports the
/// work as complete.
#[test]
fn real_iso_a_question_said_by_command_reaches_the_leader() {
    let (run, actor) = led();
    for (name, runtime, model, effort) in [
        ("eng", RUNTIME, MODEL, "medium"),
        ("meng", MUSE, MUSE_MODEL, "high"),
    ] {
        let worker = seat(&run, &actor, [name, "worker", runtime, model, effort]);
        let task = task(
            &run,
            &actor,
            &format!("Add size for {name}. ASK-BY-COMMAND"),
        );
        ask(&run, &actor, &worker, &task);
        told(&run, &format!("which size does {task} mean?"));
        assert_ne!(
            run.field("tasks", &task, "state").as_deref(),
            Some("REPORTED"),
            "{}",
            run.picture()
        );
    }
}

/// The process that runs the turn dies after the command and before the end
/// of the turn: the first decision is gone with it, and the turn that is run
/// anew says another one.
#[test]
fn real_iso_a_turn_run_anew_after_a_crash_decides_anew() {
    let (run, actor) = led();
    let eng = seat(&run, &actor, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    let task = task(&run, &actor, "Add size. ASK-AND-HANG");
    ask(&run, &actor, &eng, &task);
    let folder = run.root.join("worktrees").join(PROJECT).join("eng");
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    let until = |name: &str| {
        let start = Instant::now();
        while read(name).is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(240),
                "no {name}{}",
                run.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        read(name)
    };
    let first = until(".asked-1");
    assert!(first.contains("recorded: BLOCKER: the first"), "{first}");
    let (pid, started) = session_host_pid(&run.root, &eng).expect("the turn's own process");
    assert!(
        wefton_testkit::testproc::kill9_transient(
            pid,
            started,
            &run.root.to_string_lossy(),
            "turn host",
        ),
        "the turn-host crash did not land: it was already gone"
    );
    let second = until(".asked-2");
    assert!(second.contains("recorded: BLOCKER: the second"), "{second}");
    told(&run, "the second question");
    let messages = run.rows("messages").join("\n");
    assert!(
        !messages.contains("the first question"),
        "{}",
        run.picture()
    );
}
