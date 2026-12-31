use super::{AuditLog, audit_segments, check_layout, lock};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::audit::{AuditBreakReason, AuditVerification, AuditVerifyOptions};

pub(super) fn verify(
    log: &AuditLog,
    options: &AuditVerifyOptions,
    on_read: &mut dyn FnMut(u64),
) -> Result<AuditVerification, WeftonError> {
    let _guard = lock(log)?;
    check_layout(log)?;
    let manifest = audit_segments::load(log)?;
    let mut seq = manifest.seq;
    let mut hash = manifest.hash;
    let mut files = Vec::new();
    if options.active_only {
        if let Some(last) = manifest.segments.last() {
            seq = last.last;
            hash = last.hash.clone();
        }
    } else {
        for segment in &manifest.segments {
            files.push((
                audit_segments::segment_dir(log)?.join(&segment.name),
                Some(segment),
            ));
        }
    }
    files.push((log._options.file.clone(), None));
    let start = seq;
    for (path, segment) in files {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && segment.is_none() => {
                Vec::new()
            }
            Err(_) => {
                return Ok(failure(
                    seq + 1,
                    path,
                    AuditBreakReason::MissingSegment,
                    seq - start,
                ));
            }
        };
        on_read(bytes.len() as u64);
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let before = seq;
            if audit_segments::scan(line, &mut seq, &mut hash, &mut Vec::new()).is_err() {
                return Ok(failure(
                    before + 1,
                    path,
                    AuditBreakReason::AuditLinkMismatch,
                    before - start,
                ));
            }
        }
        if let Some(segment) = segment
            && (bytes.len() as u64 != segment.bytes || seq != segment.last || hash != segment.hash)
        {
            return Ok(failure(
                segment.first,
                path,
                AuditBreakReason::AuditLinkMismatch,
                seq - start,
            ));
        }
    }
    Ok(AuditVerification {
        ok: true,
        count: seq - start,
        broken_at: None,
        file: None,
        seq: None,
        reason: None,
    })
}
fn failure(
    seq: u64,
    file: std::path::PathBuf,
    reason: AuditBreakReason,
    count: u64,
) -> AuditVerification {
    AuditVerification {
        ok: false,
        count,
        broken_at: Some(seq),
        file: Some(file),
        seq: Some(seq),
        reason: Some(reason),
    }
}
