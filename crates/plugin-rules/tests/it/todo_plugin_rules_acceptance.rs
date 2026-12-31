//! ACCEPTANCE:
use std::collections::BTreeMap;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_plugin_rules::command_args::{
    ActorForm, PluginCommandArgs, PluginSubcommand, default_probe_timeout_ms, is_human_actor,
    parse_actor, validate_plugin_command_args, validate_probe_args,
};
use wefton_plugin_rules::manifest::{
    BillingChannel, changed_manifest_fields, channel_of, manifest_hash, reprobe_commands,
    shipped_changed_manifest_fields,
};

fn args(subcommand: PluginSubcommand) -> PluginCommandArgs {
    PluginCommandArgs {
        subcommand,
        plugin_id: None,
        plugin_ids: Vec::new(),
        name: None,
        dirs: Vec::new(),
        actor: None,
        approve: None,
        flags: Vec::new(),
        timeout_ms: None,
        project: None,
        sandbox: None,
        all: false,
    }
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn strv(text: &str) -> JsonValue {
    JsonValue::String(text.to_owned())
}

fn manifest_fixture() -> JsonValue {
    obj(vec![
        ("digest", strv("abc")),
        ("kind", strv("AgentRuntimePlugin")),
        (
            "metadata",
            obj(vec![("id", strv("acme.tool")), ("version", strv("1.0.0"))]),
        ),
        (
            "spec",
            obj(vec![
                ("billing", obj(vec![("channel", strv("free"))])),
                (
                    "transport",
                    obj(vec![
                        ("driver", strv("structured-cli")),
                        ("args", JsonValue::Array(vec![strv("a"), strv("b")])),
                    ]),
                ),
            ]),
        ),
    ])
}

#[test]
fn todo_plugin_rules_parse_actor() {
    assert_eq!(
        parse_actor("human:operator"),
        Ok(ActorForm::Human("operator".to_owned()))
    );
    assert_eq!(
        parse_actor("agent:worker-1"),
        Ok(ActorForm::Agent("worker-1".to_owned()))
    );
    assert!(parse_actor("model:atlas").is_err());
}

#[test]
fn todo_plugin_rules_actor_refusal() {
    assert!(parse_actor("").is_err());
    assert!(parse_actor("human:").is_err());
    assert!(parse_actor("human:   ").is_err());
    assert!(parse_actor("agent:").is_err());
    assert!(parse_actor("robot:worker-1").is_err());
    assert!(parse_actor("model:").is_err());
    assert!(parse_actor("model:   ").is_err());
}

#[test]
fn todo_plugin_rules_human_predicate() {
    assert!(is_human_actor("human:operator"));
    assert!(!is_human_actor("human:"));
    assert!(!is_human_actor("human:   "));
    assert!(!is_human_actor("agent:worker-1"));
    assert!(!is_human_actor("human"));
}

#[test]
fn todo_plugin_rules_command_scan_list() {
    let mut scan = args(PluginSubcommand::Scan);
    scan.dirs.push("/plugins".to_owned());
    assert!(validate_plugin_command_args(&scan).is_ok());
    let bare = args(PluginSubcommand::Scan);
    assert!(validate_plugin_command_args(&bare).is_err());
    let list = args(PluginSubcommand::List);
    assert!(validate_plugin_command_args(&list).is_ok());
}

#[test]
fn todo_plugin_rules_command_identifiers() {
    for subcommand in [
        PluginSubcommand::Install,
        PluginSubcommand::Enable,
        PluginSubcommand::Disable,
        PluginSubcommand::Uninstall,
        PluginSubcommand::Probe,
        PluginSubcommand::StateDir,
    ] {
        let mut with_id = args(subcommand.clone());
        with_id.plugin_id = Some("acme.tool".to_owned());
        if matches!(
            subcommand,
            PluginSubcommand::Install | PluginSubcommand::Uninstall | PluginSubcommand::Probe
        ) {
            with_id.actor = Some("human:operator".to_owned());
            with_id.approve = Some("human:operator".to_owned());
        }
        assert!(
            validate_plugin_command_args(&with_id).is_ok(),
            "{subcommand:?} with id should pass"
        );
        let without_id = args(subcommand.clone());
        assert!(
            validate_plugin_command_args(&without_id).is_err(),
            "{subcommand:?} without id should fail"
        );
    }
}

#[test]
fn todo_plugin_rules_command_probe_local() {
    let mut named = args(PluginSubcommand::ProbeLocal);
    named.name = Some("acme-probe".to_owned());
    assert!(validate_plugin_command_args(&named).is_ok());
    let unnamed = args(PluginSubcommand::ProbeLocal);
    assert!(validate_plugin_command_args(&unnamed).is_err());
}

#[test]
fn todo_plugin_rules_model_actor_gates() {
    for subcommand in [
        PluginSubcommand::Refresh,
        PluginSubcommand::Uninstall,
        PluginSubcommand::Probe,
    ] {
        let mut model = args(subcommand.clone());
        model.plugin_id = Some("acme.tool".to_owned());
        model.plugin_ids.push("acme.tool".to_owned());
        model.actor = Some("model:atlas".to_owned());
        assert!(
            validate_plugin_command_args(&model).is_err(),
            "{subcommand:?} refuses a bare model claim"
        );
    }
    let mut install = args(PluginSubcommand::Install);
    install.plugin_id = Some("acme.tool".to_owned());
    install.approve = Some("model:atlas".to_owned());
    assert!(
        validate_plugin_command_args(&install).is_err(),
        "install approval stays with the person"
    );
}

#[test]
fn todo_plugin_rules_refresh_ok() {
    let mut human = args(PluginSubcommand::Refresh);
    human.plugin_ids.push("acme.tool".to_owned());
    human.actor = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&human).is_ok());
    let mut agent = args(PluginSubcommand::Refresh);
    agent.plugin_ids.push("acme.tool".to_owned());
    agent.actor = Some("agent:worker-1".to_owned());
    agent.approve = Some("agent:worker-2".to_owned());
    assert!(validate_plugin_command_args(&agent).is_ok());
}

#[test]
fn todo_plugin_rules_refresh_targets() {
    let mut missing = args(PluginSubcommand::Refresh);
    missing.actor = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&missing).is_err());
    let mut both = args(PluginSubcommand::Refresh);
    both.plugin_ids.push("acme.tool".to_owned());
    both.all = true;
    both.actor = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&both).is_err());
    let mut all = args(PluginSubcommand::Refresh);
    all.all = true;
    all.actor = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&all).is_ok());
}

#[test]
fn todo_plugin_rules_refresh_actor() {
    let mut agent_no_approver = args(PluginSubcommand::Refresh);
    agent_no_approver.plugin_ids.push("acme.tool".to_owned());
    agent_no_approver.actor = Some("agent:worker-1".to_owned());
    assert!(validate_plugin_command_args(&agent_no_approver).is_err());
    let mut agent_human_approver = args(PluginSubcommand::Refresh);
    agent_human_approver.plugin_ids.push("acme.tool".to_owned());
    agent_human_approver.actor = Some("agent:worker-1".to_owned());
    agent_human_approver.approve = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&agent_human_approver).is_err());
    let mut missing_actor = args(PluginSubcommand::Refresh);
    missing_actor.plugin_ids.push("acme.tool".to_owned());
    assert!(validate_plugin_command_args(&missing_actor).is_err());
}

#[test]
fn todo_plugin_rules_approval_gates() {
    let mut install = args(PluginSubcommand::Install);
    install.plugin_id = Some("acme.tool".to_owned());
    install.approve = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&install).is_ok());
    let mut install_agent_approve = args(PluginSubcommand::Install);
    install_agent_approve.plugin_id = Some("acme.tool".to_owned());
    install_agent_approve.approve = Some("agent:worker-1".to_owned());
    assert!(validate_plugin_command_args(&install_agent_approve).is_err());
    let mut install_no_approve = args(PluginSubcommand::Install);
    install_no_approve.plugin_id = Some("acme.tool".to_owned());
    assert!(validate_plugin_command_args(&install_no_approve).is_err());
    let mut uninstall = args(PluginSubcommand::Uninstall);
    uninstall.plugin_id = Some("acme.tool".to_owned());
    uninstall.actor = Some("human:operator".to_owned());
    assert!(validate_plugin_command_args(&uninstall).is_ok());
    let mut uninstall_agent = args(PluginSubcommand::Uninstall);
    uninstall_agent.plugin_id = Some("acme.tool".to_owned());
    uninstall_agent.actor = Some("agent:worker-1".to_owned());
    assert!(validate_plugin_command_args(&uninstall_agent).is_err());
    for subcommand in [
        PluginSubcommand::Enable,
        PluginSubcommand::Disable,
        PluginSubcommand::StateDir,
        PluginSubcommand::List,
    ] {
        let mut bare = args(subcommand.clone());
        bare.plugin_id = Some("acme.tool".to_owned());
        assert!(
            validate_plugin_command_args(&bare).is_ok(),
            "{subcommand:?} needs no actor"
        );
    }
}

#[test]
fn todo_plugin_rules_probe_actor() {
    let mut minimal = args(PluginSubcommand::Probe);
    minimal.plugin_id = Some("acme.tool".to_owned());
    minimal.actor = Some("human:operator".to_owned());
    assert!(validate_probe_args(&minimal).is_ok());
    let mut agent = args(PluginSubcommand::Probe);
    agent.plugin_id = Some("acme.tool".to_owned());
    agent.actor = Some("agent:worker-1".to_owned());
    assert!(validate_probe_args(&agent).is_err());
    let mut missing = args(PluginSubcommand::Probe);
    missing.plugin_id = Some("acme.tool".to_owned());
    assert!(validate_probe_args(&missing).is_err());
}

#[test]
fn todo_plugin_rules_probe_timeout_guard() {
    let mut timed = args(PluginSubcommand::Probe);
    timed.plugin_id = Some("acme.tool".to_owned());
    timed.actor = Some("human:operator".to_owned());
    timed.timeout_ms = Some(5_000);
    assert!(validate_probe_args(&timed).is_ok());
    let mut zero = args(PluginSubcommand::Probe);
    zero.plugin_id = Some("acme.tool".to_owned());
    zero.actor = Some("human:operator".to_owned());
    zero.timeout_ms = Some(0);
    assert!(validate_probe_args(&zero).is_err());
}

#[test]
fn todo_plugin_rules_probe_targets() {
    let mut both = args(PluginSubcommand::Probe);
    both.plugin_id = Some("acme.tool".to_owned());
    both.actor = Some("human:operator".to_owned());
    both.project = Some("proj".to_owned());
    both.sandbox = Some("sandbox.json".to_owned());
    assert!(validate_probe_args(&both).is_err());
    let mut project_only = args(PluginSubcommand::Probe);
    project_only.plugin_id = Some("acme.tool".to_owned());
    project_only.actor = Some("human:operator".to_owned());
    project_only.project = Some("proj".to_owned());
    assert!(validate_probe_args(&project_only).is_ok());
    let mut sandbox_only = args(PluginSubcommand::Probe);
    sandbox_only.plugin_id = Some("acme.tool".to_owned());
    sandbox_only.actor = Some("human:operator".to_owned());
    sandbox_only.sandbox = Some("sandbox.json".to_owned());
    assert!(validate_probe_args(&sandbox_only).is_ok());
}

#[test]
fn todo_plugin_rules_probe_command_delegates() {
    let mut both = args(PluginSubcommand::Probe);
    both.plugin_id = Some("acme.tool".to_owned());
    both.actor = Some("human:operator".to_owned());
    both.project = Some("proj".to_owned());
    both.sandbox = Some("sandbox.json".to_owned());
    assert!(validate_plugin_command_args(&both).is_err());
    let mut zero = args(PluginSubcommand::Probe);
    zero.plugin_id = Some("acme.tool".to_owned());
    zero.actor = Some("human:operator".to_owned());
    zero.timeout_ms = Some(0);
    assert!(validate_plugin_command_args(&zero).is_err());
}

#[test]
fn todo_plugin_rules_probe_timeout() {
    assert_eq!(default_probe_timeout_ms(), 10_000);
}

fn has_cjk(_message: &str) -> bool {
    _message.contains("需要")
        || _message.contains("未知的")
        || _message.contains("必須")
        || _message.contains("其中之一")
        || _message.contains("至少一個")
        || _message.contains("或 --all")
}

#[test]
fn todo_plugin_rules_bilingual_errors() {
    let actor_err = parse_actor("").unwrap_err();
    assert!(actor_err.message.contains("unknown actor form"));
    assert!(actor_err.message.contains("未知的 actor 形式"));
    let bare_scan = args(PluginSubcommand::Scan);
    let scan_err = validate_plugin_command_args(&bare_scan).unwrap_err();
    assert!(scan_err.message.contains("at least one <dir>"));
    assert!(has_cjk(&scan_err.message));
    let mut enable = args(PluginSubcommand::Enable);
    let id_err = validate_plugin_command_args(&enable).unwrap_err();
    assert!(id_err.message.contains("needs <id>"));
    assert!(has_cjk(&id_err.message));
    enable.plugin_id = Some("acme.tool".to_owned());
    assert!(validate_plugin_command_args(&enable).is_ok());
    let mut install = args(PluginSubcommand::Install);
    install.plugin_id = Some("acme.tool".to_owned());
    let install_err = validate_plugin_command_args(&install).unwrap_err();
    assert!(install_err.message.contains("needs --approve human:<name>"));
    assert!(has_cjk(&install_err.message));
    let mut refresh = args(PluginSubcommand::Refresh);
    refresh.actor = Some("human:operator".to_owned());
    let refresh_err = validate_plugin_command_args(&refresh).unwrap_err();
    assert!(refresh_err.message.contains("needs <id...> or --all"));
    assert!(has_cjk(&refresh_err.message));
    let mut uninstall = args(PluginSubcommand::Uninstall);
    uninstall.plugin_id = Some("acme.tool".to_owned());
    let uninstall_err = validate_plugin_command_args(&uninstall).unwrap_err();
    assert!(uninstall_err.message.contains("needs --actor human:<name>"));
    assert!(has_cjk(&uninstall_err.message));
    let unnamed = args(PluginSubcommand::ProbeLocal);
    let probe_local_err = validate_plugin_command_args(&unnamed).unwrap_err();
    assert!(probe_local_err.message.contains("needs <name>"));
    assert!(has_cjk(&probe_local_err.message));
    let mut probe = args(PluginSubcommand::Probe);
    probe.plugin_id = Some("acme.tool".to_owned());
    probe.actor = Some("human:operator".to_owned());
    probe.timeout_ms = Some(0);
    let probe_err = validate_probe_args(&probe).unwrap_err();
    assert!(probe_err.message.contains("positive integer"));
    assert!(probe_err.message.contains("必須"));
    let mut targets = args(PluginSubcommand::Probe);
    targets.plugin_id = Some("acme.tool".to_owned());
    targets.actor = Some("human:operator".to_owned());
    targets.project = Some("proj".to_owned());
    targets.sandbox = Some("sandbox.json".to_owned());
    let targets_err = validate_probe_args(&targets).unwrap_err();
    assert!(targets_err.message.contains("not both"));
    assert!(has_cjk(&targets_err.message));
}

#[test]
fn todo_plugin_rules_float_hash() {
    let big19 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(1e19)))]);
    let big20 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(1e20)))]);
    assert_ne!(manifest_hash(&big19), manifest_hash(&big20));
    let float100 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(100.0)))]);
    let int100 = obj(vec![("n", JsonValue::Number(JsonNumber::Signed(100)))]);
    assert_eq!(manifest_hash(&float100), manifest_hash(&int100));
}

#[test]
fn todo_plugin_rules_manifest_hash() {
    let before = manifest_fixture();
    assert_eq!(
        manifest_hash(&before),
        "50ec0e256f38a71386056817690c5cd8a566e8ddec05069cf66d9e236d4a16c6"
    );
    let mut reordered = BTreeMap::new();
    if let JsonValue::Object(fields) = &before {
        for (key, value) in fields.iter().rev() {
            reordered.insert(key.clone(), value.clone());
        }
    }
    assert_eq!(
        manifest_hash(&JsonValue::Object(reordered)),
        manifest_hash(&before)
    );
    let mut digest_only = before.clone();
    if let JsonValue::Object(fields) = &mut digest_only {
        fields.insert("digest".to_owned(), strv("changed"));
    }
    assert_eq!(manifest_hash(&digest_only), manifest_hash(&before));
    let mut reordered_array = before.clone();
    if let JsonValue::Object(fields) = &mut reordered_array
        && let Some(JsonValue::Object(spec)) = fields.get_mut("spec")
        && let Some(JsonValue::Object(transport)) = spec.get_mut("transport")
    {
        transport.insert(
            "args".to_owned(),
            JsonValue::Array(vec![strv("b"), strv("a")]),
        );
    }
    assert_ne!(manifest_hash(&reordered_array), manifest_hash(&before));
    let mut nested_digest = before.clone();
    if let JsonValue::Object(fields) = &mut nested_digest
        && let Some(JsonValue::Object(metadata)) = fields.get_mut("metadata")
    {
        metadata.insert("digest".to_owned(), strv("nested"));
    }
    assert_ne!(manifest_hash(&nested_digest), manifest_hash(&before));
}

fn billing_manifest(channel: Option<&str>, key_env: Option<&str>) -> JsonValue {
    let mut billing = BTreeMap::new();
    if let Some(channel) = channel {
        billing.insert("channel".to_owned(), strv(channel));
    }
    if let Some(key) = key_env {
        billing.insert("api_key_env".to_owned(), strv(key));
    }
    obj(vec![
        ("kind", strv("AgentRuntimePlugin")),
        ("spec", obj(vec![("billing", JsonValue::Object(billing))])),
    ])
}

#[test]
fn todo_plugin_rules_billing_channels() {
    let empty: ChildEnvironment = BTreeMap::new();
    assert_eq!(
        channel_of(&billing_manifest(Some("subscription"), None), &empty),
        Some(BillingChannel::Subscription)
    );
    assert_eq!(
        channel_of(&billing_manifest(Some("free"), None), &empty),
        Some(BillingChannel::Free)
    );
    assert_eq!(
        channel_of(&billing_manifest(Some("api"), None), &empty),
        Some(BillingChannel::Api)
    );
    assert_eq!(channel_of(&billing_manifest(None, None), &empty), None);
    assert_eq!(
        channel_of(&billing_manifest(Some("metered"), None), &empty),
        None
    );
    assert_eq!(
        channel_of(&obj(vec![("kind", strv("AgentRuntimePlugin"))]), &empty),
        None
    );
}

#[test]
fn todo_plugin_rules_billing_key_override() {
    let manifest = billing_manifest(Some("free"), Some("ACME_KEY"));
    let record = obj(vec![
        ("manifest", manifest.clone()),
        ("state", strv("READY")),
    ]);
    let empty: ChildEnvironment = BTreeMap::new();
    assert_eq!(channel_of(&record, &empty), Some(BillingChannel::Free));
    let blank: ChildEnvironment = BTreeMap::from([("ACME_KEY".to_owned(), String::new())]);
    assert_eq!(channel_of(&record, &blank), Some(BillingChannel::Free));
    let set: ChildEnvironment =
        BTreeMap::from([("ACME_KEY".to_owned(), "secret-value".to_owned())]);
    assert_eq!(channel_of(&record, &set), Some(BillingChannel::Api));
    assert_eq!(channel_of(&manifest, &set), Some(BillingChannel::Api));
}

#[test]
fn todo_plugin_rules_registry_diff() {
    let before = manifest_fixture();
    let mut reordered = BTreeMap::new();
    if let JsonValue::Object(fields) = &before {
        for (key, value) in fields.iter().rev() {
            reordered.insert(key.clone(), value.clone());
        }
    }
    assert_eq!(
        changed_manifest_fields(&before, &JsonValue::Object(reordered)),
        Vec::<String>::new()
    );
    let mut nested = before.clone();
    if let JsonValue::Object(fields) = &mut nested
        && let Some(JsonValue::Object(spec)) = fields.get_mut("spec")
        && let Some(JsonValue::Object(transport)) = spec.get_mut("transport")
    {
        transport.insert("driver".to_owned(), strv("other"));
    }
    assert_eq!(
        changed_manifest_fields(&before, &nested),
        vec!["spec.transport.driver".to_owned()]
    );
    let mut removed = before.clone();
    if let JsonValue::Object(fields) = &mut removed {
        fields.remove("kind");
    }
    assert_eq!(
        changed_manifest_fields(&before, &removed),
        vec!["kind".to_owned()]
    );
    let mut added_null = before.clone();
    if let JsonValue::Object(fields) = &mut added_null {
        fields.insert("extra".to_owned(), JsonValue::Null);
    }
    assert_eq!(
        changed_manifest_fields(&before, &added_null),
        vec!["extra".to_owned()]
    );
    assert_eq!(
        changed_manifest_fields(&before, &JsonValue::Array(vec![])),
        vec!["manifest".to_owned()]
    );
    let mut digest_only = before.clone();
    if let JsonValue::Object(fields) = &mut digest_only {
        fields.insert("digest".to_owned(), strv("changed"));
    }
    assert_eq!(
        changed_manifest_fields(&before, &digest_only),
        vec!["digest".to_owned()]
    );
}

#[test]
fn todo_plugin_rules_array_reorder_diff() {
    let before = manifest_fixture();
    let mut reordered = before.clone();
    if let JsonValue::Object(fields) = &mut reordered
        && let Some(JsonValue::Object(spec)) = fields.get_mut("spec")
        && let Some(JsonValue::Object(transport)) = spec.get_mut("transport")
    {
        transport.insert(
            "args".to_owned(),
            JsonValue::Array(vec![strv("b"), strv("a")]),
        );
    }
    assert_eq!(
        changed_manifest_fields(&before, &reordered),
        vec!["spec.transport.args".to_owned()]
    );
}

#[test]
fn todo_plugin_rules_shipped_diff() {
    let before = manifest_fixture();
    let mut digest_only = before.clone();
    if let JsonValue::Object(fields) = &mut digest_only {
        fields.insert("digest".to_owned(), strv("changed"));
    }
    assert_eq!(
        shipped_changed_manifest_fields(&before, &digest_only),
        Vec::<String>::new()
    );
    let mut nested_digest = before.clone();
    if let JsonValue::Object(fields) = &mut nested_digest
        && let Some(JsonValue::Object(metadata)) = fields.get_mut("metadata")
    {
        metadata.insert("digest".to_owned(), strv("nested"));
    }
    assert_eq!(
        shipped_changed_manifest_fields(&before, &nested_digest),
        vec!["metadata.digest".to_owned()]
    );
    let mut reordered = BTreeMap::new();
    if let JsonValue::Object(fields) = &before {
        for (key, value) in fields.iter().rev() {
            reordered.insert(key.clone(), value.clone());
        }
    }
    assert_eq!(
        shipped_changed_manifest_fields(&before, &JsonValue::Object(reordered)),
        Vec::<String>::new()
    );
    let mut reordered_array = before.clone();
    if let JsonValue::Object(fields) = &mut reordered_array
        && let Some(JsonValue::Object(spec)) = fields.get_mut("spec")
        && let Some(JsonValue::Object(transport)) = spec.get_mut("transport")
    {
        transport.insert(
            "args".to_owned(),
            JsonValue::Array(vec![strv("b"), strv("a")]),
        );
    }
    assert_eq!(
        shipped_changed_manifest_fields(&before, &reordered_array),
        vec!["spec.transport.args".to_owned()]
    );
    let mut transport_change = before.clone();
    if let JsonValue::Object(fields) = &mut transport_change
        && let Some(JsonValue::Object(spec)) = fields.get_mut("spec")
        && let Some(JsonValue::Object(transport)) = spec.get_mut("transport")
    {
        transport.insert("driver".to_owned(), strv("other"));
    }
    assert_eq!(
        shipped_changed_manifest_fields(&before, &transport_change),
        vec!["spec.transport.driver".to_owned()]
    );
}

#[test]
fn todo_plugin_rules_reprobe_commands() {
    assert_eq!(
        reprobe_commands("acme.tool", Some("proj"), "human:operator", "human:ann"),
        vec![
            "wefton.cmd plugins probe acme.tool --project proj --actor human:operator".to_owned(),
            "wefton.cmd plugins enable acme.tool --approve human:ann".to_owned(),
        ]
    );
}

#[test]
fn todo_plugin_rules_reprobe_commands_targets() {
    let absent = reprobe_commands("acme.tool", None, "actor-a", "approve-a");
    let empty = reprobe_commands("acme.tool", Some(""), "actor-a", "approve-a");
    assert_eq!(absent, empty);
    assert_eq!(
        absent,
        vec![
            "wefton.cmd plugins probe acme.tool --project <id>|--sandbox <file.json> --actor actor-a"
                .to_owned(),
            "wefton.cmd plugins enable acme.tool --approve approve-a".to_owned(),
        ]
    );
    let named = reprobe_commands("other.id", Some("proj-9"), "human:x", "human:y");
    assert_eq!(
        named,
        vec![
            "wefton.cmd plugins probe other.id --project proj-9 --actor human:x".to_owned(),
            "wefton.cmd plugins enable other.id --approve human:y".to_owned(),
        ]
    );
}

#[test]
fn todo_plugin_rules_float_js_integer() {
    use wefton_plugin_rules::manifest::digest_of;

    let js_int = obj(vec![(
        "n",
        JsonValue::Number(JsonNumber::Float(1000000000000000100.0)),
    )]);
    assert_eq!(
        manifest_hash(&js_int),
        digest_of(b"{\"n\":1000000000000000100}")
    );
    assert_eq!(
        manifest_hash(&JsonValue::Number(JsonNumber::Float(1000000000000000100.0))),
        digest_of(b"1000000000000000100")
    );
    let exp19 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(1e19)))]);
    assert_eq!(
        manifest_hash(&exp19),
        digest_of(b"{\"n\":10000000000000000000}")
    );
    let exp20 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(1e20)))]);
    assert_eq!(
        manifest_hash(&exp20),
        digest_of(b"{\"n\":100000000000000000000}")
    );
    let neg_zero = obj(vec![("n", JsonValue::Number(JsonNumber::Float(-0.0)))]);
    let zero = obj(vec![("n", JsonValue::Number(JsonNumber::Signed(0)))]);
    assert_eq!(manifest_hash(&neg_zero), manifest_hash(&zero));
    let exp21 = obj(vec![("n", JsonValue::Number(JsonNumber::Float(1e21)))]);
    assert_eq!(manifest_hash(&exp21), digest_of(b"{\"n\":1e+21}"));
}
