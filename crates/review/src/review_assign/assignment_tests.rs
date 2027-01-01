use super::*;
#[cfg(test)]
mod independence_tests {
    use super::*;

    fn agent(id: &str, model: &str, runtime: &str) -> StoredRecord {
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: [
                ("modelId".into(), text(model)),
                ("runtimePluginId".into(), text(runtime)),
            ]
            .into(),
        }
    }

    fn policy(require_cross_vendor: bool) -> PolicyReview {
        PolicyReview {
            catalog: Vec::new(),
            mode: if require_cross_vendor {
                DiversityMode::Require
            } else {
                DiversityMode::Prefer
            },
            answer: if require_cross_vendor {
                StoredAnswer::No
            } else {
                StoredAnswer::Yes
            },
            worked: Vec::new(),
        }
    }

    #[test]
    fn unresolved_effort_does_not_ask_grok_to_set_a_separate_level() {
        let mut policy = policy(false);
        let author = agent("author", "unknown", "openai.codex");
        let reviewer = agent("reviewer", "grok-3", "xai.grok");
        assert_eq!(policy.warning(&author, &reviewer), None);
        policy
            .catalog
            .push(wefton_feature_ports::models::SpawnCatalogEntry {
                model: "grok-3".into(),
                runtime: "xai.grok".into(),
                cli_id: None,
                efforts: vec!["low".into(), "high".into()],
                tier: None,
            });
        assert_eq!(policy.warning(&author, &reviewer), None);
        let other = agent("reviewer", "gpt-6", "openai.codex");
        assert_eq!(
            policy.warning(&author, &other),
            Some(EffortWarning::Unresolved)
        );
        let mut configured = other;
        configured.fields.insert("effort".into(), text("high"));
        assert_eq!(policy.warning(&author, &configured), None);
    }

    #[test]
    fn require_override_bypasses_and_reports_the_bypass() {
        let author = agent("author", "gpt-5.6-terra", "openai.codex");
        let same = agent("reviewer", "gpt-5.6-sol", "openai.codex");
        let cross = agent("cross", "claude-opus", "anthropic.claude");
        let require = policy(true);
        assert_eq!(
            require
                .independence_with_override(&author, &same, true, None)
                .unwrap(),
            (Independence::Same, true)
        );
        assert_eq!(
            require
                .independence_with_override(&author, &cross, true, None)
                .unwrap(),
            (Independence::Cross, false)
        );
    }

    #[test]
    fn dispatcher_authority_is_scoped_to_its_task_and_live_project_role() {
        let mut task = agent("task", "gpt-5", "cli");
        task.fields.insert("dispatchedBy".into(), text("d1"));
        let mut row = agent("d1", "gpt-5", "cli");
        row.fields.extend([
            ("projectId".into(), text("p1")),
            ("role".into(), text("dispatcher")),
            ("status".into(), text("IDLE")),
        ]);
        assert!(dispatcher_authorized(&task, &row, "p1", "d1"));
        assert!(!dispatcher_authorized(&task, &row, "p1", "d2"));
        assert!(!dispatcher_authorized(&task, &row, "p2", "d1"));
        row.fields.insert("role".into(), text("worker"));
        assert!(!dispatcher_authorized(&task, &row, "p1", "d1"));
        row.fields.insert("role".into(), text("dispatcher"));
        row.fields.insert("status".into(), text("RETIRED"));
        assert!(!dispatcher_authorized(&task, &row, "p1", "d1"));
    }

    #[test]
    fn require_rejects_two_models_from_the_same_maker() {
        let author = agent("author", "gpt-5.6-terra", "openai.codex");
        let reviewer = agent("reviewer", "gpt-5.6-sol", "openai.codex");
        let error = policy(true).independence(&author, &reviewer).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&text("review_diversity_unmet"))
        );
    }

    #[test]
    fn unknown_origin_is_never_cross_vendor() {
        let prefer = policy(false);
        let author = agent("author", "gpt-5.6-terra", "openai.codex");
        // An unverified runtime has no trusted vendor, even with a known model.
        let unverified = agent("reviewer", "gpt-6", "unverified.demo");
        assert_eq!(
            prefer.independence(&author, &unverified).unwrap(),
            Independence::Unknown
        );
        // A missing or empty runtime has no vendor, even with a known model.
        let mut missing = agent("reviewer", "gpt-6", "xai.grok");
        missing.fields.remove("runtimePluginId");
        assert_eq!(
            prefer.independence(&author, &missing).unwrap(),
            Independence::Unknown
        );
        let empty = agent("reviewer", "gpt-6", "");
        assert_eq!(
            prefer.independence(&author, &empty).unwrap(),
            Independence::Unknown
        );
        // A multi-vendor runtime, or one without a row, is unknown
        // when the model is automatic or names no known maker.
        for (runtime, model) in [
            ("github.copilot", "auto"),
            ("github.copilot", "copilot-default"),
            ("cursor.cursor", "auto"),
            ("cursor.cursor", "composer-2.5"),
            ("google.agy", "antigravity-default"),
            ("google.agy", "antigravity-default-x"),
            ("pi.pi", "mystery-model-9"),
        ] {
            let reviewer = agent("reviewer", model, runtime);
            assert_eq!(
                prefer.independence(&author, &reviewer).unwrap(),
                Independence::Unknown,
                "{runtime} {model}"
            );
        }
        // A known model on a multi-vendor runtime still names its maker.
        let claude_on_copilot = agent("reviewer", "claude-opus", "github.copilot");
        assert_eq!(
            prefer.independence(&author, &claude_on_copilot).unwrap(),
            Independence::Cross
        );
    }

    #[test]
    fn one_maker_allows_a_different_model() {
        let author = agent("author", "gpt-5.6-terra", "openai.codex");
        let reviewer = agent("reviewer", "gpt-5.6-sol", "openai.codex");
        let review_policy = policy(false);
        assert_eq!(
            review_policy.independence(&author, &reviewer).unwrap(),
            Independence::Same
        );
    }

    #[test]
    fn same_model_requests_fresh_conversation_and_keeps_same_vendor_evidence() {
        let author = agent("author", "gpt-5.6-terra", "openai.codex");
        let reviewer = agent("reviewer", "gpt-5.6-terra", "openai.codex");
        let review_policy = policy(false);
        let independence = review_policy.independence(&author, &reviewer).unwrap();
        assert_eq!(independence, Independence::Same);
        assert!(review_policy.fresh_conversation(&author, &reviewer, independence));
    }

    fn maker(vendor: &wefton_contracts::runtime_list::vendor::Vendor) -> Option<String> {
        vendor
            .label()
            .map(wefton_contracts::runtime_list::vendor::VendorLabel::into_string)
    }

    /// "Reviewed by another vendor" is judged by the vendor of the
    /// model: Copilot serves models of several
    /// vendors, so its own vendor never decides.
    #[test]
    fn multi_vendor_cli_is_judged_by_the_model() {
        let require = policy(true);
        let unmet = |author: &StoredRecord, reviewer: &StoredRecord| {
            let error = require.independence(author, reviewer).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&text("review_diversity_unmet"))
            );
        };
        // Copilot with a Claude model reviewing Claude's work: refused.
        let claude = agent("author", "claude-opus", "anthropic.claude");
        let copilot_claude = agent("reviewer", "claude-sonnet-5.5", "github.copilot");
        assert_eq!(
            maker(&require.vendor(&copilot_claude)).as_deref(),
            Some("anthropic")
        );
        unmet(&claude, &copilot_claude);
        // Copilot with a GPT model reviewing Codex's work: refused.
        let codex = agent("author", "gpt-5.3-codex", "openai.codex");
        let copilot_gpt = agent("reviewer", "gpt-6.1-terra", "github.copilot");
        assert_eq!(
            maker(&require.vendor(&copilot_gpt)).as_deref(),
            Some("openai")
        );
        unmet(&codex, &copilot_gpt);
        // Grok reviewing Codex's work: allowed.
        let grok = agent("reviewer", "grok-4.7", "xai.grok");
        assert_eq!(maker(&require.vendor(&grok)).as_deref(), Some("xai"));
        assert_eq!(
            require.independence(&codex, &grok).unwrap(),
            Independence::Cross
        );
        // An unknown or automatic Copilot model never counts as a
        // different vendor, even with a vendor row set.
        for model in ["auto", "mystery-model-9"] {
            let mut reviewer = agent("reviewer", model, "github.copilot");
            reviewer.fields.insert("vendor".into(), text("github"));
            assert!(require.vendor(&reviewer).is_unknown(), "{model}");
            unmet(&codex, &reviewer);
        }
        // The agent-row vendor still wins for single-vendor CLIs.
        let mut codex_vendor = agent("reviewer", "gpt-5.6-sol", "openai.codex");
        codex_vendor
            .fields
            .insert("vendor".into(), text("  OpenAI "));
        assert_eq!(
            maker(&require.vendor(&codex_vendor)).as_deref(),
            Some("openai")
        );
    }
}

#[test]
fn muse_spark_is_a_different_vendor_from_gpt() {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    let spark = vendor_of_runtime_model("meta.muse", "muse-spark-1.3");
    let gpt = vendor_of_runtime_model("openai.codex", "gpt 6.1 sol");
    assert!(!spark.is_unknown());
    assert!(Vendor::differs(&spark, &gpt));
    assert!(!Vendor::differs(
        &spark,
        &vendor_of_runtime_model("meta.muse", "muse-spark-1.3")
    ));
    assert!(vendor_of_runtime_model("github.copilot", "muse-unknown").is_unknown());
}

#[test]
fn grok_models_belong_to_xai() {
    use wefton_contracts::runtime_list::vendor::{VendorLabel, vendor_of_runtime_model};
    let maker = |model| {
        vendor_of_runtime_model("github.copilot", model)
            .label()
            .map(VendorLabel::into_string)
    };
    for model in ["grok-4.7", "Grok-4.6"] {
        assert_eq!(maker(model).as_deref(), Some("xai"), "{model}");
    }
    assert_eq!(maker("auto"), None);
}

#[cfg(test)]
mod partition_coverage_regression {
    use super::*;

    #[test]
    fn manifest_keeps_all_files_in_large_part() {
        let files: Vec<String> = (0..201).map(|i| format!("src/{i}.rs")).collect();
        let result = partition_output(&[crate::review::partition::AreaPart {
            area: "src".into(),
            lines: 201,
            files: files.clone(),
        }]);
        let JsonValue::Object(root) = result else {
            panic!("object")
        };
        let Some(JsonValue::Array(parts)) = root.get("areas") else {
            panic!("parts")
        };
        let JsonValue::Object(part) = &parts[0] else {
            panic!("part")
        };
        let Some(JsonValue::Array(actual)) = part.get("files") else {
            panic!("files")
        };
        assert_eq!(actual.len(), files.len());
    }
}
