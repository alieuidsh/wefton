//! Fourth run. The leader copies the program's output after the three reviews.
use super::*;

fn shop() -> Run {
    let vendor = VENDOR.replace("def worker(turn, task):",r#"def worker(turn, task):
    if "main has moved to " in turn:
        moved = re.search(r"main has moved to ([0-9a-f]+); bring your branch onto it", turn)
        assert moved and moved.start() < turn.index("Leader return"), turn[:1000]
        assert "receipt needs total" in turn and "SHOP-RENAME" in turn
        if os.path.exists("draft.txt"):
            assert "uncommitted" in turn and "draft.txt" in turn
            assert open("draft.txt").read(256) == "keep this draft"
            git("stash", "push", "--include-untracked", "--", "draft.txt")
        elif "needs manual replay" in turn:
            assert git("rev-parse", "HEAD") in turn
            assert len(git("rev-list", "--parents", "-1", "HEAD").split()) == 3
        else:
            assert "conflict" in turn and "price.py" in turn
            assert "writer edit" in open("price.py").read(256)
        assert not os.path.exists("coupons.py")
        git("reset", "--soft", moved.group(1))
        git("checkout", "HEAD", "--", "coupons.py", "price.py")
    if os.path.isfile("receipt.py") and os.path.isfile("coupons.py"):
        assert "def subtotal" in open("price.py").read(256)
        assert "receipt needs total" in turn and "test" in turn, turn[:500]
        assert "SHOP-RENAME" in turn, turn[:500]
        assert "from price import total" in open("receipt.py").read(256)
        path, value = "receipt.py", "from price import subtotal"
    elif "SHOP-COUPONS" in turn:
        path, value = "coupons.py", "discount = 1"
    elif "SHOP-RENAME" in turn:
        path, value = "price.py", "def subtotal(): return 3"
    elif "SHOP-RECEIPT" in turn:
        path, value = "receipt.py", "from price import total"
    else:
        raise ValueError(turn[:500])
    with open(path, "w") as out:
        out.write(value + "\n")
    git("add", path)
    git("commit", "-m", path)
    return "DONE: COMPLETE\n  CHECK test: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
"#);
    let run = start_with_vendor(&vendor, None);
    fs::write(run.sample.join("price.py"), "def total(): return 3\n").unwrap();
    fs::write(run.sample.join("check.sh"),r#"if test -f receipt.py; then
    read -r receipt < receipt.py
    read -r price < price.py
    if test "$receipt" = "from price import total" && test "$price" = "def subtotal(): return 3"; then
        echo 'receipt needs total' >&2
        exit 1
    fi
fi
exit 0
"#).unwrap();
    local_git(&run.sample, &["add", "price.py", "check.sh"]);
    local_git(
        &run.sample,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "shop",
        ],
    );
    let sandbox = run.root.join("sandbox");
    fs::create_dir_all(&sandbox).unwrap();
    fs::set_permissions(&sandbox, fs::Permissions::from_mode(0o700)).unwrap();
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    fs::write(run.root.join("sandbox.json"),json!({"kind":"container","runtime":"bubblewrap","executable":bwrap,"image":"name:tag","network":"none"}).to_string()).unwrap();
    fs::write(
        sandbox.join("authority.json"),
        json!({"backend":"bwrap","binary":bwrap}).to_string(),
    )
    .unwrap();
    let file = run.root.join("checks.json");
    fs::write(
        &file,
        json!({"test":{"argv":["sh","check.sh"]}}).to_string(),
    )
    .unwrap();
    run.typed(&[
        "project",
        "checks",
        "set",
        "--file",
        file.to_str().unwrap(),
        "--actor",
        "human:test",
        "--project",
        PROJECT,
    ]);
    run
}

fn printed<'a>(out: &'a str, word: &str) -> &'a str {
    out.split('`')
        .find(|part| part.starts_with(word))
        .unwrap_or_else(|| panic!("missing {word} in {out}"))
}

fn follow(run: &Run, command: &str, success: bool) -> String {
    let (ok, out) = run_printed(run, command);
    assert_eq!(ok, success, "{command}: {out}");
    out
}

fn response(out: &str) -> Value {
    out.lines()
        .find_map(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| panic!("{out}"))
}

fn close_printed(run: &Run, out: &str, count: usize) {
    let mut closed = 0;
    for line in out.lines() {
        if let Some(command) = line
            .strip_prefix("next: ")
            .or_else(|| line.strip_prefix("also: "))
            && command.contains("task close")
        {
            follow(run, command, true);
            closed += 1;
        }
    }
    assert_eq!(closed, count, "{out}");
}

#[test]
fn real_iso_batchlead_fourth_run() {
    fourth_run(false, None);
}

#[test]
fn real_iso_batchlead_kill_after_return() {
    fourth_run(true, None);
}

fn interrupt_return(run: &Run, command: &str, task: &str) {
    // exec replaces the shell: only the return process we started is killed.
    let binary = env!("CARGO_BIN_EXE_wefton");
    let script = command.replacen("wefton ", "exec \"$0\" ", 1);
    let mut child = wefton_testkit::command_from("/bin/sh")
        .args(["-c", &script, binary])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &run.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            run.root.join("list.json"),
        )
        .current_dir(&run.sample)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline
        && run.field("tasks", task, "state").as_deref() != Some("IN_PROGRESS")
    {
        assert!(
            child.try_wait().unwrap().is_none(),
            "return ended too early"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(child.id() > 1);
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(
        run.field("tasks", task, "state").as_deref(),
        Some("IN_PROGRESS")
    );
}

enum Obstacle {
    Dirty,
    Conflict,
}

#[test]
fn real_iso_batchlead_dirty_seat() {
    fourth_run(true, Some(Obstacle::Dirty));
}

#[test]
fn real_iso_batchlead_conflicting_replay() {
    fourth_run(false, Some(Obstacle::Conflict));
}

#[test]
fn real_iso_ordinary_return_preserves_dirty_seat() {
    ordinary_return(false);
}

#[test]
fn real_iso_ordinary_return_hands_merge_back_to_writer() {
    ordinary_return(true);
}

fn ordinary_return(merge: bool) {
    let mut run = shop();
    let (actor, writers, _) = setup_workers(&mut run, 1, 1);
    let task = create_and_ask(
        &run,
        &actor,
        &writers[0],
        "TIER: T2\nGOAL: SHOP-RECEIPT change receipt.py.\nENTRIES: receipt.py\nCHECKS: the file is committed.\nLIMITS: change only receipt.py.\nREPORT: what changed and the commit id.\n",
    );
    run.passed(&task);
    let seat = PathBuf::from(run.field("agents", &writers[0], "worktree").unwrap());
    let git = |path: &Path, args: &[&str]| {
        local_git(
            path,
            &[
                &["-c", "user.name=t", "-c", "user.email=t@example.invalid"][..],
                args,
            ]
            .concat(),
        )
    };
    if merge {
        // A side branch with the report commit, merged into a new
        // first-parent commit on the worker's assigned branch.
        let report = git(&seat, &["rev-parse", "HEAD"]);
        git(&seat, &["reset", "--hard", "HEAD^"]);
        git(&seat, &["commit", "--allow-empty", "-m", "first parent"]);
        git(&seat, &["merge", "--no-ff", "-m", "merge receipt", &report]);
    } else {
        fs::write(seat.join("draft.txt"), "keep this draft").unwrap();
    }
    fs::write(run.sample.join("price.py"), "def subtotal(): return 3\n").unwrap();
    fs::write(run.sample.join("coupons.py"), "discount = 1\n").unwrap();
    git(&run.sample, &["add", "price.py", "coupons.py"]);
    git(&run.sample, &["commit", "-m", "new main"]);
    run.typed(&[
        "task",
        "return",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--reason",
        "SHOP-RENAME receipt needs total test",
    ]);
    run.until(&task, "state", "REPORTED");
    run.passed(&task);
    assert_eq!(
        git(&seat, &["show", "HEAD:receipt.py"]),
        "from price import subtotal"
    );
    if !merge {
        assert_eq!(
            git(&seat, &["show", "stash^3:draft.txt"]),
            "keep this draft"
        );
    }
}

fn fourth_run(crash: bool, obstacle: Option<Obstacle>) {
    let mut run = shop();
    let base = local_git(&run.sample, &["rev-parse", "main"]);
    let (actor, writers, _) = setup_workers(&mut run, 1, 3);
    let ask = |index: usize, goal: &str, path: &str| {
        create_and_ask(
            &run,
            &actor,
            &writers[index],
            &format!(
                "TIER: T2\nGOAL: SHOP-{goal} change {path}.\nENTRIES: {path}\nCHECKS: the file is committed.\nLIMITS: change only {path}.\nREPORT: what changed and the commit id.\n"
            ),
        )
    };
    // These two writers work on separate seats and unrelated files.
    // Both reviews must land before the receipt that breaks the batch.
    let a = ask(0, "COUPONS", "coupons.py");
    let c = ask(2, "RENAME", "price.py");
    run.passed(&a);
    run.passed(&c);
    let b = ask(1, "RECEIPT", "receipt.py");
    run.passed(&b);
    let screen =
        |words: &[&str]| run.typed(&[words, &["--project", PROJECT, "--actor", &actor]].concat());
    let inbox = screen(&["inbox"]);
    let (_, guide) = run.command_with(&["guide", "review"], |cmd| {
        cmd.env("WEFTON_PROJECT", PROJECT);
    });
    for output in [
        &inbox,
        &screen(&["runner", "status"]),
        &screen(&["wait", "--timeout", "1"]),
        &guide,
    ] {
        assert_eq!(output.matches("review integrate").count(), 1, "{output}");
        assert!(!output.contains("review promote --task"), "{output}");
    }
    let plan = response(&follow(&run, printed(&inbox, "printf "), true));
    assert_eq!(plan["members"].as_array().unwrap().len(), 3, "{plan}");
    let red = response(&follow(&run, plan["command"].as_str().unwrap(), false));
    assert_eq!(red["culpritTask"], b, "{red}");
    assert_eq!(red["writer"], writers[1], "{red}");
    assert_eq!(local_git(&run.sample, &["rev-parse", "main"]), base);
    let held = screen(&["inbox"]);
    assert!(
        held.contains("task return") && held.contains(&writers[1]),
        "{held}"
    );
    let seat = PathBuf::from(run.field("agents", &writers[1], "worktree").unwrap());
    match obstacle {
        Some(Obstacle::Dirty) => fs::write(seat.join("draft.txt"), "keep this draft").unwrap(),
        Some(Obstacle::Conflict) => {
            fs::write(seat.join("price.py"), "# writer edit\n").unwrap();
            local_git(
                &seat,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit",
                    "-qam",
                    "writer edit",
                ],
            );
        }
        None => {}
    }
    let command = red["command"].as_str().unwrap();
    let promote = if crash {
        interrupt_return(&run, command, &b);
        let again = screen(&["inbox"]);
        assert!(!again.contains("task return"), "{again}");
        let mut next = again
            .split('`')
            .find(|s| s.starts_with("printf ") || s.starts_with("wefton review promote --batch"))
            .unwrap_or_else(|| panic!("{again}"))
            .to_owned();
        for _ in 0..2 {
            if next.contains("--batch") {
                break;
            }
            let reply = follow(&run, &next, true);
            next = response(&reply)["command"]
                .as_str()
                .unwrap_or_else(|| panic!("{reply}"))
                .to_owned();
        }
        next
    } else {
        let returned = follow(&run, command, true);
        returned
            .lines()
            .find_map(|line| line.strip_prefix("next: "))
            .unwrap_or_else(|| panic!("{returned}"))
            .to_owned()
    };
    let show = screen(&["task", "show", &b]);
    assert!(
        !show.contains("Review: PASS") && !show.contains("Review / 審查: PASS"),
        "{show}"
    );
    assert!(promote.contains("--batch"), "{promote}");
    let landed = follow(&run, &promote, true);
    close_printed(&run, &landed, 2);
    assert!(!run.sample.join("receipt.py").exists());
    if obstacle.is_some() {
        let deadline = Instant::now() + Duration::from_secs(15);
        let main = local_git(&run.sample, &["rev-parse", "main"]);
        while run.field("tasks", &b, "assignedBase").as_deref() != Some(main.trim()) {
            assert!(
                Instant::now() < deadline,
                "return stranded {}",
                run.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        let status = screen(&["inbox"]);
        assert!(
            status
                .matches(&format!("{} will bring task {b}", writers[1]))
                .count()
                == 1,
            "{status}"
        );
    }
    run.until(&b, "state", "REPORTED");
    run.passed(&b);
    if matches!(obstacle, Some(Obstacle::Dirty)) {
        assert_eq!(
            local_git(&seat, &["show", "stash^3:draft.txt"]).trim(),
            "keep this draft"
        );
    }
    let row = run.task(&b).unwrap();
    assert!(!row.fields.contains_key("returnMessage"));
    assert_eq!(row.fields.get("leaderReturnRound"), Some(&number(1)));
    assert_eq!(row.fields.get("reportRevision"), Some(&number(2)));
    let inbox = screen(&["inbox"]);
    let done = follow(&run, printed(&inbox, "wefton review promote --task"), true);
    close_printed(&run, &done, 1);
    for task in [&a, &b, &c] {
        assert_eq!(run.field("tasks", task, "state").as_deref(), Some("DONE"));
    }
    assert_eq!(
        local_git(&run.sample, &["show", "main:receipt.py"]).trim(),
        "from price import subtotal"
    );
    assert_eq!(
        local_git(&run.sample, &["show", "main:coupons.py"]).trim(),
        "discount = 1"
    );
    assert!(local_git(&run.sample, &["show", "main:price.py"]).contains("def subtotal"));
}
