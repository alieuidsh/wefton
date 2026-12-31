use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation_rules::iso_policy::{
    SandboxKind, SandboxPolicy, SelinuxLabel, UsernsMode, normalize_sandbox,
};

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn float(f: f64) -> JsonValue {
    JsonValue::Number(JsonNumber::Float(f))
}

fn strs(items: &[&str]) -> JsonValue {
    JsonValue::Array(items.iter().map(|t| s(t)).collect())
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn bwrap() -> &'static str {
    "/usr/bin/bwrap"
}

fn minimal() -> BTreeMap<String, JsonValue> {
    let mut map = BTreeMap::new();
    map.insert("executable".to_string(), s(bwrap()));
    map.insert("image".to_string(), s("wefton-agent:0.1.0"));
    map.insert("network".to_string(), s("none"));
    map
}

fn with(key: &str, value: JsonValue) -> JsonValue {
    let mut map = minimal();
    map.insert(key.to_string(), value);
    JsonValue::Object(map)
}

fn without(key: &str) -> JsonValue {
    let mut map = minimal();
    map.remove(key);
    JsonValue::Object(map)
}

fn ok(input: &JsonValue) -> SandboxPolicy {
    normalize_sandbox(input)
        .ok()
        .flatten()
        .expect("a valid sandbox")
}

fn err(input: &JsonValue) -> WeftonError {
    match normalize_sandbox(input) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    }
}

fn refused(input: &JsonValue, needle: &str) -> (ErrorCode, bool) {
    let e = err(input);
    (e.code, e.message.contains(needle))
}

fn reason(input: &JsonValue) -> (ErrorCode, Option<JsonValue>) {
    let e = err(input);
    (e.code, e.details.get("reason").cloned())
}

const INVALID: (ErrorCode, bool) = (ErrorCode::InvalidInput, true);

fn setup(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    with("project_setup", obj(entries))
}

fn roles_worker(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    with("roles", obj(vec![("worker", obj(entries))]))
}

fn mount(name: &str, host: &str) -> JsonValue {
    obj(vec![("name", s(name)), ("host", s(host))])
}

fn mounts(list: Vec<JsonValue>) -> JsonValue {
    with("data_mounts", JsonValue::Array(list))
}

fn data_reason() -> (ErrorCode, Option<JsonValue>) {
    (ErrorCode::InvalidInput, Some(s("data_mount_invalid")))
}

#[test]
fn i16_normalize_null_returns_none() {
    assert!(matches!(normalize_sandbox(&JsonValue::Null), Ok(None)));
}

#[test]
fn i16_normalize_non_object_is_invalid() {
    assert_eq!(refused(&s("podman"), "must be an object"), INVALID);
}

#[test]
fn i16_normalize_minimal_has_no_egress() {
    let p = ok(&JsonValue::Object(minimal()));
    assert!(matches!(p.kind, SandboxKind::Container));
    assert_eq!(p.runtime, "bubblewrap");
    assert!(matches!(p.network, NetworkMode::None));
    assert_eq!((p.memory, p.cpus, p.pids_limit), (None, None, None));
    assert!(p.userns.is_none() && p.selinux_label.is_none() && p.egress.is_none());
    let full = ok(&with("network", s("full")));
    assert!(matches!(full.network, NetworkMode::Full));
    assert!(full.egress.is_none());
}

#[test]
fn i16_executable_relative_rejected() {
    for input in [
        with("executable", s("podman")),
        with("executable", s("podman.exe")),
        without("executable"),
    ] {
        assert_eq!(refused(&input, "absolute path"), INVALID);
    }
}

#[test]
fn i16_executable_batch_shim_rejected() {
    for suffix in [".cmd", ".BAT"] {
        let input = with("executable", s(&format!("{}{suffix}", bwrap())));
        assert_eq!(refused(&input, "batch shim"), INVALID);
    }
}

#[test]
fn i16_image_latest_tag_rejected() {
    assert_eq!(
        refused(&with("image", s("wefton-agent:latest")), "latest"),
        INVALID
    );
}

#[test]
fn i16_image_untagged_rejected() {
    for image in ["wefton-agent", "localhost:5000/wefton-agent"] {
        assert_eq!(refused(&with("image", s(image)), "explicit tag"), INVALID);
    }
}

#[test]
fn i16_image_malformed_tag_or_digest_rejected() {
    assert_eq!(
        refused(&with("image", s("wefton-agent:")), "tag is not valid"),
        INVALID
    );
    assert_eq!(
        refused(&with("image", s("wefton-agent@sha256:xyz")), "digest"),
        INVALID
    );
}

#[test]
fn i16_image_digest_and_registry_port_accepted() {
    let digest = format!("wefton-agent@sha256:{}", "a".repeat(64));
    for image in [digest.as_str(), "localhost:5000/wefton-agent:0.1.0"] {
        assert_eq!(ok(&with("image", s(image))).image, image);
    }
}

#[test]
fn i16_network_unknown_mode_rejected() {
    for input in [with("network", s("host")), without("network")] {
        assert_eq!(refused(&input, "full, none or allowlist"), INVALID);
    }
}

#[test]
fn i16_memory_format_rejected() {
    for memory in ["2gb", "lots"] {
        assert_eq!(refused(&with("memory", s(memory)), "memory"), INVALID);
    }
}

#[test]
fn i16_limit_null_rejected() {
    assert_eq!(
        refused(&with("memory", JsonValue::Null), "must not be null"),
        INVALID
    );
}

#[test]
fn i16_pids_limit_out_of_range_rejected() {
    for pids in [int(15), int(8193), float(20.5)] {
        assert_eq!(refused(&with("pidsLimit", pids), "pidsLimit"), INVALID);
    }
}

#[test]
fn i16_cpus_out_of_range_rejected() {
    for cpus in [float(0.05), int(65)] {
        assert_eq!(refused(&with("cpus", cpus), "cpus"), INVALID);
    }
}

#[test]
fn i16_limit_boundaries_accepted() {
    for (pids, cpus, want) in [(16, float(0.1), 0.1), (8192, int(64), 64.0)] {
        let mut map = minimal();
        map.insert("pidsLimit".to_string(), int(pids));
        map.insert("cpus".to_string(), cpus);
        let p = ok(&JsonValue::Object(map));
        assert_eq!((p.pids_limit, p.cpus), (Some(pids as u64), Some(want)));
    }
}

#[test]
fn i16_unknown_top_level_key_rejected() {
    assert_eq!(
        refused(&with("user", s("1000:1000")), "unknown key user"),
        INVALID
    );
}

#[test]
fn i16_runtime_or_kind_other_value_rejected() {
    assert_eq!(
        refused(&with("runtime", s("docker")), "runtime must be bubblewrap"),
        INVALID
    );
    assert_eq!(
        refused(&with("kind", s("vm")), "kind must be \"container\""),
        INVALID
    );
}

#[test]
fn i8_roles_unknown_role_rejected() {
    let intern = with("roles", obj(vec![("intern", obj(vec![("cpus", int(1))]))]));
    let leader = with(
        "roles",
        obj(vec![("leader", obj(vec![("memory", s("1g"))]))]),
    );
    for input in [intern, leader] {
        assert_eq!(refused(&input, "unknown role"), INVALID);
    }
}

#[test]
fn i8_role_work_access_not_configurable() {
    assert_eq!(
        refused(&roles_worker(vec![("workAccess", s("rw"))]), "unknown key"),
        INVALID
    );
}

#[test]
fn i8_role_timeout_below_minimum_rejected() {
    assert_eq!(
        refused(&roles_worker(vec![("timeoutMs", int(1000))]), "timeoutMs"),
        INVALID
    );
}

#[test]
fn i8_role_timeout_bounds_one_to_sixty_minutes() {
    for ms in [60_000, 3_600_000] {
        let p = ok(&roles_worker(vec![("timeoutMs", int(ms))]));
        assert_eq!(p.roles["worker"].timeout_ms, Some(ms as u64));
    }
    assert_eq!(
        refused(
            &roles_worker(vec![("timeoutMs", int(3_600_001))]),
            "timeoutMs"
        ),
        INVALID
    );
}

#[test]
fn i8_per_turn_override_below_minimum_rejected() {
    for key in ["idleMs", "firstEventMs"] {
        assert_eq!(refused(&roles_worker(vec![(key, int(999))]), key), INVALID);
    }
}

#[test]
fn i8_per_turn_override_above_maximum_rejected() {
    let over = roles_worker(vec![("toolMaxMs", int(86_400_001))]);
    assert_eq!(refused(&over, "toolMaxMs"), INVALID);
    let p = ok(&roles_worker(vec![("toolMaxMs", int(86_400_000))]));
    assert_eq!(p.roles["worker"].tool_max_ms, Some(86_400_000));
}

#[test]
fn i13_userns_keep_id_and_null_accepted() {
    assert!(matches!(
        ok(&with("userns", s("keep-id"))).userns,
        Some(UsernsMode::KeepId)
    ));
    assert!(ok(&with("userns", JsonValue::Null)).userns.is_none());
}

#[test]
fn i13_userns_other_value_rejected() {
    let host = with("userns", s("host"));
    assert_eq!(refused(&host, "userns must be null or keep-id"), INVALID);
    for value in [s("keep-id:uid=1000"), JsonValue::Bool(true)] {
        assert_eq!(refused(&with("userns", value), "userns"), INVALID);
    }
}

#[test]
fn i13_selinux_label_z_and_upper_z_accepted() {
    let label = |v: JsonValue| ok(&with("selinuxLabel", v)).selinux_label;
    assert!(matches!(label(s("z")), Some(SelinuxLabel::LowerZ)));
    assert!(matches!(label(s("Z")), Some(SelinuxLabel::UpperZ)));
    assert!(label(JsonValue::Null).is_none());
}

#[test]
fn i13_selinux_label_other_value_rejected() {
    let x = with("selinuxLabel", s("x"));
    assert_eq!(refused(&x, "selinuxLabel must be null, z or Z"), INVALID);
    for value in ["shared", "z,ro"] {
        assert_eq!(
            refused(&with("selinuxLabel", s(value)), "selinuxLabel"),
            INVALID
        );
    }
}

#[test]
fn i16_project_setup_requirements_kept_env_dir_default() {
    let reqs = strs(&["requirements.txt", "dev/requirements.txt"]);
    let input = setup(vec![
        ("python_requirements", reqs),
        ("commands", strs(&["pip install -e ."])),
    ]);
    let p = ok(&input).project_setup.expect("project_setup");
    assert_eq!(
        p.python_requirements,
        ["requirements.txt", "dev/requirements.txt"]
    );
    assert_eq!(p.env_dir, "/opt/project-env");
}

#[test]
fn i16_project_setup_unsafe_path_rejected() {
    let up = setup(vec![("python_requirements", strs(&["../secret.txt"]))]);
    assert_eq!(err(&up).code, ErrorCode::InvalidInput);
    assert_eq!(
        err(&setup(vec![("env_dir", s("relative"))])).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn i16_project_setup_python_packages_kept() {
    let packages = ["jsonschema==4.26.0", "foo[bar]>=1, <2"];
    let p = ok(&setup(vec![("python_packages", strs(&packages))]));
    assert_eq!(
        p.project_setup.expect("project_setup").python_packages,
        packages
    );
}

#[test]
fn i16_project_setup_python_package_rejected() {
    let long = "a".repeat(201);
    let bad = [
        "--index-url=https://x",
        "foo @ https://x",
        "foo @ ../x",
        "foo;bar",
        "foo bar",
        "",
    ];
    for entry in bad.iter().copied().chain([long.as_str()]) {
        let e = err(&setup(vec![("python_packages", strs(&[entry]))]));
        assert_eq!(
            e.details.get("reason"),
            Some(&s("project_env_package_invalid"))
        );
        assert!(
            entry.len() > 200 || e.message.contains(&format!("\"{entry}\"")),
            "{}",
            e.message
        );
    }
    let many: Vec<String> = (0..65).map(|n| format!("pkg{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let e = err(&setup(vec![("python_packages", strs(&many))]));
    assert_eq!(
        e.details.get("reason"),
        Some(&s("project_env_package_invalid"))
    );
}

#[test]
fn i16_project_setup_python_version_range_accepted() {
    for version in [
        "3.8", "3.9", "3.10", "3.11", "3.12", "3.13.7", "3.14", "3.15.1",
    ] {
        let p = ok(&setup(vec![("python", s(version))]));
        assert_eq!(
            p.project_setup.expect("project_setup").python.as_deref(),
            Some(version)
        );
    }
}

#[test]
fn i16_project_setup_python_version_outside_range_rejected() {
    for version in ["3.7", "3.16", "2.8", "4.8", "3", "3.12; rm", "latest"] {
        let input = setup(vec![("python", s(version))]);
        assert_eq!(refused(&input, "sandbox.project_setup.python"), INVALID);
    }
}

#[test]
fn i16_project_setup_by_runtime_defaults_and_unknown_key() {
    let entry = |extra: Vec<(&str, JsonValue)>| {
        let mut all = vec![("python_packages", strs(&["small"]))];
        all.extend(extra);
        setup(vec![("by_runtime", obj(vec![("runtime.a", obj(all))]))])
    };
    let p = ok(&entry(vec![])).project_setup.expect("project_setup");
    let by = &p.by_runtime.expect("by_runtime")["runtime.a"];
    assert_eq!((by.python_requirements.len(), by.commands.len()), (0, 0));
    assert_eq!(by.python_packages, ["small"]);
    assert_eq!(
        err(&entry(vec![("python", s("3.12"))])).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn i11_data_mounts_more_than_eight_rejected() {
    let nine = (0..9)
        .map(|n| mount(&format!("m{n}"), &format!("/data/{n}")))
        .collect();
    assert_eq!(reason(&mounts(nine)), data_reason());
}

#[test]
fn i11_data_mount_name_pattern_rejected() {
    for name in ["Bad", "../x"] {
        assert_eq!(
            reason(&mounts(vec![mount(name, "/data/raw")])),
            data_reason()
        );
    }
}

#[test]
fn i11_data_mount_duplicate_name_rejected() {
    assert_eq!(
        reason(&mounts(vec![mount("raw", "/x"), mount("raw", "/y")])),
        data_reason()
    );
}

#[test]
fn i11_data_mount_relative_host_rejected() {
    assert_eq!(
        err(&mounts(vec![mount("x", "relative")])).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn i11_data_mount_agents_selector_rejected() {
    for agents in [strs(&[]), strs(&["a/b"])] {
        let entry = obj(vec![
            ("name", s("raw")),
            ("host", s("/data/raw")),
            ("agents", agents),
        ]);
        assert_eq!(reason(&mounts(vec![entry])), data_reason());
    }
}

#[test]
fn i11_data_mount_drive_path_follows_platform() {
    let input = mounts(vec![mount("raw", "D:\\data\\raw")]);
    if cfg!(windows) {
        assert_eq!(ok(&input).data_mounts[0].host, "D:/data/raw");
    } else {
        assert_eq!(refused(&input, "drive-letter"), INVALID);
    }
}

#[test]
fn i16_state_dirs_accepted() {
    let dirs = obj(vec![("openai.codex", s("/srv/AgentData-data/codex-login"))]);
    let p = ok(&with("state_dirs", dirs));
    assert_eq!(
        p.state_dirs["openai.codex"],
        "/srv/AgentData-data/codex-login"
    );
}

#[test]
fn i16_state_dirs_not_object_or_bad_key_rejected() {
    let text = with("state_dirs", s("/srv/x"));
    assert_eq!(refused(&text, "state_dirs must be an object"), INVALID);
    let bad_key = with("state_dirs", obj(vec![("bad key!", s("/srv/x"))]));
    assert_eq!(refused(&bad_key, "runtime plugin ids"), INVALID);
}

#[test]
fn i16_host_path_spelling_rejected() {
    let cases = [
        ("relative/path", "absolute host path"),
        ("/x/.git", ".git"),
        ("/x/secret.key", "protected host file"),
        ("/x,y", "commas"),
    ];
    for (path, needle) in cases {
        let input = with("state_dirs", obj(vec![("openai.codex", s(path))]));
        assert_eq!(refused(&input, needle), INVALID);
    }
}

#[test]
fn i9_worktree_roots_accepted() {
    assert_eq!(
        ok(&with("worktree_roots", strs(&["/srv/trees"]))).worktree_roots,
        ["/srv/trees"]
    );
    assert!(ok(&JsonValue::Object(minimal())).worktree_roots.is_empty());
}

#[test]
fn i9_worktree_roots_unsafe_rejected() {
    let seventeen: Vec<String> = (0..17).map(|n| format!("/srv/t{n}")).collect();
    let seventeen: Vec<&str> = seventeen.iter().map(String::as_str).collect();
    let cases = [
        strs(&["relative/dir"]),
        strs(&["/"]),
        strs(&["D:/"]),
        s("/srv/trees"),
        strs(&["/srv/../etc"]),
        strs(&seventeen),
    ];
    for roots in cases {
        assert_eq!(
            err(&with("worktree_roots", roots)).code,
            ErrorCode::InvalidInput
        );
    }
}

fn accepted(input: &JsonValue) -> bool {
    matches!(normalize_sandbox(input), Ok(Some(_)))
}

#[test]
fn edge_sandbox_inputs() {
    for input in [s(""), s(" "), int(0), int(-1)] {
        assert_eq!(refused(&input, "must be an object"), INVALID);
    }
    assert_eq!(
        refused(
            &with("image", s("wefton-agent:\u{7248}")),
            "tag is not valid"
        ),
        INVALID
    );
}

#[test]
fn edge_sandbox_bounds() {
    let w = |k: &str, v: i64| roles_worker(vec![(k, int(v))]);
    let data = |n: usize| {
        mounts(
            (0..n)
                .map(|i| mount(&format!("m{i}"), &format!("/d/{i}")))
                .collect(),
        )
    };
    let roots = |n: usize| {
        with(
            "worktree_roots",
            JsonValue::Array((0..n).map(|i| s(&format!("/t/{i}"))).collect()),
        )
    };
    let accepted_inputs = [
        with("pidsLimit", int(4095)),
        with("cpus", float(63.9)),
        with("cpus", int(64)),
        w("timeoutMs", 60_000),
        w("timeoutMs", 60_001),
        w("timeoutMs", 3_599_999),
        w("idleMs", 1000),
        w("idleMs", 1001),
        w("toolMaxMs", 86_399_999),
        w("toolMaxMs", 86_400_000),
        setup(vec![("python", s("3.14"))]),
        setup(vec![("python", s("3.15"))]),
        data(7),
        data(8),
        roots(15),
        roots(16),
    ];
    for input in accepted_inputs {
        assert!(accepted(&input));
    }
    assert_eq!(refused(&w("timeoutMs", 3_600_001), "timeoutMs"), INVALID);
}

#[test]
fn bubblewrap_backend_round_trips_and_conflicting_backend_is_rejected() {
    let mut input = minimal();
    input.insert("backend".into(), s("bubblewrap"));
    input.insert("runtime".into(), s("bubblewrap"));
    assert_eq!(ok(&JsonValue::Object(input.clone())).runtime, "bubblewrap");
    input.insert("runtime".into(), s("podman"));
    assert!(normalize_sandbox(&JsonValue::Object(input)).is_err());
    assert_eq!(ok(&JsonValue::Object(minimal())).runtime, "bubblewrap");
}

#[test]
fn i16_gpus_empty_array_ignored_non_empty_refused() {
    assert!(accepted(&JsonValue::Object(minimal())));
    assert!(accepted(&with("gpus", JsonValue::Array(Vec::new()))));
    let one = with(
        "gpus",
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::new())]),
    );
    assert_eq!(
        refused(&one, "not supported in this release"),
        (ErrorCode::Unsupported, true)
    );
    assert_eq!(
        reason(&one),
        (
            ErrorCode::Unsupported,
            Some(s("sandbox_gpus_not_in_first_release"))
        )
    );
}

#[test]
fn i16_gpus_refusal_is_bilingual() {
    let one = with(
        "gpus",
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::new())]),
    );
    let error = err(&one);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("not supported in this release"),
        "EN text missing: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&s("sandbox_gpus_not_in_first_release"))
    );
    assert_eq!(
        error.details.get("message_zh_tw"),
        Some(&s("此版本不支援圖形處理器"))
    );
}
