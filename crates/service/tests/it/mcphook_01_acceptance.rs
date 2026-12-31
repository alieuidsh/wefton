//! ACCEPTANCE:

use std::collections::BTreeMap;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_service::mcp_catalog::{
    ProjectMcpServer, ProjectMcpSupport, TomlProjection, max_project_mcp_bytes, merge_managed_toml,
    project_mcp_environment_map, project_mcp_environment_name, project_mcp_global_file,
    project_mcp_servers, project_mcp_session_file, project_mcp_support, project_mcp_target,
    project_mcp_toml_block, resolve_session_mcp,
};

fn scratch_dir(case: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("mcphook-01-{case}"))
}

fn write_project(dir: &std::path::Path, text: &str) -> std::path::PathBuf {
    let file = dir.join("project-mcp-runtimes.json");
    std::fs::write(&file, text).expect("write fixture config");
    file
}

fn role_env() -> ChildEnvironment {
    BTreeMap::from([
        ("TEST_CREDENTIAL".to_string(), "private-value".to_string()),
        ("OTHER_TOKEN".to_string(), "other-value".to_string()),
    ])
}

fn role_names() -> Vec<String> {
    vec!["TEST_CREDENTIAL".to_string(), "OTHER_TOKEN".to_string()]
}

fn load_servers(
    text: &str,
    names: &[String],
    env: &ChildEnvironment,
) -> Vec<wefton_service::mcp_catalog::ProjectMcpServer> {
    let dir = scratch_dir("load");
    let file = write_project(&dir, text);
    project_mcp_servers(&file, names, env).expect("fixture loads")
}

fn full_allowlist() -> Vec<String> {
    vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__run".to_string(),
    ]
}

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.as_str(),
        _ => panic!("error carries a reason code"),
    }
}

fn assert_bilingual(error: &WeftonError, en: &str, zh: &str) {
    assert!(
        error.message.contains(en),
        "EN text present: {}",
        error.message
    );
    assert!(
        error.message.contains(zh),
        "zh-TW text present: {}",
        error.message
    );
}

fn tree_has_no_secret(value: &JsonValue, secret: &str) {
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
        JsonValue::String(text) => {
            assert!(!text.contains(secret), "no secret value in projection tree")
        }
        JsonValue::Array(items) => {
            for item in items {
                tree_has_no_secret(item, secret);
            }
        }
        JsonValue::Object(fields) => {
            for item in fields.values() {
                tree_has_no_secret(item, secret);
            }
        }
    }
}

fn session_url(value: &JsonValue, server: &str) -> String {
    let JsonValue::Object(root) = value else {
        panic!("session file is an object");
    };
    let Some(JsonValue::Object(table)) = root.get("mcpServers") else {
        panic!("session file has mcpServers");
    };
    let Some(JsonValue::Object(entry)) = table.get(server) else {
        panic!("session file has server entry");
    };
    let Some(JsonValue::String(url)) = entry.get("url") else {
        panic!("server entry has url");
    };
    url.clone()
}

fn http_config(url: &str) -> String {
    format!(r#"{{"mcpServers": {{"alpha": {{"url": "{url}", "tools": ["read"]}}}}}}"#)
}

fn session_tools(value: &JsonValue, server: &str) -> Vec<String> {
    let JsonValue::Object(root) = value else {
        panic!("session file is an object");
    };
    let Some(JsonValue::Object(table)) = root.get("mcpServers") else {
        panic!("session file has mcpServers");
    };
    let Some(JsonValue::Object(entry)) = table.get(server) else {
        panic!("session file has server entry");
    };
    let Some(JsonValue::Array(tools)) = entry.get("tools") else {
        panic!("server entry has tools");
    };
    tools
        .iter()
        .map(|tool| match tool {
            JsonValue::String(name) => name.clone(),
            _ => panic!("tool names are strings"),
        })
        .collect()
}

const TWO_SERVERS: &str = r#"{"mcpServers": {
  "alpha": {"command": "node", "args": ["server.js"], "env": {"TOKEN": "${TEST_CREDENTIAL}"}, "tools": ["write", "read"]},
  "beta": {"command": "python3", "args": ["-m", "svc"], "env": {"KEY": "${OTHER_TOKEN}"}, "tools": ["run"]}
}}"#;

const TWO_SERVERS_SHUFFLED: &str = r#"{"mcpServers": {
  "beta": {"tools": ["run"], "env": {"KEY": "${OTHER_TOKEN}"}, "args": ["-m", "svc"], "command": "python3"},
  "alpha": {"tools": ["write", "read"], "env": {"TOKEN": "${TEST_CREDENTIAL}"}, "args": ["server.js"], "command": "node"}
}}"#;

#[test]
fn a_session_lists_prefixed_tools_deterministic() {
    let env = role_env();
    let first = load_servers(TWO_SERVERS, &role_names(), &env);
    let second = load_servers(TWO_SERVERS_SHUFFLED, &role_names(), &env);
    assert_eq!(first, second, "record order is deterministic");
    let allowed = full_allowlist();
    let session = project_mcp_session_file(&first, &allowed).expect("session renders");
    let rerun = project_mcp_session_file(&first, &allowed).expect("session renders");
    assert_eq!(session, rerun, "projection is deterministic across runs");
    assert_eq!(
        session_tools(&session, "alpha"),
        vec!["alpha__read".to_string(), "alpha__write".to_string()]
    );
    assert_eq!(
        session_tools(&session, "beta"),
        vec!["beta__run".to_string()]
    );
    tree_has_no_secret(&session, "private-value");
    tree_has_no_secret(&session, "other-value");
}

#[test]
fn a_wildcard_tools_render_star() {
    let text = r#"{"mcpServers": {"solo": {"command": "solo-bin", "env": {"TOKEN": "${TEST_CREDENTIAL}"}}}}"#;
    let servers = load_servers(text, &role_names(), &role_env());
    let allowed = vec!["solo__*".to_string()];
    let session = project_mcp_session_file(&servers, &allowed).expect("session renders");
    assert_eq!(session_tools(&session, "solo"), vec!["*".to_string()]);
    let global = project_mcp_global_file(&servers, &allowed).expect("global renders");
    let JsonValue::Object(root) = &global else {
        panic!("global file is an object");
    };
    let Some(JsonValue::Object(table)) = root.get("mcpServers") else {
        panic!("global file has mcpServers");
    };
    let Some(JsonValue::Object(entry)) = table.get("solo") else {
        panic!("global file has server entry");
    };
    assert_eq!(
        entry.get("tools"),
        Some(&JsonValue::Array(vec![JsonValue::String("*".to_string())]))
    );
    tree_has_no_secret(&global, "private-value");
}

#[test]
fn a_disabled_servers_are_skipped() {
    let text = r#"{"mcpServers": {
      "alpha": {"command": "node", "env": {"TOKEN": "${TEST_CREDENTIAL}"}, "tools": ["read"]},
      "old": {"command": "old-bin", "enabled": false}
    }}"#;
    let servers = load_servers(text, &role_names(), &role_env());
    assert_eq!(servers.len(), 1);
    let allowed = vec!["alpha__read".to_string()];
    let session = project_mcp_session_file(&servers, &allowed).expect("session renders");
    assert_eq!(
        session_tools(&session, "alpha"),
        vec!["alpha__read".to_string()]
    );
}

#[test]
fn b_tool_outside_allowlist_is_refused() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let allowed = vec!["alpha__read".to_string(), "alpha__write".to_string()];
    let error = project_mcp_toml_block(&servers, &allowed, &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), "server_mcp_not_allowed");
    assert_bilingual(&error, "is not in the role allowlist", "不在角色允許清單中");
    let wildcard = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__*".to_string(),
    ];
    let error = project_mcp_toml_block(&servers, &wildcard, &role_env()).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_not_allowed");
    let full = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__run".to_string(),
    ];
    let projection =
        project_mcp_toml_block(&servers, &full, &role_env()).expect("allowlist covers");
    assert!(projection.block.contains("[mcp_servers.\"alpha\"]"));
    assert!(projection.block.contains("[mcp_servers.\"beta\"]"));
    assert!(!projection.block.contains("private-value"));
    assert!(!projection.block.contains("other-value"));
}

#[test]
fn b_session_and_global_outside_allowlist_are_refused() {
    // The session and global projections enforce the role
    // allowlist before rendering; a tool outside it is refused in both
    // languages instead of being projected.
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let narrow = vec!["alpha__read".to_string(), "alpha__write".to_string()];
    for projection in [
        project_mcp_session_file(&servers, &narrow),
        project_mcp_global_file(&servers, &narrow),
    ] {
        let error = projection.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason_of(&error), "server_mcp_not_allowed");
        assert_bilingual(&error, "is not in the role allowlist", "不在角色允許清單中");
    }
    let wildcard = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__*".to_string(),
    ];
    let error = project_mcp_session_file(&servers, &wildcard).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_not_allowed");
    let full = full_allowlist();
    project_mcp_session_file(&servers, &full).expect("covered session renders");
    project_mcp_global_file(&servers, &full).expect("covered global renders");
}

#[test]
fn b_env_value_is_refused_before_any_file() {
    for literal in [
        r#"{"mcpServers": {"alpha": {"command": "node", "env": {"TOKEN": "hardcoded-secret"}}}}"#,
        r#"{"mcpServers": {"alpha": {"command": "node", "env": {"TOKEN": "prefix-${TEST_CREDENTIAL}"}}}}"#,
        r#"{"mcpServers": {"alpha": {"command": "node", "env": {"TOKEN": "${lowercase}"}}}}"#,
        r#"{"mcpServers": {"alpha": {"command": "node", "env": {"TOKEN": "A=B"}}}}"#,
    ] {
        let dir = scratch_dir("value");
        let file = write_project(&dir, literal);
        let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&error), "server_mcp_env_must_be_name");
        assert_bilingual(
            &error,
            "must be variable names, not values",
            "必須是變數名稱，而非值",
        );
    }
}

#[test]
fn b_env_not_allowed_and_missing_are_refused() {
    let dir = scratch_dir("allow");
    let file = write_project(&dir, TWO_SERVERS);
    let narrow = vec!["TEST_CREDENTIAL".to_string()];
    let error = project_mcp_servers(&file, &narrow, &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), "server_mcp_env_not_allowed");
    assert_bilingual(&error, "not in the allowlist", "不在允許清單中");
    let mut partial = role_env();
    partial.remove("OTHER_TOKEN");
    let error = project_mcp_servers(&file, &role_names(), &partial).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "server_mcp_env_missing");
    assert_bilingual(&error, "is unavailable", "無法取得");
}

#[test]
fn b_reserved_env_key_is_refused() {
    let text = r#"{"mcpServers": {"alpha": {"command": "node", "env": {"WEFTON_SECRET": "${TEST_CREDENTIAL}"}}}}"#;
    let dir = scratch_dir("reserved");
    let file = write_project(&dir, text);
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_env_reserved");
    assert_bilingual(&error, "is reserved", "保留字");
}

#[test]
fn c_global_and_toml_render_names_only() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let allowed = full_allowlist();
    let global = project_mcp_global_file(&servers, &allowed).expect("global renders");
    tree_has_no_secret(&global, "private-value");
    tree_has_no_secret(&global, "other-value");
    let JsonValue::Object(root) = &global else {
        panic!("global file is an object");
    };
    let Some(JsonValue::Object(table)) = root.get("mcpServers") else {
        panic!("global file has mcpServers");
    };
    let Some(JsonValue::Object(alpha)) = table.get("alpha") else {
        panic!("global file has alpha");
    };
    assert_eq!(
        alpha.get("env"),
        Some(&JsonValue::Object(BTreeMap::from([(
            "TOKEN".to_string(),
            JsonValue::String("${env:TEST_CREDENTIAL}".to_string())
        )])))
    );
    let allowed = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__run".to_string(),
    ];
    let TomlProjection { block, env } =
        project_mcp_toml_block(&servers, &allowed, &role_env()).expect("toml renders");
    assert!(!block.contains("private-value"), "no secret in TOML block");
    assert!(!block.contains("other-value"), "no secret in TOML block");
    assert!(
        block.contains("PROJECT_MCP_"),
        "synthetic names in TOML block"
    );
    let mut seen_value = false;
    for (name, value) in &env {
        assert!(name.starts_with("PROJECT_MCP_"), "synthetic env names only");
        if value == "private-value" || value == "other-value" {
            seen_value = true;
        }
    }
    assert!(seen_value, "projection env carries expanded values");
    assert_eq!(env.len(), 2);
}

#[test]
fn c_environment_map_renders_names_only() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let map = project_mcp_environment_map(&servers).expect("map renders");
    tree_has_no_secret(&map, "private-value");
    tree_has_no_secret(&map, "other-value");
    let JsonValue::Object(table) = &map else {
        panic!("map is an object");
    };
    let Some(JsonValue::Object(alpha)) = table.get("alpha") else {
        panic!("map has alpha");
    };
    assert_eq!(
        alpha.get("environment"),
        Some(&JsonValue::Object(BTreeMap::from([(
            "TOKEN".to_string(),
            JsonValue::String("TEST_CREDENTIAL".to_string())
        )])))
    );
    assert_eq!(
        alpha.get("command"),
        Some(&JsonValue::Array(vec![
            JsonValue::String("node".to_string()),
            JsonValue::String("server.js".to_string())
        ]))
    );
}

#[test]
fn c_merge_keeps_unmanaged_content() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let allowed = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__run".to_string(),
    ];
    let TomlProjection { block, env: _ } =
        project_mcp_toml_block(&servers, &allowed, &role_env()).expect("toml renders");
    let previous = "color = \"blue\"\n[mcp_servers.own]\ncommand = \"own\"\n";
    let merged = merge_managed_toml(previous, &block).expect("merge works");
    let digest = wefton_foundation::sha256_hex(block.as_bytes());
    let expected = format!(
        "{previous}\n# wefton-project-mcp begin {digest}\n{block}# wefton-project-mcp end\n"
    );
    assert_eq!(merged, expected);
    assert!(merged.contains("[mcp_servers.own]"));
    assert!(!merged.contains("private-value"));
    let again = merge_managed_toml(&merged, &block).expect("re-merge works");
    assert_eq!(again, merged, "merge is idempotent");
    let cleared = merge_managed_toml(&merged, "").expect("empty block clears");
    assert_eq!(cleared, previous, "empty block removes the section");
}

#[test]
fn c_merge_rejects_tampered_and_broken_sections() {
    let servers = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let allowed = vec![
        "alpha__read".to_string(),
        "alpha__write".to_string(),
        "beta__run".to_string(),
    ];
    let TomlProjection { block, env: _ } =
        project_mcp_toml_block(&servers, &allowed, &role_env()).expect("toml renders");
    let merged = merge_managed_toml("color = \"blue\"\n", &block).expect("merge works");
    let tampered = merged.replace("command = ", "command = \"x\" # ");
    let error = merge_managed_toml(&tampered, &block).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(reason_of(&error), "server_mcp_managed_modified");
    assert_bilingual(&error, "was modified", "已被修改");
    let doubled = format!("{merged}{merged}");
    let error = merge_managed_toml(&doubled, &block).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_managed_invalid");
    let unterminated = format!(
        "color = \"blue\"\n# wefton-project-mcp begin {} \n",
        "0".repeat(64)
    );
    let error = merge_managed_toml(&unterminated, &block).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_managed_invalid");
    assert_bilingual(&error, "invalid project MCP managed config", "受管設定無效");
}

#[test]
fn d_support_environment_target_lookups() {
    assert_eq!(
        project_mcp_support("github.copilot", None).expect("lookup"),
        Some(ProjectMcpSupport::SessionFile)
    );
    assert_eq!(
        project_mcp_support("openai.codex", None).expect("lookup"),
        Some(ProjectMcpSupport::GlobalToml)
    );
    assert_eq!(
        project_mcp_support("kilo.kilo", None).expect("lookup"),
        Some(ProjectMcpSupport::EnvMap)
    );
    assert_eq!(
        project_mcp_support("pi.pi", None).expect("lookup"),
        Some(ProjectMcpSupport::Extension)
    );
    assert_eq!(
        project_mcp_support("example.unknown", None).expect("lookup"),
        None
    );
    let acp_manifest = JsonValue::Object(BTreeMap::from([(
        "spec".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "transport".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "driver".to_string(),
                JsonValue::String("acp".to_string()),
            )])),
        )])),
    )]));
    assert_eq!(
        project_mcp_support("example.acp", Some(&acp_manifest)).expect("lookup"),
        Some(ProjectMcpSupport::Acp)
    );
    let other_manifest = JsonValue::Object(BTreeMap::from([(
        "spec".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "transport".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "driver".to_string(),
                JsonValue::String("structured-cli".to_string()),
            )])),
        )])),
    )]));
    assert_eq!(
        project_mcp_support("example.unknown", Some(&other_manifest)).expect("lookup"),
        None
    );
    let error = project_mcp_support("", None).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_name_invalid");
    assert_eq!(
        project_mcp_environment_name("kilo.kilo").expect("lookup"),
        Some("KILO_CONFIG_CONTENT".to_string())
    );
    assert_eq!(project_mcp_environment_name("pi.pi").expect("lookup"), None);
    assert_eq!(
        project_mcp_target("openai.codex").expect("lookup"),
        Some("/var/lib/wefton-state/config.toml".to_string())
    );
    assert_eq!(project_mcp_target("pi.pi").expect("lookup"), None);
    assert_eq!(max_project_mcp_bytes().expect("cap"), 1_048_576);
}

#[test]
fn e_missing_file_and_shape_are_refused() {
    let dir = scratch_dir("missing");
    let missing = dir.join("project-mcp-runtimes.json");
    let error = project_mcp_servers(&missing, &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason_of(&error), "server_mcp_config_unreadable");
    assert_bilingual(&error, "could not be read", "無法讀取");
    for (bad, reason) in [
        ("not json", "server_mcp_config_invalid"),
        ("[]", "server_mcp_config_invalid"),
        ("{}", "server_mcp_config_invalid"),
        (r#"{"mcpServers": []}"#, "server_mcp_config_invalid"),
        (
            r#"{"mcpServers": {"Bad Name!": {"command": "x"}}}"#,
            "server_mcp_name_invalid",
        ),
        (
            r#"{"mcpServers": {"a": {"command": 5}}}"#,
            "server_mcp_config_invalid",
        ),
        (
            r#"{"mcpServers": {"a": {"url": "https://example.test", "command": "x"}}}"#,
            "server_mcp_config_invalid",
        ),
        (
            r#"{"mcpServers": {"a": {"command": "x"}, "a": {"command": "y"}}}"#,
            "server_mcp_config_invalid",
        ),
    ] {
        let file = write_project(&dir, bad);
        let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "bad shape: {bad}");
        assert_eq!(reason_of(&error), reason, "bad shape: {bad}");
    }
}

#[test]
fn e_non_regular_config_is_refused_without_reading() {
    // The size cap is enforced before and during the read, and
    // unsuitable file types are refused without opening them (a fifo or
    // device must never be read). A directory exercises the same
    // non-regular branch portably on Linux and Windows.
    let dir = scratch_dir("notafile");
    let error = project_mcp_servers(&dir.join("absent"), &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason_of(&error), "server_mcp_config_unreadable");
    // A directory where the config file should be is not a regular file
    // (same branch as symlinks, fifos and devices, exercised portably).
    let nested = dir.join("nested");
    std::fs::create_dir_all(nested.join("project-mcp-runtimes.json")).expect("fixture dir");
    let error = project_mcp_servers(&nested, &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "server_mcp_config_invalid");
    assert_bilingual(&error, "not a regular file", "不是常規檔案");
}

#[test]
fn e_string_escapes_and_duplicates_are_handled() {
    let text = r#"{"mcpServers": {"esc": {"command": "a\"b\\c\u0041d😀", "args": ["x\\y"], "tools": ["t"]}}}"#;
    let servers = load_servers(text, &role_names(), &role_env());
    assert_eq!(servers.len(), 1);
    let allowed = vec!["esc__t".to_string()];
    let session = project_mcp_session_file(&servers, &allowed).expect("session renders");
    let JsonValue::Object(root) = &session else {
        panic!("session file is an object");
    };
    let Some(JsonValue::Object(table)) = root.get("mcpServers") else {
        panic!("session file has mcpServers");
    };
    let Some(JsonValue::Object(entry)) = table.get("esc") else {
        panic!("session file has esc");
    };
    assert_eq!(
        entry.get("command"),
        Some(&JsonValue::String("a\"b\\cAd😀".to_string()))
    );
    assert_eq!(
        entry.get("args"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            "x\\y".to_string()
        )]))
    );
    let dup = r#"{"mcpServers": {"a": {"command": "x"}, "a": {"command": "y"}}}"#;
    let dir = scratch_dir("dupes");
    let file = write_project(&dir, dup);
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_config_invalid");
}

#[test]
fn e_directory_path_resolves_config_file() {
    let dir = scratch_dir("dirpath");
    write_project(&dir, TWO_SERVERS);
    let servers = project_mcp_servers(&dir, &role_names(), &role_env()).expect("dir loads");
    assert_eq!(servers.len(), 2);
}

#[test]
fn f_directory_limits_from_args() {
    for bad in [
        "/etc/passwd",
        "C:\\\\Windows\\\\a",
        "..",
        "../escape",
        "a/../../b",
    ] {
        let text =
            format!(r#"{{"mcpServers": {{"alpha": {{"command": "node", "args": ["{bad}"]}}}}}}"#);
        let dir = scratch_dir("dirlimit");
        let file = write_project(&dir, &text);
        let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "arg refused: {bad}");
        assert_eq!(reason_of(&error), "server_mcp_dir_not_allowed");
        assert_bilingual(
            &error,
            "must stay inside the project directory",
            "必須位於專案目錄內",
        );
    }
    let text = r#"{"mcpServers": {"alpha": {"command": "node", "args": ["data/dir", "--flag"]}}}"#;
    let servers = load_servers(text, &role_names(), &role_env());
    assert_eq!(servers.len(), 1);
}

#[test]
fn f_caps_at_and_over_each_limit() {
    let max = max_project_mcp_bytes().expect("cap");
    let dir = scratch_dir("caps");
    let base = r#"{"mcpServers": {"alpha": {"command": "node"}}}"#;
    let pad = max - base.len();
    let exact = format!("{base}{}", " ".repeat(pad));
    assert_eq!(exact.len(), max);
    let file = write_project(&dir, &exact);
    project_mcp_servers(&file, &role_names(), &role_env()).expect("exact cap loads");
    let over = format!("{exact} ");
    let file = write_project(&dir, &over);
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "server_mcp_file_too_large");
    assert_bilingual(&error, "is too large", "過大");

    let many: Vec<String> = (0..64)
        .map(|i| format!("\"s{i:02}\": {{\"command\": \"c\"}}"))
        .collect();
    let file = write_project(&dir, &format!("{{\"mcpServers\": {{{}}}}}", many.join(",")));
    let servers = project_mcp_servers(&file, &role_names(), &role_env()).expect("64 loads");
    assert_eq!(servers.len(), 64);
    let too_many: Vec<String> = (0..65)
        .map(|i| format!("\"s{i:02}\": {{\"command\": \"c\"}}"))
        .collect();
    let file = write_project(
        &dir,
        &format!("{{\"mcpServers\": {{{}}}}}", too_many.join(",")),
    );
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "server_mcp_too_many");

    let big_arg = "a".repeat(4096);
    let text =
        format!(r#"{{"mcpServers": {{"alpha": {{"command": "c", "args": ["{big_arg}"]}}}}}}"#);
    let file = write_project(&dir, &text);
    project_mcp_servers(&file, &role_names(), &role_env()).expect("4096-byte arg loads");
    let bigger_arg = "a".repeat(4097);
    let text =
        format!(r#"{{"mcpServers": {{"alpha": {{"command": "c", "args": ["{bigger_arg}"]}}}}}}"#);
    let file = write_project(&dir, &text);
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(reason_of(&error), "server_mcp_arg_too_large");

    let args64: Vec<String> = (0..64).map(|i| format!("\"a{i}\"")).collect();
    let text = format!(
        "{{\"mcpServers\": {{\"alpha\": {{\"command\": \"c\", \"args\": [{}]}}}}}}",
        args64.join(",")
    );
    let file = write_project(&dir, &text);
    project_mcp_servers(&file, &role_names(), &role_env()).expect("64 args load");
    let args65: Vec<String> = (0..65).map(|i| format!("\"a{i}\"")).collect();
    let text = format!(
        "{{\"mcpServers\": {{\"alpha\": {{\"command\": \"c\", \"args\": [{}]}}}}}}",
        args65.join(",")
    );
    let file = write_project(&dir, &text);
    let error = project_mcp_servers(&file, &role_names(), &role_env()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "server_mcp_too_many");
}

#[test]
fn f_projection_over_cap_is_refused() {
    // The prefixed names and arguments alone exceed the projection cap:
    // 64 * (50 * 253 + 36 * 120) bytes. Keep the input file below that cap.
    let server_suffix = "n".repeat(121);
    let tool_suffix = "t".repeat(119);
    let server_names: Vec<_> = (0..64).map(|i| format!("s{i:05}{server_suffix}")).collect();
    let tools: Vec<_> = (0..50).map(|i| format!("t{i:04}{tool_suffix}")).collect();
    let args = vec![format!(r#""{}""#, "a".repeat(120)); 36].join(",");
    let pairs = (0..20)
        .map(|i| format!(r#""K{i:03}":"${{VX}}""#))
        .collect::<Vec<_>>()
        .join(",");
    let quoted = tools
        .iter()
        .map(|tool| format!(r#""{tool}""#))
        .collect::<Vec<_>>()
        .join(",");
    let fields = format!(r#""command":"c","args":[{args}],"env":{{{pairs}}},"tools":[{quoted}]"#);
    let entries: Vec<_> = server_names
        .iter()
        .map(|name| format!(r#""{name}":{{{fields}}}"#))
        .collect();
    let text = format!(r#"{{"mcpServers":{{{}}}}}"#, entries.join(","));
    assert!(text.len() < 1_048_576, "fixture fits the file cap");
    let env = ChildEnvironment::from([("VX".to_string(), "v".to_string())]);
    let names = vec!["VX".to_string()];
    let servers = load_servers(&text, &names, &env);
    assert_eq!(servers.len(), 64);
    for server in &servers {
        let ProjectMcpServer::Local {
            tools, args, env, ..
        } = server
        else {
            panic!("expected a local server");
        };
        assert_eq!((tools.len(), args.len(), env.len()), (50, 36, 20));
    }
    // Cover every configured tool so the allowlist passes and the size cap
    // is what refuses.
    let mut huge = Vec::with_capacity(64 * 50);
    for name in &server_names {
        for tool in &tools {
            huge.push(format!("{name}__{tool}"));
        }
    }
    assert_eq!(huge.len(), 3200);
    let error = project_mcp_session_file(&servers, &huge).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "server_mcp_projection_too_large");
    let error = project_mcp_global_file(&servers, &huge).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), "server_mcp_projection_too_large");
    let small = load_servers(TWO_SERVERS, &role_names(), &role_env());
    let allowed = full_allowlist();
    project_mcp_session_file(&small, &allowed).expect("small projection renders");
}

include!("mcphook_01_acceptance/roles_and_urls.rs");
