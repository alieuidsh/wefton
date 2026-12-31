//! Every command of the catalog, plus the words only the channel carries,
//! against every role: the permission table must answer as the written
//! expectation says. A new command has no line there and fails this test.

use std::collections::BTreeSet;
use wefton::channel_permission::{Nature, TABLE, permit};
use wefton_feature_ports::commands::catalog::GROUPS;

const ROLES: [&str; 8] = [
    "worker",
    "engineer",
    "reviewer",
    "researcher",
    "dispatcher",
    "integrator",
    "leader",
    "host",
];

#[test]
fn every_command_and_role_matches_the_written_expectation() {
    let mut commands: BTreeSet<&str> = GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .map(|route| route.route)
        .collect();
    commands.extend([
        "docs-query",
        "library-status",
        "agent-role",
        "context show --role",
        "tool-server call",
        "task ask",
        "review verdict",
        "dispatch decide",
    ]);
    for row in TABLE {
        assert!(commands.contains(row.command), "no command {}", row.command);
    }
    let actual: String = commands
        .iter()
        .map(|command| {
            let nature = TABLE
                .iter()
                .find(|row| row.command == *command)
                .map_or("-", |row| match row.nature {
                    Nature::Read => "read",
                    Nature::Write => "write",
                });
            let roles: Vec<&str> = ROLES
                .into_iter()
                .filter(|role| permit(role, command, "a1", &[]).is_some())
                .collect();
            let roles = if roles.is_empty() {
                "-".to_owned()
            } else {
                roles.join(" ")
            };
            assert!(permit("", command, "a1", &[]).is_none(), "{command}");
            format!("{command} | {nature} | {roles}\n")
        })
        .collect();
    let expected = include_str!("data/channel_permissions.txt").replace("\r\n", "\n");
    assert_eq!(actual, expected, "actual table:\n{actual}");
}

#[test]
fn a_request_naming_another_caller_is_refused() {
    let words = |items: &[&str]| items.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    for claim in [
        &["task", "report", "t", "--actor", "agent:a2"][..],
        &["task", "report", "t", "--actor", "human:owner"],
        &["task", "report", "t", "--actor=human:owner"],
    ] {
        assert!(
            permit("worker", "task report", "a1", &words(claim)).is_none(),
            "{claim:?}"
        );
    }
    let own = words(&["task", "report", "t", "--actor", "agent:a1"]);
    assert!(permit("worker", "task report", "a1", &own).is_some());
}

#[test]
fn read_only_roles_write_what_their_turn_decides_and_nothing_else() {
    for (role, writes) in [
        ("reviewer", &["task ask", "review verdict"][..]),
        ("researcher", &["task ask"]),
        ("dispatcher", &["task ask", "dispatch decide"]),
    ] {
        let held: Vec<_> = TABLE
            .iter()
            .filter(|row| row.nature == Nature::Write && row.roles.contains(&role))
            .map(|row| row.command)
            .collect();
        assert_eq!(held, writes, "{role}");
    }
    let dispatcher: Vec<_> = TABLE
        .iter()
        .filter(|row| row.roles.contains(&"dispatcher"))
        .map(|row| row.command)
        .collect();
    assert_eq!(dispatcher, ["task ask", "dispatch decide"]);
}
