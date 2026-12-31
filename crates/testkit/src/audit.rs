use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub struct FakeAudit {
    records: Mutex<Vec<AuditRecord>>,
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
}

impl FakeAudit {
    pub fn new() -> Self {
        FakeAudit {
            records: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
        }
    }

    pub fn seed_record(&self, record: AuditRecord) {
        self.records.lock().expect("fake audit").push(record);
    }

    pub fn records(&self) -> Vec<AuditRecord> {
        self.records.lock().expect("fake audit").clone()
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake audit") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake audit") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake audit"))
    }

    fn note(&self, line: String) {
        self.seen.lock().expect("fake audit").push(line);
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake audit").clone()
    }
}

impl Default for FakeAudit {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.note(format!("AuditPort::read_tail:{limit}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(Vec::new())
    }

    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.note(format!("AuditPort::read_since:{after_seq}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(self
            .records
            .lock()
            .expect("fake audit")
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect())
    }

    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        self.note("AuditPort::append".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("audit append"))
    }

    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        self.note("AuditPort::verify".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("audit verify"))
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        self.note("AuditPort::archive".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("audit archive"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(seq: u64) -> AuditRecord {
        AuditRecord {
            seq,
            ts: std::time::UNIX_EPOCH,
            actor: "a".to_string(),
            action: "act".to_string(),
            scope: wefton_foundation::core_error::JsonValue::Null,
            correlation_id: wefton_foundation::core_error::JsonValue::Null,
            data: wefton_foundation::core_error::JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        }
    }

    #[test]
    fn read_paths_match_hand_fakes() {
        let audit = FakeAudit::new();
        audit.seed_record(record(1));
        audit.seed_record(record(3));
        let mut on_read = |_: u64| {};
        assert!(audit.read_tail(10, &mut on_read).unwrap().is_empty());
        let since: Vec<u64> = audit
            .read_since(1, &mut on_read)
            .unwrap()
            .into_iter()
            .map(|record| record.seq)
            .collect();
        assert_eq!(since, vec![3]);
        assert!(
            audit
                .append(
                    &wefton_state_ports::audit::sanitize_audit_event(
                        "a",
                        "act",
                        &wefton_foundation::core_error::JsonValue::Null,
                        &wefton_foundation::core_error::JsonValue::Null,
                        &wefton_foundation::core_error::JsonValue::Null,
                        &wefton_foundation::redact::held_value_registry(),
                    )
                    .unwrap(),
                    &mut on_read,
                )
                .is_err()
        );
        assert_eq!(
            audit.take_seen(),
            vec![
                "AuditPort::read_tail:10",
                "AuditPort::read_since:1",
                "AuditPort::append"
            ]
        );
    }
}
