use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use wefton_contracts::proto_envelope::{Envelope, EnvelopeInput, IDEMPOTENCY_KEY_REUSED};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord, StorePort};

use crate::messages::MessageService;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeClass {
    Scope,
    Spend,
    Safety,
    Login,
    PastCap,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeRoute {
    Work,
    User(NoticeClass),

    Audit,
}

const LEGACY_QUIET: [&str; 6] = [
    "report_held",
    "task_already_done",
    "task_already_open",
    "review_inconclusive",
    "relay_already_open",
    "reviewer_not_assignable",
];

const AUDIT_COLLECTION: &str = "notice-audit";

const AUTO_REVIEW_WAITING_TEXT: &str = "review waiting: no reviewer seat of another vendor";

const AUTO_REVIEW_REPORT_KEYS: [&str; 4] = [
    "summary",
    "reportedArtifacts",
    "reportedChecks",
    "reworkRound",
];

fn kind_of(body: &BTreeMap<String, JsonValue>) -> Option<&str> {
    match body.get("kind") {
        Some(JsonValue::String(kind)) => Some(kind.as_str()),
        _ => None,
    }
}

fn reason_of(body: &BTreeMap<String, JsonValue>) -> Option<&str> {
    match body.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

fn text_of(body: &BTreeMap<String, JsonValue>) -> Option<&str> {
    match body.get("text") {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn is_reply(body: &BTreeMap<String, JsonValue>) -> bool {
    matches!(
        body.get("inReplyTo"),
        Some(JsonValue::String(reply)) if !reply.is_empty()
    )
}

fn is_report_delivery(body: &BTreeMap<String, JsonValue>) -> bool {
    AUTO_REVIEW_REPORT_KEYS
        .iter()
        .all(|key| body.contains_key(*key))
}

fn is_bare_text(body: &BTreeMap<String, JsonValue>) -> bool {
    body.len() == 1 && body.contains_key("text")
}

pub fn classify(body: &BTreeMap<String, JsonValue>) -> NoticeRoute {
    match kind_of(body) {
        Some("stronger_pair" | "worker_swap") => NoticeRoute::Audit,
        Some("owner_notice") => match reason_of(body) {
            Some(
                "max_rounds_reached"
                | "check_failed"
                | "deadline_expired"
                | "dispatch_start_failed",
            ) => NoticeRoute::User(NoticeClass::PastCap),
            Some("capacity_unavailable") => NoticeRoute::User(NoticeClass::Spend),
            _ => NoticeRoute::User(NoticeClass::Unknown),
        },
        Some("rework_limit") => NoticeRoute::User(NoticeClass::PastCap),
        Some("rework_request")
        | Some("restack_request")
        | Some("join_request")
        | Some("task_rework")
        | Some("review_request")
        | Some("verdict_correction")
        | Some("repair_confirmation")
        | Some("wake_failed")
        | Some("wake_uncertain")
        | Some("directive_marker_reply")
        | Some("steer") => NoticeRoute::Work,
        Some("review_no_verdict") => NoticeRoute::User(NoticeClass::PastCap),
        Some(
            "report_held"
            | "task_already_done"
            | "task_already_open"
            | "review_inconclusive"
            | "relay_already_open"
            | "reviewer_not_assignable",
        ) => NoticeRoute::Audit,
        Some(_) => NoticeRoute::User(NoticeClass::Unknown),
        None if body.contains_key("kind") => NoticeRoute::User(NoticeClass::Unknown),
        None => {
            if is_reply(body) {
                return NoticeRoute::Work;
            }
            if is_report_delivery(body) {
                return NoticeRoute::Work;
            }
            if is_bare_text(body)
                && text_of(body).is_some_and(|text| text.starts_with(AUTO_REVIEW_WAITING_TEXT))
            {
                return NoticeRoute::Audit;
            }
            match reason_of(body) {
                Some("budget_exhausted") => NoticeRoute::User(NoticeClass::Spend),
                Some("auth_failed" | "cli_outdated") => NoticeRoute::User(NoticeClass::Login),
                _ if is_bare_text(body) => NoticeRoute::User(NoticeClass::Scope),
                _ => NoticeRoute::User(NoticeClass::Unknown),
            }
        }
    }
}

pub fn reserves_dispatch(body: &BTreeMap<String, JsonValue>) -> bool {
    matches!(classify(body), NoticeRoute::Work)
}

pub fn starts_turn(body: &BTreeMap<String, JsonValue>) -> bool {
    if matches!(kind_of(body), Some(kind) if matches!(kind, "model_refusal" | "request_exit") || LEGACY_QUIET.contains(&kind))
    {
        return false;
    }
    !matches!(classify(body), NoticeRoute::Audit)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeOutcome {
    Sent { to: String },
    AlreadySent,
    Audited { duplicate: bool },
}

/// Deliver an informational notice when its recipient was already selected
/// by the caller. An omitted envelope means the key already had a message.
pub fn send_addressed_user_notice(
    messages: &dyn MessageService,
    input: &EnvelopeInput,
) -> Result<Option<Envelope>, WeftonError> {
    accept_notice_delivery(messages.send_notice_envelope(input))
}

/// Kept separate for fenced notice sends that construct their own sender.
pub fn accept_notice_delivery(
    result: Result<Envelope, WeftonError>,
) -> Result<Option<Envelope>, WeftonError> {
    match result {
        Ok(envelope) => Ok(Some(envelope)),
        Err(error)
            if error.code == ErrorCode::Conflict
                && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == IDEMPOTENCY_KEY_REUSED) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn actor_of(from: &str) -> String {
    if from.is_empty() {
        "system:wefton".to_string()
    } else if from.contains(':') {
        from.to_string()
    } else {
        format!("agent:{from}")
    }
}

fn id_of(prefix: &str, key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    let hex: String = hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{prefix}_{hex}")
}

fn agent_live_in_project(fields: &BTreeMap<String, JsonValue>, project: &str) -> bool {
    let project_ok = match fields.get("projectId") {
        Some(JsonValue::String(id)) => id == project,
        _ => false,
    };
    let retired = matches!(fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED")
        || !matches!(fields.get("retiredAt"), None | Some(JsonValue::Null))
        || matches!(fields.get("revoked"), Some(JsonValue::Bool(true)));
    project_ok && !retired
}

fn owner_recipient(
    store: &dyn StorePort,
    project: &str,
    task_id: Option<&str>,
    fallback: &str,
) -> Result<String, WeftonError> {
    let Some(task_id) = task_id.filter(|id| !id.is_empty()) else {
        return Ok(fallback.to_string());
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(fallback.to_string());
    };
    let creator = match task.fields.get("creator") {
        Some(JsonValue::String(creator)) if !creator.is_empty() => creator.clone(),
        _ => return Ok(fallback.to_string()),
    };
    if creator.starts_with("human:") {
        let mut leaders: Vec<String> = store
            .list("agents", &|record| {
                record.fields.get("role") == Some(&text("leader"))
                    && agent_live_in_project(&record.fields, project)
            })?
            .into_iter()
            .map(|record| record.id)
            .collect();
        leaders.sort();
        return Ok(leaders
            .into_iter()
            .next()
            .unwrap_or_else(|| fallback.to_string()));
    }
    let id = creator.strip_prefix("agent:").unwrap_or(&creator);
    let matches = store
        .get("agents", id)?
        .is_some_and(|agent| agent_live_in_project(&agent.fields, project));
    Ok(if matches {
        id.to_string()
    } else {
        fallback.to_string()
    })
}

fn audit_obligation(
    actor: &str,
    project: &str,
    task_id: Option<&str>,
    kind: Option<&str>,
    reason: Option<&str>,
    intended_to: &str,
    idempotency_key: &str,
) -> Result<AuditObligation, WeftonError> {
    let identity = format!("notice.audited:{idempotency_key}");
    let key = format!(
        "audit.obligation/{}",
        identity
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut data = BTreeMap::from([
        ("outboxKey".to_string(), text(&key)),
        ("projectId".to_string(), text(project)),
        ("taskId".to_string(), task_id.map_or(JsonValue::Null, text)),
        ("kind".to_string(), kind.map_or(JsonValue::Null, text)),
        ("intendedTo".to_string(), text(intended_to)),
        ("idempotencyKey".to_string(), text(idempotency_key)),
    ]);
    if let Some(reason) = reason {
        data.insert("reason".to_string(), text(reason));
    }
    let scope = JsonValue::Object(BTreeMap::from([
        ("projectId".to_string(), text(project)),
        ("taskId".to_string(), task_id.map_or(JsonValue::Null, text)),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "notice.audited",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

pub fn send_notice(
    messages: &dyn MessageService,
    store: &dyn StorePort,
    mut input: EnvelopeInput,
) -> Result<NoticeOutcome, WeftonError> {
    match classify(&input.body) {
        NoticeRoute::Work => {
            let to = input.to.clone();
            messages.send(&input)?;
            Ok(NoticeOutcome::Sent { to })
        }
        NoticeRoute::User(_) => {
            let fallback = input.to.clone();
            let task_id = input.task_id.clone();
            let owner = owner_recipient(store, &input.project_id, task_id.as_deref(), &fallback)?;
            input.to = owner;
            Ok(match send_addressed_user_notice(messages, &input)? {
                Some(envelope) => NoticeOutcome::Sent { to: envelope.to },
                None => NoticeOutcome::AlreadySent,
            })
        }
        NoticeRoute::Audit => {
            let row_id = id_of("msg", &input.idempotency_key);
            if store.get(AUDIT_COLLECTION, &row_id)?.is_some() {
                return Ok(NoticeOutcome::Audited { duplicate: true });
            }
            let actor = actor_of(&input.from);
            let obligation = audit_obligation(
                &actor,
                &input.project_id,
                input.task_id.as_deref(),
                kind_of(&input.body),
                reason_of(&input.body),
                &input.to,
                &input.idempotency_key,
            )?;
            let mut fields = BTreeMap::from([
                (
                    "kind".to_string(),
                    kind_of(&input.body).map_or(JsonValue::Null, text),
                ),
                (
                    "taskId".to_string(),
                    input
                        .task_id
                        .clone()
                        .map_or(JsonValue::Null, |id| text(&id)),
                ),
                ("intendedTo".to_string(), text(&input.to)),
                ("idempotencyKey".to_string(), text(&input.idempotency_key)),
                ("actor".to_string(), text(&actor)),
            ]);
            if let Some(reason) = reason_of(&input.body) {
                fields.insert("reason".to_string(), text(reason));
            }
            for key in ["oldWorker", "newWorker"] {
                if let Some(JsonValue::String(value)) = input.body.get(key) {
                    fields.insert(key.to_string(), text(value));
                }
            }
            store.commit_audited_at_head(
                &[AuditedChange::Insert {
                    collection: AUDIT_COLLECTION.to_string(),
                    record: InsertRecord { id: row_id, fields },
                }],
                &[obligation],
            )?;
            Ok(NoticeOutcome::Audited { duplicate: false })
        }
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn user_notice_accepts_only_the_typed_key_conflict() {
        for (code, reason, accepted) in [
            (ErrorCode::Conflict, IDEMPOTENCY_KEY_REUSED, true),
            (
                ErrorCode::Conflict,
                wefton_contracts::proto_envelope::MESSAGE_ID_REUSED,
                false,
            ),
            (ErrorCode::Conflict, "another_conflict", false),
            (ErrorCode::IoError, IDEMPOTENCY_KEY_REUSED, false),
        ] {
            let error = WeftonError {
                code,
                message: "idempotency key reused with different content".into(),
                details: BTreeMap::from([("reason".into(), text(reason))]),
            };
            let result = accept_notice_delivery(Err(error.clone()));
            if accepted {
                assert_eq!(result.unwrap(), None);
            } else {
                assert_eq!(result.unwrap_err(), error);
            }
        }
    }

    fn route_name(route: NoticeRoute) -> &'static str {
        match route {
            NoticeRoute::Work => "work",
            NoticeRoute::User(NoticeClass::Scope) => "user.scope",
            NoticeRoute::User(NoticeClass::Spend) => "user.spend",
            NoticeRoute::User(NoticeClass::Safety) => "user.safety",
            NoticeRoute::User(NoticeClass::Login) => "user.login",
            NoticeRoute::User(NoticeClass::PastCap) => "user.pastcap",
            NoticeRoute::User(NoticeClass::Unknown) => "user.unknown",
            NoticeRoute::Audit => "audit",
        }
    }

    fn body(pairs: &[(&str, &str)]) -> BTreeMap<String, JsonValue> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), text(value)))
            .collect()
    }

    #[test]
    fn b2d_wake_classifier_table() {
        let cases: &[(&str, BTreeMap<String, JsonValue>, NoticeRoute)] = &[
            (
                "stronger_pair",
                body(&[("kind", "stronger_pair")]),
                NoticeRoute::Audit,
            ),
            (
                "worker_swap",
                body(&[("kind", "worker_swap")]),
                NoticeRoute::Audit,
            ),
            (
                "owner max_rounds_reached",
                body(&[("kind", "owner_notice"), ("reason", "max_rounds_reached")]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "owner check_failed",
                body(&[("kind", "owner_notice"), ("reason", "check_failed")]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "owner deadline_expired",
                body(&[("kind", "owner_notice"), ("reason", "deadline_expired")]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "owner dispatch_start_failed",
                body(&[
                    ("kind", "owner_notice"),
                    ("reason", "dispatch_start_failed"),
                ]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "owner capacity_unavailable",
                body(&[("kind", "owner_notice"), ("reason", "capacity_unavailable")]),
                NoticeRoute::User(NoticeClass::Spend),
            ),
            (
                "owner other reason",
                body(&[("kind", "owner_notice"), ("reason", "unlisted_reason")]),
                NoticeRoute::User(NoticeClass::Unknown),
            ),
            (
                "owner missing reason",
                body(&[("kind", "owner_notice")]),
                NoticeRoute::User(NoticeClass::Unknown),
            ),
            (
                "rework_limit",
                body(&[("kind", "rework_limit")]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "rework_request",
                body(&[("kind", "rework_request")]),
                NoticeRoute::Work,
            ),
            (
                "task_rework",
                body(&[("kind", "task_rework")]),
                NoticeRoute::Work,
            ),
            (
                "review_request",
                body(&[("kind", "review_request")]),
                NoticeRoute::Work,
            ),
            (
                "verdict_correction",
                body(&[("kind", "verdict_correction")]),
                NoticeRoute::Work,
            ),
            (
                "review_no_verdict",
                body(&[("kind", "review_no_verdict")]),
                NoticeRoute::User(NoticeClass::PastCap),
            ),
            (
                "wake_failed",
                body(&[("kind", "wake_failed")]),
                NoticeRoute::Work,
            ),
            (
                "wake_uncertain",
                body(&[("kind", "wake_uncertain")]),
                NoticeRoute::Work,
            ),
            (
                "report_held",
                body(&[("kind", "report_held")]),
                NoticeRoute::Audit,
            ),
            (
                "task_already_done",
                body(&[("kind", "task_already_done")]),
                NoticeRoute::Audit,
            ),
            (
                "task_already_open",
                body(&[("kind", "task_already_open")]),
                NoticeRoute::Audit,
            ),
            (
                "review_inconclusive",
                body(&[("kind", "review_inconclusive")]),
                NoticeRoute::Audit,
            ),
            (
                "relay_already_open",
                body(&[("kind", "relay_already_open")]),
                NoticeRoute::Audit,
            ),
            (
                "reviewer_not_assignable",
                body(&[("kind", "reviewer_not_assignable")]),
                NoticeRoute::Audit,
            ),
            (
                "budget_exhausted reason",
                body(&[("reason", "budget_exhausted")]),
                NoticeRoute::User(NoticeClass::Spend),
            ),
            (
                "directive_marker_reply",
                body(&[("kind", "directive_marker_reply")]),
                NoticeRoute::Work,
            ),
            (
                "auth_failed reason",
                body(&[("reason", "auth_failed")]),
                NoticeRoute::User(NoticeClass::Login),
            ),
            (
                "cli_outdated reason",
                body(&[("reason", "cli_outdated")]),
                NoticeRoute::User(NoticeClass::Login),
            ),
            (
                "missing kind, non-text body",
                body(&[("note", "plain")]),
                NoticeRoute::User(NoticeClass::Unknown),
            ),
            (
                "unlisted kind",
                body(&[("kind", "b2d_future_kind")]),
                NoticeRoute::User(NoticeClass::Unknown),
            ),
            (
                "unlisted kind with inReplyTo",
                body(&[("kind", "b2d_future_kind"), ("inReplyTo", "msg_1")]),
                NoticeRoute::User(NoticeClass::Unknown),
            ),
            (
                "kind-less terminal shape",
                body(&[("inReplyTo", "msg_1"), ("reason", "turn_failed")]),
                NoticeRoute::Work,
            ),
            (
                "terminal shape keeps Work under a login reason",
                body(&[("inReplyTo", "msg_1"), ("reason", "auth_failed")]),
                NoticeRoute::Work,
            ),
            (
                "kind-less auto-review delivery shape",
                body(&[
                    ("summary", "s"),
                    ("reportedArtifacts", "a"),
                    ("reportedChecks", "c"),
                    ("reworkRound", "1"),
                    ("text", "plain"),
                ]),
                NoticeRoute::Work,
            ),
            (
                "kind-less auto-review waiting shape",
                body(&[("text", "review waiting: no reviewer seat of another vendor")]),
                NoticeRoute::Audit,
            ),
            (
                "kind-less dispatch creator shape",
                body(&[("text", "dispatch reply unusable: pick a seat")]),
                NoticeRoute::User(NoticeClass::Scope),
            ),
        ];
        for (name, input, expected) in cases {
            assert_eq!(
                classify(input),
                *expected,
                "classify {name} must hold the table route (got {})",
                route_name(classify(input)),
            );
        }
        for kind in [JsonValue::Null, JsonValue::Bool(true), text("")] {
            let input =
                BTreeMap::from([("kind".into(), kind), ("inReplyTo".into(), text("msg_1"))]);
            assert_eq!(classify(&input), NoticeRoute::User(NoticeClass::Unknown));
        }
        for kind in LEGACY_QUIET {
            assert!(
                !starts_turn(&body(&[("kind", kind)])),
                "{kind} never starts a turn",
            );
        }
        assert!(
            !starts_turn(&body(&[("kind", "stronger_pair")])),
            "audit routes never start a turn",
        );
        assert!(
            starts_turn(&body(&[
                ("kind", "owner_notice"),
                ("reason", "max_rounds_reached")
            ])),
            "user routes start the owner turn",
        );
        assert!(
            starts_turn(&body(&[("note", "plain")])),
            "unknown kinds stay actionable",
        );
        assert!(
            starts_turn(&body(&[("text", "plain")])),
            "user-scope kinds start the user turn",
        );
        assert!(
            !starts_turn(&body(&[(
                "text",
                "review waiting: no reviewer seat of another vendor"
            )])),
            "audit waiting notices never start a turn",
        );
    }
}
