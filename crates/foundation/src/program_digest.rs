//! The program a command names, found the way a shell would, with the digest
//! of its bytes.

use std::path::PathBuf;

/// Largest program either side reads: the approval records the digest of at
/// most this many bytes, and a start refuses anything larger instead of
/// loading it into the turn host.
pub const MAX_PROGRAM_BYTES: u64 = 512 * 1024 * 1024;

/// `None` when no executable file of at most `max_bytes` answers to
/// `command`. Relative search entries are skipped.
#[must_use]
pub fn resolve(command: &str, max_bytes: u64) -> Option<(String, String)> {
    let candidates: Vec<PathBuf> = if command.starts_with('/') {
        vec![command.into()]
    } else {
        std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .filter(|dir| dir.is_absolute())
                    .map(|dir| dir.join(command))
                    .collect()
            })
            .unwrap_or_default()
    };
    for candidate in candidates {
        let Ok(file) = candidate.canonicalize() else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt as _;
            meta.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = true;
        if !meta.is_file() || !executable || meta.len() > max_bytes {
            continue;
        }
        let bytes = std::fs::read(&file).ok()?;
        return Some((file.to_str()?.to_string(), crate::sha256_hex(&bytes)));
    }
    None
}

/// Refuse a tool server that would hold secrets and the project together:
/// any environment value (or file) of the person on one side, the turn's
/// project on the other. No reading of arguments can tell agent code from
/// data — glued flags, clusters, `..` climbs, and `=` payloads all pass a
/// text guard — so the shape itself is refused instead: a server with
/// secrets never sees the project (`/work` is not mounted for it), and one
/// that sees the project is given no secrets. Then code the agent can edit
/// can never run with the person's secrets, whatever program the server
/// is. The one refusal the propose, the approve, and the start all call,
/// so the three can never disagree; the sentence names both halves and
/// which of the two to take away.
pub fn refuse_secret_with_project(
    has_secret: bool,
    sees_project: bool,
) -> Result<(), &'static str> {
    const DENIED: &str = "a tool server takes secrets or the project, never both; take away either the secrets (--env) or the project access (--project-access none)";
    if has_secret && sees_project {
        Err(DENIED)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::refuse_secret_with_project;

    /// Both halves together refuse, whatever the program is; each half
    /// alone, and neither, passes. The propose, the approve, and the start
    /// share this one refusal.
    #[test]
    fn secrets_and_project_together_refuse_and_each_alone_passes() {
        assert!(refuse_secret_with_project(true, true).is_err());
        assert!(refuse_secret_with_project(true, false).is_ok());
        assert!(refuse_secret_with_project(false, true).is_ok());
        assert!(refuse_secret_with_project(false, false).is_ok());
        // The one sentence names both halves and which of the two to take
        // away.
        let refused = refuse_secret_with_project(true, true).unwrap_err();
        assert!(
            refused.contains("--env") && refused.contains("--project-access"),
            "{refused}"
        );
    }
}
