//! Check the shipped bytes and run the same declared-flag parser as the
//! handlers, including for routes that need a different OS or a live seat.
use crate::n01_commands::shared::Flags;
use std::collections::BTreeSet;
use wefton_feature_ports::commands::{
    catalog::{self, GROUPS},
    flags,
    guide::{FIRST_RUN_ZH, PAGES, page},
};

const CHANNEL: [&str; 3] = ["task ask", "dispatch decide", "review verdict"];

// Routes refused in every build: both answer `feature_not_in_this_release`
// (see `stall_zero::unavailable`, pinned by cmd_parity_acceptance), so the
// guide carries no example for them by design.
const NOT_IN_THIS_RELEASE: [&str; 2] = ["result ack", "resource require"];

fn words(line: &str) -> Result<Vec<String>, String> {
    let mut words = vec![];
    let mut current = String::new();
    let mut quote = None;
    for ch in line.chars() {
        match ch {
            '"' | '\'' if quote.is_none() => quote = Some(ch),
            _ if quote == Some(ch) => quote = None,
            ' ' if quote.is_none() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            '$' | '`' | ';' | '\\' | '\n' | '|' | '&' => {
                return Err("not one literal command".into());
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unclosed quotes".into());
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

fn validate(line: &str) -> Result<&'static str, String> {
    let args = words(line)?;
    let starts = |route: &str| {
        route == line
            || line
                .strip_prefix(route)
                .is_some_and(|rest| rest.starts_with(' '))
    };
    if let Some(route) = CHANNEL.into_iter().find(|name| starts(name)) {
        let usage = crate::turn_commands::usage(&args).ok_or("unknown turn verb")?;
        let shape = match route {
            "task ask" => args.len() == 3 && !args[2].starts_with('-'),
            "dispatch decide" => args.len() == 4 && args[2] == "--return",
            "review verdict" => args.len() == 5 && args[2] == "pass" && args[3] == "--reason",
            _ => false,
        };
        return if shape
            && args
                .iter()
                .filter(|a| a.starts_with("--"))
                .all(|a| usage.contains(a.as_str()))
        {
            Ok(route)
        } else {
            Err(usage.into())
        };
    }
    let spec = GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .filter(|r| starts(r.route))
        .max_by_key(|r| r.route.len())
        .ok_or("unknown command")?;
    let route = spec.route;
    let rest = &args[route.split_whitespace().count()..];
    let declared = spec.flags_for_windows(spec.windows_only || route.starts_with("sandbox "));
    let data = wefton_cli::cli_dispatch::scan_global_argv(&args).map_err(|e| e.message)?;
    // A Windows path in an example has no WSL mount on a Linux CI host.
    let parsed = Flags::parse_with(
        rest,
        |name| flags::find(declared, name).map(|f| f.value.is_some()),
        |name| flags::find(declared, name).is_some_and(|f| f.repeatable),
    )
    .map_err(|e| e.message)?;
    if route == "task create" && parsed.has("example") && rest.len() == 1 {
        return Ok(route);
    }
    if let Some(name) = flags::missing_required(declared, |k| {
        parsed.has(k) || parsed.value(k).is_some() || k == "data-dir" && data.is_some()
    }) {
        return Err(format!("needs --{name}"));
    }
    for flag in declared {
        if let (Some(options), Some(value)) = (flag.value, parsed.value(flag.name))
            && options.contains('|')
            && !(options == "count|off" && value.parse::<u64>().is_ok())
            && !options.split('|').any(|choice| choice == value)
        {
            return Err(format!("--{} expects {options}", flag.name));
        }
    }
    #[cfg(target_os = "linux")]
    if route.starts_with("desktop ") {
        crate::commands::desktop::check_args(&args[1..]).map_err(|e| e.message)?;
        return Ok(route);
    }
    let shape = match route {
        "desktop find" => "<text>",
        "desktop act" => "<ref> <action>",
        _ => spec.positional.unwrap_or_default(),
    };
    let required = shape
        .split_whitespace()
        .take_while(|s| !s.starts_with('['))
        .count();
    if parsed.words.len() < required
        || (!shape.contains("...") && parsed.words.len() > shape.split_whitespace().count())
    {
        return Err(format!("expected {shape}"));
    }
    for (expected, actual) in shape.split_whitespace().zip(&parsed.words) {
        if (expected.contains('|') || !expected.starts_with(['<', '[']))
            && !expected
                .trim_matches(['<', '>'])
                .split('|')
                .any(|word| word == actual)
        {
            return Err(format!("expected {expected}"));
        }
    }
    if route == "settings set" && parsed.words[0] == "task_budget" {
        let value = serde_json::from_str::<serde_json::Value>(&parsed.words[1])
            .map_err(|e| e.to_string())?;
        if value["max_model_calls"].as_u64().is_none() {
            return Err("missing call budget".into());
        }
    }
    if route == "guide"
        && parsed
            .words
            .first()
            .is_some_and(|topic| page(topic).is_none())
    {
        return Err("unknown topic".into());
    }
    Ok(route)
}

fn commands(text: &str) -> Result<Vec<&str>, String> {
    if text.len() > 2500 {
        return Err("page exceeds 2500 bytes".into());
    }
    let mut examples = Vec::new();
    let mut routes = BTreeSet::new();
    for line in text.lines() {
        let prose = if let Some(row) = line.strip_prefix("- `wefton ") {
            let (example, note) = row.split_once("` — ").ok_or("missing use or caution")?;
            if example.contains(['<', '>']) || note.trim().is_empty() {
                return Err(row.into());
            }
            let route = validate(example).map_err(|why| format!("{example}: {why}"))?;
            if !routes.insert(route) {
                return Err(format!("duplicate {route}"));
            }
            examples.push(example);
            note
        } else {
            line
        };
        // Commands and their options go in examples. This also catches a
        // stray invented verb or flag in a note or link.
        let mut prose = prose.replace("`wefton guide`", "");
        for flag in line
            .split('`')
            .skip(1)
            .step_by(2)
            .filter_map(|s| s.strip_prefix("--"))
        {
            let known = text
                .lines()
                .filter_map(|l| l.strip_prefix("- `wefton ")?.split_once('`'))
                .any(|(command, _)| {
                    validate(command)
                        .ok()
                        .and_then(catalog::route)
                        .is_some_and(|spec| flags::find(spec.flags, flag).is_some())
                });
            if !known {
                return Err(format!("unknown option --{flag}"));
            }
            prose = prose.replace(&format!("`--{flag}`"), "");
        }
        if prose.contains("wefton ") || prose.contains("--") {
            return Err(format!("unchecked command in {prose}"));
        }
    }
    if !(3..=8).contains(&examples.len()) {
        return Err("need 3 to 8 examples".into());
    }
    Ok(examples)
}

fn index(root: &str, traditional: bool) {
    assert!(root.len() <= 4096);
    for cmd in root
        .split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|cmd| cmd.strip_prefix("wefton "))
    {
        validate(cmd).unwrap_or_else(|why| panic!("{cmd}: {why}"));
    }
    let mut seen = BTreeSet::new();
    let mut todo: Vec<_> = root
        .lines()
        .filter_map(|l| {
            l.strip_prefix("- ")?
                .split_once(" — ")
                .map(|(name, _)| name)
        })
        .collect();
    assert_eq!(todo.len(), 15);
    while let Some(name) = todo.pop() {
        if !seen.insert(name) {
            continue;
        }
        let topic = page(name).unwrap_or_else(|| panic!("no page for {name}"));
        let text = if traditional {
            topic.traditional
        } else {
            topic.english
        };
        for link in text.split("](").skip(1) {
            let (target, _) = link.split_once(".md)").expect("topic link");
            todo.push(target);
        }
    }
    for topic in PAGES {
        assert!(seen.contains(topic.topic), "unreachable {}", topic.topic);
    }
    assert_eq!(seen.len(), PAGES.len());
}

#[test]
fn guide_map_covers_every_installed_route_in_both_languages() {
    index(wefton_cli::help_detail::leader_guide_text(), false);
    index(FIRST_RUN_ZH, true);
    let mut covered = BTreeSet::new();
    for topic in PAGES {
        // The worker command only previews a report. Both guides must
        // teach the final line that actually files it.
        if matches!(topic.topic, "help" | "review") {
            for text in [topic.english, topic.traditional] {
                assert!(text.contains("`TASK_REPORT task-7: COMPLETE "));
                assert!(!text.contains("`wefton task report "));
            }
            covered.insert("task report");
        }
        if topic.topic == "leave" {
            assert!(topic.english.lines().count() <= 6);
            assert!(topic.traditional.lines().count() <= 6);
        }
        let examples =
            commands(topic.english).unwrap_or_else(|why| panic!("{}: {why}", topic.file));
        assert_eq!(
            examples,
            commands(topic.traditional).unwrap_or_else(|why| panic!("{} zh: {why}", topic.file))
        );
        for e in examples {
            covered.insert(validate(e).unwrap());
        }
    }
    for route in NOT_IN_THIS_RELEASE {
        assert!(
            !covered.contains(route),
            "{route} is refused in this release and must stay out of the guide"
        );
    }
    for route in catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .map(|r| r.route)
        .chain(CHANNEL)
    {
        if NOT_IN_THIS_RELEASE.contains(&route) {
            continue;
        }
        assert!(covered.contains(route), "no guide example for {route}");
    }
}

#[test]
fn guide_map_names_worker_and_reviewer_channel_commands_for_the_role() {
    for role in ["worker", "reviewer"] {
        let l1 = wefton_mods::core::builtin_l1(role).expect("role text");
        let l2 = wefton_mods::core::builtin_l2(role).expect("role details");
        for row in crate::channel_permission::TABLE
            .iter()
            .filter(|row| row.roles.contains(&role))
        {
            let cli = format!("wefton {}", row.command);
            let spelling = match row.command {
                // The host supplies the role in context. The wire probe is
                // never needed as an instruction to a seated agent.
                "agent-role" => continue,
                "docs-query" => "wefton search",
                "task report" => "TASK_REPORT <task-id>:",
                // The client's approved server hook sends the wire call.
                "tool-server call" => "approved tool servers",
                _ => cli.as_str(),
            };
            assert!(
                l1.contains(spelling) || l2.contains(spelling),
                "{role} cannot discover {}",
                row.command
            );
        }
    }
}

#[test]
fn guide_map_rejects_a_stale_flag_incomplete_example_and_oversized_page() {
    let original = page("batch").unwrap().english;
    for broken in [
        original.replace("wefton version", "wefton missing"),
        original.replace("wefton version", "wefton version --imaginary"),
        original.replace("wefton version", "wefton task close"),
        original.replace("wefton guide code", "wefton guide imaginary"),
        format!("{original}{}", "字".repeat(834)),
    ] {
        assert!(commands(&broken).is_err(), "{broken}");
    }
}
