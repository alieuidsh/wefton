struct FakeAudit {
    records: Mutex<Vec<wefton_state_ports::audit::AuditRecord>>,
    fail_append: AtomicBool,
    attempts: AtomicU64,
}

impl wefton_state_ports::audit::AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Err(fake_error(ErrorCode::IoError, "audit port is not staged"))
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Err(fake_error(ErrorCode::IoError, "audit port is not staged"))
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_append.load(Ordering::SeqCst) {
            return Err(fake_error(ErrorCode::IoError, "fake audit append failed"));
        }
        let JsonValue::Object(fields) =
            wefton_state_ports::audit::sanitized_audit_event_value(event)
        else {
            return Err(fake_error(
                ErrorCode::InvalidInput,
                "fake audit event invalid",
            ));
        };
        let text = |key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => Ok(value.clone()),
            _ => Err(fake_error(
                ErrorCode::InvalidInput,
                "fake audit field invalid",
            )),
        };
        let mut records = self.records.lock().expect("fake audit lock");
        let record = wefton_state_ports::audit::AuditRecord {
            seq: records.len() as u64 + 1,
            ts: SystemTime::UNIX_EPOCH,
            actor: text("actor")?,
            action: text("action")?,
            scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
            correlation_id: fields
                .get("correlationId")
                .cloned()
                .unwrap_or(JsonValue::Null),
            data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        };
        records.push(record.clone());
        Ok(record)
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Err(fake_error(ErrorCode::IoError, "audit port is not staged"))
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(fake_error(ErrorCode::IoError, "audit port is not staged"))
    }
}
