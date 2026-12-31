//! Capability admission decision, evidence rows, and host admission.
use super::*;

/// One capability requirement the admission decision evaluates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::session_command) struct CapabilityRequirement {
    pub(in crate::session_command) capability: String,
    pub(in crate::session_command) accepted_levels: Vec<String>,
}

/// The exact capability inputs one admission decided on: the requirements
/// it evaluated, the capability result it was given (or the probe error),
/// and the ready flag it derived from the two. Produced once per admission
/// by [`decide_capability`], written in the admission's own transaction and
/// returned to the caller; nothing probes the runtime again afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::session_command) struct AdmissionEvidence {
    pub(in crate::session_command) requirements: Vec<CapabilityRequirement>,
    pub(in crate::session_command) capability:
        Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, String>,
    pub(in crate::session_command) ready: bool,
}

fn level_name(level: &wefton_contracts::proto_vocab::CapabilityLevel) -> &'static str {
    use wefton_contracts::proto_vocab::CapabilityLevel;
    match level {
        CapabilityLevel::Native => "native",
        CapabilityLevel::Emulated => "emulated",
        CapabilityLevel::Unsupported => "unsupported",
        CapabilityLevel::Unknown => "unknown",
    }
}

/// The admission's capability decision. The requirement is the one the
/// admission's quota read depends on: every mode of the runtime's
/// capability record reads usage natively or by emulation. A probe error is
/// kept as an error and is never ready.
pub(in crate::session_command) fn decide_capability(
    runtime: &str,
    probe: Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>,
) -> AdmissionEvidence {
    let requirements = vec![CapabilityRequirement {
        capability: wefton_contracts::usage_records::usage_reading_capability_key(),
        accepted_levels: vec!["native".to_string(), "emulated".to_string()],
    }];
    let capability = probe.map_err(|error| error.message);
    let ready = match &capability {
        Ok(records) => {
            let mut modes = records
                .iter()
                .filter(|record| record.runtime_id == runtime)
                .flat_map(|record| &record.modes)
                .peekable();
            modes.peek().is_some()
                && modes.all(|mode| {
                    requirements.iter().all(|requirement| {
                        mode.capabilities
                            .get(&requirement.capability)
                            .is_some_and(|level| {
                                requirement
                                    .accepted_levels
                                    .iter()
                                    .any(|accepted| accepted == level_name(level))
                            })
                    })
                })
        }
        Err(_) => false,
    };
    AdmissionEvidence {
        requirements,
        capability,
        ready,
    }
}

/// The stored admission evidence row for one decided turn.
fn evidence_fields(
    context: &TurnContextRecord,
    run: &str,
    task: Option<&str>,
    evidence: &AdmissionEvidence,
) -> Fields {
    let records: &[wefton_contracts::usage_records::RuntimeCapabilityRecord] =
        match &evidence.capability {
            Ok(records) => records,
            Err(_) => &[],
        };
    let stamp = context
        .operation_clock
        .started_utc
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    BTreeMap::from([
        ("projectId".into(), s(&context.project_id)),
        ("agentId".into(), s(&context.agent_id)),
        ("runId".into(), s(run)),
        ("sessionId".into(), s(&context.session_id)),
        ("turnId".into(), s(&context.turn_id)),
        ("taskId".into(), task.map_or(V::Null, s)),
        ("runtimeId".into(), s(&context.runtime)),
        (
            "runtimeVersion".into(),
            records
                .iter()
                .find(|record| record.runtime_id == context.runtime)
                .map_or(V::Null, |record| s(&record.runtime_version)),
        ),
        (
            "model".into(),
            context.pinned_model.as_deref().map_or(V::Null, s),
        ),
        (
            "requirements".into(),
            V::Array(
                evidence
                    .requirements
                    .iter()
                    .map(|requirement| {
                        V::Object(BTreeMap::from([
                            ("capability".into(), s(&requirement.capability)),
                            (
                                "acceptedLevels".into(),
                                V::Array(
                                    requirement
                                        .accepted_levels
                                        .iter()
                                        .map(|level| s(level))
                                        .collect(),
                                ),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        ),
        (
            "capabilityResult".into(),
            V::Array(
                records
                    .iter()
                    .map(|record| {
                        V::Object(BTreeMap::from([
                            ("runtimeId".into(), s(&record.runtime_id)),
                            ("runtimeVersion".into(), s(&record.runtime_version)),
                            (
                                "modes".into(),
                                V::Array(
                                    record
                                        .modes
                                        .iter()
                                        .map(|mode| {
                                            V::Object(BTreeMap::from([
                                                ("mode".into(), s(&mode.mode)),
                                                (
                                                    "levels".into(),
                                                    V::Array(
                                                        mode.capabilities
                                                            .iter()
                                                            .map(|(key, level)| {
                                                                V::Object(BTreeMap::from([
                                                                    ("capability".into(), s(key)),
                                                                    (
                                                                        "level".into(),
                                                                        s(level_name(level)),
                                                                    ),
                                                                ]))
                                                            })
                                                            .collect(),
                                                    ),
                                                ),
                                            ]))
                                        })
                                        .collect(),
                                ),
                            ),
                            (
                                "evidenceRefs".into(),
                                V::Array(record.evidence_refs.iter().map(|r| s(r)).collect()),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        ),
        ("ready".into(), V::Bool(evidence.ready)),
        (
            "probeResult".into(),
            s(match (&evidence.capability, evidence.ready) {
                (Err(_), _) => "error",
                (Ok(_), true) => "ready",
                (Ok(_), false) => "not_ready",
            }),
        ),
        (
            "probeError".into(),
            match &evidence.capability {
                Err(error) => s(error),
                Ok(_) => V::Null,
            },
        ),
        (
            "decision".into(),
            s(match (&evidence.capability, evidence.ready) {
                (Err(_), _) => "capability_probe_error",
                (Ok(_), true) => "capability_ready",
                (Ok(_), false) => "capability_not_ready",
            }),
        ),
        (
            "recordedAt".into(),
            V::Object(BTreeMap::from([
                (
                    "secs".into(),
                    V::Number(JsonNumber::Unsigned(stamp.as_secs())),
                ),
                (
                    "nanos".into(),
                    V::Number(JsonNumber::Unsigned(u64::from(stamp.subsec_nanos()))),
                ),
            ])),
        ),
    ])
}

/// Collection holding one admission evidence row per decided turn.
pub(in crate::session_command) const ADMISSION_EVIDENCE_COLLECTION: &str = "runtime-admissions";

/// The changes that record one admission's evidence: the row and, when the
/// turn's task is known, its chain link and the head move. They are returned
/// for the admission's own transaction, never committed apart from it.
pub(super) fn evidence_changes(
    project_store: &dyn StorePort,
    context: &TurnContextRecord,
    run: &str,
    task: Option<&str>,
    evidence: &AdmissionEvidence,
) -> Result<Vec<AuditedChange>, WeftonError> {
    use wefton_state_ports::store::ledger_chain as chain;
    let id = format!("admission:{}", context.turn_id);
    let mut fields = evidence_fields(context, run, task, evidence);
    let Some(task) = task else {
        return Ok(vec![AuditedChange::Insert {
            collection: ADMISSION_EVIDENCE_COLLECTION.into(),
            record: InsertRecord { id, fields },
        }]);
    };
    let body_hash = chain::chain_body_hash(&fields)?;
    fields.insert("ledgerBodyHash".into(), s(&body_hash));
    let (links, _, _) = chain::chain_changes(
        project_store,
        task,
        &[chain::ChainLink {
            kind: "capability",
            source_collection: ADMISSION_EVIDENCE_COLLECTION,
            source_id: &id,
            body_hash: &body_hash,
        }],
    )?;
    let mut changes = vec![AuditedChange::Insert {
        collection: ADMISSION_EVIDENCE_COLLECTION.into(),
        record: InsertRecord { id, fields },
    }];
    changes.extend(links);
    Ok(changes)
}

pub(in crate::session_command) trait HostAdmission: Send + Sync {
    fn admit_message(
        &self,
        message_id: &str,
        key: &crate::turn_admission::TurnAdmissionKey,
        pool: &wefton_contracts::model_ids::SeatPool,
        token: &wefton_feature_ports::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<crate::turn_admission::TurnAdmissionOutcome, WeftonError>;
}
impl HostAdmission for crate::turn_admission::UsageTurnAdmission {
    fn admit_message(
        &self,
        message_id: &str,
        key: &crate::turn_admission::TurnAdmissionKey,
        pool: &wefton_contracts::model_ids::SeatPool,
        token: &wefton_feature_ports::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<crate::turn_admission::TurnAdmissionOutcome, WeftonError> {
        self.admit_message(message_id, key, pool, token, lock)
    }
}
