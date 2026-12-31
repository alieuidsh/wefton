impl HostProbeResult {
    fn refused(runtime: &str, reason: &str, field: Option<&str>) -> Self {
        Self {
            runtime: runtime.to_owned(),
            reason: Some(reason.to_owned()),
            field: field.map(str::to_owned),
            ..Default::default()
        }
    }

    /// A refusal of the chosen program. The one for a Windows program names
    /// the file, so the person can tell which one to replace.
    pub(super) fn refused_program(runtime: &str, reason: &str, binary: &Path) -> Self {
        let refused = Self::refused(runtime, reason, Some("binary"));
        if reason != host_pin::WINDOWS {
            return refused;
        }
        refused.with_text(&TextArgs {
            runtime_id: runtime,
            detail: &binary.to_string_lossy(),
            ..Default::default()
        })
    }

    fn with_message(mut self, message: &str) -> Self {
        self.message = Some(message.to_owned());
        self
    }

    fn with_text(mut self, args: &TextArgs<'_>) -> Self {
        if let Some((en, zh)) = self
            .reason
            .as_deref()
            .and_then(|reason| reason_text(reason, args))
        {
            self.message = Some(en);
            self.message_zh = Some(zh);
        }
        self
    }

    fn with_candidate_text(mut self, args: &TextArgs<'_>) -> Self {
        if let Some((en, zh)) = self
            .reason
            .as_deref()
            .and_then(|reason| candidate_reason_text(reason, args))
        {
            self.message = Some(en);
            self.message_zh = Some(zh);
        }
        self
    }

    fn json(&self) -> serde_json::Value {
        let status = match (self.probed, self.reason.as_deref()) {
            (true, _) => "probed",
            (false, Some(NOT_SUPPLIED)) => "not_probed",
            (false, _) => "refused",
        };
        let status = if self.candidate && self.reason.is_none() {
            "candidate"
        } else {
            status
        };
        let mut row = serde_json::json!({ "runtime": self.runtime, "status": status });
        let map = row.as_object_mut().expect("object literal");
        for (key, value) in [
            ("reason", &self.reason),
            ("field", &self.field),
            ("evidenceRef", &self.evidence_ref),
        ] {
            if let Some(value) = value {
                map.insert(key.to_owned(), value.clone().into());
            }
        }
        if let Some(version) = &self.version {
            let text = if self.candidate {
                validated_version(version).to_owned()
            } else {
                version.clone()
            };
            map.insert("version".to_owned(), text.into());
        }
        for (key, value) in [("message", &self.message), ("messageZh", &self.message_zh)] {
            if let Some(value) = value {
                let text = if self.candidate {
                    sanitize_diagnostic(value)
                } else {
                    value.clone()
                };
                map.insert(key.to_owned(), text.into());
            }
        }
        if self.candidate {
            map.insert("candidate".into(), true.into());
            map.insert("admitted".into(), false.into());
            if let Some(protocol) = &self.protocol_id {
                map.insert("protocolId".into(), protocol.clone().into());
            }
            if self.reason.is_none()
                && let Some(digest) = &self.artifact_sha256
            {
                map.insert("artifactSha256".into(), digest.clone().into());
            }
        }
        // Surfaced fetch-time rows carry an admission kind but no list
        // source (nothing was re-verified against a list here); every live
        // probe sets both, so this gate only affects surfaced rows.
        if let Some(admission) = self.admission {
            map.insert("admission".into(), admission.into());
            // A runtime admitted on a person's say-so alone carries the
            // unverified label wherever it is shown.
            let verified = admission != "user_confirmed";
            map.insert("verified".into(), verified.into());
            map.insert(
                "label".into(),
                if verified { "verified" } else { "unverified" }.into(),
            );
            if let serde_json::Value::Object(fields) =
                super::runtime_reporting::label(&self.runtime, admission)
            {
                map.extend(fields);
            }
        }
        if let Some(reason) = self.list_reason {
            map.insert("listReason".into(), reason.into());
        }
        if let Some(source) = self.list_source {
            map.insert("listSource".into(), source.into());
            map.insert("protocolCompatible".into(), self.protocol_compatible.into());
        }
        if self.probed {
            if let Some(hash) = &self.binary_hash {
                map.insert("binaryHash".into(), hash.clone().into());
            }
            map.insert("closureHashes".into(), self.closure_hashes.clone().into());
            map.insert("ready".into(), self.ready.into());
        }
        if !self.protocol_mismatch.is_empty() {
            if self.candidate {
                map.insert(
                    "protocolMismatch".into(),
                    vec!["protocol_mismatch".to_owned()].into(),
                );
            } else {
                let scrubbed: Vec<String> = self
                    .protocol_mismatch
                    .iter()
                    .map(|line| sanitize_diagnostic(line))
                    .collect();
                map.insert("protocolMismatch".into(), scrubbed.into());
            }
        }
        row
    }
}
