use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{
    ErrorCode, JsonNumber, JsonValue, error_code_text, wefton_error,
};
use wefton_foundation::core_ids::{
    id_pattern, is_task_id, new_id, opaque_id_text, task_id_pattern, validate_id,
};
use wefton_foundation::core_path_key::{path_key, path_key_text, paths_case_insensitive};
use wefton_foundation::name_bounds::{
    Check, agent_name_max, agent_name_text, check_agent_name, check_identifier, identifier_text,
    max_criteria, max_criterion_chars, max_dependencies, max_description_chars, max_model_id_chars,
    max_permission_chars, max_permissions, max_report_items, max_required_checks,
    max_worktree_chars, require_string, validate_checks,
};
use wefton_foundation::redact::{
    RedactionDestination, finish_secret_redaction, held_value_registry, is_credential_key,
    redact_for_sink, redacted_event_value, redaction_stream, register_held_value, scrub_log_event,
    scrub_secret_chunk, scrub_secrets,
};
use wefton_foundation::server_depth::max_json_depth;

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn map(entries: Vec<(&str, JsonValue)>) -> BTreeMap<String, JsonValue> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    match value {
        JsonValue::Object(m) => m.get(key).unwrap_or(&JsonValue::Null),
        _ => &JsonValue::Null,
    }
}

fn to_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Number(JsonNumber::Signed(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Float(f)) => f.to_string(),
        JsonValue::String(text) => format!("{text:?}"),
        JsonValue::Array(items) => {
            let parts: Vec<String> = items.iter().map(to_json).collect();
            format!("[{}]", parts.join(","))
        }
        JsonValue::Object(m) => {
            let parts: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{k:?}:{}", to_json(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn hex_tail<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.strip_prefix(prefix).unwrap_or("")
}

fn is_lower_hex(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn chunked(chunks: &[&str], held: &wefton_foundation::redact::HeldValueRegistry) -> Vec<String> {
    let mut stream = redaction_stream();
    let mut pieces: Vec<String> = chunks
        .iter()
        .map(|chunk| scrub_secret_chunk(&mut stream, chunk, held))
        .collect();
    pieces.push(finish_secret_redaction(stream, held));
    pieces
}

const ALL_CODES: [ErrorCode; 14] = [
    ErrorCode::InvalidInput,
    ErrorCode::NotFound,
    ErrorCode::Conflict,
    ErrorCode::Forbidden,
    ErrorCode::ApprovalRequired,
    ErrorCode::LimitExceeded,
    ErrorCode::CycleDetected,
    ErrorCode::InvalidTransition,
    ErrorCode::StaleEpoch,
    ErrorCode::Unsupported,
    ErrorCode::PluginNotReady,
    ErrorCode::Incompatible,
    ErrorCode::IntegrityFailure,
    ErrorCode::IoError,
];

#[test]
fn f1_error_code_text_fourteen_wire_spellings() {
    let texts: Vec<String> = ALL_CODES.iter().map(|c| error_code_text(*c)).collect();
    let expected = "INVALID_INPUT NOT_FOUND CONFLICT FORBIDDEN APPROVAL_REQUIRED LIMIT_EXCEEDED \
        CYCLE_DETECTED INVALID_TRANSITION STALE_EPOCH UNSUPPORTED PLUGIN_NOT_READY INCOMPATIBLE \
        INTEGRITY_FAILURE IO_ERROR";
    let expected: Vec<&str> = expected.split(' ').collect();
    assert_eq!(texts, expected);
    assert_eq!(texts.iter().collect::<BTreeSet<_>>().len(), 14);
}

#[test]
fn f1_wefton_error_keeps_code_message_details() {
    let details = map(vec![("reason", s("name_invalid"))]);
    let err = wefton_error(
        ErrorCode::InvalidInput,
        "name must be valid",
        &details,
        &held_value_registry(),
    );
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "name must be valid");
    assert_eq!(err.details, details);
    assert_eq!(err.details.get("reason"), Some(&s("name_invalid")));
}

#[test]
fn f1_wefton_error_masks_held_value_in_message() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let err = wefton_error(
        ErrorCode::IoError,
        "write failed for Held-Value-9x",
        &BTreeMap::new(),
        &held,
    );
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(err.message, "write failed for ***");
}

#[test]
fn f1_wefton_error_masks_credential_key_in_details() {
    let count = JsonValue::Number(JsonNumber::Unsigned(2));
    let details = map(vec![("token", s("abc123")), ("count", count.clone())]);
    let err = wefton_error(
        ErrorCode::Forbidden,
        "denied",
        &details,
        &held_value_registry(),
    );
    assert_eq!(err.details.get("token"), Some(&s("***")));
    assert_eq!(err.details.get("count"), Some(&count));
}

#[test]
fn e1_7_eunsafe_reason_survives_redaction() {
    let details = map(vec![("reason", s("EUNSAFE"))]);
    let message = "filesystem boundary changed or contains a link or special file";
    let err = wefton_error(
        ErrorCode::Forbidden,
        message,
        &details,
        &held_value_registry(),
    );
    assert_eq!(error_code_text(err.code), "FORBIDDEN");
    assert_eq!(err.details.get("reason"), Some(&s("EUNSAFE")));
    assert_eq!(err.message, message);
}

#[test]
fn e1_7_boundary_unavailable_reason_on_unsupported() {
    let details = map(vec![("reason", s("filesystem_boundary_unavailable"))]);
    let message =
        "secure filesystem operations require usable Linux directory descriptors and /proc/self/fd";
    let err = wefton_error(
        ErrorCode::Unsupported,
        message,
        &details,
        &held_value_registry(),
    );
    assert_eq!(error_code_text(err.code), "UNSUPPORTED");
    assert_eq!(
        err.details.get("reason"),
        Some(&s("filesystem_boundary_unavailable"))
    );
}

#[test]
fn f2_new_id_task_shape() {
    let id = new_id("task").expect("task prefix is valid");
    let text = opaque_id_text(&id);
    assert_eq!(text.len(), 37);
    assert!(text.starts_with("task_"), "{text}");
    let hex = hex_tail(text, "task_");
    assert_eq!(hex.len(), 32);
    assert!(is_lower_hex(hex), "{text}");
}

#[test]
fn f2_new_id_agent_and_message_prefixes() {
    for prefix in ["agent", "message"] {
        let id = new_id(prefix).expect("prefix is valid");
        let text = opaque_id_text(&id);
        let hex = hex_tail(text, &format!("{prefix}_"));
        assert_eq!(text.len(), prefix.len() + 33, "{text}");
        assert_eq!(hex.len(), 32, "{text}");
        assert!(is_lower_hex(hex), "{text}");
    }
}

#[test]
fn f2_validate_id_accepts_generated_ids() {
    for prefix in ["task", "agent", "message"] {
        let id = new_id(prefix).expect("prefix is valid");
        assert_eq!(validate_id(opaque_id_text(&id)), Ok(()));
    }
}

#[test]
fn f15_id_pattern_accessors() {
    assert_eq!(id_pattern(), "^[a-z]+_[0-9a-f]{32}$");
    assert_eq!(task_id_pattern(), "^task_[0-9a-f]{32}$");
}

#[test]
fn f15_is_task_id_true_for_task_id() {
    let id = new_id("task").expect("task prefix is valid");
    assert!(is_task_id(opaque_id_text(&id)));
}

#[test]
fn f5_paths_case_insensitive_by_platform() {
    assert!(paths_case_insensitive("win32"));
    assert!(paths_case_insensitive("darwin"));
    assert!(!paths_case_insensitive("linux"));
    assert!(!paths_case_insensitive("freebsd"));
}

#[test]
fn f5_path_key_lowercases_win32_darwin_not_linux() {
    assert_eq!(
        path_key_text(&path_key("/Users/Me/Repo", "darwin")),
        "/users/me/repo"
    );
    assert_eq!(
        path_key_text(&path_key("D:\\Repo\\WT", "win32")),
        "d:\\repo\\wt"
    );
    assert_eq!(
        path_key_text(&path_key("/Users/Me/Repo", "linux")),
        "/Users/Me/Repo"
    );
}

#[test]
fn f5_path_key_folds_drive_keeps_separators() {
    assert_eq!(path_key("d:/x/Y", "win32"), path_key("D:/x/y", "win32"));
    assert_eq!(path_key_text(&path_key("D:\\x/Y", "win32")), "d:\\x/y");
    assert_ne!(path_key("D:/x", "linux"), path_key("d:/x", "linux"));
}

#[test]
fn f15_check_agent_name_accepts_64_chars() {
    let name = "a".repeat(64);
    let checked = check_agent_name(&name).expect("64 characters are allowed");
    assert_eq!(agent_name_text(&checked), name);
}

#[test]
fn f15_check_agent_name_keeps_case() {
    let checked = check_agent_name("Worker.One_2-b").expect("portable name");
    assert_eq!(agent_name_text(&checked), "Worker.One_2-b");
}

#[test]
fn f15_agent_name_max_is_64() {
    assert_eq!(agent_name_max(), 64);
}

#[test]
fn f21_check_identifier_accepts_principal_and_uuid() {
    for value in ["human:owner", "3f2a9c1e-0b4d-4e8a-9f00-123456789abc"] {
        let checked = check_identifier(value).expect("identifier pattern");
        assert_eq!(identifier_text(&checked), value);
    }
}

#[test]
fn f15_bound_accessors_match_reference() {
    assert_eq!(max_description_chars(), 10000);
    assert_eq!(max_criteria(), 50);
    assert_eq!(max_criterion_chars(), 2000);
    assert_eq!(max_dependencies(), 50);
    assert_eq!(max_report_items(), 100);
    assert_eq!(max_permissions(), 50);
    assert_eq!(max_permission_chars(), 200);
    assert_eq!(max_model_id_chars(), 200);
    assert_eq!(max_worktree_chars(), 1024);
    assert_eq!(max_required_checks(), 20);
}

#[test]
fn f15_require_string_returns_nonblank() {
    assert_eq!(require_string(&s("x"), "title"), Ok("x".to_string()));
}

#[test]
fn f15_validate_checks_accepts_named_integer_exit() {
    let checks = JsonValue::Array(vec![obj(vec![("name", s("build")), ("exitCode", int(0))])]);
    let expected = vec![Check {
        name: "build".to_string(),
        exit_code: 0,
    }];
    assert_eq!(validate_checks(&checks), Ok(expected));
}

const SECRETS: [(&str, &str); 10] = [
    (
        "Authorization: \x42earer abc123SECRETvalue",
        "abc123SECRETvalue",
    ),
    (
        "{\"api_key\":\"sk\x2dlive-0123456789abcdef\"}",
        "sk\x2dlive-0123456789abcdef",
    ),
    ("password: \"hunter two\"", "hunter two"),
    ("password=hunter2 next", "hunter2"),
    (
        "clone https://user:s3cretpw@example.com/repo.git",
        "s3cretpw",
    ),
    (
        "token ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789",
        "ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789",
    ),
    (
        "key AKI\x41IOSFODNN7EXAMPLE leaked",
        "AKI\x41IOSFODNN7EXAMPLE",
    ),
    (
        "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk",
        "eyJhbGciOiJIUzI1NiJ9",
    ),
    (
        "agent token v1.eyJzdWIiOiJhZ2VudF8xIn0abcdef.0123456789abcdef0123456789",
        "eyJzdWIiOiJhZ2VudF8xIn0abcdef",
    ),
    ("passphrase=correct-horse-battery", "correct-horse-battery"),
];

#[test]
fn s_scrub_removes_common_credential_shapes() {
    let held = held_value_registry();
    for (input, secret) in SECRETS {
        let out = scrub_secrets(input, &held);
        assert!(!out.contains(secret), "{input} -> {out}");
        assert!(out.contains("***"), "{input} -> {out}");
    }
}

#[test]
fn s_scrub_leaves_ordinary_text() {
    let text = "release 1.2.3 failed: exit code 2";
    assert_eq!(scrub_secrets(text, &held_value_registry()), text);
}

#[test]
fn s_scrub_log_event_nested_without_mutation() {
    let held = held_value_registry();
    let nested = |password: &str, token: &str| {
        JsonValue::Array(vec![obj(vec![
            ("password", s(password)),
            ("token", s(token)),
        ])])
    };
    let event = obj(vec![
        ("event", s("reply.undelivered")),
        ("agentId", s("agent_test")),
        ("messageId", s("message_test")),
        ("reason", s("forbidden")),
        ("text", s("use api_key=\"synthetic nested value\" next")),
        (
            "nested",
            nested("synthetic-object-secret", "synthetic-token"),
        ),
        ("count", int(2)),
        ("author", s("alice")),
        ("max_tokens", int(100)),
    ]);
    let before = event.clone();
    let logged = scrub_log_event(&event, &held);
    assert_eq!(event, before);
    let mut expected = before.clone();
    if let JsonValue::Object(m) = &mut expected {
        m.insert("text".to_string(), s("use api_key=*** next"));
        m.insert("nested".to_string(), nested("***", "***"));
    }
    assert_eq!(logged, expected);
    assert_eq!(field(&logged, "author"), &s("alice"));
    assert_eq!(field(&logged, "max_tokens"), &int(100));
    assert!(!format!("{logged:?}").contains("synthetic"));
    assert_eq!(scrub_log_event(&logged, &held), logged);
    assert_eq!(
        scrub_secrets("api_key=[redacted]", &held),
        "api_key=[redacted]"
    );
    assert!(is_credential_key("author"));
    assert!(!is_credential_key("tokensBefore"));
}

#[test]
fn s_scrub_audit_masks_keys_recursively() {
    let data = obj(vec![
        ("apiToken", s("abc")),
        ("nested", obj(vec![("password", s("p")), ("ok", int(1))])),
    ]);
    let event = redact_for_sink(RedactionDestination::Audit, &data, &held_value_registry());
    let out = redacted_event_value(&event);
    assert_eq!(field(out, "apiToken"), &s("***"));
    assert_eq!(field(field(out, "nested"), "password"), &s("***"));
    assert_eq!(field(field(out, "nested"), "ok"), &int(1));
    assert!(is_credential_key("apiToken"));
}

#[test]
fn s_scrub_audit_widened_keys_case_insensitive() {
    let keys = [
        "authorization",
        "auth",
        "cookie",
        "accessKey",
        "access_key",
        "dsn",
        "connection_string",
        "credential",
        "credentials",
        "AUTHORIZATION",
    ];
    let mut entries: Vec<(&str, JsonValue)> = keys.iter().map(|k| (*k, s("value"))).collect();
    entries.push(("visible", int(1)));
    let event = redact_for_sink(
        RedactionDestination::Audit,
        &obj(entries),
        &held_value_registry(),
    );
    let out = redacted_event_value(&event);
    for key in keys {
        assert_eq!(field(out, key), &s("***"), "key {key} must be masked");
        assert!(is_credential_key(key), "{key}");
    }
    assert_eq!(field(out, "visible"), &int(1));
}

#[test]
fn s_scrub_audit_bearer_any_depth() {
    let data = obj(vec![
        ("note", s("sent Bearer abc.DEF-123_x~+/=== to peer")),
        ("nested", JsonValue::Array(vec![s("Bearer tok1")])),
    ]);
    let event = redact_for_sink(RedactionDestination::Audit, &data, &held_value_registry());
    let out = redacted_event_value(&event);
    assert_eq!(field(out, "note"), &s("sent Bearer *** to peer"));
    assert_eq!(
        field(out, "nested"),
        &JsonValue::Array(vec![s("Bearer ***")])
    );
}

#[test]
fn s_scrub_audit_passphrase_pwd_and_strings() {
    let data = obj(vec![
        ("passphrase", s("correct horse")),
        ("PWD", s("x")),
        ("note", s("login with password=hunter2 then retry")),
        ("url", s("clone https://user:s3cretpw@example.com/repo.git")),
        (
            "list",
            JsonValue::Array(vec![s("token ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789")]),
        ),
        ("visible", s("plain text")),
    ]);
    let event = redact_for_sink(RedactionDestination::Audit, &data, &held_value_registry());
    let out = redacted_event_value(&event);
    let text = format!("{out:?}");
    for secret in [
        "correct horse",
        "hunter2",
        "s3cretpw",
        "ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789",
    ] {
        assert!(
            !text.contains(secret),
            "{secret} must not be stored: {text}"
        );
    }
    assert_eq!(field(out, "passphrase"), &s("***"));
    assert_eq!(field(out, "PWD"), &s("***"));
    assert_eq!(field(out, "visible"), &s("plain text"));
}

#[test]
fn s_scrub_mask_does_not_mutate_input() {
    let input = obj(vec![("token", s("x"))]);
    let event = redact_for_sink(RedactionDestination::Audit, &input, &held_value_registry());
    assert_eq!(
        redacted_event_value(&event),
        &obj(vec![("token", s("***"))])
    );
    assert_eq!(field(&input, "token"), &s("x"));
}

#[test]
fn s_scrub_held_value_masked() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    assert_eq!(
        scrub_secrets("using Held-Value-9x now", &held),
        "using *** now"
    );
}

#[test]
fn s_scrub_credential_split_across_chunks() {
    let held = held_value_registry();
    let pieces = chunked(&["Authorization: Bearer abc12", "3SECRETvalue done"], &held);
    let joined = pieces.concat();
    assert_eq!(joined, "Authorization: *** *** done");
    let whole = "Authorization: \x42earer abc123SECRETvalue done";
    assert_eq!(joined, scrub_secrets(whole, &held));
    for piece in &pieces {
        assert!(!piece.contains("abc12"), "{piece}");
        assert!(!piece.contains("SECRETvalue"), "{piece}");
    }
}

#[test]
fn s_scrub_held_value_split_across_chunks() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let pieces = chunked(&["x Held-Va", "lue-9x end"], &held);
    assert_eq!(pieces.concat(), "x *** end");
    for piece in &pieces {
        assert!(!piece.contains("Held-Va"), "{piece}");
    }
}

#[test]
fn s_scrub_original_event_unchanged() {
    let v = obj(vec![("text", s("password=hunter2"))]);
    let before = to_json(&v).into_bytes();
    let event = redact_for_sink(RedactionDestination::Log, &v, &held_value_registry());
    assert_eq!(
        field(redacted_event_value(&event), "text"),
        &s("password=***")
    );
    assert_eq!(to_json(&v).into_bytes(), before);
    assert_eq!(before, br#"{"text":"password=hunter2"}"#.to_vec());
    assert_eq!(field(&v, "text"), &s("password=hunter2"));
}

#[test]
fn s_scrub_every_sink_masks_seeded_secret() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let value = obj(vec![
        ("note", s("uses Held-Value-9x")),
        ("password", s("p")),
    ]);
    for destination in [
        RedactionDestination::Log,
        RedactionDestination::Audit,
        RedactionDestination::Ui,
        RedactionDestination::Error,
    ] {
        let event = redact_for_sink(destination, &value, &held);
        let out = redacted_event_value(&event);
        assert_eq!(field(out, "note"), &s("uses ***"), "{destination:?}");
        assert_eq!(field(out, "password"), &s("***"), "{destination:?}");
    }
}

#[test]
fn b7_scrub_secrets_masks_new_shapes() {
    let text =
        "AIzaSyB0123456789abcd xai-0123456789abcdef hf_0123456789abcdefgh npm_0123456789abcdefg";
    assert_eq!(
        scrub_secrets(text, &held_value_registry()),
        "*** *** *** ***"
    );
}

#[test]
fn f39_max_json_depth_is_64() {
    assert_eq!(max_json_depth(), 64);
}

#[test]
fn f2_new_id_any_lowercase_prefix() {
    let id = new_id("zz").expect("lowercase-letter prefix");
    let text = opaque_id_text(&id);
    let hex = hex_tail(text, "zz_");
    assert_eq!(text.len(), 35, "{text}");
    assert_eq!(hex.len(), 32, "{text}");
    assert!(is_lower_hex(hex), "{text}");
}

#[test]
fn f2_new_id_uuid_v4_layout() {
    let id = new_id("task").expect("task prefix is valid");
    let hex: Vec<char> = hex_tail(opaque_id_text(&id), "task_").chars().collect();
    assert_eq!(hex.len(), 32);
    assert_eq!(hex[12], '4');
    assert!(['8', '9', 'a', 'b'].contains(&hex[16]), "{hex:?}");
}

#[test]
fn f2_new_id_distinct_values() {
    let ids: BTreeSet<String> = (0..1000)
        .map(|_| opaque_id_text(&new_id("task").expect("valid")).to_string())
        .collect();
    assert_eq!(ids.len(), 1000);
}

#[test]
// gitrepo-reviewed: listjoin_person_argument_a
fn listjoin_person_argument_a() {
    let path = std::path::Path::new("/listjoin-person-a");
    let repo = wefton_foundation::git_repo::GitRepo::person_argument(path);
    assert_eq!(repo.known_source(), Some(path));
}
