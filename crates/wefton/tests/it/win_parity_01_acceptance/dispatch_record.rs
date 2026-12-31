use super::*;
use serde_json::Value;

/// Unlike the read-only probes, record needs an existing, private root.
/// Check the receipt and journal together to catch a no-op handler.
pub(super) fn probe(handlers: &[(&str, OutputHandler)]) -> Probe {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let argv = argv_for("dispatch", "record", data);
    let registry =
        wefton_cli::compose::installed_command_registry(context_for(data), version_stub, handlers)
            .unwrap();
    let registered = registry
        .commands()
        .iter()
        .any(|cmd| cmd.group == "dispatch");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context_for(data),
        version_stub,
        handlers,
        &mut stdout,
        &mut stderr,
    );
    let path = data.join("dispatcher/telemetry.jsonl");
    if !registered {
        assert!(matches!(exit, Ok(ExitCode::UsageError)));
        assert!(!data.join("dispatcher").exists());
        return Probe::Missing("not_registered".into());
    }
    if !matches!(exit, Ok(ExitCode::Success)) {
        return Probe::Missing("record_failed".into());
    }
    let receipt = serde_json::from_slice::<Value>(&stdout).ok();
    let rows = std::fs::read_to_string(path).unwrap_or_default();
    let stored = serde_json::from_str::<Value>(&rows).ok();
    if rows.lines().count() != 1
        || receipt != stored
        || receipt
            .as_ref()
            .is_none_or(|row| row["attempt_id"] != "attempt_parity")
    {
        return Probe::Missing("invalid_receipt".into());
    }
    Probe::Served("record persisted".into())
}

#[test]
fn pmg38_record_parity() {
    assert!(
        !STATE_CLASSIFIED
            .iter()
            .any(|(g, s)| (*g, *s) == ("dispatch", "record"))
    );
    let mut handlers = wefton::installed_command_handlers(ok_owner("backup"), ok_owner("task"));
    let actual = probe(&handlers);
    if cfg!(target_os = "linux") {
        assert!(matches!(actual, Probe::Served(_)));
    } else {
        assert!(matches!(actual,Probe::Missing(reason) if reason=="not_registered"));
    }
    handlers.retain(|(name, _)| *name != "dispatch");
    assert!(matches!(probe(&handlers),Probe::Missing(reason) if reason=="not_registered"));
    handlers.push(("dispatch", |_, _, _| Ok(ExitCode::UsageError)));
    assert!(matches!(probe(&handlers),Probe::Missing(reason) if reason=="record_failed"));
    handlers.last_mut().unwrap().1 = version_stub;
    assert!(matches!(probe(&handlers),Probe::Missing(reason) if reason=="invalid_receipt"));
    handlers.last_mut().unwrap().1 = |argv, ctx, out| {
        assert_eq!(argv[1], "record");
        let dir = ctx.data_dir.join("dispatcher");
        std::fs::create_dir(&dir).unwrap();
        let row = r#"{"attempt_id":"attempt_parity"}"#;
        std::fs::write(dir.join("telemetry.jsonl"), row).unwrap();
        writeln!(out, "{row}").unwrap();
        Ok(ExitCode::Success)
    };
    assert!(
        matches!(probe(&handlers), Probe::Served(_)),
        "a served record must leave the missing set"
    );
    let record_pair = [("dispatch".into(), "record".into())];
    let mut allow = load_allow_text(ALLOW_TEXT).unwrap();
    allow.retain(|row| row.group == "dispatch");
    let findings = |reason: &str| {
        gate_findings(
            &record_pair,
            &BTreeMap::from([("dispatch record".into(), reason.into())]),
            &allow,
        )
    };
    assert_eq!(findings("not_registered"), (vec![], vec![], vec![]));
    assert_eq!(
        findings("linux_only").2,
        ["dispatch record returned linux_only, expected not_registered"]
    );
}
