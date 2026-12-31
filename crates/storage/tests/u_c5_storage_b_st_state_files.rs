use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_storage::st_state_files::{
    ApiRouteContext, RuntimeStateFilesConfig, load_runtime_state_files, parse_json_text,
    read_json_file, state_file_text, state_files_of,
};

const PI_ROUTE_TEXT: &str = "{\n  \"providers\": {\n    \"test-provider\": {\n      \"modelOverrides\": {\n        \"test-model\": {\n          \"contextWindow\": 512000\n        }\n      }\n    }\n  }\n}\n";

type Refusal = (ErrorCode, String, String, String);

macro_rules! obj {
    ($($key:expr => $value:expr),* $(,)?) => {
        JsonValue::Object(BTreeMap::from([$(($key.to_string(), $value)),*]))
    };
}

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn u(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn declared(files: JsonValue) -> JsonValue {
    obj!("spec" => obj!("sandbox" => obj!("state" => obj!("files" => files))))
}

fn one(plugin: &str, name: &str, value: JsonValue) -> RuntimeStateFilesConfig {
    let files = BTreeMap::from([(name.to_string(), value)]);
    BTreeMap::from([(plugin.to_string(), files)])
}

fn empty() -> RuntimeStateFilesConfig {
    BTreeMap::new()
}

fn route(provider: &str, model: &str, context_window: u64) -> ApiRouteContext {
    ApiRouteContext {
        provider: provider.to_string(),
        model: model.to_string(),
        context_window,
    }
}

fn pi_route_value(provider: &str, model: &str, context_window: u64) -> JsonValue {
    obj!("providers" => obj!(provider => obj!("modelOverrides" => obj!(model => obj!("contextWindow" => u(context_window))))))
}

fn render(config: &RuntimeStateFilesConfig, plugin: &str, name: &str) -> String {
    state_file_text(config, plugin, name, None).expect("the declared object renders")
}

fn pi_text(route: ApiRouteContext) -> String {
    state_file_text(&empty(), "api.pi", "models.json", Some(&route)).expect("the route renders")
}

fn seen(result: Result<String, WeftonError>) -> Refusal {
    let err = result.expect_err("a declared file with no object content is refused");
    let detail = |key: &str| match err.details.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => format!("<no {key}>"),
    };
    (
        err.code,
        detail("reason"),
        detail("runtimePluginId"),
        detail("file"),
    )
}

fn forbidden(plugin: &str, file: &str) -> Refusal {
    let reason: String = "state_file_missing".into();
    (ErrorCode::Forbidden, reason, plugin.into(), file.into())
}

fn refuse(config: &RuntimeStateFilesConfig, plugin: &str, name: &str) -> Refusal {
    seen(state_file_text(config, plugin, name, None))
}

fn invalid_empty(result: Result<JsonValue, WeftonError>) -> (ErrorCode, bool) {
    let err = result.expect_err("empty JSON text is refused");
    (err.code, err.message.contains("empty JSON"))
}

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = tempfile::Builder::new()
            .prefix(&format!("wefton-c5-state-files-{tag}-"))
            .tempdir()
            .expect("scratch folder");
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("scratch parent folder");
        }
        std::fs::write(&path, bytes).expect("scratch file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_tree(self.0.path());
    }
}

#[test]
fn f7_state_files_of_declared_names() {
    let manifest = declared(JsonValue::Array(vec![s("models.json")]));
    assert_eq!(state_files_of(&manifest), vec!["models.json".to_string()]);
}

#[test]
fn f7_state_files_of_undeclared_is_empty() {
    assert_eq!(
        state_files_of(&obj!("spec" => obj!())),
        Vec::<String>::new()
    );
    assert_eq!(state_files_of(&JsonValue::Null), Vec::<String>::new());
}

#[test]
fn f7_state_files_of_non_array_is_empty() {
    assert_eq!(
        state_files_of(&declared(s("models.json"))),
        Vec::<String>::new()
    );
}

#[test]
fn f7_state_files_of_keeps_order() {
    let manifest = declared(JsonValue::Array(vec![s("b.json"), s("a.json")]));
    assert_eq!(state_files_of(&manifest), vec!["b.json", "a.json"]);
}

#[test]
fn f7_state_files_of_scalar_manifest_is_empty() {
    let scalars = [
        s(""),
        s("   "),
        u(0),
        JsonValue::Number(JsonNumber::Signed(-1)),
    ];
    for scalar in &scalars {
        assert_eq!(state_files_of(scalar), Vec::<String>::new(), "{scalar:?}");
    }
}

#[test]
fn f7_state_files_of_empty_files_list_is_empty() {
    assert_eq!(
        state_files_of(&declared(JsonValue::Array(vec![]))),
        Vec::<String>::new()
    );
}

#[test]
fn f7_state_files_of_extra_fields_ignored() {
    let state = obj!("files" => JsonValue::Array(vec![s("a.json")]), "volume" => s("/x"));
    let manifest = obj!("extra" => u(1), "spec" => obj!("sandbox" => obj!("state" => state)));
    assert_eq!(state_files_of(&manifest), vec!["a.json"]);
}

#[test]
fn f7_state_files_of_duplicates_kept() {
    let manifest = declared(JsonValue::Array(vec![s("a.json"), s("a.json")]));
    assert_eq!(state_files_of(&manifest), vec!["a.json", "a.json"]);
}

#[test]
fn f7_state_files_of_non_ascii_names_kept() {
    let manifest = declared(JsonValue::Array(vec![s("設定.json")]));
    assert_eq!(state_files_of(&manifest), vec!["設定.json"]);
}

#[test]
fn f7_state_files_of_no_sandbox_is_empty() {
    let manifest = obj!("spec" => obj!("transport" => obj!("driver" => s("structured-cli"))));
    assert_eq!(state_files_of(&manifest), Vec::<String>::new());
}

#[test]
fn f7_state_files_of_skips_non_string_elements() {
    let files = JsonValue::Array(vec![
        JsonValue::Number(JsonNumber::Unsigned(1)),
        s("models.json"),
        JsonValue::Null,
    ]);
    let manifest = declared(files);
    assert_eq!(state_files_of(&manifest), vec!["models.json".to_string()]);
}

#[test]
fn f7_state_file_text_pi_route_substitution() {
    assert_eq!(
        pi_text(route("test-provider", "test-model", 512000)),
        PI_ROUTE_TEXT
    );
}

#[test]
fn f7_state_file_text_route_values_key_the_file() {
    let value = parse_json_text(&pi_text(route("other-provider", "other-model", 64000)));
    assert_eq!(
        value.expect("valid JSON"),
        pi_route_value("other-provider", "other-model", 64000)
    );
}

#[test]
fn f7_state_file_text_pi_without_route_refused() {
    let result = state_file_text(&empty(), "api.pi", "models.json", None);
    assert_eq!(seen(result), forbidden("api.pi", "models.json"));
}

#[test]
fn f7_state_file_text_config_object_pretty() {
    let nested = obj!(
        "k" => u(1),
        "n" => obj!("x" => JsonValue::Array(vec![JsonValue::Bool(true)]))
    );
    assert_eq!(
        render(&one("plug.a", "f.json", nested), "plug.a", "f.json"),
        "{\n  \"k\": 1,\n  \"n\": {\n    \"x\": [\n      true\n    ]\n  }\n}\n"
    );
    assert_eq!(
        render(&one("plug.a", "f.json", obj!()), "plug.a", "f.json"),
        "{}\n"
    );
}

#[test]
fn f7_state_file_text_missing_plugin_refused() {
    assert_eq!(
        refuse(&empty(), "plug.a", "f.json"),
        forbidden("plug.a", "f.json")
    );
}

#[test]
fn f7_state_file_text_missing_name_refused() {
    let config = one("plug.a", "other.json", obj!());
    assert_eq!(
        refuse(&config, "plug.a", "f.json"),
        forbidden("plug.a", "f.json")
    );
}

#[test]
fn f7_state_file_text_array_value_refused() {
    let config = one("plug.a", "f.json", JsonValue::Array(vec![]));
    assert_eq!(
        refuse(&config, "plug.a", "f.json"),
        forbidden("plug.a", "f.json")
    );
}

#[test]
fn f7_state_file_text_null_value_refused() {
    let config = one("plug.a", "f.json", JsonValue::Null);
    assert_eq!(
        refuse(&config, "plug.a", "f.json"),
        forbidden("plug.a", "f.json")
    );
}

#[test]
fn f7_state_file_text_route_only_for_pi_models() {
    let config = one("plug.a", "f.json", obj!("x" => u(1)));
    let chosen = route("test-provider", "test-model", 512000);
    let rendered = state_file_text(&config, "plug.a", "f.json", Some(&chosen));
    assert_eq!(rendered.expect("config renders"), "{\n  \"x\": 1\n}\n");
}

#[test]
fn f7_state_file_text_route_wins_over_config() {
    let config = one("api.pi", "models.json", obj!("x" => u(1)));
    let chosen = route("test-provider", "test-model", 512000);
    let rendered = state_file_text(&config, "api.pi", "models.json", Some(&chosen));
    assert_eq!(rendered.expect("route renders"), PI_ROUTE_TEXT);
}

#[test]
fn f7_state_file_text_empty_key_is_a_key() {
    assert_eq!(
        render(&one("", "", obj!("k" => u(1))), "", ""),
        "{\n  \"k\": 1\n}\n"
    );
}

#[test]
fn f7_state_file_text_unknown_plugin_key_ignored() {
    let config = BTreeMap::from([
        (
            "plug.a".to_string(),
            BTreeMap::from([("f.json".to_string(), obj!("k" => u(1)))]),
        ),
        (
            "plug.b".to_string(),
            BTreeMap::from([("f.json".to_string(), obj!("k" => u(2)))]),
        ),
    ]);
    assert_eq!(render(&config, "plug.a", "f.json"), "{\n  \"k\": 1\n}\n");
}

#[test]
fn f7_state_file_text_plugin_lookup_valid() {
    let config = one("plug.a", "f.json", obj!("k" => u(1)));
    assert_eq!(render(&config, "plug.a", "f.json"), "{\n  \"k\": 1\n}\n");
}

#[test]
fn f7_state_file_text_non_ascii_plugin_id() {
    let config = one("plug.設定", "f.json", obj!("k" => u(1)));
    assert_eq!(render(&config, "plug.設定", "f.json"), "{\n  \"k\": 1\n}\n");
}

#[test]
fn f7_state_file_text_sibling_file_ignored() {
    let files = BTreeMap::from([
        ("f.json".to_string(), obj!("k" => u(1))),
        ("g.json".to_string(), obj!("k" => u(2))),
    ]);
    let config = BTreeMap::from([("plug.a".to_string(), files)]);
    assert_eq!(render(&config, "plug.a", "f.json"), "{\n  \"k\": 1\n}\n");
}

#[test]
fn f7_state_file_text_non_ascii_name() {
    let config = one("plug.a", "設定.json", obj!("k" => u(1)));
    assert_eq!(render(&config, "plug.a", "設定.json"), "{\n  \"k\": 1\n}\n");
}

#[test]
fn f7_state_file_text_name_lookup_valid() {
    let files = BTreeMap::from([
        ("f.json".to_string(), obj!("k" => u(1))),
        ("g.json".to_string(), obj!("k" => u(2))),
    ]);
    let config = BTreeMap::from([("plug.a".to_string(), files)]);
    assert_eq!(render(&config, "plug.a", "g.json"), "{\n  \"k\": 2\n}\n");
}

#[test]
fn f7_state_file_text_non_ascii_kept() {
    let config = one("plug.a", "f.json", obj!("名" => s("值")));
    assert_eq!(
        render(&config, "plug.a", "f.json"),
        "{\n  \"名\": \"值\"\n}\n"
    );
}

#[test]
fn f7_state_file_text_blank_provider_substitutes() {
    for provider in ["", "  "] {
        let rendered = pi_text(route(provider, "test-model", 512000));
        assert!(rendered.ends_with("}\n"), "{rendered:?}");
        let value = parse_json_text(&rendered).expect("valid JSON");
        assert_eq!(value, pi_route_value(provider, "test-model", 512000));
    }
}

#[test]
fn f7_state_file_text_zero_window_uses_config() {
    let config = one("api.pi", "models.json", obj!("x" => u(1)));
    let chosen = route("test-provider", "test-model", 0);
    let rendered = state_file_text(&config, "api.pi", "models.json", Some(&chosen));
    assert_eq!(rendered.expect("config renders"), "{\n  \"x\": 1\n}\n");
}

#[test]
fn f7_state_file_text_route_other_name_refused() {
    let chosen = route("test-provider", "test-model", 512000);
    let rendered = state_file_text(&empty(), "api.pi", "other.json", Some(&chosen));
    assert_eq!(seen(rendered), forbidden("api.pi", "other.json"));
}

#[test]
fn f7_state_file_text_context_window_one_applies() {
    let value = parse_json_text(&pi_text(route("test-provider", "test-model", 1)));
    assert_eq!(
        value.expect("valid JSON"),
        pi_route_value("test-provider", "test-model", 1)
    );
}

#[test]
fn f7_state_file_text_non_ascii_provider() {
    let value = parse_json_text(&pi_text(route("供應商", "模型", 512000)));
    assert_eq!(
        value.expect("valid JSON"),
        pi_route_value("供應商", "模型", 512000)
    );
}

#[test]
fn f7_state_file_text_route_needs_no_config() {
    let rendered = pi_text(route("test-provider", "test-model", 512000));
    assert_eq!(rendered, PI_ROUTE_TEXT);
}

#[test]
fn f7_state_file_text_refusal_table() {
    let no_files = |plugin: &str| BTreeMap::from([(plugin.to_string(), BTreeMap::new())]);
    let cases: [(RuntimeStateFilesConfig, &str, &str); 11] = [
        (no_files("plug.a"), "plug.a", "f.json"),
        (one("  ", "f.json", obj!()), "plug.a", "f.json"),
        (one("plug.a", "f.json", u(0)), "plug.a", "f.json"),
        (
            one(
                "plug.a",
                "f.json",
                JsonValue::Number(JsonNumber::Signed(-1)),
            ),
            "plug.a",
            "f.json",
        ),
        (one("plug.a", "f.json", obj!()), "", "f.json"),
        (one("plug.a", "f.json", obj!()), "  ", "f.json"),
        (one("plug.b", "f.json", obj!()), "plug.a", "f.json"),
        (one("Plug.A", "f.json", obj!()), "plug.a", "f.json"),
        (one("plug.a", "f.json", obj!()), "plug.a", ""),
        (one("plug.a", "f.json", obj!()), "plug.a", "  "),
        (one("plug.a", "f.json", obj!()), "plug.a", "missing.json"),
    ];
    for (config, plugin, name) in cases {
        assert_eq!(
            refuse(&config, plugin, name),
            forbidden(plugin, name),
            "{plugin:?} {name:?}"
        );
    }
}

#[test]
fn f7_load_runtime_state_files_two_level_map() {
    let dir = Scratch::new("two_level_map");
    let path = dir.file("config.json", br#"{"api.pi":{"models.json":{"a":1}}}"#);
    let loaded = load_runtime_state_files(&path).expect("two-level config loads");
    assert_eq!(loaded, one("api.pi", "models.json", obj!("a" => u(1))));
    let empty_path = dir.file("empty.json", b"{}");
    assert_eq!(
        load_runtime_state_files(&empty_path).expect("empty config loads"),
        empty()
    );
}

#[test]
fn f7_load_runtime_state_files_missing_file() {
    let dir = Scratch::new("missing_file");
    let path = dir.path("absent.json");
    let err = load_runtime_state_files(&path).expect_err("a missing file is an IO error");
    let shown = path.display().to_string();
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(err.message.contains(&shown), "message: {}", err.message);
    assert_eq!(err.details.get("path"), Some(&s(&shown)));
}

#[test]
fn f7_load_runtime_state_files_empty_path_io_error() {
    let err = load_runtime_state_files(Path::new("")).expect_err("an empty path is unreadable");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(
        !err.message.contains("empty JSON"),
        "message: {}",
        err.message
    );
}

#[test]
fn f7_load_runtime_state_files_empty_map_file() {
    let dir = Scratch::new("empty_map_file");
    let path = dir.file("config.json", b"{}");
    assert_eq!(
        load_runtime_state_files(&path).expect("empty map loads"),
        empty()
    );
}

#[test]
fn f7_load_runtime_state_files_whitespace_file_rejected() {
    let dir = Scratch::new("whitespace_file");
    let path = dir.file("config.json", b"  \n");
    let err = load_runtime_state_files(&path).expect_err("whitespace-only config is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message.contains("empty JSON"),
        "message: {}",
        err.message
    );
}

#[test]
fn f7_load_runtime_state_files_unknown_plugin_kept() {
    let dir = Scratch::new("unknown_plugin");
    let path = dir.file("config.json", br#"{"plug.unknown":{"f.json":{}}}"#);
    let loaded = load_runtime_state_files(&path).expect("config loads");
    assert_eq!(loaded, one("plug.unknown", "f.json", obj!()));
}

#[test]
fn f7_load_runtime_state_files_wrong_shape_refused() {
    let dir = Scratch::new("wrong_shape");
    let top = dir.file("top.json", b"[]");
    let err = load_runtime_state_files(&top).expect_err("a top-level array is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message.contains(&top.display().to_string()),
        "message: {}",
        err.message
    );
    let plugin = dir.file("plugin.json", br#"{"plug.a":1}"#);
    let err = load_runtime_state_files(&plugin).expect_err("a non-object plugin value is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message.contains(&plugin.display().to_string()),
        "message: {}",
        err.message
    );
}

#[test]
fn f7_load_runtime_state_files_cjk_path_ok() {
    let dir = Scratch::new("cjk_path");
    let path = dir.file(
        "設定 dir/狀態 config.json",
        br#"{"api.pi":{"models.json":{"a":1}}}"#,
    );
    let loaded = load_runtime_state_files(&path).expect("config loads from a CJK path");
    assert_eq!(loaded, one("api.pi", "models.json", obj!("a" => u(1))));
}

#[test]
fn f7_load_runtime_state_files_duplicate_plugin_rejected() {
    let dir = Scratch::new("duplicate_plugin");
    let bytes = br#"{"plug.a":{"f.json":{"v":1}},"plug.a":{"f.json":{"v":2}}}"#;
    let path = dir.file("config.json", bytes);
    let err = load_runtime_state_files(&path).expect_err("duplicate plugin keys are refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f7_load_runtime_state_files_missing_dir_io_error() {
    let dir = Scratch::new("missing_dir");
    let path = dir.path("no such dir/config.json");
    let err = load_runtime_state_files(&path).expect_err("a missing folder is an IO error");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(
        err.message.contains(&path.display().to_string()),
        "message: {}",
        err.message
    );
}

#[test]
fn f8_parse_json_text_with_and_without_bom() {
    let expected = obj!("x" => u(1));
    assert_eq!(
        parse_json_text("\u{FEFF}{\"x\":1}").expect("BOM stripped"),
        expected
    );
    assert_eq!(parse_json_text("{\"x\":1}").expect("no BOM"), expected);
}

#[test]
fn f8_parse_json_text_empty_rejected() {
    assert_eq!(
        invalid_empty(parse_json_text("")),
        (ErrorCode::InvalidInput, true)
    );
}

#[test]
fn f8_parse_json_text_blank_and_bom_only_rejected() {
    assert_eq!(
        invalid_empty(parse_json_text("  \n")),
        (ErrorCode::InvalidInput, true)
    );
    assert_eq!(
        invalid_empty(parse_json_text("\u{FEFF}")),
        (ErrorCode::InvalidInput, true)
    );
}

#[test]
fn f8_parse_json_text_trailing_comma_rejected() {
    let err = parse_json_text("{\"x\":1,}").expect_err("a trailing comma is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f8_parse_json_text_comment_rejected() {
    let err = parse_json_text("{/*c*/\"x\":1}").expect_err("a comment is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f8_parse_json_text_empty_object_and_array() {
    assert_eq!(parse_json_text("{}").expect("empty object"), obj!());
    assert_eq!(
        parse_json_text("[]").expect("empty array"),
        JsonValue::Array(vec![])
    );
}

#[test]
fn f8_parse_json_text_missing_value_rejected() {
    let err = parse_json_text("{\"x\":").expect_err("a missing value is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f8_parse_json_text_unknown_keys_kept() {
    let value = parse_json_text("{\"x\":1,\"y\":\"z\"}");
    assert_eq!(
        value.expect("both keys parse"),
        obj!("x" => u(1), "y" => s("z"))
    );
}

#[test]
fn f8_parse_json_text_zero_is_unsigned_zero() {
    assert_eq!(parse_json_text("0").expect("zero parses"), u(0));
}

#[test]
fn f8_parse_json_text_u64_bound() {
    let below = parse_json_text("18446744073709551614");
    assert_eq!(below.expect("one below the bound"), u(u64::MAX - 1));
    let at = parse_json_text("18446744073709551615");
    assert_eq!(at.expect("at the bound"), u(u64::MAX));
    let above = parse_json_text("18446744073709551616");
    let float = JsonValue::Number(JsonNumber::Float(18446744073709551616.0));
    assert_eq!(above.expect("one above the bound"), float);
}

#[test]
fn f8_parse_json_text_negative_is_signed() {
    let value = parse_json_text("-5");
    assert_eq!(
        value.expect("negative parses"),
        JsonValue::Number(JsonNumber::Signed(-5))
    );
}

#[test]
fn f8_parse_json_text_non_ascii_text() {
    let value = parse_json_text("{\"設定\":\"狀態\"}");
    assert_eq!(value.expect("CJK parses"), obj!("設定" => s("狀態")));
}

#[test]
fn f8_parse_json_text_duplicate_key_rejected() {
    let err = parse_json_text("{\"x\":1,\"x\":2}").expect_err("duplicate keys are refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f8_parse_json_text_deep_arrays_100_levels() {
    let text = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    let value = parse_json_text(&text).expect("100-level nested arrays parse");
    let mut depth = 0usize;
    let mut current = &value;
    while let JsonValue::Array(items) = current {
        depth += 1;
        assert_eq!(items.len(), 1, "each level holds one item");
        current = &items[0];
    }
    assert_eq!(depth, 100);
    assert_eq!(*current, u(1));
}

#[test]
fn f8_parse_json_text_deep_arrays_5000_levels() {
    let text = format!("{}1{}", "[".repeat(5000), "]".repeat(5000));
    let value = parse_json_text(&text).expect("5000-level nested arrays parse");
    let mut depth = 0usize;
    let mut current = &value;
    while let JsonValue::Array(items) = current {
        depth += 1;
        assert_eq!(items.len(), 1, "each level holds one item");
        current = &items[0];
    }
    assert_eq!(depth, 5000);
    assert_eq!(*current, u(1));
}

#[test]
fn f8_read_json_file_empty_file_rejected() {
    let dir = Scratch::new("empty_file");
    let path = dir.file("zero.json", b"");
    assert_eq!(
        invalid_empty(read_json_file(&path)),
        (ErrorCode::InvalidInput, true)
    );
}

#[test]
fn f8_read_json_file_missing_path_names_path() {
    let dir = Scratch::new("missing_path");
    let path = dir.path("absent.json");
    let err = read_json_file(&path).expect_err("a missing file is an IO error");
    let shown = path.display().to_string();
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(err.message.contains(&shown), "message: {}", err.message);
    assert!(
        !err.message.contains("empty JSON"),
        "message: {}",
        err.message
    );
    assert_eq!(err.details.get("path"), Some(&s(&shown)));
}

#[test]
fn f8_read_json_file_with_bom() {
    let dir = Scratch::new("with_bom");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(b"{\"x\":1}");
    let path = dir.file("bom.json", &bytes);
    assert_eq!(
        read_json_file(&path).expect("BOM file parses"),
        obj!("x" => u(1))
    );
}

#[test]
fn f8_read_json_file_cjk_space_path() {
    let dir = Scratch::new("cjk_space_path");
    let path = dir.file("設定 dir/狀態 file.json", br#"{"k":"v"}"#);
    assert_eq!(
        read_json_file(&path).expect("file parses"),
        obj!("k" => s("v"))
    );
}

#[test]
fn f8_read_json_file_empty_path_io_error() {
    let err = read_json_file(Path::new("")).expect_err("an empty path is unreadable");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(
        !err.message.contains("empty JSON"),
        "message: {}",
        err.message
    );
}

#[test]
fn f8_read_json_file_empty_object_and_array() {
    let dir = Scratch::new("empty_containers");
    let object = dir.file("object.json", b"{}");
    let array = dir.file("array.json", b"[]");
    assert_eq!(read_json_file(&object).expect("empty object"), obj!());
    assert_eq!(
        read_json_file(&array).expect("empty array"),
        JsonValue::Array(vec![])
    );
}

#[test]
fn f8_read_json_file_whitespace_rejected() {
    let dir = Scratch::new("whitespace");
    let path = dir.file("blank.json", b"  \n");
    assert_eq!(
        invalid_empty(read_json_file(&path)),
        (ErrorCode::InvalidInput, true)
    );
}

#[test]
fn f8_read_json_file_unknown_keys_kept() {
    let dir = Scratch::new("unknown_keys");
    let path = dir.file("keys.json", br#"{"x":1,"unknown":true}"#);
    let value = read_json_file(&path).expect("file parses");
    assert_eq!(value, obj!("x" => u(1), "unknown" => JsonValue::Bool(true)));
}

#[test]
fn f8_read_json_file_syntax_error_names_path() {
    let dir = Scratch::new("syntax_error");
    let path = dir.file("broken.json", b"{\"x\":");
    let err = read_json_file(&path).expect_err("a syntax error is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("path"),
        Some(&s(&path.display().to_string()))
    );
}

#[test]
fn f8_read_json_file_duplicate_key_rejected() {
    let dir = Scratch::new("duplicate_key");
    let path = dir.file("dup.json", b"{\"x\":1,\"x\":2}");
    let err = read_json_file(&path).expect_err("duplicate keys are refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f8_read_json_file_missing_parent_dir_io_error() {
    let dir = Scratch::new("missing_parent");
    let path = dir.path("no such dir/x.json");
    let err = read_json_file(&path).expect_err("a missing folder is an IO error");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(
        err.message.contains(&path.display().to_string()),
        "message: {}",
        err.message
    );
}
