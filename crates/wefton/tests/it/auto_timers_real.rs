#![cfg(target_os = "linux")]

#[path = "support/cmd_fixture.rs"]
mod cmd_fixture;
use crate::harness::time_fmt::*;
use cmd_fixture::*;
use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::validate_limits;
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

#[test]
fn alert_minutes_validate_both_bounds() {
    for key in ["alert_first_minutes", "alert_repeat_cap_minutes"] {
        for (value, valid) in [(0, false), (1, true), (1440, true), (1441, false)] {
            let runner = JsonValue::Object(BTreeMap::from([(
                key.to_string(),
                JsonValue::Number(JsonNumber::Signed(value)),
            )]));
            let limits = JsonValue::Object(BTreeMap::from([("runner".to_string(), runner)]));
            assert_eq!(validate_limits(&limits).is_ok(), valid, "{key}={value}");
        }
    }
}

impl Fixture {
    // These cases start at a runner round. Seed the project like the agents
    // and tasks, avoiding a Git checkout, sandbox init and a background index
    // build for every round. Keep the full project-open path in e1a.
    fn seeded() -> Self {
        use crate::harness::review_loop::{PROJECT, bind, put};

        let temp = crate::disk_scratch::data_dir();
        let data = temp.path().join("data 空");
        std::fs::create_dir(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        put(
            &bind(&data),
            "projects",
            PROJECT,
            [
                ("name", text("demo")),
                ("openedBy", text("human:test")),
                ("policy", JsonValue::Object(BTreeMap::new())),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
            ],
        );
        Self {
            _temp: temp,
            data,
            project: PROJECT.into(),
        }
    }

    fn new() -> Option<Self> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let data = root.join("data 空");
        let evidence = root.join("evidence");
        let bin = root.join("bin");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&evidence).unwrap();
        std::fs::create_dir(&bin).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("one"), "one").unwrap();
        git(&repo, &["add", "one"]);
        git(&repo, &["commit", "-qm", "one"]);
        for name in ["podman", "bwrap"] {
            let path = bin.join(name);
            wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
                .unwrap();
        }
        let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .current_dir(&repo)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &root)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", &root)
            .args([
                "--exact",
                "auto_timers_real::sandbox_test_support::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_DATA", &data)
            .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
            .output()
            .unwrap();
        let uid = std::fs::metadata("/usr").unwrap().uid();
        if uid != 0 {
            eprintln!("SKIP: unmapped root in the sandbox");
            return None;
        }
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let roots = data.join("sandbox/approved-roots.json");
        std::fs::write(&roots, serde_json::json!({"write": [root]}).to_string()).unwrap();
        std::fs::set_permissions(roots, std::fs::Permissions::from_mode(0o600)).unwrap();
        let output = crate::harness::ext::wefton_command()
            .args([
                "project",
                "open",
                "--actor",
                "human:test",
                "--name",
                "demo",
                "--repo",
            ])
            .arg(&repo)
            .arg("--worktree")
            .arg(root.join("worker"))
            .arg("--evidence-dir")
            .arg(evidence)
            .args(["--owner-agent", "worker-1", "--data-dir"])
            .arg(&data)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let row: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        Some(Self {
            _temp: temp,
            data,
            project: row["id"].as_str().unwrap().into(),
        })
    }
    fn run(&self, args: &[&str]) -> Output {
        crate::harness::ext::wefton_command()
            .args(args)
            .args(["--project", &self.project, "--data-dir"])
            .arg(&self.data)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.run(&["runner", "stop"]);
    }
}

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn store(f: &Fixture) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: f.data.join("projects").join(&f.project),
        lock_timeout: std::time::Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}

fn iso_now_minus(minutes: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    iso_ms(now - minutes as i64 * 60_000)
}

fn iso_now_plus(minutes: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    iso_ms(now + minutes as i64 * 60_000)
}

fn agent(store: &FileStore, project: &str, id: &str, role: &str, paused: bool) {
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("role".into(), text(role)),
                    ("status".into(), text("IDLE")),
                    ("paused".into(), JsonValue::Bool(paused)),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), text("explicit")),
                                ("effort".into(), text("explicit")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn message(
    store: &FileStore,
    id: &str,
    project: &str,
    from: &str,
    to: &str,
    kind: &str,
    body: BTreeMap<String, JsonValue>,
    queued_at: &str,
    state: &str,
    task_id: Option<&str>,
    key: &str,
    seq: u64,
) {
    let mut fields = BTreeMap::from([
        ("schema_version".into(), text("1")),
        ("message_id".into(), text(id)),
        ("project_id".into(), text(project)),
        ("from".into(), text(from)),
        ("to".into(), text(to)),
        ("type".into(), text(kind)),
        ("body".into(), JsonValue::Object(body)),
        ("idempotency_key".into(), text(key)),
        ("seq".into(), num(seq)),
        ("delivery_state".into(), text(state)),
        ("queued_at".into(), text(queued_at)),
        ("priority".into(), text("normal")),
        ("response_required".into(), JsonValue::Bool(false)),
        ("thread_id".into(), JsonValue::Null),
        ("correlation_id".into(), JsonValue::Null),
        ("contextPolicy".into(), JsonValue::Null),
        ("outcome".into(), JsonValue::Null),
    ]);
    if let Some(task) = task_id {
        fields.insert("task_id".into(), text(task));
    }
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn task(store: &FileStore, id: &str, fields: BTreeMap<String, JsonValue>) {
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn settled(store: &FileStore, id: &str, project: &str, agent: &str, request: &str, reply: &str) {
    store
        .insert(
            "settled-replies",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("project_id".into(), text(project)),
                    ("agent_id".into(), text(agent)),
                    ("message_id".into(), text(request)),
                    ("turn_id".into(), text("turn_1")),
                    ("session_id".into(), text("session_1")),
                    ("reply".into(), text(reply)),
                    // A finished reviewer's answer: the timer reads it.
                    ("early".into(), JsonValue::Bool(false)),
                    (
                        "addressed_message_ids".into(),
                        JsonValue::Array(vec![text(request)]),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn alert_key(store: &FileStore, key: &str, kind: &str, item: &str, step: u64) {
    store
        .insert(
            "runner-alerts",
            &InsertRecord {
                id: key.into(),
                fields: [
                    ("kind".into(), text(kind)),
                    ("item".into(), text(item)),
                    ("step".into(), num(step)),
                    ("message_id".into(), text("msg_seed")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn timer_blockers(store: &FileStore) -> Vec<StoredRecord> {
    store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&text("BLOCKER"))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if body.get("kind") == Some(&text("timer_alert")))
        })
        .unwrap()
}

fn blocker_text(row: &StoredRecord) -> String {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn review_body(task: &str) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("kind".into(), text("review_request")),
        ("taskId".into(), text(task)),
        ("reportRevision".into(), num(1)),
        ("text".into(), text("review it")),
    ])
}

fn reported_task(
    project: &str,
    worker: &str,
    reviewer: &str,
    request: &str,
) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("projectId".into(), text(project)),
        ("state".into(), text("REPORTED")),
        ("assignee".into(), text(worker)),
        (
            "mod".into(),
            wefton_mods::core::builtin_selection().to_json(),
        ),
        ("creator".into(), text("lead_e0")),
        ("reviewerAgentId".into(), text(reviewer)),
        ("reviewRequestMessageId".into(), text(request)),
        ("reportRevision".into(), num(1)),
        ("reworkRound".into(), num(0)),
    ])
}

#[test]
fn e0_running_never_alerts() {
    use wefton_execution_ports::runner_host::RunnerHostPort;
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e0_reviewer____________1";
    let worker = "agent_e0_worker_____________1";
    let leader = "lead_e0";
    let req = "msg_e0_request____________1";
    let task_id = "task_00000000000000000000000000000001";
    agent(&store, &f.project, reviewer, "reviewer", false);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    task(
        &store,
        task_id,
        reported_task(&f.project, worker, reviewer, req),
    );
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(65),
        "QUEUED",
        Some(task_id),
        "seed-e0",
        1,
    );
    let pid = std::process::id();
    let host = wefton_process::native_runner_host(None).unwrap();
    let started = host
        .process_start_identity(pid, std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{}:{}", f.project, reviewer),
                fields: [
                    ("project_id".into(), text(&f.project)),
                    ("agent_id".into(), text(reviewer)),
                    ("pid".into(), num(pid as u64)),
                    ("process_started_at".into(), num(started)),
                    ("message_id".into(), text(req)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        timer_blockers(&store).is_empty(),
        "no alert while the review runs"
    );
    assert!(
        store.list("runner-alerts", &|_| true).unwrap().is_empty(),
        "no alert key while the review runs"
    );
    assert!(
        store.list("runs", &|_| true).unwrap().is_empty(),
        "the live turn is not restarted"
    );
}

/// A worker on the API route `local` (100 tokens a day) with a message waiting,
/// and the machine's store.
struct RouteRig {
    f: Fixture,
    project: FileStore,
    machine: FileStore,
    now: u64,
}

const API_WORKER: &str = "agent_e0_api_worker_________1";
const API_LEADER: &str = "lead_e0_api";

impl RouteRig {
    fn new() -> Self {
        use wefton_usage::api_route;
        let f = Fixture::seeded();
        let project = store(&f);
        let machine = open_file_store(FileStoreOptions {
            dir: f.data.clone(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        });
        let row = InsertRecord {
            id: "local".into(),
            fields: [
                ("baseUrl".into(), text("http://127.0.0.1:1/v1/")),
                ("model".into(), text("m")),
                ("dayTokens".into(), num(100)),
            ]
            .into(),
        };
        machine.insert(api_route::PROVIDERS, &row).unwrap();
        agent(&project, &f.project, API_WORKER, "worker", false);
        agent(&project, &f.project, API_LEADER, "leader", true);
        project
            .update("agents", API_WORKER, None, &mut |row| {
                row.fields
                    .insert("runtimePluginId".into(), text(api_route::RUNTIME));
                row.fields.insert("modelId".into(), text("local"));
                Ok(None)
            })
            .unwrap();
        message(
            &project,
            "msg_e0_api_work_____________1",
            &f.project,
            API_LEADER,
            API_WORKER,
            "QUESTION",
            BTreeMap::from([("text".into(), text("work"))]),
            &iso_now_minus(1),
            "QUEUED",
            None,
            "seed-e0-api",
            1,
        );
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        wefton_foundation::local_time::install(wefton_host_state::local_clock::utc_offset);
        Self {
            f,
            project,
            machine,
            now,
        }
    }

    fn appoint_leader(&self) {
        let row = InsertRecord {
            id: self.f.project.clone(),
            fields: [("leaderId".into(), text(API_LEADER))].into(),
        };
        self.project
            .insert(wefton_state_ports::leader_inbox::LEADER_RECORD, &row)
            .unwrap();
    }

    /// A turn that used the day up in a process that is gone. `whose` is the
    /// project it ran for, when it had a name.
    fn use_up(&self, whose: Option<&str>) {
        use wefton_usage::api_route::{self, Book, Limit, Limits, Reserve, Runner, Used};
        let book = Book {
            id: "other".into(),
            route: "local".into(),
            runner: Runner {
                pid: u32::MAX,
                started: "gone".into(),
            },
            fixed: Some(Limits {
                turn: Limit::Off,
                day: Limit::Off,
                single: true,
            }),
        };
        if let Some(project) = whose {
            let messages = ["msg_other".to_string()];
            api_route::name_turn(
                &self.machine,
                &book,
                project,
                API_WORKER,
                "turn_other",
                &messages,
                self.now,
            )
            .unwrap();
        }
        let ask = Reserve {
            attempt: 1,
            provider: "local",
            model: "m",
            input: 1,
            want: 2,
            taken: 0,
            free: false,
        };
        api_route::reserve(&self.machine, &book, &ask, self.now)
            .unwrap()
            .unwrap();
        let used = Used {
            counted: 500,
            input: 500,
            ..Used::default()
        };
        api_route::settle(&self.machine, "other", 1, &used).unwrap();
    }

    fn round(&self) {
        let result = self.f.run(&["runner", "run", "--once"]);
        let said = String::from_utf8_lossy(&result.stderr).into_owned();
        assert!(result.status.success(), "{said}");
    }

    fn holds(&self) -> usize {
        let held = wefton_usage::runtime_holds::peek_all(&self.machine, self.now * 1_000);
        held.unwrap().len()
    }

    /// How many messages to the leader say `part`.
    fn told(&self, part: &str) -> usize {
        let sent = self.project.list("messages", &|row| {
            row.fields.get("to") == Some(&text(API_LEADER))
        });
        let sent = sent.unwrap();
        sent.iter()
            .filter(|row| blocker_text(row).contains(part))
            .count()
    }

    fn nothing_started(&self) {
        assert!(
            self.project.list("runs", &|_| true).unwrap().is_empty(),
            "nothing was started"
        );
    }
}

const DAY_WAIT: &str = "route local waits: the limit";
const NEAR_LIMIT: &str = "route local has used 500% of the limit";
const TURN_STOP: &str = "stopped at the turn limit of route local";

/// An API route whose day is used up by somebody else's turn: the runner itself
/// holds its work back, starts nothing, and tells the leader until when. It
/// lets the work go as soon as the limit allows it, whoever changed it.
#[test]
fn e0_runner_holds_a_spent_api_route_and_says_until_when() {
    let rig = RouteRig::new();
    rig.appoint_leader();
    rig.use_up(None);
    rig.round();
    assert_eq!(rig.holds(), 1, "the runner holds the route itself");
    // The next rounds say why the work waits, once.
    rig.round();
    rig.round();
    assert_eq!(rig.told(DAY_WAIT), 1);
    let until = wefton_foundation::local_time::next_local_day(rig.now);
    let when = wefton_foundation::local_time::local_text(until);
    let rows = rig
        .project
        .list("messages", &|row| blocker_text(row).contains(DAY_WAIT))
        .unwrap();
    let JsonValue::Object(body) = &rows[0].fields["body"] else {
        panic!("missing wait body")
    };
    assert_eq!(body["reset_at_ms"], num(until * 1000));
    assert!(blocker_text(&rows[0]).contains(&when));
    assert!(
        wefton_agents::runner_svc::wake::held_for_quota(&rig.project, &rig.f.project, "pi.pi")
            .iter()
            .any(|a| a == API_WORKER)
    );
    rig.nothing_started();
    // The limit is changed behind the runner's back: the next round sees it.
    rig.machine
        .update(
            wefton_usage::api_route::PROVIDERS,
            "local",
            None,
            &mut |row| {
                row.fields.insert("dayTokens".into(), text("off"));
                Ok(None)
            },
        )
        .unwrap();
    rig.project
        .update("agents", API_WORKER, None, &mut |row| {
            row.fields.insert("paused".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    rig.round();
    assert_eq!(rig.holds(), 0);
}

/// The process that crossed the line and stopped at the turn limit is gone, and
/// there is no leader at first: both notices go out, once, as soon as there is
/// one. The agent that stopped waits for a raise, so nobody is told that it
/// goes on by itself when the day turns.
#[test]
fn e0_api_route_notices_wait_for_a_leader_and_outlive_their_process() {
    use wefton_usage::api_route::{self, TurnStop};
    let rig = RouteRig::new();
    rig.use_up(Some(&rig.f.project));
    let stop = TurnStop {
        project: rig.f.project.clone(),
        agent: API_WORKER.into(),
        route: "local".into(),
        limit: 9_000_000,
        at: rig.now,
    };
    api_route::stop_turn(&rig.machine, &stop).unwrap();
    rig.round();
    rig.round();
    for part in [NEAR_LIMIT, TURN_STOP, DAY_WAIT] {
        assert_eq!(rig.told(part), 0, "there is nobody to tell: {part}");
    }
    rig.appoint_leader();
    for _ in 0..3 {
        rig.round();
    }
    assert_eq!(rig.told(NEAR_LIMIT), 1);
    assert_eq!(rig.told(TURN_STOP), 1);
    assert_eq!(rig.told(DAY_WAIT), 0, "a new day does not help this agent");
    rig.nothing_started();
}

#[test]
fn e1a_review_alert() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e1a_reviewer___________1";
    let worker = "agent_e1a_worker____________1";
    let leader = "lead_e1a";
    let req = "msg_e1a_request___________1";
    let task_id = "task_00000000000000000000000000000002";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = reported_task(&f.project, worker, reviewer, req);
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_id),
        "seed-e1a",
        1,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(blockers.len(), 1, "one BLOCKER for the due review");
    let blocker = &blockers[0];
    assert_eq!(blocker.fields.get("to"), Some(&text(leader)));
    let key = format!("review_request:{req}:15");
    assert_eq!(
        blocker.fields.get("idempotency_key"),
        Some(&text(&key)),
        "idempotency key names kind, item and step"
    );
    let body = blocker_text(blocker);
    for needle in [req, task_id, "15", "wefton task show", "審查", "--project"] {
        assert!(body.contains(needle), "missing {needle}: {body}");
    }
    assert!(!body.contains("review record"), "{body}");
    assert!(
        store.get("runner-alerts", &key).unwrap().is_some(),
        "the alert key is recorded"
    );
}

#[test]
fn e1b_same_step_silent() {
    let f = Fixture::seeded();
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e1b_reviewer___________1";
    let worker = "agent_e1b_worker____________1";
    let leader = "lead_e1b";
    let req = "msg_e1b_request___________1";
    let task_id = "task_00000000000000000000000000000003";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = reported_task(&f.project, worker, reviewer, req);
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(17),
        "QUEUED",
        Some(task_id),
        "seed-e1b",
        1,
    );
    alert_key(
        &store,
        &format!("review_request:{req}:15"),
        "review_request",
        req,
        15,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        timer_blockers(&store).is_empty(),
        "the recorded step stays silent"
    );
    assert_eq!(
        store.list("runner-alerts", &|_| true).unwrap().len(),
        1,
        "no second key row"
    );
}

#[test]
fn e1c_review_next_step() {
    let f = Fixture::seeded();
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e1c_reviewer___________1";
    let worker = "agent_e1c_worker____________1";
    let leader = "lead_e1c";
    let req = "msg_e1c_request___________1";
    let task_id = "task_00000000000000000000000000000004";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    let mut fields = reported_task(&f.project, worker, reviewer, req);
    fields.insert("creator".into(), text(leader));
    task(&store, task_id, fields);
    message(
        &store,
        req,
        &f.project,
        leader,
        reviewer,
        "QUESTION",
        review_body(task_id),
        &iso_now_minus(32),
        "QUEUED",
        Some(task_id),
        "seed-e1c",
        1,
    );
    alert_key(
        &store,
        &format!("review_request:{req}:15"),
        "review_request",
        req,
        15,
    );
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let blockers = timer_blockers(&store);
    assert_eq!(blockers.len(), 1, "one BLOCKER for the next step");
    assert_eq!(blockers[0].fields.get("to"), Some(&text(leader)));
    let key = format!("review_request:{req}:30");
    assert_eq!(blockers[0].fields.get("idempotency_key"), Some(&text(&key)));
    assert_eq!(
        store.list("runner-alerts", &|_| true).unwrap().len(),
        2,
        "both step keys are recorded"
    );
}

#[test]
fn e2a_verdict_recorded_no_alert() {
    let f = Fixture::seeded();
    println!("data directory: {}", f.data.display());
    let store = store(&f);
    let reviewer = "agent_e2a_reviewer___________1";
    let worker = "agent_e2a_worker____________1";
    let leader = "lead_e2a";
    agent(&store, &f.project, reviewer, "reviewer", true);
    agent(&store, &f.project, worker, "worker", true);
    agent(&store, &f.project, leader, "leader", true);
    for (tag, state, task_id) in [
        ("a", "QUEUED", "task_00000000000000000000000000000005"),
        ("b", "FAILED", "task_00000000000000000000000000000006"),
    ] {
        let req = format!("msg_e2a_request_{tag}_______1");
        let copy_dir = f.data.join(format!("review-copies/e2a{tag}/work/files"));
        let mut fields = reported_task(&f.project, worker, reviewer, &req);
        fields.insert("creator".into(), text(leader));
        fields.insert(
            "reviewCopy".into(),
            JsonValue::Object(BTreeMap::from([
                ("dir".into(), text(&copy_dir.to_string_lossy())),
                ("reviewerAgentId".into(), text(reviewer)),
                ("reportRevision".into(), num(1)),
            ])),
        );
        task(&store, task_id, fields);
        message(
            &store,
            &req,
            &f.project,
            leader,
            reviewer,
            "QUESTION",
            review_body(task_id),
            &iso_now_minus(17),
            state,
            Some(task_id),
            &format!("seed-e2a-{tag}"),
            if tag == "a" { 1 } else { 2 },
        );
        settled(
            &store,
            &format!("reply:e2a{tag}"),
            &f.project,
            reviewer,
            &req,
            &format!(
                "VERDICT PASS {task_id}: solid work\nCHECK build: exit 0\nFindings: criteria met."
            ),
        );
    }
    let result = f.run(&["runner", "run", "--once"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for task_id in [
        "task_00000000000000000000000000000005",
        "task_00000000000000000000000000000006",
    ] {
        let task = store.get("tasks", task_id).unwrap().unwrap();
        let reviews = match task.fields.get("reviews") {
            Some(JsonValue::Array(reviews)) => reviews.clone(),
            other => panic!("no reviews recorded for {task_id}: {other:?}"),
        };
        let recorded = reviews.iter().any(|review| {
            let JsonValue::Object(entry) = review else {
                return false;
            };
            entry.get("verdict") == Some(&text("PASS"))
                && entry.get("reviewerAgentId") == Some(&text(reviewer))
        });
        assert!(
            matches!(&reviews[0],JsonValue::Object(row) if matches!(row.get("checks"),Some(JsonValue::Array(a)) if a.len()==1)),
            "timer lost check evidence {reviews:?}"
        );
        assert!(recorded, "PASS verdict recorded for {task_id}: {reviews:?}");
    }
    let req_a = "msg_e2a_request_a_______1";
    let recorded = store.get("messages", req_a).unwrap().unwrap();
    assert_eq!(
        recorded.fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED")),
        "the recorded request is acknowledged"
    );
    assert!(
        timer_blockers(&store).is_empty(),
        "a recorded verdict never alerts"
    );
    assert!(
        store.list("runner-alerts", &|_| true).unwrap().is_empty(),
        "no alert key without an alert"
    );
}

#[path = "auto_timer_recovery_cases.rs"]
mod recovery;
