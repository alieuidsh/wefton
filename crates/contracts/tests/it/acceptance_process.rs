use wefton_contracts::child_env::{
    ChildEnvironment, allowlisted_env, base_env_allowlist, base_env_prefixes, child_env,
    validate_child_env,
};
use wefton_foundation::core_error::ErrorCode;

const SECRET: &str = "s3cret-value";

fn env(pairs: &[(&str, &str)]) -> ChildEnvironment {
    let owned = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    owned.collect()
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| n.to_string()).collect()
}

#[test]
fn p1_child_env_strips_wefton_prefix_any_case() {
    let parent = env(&[
        ("PATH", "/bin"),
        ("HOME", "/h"),
        ("WEFTON_A", "1"),
        ("wefton_Token", "2"),
        ("Wefton_X", "3"),
    ]);
    let got = child_env(&parent, &env(&[]));
    assert_eq!(got, Ok(env(&[("PATH", "/bin"), ("HOME", "/h")])));
}

#[test]
fn p1_child_env_keeps_names_not_starting_with_prefix() {
    let parent = env(&[("MY_WEFTON_TOKEN", "1"), ("WEFTONX", "2"), ("PATH", "/bin")]);
    let got = child_env(&parent, &env(&[]));
    assert_eq!(got, Ok(parent));
}

#[test]
fn p1_child_env_extra_overrides_same_named_key() {
    let parent = env(&[("FOO", "a"), ("PATH", "/bin")]);
    let got = child_env(&parent, &env(&[("FOO", "b")]));
    assert_eq!(got, Ok(env(&[("FOO", "b"), ("PATH", "/bin")])));
}

#[test]
fn p1_child_env_extra_override_is_case_exact() {
    let got = child_env(&env(&[("Path", "a")]), &env(&[("PATH", "b")]));
    assert_eq!(got, Ok(env(&[("Path", "a"), ("PATH", "b")])));
}

#[test]
fn p1_child_env_wefton_extra_is_invalid_input() {
    let parent = env(&[("PATH", "/bin")]);
    let err = child_env(&parent, &env(&[("wefton_token", SECRET)])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("WEFTON_"), "message: {}", err.message);
    assert!(!err.message.contains(SECRET), "message echoes the value");
    assert!(
        !format!("{:?}", err.details).contains(SECRET),
        "details echo the value"
    );
}

#[test]
fn p2_base_env_allowlist_is_reference_list() {
    let mut expected = names(&[
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "COMSPEC",
        "windir",
        "TEMP",
        "TMP",
        "TMPDIR",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "LANG",
        "TZ",
        "CI",
    ]);
    assert_eq!(expected.len(), 20);
    expected.sort();
    let mut actual = base_env_allowlist();
    actual.sort();
    assert_eq!(actual, expected);
}

#[test]
fn p2_base_env_prefixes_is_lc() {
    assert_eq!(base_env_prefixes(), names(&["LC_"]));
}

#[test]
fn p2_allowlisted_env_withholds_unlisted_names() {
    let parent = env(&[
        ("PATH", "/bin"),
        ("HOME", "/h"),
        ("LC_ALL", "C"),
        ("WEFTON_TOKEN", "t"),
        ("OPENAI_API_KEY", "k"),
        ("AWS_SECRET_ACCESS_KEY", "s"),
        ("NODE_OPTIONS", "--x"),
        ("npm_config_cache", "/c"),
    ]);
    let got = allowlisted_env(&parent, &env(&[]), &[], &[]);
    let expected = env(&[("PATH", "/bin"), ("HOME", "/h"), ("LC_ALL", "C")]);
    assert_eq!(got, Ok(expected));
}

#[test]
fn p2_allowlisted_env_case_insensitive_keeps_spelling() {
    let parent = env(&[("Path", "x"), ("systemroot", "y"), ("lc_ctype", "z")]);
    let got = allowlisted_env(&parent, &env(&[]), &[], &[]);
    assert_eq!(got, Ok(parent));
}

#[test]
fn p2_allowlisted_env_adds_caller_names_and_prefixes() {
    let parent = env(&[("MY_TOOL", "1"), ("XDG_CONFIG_HOME", "/c"), ("OTHER", "2")]);
    let got = allowlisted_env(&parent, &env(&[]), &names(&["MY_TOOL"]), &names(&["XDG_"]));
    let expected = env(&[("MY_TOOL", "1"), ("XDG_CONFIG_HOME", "/c")]);
    assert_eq!(got, Ok(expected));
}

#[test]
fn p2_allowlisted_env_never_admits_wefton_even_if_allowed() {
    let parent = env(&[("WEFTON_TOKEN", "1"), ("wefton_x", "2"), ("PATH", "/bin")]);
    let allow = names(&["WEFTON_TOKEN"]);
    let got = allowlisted_env(&parent, &env(&[]), &allow, &names(&["WEFTON_"]));
    assert_eq!(got, Ok(env(&[("PATH", "/bin")])));
}

#[test]
fn p2_allowlisted_env_merges_extras_over_parent() {
    let extra = env(&[("PATH", "/b"), ("TOOL_FLAG", "1")]);
    let got = allowlisted_env(&env(&[("PATH", "/a")]), &extra, &[], &[]);
    assert_eq!(got, Ok(extra));
}

#[test]
fn p2_allowlisted_env_wefton_extra_is_invalid_input() {
    let parent = env(&[("PATH", "/bin")]);
    let err = allowlisted_env(&parent, &env(&[("Wefton_X", SECRET)]), &[], &[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("WEFTON_"), "message: {}", err.message);
    assert!(!err.message.contains(SECRET), "message echoes the value");
    assert!(
        !format!("{:?}", err.details).contains(SECRET),
        "details echo the value"
    );
}

#[test]
fn c4_validate_child_env_rejects_wefton_key_without_value() {
    let err = validate_child_env(&env(&[("PATH", "/bin"), ("WEFTON_X", SECRET)])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("WEFTON_"), "message: {}", err.message);
    assert!(!err.message.contains(SECRET), "message echoes the value");
    assert!(
        !format!("{:?}", err.details).contains(SECRET),
        "details echo the value"
    );
}

#[test]
fn c4_validate_child_env_rejects_lowercase_wefton_key() {
    let err = validate_child_env(&env(&[("PATH", "/bin"), ("wefton_x", "v")])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn c4_validate_child_env_accepts_clean_environment() {
    let clean = env(&[("PATH", "/bin"), ("HOME", "/h"), ("MY_WEFTON_TOKEN", "1")]);
    assert_eq!(validate_child_env(&clean), Ok(()));
}
