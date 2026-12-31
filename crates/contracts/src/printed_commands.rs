//! Command lines printed in messages, built from the command table.
//!
//! Every `wefton ...` line a message prints is rendered here from a route
//! that the command catalog owns, so a line that names no route cannot be
//! printed: each variant's route is one of [`ALL_ROUTES`], and the catalog
//! test in feature-ports resolves every entry there. A message that needs
//! a new command adds a variant (and its catalog route) first.

/// Catalog routes a message may print. One constant per route, so the
/// table below and the renderer cannot drift apart.
pub const LIMITS_SPACES: &str = "project limits spaces";
pub const LIMITS_SET: &str = "project limits set";
pub const CHECKS_SET: &str = "project checks set";

/// Every route [`PrintedCommand`] can print. The command catalog test in
/// feature-ports resolves each one, so a route that does not exist fails
/// the build instead of reaching a message.
pub const ALL_ROUTES: &[&str] = &[LIMITS_SPACES, LIMITS_SET, CHECKS_SET];

/// One printable command shape. The route is fixed by the variant;
/// arguments are caller values, never route words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintedCommand {
    /// Inspect quotas, effective values and live usage, of one space or all.
    LimitsSpaces { space: Option<String> },
    /// Raise one setting: `<key>=<value>` plus optional `--project`/`--actor`.
    LimitsSet {
        assignment: String,
        project: Option<String>,
        actor: Option<String>,
    },
    /// Replace the sandbox check definitions from a file.
    ChecksSet { project: String, file: String },
}

impl PrintedCommand {
    /// Inspect one space's (or every space's) limits.
    pub fn limits_spaces(space: Option<&str>) -> Self {
        Self::LimitsSpaces {
            space: space.map(str::to_string),
        }
    }

    /// Raise one setting without project or actor flags.
    pub fn limits_set(assignment: &str) -> Self {
        Self::LimitsSet {
            assignment: assignment.to_string(),
            project: None,
            actor: None,
        }
    }

    /// Raise one setting of one project, without an actor flag.
    pub fn limits_set_project(assignment: &str, project: &str) -> Self {
        Self::LimitsSet {
            assignment: assignment.to_string(),
            project: Some(project.to_string()),
            actor: None,
        }
    }

    /// Raise one setting of one project as one actor.
    pub fn limits_set_for(assignment: &str, project: &str, actor: &str) -> Self {
        Self::LimitsSet {
            assignment: assignment.to_string(),
            project: Some(project.to_string()),
            actor: Some(actor.to_string()),
        }
    }

    /// Replace one project's sandbox check definitions from a file.
    pub fn checks_set(project: &str, file: &str) -> Self {
        Self::ChecksSet {
            project: project.to_string(),
            file: file.to_string(),
        }
    }

    pub fn route(&self) -> &'static str {
        match self {
            Self::LimitsSpaces { .. } => LIMITS_SPACES,
            Self::LimitsSet { .. } => LIMITS_SET,
            Self::ChecksSet { .. } => CHECKS_SET,
        }
    }

    /// The full command line through `binary` (`wefton`, `wefton.cmd`).
    pub fn render(&self, binary: &str) -> String {
        format!("{binary} {}", self.bare())
    }

    /// The route and arguments without the binary: the fragment shape
    /// older messages print in backticks.
    pub fn bare(&self) -> String {
        let mut line = self.route().to_string();
        let quote = wefton_foundation::next_command::quote;
        let flag = |name: &str, value: &str| {
            let sep = if value.starts_with('-') { "=" } else { " " };
            format!(" --{name}{sep}{}", quote(value))
        };
        match self {
            Self::LimitsSpaces { space } => {
                if let Some(space) = space {
                    line.push_str(&flag("space", space));
                }
            }
            Self::LimitsSet {
                assignment,
                project,
                actor,
            } => {
                line.push(' ');
                line.push_str(&quote(assignment));
                if let Some(project) = project {
                    line.push_str(&flag("project", project));
                }
                if let Some(actor) = actor {
                    line.push_str(&flag("actor", actor));
                }
            }
            Self::ChecksSet { project, file } => {
                line.push_str(&flag("project", project));
                line.push_str(&flag("file", file));
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_lines_render_the_catalog_route() {
        assert_eq!(
            PrintedCommand::checks_set("blog", "<file>").render("wefton"),
            "wefton project checks set --project blog --file '<file>'"
        );
        assert_eq!(
            PrintedCommand::limits_set("cpu.total=<cores>").bare(),
            "project limits set 'cpu.total=<cores>'"
        );
        assert_eq!(
            PrintedCommand::limits_spaces(None).render("wefton"),
            "wefton project limits spaces"
        );
        assert_eq!(
            PrintedCommand::limits_spaces(Some("agent_1")).render("wefton"),
            "wefton project limits spaces --space agent_1"
        );
        assert_eq!(
            PrintedCommand::limits_set("memory.worker=<value>").render("wefton"),
            "wefton project limits set 'memory.worker=<value>'"
        );
        assert_eq!(
            PrintedCommand::limits_set_for("memory.worker=8g", "p", "human:a").render("wefton"),
            "wefton project limits set memory.worker=8g --project p --actor human:a"
        );
        assert_eq!(
            PrintedCommand::limits_spaces(None).render("wefton.cmd"),
            "wefton.cmd project limits spaces"
        );
    }

    #[test]
    fn printed_commands_quote_values_and_bind_leading_dashes() {
        let spaces = PrintedCommand::limits_spaces(Some("-one;two")).render("wefton");
        assert_eq!(spaces, "wefton project limits spaces --space='-one;two'");
        let checks = PrintedCommand::checks_set("project name", "file name").render("wefton");
        assert_eq!(
            checks,
            "wefton project checks set --project 'project name' --file 'file name'"
        );
    }

    #[test]
    fn every_variant_routes_through_the_table() {
        for command in [
            PrintedCommand::limits_spaces(None),
            PrintedCommand::limits_spaces(Some("s")),
            PrintedCommand::limits_set("k=v"),
            PrintedCommand::limits_set_for("k=v", "p", "a"),
            PrintedCommand::checks_set("p", "f"),
        ] {
            assert!(ALL_ROUTES.contains(&command.route()), "{command:?}");
        }
    }
}
