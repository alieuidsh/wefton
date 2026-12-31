//! Every command in the program's own table does something: none is there
//! only to say that this release does not have it. The walk runs each route
//! through the installed program with its required words filled in, on a set-up
//! data directory.
#![cfg(target_os = "linux")]

use std::path::Path;
use wefton_feature_ports::commands::catalog;

const REFUSALS: [&str; 7] = [
    "not_in_first_release",
    "not_in_this_release",
    "not in this release",
    "not supported in this release",
    "sign out with the tool",
    "context_persistence_unavailable",
    "本版本不支援",
];

/// Never run here: each starts a vendor's own sign-in program.
const NOT_RUN: [&str; 5] = [
    "login codex",
    "login muse",
    "login grok",
    "login copilot",
    "login agy",
];

/// Still only refuses in the published build; goes with the decision on the
/// no-stall functions. Remove the row then.
const UNDECIDED: [&str; 1] = ["runner watchdog"];

/// Words a route needs beyond its required flags to reach its own work.
const MORE: [(&str, &str); 1] = [("context set", "--agent walker --context fresh")];

fn wefton(data: &Path, repo: &Path, args: &[String]) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .current_dir(repo)
        .env_remove("WEFTON_ACTOR");
    // The walked routes run with the fixture's own empty home and an
    // empty executable search, never the person's: a probing route would
    // otherwise copy the person's installed codex (690 MB) into the
    // data dir.
    command.env("HOME", data.join("home"));
    command.env("PATH", data.join("bin"));
    let output = command.stdin(std::process::Stdio::null()).output().unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn sample(name: &str, value: &str, project: &str) -> String {
    match name {
        "project" => project.to_owned(),
        "actor" | "principal" | "from" => "human:walker".to_owned(),
        "disposition" => "accepted".to_owned(),
        "transport" => "stdio".to_owned(),
        _ if value == "path" => "sample-file".to_owned(),
        _ => "sample".to_owned(),
    }
}

#[test]
fn no_command_is_only_a_refusal() {
    let data = wefton_testkit::snapshot_tempdir();
    let repo = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let context = serde_json::json!({
            "installed_command": "/usr/bin/wefton",
            "dataDir": data.path(),
            "answers": {"runtime": "openai.codex", "variant": "plain"},
        });
        std::fs::write(data.path().join("context.json"), context.to_string()).unwrap();
        std::fs::create_dir(data.path().join("home")).unwrap();
        std::fs::create_dir(data.path().join("bin")).unwrap();
    }
    // No project is opened: a refusal of the whole command comes before any
    // record is looked up.
    let project = "project_0123456789abcdef0123456789abcdef";
    let help = wefton(data.path(), repo.path(), &words("--help"));
    let mut refused = Vec::new();
    let mut routes = 0;
    for group in catalog::bound_groups() {
        for spec in group.routes {
            // The help is the list of what the program offers on this system.
            let listed = help.lines().any(|line| {
                line.strip_prefix(spec.route)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            });
            if NOT_RUN.contains(&spec.route) || UNDECIDED.contains(&spec.route) || !listed {
                continue;
            }
            routes += 1;
            let mut args = words(spec.route);
            if let Some(positional) = spec.positional {
                args.push(positional.trim_matches(['<', '>', '[', ']']).to_owned());
            }
            for flag in spec.flags {
                let needed = flag.required || matches!(flag.name, "project" | "actor");
                if !needed {
                    continue;
                }
                args.push(format!("--{}", flag.name));
                if let Some(value) = flag.value {
                    args.push(sample(flag.name, value, project));
                }
            }
            for (route, more) in MORE {
                if route == spec.route {
                    args.extend(words(more));
                }
            }
            let said = wefton(data.path(), repo.path(), &args);
            println!(
                "ROUTE {} => {}",
                spec.route,
                said.lines().last().unwrap_or("")
            );
            if REFUSALS.iter().any(|mark| said.contains(mark)) {
                refused.push(format!("{}: {}", spec.route, said.trim()));
            }
        }
    }
    assert!(routes > 90, "the table was walked: {routes}");
    assert!(refused.is_empty(), "{}", refused.join("\n"));
    // TMPLEFT guard: the walked data dir never holds the person's
    // installed programs (a 690 MB runtime snapshot turns this red).
    const CAP: u64 = 50 * 1024 * 1024;
    let bytes = wefton_testkit::tree_bytes_capped(data.path(), CAP);
    assert!(
        bytes <= CAP,
        "TMPLEFT: the walked data dir holds {bytes} bytes (over 50 MiB)"
    );
}
