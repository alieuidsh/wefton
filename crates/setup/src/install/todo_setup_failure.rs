use std::path::{Path, PathBuf};
use wefton_foundation::{core_error::WeftonError, runtime_diag};
use wefton_state_ports::{
    filesystem::{AcquisitionRequest, EntryKind},
    store::StatePorts,
};

fn setup_shapes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let starts = |prefix: &str| {
            chars[i..]
                .iter()
                .take(prefix.len())
                .copied()
                .zip(prefix.chars())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
                && chars.len() - i >= prefix.len()
        };
        let mut end = None;
        for prefix in [
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
        ] {
            if starts(prefix) {
                let mut j = i + prefix.len();
                while j < chars.len()
                    && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '_' | '-'))
                {
                    j += 1;
                }
                if j > i + prefix.len() {
                    end = Some(j);
                }
                break;
            }
        }
        if starts("bearer") {
            let mut j = i + 6;
            if j < chars.len() && chars[j].is_whitespace() {
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < chars.len() && !chars[j].is_whitespace() {
                    j += 1;
                }
                if j > start {
                    end = Some(j);
                }
            }
        }
        for prefix in [
            "password", "token", "secret", "apikey", "api_key", "api-key",
        ] {
            if starts(prefix) {
                let mut j = i + prefix.len();
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < chars.len() && matches!(chars[j], '=' | ':') {
                    j += 1;
                    while j < chars.len() && chars[j].is_whitespace() {
                        j += 1;
                    }
                    let start = j;
                    while j < chars.len() && !chars[j].is_whitespace() {
                        j += 1;
                    }
                    if j > start {
                        end = Some(j);
                    }
                }
                break;
            }
        }
        if let Some(j) = end {
            out.push_str("[redacted]");
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn public(text: &str, limit: usize) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let scrubbed = setup_shapes(&wefton_foundation::redact::scrub_secrets(text, &held));
    let bounded = runtime_diag::bounded_diagnostic(&scrubbed, Some(limit), &held);
    let mut result = String::new();
    let mut word = String::new();
    fn flush(out: &mut String, word: &mut String) {
        if let Some((left, right)) = word.split_once('@')
            && !left.is_empty()
            && !right.is_empty()
        {
            out.push_str("[account]");
            word.clear();
            return;
        }
        out.push_str(word);
        word.clear();
    }
    for c in bounded.chars() {
        if c.is_whitespace() || c == '<' || c == '>' {
            flush(&mut result, &mut word);
            result.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut result, &mut word);
    runtime_diag::bounded_diagnostic(&result, Some(limit), &held)
}

fn persist(
    state: &dyn StatePorts,
    root: &Path,
    stage: &str,
    runtime: &str,
    reason: &str,
    text: &str,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<PathBuf, WeftonError> {
    let fs = state.filesystem();
    let pin = fs.checked_path(root, false)?;
    pin.check()?;
    pin.check_parents()?;
    let identity = pin.identity().ok_or_else(|| failure("data root missing"))?;
    if identity.kind != EntryKind::Directory {
        return Err(failure("data root is not a directory"));
    }
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: identity,
    })?;
    let setup = Path::new("setup");
    match boundary.stat(setup)? {
        None => {
            drop(boundary.create_private_directory(setup)?);
        }
        Some(id) if id.kind == EntryKind::Directory => {}
        Some(_) => return Err(failure("setup is not a directory")),
    }
    let id = wefton_foundation::core_ids::new_id("check")?;
    let file = setup.join(format!(
        "check-{}.log",
        wefton_foundation::core_ids::opaque_id_text(&id)
    ));
    let value = wefton_contracts::proto_mcp_wire::to_plain(
        &wefton_contracts::proto_mcp_wire::DateBearingValue::Date(clock.now()),
    );
    let wefton_foundation::core_error::JsonValue::String(timestamp) = value else {
        return Err(failure("timestamp unavailable"));
    };
    let body = format!(
        "Stage: {}\nRuntime: {}\nReason: {}\n{}",
        public(stage, 6000),
        public(runtime, 6000),
        public(reason, 6000),
        if text.is_empty() {
            "No process output was recorded. / 未記錄程序輸出。"
        } else {
            text
        }
    );
    let mut rendered = String::new();
    for line in body.lines() {
        rendered.push_str(&format!("{timestamp} {line}\n"));
    }
    drop(boundary.create_file(&file, rendered.as_bytes(), 0o600)?);
    Ok(root.join(file))
}

fn failure(message: &str) -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write(
    state: &dyn StatePorts,
    data_dir: Option<&Path>,
    stage: Option<&str>,
    runtime: Option<&str>,
    reason: &str,
    output: &str,
    detail: &str,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<super::SetupFailureRecord, WeftonError> {
    let input = [detail, output]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let text = public(&input, 6000);
    let held = wefton_foundation::redact::held_value_registry();
    let detail = runtime_diag::bounded_diagnostic(&text, Some(1000), &held);
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let tail = lines
        .iter()
        .skip(lines.len().saturating_sub(12))
        .map(|s| runtime_diag::bounded_diagnostic_head(s, Some(300), &held))
        .collect();
    let log_path = data_dir.and_then(|root| {
        persist(
            state,
            root,
            stage.unwrap_or("setup"),
            runtime.unwrap_or("unknown"),
            reason,
            &text,
            clock,
        )
        .ok()
    });
    Ok(super::SetupFailureRecord {
        reason_code: reason.into(),
        detail,
        tail,
        log_path,
    })
}
