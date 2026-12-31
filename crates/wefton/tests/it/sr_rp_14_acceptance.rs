//! ACCEPTANCE:

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StatePorts;
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};
use wefton_usage::runtime_holds::{HoldKind, RuntimeHold};

const CODEX: &str = "openai.codex";
#[cfg(target_os = "linux")]
const MUSE: &str = "meta.muse";

fn open(root: &Path) -> StorageStatePorts {
    storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 64 * 1024,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap()),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

fn publish_hold(state: &dyn StatePorts, root: &Path, pool: &str, set_at: u64, kind: HoldKind) {
    let mut budget = wefton_state_ports::audit::AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let origin = std::time::Instant::now();
    let mut relay = || {
        wefton_state_ports::audit::relay_audit_obligations(
            state,
            &root.join("locks/audit-obligations.lock"),
            None,
            &wefton_foundation::redact::held_value_registry(),
            &mut budget,
            &|| origin.elapsed(),
        )
    };
    assert!(
        wefton_usage::runtime_holds::set(
            state.store(),
            RuntimeHold {
                key: wefton_usage::runtime_holds::HoldKey::new(pool, "default").unwrap(),
                set_at,
                reason: "provider budget".into(),
                kind,
                notice_sent: false,
            },
            "system",
            &mut relay,
        )
        .unwrap()
    );
}

#[cfg(target_os = "linux")]
fn reason(error: &wefton_foundation::core_error::WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn sr_rp_14_automatic_continue_waits_for_its_own_pool_reset() {
    use crate::harness::{Prod, ext::ScriptedRouter, sessions::host_request};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_foundation::core_error::JsonNumber;

    struct Router(ScriptedRouter);
    impl wefton_execution_ports::transport::TransportPort for Router {
        fn runtime_id(&self) -> Option<&str> {
            self.0.runtime_id()
        }
        fn open_runtime(
            &self,
            request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, wefton_foundation::core_error::WeftonError> {
            self.0.open_runtime(request)
        }
        fn send_turn(
            &self,
            request: &wefton_contracts::turn_contract::TurnRequest,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.0.send_turn(request, on_event)
        }
        fn send_turn_with_acceptance(
            &self,
            request: &wefton_contracts::turn_contract::TurnRequest,
            on_accept: &mut dyn FnMut(
                &str,
            )
                -> Result<(), wefton_foundation::core_error::WeftonError>,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.0
                .send_turn_with_acceptance(request, on_accept, on_event)
        }
        fn steer(
            &self,
            request: &wefton_contracts::steer::SteerRequest,
        ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
        {
            self.0.steer(request)
        }
        fn interrupt(
            &self,
            request: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.0.interrupt(request)
        }
        fn resume_runtime(
            &self,
            id: &str,
            request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, wefton_foundation::core_error::WeftonError> {
            self.0.resume_runtime(id, request)
        }
        fn drain(
            &self,
            request: &wefton_contracts::turn_contract::CloseRequest,
        ) -> wefton_contracts::turn_contract::CloseResult {
            // The scripted process never exits on its own; close its fake tree
            // promptly instead of waiting for an exit it cannot produce.
            let mut close = request.clone();
            close.mode = wefton_contracts::platform_tree_records::TreeCloseMode::Cancel;
            self.0.drain(&close)
        }
    }

    const PROJECT: &str = "project_7123456789abcdef0123456789abc014";
    const LEADER: &str = "agent_8123456789abcdef0123456789abc014";
    const CODEX_AGENT: &str = "agent_9123456789abcdef0123456789abc014";
    const ACTOR: &str = "human:operator";

    fn transports(context: &GlobalContext) -> wefton::HarnessTransports {
        let root = context.data_dir.clone();
        let reset = AtomicU64::new(0);
        vec![
            Arc::new(Router(ScriptedRouter::observe_launches(CODEX, move || {
                let now = now_ms();
                let previous = reset.load(Ordering::Relaxed);
                if previous > 0 {
                    assert!(now >= previous, "Codex launched before its own reset");
                } else {
                    let deadline = now + 1_000;
                    publish_hold(
                        &open(&root),
                        &root,
                        CODEX,
                        now,
                        HoldKind::Rate {
                            attempt: 1,
                            next_eligible: now + 200,
                            retry_after: Some(deadline),
                        },
                    );
                    reset.store(deadline, Ordering::Relaxed);
                }
            }))),
            Arc::new(Router(ScriptedRouter::observe_launches(MUSE, || {
                panic!("exhausted Muse launched while held");
            }))),
        ]
    }

    let h = Prod::build(Some(transports));
    h.seed_session_host(PROJECT, LEADER, CODEX_AGENT);
    h.seed_runtime(MUSE);
    let state = h.state_inputs().state.as_ref();
    let store = state.project_store(PROJECT).unwrap();
    store
        .update("agents", LEADER, None, &mut |agent| {
            agent
                .fields
                .insert("runtimePluginId".into(), JsonValue::String(MUSE.into()));
            Ok(Some(agent.clone()))
        })
        .unwrap();

    let now = now_ms();
    let muse_reset = now + 60_000;
    publish_hold(
        state,
        h.data_dir(),
        MUSE,
        now,
        HoldKind::Quota {
            reset_at: Some(muse_reset),
        },
    );
    let enqueue = |from: &str, to: &str, key: &str| {
        h.send(&EnvelopeInput {
            project_id: PROJECT.into(),
            from: from.into(),
            to: to.into(),
            message_type: MessageType::Info,
            body: [("text".into(), JsonValue::String(key.into()))].into(),
            idempotency_key: key.into(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .unwrap()
        .message_id
    };
    let muse_message = enqueue(CODEX_AGENT, LEADER, "muse-work");
    let held = h
        .run_host(&host_request(LEADER, PROJECT, ACTOR))
        .unwrap_err();
    assert_eq!(reason(&held), Some("runtime_quota_held"));
    assert_eq!(
        held.details.get("next_eligible_ms"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(muse_reset))),
    );

    let first = enqueue(LEADER, CODEX_AGENT, "first-codex-work");
    let second = enqueue(LEADER, CODEX_AGENT, "second-codex-work");
    let mut request = host_request(CODEX_AGENT, PROJECT, ACTOR);
    request.once = false;
    request.max_hops = Some(2);
    request.poll_ms = Some(100);
    request.idle_exit_ms = Some(2_000);
    let outcome = h.run_host(&request);
    assert!(
        outcome.is_ok(),
        "automatic continue must wait for its own pool reset: {outcome:?}"
    );

    let settled = store.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(
        settled.len(),
        2,
        "one launch and one automatic continuation"
    );
    for id in [first, second] {
        assert!(settled.iter().any(|row| {
            matches!(row.fields.get("addressed_message_ids"),
                Some(JsonValue::Array(ids)) if ids.contains(&JsonValue::String(id.clone())))
        }));
    }
    assert_eq!(
        store
            .get("messages", &muse_message)
            .unwrap()
            .unwrap()
            .fields["delivery_state"],
        JsonValue::String("QUEUED".into())
    );
    let events = state.audit().read_since(0, &mut |_| {}).unwrap();
    let expired: Vec<_> = events
        .iter()
        .filter(|event| event.action == "runtime_hold.expire")
        .collect();
    assert_eq!(expired.len(), 1, "only Codex releases, exactly once");
    assert!(matches!(&expired[0].data,
        JsonValue::Object(fields) if fields.get("pool") == Some(&JsonValue::String(CODEX.into()))));
    let before_failure = now_ms();
    enqueue(LEADER, CODEX_AGENT, "harness-fail:rate-limited:reset");
    let once = host_request(CODEX_AGENT, PROJECT, ACTOR);
    let failed = h.run_host(&once).unwrap_err();
    assert_eq!(reason(&failed), Some("turn_not_completed"));
    // Codex reported 120 seconds alongside its rateLimitExceeded error.
    let held = wefton_usage::runtime_holds::peek_all(state.store(), before_failure)
        .unwrap()
        .into_iter()
        .find(|hold| hold.pool() == CODEX)
        .expect("the failed turn leaves a pool hold row");
    match held.kind {
        wefton_usage::runtime_holds::HoldKind::Rate {
            retry_after,
            next_eligible,
            ..
        } => {
            assert_eq!(retry_after, Some(held.set_at + 120_000));
            assert!((held.set_at..=held.set_at + 120_000).contains(&next_eligible));
        }
        kind => panic!("rate hold expected, got {kind:?}"),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn sr_rp_14_windows_session_applies_pool_reset_before_preflight() {
    use crate::harness::ext::run_command_timeout;
    use wefton_state_ports::store::InsertRecord;

    const PROJECT: &str = "project_7123456789abcdef0123456789abc014";
    const CODEX_AGENT: &str = "agent_9123456789abcdef0123456789abc014";
    const UNROUTED_AGENT: &str = "agent_8123456789abcdef0123456789abc014";

    const UNROUTED_POOL: &str = "fixture.rp14-unrouted";

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let state = open(root);
    let text = |s: &str| JsonValue::String(s.into());
    let put = |store: &dyn wefton_state_ports::store::StorePort,
               collection: &str,
               id: &str,
               fields: &[(&str, JsonValue)]| {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: fields
                        .iter()
                        .map(|(key, value)| ((*key).into(), value.clone()))
                        .collect(),
                },
            )
            .unwrap();
    };
    put(
        state.store(),
        "projects",
        PROJECT,
        &[
            ("name", text("pool pacing")),
            ("openedBy", text("human:operator")),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    put(
        state.store(),
        "effect-authorization",
        "current",
        &[
            (
                "authorizationRevision",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            ("roleGrants", JsonValue::Object(Default::default())),
        ],
    );
    let store = state.project_store(PROJECT).unwrap();
    for (agent, runtime) in [(CODEX_AGENT, CODEX), (UNROUTED_AGENT, UNROUTED_POOL)] {
        put(
            store,
            "agents",
            agent,
            &[
                ("projectId", text(PROJECT)),
                ("role", text("worker")),
                ("name", text(runtime)),
                ("status", text("IDLE")),
                ("runtimePluginId", text(runtime)),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
                ("worktree", text(root.to_str().unwrap())),
            ],
        );
    }
    let run = |agent: &str| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        for key in ["SystemRoot", "TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .args([
                "session",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--agent",
                agent,
                "--actor",
                "human:operator",
                "--data-dir",
            ])
            .arg(root);
        let output = run_command_timeout(&mut command, Duration::from_secs(10)).unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };

    let unheld = run(UNROUTED_AGENT);
    assert!(unheld.contains("runtime_transport_missing"), "{unheld}");

    let now = now_ms();
    publish_hold(
        &state,
        root,
        UNROUTED_POOL,
        now,
        HoldKind::Quota {
            reset_at: Some(now + 60_000),
        },
    );
    publish_hold(
        &state,
        root,
        CODEX,
        now - 500,
        HoldKind::Rate {
            attempt: 1,
            next_eligible: now - 200,
            retry_after: Some(now),
        },
    );
    let held = run(UNROUTED_AGENT);
    assert!(
        held.contains("runtime_quota_held"),
        "the held pool must be refused before transport selection: {held}"
    );
    for _ in 0..2 {
        let codex = run(CODEX_AGENT);
        assert!(!codex.contains("runtime_rate_held"), "{codex}");
    }
    assert!(
        store
            .list("host-run-records", &|_| true)
            .unwrap()
            .is_empty()
    );
    let events = state.audit().read_since(0, &mut |_| {}).unwrap();
    let expired: Vec<_> = events
        .iter()
        .filter(|event| event.action == "runtime_hold.expire")
        .collect();
    assert_eq!(
        expired.len(),
        1,
        "the installed session released Codex exactly once"
    );
    assert!(matches!(&expired[0].data,
        JsonValue::Object(fields) if fields.get("pool") == Some(&text(CODEX))));
}
