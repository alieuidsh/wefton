#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapInput {
    pub command: String,
    pub args: Vec<String>,
    pub env_from: Option<std::collections::BTreeMap<String, String>>,
    pub publish: Option<u16>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct WrappedSpawn {
    pub command: String,
    pub args: Vec<String>,
    pub env: wefton_contracts::child_env::ChildEnvironment,
    pub cwd: std::path::PathBuf,
}

impl std::fmt::Debug for WrappedSpawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WrappedSpawn")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &format_args!("<redacted>"))
            .field("cwd", &self.cwd)
            .finish()
    }
}

pub trait SpawnWrap {
    fn wrap(
        &self,
        _input: &crate::launch_wrap::WrapInput,
    ) -> Result<crate::launch_wrap::WrappedSpawn, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchWrapRequest {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub env_from: Option<std::collections::BTreeMap<String, String>>,
    pub publish: Option<u16>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SpawnPlan {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub env: Option<wefton_contracts::child_env::ChildEnvironment>,
    pub exact_env: bool,
}

impl std::fmt::Debug for SpawnPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnPlan")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &format_args!("<redacted>"))
            .field("exact_env", &self.exact_env)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrapRefusal {
    ArgumentInvalid,
    WrapInvalid,
}

pub fn wrap_spawn(
    wrap: Option<&dyn crate::launch_wrap::SpawnWrap>,
    request: &crate::launch_wrap::LaunchWrapRequest,
) -> Result<crate::launch_wrap::SpawnPlan, wefton_foundation::core_error::WeftonError> {
    let Some(wrap) = wrap else {
        return Ok(crate::launch_wrap::SpawnPlan {
            command: request.command.clone(),
            args: request.args.clone(),
            cwd: request.cwd.clone(),
            env: None,
            exact_env: false,
        });
    };
    let input = crate::launch_wrap::WrapInput {
        command: request.command.clone(),
        args: request.args.clone(),
        env_from: request.env_from.clone(),
        publish: request.publish,
    };
    let spawned = wrap.wrap(&input)?;
    Ok(crate::launch_wrap::SpawnPlan {
        command: spawned.command,
        args: spawned.args,
        cwd: Some(spawned.cwd),
        env: Some(spawned.env),
        exact_env: true,
    })
}
