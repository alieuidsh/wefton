//! Linux handler for the browser verbs (design section 5.2). Every reply
//! is one JSON value; large text is capped and the full text is written to
//! a file inside the space.
#[path = "browser_batch.rs"]
mod batch;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// The fixed usage syntax: no value is interpolated into the command.
const SYNTAX: &str = "wefton browser open|snap|find|act|shot|close|batch";
/// The fixed usage syntax: no value is interpolated into the command.
const SYNTAX_ZH: &str = "wefton browser open|snap|find|act|shot|close|batch";

fn usage(en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: wefton_cli::ui_text::pick(
            &format!("Usage: {SYNTAX} ({en})"),
            &format!("用法：{SYNTAX_ZH}（{zh}）"),
        )
        .to_owned(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("usage_error".into()),
        )]
        .into(),
    }
}

fn io_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            "Could not write the browser reply.",
            "無法寫入瀏覽器回覆。",
        )
        .to_owned(),
        details: Default::default(),
    }
}

fn write_json(out: &mut dyn Write, body: &serde_json::Value) -> Result<ExitCode, WeftonError> {
    writeln!(out, "{body}").map_err(|_| io_error())?;
    Ok(ExitCode::Success)
}

fn snap_body(
    context: &GlobalContext,
    space: &str,
    snap: &crate::browser_session::SnapResult,
) -> Result<serde_json::Value, WeftonError> {
    let space_root = crate::web_fetch::space_dir(&context.data_dir, space);
    let full_text = snap.lines.join("\n");
    // Written beneath the space root with no link followed: the guest
    // can write this directory, so a planted link is refused.
    let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
    let full_path = crate::web_fetch::write_space_file(
        &pin,
        &space_root,
        "web",
        &format!("{}.snap.txt", snap.epoch),
        full_text.as_bytes(),
    )?;
    let (preview, clipped) = crate::web_fetch::cap_text(
        snap.preview.as_deref().unwrap_or(&full_text),
        crate::web_fetch::REPLY_CAP,
    );
    let truncated = clipped || snap.preview.is_some();
    let held = wefton_foundation::redact::held_value_registry();
    let items: Vec<String> = preview
        .lines()
        .map(|item| wefton_foundation::redact::scrub_secrets(item, &held))
        .collect();
    let title = wefton_foundation::redact::scrub_secrets(&snap.title, &held);
    Ok(serde_json::json!({
        "ok": true,
        "ref_epoch": snap.epoch,
        "url": snap.url,
        "title": title,
        "items": items,
        "truncated": truncated,
        "full_path": full_path.to_string_lossy(),
        "est_tokens": wefton_foundation::token_estimate::est_tokens(&preview),
    }))
}

fn snapshot_reply(
    context: &GlobalContext,
    space: &str,
    result: Result<crate::browser_session::SnapResult, WeftonError>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match result {
        Ok(snap) => {
            let mut body = snap_body(context, space, &snap)?;
            if let Some(change) = snap.change {
                body["change"] = change.into();
            }
            write_json(out, &body)
        }
        Err(error) => {
            let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
                error.details.get("reason")
            else {
                return Err(error);
            };
            if !matches!(reason.as_str(), "click_missed" | "stale_ref") {
                return Err(error);
            }
            let snap = crate::browser_session::snap_with_options(
                &context.data_dir,
                space,
                None,
                &crate::browser_session::SnapOptions {
                    interactive: true,
                    ..Default::default()
                },
            )?;
            let mut body = snap_body(context, space, &snap)?;
            body["ok"] = false.into();
            body["change"] = "nothing changed".into();
            body["reason"] = reason.clone().into();
            let held = wefton_foundation::redact::held_value_registry();
            body["message"] =
                wefton_foundation::redact::scrub_secrets(&error.message, &held).into();
            write_json(out, &body)?;
            Ok(ExitCode::RuntimeFailure)
        }
    }
}

fn find_body(
    epoch: u64,
    url: &str,
    title: &str,
    preview: &str,
    truncated: bool,
) -> serde_json::Value {
    let held = wefton_foundation::redact::held_value_registry();
    let title = wefton_foundation::redact::scrub_secrets(title, &held);
    let items: Vec<String> = preview
        .lines()
        .map(|line| wefton_foundation::redact::scrub_secrets(line, &held))
        .collect();
    serde_json::json!({
        "ok": true,
        "ref_epoch": epoch,
        "url": url,
        "title": title,
        "items": items,
        "truncated": truncated,
        "est_tokens": wefton_foundation::token_estimate::est_tokens(preview),
    })
}

/// The policy one browser verb runs under: the project (the flag, or
/// the folder this runs in), its network mode, and whether a person
/// asks. A folder two projects share names both; an unreadable store
/// falls back to no project, which is the strictest posture.
struct Policy {
    project: Option<String>,
    mode: wefton_contracts::platform_policy_records::NetworkMode,
    human: bool,
}

/// The project one browser verb addresses: the flag, or the folder
/// this runs in. Every verb resolves it, so `snap`, `find`, `act`,
/// `shot` and `close` in a project folder drive the same space the
/// folder's `open` started. A folder two projects share names both,
/// exactly as `open` does; an unreadable store falls back to no
/// project, which is the strictest posture.
fn verb_project(context: &GlobalContext, parsed: &Parsed) -> Result<Option<String>, WeftonError> {
    match crate::context_defaults::project_guess(parsed.project.as_deref(), context) {
        Ok(crate::context_defaults::ProjectGuess::Found(project)) => Ok(Some(project)),
        Ok(crate::context_defaults::ProjectGuess::NotFound) => Ok(None),
        Ok(crate::context_defaults::ProjectGuess::Tie(ids)) => {
            Err(crate::context_defaults::missing_project(&ids))
        }
        Err(_) => Ok(None),
    }
}

fn open_scope(context: &GlobalContext, resolved: &Policy) -> crate::browser_session::OpenScope {
    // A person with the full network opens project files: the
    // launch shows the project folder read-only.
    let file_root = if resolved.human
        && resolved.mode == wefton_contracts::platform_policy_records::NetworkMode::Full
    {
        resolved
            .project
            .as_deref()
            .and_then(|project| crate::web_fetch::project_folder(&context.data_dir, project))
    } else {
        None
    };
    crate::browser_session::OpenScope {
        human: resolved.human,
        file_root,
        // The open check judges the page kind and narrows the
        // launch scope to it (project bind and private access).
        private_page: false,
    }
}

fn policy(context: &GlobalContext, parsed: &Parsed) -> Result<Policy, WeftonError> {
    let claimed =
        wefton_cli::cli_context::has_agent_identity(&crate::context_command::captured_env());
    let project = verb_project(context, parsed)?;
    let mode = crate::web_fetch::browser_network_mode(
        &context.data_dir,
        project.as_deref(),
        parsed.actor.as_deref(),
        claimed,
    )?;
    let mode = crate::web_fetch::ensure_browser_allowed(mode)?;
    let human = match parsed
        .actor
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => true,
        Some(actor) => !matches!(
            wefton_policy_rules::rbac::parse_principal(actor),
            wefton_policy_rules::rbac::Principal::Agent(_)
        ),
    };
    Ok(Policy {
        project,
        mode,
        human,
    })
}

/// Words and flags of one browser verb, split by the declared flags of
/// that verb. An unknown flag is a usage error, never silently dropped.
struct Parsed {
    words: Vec<String>,
    project: Option<String>,
    actor: Option<String>,
    keep: Option<String>,
    snap_options: crate::browser_session::SnapOptions,
    full: bool,
}

fn browser_verb(argv: &[String]) -> &str {
    let verb = argv.get(1).map_or("", String::as_str);
    let source = verb.starts_with('e') || verb.contains(',');
    let drag = source && argv.get(2).is_some_and(|v| v == "drag");
    if verb == "drag" || drag { "act" } else { verb }
}

fn parse(argv: &[String], verb: &str, context: &GlobalContext) -> Result<Parsed, WeftonError> {
    let mut parsed = Parsed {
        words: Vec::new(),
        project: context.project.clone(),
        actor: context.actor.clone(),
        keep: None,
        snap_options: crate::browser_session::SnapOptions::default(),
        full: false,
    };
    let point = |s: &str| crate::browser_session::drag_delta(s).is_some();
    let mut index = 1 + usize::from(argv[1] == verb);
    while index < argv.len() {
        let word = argv[index].clone();
        let (name, inline_value) = match word.strip_prefix("--") {
            Some(rest) => match rest.split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (rest.to_owned(), None),
            },
            None => {
                let signed_value = verb == "act"
                    && parsed.words.len() == 2
                    && match parsed.words[1].as_str() {
                        "resize" => true,
                        "set" => word.parse::<f64>().is_ok_and(f64::is_finite),
                        _ => false,
                    };
                let drag = parsed.words.iter().take(2).any(|w| w == "drag");
                let signed_point =
                    verb == "act" && (drag || parsed.words.is_empty() && point(&word));
                if word.starts_with('-') && word.len() > 1 && !signed_value && !signed_point {
                    return Err(usage(
                        &format!("unknown flag: {word}"),
                        &format!("未知選項：{word}"),
                    ));
                }
                parsed.words.push(word.clone());
                index += 1;
                continue;
            }
        };
        let value = match inline_value {
            Some(value) => Some(value),
            None => {
                // Flags that take a value consume the next word.
                if matches!(
                    name.as_str(),
                    "data-dir" | "project" | "actor" | "keep" | "depth" | "scope"
                ) {
                    index += 1;
                    Some(argv.get(index).cloned().ok_or_else(|| {
                        usage(
                            &format!("--{name} needs a value"),
                            &format!("--{name} 需要值"),
                        )
                    })?)
                } else {
                    None
                }
            }
        };
        if matches!(name.as_str(), "data-dir" | "project" | "actor")
            && value.as_deref().is_none_or(|value| value.trim().is_empty())
        {
            return Err(usage(
                &format!("--{name} needs a value"),
                &format!("--{name} 需要值"),
            ));
        }
        match (verb, name.as_str()) {
            (_, "data-dir" | "json") => {}
            (_, "project") => parsed.project = value,
            (_, "actor") => parsed.actor = value,
            ("open", "keep") => {
                parsed.keep = value;
            }
            ("snap", "all") => parsed.snap_options.all = true,
            ("snap", "interactive") => parsed.snap_options.interactive = true,
            ("snap", "depth") => {
                let Some(value) = value else {
                    return Err(usage("--depth needs a number", "--depth 需要數字"));
                };
                parsed.snap_options.depth = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| usage("--depth needs a number", "--depth 需要數字"))?,
                );
            }
            ("snap", "scope") => {
                parsed.snap_options.scope = value;
            }
            ("shot", "full") => parsed.full = true,
            _ => {
                return Err(usage(
                    &format!("unknown flag: --{name}"),
                    &format!("未知選項：--{name}"),
                ));
            }
        }
        index += 1;
    }
    let w = &mut parsed.words;
    if verb == "act" && w.len() >= 2 {
        if w[0] == "drag" {
            w.swap(0, 1);
        }
        // Six words is the longest drag. Keep a seventh to reject trailing arguments.
        let args = w.iter().take(7).map(String::as_str).collect::<Vec<_>>();
        let by_ref = !point(&w[0]);
        let dest_ref = |d: &str| by_ref && crate::browser_session::check_reference(d).is_ok();
        let mouse = ["drag", "resize", "mousedown", "mousemove", "mouseup"];
        let dest = match &args[1..] {
            ["drag", a, b] | ["drag", "from", a, "to", b] if by_ref && point(a) && point(b) => {
                Some(format!("{a} {b}"))
            }
            ["drag", "by", d] | ["resize", d] if by_ref && point(d) => Some(format!("by:{d}")),
            ["drag", d] | ["drag", "to", d] if point(d) || dest_ref(d) => Some(d.to_string()),
            [a, ..] if mouse.contains(a) => {
                use wefton_foundation::next_command::PrintedCommand;
                let cmd = PrintedCommand::wefton(&["browser", "act", &w[0], "drag"]);
                let cmd = if by_ref { cmd.arg("by") } else { cmd };
                let hint = cmd.arg("20,20").to_sh();
                return Err(usage(&hint, &hint));
            }
            _ => None,
        };
        if let Some(d) = dest {
            w.splice(1.., ["drag".into(), d]);
        }
    }
    // A word nobody reads would make a mistyped command look successful.
    let most = match verb {
        "open" | "find" | "batch" => 1,
        "act" => 3,
        _ => 0,
    };
    if let Some(extra) = parsed.words.get(most) {
        return Err(usage(
            &format!("unexpected word: {extra}"),
            &format!("多出的參數：{extra}"),
        ));
    }
    Ok(parsed)
}

pub fn browser(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let verb = browser_verb(argv);
    if !matches!(
        verb,
        "open" | "snap" | "find" | "act" | "shot" | "close" | "batch"
    ) {
        return Err(usage("unknown browser action", "未知的瀏覽器動作"));
    }
    // Inside a supervised turn without a door the page tool is off, with
    // the supervisor's reason; outside a turn this never fires.
    if let Some(reason) = crate::turn_supervisor::browser_off_reason() {
        return Err(crate::browser_session::turn_off_error(&reason));
    }
    // Flags first: --project and --actor decide the policy and the space.
    let parsed = parse(argv, verb, context)?;
    // Every verb resolves the project (the flag, or the folder this
    // runs in), so each drives the same space the folder's `open`
    // started. Only an open resolves the full network policy.
    let resolved = if verb == "open" {
        Some(policy(context, &parsed)?)
    } else {
        None
    };
    let project = match &resolved {
        Some(policy) => policy.project.clone(),
        None => verb_project(context, &parsed)?,
    }
    .or(parsed.project.clone());
    // A turn drives one space: the supervisor's door names it, and the
    // session state the door's worker shares lives exactly there.
    let space = if context.data_dir == crate::browser_session::sandbox_data_dir_path()
        || context.data_dir == crate::turn_supervisor::turn_dir()
    {
        crate::browser_session::SANDBOX_SPACE.to_owned()
    } else {
        crate::web_fetch::space_key(project.as_deref(), parsed.actor.as_deref())
    };
    match verb {
        "batch" => batch::run(context, &parsed, &space, false, out),
        "open" => {
            let resolved = resolved.expect("open resolves its policy");
            let url = parsed
                .words
                .first()
                .ok_or_else(|| usage("open needs an address", "open 需要網址"))?;
            let scope = open_scope(context, &resolved);
            let snap = crate::browser_session::open_url(
                &context.data_dir,
                &space,
                parsed.keep.as_deref(),
                url,
                resolved.mode,
                &scope,
            )?;
            let body = snap_body(context, &space, &snap)?;
            write_json(out, &body)
        }
        "snap" => {
            let snap = crate::browser_session::snap_with_options(
                &context.data_dir,
                &space,
                None,
                &parsed.snap_options,
            );
            snapshot_reply(context, &space, snap, out)
        }
        "find" => {
            let pattern = parsed
                .words
                .first()
                .ok_or_else(|| usage("find needs text", "find 需要文字"))?;
            let snap = crate::browser_session::snap(&context.data_dir, &space, None)?;
            let matched = find_lines(&snap.lines, pattern)?;
            let joined = matched.join("\n");
            let (preview, truncated) =
                crate::web_fetch::cap_text(&joined, crate::web_fetch::REPLY_CAP);
            let body = find_body(snap.epoch, &snap.url, &snap.title, &preview, truncated);
            write_json(out, &body)
        }
        "act" => {
            let reference = parsed
                .words
                .first()
                .ok_or_else(|| usage("act needs a reference", "act 需要元素編號"))?;
            let action = parsed
                .words
                .get(1)
                .ok_or_else(|| usage("act needs an action", "act 需要動作"))?;
            let value = parsed.words.get(2).map(String::as_str);
            let result =
                crate::browser_session::act(&context.data_dir, &space, reference, action, value);
            snapshot_reply(context, &space, result, out)
        }
        "shot" => {
            let path = crate::browser_session::shot(&context.data_dir, &space, parsed.full)?;
            let body = serde_json::json!({
                "ok": true,
                "path": path.to_string_lossy(),
                "actions": ["wefton browser act X,Y click", "wefton browser act X,Y drag X,Y"],
            });
            write_json(out, &body)
        }
        "close" => {
            let lay = crate::browser_session::turn_lay(crate::browser_session::layout(
                &context.data_dir,
                &space,
                None,
            ));
            // In a turn closing the worker is a door request: the
            // supervisor ends its own child. The client never ends a
            // process by an id it was told.
            if crate::turn_supervisor::door_present() {
                use crate::turn_supervisor::DoorFailure;
                match crate::turn_supervisor::request_turn_close() {
                    Ok(()) => {
                        let closed = lay.session_file.is_file();
                        let _ = std::fs::remove_file(&lay.session_file);
                        let body = serde_json::json!({"ok": true, "closed": closed});
                        write_json(out, &body)
                    }
                    Err(DoorFailure::NoDoor) => {
                        let closed = crate::browser_session::close_session(&lay)?;
                        let body = serde_json::json!({"ok": true, "closed": closed});
                        write_json(out, &body)
                    }
                    Err(DoorFailure::NoWorker(reason)) => {
                        Err(crate::browser_session::worker_ended_error(&reason))
                    }
                }
            } else {
                let closed = crate::browser_session::close_session(&lay)?;
                let body = serde_json::json!({"ok": true, "closed": closed});
                write_json(out, &body)
            }
        }
        _ => Err(usage("unknown browser action", "未知的瀏覽器動作")),
    }
}

/// The same commands for an agent inside its sandbox: the built-in browser,
/// in the network of the sandbox, with its state in the sandbox's temporary
/// folder. No data folder and no host is asked.
pub(crate) fn in_sandbox(argv: &[String], out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    use crate::browser_session as session;
    // Inside a supervised turn without a door the page tool is off, with
    // the supervisor's reason; without a turn this never fires.
    if let Some(reason) = crate::turn_supervisor::browser_off_reason() {
        return Err(session::turn_off_error(&reason));
    }
    let verb = browser_verb(argv);
    if !matches!(
        verb,
        "open" | "snap" | "find" | "act" | "shot" | "close" | "batch"
    ) {
        return Err(usage(
            "start with wefton browser open <url>",
            "請先執行 wefton browser open <url>",
        ));
    }
    // A turn keeps its browser state in the turn folder, which ends with
    // the turn; without a door the sandbox browser behaves as before.
    let data_dir = if crate::turn_supervisor::door_present() {
        crate::turn_supervisor::turn_dir()
    } else {
        session::sandbox_data_dir()?
    };
    let context = GlobalContext {
        data_dir: data_dir.clone(),
        data_source: String::new(),
        actor: None,
        project: None,
        json_output: true,
        platform: String::new(),
    };
    let parsed = parse(argv, verb, &context)?;
    let _command = session::lock_sandbox_browser(&data_dir)?;
    let space = session::SANDBOX_SPACE;
    let outcome = if verb == "batch" {
        batch::run(&context, &parsed, space, true, out)
    } else if verb == "open" {
        let url = parsed.words.first().ok_or_else(|| {
            usage(
                "use wefton browser open <url>",
                "請用 wefton browser open <url>",
            )
        })?;
        session::open_in_sandbox(&data_dir, url).and_then(|snap| {
            let mut body = snap_body(&context, space, &snap)?;
            body["engine"] = crate::browser_embedded::ENGINE_NAME.into();
            write_json(out, &body)
        })
    } else {
        browser(argv, &context, out)
    };
    outcome.map_err(|error| session::why_it_ended(&data_dir).unwrap_or(error))
}

fn find_lines(lines: &[String], pattern: &str) -> Result<Vec<String>, WeftonError> {
    if pattern.len() >= 2 && pattern.starts_with('/') && pattern.ends_with('/') {
        let inner = &pattern[1..pattern.len() - 1];
        let regex = regex::Regex::new(inner)
            .map_err(|_| usage("the search pattern is invalid", "搜尋格式不正確"))?;
        return Ok(lines
            .iter()
            .filter(|line| regex.is_match(line))
            .cloned()
            .collect());
    }
    Ok(lines
        .iter()
        .filter(|line| line.contains(pattern))
        .cloned()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::commands::GlobalContext;

    fn parse_code(verb: &str, words: &[&str]) -> Result<(), ErrorCode> {
        let context = GlobalContext {
            data_dir: std::path::PathBuf::from("/tmp/debtb-parse-test"),
            data_source: String::new(),
            actor: None,
            project: None,
            json_output: false,
            platform: String::new(),
        };
        let owned: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        parse(&owned, verb, &context)
            .map(|_| ())
            .map_err(|error| error.code)
    }

    #[test]
    fn sandbox_browser_usage_gives_a_first_command_without_opening_a_page() {
        for args in [
            vec!["browser"],
            vec!["browser", "file:///work/local.html"],
            vec!["browser", "http://127.0.0.1/"],
        ] {
            let mut out = Vec::new();
            let argv: Vec<String> = args.into_iter().map(str::to_owned).collect();
            let error = in_sandbox(&argv, &mut out).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message.contains("wefton browser open <url>"),
                "{error:?}"
            );
            assert!(out.is_empty());
        }
    }

    #[test]
    fn words_are_checked_per_verb() {
        for (verb, words, ok) in [
            ("snap", &["w", "snap"][..], true),
            ("snap", &["w", "snap", "extra"][..], false),
            ("open", &["w", "open", "u"][..], true),
            ("open", &["w", "open", "u", "extra"][..], false),
            // No engine flag: a build with the built-in engine always
            // uses it, and any other build asks before its download.
            ("open", &["w", "open", "u", "--engine", "auto"][..], false),
            ("open", &["w", "open", "u", "--engine", "chrome"][..], false),
            ("find", &["w", "find", "a"][..], true),
            ("find", &["w", "find", "a", "b"][..], false),
            ("act", &["w", "act", "e1", "drag", "-20,5"][..], true),
            ("act", &["w", "act", "e1", "set", "-3"][..], true),
            ("act", &["w", "act", "e1", "drag", "-bad"][..], false),
            ("act", &["w", "act", "e1", "click", "v"][..], true),
            ("act", &["w", "act", "e1", "click", "v", "extra"][..], false),
        ] {
            if ok {
                assert_eq!(parse_code(verb, words), Ok(()), "{verb} {words:?}");
            } else {
                assert_eq!(
                    parse_code(verb, words),
                    Err(ErrorCode::InvalidInput),
                    "{verb} {words:?}"
                );
            }
        }
    }

    #[test]
    fn find_body_scrubs_secrets_in_title_and_items() {
        let secret = "[REDACTED]";
        let body = super::find_body(
            7,
            "https://example.com",
            &format!("page token={secret}"),
            &format!("line one token={secret}\nline two ok"),
            false,
        );
        let text = body.to_string();
        assert!(!text.contains(secret), "find must scrub secrets: {text}");
        assert!(text.contains("***"), "find must mask secrets: {text}");
        assert!(
            text.contains("line two ok"),
            "find keeps safe lines: {text}"
        );
    }
}
