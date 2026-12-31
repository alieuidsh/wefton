use std::path::PathBuf;

use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_setup_rules::front_args::{SetupFront, SetupFrontArgs, validate_front_args};

fn invalid(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn split_flag(word: &str) -> (&str, Option<&str>) {
    match word.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (word, None),
    }
}

fn take_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    rest: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, WeftonError> {
    let value = match inline {
        Some(value) => Some(value),
        None => rest.next().map(String::as_str),
    };
    match value {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(invalid(&format!(
            "{flag} needs a value / {flag} 需要一個值"
        ))),
    }
}

pub fn parse_setup_args(argv: &[String]) -> Result<(SetupFrontArgs, Vec<String>), WeftonError> {
    let mut args = SetupFrontArgs {
        front: SetupFront::Text,
        operation: None,
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: None,
        overwrite: false,
        confirmed: false,
    };
    let mut positionals = Vec::new();
    // An option given twice is refused: no setup option repeats, so a
    // repeat is always a mistake (or a first-vs-last split).
    let mut seen: Vec<&str> = Vec::new();
    let mut rest = argv.iter();
    while let Some(word) = rest.next() {
        let (flag, inline) = split_flag(word);
        // `--confirmed` is the `--confirm` spelling: the two together are
        // the same option twice.
        let key = match flag {
            "--confirmed" => "--confirm",
            _ => flag,
        };
        if flag.starts_with("--") && seen.contains(&key) {
            return Err(invalid(&format!(
                "{flag} takes one value / {flag} 只接受一個值"
            )));
        }
        if flag.starts_with("--") {
            seen.push(key);
        }
        use wefton_feature_ports::commands::flags::{SETUP, find};
        if flag.starts_with("--")
            && !flag
                .strip_prefix("--")
                .is_some_and(|name| find(SETUP, name).is_some())
            && !matches!(flag, "--model" | "--effort")
        {
            return Err(invalid("unknown setup flag / 未知的設定旗標"));
        }
        match flag {
            "--machine"
            | "--json"
            | "--defaults"
            | "--confirm"
            | "--confirmed"
            | "--confirm-unsigned-runtime"
                if inline.is_some() =>
            {
                return Err(invalid(&format!("{flag} takes no value / {flag} 不接受值")));
            }
            "--machine" => args.front = SetupFront::Machine,
            "--json" => {
                args.front = SetupFront::Machine;
                args.json = true;
            }
            "--defaults" => args.defaults = true,
            // `--confirmed` is the operation front's spelling; accept it
            // here too so the two fronts stop disagreeing (T10). Join r9:
            // admission wins over the operation-front redirect, matching
            // the operation parser which accepts `--confirm` the same way.
            "--confirm" | "--confirmed" => args.confirm = true,
            // The host probe consumes these from its own copy of the
            // arguments before the front parses; the front accepts and
            // ignores them so the refusal's instruction can be followed.
            "--confirm-unsigned-runtime" => {}
            "--unverified-updates" => {
                take_value(flag, inline, &mut rest)?;
            }
            "--answers-file" => {
                args.answers_file = Some(PathBuf::from(take_value(flag, inline, &mut rest)?));
            }
            "--sandbox" => {
                args.sandbox = Some(PathBuf::from(take_value(flag, inline, &mut rest)?));
            }
            "--runtime" => {
                args.runtime = Some(take_value(flag, inline, &mut rest)?.to_string());
            }
            "--variant" => {
                let value = take_value(flag, inline, &mut rest)?;
                if !matches!(value, "plain" | "browser" | "desktop") {
                    return Err(invalid(
                        "--variant needs plain, browser or desktop / --variant 需要 plain、browser 或 desktop",
                    ));
                }
            }
            "--review" => {
                args.review = Some(take_value(flag, inline, &mut rest)?.to_string());
            }
            "--lang" => args.lang = Some(take_value(flag, inline, &mut rest)?.to_string()),
            "--model" | "--effort" => positionals.push(flag.to_string()),
            _ if !word.starts_with('-') => positionals.push(word.clone()),
            _ => return Err(invalid("unknown setup flag / 未知的設定旗標")),
        }
    }
    validate_front_args(&args, &positionals)?;
    Ok((args, positionals))
}

#[cfg(test)]
mod confirmed_tests {
    use super::parse_setup_args;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn confirmed_without_operation_is_the_confirm_spelling() {
        // Join r9: --confirmed stays the operation front's spelling and is
        // accepted here as the --confirm alias (T10), so the two fronts
        // agree; admission wins over the operation-front redirect.
        let (args, _) =
            parse_setup_args(&args(&["--confirmed", "--json"])).expect("confirmed alias");
        assert!(args.confirm);
        assert!(!args.confirmed);
    }

    #[test]
    fn confirmed_takes_no_value() {
        let error = parse_setup_args(&args(&["--confirmed=x"])).unwrap_err();
        assert!(
            error.message.contains("takes no value"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_repeated_option_is_refused() {
        for argv in [
            args(&["--answers-file", "a.json", "--answers-file", "b.json"]),
            args(&["--runtime", "a", "--runtime=b"]),
            args(&["--confirm", "--confirmed"]),
            args(&["--json", "--json"]),
        ] {
            let error = parse_setup_args(&argv).unwrap_err();
            assert!(
                error.message.contains("takes one value"),
                "{argv:?}: {}",
                error.message
            );
        }
        // Single options still parse.
        let (parsed, _) = parse_setup_args(&args(&[
            "--answers-file",
            "a.json",
            "--runtime",
            "openai.codex",
            "--confirm",
        ]))
        .expect("single options parse");
        assert!(parsed.confirm);
        assert_eq!(
            parsed.answers_file,
            Some(std::path::PathBuf::from("a.json"))
        );
    }
}
