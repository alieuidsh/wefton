use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BoundedExecRequest, NetworkApplyRequest,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation::egress::{
    ActivityRow, AllowedHost, DenyReason, EgressEvent, check_egress_event, collect_egress_activity,
    egress_blocked_message, egress_for_launch, egress_status, egress_summary_max,
    egress_summary_of, ensure_egress, list_egress_leftovers, remove_egress_leftovers, stop_egress,
};
use wefton_isolation_rules::iso_policy::{EgressPolicy, SandboxKind, SandboxPolicy};

fn jstr(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn jint(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn juint(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn jobj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn detail_str<'a>(err: &'a WeftonError, key: &str) -> Option<&'a str> {
    match err.details.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn refused(action: &str, data: JsonValue) -> WeftonError {
    match check_egress_event(action, &data) {
        Ok(_) => panic!("the record was accepted"),
        Err(err) => {
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(detail_str(&err, "reason"), Some("egress_event_invalid"));
            err
        }
    }
}

fn denied_json() -> JsonValue {
    jobj(vec![
        ("host", jstr("github.com")),
        ("port", jint(443)),
        ("reason", jstr("not_allowed")),
        ("count", jint(3)),
        ("firstAt", jstr("2026-10-24T10:00:00.000Z")),
        ("lastAt", jstr("2026-10-24T10:05:00.500Z")),
    ])
}

fn started_json() -> JsonValue {
    jobj(vec![
        ("network", jstr("wefton-egress-proj_1")),
        ("allowCount", jint(2)),
        ("ports", JsonValue::Array(vec![jint(443)])),
    ])
}

struct FakeEngine {
    calls: AtomicUsize,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn touch(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl IsolationBackend for FakeEngine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.touch();
        panic!("engine call")
    }

    fn network_apply(
        &self,
        _request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }
}

fn sandbox_network(mode: NetworkMode) -> SandboxPolicy {
    SandboxPolicy {
        kind: SandboxKind::Container,
        runtime: "bubblewrap".into(),
        executable: "/usr/bin/bwrap".into(),
        image: "img".into(),
        network: mode.clone(),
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
        egress: if mode == NetworkMode::Allowlist {
            Some(EgressPolicy {
                allow: Vec::new(),
                per_runtime: BTreeMap::new(),
                ports: vec![443],
                proxy_port: 3128,
                dns: Vec::new(),
                max_labels: 4,
                log_only: false,
            })
        } else {
            None
        },
        project_setup: None,
        env_forward: Vec::new(),
        project_mcp: None,
    }
}

#[test]
fn i3_egress_summary_max_is_20() {
    assert_eq!(egress_summary_max(), 20);
}

#[test]
fn i5_event_accepts_six_actions() {
    let denied = denied_json();
    assert!(matches!(
        check_egress_event("egress.proxy_started", &started_json()),
        Ok(EgressEvent::ProxyStarted { .. })
    ));
    assert!(matches!(
        check_egress_event("egress.proxy_reused", &started_json()),
        Ok(EgressEvent::ProxyReused { .. })
    ));
    assert!(matches!(
        check_egress_event(
            "egress.proxy_stopped",
            &jobj(vec![("reason", jstr("down"))])
        ),
        Ok(EgressEvent::ProxyStopped { .. })
    ));
    assert!(matches!(
        check_egress_event("egress.denied", &denied),
        Ok(EgressEvent::Denied { .. })
    ));
    assert!(matches!(
        check_egress_event(
            "egress.allowed_summary",
            &jobj(vec![
                ("host", jstr("example.com")),
                ("connections", jint(4))
            ])
        ),
        Ok(EgressEvent::AllowedSummary { .. })
    ));
    assert!(matches!(
        check_egress_event(
            "egress.policy_changed",
            &jobj(vec![
                ("added", JsonValue::Array(vec![jstr("example.com")])),
                ("removed", JsonValue::Array(Vec::new())),
            ])
        ),
        Ok(EgressEvent::PolicyChanged { .. })
    ));
}

#[test]
fn i5_event_good_records_round_trip() {
    let denied = denied_json();
    let got = check_egress_event("egress.denied", &denied).expect("denied");
    assert_eq!(
        got,
        EgressEvent::Denied {
            host: "github.com".into(),
            port: Some(443),
            reason: DenyReason::NotAllowed,
            count: 3,
            first_at: "2026-10-24T10:00:00.000Z".into(),
            last_at: "2026-10-24T10:05:00.500Z".into(),
        }
    );
    let folded = jobj(vec![
        ("host", jstr("other")),
        ("port", JsonValue::Null),
        ("reason", jstr("other")),
        ("count", jint(1)),
        ("firstAt", jstr("2026-10-24T10:00:00.000Z")),
        ("lastAt", jstr("2026-10-24T10:00:00.000Z")),
    ]);
    assert_eq!(
        check_egress_event("egress.denied", &folded).expect("folded denied"),
        EgressEvent::Denied {
            host: "other".into(),
            port: None,
            reason: DenyReason::Other,
            count: 1,
            first_at: "2026-10-24T10:00:00.000Z".into(),
            last_at: "2026-10-24T10:00:00.000Z".into(),
        }
    );
    assert_eq!(
        check_egress_event("egress.proxy_started", &started_json()).expect("started"),
        EgressEvent::ProxyStarted {
            network: "wefton-egress-proj_1".into(),
            allow_count: 2,
            ports: vec![443],
        }
    );
    assert_eq!(
        check_egress_event("egress.proxy_reused", &started_json()).expect("reused"),
        EgressEvent::ProxyReused {
            network: "wefton-egress-proj_1".into(),
            allow_count: 2,
            ports: vec![443],
        }
    );
    assert_eq!(
        check_egress_event(
            "egress.proxy_stopped",
            &jobj(vec![("reason", jstr("down"))])
        )
        .expect("stopped"),
        EgressEvent::ProxyStopped {
            reason: "down".into(),
        }
    );
    assert_eq!(
        check_egress_event(
            "egress.allowed_summary",
            &jobj(vec![
                ("host", jstr("example.com")),
                ("connections", jint(4))
            ])
        )
        .expect("summary"),
        EgressEvent::AllowedSummary {
            host: "example.com".into(),
            connections: 4,
        }
    );
    assert_eq!(
        check_egress_event(
            "egress.policy_changed",
            &jobj(vec![
                ("added", JsonValue::Array(vec![jstr("example.com")])),
                ("removed", JsonValue::Array(Vec::new())),
            ])
        )
        .expect("policy"),
        EgressEvent::PolicyChanged {
            added: vec!["example.com".into()],
            removed: Vec::new(),
        }
    );
}

#[test]
fn i5_event_unknown_action_refused() {
    for action in [
        "egress.anything",
        "session.sandbox",
        "egress.policy_changed ",
        "",
    ] {
        let data = if action.trim() == "egress.policy_changed" {
            jobj(vec![
                ("added", JsonValue::Array(vec![jstr("example.com")])),
                ("removed", JsonValue::Array(Vec::new())),
            ])
        } else {
            started_json()
        };
        let err = match check_egress_event(action, &data) {
            Ok(_) => panic!("accepted {action}"),
            Err(err) => err,
        };
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(detail_str(&err, "reason"), Some("egress_event_invalid"));
    }
}

#[test]
fn i5_event_extra_key_names_the_field() {
    let denied = denied_json();
    for key in [
        "path",
        "url",
        "authorization",
        "apiKey",
        "body",
        "projectId",
        "message",
    ] {
        let mut map = match &denied {
            JsonValue::Object(m) => m.clone(),
            _ => panic!("denied not object"),
        };
        map.insert(key.to_string(), jstr("x"));
        let err = refused("egress.denied", JsonValue::Object(map));
        assert_eq!(detail_str(&err, "field"), Some(key));
    }
}

#[test]
fn i5_event_host_not_hostname_refused() {
    assert_eq!(
        check_egress_event(
            "egress.allowed_summary",
            &jobj(vec![
                ("host", jstr("example.com")),
                ("connections", jint(1)),
            ]),
        )
        .expect("valid hostname control"),
        EgressEvent::AllowedSummary {
            host: "example.com".into(),
            connections: 1,
        },
    );
    for host in [
        "github.com/path",
        "github.com?q=1",
        "user@github.com",
        "a b.com",
        "sk-live-abcdef",
        "Bearer.token",
        &format!("{}x.com", "x".repeat(260)),
        "",
    ] {
        refused(
            "egress.allowed_summary",
            jobj(vec![("host", jstr(host)), ("connections", jint(1))]),
        );
    }
    match check_egress_event(
        "egress.allowed_summary",
        &jobj(vec![
            ("host", jstr("api.example.co.uk")),
            ("connections", jint(0)),
        ]),
    ) {
        Ok(EgressEvent::AllowedSummary { host, connections }) => {
            assert_eq!(host, "api.example.co.uk");
            assert_eq!(connections, 0);
        }
        _ => panic!("unexpected result"),
    }
}

#[test]
fn edge_whitespace_action_refused() {
    let err = refused("   ", started_json());
    assert_eq!(detail_str(&err, "reason"), Some("egress_event_invalid"));
}

#[test]
fn edge_empty_hostname_refused() {
    let err = refused(
        "egress.allowed_summary",
        jobj(vec![("host", jstr("")), ("connections", jint(1))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("host"));
}

#[test]
fn edge_whitespace_hostname_refused() {
    let err = refused(
        "egress.allowed_summary",
        jobj(vec![("host", jstr("   ")), ("connections", jint(1))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("host"));
}

#[test]
fn edge_non_ascii_hostname_refused() {
    let err = refused(
        "egress.allowed_summary",
        jobj(vec![("host", jstr("é.example")), ("connections", jint(1))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("host"));
}

#[test]
fn edge_duplicate_policy_domains_preserved() {
    let data = jobj(vec![
        (
            "added",
            JsonValue::Array(vec![jstr("example.com"), jstr("example.com")]),
        ),
        ("removed", JsonValue::Array(Vec::new())),
    ]);
    assert!(matches!(
        check_egress_event("egress.policy_changed", &data),
        Ok(EgressEvent::PolicyChanged { added, removed })
            if added == vec!["example.com", "example.com"] && removed.is_empty()
    ));
}

#[test]
fn edge_uppercase_hosts_refused_in_all_hostname_fields() {
    let mut denied = match denied_json() {
        JsonValue::Object(map) => map,
        _ => panic!("denied data must be an object"),
    };
    denied.insert("host".to_string(), jstr("GitHub.com"));
    let err = refused("egress.denied", JsonValue::Object(denied));
    assert_eq!(detail_str(&err, "field"), Some("host"));

    for field in ["added", "removed"] {
        let mut domains = BTreeMap::new();
        domains.insert("added".to_string(), JsonValue::Array(Vec::new()));
        domains.insert("removed".to_string(), JsonValue::Array(Vec::new()));
        domains.insert(
            field.to_string(),
            JsonValue::Array(vec![jstr("Example.com")]),
        );
        let err = refused("egress.policy_changed", JsonValue::Object(domains));
        assert_eq!(detail_str(&err, "field"), Some(field));
    }
}

#[test]
fn i5_event_denied_reason_outside_list() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("reason".to_string(), jstr("sk-secret"));
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("reason"));
}

#[test]
fn i5_event_denied_first_at_not_iso() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("firstAt".to_string(), jstr("yesterday"));
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("firstAt"));
}

#[test]
fn i5_event_denied_last_at_not_utc_iso() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("lastAt".to_string(), jstr("2026-10-24 10:05:00"));
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("lastAt"));
}

#[test]
fn i5_event_denied_count_out_of_bounds() {
    for count in [jint(-1), JsonValue::Number(JsonNumber::Float(1.5))] {
        let mut map = match denied_json() {
            JsonValue::Object(m) => m,
            _ => panic!(),
        };
        map.insert("count".to_string(), count);
        let err = refused("egress.denied", JsonValue::Object(map));
        assert_eq!(detail_str(&err, "field"), Some("count"));
    }
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("count".to_string(), juint(1_000_000_001));
    let err = refused("egress.denied", JsonValue::Object(map.clone()));
    assert_eq!(detail_str(&err, "field"), Some("count"));
    map.insert("count".to_string(), juint(1_000_000_000));
    assert!(check_egress_event("egress.denied", &JsonValue::Object(map)).is_ok());
}

#[test]
fn edge_count_at_bound() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!("denied data must be an object"),
    };
    map.insert("count".to_string(), juint(1_000_000_000));
    assert!(matches!(
        check_egress_event("egress.denied", &JsonValue::Object(map)),
        Ok(EgressEvent::Denied {
            count: 1_000_000_000,
            ..
        })
    ));
}

#[test]
fn edge_count_below_bound() {
    let mut map = match denied_json() {
        JsonValue::Object(map) => map,
        _ => panic!("denied data must be an object"),
    };
    map.insert("count".to_string(), juint(999_999_999));
    assert!(matches!(
        check_egress_event("egress.denied", &JsonValue::Object(map)),
        Ok(EgressEvent::Denied {
            count: 999_999_999,
            ..
        })
    ));
}

#[test]
fn edge_count_negative() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!("denied data must be an object"),
    };
    map.insert("count".to_string(), jint(-1));
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("count"));
}

#[test]
fn edge_count_fraction() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!("denied data must be an object"),
    };
    map.insert(
        "count".to_string(),
        JsonValue::Number(JsonNumber::Float(1.5)),
    );
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("count"));
}

#[test]
fn i5_event_denied_port_zero_refused() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("port".to_string(), jint(0));
    let err = refused("egress.denied", JsonValue::Object(map.clone()));
    assert_eq!(detail_str(&err, "field"), Some("port"));
    map.insert("port".to_string(), JsonValue::Null);
    assert!(check_egress_event("egress.denied", &JsonValue::Object(map)).is_ok());
}

#[test]
fn i5_event_started_ports_empty_refused() {
    let mut map = match started_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("ports".to_string(), JsonValue::Array(Vec::new()));
    let err = refused("egress.proxy_started", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("ports"));
}

#[test]
fn i5_event_started_port_over_65535() {
    let mut map = match started_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert(
        "ports".to_string(),
        JsonValue::Array(vec![jint(443), jint(70000)]),
    );
    let err = refused("egress.proxy_started", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("ports"));
}

#[test]
fn i5_event_started_allow_count_1001() {
    let mut map = match started_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("allowCount".to_string(), jint(1001));
    let err = refused("egress.proxy_started", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("allowCount"));
    let mut valid = match started_json() {
        JsonValue::Object(map) => map,
        _ => panic!("started data must be an object"),
    };
    valid.insert("allowCount".into(), jint(1000));
    assert!(matches!(
        check_egress_event("egress.proxy_started", &JsonValue::Object(valid)),
        Ok(EgressEvent::ProxyStarted {
            allow_count: 1000,
            ..
        })
    ));
}

#[test]
fn edge_started_port_below_and_at_bound() {
    for port in [65_534, 65_535] {
        let mut map = match started_json() {
            JsonValue::Object(map) => map,
            _ => panic!("started data must be an object"),
        };
        map.insert("ports".to_string(), JsonValue::Array(vec![jint(port)]));
        assert!(matches!(
            check_egress_event("egress.proxy_started", &JsonValue::Object(map)),
            Ok(EgressEvent::ProxyStarted { ports, .. }) if ports == vec![port as u16]
        ));
    }
}

#[test]
fn edge_started_port_one_above_bound() {
    let mut map = match started_json() {
        JsonValue::Object(map) => map,
        _ => panic!("started data must be an object"),
    };
    map.insert("ports".to_string(), JsonValue::Array(vec![jint(65_536)]));
    let err = refused("egress.proxy_started", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("ports"));
}

#[test]
fn edge_started_allow_count_below_and_at_bound() {
    for count in [999, 1000] {
        let mut map = match started_json() {
            JsonValue::Object(map) => map,
            _ => panic!("started data must be an object"),
        };
        map.insert("allowCount".to_string(), jint(count));
        assert!(matches!(
            check_egress_event("egress.proxy_started", &JsonValue::Object(map)),
            Ok(EgressEvent::ProxyStarted { allow_count, .. }) if allow_count == count as u32
        ));
    }
}

#[test]
fn i5_event_started_network_not_egress() {
    let mut map = match started_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.insert("network".to_string(), jstr("bridge"));
    let err = refused("egress.proxy_started", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("network"));
}

#[test]
fn i5_event_stopped_reason_not_token() {
    let err = refused(
        "egress.proxy_stopped",
        jobj(vec![("reason", jstr("Down Now"))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("reason"));
}

#[test]
fn i5_event_changed_domain_is_url() {
    let err = refused(
        "egress.policy_changed",
        jobj(vec![
            ("added", JsonValue::Array(vec![jstr("https://example.com")])),
            ("removed", JsonValue::Array(Vec::new())),
        ]),
    );
    assert_eq!(detail_str(&err, "field"), Some("added"));
}

#[test]
fn i5_event_changed_65_domains_refused() {
    let domains: Vec<JsonValue> = (0..65).map(|_| jstr("example.com")).collect();
    let err = refused(
        "egress.policy_changed",
        jobj(vec![
            ("added", JsonValue::Array(domains)),
            ("removed", JsonValue::Array(Vec::new())),
        ]),
    );
    assert_eq!(detail_str(&err, "field"), Some("added"));
    let valid = jobj(vec![
        ("added", JsonValue::Array(vec![jstr("example.com"); 64])),
        ("removed", JsonValue::Array(Vec::new())),
    ]);
    assert!(matches!(
        check_egress_event("egress.policy_changed", &valid),
        Ok(EgressEvent::PolicyChanged { added, removed })
            if added.len() == 64 && removed.is_empty()
    ));
}

#[test]
fn edge_changed_domains_below_and_at_bound() {
    for count in [63, 64] {
        let domains = vec![jstr("example.com"); count];
        let data = jobj(vec![
            ("added", JsonValue::Array(domains)),
            ("removed", JsonValue::Array(Vec::new())),
        ]);
        assert!(matches!(
            check_egress_event("egress.policy_changed", &data),
            Ok(EgressEvent::PolicyChanged { added, removed })
                if added.len() == count && added.iter().all(|host| host == "example.com")
                    && removed.is_empty()
        ));
    }
}

#[test]
fn i5_event_missing_field_names_it() {
    let mut map = match denied_json() {
        JsonValue::Object(m) => m,
        _ => panic!(),
    };
    map.remove("lastAt");
    let err = refused("egress.denied", JsonValue::Object(map));
    assert_eq!(detail_str(&err, "field"), Some("lastAt"));
    let err = refused(
        "egress.policy_changed",
        jobj(vec![("added", JsonValue::Array(Vec::new()))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("removed"));
}

#[test]
fn i5_event_data_not_an_object() {
    for data in [JsonValue::Null, JsonValue::Array(vec![jstr("github.com")])] {
        let err = refused("egress.denied", data);
        assert_eq!(detail_str(&err, "field"), Some("data"));
    }
}

#[test]
fn i5_event_refusal_never_echoes_value() {
    let offered = "sk-live-abcdef";
    let err = refused(
        "egress.allowed_summary",
        jobj(vec![("host", jstr(offered)), ("connections", jint(1))]),
    );
    assert_eq!(detail_str(&err, "field"), Some("host"));
    assert_eq!(detail_str(&err, "action"), Some("egress.allowed_summary"));
    assert!(err.message.contains("egress.allowed_summary"));
    assert!(err.message.contains("host"));
    assert!(!err.message.contains(offered));
    assert!(!err.message.contains('1'));
    for value in err.details.values() {
        if let JsonValue::String(text) = value {
            assert!(!text.contains(offered));
            assert!(!text.contains('1'));
        }
    }
}

#[test]
fn i6_bad_project_id_refused() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let bad = ["", "-x", ".x", "a b", "a/b", "a,b", &"a".repeat(102)];
    for project_id in bad {
        let err = ensure_egress(&engine, &sandbox, project_id, &[], &[], &mut |_| {})
            .expect_err(project_id);
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
        let others = [
            egress_status(&engine, project_id).expect_err(project_id),
            stop_egress(&engine, project_id).expect_err(project_id),
            collect_egress_activity(&engine, project_id, SystemTime::UNIX_EPOCH)
                .expect_err(project_id),
        ];
        for other in &others {
            assert_eq!(other.code, ErrorCode::InvalidInput);
            assert_eq!(detail_str(other, "reason"), Some("invalid_project_id"));
        }
        assert_eq!(engine.call_count(), 0, "bad id {project_id}");
    }
}

#[test]
fn edge_empty_action_refused() {
    let err = refused("", started_json());
    assert_eq!(detail_str(&err, "action"), Some(""));
}

fn ensure_project_error(engine: &FakeEngine, sandbox: &SandboxPolicy, id: &str) -> WeftonError {
    match ensure_egress(engine, sandbox, id, &[], &[], &mut |_| {}) {
        Ok(_) => panic!("expected ensure failure"),
        Err(err) => err,
    }
}

#[test]
fn edge_project_id_whitespace_refused() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let errors = [
        ensure_project_error(&engine, &sandbox, " "),
        egress_status(&engine, " ").expect_err("whitespace project id"),
        stop_egress(&engine, " ").expect_err("whitespace project id"),
        collect_egress_activity(&engine, " ", SystemTime::UNIX_EPOCH)
            .expect_err("whitespace project id"),
    ];
    for err in errors {
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    }
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_project_id_non_ascii_refused() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let errors = [
        ensure_project_error(&engine, &sandbox, "é"),
        egress_status(&engine, "é").expect_err("non-ASCII project id"),
        stop_egress(&engine, "é").expect_err("non-ASCII project id"),
        collect_egress_activity(&engine, "é", SystemTime::UNIX_EPOCH)
            .expect_err("non-ASCII project id"),
    ];
    for err in errors {
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    }
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_project_id_negative_refused() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let errors = [
        ensure_project_error(&engine, &sandbox, "-1"),
        egress_status(&engine, "-1").expect_err("negative project id"),
        stop_egress(&engine, "-1").expect_err("negative project id"),
        collect_egress_activity(&engine, "-1", SystemTime::UNIX_EPOCH)
            .expect_err("negative project id"),
    ];
    for err in errors {
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    }
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_project_id_zero_and_unknown() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    for id in ["0", "unknown"] {
        let errors = [
            ensure_project_error(&engine, &sandbox, id),
            egress_status(&engine, id).expect_err("interim status"),
            stop_egress(&engine, id).expect_err("interim stop"),
            collect_egress_activity(&engine, id, SystemTime::UNIX_EPOCH)
                .expect_err("interim collect"),
        ];
        for err in errors {
            assert_eq!(err.code, ErrorCode::Unsupported);
        }
    }
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_project_id_length_boundaries() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    for length in [100, 101, 102] {
        let id = "a".repeat(length);
        let errors = [
            ensure_project_error(&engine, &sandbox, &id),
            egress_status(&engine, &id).expect_err("interim status"),
            stop_egress(&engine, &id).expect_err("interim stop"),
            collect_egress_activity(&engine, &id, SystemTime::UNIX_EPOCH)
                .expect_err("interim collect"),
        ];
        for err in errors {
            if length <= 101 {
                assert_eq!(err.code, ErrorCode::Unsupported);
            } else {
                assert_eq!(err.code, ErrorCode::InvalidInput);
                assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
            }
        }
    }
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_status_no_call_invalid_project() {
    let engine = FakeEngine::new();
    let err = egress_status(&engine, "").expect_err("invalid project id");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_stop_no_call_invalid_project() {
    let engine = FakeEngine::new();
    let err = stop_egress(&engine, "").expect_err("invalid project id");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_collect_no_call_invalid_project() {
    let engine = FakeEngine::new();
    let err = collect_egress_activity(&engine, "", SystemTime::UNIX_EPOCH)
        .expect_err("invalid project id");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(&err, "reason"), Some("invalid_project_id"));
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_launch_no_call_full() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Full);
    let result = egress_for_launch(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {});
    assert_eq!(result.expect("full network"), None);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_blocked_message_project() {
    let message = egress_blocked_message("proj", &[]);
    assert!(message.contains("--project proj --actor human:<name>"));
}

#[test]
fn i7_ensure_refuses_non_allowlist_sandbox() {
    let engine = FakeEngine::new();
    let control = ensure_egress(
        &engine,
        &sandbox_network(NetworkMode::Allowlist),
        "proj_1",
        &[],
        &[],
        &mut |_| {},
    )
    .expect_err("control reaches the interim result");
    assert_eq!(control.code, ErrorCode::Unsupported);
    let sandbox = sandbox_network(NetworkMode::Full);
    let err = ensure_egress(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {})
        .expect_err("full network");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(&err, "reason"), Some("egress_invalid"));
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn i7_launch_none_unless_allowlist() {
    let engine = FakeEngine::new();
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let out =
            egress_for_launch(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {}).expect("none");
        assert_eq!(out, None);
        assert_eq!(engine.call_count(), 0);
    }
}

#[test]
fn i3_summary_folds_denied_beyond_cap() {
    let denied: Vec<ActivityRow> = (0..25)
        .map(|i| ActivityRow {
            host: format!("h{i}.example"),
            port: Some(443),
            reason: "not_allowed".into(),
            count: 1,
            first_at: Some(format!("2026-10-24T10:00:{:02}.000Z", i)),
            last_at: Some(format!("2026-10-24T10:00:{:02}.000Z", i)),
        })
        .collect();
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied.len(), 20);
    assert_eq!(summary.denied[..19], denied[..19]);
    let fold = summary.denied.last().expect("fold row");
    assert_eq!(fold.host, "other");
    assert_eq!(fold.port, None);
    assert_eq!(fold.reason, "other");
    assert_eq!(fold.count, 6);
    assert_eq!(fold.first_at.as_deref(), Some("2026-10-24T10:00:19.000Z"));
    assert_eq!(fold.last_at.as_deref(), Some("2026-10-24T10:00:24.000Z"));
}

#[test]
fn i3_summary_exactly_20_denied_not_folded() {
    let denied: Vec<ActivityRow> = (0..20)
        .map(|i| ActivityRow {
            host: format!("h{i}.example"),
            port: Some(443),
            reason: "not_allowed".into(),
            count: 1,
            first_at: None,
            last_at: None,
        })
        .collect();
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied.len(), 20);
    assert!(summary.denied.iter().all(|row| row.host != "other"));
    assert_eq!(summary.denied, denied);
}

#[test]
fn i3_summary_caps_allowed_most_used_first() {
    let allowed: Vec<AllowedHost> = (0..22)
        .map(|i| AllowedHost {
            host: format!("a{i}.example"),
            connections: i as u64,
        })
        .collect();
    let summary = egress_summary_of(&allowed, &[]);
    assert_eq!(summary.allowed.len(), 20);
    assert_eq!(summary.allowed[0].connections, 21);
    assert_eq!(summary.allowed_dropped, 2);
}

#[test]
fn i3_summary_allowed_ties_sorted_by_host() {
    let allowed = vec![
        AllowedHost {
            host: "c.example".into(),
            connections: 5,
        },
        AllowedHost {
            host: "b.example".into(),
            connections: 5,
        },
    ];
    let summary = egress_summary_of(&allowed, &[]);
    assert_eq!(summary.allowed[0].host, "b.example");
    assert_eq!(summary.allowed[1].host, "c.example");
}

#[test]
fn i3_blocked_message_names_five_hosts() {
    let denied: Vec<ActivityRow> = (0..6)
        .map(|i| ActivityRow {
            host: format!("{}.example", (b'a' + i as u8) as char),
            port: Some(443),
            reason: "not_allowed".into(),
            count: 1,
            first_at: None,
            last_at: None,
        })
        .collect();
    let message = egress_blocked_message("proj_1", &denied);
    assert!(message.starts_with(
        "agent tried to reach a.example:443, b.example:443, c.example:443, d.example:443, e.example:443 (and 1 more) and was blocked."
    ));
    assert!(message.contains(
        "\"wefton sandbox egress allow a.example --project proj_1 --actor human:<name>\""
    ));
    assert!(message.ends_with("The agent cannot change it."));
}

#[test]
fn edge_ensure_allowlist_unsupported() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let mut callback_calls = 0usize;
    let err = ensure_egress(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {
        callback_calls += 1;
    })
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
    assert_eq!(callback_calls, 0);
}

#[test]
fn edge_launch_allowlist_unsupported() {
    let engine = FakeEngine::new();
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let mut callback_calls = 0usize;
    let err = egress_for_launch(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {
        callback_calls += 1;
    })
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
    assert_eq!(callback_calls, 0);
}

#[test]
fn edge_status_valid_then_unsupported() {
    let engine = FakeEngine::new();
    let err = egress_status(&engine, "proj_1").expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_stop_valid_then_unsupported() {
    let engine = FakeEngine::new();
    let err = stop_egress(&engine, "proj_1").expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_collect_valid_then_unsupported() {
    let engine = FakeEngine::new();
    let err = collect_egress_activity(&engine, "proj_1", SystemTime::UNIX_EPOCH)
        .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_list_leftovers_unsupported() {
    let engine = FakeEngine::new();
    let err = list_egress_leftovers(&engine).expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_remove_leftovers_unsupported() {
    let engine = FakeEngine::new();
    let err = remove_egress_leftovers(&engine, &[]).expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn i3_blocked_message_port_none_omits_port() {
    let denied = vec![ActivityRow {
        host: "other".into(),
        port: None,
        reason: "other".into(),
        count: 1,
        first_at: None,
        last_at: None,
    }];
    let message = egress_blocked_message("p", &denied);
    assert!(message.contains("reach other and"));
    assert!(!message.contains("other:"));
}

fn denied_activity(count: usize) -> Vec<ActivityRow> {
    (0..count)
        .map(|i| ActivityRow {
            host: format!("{}.example", (b'a' + i as u8) as char),
            port: Some(443),
            reason: "not_allowed".into(),
            count: 1,
            first_at: None,
            last_at: None,
        })
        .collect()
}

fn allowed_activity(count: usize) -> Vec<AllowedHost> {
    (0..count)
        .map(|i| AllowedHost {
            host: format!("{}.example", (b'a' + i as u8) as char),
            connections: i as u64 + 1,
        })
        .collect()
}

#[test]
fn edge_ensure_allowlist_without_egress_refused() {
    let engine = FakeEngine::new();
    let mut sandbox = sandbox_network(NetworkMode::Allowlist);
    sandbox.egress = None;
    let err = ensure_egress(&engine, &sandbox, "proj_1", &[], &[], &mut |_| {})
        .expect_err("allowlist without egress block");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(&err, "reason"), Some("egress_invalid"));
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_remove_leftovers_keep_list_unsupported() {
    let engine = FakeEngine::new();
    let keep = vec!["proj_1".to_string(), "proj_2".to_string()];
    let err = remove_egress_leftovers(&engine, &keep).expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_summary_denied_empty() {
    let summary = egress_summary_of(&[], &[]);
    assert_eq!(summary.denied, Vec::<ActivityRow>::new());
    assert_eq!(summary.allowed, Vec::<AllowedHost>::new());
    assert_eq!(summary.allowed_dropped, 0);
}

#[test]
fn edge_summary_denied_one_below_cap() {
    let denied = denied_activity(19);
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied.len(), 19);
    assert_eq!(summary.denied, denied);
}

#[test]
fn edge_summary_denied_one_above_cap() {
    let denied: Vec<ActivityRow> = (0..21)
        .map(|i| ActivityRow {
            host: format!("h{i}.example"),
            port: Some(443),
            reason: "not_allowed".into(),
            count: 1,
            first_at: None,
            last_at: None,
        })
        .collect();
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied.len(), 20);
    assert_eq!(summary.denied[..19], denied[..19]);
    let fold = summary.denied.last().expect("fold row");
    assert_eq!(fold.host, "other");
    assert_eq!(fold.port, None);
    assert_eq!(fold.reason, "other");
    assert_eq!(fold.count, 2);
}

#[test]
fn edge_summary_denied_duplicates_kept() {
    let row = denied_activity(1).remove(0);
    let denied = vec![row.clone(), row];
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied, denied);
}

#[test]
fn edge_summary_allowed_empty() {
    let summary = egress_summary_of(&[], &denied_activity(1));
    assert_eq!(summary.allowed, Vec::<AllowedHost>::new());
    assert_eq!(summary.allowed_dropped, 0);
    assert_eq!(summary.denied.len(), 1);
}

#[test]
fn edge_summary_allowed_cap_boundaries() {
    let below = egress_summary_of(&allowed_activity(19), &[]);
    assert_eq!(below.allowed.len(), 19);
    assert_eq!(below.allowed_dropped, 0);
    let at = egress_summary_of(&allowed_activity(20), &[]);
    assert_eq!(at.allowed.len(), 20);
    assert_eq!(at.allowed_dropped, 0);
    let above = egress_summary_of(&allowed_activity(21), &[]);
    assert_eq!(above.allowed.len(), 20);
    assert_eq!(above.allowed_dropped, 1);
    assert_eq!(above.allowed[0].host, "u.example");
    assert_eq!(above.allowed[0].connections, 21);
}

#[test]
fn edge_blocked_message_empty_denied() {
    let message = egress_blocked_message("p", &[]);
    assert!(
        message
            .contains("wefton sandbox egress allow example.com --project p --actor human:<name>")
    );
    assert!(!message.contains("(and"));
}

#[test]
fn edge_blocked_message_cap_boundaries() {
    let four = egress_blocked_message("p", &denied_activity(4));
    assert!(four.starts_with(
        "agent tried to reach a.example:443, b.example:443, c.example:443, d.example:443 and was blocked."
    ));
    let five = egress_blocked_message("p", &denied_activity(5));
    assert!(five.starts_with(
        "agent tried to reach a.example:443, b.example:443, c.example:443, d.example:443, e.example:443 and was blocked."
    ));
    assert!(!five.contains("(and"));
    let six = egress_blocked_message("p", &denied_activity(6));
    assert!(six.contains("e.example:443 (and 1 more) and was blocked."));
    assert!(!six.contains("f.example"));
}

#[test]
fn edge_blocked_message_duplicate_hosts() {
    let row = denied_activity(1).remove(0);
    let message = egress_blocked_message("p", &[row.clone(), row]);
    assert!(
        message.starts_with("agent tried to reach a.example:443, a.example:443 and was blocked.")
    );
}
