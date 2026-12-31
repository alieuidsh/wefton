# Production harness (`crates/wefton/tests/harness/`)

One-line setup over the REAL production wiring — no fakes, no in-memory
stores, no parallel facades:

```rust
mod harness;
let h = harness::Prod::new();
```

`Prod::new()` composes the exact production service graph the installed
binary uses (`wefton::n01_service_factories()` +
`wefton_cli::compose::compose`) and then runs the same production data-dir
initialisation the CLI handlers run
(`wefton::n01_commands::imp::ensure_bootstrap_directories`, called from
`with_services` in `n01_commands.rs`), so `locks/`, `budget/` and every
future bootstrap directory come from that one production source, on a fresh
temp data dir with a real
`FileStore` (`open_file_store`), a real audit log, real state ports and the
production `NativeClock` (the production code takes a clock port, so no
settable clock is used). `Prod::new_with_scripted_runtime()` composes that
same graph with only the runtime-process boundary stubbed (the per-instance
seam `wefton::n01_service_factories_with_harness_transports`, carried in the
`Prod` value and in that composition's execution-factory closure): the
scripted `NativeRpcTransport` over the scripted process, and no
retained launch backend. The composed `ServiceSet` owns the graph for the
life of `Prod`, so nothing leaks. Every family method calls the named
production entry directly. Stubs exist ONLY in `harness::ext`: the subprocess
boundary (the built production binary, awaited by `run_command_timeout` with
a deadline, a process-group kill of the whole tree and pipe collection
bounded by `OUTPUT_GRACE`; diagnostics name the program only, never its
arguments) and the scripted runtime process behind the production
`NativeRpcTransport` for `run_host`.

Each example below is the verbatim five-line body of the named test (the
file carries `#[test]` / `#[rustfmt::skip]` and `mod harness;` above it).
Every name in an example is a literal or exists in `harness::` or in a crate
the test file depends on; no example uses a test-local helper or constant.

## Families

Sessions: `SessionService::run_host`
(`crates/sessions/src/session_command.rs:913`, via the production
`SessionCoordinator` from `n01_sessions::construct`) with the production
recovery-settlement + journal + failures wiring, over the production N01
owner set with the process-launch boundary stubbed. Copied from
`crates/wefton/tests/acc_sessions.rs`, test
`sessions_example_reports_one_settlement`:

```rust
let h = harness::Prod::new_with_scripted_runtime();
h.seed_session_host("project_0123456789abcdef0123456789abcdef", "agent_1123456789abcdef0123456789abcdef", "agent_0123456789abcdef0123456789abcdef");
h.send(&wefton_contracts::proto_envelope::EnvelopeInput { project_id: "project_0123456789abcdef0123456789abcdef".into(), from: "agent_1123456789abcdef0123456789abcdef".into(), to: "agent_0123456789abcdef0123456789abcdef".into(), message_type: wefton_contracts::proto_vocab::MessageType::Info, body: [("text".into(), wefton_foundation::core_error::JsonValue::String("start".into()))].into(), idempotency_key: "harness-example-1".into(), task_id: None, thread_id: None, correlation_id: None, priority: None, response_required: None, message_id: None, context_policy: None }).expect("production send queues the trigger");
h.run_host(&harness::sessions::host_request("agent_0123456789abcdef0123456789abcdef", "project_0123456789abcdef0123456789abcdef", "human:operator")).expect("production run_host succeeds");
assert_eq!(h.state_inputs().state.project_store("project_0123456789abcdef0123456789abcdef").unwrap().list("reply-settlements", &|_| true).unwrap().len(), 1, "one production settlement");
```

Messages: `msg_send::construct` (`crates/messages/src/msg_send.rs:806`)
sends through `MessageService::send`; reconcile goes through
`MessageRecovery::reconcile_work` over the production settlement built by
`recovery_settlement` (`tasks_messages/recovery_settlement.rs:31`) with the
production journal + failures. Copied from
`crates/wefton/tests/acc_messages.rs`, test
`messages_example_persists_sent_row`:

```rust
let h = harness::Prod::new();
h.seed_project("project_1123456789abcdef0123456789abcdef"); h.seed_message_agents("project_1123456789abcdef0123456789abcdef", "agent_2123456789abcdef0123456789abcdef", "agent_3123456789abcdef0123456789abcdef");
let sent = h.send(&wefton_contracts::proto_envelope::EnvelopeInput { project_id: "project_1123456789abcdef0123456789abcdef".into(), from: "agent_2123456789abcdef0123456789abcdef".into(), to: "agent_3123456789abcdef0123456789abcdef".into(), message_type: wefton_contracts::proto_vocab::MessageType::Info, body: [("text".into(), wefton_foundation::core_error::JsonValue::String("hello production".into()))].into(), idempotency_key: "harness-msg-example".into(), task_id: None, thread_id: None, correlation_id: None, priority: None, response_required: None, message_id: None, context_policy: None }).expect("production send succeeds");
let row = h.state_inputs().state.project_store("project_1123456789abcdef0123456789abcdef").unwrap().get("messages", &sent.message_id).expect("production message read").expect("row exists");
assert!(row.fields.contains_key("body"), "stored body present");
```

Storage maintenance: `run_maintenance`
(`ops_maintenance_steps.rs:203`, with production `default_steps()`) and
`run_maintenance_pass` (`ops_maintenance.rs:235`) on the temp data dir
(`locks/` + `budget/`), asserting the `maintenance.pass` audit line. Copied
from `crates/wefton/tests/acc_maintenance.rs`, test
`maintenance_example_reports_pass_parts`:

```rust
let h = harness::Prod::new();
h.seed_project("project_4123456789abcdef0123456789abcdef");
let request = wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest { data_dir: h.data_dir().to_path_buf(), project_id: Some("project_4123456789abcdef0123456789abcdef".into()), actor: "human:operator".into(), apply_models: false, dry_run: false, kinds: Vec::new(), agent_ids: None, force: false, only: Vec::new(), now: std::time::SystemTime::now() };
let result = h.run_maintenance(&request, &harness::maintenance::default_steps()).expect("production run_maintenance runs");
assert!(!result.parts.is_empty(), "production steps reported");
```

CLI: the installed binary with `--data-dir <dir>` (`main.rs:33`; the flag
wins in dispatch) routed through the production dispatch
`wefton_cli::cli_dispatch::dispatch` (`crates/cli/src/cli_dispatch.rs:35`).
Returns exit code, stdout, stderr. Copied from
`crates/wefton/tests/acc_cli.rs`, test `cli_example_status_carries_version`:

```rust
let h = harness::Prod::new();
let out = h.run_cli(&["status"]);
let value: serde_json::Value = serde_json::from_str(&out.stdout_str()).expect("status prints JSON");
assert!(out.status.success(), "status succeeds: {}", out.stderr_str());
assert!(value.get("version").is_some(), "status carries version");
```

Review: `wefton review record` (`imp::review`, `n01_commands.rs:978`)
reaching the production recorder (`review_assign.rs` +
`review_record.rs:153`); asserts the persisted `review_records` row and the
`task.review` audit line. Copied from
`crates/wefton/tests/acc_review.rs`, test
`review_example_records_fail_verdict`:

```rust
let h = harness::Prod::new();
h.seed_review_task("project_5123456789abcdef0123456789abcdef", "task_5123456789abcdef0123456789abcdef", "agent_5123456789abcdef0123456789abcdef", "agent_6123456789abcdef0123456789abcdef", "agent_7123456789abcdef0123456789abcdef");
let assigned = h.review(&["review".to_owned(), "assign".to_owned(), "task_5123456789abcdef0123456789abcdef".to_owned(), "--project".to_owned(), "project_5123456789abcdef0123456789abcdef".to_owned(), "--actor".to_owned(), "human:operator".to_owned(), "--reviewer".to_owned(), "agent_6123456789abcdef0123456789abcdef".to_owned()]).expect("production review assign succeeds");
let request_id = serde_json::from_str::<serde_json::Value>(&assigned).expect("assign prints JSON")["review_request"]["message_id"].as_str().expect("assign returns the review request").to_owned();
assert_eq!(serde_json::from_str::<serde_json::Value>(&h.review(&["review".to_owned(), "record".to_owned(), "task_5123456789abcdef0123456789abcdef".to_owned(), "--project".to_owned(), "project_5123456789abcdef0123456789abcdef".to_owned(), "--actor".to_owned(), "agent:agent_6123456789abcdef0123456789abcdef".to_owned(), "--reviewer".to_owned(), "agent_6123456789abcdef0123456789abcdef".to_owned(), "--verdict".to_owned(), "FAIL".to_owned(), "--request".to_owned(), request_id]).expect("production review record succeeds")).expect("record prints JSON")["state"], "IN_PROGRESS", "production task moves to IN_PROGRESS");
```

Usage: `UsageService::quota_before_turn` (`usage.rs:159`) plus the
user-facing `wefton status` report (`imp::status`, `n01_commands.rs:521`).
Copied from `crates/wefton/tests/acc_usage.rs`, test
`usage_example_status_inventories_project`:

```rust
let h = harness::Prod::new();
h.seed_project("project_6123456789abcdef0123456789abcdef");
let report = h.status().expect("production status succeeds");
let value: serde_json::Value = serde_json::from_str(&report).expect("status prints JSON");
assert!(value["projects"] == 1 && value["retention"].get("project_6123456789abcdef0123456789abcdef").is_some(), "retention keyed by project");
```

Plugins: `RuntimeFactoryRegistry`
(`crates/wefton/src/app_entry/runtime_factories.rs:18`), registered and
routed by the production composition in `execution_inputs::create`
(`crates/wefton/src/app_entry/execution_inputs.rs:120` registers the Codex
factory, `:135` builds `registry.routers()`); routing is asserted through
the production `transport_map::select`. No runtime process is opened, so
only the process boundary is stubbed. Copied from
`crates/wefton/tests/acc_plugins.rs`, test
`plugins_example_routes_registered_runtime`:

```rust
let h = harness::Prod::new();
let transports = h.runtime_transports();
assert_eq!(transports.len(), 1, "one registered runtime router");
assert_eq!(h.routed_runtime_id("openai.codex").expect("production routing selects"), "openai.codex");
assert!(h.routed_runtime_id("other.plugin").is_err(), "unknown runtime is refused");
```
