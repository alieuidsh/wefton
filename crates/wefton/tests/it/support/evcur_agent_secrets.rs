use super::evcur_helpers::*;
use super::open_project;
use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};

fn check_agent_secrets(source: &str) {
    let fx = fixture();
    let project = open_project(&fx);
    let secret = "\x53YNTHETIC-AGENT-CRED-0003";
    let credential = format!("password={secret}");
    let stored_name = format!("display {credential}");
    project_store(&fx, &project)
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.clone())),
                    ("name".into(), JsonValue::String(stored_name)),
                ]),
            },
        )
        .unwrap();
    match source {
        "message" => {
            seed_message(&fx, &project, 1, &credential, "worker-1", "fallback sender");
            seed_message(&fx, &project, 2, "worker-1", "worker-1", "resolved sender");
        }
        "audit" => {
            seed_audit(
                &fx,
                &project,
                "task.report",
                audit_data(&[("taskId", "t1"), ("agentId", "worker-1")]),
            );
            seed_audit(
                &fx,
                &project,
                "task.report",
                audit_data(&[("taskId", "t2")]),
            );
        }
        "run" => {
            seed_run(
                &fx,
                &project,
                "run-fallback",
                &credential,
                "completed",
                "2026-01-01T00:00:05.000Z",
            );
            seed_run(
                &fx,
                &project,
                "run-resolved",
                "worker-1",
                "failed",
                "2026-01-01T00:00:06.000Z",
            );
        }
        _ => unreachable!(),
    }
    for json in [false, true] {
        for filtered in [false, true] {
            let mut cmd = wait_cmd(
                &fx,
                &[
                    "--project",
                    &project,
                    "--actor",
                    ACTOR,
                    "--since",
                    "m0.a0.r0",
                    "--timeout",
                    "1",
                ],
            );
            if json {
                cmd.arg("--json");
            }
            if filtered {
                cmd.args(["--agent", "worker-1"]);
            }
            let out = run(cmd, "wefton wait secret agent");
            assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
            let body = stdout(&out);
            assert!(
                !body.contains(secret),
                "agent credential leaked ({source}, json={json}, filtered={filtered}): {body}"
            );
            assert!(
                !stderr(&out).contains(secret),
                "agent credential leaked in stderr"
            );
            assert!(body.contains("***"), "agent redaction mask missing: {body}");
            let expected = if filtered && source == "run" { 1 } else { 2 };
            if json {
                let value: serde_json::Value = serde_json::from_str(&body).unwrap();
                let events = value["events"].as_array().unwrap();
                assert_eq!(events.len(), expected, "{body}");
                for event in events {
                    assert!(event["agent"].as_str().unwrap().contains("***"), "{body}");
                }
            } else {
                let headers = body
                    .lines()
                    .filter(|line| !line.starts_with("| ") && !line.starts_with("Next: "))
                    .collect::<Vec<_>>();
                assert_eq!(headers.len(), expected + 1, "{body}");
                assert!(headers[expected].starts_with("next --since "), "{body}");
                for line in &headers[..expected] {
                    assert!(line.contains("password=***"), "{line}");
                }
            }
        }
    }
    let agent = project_store(&fx, &project)
        .get("agents", "worker-1")
        .unwrap()
        .unwrap();
    assert!(
        matches!(agent.fields.get("name"), Some(JsonValue::String(name)) if name.contains(secret))
    );
}

#[test]
fn real_iso_evcur_message_agent_secrets_redacted() {
    if skip_unmapped_root() {
        return;
    }
    check_agent_secrets("message");
}

#[test]
fn real_iso_evcur_audit_agent_secrets_redacted() {
    if skip_unmapped_root() {
        return;
    }
    check_agent_secrets("audit");
}

#[test]
fn real_iso_evcur_run_agent_secrets_redacted() {
    if skip_unmapped_root() {
        return;
    }
    check_agent_secrets("run");
}
