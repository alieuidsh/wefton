use std::collections::BTreeMap;
use wefton_contracts::child_env::{
    ChildEnvironment, allowlisted_env, child_env, validate_child_env,
};
use wefton_contracts::proto_envelope::{
    EnvelopeInput, assert_valid_envelope, create_envelope, envelope_problems,
};
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};

const SECRET: &str = "s3cret-value";

fn env(pairs: &[(&str, &str)]) -> ChildEnvironment {
    let owned = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    owned.collect()
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| n.to_string()).collect()
}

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

#[test]
fn edge_child_env_parent_text_cases() {
    let parent = env(&[
        ("", ""),
        (" ", "w"),
        ("\u{c9}NV", "x"),
        ("wefton_\u{e9}", "y"),
        ("Path", "1"),
        ("PATH", "2"),
    ]);
    let want = env(&[
        ("", ""),
        (" ", "w"),
        ("\u{c9}NV", "x"),
        ("Path", "1"),
        ("PATH", "2"),
    ]);
    assert_eq!(child_env(&parent, &env(&[])), Ok(want));
}

#[test]
fn edge_child_env_empty_parent_and_extra() {
    assert_eq!(child_env(&env(&[]), &env(&[])), Ok(env(&[])));
    let extra = env(&[("A", "1")]);
    assert_eq!(child_env(&env(&[]), &extra), Ok(extra));
    let parent = env(&[("HOME", "/h")]);
    assert_eq!(child_env(&parent, &env(&[])), Ok(parent));
}

#[test]
fn edge_child_env_extra_text_cases() {
    let parent = env(&[("FOO", "a"), ("PATH", "/bin")]);
    let extra = env(&[("FOO", ""), (" ", ""), ("\u{c9}NV", "\u{e9}"), ("NEW", "1")]);
    let want = env(&[
        ("FOO", ""),
        (" ", ""),
        ("\u{c9}NV", "\u{e9}"),
        ("NEW", "1"),
        ("PATH", "/bin"),
    ]);
    assert_eq!(child_env(&parent, &extra), Ok(want));
}

#[test]
fn ctl_child_env_extra_tool_token() {
    let got = child_env(&env(&[("PATH", "/bin")]), &env(&[("tool_token", SECRET)]));
    assert_eq!(got, Ok(env(&[("PATH", "/bin"), ("tool_token", SECRET)])));
}

#[test]
fn edge_child_env_wefton_extra_refusal_carries_no_key() {
    let extra = env(&[("Wefton_Token", SECRET), ("OK", "1")]);
    let err = child_env(&env(&[]), &extra).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("WEFTON_"));
    assert!(!err.message.contains(SECRET));
    assert!(!format!("{:?}", err.details).contains(SECRET));
    assert!(err.details.is_empty());
}

#[test]
fn edge_allowlisted_env_parent_cases() {
    let parent = env(&[
        ("", "e"),
        (" ", "w"),
        ("FOO", "f"),
        ("\u{c9}_HOME", "x"),
        ("Path", "1"),
        ("PATH", "2"),
        ("lc_all", "C"),
    ]);
    let got = allowlisted_env(&parent, &env(&[]), &[], &[]).unwrap();
    assert_eq!(got, env(&[("Path", "1"), ("PATH", "2"), ("lc_all", "C")]));
    assert_eq!(
        allowlisted_env(&env(&[]), &env(&[]), &[], &[]),
        Ok(env(&[]))
    );
    let lacking = env(&[("FOO", "f")]);
    assert_eq!(allowlisted_env(&lacking, &env(&[]), &[], &[]), Ok(env(&[])));
}

#[test]
fn edge_allowlisted_env_extra_cases() {
    let parent = env(&[("PATH", "/a"), ("HOME", "/h")]);
    let extra = env(&[("K", ""), (" ", ""), ("\u{c9}NV", "\u{e9}"), ("PATH", "/b")]);
    let want = env(&[
        ("K", ""),
        (" ", ""),
        ("\u{c9}NV", "\u{e9}"),
        ("PATH", "/b"),
        ("HOME", "/h"),
    ]);
    assert_eq!(allowlisted_env(&parent, &extra, &[], &[]), Ok(want));
    assert_eq!(allowlisted_env(&parent, &env(&[]), &[], &[]), Ok(parent));
}

#[test]
fn ctl_allowlisted_env_extra_tool_x() {
    let extra = env(&[("Tool_X", SECRET)]);
    let got = allowlisted_env(&env(&[("PATH", "/bin")]), &extra, &[], &[]);
    assert_eq!(got, Ok(env(&[("PATH", "/bin"), ("Tool_X", SECRET)])));
}

#[test]
fn edge_allowlisted_env_allow_cases() {
    let parent = env(&[
        ("", "e"),
        (" ", "w"),
        ("FOO", "f"),
        ("\u{c9}NV", "x"),
        ("BAR", "b"),
    ]);
    let allow = names(&["", " ", "foo", "FOO", "\u{e9}nv", "MISSING"]);
    let got = allowlisted_env(&parent, &env(&[]), &allow, &[]).unwrap();
    assert_eq!(
        got,
        env(&[("", "e"), (" ", "w"), ("FOO", "f"), ("\u{c9}NV", "x")])
    );
    assert_eq!(allowlisted_env(&parent, &env(&[]), &[], &[]), Ok(env(&[])));
}

#[test]
fn edge_allowlisted_env_prefix_cases() {
    let parent = env(&[
        ("XDG_A", "1"),
        ("xdg_b", "2"),
        (" S", "3"),
        ("\u{c9}_X", "4"),
        ("OTHER", "5"),
    ]);
    let prefixes = names(&["XDG_", "xdg_", " ", "\u{e9}_"]);
    let got = allowlisted_env(&parent, &env(&[]), &[], &prefixes).unwrap();
    let want = env(&[
        ("XDG_A", "1"),
        ("xdg_b", "2"),
        (" S", "3"),
        ("\u{c9}_X", "4"),
    ]);
    assert_eq!(got, want);
}

#[test]
fn edge_allowlisted_env_empty_prefix_matches_every_name_but_wefton() {
    let parent = env(&[("ANY", "1"), ("WEFTON_T", "2"), ("OPENAI_API_KEY", "k")]);
    let got = allowlisted_env(&parent, &env(&[]), &[], &names(&[""])).unwrap();
    // Outside Windows a paid key is withheld whatever the prefixes say.
    let mut want = env(&[("ANY", "1")]);
    if cfg!(windows) {
        want.insert("OPENAI_API_KEY".into(), "k".into());
    }
    assert_eq!(got, want);
}

#[test]
fn edge_validate_child_env_text_cases() {
    assert_eq!(validate_child_env(&env(&[])), Ok(()));
    let odd = env(&[
        ("", "e"),
        (" ", "w"),
        ("\u{c9}NV", "x"),
        ("WEFTON", "no underscore"),
    ]);
    assert_eq!(validate_child_env(&odd), Ok(()));
    assert_eq!(validate_child_env(&env(&[("HOME", "/h")])), Ok(()));
}

#[test]
fn ctl_validate_child_env_path_and_tool_x() {
    assert_eq!(
        validate_child_env(&env(&[("PATH", "/bin"), ("TOOL_X", SECRET)])),
        Ok(())
    );
}

#[test]
fn ctl_validate_child_env_path_and_lower_tool() {
    assert_eq!(
        validate_child_env(&env(&[("PATH", "/bin"), ("tool_x", "v")])),
        Ok(())
    );
}

#[test]
fn ctl_validate_child_env_key_tool_value() {
    let key = format!("TOOL_{SECRET}");
    assert_eq!(
        validate_child_env(&env(&[("PATH", "/bin"), (&key, SECRET)])),
        Ok(())
    );
}

#[test]
fn validate_child_env_key_contains_value() {
    let key = format!("WEFTON_{SECRET}");
    let err = validate_child_env(&env(&[("PATH", "/bin"), (&key, SECRET)])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("WEFTON_"));
    assert!(!err.message.contains(SECRET));
    assert!(!format!("{:?}", err.details).contains(SECRET));
}

#[test]
fn edge_validate_child_env_two_forbidden_keys_refused() {
    let pairs = [("PATH", "/bin"), ("WEFTON_X", "a"), ("wefton_x", "b")];
    let err = validate_child_env(&env(&pairs)).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.details.is_empty());
}

fn input() -> EnvelopeInput {
    EnvelopeInput {
        project_id: "project-001".to_string(),
        from: "agent-a".to_string(),
        to: "agent-b".to_string(),
        message_type: MessageType::Info,
        body: BTreeMap::from([("text".to_string(), s("hi"))]),
        idempotency_key: "key-1".to_string(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    }
}

fn valid() -> JsonValue {
    obj(vec![
        ("schema_version", s("1.0")),
        ("message_id", s("msg-0001")),
        ("project_id", s("project-001")),
        ("from", s("agent-a")),
        ("to", s("agent-b")),
        ("type", s("INFO")),
        ("body", obj(vec![("text", s("hi"))])),
        ("idempotency_key", s("key-1")),
        ("priority", s("normal")),
        ("response_required", JsonValue::Bool(false)),
        ("contextPolicy", JsonValue::Null),
        ("thread_id", s("msg-0001")),
        ("correlation_id", s("msg-0001")),
    ])
}

fn with(key: &str, value: JsonValue) -> JsonValue {
    let JsonValue::Object(mut members) = valid() else {
        return JsonValue::Null;
    };
    members.insert(key.to_string(), value);
    JsonValue::Object(members)
}

fn without(key: &str) -> JsonValue {
    let JsonValue::Object(mut members) = valid() else {
        return JsonValue::Null;
    };
    members.remove(key);
    JsonValue::Object(members)
}

fn id_of(len: usize) -> String {
    "aZ09._:-".chars().cycle().take(len).collect()
}

fn leads(json: &JsonValue) -> Vec<String> {
    let first = |p: &String| p.split(" ").next().unwrap_or("").to_string();
    envelope_problems(json).iter().map(first).collect()
}

fn refused_leads(json: &JsonValue) -> Vec<String> {
    let err = assert_valid_envelope(json).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let Some(JsonValue::Array(list)) = err.details.get("problems") else {
        return vec!["no problems list".to_string()];
    };
    let word = |p: &JsonValue| match p {
        JsonValue::String(t) => t.split(" ").next().unwrap_or("").to_string(),
        _ => String::new(),
    };
    list.iter().map(word).collect()
}

#[test]
fn ctl_envelope_problems_valid_baseline() {
    assert_eq!(envelope_problems(&valid()), Vec::<String>::new());
}

#[test]
fn edge_envelope_problems_empty_object_reports_ten() {
    let problems = envelope_problems(&obj(vec![]));
    assert_eq!(problems.len(), 10, "problems: {problems:?}");
    assert!(problems[0].starts_with("schema_version"));
}

#[test]
fn edge_envelope_problems_whitespace_id() {
    assert_eq!(leads(&with("from", s("   "))), vec!["from"]);
}

#[test]
fn edge_envelope_problems_zero_response_required() {
    assert_eq!(
        leads(&with("response_required", int(0))),
        vec!["response_required"]
    );
}

#[test]
fn edge_envelope_problems_absent_member() {
    assert_eq!(leads(&without("message_id")), vec!["message_id"]);
}

#[test]
fn edge_envelope_problems_extra_member_ignored() {
    let json = with("unknown_member", s("x"));
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
}

#[test]
fn edge_envelope_problems_absent_optionals_accepted() {
    let json = without("thread_id");
    let json = {
        let JsonValue::Object(mut members) = json else {
            return;
        };
        members.remove("correlation_id");
        members.remove("contextPolicy");
        JsonValue::Object(members)
    };
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
}

#[test]
fn edge_envelope_problems_id_127_chars_accepted() {
    let json = with("project_id", s(&id_of(127)));
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
}

#[test]
fn edge_envelope_problems_negative_number_id() {
    assert_eq!(leads(&with("from", int(-1))), vec!["from"]);
}

#[test]
fn edge_envelope_problems_non_ascii_id() {
    assert_eq!(leads(&with("to", s("\u{4ee3}\u{7406}"))), vec!["to"]);
}

#[test]
fn edge_envelope_problems_null_optional_id_is_a_problem() {
    assert_eq!(leads(&with("task_id", JsonValue::Null)), vec!["task_id"]);
}

#[test]
fn edge_envelope_problems_same_id_in_all_id_members() {
    let json = with("project_id", s("same"));
    let json = {
        let JsonValue::Object(mut members) = json else {
            return;
        };
        for key in ["from", "to", "message_id", "idempotency_key", "task_id"] {
            members.insert(key.to_string(), s("same"));
        }
        JsonValue::Object(members)
    };
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
}

#[test]
fn ctl_assert_valid_envelope_baseline() {
    let env = assert_valid_envelope(&valid()).unwrap();
    assert_eq!(env.message_id, "msg-0001");
    assert_eq!(env.task_id, None);
    assert_eq!(env.thread_id.as_deref(), Some("msg-0001"));
}

#[test]
fn edge_assert_valid_envelope_empty_to() {
    assert_eq!(refused_leads(&with("to", s(""))), vec!["to"]);
}

#[test]
fn edge_assert_valid_envelope_empty_object() {
    let err = assert_valid_envelope(&obj(vec![])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let Some(JsonValue::Array(list)) = err.details.get("problems") else {
        panic!("no problems list");
    };
    assert_eq!(list.len(), 10);
}

#[test]
fn edge_assert_valid_envelope_whitespace_id() {
    assert_eq!(
        refused_leads(&with("idempotency_key", s(" "))),
        vec!["idempotency_key"]
    );
}

#[test]
fn edge_assert_valid_envelope_zero_response_required() {
    assert_eq!(
        refused_leads(&with("response_required", int(0))),
        vec!["response_required"]
    );
}

#[test]
fn edge_assert_valid_envelope_absent_optionals_are_none() {
    let json = without("thread_id");
    let JsonValue::Object(mut members) = json else {
        return;
    };
    members.remove("correlation_id");
    members.remove("contextPolicy");
    let env = assert_valid_envelope(&JsonValue::Object(members)).unwrap();
    assert_eq!(env.thread_id, None);
    assert_eq!(env.correlation_id, None);
    assert_eq!(env.context_policy, None);
    assert_eq!(env.task_id, None);
}

#[test]
fn edge_assert_valid_envelope_extra_member_ignored() {
    let env = assert_valid_envelope(&with("unknown_member", int(1))).unwrap();
    assert_eq!(env.project_id, "project-001");
}

#[test]
fn edge_assert_valid_envelope_id_127_and_128_chars_accepted() {
    for len in [127, 128] {
        let env = assert_valid_envelope(&with("project_id", s(&id_of(len)))).unwrap();
        assert_eq!(env.project_id.len(), len);
    }
}

#[test]
fn edge_assert_valid_envelope_id_129_chars_refused() {
    assert_eq!(
        refused_leads(&with("project_id", s(&id_of(129)))),
        vec!["project_id"]
    );
}

#[test]
fn edge_assert_valid_envelope_negative_number_id() {
    assert_eq!(refused_leads(&with("to", int(-5))), vec!["to"]);
}

#[test]
fn edge_assert_valid_envelope_non_object() {
    let err = assert_valid_envelope(&JsonValue::Array(vec![])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let list = JsonValue::Array(vec![s("envelope must be an object")]);
    assert_eq!(err.details.get("problems"), Some(&list));
}

#[test]
fn edge_assert_valid_envelope_non_ascii_id() {
    assert_eq!(
        refused_leads(&with("from", s("\u{4ee3}\u{7406}"))),
        vec!["from"]
    );
}

#[test]
fn edge_assert_valid_envelope_same_id_repeated() {
    let json = with("message_id", s("same"));
    let JsonValue::Object(mut members) = json else {
        return;
    };
    members.insert("thread_id".to_string(), s("same"));
    members.insert("correlation_id".to_string(), s("same"));
    let env = assert_valid_envelope(&JsonValue::Object(members)).unwrap();
    assert_eq!(env.thread_id, env.correlation_id);
}

#[test]
fn edge_create_envelope_empty_body_accepted() {
    let given = EnvelopeInput {
        body: BTreeMap::new(),
        ..input()
    };
    assert_eq!(create_envelope(given).unwrap().body, BTreeMap::new());
}

#[test]
fn edge_create_envelope_empty_project_id() {
    let bad = EnvelopeInput {
        project_id: String::new(),
        ..input()
    };
    let err = create_envelope(bad).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_create_envelope_whitespace_from() {
    let bad = EnvelopeInput {
        from: " ".to_string(),
        ..input()
    };
    assert_eq!(
        create_envelope(bad).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_create_envelope_id_127_and_128_chars_accepted() {
    for len in [127, 128] {
        let given = EnvelopeInput {
            project_id: id_of(len),
            ..input()
        };
        assert_eq!(create_envelope(given).unwrap().project_id.len(), len);
    }
}

#[test]
fn edge_create_envelope_id_129_chars_refused() {
    let bad = EnvelopeInput {
        project_id: id_of(129),
        ..input()
    };
    assert_eq!(
        create_envelope(bad).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_create_envelope_non_ascii_to() {
    let bad = EnvelopeInput {
        to: "\u{4ee3}\u{7406}".to_string(),
        ..input()
    };
    assert_eq!(
        create_envelope(bad).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_create_envelope_every_message_type_and_policy_round_trips() {
    for kind in [
        MessageType::Handoff,
        MessageType::ApprovalRequest,
        MessageType::Cancel,
    ] {
        let given = EnvelopeInput {
            message_type: kind.clone(),
            priority: Some(MessagePriority::Urgent),
            context_policy: Some(ContextPolicy::Fresh),
            ..input()
        };
        let env = create_envelope(given).unwrap();
        assert_eq!(env.message_type, kind);
        assert_eq!(env.priority, MessagePriority::Urgent);
        assert_eq!(env.context_policy, Some(ContextPolicy::Fresh));
    }
}

#[test]
fn assert_valid_envelope_error_boundary() {
    let err = assert_valid_envelope(&with("from", s("password=hunter2"))).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "invalid message envelope");
    assert!(!format!("{err:?}").contains("hunter2"));
    assert_eq!(
        refused_leads(&with("from", s("password=hunter2"))),
        vec!["from"]
    );
}

/// A paid key in the host's environment reaches no child; a value a caller
/// sets on purpose still does.
#[cfg(not(windows))]
#[test]
fn paid_keys_of_the_host_are_never_inherited() {
    use wefton_contracts::child_env::{PAID_KEY_NAMES, allowlisted_env};
    let mut parent = env(&[("PATH", "/bin")]);
    for name in PAID_KEY_NAMES {
        parent.insert(name.to_owned(), "made-up".to_owned());
        parent.insert(name.to_lowercase(), "made-up".to_owned());
    }
    assert!(PAID_KEY_NAMES.contains(&"META_API_KEY"));
    assert_eq!(child_env(&parent, &env(&[])), Ok(env(&[("PATH", "/bin")])));
    let asked: Vec<String> = PAID_KEY_NAMES.map(str::to_owned).to_vec();
    assert_eq!(
        allowlisted_env(&parent, &env(&[]), &asked, &[]),
        Ok(env(&[("PATH", "/bin")]))
    );
    let extra = env(&[("META_API_KEY", "set-on-purpose")]);
    assert_eq!(child_env(&env(&[]), &extra), Ok(extra.clone()));
}

/// The base allowlist carries no person folder names: a helper started
/// through `allowlisted_env` with no extra names gets none of them. The
/// daemon names the whole list at its own spawn site; a native vendor
/// transport names the two login folders. Socket addresses stay out
/// everywhere.
#[test]
fn xdg_folder_names_pass_to_daemon_and_helpers() {
    use wefton_contracts::child_env::{LOGIN_XDG_DIR_NAMES, PERSON_FOLDER_VAR_NAMES};
    let parent = env(&[
        ("XDG_CONFIG_HOME", "/x/config"),
        ("XDG_DATA_HOME", "/x/share"),
        ("XDG_STATE_HOME", "/x/state"),
        ("XDG_CACHE_HOME", "/x/cache"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("CODEX_HOME", "/x/codex"),
        ("GROK_HOME", "/x/grok"),
        ("COPILOT_HOME", "/x/copilot"),
        ("GEMINI_HOME", "/x/agy"),
        ("CURSOR_CONFIG_DIR", "/x/cursor"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
        ("SSH_AUTH_SOCK", "/tmp/ssh-agent"),
        ("HOME", "/h"),
    ]);
    // A helper that names nothing: none of the list pass.
    let got = allowlisted_env(&parent, &env(&[]), &[], &[]).unwrap();
    for name in PERSON_FOLDER_VAR_NAMES {
        assert!(
            !got.contains_key(name),
            "{name} must not pass to a helper that did not name it"
        );
    }
    assert_eq!(got.get("HOME"), parent.get("HOME"));
    // The daemon spawn site names the whole list.
    let daemon: Vec<String> = PERSON_FOLDER_VAR_NAMES.map(str::to_owned).to_vec();
    let got = allowlisted_env(&parent, &env(&[]), &daemon, &[]).unwrap();
    for name in PERSON_FOLDER_VAR_NAMES {
        assert_eq!(
            got.get(name),
            parent.get(name),
            "{name} must pass to the daemon spawn"
        );
    }
    // A native vendor transport names the two login folders only.
    let login: Vec<String> = LOGIN_XDG_DIR_NAMES.map(str::to_owned).to_vec();
    let got = allowlisted_env(&parent, &env(&[]), &login, &[]).unwrap();
    for name in LOGIN_XDG_DIR_NAMES {
        assert_eq!(
            got.get(name),
            parent.get(name),
            "{name} must pass to a native vendor transport"
        );
    }
    for name in PERSON_FOLDER_VAR_NAMES
        .into_iter()
        .filter(|name| !LOGIN_XDG_DIR_NAMES.contains(name))
        .chain(["DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK"])
    {
        assert!(
            !got.contains_key(name),
            "{name} must not reach a vendor program outside a sandbox"
        );
    }
}

/// On Windows the per-person folders are in the base allowlist, so the
/// daemon and helpers read the same folders as the person's commands there.
#[test]
fn windows_person_folders_stay_in_the_base_allowlist() {
    let base = wefton_contracts::child_env::base_env_allowlist();
    for name in [
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
    ] {
        assert!(
            base.iter().any(|kept| kept == name),
            "{name} must stay in the base allowlist"
        );
    }
}
