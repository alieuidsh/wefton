//! One read per screen, shared by queued notices and the reported rows.
//! The guide also uses this read, behind the same leader inbox permission.
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::review::{ReviewService, ReviewStep, ReviewSteps};
use wefton_foundation::core_error::WeftonError;

pub(crate) struct Advice<'a> {
    project: &'a str,
    dir: &'a std::path::Path,
    actor: Option<&'a str>,
    snapshot: std::cell::OnceCell<(String, ReviewSteps)>,
    guide: Option<std::cell::OnceCell<String>>,
}

impl<'a> Advice<'a> {
    pub(crate) fn new(project: &'a str, dir: &'a std::path::Path, actor: Option<&'a str>) -> Self {
        Self {
            project,
            dir,
            actor,
            snapshot: Default::default(),
            guide: None,
        }
    }

    fn read(&self) -> &(String, ReviewSteps) {
        self.snapshot.get_or_init(|| {
            let project = self.project;
            let actor = match wefton_cli::caller::binding() {
                wefton_cli::caller::Binding::Agent(id) => format!("agent:{id}"),
                wefton_cli::caller::Binding::Absent => self
                    .actor
                    .filter(|s| !s.is_empty())
                    .unwrap_or("human:operator")
                    .to_owned(),
                wefton_cli::caller::Binding::Broken(_) => return Default::default(),
            };
            let context = GlobalContext {
                data_dir: self.dir.into(),
                data_source: "flag".into(),
                actor: Some(actor.clone()),
                project: Some(project.into()),
                json_output: false,
                platform: if cfg!(windows) {
                    "win32"
                } else {
                    std::env::consts::OS
                }
                .into(),
            };
            let read = |set: &wefton_cli::compose::ServiceSet,
                        handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>|
             -> Result<_, WeftonError> {
                let Some(inputs) = set.state_inputs() else {
                    return Ok(Default::default());
                };
                let principal = crate::commands::inbox::inbox_command::principal(&actor);
                let reader = crate::commands::inbox::inbox_command::reader(
                    &inputs.state,
                    project,
                    &principal,
                )?;
                if !reader.may_read(None) {
                    return Ok(Default::default());
                }
                let leader = crate::next_commands::leader_actor(
                    inputs.state.project_store(project)?,
                    project,
                    &actor,
                );
                if let Some(guide) = &self.guide {
                    let items = super::collect(
                        inputs.state.store(),
                        inputs.state.project_store(project)?,
                        project,
                        Some(&leader),
                        &reader,
                        self.dir,
                    );
                    if let Some(command) = items
                        .into_iter()
                        .filter(|item| item.state.starts_with("batch:"))
                        .find_map(|item| item.next)
                    {
                        let _ = guide.set(command);
                    }
                }
                Ok((leader, handles.review_steps(project)?))
            };
            #[cfg(target_os = "linux")]
            let result = crate::n01_session_command::with_services_no_bootstrap(
                &context,
                Some(project),
                read,
            );
            #[cfg(windows)]
            let result = crate::win_check::win_with_services_inner(
                &context,
                Some(project),
                false,
                || Ok(crate::app_entry::n01_compose::windows_factories()),
                read,
            );
            result.unwrap_or_default()
        })
    }

    pub(crate) fn statement(
        &self,
        task: &str,
        row: Option<&wefton_state_ports::store::StoredRecord>,
    ) -> (String, Option<String>) {
        let (leader, steps) = self.read();
        wefton_feature_ports::task_wait::unassigned_statement(
            task,
            self.project,
            if leader.is_empty() {
                self.actor
            } else {
                Some(leader)
            },
            steps.get(task),
            row,
        )
    }

    /// Preserve the positional assign command for callers which already
    /// print it, but only after checking that a reviewer can take the task.
    pub(crate) fn before_assignment(&self, task: &str, source: &str) -> Option<String> {
        let (_, steps) = self.read();
        if matches!(steps.get(task), Some(ReviewStep::Assign)) {
            return None;
        }
        self.statement(task, None)
            .1
            .map(|command| crate::next_commands::command_at_data_dir(command, self.dir, source))
    }

    /// Never replay an old seat command after the review has started.
    pub(crate) fn notice(
        &self,
        row: &wefton_state_ports::store::StoredRecord,
    ) -> Option<(String, Option<String>)> {
        if super::field(row, "from") != Some("system:wefton")
            || !row.id.starts_with("review-choice:")
            || !row.id.contains(":seat:")
        {
            return None;
        }
        let task = super::field(row, "task_id")?;
        if self.read().1.contains_key(task) {
            Some(self.statement(task, None))
        } else {
            let command =
                wefton_feature_ports::task_wait::show_command(task, self.project, self.actor);
            Some((
                format!(
                    "Earlier seat request for {task}. Check its current review with `{command}` / 點此查看 {task} 目前的審查狀態。"
                ),
                Some(command),
            ))
        }
    }

    /// Return the live command and whether it replaces the batch examples.
    pub(crate) fn guide_command(mut self) -> Option<(String, bool)> {
        self.guide = Some(Default::default());
        let (_, steps) = self.read();
        if let Some(command) = self.guide.as_ref().and_then(|cell| cell.get()) {
            return Some((command.clone(), true));
        }
        let task = steps
            .iter()
            .find(|(_, step)| matches!(step, ReviewStep::Open { .. }))
            .or_else(|| steps.first_key_value())?
            .0;
        self.statement(task, None).1.map(|command| (command, false))
    }
}
