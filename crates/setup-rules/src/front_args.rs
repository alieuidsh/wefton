use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::name_bounds::check_identifier;
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupFront {
    Text,
    Machine,
    Operation,
    Ui,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupOperation {
    Actions,
    Describe,
    Action,
    AgentsSelect,
    ImagePrewarm,
    ImagePrewarmProgress,
    Skills,
    SkillsCopy,
    LoginOptions,
    LoginTerminal,
    LoginPrepare,
    LoginStart,
    LoginStatus,
    LoginAnswer,
    LoginCancel,
    LoginsRecheck,
    Discover,
    PrepareSettings,
    PrepareProgress,
    ActionProgress,
    ResumeClaim,
    Restart,
    ApiOptions,
    ApiTest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFrontArgs {
    pub front: crate::front_args::SetupFront,
    pub operation: Option<crate::front_args::SetupOperation>,
    pub lang: Option<String>,
    pub defaults: bool,
    pub answers_file: Option<std::path::PathBuf>,
    pub confirm: bool,
    pub json: bool,
    pub runtime: Option<String>,
    pub variant: Option<crate::engine::SetupVariant>,
    pub review: Option<String>,
    pub sandbox: Option<std::path::PathBuf>,
    pub name: Option<String>,
    pub id: Option<String>,
    pub target: Option<String>,
    pub overwrite: bool,
    pub confirmed: bool,
}

pub fn setup_arguments_accepted(
    args: &crate::front_args::SetupFrontArgs,
    positionals: &[String],
) -> bool {
    positionals.is_empty() && !(args.defaults && args.answers_file.is_some())
}

pub fn is_removed_flag(flag: &str) -> bool {
    flag == "--model" || flag == "--effort"
}

pub fn validate_front_args(
    args: &crate::front_args::SetupFrontArgs,
    positionals: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if positionals.iter().any(|word| is_removed_flag(word)) {
        return Err(refuse("removed flag: setup takes no model or effort"));
    }
    if !positionals.is_empty() {
        return Err(refuse("setup takes no positional arguments"));
    }
    if !setup_arguments_accepted(args, positionals) {
        return Err(refuse("--defaults and --answers cannot be combined"));
    }
    let operation_only = args.name.is_some()
        || args.id.is_some()
        || args.target.is_some()
        || args.overwrite
        || args.confirmed;
    match args.front {
        SetupFront::Operation => {
            if args.operation.is_none() {
                return Err(refuse("the operation front needs --operation"));
            }
            if args.defaults
                || args.answers_file.is_some()
                || args.confirm
                || args.review.is_some()
                || args.sandbox.is_some()
            {
                return Err(refuse("an operation takes only its own flat fields"));
            }
        }
        SetupFront::Text | SetupFront::Machine | SetupFront::Ui => {
            if args.operation.is_some() {
                return Err(refuse("--operation belongs to the operation front"));
            }
            if operation_only {
                return Err(refuse("operation fields need --operation"));
            }
        }
    }
    Ok(())
}

pub fn validate_operation_args(
    args: &crate::front_args::SetupFrontArgs,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(operation) = args.operation.as_ref() else {
        return Err(refuse("the operation front needs --operation"));
    };
    let named = matches!(operation, SetupOperation::Describe | SetupOperation::Action);
    if named && !valid_name(args.name.as_deref()) {
        return Err(refuse("the operation needs a valid --name"));
    }
    let login = matches!(
        operation,
        SetupOperation::LoginStatus | SetupOperation::LoginAnswer | SetupOperation::LoginCancel
    );
    if login && !valid_name(args.id.as_deref()) {
        return Err(refuse("the operation needs a valid --id"));
    }
    let needs_confirmation = matches!(
        operation,
        SetupOperation::Restart
            | SetupOperation::AgentsSelect
            | SetupOperation::ImagePrewarm
            | SetupOperation::SkillsCopy
            | SetupOperation::ApiTest
    );
    if needs_confirmation && !args.confirmed {
        return Err(refuse("the operation needs --confirmed"));
    }
    Ok(())
}

fn valid_name(value: Option<&str>) -> bool {
    value.is_some_and(|text| check_identifier(text).is_ok())
}

fn refuse(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &std::collections::BTreeMap::new(),
        &held_value_registry(),
    )
}
