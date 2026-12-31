//! The git identity a worker commits with. The host gives it: the user's
//! own name and email from the project's repository, or a clear wefton
//! identity that names the agent. Creation writes it into the fresh
//! tree's local config, and every launch passes it as author and
//! committer variables, which git prefers over any config file: what
//! the agent writes into its tree's settings decides nothing. Nothing
//! is ever read back from a file the agent can write.

use std::collections::BTreeMap;
use std::path::Path;

/// A commit identity: display name plus email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    /// Display name (`user.name`).
    pub name: String,
    /// Email address (`user.email`).
    pub email: String,
}

impl GitIdentity {
    /// Whether both halves are present after cleaning.
    pub fn is_complete(&self) -> bool {
        !self.name.is_empty() && !self.email.is_empty()
    }
}

/// Clean a configured value: trimmed, one line, no control
/// characters, bounded. `None` when nothing usable remains.
pub fn sanitize(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Clean an agent id or name for the fallback identity: the opaque id
/// passes through; anything else keeps its safe characters. Leading
/// dots and dashes go, so the result stays a usable email local part.
pub fn sanitize_agent(agent: &str) -> String {
    let kept: String = agent
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(128)
        .collect();
    let kept = kept.trim_start_matches(['.', '-']);
    if kept.is_empty() {
        "worker".to_string()
    } else {
        kept.to_string()
    }
}

/// The wefton fallback identity, naming the agent. Used when the
/// project's configuration names no usable identity of its own.
pub fn wefton_identity(agent: &str) -> GitIdentity {
    let agent = sanitize_agent(agent);
    GitIdentity {
        name: format!("wefton worker {agent}"),
        email: format!("{agent}@wefton.invalid"),
    }
}

/// Read the user's own identity from the project's configuration: the
/// effective `user.name` and `user.email` for `repo`, exactly as the
/// user's own commits there would carry them. Returns `None` unless
/// both halves are present and clean. The repository read is confined
/// and sees the repository's settings only; the person's own settings
/// are read separately through `git config --global`, which touches no
/// repository and so runs directly.
pub fn read_project_identity(
    runner: &dyn crate::process::GitRunPort,
    repo: &Path,
    host_env: &BTreeMap<String, String>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitIdentity> {
    // No GIT_* overrides: the read must see the same configuration
    // the user's own git would (repository, home and system).
    let mut env = BTreeMap::new();
    for key in [
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "COMSPEC",
        "windir",
        "TEMP",
        "TMP",
        "TMPDIR",
        "HOME",
        "XDG_CONFIG_HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemDrive",
    ] {
        if let Some(value) = host_env.get(key) {
            env.insert(key.to_string(), value.clone());
        }
    }
    let name = read_config(runner, repo, &env, "user.name", whose)
        .or_else(|| read_config_global(runner, repo, &env, "user.name", whose))?;
    let email = read_config(runner, repo, &env, "user.email", whose)
        .or_else(|| read_config_global(runner, repo, &env, "user.email", whose))?;
    Some(GitIdentity { name, email })
}

fn read_config(
    runner: &dyn crate::process::GitRunPort,
    repo: &Path,
    env: &BTreeMap<String, String>,
    key: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let out = runner
        .run_git(
            repo,
            &["config".into(), key.into()],
            &env_for_config(env),
            None,
            whose,
        )
        .ok()?;
    if out.exit_code != 0 {
        return None;
    }
    sanitize(std::str::from_utf8(&out.stdout).ok()?.trim())
}

fn read_config_global(
    runner: &dyn crate::process::GitRunPort,
    repo: &Path,
    env: &BTreeMap<String, String>,
    key: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let out = runner
        .run_git(
            repo,
            &["config".into(), "--global".into(), key.into()],
            &env_for_config(env),
            None,
            whose,
        )
        .ok()?;
    if out.exit_code != 0 {
        return None;
    }
    sanitize(std::str::from_utf8(&out.stdout).ok()?.trim())
}

fn env_for_config(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = env.clone();
    env.retain(|key, _| !key.starts_with("GIT_"));
    env
}

/// Resolve the identity a fresh tree for `agent` starts with: the
/// user's own from the source project's configuration, or the wefton
/// fallback naming the agent.
pub fn resolve_for_tree(
    runner: &dyn crate::process::GitRunPort,
    source_repo: &Path,
    host_env: &BTreeMap<String, String>,
    agent: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> GitIdentity {
    read_project_identity(runner, source_repo, host_env, whose)
        .unwrap_or_else(|| wefton_identity(agent))
}

/// The `[user]` block for a fresh tree's local config.
pub fn config_block(identity: &GitIdentity) -> String {
    format!(
        "[user]\n\tname = {}\n\temail = {}\n",
        config_value(&identity.name),
        config_value(&identity.email)
    )
}

/// Escape a value for a git config file.
fn config_value(value: &str) -> String {
    if value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"@._+-/ ".contains(&b))
        && !value.starts_with(' ')
        && !value.starts_with('#')
        && !value.starts_with(';')
    {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// The git variables of a sandbox: author and committer, and no signing
/// (the sandbox holds no key). They are laid over the environment last.
pub fn launch_env(identity: &GitIdentity) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for role in ["AUTHOR", "COMMITTER"] {
        env.insert(format!("GIT_{role}_NAME"), identity.name.clone());
        env.insert(format!("GIT_{role}_EMAIL"), identity.email.clone());
    }
    for (index, key) in ["commit.gpgsign", "tag.gpgsign"].into_iter().enumerate() {
        env.insert(format!("GIT_CONFIG_KEY_{index}"), key.to_owned());
        env.insert(format!("GIT_CONFIG_VALUE_{index}"), "false".to_owned());
    }
    env.insert("GIT_CONFIG_COUNT".to_owned(), "2".to_owned());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_plain_values_and_rejects_controls() {
        assert_eq!(sanitize(" Ada "), Some("Ada".to_string()));
        assert_eq!(sanitize(""), None);
        assert_eq!(sanitize("   "), None);
        assert_eq!(sanitize("a\nb"), None);
        assert_eq!(sanitize("a\tb"), None);
        assert_eq!(sanitize(&"x".repeat(257)), None);
    }

    #[test]
    fn fallback_names_the_agent_and_stays_safe() {
        let identity = wefton_identity("agent_9f2c");
        assert_eq!(identity.name, "wefton worker agent_9f2c");
        assert_eq!(identity.email, "agent_9f2c@wefton.invalid");
        assert!(identity.is_complete());
        let identity = wefton_identity("../../x\ny");
        assert_eq!(identity.name, "wefton worker xy");
        assert_eq!(identity.email, "xy@wefton.invalid");
        assert_eq!(wefton_identity("").name, "wefton worker worker");
    }

    #[test]
    fn config_block_keeps_quoting_for_unusual_values() {
        let block = config_block(&GitIdentity {
            name: "O'Brien; #lead".into(),
            email: "o'brien@example.com".into(),
        });
        assert!(
            block.starts_with("[user]\n\tname = \"O'Brien; #lead\"\n"),
            "{block}"
        );
    }

    #[test]
    fn launch_env_names_both_halves_twice_and_turns_signing_off() {
        let env = launch_env(&GitIdentity {
            name: "Ada".into(),
            email: "ada@example.com".into(),
        });
        assert_eq!(env["GIT_AUTHOR_NAME"], "Ada");
        assert_eq!(env["GIT_AUTHOR_EMAIL"], "ada@example.com");
        assert_eq!(env["GIT_COMMITTER_NAME"], "Ada");
        assert_eq!(env["GIT_COMMITTER_EMAIL"], "ada@example.com");
        assert_eq!(env["GIT_CONFIG_COUNT"], "2");
        assert_eq!(env["GIT_CONFIG_VALUE_0"], "false");
    }
}
