use super::*;
use serde_json::Value;
use wefton_contracts::runtime_list::protocol::check;

macro_rules! dump {
    ($version:literal) => {
        [
            fixture!($version, "v1/InitializeParams.json"),
            fixture!($version, "v1/InitializeResponse.json"),
            fixture!($version, "v2/ThreadStartParams.json"),
            fixture!($version, "v2/ThreadStartResponse.json"),
            fixture!($version, "v2/ThreadResumeParams.json"),
            fixture!($version, "v2/ThreadResumeResponse.json"),
            fixture!($version, "v2/TurnStartParams.json"),
            fixture!($version, "v2/TurnStartResponse.json"),
            fixture!($version, "v2/TurnInterruptParams.json"),
            fixture!($version, "v2/TurnStartedNotification.json"),
            fixture!($version, "v2/TurnCompletedNotification.json"),
            fixture!($version, "v2/ItemCompletedNotification.json"),
            fixture!($version, "v2/AgentMessageDeltaNotification.json"),
        ]
    };
}

macro_rules! fixture {
    ($version:literal, $file:literal) => {
        (
            $file,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/it/fixtures/codex-schema/",
                $version,
                "/",
                $file
            )),
        )
    };
}

type Dump = Vec<(&'static str, Value)>;

fn load(files: [(&'static str, &'static str); 13]) -> Dump {
    files
        .into_iter()
        .map(|(name, text)| (name, serde_json::from_str(text).expect("fixture parses")))
        .collect()
}

fn v0_163() -> Dump {
    load(dump!("0.163.0"))
}

fn v0_171() -> Dump {
    load(dump!("0.171.0"))
}

fn run(dump: &Dump) -> wefton_contracts::runtime_list::protocol::CompatReport {
    check(&CODEX_CONTRACT, &|name: &str| {
        dump.iter()
            .find(|(file, _)| *file == name)
            .map(|(_, value)| serde_json::to_vec(value).expect("renders"))
    })
}

fn edit(dump: &mut Dump, name: &str, change: impl FnOnce(&mut Value)) {
    let (_, value) = dump
        .iter_mut()
        .find(|(file, _)| *file == name)
        .expect("fixture present");
    change(value);
}

#[test]
fn codex_contract_is_compatible_with_both_reviewed_dumps() {
    for (version, dump) in [("0.163.0", v0_163()), ("0.171.0", v0_171())] {
        let report = run(&dump);
        assert!(report.compatible, "{version}: {:?}", report.mismatches);
        assert!(report.contract_digest.starts_with("sha256:"));
        assert_eq!(report.contract_digest.len(), 7 + 64);
        assert_eq!(run(&dump), report, "{version}: the check is deterministic");
    }
    assert!(protocol_contract_for(PROTOCOL_ID).is_some());
    assert!(protocol_contract_for(PI_PROTOCOL_ID).is_some());
    assert_eq!(
        protocol_contract_for(PI_PROTOCOL_ID).map(|c| c.protocol_id),
        Some(PI_PROTOCOL_ID)
    );
    assert_eq!(PI_PROTOCOL_ID, "pi.pi.one-shot.v1");
    assert!(protocol_contract_for(COPILOT_ACP_PROTOCOL_ID).is_some());
    assert_eq!(
        protocol_contract_for(COPILOT_ACP_PROTOCOL_ID).map(|c| c.protocol_id),
        Some(COPILOT_ACP_PROTOCOL_ID)
    );
    assert!(protocol_contract_for("other.protocol").is_none());
    assert_eq!(CODEX_CONTRACT.files().len(), 13);
}

#[test]
fn removed_read_path_is_reported_with_its_pointer() {
    let mut dump = v0_171();
    edit(&mut dump, "v2/AgentMessageDeltaNotification.json", |root| {
        root["properties"]
            .as_object_mut()
            .expect("properties")
            .remove("delta");
    });
    let report = run(&dump);
    assert!(!report.compatible);
    assert_eq!(
        report.mismatches,
        vec!["v2/AgentMessageDeltaNotification.json#/delta: string vs missing".to_string()]
    );
}

#[test]
fn changed_type_is_reported() {
    let mut dump = v0_163();
    edit(&mut dump, "v2/TurnInterruptParams.json", |root| {
        root["properties"]["turnId"] = serde_json::json!({ "type": "integer" });
    });
    let report = run(&dump);
    assert!(!report.compatible);
    assert_eq!(
        report.mismatches,
        vec!["v2/TurnInterruptParams.json#/turnId: string vs integer".to_string()]
    );
}

#[test]
fn new_required_param_is_reported() {
    let mut dump = v0_171();
    edit(&mut dump, "v2/TurnInterruptParams.json", |root| {
        root["properties"]["reason"] = serde_json::json!({ "type": "string" });
        root["required"]
            .as_array_mut()
            .expect("required")
            .push("reason".into());
    });
    let report = run(&dump);
    assert!(!report.compatible);
    assert_eq!(
        report.mismatches,
        vec!["v2/TurnInterruptParams.json#/required: [threadId,turnId] vs [reason]".to_string()]
    );
}

#[test]
fn dropped_written_value_and_missing_file_are_reported() {
    let mut dump = v0_163();
    edit(&mut dump, "v2/ThreadStartParams.json", |root| {
        root["properties"]["sandbox"] =
            serde_json::json!({ "enum": ["read-only", "workspace-write"], "type": "string" });
    });
    dump.retain(|(file, _)| *file != "v2/TurnStartResponse.json");
    let report = run(&dump);
    assert!(!report.compatible);
    assert!(
        report.mismatches.contains(
            &"v2/ThreadStartParams.json#/sandbox: accepts \"danger-full-access\" vs not accepted"
                .to_string()
        ),
        "{:?}",
        report.mismatches
    );
    assert!(
        report
            .mismatches
            .contains(&"v2/TurnStartResponse.json#: present vs missing".to_string()),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn contract_digest_changes_when_a_resolved_type_changes() {
    let base = run(&v0_163()).contract_digest;
    let mut dump = v0_163();
    edit(&mut dump, "v2/ThreadStartParams.json", |root| {
        root["properties"]["model"] = serde_json::json!({ "type": ["string", "null", "integer"] });
    });
    let changed = run(&dump);
    assert!(changed.compatible, "{:?}", changed.mismatches);
    assert_ne!(changed.contract_digest, base);
}

#[test]
fn first_release_runtime_contracts_exist() {
    assert!(protocol_contract_for("xai.grok.acp.v1").is_some());
    assert!(protocol_contract_for("pi.pi.one-shot.v1").is_some());
}
