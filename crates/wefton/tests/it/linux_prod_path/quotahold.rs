//! Real-sandbox proof through the installed `wefton` binary.
//! Fake `meta.muse` speaks the exact F11 line (after unrelated sandbox lines):
//! hold, notice (once, with local time), runner status, runner restart while
//! held, reset, one resume with kept half work — for worker, reviewer and
//! dispatcher — plus a worker whose ANSWER quotes the exact line is NOT held.

use super::*;

fn spawn_seat(run: &Run, who: &[&str], [name, role, runtime, model, effort]: [&str; 5]) -> String {
    let mut words = vec!["agent", "spawn"];
    words.extend(who);
    if role != "leader" {
        words.extend(["--from", &run.lead]);
    }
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

fn setup_leader(run: &mut Run) -> String {
    let human = ["--project", PROJECT, "--actor", "human:test"];
    run.lead = spawn_seat(run, &human, ["lead", "leader", RUNTIME, MODEL, "low"]);
    let mut words = vec!["leader", "acquire"];
    words.extend(human);
    words.extend(["--agent", &run.lead, "--ttl", "7200"]);
    run.typed(&words);
    let actor = format!("agent:{}", run.lead);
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
            &actor,
        ]);
    }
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
    actor
}

fn start_runner(run: &Run, actor: &str) {
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", actor]);
    launch_runner(run, actor);
}

fn launch_runner(run: &Run, actor: &str) {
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
}

fn create_task(run: &Run, actor: &str, brief_text: &str) -> String {
    let brief = run.root.join("qh-brief.md");
    fs::write(&brief, brief_text).unwrap();
    id_in(
        &run.typed(&[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            actor,
            "--brief-file",
            brief.to_str().unwrap(),
        ]),
        "task_",
    )
}

pub(super) fn status_json(run: &Run, actor: &str) -> serde_json::Value {
    let (ok, out) = run.command(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        actor,
        "--json",
    ]);
    assert!(ok, "runner status --json failed: {out}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json {e}: {out}"))
}

fn status_text(run: &Run, actor: &str) -> String {
    let (ok, out) = run.command(&["runner", "status", "--project", PROJECT, "--actor", actor]);
    assert!(ok, "runner status failed: {out}");
    out
}

// Check the exact deadline independently of the runner's reported hold.
fn refusal_reset(marker: PathBuf, hold_secs: u64) -> u64 {
    let stamp = fs::symlink_metadata(marker).unwrap();
    assert!(stamp.is_file());
    stamp
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + hold_secs
}

fn worker_reset(run: &Run, worker: &str, hold_secs: u64) -> u64 {
    let seat = run.field("agents", worker, "worktree").unwrap();
    refusal_reset(Path::new(&seat).join("textkit/half.py"), hold_secs)
}

fn muse_session_reset(run: &Run, agent: &str, hold_secs: u64) -> u64 {
    refusal_reset(
        run.root
            .join("agent-state")
            .join(agent)
            .join("muse/.local/share/muse/sessions/quota-refusal"),
        hold_secs,
    )
}

fn wait_for_muse_hold(run: &Run, actor: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let json = status_json(run, actor);
        if let Some(hold) = json["quota_holds"]
            .as_array()
            .and_then(|rows| rows.iter().find(|h| h["pool"] == MUSE))
        {
            return hold.clone();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    panic!("meta.muse quota hold never appeared:\n{}", run.picture());
}

#[test]
fn real_iso_quotahold_worker_answer_quote_not_held() {
    let mut run = start();
    let actor = setup_leader(&mut run);
    let meng = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["meng", "worker", MUSE, MUSE_MODEL, "high"],
    );
    start_runner(&run, &actor);
    let task = create_task(
        &run,
        &actor,
        "TIER: T2\nGOAL: QUOTAHOLD-ANSWER-QUOTE\nENTRIES: textkit/quote.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: quote.\n",
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &meng,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    run.until(&task, "state", "REPORTED");
    let json = status_json(&run, &actor);
    assert!(
        json["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != MUSE)),
        "quoting F11 line in worker answer must not hold meta.muse: {json}"
    );
    let msgs = run.rows("messages").join("\n");
    assert!(
        !msgs.contains("QUOTA_WAIT"),
        "no QUOTA_WAIT notice for quoted answer: {msgs}"
    );
}

#[test]
fn real_iso_quotahold_muse_f11_worker_reviewer_dispatcher_restart_resume() {
    wefton_foundation::local_time::install(wefton_host_state::local_clock::utc_offset);
    let mut run = start();
    let actor = setup_leader(&mut run);
    let meng = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["meng", "worker", MUSE, MUSE_MODEL, "high"],
    );
    let mrev = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["mrev", "reviewer", MUSE, MUSE_MODEL, "high"],
    );
    let mdisp = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["mdisp", "dispatcher", MUSE, MUSE_MODEL, "high"],
    );
    start_runner(&run, &actor);

    // Each window starts at the refusal, after setup and any author turn.
    // 1. WORKER: hold, notice (once, local time), status, restart while held, reset, one resume with half work.
    let worker_secs = 12;
    let wtask = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:worker:{worker_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &meng,
        "--task",
        &wtask,
        "--tier",
        "T2",
    ]);
    let hold = wait_for_muse_hold(&run, &actor);
    let reset_worker = worker_reset(&run, &meng, worker_secs);
    let expected_ms = reset_worker * 1000;
    assert_eq!(
        hold["next_eligible_ms"].as_u64(),
        Some(expected_ms),
        "hold must record exact F11 reset time: {hold}"
    );
    let text = status_text(&run, &actor);
    assert!(
        text.contains("meta.muse") && text.contains("held until"),
        "runner status text must show hold: {text}"
    );
    let msgs = run.rows("messages");
    let quota_notices: Vec<&String> = msgs.iter().filter(|m| m.contains("QUOTA_WAIT")).collect();
    assert_eq!(
        quota_notices.len(),
        1,
        "exactly one QUOTA_WAIT notice to leader: {quota_notices:?}"
    );
    assert!(
        quota_notices[0].contains("meta.muse"),
        "notice names meta.muse: {}",
        quota_notices[0]
    );
    let local_reset = wefton_foundation::local_time::local_text(reset_worker);
    let local_hm = &local_reset[..16];
    assert!(
        quota_notices[0].contains(local_hm),
        "notice includes local time ({local_hm}): {}",
        quota_notices[0]
    );
    assert!(
        !msgs.iter().any(|m| m.contains("early-request-held")),
        "no duplicate early-request-held notice beside QUOTA_WAIT: {msgs:?}"
    );
    assert!(
        !msgs.iter().any(|m| m.contains("\"reason\":\"unknown\"")),
        "no unknown BLOCKER for F11: {msgs:?}"
    );

    // Runner restart while held: hold survives, no second start before reset.
    let runs_before = run.rows("runs").len();
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    launch_runner(&run, &actor);
    let hold_after = wait_for_muse_hold(&run, &actor);
    assert_eq!(hold_after["next_eligible_ms"].as_u64(), Some(expected_ms));
    run.wait_rounds(&actor, 4);
    assert!(epoch_secs() < reset_worker, "missed the held window");
    assert_eq!(
        run.rows("runs").len(),
        runs_before,
        "no premature restart while held"
    );

    // After reset: resumes once on the kept half work and reaches REPORTED.
    run.until(&wtask, "state", "REPORTED");
    let settled = run.rows("settled-replies").join("\n");
    let tasks = run.rows("tasks").join("\n");
    assert_eq!(
        settled.matches("half=present").count(),
        1,
        "worker resumed exactly once on kept half work:\nsettled={settled}\ntasks={tasks}"
    );
    let after_w = status_json(&run, &actor);
    assert!(
        after_w["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != MUSE)),
        "worker hold cleared after reset: {after_w}"
    );

    // 2. REVIEWER: hold, restart while held, reset, one resume.
    // Author on Codex so cross-vendor rule lets Muse review it.
    let ceng = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["ceng", "worker", RUNTIME, MODEL, "low"],
    );
    let rev_secs = 16;
    let rtask = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: Add size. QUOTAHOLD-FAIL-RESET:reviewer:{rev_secs}\nENTRIES: textkit/size.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &ceng,
        "--task",
        &rtask,
        "--tier",
        "T2",
    ]);
    run.until(&rtask, "state", "REPORTED");
    run.typed(&[
        "review",
        "assign",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--task",
        &rtask,
        "--reviewer",
        &mrev,
    ]);
    let rev_hold = wait_for_muse_hold(&run, &actor);
    let reset_rev = muse_session_reset(&run, &mrev, rev_secs);
    assert_eq!(
        rev_hold["next_eligible_ms"].as_u64(),
        Some(reset_rev * 1000)
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    launch_runner(&run, &actor);
    assert_eq!(
        wait_for_muse_hold(&run, &actor)["next_eligible_ms"],
        rev_hold["next_eligible_ms"]
    );
    run.passed(&rtask);
    let after_r = status_json(&run, &actor);
    assert!(
        after_r["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != MUSE)),
        "reviewer hold cleared after reset: {after_r}"
    );

    // 3. DISPATCHER: hold, restart while held, reset, one resume.
    let disp_secs = 12;
    let dtask = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:dispatcher:{disp_secs}\nENTRIES: textkit/d.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &mdisp,
        "--task",
        &dtask,
        "--tier",
        "T2",
    ]);
    let disp_hold = wait_for_muse_hold(&run, &actor);
    let reset_disp = muse_session_reset(&run, &mdisp, disp_secs);
    assert_eq!(
        disp_hold["next_eligible_ms"].as_u64(),
        Some(reset_disp * 1000)
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    launch_runner(&run, &actor);
    assert_eq!(
        wait_for_muse_hold(&run, &actor)["next_eligible_ms"],
        disp_hold["next_eligible_ms"]
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let settled = run.rows("settled-replies").join("\n");
        let tasks = run.rows("tasks").join("\n");
        if settled.contains("resumed dispatcher ok") || tasks.contains("resumed dispatcher ok") {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let settled = run.rows("settled-replies").join("\n");
    let tasks = run.rows("tasks").join("\n");
    assert!(
        settled.contains("resumed dispatcher ok") || tasks.contains("resumed dispatcher ok"),
        "dispatcher resumed after reset:\nsettled={settled}\ntasks={tasks}"
    );
    assert!(
        settled.matches("resumed dispatcher ok").count() <= 1,
        "dispatcher resumed at most once: {settled}"
    );
    let after_d = status_json(&run, &actor);
    assert!(
        after_d["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != MUSE)),
        "dispatcher hold cleared after reset: {after_d}"
    );
}

fn wait_for_codex_hold(run: &Run, actor: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        let json = status_json(run, actor);
        if let Some(hold) = json["quota_holds"]
            .as_array()
            .and_then(|rows| rows.iter().find(|h| h["pool"] == RUNTIME))
        {
            return hold.clone();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    panic!("openai.codex quota hold never appeared:\n{}", run.picture());
}

fn host_store(run: &Run) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_pinned_file_store(
        &wefton_storage::st_must_exist::pin_data_dir(&run.root).unwrap(),
        wefton_storage::st_store::FileStoreOptions {
            dir: run.root.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        },
    )
}

const SCHEDULE: &str = "runner-runtime-schedule";
const STEP: &str = "held-quota-read";

/// A retry marker means the effects of the pass may still be in flight.
fn wait_quota_pass(run: &Run, after: u64) {
    let store = host_store(run);
    let _reader = store.hold_read_connection();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let row = store.get(SCHEDULE, STEP).unwrap();
        if row.as_ref().is_some_and(|row| {
            row.version > after
                && row.fields.contains_key("last_ok")
                && !row.fields.contains_key("retry_at")
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "quota pass never settled: {row:?}\n{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Age only the daemon's one-minute maintenance cadence. The durable pool
/// claim, vendor deadline, probe timeout and wake all use the real clock.
/// Serialize with the daemon exactly as two maintenance passes would.
fn make_quota_pass_due(run: &Run, interrupted: bool) -> u64 {
    let store = host_store(run);
    let lock = store
        .acquire_file_lock(
            &run.root.join("locks/runner-host-maintenance.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .unwrap();
    let changed = store
        .update(SCHEDULE, STEP, None, &mut |row| {
            assert_eq!(row.fields.contains_key("retry_at"), interrupted, "{row:?}");
            for name in ["last_ok", "retry_at"] {
                if name == "retry_at" && !interrupted {
                    continue;
                }
                let Some(JsonValue::Number(JsonNumber::Unsigned(at))) = row.fields.get_mut(name)
                else {
                    panic!("missing maintenance time {name}: {row:?}");
                };
                *at -= 60_000;
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    lock.release().unwrap();
    changed.value.version
}

/// A second pass while still held must not even rewrite the claim under
/// the same ID. Counting the rows alone would miss such a second probe.
fn check_no_reprobe(run: &Run, reset: u64, interrupted: bool) {
    use wefton_state_ports::store::Bounded;
    let store = host_store(run);
    let claim = || {
        let Bounded::Complete(mut claims) = store.list_bounded(STEP, &|_| true, 1, 2).unwrap()
        else {
            panic!("more than one probe claim");
        };
        claims.pop().expect("the probe claimed its pool")
    };
    let before = claim();
    wait_quota_pass(run, make_quota_pass_due(run, interrupted));
    assert!(epoch_secs() < reset, "the second pass missed the hold");
    assert_eq!(claim(), before, "the daemon probed twice");
}

fn host_rows(run: &Run, collection: &str) -> Vec<String> {
    let store = host_store(run);
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(collection, &|_| true, 64, 64) {
        Ok(Bounded::Exceeded { .. }) => panic!("too many {collection} rows"),
        Ok(Bounded::Complete(rows)) => rows
            .iter()
            .map(|row| format!("{} {:?}", row.id, row.fields))
            .collect(),
        Err(error) => vec![format!("<{collection}: {}>", error.message)],
    }
}

fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn real_iso_quotahold_codex_timed_error_preserves_side_limit() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let hold_secs = 1800;
    let vendor = VENDOR
        .replace("QUOTAHOLD_CODEX = False", "QUOTAHOLD_CODEX = True")
        .replace(r#""limitId": "codex""#, &format!(r#""limitId": "{MODEL}""#))
        .replace(
            r#""message": "limit hit""#,
            r#""message": f"limit hit; resets at {reset_epoch}""#,
        );
    assert!(vendor.contains(&format!(r#""limitId": "{MODEL}""#)));
    assert!(vendor.contains("resets at {reset_epoch}"));
    let (run, actor, worker) = ask_codex_for_quota(&vendor, hold_secs);
    let hold = wait_for_codex_hold(&run, &actor);
    let reset = worker_reset(&run, &worker, hold_secs);
    assert_eq!(hold["quota_group"], MODEL, "{hold}");
    assert_eq!(hold["next_eligible_ms"], reset * 1000, "{hold}");
    assert!(
        status_json(&run, &actor)["quota_holds"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["pool"] != RUNTIME || row["quota_group"] == MODEL)
    );
}

#[test]
fn real_iso_quotahold_codex_reports_both_deadlines() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let hold_secs = 600;
    let side = format!(
        r#"{{"{MODEL}": {{"primary": {{"usedPercent": 100, "resetsAt": reset_epoch + 3000, "windowDurationMins": 300}}}}}}"#
    );
    let vendor = VENDOR
        .replace("QUOTAHOLD_CODEX = False", "QUOTAHOLD_CODEX = True")
        .replace(
            "QUOTAHOLD_CODEX_PROBE_USED = 10",
            "QUOTAHOLD_CODEX_PROBE_USED = 97",
        )
        .replace(
            r#"{"rateLimits": {"limitId": "codex""#,
            &format!(r#"{{"rateLimitsByLimitId": {side}, "rateLimits": {{"limitId": "codex""#),
        );
    assert!(vendor.contains(&side));
    let (run, actor, worker) = ask_codex_for_quota(&vendor, hold_secs);
    wait_for_codex_hold(&run, &actor);
    let account = worker_reset(&run, &worker, hold_secs);
    let model = account + 3000;
    let status = status_json(&run, &actor);
    let holds = status["quota_holds"].as_array().unwrap();
    for (group, reset) in [("default", account), (MODEL, model)] {
        let held = holds
            .iter()
            .find(|h| h["pool"] == RUNTIME && h["quota_group"] == group)
            .unwrap_or_else(|| panic!("missing {group}: {holds:?}"));
        assert_eq!(held["next_eligible_ms"], reset * 1000, "{held}");
    }
}

fn ask_codex_for_quota(vendor: &str, hold_secs: u64) -> (Run, String, String) {
    let mut run = start_with_vendor(vendor, None);
    let actor = setup_leader(&mut run);
    let worker = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["ceng", "worker", RUNTIME, MODEL, "high"],
    );
    start_runner(&run, &actor);
    let task = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:{hold_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &worker,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    (run, actor, worker)
}

/// A room reading clears the pool's hold through a
/// real audit relay, the way the held-quota-read probe clears it.
#[test]
fn quotahold_room_reading_clears_hold_with_real_relay() {
    let h = crate::harness::Prod::new();
    h.seed_project(PROJECT);
    let state = h.state_inputs().state.clone();
    let barrier = h
        .state_inputs()
        .data_dir
        .join("locks/audit-obligations.lock");
    std::fs::create_dir_all(barrier.parent().unwrap()).unwrap();
    let budget = || wefton_state_ports::audit::AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: std::time::Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: std::time::Duration::ZERO,
    };
    let make_relay = || {
        let state = state.clone();
        let barrier = barrier.clone();
        let mut budget = budget();
        move || {
            wefton_state_ports::audit::relay_audit_obligations(
                state.as_ref(),
                &barrier,
                None,
                &wefton_foundation::redact::held_value_registry(),
                &mut budget,
                &|| std::time::Duration::ZERO,
            )
        }
    };
    let now_ms = epoch_secs() * 1000;
    let key = wefton_usage::runtime_holds::HoldKey::new(RUNTIME, "default").unwrap();
    let mut set_relay = make_relay();
    wefton_usage::runtime_holds::set(
        state.store(),
        wefton_usage::runtime_holds::RuntimeHold {
            key: key.clone(),
            set_at: now_ms,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota {
                reset_at: Some(now_ms + 600_000),
            },
            notice_sent: true,
        },
        "system",
        &mut set_relay,
    )
    .unwrap();
    assert!(
        wefton_usage::runtime_holds::peek(state.store(), &key, now_ms + 1)
            .unwrap()
            .is_some(),
        "hold set"
    );
    let pool = wefton_contracts::model_ids::SeatPool::new(RUNTIME, None, None, None);
    let mut clear_relay = make_relay();
    let cleared = wefton_usage::runtime_holds::clear_after_reading(
        state.store(),
        &pool,
        now_ms + 1,
        &mut clear_relay,
    )
    .unwrap();
    assert!(cleared, "room read must clear the hold");
    assert!(
        wefton_usage::runtime_holds::peek(state.store(), &key, now_ms + 1)
            .unwrap()
            .is_none(),
        "hold gone after clear"
    );
}

/// The vendor gives the plan back early. The first
/// marked turn fails with an exhausted window (reset far away); the
/// held-quota-read pass reads room through `read_now` and frees the pool;
/// the waiting work goes on once on its kept half work and reports before
/// the original reset. The vendor really exits after the refusal (no
/// turn/completed): the turn ends on the closed queue, and the quota
/// answer wins over the exit — the task waits, held, never FAILED.
#[test]
fn real_iso_quotahold_codex_early_vendor_reset_frees_pool() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let hold_secs = 600;
    let vendor = VENDOR
        .replace("QUOTAHOLD_CODEX = False", "QUOTAHOLD_CODEX = True")
        .replace(
            "QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 0",
            "QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 1",
        );
    assert!(
        vendor.contains("QUOTAHOLD_CODEX = True"),
        "quota refusal enabled"
    );
    assert!(
        vendor.contains("QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 1"),
        "the vendor must exit after the refusal, or the closed-queue branch is never run"
    );
    let mut run = start_with_vendor(&vendor, None);
    let actor = setup_leader(&mut run);
    let worker = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["ceng", "worker", RUNTIME, MODEL, "high"],
    );
    start_runner(&run, &actor);
    // The daemon's first maintenance pass settles the slow first round
    // before the turn is asked, so the probe pass after the failure reads
    // room on its first try.
    wait_quota_pass(&run, 0);
    let task = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:{hold_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &worker,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    let hold = wait_for_codex_hold(&run, &actor);
    let reset = worker_reset(&run, &worker, hold_secs);
    assert_eq!(
        hold["next_eligible_ms"].as_u64(),
        Some(reset * 1000),
        "hold must record the vendor window reset: {hold}"
    );
    let msgs = run.rows("messages");
    assert_eq!(
        msgs.iter().filter(|m| m.contains("QUOTA_WAIT")).count(),
        1,
        "exactly one QUOTA_WAIT notice to leader"
    );
    make_quota_pass_due(&run, false);
    let deadline = Instant::now() + Duration::from_secs(150);
    while run.field("tasks", &task, "state").as_deref() != Some("REPORTED") {
        assert!(
            Instant::now() < deadline,
            "early reset did not resume; status={}\nclaims={:?}\nschedule={:?}\n{}",
            status_text(&run, &actor),
            host_rows(&run, "held-quota-read"),
            host_rows(&run, "runner-runtime-schedule"),
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(
        epoch_secs() < reset,
        "work must resume before the original reset"
    );
    assert_eq!(
        run.rows("settled-replies")
            .join("\n")
            .matches("half=present")
            .count(),
        1,
        "worker resumed exactly once on kept half work"
    );
    let claims = host_rows(&run, "held-quota-read");
    assert_eq!(
        claims.len(),
        1,
        "one per-pool probe claim for the freed pool: {claims:?}"
    );
    let readings = run.rows("usage-read-bindings").join("\n");
    assert!(
        readings.contains("five_hour") && readings.contains("Unsigned(90)"),
        "probe stored the room reading: {readings}"
    );
    let after = status_json(&run, &actor);
    assert!(
        after["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != RUNTIME)),
        "codex hold cleared after early reset: {after}"
    );
}

/// Hang beyond the real ten-second probe timeout. The same vendor can
/// receive a usage read during setup, before a hold even exists.
fn start_codex_hold_with_hang() -> (Run, String, String, u64) {
    let hang_secs = 13;
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let vendor = VENDOR
        .replace("QUOTAHOLD_CODEX = False", "QUOTAHOLD_CODEX = True")
        .replace(
            "QUOTAHOLD_CODEX_PROBE_HANG = 0",
            &format!("QUOTAHOLD_CODEX_PROBE_HANG = {hang_secs}"),
        );
    assert!(
        vendor.contains("QUOTAHOLD_CODEX = True"),
        "quota refusal enabled"
    );
    assert!(vendor.contains(&format!("QUOTAHOLD_CODEX_PROBE_HANG = {hang_secs}")));
    let mut run = start_with_vendor(&vendor, None);
    let actor = setup_leader(&mut run);
    let worker = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["ceng", "worker", RUNTIME, MODEL, "high"],
    );
    start_runner(&run, &actor);
    wait_quota_pass(&run, 0);
    // The vendor can also hang on a usage read during startup. Give
    // the hold its full window starting with the actual refusal.
    let hold_secs = 50;
    let task = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:{hold_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &worker,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    let hold = wait_for_codex_hold(&run, &actor);
    let reset = worker_reset(&run, &worker, hold_secs);
    assert_eq!(
        hold["next_eligible_ms"].as_u64(),
        Some(reset * 1000),
        "hold must record the vendor window reset: {hold}"
    );
    assert!(
        epoch_secs() < reset,
        "hold was observed after the vendor reset"
    );
    (run, actor, task, reset)
}

fn assert_one_probe(run: &Run, expected_version: u64) {
    use wefton_state_ports::store::Bounded;
    let Bounded::Complete(claims) = host_store(run).list_bounded(STEP, &|_| true, 1, 2).unwrap()
    else {
        panic!("more than one probe claim");
    };
    assert_eq!(claims.len(), 1, "one probe claim: {claims:?}");
    assert_eq!(
        claims[0].version, expected_version,
        "unexpected probe writes: {claims:?}"
    );
}

/// The usage probe hangs beyond its 10 s limit. The
/// reader times it out as Unknown: the hold keeps its reset, the
/// maintenance round goes on, and the work resumes at the reset.
#[test]
fn real_iso_quotahold_codex_hanging_probe_keeps_hold_until_reset() {
    let (run, actor, task, reset) = start_codex_hold_with_hang();
    let started = Instant::now();
    let due = make_quota_pass_due(&run, false);
    // The hung pass claims the pool, times the probe out and finishes.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if !host_rows(&run, "held-quota-read").is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "hung probe never claimed:\n{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    wait_quota_pass(&run, due);
    assert!(
        started.elapsed() >= Duration::from_secs(9),
        "probe did not hang"
    );
    check_no_reprobe(&run, reset, false);
    assert_one_probe(&run, 2);
    let deadline = Instant::now() + Duration::from_secs(240);
    while run.field("tasks", &task, "state").as_deref() != Some("REPORTED") {
        assert!(
            Instant::now() < deadline,
            "hang kept the work down; status={}\nclaims={:?}\nschedule={:?}\n{}",
            status_text(&run, &actor),
            host_rows(&run, "held-quota-read"),
            host_rows(&run, "runner-runtime-schedule"),
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(
        host_rows(&run, "runner-runtime-schedule")
            .iter()
            .any(|row| row.starts_with("held-quota-read ") && row.contains("last_ok")),
        "the hung pass finished its round"
    );
    assert_eq!(
        run.rows("settled-replies")
            .join("\n")
            .matches("half=present")
            .count(),
        1,
        "worker resumed exactly once on kept half work"
    );
    assert!(
        epoch_secs() >= reset - 1,
        "the work waited out the hold for the reset"
    );
    assert_eq!(
        host_rows(&run, "held-quota-read").len(),
        1,
        "one probe claim, never repeated early"
    );
    assert_one_probe(&run, 2);
}

/// The runner is killed between the probe's claim and
/// its answer. The claim and the hold (with its reset wake) survive the
/// restart; nothing is probed twice, and the work resumes at the reset.
#[test]
fn real_iso_quotahold_codex_runner_killed_between_claim_and_answer() {
    let (run, actor, task, reset) = start_codex_hold_with_hang();
    let (pid, started) = super::soak_kill::daemon_identity(&run.root).expect("daemon pid row");
    make_quota_pass_due(&run, false);
    // Wait for the claim: the probe is in flight (hanging).
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let claims = host_rows(&run, "held-quota-read");
        if !claims.is_empty() {
            assert_eq!(claims.len(), 1, "one probe claim: {claims:?}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "probe never claimed:\n{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    // Kill -9 the daemon this test started; its identity is re-checked at
    // the kill (same start time, command line naming this run).
    super::soak_kill::kill9_checked(pid, started, &run.root.to_string_lossy());
    assert_one_probe(&run, 1);
    start_runner(&run, &actor);
    assert_eq!(
        host_rows(&run, "held-quota-read").len(),
        1,
        "the claim survives the kill"
    );
    let hold = status_json(&run, &actor)["quota_holds"]
        .as_array()
        .and_then(|rows| rows.iter().find(|h| h["pool"] == RUNTIME).cloned());
    assert_eq!(
        hold.as_ref()
            .and_then(|hold| hold["next_eligible_ms"].as_u64()),
        Some(reset * 1000),
        "the hold keeps its reset: {hold:?}"
    );
    check_no_reprobe(&run, reset, true);
    assert_one_probe(&run, 1);
    let deadline = Instant::now() + Duration::from_secs(300);
    while run.field("tasks", &task, "state").as_deref() != Some("REPORTED") {
        assert!(
            Instant::now() < deadline,
            "work never resumed after the kill; status={}\nclaims={:?}\nschedule={:?}\n{}",
            status_text(&run, &actor),
            host_rows(&run, "held-quota-read"),
            host_rows(&run, "runner-runtime-schedule"),
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(
        run.rows("settled-replies")
            .join("\n")
            .matches("half=present")
            .count(),
        1,
        "worker resumed exactly once on kept half work"
    );
    assert!(
        epoch_secs() >= reset - 1,
        "the work waited out the hold for the reset"
    );
    assert_eq!(
        host_rows(&run, "held-quota-read").len(),
        1,
        "nothing probed twice across the kill"
    );
    assert_one_probe(&run, 1);
}

/// Muse answers no usage probe (its program renews
/// the sign-in in place, so the table names it neither beside nor between
/// turns): the refusal reads as Unknown, the hold keeps its reset, and
/// the work resumes at the reset — nothing cleared early, nothing lost.
#[test]
fn real_iso_quotahold_muse_unknown_probe_keeps_hold_until_reset() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let mut run = start();
    let actor = setup_leader(&mut run);
    let worker = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["meng", "worker", MUSE, MUSE_MODEL, "high"],
    );
    start_runner(&run, &actor);
    wait_quota_pass(&run, 0);
    let hold_secs = 25;
    let task = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:worker:{hold_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &worker,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    let hold = wait_for_muse_hold(&run, &actor);
    let reset = worker_reset(&run, &worker, hold_secs);
    assert_eq!(hold["next_eligible_ms"].as_u64(), Some(reset * 1000));
    // Maintenance passes run while held (the step schedule advances), but
    // no probe may clear muse: the hold keeps its reset until the reset.
    let step_before = host_rows(&run, "runner-runtime-schedule").join("\n");
    assert!(
        step_before.contains("held-quota-read"),
        "maintenance passes run while held: {step_before}"
    );
    wait_quota_pass(&run, make_quota_pass_due(&run, false));
    assert!(
        epoch_secs() + 5 < reset,
        "missed the hold during maintenance"
    );
    while epoch_secs() + 5 < reset {
        let json = status_json(&run, &actor);
        let held = json["quota_holds"].as_array().and_then(|rows| {
            rows.iter()
                .find(|h| h["pool"] == MUSE && h["next_eligible_ms"].as_u64() == Some(reset * 1000))
        });
        assert!(
            held.is_some(),
            "muse hold must persist with its reset until the reset: {json}"
        );
        assert_ne!(
            run.field("tasks", &task, "state").as_deref(),
            Some("REPORTED"),
            "no early resume on Unknown"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    run.until(&task, "state", "REPORTED");
    assert_eq!(
        run.rows("settled-replies")
            .join("\n")
            .matches("half=present")
            .count(),
        1,
        "worker resumed exactly once on kept half work"
    );
    assert!(
        host_rows(&run, "held-quota-read").is_empty(),
        "muse is never asked between turns: no probe claim"
    );
    let after = status_json(&run, &actor);
    assert!(
        after["quota_holds"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|h| h["pool"] != MUSE)),
        "muse hold cleared after reset: {after}"
    );
}

/// A probe returning 3% room (usedPercent 97) with the
/// reset still ahead keeps the hold, finishes `held-quota-read` cleanly, and
/// enqueues the `quota_little_room` notice into the project's `leader-inbox`.
#[test]
fn real_iso_quotahold_codex_little_room_keeps_hold_and_notifies_leader() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let hold_secs = 600;
    let vendor = VENDOR
        .replace("QUOTAHOLD_CODEX = False", "QUOTAHOLD_CODEX = True")
        .replace(
            "QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 0",
            "QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 1",
        )
        .replace(
            "QUOTAHOLD_CODEX_PROBE_USED = 10",
            "QUOTAHOLD_CODEX_PROBE_USED = 97",
        );
    assert!(vendor.contains("QUOTAHOLD_CODEX_PROBE_USED = 97"));
    let mut run = start_with_vendor(&vendor, None);
    let actor = setup_leader(&mut run);
    let worker = spawn_seat(
        &run,
        &["--project", PROJECT, "--actor", &actor],
        ["ceng", "worker", RUNTIME, MODEL, "high"],
    );
    start_runner(&run, &actor);
    wait_quota_pass(&run, 0);
    let task = create_task(
        &run,
        &actor,
        &format!(
            "TIER: T2\nGOAL: QUOTAHOLD-FAIL-RESET:{hold_secs}\nENTRIES: textkit/done.py\nCHECKS: committed.\nLIMITS: textkit only.\nREPORT: done.\n"
        ),
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &worker,
        "--task",
        &task,
        "--tier",
        "T2",
    ]);
    let hold = wait_for_codex_hold(&run, &actor);
    let reset = worker_reset(&run, &worker, hold_secs);
    assert_eq!(hold["next_eligible_ms"].as_u64(), Some(reset * 1000));
    make_quota_pass_due(&run, false);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let readings = run.rows("usage-read-bindings").join("\n");
        let schedule = host_rows(&run, "runner-runtime-schedule");
        // The runner stores the reading before the notice. Wait for the
        // step to clear its retry marker after both writes.
        if readings.contains("Unsigned(3)")
            && !host_rows(&run, "held-quota-read").is_empty()
            && schedule.iter().any(|row| {
                row.starts_with("held-quota-read ")
                    && row.contains("last_ok")
                    && !row.contains("retry_at")
            })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "little-room probe never completed; readings={readings}\nschedule={schedule:?}\n{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    // The schedule row is not the event. `retry_at` is written
    // before the step's effects, and the readings land one commit ahead of
    // the notice, so a poll between the two commits sees a finished-looking
    // schedule with no notice yet. Wait for the notice itself, generously.
    let notice_until = Instant::now() + Duration::from_secs(180);
    let inbox = loop {
        let inbox = run.rows("leader-inbox").join("\n");
        if inbox.contains("quota_little_room")
            && inbox.contains("a little has come back, waiting for more")
        {
            break inbox;
        }
        assert!(
            Instant::now() < notice_until,
            "expected quota_little_room notice in project leader-inbox; got={inbox}\nschedule={:?}\n{}",
            host_rows(&run, "runner-runtime-schedule"),
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    // The notice is enqueued before the step finishes, so the schedule row
    // may still carry the in-flight `retry_at`: wait for the clean row.
    let settled_until = Instant::now() + Duration::from_secs(120);
    let schedule = loop {
        let row = host_rows(&run, "runner-runtime-schedule")
            .into_iter()
            .find(|row| row.starts_with("held-quota-read "))
            .unwrap_or_default();
        if row.contains("last_ok") && !row.contains("retry_at") {
            break row;
        }
        assert!(
            Instant::now() < settled_until,
            "held-quota-read must succeed cleanly, never settled: {row}\ninbox={inbox}\n{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(
        schedule.contains("last_ok") && !schedule.contains("retry_at"),
        "held-quota-read must succeed cleanly: {schedule}"
    );
    let after = status_json(&run, &actor);
    assert!(
        after["quota_holds"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|h| h["pool"] == RUNTIME && h["next_eligible_ms"].as_u64() == Some(reset * 1000))),
        "3 percent room must keep the hold at its reset: {after}"
    );
    assert_ne!(
        run.field("tasks", &task, "state").as_deref(),
        Some("REPORTED"),
        "3 percent room must not resume the task early"
    );
}
