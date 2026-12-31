use crate::n01_commands::imp::{Flags, inputs_of, with_services};
use std::io::Write;
use std::sync::Arc;
use wefton_agents::runner_svc::{self, RunnerRequest};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{StatePorts, StorePort};

#[path = "runner_watchdog/alert_hook.rs"]
mod alert_hook;

pub(super) const HANDLER: Option<wefton_cli::command_registry::OutputHandler> = Some(run);

fn run(
    argv: &[String],
    context: &GlobalContext,
    _: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::RUNNER_WATCHDOG,
    )?;
    let project = flags.project_required(context)?;
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .unwrap_or_else(|| "human:runner".into());
    with_services(context, Some(&project), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        state.state.project_store(&project)?;
        let limits = handles.effective_project_limits(&project)?;
        let policy = wefton_policy_rules::policy_limits::stall_zero_policy(&limits);
        let runner = runner_svc::runner_service(
            Arc::new(ProjectState {
                base: state.state.clone(),
                project: project.clone(),
            }),
            execution.backend.clone(),
            handles.clone(),
            execution.clock.clone(),
            execution.probe.clone(),
            Arc::new(wefton_process::native_runner_host(None)?),
            execution.process.clone(),
        )
        .with_dispatch_liveness()
        .with_replay_git(execution.git_run.clone())
        .with_stall(runner_svc::stall::installed_stall_config_of(&limits))
        .with_consumption_minutes(policy.consumption_reminder_minutes);
        runner_svc::run_watchdog(
            &runner,
            &RunnerRequest {
                project_id: project.clone(),
                actor,
                once: true,
                interval: None,
                grace: None,
                paused: false,
                restart: Some(false),
            },
        )?;
        alert_hook::notify(
            state.state.project_store(&project)?,
            &project,
            execution.clock.now(),
        )?;
        Ok(ExitCode::Success)
    })
}

struct ProjectState {
    base: Arc<dyn StatePorts>,
    project: String,
}

impl StatePorts for ProjectState {
    fn store(&self) -> &dyn StorePort {
        self.base
            .project_store(&self.project)
            .expect("validated project store")
    }

    fn root_store(&self) -> &dyn StorePort {
        self.base.root_store()
    }

    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.base.project_store(project)
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.audit()
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.filesystem()
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }
}
