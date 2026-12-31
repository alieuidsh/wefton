pub mod catalog;
pub mod flags;
pub mod guide;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub group: String,
    pub subcommands: Vec<String>,
    pub usage: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalContext {
    pub data_dir: std::path::PathBuf,
    pub data_source: String,
    pub actor: Option<String>,
    pub project: Option<String>,
    pub json_output: bool,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedOutput {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchExpectation {
    pub exit: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchOperation {
    pub line: usize,
    pub cmd: Vec<String>,
    pub expect: crate::commands::BatchExpectation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRequest {
    pub sha256: String,
    pub ops: Vec<crate::commands::BatchOperation>,
    pub best_effort: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchCode {
    Service(wefton_foundation::core_error::ErrorCode),
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchOperationResult {
    pub line: usize,
    pub expected: i32,
    pub replayed: bool,
    pub op: usize,
    pub exit: Option<i32>,
    pub code: Option<crate::commands::BatchCode>,
    pub reason: Option<String>,
}

pub trait CommandRegistry {
    fn register(
        &self,
        _spec: crate::commands::CommandSpec,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn invoke(
        &self,
        _argv: &[String],
        _context: &crate::commands::GlobalContext,
        _stdout: &mut dyn std::io::Write,
    ) -> Result<i32, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "command invocation is unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn commands(&self) -> Vec<crate::commands::CommandSpec>;
    fn global_context(&self) -> crate::commands::GlobalContext;
    fn sanitized_output(&self, _text: &str) -> crate::commands::SanitizedOutput;
    fn help_schema(
        &self,
        _area: &str,
        _element: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn batch_result(
        &self,
        _request: &crate::commands::BatchRequest,
    ) -> Result<
        Vec<crate::commands::BatchOperationResult>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn register_schema(
        &self,
        _area: &str,
        _element: &str,
        _schema: wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
