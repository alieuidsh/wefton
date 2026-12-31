const TWO_SERVERS_ROLES: &str = r#"{"mcpServers": {
  "alpha": {"command": "node", "args": ["server.js"], "env": {"TOKEN": "${TEST_CREDENTIAL}"}, "tools": ["write", "read"]},
  "beta": {"command": "python3", "args": ["-m", "svc"], "env": {"KEY": "${OTHER_TOKEN}"}, "tools": ["run"]}
}, "roles": {
  "worker": {"allow": ["alpha__read", "alpha__write", "beta__run"], "env": ["TEST_CREDENTIAL", "OTHER_TOKEN"]},
  "reader": {"allow": ["alpha__read"], "env": ["TEST_CREDENTIAL", "OTHER_TOKEN"]}
}}"#;

const READER_ONLY: &str = r#"{"mcpServers": {
  "alpha": {"command": "node", "env": {"TOKEN": "${TEST_CREDENTIAL}"}, "tools": ["read"]}
}, "roles": {
  "reader": {"allow": ["alpha__read"], "env": ["TEST_CREDENTIAL"]}
}}"#;

fn write_role_project(dir: &std::path::Path, text: &str) {
    std::fs::write(dir.join("project-mcp-runtimes.json"), text).expect("write fixture config");
}

#[test]
fn d_resolve_session_mcp_resolves_role_tools() {
    // Helper-level pin of `resolve_session_mcp` (role env
    // allowlist, role tool allowlist, deterministic prefixed tool list).
    // The session-entry proof lives in the wefton crate's
    // `mcphook_01_session_entry_acceptance`, through the installed
    // `session run` dispatch.
    let dir = scratch_dir("resolve");
    write_role_project(&dir, TWO_SERVERS_ROLES);
    assert_eq!(
        resolve_session_mcp(&dir, "worker", &role_env()).expect("worker resolves"),
        vec![
            "alpha__read".to_string(),
            "alpha__write".to_string(),
            "beta__run".to_string()
        ]
    );
    assert_eq!(
        resolve_session_mcp(&dir, "Worker", &role_env()).expect("role matches case-insensitively"),
        vec![
            "alpha__read".to_string(),
            "alpha__write".to_string(),
            "beta__run".to_string()
        ]
    );
    // A subset allowlist refuses the whole projection (fail closed), like
    // the TOML block: the role must cover every configured tool.
    let error = resolve_session_mcp(&dir, "reader", &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), "server_mcp_not_allowed");
    let reader_dir = scratch_dir("resolve-reader");
    write_role_project(&reader_dir, READER_ONLY);
    assert_eq!(
        resolve_session_mcp(&reader_dir, "reader", &role_env()).expect("reader resolves"),
        vec!["alpha__read".to_string()]
    );
    std::fs::remove_dir_all(&reader_dir).ok();
    // No section for the role, and no roles section at all: no MCP.
    assert_eq!(
        resolve_session_mcp(&dir, "leader", &role_env()).expect("unknown role resolves empty"),
        Vec::<String>::new()
    );
    let plain = scratch_dir("resolve-plain");
    write_role_project(&plain, TWO_SERVERS);
    assert_eq!(
        resolve_session_mcp(&plain, "worker", &role_env())
            .expect("no roles section resolves empty"),
        Vec::<String>::new()
    );
    // The role's env allowlist gates the load: without OTHER_TOKEN the
    // config cannot load for the worker role.
    let mut partial = role_env();
    partial.remove("OTHER_TOKEN");
    let error = resolve_session_mcp(&dir, "worker", &partial).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_env_missing");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&plain).ok();
}

#[test]
fn d_resolve_session_mcp_refuses_bad_role_sections() {
    for (case, bad) in [
        ("roles-not-object", r#"{"mcpServers": {}, "roles": []}"#),
        (
            "role-not-object",
            r#"{"mcpServers": {}, "roles": {"worker": []}}"#,
        ),
        (
            "role-unknown-key",
            r#"{"mcpServers": {}, "roles": {"worker": {"allow": [], "env": [], "extra": 1}}}"#,
        ),
        (
            "role-allow-not-array",
            r#"{"mcpServers": {}, "roles": {"worker": {"allow": "alpha__read"}}}"#,
        ),
        (
            "role-env-not-strings",
            r#"{"mcpServers": {}, "roles": {"worker": {"allow": [], "env": [7]}}}"#,
        ),
    ] {
        let dir = scratch_dir("resolve-bad");
        write_role_project(&dir, bad);
        let error = resolve_session_mcp(&dir, "worker", &role_env()).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "role section refused: {case}"
        );
        assert_eq!(
            reason_of(&error),
            "server_mcp_config_invalid",
            "role section refused: {case}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn g_debug_and_errors_carry_no_secrets() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let rendered = format!("{servers:?}");
    assert!(rendered.contains("<redacted>"));
    assert!(!rendered.contains("private-value"));
    let projection = project_mcp_toml_block(
        &servers,
        &[
            "alpha__read".to_string(),
            "alpha__write".to_string(),
            "beta__run".to_string(),
        ],
        &role_env(),
    )
    .expect("toml renders");
    let rendered = format!("{projection:?}");
    assert!(rendered.contains("<redacted>"));
    assert!(!rendered.contains("private-value"));
    let dir = scratch_dir("nosecret");
    let file = write_project(&dir, TWO_SERVERS);
    let mut partial = role_env();
    partial.remove("OTHER_TOKEN");
    let error = project_mcp_servers(&file, &role_names(), &partial).unwrap_err();
    let rendered = format!("{error:?}");
    assert!(!rendered.contains("private-value"));
    assert!(!rendered.contains("other-value"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn h_credential_url_is_refused_at_load() {
    // Userinfo and credential-bearing query/fragment content
    // never load. Each shape below failed before (the URL was accepted and
    // copied into projections); each now refuses with the stable reason in
    // both languages, and the refusal itself carries no secret.
    let env = ChildEnvironment::new();
    for bad in [
        "https://operator:synthetic-pw-0001@mcp.example.test/rpc",
        "https://operator@mcp.example.test/rpc",
        "https://mcp.example.test/rpc?token=\x73ynthetic-token-0002",
        "https://mcp.example.test/rpc?mode=fast&api_key=synthetic-key-0003",
        "https://mcp.example.test/rpc?next=sk\x2dsynthetic-0004-filler",
        "https://mcp.example.test/rpc?auth=synthetic-auth-0005",
        "https://mcp.example.test/rpc#access_token=synthetic-frag-0006",
    ] {
        let dir = scratch_dir("badurl");
        let file = write_project(&dir, &http_config(bad));
        let error = project_mcp_servers(&file, &[], &env).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "url refused: {bad}");
        assert_eq!(
            reason_of(&error),
            "server_mcp_url_secret_refused",
            "url refused: {bad}"
        );
        assert_bilingual(&error, "must not contain credentials", "不得包含憑證");
        let rendered = format!("{error:?}");
        assert!(
            !rendered.contains("synthetic-"),
            "refusal carries no secret: {bad}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn h_encoded_credential_name_is_refused_at_load() {
    // Classification runs on the percent-decoded name, so
    // `%74oken` is `token`. A name that does not decode cleanly refuses
    // too (fail closed). Each URL below refuses with the stable reason in
    // both languages, and the refusal itself carries no secret.
    let env = ChildEnvironment::new();
    for bad in [
        "https://mcp.example.test/rpc?%74oken=synthetic-token-3001",
        "https://mcp.example.test/rpc?tok%65n=synthetic-token-3002",
        "https://mcp.example.test/rpc?mode=fast&%61pi_key=synthetic-key-3003",
        "https://mcp.example.test/rpc?%41uth=synthetic-auth-3004",
        "https://mcp.example.test/rpc#%74oken=synthetic-frag-3005",
        "https://mcp.example.test/rpc?%zz=synthetic-badhex-3006",
        "https://mcp.example.test/rpc?tok%=synthetic-dangle-3007",
        "https://mcp.example.test/rpc?%ff%fe=synthetic-badutf8-3008",
    ] {
        let dir = scratch_dir("badurlname");
        let file = write_project(&dir, &http_config(bad));
        let error = project_mcp_servers(&file, &[], &env).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "url refused: {bad}");
        assert_eq!(
            reason_of(&error),
            "server_mcp_url_secret_refused",
            "url refused: {bad}"
        );
        assert_bilingual(&error, "must not contain credentials", "不得包含憑證");
        let rendered = format!("{error:?}");
        assert!(
            !rendered.contains("synthetic-"),
            "refusal carries no secret: {bad}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn h_innocent_encoded_name_survives_load_and_projection() {
    // The decoded-name check must not swallow ordinary encoded endpoint
    // parameters: `ver%73ion` decodes to the innocent `version`, so the
    // URL loads and renders byte-identical (raw form preserved).
    let url = "https://mcp.example.test:8443/rpc?ver%73ion=2&lang=en";
    let dir = scratch_dir("goodurlname");
    let file = write_project(&dir, &http_config(url));
    let servers = project_mcp_servers(&file, &[], &ChildEnvironment::new()).expect("loads");
    assert_eq!(servers.len(), 1);
    let session =
        project_mcp_session_file(&servers, &["alpha__read".to_string()]).expect("renders");
    assert_eq!(session_url(&session, "alpha"), url);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn h_projections_redact_encoded_credential_names() {
    // Directly-constructed records bypass validation, so
    // the projections mask on the decoded name too. The synthetic token
    // below may survive in no output, while innocent parts stay intact.
    const TOKEN: &str = "synthetic-token-3101";
    let url = format!("https://mcp.example.test/rpc?%74oken={TOKEN}&mode=fast");
    let servers = vec![ProjectMcpServer::Http {
        name: "alpha".to_string(),
        url,
        headers: Vec::new(),
        tools: vec!["read".to_string()],
    }];
    let allowed = vec!["alpha__read".to_string()];
    let session = project_mcp_session_file(&servers, &allowed).expect("session renders");
    tree_has_no_secret(&session, TOKEN);
    let env_map = project_mcp_environment_map(&servers).expect("env map renders");
    tree_has_no_secret(&env_map, TOKEN);
    let global = project_mcp_global_file(&servers, &allowed).expect("global renders");
    tree_has_no_secret(&global, TOKEN);
    let toml =
        project_mcp_toml_block(&servers, &allowed, &ChildEnvironment::new()).expect("toml renders");
    assert!(!toml.block.contains(TOKEN), "toml carries no secret");
    let shown = session_url(
        &project_mcp_session_file(&servers, &allowed).expect("session renders"),
        "alpha",
    );
    assert!(shown.contains("mcp.example.test"), "{shown}");
    assert!(shown.contains("mode=fast"), "{shown}");
    assert!(shown.contains("%74oken=***"), "{shown}");
}

#[test]
fn h_innocent_url_survives_load_and_projection() {
    // The credential refusal must not swallow ordinary endpoint URLs: an
    // innocent query passes validation and renders byte-identical.
    let url = "https://mcp.example.test:8443/rpc?version=2&lang=en";
    let dir = scratch_dir("goodurl");
    let file = write_project(&dir, &http_config(url));
    let servers = project_mcp_servers(&file, &[], &ChildEnvironment::new()).expect("loads");
    assert_eq!(servers.len(), 1);
    let session =
        project_mcp_session_file(&servers, &["alpha__read".to_string()]).expect("renders");
    assert_eq!(session_url(&session, "alpha"), url);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn h_projections_redact_credential_urls() {
    // Directly-constructed records bypass validation, so the
    // projections redact on their own. No synthetic secret below may survive
    // in any output, while innocent parts stay intact.
    const TOKEN: &str = "synthetic-token-1001";
    const KEY: &str = "synthetic-key-1002";
    const FRAG: &str = "synthetic-frag-1003";
    const PASS: &str = "synthetic-pw-1004";
    let url = format!(
        "https://operator:{PASS}@mcp.example.test/rpc?token={TOKEN}&mode=fast&api_key={KEY}#access_token={FRAG}"
    );
    let servers = vec![ProjectMcpServer::Http {
        name: "alpha".to_string(),
        url,
        headers: Vec::new(),
        tools: vec!["read".to_string()],
    }];
    let allowed = vec!["alpha__read".to_string()];
    for secret in [TOKEN, KEY, FRAG, PASS, "operator"] {
        let session = project_mcp_session_file(&servers, &allowed).expect("session renders");
        tree_has_no_secret(&session, secret);
        let env_map = project_mcp_environment_map(&servers).expect("env map renders");
        tree_has_no_secret(&env_map, secret);
        let global = project_mcp_global_file(&servers, &allowed).expect("global renders");
        tree_has_no_secret(&global, secret);
    }
    let toml =
        project_mcp_toml_block(&servers, &allowed, &ChildEnvironment::new()).expect("toml renders");
    for secret in [TOKEN, KEY, FRAG, PASS, "operator"] {
        assert!(!toml.block.contains(secret), "toml carries no secret");
    }
    let shown = session_url(
        &project_mcp_session_file(&servers, &allowed).expect("session renders"),
        "alpha",
    );
    assert!(shown.contains("mcp.example.test"), "{shown}");
    assert!(shown.contains("mode=fast"), "{shown}");
    assert!(shown.contains("token=***"), "{shown}");
    assert!(shown.contains("***@"), "{shown}");
}
