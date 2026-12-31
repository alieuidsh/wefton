use super::env::{CanonicalEnv, PROXY_ENV_NAMES, absolute_windows_path};
use super::{TRUST_WORKSPACE_FLAG, check_windows_argv, file_stem_lower, refusal};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub const MUSE_PROMPT_SLOT: &str = "{prompt}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuseOneShotRequest {
    pub role: String,
    pub work_access: String,
    pub program: String,
    pub argv_template: Vec<String>,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub copy_root: std::path::PathBuf,
    pub proxy_required: bool,
}

pub struct CheckedMuseOneShot {
    program: String,
    argv: Vec<String>,
    cwd: std::path::PathBuf,
    env: CanonicalEnv,
}

impl std::fmt::Debug for CheckedMuseOneShot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedMuseOneShot")
            .field("program", &self.program)
            .field("argc", &self.argv.len())
            .field("cwd", &self.cwd)
            .field("env_names", &self.env.names())
            .finish_non_exhaustive()
    }
}

pub fn check_muse_oneshot(
    request: &MuseOneShotRequest,
    env: CanonicalEnv,
) -> Result<CheckedMuseOneShot, WeftonError> {
    if request.argv.iter().any(|arg| arg == TRUST_WORKSPACE_FLAG)
        && (request.role != "reviewer" || request.cwd != request.copy_root)
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "trust_workspace_denied",
            "--trust-workspace is consent only to the verified pinned archive",
        ));
    }
    if request.role != "reviewer" {
        return Err(refusal(
            ErrorCode::Forbidden,
            "muse_reviewer_only",
            "Windows Muse one-shot runs only as reviewer",
        ));
    }
    if request.work_access != "rw" {
        return Err(refusal(
            ErrorCode::Forbidden,
            "muse_work_access_denied",
            "Windows Muse one-shot seals the reviewer rw shape",
        ));
    }
    let cwd_text = request.cwd.to_string_lossy();
    if !absolute_windows_path(&cwd_text) || request.cwd != request.copy_root {
        return Err(refusal(
            ErrorCode::Forbidden,
            "muse_copy_denied",
            "Windows Muse one-shot runs only at the verified pinned copy",
        ));
    }
    if request.program.is_empty() || !absolute_windows_path(&request.program) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_program_denied",
            "the Muse program is not an absolute Windows executable",
        ));
    }
    let scripted = ["ps1", "cmd", "bat", "vbs", "vbe", "jse", "wsf", "msc"];
    let extension = request
        .program
        .rsplit(['\\', '/', '.'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if request.program.contains('.') && scripted.iter().any(|banned| extension == *banned) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_program_denied",
            "the Muse program is never a script launcher",
        ));
    }
    if file_stem_lower(&request.program) == "node" {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_program_denied",
            "the Muse distribution has no node launcher",
        ));
    }
    if request.argv_template.len() != request.argv.len() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_argv_mismatch",
            "the Muse argv does not match its pinned template",
        ));
    }
    let mut slots = 0usize;
    for (template, actual) in request.argv_template.iter().zip(request.argv.iter()) {
        if template == MUSE_PROMPT_SLOT {
            slots += 1;
            if actual.is_empty() {
                return Err(refusal(
                    ErrorCode::InvalidInput,
                    "muse_prompt_denied",
                    "the Muse prompt slot is empty",
                ));
            }
        } else if template != actual {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "muse_argv_mismatch",
                "the Muse argv does not match its pinned template",
            ));
        }
    }
    if slots != 1 {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_argv_mismatch",
            "the Muse template carries exactly one prompt slot",
        ));
    }
    check_windows_argv(&request.program, &request.argv)?;
    let key_name = wefton_transports::windows_login::META_API_KEY_NAME;
    if !env.has(key_name) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_key_missing",
            "the Muse invocation needs its typed protected key",
        ));
    }
    let trio_present = PROXY_ENV_NAMES.iter().all(|name| env.has(name));
    if request.proxy_required != trio_present {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "muse_proxy_mismatch",
            "the Muse proxy block matches its network posture exactly",
        ));
    }
    Ok(CheckedMuseOneShot {
        program: request.program.clone(),
        argv: request.argv.clone(),
        cwd: request.cwd.clone(),
        env,
    })
}
