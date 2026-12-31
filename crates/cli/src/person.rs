//! The one decision 'is this a person on the host', and its result as a type.
//!
//! Every person-only act (restore, update, setup, keys, admission,
//! project move, uninstall, sign-in, person-only settings) asks
//! [`admit_person`], and the act takes the returned [`Person`]: what
//! does not ask does not compile. The type itself lives in
//! `wefton-foundation` so store writers can demand it without a
//! layer edge to here; only this module mints it. A call over MCP
//! (both surfaces) or over a sandbox turn channel is never a person,
//! whatever the actor flag says; neither is a bound agent, a broken
//! binding, or a sandboxed process. An unbound process on the host
//! with the person's own shell is indistinguishable from the person
//! and stays the documented residual (see `docs/sandbox.md`).

use crate::caller::Binding;

pub use wefton_foundation::person::Person;

/// Why a caller is not a person. A closed set on purpose: every
/// person-only gate matches the whole thing, so a new way to fail
/// cannot slip through as a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonRefused {
    /// A call over MCP is never a person, on either surface.
    OverMcp,
    /// A command that rode a sandbox turn channel is never a person.
    OverSandboxChannel,
    /// The process is bound to an agent (`WEFTON_AGENT_ID` and kin).
    BoundAgent,
    /// The agent binding cannot be read.
    BindingBroken,
    /// The process runs inside a sandbox or worker mode.
    Sandboxed,
    /// The actor claim names an agent.
    AgentClaim,
    /// No actor was claimed and none could be believed.
    MissingClaim,
    /// The actor claim is not a valid `human:<name>`.
    InvalidClaim,
}

std::thread_local! {
    static ON_SANDBOX_CHANNEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True while this thread serves a command that arrived over a
/// sandbox turn channel: the host runs it for the recorded agent,
/// never for a person.
#[must_use]
pub fn serving_sandbox_channel() -> bool {
    ON_SANDBOX_CHANNEL.with(|flag| flag.get())
}

/// Marks this thread as serving a sandbox turn channel until dropped.
/// The worker-channel server holds one around its dispatch.
pub struct ChannelGuard {
    _seat: (),
}

impl ChannelGuard {
    /// Enter channel-serving mode until the guard drops.
    #[must_use]
    pub fn enter() -> Self {
        ON_SANDBOX_CHANNEL.with(|flag| flag.set(true));
        Self { _seat: () }
    }
}

impl Drop for ChannelGuard {
    fn drop(&mut self) {
        ON_SANDBOX_CHANNEL.with(|flag| flag.set(false));
    }
}

/// The one decision 'is this a person on the host'.
///
/// `actor` is the resolved claim: the `--actor` flag, then the
/// context (flag, environment, saved file), in that order — the same
/// order every gate already used. `on_worker_channel` is whether the
/// command arrived as worker-cli (`data_source == "worker-cli"`).
/// Everything else is read here, not taken from the caller: the MCP
/// session mark, the channel-serving mark, the agent binding, and the
/// sandbox evidence. Nothing the caller passes can flip those to yes.
pub fn admit_person(actor: Option<&str>, on_worker_channel: bool) -> Result<Person, PersonRefused> {
    if crate::mcp_stdio::in_mcp_stdio() {
        return Err(PersonRefused::OverMcp);
    }
    if on_worker_channel || serving_sandbox_channel() {
        return Err(PersonRefused::OverSandboxChannel);
    }
    match crate::caller::binding() {
        Binding::Agent(_) => return Err(PersonRefused::BoundAgent),
        Binding::Broken(_) => return Err(PersonRefused::BindingBroken),
        Binding::Absent => {}
    }
    if crate::cli_context::sandbox_evidence().is_some() {
        return Err(PersonRefused::Sandboxed);
    }
    match actor {
        None => Err(PersonRefused::MissingClaim),
        Some(actor) if actor.starts_with("agent:") => Err(PersonRefused::AgentClaim),
        Some(actor) if crate::cli_context::is_valid_human_actor(actor) => {
            Ok(Person::mint_unchecked(actor.to_owned()))
        }
        Some(_) => Err(PersonRefused::InvalidClaim),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ambient_clean() -> bool {
        matches!(crate::caller::binding(), Binding::Absent)
            && crate::cli_context::sandbox_evidence().is_none()
            && !crate::mcp_stdio::in_mcp_stdio()
            && !serving_sandbox_channel()
    }

    #[test]
    fn channel_guard_marks_only_its_scope() {
        assert!(!serving_sandbox_channel());
        {
            let _guard = ChannelGuard::enter();
            assert!(serving_sandbox_channel());
            assert_eq!(
                admit_person(Some("human:owner"), false),
                Err(PersonRefused::OverSandboxChannel)
            );
        }
        assert!(!serving_sandbox_channel());
    }

    #[test]
    fn worker_channel_words_never_admit() {
        assert_eq!(
            admit_person(Some("human:owner"), true),
            Err(PersonRefused::OverSandboxChannel)
        );
        assert_eq!(
            admit_person(None, true),
            Err(PersonRefused::OverSandboxChannel)
        );
    }

    #[test]
    fn claims_decide_on_a_clean_host() {
        assert!(
            ambient_clean(),
            "person unit tests need an unbound process outside every sandbox"
        );
        assert_eq!(
            admit_person(Some("human:owner"), false),
            Ok(Person::mint_unchecked("human:owner".to_owned()))
        );
        assert_eq!(
            admit_person(Some("human:owner"), false)
                .expect("admitted")
                .actor(),
            "human:owner"
        );
        for (actor, cause) in [
            (None, PersonRefused::MissingClaim),
            (Some("agent:lead"), PersonRefused::AgentClaim),
            (Some("agent:"), PersonRefused::AgentClaim),
            (Some("owner"), PersonRefused::InvalidClaim),
            (Some("human:"), PersonRefused::InvalidClaim),
            (Some("human: padded "), PersonRefused::InvalidClaim),
            (Some("human:with\nnewline"), PersonRefused::InvalidClaim),
            (Some(""), PersonRefused::InvalidClaim),
        ] {
            assert_eq!(admit_person(actor, false), Err(cause), "{actor:?}");
        }
        // Real people have spaced names: admitted like any other name.
        assert_eq!(
            admit_person(Some("human:has space"), false)
                .expect("spaced name")
                .actor(),
            "human:has space"
        );
    }
}
