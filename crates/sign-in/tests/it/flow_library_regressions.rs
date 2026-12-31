use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_sign_in::signin_flow::{self, LoginFolderItem, LoginNetwork};

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text,
        _ => "<missing reason>",
    }
}

fn field_of(error: &wefton_foundation::core_error::WeftonError) -> &str {
    match error.details.get("field") {
        Some(JsonValue::String(text)) => text,
        _ => "<missing field>",
    }
}

fn item(name: &str, directory: bool, symlink: bool, empty: bool) -> LoginFolderItem {
    LoginFolderItem {
        name: name.to_string(),
        directory,
        symlink,
        empty,
    }
}

fn header_spec() -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("mount".to_string(), JsonValue::String("/auth".to_string())),
        (
            "instructions".to_string(),
            JsonValue::Array(vec![
                JsonValue::String("open the page".to_string()),
                JsonValue::String("type the code".to_string()),
            ]),
        ),
        (
            "status".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "text".to_string(),
                JsonValue::String("wefton login status".to_string()),
            )])),
        ),
    ]))
}

fn sandbox_fixture() -> wefton_isolation_rules::iso_policy::SandboxPolicy {
    wefton_isolation_rules::iso_policy::SandboxPolicy {
        kind: wefton_isolation_rules::iso_policy::SandboxKind::Container,
        runtime: "bubblewrap".to_string(),
        executable: "/usr/bin/bwrap".to_string(),
        image: "img".to_string(),
        network: wefton_contracts::platform_policy_records::NetworkMode::Full,
        memory: None,
        cpus: None,
        pids_limit: None,
        roles: BTreeMap::new(),
        state_dirs: BTreeMap::new(),
        login_dirs: BTreeMap::new(),
        worktree_roots: Vec::new(),
        data_mounts: Vec::new(),
        userns: None,
        selinux_label: None,
        egress: None,
        project_setup: None,
        env_forward: Vec::new(),
        project_mcp: None,
    }
}

#[test]
fn f38_folder_naming_rules() {
    assert_eq!(
        signin_flow::login_folder_name_pattern(),
        "^[a-z0-9][a-z0-9._-]{0,63}$"
    );
    for valid in ["a", "0", "codex", "a.b-c_d", &"x".repeat(64)] {
        assert!(
            signin_flow::validate_login_folder_name(valid).is_ok(),
            "must accept {valid:?}"
        );
    }
    for invalid in [
        "",
        "Codex",
        "a/b",
        "..",
        "a\nb",
        "a\n",
        "caf\u{00e9}",
        "\u{4e2d}",
        &"x".repeat(65),
        "-lead",
        ".lead",
    ] {
        let error = signin_flow::validate_login_folder_name(invalid).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&error), "login_folder_name_invalid");
    }
    assert!(signin_flow::is_protected_login_folder(
        "Projects",
        &["projects".to_string()]
    ));
    assert!(!signin_flow::is_protected_login_folder(
        "codex",
        &["projects".to_string()]
    ));
    assert!(!signin_flow::is_protected_login_folder("codex", &[]));
}

#[test]
fn f38_leftover_items_rule() {
    assert!(signin_flow::leftover_login_items(&[]).is_empty());
    assert!(
        signin_flow::leftover_login_items(&[
            item("log", true, false, true),
            item("tmp", true, false, true),
        ])
        .is_empty()
    );
    assert_eq!(
        signin_flow::leftover_login_items(&[
            item("log", true, false, true),
            item("tmp", true, false, false),
            item("cache", true, false, true),
            item("token", false, false, true),
            item("log", true, true, true),
            item("tmp", false, false, true),
        ]),
        vec![
            "tmp".to_string(),
            "cache".to_string(),
            "token".to_string(),
            "log".to_string(),
            "tmp".to_string(),
        ]
    );
}

#[test]
fn f38_allowlist_sandbox_replaces_egress() {
    let error = signin_flow::allowlist_login_sandbox(None, &[], false).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "sandbox_policy_required");

    let sandbox = sandbox_fixture();
    let many = vec!["example.com".to_string(); 65];
    let error = signin_flow::allowlist_login_sandbox(Some(&sandbox), &many, false).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "egress_invalid");
    assert_eq!(field_of(&error), "sandbox.egress.allow");

    let error =
        signin_flow::allowlist_login_sandbox(Some(&sandbox), &["not a domain".to_string()], false)
            .unwrap_err();
    assert_eq!(reason_of(&error), "egress_invalid");
    assert_eq!(field_of(&error), "sandbox.egress.allow");

    let next = signin_flow::allowlist_login_sandbox(
        Some(&sandbox),
        &["*.Example.COM".to_string(), "example.com".to_string()],
        true,
    )
    .unwrap();
    assert_eq!(
        next.network,
        wefton_contracts::platform_policy_records::NetworkMode::Allowlist
    );
    let egress = next.egress.expect("egress is replaced");
    assert_eq!(egress.allow, vec!["example.com".to_string()]);
    assert_eq!(egress.ports, vec![443]);
    assert_eq!(egress.proxy_port, 3128);
    assert!(egress.dns.is_empty());
    assert_eq!(egress.max_labels, 6);
    assert!(egress.log_only);
    assert!(egress.per_runtime.is_empty());
    assert_eq!(next.runtime, "bubblewrap");
    assert_eq!(next.image, "img");
}

#[test]
fn f38_login_header_lines_mirror() {
    assert_eq!(
        signin_flow::login_header_lines(
            "openai.codex",
            &header_spec(),
            "/data/logins/codex",
            LoginNetwork::Full,
            false,
            None,
            None,
        ),
        vec![
            "container login for openai.codex".to_string(),
            "  login folder: /data/logins/codex (mounted read-write at /auth in the container)"
                .to_string(),
            "  network: full (a person is present and the container lives only for this login)"
                .to_string(),
            "  what you do:".to_string(),
            "    - open the page".to_string(),
            "    - type the code".to_string(),
            "  the credential stays in the login folder; Wefton never reads or prints it.".to_string(),
            "  afterwards Wefton runs the status check (wefton login status) and prints READY or NOT LOGGED IN.".to_string(),
        ]
    );
    let dry = signin_flow::login_header_lines(
        "openai.codex",
        &header_spec(),
        "/data/logins/codex",
        LoginNetwork::Allowlist,
        true,
        Some("img"),
        Some("plugin"),
    );
    assert_eq!(
        dry[0],
        "container login for openai.codex (dry run: nothing is started)"
    );
    assert_eq!(dry[1], "  image: img (plugin)");
    assert_eq!(
        dry[3],
        "  network: allowlist (egress proxy with the login domains)"
    );
}
