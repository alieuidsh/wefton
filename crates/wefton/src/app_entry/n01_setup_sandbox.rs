use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_isolation_backends::init_native;
use wefton_setup::front::n01_front::SetupSandboxOwner;
use wefton_setup_rules::engine::SetupEngineResult;

const RERUN: &str = "re-run `wefton setup`";

fn refuse(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn invalid(field: &str, problem: &str) -> WeftonError {
    refuse(
        ErrorCode::InvalidInput,
        &format!("sandbox.json field `{field}` {problem}; {RERUN}"),
    )
}

pub(crate) struct RecordedSandboxOwner {
    root: PathBuf,
}

impl RecordedSandboxOwner {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl SetupSandboxOwner for RecordedSandboxOwner {
    fn verify_existing(&self, path: &Path, _result: &SetupEngineResult) -> Result<(), WeftonError> {
        if path != self.root.join("sandbox.json") {
            return Err(refuse(
                ErrorCode::Forbidden,
                "sandbox must be the bound root sandbox.json",
            ));
        }
        let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(path, 64 * 1024)
            .map_err(|_| {
                refuse(
                    ErrorCode::NotFound,
                    &format!("sandbox.json could not be read; {RERUN}"),
                )
            })?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
            refuse(
                ErrorCode::InvalidInput,
                &format!("sandbox.json is not valid JSON; {RERUN}"),
            )
        })?;
        let object = value.as_object().ok_or_else(|| {
            refuse(
                ErrorCode::InvalidInput,
                &format!("sandbox.json is not a JSON object; {RERUN}"),
            )
        })?;
        super::n01_project::check_sandbox_network(&value)?;
        let text = |key: &str| object.get(key).and_then(serde_json::Value::as_str);
        if text("kind") != Some("container") {
            return Err(invalid("kind", "must be \"container\""));
        }
        let Some((runtime, binary)) = text("runtime")
            .and_then(|runtime| init_native::linux_binary(runtime).map(|binary| (runtime, binary)))
        else {
            return Err(invalid("runtime", "must be \"bubblewrap\""));
        };
        let executable = text("executable")
            .map(Path::new)
            .filter(|executable| executable.is_absolute())
            .ok_or_else(|| invalid("executable", "must be an absolute path"))?;
        let Ok(meta) = std::fs::metadata(executable) else {
            return Err(refuse(
                ErrorCode::NotFound,
                &format!("sandbox.json field `executable` is not an existing file; {RERUN}"),
            ));
        };
        if !meta.is_file() {
            return Err(refuse(
                ErrorCode::NotFound,
                &format!("sandbox.json field `executable` is not an existing file; {RERUN}"),
            ));
        }

        if executable.file_name().and_then(|name| name.to_str()) != Some(binary) {
            return Err(invalid(
                "executable",
                &format!("must be the `{binary}` binary for runtime `{runtime}`"),
            ));
        }
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(invalid("executable", "is not executable"));
        }
        if !init_native::version_runs(executable) {
            return Err(invalid(
                "executable",
                "does not run `--version` successfully",
            ));
        }
        Ok(())
    }

    fn initialize(&self, _path: &Path, _result: &SetupEngineResult) -> Result<(), WeftonError> {
        Err(refuse(
            ErrorCode::Unsupported,
            "sandbox.json is missing; run `wefton setup` first",
        ))
    }
}

#[cfg(test)]
#[path = "n01_setup_sandbox_tests.rs"]
mod tests;
