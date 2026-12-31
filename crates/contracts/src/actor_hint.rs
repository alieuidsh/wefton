//! Who may run a command, for `--actor` help and repair lines.
//!
//! The gate of each command asks one rule (usually
//! `wefton_policy_rules::lead::may_lead`: a person or the project's
//! current leader agent); the help line must name the same actors, or
//! the repair advises an actor the gate refuses — or hides one it
//! takes. Every such line reads the one [`who_may`] function, so the
//! advice and the gate cannot drift apart again. It lives here (not
//! beside the gates) because port-layer crates render advice too and
//! may not depend on the domain layer.

/// Which actors a command's gate accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandActors {
    /// The gate accepts the leader: `may_lead` gates (agent set-model,
    /// agent resume, review assign, maintenance) and any-agent gates
    /// (task close).
    LeaderAndPerson,
    /// The gate takes a person only (typing a password or second
    /// factor, pasting a secret, trusting an unchecked program).
    PersonOnly,
}

/// The `--actor` choices a command takes, in English and Traditional
/// Chinese like the neighbouring refusals.
pub fn who_may(actors: CommandActors) -> (&'static str, &'static str) {
    match actors {
        CommandActors::LeaderAndPerson => {
            ("agent:<leader>|human:<name>", "agent:<負責人>|human:<名稱>")
        }
        CommandActors::PersonOnly => ("human:<name>", "human:<名稱>"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leader_gates_name_the_leader_too() {
        let (en, zh) = who_may(CommandActors::LeaderAndPerson);
        assert!(en.contains("agent:<leader>"), "{en}");
        assert!(en.contains("human:<name>"), "{en}");
        assert!(zh.contains("agent:<負責人>"), "{zh}");
        assert!(zh.contains("human:<名稱>"), "{zh}");
        let (en, zh) = who_may(CommandActors::PersonOnly);
        assert!(!en.contains("agent:"), "{en}");
        assert!(!zh.contains("agent:"), "{zh}");
    }
}
