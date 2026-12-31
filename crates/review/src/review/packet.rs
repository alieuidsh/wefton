use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary};
use wefton_state_ports::store::object_lease::ObjectLeasePort;
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

const SOURCES: &str = "review_sources";
const TASKS: &str = "tasks";
const SNAPSHOTS: &str = "review_snapshots";
const PACKETS: &str = "review_packets";
const MAX_ACQUIRE_ATTEMPTS: u32 = 3;
const PAYLOAD_MODE: u32 = 0o400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketKind {
    DispatchedTask,
    AdhocReview,
    ExistingTaskLegacy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbsenceReason {
    AdhocNoDispatch,
    NoGitOrPreCapture,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstraintsSource {
    LegacyConstraintsFiling,
    RequestTimeFiling,
    CanonicalAbsence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketUnavailableReason {
    Missing,
    Changed,
    Mismatch,
    Secret,
    Deadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketInput {
    DispatchedTask {
        task_id: String,
        request_id: String,
        report_revision: u64,
        artifact_id: String,
        review_id: String,
        round: u32,
        base_commit: String,
        brief_ref: String,
        constraints_ref: String,
        report_ref: String,
        prior_finding_refs: Vec<String>,
        fix_scope_ref: Option<String>,
    },
    AdhocReview {
        invocation_id: String,
        review_id: String,
        round: u32,
        subject_ref: String,
        constraints_ref: String,
    },
    ExistingTaskLegacy {
        task_id: String,
        request_id: Option<String>,
        report_revision: u64,
        artifact_id: Option<String>,
        review_id: String,
        round: u32,
        report_ref: String,
        constraints_ref: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketSourceSpan {
    pub part: String,
    pub source_ref: String,
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketRecord {
    pub kind: crate::review::packet::PacketKind,
    pub task_id: Option<String>,
    pub request_id: Option<String>,
    pub report_revision: Option<u64>,
    pub artifact_id: Option<String>,
    pub review_id: String,
    pub round: u32,
    pub invocation_id: Option<String>,
    pub base_commit: Option<String>,
    pub absence_reason: Option<crate::review::packet::AbsenceReason>,
    pub brief_source: Option<String>,
    pub constraints_source: Option<crate::review::packet::ConstraintsSource>,
    pub constraints_absence_reason: Option<String>,
    pub historical_constraints_captured: Option<bool>,
    pub constraints_filed_at: Option<std::time::SystemTime>,
    pub part_hashes: std::collections::BTreeMap<String, String>,
    pub source_spans: Vec<crate::review::packet::PacketSourceSpan>,
    pub fix_scope_ref: Option<String>,
    pub prior_finding_refs: Vec<String>,
    pub returned_patch_ref: Option<String>,
    pub patch_decisions: Vec<crate::review_record::PatchDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketRef {
    pub path: std::path::PathBuf,
    pub reference_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketUnavailable {
    pub reason: crate::review::packet::PacketUnavailableReason,
    pub opaque_part: String,
}

pub fn publish(
    input: &crate::review::packet::PacketInput,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
    state: &dyn wefton_state_ports::store::StatePorts,
    lease: &dyn ObjectLeasePort,
) -> Result<crate::review::packet::PacketRef, wefton_foundation::core_error::WeftonError> {
    if deadline.remaining_ms == 0 {
        return Err(unavailable(PacketUnavailableReason::Deadline, "build"));
    }
    let (review_id, round) = match input {
        PacketInput::DispatchedTask {
            review_id, round, ..
        }
        | PacketInput::AdhocReview {
            review_id, round, ..
        }
        | PacketInput::ExistingTaskLegacy {
            review_id, round, ..
        } => (review_id, *round),
    };
    let record_id = format!("{review_id}-{round}");
    let dir_name = format!("packet-{record_id}");
    if review_id.is_empty() || review_id.contains(['/', '\\', '\0']) || review_id == ".." {
        return Err(plain_error(
            ErrorCode::InvalidInput,
            "review id is not a safe packet name",
        ));
    }
    let mut draft = match input {
        PacketInput::DispatchedTask { .. } => draft_dispatched(state, input)?,
        PacketInput::AdhocReview { .. } => draft_adhoc(state, input)?,
        PacketInput::ExistingTaskLegacy { .. } => draft_legacy(state, input)?,
    };
    for (part, bytes) in [
        ("brief.md", &draft.brief),
        ("worker-report.md", &draft.report),
        ("constraints.md", &draft.constraints),
    ] {
        if has_secret(bytes) {
            return Err(unavailable(PacketUnavailableReason::Secret, part));
        }
    }
    let diff = seal_diff(state, review_id, &draft.header)?;
    let payloads = [
        draft.brief.clone(),
        draft.report.clone(),
        diff,
        draft.constraints.clone(),
    ];
    for (name, bytes) in packet_payload_files().into_iter().zip(payloads.iter()) {
        draft.record.part_hashes.insert(name, sha_hex(bytes));
    }
    let boundary = open_boundary(state, &draft.root, "brief.md")?;
    let live = Path::new(&dir_name);
    if boundary.stat(live)?.is_some() {
        let message = "packet already published for this review round";
        return Err(plain_error(ErrorCode::Conflict, message));
    }

    let guard = lease.take(&packet_lease_object_id(&record_id))?;
    // Another publisher may have finished while this one waited for the lease.
    if boundary.stat(live)?.is_some() {
        guard.release()?;
        boundary.close()?;
        let message = "packet already published for this review round";
        return Err(plain_error(ErrorCode::Conflict, message));
    }
    let staged = unique_staged_name(&*boundary, &record_id)?;
    let outcome = publish_staged(
        state,
        &*boundary,
        &staged,
        live,
        &record_id,
        &payloads,
        &draft.record,
    );
    match outcome {
        Ok(()) => {
            guard.release()?;
            boundary.close()?;
            Ok(PacketRef {
                path: draft.root.join(live),
                reference_ids: vec![record_id],
            })
        }
        Err(failure) => {
            // Staged is always this call's (unique name); live is only
            // removed when this call put it there. A loser that finds live
            // already present leaves the winner's dir alone.
            let _ = boundary.remove_tree(&staged);
            if failure.live_is_ours {
                let _ = boundary.remove_tree(live);
            }
            let _ = guard.release();
            let _ = boundary.close();
            Err(failure.error)
        }
    }
}

/// A failed staged publish, plus whether `live` is this call's to clean.
struct PublishFailure {
    error: WeftonError,
    live_is_ours: bool,
}

fn publish_failed(error: WeftonError, live_is_ours: bool) -> PublishFailure {
    PublishFailure {
        error,
        live_is_ours,
    }
}

fn publish_staged(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    staged: &Path,
    live: &Path,
    record_id: &str,
    payloads: &[Vec<u8>; 4],
    record: &PacketRecord,
) -> Result<(), PublishFailure> {
    let _created = boundary
        .create_directory(staged)
        .map_err(|error| publish_failed(error, false))?;
    write_payloads_staged(boundary, staged, payloads)
        .map_err(|error| publish_failed(error, false))?;

    let identity = boundary
        .stat(staged)
        .map_err(|error| publish_failed(error, false))?
        .ok_or_else(|| publish_failed(missing("brief.md"), false))?;
    let mut owned = boundary
        .acquire_owned(staged, &identity, "packet-publish")
        .map_err(|error| publish_failed(error, false))?;
    // When live already exists (another publisher won after our
    // recheck), this create fails and live is provably not ours.
    let mut destination = match boundary.create_directory(live) {
        Ok(destination) => destination,
        Err(error) => return Err(publish_failed(error, false)),
    };
    if let Err(error) = owned.rename(destination.as_mut()) {
        let _ = destination.remove();
        // Our empty live dir is already gone; anything now at live arrived
        // after us and is not ours.
        return Err(publish_failed(error, false));
    }
    // The rename moved staged onto live, so from here on live is ours.
    let staged_left = boundary
        .stat(staged)
        .map_err(|error| publish_failed(error, true))?;
    let live_missing = boundary
        .stat(live)
        .map_err(|error| publish_failed(error, true))?;
    if staged_left.is_some() || live_missing.is_none() {
        return Err(publish_failed(
            plain_error(ErrorCode::IoError, "packet staged move did not verify"),
            true,
        ));
    }
    state
        .store()
        .insert(
            PACKETS,
            &InsertRecord {
                id: record_id.to_string(),
                fields: record_fields(record),
            },
        )
        .map(|_| ())
        .map_err(|error| publish_failed(error, true))
}

fn write_payloads_staged(
    boundary: &dyn FilesystemBoundary,
    staged: &Path,
    payloads: &[Vec<u8>; 4],
) -> Result<(), WeftonError> {
    for (name, bytes) in packet_payload_files().iter().zip(payloads.iter()) {
        boundary.create_file(&staged.join(name), bytes, PAYLOAD_MODE)?;
    }
    Ok(())
}

pub fn packet_lease_object_id(record_id: &str) -> String {
    let bytes = record_id.as_bytes();
    let safe = !bytes.is_empty()
        && bytes.len() <= 200
        && record_id != "."
        && record_id != ".."
        && bytes.iter().all(|byte| {
            matches!(
                byte,
                b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.'
            )
        });
    if safe {
        record_id.to_string()
    } else {
        format!("pkt-{}", sha_hex(record_id.as_bytes()))
    }
}

static STAGE_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique_staged_name(
    boundary: &dyn FilesystemBoundary,
    record_id: &str,
) -> Result<PathBuf, WeftonError> {
    for _ in 0..32 {
        let count = STAGE_NONCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let staged = PathBuf::from(format!("packet-{record_id}.staged-{count}"));
        if boundary.stat(&staged)?.is_none() {
            return Ok(staged);
        }
    }
    Err(plain_error(
        ErrorCode::IoError,
        "packet staged name unavailable",
    ))
}

pub fn packet_dir_record_id(name: &str) -> Option<String> {
    let id = name.strip_prefix("packet-")?;
    if id.is_empty() || id.contains(".staged-") || !valid_packet_id(id) {
        return None;
    }
    Some(id.to_string())
}

pub fn staged_dir_record_id(name: &str) -> Option<String> {
    let rest = name.strip_prefix("packet-")?;
    let (id, nonce) = rest.split_once(".staged-")?;
    if id.is_empty() || nonce.is_empty() || !valid_packet_id(id) {
        return None;
    }
    Some(id.to_string())
}

fn valid_packet_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
        && Path::new(id)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub fn packet_payload_files() -> Vec<String> {
    vec![
        "brief.md".to_string(),
        "worker-report.md".to_string(),
        "diff".to_string(),
        "constraints.md".to_string(),
    ]
}

pub fn no_worker_report_payload() -> Vec<u8> {
    b"NO_WORKER_REPORT: adhoc_review\n".to_vec()
}

pub fn no_historical_constraints_payload() -> Vec<u8> {
    b"NO_HISTORICAL_CONSTRAINTS_CAPTURED: existing_task_legacy\n".to_vec()
}

pub fn packet_build_deadline_ms() -> u64 {
    60_000
}

struct Draft {
    record: PacketRecord,
    brief: Vec<u8>,
    report: Vec<u8>,
    constraints: Vec<u8>,
    header: String,
    root: PathBuf,
}

fn plain_error(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(code, message, &BTreeMap::new(), &held_value_registry())
}

fn unavailable(reason: PacketUnavailableReason, part: &str) -> WeftonError {
    let text = match reason {
        PacketUnavailableReason::Missing => "packet_missing",
        PacketUnavailableReason::Changed => "packet_changed",
        PacketUnavailableReason::Mismatch => "packet_mismatch",
        PacketUnavailableReason::Secret => "packet_secret",
        PacketUnavailableReason::Deadline => "packet_deadline",
    };
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(text.to_string()));
    details.insert("part".to_string(), JsonValue::String(part.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("Review packet unavailable ({text}, part {part}). No reviewer started."),
        &details,
        &held_value_registry(),
    )
}

fn missing(part: &str) -> WeftonError {
    unavailable(PacketUnavailableReason::Missing, part)
}

fn lost(err: WeftonError, part: &str) -> WeftonError {
    if matches!(err.code, ErrorCode::NotFound) {
        missing(part)
    } else {
        err
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn has_secret(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    scrub_secrets(&text, &held_value_registry()) != text
}

fn text_field<'a>(rec: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match rec.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn number_field(rec: &StoredRecord, key: &str) -> Option<u64> {
    match rec.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn open_boundary(
    state: &dyn StatePorts,
    dir: &Path,
    part: &str,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let fs = state.filesystem();
    let pin = fs.checked_path(dir, false).map_err(|e| lost(e, part))?;
    let identity = pin.identity().ok_or_else(|| missing(part))?;
    let request = AcquisitionRequest {
        registered_source: dir.to_path_buf(),
        authorized_identity: identity,
    };
    let boundary = fs.acquire(&request).map_err(|e| lost(e, part))?;
    pin.close()?;
    Ok(boundary)
}

fn read_once(
    state: &dyn StatePorts,
    path: &Path,
    part: &str,
) -> Result<Option<Vec<u8>>, WeftonError> {
    let dir = path.parent().ok_or_else(|| missing(part))?;
    let name = Path::new(path.file_name().ok_or_else(|| missing(part))?);
    let boundary = open_boundary(state, dir, part)?;
    let before = boundary.stat(name).map_err(|e| lost(e, part))?;
    let before = before.ok_or_else(|| missing(part))?;
    let bytes = boundary.read(name).map_err(|e| lost(e, part))?;
    let after = boundary.stat(name).map_err(|e| lost(e, part))?;
    boundary.close()?;
    Ok((after.as_ref() == Some(&before)).then_some(bytes))
}

fn fetch_path(
    state: &dyn StatePorts,
    part: &str,
    path: &str,
    sha: Option<&str>,
) -> Result<Vec<u8>, WeftonError> {
    for _ in 0..MAX_ACQUIRE_ATTEMPTS {
        if let Some(bytes) = read_once(state, Path::new(path), part)? {
            if sha.is_some_and(|want| sha_hex(&bytes) != want) {
                return Err(missing(part));
            }
            return Ok(bytes);
        }
    }
    Err(unavailable(PacketUnavailableReason::Changed, part))
}

fn find_source(state: &dyn StatePorts, part: &str, id: &str) -> Result<StoredRecord, WeftonError> {
    let found = state.store().get(SOURCES, id)?;
    found.ok_or_else(|| missing(part))
}

fn fetch_source(
    state: &dyn StatePorts,
    part: &str,
    rec: &StoredRecord,
) -> Result<Vec<u8>, WeftonError> {
    let path = text_field(rec, "path").ok_or_else(|| missing(part))?;
    fetch_path(state, part, path, text_field(rec, "sha256"))
}

fn load_source(
    state: &dyn StatePorts,
    part: &str,
    id: &str,
) -> Result<(StoredRecord, Vec<u8>), WeftonError> {
    let rec = find_source(state, part, id)?;
    let bytes = fetch_source(state, part, &rec)?;
    Ok((rec, bytes))
}

fn bind_report(
    rec: &StoredRecord,
    task_id: &str,
    request_id: Option<&str>,
    revision: u64,
    artifact_id: Option<&str>,
) -> Result<(), WeftonError> {
    let same = |key: &str, want: Option<&str>| want.is_none_or(|w| text_field(rec, key) == Some(w));
    let bound = text_field(rec, "task_id") == Some(task_id)
        && same("request_id", request_id)
        && number_field(rec, "report_revision") == Some(revision)
        && same("artifact_id", artifact_id);
    let refusal = unavailable(PacketUnavailableReason::Mismatch, "worker-report.md");
    if bound { Ok(()) } else { Err(refusal) }
}

fn root_of(rec: &StoredRecord, part: &str) -> Result<PathBuf, WeftonError> {
    let path = Path::new(text_field(rec, "path").ok_or_else(|| missing(part))?);
    Ok(path.parent().ok_or_else(|| missing(part))?.to_path_buf())
}

fn spans(parts: &[(&str, &str, usize)]) -> Vec<PacketSourceSpan> {
    let span = |&(part, source_ref, len): &(&str, &str, usize)| PacketSourceSpan {
        part: part.to_string(),
        source_ref: source_ref.to_string(),
        start: 0,
        end: len as u64,
    };
    parts.iter().map(span).collect()
}

fn blank_record(kind: PacketKind, review_id: &str, round: u32) -> PacketRecord {
    PacketRecord {
        kind,
        task_id: None,
        request_id: None,
        report_revision: None,
        artifact_id: None,
        review_id: review_id.to_string(),
        round,
        invocation_id: None,
        base_commit: None,
        absence_reason: None,
        brief_source: None,
        constraints_source: None,
        constraints_absence_reason: None,
        historical_constraints_captured: None,
        constraints_filed_at: None,
        part_hashes: BTreeMap::new(),
        source_spans: Vec::new(),
        fix_scope_ref: None,
        prior_finding_refs: Vec::new(),
        returned_patch_ref: None,
        patch_decisions: Vec::new(),
    }
}

fn draft_dispatched(state: &dyn StatePorts, input: &PacketInput) -> Result<Draft, WeftonError> {
    let PacketInput::DispatchedTask {
        task_id,
        request_id,
        report_revision,
        artifact_id,
        review_id,
        round,
        base_commit,
        brief_ref,
        constraints_ref,
        report_ref,
        prior_finding_refs,
        fix_scope_ref,
    } = input
    else {
        return Err(missing("brief.md"));
    };
    let (brief_rec, brief) = load_source(state, "brief.md", brief_ref)?;
    let report_rec = find_source(state, "worker-report.md", report_ref)?;
    let (rev, artifact) = (*report_revision, Some(artifact_id.as_str()));
    bind_report(
        &report_rec,
        task_id,
        Some(request_id.as_str()),
        rev,
        artifact,
    )?;
    let report = fetch_source(state, "worker-report.md", &report_rec)?;
    let (_, constraints) = load_source(state, "constraints.md", constraints_ref)?;
    let mut record = blank_record(PacketKind::DispatchedTask, review_id, *round);
    record.task_id = Some(task_id.clone());
    record.request_id = Some(request_id.clone());
    record.report_revision = Some(rev);
    record.artifact_id = Some(artifact_id.clone());
    record.base_commit = Some(base_commit.clone());
    record.fix_scope_ref = fix_scope_ref.clone();
    record.prior_finding_refs = prior_finding_refs.clone();
    record.source_spans = spans(&[
        ("brief.md", brief_ref.as_str(), brief.len()),
        ("worker-report.md", report_ref.as_str(), report.len()),
        (
            "constraints.md",
            constraints_ref.as_str(),
            constraints.len(),
        ),
    ]);
    Ok(Draft {
        record,
        brief,
        report,
        constraints,
        header: format!("SNAPSHOT base_commit={base_commit}"),
        root: root_of(&brief_rec, "brief.md")?,
    })
}

fn draft_adhoc(state: &dyn StatePorts, input: &PacketInput) -> Result<Draft, WeftonError> {
    let PacketInput::AdhocReview {
        invocation_id,
        review_id,
        round,
        subject_ref,
        constraints_ref,
    } = input
    else {
        return Err(missing("brief.md"));
    };
    let (subject_rec, brief) = load_source(state, "brief.md", subject_ref)?;
    let mut record = blank_record(PacketKind::AdhocReview, review_id, *round);
    record.invocation_id = Some(invocation_id.clone());
    record.absence_reason = Some(AbsenceReason::AdhocNoDispatch);
    record.source_spans = spans(&[("brief.md", subject_ref.as_str(), brief.len())]);
    let mut constraints = Vec::new();
    if !constraints_ref.is_empty() {
        constraints = load_source(state, "constraints.md", constraints_ref)?.1;
        let more = spans(&[(
            "constraints.md",
            constraints_ref.as_str(),
            constraints.len(),
        )]);
        record.source_spans.extend(more);
    }
    Ok(Draft {
        record,
        brief,
        report: no_worker_report_payload(),
        constraints,
        header: "SNAPSHOT_NO_BASE absence_reason=adhoc_no_dispatch".to_string(),
        root: root_of(&subject_rec, "brief.md")?,
    })
}

fn draft_legacy(state: &dyn StatePorts, input: &PacketInput) -> Result<Draft, WeftonError> {
    let PacketInput::ExistingTaskLegacy {
        task_id,
        request_id,
        report_revision,
        artifact_id,
        review_id,
        round,
        report_ref,
        constraints_ref,
    } = input
    else {
        return Err(missing("brief.md"));
    };
    let task = state.store().get(TASKS, task_id)?;
    let task = task.ok_or_else(|| missing("brief.md"))?;
    let brief = text_field(&task, "brief").ok_or_else(|| missing("brief.md"))?;
    let brief = brief.as_bytes().to_vec();
    let report_rec = find_source(state, "worker-report.md", report_ref)?;
    let (rid, aid) = (request_id.as_deref(), artifact_id.as_deref());
    bind_report(&report_rec, task_id, rid, *report_revision, aid)?;
    let report = fetch_source(state, "worker-report.md", &report_rec)?;
    let mut record = blank_record(PacketKind::ExistingTaskLegacy, review_id, *round);
    record.task_id = Some(task_id.clone());
    record.request_id = request_id.clone();
    record.report_revision = Some(*report_revision);
    record.artifact_id = artifact_id.clone();
    record.absence_reason = Some(AbsenceReason::NoGitOrPreCapture);
    record.brief_source = Some("legacy_task_filing".to_string());
    let task_ref = format!("{TASKS}/{task_id}");
    let referenced = [
        "constraints_artifact_id",
        "constraints_sha256",
        "constraints_filing_ref",
    ]
    .iter()
    .any(|key| text_field(&task, key).is_some());
    let stored = text_field(&task, "constraints_path");
    let (constraints, constraints_origin) = if let Some(path) = stored {
        let sha = text_field(&task, "constraints_sha256");
        let bytes = fetch_path(state, "constraints.md", path, sha)?;
        record.constraints_source = Some(ConstraintsSource::LegacyConstraintsFiling);
        (bytes, Some(format!("{task_ref}#constraints")))
    } else if referenced {
        return Err(missing("constraints.md"));
    } else if let Some(filed) = constraints_ref {
        let (rec, bytes) = load_source(state, "constraints.md", filed)?;
        let at_ms = number_field(&rec, "filed_at_ms").ok_or_else(|| missing("constraints.md"))?;
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(at_ms);
        record.constraints_source = Some(ConstraintsSource::RequestTimeFiling);
        record.constraints_filed_at = Some(at);
        (bytes, Some(filed.clone()))
    } else {
        record.constraints_source = Some(ConstraintsSource::CanonicalAbsence);
        record.constraints_absence_reason = Some("no_historical_constraints_captured".to_string());
        record.historical_constraints_captured = Some(false);
        (no_historical_constraints_payload(), None)
    };
    record.source_spans = spans(&[
        ("brief.md", task_ref.as_str(), brief.len()),
        ("worker-report.md", report_ref.as_str(), report.len()),
    ]);
    if let Some(source_ref) = constraints_origin {
        let more = spans(&[("constraints.md", source_ref.as_str(), constraints.len())]);
        record.source_spans.extend(more);
    }
    Ok(Draft {
        record,
        brief,
        report,
        constraints,
        header: "SNAPSHOT_NO_BASE absence_reason=no_git_or_pre_capture".to_string(),
        root: root_of(&report_rec, "worker-report.md")?,
    })
}

fn seal_diff(state: &dyn StatePorts, id: &str, header: &str) -> Result<Vec<u8>, WeftonError> {
    let rec = state.store().get(SNAPSHOTS, id)?;
    let rec = rec.ok_or_else(|| missing("diff"))?;
    let root = text_field(&rec, "root").ok_or_else(|| missing("diff"))?;
    let Some(JsonValue::Array(items)) = rec.fields.get("entries") else {
        return Err(missing("diff"));
    };
    let mut lines: Vec<(&str, String)> = Vec::new();
    for item in items {
        let JsonValue::Object(entry) = item else {
            return Err(missing("diff"));
        };
        let (Some(JsonValue::String(rel)), Some(JsonValue::String(mode))) =
            (entry.get("path"), entry.get("mode"))
        else {
            return Err(missing("diff"));
        };
        let normal = |c: Component| matches!(c, Component::Normal(_));
        if !Path::new(rel).components().all(normal) {
            return Err(plain_error(
                ErrorCode::Forbidden,
                "sealed path escapes its root",
            ));
        }
        let full = Path::new(root).join(rel);
        let bytes = fetch_path(state, "diff", &full.to_string_lossy(), None)?;
        if has_secret(&bytes) {
            return Err(unavailable(PacketUnavailableReason::Secret, "diff"));
        }
        let hash = sha_hex(&bytes);
        lines.push((
            rel.as_str(),
            format!("{rel}\t{mode}\t{hash}\t{}\n", bytes.len()),
        ));
    }
    lines.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let body: String = lines.into_iter().map(|(_, line)| line).collect();
    Ok(format!("{header}\n{body}").into_bytes())
}

fn record_fields(r: &PacketRecord) -> BTreeMap<String, JsonValue> {
    let text = |t: &str| JsonValue::String(t.to_string());
    let opt = |t: &Option<String>| t.as_deref().map_or(JsonValue::Null, text);
    let unsigned = |n: u64| JsonValue::Number(JsonNumber::Unsigned(n));
    let kind = match r.kind {
        PacketKind::DispatchedTask => "dispatched_task",
        PacketKind::AdhocReview => "adhoc_review",
        PacketKind::ExistingTaskLegacy => "existing_task_legacy",
    };
    let absence = r.absence_reason.as_ref().map(|a| match a {
        AbsenceReason::AdhocNoDispatch => "adhoc_no_dispatch".to_string(),
        AbsenceReason::NoGitOrPreCapture => "no_git_or_pre_capture".to_string(),
    });
    let source = r.constraints_source.as_ref().map(|s| match s {
        ConstraintsSource::LegacyConstraintsFiling => "legacy_constraints_filing".to_string(),
        ConstraintsSource::RequestTimeFiling => "request_time_filing".to_string(),
        ConstraintsSource::CanonicalAbsence => "canonical_absence".to_string(),
    });
    let filed_ms = r.constraints_filed_at.and_then(|at| {
        let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
        u64::try_from(since.as_millis()).ok()
    });
    let span = |s: &PacketSourceSpan| {
        JsonValue::Object(BTreeMap::from([
            ("part".to_string(), text(&s.part)),
            ("source_ref".to_string(), text(&s.source_ref)),
            ("start".to_string(), unsigned(s.start)),
            ("end".to_string(), unsigned(s.end)),
        ]))
    };
    let hashes = r.part_hashes.iter().map(|(k, v)| (k.clone(), text(v)));
    let refs = r.prior_finding_refs.iter().map(|t| text(t));
    let fields = [
        ("kind", text(kind)),
        ("task_id", opt(&r.task_id)),
        ("request_id", opt(&r.request_id)),
        (
            "report_revision",
            r.report_revision.map_or(JsonValue::Null, unsigned),
        ),
        ("artifact_id", opt(&r.artifact_id)),
        ("review_id", text(&r.review_id)),
        ("round", unsigned(u64::from(r.round))),
        ("invocation_id", opt(&r.invocation_id)),
        ("base_commit", opt(&r.base_commit)),
        ("absence_reason", opt(&absence)),
        ("brief_source", opt(&r.brief_source)),
        ("constraints_source", opt(&source)),
        (
            "constraints_absence_reason",
            opt(&r.constraints_absence_reason),
        ),
        (
            "historical_constraints_captured",
            r.historical_constraints_captured
                .map_or(JsonValue::Null, JsonValue::Bool),
        ),
        (
            "constraints_filed_at_ms",
            filed_ms.map_or(JsonValue::Null, unsigned),
        ),
        ("part_hashes", JsonValue::Object(hashes.collect())),
        (
            "source_spans",
            JsonValue::Array(r.source_spans.iter().map(span).collect()),
        ),
        ("fix_scope_ref", opt(&r.fix_scope_ref)),
        ("prior_finding_refs", JsonValue::Array(refs.collect())),
    ];
    fields
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}
