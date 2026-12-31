use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_contracts::proto_vocab::{MessageType, TaskState};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::msg_send::{MessageSender, SendRequest, message_sender, send_message_with_id};
use wefton_messages::project_scope::scope_via_project_store;
use wefton_messages::task_lifecycle::{
    DirectiveSource, TaskCreateRequest, TaskLifecycle, create_task_for_directive, delegate_task,
    set_task_declared_paths, task_lifecycle,
};
use wefton_state_ports::store::StatePorts;

use super::{RequestSend, RequestSender, RequestTask};

const ACCEPTANCE: &str = "Do what the request asks and report the result.";
const DESCRIPTION_CHARS: usize = 10_000;

struct MessageBacked {
    state: Arc<dyn StatePorts>,
    agents: Arc<dyn AgentService>,
    review: Arc<dyn ReviewService>,
    clock: Arc<dyn ClockPort>,
}

impl MessageBacked {
    fn tasks(&self, project_id: &str) -> Result<TaskLifecycle, WeftonError> {
        Ok(task_lifecycle(
            scope_via_project_store(&self.state, project_id)?,
            self.agents.clone(),
            self.review.clone(),
            self.clock.clone(),
        )
        // The project's repository is recorded in the root store.
        .with_report_root(self.state.clone()))
    }

    fn sender(&self, project_id: &str) -> Result<MessageSender, WeftonError> {
        let sender = message_sender(
            scope_via_project_store(&self.state, project_id)?,
            self.agents.clone(),
            self.tasks(project_id)?,
            self.clock.clone(),
        );
        Ok(sender)
    }
}

impl RequestSender for MessageBacked {
    fn dispatch_clock(&self) -> Option<&dyn ClockPort> {
        Some(self.clock.as_ref())
    }

    fn assignee_base(
        &self,
        project_id: &str,
        task_id: &str,
        seat: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        wefton_messages::task_lifecycle::assignment_base(
            &self.tasks(project_id)?,
            project_id,
            task_id,
            seat,
        )
    }

    fn ensure_task(&self, request: &RequestTask) -> Result<String, WeftonError> {
        let tasks = self.tasks(&request.project_id)?;
        let create = TaskCreateRequest {
            tier: request.tier.clone(),
            project_id: request.project_id.clone(),
            actor: request.actor.clone(),
            description: request
                .description
                .chars()
                .take(DESCRIPTION_CHARS)
                .collect(),
            acceptance_criteria: vec![ACCEPTANCE.to_string()],
            dependencies: Vec::new(),
            assignee_agent_id: None,
            directive_source: Some(DirectiveSource {
                source_id: request.source_id.clone(),
                index: 0,
            }),
            meta: None,
            hops_max: None,
            mod_snapshot: Some(wefton_messages::task_lifecycle::project_mod_snapshot(
                self.state.store(),
                &request.project_id,
            )?),
        };
        let found = if request.dispatch_brief {
            wefton_messages::task_lifecycle::create_dispatch_task(&tasks, create)?
        } else {
            create_task_for_directive(&tasks, &create)?
        };
        if found.created && !request.files.is_empty() {
            set_task_declared_paths(&tasks, &found.task.id, &request.files)?;
        }
        let mut task = found.task;
        if matches!(task.state, TaskState::Ready) && task.assignee.is_none() {
            task = delegate_task(&tasks, &task.id, &request.actor, &request.assignee, None)?;
        }
        Ok(task.id)
    }

    fn message_exists(&self, project_id: &str, message_id: &str) -> Result<bool, WeftonError> {
        let scoped = scope_via_project_store(&self.state, project_id)?;
        let stored = scoped.store().get("messages", message_id)?;
        Ok(stored.is_some_and(|record| {
            matches!(
                record.fields.get("project_id"),
                Some(JsonValue::String(project)) if project == project_id
            )
        }))
    }

    fn send(&self, request: &RequestSend) -> Result<String, WeftonError> {
        if request.message_id.trim().is_empty() {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "ask send needs a planned message id".to_string(),
                details: BTreeMap::new(),
            });
        }
        let sent = send_message_with_id(
            &self
                .sender(&request.project_id)?
                .with_ask_epoch(request.owner_epoch)
                .with_ask_choice(&request.named_choice),
            &SendRequest {
                project_id: request.project_id.clone(),
                from: request.from.clone(),
                to: request.to.clone(),
                message_type: if request.task_assign {
                    MessageType::TaskAssign
                } else {
                    MessageType::Question
                },
                body: request.body(),
                task_id: request.task_id.clone(),
                response_required: true,
                idempotency_key: request.idempotency_key.clone(),
                priority: None,
                context_policy: request.context.clone(),
                actor: request.actor.clone(),
            },
            &request.message_id,
        )?;
        Ok(sent.record.id)
    }
}

pub(super) fn message_request_sender(
    state: Arc<dyn StatePorts>,
    agents: Arc<dyn AgentService>,
    review: Arc<dyn ReviewService>,
    clock: Arc<dyn ClockPort>,
) -> Arc<dyn RequestSender> {
    Arc::new(MessageBacked {
        state,
        agents,
        review,
        clock,
    })
}
