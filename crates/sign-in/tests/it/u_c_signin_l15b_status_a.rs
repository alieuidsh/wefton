use crate::common::*;
fn error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "port error".to_string(),
        details: BTreeMap::new(),
    }
}
fn plan(folder: Option<&str>, id: &str) -> (wefton_feature_ports::signin::LoginPlan, usize) {
    let (service, fs) = fixture(folder, Ok(true));
    (
        service.plan_login(id).expect("plan"),
        fs.calls.load(Ordering::SeqCst),
    )
}
#[test]
fn ready_plan() {
    let (value, calls) = plan(Some(ABSOLUTE_LOGIN), "openai.codex");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
            && calls == 0,
        "exact inert plan"
    );
}
#[test]
fn absent_folder() {
    let (value, calls) = plan(None, "openai.codex");
    assert!(value.login_dir.is_none() && calls == 0, "absent folder");
}
#[test]
fn relative_folder() {
    let (value, calls) = plan(Some("fake/login"), "openai.codex");
    assert!(value.login_dir.is_none() && calls == 0, "relative folder");
}
#[test]
fn plan_login_resolution_cases() {
    for (name, id, message) in [
        (
            "unknown_runtime",
            "missing",
            "no container login is defined for missing (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "no_login",
            "api",
            "api needs no login: it uses api key; see api-route show",
        ),
        (
            "no_login_alias",
            "KEY",
            "KEY needs no login: it uses api key; see api-route show",
        ),
        (
            "dangling_alias",
            "bad",
            "no container login is defined for bad (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "plan_login_id_empty",
            "",
            "no container login is defined for  (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "plan_login_id_whitespace",
            " ",
            "no container login is defined for   (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "plan_login_id_nonascii",
            "猫",
            "no container login is defined for 猫 (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "plan_login_ambiguous",
            "amb",
            "no container login is defined for amb (known: openai.codex, codex, amb, bad, cx, key)",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
        let value = service.plan_login(id).expect_err(name);
        assert!(
            value == expected_error(id, message) && fs.calls.load(Ordering::SeqCst) == 0,
            "{name}"
        );
    }
}
#[test]
fn alias_plan() {
    let (value, calls) = plan(Some(ABSOLUTE_LOGIN), "CX");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
            && calls == 0,
        "alias plan"
    );
}
#[test]
fn status_ready() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
    let value = service.login_status("openai.codex").expect("status");
    assert!(
        value.signed_in
            && value.detail
                == "looks logged in (login folder configured and readable; authentication not verified)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "readable folder"
    );
}
#[test]
fn status_unreadable() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(false));
    let value = service.login_status("openai.codex").expect("status");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "unreadable folder"
    );
}
#[test]
fn status_unconfigured() {
    let (service, fs) = fixture(None, Ok(true));
    let value = service.login_status("openai.codex").expect("status");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "unconfigured folder"
    );
}
#[test]
fn status_port_error() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Err(error()));
    let value = service.login_status("openai.codex").expect("not ready");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "port error means not ready"
    );
}
#[test]
fn login_status_resolution_cases() {
    for (name, id, message) in [
        (
            "status_unknown",
            "missing",
            "no container login is defined for missing (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "login_status_id_empty",
            "",
            "no container login is defined for  (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "login_status_id_whitespace",
            " ",
            "no container login is defined for   (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "login_status_id_nonascii",
            "猫",
            "no container login is defined for 猫 (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "login_status_no_login",
            "api",
            "api needs no login: it uses api key; see api-route show",
        ),
        (
            "login_status_ambiguous",
            "amb",
            "no container login is defined for amb (known: openai.codex, codex, amb, bad, cx, key)",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
        let value = service.login_status(id).expect_err(name);
        assert!(
            value == expected_error(id, message) && fs.calls.load(Ordering::SeqCst) == 0,
            "{name}"
        );
    }
}
#[test]
fn plan_login_folder_cases() {
    for (name, folder) in [
        ("plan_login_folder_empty", Some(string(""))),
        ("plan_login_folder_whitespace", Some(string(" "))),
        ("plan_login_folder_nonascii", Some(string("猫"))),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let (service, fs) = fixture_value(folder, Ok(true));
        let value = service
            .plan_login("openai.codex")
            .expect("unconfigured folder");
        assert!(
            value.status_command == "codex"
                && value.status_args == vec!["login", "status"]
                && value.login_dir.is_none()
                && fs.calls.load(Ordering::SeqCst) == 0,
            "{name}"
        );
    }
}
#[test]
fn plan_login_folder_empty_array() {
    let (service, fs) = fixture_value(Some(J::Array(vec![])), Ok(true));
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_folder_null() {
    let (service, fs) = fixture_value(Some(J::Null), Ok(true));
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_folder_zero() {
    let (service, fs) = fixture_value(
        Some(J::Number(
            wefton_foundation::core_error::JsonNumber::Signed(0),
        )),
        Ok(true),
    );
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_cases() {
    for (name, folder) in [
        ("login_status_folder_empty", Some(string(""))),
        ("login_status_folder_whitespace", Some(string(" "))),
        ("login_status_folder_nonascii", Some(string("猫"))),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let (service, fs) = fixture_value(folder, Ok(true));
        let value = service
            .login_status("openai.codex")
            .expect("unconfigured folder");
        assert!(
            !value.signed_in
                && value.detail == "not ready (login folder missing, unreadable or not configured)"
                && fs.calls.load(Ordering::SeqCst) == 0,
            "{name}"
        );
    }
}
#[test]
fn login_status_folder_empty_array() {
    let (service, fs) = fixture_value(Some(J::Array(vec![])), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_null() {
    let (service, fs) = fixture_value(Some(J::Null), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_zero() {
    let (service, fs) = fixture_value(
        Some(J::Number(
            wefton_foundation::core_error::JsonNumber::Signed(0),
        )),
        Ok(true),
    );
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_folder_negative() {
    let (service, fs) = fixture_value(
        Some(J::Number(
            wefton_foundation::core_error::JsonNumber::Signed(-1),
        )),
        Ok(true),
    );
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_folder_bool() {
    let (service, fs) = fixture_value(Some(J::Bool(true)), Ok(true));
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_folder_duplicate_array() {
    let (service, fs) = fixture_value(Some(J::Array(vec![string("x"), string("x")])), Ok(true));
    let value = service
        .plan_login("openai.codex")
        .expect("unconfigured folder");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir.is_none()
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_negative() {
    let (service, fs) = fixture_value(
        Some(J::Number(
            wefton_foundation::core_error::JsonNumber::Signed(-1),
        )),
        Ok(true),
    );
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_bool() {
    let (service, fs) = fixture_value(Some(J::Bool(true)), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn login_status_folder_duplicate_array() {
    let (service, fs) = fixture_value(Some(J::Array(vec![string("x"), string("x")])), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact unconfigured result"
    );
}
#[test]
fn plan_login_id_valid() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
    let value = service
        .plan_login("openai.codex")
        .expect("configured runtime");
    assert!(
        value.status_command == "codex"
            && value.status_args == vec!["login", "status"]
            && value.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact configured result"
    );
}
#[test]
fn login_status_id_valid() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("configured runtime");
    assert!(
        value.signed_in
            && value.detail
                == "looks logged in (login folder configured and readable; authentication not verified)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "exact configured result"
    );
}
#[test]
fn login_status_folder_valid() {
    let (service, fs) = fixture(Some(ABSOLUTE_LOGIN), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("configured runtime");
    assert!(
        value.signed_in
            && value.detail
                == "looks logged in (login folder configured and readable; authentication not verified)"
            && fs.calls.load(Ordering::SeqCst) == 1,
        "exact configured result"
    );
}
#[test]
fn login_status_folder_relative() {
    let (service, fs) = fixture(Some("fake/login"), Ok(true));
    let value = service
        .login_status("openai.codex")
        .expect("unconfigured folder");
    assert!(
        !value.signed_in
            && value.detail == "not ready (login folder missing, unreadable or not configured)"
            && fs.calls.load(Ordering::SeqCst) == 0,
        "relative folder"
    );
}
#[test]
fn plan_login_empty_table() {
    let (service, fs) = fixture_table(
        obj(vec![
            ("runtimes", obj(vec![])),
            ("no_login", obj(vec![("api", string("api key"))])),
        ]),
        Ok(true),
    );
    let value = service
        .plan_login("openai.codex")
        .expect_err("invalid table");
    assert!(
        value
            == expected_error(
                "openai.codex",
                "no container login is defined for openai.codex (known: amb, bad, cx, key)"
            )
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact table error"
    );
}
#[test]
fn plan_login_missing_status() {
    let (service, fs) = fixture_table(
        obj(vec![
            (
                "runtimes",
                obj(vec![(
                    "openai.codex",
                    obj(vec![("hostLoginDir", string(ABSOLUTE_LOGIN))]),
                )]),
            ),
            ("no_login", obj(vec![("api", string("api key"))])),
        ]),
        Ok(true),
    );
    let value = service
        .plan_login("openai.codex")
        .expect_err("invalid table");
    assert!(
        value
            == expected_error(
                "openai.codex",
                "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)"
            )
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact table error"
    );
}
#[test]
fn login_status_empty_table() {
    let (service, fs) = fixture_table(
        obj(vec![
            ("runtimes", obj(vec![])),
            ("no_login", obj(vec![("api", string("api key"))])),
        ]),
        Ok(true),
    );
    let value = service
        .login_status("openai.codex")
        .expect_err("invalid table");
    assert!(
        value
            == expected_error(
                "openai.codex",
                "no container login is defined for openai.codex (known: amb, bad, cx, key)"
            )
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact table error"
    );
}
#[test]
fn login_status_missing_status() {
    let (service, fs) = fixture_table(
        obj(vec![
            (
                "runtimes",
                obj(vec![(
                    "openai.codex",
                    obj(vec![("hostLoginDir", string(ABSOLUTE_LOGIN))]),
                )]),
            ),
            ("no_login", obj(vec![("api", string("api key"))])),
        ]),
        Ok(true),
    );
    let value = service
        .login_status("openai.codex")
        .expect_err("invalid table");
    assert!(
        value
            == expected_error(
                "openai.codex",
                "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)"
            )
            && fs.calls.load(Ordering::SeqCst) == 0,
        "exact table error"
    );
}

#[test]
fn edge_resolution_cases() {
    for (name, value, runtimes, status, message) in [
        (
            "edge_plan_login_runtimes_empty_string",
            Some(string("")),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_whitespace",
            Some(string(" ")),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_null",
            Some(J::Null),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_boolean",
            Some(J::Bool(true)),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_invalid_string",
            Some(string("x")),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_nonascii",
            Some(string("猫")),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_runtimes_absent",
            None,
            true,
            false,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_empty_string",
            Some(string("")),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_whitespace",
            Some(string(" ")),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_null",
            Some(J::Null),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_boolean",
            Some(J::Bool(true)),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_invalid_string",
            Some(string("x")),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_nonascii",
            Some(string("猫")),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_plan_login_status_empty_array",
            Some(J::Array(vec![])),
            false,
            false,
            "no container login is defined for openai.codex (known: openai.codex, codex, amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_empty_string",
            Some(string("")),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_whitespace",
            Some(string(" ")),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_zero",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(0),
            )),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_null",
            Some(J::Null),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_boolean",
            Some(J::Bool(true)),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_negative",
            Some(J::Number(
                wefton_foundation::core_error::JsonNumber::Signed(-1),
            )),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_invalid_string",
            Some(string("x")),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_nonascii",
            Some(string("猫")),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_duplicate_array",
            Some(J::Array(vec![string("x"), string("x")])),
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_runtimes_absent",
            None,
            true,
            true,
            "no container login is defined for openai.codex (known: amb, bad, cx, key)",
        ),
        (
            "edge_login_status_status_empty_string",
            Some(string("")),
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
fn edge_plan_login_runtimes_valid() {
    let (v, n) = plan(Some(ABSOLUTE_LOGIN), "openai.codex");
    assert!(
        v.status_command == "codex"
            && v.status_args == vec!["login", "status"]
            && v.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
            && n == 0,
        "exact plan"
    );
}
#[test]
fn edge_plan_login_status_valid() {
    let (v, n) = plan(Some(ABSOLUTE_LOGIN), "openai.codex");
    assert!(
        v.status_command == "codex"
            && v.status_args == vec!["login", "status"]
            && v.login_dir == Some(PathBuf::from(ABSOLUTE_LOGIN))
            && n == 0,
        "exact plan"
    );
}
#[test]
fn edge_login_status_runtimes_valid() {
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
