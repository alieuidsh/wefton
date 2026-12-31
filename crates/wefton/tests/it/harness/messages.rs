#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use wefton_feature_ports::messages::{MessageRecovery, MessageService};
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    pub fn send(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        self.handles().send(input)
    }

    pub fn production_settlement(
        &self,
    ) -> wefton_messages::tasks_messages::recovery_settlement::RecoverySettlement {
        let state = self.state_inputs().state.clone();
        let journal =
            wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone());
        let clock = self.execution_inputs().clock.clone();
        let failures = wefton_messages::msg_failures::message_failures_store(state.clone(), clock);
        wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
            state, journal, failures,
        )
    }

    pub fn seed_message_agents(&self, project: &str, alice: &str, bob: &str) {
        use wefton_foundation::core_error::JsonValue;
        let text = |s: &str| JsonValue::String(s.into());
        let store = self
            .state_inputs()
            .state
            .project_store(project)
            .expect("harness message store");
        for id in [alice, bob] {
            let mut fields = std::collections::BTreeMap::new();
            fields.insert("projectId".into(), text(project));
            fields.insert("role".into(), text("worker"));
            fields.insert("name".into(), text("worker"));
            fields.insert("status".into(), text("IDLE"));
            fields.insert("runtimePluginId".into(), text("openai.codex"));
            fields.insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
            fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            );
            store
                .insert(
                    "agents",
                    &wefton_state_ports::store::InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .expect("harness message agent");
        }
    }

    pub fn reconcile_work(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<Vec<wefton_contracts::platform_recovery_records::RecoveryItem>, WeftonError> {
        self.handles().reconcile_work(request)
    }
}
