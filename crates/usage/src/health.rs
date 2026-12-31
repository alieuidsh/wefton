mod admission;
mod codec;
mod episodes;

use self::admission::admit_new_episode;
use self::codec::{load_binding_authority, load_store, project_ids_in_collection, save_store};
use self::episodes::{
    aliases_accounting_notice_impl, build_candidate, candidate_last_success,
    normalized_reason_text, reason_action_impl, record_attempt_impl, slot_ident,
};

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_outcome_records::{
    CandidateEvidence, NoticeDestinationRole, ReadHealthCandidate, UsageNoticeKey, UsageNoticeKind,
};
use wefton_contracts::usage_records::{UsageBinding, UsageBindingHealth};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StoredRecord};
use wefton_usage_rules::read_parse::{NormalizedRead, ReadFailureReason, ReadStage};

const HEALTH_COLLECTION: &str = "usage_health";
const HEALTH_BINDINGS_COLLECTION: &str = "usage-health-bindings";
const BINDING_KEY_SEP: &str = "\u{1f}";
const VISIBLE_STORE_FULL: &str = "candidate_store_full";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextAction {
    RepairUnknown,
    RetryUsageCheck,
    ReaderResearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredActor {
    Leader,
    Isolation,
    ReaderResearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthAction {
    pub action: crate::health::NextAction,
    pub actor: crate::health::RequiredActor,
}

pub fn reason_action(
    _reason: wefton_usage_rules::read_parse::ReadFailureReason,
) -> crate::health::HealthAction {
    reason_action_impl(_reason)
}

#[derive(Clone)]
pub struct HealthEpisodes {
    _state: Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: Arc<dyn wefton_feature_ports::agents::AgentService>,
}

pub fn health_episodes(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
) -> crate::health::HealthEpisodes {
    HealthEpisodes { _state, _agents }
}

impl wefton_feature_ports::usage_reading::ReadHealth for HealthEpisodes {
    fn candidates(
        &self,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
        wefton_foundation::core_error::WeftonError,
    > {
        let projects = project_ids_in_collection(self)?;
        let mut out = Vec::new();
        for project_id in projects {
            let store = load_store(self, &project_id)?;
            for slot in &store.slots {
                if slot.tombstone || !slot.materialized {
                    continue;
                }
                if matches!(
                    slot.delivery,
                    DeliveryState::Pending | DeliveryState::Uncertain
                ) && let Some(candidate) = slot.candidate.as_ref()
                {
                    out.push(candidate.clone());
                }
            }
        }
        Ok(out)
    }
}

pub fn record_attempt(
    health: &crate::health::HealthEpisodes,
    binding: &wefton_contracts::usage_records::UsageBinding,
    read: &wefton_usage_rules::read_parse::NormalizedRead,
    observed_at: std::time::SystemTime,
) -> Result<
    Option<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
    wefton_foundation::core_error::WeftonError,
> {
    record_attempt_impl(health, binding, read, observed_at, None)
}

/// The ticketed write: a whole question's attempt carries the ticket taken
/// when it was asked, with the same ordering check as the binding write.
pub fn record_attempt_with_ticket(
    health: &crate::health::HealthEpisodes,
    binding: &wefton_contracts::usage_records::UsageBinding,
    read: &wefton_usage_rules::read_parse::NormalizedRead,
    observed_at: std::time::SystemTime,
    ticket: u64,
) -> Result<
    Option<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
    wefton_foundation::core_error::WeftonError,
> {
    record_attempt_impl(health, binding, read, observed_at, Some(ticket))
}

pub fn candidate_store_cap() -> u64 {
    512
}

pub fn candidate_retention_hours() -> u64 {
    24
}

pub fn aliases_accounting_notice(
    candidate: &wefton_contracts::usage_outcome_records::ReadHealthCandidate,
    binding: &str,
    reason: &str,
    failure_episode_id: &str,
) -> bool {
    aliases_accounting_notice_impl(candidate, binding, reason, failure_episode_id)
}

pub fn retry_command(project_id: &str, actor: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["usage", "status"])
        .flag("project", project_id)
        .flag("actor", actor)
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryState {
    Pending,
    Uncertain,
    Delivered,
    Presented,
}

#[derive(Debug, Clone)]
struct SlotRecord {
    slot: u64,
    materialized: bool,
    delivery: DeliveryState,
    tombstone: bool,
    episode_open: bool,
    episode_ended_at: Option<SystemTime>,
    settled_at: Option<SystemTime>,
    candidate: Option<ReadHealthCandidate>,
    watermark: Option<Watermark>,
}

#[derive(Debug, Clone)]
struct Watermark {
    project_id: String,
    source_binding: String,
    normalized_reason: String,
    failure_episode_id: String,
    compacted_at: SystemTime,
}

#[derive(Debug, Clone)]
struct BindingStatus {
    attempt_id: String,
    observed_at: SystemTime,
    failed: bool,
    reason: Option<String>,
    failure_episode_id: Option<String>,
    last_success_at: Option<SystemTime>,
    capacity: Option<CapacityView>,
    /// The ticket of the newest whole answer taken in for this account.
    answered_seq: u64,
    /// The ticket of the newest failure taken in for this account.
    failed_seq: u64,
}

struct AttemptLog<'a> {
    attempt_id: &'a str,
    at: SystemTime,
    failed: bool,
    reason: Option<&'a str>,
    episode: Option<&'a str>,
    capacity: Option<CapacityView>,
}

struct CandidateInput<'a> {
    binding: &'a UsageBinding,
    reason: &'a ReadFailureReason,
    reason_text: &'a str,
    stage: Option<&'a ReadStage>,
    failure_episode_id: &'a str,
    attempt_id: &'a str,
    last_success_at: Option<SystemTime>,
    observed_at: SystemTime,
}

#[derive(Debug, Clone)]
struct OpenEpisode {
    failure_episode_id: String,
    slot: u64,
    closed: bool,
    last_attempt_at: SystemTime,
    attempt_count: u64,
}

impl OpenEpisode {
    fn touch(&mut self, at: SystemTime) {
        self.last_attempt_at = at;
        self.attempt_count = self.attempt_count.saturating_add(1);
    }
}

#[derive(Debug, Clone, Default)]
struct OverflowState {
    suppressed: u64,
    last_binding: String,
    last_reason: String,
    last_attempt_at: Option<SystemTime>,
}

#[derive(Debug, Clone)]
struct CapacityView {
    reason: String,
    cap: u64,
    occupied: u64,
    pending_uncertain: u64,
}

#[derive(Debug, Clone, Default)]
struct ProjectStore {
    slots: Vec<SlotRecord>,
    open_episodes: BTreeMap<(String, String), OpenEpisode>,
    overflow: OverflowState,
    visible: Option<CapacityView>,
    bindings: BTreeMap<String, BindingStatus>,
    overflow_status: Option<(String, BindingStatus)>,
    pending_authority: Option<(String, BindingStatus, Option<u64>)>,
    compacted: u64,
    next_slot: u64,
    version: Option<u64>,
}

enum AdmitOutcome {
    Opened(Box<ReadHealthCandidate>),
    Backpressured(CapacityView),
}
