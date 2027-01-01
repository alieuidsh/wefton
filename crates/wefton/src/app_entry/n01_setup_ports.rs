use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_setup::front::{PackageContext, SetupFronts, detect_package_context, setup_fronts};
use wefton_setup::operations::{SetupHostInputs, setup_operations};
use wefton_state_ports::compose::StateInputs;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::StatePorts;

use super::host_probe::HostProbePorts;
use super::n01_setup::{BoundaryFactory, SetupHandlerPorts, SetupPlan, run_prepared};
use super::n01_setup_sandbox::RecordedSandboxOwner;
use super::runtime_fetch::{HostFetch, RuntimeListInputs};
use super::runtime_isolated::{
    BubblewrapRuntimeLaunch, IsolatedRuntimePort, NoIsolatedLaunch, WindowsMxcRuntimeLaunch,
};

fn refuse(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

struct HostWorkingDirectory;
impl wefton_execution_ports::clock::WorkingDirectoryPort for HostWorkingDirectory {
    fn working_directory(&self) -> Result<std::path::PathBuf, WeftonError> {
        std::env::current_dir().map_err(|_| {
            refuse(
                ErrorCode::IoError,
                "Working directory unavailable / 無法取得工作目錄",
            )
        })
    }
}

fn fronts(
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    context: &GlobalContext,
) -> SetupFronts {
    let operations = setup_operations(
        state.state.clone(),
        handles.clone(),
        execution.process.clone(),
    )
    .with_host_inputs(SetupHostInputs {
        clock: execution.clock.clone(),
        working_directory: Arc::new(HostWorkingDirectory),
        home: std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .unwrap_or_default(),
        skills_dir_override: std::env::var("WEFTON_SKILLS_DIR").ok(),
        platform: context.platform.clone(),
    });
    let fronts = setup_fronts(
        state.state.clone(),
        Arc::new(operations),
        context.actor.clone().unwrap_or_default(),
    );
    match std::env::current_exe() {
        Ok(command) => fronts.with_installed_command(command),
        Err(_) => fronts,
    }
}

fn boundary_factory(state: Arc<dyn StatePorts>) -> Arc<BoundaryFactory> {
    Arc::new(
        move |root: &Path| -> Result<Arc<dyn FilesystemBoundary>, WeftonError> {
            let filesystem = state.filesystem();
            let bound = filesystem.bound_data_root()?;
            if filesystem.real_path(root)? != bound {
                return Err(refuse(
                    ErrorCode::Forbidden,
                    "the setup root is not the bound data root",
                ));
            }
            let pinned = filesystem.checked_path(&bound, false)?;
            let opened = (|| {
                pinned.check()?;
                pinned.check_parents()?;
                let identity = pinned
                    .identity()
                    .ok_or_else(|| refuse(ErrorCode::NotFound, "the data root disappeared"))?;
                if identity.kind != EntryKind::Directory {
                    return Err(refuse(
                        ErrorCode::Forbidden,
                        "the data root is not a directory",
                    ));
                }
                filesystem.acquire(&AcquisitionRequest {
                    registered_source: bound.clone(),
                    authorized_identity: identity,
                })
            })();
            let closed = pinned.close();
            let boundary = opened?;
            closed?;
            Ok(Arc::from(boundary))
        },
    )
}

pub(crate) fn isolated_launch(
    context: &GlobalContext,
) -> Result<Arc<dyn IsolatedRuntimePort>, WeftonError> {
    match super::n01_process::select_backend(&context.platform, &context.data_dir)? {
        super::n01_process::BackendKind::Bubblewrap => {
            match super::n01_process::recorded_bubblewrap(&context.data_dir) {
                Ok(bwrap) => Ok(Arc::new(BubblewrapRuntimeLaunch::new(
                    bwrap,
                    context.data_dir.join("runtimes"),
                ))),
                Err(_) => Ok(Arc::new(NoIsolatedLaunch)),
            }
        }
        super::n01_process::BackendKind::WindowsMxc => Ok(Arc::new(WindowsMxcRuntimeLaunch::new(
            context.data_dir.clone(),
        ))),
    }
}

pub(crate) fn run_setup(
    plan: SetupPlan,
    context: &GlobalContext,
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    out: &mut dyn Write,
) -> Result<i32, WeftonError> {
    let filesystem = state.filesystem.clone();
    let verify = move |runtime: &str,
                       volume: &Path,
                       credential: &str,
                       not_before: std::time::SystemTime,
                       now: std::time::SystemTime| {
        wefton_sign_in::signin_login::verify_login_file(
            filesystem.as_ref(),
            runtime,
            volume,
            credential,
            not_before,
            now,
        )
    };
    let package: PackageContext = detect_package_context(
        execution.process.as_ref(),
        &context.platform,
        wefton_execution_ports::clock::WorkingDirectoryPort::working_directory(
            &HostWorkingDirectory,
        )
        .unwrap_or_default(),
        match std::env::var("PATH") {
            Ok(path) if !path.is_empty() => {
                std::collections::BTreeMap::from([("PATH".to_string(), path)])
            }
            _ => std::collections::BTreeMap::new(),
        },
    )?;
    let ports = SetupHandlerPorts {
        state: state.state.as_ref(),
        clock: execution.clock.as_ref(),
        verify_login: &verify,
        fronts: fronts(state, execution, handles, context),
        package,
        boundary: boundary_factory(state.state.clone()),
        sandbox: Some(Arc::new(RecordedSandboxOwner::new(
            context.data_dir.clone(),
        ))),
        host_probe: Some(HostProbePorts {
            probe: execution.probe.clone(),
            isolated: isolated_launch(context)?,
            list: RuntimeListInputs::production(Arc::new(
                HostFetch::new(execution.http.clone(), context.data_dir.join("runtimes"))
                    .for_setup(),
            )),
            data_dir_identity: execution.platform_scope.data_dir_identity.clone(),
            registry: wefton_transports::runtime_identity::production_table()
                .entries()
                .to_vec(),
            timeout: std::time::Duration::from_secs(60),
        }),
        home_dir: None,
        fetch: super::setup_fetch::installed_fetch_table_text()
            .ok()
            .map(|table| super::n01_setup::SetupFetchCap {
                http: execution.http.clone(),
                table_text: table.into_owned(),
            }),
    };
    run_prepared(
        plan,
        context,
        ports,
        out,
        &mut wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
    )
}

#[cfg(all(test, target_os = "linux"))]
#[path = "n01_scommit_tests.rs"]
mod scommit_tests;
