//! ACCEPTANCE:
use wefton_transports::acp_manifest::{ManifestSource, parse_manifest, parse_manifests};

fn base() -> serde_json::Value {
    serde_json::json!({"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"^v?(\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited","extra_write":["{state_dir}/cache"],"network":{"kind":"default"},"nested_sandbox":"kept"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null})
}
fn parse(
    v: serde_json::Value,
) -> Result<
    wefton_transports::acp_manifest::AcpManifest,
    wefton_transports::acp_manifest::ManifestError,
> {
    parse_manifest(&serde_json::to_string(&v).unwrap(), ManifestSource::DataDir)
}
#[test]
fn valid_community_manifest_loads() {
    assert!(parse(base()).is_ok());
}
#[test]
fn rejects_bad_login_dirs() {
    for (dir, reason) in [
        ("~", "login_dir_not_canonical"),
        ("~/..", "login_dir_not_canonical"),
        ("~/.ssh", "community_login_reserved"),
        ("/etc/x", "login_dir_not_canonical"),
        ("~/.demo/../.ssh", "login_dir_not_canonical"),
    ] {
        let mut v = base();
        v["login"]["linux"]["dir"] = dir.into();
        let e = parse(v).unwrap_err();
        assert_eq!(e.reason, reason, "dir={dir}");
        assert_eq!(e.field, "login.linux.dir");
    }
}
#[test]
fn rejects_bad_isolation() {
    let mut v = base();
    v["isolation"]["extra_write"] = serde_json::json!(["/tmp/x"]);
    assert_eq!(parse(v).unwrap_err().reason, "extra_write_outside_state");
    let mut v = base();
    v["isolation"]["network"] = serde_json::json!({"kind":"allowlist","hosts":["bad host!"]});
    assert_eq!(parse(v).unwrap_err().reason, "bad_network_host");
    let mut v = base();
    v["isolation"]["network"] = serde_json::json!({"kind":"open"});
    assert_eq!(parse(v).unwrap_err().reason, "bad_network_kind");
    let mut v = base();
    v["isolation"]["nested_sandbox"] = "on".into();
    assert_eq!(parse(v).unwrap_err().reason, "bad_nested_sandbox");
}
#[test]
fn rejects_login_dir_dot_alias_and_state_dir_sibling() {
    let mut v = base();
    v["login"]["linux"]["dir"] = "~/./.codex".into();
    v["login"]["windows"]["dir"] = "~/./.codex".into();
    assert_eq!(parse(v).unwrap_err().reason, "login_dir_not_canonical");
    // `{state_dir}-other` is a sibling of the state dir, not inside it.
    let mut v = base();
    v["isolation"]["extra_write"] = serde_json::json!(["{state_dir}-other"]);
    assert_eq!(parse(v).unwrap_err().reason, "extra_write_outside_state");
    let mut v = base();
    v["isolation"]["extra_write"] = serde_json::json!(["{state_dir}"]);
    assert!(parse(v).is_ok());
}

#[test]
fn community_hands_on_host_rejected() {
    let mut v = base();
    v["login"]["linux"] = serde_json::json!({"mode":"hands_on_host"});
    assert_eq!(parse(v).unwrap_err().reason, "community_hands_on_host");
}
#[test]
fn permissions_key_rejected() {
    let mut v = base();
    v["permissions"] = serde_json::json!({});
    assert_eq!(parse(v).unwrap_err().reason, "unknown_field");
}
#[test]
fn overlapping_login_dirs_rejected() {
    let a = base();
    let mut b = base();
    b["id"] = "unverified.other".into();
    b["legacy_ids"] = serde_json::json!(["other"]);
    b["agent_names"] = serde_json::json!(["other-acp"]);
    b["login"]["linux"]["dir"] = "~/.demo/sub".into();
    b["login"]["windows"]["dir"] = "~/.demo/sub".into();
    let text = serde_json::to_string(&serde_json::json!([a, b])).unwrap();
    assert_eq!(
        parse_manifests(&text, ManifestSource::DataDir)
            .unwrap_err()
            .reason,
        "login_dir_overlap"
    );
}

#[test]
fn alias_overlap_reserved_parent_and_string_in_place() {
    // A child overlaps the admitted directory.
    let a = base();
    let mut b = base();
    b["id"] = "unverified.other".into();
    b["legacy_ids"] = serde_json::json!(["other"]);
    b["agent_names"] = serde_json::json!(["other-acp"]);
    b["login"]["linux"]["dir"] = "~/.demo/sub".into();
    b["login"]["windows"]["dir"] = "~/.demo/sub".into();
    let text = serde_json::to_string(&serde_json::json!([a, b])).unwrap();
    assert_eq!(
        parse_manifests(&text, ManifestSource::DataDir)
            .unwrap_err()
            .reason,
        "login_dir_overlap"
    );
    // Parent of a reserved dir exposes the reserved child.
    let mut v = base();
    v["login"]["linux"]["dir"] = "~/.config".into();
    v["login"]["windows"]["dir"] = "~/.config".into();
    assert_eq!(parse(v).unwrap_err().reason, "community_login_reserved");
    // String-form community in_place carries no dir and must refuse.
    let mut v = base();
    v["login"]["linux"] = serde_json::json!("in_place");
    v["login"]["windows"] = serde_json::json!("in_place");
    assert_eq!(parse(v).unwrap_err().reason, "missing_field");
}

#[test]
fn manifest_login_dirs_expand_into_mask_inputs() {
    let dirs = wefton_transports::acp_manifest::expanded_manifest_login_dirs(
        &wefton_transports::acp_manifest::embedded_manifests(),
        &["/home/tester".to_string()],
    );
    // Embedded manifests use legacy string login form (no dirs) plus any
    // object-form dirs must expand under every home and never shrink masks.
    assert!(dirs.iter().all(|d| d.starts_with("/home/tester/")));
    let mut v = base();
    let m = parse(v.clone()).unwrap();
    let dirs = wefton_transports::acp_manifest::expanded_manifest_login_dirs(
        &[m],
        &["/home/tester".to_string()],
    );
    assert_eq!(dirs, vec!["/home/tester/.demo".to_string()]);
    v["login"]["linux"]["dir"] = "~/.demo2".into();
    let _ = v;
}
