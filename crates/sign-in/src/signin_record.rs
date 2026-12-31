const APPROVED_SINK: &str = "crates/sign-in/src/signin_record.rs";

const RAW_WRITERS: [&str; 10] = [
    "fs::write",
    "File::create",
    "OpenOptions",
    "print!",
    "println!",
    "eprint!",
    "eprintln!",
    "write_all",
    "write!",
    "writeln!",
];

const STREAM_HANDLES: [&str; 3] = ["stdout()", "stderr()", "File"];

#[derive(Clone, Copy)]
enum Lex {
    Code,
    Str,
    RawStr(usize),
    Block(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum SigninRecordingDestination {
    SessionLog,
    PerSigninLog,
    FailureRecord,
    TerminalRecording,
}

pub trait SigninRecordingPort: Send + Sync {
    fn write(
        &self,
        _destination: crate::signin_record::SigninRecordingDestination,
        _record: &wefton_foundation::signin_record_value::SanitizedSigninRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub fn record_signin_text(
    port: &dyn crate::signin_record::SigninRecordingPort,
    destinations: &[crate::signin_record::SigninRecordingDestination],
    text: &str,
    policy: &wefton_foundation::signin_redact::SigninRedactionPolicy,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let record = wefton_foundation::signin_record_value::sanitize_signin_record(text, policy, held);
    for destination in destinations {
        port.write(*destination, &record)?;
    }
    Ok(())
}

pub fn record_signin_end(
    port: &dyn crate::signin_record::SigninRecordingPort,
    end: &crate::signin_flow::SigninEnd,
    policy: &wefton_foundation::signin_redact::SigninRedactionPolicy,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let text = format!(
        "outcome={} reason_code={}",
        outcome_name(&end.outcome),
        end.reason_code
    );
    let record =
        wefton_foundation::signin_record_value::sanitize_signin_record(&text, policy, held);
    port.write(SigninRecordingDestination::SessionLog, &record)?;
    port.write(SigninRecordingDestination::PerSigninLog, &record)
}

fn outcome_name(outcome: &crate::signin_flow::SigninEndPath) -> &'static str {
    match outcome {
        crate::signin_flow::SigninEndPath::Succeeded => "succeeded",
        crate::signin_flow::SigninEndPath::ProviderFailure => "provider_failure",
        crate::signin_flow::SigninEndPath::EarlyExit => "early_exit",
        crate::signin_flow::SigninEndPath::Cancelled => "cancelled",
        crate::signin_flow::SigninEndPath::DeadlineExpired => "deadline_expired",
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn raw_string_hashes(chars: &[char], i: usize) -> Option<usize> {
    let prefix_ok = i == 0
        || !is_ident(chars[i - 1])
        || (matches!(chars[i - 1], 'b' | 'c') && (i < 2 || !is_ident(chars[i - 2])));
    if !prefix_ok {
        return None;
    }
    let hashes = chars[i + 1..].iter().take_while(|&&c| c == '#').count();
    (chars.get(i + 1 + hashes) == Some(&'"')).then_some(hashes)
}

fn closes_raw_string(chars: &[char], i: usize, hashes: usize) -> bool {
    (1..=hashes).all(|k| chars.get(i + k) == Some(&'#'))
}

fn skip_char_literal(chars: &[char], i: usize, out: &mut String) -> usize {
    if chars.get(i + 1) == Some(&'\\') {
        let mut j = i + 3;
        while j < chars.len() && chars[j] != '\'' {
            j += 1;
        }
        out.push_str("''");
        return j + 1;
    }
    if chars.get(i + 2) == Some(&'\'') {
        out.push_str("''");
        return i + 3;
    }
    out.push('\'');
    i + 1
}

fn code_lines(source: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut state = Lex::Code;
    for line in source.lines() {
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            match state {
                Lex::Code => {
                    if c == '/' && next == Some('/') {
                        break;
                    }
                    if c == '/' && next == Some('*') {
                        state = Lex::Block(1);
                        i += 2;
                    } else if c == '"' {
                        out.push('"');
                        state = Lex::Str;
                        i += 1;
                    } else if let Some(hashes) = raw_string_hashes(&chars, i).filter(|_| c == 'r') {
                        out.push_str("r\"");
                        state = Lex::RawStr(hashes);
                        i += 2 + hashes;
                    } else if c == '\'' {
                        i = skip_char_literal(&chars, i, &mut out);
                    } else {
                        out.push(c);
                        i += 1;
                    }
                }
                Lex::Str => {
                    if c == '\\' {
                        i += 2;
                    } else {
                        if c == '"' {
                            out.push('"');
                            state = Lex::Code;
                        }
                        i += 1;
                    }
                }
                Lex::RawStr(hashes) => {
                    if c == '"' && closes_raw_string(&chars, i, hashes) {
                        out.push('"');
                        state = Lex::Code;
                        i += 1 + hashes;
                    } else {
                        i += 1;
                    }
                }
                Lex::Block(depth) => {
                    if c == '/' && next == Some('*') {
                        state = Lex::Block(depth + 1);
                        i += 2;
                    } else if c == '*' && next == Some('/') {
                        state = if depth == 1 {
                            Lex::Code
                        } else {
                            Lex::Block(depth - 1)
                        };
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
        }
        lines.push(out);
    }
    lines
}

fn find_token(code: &str, token: &str) -> bool {
    let first_ident = token.chars().next().is_some_and(is_ident);
    let last_ident = token.chars().last().is_some_and(is_ident);
    let mut from = 0;
    while let Some(offset) = code[from..].find(token) {
        let start = from + offset;
        let end = start + token.len();
        let before_ok = !first_ident
            || code[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ident(c));
        let after_ok = !last_ident || code[end..].chars().next().is_none_or(|c| !is_ident(c));
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

fn performs_raw_write(code: &str) -> bool {
    RAW_WRITERS.iter().any(|writer| find_token(code, writer))
        || (STREAM_HANDLES.iter().any(|handle| find_token(code, handle))
            && find_token(code, ".write("))
}

pub fn structural_guard_findings(module_path: &str, source: &str) -> Vec<String> {
    if module_path == APPROVED_SINK {
        return Vec::new();
    }
    code_lines(source)
        .iter()
        .enumerate()
        .filter(|(_, code)| performs_raw_write(code))
        .map(|(index, _)| {
            format!(
                "{module_path}:{}: raw write outside the approved sink {APPROVED_SINK}",
                index + 1
            )
        })
        .collect()
}
