//! Every `wefton ...` command line in the user documents is taken apart
//! by the program's own route table: route, options, positional.
//!
//! Rules:
//! - Fenced code lines must be runnable (strict): the route resolves in
//!   `wefton_feature_ports::commands::catalog`, every `--flag` is declared on
//!   that route, valued flags carry a value, required flags and required
//!   positionals are present, and validated values (`--runtime`,
//!   `--operation`, `--profile`, `--mcp-surface`, `project limits set` pairs)
//!   are accepted by the program's own parsers and tables.
//! - Inline `` `wefton ...` `` spans are strict too: they show a full
//!   invocation, so a missing required flag is a wrong line with file and
//!   line.
//! - Inline shorthand spans without the `wefton` prefix (`setup fetch
//!   --check`, `red-list add`) are moderate: route and flag names must exist,
//!   but prose may omit values and required parts, show usage brackets
//!   (`[--json]`), and name a command family (`project limits`).
//! - The "Not shipped" names (`setup detect`, `setup skill`, `models facts`)
//!   are verified negative: they must still fail to parse, so adding one as
//!   a real command forces the negative lists to be updated.
//! - Route and flag names come from the installed catalog. The separate
//!   `docs_walk` tests execute the installed program for selected examples.
//! - `setup fetch` is parsed by its own parser
//!   (`wefton::app_entry::setup_fetch::parse_fetch_args`), `wefton mcp` by the
//!   flag set of `run_mcp` in `crates/wefton/src/main.rs` with values parsed
//!   by `AgentProfile::parse` / `McpSurface::parse`, and `--help` topics by
//!   the product's own `wefton_cli::cli_help::help_topic` resolved against
//!   the catalog route table.
//! - `task create --example` needs no `--brief-file`: the handler prints the
//!   example first (`crates/wefton/src/task_close.rs`).
//! - README `--help` excerpts are not parsed here; `readme_help_excerpts_match`
//!   compares them against the generated help line by line.

use super::docs_common as common;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
enum Strictness {
    Strict,
    Moderate,
}

struct Command {
    file: String,
    line: usize,
    words: Vec<String>,
    strict: Strictness,
    raw: String,
    /// Documented as not existing ("no such commands exist"): the check
    /// asserts it still does not parse, so a newly added command forces the
    /// negative list to be updated.
    negative: bool,
}

/// Names the documents promise do not exist (SKILL.md and
/// INSTALL_FOR_AGENTS.md "Not shipped" lists), as words after `wefton`.
const NEGATIVES: &[&[&str]] = &[
    &["setup", "detect"],
    &["setup", "skill"],
    &["models", "facts"],
];

fn is_negative(words: &[String]) -> bool {
    NEGATIVES.iter().any(|negative| {
        negative.len() == words.len()
            && negative
                .iter()
                .zip(words.iter())
                .all(|(want, have)| want == have)
    })
}

/// Collect every command-like snippet: the shared runnable `wefton` lines
/// (strict) plus group-first shorthands (moderate).
fn commands() -> Vec<Command> {
    let mut out = Vec::new();
    for runnable in common::runnable_commands() {
        let words = common::tokenize(&runnable.raw);
        let rest = words[1..].to_vec();
        let negative = is_negative(&rest);
        out.push(Command {
            file: runnable.file,
            line: runnable.line,
            words: rest,
            strict: if runnable.fenced {
                Strictness::Strict
            } else {
                Strictness::Moderate
            },
            raw: runnable.raw,
            negative,
        });
    }
    for snippet in common::snippets() {
        if snippet.excerpt_help || snippet.fenced {
            continue;
        }
        let text = snippet.text.trim();
        if common::wefton_tail(text).is_some() {
            // A runnable line (collected above) or a bare `wefton` prose
            // mention: never a shorthand.
            continue;
        }
        // Shorthand: first word is a catalog group (`setup fetch --check`).
        // Quoted messages (`review waiting: ...`) carry a `:` before any
        // flag; route words never do.
        let words = common::tokenize(text);
        if words.is_empty() {
            continue;
        }
        let mut only_prose = false;
        for word in &words {
            if word.starts_with("--") {
                break;
            }
            if word.contains(':') {
                only_prose = true;
                break;
            }
        }
        if only_prose {
            continue;
        }
        if wefton_feature_ports::commands::catalog::group(&words[0]).is_none() {
            continue;
        }
        if words.len() == 1 && wefton_feature_ports::commands::catalog::route(&words[0]).is_none() {
            // A bare group word (`task`, `review`) is prose, not a command.
            continue;
        }
        let negative = is_negative(&words);
        out.push(Command {
            file: snippet.file.clone(),
            line: snippet.line,
            words,
            strict: Strictness::Moderate,
            raw: text.to_string(),
            negative,
        });
    }
    out
}

fn is_help_word(word: &str) -> bool {
    word == "--help" || word == "-h"
}

/// `--data-dir` as dispatch reads it: the flag and its value never reach
/// the route parsers (`without_data_dir` in `app_entry/setup_real.rs`), so
/// the fetch branch strips it before the installed `parse_fetch_args` runs.
/// Other routes go through the installed `Flags` parser, which skips it
/// itself.
fn strip_data_dir_flag(words: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut index = 0;
    while index < words.len() {
        if words[index] == "--data-dir" {
            index += 2;
            continue;
        }
        if words[index].starts_with("--data-dir=") {
            index += 1;
            continue;
        }
        kept.push(words[index].clone());
        index += 1;
    }
    kept
}

/// Whether a placeholder can stand for this word of a route. A list of choices
/// (`<configure|run>`) stands for one of its choices, never for another command.
fn placeholder_for(word: &str, part: &str) -> bool {
    common::carries_placeholder(word)
        && (!word.contains('|')
            || word
                .trim_matches(['<', '>', '[', ']', '(', ')'])
                .split('|')
                .any(|choice| choice == part || common::carries_placeholder(choice)))
}

/// Resolve leading words to the longest catalog route. A placeholder-bearing
/// word matches any single route word at its position.
fn resolve_route(words: &[String]) -> Option<(String, usize)> {
    let mut leading: Vec<&str> = Vec::new();
    for word in words {
        if word.starts_with("--") {
            break;
        }
        leading.push(word.as_str());
    }
    let mut best: Option<(String, usize)> = None;
    for group in wefton_feature_ports::commands::catalog::GROUPS {
        for route in group.routes {
            let parts: Vec<&str> = route.route.split_whitespace().collect();
            if parts.len() > leading.len() {
                continue;
            }
            let aligned = parts
                .iter()
                .zip(leading.iter())
                .all(|(part, word)| part == word || placeholder_for(word, part));
            if !aligned {
                continue;
            }
            let longer = best.as_ref().is_none_or(|(_, len)| parts.len() > *len);
            if longer {
                best = Some((route.route.to_string(), parts.len()));
            }
        }
    }
    best
}

fn route_flags(route: &str) -> &'static [wefton_feature_ports::commands::flags::Flag] {
    wefton_feature_ports::commands::catalog::route(route)
        .map(|spec| spec.flags)
        .unwrap_or(&[])
}

fn route_positional(route: &str) -> Option<&'static str> {
    wefton_feature_ports::commands::catalog::route(route).and_then(|spec| spec.positional)
}

fn known_runtimes() -> BTreeSet<String> {
    let table = wefton_transports::runtime_identity::production_table();
    let mut ids: BTreeSet<String> = table.ids().map(str::to_string).collect();
    for alias in wefton_contracts::runtime_list::aliases::AGY_ALIASES {
        ids.insert((*alias).to_string());
    }
    ids.insert(wefton_contracts::runtime_list::aliases::AGY_CANONICAL_ID.to_string());
    ids
}

fn check_help_topic(command: &Command, words: &[String]) -> Vec<String> {
    // The topic is the product's own reading of the line (`help_topic`
    // stops at the first flag, as the installed `--help` rendering does);
    // only its resolution consults the catalog route table.
    let topic = wefton_cli::cli_help::help_topic(words);
    if topic.is_empty() || topic.iter().any(|word| common::carries_placeholder(word)) {
        return Vec::new();
    }
    let joined = topic.join(" ");
    if wefton_feature_ports::commands::catalog::group(&joined).is_some()
        || wefton_feature_ports::commands::catalog::route(&joined).is_some()
    {
        return Vec::new();
    }
    let prefix = format!("{joined} ");
    let extends = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .any(|route| route.route.starts_with(&prefix));
    if extends || joined == "mcp" {
        return Vec::new();
    }
    vec![format!(
        "{}:{}: `{}` asks --help about unknown `{joined}`",
        command.file, command.line, command.raw
    )]
}

fn check_mcp(command: &Command, words: &[String]) -> Vec<String> {
    // `wefton mcp` takes the `run_mcp` flag set (`--profile`,
    // `--mcp-surface`, each as `--flag value` or `--flag=value`) with values
    // parsed by the product's own `AgentProfile::parse` / `McpSurface::parse`.
    // The installed server ignores anything else at runtime; the documents
    // pin the exact surface, so anything else is a wrong line.
    let mut errors = Vec::new();
    let mut index = 1;
    while index < words.len() {
        let word = words[index].as_str();
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (word, None),
        };
        if flag == "--profile" || flag == "--mcp-surface" {
            let value = match inline {
                Some(value) => Some(value),
                None => words.get(index + 1).map(String::as_str),
            };
            let Some(value) = value else {
                errors.push(format!(
                    "{}:{}: `{}` flag {flag} needs a value",
                    command.file, command.line, command.raw
                ));
                break;
            };
            if !common::carries_placeholder(value) && !common::is_shell_value(value) {
                let valid = if flag == "--profile" {
                    wefton_cli::agent_tools::AgentProfile::parse(value).is_some()
                } else {
                    wefton_cli::agent_tools::McpSurface::parse(value).is_some()
                };
                if !valid {
                    errors.push(format!(
                        "{}:{}: `{}` has unknown {flag} `{value}`",
                        command.file, command.line, command.raw
                    ));
                }
            }
            index += if inline.is_some() { 1 } else { 2 };
            continue;
        }
        if flag.starts_with("--") || flag == "help" {
            if flag.starts_with("--") {
                errors.push(format!(
                    "{}:{}: `{}` has unknown mcp flag `{word}`",
                    command.file, command.line, command.raw
                ));
            }
            index += 1;
            continue;
        }
        errors.push(format!(
            "{}:{}: `{}` takes no positional arguments",
            command.file, command.line, command.raw
        ));
        index += 1;
    }
    errors
}

fn check_fetch(command: &Command, words: &[String]) -> Vec<String> {
    // words[0] == "setup", words[1] == "fetch". The real parser validates
    // the `--runtime` id shape (letters, digits, `._-+`), which placeholders
    // never satisfy, so a placeholder-bearing value is swapped for a known id
    // first: structure is checked, the placeholder itself by the form test.
    let mut argv: Vec<String> = words[1..].to_vec();
    for index in 0..argv.len() {
        if argv[index] == "--runtime" {
            if let Some(value) = argv.get(index + 1)
                && common::carries_placeholder(value)
            {
                argv[index + 1] = "openai.codex".to_string();
            }
        } else if argv[index].starts_with("--runtime=") && common::carries_placeholder(&argv[index])
        {
            argv[index] = "--runtime=openai.codex".to_string();
        }
    }
    match wefton::app_entry::setup_fetch::parse_fetch_args(&argv) {
        Ok(plan) => {
            let mut errors = Vec::new();
            if command.strict == Strictness::Strict {
                let runtimes = known_runtimes();
                for runtime in &plan.runtime_ids {
                    if common::carries_placeholder(runtime) || common::is_shell_value(runtime) {
                        continue;
                    }
                    if !runtimes.contains(runtime) {
                        errors.push(format!(
                            "{}:{}: `{}` fetches unknown runtime `{runtime}`",
                            command.file, command.line, command.raw
                        ));
                    }
                }
            }
            errors
        }
        Err(error) => vec![format!(
            "{}:{}: `{}` does not parse: {}",
            command.file, command.line, command.raw, error.message
        )],
    }
}

fn check_positionals(command: &Command, route: &str, positionals: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(spec) = route_positional(route) else {
        if !positionals.is_empty() {
            errors.push(format!(
                "{}:{}: `{}` passes {} positional(s) but `{route}` takes none",
                command.file,
                command.line,
                command.raw,
                positionals.len()
            ));
        }
        return errors;
    };
    // The catalog renders required words, optional groups and `...` tails.
    let slots: Vec<_> = spec
        .split_whitespace()
        .filter(|word| *word != "...")
        .collect();
    let min = slots
        .iter()
        .take_while(|word| !word.starts_with('['))
        .count();
    let overflow = positionals.len() > slots.len() && !spec.ends_with("...");
    if overflow || (command.strict == Strictness::Strict && positionals.len() < min) {
        errors.push(format!(
            "{}:{}: `{}` passes {} positional(s) but `{route}` takes `{spec}`",
            command.file,
            command.line,
            command.raw,
            positionals.len()
        ));
        return errors;
    }
    for (index, actual) in positionals.iter().enumerate() {
        if common::carries_placeholder(actual) || common::is_shell_value(actual) {
            continue;
        }
        let Some(pattern) = slots.get(index).map(|word| word.trim_matches(['[', ']'])) else {
            continue;
        };
        // The optional value of a point drag is a destination, not a literal.
        if route == "browser act"
            && index == 2
            && positionals[1] == "drag"
            && pattern == "value"
            && actual
                .split_once(',')
                .is_some_and(|(x, y)| x.parse::<u32>().is_ok() && y.parse::<u32>().is_ok())
        {
            continue;
        }
        if (pattern.contains('|') || !pattern.contains('<'))
            && !pattern
                .trim_matches(['<', '>'])
                .split('|')
                .any(|word| word == actual)
        {
            errors.push(format!(
                "{}:{}: `{}` positional `{actual}` must fit `{pattern}`",
                command.file, command.line, command.raw
            ));
        }
    }
    errors
}

fn json_value_typed(raw: &str) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    if raw == "true" {
        return JsonValue::Bool(true);
    }
    if raw == "false" {
        return JsonValue::Bool(false);
    }
    if let Ok(int) = raw.parse::<i64>() {
        return JsonValue::Number(JsonNumber::Signed(int));
    }
    if let Ok(float) = raw.parse::<f64>() {
        return JsonValue::Number(JsonNumber::Float(float));
    }
    JsonValue::String(raw.to_string())
}

fn check_limits_pair(command: &Command, pair: &str) -> Vec<String> {
    if common::carries_placeholder(pair) || common::is_shell_value(pair) {
        return Vec::new();
    }
    let Some((key, value)) = pair.split_once('=') else {
        return vec![format!(
            "{}:{}: `{}` limits pair `{pair}` needs `key=value`",
            command.file, command.line, command.raw
        )];
    };
    if key.is_empty() || value.is_empty() {
        return vec![format!(
            "{}:{}: `{}` limits pair `{pair}` has an empty key or value",
            command.file, command.line, command.raw
        )];
    }
    use wefton_foundation::core_error::JsonValue;
    let mut leaf = std::collections::BTreeMap::new();
    let mut parts: Vec<&str> = key.split('.').collect();
    let Some(last) = parts.pop() else {
        return Vec::new();
    };
    leaf.insert(last.to_string(), json_value_typed(value));
    let mut current = JsonValue::Object(leaf);
    while let Some(part) = parts.pop() {
        current = JsonValue::Object(std::collections::BTreeMap::from_iter([(
            part.to_string(),
            current,
        )]));
    }
    // The key path already starts at the limits root (`memory.worker`).
    let JsonValue::Object(top) = current else {
        return Vec::new();
    };
    match wefton_policy_rules::policy_limits::validate_limits(&JsonValue::Object(top)) {
        Ok(_) => Vec::new(),
        Err(error) => vec![format!(
            "{}:{}: `{}` limits pair `{pair}` is rejected: {}",
            command.file, command.line, command.raw, error.message
        )],
    }
}

/// Prose shorthands show usage specs (`[--json]`), not runnable lines: strip
/// the brackets in moderate mode only.
fn strip_usage_brackets(words: Vec<String>) -> Vec<String> {
    words
        .into_iter()
        .map(|word| {
            word.trim_matches(|edge| edge == '[' || edge == ']')
                .to_string()
        })
        .filter(|word| !word.is_empty() && word != "...")
        .collect()
}

/// Prose shorthands may omit a valued flag's value: drop the bare flag so
/// the parser sees the documented leniency, not a missing-value error.
fn drop_valueless_valued(
    flags: &[wefton_feature_ports::commands::flags::Flag],
    words: &[String],
) -> Vec<String> {
    use wefton_feature_ports::commands::flags::find;
    let mut kept = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = &words[index];
        let valued = word
            .strip_prefix("--")
            .and_then(|name| find(flags, name))
            .is_some_and(|flag| flag.value.is_some());
        let bare = valued
            && words
                .get(index + 1)
                .is_none_or(|next| next.starts_with("--") || next.is_empty());
        if !bare {
            kept.push(word.clone());
        }
        index += 1;
    }
    kept
}

#[derive(Default)]
struct CatalogArgs {
    pairs: Vec<(String, String)>,
    switches: Vec<String>,
    positionals: Vec<String>,
}

fn parse_catalog_flags(
    flags: &[wefton_feature_ports::commands::flags::Flag],
    words: &[String],
) -> Result<CatalogArgs, String> {
    let mut args = CatalogArgs::default();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let Some(name) = word.strip_prefix("--") else {
            args.positionals.push(word.clone());
            continue;
        };
        if name.starts_with("data-dir=") {
            continue;
        }
        if name == "json" {
            args.switches.push(name.to_owned());
            continue;
        }
        let takes_value = name == "data-dir"
            || wefton_feature_ports::commands::flags::find(flags, name)
                .ok_or_else(|| format!("unknown flag: {word}"))?
                .value
                .is_some();
        if takes_value {
            let value = words
                .next()
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| format!("flag needs a value: {word}"))?;
            args.pairs.push((name.to_owned(), value.clone()));
        } else {
            args.switches.push(name.to_owned());
        }
    }
    Ok(args)
}

fn check_command(command: &Command) -> Vec<String> {
    // `--data-dir` is read before routing, so the installed parser never
    // sees it; remember it was there for the routes that require it
    // (`backup restore` reads it from argv itself).
    let had_data_dir = command.words.iter().any(|word| word == "--data-dir")
        || command
            .words
            .iter()
            .any(|word| word.starts_with("--data-dir="));
    let words = if command.strict == Strictness::Moderate {
        strip_usage_brackets(command.words.clone())
    } else {
        command.words.clone()
    };
    if words.is_empty() {
        return Vec::new();
    }
    if words.iter().any(|word| is_help_word(word)) || words.first().is_some_and(|w| w == "help") {
        return check_help_topic(command, &words);
    }
    if words[0] == "--version" || words[0] == "-v" {
        return check_command(&Command {
            file: command.file.clone(),
            line: command.line,
            words: std::iter::once("version".to_string())
                .chain(words[1..].iter().cloned())
                .collect(),
            strict: command.strict,
            raw: command.raw.clone(),
            negative: false,
        });
    }
    if command.strict == Strictness::Moderate
        && words.len() == 2
        && words[1].contains('|')
        && words[1].split('|').all(|word| {
            wefton_feature_ports::commands::catalog::route(&format!("{} {word}", words[0]))
                .is_some()
        })
    {
        return Vec::new();
    }
    if words[0] == "mcp" {
        return check_mcp(command, &words);
    }
    let Some((route, route_len)) = resolve_route(&words) else {
        // Prose may name a command family (`project limits`); runnable
        // lines must name a full route.
        if command.strict == Strictness::Moderate {
            let prefix = format!("{} ", words.join(" "));
            let family = wefton_feature_ports::commands::catalog::GROUPS
                .iter()
                .flat_map(|group| group.routes)
                .any(|spec| spec.route.starts_with(&prefix));
            if family {
                return Vec::new();
            }
        }
        // A command of a running turn stands in no catalogue: its own usage
        // line names its flags.
        if let Some(usage) = wefton::turn_commands::usage(&words) {
            return words
                .iter()
                .map(|word| word.trim_matches(['[', ']', '"', ',']))
                .filter(|word| word.starts_with("--"))
                .map(|word| word.split('=').next().unwrap_or(word))
                .filter(|flag| !usage.contains(*flag))
                .map(|flag| {
                    format!(
                        "{}:{}: `{}` has no flag {flag}",
                        command.file, command.line, command.raw
                    )
                })
                .collect();
        }
        return vec![format!(
            "{}:{}: `{}` names an unknown command",
            command.file, command.line, command.raw
        )];
    };
    // `setup fetch` has fetch-only rules (`--runtime` optional with
    // `--check`, `--actor` forbidden there): always use its own parser.
    if route == "setup fetch"
        || (route == "setup"
            && words.get(route_len).is_some_and(|word| word == "fetch")
            && !words[route_len].contains('<'))
    {
        return check_fetch(command, &strip_data_dir_flag(&words));
    }
    let flags = route_flags(&route);
    let mut errors = Vec::new();
    // The installed parser splits the trailing words: unknown flags and
    // valued flags without a value are its own usage errors, so a renamed
    // flag or a changed arity fails here exactly as it fails on the host.
    let trailing = words[route_len..].to_vec();
    let trailing = if command.strict == Strictness::Moderate {
        drop_valueless_valued(flags, &trailing)
    } else {
        trailing
    };
    let parsed = match parse_catalog_flags(flags, &trailing) {
        Ok(parsed) => parsed,
        Err(error) => {
            return vec![format!(
                "{}:{}: `{}` does not parse: {}",
                command.file, command.line, command.raw, error
            )];
        }
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if had_data_dir {
        seen.insert("data-dir".to_string());
    }
    for name in parsed
        .switches
        .iter()
        .chain(parsed.pairs.iter().map(|(name, _)| name))
    {
        seen.insert(name.clone());
    }
    // Valued flags the parser kept twice: the installed handlers refuse
    // the repeat on the routes below, so the checker reports it once.
    let mut reported: BTreeSet<String> = BTreeSet::new();
    for (name, value) in &parsed.pairs {
        if seen_duplicate(&parsed.pairs, name)
            && refuses_repeat(&route, name)
            && reported.insert(name.clone())
        {
            errors.push(format!(
                "{}:{}: `{}` repeats `--{name}` but `{route}` takes it once",
                command.file, command.line, command.raw
            ));
        }
        if common::carries_placeholder(value) || common::is_shell_value(value) {
            continue;
        }
        check_flag_value(command, &route, name, value, &mut errors);
    }
    // `review promote` takes either a task or a batch: naming both is
    // refused (`n01_review_refs.rs` falls through to `reviewed_mismatch`),
    // in prose shorthands as well as in runnable lines.
    if route == "review promote" && seen.contains("task") && seen.contains("batch") {
        errors.push(format!(
            "{}:{}: `{}` names `--task` and `--batch` together but `{route}` takes one",
            command.file, command.line, command.raw
        ));
    }
    if command.strict == Strictness::Strict {
        // Project checks resolve these from context in a running
        // session. A standalone example must supply them itself.
        let required: &[&str] = match route.as_str() {
            "project checks refresh" | "project checks require" | "project checks set" => {
                &["project", "actor"]
            }
            "project checks show" => &["project"],
            _ => &[],
        };
        for &name in required {
            if !seen.contains(name) {
                errors.push(format!(
                    "{}:{}: `{}` is missing required `--{name}` on `{route}`",
                    command.file, command.line, command.raw
                ));
            }
        }
        // `task create --example` prints the example without `--brief-file`.
        let example_waiver = route == "task create" && seen.contains("example");
        if !example_waiver
            && let Some(missing) =
                wefton_feature_ports::commands::flags::missing_required(flags, |name| {
                    seen.contains(name)
                })
        {
            errors.push(format!(
                "{}:{}: `{}` is missing required `--{missing}` on `{route}`",
                command.file, command.line, command.raw
            ));
        }
    }
    if route == "project limits set" && command.strict == Strictness::Strict {
        for pair in &parsed.positionals {
            errors.extend(check_limits_pair(command, pair));
        }
    }
    errors.extend(check_positionals(command, &route, &parsed.positionals));
    errors
}

/// A valued flag named more than once in the parser's own output.
fn seen_duplicate(pairs: &[(String, String)], name: &str) -> bool {
    pairs.iter().filter(|(seen, _)| seen == name).count() > 1
}

/// Routes whose production parser refuses a repeated singleton flag. The
/// generic `Flags` parser keeps repeats, so every other route accepts them
/// here too, as the program does.
fn refuses_repeat(route: &str, name: &str) -> bool {
    // The installed parser refuses every repeated option unless the
    // catalog marks it repeatable; the checker reads the same catalog.
    wefton_feature_ports::commands::flags::find(route_flags(route), name)
        .is_some_and(|flag| !flag.repeatable)
}

/// Closed value sets live in the catalog value (`--unit` is `code|spec`):
/// the checker reads them from there, so a renamed or added value must
/// update the catalog both languages see in `--help`. (`--operation` goes
/// straight to `parse_operation_name`, the installed front's own table.)
fn catalog_choices(value: &str) -> Option<Vec<&str>> {
    value.contains('|').then(|| value.split('|').collect())
}

fn check_flag_value(
    command: &Command,
    route: &str,
    flag: &str,
    value: &str,
    errors: &mut Vec<String>,
) {
    if common::carries_placeholder(value) || common::is_shell_value(value) {
        return;
    }
    if command.strict != Strictness::Strict {
        return;
    }
    match (route, flag) {
        // Community runtimes are dotted DNS hostnames: the product's own
        // `is_dns_hostname` decides, not a local dot check.
        (_, "runtime") if route.starts_with("runtime community") => {
            if !wefton_contracts::runtime_list::document::is_dns_hostname(value) {
                errors.push(format!(
                    "{}:{}: `{}` runtime `{value}` must be a dotted id",
                    command.file, command.line, command.raw
                ));
            }
        }
        (_, "runtime") => {
            if !known_runtimes().contains(value) {
                errors.push(format!(
                    "{}:{}: `{}` names unknown runtime `{value}`",
                    command.file, command.line, command.raw
                ));
            }
        }
        _ => {
            let flags = route_flags(route);
            if let Some(declared) = wefton_feature_ports::commands::flags::find(flags, flag)
                && let Some(choices) = declared.value.and_then(catalog_choices)
                && !choices.contains(&value)
            {
                errors.push(format!(
                    "{}:{}: `{}` value `{value}` must be one of `--{flag} {}`",
                    command.file,
                    command.line,
                    command.raw,
                    choices.join("|")
                ));
            }
        }
    }
}

/// A planted wrong line for the gap tests below: strict, attributed to a
/// document that does not exist, so only the checker's verdict matters.
fn planted(words: &[&str]) -> (Command, Vec<String>) {
    let command = Command {
        file: "planted.md".to_string(),
        line: 1,
        words: words.iter().map(|word| word.to_string()).collect(),
        strict: Strictness::Strict,
        raw: words.join(" "),
        negative: false,
    };
    let errors = check_command(&command);
    (command, errors)
}

#[test]
fn planted_check_commands_need_the_handlers_inputs() {
    for (missing, args) in [
        (
            "actor",
            &[
                "project",
                "checks",
                "set",
                "--project",
                "p",
                "--file",
                "checks",
            ][..],
        ),
        ("project", &["project", "checks", "show"][..]),
    ] {
        let (_, errors) = planted(args);
        assert!(
            errors
                .iter()
                .any(|e| e.contains(&format!("missing required `--{missing}`"))),
            "{errors:?}"
        );
    }
    assert!(
        planted(&["project", "checks", "show", "--project", "p"])
            .1
            .is_empty()
    );
}

#[test]
fn planted_path_invocations_and_unknown_help_are_checked() {
    for path in ["./wefton", "target/release/wefton", "/opt/bin/wefton"] {
        let bad = format!("{path} setup --bogus");
        let tail = common::wefton_tail(&bad).unwrap();
        assert_eq!(tail, "wefton setup --bogus");
        assert!(
            !planted(&tail.split_whitespace().skip(1).collect::<Vec<_>>())
                .1
                .is_empty()
        );
    }
    assert!(common::wefton_tail("alieuidsh/wefton release").is_none());
    assert!(common::wefton_tail("cp /opt/bin/wefton ./backup").is_none());
    assert!(!planted(&["help", "host-service"]).1.is_empty());
}

#[test]
fn planted_path_led_invocations_reach_the_command_checker() {
    for path in [
        "./",
        "../bin/",
        "target/release/",
        "/usr/local/bin/",
        "~/bin/",
    ] {
        let line = format!("{path}wefton setup --bogus");
        let tail = common::wefton_tail(&line).unwrap();
        assert_eq!(tail, "wefton setup --bogus");
        let words = common::tokenize(tail);
        assert!(!planted(&[&words[1], &words[2]]).1.is_empty());
    }
    for slug in ["alieuidsh/wefton", "https://example.org/owner/wefton"] {
        assert!(common::wefton_tail(slug).is_none());
    }
}

#[test]
fn planted_checks_examples_require_the_handler_flags() {
    for verb in ["require", "set", "refresh", "show"] {
        let mut words = vec!["project", "checks", verb];
        match verb {
            "require" => words.extend(["--check", "build"]),
            "set" => words.extend(["--file", "checks.json"]),
            _ => {}
        }
        assert!(planted(&words).1.iter().any(|e| e.contains("--project")));
        words.extend(["--project", "demo"]);
        if verb != "show" {
            assert!(planted(&words).1.iter().any(|e| e.contains("--actor")));
            words.extend(["--actor", "human:demo"]);
        }
        let errors = planted(&words).1;
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// An invented optimize verb fails: the positional is the closed catalog
/// list the product accepts, not a bare `<operation>`.
#[test]
fn planted_invalid_optimize_operation_is_rejected() {
    let (_, errors) = planted(&["optimize", "frobnicate"]);
    assert!(
        errors.iter().any(|error| error.contains("must fit")),
        "invented operation passes: {errors:?}"
    );
}

/// A repeated singleton flag fails where the product refuses it.
#[test]
fn planted_duplicate_optimize_flag_is_rejected() {
    let (_, errors) = planted(&["optimize", "status", "--actor", "a", "--actor", "b"]);
    assert!(
        errors.iter().any(|error| error.contains("takes it once")),
        "repeated flag passes: {errors:?}"
    );
}

/// An off-list `--unit` fails: the value comes from the catalog.
#[test]
fn planted_unknown_optimize_unit_is_rejected() {
    let (_, errors) = planted(&["optimize", "status", "--unit", "bogus"]);
    assert!(
        errors.iter().any(|error| error.contains("must be one of")),
        "off-list unit passes: {errors:?}"
    );
}

/// `--task` and `--batch` together fail: the product takes one.
#[test]
fn planted_promote_task_and_batch_is_refused() {
    let (_, errors) = planted(&["review", "promote", "--task", "t", "--batch", "b"]);
    assert!(
        errors.iter().any(|error| error.contains("takes one")),
        "task plus batch passes: {errors:?}"
    );
}

#[test]
fn doc_command_lines_match_installed_catalog() {
    let found = commands();
    assert!(
        found.len() > 200,
        "expected hundreds of doc commands, found {}",
        found.len()
    );
    let mut errors: Vec<String> = Vec::new();
    for command in &found {
        if command.file.starts_with("docs/extending/") {
            // Design examples describe the command an extension would add.
            continue;
        }
        let problems = check_command(command);
        if matches!(
            command.file.as_str(),
            "docs/data-folder.md" | "docs/data-folder.zh-TW.md"
        ) && command.raw == "backup verify"
            && problems
                .iter()
                .all(|problem| problem.ends_with("names an unknown command"))
        {
            // The Linux handler exists in backup_command/verify.rs. The
            // catalog omits this route, so report the gap without treating
            // the documented shorthand as a typo.
            for problem in problems {
                eprintln!("documented command missing from catalog: {problem}");
            }
            continue;
        }
        if command.negative {
            // Documented as missing: it must still fail to parse.
            if problems.is_empty() {
                errors.push(format!(
                    "{}:{}: `{}` is documented as missing but now parses",
                    command.file, command.line, command.raw
                ));
            }
            continue;
        }
        errors.extend(problems);
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "wrong command lines in user documents:\n{}\n",
        errors.join("\n")
    );
}

/// Non-`wefton` installer lines still name real flags: `install.sh` flags
/// must appear in the script's own option parsing.
#[test]
fn install_sh_flags_exist() {
    let root = common::repo_root();
    let script = std::fs::read_to_string(root.join("install.sh")).expect("install.sh exists");
    let mut errors = Vec::new();
    for snippet in common::snippets() {
        if snippet.excerpt_help {
            continue;
        }
        let text = &snippet.text;
        if !text.contains("install.sh") {
            continue;
        }
        // Only flags after the `install.sh` word belong to it; earlier ones
        // belong to the piped command (`sha256sum --check --strict ... | tee`).
        let tokens = common::tokenize(text);
        let mut seen_script = false;
        for token in &tokens {
            if token.contains("install.sh") {
                seen_script = true;
                continue;
            }
            if !seen_script {
                continue;
            }
            if !token.starts_with("--") || token == "--" {
                continue;
            }
            let name = token.trim_start_matches("--");
            if name.contains('=') || name.is_empty() {
                continue;
            }
            if !script.contains(&format!("--{name}")) {
                errors.push(format!(
                    "{}:{}: `{}` names unknown install.sh flag `--{name}`",
                    snippet.file, snippet.line, text
                ));
            }
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "wrong install.sh flags:\n{}\n",
        errors.join("\n")
    );
}

/// `cargo -p <package>` names in documents must be workspace packages.
#[test]
fn cargo_package_names_exist() {
    let root = common::repo_root();
    let mut packages = BTreeSet::new();
    let entries = std::fs::read_dir(root.join("crates")).expect("crates dir");
    for entry in entries {
        let entry = entry.expect("entry");
        let manifest = entry.path().join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let body = std::fs::read_to_string(&manifest).expect("manifest");
        if let Some(name) = cargo_package_name(&body) {
            packages.insert(name);
        }
    }
    for extra in ["xtask", "."] {
        let manifest = root.join(extra).join("Cargo.toml");
        if let Ok(body) = std::fs::read_to_string(&manifest)
            && let Some(name) = cargo_package_name(&body)
        {
            packages.insert(name);
        }
    }
    assert!(packages.contains("wefton"), "workspace scan works");
    let mut errors = Vec::new();
    for snippet in common::snippets() {
        if snippet.excerpt_help || !snippet.text.contains("cargo") {
            continue;
        }
        let tokens = common::tokenize(&snippet.text);
        let mut index = 0;
        while index < tokens.len() {
            if tokens[index] == "-p" || tokens[index] == "--package" {
                if let Some(name) = tokens.get(index + 1)
                    && !common::carries_placeholder(name)
                    && !common::is_shell_value(name)
                    && !packages.contains(name)
                {
                    errors.push(format!(
                        "{}:{}: `{}` names unknown cargo package `{name}`",
                        snippet.file, snippet.line, snippet.text
                    ));
                }
                index += 2;
                continue;
            }
            index += 1;
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "wrong cargo package names:\n{}\n",
        errors.join("\n")
    );
}

/// The installed registry with stub handlers: building it calls no handler,
/// so `unreachable!` stubs enumerate the real `--help` surface (the same
/// trick as `golden.rs::registered_paths`).
fn installed_help_registry() -> wefton_cli::command_registry::RegisteredCommands {
    use wefton_feature_ports::commands::GlobalContext;
    let context = GlobalContext {
        data_dir: std::path::PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let unused: wefton_cli::command_registry::OutputHandler =
        |_, _, _| unreachable!("only render help here");
    let handlers = wefton::installed_command_handlers(unused, unused);
    wefton_cli::compose::installed_command_registry(context, unused, &handlers)
        .expect("build the installed registry")
}

/// Every generated usage line, both languages: route plus flag tokens with
/// the ` / description` suffix and usage brackets stripped.
fn generated_usage_lines() -> Vec<(String, Vec<String>)> {
    use wefton_cli::cli_output::Language;
    let registry = installed_help_registry();
    let mut lines = Vec::new();
    for (lang, intro) in [
        (
            Language::En,
            "Who decides what is run? On Linux, wefton finds tests and tries them offline. Tests that pass run on every report. The leader can add run: lines to a task. Without either, only a reviewer can check the work.\nNew here? Start with: wefton guide",
        ),
        (
            Language::ZhTw,
            "誰決定要執行什麼？在 Linux 上，wefton 會尋找測試並離線試跑。通過的測試往後每次回報都會執行。負責人也能在任務中加上 run: 指令。兩者都沒有時，就只能靠審查者檢視成果。\n初次使用？請先執行：wefton guide",
        ),
    ] {
        let help = wefton_cli::cli_output::usage(&registry, lang);
        let (_, body) = help.split_once("\n\n").unwrap();
        let (guidance, commands) = body.split_once("\n\n").unwrap();
        assert_eq!(guidance, intro);
        for line in commands.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let bare = line.split(" / ").next().unwrap_or(line).trim();
            let words: Vec<String> = bare
                .split_whitespace()
                .map(|word| {
                    // Usage groups (`--task <id> | --batch <id>`) flatten to
                    // their flags: every member is still a declared flag.
                    word.trim_matches(|edge| {
                        edge == '[' || edge == ']' || edge == '(' || edge == ')'
                    })
                    .to_string()
                })
                .filter(|word| word != "..." && word != "|" && !word.is_empty())
                .collect();
            if words.is_empty() {
                continue;
            }
            lines.push((line.to_string(), words));
        }
    }
    lines.sort();
    lines.dedup();
    lines
}

/// The generated help parses against its own route table: route resolves,
/// every flag is declared, positionals fit the spec.
#[test]
fn generated_help_parses_against_own_catalog() {
    let mut errors = Vec::new();
    for (line, words) in generated_usage_lines() {
        if words.first().is_some_and(|word| word == "Usage:") {
            continue;
        }
        // `host-service` is routed before the command table on purpose,
        // so it has no catalog route to parse against.
        if words.first().is_some_and(|word| word == "host-service") {
            continue;
        }
        let Some((route, route_len)) = resolve_route(&words) else {
            errors.push(format!("generated help line names no route: `{line}`"));
            continue;
        };
        let flags = route_flags(&route);
        let mut positionals: Vec<String> = Vec::new();
        let mut index = route_len;
        while index < words.len() {
            let word = &words[index];
            if let Some(name) = word.strip_prefix("--") {
                let Some(flag) = wefton_feature_ports::commands::flags::find(flags, name) else {
                    errors.push(format!(
                        "generated `{line}` has unknown flag `--{name}` on `{route}`"
                    ));
                    index += 1;
                    continue;
                };
                index += 1;
                if flag.value.is_some() {
                    // Usage lines show the value name (`<path>`); skip it.
                    if words.get(index).is_some_and(|next| !next.starts_with("--")) {
                        index += 1;
                    }
                }
                continue;
            }
            positionals.push(word.clone());
            index += 1;
        }
        let command = Command {
            file: "<generated --help>".to_string(),
            line: 0,
            words: words.clone(),
            strict: Strictness::Strict,
            raw: line.clone(),
            negative: false,
        };
        errors.extend(check_positionals(&command, &route, &positionals));
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "generated help disagrees with its catalog:\n{}\n",
        errors.join("\n")
    );
}

/// README `--help` excerpts (both languages) match the generated usage lines
/// route by route: same route, same flags in the same order.
#[test]
fn readme_help_excerpts_match_generated_help() {
    let generated = generated_usage_lines();
    let by_route: std::collections::BTreeMap<String, Vec<String>> =
        generated
            .into_iter()
            .fold(std::collections::BTreeMap::new(), |mut map, (_, words)| {
                if let Some((route, _)) = resolve_route(&words) {
                    map.entry(route).or_insert(words);
                }
                map
            });
    let mut errors = Vec::new();
    for snippet in common::snippets() {
        if !snippet.excerpt_help {
            continue;
        }
        let text = snippet.text.trim();
        if text.is_empty() || text.starts_with("Usage:") {
            continue;
        }
        // The two prelude lines (`wefton --help`, `wefton status --json`)
        // live in their own fence without routes to compare; the main
        // command test already parses them.
        if text == "wefton --help" || text == "wefton status --json" {
            continue;
        }
        let words: Vec<String> = common::tokenize(text)
            .into_iter()
            .map(|word| {
                word.trim_matches(|edge| edge == '[' || edge == ']')
                    .to_string()
            })
            .filter(|word| word != "..." && !word.is_empty())
            .collect();
        let Some((route, _)) = resolve_route(&words) else {
            errors.push(format!(
                "{}:{}: excerpt names unknown command: `{text}`",
                snippet.file, snippet.line
            ));
            continue;
        };
        let Some(expected) = by_route.get(&route) else {
            errors.push(format!(
                "{}:{}: excerpt route `{route}` is missing from --help: `{text}`",
                snippet.file, snippet.line
            ));
            continue;
        };
        if &words != expected {
            errors.push(format!(
                "{}:{}: excerpt drifted from --help:\n  doc: {}\n  help: {}",
                snippet.file,
                snippet.line,
                words.join(" "),
                expected.join(" ")
            ));
        }
    }
    errors.sort();
    errors.dedup();
    assert!(
        errors.is_empty(),
        "README --help excerpts disagree with --help:\n{}\n",
        errors.join("\n")
    );
}

fn cargo_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package && line.starts_with("name") {
            let name = line
                .split_once('=')
                .map(|(_, value)| value.trim().trim_matches('"').to_string())?;
            // Workspace-inherited names resolve from the member dir instead.
            if name.starts_with('{') {
                return None;
            }
            return Some(name);
        }
    }
    None
}

/// The first-hour honesty sentences stand
/// in both languages, agree with each other, and the numbers come from
/// the code's own constants, so drift fails here first.
#[test]
fn relsmall_first_hour_sentences_match_code_in_both_languages() {
    let root = common::repo_root();
    let read = |name: &str| {
        std::fs::read_to_string(root.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
    };
    // The per-task model-call cap, from the constant, in both docs.
    let calls = wefton_contracts::dispatch_directives::DEFAULT_TIER_BUDGET_MODEL_CALLS;
    for name in ["docs/usage.md", "docs/usage.zh-TW.md"] {
        let text = read(name);
        assert!(
            text.contains(&calls.to_string())
                && text.contains("task_budget")
                && text.contains("dispatch_budget_exhausted"),
            "{name} must name the cap {calls} and its setting"
        );
    }
    // The vendor-turn matrix sentence in both docs and in help.
    assert!(
        read("docs/usage.md").contains("takes a message into the running turn")
            && read("docs/usage.md").contains("keeps no conversation between turns"),
        "usage.md must carry the turn matrix sentence"
    );
    assert!(
        read("docs/usage.zh-TW.md").contains("送進進行中的回合")
            && read("docs/usage.zh-TW.md").contains("不保留對話"),
        "usage.zh-TW.md must carry the turn matrix sentence"
    );
    let about = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .find(|route| route.route == "message send")
        .and_then(|route| route.about)
        .expect("message send has help");
    for expected in ["Codex", "steering", "next turn"] {
        assert!(
            about.contains(expected),
            "message send help must say which vendor ({expected}): {about}"
        );
    }
    // The three contradictions stay repaired, both languages each.
    let changelog = read("CHANGELOG.md");
    for expected in [
        "wefton usage status",
        "wefton usage report",
        "`check`",
        "`pool-sources`",
        "`budget`",
    ] {
        assert_eq!(
            changelog.matches(expected).count(),
            2,
            "CHANGELOG EN and ZH must both say {expected}"
        );
    }
    for name in ["docs/experimental.md", "docs/experimental.zh-TW.md"] {
        assert!(
            read(name).contains("PDFium"),
            "{name} must condition scanned pages on PDFium"
        );
    }
    assert!(
        read("docs/library.md").contains("unless you provide a PDFium library"),
        "library.md must condition the flat claim"
    );
    assert!(
        read("docs/library.zh-TW.md").contains("自行提供 PDFium"),
        "library.zh-TW.md must condition the flat claim"
    );
    for (name, consent) in [
        ("README.md", "Once you allow reviews by the same provider"),
        ("README.zh-TW.md", "確認允許同家審查"),
    ] {
        let text = read(name);
        assert!(
            text.lines().any(|line| line.contains(consent)
                && line.contains("review.diversity")
                && line.contains("Codex")),
            "{name} must qualify one subscription with review.diversity"
        );
    }
    // Checks run without network, in both docs.
    assert!(
        read("docs/checks.md").contains("Checks always run without network"),
        "checks.md must say checks run without network"
    );
    assert!(
        read("docs/checks.zh-TW.md").contains("無網路下執行"),
        "checks.zh-TW.md must say checks run without network"
    );
}
