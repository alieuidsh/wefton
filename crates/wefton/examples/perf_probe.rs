//! Performance probe (development only, never shipped): seed a fixture
//! data directory and time the library-level reads that have no CLI of
//! their own (`task list`, `inbox`). The release binary never contains it:
//! it is an example target, run from the harness with `cargo run -p wefton
//! --example perf_probe`.
//!
//! 效能探針（僅供開發，不出貨）：為報酬目錄植入固定資料，並測量沒有
//! CLI 的函式庫讀取（工作清單、收件匣）。

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(probe::run());
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("perf_probe needs Linux / perf_probe 需要 Linux");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
mod probe {
    use std::collections::BTreeMap;
    use std::time::Instant;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::messages::MessageService;
    use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
    use wefton_state_ports::store::{InsertRecord, StorePort};

    const PROJECT: &str = "project_00000000000000000000000000009901";
    const AGENT0: &str = "agent_00000000000000000000000000009902";
    const AUTHOR: &str = "agent_0000000000000000000000000000990a";
    const REVIEWER: &str = "agent_0000000000000000000000000000990b";
    const LEADER: &str = "agent_0000000000000000000000000000990c";

    fn usage() -> ! {
        eprintln!(
            "Usage: perf_probe seed <data-dir> [--tasks N] [--messages N] [--agents N]\n       perf_probe seed-review <data-dir> --worktree <path> [--tasks N]\n       perf_probe set-network-none <data-dir> --project ID\n       perf_probe task-list <data-dir> [--project ID]\n       perf_probe inbox <data-dir> [--project ID] [--agent ID] [--limit N]\n\
             用法：perf_probe seed <資料目錄> | seed-review <資料目錄> | task-list <資料目錄> | inbox <資料目錄>"
        );
        std::process::exit(2);
    }

    fn fail(reason: &str, detail: &str) -> ! {
        eprintln!("perf_probe: {reason}: {detail} / {reason}：{detail}");
        std::process::exit(1);
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.to_string())
    }

    fn number(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    fn flag(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    fn count(args: &[String], name: &str, default: u64) -> u64 {
        flag(args, name)
            .map(|v| v.parse().unwrap_or_else(|_| usage()))
            .unwrap_or(default)
    }

    fn hex_id(kind: &str, n: u64) -> String {
        format!("{kind}_{n:032x}")
    }

    fn compose_at(data_dir: &std::path::Path) -> wefton_cli::compose::ServiceSet {
        // Service composition pins an absolute data root.
        let absolute = if data_dir.is_absolute() {
            data_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join(data_dir)
        };
        let context = GlobalContext {
            data_dir: absolute,
            data_source: "perf".to_string(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".to_string(),
        };
        wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
            .unwrap_or_else(|failure| fail("compose failed", &failure.cause.message))
    }

    fn close(set: &mut wefton_cli::compose::ServiceSet) {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        if let Err(error) = wefton_cli::compose::close_service_set(
            set,
            &PlatformDeadline {
                operation_id: "perf-probe".to_string(),
                phase: "close".to_string(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        ) {
            fail("close failed", &error.message);
        }
    }

    fn put(store: &dyn StorePort, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.to_string(),
                    fields,
                },
            )
            .unwrap_or_else(|error: WeftonError| fail("seed insert failed", &error.message));
    }

    fn seed(data_dir: &std::path::Path, args: &[String]) -> i32 {
        let tasks = count(args, "--tasks", 500);
        let messages = count(args, "--messages", 500);
        let agents = count(args, "--agents", 4).max(1);
        let project = flag(args, "--project").unwrap_or_else(|| PROJECT.to_string());
        std::fs::create_dir_all(data_dir.join("projects").join(&project))
            .unwrap_or_else(|error| fail("cannot create project dir", &error.to_string()));
        let mut set = compose_at(data_dir);
        let state = set
            .state_inputs()
            .unwrap_or_else(|| fail("compose has no state", "no state inputs"));
        put(
            state.state.store(),
            "projects",
            &project,
            BTreeMap::from([
                ("name".to_string(), text("perf")),
                ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
            ]),
        );
        let store = state
            .state
            .project_store(&project)
            .unwrap_or_else(|error| fail("no project store", &error.message));
        let mut agent_ids = Vec::new();
        for i in 0..agents {
            let id = if i == 0 && flag(args, "--project").is_none() {
                AGENT0.to_string()
            } else {
                hex_id("agent", 0x9910 + i)
            };
            put(
                store,
                "agents",
                &id,
                BTreeMap::from([
                    ("projectId".to_string(), text(&project)),
                    ("role".to_string(), text("worker")),
                    ("name".to_string(), text(&format!("perf-{i}"))),
                    ("status".to_string(), text("IDLE")),
                    ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
                ]),
            );
            agent_ids.push(id);
        }
        for i in 0..tasks {
            put(
                store,
                "tasks",
                &hex_id("task", 0x10000 + i),
                BTreeMap::from([
                    ("projectId".to_string(), text(&project)),
                    ("creator".to_string(), text("human:perf")),
                    ("description".to_string(), text(&format!("perf task {i}"))),
                    ("state".to_string(), text("READY")),
                    (
                        "createdAt".to_string(),
                        text(&format!(
                            "2026-01-01T00:{:02}:{:02}.000Z",
                            (i / 60) % 60,
                            i % 60
                        )),
                    ),
                ]),
            );
        }
        for i in 0..messages {
            let from = if i % 5 == 0 {
                "human:perf".to_string()
            } else {
                agent_ids[(i as usize) % agent_ids.len()].clone()
            };
            put(
                store,
                "messages",
                &hex_id("msg", 0x20000 + i),
                BTreeMap::from([
                    ("to".to_string(), text(AGENT0)),
                    ("from".to_string(), text(&from)),
                    ("project_id".to_string(), text(&project)),
                    ("seq".to_string(), number(i + 1)),
                    ("delivery_state".to_string(), text("QUEUED")),
                    ("queued_at".to_string(), text("2026-01-01T00:00:00.000Z")),
                    ("type".to_string(), text("INFO")),
                ]),
            );
        }
        close(&mut set);
        println!(
            "{{\"project\": \"{project}\", \"agent\": \"{AGENT0}\", \"tasks\": {tasks}, \"messages\": {messages}, \"agents\": {agents}}}"
        );
        0
    }

    /// Review fixture mirroring the N01 review CLI tests: a project bound
    /// to a worktree, a model catalog, three agents and N reported tasks
    /// with runner evidence, ready for `review assign`.
    fn seed_review(data_dir: &std::path::Path, args: &[String]) -> i32 {
        let Some(worktree) = flag(args, "--worktree") else {
            usage();
        };
        let tasks = count(args, "--tasks", 10);
        let project = flag(args, "--project").unwrap_or_else(|| PROJECT.to_string());
        std::fs::create_dir_all(data_dir.join("projects").join(&project))
            .unwrap_or_else(|error| fail("cannot create project dir", &error.to_string()));
        let mut set = compose_at(data_dir);
        let state = set
            .state_inputs()
            .unwrap_or_else(|| fail("compose has no state", "no state inputs"));
        let policy = JsonValue::Object(BTreeMap::from([(
            "limits".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "runner".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "auto_start".to_string(),
                    JsonValue::Bool(false),
                )])),
            )])),
        )]));
        put(
            state.state.store(),
            "projects",
            &project,
            BTreeMap::from([
                ("name".to_string(), text("perf")),
                ("createdAt".to_string(), text("2026-01-01T00:00:00.000Z")),
                ("repo".to_string(), text(&worktree)),
                ("policy".to_string(), policy),
            ]),
        );
        let catalog = JsonValue::Array(
            ["gpt-5.6-terra", "gpt-5.6-sol"]
                .iter()
                .map(|model| {
                    JsonValue::Object(BTreeMap::from([
                        ("model".to_string(), text(model)),
                        ("cli".to_string(), text("openai.codex")),
                        ("cliId".to_string(), text(model)),
                        (
                            "efforts".to_string(),
                            JsonValue::Array(vec![text("low"), text("high")]),
                        ),
                    ]))
                })
                .collect(),
        );
        put(
            state.state.store(),
            "model-policy",
            "policy",
            BTreeMap::from([("catalog".to_string(), catalog)]),
        );
        let store = state
            .state
            .project_store(&project)
            .unwrap_or_else(|error| fail("no project store", &error.message));
        for (id, role, model) in [
            (AUTHOR, "worker", "gpt-5.6-terra"),
            (REVIEWER, "reviewer", "gpt-5.6-sol"),
            (LEADER, "leader", "gpt-5.6-terra"),
        ] {
            put(
                store,
                "agents",
                id,
                BTreeMap::from([
                    ("projectId".to_string(), text(&project)),
                    ("role".to_string(), text(role)),
                    ("name".to_string(), text(role)),
                    ("status".to_string(), text("IDLE")),
                    ("runtimePluginId".to_string(), text("openai.codex")),
                    ("modelId".to_string(), text(model)),
                    ("effort".to_string(), text("high")),
                    ("createdAt".to_string(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".to_string(),
                        JsonValue::Object(BTreeMap::from([
                            ("model".to_string(), text("explicit")),
                            ("effort".to_string(), text("explicit")),
                        ])),
                    ),
                    ("worktree".to_string(), text(&worktree)),
                ]),
            );
        }
        let mut ids = Vec::new();
        for i in 0..tasks {
            let id = hex_id("task", 0x30000 + i);
            let evidence = serde_json::json!({
                "checks": [{
                    "name": "n01-sh-check",
                    "argv": ["sh", "-n", "work.txt"],
                    "exitCode": 2,
                    "logSha256": "1".repeat(64),
                    "sourceHash": "3".repeat(64),
                    "stdoutTail": "runner log should not enter the prompt"
                }],
                "runnerEvidence": {"reportRevision": 1, "outcome": "failed"},
                "reportedChecks": [{"name": "forged-check", "exitCode": 0}]
            });
            let JsonValue::Object(mut fields) =
                wefton_storage::st_state_files::parse_json_text(&evidence.to_string())
                    .unwrap_or_else(|error: WeftonError| {
                        fail("evidence json failed", &error.message)
                    })
            else {
                fail("evidence json failed", "not an object");
            };
            fields.insert("projectId".to_string(), text(&project));
            wefton_state_ports::assignee::set_holder(&mut fields, AUTHOR, JsonValue::Null, None)
                .unwrap();
            fields.insert("state".to_string(), text("REPORTED"));
            fields.insert("description".to_string(), text("repair the file"));
            fields.insert("summary".to_string(), text("original report"));
            fields.insert("reportRevision".to_string(), number(1));
            put(store, "tasks", &id, fields);
            ids.push(format!("\"{id}\""));
        }
        close(&mut set);
        println!(
            "{{\"project\": \"{project}\", \"reviewer\": \"{REVIEWER}\", \"tasks\": [{}]}}",
            ids.join(", ")
        );
        0
    }

    /// Set policy.sandbox.network = "none" on a project row, mirroring the
    /// session e2e fixture: community (unverified) runtimes only launch
    /// without full network.
    fn set_network_none(data_dir: &std::path::Path, args: &[String]) -> i32 {
        let Some(project) = flag(args, "--project") else {
            usage();
        };
        let mut set = compose_at(data_dir);
        let state = set
            .state_inputs()
            .unwrap_or_else(|| fail("compose has no state", "no state inputs"));
        state
            .state
            .store()
            .update("projects", &project, None, &mut |record| {
                let policy = record
                    .fields
                    .entry("policy".to_string())
                    .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                let JsonValue::Object(policy) = policy else {
                    return Err(WeftonError {
                        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                        message: "project policy is not an object".to_string(),
                        details: BTreeMap::new(),
                    });
                };
                let sandbox = policy
                    .entry("sandbox".to_string())
                    .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                let JsonValue::Object(sandbox) = sandbox else {
                    return Err(WeftonError {
                        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                        message: "project sandbox policy is not an object".to_string(),
                        details: BTreeMap::new(),
                    });
                };
                sandbox.insert("network".to_string(), text("none"));
                // Launch policy is confirmed only when policyRevision equals
                // the stored version; the update bumps the version by one.
                record.fields.insert(
                    "policyRevision".to_string(),
                    number(record.version.saturating_add(1)),
                );
                Ok(Some(record.clone()))
            })
            .unwrap_or_else(|error| fail("policy update failed", &error.message));
        close(&mut set);
        println!("{{\"project\": \"{project}\", \"network\": \"none\"}}");
        0
    }

    fn task_list(data_dir: &std::path::Path, args: &[String]) -> i32 {
        let project = flag(args, "--project").unwrap_or_else(|| PROJECT.to_string());
        let mut set = compose_at(data_dir);
        let handles = set.handles();
        let start = Instant::now();
        let rows = MessageService::list_tasks(&*handles, &project)
            .unwrap_or_else(|error| fail("task list failed", &error.message));
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        close(&mut set);
        println!("{{\"rows\": {}, \"ms\": {ms:.3}}}", rows.len());
        0
    }

    fn inbox(data_dir: &std::path::Path, args: &[String]) -> i32 {
        let project = flag(args, "--project").unwrap_or_else(|| PROJECT.to_string());
        let agent = flag(args, "--agent").unwrap_or_else(|| AGENT0.to_string());
        let limit = count(args, "--limit", 50).min(u32::MAX as u64) as u32;
        let mut set = compose_at(data_dir);
        let handles = set.handles();
        let start = Instant::now();
        let page = MessageService::inbox(&*handles, &agent, 0, limit)
            .unwrap_or_else(|error| fail("inbox failed", &error.message));
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let _ = project;
        let rows = match &page {
            JsonValue::Object(map) => map
                .get("messages")
                .and_then(|v| match v {
                    JsonValue::Array(items) => Some(items.len()),
                    _ => None,
                })
                .unwrap_or(0),
            _ => 0,
        };
        close(&mut set);
        println!("{{\"rows\": {rows}, \"ms\": {ms:.3}}}");
        0
    }

    pub fn run() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.len() < 2 {
            usage();
        }
        let data_dir = std::path::PathBuf::from(&args[1]);
        match args[0].as_str() {
            "seed" => seed(&data_dir, &args),
            "seed-review" => seed_review(&data_dir, &args),
            "set-network-none" => set_network_none(&data_dir, &args),
            "task-list" => task_list(&data_dir, &args),
            "inbox" => inbox(&data_dir, &args),
            _ => usage(),
        }
    }
}
