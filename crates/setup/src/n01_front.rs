use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_setup_rules::engine::{SetupEngineResult, SetupEvaluationInput};
use wefton_setup_rules::front_args::{SetupFront, SetupFrontArgs, validate_front_args};

use super::{PackageContext, PackageContextStatus};

pub fn prepare_setup(
    args: &SetupFrontArgs,
    positionals: &[String],
    package: &PackageContext,
    input: &SetupEvaluationInput,
) -> Result<SetupEngineResult, WeftonError> {
    validate_front_args(args, positionals)?;
    if package.status == PackageContextStatus::Packaged {
        return Err(error(
            ErrorCode::Forbidden,
            "setup refuses a packaged terminal",
        ));
    }
    if args.front != SetupFront::Machine {
        return Err(error(
            ErrorCode::Unsupported,
            "N01 setup requires the machine front",
        ));
    }
    if args.answers_file.is_some() {
        return Err(error(
            ErrorCode::Unsupported,
            "setup flag-to-answer binding is unavailable",
        ));
    }
    let mut evaluated = input.clone();
    if args.confirm
        || args.defaults
        || args.runtime.is_some()
        || args.review.is_some()
        || args.sandbox.is_some()
    {
        let wefton_foundation::core_error::JsonValue::Object(ref mut answers) = evaluated.answers
        else {
            return Err(error(
                ErrorCode::InvalidInput,
                "setup answers must be an object",
            ));
        };
        if args.confirm {
            answers.insert(
                "confirm".into(),
                wefton_foundation::core_error::JsonValue::Bool(true),
            );
        }
        if args.defaults {
            answers.insert(
                "useDefaults".into(),
                wefton_foundation::core_error::JsonValue::Bool(true),
            );
        }
        if let Some(mode) = &args.review {
            answers.insert(
                "review".into(),
                wefton_foundation::core_error::JsonValue::String(mode.clone()),
            );
        }
        if let Some(runtime) = &args.runtime {
            answers.insert(
                "runtime".into(),
                wefton_foundation::core_error::JsonValue::String(
                    wefton_setup_rules::engine::runtime_answer(runtime).to_owned(),
                ),
            );
        }
        if let Some(sandbox) = &args.sandbox {
            answers.insert(
                "sandbox".into(),
                wefton_foundation::core_error::JsonValue::String(
                    sandbox.to_string_lossy().into_owned(),
                ),
            );
        }
    }
    wefton_setup_rules::engine::evaluate_setup(
        &evaluated,
        wefton_feature_ports::setup::SetupScreen::Welcome,
        wefton_setup_rules::i18n::language_for_locale(args.lang.as_deref().unwrap_or("en")),
    )
}

pub(super) fn unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "setup commit requires authorized durable setup owner operations",
    )
}

fn error(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn error_with_reason(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::JsonValue;
    use wefton_setup_rules::engine::{SetupStatus, setup_defaults};

    fn args() -> SetupFrontArgs {
        SetupFrontArgs {
            front: SetupFront::Machine,
            operation: None,
            lang: None,
            defaults: false,
            answers_file: None,
            confirm: false,
            json: true,
            runtime: None,
            variant: None,
            review: None,
            sandbox: None,
            name: None,
            id: None,
            target: None,
            overwrite: false,
            confirmed: false,
        }
    }
    fn input() -> SetupEvaluationInput {
        SetupEvaluationInput {
            answers: JsonValue::Object(Default::default()),
            defaults: setup_defaults(&host_path("/tmp/n01"), None),
            signed_in_runtimes: vec![],
            offered_runtimes: vec![],
            meaning_machine: None,
        }
    }
    fn package(status: PackageContextStatus) -> PackageContext {
        PackageContext { status, pid: 0 }
    }

    #[test]
    fn evaluates_without_committing() {
        let result = prepare_setup(
            &args(),
            &[],
            &package(PackageContextStatus::Unpackaged),
            &input(),
        )
        .unwrap();
        assert_eq!(result.status, SetupStatus::Questions);
    }
    #[test]
    fn refuses_packaged_or_unbound_answers_file() {
        assert_eq!(
            prepare_setup(
                &args(),
                &[],
                &package(PackageContextStatus::Packaged),
                &input()
            )
            .unwrap_err()
            .code,
            ErrorCode::Forbidden
        );
        let mut request = args();
        request.answers_file = Some(host_path("/data/answers.json"));
        assert_eq!(
            prepare_setup(
                &request,
                &[],
                &package(PackageContextStatus::Unpackaged),
                &input()
            )
            .unwrap_err()
            .code,
            ErrorCode::Unsupported
        );
    }
    #[test]
    fn legacy_variant_is_ignored_but_sandbox_still_binds() {
        let mut request = args();
        request.variant = Some(wefton_setup_rules::engine::SetupVariant::Browser);
        request.sandbox = Some(host_path("/data/custom-sandbox.json"));
        request.defaults = true;
        request.confirm = true;
        let result = prepare_setup(
            &request,
            &[],
            &package(PackageContextStatus::Unpackaged),
            &input(),
        )
        .unwrap();
        assert_eq!(result.answers.variant, input().defaults.variant);
        assert_eq!(
            result.answers.sandbox.as_deref(),
            Some(host_path("/data/custom-sandbox.json").to_str().unwrap())
        );
    }
    #[test]
    fn runtime_flag_binds_as_answer() {
        let mut request = args();
        request.runtime = Some("codex".into());
        request.defaults = true;
        request.confirm = true;
        let mut evaluation = input();
        evaluation.signed_in_runtimes = vec!["codex".into()];
        evaluation.offered_runtimes = vec!["codex".into()];
        let result = prepare_setup(
            &request,
            &[],
            &package(PackageContextStatus::Unpackaged),
            &evaluation,
        )
        .unwrap();
        assert_eq!(result.answers.runtime.as_deref(), Some("codex"));
        assert_ne!(result.status, SetupStatus::Invalid);
    }
    #[test]
    fn defaults_and_confirm_reach_engine_without_writing() {
        let mut request = args();
        request.defaults = true;
        request.confirm = true;
        let result = prepare_setup(
            &request,
            &[],
            &package(PackageContextStatus::Unpackaged),
            &input(),
        )
        .unwrap();
        assert_eq!(result.status, SetupStatus::PreparationRequired);
        assert_eq!(result.answers.confirm, Some(true));
    }
    #[test]
    fn commit_refuses_without_authority() {
        assert_eq!(unavailable().code, ErrorCode::Unsupported);
    }
}

#[cfg(test)]
pub(crate) fn host_path(unix: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        std::path::PathBuf::from(format!("C:{unix}"))
    } else {
        std::path::PathBuf::from(unix)
    }
}

pub fn validate_setup_target(
    data_dir: &std::path::Path,
    command: &std::path::Path,
) -> Result<(), WeftonError> {
    fn normalized(path: &std::path::Path) -> bool {
        path.is_absolute()
            && path.components().all(|c| {
                matches!(
                    c,
                    std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                        | std::path::Component::Normal(_)
                )
            })
    }
    if !normalized(data_dir) || !normalized(command) {
        return Err(error(
            ErrorCode::InvalidInput,
            "setup requires an absolute normalized data root and executable path",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod target_tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn rejects_relative_and_parent_paths() {
        let command = &*host_path("/opt/wefton");
        assert!(validate_setup_target(Path::new("relative"), command).is_err());
        assert!(validate_setup_target(Path::new("/a/../b"), command).is_err());
        assert!(validate_setup_target(&host_path("/tmp"), Path::new("relative")).is_err());
        assert!(validate_setup_target(&host_path("/tmp"), command).is_ok());
    }
}

pub trait SetupCommitWriter: Send + Sync {
    fn commit(
        &self,
        context: &std::path::Path,
        context_json: &str,
        sandbox: Option<&std::path::Path>,
        result: &SetupEngineResult,
    ) -> Result<(), WeftonError>;

    fn commit_with_expected(
        &self,
        context: &std::path::Path,
        context_json: &str,
        sandbox: Option<&std::path::Path>,
        result: &SetupEngineResult,
        expected: Option<wefton_state_ports::filesystem::EntryIdentity>,
    ) -> Result<(), WeftonError> {
        let _ = expected;
        self.commit(context, context_json, sandbox, result)
    }
}

pub(super) fn commit_setup(
    writer: Option<&dyn SetupCommitWriter>,
    result: &SetupEngineResult,
    installed_command: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, WeftonError> {
    use wefton_setup_rules::engine::SetupStatus;
    if result.status != SetupStatus::Ready || result.answers.confirm != Some(true) {
        return Err(error(
            ErrorCode::ApprovalRequired,
            "confirmed ready setup is required",
        ));
    }
    let data = result
        .resolved_data_dir
        .as_deref()
        .ok_or_else(|| error(ErrorCode::InvalidInput, "setup data directory is missing"))?;
    let root = std::path::Path::new(data);
    validate_setup_target(root, installed_command)?;
    crate::data_dir_check::check_data_dir(root).map_err(|r| r.to_wefton_error())?;
    if result.answers.data_dir.as_deref() != Some(data)
        || result
            .answers
            .confirmed_data_dir
            .as_deref()
            .is_some_and(|value| value != data)
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "setup data directory does not match confirmation",
        ));
    }
    let command = installed_command.to_str().ok_or_else(|| {
        error(
            ErrorCode::InvalidInput,
            "installed command path must be UTF-8",
        )
    })?;
    let sandbox = if result.answers.runtime.is_some() {
        let path = result.answers.sandbox.as_deref().ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "selected runtime needs a sandbox path",
            )
        })?;
        let path = std::path::Path::new(path);
        validate_setup_target(root, path)?;
        Some(path)
    } else {
        None
    };
    let context = root.join("context.json");
    let mut json = String::from("{\"installed_command\":");
    json_string(&mut json, command);
    json.push_str(",\"dataDir\":");
    json_string(&mut json, data);
    if let Some(path) = sandbox {
        json.push_str(",\"setupSandbox\":");
        json_string(
            &mut json,
            path.to_str()
                .ok_or_else(|| error(ErrorCode::InvalidInput, "sandbox path must be UTF-8"))?,
        );
    }
    json.push_str(",\"answers\":");
    json_answers(&mut json, &result.answers);
    json.push_str("}\n");
    let writer = writer.ok_or_else(|| {
        error(
            ErrorCode::Unsupported,
            "authorized durable setup writer and sandbox owner are unavailable",
        )
    })?;
    writer.commit(&context, &json, sandbox, result)?;
    let mut paths = vec![context];
    if let Some(path) = sandbox {
        paths.push(path.to_path_buf());
    }
    Ok(paths)
}

#[rustfmt::skip]
fn json_answers(out: &mut String, a: &wefton_setup_rules::engine::SetupAnswers) {
    use wefton_setup_rules::engine::OnOffChoice as O;
    fn opt(out: &mut String, s: Option<&str>) { if let Some(s) = s { json_string(out, s) } else { out.push_str("null") } }
    fn flag(out: &mut String, b: Option<bool>) { out.push_str(match b { Some(true) => "true", Some(false) => "false", None => "null" }); }
    fn choice(c: &O) -> &'static str { match c { O::On => "on", O::Off => "off" } }
    fn map(out: &mut String, m: &std::collections::BTreeMap<String, O>) { out.push('{'); for (i, (k, v)) in m.iter().enumerate() { if i > 0 { out.push(','); } json_string(out, k); out.push(':'); json_string(out, choice(v)); } out.push('}'); }
    out.push('{');
    for (i, (key, value)) in [("reviewMode", &a.review), ("dataDir", &a.data_dir), ("confirmedDataDir", &a.confirmed_data_dir), ("runtime", &a.runtime), ("sandbox", &a.sandbox), ("skillsTarget", &a.skills_target)].iter().enumerate() { if i > 0 { out.push(','); } json_string(out, key); out.push(':'); opt(out, value.as_deref()); }
    out.push_str(",\"allowApiKeyModels\":"); opt(out, a.allow_api_key_models.as_ref().map(choice));
    for (key, value) in [("confirm", a.confirm), ("useDefaults", a.use_defaults), ("environmentReady", a.environment_ready), ("skillsConfirmed", a.skills_confirmed), ("skillsOverwrite", a.skills_overwrite)] { out.push(','); json_string(out, key); out.push(':'); flag(out, value); }
    out.push_str(",\"loginRuntimes\":["); for (i, value) in a.login_runtimes.iter().enumerate() { if i > 0 { out.push(','); } json_string(out, value); } out.push(']');
    out.push_str(",\"runtimeOptions\":{"); for (i, (key, value)) in a.runtime_options.iter().enumerate() { if i > 0 { out.push(','); } json_string(out, key); out.push(':'); map(out, value); } out.push_str("}}");
}

fn json_string(out: &mut String, value: &str) {
    use std::fmt::Write;
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
pub(crate) mod commit_tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_foundation::core_error::JsonValue;
    use wefton_setup_rules::engine::{evaluate_setup, setup_defaults};

    #[derive(Default)]
    struct Writer {
        calls: Mutex<Vec<(String, Option<String>)>>,
        fail: bool,
    }
    impl SetupCommitWriter for Writer {
        fn commit(
            &self,
            _: &std::path::Path,
            json: &str,
            sandbox: Option<&std::path::Path>,
            _: &SetupEngineResult,
        ) -> Result<(), WeftonError> {
            if self.fail {
                return Err(error(ErrorCode::IoError, "write failed"));
            }
            self.calls.lock().unwrap().push((
                json.into(),
                sandbox.map(|p| p.to_string_lossy().into_owned()),
            ));
            Ok(())
        }
    }
    pub(crate) fn ready(runtime: bool) -> SetupEngineResult {
        let name = runtime.then_some("codex");
        let answers = [
            ("useDefaults", JsonValue::Bool(true)),
            ("confirm", JsonValue::Bool(true)),
            ("environmentReady", JsonValue::Bool(true)),
            ("skillsTarget", JsonValue::String("skip".into())),
            ("loginRuntimes", JsonValue::Array(vec![])),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v))
        .collect();
        let input = SetupEvaluationInput {
            answers: JsonValue::Object(answers),
            defaults: setup_defaults(&host_path("/data"), name),
            signed_in_runtimes: name.into_iter().map(str::to_string).collect(),
            offered_runtimes: name.into_iter().map(str::to_string).collect(),
            meaning_machine: None,
        };
        evaluate_setup(
            &input,
            wefton_feature_ports::setup::SetupScreen::Welcome,
            wefton_setup_rules::i18n::SetupLanguage::En,
        )
        .unwrap()
    }
    #[test]
    fn commit_writes_context_with_installed_command() {
        let writer = Writer::default();
        let paths = commit_setup(Some(&writer), &ready(true), &host_path("/bin/wefton")).unwrap();
        assert_eq!(
            paths,
            vec![
                host_path("/data").join("context.json"),
                host_path("/data").join("sandbox.json")
            ]
        );
        let calls = writer.calls.lock().unwrap();
        let expected = format!(
            "\"installed_command\":\"{}\"",
            host_path("/bin/wefton").display()
        );
        assert!(calls[0].0.contains(&expected));
        assert!(calls[0].0.contains("\"confirm\":true"));
        assert!(calls[0].0.contains("\"skillsTarget\":\"skip\""));
    }
    #[test]
    fn commit_writes_sandbox_only_for_ready_runtime() {
        let writer = Writer::default();
        let paths = commit_setup(Some(&writer), &ready(true), &host_path("/bin/wefton")).unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(
            writer.calls.lock().unwrap()[0].1.as_deref(),
            Some(host_path("/data").join("sandbox.json").to_str().unwrap())
        );
        let writer = Writer::default();
        assert!(commit_setup(Some(&writer), &ready(false), &host_path("/bin/wefton")).is_err());
        assert!(writer.calls.lock().unwrap().is_empty());
    }
    #[test]
    fn commit_creates_nothing_before_confirm() {
        let writer = Writer::default();
        let mut result = ready(true);
        result.answers.confirm = Some(false);
        assert!(commit_setup(Some(&writer), &result, &host_path("/bin/wefton")).is_err());
        assert!(writer.calls.lock().unwrap().is_empty());
    }
    #[test]
    fn commit_fails_closed_on_write_error() {
        let writer = Writer {
            fail: true,
            ..Writer::default()
        };
        assert_eq!(
            commit_setup(Some(&writer), &ready(true), &host_path("/bin/wefton"))
                .unwrap_err()
                .code,
            ErrorCode::IoError
        );
        assert!(writer.calls.lock().unwrap().is_empty());
    }
}

pub trait SetupSandboxOwner: Send + Sync {
    fn verify_existing(
        &self,
        path: &std::path::Path,
        result: &SetupEngineResult,
    ) -> Result<(), WeftonError>;
    fn initialize(
        &self,
        path: &std::path::Path,
        result: &SetupEngineResult,
    ) -> Result<(), WeftonError>;
}

pub struct BoundarySetupWriter {
    root: std::path::PathBuf,
    boundary: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    sandbox: Option<std::sync::Arc<dyn SetupSandboxOwner>>,
}

pub fn boundary_setup_writer(
    root: std::path::PathBuf,
    boundary: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    sandbox: Option<std::sync::Arc<dyn SetupSandboxOwner>>,
) -> Result<BoundarySetupWriter, WeftonError> {
    validate_setup_target(&root, &root)?;
    boundary.validate_for_launch()?;
    Ok(BoundarySetupWriter {
        root,
        boundary,
        sandbox,
    })
}

impl BoundarySetupWriter {
    fn commit_inner(
        &self,
        context: &std::path::Path,
        context_json: &str,
        sandbox: Option<&std::path::Path>,
        result: &SetupEngineResult,
        expected: Option<wefton_state_ports::filesystem::EntryIdentity>,
    ) -> Result<(), WeftonError> {
        if context != self.root.join("context.json") {
            return Err(error(
                ErrorCode::Forbidden,
                "context path is outside the bound setup root",
            ));
        }
        if sandbox.is_some() && self.sandbox.is_none() {
            return Err(error(
                ErrorCode::Unsupported,
                "authorized sandbox initialization owner is unavailable",
            ));
        }
        self.boundary.validate_for_launch()?;
        let mut initialize = false;
        if let (Some(path), Some(owner)) = (sandbox, self.sandbox.as_ref()) {
            if path != self.root.join("sandbox.json") {
                return Err(error(
                    ErrorCode::Forbidden,
                    "sandbox must be the bound root sandbox.json",
                ));
            }
            match self.boundary.stat(std::path::Path::new("sandbox.json"))? {
                Some(_) => owner.verify_existing(path, result)?,
                None => initialize = true,
            }
        }
        let destination = std::path::Path::new("context.json");
        let replacing = if sandbox.is_none() || !initialize {
            expected
        } else {
            None
        };
        let mut target = match &replacing {
            Some(id) => self
                .boundary
                .acquire_owned(destination, id, "setup-context")?,
            None => self.boundary.new_child_destination(destination)?,
        };
        let (_, mut owned) = wefton_state_ports::filesystem::setup_stage(
            self.boundary.as_ref(),
            std::path::Path::new(""),
            context_json.as_bytes(),
        )?;
        if let Err(failure) =
            wefton_state_ports::filesystem::rename_setup(owned.as_mut(), target.as_mut())
        {
            let _ = owned.remove();
            return Err(failure);
        }
        if let Err(failure) = owned.sync() {
            if replacing.is_some() {
                return Err(error_with_reason(
                    failure.code,
                    "updated context.json durability unconfirmed; inspect context before retrying / 已更新的 context.json 耐久性未確認；請檢查後重試",
                    "setup_context_durability_unconfirmed",
                ));
            }
            let message = if owned.remove().is_ok() {
                "context.json could not be made durable; it was removed; retry setup"
            } else {
                "context.json could not be made durable and its removal could not be confirmed durable; inspect context before retrying"
            };
            return Err(error(failure.code, message));
        }
        if let (Some(path), Some(owner)) = (sandbox, self.sandbox.as_ref())
            && initialize
            && owner.initialize(path, result).is_err()
        {
            let message = if owned.remove().is_ok() {
                "sandbox initialization failed; context.json was removed; inspect sandbox before retrying"
            } else {
                "sandbox initialization failed and context.json rollback could not be confirmed durable; inspect context and sandbox before retrying"
            };
            return Err(error(ErrorCode::IoError, message));
        }
        Ok(())
    }
}

impl SetupCommitWriter for BoundarySetupWriter {
    fn commit(
        &self,
        context: &std::path::Path,
        context_json: &str,
        sandbox: Option<&std::path::Path>,
        result: &SetupEngineResult,
    ) -> Result<(), WeftonError> {
        self.commit_inner(context, context_json, sandbox, result, None)
    }

    fn commit_with_expected(
        &self,
        context: &std::path::Path,
        context_json: &str,
        sandbox: Option<&std::path::Path>,
        result: &SetupEngineResult,
        expected: Option<wefton_state_ports::filesystem::EntryIdentity>,
    ) -> Result<(), WeftonError> {
        self.commit_inner(context, context_json, sandbox, result, expected)
    }
}

#[cfg(test)]
pub(crate) mod boundary_tests {
    use super::*;
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
    };
    use wefton_state_ports::filesystem::*;
    type E = WeftonError;
    pub(crate) fn id() -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::File,
        }
    }
    #[derive(Clone, Default)]
    struct Boundary(Arc<Mutex<Vec<String>>>, bool);
    pub(crate) struct Entry(pub(crate) Arc<Mutex<Vec<String>>>, pub(crate) bool);
    struct Destination;
    impl RenameDestination for Entry {}
    impl RenameDestination for Destination {}
    impl OwnedEntry for Entry {
        fn identity(&self) -> EntryIdentity {
            id()
        }
        fn write(&mut self, _: &[u8], _: u32) -> Result<(), E> {
            unreachable!()
        }
        fn rename(&mut self, _: &mut dyn RenameDestination) -> Result<(), E> {
            self.0.lock().unwrap().push("context.json".into());
            Ok(())
        }
        fn sync(&mut self) -> Result<(), E> {
            // Inject the durability fault after publication. The staging
            // sync must complete first, with no final file visible yet.
            if self.0.lock().unwrap().is_empty() {
                return Ok(());
            }
            self.0.lock().unwrap().push("sync".into());
            if self.1 {
                return Err(error(ErrorCode::IoError, "sync refused"));
            }
            Ok(())
        }
        fn remove(self: Box<Self>) -> Result<(), E> {
            self.0.lock().unwrap().clear();
            Ok(())
        }
    }
    impl FilesystemBoundary for Boundary {
        fn identity(&self) -> EntryIdentity {
            id()
        }
        fn validate_for_launch(&self) -> Result<(), E> {
            Ok(())
        }
        fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, E> {
            unreachable!()
        }
        fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, E> {
            Ok(None)
        }
        fn list(&self, _: &Path) -> Result<Vec<PathBuf>, E> {
            unreachable!()
        }
        fn read(&self, _: &Path) -> Result<Vec<u8>, E> {
            unreachable!()
        }
        fn create_file(&self, _: &Path, _: &[u8], mode: u32) -> Result<Box<dyn OwnedEntry>, E> {
            assert_eq!(mode, 0o600);
            if self
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|item| item == "stage exists")
            {
                return Err(error_with_reason(
                    ErrorCode::Conflict,
                    "entry already exists",
                    "EEXIST",
                ));
            }
            Ok(Box::new(Entry(self.0.clone(), self.1)))
        }
        fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, E> {
            unreachable!()
        }
        fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, E> {
            unreachable!()
        }
        fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), E> {
            unreachable!()
        }
        fn remove_link(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn remove_tree(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn acquire_owned(
            &self,
            _: &Path,
            _: &EntryIdentity,
            _: &str,
        ) -> Result<Box<dyn OwnedEntry>, E> {
            unreachable!()
        }
        fn new_child_destination(&self, _: &Path) -> Result<Box<dyn RenameDestination>, E> {
            Ok(Box::new(Destination))
        }
        fn close(self: Box<Self>) -> Result<(), E> {
            Ok(())
        }
    }
    struct RecordingSandbox(Arc<Mutex<Vec<String>>>);
    impl SetupSandboxOwner for RecordingSandbox {
        fn verify_existing(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            unreachable!()
        }
        fn initialize(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            self.0.lock().unwrap().push("sandbox".into());
            Ok(())
        }
    }
    struct FailingSandbox;
    impl SetupSandboxOwner for FailingSandbox {
        fn verify_existing(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            unreachable!()
        }
        fn initialize(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            Err(error(ErrorCode::IoError, "failed"))
        }
    }
    #[test]
    fn setup_commit_refuses_exclusive_stage_collision_and_retries() {
        let boundary = Boundary::default();
        boundary.0.lock().unwrap().push("stage exists".into());
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary.clone()),
            Some(Arc::new(RecordingSandbox(boundary.0.clone()))),
        )
        .unwrap();
        let attempt = || {
            commit_setup(
                Some(&writer),
                &super::commit_tests::ready(true),
                &host_path("/bin/wefton"),
            )
        };
        let failure = attempt().unwrap_err();
        assert_eq!(failure.code, ErrorCode::Conflict);
        assert_eq!(*boundary.0.lock().unwrap(), vec!["stage exists"]);
        boundary.0.lock().unwrap().clear();
        attempt().unwrap();
        assert_eq!(
            *boundary.0.lock().unwrap(),
            vec!["context.json", "sync", "sandbox"]
        );
    }
    #[test]
    fn boundary_writer_removes_context_on_sandbox_failure() {
        let boundary = Boundary::default();
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary.clone()),
            Some(Arc::new(FailingSandbox)),
        )
        .unwrap();
        let result = commit_setup(
            Some(&writer),
            &super::commit_tests::ready(true),
            &host_path("/bin/wefton"),
        )
        .unwrap_err();
        assert!(result.message.contains("context.json was removed"));
        assert!(boundary.0.lock().unwrap().is_empty());
    }

    #[test]
    fn boundary_writer_syncs_file_and_parent_before_sandbox_init() {
        let boundary = Boundary::default();
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary.clone()),
            Some(Arc::new(RecordingSandbox(boundary.0.clone()))),
        )
        .unwrap();
        commit_setup(
            Some(&writer),
            &super::commit_tests::ready(true),
            &host_path("/bin/wefton"),
        )
        .unwrap();
        assert_eq!(
            *boundary.0.lock().unwrap(),
            vec!["context.json", "sync", "sandbox"]
        );
    }

    #[test]
    fn boundary_writer_sync_failure_is_an_error_and_removes_context() {
        let boundary = Boundary(Arc::default(), true);
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary.clone()),
            Some(Arc::new(RecordingSandbox(boundary.0.clone()))),
        )
        .unwrap();
        let failure = commit_setup(
            Some(&writer),
            &super::commit_tests::ready(true),
            &host_path("/bin/wefton"),
        )
        .unwrap_err();
        assert!(failure.message.contains("could not be made durable"));
        assert!(
            boundary.0.lock().unwrap().is_empty(),
            "context.json removed, sandbox untouched"
        );
    }

    pub(crate) struct ExistingSandbox;
    impl SetupSandboxOwner for ExistingSandbox {
        fn verify_existing(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            Ok(())
        }
        fn initialize(&self, _: &Path, _: &SetupEngineResult) -> Result<(), E> {
            unreachable!()
        }
    }

    #[derive(Clone)]
    struct ReplacingBoundary {
        current: EntryIdentity,
        sync_fails: bool,
    }
    impl FilesystemBoundary for ReplacingBoundary {
        fn identity(&self) -> EntryIdentity {
            id()
        }
        fn validate_for_launch(&self) -> Result<(), E> {
            Ok(())
        }
        fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, E> {
            unreachable!()
        }
        fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, E> {
            Ok(Some(self.current.clone()))
        }
        fn list(&self, _: &Path) -> Result<Vec<PathBuf>, E> {
            unreachable!()
        }
        fn read(&self, _: &Path) -> Result<Vec<u8>, E> {
            unreachable!()
        }
        fn create_file(&self, _: &Path, _: &[u8], mode: u32) -> Result<Box<dyn OwnedEntry>, E> {
            assert_eq!(mode, 0o600);
            Ok(Box::new(Entry(Arc::default(), self.sync_fails)))
        }
        fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, E> {
            unreachable!()
        }
        fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, E> {
            unreachable!()
        }
        fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), E> {
            unreachable!()
        }
        fn remove_link(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn remove_tree(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn acquire_owned(
            &self,
            _: &Path,
            expected: &EntryIdentity,
            _: &str,
        ) -> Result<Box<dyn OwnedEntry>, E> {
            if expected != &self.current {
                return Err(error(ErrorCode::Forbidden, "context replacement raced"));
            }
            Ok(Box::new(Entry(Arc::default(), false)))
        }
        fn new_child_destination(&self, _: &Path) -> Result<Box<dyn RenameDestination>, E> {
            unreachable!()
        }
        fn close(self: Box<Self>) -> Result<(), E> {
            Ok(())
        }
    }

    #[test]
    fn replacement_durability_failure_is_bilingual_with_stable_code() {
        let boundary = ReplacingBoundary {
            current: id(),
            sync_fails: true,
        };
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary),
            Some(Arc::new(ExistingSandbox)),
        )
        .unwrap();
        let failure = writer
            .commit_with_expected(
                &host_path("/data/context.json"),
                "{}",
                Some(host_path("/data/sandbox.json").as_path()),
                &super::commit_tests::ready(true),
                Some(id()),
            )
            .unwrap_err();
        assert!(failure.message.contains("durability unconfirmed"));
        assert!(!failure.message.is_ascii());
        assert_eq!(
            failure.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "setup_context_durability_unconfirmed".into()
            ))
        );
    }

    #[test]
    fn overlapping_sign_in_update_with_stale_identity_fails() {
        let first = EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::File,
        };
        let second = EntryIdentity {
            device: 1,
            inode: 2,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::File,
        };
        let boundary = ReplacingBoundary {
            current: first.clone(),
            sync_fails: false,
        };
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary),
            Some(Arc::new(ExistingSandbox)),
        )
        .unwrap();
        writer
            .commit_with_expected(
                &host_path("/data/context.json"),
                "{}",
                Some(host_path("/data/sandbox.json").as_path()),
                &super::commit_tests::ready(true),
                Some(first),
            )
            .unwrap();
        let boundary = ReplacingBoundary {
            current: second,
            sync_fails: false,
        };
        let writer = boundary_setup_writer(
            host_path("/data"),
            Arc::new(boundary),
            Some(Arc::new(ExistingSandbox)),
        )
        .unwrap();
        let stale = EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::File,
        };
        assert!(
            writer
                .commit_with_expected(
                    &host_path("/data/context.json"),
                    "{}",
                    Some(host_path("/data/sandbox.json").as_path()),
                    &super::commit_tests::ready(true),
                    Some(stale),
                )
                .is_err()
        );
    }
}
