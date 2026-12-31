use crate::common::*;

type FieldCase = (
    &'static str,
    Option<J>,
    bool,
    bool,
    Option<(&'static str, &'static [&'static str])>,
);
#[test]
fn edge_resolution_cases() {
    for (name, value, runtimes, status, message) in [
        (
            "edge_login_status_status_whitespace",
            Some(string(" ")),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_null",
            Some(J::Null),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_boolean",
            Some(J::Bool(true)),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_invalid_string",
            Some(string("x")),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_nonascii",
            Some(string("猫")),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_empty_array",
            Some(J::Array(vec![])),
            false,
            true,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let (e, n) = edge_error(value, runtimes, status);
        assert!(
            e == expected_error("openai.codex", message) && n == 0,
            "{name}"
        );
    }
}
#[test]
fn edge_login_status_status_valid() {
    let (svc, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
    let v = svc.login_status("openai.codex").expect("status");
    assert!(
        v.signed_in
            && v.detail
                == "looks logged in (login folder configured and readable; authentication not verified)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "exact status"
    );
}

fn edge_field(
    value: Option<J>,
    args_field: bool,
    status: bool,
    expected: Option<(&str, &[&str])>,
) -> bool {
    let mut fields = vec![];
    if args_field {
        fields.push(("command", string("codex")));
        if let Some(v) = value {
            fields.push(("args", v));
        }
    } else {
        fields.push(("args", J::Array(vec![string("login"), string("status")])));
        if let Some(v) = value {
            fields.push(("command", v));
        }
    }
    let (svc, fs) = edge_fixture(Some(obj(fields)), false);
    let error = expected_error(
        "openai.codex",
        "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
    );
    match (status, expected) {
        (false, Some((cmd, args))) => match svc.plan_login("openai.codex") {
            Ok(v) => {
                v.status_command == cmd
                    && v.status_args == args.iter().map(|s| s.to_string()).collect::<Vec<_>>()
                    && v.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
                    && fs.calls.load(Ordering::SeqCst) == 0
            }
            Err(_) => false,
        },
        (true, Some(_)) => match svc.login_status("openai.codex") {
            Ok(v) => {
                v.signed_in
                    && v.detail
                        == "looks logged in (login folder configured and readable; authentication not verified)"
                    && fs.calls.load(Ordering::SeqCst) == 1
            }
            Err(_) => false,
        },
        (false, None) => match svc.plan_login("openai.codex") {
            Err(e) => e == error && fs.calls.load(Ordering::SeqCst) == 0,
            Ok(_) => false,
        },
        (true, None) => match svc.login_status("openai.codex") {
            Err(e) => e == error && fs.calls.load(Ordering::SeqCst) == 0,
            Ok(_) => false,
        },
    }
}
#[test]
fn edge_field_cases() {
    let cases: [FieldCase; 48] = [
        (
            "edge_plan_login_command_empty_string",
            Some(string("")),
            false,
            false,
            Some(("", &["login", "status"])),
        ),
        (
            "edge_plan_login_command_empty_array",
            Some(J::Array(vec![])),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_whitespace",
            Some(string(" ")),
            false,
            false,
            Some((" ", &["login", "status"])),
        ),
        (
            "edge_plan_login_command_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            false,
            false,
            None,
        ),
        ("edge_plan_login_command_absent", None, false, false, None),
        (
            "edge_plan_login_command_null",
            Some(J::Null),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_boolean",
            Some(J::Bool(true)),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_object",
            Some(obj(vec![])),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_nonascii",
            Some(string("猫")),
            false,
            false,
            Some(("猫", &["login", "status"])),
        ),
        (
            "edge_plan_login_command_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            false,
            false,
            None,
        ),
        (
            "edge_plan_login_command_valid",
            Some(string("codex")),
            false,
            false,
            Some(("codex", &["login", "status"])),
        ),
        (
            "edge_plan_login_args_empty_string",
            Some(string("")),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_empty_array",
            Some(J::Array(vec![])),
            true,
            false,
            Some(("codex", &[])),
        ),
        (
            "edge_plan_login_args_whitespace",
            Some(string(" ")),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            true,
            false,
            None,
        ),
        ("edge_plan_login_args_absent", None, true, false, None),
        (
            "edge_plan_login_args_null",
            Some(J::Null),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_boolean",
            Some(J::Bool(true)),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_object",
            Some(obj(vec![])),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_nonascii",
            Some(string("猫")),
            true,
            false,
            None,
        ),
        (
            "edge_plan_login_args_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            true,
            false,
            Some(("codex", &["x", "x"])),
        ),
        (
            "edge_plan_login_args_valid",
            Some(J::Array(vec![string("login"), string("status")])),
            true,
            false,
            Some(("codex", &["login", "status"])),
        ),
        (
            "edge_login_status_command_empty_string",
            Some(string("")),
            false,
            true,
            Some(("", &["login", "status"])),
        ),
        (
            "edge_login_status_command_empty_array",
            Some(J::Array(vec![])),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_whitespace",
            Some(string(" ")),
            false,
            true,
            Some((" ", &["login", "status"])),
        ),
        (
            "edge_login_status_command_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            false,
            true,
            None,
        ),
        ("edge_login_status_command_absent", None, false, true, None),
        (
            "edge_login_status_command_null",
            Some(J::Null),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_boolean",
            Some(J::Bool(true)),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_object",
            Some(obj(vec![])),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_nonascii",
            Some(string("猫")),
            false,
            true,
            Some(("猫", &["login", "status"])),
        ),
        (
            "edge_login_status_command_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            false,
            true,
            None,
        ),
        (
            "edge_login_status_command_valid",
            Some(string("codex")),
            false,
            true,
            Some(("codex", &["login", "status"])),
        ),
        (
            "edge_login_status_args_empty_string",
            Some(string("")),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_empty_array",
            Some(J::Array(vec![])),
            true,
            true,
            Some(("codex", &[])),
        ),
        (
            "edge_login_status_args_whitespace",
            Some(string(" ")),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            true,
            true,
            None,
        ),
        ("edge_login_status_args_absent", None, true, true, None),
        (
            "edge_login_status_args_null",
            Some(J::Null),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_boolean",
            Some(J::Bool(true)),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_object",
            Some(obj(vec![])),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_nonascii",
            Some(string("猫")),
            true,
            true,
            None,
        ),
        (
            "edge_login_status_args_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            true,
            true,
            Some(("codex", &["x", "x"])),
        ),
        (
            "edge_login_status_args_valid",
            Some(J::Array(vec![string("login"), string("status")])),
            true,
            true,
            Some(("codex", &["login", "status"])),
        ),
    ];
    for (name, value, args_field, status, expected) in cases {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        assert!(edge_field(value, args_field, status, expected), "{name}");
    }
}

fn edge_alias(
    pairs: Vec<(&str, Vec<&str>)>,
    id: &str,
    status: bool,
    message: Option<&str>,
) -> bool {
    let aliases = pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.into_iter().map(str::to_string).collect()))
        .collect();
    let row = obj(vec![
        ("hostLoginDir", string(ABSOLUTE_LOGIN)),
        (
            "status",
            obj(vec![
                ("command", string("codex")),
                ("args", J::Array(vec![string("login"), string("status")])),
            ]),
        ),
    ]);
    let table = obj(vec![
        ("runtimes", obj(vec![("openai.codex", row)])),
        ("no_login", obj(vec![("api", string("api key"))])),
    ]);
    let (svc, fs) = fixture_aliases(table, aliases, Ok(true));
    match (status, message) {
        (false, None) => match svc.plan_login(id) {
            Ok(v) => {
                v.status_command == "codex"
                    && v.status_args == vec!["login", "status"]
                    && v.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
                    && fs.calls.load(Ordering::SeqCst) == 0
            }
            Err(_) => false,
        },
        (true, None) => match svc.login_status(id) {
            Ok(v) => {
                v.signed_in
                    && v.detail
                        == "looks logged in (login folder configured and readable; authentication not verified)"
                    && fs.calls.load(Ordering::SeqCst) == 1
            }
            Err(_) => false,
        },
        (false, Some(msg)) => match svc.plan_login(id) {
            Err(e) => e == expected_error(id, msg) && fs.calls.load(Ordering::SeqCst) == 0,
            Ok(_) => false,
        },
        (true, Some(msg)) => match svc.login_status(id) {
            Err(e) => e == expected_error(id, msg) && fs.calls.load(Ordering::SeqCst) == 0,
            Ok(_) => false,
        },
    }
}
#[test]
fn edge_alias_cases() {
    for (name, pairs, id, status, message) in [
        (
            "edge_plan_login_aliases_empty_key",
            vec![("", vec!["openai.codex"])],
            "",
            false,
            None,
        ),
        (
            "edge_plan_login_aliases_empty_map",
            vec![],
            "missing",
            false,
            Some("no container login is defined for missing (known: openai.codex, codex)"),
        ),
        (
            "edge_plan_login_aliases_space_key",
            vec![(" ", vec!["openai.codex"])],
            " ",
            false,
            None,
        ),
        (
            "edge_plan_login_aliases_unknown",
            vec![("cx", vec!["openai.codex"])],
            "missing",
            false,
            Some("no container login is defined for missing (known: openai.codex, codex, cx)"),
        ),
        (
            "edge_plan_login_aliases_dangling",
            vec![("bad", vec!["missing"])],
            "bad",
            false,
            Some("no container login is defined for bad (known: openai.codex, codex, bad)"),
        ),
        (
            "edge_plan_login_aliases_unicode",
            vec![("猫", vec!["openai.codex"])],
            "猫",
            false,
            None,
        ),
        (
            "edge_plan_login_aliases_duplicates",
            vec![("cx", vec!["openai.codex", "openai.codex"])],
            "cx",
            false,
            None,
        ),
        (
            "edge_plan_login_aliases_empty_registry",
            vec![],
            "missing",
            false,
            Some("no container login is defined for missing (known: openai.codex, codex)"),
        ),
        (
            "edge_plan_login_aliases_valid",
            vec![("cx", vec!["openai.codex"])],
            "cx",
            false,
            None,
        ),
        (
            "edge_login_status_aliases_empty_key",
            vec![("", vec!["openai.codex"])],
            "",
            true,
            None,
        ),
        (
            "edge_login_status_aliases_empty_map",
            vec![],
            "missing",
            true,
            Some("no container login is defined for missing (known: openai.codex, codex)"),
        ),
        (
            "edge_login_status_aliases_space_key",
            vec![(" ", vec!["openai.codex"])],
            " ",
            true,
            None,
        ),
        (
            "edge_login_status_aliases_unknown",
            vec![("cx", vec!["openai.codex"])],
            "missing",
            true,
            Some("no container login is defined for missing (known: openai.codex, codex, cx)"),
        ),
        (
            "edge_login_status_aliases_dangling",
            vec![("bad", vec!["missing"])],
            "bad",
            true,
            Some("no container login is defined for bad (known: openai.codex, codex, bad)"),
        ),
        (
            "edge_login_status_aliases_unicode",
            vec![("猫", vec!["openai.codex"])],
            "猫",
            true,
            None,
        ),
        (
            "edge_login_status_aliases_duplicates",
            vec![("cx", vec!["openai.codex", "openai.codex"])],
            "cx",
            true,
            None,
        ),
        (
            "edge_login_status_aliases_empty_registry",
            vec![],
            "missing",
            true,
            Some("no container login is defined for missing (known: openai.codex, codex)"),
        ),
        (
            "edge_login_status_aliases_valid",
            vec![("cx", vec!["openai.codex"])],
            "cx",
            true,
            None,
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        assert!(edge_alias(pairs, id, status, message), "{name}");
    }
}
#[test]
fn edge_plan_login_aliases_control_missing() {
    assert!(
        edge_alias(
            vec![("missing", vec!["openai.codex"])],
            "missing",
            false,
            None
        ),
        "exact alias control"
    );
}
#[test]
fn edge_plan_login_aliases_control_bad() {
    assert!(
        edge_alias(vec![("bad", vec!["openai.codex"])], "bad", false, None),
        "exact alias control"
    );
}
#[test]
fn edge_login_status_aliases_control_missing() {
    assert!(
        edge_alias(
            vec![("missing", vec!["openai.codex"])],
            "missing",
            true,
            None
        ),
        "exact alias control"
    );
}
#[test]
fn edge_login_status_aliases_control_bad() {
    assert!(
        edge_alias(vec![("bad", vec!["openai.codex"])], "bad", true, None),
        "exact alias control"
    );
}

#[test]
fn unsupported_errors_redact_held_values() {
    let secret = "\x73ynthetic-held-needle-42";
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, secret);
    let table = obj(vec![("runtimes", obj(vec![("openai.codex", obj(vec![]))]))]);
    let aliases = BTreeMap::from([(format!("key-{secret}"), vec!["openai.codex".to_string()])]);
    let (service, fs) = fixture_aliases_held(table, aliases, Ok(true), Arc::new(held));
    for error in [
        service.plan_login(secret).expect_err("unsupported"),
        service.login_status(secret).expect_err("unsupported"),
    ] {
        assert!(
            error.code == ErrorCode::InvalidInput
                && error.details.get("pluginId") == Some(&string("***"))
                && error.details.get("reason") == Some(&string("login_unsupported"))
                && error.message
                    == "no container login is defined for *** (known: openai.codex, codex, key-***)"
                && !error.message.contains(secret),
            "unsupported error is scrubbed"
        );
    }
    for error in [
        service.plan_login("ordinary").expect_err("unsupported"),
        service.login_status("ordinary").expect_err("unsupported"),
    ] {
        assert!(
            error.code == ErrorCode::InvalidInput
                && error.details.get("pluginId") == Some(&string("ordinary"))
                && error.message
                    == "no container login is defined for ordinary (known: openai.codex, codex, key-***)"
                && fs.calls.load(Ordering::SeqCst) == 0,
            "ordinary input is preserved"
        );
    }
}

#[test]
fn no_login_mode_redacts_held_value() {
    let secret = "\x73ynthetic-held-mode-42";
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, secret);
    let held = Arc::new(held);
    let table = obj(vec![("no_login", obj(vec![("api", string(secret))]))]);
    let (service, fs) = fixture_aliases_held(table, BTreeMap::new(), Ok(true), held.clone());
    for error in [
        service.plan_login("api").expect_err("no login"),
        service.login_status("api").expect_err("no login"),
    ] {
        assert!(
            error.code == ErrorCode::InvalidInput
                && error.details.get("pluginId") == Some(&string("api"))
                && error.details.get("reason") == Some(&string("login_unsupported"))
                && error.message == "api needs no login: it uses ***; see api-route show"
                && !error.message.contains(secret)
                && fs.calls.load(Ordering::SeqCst) == 0,
            "no-login mode is scrubbed"
        );
    }
    let table = obj(vec![("no_login", obj(vec![(secret, string("api key"))]))]);
    let (service, fs) = fixture_aliases_held(table, BTreeMap::new(), Ok(true), held.clone());
    for error in [
        service.plan_login(secret).expect_err("no login"),
        service.login_status(secret).expect_err("no login"),
    ] {
        assert!(
            error.code == ErrorCode::InvalidInput
                && error.details.get("pluginId") == Some(&string("***"))
                && error.message == "*** needs no login: it uses api key; see api-route show"
                && !error.message.contains(secret)
                && fs.calls.load(Ordering::SeqCst) == 0,
            "no-login requested id is scrubbed"
        );
    }
    let table = obj(vec![("no_login", obj(vec![("api", string("api key"))]))]);
    let (service, fs) = fixture_aliases_held(table, BTreeMap::new(), Ok(true), held);
    for error in [
        service.plan_login("api").expect_err("no login"),
        service.login_status("api").expect_err("no login"),
    ] {
        assert!(
            error.code == ErrorCode::InvalidInput
                && error.details.get("pluginId") == Some(&string("api"))
                && error.message == "api needs no login: it uses api key; see api-route show"
                && fs.calls.load(Ordering::SeqCst) == 0,
            "ordinary mode is preserved"
        );
    }
}
