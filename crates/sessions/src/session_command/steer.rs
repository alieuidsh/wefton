//! Delivers a leader's sentence into the running turn when the tool can take it.
//!
//! A sentence is an ordinary queued message whose body says `kind: steer`. While the
//! recipient's turn runs, it is routed to that turn (so no other turn can take it) and
//! offered to the transport. Only a confirmed offer marks it as injected; anything else
//! puts it back in the queue. A sentence sent with `--task` waits for a turn of that task. If the
//! turn fails after taking it, or its host dies, the sentence goes back to the queue
//! marked as already sent into a failed turn, and the next turn receives it once.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use wefton_contracts::proto_vocab::DeliveryState;
use wefton_contracts::steer::{SteerRequest, SteerStatus};
use wefton_contracts::turn_contract::{TurnEvent, TurnRequest};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::TransportPort;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::task_message::{INFERRED_STEER_TASK, RUNNING_TURN_MESSAGE, lock_steering};
pub use wefton_messages::task_message::{RUNNING_TURN, STEER_KIND};
use wefton_policy_rules::policy_limits::steering_enabled;
use wefton_state_ports::store::{AdvisoryLock, Bounded, StorePort, StoredRecord};

use crate::turn_dispatch::DurableObservation;

const LOOK_EVERY: Duration = Duration::from_millis(200);

/// A queued sentence for the next prompt, even if steering is enabled again.
pub const NEXT_TURN: &str = "next_turn";

/// Set on a sentence the running turn offered and the tool did not take.
pub const NOT_TAKEN: &str = "steer_not_taken";

/// Prefixed to a sentence's text when it is sent again after the turn that
/// took it failed, so the next turn knows it may already have been acted on.
pub const RESENT_AFTER_FAILURE: &str = "This sentence was already sent into a turn that failed and may have been acted on; do not do it twice.";

fn announce(store: &dyn StorePort, turn: &TurnRequest) -> Option<Box<dyn AdvisoryLock>> {
    let _project = wefton_state_ports::store::project_lock::ProjectLock::acquire_within(
        store,
        &turn.project_id,
        Duration::from_secs(1),
    )
    .ok()?;
    let live = lock_steering(store, &turn.agent_id).ok()?;
    let announced = store.update("agents", &turn.agent_id, None, &mut |row| {
        row.fields
            .insert(RUNNING_TURN.into(), JsonValue::String(turn.turn_id.clone()));
        row.fields.insert(
            RUNNING_TURN_MESSAGE.into(),
            JsonValue::String(turn.message_id.clone()),
        );
        Ok(Some(row.clone()))
    });
    if announced.is_ok() {
        Some(live)
    } else {
        let _ = live.release();
        None
    }
}

fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn steer_text(row: &StoredRecord) -> Option<&str> {
    let Some(JsonValue::Object(body)) = row.fields.get("body") else {
        return None;
    };
    match (body.get("kind"), body.get("text")) {
        (Some(JsonValue::String(kind)), Some(JsonValue::String(text))) if kind == STEER_KIND => {
            Some(text)
        }
        _ => None,
    }
}

fn can_offer(row: &StoredRecord) -> bool {
    matches!(row.fields.get("body"), Some(JsonValue::Object(body))
        if body.get(NEXT_TURN) != Some(&JsonValue::Bool(true)))
}

/// Heads the leader's sentences that were still waiting when a turn of their task started.
const WAITING_HEADING: &str = "The leader's latest word on this task, newer than anything else in this message; where they differ, it wins.\n負責人對這件任務的最新指示，比本訊息其他內容新；有出入時以它為準。";

/// The sentences to `agent` that name the task of `message` and still wait in the
/// queue, oldest first. The turn that this message starts carries them, so a
/// tool that cannot be steered still hears them before it acts.
pub fn waiting_for_task(
    store: &dyn StorePort,
    agent: &str,
    message: &str,
) -> Result<Vec<(String, String)>, WeftonError> {
    let Some(first) = store.get("messages", message)? else {
        return Ok(Vec::new());
    };
    let (Some(project), Some(task)) = (text(&first, "project_id"), text(&first, "task_id")) else {
        return Ok(Vec::new());
    };
    if text(&first, "to") != Some(agent) {
        return Ok(Vec::new());
    }
    let waiting = queued_steers(store, project, agent, &|row| {
        row.id != first.id && text(row, "task_id") == Some(task)
    })?;
    // Do not put a sentence in the prompt when the tasks it names cannot be read.
    // The next turn will retry the still-queued sentence.
    for (id, _) in &waiting {
        super::research_report::intent::named_by(store, id)?;
    }
    Ok(waiting)
}

pub(super) fn named_waiting(
    store: &dyn StorePort,
    waiting: &[(String, String)],
) -> Result<Vec<super::research_report::intent::Holdings>, WeftonError> {
    waiting
        .iter()
        .map(|(id, _)| super::research_report::intent::named_by(store, id))
        .collect()
}

fn queued_steers(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    for_turn: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<(String, String)>, WeftonError> {
    let rows = store.list_bounded(
        "messages",
        &|row| {
            text(row, "project_id") == Some(project)
                && text(row, "to") == Some(agent)
                && text(row, "delivery_state") == Some("QUEUED")
                && for_turn(row)
                && steer_text(row).is_some()
        },
        512,
        100_000,
    )?;
    let Bounded::Complete(mut rows) = rows else {
        // At capacity the ordinary queue can still start a turn for a sentence.
        return Ok(Vec::new());
    };
    rows.sort_by_key(sequence);
    Ok(rows
        .into_iter()
        .filter_map(|row| steer_text(&row).map(|sentence| (row.id.clone(), sentence.to_owned())))
        .collect())
}

/// `prompt` with the waiting sentences in front of it.
pub fn with_waiting(prompt: String, waiting: &[(String, String)]) -> String {
    if waiting.is_empty() {
        return prompt;
    }
    let sentences: Vec<&str> = waiting
        .iter()
        .map(|(_, sentence)| sentence.as_str())
        .collect();
    format!("{WAITING_HEADING}\n{}\n\n{prompt}", sentences.join("\n"))
}

fn sequence(row: &StoredRecord) -> u64 {
    match row.fields.get("seq") {
        Some(JsonValue::Number(JsonNumber::Unsigned(seq))) => *seq,
        Some(JsonValue::Number(JsonNumber::Signed(seq))) if *seq >= 0 => *seq as u64,
        _ => u64::MAX,
    }
}

/// The sentences of one running turn.
pub struct TurnSteering<'a> {
    pub store: &'a dyn StorePort,
    services: &'a ServiceHandles,
    pub transport: &'a dyn TransportPort,
    pub turn: &'a TurnRequest,
    clock: &'a dyn ClockPort,
    live: Option<Box<dyn AdvisoryLock>>,
    tried: BTreeSet<String>,
    injected: Vec<String>,
    handed: super::research_report::intent::Holdings,
    next_look: Option<SystemTime>,
    _reads: Option<Box<dyn std::any::Any>>,
}

impl<'a> TurnSteering<'a> {
    pub fn new(
        store: &'a dyn StorePort,
        services: &'a ServiceHandles,
        transport: &'a dyn TransportPort,
        turn: &'a TurnRequest,
        clock: &'a dyn ClockPort,
    ) -> Self {
        let live = announce(store, turn);
        Self {
            store,
            services,
            transport,
            turn,
            clock,
            live,
            tried: BTreeSet::new(),
            injected: Vec::new(),
            handed: Default::default(),
            next_look: None,
            _reads: store.hold_read_connection(),
        }
    }

    fn actor(&self) -> String {
        format!("agent:{}", self.turn.agent_id)
    }

    /// Offers every new sentence to the running turn once. A failure here never fails the
    /// turn: the message simply stays queued.
    pub fn look(&mut self) {
        let now = self.clock.now();
        if self.next_look.is_some_and(|at| now < at) {
            return;
        }
        self.next_look = Some(now + LOOK_EVERY);
        let Ok(first) = self.store.get("messages", &self.turn.message_id) else {
            return;
        };
        let task = first.as_ref().and_then(|row| {
            (text(row, "project_id") == Some(&self.turn.project_id)
                && text(row, "to") == Some(&self.turn.agent_id))
            .then(|| text(row, "task_id"))
            .flatten()
        });
        let Ok(sentences) = queued_steers(
            self.store,
            &self.turn.project_id,
            &self.turn.agent_id,
            &|row| {
                can_offer(row)
                    && row.id != self.turn.message_id
                    && !self.tried.contains(&row.id)
                    && (text(row, "task_id").is_none_or(|id| task == Some(id))
                        || row.fields.get(INFERRED_STEER_TASK) == Some(&JsonValue::Bool(true)))
            },
        ) else {
            return;
        };
        for (id, sentence) in sentences {
            if !self
                .services
                .effective_project_limits(&self.turn.project_id)
                .is_ok_and(|limits| steering_enabled(&limits))
            {
                return;
            }
            self.tried.insert(id.clone());
            self.offer(&id, &sentence);
        }
    }

    fn offer(&mut self, id: &str, sentence: &str) {
        let actor = self.actor();
        // Routing is the claim: of two readers only one gets past this line.
        if self
            .services
            .advance_delivery(id, &actor, DeliveryState::Routed, None)
            .is_err()
        {
            return;
        }
        // Read before the sentence goes in: what it names is what it gives.
        let named = match super::research_report::intent::named_by(self.store, id) {
            Ok(named) => named,
            Err(_) => {
                if self.services.release_route(id, &actor).is_ok() {
                    self.tried.remove(id);
                }
                return;
            }
        };
        let taken = self
            .transport
            .steer(&SteerRequest {
                runtime_session_id: self.turn.runtime_session_id.clone(),
                text: sentence.to_owned(),
                expected_turn_id: Some(self.turn.turn_id.clone()),
            })
            .is_ok_and(|outcome| outcome.status == SteerStatus::Accepted);
        if taken {
            // The newest accepted sentence counts for a task named twice.
            self.handed.extend(named);
        }
        if taken
            && self
                .services
                .advance_delivery(id, &actor, DeliveryState::Injected, None)
                .is_ok()
        {
            self.injected.push(id.to_owned());
        } else if !taken {
            let _ = self.services.release_route(id, &actor);
            // The sender waits for this: without it the answer would arrive only
            // when the wait or the turn runs out.
            let _ = self.store.update("messages", id, None, &mut |row| {
                row.fields.insert(NOT_TAKEN.into(), JsonValue::Bool(true));
                Ok(Some(row.clone()))
            });
        }
    }

    /// The sentences that are part of this turn's own prompt: they count as
    /// given into it, so a turn that ends well has received them and a failed
    /// one gives them back.
    pub fn carried(&mut self, waiting: &[(String, String)]) -> Result<(), WeftonError> {
        // Read every named task before claiming any sentence, so a failure
        // leaves all of them queued for the next attempt.
        let named = named_waiting(self.store, waiting)?;
        let actor = self.actor();
        for ((id, _), named) in waiting.iter().zip(named) {
            self.tried.insert(id.clone());
            if self
                .services
                .advance_delivery(id, &actor, DeliveryState::Routed, None)
                .is_err()
            {
                continue;
            }
            self.handed.extend(named);
            if self
                .services
                .advance_delivery(id, &actor, DeliveryState::Injected, None)
                .is_ok()
            {
                self.injected.push(id.clone());
            }
        }
        Ok(())
    }

    /// The tasks the accepted sentences named, each at its generation.
    pub(crate) fn handed(&self) -> super::research_report::intent::Holdings {
        self.handed.clone()
    }

    fn release_announcement(&mut self) {
        if let Some(live) = self.live.take() {
            let _ = self
                .store
                .update("agents", &self.turn.agent_id, None, &mut |row| {
                    if text(row, RUNNING_TURN) == Some(&self.turn.turn_id) {
                        row.fields.remove(RUNNING_TURN);
                        row.fields.remove(RUNNING_TURN_MESSAGE);
                    }
                    Ok(Some(row.clone()))
                });
            let _ = live.release();
        }
    }

    /// The transport has stopped accepting sentences. Successful turns acknowledge
    /// what they heard. Failed turns return their sentences to the queue with a warning.
    pub fn finish(&mut self, ended_well: bool) {
        self.release_announcement();
        let actor = self.actor();
        if !ended_well {
            for id in &self.injected {
                let _ = requeue_injected(self.store, self.services, &actor, id);
            }
            return;
        }
        for id in &self.injected {
            let _ = self
                .services
                .advance_delivery(id, &actor, DeliveryState::Acknowledged, None);
        }
    }
}

impl Drop for TurnSteering<'_> {
    fn drop(&mut self) {
        self.release_announcement();
    }
}

fn resent_text(original: &str) -> String {
    if original.starts_with(RESENT_AFTER_FAILURE) {
        original.to_owned()
    } else {
        format!("{RESENT_AFTER_FAILURE}\n\n{original}")
    }
}

/// Returns one sentence this turn took to the queue and marks its text, so that when it
/// is delivered again the agent knows it was already sent into a turn that failed.
fn requeue_injected(
    store: &dyn StorePort,
    messages: &dyn MessageService,
    actor: &str,
    id: &str,
) -> Result<(), WeftonError> {
    if let Err(error) = messages.advance_delivery(id, actor, DeliveryState::Queued, None) {
        return released(Err(error));
    }
    // The note is best effort: the sentence is queued again even without it.
    let _ = store.update("messages", id, None, &mut |row| {
        if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
            let original = match body.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                _ => return Ok(Some(row.clone())),
            };
            body.insert("text".into(), JsonValue::String(resent_text(&original)));
        }
        Ok(Some(row.clone()))
    });
    Ok(())
}

/// Sentences claimed by a turn whose host died before the tool answered go back to the
/// queue. Call it only while holding the agent's lock: then no turn of the agent is alive.
pub(super) fn recover(
    store: &dyn StorePort,
    messages: &dyn MessageService,
    agent: &str,
) -> Result<(), WeftonError> {
    for row in claimed(store, agent)? {
        let id = text(&row, "message_id").unwrap_or(&row.id);
        let actor = format!("agent:{agent}");
        // Only sentences steered into a turn (kind `steer`, listed by `claimed`)
        // are touched; anything else INJECTED stays where it is.
        if text(&row, "delivery_state") == Some("INJECTED") {
            requeue_injected(store, messages, &actor, id)?;
        } else {
            released(messages.release_route(id, &actor))?;
        }
    }
    Ok(())
}

/// A sentence withdrawn or moved on since it was listed needs no release, and
/// must not stop the turn or the poll that was tidying up.
fn released(result: Result<(), WeftonError>) -> Result<(), WeftonError> {
    match result {
        Err(error)
            if matches!(
                error.code,
                ErrorCode::NotFound | ErrorCode::InvalidTransition
            ) =>
        {
            Ok(())
        }
        other => other,
    }
}

pub(super) fn claimed(
    store: &dyn StorePort,
    agent: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    store.list("messages", &|row| {
        text(row, "to") == Some(agent)
            && matches!(text(row, "delivery_state"), Some("ROUTED" | "INJECTED"))
            && steer_text(row).is_some()
    })
}

/// The turn's own observation, plus a look for sentences on every tick.
pub(crate) struct Watched<'s, 'a> {
    pub(crate) inner: Option<&'s mut dyn DurableObservation>,
    pub(crate) steering: &'s mut TurnSteering<'a>,
}

impl DurableObservation for Watched<'_, '_> {
    fn tick(&mut self) -> Result<(), WeftonError> {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.tick()?;
        }
        self.steering.look();
        Ok(())
    }

    fn event(&mut self, event: &TurnEvent) -> Result<(), WeftonError> {
        match self.inner.as_deref_mut() {
            Some(inner) => inner.event(event),
            None => Ok(()),
        }
    }

    fn timeout(&mut self, reason: &str) -> Result<(), WeftonError> {
        match self.inner.as_deref_mut() {
            Some(inner) => inner.timeout(reason),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    #[test]
    fn the_resend_note_is_added_once() {
        let once = resent_text("do it");
        assert!(once.starts_with(RESENT_AFTER_FAILURE));
        assert!(once.contains("do it"));
        assert_eq!(resent_text(&once), once);
    }

    #[test]
    fn a_sentence_gone_since_it_was_listed_stops_nothing() {
        let failed = |code| {
            Err(WeftonError {
                code,
                message: String::new(),
                details: Default::default(),
            })
        };
        assert!(released(failed(ErrorCode::InvalidTransition)).is_ok());
        assert!(released(failed(ErrorCode::NotFound)).is_ok());
        assert!(released(failed(ErrorCode::IoError)).is_err());
    }
}
