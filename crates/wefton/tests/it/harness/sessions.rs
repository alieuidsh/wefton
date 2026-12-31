#[cfg(target_os = "linux")]
use super::Prod;
use wefton_feature_ports::sessions::SessionHostRequest;
#[cfg(target_os = "linux")]
use wefton_feature_ports::sessions::{SessionHostOutcome, SessionService};
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    pub fn run_host(
        &self,
        request: &SessionHostRequest,
    ) -> Result<SessionHostOutcome, WeftonError> {
        self.ensure_effect_authorization();
        self.handles().run_host(request)
    }

    pub fn seed_session_host(&self, project: &str, leader: &str, worker: &str) {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::InsertRecord;
        let text = |s: &str| JsonValue::String(s.into());
        self.seed_project(project);
        self.seed_runtime("openai.codex");
        let state = self.state_inputs().state.clone();
        state
            .store()
            .update("projects", project, None, &mut |row| {
                row.fields
                    .entry("openedBy".into())
                    .or_insert_with(|| text("human:operator"));
                Ok(Some(row.clone()))
            })
            .expect("harness project owner");
        let worktree = self.data_dir().join("worker");
        std::fs::create_dir_all(&worktree).expect("harness session worktree");
        std::fs::create_dir_all(worktree.join(".git")).expect("harness session worktree git");
        let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"]
            .map(|model| {
                JsonValue::Object(
                    [
                        ("model".into(), text(model)),
                        ("cli".into(), text("openai.codex")),
                        ("cliId".into(), text(model)),
                        (
                            "efforts".into(),
                            JsonValue::Array([text("low"), text("high")].into()),
                        ),
                    ]
                    .into(),
                )
            })
            .to_vec();
        state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), JsonValue::Array(catalog))].into(),
                },
            )
            .expect("harness model catalog");
        let store = state.project_store(project).expect("harness session store");
        let worktree = worktree.to_str().expect("harness worktree path").to_owned();
        for (id, role) in [(leader, "leader"), (worker, "worker")] {
            let fields: Vec<(String, JsonValue)> = vec![
                ("projectId".into(), text(project)),
                ("role".into(), text(role)),
                ("name".into(), text(role)),
                ("status".into(), text("IDLE")),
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
                ("worktree".into(), text(&worktree)),
            ];
            store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields: fields.into_iter().collect(),
                    },
                )
                .expect("harness session agent");
        }
    }

    pub(crate) fn ensure_effect_authorization(&self) {
        use wefton_service::orch_service::{
            ServiceOptions, activate_effect_authorization, default_lock_heartbeat_ms,
            default_lock_stale_ms, default_lock_timeout_ms, new_service,
        };
        let state = self.state_inputs();
        let execution = self.execution_inputs();
        let service = new_service(
            state.state.clone(),
            state.folder_guard.clone(),
            ServiceOptions {
                data_dir: state.data_dir.clone(),
                verify_root: None,
                verify_sandbox: None,
                lock_stale_ms: default_lock_stale_ms(),
                lock_timeout_ms: default_lock_timeout_ms(),
                lock_heartbeat_ms: default_lock_heartbeat_ms(),
            },
            execution.process.clone(),
            execution.clock.clone(),
        )
        .expect("production Service for activation");
        activate_effect_authorization(&service, "human:operator", None)
            .expect("activate effect authorization");
    }
}

pub fn host_request(agent: &str, project: &str, actor: &str) -> SessionHostRequest {
    SessionHostRequest {
        agent: agent.into(),
        project: Some(project.into()),
        write: false,
        actor: Some(actor.into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: true,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: None,
        run_id: None,
        data_dir: None,
    }
}
