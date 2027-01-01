//! The whole command catalog (routes, flags, positionals, help lines in help order, subcommands
//! and Windows routing) compared byte for byte with tests/it/data/command_catalog_<os>.txt.
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::catalog;
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};

#[test]
fn catalog_lookups_share_the_listed_groups_routes_and_pages() {
    use wefton_feature_ports::commands::guide;

    for &group in catalog::GROUPS {
        assert!(std::ptr::eq(group, catalog::group(group.group).unwrap()));
        for route in group.routes {
            assert!(std::ptr::eq(route, catalog::route(route.route).unwrap()));
        }
    }
    for page in guide::PAGES {
        assert!(std::ptr::eq(page, guide::page(page.topic).unwrap()));
    }
}

fn context(platform: &str) -> GlobalContext {
    GlobalContext {
        data_dir: PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: platform.into(),
    }
}

fn group_names() -> Vec<&'static str> {
    let mut names: Vec<_> = wefton::commands::table()
        .iter()
        .map(|entry| entry.group)
        .collect();
    names.extend(["version", "batch", "no-such-group"]);
    names
}

fn routes(out: &mut String, windows: bool) {
    // By name: the table is only searched by route, so its source order is not behaviour.
    let mut routes: Vec<_> = catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .collect();
    routes.sort_by_key(|spec| spec.route);
    for spec in routes {
        let flags: Vec<String> = spec
            .flags_for_windows(windows)
            .iter()
            .map(|flag| {
                let value = flag
                    .value
                    .map(|value| format!(" <{value}>"))
                    .unwrap_or_default();
                let required = if flag.required { " required" } else { "" };
                format!("--{}{value}{required}", flag.name)
            })
            .collect();
        let positional = spec.positional.unwrap_or("-");
        let _ = writeln!(
            out,
            "route {} | positional {positional} | flags {}",
            spec.route,
            flags.join(", ")
        );
    }
}

fn subcommands(words: &[impl AsRef<str>]) -> String {
    words
        .iter()
        .map(|word| format!(" {}", word.as_ref()))
        .collect()
}

fn registry(
    out: &mut String,
    handlers: &[(&str, OutputHandler)],
    ok: OutputHandler,
    platform: &str,
) {
    let registry = wefton_cli::compose::installed_command_registry_for_target(
        context(platform),
        ok,
        handlers,
        platform == "windows",
    )
    .expect("build the installed registry");
    for spec in registry.commands() {
        let _ = writeln!(
            out,
            "group {} | subcommands{}",
            spec.group,
            subcommands(&spec.subcommands)
        );
        for line in &spec.usage {
            let _ = writeln!(out, "usage {line}");
        }
    }
}

fn windows(out: &mut String, platform: &str) {
    use wefton::win_check::{ALL_GROUPS, LIFTED_GROUPS, STATE_GROUPS, handler_target};
    for name in group_names() {
        let words = wefton_cli::compose::group_subcommands_for(name, platform == "windows");
        let _ = writeln!(out, "subcommands {name} |{}", subcommands(&words));
        for os in ["linux", "windows", "macos"] {
            let target = handler_target(os, name);
            let _ = writeln!(out, "windows-target {os} {name} | {target:?}");
        }
    }
    for (name, groups) in [
        ("ALL_GROUPS", &ALL_GROUPS[..]),
        ("LIFTED_GROUPS", &LIFTED_GROUPS[..]),
        ("STATE_GROUPS", &STATE_GROUPS[..]),
    ] {
        let mut sorted = groups.to_vec();
        sorted.sort_unstable();
        let _ = writeln!(out, "windows-list {name} | {}", sorted.join(" "));
    }
}

fn catalog_dump(platform: &str) -> String {
    let mut out = String::new();
    routes(&mut out, platform == "windows");
    let ok: OutputHandler = |_, _, _| Ok(ExitCode::Success);
    let handlers: Vec<(&str, OutputHandler)> =
        group_names().into_iter().map(|name| (name, ok)).collect();
    registry(&mut out, &handlers, ok, platform);
    windows(&mut out, platform);
    let refuse: OutputHandler = |_, _, _| Ok(ExitCode::UsageError);
    let handlers: Vec<(&str, OutputHandler)> = group_names()
        .into_iter()
        .map(|name| (name, refuse))
        .collect();
    for argv in [
        &["sandbox"][..],
        &["sandbox", "explain"],
        &["sandbox", "probe"],
        &["sandbox", "clear-grant"],
        &["sandbox", "no-such-word"],
    ] {
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let exit = wefton_cli::compose::run_installed_command_with_handlers(
            &argv,
            context(platform),
            ok,
            &handlers,
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("{argv:?}: {}", failure.cause.message));
        let hint = String::from_utf8_lossy(&stderr).contains("wefton setup");
        let _ = writeln!(
            out,
            "probe {} | {exit:?} | setup-hint {hint}",
            argv.join(" ")
        );
    }
    out
}

#[test]
fn command_catalog_matches_snapshot() {
    for platform in ["linux", "windows"] {
        assert_snapshot(platform, &catalog_dump(platform));
    }
}

fn assert_snapshot(platform: &str, dump: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/it/data/command_catalog_{platform}.txt"));
    if std::env::var_os("WEFTON_UPDATE_COMMAND_CATALOG").is_some() {
        wefton_testkit::exec_fixture::write_atomic(&path, dump.as_bytes())
            .expect("write the catalog snapshot");
    }
    const LIMIT: u64 = 1024 * 1024;
    let mut want = String::new();
    std::fs::File::open(&path)
        .expect("open the catalog snapshot")
        .take(LIMIT + 1)
        .read_to_string(&mut want)
        .expect("read the catalog snapshot");
    assert!(
        want.len() as u64 <= LIMIT,
        "{platform} catalog snapshot exceeds {LIMIT} bytes"
    );
    let want = want.replace("\r\n", "\n");
    if let Some((index, (got, want))) = dump
        .lines()
        .zip(want.lines())
        .enumerate()
        .find(|(_, (got, want))| got != want)
    {
        println!("-----BEGIN COMMAND CATALOG-----\n{dump}-----END COMMAND CATALOG-----");
        panic!(
            "{platform} command catalog line {}: got {got:?}, snapshot {want:?}",
            index + 1
        );
    }
    assert!(
        dump == want,
        "{platform} command catalog length or final newline differs"
    );
}

#[test]
fn every_catalog_file_is_listed_once_in_order() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../feature-ports/src/commands/catalog");
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .expect("read the catalog directory")
        .map(|entry| {
            let name = entry.expect("catalog entry").file_name();
            name.to_string_lossy().trim_end_matches(".rs").to_owned()
        })
        .collect();
    files.sort();
    // `mod` is a keyword, so its catalog file is `mod_group.rs`.
    let files: Vec<String> = files
        .into_iter()
        .map(|file| {
            if file == "mod_group" {
                "mod".to_owned()
            } else {
                file
            }
        })
        .collect();
    let listed: Vec<String> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .map(|spec| spec.group.replace('-', "_"))
        .collect();
    assert_eq!(listed, files);
}
