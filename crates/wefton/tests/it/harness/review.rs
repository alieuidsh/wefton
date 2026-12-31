#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    fn context(&self) -> GlobalContext {
        GlobalContext {
            data_dir: self.data_dir().to_path_buf(),
            data_source: "harness".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    pub fn seed_review_task(
        &self,
        project: &str,
        task: &str,
        author: &str,
        reviewer: &str,
        leader: &str,
    ) {
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        use wefton_state_ports::store::InsertRecord;
        let text = |s: &str| JsonValue::String(s.into());
        self.seed_project(project);
        let worktree = self.data_dir().join("worker");
        std::fs::create_dir_all(&worktree).expect("harness review worktree");
        std::fs::write(worktree.join("work.txt"), "initial").expect("harness review source");
        super::git_repo::init_git_repo_with_commit(&worktree);
        let state = self.state_inputs().state.clone();
        let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"]
            .map(|model| {
                JsonValue::Object(
                    [
                        ("model".into(), text(model)),
                        ("cli".into(), text("openai.codex")),
                        ("cliId".into(), text(model)),
                        (
                            "efforts".into(),
                            JsonValue::Array([text("low"), text("high")].into()),
                        ),
                    ]
                    .into(),
                )
            })
            .to_vec();
        state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), JsonValue::Array(catalog))].into(),
                },
            )
            .expect("harness review catalog");
        let store = state.project_store(project).expect("harness review store");
        for (id, role, model) in [
            (author, "worker", "gpt-5.6-terra"),
            (reviewer, "reviewer", "gpt-5.6-sol"),
            (leader, "leader", "gpt-5.6-terra"),
        ] {
            let mut fields = std::collections::BTreeMap::new();
            fields.insert("projectId".into(), text(project));
            fields.insert("role".into(), text(role));
            fields.insert("name".into(), text(role));
            fields.insert("status".into(), text("IDLE"));
            fields.insert("runtimePluginId".into(), text("openai.codex"));
            if role == "reviewer" {
                fields.insert("vendor".into(), text("another"));
            }
            fields.insert("modelId".into(), text(model));
            fields.insert("effort".into(), text("high"));
            fields.insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
            fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            );
            fields.insert(
                "worktree".into(),
                text(worktree.to_str().expect("worktree path")),
            );
            store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .expect("harness review agent");
        }
        let mut task_fields = std::collections::BTreeMap::new();
        task_fields.insert("projectId".into(), text(project));
        task_fields.insert("assignee".into(), text(author));
        task_fields.insert("state".into(), text("REPORTED"));
        task_fields.insert("description".into(), text("repair the file"));
        task_fields.insert("summary".into(), text("original report"));
        task_fields.insert(
            "mod".into(),
            wefton_mods::core::builtin_selection().to_json(),
        );
        task_fields.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: task.into(),
                    fields: task_fields,
                },
            )
            .expect("harness review task");
    }

    pub fn review(&self, argv: &[String]) -> Result<String, WeftonError> {
        let handlers = wefton::n01_commands::handlers();
        let (_, handler) = handlers
            .iter()
            .find(|(group, _)| *group == "review")
            .expect("production review handler is registered");
        let mut out = Vec::new();
        handler(argv, &self.context(), &mut out)
            .map(|_| String::from_utf8(out).expect("production review output is UTF-8"))
    }
}
