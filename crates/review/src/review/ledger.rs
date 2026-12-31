pub(crate) mod outcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewPurpose {
    Production,
    Evaluation,
    OptimizationReview,
    Historical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptanceTests {
    Yes,
    Partial,
    No,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grader {
    Code,
    Human,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingFault {
    Brief,
    Worker,
    Both,
    None,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnosis {
    Reported,
    Confirmed,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentitySnapshot {
    pub identity: String,
    pub runtime: Option<String>,
    pub vendor: Option<String>,
    pub effort: Option<String>,
    pub reason: Option<String>,
    pub admitted_choice_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub text: String,
    pub evidence_ref: String,
    pub dimension: Option<wefton_review_rules::review_window::ReviewDimension>,
    pub severity: String,
    pub root_cause_class: String,
    pub fault: crate::review::ledger::FindingFault,
    pub diagnosis: crate::review::ledger::Diagnosis,
    pub actor: String,
    pub quote: String,
    pub location: String,
    pub rule_id: String,
    pub acceptance: bool,
    pub provenance: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignedReview {
    pub review: crate::review_record::StoredReview,
    pub project_id: String,
    pub batch: Option<String>,
    pub task_id: Option<String>,
    pub request_id: Option<String>,
    pub artifact_id: String,
    pub loop_id: Option<String>,
    pub loop_kind: Option<String>,
    pub round: u32,
    pub purpose: crate::review::ledger::ReviewPurpose,
    pub author: crate::review::ledger::IdentitySnapshot,
    pub reviewer: crate::review::ledger::IdentitySnapshot,
    pub findings: Vec<crate::review::ledger::Finding>,
    pub brief_had_acceptance_tests: crate::review::ledger::AcceptanceTests,
    pub diff_lines: Option<u64>,
    pub diff_lines_reason: Option<String>,
    pub touched_file_count: Option<u64>,
    pub snapshot_file_count: Option<u64>,
    pub grader: crate::review::ledger::Grader,
    pub transcript_refs: Vec<String>,
    pub evidence_refs: Vec<String>,
    pub audit_of: Option<String>,
    pub author_alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerEvent {
    pub event_id: String,
    pub event_type: String,
    pub date: std::time::SystemTime,
    pub project_id: String,
    pub batch: Option<String>,
    pub task_id: Option<String>,
    pub request_id: Option<String>,
    pub review_id: String,
    pub report_revision: Option<u64>,
    pub artifact_id: String,
    pub loop_id: Option<String>,
    pub loop_kind: Option<String>,
    pub round: u32,
    pub purpose: crate::review::ledger::ReviewPurpose,
    pub author: crate::review::ledger::IdentitySnapshot,
    pub reviewer: crate::review::ledger::IdentitySnapshot,
    pub verdict: wefton_review_rules::review_directives::Verdict,
    pub findings: Vec<crate::review::ledger::Finding>,
    pub finding_count: u32,
    pub brief_had_acceptance_tests: crate::review::ledger::AcceptanceTests,
    pub diff_lines: Option<u64>,
    pub diff_lines_reason: Option<String>,
    pub touched_file_count: Option<u64>,
    pub snapshot_file_count: Option<u64>,
    pub oversized: bool,
    pub grader: crate::review::ledger::Grader,
    pub transcript_refs: Vec<String>,
    pub evidence_refs: Vec<String>,
    pub root_cause_classes: Vec<String>,
    pub fault: crate::review::ledger::FindingFault,
    pub audit_of: Option<String>,
    pub author_alias: Option<String>,
    pub(crate) outcome_fields: BTreeMap<String, JsonValue>,
}

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

type Fields = BTreeMap<String, JsonValue>;

macro_rules! wire_text {
    ($name:ident, $ty:ty, $($spelling:literal => $variant:ident),* $(,)?) => {
        fn $name(value: &$ty) -> &'static str {
            match value {
                $(<$ty>::$variant => $spelling,)*
            }
        }
    };
}

macro_rules! parse_wire {
    ($text:expr, $($spelling:literal => $value:expr),* $(,)?) => {
        match $text {
            $($spelling => $value,)*
            _ => return Err(integrity_error()),
        }
    };
}

wire_text!(
    purpose_text,
    ReviewPurpose,
    "production" => Production,
    "evaluation" => Evaluation,
    "optimization_review" => OptimizationReview,
    "historical" => Historical,
);
wire_text!(
    verdict_text,
    wefton_review_rules::review_directives::Verdict,
    "PASS" => Pass,
    "FAIL" => Fail,
);
wire_text!(
    grader_text,
    Grader,
    "code" => Code,
    "human" => Human,
    "model" => Model,
);
wire_text!(
    acceptance_text,
    AcceptanceTests,
    "yes" => Yes,
    "partial" => Partial,
    "no" => No,
    "unknown" => Unknown,
);
wire_text!(
    fault_text,
    FindingFault,
    "brief" => Brief,
    "worker" => Worker,
    "both" => Both,
    "none" => None,
    "unknown" => Unknown,
);
wire_text!(
    diagnosis_text,
    Diagnosis,
    "reported" => Reported,
    "confirmed" => Confirmed,
    "UNCONFIRMED" => Unconfirmed,
);
wire_text!(
    dimension_text,
    wefton_review_rules::review_window::ReviewDimension,
    "design" => Design,
    "functionality" => Functionality,
    "complexity" => Complexity,
    "tests" => Tests,
    "naming" => Naming,
    "comments" => Comments,
    "style" => Style,
    "documentation" => Documentation,
    "security" => Security,
);

pub(crate) const QUALITY_EVENTS_COLLECTION: &str = "quality_events";

pub(crate) use wefton_feature_ports::review_freshness::REVIEW_RECORDS_COLLECTION;

pub(crate) const CONFLICT_MESSAGE: &str = "review already committed with a different payload";

pub fn commit(
    input: &crate::review::ledger::SignedReview,
    tx: &dyn wefton_state_ports::store::StorePort,
) -> Result<crate::review::ledger::LedgerEvent, wefton_foundation::core_error::WeftonError> {
    let attempt = || match commit_once(input, tx, true) {
        Err(error) if error.code == ErrorCode::Unsupported => {
            // Only transactional stores can maintain the optimizer projection.
            commit_once(input, tx, false)
        }
        result => result,
    };
    // The versioned summary and unique verdict ID arbitrate concurrent
    // appends. This API also serves fresh stores without a lock directory.
    for _ in 1..wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES {
        let result = attempt();
        if !result.as_ref().is_err_and(|error| {
            error.code == ErrorCode::Conflict && error.message != CONFLICT_MESSAGE
        }) {
            return result;
        }
    }
    attempt()
}

fn commit_once(
    input: &SignedReview,
    tx: &dyn wefton_state_ports::store::StorePort,
    transactional: bool,
) -> Result<LedgerEvent, WeftonError> {
    use wefton_state_ports::store::{
        AuditedChange,
        ledger_chain::{ChainLink, apply_chained_sequential, chain_changes},
    };
    let mut owned = input.clone();
    if owned.author_alias.is_none()
        && let Some(request_id) = owned.request_id.clone()
    {
        owned.author_alias = crate::review::run_ledger::sealed_alias(tx, &request_id)?;
    }
    let input = &owned;
    let review_id = input.review.id.clone();
    let mut review_fields = encode_stored_review(&input.review);
    // Findings and author are part of what was signed, although they are kept
    // on the quality event: a retry after a partial write must match them too.
    let payload =
        wefton_foundation::sha256_hex(format!("{:?}", (&input.findings, &input.author)).as_bytes());
    let stored_review = tx.get(REVIEW_RECORDS_COLLECTION, &review_id)?;
    if let Some(stored) = &stored_review
        && !stored
            .fields
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "independence" | "payloadHash"))
            .eq(review_fields.iter())
    {
        return Err(conflict_error(&review_id));
    }
    if let Some(stored) = &stored_review
        && stored
            .fields
            .get("payloadHash")
            .is_some_and(|value| *value != json_string(&payload))
    {
        return Err(conflict_error(&review_id));
    }
    review_fields.insert("payloadHash".into(), json_string(&payload));
    if let Some(stored) = tx.get(QUALITY_EVENTS_COLLECTION, &review_id)? {
        if event_matches(&stored, input)? {
            return decode_ledger_event(&stored);
        }
        return Err(conflict_error(&review_id));
    }
    let mut changes = Vec::new();
    if stored_review.is_none() {
        changes.push(AuditedChange::Insert {
            collection: REVIEW_RECORDS_COLLECTION.into(),
            record: InsertRecord {
                id: review_id.clone(),
                fields: review_fields,
            },
        });
    }
    let event = build_event(input, None, None)?;
    let mut record = InsertRecord {
        id: review_id.clone(),
        fields: encode_bound_event(&event, input),
    };
    if transactional {
        changes.extend(super::optimizer_stats::record(
            tx,
            &event.project_id,
            &mut record,
        )?);
    }
    let mut linked = Vec::new();
    let mut reads = Vec::new();
    if let Some(task_id) = &event.task_id {
        let body_hash = crate::review::run_ledger::chain_body_hash(&record.fields)?;
        record
            .fields
            .insert("ledgerBodyHash".into(), json_string(&body_hash));
        let (chain, _, read) = chain_changes(
            tx,
            task_id,
            &[ChainLink {
                kind: crate::review::run_ledger::KIND_VERDICT,
                source_collection: QUALITY_EVENTS_COLLECTION,
                source_id: &review_id,
                body_hash: &body_hash,
            }],
        )?;
        linked = chain;
        reads.push(read);
    }
    changes.push(AuditedChange::Insert {
        collection: QUALITY_EVENTS_COLLECTION.into(),
        record,
    });
    changes.extend(linked);
    if transactional {
        tx.commit_batch_reading(&reads, &changes)?;
    } else {
        apply_chained_sequential(tx, &changes)?;
    }
    Ok(event)
}

pub(crate) fn verdict_changes(
    input: &SignedReview,
    independence: &str,
    task: Option<&Fields>,
    model: Option<&str>,
) -> Result<[wefton_state_ports::store::AuditedChange; 2], WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let event = build_event(input, task, model)?;
    let mut review_fields = encode_stored_review(&input.review);
    review_fields.insert("independence".into(), json_string(independence));
    Ok([
        AuditedChange::Insert {
            collection: REVIEW_RECORDS_COLLECTION.into(),
            record: InsertRecord {
                id: input.review.id.clone(),
                fields: review_fields,
            },
        },
        AuditedChange::Insert {
            collection: "quality-events".into(),
            record: InsertRecord {
                id: input.review.id.clone(),
                fields: encode_bound_event(&event, input),
            },
        },
    ])
}

pub fn derive_fault(
    findings: &[crate::review::ledger::Finding],
) -> crate::review::ledger::FindingFault {
    let mut brief = false;
    let mut engineer = false;
    let mut unknown = false;
    for finding in findings {
        match finding.fault {
            FindingFault::Both => return FindingFault::Both,
            FindingFault::Brief => brief = true,
            FindingFault::Worker => engineer = true,
            FindingFault::Unknown => unknown = true,
            FindingFault::None => {}
        }
    }
    if brief && engineer {
        FindingFault::Both
    } else if unknown {
        FindingFault::Unknown
    } else if brief {
        FindingFault::Brief
    } else if engineer {
        FindingFault::Worker
    } else {
        FindingFault::None
    }
}

pub fn root_cause_classes(findings: &[crate::review::ledger::Finding]) -> Vec<String> {
    let mut classes: Vec<String> = findings
        .iter()
        .map(|finding| finding.root_cause_class.clone())
        .collect();
    classes.sort();
    classes.dedup();
    classes
}

pub fn oversized_diff_lines() -> u64 {
    1000
}

pub(crate) fn conflict_error(review_id: &str) -> WeftonError {
    let mut details = Fields::new();
    details.insert(
        "review_id".to_string(),
        JsonValue::String(review_id.to_string()),
    );
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: CONFLICT_MESSAGE.to_string(),
        details,
    }
}

pub(crate) fn integrity_error() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: "stored ledger event is not a verdict record".to_string(),
        details: Fields::new(),
    }
}

pub(crate) fn verdict_event_id(input: &SignedReview) -> String {
    crate::review_record::lifecycle::stable_id(
        "evt",
        &format!(
            "{}\n{}\n{}\n{}\n{}",
            input.project_id,
            input.task_id.as_deref().unwrap_or(""),
            input.request_id.as_deref().unwrap_or(""),
            input.round,
            purpose_text(&input.purpose),
        ),
    )
}

fn build_event(
    input: &SignedReview,
    task: Option<&Fields>,
    model: Option<&str>,
) -> Result<LedgerEvent, WeftonError> {
    Ok(LedgerEvent {
        event_id: verdict_event_id(input),
        event_type: "verdict".to_string(),
        date: input.review.at,
        project_id: input.project_id.clone(),
        batch: input.batch.clone(),
        task_id: input.task_id.clone(),
        request_id: input.request_id.clone(),
        review_id: input.review.id.clone(),
        report_revision: Some(input.review.report_revision),
        artifact_id: input.artifact_id.clone(),
        loop_id: input.loop_id.clone(),
        loop_kind: input.loop_kind.clone(),
        round: input.round,
        purpose: input.purpose.clone(),
        author: input.author.clone(),
        reviewer: input.reviewer.clone(),
        verdict: input.review.verdict.clone(),
        findings: input.findings.clone(),
        finding_count: input.findings.len() as u32,
        brief_had_acceptance_tests: input.brief_had_acceptance_tests.clone(),
        diff_lines: input.diff_lines,
        diff_lines_reason: input.diff_lines_reason.clone(),
        touched_file_count: input.touched_file_count,
        snapshot_file_count: input.snapshot_file_count,
        oversized: input.diff_lines.or(input.snapshot_file_count).unwrap_or(0)
            > oversized_diff_lines(),
        grader: input.grader.clone(),
        transcript_refs: input.transcript_refs.clone(),
        evidence_refs: input.evidence_refs.clone(),
        root_cause_classes: root_cause_classes(&input.findings),
        fault: derive_fault(&input.findings),
        audit_of: input.audit_of.clone(),
        author_alias: input.author_alias.clone(),
        outcome_fields: outcome::build(
            &input.review,
            &input.findings,
            &input.grader,
            input.task_id.as_deref(),
            input.round,
            input
                .author
                .runtime
                .as_deref()
                .zip(model)
                .zip(input.author.effort.as_deref())
                .map(|((runtime, model), effort)| (runtime, model, effort)),
            task,
        ),
    })
}

fn event_matches(stored: &StoredRecord, input: &SignedReview) -> Result<bool, WeftonError> {
    let mut probe = build_event(input, None, None)?;
    probe.event_id = get_string(&stored.fields, "event_id")?;
    probe.date = decode_date(required_field(&stored.fields, "date")?)?;
    let mut encoded = encode_bound_event(&probe, input);
    if !probe
        .outcome_fields
        .keys()
        .any(|key| stored.fields.contains_key(key))
    {
        for key in probe.outcome_fields.keys() {
            encoded.remove(key);
        }
    }
    if !stored.fields.contains_key("author_alias") {
        encoded.remove("author_alias");
    }
    // The stored row carries its write-time chain hash; it is not part of
    // the payload comparison.
    let mut stored_fields = stored.fields.clone();
    stored_fields.remove("ledgerBodyHash");
    stored_fields.remove(super::optimizer_stats::MARK);
    Ok(encoded == stored_fields)
}

fn encode_bound_event(event: &LedgerEvent, input: &SignedReview) -> Fields {
    let mut fields = encode_ledger_event(event);
    if let Some(artifact @ JsonValue::Object(map)) = &input.review.artifact
        && map.contains_key("repairDiffSha256")
    {
        fields.insert("artifact".into(), artifact.clone());
    }
    fields
}

fn put(fields: &mut Fields, key: &str, value: JsonValue) {
    fields.insert(key.to_string(), value);
}

fn json_string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn json_opt_string(value: &Option<String>) -> JsonValue {
    match value {
        Some(text) => JsonValue::String(text.clone()),
        None => JsonValue::Null,
    }
}

fn json_opt_u64(value: Option<u64>) -> JsonValue {
    match value {
        Some(number) => JsonValue::Number(JsonNumber::Unsigned(number)),
        None => JsonValue::Null,
    }
}

fn encode_date(at: &std::time::SystemTime) -> JsonValue {
    let duration = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut date = Fields::new();
    for (key, value) in [
        ("secs", duration.as_secs()),
        ("nanos", u64::from(duration.subsec_nanos())),
    ] {
        put(
            &mut date,
            key,
            JsonValue::Number(JsonNumber::Unsigned(value)),
        );
    }
    JsonValue::Object(date)
}

fn encode_identity(snapshot: &IdentitySnapshot) -> JsonValue {
    let mut fields = Fields::new();
    put(&mut fields, "identity", json_string(&snapshot.identity));
    for (key, value) in [
        ("runtime", &snapshot.runtime),
        ("vendor", &snapshot.vendor),
        ("effort", &snapshot.effort),
        ("reason", &snapshot.reason),
        ("admitted_choice_id", &snapshot.admitted_choice_id),
    ] {
        put(&mut fields, key, json_opt_string(value));
    }
    JsonValue::Object(fields)
}

pub(crate) fn encode_finding(finding: &Finding) -> JsonValue {
    let mut fields = Fields::new();
    put(&mut fields, "id", json_string(&finding.id));
    put(&mut fields, "text", json_string(&finding.text));
    put(
        &mut fields,
        "evidence_ref",
        json_string(&finding.evidence_ref),
    );
    put(
        &mut fields,
        "dimension",
        match &finding.dimension {
            Some(dimension) => json_string(dimension_text(dimension)),
            None => JsonValue::Null,
        },
    );
    put(&mut fields, "severity", json_string(&finding.severity));
    put(
        &mut fields,
        "root_cause_class",
        json_string(&finding.root_cause_class),
    );
    put(
        &mut fields,
        "fault",
        json_string(fault_text(&finding.fault)),
    );
    put(
        &mut fields,
        "diagnosis",
        json_string(diagnosis_text(&finding.diagnosis)),
    );
    put(&mut fields, "actor", json_string(&finding.actor));
    put(&mut fields, "quote", json_string(&finding.quote));
    put(&mut fields, "location", json_string(&finding.location));
    put(&mut fields, "rule_id", json_string(&finding.rule_id));
    put(
        &mut fields,
        "acceptance",
        JsonValue::Bool(finding.acceptance),
    );
    put(
        &mut fields,
        "provenance",
        JsonValue::Array(
            finding
                .provenance
                .iter()
                .map(|(file, lines, sha)| {
                    JsonValue::Object(
                        [
                            ("file".into(), json_string(file)),
                            ("lines".into(), json_string(lines)),
                            ("sha".into(), json_string(sha)),
                        ]
                        .into(),
                    )
                })
                .collect(),
        ),
    );
    JsonValue::Object(fields)
}

fn encode_strings(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|value| json_string(value)).collect())
}

fn encode_check(check: &wefton_review_rules::review_directives::CheckLine) -> JsonValue {
    let mut fields = Fields::new();
    put(&mut fields, "name", json_string(&check.name));
    let exit_code = match u64::try_from(check.exit_code) {
        Ok(number) => JsonNumber::Unsigned(number),
        Err(_) => JsonNumber::from_i64(check.exit_code),
    };
    put(&mut fields, "exitCode", JsonValue::Number(exit_code));
    JsonValue::Object(fields)
}

pub(crate) fn encode_stored_review(review: &crate::review_record::StoredReview) -> Fields {
    let mut fields = Fields::new();
    put(
        &mut fields,
        "reviewer_agent_id",
        json_string(&review.reviewer_agent_id),
    );
    put(
        &mut fields,
        "verdict",
        json_string(verdict_text(&review.verdict)),
    );
    put(&mut fields, "summary", json_opt_string(&review.summary));
    put(
        &mut fields,
        "artifact",
        review.artifact.clone().unwrap_or(JsonValue::Null),
    );
    put(
        &mut fields,
        "report_revision",
        json_opt_u64(Some(review.report_revision)),
    );
    put(&mut fields, "at", encode_date(&review.at));
    put(
        &mut fields,
        "checks",
        JsonValue::Array(review.checks.iter().map(encode_check).collect()),
    );
    put(
        &mut fields,
        "read_only_review",
        JsonValue::Bool(review.read_only_review),
    );
    fields
}

pub(crate) fn encode_ledger_event(event: &LedgerEvent) -> Fields {
    let mut fields = Fields::new();
    for (key, value) in [
        ("event_id", &event.event_id),
        ("event_type", &event.event_type),
        ("project_id", &event.project_id),
        ("review_id", &event.review_id),
        ("artifact_id", &event.artifact_id),
    ] {
        put(&mut fields, key, json_string(value));
    }
    put(&mut fields, "date", encode_date(&event.date));
    for (key, value) in [
        ("batch", &event.batch),
        ("task_id", &event.task_id),
        ("request_id", &event.request_id),
        ("loop_id", &event.loop_id),
        ("loop_kind", &event.loop_kind),
    ] {
        put(&mut fields, key, json_opt_string(value));
    }
    for (key, value) in [
        ("report_revision", event.report_revision),
        ("round", Some(u64::from(event.round))),
        ("finding_count", Some(u64::from(event.finding_count))),
    ] {
        put(&mut fields, key, json_opt_u64(value));
    }
    put(
        &mut fields,
        "purpose",
        json_string(purpose_text(&event.purpose)),
    );
    put(&mut fields, "author", encode_identity(&event.author));
    put(&mut fields, "reviewer", encode_identity(&event.reviewer));
    put(
        &mut fields,
        "verdict",
        json_string(verdict_text(&event.verdict)),
    );
    put(
        &mut fields,
        "findings",
        JsonValue::Array(event.findings.iter().map(encode_finding).collect()),
    );
    put(
        &mut fields,
        "brief_had_acceptance_tests",
        json_string(acceptance_text(&event.brief_had_acceptance_tests)),
    );
    for (key, value) in [
        ("diff_lines", event.diff_lines),
        ("touched_file_count", event.touched_file_count),
        ("snapshot_file_count", event.snapshot_file_count),
    ] {
        put(&mut fields, key, json_opt_u64(value));
    }
    put(
        &mut fields,
        "diff_lines_reason",
        json_opt_string(&event.diff_lines_reason),
    );
    put(&mut fields, "oversized", JsonValue::Bool(event.oversized));
    put(
        &mut fields,
        "grader",
        json_string(grader_text(&event.grader)),
    );
    put(
        &mut fields,
        "transcript_refs",
        encode_strings(&event.transcript_refs),
    );
    put(
        &mut fields,
        "evidence_refs",
        encode_strings(&event.evidence_refs),
    );
    put(
        &mut fields,
        "root_cause_classes",
        encode_strings(&event.root_cause_classes),
    );
    put(&mut fields, "fault", json_string(fault_text(&event.fault)));
    put(&mut fields, "audit_of", json_opt_string(&event.audit_of));
    put(
        &mut fields,
        "author_alias",
        json_opt_string(&event.author_alias),
    );
    fields.extend(event.outcome_fields.clone());
    fields
}

fn required_field<'a>(fields: &'a Fields, key: &str) -> Result<&'a JsonValue, WeftonError> {
    fields.get(key).ok_or_else(integrity_error)
}

fn get_string(fields: &Fields, key: &str) -> Result<String, WeftonError> {
    match required_field(fields, key)? {
        JsonValue::String(value) => Ok(value.clone()),
        _ => Err(integrity_error()),
    }
}

fn get_opt_string(fields: &Fields, key: &str) -> Result<Option<String>, WeftonError> {
    match required_field(fields, key)? {
        JsonValue::Null => Ok(None),
        JsonValue::String(value) => Ok(Some(value.clone())),
        _ => Err(integrity_error()),
    }
}

fn get_opt_u64(fields: &Fields, key: &str) -> Result<Option<u64>, WeftonError> {
    match required_field(fields, key)? {
        JsonValue::Null => Ok(None),
        JsonValue::Number(JsonNumber::Unsigned(number)) => Ok(Some(*number)),
        _ => Err(integrity_error()),
    }
}

fn decode_strings(value: &JsonValue) -> Result<Vec<String>, WeftonError> {
    match value {
        JsonValue::Array(values) => {
            let mut out = Vec::new();
            for entry in values {
                match entry {
                    JsonValue::String(text) => out.push(text.clone()),
                    _ => return Err(integrity_error()),
                }
            }
            Ok(out)
        }
        _ => Err(integrity_error()),
    }
}

fn decode_date(value: &JsonValue) -> Result<std::time::SystemTime, WeftonError> {
    match value {
        JsonValue::Object(fields) => {
            let secs = get_opt_u64(fields, "secs")?.unwrap_or(0);
            let nanos = get_opt_u64(fields, "nanos")?.unwrap_or(0);
            let nanos = u32::try_from(nanos).map_err(|_| integrity_error())?;
            Ok(std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos))
        }
        _ => Err(integrity_error()),
    }
}

fn decode_identity(value: &JsonValue) -> Result<IdentitySnapshot, WeftonError> {
    match value {
        JsonValue::Object(fields) => Ok(IdentitySnapshot {
            identity: get_string(fields, "identity")?,
            runtime: get_opt_string(fields, "runtime")?,
            vendor: get_opt_string(fields, "vendor")?,
            effort: get_opt_string(fields, "effort")?,
            reason: get_opt_string(fields, "reason")?,
            admitted_choice_id: get_opt_string(fields, "admitted_choice_id")?,
        }),
        _ => Err(integrity_error()),
    }
}

pub(crate) fn decode_finding(value: &JsonValue) -> Result<Finding, WeftonError> {
    match value {
        JsonValue::Object(fields) => {
            let dimension = match required_field(fields, "dimension")? {
                JsonValue::Null => None,
                JsonValue::String(text) => {
                    use wefton_review_rules::review_window::ReviewDimension as Dim;
                    Some(parse_wire!(
                        text.as_str(),
                        "design" => Dim::Design,
                        "functionality" => Dim::Functionality,
                        "complexity" => Dim::Complexity,
                        "tests" => Dim::Tests,
                        "naming" => Dim::Naming,
                        "comments" => Dim::Comments,
                        "style" => Dim::Style,
                        "documentation" => Dim::Documentation,
                        "security" => Dim::Security,
                    ))
                }
                _ => return Err(integrity_error()),
            };
            Ok(Finding {
                id: get_string(fields, "id")?,
                text: get_string(fields, "text")?,
                evidence_ref: get_string(fields, "evidence_ref")?,
                dimension,
                severity: get_string(fields, "severity")?,
                root_cause_class: get_string(fields, "root_cause_class")?,
                fault: parse_wire!(
                    get_string(fields, "fault")?.as_str(),
                    "brief" => FindingFault::Brief,
                    "engineer" => FindingFault::Worker,
                    "worker" => FindingFault::Worker,
                    "both" => FindingFault::Both,
                    "none" => FindingFault::None,
                    "unknown" => FindingFault::Unknown,
                ),
                diagnosis: parse_wire!(
                    get_string(fields, "diagnosis")?.as_str(),
                    "reported" => Diagnosis::Reported,
                    "confirmed" => Diagnosis::Confirmed,
                    "UNCONFIRMED" => Diagnosis::Unconfirmed,
                ),
                actor: get_string(fields, "actor")?,
                quote: get_string(fields, "quote")?,
                location: get_string(fields, "location")?,
                rule_id: get_string(fields, "rule_id")?,
                acceptance: match fields.get("acceptance") {
                    Some(JsonValue::Bool(v)) => *v,
                    None => false,
                    _ => return Err(integrity_error()),
                },
                provenance: match fields.get("provenance") {
                    None => Vec::new(),
                    Some(JsonValue::Array(items)) => items
                        .iter()
                        .map(|item| match item {
                            JsonValue::Object(fields) => Ok((
                                get_string(fields, "file")?,
                                get_string(fields, "lines")?,
                                get_string(fields, "sha")?,
                            )),
                            _ => Err(integrity_error()),
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(integrity_error()),
                },
            })
        }
        _ => Err(integrity_error()),
    }
}

pub fn decode_ledger_event(stored: &StoredRecord) -> Result<LedgerEvent, WeftonError> {
    let fields = &stored.fields;
    let finding_values = match required_field(fields, "findings")? {
        JsonValue::Array(values) => values,
        _ => return Err(integrity_error()),
    };
    let findings = finding_values
        .iter()
        .map(decode_finding)
        .collect::<Result<Vec<Finding>, WeftonError>>()?;
    let finding_count = get_opt_u64(fields, "finding_count")?.unwrap_or(0);
    let finding_count = u32::try_from(finding_count).map_err(|_| integrity_error())?;
    let round = get_opt_u64(fields, "round")?.unwrap_or(0);
    let round = u32::try_from(round).map_err(|_| integrity_error())?;
    let verdict = parse_wire!(
        get_string(fields, "verdict")?.as_str(),
        "PASS" => wefton_review_rules::review_directives::Verdict::Pass,
        "FAIL" => wefton_review_rules::review_directives::Verdict::Fail,
    );
    Ok(LedgerEvent {
        event_id: get_string(fields, "event_id")?,
        event_type: get_string(fields, "event_type")?,
        date: decode_date(required_field(fields, "date")?)?,
        project_id: get_string(fields, "project_id")?,
        batch: get_opt_string(fields, "batch")?,
        task_id: get_opt_string(fields, "task_id")?,
        request_id: get_opt_string(fields, "request_id")?,
        review_id: get_string(fields, "review_id")?,
        report_revision: get_opt_u64(fields, "report_revision")?,
        artifact_id: get_string(fields, "artifact_id")?,
        loop_id: get_opt_string(fields, "loop_id")?,
        loop_kind: get_opt_string(fields, "loop_kind")?,
        round,
        purpose: parse_wire!(
            get_string(fields, "purpose")?.as_str(),
            "production" => ReviewPurpose::Production,
            "evaluation" => ReviewPurpose::Evaluation,
            "optimization_review" => ReviewPurpose::OptimizationReview,
            "historical" => ReviewPurpose::Historical,
        ),
        author: decode_identity(required_field(fields, "author")?)?,
        reviewer: decode_identity(required_field(fields, "reviewer")?)?,
        outcome_fields: outcome::read(fields, &verdict),
        verdict,
        findings,
        finding_count,
        brief_had_acceptance_tests: parse_wire!(
            get_string(fields, "brief_had_acceptance_tests")?.as_str(),
            "yes" => AcceptanceTests::Yes,
            "partial" => AcceptanceTests::Partial,
            "no" => AcceptanceTests::No,
            "unknown" => AcceptanceTests::Unknown,
        ),
        diff_lines: get_opt_u64(fields, "diff_lines")?,
        diff_lines_reason: get_opt_string(fields, "diff_lines_reason")?,
        touched_file_count: get_opt_u64(fields, "touched_file_count")?,
        snapshot_file_count: get_opt_u64(fields, "snapshot_file_count")?,
        oversized: match required_field(fields, "oversized")? {
            JsonValue::Bool(value) => *value,
            _ => return Err(integrity_error()),
        },
        grader: parse_wire!(
            get_string(fields, "grader")?.as_str(),
            "code" => Grader::Code,
            "human" => Grader::Human,
            "model" => Grader::Model,
        ),
        transcript_refs: decode_strings(required_field(fields, "transcript_refs")?)?,
        evidence_refs: decode_strings(required_field(fields, "evidence_refs")?)?,
        root_cause_classes: decode_strings(required_field(fields, "root_cause_classes")?)?,
        fault: parse_wire!(
            get_string(fields, "fault")?.as_str(),
            "brief" => FindingFault::Brief,
            "engineer" => FindingFault::Worker,
            "worker" => FindingFault::Worker,
            "both" => FindingFault::Both,
            "none" => FindingFault::None,
            "unknown" => FindingFault::Unknown,
        ),
        audit_of: get_opt_string(fields, "audit_of")?,
        author_alias: match fields.get("author_alias") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => return Err(integrity_error()),
        },
    })
}

#[cfg(test)]
mod worker_fault_tests {
    use super::*;

    #[test]
    fn old_engineer_fault_reads_and_worker_fault_writes() {
        let finding = Finding {
            id: "f".into(),
            text: "t".into(),
            evidence_ref: "e".into(),
            dimension: None,
            severity: "s".into(),
            root_cause_class: "r".into(),
            fault: FindingFault::Worker,
            diagnosis: Diagnosis::Reported,
            actor: "a".into(),
            quote: "q".into(),
            location: "l".into(),
            rule_id: "r".into(),
            acceptance: false,
            provenance: Vec::new(),
        };
        let mut encoded = encode_finding(&finding);
        let JsonValue::Object(ref mut fields) = encoded else {
            panic!("object")
        };
        assert_eq!(
            fields.get("fault"),
            Some(&JsonValue::String("worker".into()))
        );
        fields.insert("fault".into(), JsonValue::String("engineer".into()));
        assert_eq!(
            decode_finding(&encoded).unwrap().fault,
            FindingFault::Worker
        );
    }
}
