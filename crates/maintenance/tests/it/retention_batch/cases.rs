use super::*;

#[test]
fn retention_batch_and_reconciliation() {
    use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};
    let rig = Rig::fixture();
    {
        let mut memory = rig.0.lock().unwrap();
        memory.directories.insert(PathBuf::from("data/runs"));
        memory
            .files
            .insert(PathBuf::from("data/runs/run.log"), b"log".to_vec());
        let metadata = format!(
            r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
            id('d')
        );
        memory
            .files
            .insert(PathBuf::from("data/runs/run.json"), metadata.into_bytes());
    }
    let request = DataRetentionRequest {
        data_dir: PathBuf::from("data"),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy: super::r15::resolved_policy(),
            created_at: UNIX_EPOCH,
        },
        actor: "system".into(),
        dry_run: false,
        now: UNIX_EPOCH
            .checked_add(Duration::from_secs(15 * 86_400))
            .expect("fixture time"),
    };
    for (collection, key, value) in [
        ("audit-obligations", "ignored", JsonValue::Null),
        ("approvals", "pending_audit", string("pending")),
        ("guidance-versions", "pendingAudit", string("pending")),
        ("skills", "decisionAudit", string("pending")),
        ("mcp-servers", "decision_audit", string("unknown")),
    ] {
        rig.0.lock().unwrap().records.insert(
            collection.into(),
            vec![StoredRecord {
                id: "marker".into(),
                version: 1,
                fields: BTreeMap::from([(key.into(), value)]),
            }],
        );
        let held = prune_data_dir(&rig, &rig, &request).unwrap();
        assert_eq!(held.reason, Some("audit_pending".into()), "{collection}");
        assert_eq!(held.counts["pruned"].records, 0, "{collection}");
        assert_eq!(held.counts["kept"].records, 2, "{collection}");
        assert_eq!(rig.0.lock().unwrap().writes, 0, "{collection}");
        rig.0.lock().unwrap().records.remove(collection);
    }
    for mode in [
        "removed", "refused", "crash", "changed", "relay", "busy", "new",
    ] {
        {
            let mut memory = rig.0.lock().unwrap();
            memory
                .files
                .insert(PathBuf::from("data/runs/run.log"), b"log".to_vec());
            memory.records.remove("retention-intents");
            memory.records.remove("retention-outcomes");
            memory.records.remove("retention-pending");
            memory.events.clear();
            memory.log.clear();
            memory.retention_owned = mode != "refused";
            memory.retention_crash = matches!(mode, "crash" | "changed");
            memory.retention_changed = false;
            memory.retention_pending = mode == "relay";
            memory.records.remove("runs");
            if mode == "busy" {
                memory
                    .records
                    .insert("runs".into(), vec![super::r19::running_run(&id('d'))]);
            }
        }
        let mut run_request = request.clone();
        if mode == "new" {
            run_request.now = UNIX_EPOCH
                .checked_add(Duration::from_secs(7 * 86_400))
                .unwrap();
        }
        if matches!(mode, "crash" | "changed" | "relay") {
            let error = prune_data_dir(&rig, &rig, &run_request).unwrap_err();
            assert_eq!(
                error.code,
                if mode == "relay" {
                    ErrorCode::IoError
                } else {
                    ErrorCode::Unsupported
                }
            );
            if mode == "relay" {
                assert_eq!(
                    error.details.get("reason"),
                    Some(&string("retention_audit_pending"))
                );
                assert_eq!(error.details.get("committed"), Some(&JsonValue::Bool(true)));
            }
            let mut memory = rig.0.lock().unwrap();
            assert_eq!(
                memory.files.get(Path::new("data/runs/run.log")),
                Some(&b"log".to_vec()),
                "{mode}"
            );
            if mode == "changed" {
                // Recovery must work for pre-index intents too.
                memory.records.remove("retention-pending");
            }
            memory.retention_crash = false;
            memory.retention_changed = mode == "changed";
            memory.retention_pending = false;
            memory.records.remove("audit-obligations");
        }

        let result = prune_data_dir(&rig, &rig, &run_request).unwrap();
        let removed = u64::from(matches!(mode, "removed" | "crash" | "relay"));
        assert_eq!(result.counts["pruned"].records, removed, "{mode}");
        assert_eq!(result.counts["kept"].records, 2 - removed, "{mode}");
        let memory = rig.0.lock().unwrap();
        let actions: Vec<_> = memory
            .log
            .iter()
            .filter(|entry| {
                [
                    "retention-intents",
                    "audit",
                    "removed",
                    "retention-outcomes",
                ]
                .contains(&entry.as_str())
            })
            .cloned()
            .collect();
        let expected: &[&str] = if matches!(mode, "busy" | "new") {
            &[]
        } else if removed == 1 {
            &[
                "retention-intents",
                "audit",
                "removed",
                "retention-outcomes",
                "audit",
            ]
        } else {
            &["retention-intents", "audit", "retention-outcomes", "audit"]
        };
        assert_eq!(actions, expected, "{mode}");
        if matches!(mode, "busy" | "new") {
            assert_eq!(memory.events, Vec::<JsonValue>::new(), "{mode}");
            assert_eq!(
                memory
                    .files
                    .get(Path::new("data/runs/run.log"))
                    .map(Vec::as_slice),
                Some(b"log".as_slice()),
                "{mode}"
            );
            continue;
        }
        let audit_actions: Vec<_> = memory
            .events
            .iter()
            .filter_map(|event| match event {
                JsonValue::Object(fields) => fields.get("action").cloned(),
                _ => None,
            })
            .collect();
        let outcome = if removed == 1 {
            "retention.pruned"
        } else {
            "retention.kept"
        };
        assert_eq!(
            audit_actions,
            [string("retention.intent"), string(outcome)],
            "{mode}"
        );
        let key = if removed == 1 { "removed" } else { "kept" };
        assert_eq!(
            memory.records["retention-outcomes"][0].fields.get(key),
            Some(&JsonValue::Array(vec![string("runs/run.log")])),
            "{mode}"
        );
        let JsonValue::Array(files) = &memory.records["retention-intents"][0].fields["files"]
        else {
            panic!("intent files")
        };
        let [JsonValue::String(file)] = files.as_slice() else {
            panic!("one intended file")
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(file).unwrap(),
            serde_json::json!(["runs/run.log", id('d'), 1, 1, 0, 0, 0, 0]),
            "{mode}"
        );
        let JsonValue::Object(event) = &memory.events[1] else {
            panic!("outcome audit")
        };
        let JsonValue::Object(data) = &event["data"] else {
            panic!("outcome data")
        };
        assert_eq!(
            data.get(key),
            Some(&JsonValue::Array(vec![string("runs/run.log")])),
            "{mode}"
        );
        assert_eq!(
            memory
                .files
                .get(Path::new("data/runs/run.log"))
                .map(Vec::as_slice),
            if removed == 1 {
                None
            } else {
                Some(b"log".as_slice())
            },
            "{mode}"
        );
    }
}
