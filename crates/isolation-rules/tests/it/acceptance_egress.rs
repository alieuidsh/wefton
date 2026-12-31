use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation_rules::egress_rules::{
    EffectiveAllowlist, VerifiedDomainRecord, build_proxy_config, effective_allowlist,
    effective_mode, egress_change, normalize_allow_domain,
};
use wefton_isolation_rules::iso_policy::{
    EgressPolicy, SandboxPolicy, max_allow_domains, max_dns_servers, max_egress_ports,
    max_env_names, normalize_sandbox, validate_egress_keys,
};

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn strs(items: &[&str]) -> JsonValue {
    JsonValue::Array(items.iter().map(|t| s(t)).collect())
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    let map = entries.into_iter().map(|(k, v)| (k.to_string(), v));
    JsonValue::Object(map.collect())
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|t| t.to_string()).collect()
}

fn bwrap() -> &'static str {
    "/usr/bin/bwrap"
}

fn sandbox(network: &str, egress: Option<JsonValue>) -> JsonValue {
    let image = ("image", s("wefton-agent:0.1.0"));
    let mut entries = vec![("executable", s(bwrap())), image, ("network", s(network))];
    entries.extend(egress.map(|e| ("egress", e)));
    obj(entries)
}

fn egress_json(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    sandbox("none", Some(obj(entries)))
}

fn ok(input: &JsonValue) -> SandboxPolicy {
    let policy = normalize_sandbox(input).ok().flatten();
    policy.expect("a valid sandbox")
}

fn kept(entries: Vec<(&str, JsonValue)>) -> EgressPolicy {
    ok(&egress_json(entries)).egress.expect("egress")
}

fn bad_egress<T>(result: Result<T, WeftonError>, needle: &str) -> bool {
    let Err(e) = result else { return false };
    let reason = e.details.get("reason") == Some(&s("egress_invalid"));
    e.code == ErrorCode::InvalidInput && reason && e.message.contains(needle)
}

fn bad_json(entries: Vec<(&str, JsonValue)>, needle: &str) -> bool {
    bad_egress(normalize_sandbox(&egress_json(entries)), needle)
}

fn egress(allow: &[&str]) -> EgressPolicy {
    let (per_runtime, dns) = (BTreeMap::new(), Vec::new());
    let allow = owned(allow);
    let (ports, proxy_port, max_labels, log_only) = (vec![443], 3128, 6, false);
    EgressPolicy {
        allow,
        per_runtime,
        ports,
        proxy_port,
        dns,
        max_labels,
        log_only,
    }
}

type Fields = (
    Vec<String>,
    BTreeMap<String, Vec<String>>,
    Vec<u16>,
    u16,
    Vec<String>,
    u32,
    bool,
);

fn fields(e: &EgressPolicy) -> Fields {
    let lists = (e.allow.clone(), e.per_runtime.clone(), e.ports.clone());
    (
        lists.0,
        lists.1,
        lists.2,
        e.proxy_port,
        e.dns.clone(),
        e.max_labels,
        e.log_only,
    )
}

fn domains(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("d{i}.example")).collect()
}

fn texts(list: &[String]) -> Vec<JsonValue> {
    list.iter().map(|d| s(d)).collect()
}

#[test]
fn i16_limit_accessors_return_stated_bounds() {
    let limits = [
        max_allow_domains(),
        max_egress_ports(),
        max_dns_servers(),
        max_env_names(),
    ];
    assert_eq!(limits, [64, 16, 4, 32]);
}

#[test]
fn i16_allowlist_without_egress_fills_defaults() {
    let e = ok(&sandbox("allowlist", None)).egress.expect("egress");
    assert_eq!(fields(&e), fields(&egress(&[])));
    assert_eq!((e.ports, e.proxy_port, e.max_labels), (vec![443], 3128, 6));
}

#[test]
fn i16_egress_allow_normalized_deduped_ordered() {
    let allow = strs(&["Example.COM", "*.registry.example", "example.com"]);
    assert_eq!(
        kept(vec![("allow", allow)]).allow,
        ["example.com", "registry.example"]
    );
}

#[test]
fn i16_egress_ip_literal_rejected_egress_invalid() {
    let allow = ("allow", strs(&["127.0.0.1"]));
    assert!(bad_json(
        vec![allow],
        "sandbox.egress.allow has an invalid entry"
    ));
}

#[test]
fn i16_egress_allow_65_entries_rejected() {
    let list = texts(&domains(65));
    let all = ("allow", JsonValue::Array(list.clone()));
    assert!(bad_json(vec![all], "at most 64 domains"));
    let first = ("allow", JsonValue::Array(list[..64].to_vec()));
    assert_eq!(kept(vec![first]).allow.len(), 64);
}

#[test]
fn i16_egress_per_runtime_bad_id_rejected() {
    let ids = |id: &str| ("per_runtime", obj(vec![(id, strs(&["example.com"]))]));
    assert!(bad_json(vec![ids("Bad Id")], "runtime plugin ids"));
    assert_eq!(
        kept(vec![ids("pi.pi")]).per_runtime["pi.pi"],
        ["example.com"]
    );
}

#[test]
fn i16_egress_ports_empty_rejected() {
    assert!(bad_json(
        vec![("ports", strs(&[]))],
        "ports must be an array"
    ));
}

#[test]
fn i16_egress_ports_bounds() {
    let ports = |list: Vec<JsonValue>| ("ports", JsonValue::Array(list));
    assert_eq!(kept(vec![ports(vec![int(443); 16])]).ports.len(), 16);
    let bad = [
        vec![int(443); 17],
        vec![int(0)],
        vec![int(65536)],
        vec![s("443")],
    ];
    for list in bad {
        assert!(bad_json(vec![ports(list)], ""));
    }
}

#[test]
fn i16_egress_proxy_port_outside_range_rejected() {
    for port in [1023, 65536] {
        let message = "proxy_port must be an integer from 1024 to 65535";
        assert!(bad_json(vec![("proxy_port", int(port))], message));
    }
}

#[test]
fn i16_egress_dns_invalid_entry_rejected() {
    for dns in ["not-an-ip", "10.0.0.1:99999"] {
        assert!(bad_json(
            vec![("dns", strs(&[dns]))],
            "dns must be at most 4 entries"
        ));
    }
    let good = ["169.254.1.1", "10.0.0.2:5353"];
    assert_eq!(kept(vec![("dns", strs(&good))]).dns, good);
}

#[test]
fn i16_egress_dns_five_entries_rejected() {
    let five = strs(&["10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4", "10.0.0.5"]);
    assert!(bad_json(vec![("dns", five)], "dns must be at most 4"));
}

#[test]
fn i16_egress_max_labels_outside_range_rejected() {
    for labels in [0, 21] {
        let message = "max_labels must be an integer from 1 to 20";
        assert!(bad_json(vec![("max_labels", int(labels))], message));
    }
}

#[test]
fn i15_egress_log_only_must_be_boolean() {
    assert!(bad_json(
        vec![("log_only", s("yes"))],
        "log_only must be true or false"
    ));
    assert!(kept(vec![("log_only", JsonValue::Bool(true))]).log_only);
}

#[test]
fn i16_egress_unknown_key_rejected() {
    let keys = vec![("allow", strs(&[])), ("network", s("full"))];
    assert!(bad_json(keys, "sandbox.egress has unknown key network"));
}

#[test]
fn i16_egress_not_object_rejected() {
    for value in [s("example.com"), JsonValue::Null] {
        assert!(bad_egress(
            normalize_sandbox(&sandbox("none", Some(value))),
            ""
        ));
    }
}

#[test]
fn i16_egress_validated_under_none_network() {
    let allow = |d: &str| Some(obj(vec![("allow", strs(&[d]))]));
    let full = ok(&sandbox("full", allow("example.com")));
    assert_eq!(full.egress.expect("egress").allow, ["example.com"]);
    assert!(bad_egress(
        normalize_sandbox(&sandbox("none", allow("127.0.0.1"))),
        ""
    ));
}

#[test]
fn i16_validate_egress_keys_defaults_ok() {
    assert!(matches!(validate_egress_keys(&egress(&[])), Ok(())));
}

#[test]
fn i16_validate_egress_keys_ip_literal_rejected() {
    assert!(bad_egress(
        validate_egress_keys(&egress(&["127.0.0.1"])),
        ""
    ));
}

#[test]
fn i16_validate_egress_keys_per_runtime_list_checked() {
    let mut e = egress(&[]);
    e.per_runtime.insert("pi.pi".to_string(), domains(65));
    assert!(bad_egress(validate_egress_keys(&e), "at most 64 domains"));
}

#[test]
fn i16_validate_egress_keys_scalar_fields_checked() {
    let (mut ports, mut proxy, mut labels) = (egress(&[]), egress(&[]), egress(&[]));
    ports.ports = Vec::new();
    proxy.proxy_port = 1023;
    labels.max_labels = 21;
    for e in [ports, proxy, labels] {
        assert!(bad_egress(validate_egress_keys(&e), ""));
    }
}

#[test]
fn i5_normalize_domain_lowercases_and_strips_wildcard() {
    let domain = |d: &str| normalize_allow_domain(d).ok();
    assert_eq!(domain("Example.COM").as_deref(), Some("example.com"));
    assert_eq!(
        domain("*.registry.example").as_deref(),
        Some("registry.example")
    );
}

#[test]
fn rf4_normalize_domain_ip_literal_rejected() {
    for domain in ["127.0.0.1", "::1"] {
        assert!(bad_egress(normalize_allow_domain(domain), ""));
    }
}

#[test]
fn rf4_normalize_domain_wildcard_only_rejected() {
    for domain in ["*", "com", "*.com"] {
        assert!(bad_egress(normalize_allow_domain(domain), ""));
    }
}

#[test]
fn rf4_normalize_domain_empty_rejected() {
    assert!(bad_egress(normalize_allow_domain(""), ""));
}

#[test]
fn i16_normalize_domain_scheme_path_port_rejected() {
    for domain in ["https://example.com", "example.com/path", "example.com:443"] {
        assert!(bad_egress(normalize_allow_domain(domain), ""));
    }
}

fn per_runtime(e: &mut EgressPolicy, id: &str, list: &[&str]) {
    e.per_runtime.insert(id.to_string(), owned(list));
}

fn allowlist(e: &EgressPolicy, ids: &[&str], hosts: &[&str]) -> EffectiveAllowlist {
    let table = BTreeMap::new();
    effective_allowlist(e, &owned(ids), &table, &owned(hosts)).expect("allowlist")
}

#[test]
fn i4_effective_allowlist_scoped_to_listed_runtimes() {
    let mut e = egress(&["registry.example"]);
    per_runtime(&mut e, "example.runtime", &["extra.example"]);
    let listed = allowlist(&e, &["example.runtime"], &[]);
    assert_eq!(listed.domains, ["extra.example", "registry.example"]);
    assert!(listed.missing.is_empty());
    assert_eq!(
        allowlist(&e, &["other.runtime"], &[]).domains,
        ["registry.example"]
    );
}

#[test]
fn i4_effective_allowlist_one_source_tag_per_origin() {
    let mut e = egress(&["shared.example", "only.example"]);
    per_runtime(&mut e, "r.x", &["shared.example"]);
    let a = allowlist(&e, &["r.x"], &[]);
    assert_eq!(a.sources["shared.example"], ["per_runtime:r.x", "allow"]);
    assert_eq!(a.sources["only.example"], ["allow"]);
}

#[test]
fn i4_effective_allowlist_api_route_hosts_supply_domains() {
    let a = allowlist(&egress(&[]), &["api.pi"], &["api.example.test"]);
    assert_eq!(a.domains, ["api.example.test"]);
    assert_eq!(a.sources["api.example.test"], ["api-route"]);
    assert!(a.missing.is_empty());
}

#[test]
fn i4_effective_allowlist_route_runtime_without_host_missing() {
    let a = allowlist(&egress(&[]), &["api.pi"], &[]);
    assert_eq!(a.missing, ["api.pi"]);
    assert!(a.domains.is_empty());
}

#[test]
fn i4_effective_allowlist_missing_is_sorted() {
    let a = allowlist(&egress(&[]), &["pi.pi", "example.unverified"], &[]);
    assert_eq!(a.missing, ["example.unverified", "pi.pi"]);
}

fn record(domains: &[&str], optional: &[&str]) -> VerifiedDomainRecord {
    let (verified_on, how) = ("2026-10-24".to_string(), "smoke".to_string());
    let (domains, optional) = (owned(domains), owned(optional));
    VerifiedDomainRecord {
        verified_on,
        domains,
        optional,
        how,
    }
}

fn verified(rec: VerifiedDomainRecord) -> Result<EffectiveAllowlist, WeftonError> {
    let table = BTreeMap::from([("example.verified".to_string(), rec)]);
    effective_allowlist(&egress(&[]), &owned(&["example.verified"]), &table, &[])
}

#[test]
fn i4_effective_allowlist_verified_runtime() {
    let rec = record(&["api.example.com"], &["telemetry.example.com"]);
    let a = verified(rec).expect("allowlist");
    assert_eq!(a.domains, ["api.example.com"]);
    assert_eq!(a.sources["api.example.com"], ["verified:example.verified"]);
    let v = &a.verified["example.verified"];
    assert_eq!((v.verified_on.as_str(), v.domains.len()), ("2026-10-24", 1));
    assert_eq!(
        (v.domains[0].as_str(), v.optional.as_slice()),
        ("api.example.com", &owned(&["telemetry.example.com"])[..])
    );
    assert!(a.missing.is_empty());
}

#[test]
fn i4_effective_allowlist_verified_without_optional() {
    let a = verified(record(&["cdn.example.com", "api.example.com"], &[])).expect("allowlist");
    assert!(a.verified["example.verified"].optional.is_empty());
    assert_eq!(a.domains, ["api.example.com", "cdn.example.com"]);
}

#[test]
fn i4_effective_allowlist_unknown_runtime_is_missing() {
    let a = allowlist(&egress(&[]), &["example.unknown"], &[]);
    assert_eq!(a.missing, ["example.unknown"]);
    assert!(a.domains.is_empty() && a.unverified.is_empty() && a.verified.is_empty());
}

#[test]
fn i4_effective_allowlist_per_runtime_only_not_missing() {
    let mut e = egress(&[]);
    per_runtime(&mut e, "example.runtime", &["chatmodel.example.com"]);
    let a = allowlist(&e, &["example.runtime"], &[]);
    assert!(a.missing.is_empty());
    assert_eq!(
        a.sources["chatmodel.example.com"],
        ["per_runtime:example.runtime"]
    );
}

#[test]
fn i4_effective_allowlist_route_host_normalized() {
    let a = allowlist(&egress(&[]), &[], &["API.Example.TEST"]);
    assert_eq!(a.sources["api.example.test"], ["api-route"]);
    let hosts = owned(&["127.0.0.1"]);
    assert!(bad_egress(
        effective_allowlist(&egress(&[]), &[], &BTreeMap::new(), &hosts),
        ""
    ));
}

#[test]
fn a5_effective_mode_absent_choice_is_full() {
    assert!(matches!(effective_mode(None), NetworkMode::Full));
}

#[test]
fn a5_effective_mode_explicit_choice_kept() {
    assert!(matches!(
        effective_mode(Some(NetworkMode::None)),
        NetworkMode::None
    ));
    let allowlist = effective_mode(Some(NetworkMode::Allowlist));
    assert!(matches!(allowlist, NetworkMode::Allowlist));
}

fn allowlist_sandbox(entries: Vec<(&str, JsonValue)>) -> SandboxPolicy {
    ok(&sandbox("allowlist", Some(obj(entries))))
}

fn example_sandbox() -> SandboxPolicy {
    allowlist_sandbox(vec![("allow", strs(&["example.com"]))])
}

#[test]
fn i7_build_proxy_config_defaults() {
    let r = build_proxy_config(&example_sandbox(), &[], &[], &[]).expect("config");
    let c = &r.config;
    assert_eq!(
        (c.allow.as_slice(), c.ports.as_slice()),
        (&owned(&["example.com"])[..], &[443][..])
    );
    assert_eq!(
        (c.listen_host.as_str(), c.listen_port, c.dns.len()),
        ("0.0.0.0", 3128, 0)
    );
    assert_eq!((c.max_labels, c.log_only), (6, false));
    assert_eq!(r.effective.domains, ["example.com"]);
}

#[test]
fn i7_build_proxy_config_dns_from_upstream_when_unset() {
    let upstream = owned(&["10.0.0.53"]);
    let config = |sb: &SandboxPolicy| build_proxy_config(sb, &[], &upstream, &[]).expect("config");
    assert_eq!(config(&example_sandbox()).config.dns, ["10.0.0.53"]);
    let dns = ("dns", strs(&["169.254.1.1"]));
    let set = allowlist_sandbox(vec![("allow", strs(&["example.com"])), dns]);
    assert_eq!(config(&set).config.dns, ["169.254.1.1"]);
}

#[test]
fn i7_build_proxy_config_requires_egress() {
    let none = ok(&sandbox("none", None));
    let message = "needs a sandbox with network allowlist";
    assert!(bad_egress(
        build_proxy_config(&none, &[], &[], &[]),
        message
    ));
}

#[test]
fn i4_build_proxy_config_route_without_host_refused() {
    let ids = owned(&["api.pi"]);
    let e = build_proxy_config(&allowlist_sandbox(vec![]), &ids, &[], &[]).expect_err("refused");
    let reason = Some(s("api_route_host_not_configured"));
    assert_eq!(
        (e.code, e.details.get("reason").cloned()),
        (ErrorCode::Forbidden, reason)
    );
}

#[test]
fn i7_build_proxy_config_revalidates_allow() {
    let mut sb = allowlist_sandbox(vec![]);
    sb.egress = Some(egress(&["127.0.0.1"]));
    assert!(bad_egress(build_proxy_config(&sb, &[], &[], &[]), ""));
}

fn change(e: &EgressPolicy, domain: &str, allow: bool) -> Vec<String> {
    egress_change(e, domain, allow).expect("changed").allow
}

#[test]
fn i5_egress_change_allow_appends_new_domain() {
    let changed = egress_change(&egress(&["a.example"]), "b.example", true).expect("changed");
    assert_eq!(
        fields(&changed),
        fields(&egress(&["a.example", "b.example"]))
    );
}

#[test]
fn i5_egress_change_allow_is_idempotent() {
    assert_eq!(
        change(&egress(&["a.example"]), "a.example", true),
        ["a.example"]
    );
}

#[test]
fn i5_egress_change_allow_normalizes_domain() {
    assert_eq!(
        change(&egress(&[]), "*.Registry.Example", true),
        ["registry.example"]
    );
}

#[test]
fn rf4_egress_change_ip_literal_refused_unchanged() {
    let input = egress(&["a.example"]);
    assert!(bad_egress(egress_change(&input, "10.0.0.1", true), ""));
    assert_eq!(fields(&input), fields(&egress(&["a.example"])));
}

#[test]
fn i5_egress_change_sixty_fifth_domain_refused() {
    let mut full = egress(&[]);
    full.allow = domains(64);
    assert!(bad_egress(egress_change(&full, "extra.example", true), ""));
}

#[test]
fn i5_egress_change_deny_removes_only_that_domain() {
    let e = egress(&["a.example", "b.example"]);
    assert_eq!(change(&e, "a.example", false), ["b.example"]);
}

#[test]
fn i5_egress_change_deny_absent_domain_is_error() {
    let e = egress_change(&egress(&["a.example"]), "z.example", false).expect_err("refused");
    let reason = Some(s("domain_not_in_allow"));
    assert_eq!(
        (e.code, e.details.get("reason").cloned()),
        (ErrorCode::InvalidInput, reason)
    );
    assert_eq!(e.details.get("domain"), Some(&s("z.example")));
}

fn accepted(input: &JsonValue) -> bool {
    matches!(normalize_sandbox(input), Ok(Some(_)))
}

#[test]
fn edge_egress_bounds() {
    let list = |key: &str, items: Vec<JsonValue>| egress_json(vec![(key, JsonValue::Array(items))]);
    let dns = |n: usize| {
        (0..n)
            .map(|i| s(&format!("10.0.0.{i}")))
            .collect::<Vec<_>>()
    };
    let scalar = |key: &str, n: i64| egress_json(vec![(key, int(n))]);
    let inputs = [
        list("allow", texts(&domains(63))),
        list("allow", texts(&domains(64))),
        list("ports", vec![int(443); 15]),
        list("ports", vec![int(443); 16]),
        scalar("proxy_port", 65534),
        scalar("proxy_port", 65535),
        list("dns", dns(3)),
        list("dns", dns(4)),
        scalar("max_labels", 19),
        scalar("max_labels", 20),
    ];
    for input in inputs {
        assert!(accepted(&input));
    }
}

#[test]
fn edge_allowlist() {
    let empty = allowlist(&egress(&[]), &[], &[]);
    assert!(empty.domains.is_empty() && empty.missing.is_empty());
    let mut other = egress(&[]);
    per_runtime(&mut other, "other.rt", &["other.example"]);
    let twice = allowlist(&other, &["pi.pi", "pi.pi"], &[]);
    assert_eq!((twice.domains.len(), twice.missing), (0, owned(&["pi.pi"])));
    let odd = ["", " ", "\u{fc}.rt"];
    assert_eq!(allowlist(&egress(&[]), &odd, &[]).missing, odd);
    let table = BTreeMap::from([("other.rt".to_string(), record(&["x.example"], &[]))]);
    let unlisted = effective_allowlist(&egress(&[]), &owned(&["pi.pi"]), &table, &[]);
    assert!(unlisted.is_ok_and(|a| a.verified.is_empty() && a.domains.is_empty()));
    let folded = verified(record(&["api.example.com", "API.example.com"], &[])).expect("allowlist");
    assert_eq!(
        folded.verified["example.verified"].domains,
        ["api.example.com"]
    );
    let hosts = allowlist(&egress(&[]), &[], &["a.example", "A.example"]);
    assert_eq!(hosts.sources["a.example"], ["api-route"]);
    let as_given = allowlist(&egress(&["", " ", "\u{fc}.example"]), &[], &[]).domains;
    assert_eq!(as_given, ["", " ", "\u{fc}.example"]);
    for bad in ["127.0.0.1", "", " ", "\u{fc}.example"] {
        assert!(bad_egress(verified(record(&[bad], &[])), ""));
    }
    for host in ["", " ", "\u{fc}.example"] {
        let hosts = owned(&[host]);
        assert!(bad_egress(
            effective_allowlist(&egress(&[]), &[], &BTreeMap::new(), &hosts),
            ""
        ));
    }
}

#[test]
fn edge_proxy_config() {
    let sb = example_sandbox();
    let config = |ids: &[&str], dns: &[&str], hosts: &[&str]| {
        build_proxy_config(&sb, &owned(ids), &owned(dns), &owned(hosts))
    };
    assert_eq!(
        config(&["pi.pi"], &[], &[])
            .expect("config")
            .effective
            .missing,
        ["pi.pi"]
    );
    let twice = ["10.0.0.53", "10.0.0.53"];
    assert_eq!(config(&[], &twice, &[]).expect("config").config.dns, twice);
    let route = config(&["api.pi"], &[], &["api.example.test"]).expect("config");
    assert_eq!(route.config.allow, ["api.example.test", "example.com"]);
    let six = config(&[], &["fe80::1", "::ffff:10.0.0.1", "1:2:3:4:5:6:7:8"], &[]);
    assert_eq!(six.expect("config").config.dns.len(), 3);
    for dns in [
        "not-an-ip",
        "",
        " ",
        "\u{fc}",
        "1::2::3",
        "10.0.0.01",
        "1:2:3:4:5:6:7:8:9",
    ] {
        assert!(bad_egress(config(&[], &[dns], &[]), "egress config"));
    }
    let none = config(&[], &[], &[]).expect("config").config;
    assert_eq!((none.dns.len(), none.allow), (0, owned(&["example.com"])));
    let empty = build_proxy_config(&allowlist_sandbox(vec![]), &[], &[], &[]).expect("config");
    assert!(empty.config.allow.is_empty());
    let odd = config(&["", " ", "\u{fc}.rt", "pi.pi", "pi.pi"], &[], &[]).expect("config");
    assert_eq!(odd.effective.missing, ["", " ", "pi.pi", "\u{fc}.rt"]);
    let hosts = config(&[], &[], &["a.example", "A.example"]).expect("config");
    assert_eq!(hosts.config.allow, ["a.example", "example.com"]);
    for host in ["127.0.0.1", "", " ", "\u{fc}.example"] {
        assert!(bad_egress(config(&[], &[], &[host]), ""));
    }
}

#[test]
fn edge_egress_change() {
    for n in [62, 63] {
        let mut e = egress(&[]);
        e.allow = domains(n);
        assert_eq!(change(&e, "extra.example", true).len(), n + 1);
    }
    assert_eq!(change(&egress(&[]), "a.example", true), ["a.example"]);
    let mut no_ports = egress(&[]);
    no_ports.ports = Vec::new();
    let twice = egress(&["a.example", "a.example"]);
    assert_eq!(
        change(&twice, "b.example", true),
        ["a.example", "a.example", "b.example"]
    );
    let (mut zero, mut bad_id) = (egress(&[]), egress(&[]));
    zero.proxy_port = 0;
    bad_id.per_runtime.insert("Bad Id".to_string(), Vec::new());
    let odd = [
        egress(&[""]),
        egress(&[" "]),
        egress(&["\u{fc}.example"]),
        zero,
        bad_id,
    ];
    for e in odd.into_iter().chain([no_ports]) {
        assert!(bad_egress(egress_change(&e, "a.example", true), ""));
    }
    for n in [62, 63] {
        let long = format!("{}.example", "a".repeat(n));
        assert_eq!(change(&egress(&[]), &long, true), [long.as_str()]);
    }
    let too_long = format!("{}.example", "a".repeat(64));
    for d in [too_long.as_str(), "", " ", "0", "b\u{fc}cher.example"] {
        assert!(bad_egress(egress_change(&egress(&[]), d, true), ""));
    }
}

#[test]
fn edge_validate_egress() {
    for n in [63, 64] {
        let mut e = egress(&[]);
        e.per_runtime.insert("pi.pi".to_string(), domains(n));
        assert!(matches!(validate_egress_keys(&e), Ok(())));
    }
    let twice = egress(&["a.example", "a.example"]);
    assert!(matches!(validate_egress_keys(&twice), Ok(())));
    let mut zero = egress(&[]);
    zero.proxy_port = 0;
    let mut bad_id = egress(&[]);
    bad_id.per_runtime.insert("Bad Id".to_string(), Vec::new());
    let odd = [
        egress(&[""]),
        egress(&[" "]),
        egress(&["b\u{fc}cher.example"]),
    ];
    for e in odd.into_iter().chain([zero, bad_id]) {
        assert!(bad_egress(validate_egress_keys(&e), ""));
    }
}

#[test]
fn edge_limit_accessors() {
    assert_eq!(max_egress_ports(), 16);
    assert_eq!(max_dns_servers(), 4);
    assert_eq!(max_env_names(), 32);
}

#[test]
fn edge_allow_domain() {
    let label = |n: usize| format!("{}.example", "a".repeat(n));
    for n in [62, 63] {
        assert_eq!(normalize_allow_domain(&label(n)).ok(), Some(label(n)));
    }
    for d in [label(64).as_str(), " ", "0", "-1", "b\u{fc}cher.example"] {
        assert!(bad_egress(normalize_allow_domain(d), ""));
    }
}
