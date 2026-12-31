//! OS access check under an agent token, without a process (WIN-RESTRICTED-TOKEN-SPEC 3.5).
//!
//! The token is the 2.2 shape: this process's token, `DISABLE_MAX_PRIVILEGE`, restricting SIDs
//! `[A, E, L?, RESTRICTED, Users, Everyone]` (U1 proven on 26200.8246), low integrity.
//! It is an identification-level token used only by `AccessCheck`; nothing is spawned.

use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

use crate::win_launch_env::{Access, AccessDecision, AccessProbe};

pub const RESTRICTED_SID: &str = "S-1-5-12";
pub const USERS_SID: &str = "S-1-5-32-545";
pub const EVERYONE_SID: &str = "S-1-1-0";
pub const LOW_INTEGRITY_SID: &str = "S-1-16-4096";

/// Which entry of the restricting list a SID is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidRole {
    Agent,
    Environment,
    Login,
    Restricted,
    Users,
    Everyone,
}

impl SidRole {
    pub fn granted_rule(self) -> &'static str {
        match self {
            SidRole::Agent => "granted_by_agent_sid",
            SidRole::Environment => "granted_by_environment_sid",
            SidRole::Login => "granted_by_login_sid",
            SidRole::Restricted => "granted_by_restricted_sid",
            SidRole::Users => "granted_by_users_sid",
            SidRole::Everyone => "granted_by_everyone_sid",
        }
    }
}

/// The restricting list of one agent token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTokenProbe {
    sids: Vec<(SidRole, String)>,
}

impl AgentTokenProbe {
    /// The agent token of spec 2.2. `agent` and `environment` are wefton-minted SIDs
    /// (`S-1-5-21-<i1>-<i2>-<i3>-<rid>`); they come from the SID ledger.
    pub fn for_agent(
        agent: &str,
        environment: &str,
        login: Option<&str>,
    ) -> Result<Self, WeftonError> {
        let mut sids = vec![
            (SidRole::Agent, checked_sid("agent_sid", agent)?),
            (SidRole::Environment, checked_sid("env_sid", environment)?),
        ];
        if let Some(login) = login {
            sids.push((SidRole::Login, checked_sid("login_sid", login)?));
        }
        sids.extend(Self::well_known_only().sids);
        Ok(Self { sids })
    }

    /// The part of every agent token that does not depend on minted SIDs. What it can read,
    /// every agent can read (setup uses it for PATH entries).
    pub fn well_known_only() -> Self {
        Self {
            sids: vec![
                (SidRole::Restricted, RESTRICTED_SID.to_owned()),
                (SidRole::Users, USERS_SID.to_owned()),
                (SidRole::Everyone, EVERYONE_SID.to_owned()),
            ],
        }
    }

    pub fn restricting_sids(&self) -> Vec<&str> {
        self.sids.iter().map(|(_, sid)| sid.as_str()).collect()
    }
}

/// Accepts only install-shaped SIDs: `S-1-5-21-` and four decimal 32-bit parts.
pub fn checked_sid(field: &str, text: &str) -> Result<String, WeftonError> {
    let parts: Vec<&str> = text
        .strip_prefix("S-1-5-21-")
        .unwrap_or("")
        .split('-')
        .collect();
    let valid = parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 10
                && part.bytes().all(|b| b.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        });
    if valid {
        return Ok(text.to_owned());
    }
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_owned(), JsonValue::String("sid_invalid".into()));
    details.insert("field".to_owned(), JsonValue::String(field.to_owned()));
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String("SID 格式不符：必須是 S-1-5-21-<i1>-<i2>-<i3>-<rid>".into()),
    );
    Err(wefton_error(
        ErrorCode::InvalidInput,
        "the SID must be S-1-5-21-<i1>-<i2>-<i3>-<rid> / SID 格式不符：必須是 S-1-5-21-<i1>-<i2>-<i3>-<rid>",
        &details,
        &held_value_registry(),
    ))
}

impl AccessProbe for AgentTokenProbe {
    fn check(&self, path: &Path, access: Access) -> Result<AccessDecision, WeftonError> {
        #[cfg(windows)]
        {
            imp::decide(&self.sids, path, access)
        }
        #[cfg(not(windows))]
        {
            let _ = (path, access);
            Err(windows_only())
        }
    }
}

/// Whether this process's token is elevated (reported by `sandbox explain`; the launch refusal
/// `elevated_session` belongs to the spawn primitive).
pub fn base_token_elevated() -> Result<bool, WeftonError> {
    #[cfg(windows)]
    {
        imp::elevated()
    }
    #[cfg(not(windows))]
    {
        Err(windows_only())
    }
}

#[cfg(not(windows))]
fn windows_only() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_owned(),
        JsonValue::String("windows_only".into()),
    );
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String("代理身分的存取檢查僅適用於 Windows".into()),
    );
    wefton_error(
        ErrorCode::Unsupported,
        "the agent-token access check is available on Windows only / 代理身分的存取檢查僅適用於 Windows",
        &details,
        &held_value_registry(),
    )
}

#[cfg(windows)]
#[path = "win_agent_token_win.rs"]
mod imp;
