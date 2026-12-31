use std::collections::BTreeMap;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation_rules::iso_policy::{
    RoleLimits, SandboxPolicy, WorkAccess, launch_timeout_default_ms, normalize_sandbox,
    role_limits, validate_env_names,
};
use wefton_isolation_rules::launch_plan::{
    client_env_names, client_environment, launch_name, runtime_environment,
};

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    let map = entries.into_iter().map(|(k, v)| (k.to_string(), v));
    JsonValue::Object(map.collect())
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|t| t.to_string()).collect()
}

fn env(pairs: &[(&str, &str)]) -> ChildEnvironment {
    let map = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    map.collect()
}

fn bwrap() -> &'static str {
    "/usr/bin/bwrap"
}

fn sandbox(extra: Vec<(&str, JsonValue)>) -> SandboxPolicy {
    let image = ("image", s("wefton-agent:0.1.0"));
    let mut entries = vec![("executable", s(bwrap())), image, ("network", s("none"))];
    for (key, value) in extra {
        entries.retain(|(k, _)| *k != key);
        entries.push((key, value));
    }
    let policy = normalize_sandbox(&obj(entries)).ok().flatten();
    policy.expect("a valid sandbox")
}

fn limits(sb: Option<&SandboxPolicy>, role: &str, host: u64) -> RoleLimits {
    role_limits(sb, role, host, 2).expect("limits")
}

fn invalid<T>(result: Result<T, WeftonError>, needle: &str) -> bool {
    let Err(e) = result else { return false };
    e.code == ErrorCode::InvalidInput && e.message.contains(needle)
}

fn refusal<T>(result: Result<T, WeftonError>) -> WeftonError {
    result.err().expect("refused")
}

fn names_check(names: &[&str]) -> Result<(), WeftonError> {
    validate_env_names(&owned(names))
}

fn per_turn(l: &RoleLimits) -> [Option<u64>; 5] {
    [
        l.timeout_ms_explicit,
        l.idle_ms,
        l.tool_max_ms,
        l.total_ms,
        l.first_event_ms,
    ]
}

fn names_detail(list: &[&str]) -> Option<JsonValue> {
    Some(JsonValue::Array(list.iter().map(|n| s(n)).collect()))
}

const SMALL_HOST: u64 = 2_147_483_648;
const LARGE_HOST: u64 = 17_179_869_184;

#[test]
fn i8_launch_timeout_default_is_six_hours() {
    assert_eq!(launch_timeout_default_ms(), 21_600_000);
}

#[test]
fn i16_env_names_thirty_two_accepted() {
    let names: Vec<String> = (0..32).map(|n| format!("A{n}")).collect();
    assert!(matches!(validate_env_names(&names), Ok(())));
    assert!(matches!(validate_env_names(&[]), Ok(())));
}

#[test]
fn i16_env_names_thirty_three_rejected() {
    let names: Vec<String> = (0..33).map(|n| format!("A{n}")).collect();
    assert!(invalid(validate_env_names(&names), "at most 32"));
}

#[test]
fn i16_env_name_not_upper_identifier_rejected() {
    for name in ["lowercase_key", "A=B", "1BAD"] {
        assert!(invalid(names_check(&[name]), "upper-case identifier"));
        assert_eq!(
            refusal(names_check(&[name])).details.get("name"),
            Some(&s(name))
        );
    }
}

#[test]
fn i17_env_name_wefton_prefix_rejected() {
    assert!(invalid(names_check(&["WEFTON_TOKEN"]), "WEFTON_"));
    let name = refusal(names_check(&["WEFTON_TOKEN"]))
        .details
        .get("name")
        .cloned();
    assert_eq!(name, Some(s("WEFTON_TOKEN")));
}

#[test]
fn i17_env_name_home_rejected() {
    assert!(invalid(names_check(&["HOME"]), "HOME is set"));
}

#[test]
fn i16_env_names_duplicate_rejected() {
    assert!(invalid(names_check(&["PATH", "PATH"]), "distinct"));
}

#[test]
fn i8_role_limits_table_worker() {
    let l = limits(None, "worker", 1_048_576);
    assert_eq!(l.memory, "2g");
    assert!(l.pids_limit >= 1024);
    assert_eq!((l.timeout_ms, per_turn(&l)), (21_600_000, [None; 5]));
    assert!(matches!(l.work_access, WorkAccess::ReadWrite));
}

#[test]
fn i8_role_limits_table_reviewer() {
    let l = limits(None, "reviewer", 1_048_576);
    assert_eq!(l.memory, "1g");
    let worker = limits(None, "worker", 1_048_576);
    assert_eq!(l.pids_limit, worker.pids_limit);
    #[cfg(target_os = "linux")]
    assert_eq!(l.cpus, worker.cpus);
    assert_eq!((l.timeout_ms, per_turn(&l)), (21_600_000, [None; 5]));
    assert!(matches!(l.work_access, WorkAccess::ReadOnly));
}

#[test]
fn i8_role_limits_unknown_role_rejected() {
    assert!(invalid(
        role_limits(None, "intern", 1_048_576, 2),
        "role must be"
    ));
}

#[test]
fn i8_role_limits_leader_refused() {
    let e = refusal(role_limits(None, "leader", 1_048_576, 2));
    assert_eq!(e.details.get("reason"), Some(&s("leader_identity_only")));
}

fn explicit_sandbox() -> SandboxPolicy {
    let worker = obj(vec![
        ("memory", s("4g")),
        ("timeoutMs", int(120_000)),
        ("pidsLimit", int(16)),
    ]);
    let roles = ("roles", obj(vec![("worker", worker)]));
    sandbox(vec![("memory", s("1500m")), ("cpus", int(3)), roles])
}

#[test]
fn i8_acceptance_explicit_worker_values_win() {
    let l = limits(Some(&explicit_sandbox()), "worker", LARGE_HOST);
    assert_eq!((l.memory.as_str(), l.cpus, l.pids_limit), ("4g", 3.0, 16));
    assert_eq!(
        (l.timeout_ms, l.timeout_ms_explicit),
        (120_000, Some(120_000))
    );
}

#[test]
fn extended_roles_inherit_corresponding_sandbox_overrides() {
    let sb = sandbox(vec![(
        "roles",
        obj(vec![
            ("worker", obj(vec![("memory", s("4g"))])),
            ("reviewer", obj(vec![("memory", s("3g"))])),
        ]),
    )]);
    let researcher = limits(Some(&sb), "researcher", LARGE_HOST);
    let dispatcher = limits(Some(&sb), "dispatcher", LARGE_HOST);
    assert_eq!(researcher.memory, "4g");
    assert_eq!(dispatcher.memory, "3g");
    assert!(matches!(researcher.work_access, WorkAccess::ReadOnly));
    assert!(matches!(dispatcher.work_access, WorkAccess::ReadOnly));
}

#[test]
fn i8_role_limits_reviewer_top_level_and_ro() {
    let l = limits(Some(&explicit_sandbox()), "reviewer", LARGE_HOST);
    assert_eq!((l.memory.as_str(), l.timeout_ms), ("1500m", 21_600_000));
    assert_eq!(l.timeout_ms_explicit, None);
    assert!(matches!(l.work_access, WorkAccess::ReadOnly));
}

#[test]
fn i8_role_limits_per_turn_overrides() {
    let keys = [
        ("idleMs", 2000),
        ("toolMaxMs", 3000),
        ("totalMs", 4000),
        ("firstEventMs", 1500),
    ];
    let worker = obj(keys.iter().map(|(k, v)| (*k, int(*v))).collect());
    let sb = sandbox(vec![("roles", obj(vec![("worker", worker)]))]);
    let w = limits(Some(&sb), "worker", LARGE_HOST);
    let want = [None, Some(2000), Some(3000), Some(4000), Some(1500)];
    assert_eq!(per_turn(&w), want);
    assert_eq!(limits(Some(&sb), "reviewer", LARGE_HOST).idle_ms, None);
}

#[test]
fn i8_role_limits_low_memory_host_reduced_share() {
    let sb = sandbox(vec![]);
    assert_eq!(limits(Some(&sb), "worker", SMALL_HOST).memory, "512m");
    assert_eq!(limits(Some(&sb), "reviewer", SMALL_HOST).memory, "512m");
}

#[test]
fn i8_role_limits_operator_memory_wins_on_small_host() {
    let worker = obj(vec![("memory", s("4g"))]);
    let sb = sandbox(vec![("roles", obj(vec![("worker", worker)]))]);
    assert_eq!(limits(Some(&sb), "worker", SMALL_HOST).memory, "4g");
}

#[test]
fn i8_role_limits_large_host_keeps_table_memory() {
    let sb = sandbox(vec![]);
    assert_eq!(limits(Some(&sb), "worker", LARGE_HOST).memory, "2g");
}

#[test]
fn i8_role_limits_share_below_one_mib_refused() {
    let sb = sandbox(vec![]);
    let message = "host memory share is below 1 MiB";
    assert!(invalid(
        role_limits(Some(&sb), "worker", 1_048_576, 2),
        message
    ));
}

fn name_of(groups: &[&str]) -> Result<String, WeftonError> {
    launch_name(&owned(groups))
}

#[test]
fn i14_launch_name_joins_four_hash_groups() {
    let name = name_of(&["0123abcd", "4567ef01", "89abcdef", "fedcba98"]).expect("name");
    assert_eq!(name, "wefton-agent-0123abcd-4567ef01-89abcdef-fedcba98");
}

#[test]
fn i14_launch_name_wrong_group_count_rejected() {
    for groups in [&["0123abcd"; 3][..], &["0123abcd"; 5][..]] {
        assert!(invalid(name_of(groups), ""));
    }
}

#[test]
fn i14_launch_name_group_not_eight_lower_hex_rejected() {
    for bad in ["0123abc", "0123abcde", "ABCDEF01", "gggggggg"] {
        assert!(invalid(
            name_of(&["0123abcd", bad, "89abcdef", "fedcba98"]),
            ""
        ));
    }
}

#[test]
fn i17_client_env_names_exact_list() {
    let expected = "PATH PATHEXT SystemRoot SystemDrive windir COMSPEC TEMP TMP TMPDIR HOME HOMEDRIVE \
        HOMEPATH USERPROFILE APPDATA LOCALAPPDATA ProgramData ProgramFiles ProgramFiles(x86) \
        XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME CONTAINERS_CONF CONTAINERS_CONF_OVERRIDE \
        CONTAINERS_STORAGE_CONF CONTAINER_HOST CONTAINER_CONNECTION LANG TZ";
    let names = client_env_names();
    assert_eq!(names, expected.split_whitespace().collect::<Vec<_>>());
    assert_eq!(names.len(), 28);
    let secret = |n: &String| {
        ["KEY", "TOKEN", "SECRET"]
            .iter()
            .any(|w| n.to_uppercase().contains(w))
    };
    assert!(!names.iter().any(secret));
}

fn client(parent: &[(&str, &str)], declared: &[&str]) -> Result<ChildEnvironment, WeftonError> {
    client_environment(&env(parent), &owned(declared))
}

#[test]
fn i17_client_environment_allowlisted_plus_declared_only() {
    let windows = ("SystemRoot", "C:\\Windows");
    let keys = [
        ("CLI_API_KEY", "k1"),
        ("WEFTON_TOKEN", "w"),
        ("HOST_API_KEY", "h"),
    ];
    let parent = [&[("PATH", "/bin"), windows][..], &keys[..]].concat();
    let out = client(&parent, &["CLI_API_KEY"]).expect("env");
    assert_eq!(
        out,
        env(&[("CLI_API_KEY", "k1"), ("PATH", "/bin"), windows])
    );
}

#[test]
fn i17_client_environment_copies_only_allowlisted_names() {
    let parent = [
        ("PATH", "C:\\Windows"),
        ("TEMP", "C:\\t"),
        ("RANDOM_THING", "no"),
    ];
    let out = client(&parent, &[]).expect("env");
    assert_eq!(out, env(&[("PATH", "C:\\Windows"), ("TEMP", "C:\\t")]));
}

#[test]
fn i17_client_environment_declared_names_case_insensitive() {
    let out = client(&[("cli_api_key", "v1")], &["CLI_API_KEY"]).expect("env");
    assert_eq!(out, env(&[("CLI_API_KEY", "v1")]));
}

#[test]
fn i17_client_environment_missing_declared_names_only() {
    let parent = [("PATH", "/opt/secret-path-value")];
    assert!(invalid(client(&parent, &["CLI_API_KEY"]), "names only"));
    let e = refusal(client(&parent, &["CLI_API_KEY"]));
    assert_eq!(
        e.details.get("names").cloned(),
        names_detail(&["CLI_API_KEY"])
    );
    assert!(!format!("{e:?}").contains("secret-path-value"));
}

#[test]
fn i17_client_environment_empty_value_counts_as_missing() {
    let e = refusal(client(&[("CLI_API_KEY", "")], &["CLI_API_KEY"]));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert_eq!(
        e.details.get("names").cloned(),
        names_detail(&["CLI_API_KEY"])
    );
}

type Pairs<'a> = &'a [(&'a str, &'a str)];

fn runtime_env(
    from: Pairs,
    extra: Pairs,
    fwd: &[&str],
    parent: Pairs,
) -> Result<ChildEnvironment, WeftonError> {
    let from: BTreeMap<String, String> = env(from);
    runtime_environment(&from, &env(extra), &owned(fwd), &env(parent))
}

#[test]
fn i17_runtime_environment_env_from_maps_parent_value() {
    let from = [("OPENAI_API_KEY", "HOST_KEY")];
    let out = runtime_env(&from, &[], &[], &[("HOST_KEY", "v1")]).expect("env");
    assert_eq!(out, env(&[("OPENAI_API_KEY", "v1")]));
}

#[test]
fn i17_runtime_environment_extra_env_literal_kept() {
    let out = runtime_env(&[], &[("MODE", "fast")], &[], &[]).expect("env");
    assert_eq!(out, env(&[("MODE", "fast")]));
}

#[test]
fn i17_runtime_environment_approved_forward_from_parent() {
    let parent = [("SERVICE_TOKEN", "private-value"), ("HOST_API_KEY", "x")];
    let out = runtime_env(&[], &[], &["SERVICE_TOKEN"], &parent).expect("env");
    assert_eq!(out, env(&[("SERVICE_TOKEN", "private-value")]));
}

#[test]
fn i17_runtime_environment_forward_missing_in_parent_names_only() {
    let forward = refusal(runtime_env(&[], &[], &["SERVICE_TOKEN"], &[]));
    assert_eq!(forward.code, ErrorCode::InvalidInput);
    assert_eq!(
        forward.details.get("names").cloned(),
        names_detail(&["SERVICE_TOKEN"])
    );
    let from = [("OPENAI_API_KEY", "HOST_KEY")];
    let e = refusal(runtime_env(&from, &[], &[], &[("OTHER", "v1")]));
    assert_eq!(
        e.details.get("names").cloned(),
        names_detail(&["OPENAI_API_KEY"])
    );
    assert!(!format!("{e:?}").contains("v1"));
}

#[test]
fn i17_runtime_environment_wefton_forward_refused() {
    let parent = [("WEFTON_TOKEN", "t")];
    assert!(invalid(
        runtime_env(&[], &[], &["WEFTON_TOKEN"], &parent),
        "WEFTON_"
    ));
}

fn upper_names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("N{i}")).collect()
}

fn refs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

#[test]
fn edge_role_limits() {
    assert_eq!(limits(None, "worker", 1).memory, "2g");
    for role in ["", " ", "w\u{f6}rker"] {
        assert!(invalid(
            role_limits(None, role, LARGE_HOST, 2),
            "role must be"
        ));
    }
    let sb = sandbox(vec![]);
    assert_eq!(limits(Some(&sb), "worker", 4_194_304).memory, "1m");
    assert_eq!(limits(Some(&sb), "worker", 8_388_608).memory, "2m");
    assert!(invalid(
        role_limits(Some(&sb), "worker", 0, 2),
        "below 1 MiB"
    ));
    let share = |host, slots| role_limits(Some(&sb), "worker", host, slots).expect("limits");
    assert_eq!(share(LARGE_HOST, 8).memory, "1024m");
    assert_eq!(share(1, 0).memory, "2g");
}

#[test]
fn edge_env_names() {
    assert!(matches!(validate_env_names(&upper_names(31)), Ok(())));
    assert!(matches!(validate_env_names(&[]), Ok(())));
    assert!(matches!(names_check(&["CLI_API_KEY"]), Ok(())));
    for name in ["", " ", "NAM\u{c9}"] {
        assert!(invalid(names_check(&[name]), "upper-case identifier"));
    }
}

#[test]
fn edge_launch_name() {
    assert!(invalid(name_of(&["0123abcd"; 3]), ""));
    let four = name_of(&["0123abcd"; 4]).expect("name");
    assert_eq!(four, "wefton-agent-0123abcd-0123abcd-0123abcd-0123abcd");
    let bad = [
        &[][..],
        &[""; 4][..],
        &["        "; 4][..],
        &["0123abc\u{e9}"; 4][..],
    ];
    for groups in bad {
        assert!(invalid(name_of(groups), "four groups"));
    }
}

#[test]
fn edge_client_environment() {
    assert!(client(&[], &[]).is_ok_and(|e| e.is_empty()));
    let kept = [("PATH", " "), ("Path", "b"), ("TEMP", "\u{e9}t\u{e9}")];
    assert_eq!(client(&kept, &[]).expect("env"), env(&kept));
    let many = upper_names(33);
    let bad = [
        vec![""],
        vec![" "],
        vec!["NAM\u{c9}"],
        vec!["X", "X"],
        vec!["WEFTON_TOKEN"],
        refs(&many),
    ];
    for names in bad {
        assert!(invalid(client(&[], &names), ""));
    }
    let missing = refusal(client(&[], &["MISSING_NAME"]));
    assert_eq!(
        missing.details.get("names").cloned(),
        names_detail(&["MISSING_NAME"])
    );
    for n in [31, 32] {
        let names = upper_names(n);
        let parent: Vec<(&str, &str)> = names.iter().map(|k| (k.as_str(), "v")).collect();
        assert_eq!(client(&parent, &refs(&names)).expect("env").len(), n);
    }
}

#[test]
fn edge_runtime_environment() {
    assert!(runtime_env(&[], &[], &[], &[]).is_ok_and(|e| e.is_empty()));
    let from = [("MODE", "SRC")];
    let clash = runtime_env(&from, &[("MODE", "fast")], &["MODE"], &[("SRC", "slow")]);
    assert_eq!(clash.expect("env"), env(&[("MODE", "fast")]));
    let literal = [("A", " "), ("B", "\u{e9}")];
    assert_eq!(
        runtime_env(&[], &literal, &[], &[]).expect("env"),
        env(&literal)
    );
    let twice = ["TOKEN_A", "TOKEN_A"];
    let folded = runtime_env(&[], &[], &twice, &[("token_a", "v")]).expect("env");
    assert_eq!(folded, env(&[("TOKEN_A", "v")]));
    let src = [("SRC", "v")];
    let parent = [("SRC", "v"), ("OTHER", "x")];
    let only = runtime_env(&[("OUT", "SRC")], &[], &[], &parent).expect("env");
    assert_eq!(only, env(&[("OUT", "v")]));
    let refusals = [
        runtime_env(&[("", "SRC")], &[], &[], &src),
        runtime_env(&[("NAM\u{c9}", "SRC")], &[], &[], &src),
        runtime_env(&[("lower", "SRC")], &[], &[], &src),
        runtime_env(&[], &[("EMPTY", "")], &[], &[]),
        runtime_env(&[], &[("WEFTON_X", "v")], &[], &[]),
        runtime_env(&[], &[], &[""], &[]),
        runtime_env(&[], &[], &[" "], &[]),
        runtime_env(&[], &[], &["TOKEN_A"], &[("TOKEN_A", "")]),
    ];
    for refused in refusals {
        assert!(invalid(refused, ""));
    }
    for n in [31usize, 32, 33] {
        let names = upper_names(n);
        let parent: Vec<(&str, &str)> = names.iter().map(|k| (k.as_str(), "v")).collect();
        assert_eq!(
            runtime_env(&[], &[], &refs(&names), &parent).is_ok(),
            n <= 32
        );
    }
}
