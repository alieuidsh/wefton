//! Reproduce the installed CLI trials with real seats, channels and Git.
//! Only the answer of the local vendor stand-in varies.
#![cfg(feature = "test-runtime")]

use super::*;

fn command(run: &Run, words: &[&str]) -> (bool, String) {
    run.command_with(words, |child| {
        child.env("WEFTON_RUNNER_AUTO_START", "0");
        // The runner-off notice belongs on stderr, outside the JSON reply.
        if words.contains(&"--json") {
            child.stderr(std::process::Stdio::inherit());
        }
    })
}

fn ok(run: &Run, words: &[&str]) -> String {
    let (passed, out) = command(run, words);
    assert!(passed, "{words:?}: {out}");
    out
}

fn lead(run: &Run, words: &[&str]) -> String {
    let actor = format!("agent:{}", run.lead);
    ok(
        run,
        &[words, &["--project", PROJECT, "--actor", &actor]].concat(),
    )
}

fn seat(run: &Run, name: &str, role: &str) -> String {
    let mut words = vec![
        "agent",
        "spawn",
        "--role",
        role,
        "--name",
        name,
        "--runtime",
        RUNTIME,
        "--model",
        MODEL,
        "--effort",
        "low",
        "--seat",
    ];
    let out = if role == "leader" {
        words.extend(["--project", PROJECT, "--actor", "human:test"]);
        ok(run, &words)
    } else {
        words.extend(["--from", &run.lead]);
        lead(run, &words)
    };
    id_in(&out, "agent_")
}

fn setup(action: &str) -> (Run, String) {
    let program = VENDOR.replace("def answer(conversation, turn):", &format!(
        "def answer(conversation, turn):\n    from pathlib import Path\n    import subprocess\n    task = re.findall(r'task_[0-9a-f]{{32}}', turn)[-1]\n    {}", action.replace('\n', "\n    ")
    ));
    let mut run = start_with_vendor(&program, Some(Duration::from_secs(90)));
    run.lead = seat(&run, "chief", "leader");
    ok(
        &run,
        &[
            "leader",
            "acquire",
            "--agent",
            &run.lead,
            "--ttl",
            "7200",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
    );
    let worker = seat(&run, "eng", "worker");
    (run, worker)
}

fn create(run: &Run, options: &[&str]) -> String {
    let brief = run.root.join("trial.md");
    fs::write(&brief, "Goal: Update the value in value.txt.\nAcceptance: Check the new value.\nConstraints: Keep all other files unchanged.\n").unwrap();
    let args = [
        "task",
        "create",
        "--brief-file",
        brief.to_str().unwrap(),
        "--json",
    ];
    let out = lead(run, &[&args[..], options].concat());
    let task: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    task["taskId"].as_str().unwrap().to_owned()
}

fn ask(run: &Run, worker: &str, task: &str) -> Value {
    let out = lead(
        run,
        &["agent", "ask", "--agent", worker, "--task", task, "--json"],
    );
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn once(run: &Run, seat: &str) -> (bool, String) {
    command(
        run,
        &[
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            seat,
            "--actor",
            "human:test",
        ],
    )
}

fn show(run: &Run, task: &str) -> Value {
    let out = lead(run, &["task", "show", task, "--json"]);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn work(run: &Run) -> PathBuf {
    run.root.join("worktrees").join(PROJECT).join("eng")
}

#[test]
fn real_iso_verifyfixa_budget_counts_once_and_blocks_queued_work() {
    let (run, worker) =
        setup("with open('runs', 'a') as trace: trace.write('x')\nreturn 'a reply'");
    lead(
        &run,
        &["project", "limits", "set", "task_budget.max_model_calls=1"],
    );
    let task = create(&run, &[]);
    ask(&run, &worker, &task);
    ask(&run, &worker, &task);
    let (success, out) = once(&run, &worker);
    assert!(success, "{out}");
    let (success, out) = once(&run, &worker);
    assert!(!success && out.contains("budget"), "{out}");
    let info = show(&run, &task);
    assert_eq!(info["budgetModelCallsSpent"], 1, "{info}");
    assert_eq!(info["budgetExhausted"], true);
    assert_eq!(info["turns"], 1);
    assert_eq!(fs::read(work(&run).join("runs")).unwrap(), b"x");
    let (success, out) = command(
        &run,
        &[
            "agent",
            "ask",
            "--agent",
            &worker,
            "--task",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", run.lead),
        ],
    );
    assert!(!success && out.contains("budget"), "{out}");
    lead(
        &run,
        &["project", "limits", "set", "task_budget.max_model_calls=2"],
    );
    let (success, out) = once(&run, &worker);
    assert!(success, "{out}");
    assert_eq!(show(&run, &task)["budgetModelCallsSpent"], 2);
    assert_eq!(fs::read(work(&run).join("runs")).unwrap(), b"xx");
}

#[test]
fn real_iso_verifyfixa_exit_inbox_retries_the_same_delivery_once() {
    let (run, worker) = setup(
        "if not Path('tried').exists(): Path('tried').touch(); sys.exit(12)\nreturn 'second try'",
    );
    let task = create(&run, &[]);
    ask(&run, &worker, &task);
    let (success, out) = once(&run, &worker);
    assert!(!success && out.contains("process_exited"), "{out}");
    let inbox = || -> Value { serde_json::from_str(&lead(&run, &["inbox", "--json"])).unwrap() };
    let items = inbox();
    let item = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["task"] == task)
        .unwrap_or_else(|| panic!("{items}"));
    let next = item["next"].as_str().unwrap();
    let id = id_in(next, "msg_");
    assert!(
        next.contains("message retry") && next.contains(run.root.to_str().unwrap()),
        "{next}"
    );
    let actor = format!("agent:{}", run.lead);
    let retry = ["message", "retry", &id, "--actor", &actor];
    assert!(ok(&run, &retry).contains("QUEUED"));
    assert!(!command(&run, &retry).0);
    // The retried delivery stays visible as a queued request
    // (it waits for a runner) and inside the exit notice; what must be
    // gone is a second retry offer for the same delivery.
    let inbox = inbox();
    assert!(
        !inbox["items"].as_array().unwrap().iter().any(|i| i["next"]
            .as_str()
            .is_some_and(|next| next.contains("message retry") && next.contains(&id))),
        "{inbox}"
    );
    let (success, out) = once(&run, &worker);
    assert!(success, "{out}");
    let info = show(&run, &task);
    assert_eq!(info["assignee"], worker);
    assert_eq!(info["turns"], 2);
}

#[test]
fn real_iso_verifyfixa_dependency_json_and_dropped_draft_location() {
    let (run, worker) = setup("Path('draft').write_text('keep')\nreturn 'not finished'");
    let task = create(&run, &[]);
    ask(&run, &worker, &task);
    let (success, out) = once(&run, &worker);
    assert!(success, "{out}");
    let other = seat(&run, "meng", "worker");
    let child = create(&run, &["--depends-on", &task]);
    assert_eq!(ask(&run, &other, &child)["waitingFor"], json!([task]));
    let folder = work(&run);
    for _ in 0..2 {
        let out = lead(
            &run,
            &["task", "close", &task, "--drop", "--reason", "cancel"],
        );
        assert!(out.contains(folder.to_str().unwrap()), "{out}");
        assert_eq!(fs::read(folder.join("draft")).unwrap(), b"keep");
    }
}

fn checks(run: &Run, script: &str) {
    fs::write(run.sample.join("value.txt"), "original\n").unwrap();
    fs::write(run.sample.join("check.sh"), script).unwrap();
    local_git(&run.sample, &["add", "value.txt", "check.sh"]);
    local_git(
        &run.sample,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "check",
        ],
    );
    let sandbox = run.root.join("sandbox");
    fs::create_dir_all(&sandbox).unwrap();
    fs::set_permissions(&sandbox, fs::Permissions::from_mode(0o700)).unwrap();
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    fs::write(
        run.root.join("sandbox.json"),
        json!({"kind":"container", "runtime":"bubblewrap", "executable":bwrap,
            "image":"name:tag", "network":"none"})
        .to_string(),
    )
    .unwrap();
    fs::write(
        sandbox.join("authority.json"),
        json!({"backend":"bwrap", "binary":bwrap}).to_string(),
    )
    .unwrap();
    let file = run.root.join("checks.json");
    fs::write(
        &file,
        json!({"smoke":{"argv":["sh","check.sh"]}}).to_string(),
    )
    .unwrap();
    ok(
        run,
        &[
            "project",
            "checks",
            "set",
            "--file",
            file.to_str().unwrap(),
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
    );
}

#[test]
fn real_iso_verifyfixa_concurrent_precheck_runs_once_on_the_channel() {
    let (run, worker) = setup(
        r#"Path("value.txt").write_text("edited\n")
git("add", "value.txt")
git("commit", "-qm", "change")
args = ["wefton","task","precheck",task,"--tip",git("rev-parse","HEAD")]
with subprocess.Popen(args,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True) as first:
    time.sleep(0.4)
    second = subprocess.run(args,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,timeout=40)
    out = first.communicate(timeout=45)[0]
return json.dumps([first.returncode, out, second.returncode, second.stdout])"#,
    );
    checks(&run, "sleep 6\ncat value.txt\n");
    let task = create(&run, &[]);
    ask(&run, &worker, &task);
    let (success, out) = once(&run, &worker);
    assert!(success, "{out}");
    let info = show(&run, &task);
    let reply = info["workerTurnReplies"][0]["reply"].as_str().unwrap();
    let result: Value = serde_json::from_str(reply).unwrap_or_else(|e| panic!("{e}: {reply}"));
    assert_eq!(result[0], 0, "{result}");
    assert_ne!(result[2], 0, "{result}");
    assert!(
        result[3].as_str().unwrap().contains("already running"),
        "{result}"
    );
}

#[test]
fn real_iso_verifyfixa_pass_with_repair_and_check_output_fast_forwards() {
    let (run, worker) = setup(
        r#"p = Path("value.txt")
if "Review task" not in turn:
    p.write_text("edited\n")
    git("add","value.txt")
    git("commit","-qm","edit")
    return "DONE: COMPLETE\n  CHECK smoke: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task,git("rev-parse","HEAD"))
p.write_text("cobalt\n")
output = subprocess.check_output(["sh","check.sh"],text=True,timeout=10).strip()
return "VERDICT PASS: REPAIR corrected value\nREPAIR: value.txt 1 file 2 lines\nCHECK smoke: exit 0 " + output"#,
    );
    checks(&run, "cat value.txt\n");
    let reviewer = seat(&run, "rev", "reviewer");
    let task = create(&run, &["--tier", "T2"]);
    ok(
        &run,
        &[
            "agent",
            "ask",
            "--agent",
            &worker,
            "--task",
            &task,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--run",
        ],
    );
    let before = show(&run, &task);
    assert_eq!(before["reviewerAgentId"], reviewer, "{before}");
    let (success, out) = once(&run, &reviewer);
    assert!(success, "{out}");
    let after = show(&run, &task);
    assert_ne!(before["tip"], after["tip"], "{after}");
    let seat = work(&run);
    assert_eq!(after["tip"], local_git(&seat, &["rev-parse", "HEAD"]));
    assert_eq!(local_git(&seat, &["show", "HEAD:value.txt"]), "cobalt");
    assert!(after["checks"].to_string().contains("cobalt"), "{after}");
}

#[test]
fn real_iso_verifyfixa_transfer_and_release_help_match_authority() {
    let (run, worker) = setup("sys.exit(12)");
    let help = ok(&run, &["leader", "transfer", "--help"]);
    assert!(
        help.contains("worker without a worktree")
            && help.contains("沒有工作樹")
            && help.contains("--to leader-2 --force"),
        "{help}"
    );
    let (success, out) = command(
        &run,
        &[
            "leader",
            "transfer",
            "--to",
            &worker,
            "--force",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    assert!(!success && out.contains("agent_invalid"), "{out}");

    let help = ok(&run, &["session", "release", "--help"]);
    assert!(
        help.contains("current project leader")
            && help.contains("現任專案組長")
            && help.contains("--actor <actor>"),
        "{help}"
    );
    let task = create(&run, &[]);
    ask(&run, &worker, &task);
    let (success, out) = once(&run, &worker);
    assert!(!success && out.contains("process_exited"), "{out}");
    let (_, preview) = command(
        &run,
        &[
            "session",
            "recover",
            "--dry-run",
            "--project",
            PROJECT,
            "--json",
        ],
    );
    let preview: Value = serde_json::from_str(&preview).unwrap();
    let held = preview["items"][0]["work"].as_str().unwrap();
    let _ = command(
        &run,
        &["session", "recover", "--project", PROJECT, "--json"],
    );
    let holds = || -> Value {
        serde_json::from_str(&ok(
            &run,
            &["session", "holds", "--project", PROJECT, "--json"],
        ))
        .unwrap()
    };
    assert_eq!(holds()["holds"].as_array().unwrap().len(), 1);
    let inbox = lead(&run, &["inbox", "--json"]);
    assert!(!inbox.contains("message retry"), "{inbox}");
    let release = |actor: &str| {
        command(
            &run,
            &[
                "session",
                "release",
                "--project",
                PROJECT,
                "--work",
                held,
                "--outcome",
                "abandoned",
                "--reason",
                "confirmed no effect",
                "--actor",
                actor,
            ],
        )
    };
    assert!(!release(&format!("agent:{worker}")).0);
    assert_eq!(holds()["holds"].as_array().unwrap().len(), 1);
    let (success, out) = release(&format!("agent:{}", run.lead));
    assert!(success, "{out}");
    assert_eq!(holds()["holds"], json!([]));
    assert!(!release("human:test").0);
}
