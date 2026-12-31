use super::*;
use std::collections::BTreeSet;

#[test]
fn routes_are_unique_and_named_after_their_group() {
    let mut seen = BTreeSet::new();
    for spec in GROUPS {
        for route in spec.routes {
            assert!(
                seen.insert(route.route),
                "{} is declared twice",
                route.route
            );
            assert_eq!(
                route.route.split(' ').next(),
                Some(spec.group),
                "{} is declared in group {}",
                route.route,
                spec.group
            );
        }
    }
}

#[test]
fn every_word_and_extra_usage_names_a_route() {
    for spec in GROUPS {
        assert_eq!(spec.bound, !spec.words.is_empty(), "{}", spec.group);
        for word in spec.words {
            let prefix = if word.is_empty() {
                spec.group.to_owned()
            } else {
                format!("{} {word}", spec.group)
            };
            let under = format!("{prefix} ");
            assert!(
                spec.routes
                    .iter()
                    .any(|route| route.route == prefix || route.route.starts_with(&under)),
                "{prefix}: no route"
            );
        }
        for extra in spec.extra_usage {
            assert!(
                spec.routes.iter().any(|route| route.route == *extra),
                "{extra}: no route in {}",
                spec.group
            );
        }
    }
}

#[test]
fn propose_help_says_network_full_shares_this_machines_network() {
    let route = GROUPS
        .iter()
        .flat_map(|spec| spec.routes)
        .find(|route| route.route == "mcp-server propose")
        .expect("the propose route is declared");
    let about = route.about.expect("propose has a help line");
    assert!(
        about.contains("network full shares this machine's network: internet and local services"),
        "{about}"
    );
    assert!(
        about.contains("共用這台機器的網路：網際網路和本地服務"),
        "{about}"
    );
}

#[test]
fn bound_groups_follow_rank_then_name() {
    let bound = bound_groups();
    assert!(
        bound
            .windows(2)
            .all(|pair| (pair[0].rank, pair[0].group) <= (pair[1].rank, pair[1].group))
    );
    assert_eq!(bound.len(), GROUPS.iter().filter(|spec| spec.bound).count());
}

#[test]
fn every_task_id_command_accepts_project() {
    // A printed command can be changed into another one: every route that
    // takes a task id (positional or --task/--task-id) accepts --project.
    let mut missing = Vec::new();
    for spec in GROUPS {
        for route in spec.routes {
            let positional_task = route
                .positional
                .is_some_and(|positional| positional.contains("task-id"));
            let flag_task = route
                .flags
                .iter()
                .any(|flag| matches!(flag.name, "task" | "task-id"));
            if (positional_task || flag_task)
                && !route.flags.iter().any(|flag| flag.name == "project")
            {
                missing.push(route.route);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "routes that take a task id without --project: {missing:?}"
    );
}

#[test]
fn printed_message_commands_resolve_in_the_catalog() {
    use wefton_contracts::printed_commands::{ALL_ROUTES, PrintedCommand};
    assert!(!ALL_ROUTES.is_empty());
    for route in ALL_ROUTES {
        assert!(super::route(route).is_some(), "{route} is not a route");
    }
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

#[test]
fn every_catalogue_path_has_an_explicit_handling_decision() {
    for group in GROUPS {
        for route in group.routes {
            for flag in route.flags {
                assert!(
                    flag.value != Some("path") || flag.path_handled,
                    "{} --{} is a path with no handling decision",
                    route.route,
                    flag.name
                );
            }
        }
    }
}

/// An admission refusal that tells the person to pass
/// a flag `setup` rejects strands them. Every `--flag` named in an
/// admission text must be declared on the setup route, so the next
/// refusal names a working option or fails here.
#[test]
fn admission_refusals_name_only_declared_setup_flags() {
    use wefton_contracts::runtime_list::text::{REASONS, TextArgs, reason_text};
    let setup = super::route("setup").expect("the setup route is declared");
    let args = TextArgs::default();
    for reason in REASONS {
        let (en, zh) = reason_text(reason, &args).expect(reason);
        for text in [&en, &zh] {
            for flag in named_flags(text) {
                assert!(
                    crate::commands::flags::find(setup.flags, flag).is_some(),
                    "{reason} names --{flag}, which setup rejects"
                );
            }
        }
    }
}

/// The doctor promise names the flag that keeps it
/// on each platform, and each platform declares the flag it is told.
#[test]
fn personask_r3_doctor_words_name_each_platform_flag() {
    let doctor = crate::commands::catalog::route("doctor").unwrap();
    for (windows, named) in [(false, "clean"), (true, "fix")] {
        let about = doctor.about.unwrap_or("");
        let flags = doctor.flags_for_windows(windows);
        let shown = about.contains(&format!("--{named}"));
        let declared = flags.iter().any(|flag| flag.name == named);
        assert!(
            shown && declared,
            "doctor about {about:?} on windows={windows} must name and declare --{named}"
        );
    }
    for (windows, named) in [(false, "clean"), (true, "clean")] {
        let about = doctor.about.unwrap_or("");
        let flags = doctor.flags_for_windows(windows);
        if about.contains(&format!("--{named}")) {
            assert!(
                flags.iter().any(|flag| flag.name == named),
                "doctor promises --{named} on windows={windows} but never declares it"
            );
        }
    }
}

/// `--name` tokens in a help or refusal text.
fn named_flags(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut flags = Vec::new();
    let mut index = 0;
    while let Some(start) = text[index..].find("--") {
        let begin = index + start + 2;
        let mut end = begin;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-') {
            end += 1;
        }
        if end > begin {
            flags.push(&text[begin..end]);
        }
        index = end;
    }
    flags
}
