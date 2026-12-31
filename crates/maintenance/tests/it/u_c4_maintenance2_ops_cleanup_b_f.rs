use super::cleanup_rig::{Rig, id, state_item, string};
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::JsonValue;
use wefton_maintenance::ops_cleanup::*;

#[test]
fn edge_worktree_live_sharer_alias() {
    let rig = Rig::fixture();
    rig.worktrees();
    {
        let mut m = rig.0.lock().unwrap();
        let alias = Path::new("data").join("worktrees").join("alias-b");
        let c = &mut m.records.get_mut("agents").unwrap()[2];
        c.fields.insert("status".into(), string("IDLE"));
        c.fields
            .insert("worktree".into(), string(alias.to_str().unwrap()));
        m.links
            .insert(alias, Path::new("data").join("worktrees").join("b"));
    }
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| i.agent_id.clone())
            .collect::<Vec<_>>(),
        vec![Some(id('a'))]
    );
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![(Some(id('b')), CleanupSkipReason::SharedWithLiveAgent)]
    );
}

#[test]
fn edge_stored_repo_values() {
    for value in [
        None,
        Some(string("")),
        Some(string("   ")),
        Some(string("未知")),
        Some(JsonValue::Object(BTreeMap::new())),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(0),
        )),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(-1),
        )),
        Some(JsonValue::Array(vec![string("x"), string("x")])),
    ] {
        let rig = Rig::fixture();
        rig.worktrees();
        let repo = match &value {
            Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        {
            let mut m = rig.0.lock().unwrap();
            let fields = &mut m.records.get_mut("projects").unwrap()[0].fields;
            if let Some(v) = value {
                fields.insert("repo".into(), v);
            } else {
                fields.remove("repo");
            }
        }
        let listing = rig.list(vec![LeftoverKind::Worktree]);
        if let Some(repo) = repo {
            assert_eq!(
                listing
                    .leftovers
                    .iter()
                    .map(|i| (i.agent_id.clone(), i.repo.clone()))
                    .collect::<Vec<_>>(),
                vec![
                    (Some(id('a')), Some(repo.clone())),
                    (Some(id('b')), Some(repo))
                ]
            );
            assert_eq!(listing.skipped, vec![]);
        } else {
            assert_eq!(listing.leftovers, vec![]);
            assert_eq!(
                listing
                    .skipped
                    .iter()
                    .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
                    .collect::<Vec<_>>(),
                vec![
                    (Some(id('a')), CleanupSkipReason::NoProjectRepo),
                    (Some(id('b')), CleanupSkipReason::NoProjectRepo),
                    (Some(id('c')), CleanupSkipReason::NoProjectRepo)
                ]
            );
        }
    }
}

#[test]
fn edge_stored_agent_labels() {
    for key in ["name", "projectId", "runtimePluginId", "retiredAt"] {
        for value in [
            None,
            Some(string("")),
            Some(string("   ")),
            Some(string("未知")),
            Some(JsonValue::Object(BTreeMap::new())),
            Some(JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(0),
            )),
            Some(JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            Some(JsonValue::Array(vec![string("x"), string("x")])),
        ] {
            let rig = Rig::fixture();
            let text = match &value {
                Some(JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            };
            {
                let mut m = rig.0.lock().unwrap();
                let fields = &mut m.records.get_mut("agents").unwrap()[0].fields;
                if let Some(v) = value {
                    fields.insert(key.into(), v);
                } else {
                    fields.remove(key);
                }
            }
            let listing = rig.list(vec![LeftoverKind::State]);
            if key == "projectId" && text.as_ref().is_none_or(|s| s.is_empty()) {
                assert_eq!(listing.leftovers, vec![]);
                assert_eq!(listing.agents, vec![]);
                continue;
            }
            let mut item = state_item('a', "runtime", 33);
            let mut label = RetiredAgentLabel {
                agent_id: id('a'),
                agent_name: Some("a".into()),
                project_id: Some("p".into()),
                runtime: Some("runtime".into()),
                retired_at: Some("2026-01-02T00:00:00.000Z".into()),
            };
            match key {
                "name" => {
                    item.agent_name = text.clone();
                    label.agent_name = text;
                }
                "projectId" => {
                    item.project_id = text.clone();
                    label.project_id = text;
                }
                "runtimePluginId" => label.runtime = text,
                "retiredAt" => label.retired_at = text,
                _ => panic!("fixture key"),
            }
            assert_eq!(listing.leftovers, vec![item]);
            assert_eq!(listing.agents, vec![label]);
        }
    }
}
