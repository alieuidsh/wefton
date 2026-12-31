//! Who may ask the host for what over an agent's channel.
//!
//! One table, asked in one place (the host side of a channel request,
//! before any handler runs), with the role the host recorded for the turn.
//! Nothing the caller sends names a role. A command with no row, or a role
//! a row does not name, is refused.
//!
//! What a turn decides (a verdict, a dispatch, a question) is said here too
//! ([`crate::turn_commands`]): kept for the running turn and counted when it
//! ends well. A research report reaches the host from the run itself.

/// Whether a command changes anything on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nature {
    Read,
    Write,
}

/// What a command does when its caller's time runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    /// Its whole effect is one store commit, or none. A late commit is
    /// refused, so the caller can be told that nothing was changed.
    Short,
    /// Several commits, git objects or refs, checks or an outside effect.
    /// Started work ends in its normal way; the caller is told to look.
    Long,
}

/// One row: a command the channel can carry and the roles that may use it.
#[derive(Debug, Clone, Copy)]
pub struct Permission {
    pub command: &'static str,
    pub nature: Nature,
    pub span: Span,
    pub roles: &'static [&'static str],
}

const ALL_CHANNELED: &[&str] = &["worker", "engineer", "reviewer", "researcher"];
const DECIDERS: &[&str] = &["worker", "engineer", "reviewer", "researcher", "dispatcher"];
const BUILDERS: &[&str] = &["worker", "engineer"];
const RESEARCHER: &[&str] = &["researcher"];
const REVIEWER: &[&str] = &["reviewer"];
const DISPATCHER: &[&str] = &["dispatcher"];
const INTEGRATOR: &[&str] = &["integrator"];

const fn read(command: &'static str, roles: &'static [&'static str]) -> Permission {
    Permission {
        command,
        nature: Nature::Read,
        span: Span::Short,
        roles,
    }
}

const fn write(command: &'static str, span: Span, roles: &'static [&'static str]) -> Permission {
    Permission {
        command,
        nature: Nature::Write,
        span,
        roles,
    }
}

/// The table. `docs-query`, `library-status`, `agent-role` and `context
/// show --role` are requests only the channel tells apart; the others are
/// command-line routes.
pub const TABLE: &[Permission] = &[
    read("task show", ALL_CHANNELED),
    read("task reply", ALL_CHANNELED),
    write("task report", Span::Long, BUILDERS),
    write("task precheck", Span::Long, BUILDERS),
    write("review integrate", Span::Long, INTEGRATOR),
    write("task ask", Span::Short, DECIDERS),
    write("review verdict", Span::Short, REVIEWER),
    write("dispatch decide", Span::Short, DISPATCHER),
    read("project memory list", ALL_CHANNELED),
    write("project memory add", Span::Short, BUILDERS),
    write("tool-server call", Span::Long, BUILDERS),
    read("context show", ALL_CHANNELED),
    // The role page of a recorded mod, for the caller's own task.
    read("context show --role", BUILDERS),
    read("search", ALL_CHANNELED),
    read("relations", ALL_CHANNELED),
    read("outline", ALL_CHANNELED),
    read("index-status", RESEARCHER),
    read("docs-query", ALL_CHANNELED),
    read("library-status", RESEARCHER),
    read("agent-role", ALL_CHANNELED),
];

/// The row of `command`, for what it does when time runs out.
pub fn span_of(command: &str) -> Option<Span> {
    TABLE
        .iter()
        .find(|row| row.command == command)
        .map(|row| row.span)
}

/// Proof that the table allowed a command for this caller. Only [`permit`] makes one, and
/// every host handler of a channel command takes it, so no handler can run
/// without the table having been asked.
#[derive(Debug)]
pub struct Permit {
    command: &'static str,
}

impl Permit {
    pub fn command(&self) -> &'static str {
        self.command
    }
}

/// The one question. `role` and `agent` are the host's own record of the
/// turn; the role match is exact, and request words that name any other
/// caller are refused.
pub fn permit(role: &str, command: &str, agent: &str, words: &[String]) -> Option<Permit> {
    if wefton_cli::caller::foreign_claim(words, &format!("agent:{agent}")).is_some() {
        return None;
    }
    TABLE
        .iter()
        .find(|row| row.command == command && row.roles.contains(&role))
        .map(|row| Permit {
            command: row.command,
        })
}

/// The command a channel request's words ask for. A retrieval request
/// names its command inside its body and is not covered here.
pub fn command_of(args: &[String]) -> Option<&'static str> {
    let word = |i: usize| args.get(i).map(String::as_str);
    let name = match (word(0)?, word(1), word(2)) {
        ("task", Some("show"), _) => "task show",
        ("task", Some("reply"), _) => "task reply",
        ("task", Some("report"), _) => "task report",
        ("task", Some("precheck"), _) => "task precheck",
        ("review", Some("integrate"), _) => "review integrate",
        ("task", Some("ask"), _) => "task ask",
        ("review", Some("verdict"), _) => "review verdict",
        ("dispatch", Some("decide"), _) => "dispatch decide",
        ("project", Some("memory"), Some("list")) => "project memory list",
        ("project", Some("memory"), Some("add")) => "project memory add",
        ("context", Some("show"), _)
            if args
                .iter()
                .any(|arg| arg == "--role" || arg.starts_with("--role=")) =>
        {
            "context show --role"
        }
        ("context", Some("show"), _) => "context show",
        ("tool-server", _, _) => "tool-server call",
        ("docs-query", _, _) => "docs-query",
        ("library-status", _, _) => "library-status",
        ("agent-role", _, _) => "agent-role",
        _ => return None,
    };
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_command_has_one_class() {
        let long: Vec<_> = TABLE
            .iter()
            .filter(|row| row.span == Span::Long)
            .map(|row| row.command)
            .collect();
        // A new command goes into one of these two lists on purpose: see
        // `Span` for which one.
        assert_eq!(
            long,
            [
                "task report",
                "task precheck",
                "review integrate",
                "tool-server call"
            ]
        );
        let short: Vec<_> = TABLE
            .iter()
            .filter(|row| row.span == Span::Short)
            .map(|row| row.command)
            .collect();
        assert_eq!(
            short,
            [
                "task show",
                "task reply",
                "task ask",
                "review verdict",
                "dispatch decide",
                "project memory list",
                "project memory add",
                "context show",
                "context show --role",
                "search",
                "relations",
                "outline",
                "index-status",
                "docs-query",
                "library-status",
                "agent-role"
            ]
        );
    }
}
